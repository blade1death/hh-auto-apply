# HH Auto Apply

Инструмент запускает независимые поиски и отклики для нескольких аккаунтов
HeadHunter. У каждого аккаунта свои фильтры, cookies, база откликов и постоянный
профиль Chrome.

CAPTCHA не обходится автоматически. Когда HH запрашивает проверку, скрипт
открывает нужную вакансию в обычном Chrome. После ручного прохождения обновлённая
сессия автоматически сохраняется в cookie-файл — повторно экспортировать cookies
через расширение не нужно.

## Установка

```bash
python3 -m venv .venv
source .venv/bin/activate
pip install -r requirements.txt
```

Скрипт сначала пробует установленный Google Chrome. Если Chrome отсутствует,
установите браузер Playwright:

```bash
python -m playwright install chromium
```

## Два аккаунта

1. Создайте рабочий конфиг:

   ```bash
   cp accounts.example.json accounts.json
   ```

2. В `accounts.json` замените `search_url` для каждого аккаунта на URL его
   поиска из HH. Значения из `defaults` можно переопределить внутри конкретного
   аккаунта.

3. Один раз авторизуйте каждый изолированный профиль:

   ```bash
   python main.py --config accounts.json --solve-captcha account-1
   python main.py --config accounts.json --solve-captcha account-2
   ```

   В открывшемся Chrome войдите именно в нужный аккаунт HH и после загрузки
   страницы нажмите Enter в терминале. Файлы сессий появятся в
   `accounts/<id>/cookies.txt`, а постоянные профили — в
   `accounts/<id>/browser-profile/`.

4. Запустите оба аккаунта:

   ```bash
   python main.py --config accounts.json -v
   ```

По умолчанию два аккаунта работают параллельно (`workers: 2`), но лимиты и
задержки применяются отдельно к каждому. Запуск только одного аккаунта:

```bash
python main.py --config accounts.json --account account-2
```

Пример полной секции аккаунта:

```json
{
  "id": "account-1",
  "enabled": true,
  "search_url": "https://hh.ru/search/vacancy?...",
  "cookies": "accounts/account-1/cookies.txt",
  "browser_profile": "accounts/account-1/browser-profile",
  "database": "accounts/account-1/applications.db",
  "letter_file": "letter.txt",
  "resume_id": null,
  "force_letter": false,
  "max_responses": null,
  "min_delay": 30,
  "max_delay": 60,
  "dry_run": false
}
```

Относительные пути считаются от каталога `accounts.json`. Если `cookies`,
`browser_profile` и `database` не заданы, для каждого аккаунта автоматически
используется отдельный каталог `accounts/<id>/`.

## Работа с CAPTCHA

В интерактивном терминале браузер открывается автоматически. Нажмите
«Откликнуться», пройдите проверку, дождитесь подтверждения HH, затем вернитесь в
терминал и нажмите Enter. Скрипт синхронизирует cookies и продолжит со следующей
вакансии. Вакансия, на которой появилась CAPTCHA, повторно не отправляется,
поскольку отклик завершается вручную в браузере.

При фоновом запуске используйте `--non-interactive`. Аккаунт с CAPTCHA будет
поставлен на паузу, а остальные продолжат работу. Для него появится файл
`accounts/<id>/captcha-required.json`. Разблокировка:

```bash
python main.py --config accounts.json --solve-captcha account-1
```

После ручной проверки повторите обычный запуск. Повторный экспорт cookies не
нужен.

## Один аккаунт без конфига

Старый режим сохранён:

```bash
python main.py -u 'URL_ПОИСКА'
```

Он использует `cookies.txt`, `applications.db`, `letter.txt` и постоянный
профиль `.browser-profile` в каталоге проекта.

Полезные параметры:

```text
--dry-run                 не отправлять отклики
--min-delay 30            минимальная пауза между откликами
--max-delay 60            максимальная пауза между откликами
--max-responses 500       пропускать вакансии с большим числом откликов
--resume-id HASH          выбрать резюме явно
--non-interactive         не открывать Chrome при CAPTCHA
```

## Сопроводительные письма

Текст берётся из `letter.txt`. Поддерживаются варианты `{фраза1|фраза2}` и
переменная `%vacancyName%`.

```text
{Здравствуйте|Добрый день}! Меня заинтересовала вакансия %vacancyName%.
```

## Docker

Скопируйте `.env.example` в `.env`, укажите `HH_CONFIG` и расписание, затем:

```bash
docker-compose up -d --build
docker-compose logs -f hh-app
```

Docker запускает скрипт в неинтерактивном режиме. CAPTCHA решается локальной
командой `--solve-captcha`; обновлённый cookie-файл доступен контейнеру через
смонтированный каталог проекта.
