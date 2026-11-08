/** Статус заказа → подпись + цвет. */
const STATUS_MAP: Record<string, { label: string; cls: string }> = {
  awaiting_payment: { label: 'Ожидает оплаты', cls: 'text-amber-300 border-amber-400/30 bg-amber-400/10' },
  published: { label: 'Опубликован', cls: 'text-aurora-light border-aurora-violet/30 bg-aurora-violet/10' },
  active: { label: 'Активен', cls: 'text-aurora-light border-aurora-violet/30 bg-aurora-violet/10' },
  taken: { label: 'В работе', cls: 'text-aurora-purple border-aurora-purple/30 bg-aurora-purple/10' },
  done: { label: 'Выполнен', cls: 'text-aurora-purple border-aurora-purple/30 bg-aurora-purple/10' },
  completed: { label: 'Завершён', cls: 'text-emerald-400 border-emerald-400/30 bg-emerald-400/10' },
  cancel_requested: { label: 'Отмена запрошена', cls: 'text-orange-400 border-orange-400/30 bg-orange-400/10' },
  cancelled: { label: 'Отменён', cls: 'text-crisp-faint border-white/10 bg-white/5' },
  arbitrage: { label: 'Арбитраж', cls: 'text-aurora-pink border-aurora-pink/30 bg-aurora-pink/10' },
  failed_refunded: { label: 'Возврат', cls: 'text-crisp-faint border-white/10 bg-white/5' },
};

export function StatusPill({ status }: { status: string }) {
  const s = STATUS_MAP[status] ?? { label: status, cls: 'text-crisp-dim border-white/10 bg-white/5' };
  return (
    <span
      className={`inline-block rounded-full border px-2.5 py-0.5 text-[11px] font-medium ${s.cls}`}
    >
      {s.label}
    </span>
  );
}