import { HTMLAttributes, useRef } from 'react';

interface Props extends HTMLAttributes<HTMLDivElement> {
  children: React.ReactNode;
  /** мягкий свет и блик на рамке следуют за курсором/пальцем */
  spotlight?: boolean;
}

/** Матовое стекло поверх космоса: блик сверху, мягкая тень снизу. */
export function GlassCard({ className = '', children, spotlight = false, ...rest }: Props) {
  const ref = useRef<HTMLDivElement>(null);

  const onMove = (e: React.PointerEvent) => {
    const el = ref.current;
    if (!el) return;
    const r = el.getBoundingClientRect();
    el.style.setProperty('--mx', `${e.clientX - r.left}px`);
    el.style.setProperty('--my', `${e.clientY - r.top}px`);
  };

  return (
    <div
      ref={ref}
      className={`glass-card ${spotlight ? 'spotlight-card' : ''} ${className}`}
      onPointerMove={spotlight ? onMove : undefined}
      {...rest}
    >
      {spotlight && <span className="spotlight-glow" aria-hidden="true" />}
      {spotlight && <span className="spotlight-border" aria-hidden="true" />}
      {children}
    </div>
  );
}