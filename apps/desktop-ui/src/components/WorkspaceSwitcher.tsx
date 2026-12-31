import { ChevronsUpDownIcon, LaptopIcon, PlusIcon, ServerIcon, Undo2Icon } from 'lucide-react';
import { Menu } from '@/components/panelui/menu';
import { useI18n, type TranslateFn } from '../i18n';
import type { ServiceState, UiWorkspaceState } from '../types';

function localStatusDot(service: ServiceState): string {
  if (service === 'connected') return 'bg-success';
  if (service === 'connecting') return 'bg-warning';
  return 'bg-destructive';
}

function localStatusLabel(service: ServiceState, t: TranslateFn): string {
  if (service === 'connected') return t('workspace.status.connected');
  if (service === 'connecting') return t('workspace.status.connecting');
  return t('workspace.status.disconnected');
}

export function WorkspaceSwitcher({
  workspace,
  service,
  onSelect,
  onManage,
}: {
  workspace: UiWorkspaceState;
  service: ServiceState;
  onSelect: (target: string) => void;
  onManage: () => void;
}) {
  const { t } = useI18n();
  const isRemote = workspace.active !== 'local';
  const activeRemote = isRemote
    ? workspace.servers.find((s) => s.id === workspace.active) ?? null
    : null;
  const remoteOffline =
    isRemote && (activeRemote?.online === false || service === 'disconnected' || service === 'stopped');
  const displayName = isRemote ? activeRemote?.name || workspace.active : t('workspace.local');
  const hasRemoteServers = workspace.servers.length > 0;
  const localStatus = localStatusLabel(service, t);

  return (
    <div
      data-t="ws-switcher-shell"
      className={
        remoteOffline
          ? 'flex h-9 w-full items-stretch rounded-[10px] bg-destructive-soft ring-1 ring-destructive/30 ring-inset transition-[background-color,box-shadow] duration-150'
          : isRemote
            ? 'flex h-9 w-full items-stretch rounded-[10px] bg-info/[0.09] ring-1 ring-info/25 ring-inset transition-[background-color,box-shadow] duration-150 dark:bg-info/[0.15] dark:ring-info/35'
            : 'flex h-9 w-full items-stretch rounded-[10px] transition-[background-color,box-shadow] duration-150'
      }
    >
      <Menu modal={false}>
        <Menu.Trigger
          data-t="ws-switcher"
          title={
            remoteOffline
              ? t('workspace.title.remoteOffline', { name: displayName })
              : isRemote
                ? t('workspace.title.remote', { name: displayName })
                : t('workspace.title.local', { status: localStatus })
          }
          className={
            isRemote
              ? 'group/ws flex min-w-0 flex-1 cursor-pointer items-center gap-2 rounded-l-[10px] py-0 pr-1 pl-2.5 text-start outline-none select-none transition-[background-color,transform] duration-150 ease-[cubic-bezier(0.23,1,0.32,1)] hover:bg-info/[0.08] focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset active:scale-[0.98] data-popup-open:bg-info/[0.10] motion-reduce:transition-none'
              : 'group/ws flex min-w-0 flex-1 cursor-pointer items-center gap-2 rounded-[10px] py-0 pr-1.5 pl-2.5 text-start outline-none select-none transition-[background-color,transform] duration-150 ease-[cubic-bezier(0.23,1,0.32,1)] hover:bg-foreground/[0.05] focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset active:scale-[0.98] data-popup-open:bg-foreground/[0.06] motion-reduce:transition-none'
          }
        >
          <span
            aria-hidden
            className={
              remoteOffline
                ? 'relative flex size-5 shrink-0 items-center justify-center rounded-[6px] bg-destructive-solid text-white'
                : isRemote
                  ? 'relative flex size-5 shrink-0 items-center justify-center rounded-[6px] bg-info-solid text-white'
                  : 'relative flex size-5 shrink-0 items-center justify-center rounded-[6px] bg-background text-foreground ring-1 ring-border'
            }
          >
            {isRemote ? (
              <>
                <ServerIcon className="size-3" strokeWidth={2} />
                {remoteOffline ? (
                  <span className="absolute -right-0.5 -bottom-0.5 size-1.5 rounded-full bg-destructive ring-[1.5px] ring-sidebar" />
                ) : null}
              </>
            ) : (
              <>
                <LaptopIcon className="size-3" strokeWidth={2} />
                <span
                  className={`absolute -right-0.5 -bottom-0.5 size-1.5 rounded-full ring-[1.5px] ring-sidebar ${localStatusDot(service)}`}
                />
              </>
            )}
          </span>
          <span className="min-w-0 flex-1 truncate text-[13.5px] font-medium tracking-[-0.01em] text-foreground">
            {displayName}
          </span>
          <ChevronsUpDownIcon
            aria-hidden
            className="size-3.5 shrink-0 text-muted-foreground opacity-55 transition-opacity duration-150 group-hover/ws:opacity-100 group-data-popup-open/ws:opacity-100 motion-reduce:transition-none"
          />
        </Menu.Trigger>

        <Menu.Content side="bottom" align="start" sideOffset={6} className="w-60">
          <Menu.RadioGroup
            value={workspace.active}
            onValueChange={(next) => {
              if (typeof next === 'string' && next !== workspace.active) {
                onSelect(next);
              }
            }}
          >
            <Menu.GroupLabel>{t('workspace.local')}</Menu.GroupLabel>
            <Menu.RadioItem value="local" closeOnClick data-t="ws-opt:local">
              <span aria-hidden className={`size-1.5 shrink-0 rounded-full ${localStatusDot(service)}`} />
              <span className="min-w-0 flex-1 truncate">{t('workspace.localService')}</span>
              {workspace.active !== 'local' ? (
                <Menu.Badge>{localStatus}</Menu.Badge>
              ) : null}
            </Menu.RadioItem>

            {hasRemoteServers ? (
              <>
                <Menu.Separator />
                <Menu.GroupLabel>{t('workspace.remoteNodes')}</Menu.GroupLabel>
                {workspace.servers.map((srv) => {
                  const offline = srv.online === false;
                  const dotClass = offline ? 'bg-muted-foreground/45' : 'bg-info';
                  return (
                    <Menu.RadioItem
                      key={srv.id}
                      value={srv.id}
                      closeOnClick
                      data-t={`ws-opt:${srv.id}`}
                    >
                      <span aria-hidden className={`size-1.5 shrink-0 rounded-full ${dotClass}`} />
                      <span className="min-w-0 flex-1 truncate">{srv.name}</span>
                      {offline ? (
                        <Menu.Badge>{t('workspace.offline')}</Menu.Badge>
                      ) : srv.latencyMs != null && workspace.active !== srv.id ? (
                        <Menu.Badge>{srv.latencyMs} ms</Menu.Badge>
                      ) : null}
                    </Menu.RadioItem>
                  );
                })}
              </>
            ) : null}
          </Menu.RadioGroup>

          <Menu.Separator />
          <Menu.Item data-t="ws-manage" onClick={onManage}>
            <PlusIcon />
            <span>{hasRemoteServers ? t('workspace.manageRemote') : t('workspace.connectRemote')}</span>
          </Menu.Item>
        </Menu.Content>
      </Menu>

      {isRemote ? (
        <>
          <span aria-hidden className="my-2 w-px shrink-0 bg-info/25 dark:bg-info/35" />
          <button
            type="button"
            data-t="switch-local"
            title={t('workspace.switchLocal')}
            aria-label={t('workspace.switchLocal')}
            className="flex w-7 shrink-0 cursor-pointer items-center justify-center rounded-r-[10px] text-info outline-none transition-[background-color,transform] duration-150 ease-[cubic-bezier(0.23,1,0.32,1)] hover:bg-info/[0.10] focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset active:scale-95 motion-reduce:transition-none"
            onClick={() => onSelect('local')}
          >
            <Undo2Icon className="size-3.5" strokeWidth={2} />
          </button>
        </>
      ) : null}
    </div>
  );
}
