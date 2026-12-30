/* What ZenPie changes in an agent's files: the files, then the settings of one, then its lines. */
import { useState, type ReactNode } from 'react';
import { ChevronRightIcon } from 'lucide-react';
import { Button } from '@/components/panelui/button';
import type { useChanges } from '../hooks';
import { useI18n, type PlainMessageKey } from '../i18n';
import type { UiFileChange, UiSetting } from '../types';
import { Cells, Waiting } from './Dither';
import { Notice, Seg } from './shared';

/** The settings of a group that are shown before asking for the rest. */
const FIRST = 6;

type Mark = 'edit' | 'add' | 'del';
const MARKS: Record<Mark, { sign: string; tone: string; wordKey: PlainMessageKey }> = {
  edit: { sign: '~', tone: 'text-warning', wordKey: 'changes.mark.edit' },
  add: { sign: '+', tone: 'text-success', wordKey: 'changes.mark.add' },
  del: { sign: '−', tone: 'text-destructive', wordKey: 'changes.mark.del' },
};

function markOf(s: UiSetting): Mark {
  if (s.before !== null && s.after !== null) return 'edit';
  return s.after !== null ? 'add' : 'del';
}

function Count({ mark, n, kind }: { mark: Mark; n: number; kind: 'line' | 'item' }) {
  const { plural } = useI18n();
  if (n === 0) return null;
  const text =
    kind === 'line'
      ? mark === 'add'
        ? plural(n, { one: 'changes.count.addLineOne', other: 'changes.count.addLineOther' })
        : plural(n, { one: 'changes.count.delLineOne', other: 'changes.count.delLineOther' })
      : mark === 'edit'
        ? plural(n, { one: 'changes.count.editItemOne', other: 'changes.count.editItemOther' })
        : mark === 'add'
          ? plural(n, { one: 'changes.count.addItemOne', other: 'changes.count.addItemOther' })
          : plural(n, { one: 'changes.count.delItemOne', other: 'changes.count.delItemOther' });
  return <span className={MARKS[mark].tone}>{text}</span>;
}

/** What changed in a file, in one line. */
function Summary({ change }: { change: UiFileChange }) {
  const { t } = useI18n();
  if (change.note) return <>{change.note}</>;
  if (!change.settings) {
    return (
      <>
        <Count mark="add" n={change.added} kind="line" />
        <Count mark="del" n={change.removed} kind="line" />
      </>
    );
  }
  if (change.settings.length === 0) return <>{t('changes.formatOnly')}</>;
  const count = (mark: Mark) => change.settings!.filter((s) => markOf(s) === mark).length;
  return (
    <>
      <Count mark="edit" n={count('edit')} kind="item" />
      <Count mark="add" n={count('add')} kind="item" />
      <Count mark="del" n={count('del')} kind="item" />
    </>
  );
}

function Setting({ setting }: { setting: UiSetting }) {
  const { t } = useI18n();
  const mark = markOf(setting);
  const { sign, tone, wordKey } = MARKS[mark];
  const { before, after } = setting;
  const same = before !== null && before === after;
  return (
    <li data-setting={mark} className="grid grid-cols-[12px_minmax(0,1fr)] gap-x-2.5 border-b py-2 font-mono text-[12px] leading-5 last:border-b-0">
      <span role="img" aria-label={t(wordKey)} className={`font-semibold ${tone}`}>
        {sign}
      </span>
      <div className="min-w-0">
        <p className="font-medium break-all">{setting.name}</p>
        {before !== null && !same ? (
          <p className={`line-clamp-2 break-all text-muted-foreground ${after !== null ? 'line-through' : ''}`} title={before}>
            {before || t('changes.emptyValue')}
          </p>
        ) : null}
        {after !== null ? (
          <p className="line-clamp-2 break-all" title={after}>
            {after || t('changes.emptyValue')}
            {same ? <span className="font-sans text-muted-foreground"> {t('changes.updated')}</span> : null}
          </p>
        ) : null}
      </div>
    </li>
  );
}

function Group({ name, list }: { name: string; list: UiSetting[] }) {
  const { plural } = useI18n();
  const [all, setAll] = useState(false);
  const shown = all || list.length <= FIRST + 2 ? list : list.slice(0, FIRST);
  return (
    <section>
      {name ? (
        <h3 className="flex items-baseline justify-between pt-5 pb-1 text-[12px] font-semibold text-muted-foreground">
          <span className="truncate font-mono">{name}</span>
          <span className="tabular-nums">
            {plural(list.length, { one: 'changes.itemCountOne', other: 'changes.itemCountOther' })}
          </span>
        </h3>
      ) : null}
      <ul>
        {shown.map((s) => (
          <Setting key={s.name} setting={s} />
        ))}
      </ul>
      {shown.length < list.length ? (
        <Button variant="ghost" size="sm" className="-ml-2.5 text-muted-foreground" onClick={() => setAll(true)}>
          {plural(list.length - shown.length, {
            one: 'changes.showRemainingOne',
            other: 'changes.showRemainingOther',
          })}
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
  const { t } = useI18n();
  return (
    <div className="selectable mt-3 overflow-clip rounded-lg border py-1 font-mono text-[12px] leading-5">
      {change.lines.map((line, i) =>
        line.tag === 'gap' ? (
          <div key={i} className="my-1 bg-muted/60 px-3 font-sans text-[12px] text-muted-foreground">
            {t('changes.unchangedCollapsed')}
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
  const { t } = useI18n();
  const [view, setView] = useState('settings');
  const settings = change.settings ?? [];
  if (settings.length === 0) return <Lines change={change} />;
  const groups = [...new Set(settings.map((s) => s.group))];
  return (
    <>
      <Seg
        label={t('changes.viewModeAria')}
        t="diff"
        v={view}
        opts={[
          ['settings', t('changes.viewSettings')],
          ['lines', t('changes.viewLines')],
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
  const { t } = useI18n();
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
          {change.kind === 'new' && !change.note ? <span>{t('changes.newFile')}</span> : null}
          <Summary change={change} />
        </span>
      </span>
      {can ? <ChevronRightIcon className="size-4 shrink-0 text-muted-foreground" /> : null}
    </button>
  );
}

export function Changes({ asked, onOpen }: { asked: ReturnType<typeof useChanges>; onOpen: (path: string) => void }): ReactNode {
  const { t } = useI18n();
  const { answer, problem, asking } = asked;
  if (problem) return <Notice tone="danger">{t('changes.loadFailed', { problem })}</Notice>;
  if (!answer) return <Waiting label={t('changes.loading')} />;
  if (answer.length === 0) return <p className="py-3 text-[13px] text-muted-foreground">{t('changes.none')}</p>;
  return (
    <div data-t="changes" className="async-reveal">
      {asking ? (
        <p role="status" className="flex items-center gap-1.5 pb-1 text-[12px] text-muted-foreground">
          <Cells size={13} />
          {t('changes.reloading')}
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
