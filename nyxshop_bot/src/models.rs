use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

// Все денежные поля — целые центы (x100), все проценты — базисные пункты (x100).
// Единицы и их разбор см. crate::money.
//
// Структуры здесь только те, на которые кто-то опирается. Модели invoices,
// transactions, settings, product_items появляются вместе с тем кодом, который
// их читает, а не «на будущее».

/// Пользователь системы.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct User {
    pub id: i32,
    pub tg_id: i64,
    pub username: Option<String>,
    pub first_name: Option<String>,
    pub last_name: Option<String>,
    pub is_executor: bool,
    pub is_admin: bool,
    pub is_blocked: bool,
    pub executor_alias: Option<String>,
    pub balance_buyer: i64,
    pub balance_executor: i64,
    pub rating_points: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Категория товара.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct Category {
    pub id: i32,
    pub parent_id: Option<i32>,
    pub title: String,
    pub description: Option<String>,
    pub cat_type: String,
    pub service_fee_percent: Option<i64>,
    pub forum_chat_id: Option<i64>,
    pub forum_topic_id: Option<i32>,
    pub is_active: bool,
    pub sort_order: i32,
    pub created_at: DateTime<Utc>,
}

/// Товар в каталоге.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct Product {
    pub id: i32,
    pub category_id: i32,
    pub title: String,
    pub description: Option<String>,
    pub price: Option<i64>,
    pub service_fee_percent: Option<i64>,
    pub kind: String,
    pub bulk_tiers: Option<serde_json::Value>,
    pub is_active: bool,
    pub sort_order: i32,
    pub stock_count: i64,
    pub created_at: DateTime<Utc>,
}

/// Заказ.
#[derive(Debug, Clone, Default, Serialize, Deserialize, sqlx::FromRow)]
pub struct Order {
    pub id: i32,
    pub buyer_id: i32,
    pub product_id: i32,
    pub kind: String,
    pub status: String,
    pub quantity: i32,
    pub price: i64,
    pub base_price: Option<i64>,
    pub discount_amount: i64,
    pub fee_percent: i64,
    pub fee_amount: i64,
    pub executor_amount: i64,
    pub executor_id: Option<i32>,
    /// Кто предложил отменить: buyer | executor. Нужен экрану — подтверждать
    /// отмену должен второй участник, а не тот, кто её завёл.
    pub cancel_initiator: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub paid_at: Option<DateTime<Utc>>,
    /// Доставка кода по смене номера. Не путать с `paid_at`: счёт могут
    /// оплатить, а номер ещё не выдан — экраны «Копировать код» и «Другой
    /// номер» должны смотреть сюда.
    pub code_delivered_at: Option<DateTime<Utc>>,
    pub product_title: Option<String>,
    /// Тип выдачи товара (`products.kind`). Статус заказа сам по себе не
    /// различает аккаунты и обычные файлы: у обоих `kind = "auto"`, а гарантия,
    /// сброс сессии и меню «Аккаунт» законны только для аккаунтов.
    pub product_kind: Option<String>,
    /// Тип выдачи, зафиксированный при оформлении заказа. Ведущий, не
    /// `product_kind`: админ вправе сменить тип товара, а обещания покупателю
    /// по уже оплаченному заказу от этого меняться не должны.
    pub delivery_kind: Option<String>,
}

/// Как товар отдаётся покупателю — единственный источник правды для всех
/// решений «что с этим заказом делать».
///
/// В базе исторически живут старые написания (`unit`, `phone_change`,
/// `semi_automatic`), поэтому распознаём и их, а сами пишем всегда канон.
/// Сравнения вида `kind == "unit"`, разбросанные по обработчикам, — это способ
/// однажды забыть новую ветку и продать аккаунт без гарантии.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// Аккаунты со склада: `.session`/`.zip`, гарантия и меню аккаунта.
    Acc,
    /// Обычный файл со склада: ключи, ссылки, тексты. Гарантии аккаунта нет.
    Other,
    /// Работу выполняет исполнитель.
    Semi,
    /// Номер для смены через SMS-провайдера.
    Phone,
}

impl Delivery {
    /// Все типы — для подсказок админу.
    pub const ALL: [Delivery; 4] = [
        Delivery::Acc,
        Delivery::Other,
        Delivery::Semi,
        Delivery::Phone,
    ];

    /// Расшифровать значение из `products.kind`. `None` — типа, который бот
    /// обслуживать не умеет, поэтому заказ по такому товару заводить нельзя.
    pub fn parse(kind: &str) -> Option<Delivery> {
        Some(match kind.trim().to_ascii_lowercase().as_str() {
            "acc" | "unit" => Delivery::Acc,
            "other" => Delivery::Other,
            "semi" | "semi_automatic" => Delivery::Semi,
            "phone" | "phone_change" => Delivery::Phone,
            _ => return None,
        })
    }

    /// Как писать в базу.
    pub fn as_str(self) -> &'static str {
        match self {
            Delivery::Acc => "acc",
            Delivery::Other => "other",
            Delivery::Semi => "semi",
            Delivery::Phone => "phone",
        }
    }

    /// Человеческое название для экранов.
    pub fn label(self) -> &'static str {
        match self {
            Delivery::Acc => "аккаунты со склада",
            Delivery::Other => "файл со склада",
            Delivery::Semi => "через исполнителя",
            Delivery::Phone => "смена номера",
        }
    }

    /// Есть ли у товара склад: единицы резервируются при заказе и уходят в sold
    /// при оплате.
    pub fn is_stock(self) -> bool {
        matches!(self, Delivery::Acc | Delivery::Other)
    }

    /// Только у аккаунтов есть гарантия, сброс сессии и меню «Аккаунт».
    pub fn is_account(self) -> bool {
        self == Delivery::Acc
    }
}

impl Product {
    /// Тип выдачи этого товара.
    pub fn delivery(&self) -> Option<Delivery> {
        Delivery::parse(&self.kind)
    }
}

impl Order {
    /// Тип выдачи, зафиксированный заказом.
    ///
    /// У старых заказов `delivery_kind` пуст — тогда берём тип товара: он
    /// менялся, но лучше сегодняшнее приближение, чем никакого.
    pub fn delivery(&self) -> Option<Delivery> {
        self.delivery_kind
            .as_deref()
            .and_then(Delivery::parse)
            .or_else(|| self.product_kind.as_deref().and_then(Delivery::parse))
    }

    /// Выдан ли по этому заказу аккаунт, а не обычный файл.
    pub fn is_account_product(&self) -> bool {
        self.delivery().is_some_and(Delivery::is_account)
    }
}

/// Ответ профиля.
#[derive(Debug, Clone, Serialize, Default)]
pub struct ProfileResponse {
    pub id: i32,
    pub tg_id: i64,
    pub username: Option<String>,
    pub first_name: Option<String>,
    pub last_name: Option<String>,
    pub balance_buyer: i64,
    pub balance_executor: i64,
    pub rating_points: i32,
    pub is_executor: bool,
    pub is_admin: bool,
    pub is_blocked: bool,
}

/// Запрос создания заказа.
#[derive(Debug, Deserialize)]
pub struct CreateOrderRequest {
    pub product_id: i32,
    pub quantity: Option<i32>,
}
