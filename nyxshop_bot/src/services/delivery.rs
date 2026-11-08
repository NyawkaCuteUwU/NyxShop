//! Выдача купленных аккаунтов (ТЗ 7.5).
//!
//! Раньше в Rust-версии этого модуля не было вовсе: заказ помечался completed,
//! единицы товара уходили в sold, а файлы покупатель не получал. Здесь — то, ради
//! чего магазин существует: оплатил → получил документ в личку.
//!
//! Файл расшифровывается в памяти и отдаётся `InputFile::memory`: на диск ничего
//! не пишем, следов в temp-каталоге не остаётся.

use teloxide::prelude::*;
use teloxide::types::InputFile;
use tracing::{error, info, warn};

use crate::services::{files, AppState};

/// Пауза между повторными раздачами файлов одного заказа, минуты.
///
/// Каждая раздача расшифровывает все файлы и грузит их в Telegram, а подряд
/// десять одинаковых сообщений в чате покупателя — это и трафик, и риск, что
/// чужой человек посмотрит экран через плечо.
const RESEND_COOLDOWN_MIN: i64 = 5;

/// Пауза между сообщениями одной выдачи, миллисекунды.
///
/// Telegram разрешает боту примерно одно сообщение в секунду в один чат.
/// Без паузы выдача двадцати файлов упирается в 429, и половина товара молча
/// не доходит: покупателю пишут «отправил 20 из 20», а файлов он видит десять.
const SEND_PAUSE_MS: u64 = 1_100;

#[derive(Debug, Default)]
pub struct Outcome {
    pub sent: usize,
    /// (item_id, причина) — чтобы покупатель и админ видели, что именно не дошло.
    pub failed: Vec<(i32, String)>,
    /// Сколько единиц отдали файлом, но не отдали содержимым. Файл у покупателя
    /// есть, поэтому это не «товар не доставлен» — но сообщение про это тоже
    /// не должно молчать.
    pub content_failed: usize,
}

/// Тип выдачи, зафиксированный заказом.
///
/// У заказов, оформленных до появления `delivery_kind`, берём тип товара.
async fn order_delivery(state: &AppState, order_id: i32) -> Option<crate::models::Delivery> {
    let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT delivery_kind, (SELECT p.kind FROM products p WHERE p.id = orders.product_id) FROM orders WHERE id = $1",
    )
    .bind(order_id)
    .fetch_optional(state.db.inner())
    .await
    .ok()
    .flatten();

    let (delivery_kind, product_kind) = row?;
    delivery_kind
        .as_deref()
        .and_then(crate::models::Delivery::parse)
        .or_else(|| {
            product_kind
                .as_deref()
                .and_then(crate::models::Delivery::parse)
        })
}

/// Содержимое файла как текст — если это вообще текст.
///
/// Двоичные файлы (картинки, архивы, сессии) текстом не являются, и вставить их
/// в сообщение нельзя: Telegram отвергнет битые байты. Ограничение по длине —
/// по лимиту сообщения, всё, что длиннее, покупатель откроет в самом файле.
fn as_text(bytes: &[u8]) -> Option<String> {
    const MAX_CHARS: usize = 3000;

    if bytes.is_empty() || bytes.contains(&0) {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?.trim();
    if text.is_empty() || text.chars().count() > MAX_CHARS {
        return None;
    }
    Some(text.to_string())
}

pub async fn deliver_order(state: &AppState, order_id: i32) -> Result<Outcome, String> {
    let buyer_tg_id: Option<i64> = sqlx::query_scalar(
        r#"
        SELECT u.tg_id
        FROM orders o
        JOIN users u ON u.id = o.buyer_id
        WHERE o.id = $1
        "#,
    )
    .bind(order_id)
    .fetch_optional(state.db.inner())
    .await
    .map_err(|e| e.to_string())?;

    let Some(tg_id) = buyer_tg_id else {
        return Err(format!(
            "заказ #{order_id} не найден — кому выдавать, неизвестно"
        ));
    };

    let items = files::items_of_order(state, order_id).await?;
    if items.is_empty() {
        // Автовыдача имеет смысл только файловым заказам; смена номера и
        // полуавтоматика приходят позже, и отсутствие файлов там — норма.
        let kind: Option<String> = sqlx::query_scalar("SELECT kind FROM orders WHERE id = $1")
            .bind(order_id)
            .fetch_optional(state.db.inner())
            .await
            .map_err(|e| e.to_string())?;
        return match kind.as_deref() {
            Some("auto") => Err(format!("заказу #{order_id} назначено 0 единиц товара")),
            _ => Ok(Outcome::default()),
        };
    }

    let mut outcome = Outcome::default();
    let chat = ChatId(tg_id);
    let delivery = order_delivery(state, order_id).await;
    // Содержимое файла показываем текстом только там, где файл и есть товар:
    // у товара «файл со склада» это часто список ссылок, и в документе ссылка
    // не кликается. У аккаунтов (в т.ч. TData-файлов) содержимое — мусор, а
    // для TData это ещё и содержимое закрытых файлов клиента.
    let show_content = delivery == Some(crate::models::Delivery::Other);

    for (item_id, file_id, _filename, _kind) in items {
        let (name, bytes) = match files::load_for_delivery(state, file_id).await {
            Ok(pair) => pair,
            Err(e) => {
                error!("заказ #{order_id}: файл {file_id} не расшифрован: {e}");
                outcome.failed.push((item_id, e));
                continue;
            }
        };

        let caption = if name.trim().is_empty() {
            "account.session".to_string()
        } else {
            name.clone()
        };

        // Текст читаем до отправки: байты потом уходят в документ целиком, и
        // копировать расшифрованную сессию ради проверки не нужно.
        let content = if show_content { as_text(&bytes) } else { None };

        match state
            .bot
            .send_document(chat, InputFile::memory(bytes).file_name(caption))
            .await
        {
            Ok(_) => outcome.sent += 1,
            Err(e) => {
                warn!("заказ #{order_id}: не удалось отправить файл {item_id}: {e}");
                outcome
                    .failed
                    .push((item_id, format!("Telegram не принял файл: {e}")));
            }
        }

        if let Some(text) = content {
            // Без `<code>`: внутри моноширинного блока Telegram не делает ссылки
            // кликабельными, а это ровно то, ради чего товар «файл» и покупают.
            let message = format!(
                "{} Содержимое файла <b>{}</b>:\n\n{}",
                crate::emojis::ce(&crate::emojis::FILE),
                crate::html::esc(&name),
                crate::html::esc(&text)
            );
            if let Err(e) = state
                .bot
                .send_message(chat, crate::html::fit(&message))
                .parse_mode(teloxide::types::ParseMode::Html)
                .await
            {
                warn!("заказ #{order_id}: содержимое файла {item_id} не отправили: {e}");
                // Ошибка содержимого — не «файл не дошёл»: файл у покупателя уже
                // есть. Но молчать об этом тоже нельзя, иначе он не узнает, что
                // ссылки из файла он не видит.
                outcome.content_failed += 1;
            }
        }

        // Telegram не даёт больше одного сообщения в секунду в один чат.
        tokio::time::sleep(std::time::Duration::from_millis(SEND_PAUSE_MS)).await;
    }

    if !outcome.failed.is_empty() {
        let _ = state.alerts.send(format!(
            "{} Выдача заказа #{order_id}: отправлено {}, не выдано {}. Причина первой: {}",
            crate::emojis::ce(&crate::emojis::ALERT),
            outcome.sent,
            outcome.failed.len(),
            crate::html::esc(
                &outcome
                    .failed
                    .first()
                    .map(|(_, r)| r.clone())
                    .unwrap_or_default()
            )
        ));
    }

    info!(
        "заказ #{order_id}: выдано {} файлов, не выдано {}",
        outcome.sent,
        outcome.failed.len()
    );
    Ok(outcome)
}

/// Выдать файлы и написать покупателю, что именно получилось.
/// Пользовательский вывод собран здесь, чтобы обе ветки оплаты (вебхук и баланс)
/// не разводили тексты по двум местам.
pub async fn deliver_and_notify(state: &AppState, order_id: i32) {
    let tg_id: Option<i64> = sqlx::query_scalar(
        "SELECT u.tg_id FROM orders o JOIN users u ON u.id = o.buyer_id WHERE o.id = $1",
    )
    .bind(order_id)
    .fetch_optional(state.db.inner())
    .await
    .ok()
    .flatten();

    let outcome = match deliver_order(state, order_id).await {
        Ok(outcome) => outcome,
        Err(e) => {
            error!("заказ #{order_id}: выдача не состоялась: {e}");
            return;
        }
    };

    let Some(tg_id) = tg_id else { return };
    let chat = ChatId(tg_id);
    let warranty = crate::services::settings::warranty_days(state).await;

    // Гарантия обещается только там, где она есть: у товара «файл со склада»
    // менять нечего, и писать про неработающий аккаунт — значит врать. Тип
    // берём зафиксированный в заказе, а не текущий у товара.
    let is_account = order_delivery(state, order_id).await == Some(crate::models::Delivery::Acc);

    let text = if outcome.failed.is_empty() && outcome.sent == 0 {
        // Ноль отправлено и ноль не отправлено — это не успех. Так бывает у
        // заказов без файлов (например, оплата смены номера с баланса), и
        // «файлы выше» было бы прямой ложью.
        format!("Заказ #{order_id} оплачен. Как будет готово — напишу сюда.")
    } else if outcome.failed.is_empty() {
        let tail = if is_account {
            format!(
                "\nГарантия {warranty} дн.: если аккаунт не заработал — напиши в поддержку, заменим."
            )
        } else {
            String::new()
        };
        // Файлы дошли, но их содержимое — нет: об этом тоже говорим, иначе
        // покупатель не заметит, что ссылки из файла не прислали.
        let content_tail = if outcome.content_failed > 0 {
            format!(
                "\nФайлы пришли, а вот содержимое {} шт. — не отправилось. Напиши в поддержку, пришлём текстом.",
                outcome.content_failed
            )
        } else {
            String::new()
        };
        format!("Готово — заказ #{order_id}. Файлы выше.{tail}{content_tail}")
    } else {
        format!(
            "Заказ #{order_id}: отправил {} из {}, часть не дошла. Нажми «Файлы ещё раз» или напиши в поддержку.",
            outcome.sent,
            outcome.sent + outcome.failed.len()
        )
    };

    state.bot.send_message(chat, text).await.ok();
}

/// Сообщить покупателю, что деньги за отменённый заказ вернулись на баланс.
pub async fn notify_refund(state: &AppState, order_id: i32, amount_cents: i64) {
    let tg_id: Option<i64> = sqlx::query_scalar(
        "SELECT u.tg_id FROM orders o JOIN users u ON u.id = o.buyer_id WHERE o.id = $1",
    )
    .bind(order_id)
    .fetch_optional(state.db.inner())
    .await
    .ok()
    .flatten();

    let Some(tg_id) = tg_id else { return };
    state.bot.send_message(
        ChatId(tg_id),
        format!(
            "Заказ #{order_id} отменили до оплаты, но счёт уже был оплачен. Деньги вернулись на баланс: {} USDT.",
            crate::money::format_cents(amount_cents)
        ),
    )
    .await
    .ok();
}

/// Повторная выдача по кнопке: покупателю не нужно писать в поддержку, если
/// Telegram отрезал одно сообщение.
pub async fn resend(state: &AppState, order_id: i32, buyer_id: i32) -> Result<Outcome, String> {
    let order: Option<(i32, String)> =
        sqlx::query_as("SELECT buyer_id, status FROM orders WHERE id = $1")
            .bind(order_id)
            .fetch_optional(state.db.inner())
            .await
            .map_err(|e| e.to_string())?;

    let Some((owner, status)) = order else {
        return Err("заказ не найден".into());
    };
    if owner != buyer_id {
        return Err("это не твой заказ".into());
    }
    // Только оплаченный и не отозванный заказ: после возврата по арбитражу
    // покупатель уже получил деньги, и повторная выдача дала бы ему и товар,
    // и возврат.
    if status != "completed" {
        return Err(
            "Заказ уже закрыт — файлы повторно не пришлются. Если что-то не дошло, напиши в поддержку."
                .into(),
        );
    }

    // Право на файлы не зависит от гарантии: сброс сессии обнуляет гарантию, а
    // не саму покупку, и после него покупатель должен уметь докачать то, что
    // не дошло. От бесконечных повторных раздач держит пауза ниже.
    let last: Option<String> = sqlx::query_scalar(
        r#"
        SELECT json_extract(COALESCE(NULLIF(meta, ''), '{}'), '$.last_resend_at')
        FROM orders WHERE id = $1
        "#,
    )
    .bind(order_id)
    .fetch_optional(state.db.inner())
    .await
    .ok()
    .flatten();

    if let Some(last) = last {
        let passed = chrono::DateTime::parse_from_rfc3339(&last)
            .map(|t| {
                chrono::Utc::now()
                    .signed_duration_since(t.with_timezone(&chrono::Utc))
                    .num_minutes()
            })
            .unwrap_or(RESEND_COOLDOWN_MIN);

        if passed < RESEND_COOLDOWN_MIN {
            // Считаем остаток, а не пишем «минуту назад»: пауза настраивается,
            // и человек должен видеть, сколько ещё ждать.
            return Err(format!(
                "Файлы уже поехали — новая выдача через {} мин.",
                RESEND_COOLDOWN_MIN - passed
            ));
        }
    }

    sqlx::query(
        r#"
        UPDATE orders
        SET meta = json_set(COALESCE(NULLIF(meta, ''), '{}'), '$.last_resend_at',
                             strftime('%Y-%m-%dT%H:%M:%SZ','now'))
        WHERE id = $1
        "#,
    )
    .bind(order_id)
    .execute(state.db.inner())
    .await
    .map_err(|e| e.to_string())?;

    deliver_order(state, order_id).await
}
