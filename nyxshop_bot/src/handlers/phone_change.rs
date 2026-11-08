//! Смена номера: выбор страны и оператора, оплата, выдача номера и кода (ТЗ 7.6).
//!
//! Экраны покупателя и кнопки:
//!   phc:start:<product_id>       — список стран;
//!   phc:ops:<country>            — список операторов страны;
//!   phc:operator:<product_id>:<i>— выбор оператора и оформление заказа;
//!   phc:copy:<order_id>:phone    — номер отдельным сообщением;
//!   phc:copy:<order_id>:code     — код отдельным сообщением;
//!   phc:check:<order_id>         — спросить код у 5sim сейчас;
//!   phc:swap:<order_id>          — «Другой номер»;
//!   phc:cancel:<order_id>        — отмена (только пока код не доставлен).
//!
//! Имена стран и операторов в callback_data не помещаются (Telegram режет их
//! до 64 байт), поэтому страна и список операторов хранятся в FSM, а кнопка
//! несёт короткий индекс.

use teloxide::prelude::*;
use teloxide::types::{ChatId, InlineKeyboardButton, MessageId, ParseMode};
use tracing::{info, warn};

use crate::emojis::*;
use crate::html::esc;
use crate::keyboards::*;
use crate::money::format_cents;
use crate::services::phone_change as phc;
use crate::services::{admin, payments, AppState};

/// Оператор, сохранённый в FSM на время выбора.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct StoredOperator {
    name: String,
    /// Цена провайдера, в центах.
    price_cents: i64,
    /// Цена с наценкой сервиса, в центах: её и платит покупатель.
    buyer_price_cents: i64,
}

// ============================================================
// Выбор страны и оператора
// ============================================================

/// Сколько стран умещается на одну страницу списка.
const COUNTRIES_PAGE: usize = 20;

/// Список стран: цена на кнопке — средняя по операторам с наценкой.
pub async fn cb_phc_start(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let data = cb.data.clone().unwrap_or_default();
    let tg_id = cb.from.id.0 as i64;

    let product_id = match product_id_from(&data) {
        Some(id) => {
            admin::fsm_set(&state, tg_id, phc::FSM_PRODUCT, &id.to_string())
                .await
                .ok();
            id
        }
        None => match admin::fsm_get(&state, tg_id, phc::FSM_PRODUCT)
            .await
            .ok()
            .flatten()
        {
            Some(raw) => raw.parse().unwrap_or(0),
            None => 0,
        },
    };

    if product_id == 0 {
        return answer(&bot, &cb, "Товар не найден", true).await;
    }

    let user = match crate::services::profile::upsert_user(
        &state,
        tg_id,
        cb.from.username.clone(),
        Some(cb.from.first_name.clone()),
        cb.from.last_name.clone(),
    )
    .await
    {
        Ok(id) => id,
        Err(e) => {
            warn!("не удалось сохранить пользователя: {e}");
            return answer(
                &bot,
                &cb,
                "Не смог тебя сохранить в базе. Попробуй ещё раз",
                true,
            )
            .await;
        }
    };

    // Анти-абуз: больше двух одновременных смен номера не открываем.
    if let Err(reason) = phc::check_max_active(&state, user).await {
        return answer(&bot, &cb, &reason, true).await;
    }

    let quotes = match phc::quotes(&state).await {
        Ok(quotes) => quotes,
        Err(e) => {
            warn!("прайс 5sim не получили: {e}");
            return answer(
                &bot,
                &cb,
                "Сервис с номерами сейчас недоступен, попробуй позже",
                true,
            )
            .await;
        }
    };

    if quotes.is_empty() {
        return answer(&bot, &cb, "Нет доступных стран", true).await;
    }

    // Список листается: стран в прайсе десятки, и первые 30 — произвольные
    // «кого прайс назвал раньше», а не то, что нужно человеку. Страница живёт
    // в том же колбэке, что и вход: `phc:start:<товар>:<смещение>`.
    let offset: usize = data
        .strip_prefix("phc:start:")
        .and_then(|rest| rest.split(':').nth(1))
        .and_then(|raw| raw.parse().ok())
        .unwrap_or(0)
        .min(quotes.len().saturating_sub(1));
    let page = &quotes[offset..(offset + COUNTRIES_PAGE).min(quotes.len())];

    let mut rows: Vec<Vec<InlineKeyboardButton>> = Vec::new();
    for country in page {
        rows.push(vec![btn(
            &PHONE,
            &format!(
                "{} — {} USDT",
                country.title,
                format_cents(country.buyer_price_cents)
            ),
            &format!("phc:ops:{}", country.code),
        )]);
    }

    let mut nav: Vec<InlineKeyboardButton> = Vec::new();
    if offset > 0 {
        nav.push(btn(
            &BACK,
            "Другие страны",
            &format!(
                "phc:start:{product_id}:{}",
                offset.saturating_sub(COUNTRIES_PAGE)
            ),
        ));
    }
    if offset + COUNTRIES_PAGE < quotes.len() {
        nav.push(btn(
            &ARROW,
            "Ещё страны",
            &format!("phc:start:{product_id}:{}", offset + COUNTRIES_PAGE),
        ));
    }
    if !nav.is_empty() {
        rows.push(nav);
    }

    rows.push(vec![btn(
        &BACK,
        "Назад",
        &format!("catalog:prod:{product_id}"),
    )]);

    let text = format!(
        "{} <b>Смена номера</b>\n\nВыбери страну. Цена — средняя по операторам, с наценкой сервиса.",
        ce(&PHONE)
    );

    if let Some((chat_id, message_id)) = target(&cb) {
        bot.edit_message_text(chat_id, message_id)
            .text(text)
            .parse_mode(ParseMode::Html)
            .reply_markup(kb(rows))
            .await
            .ok();
    }

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

/// Список операторов страны.
pub async fn cb_phc_country(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let data = cb.data.clone().unwrap_or_default();
    let tg_id = cb.from.id.0 as i64;

    let (product_from_cb, country_from_cb) = split_country(&data);

    let product_id = match product_from_cb {
        Some(id) => id,
        None => admin::fsm_get(&state, tg_id, phc::FSM_PRODUCT)
            .await
            .ok()
            .flatten()
            .and_then(|raw| raw.parse().ok())
            .unwrap_or(0),
    };

    // Страна: из кнопки, а если там её нет — из FSM (кнопка могла обрезаться).
    let country = match country_from_cb {
        Some(code) if !code.is_empty() => {
            admin::fsm_set(&state, tg_id, phc::FSM_COUNTRY, &code)
                .await
                .ok();
            code
        }
        _ => match admin::fsm_get(&state, tg_id, phc::FSM_COUNTRY)
            .await
            .ok()
            .flatten()
        {
            Some(code) => code,
            None => return answer(&bot, &cb, "Страна не выбрана", true).await,
        },
    };

    let quotes = match phc::quotes(&state).await {
        Ok(quotes) => quotes,
        Err(e) => {
            warn!("прайс 5sim не получили: {e}");
            return answer(
                &bot,
                &cb,
                "Сервис с номерами сейчас недоступен, попробуй позже",
                true,
            )
            .await;
        }
    };

    let Some(info) = quotes.iter().find(|c| c.code == country) else {
        return answer(&bot, &cb, "Страна недоступна", true).await;
    };

    // Операторов сохраняем в FSM: в кнопку помещается только индекс.
    let operators: Vec<StoredOperator> = info
        .operators
        .iter()
        .take(25)
        .map(|op| StoredOperator {
            name: op.name.clone(),
            price_cents: op.price_cents,
            buyer_price_cents: op.buyer_price_cents,
        })
        .collect();

    if operators.is_empty() {
        return answer(&bot, &cb, "В этой стране нет свободных номеров", true).await;
    }

    if let Ok(json) = serde_json::to_string(&operators) {
        admin::fsm_set(&state, tg_id, phc::FSM_OPERATORS, &json)
            .await
            .ok();
    }

    let mut rows: Vec<Vec<InlineKeyboardButton>> = Vec::new();
    for (index, operator) in operators.iter().enumerate() {
        rows.push(vec![btn(
            &PHONE,
            &format!(
                "{} — {} USDT",
                operator.name,
                format_cents(operator.buyer_price_cents)
            ),
            &format!("phc:operator:{product_id}:{index}"),
        )]);
    }
    rows.push(vec![btn(
        &BACK,
        "Страны",
        &format!("phc:start:{product_id}"),
    )]);

    let text = format!(
        "{} <b>{}</b> — выбери оператора:",
        ce(&PHONE),
        esc(&info.title)
    );

    if let Some((chat_id, message_id)) = target(&cb) {
        bot.edit_message_text(chat_id, message_id)
            .text(text)
            .parse_mode(ParseMode::Html)
            .reply_markup(kb(rows))
            .await
            .ok();
    }

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

/// Оператор выбран: создаём заказ и показываем оплату.
pub async fn cb_phc_operator(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let data = cb.data.clone().unwrap_or_default();
    let tg_id = cb.from.id.0 as i64;

    let (product_from_cb, index) = split_operator(&data);

    let product_id = match product_from_cb {
        Some(id) => id,
        None => admin::fsm_get(&state, tg_id, phc::FSM_PRODUCT)
            .await
            .ok()
            .flatten()
            .and_then(|raw| raw.parse().ok())
            .unwrap_or(0),
    };
    if product_id == 0 {
        return answer(&bot, &cb, "Товар не найден", true).await;
    }
    let Some(index) = index else {
        return answer(&bot, &cb, "Оператор недоступен", true).await;
    };

    let user = match crate::services::profile::upsert_user(
        &state,
        tg_id,
        cb.from.username.clone(),
        Some(cb.from.first_name.clone()),
        cb.from.last_name.clone(),
    )
    .await
    {
        Ok(id) => id,
        Err(e) => {
            warn!("не удалось сохранить пользователя: {e}");
            return answer(
                &bot,
                &cb,
                "Не смог тебя сохранить в базе. Попробуй ещё раз",
                true,
            )
            .await;
        }
    };

    // Анти-абуз проверяем ещё раз: кнопку могли нажать спустя время.
    if let Err(reason) = phc::check_max_active(&state, user).await {
        return answer(&bot, &cb, &reason, true).await;
    }

    let country = match admin::fsm_get(&state, tg_id, phc::FSM_COUNTRY)
        .await
        .ok()
        .flatten()
    {
        Some(code) => code,
        None => return answer(&bot, &cb, "Страна не выбрана", true).await,
    };

    let operator = match chosen_operator(&state, tg_id, &country, index).await {
        Ok(operator) => operator,
        Err(reason) => return answer(&bot, &cb, &reason, true).await,
    };

    let order_id = match phc::create_order(
        &state,
        user,
        product_id,
        operator.buyer_price_cents,
        &country,
        &operator.name,
    )
    .await
    {
        Ok(id) => id,
        Err(e) => {
            warn!("заказ на смену номера не создался: {e}");
            return answer(
                &bot,
                &cb,
                "Не удалось оформить заказ, попробуй ещё раз",
                true,
            )
            .await;
        }
    };

    // Счёт на оплату. Промокод не применяется: цена динамическая.
    let pay_url = match payments::create_order_invoice(&state, order_id, user).await {
        Ok(url) => url,
        Err(e) => {
            warn!("счёт на оплату не создался: {e}");
            // Заказ уже стоит в «ждёт оплаты». Без отмены он висел бы в
            // «Мои заказы» без ссылки на оплату и портил счётчик активных смен.
            if let Err(e) = crate::services::orders::cancel_order(&state, order_id, user).await {
                warn!("осиротевший заказ #{order_id} не отменён: {e}");
            }
            return answer(
                &bot,
                &cb,
                "Не выставил счёт на оплату, попробуй ещё раз",
                true,
            )
            .await;
        }
    };

    if let Some((chat_id, message_id)) = target(&cb) {
        crate::handlers::catalog::show_payment(
            bot.clone(),
            &state,
            user,
            chat_id,
            message_id,
            order_id,
            operator.buyer_price_cents,
            Some(&pay_url),
        )
        .await
        .ok();
    }

    info!(
        "заказ на смену номера #{}: {country}/{}, {} USDT",
        order_id,
        operator.name,
        format_cents(operator.buyer_price_cents)
    );

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

// ============================================================
// Номер, код, смена, отмена
// ============================================================

/// «Копировать»: номер или код отдельным сообщением.
pub async fn cb_phc_copy(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let data = cb.data.clone().unwrap_or_default();
    let (order_id, what) = split_copy(&data);

    let tg_id = cb.from.id.0 as i64;
    let user = crate::services::profile::upsert_user(
        &state,
        tg_id,
        cb.from.username.clone(),
        Some(cb.from.first_name.clone()),
        cb.from.last_name.clone(),
    )
    .await
    .unwrap_or(0);

    let Some(order) = phc::load_own_order(&state, order_id, user)
        .await
        .unwrap_or(None)
    else {
        return answer(&bot, &cb, "Заказ недоступен", true).await;
    };

    let value = if what == "phone" {
        order
            .phone_number
            .as_deref()
            .map(|phone| format!("+{}", phone.trim_start_matches('+')))
            .filter(|phone| phone.len() > 1)
    } else {
        order
            .code_text
            .as_deref()
            .map(|code| code.trim().to_string())
            .filter(|code| !code.is_empty())
    };

    let Some(value) = value else {
        return answer(&bot, &cb, "Нечего копировать", true).await;
    };

    if let Some((chat_id, _)) = target(&cb) {
        bot.send_message(chat_id, format!("<code>{}</code>", esc(&value)))
            .parse_mode(ParseMode::Html)
            .await
            .ok();
    }

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

/// «Проверить код»: спросить 5sim прямо сейчас, не дожидаясь опроса.
pub async fn cb_phc_check(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let data = cb.data.clone().unwrap_or_default();
    let order_id = split_id(&data, "phc:check:");

    let tg_id = cb.from.id.0 as i64;
    let user = crate::services::profile::upsert_user(
        &state,
        tg_id,
        cb.from.username.clone(),
        Some(cb.from.first_name.clone()),
        cb.from.last_name.clone(),
    )
    .await
    .unwrap_or(0);

    let Some(order) = phc::load_own_order(&state, order_id, user)
        .await
        .unwrap_or(None)
    else {
        return answer(&bot, &cb, "Заказ недоступен", true).await;
    };

    match phc::check_and_deliver(&state, order.id).await {
        Ok(Some(_code)) => {
            bot.answer_callback_query(cb.id)
                .text("Код получен!")
                .await?;
        }
        Ok(None) => {
            bot.answer_callback_query(cb.id)
                .text("Кода ещё нет — ждём SMS")
                .await?;
        }
        Err(e) => {
            bot.answer_callback_query(cb.id)
                .text(crate::html::popup(&e))
                .show_alert(true)
                .await?;
        }
    }

    Ok(())
}

/// «Другой номер»: бан старого, покупка нового.
pub async fn cb_phc_swap(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let data = cb.data.clone().unwrap_or_default();
    let order_id = split_id(&data, "phc:swap:");

    let tg_id = cb.from.id.0 as i64;
    let user = crate::services::profile::upsert_user(
        &state,
        tg_id,
        cb.from.username.clone(),
        Some(cb.from.first_name.clone()),
        cb.from.last_name.clone(),
    )
    .await
    .unwrap_or(0);

    if user == 0 {
        return answer(&bot, &cb, "Заказ недоступен", true).await;
    }

    match phc::swap_number(&state, order_id, user).await {
        Ok(outcome) => {
            let text = format!(
                "{} Новый номер: <code>+{}</code>\n\n{} Номер активен {}\n\nИнструкция та же: скопируй номер {} Telegram {} Change phone number {} жди код здесь.",
                ce(&REPEAT),
                esc(&outcome.phone),
                ce(&HOURGLASS),
                phc::mmss(outcome.remaining_sec),
                ce(&ARROW),
                ce(&ARROW),
                ce(&ARROW)
            );

            if let Some((chat_id, message_id)) = target(&cb) {
                bot.edit_message_text(chat_id, message_id)
                    .text(text)
                    .parse_mode(ParseMode::Html)
                    .reply_markup(phc::number_keyboard(
                        order_id,
                        phc::can_swap_more_by_id(&state, order_id).await,
                        false,
                    ))
                    .await
                    .ok();
            }

            bot.answer_callback_query(cb.id)
                .text(crate::html::popup(&format!(
                    "Смена {}: номер заменён",
                    outcome.attempts
                )))
                .await?;
        }
        Err(e) => {
            bot.answer_callback_query(cb.id)
                .text(crate::html::popup(&e))
                .show_alert(true)
                .await?;
        }
    }

    Ok(())
}

/// «Отменить»: работает только пока код не доставлен.
pub async fn cb_phc_cancel(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let data = cb.data.clone().unwrap_or_default();
    let order_id = split_id(&data, "phc:cancel:");

    let tg_id = cb.from.id.0 as i64;
    let user = crate::services::profile::upsert_user(
        &state,
        tg_id,
        cb.from.username.clone(),
        Some(cb.from.first_name.clone()),
        cb.from.last_name.clone(),
    )
    .await
    .unwrap_or(0);

    if user == 0 {
        return answer(&bot, &cb, "Заказ недоступен", true).await;
    }

    match phc::cancel_order(&state, order_id, user).await {
        Ok(outcome) => {
            let text = if outcome.refunded_cents > 0 {
                format!(
                    "{} Заказ #{} отменён. {} USDT вернулись на баланс.",
                    ce(&CLOSE),
                    order_id,
                    format_cents(outcome.refunded_cents)
                )
            } else {
                format!("{} Заказ #{} отменён.", ce(&CLOSE), order_id)
            };

            if let Some((chat_id, message_id)) = target(&cb) {
                bot.edit_message_text(chat_id, message_id)
                    .text(text)
                    .parse_mode(ParseMode::Html)
                    .reply_markup(back_to_menu())
                    .await
                    .ok();
            }

            bot.answer_callback_query(cb.id).await?;
        }
        Err(e) => {
            bot.answer_callback_query(cb.id)
                .text(crate::html::popup(&e))
                .show_alert(true)
                .await?;
        }
    }

    Ok(())
}

// ============================================================
// Вспомогательное
// ============================================================

/// Куда писать: чат и сообщение, из которого пришёл колбэк.
fn target(cb: &CallbackQuery) -> Option<(ChatId, MessageId)> {
    cb.message
        .as_ref()
        .map(|message| (message.chat().id, message.id()))
}

/// Ответ на колбэк: текст и, по желанию, в виде всплывающего окна.
async fn answer(bot: &Bot, cb: &CallbackQuery, text: &str, alert: bool) -> ResponseResult<()> {
    bot.answer_callback_query(cb.id.clone())
        .text(crate::html::popup(text))
        .show_alert(alert)
        .await?;
    Ok(())
}

/// id товара из колбэка (`phc:start:<id>` или `phc:countries:<id>`).
fn product_id_from(data: &str) -> Option<i32> {
    let rest = data
        .strip_prefix("phc:start:")
        .or_else(|| data.strip_prefix("phc:countries:"))?;
    rest.split(':').next().and_then(|v| v.parse().ok())
}

/// Страна из колбэка: `phc:ops:<country>` или `phc:country:<product_id>:<country>`.
fn split_country(data: &str) -> (Option<i32>, Option<String>) {
    let Some(rest) = data
        .strip_prefix("phc:ops:")
        .or_else(|| data.strip_prefix("phc:country:"))
    else {
        return (None, None);
    };

    let mut parts = rest.splitn(2, ':');
    let first = parts.next().unwrap_or("");
    match parts.next() {
        Some(country) => (first.parse().ok(), Some(country.to_string())),
        None => (None, Some(first.to_string())),
    }
}

/// Оператор из колбэка: `phc:operator:<product_id>:<index>`.
fn split_operator(data: &str) -> (Option<i32>, Option<usize>) {
    let Some(rest) = data.strip_prefix("phc:operator:") else {
        return (None, None);
    };

    let mut parts = rest.splitn(2, ':');
    let first = parts.next().unwrap_or("");
    let second = parts.next().unwrap_or("");
    (first.parse().ok(), second.parse().ok())
}

/// Что копируем: `phc:copy:<order_id>:phone|code`.
fn split_copy(data: &str) -> (i32, String) {
    let Some(rest) = data.strip_prefix("phc:copy:") else {
        return (0, String::new());
    };

    let mut parts = rest.splitn(2, ':');
    let order_id = parts.next().unwrap_or("").parse().unwrap_or(0);
    let what = parts.next().unwrap_or("phone").to_string();
    (order_id, what)
}

/// id заказа из колбэка: `phc:<что>:<order_id>`.
fn split_id(data: &str, prefix: &str) -> i32 {
    data.strip_prefix(prefix)
        .and_then(|rest| rest.split(':').next())
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

/// Оператор, по которому нажали кнопку: имя из сохранённого списка, цена — живая.
///
/// Имя берём по индексу из FSM-списка (он породил раскладку кнопок), а цену
/// пересчитываем по текущему прайсу: между экраном выбора и оплатом цена 5sim
/// плавает, и заказ по старой цене — это продажа в убыток. Индекс в живом
/// прайсе использовать нельзя: список отсортирован по цене и переставляется.
async fn chosen_operator(
    state: &AppState,
    tg_id: i64,
    country: &str,
    index: usize,
) -> Result<StoredOperator, String> {
    let raw = admin::fsm_get(state, tg_id, phc::FSM_OPERATORS)
        .await
        .ok()
        .flatten()
        .ok_or_else(|| "Выбери оператора ещё раз".to_string())?;

    let snapshot: Vec<StoredOperator> = serde_json::from_str(&raw).map_err(|e| {
        warn!("список операторов в FSM повреждён: {e}");
        "Выбери оператора ещё раз".to_string()
    })?;

    let name = snapshot
        .get(index)
        .map(|op| op.name.clone())
        .ok_or_else(|| "Выбери оператора ещё раз".to_string())?;

    let quotes = match phc::quotes(state).await {
        Ok(quotes) => quotes,
        Err(e) => {
            warn!("прайс 5sim не получили: {e}");
            return Err("Не удалось проверить цену. Попробуй ещё раз".to_string());
        }
    };

    let live = quotes
        .iter()
        .find(|c| c.code == country)
        .and_then(|c| c.operators.iter().find(|o| o.name == name));

    let Some(live) = live else {
        return Err(format!("{name} закончился у провайдера. Выбери другого"));
    };

    Ok(StoredOperator {
        name,
        price_cents: live.price_cents,
        buyer_price_cents: live.buyer_price_cents,
    })
}
