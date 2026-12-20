# -*- coding: utf-8 -*-
"""Поиск заставок (вступлений) и рекламы ролика через локальную Qwen3-VL-4B.

Сначала модель получает субтитры (TSV: номер, начало_сек, конец_сек, текст) и
ищет заставки и рекламные вставки по репликам. Каждый найденный по субтитрам
отрезок-кандидат затем проверяется по кадрам (по одному кадру с каждой секунды),
чтобы обычный разговор или приветствие не вырезались вслепую. Дополнительно
ищутся участки, где более 5 секунд подряд нет текста: из каждого такого участка
тоже извлекается по одному кадру с каждой секунды, и Qwen3-VL по кадрам
определяет, есть ли там заставка или реклама и на каких секундах она начинается
и заканчивается.

Результат — временные коды найденных отрезков в секундах, по строке на отрезок:
    <начало> <конец>
или слово ``none``, если ничего не найдено.
"""

from __future__ import annotations

import argparse
import base64
import math
import mimetypes
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

DEFAULT_MODELS_DIR = Path(__file__).resolve().parent.parent / "models"
DEFAULT_MODEL_NAME = "Qwen3-VL-4B-Instruct-Q4_K_M.gguf"
DEFAULT_MMPROJ_NAME = "mmproj-Qwen3-VL-4B-F16.gguf"
QWEN_CONTEXT_SIZE = 16384
# Слова склеиваются во фразы: новая фраза начинается после паузы длиннее
# PHRASE_PAUSE_SECS или когда в текущей уже PHRASE_MAX_WORDS слов.
PHRASE_PAUSE_SECS = 0.7
PHRASE_MAX_WORDS = 12
# Бюджет одного текстового запроса (символов строк субтитров). Если текст длиннее,
# ролик режется на окна, которые обрабатываются по очереди; соседние окна
# перекрываются минимум на WINDOW_OVERLAP_SECS секунд.
WINDOW_CHARS = 6000
WINDOW_OVERLAP_SECS = 1.0
MIN_NO_TEXT_GAP_SECS = 5.0
MIN_CUT_SECS = 0.05
# Один кадр в секунду; 10 кадров шириной 224 px с запасом помещаются в контекст
# Qwen3-VL вместе с текстовым промптом.
VISUAL_FRAME_WIDTH = 224
MAX_VISUAL_FRAMES = 10
VISUAL_CHUNK_OVERLAP = 1


def locate_qwen_files(models_dir: Path) -> tuple[Path, Path]:
    """Находит основную модель Qwen3-VL и mmproj в папке models."""
    if not models_dir.is_dir():
        raise FileNotFoundError(f"Папка моделей не найдена: {models_dir}")

    model_path = models_dir / DEFAULT_MODEL_NAME
    if not model_path.is_file():
        candidates = sorted(
            path
            for path in models_dir.glob("*Qwen3-VL*.gguf")
            if "mmproj" not in path.name.lower()
        )
        if not candidates:
            raise FileNotFoundError(
                f"Не найден файл модели {DEFAULT_MODEL_NAME} в {models_dir}"
            )
        model_path = candidates[0]

    mmproj_path = models_dir / DEFAULT_MMPROJ_NAME
    if not mmproj_path.is_file():
        candidates = sorted(models_dir.glob("*mmproj*Qwen3-VL*.gguf"))
        if not candidates:
            raise FileNotFoundError(
                f"Не найден mmproj-файл {DEFAULT_MMPROJ_NAME} в {models_dir}"
            )
        mmproj_path = candidates[0]

    return model_path, mmproj_path


def parse_cues(path: Path) -> list[tuple[int, float, float, str]]:
    cues: list[tuple[int, float, float, str]] = []
    for raw in path.read_text(encoding="utf-8-sig", errors="replace").splitlines():
        parts = raw.split("\t", 3)
        if len(parts) < 4:
            continue
        try:
            number = int(parts[0].strip())
            start = float(parts[1].strip())
            end = float(parts[2].strip())
        except ValueError:
            continue
        text = " ".join(parts[3].split())
        if not text:
            continue
        cues.append((number, start, end, text))
    return cues


Phrase = tuple[int, float, float, str]


def group_phrases(cues: list[tuple[int, float, float, str]]) -> list[Phrase]:
    """Склеивает пословные реплики во фразы со сквозной нумерацией с 1.

    Фраза закрывается, если пауза до следующего слова длиннее PHRASE_PAUSE_SECS
    или в ней уже PHRASE_MAX_WORDS слов.
    """
    phrases: list[Phrase] = []
    words: list[str] = []
    start = end = 0.0
    for _number, cue_start, cue_end, text in sorted(cues, key=lambda cue: cue[1]):
        count = len(text.split())
        if words and (
            cue_start - end > PHRASE_PAUSE_SECS
            or len(words) + count > PHRASE_MAX_WORDS
        ):
            phrases.append((len(phrases) + 1, start, end, " ".join(words)))
            words = []
        if not words:
            start = cue_start
        words.append(text)
        end = max(end, cue_end)
    if words:
        phrases.append((len(phrases) + 1, start, end, " ".join(words)))
    return phrases


def phrase_line(phrase: Phrase) -> str:
    number, start, end, text = phrase
    return f"{number}. [{start:.1f}–{end:.1f}] {text}"


def split_windows(
    phrases: list[Phrase],
    budget: int = WINDOW_CHARS,
    overlap: float = WINDOW_OVERLAP_SECS,
) -> list[list[Phrase]]:
    """Режет фразы на окна по бюджету символов; соседние окна перекрываются."""
    windows: list[list[Phrase]] = []
    count = len(phrases)
    first = 0
    while first < count:
        end = first
        chars = 0
        while end < count:
            size = len(phrase_line(phrases[end])) + 1
            if end > first and chars + size > budget:
                break
            chars += size
            end += 1
        windows.append(phrases[first:end])
        if end >= count:
            break
        boundary = phrases[end - 1][2] - overlap
        back = end - 1
        while back - 1 > first and phrases[back - 1][1] >= boundary:
            back -= 1
        first = max(back, first + 1)
    return windows


def build_messages(window: list[Phrase]) -> list[dict]:
    """Собирает текстовый промпт для окна фраз (нумерация сквозная)."""
    lines = [phrase_line(phrase) for phrase in window]

    system_prompt = (
        "Ты — монтажёр коротких вертикальных видео для TikTok и YouTube Shorts. "
        "По субтитрам ролика найди все заставки, титры и рекламные вставки. "
        "Заставка — это вступление сериала или фильма, например показывающее студию,  "
        "важных для производства людей и т.п, титры - это концовка фильма или сериала, "
        "где показывают всех людей причастных к его соданию, так же могут показать студию и т.п. "
        "Реклама — это рекламная вставка, спонсорский блок, промокод, "
        "интеграция, баннер (причем баннер на весь экран или посередине экрана "
        "только в определенных кадрах, если баннер внизу видео причем во всех "
        "кадрах то это не считается) и т. п.; она тоже может встречаться в любом месте ролика. "
        "Отрезков может быть несколько. Каждый отрезок — это непрерывный диапазон "
        "нумерованных реплик: от номера первой реплики до номера последней реплики. "
        "Ответь только списком отрезков: в каждой строке два числа через пробел — "
        "номер первой и номер последней реплики отрезка. Если заставок и рекламы нет, "
        "ответь none. Не добавляй пояснений и других чисел."
    )
    user_prompt = (
        "Субтитры ролика (номер, время в секундах, текст):\n"
        + "\n".join(lines)
        + "\n\nНапиши номер первой и номер последней реплики каждого отрезка "
        "заставки или рекламы (по одному отрезку на строку) либо none."
    )
    return [
        {"role": "system", "content": system_prompt},
        {"role": "user", "content": user_prompt},
    ]


def parse_intro_choices(raw: str, low: int, high: int) -> list[tuple[int, int]]:
    """Достаёт пары (первая фраза, последняя фраза) заставок и рекламы.

    Номера ограничиваются диапазоном окна low…high (нумерация фраз сквозная).
    """
    text = re.sub(r"\x3cthink\x3e.*?\x3c/think\x3e", "", raw, flags=re.DOTALL | re.I).strip()
    if not text or text.lower().strip(" .!?") == "none":
        return []
    segments: list[tuple[int, int]] = []
    for raw_line in text.splitlines():
        line = raw_line.strip()
        if not line:
            continue
        # Убирает возможную нумерацию списка в начале строки («1. », «- », «• »).
        line = re.sub(r"^(?:[-*•]+\s*|\d+\s*[.)]\s*)+", "", line)
        numbers = [int(value) for value in re.findall(r"\d+", line)]
        if len(numbers) < 2:
            continue
        first, last = sorted(numbers[:2])
        if last < low or first > high:
            # Номера вне окна — модель ошиблась, такой отрезок игнорируем.
            continue
        first = max(low, first)
        last = min(high, last)
        segment = (first, last)
        if segment not in segments:
            segments.append(segment)
    return segments


def _run_hidden(command: list[str]) -> subprocess.CompletedProcess[str]:
    """Запускает дочерний процесс без мелькающего окна консоли в Windows."""
    kwargs: dict = {}
    if os.name == "nt":
        kwargs["creationflags"] = getattr(subprocess, "CREATE_NO_WINDOW", 0)
    return subprocess.run(
        command,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
        errors="replace",
        **kwargs,
    )


def _error_tail(text: str, limit: int = 800) -> str:
    cleaned = " ".join(text.split())
    return cleaned[-limit:] if len(cleaned) > limit else cleaned


def probe_duration(video_path: Path) -> float:
    """Длительность исходного видео в секундах через FFprobe."""
    command = [
        "ffprobe",
        "-v",
        "error",
        "-show_entries",
        "format=duration",
        "-of",
        "default=nokey=1:noprint_wrappers=1",
        str(video_path),
    ]
    try:
        result = _run_hidden(command)
    except OSError as error:
        raise RuntimeError(
            f"Не удалось запустить FFprobe для определения длительности: {error}"
        ) from error
    if result.returncode != 0:
        raise RuntimeError(
            "FFprobe не смог определить длительность видео: "
            + _error_tail(result.stderr)
        )
    lines = [line.strip() for line in result.stdout.splitlines() if line.strip()]
    try:
        duration = float(lines[0]) if lines else 0.0
    except ValueError as error:
        raise RuntimeError("FFprobe вернул некорректную длительность видео.") from error
    if not math.isfinite(duration) or duration <= 0.0:
        raise RuntimeError("FFprobe вернул пустую длительность видео.")
    return duration


def no_text_gaps(
    cues: list[tuple[int, float, float, str]],
    duration: float,
    min_gap: float = MIN_NO_TEXT_GAP_SECS,
) -> list[tuple[float, float]]:
    """Непрерывные участки видео без текста субтитров длиннее min_gap секунд."""
    duration = max(0.0, float(duration))
    if duration <= 0.0:
        return []
    covered: list[tuple[float, float]] = []
    for _, start, end, _text in cues:
        start = min(max(float(start), 0.0), duration)
        end = min(max(float(end), start), duration)
        if end > start:
            covered.append((start, end))
    covered.sort(key=lambda item: item[0])

    merged: list[tuple[float, float]] = []
    for start, end in covered:
        if merged and start <= merged[-1][1] + 1e-3:
            if end > merged[-1][1]:
                merged[-1] = (merged[-1][0], end)
        else:
            merged.append((start, end))

    gaps: list[tuple[float, float]] = []
    cursor = 0.0
    for start, end in merged:
        if start - cursor > min_gap + 1e-6:
            gaps.append((cursor, start))
        if end > cursor:
            cursor = end
    if duration - cursor > min_gap + 1e-6:
        gaps.append((cursor, duration))
    return gaps


def gap_frame_seconds(start: float, end: float) -> list[int]:
    """Целые секунды кадров по одному в секунду для участка [start, end]."""
    # Кадр секунды k берётся в точке k + 0.5, то есть в середине этой секунды.
    first = math.ceil(start - 0.5)
    last = math.ceil(end - 0.5) - 1
    if last < first:
        return []
    return list(range(first, last + 1))


def chunk_seconds(
    seconds: list[int],
    max_frames: int = MAX_VISUAL_FRAMES,
    overlap: int = VISUAL_CHUNK_OVERLAP,
) -> list[list[int]]:
    """Делит секунды на пачки по max_frames кадров с перекрытием в один кадр."""
    if not seconds:
        return []
    if len(seconds) <= max_frames:
        return [seconds]
    step = max(1, max_frames - max(0, overlap))
    chunks: list[list[int]] = []
    index = 0
    while index < len(seconds):
        chunks.append(seconds[index : index + max_frames])
        if index + max_frames >= len(seconds):
            break
        index += step
    return chunks


def extract_visual_frame(video_path: Path, timestamp: float, output_path: Path) -> None:
    """Извлекает один уменьшенный кадр видео в JPEG через FFmpeg."""
    command = [
        "ffmpeg",
        "-hide_banner",
        "-loglevel",
        "error",
        "-y",
        "-ss",
        f"{max(0.0, timestamp):.3f}",
        "-i",
        str(video_path),
        "-frames:v",
        "1",
        "-an",
        "-vf",
        f"scale={VISUAL_FRAME_WIDTH}:-2:flags=lanczos",
        "-q:v",
        "4",
        str(output_path),
    ]
    try:
        result = _run_hidden(command)
    except OSError as error:
        raise RuntimeError(f"Не удалось запустить FFmpeg для извлечения кадра: {error}") from error
    if result.returncode != 0:
        raise RuntimeError(
            f"FFmpeg не смог извлечь кадр на {timestamp:.3f} с: "
            + _error_tail(result.stderr)
        )
    if not output_path.is_file() or output_path.stat().st_size == 0:
        raise RuntimeError(
            f"FFmpeg не создал кадр на {timestamp:.3f} с: {output_path}"
        )


def _frame_data_url(frame_path: Path) -> str:
    mime = mimetypes.guess_type(frame_path.name)[0] or "image/jpeg"
    if mime not in ("image/jpeg", "image/png", "image/webp"):
        mime = "image/jpeg"
    encoded = base64.b64encode(frame_path.read_bytes()).decode("ascii")
    return f"data:{mime};base64,{encoded}"


def build_visual_messages(
    frames: list[Path],
    candidate: bool = False,
) -> list[dict]:
    """Промпт для Qwen3-VL: кадры с относительной нумерацией 1…N."""
    count = len(frames)
    if candidate:
        system_prompt = (
            "Ты — монтажёр коротких вертикальных видео для TikTok и YouTube Shorts. "
            "Тебе показывают кадры отрезка, который по субтитрам мог быть заставкой, титрами "
            "или рекламой. Проверь только по кадрам, действительно ли это заставка "
            "(вступление сериала или фильма, например показывающее студию,  "
            "важных для производства людей и т.п), реклама (рекламная вставка, спонсорский "
            "блок, промокод, интеграция, баннер (причем баннер на весь экран или посередине "
            "экрана только в определенных кадрах, если баннер внизу видео причем во всех "
            "кадрах то это не считается) и т. п.) или титры (концовка фильма или сериала, "
            "где показывают всех людей причастных к его соданию, так же могут показать студию и т.п.). "
            "Если на кадрах обычные сцены "
            "основного ролика — люди разговаривают, идёт действие, показана природа, "
            "интерфейс игры и т. п., или если присутствует реклама, показываются например имена людей, "
            "причастных к производсту сериала или фильма, но это происходит поверх вышеперечисленного "
            "— это не заставка и не реклама, даже если по "
            "субтитрам отрезок похож на вступление; в этом случае ответь none. "
            "Кадры пронумерованы подряд, начиная с 1 (номер указан в подписи кадра). "
            "Если заставка, титры или реклама подтверждается, ответь только строками "
            "вида «начало конец» — номер первого и номер последнего кадра с "
            "заставкой, титрами или рекламой включительно. Например, если она видна на "
            "кадрах с 3-го по 6-й включительно, напиши: 3 6. Если она "
            "занимает весь показанный участок, укажи 1 и номер последнего кадра. "
            "Если заставки, титров и рекламы на кадрах нет, ответь none. "
            "Не добавляй пояснений и других чисел."
        )
        user_intro = (
            "Отрезок-кандидат из субтитров. Кадры идут подряд по времени. "
            f"Всего кадров: {count}. Отвечай номерами кадров от 1 до {count}."
        )
    else:
        system_prompt = (
            "Ты — монтажёр коротких вертикальных видео для TikTok и YouTube Shorts. "
            "Тебе показывают кадры исходного видео из участка, где нет субтитров (речи): "
            "по одному кадру с каждой секунды. Определи, есть ли на этих кадрах заставка "
            "(вступление сериала или фильма, например показывающее студию,  "
            "важных для производства людей и т.п), титры (концовка фильма или сериала, "
            "где показывают всех людей причастных к его соданию, так же могут показать студию и т.п.) "
            "или реклама (рекламная вставка, спонсорский блок, промокод, интеграция, "
            "баннер (причем баннер на весь экран или посередине экрана только в определенных кадрах, "
            "если баннер внизу видео причем во всех кадрах то это не считается) и т. п.)). "
            "Обычные кадры основного ролика, рекалму или имена важных для производства "
            "людей если это показывается поверх кадров обычого ролика, даже без речи, "
            "заставкой или рекламой не считай. Кадры пронумерованы подряд, начиная с 1 "
            "(номер указан в подписи кадра). Если заставка, титры или реклама есть, ответь "
            "только строками вида «начало конец» — номер первого и номер последнего "
            "кадра с заставкой, титрами или рекламой включительно. Например, если она видна на "
            "кадрах с 3-го по 6-й включительно, напиши: 3 6. Если она "
            "занимает весь показанный участок, укажи 1 и номер последнего кадра. "
            "Если заставки, титров и рекламы на кадрах нет, ответь none. "
            "Не добавляй пояснений и других чисел."
        )
        user_intro = (
            f"Участок без текста, кадры идут подряд по времени. "
            f"Всего кадров: {count}. Отвечай номерами кадров от 1 до {count}."
        )
    content: list[dict] = [
        {
            "type": "text",
            "text": user_intro,
        }
    ]
    for number, frame_path in enumerate(frames, start=1):
        content.append({"type": "text", "text": f"Кадр {number}:"})
        content.append(
            {
                "type": "image_url",
                "image_url": {"url": _frame_data_url(frame_path)},
            }
        )
    content.append(
        {
            "type": "text",
            "text": (
                "Напиши номера первого и последнего кадра заставки, титров или "
                "рекламы включительно (по строке «начало конец» на каждый отрезок) "
                "либо none."
            ),
        }
    )
    return [
        {"role": "system", "content": system_prompt},
        {"role": "user", "content": content},
    ]


def parse_visual_segments(
    raw: str,
    frame_count: int,
) -> list[tuple[int, int]]:
    """Разбирает ответ модели: пары (первый, последний кадр) от 1 до frame_count."""
    text = re.sub(r"\x3cthink\x3e.*?\x3c/think\x3e", "", raw, flags=re.DOTALL | re.I).strip()
    if not text or text.lower().strip(" .!?") == "none":
        return []
    segments: list[tuple[int, int]] = []
    for raw_line in text.splitlines():
        line = raw_line.strip()
        if not line:
            continue
        line = re.sub(r"^(?:[-*•]+\s+|\d+\s*[.)]\s+)", "", line)
        if line.lower().strip(" .!?") == "none":
            continue
        numbers = [
            int(round(float(value.replace(",", "."))))
            for value in re.findall(r"\d+(?:[.,]\d+)?", line)
        ]
        if len(numbers) < 2:
            continue
        start = numbers[0]
        end = numbers[1]
        if start > end:
            start, end = end, start
        if end < 1 or start > frame_count:
            continue
        start = max(start, 1)
        end = min(end, frame_count)
        if (start, end) not in segments:
            segments.append((start, end))
    return merge_inclusive_segments(segments)


def merge_inclusive_segments(
    segments: list[tuple[int, int]],
    fill: int = 0,
) -> list[tuple[int, int]]:
    """Склеивает пересекающиеся и соседние отрезки включительно.

    ``fill`` — сколько пропущенных элементов подряд между двумя отрезками
    заполняется (1 — одиночный «провал» между двумя найденными кадрами).
    """
    if not segments:
        return []
    ordered = sorted(segments, key=lambda segment: (segment[0], segment[1]))
    merged: list[tuple[int, int]] = [ordered[0]]
    for start, end in ordered[1:]:
        last_start, last_end = merged[-1]
        if start <= last_end + 1 + max(0, fill):
            merged[-1] = (last_start, max(last_end, end))
        else:
            merged.append((start, end))
    return merged


def merge_cut_ranges(ranges: list[tuple[float, float]]) -> list[tuple[float, float]]:
    """Объединяет пересекающиеся и соприкасающиеся вырезаемые интервалы."""
    cleaned: list[tuple[float, float]] = []
    for start, end in ranges:
        start = max(0.0, float(start))
        end = max(0.0, float(end))
        if start > end:
            start, end = end, start
        if end - start > MIN_CUT_SECS:
            cleaned.append((start, end))
    cleaned.sort(key=lambda item: item[0])
    merged: list[tuple[float, float]] = []
    for start, end in cleaned:
        if merged and start <= merged[-1][1] + 1e-3:
            merged[-1] = (merged[-1][0], max(merged[-1][1], end))
        else:
            merged.append((start, end))
    return merged


def _complete(llm, messages: list[dict], max_tokens: int) -> str:
    response = llm.create_chat_completion(
        messages=messages,
        max_tokens=max_tokens,
        temperature=0.0,
        top_p=0.9,
    )
    return str(response["choices"][0]["message"]["content"] or "")


def is_context_error(error: BaseException) -> bool:
    """Запрос не поместился в контекст модели (n_ctx)."""
    message = str(error).lower()
    return "exceed" in message and ("n_ctx" in message or "context" in message)


def detect_intro_text(
    llm,
    window: list[Phrase],
    errors: list[str],
    swallow: bool,
) -> list[tuple[float, float]]:
    """Ищет заставки и рекламу по фразам окна; возвращает интервалы в секундах.

    Если запрос не поместился в контекст, окно делится пополам, и половинки
    отправляются по отдельности (и так далее, пока не поместятся). Остальные
    сбои записываются в errors и не прерывают работу (swallow=True).
    """
    if not window:
        return []
    low, high = window[0][0], window[-1][0]
    try:
        raw_content = _complete(llm, build_messages(window), 128)
    except Exception as error:  # noqa: BLE001
        if is_context_error(error):
            if len(window) == 1:
                errors.append(
                    f"Не хватило токенов (n_ctx={QWEN_CONTEXT_SIZE}) на фразу "
                    f"{low} ({window[0][1]:.1f}–{window[0][2]:.1f} с) в текстовом "
                    f"запросе по субтитрам: {error}"
                )
                return []
            if len(window) == 2:
                parts = [window[:1], window[1:]]
            else:
                middle = len(window) // 2
                parts = [window[: middle + 1], window[middle:]]
            found: list[tuple[float, float]] = []
            for part in parts:
                found.extend(detect_intro_text(llm, part, errors, swallow))
            return found
        if not swallow:
            raise
        errors.append(
            f"Текстовый запрос по субтитрам (фразы {low}–{high}, "
            f"{window[0][1]:.1f}–{window[-1][2]:.1f} с) не удался: {error}"
        )
        return []

    segments: list[tuple[float, float]] = []
    for first, last in parse_intro_choices(raw_content, low, high):
        start = window[first - low][1]
        end = window[last - low][2]
        if end > start and (start, end) not in segments:
            segments.append((start, end))
    if segments:
        return segments
    cleaned = re.sub(
        r"\x3cthink\x3e.*?\x3c/think\x3e", "", raw_content, flags=re.DOTALL | re.I
    ).strip()
    if not cleaned or cleaned.lower().strip(" .!?") == "none":
        return []
    errors.append(
        f"Неожиданный ответ Qwen по субтитрам (фразы {low}–{high}): {cleaned[:200]}"
    )
    return []


def detect_intro_frames(
    llm,
    frames: list[tuple[float, float, Path]],
    errors: list[str],
    swallow: bool,
    candidate: bool = False,
) -> list[tuple[float, float]]:
    """Проверяет кадры участка и возвращает интервалы для вырезания.

    ``frames`` — кадры по порядку: (начало, конец, файл), где начало и конец —
    отрезок времени видео, который представляет кадр. Модели кадры показываются
    под номерами 1…N, а её ответ переводится обратно в секунды видео.

    Если между двумя кадрами с заставкой, рекламой или титрами оказался один
    кадр, который модель посчитала обычным, он тоже считается заставкой.

    ``candidate=True`` — кадры отрезка, который по субтитрам мог быть заставкой
    или рекламой; модель подтверждает или отклоняет его только по картинке.
    """
    found: list[tuple[int, int]] = []
    for chunk in chunk_seconds(list(range(len(frames)))):
        offset = chunk[0]
        first_time = frames[chunk[0]][0]
        last_time = frames[chunk[-1]][1]
        messages = build_visual_messages(
            [frames[index][2] for index in chunk], candidate=candidate
        )
        try:
            raw_content = _complete(llm, messages, 160)
        except Exception as error:  # noqa: BLE001
            if is_context_error(error):
                errors.append(
                    f"Не хватило токенов (n_ctx={QWEN_CONTEXT_SIZE}) на "
                    f"{len(chunk)} кадр(ов) {first_time:.1f}–{last_time:.1f} с "
                    f"в запросе по кадрам: {error}"
                )
                continue
            if not swallow:
                raise
            errors.append(
                f"Запрос по кадрам {first_time:.1f}–{last_time:.1f} с не удался: {error}"
            )
            continue
        for first, last in parse_visual_segments(raw_content, len(chunk)):
            # Относительные номера кадров пачки → индексы в общем списке.
            found.append((offset + first - 1, offset + last - 1))
    ranges: list[tuple[float, float]] = []
    for first, last in merge_inclusive_segments(found, fill=1):
        start = frames[first][0]
        end = frames[last][1]
        if end - start > MIN_CUT_SECS:
            ranges.append((start, end))
    return ranges


def detect_intro(
    cues: list[tuple[int, float, float, str]],
    models_dir: Path,
    video_path: Path | None = None,
    duration: float | None = None,
) -> tuple[list[tuple[float, float]], list[str]]:
    """Возвращает найденные интервалы и список предупреждений (сбои запросов)."""
    if not cues:
        return [], []

    try:
        from llama_cpp import Llama
        from llama_cpp.llama_chat_format import MTMDChatHandler
    except ImportError as error:
        raise RuntimeError(
            "Не установлен пакет llama-cpp-python. Установите его командой: "
            "python -m pip install llama-cpp-python"
        ) from error

    model_path, mmproj_path = locate_qwen_files(models_dir)
    phrases = group_phrases(cues)
    if not phrases:
        return [], []

    if video_path is not None:
        if not video_path.is_file():
            raise FileNotFoundError(
                f"Видео для поиска заставки по кадрам не найдено: {video_path}"
            )
        if duration is None or not math.isfinite(duration) or duration <= 0.0:
            duration = probe_duration(video_path)

    temp_dir_obj = None
    frame_cache: dict[float, Path | None] = {}

    def grab_frame(timestamp: float) -> Path | None:
        """Один кадр на момент timestamp; None, если извлечь не удалось."""
        nonlocal temp_dir_obj
        key = round(timestamp, 3)
        if key in frame_cache:
            return frame_cache[key]
        if temp_dir_obj is None:
            temp_dir_obj = tempfile.TemporaryDirectory(
                prefix="video-studio-intro-frames-"
            )
        frame_path = Path(temp_dir_obj.name) / f"frame{len(frame_cache):06d}.jpg"
        try:
            extract_visual_frame(video_path, timestamp, frame_path)
        except Exception:  # noqa: BLE001
            frame_path = None
        frame_cache[key] = frame_path
        return frame_path

    def frames_for(start: float, end: float) -> list[tuple[float, float, Path]]:
        """Кадры участка по одному в секунду: (начало, конец, файл).

        Участок короче секунды (без «целых» секунд) проверяется одним кадром из
        его середины. Кадры, которые не удалось извлечь, пропускаются; если не
        удалось ни одного — возвращается пустой список (участок пропускается).
        """
        if video_path is None:
            return []
        sample_start = max(0.0, start)
        sample_end = max(sample_start, end)
        if duration is not None and math.isfinite(duration) and duration > 0.0:
            sample_end = min(sample_end, float(duration))
        seconds = gap_frame_seconds(sample_start, sample_end)
        spans: list[tuple[float, float, float]] = []
        if seconds:
            for second in seconds:
                spans.append(
                    (
                        max(sample_start, float(second)),
                        min(sample_end, float(second) + 1.0),
                        second + 0.5,
                    )
                )
        else:
            middle = (sample_start + sample_end) / 2.0
            spans.append((sample_start, sample_end, middle))
        frames: list[tuple[float, float, Path]] = []
        for span_start, span_end, timestamp in spans:
            frame_path = grab_frame(timestamp)
            if frame_path is not None:
                frames.append((span_start, span_end, frame_path))
        return frames

    try:
        last_error: Exception | None = None
        for use_gpu, gpu_layers in ((True, -1), (False, 0)):
            llm = None
            try:
                chat_handler = MTMDChatHandler(
                    clip_model_path=str(mmproj_path),
                    verbose=False,
                    use_gpu=use_gpu,
                )
                llm = Llama(
                    model_path=str(model_path),
                    chat_handler=chat_handler,
                    n_ctx=QWEN_CONTEXT_SIZE,
                    n_gpu_layers=gpu_layers,
                    verbose=False,
                )
                ranges: list[tuple[float, float]] = []
                errors: list[str] = []
                # На GPU неожиданный сбой запроса (например, нехватка видеопамяти)
                # даёт повторную попытку на CPU; на CPU сбои копятся в errors.
                swallow = not use_gpu
                # 1. Отрезки-кандидаты по субтитрам: текст режется на окна с
                # перекрытием, каждый найденный отрезок проверяем по кадрам,
                # чтобы обычный разговор или приветствие не вырезались вслепую.
                candidates: list[tuple[float, float]] = []
                for window in split_windows(phrases):
                    candidates.extend(detect_intro_text(llm, window, errors, swallow))
                for start, end in merge_cut_ranges(candidates):
                    frames = frames_for(start, end)
                    if not frames:
                        # Кадр не удалось извлечь — отрезок пропускаем.
                        continue
                    ranges.extend(
                        detect_intro_frames(
                            llm, frames, errors, swallow, candidate=True
                        )
                    )
                # 2. Участки без текста длительнее 5 секунд.
                if video_path is not None:
                    for start, end in no_text_gaps(cues, float(duration)):
                        frames = frames_for(start, end)
                        if not frames:
                            continue
                        ranges.extend(
                            detect_intro_frames(
                                llm, frames, errors, swallow, candidate=False
                            )
                        )
                return merge_cut_ranges(ranges), list(dict.fromkeys(errors))
            except Exception as error:  # noqa: BLE001
                last_error = error
                continue
            finally:
                if llm is not None:
                    try:
                        llm.close()
                    except Exception:  # noqa: BLE001
                        pass

        raise RuntimeError(f"Не удалось выполнить запрос к Qwen3-VL-4B: {last_error}")
    finally:
        if temp_dir_obj is not None:
            temp_dir_obj.cleanup()


def main() -> int:
    parser = argparse.ArgumentParser(
        description=(
            "Find intro and ad timecodes via local Qwen3-VL-4B: subtitle "
            "candidates are verified by frames, and frames from no-text gaps "
            "longer than 5 seconds are checked as well."
        )
    )
    parser.add_argument(
        "--subtitles-file",
        type=Path,
        required=True,
        help="UTF-8 TSV file: number<TAB>start<TAB>end<TAB>text",
    )
    parser.add_argument(
        "--video",
        type=Path,
        default=None,
        help=(
            "Source video for verifying subtitle candidates and checking frames "
            "in no-text gaps longer than 5 seconds"
        ),
    )
    parser.add_argument(
        "--duration",
        type=float,
        default=None,
        help="Video duration in seconds (probed with FFprobe when omitted)",
    )
    parser.add_argument(
        "--models-dir",
        type=Path,
        default=DEFAULT_MODELS_DIR,
        help="Directory containing Qwen3-VL-4B GGUF and mmproj files",
    )
    parser.add_argument(
        "--output",
        type=Path,
        default=None,
        help="Optional UTF-8 output file for intro timecodes",
    )
    args = parser.parse_args()

    if not args.subtitles_file.is_file():
        print(
            f"Файл субтитров не найден: {args.subtitles_file}",
            file=sys.stderr,
            flush=True,
        )
        return 1

    try:
        cues = parse_cues(args.subtitles_file)
        if not cues:
            raise RuntimeError("В файле нет реплик субтитров для поиска заставки.")
        found, warnings = detect_intro(
            cues, args.models_dir, args.video, args.duration
        )
    except Exception as error:  # noqa: BLE001
        print(str(error), file=sys.stderr, flush=True)
        return 1

    if not found:
        result = "none\n"
    else:
        result = "".join(f"{start:.3f} {end:.3f}\n" for start, end in found)
    # Предупреждения (сбои отдельных запросов, нехватка токенов) идут строками
    # «# …»: приложение показывает их в журнале.
    for warning in warnings:
        result += "# " + " ".join(warning.split()) + "\n"

    if args.output is not None:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(result, encoding="utf-8")
    else:
        sys.stdout.write(result)
        sys.stdout.flush()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
