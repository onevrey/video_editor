# -*- coding: utf-8 -*-
"""Публикация видео в TikTok Studio (новый веб-интерфейс) через Playwright.

Библиотека tiktok-uploader ориентирована на старый загрузчик и не работает
с TikTok Studio: не закрывает онбординг, не находит поле описания и кнопку
публикации. Здесь весь сценарий выполняется напрямую.
"""

from __future__ import annotations

import re
import time
from datetime import datetime
from pathlib import Path

UPLOAD_URL = "https://www.tiktok.com/tiktokstudio/upload?lang=en"
POST_BUTTON = "button[data-e2e='post_video_button']"

RU_MONTHS_GENITIVE = (
    "января",
    "февраля",
    "марта",
    "апреля",
    "мая",
    "июня",
    "июля",
    "августа",
    "сентября",
    "октября",
    "ноября",
    "декабря",
)

EN_MONTHS = (
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
)

VISIBILITY_LABELS = {
    "everyone": ("Все", "Everyone", "Public", "Публично"),
    "friends": ("Друзья", "Friends"),
    "only_you": ("Только я", "Only me", "Private", "Только для меня"),
}


class UploadError(Exception):
    """Публикация не удалась; текст можно показать пользователю."""


class AuthError(UploadError):
    """TikTok не принял сохранённую сессию."""


class StudioUploader:
    """Загружает одно видео в TikTok Studio.

    Использование:
        with StudioUploader(cookies) as uploader:
            uploader.upload(path, description="...", visibility="only_you")
    """

    def __init__(
        self,
        cookies: list[dict],
        browser: str = "chrome",
        headless: bool = False,
    ):
        self.cookies = cookies
        self.browser = browser
        self.headless = headless
        self._pw = None
        self._browser = None
        self._context = None
        self._page = None
        self._published = False
        self._api_error: str | None = None
        self._posting = False
        self._confirmed = False

    # ------------------------------------------------------------------
    # Запуск и закрытие браузера
    # ------------------------------------------------------------------

    def __enter__(self) -> "StudioUploader":
        self._start()
        return self

    def __exit__(self, exc_type, exc, tb) -> None:
        self.close()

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

        self._browser = self._pw.chromium.launch(**launch_args)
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
            # Одна «плохая» cookie не должна ломать весь вход.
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

    # ------------------------------------------------------------------
    # Публикация
    # ------------------------------------------------------------------

    def upload(
        self,
        video_path: Path | str,
        description: str = "",
        schedule: datetime | None = None,
        visibility: str = "everyone",
    ) -> bool:
        if self._page is None:
            self._start()
        page = self._require_page()
        self._published = False
        self._api_error = None
        self._posting = False
        self._confirmed = False
        page.on("response", self._on_response)

        page.goto(UPLOAD_URL, wait_until="domcontentloaded", timeout=90_000)
        page.wait_for_timeout(2500)
        self._check_login()

        self._dismiss_onboarding()

        file_input = page.locator("input[type=file]").first
        try:
            file_input.wait_for(state="attached", timeout=30_000)
        except Exception:
            self._check_login()
            raise UploadError(
                "Не нашёл поле выбора видео. Возможно, изменился интерфейс TikTok."
            )

        file_input.set_input_files(str(video_path))

        post = page.locator(POST_BUTTON).first
        try:
            post.wait_for(state="visible", timeout=120_000)
        except Exception:
            self._check_login()
            raise UploadError(
                "Видео не появилось в редакторе TikTok Studio. "
                "Проверьте формат и размер файла."
            )

        self._dismiss_onboarding()
        self._set_description(description)

        if visibility != "everyone":
            self._set_visibility(visibility)
        if schedule is not None:
            self._set_schedule(schedule)

        self._dismiss_onboarding()

        # Ждём, пока TikTok обработает видео и кнопка станет доступной.
        deadline = time.time() + 120
        while time.time() < deadline and not post.is_enabled():
            page.wait_for_timeout(1000)
        page.wait_for_timeout(1500)

        try:
            post.scroll_into_view_if_needed(timeout=5000)
            self._posting = True
            post.click(timeout=15_000)
        except Exception as error:
            raise UploadError(f"Не удалось нажать «Опубликовать»: {error}") from error

        return self._wait_result(180)

    # ------------------------------------------------------------------
    # Шаги формы
    # ------------------------------------------------------------------

    def _set_description(self, description: str) -> None:
        page = self._require_page()
        editor = page.locator("[contenteditable='true']").first
        if editor.count() == 0:
            raise UploadError("Не нашёл поле описания в TikTok Studio.")

        editor.click()
        page.keyboard.press("Control+A")
        page.keyboard.press("Backspace")
        if description:
            page.keyboard.insert_text(description)
        page.wait_for_timeout(500)
        page.keyboard.press("Escape")

    def _set_visibility(self, visibility: str) -> None:
        page = self._require_page()
        labels = VISIBILITY_LABELS.get(visibility)
        if not labels:
            raise UploadError(f"Неизвестная видимость: {visibility}")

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
            raise UploadError("Не нашёл выбор «Кто может видеть эту публикацию».")

        combo.click()
        page.wait_for_timeout(900)

        option = page.locator("[role='option']").filter(
            has_text=re.compile(rf"^{re.escape(labels[0])}")
        )
        if option.count() == 0:
            # Интерфейс мог быть на другом языке — пробуем остальные названия.
            for label in labels[1:]:
                option = page.locator("[role='option']").filter(
                    has_text=re.compile(rf"^{re.escape(label)}")
                )
                if option.count():
                    break

        if option.count() == 0:
            raise UploadError("Не нашёл нужный вариант видимости видео.")

        option.first.click()
        page.wait_for_timeout(700)

    def _set_schedule(self, schedule: datetime) -> None:
        page = self._require_page()

        radio = page.locator("input[value='schedule']").first
        if not radio.count() or radio.is_disabled():
            raise UploadError(
                "TikTok не разрешает запланировать это видео "
                "(например, для видимости «Только я»)."
            )
        try:
            radio.click(force=True, timeout=5000)
        except Exception as error:
            raise UploadError(
                "Не удалось включить «Запланировать». Возможно, TikTok изменил настройки."
            ) from error
        page.wait_for_timeout(1200)

        # TikTok один раз спрашивает разрешение хранить видео до публикации.
        for label in ("Разрешить", "Allow"):
            button = page.get_by_role("button", name=label, exact=True)
            for index in range(button.count()):
                if button.nth(index).is_visible():
                    button.nth(index).click()
                    page.wait_for_timeout(1500)
                    break
            else:
                continue
            break

        self._pick_calendar_day(schedule)

        time_field = page.get_by_text(re.compile(r"^\d{2}:\d{2}$")).first
        time_field.click()
        page.wait_for_timeout(900)

        hour = schedule.strftime("%H")
        minute = f"{(schedule.minute // 5) * 5:02d}"

        for aria_label in (f"Hours {hour}", f"Minutes {minute}"):
            option = page.locator(f"[aria-label='{aria_label}']")
            if option.count() == 0:
                raise UploadError(
                    "Не удалось выбрать время публикации в TikTok Studio."
                )
            option.first.click()
            page.wait_for_timeout(500)

        page.keyboard.press("Escape")
        page.wait_for_timeout(500)

    def _pick_calendar_day(self, schedule: datetime) -> None:
        page = self._require_page()

        date_field = page.get_by_text(
            re.compile(r"^\d{1,2}\s+[^\d\s]+\s+\d{4}$")
        ).first
        try:
            date_field.click(timeout=5000)
        except Exception as error:
            raise UploadError("Не нашёл календарь планирования.") from error
        page.wait_for_timeout(900)

        month_ru = RU_MONTHS_GENITIVE[schedule.month - 1]
        month_en = EN_MONTHS[schedule.month - 1]

        labels = page.locator("[aria-label]")
        for index in range(labels.count()):
            element = labels.nth(index)
            try:
                aria = element.get_attribute("aria-label") or ""
                if str(schedule.year) not in aria:
                    continue
                if not re.search(rf"\b{schedule.day}\b", aria):
                    continue
                low = aria.lower()
                if month_ru in low or month_en in low:
                    element.click()
                    page.wait_for_timeout(600)
                    return
            except Exception:
                continue

        raise UploadError(
            "Не удалось выбрать дату. Попробуйте время в пределах ближайших 10 дней."
        )

    # ------------------------------------------------------------------
    # Результат публикации
    # ------------------------------------------------------------------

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
            self._handle_content_checks()
            self._confirm_publish_dialog()
            self._dismiss_onboarding()

            if self._api_error:
                raise UploadError(f"TikTok отклонил публикацию ({self._api_error}).")

            if self._published:
                return True

            if re.search(r"/tiktokstudio/(content|posts|manage)", page.url):
                return True

            if self._has_success_text():
                return True
            if self._has_error_text():
                raise UploadError("TikTok показал ошибку при публикации видео.")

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
        """Подтверждает публикацию, пока TikTok ещё проверяет видео."""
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
                # Если окно всё ещё висит, включаем проверки — публикация важнее.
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

    def _dismiss_onboarding(self) -> None:
        self._click_visible_button(("Понятно", "Got it"))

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
            raise UploadError("Браузер не запущен.")
        return self._page
