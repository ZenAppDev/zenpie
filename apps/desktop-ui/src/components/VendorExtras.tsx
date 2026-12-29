import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  CheckIcon,
  ChevronDownIcon,
  ChevronRightIcon,
  CopyIcon,
  ExternalLinkIcon,
  HardDriveIcon,
  PlugZapIcon,
  RefreshCwIcon,
  ShieldCheckIcon,
} from 'lucide-react';
import { Button } from '@/components/panelui/button';
import { Input } from '@/components/panelui/input';
import { Switch } from '@/components/panelui/switch';
import { bridge } from '../bridge';
import type {
  UiAuthFinishResult,
  UiAuthMethod,
  UiAuthStart,
  UiConfigField,
  UiPluginSettings,
  UiSnapshot,
} from '../types';
import { Waiting } from './Dither';
import { Line, Notice, Pick, Seg, Sub } from './shared';
import {
  buildSettingsPayload,
  defaultSettingsValuesOf,
  fieldVisible,
  localPresetOf,
  loginMethodsOf,
  parseHostList,
  suggestMissingHosts,
} from './vendor-helpers';

const MAX_DEVICE_POLLS = 60;

function stringListValue(v: unknown): string {
  if (Array.isArray(v)) return v.map((x) => String(x)).join(', ');
  return typeof v === 'string' ? v : '';
}

/**
 * Single shared declarative field renderer used by both initial onboarding (NewVendorDrawer)
 * and ongoing vendor editing (VendorDrawer). Drives all hints from plugin manifest + schema.
 */
export function ConfigFieldsList({
  fields,
  values,
  hostsText,
  manifestHosts,
  allowPrivateNetwork,
  onValueChange,
  onHostsChange,
}: {
  fields: UiConfigField[];
  values: Record<string, unknown>;
  hostsText: string;
  manifestHosts: string[];
  allowPrivateNetwork: boolean;
  onValueChange: (key: string, value: unknown) => void;
  onHostsChange: (next: string) => void;
}) {
  const parsedHosts = useMemo(() => parseHostList(hostsText), [hostsText]);
  const missingHosts = useMemo(
    () => suggestMissingHosts(fields, values, parsedHosts, manifestHosts),
    [fields, values, parsedHosts, manifestHosts],
  );

  const grantHosts = (toAdd: string[]) => {
    const next = [...parsedHosts];
    for (const h of toAdd) {
      if (!next.includes(h)) next.push(h);
    }
    onHostsChange(next.join(', '));
  };

  return (
    <>
      {fields
        .filter((f) => fieldVisible(f, values))
        .map((field) => {
          if (field.kind === 'allow_hosts') {
            return (
              <div key={field.key} className="space-y-1.5 border-b py-2.5">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <span className="text-[13.5px] font-medium">{field.label}</span>
                  {missingHosts.map((host) => (
                    <Button
                      key={host}
                      type="button"
                      size="sm"
                      variant="secondary"
                      data-t="grant-host-chip"
                      onClick={() => grantHosts([host])}
                    >
                      <ShieldCheckIcon className="size-3.5" />
                      放行 {host}
                    </Button>
                  ))}
                </div>
                <Input
                  data-t={`field:${field.key}`}
                  aria-label={field.label}
                  placeholder={field.placeholder ?? '多个主机用逗号分隔'}
                  value={hostsText}
                  onChange={(e) => onHostsChange(e.target.value)}
                />
                {field.description ? (
                  <p className="text-[12px] text-muted-foreground">
                    {field.description.replace(/。$/, '')}
                  </p>
                ) : null}
              </div>
            );
          }

          if (field.kind === 'bool') {
            return (
              <Line key={field.key} n={field.label}>
                <Switch
                  checked={Boolean(values[field.key])}
                  aria-label={field.label}
                  onCheckedChange={(checked) => onValueChange(field.key, checked)}
                />
              </Line>
            );
          }

          if (field.kind === 'select' && field.options.length > 0) {
            if (field.label.length > 6) {
              return (
                <div key={field.key} className="space-y-1.5 border-b py-2.5">
                  <label className="block text-[13.5px] font-medium">{field.label}</label>
                  <Pick
                    label={field.label}
                    t={`field:${field.key}`}
                    v={String(values[field.key] ?? field.options[0]?.value ?? '')}
                    opts={field.options.map((o) => [o.value, o.label])}
                    on={(val) => onValueChange(field.key, val)}
                    w="w-full"
                  />
                  {field.description ? (
                    <p className="text-[12px] text-muted-foreground">
                      {field.description.replace(/。$/, '')}
                    </p>
                  ) : null}
                </div>
              );
            }
            return (
              <Line key={field.key} n={field.label}>
                <Pick
                  label={field.label}
                  t={`field:${field.key}`}
                  v={String(values[field.key] ?? field.options[0]?.value ?? '')}
                  opts={field.options.map((o) => [o.value, o.label])}
                  on={(val) => onValueChange(field.key, val)}
                />
              </Line>
            );
          }

          if (field.kind === 'string_list') {
            return (
              <div key={field.key} className="space-y-1.5 border-b py-2.5">
                <label className="block text-[13.5px] font-medium">{field.label}</label>
                <Input
                  data-t={`field:${field.key}`}
                  aria-label={field.label}
                  placeholder={field.placeholder ?? '多个值用逗号分隔'}
                  value={stringListValue(values[field.key])}
                  onChange={(e) => onValueChange(field.key, e.target.value)}
                />
                {field.description ? (
                  <p className="text-[12px] text-muted-foreground">
                    {field.description.replace(/。$/, '')}
                  </p>
                ) : null}
              </div>
            );
          }

          const localPreset = localPresetOf(field, allowPrivateNetwork);
          return (
            <div key={field.key} className="space-y-1.5 border-b py-2.5">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <label className="text-[13.5px] font-medium">
                  {field.label}
                  {field.required ? <span className="ml-0.5 text-destructive">*</span> : null}
                </label>
                {localPreset && String(values[field.key] ?? '').trim() !== localPreset.url ? (
                  <Button
                    type="button"
                    size="sm"
                    variant="ghost"
                    data-t="local-url-preset"
                    className="h-6 px-2 text-[12px] text-muted-foreground"
                    onClick={() => {
                      onValueChange(field.key, localPreset.url);
                      grantHosts([localPreset.host]);
                    }}
                  >
                    填入本机 {localPreset.url.replace(/^http:\/\//, '')}
                  </Button>
                ) : null}
              </div>
              <Input
                data-t={`field:${field.key}`}
                type={field.kind === 'integer' || field.kind === 'number' ? 'number' : 'text'}
                aria-label={field.label}
                placeholder={field.placeholder ?? ''}
                value={String(values[field.key] ?? '')}
                onChange={(e) => onValueChange(field.key, e.target.value)}
              />
              {field.description ? (
                <p className="text-[12px] text-muted-foreground">
                  {field.description.replace(/。$/, '')}
                </p>
              ) : null}
            </div>
          );
        })}
    </>
  );
}

export function DeclarativeSettingsForm({
  plugin,
  provider,
  settings,
  submitLabel = '保存设置',
  showTitle = true,
  showTestButton = true,
  hideWhenOnlyAdvanced = false,
  onSaved,
}: {
  plugin: string;
  provider: string | null;
  settings: UiPluginSettings;
  submitLabel?: string;
  showTitle?: boolean;
  showTestButton?: boolean;
  hideWhenOnlyAdvanced?: boolean;
  onSaved: (snapshot: UiSnapshot) => void;
}) {
  const [values, setValues] = useState<Record<string, unknown>>(() =>
    defaultSettingsValuesOf(settings),
  );
  const [hostsText, setHostsText] = useState(() => settings.grantedHosts.join(', '));
  const [showAdvanced, setShowAdvanced] = useState(false);
  const [saving, setSaving] = useState(false);
  const [savedNotice, setSavedNotice] = useState(false);
  const [testing, setTesting] = useState(false);
  const [testResult, setTestResult] = useState<{ ok: boolean; message: string } | null>(null);
  const [problem, setProblem] = useState<string | null>(null);

  const settingsSig = `${settings.plugin}:${settings.module}:${JSON.stringify(settings.values)}:${settings.grantedHosts.join(',')}`;
  const [prevSig, setPrevSig] = useState(settingsSig);
  if (prevSig !== settingsSig) {
    setPrevSig(settingsSig);
    setValues(defaultSettingsValuesOf(settings));
    setHostsText(settings.grantedHosts.join(', '));
    setSavedNotice(false);
    setProblem(null);
  }

  const allowHostsField = useMemo(
    () => settings.fields.find((f) => f.kind === 'allow_hosts') ?? null,
    [settings.fields],
  );
  const primaryFields = useMemo(
    () => settings.fields.filter((f) => !f.advanced),
    [settings.fields],
  );
  const advancedFields = useMemo(
    () => settings.fields.filter((f) => f.advanced),
    [settings.fields],
  );

  const onlyAdvanced = primaryFields.length === 0;
  if (hideWhenOnlyAdvanced && onlyAdvanced) {
    return null;
  }
  const showActions = !onlyAdvanced || showAdvanced;

  const handleSave = async () => {
    if (saving) return;
    const requiredFields = settings.fields.filter((f) => f.required);
    const built = buildSettingsPayload(settings.fields, requiredFields, values);
    if (built.ok === false) {
      setProblem(built.error);
      return;
    }
    const parsedHosts = parseHostList(hostsText);
    const missingHosts = suggestMissingHosts(
      settings.fields,
      values,
      parsedHosts,
      settings.manifestHosts,
    );
    if (allowHostsField && missingHosts.length > 0 && parsedHosts.length === 0) {
      setProblem(`请先放行主机 ${missingHosts[0]}`);
      return;
    }
    setSaving(true);
    setProblem(null);
    setSavedNotice(false);
    try {
      const nextSnap = await bridge.vendorSaveSettings({
        plugin,
        provider,
        module: settings.module,
        values: built.payload,
        grantedHosts: allowHostsField ? parsedHosts : null,
      });
      setSavedNotice(true);
      onSaved(nextSnap);
    } catch (err) {
      setProblem(String(err));
    } finally {
      setSaving(false);
    }
  };

  const handleTest = async () => {
    if (testing) return;
    setTesting(true);
    setTestResult(null);
    try {
      const res = await bridge.vendorTestConnection(plugin);
      setTestResult(res);
    } catch (err) {
      setTestResult({ ok: false, message: String(err) });
    } finally {
      setTesting(false);
    }
  };

  return (
    <div className="space-y-1">
      {showTitle && !onlyAdvanced ? (
        <div className="flex items-baseline justify-between">
          <Sub>连接设置</Sub>
          {savedNotice ? <span className="text-[12px] text-success">已保存</span> : null}
        </div>
      ) : null}

      <ConfigFieldsList
        fields={primaryFields}
        values={values}
        hostsText={hostsText}
        manifestHosts={settings.manifestHosts}
        allowPrivateNetwork={settings.allowPrivateNetwork}
        onValueChange={(k, v) => setValues((prev) => ({ ...prev, [k]: v }))}
        onHostsChange={setHostsText}
      />

      {advancedFields.length > 0 ? (
        <div className="pt-1">
          <div className="flex items-center justify-between">
            <Button
              type="button"
              variant="ghost"
              size="sm"
              className="-ml-2 text-muted-foreground"
              onClick={() => setShowAdvanced((v) => !v)}
            >
              {showAdvanced ? (
                <ChevronDownIcon className="size-3.5" />
              ) : (
                <ChevronRightIcon className="size-3.5" />
              )}
              高级设置
            </Button>
            {onlyAdvanced && savedNotice ? (
              <span className="text-[12px] text-success">已保存</span>
            ) : null}
          </div>
          {showAdvanced ? (
            <div className="mt-1">
              <ConfigFieldsList
                fields={advancedFields}
                values={values}
                hostsText={hostsText}
                manifestHosts={settings.manifestHosts}
                allowPrivateNetwork={settings.allowPrivateNetwork}
                onValueChange={(k, v) => setValues((prev) => ({ ...prev, [k]: v }))}
                onHostsChange={setHostsText}
              />
            </div>
          ) : null}
        </div>
      ) : null}

      {problem ? (
        <Notice tone="danger">{problem}</Notice>
      ) : testResult ? (
        <Notice tone={testResult.ok ? 'ok' : 'danger'}>{testResult.message}</Notice>
      ) : null}

      {showActions ? (
        <div className="flex items-center gap-2 pt-3">
          <Button
            type="button"
            size="sm"
            data-t="save-plugin-settings"
            loading={saving}
            onClick={() => void handleSave()}
          >
            {submitLabel}
          </Button>
          {showTestButton && settings.hasTestAction ? (
            <Button
              type="button"
              size="sm"
              variant="secondary"
              data-t="test-plugin-connection"
              loading={testing}
              onClick={() => void handleTest()}
            >
              <PlugZapIcon className="size-3.5" />
              测试连接
            </Button>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}

export function ProviderLoginPanel({
  plugin,
  provider,
  methods,
  isLocalWorkspace,
  preLoginSettings,
  preLoginFields,
  onSettingsSaved,
  onOpenExternalUrl,
  onSuccess,
}: {
  plugin: string;
  provider: string;
  methods: UiAuthMethod[];
  isLocalWorkspace: boolean;
  preLoginSettings?: UiPluginSettings | null;
  preLoginFields?: UiConfigField[];
  onSettingsSaved?: (snapshot: UiSnapshot) => void;
  onOpenExternalUrl: (url: string) => void;
  onSuccess: (snapshot: UiSnapshot, message: string) => void;
}) {
  const availableMethods = useMemo(
    () => loginMethodsOf(methods, isLocalWorkspace),
    [methods, isLocalWorkspace],
  );
  const omittedLocalImport = !isLocalWorkspace && methods.some((m) => m.id === 'local_import');
  const activePreFields = useMemo(() => preLoginFields ?? [], [preLoginFields]);
  const hasPreFields = Boolean(preLoginSettings && activePreFields.length > 0);
  const preFieldsMissing = Boolean(
    preLoginSettings &&
      activePreFields.some((f) => {
        if (f.kind === 'allow_hosts') return false;
        const v = preLoginSettings.values[f.key] ?? f.default;
        return v === undefined || v === null || String(v).trim() === '';
      }),
  );

  const initialMethod = useMemo(() => {
    if (isLocalWorkspace && availableMethods.some((m) => m.id === 'local_import')) {
      return 'local_import';
    }
    return availableMethods[0]?.id ?? 'oauth';
  }, [availableMethods, isLocalWorkspace]);

  // Never auto-fire authorize when required pre-login settings (e.g. OAuth client_id) are still empty.
  const shouldAutoStart =
    !preFieldsMissing &&
    ((isLocalWorkspace && initialMethod === 'local_import') || availableMethods.length === 1);

  const [selectedMethod, setSelectedMethod] = useState(initialMethod);
  const [preValues, setPreValues] = useState<Record<string, unknown>>(() =>
    preLoginSettings ? defaultSettingsValuesOf(preLoginSettings) : {},
  );
  const [preHosts, setPreHosts] = useState(() => preLoginSettings?.grantedHosts.join(', ') ?? '');
  const preSig = preLoginSettings
    ? `${preLoginSettings.plugin}:${JSON.stringify(preLoginSettings.values)}:${preLoginSettings.grantedHosts.join(',')}`
    : '';
  const [prevPreSig, setPrevPreSig] = useState(preSig);
  if (prevPreSig !== preSig) {
    setPrevPreSig(preSig);
    setPreValues(preLoginSettings ? defaultSettingsValuesOf(preLoginSettings) : {});
    setPreHosts(preLoginSettings?.grantedHosts.join(', ') ?? '');
  }

  const [starting, setStarting] = useState(shouldAutoStart);
  const [finishing, setFinishing] = useState(false);
  const [challenge, setChallenge] = useState<UiAuthStart | null>(null);
  const [selectedSourceId, setSelectedSourceId] = useState<string>('');
  const [manualInput, setManualInput] = useState('');
  const [labelInput, setLabelInput] = useState('');
  const [copiedCode, setCopiedCode] = useState(false);
  const [statusText, setStatusText] = useState<string | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [pendingGrant, setPendingGrant] = useState<{ token: string; host: string } | null>(null);
  const [polling, setPolling] = useState(false);
  const [loopbackActive, setLoopbackActive] = useState(false);

  const pollCountRef = useRef(0);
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

  const handleFinishOutcome = useCallback(
    (res: UiAuthFinishResult): boolean => {
      if (res.kind === 'done') {
        setPolling(false);
        setPendingGrant(null);
        setStatusText(null);
        onSuccess(res.snapshot, res.message);
        return true;
      }
      if (res.kind === 'hostGrantRequired') {
        setPolling(false);
        setPendingGrant({ token: res.grantToken, host: res.host });
        setStatusText(`需要放行 ${res.host} 以刷新登录令牌`);
        return true;
      }
      return false;
    },
    [onSuccess],
  );

  const applyAuthStart = useCallback((res: UiAuthStart) => {
    setChallenge(res);
    activeHandleRef.current = res.loopbackHandleId;
    setLoopbackActive(Boolean(res.loopbackHandleId));
    if (res.mode === 'local_import' && res.localImport) {
      const detected = res.localImport.sources.find((s) => s.detected);
      setSelectedSourceId(detected?.id ?? res.localImport.sources[0]?.id ?? '');
      const count = res.localImport.sources.filter((s) => s.detected).length;
      setStatusText(
        count > 0
          ? `发现 ${count} 个本机登录来源，确认后才会读取凭据`
          : '未在默认路径检测到本机登录，请先在对应客户端登录',
      );
    } else if (res.mode === 'loopback') {
      setStatusText(
        res.loopbackPort
          ? `已在本机端口 ${res.loopbackPort} 等待回调，请在浏览器完成登录`
          : '请在浏览器完成登录，完成后自动回传',
      );
    } else if (res.mode === 'callback_manual') {
      setStatusText(res.loopbackError ?? '请在浏览器完成登录后粘贴回调链接');
    } else {
      setStatusText('请在浏览器输入下方设备码，完成后会自动保存');
      setPolling(true);
    }
  }, []);

  const startAuth = useCallback(
    async (methodId: string) => {
      if (activeHandleRef.current) {
        void bridge.vendorAuthCancelLoopback(activeHandleRef.current);
        activeHandleRef.current = null;
      }
      setProblem(null);

      // Atomically validate and save any inline pre-login settings before initiating authorize.
      if (preLoginSettings && activePreFields.length > 0) {
        const built = buildSettingsPayload(preLoginSettings.fields, activePreFields, preValues);
        if (built.ok === false) {
          setProblem(built.error);
          return;
        }
        const hasAllowHosts = activePreFields.some((f) => f.kind === 'allow_hosts');
        const hosts = hasAllowHosts ? parseHostList(preHosts) : null;
        setStarting(true);
        try {
          const snap = await bridge.vendorSaveSettings({
            plugin,
            provider,
            module: preLoginSettings.module,
            values: built.payload,
            grantedHosts: hosts,
          });
          onSettingsSaved?.(snap);
        } catch (err) {
          if (mountedRef.current) {
            setProblem(String(err));
            setStarting(false);
          }
          return;
        }
      } else {
        setStarting(true);
      }

      setStatusText(null);
      setPendingGrant(null);
      setManualInput('');
      setChallenge(null);
      setPolling(false);
      setLoopbackActive(false);
      pollCountRef.current = 0;

      try {
        const res = await bridge.vendorAuthStart(plugin, provider, methodId);
        if (!mountedRef.current) {
          if (res.loopbackHandleId) {
            void bridge.vendorAuthCancelLoopback(res.loopbackHandleId);
          }
          return;
        }
        applyAuthStart(res);
      } catch (err) {
        if (mountedRef.current) {
          setProblem(String(err));
        }
      } finally {
        if (mountedRef.current) setStarting(false);
      }
    },
    [
      plugin,
      provider,
      preLoginSettings,
      activePreFields,
      preValues,
      preHosts,
      onSettingsSaved,
      applyAuthStart,
    ],
  );

  // Decision 1A: auto-probe local_import on local workspace or auto-start single method when prerequisites are met.
  useEffect(() => {
    if (!shouldAutoStart) return;
    let cancelled = false;
    void bridge
      .vendorAuthStart(plugin, provider, initialMethod)
      .then((res) => {
        if (cancelled || !mountedRef.current) {
          if (res.loopbackHandleId) {
            void bridge.vendorAuthCancelLoopback(res.loopbackHandleId);
          }
          return;
        }
        applyAuthStart(res);
        setStarting(false);
      })
      .catch((err) => {
        if (cancelled || !mountedRef.current) return;
        setProblem(String(err));
        setStarting(false);
      });
    return () => {
      cancelled = true;
    };
  }, [plugin, provider, initialMethod, shouldAutoStart, applyAuthStart]);

  const submitFinish = useCallback(
    async (inputOverride?: string) => {
      if (!challenge || finishingRef.current) return;
      finishingRef.current = true;
      setFinishing(true);
      setProblem(null);
      try {
        const res = await bridge.vendorAuthFinish({
          plugin,
          provider,
          authId: challenge.authId,
          input: inputOverride ?? manualInput.trim(),
          label: labelInput.trim(),
          hostCodeVerifier: challenge.hostCodeVerifier,
          redirectOrigin: challenge.redirectOrigin,
        });
        if (!mountedRef.current) return;
        const done = handleFinishOutcome(res);
        if (!done) {
          setStatusText('等待浏览器确认授权，请完成网页授权后重试');
        }
      } catch (err) {
        if (mountedRef.current) setProblem(String(err));
      } finally {
        finishingRef.current = false;
        if (mountedRef.current) setFinishing(false);
      }
    },
    [challenge, plugin, provider, manualInput, labelInput, handleFinishOutcome],
  );

  const submitLocalImport = useCallback(async () => {
    if (!challenge?.localImport || !selectedSourceId || finishingRef.current) return;
    finishingRef.current = true;
    setFinishing(true);
    setProblem(null);
    try {
      const res = await bridge.vendorAuthFinishLocalImport({
        plugin,
        provider,
        authId: challenge.authId,
        sessionId: challenge.localImport.sessionId,
        sourceId: selectedSourceId,
        label: labelInput.trim(),
      });
      if (!mountedRef.current) return;
      handleFinishOutcome(res);
    } catch (err) {
      if (mountedRef.current) setProblem(String(err));
    } finally {
      finishingRef.current = false;
      if (mountedRef.current) setFinishing(false);
    }
  }, [challenge, selectedSourceId, plugin, provider, labelInput, handleFinishOutcome]);

  const confirmHostGrant = useCallback(async () => {
    if (!pendingGrant || finishingRef.current) return;
    finishingRef.current = true;
    setFinishing(true);
    setProblem(null);
    try {
      const res = await bridge.vendorAuthGrantAndFinish(pendingGrant.token);
      if (!mountedRef.current) return;
      handleFinishOutcome(res);
    } catch (err) {
      if (mountedRef.current) setProblem(String(err));
    } finally {
      finishingRef.current = false;
      if (mountedRef.current) setFinishing(false);
    }
  }, [pendingGrant, handleFinishOutcome]);

  useEffect(() => {
    if (challenge?.mode !== 'loopback' || !challenge.loopbackHandleId) return;
    const handleId = challenge.loopbackHandleId;
    const timer = window.setInterval(() => {
      void bridge.vendorAuthPollLoopback(handleId).then((ev) => {
        if (!mountedRef.current) return;
        if (ev.status === 'received') {
          activeHandleRef.current = null;
          setLoopbackActive(false);
          setManualInput(ev.target);
          setStatusText('已收到浏览器回调，正在完成登录');
          void submitFinish(ev.target);
        } else if (ev.status === 'timeout') {
          activeHandleRef.current = null;
          setLoopbackActive(false);
          setStatusText('本机回调等待已超时，请重新发起授权或粘贴回调链接');
        } else if (ev.status === 'error') {
          activeHandleRef.current = null;
          setLoopbackActive(false);
          setStatusText(`自动回调监听中断（${ev.error}），可粘贴回调链接完成登录`);
        }
      });
    }, 600);
    return () => window.clearInterval(timer);
  }, [challenge, submitFinish]);

  useEffect(() => {
    if (!polling || !challenge || challenge.mode !== 'device_code') return;
    const intervalMs = Math.max(2000, (challenge.intervalSecs || 5) * 1000);
    const timer = window.setInterval(() => {
      if (finishingRef.current) return;
      pollCountRef.current += 1;
      if (pollCountRef.current > MAX_DEVICE_POLLS) {
        setPolling(false);
        setStatusText('自动检测已暂停，完成网页授权后点击「我已完成授权」');
        return;
      }
      void bridge
        .vendorAuthFinish({
          plugin,
          provider,
          authId: challenge.authId,
          input: '',
          label: labelInput.trim(),
          hostCodeVerifier: challenge.hostCodeVerifier,
          redirectOrigin: challenge.redirectOrigin,
        })
        .then((res) => {
          if (!mountedRef.current) return;
          handleFinishOutcome(res);
        })
        .catch((err) => {
          if (!mountedRef.current) return;
          setPolling(false);
          setProblem(String(err));
        });
    }, intervalMs);
    return () => window.clearInterval(timer);
  }, [polling, challenge, plugin, provider, labelInput, handleFinishOutcome]);

  const copyUserCode = (code: string) => {
    void navigator.clipboard?.writeText(code);
    setCopiedCode(true);
    window.setTimeout(() => setCopiedCode(false), 1800);
  };

  if (availableMethods.length === 0) {
    return (
      <Notice tone="muted">
        当前远程工作区不支持本机凭据导入，请切换到本机工作区或改用其他登录方式
      </Notice>
    );
  }

  return (
    <div className="space-y-3 py-2">
      {omittedLocalImport ? (
        <Notice tone="muted">
          远程工作区已隐藏本机客户端导入，可使用设备码或浏览器登录
        </Notice>
      ) : null}

      {availableMethods.length > 1 ? (
        <div className="overflow-x-auto pb-0.5">
          <Seg
            label="登录方式"
            t="auth-method"
            v={selectedMethod}
            opts={availableMethods.map((m) => [m.id, m.label])}
            on={(next) => {
              setSelectedMethod(next);
              if (!preFieldsMissing) void startAuth(next);
            }}
          />
        </div>
      ) : null}

      {hasPreFields && !challenge && preLoginSettings ? (
        <div className="space-y-1">
          <ConfigFieldsList
            fields={activePreFields}
            values={preValues}
            hostsText={preHosts}
            manifestHosts={preLoginSettings.manifestHosts}
            allowPrivateNetwork={preLoginSettings.allowPrivateNetwork}
            onValueChange={(k, v) => setPreValues((prev) => ({ ...prev, [k]: v }))}
            onHostsChange={setPreHosts}
          />
        </div>
      ) : null}

      {!challenge && !starting ? (
        <div className="pt-1">
          <Button
            type="button"
            data-t="auth-start"
            onClick={() => void startAuth(selectedMethod)}
          >
            开始{availableMethods.find((m) => m.id === selectedMethod)?.label ?? '登录'}
          </Button>
        </div>
      ) : null}

      {starting ? <Waiting label="正在向服务商申请登录授权" /> : null}

      {challenge?.mode === 'local_import' && challenge.localImport ? (
        <div className="space-y-2.5">
          {challenge.localImport.sources.map((src) => {
            const selected = selectedSourceId === src.id;
            return (
              <button
                key={src.id}
                type="button"
                data-t={`import-src:${src.id}`}
                onClick={() => setSelectedSourceId(src.id)}
                className={`flex w-full items-start gap-2.5 rounded-lg border px-3 py-2.5 text-left transition-colors ${
                  selected
                    ? 'border-foreground/50 bg-accent/60'
                    : 'border-border bg-background hover:bg-accent/35'
                }`}
              >
                <HardDriveIcon className="mt-0.5 size-4 shrink-0 text-muted-foreground" />
                <div className="min-w-0 flex-1 space-y-0.5">
                  <div className="flex items-center justify-between gap-2">
                    <span className="text-[13.5px] font-medium">{src.label}</span>
                    <span
                      className={`text-[12px] ${src.detected ? 'text-success' : 'text-muted-foreground'}`}
                    >
                      {src.detected ? '已检测到' : '未找到'}
                    </span>
                  </div>
                  <p className="truncate font-mono text-[12px] text-muted-foreground">
                    {src.displayPath}
                  </p>
                  {src.readScopeHint ? (
                    <p className="text-[12px] text-muted-foreground">{src.readScopeHint}</p>
                  ) : null}
                </div>
              </button>
            );
          })}

          {challenge.localImport.sources.some((s) => s.id === selectedSourceId && s.detected) ? (
            <div className="flex items-center gap-2 pt-1">
              <Button
                type="button"
                data-t="confirm-local-import"
                loading={finishing}
                onClick={() => void submitLocalImport()}
              >
                确认导入
              </Button>
              <Button
                type="button"
                variant="ghost"
                size="sm"
                onClick={() => void startAuth('local_import')}
              >
                <RefreshCwIcon className="size-3.5" />
                重新检测
              </Button>
            </div>
          ) : (
            <Button
              type="button"
              variant="secondary"
              size="sm"
              onClick={() => void startAuth('local_import')}
            >
              <RefreshCwIcon className="size-3.5" />
              重新检测本机凭据
            </Button>
          )}

          {challenge.localImport.allowManualPaste ? (
            <div className="space-y-1.5 border-t pt-2.5">
              <label htmlFor="auth-manual-json" className="block text-[12.5px] text-muted-foreground">
                或粘贴本机凭据 JSON
              </label>
              <div className="flex items-center gap-2">
                <Input
                  id="auth-manual-json"
                  data-t="auth-manual-input"
                  placeholder="粘贴凭据 JSON"
                  value={manualInput}
                  onChange={(e) => setManualInput(e.target.value)}
                />
                <Button
                  type="button"
                  variant="secondary"
                  disabled={!manualInput.trim()}
                  loading={finishing}
                  onClick={() => void submitFinish()}
                >
                  导入
                </Button>
              </div>
            </div>
          ) : null}
        </div>
      ) : null}

      {challenge && challenge.mode !== 'local_import' ? (
        <div className="space-y-3 rounded-lg border bg-muted/25 p-3.5">
          {challenge.userCode ? (
            <div className="flex items-center justify-between gap-2 rounded-md border bg-background px-3 py-2">
              <span
                data-t="device-user-code"
                className="font-mono text-[18px] font-semibold tracking-widest tabular-nums"
              >
                {challenge.userCode}
              </span>
              <Button
                type="button"
                size="sm"
                variant="ghost"
                onClick={() => copyUserCode(challenge.userCode!)}
              >
                {copiedCode ? (
                  <CheckIcon className="size-3.5 text-success" />
                ) : (
                  <CopyIcon className="size-3.5" />
                )}
                {copiedCode ? '已复制' : '复制设备码'}
              </Button>
            </div>
          ) : null}

          {challenge.instructions ? (
            <p className="text-[12.5px] text-muted-foreground">
              {challenge.instructions.replace(/。$/, '')}
            </p>
          ) : null}

          <div className="flex flex-wrap items-center gap-2">
            {challenge.verificationUri ? (
              <Button
                type="button"
                data-t="auth-open-browser"
                onClick={() => onOpenExternalUrl(challenge.verificationUri!)}
              >
                打开浏览器登录
                <ExternalLinkIcon className="size-3.5" />
              </Button>
            ) : null}
            {challenge.mode === 'device_code' ? (
              <Button
                type="button"
                variant="secondary"
                data-t="auth-verify-now"
                loading={finishing}
                onClick={() => void submitFinish()}
              >
                我已完成授权
              </Button>
            ) : null}
            <Button
              type="button"
              variant="ghost"
              size="sm"
              onClick={() => void startAuth(selectedMethod)}
            >
              重新发起
            </Button>
          </div>

          {challenge.mode === 'loopback' || challenge.mode === 'callback_manual' ? (
            <div className="space-y-1.5 border-t pt-2.5">
              <label htmlFor="auth-callback-url" className="block text-[12px] text-muted-foreground">
                若浏览器未自动跳回，可复制地址栏回调链接粘贴到此处
              </label>
              <div className="flex items-center gap-2">
                <Input
                  id="auth-callback-url"
                  data-t="auth-callback-input"
                  placeholder="http://localhost:..."
                  value={manualInput}
                  onChange={(e) => setManualInput(e.target.value)}
                />
                <Button
                  type="button"
                  variant="secondary"
                  disabled={!manualInput.trim()}
                  loading={finishing}
                  onClick={() => void submitFinish()}
                >
                  完成
                </Button>
              </div>
            </div>
          ) : null}
        </div>
      ) : null}

      {challenge ? (
        <Line n="账号备注">
          <Input
            data-t="auth-label"
            placeholder="可选，例如 工作账号"
            value={labelInput}
            onChange={(e) => setLabelInput(e.target.value)}
          />
        </Line>
      ) : null}

      {pendingGrant ? (
        <Notice
          tone="warn"
          action={
            <Button
              type="button"
              size="sm"
              variant="secondary"
              data-t="confirm-host-grant"
              loading={finishing}
              onClick={() => void confirmHostGrant()}
            >
              放行并继续
            </Button>
          }
        >
          允许该插件访问 {pendingGrant.host} 以刷新登录令牌
        </Notice>
      ) : null}

      {polling || (challenge?.mode === 'loopback' && loopbackActive) ? (
        <Waiting label={statusText ?? '等待浏览器完成登录'} />
      ) : statusText && !problem ? (
        <Notice tone="muted">{statusText}</Notice>
      ) : null}

      {problem ? <Notice tone="danger">{problem}</Notice> : null}
    </div>
  );
}
