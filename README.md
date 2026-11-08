# NyxShop v2 — магазин в Telegram

Бот на **Rust** (teloxide + axum + sqlx) и **Telegram Mini App**
(React + TypeScript + Vite + Tailwind) живут в одном процессе: бот обслуживает
чат, axum отдаёт REST API и собранный фронтенд с того же порта.

**Три раздела в Mini App:**
- **Магазин** — каталог, поиск, хиты, выбор количества с оптовыми ценами.
  Товары «через исполнителя» помечаются «под заказ» и покупаются без склада.
- **Заказы** — история, оплата и отмена неоплаченных.
- **Профиль** — аватар и имя из Telegram, баланс, пополнение через CryptoBot,
  история операций, вход в админку.

**Бэкенд (`nyxshop_bot/`):**
- teloxide — бот (polling), кнопка меню «Магазин» ставится сама при `WEBAPP_URL`
- axum — REST API для Mini App и раздача `frontend/dist` (SPA fallback)
- sqlx — **SQLite** (WAL), миграции применяются при старте
- валидация `initData` (HMAC-SHA-256) на каждом запросе — без подписи 401
- Crypto Pay: подтверждение оплат **поллингом** `getInvoices`, не вебхуком;
  зачисление идемпотентно
- деньги внутри — целые центы (`i64`), API отдаёт строки в долларах (`"12.50"`)

**Админка:** Профиль → «Админ-панель». Пускает только `ADMIN_IDS`
и только с паролем `ADMIN_PASSWORD`; пароль проверяется на **каждом** запросе
к админ-API (заголовок `X-Admin-Password`), не только при входе.

## Структура

```
Cargo.toml        workspace: единственный участник — nyxshop_bot
Cargo.lock        общий лок сборки (других локов быть не должно)
Dockerfile        сборка под bothost.ru (контекст — корень репозитория)
nyxshop_bot/      бот + HTTP-сервер Mini App
  src/web/        axum: router, initData-auth, REST API
  src/services/   заказы, платежи, склад, исполнители, поддержка…
  migrations/     схема SQLite (применяется автоматически)
frontend/         Mini App
  src/pages/      ShopPage, OrdersPage, ProfilePage, AdminSection
  src/components/ UI-кит: Button, PurchaseSheet, StatusPill…
```

## Запуск локально

Нужны Rust 1.98+, Node 20+. PostgreSQL не нужен — база SQLite создаётся сама.

```bash
cp nyxshop_bot/.env.example nyxshop_bot/.env   # заполнить BOT_TOKEN и токены

cd frontend && npm install && npm run build    # собрать Mini App в dist/

# из корня репозитория:
WEBAPP_DIR=frontend/dist cargo run -p nyxshop_bot
# бот + API + раздача фронта на :8080 (PORT меняет порт)
```

Для разработки фронта `npm run dev` (:5173) проксирует `/api` на :8080.
Без Telegram интерфейс открывается через mock: `sessionStorage["tgmock"]`
с подписанным initData (генерирует тест `web::browser`, см. ниже).

Тесты: `cargo test --offline`. Браузерный стенд с тестовыми данными:
`cargo test web::browser -- --ignored --nocapture` — поднимает сервер на
:8099 и печатает готовый initData для mock-режима.

## Деплой на bothost.ru

Один слот: бот и Mini App в одном контейнере, SQLite на томе `/app/data`.

```bash
# Dockerfile и контекст сборки — корень репозитория:
docker build .
```

Образ многостадийный: Node собирает `frontend/dist`, Rust собирает бинарник,
в рантайме — `debian:bookworm-slim`, фронт лежит в `/opt/nyxshop/webapp`
(`WEBAPP_DIR` уже задан в образе), данные — в `/app/data`.

В переменных панели/`.env`: `BOT_TOKEN`, `ADMIN_IDS`, `ADMIN_PASSWORD`,
`CRYPTOPAY_API_TOKEN`, `FILE_ENCRYPTION_KEY` (32 байта base64:
`openssl rand -base64 32`), `DATABASE_URL=sqlite:///app/data/nyxshop.db?mode=rwc`,
`WEBAPP_URL=https://<домен слота>` (HTTPS обязателен — кнопка меню ставится
при старте сама). Переменные панели перекрывают `.env`.

Важно: SQLite + авто-скейлинг на Pro несовместимы — держать **один инстанс**.

## Mini App в Telegram

1. `@BotFather` → создай бота (`/newbot`), токен — в `BOT_TOKEN`.
2. Задеплой контейнер, получи публичный **HTTPS**-адрес слота и пропиши его
   в `WEBAPP_URL`. При старте бот сам ставит кнопку меню «Магазин»
   (`setChatMenuButton`); по http Telegram кнопку не покажет.
3. Хочешь прямую ссылку вида `t.me/<бот>/app` — в BotFather `/newapp`,
   выбери бота и укажи тот же HTTPS-адрес (Main Mini App).
4. Открой бота в Telegram → кнопка «Магазин» слева от поля ввода.
   Каждый запрос API подписан `initData`, сервер проверяет HMAC — левый
   браузер без Telegram получит 401.

Для бесплатных тестов оплаты: токен от `@CryptoTestnetBot` и
`CRYPTOPAY_API_URL=https://testnet-pay.crypt.bot/api` (деньги игрушечные).

## Оплата

Crypto Pay API (@CryptoBot), USDT. Поток: заказ → `createInvoice` →
пользователь платит в CryptoBot → бот опрашивает `getInvoices` → заказ завершается,
товар выдаётся. Повторное подтверждение ничего не ломает — зачисление
идемпотентно.

## Безопасность

- Каждый API-запрос несёт подписанный `initData`; сервер проверяет HMAC
  и срок `auth_date`, сам апсертит пользователя. Без подписи — 401.
- Пароль админки — в `.env`, сравнение по sha256-дайджестам; требуется
  на каждом админ-запросе.
- Деньги только целые центы, никаких float; баланс меняется в одной
  транзакции с записью в `transactions`.
- Файлы аккаунтов шифруются на покое (AES-GCM, `FILE_ENCRYPTION_KEY`).