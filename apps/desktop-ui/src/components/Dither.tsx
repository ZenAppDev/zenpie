/* What the product draws in cells: the sign for "wait" and the grain of a place about to take something in. */
import { maskStyle } from '@/components/panelui/toast/dither';

/** Nine cells that light one diagonal after the other. Stands where an icon of the same size would. */
export function Cells({ size = 16, label }: { size?: number; label?: string }) {
  return (
    <span
      role={label ? 'status' : undefined}
      aria-label={label}
      aria-hidden={label ? undefined : true}
      className="inline-grid shrink-0 place-items-center"
      style={{ width: size, height: size }}
    >
      <span className="grid grid-cols-3 gap-px" style={{ width: size * 0.8, height: size * 0.8 }}>
        {Array.from({ length: 9 }, (_, n) => (
          <i key={n} className="cell-wait bg-current" style={{ animationDelay: `${((n % 3) + Math.floor(n / 3)) * 0.11}s` }} />
        ))}
      </span>
    </span>
  );
}

/** One sign and one line in the middle of the place that waits. Comes in late, so a quick answer shows no flash. */
export function Waiting({ label, tall }: { label: string; tall?: boolean }) {
  return (
    <div
      role="status"
      className={`waiting-in grid place-content-center justify-items-center gap-3 text-[13px] text-muted-foreground ${tall ? 'min-h-72' : 'min-h-28'}`}
    >
      <Cells size={20} />
      {label}
    </div>
  );
}

/** A fine grain of cells under a place that is about to take something in. */
export function Grain() {
  return <i aria-hidden className="absolute inset-0 bg-foreground/12" style={maskStyle(2, 2)} />;
}
