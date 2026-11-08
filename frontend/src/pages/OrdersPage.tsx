import { useCallback, useEffect, useState } from 'react';
import { api, Order, fmtDate, fmtMoney } from '../lib/api';
import { StatusPill } from '../components/ui/StatusPill';
import { Button } from '../components/ui/Button';
import { GlassCard } from '../components/ui/GlassCard';
import { WaveLoader } from '../components/ui/WaveLoader';
import { showToast } from '../components/ui/Toast';
import { openPayLink } from '../lib/telegram';

export function OrdersPage({ refreshKey }: { refreshKey: number }) {
  const [orders, setOrders] = useState<Order[]>([]);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState<number | null>(null);

  const load = useCallback(async () => {
    setLoading(true);
    try {
      const res = await api.orders();
      setOrders(res.orders);
    } catch (e) {
      showToast(e instanceof Error ? e.message : 'заказы не загрузились', 'err');
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    load();
  }, [load, refreshKey]);

  const cancel = async (id: number) => {
    setBusy(id);
    try {
      await api.cancelOrder(id);
      showToast('Заказ отменён, товар вернулся в наличие');
      load();
    } catch (e) {
      showToast(e instanceof Error ? e.message : 'не получилось отменить', 'err');
    } finally {
      setBusy(null);
    }
  };

  const pay = async (id: number) => {
    setBusy(id);
    try {
      const { pay_url } = await api.payOrder(id);
      openPayLink(pay_url);
    } catch (e) {
      showToast(e instanceof Error ? e.message : 'счёт не создался', 'err');
    } finally {
      setBusy(null);
    }
  };

  if (loading) return <WaveLoader label="Подтягиваем заказы" />;

  return (
    <div className="px-4">
      <header className="mb-4 flex items-center justify-between pt-2">
        <h1 className="text-[28px] font-extrabold tracking-tight text-crisp">Заказы</h1>
        {orders.length > 0 && (
          <span className="glass rounded-full px-3 py-1 text-[11px] text-crisp-dim">
            {orders.length}
          </span>
        )}
      </header>

      {orders.length === 0 ? (
        <div className="py-20 text-center">
          <div className="mb-1 text-[15px] text-crisp-dim">Здесь пока пусто</div>
          <div className="text-[13px] text-crisp-faint">
            Оформленные заказы появятся в этом списке
          </div>
        </div>
      ) : (
        <div className="space-y-3">
          {orders.map((o) => (
            <GlassCard key={o.id} className="fade-up p-4">
              <div className="relative">
                <div className="mb-2 flex items-start justify-between gap-2">
                  <div>
                    <div className="text-[15px] font-medium text-crisp">{o.product_title}</div>
                    <div className="mt-0.5 text-[12px] text-crisp-faint">
                      №{o.id} · {o.quantity} шт · {fmtDate(o.created_at)}
                    </div>
                  </div>
                  <StatusPill status={o.status} />
                </div>

                <div className="flex items-center justify-between">
                  <span className="shimmer-text font-mono text-[16px] font-bold">
                    {fmtMoney(o.price)}
                  </span>
                  {o.status === 'awaiting_payment' && (
                    <div className="flex gap-2">
                      <Button
                        variant="ghost"
                        className="!h-9 !px-3 !text-[13px] text-crisp-dim"
                        loading={busy === o.id}
                        onClick={() => cancel(o.id)}
                      >
                        Отменить
                      </Button>
                      <Button
                        className="!h-9 !px-4 !text-[13px]"
                        loading={busy === o.id}
                        onClick={() => pay(o.id)}
                      >
                        Оплатить
                      </Button>
                    </div>
                  )}
                </div>
              </div>
            </GlassCard>
          ))}
        </div>
      )}
    </div>
  );
}