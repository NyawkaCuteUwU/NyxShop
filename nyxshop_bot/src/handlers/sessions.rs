//! Экраны выданного аккаунта: номер, гарантия и сброс сессии (ТЗ 7.5, 11).
//!
//! Полуавтоматика и файлы идут своими путями, а здесь покупатель смотрит, что
//! бот знает о его аккаунте, и может сбросить сессию — осознанно, с предупреждением
//! об обнулении гарантии.

use teloxide::{
    prelude::*,
    types::{ButtonStyle, InlineKeyboardButton, ParseMode},
};

use crate::emojis::*;
use crate::html::esc;
use crate::keyboards::*;
use crate::services::{files, settings as settings_svc, AppState};

/// Заказ и его покупатель — проверяем на каждом экране.
async fn order_owner(state: &AppState, order_id: i32) -> Option<(i32, String)> {
    sqlx::query_as::<_, (i32, String)>("SELECT buyer_id, status FROM orders WHERE id = $1")
        .bind(order_id)
        .fetch_optional(state.db.inner())
        .await
        .ok()
        .flatten()
}

/// Внутренний id пользователя по колбэку, с записью, если его ещё нет в базе.
async fn caller(state: &AppState, cb: &CallbackQuery) -> i32 {
    crate::services::profile::upsert_user(
        state,
        cb.from.id.0 as i64,
        cb.from.username.clone(),
        Some(cb.from.first_name.clone()),
        cb.from.last_name.clone(),
    )
    .await
    .unwrap_or(0)
}

fn item_id(cb: &CallbackQuery, prefix: &str) -> i32 {
    cb.data
        .as_deref()
        .and_then(|data| data.strip_prefix(prefix))
        .and_then(|rest| rest.parse().ok())
        .unwrap_or(0)
}

async fn alert(bot: &Bot, cb: &CallbackQuery, text: &str) -> ResponseResult<()> {
    bot.answer_callback_query(cb.id.clone())
        .text(crate::html::popup(text))
        .show_alert(true)
        .await
        .map(|_| ())
}

async fn render(bot: &Bot, cb: &CallbackQuery, text: String, rows: Vec<Vec<InlineKeyboardButton>>) {
    let Some(message) = cb.message.as_ref() else {
        return;
    };
    let text = crate::html::fit(&text);
    bot.edit_message_text(message.chat().id, message.id())
        .text(text)
        .parse_mode(ParseMode::Html)
        .reply_markup(kb(rows))
        .await
        .ok();
}

/// Что известно о позиции: файл, вид сессии, остатки гарантии.
async fn item_lines(
    state: &AppState,
    order_id: i32,
    item_id: i32,
) -> (Vec<String>, Vec<Vec<InlineKeyboardButton>>) {
    let mut lines = Vec::new();
    let mut rows: Vec<Vec<InlineKeyboardButton>> = Vec::new();

    let meta = files::session_meta(state, item_id).await.unwrap_or(None);
    let days = files::warranty_days_left(state, order_id).await;

    match meta {
        Some(meta) => {
            lines.push(format!("Вид: {}", kind_label(&meta.kind)));
            if let Some(phone) = &meta.phone {
                lines.push(format!("Номер: <code>{}</code>", esc(phone)));
                rows.push(vec![btn(
                    &PHONE,
                    "Показать номер",
                    &format!("sess:phone:{item_id}"),
                )]);
            }
            if let Some(dc) = meta.dc_id {
                lines.push(format!("DC: {dc}"));
            }
        }
        None => lines.push("Данных сессии по этой позиции нет.".to_string()),
    }

    lines.push(if days > 0 {
        format!("Гарантия: ещё {days} дн.")
    } else {
        "Гарантия: сброшена или истекла.".to_string()
    });

    rows.push(vec![btn_color(
        &DELETE,
        ButtonStyle::Danger,
        "Сбросить сессию",
        &format!("sess:reset:{item_id}"),
    )]);

    (lines, rows)
}

fn kind_label(kind: &str) -> &'static str {
    match kind {
        files::KIND_SESSION => "сессия Telegram (.session)",
        "phone_code" => "номер и код входа",
        "tdata" => "TData (только файлом)",
        _ => "файл без сессии",
    }
}

/// Меню аккаунта по заказу.
pub async fn menu(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let order_id = item_id(&cb, "sess:menu:");
    let user = caller(&state, &cb).await;

    let Some((buyer_id, status)) = order_owner(&state, order_id).await else {
        return alert(&bot, &cb, "Заказ не найден").await;
    };
    if buyer_id != user {
        return alert(&bot, &cb, "Это не твой заказ.").await;
    }
    if status != "completed" {
        return alert(&bot, &cb, "Аккаунт появится после оплаты.").await;
    }
    // Экран обещает гарантию и сброс сессии. У товара «файл со склада» ни того,
    // ни другого нет, и кнопка сюда могла остаться в старом сообщении.
    if !order_is_account(&state, order_id).await {
        return alert(
            &bot,
            &cb,
            "Здесь нет аккаунтов — по этому заказу выдан файл.",
        )
        .await;
    }

    let items = files::items_of_order(&state, order_id)
        .await
        .unwrap_or_default();
    if items.is_empty() {
        return alert(&bot, &cb, "В заказе нет выданных позиций.").await;
    }

    let warranty = settings_svc::warranty_days(&state).await;
    let mut lines = vec![
        format!("{} <b>Аккаунт по заказу #{order_id}</b>", ce(&KEY)),
        String::new(),
        format!(
            "Гарантия — {warranty} дн. с выдачи. Она на замену аккаунта; сам аккаунт остаётся твоим."
        ),
        String::new(),
    ];
    let mut rows: Vec<Vec<InlineKeyboardButton>> = Vec::new();

    // Позиций обычно одна-две: показываем каждую со своими кнопками.
    for (index, (item_id, _file_id, filename, _kind)) in items.iter().take(4).enumerate() {
        lines.push(format!("<b>{}) {}</b>", index + 1, esc(filename)));
        let (item_lines, item_rows) = item_lines(&state, order_id, *item_id).await;
        lines.extend(item_lines);
        rows.extend(item_rows);
        lines.push(String::new());
    }

    rows.push(vec![btn(&ORDERS, "Мои заказы", "orders:list:0")]);
    render(&bot, &cb, lines.join("\n"), rows).await;
    bot.answer_callback_query(cb.id).await.map(|_| ())
}

/// Показать номер целиком: покупателю важно, что аккаунт именно его.
pub async fn phone(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let item = item_id(&cb, "sess:phone:");
    let user = caller(&state, &cb).await;
    if !files::item_owned_by(&state, item, user)
        .await
        .unwrap_or(false)
    {
        return alert(&bot, &cb, "Эта позиция не твоя.").await;
    }

    let Some(meta) = files::session_meta(&state, item).await.unwrap_or(None) else {
        return alert(&bot, &cb, "Позиция не найдена.").await;
    };
    let order = order_of_item(&state, item).await;
    if !order_is_account(&state, order).await {
        return alert(
            &bot,
            &cb,
            "Здесь нет аккаунтов — по этому заказу выдан файл.",
        )
        .await;
    }
    let Some(phone) = meta.phone else {
        return alert(&bot, &cb, "Номер для этой позиции не загружен.").await;
    };

    let mut lines = vec![
        format!("{} Номер аккаунта", ce(&PHONE)),
        String::new(),
        format!("<code>{}</code>", esc(&phone)),
    ];
    if let Some(api_id) = meta.api_id {
        lines.push(format!("api_id: <code>{api_id}</code>"));
    }
    lines.push(String::new());
    lines.push("Если код приходит не тебе — нажми «Сбросить сессию».".to_string());

    render(
        &bot,
        &cb,
        lines.join("\n"),
        vec![vec![btn(&BACK, "Назад", &format!("sess:menu:{order}"))]],
    )
    .await;
    bot.answer_callback_query(cb.id).await.map(|_| ())
}

async fn order_of_item(state: &AppState, item_id: i32) -> i32 {
    sqlx::query_scalar::<_, i32>("SELECT order_id FROM product_items WHERE id = $1")
        .bind(item_id)
        .fetch_optional(state.db.inner())
        .await
        .unwrap_or(None)
        .unwrap_or_default()
}

/// Аккаунт ли этот заказ — по типу, зафиксированному в самом заказе.
///
/// Гарантия, сброс сессии и «показать номер» относятся к аккаунту. У товара
/// «файл со склада» их нет, и кнопка, оставшаяся в старом сообщении, не должна
/// притворяться, что аккаунт есть.
async fn order_is_account(state: &AppState, order_id: i32) -> bool {
    let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
        r#"
        SELECT o.delivery_kind,
               (SELECT p.kind FROM products p WHERE p.id = o.product_id)
        FROM orders o
        WHERE o.id = $1
        "#,
    )
    .bind(order_id)
    .fetch_optional(state.db.inner())
    .await
    .ok()
    .flatten();

    let Some((delivery_kind, product_kind)) = row else {
        return false;
    };
    delivery_kind
        .as_deref()
        .and_then(crate::models::Delivery::parse)
        .or_else(|| {
            product_kind
                .as_deref()
                .and_then(crate::models::Delivery::parse)
        })
        .is_some_and(|d| d.is_account())
}

/// Первый тап по «Сбросить»: только предупреждение, без действия.
pub async fn reset_ask(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let item = item_id(&cb, "sess:reset:");
    let user = caller(&state, &cb).await;
    if !files::item_owned_by(&state, item, user)
        .await
        .unwrap_or(false)
    {
        return alert(&bot, &cb, "Эта позиция не твоя.").await;
    }

    let order = order_of_item(&state, item).await;
    if !order_is_account(&state, order).await {
        return alert(
            &bot,
            &cb,
            "Здесь нет аккаунтов — по этому заказу выдан файл.",
        )
        .await;
    }
    render(
        &bot,
        &cb,
        format!(
            "{} <b>Сбросить сессию?</b>\n\nСессия станет недействительной, а гарантия на этот аккаунт обнулится — вернуть её нельзя.\n\nДелать только если аккаунт уже перехвачен или ты сам вышел из всех устройств.",
            ce(&ALERT)
        ),
        vec![
            vec![btn_color(
                &DELETE,
                ButtonStyle::Danger,
                "Да, сбросить",
                &format!("sess:reset_yes:{item}"),
            )],
            vec![btn(&BACK, "Отмена", &format!("sess:menu:{order}"))],
        ],
    )
    .await;
    bot.answer_callback_query(cb.id).await.map(|_| ())
}

/// Подтверждение сброса: гарантия обнуляется, счётчик растёт.
pub async fn reset_yes(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let item = item_id(&cb, "sess:reset_yes:");
    let user = caller(&state, &cb).await;
    if !files::item_owned_by(&state, item, user)
        .await
        .unwrap_or(false)
    {
        return alert(&bot, &cb, "Эта позиция не твоя.").await;
    }

    let order = order_of_item(&state, item).await;
    if !order_is_account(&state, order).await {
        return alert(
            &bot,
            &cb,
            "Здесь нет аккаунтов — по этому заказу выдан файл.",
        )
        .await;
    }
    if let Err(e) = files::register_session_reset(&state, item).await {
        tracing::warn!("сброс сессии позиции #{item} не удался: {e}");
        return alert(&bot, &cb, "Не получилось сбросить, попробуй ещё раз.").await;
    }

    render(
        &bot,
        &cb,
        format!(
            "{} Сессию сбросили. Гарантия по этому аккаунту обнулена.\n\nЕсли доступ нужен снова — закажи аккаунт ещё раз.",
            ce(&CROSS)
        ),
        vec![vec![btn(&BACK, "Назад", &format!("sess:menu:{order}"))]],
    )
    .await;
    bot.answer_callback_query(cb.id).await.map(|_| ())
}
