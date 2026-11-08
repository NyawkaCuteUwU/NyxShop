//! Настройки сервиса: значения и тексты интерфейса.
//!
//! Ключи и их смысл перенесены из Python-версии один в один, чтобы правки из
//! админки (`⚙️ Настройки`) и готовящиеся тексты не разъезжались.
//!
//! Про единицы. Денег во float здесь нет: суммы по-прежнему целые центы,
//! проценты — базисные пункты. Значения в БД лежат JSON'ом, десятичные —
//! строками ("20.00"), проценты читаются через `percent_bp`, суммы через `cents`.
//! Курсы валют в `sim_fx` тоже строками: serde_json привёл бы число к f64,
//! а это ровно тот float, который ТЗ §6 запрещает.
//!
//! Кэша нет намеренно: SQLite читается из того же процесса за микросекунды,
//! а кэш в Python существовал потому, что база была за-network.

use serde_json::Value;
use tracing::{error, info, warn};

use crate::money::{parse_bp, parse_cents};
use crate::services::AppState;

/// Тексты по умолчанию. Правятся из админки, при апдейте дефолта не затираются
/// (см. `ensure_defaults` и `OLD_TEXTS`).
pub const TEXT_DEFAULTS: &[(&str, &str)] = &[
    (
        "buyer_welcome_text",
        r#"<tg-emoji emoji-id="6016839347326688218">👋</tg-emoji> <b>NyxShop</b> — аккаунты и файлы.

Оплата USDT: CryptoBot или с баланса. Гарантия — срок виден в заказе, если что-то не так, открой спор кнопкой «Арбитраж».

Ниже главное: каталог, заказы, баланс."#,
    ),
    (
        "rules_text",
        r#"<tg-emoji emoji-id="5220046725493828505">ℹ️</tg-emoji> <b>Правила NyxShop</b>

• До оплаты заказ можно отменить — деньги вернутся на баланс.
• Аккаунт не работает? Напиши в поддержку в течение гарантии — срок видно в заказе.
• Контакты в переписке заказа не передавай: бот их всё равно прячет, а спор из-за этого не решается.
• Спор открывается кнопкой «Арбитраж», пока заказ в работе или ждёт подтверждения. Решение за админом.
• За обман — блокировка. Сам бот деньги не изымает: возврат бывает только по отмене или по решению спора."#,
    ),
    (
        "executor_rules_text",
        r#"<tg-emoji emoji-id="5258387666616994756">📋</tg-emoji> <b>Правила для исполнителей</b>

<b>1. Заявка</b>
• Жмёшь «Отправить заявку» — значит согласен с этими правилами.

<b>2. Общение с покупателем</b>
• По-человечески: без мата, оскорблений, угроз и давления.
• Покупатель хамит — не отвечай тем же: закрой диалог и открой арбитраж. Решает админ.

<b>3. Только чат заказа</b>
• Вся переписка — во встроенном чате. Бот сам прячет контакты (@username, t.me, телефоны).
• Выводить покупателя в личку нельзя. Наказание выбирает админ вручную: предупреждение или блокировка.

<b>4. Заказы и отмены</b>
• «Взять заказ» = готов делать и отвечать.
• Отменил взятый заказ и покупатель согласился — 30 минут новые заявки не берутся.
• Молчишь по заказу дольше 12 часов — он уходит в системный арбитраж, рейтинг снижается.
• Отказываешься от взятых подряд — уходишь в блок.

<b>5. Споры</b>
• Открыли спор — кидай в чат заказа всё, что доказывает работу: скрины, файлы, переписку.
• Спор сам не закрывается: его решает админ по тому, что лежит в чате.
• Поддельные доказательства = бессрочная блокировка.

<b>6. Конфиденциально</b>
• Реквизиты, файлы и переписка заказов — не для посторонних. Скрины заказов наружу не выкладываем.
• Арбитраж решает деньги только этого спора и не трогает твой накопленный баланс.

<b>7. Правила могут измениться</b>
• Сообщим об этом в боте. Продолжаешь брать заказы — значит принял новую редакцию."#,
    ),
    (
        "privacy_policy_text",
        r#"<tg-emoji emoji-id="5391118489824015979">🔒</tg-emoji> <b>Конфиденциально — коротко</b>

<b>1. Что хранится</b>
• Telegram ID, @username и имя — чтобы понимать, кто ты в сервисе.
• История заказов и платежей — чтобы можно было проверить сделку и решить спор.
• Переписка в чате заказа. Контакты (@username, ссылки, телефоны) бот прячет автоматически — и в чате, и в материалах спора.

<b>2. Зачем</b>
• Выдать товар, начислить баланс и рейтинг, разобраться с мошенничеством и спорами.

<b>3. Чего мы не делаем</b>
• Не продаём и не передаём твои данные третьим лицам.
• Не публикуем переписку и детали заказов.

<b>4. Кто что видит</b>
• Платёжный провайдер (CryptoBot) — сумму и назначение платежа, не твои персональные данные.
• Провайдер номеров (5sim) — страну и оператора, чтобы купить номер.
• Исполнитель по заказу — детали заказа и твой ник в чате. Больше ничего.

<b>5. Удаление</b>
• Финансовая история остаётся: по ней сверяются деньги обеих сторон.
• Убрать остальное — вручную: напиши в поддержку и перечисли, что именно удалить.

<b>6. Изменения</b>
• Об изменениях напишем в боте."#,
    ),
];

/// Остальные значения по умолчанию — уже в JSON-форме, как их хранит БД.
pub const VALUE_DEFAULTS: &[(&str, &str)] = &[
    // Тарифы и комиссии
    ("default_fee_percent", "\"20.00\""),
    ("phone_change_margin_percent", "\"20.00\""),
    ("rating_fee_step_percent", "\"1.00\""),
    ("rating_purchase_price", "\"0.50\""),
    ("welcome_promo_percent", "\"3.00\""),
    // Рейтинг и исполнители
    ("rating_max", "1000"),
    ("rating_fee_step_points", "150"),
    ("rating_per_completed_order", "10"),
    ("rating_silence_penalty", "50"),
    ("executor_silence_timeout_hours", "12"),
    ("executor_cancel_cooldown_min", "30"),
    ("cancel_request_timeout_hours", "24"),
    ("buyer_confirm_timeout_hours", "48"),
    ("published_alert_hours", "6"),
    // Смена номера
    ("phone_change_sms_timeout_sec", "900"),
    ("phone_change_max_swaps", "3"),
    ("phone_change_swaps_per_window", "5"),
    ("phone_change_window_sec", "120"),
    ("phone_change_max_active", "2"),
    ("phone_change_buy_retries", "3"),
    // Сколько дней хранить доставленный SMS-код (кнопка «Копировать» в заказе).
    ("phone_change_code_keep_days", "3"),
    ("sim_price_currency", "\"RUB\""),
    (
        "sim_fx",
        r#"{"RUB":"0.011","USD":"1.0","USDT":"1.0","EUR":"1.08"}"#,
    ),
    // Опросы и интервалы
    ("orders_poll_interval_sec", "15"),
    ("sim_sms_poll_interval_sec", "7"),
    ("invoice_ttl_sec", "1800"),
    ("invoice_poll_batch", "100"),
    ("stats_cache_ttl_sec", "600"),
    // Хранение и выдача
    ("chat_message_rate_per_min", "30"),
    ("max_file_size_mb", "20"),
    ("top_hits_count", "5"),
    ("top_hits_days", "30"),
    ("digest_weekday", "1"),
    ("digest_hour_utc", "10"),
    ("alert_error_streak", "5"),
    ("welcome_promo_valid_days", "7"),
    ("welcome_promo_poll_sec", "900"),
    ("support_enabled", "true"),
    // Специфика Rust-версии: окно доступа к аккаунту через бота, в днях.
    ("warranty_days", "7"),
];

/// Старая редакция политики: если в БД лежит ровно этот текст (админ его не
/// правил), `ensure_defaults` заменит его на актуальную версию. Механика
/// перенесена из Python (`_OLD_TEXTS` + `_TEXT_VERSIONS`).
const OLD_TEXTS: &[(&str, &str)] = &[(
    "privacy_policy_text",
    r#"<tg-emoji emoji-id="5391118489824015979">🔒</tg-emoji> <b>ПОЛИТИКА КОНФИДЕНЦИАЛЬНОСТИ NYXSHOP</b>

<b>1. Какие данные мы собираем</b>
• Telegram ID, @username и отображаемое имя — для работы аккаунта в сервисе.
• История заказов, платежей и выводов — для исполнения обязательств и разрешения споров.
• Сообщения встроенной переписки по заказам — для арбитража; контакты ( usernames, ссылки, телефоны) автоматически маскируются при передаче.
• Приобретённые файлы хранятся в зашифрованном виде (AES, ключ только у сервиса).

<b>2. Зачем</b>
• Исполнение заказов, начисление баланса и рейтинга, защита от мошенничества, решение спорных ситуаций арбитражем.

<b>3. Что мы НЕ делаем</b>
• Не продаём и не передаём ваши данные третьим лицам, кроме случаев, предусмотренных законом.
• Не публикуем переписку и детали заказов.

<b>4. Передача третьим лицам</b>
• Платёжный провайдер (CryptoBot) получает сумму и назначение платежа — не ваши персональные данные.
• Провайдер виртуальных номеров (5sim) получает страну/оператора для покупки номера.

<b>5. Хранение и удаление</b>
• Финансовая история хранится для защиты обеих сторон сделки.
• Запрос на удаление данных можно отправить в поддержку (<tg-emoji emoji-id="5258396243666681152">💬</tg-emoji> Поддержка) — данные, не связанные с финансовыми обязательствами, будут удалены.

<b>6. Изменения</b>
• Об изменениях сообщим в боте. Продолжение использования сервиса = согласие с новыми правилами."#,
)];

/// Снять один слой экранирования, если текст записали дважды.
///
/// Нормальный текст правил обратных слэшей не содержит вообще, поэтому само
/// их наличие и есть признак порчи. Возвращает None, когда чинить нечего.
fn unescape_double(text: &str) -> Option<String> {
    if !text.contains("\\\"") && !text.contains("\\\\") {
        return None;
    }
    Some(text.replace("\\\"", "\"").replace("\\\\", "\\"))
}

fn default_json(key: &str) -> Option<String> {
    if let Some((_, text)) = TEXT_DEFAULTS.iter().find(|(k, _)| *k == key) {
        // Страховка: если в исходник когда-нибудь попадёт текст с `\"` внутри
        // тега (так и появился сломанный экран правил), на чистой базе он уйдёт
        // в Telegram битым HTML. Реестр обязан отдавать только валидную разметку.
        let clean = unescape_double(text).unwrap_or_else(|| text.to_string());
        return Some(Value::String(clean).to_string());
    }
    VALUE_DEFAULTS
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, v)| v.to_string())
}

/// Вставляет недостающие ключи и обновляет тексты, которые админ не правил.
pub async fn ensure_defaults(state: &AppState) -> Result<(), sqlx::Error> {
    let mut stored: Vec<(String, String)> = sqlx::query_as("SELECT key, value FROM settings")
        .fetch_all(state.db.inner())
        .await?;

    let mut to_write: Vec<(String, String)> = Vec::new();

    // Починка наследия: правка текстов из админки до переезда на serde оставляла
    // в строке `\"` вместо `"`. Для HTML-текста это смерть — Telegram отвечает
    // «can't parse entities», и экран (например, анкета исполнителя) не приходит
    // вовсе. Снимаем один слой экранирования при старте — по самим текстам и по
    // эталонным копиям дефолтов (`key.__default`), иначе сверка «жил текст или
    // нет» сравнивает испорченное значение с испорченным эталоном.
    for (key, raw) in &mut stored {
        let is_text = TEXT_DEFAULTS.iter().any(|(k, _)| k == key) || key.ends_with(".__default");
        if !is_text {
            continue;
        }
        let Ok(Value::String(text)) = serde_json::from_str::<Value>(raw) else {
            continue;
        };
        let Some(clean) = unescape_double(&text) else {
            continue;
        };
        tracing::warn!("настройка {key}: убрано двойное экранирование кавычек");
        *raw = Value::String(clean.clone()).to_string();
        to_write.push((key.clone(), raw.clone()));
    }

    let mut keys: Vec<&str> = Vec::with_capacity(TEXT_DEFAULTS.len() + VALUE_DEFAULTS.len());
    keys.extend(TEXT_DEFAULTS.iter().map(|(k, _)| *k));
    keys.extend(VALUE_DEFAULTS.iter().map(|(k, _)| *k));

    for key in &keys {
        if !stored.iter().any(|(k, _)| k == key) {
            if let Some(value) = default_json(key) {
                to_write.push((key.to_string(), value));
            }
        }
    }

    // Тексты: храним рядом «выкатанный» дефолт. Если живой текст всё ещё равен
    // прошлому дефолту — его никто не правил, и его можно обновить. Если равен не
    // равен — админ правил руками, не трогаем.
    for (key, shipped) in TEXT_DEFAULTS {
        let shipped_json = Value::String(shipped.to_string()).to_string();
        let live = stored
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone());
        let previous = stored
            .iter()
            .find(|(k, _)| k == &format!("{key}.__default"))
            .map(|(_, v)| v.clone());

        match (live, previous) {
            (None, _) => to_write.push((key.to_string(), shipped_json.clone())),
            (Some(live_value), Some(previous_value)) => {
                if live_value == previous_value && live_value != shipped_json {
                    to_write.push((key.to_string(), shipped_json.clone()));
                }
            }
            // Дефолта-эталона ещё нет: считаем текст правленым руками и не лезем.
            (Some(_), None) => {}
        }
        to_write.push((format!("{key}.__default"), shipped_json));
    }

    // Миграция устаревших редакций: только если значение совпадает со старым байт в байт.
    for (key, old_text) in OLD_TEXTS {
        let Some(raw) = stored
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
        else {
            continue;
        };

        // Сравниваем раскрытое значение, а не текст: в БД строка лежит JSON'ом,
        // и «"текст"» с «текст» — для нас одно и то же.
        let decoded = serde_json::from_str::<Value>(&raw).unwrap_or(Value::String(raw));
        if decoded == Value::String(old_text.to_string()) {
            if let Some(fresh) = default_json(key) {
                to_write.push((key.to_string(), fresh));
            }
        }
    }

    let count = to_write.len() as i64;
    for (key, value) in to_write {
        sqlx::query(
            r#"
            INSERT INTO settings (key, value, updated_at)
            VALUES ($1, $2, strftime('%Y-%m-%dT%H:%M:%SZ','now'))
            ON CONFLICT (key) DO UPDATE SET value = $2, updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
            "#,
        )
        .bind(&key)
        .bind(&value)
        .execute(state.db.inner())
        .await?;
    }

    if count > 0 {
        info!("настроек записано/обновлено: {count}");
    }
    Ok(())
}

async fn raw(state: &AppState, key: &str) -> Option<String> {
    sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key = $1")
        .bind(key)
        .fetch_optional(state.db.inner())
        .await
        .map_err(|e| warn!("не удалось прочитать настройку {key}: {e}"))
        .ok()
        .flatten()
}

/// Значение как serde_json. Если ключа нет — дефолт из этого модуля.
pub async fn value(state: &AppState, key: &str) -> Value {
    let stored = raw(state, key).await;
    let text = match stored {
        Some(v) => v,
        None => match default_json(key) {
            Some(d) => d,
            None => return Value::Null,
        },
    };

    serde_json::from_str(&text).unwrap_or_else(|_| {
        warn!("настройка {key} лежит не как JSON, отдаю как строку");
        Value::String(text)
    })
}

fn as_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Тексты интерфейса (приветствие, правила, политика).
pub async fn text(state: &AppState, key: &str) -> String {
    as_text(&value(state, key).await)
}

async fn numeric_text(state: &AppState, key: &str) -> String {
    as_text(&value(state, key).await)
}

/// Процент -> базисные пункты (20.00 -> 2000).
pub async fn percent_bp(state: &AppState, key: &str) -> i64 {
    percent_bp_or(state, key, 0).await
}

/// Процент -> базисные пункты с запасным значением.
///
/// Молча возвращать 0 нельзя: для комиссии это значит «отдать всю сумму
/// исполнителю». Поэтому нечитаемое значение — ошибка в логах и запасной дефолт.
pub async fn percent_bp_or(state: &AppState, key: &str, fallback: i64) -> i64 {
    let raw = numeric_text(state, key).await;
    match parse_bp(&raw) {
        Some(bp) => bp,
        None => {
            error!("настройка {key} = {raw:?} не читается как процент, беру {fallback}");
            fallback
        }
    }
}

/// Сумма в центах ("0.50" -> 50).
pub async fn cents(state: &AppState, key: &str) -> i64 {
    let raw = numeric_text(state, key).await;
    parse_cents(&raw).unwrap_or_else(|| {
        warn!("настройка {key} = {raw:?} не читается как сумма");
        0
    })
}
/// Целое из текста настройки: `12`, `"12"`, `12.0`, `11.5` -> 12.
///
/// Настройки пишет админ руками и JSON, поэтому дробь встречается так же часто,
/// как целое. Обычный `parse::<i64>()` на «12.0» падает в 0, а ноль в
/// `silence_timeout_hours` означает «минимум час»: часы тишины терялись бы молча.
fn parse_count(text: &str) -> Option<i64> {
    let text = text.trim();
    let (sign, rest) = match text.strip_prefix('-') {
        Some(rest) => (-1i128, rest),
        None => (1i128, text.strip_prefix('+').unwrap_or(text)),
    };
    if rest.is_empty() {
        return None;
    }

    let (whole, frac) = match rest.split_once('.') {
        Some((w, f)) => (w, f),
        None => (rest, ""),
    };
    if !whole.chars().all(|c| c.is_ascii_digit())
        || !frac.chars().all(|c| c.is_ascii_digit())
        || (whole.is_empty() && frac.is_empty())
    {
        return None;
    }

    let mut value: i128 = if whole.is_empty() {
        0
    } else {
        whole.parse().ok()?
    };
    // Округление смотрит на первый дробный знак: 11.4 -> 11, 11.5 -> 12.
    if frac.chars().next().is_some_and(|c| c >= '5') {
        value += 1;
    }

    let value = i64::try_from(sign * value).ok()?;
    Some(value)
}

/// Целая настройка (лимиты, интервалы, дни).
pub async fn count(state: &AppState, key: &str) -> i64 {
    let raw = numeric_text(state, key).await;
    parse_count(&raw).unwrap_or_else(|| {
        warn!("настройка {key} = {raw:?} не читается как число");
        0
    })
}

pub async fn flag(state: &AppState, key: &str) -> bool {
    match value(state, key).await {
        Value::Bool(b) => b,
        Value::String(s) => matches!(
            s.trim().to_lowercase().as_str(),
            "1" | "true" | "yes" | "да"
        ),
        Value::Number(n) => n.as_i64().map(|v| v != 0).unwrap_or(false),
        _ => false,
    }
}

/// Сколько дней держится гарантия на выданный аккаунт.
pub async fn warranty_days(state: &AppState) -> i64 {
    let days = count(state, "warranty_days").await;
    if days > 0 {
        days
    } else {
        warn!("warranty_days не задан корректно, беру 7");
        7
    }
}

/// Курс валюты 5sim в USDT, умноженный на 10^9. Ноль — курса нет.
/// Умножение на миллиард нужно, чтобы 0.011 не стало float'ом.
pub async fn fx_nano(state: &AppState, currency: &str) -> i128 {
    let table = value(state, "sim_fx").await;
    let Some(rate) = table.get(currency) else {
        return 0;
    };

    // Курс может быть дробным с любым числом знаков: парсим вручную по символу '.'.
    // frac_digits — цифры дробной части, scale — 10^9 / 10^(число знаков).
    let raw = as_text(rate);
    let raw = raw.trim();
    let (whole, frac) = raw.split_once('.').unwrap_or((raw, ""));
    if whole.is_empty() || !whole.chars().all(|c| c.is_ascii_digit()) {
        return 0;
    }
    if !frac.chars().all(|c| c.is_ascii_digit()) {
        return 0;
    }

    let whole: i128 = whole.parse().unwrap_or(0);
    let mut frac_digits: i128 = 0;
    let mut scale: i128 = 1_000_000_000;
    for digit in frac.chars().take(9) {
        let Some(d) = digit.to_digit(10) else {
            return 0;
        };
        frac_digits = frac_digits * 10 + d as i128;
        scale /= 10;
    }

    whole * 1_000_000_000 + frac_digits * scale
}

/// Запись значения. Ждёт уже готовый JSON-текст; кавычки для строк добавляет
/// вызывающий — см. `set_from_admin_input`, где ввод админа приводится к типу.
pub async fn set(state: &AppState, key: &str, json_value: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        INSERT INTO settings (key, value, updated_at)
        VALUES ($1, $2, strftime('%Y-%m-%dT%H:%M:%SZ','now'))
        ON CONFLICT (key) DO UPDATE SET value = $2, updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
        "#,
    )
    .bind(key)
    .bind(json_value)
    .execute(state.db.inner())
    .await?;
    Ok(())
}

/// Прочитать значение настройки как JSON (для кэшей вроде публичной статистики).
pub async fn cached_json(state: &AppState, key: &str) -> Option<Value> {
    let raw = raw(state, key).await?;
    serde_json::from_str(&raw).ok()
}

/// Как показать значение админу: числа как есть, строки без кавычек,
/// включено/выключено по-человечески.
pub fn display(value: &Value) -> String {
    match value {
        Value::Bool(true) => "вкл".to_string(),
        Value::Bool(false) => "выкл".to_string(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Применить ввод админа к настройке, сохранив её тип.
///
/// Тип берём из текущего значения: «20.00» остаётся строкой-процентом, 30 —
/// числом, true — флагом. Иначе `percent_bp` или `flag` перестанут читать
/// настройку, и магазин поедет не в ту сторону.
pub async fn set_from_admin_input(
    state: &AppState,
    key: &str,
    input: &str,
) -> Result<String, String> {
    let current = value(state, key).await;
    let raw = input.trim();
    if raw.is_empty() {
        return Err("Нужно что-то написать.".to_string());
    }

    let json = match &current {
        Value::Bool(_) => match raw.to_lowercase().as_str() {
            "1" | "вкл" | "on" | "true" | "да" | "yes" => "true".to_string(),
            "0" | "выкл" | "off" | "false" | "нет" | "no" => "false".to_string(),
            _ => return Err("У этой настройки ответ: вкл или выкл.".to_string()),
        },
        Value::String(_) => {
            // Места в экране больше, чем лимит Telegram: текст + обрамляющие
            // теги и хвост экранa должны влезть. 3500 оставляет запас ~600
            // символов на то, что к тексту допишет вызывающий экран.
            const TEXT_INPUT_LIMIT: usize = 3500;
            if raw.chars().count() > TEXT_INPUT_LIMIT {
                return Err(format!(
                    "Слишком длинно: {} символов, а помещается ~{TEXT_INPUT_LIMIT}.",
                    raw.chars().count()
                ));
            }
            // Кодировать обязан serde: ручные `format!("\"{}\"", …)` с побитовым
            // экранированием оставляли в базе `\"` внутри HTML-тегов, и Telegram
            // на таком тексте отвечал «can't parse entities».
            Value::String(raw.to_string()).to_string()
        }
        Value::Number(_) => {
            if raw.parse::<i64>().is_ok() {
                raw.to_string()
            } else if let Ok(percent) = raw.parse::<f64>() {
                // процент в дробях (20.00) оставляем числом, если так и хранили
                percent.to_string()
            } else {
                return Err("Нужно целое число.".to_string());
            }
        }
        // составные значения (курсы валют) одной строкой не правятся
        other => {
            return Err(format!(
                "Такую настройку нельзя изменить одной строкой ({other})."
            ))
        }
    };

    set(state, key, &json).await.map_err(|e| e.to_string())?;

    // Значки в тексте админ вставляет руками. Если id не из нашего пака, значок
    // может не существовать вовсе — Telegram тогда рисует запасной символ или
    // не рисует ничего. Сохраняем как есть (id из чужого пака может быть
    // рабочим), но предупреждаем в лог.
    if let Value::String(text) = &current {
        let problems = crate::emojis::validate_tags(text);
        if !problems.is_empty() {
            tracing::warn!(
                "настройка {key}: значки вне реестра ({}): {}",
                problems.len(),
                problems.join(", ")
            );
        }
    }

    Ok(display(
        &serde_json::from_str(&json).unwrap_or(Value::String(json)),
    ))
}

/// Предупредить о текстах в базе со значками вне реестра.
///
/// Правила и приветствие админ правит руками, и старый id из прошлой генерации
/// пака там никто не проверяет: Telegram просто перестаёт рисовать значок.
pub async fn warn_about_unknown_tags(state: &AppState) {
    let rows: Vec<(String, String)> = sqlx::query_as("SELECT key, value FROM settings")
        .fetch_all(state.db.inner())
        .await
        .unwrap_or_default();

    for (key, raw) in rows {
        let Ok(Value::String(text)) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let problems = crate::emojis::validate_tags(&text);
        if !problems.is_empty() {
            tracing::warn!(
                "настройка {key}: значки вне реестра ({}): {}",
                problems.len(),
                problems.join(", ")
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn снимает_двойное_экранирование_кавычек() {
        let broken = r#"<tg-emoji emoji-id=\"5258387666616994756\">"#;
        let fixed = unescape_double(broken).expect("текст должен быть распознан как испорченный");
        assert_eq!(fixed, "<tg-emoji emoji-id=\"5258387666616994756\">");
    }

    #[test]
    fn чистый_текст_не_трогает() {
        assert!(unescape_double("<b>Правила</b> • пункт").is_none());
        assert!(unescape_double("Купи товар — и всё").is_none());
    }

    #[test]
    fn целая_настройка_читает_дробь() {
        assert_eq!(parse_count("12"), Some(12));
        assert_eq!(parse_count(" 12 "), Some(12));
        assert_eq!(parse_count("12.0"), Some(12));
        assert_eq!(parse_count("11.5"), Some(12));
        assert_eq!(parse_count("11.4"), Some(11));
        assert_eq!(parse_count("0.4"), Some(0));
        assert_eq!(parse_count("-3"), Some(-3));
        assert_eq!(parse_count("abc"), None);
        assert_eq!(parse_count(""), None);
        assert_eq!(parse_count("."), None);
        assert_eq!(parse_count("1..2"), None);
    }
}
