//! Деньги и проценты как целые.
//!
//! SQLite не умеет точную десятичную арифметику, а `NUMERIC`-аффинити молча
//! превращает дробь в IEEE-754 (ТЗ §6 это запрещает). Поэтому в базе всё лежит
//! целыми: суммы — в центах (x100), проценты — в базисных пунктах (x100,
//! то есть 7.5% = 750). Двоичная запятая в этом модуле появляется только на
//! границах: разбор ответа CryptoPay и текст для пользователя.

/// Центов в одном USDT.
pub const CENTS_PER_UNIT: i64 = 100;

/// "12.5" / "12.50" / "12" -> центы. Ничего похожего на число -> None.
pub fn parse_cents(text: &str) -> Option<i64> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }

    let (sign, digits) = match text.strip_prefix('-') {
        Some(rest) => (-1i64, rest),
        None => (1i64, text.strip_prefix('+').unwrap_or(text)),
    };

    let (whole, frac) = match digits.split_once('.') {
        Some((w, f)) => (w, f),
        None => (digits, ""),
    };

    if whole.is_empty() || !whole.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if !frac.chars().all(|c| c.is_ascii_digit()) || frac.len() > 2 {
        // Дробь длиннее двух знаков — это не деньги, а ошибка ввода или чужой формат.
        return None;
    }

    let whole: i64 = whole.parse().ok()?;
    let frac_cents = match frac.len() {
        0 => 0,
        1 => (frac.as_bytes()[0] - b'0') as i64 * 10,
        _ => (frac.as_bytes()[0] - b'0') as i64 * 10 + (frac.as_bytes()[1] - b'0') as i64,
    };

    // Проверка на переполнение обязательна: release-сборка молча заворачивает
    // арифметику, и «100000000000000000000» превратилось бы в сумму с обратным
    // знаком, а не в отказ.
    let cents = whole
        .checked_mul(CENTS_PER_UNIT)
        .and_then(|cents| cents.checked_add(frac_cents))?;

    sign.checked_mul(cents)
}

/// Центы в текст для пользователя и для CryptoPay: 1234 -> "12.34".
pub fn format_cents(cents: i64) -> String {
    let sign = if cents < 0 { "-" } else { "" };
    let abs = cents.unsigned_abs();
    format!("{sign}{}.{:02}", abs / 100, abs % 100)
}

/// Процент с двумя знаками после запятой в базисные пункты: "7.5" -> 750.
/// Масштаб одинаковый (x100), поэтому разбор тот же, что у денег.
pub fn parse_bp(percent: &str) -> Option<i64> {
    parse_cents(percent)
}

/// Доля от суммы: `cents * bp / 10000`, округление до цента половинкой вверх.
/// Знак множителя сохраняется, отрицательная сумма округляется от нуля.
pub fn share_cents(cents: i64, bp: i64) -> i64 {
    let negative = cents < 0 || bp < 0;
    let product = cents.unsigned_abs() as i128 * bp.unsigned_abs() as i128;
    let rounded = ((product + 5_000) / 10_000) as i64;
    if negative {
        -rounded
    } else {
        rounded
    }
}

/// Базисные пункты в проценты для человека: 750 -> "7.5%", 10000 -> "100%".
///
/// Печатать комиссию через `format_cents` нельзя: масштаб у них совпадает (оба
/// x100), но смысл разный, и из такого совпадения строка «20.00%» рождается
/// случайно, а не по правилу.
pub fn format_percent(bp: i64) -> String {
    let sign = if bp < 0 { "-" } else { "" };
    let abs = bp.unsigned_abs();
    let whole = abs / 100;
    let frac = (abs % 100) as i64;

    if frac == 0 {
        format!("{sign}{whole}%")
    } else {
        format!("{sign}{whole}.{frac:02}%")
    }
}

/// Комиссия сервиса с суммы заказа.
///
/// Процент берётся из настроек и из рейтинга исполнителя, и оба места можно
/// вывернуть так, что комиссия окажется больше самой суммы. Тогда
/// `executor_amount = price - fee` уходит в минус, а списание минуса с баланса
/// исполнителя — это уже украденные у него деньги. Комиссия не бывает больше
/// суммы, за которую её берут.
pub fn fee_cents(cents: i64, bp: i64) -> i64 {
    if cents <= 0 || bp <= 0 {
        return 0;
    }
    share_cents(cents, bp).clamp(0, cents)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_variants() {
        assert_eq!(parse_cents("12.34"), Some(1234));
        assert_eq!(parse_cents("12.3"), Some(1230));
        assert_eq!(parse_cents("12"), Some(1200));
        assert_eq!(parse_cents(" 0.05 "), Some(5));
        assert_eq!(parse_cents("-1.10"), Some(-110));
        assert_eq!(parse_cents("12.345"), None);
        assert_eq!(parse_cents("abc"), None);
        assert_eq!(parse_cents(""), None);
    }

    #[test]
    fn format_roundtrip() {
        assert_eq!(format_cents(1234), "12.34");
        assert_eq!(format_cents(5), "0.05");
        assert_eq!(format_cents(-110), "-1.10");
        assert_eq!(format_cents(0), "0.00");
        assert_eq!(
            parse_cents(&format_cents(999_999_999_999)),
            Some(999_999_999_999)
        );
    }

    #[test]
    fn percent_math() {
        assert_eq!(parse_bp("7.5"), Some(750));
        // 7.5% от 100 USDT = 7.50
        assert_eq!(share_cents(10_000, 750), 750);
        // округление половинкой вверх: 0.33% от 1000 = 3.3 цента -> 3
        assert_eq!(share_cents(1_000, 33), 3);
        assert_eq!(share_cents(10_000, 0), 0);
    }

    #[test]
    fn процент_из_пунктов() {
        assert_eq!(format_percent(750), "7.50%");
        assert_eq!(format_percent(2000), "20%");
        assert_eq!(format_percent(10_000), "100%");
        assert_eq!(format_percent(0), "0%");
        assert_eq!(format_percent(33), "0.33%");
    }

    #[test]
    fn комиссия_не_больше_суммы() {
        assert_eq!(fee_cents(10_000, 750), 750);
        // 150% от 100 USDT —settings, но исполнителю нельзя уйти в минус.
        assert_eq!(fee_cents(10_000, 15_000), 10_000);
        assert_eq!(fee_cents(10_000, 100_000), 10_000);
        assert_eq!(fee_cents(10_000, -500), 0);
        assert_eq!(fee_cents(0, 750), 0);
        // 100% ровно: executor_amount = 0, но не минус.
        assert_eq!(fee_cents(999, 10_000), 999);
        // Округление вверх не должно откусить цент сверх цены.
        assert_eq!(fee_cents(1, 10_000), 1);
        assert_eq!(fee_cents(1, 1), 0);
    }

    #[test]
    fn огромные_вводы_не_переполняются() {
        assert_eq!(parse_cents("100000000000000000000"), None);
        assert_eq!(parse_cents("92233720368547758.07"), Some(i64::MAX));
        assert_eq!(parse_cents("92233720368547758.08"), None);
        assert_eq!(
            parse_cents("-92233720368547758.07"),
            Some(-9223372036854775807)
        );
    }
}
