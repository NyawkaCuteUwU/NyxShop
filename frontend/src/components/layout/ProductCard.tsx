import { Button } from '../ui/Button';
import { GlassCard } from '../ui/GlassCard';
import { fmtMoney } from '../../lib/api';
import type { Product } from '../../lib/api';

interface Props {
  product: Product;
  onBuy: (product: Product) => void;
}

export function ProductCard({ product, onBuy }: Props) {
  const inStock = product.available;
  const hasTiers = Boolean(product.bulk_tiers?.length);

  return (
    <GlassCard spotlight className="fade-up p-4">
      <div className="relative">
        <div className="mb-1 flex items-start justify-between gap-2">
          <span className="text-[15px] font-semibold leading-snug text-crisp">
            {product.title}
          </span>
          {product.stock_count > 0 ? (
            <span className="shrink-0 rounded-full border border-emerald-400/25 bg-emerald-400/10 px-2 py-0.5 text-[11px] text-emerald-300">
              {product.stock_count} шт
            </span>
          ) : inStock ? (
            <span className="shrink-0 rounded-full border border-aurora-violet/30 bg-aurora-violet/10 px-2 py-0.5 text-[11px] text-aurora-light">
              под заказ
            </span>
          ) : (
            <span className="shrink-0 rounded-full border border-white/10 bg-white/5 px-2 py-0.5 text-[11px] text-crisp-faint">
              нет
            </span>
          )}
        </div>

        {product.description && (
          <p className="mb-3 line-clamp-2 text-[13px] leading-relaxed text-crisp-dim">
            {product.description}
          </p>
        )}

        <div className="flex items-center justify-between">
          <div>
            <span className="shimmer-text font-mono text-[17px] font-bold">
              {product.price ? fmtMoney(product.price) : '—'}
            </span>
            {hasTiers && (
              <div className="mt-0.5 text-[11px] text-aurora-light">
                опт до −{bulkBest(product)}%
              </div>
            )}
          </div>
          {inStock ? (
            <Button className="!h-9 !px-4 !text-[13px]" onClick={() => onBuy(product)}>
              Купить
            </Button>
          ) : (
            <span className="text-[12px] text-crisp-faint">Сообщим о поступлении</span>
          )}
        </div>
      </div>
    </GlassCard>
  );
}

function bulkBest(p: Product): string {
  const base = parseFloat(p.price ?? '0');
  if (!base || !p.bulk_tiers?.length) return '0';
  let best = base;
  for (const t of p.bulk_tiers) {
    const tp = parseFloat(t.price);
    if (tp < best) best = tp;
  }
  return (((base - best) / base) * 100).toFixed(0);
}