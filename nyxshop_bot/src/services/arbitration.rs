//! Арбитраж: решения арбитра и журнал споров (ТЗ 7.9, 7.10).
//!
//! Порт Python-версии (`app/services/arbitration.py`). Два отличия вынуждены
//! SQLite, а не архитектурой:
//!
//! * «Взять спор в работу» — атомарный `UPDATE ... WHERE status='open'
//!   RETURNING`: в SQLite нет `SELECT ... FOR UPDATE`, а писатель всегда один,
//!   поэтому два админа не могут взять один спор.
//! * Решение — одна транзакция, в которой первым оператором идёт UPDATE.
//!   Транзакция, начатая с чтения, может отлететь с SQLITE_BUSY_SNAPSHOT
//!   (WAL: снимок read уже устарел к моменту апгрейда до записи).
//!
//! Деньги — целые центы (`crate::money`), никаких float и rust_decimal.

use chrono::{DateTime, Utc};
use serde_json::json;

use crate::money::format_cents;
use crate::services::{audit, balance, rating, state_machine, AppState};

/// Статусы спора (ТЗ 7.9).
pub const STATUS_OPEN: &str = "open";
pub const STATUS_IN_REVIEW: &str = "in_review";
pub const STATUS_RESOLVED_REFUND_BUYER: &str = "resolved_refund_buyer";
pub const STATUS_RESOLVED_PAY_EXECUTOR: &str = "resolved_pay_executor";
pub const STATUS_RESOLVED_PARTIAL: &str = "resolved_partial";
pub const STATUS_RETURNED_TO_WORK: &str = "returned_to_work";

/// Сколько сообщений переписки кладём в логи спора.
const LOG_LIMIT: i64 = 500;

/// Решения, доступные взявшему спор админу.
pub const DECISION_REFUND_BUYER: &str = "refund_buyer";
pub const DECISION_PAY_EXECUTOR: &str = "pay_executor";
pub const DECISION_PARTIAL: &str = "partial";
pub const DECISION_RETURN_TO_WORK: &str = "return_to_work";

/// Строка спора из таблицы `arbitrations`.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Arbitration {
    pub id: i32,
    pub order_id: i32,
    pub opened_by: String,
    pub reason: Option<String>,
    pub status: String,
    pub created_at: DateTime<Utc>,
}

/// Карточка спора для админ-панели: спор + заказ + стороны.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct CaseView {
    pub id: i32,
    pub order_id: i32,
    pub opened_by: String,
    pub reason: Option<String>,
    pub status: String,
    pub taken_by_admin_id: Option<i32>,
    pub refund_to_buyer: Option<i64>,
    pub payout_to_executor: Option<i64>,
    pub resolution_note: Option<String>,
    pub resolved_by: Option<i32>,
    pub created_at: DateTime<Utc>,
    pub resolved_at: Option<DateTime<Utc>>,
    pub logs_sent_at: Option<DateTime<Utc>>,
    pub product_title: String,
    pub order_status: String,
    pub price: i64,
    pub executor_amount: i64,
    pub buyer_tg_id: i64,
    pub executor_tg_id: Option<i64>,
    pub executor_alias: Option<String>,
}

/// Итог решения: что решено, какие суммы и кого уведомить.
#[derive(Debug, Clone)]
pub struct Outcome {
    pub order_id: i32,
    pub decision: &'static str,
    pub refund_cents: i64,
    pub payout_cents: i64,
    pub note: String,
    pub buyer_tg_id: Option<i64>,
    pub executor_tg_id: Option<i64>,
}

/// Готовый файл с логами переписки по спору.
#[derive(Debug, Clone)]
pub struct ArbLogs {
    pub filename: String,
    pub content: String,
    pub caption: String,
}

/// Данные заказа, нужные решению: стороны, суммы, текущий статус.
struct OrderInfo {
    buyer_id: i32,
    executor_id: Option<i32>,
    buyer_tg_id: i64,
    executor_tg_id: Option<i64>,
    price: i64,
    /// Доля исполнителя при полной сдаче — потолок для выплат ему.
    executor_amount: i64,
    status: String,
}

// ============================================================
// Чтение
// ============================================================

/// Очередь споров: открытые и взятые в работу (Python: `open_queue`).
pub async fn open_queue(state: &AppState) -> Result<Vec<Arbitration>, sqlx::Error> {
    sqlx::query_as::<_, Arbitration>(
        r#"
        SELECT id, order_id, opened_by, reason, status, created_at
        FROM arbitrations
        WHERE status IN ('open', 'in_review')
        ORDER BY id
        "#,
    )
    .fetch_all(state.db.inner())
    .await
}

/// Спор по ID.
pub async fn get(state: &AppState, arb_id: i32) -> Result<Option<Arbitration>, sqlx::Error> {
    sqlx::query_as::<_, Arbitration>(
        r#"
        SELECT id, order_id, opened_by, reason, status, created_at
        FROM arbitrations
        WHERE id = $1
        "#,
    )
    .bind(arb_id)
    .fetch_optional(state.db.inner())
    .await
}

/// Полная карточка спора: заказ, стороны, суммы.
pub async fn case_view(state: &AppState, arb_id: i32) -> Result<Option<CaseView>, sqlx::Error> {
    sqlx::query_as::<_, CaseView>(
        r#"
        SELECT a.id, a.order_id, a.opened_by, a.reason, a.status, a.taken_by_admin_id,
               a.refund_to_buyer, a.payout_to_executor, a.resolution_note, a.resolved_by,
               a.created_at, a.resolved_at, a.logs_sent_at,
               p.title AS product_title, o.status AS order_status, o.price, o.executor_amount,
               b.tg_id AS buyer_tg_id, e.tg_id AS executor_tg_id, e.executor_alias
        FROM arbitrations a
        JOIN orders o ON o.id = a.order_id
        JOIN products p ON p.id = o.product_id
        JOIN users b ON b.id = o.buyer_id
        LEFT JOIN users e ON e.id = o.executor_id
        WHERE a.id = $1
        "#,
    )
    .bind(arb_id)
    .fetch_optional(state.db.inner())
    .await
}

/// Заказ со сторонами — внутри уже открытой транзакции.
/// Стороны и деньги заказа: покупатель, исполнитель, их telegram-ид, цена, статус.
type OrderRow = (i32, Option<i32>, i64, Option<i64>, i64, i64, String);

/// Строка переписки для журнала спора: кто, чем и когда.
type LogRow = (
    String,
    String,
    Option<String>,
    Option<String>,
    DateTime<Utc>,
);

async fn fetch_order(
    tx: &mut sqlx::SqliteConnection,
    order_id: i32,
) -> Result<Option<OrderInfo>, String> {
    let row: Option<OrderRow> = sqlx::query_as(
        r#"
        SELECT o.buyer_id, o.executor_id, b.tg_id, e.tg_id, o.price, o.executor_amount, o.status
        FROM orders o
        JOIN users b ON b.id = o.buyer_id
        LEFT JOIN users e ON e.id = o.executor_id
        WHERE o.id = $1
        "#,
    )
    .bind(order_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    Ok(row.map(
        |(buyer_id, executor_id, buyer_tg_id, executor_tg_id, price, executor_amount, status)| {
            OrderInfo {
                buyer_id,
                executor_id,
                buyer_tg_id,
                executor_tg_id,
                price,
                executor_amount,
                status,
            }
        },
    ))
}

// ============================================================
// Взятие спора в работу
// ============================================================

/// Взять спор в работу. Атомарно: выигрывает ровно один админ.
///
/// Возвращает ошибку, если спор уже взят кем-то или уже решён.
pub async fn take_for_review(state: &AppState, arb_id: i32, admin_id: i32) -> Result<(), String> {
    let taken: Option<i32> = sqlx::query_scalar(
        r#"
        UPDATE arbitrations
        SET status = 'in_review', taken_by_admin_id = $1
        WHERE id = $2 AND status = 'open'
        RETURNING id
        "#,
    )
    .bind(admin_id)
    .bind(arb_id)
    .fetch_optional(state.db.inner())
    .await
    .map_err(|e| e.to_string())?;

    match taken {
        Some(_) => {
            tracing::info!("спор #{arb_id} взял в работу админ {admin_id}");
            Ok(())
        }
        None => Err("Спор уже взят в работу или решён".into()),
    }
}

// ============================================================
// Решения
// ============================================================

/// 100% возврат покупателю: заказ отменяется, цена возвращается на баланс.
pub async fn resolve_refund_buyer(
    state: &AppState,
    arb_id: i32,
    admin_id: i32,
    note: &str,
) -> Result<Outcome, String> {
    let note = note.trim().to_string();
    if note.is_empty() {
        return Err("Комментарий к решению обязателен".into());
    }

    let mut tx = state.db.inner().begin().await.map_err(|e| e.to_string())?;

    // Первым идёт UPDATE: транзакция, начатая с чтения, может отлететь
    // с SQLITE_BUSY_SNAPSHOT. Заодно он проверяет, что спор в работе именно
    // у этого админа и ещё не решён.
    let row: Option<(i32, Option<i64>)> = sqlx::query_as(
        r#"
        UPDATE arbitrations
        SET status = 'resolved_refund_buyer',
            refund_to_buyer = (SELECT o.price FROM orders o WHERE o.id = arbitrations.order_id),
            payout_to_executor = 0,
            resolution_note = $2,
            resolved_by = $3,
            resolved_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
        WHERE id = $1 AND status = 'in_review' AND taken_by_admin_id = $3
        RETURNING order_id, refund_to_buyer
        "#,
    )
    .bind(arb_id)
    .bind(&note)
    .bind(admin_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    let Some((order_id, refund)) = row else {
        tx.rollback().await.ok();
        return Err("Спор в работе у другого админа или уже решён".into());
    };
    let Some(refund) = refund else {
        tx.rollback().await.ok();
        return Err("Заказ не найден".into());
    };

    let order = match fetch_order(&mut tx, order_id).await {
        Ok(Some(o)) => o,
        Ok(None) => {
            tx.rollback().await.ok();
            return Err("Заказ не найден".into());
        }
        Err(e) => {
            tx.rollback().await.ok();
            return Err(e);
        }
    };

    if let Err(e) = state_machine::transition(&order.status, "cancelled") {
        tx.rollback().await.ok();
        return Err(e);
    }

    let updated = sqlx::query(
        r#"
        UPDATE orders
        SET status = 'cancelled',
            cancelled_at = strftime('%Y-%m-%dT%H:%M:%SZ','now'),
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
        WHERE id = $1 AND status = 'arbitrage'
        "#,
    )
    .bind(order_id)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?
    .rows_affected();

    if updated == 0 {
        tx.rollback().await.ok();
        return Err("Заказ уже не в арбитраже".into());
    }

    if refund > 0 {
        if let Err(e) = balance::credit_user_in_tx(
            &mut tx,
            order.buyer_id,
            refund,
            "refund",
            Some(order_id),
            false,
        )
        .await
        {
            tx.rollback().await.ok();
            return Err(e);
        }
    }

    // Заказ отменён и деньги возвращены — скидка не состоялась.
    if let Err(e) = crate::services::promo::release(&mut tx, order_id).await {
        tx.rollback().await.ok();
        return Err(e.to_string());
    }

    if let Err(e) = audit::log(
        &mut tx,
        admin_id,
        "arbitrage_resolve",
        Some("arbitration"),
        Some(arb_id as i64),
        json!({
            "decision": DECISION_REFUND_BUYER,
            "order_id": order_id,
            "refund_cents": refund,
            "payout_cents": 0,
            "note": note,
        }),
    )
    .await
    {
        tx.rollback().await.ok();
        return Err(e.to_string());
    }

    tx.commit().await.map_err(|e| e.to_string())?;

    tracing::info!(
        "арбитраж #{arb_id}: возврат покупателю {} USDT по заказу #{order_id}",
        format_cents(refund)
    );

    Ok(Outcome {
        order_id,
        decision: DECISION_REFUND_BUYER,
        refund_cents: refund,
        payout_cents: 0,
        note,
        buyer_tg_id: Some(order.buyer_tg_id),
        executor_tg_id: order.executor_tg_id,
    })
}

/// 100% выплата исполнителю + очки рейтинга за выполненный заказ.
pub async fn resolve_pay_executor(
    state: &AppState,
    arb_id: i32,
    admin_id: i32,
    note: &str,
) -> Result<Outcome, String> {
    let note = note.trim().to_string();
    if note.is_empty() {
        return Err("Комментарий к решению обязателен".into());
    }

    let mut tx = state.db.inner().begin().await.map_err(|e| e.to_string())?;

    let row: Option<(i32, Option<i64>)> = sqlx::query_as(
        r#"
        UPDATE arbitrations
        SET status = 'resolved_pay_executor',
            refund_to_buyer = 0,
            payout_to_executor = (SELECT o.executor_amount FROM orders o WHERE o.id = arbitrations.order_id),
            resolution_note = $2,
            resolved_by = $3,
            resolved_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
        WHERE id = $1 AND status = 'in_review' AND taken_by_admin_id = $3
        RETURNING order_id, payout_to_executor
        "#,
    )
    .bind(arb_id)
    .bind(&note)
    .bind(admin_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    let Some((order_id, payout)) = row else {
        tx.rollback().await.ok();
        return Err("Спор в работе у другого админа или уже решён".into());
    };
    let Some(payout) = payout else {
        tx.rollback().await.ok();
        return Err("Заказ не найден".into());
    };

    let order = match fetch_order(&mut tx, order_id).await {
        Ok(Some(o)) => o,
        Ok(None) => {
            tx.rollback().await.ok();
            return Err("Заказ не найден".into());
        }
        Err(e) => {
            tx.rollback().await.ok();
            return Err(e);
        }
    };

    let Some(executor_id) = order.executor_id else {
        tx.rollback().await.ok();
        return Err("У заказа нет исполнителя — платить некому".into());
    };

    if let Err(e) = state_machine::transition(&order.status, "completed") {
        tx.rollback().await.ok();
        return Err(e);
    }

    let updated = sqlx::query(
        r#"
        UPDATE orders
        SET status = 'completed',
            completed_at = strftime('%Y-%m-%dT%H:%M:%SZ','now'),
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
        WHERE id = $1 AND status = 'arbitrage'
        "#,
    )
    .bind(order_id)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?
    .rows_affected();

    if updated == 0 {
        tx.rollback().await.ok();
        return Err("Заказ уже не в арбитраже".into());
    }

    if payout > 0 {
        if let Err(e) = balance::credit_user_in_tx(
            &mut tx,
            executor_id,
            payout,
            "executor_payout",
            Some(order_id),
            true,
        )
        .await
        {
            tx.rollback().await.ok();
            return Err(e);
        }
    }

    if let Err(e) = audit::log(
        &mut tx,
        admin_id,
        "arbitrage_resolve",
        Some("arbitration"),
        Some(arb_id as i64),
        json!({
            "decision": DECISION_PAY_EXECUTOR,
            "order_id": order_id,
            "refund_cents": 0,
            "payout_cents": payout,
            "note": note,
        }),
    )
    .await
    {
        tx.rollback().await.ok();
        return Err(e.to_string());
    }

    tx.commit().await.map_err(|e| e.to_string())?;

    // Рейтинг — отдельной операцией после коммита: он ходит в базу сам по себе,
    // и внутри транзакции ждать его нельзя.
    if let Err(e) = rating::grant_for_completed(state, executor_id).await {
        tracing::error!("рейтинг за заказ #{order_id} не начислен: {e}");
    }

    tracing::info!(
        "арбитраж #{arb_id}: выплата исполнителю {} USDT по заказу #{order_id}",
        format_cents(payout)
    );

    Ok(Outcome {
        order_id,
        decision: DECISION_PAY_EXECUTOR,
        refund_cents: 0,
        payout_cents: payout,
        note,
        buyer_tg_id: Some(order.buyer_tg_id),
        executor_tg_id: order.executor_tg_id,
    })
}

/// Частичное решение: возврат R покупателю и выплата E исполнителю.
///
/// R + E ≤ цены заказа; остаток (fee и нераспределённое) остаётся сервису.
/// Обе суммы проводятся в одной транзакции с записью в аудит.
pub async fn resolve_partial(
    state: &AppState,
    arb_id: i32,
    admin_id: i32,
    refund_cents: i64,
    payout_cents: i64,
    note: &str,
) -> Result<Outcome, String> {
    let note = note.trim().to_string();
    if note.is_empty() {
        return Err("Комментарий к решению обязателен".into());
    }
    if refund_cents < 0 || payout_cents < 0 {
        return Err("Суммы не могут быть отрицательными".into());
    }

    let mut tx = state.db.inner().begin().await.map_err(|e| e.to_string())?;

    let row: Option<(i32,)> = sqlx::query_as(
        r#"
        UPDATE arbitrations
        SET status = 'resolved_partial',
            refund_to_buyer = $2,
            payout_to_executor = $3,
            resolution_note = $4,
            resolved_by = $5,
            resolved_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
        WHERE id = $1 AND status = 'in_review' AND taken_by_admin_id = $5
        RETURNING order_id
        "#,
    )
    .bind(arb_id)
    .bind(refund_cents)
    .bind(payout_cents)
    .bind(&note)
    .bind(admin_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    let Some((order_id,)) = row else {
        tx.rollback().await.ok();
        return Err("Спор в работе у другого админа или уже решён".into());
    };

    let order = match fetch_order(&mut tx, order_id).await {
        Ok(Some(o)) => o,
        Ok(None) => {
            tx.rollback().await.ok();
            return Err("Заказ не найден".into());
        }
        Err(e) => {
            tx.rollback().await.ok();
            return Err(e);
        }
    };

    // Проверка R + E ≤ price. Спор уже помечен решённым, но транзакция
    // откатится — в базе ничего не изменится.
    let total = refund_cents
        .checked_add(payout_cents)
        .ok_or("Суммы слишком большие".to_string())?;
    if total > order.price {
        tx.rollback().await.ok();
        return Err(format!(
            "Сумма {} USDT больше цены заказа {} USDT",
            format_cents(total),
            format_cents(order.price)
        ));
    }

    // Потолок исполнителя — его доля при полной сдаче. Без этой границы
    // частичное решение «0 покупателю / вся цена исполнителю» выплачивает ещё
    // и комиссию сервиса.
    if payout_cents > order.executor_amount {
        tx.rollback().await.ok();
        return Err(format!(
            "Исполнителю нельзя выплатить {} USDT: его доля по заказу {} USDT",
            format_cents(payout_cents),
            format_cents(order.executor_amount)
        ));
    }
    if payout_cents > 0 && order.executor_id.is_none() {
        // Молча проглотить выплату нельзя: в споре и в аудите осталась бы
        // сумма, которую никто не получил.
        tx.rollback().await.ok();
        return Err("У заказа нет исполнителя — платить некому".into());
    }

    if let Err(e) = state_machine::transition(&order.status, "completed") {
        tx.rollback().await.ok();
        return Err(e);
    }

    let updated = sqlx::query(
        r#"
        UPDATE orders
        SET status = 'completed',
            completed_at = strftime('%Y-%m-%dT%H:%M:%SZ','now'),
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
        WHERE id = $1 AND status = 'arbitrage'
        "#,
    )
    .bind(order_id)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?
    .rows_affected();

    if updated == 0 {
        tx.rollback().await.ok();
        return Err("Заказ уже не в арбитраже".into());
    }

    if refund_cents > 0 {
        if let Err(e) = balance::credit_user_in_tx(
            &mut tx,
            order.buyer_id,
            refund_cents,
            "refund",
            Some(order_id),
            false,
        )
        .await
        {
            tx.rollback().await.ok();
            return Err(e);
        }
    }

    if payout_cents > 0 {
        // Исполнитель здесь есть всегда: выше проверили.
        if let Err(e) = balance::credit_user_in_tx(
            &mut tx,
            order.executor_id.unwrap(),
            payout_cents,
            "executor_payout",
            Some(order_id),
            true,
        )
        .await
        {
            tx.rollback().await.ok();
            return Err(e);
        }
    }

    if let Err(e) = audit::log(
        &mut tx,
        admin_id,
        "arbitrage_resolve",
        Some("arbitration"),
        Some(arb_id as i64),
        json!({
            "decision": DECISION_PARTIAL,
            "order_id": order_id,
            "refund_cents": refund_cents,
            "payout_cents": payout_cents,
            "note": note,
        }),
    )
    .await
    {
        tx.rollback().await.ok();
        return Err(e.to_string());
    }

    tx.commit().await.map_err(|e| e.to_string())?;

    tracing::info!(
        "арбитраж #{arb_id}: частичное решение по заказу #{order_id}: покупателю {}, исполнителю {}",
        format_cents(refund_cents),
        format_cents(payout_cents)
    );

    Ok(Outcome {
        order_id,
        decision: DECISION_PARTIAL,
        refund_cents,
        payout_cents,
        note,
        buyer_tg_id: Some(order.buyer_tg_id),
        executor_tg_id: order.executor_tg_id,
    })
}

/// Вернуть заказ в работу: прежний статус из `orders.meta.prev_status`.
///
/// Таймер молчания сбрасывается (`last_executor_activity_at`).
pub async fn return_to_work(
    state: &AppState,
    arb_id: i32,
    admin_id: i32,
    note: &str,
) -> Result<Outcome, String> {
    let note = note.trim().to_string();
    if note.is_empty() {
        return Err("Комментарий к решению обязателен".into());
    }

    let mut tx = state.db.inner().begin().await.map_err(|e| e.to_string())?;

    let row: Option<(i32,)> = sqlx::query_as(
        r#"
        UPDATE arbitrations
        SET status = 'returned_to_work',
            resolution_note = $2,
            resolved_by = $3,
            resolved_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
        WHERE id = $1 AND status = 'in_review' AND taken_by_admin_id = $3
        RETURNING order_id
        "#,
    )
    .bind(arb_id)
    .bind(&note)
    .bind(admin_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    let Some((order_id,)) = row else {
        tx.rollback().await.ok();
        return Err("Спор в работе у другого админа или уже решён".into());
    };

    let order = match fetch_order(&mut tx, order_id).await {
        Ok(Some(o)) => o,
        Ok(None) => {
            tx.rollback().await.ok();
            return Err("Заказ не найден".into());
        }
        Err(e) => {
            tx.rollback().await.ok();
            return Err(e);
        }
    };

    let prev: Option<String> = sqlx::query_scalar(
        "SELECT CAST(json_extract(COALESCE(NULLIF(meta, ''), '{}'), '$.prev_status') AS TEXT) FROM orders WHERE id = $1",
    )
    .bind(order_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    let back = prev.unwrap_or_else(|| "taken".to_string());

    // Заблокированному исполнителю работу не возвращать: он не может ни
    // «Выполнено», ни «Отменить», и заказ завис бы на мёртвом аккаунте. Такие
    // заявки снова уходят в очередь — как это делает decline_cancel.
    let executor_blocked = match order.executor_id {
        Some(id) => {
            sqlx::query_scalar::<_, i64>("SELECT is_blocked FROM users WHERE id = $1")
                .bind(id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(|e| e.to_string())?
                .unwrap_or(1)
                != 0
        }
        None => false,
    };
    let back = if executor_blocked {
        "published".to_string()
    } else {
        back
    };

    if let Err(e) = state_machine::transition(&order.status, &back) {
        tx.rollback().await.ok();
        return Err(e);
    }

    let updated = sqlx::query(
        r#"
        UPDATE orders
        SET status = $1,
            executor_id = CASE WHEN $1 = 'published' THEN NULL ELSE executor_id END,
            last_executor_activity_at = strftime('%Y-%m-%dT%H:%M:%SZ','now'),
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
        WHERE id = $2 AND status = 'arbitrage'
        "#,
    )
    .bind(&back)
    .bind(order_id)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?
    .rows_affected();

    if updated == 0 {
        tx.rollback().await.ok();
        return Err("Заказ уже не в арбитраже".into());
    }

    if let Err(e) = audit::log(
        &mut tx,
        admin_id,
        "arbitrage_resolve",
        Some("arbitration"),
        Some(arb_id as i64),
        json!({
            "decision": DECISION_RETURN_TO_WORK,
            "order_id": order_id,
            "prev_status": back,
            "note": note,
        }),
    )
    .await
    {
        tx.rollback().await.ok();
        return Err(e.to_string());
    }

    tx.commit().await.map_err(|e| e.to_string())?;

    if executor_blocked {
        // Пост в группе был удалён при взятии — иначе заявку никто не увидит.
        crate::services::semi::publish(state, order_id).await.ok();
    }

    tracing::info!("арбитраж #{arb_id}: заказ #{order_id} возвращён в работу ({back})");

    Ok(Outcome {
        order_id,
        decision: DECISION_RETURN_TO_WORK,
        refund_cents: 0,
        payout_cents: 0,
        note,
        buyer_tg_id: Some(order.buyer_tg_id),
        executor_tg_id: order.executor_tg_id,
    })
}

// ============================================================
// Логи переписки по спору
// ============================================================

/// Собрать всю переписку по заказу — логи для разбора спора.
///
/// В Python бралось окно ±10 минут вокруг открытия спора. Спор открывают как
/// раз тогда, когда разговор шёл часами раньше, и окно молча вырезало ровно то,
/// что нужно арбитра. Берём весь диалог заказа, не больше `LOG_LIMIT` последних
/// сообщений, в хронологическом порядке.
pub async fn build_logs(state: &AppState, arb_id: i32) -> Result<Option<ArbLogs>, String> {
    let Some(arb) = get(state, arb_id).await.map_err(|e| e.to_string())? else {
        return Ok(None);
    };

    let opened = arb.created_at;

    let messages: Vec<LogRow> = sqlx::query_as(
        r#"
        SELECT sender_role, content_type, text, tg_file_id, created_at FROM (
            SELECT sender_role, content_type, text, tg_file_id, created_at, id
            FROM order_messages
            WHERE order_id = $1
            ORDER BY id DESC
            LIMIT $2
        )
        ORDER BY id
        "#,
    )
    .bind(arb.order_id)
    .bind(LOG_LIMIT)
    .fetch_all(state.db.inner())
    .await
    .map_err(|e| e.to_string())?;

    let mut lines: Vec<String> = vec![
        format!(
            "NyxShop - логи арбитража #{} (заказ #{})",
            arb.id, arb.order_id
        ),
        format!(
            "Открыт: {} UTC (кем: {})",
            opened.format("%d.%m.%Y %H:%M:%S"),
            opened_by_text(&arb.opened_by)
        ),
        format!(
            "Собрано: {} UTC · сообщений в файле: {}",
            Utc::now().format("%d.%m.%Y %H:%M:%S"),
            messages.len()
        ),
        format!("Причина: {}", arb.reason.as_deref().unwrap_or("-")),
        "-".repeat(50),
    ];

    if messages.is_empty() {
        lines.push("(нет сообщений в этом окне)".to_string());
    }

    for (role, content_type, text, file_id, created_at) in messages {
        let body = match (text, file_id) {
            (Some(t), _) if !t.is_empty() => t,
            (_, Some(_)) => format!("(медиа: {})", content_type_text(&content_type)),
            _ => format!("({})", content_type),
        };
        lines.push(format!(
            "[{} UTC] {}: {}",
            created_at.format("%d.%m.%Y %H:%M:%S"),
            role_text(&role),
            body
        ));
    }

    let filename = format!("arb{}_order{}_logs.txt", arb.id, arb.order_id);

    Ok(Some(ArbLogs {
        caption: format!(
            "Логи переписки по арбитражу #{} (заказ #{})",
            arb.id, arb.order_id
        ),
        content: lines.join("\n"),
        filename,
    }))
}

/// Отметить, что логи по спору уже отправлены: второй раз не шлём.
pub async fn mark_logs_sent(state: &AppState, arb_id: i32) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        UPDATE arbitrations
        SET logs_sent_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
        WHERE id = $1 AND logs_sent_at IS NULL
        "#,
    )
    .bind(arb_id)
    .execute(state.db.inner())
    .await?;
    Ok(())
}

// ============================================================
// Тексты и разбор сумм
// ============================================================

/// Статус спора по-человечески.
pub fn status_text(status: &str) -> &'static str {
    match status {
        STATUS_OPEN => "открыт",
        STATUS_IN_REVIEW => "в работе у админа",
        STATUS_RESOLVED_REFUND_BUYER => "решён: возврат покупателю",
        STATUS_RESOLVED_PAY_EXECUTOR => "решён: выплата исполнителю",
        STATUS_RESOLVED_PARTIAL => "решён: частичное решение",
        STATUS_RETURNED_TO_WORK => "решён: заказ возвращён в работу",
        _ => "неизвестный статус",
    }
}

/// Кто открыл спор.
pub fn opened_by_text(opened_by: &str) -> &'static str {
    match opened_by {
        "buyer" => "покупатель",
        "executor" => "исполнитель",
        "system" => "система",
        "admin" => "админ",
        _ => "неизвестно",
    }
}

/// Роль автора сообщения в переписке.
pub fn role_text(role: &str) -> &'static str {
    match role {
        "buyer" => "Покупатель",
        "executor" => "Исполнитель",
        "admin" => "Админ",
        "system" => "Система",
        _ => "Неизвестно",
    }
}

/// Тип вложения в переписке.
pub fn content_type_text(content_type: &str) -> &'static str {
    match content_type {
        "photo" => "фото",
        "video" => "видео",
        "document" => "документ",
        "voice" => "голосовое",
        _ => "файл",
    }
}

/// Решение по-человечески — этой строкой уведомляем стороны.
pub fn decision_text(decision: &str) -> &'static str {
    match decision {
        DECISION_REFUND_BUYER => "Возврат покупателю 100%",
        DECISION_PAY_EXECUTOR => "Выплата исполнителю 100%",
        DECISION_PARTIAL => "Частичное решение",
        DECISION_RETURN_TO_WORK => "Заказ возвращён в работу",
        _ => "Решение по спору",
    }
}

/// Разбор суммы с округлением до копеек по правилу ROUND_HALF_UP.
///
/// `crate::money::parse_cents` отвергает больше двух знаков после запятой, а
/// Python-версия (`utils.money`) их округляет. Здесь то же округление, но
/// целыми центами: никаких float.
pub fn parse_amount_cents(text: &str) -> Option<i64> {
    let raw = text.trim().replace(',', ".");
    if raw.is_empty() {
        return None;
    }

    let (negative, rest) = match raw.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, raw.strip_prefix('+').unwrap_or(raw.as_str())),
    };

    let mut parts = rest.split('.');
    let whole = parts.next().unwrap_or("");
    let frac = parts.next().unwrap_or("");
    if parts.next().is_some() {
        // Больше одной точки — это не число.
        return None;
    }
    if whole.is_empty() && frac.is_empty() {
        return None;
    }
    if !whole.bytes().all(|b| b.is_ascii_digit()) || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    // Больше 12 знаков после запятой — не деньги, а мусор во вводе.
    if frac.len() > 12 {
        return None;
    }

    let whole_i: i128 = if whole.is_empty() {
        0
    } else {
        whole.parse().ok()?
    };
    if whole_i > 1_000_000_000_000 {
        return None;
    }
    let frac_i: i128 = if frac.is_empty() {
        0
    } else {
        frac.parse().ok()?
    };

    let scale: i128 = 10i128.pow(frac.len() as u32);
    // Половинкой вверх: (значение * 100 + scale/2) / scale.
    let cents = (whole_i * scale + frac_i) * 100 + scale / 2;
    let cents = cents / scale;
    let cents = i64::try_from(cents).ok()?;

    Some(if negative { -cents } else { cents })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn разбор_сумм_округляет_половинкой_вверх() {
        assert_eq!(parse_amount_cents("12"), Some(1200));
        assert_eq!(parse_amount_cents("12.3"), Some(1230));
        assert_eq!(parse_amount_cents("12.34"), Some(1234));
        assert_eq!(parse_amount_cents("12,34"), Some(1234));
        assert_eq!(parse_amount_cents(" 0.05 "), Some(5));
        assert_eq!(parse_amount_cents("-1.10"), Some(-110));
        // Три знака после запятой: 0.045 -> 0.05 (ROUND_HALF_UP).
        assert_eq!(parse_amount_cents("0.045"), Some(5));
        assert_eq!(parse_amount_cents("0.044"), Some(4));
        assert_eq!(parse_amount_cents("abc"), None);
        assert_eq!(parse_amount_cents(""), None);
        assert_eq!(parse_amount_cents("1.2.3"), None);
    }
}
