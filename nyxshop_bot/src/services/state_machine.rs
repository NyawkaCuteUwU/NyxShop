//! Статусная машина заказов (ТЗ, раздел 8).
//!
//! Переходы разрешены строго по таблице: всё вне — ошибка, а не «и так сойдёт».
//! Таблица перенесена из Python-версии без изменений, кроме одной правки:
//! добавлен переход `arbitrage → cancel_requested`, которого в Python не было —
//! при возврате заказа в работу из арбитража прежним статусом мог быть
//! cancel_requested, и такой возврат падал с ValueError.

/// Разрешённые переходы: (из, в).
const ALLOWED: &[(&str, &str)] = &[
    ("awaiting_payment", "published"), // оплата (semi)
    ("awaiting_payment", "active"),    // оплата (phone_change)
    ("awaiting_payment", "cancelled"), // истечение счёта / отмена до оплаты
    ("awaiting_payment", "completed"), // оплата (auto): мгновенная выдача файлов
    ("active", "completed"),           // код доставлен
    ("active", "cancelled"),           // отмена до выдачи кода
    ("active", "failed_refunded"),     // таймаут SMS / не удалось купить номер
    ("published", "taken"),            // исполнитель принял
    ("published", "cancelled"),        // отмена покупателем до принятия
    ("taken", "done"),                 // исполнитель «Выполнено»
    ("taken", "cancel_requested"),     // инициатор отмены
    ("taken", "arbitrage"),            // арбитраж / таймаут молчания / блокировка
    ("taken", "published"),            // исполнитель недоступен — заявка обратно в очередь
    ("done", "completed"),             // покупатель подтвердил
    ("done", "cancel_requested"),      // инициатор отмены
    ("done", "arbitrage"),             // арбитраж / таймаут молчания / блокировка
    ("done", "published"),             // исполнитель недоступен — заявка обратно в очередь
    ("cancel_requested", "cancelled"), // вторая сторона согласилась / таймаут
    ("cancel_requested", "taken"),     // отклонена → прежний статус taken
    ("cancel_requested", "done"),      // отклонена → прежний статус done
    ("cancel_requested", "arbitrage"), // арбитраж
    ("cancel_requested", "published"), // отклонена, но исполнитель заблокирован
    ("arbitrage", "cancelled"),        // решение арбитража: возврат
    ("arbitrage", "completed"),        // решение арбитража: выплата
    ("arbitrage", "taken"),            // вернуть в работу (прежний статус taken)
    ("arbitrage", "done"),             // вернуть в работу (прежний статус done)
    ("arbitrage", "cancel_requested"), // вернуть в работу (прежний статус cancel_requested)
    ("arbitrage", "published"),        // исполнителя сняли — заявка заново в очереди
];

pub fn can_transition(from: &str, to: &str) -> bool {
    ALLOWED.iter().any(|(src, dst)| *src == from && *dst == to)
}

/// Проверить переход. Ошибка объясняет, что именно запрещено.
///
/// Текст — обычный, без разметки: эти строки попадают и в всплывающее окно
/// `answer_callback_query`, где HTML не парсится и тег было бы видно целиком.
pub fn transition(from: &str, to: &str) -> Result<(), String> {
    if can_transition(from, to) {
        Ok(())
    } else {
        Err(format!("запрещённый переход заказа: из {from} в {to}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn разрешённые_переходы() {
        assert!(can_transition("published", "taken"));
        assert!(can_transition("arbitrage", "cancel_requested"));
        assert!(can_transition("awaiting_payment", "completed"));
        assert!(!can_transition("completed", "taken"));
        assert!(!can_transition("published", "done"));
    }

    #[test]
    fn запрещённый_переход_даёт_ошибку() {
        let err = transition("completed", "published").unwrap_err();
        assert!(err.contains("запрещённый переход"));
    }
}
