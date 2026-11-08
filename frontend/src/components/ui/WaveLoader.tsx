export function WaveLoader({ label }: { label?: string }) {
  return (
    <div className="flex flex-col items-center gap-3 py-10">
      <div className="dots">
        <span />
        <span />
        <span />
        <span />
      </div>
      {label && <div className="text-[13px] text-crisp-dim">{label}</div>}
    </div>
  );
}
