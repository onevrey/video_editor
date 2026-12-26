# -*- coding: utf-8 -*-
"""Выбор лучшего кадра для превью ролика через локальную модель Qwen3.5-9B.

На вход принимает пронумерованные кадры (JPEG/PNG), уменьшенные FFmpeg до
ширины ~320 пикселей. Модель получает все кадры одним запросом и возвращает
номер лучшего кадра (нумерация с 1).
"""

from __future__ import annotations

import argparse
import base64
import mimetypes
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
# Контекст выбран с запасом: 10 кадров шириной ~320 px дают около 2000
# визуальных токенов плюс короткий текстовый запрос.
QWEN_CONTEXT_SIZE = 16382


def locate_qwen_files(models_dir: Path) -> tuple[Path, Path]:
    """Находит основную модель Qwen3.5 и mmproj в папке models."""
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


def _frame_data_url(frame_path: Path) -> str:
    mime = mimetypes.guess_type(frame_path.name)[0] or "image/jpeg"
    if mime not in ("image/jpeg", "image/png", "image/webp"):
        mime = "image/jpeg"
    encoded = base64.b64encode(frame_path.read_bytes()).decode("ascii")
    return f"data:{mime};base64,{encoded}"


def build_messages(frame_paths: list[Path]) -> list[dict]:
    count = len(frame_paths)
    system_prompt = (
        "Ты — креативный видеомонтажёр коротких вертикальных видео для TikTok "
        "и YouTube Shorts. Тебе показывают несколько случайных кадров одного "
        "видео, пронумерованных по порядку. Выбери ОДИН самый удачный кадр для "
        "обложки-превью: резкий, хорошо освещённый, с выразительным лицом или "
        "главным объектом в кадре, без сильного размытия, тёмных провалов, "
        "водяных знаков, титров и случайных переходов. Кадр должен сразу "
        "привлекать внимание зрителя в ленте.\n"
        f"Ответь только одним числом — номером лучшего кадра от 1 до {count}. "
        "Не добавляй пояснений и других чисел."
    )
    content: list[dict] = [
        {
            "type": "text",
            "text": (
                f"Всего кадров: {count}. Ниже идут кадры по порядку. "
                "Напиши только номер лучшего кадра."
            ),
        }
    ]
    for index, frame_path in enumerate(frame_paths, start=1):
        content.append({"type": "text", "text": f"Кадр {index}:"})
        content.append(
            {
                "type": "image_url",
                "image_url": {"url": _frame_data_url(frame_path)},
            }
        )
    return [
        {"role": "system", "content": system_prompt},
        {"role": "user", "content": content},
    ]


def parse_choice(raw: str, count: int) -> int | None:
    """Достаёт номер кадра 1..count из ответа модели или None."""
    text = re.sub(r"<think>.*?</think>", "", raw, flags=re.DOTALL | re.I).strip()
    if not text:
        return None

    lines = [line.strip() for line in text.splitlines() if line.strip()]
    candidates: list[str] = []
    if lines:
        candidates.append(lines[-1])
    candidates.append(text)
    for rigid in candidates:
        cleaned = rigid.strip(" \t\r\n.,!?;:\"'`«»")
        if cleaned.isdigit():
            value = int(cleaned)
            if 1 <= value <= count:
                return value

    for line in reversed(lines):
        numbers = [int(value) for value in re.findall(r"\d+", line)]
        valid = [value for value in numbers if 1 <= value <= count]
        if valid:
            return valid[-1]

    numbers = [int(value) for value in re.findall(r"\d+", text)]
    valid = [value for value in numbers if 1 <= value <= count]
    if valid:
        return valid[-1]
    return None


def choose_best_frame(frame_paths: list[Path], models_dir: Path) -> int:
    """Возвращает номер лучшего кадра (с 1); при нераспознанном ответе — 1."""
    if not frame_paths:
        raise RuntimeError("Не передано ни одного кадра для выбора превью.")
    missing = [path for path in frame_paths if not path.is_file()]
    if missing:
        raise FileNotFoundError(f"Кадр не найден: {missing[0]}")

    try:
        from llama_cpp import Llama
        from llama_cpp.llama_chat_format import MTMDChatHandler
    except ImportError as error:
        raise RuntimeError(
            "Не установлен пакет llama-cpp-python. Установите его командой: "
            "python -m pip install llama-cpp-python"
        ) from error

    model_path, mmproj_path = locate_qwen_files(models_dir)
    messages = build_messages(frame_paths)

    class NoThinkMTMDChatHandler(MTMDChatHandler):
        """Передаёт шаблону Qwen3.5 enable_thinking=False."""

        def __call__(self, **kwargs):
            kwargs.setdefault("enable_thinking", False)
            return super().__call__(**kwargs)

    last_error: Exception | None = None
    for gpu_layers in _offload_attempts():
        llm = None
        raw_content = ""
        try:
            chat_handler = NoThinkMTMDChatHandler(
                clip_model_path=str(mmproj_path),
                verbose=False,
                # Проектор остаётся на CPU: так видеопамять 6-ГБ карты
                # достаётся слоям языковой модели.
                use_gpu=False,
            )
            llm = Llama(
                model_path=str(model_path),
                chat_handler=chat_handler,
                n_ctx=QWEN_CONTEXT_SIZE,
                n_gpu_layers=gpu_layers,
                verbose=False,
            )
            response = llm.create_chat_completion(
                messages=messages,
                max_tokens=32,
                temperature=0.0,
                top_p=0.9,
            )
            raw_content = str(response["choices"][0]["message"]["content"] or "")
        except Exception as error:  # noqa: BLE001
            last_error = error
            continue
        finally:
            if llm is not None:
                try:
                    llm.close()
                except Exception:  # noqa: BLE001
                    pass

        choice = parse_choice(raw_content, len(frame_paths))
        if choice is None:
            print(
                f"Не удалось распознать номер кадра в ответе Qwen: {raw_content!r}. "
                "Беру кадр 1.",
                file=sys.stderr,
                flush=True,
            )
            return 1
        return choice

    raise RuntimeError(f"Не удалось выполнить запрос к Qwen3.5-9B: {last_error}")


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Choose the best preview frame among candidates via Qwen3.5-9B."
    )
    parser.add_argument(
        "--frames",
        nargs="+",
        required=True,
        type=Path,
        help="Candidate frame images in display order",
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
        help="Optional UTF-8 file to write the selected 1-based frame number",
    )
    args = parser.parse_args()

    try:
        choice = choose_best_frame(list(args.frames), args.models_dir)
    except Exception as error:  # noqa: BLE001
        print(str(error), file=sys.stderr, flush=True)
        return 1

    result = f"{choice}\n"
    if args.output is not None:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(result, encoding="utf-8")
    else:
        sys.stdout.write(result)
        sys.stdout.flush()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
