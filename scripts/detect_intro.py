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
QWEN_CONTEXT_SIZE = 8192
MAX_CUES = 600
MAX_CHARS = 10000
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


def build_messages(
    cues: list[tuple[int, float, float, str]],
) -> tuple[list[dict], int]:
    """Собирает промпт и возвращает его вместе с числом реплик, попавших в текст."""
    lines: list[str] = []
    total_chars = 0
    for number, start, end, text in cues[:MAX_CUES]:
        line = f"{number}. [{start:.2f}–{end:.2f}] {text}"
        if lines and total_chars + len(line) > MAX_CHARS:
            break
        lines.append(line)
        total_chars += len(line)
    included = len(lines)

    system_prompt = (
        "Ты — монтажёр коротких вертикальных видео для TikTok и YouTube Shorts. "
        "По субтитрам ролика найди все заставки (вступления) и рекламные вставки. "
        "Заставка — это приветствие, представление автора, логотип, просьба "
        "подписаться, вступление сериала или фильма, разговор ни о чём перед основной "
        "темой; она не обязательно начинается с первой реплики и может быть в любом "
        "месте ролика (например, в сериале или фильме заставка идёт после начальной "
        "сцены). Реклама — это рекламная вставка, спонсорский блок, промокод, "
        "интеграция и т. п.; она тоже может встречаться в любом месте ролика. "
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
    ], included


def parse_intro_choices(raw: str, count: int) -> list[tuple[int, int]]:
    """Достаёт пары (первая реплика, последняя реплика) заставок и рекламы."""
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
        first = max(1, min(count, numbers[0]))
        last = max(1, min(count, numbers[1]))
        if first > last:
            first, last = last, first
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
    frames: list[tuple[int, Path]],
    candidate: bool = False,
) -> list[dict]:
    """Промпт для Qwen3-VL: кадры по одному в секунду с подписями секунд."""
    count = len(frames)
    if candidate:
        system_prompt = (
            "Ты — монтажёр коротких вертикальных видео для TikTok и YouTube Shorts. "
            "Тебе показывают кадры отрезка, который по субтитрам мог быть заставкой "
            "или рекламой. Проверь только по кадрам, действительно ли это заставка "
            "(вступление, шапка, титульная карточка, логотип канала, нарезка анонсов, "
            "представление автора, вступление сериала или фильма) или реклама "
            "(рекламная вставка, спонсорский блок, промокод, логотип или продукт "
            "бренда, призыв купить или подписаться). Если на кадрах обычные сцены "
            "основного ролика — люди разговаривают, идёт действие, показана природа, "
            "интерфейс игры и т. п., — это не заставка и не реклама, даже если по "
            "субтитрам отрезок похож на вступление; в этом случае ответь none. "
            "Секунды отсчитываются от начала исходного видео и указаны в подписях "
            "кадров. Если заставка или реклама подтверждается, ответь только строками "
            "вида «начало конец» — целые секунды первого и последнего кадра с "
            "заставкой или рекламой включительно. Например, если она видна на кадрах "
            "с секундой 12 по секунду 17 включительно, напиши: 12 17. Если она "
            "занимает весь показанный участок, укажи первую и последнюю секунду из "
            "показанных кадров. Если заставки и рекламы на кадрах нет, ответь none. "
            "Не добавляй пояснений и других чисел."
        )
        user_intro = (
            "Отрезок-кандидат из субтитров. Кадры идут подряд по одному в секунду. "
            f"Всего кадров: {count}. Используй абсолютные секунды исходного видео "
            "из подписей (не порядковые номера кадров)."
        )
    else:
        system_prompt = (
            "Ты — монтажёр коротких вертикальных видео для TikTok и YouTube Shorts. "
            "Тебе показывают кадры исходного видео из участка, где нет субтитров (речи): "
            "по одному кадру с каждой секунды. Определи, есть ли на этих кадрах заставка "
            "(вступление, шапка, титульная карточка, логотип канала, нарезка анонсов, "
            "представление автора, вступление сериала или фильма) или реклама (рекламная "
            "вставка, спонсорский блок, промокод, логотип или продукт бренда, призыв "
            "купить или подписаться). Обычные кадры основного ролика, даже без речи, "
            "заставкой или рекламой не считай. Секунды отсчитываются от начала исходного "
            "видео и указаны в подписях кадров. Если заставка или реклама есть, ответь "
            "только строками вида «начало конец» — целые секунды первого и последнего "
            "кадра с заставкой или рекламой включительно. Например, если она видна на "
            "кадрах с секундой 12 по секунду 17 включительно, напиши: 12 17. Если она "
            "занимает весь показанный участок, укажи первую и последнюю секунду из "
            "показанных кадров. Если заставки и рекламы на кадрах нет, ответь none. "
            "Не добавляй пояснений и других чисел."
        )
        user_intro = (
            f"Участок без текста, кадры идут подряд по одному в секунду. "
            f"Всего кадров: {count}. Используй абсолютные секунды исходного "
            "видео из подписей (не порядковые номера кадров)."
        )
    content: list[dict] = [
        {
            "type": "text",
            "text": user_intro,
        }
    ]
    for second, frame_path in frames:
        content.append({"type": "text", "text": f"Секунда {second}:"})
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
                "Напиши секунды начала и конца заставки или рекламы включительно "
                "(по строке «начало конец» на каждый отрезок) либо none."
            ),
        }
    )
    return [
        {"role": "system", "content": system_prompt},
        {"role": "user", "content": content},
    ]


def _replace_timecode(match: re.Match[str]) -> str:
    hours = match.group(3)
    if hours is not None:
        total = int(match.group(1)) * 3600 + int(match.group(2)) * 60 + int(hours)
    else:
        total = int(match.group(1)) * 60 + int(match.group(2))
    return str(total)


def parse_visual_segments(
    raw: str,
    min_second: int,
    max_second: int,
) -> list[tuple[int, int]]:
    """Разбирает ответ модели по кадрам: пары (секунда начала, конца) включительно."""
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
        line = re.sub(r"\b(\d{1,2}):(\d{2})(?::(\d{2}))?\b", _replace_timecode, line)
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
        if end < min_second or start > max_second:
            continue
        start = max(start, min_second)
        end = min(end, max_second)
        if (start, end) not in segments:
            segments.append((start, end))
    return merge_inclusive_segments(segments)


def merge_inclusive_segments(segments: list[tuple[int, int]]) -> list[tuple[int, int]]:
    """Склеивает пересекающиеся и соседние отрезки в секундах включительно."""
    if not segments:
        return []
    ordered = sorted(segments, key=lambda segment: (segment[0], segment[1]))
    merged: list[tuple[int, int]] = [ordered[0]]
    for start, end in ordered[1:]:
        last_start, last_end = merged[-1]
        if start <= last_end + 1:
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


def detect_intro_text(
    llm,
    cues: list[tuple[int, float, float, str]],
    messages: list[dict],
    included_count: int,
) -> list[tuple[float, float]]:
    """Ищет заставки и рекламу по субтитрам; возвращает интервалы в секундах."""
    raw_content = _complete(llm, messages, 128)
    choices = parse_intro_choices(raw_content, included_count)
    segments: list[tuple[float, float]] = []
    for first, last in choices:
        start = cues[first - 1][1]
        end = cues[last - 1][2]
        if end > start and (start, end) not in segments:
            segments.append((start, end))
    if segments:
        return segments
    cleaned = re.sub(
        r"\x3cthink\x3e.*?\x3c/think\x3e", "", raw_content, flags=re.DOTALL | re.I
    ).strip()
    if not cleaned or cleaned.lower().strip(" .!?") == "none":
        return []
    raise RuntimeError(
        "Qwen вернул неожиданный ответ при поиске заставки по субтитрам: "
        f"{cleaned[:200]}"
    )


def detect_intro_frames(
    llm,
    gap_start: float,
    gap_end: float,
    seconds: list[int],
    frame_paths: dict[int, Path],
    candidate: bool = False,
) -> list[tuple[float, float]]:
    """Проверяет кадры участка и возвращает интервалы для вырезания.

    ``candidate=True`` — кадры отрезка, который по субтитрам мог быть заставкой
    или рекламой; модель подтверждает или отклоняет его только по картинке.
    """
    found: list[tuple[int, int]] = []
    for chunk in chunk_seconds(seconds):
        frames = [(second, frame_paths[second]) for second in chunk]
        messages = build_visual_messages(frames, candidate=candidate)
        raw_content = _complete(llm, messages, 160)
        found.extend(parse_visual_segments(raw_content, chunk[0], chunk[-1]))
    merged = merge_inclusive_segments(found)
    ranges: list[tuple[float, float]] = []
    for start_second, end_second in merged:
        start = max(gap_start, float(start_second))
        # Кадр секунды end_second показывает середину этой секунды, поэтому
        # вырезаем её целиком, не выходя за границы участка.
        end = min(gap_end, float(end_second) + 1.0)
        if end - start > MIN_CUT_SECS:
            ranges.append((start, end))
    return ranges


def detect_intro(
    cues: list[tuple[int, float, float, str]],
    models_dir: Path,
    video_path: Path | None = None,
    duration: float | None = None,
) -> list[tuple[float, float]]:
    if not cues:
        return []

    try:
        from llama_cpp import Llama
        from llama_cpp.llama_chat_format import MTMDChatHandler
    except ImportError as error:
        raise RuntimeError(
            "Не установлен пакет llama-cpp-python. Установите его командой: "
            "python -m pip install llama-cpp-python"
        ) from error

    model_path, mmproj_path = locate_qwen_files(models_dir)
    messages, included_count = build_messages(cues)
    if included_count <= 0:
        return []

    if video_path is not None:
        if not video_path.is_file():
            raise FileNotFoundError(
                f"Видео для поиска заставки по кадрам не найдено: {video_path}"
            )
        if duration is None or not math.isfinite(duration) or duration <= 0.0:
            duration = probe_duration(video_path)

    temp_dir_obj = None
    frame_cache: dict[int, Path] = {}

    def frames_for(start: float, end: float) -> tuple[list[int], dict[int, Path]]:
        """Кадры по одному в секунду для участка; каждый кадр извлекается один раз."""
        nonlocal temp_dir_obj
        sample_start = max(0.0, start)
        sample_end = max(sample_start, end)
        if duration is not None and math.isfinite(duration) and duration > 0.0:
            sample_end = min(sample_end, float(duration))
        seconds = gap_frame_seconds(sample_start, sample_end)
        if not seconds or video_path is None:
            return seconds, {}
        if temp_dir_obj is None:
            temp_dir_obj = tempfile.TemporaryDirectory(
                prefix="video-studio-intro-frames-"
            )
        temp_dir = Path(temp_dir_obj.name)
        paths: dict[int, Path] = {}
        for second in seconds:
            frame_path = frame_cache.get(second)
            if frame_path is None:
                frame_path = temp_dir / f"sec{second:06d}.jpg"
                extract_visual_frame(video_path, second + 0.5, frame_path)
                frame_cache[second] = frame_path
            paths[second] = frame_path
        return seconds, paths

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
                # 1. Отрезки-кандидаты по субтитрам: каждый проверяем по кадрам,
                # чтобы обычный разговор или приветствие не вырезались вслепую.
                for start, end in detect_intro_text(
                    llm, cues, messages, included_count
                ):
                    seconds, paths = frames_for(start, end)
                    if not paths:
                        # Слишком короткий отрезок — кадрами не проверить,
                        # доверяем результату по субтитрам.
                        ranges.append((start, end))
                        continue
                    ranges.extend(
                        detect_intro_frames(
                            llm, start, end, seconds, paths, candidate=True
                        )
                    )
                # 2. Участки без текста длительнее 5 секунд.
                if video_path is not None:
                    for start, end in no_text_gaps(cues, float(duration)):
                        seconds, paths = frames_for(start, end)
                        if not paths:
                            continue
                        ranges.extend(
                            detect_intro_frames(
                                llm, start, end, seconds, paths, candidate=False
                            )
                        )
                return merge_cut_ranges(ranges)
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
        found = detect_intro(cues, args.models_dir, args.video, args.duration)
    except Exception as error:  # noqa: BLE001
        print(str(error), file=sys.stderr, flush=True)
        return 1

    if not found:
        result = "none\n"
    else:
        result = "".join(f"{start:.3f} {end:.3f}\n" for start, end in found)

    if args.output is not None:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(result, encoding="utf-8")
    else:
        sys.stdout.write(result)
        sys.stdout.flush()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
