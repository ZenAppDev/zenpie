/* One tool: what it is, who uses it, what it can do. */
import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react';
import { CheckIcon, ExternalLinkIcon, KeyRoundIcon, LogOutIcon, SearchIcon, ShieldCheckIcon, Trash2Icon } from 'lucide-react';
import { Button } from '@/components/panelui/button';
import { Checkbox } from '@/components/panelui/checkbox';
import { Input } from '@/components/panelui/input';
import { Switch } from '@/components/panelui/switch';
import { AgentPic } from '../art';
import { useAsked } from '../asked';
import { bridge } from '../bridge';
import { useDraft } from '../hooks';
import { useI18n, type TranslateFn } from '../i18n';
import type { UiAgent, UiExtension, UiSnapshot, UiTool } from '../types';
import { Cells, Waiting } from './Dither';
import { Frame } from './PluginGate';
import { Facts, Fold, Notice, Seg, Sub } from './shared';
import { AgentGrid } from './tools';
import { kindOf, toggled, type Apply } from './tools-meta';

/** The tools of a long list that are shown before asking for the rest. */
const FIRST = 8;
/** More agents than this stand in a grid, unless each has a place to show. */
const LISTED = 4;

/** Where the tool lies for this agent. */
function placeFor(ext: UiExtension, agent: UiAgent): string | null {
  if (ext.kind === 'rules') return agent.rulesPath;
  if (ext.kind === 'skill') return agent.skillsDir ? `${agent.skillsDir.replace(/\/$/, '')}/${ext.id}` : null;
  return null;
}

function rulesHintFor(agent: UiAgent, enabled: boolean, rulesEmpty: boolean, t: TranslateFn): string | null {
  if (agent.hasPrivateRules) {
    if (!enabled) return t('drawer.tool.rulesPrivateKeep');
    return rulesEmpty
      ? t('drawer.tool.rulesPrivateEmpty')
      : t('drawer.tool.rulesPrivateAppend');
  }
  if (enabled && rulesEmpty) return t('drawer.tool.rulesEmptySkip');
  return null;
}

function Users({
  ext,
  snapshot,
  apply,
  title,
}: {
  ext: UiExtension;
  snapshot: UiSnapshot;
  apply: Apply;
  title?: string;
}) {
  const { t } = useI18n();
  const agents = snapshot.agents.filter((a) => a.on && a.takes.includes(ext.kind));
  const using = agents.filter((a) => ext.usedBy.includes(a.id));
  const all = agents.length > 0 && using.length === agents.length;
  const give = (a: UiAgent, on: boolean) => apply(bridge.extGive([ext.key], a.id, on));
  const grid = agents.length > LISTED && ext.kind === 'mcp';
  const rulesEmpty = snapshot.rulesText.trim().length === 0;
  return (
    <section>
      <div className="flex items-end justify-between">
        <Sub>{title ?? t('drawer.tool.scope')}</Sub>
        {agents.length > 2 ? (
          <Button
            variant="ghost"
            size="sm"
            data-t="use:all"
            className="-mr-2.5 text-muted-foreground"
            onClick={() => {
              for (const a of agents) {
                if (ext.usedBy.includes(a.id) === all) give(a, !all);
              }
            }}
          >
            {all ? t('drawer.tool.disableAll') : t('drawer.tool.enableAll')}
          </Button>
        ) : null}
      </div>
      {agents.length === 0 ? (
        <p className="py-3 text-[13px] text-muted-foreground">
          {snapshot.workspace.active !== 'local'
            ? t('drawer.tool.remoteNoAgents')
            : t('drawer.tool.noAvailableAgents')}
        </p>
      ) : null}
      {grid ? (
        <AgentGrid agents={agents} isOn={(a) => ext.usedBy.includes(a.id)} t="u" onToggle={(a) => give(a, !ext.usedBy.includes(a.id))} />
      ) : null}
      {(grid ? [] : agents).map((a) => {
        const on = ext.usedBy.includes(a.id);
        const place = placeFor(ext, a);
        const rulesHint = ext.kind === 'rules' ? rulesHintFor(a, on, rulesEmpty, t) : null;
        return (
          <label key={a.id} className="flex min-h-13 cursor-pointer items-center gap-3 border-b py-2 last:border-b-0">
            <span className="grid w-7 shrink-0 place-items-center">
              <AgentPic id={a.canonicalId} icon={a.icon} w={24} s={on ? 'idle' : 'off'} />
            </span>
            <span className="min-w-0 flex-1">
              <span className="block truncate font-medium">{a.name}</span>
              {place ? (
                <span className="block truncate font-mono text-[12px] text-muted-foreground" title={place}>
                  {place}
                </span>
              ) : null}
              {rulesHint ? (
                <span className="block text-[12px] text-muted-foreground">{rulesHint}</span>
              ) : null}
            </span>
            <Switch
              checked={on}
              aria-label={a.name}
              data-t={`u:${a.id}`}
              onCheckedChange={(next) => give(a, next)}
            />
          </label>
        );
      })}
    </section>
  );
}

function ToolRow({ tool }: { tool: UiTool }) {
  const [open, setOpen] = useState(false);
  return (
    <li className="border-b last:border-b-0">
      <button
        type="button"
        aria-expanded={open}
        className="block w-full py-2.5 text-left"
        onClick={() => setOpen(!open)}
      >
        <span className="block font-mono text-[13px] break-all">{tool.name}</span>
        {tool.note ? (
          <span
            className={`mt-0.5 block text-[13px] leading-5 break-words whitespace-pre-line text-muted-foreground ${open ? '' : 'line-clamp-2'}`}
          >
            {tool.note.trim()}
          </span>
        ) : null}
      </button>
    </li>
  );
}

function McpTools({ ext, apply }: { ext: UiExtension; apply: Apply }) {
  const { t, plural } = useI18n();
  const [all, setAll] = useState(false);
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState('');
  const [testedCount, setTestedCount] = useState<number | null>(null);
  const wasTryingRef = useRef(false);
  // Every snapshot brings a new list, and one that comes within the same frame must not call this off.
  const count = ext.tools && !ext.problem ? ext.tools.length : null;

  useEffect(() => {
    const prev = wasTryingRef.current;
    wasTryingRef.current = ext.trying;
    if (prev && !ext.trying && count !== null) {
      const raf = requestAnimationFrame(() => {
        setTestedCount(count);
        setOpen(true);
      });
      const timer = window.setTimeout(() => setTestedCount(null), 4000);
      return () => {
        cancelAnimationFrame(raf);
        window.clearTimeout(timer);
      };
    }
  }, [ext.trying, count]);

  const q = query.trim().toLowerCase();
  const found = (ext.tools ?? []).filter((t) => `${t.name} ${t.note}`.toLowerCase().includes(q));
  const shown = all || q ? found : found.slice(0, FIRST);
  return (
    <section>
      {testedCount !== null && !ext.trying ? (
        <p role="status" className="async-reveal flex items-center gap-1.5 pb-1.5 text-[12.5px] text-success tabular-nums">
          <CheckIcon className="size-3.5" />
          {plural(testedCount, {
            one: 'drawer.tool.connectedToolsOne',
            other: 'drawer.tool.connectedToolsOther',
          })}
        </p>
      ) : null}
      {!ext.tools && ext.trying ? (
        <Waiting label={t('drawer.tool.testingConnection')} />
      ) : !ext.tools ? (
        <div className="flex items-center justify-between gap-3 py-2.5">
          <span className="text-[13px] text-muted-foreground">
            {ext.local ? t('drawer.tool.untestedLocal') : t('drawer.tool.untestedRemote')}
          </span>
          <Button
            size="sm"
            variant="secondary"
            data-t="mcp-try"
            className="shrink-0"
            onClick={() => apply(bridge.mcpTry(ext.id))}
          >
            {t('drawer.tool.testConnection')}
          </Button>
        </div>
      ) : (
        <Fold
          t="tools"
          title={t('drawer.tool.availableTools')}
          summary={plural(ext.tools.length, { one: 'agents.toolCountOne', other: 'agents.toolCountOther' })}
          open={open}
          onOpenChange={setOpen}
        >
          <div className="flex min-h-8 items-center">
            {ext.trying ? (
              <span role="status" className="inline-flex items-center gap-1.5 text-[12px] text-muted-foreground">
                <Cells size={13} />
                {t('drawer.tool.testing')}
              </span>
            ) : (
              <Button
                variant="ghost"
                size="sm"
                data-t="mcp-try"
                className="-ml-2.5 text-muted-foreground"
                onClick={() => apply(bridge.mcpTry(ext.id))}
              >
                {t('drawer.tool.retest')}
              </Button>
            )}
          </div>
          <div className={`transition-opacity duration-150 ${ext.trying ? 'pointer-events-none opacity-55' : ''}`}>
          {ext.tools.length > FIRST * 2 ? (
            <div className="pb-1.5">
              <Input.Group size="sm">
                <Input.Addon>
                  <SearchIcon className="size-4" />
                </Input.Addon>
                <Input
                  data-t="tool-search"
                  placeholder={t('common.search')}
                  aria-label={t('drawer.kit.searchAria')}
                  value={query}
                  onChange={(e) => setQuery(e.target.value)}
                />
              </Input.Group>
            </div>
          ) : null}
          <ul data-t="mcp-tools">
            {shown.map((tool) => (
              <ToolRow key={tool.name} tool={tool} />
            ))}
          </ul>
          {shown.length < found.length ? (
            <Button variant="ghost" size="sm" className="-ml-2.5 mt-1 text-muted-foreground" onClick={() => setAll(true)}>
              {plural(found.length - shown.length, {
                one: 'changes.showRemainingOne',
                other: 'changes.showRemainingOther',
              })}
            </Button>
          ) : null}
          {found.length === 0 ? (
            <p className="py-3 text-[13px] text-muted-foreground">{q ? t('common.noResults') : t('drawer.tool.noTools')}</p>
          ) : null}
          </div>
        </Fold>
      )}
    </section>
  );
}

function McpOAuthSection({
  ext,
  apply,
  onOpenExternalUrl,
}: {
  ext: UiExtension;
  apply: Apply;
  onOpenExternalUrl: (url: string) => void;
}) {
  const { t } = useI18n();
  const oauth = ext.oauth;
  const [busy, setBusy] = useState(false);
  const [authId, setAuthId] = useState<string | null>(null);
  const [verificationUri, setVerificationUri] = useState<string | null>(null);
  const [loopbackHandleId, setLoopbackHandleId] = useState<string | null>(null);
  const [callbackInput, setCallbackInput] = useState('');
  useDraft(callbackInput.trim() !== '');
  const [statusText, setStatusText] = useState<string | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [pendingGrant, setPendingGrant] = useState<{
    stage: 'authorize' | 'finish';
    pluginId: string;
    hosts: string[];
    callbackUrl?: string;
    message: string | null;
  } | null>(null);

  const activeHandleRef = useRef<string | null>(null);
  const finishingRef = useRef(false);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      if (activeHandleRef.current) {
        void bridge.vendorAuthCancelLoopback(activeHandleRef.current);
        activeHandleRef.current = null;
      }
    };
  }, []);

  const finishOAuth = useCallback(
    async (
      targetCallback: string,
      grantPluginId: string | null = null,
      grantHosts: string[] | null = null,
    ) => {
      if (!authId || finishingRef.current) return;
      finishingRef.current = true;
      setBusy(true);
      setProblem(null);
      try {
        const res = await bridge.mcpOAuthFinish({
          serverId: ext.id,
          authId,
          callbackUrl: targetCallback,
          grantPluginId,
          grantHosts,
        });
        if (!mountedRef.current) return;
        if (res.kind === 'hostGrantRequired') {
          setPendingGrant({
            stage: 'finish',
            pluginId: res.pluginId,
            hosts: res.hosts,
            callbackUrl: targetCallback,
            message: res.message,
          });
          setStatusText(null);
        } else {
          setPendingGrant(null);
          setAuthId(null);
          setVerificationUri(null);
          setLoopbackHandleId(null);
          activeHandleRef.current = null;
          setCallbackInput('');
          setStatusText(res.message);
          apply(Promise.resolve(res.snapshot));
        }
      } catch (err) {
        if (mountedRef.current) setProblem(String(err));
      } finally {
        finishingRef.current = false;
        if (mountedRef.current) setBusy(false);
      }
    },
    [authId, ext.id, apply],
  );

  const startOAuth = useCallback(
    async (grantPluginId: string | null = null, grantHosts: string[] | null = null) => {
      if (activeHandleRef.current) {
        void bridge.vendorAuthCancelLoopback(activeHandleRef.current);
        activeHandleRef.current = null;
      }
      setBusy(true);
      setProblem(null);
      setPendingGrant(null);
      setStatusText(null);
      setAuthId(null);
      setVerificationUri(null);
      setLoopbackHandleId(null);
      setCallbackInput('');
      try {
        const res = await bridge.mcpOAuthStart(ext.id, grantPluginId, grantHosts);
        if (!mountedRef.current) {
          if (res.kind === 'ready' && res.loopbackHandleId) {
            void bridge.vendorAuthCancelLoopback(res.loopbackHandleId);
          }
          return;
        }
        if (res.kind === 'hostGrantRequired') {
          setPendingGrant({
            stage: 'authorize',
            pluginId: res.pluginId,
            hosts: res.hosts,
            message: res.message,
          });
        } else {
          setAuthId(res.authId);
          setVerificationUri(res.verificationUri);
          setLoopbackHandleId(res.loopbackHandleId);
          activeHandleRef.current = res.loopbackHandleId;
          setStatusText(
            res.loopbackError ??
              (res.loopbackPort
                ? t('drawer.tool.oauthLoopbackPort', { port: res.loopbackPort })
                : t('drawer.tool.oauthInBrowser')),
          );
          onOpenExternalUrl(res.verificationUri);
        }
      } catch (err) {
        if (mountedRef.current) setProblem(String(err));
      } finally {
        if (mountedRef.current) setBusy(false);
      }
    },
    [ext.id, onOpenExternalUrl, t],
  );

  useEffect(() => {
    if (!loopbackHandleId) return;
    const timer = window.setInterval(() => {
      void bridge.vendorAuthPollLoopback(loopbackHandleId).then((ev) => {
        if (!mountedRef.current) return;
        if (ev.status === 'received') {
          activeHandleRef.current = null;
          setLoopbackHandleId(null);
          setCallbackInput(ev.target);
          setStatusText(t('drawer.tool.oauthCallbackReceived'));
          void finishOAuth(ev.target);
        } else if (ev.status === 'timeout') {
          activeHandleRef.current = null;
          setLoopbackHandleId(null);
          setStatusText(t('drawer.tool.oauthLoopbackTimeout'));
        } else if (ev.status === 'error') {
          activeHandleRef.current = null;
          setLoopbackHandleId(null);
          setStatusText(t('drawer.tool.oauthLoopbackError', { error: ev.error }));
        }
      });
    }, 600);
    return () => window.clearInterval(timer);
  }, [loopbackHandleId, finishOAuth, t]);

  const handleLogout = async () => {
    setBusy(true);
    setProblem(null);
    setStatusText(null);
    try {
      const snap = await bridge.mcpOAuthLogout(ext.id);
      apply(Promise.resolve(snap));
    } catch (err) {
      setProblem(String(err));
    } finally {
      setBusy(false);
    }
  };

  if (!oauth) return null;

  return (
    <section className="space-y-2">
      <Sub>{t('drawer.tool.oauthHeading')}</Sub>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="min-w-0">
          <span
            className={`text-[13.5px] font-medium ${
              oauth.dead
                ? 'text-destructive'
                : oauth.signedIn
                  ? 'text-success'
                  : 'text-muted-foreground'
            }`}
          >
            {oauth.dead
              ? t('drawer.tool.oauthExpired')
              : oauth.signedIn
                ? t('drawer.tool.oauthSignedIn')
                : t('drawer.tool.oauthSignedOut')}
          </span>
          {oauth.issuer ? (
            <span className="block truncate font-mono text-[12px] text-muted-foreground">
              {oauth.issuer}
            </span>
          ) : null}
        </div>
        <div className="flex items-center gap-2">
          <Button
            size="sm"
            variant={oauth.signedIn && !oauth.dead ? 'secondary' : 'default'}
            data-t="mcp-oauth-login"
            loading={busy && !pendingGrant}
            onClick={() => void startOAuth()}
          >
            {oauth.signedIn ? t('drawer.tool.oauthReauth') : t('drawer.tool.oauthSignIn')}
          </Button>
          {oauth.signedIn ? (
            <Button
              size="sm"
              variant="ghost"
              data-t="mcp-oauth-logout"
              className="text-muted-foreground hover:text-destructive"
              onClick={() => void handleLogout()}
            >
              <LogOutIcon className="size-3.5" />
              {t('drawer.tool.oauthSignOut')}
            </Button>
          ) : null}
        </div>
      </div>

      {pendingGrant ? (
        <Notice
          tone="warn"
          action={
            <Button
              size="sm"
              variant="secondary"
              data-t="mcp-oauth-grant"
              loading={busy}
              onClick={() => {
                if (pendingGrant.stage === 'authorize') {
                  void startOAuth(pendingGrant.pluginId, pendingGrant.hosts);
                } else {
                  void finishOAuth(
                    pendingGrant.callbackUrl ?? callbackInput,
                    pendingGrant.pluginId,
                    pendingGrant.hosts,
                  );
                }
              }}
            >
              <ShieldCheckIcon className="size-3.5" />
              {t('drawer.vendor.grantAndContinue')}
            </Button>
          }
        >
          {t('drawer.tool.oauthGrantNotice', { hosts: pendingGrant.hosts.join(t('common.listSep')) })}
        </Notice>
      ) : null}

      {verificationUri ? (
        <div className="space-y-2 rounded-lg border bg-muted/25 p-3">
          <div className="flex flex-wrap items-center gap-2">
            <Button size="sm" onClick={() => onOpenExternalUrl(verificationUri)}>
              {t('drawer.tool.oauthOpenBrowser')}
              <ExternalLinkIcon className="size-3.5" />
            </Button>
          </div>
          <div className="flex items-center gap-2">
            <Input
              data-t="mcp-oauth-callback"
              placeholder={t('drawer.tool.oauthCallbackPlaceholder')}
              value={callbackInput}
              onChange={(e) => setCallbackInput(e.target.value)}
            />
            <Button
              variant="secondary"
              disabled={!callbackInput.trim()}
              loading={busy}
              onClick={() => void finishOAuth(callbackInput)}
            >
              {t('common.done')}
            </Button>
          </div>
        </div>
      ) : null}

      {problem ? (
        <Notice tone="danger">{problem}</Notice>
      ) : loopbackHandleId ? (
        <Waiting label={statusText ?? t('drawer.tool.oauthWaiting')} />
      ) : statusText && !pendingGrant ? (
        <Notice tone="muted">{statusText}</Notice>
      ) : null}
    </section>
  );
}

function Connection({ ext }: { ext: UiExtension }) {
  const { t } = useI18n();
  if (!ext.note) return null;
  // Before the first test the command is what has to be judged, and a missing key is what keeps it from working.
  const toCheck = (ext.local && !ext.tools) || ext.keys.some((key) => !key.given);
  return (
    <Fold
      t="connection"
      title={ext.local ? t('drawer.tool.launchCommand') : t('drawer.tool.serverUrl')}
      summary={<span className="font-mono text-[12px]">{ext.note}</span>}
      defaultOpen={toCheck}
    >
      <p className="selectable rounded-lg bg-muted/70 px-3 py-2.5 font-mono text-[12.5px] leading-5 break-all">{ext.note}</p>
      {ext.keys.length > 0 ? (
        <ul className="pt-1.5">
          {ext.keys.map((key) => (
            <li key={key.name} className="flex min-h-9 items-center gap-2.5">
              <KeyRoundIcon className="size-3.5 shrink-0 text-muted-foreground" />
              <span className="min-w-0 truncate font-mono text-[12.5px]">{key.name}</span>
              <span className={`ml-auto flex shrink-0 items-center gap-1 text-[13px] ${key.given ? 'text-success' : 'text-warning'}`}>
                {key.given ? <CheckIcon className="size-3.5" /> : null}
                {key.given ? t('drawer.tool.configured') : t('drawer.tool.notConfigured')}
              </span>
            </li>
          ))}
        </ul>
      ) : null}
    </Fold>
  );
}

function Standing({ ext }: { ext: UiExtension }) {
  const { t, plural } = useI18n();
  if (ext.kind !== 'mcp') return null;
  const given = ext.keys.filter((key) => key.given).length;
  return (
    <Facts
      items={[
        {
          label: t('drawer.tool.availableTools'),
          value: ext.tools
            ? plural(ext.tools.length, { one: 'agents.toolCountOne', other: 'agents.toolCountOther' })
            : t('drawer.tool.untested'),
        },
        ...(ext.keys.length > 0
          ? [
              {
                label: t('drawer.newVendor.tagKey'),
                value: t('drawer.tool.keysGiven', { given, total: ext.keys.length }),
                tone: given < ext.keys.length ? ('warn' as const) : undefined,
              },
            ]
          : []),
        ...(ext.lazy !== null
          ? [
              {
                label: t('drawer.tool.loadingMode'),
                value: ext.lazy ? t('drawer.tool.loadOnDemand') : t('drawer.tool.loadAlways'),
              },
            ]
          : []),
      ]}
    />
  );
}

function SkillMarkdown({ id }: { id: string }) {
  const { t } = useI18n();
  const { answer, problem } = useAsked(id, () => bridge.skillText(id));
  if (problem || answer === null) return <p className="py-2 text-[13px] text-muted-foreground">{t('drawer.tool.skillDocFailed')}</p>;
  if (answer === undefined) return <Waiting label={t('drawer.tool.skillDocLoading')} />;
  return (
    <pre className="selectable mt-1 rounded-lg border bg-muted/50 px-3 py-2.5 font-mono text-[12px] leading-5 break-words whitespace-pre-wrap">
      {answer}
    </pre>
  );
}

function Loading({ ext, apply }: { ext: UiExtension; apply: Apply }) {
  const { t } = useI18n();
  if (ext.lazy === null) return null;
  return (
    <Fold
      t="loading"
      title={t('drawer.tool.loadingMode')}
      summary={ext.lazy ? t('drawer.tool.loadOnDemand') : t('drawer.tool.loadAlways')}
    >
      <Seg
        label={t('drawer.tool.loadingMode')}
        t="lazy"
        v={ext.lazy ? 'need' : 'all'}
        opts={[
          ['all', t('drawer.tool.loadAlways')],
          ['need', t('drawer.tool.loadOnDemand')],
        ]}
        on={(v) => apply(bridge.extSetLazy(ext.key, v === 'need'))}
      />
      <p className="pt-2 text-[13px] text-muted-foreground">
        {ext.lazy ? t('drawer.tool.loadOnDemandNote') : t('drawer.tool.loadAlwaysNote')}
      </p>
    </Fold>
  );
}

function InKits({ ext, snapshot, apply }: { ext: UiExtension; snapshot: UiSnapshot; apply: Apply }) {
  const { t } = useI18n();
  if (snapshot.kits.length === 0) return null;
  const inside = snapshot.kits.filter((kit) => kit.items.includes(ext.key)).map((kit) => kit.name);
  return (
    <Fold t="kits" title={t('drawer.tool.inKits')} summary={inside.join(t('common.listSep')) || t('drawer.tool.inNoKit')}>
      <div className="flex flex-wrap gap-x-5 gap-y-2.5 py-1.5">
        {snapshot.kits.map((kit) => (
          <label key={kit.id} className="flex max-w-full cursor-pointer items-center gap-2">
            <Checkbox
              data-t={`inkit:${kit.id}`}
              label={kit.name}
              checked={kit.items.includes(ext.key)}
              onCheckedChange={() => apply(bridge.kitSave({ ...kit, items: toggled(kit.items, ext.key) }))}
            />
            <span className="truncate">{kit.name}</span>
          </label>
        ))}
      </div>
    </Fold>
  );
}

export function KindTile({ children }: { children: ReactNode }) {
  return (
    <span className="grid size-9 shrink-0 place-items-center rounded-[10px] bg-secondary text-foreground [&_svg]:size-[18px]">
      {children}
    </span>
  );
}

export function ToolDrawer({
  ext,
  snapshot,
  apply,
  onClose,
  onOpenExternalUrl,
}: {
  ext: UiExtension;
  snapshot: UiSnapshot;
  apply: Apply;
  onClose: () => void;
  onOpenExternalUrl: (url: string) => void;
}) {
  const { locale, t } = useI18n();
  const { label, icon } = kindOf(ext.kind, locale);

  return (
    <Frame
      pic={<KindTile>{icon}</KindTile>}
      title={ext.name}
      sub={
        ext.source ? (
          <button
            type="button"
            data-t="source"
            className="inline-flex max-w-full items-center gap-1 hover:text-foreground"
            onClick={() => onOpenExternalUrl(ext.source!.url)}
          >
            <span className="truncate">
              {label} · {ext.source.name}
            </span>
            <ExternalLinkIcon className="size-3 shrink-0" />
          </button>
        ) : (
          `${label}${ext.kind === 'mcp' ? ` · ${ext.local ? t('drawer.tool.local') : t('drawer.tool.remote')}` : ''}`
        )
      }
      foot={
        ext.removable ? (
          <Button
            variant="ghost"
            size="sm"
            data-t={`rm:${ext.key}`}
            className="-ml-2 text-destructive hover:text-destructive"
            onClick={() => {
              apply(bridge.extScheduleRemove(ext.key, ext.name));
              onClose();
            }}
          >
            <Trash2Icon className="size-4" />
            {t('common.delete')}
          </Button>
        ) : undefined
      }
    >
      {ext.kind === 'skill' && ext.note ? <p className="selectable line-clamp-5 pt-1 leading-6 break-words">{ext.note}</p> : null}
      {ext.kind === 'mcp' && ext.oauth ? (
        <McpOAuthSection ext={ext} apply={apply} onOpenExternalUrl={onOpenExternalUrl} />
      ) : null}
      {ext.problem ? (
        <Notice
          tone="danger"
          action={
            <Button
              size="sm"
              variant="secondary"
              className="-my-1.5"
              data-t={`try:${ext.id}`}
              loading={ext.trying}
              onClick={() => apply(bridge.mcpTry(ext.id))}
            >
              {t('common.retry')}
            </Button>
          }
        >
          {t('drawer.tool.connectFailed', { problem: ext.problem })}
        </Notice>
      ) : null}
      {ext.local && ext.kind === 'mcp' ? <Notice tone="warn">{t('drawer.tool.localServerNotice')}</Notice> : null}
      <Users ext={ext} snapshot={snapshot} apply={apply} />
      <Standing ext={ext} />
      {ext.kind === 'mcp' && !ext.problem ? <McpTools ext={ext} apply={apply} /> : null}
      {ext.kind === 'mcp' ? <Connection key={ext.key} ext={ext} /> : null}
      {ext.kind === 'skill' ? (
        <Fold t="skill-text" title={t('drawer.tool.skillDoc')}>
          <SkillMarkdown id={ext.id} />
        </Fold>
      ) : null}
      <Loading ext={ext} apply={apply} />
      <InKits ext={ext} snapshot={snapshot} apply={apply} />
    </Frame>
  );
}

export function RulesDrawer({
  ext,
  snapshot,
  apply,
  pendingLeave,
  onLeave,
}: {
  ext: UiExtension;
  snapshot: UiSnapshot;
  apply: Apply;
  pendingLeave?: boolean;
  onLeave?: () => void;
}) {
  const { locale, t } = useI18n();
  const saved = snapshot.rulesText;
  const [text, setText] = useState(saved);
  const [from, setFrom] = useState(saved);
  const [savedNotice, setSavedNotice] = useState(false);
  const savedTimerRef = useRef<number | null>(null);
  // Saved here or changed elsewhere: follow, unless the operator is in the middle of writing.
  if (from !== saved) {
    setFrom(saved);
    if (text === from) setText(saved);
  }
  const dirty = text !== saved;
  const settle = useDraft(dirty);
  useEffect(() => () => {
    if (savedTimerRef.current !== null) window.clearTimeout(savedTimerRef.current);
  }, []);

  const save = useCallback(() => {
    if (!dirty) return;
    settle();
    apply(bridge.rulesSave(text));
    setSavedNotice(true);
    if (savedTimerRef.current !== null) window.clearTimeout(savedTimerRef.current);
    savedTimerRef.current = window.setTimeout(() => {
      savedTimerRef.current = null;
      setSavedNotice(false);
    }, 2000);
  }, [dirty, text, apply, settle]);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 's') {
        e.preventDefault();
        save();
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [save]);

  const { label, icon } = kindOf('rules', locale);
  return (
    <Frame
      pic={<KindTile>{icon}</KindTile>}
      title={t('drawer.rules.title')}
      sub={`${label} · ${ext.name}`}
      foot={
        <div className="min-w-0 flex-1">
          {pendingLeave && dirty ? (
            <Notice
              tone="warn"
              action={
                <div className="-my-1 flex shrink-0 gap-1.5">
                  <Button size="sm" variant="ghost" data-t="rules-discard" onClick={onLeave}>
                    {t('drawer.rules.discard')}
                  </Button>
                  <Button
                    size="sm"
                    data-t="rules-save-leave"
                    onClick={() => {
                      apply(bridge.rulesSave(text));
                      onLeave?.();
                    }}
                  >
                    {t('drawer.rules.saveAndLeave')}
                  </Button>
                </div>
              }
            >
              {t('drawer.rules.unsavedNotice')}
            </Notice>
          ) : null}
          <div className="flex items-center justify-between gap-3">
            <span className="text-[13px] text-muted-foreground">
              {dirty ? t('drawer.rules.unsavedHint') : savedNotice ? t('common.saved') : ''}
            </span>
            <Button className="ml-auto" data-t="rules-save" disabled={!dirty} onClick={save}>
              {t('common.save')}
            </Button>
          </div>
        </div>
      }
    >
      <Notice tone="muted">{t('drawer.rules.infoNotice')}</Notice>
      <textarea
        aria-label={t('drawer.rules.textareaAria')}
        data-t="rules-text"
        value={text}
        placeholder={t('drawer.rules.textareaPlaceholder')}
        spellCheck={false}
        className="mt-1 block h-60 w-full resize-y rounded-lg border border-input bg-background px-3 py-2.5 font-mono text-[13px] leading-relaxed shadow-xs outline-none focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/30 dark:bg-input/30"
        onChange={(e) => setText(e.target.value)}
      />
      <Users ext={ext} snapshot={snapshot} apply={apply} title={t('drawer.rules.scopeTitle')} />
    </Frame>
  );
}
