import { useEffect, useState } from 'react';
import {
  CheckIcon,
  CopyIcon,
  EyeIcon,
  PlayIcon,
  RefreshCwIcon,
  RotateCwIcon,
  SquareIcon,
  TriangleAlertIcon,
} from 'lucide-react';
import { Button } from '@/components/panelui/button';
import { Checkbox } from '@/components/panelui/checkbox';
import { BrandLogo } from '../art';
import {
  editSources,
  issueName,
  launchRequest,
  pendingSources,
  problemNoticeTone,
  sessionSources,
  toggleSource,
  type AssistantKind,
  type AssistantSnapshot,
  type SessionSource,
} from '../assistants';
import { useDraft } from '../hooks';
import { useI18n } from '../i18n';
import type { UiInstalledPlugin } from '../types';
import { Waiting } from './Dither';
import { Frame } from './PluginGate';
import { Facts, Notice } from './shared';
import { useAssistant } from './use-assistants';

const note = 'text-[13px] leading-5 text-muted-foreground';

function Pairing({ code, hide, hasTopNotice }: { code: string; hide: () => void; hasTopNotice: boolean }) {
  const { t } = useI18n();
  const [copy, setCopy] = useState<'ok' | 'failed' | null>(null);
  const copyCode = async () => {
    try {
      await navigator.clipboard.writeText(code);
      setCopy('ok');
    } catch {
      setCopy('failed');
    }
  };
  return (
    <div className="grid min-w-0 gap-2">
      <code data-t="assistant-code" className="select-all break-all rounded-lg bg-muted px-3 py-2 text-[13px]">
        {code}
      </code>
      <div className="flex flex-wrap items-center gap-2">
        <Button variant="outline" size="sm" onClick={() => void copyCode()}>
          {copy === 'ok' ? <CheckIcon /> : <CopyIcon />}
          {t(copy === 'ok' ? 'assistants.copied' : 'assistants.copy')}
        </Button>
        <Button variant="ghost" size="sm" data-t="assistant-hide" onClick={hide}>
          {t('common.hide')}
        </Button>
      </div>
      <p className={note}>{t('assistants.secret')}</p>
      {copy === 'failed' ? (
        hasTopNotice ? (
          <p role="alert" className="text-[13px] leading-5 text-destructive">
            {t('assistants.issue.copyFailed')}
          </p>
        ) : (
          <Notice tone="danger">{t('assistants.issue.copyFailed')}</Notice>
        )
      ) : null}
    </div>
  );
}

function SourcePicker({
  sources,
  change,
  locked,
}: {
  sources: SessionSource[];
  change: (value: SessionSource[]) => void;
  locked: boolean;
}) {
  const { t } = useI18n();
  return (
    <fieldset className="min-w-0">
      <legend className="font-medium">{t('assistants.sources')}</legend>
      <p className={note + ' mt-1'}>{t('assistants.sessionHint')}</p>
      <div className="mt-2 grid grid-cols-2 gap-x-4">
        {sessionSources.map((source) => (
          <label key={source} className="inline-flex min-h-9 cursor-pointer items-center gap-2">
            <Checkbox
              checked={sources.includes(source)}
              disabled={locked}
              data-t={'sessions-source-' + source}
              onCheckedChange={() => change(toggleSource(sources, source))}
            />
            {t(`assistants.agent.${source}`)}
          </label>
        ))}
      </div>
    </fieldset>
  );
}

interface Props {
  plugin: UiInstalledPlugin;
  kind: AssistantKind;
  marks: Record<string, string>;
  open: boolean;
  onGoTools: () => void;
}

export function PluginCompanionDrawer({ plugin, kind, marks, open, onGoTools }: Props) {
  const { t } = useI18n();
  const { snapshot, busy, failure, send, pairing, hidePairing, setFailure } = useAssistant(kind, open);
  const [edit, setEdit] = useState<ReturnType<typeof editSources> | null>(null);
  const [trusted, setTrusted] = useState<string | null>(null);
  const state = snapshot?.[kind];
  const browser = kind === 'browser';
  const draft = !browser && snapshot ? pendingSources(snapshot, edit) : null;
  const sources = draft ?? snapshot?.sessions.sources ?? [];
  const approval = state?.digest ? state.digest + '/' + state.pid : null;
  const approved = browser || (!!approval && trusted === approval);
  const request = snapshot && launchRequest(snapshot, kind, sources);
  const settle = useDraft(open && draft !== null);
  const problem = failure ?? state?.issue ?? state?.last;
  const problemIssue = problem ? issueName(problem) : null;
  const retry = () => void send({ action: 'status' });

  // A rapid reopen can reuse the same drawer during its exit animation.
  useEffect(() => () => {
    setTrusted(null);
    setEdit(null);
  }, [open, approval]);

  const run = async (stop: boolean) => {
    const next = stop
      ? state?.pid && { action: 'stop' as const, kind, pid: state.pid }
      : approved && request;
    if (!next) return;
    if (await send(next)) {
      settle();
      setEdit(null);
      setTrusted(null);
    }
  };

  const actions = state && (
    <>
      <Button size="sm" variant="ghost" data-t="companion-tools" onClick={onGoTools}>
        {t('assistants.assign')}
      </Button>
      <div className="flex items-center gap-2">
        {state.running ? (
          <Button
            size="sm"
            variant="outline"
            data-t={kind + '-stop'}
            disabled={!!busy}
            loading={busy === 'stop'}
            onClick={() => void run(true)}
          >
            <SquareIcon />
            {t('assistants.stop')}
          </Button>
        ) : null}
        {!state.issue ? (
          <Button
            size="sm"
            variant={state.running ? 'secondary' : 'default'}
            data-t={kind + (state.running ? '-restart' : '-start')}
            disabled={!!busy || !request || !approved}
            loading={busy === 'start' || busy === 'restart'}
            onClick={() => void run(false)}
          >
            {state.running ? <RotateCwIcon /> : <PlayIcon />}
            {t(state.running ? 'assistants.restart' : 'assistants.start')}
          </Button>
        ) : null}
      </div>
    </>
  );

  return (
    <Frame
      pic={<BrandLogo hint={plugin.name} icon={plugin.icon} marks={marks} w={30} />}
      title={t(browser ? 'assistants.browser' : 'assistants.sessions')}
      sub={`${plugin.name} v${plugin.version}`}
      foot={actions}
    >
      {problemIssue ? (
        <Notice
          tone={problemNoticeTone(problemIssue)}
          action={
            <Button variant="secondary" size="sm" disabled={!!busy} loading={busy === 'status'} onClick={retry}>
              <RefreshCwIcon />
              {t('assistants.refresh')}
            </Button>
          }
        >
          {t(`assistants.issue.${problemIssue}`)}
        </Notice>
      ) : null}

      {!state && !failure ? <Waiting label={t('common.loading')} /> : null}
      {state && snapshot ? (
        <section data-t={'assistant-' + kind} className="min-w-0">
          {state.issue === 'bridgeMissing' ? (
            <div className="my-3 grid gap-1 text-[13px]">
              <span className="text-muted-foreground">{t('assistants.browserPath')}</span>
              <code className="select-text break-all">{snapshot.browser.installPath}</code>
            </div>
          ) : null}
          {!state.issue && !browser ? (
            <SourcePicker
              sources={sources}
              locked={!!busy}
              change={(next) => {
                setEdit(editSources(snapshot, next));
                setTrusted(null);
                setFailure(null);
              }}
            />
          ) : null}
          {!state.issue && browser ? (
            <div className="grid gap-3">
              <p className={note}>{t('assistants.browserHint')}</p>
              {state.running && state.pid ? (
                pairing?.pid === state.pid ? (
                  <Pairing code={pairing.code} hide={hidePairing} hasTopNotice={problemIssue !== null} />
                ) : (
                  <Button
                    variant="outline"
                    size="sm"
                    className="justify-self-start"
                    data-t="browser-pair"
                    disabled={!!busy}
                    loading={busy === 'pair'}
                    onClick={() => {
                      if (state.pid) void send({ action: 'pair', kind: 'browser', pid: state.pid });
                    }}
                  >
                    <EyeIcon />
                    {t('assistants.pair')}
                  </Button>
                )
              ) : null}
            </div>
          ) : null}

          <ProcessFacts state={state} />
          {state.running ? <p className={note}>{t('assistants.lifetime')}</p> : null}
          {!browser && !state.issue ? (
            <>
              {draft && state.running ? <p className={note}>{t('assistants.changed')}</p> : null}
              {problemIssue ? (
                <p className="my-2 flex items-start gap-2 text-[13px] leading-5 text-muted-foreground">
                  <TriangleAlertIcon aria-hidden="true" className="mt-0.5 size-4 shrink-0 text-warning" />
                  <span>{t('assistants.scriptRisk')}</span>
                </p>
              ) : (
                <Notice tone="warn">{t('assistants.scriptRisk')}</Notice>
              )}
              <label className="flex cursor-pointer items-start gap-2 py-1 text-[13px] leading-5">
                <Checkbox
                  className="mt-0.5"
                  data-t="sessions-trust"
                  disabled={!!busy}
                  checked={approved}
                  onCheckedChange={(value) => setTrusted(value ? approval : null)}
                />
                {t(state.running ? 'assistants.trustRestart' : 'assistants.trust', {
                  version: state.version ?? plugin.version,
                })}
              </label>
            </>
          ) : null}
        </section>
      ) : null}
    </Frame>
  );
}

function ProcessFacts({ state }: { state: AssistantSnapshot[AssistantKind] }) {
  const { t } = useI18n();
  const status = state.running ? 'assistants.running' : state.issue ? 'assistants.unavailable' : 'assistants.stopped';
  return (
    <Facts items={[
      {
        label: t('assistants.status'),
        value: <span className={state.running ? 'text-success' : undefined}>{t(status)}</span>,
      },
      { label: t('assistants.port'), value: state.port ?? '—' },
      { label: t('assistants.pid'), value: state.pid ?? '—' },
    ]} />
  );
}
