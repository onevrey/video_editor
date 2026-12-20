# -*- coding: utf-8 -*-
"""Внутренний модуль публикации TikTok для Video Studio.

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

UPLOAD_URL = "https://www.tiktok.com/tiktokstudio/upload?lang=en"
POST_BUTTON = "button[data-e2e='post_video_button']"

SUPPORTED_EXTENSIONS = frozenset(
    {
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
    }
)

VISIBILITY_LABELS = {
    "everyone": ("Все", "Everyone", "Public", "Публично"),
    "friends": ("Друзья", "Friends"),
    "only_you": ("Только я", "Only me", "Private", "Только для меня"),
}

SESSION_COOKIE_NAMES = ("sessionid", "sessionid_ss")


class PublishError(Exception):
    """Ошибка публикации для отображения в журнале Video Studio."""


class AuthError(PublishError):
    """TikTok не принял сохранённую сессию."""


def _log(message: str) -> None:
    print(message, flush=True)


def _app_dir() -> Path:
    """Папка приложения: путь из VIDEO_STUDIO_APP_DIR или корень проекта."""
    configured = os.environ.get("VIDEO_STUDIO_APP_DIR", "").strip()
    if configured:
        return Path(configured)
    return Path(__file__).resolve().parent.parent


def default_data_dir() -> Path:
    return _app_dir() / "data" / "accounts" / "tiktok"


def default_logs_dir() -> Path:
    return _app_dir() / "logs"


def find_browser_exe(browser: str = "chrome") -> str | None:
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
    return "chromium"


def load_cookies_txt(path: Path | str) -> list[dict]:
    """Читает файл cookies.txt в формате Netscape и возвращает cookies Playwright."""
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
        if not name or not value or "tiktok.com" not in domain.lower():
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


def cookies_are_valid(cookies: list[dict]) -> bool:
    """Проверяет, что среди cookies есть действующий sessionid."""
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


class TikTokPublisher:
    """Загружает одно видео в TikTok Studio."""

    def __init__(
        self,
        cookies: list[dict],
        logs_dir: Path,
        browser: str = "chrome",
        headless: bool = False,
    ):
        self.cookies = cookies
        self.logs_dir = logs_dir
        self.browser = browser
        self.headless = headless
        self.last_debug: str | None = None
        self._pw = None
        self._browser = None
        self._context = None
        self._page = None
        self._published = False
        self._api_error: str | None = None
        self._posting = False
        self._confirmed = False

    def _start(self) -> None:
        from playwright.sync_api import sync_playwright

        self._pw = sync_playwright().start()

        launch_args: dict = {
            "headless": self.headless,
            "args": ["--disable-blink-features=AutomationControlled"],
        }
        if self.browser == "chrome":
            launch_args["channel"] = "chrome"
        elif self.browser == "edge":
            launch_args["channel"] = "msedge"

        try:
            self._browser = self._pw.chromium.launch(**launch_args)
        except Exception as error:
            self._pw.stop()
            self._pw = None
            raise PublishError(
                f"Не удалось запустить браузер для TikTok: {error}"
            ) from error

        self._context = self._browser.new_context(
            viewport={"width": 1280, "height": 950},
            locale="ru-RU",
        )
        self._context.add_init_script(
            "Object.defineProperty(navigator, 'webdriver', {get: () => undefined});"
        )

        try:
            self._context.add_cookies(self.cookies)
        except Exception:
            for cookie in self.cookies:
                try:
                    self._context.add_cookies([cookie])
                except Exception:
                    pass

        self._page = self._context.new_page()
        self._page.set_default_timeout(30_000)

    def close(self) -> None:
        for obj in (self._browser, self._pw):
            try:
                if obj is not None:
                    obj.close() if obj is self._browser else obj.stop()
            except Exception:
                pass
        self._browser = None
        self._pw = None
        self._page = None
        self._context = None

    def publish(
        self,
        video_path: Path,
        description: str = "",
        visibility: str = "everyone",
        add_music: bool = False,
        preview_path: Path | None = None,
    ) -> bool:
        if self._page is None:
            self._start()
        page = self._require_page()
        self._published = False
        self._api_error = None
        self._posting = False
        self._confirmed = False
        page.on("response", self._on_response)

        try:
            page.goto(UPLOAD_URL, wait_until="domcontentloaded", timeout=90_000)
            page.wait_for_timeout(2500)
            self._check_login()
            self._dismiss_onboarding()

            file_input = page.locator("input[type=file]").first
            try:
                file_input.wait_for(state="attached", timeout=30_000)
            except Exception:
                self._check_login()
                raise PublishError(
                    "Не нашёл поле выбора видео. Возможно, изменился интерфейс TikTok."
                )

            file_input.set_input_files(str(video_path))

            post = page.locator(POST_BUTTON).first
            try:
                post.wait_for(state="visible", timeout=120_000)
            except Exception:
                self._check_login()
                raise PublishError(
                    "Видео не появилось в редакторе TikTok Studio. "
                    "Проверьте формат и размер файла."
                )

            self._dismiss_onboarding()
            if add_music:
                self._add_recommended_music()
                self._dismiss_onboarding()
            self._set_description(description)

            if visibility != "everyone":
                self._set_visibility(visibility)

            if preview_path is not None:
                self._try_upload_cover(preview_path)

            self._dismiss_onboarding()

            deadline = time.time() + 120
            while time.time() < deadline and not post.is_enabled():
                if page.is_closed():
                    raise PublishError(
                        "Окно браузера было закрыто до завершения публикации."
                    )
                page.wait_for_timeout(1000)
            page.wait_for_timeout(1500)

            try:
                post.scroll_into_view_if_needed(timeout=5000)
                self._posting = True
                post.click(timeout=15_000)
            except Exception as error:
                raise PublishError(
                    f"Не удалось нажать «Опубликовать»: {error}"
                ) from error

            return self._wait_result(180)
        except PublishError:
            self._save_debug(page, "error")
            raise
        except Exception as error:
            self._save_debug(page, "error")
            if "has been closed" in str(error).lower():
                raise PublishError(
                    "Окно браузера было закрыто до завершения публикации."
                ) from error
            raise PublishError(f"Ошибка при работе с TikTok Studio: {error}") from error

    def _add_recommended_music(self) -> None:
        page = self._require_page()
        _log("[>] Добавляю рекомендованную музыку TikTok...")

        direct_sound = self._find_visible_control(
            (
                r"^Add sound$",
                r"^Добавить звук$",
                r"^Sounds$",
                r"^Звуки$",
            ),
            timeout_ms=2500,
        )
        opened_editor = False
        if direct_sound is not None:
            direct_sound.click(timeout=5000)
            page.wait_for_timeout(1200)
        else:
            edit_btn = self._find_visible_control(
                (
                    r"^Edit video$",
                    r"^Редактировать видео$",
                    r"^Изменить видео$",
                    r"Edit video",
                    r"Редактировать видео",
                ),
                timeout_ms=20_000,
                wait_enabled=True,
            )
            if edit_btn is None:
                raise PublishError(
                    "Не нашёл кнопку «Edit video» / «Звуки» для добавления музыки в TikTok Studio."
                )
            edit_btn.click(timeout=10_000)
            opened_editor = True
            page.wait_for_timeout(1500)
            self._dismiss_onboarding()

            sounds_tab = self._find_visible_control(
                (
                    r"^Sounds$",
                    r"^Звуки$",
                    r"^Music$",
                    r"^Музыка$",
                    r"^Audio$",
                    r"^Аудио$",
                ),
                timeout_ms=15_000,
            )
            if sounds_tab is not None:
                sounds_tab.click(timeout=5000)
                page.wait_for_timeout(1200)

        self._dismiss_onboarding()

        recommended_tab = self._find_visible_control(
            (
                r"^Recommended$",
                r"^Рекомендации$",
                r"^Рекомендованные$",
                r"^Рекомендуемые$",
                r"^For you$",
                r"^Для вас$",
            ),
            timeout_ms=5000,
        )
        if recommended_tab is not None:
            try:
                recommended_tab.click(timeout=5000)
                page.wait_for_timeout(1500)
            except Exception:
                pass

        if not self._select_first_recommended_sound():
            raise PublishError(
                "Не удалось выбрать рекомендованную музыку в TikTok Studio."
            )

        page.wait_for_timeout(1200)
        if opened_editor:
            save_btn = self._find_visible_control(
                (
                    r"^Save edits$",
                    r"^Save$",
                    r"^Сохранить$",
                    r"^Сохранить изменения$",
                    r"^Done$",
                    r"^Готово$",
                ),
                timeout_ms=10_000,
                wait_enabled=True,
            )
            if save_btn is None:
                raise PublishError(
                    "Музыка выбрана, но не найдена кнопка сохранения в редакторе TikTok Studio."
                )
            save_btn.click(timeout=10_000)
            page.wait_for_timeout(1800)
        else:
            done_btn = self._find_visible_control(
                (
                    r"^Save$",
                    r"^Сохранить$",
                    r"^Done$",
                    r"^Готово$",
                ),
                timeout_ms=2000,
                wait_enabled=True,
            )
            if done_btn is not None:
                try:
                    done_btn.click(timeout=5000)
                    page.wait_for_timeout(1000)
                except Exception:
                    pass

        _log("[OK] Рекомендованная музыка добавлена.")

    def _find_visible_control(
        self,
        patterns: tuple[str, ...],
        timeout_ms: int = 5000,
        wait_enabled: bool = False,
    ):
        page = self._require_page()
        deadline = time.time() + timeout_ms / 1000.0
        selectors = (
            "button",
            "[role='button']",
            "[role='tab']",
        )
        while time.time() < deadline:
            for pattern in patterns:
                regex = re.compile(pattern, re.I)
                for selector in selectors:
                    locator = page.locator(selector).filter(has_text=regex)
                    count = min(locator.count(), 12)
                    for index in range(count):
                        element = locator.nth(index)
                        try:
                            if not element.is_visible():
                                continue
                            if wait_enabled and not element.is_enabled():
                                continue
                            return element
                        except Exception:
                            continue
            page.wait_for_timeout(300)
        return None

    def _select_first_recommended_sound(self) -> bool:
        page = self._require_page()
        plus_button_selectors = (
            ".MusicPanelMusicItem__operation button[data-type='primary']",
            ".MusicPanelMusicItem__operation button:has([data-icon='PlusBold'], [data-testid='PlusBold'])",
            "button:has([data-icon='PlusBold'], [data-testid='PlusBold'])",
        )
        use_patterns = (
            r"^Use$",
            r"^Использовать$",
            r"^Add$",
            r"^Добавить$",
            r"^Select$",
            r"^Выбрать$",
        )
        deadline = time.time() + 15.0
        while time.time() < deadline:
            if self._dismiss_onboarding():
                page.wait_for_timeout(400)

            for selector in plus_button_selectors:
                buttons = page.locator(selector)
                count = min(buttons.count(), 6)
                for index in range(count):
                    btn = buttons.nth(index)
                    try:
                        if not btn.is_visible() or not btn.is_enabled():
                            continue
                        btn.scroll_into_view_if_needed(timeout=2000)
                        btn.click(timeout=5000)
                        return True
                    except Exception:
                        if self._dismiss_onboarding():
                            page.wait_for_timeout(400)
                        continue

            use_btn = self._find_visible_control(
                use_patterns, timeout_ms=700, wait_enabled=True
            )
            if use_btn is not None:
                try:
                    use_btn.scroll_into_view_if_needed(timeout=2000)
                    use_btn.click(timeout=5000)
                    return True
                except Exception:
                    pass

            page.wait_for_timeout(400)
        return False

    def _set_description(self, description: str) -> None:
        page = self._require_page()
        editor = page.locator("[contenteditable='true']").first
        if editor.count() == 0:
            raise PublishError("Не нашёл поле описания в TikTok Studio.")

        editor.click()
        page.keyboard.press("Control+A")
        page.keyboard.press("Backspace")
        if description:
            page.keyboard.insert_text(description)
        page.wait_for_timeout(500)
        page.keyboard.press("Escape")

    def _find_cover_input(self, page=None):
        """Ищет скрытое поле выбора изображения обложки в редакторе TikTok."""
        page = page or self._require_page()
        selectors = (
            "[class*='CoverPicker'] input[type='file']",
            "[class*='ImageUpload'] input[type='file']",
            "[data-e2e*='cover' i] input[type='file']",
            "[aria-label*='cover' i] input[type='file']",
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

    def _find_visible_cover_control(self, patterns: tuple[str, ...], timeout_ms: int = 3500):
        """Ищет видимую кнопку обложки по тексту или aria-label."""
        page = self._require_page()
        deadline = time.time() + timeout_ms / 1000.0
        while time.time() < deadline:
            for pattern in patterns:
                regex = re.compile(pattern, re.I)
                for selector in (
                    "button",
                    "[role='button']",
                    "[data-e2e*='cover' i]",
                ):
                    locator = page.locator(selector).filter(has_text=regex)
                    for index in range(min(locator.count(), 10)):
                        element = locator.nth(index)
                        try:
                            if element.is_visible() and element.is_enabled():
                                return element
                        except Exception:
                            continue
                labelled = page.locator("[aria-label]")
                for index in range(min(labelled.count(), 80)):
                    element = labelled.nth(index)
                    try:
                        if not element.is_visible():
                            continue
                        label = element.get_attribute("aria-label") or ""
                        if regex.search(label):
                            return element
                    except Exception:
                        continue
                # «Изменить обложку» в TikTok Studio — подпись поверх миниатюры
                # (обычный div, а не button), поэтому ищем и по тексту любого
                # элемента.
                texted = page.get_by_text(regex)
                for index in range(min(texted.count(), 10)):
                    element = texted.nth(index)
                    try:
                        if element.is_visible():
                            return element
                    except Exception:
                        continue
            page.wait_for_timeout(300)
        return None

    def _confirm_cover_editor(self, page) -> None:
        """Подтверждает выбор обложки, если редактор показывает кнопку сохранения."""
        for label in (
            "Save",
            "Done",
            "Apply",
            "Set cover",
            "Confirm",
            "Сохранить",
            "Готово",
            "Применить",
        ):
            try:
                if self._click_visible_button((label,)):
                    page.wait_for_timeout(1200)
                    return
            except Exception:
                continue

    def _try_upload_cover(self, preview_path: Path) -> None:
        """Пытается загрузить превью как обложку; ошибка не должна валить публикацию."""
        page = self._require_page()
        _log("[>] Загружаю превью (обложку) в TikTok...")
        try:
            file_input = self._find_cover_input(page)
            editor = None
            if file_input is None:
                editor = self._find_visible_cover_control(
                    (
                        r"^\s*Edit cover",
                        r"^\s*Change cover",
                        r"^\s*Изменить обложк",
                        r"^\s*Изменить превью",
                        r"^\s*Выбрать обложк",
                    )
                )
                if editor is not None:
                    try:
                        editor.scroll_into_view_if_needed(timeout=3000)
                    except Exception:
                        pass
                    editor.click(timeout=5000)
                    page.wait_for_timeout(1500)
                    file_input = self._find_cover_input(page)

            if file_input is None:
                upload = self._find_visible_cover_control(
                    (
                        r"^\s*Upload cover",
                        r"^\s*Загрузить обложк",
                        r"^\s*Загрузить превью",
                        r"^\s*Upload\s*$",
                        r"^\s*Загрузить\s*$",
                    )
                )
                if upload is not None:
                    try:
                        upload.scroll_into_view_if_needed(timeout=3000)
                    except Exception:
                        pass
                    try:
                        with page.expect_file_chooser(timeout=4500) as chooser_info:
                            upload.click(timeout=5000)
                        chooser_info.value.set_files(str(preview_path))
                        page.wait_for_timeout(2200)
                        self._confirm_cover_editor(page)
                        _log("[OK] Превью загружено в TikTok.")
                        return
                    except Exception:
                        if page.is_closed():
                            raise
                        page.wait_for_timeout(1000)
                        file_input = self._find_cover_input(page)

            if file_input is None:
                _log("[!] Не нашёл поле загрузки обложки в TikTok — пропускаю превью.")
                return

            file_input.set_input_files(str(preview_path))
            page.wait_for_timeout(2200)
            self._confirm_cover_editor(page)
            _log("[OK] Превью загружено в TikTok.")
        except Exception as error:
            _log(f"[!] Не удалось загрузить превью в TikTok: {error}")

    def _set_visibility(self, visibility: str) -> None:
        page = self._require_page()
        labels = VISIBILITY_LABELS.get(visibility)
        if not labels:
            raise PublishError(f"Неизвестная видимость TikTok: {visibility}")

        all_current = {
            label for values in VISIBILITY_LABELS.values() for label in values
        }

        combo = None
        combos = page.locator("[role='combobox']")
        for index in range(combos.count()):
            element = combos.nth(index)
            try:
                if element.is_visible() and element.inner_text().strip() in all_current:
                    combo = element
                    break
            except Exception:
                continue

        if combo is None:
            raise PublishError("Не нашёл выбор «Кто может видеть эту публикацию».")

        combo.click()
        page.wait_for_timeout(900)

        option = page.locator("[role='option']").filter(
            has_text=re.compile(rf"^{re.escape(labels[0])}")
        )
        if option.count() == 0:
            for label in labels[1:]:
                option = page.locator("[role='option']").filter(
                    has_text=re.compile(rf"^{re.escape(label)}")
                )
                if option.count():
                    break

        if option.count() == 0:
            raise PublishError("Не нашёл нужный вариант видимости видео.")

        option.first.click()
        page.wait_for_timeout(700)

    def _on_response(self, response) -> None:
        if not self._posting:
            return
        try:
            url = response.url
            if not any(
                part in url
                for part in (
                    "post/item/create",
                    "/api/post/create",
                    "/api/post/publish",
                    "/api/publish/video",
                )
            ):
                return
            if response.status != 200:
                return
            data = response.json()
            if not isinstance(data, dict):
                return
            status_code = data.get("status_code")
            if status_code == 0:
                self._published = True
            elif status_code:
                message = data.get("status_msg") or data.get("message") or ""
                self._api_error = f"{status_code}: {message}".strip()
        except Exception:
            pass

    def _wait_result(self, timeout: int) -> bool:
        page = self._require_page()
        deadline = time.time() + timeout

        while time.time() < deadline:
            if page.is_closed():
                raise PublishError(
                    "Окно браузера было закрыто до подтверждения публикации."
                )
            self._handle_content_checks()
            self._confirm_publish_dialog()
            self._dismiss_onboarding()

            if self._api_error:
                raise PublishError(f"TikTok отклонил публикацию ({self._api_error}).")

            if self._published:
                return True

            if re.search(r"/tiktokstudio/(content|posts|manage)", page.url):
                return True

            if self._has_success_text():
                return True
            if self._has_error_text():
                raise PublishError("TikTok показал ошибку при публикации видео.")

            page.wait_for_timeout(1000)

        return False

    def _has_success_text(self) -> bool:
        page = self._require_page()
        try:
            body = page.locator("body").inner_text(timeout=3000)
        except Exception:
            return False
        patterns = (
            r"видео\s+(загружено|опубликован|отправлено)",
            r"публикация\s+(создана|запланирована)",
            r"видео\s+запланировано",
            r"your video (has been|is being) (uploaded|posted|published)",
            r"video published",
            r"video scheduled",
            r"successfully (uploaded|published|scheduled)",
        )
        return any(re.search(pattern, body, re.I) for pattern in patterns)

    def _has_error_text(self) -> bool:
        page = self._require_page()
        try:
            alerts = page.locator(
                "[role='alert'], [class*='toast'], [class*='Toast'], [class*='error']"
            )
            for element in alerts.all():
                if element.is_visible():
                    text = element.inner_text().strip().lower()
                    if text and any(
                        word in text
                        for word in (
                            "не удалось",
                            "ошибка",
                            "попробуйте",
                            "failed",
                            "error",
                            "try again",
                        )
                    ):
                        return True
        except Exception:
            pass
        return False

    def _confirm_publish_dialog(self) -> bool:
        page = self._require_page()
        if self._confirmed:
            return False

        dialogs = page.get_by_role("dialog")
        for index in range(dialogs.count()):
            dialog = dialogs.nth(index)
            try:
                if not dialog.is_visible():
                    continue
                text = dialog.inner_text()
            except Exception:
                continue

            if not re.search(
                r"Продолжить публикацию|Continue posting|ещ[её]\s+проверяется|"
                r"still being checked",
                text,
                re.I,
            ):
                continue

            for label in (
                "Опубликовать",
                "Запланировать",
                "Post now",
                "Post",
                "Publish",
                "Schedule",
            ):
                try:
                    button = dialog.get_by_role("button", name=label, exact=True)
                    if button.count():
                        button.first.click(timeout=3000)
                        self._confirmed = True
                        page.wait_for_timeout(1200)
                        return True
                except Exception:
                    continue

        return False

    def _handle_content_checks(self) -> None:
        page = self._require_page()
        try:
            body = page.locator("body").inner_text(timeout=2000)
        except Exception:
            return

        if not re.search(
            r"автоматическ\w*\s+(проверк|контрол)|automatic content (check|review)",
            body,
            re.I,
        ):
            return

        for label in ("Отмена", "Cancel"):
            if self._click_visible_button((label,)):
                page.wait_for_timeout(1200)
                try:
                    still = page.locator("body").inner_text(timeout=2000)
                except Exception:
                    return
                if re.search(
                    r"автоматическ\w*\s+(проверк|контрол)|automatic content (check|review)",
                    still,
                    re.I,
                ):
                    self._click_visible_button(("Включить", "Turn on"))
                return

        self._click_visible_button(("Включить", "Turn on"))

    def _dismiss_onboarding(self) -> bool:
        if self._click_visible_button(("Понятно", "Got it")):
            return True
        page = self._page
        if page is None:
            return False
        guide_btn = page.locator(".editor-guide-tooltip__footer button").first
        try:
            if guide_btn.count() and guide_btn.is_visible():
                guide_btn.click(timeout=3000)
                return True
        except Exception:
            pass
        return False

    def _click_visible_button(self, labels: tuple[str, ...]) -> bool:
        page = self._require_page()
        for label in labels:
            locator = page.get_by_role("button", name=label, exact=True)
            for index in range(min(locator.count(), 5)):
                element = locator.nth(index)
                try:
                    if element.is_visible():
                        element.click(timeout=3000)
                        return True
                except Exception:
                    continue
        return False

    def _check_login(self) -> None:
        page = self._require_page()
        if "/login" in page.url:
            raise AuthError(
                "TikTok перенаправил на страницу входа — сохранённая сессия недействительна."
            )

    def _require_page(self):
        if self._page is None:
            raise PublishError("Браузер не запущен.")
        return self._page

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
            base = self.logs_dir / f"tiktok-{stamp}-{reason}"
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


def _normalize_visibility(raw: str) -> str:
    value = raw.strip().lower()
    if value in ("private", "only_you"):
        return "only_you"
    if value == "friends":
        return "friends"
    return "everyone"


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
            f"Формат «.{extension}» не поддерживается TikTok.",
            file=sys.stderr,
            flush=True,
        )
        return 1

    data_dir = Path(payload.get("data_dir") or default_data_dir())
    logs_dir = Path(payload.get("logs_dir") or default_logs_dir())
    cookies_file = data_dir / "tiktok_cookies.json"

    cookies: list[dict] | None = None
    raw_cookies_path = str(payload.get("cookies_path") or "").strip()
    if raw_cookies_path:
        source = Path(raw_cookies_path)
        loaded = load_cookies_txt(source)
        if not loaded:
            print(
                f"Не удалось прочитать TikTok cookies из файла: {source}",
                file=sys.stderr,
                flush=True,
            )
            return 1
        if not cookies_are_valid(loaded):
            print(
                "В файле TikTok cookies нет действующего sessionid.",
                file=sys.stderr,
                flush=True,
            )
            return 1
        save_cookies(cookies_file, loaded)
        cookies = loaded
        _log(f"[i] Импортировано cookies TikTok: {len(loaded)}")

    if cookies is None:
        saved = load_saved_cookies(cookies_file)
        if saved and cookies_are_valid(saved):
            cookies = saved

    if not cookies:
        print(
            "Нет сохранённого входа в TikTok. Укажите файл cookies.txt в настройках публикации.",
            file=sys.stderr,
            flush=True,
        )
        return 2

    description = str(payload.get("description") or "").strip()[:4000]
    visibility = _normalize_visibility(str(payload.get("visibility") or "everyone"))
    add_music = bool(payload.get("add_music"))
    if add_music:
        _log("[i] Музыка: рекомендованная TikTok")

    preview_path: Path | None = None
    raw_preview = str(payload.get("preview_image") or "").strip()
    if raw_preview:
        candidate = Path(raw_preview)
        if candidate.is_file():
            preview_path = candidate
            _log(f"[i] Превью: {candidate}")
        else:
            _log(f"[!] Файл превью не найден, пропускаю: {candidate}")

    publisher = TikTokPublisher(
        cookies=cookies,
        logs_dir=logs_dir,
        browser=detect_browser(),
        headless=False,
    )
    try:
        published = publisher.publish(
            video_path=video_path.resolve(),
            description=description,
            visibility=visibility,
            add_music=add_music,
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
        print(f"Ошибка публикации TikTok: {error}", file=sys.stderr, flush=True)
        if publisher.last_debug:
            print(
                f"Скриншот диагностики: {publisher.last_debug}",
                file=sys.stderr,
                flush=True,
            )
        return 1
    finally:
        publisher.close()

    if published:
        _log("[OK] Видео опубликовано.")
        return 0

    print(
        "Не удалось подтвердить публикацию в TikTok. Проверьте вкладку «Публикации» в TikTok Studio.",
        file=sys.stderr,
        flush=True,
    )
    return 1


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
