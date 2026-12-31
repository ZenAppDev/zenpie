import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { afterEach, describe, it } from 'node:test';
import { formatReset, installGatewayLabel, localGatewayText, parseMoment } from '../src/format.ts';
import type { TranslateFn } from '../src/i18n/core.ts';
import type { Locale, UiLocalGatewayState } from '../src/types.ts';

/** The real words, so a changed message shows up here. */
function translator(locale: Locale): TranslateFn {
  const messages: Record<string, string> = Object.assign(
    {},
    ...['desktop-pages', 'desktop-components'].map((file) =>
      JSON.parse(readFileSync(new URL(`../../../locales/${locale}/${file}.json`, import.meta.url), 'utf8')),
    ),
  );
  return ((key: string, params: Record<string, string | number> = {}) => {
    const message = messages[key];
    assert.ok(message, `${locale} has no "${key}"`);
    return message.replace(/\{(\w+)\}/g, (_, name: string) => String(params[name]));
  }) as TranslateFn;
}

const zh = translator('zh-CN');
const en = translator('en-US');

const homeZone = process.env.TZ;
afterEach(() => {
  if (homeZone === undefined) delete process.env.TZ;
  else process.env.TZ = homeZone;
});

function reset(zone: string, now: string, at: string) {
  process.env.TZ = zone;
  return {
    zh: formatReset(at, zh, 'zh-CN', Date.parse(now)),
    en: formatReset(at, en, 'en-US', Date.parse(now)),
  };
}

describe('local gateway words', () => {
  const state = (status: UiLocalGatewayState['status'], error?: string) => ({ status, error }) as UiLocalGatewayState;

  it('says what is going on with the gateway', () => {
    assert.equal(localGatewayText(state('installing'), zh, 'app.gateway.missing'), '正在安装本机 ZenPie 网关服务');
    assert.equal(localGatewayText(state('not_installed'), en, 'app.gateway.missing'), en('app.gateway.missing'));
    assert.equal(
      localGatewayText(state('not_installed'), zh, 'settings.general.gatewayMissing'),
      zh('settings.general.gatewayMissing'),
    );
  });

  it('gives the reason of a failed install, or a hint without one', () => {
    assert.equal(localGatewayText(state('install_failed', '磁盘已满'), zh, 'app.gateway.missing'), '本机网关安装失败：磁盘已满');
    assert.equal(
      localGatewayText(state('install_failed'), en, 'app.gateway.missing'),
      'Failed to install local gateway: please try again',
    );
  });

  it('offers to install again only after a failure', () => {
    assert.equal(installGatewayLabel(state('not_installed'), zh), '安装本机网关');
    assert.equal(installGatewayLabel(state('installing'), en), 'Install Local Gateway');
    assert.equal(installGatewayLabel(state('install_failed'), zh), '重新安装');
    assert.equal(installGatewayLabel(state('install_failed'), en), 'Reinstall');
  });
});

describe('parseMoment', () => {
  const want = Date.UTC(2026, 11, 30, 5);

  it('reads seconds, milliseconds and RFC 3339', () => {
    for (const raw of [
      '1798606800',
      '1798606800000',
      '2026-12-30T05:00:00Z',
      '2026-12-30t05:00:00z',
      '2026-12-30T13:00:00+08:00',
      '2026-12-30T00:00:00-0500',
    ]) {
      assert.equal(parseMoment(raw), want, raw);
    }
  });

  it('takes a time without a zone as UTC, wherever the reader is', () => {
    for (const zone of ['UTC', 'Asia/Shanghai', 'America/New_York']) {
      process.env.TZ = zone;
      assert.equal(parseMoment('2026-12-30T05:00:00'), want, zone);
      assert.equal(parseMoment('2026-12-30 05:00'), want, zone);
      assert.equal(parseMoment('2026-12-30T05:00:00.250'), want + 250, zone);
    }
  });

  it('leaves everything else alone', () => {
    for (const raw of ['3h后', 'tonight', '2026-12-30', '2026-13-40T05:00:00Z', '-5']) {
      assert.equal(parseMoment(raw), null, raw);
    }
  });
});

describe('formatReset', () => {
  it('names the day by the calendar of the reader', () => {
    const now = '2026-12-30T01:42:00Z';
    for (const [at, zhText, enText] of [
      ['2026-12-30T15:59:00Z', '23:59 重置', 'Resets 23:59'],
      ['2026-12-30T16:00:00Z', '明日 00:00 重置', 'Resets tomorrow, 00:00'],
      ['2026-12-31T01:42:00Z', '明日 09:42 重置', 'Resets tomorrow, 09:42'],
      ['2026-12-31T01:43:00Z', '12月31日 09:43 重置', 'Resets Dec 31, 09:43'],
      ['2027-01-03T01:00:00Z', '1月3日 09:00 重置', 'Resets Jan 3, 09:00'],
    ] as const) {
      const got = reset('Asia/Shanghai', now, at);
      assert.equal(got.zh?.text, zhText);
      assert.equal(got.en?.text, enText);
    }
  });

  it('holds when the clocks change', () => {
    for (const [now, at, zhText, enText] of [
      // March 8 has 23 hours, so 24 hours later it can be the day after tomorrow.
      ['2026-03-08T04:30:00Z', '2026-03-08T07:30:00Z', '明日 03:30 重置', 'Resets tomorrow, 03:30'],
      ['2026-03-08T04:30:00Z', '2026-03-09T04:30:00Z', '3月9日 00:30 重置', 'Resets Mar 9, 00:30'],
      // November 1 has 25 hours, so 24 hours later it can still be today.
      ['2026-11-01T04:30:00Z', '2026-11-02T04:30:00Z', '23:30 重置', 'Resets 23:30'],
      ['2026-11-01T16:00:00Z', '2026-11-02T05:00:00Z', '明日 00:00 重置', 'Resets tomorrow, 00:00'],
    ] as const) {
      const got = reset('America/New_York', now, at);
      assert.equal(got.zh?.text, zhText);
      assert.equal(got.en?.text, enText);
    }
  });

  it('tells the time left to the minute', () => {
    const now = '2026-12-30T01:42:00Z';
    for (const [at, zhLeft, enLeft] of [
      ['2026-12-30T01:42:20Z', '还有 1分', 'in 1m'],
      ['2026-12-30T05:00:00Z', '还有 3小时18分', 'in 3h 18m'],
      ['2027-01-03T02:42:00Z', '还有 4天1小时', 'in 4d 1h'],
    ] as const) {
      const got = reset('Asia/Shanghai', now, at);
      assert.equal(got.zh?.left, zhLeft);
      assert.equal(got.en?.left, enLeft);
    }
  });

  it('passes a ready-made hint through and hides what says nothing', () => {
    const now = Date.parse('2026-12-30T01:42:00Z');
    assert.deepEqual(formatReset(' 3h后 ', zh, 'zh-CN', now), { text: '3h后' });
    for (const raw of [
      null,
      undefined,
      '  ',
      '0',
      '2026-12-30T01:42:00Z',
      '2001-01-01T00:00:00Z',
      '8640000000000001',
      '18446744073709551615',
      '9'.repeat(400),
    ]) {
      assert.equal(formatReset(raw, zh, 'zh-CN', now), null, String(raw));
    }
  });
});
