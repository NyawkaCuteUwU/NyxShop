use crate::emojis::*;
use crate::handlers::common::{cb_chat, cb_msg};
use crate::html::{esc, fit};
use crate::keyboards::*;
use crate::models::Delivery;
use crate::services::{balance, AppState};
use sqlx;
use teloxide::{
    prelude::*,
    types::{InlineKeyboardButton, ParseMode},
};
use tracing::{error, info, warn};

/// Дерево каталога: (id, заголовок, подкатегории).
type CategoryTree = Vec<(i32, String, Vec<(i32, String)>)>;

/// Сколько строк на одной странице категории.
///
/// Telegram не принимает клавиатуру больше ста кнопок, а такую простыню ещё и
/// невозможно прочитать. Заодно режем N+1: остаток считаем только для той
/// страницы, которую показываем.
const PAGE_ROWS: usize = 30;

/// Сколько корневых категорий на одной странице корня.
///
/// Каждая корневая строка разворачивается до четырёх кнопок (сама категория плюс
/// три подкатегории), поэтому страница заметно короче, чем в категории.
const ROOT_PAGE: usize = 15;

/// Строка экрана категории — подкатегория или товар одним списком, чтобы
/// перелистывался общий список, а не два независимых.
enum CatEntry<'a> {
    Sub(&'a crate::models::Category),
    Product(&'a crate::models::Product),
}

pub async fn cb_catalog_root(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    // Корень листается: корневых категорий вместе с подкатегориями легко набирается
    // больше, чем Telegram принимает кнопок на экран, а `kb` хвост отрезает молча —
    // товары за хвостом стали бы недостижимы.
    let offset: usize = cb
        .data
        .as_deref()
        .and_then(|d| d.strip_prefix("catalog:root:"))
        .and_then(|rest| rest.split(':').next())
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);

    let categories = state.get_categories().await.unwrap_or_default();

    if categories.is_empty() {
        bot.edit_message_text(
            cb_chat(&cb.message, cb.from.id),
            cb_msg(&cb.message),
        )
        .text(format!("{} Каталог пуст — загляни позже <tg-emoji emoji-id=\"5220070652756635426\">🙂</tg-emoji>", ce(&CATALOG)))
        .parse_mode(ParseMode::Html)
        .reply_markup(back_to_menu())
        .await?;
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    let mut roots: CategoryTree = Vec::new();
    // Корень — категория без родителя ИЛИ с родителем, которого в активном
    // каталоге нет: иначе сирота (сняли подкатегорию-родителя) не попадает ни
    // на один экран, и её товары становятся недостижимыми.
    let known: std::collections::HashSet<i32> = categories.iter().map(|c| c.id).collect();
    for cat in &categories {
        let is_root = cat
            .parent_id
            .map(|parent| !known.contains(&parent))
            .unwrap_or(true);
        if is_root {
            let subs: Vec<(i32, String)> = categories
                .iter()
                .filter(|c| c.parent_id == Some(cat.id))
                .map(|c| (c.id, c.title.clone()))
                .collect();
            roots.push((cat.id, cat.title.clone(), subs));
        }
    }

    let mut rows: Vec<Vec<InlineKeyboardButton>> = Vec::new();

    // Смещение из устаревшей кнопки (категории сняли, пока экран лежал открытым)
    // иначе дало бы пустую страницу.
    let offset = if roots.is_empty() {
        0
    } else {
        offset.min(roots.len() - 1)
    };
    let page = &roots[offset..(offset + ROOT_PAGE).min(roots.len())];

    for (id, title, subs) in page.iter() {
        let caption = if subs.is_empty() {
            short(title)
        } else {
            short(&format!("{title} · {} подкатегорий", subs.len()))
        };
        rows.push(vec![btn(&CATALOG, &caption, &format!("catalog:cat:{id}"))]);
        for (sub_id, sub_title) in subs.iter().take(3) {
            rows.push(vec![btn(
                &CATALOG,
                &format!("↳ {sub_title}"),
                &format!("catalog:cat:{sub_id}"),
            )]);
        }
    }

    let mut nav: Vec<InlineKeyboardButton> = Vec::new();
    if offset > 0 {
        nav.push(btn(
            &BACK,
            "Предыдущая страница",
            &format!("catalog:root:{}", offset.saturating_sub(ROOT_PAGE)),
        ));
    }
    if offset + ROOT_PAGE < roots.len() {
        nav.push(btn(
            &ARROW,
            &format!("Следующая страница (всего {})", roots.len()),
            &format!("catalog:root:{}", offset + ROOT_PAGE),
        ));
    }
    if !nav.is_empty() {
        rows.push(nav);
    }

    rows.push(vec![btn(&SEARCH, "Поиск по каталогу", "catalog:search")]);
    rows.push(vec![btn(&BACK, "В главное меню", "menu")]);

    bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
        .text(format!(
            "{} <b>Каталог</b> — выбери категорию:",
            ce(&CATALOG)
        ))
        .parse_mode(ParseMode::Html)
        .reply_markup(kb(rows))
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

pub async fn cb_catalog_cat(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let data = cb.data.unwrap_or_default();
    // `catalog:cat:<id>` — первая страница, `catalog:cat:<id>:<offset>` — дальше.
    let mut parts = data.strip_prefix("catalog:cat:").unwrap_or("").split(':');
    let category_id: i32 = parts.next().unwrap_or("").parse().unwrap_or(0);
    let offset: usize = parts.next().unwrap_or("").parse().unwrap_or(0);

    let subs = state
        .get_subcategories(category_id)
        .await
        .unwrap_or_default();
    let products = state
        .get_products_by_category(category_id)
        .await
        .unwrap_or_default();

    let cat_title: Option<String> =
        sqlx::query_scalar("SELECT title FROM categories WHERE id = $1")
            .bind(category_id)
            .fetch_optional(state.db.inner())
            .await
            .ok()
            .flatten();
    let cat_title = cat_title.unwrap_or_else(|| "Категория".to_string());

    let mut entries: Vec<CatEntry<'_>> = Vec::with_capacity(subs.len() + products.len());
    entries.extend(subs.iter().map(CatEntry::Sub));
    entries.extend(products.iter().map(CatEntry::Product));

    // Смещение из устаревшей кнопки (товары сняли, пока экран лежал открытым)
    // иначе даст пустую страницу — держим его внутри списка.
    let offset = if entries.is_empty() {
        0
    } else {
        offset.min(entries.len() - 1)
    };
    let page = &entries[offset..(offset + PAGE_ROWS).min(entries.len())];

    let mut rows: Vec<Vec<InlineKeyboardButton>> = Vec::new();

    for entry in page {
        match entry {
            CatEntry::Sub(s) => rows.push(vec![btn(
                &CATALOG,
                &short(&s.title),
                &format!("catalog:cat:{}", s.id),
            )]),
            CatEntry::Product(p) => {
                let avail = state.available_count(p.id).await.unwrap_or(0);
                // Подпись зависит от типа выдачи: у склада показываем остатки,
                // у смены номера цены заранее нет, у полуавтоматики остатков нет.
                let label = match p.delivery() {
                    Some(Delivery::Phone) => {
                        format!("{} — цена зависит от оператора", short(&p.title))
                    }
                    Some(Delivery::Semi) | None => {
                        format!("{} — {}", short(&p.title), format_price(p.price))
                    }
                    Some(_) => format!(
                        "{} — {} (в наличии: {})",
                        short(&p.title),
                        format_price(p.price),
                        avail
                    ),
                };
                rows.push(vec![btn(
                    &PRODUCT,
                    &label,
                    &format!("catalog:prod:{}", p.id),
                )]);
            }
        }
    }

    let mut nav: Vec<InlineKeyboardButton> = Vec::new();
    if offset > 0 {
        nav.push(btn(
            &BACK,
            "Предыдущая страница",
            &format!(
                "catalog:cat:{category_id}:{}",
                offset.saturating_sub(PAGE_ROWS)
            ),
        ));
    }
    if offset + PAGE_ROWS < entries.len() {
        nav.push(btn(
            &ARROW,
            &format!("Следующая страница (всего {})", entries.len()),
            &format!("catalog:cat:{category_id}:{}", offset + PAGE_ROWS),
        ));
    }
    if !nav.is_empty() {
        rows.push(nav);
    }

    let parent_id: Option<i32> =
        sqlx::query_scalar("SELECT parent_id FROM categories WHERE id = $1")
            .bind(category_id)
            .fetch_optional(state.db.inner())
            .await
            .ok()
            .flatten();

    if let Some(parent_id) = parent_id {
        rows.push(vec![btn(
            &BACK,
            "Назад",
            &format!("catalog:cat:{parent_id}"),
        )]);
    } else {
        rows.push(vec![btn(&BACK, "Категории", "catalog:root")]);
    }

    // Номер страницы нужен: без него непонятно, тот же это список или уже другой.
    let heading = if entries.len() > PAGE_ROWS {
        format!(
            " · стр. {} из {}",
            offset / PAGE_ROWS + 1,
            entries.len().div_ceil(PAGE_ROWS)
        )
    } else {
        String::new()
    };

    bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
        .text(fit(&format!(
            "{} <b>{}{}</b>",
            ce(&CATALOG),
            esc(&cat_title),
            heading
        )))
        .parse_mode(ParseMode::Html)
        .reply_markup(kb(rows))
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

pub async fn cb_product(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let data = cb.data.unwrap_or_default();
    let product_id: i32 = data
        .strip_prefix("catalog:prod:")
        .unwrap_or("")
        .parse()
        .unwrap_or(0);

    let product = match state.get_product(product_id).await {
        Ok(Some(p)) => p,
        Ok(None) => {
            // Молчаливый ответ на колбэк = тап и ничего не происходит.
            bot.answer_callback_query(cb.id)
                .text("Товар уже снят с продажи")
                .show_alert(true)
                .await?;
            return Ok(());
        }
        Err(e) => {
            warn!("ошибка получения товара {product_id}: {e}");
            bot.answer_callback_query(cb.id).await?;
            return Ok(());
        }
    };

    let avail = state.available_count(product_id).await.unwrap_or(0);
    let price_text = format_price(product.price);
    let description = esc(product.description.as_deref().unwrap_or("—"));

    // Текст карточки зависит от того, ЧТО покупатель получает: аккаунт, файл,
    // работу исполнителя или номер. Один и тот же «auto» у аккаунта и у файла
    // гарантирует разное.
    let text = match product.delivery() {
        Some(Delivery::Acc) => format!(
            "{} <b>{}</b>\n\n{}\n\n{} Цена: <b>{price_text}</b>\n{} В наличии: <b>{avail}</b>\n\n{} После оплаты придут файлы аккаунтов; гарантия — на срок из правил, её видно в карточке заказа.",
            ce(&CATALOG),
            esc(&product.title),
            description,
            ce(&PRICE),
            ce(&IN_STOCK),
            ce(&SHIELD)
        ),
        Some(Delivery::Other) => format!(
            "{} <b>{}</b>\n\n{}\n\n{} Цена: <b>{price_text}</b>\n{} В наличии: <b>{avail}</b>\n\n{} После оплаты придёт файл — открываешь и пользуешься.",
            ce(&CATALOG),
            esc(&product.title),
            description,
            ce(&PRICE),
            ce(&IN_STOCK),
            ce(&FILE)
        ),
        Some(Delivery::Phone) => format!(
            "{} <b>{}</b>\n\n{}\n\n{} Цена: зависит от страны и оператора — назовём её при выборе.\n\n{} Порядок: выбор страны {} оператор {} оплата {} номер + SMS-код.",
            ce(&PRODUCT),
            esc(&product.title),
            description,
            ce(&PRICE),
            ce(&INFO),
            ce(&ARROW),
            ce(&ARROW),
            ce(&ARROW)
        ),
        Some(Delivery::Semi) => format!(
            "{} <b>{}</b>\n\n{}\n\n{} Цена: <b>{price_text}</b>\n\n{} После оплаты публикуем заявку исполнителям — начнём, как только кто-то возьмёт.",
            ce(&PRODUCT),
            esc(&product.title),
            description,
            ce(&PRICE),
            ce(&EXECUTORS)
        ),
        // Тип товара админ вписал руками и бот его не узнаёт. Покупателю
        // показываем честное «уточним», а не обещание выдачи.
        None => format!(
            "{} <b>{}</b>\n\n{}\n\n{} Цена: <b>{price_text}</b>\n\n{} У этого товара пока не настроен тип выдачи — уточни, как он отдаётся, в поддержке.",
            ce(&PRODUCT),
            esc(&product.title),
            description,
            ce(&PRICE),
            ce(&SUPPORT)
        ),
    };

    // Описание товара пишет админ. Без ограничения длинное описание собрало бы
    // экран длиннее 4096 символов — и карточка не открылась бы вовсе.
    let text = fit(&text);

    bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
        .text(text)
        .parse_mode(ParseMode::Html)
        .reply_markup(product_card(
            product_id,
            Some(avail),
            &price_text,
            &product.kind,
            product.category_id,
        ))
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

pub async fn cb_hits(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let products = state.get_hits(5).await.unwrap_or_default();

    if products.is_empty() {
        bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
            .text(format!("{} Хиты: пока нет товаров.", ce(&HITS)))
            .parse_mode(ParseMode::Html)
            .reply_markup(back_to_menu())
            .await?;
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    let mut rows: Vec<Vec<InlineKeyboardButton>> = products
        .iter()
        .map(|p| vec![btn(&HITS, &p.title, &format!("catalog:prod:{}", p.id))])
        .collect();
    rows.push(vec![btn(&BACK, "В главное меню", "menu")]);

    let text = format!("{} <b>Хиты продаж</b>\n\nЧто чаще всего берут:", ce(&HITS));

    bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
        .text(text)
        .parse_mode(ParseMode::Html)
        .reply_markup(kb(rows))
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

pub async fn cb_notify_subscribe(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
) -> ResponseResult<()> {
    let data = cb.data.unwrap_or_default();
    let product_id: i32 = data
        .strip_prefix("notify:subscribe:")
        .unwrap_or("")
        .parse()
        .unwrap_or(0);

    let product = state.get_product(product_id).await.unwrap_or_default();
    if product.is_none() {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }
    let product = product.unwrap();

    let tg_id = cb.from.id.0 as i64;
    let internal_id = crate::services::profile::upsert_user(
        &state,
        tg_id,
        cb.from.username.clone(),
        Some(cb.from.first_name.clone()),
        cb.from.last_name.clone(),
    )
    .await
    .unwrap_or(0);

    // Подписку надо записать: раньше бот рапортовал «вы подписаны», а таблица
    // оставалась пустой, и при поступлении товара никто не получал уведомление.
    if let Err(e) = crate::services::catalog::subscribe(&state, internal_id, product_id).await {
        error!("подписку не сохранили: {e}");
        bot.answer_callback_query(cb.id)
            .text("Не смог сохранить подписку, попробуй ещё раз.")
            .show_alert(true)
            .await?;
        return Ok(());
    }

    bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
        .text(fit(&format!(
            "{} Подписал тебя на «{}». Напишу, как только товар появится.",
            ce(&NOTIFY),
            esc(&product.title)
        )))
        .parse_mode(ParseMode::Html)
        .reply_markup(notify_subscribed(product_id))
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

pub async fn cb_notify_unsubscribe(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
) -> ResponseResult<()> {
    let data = cb.data.unwrap_or_default();
    let product_id: i32 = data
        .strip_prefix("notify:unsubscribe:")
        .unwrap_or("")
        .parse()
        .unwrap_or(0);

    let tg_id = cb.from.id.0 as i64;
    let internal_id = crate::services::profile::upsert_user(
        &state,
        tg_id,
        cb.from.username.clone(),
        Some(cb.from.first_name.clone()),
        cb.from.last_name.clone(),
    )
    .await
    .unwrap_or(0);

    if let Err(e) = crate::services::catalog::unsubscribe(&state, internal_id, product_id).await {
        error!("подписку не сняли: {e}");
    }

    bot.edit_message_text(
        cb_chat(&cb.message, cb.from.id),
        cb_msg(&cb.message),
    )
    .text("<tg-emoji emoji-id=\"5278619986238122736\">🔕</tg-emoji> Подписка на поступление снята.")
    .parse_mode(ParseMode::Html)
    .reply_markup(kb(vec![
        vec![btn(
            &PAID,
            "Снова подписаться",
            &format!("notify:subscribe:{product_id}"),
        )],
        vec![btn(&BACK, "Назад", &format!("catalog:prod:{product_id}"))],
        vec![btn(&BACK, "В главное меню", "menu")],
    ]))
    .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

pub async fn cb_buy_qty(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let data = cb.data.unwrap_or_default();
    let parts: Vec<&str> = data.split(':').collect();
    if parts.len() < 3 {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }
    let product_id: i32 = parts[2].parse().unwrap_or(0);

    let product = state.get_product(product_id).await.unwrap_or_default();
    if product.is_none() {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }
    let product = product.unwrap();

    let avail = state.available_count(product_id).await.unwrap_or(0);
    bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
        .text(fit(&format!(
            "{} <b>Сколько нужно?</b>\n\nТовар: {}\nВ наличии: {avail}",
            ce(&CATALOG),
            esc(&product.title)
        )))
        .parse_mode(ParseMode::Html)
        .reply_markup(quantity_pick(product_id, avail))
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

/// Полуавтоматический заказ: оформляем как обычный, но после оплаты заявка
/// уходит исполнителям, а не выдаётся со склада (ТЗ 7.5).
pub async fn cb_buy_semi(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let data = cb.data.clone().unwrap_or_default();
    let product_id: i32 = data
        .strip_prefix("buy:semi:")
        .unwrap_or("")
        .parse()
        .unwrap_or(0);

    let product = state.get_product(product_id).await.unwrap_or_default();
    let Some(product) = product else {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    };

    let tg_id = cb.from.id.0 as i64;
    let user = match crate::services::profile::upsert_user(
        &state,
        tg_id,
        cb.from.username.clone(),
        Some(cb.from.first_name.clone()),
        cb.from.last_name.clone(),
    )
    .await
    {
        Ok(id) => id,
        Err(e) => {
            warn!("покупателя {tg_id} не записали: {e}");
            bot.answer_callback_query(cb.id)
                .text("Не удалось тебя зарегистрировать, попробуй ещё раз.")
                .show_alert(true)
                .await?;
            return Ok(());
        }
    };

    let promo = applied_promo(&state, tg_id, product_id).await;
    let (order_id, price, pay_url) = match start_purchase(&state, user, product_id, 1, promo).await
    {
        Ok(result) => result,
        Err(e) => {
            bot.answer_callback_query(cb.id)
                .text(crate::html::popup(&e))
                .show_alert(true)
                .await?;
            return Ok(());
        }
    };

    let chat_id = cb_chat(&cb.message, cb.from.id);
    let message_id = cb_msg(&cb.message);
    show_payment(
        bot.clone(),
        &state,
        user,
        chat_id,
        message_id,
        order_id,
        price,
        Some(&pay_url),
    )
    .await
    .ok();

    // Покупателю полезно знать, что дальше будет исполнитель, а не файл.
    bot.send_message(
        chat_id,
        fit(&format!(
            "{} Заказ «{}» выполняют через исполнителя: после оплаты опубликуем заявку, и как только кто-то её возьмёт — увидишь это в карточке заказа.",
            ce(&EXECUTORS),
            esc(&product.title)
        )),
    )
    .parse_mode(ParseMode::Html)
    .await
    .ok();

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

pub async fn cb_buy_confirm(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let data = cb.data.unwrap_or_default();
    let parts: Vec<&str> = data.split(':').collect();
    if parts.len() < 4 {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }
    let product_id: i32 = parts[2].parse().unwrap_or(0);
    let quantity: i32 = parts[3].parse().unwrap_or(1);

    let tg_id = cb.from.id.0 as i64;
    let user = match crate::services::profile::upsert_user(
        &state,
        tg_id,
        cb.from.username.clone(),
        Some(cb.from.first_name.clone()),
        cb.from.last_name.clone(),
    )
    .await
    {
        Ok(u) => u,
        Err(e) => {
            warn!("upsert_user failed: {e}");
            bot.answer_callback_query(cb.id).await.ok();
            bot.edit_message_text(
                cb_chat(&cb.message, cb.from.id),
                cb_msg(&cb.message),
            )
            .text("<tg-emoji emoji-id=\"5220197908342648622\">⚠️</tg-emoji> Не смог тебя зарегистрировать. Попробуй ещё раз.")
            .parse_mode(ParseMode::Html)
            .reply_markup(back_to_menu())
            .await
            .ok();
            return Ok(());
        }
    };

    let promo = applied_promo(&state, cb.from.id.0 as i64, product_id).await;
    let (order_id, price, pay_url) =
        match start_purchase(&state, user, product_id, quantity, promo).await {
            Ok(result) => result,
            Err(e) => {
                bot.answer_callback_query(cb.id)
                    .text(crate::html::popup(&e))
                    .show_alert(true)
                    .await?;
                return Ok(());
            }
        };

    let chat_id = cb_chat(&cb.message, cb.from.id);
    let message_id = cb_msg(&cb.message);
    show_payment(
        bot.clone(),
        &state,
        user,
        chat_id,
        message_id,
        order_id,
        price,
        Some(&pay_url),
    )
    .await
    .ok();

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

/// Создать заказ и выставить счёт на оплату.
///
/// Общая точка для всех способов покупки: пресет количества, свой ввод и повтор.
/// Возвращает `(номер заказа, цена в центах, ссылка на оплату)` или текст ошибки.
pub async fn start_purchase(
    state: &AppState,
    user: i32,
    product_id: i32,
    quantity: i32,
    promo: Option<String>,
) -> Result<(i32, i64, String), String> {
    // Двойной тап по «Купить» не должен плодить второй заказ на те же единицы:
    // незакрытая заявка на этот же товар и количество за последние 10 минут
    // переиспользуется вместе со своим счётом. С промокодом не переиспользуем —
    // там сумма зависит от того, засчитан ли уже код.
    if promo.is_none() {
        let open: Option<(i32, i64)> = sqlx::query_as(
            r#"
            SELECT id, price FROM orders
            WHERE buyer_id = $1 AND product_id = $2 AND quantity = $3
              AND status = 'awaiting_payment'
              AND created_at >= strftime('%Y-%m-%dT%H:%M:%SZ','now','-10 minutes')
            ORDER BY id DESC
            LIMIT 1
            "#,
        )
        .bind(user)
        .bind(product_id)
        .bind(quantity)
        .fetch_optional(state.db.inner())
        .await
        .map_err(|e| e.to_string())?;

        if let Some((order_id, price)) = open {
            return match crate::services::payments::create_order_invoice(state, order_id, user)
                .await
            {
                Ok(pay_url) => Ok((order_id, price, pay_url)),
                Err(e) => {
                    error!("счёт по заказу #{order_id} не продлён: {e}");
                    Err("Не смог выставить счёт на оплату. Попробуй ещё раз.".into())
                }
            };
        }
    }

    let (order_id, price) = crate::services::orders::create_order(
        state,
        user,
        &crate::models::CreateOrderRequest {
            product_id,
            quantity: Some(quantity),
        },
        promo.as_deref(),
    )
    .await?;

    match crate::services::payments::create_order_invoice(state, order_id, user).await {
        Ok(pay_url) => Ok((order_id, price, pay_url)),
        Err(e) => {
            error!("счёт на оплату не создался: {e}");
            // Счёт не выставили — заказ остался бы ждать оплаты, а товар
            // навсегда числился бы в резерве. Отменяем заказ, товар
            // возвращается в наличие.
            if let Err(cancel_err) =
                crate::services::orders::cancel_order(state, order_id, user).await
            {
                error!("заказ #{order_id} не отменился после сбоя счёта: {cancel_err}");
            }
            Err("Не смог создать счёт на оплату. Попробуй ещё раз.".into())
        }
    }
}

/// Показать экран оплаты для уже созданного заказа.
///
/// Аргументов много, потому что экран вызывается из четырёх мест (покупка,
/// повторная оплата, смена номера) и каждый приносит свой контекст.
#[allow(clippy::too_many_arguments)]
pub async fn show_payment(
    bot: Bot,
    state: &AppState,
    buyer_id: i32,
    chat_id: ChatId,
    message_id: teloxide::types::MessageId,
    order_id: i32,
    price: i64,
    pay_url: Option<&str>,
) -> Result<(), teloxide::RequestError> {
    // Кнопка «С баланса» только тогда, когда денег хватает: иначе человек
    // жмёт её и получает «недостаточно средств» вместо оплаты.
    let can_balance = balance::get_balance(state, buyer_id)
        .await
        .map(|row| row.balance_buyer >= price)
        .unwrap_or(false);

    bot.edit_message_text(chat_id, message_id)
        .text(format!(
            "{} <b>Заказ #{order_id} создан</b>\n\n<tg-emoji emoji-id=\"5258450231405595367\">💳</tg-emoji> К оплате: {} USDT\n\nКак оплачиваем?",
            ce(&PAID),
            crate::money::format_cents(price)
        ))
        .parse_mode(ParseMode::Html)
        .reply_markup(payment_screen(order_id, pay_url, can_balance))
        .await?;
    Ok(())
}

/// Ключ FSM: покупатель вводит количество вручную.
pub const AWAIT_BUY_QUANTITY: &str = "await_buy_quantity";

/// Ключ FSM: покупатель вводит строку поиска по каталогу.
pub const SEARCH_INPUT: &str = "catalog_search_input";

/// Кнопка «Поиск» в корне каталога.
pub async fn cb_catalog_search(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    // Режимы ввода взаимоисключающие: поиск, промокод и количество ловят
    // следующий текст. Оставленный висеть чужой режим съедает ввод не туда.
    for other in [PROMO_INPUT, AWAIT_BUY_QUANTITY] {
        crate::services::admin::fsm_del(&state, tg_id, other)
            .await
            .ok();
    }
    crate::services::admin::fsm_set(&state, tg_id, SEARCH_INPUT, "await")
        .await
        .ok();

    bot.send_message(
        cb_chat(&cb.message, cb.from.id),
        format!("{} Напиши, что ищешь — например «премиум».", ce(&SEARCH)),
    )
    .parse_mode(ParseMode::Html)
    .reply_markup(kb(vec![vec![btn(&BACK, "Отмена", "catalog:root")]]))
    .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

/// Текст поиска: показываем найденные товары кнопками в карточку.
pub async fn msg_search(bot: Bot, msg: Message, state: AppState) -> ResponseResult<bool> {
    let Some(tg_id) = msg.from.as_ref().map(|u| u.id.0 as i64) else {
        return Ok(false);
    };
    if crate::services::admin::fsm_get(&state, tg_id, SEARCH_INPUT)
        .await
        .ok()
        .flatten()
        .is_none()
    {
        return Ok(false);
    }
    crate::services::admin::fsm_del(&state, tg_id, SEARCH_INPUT)
        .await
        .ok();

    let query = msg.text().unwrap_or_default().trim().to_string();
    let found = state.search_products(&query).await.unwrap_or_default();

    let mut rows: Vec<Vec<teloxide::types::InlineKeyboardButton>> = Vec::new();
    // Строку поиска показываем целиком нельзя: Telegram принимает сообщения до
    // 4096 символов, а человек мог прислать и четыре тысячи — экран тогда не
    // открылся бы вообще. Ищем по полному запросу, в заголовок берём начало.
    let shown: String = query.chars().take(120).collect();
    let mut lines = vec![format!(
        "{} Поиск: «{}»{}",
        ce(&SEARCH),
        esc(&shown),
        if shown.chars().count() < query.chars().count() {
            "…"
        } else {
            ""
        }
    )];

    if found.is_empty() {
        lines.push(String::new());
        lines.push("Ничего не нашлось. Попробуй другое слово.".to_string());
    } else {
        lines.push(String::new());
        for product in found.iter().take(10) {
            let label = match product.price {
                Some(cents) => format!(
                    "{} · {} USDT",
                    short(&product.title),
                    crate::money::format_cents(cents)
                ),
                None => short(&product.title),
            };
            lines.push(format!("• {}", esc(&label)));
            rows.push(vec![btn(
                &PRODUCT,
                &label,
                &format!("catalog:prod:{}", product.id),
            )]);
        }
        // Молча обрезать список нельзя: человек решит, что совпадений больше нет.
        if found.len() > 10 {
            lines.push(format!("… и ещё {}", found.len() - 10));
        }
    }
    rows.push(vec![btn(&BACK, "В каталог", "catalog:root")]);

    bot.send_message(msg.chat.id, fit(&lines.join("\n")))
        .parse_mode(ParseMode::Html)
        .reply_markup(kb(rows))
        .await?;
    Ok(true)
}

/// Пользователь сам вводит количество: запоминаем товар и ждём число.
pub async fn cb_buy_custom(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let product_id: i32 = cb
        .data
        .as_deref()
        .and_then(|d| d.strip_prefix("buy:custom:"))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);

    let tg_id = cb.from.id.0 as i64;
    for other in [SEARCH_INPUT, PROMO_INPUT] {
        crate::services::admin::fsm_del(&state, tg_id, other)
            .await
            .ok();
    }
    crate::services::admin::fsm_set(&state, tg_id, AWAIT_BUY_QUANTITY, &product_id.to_string())
        .await
        .ok();

    bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
        .text("Сколько нужно? Напиши число.")
        .reply_markup(back_cb(&format!("catalog:prod:{product_id}")))
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

pub async fn cb_pay_balance(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let data = cb.data.unwrap_or_default();
    let order_id: i32 = data
        .strip_prefix("pay:balance:")
        .unwrap_or("")
        .parse()
        .unwrap_or(0);

    let tg_id = cb.from.id.0 as i64;
    let user = crate::services::profile::upsert_user(
        &state,
        tg_id,
        cb.from.username.clone(),
        Some(cb.from.first_name.clone()),
        cb.from.last_name.clone(),
    )
    .await
    .unwrap_or(0);

    let order = crate::services::orders::get_order(&state, order_id, user)
        .await
        .unwrap_or_default();
    if order.is_none() {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }
    let order = order.unwrap();

    // Оплатить можно только заказ, который ещё ждёт оплаты. Без этой проверки
    // двойной тап по кнопке списывал бы баланс дважды, а оплата по счёту после
    // отмены — закрывала бы уже несуществующий заказ.
    if order.status != "awaiting_payment" {
        bot.answer_callback_query(cb.id)
            .text("Этот заказ уже не ждёт оплаты.")
            .show_alert(true)
            .await?;
        return Ok(());
    }

    let balance = crate::services::balance::get_balance(&state, user)
        .await
        .unwrap_or_default();
    if balance.balance_buyer < order.price {
        bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
            .text(format!(
                "{} На балансе не хватает.\n\nНужно: {} USDT\nУ тебя: {} USDT",
                ce(&ALERT),
                crate::money::format_cents(order.price),
                crate::money::format_cents(balance.balance_buyer)
            ))
            .parse_mode(ParseMode::Html)
            .reply_markup(deposit_presets())
            .await?;
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    // Настройки читаем до транзакции: запрос к пулу поверх открытой write-
    // транзакции в SQLite блокирует всю базу.
    let warranty_days = crate::services::settings::warranty_days(&state).await;

    let mut tx = match state.db.inner().begin().await {
        Ok(tx) => tx,
        Err(e) => {
            warn!("не удалось открыть транзакцию: {e}");
            bot.answer_callback_query(cb.id).await.ok();
            return Ok(());
        }
    };

    // Списание и закрытие заказа — в одной транзакции. Guard `balance_buyer >= суммы`
    // живёт внутри debit_user_in_tx: параллельный заказ не сможет увести баланс в
    // минус, а журнал пишется там же, поэтому списание происходит ровно один раз.
    let new_balance = match crate::services::balance::debit_user_in_tx(
        &mut tx,
        user,
        order.price,
        "balance_payment",
        Some(order_id),
        false,
    )
    .await
    {
        Ok(rest) => rest,
        Err(e) => {
            tx.rollback().await.ok();
            if e == "не хватило средств" {
                bot.edit_message_text(
                    cb_chat(&cb.message, cb.from.id),
                    cb_msg(&cb.message),
                )
                .text(format!(
                    "{} Не хватило средств — баланс изменился, пока ты ждал. Пополни и оплати этот же заказ.",
                    ce(&ALERT)
                ))
                .parse_mode(ParseMode::Html)
                .reply_markup(deposit_presets())
                .await?;
            } else {
                error!("списание с баланса не удалось: {e}");
                bot.answer_callback_query(cb.id)
                    .text("Не получилось оплатить, попробуй ещё раз.")
                    .show_alert(true)
                    .await?;
            }
            return Ok(());
        }
    };

    // Закрытие заказа — в той же транзакции, что и списание. Если заказ уже не
    // ждёт оплаты, закрывать нечего, и списание откатывается вместе с ним.
    let paid_status =
        match crate::services::orders::complete_paid_order_tx(&mut tx, order_id, warranty_days)
            .await
        {
            Ok(Some(status)) => status,
            Ok(None) => {
                tx.rollback().await.ok();
                bot.answer_callback_query(cb.id)
                    .text("Этот заказ уже не ждёт оплаты.")
                    .show_alert(true)
                    .await?;
                return Ok(());
            }
            Err(e) => {
                tx.rollback().await.ok();
                error!("не удалось завершить заказ #{order_id}: {e}");
                bot.answer_callback_query(cb.id).await.ok();
                return Ok(());
            }
        };

    if let Err(e) = tx.commit().await {
        warn!("не закоммичено списание с баланса: {e}");
        return Ok(());
    }

    // Счёт на CryptoBot живёт до своего TTL, хотя заказ уже закрыт деньгами с
    // баланса. Гасим его у себя: открытая ссылка с экрана оформления иначе
    // приглашает заплатить второй раз (заплатил — см. refund_duplicate_payment).
    crate::services::payments::expire_order_invoices(&state, order_id).await;

    // Файлы отдаём уже после коммита: показывать покупателю товар, который может
    // не закоммититься, нельзя. Полуавтоматика вместо выдачи публикует заявку.
    if paid_status == "published" {
        crate::services::semi::publish(&state, order_id).await.ok();
        crate::services::semi::notify_published(&state, order_id).await;
    } else {
        // Выдача в фоне: она растягивается на паузу между сообщениями, и держать
        // на этом обработчик кнопки нельзя — Telegram отвалит его по таймауту.
        let state = state.clone();
        tokio::spawn(async move {
            crate::services::delivery::deliver_and_notify(&state, order_id).await;
        });
    }

    bot.edit_message_text(
        cb_chat(&cb.message, cb.from.id),
        cb_msg(&cb.message),
    )
    .text(format!(
        "{} Заказ #{order_id} оплачен с баланса!\n\n<tg-emoji emoji-id=\"5258450231405595367\">💳</tg-emoji> Списано: {} USDT\n<tg-emoji emoji-id=\"5431374840332302296\">💰</tg-emoji> Остаток на балансе: {} USDT",
        ce(&PAID),
        crate::money::format_cents(order.price),
        crate::money::format_cents(new_balance)
    ))
    .parse_mode(ParseMode::Html)
    .reply_markup(order_card_buyer(
        order_id,
        // Статус берём ТОТ, в который заказ перешёл сейчас. Прошлый
        // (`awaiting_payment`) рисовал бы покупателю «Оплатить с баланса» и
        // «Отменить» под текстом «заказ оплачен» — а отмена по оплаченному
        // заказу уже ничего не вернёт.
        &paid_status,
        &order.kind,
        order.is_account_product(),
        false,
        None,
        None,
    ))
    .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

pub async fn cb_pay_cancel(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let data = cb.data.unwrap_or_default();
    let order_id: i32 = data
        .strip_prefix("pay:cancel:")
        .unwrap_or("")
        .parse()
        .unwrap_or(0);

    let tg_id = cb.from.id.0 as i64;
    let user = crate::services::profile::upsert_user(
        &state,
        tg_id,
        cb.from.username.clone(),
        Some(cb.from.first_name.clone()),
        cb.from.last_name.clone(),
    )
    .await
    .unwrap_or(0);

    // Отмена говорит правку: она удаётся только пока заказ ждёт оплаты. Молча
    // рапортовать «отменён» по уже оплаченному заказу — значит отправить
    // человека за покупкой заново.
    let notice = match crate::services::orders::cancel_order(&state, order_id, user).await {
        Ok(()) => format!("{} Заказ #{order_id} отменён.", ce(&PAID)),
        Err(e) => {
            info!("заказ #{order_id} не отменён: {e}");
            format!("{} Заказ #{order_id} отменить уже нельзя: {e}", ce(&ALERT))
        }
    };

    bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
        .text(notice)
        .parse_mode(ParseMode::Html)
        .reply_markup(back_cb("orders:list:0"))
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

fn format_price(price: Option<i64>) -> String {
    match price {
        Some(p) => format!("{} USDT", crate::money::format_cents(p)),
        None => "уточняется".to_string(),
    }
}

/// FSM: ждём промокод (значение — id товара).
pub const PROMO_INPUT: &str = "promo_input";
/// FSM: применённый промокод (значение — "id товара:код").
pub const PROMO_APPLIED: &str = "promo_applied";

/// Ввод промокода: запоминаем товар и просим код.
pub async fn cb_promo_start(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let product_id: i32 = cb
        .data
        .as_deref()
        .and_then(|d| d.strip_prefix("promo:start:"))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);

    let tg_id = cb.from.id.0 as i64;
    for other in [SEARCH_INPUT, AWAIT_BUY_QUANTITY] {
        crate::services::admin::fsm_del(&state, tg_id, other)
            .await
            .ok();
    }
    crate::services::admin::fsm_set(&state, tg_id, PROMO_INPUT, &product_id.to_string())
        .await
        .ok();

    bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
        .text(format!(
            "{} Напиши промокод. Если код не подходит — просто купи товар без скидки.",
            crate::emojis::ce(&crate::emojis::ADMIN_PROMOS)
        ))
        .parse_mode(ParseMode::Html)
        .reply_markup(back_cb(&format!("catalog:prod:{product_id}")))
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

/// Промокод, применённый к этому товару (если был).
pub async fn applied_promo(state: &AppState, tg_id: i64, product_id: i32) -> Option<String> {
    let raw = crate::services::admin::fsm_get(state, tg_id, PROMO_APPLIED)
        .await
        .ok()
        .flatten()?;
    let (pid, code) = raw.split_once(':')?;
    if pid.parse::<i32>().ok()? != product_id {
        return None;
    }
    Some(code.to_string())
}
