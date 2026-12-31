import { useEffect, useRef, useState } from 'react';
import { SearchIcon, Trash2Icon } from 'lucide-react';
import { Button } from '@/components/panelui/button';
import { Checkbox } from '@/components/panelui/checkbox';
import { Input } from '@/components/panelui/input';
import { bridge } from '../bridge';
import { useDraft } from '../hooks';
import { useI18n } from '../i18n';
import type { UiExtension, UiKit, UiSnapshot } from '../types';
import { Frame, Opt } from './PluginGate';
import { Line, Sub } from './shared';
import { membersOf, toggled, useKinds, type Apply } from './tools-meta';

export function KitDrawer({
  snapshot,
  kit,
  apply,
  onView,
  onClose,
}: {
  snapshot: UiSnapshot;
  /** `undefined` makes a new one. */
  kit?: UiKit;
  apply: Apply;
  onView: (view: string) => void;
  onClose: () => void;
}) {
  const { t } = useI18n();
  const kinds = useKinds();
  const [draft, setDraft] = useState<UiKit>(() => kit ?? { id: Date.now().toString(36), name: '', items: [] });
  /* What was in the kit when the drawer opened comes first, and stays there while it is changed. */
  const [first] = useState(() => draft.items);
  const [query, setQuery] = useState('');
  const saveTimerRef = useRef<number | null>(null);
  const pendingSaveRef = useRef<UiKit | null>(null);
  const flushContextRef = useRef({ kit, apply });
  useEffect(() => {
    flushContextRef.current = { kit, apply };
  }, [kit, apply]);

  const flushSave = () => {
    if (saveTimerRef.current !== null) {
      window.clearTimeout(saveTimerRef.current);
      saveTimerRef.current = null;
    }
    const next = pendingSaveRef.current;
    pendingSaveRef.current = null;
    const { kit: currentKit, apply: currentApply } = flushContextRef.current;
    if (currentKit && next && next.name.trim()) {
      currentApply(bridge.kitSave({ ...next, name: next.name.trim() }));
    }
  };

  useEffect(() => () => flushSave(), []);

  const change = (next: UiKit, immediate = false) => {
    setDraft(next);
    if (!kit || !next.name.trim()) return;
    if (immediate) {
      if (saveTimerRef.current !== null) {
        window.clearTimeout(saveTimerRef.current);
        saveTimerRef.current = null;
      }
      pendingSaveRef.current = null;
      apply(bridge.kitSave({ ...next, name: next.name.trim() }));
      return;
    }
    pendingSaveRef.current = next;
    if (saveTimerRef.current !== null) window.clearTimeout(saveTimerRef.current);
    saveTimerRef.current = window.setTimeout(flushSave, 300);
  };

  const settle = useDraft(!kit && (draft.name.trim() !== '' || draft.items.length > 0));

  const q = query.trim().toLowerCase();
  const found = snapshot.extensions.filter((e) => e.name.toLowerCase().includes(q));
  const groups: [string, UiExtension[]][] = [
    [t('drawer.kit.selected'), found.filter((e) => first.includes(e.key))],
    ...kinds.map(([kind, label]): [string, UiExtension[]] => [
      label,
      found.filter((e) => e.kind === kind && !first.includes(e.key)),
    ]),
  ];

  return (
    <Frame
      title={kit ? kit.name : t('drawer.kit.newTitle')}
      foot={
        kit ? (
          <Button
            variant="ghost"
            size="sm"
            data-t="remove-kit"
            className="-ml-2 text-destructive hover:text-destructive"
            onClick={() => {
              apply(bridge.kitScheduleRemove(kit.id, kit.name));
              onView('all');
              onClose();
            }}
          >
            <Trash2Icon className="size-4" />
            {t('common.delete')}
          </Button>
        ) : (
          <Button
            className="ml-auto"
            data-t="kitdone"
            disabled={!draft.name.trim() || membersOf(draft, snapshot.extensions).length === 0}
            onClick={() => {
              apply(bridge.kitSave({ ...draft, name: draft.name.trim() }));
              settle();
              onView(`kit:${draft.id}`);
              onClose();
            }}
          >
            {t('common.done')}
          </Button>
        )
      }
    >
      <Line n={t('common.name')}>
        <Input
          autoFocus={!kit}
          data-t="kitname"
          placeholder={t('common.name')}
          aria-label={t('common.name')}
          value={draft.name}
          onChange={(e) => change({ ...draft, name: e.target.value })}
          onBlur={flushSave}
        />
      </Line>
      <div className="pt-3 pb-1.5">
        <Input.Group size="sm">
          <Input.Addon>
            <SearchIcon className="size-4" />
          </Input.Addon>
          <Input
            data-t="kitq"
            placeholder={t('common.search')}
            aria-label={t('drawer.kit.searchAria')}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />
        </Input.Group>
      </div>
      {groups.map(([label, list]) =>
        list.length > 0 ? (
          <section key={label}>
            <Sub>{label}</Sub>
            {list.map((e) => {
              const on = draft.items.includes(e.key);
              return (
                <Opt
                  key={e.key}
                  t={`ck:${e.key}`}
                  end={<Checkbox tabIndex={-1} className="pointer-events-none" checked={on} label={e.name} />}
                  onClick={() => change({ ...draft, items: toggled(draft.items, e.key) }, true)}
                >
                  {e.name}
                </Opt>
              );
            })}
          </section>
        ) : null,
      )}
    </Frame>
  );
}
