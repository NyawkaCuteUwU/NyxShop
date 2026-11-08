import { useEffect, useState } from 'react';
import { hapticSelect } from '../../lib/telegram';

/**
 * Раскрывающийся поиск (скилл Expanding Search):
 * в покое — только иконка, по фокусу расползается на всю ширину.
 */
export function ExpandingSearch({
  value,
  onChange,
  placeholder = 'Найти…',
}: {
  value: string;
  onChange: (v: string) => void;
  placeholder?: string;
}) {
  const [expanded, setExpanded] = useState(false);

  useEffect(() => {
    if (value) setExpanded(true);
  }, [value]);

  return (
    <div
      className={`search-pill glass ${expanded ? 'expanded' : ''} flex h-11 items-center rounded-full`}
    >
      <button
        className="flex h-11 w-14 shrink-0 items-center justify-center text-crisp-faint"
        onClick={() => setExpanded((v) => !v)}
        onPointerDown={() => hapticSelect()}
        aria-label="Поиск"
      >
        <svg width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round">
          <circle cx="11" cy="11" r="7" />
          <path d="m20 20-3.5-3.5" />
        </svg>
      </button>
      <input
        value={value}
        onChange={(e) => onChange(e.target.value)}
        onFocus={() => setExpanded(true)}
        onBlur={() => !value && setExpanded(false)}
        placeholder={placeholder}
        className="h-full min-w-0 flex-1 bg-transparent pr-4 text-[15px] text-crisp placeholder:text-crisp-faint focus:outline-none"
      />
    </div>
  );
}