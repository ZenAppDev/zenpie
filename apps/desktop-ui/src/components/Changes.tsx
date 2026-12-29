/* What ZenPie changes in an agent's files: the files, then the settings of one, then its lines. */
import { useState, type ReactNode } from 'react';
import { ChevronRightIcon } from 'lucide-react';
import { Button } from '@/components/panelui/button';
import type { useChanges } from '../hooks';
import type { UiFileChange, UiSetting } from '../types';
import { Cells, Waiting } from './Dither';
import { Notice, Seg } from './shared';

/** The settings of a group that are shown before asking for the rest. */
const FIRST = 6;

type Mark = 'edit' | 'add' | 'del';
const MARKS: Record<Mark, { sign: string; tone: string; word: string }> = {
  edit: { sign: '~', tone: 'text-warning', word: '修改' },
  add: { sign: '+', tone: 'text-success', word: '新增' },
  del: { sign: '−', tone: 'text-destructive', word: '移除' },
};

function markOf(s: UiSetting): Mark {
  if (s.before !== null && s.after !== null) return 'edit';
  return s.after !== null ? 'add' : 'del';
}

function Count({ mark, n, unit }: { mark: Mark; n: number; unit: string }) {
  if (n === 0) return null;
  return (
    <span className={MARKS[mark].tone}>
      {MARKS[mark].word} {n} {unit}
    </span>
  );
}

/** What changed in a file, in one line. */
function Summary({ change }: { change: UiFileChange }) {
  if (change.note) return <>{change.note}</>;
  if (!change.settings) {
    return (
      <>
        <Count mark="add" n={change.added} unit="行" />
        <Count mark="del" n={change.removed} unit="行" />
      </>
    );
  }
  if (change.settings.length === 0) return <>仅格式变化</>;
  const count = (mark: Mark) => change.settings!.filter((s) => markOf(s) === mark).length;
  return (
    <>
      <Count mark="edit" n={count('edit')} unit="项" />
      <Count mark="add" n={count('add')} unit="项" />
      <Count mark="del" n={count('del')} unit="项" />
    </>
  );
}

function Setting({ setting }: { setting: UiSetting }) {
  const mark = markOf(setting);
  const { sign, tone, word } = MARKS[mark];
  const { before, after } = setting;
  const same = before !== null && before === after;
  return (
    <li data-setting={mark} className="grid grid-cols-[12px_minmax(0,1fr)] gap-x-2.5 border-b py-2 font-mono text-[12px] leading-5 last:border-b-0">
      <span role="img" aria-label={word} className={`font-semibold ${tone}`}>
        {sign}
      </span>
      <div className="min-w-0">
        <p className="font-medium break-all">{setting.name}</p>
        {before !== null && !same ? (
          <p className={`line-clamp-2 break-all text-muted-foreground ${after !== null ? 'line-through' : ''}`} title={before}>
            {before || '（空）'}
          </p>
        ) : null}
        {after !== null ? (
          <p className="line-clamp-2 break-all" title={after}>
            {after || '（空）'}
            {same ? <span className="font-sans text-muted-foreground"> 已更新</span> : null}
          </p>
        ) : null}
      </div>
    </li>
  );
}

function Group({ name, list }: { name: string; list: UiSetting[] }) {
  const [all, setAll] = useState(false);
  const shown = all || list.length <= FIRST + 2 ? list : list.slice(0, FIRST);
  return (
    <section>
      {name ? (
        <h3 className="flex items-baseline justify-between pt-5 pb-1 text-[12px] font-semibold text-muted-foreground">
          <span className="truncate font-mono">{name}</span>
          <span className="tabular-nums">{list.length} 项</span>
        </h3>
      ) : null}
      <ul>
        {shown.map((s) => (
          <Setting key={s.name} setting={s} />
        ))}
      </ul>
      {shown.length < list.length ? (
        <Button variant="ghost" size="sm" className="-ml-2.5 text-muted-foreground" onClick={() => setAll(true)}>
          显示其余 {list.length - shown.length} 项
        </Button>
      ) : null}
    </section>
  );
}

const LINE = {
  same: { sign: '', look: 'text-muted-foreground' },
  add: { sign: '+', look: 'bg-success-soft text-success' },
  del: { sign: '−', look: 'bg-destructive-soft text-destructive' },
};

/** Long lines wrap, so nothing has to be scrolled sideways. */
function Lines({ change }: { change: UiFileChange }) {
  return (
    <div className="selectable mt-3 overflow-clip rounded-lg border py-1 font-mono text-[12px] leading-5">
      {change.lines.map((line, i) =>
        line.tag === 'gap' ? (
          <div key={i} className="my-1 bg-muted/60 px-3 font-sans text-[12px] text-muted-foreground">
            未变更的内容已折叠
          </div>
        ) : (
          <div key={i} data-line={line.tag} className={`grid grid-cols-[10px_minmax(0,1fr)] gap-x-2 px-3 ${LINE[line.tag].look}`}>
            <span aria-hidden className="select-none">
              {LINE[line.tag].sign}
            </span>
            <span className="break-all whitespace-pre-wrap">{line.text || ' '}</span>
          </div>
        ),
      )}
    </div>
  );
}

/** One file: its settings when it is made of them, and its lines. */
export function FileChange({ change }: { change: UiFileChange }) {
  const [view, setView] = useState('settings');
  const settings = change.settings ?? [];
  if (settings.length === 0) return <Lines change={change} />;
  const groups = [...new Set(settings.map((s) => s.group))];
  return (
    <>
      <Seg
        label="查看方式"
        t="diff"
        v={view}
        opts={[
          ['settings', '设置项'],
          ['lines', '原始差异'],
        ]}
        on={setView}
      />
      {view === 'lines' ? (
        <Lines change={change} />
      ) : (
        <div className="selectable pt-1">
          {groups.map((name) => (
            <Group key={name} name={name} list={settings.filter((s) => s.group === name)} />
          ))}
        </div>
      )}
    </>
  );
}

function FileRow({ change, onOpen }: { change: UiFileChange; onOpen: () => void }) {
  const can = change.lines.length > 0;
  return (
    <button
      type="button"
      data-t={`file:${change.path}`}
      disabled={!can}
      className="-mx-3 flex min-h-14 w-[calc(100%+1.5rem)] items-center gap-3 rounded-lg px-3 text-left transition-colors enabled:hover:bg-accent disabled:cursor-default"
      onClick={onOpen}
    >
      <span className="min-w-0 flex-1 py-2">
        <span className="block truncate font-mono text-[13px]" title={change.path}>
          {change.path}
        </span>
        <span className="flex gap-2.5 text-[12.5px] leading-5 text-muted-foreground tabular-nums">
          {change.kind === 'new' && !change.note ? <span>新建文件</span> : null}
          <Summary change={change} />
        </span>
      </span>
      {can ? <ChevronRightIcon className="size-4 shrink-0 text-muted-foreground" /> : null}
    </button>
  );
}

export function Changes({ asked, onOpen }: { asked: ReturnType<typeof useChanges>; onOpen: (path: string) => void }): ReactNode {
  const { answer, problem, asking } = asked;
  if (problem) return <Notice tone="danger">无法读取变更：{problem}</Notice>;
  if (!answer) return <Waiting label="正在比对配置文件" />;
  if (answer.length === 0) return <p className="py-3 text-[13px] text-muted-foreground">无变更</p>;
  return (
    <div data-t="changes" className="async-reveal">
      {asking ? (
        <p role="status" className="flex items-center gap-1.5 pb-1 text-[12px] text-muted-foreground">
          <Cells size={13} />
          正在重新比对配置文件
        </p>
      ) : null}
      <div className={`transition-opacity duration-150 ${asking ? 'opacity-60' : ''}`}>
        {answer.map((change) => (
          <FileRow key={change.path} change={change} onOpen={() => onOpen(change.path)} />
        ))}
      </div>
    </div>
  );
}
