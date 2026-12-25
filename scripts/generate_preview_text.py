# -*- coding: utf-8 -*-
"""Генерация короткого текста для превью ролика через локальную Qwen3-VL-4B.

Скрипт устроен так же, как generate_description.py, но возвращает только
текст для превью (обложки) — без хештегов и без их подстановки.
"""

from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

DEFAULT_MODELS_DIR = Path(__file__).resolve().parent.parent / "models"
DEFAULT_MODEL_NAME = "Qwen3-VL-4B-Instruct-Q4_K_M.gguf"
DEFAULT_MMPROJ_NAME = "mmproj-Qwen3-VL-4B-F16.gguf"
MAX_SUBTITLES_CHARS = 3500
MAX_PREVIEW_TEXT_CHARS = 120
FALLBACK_PREVIEW_TEXT = "Яркий момент"


def locate_qwen_files(models_dir: Path) -> tuple[Path, Path]:
    """Находит оба файла модели Qwen3-VL-4B (основную модель и mmproj)."""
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


def _strip_labels(line: str) -> str:
    """Убирает служебные подписи вроде «Превью:» или «Текст для превью:»."""
    cleaned = re.sub(
        r"^(текст\s+для\s+превью|текст\s+превью|надпись\s+для\s+превью|"
        r"надпись\s+на\s+превью|превью|preview\s+text|preview|"
        r"заголовок|title|описание|description)\s*[:\-—–]\s*",
        "",
        line,
        flags=re.IGNORECASE,
    )
    return cleaned.strip()


def normalize_generated_output(raw_text: str, keywords: str) -> str:
    """Очищает ответ модели: одна строка короткого текста, без хештегов."""
    text = re.sub(r"<think>.*?</think>", "", raw_text, flags=re.DOTALL | re.IGNORECASE)
    text = re.sub(r"<think>.*$", "", text, flags=re.DOTALL | re.IGNORECASE)
    text = text.replace("\r\n", "\n").replace("\r", "\n")
    # Хештеги не нужны на превью: убираем их целиком, даже если модель их добавила.
    text = re.sub(r"#[^\s#]+", " ", text)

    result = ""
    for raw_line in text.splitlines():
        line = raw_line.strip()
        if not line:
            continue
        line = re.sub(
            r"^(хештеги|хэштеги|теги|hashtags?)\s*:.*$",
            "",
            line,
            flags=re.IGNORECASE,
        ).strip()
        line = _strip_labels(line).strip("«»\"'` ").strip()
        if not line:
            continue
        result = re.sub(r"\s{2,}", " ", line)
        break

    result = result.strip("«»\"'` ")
    if not result:
        result = keywords.strip() or FALLBACK_PREVIEW_TEXT
    result = re.sub(r"\s{2,}", " ", result).strip()
    if len(result) > MAX_PREVIEW_TEXT_CHARS:
        result = result[:MAX_PREVIEW_TEXT_CHARS].rstrip(" ,;:—-–")
    return result


def build_messages(subtitles: str, keywords: str) -> list[dict]:
    trimmed_subtitles = subtitles.strip()
    if len(trimmed_subtitles) > MAX_SUBTITLES_CHARS:
        trimmed_subtitles = trimmed_subtitles[:MAX_SUBTITLES_CHARS].rsplit(" ", 1)[0]

    system_prompt = (
        "Ты помогаешь автору оформлять короткие вертикальные видео для TikTok и YouTube Shorts. "
        "Придумай короткий, живой и цепляющий текст для превью (обложки) ролика на русском языке "
        "(2–6 слов) на основе субтитров ролика и ключевых слов (имени стримера, ютубера или названия фильма). "
        "Пример: если стример злится из-за доната, текст для превью может быть «Стример злится из-за доната».\n"
        "Правила:\n"
        "1. Верни только одну строку — сам текст для превью, без кавычек и без слова «Превью:».\n"
        "2. Не добавляй хештеги, знаки #, эмодзи и никаких пояснений."
    )
    user_prompt = (
        f"Ключевые слова (стример / ютубер / фильм): {keywords.strip() or 'не указаны'}\n\n"
        f"Субтитры ролика:\n{trimmed_subtitles or 'субтитры пустые'}"
    )
    return [
        {"role": "system", "content": system_prompt},
        {"role": "user", "content": user_prompt},
    ]


def generate_with_qwen(
    subtitles: str,
    keywords: str,
    models_dir: Path,
) -> str:
    try:
        from llama_cpp import Llama
        from llama_cpp.llama_chat_format import MTMDChatHandler
    except ImportError as error:
        raise RuntimeError(
            "Не установлен пакет llama-cpp-python. Установите его командой: "
            "python -m pip install llama-cpp-python"
        ) from error

    model_path, mmproj_path = locate_qwen_files(models_dir)
    messages = build_messages(subtitles, keywords)

    last_error: Exception | None = None
    for use_gpu, gpu_layers in ((True, -1), (False, 0)):
        try:
            chat_handler = MTMDChatHandler(
                clip_model_path=str(mmproj_path),
                verbose=False,
                use_gpu=use_gpu,
            )
            llm = Llama(
                model_path=str(model_path),
                chat_handler=chat_handler,
                n_ctx=4096,
                n_gpu_layers=gpu_layers,
                verbose=False,
            )
            response = llm.create_chat_completion(
                messages=messages,
                max_tokens=64,
                temperature=0.7,
                top_p=0.9,
            )
            raw_content = str(response["choices"][0]["message"]["content"] or "")
            return normalize_generated_output(raw_content, keywords)
        except Exception as error:  # noqa: BLE001
            last_error = error
            continue

    raise RuntimeError(f"Не удалось выполнить запрос к Qwen3-VL-4B: {last_error}")


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Generate a short preview text (without hashtags) via local Qwen3-VL-4B."
    )
    parser.add_argument(
        "--subtitles-file",
        type=Path,
        default=None,
        help="Path to UTF-8 text file with video subtitles",
    )
    parser.add_argument(
        "--subtitles",
        default="",
        help="Subtitle text (used if --subtitles-file is not provided)",
    )
    parser.add_argument(
        "--keywords",
        default="",
        help="Streamer, YouTuber, or movie title keywords",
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
        help="Optional UTF-8 output file path for the generated preview text",
    )
    args = parser.parse_args()

    subtitles = args.subtitles
    if args.subtitles_file is not None:
        if not args.subtitles_file.is_file():
            print(
                f"Файл субтитров не найден: {args.subtitles_file}",
                file=sys.stderr,
                flush=True,
            )
            return 1
        subtitles = args.subtitles_file.read_text(encoding="utf-8-sig", errors="replace")

    if not subtitles.strip() and not args.keywords.strip():
        print(
            "Передайте субтитры или ключевые слова для генерации текста для превью.",
            file=sys.stderr,
            flush=True,
        )
        return 1

    try:
        result = generate_with_qwen(
            subtitles=subtitles,
            keywords=args.keywords,
            models_dir=args.models_dir,
        )
    except Exception as error:  # noqa: BLE001
        print(str(error), file=sys.stderr, flush=True)
        return 1

    if args.output is not None:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(result, encoding="utf-8")
    else:
        sys.stdout.buffer.write((result + "\n").encode("utf-8"))
        sys.stdout.buffer.flush()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
