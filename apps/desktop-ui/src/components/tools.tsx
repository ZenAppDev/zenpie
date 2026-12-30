/* What the tools page and its drawers share. */
import { useEffect, useRef, useState } from 'react';
import { prefersReducedMotion } from '@/components/panelui/toast/dither';
import { AgentPic } from '../art';
import { useI18n } from '../i18n';
import { useBootSleep } from '../motion';
import { spriteColorOf } from '../sprites';
import type { UiAgent } from '../types';

const RIPPLE_POINTS: [number, number][] = [
  [7.5, 1],
  [13.5, 3],
  [14.5, 7.5],
  [13.5, 12],
  [7.5, 14.5],
  [1.5, 12],
  [0.5, 7.5],
  [1.5, 3],
];

/** An agent's character as a switch. In dense tables `quiet` rests off-cells as a pixel dot until row/cell hover. */
export function AgentSwitch({
  agent,
  on,
  quiet = false,
  label,
  t,
  w = 24,
  onClick,
}: {
  agent: UiAgent;
  on: boolean;
  quiet?: boolean;
  label: string;
  t: string;
  w?: number;
  onClick: () => void;
}) {
  const [blink, setBlink] = useState(false);
  const [rippleKey, setRippleKey] = useState(0);
  const prevOnRef = useRef(on);
  const blinkTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const trans = useBootSleep(on, {
    durationBoot: 230,
    durationSleep: 170,
    onDone: (finalOn) => {
      if (!finalOn || prefersReducedMotion()) return;
      setBlink(true);
      if (blinkTimerRef.current) clearTimeout(blinkTimerRef.current);
      blinkTimerRef.current = setTimeout(() => setBlink(false), 120);
    },
  });

  useEffect(() => {
    const prev = prevOnRef.current;
    prevOnRef.current = on;
    if (!prev && on && !prefersReducedMotion()) {
      setRippleKey((k) => k + 1);
    }
  }, [on]);

  useEffect(() => {
    return () => {
      if (blinkTimerRef.current) clearTimeout(blinkTimerRef.current);
    };
  }, []);

  const ringColor = spriteColorOf(agent.canonicalId);

  return (
    <button
      type="button"
      role="switch"
      aria-checked={on}
      aria-label={label}
      title={label}
      data-t={t}
      className="matrix-cell relative grid h-10 w-full place-items-center rounded-lg hover:bg-accent/70"
      onClick={onClick}
    >
      {rippleKey > 0 ? (
        <svg
          key={rippleKey}
          viewBox="0 0 16 16"
          aria-hidden
          className="matrix-ripple-ring pixel-svg pointer-events-none absolute size-8"
        >
          {RIPPLE_POINTS.map(([cx, cy], i) => (
            <rect key={i} x={cx} y={cy} width={1.2} height={1.2} fill={ringColor} />
          ))}
        </svg>
      ) : null}
      {trans ? (
        <span className="matrix-sprite relative z-1">
          <AgentPic id={agent.canonicalId} icon={agent.icon} w={w} s="idle" transition={trans} />
        </span>
      ) : on ? (
        <span className="matrix-sprite relative z-1">
          <AgentPic id={agent.canonicalId} icon={agent.icon} w={w} s="idle" poke={blink ? 'blink' : null} />
        </span>
      ) : quiet ? (
        <>
          <span aria-hidden className="matrix-dot" />
          <span aria-hidden className="matrix-ghost pointer-events-none absolute">
            <AgentPic id={agent.canonicalId} icon={agent.icon} w={w} s="ghost" />
          </span>
        </>
      ) : (
        <span className="matrix-ghost-static">
          <AgentPic id={agent.canonicalId} icon={agent.icon} w={w} s="ghost" />
        </span>
      )}
    </button>
  );
}

/** All agents as switches with their names, many in little room. */
export function AgentGrid({
  agents,
  isOn,
  t,
  onToggle,
}: {
  agents: UiAgent[];
  isOn: (agent: UiAgent) => boolean;
  /** What the name for tests starts with. */
  t: string;
  onToggle: (agent: UiAgent) => void;
}) {
  return (
    <div className="grid grid-cols-[repeat(auto-fill,minmax(72px,1fr))] gap-1 py-1">
      {agents.map((a) => (
        <div key={a.id} className="min-w-0 text-center" title={a.name}>
          <AgentSwitch agent={a} on={isOn(a)} label={a.name} t={`${t}:${a.id}`} onClick={() => onToggle(a)} />
          <span
            className={`line-clamp-2 px-0.5 text-[12px] leading-[1.3] break-words ${isOn(a) ? '' : 'text-muted-foreground'}`}
          >
            {a.name}
          </span>
        </div>
      ))}
    </div>
  );
}

/** Characters side by side, and how many more there are. */
export function Faces({ agents, max, w = 22 }: { agents: UiAgent[]; max: number; w?: number }) {
  const { t } = useI18n();
  if (agents.length === 0) return null;
  const shown = agents.length > max ? agents.slice(0, max - 1) : agents;
  const rest = agents.length - shown.length;
  return (
    <span className="flex items-center gap-1" title={agents.map((a) => a.name).join(t('common.listSep'))}>
      {shown.map((a) => (
        <AgentPic key={a.id} id={a.canonicalId} icon={a.icon} w={w} />
      ))}
      {rest > 0 ? <span className="text-[12px] text-muted-foreground tabular-nums">+{rest}</span> : null}
    </span>
  );
}
