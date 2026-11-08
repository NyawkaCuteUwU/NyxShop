//! Смена номера: заказ, покупка номера, свапы, анти-абуз, возвраты (ТЗ 7.6).
//!
//! Модель — «релей»: бот покупает номер у 5sim, отдаёт его покупателю и сам
//! привозит SMS-код. Смену номера в Telegram покупатель делает руками, в
//! официальном приложении; бот в аккаунт не лезет.
//!
//! Деньги — целыми центами (см. crate::money). Возврат всегда на balance_buyer
//! и ровно один раз: строка в transactions с type='refund' — защита от двойного
//! возврата, а сам UPDATE заказа в той же транзакции — защита от гонки с
//! кнопкой «Отменить».
//!
//! Порядок в базе: сначала пишем (UPDATE), потом читаем. Транзакция SQLite,
//! начатая с SELECT, может отлететь с SQLITE_BUSY_SNAPSHOT — busy_timeout
//! это не спасает.

use chrono::{DateTime, Duration, TimeZone, Utc};
use serde_json::{json, Value};
use teloxide::prelude::*;
use teloxide::types::ParseMode;
use tracing::{info, warn};

use crate::emojis::{
    ce, ALERT, ARROW, BACK, CLOSE, COPY, HOURGLASS, KEY, LIGHTNING, PHONE, REPEAT, SUPPORT,
};
use crate::keyboards::{btn, btn_color, kb};
use crate::money::{fee_cents, format_cents};
use crate::services::{settings, sms, AppState};
use teloxide::types::ButtonStyle;

/// Ключи FSM для выбора страны и оператора.
///
/// Имена операторов в callback_data не влезают: Telegram режет их до 64 байт,
/// а у 5sim есть страны вроде `united_arab_emirates`. Поэтому страна и
/// оператор хранятся в FSM, а кнопка несёт короткий индекс.
pub const FSM_PRODUCT: &str = "phc_product";
pub const FSM_COUNTRY: &str = "phc_country";
pub const FSM_OPERATORS: &str = "phc_operators";

/// Заказ смены номера в том виде, в каком он нужен сервису.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PhoneOrder {
    pub id: i32,
    pub buyer_id: i32,
    pub status: String,
    pub phone_number: Option<String>,
    pub sim_order_id: Option<String>,
    pub sim_attempts: i64,
    pub code_delivered_at: Option<String>,
    pub code_text: Option<String>,
    pub meta: Option<String>,
    pub paid_at: Option<String>,
    pub created_at: String,
    pub buyer_tg_id: i64,
}

/// Страна с операторами и ценами для покупателя.
#[derive(Debug, Clone)]
pub struct CountryQuote {
    pub code: String,
    pub title: String,
    /// Средняя цена с наценкой сервиса, в центах.
    pub buyer_price_cents: i64,
    pub operators: Vec<OperatorQuote>,
}

/// Оператор и его цена.
#[derive(Debug, Clone)]
pub struct OperatorQuote {
    pub name: String,
    /// Цена провайдера, в центах.
    pub price_cents: i64,
    /// Цена с наценкой сервиса, в центах.
    pub buyer_price_cents: i64,
}

/// Итог смены номера: что показать покупателю.
#[derive(Debug, Clone)]
pub struct SwapOutcome {
    pub phone: String,
    pub attempts: i64,
    pub remaining_sec: i64,
}

/// Итог отмены: сколько вернули на баланс.
#[derive(Debug, Clone)]
pub struct CancelOutcome {
    pub refunded_cents: i64,
}

// ============================================================
// Прайс-лист
// ============================================================

/// Страны и операторы с ценами для покупателя.
///
/// Средняя цена по операторам страны — как на кнопке выбора (ТЗ 7.6.2):
/// `avg_5sim × (1 + margin%)`.
pub async fn quotes(state: &AppState) -> Result<Vec<CountryQuote>, String> {
    let table = sms::price_table(state).await.map_err(|e| e.to_string())?;

    let mut out: Vec<CountryQuote> = Vec::new();
    for country in table {
        if country.operators.is_empty() {
            continue;
        }

        let sum: i64 = country.operators.iter().map(|o| o.price_cents).sum();
        let count = country.operators.len() as i64;
        // Среднее округляем половинкой вверх, как Python-версия (quantize 0.01).
        let avg = (sum + count / 2) / count;

        let mut operators: Vec<OperatorQuote> = Vec::new();
        for operator in country.operators {
            let buyer_price_cents = sms::price_for_buyer(state, operator.price_cents).await;
            operators.push(OperatorQuote {
                name: operator.name,
                price_cents: operator.price_cents,
                buyer_price_cents,
            });
        }

        out.push(CountryQuote {
            code: country.country.clone(),
            title: country_title(&country.country),
            buyer_price_cents: sms::price_for_buyer(state, avg).await,
            operators,
        });
    }

    // Дешёвые страны — сверху, как в оригинале.
    out.sort_by_key(|c| c.buyer_price_cents);
    Ok(out)
}

/// «russia» -> «Russia», «united_arab_emirates» -> «United Arab Emirates».
pub fn country_title(code: &str) -> String {
    code.split(['_', '-'])
        .filter(|word| !word.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

// ============================================================
// Заказ
// ============================================================

/// Создать заказ на смену номера.
///
/// Цена — в центах и уже с наценкой. Промокод не применяется: цена динамическая.
pub async fn create_order(
    state: &AppState,
    buyer_id: i32,
    product_id: i32,
    price_cents: i64,
    country: &str,
    operator: &str,
) -> Result<i32, String> {
    if price_cents <= 0 {
        return Err("цена не рассчитана, попробуй ещё раз".into());
    }

    let fee_bp = state
        .get_effective_fee_bp(product_id)
        .await
        .map_err(|e| e.to_string())?;
    let fee_amount = fee_cents(price_cents, fee_bp);
    let executor_amount = price_cents - fee_amount;
    let meta = json!({ "country": country, "operator": operator }).to_string();

    let order_id: i32 = sqlx::query_scalar(
        r#"
        INSERT INTO orders (buyer_id, product_id, kind, status, quantity, price, base_price,
                            discount_amount, fee_percent, fee_amount, executor_amount, meta,
                            delivery_kind, created_at, updated_at)
        VALUES ($1, $2, 'phone_change', 'awaiting_payment', 1, $3, $3, 0, $4, $5, $6, $7, 'phone', $8, $8)
        RETURNING id
        "#,
    )
    .bind(buyer_id)
    .bind(product_id)
    .bind(price_cents)
    .bind(fee_bp)
    .bind(fee_amount)
    .bind(executor_amount)
    .bind(&meta)
    .bind(now_iso())
    .fetch_one(state.db.inner())
    .await
    .map_err(|e| e.to_string())?;

    info!(
        "заказ на смену номера #{order_id}: {country}/{operator}, {} USDT",
        format_cents(price_cents)
    );
    Ok(order_id)
}

/// Заказ по id (с telegram-id покупателя).
pub async fn load_order(
    state: &AppState,
    order_id: i32,
) -> Result<Option<PhoneOrder>, sqlx::Error> {
    sqlx::query_as::<_, PhoneOrder>(
        r#"
        SELECT o.id, o.buyer_id, o.status, o.phone_number,
               o.sim_order_id, o.sim_attempts, o.code_delivered_at, o.code_text, o.meta,
               o.paid_at, o.created_at, u.tg_id AS buyer_tg_id
        FROM orders o
        JOIN users u ON u.id = o.buyer_id
        WHERE o.id = $1
        "#,
    )
    .bind(order_id)
    .fetch_optional(state.db.inner())
    .await
}

/// Заказ покупателя: чужий заказ не показываем.
pub async fn load_own_order(
    state: &AppState,
    order_id: i32,
    buyer_id: i32,
) -> Result<Option<PhoneOrder>, sqlx::Error> {
    let order = load_order(state, order_id).await?;
    Ok(order.filter(|o| o.buyer_id == buyer_id))
}

// ============================================================
// Анти-абуз
// ============================================================

/// Сколько смен номера у покупателя сейчас в работе.
pub async fn count_active(state: &AppState, buyer_id: i32) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        r#"
        SELECT COUNT(*) FROM orders
        WHERE kind = 'phone_change' AND buyer_id = $1 AND status = 'active'
        "#,
    )
    .bind(buyer_id)
    .fetch_one(state.db.inner())
    .await
}

/// Не больше `phone_change_max_active` активных заказов на покупателя.
pub async fn check_max_active(state: &AppState, buyer_id: i32) -> Result<(), String> {
    let limit = settings::count(state, "phone_change_max_active")
        .await
        .max(1);
    let active = count_active(state, buyer_id)
        .await
        .map_err(|e| e.to_string())?;
    if active >= limit {
        return Err(format!(
            "Максимум одновременных смен номера — {limit}. Закончи текущую."
        ));
    }
    Ok(())
}

/// Сколько заказов на смену номера обновлялось у покупателя за окно.
///
/// Считаем заказы со статусом active/awaiting_payment, у которых updated_at
/// попадает в скользящее окно: и создание, и смена номера двигают updated_at.
pub async fn swaps_in_window(
    state: &AppState,
    buyer_id: i32,
    window_sec: i64,
) -> Result<i64, sqlx::Error> {
    let since = (Utc::now() - Duration::seconds(window_sec))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();

    sqlx::query_scalar(
        r#"
        SELECT COUNT(*) FROM orders
        WHERE kind = 'phone_change' AND buyer_id = $1
          AND status IN ('active', 'awaiting_payment')
          AND updated_at >= $2
        "#,
    )
    .bind(buyer_id)
    .bind(since)
    .fetch_one(state.db.inner())
    .await
}

/// Лимиты смены номера: на заказ и на окно.
pub async fn check_swap_limits(state: &AppState, order: &PhoneOrder) -> Result<(), String> {
    let max_swaps = settings::count(state, "phone_change_max_swaps")
        .await
        .max(1);
    if order.sim_attempts >= max_swaps {
        return Err(
            "Лимит смен номера исчерпан. Осталось дождаться кода или отменить заказ.".into(),
        );
    }

    let per_window = settings::count(state, "phone_change_swaps_per_window")
        .await
        .max(1);
    let window_sec = settings::count(state, "phone_change_window_sec")
        .await
        .max(1);
    let used = swaps_in_window(state, order.buyer_id, window_sec)
        .await
        .map_err(|e| e.to_string())?;
    if used >= per_window {
        return Err(format!(
            "Слишком много покупок номеров за последние {} мин. Попробуй чуть позже.",
            window_sec / 60
        ));
    }
    Ok(())
}

// ============================================================
// Покупка номера и выдача
// ============================================================

/// Оплаченный заказ без номера: купить номер и выдать его покупателю.
///
/// Покупка идёт вне SQL-транзакции — HTTP-запрос с ретраями занимает до
/// минуты, а транзакция держит писателя SQLite.
pub async fn start_order(state: &AppState, order_id: i32) -> Result<(), String> {
    let order = load_order(state, order_id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("заказ не найден")?;

    if order.code_delivered_at.is_some() {
        return Err("код уже доставлен".into());
    }
    if order.paid_at.is_none() {
        return Err("заказ ещё не оплачен".into());
    }

    // Резерв ДО покупки. Покупка номера — это 30-60 секунд HTTP, а тик воркера
    // идёт каждые несколько секунд: без резерва каждый тик докупал бы новый
    // номер на тот же заказ, и деньги провайдера сгорали молча.
    // Зависший резерв (процесс упал посреди покупки) отпускается по TTL.
    let ttl = buy_ttl_sec(state).await;
    let claimed: Option<i32> = sqlx::query_scalar(
        r#"
        UPDATE orders
        SET sim_order_id = '__pending__', updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
        WHERE id = $1 AND code_delivered_at IS NULL AND paid_at IS NOT NULL
          AND status IN ('awaiting_payment', 'paid', 'completed', 'active')
          AND (sim_order_id IS NULL
               OR (sim_order_id = '__pending__'
                   AND updated_at <= strftime('%Y-%m-%dT%H:%M:%SZ','now','-' || $2 || ' seconds')))
        RETURNING id
        "#,
    )
    .bind(order_id)
    .bind(ttl)
    .fetch_optional(state.db.inner())
    .await
    .map_err(|e| e.to_string())?;

    if claimed.is_none() {
        return Err("заказ уже берётся в работу".into());
    }

    let (country, operator) = country_operator(&order);

    let bought = match sms::buy_number(state, &country, &operator).await {
        Ok(bought) => bought,
        Err(e) => {
            // Резерв снимаем сразу: иначе заказ висел бы «занятый» до истечения TTL.
            release_claim(state, order_id).await;
            // Номер купить не вышло — возвращаем покупателю всю цену.
            let reason = format!("покупка номера не удалась: {e}");
            fail_refund(state, order_id, &reason).await?;
            return Err(reason);
        }
    };

    // Номер у провайдера приходит с '+', в базе храним без него.
    let phone = bought.phone.trim_start_matches('+').to_string();

    let now = now_iso();
    let meta = meta_with(order.meta.as_deref(), "swap_bought_at", &now);

    // Пишем только если резерв всё ещё наш: пока шла покупка, заказ могли
    // отменить или забрать другой тик — тогда номер возвращаем провайдеру.
    let updated = sqlx::query(
        r#"
        UPDATE orders
        SET phone_number = $1, sim_order_id = $2, status = 'active', code_text = NULL,
            paid_at = COALESCE(paid_at, $3), completed_at = NULL, meta = $4, updated_at = $3
        WHERE id = $5 AND sim_order_id = '__pending__' AND code_delivered_at IS NULL
          AND status IN ('awaiting_payment', 'paid', 'completed', 'active')
        "#,
    )
    .bind(&phone)
    .bind(&bought.order_id)
    .bind(&now)
    .bind(&meta)
    .bind(order_id)
    .execute(state.db.inner())
    .await
    .map_err(|e| e.to_string())?
    .rows_affected();

    if updated == 0 {
        // Заказ успели закрыть, пока шла покупка: номер возвращаем провайдеру.
        if let Err(e) = sms::ban_number(state, &bought.order_id).await {
            warn!("заказ #{order_id}: не удалось вернуть номер провайдеру: {e}");
        }
        return Err("заказ уже не активен".into());
    }

    let remaining = remaining_sec(state, &order).await;
    send_number(state, &order, &phone, remaining).await;
    // Полный номер в логе — это реквизит доступа к аккаунту: логи читают
    // агрегаторы и люди, которым он не назначен.
    info!(
        "заказ #{order_id}: номер выдан (окончание {})",
        phone
            .chars()
            .rev()
            .take(4)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<String>()
    );
    Ok(())
}

/// Сколько секунд резерв покупки считается живым.
///
/// Покупка с ретраями может идти долго; резерв короче этого времени означал бы
/// вторую покупку на тот же заказ, а дольше — вечную «занятость» после падения.
async fn buy_ttl_sec(state: &AppState) -> i64 {
    let retries = settings::count(state, "phone_change_buy_retries")
        .await
        .max(1);
    retries * 30 + 120
}

/// Снять резерв покупки, если она не состоялась.
async fn release_claim(state: &AppState, order_id: i32) {
    sqlx::query(
        "UPDATE orders SET sim_order_id = NULL WHERE id = $1 AND sim_order_id = '__pending__'",
    )
    .bind(order_id)
    .execute(state.db.inner())
    .await
    .ok();
}

/// «Другой номер»: бан старого, покупка нового, счётчик смен +1.
pub async fn swap_number(
    state: &AppState,
    order_id: i32,
    buyer_id: i32,
) -> Result<SwapOutcome, String> {
    let order = load_own_order(state, order_id, buyer_id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("заказ не найден")?;

    if order.code_delivered_at.is_some() {
        return Err("Отмена недоступна: код уже доставлен".into());
    }
    if order.status != "active" {
        return Err(format!(
            "Смена невозможна: заказ {}",
            status_text(&order.status)
        ));
    }
    check_swap_limits(state, &order).await?;

    let (country, operator) = country_operator(&order);

    // Бан старого и покупка нового — вне транзакции: запросы долгие.
    if let Some(old) = order.sim_order_id.as_deref() {
        if let Err(e) = sms::ban_number(state, old).await {
            warn!("заказ #{order_id}: старый номер у провайдера не списан: {e}");
        }
    }

    let bought = sms::buy_number(state, &country, &operator)
        .await
        .map_err(|e| format!("Не удалось купить номер: {e}"))?;
    let phone = bought.phone.trim_start_matches('+').to_string();

    let now = now_iso();
    let meta = meta_with(order.meta.as_deref(), "swap_bought_at", &now);

    let updated = sqlx::query(
        r#"
        UPDATE orders
        SET sim_order_id = $1, phone_number = $2, sim_attempts = sim_attempts + 1,
            code_text = NULL, meta = $3, updated_at = $4
        WHERE id = $5 AND status = 'active' AND code_delivered_at IS NULL
        "#,
    )
    .bind(&bought.order_id)
    .bind(&phone)
    .bind(&meta)
    .bind(&now)
    .bind(order_id)
    .execute(state.db.inner())
    .await
    .map_err(|e| e.to_string())?
    .rows_affected();

    if updated == 0 {
        // Пока шла покупка, заказ закрыли — купленный номер возвращаем.
        if let Err(e) = sms::ban_number(state, &bought.order_id).await {
            warn!("заказ #{order_id}: новый номер не вернули провайдеру: {e}");
        }
        return Err("Заказ уже недоступен для смены".into());
    }

    let attempts = order.sim_attempts + 1;
    let remaining = remaining_sec(state, &order).await;
    send_number(state, &order, &phone, remaining).await;
    info!("заказ #{order_id}: номер заменён (смена {attempts})");
    Ok(SwapOutcome {
        phone,
        attempts,
        remaining_sec: remaining,
    })
}

/// Отмена до выдачи кода: бан номера и возврат цены.
///
/// Возврат делается только за оплаченный заказ и только один раз.
pub async fn cancel_order(
    state: &AppState,
    order_id: i32,
    buyer_id: i32,
) -> Result<CancelOutcome, String> {
    let order = load_own_order(state, order_id, buyer_id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("заказ не найден")?;

    if order.code_delivered_at.is_some() {
        return Err("Отмена недоступна: код уже доставлен".into());
    }
    if order.status == "cancelled" || order.status == "failed_refunded" {
        return Err("заказ уже закрыт".into());
    }
    if order.status == "awaiting_payment" {
        // Не оплачен — возвращать нечего, просто закрываем заказ.
        let now = now_iso();
        sqlx::query(
            "UPDATE orders SET status = 'cancelled', cancelled_at = $1, updated_at = $1 WHERE id = $2 AND status = 'awaiting_payment'",
        )
        .bind(&now)
        .bind(order_id)
        .execute(state.db.inner())
        .await
        .map_err(|e| e.to_string())?;
        return Ok(CancelOutcome { refunded_cents: 0 });
    }

    if let Some(sim_id) = order.sim_order_id.as_deref() {
        if let Err(e) = sms::ban_number(state, sim_id).await {
            warn!("заказ #{order_id}: номер у провайдера не списан: {e}");
        }
    }

    let refunded = refund(state, order_id, "cancelled", "отмена покупателем").await?;
    Ok(CancelOutcome {
        refunded_cents: refunded,
    })
}

/// Таймаут без кода и без свапов: возврат всей цены.
pub async fn fail_refund(state: &AppState, order_id: i32, reason: &str) -> Result<i64, String> {
    if let Ok(Some(order)) = load_order(state, order_id).await {
        if let Some(sim_id) = order.sim_order_id.as_deref() {
            if let Err(e) = sms::ban_number(state, sim_id).await {
                warn!("заказ #{order_id}: номер у провайдера не списан: {e}");
            }
        }
    }

    let refunded = refund(state, order_id, "failed_refunded", reason).await?;

    if let Ok(Some(order)) = load_order(state, order_id).await {
        let text = format!(
            "{} Код не пришёл за {}. Заказ #{} закрыт, {} USDT вернулись на баланс.",
            ce(&ALERT),
            format_minutes(timeout_sec(state).await),
            order_id,
            format_cents(refunded)
        );
        state
            .bot
            .send_message(ChatId(order.buyer_tg_id), text)
            .parse_mode(ParseMode::Html)
            .await
            .ok();
    }

    Ok(refunded)
}

/// Вернуть цену заказа на баланс покупателя. Ровно один раз.
///
/// Заказ переводится в новый статус и деньги зачисляются в одной транзакции;
/// повторный вызов ничего не делает — на возврат уже есть строка в журнале.
async fn refund(
    state: &AppState,
    order_id: i32,
    new_status: &str,
    reason: &str,
) -> Result<i64, String> {
    // Никакого «резерва» здесь быть не должно: он отрезал 100% реальных
    // случаев, потому что у оплаченного заказа sim_order_id уже заполнен.
    // Идемпотентность держится на guard'е смены статуса + проверке журнала.
    let mut tx = state.db.inner().begin().await.map_err(|e| e.to_string())?;
    let now = now_iso();

    // Первым идёт UPDATE: транзакция, начатая с чтения, может отлететь с
    // SQLITE_BUSY_SNAPSHOT. Возвращать можно только оплаченный и не закрытый
    // заказ, в который код ещё не доставлен.
    let row: Option<(i32, i64)> = sqlx::query_as(
        r#"
        UPDATE orders
        SET status = $1, cancelled_at = $2, updated_at = $2, completed_at = NULL
        WHERE id = $3 AND paid_at IS NOT NULL AND code_delivered_at IS NULL
          AND status NOT IN ('cancelled', 'failed_refunded')
        RETURNING buyer_id, price
        "#,
    )
    .bind(new_status)
    .bind(&now)
    .bind(order_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    let Some((buyer_id, price)) = row else {
        tx.rollback().await.ok();
        return Err("заказ уже не активен".into());
    };

    // Возврат делаем один раз: журнал транзакций защищает от повторной обработки.
    let already: Option<i32> = sqlx::query_scalar(
        "SELECT id FROM transactions WHERE order_id = $1 AND type = 'refund' LIMIT 1",
    )
    .bind(order_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    if already.is_some() {
        tx.rollback().await.ok();
        return Err("возврат уже был".into());
    }

    let balance_after: i64 = sqlx::query_scalar(
        r#"
        UPDATE users
        SET balance_buyer = balance_buyer + $1, updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
        WHERE id = $2
        RETURNING balance_buyer
        "#,
    )
    .bind(price)
    .bind(buyer_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    sqlx::query(
        r#"
        INSERT INTO transactions (user_id, order_id, type, amount, balance_after, meta, created_at)
        VALUES ($1, $2, 'refund', $3, $4, $5, strftime('%Y-%m-%dT%H:%M:%SZ','now'))
        "#,
    )
    .bind(buyer_id)
    .bind(order_id)
    .bind(price)
    .bind(balance_after)
    .bind(json!({ "reason": reason }).to_string())
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    // Возврат сделан — счёт на оплату больше не нужен, а ссылка живёт до своего
    // TTL и может привести ко второй оплате за уже возвращенные деньги.
    crate::services::payments::expire_order_invoices_tx(&mut tx, order_id)
        .await
        .map_err(|e| e.to_string())?;

    tx.commit().await.map_err(|e| e.to_string())?;

    info!(
        "возврат по заказу #{order_id}: {} USDT на баланс покупателя {buyer_id}",
        format_cents(price)
    );
    Ok(price)
}

// ============================================================
// Код
// ============================================================

/// Проверить код у провайдера и, если он есть, отдать покупателю.
///
/// `Ok(Some(code))` — код получен и доставлен, `Ok(None)` — кода ещё нет.
pub async fn check_and_deliver(state: &AppState, order_id: i32) -> Result<Option<String>, String> {
    let order = load_order(state, order_id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("заказ не найден")?;

    if order.status != "active" {
        return Err(format!("Заказ {}", status_text(&order.status)));
    }
    if order.code_delivered_at.is_some() {
        return Err("код уже доставлен".into());
    }
    let Some(sim_id) = order.sim_order_id.clone() else {
        return Err("Номер ещё не куплен".into());
    };

    let check = sms::check_code(state, &sim_id)
        .await
        .map_err(|e| format!("Ошибка 5sim: {e}"))?;

    let Some(code) = check
        .code
        .map(|c| c.trim().to_string())
        .filter(|c| !c.is_empty())
    else {
        return Ok(None);
    };

    if deliver_code(state, order_id, &code).await? {
        send_code(state, &order, &code).await;
        Ok(Some(code))
    } else {
        // Код уже доставил другой поток (кнопка «Проверить код» или воркер).
        Ok(Some(code))
    }
}

/// Записать код и закрыть заказ. Возвращает false, если код уже доставлен.
pub async fn deliver_code(state: &AppState, order_id: i32, code: &str) -> Result<bool, String> {
    let now = now_iso();

    let updated = sqlx::query(
        r#"
        UPDATE orders
        SET code_text = $1, code_delivered_at = $2, status = 'completed', completed_at = $2, updated_at = $2
        WHERE id = $3 AND code_delivered_at IS NULL AND status = 'active'
        "#,
    )
    .bind(code)
    .bind(&now)
    .bind(order_id)
    .execute(state.db.inner())
    .await
    .map_err(|e| e.to_string())?
    .rows_affected();

    if updated == 0 {
        return Ok(false);
    }

    // Номер у провайдера подтверждаем: иначе он числится выданным до конца срока.
    if let Ok(Some(order)) = load_order(state, order_id).await {
        if let Some(sim_id) = order.sim_order_id.as_deref() {
            if let Err(e) = sms::finish_number(state, sim_id).await {
                warn!("заказ #{order_id}: номер у провайдера не подтверждён: {e}");
            }
        }
    }

    info!("заказ #{order_id}: код получен и доставлен");
    Ok(true)
}

// ============================================================
// Фоновый воркер
// ============================================================

/// Запустить фоновый воркер смен номера.
///
/// Воркер делает две вещи: покупает номер для оплаченных заказов и опрашивает
/// 5sim по активным заказам, ловя SMS-код.
pub async fn worker_loop(state: AppState) {
    loop {
        // Интервал читается каждый цикл: правка из админки действует со
        // следующего тика.
        let interval = settings::count(&state, "sim_sms_poll_interval_sec")
            .await
            .max(3) as u64;

        start_paid_orders(&state).await;
        poll_active_orders(&state).await;

        tokio::time::sleep(std::time::Duration::from_secs(interval)).await;
    }
}

/// Оплаченные заказы без номера: купить номер и выдать.
async fn start_paid_orders(state: &AppState) {
    // Партия ограничена: без LIMIT один тик спавнил бы столько задач, сколько
    // заказов в базе, а соединений у пула четыре.
    let ttl = buy_ttl_sec(state).await;
    let ids: Vec<i32> = match sqlx::query_scalar(
        r#"
        SELECT id FROM orders
        WHERE kind = 'phone_change' AND code_delivered_at IS NULL AND paid_at IS NOT NULL
          AND status IN ('awaiting_payment', 'paid', 'completed', 'active')
          AND (sim_order_id IS NULL
               OR (sim_order_id = '__pending__'
                   AND updated_at <= strftime('%Y-%m-%dT%H:%M:%SZ','now','-' || $1 || ' seconds')))
        ORDER BY id
        LIMIT $2
        "#,
    )
    .bind(ttl)
    .bind(5i64)
    .fetch_all(state.db.inner())
    .await
    {
        Ok(ids) => ids,
        Err(e) => {
            warn!("не удалось найти оплаченные смены номера: {e}");
            return;
        }
    };

    for id in ids {
        let state = state.clone();
        // Покупка номера идёт до минуты — отдельной задачей, чтобы не тормозить
        // опрос кодов по остальным заказам.
        tokio::spawn(async move {
            if let Err(e) = start_order(&state, id).await {
                warn!("заказ #{id}: номер не куплен: {e}");
            }
        });
    }
}

/// Активные заказы: опрос кода и таймаут.
async fn poll_active_orders(state: &AppState) {
    let ids: Vec<i32> = match sqlx::query_scalar(
        r#"
        SELECT id FROM orders
        WHERE kind = 'phone_change' AND status = 'active' AND code_delivered_at IS NULL
        ORDER BY id
        LIMIT $1
        "#,
    )
    .bind(20i64)
    .fetch_all(state.db.inner())
    .await
    {
        Ok(ids) => ids,
        Err(e) => {
            warn!("не удалось найти активные смены номера: {e}");
            return;
        }
    };

    for id in ids {
        poll_order(state, id).await;
    }
}

/// Один активный заказ: таймаут, затем код.
async fn poll_order(state: &AppState, order_id: i32) {
    let Some(order) = load_order(state, order_id).await.ok().flatten() else {
        return;
    };
    if order.status != "active" || order.code_delivered_at.is_some() {
        return;
    }

    // Время номера вышло: меняем номер или возвращаем деньги.
    if remaining_sec(state, &order).await == 0 {
        let max_swaps = settings::count(state, "phone_change_max_swaps")
            .await
            .max(1);
        if order.sim_attempts < max_swaps {
            match swap_number(state, order_id, order.buyer_id).await {
                Ok(outcome) => {
                    let text = format!(
                        "{} Время номера вышло, кода не было. Взял другой номер (смена {}).\n\n{} Номер активен {}",
                        ce(&REPEAT),
                        outcome.attempts,
                        ce(&HOURGLASS),
                        mmss(outcome.remaining_sec)
                    );
                    state
                        .bot
                        .send_message(ChatId(order.buyer_tg_id), text)
                        .parse_mode(ParseMode::Html)
                        .await
                        .ok();
                }
                Err(e) => {
                    warn!("заказ #{order_id}: смена номера по таймауту не удалась: {e}");
                    if let Err(e) = fail_refund(state, order_id, "код не пришёл за таймаут").await
                    {
                        warn!("заказ #{order_id}: возврат не удался: {e}");
                    }
                }
            }
        } else if let Err(e) = fail_refund(state, order_id, "код не пришёл за таймаут").await
        {
            warn!("заказ #{order_id}: возврат по таймауту не удался: {e}");
        }
        return;
    }

    let Some(sim_id) = order.sim_order_id.clone() else {
        return;
    };

    let check = match sms::check_code(state, &sim_id).await {
        Ok(check) => check,
        Err(e) => {
            warn!("заказ #{order_id}: опрос 5sim не удался: {e}");
            return;
        }
    };

    let Some(code) = check
        .code
        .map(|c| c.trim().to_string())
        .filter(|c| !c.is_empty())
    else {
        return;
    };

    match deliver_code(state, order_id, &code).await {
        Ok(true) => send_code(state, &order, &code).await,
        Ok(false) => {}
        Err(e) => warn!("заказ #{order_id}: код не записался: {e}"),
    }
}

// ============================================================
// Сообщения покупателю
// ============================================================

/// Провайдер — внешний источник: номер и код попадают в HTML-сообщение,
/// поэтому оставляем только цифры. Всё остальное — сломанный ответ, а не
/// данные, которые стоит показывать покупателю.
fn digits_only(raw: &str) -> String {
    raw.chars().filter(|c| c.is_ascii_digit()).collect()
}

/// Остался ли бюджет на замену номера — для кнопки «Другой номер».
///
/// Кнопка без проверки обещает действие, которое `swap_number` потом откажет:
/// человек жмёт, получает отказ и считает это поломкой.
pub async fn can_swap_more(state: &AppState, order: &PhoneOrder) -> bool {
    check_swap_limits(state, order).await.is_ok()
}

/// То же по id заказа: экранам после смены своего `PhoneOrder` нет.
pub async fn can_swap_more_by_id(state: &AppState, order_id: i32) -> bool {
    match load_order(state, order_id).await {
        Ok(Some(order)) => can_swap_more(state, &order).await,
        _ => false,
    }
}

/// Сообщение с номером и кнопками.
async fn send_number(state: &AppState, order: &PhoneOrder, phone: &str, remaining: i64) {
    let phone = digits_only(phone);
    if phone.is_empty() {
        warn!("5sim вернул номер без цифр по заказу #{}", order.id);
        return;
    }
    let text = format!(
        "{} <b>Твой номер: +{phone}</b>\n\n{} Номер активен {}\n\n1) Скопируй номер.\n2) В официальном приложении Telegram: Настройки {} Change phone number {} введи номер.\n3) Дождись SMS-кода — придёт сюда сам.\n4) Введи код в Telegram.\n\nСтарый номер отвяжется после подтверждения кодом. В Telegram Web смена номера недоступна.",
        ce(&PHONE),
        ce(&HOURGLASS),
        mmss(remaining),
        ce(&ARROW),
        ce(&ARROW)
    );

    state
        .bot
        .send_message(ChatId(order.buyer_tg_id), text)
        .parse_mode(ParseMode::Html)
        .reply_markup(number_keyboard(
            order.id,
            can_swap_more(state, order).await,
            false,
        ))
        .await
        .ok();
}

/// Сообщение с кодом.
async fn send_code(state: &AppState, order: &PhoneOrder, code: &str) {
    let code = digits_only(code);
    if code.is_empty() {
        return;
    }
    let text = format!(
        "{} Код: <code>{code}</code>\n\nВведи его в Telegram. Заказ #{} завершён.\nКод не подошёл — {} Поддержка",
        ce(&KEY),
        order.id,
        ce(&SUPPORT)
    );

    state
        .bot
        .send_message(ChatId(order.buyer_tg_id), text)
        .parse_mode(ParseMode::Html)
        .reply_markup(kb(vec![
            vec![btn(
                &COPY,
                "Копировать код",
                &format!("phc:copy:{}:code", order.id),
            )],
            vec![btn(&BACK, "Мои заказы", "orders:list:0")],
        ]))
        .await
        .ok();
}

/// Клавиатура активной смены номера.
///
/// Кнопка «Отменить» есть только пока код не доставлен, «Другой номер» — пока
/// не исчерпан лимит смен. Это правило держим и на сервере: `cancel_order` и
/// `swap_number` проверяют `code_delivered_at`.
pub fn number_keyboard(
    order_id: i32,
    can_swap: bool,
    code_delivered: bool,
) -> teloxide::types::InlineKeyboardMarkup {
    if code_delivered {
        return kb(vec![
            vec![btn(
                &COPY,
                "Копировать код",
                &format!("phc:copy:{order_id}:code"),
            )],
            vec![btn(&BACK, "Мои заказы", "orders:list:0")],
        ]);
    }

    let mut rows = vec![
        vec![btn(
            &COPY,
            "Копировать номер",
            &format!("phc:copy:{order_id}:phone"),
        )],
        vec![btn(
            &LIGHTNING,
            "Проверить код",
            &format!("phc:check:{order_id}"),
        )],
    ];

    let mut last = Vec::new();
    if can_swap {
        last.push(btn(
            &REPEAT,
            "Другой номер",
            &format!("phc:swap:{order_id}"),
        ));
    }
    last.push(btn_color(
        &CLOSE,
        ButtonStyle::Danger,
        "Отменить",
        &format!("phc:cancel:{order_id}"),
    ));
    rows.push(last);

    kb(rows)
}

// ============================================================
// Вспомогательное
// ============================================================

/// Страна и оператор заказа — из meta.
fn country_operator(order: &PhoneOrder) -> (String, String) {
    let country = meta_value(order.meta.as_deref(), "country").unwrap_or_else(|| "any".into());
    let operator = meta_value(order.meta.as_deref(), "operator").unwrap_or_else(|| "any".into());
    (country, operator)
}

/// Значение из JSON-поля meta.
pub fn meta_value(meta: Option<&str>, key: &str) -> Option<String> {
    let raw = meta?;
    let value: Value = serde_json::from_str(raw).ok()?;
    value
        .get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

/// Копия meta с одним изменённым полем.
fn meta_with(meta: Option<&str>, key: &str, value: &str) -> String {
    let mut map: serde_json::Map<String, Value> = meta
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    map.insert(key.to_string(), Value::String(value.to_string()));
    Value::Object(map).to_string()
}

/// Текущее время в формате базы.
pub fn now_iso() -> String {
    Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// Разбор времени базы.
fn parse_ts(text: &str) -> Option<DateTime<Utc>> {
    chrono::NaiveDateTime::parse_from_str(text.trim(), "%Y-%m-%dT%H:%M:%SZ")
        .ok()
        .map(|naive| Utc.from_utc_datetime(&naive))
}

/// Дедлайн жизни номера: оплата (или последняя смена) плюс таймаут.
pub async fn deadline(state: &AppState, order: &PhoneOrder) -> Option<DateTime<Utc>> {
    let timeout = settings::count(state, "phone_change_sms_timeout_sec")
        .await
        .max(60);
    let anchor = order
        .paid_at
        .as_deref()
        .and_then(parse_ts)
        .or_else(|| parse_ts(&order.created_at))?;

    // После смены номера таймер перезапускается.
    let swapped = meta_value(order.meta.as_deref(), "swap_bought_at").and_then(|v| parse_ts(&v));
    let anchor = match swapped {
        Some(value) if value > anchor => value,
        _ => anchor,
    };

    Some(anchor + Duration::seconds(timeout))
}

/// Сколько секунд осталось жить номеру. Ноль — время вышло.
pub async fn remaining_sec(state: &AppState, order: &PhoneOrder) -> i64 {
    match deadline(state, order).await {
        Some(limit) => (limit - Utc::now()).num_seconds().max(0),
        None => 0,
    }
}

/// Таймаут в минутах — для текста покупателю.
async fn timeout_sec(state: &AppState) -> i64 {
    settings::count(state, "phone_change_sms_timeout_sec")
        .await
        .max(60)
}

/// Секунды -> «14:32».
pub fn mmss(sec: i64) -> String {
    let sec = sec.max(0);
    format!("{:02}:{:02}", sec / 60, sec % 60)
}

/// Минуты -> «15 мин».
fn format_minutes(sec: i64) -> String {
    format!("{} мин", (sec / 60).max(1))
}

/// Статус заказа словами.
pub fn status_text(status: &str) -> &'static str {
    match status {
        "awaiting_payment" => "ждёт оплаты",
        "paid" => "оплачен",
        "active" => "в работе",
        "completed" => "завершён",
        "cancelled" => "отменён",
        "failed_refunded" => "ошибка, возврат",
        _ => "в неизвестном статусе",
    }
}
