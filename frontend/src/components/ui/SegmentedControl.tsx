import { useLayoutEffect, useRef, useState } from 'react';
import { hapticTap } from '../../lib/telegram';

export interface SegItem {
  id: number | null;
  label: string;
}

/** Сегмент-контрол iOS (скилл Tab Pill Glide): градиентная пилюля ездит между пунктами. */
export function SegmentedControl({
  items,
  active,
  onChange,
}: {
  items: SegItem[];
  active: number | null;
  onChange: (id: number | null) => void;
}) {
  const refs = useRef<(HTMLButtonElement | null)[]>([]);
  const [pill, setPill] = useState({ left: 0, width: 0, ready: false });
  const idx = Math.max(0, items.findIndex((i) => i.id === active));

  useLayoutEffect(() => {
    const sync = () => {
      const el = refs.current[idx];
      if (el) setPill({ left: el.offsetLeft, width: el.offsetWidth, ready: true });
    };
    sync();
    window.addEventListener('resize', sync);
    return () => window.removeEventListener('resize', sync);
  }, [idx, items.length]);

  return (
    <div className="seg-scroll">
      <div className="seg glass relative flex rounded-full p-1">
        <span
          className="seg-pill aurora-gradient pointer-events-none absolute top-1 bottom-1 rounded-full"
          style={{ left: pill.left, width: pill.width, opacity: pill.ready ? 1 : 0 }}
          aria-hidden="true"
        />
        {items.map((it, i) => (
          <button
            key={String(it.id)}
            ref={(el) => {
              refs.current[i] = el;
            }}
            className={`relative z-10 h-8 shrink-0 rounded-full px-4 text-[13px] font-medium transition-colors duration-300 ${
              i === idx ? 'text-white' : 'text-crisp-dim'
            }`}
            onClick={() => {
              if (it.id !== active) hapticTap('light');
              onChange(it.id);
            }}
          >
            {it.label}
          </button>
        ))}
      </div>
    </div>
  );
}