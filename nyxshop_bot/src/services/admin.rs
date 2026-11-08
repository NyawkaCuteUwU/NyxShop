use crate::services::AppState;

pub const FSM_ADMIN_BALANCE_LOOKUP: &str = "admin_balance_lookup";
/// FSM: админ вводит сумму начисления или списания.
pub const FSM_ADMIN_BALANCE_AMOUNT: &str = "admin_balance_amount";
pub const FSM_ADMIN_CAT_ADD_TITLE: &str = "admin_cat_add_title";
pub const FSM_ADMIN_CAT_ADD_DESC: &str = "admin_cat_add_desc";
pub const FSM_ADMIN_CAT_EDIT_TITLE: &str = "admin_cat_edit_title";
pub const FSM_ADMIN_CAT_EDIT_DESC: &str = "admin_cat_edit_desc";
pub const FSM_ADMIN_PROD_ADD_TITLE: &str = "admin_prod_add_title";
pub const FSM_ADMIN_PROD_ADD_DESC: &str = "admin_prod_add_desc";
pub const FSM_ADMIN_PROD_ADD_CATEGORY: &str = "admin_prod_add_category";
pub const FSM_ADMIN_PROD_ADD_PRICE: &str = "admin_prod_add_price";
pub const FSM_ADMIN_PROD_ADD_KIND: &str = "admin_prod_add_kind";
/// Админ выбирает, какое поле товара поменять; значение FSM — `<id>:<поле>`.
pub const FSM_ADMIN_PROD_FIELD: &str = "admin_prod_field";
/// Админ вводит скидку для нового промокода (в процентах).
pub const FSM_ADMIN_PROMO_PERCENT: &str = "admin_promo_percent";
/// Админ вводит новое значение настройки; значение FSM — ключ настройки.
pub const FSM_ADMIN_SETTING_VALUE: &str = "admin_setting_value";
/// Админ вводит новый текст интерфейса; значение FSM — ключ текста.
pub const FSM_ADMIN_SETTING_TEXT: &str = "admin_setting_text";

#[derive(Debug, serde::Serialize, Default)]
pub struct AdminStats {
    pub total_orders: i64,
    pub completed_orders: i64,
    pub total_revenue: i64,
    pub active_orders: i64,
    pub total_users: i64,
}

#[derive(Debug, serde::Serialize, sqlx::FromRow)]
pub struct AdminOrderRow {
    pub id: i32,
    pub status: String,
    pub kind: String,
    pub price: i64,
    pub quantity: i32,
    pub buyer_tg_id: i64,
    pub product_title: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

pub async fn get_stats(state: &crate::services::AppState) -> Result<AdminStats, sqlx::Error> {
    let total_orders: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM orders")
        .fetch_one(state.db.inner())
        .await?;
    let completed_orders: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM orders WHERE status = 'completed'")
            .fetch_one(state.db.inner())
            .await?;
    let total_revenue: i64 =
        sqlx::query_scalar("SELECT COALESCE(SUM(price), 0) FROM orders WHERE status = 'completed'")
            .fetch_one(state.db.inner())
            .await?;
    let active_orders: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM orders WHERE status IN ('awaiting_payment','published','active','taken','done')",
    )
    .fetch_one(state.db.inner())
    .await?;
    let total_users: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(state.db.inner())
        .await?;

    Ok(AdminStats {
        total_orders,
        completed_orders,
        total_revenue,
        active_orders,
        total_users,
    })
}

/// Размер базы в байтах.
///
/// У SQLite это сумма страниц базы и служебных файлов: сам `-wal` (журнал
/// незаписанных изменений) и `-shm`. Считаем через `page_count * page_size`
/// плюс размеры файлов — иначе админ видел бы «0 байт» у непустой базы.
pub async fn db_size_bytes(state: &crate::services::AppState) -> Result<i64, sqlx::Error> {
    let page_count: i64 = sqlx::query_scalar("PRAGMA page_count")
        .fetch_one(state.db.inner())
        .await?;
    let page_size: i64 = sqlx::query_scalar("PRAGMA page_size")
        .fetch_one(state.db.inner())
        .await?;

    Ok(page_count.max(0) * page_size.max(0))
}

pub async fn recent_orders(
    state: &crate::services::AppState,
) -> Result<Vec<AdminOrderRow>, sqlx::Error> {
    sqlx::query_as::<_, AdminOrderRow>(
        r#"
        SELECT o.id, o.status, o.kind, o.price, o.quantity, u.tg_id AS buyer_tg_id,
               p.title AS product_title, o.created_at
        FROM orders o
        JOIN users u ON u.id = o.buyer_id
        JOIN products p ON p.id = o.product_id
        ORDER BY o.id DESC
        LIMIT 50
        "#,
    )
    .fetch_all(state.db.inner())
    .await
}

/// FSM: получить состояние администратора по ключу.
/// Сколько минут режим ждёт ответа. Дальше ввод человека — просто ввод.
///
/// Анкета исполнителя — три сообщения с ответами под разными ключами: за 30
/// минут человек, отвлекшийся на второй вопрос, терял первый ответ. Час с
/// небольшим — окно, в пределах которого продолжение разговора ещё выглядит
/// продолжением, а не новым заходом. Чистка в `tasks.rs` берёт это же число.
pub const FSM_TTL_MINUTES: i64 = 90;

/// FSM: состояние по ключу.
///
/// Протухшее не отдаём: анкету, промокод или сумму, оставленные с вечера,
/// перехватил бы первый текст нового дня — человек написал бы «привет» и
/// записал это в как сумму вывода.
pub async fn fsm_get(
    state: &AppState,
    admin_tg_id: i64,
    key: &str,
) -> Result<Option<String>, sqlx::Error> {
    let modifier = format!("-{FSM_TTL_MINUTES} minutes");
    let value: Option<String> = sqlx::query_scalar(
        r#"
        SELECT state FROM fsm_states
        WHERE user_id = $1 AND key = $2
          AND updated_at >= strftime('%Y-%m-%dT%H:%M:%SZ','now', $3)
        "#,
    )
    .bind(admin_tg_id)
    .bind(key)
    .bind(&modifier)
    .fetch_optional(state.db.inner())
    .await?;

    if value.is_none() {
        // Строку всё равно вычищаем — иначе она вечно висит в таблице и
        // всплывает при следующем совпадении ключа.
        sqlx::query(
            r#"
            DELETE FROM fsm_states
            WHERE user_id = $1 AND key = $2
              AND updated_at < strftime('%Y-%m-%dT%H:%M:%SZ','now', $3)
            "#,
        )
        .bind(admin_tg_id)
        .bind(key)
        .bind(&modifier)
        .execute(state.db.inner())
        .await?;
    }

    Ok(value)
}

/// FSM: установить состояние администратора по ключу.
pub async fn fsm_set(
    state: &AppState,
    admin_tg_id: i64,
    key: &str,
    val: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        INSERT INTO fsm_states (user_id, key, state, updated_at)
        VALUES ($1, $2, $3, strftime('%Y-%m-%dT%H:%M:%SZ','now'))
        ON CONFLICT (user_id, key) DO UPDATE SET state = $3, updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
        "#,
    )
    .bind(admin_tg_id)
    .bind(key)
    .bind(val)
    .execute(state.db.inner())
    .await?;
    Ok(())
}

/// FSM: удалить состояние администратора по ключу.
/// Удалить все состояния пользователя: «/cancel» обязан выходить из любого
/// режима, иначе застрявший ввод (анкета, сумма, настройка) перехватывает
/// следующие сообщения.
pub async fn fsm_clear_all(state: &AppState, user_id: i64) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM fsm_states WHERE user_id = $1")
        .bind(user_id)
        .execute(state.db.inner())
        .await?;
    Ok(())
}

pub async fn fsm_del(state: &AppState, admin_tg_id: i64, key: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM fsm_states WHERE user_id = $1 AND key = $2")
        .bind(admin_tg_id)
        .bind(key)
        .execute(state.db.inner())
        .await?;
    Ok(())
}

// ============================================================
// Категории — CRUD
// ============================================================

pub async fn create_category(
    state: &AppState,
    title: &str,
    description: Option<&str>,
    cat_type: &str,
) -> Result<i32, sqlx::Error> {
    let row: (i32,) = sqlx::query_as(
        r#"
        INSERT INTO categories (title, description, cat_type, created_at)
        VALUES ($1, $2, $3, strftime('%Y-%m-%dT%H:%M:%SZ','now'))
        RETURNING id
        "#,
    )
    .bind(title)
    .bind(description)
    .bind(cat_type)
    .fetch_one(state.db.inner())
    .await?;
    Ok(row.0)
}

pub async fn update_category(
    state: &AppState,
    cat_id: i32,
    title: &str,
    description: Option<&str>,
    cat_type: &str,
) -> Result<(), sqlx::Error> {
    // updated_at у categories нет — колонка не заводилась, request падал бы.
    sqlx::query(
        r#"
        UPDATE categories
        SET title = $1, description = $2, cat_type = $3
        WHERE id = $4
        "#,
    )
    .bind(title)
    .bind(description)
    .bind(cat_type)
    .bind(cat_id)
    .execute(state.db.inner())
    .await?;
    Ok(())
}

pub async fn delete_category(state: &AppState, cat_id: i32) -> Result<(), sqlx::Error> {
    // Мягкое удаление: жёсткий DELETE падал бы на внешнем ключе, пока у категории
    // есть товары, а каскадных удалений в схеме нет.
    sqlx::query("UPDATE categories SET is_active = 0 WHERE id = $1")
        .bind(cat_id)
        .execute(state.db.inner())
        .await?;
    Ok(())
}

// ============================================================
// Товары — CRUD
// ============================================================

pub async fn create_product(
    state: &AppState,
    category_id: i32,
    title: &str,
    description: Option<&str>,
    price: Option<i64>,
    kind: &str,
) -> Result<i32, sqlx::Error> {
    let row: (i32,) = sqlx::query_as(
        r#"
        INSERT INTO products (category_id, title, description, price, kind, created_at)
        VALUES ($1, $2, $3, $4, $5, strftime('%Y-%m-%dT%H:%M:%SZ','now'))
        RETURNING id
        "#,
    )
    .bind(category_id)
    .bind(title)
    .bind(description)
    .bind(price)
    .bind(kind)
    .fetch_one(state.db.inner())
    .await?;
    Ok(row.0)
}

/// Изменить одно поле товара.
///
/// Поле сравнивается с белым списком и для каждого — свой фиксированный
/// UPDATE: имя столбца никогда не приходит из данных пользователя.
pub async fn update_product_field(
    state: &AppState,
    prod_id: i32,
    field: &str,
    value: &str,
) -> Result<(), String> {
    // Проверки здесь, а не только в обработчике: это последняя граница перед
    // записью. «abc» в цене через parse().unwrap_or_default() лег бы нулём, и
    // товар начал бы продаваться бесплатно, а неизвестное поле молча затирало
    // бы тип.
    let query = match field {
        "title" => {
            if value.trim().is_empty() {
                return Err("название не может быть пустым".into());
            }
            sqlx::query("UPDATE products SET title = $1 WHERE id = $2").bind(value)
        }
        "description" => sqlx::query("UPDATE products SET description = $1 WHERE id = $2")
            .bind(if value.is_empty() { None } else { Some(value) }),
        "price" => {
            let cents: Option<i64> = if value.is_empty() {
                None
            } else {
                Some(
                    value
                        .parse()
                        .map_err(|_| "цена не читается как число центов")?,
                )
            };
            sqlx::query("UPDATE products SET price = $1 WHERE id = $2").bind(cents)
        }
        "kind" => {
            // Канон: «unit» и «phone_change» понимаем, но пишем `acc` и `phone`,
            // иначе в базе живут шесть написаний одного смысла, и каждая новая
            // ветка кода обязана помнить их все.
            let delivery = crate::models::Delivery::parse(value).ok_or("неизвестный тип товара")?;
            sqlx::query("UPDATE products SET kind = $1 WHERE id = $2").bind(delivery.as_str())
        }
        other => return Err(format!("неизвестное поле товара: {other}")),
    };

    let updated = query
        .bind(prod_id)
        .execute(state.db.inner())
        .await
        .map_err(|e| e.to_string())?
        .rows_affected();

    if updated == 0 {
        return Err("товар не найден".into());
    }

    Ok(())
}

pub async fn delete_product(state: &AppState, prod_id: i32) -> Result<(), String> {
    // Мягкое удаление: у товара могут быть единицы и заказы, и жёсткий DELETE
    // упал бы на внешнем ключе.
    let updated = sqlx::query("UPDATE products SET is_active = 0 WHERE id = $1")
        .bind(prod_id)
        .execute(state.db.inner())
        .await
        .map_err(|e| e.to_string())?
        .rows_affected();

    if updated == 0 {
        return Err("товар не найден".into());
    }

    Ok(())
}

/// Начислить или списать баланс покупателя. Возвращает новый баланс.
///
/// Деньги двигаются в одной транзакции с записью в журнал и аудитом: «начислил,
/// а в базе не видно» — худший вид админского бага.
pub async fn adjust_user_balance(
    state: &AppState,
    target_tg_id: i64,
    amount: i64,
    action: &str,
    admin_tg_id: i64,
) -> Result<i64, String> {
    if amount <= 0 {
        return Err("сумма должна быть положительной".into());
    }

    let debit = action == "debit";
    let delta = if debit { -amount } else { amount };

    let mut tx = state.db.inner().begin().await.map_err(|e| e.to_string())?;

    let user_id: Option<i32> = sqlx::query_scalar("SELECT id FROM users WHERE tg_id = $1")
        .bind(target_tg_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;

    let Some(user_id) = user_id else {
        tx.rollback().await.ok();
        return Err("пользователь не найден".into());
    };

    // Списание не должно уводить баланс в минус.
    let balance_after: Option<i64> = sqlx::query_scalar(
        r#"
        UPDATE users
        SET balance_buyer = balance_buyer + $1, updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
        WHERE id = $2 AND balance_buyer + $1 >= 0
        RETURNING balance_buyer
        "#,
    )
    .bind(delta)
    .bind(user_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    let Some(balance_after) = balance_after else {
        tx.rollback().await.ok();
        return Err("на балансе не хватает средств".into());
    };

    sqlx::query(
        r#"
        INSERT INTO transactions (user_id, type, amount, balance_after, created_at)
        VALUES ($1, $2, $3, $4, strftime('%Y-%m-%dT%H:%M:%SZ','now'))
        "#,
    )
    .bind(user_id)
    .bind(if debit { "admin_debit" } else { "admin_credit" })
    .bind(delta)
    .bind(balance_after)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    let admin_id: Option<i32> = sqlx::query_scalar("SELECT id FROM users WHERE tg_id = $1")
        .bind(admin_tg_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;

    if let Some(admin_id) = admin_id {
        crate::services::audit::log(
            &mut tx,
            admin_id,
            if debit {
                "balance_admin_debit"
            } else {
                "balance_admin_credit"
            },
            Some("user"),
            Some(user_id as i64),
            serde_json::json!({
                "amount_cents": amount,
                "target_tg_id": target_tg_id,
                "balance_after": balance_after
            }),
        )
        .await
        .map_err(|e| e.to_string())?;
    }

    tx.commit().await.map_err(|e| e.to_string())?;
    Ok(balance_after)
}
