/* Adding tools: one entry for links, commands, configurations, files and folders. */
import { useEffect, useRef, useState, type FormEvent } from 'react';
import {
  ChevronLeftIcon,
  ChevronRightIcon,
  FileIcon,
  FolderIcon,
  SearchIcon,
  ShieldAlertIcon,
  TriangleAlertIcon,
  XIcon,
} from 'lucide-react';
import { Button } from '@/components/panelui/button';
import { Checkbox } from '@/components/panelui/checkbox';
import { Input } from '@/components/panelui/input';
import { Switch } from '@/components/panelui/switch';
import { bridge } from '../bridge';
import { useIndexOnce } from '../hooks';
import type { DrawerState, ExtKind, UiField, UiFound, UiRisk, UiSnapshot } from '../types';
import { Waiting } from './Dither';
import { Frame, IndexState, PluginGate } from './PluginGate';
import { Notice, Sub } from './shared';
import { AgentGrid } from './tools';
import { kindOf, toggled } from './tools-meta';

type Value = string | boolean | string[];
type Values = Record<string, Value>;
interface Found {
  items: UiFound[];
  repository: string | null;
}

const MANY = 8;

function startOf(field: UiField): Value {
  if (field.kind === 'switch') return field.value === true;
  if (field.many) return Array.isArray(field.value) ? field.value.map(String) : [];
  return field.value === null || field.value === undefined ? '' : String(field.value);
}

function isEmpty(value: Value) {
  return Array.isArray(value) ? value.every((v) => !v.trim()) : typeof value === 'string' && !value.trim();
}

function PathInput({ label, folders, value, on }: { label: string; folders: boolean; value: string; on: (v: string) => void }) {
  return (
    <div className="flex gap-2">
      <Input aria-label={label} placeholder={folders ? '文件夹' : '文件'} value={value} onChange={(e) => on(e.target.value)} />
      <Button
        variant="secondary"
        onClick={() => void bridge.pick(folders).then((paths) => paths[0] && on(paths[0]))}
      >
        选择
      </Button>
    </div>
  );
}

function FieldRow({ field, value, on }: { field: UiField; value: Value; on: (v: Value) => void }) {
  const isPath = field.kind === 'folder' || field.kind === 'file';
  const list = Array.isArray(value) ? value : [];
  return (
    <div data-t={`field:${field.name}`} className="py-2">
      <div className="mb-1.5 flex items-center justify-between gap-3 text-[13px]">
        <span className="min-w-0 truncate font-medium">{field.label}</span>
        {field.kind === 'switch' ? (
          <Switch checked={value === true} aria-label={field.label} onCheckedChange={on} />
        ) : (
          <span className="shrink-0 text-muted-foreground">
            {field.filled ? '已预填' : field.required ? '必填' : '选填'}
          </span>
        )}
      </div>
      {field.many ? (
        <div className="grid gap-2">
          {[...list, ''].map((one, i) => {
            const put = (next: string) => {
              const all = [...list];
              all[i] = next;
              on(all.filter((v, at) => v || at < i));
            };
            return isPath ? (
              <PathInput key={i} label={field.label} folders={field.kind === 'folder'} value={one} on={put} />
            ) : (
              <Input key={i} aria-label={field.label} value={one} onChange={(e) => put(e.target.value)} />
            );
          })}
        </div>
      ) : isPath ? (
        <PathInput label={field.label} folders={field.kind === 'folder'} value={String(value)} on={on} />
      ) : field.kind === 'switch' ? null : (
        <Input
          aria-label={field.label}
          type={field.secret ? 'password' : 'text'}
          inputMode={field.kind === 'number' ? 'decimal' : undefined}
          autoComplete="off"
          placeholder={field.filled ? '留空则使用预填值' : undefined}
          value={String(value)}
          onChange={(e) => on(e.target.value)}
        />
      )}
      {field.note ? <p className="mt-1.5 text-[12.5px] leading-[1.45] text-muted-foreground">{field.note}</p> : null}
    </div>
  );
}

function FoundRow({
  item,
  on,
  values,
  warned,
  note,
  onToggle,
  many,
  onValue,
}: {
  item: UiFound;
  /** One line each, so the list keeps its height when the notes arrive. */
  many: boolean;
  on: boolean;
  values: Values;
  warned?: string[];
  /** `null` while it is on its way. */
  note: string | null;
  onToggle: () => void;
  onValue: (name: string, value: Value) => void;
}) {
  const { label } = kindOf(item.kind);
  const where = item.runs ?? item.connects;
  const off = item.there || item.blocked !== null;
  return (
    <div data-found={item.name} className="border-b py-1 last:border-b-0">
      <label className={`flex min-h-12 items-start gap-3 ${off ? '' : 'cursor-pointer'}`}>
        <Checkbox className="mt-2" data-t={`f:${item.name}`} label={item.name} checked={on} disabled={off} onCheckedChange={onToggle} />
        <span className="min-w-0 flex-1 py-1.5">
          <span className="flex items-baseline gap-2">
            <span className="truncate font-medium">{item.name}</span>
            <span className="shrink-0 text-[12px] text-muted-foreground">{label}</span>
            {warned ? (
              <span className="ml-auto flex shrink-0 items-center gap-1 self-center text-[12px] text-warning">
                <ShieldAlertIcon className="size-3.5 shrink-0" />
                {warned.join('、')} 提示高风险
              </span>
            ) : null}
          </span>
          {note === null ? (
            <span className="mt-0.5 block h-5" />
          ) : note ? (
            <span
              className={`mt-0.5 text-[13px] leading-5 text-muted-foreground ${many ? 'line-clamp-1' : 'line-clamp-2'}`}
              title={note}
            >
              {note}
            </span>
          ) : null}
          {where ? (
            <span className="mt-0.5 line-clamp-2 font-mono text-[12px] leading-[1.5] break-all text-muted-foreground">{where}</span>
          ) : null}
        </span>
        {item.there ? <span className="shrink-0 pt-1.5 text-[13px] text-muted-foreground">已添加</span> : null}
      </label>
      {item.blocked ? <Notice tone="danger">{item.blocked}</Notice> : null}
      {on && item.warning ? <Notice tone="warn">{item.warning}</Notice> : null}
      {on && item.fields.length > 0 ? (
        <div className="mb-2 rounded-lg bg-muted/60 px-3 py-1.5">
          {item.fields.map((f) => (
            <FieldRow key={f.name} field={f} value={values[f.name] ?? startOf(f)} on={(v) => onValue(f.name, v)} />
          ))}
        </div>
      ) : null}
    </div>
  );
}

function addButtonText(hasRisks: boolean, chosenCount: number, agentCount: number): string {
  if (hasRisks) return '仍要添加';
  if (chosenCount > 1) {
    return agentCount > 0 ? `添加 ${chosenCount} 项（${agentCount} 个 Agent）` : `添加 ${chosenCount} 项到工具库`;
  }
  return agentCount > 0 ? `添加并为 ${agentCount} 个 Agent 启用` : '添加到工具库';
}

function RiskNotice({ risk }: { risk: UiRisk }) {
  const [open, setOpen] = useState(false);
  const [showAll, setShowAll] = useState(false);
  const shown = showAll ? risk.files : risk.files.slice(0, 4);
  return (
    <Notice tone="warn">
      <div className="flex items-start justify-between gap-2">
        <span>
          {risk.name}：{risk.text}
        </span>
        {risk.files.length > 0 ? (
          <button
            type="button"
            data-t="risk-files"
            aria-expanded={open}
            className="inline-flex shrink-0 items-center gap-0.5 text-[12px] font-medium text-warning hover:underline"
            onClick={() => setOpen(!open)}
          >
            查看 {risk.files.length} 个文件
            <ChevronRightIcon className={`size-3.5 transition-transform duration-150 motion-reduce:transition-none ${open ? 'rotate-90' : ''}`} />
          </button>
        ) : null}
      </div>
      {open && risk.files.length > 0 ? (
        <div className="mt-2 border-l border-warning/40 pl-2.5">
          <ul className="selectable font-mono text-[12px] leading-5 break-all text-foreground">
            {shown.map((f) => (
              <li key={f}>{f}</li>
            ))}
          </ul>
          {!showAll && risk.files.length > 4 ? (
            <button
              type="button"
              className="mt-1 text-[12px] font-medium text-warning hover:underline"
              onClick={() => setShowAll(true)}
            >
              展开其余 {risk.files.length - 4} 个文件
            </button>
          ) : null}
        </div>
      ) : null}
    </Notice>
  );
}

export function AddToolDrawer({
  snapshot,
  start,
  onSyncIndex,
  onLookInto,
  onConfirmInstall,
  onClearGetting,
  onView,
  onOpenDrawer,
  onClose,
}: {
  snapshot: UiSnapshot;
  /** What was dropped on the window. A new drop is a new array. */
  start?: string[];
  onSyncIndex: () => void;
  onLookInto: (id: string) => void;
  onConfirmInstall: () => void;
  onClearGetting: () => void;
  onView: (view: string) => void;
  onOpenDrawer: (next: DrawerState) => void;
  onClose: () => void;
}) {
  const [text, setText] = useState('');
  const [paths, setPaths] = useState<string[]>(start ?? []);
  const [prevStart, setPrevStart] = useState<string[] | undefined>(start);
  const [found, setFound] = useState<Found | null>(null);
  const [chosen, setChosen] = useState<number[]>([]);
  const [values, setValues] = useState<Record<number, Values>>({});
  const [left, setLeft] = useState<string[]>([]);
  const [warned, setWarned] = useState<Record<number, string[]>>({});
  /** What the skills in a link are for: read after the list is there. */
  const [notes, setNotes] = useState<Record<number, string> | null>(null);
  const [risks, setRisks] = useState<UiRisk[]>([]);
  const [gate, setGate] = useState<{ id: string; paused: boolean; slot: ExtKind } | null>(null);
  const [busy, setBusy] = useState<'look' | 'add' | null>(() => (start?.length ? 'look' : null));
  const [problem, setProblem] = useState<string | null>(null);
  const [query, setQuery] = useState('');
  const [request, setRequest] = useState<{ id: number; text: string; paths: string[] } | null>(() =>
    start?.length ? { id: 1, text: '', paths: start } : null,
  );
  const [clearGettingTick, setClearGettingTick] = useState(0);
  const agentIdsRef = useRef<string[]>(snapshot.agents.map((a) => a.id));
  useEffect(() => {
    agentIdsRef.current = snapshot.agents.map((a) => a.id);
  }, [snapshot.agents]);
  useIndexOnce(snapshot, onSyncIndex);

  const resetFields = () => {
    setFound(null);
    setChosen([]);
    setValues({});
    setLeft([]);
    setWarned({});
    setNotes(null);
    setRisks([]);
    setProblem(null);
    setQuery('');
    setBusy(null);
  };

  const forget = () => {
    setRequest(null);
    resetFields();
  };

  const look = (what: string, files: string[]) => {
    resetFields();
    setText(what);
    setPaths(files);
    setBusy('look');
    setRequest((prev) => ({ id: (prev?.id ?? 0) + 1, text: what, paths: files }));
  };

  if (start !== prevStart) {
    setPrevStart(start);
    if (start?.length) {
      look('', start);
    }
  }

  const ready = gate !== null && snapshot.extReady.includes(gate.slot);
  if (ready) {
    setGate(null);
    setClearGettingTick((n) => n + 1);
    look(text, paths);
  }

  useEffect(() => {
    if (clearGettingTick > 0) onClearGetting();
  }, [clearGettingTick, onClearGetting]);

  useEffect(() => {
    if (!request) return;
    let stale = false;
    void bridge.extLook(request.text, request.paths).then(
      (answer) => {
        if (stale) return;
        setBusy(null);
        if (answer.kind === 'plugin') {
          setGate(answer);
        } else {
          setFound(answer);
          const usable = answer.items.flatMap((item, i) => (item.there || item.blocked ? [] : [i]));
          if (usable.length === 1) {
            setChosen(usable);
            if (answer.items[usable[0]]?.runs !== null) setLeft(agentIdsRef.current);
          }
          if (answer.repository) {
            void bridge.extNotes().then((all) => !stale && setNotes(all));
            void bridge.extWarnings().then((all) => !stale && setWarned(all));
          }
        }
      },
      (err) => {
        if (stale) return;
        setBusy(null);
        setProblem(String(err));
      },
    );
    return () => {
      stale = true;
    };
  }, [request]);

  if (gate && !ready) {
    return (
      <PluginGate
        id={gate.id}
        paused={gate.paused}
        snapshot={snapshot}
        onLookInto={onLookInto}
        onConfirmInstall={onConfirmInstall}
        title={
          <span className="flex items-center gap-2">
            <Button
              variant="ghost"
              size="icon-sm"
              aria-label="返回"
              className="-ml-2"
              onClick={() => {
                setGate(null);
                onClearGetting();
              }}
            >
              <ChevronLeftIcon />
            </Button>
            <span className="truncate">{gate.slot === 'mcp' ? '需先安装 MCP 管理插件' : `需先安装${kindOf(gate.slot).label}管理插件`}</span>
          </span>
        }
      />
    );
  }

  const items = found?.items ?? [];
  const picked = chosen.map((i) => items[i]).filter(Boolean);
  const kinds = new Set((picked.length > 0 ? picked : items).map((i) => i.kind));
  const agents = snapshot.agents.filter((a) => a.on && [...kinds].some((k) => a.takes.includes(k)));
  const given = agents.filter((a) => !left.includes(a.id));
  const missing = chosen.flatMap((i) =>
    (items[i]?.fields ?? [])
      .filter((f) => f.required && !f.filled && isEmpty(values[i]?.[f.name] ?? startOf(f)))
      .map((f) => f.label),
  );
  const runsHere = picked.some((i) => i.runs !== null);
  const usable = items.flatMap((item, i) => (item.there || item.blocked ? [] : [i]));
  const q = query.trim().toLowerCase();
  const visibleUsable = q
    ? usable.filter((i) => `${items[i].name} ${items[i].note}`.toLowerCase().includes(q))
    : usable;
  const allVisibleChosen = visibleUsable.length > 0 && visibleUsable.every((i) => chosen.includes(i));
  const hiddenChosenCount = q ? chosen.filter((i) => !visibleUsable.includes(i)).length : 0;

  const add = async () => {
    setBusy('add');
    setProblem(null);
    try {
      const wanted = chosen.map((index) => ({
        index,
        agents: given.filter((a) => a.takes.includes(items[index].kind)).map((a) => a.id),
        values: values[index] ?? {},
      }));
      const said = await bridge.extAdd(wanted, risks.length > 0);
      if (said.kind === 'risks') {
        setRisks(said.risks);
        return;
      }
      onView(kinds.size === 1 ? [...kinds][0] : 'all');
      if (said.keys.length === 1) onOpenDrawer({ kind: 'ext', key: said.keys[0] });
      else onClose();
    } catch (err) {
      setProblem(String(err));
    } finally {
      setBusy(null);
    }
  };

  const change = (work: () => void) => {
    work();
    setRisks([]);
    setProblem(null);
  };

  const isRemote = snapshot.workspace.active !== 'local';

  return (
    <Frame
      title="添加工具"
      foot={
        usable.length > 0 ? (
          <div className="min-w-0 flex-1">
            <div data-t="ext-err" className="empty:hidden">
              {problem ? <Notice tone="danger">{problem}</Notice> : null}
            </div>
            <div className="flex items-center justify-between gap-3">
              <span className="min-w-0 truncate text-[13px] text-muted-foreground" title={missing.join('、')}>
                {missing.length > 0 ? `待填写：${missing.join('、')}` : ''}
              </span>
              <Button
                data-t="ext-add"
                loading={busy === 'add'}
                disabled={chosen.length === 0 || missing.length > 0}
                onClick={() => void add()}
              >
                {addButtonText(risks.length > 0, chosen.length, given.length)}
              </Button>
            </div>
          </div>
        ) : null
      }
    >
      {paths.length > 0 ? (
        <div className="mt-1 mb-3 flex min-h-9 items-center gap-2.5 rounded-lg bg-muted/70 py-0.5 pr-1 pl-3">
          <FileIcon className="size-4 shrink-0 text-muted-foreground" />
          <span data-t="ext-path" className="min-w-0 flex-1 truncate" title={paths.join('\n')}>
            {paths.map((p) => p.split(/[/\\]/).filter(Boolean).pop()).join('、')}
          </span>
          <Button
            variant="ghost"
            size="icon-sm"
            aria-label="重新选择"
            onClick={() => {
              forget();
              setPaths([]);
            }}
          >
            <XIcon />
          </Button>
        </div>
      ) : (
        <form
          className="flex gap-2 pt-1 pb-3"
          onSubmit={(e: FormEvent) => {
            e.preventDefault();
            if (text.trim()) look(text, []);
          }}
        >
          <Input
            autoFocus
            data-t="ext-text"
            aria-label="链接、命令或配置"
            placeholder="粘贴 GitHub 链接、命令或配置"
            value={text}
            onChange={(e) => {
              setText(e.target.value);
              forget();
            }}
            onPaste={(e) => {
              const pasted = e.clipboardData.getData('text');
              if (text || !pasted.trim()) return;
              e.preventDefault();
              look(pasted, []);
            }}
          />
          <Button type="submit" data-t="ext-find" variant={found ? 'secondary' : undefined} disabled={!text.trim() || busy !== null}>
            识别
          </Button>
        </form>
      )}

      {problem && usable.length === 0 ? <Notice tone="danger">{problem}</Notice> : null}

      {snapshot.extReady.length < 2 ? <IndexState snapshot={snapshot} what="插件" onSyncIndex={onSyncIndex} /> : null}

      {!found && busy !== 'look' && paths.length === 0 ? (
        isRemote ? (
          <div className="rounded-xl border border-dashed border-input px-6 py-7 text-center text-[13px] text-muted-foreground">
            远程网关模式仅支持粘贴 GitHub 链接或 JSON 配置识别工具
          </div>
        ) : (
          <div className="grid place-items-center gap-3 rounded-xl border border-dashed border-input px-6 py-8 text-center">
            <span className="font-medium">或拖放文件、文件夹、压缩包到此处</span>
            <div className="flex gap-2">
              <Button size="sm" variant="secondary" data-t="pick-file" onClick={() => void bridge.pick(false).then((p) => p.length > 0 && look('', p))}>
                <FileIcon />
                选择文件
              </Button>
              <Button size="sm" variant="secondary" data-t="pick-folder" onClick={() => void bridge.pick(true).then((p) => p.length > 0 && look('', p))}>
                <FolderIcon />
                选择文件夹
              </Button>
            </div>
            <span className="text-[12.5px] leading-5 text-muted-foreground">
              技能：文件夹、.zip、.skill
              <br />
              MCP：.mcpb、.json 配置、.py 和 .js 脚本
            </span>
          </div>
        )
      ) : null}

      {busy === 'look' ? <Waiting label="正在识别" tall /> : null}

      {found && usable.length > 0 ? (
        <section>
          <Sub>启用范围</Sub>
          {!isRemote && agents.length > 0 ? (
            <AgentGrid
              agents={agents}
              isOn={(a) => !left.includes(a.id)}
              t="n"
              onToggle={(a) => change(() => setLeft(toggled(left, a.id)))}
            />
          ) : (
            <p className="py-2 text-[13px] text-muted-foreground">
              {isRemote ? '远程网关模式仅入库工具，切回本机后再分配给 Agent' : '尚未启用 Agent，可先添加，稍后再分配'}
            </p>
          )}
        </section>
      ) : null}

      {found && usable.length > 0 && (risks.length > 0 || runsHere) ? (
        <div data-t="ext-say" className="pt-2">
          {risks.map((r) => (
            <RiskNotice key={r.name + r.text} risk={r} />
          ))}
          {runsHere ? (
            <Notice tone="warn">
              本地 MCP 服务器可以运行命令并访问文件，不受 ZenPie 限制，请仅添加来源可信的服务器
            </Notice>
          ) : null}
        </div>
      ) : null}

      {found ? (
        <section>
          <div className="flex items-end justify-between">
            <Sub>{items.length > 1 ? `识别到 ${items.length} 项` : '识别结果'}</Sub>
            {visibleUsable.length > 1 ? (
              <Button
                variant="ghost"
                size="sm"
                data-t="pick-all"
                className="-mr-2.5 text-muted-foreground"
                onClick={() =>
                  change(() => {
                    if (allVisibleChosen) {
                      setChosen(chosen.filter((i) => !visibleUsable.includes(i)));
                    } else {
                      setChosen([...new Set([...chosen, ...visibleUsable])]);
                    }
                  })
                }
              >
                {q ? (allVisibleChosen ? '取消搜索结果' : '全选搜索结果') : allVisibleChosen ? '全不选' : '全选'}
              </Button>
            ) : null}
          </div>
          {hiddenChosenCount > 0 ? (
            <p className="pb-1 text-[12px] text-muted-foreground">另有 {hiddenChosenCount} 项已选但被筛选隐藏</p>
          ) : null}
          {items.length > MANY ? (
            <Input.Group size="sm" className="mb-1">
              <Input.Addon>
                <SearchIcon className="size-4" />
              </Input.Addon>
              <Input placeholder="搜索" aria-label="搜索找到的工具" value={query} onChange={(e) => setQuery(e.target.value)} />
            </Input.Group>
          ) : null}
          {items.map((item, i) =>
            `${item.name} ${item.note}`.toLowerCase().includes(q) ? (
              <FoundRow
                key={i}
                item={item}
                on={chosen.includes(i)}
                many={found.repository !== null}
                values={values[i] ?? {}}
                warned={warned[i]}
                note={found.repository ? (notes ? (notes[i] ?? '') : null) : item.note}
                onToggle={() =>
                  change(() => {
                    const adding = !chosen.includes(i);
                    if (adding && chosen.length === 0 && item.runs !== null) {
                      setLeft(agentIdsRef.current);
                    }
                    setChosen(adding ? [...chosen, i] : chosen.filter((x) => x !== i));
                  })
                }
                onValue={(name, value) => change(() => setValues({ ...values, [i]: { ...values[i], [name]: value } }))}
              />
            ) : null,
          )}
          {found.repository ? (
            <p className="flex items-start gap-1.5 pt-3 text-[12.5px] leading-5 text-muted-foreground">
              <TriangleAlertIcon className="mt-0.5 size-3.5 shrink-0" />
              风险提示来自 skills.sh 的公开检查，仅供参考，查询时会向其发送仓库名 {found.repository} 与技能名称
            </p>
          ) : null}
        </section>
      ) : null}
    </Frame>
  );
}
