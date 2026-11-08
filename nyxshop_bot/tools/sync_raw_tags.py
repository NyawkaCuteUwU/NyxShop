"""Перевести сырые <tg-emoji> теги в коде в соответствие с реестром.

Смысл каждого тега берётся из контекста: таблица ниже ключует по
(файл, строка, старый id), а для остальных — по паре (id, фолбэк).
Строки не меняются: правятся только id и фолбэк внутри тега, поэтому
таблица остаётся валидной для повторного прогона.
"""
from __future__ import annotations

import pathlib
import re
import sys

sys.stdout.reconfigure(encoding="utf-8")

ROOT = pathlib.Path(__file__).resolve().parent.parent
SRC = ROOT / "src"
TAG = re.compile(r'(emoji-id=\\?")(\d+)(\\?">)([^<]*)(</tg-emoji>)')

REGISTRY = SRC / "emojis.rs"
registry: dict[tuple[str, str], str] = {}
by_name: dict[str, tuple[str, str]] = {}
for name, eid, fb in re.findall(
    r'emoji!\((\w+),\s*"(\d+)",\s*"([^"]*)"\)',
    REGISTRY.read_text(encoding="utf-8"),
):
    registry[(eid, fb)] = name
    by_name[name] = (eid, fb)

# Пара по умолчанию: старый (id, фолбэк) -> имя константы из реестра.
DEFAULT: dict[tuple[str, str], str] = {
    ("5220197908342648622", "➕"): "ALERT",
    ("5246794802560774143", "🎁"): "ARROW",
    ("5219899949281453881", "🏁"): "DONE",
    ("5431374840332302296", "📄"): "BALANCE",
    ("5416081784641168838", "🟢"): "DEPOSIT",
    ("5335005820138564214", "🔴"): "WITHDRAW",
    ("5454074580010295588", "🟡"): "REFUND",
    ("5258281774198311547", "🟠"): "HOURGLASS",
    ("5454360341364363439", "⚪"): "DOT",
    ("5231200819986047254", "📦"): "PRODUCT",
    ("5210952531676504517", "❌"): "ERROR",
    ("5098271397491246244", "👤"): "USER",
    ("5886285363869126932", "📥"): "ADMIN_UPLOAD",
    ("5276489300207217985", "🙂"): "SMILE",
    ("5447588264565287503", "💳"): "PAID",
    ("5258387666616994756", "🧾"): "RULES",
    # Пара, которая осталась после смены фолбэка в реестре.
    ("5264892613630111886", "\U0001faf5"): "USER",
    # Смена палитры: «отказать» и «удалить» поменялись значками, возврат ушёл с
    # кольца загрузки на стрелки перевода, история операций — на монету.
    ("5454232969814238500", "🚫"): "CROSS",
    ("5258217809250372293", "🗑️"): "DELETE",
    ("5393302369024882368", "↩️"): "REFUND",
    ("5453969572354878595", "💸"): "WITHDRAW",
    ("5453969572354878595", "🏦"): "ADMIN_WITHDRAWALS",
    ("5258421738592553935", "🧾"): "TRANSACTIONS",
    ("5301096984617166561", "📈"): "ADMIN_STATS",
    ("5258024802010026053", "⏰"): "HOURGLASS",
}

# Уточнения по конкретным местам: (файл, строка, старый id) -> имя.
OVERRIDE: dict[tuple[str, int, str], str] = {
    # «обновлено/удалено» — это подтверждение действия, а не финиш.
    ("bot.rs", 655, "5219899949281453881"): "CHECK",
    ("bot.rs", 936, "5219899949281453881"): "CHECK",
    ("handlers/admin.rs", 504, "5219899949281453881"): "CHECK",
    ("handlers/admin.rs", 855, "5219899949281453881"): "CHECK",
    ("handlers/balance.rs", 208, "5219899949281453881"): "STAR",
    # Счётчики в сводке админа.
    ("handlers/admin.rs", 102, "5231200819986047254"): "ORDERS",
    ("handlers/admin.rs", 102, "5219899949281453881"): "DONE",
    ("handlers/admin.rs", 102, "5431374840332302296"): "BALANCE",
    ("handlers/admin.rs", 102, "5364052602357044385"): "USER",
    # Карточка заказа: статус и поля.
    ("handlers/orders.rs", 143, "5301096984617166561"): "INFO",
    # Профиль: поле «Исполнитель: да/нет».
    ("handlers/start.rs", 200, "5364052602357044385"): "EXECUTORS",
    # Тексты правил и политики в базе — это документы, не «гарантия».
    ("services/settings.rs", 79, "5391118489824015979"): "PRIVACY",
    ("services/settings.rs", 161, "5391118489824015979"): "PRIVACY",
}

changed = 0
unknown: list[str] = []

for path in sorted(SRC.rglob("*.rs")):
    if path.name == "emojis.rs":
        continue
    text = path.read_text(encoding="utf-8")
    if "tg-emoji" not in text:
        continue

    def replace(m: re.Match) -> str:
        global changed
        old_id, old_fb = m.group(2), m.group(4)
        line = text[: m.start()].count("\n") + 1
        rel = str(path.relative_to(SRC)).replace("\\", "/")
        name = OVERRIDE.get((rel, line, old_id))
        if name is None:
            if (old_id, old_fb) in registry:
                # Уже из реестра: left as is, but normalise nothing.
                return m.group(0)
            name = DEFAULT.get((old_id, old_fb))
        if name is None:
            unknown.append(f"{rel}:{line} {old_id} {old_fb!r}")
            return m.group(0)
        if name not in by_name:
            unknown.append(f"{rel}:{line} нет константы {name}")
            return m.group(0)
        new_id, new_fb = by_name[name]
        if (new_id, new_fb) == (old_id, old_fb):
            return m.group(0)
        changed += 1
        return f"{m.group(1)}{new_id}{m.group(3)}{new_fb}{m.group(5)}"

    new_text = TAG.sub(replace, text)
    if new_text != text:
        path.write_text(new_text, encoding="utf-8", newline="\n")
        print(f"переписан {path.relative_to(SRC)}")

print("тегов поправлено:", changed)
if unknown:
    print("НЕ РАЗОБРАНО:")
    for item in unknown:
        print("  -", item)
