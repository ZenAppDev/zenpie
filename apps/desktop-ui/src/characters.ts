import { useEffect, useState } from 'react';

export interface Sprite {
  /** Colour of the body. */
  c: string;
  /** Columns of the two eyes, and the row they start in. */
  ex: number[];
  ey: number;
  /** Rows of twelve cells, `#` for a filled one. */
  g: string[];
}

const COLS = 12;
const CELL = 10;
const SIDE = COLS * CELL;
const PAINT_FALLBACK = '#8f979f';
const NEUTRAL = 'var(--face-neutral)';

/** Cohesive pixel-buddy bodies for third-party plugins whose icons are thin strokes, text, or multi-part marks. */
const BODIES: Omit<Sprite, 'c'>[] = [
  {
    ex: [3, 8],
    ey: 3,
    g: [
      '..########..',
      '.##########.',
      '############',
      '############',
      '############',
      '############',
      '.##########.',
      '..########..',
      '..##....##..',
    ],
  },
  {
    ex: [3, 8],
    ey: 3,
    g: [
      '....####....',
      '..########..',
      '.##########.',
      '############',
      '############',
      '############',
      '.##########.',
      '..###..###..',
      '..##....##..',
    ],
  },
  {
    ex: [3, 8],
    ey: 3,
    g: [
      '.##......##.',
      '.###....###.',
      '.##########.',
      '############',
      '############',
      '############',
      '.##########.',
      '..########..',
      '..##....##..',
    ],
  },
  {
    ex: [4, 7],
    ey: 3,
    g: [
      '...######...',
      '..########..',
      '.##########.',
      '############',
      '############',
      '############',
      '.##########.',
      '..########..',
      '...##..##...',
    ],
  },
  {
    ex: [3, 8],
    ey: 2,
    g: [
      '..########..',
      '.##########.',
      '.##########.',
      '############',
      '############',
      '.##########.',
      '..########..',
      '..#.#..#.#..',
      '..#.#..#.#..',
    ],
  },
  {
    ex: [4, 7],
    ey: 4,
    g: [
      '....####....',
      '...######...',
      '..########..',
      '.##########.',
      '############',
      '############',
      '.##########.',
      '..########..',
      '...######...',
    ],
  },
];
const COLOURS = ['#6f9f8a', '#b98a5e', '#8b86c9', '#c77f8c', '#5f9bb8', '#a59a52', '#9a7fb0', '#7f9a62'];

function numberOf(id: string): number {
  let n = 2166136261;
  for (const ch of id) n = Math.imul(n ^ ch.codePointAt(0)!, 16777619) >>> 0;
  return n;
}

function madeUp(id: string, colour: string | null): Sprite {
  const n = numberOf(id);
  return { ...BODIES[n % BODIES.length], c: colour ?? COLOURS[(n >>> 8) % COLOURS.length] };
}

function paint(svg: string): Promise<Uint8ClampedArray> {
  let cleaned = svg
    .replace(/<title>.*?<\/title>/is, '')
    .replace(/\bcurrentColor\b/gi, PAINT_FALLBACK)
    .replace(
      /<svg\b([^>]*)>/i,
      (_, rest: string) =>
        `<svg ${rest.replace(/\s(?:width|height|style)\s*=\s*(?:"[^"]*"|'[^']*')/gi, '')} width="${SIDE}" height="${SIDE}" color="${PAINT_FALLBACK}">`,
    );
  if (!/\bxmlns\s*=/i.test(cleaned)) {
    cleaned = cleaned.replace(/<svg\b/i, '<svg xmlns="http://www.w3.org/2000/svg"');
  }
  return new Promise((resolve, reject) => {
    const image = new Image();
    image.onerror = () => reject(new Error('not an image'));
    image.onload = () => {
      const canvas = document.createElement('canvas');
      canvas.width = canvas.height = SIDE;
      const at = canvas.getContext('2d', { willReadFrequently: true })!;
      at.drawImage(image, 0, 0, SIDE, SIDE);
      resolve(at.getImageData(0, 0, SIDE, SIDE).data);
    };
    image.src = `data:image/svg+xml;charset=utf-8,${encodeURIComponent(cleaned)}`;
  });
}

/** Everything the outside does not reach, so that a drawn outline counts as a filled shape. */
function shapeOf(data: Uint8ClampedArray): boolean[] {
  const inside = new Array<boolean>(SIDE * SIDE).fill(true);
  const queue: number[] = [];
  const reach = (x: number, y: number) => {
    const i = y * SIDE + x;
    if (x < 0 || y < 0 || x >= SIDE || y >= SIDE || !inside[i] || data[i * 4 + 3] > 90) return;
    inside[i] = false;
    queue.push(i);
  };
  for (let i = 0; i < SIDE; i++) {
    reach(i, 0);
    reach(i, SIDE - 1);
    reach(0, i);
    reach(SIDE - 1, i);
  }
  while (queue.length > 0) {
    const i = queue.pop()!;
    const [x, y] = [i % SIDE, Math.floor(i / SIDE)];
    reach(x - 1, y);
    reach(x + 1, y);
    reach(x, y - 1);
    reach(x, y + 1);
  }
  return inside;
}

/** The colour that stands out, not the one that covers most. `null` for black, white and grey. */
function colourOf(data: Uint8ClampedArray): string | null {
  const bins = new Map<number, number[]>();
  for (let i = 0; i < data.length; i += 16) {
    if (data[i + 3] < 200) continue;
    const key = ((data[i] >> 5) << 6) | ((data[i + 1] >> 5) << 3) | (data[i + 2] >> 5);
    const bin = bins.get(key) ?? [0, 0, 0, 0];
    bins.set(key, [bin[0] + 1, bin[1] + data[i], bin[2] + data[i + 1], bin[3] + data[i + 2]]);
  }
  let best: number[] | null = null;
  let most = 0;
  for (const [n, ...sums] of bins.values()) {
    const rgb = sums.map((s) => s / n);
    const spread = (Math.max(...rgb) - Math.min(...rgb)) / 255;
    if (spread < 0.16 || Math.max(...rgb) < 70) continue;
    if (n * spread > most) {
      most = n * spread;
      best = rgb;
    }
  }
  return best && calm(best);
}

/** Brings a brand's colour into the range of the hand-drawn characters, by how bright and strong it looks. */
function calm(rgb: number[]): string {
  return `oklch(from rgb(${rgb.map(Math.round).join(' ')}) clamp(0.58, l, 0.78) min(c, 0.14) h)`;
}

function gridOf(inside: boolean[]): string[] {
  const at = inside.flatMap((is, i) => (is ? [i] : []));
  if (at.length === 0) return [];
  const xs = at.map((i) => i % SIDE);
  const [left, right] = [xs.reduce((a, b) => Math.min(a, b)), xs.reduce((a, b) => Math.max(a, b)) + 1];
  const [top, bottom] = [Math.floor(at[0] / SIDE), Math.floor(at[at.length - 1] / SIDE) + 1];
  const wide = (right - left) / COLS;
  const rows = Math.min(COLS, Math.round((bottom - top) / wide));
  const high = (bottom - top) / rows;
  const filled = (row: number, col: number) => {
    let hits = 0;
    for (let a = 0; a < 5; a++) {
      for (let b = 0; b < 5; b++) {
        const y = Math.floor(top + (row + (a + 0.5) / 5) * high);
        const x = Math.floor(left + (col + (b + 0.5) / 5) * wide);
        if (inside[y * SIDE + x]) hits++;
      }
    }
    return hits > 12;
  };
  return Array.from({ length: rows }, (_, row) => Array.from({ length: COLS }, (_, col) => (filled(row, col) ? '#' : '.')).join(''));
}

/** Whether all filled cells hang together. */
function isWhole(g: string[]): boolean {
  const cells = new Set(g.flatMap((line, y) => [...line].flatMap((ch, x) => (ch === '#' ? [y * COLS + x] : []))));
  const total = cells.size;
  const queue = [...cells].slice(0, 1);
  cells.delete(queue[0]);
  let seen = 0;
  while (queue.length > 0) {
    const i = queue.pop()!;
    seen++;
    for (const next of [i - COLS, i + COLS, i % COLS > 0 ? i - 1 : -1, i % COLS < COLS - 1 ? i + 1 : -1]) {
      if (cells.delete(next)) queue.push(next);
    }
  }
  return total > 0 && seen === total;
}

/** Where a face fits: the eyes and what lies between and around them is filled. */
function faceOf(g: string[]): Pick<Sprite, 'ex' | 'ey'> | null {
  const want = g.length * 0.32;
  let best: { ex: number[]; ey: number; off: number } | null = null;
  for (let y = 1; y + 2 < g.length; y++) {
    for (const x of [3, 4]) {
      const far = COLS - 1 - x;
      if (![y - 1, y, y + 1, y + 2].every((row) => g[row].slice(x - 1, far + 2) === '#'.repeat(far - x + 3))) continue;
      const off = Math.abs(y - want) + (x - 3) * 0.5;
      if (!best || off < best.off) best = { ex: [x, far], ey: y, off };
    }
  }
  return best && { ex: best.ex, ey: best.ey };
}

async function spriteOf(id: string, svg: string | null): Promise<Sprite> {
  if (!svg) return madeUp(id, null);
  try {
    const data = await paint(svg);
    const colour = colourOf(data);
    const g = gridOf(shapeOf(data));
    const filled = g.join('').replaceAll('.', '').length / (g.length * COLS);
    const face = g.length >= 7 && g.length <= 11 && filled >= 0.42 && filled < 0.9 && isWhole(g) ? faceOf(g) : null;
    return face ? { ...face, g, c: colour ?? NEUTRAL } : madeUp(id, colour);
  } catch {
    return madeUp(id, null);
  }
}

const made = new Map<string, Sprite>();

/** The character made for an agent, or `null` for the moment it takes. Skipped when it has one of its own. */
export function useSprite(id: string, svg: string | null, skip: boolean): Sprite | null {
  const key = `${id}|${svg ? numberOf(svg) : 0}`;
  const [, redraw] = useState(0);
  useEffect(() => {
    if (skip || made.has(key)) return;
    let gone = false;
    void spriteOf(id, svg).then((sprite) => {
      made.set(key, sprite);
      if (!gone) redraw((n) => n + 1);
    });
    return () => {
      gone = true;
    };
  }, [id, svg, key, skip]);
  return made.get(key) ?? null;
}
