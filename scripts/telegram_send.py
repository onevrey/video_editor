# -*- coding: utf-8 -*-
"""Внутренняя отправка готового ролика в Telegram через aiogram.

Запускается только из приложения Video Studio через внутренний протокол
(переменная окружения VIDEO_STUDIO_INTERNAL=1 и JSON-задача в stdin).
Бот работает ровно одну операцию отправки и завершается: он не запускает
опрос Telegram, не следит за чатом и не отвечает на сообщения.
"""

from __future__ import annotations

import asyncio
import html
import json
import os
import re
import sys
from pathlib import Path

from aiogram import Bot
from aiogram.types import FSInputFile

# Токен бота, присланного в Telegram получателю.
BOT_TOKEN = "9035497959:AAFDE1hJsx1CkxAc7djC9mpm6Wd3YgX4g1s"

CAPTIONS = (
    "Видео для TikTok",
    "Видео для YouTube Shorts",
    "Видео для TikTok и YouTube Shorts",
)
# Ограничение Telegram на длину одного текстового сообщения — 4096 символов.
DESCRIPTION_CHUNK_LENGTH = 4000


class TelegramSendError(Exception):
    """Ошибка отправки для журнала Video Studio."""


def _log(message: str) -> None:
    print(message, flush=True)


def _normalize_chat_id(raw: object) -> str:
    chat_id = str(raw or "").strip()
    if not chat_id:
        raise TelegramSendError("Не указан аккаунт Telegram для отправки.")
    if re.fullmatch(r"-?\d+", chat_id):
        return chat_id
    username = chat_id[1:] if chat_id.startswith("@") else chat_id
    if not re.fullmatch(r"[A-Za-z0-9_]{3,64}", username):
        raise TelegramSendError(
            f"Некорректный аккаунт Telegram «{chat_id}»: введите @username или числовой ID."
        )
    return f"@{username}"


def _split_text(text: str, limit: int) -> list[str]:
    """Делит длинное описание на части не длиннее лимита Telegram."""
    text = text.strip()
    if not text:
        return []
    chunks: list[str] = []
    while len(text) > limit:
        cut = text.rfind("\n", 0, limit + 1)
        if cut < limit // 2:
            cut = text.rfind(" ", 0, limit + 1)
        if cut < limit // 2:
            cut = limit
        chunk = text[:cut].rstrip()
        if chunk:
            chunks.append(chunk)
        text = text[cut:].lstrip()
    if text:
        chunks.append(text)
    return chunks


async def _send(payload: dict) -> None:
    raw_video = str(payload.get("video") or "").strip()
    if not raw_video:
        raise TelegramSendError("Не указан готовый файл видео для Telegram.")
    video = Path(raw_video)
    if not video.is_file() or video.stat().st_size == 0:
        raise TelegramSendError(f"Файл видео не найден или пуст: {video}")

    chat_id = _normalize_chat_id(payload.get("chat_id"))

    caption = str(payload.get("caption") or "").strip()
    if caption not in CAPTIONS:
        raise TelegramSendError(f"Недопустимая подпись к видео в Telegram: «{caption}».")

    raw_descriptions = payload.get("descriptions") or []
    if isinstance(raw_descriptions, str):
        raw_descriptions = [raw_descriptions]
    if not isinstance(raw_descriptions, list):
        raise TelegramSendError("Некорректный список описаний для Telegram.")
    descriptions: list[str] = []
    for item in raw_descriptions:
        text = str(item or "").strip()
        if text and text not in descriptions:
            descriptions.append(text)

    preview: Path | None = None
    raw_preview = str(payload.get("preview_image") or "").strip()
    if raw_preview:
        candidate = Path(raw_preview)
        if candidate.is_file() and candidate.stat().st_size > 0:
            preview = candidate
        else:
            _log(f"[!] Файл превью не найден или пуст, пропускаю: {candidate}")

    bot = Bot(token=BOT_TOKEN)
    try:
        _log(f"[i] Отправляю подпись в Telegram [{chat_id}]…")
        try:
            # Сначала отдельным сообщением — одна жирная подпись без пояснений.
            await bot.send_message(
                chat_id=chat_id,
                text=f"<b>{html.escape(caption)}</b>",
                parse_mode="HTML",
            )
        except Exception as error:  # noqa: BLE001
            raise TelegramSendError(f"Не удалось отправить подпись в Telegram: {error}") from error
        _log(f"[OK] Подпись отправлена в Telegram [{chat_id}].")

        _log(f"[i] Отправляю видео в Telegram [{chat_id}]…")
        try:
            await bot.send_video(
                chat_id=chat_id,
                video=FSInputFile(str(video)),
            )
        except Exception as error:  # noqa: BLE001
            raise TelegramSendError(f"Не удалось отправить видео в Telegram: {error}") from error
        _log(f"[OK] Видео отправлено в Telegram [{chat_id}].")

        errors: list[str] = []
        if preview is not None:
            try:
                await bot.send_photo(
                    chat_id=chat_id,
                    photo=FSInputFile(str(preview)),
                )
                _log(f"[OK] Превью отправлено в Telegram [{chat_id}].")
            except Exception as error:  # noqa: BLE001
                errors.append(f"Не удалось отправить превью в Telegram: {error}")
                _log(f"[!] Не удалось отправить превью в Telegram: {error}")

        for description in descriptions:
            for chunk in _split_text(description, DESCRIPTION_CHUNK_LENGTH):
                try:
                    # Описание отправляется как обычный текст, без разметки.
                    await bot.send_message(chat_id=chat_id, text=chunk)
                    _log(f"[OK] Описание отправлено в Telegram [{chat_id}].")
                except Exception as error:  # noqa: BLE001
                    errors.append(f"Не удалось отправить описание в Telegram: {error}")
                    _log(f"[!] Не удалось отправить описание в Telegram: {error}")

        if errors:
            raise TelegramSendError(errors[0])
    finally:
        try:
            await bot.session.close()
        except Exception:  # noqa: BLE001
            pass


def run_request(payload: dict) -> int:
    try:
        asyncio.run(_send(payload))
    except TelegramSendError as error:
        print(str(error), file=sys.stderr, flush=True)
        return 1
    except Exception as error:  # noqa: BLE001
        print(f"Ошибка отправки в Telegram: {error}", file=sys.stderr, flush=True)
        return 1
    return 0


def _entrypoint() -> int:
    if os.environ.get("VIDEO_STUDIO_INTERNAL") != "1":
        print(
            "Внутренний модуль Video Studio. Запускайте отправку в Telegram из приложения.",
            file=sys.stderr,
            flush=True,
        )
        return 1

    raw = sys.stdin.read()
    if not raw.strip():
        print("Не переданы параметры отправки в Telegram от Video Studio.", file=sys.stderr, flush=True)
        return 1

    try:
        payload = json.loads(raw)
    except ValueError as error:
        print(f"Некорректный JSON задачи Telegram: {error}", file=sys.stderr, flush=True)
        return 1

    if not isinstance(payload, dict):
        print("Некорректный формат задачи Telegram.", file=sys.stderr, flush=True)
        return 1

    return run_request(payload)


if __name__ == "__main__":
    raise SystemExit(_entrypoint())
