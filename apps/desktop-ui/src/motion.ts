/* Zero-idle-CPU pixel heartbeat, pre-sampled CSS linear() springs, and Bayer row ripple. */
import { useEffect, useRef, useState } from 'react';
import { BAYER, prefersReducedMotion } from '@/components/panelui/toast/dither';
import type { AgentPhase } from './types';

export interface BootTransition {
  dir: 'boot' | 'sleep';
  /** 0 = completely off (outline), 1 = completely on (solid fill). */
  p: number;
}

interface SpringSpec {
  easing: string;
  durationMs: number;
}

function solveSpringLinear(stiffness: number, damping: number, mass = 1, samples = 36): SpringSpec {
  const w0 = Math.sqrt(stiffness / mass);
  const z = damping / (2 * Math.sqrt(stiffness * mass));
  const pos = (t: number) => {
    if (t <= 0) return 0;
    if (z < 1 - 1e-5) {
      const wd = w0 * Math.sqrt(1 - z * z);
      return 1 + Math.exp(-z * w0 * t) * (-Math.cos(wd * t) - ((z * w0) / wd) * Math.sin(wd * t));
    }
    return 1 - Math.exp(-w0 * t) * (1 + w0 * t);
  };
  const dt = 1 / 240;
  let endT = 0.14;
  for (let t = dt; t <= 1.2; t += dt) {
    if (Math.abs(1 - pos(t)) > 0.002) endT = t;
  }
  const sec = Math.min(0.9, Math.max(0.14, endT + dt));
  const pts: number[] = [];
  for (let i = 0; i < samples; i++) {
    pts.push(i === 0 ? 0 : i === samples - 1 ? 1 : +pos((i / (samples - 1)) * sec).toFixed(4));
  }
  return { easing: `linear(${pts.join(', ')})`, durationMs: Math.round(sec * 1000) };
}

const SUPPORTS_LINEAR = (() => {
  try {
    return typeof CSS !== 'undefined' && typeof CSS.supports === 'function' && CSS.supports('animation-timing-function', 'linear(0, 1)');
  } catch {
    return false;
  }
})();

const FALLBACK_EASE = 'cubic-bezier(0.22, 1, 0.36, 1)';
const WAKE_SPRING = solveSpringLinear(430, 27, 0.92);
const POKE_SPRING = solveSpringLinear(400, 24, 0.92);

const activeAnims = new WeakMap<Element, Animation>();

function playImpulse(el: Element | null, keyframes: Keyframe[], duration: number, easing?: string) {
  if (!el || prefersReducedMotion() || typeof el.animate !== 'function') return;
  const prev = activeAnims.get(el);
  if (prev) {
    try {
      prev.cancel();
    } catch {
      /* ignore */
    }
  }
  const anim = el.animate(keyframes, {
    duration,
    easing: SUPPORTS_LINEAR && easing ? easing : FALLBACK_EASE,
    fill: 'none',
  });
  activeAnims.set(el, anim);
  void anim.finished.then(
    () => {
      if (activeAnims.get(el) === anim) activeAnims.delete(el);
    },
    () => {
      if (activeAnims.get(el) === anim) activeAnims.delete(el);
    },
  );
}

export function impulseBootFinish(el: Element | null) {
  playImpulse(
    el,
    [
      { transform: 'translateY(1px) scale(1.05, 0.94)', offset: 0 },
      { transform: 'translateY(-2.4px) scale(0.97, 1.04)', offset: 0.36 },
      { transform: 'translateY(0px) scale(1, 1)', offset: 1 },
    ],
    Math.min(310, WAKE_SPRING.durationMs),
    WAKE_SPRING.easing,
  );
}

export function impulseSleepSettle(el: Element | null) {
  playImpulse(
    el,
    [
      { transform: 'translateY(0px) scale(1, 1)', offset: 0 },
      { transform: 'translateY(1.4px) scale(1.03, 0.95)', offset: 0.5 },
      { transform: 'translateY(0px) scale(1, 1)', offset: 1 },
    ],
    220,
    FALLBACK_EASE,
  );
}

export function impulseFail(el: Element | null) {
  playImpulse(
    el,
    [
      { transform: 'translateX(0px)' },
      { transform: 'translateX(-3px)' },
      { transform: 'translateX(2.5px)' },
      { transform: 'translateX(-1.5px)' },
      { transform: 'translateX(0px)' },
    ],
    185,
    'ease-out',
  );
}

export function impulseComplete(el: Element | null) {
  playImpulse(
    el,
    [
      { transform: 'translateY(0px) scale(1, 1)', offset: 0 },
      { transform: 'translateY(-2.2px) scale(0.97, 1.04)', offset: 0.35 },
      { transform: 'translateY(0px) scale(1, 1)', offset: 1 },
    ],
    280,
    WAKE_SPRING.easing,
  );
}

export function impulsePoke(el: Element | null) {
  playImpulse(
    el,
    [
      { transform: 'translateY(0px) scale(1, 1)', offset: 0 },
      { transform: 'translateY(1px) scale(1.07, 0.91)', offset: 0.22 },
      { transform: 'translateY(-2.6px) scale(0.96, 1.05)', offset: 0.54 },
      { transform: 'translateY(0px) scale(1, 1)', offset: 1 },
    ],
    290,
    POKE_SPRING.easing,
  );
}

const TICK_MS = 135;
const listeners = new Set<() => void>();
let sharedTick = 0;
let sharedTimer: ReturnType<typeof setInterval> | null = null;

function syncSharedHeartbeat() {
  const shouldRun = listeners.size > 0 && !prefersReducedMotion();
  if (shouldRun && sharedTimer === null) {
    sharedTimer = setInterval(() => {
      sharedTick = (sharedTick + 1) % 24;
      for (const fn of listeners) fn();
    }, TICK_MS);
  } else if (!shouldRun && sharedTimer !== null) {
    clearInterval(sharedTimer);
    sharedTimer = null;
  }
}

export const ANIMATED_PHASES: ReadonlySet<AgentPhase> = new Set([
  'routing',
  'thinking',
  'tool',
  'answering',
  'completed',
]);

/** Subscribes to the shared 135ms pixel heartbeat only while `active` is true. */
export function usePixelTick(active: boolean): number {
  const [tick, setTick] = useState(0);
  useEffect(() => {
    if (!active || prefersReducedMotion()) return;
    const onTick = () => setTick(sharedTick);
    listeners.add(onTick);
    syncSharedHeartbeat();
    return () => {
      listeners.delete(onTick);
      syncSharedHeartbeat();
    };
  }, [active]);
  return active ? tick : 0;
}

export function useBootSleep(
  on: boolean,
  opts: {
    durationBoot?: number;
    durationSleep?: number;
    onWakePeak?: () => void;
    onDone?: (finalOn: boolean) => void;
  } = {},
): BootTransition | null {
  const durationBoot = opts.durationBoot ?? 560;
  const durationSleep = opts.durationSleep ?? 470;
  const [trans, setTrans] = useState<BootTransition | null>(null);
  const prevOnRef = useRef(on);
  const currentPRef = useRef(on ? 1 : 0);
  const callbacksRef = useRef(opts);

  useEffect(() => {
    callbacksRef.current = opts;
  });

  useEffect(() => {
    if (prevOnRef.current === on) return;
    prevOnRef.current = on;

    if (prefersReducedMotion()) {
      currentPRef.current = on ? 1 : 0;
      const raf = requestAnimationFrame(() => {
        setTrans(null);
        callbacksRef.current.onDone?.(on);
      });
      return () => cancelAnimationFrame(raf);
    }

    const startP = currentPRef.current;
    const endP = on ? 1 : 0;
    const dir: 'boot' | 'sleep' = on ? 'boot' : 'sleep';
    const fullDur = on ? durationBoot : durationSleep;
    const dur = Math.max(120, Math.round(fullDur * Math.max(0.25, Math.abs(endP - startP))));
    const t0 = performance.now();
    let raf = 0;
    let peaked = false;

    const step = (now: number) => {
      const raw = Math.min(1, (now - t0) / dur);
      const eased = raw < 0.5 ? 2 * raw * raw : 1 - Math.pow(-2 * raw + 2, 2) / 2;
      const p = startP + (endP - startP) * eased;
      currentPRef.current = p;
      setTrans({ dir, p });

      if (dir === 'boot' && !peaked && p >= 0.72) {
        peaked = true;
        callbacksRef.current.onWakePeak?.();
      }

      if (raw < 1) {
        raf = requestAnimationFrame(step);
      } else {
        currentPRef.current = endP;
        setTrans(null);
        callbacksRef.current.onDone?.(on);
      }
    };

    raf = requestAnimationFrame(step);
    return () => cancelAnimationFrame(raf);
  }, [on, durationBoot, durationSleep]);

  return trans;
}

const DWELL_MS = 800;
const DWELL_PHASES: ReadonlySet<AgentPhase> = new Set(['routing', 'thinking', 'tool', 'answering']);

export function useDwellPhase(target: AgentPhase): AgentPhase {
  const [shown, setShown] = useState<AgentPhase>(target);
  const shownSinceRef = useRef(0);
  const shownRef = useRef<AgentPhase>(target);

  useEffect(() => {
    if (target === shownRef.current) return;
    // Urgent / definitive states apply immediately; transient active phases hold >= 800ms before switching to another active phase or idle.
    const immediate =
      target === 'off' ||
      target === 'failed' ||
      target === 'completed' ||
      !DWELL_PHASES.has(shownRef.current) ||
      prefersReducedMotion();

    const elapsed = performance.now() - shownSinceRef.current;
    const wait = immediate ? 0 : Math.max(0, DWELL_MS - elapsed);

    if (wait === 0) {
      shownRef.current = target;
      shownSinceRef.current = performance.now();
      setShown(target);
      return;
    }

    const timer = setTimeout(() => {
      shownRef.current = target;
      shownSinceRef.current = performance.now();
      setShown(target);
    }, wait);
    return () => clearTimeout(timer);
  }, [target]);

  return shown;
}

export function drawRowDitherRipple(
  canvas: HTMLCanvasElement,
  color: string,
  dir: 'boot' | 'sleep',
  isDark: boolean,
): () => void {
  if (prefersReducedMotion()) return () => {};
  const ctx = canvas.getContext('2d');
  if (!ctx) return () => {};

  const ratio = window.devicePixelRatio || 1;
  const width = canvas.clientWidth;
  const height = canvas.clientHeight;
  if (width <= 0 || height <= 0) return () => {};

  canvas.width = Math.round(width * ratio);
  canvas.height = Math.round(height * ratio);

  const maxAlpha = isDark ? 0.2 : 0.16;
  const duration = dir === 'boot' ? 560 : 420;
  const band = Math.max(92, width * 0.26);
  const dot = 2;
  const t0 = performance.now();
  let raf = 0;

  const step = (now: number) => {
    const rawT = Math.min(1, (now - t0) / duration);
    const easeT = 1 - Math.pow(1 - rawT, 3);
    ctx.setTransform(ratio, 0, 0, ratio, 0, 0);
    ctx.clearRect(0, 0, width, height);

    if (rawT >= 1) return;

    const head = dir === 'boot' ? 24 + easeT * (width + band) : width - easeT * (width + band);
    const env = Math.sin(rawT * Math.PI);
    ctx.fillStyle = color;
    ctx.globalAlpha = maxAlpha * (0.35 + 0.65 * env);

    const minX = Math.max(0, Math.floor((dir === 'boot' ? head - band : head) / dot) * dot);
    const maxX = Math.min(width, Math.ceil((dir === 'boot' ? head : head + band) / dot) * dot);

    for (let x = minX; x < maxX; x += dot) {
      const dist = dir === 'boot' ? (head - x) / band : (x - head) / band;
      if (dist < 0 || dist > 1) continue;
      const bell = dist < 0.25 ? dist / 0.25 : 1 - (dist - 0.25) / 0.75;
      const tone = bell * 0.85;
      const bx = (x / dot) & 3;
      for (let y = 0; y < height; y += dot) {
        const by = (y / dot) & 3;
        if (tone * 16 > BAYER[by]![bx]! + 0.5) {
          ctx.fillRect(x, y, dot, dot);
        }
      }
    }

    raf = requestAnimationFrame(step);
  };

  raf = requestAnimationFrame(step);
  return () => {
    cancelAnimationFrame(raf);
    ctx.setTransform(ratio, 0, 0, ratio, 0, 0);
    ctx.clearRect(0, 0, width, height);
  };
}
