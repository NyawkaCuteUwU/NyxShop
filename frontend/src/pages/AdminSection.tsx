import { useState } from 'react';
import { api, AdminStats, fmtMoney } from '../lib/api';
import { Button } from '../components/ui/Button';
import { showToast } from '../components/ui/Toast';
import { hapticNotify } from '../lib/telegram';

/**
 * Вход в админку: ADMIN_IDS уже проверен на бэке, здесь второй фактор — пароль.
 *
 * Пароль держится в состоянии, а не в sessionStorage: сервер требует его на
 * каждый запрос к статистике, и класть его в хранилище браузера незачем.
 */
export function AdminSection({ onUnlocked }: { onUnlocked: () => void }) {
  const [password, setPassword] = useState('');
  // Пароль, подтверждённый сервером. Отделён от черновика ввода: пока идёт
  // ввод, форма входа не должна исчезать.
  const [authed, setAuthed] = useState('');
  const [shake, setShake] = useState(false);
  const [busy, setBusy] = useState(false);
  const [stats, setStats] = useState<AdminStats | null>(null);

  const unlocked = authed !== '';

  const submit = async () => {
    setBusy(true);
    try {
      await api.adminAuth(password);
      hapticNotify('success');
      showToast('Доступ открыт');
      const res = await api.adminStats(password);
      setStats(res.stats);
      setAuthed(password);
      setPassword('');
      onUnlocked();
    } catch (e) {
      hapticNotify('error');
      // Error Shake (скилл): дрожь ввода и красная рамка
      setShake(true);
      setTimeout(() => setShake(false), 500);
      showToast(e instanceof Error ? e.message : 'не пустило', 'err');
      setPassword('');
    } finally {
      setBusy(false);
    }
  };

  const loadStats = async () => {
    try {
      const res = await api.adminStats(authed);
      setStats(res.stats);
    } catch {
      setAuthed('');
      setStats(null);
    }
  };

  if (!unlocked) {
    return (
      <div className="glass-card p-4">
        <div className="relative">
          <div className="mb-3 flex items-center gap-2 text-[14px] font-medium text-crisp-soft">
            <span className="aurora-gradient h-2 w-2 rounded-full" />
            Админ-панель
          </div>
          <input
            type="password"
            value={password}
            onChange={(e) => setPassword(e.target.value)}
            onKeyDown={(e) => e.key === 'Enter' && submit()}
            placeholder="Пароль доступа"
            className={`mb-3 h-11 w-full rounded-2xl border bg-white/[0.06] px-4 text-[15px] text-crisp transition-colors focus:outline-none ${
              shake
                ? 'shake border-rose-400/60'
                : 'border-white/10 focus:border-aurora-violet/50'
            }`}
            autoComplete="off"
          />
          <Button className="w-full" loading={busy} onClick={submit}>
            Войти
          </Button>
        </div>
      </div>
    );
  }

  return (
    <div className="glass-card border-aurora-violet/30 p-4">
      <div className="relative">
        <div className="mb-3 flex items-center justify-between">
          <div className="flex items-center gap-2 text-[14px] font-medium text-crisp-soft">
            <span className="aurora-gradient h-2 w-2 rounded-full" />
            Админ-панель
          </div>
          <button
            className="text-[12px] text-aurora-light"
            onClick={() => {
              setAuthed('');
              setPassword('');
              setStats(null);
            }}
          >
            Выйти
          </button>
        </div>

        {stats ? (
          <div className="grid grid-cols-2 gap-2">
            <Stat label="Заказов всего" value={String(stats.total_orders)} />
            <Stat label="Завершено" value={String(stats.completed_orders)} />
            <Stat label="Оборот" value={fmtMoney(stats.total_revenue)} />
            <Stat label="Активных" value={String(stats.active_orders)} />
            <Stat label="Пользователей" value={String(stats.total_users)} />
            <Stat
              label="Размер БД"
              value={`${(stats.db_size_bytes / 1024 / 1024).toFixed(1)} МБ`}
            />
          </div>
        ) : (
          <Button variant="outline" className="w-full" onClick={loadStats}>
            Показать статистику
          </Button>
        )}
      </div>
    </div>
  );
}

function Stat({ label, value }: { label: string; value: string }) {
  return (
    <div className="rounded-xl border border-white/[0.07] bg-white/[0.05] px-3 py-2.5">
      <div className="text-[11px] text-crisp-faint">{label}</div>
      <div className="font-mono text-[15px] font-medium text-crisp">{value}</div>
    </div>
  );
}