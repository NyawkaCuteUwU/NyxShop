interface Props {
  className?: string;
  /** высота в px */
  h?: number;
}

export function Skeleton({ className = '', h = 48 }: Props) {
  return <div className={`skeleton ${className}`} style={{ height: h }} />;
}

export function ProductSkeleton() {
  return (
    <div className="glass-card p-4">
      <div className="relative">
        <Skeleton h={20} className="mb-2 w-2/3" />
        <Skeleton h={14} className="mb-4 w-full" />
        <div className="flex items-center justify-between">
          <Skeleton h={18} className="w-24" />
          <Skeleton h={36} className="w-20" />
        </div>
      </div>
    </div>
  );
}