import { useEffect, useMemo, useState } from 'react';
import {
  ActivityIcon,
  ChevronLeftIcon,
  ChevronRightIcon,
  GaugeIcon,
  HistoryIcon,
  RefreshCwIcon,
  RotateCcwIcon,
  SearchIcon,
  TimerIcon,
} from 'lucide-react';
import { Button } from '@/components/panelui/button';
import { Input } from '@/components/panelui/input';
import { AgentPic, BrandLogo } from '../art';
import { TraceInspection } from '../components/TraceInspection';
import { Metric, Metrics } from '../components/Metrics';
import { Notice, Pick, Seg } from '../components/shared';
import {
  formatClock,
  formatCount,
  formatContext,
  formatDuration,
  formatTokens,
  formatTps,
  formatUsd,
} from '../format';
import { useI18n } from '../i18n';
import { browserCall, traceTarget } from '../trace-inspection';
import type { UiInFlight, UiSnapshot, UiTraceRow } from '../types';

function contextUsedTokens(trace: UiTraceRow): number {
  const cached = (trace.cacheReadTokens ?? 0) + (trace.cacheWriteTokens ?? 0);
  return Math.max(trace.inputTokens ?? 0, cached);
}

function freshInputTokens(trace: UiTraceRow): number {
  return Math.max(0, contextUsedTokens(trace) - (trace.cacheReadTokens ?? 0) - (trace.cacheWriteTokens ?? 0));
}

function cacheRatePct(trace: UiTraceRow): number | null {
  const read = trace.cacheReadTokens ?? 0;
  const totalPrompt = contextUsedTokens(trace);
  if (totalPrompt <= 0) return null;
  return Math.min(100, Math.round((Math.max(0, read) / totalPrompt) * 100));
}

// Subscription, free and local billing report no billed cost, but the trace still
// carries what the same tokens would list for. Show that as a clearly marked estimate.
function traceCost(trace: UiTraceRow): { usd: number; estimate: boolean } {
  if (trace.billedCostUsd > 0) return { usd: trace.billedCostUsd, estimate: false };
  if (trace.listCostUsd > 0) return { usd: trace.listCostUsd, estimate: true };
  return { usd: 0, estimate: false };
}

function InFlightRow({ item, compact, open, capture, onToggle }: {
  item: UiInFlight;
  compact: boolean;
  open: boolean;
  capture: boolean;
  onToggle: () => void;
}) {
  const { t } = useI18n();
  const isBrowser = item.kind === 'mcp' && item.activeTool?.startsWith('browser.');
  const input = item.inputTokens ?? item.inputTokensEst;
  const phaseLabel = item.phase === 'tool' && item.activeTool ? t('live.inflight.callingTool', { tool: item.activeTool }) : item.phaseText;
  const cachePct =
    item.inputTokens && item.inputTokens > 0 && item.cacheReadTokens && item.cacheReadTokens > 0
      ? Math.min(100, Math.round((item.cacheReadTokens / item.inputTokens) * 100))
      : null;
  return (
    <div>
      <button
        type="button"
        data-t={`inflight:${item.requestId}`}
        aria-expanded={open}
        onClick={onToggle}
        className={`flex w-full flex-wrap items-center justify-between gap-3 px-3.5 text-left hover:bg-accent/40 ${
          compact ? 'min-h-[52px] py-1.5' : 'min-h-[60px] py-2'
        }`}
      >
        <div className="flex min-w-0 flex-1 basis-[320px] items-center gap-3">
          <ChevronRightIcon className={`size-3.5 shrink-0 text-muted-foreground ${open ? 'rotate-90' : ''}`} />
          <span className="grid w-8 shrink-0 place-items-center">
            <AgentPic id={item.canonicalId} icon={item.agentIcon ?? null} w={compact ? 24 : 28} s={item.phase} stage />
          </span>
          <div className="min-w-0">
            <div className="flex flex-wrap items-center gap-2">
              <span className="truncate font-semibold">{item.agentName}</span>
              {item.kind === 'mcp' ? <span className="font-mono text-xs">MCP</span> : null}
              <span
                title={phaseLabel}
                className={`max-w-full truncate rounded-md px-1.5 py-0.5 text-[12px] font-medium ${
                  item.phase === 'routing' ? 'bg-muted text-muted-foreground'
                    : item.phase === 'thinking' ? 'bg-warning/10 text-warning'
                      : item.phase === 'tool' ? 'bg-info/10 text-info' : 'bg-success/10 text-success'
                }`}
              >
                {phaseLabel}
              </span>
              {item.contextWindow ? (
                <span className="font-mono text-[12px] text-muted-foreground tabular-nums">
                  {t('live.inflight.context', { size: formatContext(item.contextWindow) })}
                </span>
              ) : null}
            </div>
            <div className="mt-0.5 flex flex-wrap items-center gap-x-2.5 gap-y-0.5 text-[12.5px] text-muted-foreground">
              {item.model && !isBrowser ? <span className="truncate font-mono text-[12px] text-foreground/85" title={item.model}>{item.model}</span> : null}
              {item.provider ? <span className="truncate">{item.provider}</span> : null}
              {input != null ? (
                <span className="font-mono text-[12px] text-muted-foreground tabular-nums">
                  {isBrowser ? t('live.browser.liveArgs', { tokens: formatTokens(input) }) : t('live.inflight.input', { tokens: `${item.inputTokens == null ? '≈ ' : ''}${formatTokens(input)}` })}
                  {cachePct != null ? ` · ${t('live.inflight.cache', { pct: cachePct })}` : ''}
                </span>
              ) : null}
            </div>
          </div>
        </div>

        <div className={isBrowser ? 'text-right tabular-nums' : 'grid shrink-0 grid-cols-[72px_90px_62px_56px] gap-x-4 text-right tabular-nums'}>
          {!isBrowser ? (
            <>
              <div>
                <div className="text-[12px] text-muted-foreground">{t('live.metric.ttft')}</div>
                <div className="text-[13px] font-medium text-foreground">
                  {item.ttftMs != null ? formatDuration(item.ttftMs) : t('live.inflight.waiting')}
                </div>
              </div>
              <div>
                <div className="text-[12px] text-muted-foreground">{t('live.metric.speed')}</div>
                <div className="text-[13px] font-medium text-foreground">{formatTps(item.liveTps)}</div>
              </div>
              <div>
                <div className="text-[12px] text-muted-foreground">{t('live.inflight.output')}</div>
                <div className="text-[13px] font-medium text-foreground">
                  {item.outputTokensEst != null ? `≈ ${formatTokens(item.outputTokensEst)}` : '—'}
                </div>
              </div>
            </>
          ) : null}
          <div>
            <div className="text-[12px] text-muted-foreground">{t('live.inflight.elapsed')}</div>
            <div className="text-[13px] font-semibold text-foreground">{item.elapsedSecs}s</div>
          </div>
        </div>
      </button>
      {open ? (
        <div className="px-4 pb-3">
          <div className="selectable mb-2 break-all font-mono text-xs text-muted-foreground">{item.requestId}</div>
          <TraceInspection key={String(capture)} requestId={item.requestId} live capture={capture} />
        </div>
      ) : null}
    </div>
  );
}

const TRACE_COLS =
  'grid-cols-[70px_minmax(164px,1.35fr)_minmax(96px,0.72fr)_minmax(154px,1.1fr)_minmax(100px,0.8fr)_82px]';

function TraceItem({
  trace,
  marks,
  capture,
  open,
  onToggle,
}: {
  trace: UiTraceRow;
  capture: boolean;
  marks: Record<string, string>;
  open: boolean;
  onToggle: () => void;
}) {
  const { locale, t, plural } = useI18n();
  const tokenCount = (n: number | null) => n == null ? '—' : formatCount(n, locale);
  const target = traceTarget(trace);
  const hasUsage = trace.inputTokens != null || trace.outputTokens != null;
  const call = !hasUsage && browserCall(trace);
  const failed = trace.status >= 400 || Boolean(trace.errorSummary);
  const rerouted = trace.hopsCount > 1;
  const cachePct = cacheRatePct(trace);
  const cost = traceCost(trace);
  const costText = cost.estimate ? `≈ ${formatUsd(cost.usd)}` : formatUsd(cost.usd);
  const ctxUsed = contextUsedTokens(trace);
  const freshInput = freshInputTokens(trace);
  const nonCachedInput = Math.max(0, ctxUsed - (trace.cacheReadTokens ?? 0));
  const ctxPct =
    trace.contextWindow && trace.contextWindow > 0 && ctxUsed > 0
      ? Math.min(100, Math.round((ctxUsed / trace.contextWindow) * 100))
      : null;

  return (
    <div>
      <button
        type="button"
        data-t={`trace:${trace.requestId}`}
        aria-expanded={open}
        className={`grid w-full ${TRACE_COLS} min-h-[52px] items-center gap-x-2 px-3 py-2 @min-[800px]:gap-x-3 @min-[800px]:px-3.5 text-left leading-[1.35] transition-colors ${
          failed
            ? 'bg-destructive/5 hover:bg-destructive/10'
            : open ? 'bg-accent/65' : 'hover:bg-accent/40'
        }`}
        onClick={onToggle}
      >
        <span className="flex items-center gap-1 font-mono text-[12px] tabular-nums">
          <ChevronRightIcon
            className={`size-3.5 shrink-0 text-muted-foreground transition-transform duration-150 motion-reduce:transition-none ${
              open ? 'rotate-90' : ''
            }`}
          />
          <span className={`rounded px-1 py-0.5 font-semibold ${failed ? 'bg-destructive/10 text-destructive' : 'bg-success/10 text-success'}`}>
            {trace.status}
          </span>
          {rerouted ? (
            <span
              title={plural(trace.hopsCount, {
                one: 'live.trace.hopsOne',
                other: 'live.trace.hopsOther',
              })}
            >
              <RotateCcwIcon className="size-3 text-muted-foreground" />
            </span>
          ) : null}
        </span>

        <span className="flex min-w-0 items-center gap-2">
          <span className="grid w-5 shrink-0 place-items-center">
            <AgentPic id={trace.canonicalId} icon={trace.agentIcon ?? null} w={18} s={failed ? 'failed' : 'idle'} />
          </span>
          <span className="min-w-0 flex-1">
            <span className="block truncate font-mono text-[13px] font-medium text-foreground" title={target}>
              {trace.kind === 'mcp' ? 'MCP / ' : ''}{target || t('live.trace.unspecifiedModel')}
            </span>
            <span className="mt-0.5 flex items-center gap-1.5 text-[12px] text-muted-foreground">
              <span className="shrink-0">{trace.agent}</span>
              {trace.routeName ? (
                <span
                  className="min-w-0 truncate border-l pl-1.5 text-[12px] leading-[14px] text-muted-foreground"
                  title={trace.routeName}
                >
                  {trace.routeName}
                </span>
              ) : null}
            </span>
          </span>
        </span>

        <span className="flex min-w-0 items-center gap-1.5 text-[13px] text-muted-foreground">
          {trace.provider ? <BrandLogo hint={trace.provider} w={15} marks={marks} /> : null}
          <span className="truncate" title={trace.provider}>
            {trace.provider || '—'}
          </span>
        </span>

        {call ? (
          <span className="min-w-0 tabular-nums" title={t('live.content.estimate')} data-t="browser-tokens">
            <span className="block truncate text-[13px]">{t('live.browser.arguments')} ≈ {formatTokens(call.argument_tokens_est)}</span>
            <span className="mt-0.5 block truncate text-[12px] text-muted-foreground">
              {t('live.browser.result')} {call.result_tokens_est != null ? '≈ ' + formatTokens(call.result_tokens_est) : !call.image_count ? '—' : ''}
              {call.image_count ? (call.result_tokens_est != null ? ' · ' : '') + t('live.browser.image') + ' ×' + call.image_count : null}
            </span>
          </span>
        ) : (
          <span className="min-w-0 tabular-nums">
            <span className="flex items-center gap-2.5 text-[13px] text-foreground">
              <span>{t('live.trace.input', { tokens: ctxUsed || trace.inputTokens != null ? formatTokens(ctxUsed) : '—' })}</span>
              <span className="text-muted-foreground">
                {t('live.trace.output', { tokens: trace.outputTokens == null ? '—' : formatTokens(trace.outputTokens) })}
              </span>
            </span>
            <span className="mt-0.5 flex items-center gap-2.5 text-[12px] text-muted-foreground">
              {cachePct != null ? (
                <span className="text-foreground/75">{t('live.trace.cache', { pct: cachePct })}</span>
              ) : null}
              {ctxPct != null && trace.contextWindow ? (
                <span className="inline-flex items-center gap-1.5">
                  <span className="h-1 w-10 overflow-hidden rounded-[1px] bg-foreground/12">
                    <span
                      className={`block h-full ${ctxPct >= 80 ? 'bg-warning' : 'bg-foreground/65'}`}
                      style={{ width: `${Math.max(4, ctxPct)}%` }}
                    />
                  </span>
                  <span>{ctxPct}%</span>
                </span>
              ) : null}
            </span>
          </span>
        )}

        <span className="min-w-0 tabular-nums">
          <span className={`block text-[13px] font-medium ${failed ? 'text-destructive' : 'text-foreground'}`}>
            {trace.tps ? formatTps(trace.tps) : formatDuration(trace.totalMs)}
          </span>
          <span className="mt-0.5 block truncate text-[12px] text-muted-foreground">
            {trace.ttftMs != null
              ? t('live.trace.ttftValue', { duration: formatDuration(trace.ttftMs) })
              : failed
                ? t('live.trace.failed')
                : call ? null : '—'}
          </span>
        </span>

        <span className="text-right tabular-nums">
          <span
            className="block text-[13px] text-foreground"
            title={cost.estimate ? t('live.cost.listEstimate') : undefined}
          >
            {costText}
          </span>
          <span className="mt-0.5 block font-mono text-[12px] text-muted-foreground">
            {formatClock(trace.startedAtMs, locale)}
          </span>
        </span>
      </button>

      {open ? (
        <div className="space-y-3 border-t bg-muted/35 px-4 py-3 text-[12.5px]">
          {trace.errorSummary ? <Notice tone="danger">{trace.errorSummary}</Notice> : null}

          {!call && trace.toolCalls.length > 0 ? (
            <div className="flex flex-wrap items-center gap-1.5">
              <span className="text-[12px] text-muted-foreground">{t('live.detail.toolCalls')}</span>
              {trace.toolCalls.map(({ name, count, kind }, i) => (
                <span
                  key={`${name}-${i}`}
                  className="rounded-md border bg-background px-2 py-0.5 font-mono text-[12px] text-foreground"
                >
                  {kind && kind !== 'function' ? `${kind} / ` : ''}{name}{count > 1 ? ` ×${count}` : ''}
                </span>
              ))}
            </div>
          ) : null}
          <TraceInspection key={String(capture)} requestId={trace.requestId} live={false} capture={capture} />
          <div className="grid grid-cols-1 gap-5 border-t pt-3 md:grid-cols-2 md:divide-x">
            {call ? (
              <div className="min-w-0 text-[12px] first:pr-5">
                <div className="flex justify-between font-semibold">
                  <span>{t('live.browser.textTokens')}</span>
                  <span className="font-mono">≈ {tokenCount(call.argument_tokens_est + (call.result_tokens_est ?? 0))}</span>
                </div>
                <dl className="mt-2 divide-y tabular-nums">
                  <div className="flex justify-between py-1">
                    <dt className="text-muted-foreground">{t('live.content.arguments')}</dt>
                    <dd className="font-mono">≈ {tokenCount(call.argument_tokens_est)}</dd>
                  </div>
                  {call.result_tokens_est != null ? (
                    <div className="flex justify-between py-1">
                      <dt className="text-muted-foreground">{t('live.browser.resultText')}</dt>
                      <dd className="font-mono">≈ {tokenCount(call.result_tokens_est)}</dd>
                    </div>
                  ) : null}
                  {call.image_count ? (
                    <div className="flex justify-between py-1">
                      <dt className="text-muted-foreground">{t('live.browser.excluded')}</dt>
                      <dd className="font-mono">×{call.image_count}</dd>
                    </div>
                  ) : null}
                </dl>
              </div>
            ) : (
              <div className="min-w-0 first:pr-5">
                <div className="flex items-center justify-between text-[12px] font-semibold">
                  <span>{t('live.detail.tokensAndContext')}</span>
                  {trace.contextWindow ? (
                    <span className="font-mono tabular-nums">
                      {formatTokens(ctxUsed)} / {formatContext(trace.contextWindow)}
                      {ctxPct != null ? t('live.detail.pctParen', { pct: ctxPct }) : ''}
                    </span>
                  ) : null}
                </div>

                {trace.contextWindow && ctxUsed > 0 ? (
                  <div className="mt-2 flex h-1.5 w-full overflow-hidden rounded-[2px] bg-foreground/10">
                    {trace.cacheReadTokens ? (
                      <span
                        className="h-full bg-foreground/85"
                        title={t('live.detail.cacheReadTitle', { tokens: formatTokens(trace.cacheReadTokens) })}
                        style={{
                          width: `${Math.min(100, (trace.cacheReadTokens / trace.contextWindow) * 100)}%`,
                        }}
                      />
                    ) : null}
                    {nonCachedInput > 0 ? (
                      <span
                        className="h-full bg-foreground/40"
                        title={t('live.detail.freshInputTitle', { tokens: formatTokens(freshInput) })}
                        style={{
                          width: `${Math.min(100, (nonCachedInput / trace.contextWindow) * 100)}%`,
                        }}
                      />
                    ) : null}
                  </div>
                ) : null}

                <dl className="mt-2.5 divide-y text-[12px] tabular-nums">
                  {hasUsage ? (
                    <div className="flex justify-between py-1 font-medium">
                      <dt>{t('live.content.total')}</dt>
                      <dd className="font-mono">{trace.inputTokens != null && trace.outputTokens != null
                        ? formatCount(ctxUsed + trace.outputTokens, locale) : '—'}</dd>
                    </div>
                  ) : (
                    <div className="py-1 text-muted-foreground">{t('live.content.unreported')}</div>
                  )}
                  <div className="flex justify-between py-1">
                    <dt className="text-muted-foreground">{t('live.detail.freshInput')}</dt>
                    <dd className="font-mono">{tokenCount(trace.inputTokens == null ? null : freshInput)}</dd>
                  </div>
                  <div className="flex justify-between py-1">
                    <dt className="text-muted-foreground">{t('live.detail.cacheReadWrite')}</dt>
                    <dd className="font-mono">
                      {tokenCount(trace.cacheReadTokens)} / {tokenCount(trace.cacheWriteTokens)}
                      {cachePct != null ? t('live.detail.pctParen', { pct: cachePct }) : ''}
                    </dd>
                  </div>
                  <div className="flex justify-between py-1">
                    <dt className="text-muted-foreground">{t('live.detail.output')}</dt>
                    <dd className="flex items-center gap-2 font-mono">
                      <span>{tokenCount(trace.outputTokens)}</span>
                      {trace.reasoningTokens ? (
                        <span className="text-muted-foreground">
                          {t('live.detail.reasoning', { tokens: formatCount(trace.reasoningTokens, locale) })}
                        </span>
                      ) : null}
                    </dd>
                  </div>
                  <div className="flex justify-between py-1">
                    <dt className="text-muted-foreground">{t('live.detail.cost')}</dt>
                    <dd className="flex items-center gap-2 font-mono">
                      <span title={cost.estimate ? t('live.cost.listEstimate') : undefined}>{costText}</span>
                      {cost.estimate ? (
                        <span className="font-sans text-muted-foreground">{t('live.cost.listEstimate')}</span>
                      ) : null}
                      {trace.cacheSavedUsd > 0 ? (
                        <span className="text-success">
                          {t('live.detail.saved', { amount: formatUsd(trace.cacheSavedUsd) })}
                        </span>
                      ) : null}
                    </dd>
                  </div>
                </dl>
              </div>
            )}

            <div className="min-w-0 first:pr-5">
              <div className="flex items-center justify-between text-[12px] font-semibold">
                <span>{t('live.detail.latencyAndRouting')}</span>
                {trace.stopReason ? <span className="font-mono">{trace.stopReason}</span> : null}
              </div>
              <dl className="mt-2 divide-y text-[12px] tabular-nums">
                {!call ? (
                  <div className="flex justify-between py-1">
                    <dt className="text-muted-foreground">{t('live.detail.speed')}</dt>
                    <dd className="font-mono font-medium">{formatTps(trace.tps)}</dd>
                  </div>
                ) : null}
                <div className="flex justify-between py-1">
                  <dt className="text-muted-foreground">{call ? t('live.inflight.elapsed') : t('live.detail.ttftTotal')}</dt>
                  <dd className="font-mono">
                    {call ? '' : (trace.ttftMs != null ? formatDuration(trace.ttftMs) : '—') + ' / '}{formatDuration(trace.totalMs)}
                  </dd>
                </div>
                <div className="flex justify-between py-1">
                  <dt className="text-muted-foreground">{t('live.detail.requestId')}</dt>
                  <dd
                    className="selectable truncate pl-4 font-mono text-[12px] text-muted-foreground"
                    title={trace.requestId}
                  >
                    {trace.requestId}
                  </dd>
                </div>
              </dl>

              {trace.hops.length > 0 ? (
                <ol className="mt-2.5 space-y-1 border-t pt-2">
                  {trace.hops.map((h, i) => {
                    const hopBad = (h.status != null && h.status >= 400) || h.outcome === 'failed';
                    return (
                      <li key={`${h.provider}-${i}`} className="flex items-center justify-between gap-2 text-[12px] tabular-nums">
                        <span className="flex min-w-0 items-center gap-1.5">
                          <span
                            className={`size-1.5 shrink-0 rounded-full ${hopBad ? 'bg-destructive' : 'bg-success'}`}
                          />
                          <span className="truncate font-mono">
                            {h.provider}
                            {h.model ? ` / ${h.model}` : ''}
                          </span>
                          {h.detail ? <span className="truncate text-muted-foreground">{h.detail}</span> : null}
                        </span>
                        <span className="flex shrink-0 items-center gap-2 font-mono text-muted-foreground">
                          <span className={hopBad ? 'text-destructive' : 'text-success'}>{h.status ?? h.outcome}</span>
                          <span>{formatDuration(h.latencyMs)}</span>
                        </span>
                      </li>
                    );
                  })}
                </ol>
              ) : trace.chain ? (
                <p className="selectable mt-2 border-t pt-2 font-mono text-[12px] break-all text-muted-foreground">
                  {trace.chain}
                </p>
              ) : null}
            </div>
          </div>

        </div>
      ) : null}
    </div>
  );
}

type StatusFilter = 'all' | 'failed' | 'rerouted';

const INFLIGHT_LIMIT = 3;

export function LivePage({
  snapshot,
  onRefresh,
  onInstallUsage,
}: {
  snapshot: UiSnapshot;
  onRefresh: () => void;
  onInstallUsage: (pluginId: string | null) => void;
}) {
  const { t, plural } = useI18n();
  const [filter, setFilter] = useState<StatusFilter>('all');
  const [agentFilter, setAgentFilter] = useState('all');
  const [query, setQuery] = useState('');
  const [pageSize, setPageSize] = useState(15);
  const [page, setPage] = useState(1);
  const [expandedId, setExpandedId] = useState<string | null>(null);
  const [inflightExpanded, setInflightExpanded] = useState(false);

  useEffect(() => {
    onRefresh();
  }, [onRefresh]);

  const capture = snapshot.usageStatus?.capturePromptPreview ?? false;
  const flow = snapshot.flow;
  const speed = snapshot.inflight.length
    ? snapshot.inflight.reduce((total, request) => total + (request.liveTps ?? 0), 0)
    : flow?.tokPerSec ?? 0;
  const failedCount = snapshot.traces.filter((t) => t.status >= 400 || Boolean(t.errorSummary)).length;
  const recentFailedCount = useMemo(() => {
    const latestMs = snapshot.traces.reduce((max, t) => Math.max(max, t.startedAtMs), 0);
    if (latestMs <= 0) return 0;
    const cutoff = latestMs - 60_000;
    return snapshot.traces.filter(
      (t) => t.startedAtMs >= cutoff && (t.status >= 400 || Boolean(t.errorSummary)),
    ).length;
  }, [snapshot.traces]);
  const reroutedCount = snapshot.traces.filter((t) => t.hopsCount > 1).length;
  const usageMissing = Boolean(snapshot.usageStatus && !snapshot.usageStatus.available);

  const distinctAgents = useMemo(() => {
    const names = Array.from(new Set(snapshot.traces.map((t) => t.agent).filter(Boolean)));
    return names.sort();
  }, [snapshot.traces]);

  const activeAgent = agentFilter !== 'all' && distinctAgents.includes(agentFilter) ? agentFilter : 'all';
  const activeFilter: StatusFilter = filter === 'rerouted' && reroutedCount === 0 ? 'all' : filter;

  const filteredTraces = useMemo(() => {
    const q = query.trim().toLowerCase();
    return snapshot.traces.filter((t) => {
      if (activeFilter === 'failed' && !(t.status >= 400 || Boolean(t.errorSummary))) return false;
      if (activeFilter === 'rerouted' && t.hopsCount <= 1) return false;
      if (activeAgent !== 'all' && t.agent !== activeAgent) return false;
      if (q) {
        const hay = `${traceTarget(t)} ${t.provider} ${t.agent} ${t.routeName ?? ''} ${t.requestId} ${t.kind} ${t.toolCalls.map((c) => c.name).join(' ')}`.toLowerCase();
        if (!hay.includes(q)) return false;
      }
      return true;
    });
  }, [snapshot.traces, activeFilter, activeAgent, query]);

  const totalPages = Math.max(1, Math.ceil(filteredTraces.length / pageSize));
  const currentPage = Math.min(page, totalPages);
  const visibleTraces = useMemo(() => {
    const start = (currentPage - 1) * pageSize;
    return filteredTraces.slice(start, start + pageSize);
  }, [filteredTraces, currentPage, pageSize]);

  const compactInFlight = snapshot.inflight.length > INFLIGHT_LIMIT;
  const shownInFlight =
    inflightExpanded || snapshot.inflight.length <= INFLIGHT_LIMIT
      ? snapshot.inflight
      : snapshot.inflight.slice(0, INFLIGHT_LIMIT);

  const statusOpts: [string, string][] = [
    ['all', t('live.filter.all')],
    ['failed', failedCount > 0 ? t('live.filter.failedCount', { count: failedCount }) : t('live.filter.failed')],
    ...(reroutedCount > 0
      ? [['rerouted', t('live.filter.reroutedCount', { count: reroutedCount })] as [string, string]]
      : []),
  ];

  return (
    <div className="space-y-2 pt-3">
      <Metrics>
        <Metric
          icon={ActivityIcon}
          label={t('live.kpi.inFlight')}
          value={plural(snapshot.inflight.length, {
            one: 'live.kpi.requestsOne',
            other: 'live.kpi.requestsOther',
          })}
          active={snapshot.inflight.length > 0}
        />
        <Metric
          icon={GaugeIcon}
          label={t('live.kpi.speed')}
          value={speed > 0 ? formatTps(speed) : '—'}
        />
        <Metric
          icon={TimerIcon}
          label={t('live.kpi.ttftP50')}
          value={flow?.p50TtftMs != null ? formatDuration(flow.p50TtftMs) : '—'}
        />
        <Metric
          icon={HistoryIcon}
          label={t('live.kpi.lastMin')}
          value={
            flow
              ? plural(flow.requestsLastMin, {
                  one: 'live.kpi.countOne',
                  other: 'live.kpi.countOther',
                })
              : '—'
          }
        >
          {flow && flow.requestsLastMin > 0 && recentFailedCount > 0 ? (
            <span className="text-destructive">
              {plural(recentFailedCount, { one: 'live.kpi.errorsOne', other: 'live.kpi.errorsOther' })}
            </span>
          ) : null}
        </Metric>
      </Metrics>

      <section>
        <div className="flex items-center justify-between pt-2 pb-2">
          <h3 className="shrink-0 text-[15px] font-semibold">
            {t('live.inflight.title')}
            {snapshot.inflight.length > 0 ? (
              <span className="ml-2 text-[13px] font-normal text-muted-foreground tabular-nums">{snapshot.inflight.length}</span>
            ) : null}
          </h3>
          <Button
            variant="ghost"
            size="sm"
            data-t="live-refresh"
            className="text-muted-foreground"
            onClick={onRefresh}
          >
            <RefreshCwIcon className="size-3.5" />
            {t('live.action.refresh')}
          </Button>
        </div>
        {snapshot.inflight.length > 0 ? (
          <div data-t="live-inflight" className="overflow-hidden rounded-lg bg-muted/45">
            <div className="divide-y">
              {shownInFlight.map((item) => (
                <InFlightRow
                  key={item.requestId}
                  item={item}
                  compact={compactInFlight}
                  capture={capture}
                  open={expandedId === item.requestId}
                  onToggle={() => setExpandedId((cur) => cur === item.requestId ? null : item.requestId)}
                />
              ))}
            </div>
            {snapshot.inflight.length > INFLIGHT_LIMIT ? (
              <div className="flex items-center justify-between border-t px-4 py-1 text-[12px] text-muted-foreground tabular-nums">
                <span>
                  {inflightExpanded
                    ? t('live.inflight.showingAll', { count: snapshot.inflight.length })
                    : t('live.inflight.showingSome', {
                        shown: INFLIGHT_LIMIT,
                        total: snapshot.inflight.length,
                      })}
                </span>
                <Button
                  size="sm"
                  variant="ghost"
                  data-t="live-inflight-expand"
                  className="-mr-2 h-7 px-2 text-[12px]"
                  onClick={() => setInflightExpanded((v) => !v)}
                >
                  {inflightExpanded
                    ? t('live.action.collapse')
                    : t('live.inflight.expandMore', { count: snapshot.inflight.length - INFLIGHT_LIMIT })}
                </Button>
              </div>
            ) : null}
          </div>
        ) : (
          <p className="rounded-lg bg-muted/40 px-4 py-4 text-center text-[13px] text-muted-foreground">
            {t('live.inflight.empty')}
          </p>
        )}
      </section>

      <section>
        <div className="flex flex-wrap items-center gap-3 pt-3 pb-3">
          <h3 className="shrink-0 text-[15px] font-semibold">
            {t('live.traces.title')}
            {filteredTraces.length > 0 ? (
              <span className="ml-2 text-[13px] font-normal text-muted-foreground tabular-nums">{filteredTraces.length}</span>
            ) : null}
          </h3>
          <Seg
            label={t('live.filter.label')}
            t="live-filter"
            v={activeFilter}
            opts={statusOpts}
            on={(v) => {
              setFilter(v === 'failed' || v === 'rerouted' ? v : 'all');
              setPage(1);
            }}
          />
          {snapshot.traces.length > 5 ? (
            <div className="flex min-w-[320px] flex-1 items-center justify-end gap-2">
              <Input.Group size="sm" className="min-w-[170px] max-w-[300px] flex-1">
                <Input.Addon>
                  <SearchIcon className="size-4" />
                </Input.Addon>
                <Input
                  data-t="live-search"
                  value={query}
                  onChange={(e) => {
                    setQuery(e.target.value);
                    setPage(1);
                  }}
                  placeholder={t('live.search.placeholder')}
                />
              </Input.Group>
              {distinctAgents.length >= 2 ? (
                <Pick
                  label={t('live.agentFilter.label')}
                  t="live-agent-filter"
                  size="sm"
                  v={activeAgent}
                  opts={[['all', t('live.agentFilter.all')], ...distinctAgents.map((a) => [a, a] as [string, string])]}
                  on={(v) => {
                    setAgentFilter(v);
                    setPage(1);
                  }}
                  w="w-[132px]"
                />
              ) : null}
            </div>
          ) : null}
        </div>

        {visibleTraces.length > 0 ? (
          <div data-t="live-traces" className="@container overflow-x-auto border-y">
            <div className="min-w-[730px]">
              <div
                className={`grid ${TRACE_COLS} items-center gap-x-2 border-b bg-muted/55 px-3 py-2 @min-[800px]:gap-x-3 @min-[800px]:px-3.5 text-[12px] font-medium text-muted-foreground`}
              >
                <span>{t('live.table.status')}</span>
                <span>{t('live.table.modelAgent')}</span>
                <span>{t('live.table.provider')}</span>
                <span>{t('live.table.tokensContext')}</span>
                <span>{t('live.table.speedLatency')}</span>
                <span className="text-right">{t('live.table.costTime')}</span>
              </div>
              <div className="divide-y">
                {visibleTraces.map((tr) => (
                  <TraceItem
                    key={tr.requestId}
                    trace={tr}
                    capture={capture}
                    marks={snapshot.marks}
                    open={expandedId === tr.requestId}
                    onToggle={() => setExpandedId((cur) => (cur === tr.requestId ? null : tr.requestId))}
                  />
                ))}
              </div>

              {filteredTraces.length > 15 ? (
                <div className="flex items-center justify-between border-t bg-muted/20 px-3.5 py-2 text-[12px] text-muted-foreground tabular-nums">
                  <div className="flex items-center gap-2">
                    <span>{t('live.page.perPage')}</span>
                    <Pick
                      label={t('live.page.perPageLabel')}
                      t="live-page-size"
                      size="sm"
                      v={String(pageSize)}
                      opts={[
                        ['15', t('live.page.sizeOption', { count: 15 })],
                        ['30', t('live.page.sizeOption', { count: 30 })],
                        ['60', t('live.page.sizeOption', { count: 60 })],
                      ]}
                      on={(v) => {
                        setPageSize(Number(v) || 15);
                        setPage(1);
                      }}
                      w="w-[84px]"
                    />
                  </div>
                  <div className="flex items-center gap-2">
                    <span>
                      {t('live.page.indicator', { current: currentPage, total: totalPages })}
                    </span>
                    <Button
                      size="icon-sm"
                      variant="ghost"
                      data-t="live-prev"
                      aria-label={t('live.page.prev')}
                      disabled={currentPage <= 1}
                      onClick={() => setPage((p) => Math.max(1, p - 1))}
                    >
                      <ChevronLeftIcon className="size-3.5" />
                    </Button>
                    <Button
                      size="icon-sm"
                      variant="ghost"
                      data-t="live-next"
                      aria-label={t('live.page.next')}
                      disabled={currentPage >= totalPages}
                      onClick={() => setPage((p) => Math.min(totalPages, p + 1))}
                    >
                      <ChevronRightIcon className="size-3.5" />
                    </Button>
                  </div>
                </div>
              ) : null}
            </div>
          </div>
        ) : usageMissing && snapshot.traces.length === 0 ? (
          <Notice
            tone="muted"
            action={
              <Button
                size="sm"
                variant="secondary"
                data-t="install-usage"
                onClick={() => onInstallUsage(snapshot.usageStatus?.pluginId ?? null)}
              >
                {snapshot.usageStatus?.pluginId ? t('live.usage.installPlugin') : t('live.usage.managePlugins')}
              </Button>
            }
          >
            {t('live.usage.pluginRequired')}
          </Notice>
        ) : (
          <p className="rounded-lg bg-muted/40 px-4 py-4 text-center text-[13px] text-muted-foreground">
            {query.trim() || activeAgent !== 'all' || activeFilter !== 'all'
              ? t('live.traces.emptyFiltered')
              : t('live.traces.empty')}
          </p>
        )}
      </section>
    </div>
  );
}
