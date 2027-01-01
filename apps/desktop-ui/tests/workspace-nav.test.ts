import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { resolveNavigatePage } from '../src/workspace-nav.ts';

describe('resolveNavigatePage', () => {
  it('switches vendorView back to vendors when navigating to vendors/prov/models', () => {
    for (const page of ['vendors', 'VENDORS', 'prov', 'models']) {
      assert.deepEqual(resolveNavigatePage(page), { tab: 'prov', vendorView: 'vendors' });
    }
  });

  it('maps live and usage deep links to their tabs', () => {
    assert.deepEqual(resolveNavigatePage('live'), { tab: 'live' });
    assert.deepEqual(resolveNavigatePage('requests'), { tab: 'live' });
    assert.deepEqual(resolveNavigatePage('usage'), { tab: 'use' });
    assert.deepEqual(resolveNavigatePage('use'), { tab: 'use' });
  });

  it('maps settings and update deep links and ignores empty/unknown keys', () => {
    assert.deepEqual(resolveNavigatePage('settings:network'), {
      tab: 'set',
      settingsSection: 'network',
    });
    assert.deepEqual(resolveNavigatePage('update'), {
      tab: 'set',
      settingsSection: 'general',
      checkOta: true,
    });
    assert.equal(resolveNavigatePage(null), null);
    assert.equal(resolveNavigatePage(undefined), null);
    assert.equal(resolveNavigatePage(''), null);
    assert.equal(resolveNavigatePage('unknown-page'), null);
  });
});
