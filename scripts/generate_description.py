# -*- coding: utf-8 -*-
"""Генерация описания и хештегов для ролика через локальную модель Qwen3.5-9B."""

from __future__ import annotations

import argparse
import os
import re
import sys
from pathlib import Path

DEFAULT_MODELS_DIR = Path(__file__).resolve().parent.parent / "models"
DEFAULT_MODEL_NAME = "Qwen3.5-9B-Q4_K_M.gguf"
DEFAULT_MMPROJ_NAME = "mmproj-F16.gguf"
# На 6 ГБ видеопамяти 9B-модель целиком не помещается: по умолчанию на GPU
# выгружается часть слоёв, остальные считает CPU. Можно переопределить
# переменной окружения VIDEO_STUDIO_QWEN_GPU_LAYERS (-1 — все слои, 0 — CPU).
DEFAULT_GPU_LAYERS = 20
GPU_LAYERS_ENV = "VIDEO_STUDIO_QWEN_GPU_LAYERS"
MAX_SUBTITLES_CHARS = 3500
MIN_HASHTAGS = 5
MAX_HASHTAGS = 10
FALLBACK_HASHTAGS = (
    "#shorts",
    "#tiktok",
    "#reels",
    "#нарезка",
    "#рекомендации",
    "#видео",
    "#момент",
    "#тренд",
    "#клип",
    "#контент",
)


def locate_qwen_files(models_dir: Path) -> tuple[Path, Path]:
    """Находит файлы модели Qwen3.5-9B (основную модель и mmproj)."""
    if not models_dir.is_dir():
        raise FileNotFoundError(f"Папка моделей не найдена: {models_dir}")

    model_path = models_dir / DEFAULT_MODEL_NAME
    if not model_path.is_file():
        candidates: list[Path] = []
        seen: set[str] = set()
        for pattern in ("*Qwen3.5*.gguf", "*Qwen3*.gguf"):
            for path in sorted(models_dir.glob(pattern)):
                key = path.name.lower()
                if not path.is_file() or "mmproj" in key or key in seen:
                    continue
                seen.add(key)
                candidates.append(path)
        if not candidates:
            raise FileNotFoundError(
                f"Не найден файл модели {DEFAULT_MODEL_NAME} в {models_dir}"
            )
        model_path = candidates[0]

    mmproj_path = models_dir / DEFAULT_MMPROJ_NAME
    if not mmproj_path.is_file():
        candidates = []
        seen = set()
        for pattern in (
            "*mmproj*Qwen3.5*.gguf",
            "*mmproj*Qwen3*.gguf",
            "*mmproj*.gguf",
        ):
            for path in sorted(models_dir.glob(pattern)):
                key = path.name.lower()
                if not path.is_file() or key in seen:
                    continue
                seen.add(key)
                candidates.append(path)
        if not candidates:
            raise FileNotFoundError(
                f"Не найден mmproj-файл {DEFAULT_MMPROJ_NAME} в {models_dir}"
            )
        mmproj_path = candidates[0]

    return model_path, mmproj_path


def _configured_gpu_layers() -> int:
    raw = os.environ.get(GPU_LAYERS_ENV, "").strip()
    if not raw:
        return DEFAULT_GPU_LAYERS
    try:
        value = int(raw)
    except ValueError:
        return DEFAULT_GPU_LAYERS
    return max(-1, value)


def _supports_gpu_offload() -> bool:
    try:
        from llama_cpp import llama_cpp as llama_backend

        return bool(llama_backend.llama_supports_gpu_offload())
    except Exception:  # noqa: BLE001
        return False


def _offload_attempts() -> list[int]:
    layers = _configured_gpu_layers()
    attempts: list[int] = []
    if layers != 0 and _supports_gpu_offload():
        attempts.append(layers)
    attempts.append(0)
    return attempts


def _disable_thinking(llm) -> None:
    """Явно передаёт enable_thinking=False встроенному шаблону Qwen3.5."""
    base_handler = getattr(llm, "chat_handler", None)
    if base_handler is None:
        handlers = getattr(llm, "_chat_handlers", None) or {}
        base_handler = handlers.get(getattr(llm, "chat_format", None))
        if base_handler is None:
            base_handler = handlers.get("chat_template.default")
    if base_handler is None:
        return

    def no_think_handler(**kwargs):
        kwargs.setdefault("enable_thinking", False)
        return base_handler(**kwargs)

    llm.chat_handler = no_think_handler


def _clean_hashtag(raw: str) -> str | None:
    token = raw.strip().lstrip("#")
    token = re.sub(r"[^\wа-яА-ЯёЁ]+", "", token, flags=re.UNICODE)
    if len(token) < 2:
        return None
    return f"#{token}"


def _keyword_hashtags(keywords: str) -> list[str]:
    tags: list[str] = []
    cleaned = keywords.strip()
    if not cleaned:
        return tags
    parts = [part.strip() for part in re.split(r"[,;/|]+", cleaned) if part.strip()]
    for part in parts:
        joined = _clean_hashtag("".join(part.split()))
        if joined:
            tags.append(joined)
        for word in part.split():
            word_tag = _clean_hashtag(word)
            if word_tag and len(word_tag) >= 3:
                tags.append(word_tag)
    return tags


def normalize_generated_output(raw_text: str, keywords: str) -> str:
    """Форматирует ответ модели: описание + 5..10 хештегов со следующей строки."""
    text = re.sub(r"<think>.*?</think>", "", raw_text, flags=re.DOTALL | re.IGNORECASE)
    text = text.replace("\r\n", "\n").strip()

    found_hashtags: list[str] = []
    seen_lower: set[str] = set()

    def add_tag(candidate: str) -> None:
        cleaned = _clean_hashtag(candidate)
        if not cleaned:
            return
        lower = cleaned.lower()
        if lower not in seen_lower:
            seen_lower.add(lower)
            found_hashtags.append(cleaned)

    body_lines: list[str] = []
    for raw_line in text.splitlines():
        line = raw_line.strip()
        if not line:
            continue
        if re.match(r"^(хештеги|хэштеги|теги|hashtags?)\s*:", line, flags=re.IGNORECASE):
            line = re.sub(
                r"^(хештеги|хэштеги|теги|hashtags?)\s*:\s*",
                "",
                line,
                flags=re.IGNORECASE,
            )
            for match in re.findall(r"#[^\s#]+", line):
                add_tag(match)
            continue

        tags_in_line = re.findall(r"#[^\s#]+", line)
        for match in tags_in_line:
            add_tag(match)

        without_tags = re.sub(r"#[^\s#]+", "", line).strip()
        without_tags = re.sub(
            r"^(описание|description|заголовок|title)\s*:\s*",
            "",
            without_tags,
            flags=re.IGNORECASE,
        ).strip()
        without_tags = without_tags.strip("«»\"' ")
        if without_tags:
            body_lines.append(without_tags)

    description = " ".join(body_lines).strip()
    description = re.sub(r"\s{2,}", " ", description)
    if not description:
        description = f"Интересный момент: {keywords.strip()}" if keywords.strip() else "Яркий момент из видео"

    for kw_tag in _keyword_hashtags(keywords):
        if len(found_hashtags) >= MAX_HASHTAGS:
            break
        add_tag(kw_tag)

    for fallback in FALLBACK_HASHTAGS:
        if len(found_hashtags) >= MIN_HASHTAGS:
            break
        add_tag(fallback)

    hashtags = found_hashtags[:MAX_HASHTAGS]
    return f"{description}\n{' '.join(hashtags)}"


def build_messages(subtitles: str, keywords: str) -> list[dict]:
    trimmed_subtitles = subtitles.strip()
    if len(trimmed_subtitles) > MAX_SUBTITLES_CHARS:
        trimmed_subtitles = trimmed_subtitles[:MAX_SUBTITLES_CHARS].rsplit(" ", 1)[0]

    system_prompt = (
        "Ты помогаешь автору оформлять короткие вертикальные видео для TikTok и YouTube Shorts. "
        "Напиши короткое, живое и цепляющее описание на русском языке (2-6 слов) "
        "на основе субтитров ролика и ключевых слов (имени стримера, ютубера или названия фильма). "
        "Пример: если стример злится из за доната, то в описании может быть 'Стример злится из за доната'"
        "Правила формата:\n"
        "1. Первая строка — только текст описания, без кавычек, без слова 'Описание:' и без хештегов.\n"
        "2. Со следующей строки — от 5 до 10 релевантных хештегов через пробел (каждый начинается с #).\n"
        "3. Не добавляй никаких пояснений или лишнего текста."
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
    except ImportError as error:
        raise RuntimeError(
            "Не установлен пакет llama-cpp-python. Установите его командой: "
            "python -m pip install llama-cpp-python"
        ) from error

    model_path, _mmproj_path = locate_qwen_files(models_dir)
    messages = build_messages(subtitles, keywords)

    # Для текстовых запросов проектор изображений не нужен: обычный Llama
    # использует встроенный шаблон Qwen3.5. Явно отключаем thinking, чтобы
    # модель отвечала сразу и не тратила время и память на mmproj.
    last_error: Exception | None = None
    for gpu_layers in _offload_attempts():
        llm = None
        try:
            llm = Llama(
                model_path=str(model_path),
                n_ctx=4096,
                n_gpu_layers=gpu_layers,
                verbose=False,
            )
            _disable_thinking(llm)
            response = llm.create_chat_completion(
                messages=messages,
                max_tokens=256,
                temperature=0.7,
                top_p=0.9,
            )
            raw_content = str(response["choices"][0]["message"]["content"] or "")
            return normalize_generated_output(raw_content, keywords)
        except Exception as error:  # noqa: BLE001
            last_error = error
            continue
        finally:
            if llm is not None:
                try:
                    llm.close()
                except Exception:  # noqa: BLE001
                    pass

    raise RuntimeError(f"Не удалось выполнить запрос к Qwen3.5-9B: {last_error}")


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Generate short-video description and hashtags via local Qwen3.5-9B."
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
        help="Directory containing Qwen3.5-9B GGUF and mmproj files",
    )
    parser.add_argument(
        "--output",
        type=Path,
        default=None,
        help="Optional UTF-8 output file path for the generated description",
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
            "Передайте субтитры или ключевые слова для генерации описания.",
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
