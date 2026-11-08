import { HTMLAttributes } from 'react';

interface Props extends HTMLAttributes<HTMLDivElement> {
  children: React.ReactNode;
}

/** Базовая стеклянная карточка. */
export function Card({ className = '', children, ...rest }: Props) {
  return (
    <div
      className={`glass-card rounded-2xl p-4 transition-all duration-200 ${className}`}
      {...rest}
    >
      {children}
    </div>
  );
}