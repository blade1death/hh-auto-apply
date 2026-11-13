import http.cookiejar
import json
import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

import requests

import main as app
from main import (
    AccountConfig,
    CaptchaBrowser,
    HHAutoApplier,
    HHCaptchaRequired,
    load_accounts,
)


class AccountConfigTests(unittest.TestCase):
    def test_accounts_get_isolated_default_state_paths(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir).resolve()
            config_path = root / "accounts.json"
            config_path.write_text(
                json.dumps(
                    {
                        "defaults": {"letter_file": "letter.txt"},
                        "accounts": [
                            {
                                "id": "first",
                                "search_url": "https://hh.ru/search/vacancy?text=one",
                            },
                            {
                                "id": "second",
                                "search_url": "https://hh.ru/search/vacancy?text=two",
                            },
                        ],
                    }
                ),
                encoding="utf-8",
            )

            accounts, _ = load_accounts(config_path)

            self.assertEqual([a.account_id for a in accounts], ["first", "second"])
            self.assertEqual(
                accounts[0].cookies_path, root / "accounts/first/cookies.txt"
            )
            self.assertEqual(
                accounts[1].cookies_path, root / "accounts/second/cookies.txt"
            )
            self.assertNotEqual(accounts[0].database_path, accounts[1].database_path)
            self.assertEqual(accounts[0].letter_file, root / "letter.txt")

    def test_duplicate_account_ids_are_rejected(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            config_path = Path(temp_dir) / "accounts.json"
            config_path.write_text(
                json.dumps(
                    {
                        "accounts": [
                            {"id": "same", "search_url": "https://hh.ru/?a=1"},
                            {"id": "same", "search_url": "https://hh.ru/?a=2"},
                        ]
                    }
                ),
                encoding="utf-8",
            )

            with self.assertRaisesRegex(ValueError, "Повторяющийся id"):
                load_accounts(config_path)


class CookieSyncTests(unittest.TestCase):
    def test_browser_cookies_replace_cookie_jar(self):
        jar = http.cookiejar.CookieJar()

        CaptchaBrowser._replace_jar_cookies(
            jar,
            [
                {
                    "name": "hhtoken",
                    "value": "new-value",
                    "domain": ".hh.ru",
                    "path": "/",
                    "secure": True,
                    "httpOnly": True,
                    "sameSite": "Lax",
                    "expires": -1,
                }
            ],
        )

        cookie = next(iter(jar))
        self.assertEqual(cookie.name, "hhtoken")
        self.assertEqual(cookie.value, "new-value")
        self.assertIsNone(cookie.expires)
        self.assertTrue(cookie.discard)

    def test_active_browser_profile_pid_is_detected(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            profile = Path(temp_dir) / "profile"
            profile.mkdir()
            (profile / "SingletonLock").symlink_to(
                f"test-host-{os.getpid()}"
            )
            browser = CaptchaBrowser(
                "account-2", profile, Path(temp_dir) / "cookies.txt"
            )

            self.assertEqual(browser.active_profile_pid(), os.getpid())


class MultiAccountRunnerTests(unittest.TestCase):
    def test_main_submits_both_enabled_accounts(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir).resolve()
            accounts = [
                AccountConfig(
                    account_id=account_id,
                    search_url=f"https://hh.ru/search/vacancy?text={account_id}",
                    cookies_path=root / account_id / "cookies.txt",
                    browser_profile=root / account_id / "profile",
                    database_path=root / account_id / "applications.db",
                    letter_file=None,
                )
                for account_id in ("first", "second")
            ]
            config_path = root / "accounts.json"

            with (
                patch.object(app, "load_accounts", return_value=(accounts, {"workers": 2})),
                patch.object(app, "configure_logging"),
                patch.object(app, "run_account", return_value=0) as run_account,
                patch(
                    "sys.argv",
                    [
                        "main.py",
                        "--config",
                        str(config_path),
                        "--non-interactive",
                        "--dry-run",
                    ],
                ),
            ):
                result = app.main()

            self.assertEqual(result, 0)
            self.assertEqual(run_account.call_count, 2)
            self.assertEqual(
                {call.args[0].account_id for call in run_account.call_args_list},
                {"first", "second"},
            )
            self.assertTrue(
                all(call.args[0].dry_run for call in run_account.call_args_list)
            )


class CaptchaDetectionTests(unittest.TestCase):
    def test_request_raises_for_hh_captcha_response(self):
        response = requests.Response()
        response.status_code = 403
        response.url = "https://hh.ru/applicant/resumes"
        response._content = json.dumps(
            {"hhcaptcha": {"isBot": True}}
        ).encode("utf-8")
        response.headers["Content-Type"] = "application/json"

        applier = object.__new__(HHAutoApplier)
        applier.base_url = "https://hh.ru"
        applier.session = Mock()
        applier.session.request.return_value = response

        with self.assertRaises(HHCaptchaRequired) as raised:
            applier.request("GET", "/applicant/resumes")

        self.assertEqual(raised.exception.url, response.url)

    def test_account_continues_after_interactive_captcha_handoff(self):
        first_url = "https://hh.ru/vacancy/1"
        second_url = "https://hh.ru/vacancy/2"
        vacancies = [
            {
                "vacancyId": 1,
                "name": "First",
                "links": {"desktop": first_url},
                "totalResponsesCount": 0,
                "userLabels": [],
                "@responseLetterRequired": False,
                "userTestPresent": False,
            },
            {
                "vacancyId": 2,
                "name": "Second",
                "links": {"desktop": second_url},
                "totalResponsesCount": 0,
                "userLabels": [],
                "@responseLetterRequired": False,
                "userTestPresent": False,
            },
        ]
        applier = object.__new__(HHAutoApplier)
        applier.get_vacancies = Mock(return_value=iter(vacancies))
        applier.max_responses = None
        applier.letter_template = None
        applier.force_letter = False
        applier.dry_run = False
        applier.min_delay = 0
        applier.max_delay = 0
        applier.rand_delay = Mock()
        applier.apply_vacancy = Mock(
            side_effect=[HHCaptchaRequired(first_url), {"success": True}]
        )
        applier.captcha_callback = Mock()
        applier.save_cookies = Mock()
        applier.reload_cookies = Mock()
        applier.db = Mock()

        applier.apply_vacancies()

        applier.captcha_callback.assert_called_once_with(first_url)
        applier.reload_cookies.assert_called_once_with()
        self.assertEqual(applier.apply_vacancy.call_count, 2)
        applier.db.save_application.assert_called_once_with(vacancies[1])


if __name__ == "__main__":
    unittest.main()
