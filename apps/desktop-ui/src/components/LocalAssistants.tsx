import { useState } from 'react';
import {
  CheckIcon,
  CopyIcon,
  EyeIcon,
  GlobeIcon,
  MessagesSquareIcon,
  PlayIcon,
  RefreshCwIcon,
  RotateCwIcon,
  SquareIcon,
} from 'lucide-react';
import { Badge } from '@/components/panelui/badge';
import { Button } from '@/components/panelui/button';
import { Checkbox } from '@/components/panelui/checkbox';
import {
  editSources,
  issueName,
  launchRequest,
  pendingSources,
  sessionSources,
  toggleSource,
  type AssistantKind,
  type AssistantSnapshot,
  type SessionSource,
} from '../assistants';
import { useI18n } from '../i18n';
import { useAssistants } from './use-assistants';

type Controls = ReturnType<typeof useAssistants>;
const note = 'text-[13px] leading-5 text-muted-foreground';

function Problem({ code }: { code: string }) {
  const { t } = useI18n();
  return (
    <p role="alert" className="text-[13px] leading-5 text-destructive">
      {t(`assistants.issue.${issueName(code)}`)}
    </p>
  );
}

function Pairing({ code, hide }: { code: string; hide: () => void }) {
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
    <div className="grid gap-2">
      <p className={note}>{t('assistants.secret')}</p>
      <div className="flex flex-wrap items-center gap-2">
        <code
          data-t="assistant-code"
          className="min-w-40 flex-1 select-all break-all rounded-md bg-muted px-3 py-2 text-xs"
        >
          {code}
        </code>
        <Button variant="outline" size="sm" onClick={() => void copyCode()}>
          {copy === 'ok' ? <CheckIcon /> : <CopyIcon />}
          {t(copy === 'ok' ? 'assistants.copied' : 'assistants.copy')}
        </Button>
        <Button variant="ghost" size="sm" data-t="assistant-hide" onClick={hide}>
          {t('assistants.hide')}
        </Button>
      </div>
      {copy === 'failed' ? <Problem code="copyFailed" /> : null}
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
    <fieldset className="min-w-0 text-sm">
      <legend className="mb-1.5 font-medium">{t('assistants.sources')}</legend>
      <div className="flex flex-wrap gap-x-5 gap-y-1">
        {sessionSources.map((source) => (
          <label key={source} className="inline-flex min-h-7 cursor-pointer items-center gap-2">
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

function AssistantRow({
  kind,
  snapshot,
  controls,
}: {
  kind: AssistantKind;
  snapshot: AssistantSnapshot;
  controls: Controls;
}) {
  const { t } = useI18n();
  const { busy, send, pairing, hidePairing, setFailure } = controls;
  const state = snapshot[kind];
  const browser = kind === 'browser';
  const [edit, setEdit] = useState<ReturnType<typeof editSources> | null>(null);
  const [trusted, setTrusted] = useState<string | null>(null);
  const approval = state.digest ? state.digest + '/' + state.pid : null;
  const approved = browser || (!!approval && trusted === approval);
  const draft = pendingSources(snapshot, edit);
  const sources = draft ?? snapshot.sessions.sources ?? [];
  const request = launchRequest(snapshot, kind, sources);
  const updating = busy && busy.action !== 'status' && busy.kind === kind;
  const status = state.running ? 'assistants.running' : state.issue ? 'assistants.unavailable' : 'assistants.stopped';
  const Icon = browser ? GlobeIcon : MessagesSquareIcon;
  const run = async (stop = false) => {
    const next = stop
      ? state.pid && { action: 'stop' as const, kind, pid: state.pid }
      : approved && request;
    if (!next) return;
    const result = await send(next);
    if (result && !browser) {
      setEdit(stop ? editSources(result, sources) : null);
      setTrusted(null);
    }
  };
  const actions = (
    <div className="flex flex-wrap items-center gap-2">
      {state.running ? (
        <Button size="sm" variant="outline" disabled={!!busy} data-t={kind + '-stop'} onClick={() => void run(true)}>
          <SquareIcon />
          {t('assistants.stop')}
        </Button>
      ) : null}
      <Button
        size="sm"
        disabled={!!busy || !request || !approved}
        variant={state.running ? 'secondary' : 'default'}
        data-t={kind + (state.running ? '-restart' : '-start')}
        onClick={() => void run()}
      >
        {state.running ? <RotateCwIcon /> : <PlayIcon />}
        {t(updating ? 'assistants.working' : state.running ? 'assistants.restart' : 'assistants.start')}
      </Button>
    </div>
  );
  return (
    <section className="grid min-w-0 gap-3 border-b py-5" data-t={'assistant-' + kind}>
      <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
        <h3 className="flex items-center gap-2 text-base font-semibold">
          <Icon className="size-4.5" />
          {t(browser ? 'assistants.browser' : 'assistants.sessions')}
        </h3>
        <Badge size="sm" dot variant={state.running ? 'success' : 'secondary'}>
          {t(status)}
        </Badge>
        <div className="ml-auto flex flex-wrap gap-x-4 text-xs text-muted-foreground tabular-nums">
          <span>
            {browser ? 'tools-browser' : 'tools-sessions'} {state.version}
          </span>
          {state.port && <span>{t('assistants.port', { port: state.port })}</span>}
          {state.pid && <span>{t('assistants.pid', { pid: state.pid })}</span>}
        </div>
      </div>
      {state.issue || state.last ? <Problem code={state.issue ?? state.last!} /> : null}
      {state.issue === 'bridgeMissing' ? (
        <div className="grid gap-1 text-xs text-muted-foreground">
          <span>{t('assistants.browserPath')}</span>
          <code className="select-text break-all">{snapshot.browser.installPath}</code>
        </div>
      ) : null}
      {browser ? (
        <>
          <div className="flex flex-wrap items-center justify-between gap-3">
            {!state.issue && !state.running ? <p className={note}>{t('assistants.browserHint')}</p> : null}
            {state.running && !pairing ? (
              <Button
                size="sm"
                variant="outline"
                data-t="browser-pair"
                disabled={!!busy}
                onClick={() => {
                  if (state.pid) void send({ action: 'pair', kind: 'browser', pid: state.pid });
                }}
              >
                <EyeIcon />
                {t('assistants.pair')}
              </Button>
            ) : null}
            {!state.issue || state.running ? <div className="ml-auto">{actions}</div> : null}
          </div>
          {state.running && pairing && pairing.pid === state.pid ? (
            <Pairing code={pairing.code} hide={hidePairing} />
          ) : null}
        </>
      ) : !state.issue ? (
        <>
          <p className={note}>{t('assistants.sessionHint')}</p>
          <SourcePicker
            sources={sources}
            locked={!!busy}
            change={(value) => {
              setEdit(editSources(snapshot, value));
              setFailure(null);
            }}
          />
          <div className="mt-1 flex flex-wrap items-center justify-between gap-3 border-t pt-4">
            <label className="flex min-w-48 flex-1 cursor-pointer items-start gap-2 text-[13px] leading-5">
              <Checkbox
                className="mt-0.5"
                data-t="sessions-trust"
                disabled={!!busy}
                checked={approved}
                onCheckedChange={(value) => setTrusted(value ? approval : null)}
              />
              <span>
                {t('assistants.trust')}{' '}
                <code className="text-xs text-muted-foreground" title={state.digest ?? ''}>
                  {state.digest?.slice(0, 12)}
                </code>
              </span>
            </label>
            {actions}
          </div>
          {draft && state.running ? <p className={note}>{t('assistants.changed')}</p> : null}
        </>
      ) : state.running ? (
        actions
      ) : null}
    </section>
  );
}

export function LocalAssistants() {
  const { t } = useI18n();
  const controls = useAssistants();
  const { snapshot, busy, send, failure } = controls;
  return (
    <div className="mx-auto grid max-w-4xl pt-5">
      <div className="flex items-center justify-between gap-4">
        <h2 className="text-lg font-semibold">{t('assistants.title')}</h2>
        <Button
          variant="ghost"
          size="sm"
          disabled={!!busy}
          data-t="assistants-refresh"
          onClick={() => void send({ action: 'status' })}
        >
          <RefreshCwIcon />
          {t('assistants.refresh')}
        </Button>
      </div>
      <p className={note + ' mt-1 border-b pb-4'}>{t('assistants.subtitle')}</p>
      {failure ? (
        <div className="mt-3">
          <Problem code={failure} />
        </div>
      ) : null}
      {snapshot ? (
        <>
          <AssistantRow kind="browser" snapshot={snapshot} controls={controls} />
          <AssistantRow kind="sessions" snapshot={snapshot} controls={controls} />
        </>
      ) : !failure ? (
        <p className={note + ' pt-5'}>{t('assistants.loading')}</p>
      ) : null}
    </div>
  );
}
