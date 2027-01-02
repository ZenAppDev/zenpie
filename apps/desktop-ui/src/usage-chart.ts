import { formatBucketDate } from './format.ts';
import type { Locale, UiUsagePoint, UiUsageSummary } from './types.ts';

export function summaryForRange(summary: UiUsageSummary | null, range: UsageRange) {
  return summary?.range === range ? summary : null;
}

function mergeUsagePoint(prev: UiUsagePoint | undefined, p: UiUsagePoint): UiUsagePoint {
  if (!prev) return { ...p };
  return {
    ...prev,
    requests: prev.requests + p.requests,
    errorRequests: prev.errorRequests + p.errorRequests,
    inputTokens: prev.inputTokens + p.inputTokens,
    outputTokens: prev.outputTokens + p.outputTokens,
    cacheReadTokens: prev.cacheReadTokens + p.cacheReadTokens,
    totalTokens: prev.totalTokens + p.totalTokens,
    billedCostUsd: prev.billedCostUsd + p.billedCostUsd,
  };
}

export type UsageRange = 'today' | '7d' | '30d' | 'all';

interface ChartSlot {
  key: string;
  label: string;
  showTick: boolean;
  point: UiUsagePoint | null;
}

/**
 * Normalize backend buckets onto a complete, uniform timeline so sparse usage
 * never inflates into giant bars and 24h / 30d full load stays evenly rhythmic.
 */
export function buildChartSlots(points: UiUsagePoint[], range: UsageRange, locale: Locale, now = new Date()): ChartSlot[] {
  if (range === 'today') {
    const byHour = new Map<number, UiUsagePoint>();
    for (const p of points) {
      const h = new Date(p.bucketStartMs).getHours();
      byHour.set(h, mergeUsagePoint(byHour.get(h), p));
    }
    return Array.from({ length: 24 }, (_, hour) => {
      const pad = String(hour).padStart(2, '0');
      return {
        key: `h-${hour}`,
        label: `${pad}:00`,
        showTick: hour === 0 || hour === 6 || hour === 12 || hour === 18 || hour === 23,
        point: byHour.get(hour) ?? null,
      };
    });
  }

  if (range === '7d' || range === '30d') {
    const days = range === '7d' ? 7 : 30;
    // Daily buckets use the offset sent with the query. Use calendar dates for
    // tick labels so crossing a DST boundary never repeats or skips a date.
    const dayKey = (ms: number) => Math.floor((ms - now.getTimezoneOffset() * 60_000) / 86_400_000);
    const endDay = dayKey(now.getTime());
    const byDay = new Map<number, UiUsagePoint>();
    for (const p of points) {
      const k = dayKey(p.bucketStartMs);
      byDay.set(k, mergeUsagePoint(byDay.get(k), p));
    }
    return Array.from({ length: days }, (_, idx) => {
      const offset = idx - days + 1;
      const k = endDay + offset;
      const ms = new Date(now.getFullYear(), now.getMonth(), now.getDate() + offset, 12).getTime();
      const showTick = days <= 7 ? true : idx === 0 || idx === days - 1 || idx % 6 === 0;
      return {
        key: `d-${k}`,
        label: formatBucketDate(ms, range, locale),
        showTick,
        point: byDay.get(k) ?? null,
      };
    });
  }

  const total = points.length;
  const stride = Math.max(1, Math.ceil(total / 6));
  return points.map((p, idx) => ({
    key: `a-${p.bucketStartMs}-${idx}`,
    label: formatBucketDate(p.bucketStartMs, 'all', locale),
    showTick: total <= 7 || idx === total - 1 || (idx % stride === 0 && total - 1 - idx >= stride / 2),
    point: p,
  }));
}
