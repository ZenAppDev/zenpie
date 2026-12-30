import { useEffect, useRef, useState, type ReactNode } from 'react';
import {
  ChevronRightIcon,
  CopyIcon,
  DatabaseIcon,
  EyeIcon,
  FilePenLineIcon,
  GlobeIcon,
  PlusIcon,
  ShieldCheckIcon,
  TerminalIcon,
} from 'lucide-react';
import { Button } from '@/components/panelui/button';
import { Sheet } from '@/components/panelui/sheet';
import { useI18n } from '../i18n';
import type { UiNeed, UiSnapshot } from '../types';
import { Cells, Waiting } from './Dither';
import { Notice, Sub } from './shared';

export function Frame({
  pic,
  title,
  sub,
  children,
  foot,
}: {
  pic?: ReactNode;
  title: ReactNode;
  sub?: ReactNode;
  children: ReactNode;
  foot?: ReactNode;
}) {
  return (
    <>
      <Sheet.Header
        title={
          <span className="flex min-h-9 items-center gap-3 pr-9">
            {pic}
            <span className="min-w-0">
              <span id="drawer-title" className="block truncate">{title}</span>
              {sub ? (
                <span className="block truncate text-[13px] leading-5 font-normal tracking-normal text-muted-foreground">
                  {sub}
                </span>
              ) : null}
            </span>
          </span>
        }
      />
      {/* The scroll area grows with its widest line unless told not to. */}
      <Sheet.Body className="pb-6" style={{ minWidth: 0 }}>
        {children}
      </Sheet.Body>
      {foot ? (
        <Sheet.Footer className="flex-row items-center justify-between gap-3 border-t py-3">{foot}</Sheet.Footer>
      ) : null}
    </>
  );
}

export function Opt({
  t,
  onClick,
  icon,
  children,
  end,
}: {
  t?: string;
  onClick: () => void;
  icon?: ReactNode;
  children: ReactNode;
  end?: ReactNode;
}) {
  return (
    <button
      type="button"
      data-t={t}
      onClick={onClick}
      className="-mx-3 flex min-h-12 w-[calc(100%+1.5rem)] items-center gap-3 rounded-lg px-3 text-left font-medium transition-colors hover:bg-accent"
    >
      {icon}
      <span className="truncate">{children}</span>
      {end ? <span className="ml-auto shrink-0 text-[13px] font-normal text-muted-foreground">{end}</span> : null}
    </button>
  );
}

/** Stands in for a list the index has not filled yet. */
export function IndexState({
  snapshot,
  what,
  onSyncIndex,
}: {
  snapshot: UiSnapshot;
  what: string;
  onSyncIndex: () => void;
}) {
  const { locale, t } = useI18n();
  if (!snapshot.indexMissing) return null;
  const subject = locale === 'en-US' ? what.trim() : what;
  return (
    <div className="flex min-h-14 items-center gap-2.5 text-[13px] text-muted-foreground">
      {snapshot.indexLoading ? (
        <>
          <Cells />
          <span>{t('pluginGate.indexLoading', { what: subject })}</span>
        </>
      ) : (
        <>
          <span>{t('pluginGate.indexFailed', { what: subject })}</span>
          <Button size="sm" variant="secondary" data-t="retry-index" onClick={onSyncIndex}>
            {t('common.retry')}
          </Button>
        </>
      )}
    </div>
  );
}

const NEED_ICONS: Record<UiNeed['kind'], typeof EyeIcon> = {
  net: GlobeIcon,
  write: FilePenLineIcon,
  copy: CopyIcon,
  read: EyeIcon,
  data: DatabaseIcon,
  run: TerminalIcon,
};

/** One permission: its name, how far it goes, and one click further every entry it holds. */
function NeedRow({ need }: { need: UiNeed }) {
  const { plural } = useI18n();
  const [open, setOpen] = useState(false);
  const Icon = NEED_ICONS[need.kind];
  const can = need.details.length > 0;
  return (
    <li>
      <button
        type="button"
        data-t={`need:${need.kind}`}
        aria-expanded={can ? open : undefined}
        disabled={!can}
        className="-mx-3 grid w-[calc(100%+1.5rem)] grid-cols-[16px_minmax(0,1fr)_auto] items-center gap-x-3 rounded-lg px-3 py-2.5 text-left transition-colors enabled:hover:bg-accent disabled:cursor-default"
        onClick={() => setOpen(!open)}
      >
        <Icon className="mt-0.5 size-4 self-start text-muted-foreground" />
        <span className="min-w-0">
          <span className="block leading-5 font-medium">{need.text}</span>
          <span className="block text-[13px] leading-5 text-muted-foreground">{need.why}</span>
        </span>
        {can ? (
          <span className="flex items-center gap-1 text-[12.5px] text-muted-foreground tabular-nums">
            {plural(need.details.length, {
              one: 'pluginGate.detailCountOne',
              other: 'pluginGate.detailCountOther',
            })}
            <ChevronRightIcon className={`size-3.5 transition-transform duration-150 motion-reduce:transition-none ${open ? 'rotate-90' : ''}`} />
          </span>
        ) : null}
      </button>
      {open ? (
        <ul className="selectable mb-2 ml-7 border-l pl-3 font-mono text-[12px] leading-6 break-all text-muted-foreground">
          {need.details.map((d) => (
            <li key={d}>{d}</li>
          ))}
        </ul>
      ) : null}
    </li>
  );
}

/** Shows what a plugin may touch, and installs or enables it only after a click. */
export function PluginGate({
  id,
  paused,
  title,
  actionLabel,
  pendingLabel,
  snapshot,
  onLookInto,
  onConfirmInstall,
}: {
  id: string;
  paused: boolean;
  title: ReactNode;
  actionLabel?: string;
  pendingLabel?: string;
  snapshot: UiSnapshot;
  onLookInto: (id: string) => void;
  onConfirmInstall: () => void;
}) {
  const { t } = useI18n();
  const asked = useRef<string | null>(null);
  useEffect(() => {
    if (asked.current === id) return;
    asked.current = id;
    onLookInto(id);
  }, [id, onLookInto]);

  const getting = snapshot.getting?.id === id ? snapshot.getting : null;
  const needs = getting?.needs;
  const sending = Boolean(getting?.sending);
  const waiting = !needs && !getting?.problem;
  const unread = !needs && Boolean(getting?.problem);

  return (
    <Frame
      title={title}
      foot={
        <>
          {sending ? (
            <span role="status" className="text-[13px] text-muted-foreground">
              {paused ? t('pluginGate.enabling') : (pendingLabel ?? t('pluginGate.installing'))}
            </span>
          ) : (
            <span />
          )}
          <Button
            className="ml-auto"
            data-t="get-plugin"
            disabled={waiting}
            loading={sending}
            onClick={() => (unread ? onLookInto(id) : onConfirmInstall())}
          >
            {unread ? t('common.retry') : paused ? t('common.enable') : (actionLabel ?? t('pluginGate.install'))}
          </Button>
        </>
      }
    >
      {waiting ? <Waiting label={t('pluginGate.loadingPermissions')} tall /> : null}
      {needs ? (
        <div className={`async-reveal transition-opacity duration-150 ${sending ? 'pointer-events-none opacity-65' : ''}`}>
          <Sub>{t('pluginGate.permissionsHeading')}</Sub>
          {needs.length > 0 ? (
            <ul data-t="needs">
              {needs.map((need) => (
                <NeedRow key={need.kind + need.text} need={need} />
              ))}
            </ul>
          ) : null}
          {needs.some((n) => n.kind === 'run') ? (
            <Notice tone="warn">{t('pluginGate.mcpRunNotice')}</Notice>
          ) : (
            <Notice tone="ok" icon={<ShieldCheckIcon />}>
              {needs.length > 0 ? t('pluginGate.blockedNotice') : t('pluginGate.noPermissionsNotice')}
            </Notice>
          )}
          {getting?.with ? (
            <>
              <Sub>{t('pluginGate.installsWithHeading')}</Sub>
              <p className="flex min-h-10 items-center gap-3">
                <PlusIcon className="size-4 shrink-0 text-muted-foreground" />
                {getting.with}
              </p>
            </>
          ) : null}
        </div>
      ) : null}
      {getting?.problem ? <Notice tone="danger">{getting.problem}</Notice> : null}
    </Frame>
  );
}
