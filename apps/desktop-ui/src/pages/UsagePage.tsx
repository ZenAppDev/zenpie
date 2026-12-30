import { useEffect, useMemo, useState } from 'react';
import { RefreshCwIcon, Trash2Icon } from 'lucide-react';
import { Button } from '@/components/panelui/button';
import { AgentPic, BrandLogo } from '../art';
import { Notice, QuotaBar, Seg, Sub } from '../components/shared';
import { formatBucketDate, formatCount, formatDuration, formatTokens, formatTps, formatUsd } from '../format';
import { useI18n } from '../i18n';
import type { Locale, UiSnapshot, UiUsageBucket, UiUsagePoint } from '../types';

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

type UsageRange = 'today' | '7d' | '30d' | 'all';
type ChartMetric = 'tokens' | 'requests' | 'cost';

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
function buildChartSlots(points: UiUsagePoint[], range: UsageRange, locale: Locale): ChartSlot[] {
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
    const anchor = points.length > 0 ? new Date(points[points.length - 1]!.bucketStartMs) : new Date();
    const endDay = new Date(anchor.getFullYear(), anchor.getMonth(), anchor.getDate(), 0, 0, 0, 0).getTime();
    const dayKey = (ms: number) => {
      const d = new Date(ms);
      return `${d.getFullYear()}-${d.getMonth() + 1}-${d.getDate()}`;
    };
    const byDay = new Map<string, UiUsagePoint>();
    for (const p of points) {
      const k = dayKey(p.bucketStartMs);
      byDay.set(k, mergeUsagePoint(byDay.get(k), p));
    }
    return Array.from({ length: days }, (_, idx) => {
      const ms = endDay - (days - 1 - idx) * 86_400_000;
      const k = dayKey(ms);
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
    showTick: total <= 7 || idx === 0 || idx === total - 1 || idx % stride === 0,
    point: p,
  }));
}

function TrendChart({
  points,
  range,
  metric,
}: {
  points: UiUsagePoint[];
  range: UsageRange;
  metric: ChartMetric;
}) {
  const { locale, t, plural } = useI18n();
  const [hovered, setHovered] = useState<number | null>(null);
  const slots = useMemo(() => buildChartSlots(points, range, locale), [points, range, locale]);

  const hasData = points.some((p) => p.requests > 0 || p.totalTokens > 0 || p.billedCostUsd > 0);
  if (!hasData || slots.length === 0) {
    return (
      <p className="rounded-xl border border-dashed py-8 text-center text-[13px] text-muted-foreground">
        {t('usage.chart.empty')}
      </p>
    );
  }

  const valOf = (p: UiUsagePoint | null) =>
    !p ? 0 : metric === 'tokens' ? p.totalTokens : metric === 'requests' ? p.requests : p.billedCostUsd;
  const maxVal = Math.max(...slots.map((s) => valOf(s.point)), 1e-6);
  const w = 680;
  const h = 152;
  const padX = 10;
  const padTop = 14;
  const padBottom = 26;
  const chartH = h - padTop - padBottom;
  const step = (w - padX * 2) / slots.length;
  const barW = Math.max(4, Math.min(26, step * 0.62));

  const activeSlot = hovered !== null ? slots[hovered] : null;
  const active = activeSlot?.point ?? null;
  const activeCenterPct = hovered !== null ? ((padX + (hovered + 0.5) * step) / w) * 100 : 50;
  const tooltipAlign =
    activeCenterPct < 24 ? 'left-0 translate-x-0' : activeCenterPct > 76 ? 'right-0 translate-x-0' : '-translate-x-1/2';

  const peakValue =
    metric === 'tokens'
      ? formatTokens(maxVal)
      : metric === 'requests'
        ? plural(Math.round(maxVal), { one: 'usage.unit.reqOne', other: 'usage.unit.reqOther' })
        : formatUsd(maxVal, '$0.00');

  return (
    <div className="relative rounded-xl border p-4">
      <div className="mb-2 flex h-4 items-center justify-between text-[12px] text-muted-foreground tabular-nums">
        {metric === 'tokens' ? (
          <div className="flex items-center gap-3.5">
            <span className="inline-flex items-center gap-1.5">
              <i className="inline-block size-2 rounded-[1px] bg-foreground/25" />
              {t('usage.chart.inputCache')}
            </span>
            <span className="inline-flex items-center gap-1.5">
              <i className="inline-block size-2 rounded-[1px] bg-foreground/85" />
              {t('usage.chart.output')}
            </span>
          </div>
        ) : (
          <span />
        )}
        <span className="font-mono">{t('usage.chart.peak', { value: peakValue })}</span>
      </div>

      <div className="relative">
        {active !== null && activeSlot !== null ? (
          <div
            className={`pointer-events-none absolute top-0 z-10 w-[184px] rounded-lg border bg-popover/95 px-3 py-2 text-[12px] shadow-md backdrop-blur-xs tabular-nums ${tooltipAlign}`}
            style={
              activeCenterPct >= 24 && activeCenterPct <= 76
                ? { left: `${activeCenterPct}%` }
                : undefined
            }
          >
            <div className="mb-1.5 flex items-center justify-between border-b pb-1 font-mono text-[12px] font-medium text-foreground">
              <span>{activeSlot.label}</span>
              <span>{formatUsd(active.billedCostUsd, '$0.00')}</span>
            </div>
            <dl className="space-y-1 text-[12px]">
              <div className="flex justify-between gap-3">
                <dt className="text-muted-foreground">{t('usage.chart.tooltip.input')}</dt>
                <dd className="font-mono text-foreground">{formatTokens(active.inputTokens)}</dd>
              </div>
              <div className="flex justify-between gap-3">
                <dt className="text-muted-foreground">{t('usage.chart.tooltip.output')}</dt>
                <dd className="font-mono text-foreground">{formatTokens(active.outputTokens)}</dd>
              </div>
              <div className="flex justify-between gap-3">
                <dt className="text-muted-foreground">{t('usage.chart.tooltip.requests')}</dt>
                <dd className="font-mono text-foreground">
                  {plural(active.requests, { one: 'usage.unit.reqOne', other: 'usage.unit.reqOther' })}
                  {active.errorRequests > 0 ? (
                    <span className="ml-1 text-destructive">
                      {t('usage.chart.tooltip.failed', { count: active.errorRequests })}
                    </span>
                  ) : null}
                </dd>
              </div>
            </dl>
          </div>
        ) : null}

        <svg
          viewBox={`0 0 ${w} ${h}`}
          className="block h-[152px] w-full overflow-visible"
          role="img"
          aria-label={t('usage.chart.ariaLabel')}
        >
          {[0, 0.5, 1].map((ratio) => {
            const y = padTop + chartH * (1 - ratio);
            return (
              <line
                key={ratio}
                x1={padX}
                x2={w - padX}
                y1={y}
                y2={y}
                stroke="var(--border)"
                strokeDasharray={ratio === 0 ? undefined : '2 3'}
                strokeWidth={1}
              />
            );
          })}
          {slots.map((slot, i) => {
            const p = slot.point;
            const v = valOf(p);
            const barH = v > 0 ? Math.max(3, (v / maxVal) * chartH) : 0;
            const x = padX + i * step + (step - barW) / 2;
            const y = padTop + chartH - barH;
            const hasErr = Boolean(p && p.errorRequests > 0 && metric === 'requests');
            const outShare =
              metric === 'tokens' && p && p.totalTokens > 0 && p.outputTokens > 0
                ? Math.max(3, Math.min(barH, (p.outputTokens / p.totalTokens) * barH))
                : 0;
            const dimmed = hovered !== null && hovered !== i && active !== null;
            return (
              <g
                key={slot.key}
                onMouseEnter={() => setHovered(p ? i : null)}
                onMouseLeave={() => setHovered(null)}
                className="cursor-default"
              >
                <rect x={padX + i * step} y={padTop} width={step} height={chartH} fill="transparent" />
                {barH > 0 ? (
                  metric === 'tokens' && outShare > 0 ? (
                    <>
                      <rect
                        x={x}
                        y={y}
                        width={barW}
                        height={barH}
                        rx={1.5}
                        fill="var(--foreground)"
                        opacity={dimmed ? 0.1 : 0.24}
                      />
                      <rect
                        x={x}
                        y={y}
                        width={barW}
                        height={outShare}
                        rx={1.5}
                        fill="var(--foreground)"
                        opacity={dimmed ? 0.35 : 0.88}
                      />
                    </>
                  ) : (
                    <rect
                      x={x}
                      y={y}
                      width={barW}
                      height={barH}
                      rx={1.5}
                      fill={hasErr ? 'var(--destructive)' : 'var(--foreground)'}
                      opacity={dimmed ? 0.28 : 0.82}
                    />
                  )
                ) : (
                  <rect
                    x={x}
                    y={padTop + chartH - 2}
                    width={barW}
                    height={2}
                    rx={1}
                    fill="var(--foreground)"
                    opacity={0.16}
                  />
                )}
                {slot.showTick ? (
                  <text
                    x={x + barW / 2}
                    y={h - 6}
                    textAnchor={i === 0 ? 'start' : i === slots.length - 1 ? 'end' : 'middle'}
                    fontSize="12"
                    fill="var(--muted-foreground)"
                  >
                    {slot.label}
                  </text>
                ) : null}
              </g>
            );
          })}
        </svg>
      </div>
    </div>
  );
}

const BREAKDOWN_LIMIT = 10;

function BreakdownTable({
  rows,
  kind,
  marks,
}: {
  rows: UiUsageBucket[];
  kind: 'agent' | 'model' | 'provider';
  marks: Record<string, string>;
}) {
  const { locale, t, plural } = useI18n();
  const [expanded, setExpanded] = useState(false);

  if (rows.length === 0) {
    return (
      <p className="rounded-xl border border-dashed py-6 text-center text-[13px] text-muted-foreground">
        {t('usage.table.empty')}
      </p>
    );
  }
  const maxTokens = Math.max(...rows.map((r) => r.totalTokens), 1);
  const shown = expanded || rows.length <= BREAKDOWN_LIMIT ? rows : rows.slice(0, BREAKDOWN_LIMIT);

  return (
    <div className="overflow-x-auto rounded-xl border">
      <div className="min-w-[680px]">
        <div className="grid grid-cols-[minmax(155px,1.25fr)_70px_92px_78px_72px_minmax(150px,1fr)_72px] items-center gap-3 border-b bg-muted/35 px-3.5 py-2 text-[12px] font-medium text-muted-foreground">
          <span>
            {kind === 'agent'
              ? t('usage.table.col.agent')
              : kind === 'model'
                ? t('usage.table.col.model')
                : t('usage.table.col.provider')}
          </span>
          <span className="text-right">{t('usage.table.col.requests')}</span>
          <span className="text-right">{t('usage.table.col.avgSpeed')}</span>
          <span className="text-right">{t('usage.table.col.ttft')}</span>
          <span className="text-right">{t('usage.table.col.cacheHit')}</span>
          <span className="text-right">{t('usage.table.col.tokens')}</span>
          <span className="text-right">{t('usage.table.col.cost')}</span>
        </div>
        <div className="divide-y">
          {shown.map((r) => {
            const pct = Math.max(3, Math.round((r.totalTokens / maxTokens) * 100));
            return (
              <div
                key={r.key}
                className="grid grid-cols-[minmax(155px,1.25fr)_70px_92px_78px_72px_minmax(150px,1fr)_72px] items-center gap-3 px-3.5 py-2.5 text-[13px] tabular-nums"
              >
                <div className="flex min-w-0 items-center gap-2.5">
                  {kind === 'agent' ? (
                    <AgentPic id={r.key} icon={r.icon ?? null} w={20} s="idle" />
                  ) : (
                    <BrandLogo hint={r.key} icon={kind === 'provider' ? r.icon : null} w={17} marks={marks} />
                  )}
                  <div className="min-w-0 flex-1">
                    <div className="truncate font-medium text-foreground" title={r.label}>
                      {r.label}
                    </div>
                    <div className="mt-1 h-1 w-full max-w-[140px] overflow-hidden rounded-[1px] bg-foreground/10">
                      <div className="h-full bg-foreground/65" style={{ width: `${pct}%` }} />
                    </div>
                  </div>
                </div>

                <div className="text-right">
                  <span className="text-foreground">{formatCount(r.requests, locale)}</span>
                  {r.failedRequests > 0 ? (
                    <span className="block text-[12px] text-destructive">
                      {plural(r.failedRequests, {
                        one: 'usage.table.failedOne',
                        other: 'usage.table.failedOther',
                      })}
                    </span>
                  ) : null}
                </div>

                <div className="text-right font-mono text-[12px] text-foreground">
                  {formatTps(r.avgTps)}
                </div>

                <div className="text-right font-mono text-[12px] text-muted-foreground">
                  {formatDuration(r.avgTtftMs)}
                </div>

                <div className="text-right font-mono text-[12px] text-muted-foreground">
                  {r.cacheHitRatePct != null ? `${Math.round(r.cacheHitRatePct)}%` : '—'}
                </div>

                <div className="text-right">
                  <span className="font-medium text-foreground">{formatTokens(r.totalTokens)}</span>
                  <span className="mt-0.5 flex justify-end gap-2 text-[12px] text-muted-foreground">
                    <span>{t('usage.table.input', { tokens: formatTokens(r.inputTokens) })}</span>
                    <span>{t('usage.table.output', { tokens: formatTokens(r.outputTokens) })}</span>
                  </span>
                </div>

                <div className="text-right font-medium text-foreground">{formatUsd(r.billedCostUsd, '$0.00')}</div>
              </div>
            );
          })}
        </div>

        {rows.length > BREAKDOWN_LIMIT ? (
          <div className="flex items-center justify-between border-t bg-muted/20 px-3.5 py-2 text-[12px] text-muted-foreground tabular-nums">
            <span>
              {expanded
                ? t('usage.table.showingAll', { count: rows.length })
                : t('usage.table.showingSome', { shown: BREAKDOWN_LIMIT, total: rows.length })}
            </span>
            <Button
              size="sm"
              variant="ghost"
              data-t="usage-expand-rows"
              className="h-7 px-2 text-[12px]"
              onClick={() => setExpanded((v) => !v)}
            >
              {expanded ? t('usage.action.collapse') : t('usage.table.expandAll', { count: rows.length })}
            </Button>
          </div>
        ) : null}
      </div>
    </div>
  );
}

export function UsagePage({
  snapshot,
  onLoadRange,
  onClearHistory,
  onInstallUsage,
}: {
  snapshot: UiSnapshot;
  onLoadRange: (range: string) => void;
  onClearHistory: () => void;
  onInstallUsage: (pluginId: string | null) => void;
}) {
  const { locale, t, plural } = useI18n();
  const [range, setRange] = useState<UsageRange>('today');
  const [metric, setMetric] = useState<ChartMetric>('tokens');
  const [group, setGroup] = useState<'agent' | 'model' | 'provider'>('agent');
  const [confirmClear, setConfirmClear] = useState(false);

  useEffect(() => {
    onLoadRange(range);
  }, [range, onLoadRange]);

  const summary = snapshot.usageSummary;
  const budget = snapshot.usageBudget;
  const quotedVendors = snapshot.vendors.filter((v) => v.quota !== null);
  const remoteQuotas = snapshot.remoteQuotas ?? [];
  const usageMissing = Boolean(snapshot.usageStatus && !snapshot.usageStatus.available);
  const rows = !summary
    ? []
    : group === 'agent'
      ? summary.byAgent
      : group === 'model'
        ? summary.byModel
        : summary.byProvider;

  return (
    <div className="space-y-4 pt-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <Seg
          label={t('usage.range.label')}
          t="usage-range"
          v={range}
          opts={[
            ['today', t('usage.range.today')],
            ['7d', t('usage.range.7d')],
            ['30d', t('usage.range.30d')],
            ['all', t('usage.range.all')],
          ]}
          on={(v) => setRange(v === '7d' || v === '30d' || v === 'all' ? v : 'today')}
        />
        <div className="flex items-center gap-3 tabular-nums">
          {summary && summary.billedCostUsd > 0 ? (
            <span className="text-[14px] font-semibold text-foreground">
              {formatUsd(summary.billedCostUsd, '$0.00')}
              {budget?.monthlyLimitUsd ? (
                <span className="ml-1.5 text-[12px] font-normal text-muted-foreground">
                  {t('usage.budget.monthly', { amount: formatUsd(budget.monthlyLimitUsd, '$0.00') })}
                </span>
              ) : null}
            </span>
          ) : null}
          <Button
            variant="ghost"
            size="sm"
            data-t="usage-refresh"
            className="-mr-2.5 text-muted-foreground"
            onClick={() => onLoadRange(range)}
          >
            <RefreshCwIcon className="size-3.5" />
            {t('usage.action.refresh')}
          </Button>
        </div>
      </div>

      {usageMissing ? (
        <Notice
          tone="muted"
          action={
            <Button
              size="sm"
              variant="secondary"
              data-t="install-usage"
              onClick={() => onInstallUsage(snapshot.usageStatus?.pluginId ?? null)}
            >
              {snapshot.usageStatus?.pluginId ? t('usage.plugin.install') : t('usage.plugin.manage')}
            </Button>
          }
        >
          {t('usage.plugin.required')}
        </Notice>
      ) : null}

      {quotedVendors.length > 0 || remoteQuotas.length > 0 ? (
        <section className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3">
          {quotedVendors.map((v) => {
            const q = v.quota!;
            const windows = (q.windows ?? []).filter((w) => w.remaining != null);
            return (
              <div key={`${v.plugin}:${v.id}`} className="flex items-start gap-3 rounded-xl border px-3.5 py-3">
                <span className="mt-0.5 shrink-0">
                  <BrandLogo hint={v.name} icon={v.icon} w={19} marks={snapshot.marks} />
                </span>
                <div className="min-w-0 flex-1">
                  <div className="flex items-baseline justify-between gap-2">
                    <span className="truncate text-[13.5px] font-medium">{v.name}</span>
                    {q.plan ? (
                      <span className="shrink-0 text-[12px] text-muted-foreground">{q.plan}</span>
                    ) : null}
                  </div>
                  {windows.length > 1 ? (
                    <div className="mt-2 space-y-1.5 tabular-nums">
                      {windows.map((w) => {
                        const rem = Math.max(0, Math.min(100, Math.round(w.remaining ?? 0)));
                        const low = rem < 20;
                        return (
                          <div key={w.name} className="flex items-center justify-between gap-2 text-[12px]">
                            <span className="truncate text-muted-foreground">
                              {w.name}
                              {w.resetsAt ? <span className="ml-1 text-[12px] opacity-75">{w.resetsAt}</span> : null}
                            </span>
                            <div className="flex shrink-0 items-center gap-2">
                              <span className="h-[5px] w-16 overflow-hidden rounded-[2px] bg-foreground/10">
                                <span
                                  className={`block h-full rounded-[2px] ${low ? 'bg-destructive' : 'bg-foreground/80'}`}
                                  style={{ width: `${Math.max(rem, rem > 0 ? 5 : 0)}%` }}
                                />
                              </span>
                              <span className={`w-9 text-right font-mono text-[12px] ${low ? 'font-semibold text-destructive' : 'text-foreground'}`}>
                                {rem}%
                              </span>
                            </div>
                          </div>
                        );
                      })}
                    </div>
                  ) : q.balanceText && q.remaining == null ? (
                    <div className="mt-1 font-mono text-[15px] font-semibold text-foreground tabular-nums">
                      {q.balanceText}
                    </div>
                  ) : (
                    <div className="mt-1">
                      <QuotaBar quota={q} />
                    </div>
                  )}
                </div>
              </div>
            );
          })}
          {remoteQuotas.map((rq) => {
            const q = rq.quota;
            const windows = (q.windows ?? []).filter((w) => w.remaining != null);
            return (
              <div
                key={`remote:${rq.nodeId}:${rq.plugin}:${rq.id}`}
                className="flex items-start gap-3 rounded-xl border px-3.5 py-3"
              >
                <span className="mt-0.5 shrink-0">
                  <BrandLogo hint={rq.name} icon={rq.icon} w={19} marks={snapshot.marks} />
                </span>
                <div className="min-w-0 flex-1">
                  <div className="flex items-baseline justify-between gap-2">
                    <div className="flex min-w-0 items-center gap-1.5">
                      <span className="truncate text-[13.5px] font-medium">{rq.name}</span>
                      <span className="shrink-0 rounded-sm bg-secondary px-1.5 py-0.5 text-[12px] text-muted-foreground">
                        {rq.nodeName}
                      </span>
                    </div>
                    {q.plan ? (
                      <span className="shrink-0 text-[12px] text-muted-foreground">{q.plan}</span>
                    ) : null}
                  </div>
                  {windows.length > 1 ? (
                    <div className="mt-2 space-y-1.5 tabular-nums">
                      {windows.map((w) => {
                        const rem = Math.max(0, Math.min(100, Math.round(w.remaining ?? 0)));
                        const low = rem < 20;
                        return (
                          <div key={w.name} className="flex items-center justify-between gap-2 text-[12px]">
                            <span className="truncate text-muted-foreground">
                              {w.name}
                              {w.resetsAt ? <span className="ml-1 text-[12px] opacity-75">{w.resetsAt}</span> : null}
                            </span>
                            <div className="flex shrink-0 items-center gap-2">
                              <span className="h-[5px] w-16 overflow-hidden rounded-[2px] bg-foreground/10">
                                <span
                                  className={`block h-full rounded-[2px] ${low ? 'bg-destructive' : 'bg-foreground/80'}`}
                                  style={{ width: `${Math.max(rem, rem > 0 ? 5 : 0)}%` }}
                                />
                              </span>
                              <span className={`w-9 text-right font-mono text-[12px] ${low ? 'font-semibold text-destructive' : 'text-foreground'}`}>
                                {rem}%
                              </span>
                            </div>
                          </div>
                        );
                      })}
                    </div>
                  ) : q.balanceText && q.remaining == null ? (
                    <div className="mt-1 font-mono text-[15px] font-semibold text-foreground tabular-nums">
                      {q.balanceText}
                    </div>
                  ) : (
                    <div className="mt-1">
                      <QuotaBar quota={q} />
                    </div>
                  )}
                </div>
              </div>
            );
          })}
        </section>
      ) : null}

      <div className="grid grid-cols-2 divide-y rounded-xl border sm:grid-cols-4 sm:divide-x sm:divide-y-0 tabular-nums">
        <div className="min-w-0 px-4 py-3">
          <div className="text-[12px] font-medium text-muted-foreground">{t('usage.kpi.totalTokens')}</div>
          <div className="mt-1 truncate text-[20px] font-semibold tracking-[-0.015em]">
            {summary && summary.requests > 0 ? formatTokens(summary.totalTokens) : '—'}
          </div>
          <div className="mt-1 flex flex-wrap gap-x-3 text-[12px] text-muted-foreground">
            {summary && summary.requests > 0 ? (
              <>
                <span>{t('usage.kpi.input', { tokens: formatTokens(summary.inputTokens) })}</span>
                <span>{t('usage.kpi.output', { tokens: formatTokens(summary.outputTokens) })}</span>
              </>
            ) : (
              <span>{t('usage.kpi.noUsage')}</span>
            )}
          </div>
        </div>
        <div className="min-w-0 px-4 py-3">
          <div className="text-[12px] font-medium text-muted-foreground">{t('usage.kpi.cacheRead')}</div>
          <div className="mt-1 truncate text-[20px] font-semibold tracking-[-0.015em]">
            {summary && summary.requests > 0 ? formatTokens(summary.cacheReadTokens) : '—'}
          </div>
          <div className="mt-1 flex flex-wrap gap-x-2.5 text-[12px] text-muted-foreground">
            <span>
              {summary?.cacheHitRatePct != null
                ? t('usage.kpi.hitRate', { pct: summary.cacheHitRatePct.toFixed(1) })
                : t('usage.kpi.noData')}
            </span>
            {summary && summary.cacheSavedUsd > 0 ? (
              <span className="text-success">
                {t('usage.kpi.saved', { amount: formatUsd(summary.cacheSavedUsd, '$0.00') })}
              </span>
            ) : null}
          </div>
        </div>
        <div className="min-w-0 px-4 py-3">
          <div className="text-[12px] font-medium text-muted-foreground">{t('usage.kpi.speed')}</div>
          <div className="mt-1 truncate text-[20px] font-semibold tracking-[-0.015em]">
            {formatTps(summary?.outputTps)}
          </div>
          <div className="mt-1 text-[12px] text-muted-foreground">
            {summary?.p50TtftMs != null
              ? t('usage.kpi.ttftP50', { duration: formatDuration(summary.p50TtftMs) })
              : summary?.avgTtftMs != null
                ? t('usage.kpi.ttftAvg', { duration: formatDuration(summary.avgTtftMs) })
                : t('usage.kpi.noLatency')}
          </div>
        </div>
        <div className="min-w-0 px-4 py-3">
          <div className="text-[12px] font-medium text-muted-foreground">{t('usage.kpi.requests')}</div>
          <div className="mt-1 truncate text-[20px] font-semibold tracking-[-0.015em]">
            {summary && summary.requests > 0 ? formatCount(summary.requests, locale) : '—'}
          </div>
          <div className="mt-1 text-[12px] text-muted-foreground">
            {!summary || summary.requests === 0 ? (
              t('usage.kpi.noRequests')
            ) : summary.errorRequests > 0 ? (
              <span className="text-destructive">
                {plural(summary.errorRequests, {
                  one: 'usage.kpi.failedOne',
                  other: 'usage.kpi.failedOther',
                })}
              </span>
            ) : (
              t('usage.kpi.allSucceeded')
            )}
          </div>
        </div>
      </div>

      <section>
        <div className="flex flex-wrap items-center justify-between gap-2 pt-3 pb-2">
          <Sub flush>{t('usage.trend.title')}</Sub>
          <Seg
            label={t('usage.trend.metricLabel')}
            t="usage-metric"
            v={metric}
            opts={[
              ['tokens', t('usage.trend.metric.tokens')],
              ['requests', t('usage.trend.metric.requests')],
              ['cost', t('usage.trend.metric.cost')],
            ]}
            on={(v) => setMetric(v === 'requests' || v === 'cost' ? v : 'tokens')}
          />
        </div>
        <TrendChart points={summary?.timeseries ?? []} range={range} metric={metric} />
      </section>

      <section>
        <div className="flex flex-wrap items-center justify-between gap-2 pt-3 pb-2">
          <Sub flush>{t('usage.breakdown.title')}</Sub>
          <Seg
            label={t('usage.breakdown.groupLabel')}
            t="usage-group"
            v={group}
            opts={[
              ['agent', t('usage.breakdown.byAgent')],
              ['model', t('usage.breakdown.byModel')],
              ['provider', t('usage.breakdown.byProvider')],
            ]}
            on={(v) => setGroup(v === 'model' || v === 'provider' ? v : 'agent')}
          />
        </div>
        <BreakdownTable rows={rows} kind={group} marks={snapshot.marks} />
      </section>

      {summary && summary.requests > 0 ? (
        <section className="flex flex-wrap items-center justify-between gap-3 border-t pt-4">
          <span className="text-[12.5px] text-muted-foreground">
            {snapshot.workspace.active === 'local'
              ? t('usage.clear.hintLocal')
              : t('usage.clear.hintRemote')}
          </span>
          {confirmClear ? (
            <div className="flex items-center gap-2">
              <Button size="sm" variant="ghost" onClick={() => setConfirmClear(false)}>
                {t('usage.clear.cancel')}
              </Button>
              <Button
                size="sm"
                variant="destructive"
                data-t="usage-clear-confirm"
                onClick={() => {
                  onClearHistory();
                  setConfirmClear(false);
                }}
              >
                {t('usage.clear.confirm')}
              </Button>
            </div>
          ) : (
            <Button
              size="sm"
              variant="ghost"
              data-t="usage-clear"
              className="text-muted-foreground hover:text-destructive"
              onClick={() => setConfirmClear(true)}
            >
              <Trash2Icon className="size-3.5" />
              {t('usage.clear.action')}
            </Button>
          )}
        </section>
      ) : null}
    </div>
  );
}
