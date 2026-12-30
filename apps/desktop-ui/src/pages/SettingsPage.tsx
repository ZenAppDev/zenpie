import { useEffect, useRef, useState } from 'react';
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
import { Line, Notice, Seg, Sub } from '../components/shared';
import type { UiOtaComponentState, UiOtaPrefs, UiSnapshot } from '../types';

export type SettingsSection = 'plugins' | 'network' | 'sync' | 'general';

function PluginsSection({
  snapshot,
  onSyncIndex,
  onApplyUpdates,
  onTogglePlugin,
  onRemovePlugin,
}: {
  snapshot: UiSnapshot;
  onSyncIndex: () => void;
  onApplyUpdates: () => void;
  onTogglePlugin: (id: string, host: 'local' | 'gateway', enabled: boolean) => void;
  onRemovePlugin: (id: string, host: 'local' | 'gateway') => void;
}) {
  const [confirmRemove, setConfirmRemove] = useState<string | null>(null);
  const updatable = snapshot.plugins.filter((p) => p.hasUpdate).length;

  return (
    <div className="space-y-2">
      <div className="flex flex-wrap items-center justify-between gap-2 pt-3 pb-1">
        <Sub flush>
          已安装插件
          {snapshot.plugins.length > 0 ? (
            <span className="ml-1.5 font-normal text-muted-foreground tabular-nums">{snapshot.plugins.length}</span>
          ) : null}
        </Sub>
        <div className="flex items-center gap-2">
          {updatable > 0 ? (
            <Button size="sm" data-t="plugins-update-all" onClick={onApplyUpdates}>
              升级 {updatable} 个插件
            </Button>
          ) : null}
          <Button
            size="sm"
            variant="ghost"
            data-t="plugins-sync"
            loading={snapshot.indexLoading}
            className="-mr-2.5 text-muted-foreground"
            onClick={onSyncIndex}
          >
            <RefreshCwIcon className="size-3.5" />
            检查索引
          </Button>
        </div>
      </div>

      {snapshot.plugins.length > 0 ? (
        <div className="divide-y border-y">
          {snapshot.plugins.map((p) => (
            <div key={`${p.host}:${p.id}`} className="flex min-h-14 items-center justify-between gap-3 py-2">
              <div className="flex min-w-0 flex-1 items-center gap-3">
                <span className="grid size-7 shrink-0 place-items-center">
                  <BrandLogo hint={p.name} icon={p.icon} w={20} marks={snapshot.marks} />
                </span>
                <div className="min-w-0 flex-1">
                  <div className="flex items-center gap-2">
                    <span className="truncate font-medium">{p.name}</span>
                    <span className="font-mono text-[12px] text-muted-foreground">v{p.version}</span>
                    <span className="rounded-sm bg-secondary px-1.5 py-0.5 text-[12px] text-muted-foreground">
                      {p.host === 'local' ? '本机' : '网关'}
                    </span>
                    {p.hasUpdate ? (
                      <span className="rounded-sm bg-success-soft px-1.5 py-0.5 text-[12px] text-success">可升级</span>
                    ) : null}
                  </div>
                  <div className="mt-0.5 flex items-center gap-2.5 text-[12px] text-muted-foreground">
                    <span className="font-mono">{p.id}</span>
                    <span>{p.stateLabel || (p.active ? '运行中' : '已停用')}</span>
                  </div>
                </div>
              </div>
              <div className="flex shrink-0 items-center gap-2">
                {confirmRemove === `${p.host}:${p.id}` ? (
                  <>
                    <Button size="sm" variant="ghost" onClick={() => setConfirmRemove(null)}>
                      取消
                    </Button>
                    <Button
                      size="sm"
                      variant="destructive"
                      onClick={() => {
                        onRemovePlugin(p.id, p.host);
                        setConfirmRemove(null);
                      }}
                    >
                      确认移除
                    </Button>
                  </>
                ) : (
                  <>
                    <Switch
                      checked={p.enabled}
                      aria-label={p.name}
                      onCheckedChange={(on) => onTogglePlugin(p.id, p.host, on)}
                    />
                    <Button
                      size="icon-sm"
                      variant="ghost"
                      aria-label={`移除 ${p.name}`}
                      className="text-muted-foreground hover:text-destructive"
                      onClick={() => setConfirmRemove(`${p.host}:${p.id}`)}
                    >
                      <Trash2Icon className="size-3.5" />
                    </Button>
                  </>
                )}
              </div>
            </div>
          ))}
        </div>
      ) : (
        <p className="rounded-xl border border-dashed px-4 py-6 text-center text-[13px] text-muted-foreground">
          暂无已安装插件
        </p>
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

  const handleSave = () => {
    setDirty(false);
    setSyncedSig(netSig);
    onSave(resolvedTarget, noProxy, isCustomMode ? proxyUrl : null);
    setSavedTip(true);
    if (savedTimerRef.current !== null) window.clearTimeout(savedTimerRef.current);
    savedTimerRef.current = window.setTimeout(() => {
      savedTimerRef.current = null;
      setSavedTip(false);
    }, 2200);
  };

  return (
    <div className="space-y-2">
      <Sub>网络与代理</Sub>
      <div>
        <Line n="代理模式">
          <Seg
            label="代理模式"
            t="net-mode"
            v={isCustomMode ? 'profile:custom' : mode}
            opts={[
              ['system', '跟随系统'],
              ['direct', '直连'],
              ['profile:custom', '自定义代理'],
            ]}
            on={(v) => {
              setMode(v === 'profile:custom' ? `profile:${activeProfileId}` : v);
              setDirty(true);
            }}
          />
        </Line>
        {isCustomMode ? (
          <Line n="代理地址">
            <Input
              data-t="net-proxy-url"
              aria-label="代理地址"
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
        <Line n="直连名单">
          <Input
            data-t="net-no-proxy"
            aria-label="直连名单"
            placeholder="127.0.0.1,localhost"
            value={noProxy}
            onChange={(e) => {
              setNoProxy(e.target.value);
              setDirty(true);
            }}
            className="max-w-md font-mono text-[13px]"
          />
        </Line>
        {net?.effectiveSource ? (
          <Line n="当前生效">
            <span className="text-[13px] text-muted-foreground">
              {net.effectiveSource === 'direct'
                ? '直连'
                : net.effectiveSource === 'system'
                  ? '跟随系统'
                  : net.effectiveSource === 'env'
                    ? '环境变量'
                    : net.effectiveSource.startsWith('profile') || net.effectiveSource === 'custom'
                      ? '自定义代理'
                      : net.effectiveSource}
              {net.effectiveProxy ? ` · ${net.effectiveProxy}` : ''}
            </span>
          </Line>
        ) : null}
      </div>

      <div className="flex flex-wrap items-center gap-2.5 pt-2">
        <Button size="sm" data-t="net-save" onClick={handleSave}>
          保存网络设置
        </Button>
        <Button
          size="sm"
          variant="secondary"
          data-t="net-test"
          loading={Boolean(net?.testing)}
          onClick={() => onTest(resolvedTarget, noProxy, isCustomMode ? proxyUrl : null)}
        >
          测试连接
        </Button>
        {savedTip ? <span className="text-[12.5px] text-success">已保存</span> : null}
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

  return (
    <div className="space-y-4">
      <section>
        <div className="flex flex-wrap items-center justify-between gap-2">
          <Sub>工作区与远程节点</Sub>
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
            {addingRemote ? '收起表单' : '连接远程节点'}
          </Button>
        </div>

        {addingRemote ? (
          <div className="mb-3 space-y-3 rounded-xl border bg-muted/20 p-4">
            <div className="space-y-1.5">
              <label htmlFor="ws-connect-input" className="block text-[13px] font-medium">
                配对链接或节点地址
              </label>
              <Input
                id="ws-connect-input"
                data-t="ws-connect-input"
                placeholder="粘贴 zenpie://connect?... 或节点地址（如 http://192.168.1.10:3626）"
                value={connectInput}
                onChange={(e) => {
                  setFormError(null);
                  setConnectInput(e.target.value);
                }}
              />
              <p className="text-[12px] text-muted-foreground">
                在目标机器运行 zenpie pair 可生成配对链接，粘贴后自动识别地址与密钥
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
                手动填写详细参数
              </Button>
              {showManual ? (
                <div className="mt-2 grid gap-2.5 sm:grid-cols-2">
                  <Input
                    data-t="ws-manual-name"
                    aria-label="节点名称"
                    placeholder="节点名称（可选）"
                    value={remoteName}
                    onChange={(e) => setRemoteName(e.target.value)}
                  />
                  <Input
                    data-t="ws-manual-admin-key"
                    type="password"
                    aria-label="管理密钥"
                    placeholder="管理密钥（zpa_...）"
                    value={adminKey}
                    onChange={(e) => setAdminKey(e.target.value)}
                  />
                  <Input
                    data-t="ws-manual-admin-url"
                    aria-label="管理地址"
                    placeholder="管理地址（如 http://host:3626）"
                    value={adminUrl}
                    onChange={(e) => setAdminUrl(e.target.value)}
                  />
                  <Input
                    data-t="ws-manual-inference-url"
                    aria-label="推理地址"
                    placeholder="推理地址（可选，如 http://host:3625）"
                    value={inferenceUrl}
                    onChange={(e) => setInferenceUrl(e.target.value)}
                  />
                  <Input
                    data-t="ws-manual-api-key"
                    type="password"
                    aria-label="推理密钥"
                    placeholder="推理密钥（可选，zpk_...）"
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
                  aria-label="连接后立即切换到该节点"
                  onCheckedChange={setSwitchImmediately}
                />
                <span>连接后立即切换</span>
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
                  测试连接
                </Button>
                <Button
                  size="sm"
                  data-t="ws-connect-btn"
                  loading={pairing.connecting}
                  disabled={pairing.probing || (!connectInput.trim() && !adminUrl.trim() && !inferenceUrl.trim())}
                  onClick={() => void handleConnect()}
                >
                  连接并保存
                </Button>
              </div>
            </div>

            {bannerError ? (
              <Notice tone="danger">{bannerError}</Notice>
            ) : pairing.probeOk ? (
              <Notice tone="ok">
                已连通远程节点 · v{pairing.probeOk.version} · {pairing.probeOk.modelCount} 个模型 ·{' '}
                {pairing.probeOk.latencyMs} ms
              </Notice>
            ) : null}
          </div>
        ) : null}

        <div className="divide-y border-y">
          <div className="flex min-h-14 items-center justify-between gap-3 py-2">
            <div className="min-w-0">
              <div className="flex items-center gap-2">
                <span className="font-medium">本机服务</span>
                {ws.active === 'local' ? (
                  <span className="rounded bg-success-soft px-1.5 py-0.5 text-[12px] text-success">当前</span>
                ) : null}
              </div>
              <span className="block truncate font-mono text-[12px] text-muted-foreground" title={ws.localUrl || 'http://127.0.0.1:3625'}>
                {ws.localUrl || 'http://127.0.0.1:3625'}
              </span>
            </div>
            {ws.active !== 'local' ? (
              <Button size="sm" variant="secondary" onClick={() => onSelectWorkspace('local')}>
                切换
              </Button>
            ) : null}
          </div>
          {ws.servers.map((srv) => {
            const isActiveSrv = ws.active === srv.id;
            const confirming = confirmRemoveWsId === srv.id;
            return (
              <div key={srv.id} className="flex min-h-14 items-center justify-between gap-3 py-2">
                <div className="min-w-0">
                  <div className="flex items-center gap-2">
                    <span className="truncate font-medium" title={srv.name}>
                      {srv.name}
                    </span>
                    {isActiveSrv ? (
                      <span className="rounded bg-success-soft px-1.5 py-0.5 text-[12px] text-success">当前</span>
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
                      切换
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
                        确认移除
                      </Button>
                      <Button size="sm" variant="ghost" onClick={() => setConfirmRemoveWsId(null)}>
                        取消
                      </Button>
                    </>
                  ) : (
                    <Button
                      size="icon-sm"
                      variant="ghost"
                      disabled={isActiveSrv}
                      title={isActiveSrv ? '请先切回本机再移除当前节点' : `移除远程节点 ${srv.name}`}
                      aria-label={`移除远程节点 ${srv.name}`}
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
        <Sub>多机加密同步（私有 GitHub 仓库）</Sub>
        {sync ? (
          <div className="space-y-2.5">
            <Line n="同步状态">
              <span className="text-[13px] text-muted-foreground">
                {sync.enabled
                  ? `已启用 · ${hideAccounts ? '••••' : sync.remoteUrl || '已配置仓库'}（${sync.branch}）`
                  : '未启用'}
              </span>
            </Line>
            {sync.enabled ? (
              <>
                <Line n="变更对比">
                  <span className="flex flex-wrap gap-x-3 text-[13px] text-muted-foreground tabular-nums">
                    <span>本地待推送 {sync.localAhead} 项</span>
                    <span>远端待拉取 {sync.remoteAhead} 项</span>
                    {sync.conflicts > 0 ? <span className="text-destructive">冲突 {sync.conflicts} 项</span> : null}
                  </span>
                </Line>
                <div className="flex flex-wrap gap-2 pt-1">
                  <Button size="sm" variant="secondary" onClick={() => onSyncAction('fetch')}>
                    检查远端
                  </Button>
                  <Button size="sm" variant="secondary" onClick={() => onSyncAction('pull')}>
                    拉取并应用
                  </Button>
                  <Button size="sm" onClick={() => onSyncAction('push')}>
                    推送配置
                  </Button>
                </div>
              </>
            ) : null}
            {!sync.gitAvailable ? (
              <Notice tone="warn">本机未检测到 git，安装 git 后才能启用多机同步</Notice>
            ) : null}
          </div>
        ) : (
          <p className="rounded-xl border border-dashed px-4 py-6 text-center text-[13px] text-muted-foreground">
            尚未安装同步插件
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
  actionTestId?: string;
  onDownload: () => void;
  onApply: () => void;
  onRetry: () => void;
}) {
  const state = comp?.state ?? 'idle';
  const pct =
    comp && comp.totalBytes && comp.totalBytes > 0
      ? Math.min(100, Math.round((comp.downloadedBytes / comp.totalBytes) * 100))
      : null;
  const targetVer = comp?.readyVersion ?? comp?.availableVersion ?? '';

  return (
    <div className="flex min-h-14 items-center justify-between gap-3 py-2.5">
      <div className="min-w-0 flex-1">
        <div className="flex flex-wrap items-center gap-2">
          <span className="font-medium">{title}</span>
          <span className="font-mono text-[12px] text-muted-foreground">
            {version ? `v${version}` : (emptyVersionLabel ?? '—')}
          </span>
          {state === 'available' && comp?.availableVersion ? (
            <span className="rounded-sm bg-accent px-1.5 py-0.5 text-[12px] font-medium text-foreground">
              新版本 v{comp.availableVersion}
            </span>
          ) : state === 'ready' ? (
            <span className="rounded-sm bg-success-soft px-1.5 py-0.5 text-[12px] text-success">
              {targetVer ? `v${targetVer} 已就绪` : '更新已就绪'}
            </span>
          ) : state === 'downloading' ? (
            <span className="rounded-sm bg-secondary px-1.5 py-0.5 text-[12px] text-muted-foreground tabular-nums">
              {pct !== null ? `下载中 ${pct}%` : targetVer ? `正在下载 v${targetVer}…` : '正在下载…'}
            </span>
          ) : state === 'applying' ? (
            <span className="rounded-sm bg-secondary px-1.5 py-0.5 text-[12px] text-muted-foreground">
              正在重启更新
            </span>
          ) : state === 'failed' ? (
            <span className="rounded-sm bg-destructive-soft px-1.5 py-0.5 text-[12px] text-destructive">
              更新失败
            </span>
          ) : null}
        </div>
        {state === 'downloading' && pct !== null ? (
          <div
            role="progressbar"
            aria-valuenow={pct}
            aria-valuemin={0}
            aria-valuemax={100}
            aria-label={`${title}下载进度`}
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
          <Button size="sm" loading disabled data-t={actionTestId}>
            更新中
          </Button>
        ) : state === 'ready' ? (
          <Button
            size="sm"
            variant={primaryAction ? 'default' : 'secondary'}
            data-t={actionTestId}
            onClick={onApply}
          >
            重启更新
          </Button>
        ) : state === 'downloading' ? (
          <Button size="sm" variant="secondary" loading disabled data-t={actionTestId}>
            下载中
          </Button>
        ) : state === 'available' ? (
          <Button
            size="sm"
            variant={primaryAction ? 'default' : 'secondary'}
            data-t={actionTestId}
            onClick={onDownload}
          >
            下载
          </Button>
        ) : state === 'failed' ? (
          <Button size="sm" variant="secondary" onClick={onRetry}>
            重试
          </Button>
        ) : state === 'checking' ? (
          <span className="text-[12px] text-muted-foreground">检查中…</span>
        ) : state === 'up_to_date' ? (
          <span className="text-[12px] text-muted-foreground">已是最新</span>
        ) : (
          <span className="text-[12px] text-muted-foreground">
            {version ? '待检查' : (emptyVersionLabel ?? '未就绪')}
          </span>
        )}
      </div>
    </div>
  );
}

function GeneralSection({
  snapshot,
  themeMode,
  onThemeMode,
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
  const prefs = snapshot.prefs;
  const ota = snapshot.ota;
  const otaPrefs = ota.prefs;
  const localGw = snapshot.workspace.localGateway;
  const isRemote = snapshot.workspace.active !== 'local';
  const activeRemoteName =
    snapshot.workspace.servers.find((s) => s.id === snapshot.workspace.active)?.name ??
    snapshot.workspace.active;

  const guiOta = ota.gui;
  const gwOta = ota.gateway;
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
          当前正在管理远程节点「{activeRemoteName}」，外观、托盘与命令行仅作用于本机应用
        </Notice>
      ) : null}
      <Sub>{isRemote ? '本机应用 · 外观与交互' : '外观与交互'}</Sub>
      <div>
        <Line n="外观主题">
          <Seg
            label="外观主题"
            t="set-theme"
            v={themeMode}
            opts={[
              ['system', '跟随系统'],
              ['light', '浅色'],
              ['dark', '深色'],
            ]}
            on={(v) => onThemeMode(v === 'light' || v === 'dark' ? v : 'system')}
          />
        </Line>
        <Line n="减弱动态">
          <Switch
            data-t="set-reduce-motion"
            checked={prefs.reduceMotion}
            aria-label="减弱动态"
            onCheckedChange={(on) => onSavePrefs({ reduceMotion: on })}
          />
          <span className="text-[13px] text-muted-foreground">关闭界面动态与过渡效果</span>
        </Line>
        <Line n="隐私保护">
          <Switch
            data-t="set-hide-accounts"
            checked={prefs.hideAccounts}
            aria-label="隐藏账号信息"
            onCheckedChange={(on) => onSavePrefs({ hideAccounts: on })}
          />
          <span className="text-[13px] text-muted-foreground">隐藏敏感渠道账号标识</span>
        </Line>
      </div>

      <Sub>{isRemote ? '本机应用 · 后台与系统' : '后台与系统'}</Sub>
      <div>
        <Line n="开机启动">
          <Switch
            data-t="set-autostart"
            checked={prefs.autostart}
            aria-label="开机启动"
            onCheckedChange={onSetAutostart}
          />
          <span className="text-[13px] text-muted-foreground">登录系统后自动启动后台服务与菜单栏</span>
        </Line>
        <Line n="关闭窗口">
          <Switch
            data-t="set-close-tray"
            checked={prefs.closeToTray}
            aria-label="关闭窗口后保持后台运行"
            onCheckedChange={(on) => onSavePrefs({ closeToTray: on })}
          />
          <span className="text-[13px] text-muted-foreground">关窗退出界面释放内存，后台网关与菜单栏继续运行</span>
        </Line>
        <Line n="命令行">
          <Button
            size="sm"
            variant="secondary"
            data-t="set-cli"
            loading={prefs.cliBusy}
            onClick={() => onCliInstall(!prefs.cliInstalled)}
          >
            {prefs.cliInstalled ? '卸载 zenpie 命令' : '安装 zenpie 命令'}
          </Button>
          {prefs.cliPath ? <span className="font-mono text-[12px] text-muted-foreground">{prefs.cliPath}</span> : null}
        </Line>
        {localGw && localGw.status !== 'available' ? (
          <Line n="本地网关">
            <Button
              size="sm"
              variant="secondary"
              data-t="set-install-gateway"
              loading={localGw.status === 'installing'}
              onClick={onInstallLocalGateway}
            >
              {localGw.status === 'installing' ? '正在安装…' : '安装本地网关'}
            </Button>
            {localGw.error ? (
              <span className="text-[12px] text-destructive">{localGw.error}</span>
            ) : (
              <span className="text-[12px] text-muted-foreground">未检测到本机 zenpie 网关二进制</span>
            )}
          </Line>
        ) : null}
      </div>

      <div className="flex flex-wrap items-center justify-between gap-2 pt-5 pb-1">
        <Sub flush>{isRemote ? '本机应用 · 软件更新' : '软件更新'}</Sub>
        <div className="flex items-center gap-2">
          {canUpdateBoth ? (
            <Button size="sm" data-t="ota-action" onClick={() => onOtaApply(null)}>
              {bothReady ? '重启更新全部' : '一键更新全部'}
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
              更新说明
            </Button>
          ) : null}
          <Button
            size="sm"
            variant="ghost"
            data-t="ota-check"
            loading={ota.state === 'checking'}
            disabled={ota.state === 'applying'}
            className="-mr-2.5 text-muted-foreground"
            onClick={onOtaCheck}
          >
            <RefreshCwIcon className="size-3.5" />
            检查更新
          </Button>
        </div>
      </div>

      <div className="divide-y border-y">
        <UpdateComponentRow
          title="桌面端"
          version={guiVer || null}
          comp={guiOta}
          primaryAction={!canUpdateBoth && guiActionable}
          actionTestId={!canUpdateBoth && guiActionable ? 'ota-action' : 'ota-action-gui'}
          onDownload={() => onOtaDownload('gui')}
          onApply={() => onOtaApply('gui')}
          onRetry={onOtaCheck}
        />
        <UpdateComponentRow
          title={isRemote ? '远程网关' : '本地网关'}
          version={gwVer || null}
          emptyVersionLabel={isRemote ? '未连接' : '未运行'}
          comp={gwOta}
          primaryAction={!canUpdateBoth && !guiActionable && gwActionable}
          actionTestId={
            !canUpdateBoth && !guiActionable && gwActionable ? 'ota-action' : 'ota-action-gateway'
          }
          onDownload={() => onOtaDownload('gateway')}
          onApply={() => onOtaApply('gateway')}
          onRetry={onOtaCheck}
        />
      </div>

      <div>
        <Line n="更新通道">
          <Seg
            label="更新通道"
            t="ota-channel"
            v={otaPrefs.channel}
            opts={[
              ['stable', '正式版'],
              ['prerelease', '测试版'],
            ]}
            on={(v) => onOtaSetPrefs({ channel: v === 'prerelease' ? 'prerelease' : 'stable' })}
          />
          <span className="text-[13px] text-muted-foreground">
            {otaPrefs.channel === 'prerelease' ? '接收预发布测试版本（RC）' : '仅接收稳定正式版本'}
          </span>
        </Line>
        <Line n="自动更新">
          <Switch
            data-t="ota-auto-update"
            checked={autoCheckAndDownload}
            disabled={ota.autoDisabled}
            aria-label="自动检查并下载更新"
            onCheckedChange={(on) =>
              onOtaSetPrefs(
                on
                  ? { autoCheck: true, autoDownload: true }
                  : { autoCheck: false, autoDownload: false, autoApply: false },
              )
            }
          />
          <span className="text-[13px] text-muted-foreground">
            {ota.autoDisabled ? '当前构建环境已禁用自动更新' : '后台自动检查并下载新版本'}
          </span>
        </Line>
        <Line n="空闲安装">
          <Switch
            data-t="ota-auto-apply"
            checked={otaPrefs.autoApply}
            disabled={ota.autoDisabled || !autoCheckAndDownload}
            aria-label="空闲时自动安装更新"
            onCheckedChange={(on) => onOtaSetPrefs({ autoApply: on })}
          />
          <span className="text-[13px] text-muted-foreground">无活跃请求时自动重启完成网关更新</span>
        </Line>
        <Line n="插件与技能">
          <Switch
            data-t="ota-auto-ext"
            checked={autoExt}
            aria-label="自动更新插件与技能"
            onCheckedChange={(on) =>
              onOtaSetPrefs({ autoUpdatePlugins: on, autoUpdateSkills: on })
            }
          />
          <span className="text-[13px] text-muted-foreground">后台自动升级已安装的官方插件与技能</span>
        </Line>
      </div>

      <Sub>{isRemote ? '当前节点与本机维护' : '维护与诊断'}</Sub>
      <div className="flex flex-wrap items-center gap-2 pt-1">
        <Button size="sm" variant="secondary" data-t="set-logs" onClick={onOpenLogsDir}>
          <FolderOpenIcon className="size-3.5" />
          打开本机日志
        </Button>
        <Button size="sm" variant="secondary" data-t="set-cache" onClick={onClearCache}>
          {isRemote ? '清理节点缓存' : '清理缓存'}
        </Button>
        {!isRemote ? (
          <Button size="sm" variant="secondary" data-t="set-restart" onClick={onRestartDaemon}>
            <RotateCwIcon className="size-3.5" />
            重启后台服务
          </Button>
        ) : null}
      </div>
    </div>
  );
}

export function SettingsPage({
  snapshot,
  section,
  onSection,
  themeMode,
  onThemeMode,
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
  section: SettingsSection;
  onSection: (next: SettingsSection) => void;
  themeMode: 'system' | 'light' | 'dark';
  onThemeMode: (mode: 'system' | 'light' | 'dark') => void;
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
  const isRemote = snapshot.workspace.active !== 'local';
  const activeRemoteName =
    snapshot.workspace.servers.find((s) => s.id === snapshot.workspace.active)?.name ??
    snapshot.workspace.active;

  return (
    <div className="space-y-3">
      <div className="flex flex-wrap items-center justify-between gap-2 pt-3 pb-1">
        <Seg
          label="设置分类"
          t="set-sec"
          v={section}
          opts={[
            ['plugins', '插件'],
            ['network', '网络'],
            ['sync', '节点与同步'],
            ['general', '本机应用'],
          ]}
          on={(v) => onSection(v as SettingsSection)}
        />
        {isRemote ? (
          <span className="text-[12px] text-muted-foreground">
            {section === 'general' || section === 'sync'
              ? '作用于：本机应用'
              : `作用于：远程节点「${activeRemoteName}」`}
          </span>
        ) : null}
      </div>

      {section === 'plugins' ? (
        <PluginsSection
          snapshot={snapshot}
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
