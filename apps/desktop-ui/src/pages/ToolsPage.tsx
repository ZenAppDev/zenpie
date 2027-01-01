/* All tools and which agent uses each: one table while it fits, one line each when it does not. */
import { useLayoutEffect, useRef, useState } from 'react';
import {
  ChevronRightIcon,
  CableIcon,
  CircleAlertIcon,
  CircleDashedIcon,
  PackageIcon,
  PlusIcon,
  RowsIcon,
  SearchIcon,
  SlidersHorizontalIcon,
} from 'lucide-react';
import { Button } from '@/components/panelui/button';
import { Input } from '@/components/panelui/input';
import { NavRail } from '@/components/panelui/nav-rail';
import { ScrollArea } from '@/components/panelui/scroll-area';
import { AgentPic } from '../art';
import { bridge } from '../bridge';
import { LocalAssistants } from '../components/LocalAssistants';
import { Pick } from '../components/shared';
import { AgentSwitch, Faces } from '../components/tools';
import { KINDS, membersOf, type Apply } from '../components/tools-meta';
import { useI18n } from '../i18n';
import { Scroll } from '../scroll';
import type { DrawerState, ExtKind, UiAgent, UiExtension, UiSnapshot } from '../types';

/** The narrowest name and agent columns that can still be read and hit. */
const NAME_MIN = 176;
const AGENT_MIN = 52;
/** From here on agent columns are narrow, and their names stand on two lines. */
const FEW = 4;

/** Whether a column for each agent fits. */
function useFits(count: number) {
  const box = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(Infinity);
  useLayoutEffect(() => {
    const el = box.current!;
    const measure = () => setWidth(el.clientWidth);
    measure();
    const watch = new ResizeObserver(measure);
    watch.observe(el);
    return () => watch.disconnect();
  }, []);
  return { box, fits: width >= NAME_MIN + count * AGENT_MIN };
}

export function ToolsPage({
  snapshot,
  drawer,
  view: selected,
  onView,
  onOpenDrawer,
  onGoAgents,
  onSwitchLocal,
  apply,
}: {
  snapshot: UiSnapshot;
  drawer: DrawerState;
  /** `all`, a kind, or `kit:` and its id. */
  view: string;
  onView: (view: string) => void;
  onOpenDrawer: (next: DrawerState) => void;
  onGoAgents: () => void;
  onSwitchLocal: () => void;
  apply: Apply;
}) {
  const { t } = useI18n();
  const [query, setQuery] = useState('');
  const [use, setUse] = useState('any');

  const kindLabel = (kind: ExtKind) =>
    kind === 'rules'
      ? t('tools.kind.rules')
      : kind === 'skill'
        ? t('tools.kind.skill')
        : t('tools.kind.mcp');

  const isRemote = snapshot.workspace.active !== 'local';
  const view = isRemote && selected === 'assistants' ? 'all' : selected;
  const agents = isRemote ? [] : snapshot.agents.filter((a) => a.on);
  const { box, fits } = useFits(agents.length);
  /** Beside the names of many agents there is no room left for the search. */
  const wide = fits && agents.length > FEW;
  const kit = snapshot.kits.find((k) => `kit:${k.id}` === view);
  const cols = {
    gridTemplateColumns:
      fits && agents.length > 0
        ? `minmax(${NAME_MIN}px,1fr) repeat(${agents.length}, minmax(${AGENT_MIN}px,${agents.length > FEW ? 64 : 84}px))`
        : 'minmax(0,1fr) auto',
  };
  const all = snapshot.extensions;
  const q = query.trim().toLowerCase();
  const shown = all.filter(
    (e) =>
      (kit ? kit.items.includes(e.key) : view === 'all' || view.startsWith('kit:') || e.kind === view) &&
      `${e.name} ${e.id}`.toLowerCase().includes(q) &&
      (use === 'any' || !agents.some((a) => e.usedBy.includes(a.id))),
  );
  const sections = KINDS.map(([kind]) => [kind, kindLabel(kind), shown.filter((e) => e.kind === kind)] as const).filter(
    ([, , list]) => list.length > 0,
  );

  const kitSwitch = (agent: UiAgent) => {
    if (!kit) return null;
    const usable = membersOf(kit, all).filter((e) => agent.takes.includes(e.kind));
    if (usable.length === 0) return fits ? <span key={agent.id} /> : null;
    const count = usable.filter((e) => e.usedBy.includes(agent.id)).length;
    const full = count === usable.length;
    return (
      <AgentSwitch
        key={agent.id}
        agent={agent}
        w={agents.length > FEW ? 28 : 34}
        on={full}
        quiet
        label={t('tools.kit.toggleForAgent', { agent: agent.name })}
        t={`kitfor:${agent.id}`}
        onClick={() =>
          apply(
            bridge.extGive(
              usable.map((e) => e.key),
              agent.id,
              !full,
            ),
          )
        }
      />
    );
  };

  const row = (ext: UiExtension) => {
    const active = drawer?.kind === 'ext' && drawer.key === ext.key;
    const users = agents.filter((a) => ext.usedBy.includes(a.id));
    return (
      <div
        key={ext.key}
        data-drawer-row=""
        className={`matrix-row -mx-2 grid min-h-11 items-center border-b px-2 text-[13.5px] transition-colors ${active ? 'bg-accent' : 'hover:bg-accent/45'}`}
        style={cols}
      >
        <button
          type="button"
          data-t={`item:${ext.key}`}
          data-drawer-open=""
          aria-expanded={active}
          className="group/item -ml-2 flex min-w-0 items-center gap-2 self-stretch rounded-md pr-3 pl-2 text-left"
          onClick={() => onOpenDrawer(active ? null : { kind: 'ext', key: ext.key })}
        >
          <span className="truncate" title={ext.name}>
            {ext.name}
          </span>
          {ext.problem ? (
            <CircleAlertIcon aria-label={t('tools.connectionFailed')} className="size-3.5 shrink-0 text-destructive" />
          ) : null}
          <ChevronRightIcon className="size-3.5 shrink-0 opacity-30 transition-opacity group-hover/item:opacity-70" />
        </button>
        {fits
          ? agents.map((a) =>
              a.takes.includes(ext.kind) ? (
                <AgentSwitch
                  key={a.id}
                  agent={a}
                  on={ext.usedBy.includes(a.id)}
                  quiet
                  label={t('tools.cell.toggle', { tool: ext.name, agent: a.name })}
                  t={`c:${a.id}|${ext.key}`}
                  onClick={() => apply(bridge.extGive([ext.key], a.id, !ext.usedBy.includes(a.id)))}
                />
              ) : (
                <span
                  key={a.id}
                  aria-label={t('tools.cell.unsupported', { agent: a.name })}
                  title={t('tools.cell.unsupported', { agent: a.name })}
                  className="grid h-10 place-items-center text-[13px] text-muted-foreground/45 select-none"
                >
                  —
                </span>
              ),
            )
          : (users.length > 0 ? <Faces agents={users} max={6} w={20} /> : (
              <span className="text-[13px] text-muted-foreground">{t('tools.state.disabled')}</span>
            ))}
      </div>
    );
  };

  return (
    <div className="grid h-full grid-cols-[184px_minmax(0,1fr)] max-[960px]:grid-cols-1 max-[960px]:grid-rows-[auto_minmax(0,1fr)]">
      <ScrollArea className="border-r max-[960px]:max-h-[40vh] max-[960px]:border-r-0 max-[960px]:border-b">
        <NavRail
          aria-label={t('tools.nav.label')}
          collapsible="none"
          expandedWidth={184}
          className="h-auto min-h-full overflow-visible rounded-none bg-transparent bg-none ring-0 dark:ring-0 max-[960px]:w-full"
        >
          <NavRail.Content className="max-[960px]:flex max-[960px]:flex-row max-[960px]:items-center max-[960px]:gap-2 max-[960px]:overflow-x-auto max-[960px]:px-4 max-[960px]:py-2">
            <NavRail.Group label={t('tools.nav.types')}>
              <NavRail.Item icon={<RowsIcon />} active={view === 'all'} data-t="view:all" onClick={() => onView('all')}>
                {t('tools.nav.all')}<NavRail.Badge>{all.length}</NavRail.Badge>
              </NavRail.Item>
              {KINDS.map(([kind, , icon]) => (
                <NavRail.Item
                  key={kind}
                  icon={icon}
                  active={view === kind}
                  data-t={`view:${kind}`}
                  onClick={() => onView(kind)}
                >
                  {kindLabel(kind)}
                  <NavRail.Badge>{all.filter((e) => e.kind === kind).length}</NavRail.Badge>
                </NavRail.Item>
              ))}
              <NavRail.Item icon={<PlusIcon />} data-t="addext" onClick={() => onOpenDrawer({ kind: 'new-ext' })}>
                {t('tools.nav.addTool')}
              </NavRail.Item>
              {!isRemote ? (
                <NavRail.Item
                  icon={<CableIcon />}
                  active={view === 'assistants'}
                  data-t="view:assistants"
                  onClick={() => onView('assistants')}
                >
                  {t('assistants.title')}
                </NavRail.Item>
              ) : null}
            </NavRail.Group>
            <NavRail.Group label={t('tools.nav.kits')}>
              {snapshot.kits.map((k) => (
                <NavRail.Item
                  key={k.id}
                  icon={<PackageIcon />}
                  active={kit?.id === k.id}
                  data-t={`kit:${k.id}`}
                  onClick={() => onView(`kit:${k.id}`)}
                >
                  {k.name}
                  <NavRail.Badge>{membersOf(k, all).length}</NavRail.Badge>
                </NavRail.Item>
              ))}
              <NavRail.Item icon={<PlusIcon />} data-t="kit:new" onClick={() => onOpenDrawer({ kind: 'kit' })}>
                {t('tools.nav.newKit')}
              </NavRail.Item>
            </NavRail.Group>
          </NavRail.Content>
        </NavRail>
      </ScrollArea>

      <Scroll at={`${view}|${use}`} className="min-w-0" inset="px-6 pb-10">
        <div ref={box} />
        {view === 'assistants' ? <LocalAssistants /> : renderExtensions()}
      </Scroll>
    </div>
  );

  function renderExtensions() {
    return (
      <>
        <div className="sticky top-0 z-10 -mx-2 grid items-end border-b bg-background px-2 pt-3 pb-2.5" style={cols}>
          <div className={`flex min-w-0 items-center gap-2 pr-4 ${wide ? 'col-span-full pb-3' : ''}`}>
            <Input.Group size="sm" className="max-w-52 min-w-0">
              <Input.Addon>
                <SearchIcon className="size-4" />
              </Input.Addon>
              <Input
                data-t="ext-search"
                placeholder={t('tools.search.placeholder')}
                aria-label={t('tools.search.ariaLabel')}
                value={query}
                onChange={(e) => setQuery(e.target.value)}
              />
            </Input.Group>
            <Pick
              v={use}
              t="use"
              size="sm"
              label={t('tools.filter.label')}
              w="w-fit shrink-0"
              opts={[
                ['any', t('tools.filter.all')],
                ['none', t('tools.filter.disabled')],
              ]}
              on={setUse}
            />
          </div>
          {wide ? <span /> : null}
          {fits
            ? agents.map((a) => (
                <div
                  key={a.id}
                  title={a.name}
                  className="@container grid min-w-0 justify-items-center gap-1.5 self-start text-center text-[12px] leading-[1.25] font-medium"
                >
                  <span className="grid h-6 place-items-center">
                    <AgentPic id={a.canonicalId} icon={a.icon} w={agents.length > FEW ? 24 : 30} />
                  </span>
                  <span className="line-clamp-2 max-w-full break-words whitespace-pre-line">
                    {wide ? a.name.replace(' ', '\n') : a.name}
                  </span>
                </div>
              ))
            : null}
        </div>

        {snapshot.loaded && agents.length === 0 ? (
          <div className="flex min-h-14 flex-wrap items-center gap-3 border-b py-2">
            <CircleDashedIcon className="size-4 text-muted-foreground" />
            <span>{isRemote ? t('tools.remoteNotice') : t('tools.noActiveAgents')}</span>
            <Button
              size="sm"
              variant="secondary"
              data-t={isRemote ? 'tools-switch-local' : 'go-agents'}
              onClick={isRemote ? onSwitchLocal : onGoAgents}
            >
              {isRemote ? t('tools.action.switchLocal') : t('tools.action.enableAgents')}
            </Button>
          </div>
        ) : null}

        {kit ? (
          <div className="matrix-row -mx-2 border-b px-2">
            <div className="grid min-h-[60px] items-center" style={cols}>
              <div className="flex min-w-0 items-center gap-2.5 pr-3">
                <PackageIcon className="size-5 shrink-0" />
                <b className="truncate text-[15px] font-semibold" title={kit.name}>
                  {kit.name}
                </b>
                <Button
                  variant="secondary"
                  size="sm"
                  data-t="kitconf"
                  onClick={() => onOpenDrawer({ kind: 'kit', id: kit.id })}
                >
                  <SlidersHorizontalIcon className="size-3.5" />
                  {t('tools.kit.configure')}
                </Button>
              </div>
              {fits ? agents.map(kitSwitch) : null}
            </div>
            {fits ? null : (
              <div className="grid grid-cols-[repeat(auto-fill,48px)] gap-1 pb-3">{agents.map(kitSwitch)}</div>
            )}
          </div>
        ) : null}

        {sections.map(([kind, label, list]) => (
          <section key={kind}>
            {sections.length > 1 || kit ? (
              <h3 className="pt-6 pb-1 text-[13px] font-semibold text-muted-foreground">{label}</h3>
            ) : (
              <div className="h-2" />
            )}
            {list.map(row)}
          </section>
        ))}
        {snapshot.loaded && sections.length === 0 ? (
          <div className="grid place-items-center gap-3 py-14 text-muted-foreground">
            <span>{q || use !== 'any' || kit ? t('tools.empty.filtered') : t('tools.empty.none')}</span>
            {q || use !== 'any' || kit ? null : (
              <Button size="sm" variant="secondary" data-t="addext-empty" onClick={() => onOpenDrawer({ kind: 'new-ext' })}>
                <PlusIcon />
                {t('tools.empty.add')}
              </Button>
            )}
          </div>
        ) : null}
      </>
    );
  }
}
