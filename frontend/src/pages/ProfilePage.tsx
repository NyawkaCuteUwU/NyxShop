import { useCallback, useEffect, useState } from 'react';
import { createPortal } from 'react-dom';
import { api, Profile, Transaction, fmtDate, fmtMoney } from '../lib/api';
import { Button } from '../components/ui/Button';
import { GlassCard } from '../components/ui/GlassCard';
import { WaveLoader } from '../components/ui/WaveLoader';
import { showToast } from '../components/ui/Toast';
import { hapticNotify, tgUser, openPayLink } from '../lib/telegram';
import { AdminSection } from './AdminSection';

const DEPOSIT_PRESETS = ['5', '10', '25', '50', '100'];

const TX_LABELS: Record<string, string> = {
  deposit: 'Пополнение',
  refund: 'Возврат',
  balance_payment: 'Оплата заказа',
  purchase: 'Покупка',
  admin_credit: 'Начисление',
  admin_debit: 'Списание',
  rating_purchase: 'Покупка рейтинга',
  executor_payout: 'Выплата исполнителю',
  withdraw_hold: 'Вывод на проверке',
  withdraw_paid: 'Вывод выплачен',
  withdraw_cancelled: 'Вывод отменён',
};

export function ProfilePage({ refreshKey }: { refreshKey: number }) {
  const [profile, setProfile] = useState<Profile | null>(null);
  const [txs, setTxs] = useState<Transaction[]>([]);
  const [loading, setLoading] = useState(true);
  const [depositOpen, setDepositOpen] = useState(false);
  const [amount, setAmount] = useState('10');
  const [busy, setBusy] = useState(false);

  const tgData = tgUser();
  const name =
    [tgData?.first_name, tgData?.last_name].filter(Boolean).join(' ') ||
    profile?.first_name ||
    'Покупатель';
  const avatar = tgData?.photo_url ?? null;

  const load = useCallback(async () => {
    setLoading(true);
    try {
      const [p, t] = await Promise.all([api.profile(), api.transactions()]);
      setProfile(p);
      setTxs(t.transactions);
    } catch (e) {
      showToast(e instanceof Error ? e.message : 'профиль не загрузился', 'err');
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    load();
  }, [load, refreshKey]);

  const makeDeposit = async () => {
    setBusy(true);
    try {
      const { pay_url } = await api.deposit(amount);
      hapticNotify('success');
      openPayLink(pay_url);
      setDepositOpen(false);
    } catch (e) {
      showToast(e instanceof Error ? e.message : 'счёт не создался', 'err');
      hapticNotify('error');
    } finally {
      setBusy(false);
    }
  };

  // Лоадер только при первой загрузке: повторный load() не должен размонтировать
  // страницу — иначе шторки и админ-панель теряют своё состояние.
  if (loading && !profile) return <WaveLoader label="Открываем профиль" />;

  return (
    <div className="px-4">
      <header className="mb-5 pt-2">
        <h1 className="text-[28px] font-extrabold tracking-tight text-crisp">Профиль</h1>
      </header>

      {/* шапка: аватар + имя */}
      <div className="mb-5 flex items-center gap-4">
        {avatar ? (
          <img
            src={avatar}
            alt=""
            className="h-[68px] w-[68px] rounded-[22px] border border-white/15 object-cover shadow-glass"
          />
        ) : (
          <div className="glass-card flex h-[68px] w-[68px] items-center justify-center text-[26px] font-bold">
            <span className="aurora-gradient-text relative">{name.charAt(0).toUpperCase()}</span>
          </div>
        )}
        <div className="min-w-0">
          <div className="truncate text-[19px] font-semibold text-crisp">{name}</div>
          {profile?.username && (
            <div className="text-[13px] text-crisp-dim">@{profile.username}</div>
          )}
          <div className="mt-1 inline-flex items-center gap-1 rounded-full border border-emerald-400/25 bg-emerald-400/10 px-2 py-0.5 text-[10px] text-emerald-300">
            <span className="h-1.5 w-1.5 rounded-full bg-emerald-400" />
            аккаунт активен
          </div>
        </div>
      </div>

      {/* баланс — стеклянная карта с ауророй */}
      <GlassCard className="mb-5 overflow-hidden p-5">
        <div
          className="pointer-events-none absolute -right-16 -top-16 h-44 w-44 rounded-full opacity-50"
          style={{ background: 'radial-gradient(circle, rgba(139,92,246,0.55), transparent 65%)' }}
        />
        <div
          className="pointer-events-none absolute -bottom-20 -left-10 h-40 w-40 rounded-full opacity-40"
          style={{ background: 'radial-gradient(circle, rgba(236,72,153,0.5), transparent 65%)' }}
        />
        <div className="relative">
          <div className="mb-1 text-[11px] font-semibold uppercase tracking-[0.16em] text-crisp-faint">
            Баланс
          </div>
          <div className="shimmer-text mb-4 font-mono text-[32px] font-bold leading-none">
            {profile ? fmtMoney(profile.balance_buyer) : '—'}
          </div>
          <Button className="!h-9 !px-4 !text-[13px]" onClick={() => setDepositOpen(true)}>
            Пополнить
          </Button>
        </div>
      </GlassCard>

      {/* история операций */}
      <div className="mb-4">
        <div className="mb-2 text-[11px] font-semibold uppercase tracking-[0.14em] text-crisp-faint">
          История операций
        </div>
        {txs.length === 0 ? (
          <div className="glass rounded-2xl px-4 py-6 text-center text-[13px] text-crisp-faint">
            Операций пока не было
          </div>
        ) : (
          <div className="space-y-2">
            {txs.map((t) => {
              const amt = parseFloat(t.amount);
              const positive = amt > 0;
              return (
                <div
                  key={t.id}
                  className="glass flex items-center justify-between rounded-2xl px-4 py-3"
                >
                  <div>
                    <div className="text-[14px] text-crisp-soft">
                      {TX_LABELS[t.type] ?? t.type}
                    </div>
                    <div className="text-[11px] text-crisp-faint">{fmtDate(t.created_at)}</div>
                  </div>
                  <span
                    className={`font-mono text-[14px] tabular-nums ${positive ? 'text-emerald-400' : 'text-crisp-dim'}`}
                  >
                    {positive ? '+' : ''}
                    {amt.toFixed(2)}
                  </span>
                </div>
              );
            })}
          </div>
        )}
      </div>

      {profile?.is_admin && <AdminSection onUnlocked={() => load()} />}

      {/* шторка пополнения — портал в body, чтобы fixed не зависел от fade-up */}
      {depositOpen && createPortal(
        <div
          className="fixed inset-0 z-50 flex items-end"
          style={{ background: 'rgba(7,3,18,0.6)', backdropFilter: 'blur(8px)' }}
          onClick={() => setDepositOpen(false)}
        >
          <div
            className="sheet-up w-full rounded-t-[28px] border-t border-white/15 p-5 pb-8"
            style={{ background: 'rgba(20,11,36,0.85)', backdropFilter: 'blur(28px) saturate(1.6)' }}
            onClick={(e) => e.stopPropagation()}
          >
            <div className="mx-auto mb-4 h-1 w-10 rounded-full bg-white/20" />
            <div className="mb-4 text-[16px] font-semibold text-crisp">Пополнить баланс</div>

            <div className="mb-4 grid grid-cols-5 gap-2">
              {DEPOSIT_PRESETS.map((v) => (
                <button
                  key={v}
                  className={`h-11 rounded-2xl border text-[14px] font-medium transition-all active:scale-95 ${
                    amount === v
                      ? 'aurora-gradient border-transparent text-white shadow-aurora-soft'
                      : 'border-white/10 bg-white/[0.06] text-crisp-soft'
                  }`}
                  onClick={() => setAmount(v)}
                >
                  {v}
                </button>
              ))}
            </div>

            <input
              type="number"
              min="1"
              value={amount}
              onChange={(e) => setAmount(e.target.value)}
              className="mb-4 h-12 w-full rounded-2xl border border-white/10 bg-white/[0.06] px-4 text-center font-mono text-[17px] text-crisp focus:border-aurora-violet/50 focus:outline-none"
              placeholder="Своя сумма"
            />

            <Button className="w-full" loading={busy} onClick={makeDeposit}>
              Создать счёт в CryptoBot
            </Button>
          </div>
        </div>,
        document.body,
      )}
    </div>
  );
}