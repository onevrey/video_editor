# -*- coding: utf-8 -*-
"""Вход в TikTok через браузер и сохранение cookies для публикации видео.

Приложение использует cookies, чтобы не хранить логин и пароль.
После входа cookies лежат в cookies.json рядом с main.py.
"""

from __future__ import annotations

import json
import os
import time
from pathlib import Path

BASE_DIR = Path(__file__).resolve().parent
COOKIES_JSON = BASE_DIR / "cookies.json"
COOKIES_TXT = BASE_DIR / "cookies.txt"

LOGIN_URL = "https://www.tiktok.com/login"
LOGIN_TIMEOUT = 15 * 60  # секунд на ручной вход

SESSION_COOKIE_NAMES = ("sessionid",)

# Поля, которые понимает Playwright (лишние ключи он не принимает).
COOKIE_FIELDS = (
    "name",
    "value",
    "domain",
    "path",
    "expires",
    "httpOnly",
    "secure",
    "sameSite",
)

_CHANNELS = {"chrome": "chrome", "edge": "msedge"}


def detect_browser() -> str:
    """Возвращает браузер для публикации: 'chrome', 'edge' или 'chromium'."""
    local = os.environ.get("LOCALAPPDATA", "")
    program_files = os.environ.get("ProgramFiles", r"C:\Program Files")
    program_files_x86 = os.environ.get("ProgramFiles(x86)", r"C:\Program Files (x86)")

    chrome_candidates = [
        Path(program_files) / "Google" / "Chrome" / "Application" / "chrome.exe",
        Path(program_files_x86) / "Google" / "Chrome" / "Application" / "chrome.exe",
        Path(local) / "Google" / "Chrome" / "Application" / "chrome.exe",
    ]
    edge_candidates = [
        Path(program_files_x86) / "Microsoft" / "Edge" / "Application" / "msedge.exe",
        Path(program_files) / "Microsoft" / "Edge" / "Application" / "msedge.exe",
    ]

    if any(path.exists() for path in chrome_candidates):
        return "chrome"
    if any(path.exists() for path in edge_candidates):
        return "edge"
    return "chromium"


def _launch_browser(playwright, browser_name: str):
    """Запускает видимое окно браузера."""
    kwargs = {
        "headless": False,
        "args": ["--disable-blink-features=AutomationControlled"],
    }
    channel = _CHANNELS.get(browser_name)
    if channel:
        kwargs["channel"] = channel
    return playwright.chromium.launch(**kwargs)


def _collect_tiktok_cookies(context) -> list[dict]:
    result: list[dict] = []
    for cookie in context.cookies():
        if "tiktok.com" not in cookie.get("domain", ""):
            continue
        if not cookie.get("value"):
            continue
        result.append({key: cookie[key] for key in COOKIE_FIELDS if key in cookie})
    return result


def _save_cookies(cookies: list[dict]) -> None:
    tmp = COOKIES_JSON.with_suffix(".json.tmp")
    tmp.write_text(
        json.dumps(cookies, ensure_ascii=False, indent=2),
        encoding="utf-8",
    )
    os.replace(tmp, COOKIES_JSON)


def save_cookies(cookies: list[dict]) -> None:
    """Сохраняет cookies в cookies.json."""
    _save_cookies(cookies)


def load_cookies_txt(path: Path | None = None) -> list[dict]:
    """Читает файл cookies.txt в формате Netscape.

    Возвращает cookies в формате Playwright. Понимает префикс #HttpOnly_,
    сессионные cookie с expiration=0 и файлы с BOM.
    """
    source = path or COOKIES_TXT
    try:
        text = source.read_text(encoding="utf-8-sig", errors="replace")
    except OSError:
        return []

    cookies: list[dict] = []
    for raw_line in text.splitlines():
        line = raw_line.strip()
        if not line:
            continue

        http_only = False
        if line.startswith("#HttpOnly_"):
            http_only = True
            line = line[len("#HttpOnly_") :]
        elif line.startswith("#"):
            continue

        parts = line.split("\t")
        if len(parts) < 7:
            continue

        domain, _flag, cookie_path, secure, expires, name = parts[:6]
        value = "\t".join(parts[6:])
        if not name or not value or "tiktok.com" not in domain:
            continue

        try:
            expires_at = float(expires)
        except ValueError:
            expires_at = -1
        if expires_at <= 0:
            expires_at = -1  # сессионная cookie

        cookies.append(
            {
                "name": name,
                "value": value,
                "domain": domain,
                "path": cookie_path or "/",
                "expires": expires_at,
                "secure": secure.upper() == "TRUE",
                "httpOnly": http_only,
            }
        )

    return cookies


def _print_browser_error(error: Exception) -> None:
    text = str(error)
    print(f"\n[!] Ошибка браузера: {text}")
    if "executable" in text.lower():
        print("    Не найден браузер для Playwright. Установите Google Chrome")
        print("    или запустите: Запустить.bat --install-browser")


def interactive_login() -> bool:
    """Открывает браузер, ждёт ручной вход и сохраняет cookies.

    Возвращает True, если cookies с sessionid получены и сохранены.
    """
    try:
        from playwright.sync_api import Error as PlaywrightError
        from playwright.sync_api import sync_playwright
    except ImportError:
        print("\n[!] Не установлена библиотека Playwright.")
        print("    Запустите приложение через «Запустить.bat» — он всё установит.")
        return False

    browser_name = detect_browser()
    print(f"\n[>] Открываю браузер ({browser_name})...")

    cookies: list[dict] = []
    try:
        with sync_playwright() as playwright:
            browser = _launch_browser(playwright, browser_name)
            context = browser.new_context(
                viewport={"width": 1280, "height": 900},
                locale="ru-RU",
            )
            context.add_init_script(
                "Object.defineProperty(navigator, 'webdriver', {get: () => undefined});"
            )
            page = context.new_page()

            try:
                page.goto(LOGIN_URL, wait_until="domcontentloaded", timeout=60_000)
            except PlaywrightError as error:
                _print_browser_error(error)
                browser.close()
                return False

            print("=" * 64)
            print(" Войдите в TikTok в открывшемся окне браузера.")
            print(" Подойдёт вход по email/телефону, через Google или по QR-коду.")
            print(" После входа cookies сохранятся автоматически.")
            print(" Ожидание входа: до 15 минут. Для отмены закройте окно браузера.")
            print("=" * 64)

            deadline = time.time() + LOGIN_TIMEOUT
            session_found = False
            while time.time() < deadline:
                if not browser.is_connected():
                    print("\n[!] Окно браузера закрыто. Вход отменён.")
                    return False

                try:
                    current = context.cookies()
                except PlaywrightError:
                    print("\n[!] Окно браузера закрыто. Вход отменён.")
                    return False

                if any(
                    cookie.get("name") in SESSION_COOKIE_NAMES and cookie.get("value")
                    for cookie in current
                ):
                    session_found = True
                    break

                try:
                    page.wait_for_timeout(1000)
                except PlaywrightError:
                    pass

            if not session_found:
                print("\n[!] Время ожидания истекло — вход не выполнен.")
                browser.close()
                return False

            # Даём TikTok дописать остальные cookies после входа.
            try:
                page.wait_for_timeout(2500)
            except PlaywrightError:
                pass

            cookies = _collect_tiktok_cookies(context)
            browser.close()

    except PlaywrightError as error:
        _print_browser_error(error)
        return False

    if not any(cookie.get("name") in SESSION_COOKIE_NAMES for cookie in cookies):
        print("\n[!] Не удалось получить cookie sessionid. Попробуйте войти ещё раз.")
        return False

    _save_cookies(cookies)
    print(f"\n[OK] Вход выполнен. Сохранено cookies: {len(cookies)}")
    print(f"     Файл: {COOKIES_JSON.name}")
    return True


def load_saved_cookies() -> list[dict] | None:
    """Читает cookies.json. Возвращает None, если файла нет или он битый."""
    try:
        data = json.loads(COOKIES_JSON.read_text(encoding="utf-8-sig"))
    except (OSError, ValueError):
        return None

    if not isinstance(data, list) or not data:
        return None

    cookies = [
        item
        for item in data
        if isinstance(item, dict) and item.get("name") and item.get("value")
    ]
    return cookies or None


def cookies_are_valid(cookies: list[dict]) -> bool:
    """Проверяет, что sessionid есть и не истёк по времени."""
    now = time.time()
    for cookie in cookies:
        if cookie.get("name") not in SESSION_COOKIE_NAMES:
            continue
        expires = cookie.get("expires", -1)
        if expires is None or expires == -1:
            return True
        try:
            return float(expires) > now
        except (TypeError, ValueError):
            return True
    return False
