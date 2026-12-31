/* Curated pixel sprite registry for core and mainstream Agent Harnesses.
 * Every character shares the same 12-column grid language so all routing poses,
 * Bayer boot/sleep rituals, and matrix transitions work identically across the cast. */
import { BAYER } from '@/components/panelui/toast/dither';
import type { Sprite } from './characters';

export interface PixelCell {
  x: number;
  y: number;
  /** Ordered 4×4 Bayer threshold in (0, 1). */
  bayer: number;
  /** Bottom-to-top warm-up wave blended with Bayer grain in (0, 1). */
  bootThreshold: number;
}

export const CURATED_SPRITES: Record<string, Sprite> = {
  claude: {
    c: '#d97757',
    ex: [3, 8],
    ey: 2,
    g: [
      '..########..',
      '..########..',
      '..########..',
      '############',
      '############',
      '..########..',
      '..########..',
      '..#.#..#.#..',
      '..#.#..#.#..',
    ],
  },
  codex: {
    c: '#7f94f5',
    ex: [3, 8],
    ey: 3,
    g: [
      '...###.##...',
      '..########..',
      '.##########.',
      '############',
      '############',
      '############',
      '.##########.',
      '..########..',
      '...##.###...',
    ],
  },
  pi: {
    c: '#e3ab3a',
    ex: [3, 8],
    ey: 1,
    g: [
      '############',
      '############',
      '############',
      '############',
      '..###..###..',
      '..###..###..',
      '..###..###..',
      '..###..####.',
      '..###..####.',
    ],
  },
  gemini: {
    c: '#45a8c9',
    ex: [4, 7],
    ey: 4,
    g: [
      '.....##.....',
      '.....##.....',
      '....####....',
      '..########..',
      '############',
      '############',
      '..########..',
      '....####....',
      '.....##.....',
      '.....##.....',
    ],
  },
  opencode: {
    c: 'var(--face-neutral)',
    ex: [3, 8],
    ey: 3,
    g: Array(9).fill('.##########.'),
  },
  copilot: {
    c: '#6e8fe8',
    ex: [3, 8],
    ey: 3,
    g: [
      '...######...',
      '..########..',
      '############',
      '############',
      '############',
      '############',
      '.##########.',
      '..########..',
      '..##....##..',
    ],
  },
  qwen: {
    c: '#7d78e6',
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
      '..########..',
      '....####....',
    ],
  },
  kimi: {
    c: '#5b8fd9',
    ex: [3, 8],
    ey: 3,
    g: [
      '....####....',
      '..########..',
      '.##########.',
      '.##########.',
      '############',
      '############',
      '.##########.',
      '..##.##.##..',
      '..#..##..#..',
    ],
  },
  aider: {
    c: '#5da684',
    ex: [3, 8],
    ey: 3,
    g: [
      '..########..',
      '.##########.',
      '.##########.',
      '############',
      '############',
      '############',
      '.##########.',
      '..###..###..',
      '..##....##..',
    ],
  },
  goose: {
    c: '#d69054',
    ex: [4, 7],
    ey: 2,
    g: [
      '...######...',
      '..########..',
      '..########..',
      '..########..',
      '.##########.',
      '############',
      '.##########.',
      '..########..',
      '...#....#...',
    ],
  },
  crush: {
    c: '#cc7496',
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
  cursor: {
    c: 'var(--face-neutral)',
    ex: [4, 7],
    ey: 4,
    g: [
      '.....##.....',
      '...######...',
      '..########..',
      '.##########.',
      '############',
      '############',
      '.##########.',
      '..########..',
      '....####....',
    ],
  },
  cline: {
    c: '#6b9ec2',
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
      '..########..',
      '...##..##...',
    ],
  },
  agy: {
    c: '#4f93e6',
    ex: [4, 7],
    ey: 2,
    g: [
      '....####....',
      '...######...',
      '..########..',
      '..########..',
      '.##########.',
      '.##########.',
      '.###....###.',
      '###......###',
      '##........##',
    ],
  },
  'kiro-crew': {
    c: '#a27be8',
    ex: [4, 7],
    ey: 2,
    g: [
      '...######...',
      '..########..',
      '.##########.',
      '.##########.',
      '.##########.',
      '.##########.',
      '.##########.',
      '.##########.',
      '.##..##..##.',
    ],
  },
  trae: {
    c: '#45bd86',
    ex: [4, 8],
    ey: 3,
    g: [
      '############',
      '############',
      '############',
      '############',
      '############',
      '############',
      '############',
      '..##########',
      '..##########',
    ],
  },
  zed: {
    c: '#5f7fd6',
    ex: [3, 8],
    ey: 1,
    g: [
      '############',
      '############',
      '############',
      '############',
      '.....#####..',
      '...#####....',
      '.#####......',
      '############',
      '############',
    ],
  },
  roo: {
    c: 'var(--face-neutral)',
    ex: [4, 7],
    ey: 4,
    g: [
      '..##....##..',
      '..##....##..',
      '..###..###..',
      '..########..',
      '..########..',
      '..########..',
      '...######...',
      '...######...',
      '....####....',
    ],
  },
  omp: {
    c: '#e0679a',
    ex: [3, 8],
    ey: 2,
    g: [
      '.....##.....',
      '############',
      '############',
      '############',
      '############',
      '..##....##..',
      '..##....##..',
      '..##....##..',
      '.###....###.',
    ],
  },
  freehand: {
    c: '#e58a4f',
    ex: [4, 7],
    ey: 3,
    g: [
      '..##.##.##..',
      '..##.##.##..',
      '..########..',
      '..########..',
      '############',
      '############',
      '..########..',
      '..########..',
      '...######...',
    ],
  },
};

const pathCache = new WeakMap<Sprite, string>();
const pixelCache = new WeakMap<Sprite, PixelCell[]>();

export function pathOfSprite(sprite: Sprite): string {
  const hit = pathCache.get(sprite);
  if (hit) return hit;
  const d = sprite.g
    .map((row, y) =>
      [...row.matchAll(/#+/g)]
        .map((m) => `M${m.index} ${y}h${m[0].length}v1.02h-${m[0].length}z`)
        .join(''),
    )
    .join('');
  pathCache.set(sprite, d);
  return d;
}

export function pixelsOfSprite(sprite: Sprite): PixelCell[] {
  const hit = pixelCache.get(sprite);
  if (hit) return hit;
  const h = sprite.g.length;
  const cells: PixelCell[] = [];
  for (let y = 0; y < h; y++) {
    const row = sprite.g[y] ?? '';
    for (let x = 0; x < row.length; x++) {
      if (row[x] !== '#') continue;
      const bayer = (BAYER[y % 4]![x % 4]! + 0.5) / 16;
      const fromBottom = (h - 1 - y) / Math.max(1, h - 1);
      cells.push({
        x,
        y,
        bayer,
        bootThreshold: fromBottom * 0.55 + bayer * 0.45,
      });
    }
  }
  pixelCache.set(sprite, cells);
  return cells;
}

export function canonicalFaceKey(id: string): string {
  return id.replace(/^agent-/, '').replace(/-cli$/, '').replace(/-code$/, '');
}

/** Curated brand color for an agent id, or `--face-neutral` if unknown. */
export function spriteColorOf(id: string): string {
  return CURATED_SPRITES[canonicalFaceKey(id)]?.c ?? 'var(--face-neutral)';
}

/** Resolve a canonical sprite color to a concrete CSS color usable on 2D canvas. */
export function resolveCanvasColor(spriteColor: string, hostEl: HTMLElement | null): string {
  if (!spriteColor.startsWith('var(')) return spriteColor;
  if (!hostEl || typeof getComputedStyle !== 'function') return '#666666';
  const name = spriteColor.slice(4, -1).trim();
  return getComputedStyle(hostEl).getPropertyValue(name).trim() || '#666666';
}
