use crate::emojis::*;
use crate::keyboards::*;
use teloxide::{
    prelude::*,
    types::{MaybeInaccessibleMessage, MessageId, ParseMode, UserId},
};

/// Чат сообщения, из которого пришёл callback.
///
/// `unwrap()` на `cb.message` — это паника прямо в таске поллинга: teloxide не
/// перезапускает упавший обработчик, и бот молча перестаёт отвечать всем
/// остальным. Инлайн-режима у бота нет, поэтому сообщение приходит всегда;
/// запасной вариант — личный чат автора кнопки.
///
/// Аргументы — поля колбэка, а не он сам: к моменту вызова `cb.data` и `cb.id`
/// уже обычно перенесены в locals, и `&cb` компилятор не разрешил бы.
pub fn cb_chat(message: &Option<MaybeInaccessibleMessage>, author: UserId) -> ChatId {
    message
        .as_ref()
        .map(|msg| msg.chat().id)
        .unwrap_or(ChatId(author.0 as i64))
}

/// Идентификатор сообщения с кнопкой; ноль — если сообщения нет (правка тогда
/// просто не пройдёт: это ошибка в логах, а не падение бота).
pub fn cb_msg(message: &Option<MaybeInaccessibleMessage>) -> MessageId {
    message.as_ref().map(|msg| msg.id()).unwrap_or(MessageId(0))
}

pub async fn cb_unknown(bot: Bot, cb: CallbackQuery) -> ResponseResult<()> {
    let data = cb.data.unwrap_or_default();
    // Технический код в сообщении пользователю — лишнее: он ничего не значит
    // и выглядит как поломка. В лог — пишем, человеку — короткий ответ.
    tracing::warn!("неизвестный callback: {data}");

    bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
        .text(format!(
            "{} Чего-то не понял. Вернись в меню и попробуй ещё раз.",
            ce(&ALERT)
        ))
        .parse_mode(ParseMode::Html)
        .reply_markup(back_to_menu())
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

pub async fn msg_text(bot: Bot, msg: Message) -> ResponseResult<()> {
    bot.send_message(
        msg.chat.id,
        format!(
            "{} Так не могу — выбери раздел кнопками.\n\nВернуть меню: /start",
            ce(&INFO)
        ),
    )
    .parse_mode(ParseMode::Html)
    .reply_markup(back_to_menu())
    .await?;

    Ok(())
}
