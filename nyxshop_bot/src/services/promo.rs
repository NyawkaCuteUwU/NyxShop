//! Промокоды: поиск, скидка, списание и приветственный промо (ТЗ 6.14, 7.13).
//!
//! Портировано из app/services/promo.py. Скидка в базисных пунктах или центах,
//! скидка никогда не больше цены товара.

use crate::services::{settings, AppState};

/// Строка промокода из базы: код, тип и величина скидки, область действия и счётчик.
type PromoRow = (
    i32,
    String,
    String,
    i64,
    String,
    Option<i32>,
    Option<i32>,
    Option<i64>,
    i64,
);

#[derive(Debug, Clone)]
pub struct Promo {
    pub id: i32,
    pub code: String,
    pub discount_type: String,
    /// Для percent — базисные пункты, для fixed — центы.
    pub discount_value: i64,
    pub scope: String,
    pub category_id: Option<i32>,
    pub product_id: Option<i32>,
    pub max_uses: Option<i64>,
    pub used_count: i64,
}

/// Найти действующий промокод по коду. Код сравниваем без учёта регистра.
pub async fn find_active(
    state: &AppState,
    code: &str,
    product_id: i32,
    category_id: i32,
) -> Result<Option<Promo>, sqlx::Error> {
    let code = code.trim().to_uppercase();
    if code.is_empty() {
        return Ok(None);
    }

    let row: Option<PromoRow> = sqlx::query_as(
        r#"
            SELECT id, code, discount_type, discount_value, scope, category_id, product_id,
                   max_uses, used_count
            FROM promo_codes
            WHERE UPPER(code) = $1 AND is_active = 1
              AND (valid_until IS NULL OR valid_until > strftime('%Y-%m-%dT%H:%M:%SZ','now'))
            "#,
    )
    .bind(&code)
    .fetch_optional(state.db.inner())
    .await?;

    let Some((
        id,
        code,
        discount_type,
        discount_value,
        scope,
        promo_category,
        promo_product,
        max_uses,
        used_count,
    )) = row
    else {
        return Ok(None);
    };

    let promo = Promo {
        id,
        code,
        discount_type,
        discount_value,
        scope: scope.clone(),
        category_id: promo_category,
        product_id: promo_product,
        max_uses,
        used_count,
    };

    if let Some(limit) = promo.max_uses {
        if promo.used_count >= limit {
            return Ok(None);
        }
    }

    match promo.scope.as_str() {
        "global" | "" => {}
        "category" if promo.category_id.unwrap_or(0) == category_id => {}
        "product" if promo.product_id.unwrap_or(0) == product_id => {}
        // Опечатка или чужое значение scope иначе открывает скидку на весь
        // каталог: промокод «на категорию» начинает работать глобально.
        _ => return Ok(None),
    }

    Ok(Some(promo))
}

/// Размер скидки для цены в центах. Никогда не больше самой цены.
pub async fn discount_for(_state: &AppState, promo: &Promo, base_cents: i64) -> i64 {
    let raw = match promo.discount_type.as_str() {
        "percent" => {
            let percent_bp = promo.discount_value;
            crate::money::share_cents(base_cents, percent_bp)
        }
        _ => promo.discount_value,
    };
    raw.clamp(0, base_cents)
}

/// Занять использование промокода внутри транзакции заказа.
///
/// Проверка лимита и инкремент обязаны быть одним запросом: иначе два заказа,
/// оформленные одновременно, прочитали `used_count = 0`, оба применили скидку и
/// израсходовали промокод с `max_uses = 1` дважды. Отдельный запрос к пулу тут
/// немыслим — он блокирует SQLite поверх открытой write-транзакции.
///
/// `false` — промокод только что закончился, заказ с скидкой не отдаём.
pub async fn claim(tx: &mut sqlx::SqliteConnection, promo_id: i32) -> Result<bool, sqlx::Error> {
    let claimed: Option<i32> = sqlx::query_scalar(
        r#"
        UPDATE promo_codes SET used_count = used_count + 1
        WHERE id = $1
          AND is_active = 1
          AND (valid_until IS NULL OR valid_until > strftime('%Y-%m-%dT%H:%M:%SZ','now'))
          AND (max_uses IS NULL OR used_count < max_uses)
        RETURNING id
        "#,
    )
    .bind(promo_id)
    .fetch_optional(&mut *tx)
    .await?;

    Ok(claimed.is_some())
}

/// Вернуть использование промокода, если заказ с ним сорвался.
///
/// Без этого кода `max_uses = 1` сгорает от заказа, который покупатель отменил
/// и которому вернули деньги: скидку никто не получил, а промокод уже закончился.
///
/// Отметку ставим в `meta` того же заказа тем же UPDATE-страдом: повторный вызов
/// (отмена, потом арбитраж по тому же заказу) ничего не найдёт и не снимет счёт
/// дважды. `false` — возвращать нечего.
pub async fn release(tx: &mut sqlx::SqliteConnection, order_id: i32) -> Result<bool, sqlx::Error> {
    let promo_id: Option<i32> = sqlx::query_scalar(
        r#"
        UPDATE orders
        SET meta = json_set(COALESCE(NULLIF(meta, ''), '{}'), '$.promo_released', 1)
        WHERE id = $1
          AND promo_code_id IS NOT NULL
          AND json_extract(COALESCE(NULLIF(meta, ''), '{}'), '$.promo_released') IS NULL
        RETURNING promo_code_id
        "#,
    )
    .bind(order_id)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(promo_id) = promo_id else {
        return Ok(false);
    };

    // used_count - 1, но не ниже нуля: счёт мог быть уменьшен руками админа.
    sqlx::query("UPDATE promo_codes SET used_count = MAX(used_count - 1, 0) WHERE id = $1")
        .bind(promo_id)
        .execute(&mut *tx)
        .await?;

    Ok(true)
}

/// Активные промокоды — для админского списка.
pub async fn list(state: &AppState) -> Result<Vec<Promo>, sqlx::Error> {
    let rows = sqlx::query_as::<_, (i32, String, String, i64, String, Option<i32>, Option<i32>, Option<i64>, i64)>(
        r#"
        SELECT id, code, discount_type, discount_value, scope, category_id, product_id, max_uses, used_count
        FROM promo_codes
        WHERE is_active = 1
        ORDER BY id DESC
        LIMIT 20
        "#,
    )
    .fetch_all(state.db.inner())
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| Promo {
            id: row.0,
            code: row.1,
            discount_type: row.2,
            discount_value: row.3,
            scope: row.4,
            category_id: row.5,
            product_id: row.6,
            max_uses: row.7,
            used_count: row.8,
        })
        .collect())
}

/// Выключить промокод: старые заказы его уже использовали, новые не увидят.
pub async fn deactivate(state: &AppState, promo_id: i32) -> Result<Option<String>, sqlx::Error> {
    let code = sqlx::query_scalar::<_, String>(
        "UPDATE promo_codes SET is_active = 0 WHERE id = $1 RETURNING code",
    )
    .bind(promo_id)
    .fetch_optional(state.db.inner())
    .await?;
    Ok(code)
}

/// Создать промокод. `percent` — базисные пункты, `fixed` — центы.
#[allow(clippy::too_many_arguments)]
pub async fn create(
    state: &AppState,
    percent_bp: Option<i64>,
    fixed_cents: Option<i64>,
    scope: &str,
    category_id: Option<i32>,
    product_id: Option<i32>,
    max_uses: Option<i64>,
    valid_days: Option<i64>,
) -> Result<String, sqlx::Error> {
    let (discount_type, discount_value) = match (percent_bp, fixed_cents) {
        (Some(percent), None) => ("percent".to_string(), percent),
        (None, Some(fixed)) => ("fixed".to_string(), fixed),
        _ => ("percent".to_string(), 0),
    };

    let code = generate_code(state).await?;
    let valid_until = valid_days.map(|days| {
        (chrono::Utc::now() + chrono::Duration::days(days))
            .format("%Y-%m-%dT%H:%M:%SZ")
            .to_string()
    });

    sqlx::query(
        r#"
        INSERT INTO promo_codes (code, discount_type, discount_value, scope, category_id, product_id,
                                max_uses, used_count, valid_until, is_active, created_at)
        VALUES ($1, $2, $3, $4, $5, $6, $7, 0, $8, 1, strftime('%Y-%m-%dT%H:%M:%SZ','now'))
        "#,
    )
    .bind(&code)
    .bind(&discount_type)
    .bind(discount_value)
    .bind(scope)
    .bind(category_id)
    .bind(product_id)
    .bind(max_uses)
    .bind(valid_until)
    .execute(state.db.inner())
    .await?;

    Ok(code)
}

/// Сгенерировать код из восьми символов: A-Z и 0-9.
pub async fn generate_code(state: &AppState) -> Result<String, sqlx::Error> {
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    for _ in 0..20 {
        let mut bytes = [0u8; 8];
        getrandom::fill(&mut bytes).map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
        let code: String = bytes
            .iter()
            .map(|b| ALPHABET[(*b as usize) % ALPHABET.len()] as char)
            .collect();

        let exists: Option<i32> = sqlx::query_scalar("SELECT id FROM promo_codes WHERE code = $1")
            .bind(&code)
            .fetch_optional(state.db.inner())
            .await?;
        if exists.is_none() {
            return Ok(code);
        }
    }
    Err(sqlx::Error::Protocol(
        "не удалось придумать свободный код промокода".into(),
    ))
}

/// Выдать приветственный промокод покупателю, у которого есть завершённый заказ
/// и который его ещё не получал (ТЗ 7.13).
pub async fn issue_welcome_promo(
    state: &AppState,
    buyer_id: i32,
) -> Result<Option<String>, sqlx::Error> {
    let percent_bp = settings::percent_bp(state, "welcome_promo_percent").await;
    if percent_bp <= 0 {
        // Промокод на 0% не выдаём и флаг не занимаем: включи админ процент
        // позже, покупателю всё равно придёт его приветственный код.
        return Ok(None);
    }
    let days = settings::count(state, "welcome_promo_valid_days")
        .await
        .max(1);

    // Флаг занимаем одним запросом вместе с проверкой завершённого заказа:
    // между «прочитали» и «записали» второй проход цикла успел бы выдать ещё
    // один промокод тому же покупателю.
    let claimed: Option<i32> = sqlx::query_scalar(
        r#"
        UPDATE users SET welcome_promo_issued = 1
        WHERE id = $1
          AND COALESCE(welcome_promo_issued, 0) = 0
          AND EXISTS (
              SELECT 1 FROM orders WHERE buyer_id = $1 AND status = 'completed'
          )
        RETURNING id
        "#,
    )
    .bind(buyer_id)
    .fetch_optional(state.db.inner())
    .await?;

    if claimed.is_none() {
        return Ok(None);
    }

    let code = match create(
        state,
        Some(percent_bp),
        None,
        "global",
        None,
        None,
        Some(1),
        Some(days),
    )
    .await
    {
        Ok(code) => code,
        Err(e) => {
            // Код не получился — возвращаем право на него, иначе покупатель
            // остался с флагом «получил» и пустыми руками.
            sqlx::query("UPDATE users SET welcome_promo_issued = 0 WHERE id = $1")
                .bind(buyer_id)
                .execute(state.db.inner())
                .await
                .ok();
            return Err(e);
        }
    };

    Ok(Some(code))
}
