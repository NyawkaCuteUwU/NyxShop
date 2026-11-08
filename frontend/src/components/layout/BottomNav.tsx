import { useLayoutEffect, useRef, useState } from 'react';
import { hapticTap } from '../../lib/telegram';

export type Tab = 'shop' | 'orders' | 'profile';

const TABS: { id: Tab; label: string; icon: JSX.Element }[] = [
  {
    id: 'shop',
    label: 'Магазин',
    icon: (
      <svg width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round">
        <path d="M6 7h12l1.5 12.5a1.5 1.5 0 0 1-1.5 1.5H6a1.5 1.5 0 0 1-1.5-1.5L6 7z" />
        <path d="M9 10V6a3 3 0 0 1 6 0v4" />
      </svg>
    ),
  },
  {
    id: 'orders',
    label: 'Заказы',
    icon: (
      <svg width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round">
        <path d="M4 5h16v15H4z" />
        <path d="M8 9h8M8 13h8M8 17h5" />
      </svg>
    ),
  },
  {
    id: 'profile',
    label: 'Профиль',
    icon: (
      <svg width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round">
        <circle cx="12" cy="8" r="4" />
        <path d="M4 21c1.5-4 5-6 8-6s6.5 2 8 6" />
      </svg>
    ),
  },
];

interface Props {
  active: Tab;
  onChange: (tab: Tab) => void;
}

/** Плавающий стеклянный таб-бар: активная вкладка — градиентная пилюля. */
export function BottomNav({ active, onChange }: Props) {
  const refs = useRef<Record<Tab, HTMLButtonElement | null>>({
    shop: null,
    orders: null,
    profile: null,
  });
  const [pill, setPill] = useState({ left: 0, width: 0, ready: false });

  const syncPill = (tab: Tab) => {
    const el = refs.current[tab];
    if (el) setPill({ left: el.offsetLeft, width: el.offsetWidth, ready: true });
  };

  useLayoutEffect(() => {
    syncPill(active);
    const onResize = () => syncPill(active);
    window.addEventListener('resize', onResize);
    return () => window.removeEventListener('resize', onResize);
  }, [active]);

  return (
    <nav
      className="fixed inset-x-0 bottom-0 z-40 px-4"
      style={{ paddingBottom: 'calc(env(safe-area-inset-bottom) + 12px)' }}
    >
      <div
        className="relative mx-auto flex max-w-md rounded-[26px] border border-white/[0.12] p-1.5 shadow-tabbar"
        style={{
          background: 'rgba(20, 11, 36, 0.55)',
          backdropFilter: 'blur(28px) saturate(1.7)',
          WebkitBackdropFilter: 'blur(28px) saturate(1.7)',
        }}
      >
        {/* скользящая градиентная пилюля активной вкладки */}
        <span
          className="aurora-gradient pointer-events-none absolute top-1.5 bottom-1.5 rounded-[20px] shadow-aurora-soft transition-all duration-[420ms]"
          style={{
            left: pill.left,
            width: pill.width,
            opacity: pill.ready ? 1 : 0,
            transitionTimingFunction: 'cubic-bezier(0.34, 1.3, 0.5, 1)',
          }}
        />
        {TABS.map((t) => {
          const isActive = t.id === active;
          return (
            <button
              key={t.id}
              ref={(el) => (refs.current[t.id] = el)}
              className="relative flex flex-1 flex-col items-center gap-0.5 rounded-[20px] py-2 text-[11px] font-medium transition-transform active:scale-95"
              onClick={() => {
                if (t.id !== active) hapticTap('light');
                onChange(t.id);
              }}
            >
              <span
                className={`transition-all duration-300 ${isActive ? 'text-white' : 'text-crisp-faint'}`}
              >
                {t.icon}
              </span>
              <span className={isActive ? 'text-white' : 'text-crisp-faint'}>
                {t.label}
              </span>
            </button>
          );
        })}
      </div>
    </nav>
  );
}