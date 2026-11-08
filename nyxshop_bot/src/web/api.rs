//! REST API для MiniApp.
//!
//! Контракт ответа задан фронтендом (`frontend/src/lib/api.ts`), поэтому
//! деньги здесь отдаются строками в долларах (`"12.50"`), а не центами:
//! фронтенд печатает их через `fmtMoney`, который парсит строку и печатает
//! два знака после запятой. Внутри бота деньги — целые центы
//! (`crate::money`), преобразование делается на границе.

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::IntoResponse,
    Extension, Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::models::Product;
use crate::money::{format_cents, parse_cents};
use crate::services::AppState;
use crate::web::auth::AuthUser;

/// Ошибка API в том виде, в котором её ждёт фронтенд: `{"error": "..."}`.
pub struct ApiError {
    pub status: StatusCode,
    pub message: String,
}

impl ApiError {
    pub fn bad(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: message.into(),
        }
    }

    pub fn forbidden(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            message: message.into(),
        }
    }

    pub fn internal(err: impl std::fmt::Display) -> Self {
        tracing::error!("внутренняя ошибка API: {err}");
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: "внутренняя ошибка".into(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> axum::response::Response {
        (self.status, Json(json!({ "error": self.message }))).into_response()
    }
}

/// Ошибка платёжного провайдера: сырой ответ CryptoPay идёт в лог,
/// пользователю — человеческая формулировка. Деловые ошибки сервиса
/// («заказ не найден», «минимальная сумма…») проходят как есть.
fn payment_error(err: String) -> ApiError {
    if err.starts_with("CryptoPay") {
        tracing::error!("сбой платёжного провайдера: {err}");
        ApiError::bad("платёжный сервис временно недоступен — попробуйте позже")
    } else {
        ApiError::bad(err)
    }
}

// ============================================================
// КАТАЛОГ
// ============================================================

/// Категория в том виде, в котором её ждёт фронтенд.
#[derive(Debug, Serialize)]
pub struct CategoryView {
    pub id: i32,
    pub parent_id: Option<i32>,
    pub title: String,
    pub description: Option<String>,
    pub cat_type: String,
    pub is_active: bool,
    pub sort_order: i32,
}

/// Оптовая ступень: цена в долларах строкой.
#[derive(Debug, Serialize)]
pub struct BulkTierView {
    pub min_qty: i64,
    pub price: String,
}

/// Товар в том виде, в котором его ждёт фронтенд.
#[derive(Debug, Serialize)]
pub struct ProductView {
    pub id: i32,
    pub category_id: i32,
    pub title: String,
    pub description: Option<String>,
    /// Цена в долларах строкой (`"3.00"`). `None` — цена не задана.
    pub price: Option<String>,
    pub kind: String,
    pub bulk_tiers: Option<Vec<BulkTierView>>,
    pub is_active: bool,
    pub stock_count: i64,
    /// Можно ли купить прямо сейчас.
    ///
    /// Для складских товаров это «есть единицы на складе», для полуавтоматики
    /// — всегда да: работу выполняет исполнитель, склада за товаром нет.
    /// Фронтенд без этого поля прятал бы кнопку «Купить» у всех товаров
    /// «через исполнителя».
    pub available: bool,
}

/// Нормализовать оптовые ступени: цена приходит в базе и как строка
/// (`"7.20"`), и как число, а фронтенд ждёт строку с двумя знаками.
fn bulk_tiers(value: Option<serde_json::Value>) -> Option<Vec<BulkTierView>> {
    let tiers = value?.as_array()?.clone();
    let mut out = Vec::with_capacity(tiers.len());
    for tier in tiers {
        let min_qty = tier.get("min_qty").and_then(|v| v.as_i64()).unwrap_or(0);
        let price = match tier.get("price") {
            Some(serde_json::Value::String(s)) => parse_cents(s).map(format_cents),
            Some(serde_json::Value::Number(n)) => {
                n.as_f64().map(|f| format_cents((f * 100.0).round() as i64))
            }
            _ => None,
        };
        let Some(price) = price else { continue };
        out.push(BulkTierView { min_qty, price });
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Товар → вид для фронтенда.
fn product_view(product: &Product) -> ProductView {
    let delivery = crate::models::Delivery::parse(&product.kind);
    let available = match delivery {
        Some(d) if d.is_stock() => product.stock_count > 0,
        Some(crate::models::Delivery::Semi) => true,
        // Смена номера оформляется отдельным сценарием (страна и оператор),
        // в MiniApp его нет — такие товары в каталог не попадают.
        _ => false,
    };

    ProductView {
        id: product.id,
        category_id: product.category_id,
        title: product.title.clone(),
        description: product.description.clone(),
        price: product.price.map(format_cents),
        kind: product.kind.clone(),
        bulk_tiers: bulk_tiers(product.bulk_tiers.clone()),
        is_active: product.is_active,
        stock_count: product.stock_count,
        available,
    }
}

/// Товары, которые MiniApp умеет продавать.
///
/// Смена номера выбирает страну и оператора — этого экрана в MiniApp нет,
/// поэтому такие товары покупателю показывать нечего: они только мешали бы
/// выбирать из пустого списка.
fn visible(products: Vec<Product>) -> Vec<ProductView> {
    products
        .iter()
        .filter(|p| crate::models::Delivery::parse(&p.kind) != Some(crate::models::Delivery::Phone))
        .map(product_view)
        .collect()
}

pub async fn list_categories(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let categories = state.get_categories().await.map_err(ApiError::internal)?;

    let view: Vec<CategoryView> = categories
        .iter()
        .map(|c| CategoryView {
            id: c.id,
            parent_id: c.parent_id,
            title: c.title.clone(),
            description: c.description.clone(),
            cat_type: c.cat_type.clone(),
            is_active: c.is_active,
            sort_order: c.sort_order,
        })
        .collect();

    Ok(Json(json!({ "categories": view })))
}

#[derive(Debug, Deserialize)]
pub struct ProductQuery {
    pub category_id: Option<i32>,
    pub q: Option<String>,
}

pub async fn list_products(
    State(state): State<AppState>,
    Query(query): Query<ProductQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let text = query.q.as_deref().map(str::trim).filter(|s| !s.is_empty());

    let products = if let Some(text) = text {
        state.search_products(text).await
    } else if let Some(category_id) = query.category_id {
        state.get_products_by_category(category_id).await
    } else {
        state.get_all_products().await
    }
    .map_err(ApiError::internal)?;

    Ok(Json(json!({ "products": visible(products) })))
}

/// Хиты продаж: товары, которые реально покупали.
pub async fn top_products(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let products = state.get_hits(5).await.map_err(ApiError::internal)?;
    Ok(Json(json!({ "products": visible(products) })))
}

// ============================================================
// ЗАКАЗЫ
// ============================================================

/// Заказ в том виде, в котором его ждёт фронтенд.
#[derive(Debug, Serialize)]
pub struct OrderView {
    pub id: i32,
    pub product_id: i32,
    pub kind: String,
    pub status: String,
    pub quantity: i32,
    /// Итоговая цена заказа в долларах строкой.
    pub price: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub paid_at: Option<chrono::DateTime<chrono::Utc>>,
    pub cancelled_at: Option<chrono::DateTime<chrono::Utc>>,
    pub product_title: String,
}

/// Строка заказа из базы.
///
/// Отдельная структура, а не `crate::models::Order`: фронтенту нужны цена
/// в долларах и время отмены, а внутренняя модель заказа живёт в центах и
/// без `cancelled_at`.
#[derive(Debug, sqlx::FromRow)]
struct OrderRow {
    id: i32,
    product_id: i32,
    kind: String,
    status: String,
    quantity: i32,
    price: i64,
    created_at: chrono::DateTime<chrono::Utc>,
    paid_at: Option<chrono::DateTime<chrono::Utc>>,
    cancelled_at: Option<chrono::DateTime<chrono::Utc>>,
    product_title: String,
}

impl OrderRow {
    fn into_view(self) -> OrderView {
        OrderView {
            id: self.id,
            product_id: self.product_id,
            kind: self.kind,
            status: self.status,
            quantity: self.quantity,
            price: format_cents(self.price),
            created_at: self.created_at,
            paid_at: self.paid_at,
            cancelled_at: self.cancelled_at,
            product_title: self.product_title,
        }
    }
}

/// Сколько заказов показывать в истории.
const ORDERS_LIMIT: i64 = 100;

pub async fn list_orders(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let rows: Vec<OrderRow> = sqlx::query_as(
        r#"
        SELECT o.id, o.product_id, o.kind, o.status, o.quantity, o.price,
               o.created_at, o.paid_at, o.cancelled_at,
               p.title AS product_title
        FROM orders o
        JOIN products p ON p.id = o.product_id
        WHERE o.buyer_id = $1
        ORDER BY o.id DESC
        LIMIT $2
        "#,
    )
    .bind(user.internal_id)
    .bind(ORDERS_LIMIT)
    .fetch_all(state.db.inner())
    .await
    .map_err(ApiError::internal)?;

    let orders: Vec<OrderView> = rows.into_iter().map(OrderRow::into_view).collect();
    Ok(Json(json!({ "orders": orders })))
}

#[derive(Debug, Deserialize)]
pub struct CreateOrderRequest {
    pub product_id: i32,
    pub quantity: Option<i32>,
}

pub async fn create_order(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Json(body): Json<CreateOrderRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let request = crate::models::CreateOrderRequest {
        product_id: body.product_id,
        quantity: body.quantity,
    };

    // Промокод в MiniApp не вводится: поле есть только в боте.
    let (order_id, price) =
        crate::services::orders::create_order(&state, user.internal_id, &request, None)
            .await
            .map_err(ApiError::bad)?;

    Ok(Json(json!({
        "order_id": order_id,
        "price": format_cents(price),
    })))
}

pub async fn cancel_order(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<i32>,
) -> Result<StatusCode, ApiError> {
    crate::services::orders::cancel_order(&state, id, user.internal_id)
        .await
        .map_err(ApiError::bad)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Счёт на оплату заказа: ссылка CryptoPay, которую открывает MiniApp.
pub async fn pay_order(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Path(id): Path<i32>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let pay_url = crate::services::payments::create_order_invoice(&state, id, user.internal_id)
        .await
        .map_err(payment_error)?;
    Ok(Json(json!({ "pay_url": pay_url })))
}

// ============================================================
// ПРОФИЛЬ И БАЛАНС
// ============================================================

pub async fn get_profile(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let profile = crate::services::profile::get_profile(&state, user.internal_id)
        .await
        .map_err(ApiError::internal)?;

    Ok(Json(json!({
        "id": profile.id,
        "tg_id": profile.tg_id,
        "username": profile.username,
        "first_name": profile.first_name,
        "last_name": profile.last_name,
        "balance_buyer": format_cents(profile.balance_buyer),
        "balance_executor": format_cents(profile.balance_executor),
        "is_admin": user.is_admin,
        "photo_url": user.photo_url,
    })))
}

pub async fn get_balance(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let balance = crate::services::balance::get_balance(&state, user.internal_id)
        .await
        .map_err(ApiError::internal)?;

    Ok(Json(json!({
        "balance_buyer": format_cents(balance.balance_buyer),
        "balance_executor": format_cents(balance.balance_executor),
    })))
}

/// Строка операции из базы.
#[derive(Debug, sqlx::FromRow)]
struct TransactionRow {
    id: i64,
    r#type: String,
    amount: i64,
    balance_after: i64,
    created_at: chrono::DateTime<chrono::Utc>,
}

pub async fn list_transactions(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let rows: Vec<TransactionRow> = sqlx::query_as(
        r#"
        SELECT id, type, amount, balance_after, created_at
        FROM transactions
        WHERE user_id = $1
        ORDER BY id DESC
        LIMIT 20
        "#,
    )
    .bind(user.internal_id)
    .fetch_all(state.db.inner())
    .await
    .map_err(ApiError::internal)?;

    let transactions: Vec<serde_json::Value> = rows
        .into_iter()
        .map(|t| {
            json!({
                "id": t.id,
                "type": t.r#type,
                "amount": format_cents(t.amount),
                "balance_after": format_cents(t.balance_after),
                "created_at": t.created_at,
            })
        })
        .collect();

    Ok(Json(json!({ "transactions": transactions })))
}

#[derive(Debug, Deserialize)]
pub struct DepositRequest {
    /// Сумма в долларах строкой: `"10"` или `"10.50"`.
    pub amount: String,
}

pub async fn create_deposit(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    Json(body): Json<DepositRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let amount = parse_cents(&body.amount)
        .ok_or_else(|| ApiError::bad("сумма должна быть числом, например 10 или 10.50"))?;

    let pay_url =
        crate::services::payments::create_deposit_invoice(&state, user.internal_id, amount)
            .await
            .map_err(payment_error)?;

    Ok(Json(json!({ "pay_url": pay_url })))
}

// ============================================================
// АДМИНКА
// ============================================================

/// Заголовок с паролем админки.
///
/// Пароль проверяется на каждом обращении к веб-админке, а не только при
/// входе: иначе проверка обходится прямым запросом статистики, и второй
/// фактор ничего не защищает.
const ADMIN_PASSWORD_HEADER: &str = "X-Admin-Password";

/// Тело запроса входа в админку.
///
/// Пароль принимается и в теле, и в заголовке: тело нужно форме входа,
/// заголовок — чтобы статистика спрашивалась тем же паролем без повторного
/// ввода.
#[derive(Debug, Deserialize)]
pub struct AdminAuthRequest {
    #[serde(default)]
    pub password: String,
}

/// Проверить пароль и права админа.
fn check_admin(state: &AppState, user: &AuthUser, password: Option<&str>) -> Result<(), ApiError> {
    if !user.is_admin {
        return Err(ApiError::forbidden("нет доступа"));
    }

    let expected = state.settings.admin_password.as_deref().unwrap_or_default();
    if expected.is_empty() {
        return Err(ApiError::forbidden(
            "второй фактор не настроен: задайте ADMIN_PASSWORD",
        ));
    }

    let Some(password) = password else {
        return Err(ApiError {
            status: StatusCode::UNAUTHORIZED,
            message: "неверный пароль".into(),
        });
    };

    if !crate::services::auth::verify_admin_password(&state.settings, password) {
        return Err(ApiError {
            status: StatusCode::UNAUTHORIZED,
            message: "неверный пароль".into(),
        });
    }

    Ok(())
}

/// Пароль из заголовка запроса.
fn admin_password(headers: &axum::http::HeaderMap) -> Option<&str> {
    headers.get(ADMIN_PASSWORD_HEADER)?.to_str().ok()
}

/// Вход в админку MiniApp: только для админов и только с паролем.
pub async fn admin_auth(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    headers: axum::http::HeaderMap,
    Json(body): Json<AdminAuthRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let password = admin_password(&headers).or(Some(body.password.as_str()));
    check_admin(&state, &user, password)?;

    Ok(Json(json!({ "ok": true })))
}

/// Сводка для админки.
pub async fn admin_stats(
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
    headers: axum::http::HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    check_admin(&state, &user, admin_password(&headers))?;

    let stats = crate::services::admin::get_stats(&state)
        .await
        .map_err(ApiError::internal)?;

    Ok(Json(json!({
        "stats": {
            "total_orders": stats.total_orders,
            "completed_orders": stats.completed_orders,
            "total_revenue": format_cents(stats.total_revenue),
            "active_orders": stats.active_orders,
            "total_users": stats.total_users,
            "db_size_bytes": crate::services::admin::db_size_bytes(&state)
                .await
                .unwrap_or(0),
        }
    })))
}
