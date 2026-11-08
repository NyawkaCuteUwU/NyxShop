import { useRef, useState } from 'react';
import { hapticNotify } from '../../lib/telegram';

/**
 * Кнопка копирования с крестфейдом иконок (скилл Copy Button):
 * копия растворяется, зелёная галочка выпрыгивает пружиной.
 */
export function CopyButton({ text, label = 'Копировать' }: { text: string; label?: string }) {
  const [copied, setCopied] = useState(false);
  const timer = useRef<number>();

  const copy = async () => {
    try {
      await navigator.clipboard.writeText(text);
    } catch {
      // clipboard API может быть недоступен в вебвью — fallback
      const ta = document.createElement('textarea');
      ta.value = text;
      document.body.appendChild(ta);
      ta.select();
      document.execCommand('copy');
      ta.remove();
    }
    hapticNotify('success');
    setCopied(true);
    window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => setCopied(false), 1400);
  };

  return (
    <button
      className={`glass inline-flex h-9 items-center gap-2 rounded-xl px-3.5 text-[13px] text-crisp-soft transition-all active:scale-95 ${
        copied ? 'border-emerald-400/40' : ''
      }`}
      onClick={copy}
    >
      <span className="relative inline-block h-4 w-4">
        {/* иконка копирования */}
        <svg
          className="absolute inset-0 transition-all duration-300"
          style={{
            opacity: copied ? 0 : 1,
            transform: copied ? 'scale(0.5)' : 'scale(1)',
            transitionTimingFunction: 'cubic-bezier(0.34, 1.56, 0.64, 1)',
          }}
          width="16" height="16" viewBox="0 0 24 24" fill="none"
          stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"
        >
          <rect x="9" y="9" width="12" height="12" rx="2" />
          <path d="M5 15V5a2 2 0 0 1 2-2h10" />
        </svg>
        {/* зелёная галочка */}
        <svg
          className="absolute inset-0 text-emerald-400"
          style={{
            opacity: copied ? 1 : 0,
            transform: copied ? 'scale(1)' : 'scale(0.5)',
            transitionTimingFunction: 'cubic-bezier(0.34, 1.56, 0.64, 1)',
          }}
          width="16" height="16" viewBox="0 0 24 24" fill="none"
          stroke="currentColor" strokeWidth="2.5" strokeLinecap="round" strokeLinejoin="round"
        >
          <path d="M20 6 9 17l-5-5" />
        </svg>
      </span>
      {copied ? 'Скопировано' : label}
    </button>
  );
}
