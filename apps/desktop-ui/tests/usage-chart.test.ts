import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { buildChartSlots, summaryForRange } from '../src/usage-chart.ts';
import type { UiUsagePoint, UiUsageSummary } from '../src/types.ts';

const now = new Date(2027, 0, 2, 12, 30);
function point(daysAgo: number): UiUsagePoint {
  return {
    bucketStartMs: new Date(2027, 0, 2 - daysAgo).getTime(),
    requests: 1, errorRequests: 0, inputTokens: 10_000, outputTokens: 500,
    cacheReadTokens: 6_000, totalTokens: 10_500, billedCostUsd: 0.01,
  };
}

describe('usage timeline', () => {
  for (const days of [7, 30] as const) {
    it(`ends at today even when the last ${days} days have gaps`, () => {
      const slots = buildChartSlots([point(2), point(days - 1)], `${days}d`, 'zh-CN', now);
      assert.equal(slots.length, days);
      assert.equal(slots[0].point?.requests, 1);
      assert.equal(slots.at(-1)?.label, '1/2');
      assert.equal(slots.at(-1)?.point, null);
      assert.equal(slots.at(-2)?.point, null);
      assert.equal(slots.at(-3)?.point?.requests, 1);
      assert.equal(slots.reduce((sum, s) => sum + (s.point?.totalTokens ?? 0), 0), 21_000);
    });

    it(`covers all ${days} daily totals including both endpoints`, () => {
      const points = Array.from({ length: days }, (_, i) => point(i));
      const slots = buildChartSlots(points, `${days}d`, 'en-US', now);
      assert.equal(slots.reduce((sum, s) => sum + (s.point?.totalTokens ?? 0), 0), days * 10_500);
    });
  }

  it('hides the previous summary until the requested range arrives', () => {
    const today = { range: 'today', requests: 1 } as UiUsageSummary;
    assert.equal(summaryForRange(today, '7d'), null);
    assert.equal(summaryForRange(today, 'today'), today);
    assert.equal(summaryForRange(null, 'all'), null);
  });
});
