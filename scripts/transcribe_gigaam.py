import argparse
import os
import sys
from pathlib import Path


MODEL_NAME = os.environ.get("GIGAAM_MODEL", "v2_rnnt")
DEFAULT_DOWNLOAD_ROOT = Path(__file__).resolve().parent.parent / "models"


def format_timestamp(seconds: float) -> str:
    milliseconds = max(0, round(seconds * 1000))
    hours, remainder = divmod(milliseconds, 3_600_000)
    minutes, remainder = divmod(remainder, 60_000)
    whole_seconds, milliseconds = divmod(remainder, 1000)
    return (
        f"{hours:02}:{minutes:02}:{whole_seconds:02},"
        f"{milliseconds:03}"
    )


def append_word(entries: list, text: str, start: float, end: float) -> None:
    text = str(text).strip()
    if not text or not any(character.isalnum() for character in text):
        return
    start = max(0.0, float(start))
    end = max(float(end), start + 0.001)
    entries.append(
        f"{len(entries) + 1}\n"
        f"{format_timestamp(start)} --> {format_timestamp(end)}\n"
        f"{text}"
    )


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Recognize speech with GigaAM and write subtitles in SRT format."
    )
    parser.add_argument("input", type=Path, help="input video or audio file")
    parser.add_argument("output", type=Path, help="output SRT file")
    parser.add_argument(
        "--model",
        default=MODEL_NAME,
        help="GigaAM model name",
    )
    parser.add_argument(
        "--download-root",
        type=Path,
        default=DEFAULT_DOWNLOAD_ROOT,
        help="folder used to download and cache GigaAM models",
    )
    args = parser.parse_args()

    if not args.input.is_file():
        parser.error(f"input file does not exist: {args.input}")

    try:
        import gigaam
    except ImportError as error:
        print(
            "GigaAM is not installed. Run: python -m pip install --no-deps "
            '"gigaam @ git+https://github.com/salute-developers/GigaAM.git" '
            f"(подробности: {error})",
            file=sys.stderr,
        )
        return 1

    args.download_root.mkdir(parents=True, exist_ok=True)
    download_root = str(args.download_root)

    model = gigaam.load_model(args.model, download_root=download_root)

    # GigaAM режет длинные записи по речи через собственную VAD-модель. Скачиваем
    # её в models/ и передаём локальный путь, чтобы не создавать кэш в профиле.
    vad_path = args.download_root / "vad.ckpt"
    if not vad_path.is_file():
        gigaam.load_model("vad", download_root=download_root)

    result = model.transcribe_longform(
        str(args.input),
        word_timestamps=True,
        vad_model_path=str(vad_path),
    )
    # У моделей с двумя головами (dual-head) результат приходит словарём.
    if isinstance(result, dict):
        result = result.get("e2e") or next(iter(result.values()))

    entries: list = []
    for segment in result.segments:
        words = segment.words or []
        if words:
            # Пишем в SRT каждое слово с его реальным временем: по этим меткам
            # строятся и субтитры (одно слово за раз), и цензура звука.
            for word in words:
                append_word(entries, word.text, word.start, word.end)
            continue
        # Запасной путь, если у сегмента нет пословных меток.
        append_word(entries, segment.text, segment.start, segment.end)

    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(
        "\n\n".join(entries) + ("\n" if entries else ""),
        encoding="utf-8",
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
