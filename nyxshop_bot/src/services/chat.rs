//! Встроенная переписка по заказу (ТЗ 7.8).
//!
//! Портировано из `app/services/chat.py` один в один: контакты маскируются той
//! же регуляркой, частота ограничена настройкой `chat_message_rate_per_min`,
//! сообщения исполнителя двигают `orders.last_executor_activity_at` — это
//! основа таймаута молчания (ТЗ 7.11.5).
//!
//! Роли в этой версии: `user` (покупатель), `executor`, `admin`. В Python было
//! `buyer`/`executor`/`system`, но здесь системных сообщений пока нет, а
//! админские реплики в переписке нужны для разбора споров.

use teloxide::types::Message;

use crate::services::AppState;

/// Покупатель (автор заказа).
pub const ROLE_USER: &str = "user";
/// Исполнитель, взявший заказ.
pub const ROLE_EXECUTOR: &str = "executor";
/// Администратор.
pub const ROLE_ADMIN: &str = "admin";

/// Чем заменяем найденный контакт.
pub const CONTACT_PLACEHOLDER: &str = "[контакт скрыт]";

/// Запасной лимит, если настройка не читается.
const DEFAULT_RATE_LIMIT: i64 = 30;

/// Тип содержимого сообщения (ТЗ 6.9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentType {
    Text,
    Photo,
    Video,
    Document,
    Voice,
}

impl ContentType {
    /// Значение в базе (`order_messages.content_type`).
    pub fn as_str(self) -> &'static str {
        match self {
            ContentType::Text => "text",
            ContentType::Photo => "photo",
            ContentType::Video => "video",
            ContentType::Document => "document",
            ContentType::Voice => "voice",
        }
    }

    /// Человеческое название — для сообщений админу.
    pub fn label(self) -> &'static str {
        match self {
            ContentType::Text => "текст",
            ContentType::Photo => "фото",
            ContentType::Video => "видео",
            ContentType::Document => "документ",
            ContentType::Voice => "голосовое",
        }
    }

    /// Название по строке из базы.
    pub fn from_db(raw: &str) -> ContentType {
        match raw {
            "photo" => ContentType::Photo,
            "video" => ContentType::Video,
            "document" => ContentType::Document,
            "voice" => ContentType::Voice,
            _ => ContentType::Text,
        }
    }
}

/// Тип содержимого сообщения Telegram. `None` — контент, который в переписке
/// не поддерживается (стикеры, анимации, контакты и прочее).
pub fn content_type_of(msg: &Message) -> Option<ContentType> {
    if msg.text().is_some() {
        return Some(ContentType::Text);
    }
    if msg.photo().is_some() {
        return Some(ContentType::Photo);
    }
    if msg.video().is_some() {
        return Some(ContentType::Video);
    }
    if msg.document().is_some() {
        return Some(ContentType::Document);
    }
    if msg.voice().is_some() {
        return Some(ContentType::Voice);
    }
    None
}

/// `file_id` вложения: у фото берём самый крупный размер.
pub fn extract_file_id(msg: &Message) -> Option<String> {
    if let Some(photos) = msg.photo() {
        return photos.last().map(|p| p.file.id.0.clone());
    }
    if let Some(video) = msg.video() {
        return Some(video.file.id.0.clone());
    }
    if let Some(document) = msg.document() {
        return Some(document.file.id.0.clone());
    }
    if let Some(voice) = msg.voice() {
        return Some(voice.file.id.0.clone());
    }
    None
}

// ============================================================
// МАСКИРОВКА КОНТАКТОВ
// ============================================================

/// Маскировка контактов между сторонами сделки — правило из ТЗ.
///
/// Порт питоновской регулярки `(@\w{4,}|https?://t\.me/\S+|t\.me/\S+|\+?\d[\d\s\-()]{7,})`
/// плюс то, что она пропускала: адреса почты, ссылки на другие мессенджеры,
/// номера с точками, `@abc` из трёх букв. Перед поиском снимаются zero-width
/// символы — ими ровно и обходят дословное сравнение.
pub fn mask_contacts(text: &str) -> String {
    let chars: Vec<char> = strip_invisible(text).chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;

    while i < chars.len() {
        if let Some(len) = match_contact(&chars, i) {
            out.push_str(CONTACT_PLACEHOLDER);
            i += len;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }

    out
}

/// Убрать невидимые символы, которыми обходят сравнение по подстроке.
fn strip_invisible(text: &str) -> String {
    text.chars()
        .filter(|c| {
            !matches!(
                c,
                '\u{200b}'..='\u{200f}' | '\u{2060}' | '\u{feff}' | '\u{202a}'..='\u{202e}'
            )
        })
        .collect()
}

/// Ссылки на мессенджеры и звонки — маскируем целиком, какой бы хост ни был.
const LINK_HOSTS: &[&str] = &[
    "t.me/",
    "telegram.me/",
    "telegram.dog/",
    "telegram.com/",
    "wa.me/",
    "whatsapp.com/",
    "viber://",
    "discord.gg/",
    "discord.com/invite/",
    "skype:",
    "zoom.us/",
];

/// Длина совпадения, если в позиции `i` начинается контакт.
fn match_contact(chars: &[char], i: usize) -> Option<usize> {
    // 1. Любая ссылка со схемой: http://, https://, tg:// — до пробела.
    if starts_case_insensitive(chars, i, "http://") || starts_case_insensitive(chars, i, "https://")
    {
        return Some(consume_until_space(chars, i));
    }

    // 2. Хосты мессенджеров без схемы.
    for host in LINK_HOSTS {
        if starts_case_insensitive(chars, i, host) {
            return Some(consume_until_space(chars, i));
        }
    }

    // 3. Адрес почты: локальная часть + «@» + домен + точка + расширение.
    //    Ищем от начала слова, потому что маска ставится на место всего токена.
    if is_local_char(chars[i]) && (i == 0 || !is_local_char(chars[i - 1])) {
        let mut j = i;
        while j < chars.len() && is_local_char(chars[j]) {
            j += 1;
        }
        if j < chars.len() && chars[j] == '@' {
            let mut k = j + 1;
            while k < chars.len() && is_word_char(chars[k]) {
                k += 1;
            }
            if k < chars.len() && chars[k] == '.' {
                let mut m = k + 1;
                while m < chars.len() && chars[m].is_alphabetic() {
                    m += 1;
                }
                if m > k + 1 {
                    return Some(m - i);
                }
            }
        }
    }

    // 4. @username — четыре символа вместе с «@» (раньше требовалось пять, и
    //    трёхбуквенные ники проходили).
    if chars[i] == '@' {
        let mut j = i + 1;
        while j < chars.len() && is_word_char(chars[j]) {
            j += 1;
        }
        if j - i >= 4 {
            return Some(j - i);
        }
    }

    // 5. Телефон: необязательный «+», цифра и дальше не меньше семи ЦИФР
    //    (разделители могут быть любые: пробел, дефис, скобки, точка).
    let mut j = i;
    if chars[j] == '+' {
        j += 1;
    }
    if j < chars.len() && chars[j].is_ascii_digit() {
        let mut k = j;
        let mut digits = 0usize;
        while k < chars.len() && (chars[k].is_ascii_digit() || is_phone_sep(chars[k])) {
            if chars[k].is_ascii_digit() {
                digits += 1;
            }
            k += 1;
        }
        // Разделитель на конце — не часть номера.
        while k > j && !chars[k - 1].is_ascii_digit() {
            k -= 1;
        }
        if digits >= 7 {
            return Some(k - i);
        }
    }

    None
}

/// Символ локальной части адреса почты до «@».
fn is_local_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '.' | '_' | '-' | '+')
}

/// Совпадение префикса без учёта регистра.
fn starts_case_insensitive(chars: &[char], i: usize, prefix: &str) -> bool {
    let need = prefix.chars().count();
    if i + need > chars.len() {
        return false;
    }
    chars[i..i + need]
        .iter()
        .map(|c| c.to_ascii_lowercase())
        .zip(prefix.chars().map(|c| c.to_ascii_lowercase()))
        .all(|(a, b)| a == b)
}

/// Длина токена от `i` до пробела (жадный `\S+`).
fn consume_until_space(chars: &[char], i: usize) -> usize {
    let mut j = i;
    while j < chars.len() && !chars[j].is_whitespace() {
        j += 1;
    }
    j - i
}

/// Разделитель цифр в телефоне.
fn is_phone_sep(c: char) -> bool {
    c.is_whitespace() || matches!(c, '-' | '(' | ')' | '.' | ' ')
}

/// Символ слова: буква, цифра или подчёркивание (в Python это `\w`).
fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

// ============================================================
// ХРАНИЛИЩЕ
// ============================================================

/// Сообщение переписки (`order_messages`).
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct OrderMessage {
    pub sender_role: String,
    pub content_type: String,
    pub text: Option<String>,
    pub created_at: String,
}

/// Участники заказа: кому вообще можно доставлять сообщения.
#[derive(Debug, Clone)]
pub struct Participants {
    pub order_id: i32,
    pub status: String,
    pub product_title: Option<String>,
    pub buyer_tg_id: i64,
    pub executor_tg_id: Option<i64>,
}

/// Заказ и его стороны. `None` — заказа нет.
/// Шапка заказа для переписки: id, статус, товар, telegram-ид покупателя и исполнителя.
type OrderHead = (i32, String, Option<String>, i64, Option<i64>);

pub async fn participants(
    state: &AppState,
    order_id: i32,
) -> Result<Option<Participants>, sqlx::Error> {
    let row: Option<OrderHead> = sqlx::query_as(
        r#"
        SELECT o.id, o.status, p.title, ub.tg_id, ue.tg_id
        FROM orders o
        JOIN products p ON p.id = o.product_id
        JOIN users ub ON ub.id = o.buyer_id
        LEFT JOIN users ue ON ue.id = o.executor_id
        WHERE o.id = $1
        "#,
    )
    .bind(order_id)
    .fetch_optional(state.db.inner())
    .await?;

    Ok(row.map(
        |(order_id, status, product_title, buyer_tg_id, executor_tg_id)| Participants {
            order_id,
            status,
            product_title,
            buyer_tg_id,
            executor_tg_id,
        },
    ))
}

/// Не больше `chat_message_rate_per_min` сообщений в минуту на пару
/// «заказ + роль».
///
/// Считаем по сохранённым сообщениям: счётчик живёт в той же таблице, что и
/// переписка, и не расходится с ней при перезапуске бота.
pub async fn rate_limit_ok(state: &AppState, order_id: i32, role: &str) -> bool {
    let limit = crate::services::settings::count(state, "chat_message_rate_per_min").await;
    let limit = if limit > 0 { limit } else { DEFAULT_RATE_LIMIT };

    let since = (chrono::Utc::now() - chrono::Duration::minutes(1))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();

    let count: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*) FROM order_messages
        WHERE order_id = $1 AND sender_role = $2 AND created_at >= $3
        "#,
    )
    .bind(order_id)
    .bind(role)
    .bind(&since)
    .fetch_one(state.db.inner())
    .await
    .unwrap_or(0);

    count < limit
}

/// Сохранить сообщение переписки.
///
/// Сообщение исполнителя двигает `orders.last_executor_activity_at` — по нему
/// считается таймаут молчания (ТЗ 7.11.5). Запись и обновление идут в одной
/// транзакции и начинаются с INSERT: транзакция, начатая с SELECT, в SQLite
/// может отлететь с SQLITE_BUSY_SNAPSHOT.
pub async fn save_message(
    state: &AppState,
    order_id: i32,
    role: &str,
    content_type: ContentType,
    text: Option<&str>,
    file_id: Option<&str>,
) -> Result<i64, String> {
    let mut tx = state.db.inner().begin().await.map_err(|e| e.to_string())?;

    let id: i64 = sqlx::query_scalar(
        r#"
        INSERT INTO order_messages (order_id, sender_role, content_type, text, tg_file_id, created_at)
        VALUES ($1, $2, $3, $4, $5, strftime('%Y-%m-%dT%H:%M:%SZ','now'))
        RETURNING id
        "#,
    )
    .bind(order_id)
    .bind(role)
    .bind(content_type.as_str())
    .bind(text)
    .bind(file_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    if role == ROLE_EXECUTOR {
        sqlx::query(
            r#"
            UPDATE orders
            SET last_executor_activity_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
            WHERE id = $1
            "#,
        )
        .bind(order_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
    }

    tx.commit().await.map_err(|e| e.to_string())?;
    Ok(id)
}

/// История переписки по заказу (последние `limit` сообщений).
pub async fn order_history(
    state: &AppState,
    order_id: i32,
    limit: i64,
) -> Result<Vec<OrderMessage>, sqlx::Error> {
    // Внутренний запрос берёт хвост, внешний возвращает его по порядку:
    // `ORDER BY id LIMIT n` без подзапроса отдал бы первые n сообщений, а
    // смотреть нужно на последние.
    sqlx::query_as::<_, OrderMessage>(
        r#"
        SELECT sender_role, content_type, text, created_at FROM (
            SELECT sender_role, content_type, text, created_at, id
            FROM order_messages
            WHERE order_id = $1
            ORDER BY id DESC
            LIMIT $2
        )
        ORDER BY id
        "#,
    )
    .bind(order_id)
    .bind(limit)
    .fetch_all(state.db.inner())
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn masked(text: &str) -> String {
        mask_contacts(text)
    }

    #[test]
    fn маскирует_ники_ссылок_и_почты() {
        assert_eq!(
            masked("напиши @abc1 тут"),
            format!("напиши {CONTACT_PLACEHOLDER} тут")
        );
        assert_eq!(
            masked("вот https://t.me/joinchat/AAA ссылка"),
            format!("вот {CONTACT_PLACEHOLDER} ссылка")
        );
        assert_eq!(
            masked("список discord.gg/abcd и wa.me/79991234567"),
            format!("список {CONTACT_PLACEHOLDER} и {CONTACT_PLACEHOLDER}")
        );
        assert_eq!(
            masked("моя почта ivan.petrov@mail.ru"),
            format!("моя почта {CONTACT_PLACEHOLDER}")
        );
    }

    #[test]
    fn маскирует_телефоны_с_точками_и_обходит_невидимки() {
        assert_eq!(
            masked("тел 7.999.123.45.67"),
            format!("тел {CONTACT_PLACEHOLDER}")
        );
        // Zero-width между символами ника не должен помогать.
        let with_zero_width = "@abcd\u{200b}1";
        assert_eq!(masked(with_zero_width), CONTACT_PLACEHOLDER);
    }

    #[test]
    fn обычный_текст_не_трогает() {
        assert_eq!(
            masked("аккаунт премиум, 5 штук, цена 12.50"),
            "аккаунт премиум, 5 штук, цена 12.50"
        );
        assert_eq!(masked("связь через бота"), "связь через бота");
    }
}
