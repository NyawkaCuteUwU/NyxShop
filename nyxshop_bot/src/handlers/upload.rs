//! Загрузка аккаунтов админом и привязка партии к товару (ТЗ 7.9).
//!
//! Поток: «Открыть партию» → админ сыплет файлы (`.session`, `.zip`, архивы с
//! архивами внутри) → «Завершить» → выбор товара → единицы партии привязываются
//! к нему, а подписчики получают уведомление о поступлении. Пока партия не
//! привязана, товар в наличии не появляется — иначе продаём воздух.

use crate::handlers::common::{cb_chat, cb_msg};
use teloxide::prelude::*;
use teloxide::types::{FileId, ParseMode};
use tracing::{info, warn};

use crate::config::Settings;
use crate::emojis::*;
use crate::html::esc;
use crate::keyboards::*;
use crate::services::admin::{fsm_del, fsm_get, fsm_set};
use crate::services::{files, AppState};

/// Ключ FSM открытой партии у админа.
pub const UPLOAD_BATCH_KEY: &str = "admin_upload_batch";

/// Общий HTTP-клиент с таймаутами: без них скачивание файла могло висеть вечно
/// и держать обработчик бота.
fn http() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(120))
            .connect_timeout(std::time::Duration::from_secs(15))
            .build()
            .expect("клиент reqwest собирается всегда")
    })
}

/// Скачать документ из Telegram в память.
///
/// `Bot::download_file` в этом форке требует асинхронного `AsyncWrite`-получателя,
/// а файл на диске нам не нужен: тянем байты напрямую по `file/bot<token>/<path>`,
/// как и рекомендует Bot API.
/// Убрать токен из текста ошибки.
///
/// reqwest печатает в Display полный URL, а он у нас `…/file/bot<токен>/…`:
/// без этой правки токен уезжал и в лог, и в чат админа, и в сообщение об
/// ошибке. Компрометация токена = полный контроль над ботом.
fn mask_token(text: &str, token: &str) -> String {
    if token.is_empty() {
        return text.to_string();
    }
    text.replace(token, "[токен]")
}

async fn fetch_document(state: &AppState, file_id: &str) -> Result<Vec<u8>, String> {
    let info = state
        .bot
        .get_file(FileId(file_id.to_owned()))
        .await
        .map_err(|e| {
            format!(
                "getFile не сработал: {}",
                mask_token(&e.to_string(), &state.settings.bot_token)
            )
        })?;

    let path = if info.path.is_empty() {
        return Err("Telegram не отдал путь файла".into());
    } else {
        info.path
    };
    let url = format!(
        "https://api.telegram.org/file/bot{}/{path}",
        state.settings.bot_token
    );

    let max_mb = crate::services::settings::count(state, "max_file_size_mb")
        .await
        .max(1);
    let max_bytes = (max_mb as u64) * 1024 * 1024;

    let response = http().get(&url).send().await.map_err(|e| {
        format!(
            "не удалось скачать файл: {}",
            mask_token(&e.to_string(), &state.settings.bot_token)
        )
    })?;
    if !response.status().is_success() {
        return Err(format!("скачивание не удалось: {}", response.status()));
    }

    // Размер проверяем до чтения: файл на 200 МБ иначе целиком осел бы в памяти.
    if let Some(len) = response.content_length() {
        if len > max_bytes {
            return Err(format!("файл больше {max_mb} МБ"));
        }
    }

    let bytes = response.bytes().await.map_err(|e| {
        format!(
            "обрыв загрузки файла: {}",
            mask_token(&e.to_string(), &state.settings.bot_token)
        )
    })?;
    if bytes.len() as u64 > max_bytes {
        return Err(format!("файл больше {max_mb} МБ"));
    }

    Ok(bytes.to_vec())
}

/// Открыть партию под загрузку.
pub async fn cb_open(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
    _settings: Settings,
) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !crate::services::support::is_admin(&state, tg_id).await {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    let admin_id = crate::services::profile::upsert_user(
        &state,
        tg_id,
        cb.from.username.clone(),
        Some(cb.from.first_name.clone()),
        cb.from.last_name.clone(),
    )
    .await
    .unwrap_or(0);

    let batch_id = match files::open_batch(&state, admin_id).await {
        Ok(id) => id,
        Err(e) => {
            bot.answer_callback_query(cb.id)
                .text(crate::html::popup(&format!("Партию не открыть: {e}")))
                .show_alert(true)
                .await?;
            return Ok(());
        }
    };

    fsm_set(&state, tg_id, UPLOAD_BATCH_KEY, &batch_id.to_string())
        .await
        .ok();

    bot.edit_message_text(
        cb_chat(&cb.message, cb.from.id),
        cb_msg(&cb.message),
    )
    .text(format!(
        "{} <b>Партия #{batch_id} открыта</b>\n\nКидай файлы: `.session` по одному, `.zip` с аккаунтами (архивы в архиве тоже разворачиваются) или любой другой файл — он продаётся как есть, для товара типа «файл со склада». Готово — кнопка ниже.",
        ce(&ADMIN_UPLOAD)
    ))
    .parse_mode(ParseMode::Html)
    .reply_markup(kb(vec![
        vec![btn(&IN_STOCK, "Завершить загрузку", "adm:upload:finish")],
        vec![btn(&BACK, "Назад", "adm:menu")],
    ]))
    .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

/// Документ от админа: если партия открыта — принимаем файл в партию.
pub async fn msg_document(
    bot: Bot,
    msg: Message,
    state: AppState,
    _settings: Settings,
) -> ResponseResult<()> {
    let Some(document) = msg.document() else {
        return Ok(());
    };
    let Some(tg_id) = msg.from.as_ref().map(|u| u.id.0 as i64) else {
        return Ok(());
    };
    if !crate::services::support::is_admin(&state, tg_id).await {
        // Молчание на присланный файл выглядит как зависший бот: человек кидает
        // скриншот ошибки в переписку или поддержку и не получает ничего.
        bot.send_message(
            msg.chat.id,
            format!(
                "{} Файлы принимаю только в переписке по заказу или в обращении — напиши, пожалуйста, туда.",
                ce(&SUPPORT)
            ),
        )
        .parse_mode(ParseMode::Html)
        .await?;
        return Ok(());
    }

    let Ok(Some(batch_raw)) = fsm_get(&state, tg_id, UPLOAD_BATCH_KEY).await else {
        bot.send_message(
            msg.chat.id,
            "Сначала открой партию: Админка <tg-emoji emoji-id=\"5364174510708764528\">➡️</tg-emoji> <tg-emoji emoji-id=\"5453976908159016299\">📎</tg-emoji> Загрузка аккаунтов.",
        ).parse_mode(ParseMode::Html)
        .await?;
        return Ok(());
    };
    let Ok(batch_id) = batch_raw.parse::<i32>() else {
        return Ok(());
    };

    let filename = document
        .file_name
        .clone()
        .unwrap_or_else(|| format!("{}.session", document.file.id.0));

    let bytes = match fetch_document(&state, &document.file.id.0).await {
        Ok(bytes) => bytes,
        Err(e) => {
            warn!("{e}");
            bot.send_message(msg.chat.id, format!("Не смог скачать файл: {e}"))
                .await?;
            return Ok(());
        }
    };

    let report = match files::ingest(&state, batch_id, filename, bytes).await {
        Ok(report) => report,
        Err(e) => {
            bot.send_message(msg.chat.id, format!("Файл не принят: {e}"))
                .await?;
            return Ok(());
        }
    };

    let mut lines = vec![format!(
        "Партия #{batch_id}: принято {}, брак {}, дубликаты {}, файлов не-сессий {}",
        report.accepted,
        report.broken.len(),
        report.duplicates.len(),
        report.plain_files
    )];

    for reason in report.broken.iter().take(5) {
        lines.push(format!("• {reason}"));
    }
    if report.broken.len() > 5 {
        lines.push(format!("… и ещё {}", report.broken.len() - 5));
    }

    bot.send_message(msg.chat.id, lines.join("\n")).await?;
    Ok(())
}

/// Завершить загрузку: показать непривязанные партии.
pub async fn cb_finish(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
    _settings: Settings,
) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !crate::services::support::is_admin(&state, tg_id).await {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    fsm_del(&state, tg_id, UPLOAD_BATCH_KEY).await.ok();

    let batches = files::unlabeled_batches(&state, 10)
        .await
        .unwrap_or_default();
    let chat = cb_chat(&cb.message, cb.from.id);
    let message_id = cb_msg(&cb.message);

    if batches.is_empty() {
        bot.edit_message_text(chat, message_id)
            .text("Непривязанных партий нет.")
            .reply_markup(back_to_menu())
            .await?;
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    let mut rows: Vec<Vec<_>> = batches
        .into_iter()
        .map(|(id, count, created)| {
            vec![btn(
                &ADMIN_UPLOAD,
                &format!("#{id} — {count} шт. · {created}"),
                &format!("adm:batch:products:{id}"),
            )]
        })
        .collect();
    rows.push(vec![btn(&BACK, "В админку", "adm:menu")]);

    bot.edit_message_text(chat, message_id)
        .text(format!(
            "{} <b>Что привязать к товару?</b>\n\nПока партия не привязана, товар в наличии не светится.",
            ce(&ADMIN_PRODUCTS)
        ))
        .parse_mode(ParseMode::Html)
        .reply_markup(kb(rows))
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

/// Выбор товара для партии.
pub async fn cb_batch_products(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
    _settings: Settings,
) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !crate::services::support::is_admin(&state, tg_id).await {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    let batch_id = match last_number(cb.data.as_deref().unwrap_or("")) {
        Some(id) => id,
        None => {
            bot.answer_callback_query(cb.id).await?;
            return Ok(());
        }
    };

    let (sessions, plain) = files::batch_summary(&state, batch_id).await;
    let batch_units = sessions + plain;

    let products = state.get_all_products().await.unwrap_or_default();
    let mut rows: Vec<Vec<_>> = products
        .into_iter()
        .filter(|p| p.delivery().is_some_and(|d| d.is_stock()))
        .take(20)
        .map(|p| {
            // Тип товара в подписи кнопки: админ выбирает глазами, и «аккаунты»
            // с «файлом со склада» без подписи различить нельзя.
            let label = p.delivery().map(|d| d.label()).unwrap_or("без типа");
            vec![btn(
                &PRODUCT,
                &format!("{} · {label}", p.title),
                &format!("adm:batch:label:{batch_id}:{}", p.id),
            )]
        })
        .collect();

    if rows.is_empty() {
        bot.answer_callback_query(cb.id)
            .text("Сначала создай товар типа «аккаунты со склада» или «файл со склада».")
            .show_alert(true)
            .await?;
        return Ok(());
    }

    rows.push(vec![btn(&BACK, "Назад", "adm:upload:finish")]);

    bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
        .text(format!(
            "{} Партия #{batch_id} — какой это товар?\n\nФайлов в партии: {}",
            ce(&ADMIN_UPLOAD),
            batch_units
        ))
        .parse_mode(ParseMode::Html)
        .reply_markup(kb(rows))
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

/// Привязать партию к товару и уведомить подписчиков.
pub async fn cb_batch_label(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
    _settings: Settings,
) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !crate::services::support::is_admin(&state, tg_id).await {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    let admin_id = crate::services::profile::upsert_user(
        &state,
        tg_id,
        cb.from.username.clone(),
        Some(cb.from.first_name.clone()),
        cb.from.last_name.clone(),
    )
    .await
    .unwrap_or(0);

    let parts: Vec<&str> = cb.data.as_deref().unwrap_or("").split(':').collect();
    let (Some(batch_id), Some(product_id)) = (
        parts.get(3).and_then(|s| s.parse::<i32>().ok()),
        parts.get(4).and_then(|s| s.parse::<i32>().ok()),
    ) else {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    };

    // Привязать партию можно только к складскому товару. Проверка не в кнопке,
    // а здесь: callback_data можно подделать, и партия уехала бы в товар без
    // склада — а её единицы остались бы висеть «в наличии» навсегда.
    let product = state.get_product(product_id).await.ok().flatten();
    match product.as_ref().and_then(|p| p.delivery()) {
        Some(d) if d.is_stock() => {}
        Some(d) => {
            bot.answer_callback_query(cb.id)
                .text(crate::html::popup(&format!(
                    "К товару «{}» партия не подходит: он не со склада.",
                    d.label()
                )))
                .show_alert(true)
                .await?;
            return Ok(());
        }
        None => {
            bot.answer_callback_query(cb.id)
                .text("У товара не настроен тип выдачи — партию привязать нельзя.")
                .show_alert(true)
                .await?;
            return Ok(());
        }
    }

    let (count, subscribers) =
        match files::label_batch(&state, batch_id, product_id, admin_id).await {
            Ok(result) => result,
            Err(e) => {
                bot.answer_callback_query(cb.id)
                    .text(crate::html::popup(&format!("Не привязал: {e}")))
                    .show_alert(true)
                    .await?;
                return Ok(());
            }
        };

    let title = product
        .as_ref()
        .map(|p| p.title.clone())
        .unwrap_or_default();

    info!("партия #{batch_id} привязана к «{title}»: {count} шт.");

    // Предупреждение о несовпадении: покупатель товара «аккаунты со склада» не
    // может получить `.txt`, но партия уже легла в продажу. Молча привязать —
    // значит оставить разбор покупателю через поддержку.
    //
    // Только смешанная партия: TData целиком лежит обычными файлами, и это
    // нормальный аккаунт, а не ошибка.
    let (sessions, plain) = files::batch_summary(&state, batch_id).await;
    let mismatch = match product.as_ref().and_then(|p| p.delivery()) {
        Some(crate::models::Delivery::Acc) if sessions > 0 && plain > 0 => Some(format!(
            "\n\nВнимание: в партии смешаны сессии ({sessions}) и обычные файлы ({plain}). Покупатель получит и то, и другое."
        )),
        Some(crate::models::Delivery::Acc) if sessions == 0 && plain > 0 => Some(format!(
            "\n\nВнимание: в партии нет ни одной сессии `.session` ({plain} обычных файлов). Если это не TData — проверь, что загрузилось."
        )),
        Some(crate::models::Delivery::Other) if sessions > 0 && plain == 0 => Some(format!(
            "\n\nВнимание: товар «файл со склада», а в партии только сессии ({sessions} шт.) — возможно, это товар «аккаунты»."
        )),
        _ => None,
    };
    let mismatch = mismatch.unwrap_or_default();

    // Подписчиков уже удалили в транзакции привязки, так что повторного
    // уведомления о той же партии не будет.
    let notified = subscribers.len();
    for user_id in subscribers {
        let tg: Option<i64> = sqlx::query_scalar("SELECT tg_id FROM users WHERE id = $1")
            .bind(user_id)
            .fetch_optional(state.db.inner())
            .await
            .unwrap_or(None);

        if let Some(tg) = tg {
            let _ = bot
                .send_message(
                    ChatId(tg),
                    format!(
                        "{} «{}» снова в наличии — заглянешь?",
                        ce(&IN_STOCK),
                        esc(&title)
                    ),
                )
                .parse_mode(ParseMode::Html)
                .await;
        }
    }

    bot.edit_message_text(
        cb_chat(&cb.message, cb.from.id),
        cb_msg(&cb.message),
    )
    .text(format!(
        "{} <b>Партия #{batch_id}</b> привязана к «{}»: {count} шт.\nПодписчиков уведомлено: {notified}.{mismatch}",
        ce(&ADMIN_UPLOAD),
        esc(&title)
    ))
    .parse_mode(ParseMode::Html)
    .reply_markup(back_to_menu())
    .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

/// Последнее число в callback-данных (`adm:batch:products:12` → 12).
fn last_number(data: &str) -> Option<i32> {
    data.rsplit(':').next().and_then(|s| s.parse::<i32>().ok())
}
