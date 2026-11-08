"""Переводит код на новый реестр эмодзи.

Старый API: `ce(CATALOG_EMOJI.id, "🛒")` и константы с суффиксом `_EMOJI`.
Новый API: `ce(&CATALOG)`, где фолбэк лежит в самом реестре (tools/emoji_codegen.py).

Скрипт идемпотентен: уже переведённые места не трогает.

Запуск:
    python tools/migrate_registry_api.py
"""

from __future__ import annotations

import io
import re
import sys
from pathlib import Path

sys.stdout = io.TextIOWrapper(sys.stdout.buffer, encoding="utf-8", errors="replace")

CRATE = Path(__file__).resolve().parent.parent

RENAME = {
    "CATALOG_EMOJI": "CATALOG",
    "PLANE_EMOJI": "TELEGRAM",
    "ORDERS_EMOJI": "ORDERS",
    "BALANCE_EMOJI": "BALANCE",
    "SUPPORT_EMOJI": "SUPPORT",
    "EXECUTOR_EMOJI": "EXECUTORS",
    "PROFILE_EMOJI": "PROFILE",
    "BACK_EMOJI": "BACK",
    "IN_STOCK_EMOJI": "IN_STOCK",
    "OUT_OF_STOCK_EMOJI": "OUT_OF_STOCK",
    "ALERT_EMOJI": "ALERT",
    "ADMIN_SETTINGS_EMOJI": "ADMIN_SETTINGS",
    "ADMIN_CATEGORIES_EMOJI": "ADMIN_CATEGORIES",
    "ADMIN_PRODUCTS_EMOJI": "ADMIN_PRODUCTS",
    "ADMIN_ORDERS_EMOJI": "ADMIN_ORDERS",
    "ADMIN_ARBITRATION_EMOJI": "ADMIN_ARBITRATION",
    "ADMIN_WITHDRAWALS_EMOJI": "ADMIN_WITHDRAWALS",
    "ADMIN_EXECUTORS_EMOJI": "EXECUTORS",
    "ADMIN_PROMOS_EMOJI": "ADMIN_PROMOS",
    "ADMIN_AUDIT_EMOJI": "AUDIT",
    "ADMIN_RECONCILE_EMOJI": "ADMIN_RECONCILE",
    "ADMIN_STATS_EMOJI": "ADMIN_STATS",
    "ADMIN_UPLOAD_EMOJI": "ADMIN_UPLOAD",
    "PRODUCT_EMOJI": "PRODUCT",
    "HITS_EMOJI": "HITS",
    "NOTIFY_EMOJI": "NOTIFY",
    "PAY_EMOJI": "PAY",
    "PAID_EMOJI": "PAID",
    "DEPOSIT_EMOJI": "DEPOSIT",
    "TRANSACTIONS_EMOJI": "TRANSACTIONS",
    "RULES_EMOJI": "RULES",
    "PRIVACY_EMOJI": "PRIVACY",
    "INFO_EMOJI": "INFO",
    "SEARCH_EMOJI": "SEARCH",
    "CASH_EMOJI": "COIN",
}

LOCAL_CE = re.compile(
    r"\nfn ce\(id: &'static str, placeholder: &'static str\) -> String \{\n[^\n]*\n\}\n"
)


def main() -> int:
    changed = 0
    for path in sorted(CRATE.joinpath("src").rglob("*.rs")):
        if path.name == "emojis.rs":
            continue
        text = path.read_text(encoding="utf-8")
        original = text
        for old, new in RENAME.items():
            text = re.sub(r"\b%s\b" % old, new, text)
        # ce(X.id, "фолбэк") -> ce(&X)
        text = re.sub(r"ce\(\s*&?([A-Z_]+)\.id\s*,\s*\"[^\"]*\"\s*\)", r"ce(&\1)", text)
        # локальные копии ce() больше не нужны — она живёт в emojis.rs
        text = LOCAL_CE.sub("\n", text)
        if text != original:
            path.write_text(text, encoding="utf-8", newline="\n")
            changed += 1
            print("переведён", path.relative_to(CRATE))
    print("файлов изменено:", changed)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
