# -*- coding: utf-8 -*-
"""Публикация видео и Shorts на YouTube через YouTube Studio (Playwright).

Приложение использует установленный Chrome/Edge. Вход выполняется один раз
в отдельном профиле браузера, который хранится вне OneDrive.
"""

from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import time
from pathlib import Path

APP_DATA = Path(os.environ.get("LOCALAPPDATA", str(Path.home()))) / "YouTubeShortsUploader"
PROFILE_DIR = APP_DATA / "chrome-profile"
LOG_DIR = APP_DATA / "logs"
COOKIES_JSON = APP_DATA / "cookies.json"

STUDIO_URL = "https://studio.youtube.com/?hl=en"
UPLOAD_URL = "https://www.youtube.com/upload?hl=en"

VISIBILITY_NAMES = {
    "public": "PUBLIC",
    "unlisted": "UNLISTED",
    "private": "PRIVATE",
}

VISIBILITY_TEXTS = {
    "public": ("Public", "Публичный", "Публичное", "Все"),
    "unlisted": ("Unlisted", "Доступ по ссылке", "По ссылке"),
    "private": ("Private", "Личный", "Личное", "Только я", "Только вы"),
}


class UploadError(Exception):
    """Ошибка публикации; текст можно показать пользователю."""


class AuthError(UploadError):
    """Не выполнен вход в Google/YouTube."""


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


def load_cookies_txt(path: Path | str) -> list[dict]:
    """Читает cookies.txt в формате Netscape и возвращает cookies Playwright.

    Поддерживает префикс #HttpOnly_, сессионные cookies (expiration=0),
    файлы с BOM и строки, разделённые табами или пробелами.
    """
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
            expires_at = -1  # сессионная cookie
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
    """Проверяет, что среди cookies есть ключевые cookies входа Google."""
    names = {cookie.get("name") for cookie in cookies}
    return any(name in names for name in COOKIE_SESSION_NAMES)


def save_cookies(cookies: list[dict]) -> None:
    """Сохраняет импортированные cookies вне OneDrive."""
    APP_DATA.mkdir(parents=True, exist_ok=True)
    tmp = COOKIES_JSON.with_suffix(".json.tmp")
    tmp.write_text(
        json.dumps(cookies, ensure_ascii=False, indent=2),
        encoding="utf-8",
    )
    os.replace(tmp, COOKIES_JSON)


def load_saved_cookies() -> list[dict] | None:
    """Читает сохранённые cookies.json. Возвращает None, если их нет."""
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


def remove_saved_cookies() -> None:
    try:
        COOKIES_JSON.unlink(missing_ok=True)
    except OSError:
        pass


class YouTubeUploader:
    """Загружает одно видео в YouTube Studio."""

    def __init__(
        self,
        browser: str = "chrome",
        headless: bool = False,
        cookies: list[dict] | None = None,
    ):
        self.browser = browser
        self.headless = headless
        self.cookies = cookies if cookies is not None else load_saved_cookies()
        self.last_debug: str | None = None
        self._pw = None
        self._context = None
        self._page = None

    # ------------------------------------------------------------------
    # Браузер и вход
    # ------------------------------------------------------------------

    def _start(self) -> None:
        from playwright.sync_api import sync_playwright

        if self._context is not None:
            return

        APP_DATA.mkdir(parents=True, exist_ok=True)
        PROFILE_DIR.mkdir(parents=True, exist_ok=True)
        self._pw = sync_playwright().start()

        options = {
            "user_data_dir": str(PROFILE_DIR),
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
            raise UploadError(
                "Не удалось запустить браузер. Закройте все окна Chrome, "
                "которые открывало приложение, и попробуйте снова."
            ) from error

        self._context.add_init_script(
            "Object.defineProperty(navigator, 'webdriver', {get: () => undefined});"
        )
        self._apply_cookies()
        pages = self._context.pages
        self._page = pages[0] if pages else self._context.new_page()
        self._page.set_default_timeout(30_000)

    def _apply_cookies(self) -> None:
        """Добавляет импортированные cookies в профиль браузера."""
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

    def __enter__(self) -> "YouTubeUploader":
        return self

    def __exit__(self, exc_type, exc, tb) -> None:
        self.close()

    @staticmethod
    def _logged_in(page) -> bool:
        url = page.url.lower()
        if "accounts.google.com" in url or "/signin" in url:
            return False
        if "studio.youtube.com" in url:
            return True
        try:
            return page.locator("#avatar-btn").count() > 0
        except Exception:
            return False

    def check_login(self) -> bool:
        """Открывает Studio и проверяет, приняты ли текущие cookies."""
        if self._context is None:
            self._start()
        page = self._page
        if page is None:
            return False
        try:
            page.goto(STUDIO_URL, wait_until="domcontentloaded", timeout=90_000)
            page.wait_for_timeout(4000)
        except Exception:
            return False
        return self._logged_in(page)

    def ensure_login(self, force: bool = False) -> None:
        """Проверяет вход и при необходимости открывает обычный Chrome."""
        if force:
            self.close()
            self.cookies = None
            remove_saved_cookies()
        if self._context is None:
            self._start()
        page = self._page
        try:
            page.goto(STUDIO_URL, wait_until="domcontentloaded", timeout=90_000)
            page.wait_for_timeout(3500)
        except Exception as error:
            self.close()
            raise UploadError(f"Не удалось открыть YouTube Studio: {error}") from error

        if not force and self._logged_in(page):
            return

        print()
        print("[i] Войдите в Google/YouTube в открывшемся окне браузера.")
        print("    Видео загрузится автоматически после входа.")
        print("    Окно браузера закрывать не нужно.")
        print()

        deadline = time.time() + 600
        while time.time() < deadline:
            try:
                if self._logged_in(page):
                    print("[OK] Вход в YouTube выполнен.")
                    return
                page.wait_for_timeout(2000)
            except Exception:
                break

        raise AuthError(
            "Вход в YouTube не был завершён за 10 минут."
        )

    def _login_in_real_browser(self) -> None:
        exe = find_browser_exe(self.browser)
        if not exe:
            raise AuthError(
                "Не найден Google Chrome или Microsoft Edge. "
                "Установите Chrome и запустите приложение снова."
            )

        cmd = [
            exe,
            f"--user-data-dir={PROFILE_DIR}",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-background-mode",
            STUDIO_URL,
        ]
        try:
            subprocess.Popen(cmd)
        except Exception as error:
            raise AuthError(f"Не удалось открыть браузер для входа: {error}") from error

        print()
        print("[i] Открылся Chrome с отдельным профилем приложения.")
        print("    Войдите в свой Google-аккаунт и дождитесь YouTube Studio.")
        print("    Затем закройте ВСЕ окна этого Chrome и нажмите Enter здесь.")
        print()

        for attempt in range(1, 6):
            try:
                input("Enter после входа и закрытия браузера: ")
            except (EOFError, KeyboardInterrupt):
                raise AuthError("Вход отменён.") from None

            try:
                self._start()
                page = self._page
                page.goto(STUDIO_URL, wait_until="domcontentloaded", timeout=90_000)
                page.wait_for_timeout(3500)
                if self._logged_in(page):
                    print("[OK] Вход в YouTube выполнен.")
                    remove_saved_cookies()
                    self.cookies = None
                    return
                print("[!] Вход пока не виден. Проверьте аккаунт и попробуйте снова.")
                self.close()
            except Exception as error:
                self.close()
                print("[!] Профиль занят: закройте все окна Chrome приложения.")
                if attempt == 5:
                    raise AuthError(
                        "Не удалось открыть профиль. Закройте все окна Chrome "
                        "и запустите приложение снова."
                    ) from error

            if attempt < 5:
                print("[i] Снова открываю Chrome для входа...")
                try:
                    subprocess.Popen(cmd)
                except Exception:
                    pass

    # ------------------------------------------------------------------
    # Публикация
    # ------------------------------------------------------------------

    def upload(
        self,
        video_path: Path | str,
        title: str,
        description: str = "",
        visibility: str = "private",
    ) -> str:
        """Загружает видео. Возвращает ссылку на ролик (может быть пустой)."""
        if self._context is None:
            self.ensure_login()
        page = self._page
        if page is None:
            raise AuthError("Браузер не запущен.")

        try:
            page.goto(UPLOAD_URL, wait_until="domcontentloaded", timeout=90_000)
            page.wait_for_timeout(3000)
            if not self._logged_in(page):
                self.close()
                self.ensure_login()
                page = self._page
                if page is None:
                    raise AuthError("Не удалось войти в YouTube.")
                page.goto(UPLOAD_URL, wait_until="domcontentloaded", timeout=90_000)
                page.wait_for_timeout(3000)
                if not self._logged_in(page):
                    raise AuthError(
                        "YouTube просит войти. Запустите приложение с ключом --login."
                    )

            self._wait_file_input(page)
            page.locator("input[type=file]").first.set_input_files(str(video_path))
            self._wait_details(page)

            self._fill_details(page, title, description)
            self._answer_questions(page)
            self._go_to_visibility(page)
            self._answer_questions(page)
            self._set_visibility(page, visibility)
            self._answer_questions(page)
            return self._publish(page)
        except UploadError:
            self._save_debug(page, "error")
            raise
        except Exception as error:
            self._save_debug(page, "error")
            raise UploadError(f"Ошибка при работе с YouTube Studio: {error}") from error

    def _wait_file_input(self, page, timeout: int = 90) -> None:
        deadline = time.time() + timeout
        tried_menu = False
        while time.time() < deadline:
            if page.locator("input[type=file]").count():
                return

            if not tried_menu:
                tried_menu = True
                create = page.locator("#create-icon, ytcp-button#create-icon").first
                if create.count():
                    try:
                        self._safe_click(create)
                        page.wait_for_timeout(700)
                        for pattern in (r"^Upload videos$", r"^Загрузить видео$"):
                            item = page.get_by_text(re.compile(pattern, re.I))
                            if item.count():
                                self._safe_click(item.first)
                                page.wait_for_timeout(700)
                                break
                    except Exception:
                        pass

            page.wait_for_timeout(1200)

        raise UploadError(
            "Не нашёл кнопку выбора файла. Возможно, YouTube изменил интерфейс."
        )

    def _wait_details(self, page, timeout: int = 300) -> None:
        deadline = time.time() + timeout
        while time.time() < deadline:
            if page.locator("#title-textarea").count():
                return
            if page.locator("ytcp-uploads-dialog #textbox").count():
                return
            self._raise_upload_error(page)
            page.wait_for_timeout(1000)
        raise UploadError(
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
            raise UploadError("Не нашёл поле названия видео.")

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
            for label in ("Show more", "Ещё", "Показать больше"):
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
                raise UploadError(
                    "Кнопка «Далее» не стала доступной. "
                    "Проверьте, все ли обязательные поля заполнены."
                )
            self._safe_click(next_button)
            page.wait_for_timeout(1800)

        if self._visibility_visible(page):
            return
        raise UploadError(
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
            r"Нет, (это видео|видео) не для детей",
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
        question = page.get_by_text(
            re.compile(
                r"Altered content|altered or synthetic|synthetic content|"
                r"изменённ\w* контент|измененн\w* контент|синтетическ\w* контент",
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
                            text = radio.inner_text() or radio.get_attribute("aria-label") or ""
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
            raise UploadError(f"Неизвестная видимость: {visibility}")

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
            raise UploadError("Не нашёл настройку видимости видео.")
        page.wait_for_timeout(800)

    def _publish(self, page) -> str:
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
            raise UploadError("Не нашёл кнопку «Опубликовать».")
        if not self._wait_enabled(done, 600):
            raise UploadError(
                "Кнопка публикации осталась недоступной. "
                "Проверьте обязательные поля и проверки YouTube."
            )
        self._safe_click(done)

        deadline = time.time() + 600
        while time.time() < deadline:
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

            page.wait_for_timeout(1000)

        raise UploadError("Не дождался подтверждения публикации от YouTube.")

    # ------------------------------------------------------------------
    # Вспомогательные методы
    # ------------------------------------------------------------------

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
                raise UploadError(message)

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
            LOG_DIR.mkdir(parents=True, exist_ok=True)
            stamp = time.strftime("%Y%m%d-%H%M%S")
            base = LOG_DIR / f"{stamp}-{reason}"
            try:
                page.screenshot(path=str(base.with_suffix(".png")), full_page=True)
            except Exception:
                pass
            try:
                base.with_suffix(".html").write_text(page.content(), encoding="utf-8")
            except Exception:
                pass
            self.last_debug = str(base.with_suffix(".png"))
        except Exception:
            pass
