# -*- coding: utf-8 -*-
"""Внутренний помощник Gemini для Video Studio.

Запускается только из приложения Video Studio через внутренний протокол
(переменная окружения VIDEO_STUDIO_INTERNAL=1 и JSON-задача в stdin):
открывает https://gemini.google.com/app под cookies выбранного аккаунта,
прикрепляет готовое превью, отправляет запрос с текстом из поля «Текст для
превью» и оставляет окно браузера открытым до тех пор, пока пользователь его
не закроет. Профиль браузера хранится в папке данных аккаунта и не удаляется:
если Google потребует пароль или подтверждение по телефону, вход выполняется
вручную один раз, а дальше сохраняется в профиле. Если Google не
принял сохранённую сессию, открывается страница входа Google: после входа
пользователя свежие cookies сохраняются в файл аккаунта и запрос отправляется
автоматически.
"""

from __future__ import annotations

import json
import os
import re
import shutil
import sys
import time
from pathlib import Path
from urllib.parse import urlparse

GEMINI_URL = "https://gemini.google.com/app"
GOOGLE_LOGIN_URL = (
    "https://accounts.google.com/ServiceLogin"
    "?hl=ru&service=wise&continue=https%3A%2F%2Fgemini.google.com%2Fapp"
)

# Признаки страницы Gemini без входа. На такой странице тоже есть поле ввода
# (композер), поэтому одного его наличия недостаточно, чтобы считать вход
# выполненным.
LOGGED_OUT_MARKERS = (
    "чтобы сохранить историю",
    "войдите в аккаунт",
    "войдите, чтобы",
    "sign in to save",
    "sign in to continue",
    "sign in to keep",
    "to save your history",
)
LOGIN_TEXT_PATTERN = r"^\s*(Войти|Sign in)\b"
LOGIN_LINK_SELECTORS = (
    'a[href*="accounts.google.com/ServiceLogin"]',
    'a[href*="accounts.google.com/signin"]',
    'a[href*="accounts.google.com/v3/signin"]',
    'a[href*="accounts.google.com/AccountChooser"]',
)

# Через сколько секунд после открытия Gemini страница перезагружается: при
# первом открытии кнопка входа часто не успевает прогрузиться, и Gemini
# остаётся «разлогиненным», хотя cookies в порядке.
FIRST_LOAD_RELOAD_DELAY_SECS = 4.0
# Сколько раз обновить только страницу сайта (как кнопкой «Обновить» в браузере),
# если вход не определился, прежде чем перезапускать сам браузер.
PAGE_RELOAD_RETRIES = 3
# Сколько секунд ждать завершения входа после нажатия кнопки «Войти».
SIGN_IN_CLICK_TIMEOUT_SECS = 40.0
ACCOUNT_CHOICE_SELECTORS = (
    "div[data-identifier]",
    "[data-email]",
    "li [role='link'][data-identifier]",
    "ul li div[role='link']",
)
# Сколько секунд ждём готовую картинку в ответе Gemini.
IMAGE_RESULT_TIMEOUT_SECS = 240.0
# Картинка считается готовой, если её адрес не менялся столько секунд.
IMAGE_RESULT_STABLE_SECS = 3.0
# Строка, по которой приложение узнаёт, что итоговая картинка сохранена.
IMAGE_SAVED_MARKER = "GEMINI_IMAGE_SAVED:"
# Минимальный размер стороны картинки-ответа (отсекаем иконки и аватары).
MIN_RESULT_IMAGE_SIDE = 256

COOKIE_DOMAIN_HINTS = (
    "google.com",
    "googleusercontent.com",
    "gstatic.com",
)

COOKIE_SESSION_NAMES = (
    "SID",
    "__Secure-1PSID",
    "__Secure-3PSID",
)

# Google привязывает сессию к браузеру короткоживущими cookies PSIDTS/PSIDRTS:
# в экспортированном файле у RTS срок жизни всего несколько минут. Если их
# отбросить или дать истечь, Google вместо входа в аккаунт просит пароль.
COOKIE_SESSION_BINDING_NAMES = (
    "__Secure-1PSIDTS",
    "__Secure-3PSIDTS",
    "__Secure-1PSIDRTS",
    "__Secure-3PSIDRTS",
)
COOKIE_BINDING_LIFETIME_SECS = 30 * 24 * 60 * 60


class GeminiError(Exception):
    """Ошибка помощника Gemini для показа в журнале Video Studio."""


class AuthError(GeminiError):
    """Не удалось войти в аккаунт Google/Gemini."""


def _log(message: str) -> None:
    print(message, flush=True)


def _app_dir() -> Path:
    """Папка приложения: путь из VIDEO_STUDIO_APP_DIR или корень проекта."""
    configured = os.environ.get("VIDEO_STUDIO_APP_DIR", "").strip()
    if configured:
        return Path(configured)
    return Path(__file__).resolve().parent.parent


def default_data_dir() -> Path:
    return _app_dir() / "data" / "accounts" / "gemini"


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
    seen: dict[tuple[str, str, str], int] = {}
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

        domain, _flag, cookie_path, secure, expires, name = (part.strip() for part in parts[:6])
        value = "\t".join(parts[6:]).strip()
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
        elif name in COOKIE_SESSION_BINDING_NAMES:
            # Не даём короткоживущим cookies привязки сессии истечь: иначе
            # Chrome не отправит их на gemini.google.com и вход не состоится.
            expires_at = max(expires_at, now + COOKIE_BINDING_LIFETIME_SECS)
        elif expires_at < now:
            continue

        cookie = {
            "name": name,
            "value": value,
            "domain": domain,
            "path": cookie_path or "/",
            "expires": expires_at,
            "secure": secure.upper() == "TRUE",
            "httpOnly": http_only,
        }
        # В экспортированных файлах бывают повторяющиеся строки cookie:
        # Playwright применяет cookies по очереди, поэтому оставляем последнюю.
        key = (domain_lower, cookie["path"], name)
        if key in seen:
            cookies[seen[key]] = cookie
        else:
            seen[key] = len(cookies)
            cookies.append(cookie)
    return cookies


def save_cookies_txt(path: Path | str, cookies: list[dict]) -> bool:
    """Сохраняет свежие cookies Google в формате Netscape для следующих запусков."""
    target = Path(path)
    lines = [
        "# Netscape HTTP Cookie File",
        "# https://curl.haxx.se/rfc/cookie_spec.html",
        "# This is a generated file! Do not edit.",
        "",
    ]
    saved = 0
    for cookie in cookies:
        domain = str(cookie.get("domain") or "").strip()
        name = str(cookie.get("name") or "").strip()
        value = str(cookie.get("value") or "")
        if not domain or not name or not value:
            continue
        if not any(hint in domain.lower() for hint in COOKIE_DOMAIN_HINTS):
            continue
        try:
            expires_at = float(cookie.get("expires") or -1)
        except (TypeError, ValueError):
            expires_at = -1.0
        expires_text = str(int(expires_at)) if expires_at > 0 else "0"
        secure = "TRUE" if cookie.get("secure") else "FALSE"
        include_subdomains = "TRUE" if domain.startswith(".") else "FALSE"
        cookie_path = str(cookie.get("path") or "/")
        prefix = "#HttpOnly_" if cookie.get("httpOnly") else ""
        lines.append(
            f"{prefix}{domain}\t{include_subdomains}\t{cookie_path}\t"
            f"{secure}\t{expires_text}\t{name}\t{value}"
        )
        saved += 1
    if saved == 0:
        return False

    temp = target.with_name(f".{target.name}.tmp")
    try:
        target.parent.mkdir(parents=True, exist_ok=True)
        temp.write_text("\n".join(lines) + "\n", encoding="utf-8")
        os.replace(temp, target)
        return True
    except OSError:
        try:
            temp.unlink()
        except OSError:
            pass
        return False


def cookies_have_session(cookies: list[dict]) -> bool:
    names = {cookie.get("name") for cookie in cookies}
    return any(name in names for name in COOKIE_SESSION_NAMES)


class GeminiAssistant:
    """Открывает Gemini в браузере и отправляет один запрос с превью."""

    PROMPT_SELECTORS = (
        "rich-textarea .ql-editor[contenteditable='true']",
        "rich-textarea [contenteditable='true']",
        "div.ql-editor[contenteditable='true']",
        "[contenteditable='true'][role='textbox']",
        "textarea[placeholder]",
        "div[contenteditable='true']",
    )

    UPLOAD_MENU_ITEM_SELECTORS = (
        "button[data-test-id='local-images-files-uploader-button']",
        "[data-test-id='uploader-images-files-button-advanced'] button",
        "button[aria-label*='Загрузить файлы' i]",
        "button[aria-label*='Upload files' i]",
        "button:has-text('Загрузить файлы')",
        "button:has-text('Upload files')",
    )

    FILE_INPUT_SELECTORS = (
        "uploader input.hidden-file-input[type='file'][accept*='image']",
        "input.hidden-file-input[type='file'][accept*='image']",
        "input[type='file'][accept*='image']",
    )

    ATTACHMENT_SELECTORS = (
        ".text-input-field.with-file-preview",
        ".attachment-preview-wrapper",
        ".attachment-preview-wrapper uploader-file-preview",
        "uploader-file-preview",
        ".attachment-preview-wrapper img",
    )

    IMAGE_TOOL_LABELS = (
        "Создание изображений",
        "Создать изображение",
        "Create images",
        "Create image",
        "Generate images",
        "Image generation",
    )
    IMAGE_TOOL_NAME_PATTERN = (
        r"^\s*(Создание изображений|Создать изображение|Create images?|"
        r"Generate images?|Image generation)\b"
    )
    IMAGE_MODE_CHIP_LABELS = ("Изображения", "Images")

    def __init__(
        self,
        data_dir: Path,
        logs_dir: Path,
        browser: str = "chrome",
        cookies: list[dict] | None = None,
        cookies_path: Path | None = None,
        output_path: Path | None = None,
    ):
        self.output_path = output_path
        # Итоговая картинка скачана: окно после этого закрывается само.
        self.image_saved = False
        self.data_dir = data_dir
        self.profile_dir = data_dir / "chrome-profile"
        self.logs_dir = logs_dir
        self.browser = browser
        self.cookies = cookies or []
        self.cookies_path = cookies_path
        self._logged_in = False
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
            "headless": False,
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
            raise GeminiError(
                "Не удалось запустить браузер. Закройте окна Chrome, которые "
                "открывало приложение, и попробуйте снова."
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
        # Не очищаем профиль: в нём может быть более свежая сессия этого же
        # аккаунта, а импортированные cookies лишь перезапишут одноимённые.
        try:
            self._context.add_cookies(self.cookies)
        except Exception:
            for cookie in self.cookies:
                try:
                    self._context.add_cookies([cookie])
                except Exception:
                    pass
        try:
            names = {
                cookie.get("name")
                for cookie in self._context.cookies(["https://gemini.google.com"])
            }
        except Exception:
            return
        missing = [name for name in COOKIE_SESSION_NAMES if name not in names]
        if missing:
            _log(
                "[!] Cookies входа не применились для gemini.google.com: "
                + ", ".join(missing)
            )

    def _save_refreshed_cookies(self) -> None:
        """Сохраняет обновлённые браузером cookies в файл аккаунта.

        Сохраняем только после подтверждённого входа: иначе cookies
        незалогиненной страницы затёрли бы рабочий файл аккаунта.
        """
        if not self._logged_in or self.cookies_path is None or self._context is None:
            return
        try:
            current = self._context.cookies()
        except Exception:
            return
        if not cookies_have_session(current):
            return
        if save_cookies_txt(self.cookies_path, current):
            _log(f"[i] Cookies Gemini обновлены: {self.cookies_path.name}")

    def close(self) -> None:
        self._save_refreshed_cookies()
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

    def _restart_browser(self) -> None:
        """Перезапускает браузер с тем же профилем (вход в нём сохраняется)."""
        self._logged_in = False
        self.close()
        self._start()

    @staticmethod
    def _is_login_url(url: str) -> bool:
        lower = url.lower()
        return "accounts.google.com" in lower or "/signin" in lower or "servicelogin" in lower

    @classmethod
    def _is_gemini_app_url(cls, url: str) -> bool:
        if cls._is_login_url(url):
            return False
        try:
            host = (urlparse(url).hostname or "").lower()
        except Exception:
            return False
        return host == "gemini.google.com" or host.endswith(".gemini.google.com")

    def _visible_sign_in_control(self, page) -> bool:
        """Видна ли на странице кнопка/ссылка «Войти» (Google Sign in)."""
        pattern = re.compile(LOGIN_TEXT_PATTERN, re.IGNORECASE)
        for role in ("link", "button"):
            try:
                locator = page.get_by_role(role, name=pattern)
                if self._first_visible(locator, 8) is not None:
                    return True
            except Exception:
                continue
        for selector in LOGIN_LINK_SELECTORS:
            try:
                locator = page.locator(selector)
                for index in range(min(locator.count(), 6)):
                    candidate = locator.nth(index)
                    if candidate.is_visible():
                        text = (candidate.inner_text(timeout=1000) or "").strip()
                        if not text or pattern.match(text):
                            return True
            except Exception:
                continue
        return False

    def _click_sign_in_control(self, page) -> bool:
        """Нажимает видимую кнопку «Войти» на странице Gemini."""
        pattern = re.compile(LOGIN_TEXT_PATTERN, re.IGNORECASE)
        for role in ("button", "link"):
            try:
                target = self._first_visible(page.get_by_role(role, name=pattern), 8)
                if target is not None:
                    target.click(timeout=5000)
                    return True
            except Exception:  # noqa: BLE001
                continue
        for selector in LOGIN_LINK_SELECTORS:
            try:
                target = self._first_visible(page.locator(selector), 6)
                if target is not None:
                    target.click(timeout=5000)
                    return True
            except Exception:  # noqa: BLE001
                continue
        return False

    def _choose_google_account(self, page) -> bool:
        """На странице выбора аккаунта Google нажимает первый аккаунт."""
        for selector in ACCOUNT_CHOICE_SELECTORS:
            try:
                target = self._first_visible(page.locator(selector), 6)
                if target is not None:
                    target.click(timeout=5000)
                    return True
            except Exception:  # noqa: BLE001
                continue
        return False

    def _sign_in_with_button(self, page):
        """Нажимает «Войти» и, если открылся выбор аккаунта, выбирает аккаунт.

        Возвращает поле запроса Gemini после входа или None, если войти не вышло.
        """
        if not self._click_sign_in_control(page):
            return None
        _log("[i] Нажата кнопка «Войти» на странице Gemini.")
        chosen = False
        deadline = time.time() + SIGN_IN_CLICK_TIMEOUT_SECS
        while time.time() < deadline:
            try:
                if page.is_closed():
                    return None
                url = page.url or ""
            except Exception:  # noqa: BLE001
                return None
            if self._is_login_url(url):
                if not chosen and self._choose_google_account(page):
                    chosen = True
                    _log("[i] Выбран аккаунт на странице входа Google.")
            elif self._is_gemini_app_url(url):
                prompt = self._find_prompt(page)
                if prompt is not None and not self._is_logged_out(page):
                    return prompt
            try:
                page.wait_for_timeout(500)
            except Exception:  # noqa: BLE001
                return None
        return None

    def _is_logged_out(self, page) -> bool:
        """Страница Gemini открыта без входа в аккаунт?

        На странице без входа тоже есть поле ввода запроса, поэтому проверяем
        явные признаки: приглашение войти и кнопку «Войти». Это не даёт
        принять незалогиненную страницу за готовую к отправке.
        """
        try:
            url = page.url
        except Exception:
            return True
        if not self._is_gemini_app_url(url):
            return True
        try:
            body = page.locator("body").inner_text(timeout=1500).lower()
        except Exception:
            body = ""
        if any(marker in body for marker in LOGGED_OUT_MARKERS):
            return True
        return self._visible_sign_in_control(page)

    def _find_prompt(self, page):
        try:
            url = page.url
        except Exception:
            return None
        # На странице входа Google тоже есть contenteditable/textarea —
        # никогда не принимаем её за поле запроса Gemini.
        if not self._is_gemini_app_url(url):
            return None
        if self._is_logged_out(page):
            return None
        for selector in self.PROMPT_SELECTORS:
            try:
                locator = page.locator(selector)
                for index in range(min(locator.count(), 6)):
                    candidate = locator.nth(index)
                    if candidate.is_visible():
                        return candidate
            except Exception:
                continue
        return None

    def _wait_prompt(self, page, timeout: float) -> object | None:
        deadline = time.time() + timeout
        while time.time() < deadline:
            try:
                if page.is_closed():
                    return None
            except Exception:
                return None
            prompt = self._find_prompt(page)
            if prompt is not None:
                return prompt
            try:
                page.wait_for_timeout(500)
            except Exception:
                return None
        return self._find_prompt(page)

    def _save_debug(self, page, reason: str) -> None:
        if page is None:
            return
        try:
            if page.is_closed():
                return
            self.logs_dir.mkdir(parents=True, exist_ok=True)
            stamp = time.strftime("%Y%m%d-%H%M%S")
            base = self.logs_dir / f"gemini-{stamp}-{reason}"
            try:
                page.screenshot(path=str(base.with_suffix(".png")), full_page=True)
            except Exception:
                pass
            try:
                base.with_suffix(".html").write_text(page.content(), encoding="utf-8")
            except Exception:
                pass
            base.with_suffix(".txt").write_text(
                f"URL: {page.url}\nReason: {reason}\n", encoding="utf-8"
            )
        except Exception:
            pass

    def _start_page(self):
        if self._context is None:
            self._start()
        page = self._page
        if page is None:
            raise GeminiError("Не удалось открыть страницу браузера.")
        return page

    def _wait_prompt_or_login(self, page, timeout: float):
        """Ждёт поле запроса Gemini; возвращает (поле, страница закрыта)."""
        deadline = time.time() + timeout
        while time.time() < deadline:
            try:
                if page.is_closed():
                    return None, True
            except Exception:
                return None, True
            prompt = self._find_prompt(page)
            if prompt is not None:
                return prompt, False
            try:
                url = page.url
            except Exception:
                url = ""
            if self._is_login_url(url):
                return None, False
            # Не ждём полный таймаут на заведомо незалогиненной странице
            # Gemini: сразу уходим на повтор/ручной вход.
            if self._is_logged_out(page):
                return None, False
            try:
                page.wait_for_timeout(400)
            except Exception:
                return None, True
        return self._find_prompt(page), False

    def _open_google_login(self, page) -> None:
        try:
            current = page.url or ""
        except Exception:
            current = ""
        if self._is_login_url(current):
            return
        try:
            page.goto(GOOGLE_LOGIN_URL, wait_until="domcontentloaded", timeout=90_000)
        except Exception as error:
            _log(f"[!] Не удалось открыть страницу входа Google: {error}")

    def _wait_manual_login(self, page):
        self._open_google_login(page)
        _log(
            "[!] Автоматический вход по cookies не выполнен: Google не принял "
            "сохранённую сессию. Войдите в аккаунт Google в открытом окне — "
            "после входа запрос отправится автоматически, а свежие cookies "
            "сохранятся в файл аккаунта."
        )

        deadline = time.time() + 600.0
        while time.time() < deadline:
            try:
                if page.is_closed():
                    raise AuthError("Окно браузера было закрыто до входа в Gemini.")
            except AuthError:
                raise
            except Exception:
                raise AuthError("Окно браузера было закрыто до входа в Gemini.")
            prompt = self._find_prompt(page)
            if prompt is not None:
                self._logged_in = True
                self._save_refreshed_cookies()
                _log("[OK] Вход в Gemini выполнен, cookies аккаунта сохранены.")
                return page
            try:
                page.wait_for_timeout(1000)
            except Exception as error:
                raise AuthError("Окно браузера было закрыто до входа в Gemini.") from error

        raise AuthError(
            "Вход в Gemini не был завершён за 10 минут. Войдите в аккаунт Google "
            "в окне Gemini и повторите догенерацию превью."
        )

    def _reload_after_first_load(self, page) -> None:
        try:
            page.wait_for_timeout(int(FIRST_LOAD_RELOAD_DELAY_SECS * 1000))
            page.reload(wait_until="domcontentloaded", timeout=90_000)
            _log("[i] Страница Gemini перезагружена после первого открытия.")
        except Exception as error:  # noqa: BLE001
            _log(f"[!] Не удалось перезагрузить страницу Gemini: {error}")

    def _open_gemini(self):
        attempts = 3 if self.cookies else 1
        page = None
        for attempt in range(1, attempts + 1):
            if attempt > 1:
                self._restart_browser()
            page = self._start_page()
            self._apply_cookies()
            try:
                page.goto(GEMINI_URL, wait_until="domcontentloaded", timeout=90_000)
            except Exception as error:
                if attempt < attempts:
                    _log(
                        f"[i] Не удалось открыть Gemini (попытка {attempt}/{attempts}): "
                        f"{error}. Повторяю…"
                    )
                    continue
                raise GeminiError(f"Не удалось открыть Gemini: {error}") from error

            # Кнопка входа при первом открытии часто не грузится: через пару
            # секунд перезагружаем страницу и только потом работаем с ней.
            self._reload_after_first_load(page)

            # При удачном входе поле запроса появляется почти сразу. Если
            # Google перебросил на страницу входа или оставил незалогиненную
            # страницу Gemini, пробуем ещё раз с чистым профилем: свежая
            # сессия с теми же cookies часто принимается.
            prompt, closed = self._wait_prompt_or_login(
                page, timeout=12.0 if attempt < attempts else 20.0
            )
            # Страница Gemini открылась без входа (видна кнопка «Войти») —
            # нажимаем её: с cookies Google сразу пускает в аккаунт.
            if prompt is None and not closed:
                prompt = self._sign_in_with_button(page)
                if prompt is not None:
                    _log("[OK] Вход в Gemini выполнен кнопкой «Войти».")
            # Не вошли — сначала только обновляем страницу сайта (браузер не
            # трогаем), и лишь потом перезапускаем браузер.
            for reload_number in range(1, PAGE_RELOAD_RETRIES + 1):
                if prompt is not None or closed:
                    break
                try:
                    on_login_page = self._is_login_url(page.url or "")
                except Exception:  # noqa: BLE001
                    break
                if on_login_page:
                    break
                _log(
                    "[i] Gemini не показал вход — обновляю страницу "
                    f"({reload_number}/{PAGE_RELOAD_RETRIES})…"
                )
                self._reload_after_first_load(page)
                prompt, closed = self._wait_prompt_or_login(page, timeout=12.0)
            if prompt is not None:
                self._logged_in = True
                self._save_refreshed_cookies()
                if attempt > 1:
                    _log(f"[OK] Вход в Gemini выполнен с попытки {attempt}.")
                else:
                    _log("[OK] Вход в Gemini выполнен по cookies аккаунта.")
                return page
            if closed:
                raise AuthError("Окно браузера было закрыто до входа в Gemini.")
            if attempt < attempts:
                _log(
                    f"[i] Cookie-вход в Gemini не сработал (попытка {attempt}/{attempts}) — "
                    "перезапускаю браузер с тем же профилем…"
                )
                continue

        return self._wait_manual_login(page)

    @staticmethod
    def _first_visible(locator, limit: int = 12):
        try:
            count = min(locator.count(), limit)
        except Exception:
            return None
        for index in range(count):
            candidate = locator.nth(index)
            try:
                if candidate.is_visible():
                    return candidate
            except Exception:
                continue
        return None

    def _find_file_input(self, page):
        for selector in self.FILE_INPUT_SELECTORS:
            try:
                locator = page.locator(selector)
                if locator.count():
                    return locator.first
            except Exception:
                continue
        return None

    def _wait_file_input(self, page, timeout: float = 4.0):
        deadline = time.time() + timeout
        while time.time() < deadline:
            file_input = self._find_file_input(page)
            if file_input is not None:
                return file_input
            try:
                page.wait_for_timeout(250)
            except Exception:
                return None
        return self._find_file_input(page)

    def _find_upload_menu_button(self, page):
        for selector in (
            "button:has(mat-icon[fonticon='plus'])",
            "button[aria-label*='Загрузка и инструменты' i]",
            "button[aria-label*='Upload and tools' i]",
            "button[aria-label*='Upload files' i]",
            "button[aria-label*='Add files' i]",
            "button[aria-label*='Добавить файлы' i]",
        ):
            try:
                button = self._first_visible(page.locator(selector), 6)
                if button is not None:
                    return button
            except Exception:
                continue
        return None

    def _wait_upload_menu_button(self, page, timeout: float = 5.0):
        deadline = time.time() + timeout
        while time.time() < deadline:
            button = self._find_upload_menu_button(page)
            if button is not None:
                return button
            try:
                page.wait_for_timeout(250)
            except Exception:
                return None
        return self._find_upload_menu_button(page)

    def _find_upload_menu_item(self, page):
        for selector in self.UPLOAD_MENU_ITEM_SELECTORS:
            try:
                item = self._first_visible(page.locator(selector), 6)
                if item is not None:
                    return item
            except Exception:
                continue
        return None

    def _attachment_visible(self, page) -> bool:
        try:
            locator = page.locator(", ".join(self.ATTACHMENT_SELECTORS))
            count = min(locator.count(), 8)
        except Exception:
            return False
        for index in range(count):
            try:
                if locator.nth(index).is_visible():
                    return True
            except Exception:
                continue
        return False

    def _wait_for_attachment(self, page, timeout: float = 20.0) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            if self._attachment_visible(page):
                return True
            try:
                page.wait_for_timeout(300)
            except Exception:
                return False
        return self._attachment_visible(page)

    def _attach_via_menu(self, page, preview_path: Path) -> bool:
        """Открывает меню «+» и выбирает превью через «Загрузить файлы»."""
        button = self._wait_upload_menu_button(page, timeout=5.0)
        if button is None:
            return False
        try:
            button.click()
        except Exception:
            return False

        deadline = time.time() + 5.0
        item = None
        while time.time() < deadline:
            item = self._find_upload_menu_item(page)
            if item is not None:
                break
            try:
                page.wait_for_timeout(250)
            except Exception:
                return False

        if item is not None:
            try:
                with page.expect_file_chooser(timeout=8000) as chooser_info:
                    item.click()
                chooser_info.value.set_files(str(preview_path))
                return True
            except Exception:
                pass

        # Если системный диалог не перехватился, прикрепляем файл напрямую в
        # input загрузчика, пока меню открыто.
        file_input = self._find_file_input(page)
        if file_input is not None:
            try:
                file_input.set_input_files(str(preview_path), timeout=5000)
                return True
            except Exception:
                return False
        return False

    def _attach_preview(self, page, preview_path: Path) -> None:
        attached = False
        if self._attach_via_menu(page, preview_path):
            attached = self._wait_for_attachment(page, timeout=20.0)
        if not attached:
            file_input = self._wait_file_input(page, timeout=4.0)
            if file_input is not None:
                try:
                    file_input.set_input_files(str(preview_path), timeout=5000)
                    attached = self._wait_for_attachment(page, timeout=20.0)
                except Exception:
                    attached = False

        if not attached:
            raise GeminiError("Не удалось прикрепить превью к запросу Gemini.")

    def _find_image_tool_item(self, page):
        pattern = re.compile(self.IMAGE_TOOL_NAME_PATTERN, re.IGNORECASE)
        for role in ("menuitemcheckbox", "menuitemradio", "menuitem", "option"):
            try:
                locator = page.get_by_role(role, name=pattern)
                item = self._first_visible(locator, 6)
                if item is not None:
                    return item
            except Exception:
                continue
        for label in self.IMAGE_TOOL_LABELS:
            try:
                locator = page.get_by_text(label, exact=True)
                item = self._first_visible(locator, 6)
                if item is not None:
                    return item
            except Exception:
                continue
        return None

    def _wait_image_tool_item(self, page, timeout: float = 5.0):
        deadline = time.time() + timeout
        while time.time() < deadline:
            item = self._find_image_tool_item(page)
            if item is not None:
                return item
            try:
                page.wait_for_timeout(200)
            except Exception:
                return None
        return self._find_image_tool_item(page)

    @staticmethod
    def _image_tool_checked(item) -> bool | None:
        """Возвращает состояние галочки «Создание изображений» (True/False/None)."""
        try:
            checked = item.get_attribute("aria-checked")
            if checked is not None:
                return checked.strip().lower() == "true"
        except Exception:
            pass
        try:
            boxes = item.locator("input[type='checkbox'], [role='checkbox']")
            for index in range(min(boxes.count(), 3)):
                box = boxes.nth(index)
                checked = box.get_attribute("aria-checked")
                if checked is not None:
                    return checked.strip().lower() == "true"
                try:
                    return bool(box.is_checked())
                except Exception:
                    continue
        except Exception:
            pass
        try:
            # Если найден текстовый узел пункта меню, состояние галочки лежит
            # на его предке (role=menuitemcheckbox / aria-checked).
            state = item.evaluate(
                "el => {"
                " const holder = el.closest('[role=\"menuitemcheckbox\"], [role=\"menuitemradio\"],"
                " [role=\"menuitem\"], [role=\"option\"], [aria-checked]');"
                " if (!holder) return null;"
                " const v = holder.getAttribute('aria-checked');"
                " if (v !== null) return v;"
                " const box = holder.querySelector('input[type=checkbox], [role=checkbox]');"
                " if (box) {"
                "  const b = box.getAttribute('aria-checked');"
                "  if (b !== null) return b;"
                "  if ('checked' in box) return String(!!box.checked);"
                " }"
                " return null;"
                "}"
            )
            if state in ("true", "false"):
                return state == "true"
        except Exception:
            pass
        try:
            markup = item.evaluate("el => el.outerHTML.slice(0, 3000)") or ""
        except Exception:
            markup = ""
        match = re.search(r'aria-checked="(true|false)"', markup, re.IGNORECASE)
        if match:
            return match.group(1).lower() == "true"
        if re.search(
            r"(mdc-checkbox--selected|mat-mdc-checkbox-checked|checkbox-checked)",
            markup,
        ):
            return True
        return None

    def _image_mode_active(self, page) -> bool:
        """Включён ли инструмент изображений (чип «Изображения» у поля ввода)."""
        for label in self.IMAGE_MODE_CHIP_LABELS:
            try:
                locator = page.get_by_text(label, exact=True)
                count = min(locator.count(), 8)
            except Exception:
                continue
            for index in range(count):
                candidate = locator.nth(index)
                try:
                    if not candidate.is_visible():
                        continue
                    # Чип активного инструмента находится у поля ввода, а не
                    # внутри раскрытого меню «+».
                    inside_menu = candidate.evaluate(
                        "el => !!el.closest('[role=\"menu\"], [role=\"listbox\"]')"
                    )
                    if not inside_menu:
                        return True
                except Exception:
                    continue
        return False

    def _open_tools_menu(self, page) -> bool:
        if self._find_image_tool_item(page) is not None:
            return True
        button = self._wait_upload_menu_button(page, timeout=4.0)
        if button is None:
            return False
        try:
            button.click()
        except Exception:
            return False
        return self._wait_image_tool_item(page, timeout=4.0) is not None

    def _close_tools_menu(self, page) -> None:
        if self._find_image_tool_item(page) is None:
            return
        button = self._find_upload_menu_button(page)
        if button is not None:
            try:
                button.click()
                page.wait_for_timeout(250)
            except Exception:
                pass
            if self._find_image_tool_item(page) is None:
                return
        try:
            page.keyboard.press("Escape")
            page.wait_for_timeout(250)
        except Exception:
            pass

    def _ensure_image_tool(self, page) -> None:
        """Включает в меню «+» пункт «Создание изображений» перед отправкой.

        Без выбранного инструмента Gemini отвечает как текстовый чат (отказом
        «я всё ещё учусь генерировать изображения…») вместо генерации картинки.
        """
        if self._image_mode_active(page):
            _log("[i] Инструмент «Создание изображений» уже включён.")
            return

        for attempt in range(1, 3):
            if not self._open_tools_menu(page):
                if attempt == 1:
                    try:
                        page.wait_for_timeout(700)
                    except Exception:
                        pass
                    continue
                _log("[!] Не найдено меню инструментов Gemini — пробую отправить запрос как есть.")
                return
            item = self._wait_image_tool_item(page, timeout=3.0)
            if item is None:
                self._close_tools_menu(page)
                _log("[!] В меню Gemini не найден пункт «Создание изображений».")
                return

            checked = self._image_tool_checked(item)
            if checked is True:
                self._close_tools_menu(page)
                _log("[i] Инструмент «Создание изображений» уже отмечен.")
                return

            try:
                item.click()
            except Exception:
                try:
                    item.evaluate("el => el.click()")
                except Exception:
                    pass
            try:
                page.wait_for_timeout(800)
            except Exception:
                pass

            if self._image_mode_active(page):
                _log("[OK] Выбран инструмент Gemini «Создание изображений».")
                return

            # Если после клика меню осталось открытым, проверяем галочку.
            checked_item = self._find_image_tool_item(page)
            if checked_item is not None:
                checked = self._image_tool_checked(checked_item)
                if checked is True:
                    self._close_tools_menu(page)
                    _log("[OK] Выбран инструмент Gemini «Создание изображений».")
                    return
                # Меню ещё открыто, но пункт не отметился — закрываем и пробуем снова.
                self._close_tools_menu(page)
            elif self._open_tools_menu(page):
                # Меню закрылось после клика: открываем и проверяем галочку.
                checked_item = self._wait_image_tool_item(page, timeout=2.0)
                checked = (
                    self._image_tool_checked(checked_item)
                    if checked_item is not None
                    else None
                )
                self._close_tools_menu(page)
                if checked is True:
                    _log("[OK] Выбран инструмент Gemini «Создание изображений».")
                    return
            if attempt == 1:
                _log("[i] Пункт «Создание изображений» не отметился с первого раза — повторяю…")

        _log("[!] Не удалось подтвердить выбор «Создание изображений» в Gemini.")

    def _fill_prompt(self, page, prompt_input, prompt: str) -> None:
        try:
            prompt_input.click()
        except Exception as error:
            raise GeminiError(f"Не удалось выбрать поле запроса Gemini: {error}") from error
        filled = False
        try:
            prompt_input.fill(prompt)
            filled = True
        except Exception:
            filled = False
        if not filled:
            try:
                page.keyboard.insert_text(prompt)
            except Exception as error:
                raise GeminiError(f"Не удалось ввести запрос в Gemini: {error}") from error
        try:
            page.wait_for_timeout(600)
        except Exception:
            pass

    @staticmethod
    def _remaining_prompt_text(prompt_input) -> str:
        """Текст, оставшийся в поле запроса; пустая строка — запрос отправлен."""
        try:
            return prompt_input.inner_text().strip()
        except Exception:
            return ""

    def _send_prompt(self, page, prompt_input) -> None:
        try:
            prompt_input.press("Enter")
        except Exception:
            try:
                page.keyboard.press("Enter")
            except Exception as error:
                raise GeminiError(f"Не удалось отправить запрос в Gemini: {error}") from error
        try:
            page.wait_for_timeout(1500)
        except Exception:
            pass

        # Если Enter не отправил запрос (текст остался в поле), ищем кнопку отправки.
        if not self._remaining_prompt_text(prompt_input):
            return

        selectors = (
            "button[aria-label*='Отправить']",
            "button[aria-label*='Send']",
            "button[aria-label*='Send message']",
        )
        clicked = False
        for selector in selectors:
            try:
                locator = page.locator(selector)
                for index in range(min(locator.count(), 4)):
                    button = locator.nth(index)
                    if button.is_visible() and button.is_enabled():
                        button.click()
                        clicked = True
                        break
            except Exception:
                continue
            if clicked:
                break

        if not clicked:
            raise GeminiError(
                "Запрос остался в поле ввода Gemini: не найдена кнопка отправки."
            )
        try:
            page.wait_for_timeout(1500)
        except Exception:
            pass
        if self._remaining_prompt_text(prompt_input):
            raise GeminiError("Не удалось отправить запрос в Gemini: текст остался в поле ввода.")

    def send(self, preview_path: Path, prompt: str) -> None:
        page = self._open_gemini()
        try:
            self._attach_preview(page, preview_path)
            try:
                page.wait_for_timeout(800)
            except Exception:
                pass
            self._ensure_image_tool(page)
            prompt_input = self._find_prompt(page)
            if prompt_input is None:
                prompt_input = self._wait_prompt(page, timeout=10.0)
            if prompt_input is None:
                raise GeminiError("Не найдено поле ввода запроса Gemini.")
            self._fill_prompt(page, prompt_input, prompt)
            self._send_prompt(page, prompt_input)
            self._save_refreshed_cookies()
            _log("[OK] Запрос с превью отправлен в Gemini.")
            try:
                self.image_saved = self.download_result(page)
                if self.image_saved:
                    try:
                        self.delete_conversation(page)
                    except Exception as error:  # noqa: BLE001
                        _log(f"[!] Ошибка при удалении диалога Gemini: {error}")
            except Exception as error:  # noqa: BLE001
                _log(f"[!] Ошибка при скачивании картинки Gemini: {error}")
        except GeminiError:
            self._save_debug(page, "error")
            raise
        except Exception as error:
            self._save_debug(page, "error")
            raise GeminiError(f"Ошибка при работе с Gemini: {error}") from error

    # Картинки ответа Gemini: всё, что лежит вне сообщения пользователя и
    # вложений. Возвращает адрес и размеры самой большой подходящей картинки.
    _FIND_RESULT_IMAGE_JS = """
    (minSide) => {
      const skip = 'user-query, .user-query, uploader-file-preview, .attachment-preview-wrapper, '
        + '.text-input-field, input-area-v2, .input-area-container';
      let best = null;
      for (const img of document.querySelectorAll('img')) {
        if (img.closest(skip)) continue;
        const w = img.naturalWidth, h = img.naturalHeight;
        if (!img.complete || w < minSide || h < minSide) continue;
        const src = img.currentSrc || img.src || '';
        if (!src) continue;
        const box = img.getBoundingClientRect();
        if (!best || w * h >= best.w * best.h) {
          best = {src, w, h, x: box.x, y: box.y, width: box.width, height: box.height};
        }
      }
      return best;
    }
    """

    # Кнопка «⋯» в углу картинки (появляется при наведении) и пункт «Скачать»
    # в её меню.
    IMAGE_MENU_BUTTON_SELECTORS = (
        "button:has(mat-icon[fonticon='more_horiz'])",
        "button:has(mat-icon[fonticon='more_vert'])",
        "button:has(mat-icon[data-mat-icon-name='more_horiz'])",
        "button:has(mat-icon[data-mat-icon-name='more_vert'])",
    )
    DOWNLOAD_MENU_ITEM_SELECTORS = (
        "[role='menuitem']:has-text('Скачать')",
        "button:has-text('Скачать')",
        "[role='menuitem']:has-text('Download')",
        "button:has-text('Download')",
        "[data-test-id*='download' i]",
    )

    DOWNLOAD_BUTTON_SELECTORS = (
        "button[data-test-id*='download' i]",
        "[data-test-id*='download' i] button",
        "button[aria-label*='Скачать' i]",
        "button[aria-label*='Download' i]",
    )

    def _find_result_image(self, page):
        try:
            return page.evaluate(self._FIND_RESULT_IMAGE_JS, MIN_RESULT_IMAGE_SIDE)
        except Exception:  # noqa: BLE001
            return None

    def _wait_result_image(self, page, timeout: float):
        """Ждёт готовую картинку в ответе: адрес не меняется IMAGE_RESULT_STABLE_SECS."""
        deadline = time.time() + timeout
        last_src = None
        stable_since = 0.0
        while time.time() < deadline:
            try:
                if page.is_closed():
                    return None
            except Exception:  # noqa: BLE001
                return None
            found = self._find_result_image(page)
            src = found["src"] if found else None
            if src is None:
                last_src = None
            elif src != last_src:
                last_src = src
                stable_since = time.time()
            elif time.time() - stable_since >= IMAGE_RESULT_STABLE_SECS:
                return found
            try:
                page.wait_for_timeout(1000)
            except Exception:  # noqa: BLE001
                return None
        return None

    def _download_via_image_menu(self, page, target: Path, rect: dict) -> bool:
        """Наводит мышь на картинку, открывает «⋯» → «Скачать» и сохраняет файл."""
        try:
            center_x = rect["x"] + rect["width"] / 2
            center_y = rect["y"] + rect["height"] / 2
            page.mouse.move(center_x, center_y)
            page.wait_for_timeout(500)
        except Exception:  # noqa: BLE001
            return False
        left, top = rect["x"] - 4, rect["y"] - 4
        right, bottom = left + rect["width"] + 8, top + rect["height"] + 8
        candidates = []
        for selector in self.IMAGE_MENU_BUTTON_SELECTORS:
            try:
                locator = page.locator(selector)
                for index in range(min(locator.count(), 12)):
                    button = locator.nth(index)
                    if not button.is_visible():
                        continue
                    box = button.bounding_box()
                    if not box:
                        continue
                    # Кнопка должна лежать внутри картинки.
                    if left <= box["x"] and box["x"] + box["width"] <= right and (
                        top <= box["y"] and box["y"] + box["height"] <= bottom
                    ):
                        candidates.append((box["x"], button))
            except Exception:  # noqa: BLE001
                continue
        # Самая правая кнопка в картинке — «⋯» (слева от неё «Изменить»).
        for _x, button in sorted(candidates, key=lambda item: -item[0]):
            try:
                button.click(timeout=3000)
                page.wait_for_timeout(500)
            except Exception:  # noqa: BLE001
                continue
            for selector in self.DOWNLOAD_MENU_ITEM_SELECTORS:
                try:
                    item = self._first_visible(page.locator(selector), 6)
                    if item is None:
                        continue
                    with page.expect_download(timeout=30_000) as info:
                        item.click(timeout=3000)
                    info.value.save_as(str(target))
                    if target.is_file() and target.stat().st_size > 0:
                        return True
                except Exception:  # noqa: BLE001
                    continue
            try:
                page.keyboard.press("Escape")
            except Exception:  # noqa: BLE001
                pass
        return False

    def _download_via_button(self, page, target: Path, rect: dict | None = None) -> bool:
        """Скачивает картинку ответа кнопкой «Скачать» и сохраняет файл."""
        if rect and self._download_via_image_menu(page, target, rect):
            return True
        try:
            page.mouse.move(700, 450)
        except Exception:  # noqa: BLE001
            pass
        for selector in self.DOWNLOAD_BUTTON_SELECTORS:
            try:
                locator = page.locator(selector)
                count = min(locator.count(), 6)
            except Exception:  # noqa: BLE001
                continue
            # Берём последние кнопки: они относятся к последнему ответу.
            for index in range(count - 1, -1, -1):
                button = locator.nth(index)
                try:
                    button.scroll_into_view_if_needed(timeout=2000)
                    button.hover(timeout=2000)
                    with page.expect_download(timeout=30_000) as info:
                        button.click(timeout=3000, force=True)
                    info.value.save_as(str(target))
                    if target.is_file() and target.stat().st_size > 0:
                        return True
                except Exception:  # noqa: BLE001
                    continue
        return False

    def _download_via_fetch(self, page, src: str, target: Path) -> bool:
        """Запасной способ: скачивает картинку из страницы тем же сеансом."""
        import base64

        try:
            encoded = page.evaluate(
                """async (src) => {
                  const response = await fetch(src);
                  if (!response.ok) return null;
                  const blob = await response.blob();
                  return await new Promise((resolve) => {
                    const reader = new FileReader();
                    reader.onloadend = () => resolve(String(reader.result).split(',')[1] || null);
                    reader.readAsDataURL(blob);
                  });
                }""",
                src,
            )
        except Exception:  # noqa: BLE001
            return False
        if not encoded:
            return False
        try:
            target.write_bytes(base64.b64decode(encoded))
        except Exception:  # noqa: BLE001
            return False
        return target.is_file() and target.stat().st_size > 0

    def _download_via_screenshot(self, page, target: Path) -> bool:
        """Последний запасной способ: скриншот самой картинки."""
        try:
            handle = page.evaluate_handle(
                """(minSide) => {
                  const skip = 'user-query, .user-query, uploader-file-preview, '
                    + '.attachment-preview-wrapper, .text-input-field';
                  let best = null, area = 0;
                  for (const img of document.querySelectorAll('img')) {
                    if (img.closest(skip)) continue;
                    if (img.naturalWidth < minSide || img.naturalHeight < minSide) continue;
                    const a = img.naturalWidth * img.naturalHeight;
                    if (a >= area) { best = img; area = a; }
                  }
                  return best;
                }""",
                MIN_RESULT_IMAGE_SIDE,
            )
            element = handle.as_element()
            if element is None:
                return False
            element.screenshot(path=str(target))
        except Exception:  # noqa: BLE001
            return False
        return target.is_file() and target.stat().st_size > 0

    def download_result(self, page) -> bool:
        """Ждёт итоговую картинку Gemini и сохраняет её в self.output_path."""
        if self.output_path is None:
            return False
        target = self.output_path
        target.parent.mkdir(parents=True, exist_ok=True)
        _log("[i] Жду итоговую картинку от Gemini…")
        found = self._wait_result_image(page, IMAGE_RESULT_TIMEOUT_SECS)
        if found is None:
            _log("[!] Gemini не вернул картинку за отведённое время — превью не заменено.")
            return False
        # Положение картинки могло измениться (прокрутка): берём свежее.
        found = self._find_result_image(page) or found
        rect = None
        if all(key in found for key in ("x", "y", "width", "height")):
            rect = {key: found[key] for key in ("x", "y", "width", "height")}
        saved = self._download_via_button(page, target, rect)
        if not saved:
            _log("[i] Кнопка скачивания не сработала — скачиваю картинку напрямую.")
            saved = self._download_via_fetch(page, found["src"], target)
        if not saved:
            _log("[i] Прямое скачивание не удалось — делаю снимок картинки.")
            saved = self._download_via_screenshot(page, target)
        if not saved:
            _log("[!] Не удалось сохранить картинку Gemini — превью не заменено.")
            try:
                target.unlink()
            except OSError:
                pass
            return False
        print(f"{IMAGE_SAVED_MARKER}{target}", flush=True)
        _log("[OK] Итоговая картинка Gemini скачана и стала превью.")
        return True

    CONVERSATION_MENU_SELECTORS = (
        # Кнопка «⋮» у диалога: появляется при наведении мыши, внутри неё
        # значок more_vert.
        "button:has(mat-icon[fonticon='more_vert'])",
        "button:has(mat-icon[data-mat-icon-name='more_vert'])",
        "button[data-test-id='actions-menu-button']",
        "button[aria-label*='меню' i]",
        "button[aria-label*='menu' i]",
        "button[aria-label*='ещё' i]",
        "button[aria-label*='more' i]",
    )
    DELETE_MENU_ITEM_SELECTORS = (
        "[data-test-id='delete-button']",
        "button[role='menuitem']:has-text('Удалить')",
        "[role='menuitem']:has-text('Удалить')",
        "button:has-text('Удалить')",
        "[role='menuitem']:has-text('Delete')",
        "button:has-text('Delete')",
    )
    DELETE_CONFIRM_SELECTORS = (
        "mat-dialog-container [data-test-id='confirm-button']",
        "mat-dialog-container button:has-text('Удалить')",
        "[role='dialog'] button:has-text('Удалить')",
        "mat-dialog-container button:has-text('Delete')",
        "[role='dialog'] button:has-text('Delete')",
    )

    def _click_first(self, page, selectors, scope=None) -> bool:
        root = scope if scope is not None else page
        for selector in selectors:
            try:
                target = self._first_visible(root.locator(selector), 6)
                if target is not None:
                    target.click(timeout=4000, force=True)
                    return True
            except Exception:  # noqa: BLE001
                continue
        return False

    def delete_conversation(self, page) -> bool:
        """Удаляет текущий диалог в Gemini, чтобы не копились чаты приложения.

        Удаляется только диалог, адрес которого содержит идентификатор чата
        (/app/<id>) и который есть в списке слева; иначе ничего не трогаем.
        """
        try:
            match = re.search(r"/app/([A-Za-z0-9_-]{6,})", page.url or "")
        except Exception:  # noqa: BLE001
            return False
        if not match:
            _log("[i] Диалог Gemini не удалён: не найден идентификатор чата в адресе.")
            return False
        chat_id = match.group(1)
        try:
            entry = page.locator(f"a[href*='{chat_id}']").first
            entry.wait_for(state="attached", timeout=8000)
            entry.hover(timeout=3000, force=True)
        except Exception:  # noqa: BLE001
            _log("[i] Диалог Gemini не удалён: его нет в списке слева.")
            return False
        # Кнопка «⋮» лежит в той же строке списка, что и ссылка на диалог:
        # поднимаемся по предкам (строка списка может быть на 1–5 уровней выше),
        # наводим мышь на строку, чтобы кнопка появилась, и нажимаем её.
        menu_opened = False
        for level in range(1, 6):
            try:
                container = entry.locator(f"xpath=ancestor::*[{level}]")
                container.hover(timeout=2000, force=True)
                page.wait_for_timeout(250)
            except Exception:  # noqa: BLE001
                continue
            if self._click_first(page, self.CONVERSATION_MENU_SELECTORS, container):
                menu_opened = True
                break
        if not menu_opened:
            _log("[i] Диалог Gemini не удалён: не найдено меню диалога.")
            return False
        try:
            page.wait_for_timeout(500)
        except Exception:  # noqa: BLE001
            pass
        if not self._click_first(page, self.DELETE_MENU_ITEM_SELECTORS):
            _log("[i] Диалог Gemini не удалён: в меню нет пункта «Удалить».")
            return False
        try:
            page.wait_for_timeout(700)
        except Exception:  # noqa: BLE001
            pass
        self._click_first(page, self.DELETE_CONFIRM_SELECTORS)
        # Ждём, пока диалог пропадёт из списка слева.
        deadline = time.time() + 8.0
        while time.time() < deadline:
            try:
                if page.locator(f"a[href*='{chat_id}']").count() == 0:
                    _log("[OK] Диалог Gemini удалён.")
                    return True
                page.wait_for_timeout(400)
            except Exception:  # noqa: BLE001
                return False
        _log("[!] Не удалось подтвердить удаление диалога Gemini.")
        return False

    def keep_open(self) -> None:
        """Держит окно открытым, пока пользователь сам его не закроет."""
        deadline = time.time() + 24 * 60 * 60
        while time.time() < deadline:
            try:
                if self._page is None or self._page.is_closed():
                    return
                if self._context is not None and not self._context.pages:
                    return
                self._page.wait_for_timeout(1000)
            except Exception:
                return


def run_request(payload: dict) -> int:
    raw_preview = str(payload.get("preview_image") or "").strip()
    if not raw_preview:
        print("Не указан путь к превью.", file=sys.stderr, flush=True)
        return 1
    preview_path = Path(raw_preview)
    if not preview_path.is_file() or preview_path.stat().st_size == 0:
        print(f"Файл превью не найден или пуст: {preview_path}", file=sys.stderr, flush=True)
        return 1

    prompt = str(payload.get("prompt") or "").strip()
    if not prompt:
        print("Не указан текст запроса для Gemini.", file=sys.stderr, flush=True)
        return 1

    raw_cookies = str(payload.get("cookies_path") or "").strip()
    if not raw_cookies:
        print("Не указан файл cookies аккаунта Gemini.", file=sys.stderr, flush=True)
        return 1
    cookies = load_cookies_txt(raw_cookies)
    if not cookies:
        print(
            f"Не удалось прочитать Google cookies из файла: {raw_cookies}",
            file=sys.stderr,
            flush=True,
        )
        return 1
    if not cookies_have_session(cookies):
        print(
            "В файле cookies нет сессионных cookies входа Google (SID / __Secure-1PSID).",
            file=sys.stderr,
            flush=True,
        )
        return 1

    raw_output = str(payload.get("output_image") or "").strip()
    output_path = Path(raw_output) if raw_output else None
    data_dir = Path(payload.get("data_dir") or default_data_dir())
    logs_dir = Path(payload.get("logs_dir") or default_logs_dir())
    _log(f"[i] Открываю Gemini под выбранным аккаунтом, cookies: {len(cookies)}")

    assistant = GeminiAssistant(
        data_dir=data_dir,
        logs_dir=logs_dir,
        browser=detect_browser(),
        cookies=cookies,
        cookies_path=Path(raw_cookies),
        output_path=output_path,
    )
    try:
        assistant.send(preview_path.resolve(), prompt)
        if assistant.image_saved:
            _log("[i] Картинка сохранена, диалог обработан — закрываю браузер Gemini.")
        else:
            # Картинку скачать не удалось: окно остаётся открытым, чтобы её
            # можно было сохранить вручную, пока пользователь его не закроет.
            assistant.keep_open()
    except AuthError as error:
        print(str(error), file=sys.stderr, flush=True)
        return 2
    except GeminiError as error:
        print(str(error), file=sys.stderr, flush=True)
        return 1
    except Exception as error:  # noqa: BLE001
        print(f"Ошибка Gemini: {error}", file=sys.stderr, flush=True)
        return 1
    finally:
        assistant.close()
    return 0


def _entrypoint() -> int:
    if os.environ.get("VIDEO_STUDIO_INTERNAL") != "1":
        print(
            "Внутренний модуль Video Studio. Запускайте догенерацию превью из приложения.",
            file=sys.stderr,
            flush=True,
        )
        return 1

    raw = sys.stdin.read()
    if not raw.strip():
        print("Не переданы параметры запроса Gemini от Video Studio.", file=sys.stderr, flush=True)
        return 1

    try:
        payload = json.loads(raw)
    except ValueError as error:
        print(f"Некорректный JSON задачи Gemini: {error}", file=sys.stderr, flush=True)
        return 1

    if not isinstance(payload, dict):
        print("Некорректный формат задачи Gemini.", file=sys.stderr, flush=True)
        return 1

    return run_request(payload)


if __name__ == "__main__":
    raise SystemExit(_entrypoint())
