"""Привести цвета кнопок к одному правилу.

Правило, которое здесь внедряется:
  Success (зелёный) — только там, где у человека сейчас возникают деньги:
      купить, оплатить, пополнить, подтвердить выплату, согласиться на возврат.
  Danger (красный)  — только необратимое: удалить, отклонить, отменить заказ,
      заблокировать, выключить, сбросить сессию.
  Primary (синий)   — одна главная кнопка на экран, не больше.
  Без стиля         — навигация: категории, списки, «назад», пункты админки.

Скрипт правит вызовы btn_color(...) в src/: меняет стиль или превращает кнопкy
в обычную btn(...). Правила перечислены в RULES: (файл, фрагмент подписи, стиль).
Стиль "plain" = без цвета. Запуск: python tools/restyle_buttons.py
"""
from __future__ import annotations

import pathlib
import re
import sys

sys.stdout.reconfigure(encoding="utf-8", errors="replace")

ROOT = pathlib.Path(__file__).resolve().parents[1]
SRC = ROOT / "src"

RULES = [
    # главное меню: единственная зелёная — каталог
    ("keyboards.rs", '"Мои заказы"', "plain"),
    ("keyboards.rs", '"Поддержка", ', "plain"),
    ("keyboards.rs", '"Заявки исполнителя"', "plain"),
    ("keyboards.rs", '"Вывод"', "plain"),
    ("keyboards.rs", '"Админ-панель"', "plain"),
    # админка: навигация без цвета вообще
    ("keyboards.rs", '"Категории"', "plain"),
    ("keyboards.rs", '"Товары"', "plain"),
    ("keyboards.rs", '"Заказы"', "plain"),
    ("keyboards.rs", '"Арбитраж", "adm:arbs"', "plain"),
    ("keyboards.rs", '"Выводы"', "plain"),
    ("keyboards.rs", '"Исполнители"', "plain"),
    ("keyboards.rs", '"Промокоды"', "plain"),
    ("keyboards.rs", '"Настройки"', "plain"),
    ("keyboards.rs", '"Статистика", "adm:stats"', "plain"),
    ("keyboards.rs", '"Баланс пользователю"', "plain"),
    ("keyboards.rs", '"Аудит"', "plain"),
    ("keyboards.rs", '"Сверка балансов"', "plain"),
    ("keyboards.rs", '"Загрузить аккаунты"', "plain"),
    # карточка товара: цвет остаётся только на главной покупке
    ("keyboards.rs", '"Сообщить о поступлении', "plain"),
    ("keyboards.rs", '"Промокод"', "plain"),
    ("keyboards.rs", '"Оформить · {}"', "plain"),
    ("keyboards.rs", '"Добавить категорию"', "Primary"),
    ("keyboards.rs", '"Добавить товар"', "Primary"),
    # выбор количества: плитки без цвета, это навигация
    ("keyboards.rs", '"Другое количество"', "plain"),
    ("keyboards.rs", '"{q} шт."', "plain"),
    # пополнение: зелёный только на главной кнопке экрана, пресеты — обычные
    ("keyboards.rs", '"5 USDT"', "plain"),
    ("keyboards.rs", '"10 USDT"', "plain"),
    ("keyboards.rs", '"25 USDT"', "plain"),
    ("keyboards.rs", '"50 USDT"', "plain"),
    ("keyboards.rs", '"100 USDT"', "plain"),
    ("keyboards.rs", '"Своя сумма"', "plain"),
    # карточка заказа: арбитраж — это не разрушение, а передача спора
    ("keyboards.rs", '"Арбитраж"', "Primary"),
    ("keyboards.rs", '"Файлы ещё раз"', "plain"),
    ("keyboards.rs", '"Отписаться"', "plain"),
    # экраны исполнителя
    ("executors.rs", '"Выполнено"', "Primary"),
    ("executors.rs", '"Принимаю правила', "Success"),
    ("executors.rs", '"Отменить"', "plain"),
    ("executors.rs", '"Купить очки рейтинга"', "Success"),
    ("arbitration.rs", '"Выплата исполнителю"', "Primary"),
    ("arbitration.rs", '"Частичное решение"', "plain"),
    ("arbitration.rs", '"Вернуть в работу"', "plain"),
    ("arbitration.rs", '"Взять в работу"', "Primary"),
    ("admin_ops.rs", '"Одобрить"', "Primary"),
    ("admin_ops.rs", '"Создать промокод"', "Primary"),
    ("admin_ops.rs", '"Проверить снова"', "plain"),
    ("catalog.rs", '"Снова подписаться"', "plain"),
]

CALL = re.compile(r"btn_color\(")


def split_args(inner: str) -> list[str]:
    """Разобрать аргументы по запятым верхнего уровня."""
    args, depth, current, quote = [], 0, "", False
    i = 0
    while i < len(inner):
        ch = inner[i]
        if quote:
            current += ch
            if ch == "\\":
                current += inner[i + 1]
                i += 2
                continue
            if ch == '"':
                quote = False
        elif ch == '"':
            quote = True
            current += ch
        elif ch in "([{":
            depth += 1
            current += ch
        elif ch in ")]}":
            depth -= 1
            current += ch
        elif ch == "," and depth == 0:
            args.append(current.strip())
            current = ""
        else:
            current += ch
        i += 1
    if current.strip():
        args.append(current.strip())
    return args


def matching(text: str, open_paren: int) -> int:
    depth = 0
    i = open_paren
    while i < len(text):
        if text[i] == "(":
            depth += 1
        elif text[i] == ")":
            depth -= 1
            if depth == 0:
                return i
        i += 1
    raise ValueError("скобка не закрыта")


def render(emoji: str, label: str, data: str, style: str) -> str:
    if style == "plain":
        return f"btn(\n                {emoji},\n                {label},\n                {data},\n            )"
    return (
        f"btn_color(\n                {emoji},\n                ButtonStyle::{style},\n"
        f"                {label},\n                {data},\n            )"
    )


def restyle(text: str, label_fragment: str, style: str) -> tuple[str, int]:
    """Заменить стиль всех btn_color, чья подпись содержит label_fragment."""
    pieces: list[str] = []
    cursor = 0
    changed = 0
    while True:
        m = CALL.search(text, cursor)
        if m is None:
            pieces.append(text[cursor:])
            return "".join(pieces), changed
        open_paren = m.end() - 1
        close = matching(text, open_paren)
        args = split_args(text[open_paren + 1 : close])
        pieces.append(text[cursor : m.start()])
        if len(args) == 4 and label_fragment in args[2]:
            emoji, _current, label, data = args
            pieces.append(render(emoji, label, data, style))
            changed += 1
        else:
            pieces.append(text[m.start() : close + 1])
        cursor = close + 1


def main() -> int:
    total = 0
    for fname, fragment, style in RULES:
        path = next(iter(SRC.rglob(fname)), None)
        if path is None:
            print(f"нет файла {fname}")
            continue
        text = path.read_text(encoding="utf-8")
        new, n = restyle(text, fragment, style)
        if n:
            path.write_text(new, encoding="utf-8")
            print(f"{fname}: {n} × «{fragment}» → {style}")
        else:
            print(f"{fname}: не найдено «{fragment}»")
        total += n
    print("кнопок перекрашено:", total)
    return 0


if __name__ == "__main__":
    sys.exit(main())
