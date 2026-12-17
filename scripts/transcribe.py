import argparse
import os
import sys
from pathlib import Path


MODEL_NAME = os.environ.get("WHISPER_MODEL", "large-v3")
LANGUAGE = os.environ.get("WHISPER_LANGUAGE", "ru")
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


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Recognize speech and write subtitles in SRT format."
    )
    parser.add_argument("input", type=Path, help="input video or audio file")
    parser.add_argument("output", type=Path, help="output SRT file")
    parser.add_argument(
        "--model",
        default=MODEL_NAME,
        help="Whisper model name",
    )
    parser.add_argument(
        "--download-root",
        type=Path,
        default=DEFAULT_DOWNLOAD_ROOT,
        help="folder used to download and cache Whisper models",
    )
    args = parser.parse_args()

    if not args.input.is_file():
        parser.error(f"input file does not exist: {args.input}")

    try:
        import whisper
    except ImportError:
        print(
            "Whisper is not installed. Run: python -m pip install -r requirements.txt",
            file=sys.stderr,
        )
        return 1

    args.download_root.mkdir(parents=True, exist_ok=True)
    model = whisper.load_model(
        args.model,
        download_root=str(args.download_root),
    )
    result = model.transcribe(
        str(args.input),
        language=LANGUAGE or None,
        task="transcribe",
        temperature=0,
        beam_size=5,
        best_of=5,
        condition_on_previous_text=True,
        word_timestamps=True,
    )

    entries = []
    for segment in result["segments"]:
        # Пишем в SRT каждое слово с его реальным временем: по этим меткам
        # строятся и субтитры (одно слово за раз), и цензура звука.
        words = segment.get("words") or []
        if words:
            for word in words:
                text = str(word.get("word", "")).strip()
                if not text or not any(character.isalnum() for character in text):
                    continue
                start = float(word["start"])
                end = max(float(word["end"]), start + 0.001)
                entries.append(
                    f"{len(entries) + 1}\n"
                    f"{format_timestamp(start)} --> {format_timestamp(end)}\n"
                    f"{text}"
                )
            continue
        # Запасной путь, если у сегмента нет пословных меток.
        text = segment["text"].strip()
        if not text:
            continue
        start = float(segment["start"])
        end = float(segment["end"])
        entries.append(
            f"{len(entries) + 1}\n"
            f"{format_timestamp(start)} --> {format_timestamp(end)}\n"
            f"{text}"
        )

    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text("\n\n".join(entries) + ("\n" if entries else ""), encoding="utf-8")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
