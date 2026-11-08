import { ButtonHTMLAttributes, forwardRef } from 'react';
import { hapticTap } from '../../lib/telegram';

type Variant = 'primary' | 'ghost' | 'outline' | 'danger';

interface Props extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: Variant;
  loading?: boolean;
}

const styles: Record<Variant, string> = {
  primary:
    'aurora-gradient text-white font-semibold shadow-aurora active:opacity-90',
  ghost: 'bg-white/[0.06] text-crisp-soft border border-white/10 active:bg-white/[0.12]',
  outline:
    'bg-white/[0.04] text-aurora-light border border-aurora-violet/40 active:bg-aurora-violet/15',
  danger:
    'bg-rose-500/[0.08] text-rose-300 border border-rose-400/30 active:bg-rose-500/20',
};

/** Кнопка-iOS: градиентная пилюля, пружинное сжатие, волна от касания. */
export const Button = forwardRef<HTMLButtonElement, Props>(function Button(props, ref) {
  const { variant = 'primary', loading = false, className = '', children, onClick, disabled, ...rest } = props;

  return (
    <button
      ref={ref}
      disabled={disabled || loading}
      className={`ripple-host relative inline-flex h-11 items-center justify-center rounded-2xl px-5 text-[15px] backdrop-blur-md transition-all duration-150
        active:scale-[0.96] disabled:opacity-40 disabled:active:scale-100
        ${styles[variant]} ${className}`}
      onPointerDown={(e) => {
        const host = e.currentTarget;
        const rect = host.getBoundingClientRect();
        const size = Math.max(rect.width, rect.height);
        const dot = document.createElement('span');
        dot.className = 'ripple';
        dot.style.width = dot.style.height = `${size}px`;
        dot.style.left = `${e.clientX - rect.left - size / 2}px`;
        dot.style.top = `${e.clientY - rect.top - size / 2}px`;
        host.appendChild(dot);
        setTimeout(() => dot.remove(), 700);
        hapticTap('light');
      }}
      onClick={onClick}
      {...rest}
    >
      {loading ? (
        <span className="flex items-center gap-2">
          <span
            className="inline-block h-4 w-4 animate-spin rounded-full border-2 border-current border-t-transparent"
            style={{ opacity: 0.7 }}
          />
          <span>Секунду…</span>
        </span>
      ) : (
        children
      )}
    </button>
  );
});