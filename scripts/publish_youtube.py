# -*- coding: utf-8 -*-
"""Внутренний модуль публикации YouTube Shorts для Video Studio.

Запускается только из приложения Video Studio через внутренний протокол
(переменная окружения VIDEO_STUDIO_INTERNAL=1 и JSON-задача в stdin).
"""

from __future__ import annotations

import json
import os
import re
import shutil
import sys
import time
from pathlib import Path

STUDIO_URL = "https://studio.youtube.com/?hl=en"
UPLOAD_URL = "https://www.youtube.com/upload?hl=en"

SUPPORTED_EXTENSIONS = frozenset(
    {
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
    }
)

VISIBILITY_NAMES = {
    "public": "PUBLIC",
    "unlisted": "UNLISTED",
    "private": "PRIVATE",
}

VISIBILITY_TEXTS = {
    "public": (
        "Public",
        "Публичный",
        "Публичное",
        "Открытый доступ",
        "Общедоступное",
        "Для всех",
        "Все",
    ),
    "unlisted": (
        "Unlisted",
        "Доступ по ссылке",
        "По ссылке",
        "Ограниченный доступ по ссылке",
    ),
    "private": (
        "Private",
        "Личный",
        "Личное",
        "Ограниченный доступ",
        "Только я",
        "Только вы",
    ),
}

COOKIE_DOMAIN_HINTS = (
    "youtube.com",
    "google.com",
    "googleusercontent.com",
    "gstatic.com",
)

COOKIE_SESSION_NAMES = (
    "SID",
    "__Secure-1PSID",
    "__Secure-3PSID",
)


class PublishError(Exception):
    """Ошибка публикации для отображения в журнале Video Studio."""


class AuthError(PublishError):
    """Требуется вход в аккаунт Google/YouTube."""


def _log(message: str) -> None:
    print(message, flush=True)


def _app_dir() -> Path:
    """Папка приложения: путь из VIDEO_STUDIO_APP_DIR или корень проекта."""
    configured = os.environ.get("VIDEO_STUDIO_APP_DIR", "").strip()
    if configured:
        return Path(configured)
    return Path(__file__).resolve().parent.parent


def default_data_dir() -> Path:
    return _app_dir() / "data" / "accounts" / "youtube"


def default_logs_dir() -> Path:
    return _app_dir() / "logs"


def find_browser_exe(browser: str = "chrome") -> str | None:
    """Возвращает путь к chrome.exe или msedge.exe."""
    local = os.environ.get("LOCALAPPDATA", "")
    pf = os.environ.get("PROGRAMFILES", r"C:\Program Files")
    pf86 = os.environ.get("PROGRAMFILES(X86)", r"C:\Program Files (x86)")

    if browser == "edge":
        candidates = [
            Path(pf86) / "Microsoft/Edge/Application/msedge.exe",
            Path(pf) / "Microsoft/Edge/Application/msedge.exe",
            Path(local) / "Microsoft/Edge/Application/msedge.exe",
        ]
        names = ("msedge.exe", "msedge")
    else:
        candidates = [
            Path(pf) / "Google/Chrome/Application/chrome.exe",
            Path(pf86) / "Google/Chrome/Application/chrome.exe",
            Path(local) / "Google/Chrome/Application/chrome.exe",
        ]
        names = ("chrome.exe", "chrome")

    for path in candidates:
        if path.is_file():
            return str(path)
    for name in names:
        found = shutil.which(name)
        if found:
            return found
    return None


def detect_browser() -> str:
    if find_browser_exe("chrome"):
        return "chrome"
    if find_browser_exe("edge"):
        return "edge"
    return "chrome"


def load_cookies_txt(path: Path | str) -> list[dict]:
    """Читает cookies.txt в формате Netscape и возвращает cookies Playwright."""
    source = Path(path)
    try:
        text = source.read_text(encoding="utf-8-sig", errors="replace")
    except OSError:
        return []

    cookies: list[dict] = []
    now = time.time()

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
            parts = line.split(None, 6)
        if len(parts) < 7:
            continue

        domain, _flag, cookie_path, secure, expires, name = parts[:6]
        value = "\t".join(parts[6:])
        if not name or not value:
            continue

        domain_lower = domain.lower()
        if not any(hint in domain_lower for hint in COOKIE_DOMAIN_HINTS):
            continue

        try:
            expires_at = float(expires)
        except ValueError:
            expires_at = -1
        if expires_at <= 0:
            expires_at = -1
        elif expires_at < now:
            continue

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


def cookies_have_session(cookies: list[dict]) -> bool:
    names = {cookie.get("name") for cookie in cookies}
    return any(name in names for name in COOKIE_SESSION_NAMES)


def _session_signature(cookies: list[dict] | None) -> tuple[tuple[str, str], ...]:
    """Возвращает ключевые cookies входа YouTube для сравнения аккаунтов."""
    if not cookies:
        return ()
    items = {
        (str(cookie.get("name", "")), str(cookie.get("value", "")))
        for cookie in cookies
        if cookie.get("name") in COOKIE_SESSION_NAMES
        and str(cookie.get("domain", "")).lower().lstrip(".").endswith("youtube.com")
    }
    return tuple(sorted(items))


def save_cookies(cookies_file: Path, cookies: list[dict]) -> None:
    cookies_file.parent.mkdir(parents=True, exist_ok=True)
    tmp = cookies_file.with_suffix(".json.tmp")
    tmp.write_text(
        json.dumps(cookies, ensure_ascii=False, indent=2),
        encoding="utf-8",
    )
    os.replace(tmp, cookies_file)


def load_saved_cookies(cookies_file: Path) -> list[dict] | None:
    try:
        data = json.loads(cookies_file.read_text(encoding="utf-8-sig"))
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


class YouTubePublisher:
    """Загружает одно видео в YouTube Studio."""

    def __init__(
        self,
        data_dir: Path,
        logs_dir: Path,
        browser: str = "chrome",
        headless: bool = False,
        cookies: list[dict] | None = None,
    ):
        self.data_dir = data_dir
        self.profile_dir = data_dir / "chrome-profile"
        self.cookies_file = data_dir / "cookies.json"
        self.logs_dir = logs_dir
        self.browser = browser
        self.headless = headless
        self.cookies = cookies if cookies is not None else load_saved_cookies(self.cookies_file)
        self.last_debug: str | None = None
        self._pw = None
        self._context = None
        self._page = None

    def _start(self) -> None:
        from playwright.sync_api import sync_playwright

        if self._context is not None:
            return

        self.data_dir.mkdir(parents=True, exist_ok=True)
        self.profile_dir.mkdir(parents=True, exist_ok=True)
        self._pw = sync_playwright().start()

        options = {
            "user_data_dir": str(self.profile_dir),
            "headless": self.headless,
            "args": [
                "--disable-blink-features=AutomationControlled",
                "--no-first-run",
                "--no-default-browser-check",
            ],
            "ignore_default_args": ["--enable-automation"],
            "viewport": {"width": 1440, "height": 1000},
            "locale": "ru-RU",
        }
        channel = {"chrome": "chrome", "edge": "msedge"}.get(self.browser)
        if channel:
            options["channel"] = channel

        try:
            self._context = self._pw.chromium.launch_persistent_context(**options)
        except Exception as error:
            self._pw.stop()
            self._pw = None
            raise PublishError(
                "Не удалось запустить браузер. Закройте все окна Chrome, "
                "которые открывало приложение, и попробуйте снова."
            ) from error

        self._context.add_init_script(
            "Object.defineProperty(navigator, 'webdriver', {get: () => undefined});"
        )
        pages = self._context.pages
        self._page = pages[0] if pages else self._context.new_page()
        self._page.set_default_timeout(30_000)

    def _apply_cookies(self) -> None:
        if not self.cookies or self._context is None:
            return
        try:
            self._context.add_cookies(self.cookies)
            return
        except Exception:
            pass
        for cookie in self.cookies:
            try:
                self._context.add_cookies([cookie])
            except Exception:
                pass

    def _current_youtube_session(self) -> tuple[tuple[str, str], ...]:
        if self._context is None:
            return ()
        try:
            current = self._context.cookies(
                ["https://studio.youtube.com", "https://www.youtube.com"]
            )
        except Exception:
            return ()
        return _session_signature(current)

    def _sync_cookies_if_needed(self, page, ready: bool) -> bool:
        """Применяет cookies только при смене аккаунта или отсутствии входа."""
        if not self.cookies or self._context is None:
            return ready

        current_sig = self._current_youtube_session()
        desired_sig = _session_signature(self.cookies)
        if ready and desired_sig and current_sig == desired_sig:
            return True

        try:
            if current_sig or not ready:
                self._context.clear_cookies()
        except Exception:
            pass

        self._apply_cookies()
        try:
            page.goto(STUDIO_URL, wait_until="domcontentloaded", timeout=90_000)
        except Exception:
            return False
        return self._wait_studio_ready(page)

    def close(self) -> None:
        try:
            if self._context is not None:
                self._context.close()
        except Exception:
            pass
        try:
            if self._pw is not None:
                self._pw.stop()
        except Exception:
            pass
        self._context = None
        self._page = None
        self._pw = None

    @staticmethod
    def _logged_in(page) -> bool:
        try:
            if page.is_closed():
                return False
            url = page.url.lower()
        except Exception:
            return False
        if "accounts.google.com" in url or "/signin" in url:
            return False
        if "studio.youtube.com/channel/" in url:
            return True
        if "studio.youtube.com" in url:
            for selector in (
                "ytcp-button.ytcpAppHeaderCreateIcon",
                "#create-icon",
                "#upload-icon",
                "#avatar-btn",
                "ytcp-uploads-dialog",
            ):
                try:
                    if page.locator(selector).count():
                        return True
                except Exception:
                    continue
            return False
        try:
            return page.locator("#avatar-btn").count() > 0
        except Exception:
            return False

    @classmethod
    def _wait_studio_ready(cls, page, timeout: int = 25) -> bool:
        """Ждёт завершения редиректов входа и отрисовки интерфейса Studio."""
        deadline = time.time() + timeout
        login_since: float | None = None
        channel_since: float | None = None

        while time.time() < deadline:
            try:
                if page.is_closed():
                    return False
                url = page.url.lower()
            except Exception:
                return False

            if "accounts.google.com" in url or "/signin" in url:
                now = time.time()
                if login_since is None:
                    login_since = now
                if (
                    "/v3/signin" in url
                    or "/challenge/" in url
                    or "passive=true" not in url
                    or now - login_since >= 3.5
                ):
                    return False
                try:
                    page.wait_for_timeout(400)
                except Exception:
                    return False
                continue

            login_since = None

            if "studio.youtube.com/channel/" in url:
                now = time.time()
                if channel_since is None:
                    channel_since = now
                for selector in (
                    "ytcp-button.ytcpAppHeaderCreateIcon",
                    "#create-icon",
                    "#upload-icon",
                    "#avatar-btn",
                    "ytcp-uploads-dialog",
                ):
                    try:
                        if page.locator(selector).count():
                            return True
                    except Exception:
                        continue
                if now - channel_since >= 2.5:
                    return True
            elif "youtube.com" in url and cls._logged_in(page):
                return True

            try:
                page.wait_for_timeout(400)
            except Exception:
                return False

        return cls._logged_in(page)

    def ensure_login(self) -> None:
        if self._context is None:
            self._start()
        page = self._page
        if page is None:
            raise AuthError("Не удалось открыть страницу браузера.")

        if not self._wait_studio_ready(page, timeout=5):
            try:
                page.goto(STUDIO_URL, wait_until="domcontentloaded", timeout=90_000)
            except Exception as error:
                self.close()
                raise PublishError(
                    f"Не удалось открыть YouTube Studio: {error}"
                ) from error
            ready = self._wait_studio_ready(page)
            ready = self._sync_cookies_if_needed(page, ready)
        else:
            ready = True

        if ready:
            return

        _log("[i] Войдите в Google/YouTube в открывшемся окне браузера.")
        _log("    Видео загрузится автоматически после входа.")

        deadline = time.time() + 600
        while time.time() < deadline:
            try:
                if page.is_closed():
                    raise AuthError("Окно браузера было закрыто до завершения входа.")
                if self._logged_in(page):
                    _log("[OK] Вход в YouTube выполнен.")
                    return
                page.wait_for_timeout(1000)
            except AuthError:
                raise
            except Exception:
                break

        raise AuthError("Вход в YouTube не был завершён за 10 минут.")

    def publish(
        self,
        video_path: Path,
        title: str,
        description: str = "",
        visibility: str = "private",
        preview_path: Path | None = None,
    ) -> str:
        if self._context is None:
            self.ensure_login()
        page = self._page
        if page is None:
            raise AuthError("Браузер не запущен.")

        try:
            if "studio.youtube.com/channel/" not in page.url.lower():
                page.goto(STUDIO_URL, wait_until="domcontentloaded", timeout=90_000)
            if not self._wait_studio_ready(page):
                self.close()
                self.ensure_login()
                page = self._page
                if page is None:
                    raise AuthError("Не удалось войти в YouTube.")
                page.goto(STUDIO_URL, wait_until="domcontentloaded", timeout=90_000)
                if not self._wait_studio_ready(page):
                    raise AuthError(
                        "YouTube требует войти в аккаунт. Проверьте cookies или войдите в браузере."
                    )

            file_input = self._wait_file_input(page)
            file_input.set_input_files(str(video_path))
            self._wait_details(page)

            self._fill_details(page, title, description)
            if preview_path is not None:
                self._try_upload_thumbnail(page, preview_path)
            self._answer_questions(page)
            self._go_to_visibility(page)
            self._answer_questions(page)
            self._set_visibility(page, visibility)
            self._answer_questions(page)
            return self._finish_publish(page)
        except PublishError:
            self._save_debug(page, "error")
            raise
        except Exception as error:
            self._save_debug(page, "error")
            if "has been closed" in str(error).lower():
                raise PublishError(
                    "Окно браузера было закрыто до завершения публикации."
                ) from error
            raise PublishError(f"Ошибка при работе с YouTube Studio: {error}") from error

    @staticmethod
    def _find_file_input(page):
        for selector in (
            "ytcp-uploads-dialog input[type=file]",
            "ytcp-uploads-file-picker input[type=file]",
            "input[type=file][name='Filedata']",
            "input[type=file]",
        ):
            try:
                locator = page.locator(selector)
                if locator.count():
                    return locator.first
            except Exception:
                continue
        return None

    def _wait_for_file_input(self, page, timeout: float = 6.0):
        deadline = time.time() + timeout
        while time.time() < deadline:
            if page.is_closed():
                raise PublishError(
                    "Окно браузера было закрыто до завершения загрузки."
                )
            file_input = self._find_file_input(page)
            if file_input is not None:
                return file_input
            page.wait_for_timeout(300)
        return None

    def _try_open_upload_ui(self, page) -> bool:
        """Открывает окно загрузки через кнопки интерфейса YouTube Studio."""
        create = self._first_visible(
            page,
            (
                "ytcp-button.ytcpAppHeaderCreateIcon button",
                "ytcp-button.ytcpAppHeaderCreateIcon",
                "#create-icon",
                "ytcp-button#create-icon",
                "button[aria-label='Создать']",
                "button[aria-label='Create']",
            ),
        )
        if create is None:
            candidate = page.get_by_role(
                "button", name=re.compile(r"^(Create|Создать)$", re.I)
            )
            for index in range(min(candidate.count(), 4)):
                element = candidate.nth(index)
                try:
                    if element.is_visible():
                        create = element
                        break
                except Exception:
                    continue

        if create is not None:
            try:
                self._safe_click(create)
                page.wait_for_timeout(700)
                upload_pattern = re.compile(
                    r"^(Upload videos?|Добавить видео|Загрузить видео|Добавить ролики?)\s*$",
                    re.I,
                )
                menu_item = None
                for selector in (
                    "tp-yt-paper-item",
                    "[role='menuitem']",
                    "ytcp-ve",
                ):
                    items = page.locator(selector)
                    for index in range(min(items.count(), 20)):
                        element = items.nth(index)
                        try:
                            if not element.is_visible():
                                continue
                            lines = [
                                line.strip()
                                for line in (
                                    element.inner_text(timeout=1000) or ""
                                ).splitlines()
                                if line.strip()
                            ]
                            if any(upload_pattern.match(line) for line in lines):
                                menu_item = element
                                break
                        except Exception:
                            continue
                    if menu_item is not None:
                        break

                if menu_item is None:
                    text_items = page.get_by_text(upload_pattern)
                    for index in range(min(text_items.count(), 6)):
                        element = text_items.nth(index)
                        try:
                            if element.is_visible():
                                menu_item = element
                                break
                        except Exception:
                            continue

                if menu_item is not None:
                    self._safe_click(menu_item)
                    if self._wait_for_file_input(page, timeout=6.0) is not None:
                        return True
                else:
                    page.keyboard.press("Escape")
                    page.wait_for_timeout(300)
            except PublishError:
                raise
            except Exception:
                pass

        direct = self._first_visible(
            page,
            (
                "button[aria-label='Добавить видео']",
                "button[aria-label='Upload videos']",
                "ytcp-icon-button#upload-icon",
                "#upload-icon",
            ),
        )
        if direct is not None:
            try:
                self._safe_click(direct)
                if self._wait_for_file_input(page, timeout=6.0) is not None:
                    return True
            except PublishError:
                raise
            except Exception:
                pass

        return False

    def _wait_file_input(self, page, timeout: int = 90):
        started = time.time()
        deadline = started + timeout
        next_ui_attempt = 0.0
        tried_upload_url = False

        while time.time() < deadline:
            if page.is_closed():
                raise PublishError(
                    "Окно браузера было закрыто до завершения загрузки."
                )

            file_input = self._find_file_input(page)
            if file_input is not None:
                return file_input

            self._raise_upload_error(page)

            now = time.time()
            if now >= next_ui_attempt:
                if self._try_open_upload_ui(page):
                    file_input = self._find_file_input(page)
                    if file_input is not None:
                        return file_input
                next_ui_attempt = time.time() + 4.0

            if not tried_upload_url and time.time() - started >= 18.0:
                tried_upload_url = True
                try:
                    page.goto(
                        UPLOAD_URL, wait_until="domcontentloaded", timeout=90_000
                    )
                    self._wait_studio_ready(page, timeout=20)
                    next_ui_attempt = 0.0
                    continue
                except PublishError:
                    raise
                except Exception:
                    pass

            page.wait_for_timeout(800)

        raise PublishError(
            "Не нашёл кнопку выбора файла. Возможно, YouTube изменил интерфейс."
        )

    def _wait_details(self, page, timeout: int = 300) -> None:
        deadline = time.time() + timeout
        while time.time() < deadline:
            if page.is_closed():
                raise PublishError(
                    "Окно браузера было закрыто во время загрузки видео."
                )
            if self._first_visible(
                page, ("#title-textarea", "ytcp-uploads-dialog #textbox")
            ):
                return
            self._raise_upload_error(page)
            page.wait_for_timeout(1000)
        raise PublishError(
            "Видео не появилось в окне загрузки YouTube. "
            "Проверьте формат файла и интернет."
        )

    def _fill_details(self, page, title: str, description: str) -> None:
        title_box = self._first_visible(
            page,
            (
                "ytcp-social-suggestions-textbox#title-textarea #textbox",
                "#title-textarea [contenteditable='true']",
                "ytcp-social-suggestions-textbox#title-textarea [contenteditable='true']",
            ),
        )
        if title_box is None:
            candidate = page.get_by_role(
                "textbox", name=re.compile(r"Title|Название", re.I)
            )
            if candidate.count():
                title_box = candidate.first
        if title_box is None:
            raise PublishError("Не нашёл поле названия видео.")

        self._fill_editable(page, title_box, title)

        desc_box = self._first_visible(
            page,
            (
                "ytcp-social-suggestions-textbox#description-textarea #textbox",
                "#description-textarea [contenteditable='true']",
                "ytcp-social-suggestions-textbox#description-textarea [contenteditable='true']",
            ),
        )
        if desc_box is None:
            for label in ("Show more", "Ещё", "Показать больше", "Развернуть"):
                button = page.get_by_text(label, exact=True)
                if button.count():
                    try:
                        self._safe_click(button.first)
                        page.wait_for_timeout(700)
                    except Exception:
                        pass
                    break
            desc_box = self._first_visible(
                page,
                (
                    "ytcp-social-suggestions-textbox#description-textarea #textbox",
                    "#description-textarea [contenteditable='true']",
                    "ytcp-social-suggestions-textbox#description-textarea [contenteditable='true']",
                ),
            )
        if desc_box is None:
            candidate = page.get_by_role(
                "textbox", name=re.compile(r"Description|Описание", re.I)
            )
            if candidate.count():
                desc_box = candidate.first
        if desc_box is not None:
            self._fill_editable(page, desc_box, description)

        page.keyboard.press("Tab")
        page.wait_for_timeout(500)

    @staticmethod
    def _find_thumbnail_input(page):
        selectors = (
            "input[type='file'][id*='thumb' i]",
            "input[type='file'][name*='thumb' i]",
            "ytcp-thumbnail-upload input[type='file']",
            "[class*='thumbnail' i] input[type='file']",
            "[id*='thumbnail' i] input[type='file']",
            "input[type='file'][accept*='image']",
        )
        for selector in selectors:
            locator = page.locator(selector)
            for index in range(min(locator.count(), 8)):
                element = locator.nth(index)
                try:
                    accept = (element.get_attribute("accept") or "").lower()
                    if "video" in accept and "image" not in accept:
                        continue
                    return element
                except Exception:
                    continue
        return None

    def _find_thumbnail_control(self, page, timeout_ms: int = 3500):
        patterns = (
            r"^Upload thumbnail$",
            r"^Change thumbnail$",
            r"^Edit thumbnail$",
            r"^Загрузить миниатюру$",
            r"^Изменить миниатюру$",
            r"^Загрузить обложку$",
        )
        selectors = (
            "#select-thumbnail-button",
            "ytcp-button#select-thumbnail-button",
            "button[aria-label*='thumbnail' i]",
            "button[aria-label*='миниатюр' i]",
            "[class*='thumbnail' i] button",
            "[id*='thumbnail' i] button",
        )
        deadline = time.time() + timeout_ms / 1000.0
        while time.time() < deadline:
            for selector in selectors:
                locator = page.locator(selector)
                for index in range(min(locator.count(), 6)):
                    element = locator.nth(index)
                    try:
                        if element.is_visible() and element.is_enabled():
                            return element
                    except Exception:
                        continue
            for pattern in patterns:
                regex = re.compile(pattern, re.I)
                for selector in ("button", "[role='button']", "[aria-label]"):
                    locator = page.locator(selector).filter(has_text=regex)
                    for index in range(min(locator.count(), 8)):
                        element = locator.nth(index)
                        try:
                            if element.is_visible() and element.is_enabled():
                                return element
                        except Exception:
                            continue
                    if selector == "[aria-label]":
                        break
                labelled = page.locator("button[aria-label], [role='button'][aria-label]")
                for index in range(min(labelled.count(), 50)):
                    element = labelled.nth(index)
                    try:
                        if not element.is_visible():
                            continue
                        label = element.get_attribute("aria-label") or ""
                        if regex.search(label):
                            return element
                    except Exception:
                        continue
            page.wait_for_timeout(300)
        return None

    @staticmethod
    def _confirm_thumbnail_dialog(page) -> None:
        try:
            dialogs = page.get_by_role("dialog")
        except Exception:
            return
        for index in range(min(dialogs.count(), 4)):
            dialog = dialogs.nth(index)
            try:
                if not dialog.is_visible():
                    continue
                text = dialog.inner_text(timeout=1000) or ""
            except Exception:
                continue
            if not re.search(
                r"thumbnail|миниатюр|обложк", text, re.I
            ):
                continue
            for label in ("Done", "Save", "Apply", "Готово", "Сохранить", "Применить"):
                try:
                    button = dialog.get_by_role(
                        "button", name=re.compile(rf"^{re.escape(label)}$", re.I)
                    )
                    for btn_index in range(min(button.count(), 4)):
                        candidate = button.nth(btn_index)
                        if candidate.is_visible() and candidate.is_enabled():
                            candidate.click(timeout=5000)
                            page.wait_for_timeout(1500)
                            return
                except Exception:
                    continue

    def _try_upload_thumbnail(self, page, preview_path: Path) -> None:
        """Пытается загрузить превью-картинку; ошибка не должна валить публикацию."""
        _log("[>] Загружаю превью (миниатюру) в YouTube Shorts...")
        try:
            file_input = self._find_thumbnail_input(page)
            if file_input is None:
                control = self._first_visible(
                    page,
                    (
                        "#select-thumbnail-button",
                        "ytcp-button#select-thumbnail-button",
                    ),
                )
                if control is None:
                    control = self._find_thumbnail_control(page)
                if control is not None:
                    try:
                        control.scroll_into_view_if_needed(timeout=3000)
                    except Exception:
                        pass
                    try:
                        self._safe_click(control)
                    except Exception:
                        pass
                    page.wait_for_timeout(1500)
                    file_input = self._find_thumbnail_input(page)
                    if file_input is None and control is not None:
                        # Некоторые версии Studio сразу открывают системный выбор файла.
                        try:
                            with page.expect_file_chooser(timeout=3500) as chooser_info:
                                self._safe_click(control)
                            chooser_info.value.set_files(str(preview_path))
                            page.wait_for_timeout(2800)
                            self._confirm_thumbnail_dialog(page)
                            _log("[OK] Превью загружено в YouTube Shorts.")
                            return
                        except Exception:
                            if page.is_closed():
                                raise

            if file_input is None:
                _log(
                    "[!] Не нашёл поле загрузки миниатюры в YouTube Studio — пропускаю превью."
                )
                return

            file_input.set_input_files(str(preview_path))
            page.wait_for_timeout(2800)
            self._confirm_thumbnail_dialog(page)
            _log("[OK] Превью загружено в YouTube Shorts.")
        except Exception as error:
            _log(f"[!] Не удалось загрузить превью в YouTube Shorts: {error}")

    def _go_to_visibility(self, page, timeout: int = 600) -> None:
        deadline = time.time() + timeout
        for _ in range(8):
            self._answer_questions(page)
            if self._visibility_visible(page):
                return

            next_button = self._find_next(page)
            if next_button is None:
                if time.time() > deadline:
                    break
                page.wait_for_timeout(1500)
                continue

            remaining = max(10, int(deadline - time.time()))
            if not self._wait_enabled(next_button, remaining):
                raise PublishError(
                    "Кнопка «Далее» не стала доступной. "
                    "Проверьте, все ли обязательные поля заполнены."
                )
            self._safe_click(next_button)
            page.wait_for_timeout(1800)

        if self._visibility_visible(page):
            return
        raise PublishError(
            "Не удалось дойти до шага «Видимость». "
            "Возможно, YouTube показывает дополнительный вопрос."
        )

    def _answer_questions(self, page) -> None:
        self._answer_made_for_kids(page)
        self._answer_altered_content(page)

    def _answer_made_for_kids(self, page) -> None:
        radios = page.locator(
            "tp-yt-paper-radio-button[name='VIDEO_MADE_FOR_KIDS_NOT_MFK'], "
            "input[name='VIDEO_MADE_FOR_KIDS_NOT_MFK']"
        )
        for index in range(min(radios.count(), 4)):
            radio = radios.nth(index)
            try:
                if radio.is_visible():
                    if not self._is_checked(radio):
                        self._safe_click(radio)
                        page.wait_for_timeout(500)
                    return
            except Exception:
                continue

        for pattern in (
            r"No, (it'?s|this video is) not made for kids",
            r"Нет, (это видео|видео|контент) не для детей",
        ):
            label = page.get_by_text(re.compile(pattern, re.I))
            if label.count():
                try:
                    node = label.first
                    parent = node.locator("xpath=ancestor::tp-yt-paper-radio-button[1]")
                    target = parent.first if parent.count() else node
                    if not self._is_checked(target):
                        self._safe_click(target)
                        page.wait_for_timeout(500)
                    return
                except Exception:
                    continue

    def _answer_altered_content(self, page) -> None:
        radios = page.locator(
            "tp-yt-paper-radio-button[name='VIDEO_HAS_ALTERED_CONTENT_NO'], "
            "input[name='VIDEO_HAS_ALTERED_CONTENT_NO']"
        )
        for index in range(min(radios.count(), 4)):
            radio = radios.nth(index)
            try:
                if radio.is_visible():
                    if not self._is_checked(radio):
                        self._safe_click(radio)
                        page.wait_for_timeout(500)
                    return
            except Exception:
                continue

        question = page.get_by_text(
            re.compile(
                r"Altered content|altered or synthetic|synthetic content|"
                r"изменённ\w* контент|измененн\w* контент|синтетическ\w* контент|"
                r"искусственн\w* интеллект",
                re.I,
            )
        )
        if not question.count():
            return

        for index in range(min(question.count(), 4)):
            node = question.nth(index)
            try:
                if not node.is_visible():
                    continue
            except Exception:
                continue

            container = node
            for _ in range(10):
                container = container.locator("xpath=..")
                radios = container.locator(
                    "tp-yt-paper-radio-button, [role='radio'], input[type='radio']"
                )
                if radios.count() >= 2:
                    for radio_index in range(min(radios.count(), 4)):
                        radio = radios.nth(radio_index)
                        try:
                            text = (
                                radio.inner_text()
                                or radio.get_attribute("aria-label")
                                or ""
                            )
                        except Exception:
                            text = ""
                        if re.match(r"\s*(No|Нет)\b", text, re.I):
                            if not self._is_checked(radio):
                                self._safe_click(radio)
                                page.wait_for_timeout(500)
                            return
                    break

        dialog = page.get_by_role("dialog").filter(
            has_text=re.compile(
                r"altered|synthetic|изменённ|измененн|синтетическ", re.I
            )
        )
        for index in range(min(dialog.count(), 3)):
            for label in ("No", "Нет"):
                button = dialog.nth(index).get_by_role(
                    "button", name=label, exact=True
                )
                if button.count():
                    self._safe_click(button.first)
                    page.wait_for_timeout(500)
                    return

    def _set_visibility(self, page, visibility: str) -> None:
        name = VISIBILITY_NAMES.get(visibility)
        if not name:
            raise PublishError(f"Неизвестная видимость: {visibility}")

        radios = page.locator(
            f"tp-yt-paper-radio-button[name='{name}'], input[name='{name}']"
        )
        clicked = False
        for index in range(min(radios.count(), 4)):
            radio = radios.nth(index)
            try:
                if radio.is_visible():
                    if not self._is_checked(radio):
                        self._safe_click(radio)
                    clicked = True
                    break
            except Exception:
                continue

        if not clicked:
            section = page.locator("ytcp-video-visibility-select").first
            for label in VISIBILITY_TEXTS[visibility]:
                candidates = (
                    section.get_by_text(label, exact=True)
                    if section.count()
                    else page.get_by_text(label, exact=True)
                )
                for index in range(min(candidates.count(), 4)):
                    try:
                        if candidates.nth(index).is_visible():
                            self._safe_click(candidates.nth(index))
                            clicked = True
                            break
                    except Exception:
                        continue
                if clicked:
                    break

        if not clicked:
            raise PublishError("Не нашёл настройку видимости видео.")
        page.wait_for_timeout(800)

    def _finish_publish(self, page) -> str:
        done = None
        locators = (
            page.locator("#done-button"),
            page.get_by_role(
                "button",
                name=re.compile(r"^(Publish|Save|Опубликовать|Сохранить)$", re.I),
            ),
        )
        for locator in locators:
            for index in range(min(locator.count(), 4)):
                element = locator.nth(index)
                try:
                    if element.is_visible():
                        done = element
                        break
                except Exception:
                    continue
            if done is not None:
                break

        if done is None:
            raise PublishError("Не нашёл кнопку «Опубликовать».")
        if not self._wait_enabled(done, 600):
            raise PublishError(
                "Кнопка публикации осталась недоступной. "
                "Проверьте обязательные поля и проверки YouTube."
            )
        self._safe_click(done)

        deadline = time.time() + 600
        while time.time() < deadline:
            if page.is_closed():
                raise PublishError(
                    "Окно браузера было закрыто до подтверждения публикации."
                )
            self._raise_upload_error(page)
            try:
                body = page.locator("body").inner_text(timeout=3000)
            except Exception:
                body = ""

            if re.search(
                r"Video published|Video saved|Видео опубликовано|Видео сохранено|"
                r"Your video has been published|Ссылка на видео|Video link",
                body,
                re.I,
            ):
                return self._extract_link(page)

            if re.search(r"/videos(?:/|$|\?)", page.url) and "upload" not in page.url:
                return self._extract_link(page)

            link = self._extract_link(page)
            if link and not self._first_visible(page, ("#done-button",)):
                return link

            page.wait_for_timeout(1000)

        raise PublishError("Не дождался подтверждения публикации от YouTube.")

    def _visibility_visible(self, page) -> bool:
        for name in ("PUBLIC", "UNLISTED", "PRIVATE"):
            locator = page.locator(
                f"tp-yt-paper-radio-button[name='{name}'], input[name='{name}']"
            )
            for index in range(min(locator.count(), 3)):
                try:
                    if locator.nth(index).is_visible():
                        return True
                except Exception:
                    continue
        try:
            body = page.locator("body").inner_text(timeout=2000)
        except Exception:
            return False
        return bool(re.search(r"^(Visibility|Видимость)\s*$", body, re.M))

    def _find_next(self, page):
        locators = (
            page.locator("#next-button"),
            page.get_by_role("button", name=re.compile(r"^(Next|Далее)$", re.I)),
        )
        for locator in locators:
            for index in range(min(locator.count(), 4)):
                element = locator.nth(index)
                try:
                    if element.is_visible():
                        return element
                except Exception:
                    continue
        return None

    def _wait_enabled(self, element, timeout: int) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            if self._is_enabled(element):
                return True
            time.sleep(1)
        return False

    @staticmethod
    def _is_enabled(element) -> bool:
        try:
            if element.is_disabled():
                return False
            if (element.get_attribute("aria-disabled") or "").lower() == "true":
                return False
            inner = element.locator("button")
            if inner.count() and inner.first.is_disabled():
                return False
            return True
        except Exception:
            return False

    @staticmethod
    def _is_checked(element) -> bool:
        try:
            if element.get_attribute("aria-checked") == "true":
                return True
            if element.get_attribute("checked") is not None:
                return True
            inner = element.locator("input[type='radio']")
            if inner.count():
                return inner.first.is_checked()
        except Exception:
            pass
        return False

    @staticmethod
    def _safe_click(element) -> None:
        try:
            element.click(timeout=5000)
        except Exception:
            element.click(force=True, timeout=5000)

    @staticmethod
    def _first_visible(page, selectors):
        for selector in selectors:
            locator = page.locator(selector)
            for index in range(min(locator.count(), 3)):
                element = locator.nth(index)
                try:
                    if element.is_visible():
                        return element
                except Exception:
                    continue
        return None

    @staticmethod
    def _fill_editable(page, element, text: str) -> None:
        try:
            element.click(timeout=5000)
        except Exception:
            element.click(force=True, timeout=5000)
        page.keyboard.press("Control+A")
        page.keyboard.press("Backspace")
        if text:
            page.keyboard.insert_text(text)
        page.wait_for_timeout(300)

    def _raise_upload_error(self, page) -> None:
        try:
            if page.locator("ytcp-uploads-dialog").count():
                text = page.locator("ytcp-uploads-dialog").first.inner_text(
                    timeout=2000
                )
            else:
                text = ""
        except Exception:
            text = ""

        checks = (
            (
                r"Daily upload limit|Превышен дневной лимит|Достигнут дневной лимит",
                "Достигнут дневной лимит загрузок YouTube. Попробуйте завтра.",
            ),
            (
                r"couldn'?t upload|Не удалось загрузить",
                "YouTube не смог загрузить видео.",
            ),
            (
                r"verify your account|Подтвердите аккаунт",
                "YouTube требует подтвердить аккаунт по телефону.",
            ),
            (
                r"too long|слишком длинн",
                "Видео слишком длинное для загрузки.",
            ),
        )
        for pattern, message in checks:
            if re.search(pattern, text, re.I):
                raise PublishError(message)

    @staticmethod
    def _extract_link(page) -> str:
        selectors = (
            "input#video-url",
            "a#video-link",
            "a[href*='youtu.be/']",
            "a[href*='youtube.com/shorts/']",
            "a[href*='youtube.com/watch']",
        )
        containers = []
        try:
            dialog = page.locator("ytcp-uploads-dialog")
            if dialog.count():
                containers.append(dialog.first)
        except Exception:
            pass
        containers.append(page)

        for container in containers:
            for selector in selectors:
                locator = container.locator(selector)
                for index in range(min(locator.count(), 3)):
                    element = locator.nth(index)
                    try:
                        value = (
                            element.get_attribute("href")
                            or element.input_value()
                            or element.inner_text()
                        )
                        if value and "http" in value:
                            return value.strip()
                    except Exception:
                        continue

        try:
            body = page.locator("body").inner_text(timeout=2000)
            match = re.search(
                r"https?://(?:youtu\.be/|www\.youtube\.com/shorts/)\S+", body
            )
            if match:
                return match.group(0)
        except Exception:
            pass
        return ""

    def _save_debug(self, page, reason: str) -> None:
        if page is None:
            return
        try:
            if page.is_closed():
                return
        except Exception:
            return
        try:
            self.logs_dir.mkdir(parents=True, exist_ok=True)
            stamp = time.strftime("%Y%m%d-%H%M%S")
            base = self.logs_dir / f"youtube-{stamp}-{reason}"
            try:
                page.screenshot(path=str(base.with_suffix(".png")), full_page=True)
            except Exception:
                pass
            try:
                base.with_suffix(".html").write_text(page.content(), encoding="utf-8")
            except Exception:
                pass
            try:
                info = f"URL: {page.url}\nReason: {reason}\n"
                base.with_suffix(".txt").write_text(info, encoding="utf-8")
            except Exception:
                pass
            self.last_debug = str(base.with_suffix(".png"))
        except Exception:
            pass


def run_request(payload: dict) -> int:
    raw_video = str(payload.get("video") or "").strip()
    if not raw_video:
        print("Не указан путь к видео.", file=sys.stderr, flush=True)
        return 1

    video_path = Path(raw_video)
    if not video_path.is_file() or video_path.stat().st_size == 0:
        print(f"Видео не найдено или пустое: {video_path}", file=sys.stderr, flush=True)
        return 1

    extension = video_path.suffix.lower().lstrip(".")
    if extension not in SUPPORTED_EXTENSIONS:
        print(
            f"Формат «.{extension}» не поддерживается YouTube.",
            file=sys.stderr,
            flush=True,
        )
        return 1

    data_dir = Path(payload.get("data_dir") or default_data_dir())
    logs_dir = Path(payload.get("logs_dir") or default_logs_dir())
    cookies_file = data_dir / "cookies.json"

    cookies: list[dict] | None = None
    raw_cookies_path = str(payload.get("cookies_path") or "").strip()
    if raw_cookies_path:
        source = Path(raw_cookies_path)
        loaded = load_cookies_txt(source)
        if not loaded:
            print(
                f"Не удалось прочитать YouTube cookies из файла: {source}",
                file=sys.stderr,
                flush=True,
            )
            return 1
        if not cookies_have_session(loaded):
            print(
                "В файле YouTube cookies нет сессионных cookies входа (SID / __Secure-1PSID).",
                file=sys.stderr,
                flush=True,
            )
            return 1
        save_cookies(cookies_file, loaded)
        cookies = loaded
        _log(f"[i] Импортировано cookies YouTube: {len(loaded)}")

    title = " ".join(str(payload.get("title") or "").split())[:100]
    if not title:
        title = video_path.stem.replace("_", " ").strip()[:100] or "Видео"
    description = str(payload.get("description") or "").strip()[:5000]
    visibility = str(payload.get("visibility") or "private").strip().lower()
    if visibility not in VISIBILITY_NAMES:
        visibility = "private"

    preview_path: Path | None = None
    raw_preview = str(payload.get("preview_image") or "").strip()
    if raw_preview:
        candidate = Path(raw_preview)
        if candidate.is_file():
            preview_path = candidate
            _log(f"[i] Превью: {candidate}")
        else:
            _log(f"[!] Файл превью не найден, пропускаю: {candidate}")

    publisher = YouTubePublisher(
        data_dir=data_dir,
        logs_dir=logs_dir,
        browser=detect_browser(),
        headless=False,
        cookies=cookies,
    )
    try:
        link = publisher.publish(
            video_path=video_path.resolve(),
            title=title,
            description=description,
            visibility=visibility,
            preview_path=preview_path,
        )
    except AuthError as error:
        print(str(error), file=sys.stderr, flush=True)
        return 2
    except PublishError as error:
        print(str(error), file=sys.stderr, flush=True)
        if publisher.last_debug:
            print(
                f"Скриншот диагностики: {publisher.last_debug}",
                file=sys.stderr,
                flush=True,
            )
        return 1
    except Exception as error:  # noqa: BLE001
        print(f"Ошибка публикации YouTube: {error}", file=sys.stderr, flush=True)
        if publisher.last_debug:
            print(
                f"Скриншот диагностики: {publisher.last_debug}",
                file=sys.stderr,
                flush=True,
            )
        return 1
    finally:
        publisher.close()

    if link:
        _log(f"[OK] Видео опубликовано: {link}")
    else:
        _log("[OK] Видео опубликовано.")
    return 0


def _entrypoint() -> int:
    if os.environ.get("VIDEO_STUDIO_INTERNAL") != "1":
        print(
            "Внутренний модуль Video Studio. Запускайте публикацию из приложения.",
            file=sys.stderr,
            flush=True,
        )
        return 1

    raw = sys.stdin.read()
    if not raw.strip():
        print(
            "Не переданы параметры публикации от Video Studio.",
            file=sys.stderr,
            flush=True,
        )
        return 1

    try:
        payload = json.loads(raw)
    except ValueError as error:
        print(f"Некорректный JSON задачи публикации: {error}", file=sys.stderr, flush=True)
        return 1

    if not isinstance(payload, dict):
        print("Некорректный формат задачи публикации.", file=sys.stderr, flush=True)
        return 1

    return run_request(payload)


if __name__ == "__main__":
    raise SystemExit(_entrypoint())
