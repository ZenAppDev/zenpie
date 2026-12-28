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
import type { UiAgent, UiExtension, UiSnapshot, UiTool } from '../types';
import { Cells, Waiting } from './Dither';
import { Frame } from './PluginGate';
import { Notice, Seg, Sub } from './shared';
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

function rulesHintFor(agent: UiAgent, enabled: boolean, rulesEmpty: boolean): string | null {
  if (agent.hasPrivateRules) {
    if (!enabled) return '本机已有独立规则，保留原内容';
    return rulesEmpty
      ? '本机已有独立规则，当前内容为空暂不写入'
      : '本机已有独立规则，保留原内容并在末尾追加';
  }
  if (enabled && rulesEmpty) return '当前内容为空，暂不写入';
  return null;
}

function Users({
  ext,
  snapshot,
  apply,
  title = '启用范围',
}: {
  ext: UiExtension;
  snapshot: UiSnapshot;
  apply: Apply;
  title?: string;
}) {
  const agents = snapshot.agents.filter((a) => a.on && a.takes.includes(ext.kind));
  const using = agents.filter((a) => ext.usedBy.includes(a.id));
  const all = agents.length > 0 && using.length === agents.length;
  const give = (a: UiAgent, on: boolean) => apply(bridge.extGive([ext.key], a.id, on));
  const grid = agents.length > LISTED && ext.kind === 'mcp';
  const rulesEmpty = snapshot.rulesText.trim().length === 0;
  return (
    <section>
      <div className="flex items-end justify-between">
        <Sub>{title}</Sub>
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
            {all ? '全部停用' : '全部启用'}
          </Button>
        ) : null}
      </div>
      {agents.length === 0 ? (
        <p className="py-3 text-[13px] text-muted-foreground">
          {snapshot.workspace.active !== 'local'
            ? '远程网关模式不管理本机 Agent，切回本机后可分配'
            : '没有可用的 Agent，请先启用'}
        </p>
      ) : null}
      {grid ? (
        <AgentGrid agents={agents} isOn={(a) => ext.usedBy.includes(a.id)} t="u" onToggle={(a) => give(a, !ext.usedBy.includes(a.id))} />
      ) : null}
      {(grid ? [] : agents).map((a) => {
        const on = ext.usedBy.includes(a.id);
        const place = placeFor(ext, a);
        const rulesHint = ext.kind === 'rules' ? rulesHintFor(a, on, rulesEmpty) : null;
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
  const [all, setAll] = useState(false);
  const [query, setQuery] = useState('');
  const [testedCount, setTestedCount] = useState<number | null>(null);
  const wasTryingRef = useRef(false);

  useEffect(() => {
    const prev = wasTryingRef.current;
    wasTryingRef.current = ext.trying;
    if (prev && !ext.trying && ext.tools && !ext.problem) {
      const count = ext.tools.length;
      const raf = requestAnimationFrame(() => setTestedCount(count));
      const timer = window.setTimeout(() => setTestedCount(null), 4000);
      return () => {
        cancelAnimationFrame(raf);
        window.clearTimeout(timer);
      };
    }
  }, [ext.trying, ext.tools, ext.problem]);

  const q = query.trim().toLowerCase();
  const found = (ext.tools ?? []).filter((t) => `${t.name} ${t.note}`.toLowerCase().includes(q));
  const shown = all || q ? found : found.slice(0, FIRST);
  return (
    <section>
      <div className="flex items-center justify-between pt-5 pb-1.5">
        <Sub flush>
          可用工具
          {ext.tools ? (
            <span className="ml-1.5 font-normal text-muted-foreground tabular-nums">{ext.tools.length}</span>
          ) : null}
        </Sub>
        {ext.tools ? (
          ext.trying ? (
            <span role="status" className="inline-flex items-center gap-1.5 text-[12px] text-muted-foreground">
              <Cells size={13} />
              正在测试…
            </span>
          ) : (
            <Button
              variant="ghost"
              size="sm"
              data-t="mcp-try"
              className="-mr-2.5 text-muted-foreground"
              onClick={() => apply(bridge.mcpTry(ext.id))}
            >
              重新测试
            </Button>
          )
        ) : null}
      </div>
      {testedCount !== null && !ext.trying ? (
        <p role="status" className="async-reveal flex items-center gap-1.5 pb-1.5 text-[12.5px] text-success tabular-nums">
          <CheckIcon className="size-3.5" />
          已连接，发现 {testedCount} 个工具
        </p>
      ) : null}
      {!ext.tools && ext.trying ? (
        <Waiting label="正在测试连接并获取工具" />
      ) : !ext.tools ? (
        <div className="flex items-center justify-between gap-3 py-2.5">
          <span className="text-[13px] text-muted-foreground">
            {ext.local ? '尚未测试连接，确认启动命令可信后再测试' : '尚未测试连接并获取工具'}
          </span>
          <Button
            size="sm"
            variant="secondary"
            data-t="mcp-try"
            className="shrink-0"
            onClick={() => apply(bridge.mcpTry(ext.id))}
          >
            测试连接
          </Button>
        </div>
      ) : (
        <div className={`async-reveal transition-opacity duration-150 ${ext.trying ? 'pointer-events-none opacity-55' : ''}`}>
          {ext.tools.length > FIRST * 2 ? (
            <div className="pb-1.5">
              <Input.Group size="sm">
                <Input.Addon>
                  <SearchIcon className="size-4" />
                </Input.Addon>
                <Input
                  data-t="tool-search"
                  placeholder="搜索"
                  aria-label="搜索工具"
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
              显示其余 {found.length - shown.length} 项
            </Button>
          ) : null}
          {found.length === 0 ? (
            <p className="py-3 text-[13px] text-muted-foreground">{q ? '无匹配结果' : '暂无可用工具'}</p>
          ) : null}
        </div>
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
  const oauth = ext.oauth;
  const [busy, setBusy] = useState(false);
  const [authId, setAuthId] = useState<string | null>(null);
  const [verificationUri, setVerificationUri] = useState<string | null>(null);
  const [loopbackHandleId, setLoopbackHandleId] = useState<string | null>(null);
  const [callbackInput, setCallbackInput] = useState('');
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
                ? `已在本机端口 ${res.loopbackPort} 等待回调，请在浏览器完成授权`
                : '请在浏览器完成授权'),
          );
          onOpenExternalUrl(res.verificationUri);
        }
      } catch (err) {
        if (mountedRef.current) setProblem(String(err));
      } finally {
        if (mountedRef.current) setBusy(false);
      }
    },
    [ext.id, onOpenExternalUrl],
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
          setStatusText('已收到浏览器回调，正在完成登录');
          void finishOAuth(ev.target);
        } else if (ev.status === 'timeout') {
          activeHandleRef.current = null;
          setLoopbackHandleId(null);
          setStatusText('本机回调等待已超时，请粘贴回调链接或重新发起登录');
        } else if (ev.status === 'error') {
          activeHandleRef.current = null;
          setLoopbackHandleId(null);
          setStatusText(`自动回调监听中断（${ev.error}），请粘贴回调链接完成登录`);
        }
      });
    }, 600);
    return () => window.clearInterval(timer);
  }, [loopbackHandleId, finishOAuth]);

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
      <Sub>账号授权</Sub>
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
            {oauth.dead ? '登录已失效，需重新授权' : oauth.signedIn ? '已登录' : '未登录'}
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
            {oauth.signedIn ? '重新登录' : '登录账号'}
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
              退出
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
              放行并继续
            </Button>
          }
        >
          允许访问 {pendingGrant.hosts.join('、')} 以完成 OAuth 授权
        </Notice>
      ) : null}

      {verificationUri ? (
        <div className="space-y-2 rounded-lg border bg-muted/25 p-3">
          <div className="flex flex-wrap items-center gap-2">
            <Button size="sm" onClick={() => onOpenExternalUrl(verificationUri)}>
              打开浏览器授权
              <ExternalLinkIcon className="size-3.5" />
            </Button>
          </div>
          <div className="flex items-center gap-2">
            <Input
              data-t="mcp-oauth-callback"
              placeholder="若未自动跳回，粘贴地址栏回调链接"
              value={callbackInput}
              onChange={(e) => setCallbackInput(e.target.value)}
            />
            <Button
              size="sm"
              variant="secondary"
              disabled={!callbackInput.trim()}
              loading={busy}
              onClick={() => void finishOAuth(callbackInput)}
            >
              完成
            </Button>
          </div>
        </div>
      ) : null}

      {problem ? (
        <Notice tone="danger">{problem}</Notice>
      ) : loopbackHandleId ? (
        <Waiting label={statusText ?? '等待浏览器完成授权'} />
      ) : statusText && !pendingGrant ? (
        <Notice tone="muted">{statusText}</Notice>
      ) : null}
    </section>
  );
}

function Connection({ ext }: { ext: UiExtension }) {
  if (!ext.note) return null;
  return (
    <section>
      <Sub>{ext.local ? '启动命令' : '服务地址'}</Sub>
      <p className="selectable rounded-lg bg-muted/70 px-3 py-2.5 font-mono text-[12.5px] leading-5 break-all">{ext.note}</p>
      {ext.keys.length > 0 ? (
        <ul className="pt-1.5">
          {ext.keys.map((key) => (
            <li key={key.name} className="flex min-h-9 items-center gap-2.5">
              <KeyRoundIcon className="size-3.5 shrink-0 text-muted-foreground" />
              <span className="min-w-0 truncate font-mono text-[12.5px]">{key.name}</span>
              <span className={`ml-auto flex shrink-0 items-center gap-1 text-[13px] ${key.given ? 'text-success' : 'text-warning'}`}>
                {key.given ? <CheckIcon className="size-3.5" /> : null}
                {key.given ? '已配置' : '未配置'}
              </span>
            </li>
          ))}
        </ul>
      ) : null}
      {ext.local ? (
        <Notice tone="warn">此服务器在本机运行，可以运行命令并访问文件，不受插件沙箱限制</Notice>
      ) : null}
    </section>
  );
}

function SkillText({ id }: { id: string }) {
  const [open, setOpen] = useState(false);
  return (
    <section>
      <div className="flex items-center justify-between pt-5 pb-1">
        <Sub flush>技能说明</Sub>
        <Button
          variant="ghost"
          size="sm"
          data-t="skill-text"
          aria-expanded={open}
          className="-mr-2.5 text-muted-foreground"
          onClick={() => setOpen(!open)}
        >
          {open ? '收起' : '查看原文'}
        </Button>
      </div>
      {open ? <SkillMarkdown id={id} /> : null}
    </section>
  );
}

function SkillMarkdown({ id }: { id: string }) {
  const { answer, problem } = useAsked(id, () => bridge.skillText(id));
  if (problem || answer === null) return <p className="py-2 text-[13px] text-muted-foreground">无法读取原文</p>;
  if (answer === undefined) return <Waiting label="正在读取原文" />;
  return (
    <pre className="selectable mt-1 rounded-lg border bg-muted/50 px-3 py-2.5 font-mono text-[12px] leading-5 break-words whitespace-pre-wrap">
      {answer}
    </pre>
  );
}

function Loading({ ext, apply }: { ext: UiExtension; apply: Apply }) {
  if (ext.lazy === null) return null;
  return (
    <section>
      <Sub>加载方式</Sub>
      <Seg
        label="加载方式"
        t="lazy"
        v={ext.lazy ? 'need' : 'all'}
        opts={[
          ['all', '始终加载'],
          ['need', '按需加载'],
        ]}
        on={(v) => apply(bridge.extSetLazy(ext.key, v === 'need'))}
      />
      <p className="pt-2 text-[13px] text-muted-foreground">
        {ext.lazy ? '仅在需要时加载，减少上下文占用' : '每次对话都会加载，占用部分上下文'}
      </p>
    </section>
  );
}

function InKits({ ext, snapshot, apply }: { ext: UiExtension; snapshot: UiSnapshot; apply: Apply }) {
  if (snapshot.kits.length === 0) return null;
  return (
    <section>
      <Sub>所属套件</Sub>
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
    </section>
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
  const { label, icon } = kindOf(ext.kind);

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
          `${label}${ext.kind === 'mcp' ? (ext.local ? ' · 本地' : ' · 远程') : ''}`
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
            删除
          </Button>
        ) : undefined
      }
    >
      {ext.kind === 'skill' && ext.note ? <p className="selectable line-clamp-5 pt-1 leading-6 break-words">{ext.note}</p> : null}
      {ext.kind === 'mcp' ? <Connection ext={ext} /> : null}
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
              重试
            </Button>
          }
        >
          连接失败：{ext.problem}
        </Notice>
      ) : null}
      {ext.kind === 'mcp' && !ext.problem ? <McpTools ext={ext} apply={apply} /> : null}
      <Users ext={ext} snapshot={snapshot} apply={apply} />
      {ext.kind === 'skill' ? <SkillText id={ext.id} /> : null}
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
  onDirtyChange,
  onLeave,
}: {
  ext: UiExtension;
  snapshot: UiSnapshot;
  apply: Apply;
  pendingLeave?: boolean;
  onDirtyChange?: (dirty: boolean) => void;
  onLeave?: () => void;
}) {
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
  useEffect(() => {
    onDirtyChange?.(dirty);
  }, [dirty, onDirtyChange]);
  useEffect(() => () => {
    onDirtyChange?.(false);
    if (savedTimerRef.current !== null) window.clearTimeout(savedTimerRef.current);
  }, [onDirtyChange]);

  const save = useCallback(() => {
    if (!dirty) return;
    onDirtyChange?.(false);
    apply(bridge.rulesSave(text));
    setSavedNotice(true);
    if (savedTimerRef.current !== null) window.clearTimeout(savedTimerRef.current);
    savedTimerRef.current = window.setTimeout(() => {
      savedTimerRef.current = null;
      setSavedNotice(false);
    }, 2000);
  }, [dirty, text, apply, onDirtyChange]);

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

  const { label, icon } = kindOf('rules');
  return (
    <Frame
      pic={<KindTile>{icon}</KindTile>}
      title="全局规则"
      sub={`${label} · ${ext.name}`}
      foot={
        <div className="min-w-0 flex-1">
          {pendingLeave && dirty ? (
            <Notice
              tone="warn"
              action={
                <div className="-my-1 flex shrink-0 gap-1.5">
                  <Button size="sm" variant="ghost" data-t="rules-discard" onClick={onLeave}>
                    放弃
                  </Button>
                  <Button
                    size="sm"
                    data-t="rules-save-leave"
                    onClick={() => {
                      apply(bridge.rulesSave(text));
                      onLeave?.();
                    }}
                  >
                    保存并离开
                  </Button>
                </div>
              }
            >
              规则尚未保存
            </Notice>
          ) : null}
          <div className="flex items-center justify-between gap-3">
            <span className="text-[13px] text-muted-foreground">
              {dirty ? '有未保存更改（⌘S 保存）' : savedNotice ? '已保存' : ''}
            </span>
            <Button className="ml-auto" data-t="rules-save" disabled={!dirty} onClick={save}>
              保存
            </Button>
          </div>
        </div>
      }
    >
      <Notice tone="muted">
        此处为 ZenPie 共享追加规则，以独立区块写入各 Agent 规则文件，不覆盖本机原有规则，留空时不写入
      </Notice>
      <textarea
        aria-label="规则内容"
        data-t="rules-text"
        value={text}
        placeholder="追加到已启用 Agent 规则文件末尾，例如：使用简体中文回答"
        spellCheck={false}
        className="mt-1 block h-60 w-full resize-y rounded-lg border border-input bg-background px-3 py-2.5 font-mono text-[13px] leading-relaxed shadow-xs outline-none focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/30 dark:bg-input/30"
        onChange={(e) => setText(e.target.value)}
      />
      <Users ext={ext} snapshot={snapshot} apply={apply} title="启用范围 · 开关立即生效" />
    </Frame>
  );
}
