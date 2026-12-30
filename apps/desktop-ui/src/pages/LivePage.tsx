import { useEffect, useMemo, useState } from 'react';
import {
  ChevronLeftIcon,
  ChevronRightIcon,
  RefreshCwIcon,
  RotateCcwIcon,
  SearchIcon,
} from 'lucide-react';
import { Button } from '@/components/panelui/button';
import { Input } from '@/components/panelui/input';
import { AgentPic, BrandLogo } from '../art';
import { Notice, Pick, Seg, Sub } from '../components/shared';
import {
  formatClock,
  formatContext,
  formatDuration,
  formatTokens,
  formatTps,
  formatUsd,
} from '../format';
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
  if (read <= 0 || totalPrompt <= 0) return null;
  return Math.min(100, Math.round((read / totalPrompt) * 100));
}

function TelemetryCell({
  label,
  value,
  sub,
  tone,
}: {
  label: string;
  value: string;
  sub?: string;
  tone?: 'muted' | 'active';
}) {
  return (
    <div className="min-w-0 px-4 py-3">
      <div className="flex items-center gap-1.5 text-[12px] font-medium text-muted-foreground">
        {tone === 'active' ? <span className="size-1.5 rounded-full bg-success" aria-hidden /> : null}
        <span>{label}</span>
      </div>
      <div
        className={`mt-1 truncate text-[20px] font-semibold tracking-[-0.015em] tabular-nums ${
          tone === 'muted' ? 'text-muted-foreground' : 'text-foreground'
        }`}
      >
        {value}
      </div>
      {sub ? <div className="mt-1 truncate text-[12px] text-destructive tabular-nums">{sub}</div> : null}
    </div>
  );
}

function InFlightRow({ item, compact }: { item: UiInFlight; compact: boolean }) {
  const cachePct =
    item.inputTokens && item.inputTokens > 0 && item.cacheReadTokens && item.cacheReadTokens > 0
      ? Math.min(100, Math.round((item.cacheReadTokens / item.inputTokens) * 100))
      : null;
  return (
    <div
      className={`flex flex-wrap items-center justify-between gap-3 px-4 ${
        compact ? 'min-h-[58px] py-2.5' : 'min-h-[68px] py-3'
      }`}
    >
      <div className="flex min-w-0 items-center gap-3">
        <span className="grid w-[44px] shrink-0 place-items-center">
          <AgentPic id={item.canonicalId} icon={item.agentIcon ?? null} w={compact ? 24 : 28} s={item.phase} stage />
        </span>
        <div className="min-w-0">
          <div className="flex flex-wrap items-center gap-2">
            <span className="truncate font-semibold">{item.agentName}</span>
            <span className="rounded-sm border bg-muted/50 px-1.5 py-0.5 text-[12px] font-medium text-foreground">
              {item.activeTool ? `调用 ${item.activeTool}` : item.phaseText}
            </span>
            {item.contextWindow ? (
              <span className="font-mono text-[12px] text-muted-foreground tabular-nums">
                {formatContext(item.contextWindow)} 上下文
              </span>
            ) : null}
          </div>
          <div className="mt-0.5 flex flex-wrap items-center gap-x-2.5 gap-y-0.5 text-[12.5px] text-muted-foreground">
            {item.model ? <span className="truncate font-mono text-[12px] text-foreground/85" title={item.model}>{item.model}</span> : null}
            {item.provider ? <span className="truncate">{item.provider}</span> : null}
            {item.inputTokens ? (
              <span className="font-mono text-[12px] text-muted-foreground tabular-nums">
                输入 {formatTokens(item.inputTokens)}
                {cachePct != null ? ` · 缓存 ${cachePct}%` : ''}
              </span>
            ) : null}
          </div>
        </div>
      </div>

      <div className="grid shrink-0 grid-cols-[64px_86px_54px_44px] gap-x-4 text-right tabular-nums">
        <div>
          <div className="text-[12px] text-muted-foreground">首字延迟</div>
          <div className="text-[13px] font-medium text-foreground">
            {item.ttftMs != null ? formatDuration(item.ttftMs) : '等待中'}
          </div>
        </div>
        <div>
          <div className="text-[12px] text-muted-foreground">生成速度</div>
          <div className="text-[13px] font-medium text-foreground">{formatTps(item.liveTps)}</div>
        </div>
        <div>
          <div className="text-[12px] text-muted-foreground">已输出</div>
          <div className="text-[13px] font-medium text-foreground">
            {item.outputTokensEst != null ? `~${formatTokens(item.outputTokensEst)}` : '—'}
          </div>
        </div>
        <div>
          <div className="text-[12px] text-muted-foreground">耗时</div>
          <div className="text-[13px] font-semibold text-foreground">{item.elapsedSecs}s</div>
        </div>
      </div>
    </div>
  );
}

const TRACE_COLS =
  'grid-cols-[62px_minmax(180px,1.35fr)_minmax(96px,0.72fr)_minmax(168px,1.1fr)_minmax(118px,0.8fr)_74px]';

function TraceItem({
  trace,
  marks,
  open,
  onToggle,
}: {
  trace: UiTraceRow;
  marks: Record<string, string>;
  open: boolean;
  onToggle: () => void;
}) {
  const failed = trace.status >= 400 || Boolean(trace.errorSummary);
  const rerouted = trace.hopsCount > 1;
  const cachePct = cacheRatePct(trace);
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
        className={`grid w-full ${TRACE_COLS} items-center gap-x-3 px-3.5 py-2.5 text-left transition-colors ${
          open ? 'bg-accent/65' : 'hover:bg-accent/40'
        }`}
        onClick={onToggle}
      >
        <span className="flex items-center gap-1.5 font-mono text-[12.5px] tabular-nums">
          <ChevronRightIcon
            className={`size-3.5 shrink-0 text-muted-foreground transition-transform duration-150 motion-reduce:transition-none ${
              open ? 'rotate-90' : ''
            }`}
          />
          <span className={failed ? 'font-semibold text-destructive' : 'font-medium text-success'}>
            {trace.status}
          </span>
          {rerouted ? (
            <span title={`经 ${trace.hopsCount} 次上游尝试`}>
              <RotateCcwIcon className="size-3 text-muted-foreground" />
            </span>
          ) : null}
        </span>

        <span className="flex min-w-0 items-center gap-2">
          <span className="grid w-5 shrink-0 place-items-center">
            <AgentPic id={trace.canonicalId} icon={trace.agentIcon ?? null} w={18} s={failed ? 'failed' : 'idle'} />
          </span>
          <span className="min-w-0 flex-1">
            <span className="block truncate font-mono text-[12.5px] font-medium text-foreground" title={trace.model}>
              {trace.model || '未指定模型'}
            </span>
            <span className="flex items-center gap-1.5 text-[12px] text-muted-foreground">
              <span className="shrink-0">{trace.agent}</span>
              {trace.routeName ? (
                <span
                  className="min-w-0 truncate rounded-sm border border-border/70 bg-background/80 px-1.5 py-0 text-[12px] text-muted-foreground"
                  title={trace.routeName}
                >
                  {trace.routeName}
                </span>
              ) : null}
            </span>
          </span>
        </span>

        <span className="flex min-w-0 items-center gap-1.5 text-[12.5px] text-muted-foreground">
          {trace.provider ? <BrandLogo hint={trace.provider} w={15} marks={marks} /> : null}
          <span className="truncate" title={trace.provider}>
            {trace.provider || '—'}
          </span>
        </span>

        <span className="min-w-0 tabular-nums">
          <span className="flex items-center gap-2.5 text-[12.5px] text-foreground">
            <span>输入 {formatTokens(ctxUsed > 0 ? ctxUsed : trace.inputTokens)}</span>
            <span className="text-muted-foreground">输出 {formatTokens(trace.outputTokens)}</span>
          </span>
          <span className="mt-0.5 flex items-center gap-2.5 text-[12px] text-muted-foreground">
            {cachePct != null ? <span className="text-foreground/75">缓存 {cachePct}%</span> : null}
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

        <span className="min-w-0 tabular-nums">
          <span className={`block text-[12.5px] font-medium ${failed ? 'text-destructive' : 'text-foreground'}`}>
            {trace.tps ? formatTps(trace.tps) : formatDuration(trace.totalMs)}
          </span>
          <span className="block truncate text-[12px] text-muted-foreground">
            {trace.ttftMs != null ? `首字延迟 ${formatDuration(trace.ttftMs)}` : failed ? '请求失败' : '—'}
          </span>
        </span>

        <span className="text-right tabular-nums">
          <span className="block text-[12.5px] text-foreground">{formatUsd(trace.billedCostUsd)}</span>
          <span className="block font-mono text-[12px] text-muted-foreground">{formatClock(trace.startedAtMs)}</span>
        </span>
      </button>

      {open ? (
        <div className="async-reveal space-y-3 border-t bg-muted/20 px-4 py-3.5 text-[12.5px]">
          {trace.errorSummary ? <Notice tone="danger">{trace.errorSummary}</Notice> : null}

          <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
            <div className="rounded-lg border bg-background p-3">
              <div className="flex items-center justify-between text-[12px] font-medium text-muted-foreground">
                <span>Token 与上下文窗口</span>
                {trace.contextWindow ? (
                  <span className="font-mono tabular-nums">
                    {formatTokens(ctxUsed)} / {formatContext(trace.contextWindow)}
                    {ctxPct != null ? `（${ctxPct}%）` : ''}
                  </span>
                ) : null}
              </div>

              {trace.contextWindow && ctxUsed > 0 ? (
                <div className="mt-2 flex h-1.5 w-full overflow-hidden rounded-[2px] bg-foreground/10">
                  {trace.cacheReadTokens ? (
                    <span
                      className="h-full bg-foreground/85"
                      title={`缓存读取 ${formatTokens(trace.cacheReadTokens)}`}
                      style={{
                        width: `${Math.min(100, (trace.cacheReadTokens / trace.contextWindow) * 100)}%`,
                      }}
                    />
                  ) : null}
                  {nonCachedInput > 0 ? (
                    <span
                      className="h-full bg-foreground/40"
                      title={`新增输入 ${formatTokens(freshInput)}`}
                      style={{
                        width: `${Math.min(100, (nonCachedInput / trace.contextWindow) * 100)}%`,
                      }}
                    />
                  ) : null}
                </div>
              ) : null}

              <dl className="mt-2.5 divide-y text-[12px] tabular-nums">
                <div className="flex justify-between py-1">
                  <dt className="text-muted-foreground">新增输入</dt>
                  <dd className="font-mono">{formatTokens(freshInput)}</dd>
                </div>
                <div className="flex justify-between py-1">
                  <dt className="text-muted-foreground">缓存读取 / 写入</dt>
                  <dd className="font-mono">
                    {formatTokens(trace.cacheReadTokens)} / {formatTokens(trace.cacheWriteTokens)}
                    {cachePct != null ? `（${cachePct}%）` : ''}
                  </dd>
                </div>
                <div className="flex justify-between py-1">
                  <dt className="text-muted-foreground">输出</dt>
                  <dd className="flex items-center gap-2 font-mono">
                    <span>{formatTokens(trace.outputTokens)}</span>
                    {trace.reasoningTokens ? (
                      <span className="text-muted-foreground">含思考 {formatTokens(trace.reasoningTokens)}</span>
                    ) : null}
                  </dd>
                </div>
                <div className="flex justify-between py-1">
                  <dt className="text-muted-foreground">费用</dt>
                  <dd className="flex items-center gap-2 font-mono">
                    <span>{formatUsd(trace.billedCostUsd)}</span>
                    {trace.cacheSavedUsd > 0 ? (
                      <span className="text-success">节省 {formatUsd(trace.cacheSavedUsd)}</span>
                    ) : null}
                  </dd>
                </div>
              </dl>
            </div>

            <div className="rounded-lg border bg-background p-3">
              <div className="flex items-center justify-between text-[12px] font-medium text-muted-foreground">
                <span>延迟与路由尝试</span>
                {trace.stopReason ? <span className="font-mono">{trace.stopReason}</span> : null}
              </div>
              <dl className="mt-2 divide-y text-[12px] tabular-nums">
                <div className="flex justify-between py-1">
                  <dt className="text-muted-foreground">生成速度</dt>
                  <dd className="font-mono font-medium">{formatTps(trace.tps)}</dd>
                </div>
                <div className="flex justify-between py-1">
                  <dt className="text-muted-foreground">首字延迟 / 总耗时</dt>
                  <dd className="font-mono">
                    {trace.ttftMs != null ? formatDuration(trace.ttftMs) : '—'} / {formatDuration(trace.totalMs)}
                  </dd>
                </div>
                <div className="flex justify-between py-1">
                  <dt className="text-muted-foreground">请求 ID</dt>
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
                          <span>{h.status ?? h.outcome}</span>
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

          {trace.toolCalls.length > 0 ? (
            <div className="flex flex-wrap items-center gap-1.5">
              <span className="text-[12px] text-muted-foreground">调用工具</span>
              {trace.toolCalls.map((name, i) => (
                <span
                  key={`${name}-${i}`}
                  className="rounded-md border bg-background px-2 py-0.5 font-mono text-[12px] text-foreground"
                >
                  {name}
                </span>
              ))}
            </div>
          ) : null}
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

  const flow = snapshot.flow;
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
        const hay = `${t.model} ${t.provider} ${t.agent} ${t.routeName ?? ''} ${t.requestId}`.toLowerCase();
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
    ['all', '全部'],
    ['failed', failedCount > 0 ? `失败 ${failedCount}` : '失败'],
    ...(reroutedCount > 0 ? [['rerouted', `已回退 ${reroutedCount}`] as [string, string]] : []),
  ];

  return (
    <div className="space-y-2 pt-3">
      <div className="grid grid-cols-2 divide-y rounded-xl border sm:grid-cols-4 sm:divide-x sm:divide-y-0">
        <TelemetryCell
          label="进行中"
          value={`${snapshot.inflight.length} 个请求`}
          tone={snapshot.inflight.length > 0 ? 'active' : 'muted'}
        />
        <TelemetryCell
          label="生成速度"
          value={flow && flow.tokPerSec > 0 ? `${flow.tokPerSec.toFixed(1)} tok/s` : '—'}
          tone={flow && flow.tokPerSec > 0 ? undefined : 'muted'}
        />
        <TelemetryCell
          label="首字延迟（P50）"
          value={flow?.p50TtftMs != null ? formatDuration(flow.p50TtftMs) : '—'}
          tone={flow?.p50TtftMs != null ? undefined : 'muted'}
        />
        <TelemetryCell
          label="近 1 分钟"
          value={flow ? `${flow.requestsLastMin} 次` : '—'}
          sub={
            flow && flow.requestsLastMin > 0 && recentFailedCount > 0
              ? `${recentFailedCount} 次异常`
              : undefined
          }
          tone={flow ? undefined : 'muted'}
        />
      </div>

      <section>
        <div className="flex items-center justify-between pt-5 pb-2">
          <Sub flush>
            进行中的请求
            {snapshot.inflight.length > 0 ? (
              <span className="ml-1.5 font-normal text-muted-foreground tabular-nums">{snapshot.inflight.length}</span>
            ) : null}
          </Sub>
          <Button
            variant="ghost"
            size="sm"
            data-t="live-refresh"
            className="-mr-2.5 text-muted-foreground"
            onClick={onRefresh}
          >
            <RefreshCwIcon className="size-3.5" />
            刷新
          </Button>
        </div>
        {snapshot.inflight.length > 0 ? (
          <div data-t="live-inflight" className="overflow-hidden rounded-xl border">
            <div className="divide-y">
              {shownInFlight.map((item) => (
                <InFlightRow key={item.requestId} item={item} compact={compactInFlight} />
              ))}
            </div>
            {snapshot.inflight.length > INFLIGHT_LIMIT ? (
              <div className="flex items-center justify-between border-t bg-muted/20 px-4 py-2 text-[12px] text-muted-foreground tabular-nums">
                <span>
                  {inflightExpanded
                    ? `已显示全部 ${snapshot.inflight.length} 个请求`
                    : `显示前 ${INFLIGHT_LIMIT} 个，共 ${snapshot.inflight.length} 个进行中`}
                </span>
                <Button
                  size="sm"
                  variant="ghost"
                  data-t="live-inflight-expand"
                  className="-mr-2 h-7 px-2 text-[12px]"
                  onClick={() => setInflightExpanded((v) => !v)}
                >
                  {inflightExpanded ? '收起' : `展开其余 ${snapshot.inflight.length - INFLIGHT_LIMIT} 个`}
                </Button>
              </div>
            ) : null}
          </div>
        ) : (
          <p className="rounded-xl border border-dashed px-4 py-6 text-center text-[13px] text-muted-foreground">
            当前无进行中的请求
          </p>
        )}
      </section>

      <section>
        <div className="flex flex-wrap items-center justify-between gap-2 pt-5 pb-2">
          <Sub flush>
            请求日志
            {filteredTraces.length > 0 ? (
              <span className="ml-1.5 font-normal text-muted-foreground tabular-nums">{filteredTraces.length}</span>
            ) : null}
          </Sub>
          <Seg
            label="请求筛选"
            t="live-filter"
            v={activeFilter}
            opts={statusOpts}
            on={(v) => {
              setFilter(v === 'failed' || v === 'rerouted' ? v : 'all');
              setPage(1);
            }}
          />
        </div>

        {snapshot.traces.length > 5 ? (
          <div className="mb-2.5 flex flex-wrap items-center gap-2">
            <Input.Group size="sm" className="min-w-[200px] flex-1">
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
                placeholder="搜索模型、供应商或请求 ID"
              />
            </Input.Group>
            {distinctAgents.length >= 2 ? (
              <Pick
                label="按 Agent 筛选"
                t="live-agent-filter"
                size="sm"
                v={activeAgent}
                opts={[['all', '全部 Agent'], ...distinctAgents.map((a) => [a, a] as [string, string])]}
                on={(v) => {
                  setAgentFilter(v);
                  setPage(1);
                }}
                w="w-[152px]"
              />
            ) : null}
          </div>
        ) : null}

        {visibleTraces.length > 0 ? (
          <div data-t="live-traces" className="overflow-x-auto rounded-xl border">
            <div className="min-w-[720px]">
              <div
                className={`grid ${TRACE_COLS} items-center gap-x-3 border-b bg-muted/35 px-3.5 py-2 text-[12px] font-medium text-muted-foreground`}
              >
                <span>状态</span>
                <span>模型与 Agent</span>
                <span>供应商</span>
                <span>Token 与上下文</span>
                <span>速度与延迟</span>
                <span className="text-right">费用 / 时间</span>
              </div>
              <div className="divide-y">
                {visibleTraces.map((t) => (
                  <TraceItem
                    key={t.requestId}
                    trace={t}
                    marks={snapshot.marks}
                    open={expandedId === t.requestId}
                    onToggle={() => setExpandedId((cur) => (cur === t.requestId ? null : t.requestId))}
                  />
                ))}
              </div>

              {filteredTraces.length > 15 ? (
                <div className="flex items-center justify-between border-t bg-muted/20 px-3.5 py-2 text-[12px] text-muted-foreground tabular-nums">
                  <div className="flex items-center gap-2">
                    <span>每页显示</span>
                    <Pick
                      label="每页显示条数"
                      t="live-page-size"
                      size="sm"
                      v={String(pageSize)}
                      opts={[
                        ['15', '15 条'],
                        ['30', '30 条'],
                        ['60', '60 条'],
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
                      第 {currentPage} / {totalPages} 页
                    </span>
                    <Button
                      size="icon-sm"
                      variant="ghost"
                      data-t="live-prev"
                      aria-label="上一页"
                      disabled={currentPage <= 1}
                      onClick={() => setPage((p) => Math.max(1, p - 1))}
                    >
                      <ChevronLeftIcon className="size-3.5" />
                    </Button>
                    <Button
                      size="icon-sm"
                      variant="ghost"
                      data-t="live-next"
                      aria-label="下一页"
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
                {snapshot.usageStatus?.pluginId ? '安装用量插件' : '前往插件管理'}
              </Button>
            }
          >
            安装用量记录插件后，可在此查看历史请求日志、延迟分布与回退记录
          </Notice>
        ) : (
          <p className="rounded-xl border border-dashed px-4 py-6 text-center text-[13px] text-muted-foreground">
            {query.trim() || activeAgent !== 'all' || activeFilter !== 'all'
              ? '无匹配的请求记录'
              : '暂无历史请求记录'}
          </p>
        )}
      </section>
    </div>
  );
}
