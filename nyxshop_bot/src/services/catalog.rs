use crate::models::{Category, Product};
use crate::money::parse_cents;
use crate::services::AppState;

/// Текущая дата в том же формате, для бинда параметром.
///
/// Формат один на весь проект: ISO-8601 UTC с суффиксом Z. CURRENT_TIMESTAMP пишет
/// '2026-11-03 09:29:23' (пробел вместо T, без Z), и второй формат в той же колонке
/// ломает чтение chrono.
pub fn now_iso() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

impl AppState {
    /// Список активных категорий (корневые + вложенные).
    pub async fn get_categories(&self) -> Result<Vec<Category>, sqlx::Error> {
        sqlx::query_as::<_, Category>(
            "SELECT * FROM categories WHERE is_active = 1 ORDER BY sort_order, id",
        )
        .fetch_all(self.db.inner())
        .await
    }

    /// Подкатегории категории.
    pub async fn get_subcategories(&self, parent_id: i32) -> Result<Vec<Category>, sqlx::Error> {
        sqlx::query_as::<_, Category>(
            "SELECT * FROM categories WHERE parent_id = $1 AND is_active = 1 ORDER BY sort_order, id",
        )
        .bind(parent_id)
        .fetch_all(self.db.inner())
        .await
    }

    /// Товары в категории.
    pub async fn get_products_by_category(
        &self,
        category_id: i32,
    ) -> Result<Vec<Product>, sqlx::Error> {
        sqlx::query_as::<_, Product>(
            r#"
            SELECT p.*, COUNT(pi.id) FILTER (WHERE pi.status = 'available') AS stock_count
            FROM products p
            LEFT JOIN product_items pi ON pi.product_id = p.id
            WHERE p.category_id = $1 AND p.is_active = 1
            GROUP BY p.id
            ORDER BY p.sort_order, p.id
            "#,
        )
        .bind(category_id)
        .fetch_all(self.db.inner())
        .await
    }

    /// Все активные товары.
    pub async fn get_all_products(&self) -> Result<Vec<Product>, sqlx::Error> {
        sqlx::query_as::<_, Product>(
            r#"
            SELECT p.*, COUNT(pi.id) FILTER (WHERE pi.status = 'available') AS stock_count
            FROM products p
            LEFT JOIN product_items pi ON pi.product_id = p.id
            WHERE p.is_active = 1
            GROUP BY p.id
            ORDER BY p.sort_order, p.id
            "#,
        )
        .fetch_all(self.db.inner())
        .await
    }

    /// Хиты: активные товары по числу реально проданных заказов.
    ///
    /// Экран называется «Хиты продаж», поэтому сортировка по `sort_order` его
    /// обманывает: первыми показывали то, что админ поставил первым руками.
    /// Продаж пока нет — остаётся обычный порядок.
    pub async fn get_hits(&self, limit: i64) -> Result<Vec<Product>, sqlx::Error> {
        sqlx::query_as::<_, Product>(
            r#"
            SELECT p.*, COUNT(pi.id) FILTER (WHERE pi.status = 'available') AS stock_count,
                   (
                       SELECT COUNT(*) FROM orders o
                       WHERE o.product_id = p.id
                         AND o.status IN ('done', 'completed', 'active')
                   ) AS sales
            FROM products p
            LEFT JOIN product_items pi ON pi.product_id = p.id
            WHERE p.is_active = 1
            GROUP BY p.id
            ORDER BY sales DESC, p.sort_order, p.id
            LIMIT $1
            "#,
        )
        .bind(limit)
        .fetch_all(self.db.inner())
        .await
    }

    /// Товар по ID.
    pub async fn get_product(&self, product_id: i32) -> Result<Option<Product>, sqlx::Error> {
        sqlx::query_as::<_, Product>(
            r#"
            SELECT p.*, COUNT(pi.id) FILTER (WHERE pi.status = 'available') AS stock_count
            FROM products p
            LEFT JOIN product_items pi ON pi.product_id = p.id
            WHERE p.id = $1
            GROUP BY p.id
            "#,
        )
        .bind(product_id)
        .fetch_optional(self.db.inner())
        .await
    }

    /// Поиск по названию и описанию.
    ///
    /// В SQLite `LIKE` не понимает кириллицу в разных регистрах: `lower()` и
    /// `NOCASE` складывают только ASCII. Поэтому подстрока проверяется в Rust,
    /// где `to_lowercase()` работает с юникодом. Каталог — десятки-сотни позиций,
    /// для него это дешевле, чем чинить складывание на стороне СУБД; при росте
    /// заменяется на FTS5 с токенизатором unicode61.
    pub async fn search_products(&self, query: &str) -> Result<Vec<Product>, sqlx::Error> {
        let needle = query.trim().to_lowercase();
        let candidates: Vec<Product> = sqlx::query_as::<_, Product>(
            r#"
            SELECT p.*, COUNT(pi.id) FILTER (WHERE pi.status = 'available') AS stock_count
            FROM products p
            LEFT JOIN product_items pi ON pi.product_id = p.id
            WHERE p.is_active = 1
            GROUP BY p.id
            ORDER BY p.sort_order, p.id
            LIMIT 500
            "#,
        )
        .fetch_all(self.db.inner())
        .await?;

        if needle.is_empty() {
            return Ok(candidates.into_iter().take(20).collect());
        }

        Ok(candidates
            .into_iter()
            .filter(|p| {
                p.title.to_lowercase().contains(&needle)
                    || p.description
                        .as_deref()
                        .unwrap_or_default()
                        .to_lowercase()
                        .contains(&needle)
            })
            .take(20)
            .collect())
    }

    /// Эффективный процент сервиса: товар → категория → настройка default_fee_percent → 20%.
    /// Возвращает базисные пункты (20% = 2000).
    pub async fn get_effective_fee_bp(&self, product_id: i32) -> Result<i64, sqlx::Error> {
        let row: Option<(Option<i64>, Option<i64>)> = sqlx::query_as(
            r#"
            SELECT p.service_fee_percent, c.service_fee_percent
            FROM products p
            JOIN categories c ON c.id = p.category_id
            WHERE p.id = $1
            "#,
        )
        .bind(product_id)
        .fetch_optional(self.db.inner())
        .await?;

        if let Some((product_bp, category_bp)) = row {
            if let Some(bp) = product_bp.or(category_bp) {
                return Ok(bp);
            }
        }

        Ok(crate::services::settings::percent_bp_or(self, "default_fee_percent", 2000).await)
    }

    /// Количество доступных единиц товара.
    pub async fn available_count(&self, product_id: i32) -> Result<i64, sqlx::Error> {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM product_items WHERE product_id = $1 AND status = 'available'",
        )
        .bind(product_id)
        .fetch_one(self.db.inner())
        .await?;
        Ok(count)
    }
}

/// Подписать пользователя на поступление товара.
pub async fn subscribe(state: &AppState, user_id: i32, product_id: i32) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        INSERT INTO notify_subscriptions (user_id, product_id, created_at)
        VALUES ($1, $2, strftime('%Y-%m-%dT%H:%M:%SZ','now'))
        ON CONFLICT (user_id, product_id) DO NOTHING
        "#,
    )
    .bind(user_id)
    .bind(product_id)
    .execute(state.db.inner())
    .await?;
    Ok(())
}

/// Отписать пользователя от поступления товара.
pub async fn unsubscribe(
    state: &AppState,
    user_id: i32,
    product_id: i32,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM notify_subscriptions WHERE user_id = $1 AND product_id = $2")
        .bind(user_id)
        .bind(product_id)
        .execute(state.db.inner())
        .await?;
    Ok(())
}

/// Применить оптовые пороги bulk_tiers к количеству. Всё в центах.
/// Возвращает (base, discount, price).
pub fn apply_bulk_tier(product: &Product, quantity: i32) -> Result<(i64, i64, i64), String> {
    let unit_price = product.price.ok_or("у товара не задана цена")?;
    if quantity < 1 {
        return Err("количество должно быть не меньше 1".into());
    }

    // Умножение проверяется, а не происходит молча: release-сборка заворачивает
    // переполнение, и заказ на 100 единиц дорогого товара превратился бы в
    // отрицательную сумму.
    let base = unit_price
        .checked_mul(quantity as i64)
        .ok_or("цена заказа слишком большая")?;
    let mut effective_unit = unit_price;

    if let Some(tiers) = product.bulk_tiers.as_ref().and_then(|v| v.as_array()) {
        for tier in tiers {
            let min_qty = tier.get("min_qty").and_then(|v| v.as_i64()).unwrap_or(0);
            if (quantity as i64) >= min_qty {
                // Цена ступени приезжает строкой ("12.50") — парсим в центы.
                let tier_price = tier
                    .get("price")
                    .and_then(|v| v.as_str())
                    .and_then(parse_cents)
                    .or_else(|| {
                        tier.get("price")
                            .and_then(|v| v.as_f64())
                            .map(|f| (f * 100.0).round() as i64)
                    });
                if let Some(tp) = tier_price {
                    if tp < effective_unit {
                        effective_unit = tp;
                    }
                }
            }
        }
    }

    let price = effective_unit
        .checked_mul(quantity as i64)
        .ok_or("цена заказа слишком большая")?;
    Ok((base, base - price, price))
}
