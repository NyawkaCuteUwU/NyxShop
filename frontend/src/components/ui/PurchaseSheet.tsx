import { useState } from 'react';
import { createPortal } from 'react-dom';
import { Button } from './Button';
import { fmtMoney, api } from '../../lib/api';
import type { Product } from '../../lib/api';
import { hapticNotify, hapticSelect, openPayLink } from '../../lib/telegram';

interface Props {
  product: Product;
  onClose: () => void;
  /** вызывается после успешного создания счёта */
  onPaid: (orderId: number) => void;
}

/**
 * Шторка покупки: spring-степпер количества (скилл Quantity Stepper),
 * расчёт оптовой цены, создание заказа и счёт CryptoBot.
 */
export function PurchaseSheet({ product, onClose, onPaid }: Props) {
  const [qty, setQty] = useState(1);
  const [bump, setBump] = useState(false);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  // Складских товаров не больше, чем есть на складе; товары «через исполнителя»
  // делает исполнитель, поэтому верхняя планка у них одна на всех.
  const limit =
    product.stock_count > 0
      ? Math.max(1, Math.min(product.stock_count, 100))
      : 100;
  const unitPrice = parseFloat(product.price ?? '0');

  const step = (delta: number) => {
    const next = Math.max(1, Math.min(limit, qty + delta));
    if (next === qty) return;
    hapticSelect();
    setQty(next);
    setBump(true);
    setTimeout(() => setBump(false), 180);
  };

  const unit = (() => {
    if (!product.bulk_tiers?.length) return unitPrice;
    let best = unitPrice;
    for (const t of product.bulk_tiers) {
      const tp = parseFloat(t.price);
      if (qty >= t.min_qty && tp < best) best = tp;
    }
    return best;
  })();

  const total = (unit * qty).toFixed(2);
  const saved = (unitPrice * qty - unit * qty).toFixed(2);
  const hasDiscount = parseFloat(saved) > 0.001;

  const handleBuy = async () => {
    setLoading(true);
    setError(null);
    try {
      const order = await api.createOrder(product.id, qty);
      const { pay_url } = await api.payOrder(order.order_id);
      hapticNotify('success');
      openPayLink(pay_url);
      onPaid(order.order_id);
    } catch (e) {
      setError(e instanceof Error ? e.message : 'не получилось создать заказ');
      hapticNotify('error');
    } finally {
      setLoading(false);
    }
  };

  // портал в body: fixed не должен зависеть от transform-предков (fade-up)
  return createPortal(
    <div
      className="fixed inset-0 z-50 flex items-end"
      style={{ background: 'rgba(7,3,18,0.6)', backdropFilter: 'blur(8px)' }}
      onClick={onClose}
    >
      <div
        className="sheet-up w-full rounded-t-[28px] border-t border-white/15 p-5 pb-8"
        style={{ background: 'rgba(20,11,36,0.85)', backdropFilter: 'blur(28px) saturate(1.6)' }}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="mx-auto mb-4 h-1 w-10 rounded-full bg-white/20" />

        <div className="mb-1 text-[16px] font-semibold text-crisp">{product.title}</div>
        <div className="mb-5 text-[13px] text-crisp-dim">
          {product.stock_count > 0 ? `В наличии: ${product.stock_count} шт` : 'Изготовление под заказ'}
        </div>

        {/* степпер количества */}
        <div className="mb-5 flex items-center justify-between rounded-2xl border border-white/[0.08] bg-white/[0.05] px-4 py-3">
          <span className="text-[14px] text-crisp-dim">Количество</span>
          <div className="flex items-center gap-4">
            <button
              className="flex h-9 w-9 items-center justify-center rounded-xl bg-white/[0.08] text-lg text-crisp-soft transition-transform active:scale-90 disabled:opacity-30"
              onClick={() => step(-1)}
              disabled={qty <= 1}
            >
              −
            </button>
            <span
              className={`inline-block min-w-[3ch] text-center font-mono text-[18px] font-semibold text-crisp tabular-nums transition-transform duration-300 ${bump ? 'scale-125' : ''}`}
              style={{ transitionTimingFunction: 'cubic-bezier(0.34, 1.56, 0.64, 1)' }}
            >
              {qty}
            </span>
            <button
              className="flex h-9 w-9 items-center justify-center rounded-xl bg-white/[0.08] text-lg text-crisp-soft transition-transform active:scale-90 disabled:opacity-30"
              onClick={() => step(1)}
              disabled={qty >= limit}
            >
              +
            </button>
          </div>
        </div>

        {/* оптовые пороги */}
        {product.bulk_tiers && product.bulk_tiers.length > 0 && (
          <div className="mb-4 space-y-1">
            {product.bulk_tiers.map((t) => (
              <div
                key={t.min_qty}
                className={`flex justify-between text-[12px] ${qty >= t.min_qty ? 'text-aurora-light' : 'text-crisp-faint'}`}
              >
                <span>от {t.min_qty} шт</span>
                <span className="font-mono">{fmtMoney(t.price)}/шт</span>
              </div>
            ))}
          </div>
        )}

        <div className="mb-5 flex items-baseline justify-between">
          <span className="text-[14px] text-crisp-dim">Итого</span>
          <div className="text-right">
            <div className="shimmer-text font-mono text-[22px] font-bold">
              {fmtMoney(total)}
            </div>
            {hasDiscount && (
              <div className="text-[12px] text-emerald-400">экономия {fmtMoney(saved)}</div>
            )}
          </div>
        </div>

        {error && (
          <div className="shake mb-3 rounded-xl border border-rose-400/30 bg-rose-400/10 px-3 py-2 text-[13px] text-rose-300">
            {error}
          </div>
        )}

        <div className="flex gap-2">
          <Button variant="ghost" className="flex-1" onClick={onClose}>
            Отмена
          </Button>
          <Button className="flex-[2]" loading={loading} onClick={handleBuy}>
            Оплатить в CryptoBot
          </Button>
        </div>
      </div>
    </div>,
    document.body,
  );
}