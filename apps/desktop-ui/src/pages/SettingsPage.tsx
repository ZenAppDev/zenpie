import { useEffect, useId, useRef, useState, type ReactNode } from 'react';
import {
  ChevronDownIcon,
  ChevronRightIcon,
  ExternalLinkIcon,
  FolderOpenIcon,
  PlusIcon,
  RefreshCwIcon,
  RotateCwIcon,
  Trash2Icon,
} from 'lucide-react';
import { Button } from '@/components/panelui/button';
import { Input } from '@/components/panelui/input';
import { Switch } from '@/components/panelui/switch';
import { BrandLogo } from '../art';
import { Facts, Line, Notice, Seg, Sub } from '../components/shared';
import { useCompanionSupport } from '../components/use-assistants';
import { installGatewayLabel, localGatewayText } from '../format';
import { useI18n } from '../i18n';
import type { LocalePreference, UiInstalledPlugin, UiOtaComponentState, UiOtaPrefs, UiSnapshot } from '../types';

const splitHosts = (list: string) => [...new Set(list.split(/[,，\s]+/).filter(Boolean))];

export type SettingsSection = 'plugins' | 'network' | 'sync' | 'general';

function SectionHeader({
  title,
  actions,
  first = false,
}: {
  title: ReactNode;
  actions?: ReactNode;
  first?: boolean;
}) {
  return (
    <div className={first ? 'pt-1 pb-3' : 'pt-5 pb-3'}>
      <div className="flex min-h-8 flex-wrap items-center justify-between gap-2">
        <Sub flush>{title}</Sub>
        {actions ? <div className="flex items-center gap-2">{actions}</div> : null}
      </div>
    </div>
  );
}

function PluginsSection({
  snapshot,
  managedPlugin,
  onManagePlugin,
  onSyncIndex,
  onApplyUpdates,
  onTogglePlugin,
  onRemovePlugin,
}: {
  snapshot: UiSnapshot;
  managedPlugin: string | null;
  onManagePlugin: (id: string | null) => void;
  onSyncIndex: () => void;
  onApplyUpdates: () => void;
  onTogglePlugin: (id: string, host: 'local' | 'gateway', enabled: boolean) => void;
  onRemovePlugin: (id: string, host: 'local' | 'gateway') => void;
}) {
  const { t, plural } = useI18n();
  const [confirmRemove, setConfirmRemove] = useState<string | null>(null);
  const updatable = snapshot.plugins.filter((p) => p.hasUpdate).length;
  const supported = useCompanionSupport(snapshot.plugins);
  const canManage = (p: UiInstalledPlugin) =>
    p.companion && supported.includes(p.companion) && confirmRemove !== `${p.host}:${p.id}`;

  return (
    <div>
      <SectionHeader
        first
        title={
          <>
            {t('settings.plugins.title')}
            {snapshot.plugins.length > 0 ? (
              <span className="ml-1.5 font-normal text-muted-foreground tabular-nums">
                {snapshot.plugins.length}
              </span>
            ) : null}
          </>
        }
        actions={
          <>
            {updatable > 0 ? (
              <Button
                size="sm"
                data-t="plugins-update-all"
                loading={Boolean(snapshot.pluginsUpdating)}
                onClick={onApplyUpdates}
              >
                {plural(updatable, {
                  one: 'settings.plugins.updateAllOne',
                  other: 'settings.plugins.updateAllOther',
                })}
              </Button>
            ) : null}
            <Button
              size="sm"
              variant="ghost"
              data-t="plugins-sync"
              aria-label={t('settings.plugins.checkIndex')}
              loading={snapshot.indexLoading}
              disabled={Boolean(snapshot.pluginsUpdating)}
              className="-mr-2.5 text-muted-foreground"
              onClick={onSyncIndex}
            >
              <RefreshCwIcon className="size-3.5" />
              {t('settings.plugins.checkIndex')}
            </Button>
          </>
        }
      />

      {snapshot.plugins.length > 0 ? (
        <div className="divide-y border-y">
          {snapshot.plugins.map((p) => {
            const manageable = Boolean(canManage(p));
            const toggleManage = () => onManagePlugin(managedPlugin === p.id ? null : p.id);
            const info = (
              <>
                <span className="grid size-7 shrink-0 place-items-center">
                  <BrandLogo hint={p.name} icon={p.icon} w={20} marks={snapshot.marks} />
                </span>
                <div className="min-w-0 flex-1">
                  <div className="flex items-center gap-2">
                    <span className="truncate font-medium">{p.name}</span>
                    <span className="font-mono text-[12px] text-muted-foreground">v{p.version}</span>
                    <span className="rounded-sm bg-secondary px-1.5 py-0.5 text-[12px] text-muted-foreground">
                      {p.host === 'local' ? t('settings.plugins.hostLocal') : t('settings.plugins.hostGateway')}
                    </span>
                    {p.hasUpdate ? (
                      <span className="rounded-sm bg-success-soft px-1.5 py-0.5 text-[12px] text-success">
                        {t('settings.plugins.updateAvailable')}
                      </span>
                    ) : null}
                  </div>
                  <div className="mt-0.5 flex items-center gap-2.5 text-[12px] text-muted-foreground">
                    <span className="font-mono">{p.id}</span>
                    <span>
                      {p.stateLabel || (p.active ? t('settings.plugins.running') : t('settings.plugins.disabled'))}
                    </span>
                  </div>
                </div>
              </>
            );
            return (
              <div
                key={`${p.host}:${p.id}`}
                data-drawer-row={manageable ? '' : undefined}
                className={`flex min-h-[52px] items-center justify-between ${manageable
                  ? managedPlugin === p.id ? 'bg-accent' : 'hover:bg-accent/45'
                  : ''}`}
              >
                {manageable ? (
                  <button
                    type="button"
                    aria-label={t('settings.plugins.manageAria', { name: p.name })}
                    aria-expanded={managedPlugin === p.id}
                    onClick={toggleManage}
                    className="flex min-h-[52px] min-w-0 flex-1 cursor-pointer items-center gap-3 py-1.5 pr-3 text-left"
                  >
                    {info}
                  </button>
                ) : (
                  <div className="flex min-w-0 flex-1 items-center gap-3 py-1.5 pr-3">{info}</div>
                )}
                <div className="flex shrink-0 items-center gap-2 py-1.5">
                  {confirmRemove === `${p.host}:${p.id}` ? (
                    <>
                      <Button size="sm" variant="ghost" onClick={() => setConfirmRemove(null)}>
                        {t('settings.plugins.cancel')}
                      </Button>
                      <Button
                        size="sm"
                        variant="destructive"
                        onClick={() => {
                          onRemovePlugin(p.id, p.host);
                          setConfirmRemove(null);
                        }}
                      >
                        {t('settings.plugins.confirmRemove')}
                      </Button>
                    </>
                  ) : (
                    <>
                      {manageable ? (
                        <Button
                          data-t={'manage:' + p.id}
                          size="sm"
                          variant="secondary"
                          className="gap-1 px-2.5"
                          aria-label={t('settings.plugins.manageAria', { name: p.name })}
                          aria-expanded={managedPlugin === p.id}
                          onClick={toggleManage}
                        >
                          {t('settings.plugins.manage')}
                          <ChevronRightIcon className="size-3.5 opacity-60" />
                        </Button>
                      ) : null}
                      <Switch
                        checked={p.enabled}
                        pending={Boolean(p.updating)}
                        aria-label={p.name}
                        onCheckedChange={(on) => onTogglePlugin(p.id, p.host, on)}
                      />
                      <Button
                        size="icon-sm"
                        variant="ghost"
                        disabled={Boolean(p.updating)}
                        aria-label={t('settings.plugins.removeAria', { name: p.name })}
                        className="text-muted-foreground hover:text-destructive"
                        onClick={() => setConfirmRemove(`${p.host}:${p.id}`)}
                      >
                        <Trash2Icon className="size-3.5" />
                      </Button>
                    </>
                  )}
                </div>
              </div>
            );
          })}
        </div>
      ) : (
        <p className="rounded-xl border border-dashed px-4 py-6 text-center text-[13px] text-muted-foreground">
          {t('settings.plugins.empty')}
        </p>
      )}
    </div>
  );
}

/** The addresses that skip the proxy, as chips. Editing takes their place in the same row. */
function NoProxyList({ value, disabled, onSave }: { value: string; disabled: boolean; onSave: (hosts: string) => void }) {
  const { t } = useI18n();
  const [draft, setDraft] = useState<string | null>(null);
  const hosts = splitHosts(value);
  const save = () => {
    if (draft === null) return;
    const next = splitHosts(draft).join(',');
    if (next !== hosts.join(',')) onSave(next);
    setDraft(null);
  };
  return (
    <div data-t="no-proxy" className="flex min-h-[52px] items-start gap-3 px-4 py-2">
      <span className="shrink-0 pt-1.5 text-[13px] text-muted-foreground">{t('settings.network.noProxy')}</span>
      {draft === null ? (
        <>
          <ul className="flex min-w-0 flex-1 flex-wrap gap-1.5 pt-1">
            {hosts.map((host) => (
              <li key={host} title={host} className="max-w-full truncate rounded-md bg-secondary px-2 font-mono text-[12px] leading-6 text-secondary-foreground/80">
                {host}
              </li>
            ))}
            {hosts.length === 0 ? <li className="text-[13px] leading-6 text-muted-foreground">{t('settings.network.noProxyEmpty')}</li> : null}
          </ul>
          <Button size="sm" variant="ghost" data-t="net-no-proxy-edit" disabled={disabled} className="-mr-2.5 text-muted-foreground" onClick={() => setDraft(hosts.join(', '))}>
            {t('settings.network.noProxyEdit')}
          </Button>
        </>
      ) : (
        <>
          <Input
            autoFocus
            data-t="net-no-proxy"
            aria-label={t('settings.network.noProxy')}
            placeholder="127.0.0.1, localhost"
            value={draft}
            className="min-w-0 flex-1 font-mono text-[13px]"
            onChange={(e) => setDraft(e.target.value)}
            onKeyDown={(e) => {
              if (e.nativeEvent.isComposing) return;
              if (e.key === 'Enter') save();
              if (e.key === 'Escape') setDraft(null);
            }}
          />
          <div className="-mr-2.5 flex shrink-0 gap-1">
            <Button size="sm" variant="ghost" onClick={() => setDraft(null)}>
              {t('common.cancel')}
            </Button>
            <Button size="sm" variant="secondary" data-t="net-no-proxy-save" onClick={save}>
              {t('common.save')}
            </Button>
          </div>
        </>
      )}
    </div>
  );
}

function NetworkSection({
  snapshot,
  onLoad,
  onSave,
  onTest,
}: {
  snapshot: UiSnapshot;
  onLoad: () => void;
  onSave: (defaultTarget: string, noProxy: string, proxyUrl: string | null) => void;
  onTest: (defaultTarget: string, noProxy: string, proxyUrl: string | null) => void;
}) {
  const { t } = useI18n();
  const net = snapshot.network;
  const activeProfileId = net?.defaultTarget.startsWith('profile:')
    ? net.defaultTarget.slice('profile:'.length) || 'custom'
    : 'custom';
  const customProfile =
    net?.proxies.find((p) => p.id === activeProfileId) ??
    net?.proxies.find((p) => p.id === 'custom') ??
    net?.proxies[0] ??
    null;
  const netMode = net?.defaultTarget.startsWith('profile:')
    ? `profile:${activeProfileId}`
    : (net?.defaultTarget ?? 'system');
  const netProxyUrl = customProfile?.url ?? '';
  const netNoProxy = net?.noProxy ?? '127.0.0.1,localhost';
  const netSig = net ? `${netMode}|${netProxyUrl}|${netNoProxy}` : '';

  const [syncedSig, setSyncedSig] = useState(netSig);
  const [dirty, setDirty] = useState(false);
  const [mode, setMode] = useState<string>(netMode);
  const [proxyUrl, setProxyUrl] = useState<string>(netProxyUrl);
  const [noProxy, setNoProxy] = useState<string>(netNoProxy);
  const [savedTip, setSavedTip] = useState(false);
  const savedTimerRef = useRef<number | null>(null);

  if (net && !dirty && netSig !== syncedSig) {
    setSyncedSig(netSig);
    setMode(netMode);
    setProxyUrl(netProxyUrl);
    setNoProxy(netNoProxy);
  }

  useEffect(() => {
    onLoad();
  }, [onLoad]);

  useEffect(
    () => () => {
      if (savedTimerRef.current !== null) window.clearTimeout(savedTimerRef.current);
    },
    [],
  );

  const isCustomMode = mode.startsWith('profile:');
  const resolvedTarget = isCustomMode ? `profile:${activeProfileId}` : mode;

  const sourceName = (source: string) =>
    source === 'direct'
      ? t('settings.network.mode.direct')
      : source === 'system'
        ? t('settings.network.mode.system')
        : source === 'env'
          ? t('settings.network.mode.env')
          : source.startsWith('profile') || source === 'custom'
            ? t('settings.network.mode.custom')
            : source;

  const handleSave = () => {
    setDirty(false);
    setSyncedSig(netSig);
    onSave(resolvedTarget, noProxy, isCustomMode ? proxyUrl : null);
    showSavedTip();
  };

  /** Saves the list alone: a proxy mode that was picked but not saved stays as it is. */
  const saveNoProxy = (hosts: string) => {
    setNoProxy(hosts);
    onSave(netMode, hosts, netMode.startsWith('profile:') ? netProxyUrl : null);
    showSavedTip();
  };

  const showSavedTip = () => {
    setSavedTip(true);
    if (savedTimerRef.current !== null) window.clearTimeout(savedTimerRef.current);
    savedTimerRef.current = window.setTimeout(() => {
      savedTimerRef.current = null;
      setSavedTip(false);
    }, 2200);
  };

  return (
    <div className="space-y-2">
      <section>
        <SectionHeader first title={t('settings.network.title')} />
        <div>
        <Line n={t('settings.network.proxyMode')}>
          <Seg
            label={t('settings.network.proxyMode')}
            t="net-mode"
            v={isCustomMode ? 'profile:custom' : mode}
            opts={[
              ['system', t('settings.network.mode.system')],
              ['direct', t('settings.network.mode.direct')],
              ['profile:custom', t('settings.network.mode.custom')],
            ]}
            on={(v) => {
              setMode(v === 'profile:custom' ? `profile:${activeProfileId}` : v);
              setDirty(true);
            }}
          />
        </Line>
        {isCustomMode ? (
          <Line n={t('settings.network.proxyUrl')}>
            <Input
              data-t="net-proxy-url"
              aria-label={t('settings.network.proxyUrl')}
              placeholder="http://127.0.0.1:7890"
              value={proxyUrl}
              onChange={(e) => {
                setProxyUrl(e.target.value);
                setDirty(true);
              }}
              className="max-w-md font-mono text-[13px]"
            />
          </Line>
        ) : null}
        </div>
        {net?.effectiveSource ? (
          <Facts
            items={[
              { label: t('settings.network.effective'), value: sourceName(net.effectiveSource) },
              { label: t('settings.network.proxyUrl'), value: net.effectiveProxy || t('settings.network.noProxyUrl') },
              ...(net.testResult?.ok && net.testResult.latencyMs != null
                ? [{ label: t('settings.sync.latency'), value: `${net.testResult.latencyMs} ms` }]
                : []),
            ]}
          />
        ) : null}
        {mode === 'direct' ? null : <NoProxyList value={noProxy} disabled={!net} onSave={saveNoProxy} />}
      </section>

      <div className="flex flex-wrap items-center gap-2.5 pt-2">
        <Button size="sm" data-t="net-save" onClick={handleSave}>
          {t('settings.network.save')}
        </Button>
        <Button
          size="sm"
          variant="secondary"
          data-t="net-test"
          loading={Boolean(net?.testing)}
          onClick={() => onTest(resolvedTarget, noProxy, isCustomMode ? proxyUrl : null)}
        >
          {t('settings.network.test')}
        </Button>
        {savedTip ? <span className="text-[12.5px] text-success">{t('settings.network.saved')}</span> : null}
      </div>

      {net?.testResult ? (
        <Notice tone={net.testResult.ok ? 'ok' : 'danger'}>{net.testResult.message}</Notice>
      ) : null}
    </div>
  );
}

function SyncSection({
  snapshot,
  onSelectWorkspace,
  onRemoveWorkspace,
  onProbeRemote,
  onConnectRemote,
  onSyncAction,
}: {
  snapshot: UiSnapshot;
  onSelectWorkspace: (target: string) => void;
  onRemoveWorkspace: (id: string) => void;
  onProbeRemote: (args: { input?: string; adminUrl?: string; adminKey?: string }) => Promise<void>;
  onConnectRemote: (args: {
    input?: string;
    name?: string;
    inferenceUrl?: string;
    adminUrl?: string;
    adminKey?: string;
    apiKey?: string;
    switchImmediately: boolean;
  }) => Promise<void>;
  onSyncAction: (action: 'fetch' | 'pull' | 'push') => void;
}) {
  const { t, plural } = useI18n();
  const ws = snapshot.workspace;
  const pairing = ws.pairing;
  const sync = snapshot.sync;
  const hideAccounts = snapshot.prefs.hideAccounts;
  const [confirmRemoveWsId, setConfirmRemoveWsId] = useState<string | null>(null);
  const [addingRemote, setAddingRemote] = useState(false);
  const [showManual, setShowManual] = useState(false);
  const [connectInput, setConnectInput] = useState('');
  const [remoteName, setRemoteName] = useState('');
  const [adminUrl, setAdminUrl] = useState('');
  const [inferenceUrl, setInferenceUrl] = useState('');
  const [adminKey, setAdminKey] = useState('');
  const [apiKey, setApiKey] = useState('');
  const [switchImmediately, setSwitchImmediately] = useState(true);
  const [formError, setFormError] = useState<string | null>(null);
  const prevConnectedIdRef = useRef<string | null>(pairing.lastConnectedId);

  useEffect(() => {
    if (pairing.lastConnectedId && pairing.lastConnectedId !== prevConnectedIdRef.current) {
      prevConnectedIdRef.current = pairing.lastConnectedId;
      setAddingRemote(false);
      setShowManual(false);
      setConnectInput('');
      setRemoteName('');
      setAdminUrl('');
      setInferenceUrl('');
      setAdminKey('');
      setApiKey('');
      setFormError(null);
    }
  }, [pairing.lastConnectedId]);

  const handleProbe = async () => {
    setFormError(null);
    try {
      await onProbeRemote({
        input: connectInput.trim() || undefined,
        adminUrl: adminUrl.trim() || undefined,
        adminKey: adminKey.trim() || undefined,
      });
    } catch (err) {
      setFormError(String(err));
    }
  };

  const handleConnect = async () => {
    setFormError(null);
    try {
      await onConnectRemote({
        input: connectInput.trim() || undefined,
        name: remoteName.trim() || undefined,
        inferenceUrl: inferenceUrl.trim() || undefined,
        adminUrl: adminUrl.trim() || undefined,
        adminKey: adminKey.trim() || undefined,
        apiKey: apiKey.trim() || undefined,
        switchImmediately,
      });
    } catch (err) {
      setFormError(String(err));
    }
  };

  const bannerError = formError ?? pairing.connectError ?? pairing.probeError;
  const activeServer = ws.servers.find((srv) => srv.id === ws.active);
  const offline = snapshot.service !== 'connected' && snapshot.service !== 'connecting';

  return (
    <div className="space-y-4">
      <Facts
        items={[
          {
            label: t('settings.sync.currentNode'),
            value: ws.active === 'local' ? t('settings.sync.localService') : (activeServer?.name ?? ws.active),
          },
          activeServer?.latencyMs != null && !offline
            ? { label: t('settings.sync.latency'), value: `${activeServer.latencyMs} ms` }
            : {
                label: t('settings.sync.connection'),
                value: offline
                  ? t('workspace.status.disconnected')
                  : snapshot.service === 'connecting'
                    ? t('workspace.status.connecting')
                    : t('workspace.status.connected'),
                tone: offline ? ('danger' as const) : undefined,
              },
          {
            label: t('settings.sync.statusLabel'),
            value: !sync
              ? t('settings.sync.notInstalled')
              : sync.enabled
                ? t('settings.sync.pending', { local: sync.localAhead, remote: sync.remoteAhead })
                : t('settings.sync.statusDisabled'),
          },
        ]}
      />
      <section>
        <SectionHeader
          first
          title={t('settings.sync.workspacesTitle')}
          actions={
            <Button
              size="sm"
              variant="secondary"
              data-t="ws-add-toggle"
              onClick={() => {
                setFormError(null);
                setAddingRemote((v) => !v);
              }}
            >
              <PlusIcon className="size-3.5" />
              {addingRemote ? t('settings.sync.collapseForm') : t('settings.sync.connectRemote')}
            </Button>
          }
        />

        {addingRemote ? (
          <div className="mb-3 space-y-3 rounded-xl border bg-muted/20 p-4">
            <div className="space-y-1.5">
              <label htmlFor="ws-connect-input" className="block text-[13px] font-medium">
                {t('settings.sync.connectInputLabel')}
              </label>
              <Input
                id="ws-connect-input"
                data-t="ws-connect-input"
                placeholder={t('settings.sync.connectInputPlaceholder')}
                value={connectInput}
                onChange={(e) => {
                  setFormError(null);
                  setConnectInput(e.target.value);
                }}
              />
              <p className="text-[12px] text-muted-foreground">
                {t('settings.sync.connectInputHint')}
              </p>
            </div>

            <div>
              <Button
                type="button"
                size="sm"
                variant="ghost"
                className="-ml-2 text-muted-foreground"
                data-t="ws-manual-toggle"
                onClick={() => setShowManual((v) => !v)}
              >
                {showManual ? (
                  <ChevronDownIcon className="size-3.5" />
                ) : (
                  <ChevronRightIcon className="size-3.5" />
                )}
                {t('settings.sync.manualToggle')}
              </Button>
              {showManual ? (
                <div className="mt-2 grid gap-2.5 sm:grid-cols-2">
                  <Input
                    data-t="ws-manual-name"
                    aria-label={t('settings.sync.manualNameLabel')}
                    placeholder={t('settings.sync.manualNamePlaceholder')}
                    value={remoteName}
                    onChange={(e) => setRemoteName(e.target.value)}
                  />
                  <Input
                    data-t="ws-manual-admin-key"
                    type="password"
                    aria-label={t('settings.sync.manualAdminKeyLabel')}
                    placeholder={t('settings.sync.manualAdminKeyPlaceholder')}
                    value={adminKey}
                    onChange={(e) => setAdminKey(e.target.value)}
                  />
                  <Input
                    data-t="ws-manual-admin-url"
                    aria-label={t('settings.sync.manualAdminUrlLabel')}
                    placeholder={t('settings.sync.manualAdminUrlPlaceholder')}
                    value={adminUrl}
                    onChange={(e) => setAdminUrl(e.target.value)}
                  />
                  <Input
                    data-t="ws-manual-inference-url"
                    aria-label={t('settings.sync.manualInferenceUrlLabel')}
                    placeholder={t('settings.sync.manualInferenceUrlPlaceholder')}
                    value={inferenceUrl}
                    onChange={(e) => setInferenceUrl(e.target.value)}
                  />
                  <Input
                    data-t="ws-manual-api-key"
                    type="password"
                    aria-label={t('settings.sync.manualApiKeyLabel')}
                    placeholder={t('settings.sync.manualApiKeyPlaceholder')}
                    value={apiKey}
                    onChange={(e) => setApiKey(e.target.value)}
                    className="sm:col-span-2"
                  />
                </div>
              ) : null}
            </div>

            <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
              <div className="flex items-center gap-2 text-[13px] text-muted-foreground">
                <Switch
                  data-t="ws-switch-now"
                  checked={switchImmediately}
                  aria-label={t('settings.sync.switchNowAria')}
                  onCheckedChange={setSwitchImmediately}
                />
                <span>{t('settings.sync.switchNow')}</span>
              </div>
              <div className="flex items-center gap-2">
                <Button
                  size="sm"
                  variant="secondary"
                  data-t="ws-probe-btn"
                  loading={pairing.probing}
                  disabled={pairing.connecting || (!connectInput.trim() && !adminUrl.trim())}
                  onClick={() => void handleProbe()}
                >
                  {t('settings.sync.testConnection')}
                </Button>
                <Button
                  size="sm"
                  data-t="ws-connect-btn"
                  loading={pairing.connecting}
                  disabled={pairing.probing || (!connectInput.trim() && !adminUrl.trim() && !inferenceUrl.trim())}
                  onClick={() => void handleConnect()}
                >
                  {t('settings.sync.connectAndSave')}
                </Button>
              </div>
            </div>

            {bannerError ? (
              <Notice tone="danger">{bannerError}</Notice>
            ) : pairing.probeOk ? (
              <Notice tone="ok">
                {plural(
                  pairing.probeOk.modelCount,
                  { one: 'settings.sync.probeOkOne', other: 'settings.sync.probeOkOther' },
                  { version: pairing.probeOk.version, latencyMs: pairing.probeOk.latencyMs },
                )}
              </Notice>
            ) : null}
          </div>
        ) : null}

        <div className="divide-y border-y">
          <div className="flex min-h-[52px] items-center justify-between gap-3 py-1.5">
            <div className="min-w-0">
              <div className="flex items-center gap-2">
                <span className="font-medium">{t('settings.sync.localService')}</span>
                {ws.active === 'local' ? (
                  <span className="rounded bg-success-soft px-1.5 py-0.5 text-[12px] text-success">
                    {t('settings.sync.currentBadge')}
                  </span>
                ) : null}
              </div>
              <span className="block truncate font-mono text-[12px] text-muted-foreground" title={ws.localUrl || 'http://127.0.0.1:3625'}>
                {ws.localUrl || 'http://127.0.0.1:3625'}
              </span>
            </div>
            {ws.active !== 'local' ? (
              <Button size="sm" variant="secondary" onClick={() => onSelectWorkspace('local')}>
                {t('settings.sync.switchAction')}
              </Button>
            ) : null}
          </div>
          {ws.servers.map((srv) => {
            const isActiveSrv = ws.active === srv.id;
            const confirming = confirmRemoveWsId === srv.id;
            return (
              <div key={srv.id} className="flex min-h-[52px] items-center justify-between gap-3 py-1.5">
                <div className="min-w-0">
                  <div className="flex items-center gap-2">
                    <span className="truncate font-medium" title={srv.name}>
                      {srv.name}
                    </span>
                    {isActiveSrv ? (
                      <span className="rounded bg-success-soft px-1.5 py-0.5 text-[12px] text-success">
                        {t('settings.sync.currentBadge')}
                      </span>
                    ) : null}
                    {srv.latencyMs != null ? (
                      <span className="text-[12px] text-muted-foreground tabular-nums">{srv.latencyMs} ms</span>
                    ) : null}
                  </div>
                  <span
                    className="block truncate font-mono text-[12px] text-muted-foreground"
                    title={hideAccounts ? undefined : srv.inferenceUrl}
                  >
                    {hideAccounts ? '••••' : srv.inferenceUrl}
                  </span>
                </div>
                <div className="flex shrink-0 items-center gap-2">
                  {!isActiveSrv && !confirming ? (
                    <Button size="sm" variant="secondary" onClick={() => onSelectWorkspace(srv.id)}>
                      {t('settings.sync.switchAction')}
                    </Button>
                  ) : null}
                  {confirming ? (
                    <>
                      <Button
                        size="sm"
                        variant="destructive"
                        data-t={`ws-confirm-remove:${srv.id}`}
                        onClick={() => {
                          setConfirmRemoveWsId(null);
                          onRemoveWorkspace(srv.id);
                        }}
                      >
                        {t('settings.sync.confirmRemove')}
                      </Button>
                      <Button size="sm" variant="ghost" onClick={() => setConfirmRemoveWsId(null)}>
                        {t('settings.sync.cancel')}
                      </Button>
                    </>
                  ) : (
                    <Button
                      size="icon-sm"
                      variant="ghost"
                      disabled={isActiveSrv}
                      title={
                        isActiveSrv
                          ? t('settings.sync.removeActiveHint')
                          : t('settings.sync.removeRemoteAria', { name: srv.name })
                      }
                      aria-label={t('settings.sync.removeRemoteAria', { name: srv.name })}
                      className="text-muted-foreground hover:text-destructive"
                      onClick={() => setConfirmRemoveWsId(srv.id)}
                    >
                      <Trash2Icon className="size-3.5" />
                    </Button>
                  )}
                </div>
              </div>
            );
          })}
        </div>
      </section>

      <section>
        <Sub>{t('settings.sync.gitTitle')}</Sub>
        {sync ? (
          <div className="space-y-2.5">
            {sync.enabled ? (
              <>
                <p className="truncate text-[13px] text-muted-foreground">
                  {t('settings.sync.statusEnabled', {
                    repo: hideAccounts ? '••••' : sync.remoteUrl || t('settings.sync.configuredRepo'),
                    branch: sync.branch,
                  })}
                </p>
                {sync.conflicts > 0 ? (
                  <Notice tone="danger">
                    {plural(sync.conflicts, {
                      one: 'settings.sync.conflictsOne',
                      other: 'settings.sync.conflictsOther',
                    })}
                  </Notice>
                ) : null}
                <div className="flex flex-wrap gap-2 pt-1">
                  <Button size="sm" variant="secondary" onClick={() => onSyncAction('fetch')}>
                    {t('settings.sync.fetch')}
                  </Button>
                  <Button size="sm" variant="secondary" onClick={() => onSyncAction('pull')}>
                    {t('settings.sync.pull')}
                  </Button>
                  <Button size="sm" onClick={() => onSyncAction('push')}>
                    {t('settings.sync.push')}
                  </Button>
                </div>
              </>
            ) : (
              <p className="text-[13px] text-muted-foreground">{t('settings.sync.statusDisabled')}</p>
            )}
            {!sync.gitAvailable ? (
              <Notice tone="warn">{t('settings.sync.gitMissing')}</Notice>
            ) : null}
          </div>
        ) : (
          <p className="rounded-xl border border-dashed px-4 py-6 text-center text-[13px] text-muted-foreground">
            {t('settings.sync.pluginMissing')}
          </p>
        )}
      </section>
    </div>
  );
}

function UpdateComponentRow({
  title,
  version,
  emptyVersionLabel,
  comp,
  primaryAction,
  locked,
  actionTestId,
  onDownload,
  onApply,
  onRetry,
}: {
  title: string;
  version: string | null;
  emptyVersionLabel?: string;
  comp?: UiOtaComponentState;
  primaryAction: boolean;
  /** One half downloads or restarts: the host drops a second update action until it is done. */
  locked: boolean;
  actionTestId?: string;
  onDownload: () => void;
  onApply: () => void;
  onRetry: () => void;
}) {
  const { t } = useI18n();
  const state = comp?.state ?? 'idle';
  const pct =
    comp && comp.totalBytes && comp.totalBytes > 0
      ? Math.min(100, Math.round((comp.downloadedBytes / comp.totalBytes) * 100))
      : null;
  const targetVer = comp?.readyVersion ?? comp?.availableVersion ?? '';

  return (
    <div className="flex min-h-[52px] items-center justify-between gap-3 py-2">
      <div className="min-w-0 flex-1">
        <div className="flex flex-wrap items-center gap-2">
          <span className="font-medium">{title}</span>
          <span className="font-mono text-[12px] text-muted-foreground">
            {version ? `v${version}` : (emptyVersionLabel ?? '—')}
          </span>
          {state === 'available' && comp?.availableVersion ? (
            <span className="rounded-sm bg-accent px-1.5 py-0.5 text-[12px] font-medium text-foreground">
              {t('settings.ota.badge.available', { version: comp.availableVersion })}
            </span>
          ) : state === 'ready' ? (
            <span className="rounded-sm bg-success-soft px-1.5 py-0.5 text-[12px] text-success">
              {targetVer
                ? t('settings.ota.badge.readyVersion', { version: targetVer })
                : t('settings.ota.badge.ready')}
            </span>
          ) : state === 'downloading' ? (
            <span className="rounded-sm bg-secondary px-1.5 py-0.5 text-[12px] text-muted-foreground tabular-nums">
              {pct !== null
                ? t('settings.ota.badge.downloadingPct', { pct })
                : targetVer
                  ? t('settings.ota.badge.downloadingVersion', { version: targetVer })
                  : t('settings.ota.badge.downloading')}
            </span>
          ) : state === 'applying' ? (
            <span className="rounded-sm bg-secondary px-1.5 py-0.5 text-[12px] text-muted-foreground">
              {t('settings.ota.badge.applying')}
            </span>
          ) : state === 'failed' ? (
            <span className="rounded-sm bg-destructive-soft px-1.5 py-0.5 text-[12px] text-destructive">
              {t('settings.ota.badge.failed')}
            </span>
          ) : null}
        </div>
        {state === 'downloading' && pct !== null ? (
          <div
            role="progressbar"
            aria-valuenow={pct}
            aria-valuemin={0}
            aria-valuemax={100}
            aria-label={t('settings.ota.progressAria', { title })}
            className="mt-1.5 h-1 w-48 max-w-full overflow-hidden rounded-full bg-foreground/10"
          >
            <div className="h-full bg-foreground transition-[width] duration-150" style={{ width: `${pct}%` }} />
          </div>
        ) : state === 'failed' && comp?.error ? (
          <p className="mt-0.5 truncate text-[12px] text-destructive" title={comp.error}>
            {comp.error}
          </p>
        ) : null}
      </div>
      <div className="flex shrink-0 items-center gap-2">
        {state === 'applying' ? (
          <Button size="sm" loading disabled data-t={actionTestId} aria-label={t('settings.ota.action.applying')}>
            {t('settings.ota.action.applying')}
          </Button>
        ) : state === 'ready' ? (
          <Button
            size="sm"
            variant={primaryAction ? 'default' : 'secondary'}
            data-t={actionTestId}
            disabled={locked}
            onClick={onApply}
          >
            {t('settings.ota.action.apply')}
          </Button>
        ) : state === 'downloading' ? (
          <Button
            size="sm"
            variant="secondary"
            loading
            disabled
            data-t={actionTestId}
            aria-label={t('settings.ota.action.downloading')}
          >
            {t('settings.ota.action.downloading')}
          </Button>
        ) : state === 'available' ? (
          <Button
            size="sm"
            variant={primaryAction ? 'default' : 'secondary'}
            data-t={actionTestId}
            disabled={locked}
            onClick={onDownload}
          >
            {t('settings.ota.action.download')}
          </Button>
        ) : state === 'failed' ? (
          <Button size="sm" variant="secondary" data-t={actionTestId} disabled={locked} onClick={onRetry}>
            {t('settings.ota.action.retry')}
          </Button>
        ) : state === 'checking' ? (
          <span className="text-[12px] text-muted-foreground">{t('settings.ota.status.checking')}</span>
        ) : state === 'up_to_date' ? (
          <span className="text-[12px] text-muted-foreground">{t('settings.ota.status.upToDate')}</span>
        ) : (
          <span className="text-[12px] text-muted-foreground">
            {version
              ? t('settings.ota.status.pending')
              : (emptyVersionLabel ?? t('settings.ota.status.notReady'))}
          </span>
        )}
      </div>
    </div>
  );
}

/** The last row of the update card. It opens inside the card, so the settings stay with what they are about. */
function UpdatePolicy({ summary, children }: { summary: string; children: ReactNode }) {
  const { t } = useI18n();
  const id = useId();
  const [open, setOpen] = useState(false);
  return (
    <div>
      <button
        type="button"
        data-t="fold:update-policy"
        aria-expanded={open}
        aria-controls={id}
        className="-mx-4 flex min-h-11 w-[calc(100%+2rem)] items-center gap-3 px-4 text-left transition-colors hover:bg-accent/60"
        onClick={() => setOpen(!open)}
      >
        <span className="shrink-0 font-medium whitespace-nowrap">{t('settings.ota.prefs.title')}</span>
        <span className="ml-auto min-w-0 truncate text-[13px] text-muted-foreground">{summary}</span>
        <ChevronDownIcon className={`size-4 shrink-0 text-muted-foreground transition-transform duration-200 motion-reduce:transition-none ${open ? 'rotate-180' : ''}`} />
      </button>
      <div id={id} className="card-fold" data-open={open ? '' : undefined} inert={!open}>
        <div className="min-h-0 overflow-clip">
          <div className="border-t border-border/60">{children}</div>
        </div>
      </div>
    </div>
  );
}

function GeneralSection({
  snapshot,
  themeMode,
  onThemeMode,
  localeMode,
  onLocaleMode,
  onSavePrefs,
  onSetAutostart,
  onCliInstall,
  onOtaCheck,
  onOtaSetPrefs,
  onOtaDownload,
  onOtaApply,
  onInstallLocalGateway,
  onOpenExternalUrl,
  onOpenLogsDir,
  onClearCache,
  onRestartDaemon,
}: {
  snapshot: UiSnapshot;
  themeMode: 'system' | 'light' | 'dark';
  onThemeMode: (mode: 'system' | 'light' | 'dark') => void;
  localeMode: LocalePreference;
  onLocaleMode: (mode: LocalePreference) => void;
  onSavePrefs: (patch: { closeToTray?: boolean; reduceMotion?: boolean; hideAccounts?: boolean }) => void;
  onSetAutostart: (on: boolean) => void;
  onCliInstall: (install: boolean) => void;
  onOtaCheck: () => void;
  onOtaSetPrefs: (patch: Partial<UiOtaPrefs>) => void;
  onOtaDownload: (target?: 'gui' | 'gateway' | null) => void;
  onOtaApply: (target?: 'gui' | 'gateway' | null) => void;
  onInstallLocalGateway: () => void;
  onOpenExternalUrl: (url: string) => void;
  onOpenLogsDir: () => void;
  onClearCache: () => void;
  onRestartDaemon: () => void;
}) {
  const { t } = useI18n();
  const prefs = snapshot.prefs;
  const ota = snapshot.ota;
  const otaPrefs = ota.prefs;
  const localGw = snapshot.workspace.localGateway;
  const isRemote = snapshot.workspace.active !== 'local';
  const activeRemoteName =
    snapshot.workspace.servers.find((s) => s.id === snapshot.workspace.active)?.name ??
    snapshot.workspace.active;

  const guiOta = ota.gui;
  const gatewayMissing = localGw !== undefined && localGw.status !== 'available';
  /** The cache, the service and its updates are the gateway's own. */
  const serviceMissing = !isRemote && gatewayMissing;
  const gwOta = serviceMissing ? undefined : ota.gateway;
  const guiVer = guiOta?.currentVersion || ota.currentVersion;
  const gwVer = gwOta?.currentVersion || (isRemote ? null : prefs.serviceVersion);
  const guiState = guiOta?.state ?? ota.state;
  const gwState = gwOta?.state ?? 'idle';
  const guiActionable = guiState === 'available' || guiState === 'ready';
  const gwActionable = gwState === 'available' || gwState === 'ready';
  const busyOta =
    guiState === 'downloading' ||
    guiState === 'applying' ||
    gwState === 'downloading' ||
    gwState === 'applying';
  const canUpdateBoth = !isRemote && !busyOta && guiActionable && gwActionable;
  const bothReady = guiState === 'ready' && gwState === 'ready';
  const notesUrl = ota.notesUrl;
  const autoCheckAndDownload = otaPrefs.autoCheck && otaPrefs.autoDownload;
  const autoExt = otaPrefs.autoUpdatePlugins && otaPrefs.autoUpdateSkills;
  return (
    <div className="space-y-2">
      {isRemote ? (
        <Notice tone="muted">
          {t('settings.general.remoteNotice', { name: activeRemoteName })}
        </Notice>
      ) : null}
      <section>
        <SectionHeader
          first
          title={isRemote ? t('settings.general.appearanceRemote') : t('settings.general.appearance')}
        />
        <div>
        <Line n={t('settings.general.theme')}>
          <Seg
            label={t('settings.general.theme')}
            t="set-theme"
            v={themeMode}
            opts={[
              ['system', t('settings.general.themeSystem')],
              ['light', t('settings.general.themeLight')],
              ['dark', t('settings.general.themeDark')],
            ]}
            on={(v) => onThemeMode(v === 'light' || v === 'dark' ? v : 'system')}
          />
        </Line>
        <Line n={t('settings.general.language')}>
          <Seg
            label={t('settings.general.language')}
            t="set-locale"
            v={localeMode}
            opts={[
              ['system', t('settings.general.languageSystem')],
              ['zh-CN', t('settings.general.languageZhCn')],
              ['en-US', t('settings.general.languageEnUs')],
            ]}
            on={(v) => onLocaleMode(v === 'zh-CN' || v === 'en-US' ? v : 'system')}
          />
        </Line>
        <Line n={t('settings.general.reduceMotion')}>
          <Switch
            data-t="set-reduce-motion"
            checked={prefs.reduceMotion}
            aria-label={t('settings.general.reduceMotion')}
            onCheckedChange={(on) => onSavePrefs({ reduceMotion: on })}
          />
          <span className="text-[13px] text-muted-foreground">{t('settings.general.reduceMotionDesc')}</span>
        </Line>
      </div>

      <Sub>{isRemote ? t('settings.general.systemRemote') : t('settings.general.system')}</Sub>
      <div>
        <Line n={t('settings.general.autostart')}>
          <Switch
            data-t="set-autostart"
            checked={prefs.autostart}
            aria-label={t('settings.general.autostart')}
            onCheckedChange={onSetAutostart}
          />
          <span className="text-[13px] text-muted-foreground">{t('settings.general.autostartDesc')}</span>
        </Line>
        <Line n={t('settings.general.closeWindow')}>
          <Switch
            data-t="set-close-tray"
            checked={prefs.closeToTray}
            aria-label={t('settings.general.closeToTrayAria')}
            onCheckedChange={(on) => onSavePrefs({ closeToTray: on })}
          />
          <span className="text-[13px] text-muted-foreground">{t('settings.general.closeToTrayDesc')}</span>
        </Line>
        <Line n={t('settings.general.cli')}>
          <Button
            size="sm"
            variant="secondary"
            data-t="set-cli"
            aria-label={prefs.cliInstalled ? t('settings.general.cliUninstall') : t('settings.general.cliInstall')}
            loading={prefs.cliBusy}
            disabled={gatewayMissing && !prefs.cliInstalled}
            onClick={() => onCliInstall(!prefs.cliInstalled)}
          >
            {prefs.cliInstalled ? t('settings.general.cliUninstall') : t('settings.general.cliInstall')}
          </Button>
          {gatewayMissing && !prefs.cliInstalled ? (
            <span className="text-[13px] text-muted-foreground">{t('settings.general.cliNeedsGateway')}</span>
          ) : prefs.cliPath ? (
            <span className="font-mono text-[12px] text-muted-foreground">{prefs.cliPath}</span>
          ) : null}
        </Line>
        {gatewayMissing ? (
          <Line n={t('settings.general.localGateway')}>
            <Button
              size="sm"
              variant="secondary"
              data-t="set-install-gateway"
              aria-label={installGatewayLabel(localGw, t)}
              loading={localGw.status === 'installing'}
              onClick={onInstallLocalGateway}
            >
              {installGatewayLabel(localGw, t)}
            </Button>
            <span
              className={`min-w-0 text-[13px] break-words ${localGw.status === 'install_failed' ? 'text-destructive' : 'text-muted-foreground'}`}
            >
              {localGatewayText(localGw, t, 'settings.general.gatewayMissing')}
            </span>
          </Line>
        ) : null}
        <Line n={t('settings.general.privacy')}>
          <Switch
            data-t="set-hide-accounts"
            checked={prefs.hideAccounts}
            aria-label={t('settings.general.hideAccountsAria')}
            onCheckedChange={(on) => onSavePrefs({ hideAccounts: on })}
          />
          <span className="text-[13px] text-muted-foreground">{t('settings.general.hideAccountsDesc')}</span>
        </Line>
      </div>
      </section>

      <section>
        <SectionHeader
          title={isRemote ? t('settings.general.updatesRemote') : t('settings.general.updates')}
          actions={
            <>
              {canUpdateBoth ? (
                <Button size="sm" data-t="ota-action" onClick={() => onOtaApply(null)}>
                  {bothReady ? t('settings.ota.action.applyAll') : t('settings.ota.action.updateAll')}
                </Button>
              ) : null}
              {notesUrl ? (
                <Button
                  size="sm"
                  variant="ghost"
                  className="text-muted-foreground"
                  onClick={() => onOpenExternalUrl(notesUrl)}
                >
                  <ExternalLinkIcon className="size-3.5" />
                  {t('settings.ota.releaseNotes')}
                </Button>
              ) : null}
              <Button
                size="sm"
                variant="ghost"
                data-t="ota-check"
                aria-label={t('settings.ota.action.check')}
                loading={guiState === 'checking' || gwState === 'checking'}
                disabled={busyOta}
                className="-mr-2.5 text-muted-foreground"
                onClick={onOtaCheck}
              >
                <RefreshCwIcon className="size-3.5" />
                {t('settings.ota.action.check')}
              </Button>
            </>
          }
        />

      <div data-t="update-status" className="divide-y divide-border/60 overflow-clip rounded-xl bg-secondary/40 px-4 pt-1">
        <UpdateComponentRow
          title={t('settings.ota.component.desktop')}
          version={guiVer || null}
          comp={guiOta}
          primaryAction={!canUpdateBoth && guiActionable}
          locked={busyOta}
          actionTestId={!canUpdateBoth && guiActionable ? 'ota-action' : 'ota-action-gui'}
          onDownload={() => onOtaDownload('gui')}
          onApply={() => onOtaApply('gui')}
          onRetry={onOtaCheck}
        />
        {serviceMissing ? null : (
          <UpdateComponentRow
            title={
              isRemote
                ? t('settings.ota.component.remoteGateway')
                : t('settings.ota.component.localGateway')
            }
            version={gwVer || null}
            emptyVersionLabel={
              isRemote ? t('settings.ota.empty.disconnected') : t('settings.ota.empty.stopped')
            }
            comp={gwOta}
            primaryAction={!canUpdateBoth && !guiActionable && gwActionable}
            locked={busyOta}
            actionTestId={
              !canUpdateBoth && !guiActionable && gwActionable ? 'ota-action' : 'ota-action-gateway'
            }
            onDownload={() => onOtaDownload('gateway')}
            onApply={() => onOtaApply('gateway')}
            onRetry={onOtaCheck}
          />
        )}
        <UpdatePolicy
          summary={t(autoCheckAndDownload && !ota.autoDisabled ? 'settings.ota.prefs.summaryAuto' : 'settings.ota.prefs.summaryManual', {
            channel:
              otaPrefs.channel === 'prerelease'
                ? t('settings.ota.prefs.channelPrerelease')
                : t('settings.ota.prefs.channelStable'),
          })}
        >
          <Line n={t('settings.ota.prefs.channel')}>
            <Seg
              label={t('settings.ota.prefs.channel')}
              t="ota-channel"
              disabled={busyOta}
              v={otaPrefs.channel}
              opts={[
                ['stable', t('settings.ota.prefs.channelStable')],
                ['prerelease', t('settings.ota.prefs.channelPrerelease')],
              ]}
              on={(v) => onOtaSetPrefs({ channel: v === 'prerelease' ? 'prerelease' : 'stable' })}
            />
            <span className="text-[13px] text-muted-foreground">
              {otaPrefs.channel === 'prerelease'
                ? t('settings.ota.prefs.channelPrereleaseDesc')
                : t('settings.ota.prefs.channelStableDesc')}
            </span>
          </Line>
          <Line n={t('settings.ota.prefs.autoUpdate')}>
            <Switch
              data-t="ota-auto-update"
              checked={autoCheckAndDownload}
              disabled={ota.autoDisabled}
              aria-label={t('settings.ota.prefs.autoUpdateAria')}
              onCheckedChange={(on) =>
                onOtaSetPrefs(
                  on
                    ? { autoCheck: true, autoDownload: true }
                    : { autoCheck: false, autoDownload: false, autoApply: false },
                )
              }
            />
            <span className="text-[13px] text-muted-foreground">
              {ota.autoDisabled
                ? t('settings.ota.prefs.autoUpdateDisabledDesc')
                : t('settings.ota.prefs.autoUpdateDesc')}
            </span>
          </Line>
          <Line n={t('settings.ota.prefs.autoApply')}>
            <Switch
              data-t="ota-auto-apply"
              checked={otaPrefs.autoApply}
              disabled={ota.autoDisabled || !autoCheckAndDownload}
              aria-label={t('settings.ota.prefs.autoApplyAria')}
              onCheckedChange={(on) => onOtaSetPrefs({ autoApply: on })}
            />
            <span className="text-[13px] text-muted-foreground">
              {t('settings.ota.prefs.autoApplyDesc')}
            </span>
          </Line>
          <Line n={t('settings.ota.prefs.autoExt')}>
            <Switch
              data-t="ota-auto-ext"
              checked={autoExt}
              aria-label={t('settings.ota.prefs.autoExtAria')}
              onCheckedChange={(on) =>
                onOtaSetPrefs({ autoUpdatePlugins: on, autoUpdateSkills: on })
              }
            />
            <span className="text-[13px] text-muted-foreground">
              {t('settings.ota.prefs.autoExtDesc')}
            </span>
          </Line>
        </UpdatePolicy>
      </div>
      </section>

      <div data-t="maintenance" className="mt-3 flex flex-wrap items-center gap-1 border-t pt-3">
        <span className="mr-2 text-[13px] text-muted-foreground">
          {isRemote ? t('settings.general.maintenanceRemote') : t('settings.general.maintenance')}
        </span>
        <Button size="sm" variant="ghost" className="text-muted-foreground" data-t="set-logs" onClick={onOpenLogsDir}>
          <FolderOpenIcon className="size-3.5" />
          {t('settings.general.openLogs')}
        </Button>
        <Button size="sm" variant="ghost" className="text-muted-foreground" data-t="set-cache" disabled={serviceMissing} onClick={onClearCache}>
          {isRemote ? t('settings.general.clearRemoteCache') : t('settings.general.clearCache')}
        </Button>
        {!isRemote ? (
          <Button size="sm" variant="ghost" className="text-muted-foreground" data-t="set-restart" disabled={serviceMissing} onClick={onRestartDaemon}>
            <RotateCwIcon className="size-3.5" />
            {t('settings.general.restartDaemon')}
          </Button>
        ) : null}
        {serviceMissing ? (
          <span className="text-[13px] text-muted-foreground">{t('settings.general.maintenanceNeedsGateway')}</span>
        ) : null}
      </div>
    </div>
  );
}

export function SettingsPage({
  snapshot,
  managedPlugin,
  onManagePlugin,
  section,
  onSection,
  themeMode,
  onThemeMode,
  localeMode,
  onLocaleMode,
  onSyncIndex,
  onApplyUpdates,
  onTogglePlugin,
  onRemovePlugin,
  onNetworkLoad,
  onNetworkSave,
  onNetworkTest,
  onSelectWorkspace,
  onRemoveWorkspace,
  onProbeRemote,
  onConnectRemote,
  onOtaCheck,
  onOtaSetPrefs,
  onOtaDownload,
  onOtaApply,
  onInstallLocalGateway,
  onOpenExternalUrl,
  onSyncAction,
  onSavePrefs,
  onSetAutostart,
  onCliInstall,
  onOpenLogsDir,
  onClearCache,
  onRestartDaemon,
}: {
  snapshot: UiSnapshot;
  managedPlugin: string | null;
  onManagePlugin: (id: string | null) => void;
  section: SettingsSection;
  onSection: (next: SettingsSection) => void;
  themeMode: 'system' | 'light' | 'dark';
  onThemeMode: (mode: 'system' | 'light' | 'dark') => void;
  localeMode: LocalePreference;
  onLocaleMode: (mode: LocalePreference) => void;
  onSyncIndex: () => void;
  onApplyUpdates: () => void;
  onTogglePlugin: (id: string, host: 'local' | 'gateway', enabled: boolean) => void;
  onRemovePlugin: (id: string, host: 'local' | 'gateway') => void;
  onNetworkLoad: () => void;
  onNetworkSave: (defaultTarget: string, noProxy: string, proxyUrl: string | null) => void;
  onNetworkTest: (defaultTarget: string, noProxy: string, proxyUrl: string | null) => void;
  onSelectWorkspace: (target: string) => void;
  onRemoveWorkspace: (id: string) => void;
  onProbeRemote: (args: { input?: string; adminUrl?: string; adminKey?: string }) => Promise<void>;
  onConnectRemote: (args: {
    input?: string;
    name?: string;
    inferenceUrl?: string;
    adminUrl?: string;
    adminKey?: string;
    apiKey?: string;
    switchImmediately: boolean;
  }) => Promise<void>;
  onOtaCheck: () => void;
  onOtaSetPrefs: (patch: Partial<UiOtaPrefs>) => void;
  onOtaDownload: (target?: 'gui' | 'gateway' | null) => void;
  onOtaApply: (target?: 'gui' | 'gateway' | null) => void;
  onInstallLocalGateway: () => void;
  onOpenExternalUrl: (url: string) => void;
  onSyncAction: (action: 'fetch' | 'pull' | 'push') => void;
  onSavePrefs: (patch: { closeToTray?: boolean; reduceMotion?: boolean; hideAccounts?: boolean }) => void;
  onSetAutostart: (on: boolean) => void;
  onCliInstall: (install: boolean) => void;
  onOpenLogsDir: () => void;
  onClearCache: () => void;
  onRestartDaemon: () => void;
}) {
  const { t } = useI18n();
  const isRemote = snapshot.workspace.active !== 'local';
  const activeRemoteName =
    snapshot.workspace.servers.find((s) => s.id === snapshot.workspace.active)?.name ??
    snapshot.workspace.active;

  return (
    <div className="space-y-3">
      <div className="flex flex-wrap items-center justify-between gap-2 pt-3 pb-1">
        <Seg
          label={t('settings.tabs.label')}
          t="set-sec"
          v={section}
          opts={[
            ['plugins', t('settings.tabs.plugins')],
            ['network', t('settings.tabs.network')],
            ['sync', t('settings.tabs.sync')],
            ['general', t('settings.tabs.general')],
          ]}
          on={(v) => onSection(v as SettingsSection)}
        />
        {isRemote ? (
          <span className="text-[12px] text-muted-foreground">
            {section === 'general' || section === 'sync'
              ? t('settings.scope.local')
              : t('settings.scope.remote', { name: activeRemoteName })}
          </span>
        ) : null}
      </div>

      {section === 'plugins' ? (
        <PluginsSection
          snapshot={snapshot}
          managedPlugin={managedPlugin}
          onManagePlugin={onManagePlugin}
          onSyncIndex={onSyncIndex}
          onApplyUpdates={onApplyUpdates}
          onTogglePlugin={onTogglePlugin}
          onRemovePlugin={onRemovePlugin}
        />
      ) : null}

      {section === 'network' ? (
        <NetworkSection
          snapshot={snapshot}
          onLoad={onNetworkLoad}
          onSave={onNetworkSave}
          onTest={onNetworkTest}
        />
      ) : null}

      {section === 'sync' ? (
        <SyncSection
          snapshot={snapshot}
          onSelectWorkspace={onSelectWorkspace}
          onRemoveWorkspace={onRemoveWorkspace}
          onProbeRemote={onProbeRemote}
          onConnectRemote={onConnectRemote}
          onSyncAction={onSyncAction}
        />
      ) : null}

      {section === 'general' ? (
        <GeneralSection
          snapshot={snapshot}
          themeMode={themeMode}
          onThemeMode={onThemeMode}
          localeMode={localeMode}
          onLocaleMode={onLocaleMode}
          onSavePrefs={onSavePrefs}
          onSetAutostart={onSetAutostart}
          onCliInstall={onCliInstall}
          onOtaCheck={onOtaCheck}
          onOtaSetPrefs={onOtaSetPrefs}
          onOtaDownload={onOtaDownload}
          onOtaApply={onOtaApply}
          onInstallLocalGateway={onInstallLocalGateway}
          onOpenExternalUrl={onOpenExternalUrl}
          onOpenLogsDir={onOpenLogsDir}
          onClearCache={onClearCache}
          onRestartDaemon={onRestartDaemon}
        />
      ) : null}
    </div>
  );
}
