import type { TranslateFn } from './i18n/core.ts';
import type { Locale, UiLocalGatewayState } from './types.ts';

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

/** What is said beside the button that installs the gateway: the button shows only a spinner while it works. */
export function localGatewayText(
  gateway: UiLocalGatewayState,
  t: TranslateFn,
  missing: 'app.gateway.missing' | 'settings.general.gatewayMissing',
): string {
  if (gateway.status === 'installing') return t('app.gateway.installing');
  if (gateway.status === 'install_failed') {
    return t('app.gateway.installFailed', { error: gateway.error ?? t('app.gateway.retryHint') });
  }
  return t(missing);
}

export function installGatewayLabel(gateway: UiLocalGatewayState, t: TranslateFn): string {
  return t(gateway.status === 'install_failed' ? 'app.gateway.reinstall' : 'app.gateway.install');
}

/** RFC 3339, where a missing zone means UTC, or a Unix time in seconds or milliseconds. */
export function parseMoment(raw: string): number | null {
  if (/^\d+$/.test(raw)) {
    const n = Number(raw);
    return n > 10_000_000_000 ? n : n * 1000;
  }
  const parts = /^(\d{4}-\d{2}-\d{2})[Tt ](\d{2}:\d{2}(?::\d{2}(?:\.\d+)?)?)(?:[Zz]|([+-]\d{2}):?(\d{2}))?$/.exec(raw);
  if (!parts) return null;
  const [, date, time, hours, minutes] = parts;
  const ms = Date.parse(`${date}T${time}${hours ? `${hours}:${minutes}` : 'Z'}`);
  return Number.isNaN(ms) ? null : ms;
}

/** Counts days of the calendar, which a change of the clocks does not stretch. */
const calendarDay = (d: Date) => Date.UTC(d.getFullYear(), d.getMonth(), d.getDate()) / 86_400_000;

/** When a quota resets, as a local clock time that stays true without a timer. `compact_reset_label` in tray.rs says the same. */
export function formatReset(
  resetsAt: string | null | undefined,
  t: TranslateFn,
  locale: Locale,
  now = Date.now(),
): { text: string; left?: string } | null {
  const raw = resetsAt?.trim();
  if (!raw) return null;
  const at = parseMoment(raw);
  if (at === null) return { text: raw };
  const d = new Date(at);
  // A number too large for a date says nothing.
  if (at <= now || Number.isNaN(d.getTime())) return null;

  const daysAhead = calendarDay(d) - calendarDay(new Date(now));
  const pad = (v: number) => String(v).padStart(2, '0');
  const time = `${pad(d.getHours())}:${pad(d.getMinutes())}`;
  const text =
    at - now > 86_400_000 || daysAhead > 1
      ? t('comp.quota.resetsOn', {
          month: locale === 'zh-CN' ? d.getMonth() + 1 : d.toLocaleString('en-US', { month: 'short' }),
          day: d.getDate(),
          time,
        })
      : daysAhead === 0
        ? t('comp.quota.resetsToday', { time })
        : t('comp.quota.resetsTomorrow', { time });

  const minutes = Math.max(1, Math.floor((at - now) / 60_000));
  const days = Math.floor(minutes / 1440);
  const hours = Math.floor(minutes / 60) % 24;
  const duration = [
    days > 0 ? t('comp.quota.days', { count: days }) : '',
    hours > 0 ? t('comp.quota.hours', { count: hours }) : '',
    minutes % 60 > 0 ? t('comp.quota.minutes', { count: minutes % 60 }) : '',
  ]
    .filter(Boolean)
    .join(locale === 'zh-CN' ? '' : ' ');
  return { text, left: t('comp.quota.left', { duration }) };
}
