import { useCallback, useEffect, useMemo, useRef, useState, type FormEvent, type ReactNode } from 'react';
import {
  ChevronLeftIcon,
  ChevronRightIcon,
  ExternalLinkIcon,
  GlobeIcon,
  PlusIcon,
  SearchIcon,
  Trash2Icon,
  Undo2Icon,
  XIcon,
} from 'lucide-react';
import { Button } from '@/components/panelui/button';
import { Checkbox } from '@/components/panelui/checkbox';
import { Input } from '@/components/panelui/input';
import { Sheet } from '@/components/panelui/sheet';
import { Switch } from '@/components/panelui/switch';
import { AgentPic, BrandLogo } from '../art';
import { bridge } from '../bridge';
import {
  applySavedPluginSettings,
  FLOATING_OVERLAY_SELECTOR,
  placeOfPress,
  resolvePagePress,
  HeaderPress,
  isNewVendorDraft,
  restoreFocusOutside,
  type PressPlace,
  type VendorSettingsSaveSource,
} from '../drawer-state';
import { useChanges, useDraft, useIndexOnce } from '../hooks';
import { useI18n, type TranslateFn } from '../i18n';
import { AddToolDrawer } from './AddToolDrawer';
import { Changes, FileChange } from './Changes';
import { Waiting } from './Dither';
import { KitDrawer } from './KitDrawer';
import { NewAgentDrawer } from './NewAgentDrawer';
import { PluginCompanionDrawer } from './PluginCompanionDrawer';
import { Frame, IndexState, Opt, PluginGate } from './PluginGate';
import { AgentModelPicker, Facts, Fold, Folds, Line, Notice, OfferModelsPicker, Pick, QuotaBar, Seg, Sub } from './shared';
import { RulesDrawer, ToolDrawer } from './ToolDrawer';
import { ConfigFieldsList, DeclarativeSettingsForm, ProviderLoginPanel } from './VendorExtras';
import {
  buildSettingsPayload,
  defaultSettingsValuesOf,
  loginMethodsOf,
  onboardingFieldsOf,
  parseHostList,
  suggestMissingHosts,
  supportsApiKey,
} from './vendor-helpers';
import type { Apply } from './tools-meta';
import type {
  AddAddressResult,
  DrawerState,
  UiAddable,
  UiAgent,
  UiPluginSettings,
  UiSnapshot,
  UiVendorRow,
} from '../types';

const PROTOCOLS: [string, string][] = [
  ['openai', 'OpenAI'],
  ['openai_responses', 'Responses'],
  ['anthropic', 'Anthropic'],
  ['gemini', 'Gemini'],
];

function detectProtocol(address: string): string | null {
  const lower = address.toLowerCase();
  if (lower.includes('anthropic')) return 'anthropic';
  if (lower.includes('googleapis')) return 'gemini';
  return null;
}

function backupNote(agent: UiAgent, t: TranslateFn): string {
  if (agent.takeover !== 'on') return t('drawer.agent.backupBeforeEnable');
  return agent.backedUp ? t('drawer.agent.backupReady') : t('drawer.agent.backupEnabled');
}

function AgentDrawer({
  agent,
  confirming,
  snapshot,
  favorites,
  onFavoritesChange,
  onChooseModel,
  onSetEffort,
  onUpdatePolicy,
  onTurn,
  onHide,
  onGoAddVendor,
  onGoTools,
}: {
  agent: UiAgent;
  confirming?: boolean;
  snapshot: UiSnapshot;
  favorites: string[];
  onFavoritesChange: (favs: string[]) => void;
  onChooseModel: (modelId: string) => void;
  onSetEffort: (effort: string | null) => void;
  onUpdatePolicy: (patch: {
    yoloMode?: boolean;
    syncModels?: boolean;
    syncMcp?: boolean;
    syncSkills?: boolean;
    syncRules?: boolean;
  }) => void;
  onTurn: (on: boolean) => void;
  onHide?: () => void;
  onGoAddVendor: () => void;
  onGoTools: () => void;
}) {
  const { t, plural } = useI18n();
  const vendorQuota = agent.vendorId
    ? snapshot.vendors.find((v) => v.id === agent.vendorId)?.quota
    : null;

  const changes = useChanges(agent);
  const [opened, setOpened] = useState<{ agent: string; path: string } | null>(null);
  /** Held here, since a file of the list takes the place of the whole drawer and comes back to it. */
  const [changesOpen, setChangesOpen] = useState(false);
  const file = opened?.agent === agent.id ? changes.answer?.find((c) => c.path === opened.path) : undefined;
  if (file) {
    return (
      <Frame
        title={
          <span className="flex items-center gap-2">
            <Button variant="ghost" size="icon-sm" aria-label={t('common.back')} className="-ml-2" onClick={() => setOpened(null)}>
              <ChevronLeftIcon />
            </Button>
            <span className="truncate">{file.path.split('/').pop()}</span>
          </span>
        }
        sub={<span className="font-mono text-[12px]">{file.path}</span>}
      >
        <FileChange key={file.path} change={file} />
      </Frame>
    );
  }

  const scopeLine = (
    <Line n={t('drawer.agent.scope')} tall>
      <div className="flex flex-col gap-2">
        <div className="flex flex-wrap items-center gap-y-1.5">
          {(
            [
              [t('drawer.agent.scopeModels'), agent.syncModels, 'syncModels'],
              [t('comp.kind.mcp'), agent.syncMcp, 'syncMcp'],
              [t('comp.kindGroup.skill'), agent.syncSkills, 'syncSkills'],
              [t('comp.kindGroup.rules'), agent.syncRules, 'syncRules'],
            ] as const
          ).map(([label, checked, field]) => (
            <label key={field} className="mr-3 flex items-center gap-1.5 text-[14px]">
              <Checkbox
                checked={checked}
                label={label}
                onCheckedChange={(val) => onUpdatePolicy({ [field]: Boolean(val) })}
              />
              {label}
            </label>
          ))}
        </div>
      </div>
    </Line>
  );

  const scopeCount = [agent.syncModels, agent.syncMcp, agent.syncSkills, agent.syncRules].filter(Boolean).length;
  const hasAnyScope = scopeCount > 0;
  const toolCount = snapshot.extensions.filter((e) => e.usedBy.includes(agent.id)).length;
  const needsVendorForModel = !agent.on && agent.syncModels && snapshot.choices.length === 0;

  const settings = (
    <>
      <div>
        <Line n={t('comp.modelPicker.label')}>
          <AgentModelPicker
            agent={agent}
            snapshot={snapshot}
            outline
            favorites={favorites}
            onFavoritesChange={onFavoritesChange}
            onChooseModel={onChooseModel}
            onSetEffort={onSetEffort}
            onAddVendor={onGoAddVendor}
          />
        </Line>
        {agent.efforts.length > 0 ? (
          <Line n={t('drawer.agent.effort')}>
            <Seg
              label={t('drawer.agent.effort')}
              t="eff"
              v={agent.effort ?? ''}
              opts={agent.efforts.map((e) => [e.value, e.label])}
              on={(val) => onSetEffort(val)}
            />
          </Line>
        ) : null}
      </div>
      <div className="py-2">
        <Facts
          items={[
            ...(vendorQuota
              ? [{ label: t('drawer.agent.quota'), value: <QuotaBar quota={vendorQuota} /> }]
              : agent.vendorName
                ? [{ label: t('vendors.tabs.vendors'), value: agent.vendorName }]
                : []),
            {
              label: t('drawer.agent.toolsInUse'),
              value: (
                <button
                  type="button"
                  data-t="agent-go-tools"
                  aria-label={t('drawer.agent.manageTools')}
                  title={t('drawer.agent.manageTools')}
                  className="-mx-1.5 inline-flex max-w-full items-center gap-1 rounded-md px-1.5 transition-colors hover:bg-accent"
                  onClick={onGoTools}
                >
                  <span className="truncate">
                    {plural(toolCount, { one: 'agents.toolCountOne', other: 'agents.toolCountOther' })}
                  </span>
                  <ChevronRightIcon className="size-3.5 shrink-0 opacity-60" />
                </button>
              ),
            },
          ]}
        />
      </div>
    </>
  );

  const accessFold = (
    <Fold
      t="access"
      title={t('drawer.agent.access')}
      tone={agent.yoloMode ? 'warn' : undefined}
      summary={
        agent.yoloMode
          ? t('drawer.agent.autoApproveOn')
          : t('drawer.agent.scopeSummary', { count: scopeCount })
      }
    >
      <Line n={t('drawer.agent.autoApprove')}>
        <Switch
          data-t="yolo"
          checked={agent.yoloMode}
          aria-label={t('drawer.agent.autoApprove')}
          onCheckedChange={(checked) => onUpdatePolicy({ yoloMode: checked })}
        />
        <span className={`text-[13px] ${agent.yoloMode ? 'text-warning' : 'text-muted-foreground'}`}>
          {t('drawer.agent.autoApproveDesc')}
        </span>
      </Line>
      {scopeLine}
    </Fold>
  );

  const replacedEndpoints =
    !agent.on && changes.answer
      ? Array.from(
          new Set(
            changes.answer
              .map((c) => c.replacedEndpoint)
              .filter((ep): ep is string => Boolean(ep)),
          ),
        )
      : [];

  return (
    <Frame
      pic={
        <span className="mr-1">
          <AgentPic id={agent.canonicalId} icon={agent.icon} w={28} s={agent.on ? agent.phase : 'off'} stage />
        </span>
      }
      title={agent.name}
      sub={agent.on ? agent.statusText : confirming ? t('drawer.agent.confirmChangesSub') : t('drawer.agent.disabledSub')}
      foot={
        agent.on ? (
          <>
            <Button
              variant="ghost"
              size="sm"
              data-t="turn-off"
              loading={agent.takeover === 'restoring'}
              className="-ml-2 shrink-0 text-muted-foreground hover:text-destructive"
              onClick={() => onTurn(false)}
            >
              {t('drawer.agent.disableAndRestore')}
            </Button>
            <span className="truncate text-[12px] text-muted-foreground">{backupNote(agent, t)}</span>
          </>
        ) : (
          <>
            <span className="flex min-w-0 items-center gap-1.5 text-[12px] text-muted-foreground">
              <Undo2Icon className="size-3.5 shrink-0" />
              <span className="truncate">{backupNote(agent, t)}</span>
            </span>
            <div className="ml-auto flex shrink-0 items-center gap-2">
              {onHide ? (
                <Button
                  variant="ghost"
                  data-t="hide-agent"
                  className="text-muted-foreground hover:text-foreground"
                  onClick={onHide}
                >
                  {t('common.hide')}
                </Button>
              ) : null}
              <Button
                data-t="turn-on"
                disabled={!agent.detected || !hasAnyScope}
                loading={agent.takeover === 'applying'}
                onClick={() => onTurn(true)}
              >
                {t('common.enable')}
              </Button>
            </div>
          </>
        )
      }
    >
      {agent.on ? settings : scopeLine}
      {needsVendorForModel ? (
        <Notice
          tone="muted"
          action={
            <Button size="sm" variant="secondary" className="-my-1.5" onClick={onGoAddVendor}>
              {t('comp.modelPicker.addVendor')}
            </Button>
          }
        >
          {t('drawer.agent.noVendorNotice')}
        </Notice>
      ) : replacedEndpoints.length > 0 ? (
        <Notice tone="warn">
          {t('drawer.agent.externalGatewayNotice', {
            endpoints: replacedEndpoints.join(t('common.listSep')),
          })}
        </Notice>
      ) : null}
      {/* Before the first write the changes are what is being agreed to, and a failure is never folded away. */}
      {agent.on && !changes.problem ? (
        <Folds>
          {accessFold}
          <Fold
            t="changes"
            title={t('drawer.agent.configChanges')}
            summary={
              changes.answer
                ? plural(changes.answer.length, {
                    one: 'drawer.agent.fileCountOne',
                    other: 'drawer.agent.fileCountOther',
                  })
                : undefined
            }
            open={changesOpen}
            onOpenChange={setChangesOpen}
          >
            <Changes asked={changes} onOpen={(path) => setOpened({ agent: agent.id, path })} />
          </Fold>
        </Folds>
      ) : (
        <>
          {agent.on ? <Folds>{accessFold}</Folds> : null}
          <Sub>{agent.on ? t('drawer.agent.configChanges') : t('drawer.agent.configChangesPreview')}</Sub>
          <Changes asked={changes} onOpen={(path) => setOpened({ agent: agent.id, path })} />
        </>
      )}
    </Frame>
  );
}

function VendorDrawer({
  row,
  marks,
  isLocalWorkspace,
  hideAccounts,
  isOpen,
  onOfferModels,
  onAddKey,
  onSetStrategy,
  onSaveAddress,
  onScheduleRemove,
  onSnapshot,
  onSettingsSaved,
  onOpenExternalUrl,
  onClose,
}: {
  row: UiVendorRow;
  marks: Record<string, string>;
  isLocalWorkspace: boolean;
  hideAccounts: boolean;
  isOpen: boolean;
  onOfferModels: (models: string[], on: boolean) => void;
  onAddKey: (key: string) => Promise<void>;
  onSetStrategy: (strategy: string) => void;
  onSaveAddress: (name: string, address: string, protocol: string) => Promise<void>;
  onScheduleRemove: (keyId: number | null, label: string) => void;
  onSnapshot: (snap: UiSnapshot) => void;
  onSettingsSaved: (snap: UiSnapshot) => void;
  onOpenExternalUrl: (url: string) => void;
  onClose: () => void;
}) {
  const { t, plural } = useI18n();
  const strategies = useMemo<[string, string][]>(
    () => [
      ['round_robin', t('drawer.vendor.strategyRoundRobin')],
      ['failover', t('drawer.vendor.strategyFailover')],
      ['random', t('drawer.vendor.strategyRandom')],
    ],
    [t],
  );
  const addrLabel = row.address?.label ?? '';
  const addrUrl = row.address?.baseUrl ?? '';
  const addrProto = row.address?.protocol ?? 'openai';
  const addrSig = `${row.plugin}|${row.id}|${addrLabel}|${addrUrl}|${addrProto}`;

  const loginMethods = useMemo(
    () => loginMethodsOf(row.authMethods, isLocalWorkspace),
    [row.authMethods, isLocalWorkspace],
  );
  const canApiKey = useMemo(() => supportsApiKey(row.authMethods), [row.authMethods]);
  const hasLogin = loginMethods.length > 0;
  const isKeylessPlugin = row.keyless && !row.address;
  const showOptionalKey = isKeylessPlugin && canApiKey;

  const [typingKey, setTypingKey] = useState(
    row.keys.length === 0 && !row.address && !isKeylessPlugin && canApiKey && !hasLogin,
  );
  const [loggingIn, setLoggingIn] = useState(false);
  const [loadedSettings, setLoadedSettings] = useState<{
    plugin: string;
    data: UiPluginSettings | null;
  } | null>(null);
  const pluginSettings =
    !row.address && loadedSettings?.plugin === row.plugin && loadedSettings.data?.fields.length
      ? loadedSettings.data
      : null;
  const settingsIncomplete =
    pluginSettings?.fields.some((f) => {
      const value = pluginSettings.values[f.key] ?? f.default;
      return f.required && f.kind !== 'allow_hosts' && (value === null || value === undefined || String(value).trim() === '');
    }) ?? false;
  const [keyInput, setKeyInput] = useState('');
  const [fromSig, setFromSig] = useState(addrSig);
  const [name, setName] = useState(addrLabel);
  const [address, setAddress] = useState(addrUrl);
  const [protocol, setProtocol] = useState(addrProto);
  const [sending, setSending] = useState(false);
  const [savedNotice, setSavedNotice] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const [addressProblem, setAddressProblem] = useState<string | null>(null);
  const savedTimerRef = useRef<number | null>(null);
  // The address saves itself on leaving a field, except while it cannot be valid.
  useDraft(
    (typingKey && keyInput.trim() !== '') || Boolean(row.address && (!name.trim() || !address.trim())),
  );

  if (fromSig !== addrSig) {
    setFromSig(addrSig);
    setName(addrLabel);
    setAddress(addrUrl);
    setProtocol(addrProto);
    setSavedNotice(false);
    setProblem(null);
    setAddressProblem(null);
    setLoggingIn(false);
  }

  useEffect(() => {
    if (!isOpen || row.address) return;
    let cancelled = false;
    void bridge
      .vendorLoadSettings(row.plugin)
      .then((data) => {
        if (!cancelled) setLoadedSettings({ plugin: row.plugin, data });
      })
      .catch(() => {
        if (!cancelled) setLoadedSettings({ plugin: row.plugin, data: null });
      });
    return () => {
      cancelled = true;
    };
  }, [isOpen, row.plugin, row.address]);

  useEffect(
    () => () => {
      if (savedTimerRef.current !== null) window.clearTimeout(savedTimerRef.current);
    },
    [],
  );

  const submitKey = async (e?: FormEvent) => {
    e?.preventDefault();
    if (!keyInput.trim() || sending) return;
    setSending(true);
    setProblem(null);
    try {
      await onAddKey(keyInput.trim());
      setKeyInput('');
      setTypingKey(false);
    } catch (err) {
      setProblem(String(err));
    } finally {
      setSending(false);
    }
  };

  const commitAddress = async (nextName = name, nextAddr = address, nextProto = protocol) => {
    if (!row.address) return;
    const tName = nextName.trim();
    const tAddr = nextAddr.trim();
    if (!tName || !tAddr) {
      setAddressProblem(t('drawer.vendor.nameAddressRequired'));
      return;
    }
    if (
      tName === row.address.label &&
      tAddr === row.address.baseUrl &&
      nextProto === row.address.protocol
    ) {
      setAddressProblem(null);
      return;
    }
    try {
      setAddressProblem(null);
      await onSaveAddress(tName, tAddr, nextProto);
      setSavedNotice(true);
      if (savedTimerRef.current !== null) window.clearTimeout(savedTimerRef.current);
      savedTimerRef.current = window.setTimeout(() => {
        savedTimerRef.current = null;
        setSavedNotice(false);
      }, 2000);
    } catch (err) {
      setAddressProblem(String(err));
    }
  };

  return (
    <Frame
      pic={<BrandLogo hint={row.name} icon={row.icon} w={26} marks={marks} />}
      title={row.name}
      sub={[row.plan, row.fetchState === 'waiting' ? t('drawer.vendor.fetchingModels') : ''].filter(Boolean).join(' · ')}
      foot={
        <>
          <Button
            variant="ghost"
            size="sm"
            data-t="remove-vendor"
            className="-ml-2 shrink-0 text-destructive hover:text-destructive"
            onClick={() => {
              onScheduleRemove(null, row.title);
              onClose();
            }}
          >
            <Trash2Icon className="size-4" />
            {t('common.delete')}
          </Button>
          {row.usedByAgentIds.length > 0 ? (
            <span className="truncate text-[12px] text-muted-foreground">
              {plural(row.usedByAgentIds.length, {
                one: 'drawer.vendor.usedByAgentsOne',
                other: 'drawer.vendor.usedByAgentsOther',
              })}
            </span>
          ) : null}
        </>
      }
    >
      {row.fetchState === 'failed' ? (
        <Notice
          tone="danger"
          action={
            <Button
              size="sm"
              variant="secondary"
              data-t="vendor-retry-models"
              className="-my-1.5"
              onClick={() => void bridge.vendorRefreshModels(row.plugin, row.id).then(onSnapshot)}
            >
              {t('common.retry')}
            </Button>
          }
        >
          {row.fetchError || t('drawer.vendor.fetchModelsFailed')}
        </Notice>
      ) : null}
      {row.models.length > 0 ? (
        <Line n={t('comp.modelPicker.label')}>
          <OfferModelsPicker vendor={row} marks={marks} outline onChange={onOfferModels} />
        </Line>
      ) : null}
      {row.quota ? (
        <Facts
          items={[
            { label: t('drawer.agent.quota'), value: <QuotaBar quota={row.quota} /> },
            ...(row.keys.length > 0
              ? [
                  {
                    label: hasLogin && !canApiKey ? t('drawer.vendor.signedInAccounts') : t('drawer.vendor.apiKey'),
                    value: plural(
                      row.keys.length,
                      hasLogin && !canApiKey
                        ? { one: 'vendors.state.accountsOne', other: 'vendors.state.accountsOther' }
                        : { one: 'vendors.state.keysOne', other: 'vendors.state.keysOther' },
                    ),
                  },
                ]
              : []),
          ]}
        />
      ) : null}

      {pluginSettings ? (
        // Without a key the settings are all there is to do here, and what is missing must be seen.
        <Fold
          key={`settings:${row.plugin}`}
          t="settings"
          title={t('drawer.vendor.connectionSettings')}
          summary={pluginSettings.statusSummary ?? undefined}
          defaultOpen={isKeylessPlugin || settingsIncomplete}
        >
          <DeclarativeSettingsForm
            plugin={row.plugin}
            provider={row.id}
            settings={pluginSettings}
            showTitle={false}
            onSaved={(snap, saved) => {
              setLoadedSettings((prev) =>
                prev && prev.plugin === row.plugin
                  ? { plugin: row.plugin, data: applySavedPluginSettings(prev.data, saved) }
                  : prev,
              );
              onSettingsSaved(snap);
            }}
          />
        </Fold>
      ) : null}

      {row.address ? (
        <Fold
          t="connection"
          title={t('drawer.vendor.connectionSettings')}
          summary={savedNotice ? <span className="text-success">{t('common.saved')}</span> : row.address.baseUrl}
        >
          <Line n={t('common.name')}>
            <Input
              aria-label={t('common.name')}
              value={name}
              onChange={(e) => setName(e.target.value)}
              onBlur={() => void commitAddress()}
              onKeyDown={(e) => {
                if (e.key === 'Enter' && !e.nativeEvent.isComposing) void commitAddress();
              }}
            />
          </Line>
          <Line n={t('drawer.vendor.address')}>
            <Input
              aria-label={t('drawer.vendor.address')}
              value={address}
              onChange={(e) => setAddress(e.target.value)}
              onBlur={() => void commitAddress()}
              onKeyDown={(e) => {
                if (e.key === 'Enter' && !e.nativeEvent.isComposing) void commitAddress();
              }}
            />
          </Line>
          <Line n={t('drawer.vendor.protocol')}>
            <Pick
              label={t('drawer.vendor.protocol')}
              t="protocol"
              v={protocol}
              opts={PROTOCOLS}
              on={(val) => {
                setProtocol(val);
                void commitAddress(name, address, val);
              }}
            />
          </Line>
        </Fold>
      ) : null}

      {addressProblem ? <Notice tone="danger">{addressProblem}</Notice> : null}

      {/* The list of keys grows, so it comes last and moves nothing that is fixed. */}
      {!isKeylessPlugin || row.keys.length > 0 || typingKey || showOptionalKey ? (
        <div data-t="vendor-keys" className="mt-4 border-t border-border/60 pt-3">
          {(!isKeylessPlugin || row.keys.length > 0 || typingKey) ? (
            <>
              <Sub>
                {hasLogin && !canApiKey
                  ? t('drawer.vendor.signedInAccounts')
                  : showOptionalKey
                    ? t('drawer.vendor.optionalApiKey')
                    : t('drawer.vendor.apiKey')}
              </Sub>
              {row.keys.map((k, idx) => {
                const rawName = k.label.trim() || k.masked;
                const displayName = hideAccounts
                  ? `${hasLogin && !canApiKey ? t('drawer.vendor.hiddenAccount') : t('drawer.vendor.hiddenKey')} #${idx + 1}`
                  : rawName;
                const badState =
                  k.cooldownSecs && k.cooldownSecs > 0
                    ? t('drawer.vendor.retryAfterSecs', { secs: k.cooldownSecs })
                    : k.health === 'invalid'
                      ? t('drawer.vendor.invalidKey')
                      : null;
                return (
                  <div key={k.id} className="flex min-h-11 items-center gap-2 border-b">
                    <span className="min-w-0 flex-1 truncate" title={hideAccounts ? undefined : displayName}>
                      {displayName}
                    </span>
                    {k.label.trim() ? (
                      <span className="text-[13px] text-muted-foreground tabular-nums">
                        {hideAccounts ? '••••' : k.masked}
                      </span>
                    ) : null}
                    {badState ? <span className="text-[13px] text-destructive">{badState}</span> : null}
                    <Button
                      variant="ghost"
                      size="icon-sm"
                      aria-label={t('drawer.vendor.deleteKeyAria', { name: displayName })}
                      className="text-muted-foreground hover:text-destructive"
                      onClick={() => onScheduleRemove(k.id, displayName)}
                    >
                      <Trash2Icon className="size-3.5" />
                    </Button>
                  </div>
                );
              })}

              {hasLogin ? (
                loggingIn ? (
                  <div className="pt-1">
                    <ProviderLoginPanel
                      plugin={row.plugin}
                      provider={row.id}
                      methods={row.authMethods}
                      isLocalWorkspace={isLocalWorkspace}
                      onOpenExternalUrl={onOpenExternalUrl}
                      onSuccess={(snap) => {
                        onSnapshot(snap);
                        setLoggingIn(false);
                      }}
                    />
                    <Button
                      type="button"
                      variant="ghost"
                      size="sm"
                      className="-ml-2 text-muted-foreground"
                      onClick={() => setLoggingIn(false)}
                    >
                      {t('drawer.vendor.cancelLogin')}
                    </Button>
                  </div>
                ) : (
                  <Opt t="add-login-account" icon={<PlusIcon className="size-4" />} onClick={() => setLoggingIn(true)}>
                    {t('drawer.vendor.signInNewAccount')}
                  </Opt>
                )
              ) : null}

              {canApiKey ? (
                typingKey ? (
                  <form className="flex items-center gap-2 py-2.5" onSubmit={submitKey}>
                    <Input
                      autoFocus
                      data-t="key"
                      type="password"
                      placeholder="sk-…"
                      aria-label={t('drawer.vendor.newKeyAria')}
                      autoComplete="off"
                      value={keyInput}
                      onChange={(e) => setKeyInput(e.target.value)}
                    />
                    <Button type="submit" data-t="save-key" disabled={!keyInput.trim()} loading={sending}>
                      {t('common.add')}
                    </Button>
                  </form>
                ) : (
                  <Opt t="type-key" icon={<PlusIcon className="size-4" />} onClick={() => setTypingKey(true)}>
                    {showOptionalKey ? t('drawer.vendor.addOptionalKey') : t('drawer.vendor.addKey')}
                  </Opt>
                )
              ) : null}
            </>
          ) : null}

          {showOptionalKey && row.keys.length === 0 && !typingKey ? (
            <div className="pt-2">
              <Opt t="type-key" icon={<PlusIcon className="size-4" />} onClick={() => setTypingKey(true)}>
                {t('drawer.vendor.addOptionalApiKey')}
              </Opt>
            </div>
          ) : null}

          {row.keys.length > 1 ? (
            <Fold
              t="strategy"
              title={t('drawer.vendor.strategy')}
              summary={strategies.find(([id]) => id === (row.strategy || 'failover'))?.[1]}
            >
              <Seg
                label={t('drawer.vendor.strategy')}
                t="strategy"
                v={row.strategy || 'failover'}
                opts={strategies}
                on={onSetStrategy}
              />
            </Fold>
          ) : null}
          {problem ? <Notice tone="danger">{problem}</Notice> : null}
        </div>
      ) : null}
    </Frame>
  );
}

function NewVendorDrawer({
  snapshot,
  forAgent,
  onSyncIndex,
  onLookInto,
  onConfirmInstall,
  onClearGetting,
  onAddKey,
  onAddAddress,
  onSnapshot,
  onSettingsSaved,
  onOpenVendor,
  onCreated,
  onOpenExternalUrl,
}: {
  snapshot: UiSnapshot;
  forAgent?: string;
  onSyncIndex: () => void;
  onLookInto: (id: string) => void;
  onConfirmInstall: () => void;
  onClearGetting: () => void;
  onAddKey: (plugin: string, id: string, key: string) => Promise<void>;
  onAddAddress: (
    template: string,
    name: string,
    address: string,
    protocol: string,
    key: string,
  ) => Promise<AddAddressResult>;
  onSnapshot: (snap: UiSnapshot) => void;
  onSettingsSaved: (snap: UiSnapshot) => void;
  /** The vendor was there already, and only its drawer can go on from here. */
  onOpenVendor: (plugin: string, id: string) => void;
  onCreated: () => void;
  onOpenExternalUrl: (url: string) => void;
}) {
  const { locale, t } = useI18n();
  const isLocalWorkspace = snapshot.workspace.active === 'local';
  const [query, setQuery] = useState('');
  const [selected, setSelected] = useState<
    | { kind: 'plugin'; id: string; isAnyAddress: boolean; fallback: Extract<UiAddable, { kind: 'plugin' }> }
    | { kind: 'ready'; plugin: string; fallback: Extract<UiAddable, { kind: 'ready' }> }
    | { kind: 'address'; id: string; isAnyAddress: boolean; fallback: Extract<UiAddable, { kind: 'address' }> }
    | null
  >(null);
  const [planIndex, setPlanIndex] = useState<number | null>(null);
  const [setupMode, setSetupMode] = useState<'login' | 'api_key'>('login');
  const [loadedSettings, setLoadedSettings] = useState<{
    plugin: string;
    data: UiPluginSettings | null;
  } | null>(null);
  const [onboardingValues, setOnboardingValues] = useState<Record<string, unknown>>({});
  const [onboardingHosts, setOnboardingHosts] = useState('');
  const [onboardingSig, setOnboardingSig] = useState('');
  const [name, setName] = useState('');
  const [address, setAddress] = useState('');
  const [protocol, setProtocol] = useState('openai');
  const [protocolPicked, setProtocolPicked] = useState(false);
  const [keyInput, setKeyInput] = useState('');
  const [sending, setSending] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const [clearGettingTick, setClearGettingTick] = useState(0);

  useIndexOnce(snapshot, onSyncIndex);

  // Derive live `chosen` from latest snapshot so async updates (e.g. plans/authMethods) never go stale.
  const chosen: UiAddable | null = useMemo(() => {
    if (!selected) return null;
    if (selected.kind === 'plugin') {
      if (selected.isAnyAddress && snapshot.anyAddress?.kind === 'plugin') return snapshot.anyAddress;
      return (
        snapshot.addable.find((a) => a.kind === 'plugin' && a.id === selected.id) ??
        selected.fallback
      );
    }
    if (selected.kind === 'ready') {
      return (
        snapshot.addable.find((a) => a.kind === 'ready' && a.plugin === selected.plugin) ??
        selected.fallback
      );
    }
    if (selected.isAnyAddress && snapshot.anyAddress?.kind === 'address') return snapshot.anyAddress;
    return (
      snapshot.addable.find((a) => a.kind === 'address' && a.id === selected.id) ??
      selected.fallback
    );
  }, [selected, snapshot.addable, snapshot.anyAddress]);

  const selectChoice = (choice: UiAddable) => {
    if (choice.kind === 'plugin') {
      setSelected({
        kind: 'plugin',
        id: choice.id,
        isAnyAddress: choice.isAnyAddress,
        fallback: choice,
      });
    } else if (choice.kind === 'ready') {
      setSelected({ kind: 'ready', plugin: choice.plugin, fallback: choice });
    } else {
      setSelected({
        kind: 'address',
        id: choice.id,
        isAnyAddress: choice.isAnyAddress,
        fallback: choice,
      });
    }
    setProblem(null);
    setKeyInput('');
    setProtocolPicked(false);
    setLoadedSettings(null);
    setOnboardingSig('');
    if (choice.kind === 'address') {
      setProtocol(choice.protocol || 'openai');
      setName(choice.id ? choice.label : '');
      setAddress(choice.id ? choice.baseUrl : '');
    } else {
      setName('');
      setAddress('');
      setProtocol('openai');
    }
    if (choice.kind === 'ready') {
      setPlanIndex(choice.plans.length === 1 ? 0 : null);
      const firstPlan = choice.plans[0];
      const firstMethod = firstPlan?.authMethods[0]?.id;
      const preferLogin =
        firstPlan !== undefined &&
        loginMethodsOf(firstPlan.authMethods, isLocalWorkspace).length > 0 &&
        firstMethod !== 'api_key';
      setSetupMode(preferLogin ? 'login' : 'api_key');
    } else {
      setPlanIndex(null);
    }
  };

  // If a plugin we were installing finished starting, advance automatically to its setup or vendor drawer.
  const activeRow =
    chosen?.kind === 'plugin' ? snapshot.vendors.find((v) => v.plugin === chosen.id) : undefined;
  const readyChoice =
    chosen?.kind === 'plugin' && !activeRow
      ? chosen.isAnyAddress
        ? snapshot.anyAddress
        : snapshot.addable.find((a) => a.kind === 'ready' && a.plugin === chosen.id)
      : null;

  if (readyChoice && readyChoice.kind !== 'plugin') {
    selectChoice(readyChoice);
    setClearGettingTick((n) => n + 1);
  }

  useEffect(() => {
    if (clearGettingTick > 0) onClearGetting();
  }, [clearGettingTick, onClearGetting]);

  useEffect(() => {
    if (!activeRow) return;
    onClearGetting();
    onOpenVendor(activeRow.plugin, activeRow.id);
  }, [activeRow, onClearGetting, onOpenVendor]);

  const activePlan =
    chosen?.kind === 'ready' && planIndex !== null ? chosen.plans[planIndex] : null;
  const activeReadyPlugin = chosen?.kind === 'ready' ? chosen.plugin : null;
  const settingsReady = !activeReadyPlugin || loadedSettings?.plugin === activeReadyPlugin;
  const pluginSettings =
    activeReadyPlugin && loadedSettings?.plugin === activeReadyPlugin ? loadedSettings.data : null;

  useEffect(() => {
    if (!activeReadyPlugin) return;
    let cancelled = false;
    void bridge
      .vendorLoadSettings(activeReadyPlugin)
      .then((data) => {
        if (!cancelled) setLoadedSettings({ plugin: activeReadyPlugin, data });
      })
      .catch(() => {
        if (!cancelled) setLoadedSettings({ plugin: activeReadyPlugin, data: null });
      });
    return () => {
      cancelled = true;
    };
  }, [activeReadyPlugin]);

  const currentOnboardingSig = pluginSettings
    ? `${pluginSettings.plugin}:${pluginSettings.module}:${JSON.stringify(pluginSettings.values)}:${pluginSettings.grantedHosts.join(',')}`
    : '';
  if (currentOnboardingSig && onboardingSig !== currentOnboardingSig && pluginSettings) {
    setOnboardingSig(currentOnboardingSig);
    setOnboardingValues(defaultSettingsValuesOf(pluginSettings));
    setOnboardingHosts(pluginSettings.grantedHosts.join(', '));
  }

  useDraft(
    isNewVendorDraft(chosen, {
      key: keyInput,
      name,
      address,
      settingsChanged:
        pluginSettings !== null &&
        currentOnboardingSig === onboardingSig &&
        (JSON.stringify(onboardingValues) !== JSON.stringify(defaultSettingsValuesOf(pluginSettings)) ||
          onboardingHosts !== pluginSettings.grantedHosts.join(', ')),
    }),
  );

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return snapshot.addable;
    return snapshot.addable.filter((item) => {
      const label = item.kind === 'address' ? item.label : item.name;
      const id = item.kind === 'ready' ? item.plugin : item.id;
      return `${label} ${id}`.toLowerCase().includes(q);
    });
  }, [snapshot.addable, query]);

  const handleBack = () => {
    setSelected(null);
    setKeyInput('');
    setProblem(null);
    onClearGetting();
  };

  const handleSubmit = async (e?: FormEvent) => {
    e?.preventDefault();
    if (!chosen || sending) return;
    if (chosen.kind === 'ready') {
      const plan = planIndex !== null ? chosen.plans[planIndex] : null;
      if (!plan) {
        setProblem(t('drawer.vendor.selectPlan'));
        return;
      }
      if (!keyInput.trim()) {
        setProblem(t('drawer.vendor.enterKey'));
        return;
      }
      const extraFields = onboardingFieldsOf(pluginSettings, false);
      let settingsPayload: Record<string, unknown> | null = null;
      let settingsHosts: string[] | null = null;
      if (pluginSettings && extraFields.length > 0) {
        const built = buildSettingsPayload(pluginSettings.fields, extraFields, onboardingValues, locale);
        if (built.ok === false) {
          setProblem(built.error);
          return;
        }
        const hasAllowHosts = extraFields.some((f) => f.kind === 'allow_hosts');
        const hosts = hasAllowHosts ? parseHostList(onboardingHosts) : null;
        if (hosts) {
          const missing = suggestMissingHosts(
            extraFields,
            onboardingValues,
            hosts,
            pluginSettings.manifestHosts,
          );
          if (missing.length > 0 && hosts.length === 0) {
            setProblem(t('drawer.vendor.allowHostFirst', { host: missing[0] }));
            return;
          }
        }
        settingsPayload = built.payload;
        settingsHosts = hosts;
      }
      setSending(true);
      setProblem(null);
      try {
        if (pluginSettings && settingsPayload) {
          const nextSnap = await bridge.vendorSaveSettings({
            plugin: plan.plugin,
            provider: plan.id,
            module: pluginSettings.module,
            values: settingsPayload,
            grantedHosts: settingsHosts,
          });
          onSnapshot(nextSnap);
        }
        await onAddKey(plan.plugin, plan.id, keyInput.trim());
        onCreated();
      } catch (err) {
        setProblem(String(err));
      } finally {
        setSending(false);
      }
    } else if (chosen.kind === 'address') {
      setSending(true);
      setProblem(null);
      try {
        await onAddAddress(chosen.id, name, address, protocol, keyInput);
        onCreated();
      } catch (err) {
        setProblem(String(err));
      } finally {
        setSending(false);
      }
    }
  };

  if (!chosen) {
    return (
      <Frame
        title={t('comp.modelPicker.addVendor')}
        sub={forAgent ? t('drawer.newVendor.forAgentSub', { agent: forAgent }) : undefined}
        foot={
          snapshot.anyAddress ? (
            <Button
              variant="ghost"
              size="sm"
              data-t="any-address"
              className="-ml-2"
              onClick={() => selectChoice(snapshot.anyAddress!)}
            >
              <GlobeIcon className="size-4" />
              {snapshot.anyAddress.kind === 'address'
                ? snapshot.anyAddress.label
                : snapshot.anyAddress.name}
            </Button>
          ) : undefined
        }
      >
        <div className="py-1.5">
          <Input.Group size="sm">
            <Input.Addon>
              <SearchIcon className="size-4" />
            </Input.Addon>
            <Input
              autoFocus
              data-t="vendor-search"
              placeholder={t('common.search')}
              aria-label={t('drawer.newVendor.searchAria')}
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter' && filtered[0]) {
                  selectChoice(filtered[0]);
                }
              }}
            />
          </Input.Group>
        </div>

        <div className="mt-1">
          {filtered.map((item) => {
            const label = item.kind === 'address' ? item.label : item.name;
            const key =
              item.kind === 'ready'
                ? `ready:${item.plugin}`
                : `${item.kind}:${item.id || item.kind}`;
            const end =
              item.kind === 'plugin'
                ? item.paused
                  ? t('common.disabled')
                  : undefined
                : item.kind === 'address'
                  ? t('drawer.vendor.address')
                  : item.plans.every((p) => p.keyless)
                    ? t('drawer.newVendor.tagSettings')
                    : item.plans.every((p) => !supportsApiKey(p.authMethods))
                      ? t('drawer.vendor.signIn')
                      : t('drawer.newVendor.tagKey');
            return (
              <Opt
                key={key}
                t={`v:${label}`}
                icon={
                  <BrandLogo
                    hint={label}
                    icon={item.kind === 'address' ? null : item.icon}
                    w={22}
                    marks={snapshot.marks}
                    globeFallback={item.kind !== 'ready' && item.isAnyAddress}
                  />
                }
                end={end}
                onClick={() => selectChoice(item)}
              >
                {label}
              </Opt>
            );
          })}

          <IndexState snapshot={snapshot} what={t('pluginGate.subject.vendor')} onSyncIndex={onSyncIndex} />
          {filtered.length === 0 && !snapshot.indexMissing ? (
            <p className="px-1 py-4 text-[13px] text-muted-foreground">{t('common.noResults')}</p>
          ) : null}
        </div>
      </Frame>
    );
  }

  const titleLabel = chosen.kind === 'address' ? chosen.label : chosen.name;
  const headerTitle = (
    <span className="flex items-center gap-2">
      <Button
        variant="ghost"
        size="icon-sm"
        aria-label={t('common.back')}
        className="-ml-2"
        onClick={handleBack}
      >
        <ChevronLeftIcon />
      </Button>
      <BrandLogo
        hint={titleLabel}
        icon={chosen.kind === 'address' ? null : chosen.icon}
        w={24}
        marks={snapshot.marks}
        globeFallback={chosen.kind !== 'ready' && chosen.isAnyAddress}
      />
      <span className="truncate">{titleLabel}</span>
    </span>
  );

  if (chosen.kind === 'plugin') {
    return (
      <PluginGate
        id={chosen.id}
        paused={chosen.paused}
        title={headerTitle}
        actionLabel={t('pluginGate.continue')}
        pendingLabel={t('pluginGate.preparing')}
        snapshot={snapshot}
        onLookInto={onLookInto}
        onConfirmInstall={onConfirmInstall}
      />
    );
  }

  const activeLoginMethods = activePlan
    ? loginMethodsOf(activePlan.authMethods, isLocalWorkspace)
    : [];
  const activeCanApiKey = activePlan ? supportsApiKey(activePlan.authMethods) : true;
  const activeKeyless = Boolean(activePlan?.keyless);
  const onboardingFields = onboardingFieldsOf(pluginSettings, activeKeyless);
  const useLoginFlow =
    chosen.kind === 'ready' &&
    !activeKeyless &&
    activeLoginMethods.length > 0 &&
    (!activeCanApiKey || setupMode === 'login');
  const waitingSettingsBeforeLogin = chosen.kind === 'ready' && useLoginFlow && !settingsReady;
  const hideFormSubmit = chosen.kind === 'ready' && (activeKeyless || useLoginFlow);

  return (
    <form className="flex min-h-0 flex-1 flex-col" onSubmit={handleSubmit}>
      <Frame
        title={headerTitle}
        foot={
          hideFormSubmit ? undefined : (
            <Button type="submit" className="ml-auto" data-t="add-vendor-submit" loading={sending}>
              {t('common.add')}
            </Button>
          )
        }
      >
        {chosen.kind === 'ready' ? (
          <>
            {chosen.plans.length > 1 ? (
              <Line n={t('drawer.vendor.plan')}>
                <div className="flex flex-col gap-2 py-1">
                  {chosen.plans.map((p, idx) => (
                    <label key={`${p.plugin}:${p.id}`} className="flex items-center gap-2 text-[14px]">
                      <input
                        type="radio"
                        name="vendor-plan"
                        className="accent-primary"
                        checked={planIndex === idx}
                        onChange={() => {
                          setPlanIndex(idx);
                          setProblem(null);
                          const hasLogin = loginMethodsOf(p.authMethods, isLocalWorkspace).length > 0;
                          const canKey = supportsApiKey(p.authMethods);
                          const preferLogin =
                            hasLogin &&
                            (!canKey || (!keyInput.trim() && p.authMethods[0]?.id !== 'api_key'));
                          setSetupMode(preferLogin ? 'login' : 'api_key');
                        }}
                      />
                      <span>{p.name || p.id}</span>
                    </label>
                  ))}
                </div>
              </Line>
            ) : null}

            {activeKeyless ? (
              pluginSettings ? (
                <DeclarativeSettingsForm
                  plugin={activePlan!.plugin}
                  provider={activePlan!.id}
                  settings={pluginSettings}
                  submitLabel={t('drawer.vendor.saveAndEnable')}
                  showTitle={false}
                  showTestButton={false}
                  onSaved={(snap) => {
                    onSettingsSaved(snap);
                  }}
                />
              ) : (
                <Waiting label={t('drawer.vendor.loadingSettings')} />
              )
            ) : (
              <>
                {activeLoginMethods.length > 0 && activeCanApiKey ? (
                  <div className="py-1.5">
                    <Seg
                      label={t('drawer.vendor.setupMode')}
                      t="setup-mode"
                      v={setupMode}
                      opts={[
                        ['login', t('drawer.vendor.modeLogin')],
                        ['api_key', t('drawer.vendor.apiKey')],
                      ]}
                      on={(val) => {
                        setSetupMode(val === 'api_key' ? 'api_key' : 'login');
                        setProblem(null);
                      }}
                    />
                  </div>
                ) : null}

                {useLoginFlow && activePlan ? (
                  waitingSettingsBeforeLogin ? (
                    <Waiting label={t('drawer.vendor.loadingLoginConfig')} />
                  ) : (
                    <ProviderLoginPanel
                      plugin={activePlan.plugin}
                      provider={activePlan.id}
                      methods={activePlan.authMethods}
                      isLocalWorkspace={isLocalWorkspace}
                      preLoginSettings={pluginSettings}
                      preLoginFields={onboardingFields}
                      onSettingsSaved={(snap) => {
                        onSnapshot(snap);
                        void bridge
                          .vendorLoadSettings(activePlan.plugin)
                          .then((data) => setLoadedSettings({ plugin: activePlan.plugin, data }))
                          .catch(() => {});
                      }}
                      onOpenExternalUrl={onOpenExternalUrl}
                      onSuccess={(snap) => {
                        onSnapshot(snap);
                        onCreated();
                      }}
                    />
                  )
                ) : (
                  <>
                    {!settingsReady ? (
                      <Waiting label={t('drawer.vendor.loadingConfig')} />
                    ) : onboardingFields.length > 0 && pluginSettings && activePlan ? (
                      <div className="pb-1">
                        <ConfigFieldsList
                          fields={onboardingFields}
                          values={onboardingValues}
                          hostsText={onboardingHosts}
                          manifestHosts={pluginSettings.manifestHosts}
                          allowPrivateNetwork={pluginSettings.allowPrivateNetwork}
                          onValueChange={(k, v) =>
                            setOnboardingValues((prev) => ({ ...prev, [k]: v }))
                          }
                          onHostsChange={setOnboardingHosts}
                        />
                      </div>
                    ) : null}
                    <Line n={t('drawer.newVendor.tagKey')}>
                      <Input
                        autoFocus={onboardingFields.length === 0}
                        data-t="key"
                        type="password"
                        placeholder="sk-…"
                        aria-label={t('drawer.newVendor.tagKey')}
                        autoComplete="off"
                        value={keyInput}
                        onChange={(e) => setKeyInput(e.target.value)}
                      />
                    </Line>
                    {activePlan?.console ? (
                      <div className="py-3">
                        <Button
                          type="button"
                          variant="ghost"
                          size="sm"
                          className="-ml-2 text-muted-foreground"
                          onClick={() => onOpenExternalUrl(activePlan.console!)}
                        >
                          {t('drawer.vendor.getKey')}
                          <ExternalLinkIcon className="size-3.5" />
                        </Button>
                      </div>
                    ) : null}
                  </>
                )}
              </>
            )}
          </>
        ) : (
          <>
            <Line n={t('common.name')}>
              <Input
                autoFocus={!chosen.id}
                aria-label={t('common.name')}
                placeholder={t('common.name')}
                value={name}
                onChange={(e) => setName(e.target.value)}
              />
            </Line>
            <Line n={t('drawer.vendor.address')}>
              <Input
                autoFocus={Boolean(chosen.id)}
                aria-label={t('drawer.vendor.address')}
                placeholder="https://"
                value={address}
                onChange={(e) => {
                  const val = e.target.value;
                  setAddress(val);
                  if (!chosen.id && !protocolPicked) {
                    setProtocol(detectProtocol(val) ?? 'openai');
                  }
                }}
              />
            </Line>
            <Line n={t('drawer.newVendor.tagKey')}>
              <Input
                data-t="key"
                type="password"
                placeholder="sk-…"
                aria-label={t('drawer.newVendor.tagKey')}
                autoComplete="off"
                value={keyInput}
                onChange={(e) => setKeyInput(e.target.value)}
              />
            </Line>
            <Line n={t('drawer.vendor.protocol')}>
              <Pick
                label={t('drawer.vendor.protocol')}
                t="protocol"
                v={protocol}
                opts={PROTOCOLS}
                on={(val) => {
                  setProtocol(val);
                  setProtocolPicked(true);
                }}
              />
            </Line>
          </>
        )}
        {problem ? <Notice tone="danger">{problem}</Notice> : null}
      </Frame>
    </form>
  );
}

/** How long the drawer takes to leave, and how long it waits for what it was asked to show. */
const LEAVE_MS = 260;
const WAIT_MS = 4000;
/** A press on a drag region goes to the window system, and no click follows. A window that has not moved by then was only pressed. */
const DRAG_MS = 180;

interface HeldDrawer {
  key: string;
  /** Took the place of something else in the open drawer. */
  swapped: boolean;
  drawer: NonNullable<DrawerState>;
  snapshot: UiSnapshot;
}

function StandalonePluginDrawer({
  id,
  title,
  snapshot,
  onLookInto,
  onConfirmInstall,
  onClearGetting,
  onInstalled,
  onClose,
}: {
  id: string;
  title: string;
  snapshot: UiSnapshot;
  onLookInto: (id: string) => void;
  onConfirmInstall: () => void;
  onClearGetting: () => void;
  onInstalled?: (id: string) => void;
  onClose: () => void;
}) {
  const installedPlugin = snapshot.plugins.find((p) => p.id === id) ?? null;
  const isActive =
    Boolean(installedPlugin?.enabled) ||
    (snapshot.usageStatus?.pluginId === id && Boolean(snapshot.usageStatus.available)) ||
    (snapshot.router.pluginId === id && snapshot.router.active);
  const paused = Boolean(installedPlugin && !installedPlugin.enabled);

  useEffect(() => {
    if (!isActive) return;
    onClearGetting();
    onInstalled?.(id);
    onClose();
  }, [isActive, id, onClearGetting, onInstalled, onClose]);

  useEffect(() => () => onClearGetting(), [onClearGetting]);

  return (
    <PluginGate
      id={id}
      paused={paused}
      title={title}
      snapshot={snapshot}
      onLookInto={onLookInto}
      onConfirmInstall={onConfirmInstall}
    />
  );
}

export function DrawerHost({
  drawer,
  snapshot,
  forAgent,
  favorites,
  hiddenAgents,
  onFavoritesChange,
  onHideAgent,
  onShowAgent,
  onClose,
  apply,
  onExtView,
  onGoTools,
  onOpenDrawer,
  onChooseModel,
  onSetEffort,
  onUpdatePolicy,
  onTurn,
  onOfferModels,
  onAddKey,
  onSetStrategy,
  onSaveAddress,
  onAddAddress,
  onScheduleRemove,
  onSnapshot,
  onVendorSettingsSaved,
  onSyncIndex,
  onLookInto,
  onConfirmInstall,
  onClearGetting,
  onPluginInstalled,
  onOpenExternalUrl,
  onCreated,
  pendingLeave,
  onStay,
  onLeave,
}: {
  drawer: DrawerState;
  snapshot: UiSnapshot;
  /** The agent that is waiting for its first vendor. */
  forAgent?: string;
  favorites: string[];
  hiddenAgents: string[];
  onFavoritesChange: (favs: string[]) => void;
  onHideAgent: (pluginId: string) => void;
  onShowAgent: (pluginId: string) => void;
  /** Returns true if the drawer closed, false if a draft holds it. */
  onClose: () => boolean;
  apply: Apply;
  onExtView: (view: string) => void;
  onGoTools: () => void;
  onOpenDrawer: (next: DrawerState) => void;
  onChooseModel: (pluginId: string, modelId: string) => void;
  onSetEffort: (pluginId: string, effort: string | null) => void;
  onUpdatePolicy: (
    pluginId: string,
    patch: {
      yoloMode?: boolean;
      syncModels?: boolean;
      syncMcp?: boolean;
      syncSkills?: boolean;
      syncRules?: boolean;
    },
  ) => void;
  onTurn: (pluginId: string, on: boolean) => void;
  onOfferModels: (plugin: string, id: string, models: string[], on: boolean) => void;
  onAddKey: (plugin: string, id: string, key: string) => Promise<void>;
  onSetStrategy: (plugin: string, pool: string, strategy: string) => void;
  onSaveAddress: (
    plugin: string,
    id: string,
    name: string,
    address: string,
    protocol: string,
  ) => Promise<void>;
  onAddAddress: (
    template: string,
    name: string,
    address: string,
    protocol: string,
    key: string,
  ) => Promise<AddAddressResult>;
  onScheduleRemove: (plugin: string, id: string, keyId: number | null, label: string) => void;
  onSnapshot: (snap: UiSnapshot) => void;
  /** Commits snapshot after vendor settings save; returns true if the drawer closed and focus should move outside. */
  onVendorSettingsSaved: (snap: UiSnapshot, source: VendorSettingsSaveSource) => boolean;
  onSyncIndex: () => void;
  onLookInto: (id: string) => void;
  onConfirmInstall: () => void;
  onClearGetting: () => void;
  onPluginInstalled?: (id: string) => void;
  onOpenExternalUrl: (url: string) => void;
  /** A new entry was made; returns true if the drawer closed for it. */
  onCreated: (source: 'new-vendor' | 'new-ext') => boolean;
  /** Something wants to take the drawer away while it holds a draft. */
  pendingLeave: boolean;
  onStay: () => void;
  /** Gives the draft up and goes on; returns true if the drawer closed. */
  onLeave: () => boolean;
}) {
  const { t } = useI18n();
  const box = useRef<HTMLDivElement>(null);
  const outside = useRef<HTMLElement | null>(null);

  const dismissDrawer = useCallback(() => {
    if (onClose()) restoreFocusOutside(box.current, document.activeElement, outside.current);
  }, [onClose]);

  const leaveDraft = useCallback(() => {
    if (onLeave()) restoreFocusOutside(box.current, document.activeElement, outside.current);
  }, [onLeave]);

  const handleVendorSettingsSaved = useCallback(
    (snap: UiSnapshot, source: VendorSettingsSaveSource) => {
      if (onVendorSettingsSaved(snap, source)) {
        restoreFocusOutside(box.current, document.activeElement, outside.current);
      }
    },
    [onVendorSettingsSaved],
  );

  const finishCreate = useCallback(
    (source: 'new-vendor' | 'new-ext') => {
      if (onCreated(source)) restoreFocusOutside(box.current, document.activeElement, outside.current);
    },
    [onCreated],
  );

  const openVendor = useCallback(
    (plugin: string, id: string) => onOpenDrawer({ kind: 'vendor', plugin, id }),
    [onOpenDrawer],
  );

  const renderDrawer = (
    target: NonNullable<DrawerState>,
    snap: UiSnapshot,
    isOpen: boolean,
  ): { key: string; body: ReactNode } | null => {
    if (target.kind === 'plugin-companion') {
      const plugin = snap.plugins.find((p) => p.id === target.id && p.companion);
      if (!plugin?.companion) return null;
      return {
        key: `plugin-companion:${plugin.id}:${plugin.version}`,
        body: (
          <PluginCompanionDrawer
            kind={plugin.companion}
            plugin={plugin}
            marks={snap.marks}
            open={isOpen}
            onGoTools={onGoTools}
          />
        ),
      };
    }
    if (target.kind === 'agent') {
      const agent = snap.agents.find((a) => a.id === target.id);
      if (!agent) return null;
      return {
        key: `agent:${agent.id}`,
        body: (
          <AgentDrawer
            agent={agent}
            confirming={target.confirming}
            snapshot={snap}
            favorites={favorites}
            onFavoritesChange={onFavoritesChange}
            onChooseModel={(modelId) => onChooseModel(agent.id, modelId)}
            onSetEffort={(effort) => onSetEffort(agent.id, effort)}
            onUpdatePolicy={(patch) => onUpdatePolicy(agent.id, patch)}
            onTurn={(on) => onTurn(agent.id, on)}
            onHide={agent.on ? undefined : () => onHideAgent(agent.id)}
            onGoAddVendor={() => onOpenDrawer({ kind: 'new-vendor' })}
            onGoTools={onGoTools}
          />
        ),
      };
    }
    if (target.kind === 'vendor') {
      const row = snap.vendors.find((v) => v.plugin === target.plugin && v.id === target.id);
      if (!row) return null;
      return {
        key: `vendor:${row.plugin}:${row.id}`,
        body: (
          <VendorDrawer
            row={row}
            marks={snap.marks}
            isLocalWorkspace={snap.workspace.active === 'local'}
            hideAccounts={snap.prefs.hideAccounts}
            isOpen={isOpen}
            onOfferModels={(models, on) => onOfferModels(row.plugin, row.id, models, on)}
            onAddKey={(k) => onAddKey(row.plugin, row.id, k)}
            onSetStrategy={(strategy) => onSetStrategy(row.plugin, row.pool, strategy)}
            onSaveAddress={(n, a, p) => onSaveAddress(row.plugin, row.id, n, a, p)}
            onScheduleRemove={(keyId, label) => onScheduleRemove(row.plugin, row.id, keyId, label)}
            onSnapshot={onSnapshot}
            onSettingsSaved={(nextSnap) =>
              handleVendorSettingsSaved(nextSnap, {
                kind: 'vendor',
                plugin: row.plugin,
                id: row.id,
              })
            }
            onOpenExternalUrl={onOpenExternalUrl}
            onClose={dismissDrawer}
          />
        ),
      };
    }
    if (target.kind === 'new-agent') {
      return {
        key: `new-agent:${target.id ?? ''}`,
        body: (
          <NewAgentDrawer
            snapshot={snap}
            start={target.id}
            hiddenAgents={hiddenAgents}
            onHideAgent={onHideAgent}
            onShowAgent={onShowAgent}
            onSyncIndex={onSyncIndex}
            onLookInto={onLookInto}
            onConfirmInstall={onConfirmInstall}
            onClearGetting={onClearGetting}
            onClose={onClose}
          />
        ),
      };
    }
    if (target.kind === 'kit') {
      const kit = snap.kits.find((k) => k.id === target.id);
      if (!kit && target.id) return null;
      return {
        key: `kit:${target.id ?? ''}`,
        body: <KitDrawer snapshot={snap} kit={kit} apply={apply} onView={onExtView} onClose={onClose} />,
      };
    }
    if (target.kind === 'ext') {
      const ext = snap.extensions.find((e) => e.key === target.key);
      if (!ext) return null;
      return {
        key: `ext:${ext.key}`,
        body:
          ext.kind === 'rules' ? (
            <RulesDrawer
              ext={ext}
              snapshot={snap}
              apply={apply}
              pendingLeave={pendingLeave}
              onLeave={leaveDraft}
            />
          ) : (
            <ToolDrawer
              ext={ext}
              snapshot={snap}
              apply={apply}
              onClose={onClose}
              onOpenExternalUrl={onOpenExternalUrl}
            />
          ),
      };
    }
    if (target.kind === 'new-ext') {
      return {
        key: 'new-ext',
        body: (
          <AddToolDrawer
            snapshot={snap}
            start={target.paths}
            onSyncIndex={onSyncIndex}
            onLookInto={onLookInto}
            onConfirmInstall={onConfirmInstall}
            onClearGetting={onClearGetting}
            onView={onExtView}
            onCreated={() => finishCreate('new-ext')}
          />
        ),
      };
    }
    if (target.kind === 'new-vendor') {
      return {
        key: 'new-vendor',
        body: (
          <NewVendorDrawer
            snapshot={snap}
            forAgent={forAgent}
            onSyncIndex={onSyncIndex}
            onLookInto={onLookInto}
            onConfirmInstall={onConfirmInstall}
            onClearGetting={onClearGetting}
            onAddKey={onAddKey}
            onAddAddress={onAddAddress}
            onSnapshot={onSnapshot}
            onSettingsSaved={(nextSnap) =>
              handleVendorSettingsSaved(nextSnap, { kind: 'new-vendor' })
            }
            onOpenVendor={openVendor}
            onCreated={() => finishCreate('new-vendor')}
            onOpenExternalUrl={onOpenExternalUrl}
          />
        ),
      };
    }
    return {
      key: `plugin:${target.id}`,
      body: (
        <StandalonePluginDrawer
          id={target.id}
          title={target.title}
          snapshot={snap}
          onLookInto={onLookInto}
          onConfirmInstall={onConfirmInstall}
          onClearGetting={onClearGetting}
          onInstalled={onPluginInstalled}
          onClose={dismissDrawer}
        />
      ),
    };
  };

  const active = drawer ? renderDrawer(drawer, snapshot, true) : null;
  const [held, setHeld] = useState<HeldDrawer | null>(null);

  if (
    active &&
    drawer &&
    (!held || held.key !== active.key || held.snapshot !== snapshot || held.drawer !== drawer)
  ) {
    setHeld({
      key: active.key,
      swapped: held !== null && (held.swapped || held.key !== active.key),
      drawer,
      snapshot,
    });
  }

  const empty = active === null;
  const asked = drawer !== null;
  useEffect(() => {
    if (!empty || held === null) return;
    const timer = window.setTimeout(
      () => {
        setHeld(null);
        if (asked) onClose();
      },
      asked ? WAIT_MS : LEAVE_MS,
    );
    return () => window.clearTimeout(timer);
  }, [empty, held, asked, onClose]);

  const fallback = !active && held ? renderDrawer(held.drawer, held.snapshot, false) : null;
  const shown = active
    ? {
        key: active.key,
        body: active.body,
        swapped: held !== null && (held.swapped || held.key !== active.key),
      }
    : fallback && held
      ? { key: held.key, body: fallback.body, swapped: held.swapped }
      : null;
  const open = asked && shown !== null;

  useEffect(() => {
    const onFocus = (e: FocusEvent) => {
      if (e.target instanceof HTMLElement && !box.current?.contains(e.target)) outside.current = e.target;
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (
        open &&
        e.key === 'Escape' &&
        !e.defaultPrevented &&
        !document.querySelector(FLOATING_OVERLAY_SELECTOR)
      ) {
        dismissDrawer();
      }
    };
    document.addEventListener('keydown', onKeyDown);
    document.addEventListener('focusin', onFocus);
    return () => {
      document.removeEventListener('keydown', onKeyDown);
      document.removeEventListener('focusin', onFocus);
    };
  }, [open, dismissDrawer]);

  // No layer lies over the page: a press goes to what is under it, and this only watches.
  useEffect(() => {
    let pressedOn: PressPlace | null = null;
    let overlayAtPress = false;
    const headerPress = new HeaderPress(DRAG_MS);
    const placeOf = (e: Event) => {
      const target = e.target as Element;
      return placeOfPress(target, Boolean(box.current?.contains(target)));
    };
    const onPointerDown = (e: PointerEvent) => {
      pressedOn = placeOf(e);
      overlayAtPress = document.querySelector(FLOATING_OVERLAY_SELECTOR) !== null;
      const onHeader =
        open &&
        !overlayAtPress &&
        e.button === 0 &&
        pressedOn === 'blank' &&
        (e.target as Element).closest('[data-tauri-drag-region]') !== null;
      headerPress.press(onHeader ? () => `${window.screenX},${window.screenY}` : null, dismissDrawer);
    };
    const onClick = (e: MouseEvent) => {
      const outcome = resolvePagePress({ open, overlayAtPress, pressedOn, releasedOn: placeOf(e) });
      pressedOn = null;
      overlayAtPress = false;
      if (outcome === 'swallow') e.stopPropagation();
      else if (outcome === 'open') {
        const row = (e.target as Element).closest('[data-drawer-row]');
        row?.querySelector<HTMLElement>('[data-drawer-open]')?.click();
      }
      else if (outcome === 'dismiss' && !(e.target as Element).closest('[data-tauri-drag-region]')) dismissDrawer();
    };
    document.addEventListener('pointerdown', onPointerDown, true);
    document.addEventListener('click', onClick, true);
    return () => {
      headerPress.cancel();
      document.removeEventListener('pointerdown', onPointerDown, true);
      document.removeEventListener('click', onClick, true);
    };
  }, [open, dismissDrawer]);

  const rulesOpen =
    drawer?.kind === 'ext' && snapshot.extensions.find((e) => e.key === drawer.key)?.kind === 'rules';

  return (
      <div
        ref={box}
        data-open={open ? '' : undefined}
        inert={!open}
        className="drawer pointer-events-none absolute inset-y-0 right-0 z-30 flex w-[440px] max-w-full p-2"
      >
        <Sheet side="right">
          <Sheet.Content
            inline
            showClose={false}
            role="dialog"
            aria-labelledby={open ? 'drawer-title' : undefined}
            aria-label={open ? undefined : t('common.configure')}
            data-panel={open ? drawer?.kind : undefined}
            className="w-full max-w-none rounded-[20px]"
          >
            <Button
              variant="ghost"
              size="icon"
              aria-label={t('common.close')}
              data-t="close"
              className="absolute top-6 right-3 z-10"
              onClick={dismissDrawer}
            >
              <XIcon />
            </Button>
            {shown ? (
              <div
                key={shown.key}
                data-swapped={shown.swapped ? '' : undefined}
                className="drawer-body flex min-h-0 flex-1 flex-col"
              >
                {shown.body}
              </div>
            ) : null}
            {/* The rules have an answer of their own, which can also save. */}
            {open && pendingLeave && !rulesOpen ? (
              <div data-t="draft-leave" className="shrink-0 border-t px-6 py-1">
                <Notice
                  tone="warn"
                  action={
                    <div className="-my-1 flex shrink-0 gap-1.5">
                      <Button size="sm" variant="ghost" data-t="draft-discard" onClick={leaveDraft}>
                        {t('drawer.rules.discard')}
                      </Button>
                      <Button size="sm" data-t="draft-stay" onClick={onStay}>
                        {t('drawer.draft.stay')}
                      </Button>
                    </div>
                  }
                >
                  {t('drawer.draft.notice')}
                </Notice>
              </div>
            ) : null}
          </Sheet.Content>
        </Sheet>
      </div>
  );
}
