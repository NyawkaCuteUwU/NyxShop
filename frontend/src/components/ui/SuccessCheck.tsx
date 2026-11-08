import { useEffect, useState } from 'react';

/** Кольцо с галочкой, рисующиеся сами (скилл Success Check). */
export function SuccessCheck({ size = 56 }: { size?: number }) {
  const [done, setDone] = useState(false);
  useEffect(() => {
    const t = requestAnimationFrame(() => setDone(true));
    return () => cancelAnimationFrame(t);
  }, []);

  return (
    <svg
      className={`check ${done ? 'done' : ''}`}
      width={size}
      height={size}
      viewBox="0 0 52 52"
    >
      <circle className="check-ring" cx="26" cy="26" r="24" />
      <path className="check-tick" d="M14 27l8 8 16-17" />
    </svg>
  );
}
