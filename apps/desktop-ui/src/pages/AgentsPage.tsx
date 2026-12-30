import { useEffect, useRef, useState } from 'react';
import { Button } from '@/components/panelui/button';
import { Switch } from '@/components/panelui/switch';
import { AgentPic } from '../art';
import { IndexState } from '../components/PluginGate';
import { AddRow, AgentModelPicker, QuotaBar, Unit } from '../components/shared';
import { useIndexOnce } from '../hooks';
import {
  drawRowDitherRipple,
  impulseBootFinish,
  impulseSleepSettle,
  useBootSleep,
  useDwellPhase,
} from '../motion';
import { resolveCanvasColor, spriteColorOf } from '../sprites';
import type { DrawerState, UiAgent, UiQuota, UiSnapshot } from '../types';

/** From here on a list is one of many: lower rows, smaller characters. */
const MANY = 5;

function runRipple(canvas: HTMLCanvasElement | null, canonicalId: string, dir: 'boot' | 'sleep') {
  if (!canvas) return;
  const color = resolveCanvasColor(spriteColorOf(canonicalId), canvas);
  const isDark = document.documentElement.classList.contains('dark');
  return drawRowDitherRipple(canvas, color, dir, isDark);
}

/** Shown only when an operator intentionally narrowed takeover scope below all 4 defaults. */
function partialSyncHint(agent: UiAgent): string | null {
  const items = [
    agent.syncModels && '模型',
    agent.syncMcp && 'MCP',
    agent.syncSkills && '技能',
    agent.syncRules && '规则',
  ].filter(Boolean) as string[];
  if (items.length === 4) return null;
  if (items.length === 0) return '未接管';
  if (items.length === 1) return `仅同步${items[0]}`;
  return `接管 ${items.length} 项`;
}

function AgentRow({
  agent,
  snapshot,
  quota,
  toolCount,
  justAdded,
  active,
  dense,
  size,
  favorites,
  onFavoritesChange,
  onOpen,
  onTurn,
  onChooseModel,
  onSetEffort,
  onGoAddVendor,
  onGoRoutes,
  onGoTools,
}: {
  agent: UiAgent;
  snapshot: UiSnapshot;
  quota: UiQuota | null;
  toolCount: number;
  justAdded: boolean;
  active: boolean;
  dense: boolean;
  size: { on: number; off: number };
  favorites: string[];
  onFavoritesChange: (favs: string[]) => void;
  onOpen: () => void;
  onTurn: (on: boolean) => void;
  onChooseModel: (modelId: string) => void;
  onSetEffort: (effort: string | null) => void;
  onGoAddVendor: () => void;
  onGoRoutes: () => void;
  onGoTools: () => void;
}) {
  const picWrapRef = useRef<HTMLSpanElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const prevOnRef = useRef(agent.on);

  const bootTrans = useBootSleep(agent.on, {
    durationBoot: 560,
    durationSleep: 470,
    onWakePeak: () => impulseBootFinish(picWrapRef.current),
    onDone: (finalOn) => {
      if (!finalOn) impulseSleepSettle(picWrapRef.current);
    },
  });

  useEffect(() => {
    if (prevOnRef.current === agent.on) return;
    prevOnRef.current = agent.on;
    return runRipple(canvasRef.current, agent.canonicalId, agent.on ? 'boot' : 'sleep');
  }, [agent.on, agent.canonicalId]);

  useEffect(() => {
    if (!justAdded) return;
    return runRipple(canvasRef.current, agent.canonicalId, 'boot');
  }, [justAdded, agent.canonicalId]);

  const rawPhase = agent.on ? agent.phase : 'off';
  const shownPhase = useDwellPhase(rawPhase);
  const syncHint = partialSyncHint(agent);

  const subText = bootTrans ? (
    bootTrans.dir === 'boot' ? '正在苏醒…' : '正在休眠…'
  ) : !agent.on && agent.detected ? (
    '未启用'
  ) : agent.statusText ? (
    <span
      className={`tabular-nums ${
        shownPhase === 'failed'
          ? 'text-destructive'
          : shownPhase === 'completed'
            ? 'text-success'
            : ''
      }`}
    >
      {agent.statusText}
    </span>
  ) : undefined;

  return (
    <Unit
      active={active}
      dense={dense}
      booting={bootTrans?.dir === 'boot'}
      arrived={justAdded}
      t={`conf:${agent.id}`}
      ripple={
        <canvas
          ref={canvasRef}
          aria-hidden
          className="pointer-events-none absolute inset-0 z-0 size-full"
        />
      }
      pic={
        <span ref={picWrapRef} className="mascot-rig inline-flex items-center justify-center">
          <AgentPic
            id={agent.canonicalId}
            icon={agent.icon}
            w={agent.on || bootTrans ? size.on : size.off}
            s={shownPhase}
            stage
            transition={bootTrans}
            pokeable
          />
        </span>
      }
      name={agent.name}
      sub={subText}
      picker={
        agent.on ? (
          <AgentModelPicker
            agent={agent}
            snapshot={snapshot}
            favorites={favorites}
            onFavoritesChange={onFavoritesChange}
            onChooseModel={onChooseModel}
            onSetEffort={onSetEffort}
            onAddVendor={onGoAddVendor}
            onManageRoutes={onGoRoutes}
          />
        ) : null
      }
      quota={
        agent.on ? (
          quota ? (
            <QuotaBar quota={quota} />
          ) : agent.vendorName ? (
            <div className="min-w-0 text-[13px] text-muted-foreground">
              <span className="block truncate font-medium text-foreground">{agent.vendorName}</span>
            </div>
          ) : null
        ) : null
      }
      extra={
        agent.on ? (
          <div className="min-w-0 text-left">
            <button
              type="button"
              data-t={`tools:${agent.id}`}
              title="前往工具页管理"
              className="block max-w-full truncate rounded-md px-1.5 py-0.5 -ml-1.5 text-[12.5px] text-muted-foreground tabular-nums transition-colors hover:bg-accent hover:text-foreground"
              onClick={onGoTools}
            >
              {toolCount} 个工具
            </button>
            {syncHint ? (
              <span className="block truncate text-[12px] text-warning tabular-nums">{syncHint}</span>
            ) : null}
          </div>
        ) : null
      }
      conf
      onOpen={onOpen}
      sw={
        <Switch
          checked={agent.on}
          disabled={!agent.detected}
          data-t={`pw:${agent.id}`}
          aria-label={agent.name}
          onCheckedChange={onTurn}
        />
      }
    />
  );
}

export function AgentsPage({
  snapshot,
  drawer,
  favorites,
  hiddenAgents,
  onFavoritesChange,
  onHideAgent,
  onOpenDrawer,
  onRestartDaemon,
  onTurn,
  onChooseModel,
  onSetEffort,
  onGoAddVendor,
  onGoRoutes,
  onGoTools,
  onSyncIndex,
}: {
  snapshot: UiSnapshot;
  drawer: DrawerState;
  favorites: string[];
  hiddenAgents: string[];
  onFavoritesChange: (favs: string[]) => void;
  onHideAgent: (pluginId: string) => void;
  onOpenDrawer: (next: DrawerState) => void;
  onRestartDaemon: () => void;
  onTurn: (pluginId: string, on: boolean) => void;
  onChooseModel: (pluginId: string, modelId: string) => void;
  onSetEffort: (pluginId: string, effort: string | null) => void;
  onGoAddVendor: () => void;
  onGoRoutes: () => void;
  onGoTools: () => void;
  onSyncIndex: () => void;
}) {
  useIndexOnce(snapshot, onSyncIndex);
  const hiddenSet = new Set(hiddenAgents.map((id) => id.toLowerCase()));
  const visibleAgents = snapshot.agents.filter((a) => a.on || !hiddenSet.has(a.id.toLowerCase()));
  const allFound = snapshot.newAgents.filter((a) => a.found);
  const found = allFound.filter((a) => !hiddenSet.has(a.id.toLowerCase()));
  const hiddenCount =
    snapshot.agents.length - visibleAgents.length + (allFound.length - found.length);
  const dense = visibleAgents.length + found.length >= MANY;
  const size = dense ? { on: 32, off: 28 } : { on: 38, off: 34 };
  const adding = drawer?.kind === 'new-agent' ? drawer : null;
  const down = snapshot.service === 'stopped' || snapshot.service === 'disconnected';
  void onRestartDaemon;

  const prevIdsRef = useRef<Set<string> | null>(null);
  const [recentAddedId, setRecentAddedId] = useState<string | null>(null);

  useEffect(() => {
    if (!snapshot.loaded) return;
    const prev = prevIdsRef.current;
    const curr = new Set(snapshot.agents.map((a) => a.id));
    prevIdsRef.current = curr;
    if (prev === null || curr.size !== prev.size + 1) return;
    for (const id of prev) {
      if (!curr.has(id)) return;
    }
    const added = snapshot.agents.find((a) => !prev.has(a.id));
    if (!added) return;
    const raf = requestAnimationFrame(() => setRecentAddedId(added.id));
    const timer = window.setTimeout(() => setRecentAddedId((id) => (id === added.id ? null : id)), 750);
    return () => {
      cancelAnimationFrame(raf);
      window.clearTimeout(timer);
    };
  }, [snapshot.loaded, snapshot.agents]);

  const quotaOf = (agent: UiAgent) => {
    if (!agent.vendorId) return null;
    return snapshot.vendors.find((v) => v.id === agent.vendorId)?.quota ?? null;
  };

  const toolsOf = (agent: UiAgent) =>
    snapshot.extensions.filter((e) => e.usedBy.includes(agent.id)).length;

  return (
    <div>
      {visibleAgents.map((agent) => {
        const active = drawer?.kind === 'agent' && drawer.id === agent.id;
        return (
          <AgentRow
            key={agent.id}
            agent={agent}
            snapshot={snapshot}
            quota={agent.on ? quotaOf(agent) : null}
            toolCount={agent.on ? toolsOf(agent) : 0}
            justAdded={recentAddedId === agent.id}
            active={active}
            dense={dense}
            size={size}
            favorites={favorites}
            onFavoritesChange={onFavoritesChange}
            onOpen={() => onOpenDrawer(active ? null : { kind: 'agent', id: agent.id })}
            onTurn={(checked) => onTurn(agent.id, checked)}
            onChooseModel={(modelId) => onChooseModel(agent.id, modelId)}
            onSetEffort={(effort) => onSetEffort(agent.id, effort)}
            onGoAddVendor={onGoAddVendor}
            onGoRoutes={onGoRoutes}
            onGoTools={onGoTools}
          />
        );
      })}

      {snapshot.loaded && !down ? (
        <>
          {found.map((a) => (
            <Unit
              key={a.id}
              active={adding?.id === a.id}
              dense={dense}
              pic={<AgentPic id={a.canonicalId} icon={a.icon} w={size.off} s="off" stage />}
              name={a.name}
              sub="已安装，待添加"
              action={
                <div className="flex items-center gap-1.5">
                  <Button
                    variant="ghost"
                    size="sm"
                    data-t={`hide:${a.id}`}
                    aria-label={`隐藏 ${a.name}`}
                    className="shrink-0 whitespace-nowrap text-muted-foreground hover:text-foreground"
                    onClick={() => onHideAgent(a.id)}
                  >
                    隐藏
                  </Button>
                  <Button
                    size="sm"
                    className="w-[42px] px-0"
                    data-t={`add:${a.id}`}
                    onClick={() => onOpenDrawer({ kind: 'new-agent', id: a.id })}
                  >
                    添加
                  </Button>
                </div>
              }
            />
          ))}
          <AddRow
            t="addagent"
            active={adding !== null && !adding.id}
            onClick={() => onOpenDrawer(adding && !adding.id ? null : { kind: 'new-agent' })}
          >
            <span className="flex items-center gap-2">
              <span>{visibleAgents.length + found.length > 0 ? '添加其他 Agent' : '添加 Agent'}</span>
              {hiddenCount > 0 ? (
                <span className="text-[13px] font-normal text-muted-foreground tabular-nums">
                  已隐藏 {hiddenCount} 项
                </span>
              ) : null}
            </span>
          </AddRow>
          {visibleAgents.length === 0 && hiddenCount === 0 ? (
            <IndexState snapshot={snapshot} what=" Agent " onSyncIndex={onSyncIndex} />
          ) : null}
        </>
      ) : null}
    </div>
  );
}
