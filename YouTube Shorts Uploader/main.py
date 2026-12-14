#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""YouTube Shorts Uploader — консольная публикация видео на YouTube.

Запуск: «Запустить.bat» (или python main.py).

Как пользоваться:
  1. При первом запуске войдите в Google в открывшемся Chrome.
  2. Вставьте путь к видео (можно перетащить файл в окно консоли).
  3. Введите название и описание, выберите видимость.
  4. Подтвердите — видео уйдёт на YouTube.
"""

from __future__ import annotations

import os
import sys
from pathlib import Path

BASE_DIR = Path(__file__).resolve().parent

# Форматы, которые принимает YouTube.
SUPPORTED_EXTENSIONS = (
    "mp4",
    "mov",
    "m4v",
    "avi",
    "wmv",
    "flv",
    "webm",
    "mkv",
    "mpg",
    "mpeg",
    "3gp",
    "3g2",
    "ts",
    "mts",
    "m2ts",
)

VISIBILITY_TITLES = {
    "public": "Публичное — видят все",
    "unlisted": "По ссылке — не показывается в поиске",
    "private": "Личное — только вы",
}

try:
    import playwright  # noqa: F401
    from youtube_uploader import (
        AuthError,
        COOKIES_JSON,
        UploadError,
        YouTubeUploader,
        cookies_have_session,
        detect_browser,
        load_cookies_txt,
        load_saved_cookies,
        remove_saved_cookies,
        save_cookies,
    )
except ImportError:
    print()
    print("[!] Не найдены нужные библиотеки (playwright / youtube_uploader).")
    print("    Запустите приложение через «Запустить.bat» — он установит всё нужное.")
    print()
    input("Нажмите Enter, чтобы закрыть окно...")
    raise SystemExit(1)

sys.path.insert(0, str(BASE_DIR))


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
    print("          YouTube Shorts Uploader — публикация видео")
    print("=" * 62)


def print_help() -> None:
    print_banner()
    print()
    print("Использование:")
    print("  Запустить.bat                 обычный запуск (вопросы в консоли)")
    print('  Запустить.bat "D:\\video.mp4"  сразу указать видео')
    print()
    print("Ключи:")
    print("  --login      войти в YouTube или сменить аккаунт")
    print("  --import-cookies  импортировать cookies.txt")
    print("  --public     опубликовать публично")
    print("  --unlisted   опубликовать по ссылке")
    print("  --private    опубликовать лично (только вы)")
    print("  -h, --help   эта справка")
    print()
    print("При запуске можно сразу выбрать cookies.txt — перетащите файл")
    print("в окно или введите «1», чтобы открыть проводник.")
    print()
    print("Shorts: вертикальное видео до 3 минут. Горизонтальное видео")
    print("YouTube опубликует как обычный ролик.")
    print()


def _clean_path_input(raw: str) -> str:
    """Убирает кавычки/пробелы и разворачивает %ПЕРЕМЕННЫЕ% и ~."""
    text = raw.strip()

    if text.startswith("&"):
        text = text[1:].strip()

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
        print(f"[!] Формат «.{extension}» не поддерживается YouTube.")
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


def ask_title(default: str) -> str:
    print(f"\nНазвание видео (Enter — «{default}»):")
    raw = ask("> ").strip()
    title = " ".join((raw or default).split())
    if len(title) > 100:
        title = title[:100]
        print("[!] Название обрезано до 100 символов (лимит YouTube).")
    return title or "Моё видео"


def ask_description() -> str:
    print("\nОписание (Enter — без описания). Хэштеги можно добавить сюда:")
    description = ask("> ").strip()
    if len(description) > 5000:
        description = description[:5000]
        print("[!] Описание обрезано до 5000 символов (лимит YouTube).")
    return description


def ask_visibility(default: str = "private") -> str:
    print("\nКто увидит видео?")
    print("  [1] Публичное — видят все")
    print("  [2] По ссылке — только у кого есть ссылка")
    print("  [3] Личное — только вы")
    hint = {"public": "1", "unlisted": "2", "private": "3"}.get(default, "3")
    raw = ask(f"Выбор [1/2/3, по умолчанию {hint}]: ").strip()
    if not raw:
        return default
    mapping = {"1": "public", "2": "unlisted", "3": "private"}
    if raw not in mapping:
        print("[!] Не понял выбор, использую «Личное».")
        return "private"
    return mapping[raw]


def show_summary(
    path: Path,
    title: str,
    description: str,
    visibility: str,
) -> None:
    print("\n" + "-" * 62)
    print(f"  Файл:       {path}")
    print(f"  Название:   {title}")
    print(f"  Описание:   {description or '(без описания)'}")
    print(f"  Видимость:  {VISIBILITY_TITLES.get(visibility, visibility)}")
    print("-" * 62)


def import_cookies_youtube(
    browser_name: str,
    source: Path | None = None,
) -> bool:
    """Импортирует cookies.txt в формате Netscape и проверяет вход."""
    print("\nИмпорт cookies для YouTube")
    if source is None:
        print("Нужен файл cookies.txt в формате Netscape.")
        print("Его экспортирует расширение «Get cookies.txt LOCALLY» на youtube.com,")
        print("когда вы уже вошли в аккаунт.")
        raw = _clean_path_input(ask("Путь к cookies.txt: "))
        if not raw:
            return False
        source = Path(raw)

    if not source.is_file():
        print(f"[!] Файл не найден: {source}")
        return False

    cookies = load_cookies_txt(source)
    if not cookies:
        print("[!] В файле не найдено подходящих cookies.")
        print("    Проверьте формат Netscape и домены youtube.com / google.com.")
        return False

    if not cookies_have_session(cookies):
        print("[!] В файле нет cookies входа Google (SID или __Secure-1PSID).")
        print("    Экспортируйте cookies на youtube.com, уже войдя в аккаунт.")
        return False

    print(f"[i] Прочитано cookies: {len(cookies)}")
    previous = load_saved_cookies()
    save_cookies(cookies)

    print("[i] Проверяю cookies в YouTube Studio...")
    uploader = YouTubeUploader(
        browser=browser_name,
        headless=False,
        cookies=cookies,
    )
    try:
        ok = uploader.check_login()
    except Exception as error:
        print(f"[!] Не удалось проверить cookies: {error}")
        ok = False
    finally:
        uploader.close()

    if ok:
        print("[OK] Cookies рабочие. Вход сохранён.")
        print(f"     Файл: {COOKIES_JSON}")
        return True

    remove_saved_cookies()
    print("[!] YouTube не принял эти cookies.")
    print("    Google часто привязывает сессию к браузеру и устройству.")
    print("    Попробуйте экспортировать cookies заново или войти через --login.")
    if previous:
        save_cookies(previous)
        print("[i] Прежние рабочие cookies восстановлены.")
    return False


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


def _browser_login(browser_name: str) -> bool:
    """Вход в YouTube в отдельном окне Chrome."""
    print("\nВход в YouTube. Откроется отдельное окно Chrome.\n")
    uploader = YouTubeUploader(browser=browser_name, headless=False)
    try:
        uploader.ensure_login(force=True)
    except UploadError as error:
        print(f"\n[!] {error}")
        return False
    finally:
        uploader.close()
    print("\n[OK] Вход выполнен.")
    return True


def startup_auth(browser_name: str) -> None:
    """Предлагает выбрать cookies.txt ещё до ввода пути к видео."""
    saved = load_saved_cookies()
    print()
    print("-" * 62)
    print("Вход в аккаунт YouTube")
    print("[i] Сохранённый вход: " + ("есть" if saved else "нет"))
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
        _browser_login(browser_name)
        return
    if low in ("1", "файл", "file", "выбрать", "browse", "..."):
        picked = _pick_cookies_file()
        if picked is None:
            print("[i] Файл не выбран.")
            return
        import_cookies_youtube(browser_name, picked)
        return
    import_cookies_youtube(browser_name, Path(raw))


def do_upload(
    path: Path,
    title: str,
    description: str,
    visibility: str,
    browser_name: str,
) -> str:
    """Загружает видео. Возвращает 'ok', 'auth' или 'error'."""
    if load_saved_cookies():
        print("\n[i] Вход: сохранённые cookies.")
    print("\n[>] Открываю Chrome и YouTube Studio...")
    print("    Не закрывайте окно браузера, пока не появится сообщение об успехе.")
    print("    Загрузка и обработка видео могут занять несколько минут.\n")

    uploader = YouTubeUploader(browser=browser_name, headless=False)
    try:
        link = uploader.upload(path, title, description, visibility)
    except AuthError as error:
        print(f"\n[!] {error}")
        print("    Запустите приложение с ключом --login и войдите в аккаунт.")
        return "auth"
    except UploadError as error:
        print(f"\n[!] {error}")
        if uploader.last_debug:
            print(f"    Скриншот для диагностики: {uploader.last_debug}")
        return "error"
    except Exception as error:  # noqa: BLE001
        print(f"\n[!] Ошибка: {error}")
        if uploader.last_debug:
            print(f"    Скриншот для диагностики: {uploader.last_debug}")
        return "error"
    finally:
        uploader.close()

    if link:
        print(f"\n[OK] Видео опубликовано: {link}")
    else:
        print("\n[OK] Видео опубликовано. Ссылку можно посмотреть в YouTube Studio.")
    return "ok"


def main() -> int:
    args = sys.argv[1:]
    if any(arg in ("-h", "--help") for arg in args):
        print_help()
        return 0

    def arg_value(name: str) -> str:
        try:
            index = args.index(name)
            return args[index + 1].strip() if index + 1 < len(args) else ""
        except ValueError:
            return ""

    video_arg = arg_value("--video")
    title_arg = arg_value("--title")
    description_arg = arg_value("--description")
    visibility_arg = arg_value("--visibility")
    cookies_arg = arg_value("--cookies")

    browser_name = detect_browser()
    if "--login" in args:
        print_banner()
        return 0 if _browser_login(browser_name) else 1

    if "--public" in args:
        visibility_arg = "public"
    elif "--unlisted" in args:
        visibility_arg = "unlisted"
    elif "--private" in args:
        visibility_arg = "private"

    banner_shown = False
    if "--import-cookies" in args:
        print_banner()
        banner_shown = True
        if not import_cookies_youtube(browser_name):
            return 1
        print("\nТеперь можно публиковать видео.")
        print()

    if not banner_shown:
        print_banner()

    if cookies_arg:
        source = Path(cookies_arg)
        cookies = load_cookies_txt(source)
        if not cookies:
            print(f"[!] Не удалось прочитать cookies из файла: {source}")
            return 1
        if not cookies_have_session(cookies):
            print("[!] В файле нет cookies входа Google.")
            return 1
        save_cookies(cookies)
        print(f"[i] Импортировано cookies: {len(cookies)}")

    cli_path = video_arg or next((arg for arg in args if not arg.startswith("-")), "")
    # Если видео не передано сразу, предложим выбрать cookies.txt до пути.
    if not cli_path and "--import-cookies" not in args:
        startup_auth(browser_name)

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
            import_cookies_youtube(browser_name)
            continue
        if command in ("login", "вход", "войти"):
            _browser_login(browser_name)
            continue

        video_path = check_video(_clean_path_input(raw))
        if video_path is None:
            continue

        default_title = video_path.stem.replace("_", " ").strip() or "Моё видео"
        title = title_arg or (ask_title(default_title) if not video_arg else default_title)
        description = description_arg if video_arg else ask_description()
        visibility = visibility_arg or (ask_visibility("private") if not video_arg else "private")

        show_summary(video_path, title, description, visibility)
        if not video_arg:
            confirm = ask("\nОпубликовать? [Enter — да, n — отмена]: ").strip().lower()
            if confirm in ("n", "н", "no", "нет"):
                print("Отменено.")
                continue

        result = do_upload(video_path, title, description, visibility, browser_name)
        if video_arg:
            return 0 if result == "ok" else 1


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except SystemExit:
        raise
    except Exception as error:  # noqa: BLE001
        print(f"\n[!] Непредвиденная ошибка: {error}")
        print("    Подробности — в README.md, раздел «Если что-то не работает».")
        input("Нажмите Enter, чтобы закрыть окно...")
        raise SystemExit(1)
