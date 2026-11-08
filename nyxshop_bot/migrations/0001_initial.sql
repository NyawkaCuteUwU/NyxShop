-- NyxShop v2.0 — начальная схема (SQLite)
--
-- Отступление от ТЗ §2.2 (изначально требовался только PostgreSQL) принято
-- сознательно 2026-11-03: один процесс, один файл БД, без внешнего сервера.
--
-- Денег во float здесь нет нигде (ТЗ §6 соблюдается по смыслу):
--   * суммы NUMERIC(12,2) -> INTEGER центов (x100, точная целочисленная арифметика)
--   * проценты NUMERIC(5,2) -> INTEGER базисных пунктов (x100)
-- SQLite не поддерживает произвольную десятичную арифметику, а NUMERIC-аффинити
-- молча превращает дробь в IEEE-754, поэтому целые единицы хранения — единственный
-- способ оставить SUM() и балансы точными.
--
-- Имена колонок оставлены как в PostgreSQL-версии: запросы в коде собираются
-- строкой и компилятором не проверяются, поэтому молча переименовывать колонку
-- значит получить ColumnNotFound уже в проде. Единица измерения меняется внутри,
-- а не в именах.
--
-- Даты: TEXT в формате ISO-8601 UTC (YYYY-MM-DDTHH:MM:SSZ).
-- JSON: TEXT (sqlx прокидывает serde_json::Value как TEXT).
-- Бинарник файла аккаунта: BLOB.
-- BOOLEAN: INTEGER 0/1.

-- users
CREATE TABLE IF NOT EXISTS users (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    tg_id BIGINT NOT NULL UNIQUE,
    username TEXT,
    first_name TEXT,
    last_name TEXT,
    is_executor BOOLEAN NOT NULL DEFAULT 0,
    is_admin BOOLEAN NOT NULL DEFAULT 0,
    is_blocked BOOLEAN NOT NULL DEFAULT 0,
    executor_alias TEXT UNIQUE,
    balance_buyer INTEGER NOT NULL DEFAULT 0,
    balance_executor INTEGER NOT NULL DEFAULT 0,
    rating_points INTEGER NOT NULL DEFAULT 0,
    executor_cooldown_until TEXT,
    welcome_promo_issued BOOLEAN NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now'))
);
CREATE INDEX IF NOT EXISTS ix_users_tg_id ON users(tg_id);

-- executor_applications
CREATE TABLE IF NOT EXISTS executor_applications (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id INTEGER NOT NULL REFERENCES users(id),
    status TEXT NOT NULL DEFAULT 'pending',
    admin_id INTEGER REFERENCES users(id),
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now')),
    resolved_at TEXT
);
CREATE INDEX IF NOT EXISTS ix_executor_applications_user_id ON executor_applications(user_id);

-- categories
CREATE TABLE IF NOT EXISTS categories (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    parent_id INTEGER REFERENCES categories(id),
    title TEXT NOT NULL,
    description TEXT,
    cat_type TEXT NOT NULL,
    service_fee_percent INTEGER,
    forum_chat_id BIGINT,
    forum_topic_id INTEGER,
    is_active BOOLEAN NOT NULL DEFAULT 1,
    sort_order INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now'))
);
CREATE INDEX IF NOT EXISTS ix_categories_parent_id ON categories(parent_id);

-- products
CREATE TABLE IF NOT EXISTS products (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    category_id INTEGER NOT NULL REFERENCES categories(id),
    title TEXT NOT NULL,
    description TEXT,
    price INTEGER,
    service_fee_percent INTEGER,
    kind TEXT NOT NULL,
    bulk_tiers TEXT,
    is_active BOOLEAN NOT NULL DEFAULT 1,
    sort_order INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now'))
);
CREATE INDEX IF NOT EXISTS ix_products_category_id ON products(category_id);

-- files — сам файл аккаунта плюс то, что известно о нём после валидации.
-- meta хранит распознанный формат, чтобы бот решал: можно ли держать сессию
-- на своей стороне, или выдача идёт чисто файлом. {"kind","dc_id","phone","api_id"}
CREATE TABLE IF NOT EXISTS files (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    filename TEXT NOT NULL,
    size_bytes BIGINT NOT NULL,
    sha256 TEXT NOT NULL UNIQUE,
    content BLOB NOT NULL,
    is_encrypted BOOLEAN NOT NULL DEFAULT 1,
    meta TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now'))
);

-- batches
CREATE TABLE IF NOT EXISTS batches (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    admin_id INTEGER NOT NULL REFERENCES users(id),
    item_count INTEGER NOT NULL DEFAULT 0,
    status TEXT NOT NULL DEFAULT 'unlabeled',
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now')),
    labeled_at TEXT
);

-- promo_codes
-- discount_value: единица зависит от discount_type — 'percent' в базисных пунктах
-- (x100), фиксированная скидка в центах (x100).
CREATE TABLE IF NOT EXISTS promo_codes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    code TEXT NOT NULL UNIQUE,
    discount_type TEXT NOT NULL,
    discount_value INTEGER NOT NULL,
    scope TEXT NOT NULL DEFAULT 'global',
    category_id INTEGER REFERENCES categories(id),
    product_id INTEGER REFERENCES products(id),
    max_uses INTEGER,
    used_count INTEGER NOT NULL DEFAULT 0,
    valid_until TEXT,
    is_active BOOLEAN NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now'))
);

-- orders
CREATE TABLE IF NOT EXISTS orders (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    buyer_id INTEGER NOT NULL REFERENCES users(id),
    product_id INTEGER NOT NULL REFERENCES products(id),
    kind TEXT NOT NULL,
    status TEXT NOT NULL,
    quantity INTEGER NOT NULL DEFAULT 1,
    price INTEGER NOT NULL,
    base_price INTEGER,
    discount_amount INTEGER NOT NULL DEFAULT 0,
    promo_code_id INTEGER REFERENCES promo_codes(id),
    fee_percent INTEGER NOT NULL,
    fee_amount INTEGER NOT NULL,
    executor_amount INTEGER NOT NULL,
    executor_id INTEGER REFERENCES users(id),
    phone_number TEXT,
    sim_order_id TEXT,
    sim_attempts INTEGER NOT NULL DEFAULT 0,
    code_delivered_at TEXT,
    code_text TEXT,
    sim_meta TEXT,
    forum_chat_id BIGINT,
    forum_topic_id INTEGER,
    forum_message_id INTEGER,
    cancel_initiator TEXT,
    last_executor_activity_at TEXT,
    meta TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now')),
    paid_at TEXT,
    taken_at TEXT,
    completed_at TEXT,
    cancelled_at TEXT
);
CREATE INDEX IF NOT EXISTS ix_orders_buyer_id ON orders(buyer_id);
CREATE INDEX IF NOT EXISTS ix_orders_product_id ON orders(product_id);
CREATE INDEX IF NOT EXISTS ix_orders_executor_id ON orders(executor_id);
CREATE INDEX IF NOT EXISTS ix_orders_status ON orders(status);

-- product_items — единица товара (= один аккаунт/файл) и его гарантия.
-- warranty_expires_at: окно доступа через бота (по умолчанию 7 дней, срок в settings).
-- session_resets: сколько раз сбросили сессию; после первого сброса гарантия исчерпана.
-- session_kind: 'telethon' | 'pyrogram' | 'tdata' | 'phone_code' | 'zip' | 'unknown'.
CREATE TABLE IF NOT EXISTS product_items (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    product_id INTEGER REFERENCES products(id),
    batch_id INTEGER NOT NULL REFERENCES batches(id),
    file_id INTEGER NOT NULL REFERENCES files(id),
    status TEXT NOT NULL DEFAULT 'available',
    order_id INTEGER REFERENCES orders(id),
    session_kind TEXT NOT NULL DEFAULT 'unknown',
    warranty_expires_at TEXT,
    session_resets INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now')),
    sold_at TEXT
);
CREATE INDEX IF NOT EXISTS ix_product_items_product_id ON product_items(product_id);
CREATE INDEX IF NOT EXISTS ix_product_items_batch_id ON product_items(batch_id);
CREATE INDEX IF NOT EXISTS ix_product_items_status ON product_items(status);
CREATE INDEX IF NOT EXISTS ix_product_items_order_id ON product_items(order_id);

-- order_messages
CREATE TABLE IF NOT EXISTS order_messages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    order_id INTEGER NOT NULL REFERENCES orders(id),
    sender_role TEXT NOT NULL,
    content_type TEXT NOT NULL,
    text TEXT,
    tg_file_id TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now'))
);
CREATE INDEX IF NOT EXISTS ix_order_messages_order_id ON order_messages(order_id);
CREATE INDEX IF NOT EXISTS ix_order_messages_created_at ON order_messages(created_at);

-- invoices (pay_url вшит сюда вместо старой миграции 0002 — SQLite не умеет
-- ALTER TABLE ADD COLUMN IF NOT EXISTS)
CREATE TABLE IF NOT EXISTS invoices (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    external_id TEXT NOT NULL UNIQUE,
    purpose TEXT NOT NULL,
    order_id INTEGER REFERENCES orders(id),
    user_id INTEGER NOT NULL REFERENCES users(id),
    amount INTEGER NOT NULL,
    asset TEXT NOT NULL DEFAULT 'USDT',
    status TEXT NOT NULL DEFAULT 'created',
    pay_url TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now')),
    paid_at TEXT
);
CREATE INDEX IF NOT EXISTS ix_invoices_order_id ON invoices(order_id);
CREATE INDEX IF NOT EXISTS ix_invoices_user_id ON invoices(user_id);
CREATE INDEX IF NOT EXISTS ix_invoices_status ON invoices(status);

-- transactions
CREATE TABLE IF NOT EXISTS transactions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id INTEGER NOT NULL REFERENCES users(id),
    order_id INTEGER REFERENCES orders(id),
    invoice_id INTEGER REFERENCES invoices(id),
    type TEXT NOT NULL,
    amount INTEGER NOT NULL,
    balance_after INTEGER NOT NULL,
    meta TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now')),
    CONSTRAINT uq_invoice_type UNIQUE (invoice_id, type)
);
CREATE INDEX IF NOT EXISTS ix_transactions_user_id ON transactions(user_id);
CREATE INDEX IF NOT EXISTS ix_transactions_order_id ON transactions(order_id);
CREATE INDEX IF NOT EXISTS ix_transactions_type ON transactions(type);

-- withdrawals
CREATE TABLE IF NOT EXISTS withdrawals (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    executor_id INTEGER NOT NULL REFERENCES users(id),
    amount INTEGER NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    admin_id INTEGER REFERENCES users(id),
    note TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now')),
    resolved_at TEXT
);
CREATE INDEX IF NOT EXISTS ix_withdrawals_executor_id ON withdrawals(executor_id);
CREATE INDEX IF NOT EXISTS ix_withdrawals_status ON withdrawals(status);

-- arbitrations
CREATE TABLE IF NOT EXISTS arbitrations (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    order_id INTEGER NOT NULL REFERENCES orders(id),
    opened_by TEXT NOT NULL,
    reason TEXT,
    status TEXT NOT NULL DEFAULT 'open',
    taken_by_admin_id INTEGER REFERENCES users(id),
    refund_to_buyer INTEGER,
    payout_to_executor INTEGER,
    resolution_note TEXT,
    resolved_by INTEGER REFERENCES users(id),
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now')),
    resolved_at TEXT,
    logs_sent_at TEXT
);
CREATE INDEX IF NOT EXISTS ix_arbitrations_order_id ON arbitrations(order_id);
CREATE INDEX IF NOT EXISTS ix_arbitrations_status ON arbitrations(status);

-- notify_subscriptions
CREATE TABLE IF NOT EXISTS notify_subscriptions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id INTEGER NOT NULL REFERENCES users(id),
    product_id INTEGER NOT NULL REFERENCES products(id),
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now')),
    CONSTRAINT uq_user_product UNIQUE (user_id, product_id)
);
CREATE INDEX IF NOT EXISTS ix_notify_subscriptions_user_id ON notify_subscriptions(user_id);
CREATE INDEX IF NOT EXISTS ix_notify_subscriptions_product_id ON notify_subscriptions(product_id);

-- admin_actions
CREATE TABLE IF NOT EXISTS admin_actions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    admin_id INTEGER NOT NULL REFERENCES users(id),
    action TEXT NOT NULL,
    entity_type TEXT,
    entity_id BIGINT,
    details TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now'))
);
CREATE INDEX IF NOT EXISTS ix_admin_actions_admin_id ON admin_actions(admin_id);

-- support_tickets
CREATE TABLE IF NOT EXISTS support_tickets (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id INTEGER NOT NULL REFERENCES users(id),
    status TEXT NOT NULL DEFAULT 'open',
    admin_id INTEGER REFERENCES users(id),
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now')),
    closed_at TEXT,
    order_id INTEGER REFERENCES orders(id)
);
CREATE INDEX IF NOT EXISTS ix_support_tickets_user_id ON support_tickets(user_id);
CREATE INDEX IF NOT EXISTS ix_support_tickets_status ON support_tickets(status);

-- support_messages
CREATE TABLE IF NOT EXISTS support_messages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    ticket_id INTEGER NOT NULL REFERENCES support_tickets(id),
    sender_role TEXT NOT NULL,
    content_type TEXT NOT NULL,
    text TEXT,
    tg_file_id TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now'))
);
CREATE INDEX IF NOT EXISTS ix_support_messages_ticket_id ON support_messages(ticket_id);

-- fsm_states
CREATE TABLE IF NOT EXISTS fsm_states (
    user_id BIGINT NOT NULL,
    key TEXT NOT NULL,
    state TEXT,
    data TEXT,
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now')),
    PRIMARY KEY (user_id, key)
);

-- settings — тексты интерфейса и параметры, правятся из админки без деплоя.
CREATE TABLE IF NOT EXISTS settings (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL,
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now'))
);
