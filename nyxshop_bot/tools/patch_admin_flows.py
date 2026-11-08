"""Правки админских сценариев в bot.rs.

1) У категории больше не спрашивается тип: тип выдачи — свойство товара.
2) «Баланс пользователю» больше не только показывает баланс, а позволяет
   начислить или списать его.

Скрипт работает по устойчивым меткам-комментариям в bot.rs.
"""

from __future__ import annotations

import io
import sys
from pathlib import Path

sys.stdout = io.TextIOWrapper(sys.stdout.buffer, encoding="utf-8", errors="replace")

BOT = Path(__file__).resolve().parent.parent / "src" / "bot.rs"

BALANCE_REGION = '''                    // 1) Баланс пользователя: по Telegram ID показываем баланс
                    //    и предлагаем начислить или списать.
                    let fsm_state = crate::services::admin::fsm_get(&state, tg_id, crate::services::admin::FSM_ADMIN_BALANCE_LOOKUP).await.ok().flatten();
                    if let Some(step) = fsm_state {
                        if step == "awaiting_tg_id" {
                            crate::services::admin::fsm_del(&state, tg_id, crate::services::admin::FSM_ADMIN_BALANCE_LOOKUP).await.ok();
                            let target_tg_id: i64 = text.trim().parse().unwrap_or(0);
                            if target_tg_id == 0 {
                                bot.send_message(msg.chat.id, format!("{} Неверный Telegram ID.", ce(&ALERT)))
                                    .reply_markup(kb(vec![vec![btn(&BACK, "В админку", "adm:menu")]]))
                                    .await?;
                                return Ok(());
                            }

                            match crate::services::balance::get_balance_by_tg_id(&state, target_tg_id).await {
                                Some((buyer, executor)) => {
                                    bot.send_message(msg.chat.id, format!(
                                        "{} <b>Баланс {target_tg_id}</b>\\n\\nПокупатель: {} USDT\\nИсполнитель: {} USDT",
                                        ce(&BALANCE),
                                        crate::money::format_cents(buyer),
                                        crate::money::format_cents(executor)
                                    ))
                                    .parse_mode(ParseMode::Html)
                                    .reply_markup(kb(vec![
                                        vec![btn_color(&SUCCESS, ButtonStyle::Success, "Начислить", &format!("adm:balance:credit:{target_tg_id}"))],
                                        vec![btn_color(&ALERT, ButtonStyle::Danger, "Списать", &format!("adm:balance:debit:{target_tg_id}"))],
                                        vec![btn(&BACK, "В админку", "adm:menu")],
                                    ]))
                                    .await?;
                                }
                                None => {
                                    bot.send_message(msg.chat.id, format!(
                                        "{} Пользователь с ID {target_tg_id} не найден.",
                                        ce(&ALERT)
                                    ))
                                    .reply_markup(kb(vec![vec![btn(&BACK, "В админку", "adm:menu")]]))
                                    .await?;
                                }
                            }
                            return Ok(());
                        }
                    }

                    // 1б) Сумма начисления или списания.
                    let fsm_state = crate::services::admin::fsm_get(&state, tg_id, crate::services::admin::FSM_ADMIN_BALANCE_AMOUNT).await.ok().flatten();
                    if let Some(step) = fsm_state {
                        crate::services::admin::fsm_del(&state, tg_id, crate::services::admin::FSM_ADMIN_BALANCE_AMOUNT).await.ok();
                        let mut parts = step.split(':');
                        let action = parts.next().unwrap_or("credit").to_string();
                        let target_tg_id: i64 = parts.next().unwrap_or("0").parse().unwrap_or(0);
                        let amount = crate::money::parse_cents(text.trim()).unwrap_or(0);

                        if target_tg_id == 0 || amount <= 0 {
                            bot.send_message(msg.chat.id, format!("{} Нужна положительная сумма в USDT.", ce(&ALERT)))
                                .reply_markup(kb(vec![vec![btn(&BACK, "В админку", "adm:menu")]]))
                                .await?;
                            return Ok(());
                        }

                        let result = crate::services::admin::adjust_user_balance(
                            &state,
                            target_tg_id,
                            amount,
                            &action,
                            tg_id,
                        )
                        .await;

                        match result {
                            Ok(balance) => {
                                let verb = if action == "debit" { "Списал" } else { "Начислил" };
                                bot.send_message(msg.chat.id, format!(
                                    "{} {verb} {} USDT. Баланс покупателя: {} USDT",
                                    ce(&SUCCESS),
                                    crate::money::format_cents(amount),
                                    crate::money::format_cents(balance)
                                ))
                                .parse_mode(ParseMode::Html)
                                .reply_markup(kb(vec![vec![btn(&BACK, "В админку", "adm:menu")]]))
                                .await?;
                            }
                            Err(e) => {
                                bot.send_message(msg.chat.id, format!("{} Не получилось: {e}", ce(&ALERT)))
                                    .reply_markup(kb(vec![vec![btn(&BACK, "В админку", "adm:menu")]]))
                                    .await?;
                            }
                        }
                        return Ok(());
                    }

'''

CATEGORY_REGION = '''                    // 3) Категория — описание, и сразу создаём.
                    // Тип у категории не спрашиваем: тип выдачи — свойство товара.
                    let fsm_state = crate::services::admin::fsm_get(&state, tg_id, crate::services::admin::FSM_ADMIN_CAT_ADD_DESC).await.ok().flatten();
                    if fsm_state.is_some() {
                        crate::services::admin::fsm_del(&state, tg_id, crate::services::admin::FSM_ADMIN_CAT_ADD_DESC).await.ok();
                        let title_val: String = crate::services::admin::fsm_get(&state, tg_id, "admin_cat_add_title_val").await.ok().flatten().unwrap_or_default();
                        let desc_opt = if text.trim() == "-" { None } else { Some(text.trim().to_string()) };
                        crate::services::admin::fsm_del(&state, tg_id, "admin_cat_add_title_val").await.ok();

                        match crate::services::admin::create_category(&state, &title_val, desc_opt.as_deref(), "files").await {
                            Ok(_) => {
                                bot.send_message(msg.chat.id, format!(
                                    "{} Категория «{}» создана.",
                                    ce(&SUCCESS), title_val
                                ))
                                .parse_mode(ParseMode::Html)
                                .reply_markup(kb(vec![vec![btn(&ADMIN_CATEGORIES, "К категориям", "adm:cats")]]))
                                .await?;
                            }
                            Err(e) => {
                                bot.send_message(msg.chat.id, format!("{} Не создал: {e}", ce(&ALERT)))
                                    .reply_markup(kb(vec![vec![btn(&BACK, "В админку", "adm:menu")]]))
                                    .await?;
                            }
                        }
                        return Ok(());
                    }

'''


def replace_region(text: str, start_marker: str, end_marker: str, new_region: str) -> str:
    start = text.find(start_marker)
    if start == -1:
        raise SystemExit(f"не найден маркер: {start_marker!r}")
    end = text.find(end_marker, start)
    if end == -1:
        raise SystemExit(f"не найден маркер конца: {end_marker!r}")
    return text[:start] + new_region + text[end:]


def main() -> int:
    text = BOT.read_text(encoding="utf-8")

    # 1) баланс: показ + начисление/списание
    text = replace_region(
        text,
        "                    // 1) Поиск баланса пользователя",
        "                    // 2) Категория — шаг 1: название",
        BALANCE_REGION,
    )

    # 2) категория: описание -> создание (без вопроса про тип)
    text = replace_region(
        text,
        "                    // 3) Категория — шаг 2: описание",
        "                    // 5) Редактирование категории — название",
        CATEGORY_REGION,
    )

    BOT.write_text(text, encoding="utf-8", newline="\n")
    print("bot.rs: баланс и категория переписаны")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
