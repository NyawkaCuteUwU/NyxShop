use teloxide::prelude::*;
use crate::services::AppState;

pub async fn cb_exec_orders(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    crate::handlers::orders::cb_orders_list(bot, cb, state).await
}
