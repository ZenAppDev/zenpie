import { useEffect, useState } from 'react';
import { ChevronRightIcon } from 'lucide-react';
import { bridge } from '../bridge';
import { formatCount } from '../format';
import { useI18n, type PlainMessageKey } from '../i18n';
import { browserImageSource, inspectionGroups, estimatedTokens, type InspectionItem } from '../trace-inspection';
import type { UiTraceInspection } from '../types';
import { Waiting } from './Dither';

const labels: Record<string, PlainMessageKey> = {
  answer: 'live.content.answer', arguments: 'live.content.arguments', results: 'live.content.results',
  chat: 'live.content.chat', tools: 'live.content.tools', files: 'live.content.files',
  skills: 'live.content.skills', memory: 'live.content.memory', system: 'live.content.system',
  upstream: 'live.content.upstream', user: 'live.content.user', assistant: 'live.content.answer',
  call: 'live.content.arguments', result: 'live.content.results', tool: 'live.content.tools',
};

function TraceImage({ requestId, piece }: { requestId: string; piece: InspectionItem['pieces'][number] }) {
  const { t } = useI18n();
  const [src, setSrc] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [missing, setMissing] = useState(false);
  const format = piece.text === 'image' ? '' : ' · ' + piece.text;
  if (!/^[a-f0-9]{32}$/.test(piece.name)) {
    return <p className="py-2 text-muted-foreground">{t('live.content.image')}{format}</p>;
  }
  async function toggle() {
    if (src) {
      setSrc(null);
      return;
    }
    setLoading(true);
    try {
      const result = await bridge.inspectTrace(requestId, piece.name);
      const source = browserImageSource(result, piece.name);
      setSrc(source);
      setMissing(!source);
    } catch {
      setMissing(true);
    } finally {
      setLoading(false);
    }
  }
  return (
    <div className="py-2">
      <button
        type="button"
        className="rounded px-2 py-1 font-medium text-info enabled:hover:bg-accent"
        data-t="browser-image-toggle"
        aria-expanded={Boolean(src)}
        disabled={loading}
        onClick={toggle}
      >
        {loading ? t('live.content.loading') : src ? t('live.browser.close') : t('live.browser.open')}{format}
      </button>
      <span className="ml-2 text-muted-foreground">
        {missing && !loading ? t('live.browser.expired') : t('live.browser.retention')}
      </span>
      {src ? (
        <img
          data-t="browser-image-preview"
          className="mt-2 max-w-full rounded border"
          src={src}
          alt={t('live.browser.image')}
          onError={() => { setSrc(null); setMissing(true); }}
        />
      ) : null}
    </div>
  );
}

function ContentRow({ requestId, item, kind, initial, counted }: {
  requestId: string; item: InspectionItem; kind: string; initial: boolean; counted: boolean;
}) {
  const { t, locale } = useI18n();
  const [open, setOpen] = useState(initial);
  const title = item.tag === 'turn' ? t('live.content.turn', { n: item.name }) : item.name;
  const hasText = item.pieces.length > 0;
  const singleAnswer = kind === 'answer' && !title && hasText;
  const tokens = item.tokens ?? estimatedTokens(item.pieces);
  const images = item.pieces.filter((piece) => piece.role === 'image').length;
  const label = (key: string) => Object.hasOwn(labels, key) ? t(labels[key]) : key;
  return (
    <div className="min-w-0">
      <button
        type="button"
        className={singleAnswer ? 'hidden' : 'flex w-full items-center gap-2 rounded px-2 py-1.5 text-left enabled:hover:bg-accent/50'}
        aria-expanded={hasText ? open : undefined}
        disabled={!hasText}
        onClick={() => setOpen(!open)}
      >
        <ChevronRightIcon className={`size-3.5 shrink-0 text-muted-foreground ${open && hasText ? 'rotate-90' : ''} ${hasText ? '' : 'invisible'}`} />
        <span className="min-w-0 flex-1 truncate" title={title}>{title || label(kind)}</span>
        {item.tag && item.tag !== 'turn' && item.tag !== item.name && label(item.tag) !== label(kind) ? (
          <span className="max-w-1/3 truncate text-muted-foreground">{label(item.tag)}</span>
        ) : null}
        {item.count > 1 ? <span className="text-muted-foreground">×{item.count}</span> : null}
        {images > 0 ? <span className="text-muted-foreground">{t('live.content.images', { n: images })}</span> : null}
        {tokens == null && images ? null : (
          <span className="shrink-0 font-mono tabular-nums">
            {tokens == null ? '—' : (!counted || item.tokens == null ? '≈ ' : '') + formatCount(tokens, locale)}
          </span>
        )}
      </button>
      {(singleAnswer || open) && hasText ? (
        <div className="selectable mb-2 max-h-60 divide-y overflow-y-auto rounded-md border bg-background px-3">
          {item.pieces.map((piece, i) => piece.role === 'image' ? (
            <TraceImage key={piece.name || i} requestId={requestId} piece={piece} />
          ) : (
            <div key={i} className="py-2">
              {label(piece.role) !== label(kind) || (piece.name && piece.name !== title) ? (
                <div className="mb-1 flex items-center gap-2 text-[12px] font-medium text-muted-foreground">
                  <span>{label(piece.role)}</span>
                  {piece.name && piece.name !== title ? <span className="break-all font-mono">{piece.name}</span> : null}
                </div>
              ) : null}
              <pre className="font-mono text-[12px] leading-relaxed whitespace-pre-wrap [overflow-wrap:anywhere]">{piece.text}</pre>
            </div>
          ))}
        </div>
      ) : null}
    </div>
  );
}

export function TraceInspection({ requestId, live, capture }: { requestId: string; live: boolean; capture: boolean }) {
  const { t, locale } = useI18n();
  const [data, setData] = useState<UiTraceInspection | null>(null);
  const [failed, setFailed] = useState(false);
  const [retry, setRetry] = useState(0);
  const [selected, setSelected] = useState<string | null>(null);
  useEffect(() => {
    let gone = false;
    let timer: number | undefined;
    async function load() {
      try {
        const result = await bridge.inspectTrace(requestId);
        if (!gone) {
          setData(capture ? result : { ...result, sections: [] });
          setFailed(false);
        }
      } catch {
        if (!gone) setFailed(true);
      } finally {
        if (!gone && live) timer = window.setTimeout(load, 1000);
      }
    }
    void load();
    return () => { gone = true; window.clearTimeout(timer); };
  }, [requestId, live, retry, capture]);

  if (failed) {
    return (
      <button type="button" className="text-muted-foreground hover:text-foreground" onClick={() => setRetry((n) => n + 1)}>
        {t('live.content.retry')}
      </button>
    );
  }
  if (!data) return <Waiting label={t('live.content.loading')} />;
  const groups = inspectionGroups(capture ? data : { ...data, sections: [] });
  const counted = Boolean(data.context?.counted);
  const current = groups.find((g) => g.kind === selected) ?? groups[0];
  return (
    <section data-t="trace-content" className="space-y-2 border-t pt-3 text-[12.5px]">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h4 className="font-semibold">{t('live.content.title')}</h4>
        <span className="text-[12px] text-muted-foreground">
          {data.context?.counted ? t('live.content.calibrated') : t('live.content.estimate')}
        </span>
      </div>
      {current ? (
        <>
          <div className="flex flex-wrap gap-1">
            {groups.map((group) => {
              const tokens = group.tokens ?? estimatedTokens(group.items.flatMap((item) => item.pieces));
              return (
                <button
                  key={group.kind}
                  type="button"
                  data-t={`trace-group:${group.kind}`}
                  aria-pressed={current === group}
                  onClick={() => setSelected(group.kind)}
                  className="inline-flex items-center gap-1.5 rounded-md border border-transparent px-2 py-1 text-muted-foreground hover:bg-accent aria-pressed:border-border aria-pressed:bg-background aria-pressed:text-foreground"
                >
                  {Object.hasOwn(labels, group.kind) ? t(labels[group.kind]) : group.kind}
                  {tokens == null ? null : (
                    <span className="font-mono tabular-nums">
                      {!counted || group.tokens == null ? '≈ ' : ''}{formatCount(tokens, locale)}
                    </span>
                  )}
                </button>
              );
            })}
          </div>
          <div key={current.kind} className="divide-y">
            {current.items.map((item, index) => (
              <ContentRow key={JSON.stringify([item.name, item.tag])} requestId={requestId} item={item} kind={current.kind} counted={counted} initial={index === 0} />
            ))}
          </div>
        </>
      ) : null}
      {!capture || !current?.items.some((i) => i.pieces.length) ? (
        <p className="text-muted-foreground">
          {!capture ? t('live.content.disabled') : live && !current ? t('live.content.pending') : t('live.content.unavailable')}
        </p>
      ) : null}
    </section>
  );
}
