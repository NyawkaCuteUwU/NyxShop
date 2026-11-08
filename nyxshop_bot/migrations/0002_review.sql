-- ============================================================
-- 0002: таблицы, которые раньше создавались прямо в коде, и
-- индексы под горячие запросы бота.
--
-- `ensure_schema()` в `services/executors.rs` строил эти две таблицы
-- «по месту» и кешировал факт в атомарном флаге: база, разобранная с нуля
-- админом, получала схему только после первого обращения к анкете. Схема
-- обязана жить в миграциях — иначе проверка «что в базе есть на самом деле»
-- невозможна, а код и база расходятся молча.
-- ============================================================

CREATE TABLE IF NOT EXISTS executor_application_answers (
    application_id INTEGER PRIMARY KEY REFERENCES executor_applications(id),
    answers TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now'))
);

CREATE TABLE IF NOT EXISTS rating_purchases (
    external_id TEXT PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES users(id),
    points INTEGER NOT NULL,
    status TEXT NOT NULL DEFAULT 'created',
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now'))
);
CREATE INDEX IF NOT EXISTS ix_rating_purchases_user_id ON rating_purchases(user_id);
CREATE INDEX IF NOT EXISTS ix_rating_purchases_status ON rating_purchases(status);

-- Промокод ищут как `UPPER(code) = ?`, чтобы «nyawka» и «NYAWKA» были одним
-- кодом. Обычный индекс по `code` такому запросу не помогает — нужен индекс
-- по тому же выражению, что стоит в условии.
CREATE INDEX IF NOT EXISTS ix_promo_codes_upper ON promo_codes(UPPER(code));

-- Очередь исполнителей и watchdog'и (`tasks.rs`) выбирают заказы парой
-- «статус + протечка времени». По одному индексу SQLite сначала фильтрует по
-- статусу, а updated_at дочитывает из строки; на полной базе это лишние
-- прочитанные страницы.
CREATE INDEX IF NOT EXISTS ix_orders_status_updated ON orders(status, updated_at);
CREATE INDEX IF NOT EXISTS ix_orders_kind_status ON orders(kind, status);

-- Покупка рейтинга проверяет лимит активных заказов исполнителя.
CREATE INDEX IF NOT EXISTS ix_orders_executor_status ON orders(executor_id, status);

-- Переписка тикета читается пачкой последних N сообщений — индекса у неё не
-- было вовсе, и каждый экран поддержки сканировал таблицу целиком.
CREATE INDEX IF NOT EXISTS ix_support_messages_ticket ON support_messages(ticket_id, id);

-- Режимы ввода протухают по времени; чистка идёт раз в тик watchdog'а.
CREATE INDEX IF NOT EXISTS ix_fsm_states_updated ON fsm_states(updated_at);
