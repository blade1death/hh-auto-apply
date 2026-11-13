#!/usr/bin/env python
from __future__ import annotations

import argparse
import contextvars
import html
import http.cookiejar
import json
import logging
import logging.handlers
import os
import random
import re
import sqlite3
import sys
import threading
import time
from concurrent.futures import ThreadPoolExecutor, as_completed
from dataclasses import dataclass, replace
from datetime import datetime
from functools import partial
from itertools import count
from pathlib import Path
from typing import Any, Callable, Iterator, TypedDict
from urllib.parse import parse_qs, urljoin, urlparse

import requests

CURDIR = Path(__file__).parent.resolve()

print = partial(print, flush=True)


class ColorFormatter(logging.Formatter):
    RED = "\x1b[31;20m"
    GREEN = "\x1b[32;20m"
    YELLOW = "\x1b[33;20m"
    BLUE = "\x1b[34;20m"
    PURPLE = "\x1b[35;20m"
    CYAN = "\x1b[36;20m"
    LIGHT_GREY = "\x1b[37;20m"
    GREY = "\x1b[38;20m"
    BOLD_RED = "\x1b[31;1m"
    RESET = "\x1b[0m"
    FORMAT = "%(asctime)s - %(levelname)s - [%(account_id)s] %(message)s"

    LOG_COLORS = {
        logging.DEBUG: LIGHT_GREY,
        logging.INFO: GREEN,
        logging.WARNING: YELLOW,
        logging.ERROR: RED,
        logging.CRITICAL: BOLD_RED,
    }

    def __init__(self) -> None:
        super().__init__()
        self._formatters = {
            level: logging.Formatter(f"{color}{self.FORMAT}{self.RESET}")
            for level, color in self.LOG_COLORS.items()
        }

    def format(self, record):
        if formatter := self._formatters.get(record.levelno):
            return formatter.format(record)
        return super().format(record)


logger = logging.getLogger(__name__)
handler = logging.StreamHandler()
handler.setFormatter(ColorFormatter())
logger.addHandler(handler)
logger.setLevel(logging.INFO)

account_context: contextvars.ContextVar[str] = contextvars.ContextVar(
    "account_id", default="single"
)
captcha_browser_lock = threading.Lock()


class AccountLogFilter(logging.Filter):
    def filter(self, record: logging.LogRecord) -> bool:
        record.account_id = account_context.get()
        return True


handler.addFilter(AccountLogFilter())


class HHCaptchaRequired(RuntimeError):
    def __init__(self, url: str):
        super().__init__("HH запросил CAPTCHA")
        self.url = url


@dataclass(frozen=True)
class AccountConfig:
    account_id: str
    search_url: str
    cookies_path: Path
    browser_profile: Path
    database_path: Path
    letter_file: Path | None
    resume_id: str | None = None
    force_letter: bool = False
    max_responses: int | None = None
    dry_run: bool = False
    min_delay: float = 30.0
    max_delay: float = 60.0
    enabled: bool = True


def resolve_config_path(value: str | None, base_dir: Path) -> Path | None:
    if value is None:
        return None
    path = Path(value).expanduser()
    return path if path.is_absolute() else (base_dir / path).resolve()


def load_accounts(config_path: Path) -> tuple[list[AccountConfig], dict[str, Any]]:
    data = json.loads(config_path.read_text(encoding="utf-8"))
    if not isinstance(data, dict) or not isinstance(data.get("accounts"), list):
        raise ValueError("В конфиге должен быть массив accounts")

    base_dir = config_path.parent.resolve()
    defaults = data.get("defaults") or {}
    if not isinstance(defaults, dict):
        raise ValueError("defaults должен быть объектом")

    accounts: list[AccountConfig] = []
    seen_ids: set[str] = set()
    for index, raw_account in enumerate(data["accounts"], start=1):
        if not isinstance(raw_account, dict):
            raise ValueError(f"accounts[{index}] должен быть объектом")
        raw = defaults | raw_account
        account_id = str(raw.get("id", "")).strip()
        search_url = str(raw.get("search_url", "")).strip()
        if not account_id:
            raise ValueError(f"accounts[{index}].id обязателен")
        if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_.-]*", account_id):
            raise ValueError(
                f"Некорректный id аккаунта {account_id!r}: используйте буквы, "
                "цифры, точку, дефис или подчёркивание"
            )
        if account_id in seen_ids:
            raise ValueError(f"Повторяющийся id аккаунта: {account_id}")
        if not search_url:
            raise ValueError(f"accounts[{index}].search_url обязателен")
        seen_ids.add(account_id)

        account_dir = base_dir / "accounts" / account_id
        min_delay = float(raw.get("min_delay", 30.0))
        max_delay = float(raw.get("max_delay", 60.0))
        if min_delay < 0 or max_delay < min_delay:
            raise ValueError(
                f"Для {account_id} нужно 0 <= min_delay <= max_delay"
            )

        accounts.append(
            AccountConfig(
                account_id=account_id,
                search_url=search_url,
                cookies_path=resolve_config_path(
                    raw.get("cookies"), base_dir
                )
                or account_dir / "cookies.txt",
                browser_profile=resolve_config_path(
                    raw.get("browser_profile"), base_dir
                )
                or account_dir / "browser-profile",
                database_path=resolve_config_path(
                    raw.get("database"), base_dir
                )
                or account_dir / "applications.db",
                letter_file=resolve_config_path(raw.get("letter_file"), base_dir),
                resume_id=raw.get("resume_id"),
                force_letter=bool(raw.get("force_letter", False)),
                max_responses=(
                    int(raw["max_responses"])
                    if raw.get("max_responses") is not None
                    else None
                ),
                dry_run=bool(raw.get("dry_run", False)),
                min_delay=min_delay,
                max_delay=max_delay,
                enabled=bool(raw.get("enabled", True)),
            )
        )

    return accounts, data


def load_cookie_jar(path: Path) -> http.cookiejar.MozillaCookieJar:
    path.parent.mkdir(parents=True, exist_ok=True)
    jar = http.cookiejar.MozillaCookieJar(path)
    if path.exists():
        jar.load(ignore_discard=True, ignore_expires=True)
        for cookie in jar:
            if cookie.expires == 0:
                cookie.expires = None
                cookie.discard = True
    return jar


class CaptchaBrowser:
    def __init__(
        self,
        account_id: str,
        profile_path: Path,
        cookies_path: Path,
    ) -> None:
        self.account_id = account_id
        self.profile_path = profile_path
        self.cookies_path = cookies_path
        self.state_path = profile_path.parent / "captcha-required.json"

    def mark_required(self, url: str) -> None:
        self.state_path.parent.mkdir(parents=True, exist_ok=True)
        self.state_path.write_text(
            json.dumps(
                {
                    "account_id": self.account_id,
                    "url": url,
                    "detected_at": datetime.now().astimezone().isoformat(),
                },
                ensure_ascii=False,
                indent=2,
            ),
            encoding="utf-8",
        )

    def pending_url(self) -> str:
        if not self.state_path.exists():
            return "https://hh.ru/applicant/resumes"
        data = json.loads(self.state_path.read_text(encoding="utf-8"))
        return str(data.get("url") or "https://hh.ru/applicant/resumes")

    def active_profile_pid(self) -> int | None:
        lock_path = self.profile_path / "SingletonLock"
        if not lock_path.is_symlink():
            return None
        try:
            match = re.search(r"-(\d+)$", os.readlink(lock_path))
            if not match:
                return None
            pid = int(match.group(1))
            os.kill(pid, 0)
            return pid
        except (OSError, ValueError):
            return None

    @staticmethod
    def _to_playwright_cookies(
        jar: http.cookiejar.CookieJar,
    ) -> list[dict[str, Any]]:
        result: list[dict[str, Any]] = []
        for cookie in jar:
            item: dict[str, Any] = {
                "name": cookie.name,
                "value": cookie.value,
                "domain": cookie.domain,
                "path": cookie.path or "/",
                "secure": cookie.secure,
            }
            if cookie.expires and cookie.expires > 0:
                item["expires"] = float(cookie.expires)
            result.append(item)
        return result

    @staticmethod
    def _replace_jar_cookies(
        jar: http.cookiejar.CookieJar, browser_cookies: list[dict[str, Any]]
    ) -> None:
        jar.clear()
        for item in browser_cookies:
            expires = float(item.get("expires", -1))
            session_cookie = expires <= 0
            rest: dict[str, Any] = {}
            if item.get("httpOnly"):
                rest["HTTPOnly"] = ""
            if same_site := item.get("sameSite"):
                rest["SameSite"] = same_site
            domain = str(item.get("domain") or ".hh.ru")
            jar.set_cookie(
                http.cookiejar.Cookie(
                    version=0,
                    name=str(item["name"]),
                    value=str(item["value"]),
                    port=None,
                    port_specified=False,
                    domain=domain,
                    domain_specified=True,
                    domain_initial_dot=domain.startswith("."),
                    path=str(item.get("path") or "/"),
                    path_specified=True,
                    secure=bool(item.get("secure", False)),
                    expires=None if session_cookie else int(expires),
                    discard=session_cookie,
                    comment=None,
                    comment_url=None,
                    rest=rest,
                    rfc2109=False,
                )
            )

    def solve(self, url: str | None = None) -> None:
        try:
            from playwright.sync_api import Error as PlaywrightError
            from playwright.sync_api import sync_playwright
        except ImportError as ex:
            raise RuntimeError(
                "Для окна CAPTCHA установите зависимости: pip install -r requirements.txt"
            ) from ex

        target_url = url or self.pending_url()
        self.mark_required(target_url)
        jar = load_cookie_jar(self.cookies_path)
        self.profile_path.mkdir(parents=True, exist_ok=True)

        if profile_pid := self.active_profile_pid():
            raise RuntimeError(
                f"Профиль {self.account_id} уже открыт в Chrome (PID {profile_pid}). "
                "Закройте именно это отдельное окно Chrome и повторите запуск."
            )

        with captcha_browser_lock, sync_playwright() as playwright:
            launch_args = {
                "user_data_dir": self.profile_path,
                "headless": False,
                "channel": "chrome",
            }
            try:
                context = playwright.chromium.launch_persistent_context(**launch_args)
            except PlaywrightError as chrome_error:
                if "Executable doesn't exist" not in str(chrome_error):
                    raise RuntimeError(
                        f"Не удалось открыть Google Chrome для {self.account_id}. "
                        "Убедитесь, что отдельное окно этого аккаунта закрыто."
                    ) from chrome_error
                launch_args.pop("channel")
                try:
                    context = playwright.chromium.launch_persistent_context(
                        **launch_args
                    )
                except PlaywrightError as ex:
                    raise RuntimeError(
                        "Не найден браузер. Установите Chrome либо выполните "
                        "`python -m playwright install chromium`."
                    ) from ex

            try:
                seed_cookies = self._to_playwright_cookies(jar)
                if seed_cookies:
                    context.add_cookies(seed_cookies)
                page = context.pages[0] if context.pages else context.new_page()
                try:
                    page.goto(target_url, wait_until="domcontentloaded", timeout=60000)
                except PlaywrightError as ex:
                    logger.warning("Страница открылась не полностью: %s", ex)

                if "vacancy" in target_url:
                    instruction = (
                        "войдите в нужный аккаунт, нажмите «Откликнуться» и "
                        "пройдите CAPTCHA. Дождитесь подтверждения HH"
                    )
                else:
                    instruction = (
                        "войдите в нужный аккаунт и дождитесь загрузки страницы "
                        "с резюме"
                    )
                print(
                    f"[{self.account_id}] В Chrome {instruction}. Затем вернитесь "
                    "в терминал и нажмите Enter."
                )
                input()
                self._replace_jar_cookies(jar, context.cookies())
                if isinstance(jar, http.cookiejar.FileCookieJar):
                    jar.save(ignore_discard=True, ignore_expires=True)
                self.state_path.unlink(missing_ok=True)
            finally:
                context.close()


VacancyData = TypedDict(
    "VacancyData",
    {
        "vacancyId": int,
        "name": str,
        "@workSchedule": str,
        "links": dict[str, str],
        "totalResponsesCount": int,
        "area": dict[str, Any],
        "company": dict[str, Any],
        "compensation": dict[str, Any],
        "creationTime": str,
        "lastChangeTime": dict[str, Any],
        "userLabels": list[str],
        "@responseLetterRequired": bool,
        "userTestPresent": bool,
    },
)


class Database:
    def __init__(self, db_path: Path):
        db_path.parent.mkdir(parents=True, exist_ok=True)
        self.conn = sqlite3.connect(db_path)
        self.create_schema()

    def create_schema(self):
        with self.conn:
            self.conn.execute("""
                CREATE TABLE IF NOT EXISTS applications (
                    id INTEGER PRIMARY KEY,
                    name TEXT,
                    work_schedule TEXT,
                    url TEXT,
                    created_at TIMESTAMP,
                    updated_at TIMESTAMP,
                    city TEXT,
                    company_id INTEGER,
                    company_name TEXT,
                    company_url TEXT,
                    salary_from INTEGER,
                    salary_to INTEGER,
                    salary_currency TEXT,
                    responses_count INTEGER,
                    applied_at TIMESTAMP
                )
            """)

    def save_application(self, v: VacancyData):
        comp = v.get("compensation") or {}
        company = v.get("company") or {}

        with self.conn:
            self.conn.execute(
                """
                INSERT OR REPLACE INTO applications
                (id, name, work_schedule, url, created_at, updated_at, city, company_id,
                 company_name, company_url, salary_from, salary_to, salary_currency,
                 responses_count, applied_at)
                VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            """,
                (
                    v["vacancyId"],
                    v["name"],
                    v.get("@workSchedule"),
                    v["links"].get("desktop"),
                    v.get("creationTime"),
                    v.get("lastChangeTime", {}).get("$"),
                    v.get("area", {}).get("name"),
                    company.get("id"),
                    company.get("name"),
                    company.get("companySiteUrl"),
                    comp.get("from"),
                    comp.get("to"),
                    comp.get("currencyCode"),
                    v.get("totalResponsesCount", 0),
                    datetime.now().astimezone().isoformat(),
                ),
            )


def rand_text(s: str) -> str:
    while (
        r := re.sub(
            r"{([^{}]+)}",
            lambda m: random.choice(m.group(1).split("|")),
            s,
        )
    ) != s:
        s = r
    return s


class HHAutoApplier:
    USER_AGENT = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/145.0.0.0 Safari/537.36"
    ACCEPT_HEADER = "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,image/apng,*/*;q=0.8,application/signed-exchange;v=b3;q=0.7"
    ACCEPT_LANGUAGE_HEADER = "ru-RU,ru;q=0.9,en-US;q=0.8,en;q=0.7"

    json_decoder = json.JSONDecoder()

    @classmethod
    def decode_embedded_json(cls, page: str, key: str) -> Any:
        page = html.unescape(page)
        match = re.search(rf'"{re.escape(key)}"\s*:\s*', page)
        if not match:
            raise ValueError(f"{key} not found on page")
        data, _ = cls.json_decoder.raw_decode(page, match.end())
        return data

    def __init__(
        self,
        search_url: str,
        cookies_path: Path,
        db_path: Path,
        resume_id: str | None = None,
        letter_file: Path | None = None,
        force_letter: bool = False,
        max_responses: int | None = None,
        dry_run: bool = False,
        min_delay: float = 30.0,
        max_delay: float = 60.0,
        captcha_callback: Callable[[str], None] | None = None,
    ) -> None:
        self.force_letter = force_letter
        self.letter_template = (
            letter_file.read_text(encoding="utf-8")
            if letter_file and letter_file.exists()
            else None
        )
        # URLs copied from an already quoted shell command may contain literal
        # backslashes before query delimiters. They are not part of an HTTP URL.
        search_url = re.sub(r"\\([?&=])", r"\1", search_url)
        parsed = urlparse(search_url)
        if parsed.scheme not in {"http", "https"} or not parsed.netloc:
            raise ValueError(f"Некорректный URL поиска: {search_url}")
        self.base_url = f"{parsed.scheme}://{parsed.netloc}"
        self.search_params = parse_qs(parsed.query)
        self.cookies_path = cookies_path
        self.max_responses = max_responses
        self.min_delay = min_delay
        self.max_delay = max_delay
        self.captcha_callback = captcha_callback
        self.session = self.get_session()
        self.resume_id = resume_id or self.get_latest_resume_hash()
        self.dry_run = dry_run
        self.db = Database(db_path)

    @property
    def xsrf_token(self) -> str | None:
        return next((c.value for c in self.session.cookies if c.name == "_xsrf"), None)

    def resolve_url(self, url: str) -> str:
        return urljoin(self.base_url, url)

    def request(
        self, method: str, endpoint: str, *args: Any, **kwargs: Any
    ) -> requests.Response:
        url = self.resolve_url(endpoint)
        response = self.session.request(method, url, *args, **kwargs)
        if response.status_code == 403:
            try:
                body = response.json()
            except requests.exceptions.JSONDecodeError:
                body = None
            json_captcha = (
                isinstance(body, dict)
                and isinstance(body.get("hhcaptcha"), dict)
                and body["hhcaptcha"].get("isBot") is True
            )
            html_captcha = "hhcaptcha" in response.text.lower()
            if json_captcha or html_captcha:
                raise HHCaptchaRequired(
                    str(kwargs.get("headers", {}).get("Referer") or response.url)
                )
        return response

    def get_latest_resume_hash(self) -> str:
        r = self.request("GET", "/applicant/resumes")
        r.raise_for_status()
        resume_hash = self.decode_embedded_json(r.text, "latestResumeHash")
        if not isinstance(resume_hash, str) or not re.fullmatch(
            r"[a-f0-9]+", resume_hash
        ):
            raise ValueError("latestResumeHash not found on page")
        return resume_hash

    def get_session(self) -> requests.Session:
        if not self.cookies_path.exists():
            raise FileNotFoundError(f"Cookie file not found: {self.cookies_path}")
        session = requests.Session()
        session.headers.update(
            {
                "User-Agent": self.USER_AGENT,
                "Accept-Language": self.ACCEPT_LANGUAGE_HEADER,
                "Accept": self.ACCEPT_HEADER,
            }
        )
        session.cookies = load_cookie_jar(  # pyright: ignore[reportAttributeAccessIssue]
            self.cookies_path
        )
        return session

    def reload_cookies(self) -> None:
        self.session.cookies = load_cookie_jar(  # pyright: ignore[reportAttributeAccessIssue]
            self.cookies_path
        )

    def save_cookies(self) -> None:
        if isinstance(self.session.cookies, http.cookiejar.MozillaCookieJar):
            self.session.cookies.save(ignore_discard=True, ignore_expires=True)

    def get_vacancy_tests(self, url: str) -> dict:
        response = self.request("GET", url)
        response.raise_for_status()
        return self.decode_embedded_json(response.text, "vacancyTests")

    def send_response(self, payload: dict, referer_url: str) -> dict:
        r = self.request(
            "POST",
            "/applicant/vacancy_response/popup",
            data=payload,
            headers={
                "Referer": referer_url,
                "X-Hhtmfrom": "vacancy",
                "X-Hhtmsource": "vacancy_response",
                "X-Requested-With": "XMLHttpRequest",
                "X-Xsrftoken": self.xsrf_token,
            },
        )
        logger.debug(
            "%d %s %s %r", r.status_code, r.request.method, r.request.url, payload
        )
        try:
            result = r.json()
        except requests.exceptions.JSONDecodeError as ex:
            r.raise_for_status()
            raise ValueError(
                f"HH вернул не JSON при отклике: HTTP {r.status_code}"
            ) from ex
        if (
            r.status_code == 403
            and isinstance(result, dict)
            and isinstance(result.get("hhcaptcha"), dict)
            and result["hhcaptcha"].get("isBot") is True
        ):
            raise HHCaptchaRequired(referer_url)
        r.raise_for_status()
        if not isinstance(result, dict):
            raise ValueError(
                f"HH вернул неожиданный ответ при отклике: {type(result).__name__}"
            )
        return result

    @staticmethod
    def response_succeeded(result: dict) -> bool:
        return result.get("success") in (True, "true", 1, "1")

    @staticmethod
    def response_error(result: dict) -> Any:
        for key in (
            "error",
            "errors",
            "errorCode",
            "code",
            "message",
            "description",
        ):
            if value := result.get(key):
                return value
        return None

    @classmethod
    def response_summary(cls, result: dict) -> dict:
        keys = (
            "success",
            "error",
            "errors",
            "errorCode",
            "code",
            "message",
            "description",
            "vacancy_id",
            "response_label",
        )
        return {key: result[key] for key in keys if key in result}

    def apply_vacancy(
        self, vacancy_id: int, referer_url: str, letter: str = ""
    ) -> dict:
        payload = {
            "_xsrf": self.xsrf_token,
            "vacancy_id": vacancy_id,
            "resume_hash": self.resume_id,
            "letter": letter,
            "ignore_postponed": "true",
        }
        return self.send_response(payload, referer_url)

    def apply_vacancy_with_test(self, vacancy_id: int, letter: str = "") -> dict:
        response_url = self.resolve_url(
            f"/applicant/vacancy_response?vacancyId={vacancy_id}&startedWithQuestion=false&hhtmFrom=vacancy"
        )
        tests_data = self.get_vacancy_tests(response_url)
        test_data = tests_data[str(vacancy_id)]
        logger.debug(test_data)

        payload = {
            "_xsrf": self.xsrf_token,
            "uidPk": test_data["uidPk"],
            "guid": test_data["guid"],
            "startTime": test_data["startTime"],
            "testRequired": test_data["required"],
            "vacancy_id": vacancy_id,
            "resume_hash": self.resume_id,
            "ignore_postponed": "true",
            "incomplete": "false",
            "lux": "true",
            "withoutTest": "no",
            "letter": letter,
        }

        for task in test_data.get("tasks", []):
            field_name = f"task_{task['id']}"
            solutions = task.get("candidateSolutions") or []
            if solutions:
                yes = next(filter(lambda v: v["text"].lower() == "да", solutions), None)
                payload[field_name] = (
                    yes["id"] if yes else solutions[len(solutions) // 2]["id"]
                )
            else:
                payload[f"{field_name}_text"] = "Да"

        return self.send_response(payload, response_url)

    def get_vacancies(self) -> Iterator[VacancyData]:
        total_responses = 0
        total_vacancies_count = 0

        for page in count():
            params = self.search_params | {"page": page}
            response = self.request("GET", "/search/vacancy", params=params)
            response.raise_for_status()

            vacancies = self.decode_embedded_json(response.text, "vacancies")
            logger.debug("Найдено вакансий %d на странице %d", len(vacancies), page + 1)

            if not vacancies:
                break

            total_vacancies_count += len(vacancies)
            total_responses += sum(v["totalResponsesCount"] for v in vacancies)

            logger.debug(
                "Среднее количество откликов на вакансии: %d",
                total_responses // total_vacancies_count,
            )

            yield from vacancies

            self.rand_delay(max_sec=5.0)

    def rand_delay(self, min_sec: float = 1.0, max_sec: float = 3.0) -> None:
        time.sleep(random.uniform(min_sec, max_sec))

    def apply_vacancies(self) -> None:
        try:
            for vacancy in self.get_vacancies():
                try:
                    vacancy_id = vacancy["vacancyId"]
                    vacancy_url = vacancy["links"]["desktop"]
                    vacancy_name = vacancy["name"]

                    if vacancy.get("userLabels"):
                        logger.debug("Пропускаем вакансию с откликом: %s", vacancy_url)
                        continue

                    if (
                        self.max_responses
                        and vacancy["totalResponsesCount"] > self.max_responses
                    ):
                        logger.debug(
                            "Вакансия имеет слишком много откликов: %s; %d > %d",
                            vacancy_url,
                            vacancy["totalResponsesCount"],
                            self.max_responses,
                        )

                        continue

                    is_letter_required = vacancy.get("@responseLetterRequired", False)

                    if is_letter_required and not self.letter_template:
                        logger.warning("Требуется письмо: %s", vacancy_url)
                        continue

                    letter = (
                        rand_text(self.letter_template).replace(
                            "%vacancyName%", vacancy_name
                        )
                        if (is_letter_required or self.force_letter)
                        and self.letter_template
                        else ""
                    )

                    logger.debug(
                        f"Пробуем откликнуться на вакансию {vacancy_name!r} ({vacancy_url}; откликов: {vacancy.get('totalResponsesCount', 0)})"
                    )

                    if self.dry_run:
                        # logger.debug(
                        #     "Пропускаем отклик на %s (%s), тк передан флаг --dry-run",
                        #     vacancy_url,
                        #     vacancy_name,
                        # )
                        continue

                    self.rand_delay(self.min_delay, self.max_delay)

                    if vacancy.get("userTestPresent"):
                        result = self.apply_vacancy_with_test(vacancy_id, letter=letter)
                    else:
                        result = self.apply_vacancy(
                            vacancy_id, vacancy_url, letter=letter
                        )

                    if err := self.response_error(result):
                        if err == "negotiations-limit-exceeded":
                            logger.info("Суточный лимит откликов исчерпан")
                            return

                        logger.error(f"{err}: {vacancy_url}")
                        continue

                    if self.response_succeeded(result):
                        self.db.save_application(vacancy)
                        logger.debug(
                            f"Отклик успешно отправлен: {vacancy_url} ({vacancy_name})"
                        )
                        print("Отклик отправлен", vacancy_url, vacancy_name)
                    else:
                        logger.error(
                            "HH отклонил отклик: %s (%s); ответ: %s",
                            vacancy_url,
                            vacancy_name,
                            self.response_summary(result),
                        )
                except HHCaptchaRequired as ex:
                    self.save_cookies()
                    if self.captcha_callback is None:
                        raise
                    self.captcha_callback(ex.url)
                    self.reload_cookies()
                    logger.info(
                        "Сессия обновлена после CAPTCHA; продолжаем со следующей вакансии"
                    )
                except Exception as ex:
                    logger.error(
                        f"Ошибка при обработке ID {vacancy.get('vacancyId')}: {ex}"
                    )

            logger.debug("Рассылка откликов завешена.")
            print("Завершили работу!")
        finally:
            self.save_cookies()


def configure_logging(log_path: Path, verbose: bool) -> None:
    log_path.parent.mkdir(parents=True, exist_ok=True)
    fh = logging.handlers.RotatingFileHandler(
        log_path,
        maxBytes=10 * 1024 * 1024,
        backupCount=1,
        encoding="utf-8",
    )
    fh.addFilter(AccountLogFilter())
    fh.setFormatter(
        logging.Formatter(
            "%(asctime)s - %(levelname)s - [%(account_id)s] %(message)s"
        )
    )
    logger.addHandler(fh)
    if verbose:
        logger.setLevel(logging.DEBUG)


def run_account(config: AccountConfig, interactive_captcha: bool) -> int:
    token = account_context.set(config.account_id)
    captcha_browser = CaptchaBrowser(
        config.account_id, config.browser_profile, config.cookies_path
    )

    def handle_captcha(url: str) -> None:
        captcha_browser.mark_required(url)
        if not interactive_captcha:
            raise HHCaptchaRequired(url)
        captcha_browser.solve(url)

    try:
        logger.info("Запуск аккаунта")
        while True:
            try:
                applier = HHAutoApplier(
                    search_url=config.search_url,
                    cookies_path=config.cookies_path,
                    db_path=config.database_path,
                    resume_id=config.resume_id,
                    letter_file=config.letter_file,
                    force_letter=config.force_letter,
                    max_responses=config.max_responses,
                    dry_run=config.dry_run,
                    min_delay=config.min_delay,
                    max_delay=config.max_delay,
                    captcha_callback=handle_captcha,
                )
                applier.apply_vacancies()
                return 0
            except HHCaptchaRequired as ex:
                captcha_browser.mark_required(ex.url)
                if interactive_captcha:
                    captcha_browser.solve(ex.url)
                    logger.info("Сессия обновлена; повторяем запуск аккаунта")
                    continue
                if config.account_id == "single":
                    logger.error(
                        "Аккаунт поставлен на паузу из-за CAPTCHA. Повторите "
                        "запуск в интерактивном терминале без --non-interactive."
                    )
                else:
                    logger.error(
                        "Аккаунт поставлен на паузу из-за CAPTCHA. Выполните "
                        "`python main.py --config accounts.json --solve-captcha %s`, "
                        "затем повторите запуск.",
                        config.account_id,
                    )
                return 2
    except FileNotFoundError as ex:
        if config.account_id == "single":
            logger.error(
                "%s. Для первичной авторизации используйте accounts.json и "
                "команду --solve-captcha либо положите cookies.txt вручную.",
                ex,
            )
        else:
            logger.error(
                "%s. Сначала откройте постоянный профиль командой "
                "`python main.py --config accounts.json --solve-captcha %s`.",
                ex,
                config.account_id,
            )
        return 1
    except Exception:
        logger.exception("Ошибка аккаунта")
        return 1
    finally:
        account_context.reset(token)


def main() -> int | None:
    parser = argparse.ArgumentParser(
        description="Автоматическая рассылка откликов на вакансии HH.ru"
    )
    parser.add_argument("-u", "--url", help="URL поискового запроса")
    parser.add_argument(
        "--config",
        type=Path,
        help="JSON-конфиг с несколькими аккаунтами",
    )
    parser.add_argument(
        "--account",
        action="append",
        help="Запустить только указанный id из --config (можно повторить)",
    )
    parser.add_argument(
        "--solve-captcha",
        metavar="ACCOUNT_ID",
        help="Открыть постоянный Chrome-профиль аккаунта и обновить cookies",
    )
    parser.add_argument(
        "--workers",
        type=int,
        help="Число одновременно работающих аккаунтов",
    )
    parser.add_argument(
        "--non-interactive",
        action="store_true",
        help="Не открывать браузер автоматически; записать CAPTCHA-состояние",
    )
    parser.add_argument(
        "-c",
        "--cookies",
        type=Path,
        default=CURDIR / "cookies.txt",
        help="Путь к cookies",
    )
    parser.add_argument(
        "--browser-profile",
        type=Path,
        default=CURDIR / ".browser-profile",
        help="Постоянный профиль Chrome для одного аккаунта",
    )
    parser.add_argument(
        "-d",
        "--database",
        type=Path,
        default=CURDIR / "applications.db",
        help="Путь к базе данных для сохранения откликов",
    )
    parser.add_argument(
        "-log",
        "--log-file",
        type=Path,
        help="Путь к общему файлу лога",
    )
    parser.add_argument(
        "-r", "--resume-id", help="ID резюме или будет использовано последнее"
    )
    parser.add_argument(
        "-l",
        "--letter-file",
        type=Path,
        default=CURDIR / "letter.txt",
        help="Путь к шаблону сопроводительного письма",
    )
    parser.add_argument(
        "-f",
        "--force-letter",
        action="store_true",
        help="Принудительная отправка письма",
    )
    parser.add_argument(
        "-mr",
        "--max-responses",
        type=int,
        help="Максимальное количества откликов для вакансии",
    )
    parser.add_argument(
        "-v",
        "--verbose",
        action="store_true",
        help="Подробное логирование",
    )
    parser.add_argument(
        "--dry-run", "-n", action="store_true", help="Не рассылать реальные отклики"
    )
    parser.add_argument(
        "--min-delay",
        type=float,
        default=30.0,
        help="Минимальная пауза между откликами в секундах (по умолчанию: 30)",
    )
    parser.add_argument(
        "--max-delay",
        type=float,
        default=60.0,
        help="Максимальная пауза между откликами в секундах (по умолчанию: 60)",
    )

    args = parser.parse_args()

    if args.min_delay < 0 or args.max_delay < args.min_delay:
        parser.error("Нужно 0 <= --min-delay <= --max-delay")

    if args.config:
        try:
            accounts, raw_config = load_accounts(args.config.resolve())
        except (OSError, ValueError, json.JSONDecodeError) as ex:
            parser.error(f"Не удалось прочитать --config: {ex}")

        log_path = args.log_file or resolve_config_path(
            raw_config.get("log_file"), args.config.resolve().parent
        ) or args.config.resolve().parent / "log.txt"
        configure_logging(log_path, args.verbose)

        if args.solve_captcha:
            selected = next(
                (a for a in accounts if a.account_id == args.solve_captcha), None
            )
            if selected is None:
                parser.error(f"Аккаунт {args.solve_captcha!r} не найден в конфиге")
            token = account_context.set(selected.account_id)
            try:
                CaptchaBrowser(
                    selected.account_id,
                    selected.browser_profile,
                    selected.cookies_path,
                ).solve()
                logger.info("Cookies обновлены; аккаунт готов к запуску")
                return 0
            except (OSError, RuntimeError, KeyboardInterrupt) as ex:
                logger.error("Не удалось обновить сессию: %s", ex)
                return 1
            finally:
                account_context.reset(token)

        if args.url:
            parser.error("--url нельзя использовать вместе с --config")
        requested = set(args.account or [])
        missing = requested - {a.account_id for a in accounts}
        if missing:
            parser.error(f"Аккаунты не найдены в конфиге: {', '.join(sorted(missing))}")
        accounts = [
            a
            for a in accounts
            if a.enabled and (not requested or a.account_id in requested)
        ]
        if args.dry_run:
            accounts = [replace(a, dry_run=True) for a in accounts]
        if not accounts:
            parser.error("Нет включённых аккаунтов для запуска")

        workers = args.workers or int(raw_config.get("workers", min(2, len(accounts))))
        if workers < 1:
            parser.error("--workers должен быть не меньше 1")
        interactive = sys.stdin.isatty() and not args.non_interactive
        results: list[int] = []
        try:
            with ThreadPoolExecutor(max_workers=min(workers, len(accounts))) as pool:
                futures = {
                    pool.submit(run_account, account, interactive): account.account_id
                    for account in accounts
                }
                for future in as_completed(futures):
                    results.append(future.result())
        except KeyboardInterrupt:
            logger.warning("Остановлено пользователем")
            return 130
        return max(results, default=0)

    if args.solve_captcha:
        parser.error("--solve-captcha требует --config")
    if not args.url:
        parser.error("Укажите --url для одного аккаунта или --config для нескольких")

    configure_logging(args.log_file or CURDIR / "log.txt", args.verbose)
    single_config = AccountConfig(
        account_id="single",
        search_url=args.url,
        cookies_path=args.cookies,
        browser_profile=args.browser_profile,
        database_path=args.database,
        letter_file=args.letter_file,
        resume_id=args.resume_id,
        force_letter=args.force_letter,
        max_responses=args.max_responses,
        dry_run=args.dry_run,
        min_delay=args.min_delay,
        max_delay=args.max_delay,
    )
    try:
        return run_account(
            single_config,
            interactive_captcha=sys.stdin.isatty() and not args.non_interactive,
        )
    except KeyboardInterrupt:
        logger.warning("Остановлено пользователем")
        return 130


if __name__ == "__main__":
    sys.exit(main())
