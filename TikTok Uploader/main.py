#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""TikTok Uploader — консольное приложение для публикации видео в TikTok.

Запуск:  «Запустить.bat»  (или .venv\\Scripts\\python.exe main.py)

Как пользоваться:
  1. При первом запуске войдите в свой аккаунт TikTok в открывшемся браузере.
  2. Вставьте путь к видео (можно перетащить файл прямо в окно консоли).
  3. Введите описание/хэштеги и подтвердите публикацию.
"""

from __future__ import annotations

import os
import sys
from datetime import datetime, timedelta
from pathlib import Path

BASE_DIR = Path(__file__).resolve().parent

# Поддерживаемые TikTok форматы.
SUPPORTED_EXTENSIONS = (
    "mp4",
    "mov",
    "avi",
    "wmv",
    "flv",
    "webm",
    "mkv",
    "m4v",
    "3gp",
    "3g2",
    "gif",
)

DATE_FORMATS = (
    "%d.%m.%Y %H:%M",
    "%d.%m.%Y %H.%M",
    "%d.%m.%y %H:%M",
    "%Y-%m-%d %H:%M",
    "%d/%m/%Y %H:%M",
)

VISIBILITY_TITLES = {
    "everyone": "Все",
    "friends": "Друзья",
    "only_you": "Только я",
}

try:
    import playwright  # noqa: F401
    from studio_uploader import AuthError, StudioUploader, UploadError
except ImportError:
    print()
    print("[!] Не найдены нужные библиотеки (playwright / studio_uploader).")
    print("    Запустите приложение через «Запустить.bat» — он установит всё нужное.")
    print()
    input("Нажмите Enter, чтобы закрыть окно...")
    raise SystemExit(1)

sys.path.insert(0, str(BASE_DIR))

from tiktok_login import (  # noqa: E402
    COOKIES_JSON,
    COOKIES_TXT,
    cookies_are_valid,
    detect_browser,
    interactive_login,
    load_cookies_txt,
    load_saved_cookies,
    save_cookies,
)


# --------------------------------------------------------------------------
# Вспомогательные функции
# --------------------------------------------------------------------------


def ask(prompt: str) -> str:
    """input() с аккуратным выходом по Ctrl+C / Ctrl+Z."""
    try:
        return input(prompt)
    except (EOFError, KeyboardInterrupt):
        print("\nДо встречи!")
        raise SystemExit(0)


def print_banner() -> None:
    print()
    print("=" * 62)
    print("              TikTok Uploader — публикация видео")
    print("=" * 62)


def print_help() -> None:
    print_banner()
    print()
    print("Использование:")
    print("  Запустить.bat                 обычный запуск (вопросы в консоли)")
    print('  Запустить.bat "D:\\video.mp4"  сразу указать видео')
    print()
    print("Ключи:")
    print("  --login      заново войти в аккаунт TikTok")
    print("  --import-cookies  импортировать cookies.txt")
    print("  --private    опубликовать «Только я»")
    print("  --friends    опубликовать «Друзья»")
    print("  --install-browser  установить Chromium для Playwright")
    print("  -h, --help   эта справка")
    print()
    print("При запуске можно сразу выбрать cookies.txt — перетащите файл")
    print("в окно или введите «1», чтобы открыть проводник.")
    print()


def _clean_path_input(raw: str) -> str:
    """Убирает кавычки/пробелы и разворачивает %ПЕРЕМЕННЫЕ% и ~."""
    text = raw.strip()

    # PowerShell иногда копирует путь как: & 'C:\video.mp4'
    if text.startswith("&"):
        text = text[1:].strip()

    # «Копировать как путь» в Windows добавляет двойные кавычки.
    if len(text) >= 2 and text[0] == text[-1] and text[0] in "\"'":
        text = text[1:-1]

    text = text.strip().strip("\"'")
    text = os.path.expandvars(os.path.expanduser(text))
    return text


def check_video(path_text: str) -> Path | None:
    """Проверяет путь к видео и возвращает абсолютный Path или None."""
    if not path_text:
        return None

    path = Path(path_text)
    if not path.exists():
        print(f"[!] Файл не найден: {path}")
        return None
    if not path.is_file():
        print("[!] Указанный путь — не файл.")
        return None

    extension = path.suffix.lower().lstrip(".")
    if extension not in SUPPORTED_EXTENSIONS:
        print(f"[!] Формат «.{extension}» не поддерживается TikTok.")
        print("    Подходят: " + ", ".join("." + ext for ext in SUPPORTED_EXTENSIONS))
        return None

    try:
        if path.stat().st_size == 0:
            print("[!] Файл пустой.")
            return None
    except OSError as error:
        print(f"[!] Не удалось прочитать файл: {error}")
        return None

    return path.resolve()


def ask_description() -> str:
    print("\nОписание и хэштеги, например: Мой новый влог #tiktok #влог")
    print("Enter — опубликовать без описания.")
    raw = ask("> ")

    # Убираем двойные пробелы и переводы строк.
    description = " ".join(raw.split())

    if len(description) > 4000:
        description = description[:4000]
        print("[!] Описание обрезано до 4000 символов (лимит TikTok).")

    return description


def _parse_datetime(raw: str) -> datetime | None:
    for date_format in DATE_FORMATS:
        try:
            return datetime.strptime(raw, date_format)
        except ValueError:
            continue
    return None


def ask_schedule() -> datetime | None:
    answer = ask(
        "\nОпубликовать сейчас? [Enter — да, s — запланировать]: "
    ).strip().lower()
    if answer not in ("s", "ы"):
        return None

    print("Укажите дату и время по вашему местному времени.")
    print("Например: 25.12.2026 18:30")
    print("TikTok разрешает планировать от 20 минут до 10 дней вперёд. Enter — отмена.")

    while True:
        raw = ask("Когда: ").strip()
        if not raw:
            return None

        moment = _parse_datetime(raw)
        if moment is None:
            print("[!] Не понял дату. Пример: 25.12.2026 18:30")
            continue

        now = datetime.now()
        if moment < now + timedelta(minutes=21):
            print("[!] Нужно выбрать время не раньше чем через 20 минут.")
            continue
        if moment > now + timedelta(days=10):
            print("[!] TikTok не разрешает планировать позже чем на 10 дней вперёд.")
            continue

        moment = moment.replace(second=0, microsecond=0)
        # TikTok принимает время с шагом 5 минут — округляем вверх.
        if moment.minute % 5:
            moment += timedelta(minutes=5 - moment.minute % 5)
        if moment > now + timedelta(days=10):
            print("[!] После округления время вышло за 10 дней. Выберите другое.")
            continue

        return moment


def show_summary(
    path: Path,
    description: str,
    schedule: datetime | None,
    visibility: str,
) -> None:
    print("\n" + "-" * 62)
    print(f"  Видео:      {path.name}")
    print(f"  Файл:       {path}")
    print(f"  Описание:   {description or '(без описания)'}")
    if schedule:
        print(f"  Публикация: {schedule.strftime('%d.%m.%Y %H:%M')}")
    else:
        print("  Публикация: сейчас")
    print(f"  Кто увидит: {VISIBILITY_TITLES[visibility]}")
    print("-" * 62)


# --------------------------------------------------------------------------
# Авторизация
# --------------------------------------------------------------------------


def build_auth_kwargs() -> dict | None:
    """Готовит cookies для загрузчика."""
    cookies = load_saved_cookies()
    if cookies and cookies_are_valid(cookies):
        return {"cookies_list": cookies}

    if COOKIES_TXT.exists():
        converted = load_cookies_txt(COOKIES_TXT)
        if converted and cookies_are_valid(converted):
            save_cookies(converted)
            return {"cookies_list": converted}

    return None


def import_cookies_txt(source: Path | None = None) -> bool:
    if source is None:
        raw = _clean_path_input(ask("\nПуть к cookies.txt: "))
        if not raw:
            return False
        source = Path(raw)

    if not source.is_file():
        print(f"[!] Файл не найден: {source}")
        return False

    cookies = load_cookies_txt(source)
    if not cookies:
        print("[!] Не удалось прочитать cookies из файла.")
        print("    Нужен файл в формате Netscape — его экспортирует расширение")
        print("    «Get cookies.txt LOCALLY» на сайте tiktok.com.")
        return False

    if not cookies_are_valid(cookies):
        print("[!] В файле нет действующего sessionid — вход не сработает.")
        print("    Экспортируйте cookies заново на сайте tiktok.com, уже войдя в аккаунт.")
        return False

    save_cookies(cookies)
    print(f"[OK] Cookies сохранены ({len(cookies)} шт.): {COOKIES_JSON.name}")
    return True


def _pick_cookies_file() -> Path | None:
    """Открывает системный диалог выбора cookies.txt, если он доступен."""
    try:
        import tkinter as tk
        from tkinter import filedialog
    except Exception:  # noqa: BLE001
        print("[!] Диалог выбора файла недоступен. Вставьте путь вручную.")
        return None

    try:
        root = tk.Tk()
        root.withdraw()
        root.attributes("-topmost", True)
        selected = filedialog.askopenfilename(
            title="Выберите файл cookies.txt",
            filetypes=[("Файл cookies", "*.txt"), ("Все файлы", "*.*")],
        )
        root.destroy()
    except Exception:  # noqa: BLE001
        print("[!] Не удалось открыть диалог. Вставьте путь вручную.")
        return None
    return Path(selected) if selected else None


def startup_auth() -> None:
    """Предлагает выбрать cookies.txt ещё до ввода пути к видео."""
    cookies = load_saved_cookies()
    valid = bool(cookies and cookies_are_valid(cookies))
    print()
    print("-" * 62)
    print("Вход в аккаунт TikTok")
    print("[i] Сохранённый вход: " + ("есть" if valid else "нет"))
    print()
    print("Перетащите cookies.txt в окно и нажмите Enter — загрузить cookies.")
    print("  Enter без файла — продолжить")
    print("  «1»             — выбрать файл через проводник")
    print("  «login»         — войти в браузере")
    raw = _clean_path_input(ask("Cookies.txt: "))
    low = raw.lower()

    if not raw:
        return
    if low in ("exit", "quit", "q", "выход"):
        print("\nДо встречи!")
        raise SystemExit(0)
    if low in ("login", "вход", "войти"):
        if interactive_login():
            COOKIES_TXT.unlink(missing_ok=True)
        return
    if low in ("1", "файл", "file", "выбрать", "browse", "..."):
        picked = _pick_cookies_file()
        if picked is None:
            print("[i] Файл не выбран.")
            return
        import_cookies_txt(picked)
        return
    import_cookies_txt(Path(raw))


def ensure_auth() -> dict | None:
    """Проверяет авторизацию и при необходимости просит войти."""
    cookies = load_saved_cookies()
    if cookies and cookies_are_valid(cookies):
        print("\n[i] Вход: cookies.json (сохранённый)")
        return {"cookies_list": cookies}

    if COOKIES_TXT.exists():
        converted = load_cookies_txt(COOKIES_TXT)
        if converted and cookies_are_valid(converted):
            save_cookies(converted)
            print("\n[i] Вход: cookies.txt")
            return {"cookies_list": converted}

    if cookies:
        print("\n[!] Срок действия сохранённых cookies истёк.")

    print("\nНужно войти в аккаунт TikTok.")
    while True:
        print("  [1] Войти в браузере (рекомендуется)")
        print("  [2] Импортировать cookies.txt")
        print("  [0] Выход")
        choice = ask("Выбор: ").strip()

        if choice == "1":
            if interactive_login():
                COOKIES_TXT.unlink(missing_ok=True)
                auth = build_auth_kwargs()
                if auth:
                    return auth
        elif choice == "2":
            if import_cookies_txt():
                auth = build_auth_kwargs()
                if auth:
                    return auth
        elif choice in ("0", ""):
            return None
        else:
            print("[!] Введите 1, 2 или 0.\n")


# --------------------------------------------------------------------------
# Публикация
# --------------------------------------------------------------------------


def install_browser() -> int:
    """Устанавливает Chromium для Playwright (запасной вариант)."""
    import subprocess

    print("\nУстанавливаю Chromium для Playwright (около 150 МБ)...")
    code = subprocess.call(
        [sys.executable, "-m", "playwright", "install", "chromium"]
    )
    if code == 0:
        print("\n[OK] Браузер установлен.")
    else:
        print("\n[!] Не удалось установить браузер.")
    return 0 if code == 0 else 1


def do_upload(
    path: Path,
    description: str,
    schedule: datetime | None,
    visibility: str,
    auth_kwargs: dict,
    browser_name: str,
) -> str:
    """Загружает видео. Возвращает 'ok', 'auth' или 'error'."""
    print("\n[>] Открываю браузер и загружаю видео в TikTok Studio...")
    print("    Не закрывайте окно браузера, пока публикация не завершится.")
    print("    Обычно это занимает от 30 секунд до нескольких минут.\n")

    cookies = auth_kwargs.get("cookies_list") or []

    try:
        with StudioUploader(
            cookies,
            browser=browser_name,
            headless=False,
        ) as uploader:
            published = uploader.upload(
                path,
                description=description,
                schedule=schedule,
                visibility=visibility,
            )
    except AuthError as error:
        print(f"\n[!] {error}")
        print("    Нужно войти в TikTok заново или импортировать свежие cookies.")
        return "auth"
    except UploadError as error:
        print(f"\n[!] {error}")
        return "error"
    except Exception as error:  # noqa: BLE001 — показываем пользователю любую ошибку
        text = str(error)
        print(f"\n[!] Ошибка: {text}")
        if "executable" in text.lower():
            print("    Похоже, не установлен браузер для Playwright.")
            print("    Запустите: Запустить.bat --install-browser")
        return "error"

    if published:
        if schedule:
            print(f"\n[OK] Видео запланировано на {schedule.strftime('%d.%m.%Y %H:%M')}.")
        else:
            print("\n[OK] Видео опубликовано.")
        return "ok"

    print("\n[!] Не удалось подтвердить публикацию.")
    print("    Проверьте вкладку «Публикации» в TikTok Studio: возможно,")
    print("    видео всё же опубликовано (TikTok мог не показать подтверждение).")
    return "error"


def _relogin() -> dict | None:
    if not interactive_login():
        return None
    COOKIES_TXT.unlink(missing_ok=True)
    return build_auth_kwargs()


# --------------------------------------------------------------------------
# Точка входа
# --------------------------------------------------------------------------


def main() -> int:
    args = sys.argv[1:]
    if any(arg in ("-h", "--help") for arg in args):
        print_help()
        return 0
    if "--install-browser" in args:
        return install_browser()

    def arg_value(name: str) -> str:
        try:
            index = args.index(name)
            return args[index + 1].strip() if index + 1 < len(args) else ""
        except ValueError:
            return ""

    video_arg = arg_value("--video")
    description_arg = arg_value("--description")
    visibility_arg = arg_value("--visibility")
    cookies_arg = arg_value("--cookies")

    print_banner()

    if cookies_arg:
        import_cookies_txt(Path(cookies_arg))

    if "--import-cookies" in args:
        if not import_cookies_txt():
            return 1

    # Перед выбором видео можно сразу загрузить cookies.txt.
    if (
        "--import-cookies" not in args
        and "--login" not in args
        and not any(not arg.startswith("-") for arg in args)
    ):
        startup_auth()

    visibility = "everyone"
    if "--private" in args or visibility_arg in ("private", "only_you"):
        visibility = "only_you"
    elif "--friends" in args:
        visibility = "friends"
    elif visibility_arg in ("public", "everyone"):
        visibility = "everyone"

    if "--login" in args:
        auth_kwargs = _relogin()
        if auth_kwargs is None:
            print("\nНе удалось войти. Попробуйте запустить ещё раз.")
            return 1
    else:
        auth_kwargs = ensure_auth()

    if auth_kwargs is None:
        print("\nВыход.")
        return 0

    browser_name = detect_browser()

    # Путь можно передать сразу аргументом командной строки.
    cli_path = video_arg or next((arg for arg in args if not arg.startswith("-")), "")

    while True:
        if cli_path:
            raw = cli_path
            cli_path = ""
            print(f"\nПуть к видео: {raw}")
        else:
            print("\nВставьте путь к видео (можно перетащить файл в это окно).")
            print("Enter — выход, «login» — войти, «cookies» — импортировать cookies.txt.")
            raw = ask("Путь: ")

        command = _clean_path_input(raw).lower()
        if command in ("", "exit", "quit", "q", "выход"):
            print("\nДо встречи!")
            return 0
        if command in ("cookies", "куки", "import", "импорт"):
            if import_cookies_txt():
                new_auth = build_auth_kwargs()
                if new_auth:
                    auth_kwargs = new_auth
                    print("\n[i] Cookies обновлены. Вставьте путь к видео.")
            continue
        if command in ("login", "вход", "войти"):
            new_auth = _relogin()
            if new_auth:
                auth_kwargs = new_auth
                print("\n[i] Аккаунт сменён. Вставьте путь к видео.")
            continue

        video_path = check_video(_clean_path_input(raw))
        if video_path is None:
            continue

        description = description_arg if video_arg else ask_description()
        schedule = None if video_arg else ask_schedule()

        if schedule and visibility == "only_you":
            print("\n[!] TikTok не разрешает планировать приватные видео.")
            print("    Можно опубликовать его сейчас или отменить и выбрать другую видимость.")
            answer = ask("Опубликовать сейчас приватно? [Enter — да, n — отмена]: ")
            if answer.strip().lower() in ("n", "н", "no", "нет"):
                print("Отменено.")
                continue
            schedule = None

        show_summary(video_path, description, schedule, visibility)
        if not video_arg:
            confirm = ask("\nОпубликовать? [Enter — да, n — отмена]: ").strip().lower()
            if confirm in ("n", "н", "no", "нет"):
                print("Отменено.")
                continue

        result = do_upload(
            video_path,
            description,
            schedule,
            visibility,
            auth_kwargs,
            browser_name,
        )

        if video_arg:
            return 0 if result == "ok" else 1

        if result == "auth":
            answer = ask("\nВойти в TikTok заново? [Y/n]: ").strip().lower()
            if answer not in ("n", "н", "no", "нет"):
                new_auth = _relogin()
                if new_auth:
                    auth_kwargs = new_auth
                    print("\n[i] Вход обновлён. Можно попробовать опубликовать снова.")
                else:
                    print("\n[!] Войти не удалось. Запустите приложение заново.")


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except SystemExit:
        raise
    except Exception as error:  # noqa: BLE001 — не пугаем пользователя трейсбеком
        print(f"\n[!] Непредвиденная ошибка: {error}")
        print("    Подробности можно посмотреть в README.md (раздел «Если что-то не работает»).")
        input("Нажмите Enter, чтобы закрыть окно...")
        raise SystemExit(1)
