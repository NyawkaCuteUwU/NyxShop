use crate::emojis::*;
use teloxide::types::{ButtonStyle, CustomEmojiId, InlineKeyboardButton, InlineKeyboardMarkup};

/// Telegram отклоняет всю клавиатуру, если подпись кнопки длиннее 64 символов,
/// callback_data длиннее 64 байт или кнопок больше ста. Один длинный заголовок
/// товара не должен ронять экран, поэтому лимиты режем здесь, а не в вызове.
const LABEL_LIMIT: usize = 64;
const DATA_LIMIT: usize = 64;
const BUTTONS_LIMIT: usize = 100;

fn fit_label(text: &str) -> String {
    if text.chars().count() <= LABEL_LIMIT {
        return text.to_string();
    }
    let mut out: String = text.chars().take(LABEL_LIMIT - 1).collect();
    out.push('…');
    out
}

fn fit_data(callback_data: &str) -> String {
    if callback_data.len() <= DATA_LIMIT {
        return callback_data.to_string();
    }
    // Маршрут короче не сделать: молча обрезать плохо, но класть кнопку с
    // заведомо битым callback_data ещё хуже. Обрезаем по границе символа и
    // пишем в лог — такие места находим на тестах, а не в проде.
    let mut end = DATA_LIMIT;
    while !callback_data.is_char_boundary(end) {
        end -= 1;
    }
    tracing::error!("callback_data длиннее {DATA_LIMIT} байт, обрезан: {callback_data}");
    callback_data[..end].to_string()
}

/// Собрать клавиатуру из строк. Лишние кнопки за лимитом Telegram отбрасываются.
pub fn kb(rows: Vec<Vec<InlineKeyboardButton>>) -> InlineKeyboardMarkup {
    let mut kept: Vec<Vec<InlineKeyboardButton>> = Vec::new();
    let mut total = 0usize;
    'outer: for row in rows {
        let mut line = Vec::new();
        for button in row {
            if total >= BUTTONS_LIMIT {
                tracing::warn!("клавиатура длиннее {BUTTONS_LIMIT} кнопок — хвост отброшен");
                break 'outer;
            }
            line.push(button);
            total += 1;
        }
        if !line.is_empty() {
            kept.push(line);
        }
    }
    InlineKeyboardMarkup::new(kept)
}

/// Кнопка с кастомным эмодзи (через icon_custom_emoji_id) + текст + callback_data.
/// Без unicode-emoji префиксов — только кастомная иконка и текст.
pub fn btn(emoji: &Emoji, text: &str, callback_data: &str) -> InlineKeyboardButton {
    let mut btn = InlineKeyboardButton::callback(fit_label(text), fit_data(callback_data));
    btn.icon_custom_emoji_id = Some(CustomEmojiId(emoji.id.to_string()));
    btn
}

/// Кнопка с кастомным эмодзи + цветом фона (через style) + текст + callback_data.
///
/// Цвет — это соглашение, а не украшение, и держаться оно должно везде:
/// Success = деньги и подтверждение (оплатить, купить, подтвердить, начислить,
/// взять заказ); Danger = отмена, отказ, удаление, блокировка — то, что уже
/// не открутить; Primary = одно главное действие экрана, которое
/// ведёт дальше (каталог, добавить, открыть разбор); без стиля — «назад» и
/// второстепенное. Кнопка «Назад» красной не бывает, и зелёных кнопок на экран
/// больше двух не берём: глаз должен отличать главную кнопку, а не выбирать.
pub fn btn_color(
    emoji: &Emoji,
    style: ButtonStyle,
    text: &str,
    callback_data: &str,
) -> InlineKeyboardButton {
    let mut btn = InlineKeyboardButton::callback(fit_label(text), fit_data(callback_data));
    btn.icon_custom_emoji_id = Some(CustomEmojiId(emoji.id.to_string()));
    btn.style = Some(style);
    btn
}

/// Кнопка-ссылка с кастомным эмодзи.
pub fn btn_url(emoji: &Emoji, text: &str, url: &str) -> InlineKeyboardButton {
    use reqwest::Url;
    let parsed_url = Url::parse(url).unwrap_or_else(|_| Url::parse("https://t.me").unwrap());
    let mut btn = InlineKeyboardButton::url(fit_label(text), parsed_url);
    btn.icon_custom_emoji_id = Some(CustomEmojiId(emoji.id.to_string()));
    btn
}

/// Кнопка «В главное меню».
pub fn back_to_menu() -> InlineKeyboardMarkup {
    kb(vec![vec![btn(&BACK, "В главное меню", "menu")]])
}

/// Кнопка «Назад» с произвольным callback.
pub fn back_cb(cb: &str) -> InlineKeyboardMarkup {
    kb(vec![vec![btn(&BACK, "Назад", cb)]])
}

// ============================================================
// ГЛАВНОЕ МЕНЮ ПОКУПАТЕЛЯ
// ============================================================

/// Главное меню. Три флага — три разные вещи: админство (по ADMIN_IDS),
/// исполнительство (по флагу в профиле) и включённая поддержка (настройка
/// `support_enabled`). Раньше первый подставлялся вместо второго.
pub fn main_menu(is_admin: bool, is_executor: bool, support_on: bool) -> InlineKeyboardMarkup {
    let mut rows = vec![
        vec![
            btn_color(&CATALOG, ButtonStyle::Primary, "Каталог", "catalog:root"),
            btn(&HITS, "Хиты", "hits"),
        ],
        vec![
            btn(&ORDERS, "Мои заказы", "orders:list:0"),
            btn(&BALANCE, "Баланс", "balance"),
        ],
        vec![
            btn(&PROFILE, "Профиль", "profile"),
            btn(&STATS, "Статистика", "stats"),
        ],
        vec![btn(&RULES, "Правила", "rules")],
    ];

    rows.push(if support_on {
        vec![
            btn(&SUPPORT, "Поддержка", "support:start"),
            btn(&PRIVACY, "Конфиденциальность", "privacy"),
        ]
    } else {
        vec![btn(&PRIVACY, "Конфиденциальность", "privacy")]
    });

    if is_executor {
        rows.push(vec![
            btn(&EXECUTORS, "Заявки исполнителя", "exec:orders"),
            btn(&BALANCE, "Вывод", "exec:withdraw"),
        ]);
    } else {
        // Зелёная: это путь к заработку, главное действие для того, кто ещё не
        // в исполнителях.
        rows.push(vec![btn_color(
            &EXECUTORS,
            ButtonStyle::Success,
            "Стать исполнителем",
            "executor:apply",
        )]);
    }

    if is_admin {
        rows.push(vec![btn(&ADMIN_PRODUCTS, "Админ-панель", "adm:menu")]);
    }

    kb(rows)
}

// ============================================================
// КАТАЛОГ
// ============================================================

/// Обрезать длинный заголовок товара: в кнопке Telegram много текста не помещается,
/// и он ломает ширину кнопки на телефоне.
pub fn short(title: &str) -> String {
    const LIMIT: usize = 22;
    if title.chars().count() <= LIMIT {
        return title.to_string();
    }
    let mut out: String = title.chars().take(LIMIT - 1).collect();
    out.push('…');
    out
}

/// Карточка товара с цветовым обозначением наличия.
/// В наличии — зелёная кнопка «Купить», нет — спокойная «Сообщить о поступлении».
/// У полуавтоматики склада нет: там «Заказать» всегда ведёт к исполнителю.
/// Товар без цены («уточняется») покупать нельзя — вместо покупки ведём в
/// поддержку, иначе зелёная кнопка обещает действие и выдаёт ошибку.
pub fn product_card(
    product_id: i32,
    available: Option<i64>,
    price_text: &str,
    kind: &str,
    category_id: i32,
) -> InlineKeyboardMarkup {
    let mut rows: Vec<Vec<InlineKeyboardButton>> = Vec::new();

    let delivery = crate::models::Delivery::parse(kind);

    match delivery {
        Some(crate::models::Delivery::Acc) | Some(crate::models::Delivery::Other) => {
            match available {
                Some(a) if a > 0 => {
                    if price_text == "уточняется" {
                        rows.push(vec![btn(&SUPPORT, "Уточнить цену", "support:start")]);
                    } else {
                        let label = format!("Купить · {price_text}");
                        rows.push(vec![btn_color(
                            &IN_STOCK,
                            ButtonStyle::Success,
                            &label,
                            &format!("buy:qty:{product_id}"),
                        )]);
                    }
                }
                _ => {
                    rows.push(vec![btn(
                        &OUT_OF_STOCK,
                        "Сообщить о поступлении",
                        &format!("notify:subscribe:{product_id}"),
                    )]);
                }
            }
        }
        Some(crate::models::Delivery::Semi) => rows.push(vec![btn_color(
            &EXECUTORS,
            ButtonStyle::Success,
            &format!("Заказать · {price_text}"),
            &format!("buy:semi:{product_id}"),
        )]),
        Some(crate::models::Delivery::Phone) => rows.push(vec![btn_color(
            &PHONE,
            ButtonStyle::Success,
            "Сменить номер",
            &format!("phc:start:{product_id}"),
        )]),
        // Тип товара админ вписал руками, и бот его не понимает. Кнопку «Купить»
        // тут дать нельзя: заказ всё равно не оформится, а человек упрётся в
        // ошибку. Ведём в поддержку — там разберутся и поправят тип.
        None => rows.push(vec![btn(&SUPPORT, "Написать в поддержку", "support:start")]),
    }

    // Промокод работает только там, где цена известна заранее. На смене номера
    // она считается от оператора, а у товара без понятного типа покупки нет вовсе —
    // и кнопка вела бы в заказ, который не оформится.
    if matches!(
        delivery,
        Some(crate::models::Delivery::Acc)
            | Some(crate::models::Delivery::Other)
            | Some(crate::models::Delivery::Semi)
    ) {
        rows.push(vec![btn(
            &ADMIN_PROMOS,
            "Промокод",
            &format!("promo:start:{product_id}"),
        )]);
    }
    rows.push(vec![btn(
        &BACK,
        "Назад",
        &format!("catalog:cat:{category_id}"),
    )]);
    kb(rows)
}

/// Выбор количества товара.
pub fn quantity_pick(product_id: i32, available: i64) -> InlineKeyboardMarkup {
    let presets: Vec<i32> = vec![1, 2, 5, 10]
        .into_iter()
        .filter(|&q| q as i64 <= available)
        .collect();

    let mut rows: Vec<Vec<InlineKeyboardButton>> = presets
        .chunks(2)
        .map(|chunk| {
            chunk
                .iter()
                .map(|&q| {
                    btn(
                        &ORDERS,
                        &format!("{q} шт."),
                        &format!("buy:confirm:{product_id}:{q}"),
                    )
                })
                .collect()
        })
        .collect();

    // Ручной ввод доступен, если можно взять больше одной штуки: между
    // пресетами 1/2/5/10 тоже есть числа, и при стоке ровно 10 покупатель
    // семи штук без этой кнопки просто не дойдёт до ответа.
    if available > 1 {
        rows.push(vec![btn(
            &EDIT,
            "Другое количество",
            &format!("buy:custom:{product_id}"),
        )]);
    }

    rows.push(vec![btn(
        &BACK,
        "Назад",
        &format!("catalog:prod:{product_id}"),
    )]);
    kb(rows)
}

/// Экран оплаты заказа.
pub fn payment_screen(
    order_id: i32,
    pay_url: Option<&str>,
    can_balance: bool,
) -> InlineKeyboardMarkup {
    let mut rows: Vec<Vec<InlineKeyboardButton>> = Vec::new();

    // Способы оплаты — в одной строке, отмена — отдельной: так выбор виден сразу.
    let mut pay_row: Vec<InlineKeyboardButton> = Vec::new();
    if let Some(url) = pay_url {
        pay_row.push(btn_url(&PAY, "Оплатить", url));
    }
    if can_balance {
        pay_row.push(btn_color(
            &PAID,
            ButtonStyle::Success,
            "С баланса",
            &format!("pay:balance:{order_id}"),
        ));
    }
    if !pay_row.is_empty() {
        rows.push(pay_row);
    }

    rows.push(vec![btn_color(
        &OUT_OF_STOCK,
        ButtonStyle::Danger,
        "Отменить заказ",
        &format!("pay:cancel:{order_id}"),
    )]);
    kb(rows)
}

/// Карточка заказа для покупателя.
///
/// Кнопка появляется только там, где по ней есть рабочий обработчик: маршруты
/// `chat:*`, `cancel:*`, `arb:*`, `confirm:*`, `phc:*` и `sess:*` подключены в
/// `bot.rs`.
///
/// «С баланса» здесь всегда, даже когда денег не хватает: на экране оформления
/// такая кнопка только сбивала бы, а с карточки тап ведёт на экран пополнения с
/// готовыми суммами — то есть на следующий шаг, а не в ошибку.
///
/// `is_account` — тип выдачи товара, а не заказа: складской заказ может быть и
/// аккаунтом, и обычным файлом. Меню «Аккаунт» (гарантия, сброс сессии) у файла
/// без аккаунта смысла не имеет и обещает то, чего нет.
pub fn order_card_buyer(
    order_id: i32,
    status: &str,
    kind: &str,
    is_account: bool,
    code_delivered: bool,
    cancel_initiator: Option<&str>,
    pay_url: Option<&str>,
) -> InlineKeyboardMarkup {
    let mut rows: Vec<Vec<InlineKeyboardButton>> = Vec::new();

    match status {
        "awaiting_payment" => {
            // Карточка заказа — вторая точка входа в оплату после экрана
            // оформления: без кнопок оплаты покупатель, ушедший с того экрана,
            // возвращался бы в никуда.
            let mut pay_row: Vec<InlineKeyboardButton> = Vec::new();
            if let Some(url) = pay_url {
                pay_row.push(btn_url(&PAY, "Оплатить", url));
            }
            pay_row.push(btn_color(
                &PAID,
                ButtonStyle::Success,
                "С баланса",
                &format!("pay:balance:{order_id}"),
            ));
            rows.push(pay_row);
            rows.push(vec![btn_color(
                &OUT_OF_STOCK,
                ButtonStyle::Danger,
                "Отменить заказ",
                &format!("pay:cancel:{order_id}"),
            )]);
        }
        "published" => {
            rows.push(vec![
                btn(&SUPPORT, "Переписка", &format!("chat:open:{order_id}")),
                btn_color(
                    &CROSS,
                    ButtonStyle::Danger,
                    "Отменить",
                    &format!("cancel:request:{order_id}"),
                ),
            ]);
        }
        "taken" | "done" => {
            rows.push(vec![btn(
                &SUPPORT,
                "Переписка",
                &format!("chat:open:{order_id}"),
            )]);
            if status == "done" {
                rows.push(vec![
                    btn_color(
                        &PAID,
                        ButtonStyle::Success,
                        "Подтвердить",
                        &format!("confirm:done:{order_id}"),
                    ),
                    btn_color(
                        &ADMIN_ARBITRATION,
                        ButtonStyle::Primary,
                        "Арбитраж",
                        &format!("arb:open:{order_id}"),
                    ),
                ]);
            } else {
                rows.push(vec![
                    btn_color(
                        &CROSS,
                        ButtonStyle::Danger,
                        "Отменить",
                        &format!("cancel:request:{order_id}"),
                    ),
                    btn_color(
                        &ADMIN_ARBITRATION,
                        ButtonStyle::Primary,
                        "Арбитраж",
                        &format!("arb:open:{order_id}"),
                    ),
                ]);
            }
        }
        "cancel_requested" => {
            // Покупатель сам предложил отменить — «Согласиться» ему показывать нечего:
            // подтверждать должно вторую сторону.
            if cancel_initiator == Some("buyer") {
                rows.push(vec![btn(
                    &HOURGLASS,
                    "Ждём ответа исполнителя",
                    &format!("order:view:{order_id}"),
                )]);
            } else {
                rows.push(vec![
                    btn_color(
                        &CHECK,
                        ButtonStyle::Success,
                        "Согласиться",
                        &format!("cancel:accept:{order_id}"),
                    ),
                    btn_color(
                        &CROSS,
                        ButtonStyle::Danger,
                        "Отклонить",
                        &format!("cancel:decline:{order_id}"),
                    ),
                ]);
            }
            rows.push(vec![btn_color(
                &ADMIN_ARBITRATION,
                ButtonStyle::Primary,
                "Арбитраж",
                &format!("arb:open:{order_id}"),
            )]);
        }
        "active" if kind == "phone_change" => {
            rows.push(vec![
                btn(
                    &PHONE,
                    "Скопировать номер",
                    &format!("phc:copy:{order_id}:phone"),
                ),
                btn(&CODE, "Проверить код", &format!("phc:check:{order_id}")),
            ]);
            if code_delivered {
                rows.push(vec![btn(
                    &CODE,
                    "Скопировать код",
                    &format!("phc:copy:{order_id}:code"),
                )]);
            } else {
                rows.push(vec![
                    btn_color(
                        &ARROW,
                        ButtonStyle::Primary,
                        "Другой номер",
                        &format!("phc:swap:{order_id}"),
                    ),
                    btn_color(
                        &CROSS,
                        ButtonStyle::Danger,
                        "Отменить",
                        &format!("phc:cancel:{order_id}"),
                    ),
                ]);
            }
        }
        "completed" => {
            if kind == "auto" {
                rows.push(vec![btn(
                    &NOTIFY,
                    "Файлы ещё раз",
                    &format!("order:resend:{order_id}"),
                )]);
                if is_account {
                    rows.push(vec![btn(&KEY, "Аккаунт", &format!("sess:menu:{order_id}"))]);
                }
            }
            if kind == "phone_change" && code_delivered {
                rows.push(vec![btn(
                    &CODE,
                    "Скопировать код",
                    &format!("phc:copy:{order_id}:code"),
                )]);
            }
            rows.push(vec![btn_color(
                &ORDERS,
                ButtonStyle::Success,
                "Повторить заказ",
                &format!("repeat:{order_id}"),
            )]);
        }
        // Спор идёт: доказательства кладут в чат заказа, и без кнопки
        // «Переписка» покупатель до него не добирается.
        "arbitrage" => {
            rows.push(vec![btn(
                &SUPPORT,
                "Переписка",
                &format!("chat:open:{order_id}"),
            )]);
        }
        _ => {}
    }

    rows.push(vec![btn(&BACK, "Мои заказы", "orders:list:0")]);
    kb(rows)
}

/// Подписка на поступление товара.
pub fn notify_subscribed(product_id: i32) -> InlineKeyboardMarkup {
    kb(vec![
        vec![btn(
            &OUT_OF_STOCK,
            "Отписаться",
            &format!("notify:unsubscribe:{product_id}"),
        )],
        vec![btn(&BACK, "Назад", &format!("catalog:prod:{product_id}"))],
    ])
}

// ============================================================
// БАЛАНС / ДЕПОЗИТ
// ============================================================

/// Preset суммы пополнения.
pub fn deposit_presets() -> InlineKeyboardMarkup {
    kb(vec![
        vec![
            btn(&PAID, "5 USDT", "deposit:5"),
            btn(&PAID, "10 USDT", "deposit:10"),
            btn(&PAID, "25 USDT", "deposit:25"),
        ],
        vec![
            btn(&PAID, "50 USDT", "deposit:50"),
            btn(&PAID, "100 USDT", "deposit:100"),
        ],
        vec![btn(&ALERT, "Своя сумма", "deposit:custom")],
        vec![btn(&BACK, "Назад", "balance")],
    ])
}

// ============================================================
// АДМИН-ПАНЕЛЬ
// ============================================================

pub fn admin_menu() -> InlineKeyboardMarkup {
    let rows = vec![
        vec![
            btn(&ADMIN_CATEGORIES, "Категории", "adm:cats"),
            btn(&ADMIN_PRODUCTS, "Товары", "adm:prods"),
        ],
        vec![
            btn(&ADMIN_UPLOAD, "Загрузить аккаунты", "adm:upload"),
            btn(&ADMIN_ORDERS, "Заказы", "adm:orders:0:all"),
        ],
        vec![
            btn_color(
                &ADMIN_ARBITRATION,
                ButtonStyle::Primary,
                "Арбитраж",
                "adm:arbs",
            ),
            btn(&ADMIN_WITHDRAWALS, "Выводы", "adm:withdrawals"),
        ],
        vec![
            btn(&EXECUTORS, "Исполнители", "adm:executors"),
            btn(&ADMIN_PROMOS, "Промокоды", "adm:promos"),
        ],
        vec![
            btn(&ADMIN_SETTINGS, "Настройки", "adm:settings:0"),
            btn_color(
                &ADMIN_STATS,
                ButtonStyle::Primary,
                "Статистика",
                "adm:stats",
            ),
        ],
        vec![btn(&BALANCE, "Баланс пользователю", "adm:balance")],
        vec![
            btn(&AUDIT, "Аудит", "adm:audit:0"),
            btn(&ADMIN_RECONCILE, "Сверка балансов", "adm:reconcile"),
        ],
    ];
    kb(rows)
}

/// Список категорий для админа.
pub fn admin_categories_list(cats: Vec<(i32, String, Option<i32>)>) -> InlineKeyboardMarkup {
    let mut rows: Vec<Vec<InlineKeyboardButton>> = cats
        .into_iter()
        .map(|(id, title, _parent_id)| {
            vec![btn(
                &ADMIN_CATEGORIES,
                &title.to_string(),
                &format!("adm:cat:edit:{id}"),
            )]
        })
        .collect();
    rows.push(vec![btn_color(
        &PLUS,
        ButtonStyle::Primary,
        "Добавить категорию",
        "adm:cat:add",
    )]);
    rows.push(vec![btn(&BACK, "Назад", "adm:menu")]);
    kb(rows)
}

/// Список товаров для админа.
///
/// В подписи — тип выдачи и остаток на складе: без них список из двадцати
/// одинаковых названий не отличить от товара, который нечем наполнить.
pub fn admin_products_list(products: Vec<(i32, String, i32, String, i64)>) -> InlineKeyboardMarkup {
    let mut rows: Vec<Vec<InlineKeyboardButton>> = products
        .into_iter()
        .map(|(id, title, _cat_id, kind_label, stock)| {
            let label = format!("{title} · {kind_label} ({stock} шт.)");
            vec![btn(&ADMIN_PRODUCTS, &label, &format!("adm:prod:edit:{id}"))]
        })
        .collect();
    rows.push(vec![btn_color(
        &PLUS,
        ButtonStyle::Primary,
        "Добавить товар",
        "adm:prod:add",
    )]);
    rows.push(vec![btn(&BACK, "Назад", "adm:menu")]);
    kb(rows)
}

/// Preset сумм для админского пополнения.
pub fn deposit_presets_admin() -> InlineKeyboardMarkup {
    kb(vec![
        vec![
            btn(&PAID, "5 USDT", "adm:deposit:5"),
            btn(&PAID, "10 USDT", "adm:deposit:10"),
            btn(&PAID, "25 USDT", "adm:deposit:25"),
        ],
        vec![
            btn(&PAID, "50 USDT", "adm:deposit:50"),
            btn(&PAID, "100 USDT", "adm:deposit:100"),
        ],
        vec![btn(&ALERT, "Своя сумма", "adm:deposit:custom")],
        vec![btn(&BACK, "Назад", "adm:balance")],
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use teloxide::types::{ButtonStyle, InlineKeyboardButtonKind};

    fn glyph(count: usize) -> String {
        "а".repeat(count)
    }

    #[test]
    fn подпись_кнопки_длиннее_лимита_обрезается() {
        let button = btn(&CATALOG, &glyph(120), "catalog:root");
        assert_eq!(button.text.chars().count(), LABEL_LIMIT);
        assert!(button.text.ends_with('…'));
    }

    #[test]
    fn callback_data_длиннее_лимита_обрезается() {
        let button = btn_color(&EDIT, ButtonStyle::Primary, "Править", &glyph(80));
        let data = match button.kind {
            InlineKeyboardButtonKind::CallbackData(data) => data,
            other => panic!("ожидался callback, получено {other:?}"),
        };
        assert!(
            data.len() <= DATA_LIMIT,
            "callback_data {} байт",
            data.len()
        );
    }

    #[test]
    fn клавиатура_больше_ста_кнопок_подрезается() {
        let rows: Vec<Vec<InlineKeyboardButton>> = (0..150)
            .map(|i| vec![btn(&DOT, "Точка", &format!("x:{i}"))])
            .collect();
        let total: usize = kb(rows).inline_keyboard.iter().map(|row| row.len()).sum();
        assert_eq!(total, BUTTONS_LIMIT);
    }

    #[test]
    fn иконка_кнопки_берётся_из_реестра() {
        let button = btn(&CATALOG, "Каталог", "catalog:root");
        assert_eq!(
            button.icon_custom_emoji_id.map(|icon| icon.0),
            Some(CATALOG.id.to_string())
        );
    }
}
