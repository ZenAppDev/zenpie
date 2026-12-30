import { useEffect, useRef, useState, type ReactNode } from 'react';
import anthropic from '@lobehub/icons-static-svg/icons/anthropic.svg?raw';
import claude from '@lobehub/icons-static-svg/icons/claude-color.svg?raw';
import deepseek from '@lobehub/icons-static-svg/icons/deepseek-color.svg?raw';
import gemini from '@lobehub/icons-static-svg/icons/gemini-color.svg?raw';
import kimi from '@lobehub/icons-static-svg/icons/kimi.svg?raw';
import minimax from '@lobehub/icons-static-svg/icons/minimax-color.svg?raw';
import ollama from '@lobehub/icons-static-svg/icons/ollama.svg?raw';
import openai from '@lobehub/icons-static-svg/icons/openai.svg?raw';
import openrouter from '@lobehub/icons-static-svg/icons/openrouter.svg?raw';
import qwen from '@lobehub/icons-static-svg/icons/qwen-color.svg?raw';
import zhipu from '@lobehub/icons-static-svg/icons/zhipu-color.svg?raw';
import zenmux from '@lobehub/icons-static-svg/icons/zenmux.svg?raw';
import { GlobeIcon, LayersIcon } from 'lucide-react';
import { useI18n } from './i18n';
import zenpie from './logo.svg?raw';
import { useSprite, type Sprite } from './characters';
import {
  ANIMATED_PHASES,
  impulseComplete,
  impulseFail,
  impulsePoke,
  usePixelTick,
  type BootTransition,
} from './motion';
import { canonicalFaceKey, CURATED_SPRITES, pathOfSprite, pixelsOfSprite } from './sprites';
import type { AgentPhase } from './types';

export type FacePose = AgentPhase | 'ghost';
export type PokeKind = 'blink' | 'spark' | 'glance';

const POKE_CYCLE: PokeKind[] = ['blink', 'spark', 'glance'];

/** An agent as a character: curated in sprites.ts, or built from its plugin icon and calm fallback body. */
export function AgentPic({
  id,
  icon,
  w,
  s = 'idle',
  stage = false,
  transition = null,
  poke = null,
  pokeable = false,
}: {
  id: string;
  icon: string | null;
  w: number;
  s?: FacePose;
  /** Uses a dedicated non-overlapping viewBox for routing/boot props (AgentsPage & AgentDrawer). */
  stage?: boolean;
  /** Active Bayer boot / sleep transition (null when settled). */
  transition?: BootTransition | null;
  /** Forced brief expression (e.g. matrix blink on enable). */
  poke?: PokeKind | null;
  /** Allows clicking the mascot in idle state for a gentle 1-shot reaction. */
  pokeable?: boolean;
}) {
  const { t } = useI18n();
  const face = canonicalFaceKey(id);
  const drawn = CURATED_SPRITES[face];
  const mark = icon ?? BUILTIN_MARKS.find((m) => m.keywords.some((kw) => face.includes(kw)))?.svg ?? null;
  const made = useSprite(face, mark, drawn !== undefined);
  const sprite = drawn ?? made;
  const rigRef = useRef<HTMLSpanElement>(null);
  const [localPoke, setLocalPoke] = useState<PokeKind | null>(null);
  const pokeIndexRef = useRef(0);
  const pokeTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const prevPoseRef = useRef<FacePose>(s);

  const animated = stage && !transition && s !== 'ghost' && ANIMATED_PHASES.has(s);
  const tick = usePixelTick(animated);

  useEffect(() => {
    const prev = prevPoseRef.current;
    prevPoseRef.current = s;
    if (!stage || prev === s) return;
    if (s === 'failed') impulseFail(rigRef.current);
    else if (s === 'completed') impulseComplete(rigRef.current);
  }, [s, stage]);

  useEffect(() => {
    return () => {
      if (pokeTimerRef.current) clearTimeout(pokeTimerRef.current);
    };
  }, []);

  if (!sprite) return <span aria-hidden className="inline-block shrink-0" style={{ width: w, height: w }} />;

  const activePoke = poke ?? localPoke;
  const canPoke = pokeable && s === 'idle' && !transition;

  const handlePoke = () => {
    if (!canPoke) return;
    const kind = POKE_CYCLE[pokeIndexRef.current % POKE_CYCLE.length]!;
    pokeIndexRef.current += 1;
    setLocalPoke(kind);
    impulsePoke(rigRef.current);
    if (pokeTimerRef.current) clearTimeout(pokeTimerRef.current);
    pokeTimerRef.current = setTimeout(() => setLocalPoke(null), kind === 'blink' ? 220 : 520);
  };

  const svg = (
    <Face
      sprite={sprite}
      w={w}
      s={s}
      stage={stage}
      tick={tick}
      transition={transition}
      poke={activePoke}
    />
  );

  if (canPoke) {
    return (
      <button
        type="button"
        aria-label={t('art.mascotPokeAria')}
        className="mascot-rig inline-flex shrink-0 cursor-pointer items-center justify-center rounded-md border-0 bg-transparent p-0"
        onClick={(e) => {
          e.stopPropagation();
          handlePoke();
        }}
      >
        <span ref={rigRef} className="mascot-rig inline-flex items-center justify-center">
          {svg}
        </span>
      </button>
    );
  }

  return (
    <span ref={rigRef} className="mascot-rig inline-flex shrink-0 items-center justify-center">
      {svg}
    </span>
  );
}

function Face({
  sprite: sp,
  w,
  s,
  stage,
  tick,
  transition,
  poke,
}: {
  sprite: Sprite;
  w: number;
  s: FacePose;
  stage: boolean;
  tick: number;
  transition: BootTransition | null;
  poke: PokeKind | null;
}) {
  const d = pathOfSprite(sp);
  const h = sp.g.length;
  const y = sp.ey;
  const [ex0, ex1] = sp.ex as [number, number];

  if (s === 'ghost') {
    return (
      <svg
        viewBox={`0 0 12 ${h}`}
        width={w}
        height={(w * h) / 12}
        aria-hidden
        className="pixel-svg block shrink-0"
      >
        <path className="face-ghost-path" d={d} fill="var(--face-ghost)" />
      </svg>
    );
  }

  const off = !transition && s === 'off';
  const eyeFill = off
    ? 'var(--face-off-eye)'
    : sp.c === 'var(--face-neutral)'
      ? 'var(--face-neutral-eye)'
      : '#1c1512';

  const R = (x: number, yy: number, ww: number, hh: number, k: string, fill?: string, opacity?: number) => (
    <rect key={k} x={x} y={yy} width={ww} height={hh} fill={fill} opacity={opacity} />
  );
  const eyes2 = (dx: number, dy: number, ww: number, hh: number) => [
    R(ex0 + dx, y + dy, ww, hh, 'e0'),
    R(ex1 + dx, y + dy, ww, hh, 'e1'),
  ];

  let bodyNode: ReactNode = null;
  let eyeNode: ReactNode = null;
  let propNode: ReactNode = null;
  let bodyDy = 0;

  if (transition) {
    const p = Math.max(0, Math.min(1, transition.p));
    const isBoot = transition.dir === 'boot';
    const strokeOp = Math.max(0, 1 - p * 1.15);
    const steps = stage ? 8 : 4;
    const quantized = Math.round(p * steps) / steps;
    const cells = pixelsOfSprite(sp);
    let litPath = '';
    for (const px of cells) {
      const thresh = stage ? px.bootThreshold : px.bayer;
      if (quantized > thresh) {
        litPath += `M${px.x} ${px.y}h1.02v1.02h-1.02z`;
      }
    }

    bodyNode = (
      <>
        <path d={d} fill="var(--face-off-fill)" />
        {strokeOp > 0.04 ? (
          <path d={d} fill="none" stroke="var(--face-off-stroke)" strokeWidth={0.85} opacity={strokeOp} />
        ) : null}
        {litPath ? <path d={litPath} fill={sp.c} /> : null}
      </>
    );

    const curEyeFill = p < 0.35 ? 'var(--face-off-eye)' : eyeFill;
    if (isBoot) {
      const bootEyes =
        p < 0.32
          ? eyes2(-0.5, 1, 2, 0.75)
          : p < 0.62
            ? eyes2(0, 0.8, 1, 1.1)
            : stage && p >= 0.8 && p < 0.91
              ? eyes2(-0.3, 1.0, 1.6, 0.7)
              : eyes2(0, 0, 1, 2);
      eyeNode = <g fill={curEyeFill}>{bootEyes}</g>;
      if (stage && p >= 0.72 && p < 0.98) {
        const op = p < 0.86 ? 0.95 : 0.45;
        propNode = (
          <g>
            {R(13.8, -1.6, 1, 2.6, 'gl0', sp.c, op)}
            {R(13.0, -0.8, 2.6, 1, 'gl1', sp.c, op)}
          </g>
        );
      }
    } else {
      const sleepEyes = p > 0.68 ? eyes2(0, 0.8, 1, 1.1) : eyes2(-0.5, 1, 2, 0.75);
      if (p <= 0.68 && p > 0.2) bodyDy = 0.6;
      eyeNode = <g fill={curEyeFill}>{sleepEyes}</g>;
      if (stage && p < 0.75 && p > 0.12) {
        const lift = (0.75 - p) * 2.4;
        const zOp = Math.min(0.85, p * 1.4);
        propNode = (
          <g fill="var(--muted-foreground)" opacity={zOp}>
            {R(13.0, 0.2 - lift, 2.4, 0.7, 'z0')}
            {R(13.8, 0.9 - lift, 0.8, 0.7, 'z1')}
            {R(13.0, 1.6 - lift, 2.4, 0.7, 'z2')}
          </g>
        );
      }
    }
  } else {
    bodyNode = (
      <>
        {off ? <path d={d} fill="none" stroke="var(--face-off-stroke)" strokeWidth={0.85} /> : null}
        <path d={d} fill={off ? 'var(--face-off-fill)' : sp.c} />
      </>
    );

    const step4 = tick % 4;
    const step2 = tick % 2;

    if (off) {
      eyeNode = <g fill={eyeFill}>{eyes2(-0.5, 1, 2, 0.75)}</g>;
    } else if (poke === 'blink') {
      eyeNode = <g fill={eyeFill}>{eyes2(-0.4, 1, 1.8, 0.75)}</g>;
    } else if (poke === 'glance') {
      eyeNode = <g fill={eyeFill}>{eyes2(0.8, -0.2, 1, 2)}</g>;
    } else if (poke === 'spark') {
      eyeNode = (
        <g fill={eyeFill}>
          {R(ex0 - 0.5, y + 0.4, 2, 0.7, 'h0')}
          {R(ex0, y - 0.2, 1, 0.7, 'h1')}
          {R(ex1 - 0.5, y + 0.4, 2, 0.7, 'h2')}
          {R(ex1, y - 0.2, 1, 0.7, 'h3')}
        </g>
      );
      if (stage) {
        propNode = (
          <g fill="var(--foreground)" opacity={0.9}>
            {R(5.5, -2.5, 1, 1, 'sp0')}
            {R(4.5, -1.5, 3, 1, 'sp1')}
            {R(5.5, -0.5, 1, 1, 'sp2')}
          </g>
        );
      }
    } else {
      switch (s) {
        case 'idle':
          eyeNode = <g fill={eyeFill}>{eyes2(0, 0, 1, 2)}</g>;
          break;
        case 'routing': {
          const scanDx = [0.8, 1.0, 0.2, 1.0][step4]!;
          eyeNode = <g fill={eyeFill}>{eyes2(scanDx, 0, 1, 2)}</g>;
          if (stage) {
            propNode = (
              <g fill="var(--foreground)">
                {R(13.2, y + 0.6, 1, 1, 'r0', undefined, step4 === 0 ? 1 : 0.22)}
                {R(14.8, y + 0.6, 1, 1, 'r1', undefined, step4 === 1 ? 1 : 0.22)}
                {R(16.4, y + 0.6, 1, 1, 'r2', undefined, step4 === 2 ? 1 : 0.22)}
              </g>
            );
          }
          break;
        }
        case 'thinking': {
          const eyeDy = step4 === 2 ? -0.9 : -0.6;
          eyeNode = <g fill={eyeFill}>{eyes2(0.6, eyeDy, 1, 1.5)}</g>;
          if (stage) {
            const lift = step4 === 2 ? -0.4 : 0;
            propNode = (
              <g fill="var(--foreground)">
                {R(12.8, 1.2, 1, 1, 't0', undefined, step4 === 3 ? 0.25 : 0.95)}
                {R(14.1, -0.4 + lift, 1.3, 1.3, 't1', undefined, step4 >= 1 ? (step4 === 3 ? 0.55 : 0.95) : 0.2)}
                {R(15.6, -2.1 + lift, 1.6, 1.6, 't2', undefined, step4 >= 2 ? 1 : 0.15)}
              </g>
            );
          }
          break;
        }
        case 'tool': {
          eyeNode = <g fill={eyeFill}>{eyes2(0.9, 0.7, 1, 1.4)}</g>;
          bodyDy = step2 === 1 ? 0.45 : 0;
          if (stage) {
            propNode =
              step4 === 0 || step4 === 2 ? (
                <g fill="var(--foreground)">
                  {R(13.8, y + 0.2, 1, 1, 'g0', undefined, 0.95)}
                  {R(12.8, y + 1.2, 3, 1, 'g1', undefined, 0.95)}
                  {R(13.8, y + 2.2, 1, 1, 'g2', undefined, 0.95)}
                </g>
              ) : (
                <g fill="var(--foreground)">
                  {R(12.8, y + 0.2, 1, 1, 'g3', undefined, 0.9)}
                  {R(14.8, y + 0.2, 1, 1, 'g4', undefined, 0.9)}
                  {R(13.8, y + 1.2, 1, 1, 'g5', undefined, 1)}
                  {R(12.8, y + 2.2, 1, 1, 'g6', undefined, 0.9)}
                  {R(14.8, y + 2.2, 1, 1, 'g7', undefined, 0.9)}
                </g>
              );
          }
          break;
        }
        case 'answering': {
          const mouthH = step2 === 0 ? 1.1 : 0.55;
          const mouthY = step2 === 0 ? y + 1.8 : y + 2.1;
          eyeNode = (
            <g fill={eyeFill}>
              {eyes2(0, -0.4, 1, 1.6)}
              {R(5, mouthY, 2, mouthH, 'm')}
            </g>
          );
          if (stage) {
            const w1 = [3.4, 2.0, 3.8, 2.5][step4]!;
            const w2 = [2.0, 3.6, 1.8, 3.1][step4]!;
            propNode = (
              <g fill="var(--foreground)">
                {R(13.2, y - 0.1, w1, 0.9, 'a0', undefined, 0.92)}
                {R(13.2, y + 1.5, w2, 0.9, 'a1', undefined, 0.65)}
              </g>
            );
          }
          break;
        }
        case 'completed': {
          eyeNode = (
            <g fill={eyeFill}>
              {R(ex0 - 0.5, y + 0.5, 2, 0.7, 'c0')}
              {R(ex0, y - 0.1, 1, 0.7, 'c1')}
              {R(ex1 - 0.5, y + 0.5, 2, 0.7, 'c2')}
              {R(ex1, y - 0.1, 1, 0.7, 'c3')}
            </g>
          );
          if (stage) {
            const spOp = step2 === 0 ? 0.95 : 0.45;
            propNode = (
              <g fill="var(--success)" opacity={spOp}>
                {R(14.2, -1.6, 1, 2.6, 'cs0')}
                {R(13.4, -0.8, 2.6, 1, 'cs1')}
              </g>
            );
          }
          break;
        }
        case 'failed': {
          const xEye = (cx: number, tag: string) => [
            R(cx - 0.6, y - 0.2, 0.8, 0.8, `${tag}0`),
            R(cx + 0.8, y - 0.2, 0.8, 0.8, `${tag}1`),
            R(cx + 0.1, y + 0.5, 0.8, 0.8, `${tag}2`),
            R(cx - 0.6, y + 1.2, 0.8, 0.8, `${tag}3`),
            R(cx + 0.8, y + 1.2, 0.8, 0.8, `${tag}4`),
          ];
          eyeNode = (
            <g fill={eyeFill}>
              {xEye(ex0, 'x0')}
              {xEye(ex1, 'x1')}
            </g>
          );
          if (stage) {
            propNode = (
              <g fill="var(--destructive)" opacity={0.9}>
                {R(14.2, y - 0.8, 1, 2.2, 'f0')}
                {R(14.2, y + 2.0, 1, 1.0, 'f1')}
              </g>
            );
          }
          break;
        }
        default:
          eyeNode = <g fill={eyeFill}>{eyes2(0, 0, 1, 2)}</g>;
      }
    }
  }

  if (!stage) {
    return (
      <svg
        viewBox={`0 0 12 ${h}`}
        width={w}
        height={(w * h) / 12}
        aria-hidden
        className="pixel-svg block shrink-0"
      >
        {bodyNode}
        {eyeNode}
      </svg>
    );
  }

  // Dedicated 18×13.5 stage viewBox: body sits in 0..12, routing/boot props sit in 12.8..17.5 or y: -2.5..0
  const vbW = 18;
  const vbH = 13.5;
  const stageW = Math.round((w * vbW) / 12);
  const stageH = Math.round((stageW * vbH) / vbW);
  const bodyTransform = bodyDy !== 0 ? `translate(0 ${bodyDy.toFixed(2)})` : undefined;

  return (
    <svg
      viewBox={`-0.5 -2.8 ${vbW} ${vbH}`}
      width={stageW}
      height={stageH}
      aria-hidden
      className="pixel-svg block shrink-0"
    >
      <g transform={bodyTransform}>
        {bodyNode}
        {eyeNode}
      </g>
      {propNode}
    </svg>
  );
}

const BUILTIN_MARKS: { keywords: string[]; svg: string }[] = [
  { keywords: ['claude', 'sonnet', 'opus', 'haiku'], svg: claude },
  { keywords: ['anthropic'], svg: anthropic },
  { keywords: ['deepseek'], svg: deepseek },
  { keywords: ['gemini', 'google'], svg: gemini },
  { keywords: ['kimi', 'moonshot'], svg: kimi },
  { keywords: ['minimax', 'abab'], svg: minimax },
  { keywords: ['ollama'], svg: ollama },
  { keywords: ['openai', 'gpt', 'codex', 'o1', 'o3', 'o4'], svg: openai },
  { keywords: ['openrouter'], svg: openrouter },
  { keywords: ['qwen', 'dashscope', 'alibaba', 'bailian', '百炼', '通义'], svg: qwen },
  { keywords: ['zhipu', 'glm', 'bigmodel', '智谱'], svg: zhipu },
  { keywords: ['zenmux'], svg: zenmux },
  { keywords: ['zenpie'], svg: zenpie },
];

function isMonochromeSvg(raw: string): boolean {
  if (/currentColor/i.test(raw)) return true;
  if (/<(?:linearGradient|radialGradient)\b/i.test(raw)) return false;
  const attrValues: string[] = [];
  for (const m of raw.matchAll(/(?:fill|stroke|stop-color)\s*=\s*["']([^"']+)["']/gi)) {
    attrValues.push(m[1]!);
  }
  for (const m of raw.matchAll(/(?:^|[;\s"])(?:fill|stroke|stop-color)\s*:\s*([^;"']+)/gi)) {
    attrValues.push(m[1]!);
  }
  if (attrValues.length === 0) return true;
  return attrValues.every((rawVal) => {
    const value = rawVal.trim().toLowerCase();
    return (
      value === '' ||
      value === 'none' ||
      value === 'transparent' ||
      value === 'currentcolor' ||
      value === 'black' ||
      /^#(?:0{3}|0{6}|111|111111|18181b|222|222222)$/.test(value)
    );
  });
}

function svgDataUri(raw: string, w: number): string {
  let cleaned = raw
    .replace(/<title>.*?<\/title>/is, '')
    .replace(/<script[\s\S]*?<\/script>/gi, '')
    .replace(/\bcurrentColor\b/gi, '#18181b')
    .replace(/\bwidth\s*=\s*["']1em["']/gi, `width="${w}"`)
    .replace(/\bheight\s*=\s*["']1em["']/gi, `height="${w}"`);
  if (!/\bxmlns\s*=/i.test(cleaned)) {
    cleaned = cleaned.replace(/<svg\b/i, '<svg xmlns="http://www.w3.org/2000/svg"');
  }
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(cleaned)}`;
}

function SvgMark({ svg, w }: { svg: string; w: number }) {
  const mono = isMonochromeSvg(svg);
  return (
    <img
      src={svgDataUri(svg, w)}
      alt=""
      aria-hidden
      draggable={false}
      className={mono ? 'block shrink-0 object-contain dark:invert' : 'block shrink-0 object-contain'}
      style={{ width: w, height: w }}
    />
  );
}

export function BrandLogo({
  hint,
  icon,
  w = 16,
  marks,
  globeFallback,
}: {
  hint: string;
  icon?: string | null;
  w?: number;
  marks?: Record<string, string>;
  globeFallback?: boolean;
}) {
  const lower = hint.trim().toLowerCase();
  if (lower === 'group') {
    return <LayersIcon width={w} height={w} strokeWidth={1.7} className="shrink-0" />;
  }
  if (globeFallback) {
    return <GlobeIcon width={w} height={w} strokeWidth={1.7} className="shrink-0 text-muted-foreground" />;
  }
  if (icon) {
    return <SvgMark svg={icon} w={w} />;
  }

  if (marks && lower) {
    const exact = marks[lower];
    if (exact) {
      return <SvgMark svg={exact} w={w} />;
    }
  }

  for (const item of BUILTIN_MARKS) {
    if (item.keywords.some((kw) => lower.includes(kw))) {
      return <SvgMark svg={item.svg} w={w} />;
    }
  }

  if (marks && lower) {
    let bestKw = '';
    let bestSvg: string | null = null;
    for (const [kw, svg] of Object.entries(marks)) {
      const lowKw = kw.toLowerCase();
      if (lowKw && lower.includes(lowKw) && lowKw.length > bestKw.length) {
        bestKw = lowKw;
        bestSvg = svg;
      }
    }
    if (bestSvg) {
      return <SvgMark svg={bestSvg} w={w} />;
    }
  }

  const letter = (hint.trim().charAt(0) || '?').toUpperCase();
  return (
    <span
      aria-hidden
      className="grid shrink-0 place-items-center rounded-lg bg-secondary font-semibold text-foreground"
      style={{ width: w, height: w, fontSize: Math.max(11, Math.round(w * 0.46)) }}
    >
      {letter}
    </span>
  );
}
