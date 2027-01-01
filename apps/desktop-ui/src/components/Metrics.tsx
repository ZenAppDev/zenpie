import type { ReactNode } from 'react';
import type { LucideIcon } from 'lucide-react';

export function Metrics({ children }: { children: ReactNode }) {
  return (
    <dl className="grid grid-cols-4 divide-x border-b pt-2 pb-5 tabular-nums">
      {children}
    </dl>
  );
}

export function Metric({
  icon: Icon,
  label,
  value,
  active,
  children,
}: {
  icon: LucideIcon;
  label: string;
  value: string;
  active?: boolean;
  children?: ReactNode;
}) {
  // Keep the locale's spacing between the measurement and its unit.
  const [, number, unit] = /^(\d+(?:[.,]\d+)*[KM]?)(.*)$/.exec(value) ?? ['', value, ''];
  return (
    <div className="min-w-0 px-4 first:pl-0 last:pr-0">
      <dt className="flex items-center gap-1.5 text-[12px] font-medium text-muted-foreground">
        <Icon className={active ? 'size-3.5 text-success' : 'size-3.5'} strokeWidth={1.75} aria-hidden />
        {label}
      </dt>
      <dd className="mt-1.5 break-words">
        <span className="text-[26px] leading-[1.15] font-semibold tracking-tight">
          {number}
          {unit && <span className="ml-0.5 text-[14px] font-medium tracking-normal text-muted-foreground">{unit}</span>}
        </span>
      </dd>
      {children && (
        <dd className="mt-1.5 flex flex-wrap gap-x-2 text-[12px] text-muted-foreground">{children}</dd>
      )}
    </div>
  );
}
