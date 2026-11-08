import { useEffect, useState } from 'react';

interface ToastState {
  message: string;
  kind: 'ok' | 'err';
}

let push: ((msg: string, kind: 'ok' | 'err') => void) | null = null;

/** Глобальный вызов: showToast('Готово'), showToast('Ошибка', 'err') */
export function showToast(message: string, kind: 'ok' | 'err' = 'ok') {
  push?.(message, kind);
}

/** Тост с перелётом (скилл Toast Overshoot). Рендерить один раз в App. */
export function ToastHost() {
  const [state, setState] = useState<ToastState | null>(null);
  const [visible, setVisible] = useState(false);

  useEffect(() => {
    push = (message, kind) => {
      setState({ message, kind });
      setVisible(true);
      window.clearTimeout((push as any)?._timer);
      (push as any)._timer = window.setTimeout(() => setVisible(false), 2400);
    };
    return () => {
      push = null;
    };
  }, []);

  if (!state) return null;

  return (
    <div
      className={`toast ${visible ? 'show' : ''} rounded-2xl border px-5 py-3 text-[14px] font-medium ${
        state.kind === 'ok'
          ? 'border-emerald-400/30 text-emerald-300'
          : 'border-rose-400/40 text-rose-300'
      }`}
      style={{
        background: 'rgba(20,11,36,0.8)',
        backdropFilter: 'blur(20px) saturate(1.6)',
      }}
    >
      {state.message}
    </div>
  );
}