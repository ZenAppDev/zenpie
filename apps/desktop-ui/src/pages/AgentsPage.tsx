import { useEffect, useRef, useState } from 'react';
import { ChevronDownIcon, ChevronRightIcon, PlusIcon } from 'lucide-react';
import { Button } from '@/components/panelui/button';
import { Switch } from '@/components/panelui/switch';
import { AgentPic } from '../art';
import { IndexState } from '../components/PluginGate';
import { AddRow, AgentModelPicker, QuotaBar, Unit } from '../components/shared';
import { useIndexOnce } from '../hooks';
import { useI18n, type PluralFn, type TranslateFn } from '../i18n';
import {
  drawRowDitherRipple,
  impulseBootFinish,
  impulseSleepSettle,
  useBootSleep,
  useDwellPhase,
} from '../motion';
import { canonicalFaceKey, CURATED_SPRITES, resolveCanvasColor, spriteColorOf } from '../sprites';
import type { DrawerState, UiAgent, UiNewAgent, UiQuota, UiSnapshot } from '../types';

/** From here on a list is one of many: lower rows, smaller characters. */
const MANY = 5;
/** Detected agents shown before the rest is one press away. */
const FIRST = 4;

/** The index is sorted by id, which would hide the best-known agents behind the fold. */
const KNOWN = Object.keys(CURATED_SPRITES);
function rankOf(agent: UiNewAgent): number {
  const at = KNOWN.indexOf(canonicalFaceKey(agent.canonicalId));
  return at < 0 ? KNOWN.length : at;
}

function runRipple(canvas: HTMLCanvasElement | null, canonicalId: string, dir: 'boot' | 'sleep') {
  if (!canvas) return;
  const color = resolveCanvasColor(spriteColorOf(canonicalId), canvas);
  const isDark = document.documentElement.classList.contains('dark');
  return drawRowDitherRipple(canvas, color, dir, isDark);
}

/** Shown only when an operator intentionally narrowed takeover scope below all 4 defaults. */
function partialSyncHint(agent: UiAgent, t: TranslateFn, plural: PluralFn): string | null {
  const items = [
    agent.syncModels && t('agents.sync.models'),
    agent.syncMcp && t('agents.sync.mcp'),
    agent.syncSkills && t('agents.sync.skills'),
    agent.syncRules && t('agents.sync.rules'),
  ].filter(Boolean) as string[];
  if (items.length === 4) return null;
  if (items.length === 0) return t('agents.sync.none');
  if (items.length === 1) return t('agents.sync.onlyOne', { item: items[0]! });
  return plural(items.length, {
    one: 'agents.sync.partialOne',
    other: 'agents.sync.partialOther',
  });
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
  const { t, plural } = useI18n();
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
  const syncHint = partialSyncHint(agent, t, plural);

  const subText = bootTrans ? (
    bootTrans.dir === 'boot' ? t('agents.state.waking') : t('agents.state.sleeping')
  ) : !agent.on && agent.detected ? (
    t('agents.state.disabled')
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
              title={t('agents.toolsTitle')}
              className="block max-w-full truncate rounded-md px-1.5 py-0.5 -ml-1.5 text-[12.5px] text-muted-foreground tabular-nums transition-colors hover:bg-accent hover:text-foreground"
              onClick={onGoTools}
            >
              {plural(toolCount, { one: 'agents.toolCountOne', other: 'agents.toolCountOther' })}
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

/** Agents this machine has, before any is in use: a few at first, the rest behind one switch. */
function FoundAgents({
  found,
  addingId,
  onAdd,
  onHide,
}: {
  found: UiNewAgent[];
  addingId?: string;
  onAdd: (id: string) => void;
  onHide: (id: string) => void;
}) {
  const { t, plural } = useI18n();
  const [open, setOpen] = useState(false);
  const dense = found.length >= MANY;
  const rest = found.slice(FIRST);

  const row = (a: UiNewAgent) => (
    <Unit
      key={a.id}
      active={addingId === a.id}
      dense={dense}
      pic={<AgentPic id={a.canonicalId} icon={a.icon} w={dense ? 28 : 34} s="off" stage />}
      name={a.name}
      sub={t('agents.detectedSub')}
      action={
        <div className="flex items-center gap-1.5">
          <Button
            variant="ghost"
            size="sm"
            data-t={`hide:${a.id}`}
            aria-label={t('agents.hideAria', { name: a.name })}
            className="shrink-0 whitespace-nowrap text-muted-foreground hover:text-foreground"
            onClick={() => onHide(a.id)}
          >
            {t('common.hide')}
          </Button>
          <Button
            size="sm"
            className="min-w-[42px] px-2.5"
            data-t={`add:${a.id}`}
            aria-label={t('agents.addAria', { name: a.name })}
            onClick={() => onAdd(a.id)}
          >
            {t('agents.addAction')}
          </Button>
        </div>
      }
    />
  );

  return (
    <>
      {found.slice(0, FIRST).map(row)}
      {rest.length > 0 ? (
        <>
          <button
            type="button"
            data-t="found-more"
            aria-expanded={open}
            className="unit -mx-3 min-h-[44px] w-[calc(100%+1.5rem)] border-b px-3 text-left text-muted-foreground transition-colors hover:bg-accent/45 hover:text-foreground"
            onClick={() => setOpen((v) => !v)}
          >
            <span className="grid w-[56px] place-items-center">
              <ChevronDownIcon
                className={`size-4 transition-transform duration-150 motion-reduce:transition-none ${open ? 'rotate-180' : ''}`}
              />
            </span>
            <span className="col-start-2 -col-end-1 text-[13px] font-medium tabular-nums">
              {open
                ? t('agents.foundFewer')
                : plural(rest.length, { one: 'agents.foundMoreOne', other: 'agents.foundMoreOther' })}
            </span>
          </button>
          {open ? rest.map(row) : null}
        </>
      ) : null}
    </>
  );
}

/** Below the agents in use: one quiet strip that holds everything that can still be added. */
function AddStrip({
  found,
  hiddenCount,
  adding,
  onOpen,
}: {
  found: UiNewAgent[];
  hiddenCount: number;
  adding: { id?: string } | null;
  onOpen: (id?: string) => void;
}) {
  const { t } = useI18n();
  const more = found.length - FIRST;
  return (
    <div data-t="add-strip" className="mt-4 flex min-h-12 items-center gap-2 rounded-xl bg-secondary/55 px-3 py-2">
      {found.length > 0 ? (
        <span className="mr-1 shrink-0 text-[13px] text-muted-foreground">{t('agents.available')}</span>
      ) : null}
      {found.slice(0, FIRST).map((a) => (
        <button
          key={a.id}
          type="button"
          data-t={`add:${a.id}`}
          title={a.name}
          aria-label={t('agents.addAria', { name: a.name })}
          className={`flex h-8 min-w-0 items-center gap-1.5 rounded-full pr-2 pl-2.5 text-[13px] font-medium transition-colors ${
            adding?.id === a.id ? 'bg-accent' : 'bg-background hover:bg-accent'
          }`}
          onClick={() => onOpen(a.id)}
        >
          <span className="shrink-0">
            <AgentPic id={a.canonicalId} icon={a.icon} w={18} />
          </span>
          <span className="truncate">{a.name}</span>
          <PlusIcon className="size-3.5 shrink-0 text-muted-foreground" />
        </button>
      ))}
      <button
        type="button"
        data-t="addagent"
        className={`flex h-8 shrink-0 items-center gap-1 rounded-full px-2.5 text-[13px] font-medium tabular-nums transition-colors hover:bg-accent hover:text-foreground ${
          adding && !adding.id ? 'bg-accent text-foreground' : 'text-muted-foreground'
        }`}
        onClick={() => onOpen()}
      >
        {more > 0 ? t('agents.moreAndAdd', { count: more }) : t('agents.addOther')}
        {hiddenCount > 0 ? <span className="font-normal">{t('agents.hiddenNote', { count: hiddenCount })}</span> : null}
        <ChevronRightIcon className="size-3.5" />
      </button>
    </div>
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
  const { t } = useI18n();
  const hiddenSet = new Set(hiddenAgents.map((id) => id.toLowerCase()));
  const visibleAgents = snapshot.agents.filter((a) => a.on || !hiddenSet.has(a.id.toLowerCase()));
  const allFound = snapshot.newAgents.filter((a) => a.found);
  const found = allFound
    .filter((a) => !hiddenSet.has(a.id.toLowerCase()))
    .sort((a, b) => rankOf(a) - rankOf(b));
  const hiddenCount =
    snapshot.agents.length - visibleAgents.length + (allFound.length - found.length);
  const dense = visibleAgents.length >= MANY;
  const size = dense ? { on: 32, off: 28 } : { on: 38, off: 34 };
  const adding = drawer?.kind === 'new-agent' ? drawer : null;
  const toggleAdd = (id?: string) => onOpenDrawer(adding && adding.id === id ? null : { kind: 'new-agent', id });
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
          {visibleAgents.length > 0 ? (
            <AddStrip found={found} hiddenCount={hiddenCount} adding={adding} onOpen={toggleAdd} />
          ) : (
            <>
              <FoundAgents found={found} addingId={adding?.id} onAdd={toggleAdd} onHide={onHideAgent} />
              <AddRow t="addagent" active={adding !== null && !adding.id} onClick={() => toggleAdd()}>
                <span className="flex items-center gap-2">
                  <span>{found.length > 0 ? t('agents.addAnother') : t('agents.add')}</span>
                  {hiddenCount > 0 ? (
                    <span className="text-[13px] font-normal text-muted-foreground tabular-nums">
                      {t('agents.hiddenCount', { count: hiddenCount })}
                    </span>
                  ) : null}
                </span>
              </AddRow>
            </>
          )}
          {visibleAgents.length === 0 && hiddenCount === 0 ? (
            <IndexState snapshot={snapshot} what={t('agents.indexSubject')} onSyncIndex={onSyncIndex} />
          ) : null}
        </>
      ) : null}
    </div>
  );
}
