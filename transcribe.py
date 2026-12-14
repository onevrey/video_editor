import argparse
import os
import sys
from pathlib import Path


MODEL_NAME = os.environ.get("WHISPER_MODEL", "large-v3")
LANGUAGE = os.environ.get("WHISPER_LANGUAGE", "ru")
DEFAULT_DOWNLOAD_ROOT = Path(__file__).resolve().parent / "models"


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
    )

    entries = []
    for segment in result["segments"]:
        text = segment["text"].strip()
        if not text:
            continue
        start = format_timestamp(float(segment["start"]))
        end = format_timestamp(float(segment["end"]))
        entries.append(f"{len(entries) + 1}\n{start} --> {end}\n{text}")

    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text("\n\n".join(entries) + ("\n" if entries else ""), encoding="utf-8")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
