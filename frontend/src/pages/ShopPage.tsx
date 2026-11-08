import { useEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { api, Category, Product, fmtMoney } from '../lib/api';
import { ProductCard } from '../components/layout/ProductCard';
import { Button } from '../components/ui/Button';
import { WaveLoader } from '../components/ui/WaveLoader';
import { ExpandingSearch } from '../components/ui/ExpandingSearch';
import { GlassCard } from '../components/ui/GlassCard';
import { SegmentedControl } from '../components/ui/SegmentedControl';
import { SuccessCheck } from '../components/ui/SuccessCheck';
import { PurchaseSheet } from '../components/ui/PurchaseSheet';
import { hapticTap, hapticNotify } from '../lib/telegram';

export function ShopPage({ onOrdered }: { onOrdered: () => void }) {
  const [categories, setCategories] = useState<Category[]>([]);
  const [activeCat, setActiveCat] = useState<number | null>(null);
  const [products, setProducts] = useState<Product[]>([]);
  const [loading, setLoading] = useState(true);
  const [query, setQuery] = useState('');
  const [buying, setBuying] = useState<Product | null>(null);
  const [paid, setPaid] = useState<number | null>(null);
  const [top, setTop] = useState<Product[]>([]);
  const searchTimer = useRef<ReturnType<typeof setTimeout>>();

  useEffect(() => {
    api.categories().then((r) => setCategories(r.categories)).catch(() => {});
    api.topProducts().then((r) => setTop(r.products.slice(0, 3))).catch(() => {});
  }, []);

  useEffect(() => {
    if (query) {
      clearTimeout(searchTimer.current);
      searchTimer.current = setTimeout(async () => {
        setLoading(true);
        try {
          const res = await api.search(query);
          setProducts(res.products);
        } catch {
          setProducts([]);
        } finally {
          setLoading(false);
        }
      }, 300);
      return () => clearTimeout(searchTimer.current);
    }
    setLoading(true);
    api
      .products(activeCat ?? undefined)
      .then((r) => setProducts(r.products))
      .catch(() => setProducts([]))
      .finally(() => setLoading(false));
  }, [activeCat, query]);

  const roots = categories.filter((c) => c.parent_id === null);
  const showHero = !query && activeCat === null;

  const quickBuy = (p: Product) => {
    if (!p.available) return;
    setBuying(p);
    hapticTap('medium');
  };

  return (
    <div className="px-4">
      {/* хиро */}
      <header className="mb-4 pt-2">
        <div className="flex items-end justify-between">
          <h1 className="text-[32px] font-extrabold leading-none tracking-tight">
            <span className="text-crisp">NYX</span>
            <span className="aurora-gradient-text">SHOP</span>
          </h1>
          <span className="glass rounded-full px-3 py-1 text-[11px] text-crisp-dim">
            24/7 · USDT
          </span>
        </div>
        <p className="mt-2 text-[13px] text-crisp-faint">
          Аккаунты и услуги с моментальной выдачей
        </p>
      </header>

      {/* поиск */}
      <div className="mb-4">
        <ExpandingSearch value={query} onChange={setQuery} placeholder="Поиск по каталогу" />
      </div>

      {/* хиты — только на главной */}
      {showHero && top.length > 0 && (
        <section className="mb-5">
          <div className="mb-2 flex items-center justify-between">
            <span className="text-[12px] font-semibold uppercase tracking-[0.14em] text-crisp-faint">
              Хиты продаж
            </span>
          </div>
          <div className="flex gap-3 overflow-x-auto pb-2 [-ms-overflow-style:none] [scrollbar-width:none] [&::-webkit-scrollbar]:hidden">
            {top.map((p) => (
              <button
                key={p.id}
                className="w-[190px] shrink-0 text-left"
                onClick={() => quickBuy(p)}
              >
                <GlassCard spotlight className="glass-press beam-border h-full">
                  <div className="relative p-3.5">
                    <div className="mb-1 line-clamp-1 text-[14px] font-semibold text-crisp">
                      {p.title}
                    </div>
                    <div className="mb-2 text-[11px] text-crisp-faint">
                      {p.stock_count > 0
                        ? `в наличии ${p.stock_count}`
                        : p.available
                          ? 'под заказ'
                          : 'нет в наличии'}
                    </div>
                    <div className="shimmer-text font-mono text-[15px] font-bold">
                      {p.price ? fmtMoney(p.price) : '—'}
                    </div>
                  </div>
                </GlassCard>
              </button>
            ))}
          </div>
        </section>
      )}

      {/* категории — сегмент-контрол с ездящей пилюлей */}
      {!query && roots.length > 0 && (
        <div className="mb-4">
          <SegmentedControl
            items={[{ id: null, label: 'Всё' }, ...roots.map((c) => ({ id: c.id as number | null, label: c.title }))]}
            active={activeCat}
            onChange={setActiveCat}
          />
        </div>
      )}

      {/* список товаров */}
      {loading ? (
        <WaveLoader label="Загружаем каталог" />
      ) : products.length === 0 ? (
        <EmptyState
          title={query ? 'Ничего не нашлось' : 'Каталог пока пустой'}
          subtitle={query ? 'Попробуй другое слово' : 'Товары появятся здесь сразу после загрузки'}
          action={query ? { label: 'Сбросить поиск', onClick: () => setQuery('') } : undefined}
        />
      ) : (
        <div className="space-y-3">
          {products.map((p) => (
            <ProductCard key={p.id} product={p} onBuy={quickBuy} />
          ))}
        </div>
      )}

      {buying && (
        <PurchaseSheet
          product={buying}
          onClose={() => setBuying(null)}
          onPaid={(orderId) => {
            setBuying(null);
            setPaid(orderId);
            onOrdered();
          }}
        />
      )}

      {paid !== null && <PaidOverlay orderId={paid} onDone={() => setPaid(null)} />}
    </div>
  );
}

function EmptyState({
  title,
  subtitle,
  action,
}: {
  title: string;
  subtitle: string;
  action?: { label: string; onClick: () => void };
}) {
  return (
    <div className="py-16 text-center">
      <div className="mb-1 text-[15px] text-crisp-dim">{title}</div>
      <div className="text-[13px] text-crisp-faint">{subtitle}</div>
      {action && (
        <button className="mt-3 text-[13px] text-aurora-light" onClick={action.onClick}>
          {action.label}
        </button>
      )}
    </div>
  );
}

/** Оверлей успешной оплаты: галочка рисуется сама (скилл Success Check). */
function PaidOverlay({ orderId, onDone }: { orderId: number; onDone: () => void }) {
  useEffect(() => {
    hapticNotify('success');
  }, []);
  return createPortal(
    <div
      className="fixed inset-0 z-[60] flex flex-col items-center justify-center gap-4 px-8"
      style={{ background: 'rgba(7,3,18,0.88)', backdropFilter: 'blur(18px)' }}
    >
      <SuccessCheck size={72} />
      <div className="text-[17px] font-semibold text-crisp">Заказ #{orderId} создан</div>
      <div className="max-w-[260px] text-center text-[13px] leading-relaxed text-crisp-dim">
        Счёт открыт в CryptoBot. После оплаты заказ появится в разделе «Заказы».
      </div>
      <Button className="mt-2" onClick={onDone}>
        Понятно
      </Button>
    </div>,
    document.body,
  );
}