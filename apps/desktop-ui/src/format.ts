import type { Locale } from './types';

const NUMBER_FORMATTERS: Record<Locale, Intl.NumberFormat> = {
  'zh-CN': new Intl.NumberFormat('zh-CN'),
  'en-US': new Intl.NumberFormat('en-US'),
};

const CLOCK_FORMATTERS: Record<Locale, Intl.DateTimeFormat> = {
  'zh-CN': new Intl.DateTimeFormat('zh-CN', {
    hour: '2-digit',
    minute: '2-digit',
    second: '2-digit',
    hour12: false,
  }),
  'en-US': new Intl.DateTimeFormat('en-US', {
    hour: '2-digit',
    minute: '2-digit',
    second: '2-digit',
    hour12: false,
  }),
};

const SHORT_DATE_FORMATTERS: Record<Locale, Intl.DateTimeFormat> = {
  'zh-CN': new Intl.DateTimeFormat('zh-CN', {
    month: 'numeric',
    day: 'numeric',
  }),
  'en-US': new Intl.DateTimeFormat('en-US', {
    month: 'numeric',
    day: 'numeric',
  }),
};

export function formatCount(n: number, locale: Locale = 'zh-CN'): string {
  return (NUMBER_FORMATTERS[locale] ?? NUMBER_FORMATTERS['en-US']).format(n);
}

export function formatTokens(n: number | null | undefined, mDecimals = 2): string {
  if (n == null || n === 0) return '0';
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(mDecimals)}M`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}K`;
  return String(n);
}

export function formatContext(n: number): string {
  if (n >= 1_000_000) {
    const m = n / 1_000_000;
    return `${Number.isInteger(m) ? m : m.toFixed(1)}M`;
  }
  return `${Math.round(n / 1_000)}K`;
}

export function formatDuration(ms: number | null | undefined): string {
  if (ms == null) return '—';
  if (ms >= 10_000) return `${(ms / 1000).toFixed(1)}s`;
  if (ms >= 1_000) return `${(ms / 1000).toFixed(2)}s`;
  return `${ms}ms`;
}

export function formatClock(ms: number, locale?: Locale): string {
  if (!ms) return '—';
  const d = new Date(ms);
  if (locale) {
    return (CLOCK_FORMATTERS[locale] ?? CLOCK_FORMATTERS['en-US']).format(d);
  }
  const pad = (v: number) => String(v).padStart(2, '0');
  return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

export function formatBucketDate(ms: number, range: string, locale: Locale = 'zh-CN'): string {
  const d = new Date(ms);
  if (range === 'today') {
    return `${String(d.getHours()).padStart(2, '0')}:00`;
  }
  return (SHORT_DATE_FORMATTERS[locale] ?? SHORT_DATE_FORMATTERS['en-US']).format(d);
}

export function formatUsd(v: number, zero = '—'): string {
  if (v <= 0) return zero;
  if (v < 0.01) return `$${v.toFixed(4)}`;
  return `$${v.toFixed(2)}`;
}

export function formatTps(tps: number | null | undefined): string {
  if (tps == null || tps <= 0) return '—';
  return tps >= 100 ? `${Math.round(tps)} tok/s` : `${tps.toFixed(1)} tok/s`;
}
