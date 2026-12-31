import assert from 'node:assert/strict';
import { describe, it, type TestContext } from 'node:test';
import {
  DraftLedger,
  fetchSettledEmpty,
  HeaderPress,
  isNewVendorDraft,
  isSameDrawer,
  placeOfPress,
  resolvePagePress,
  type PressTargetLike,
} from '../src/drawer-state.ts';
import { DENSE_FROM, entityScale } from '../src/row-scale.ts';

/** An element whose ancestors, itself included, match these simple selectors. */
function inside(...matches: string[]): PressTargetLike {
  return { closest: (selector) => (selector.split(',').some((part) => matches.includes(part.trim())) ? {} : null) };
}

describe('where a press lands', () => {
  it('tells the drawer, layers over the window, controls, rows and blank ground apart', () => {
    assert.equal(placeOfPress(inside('[data-shell]', 'button'), true), 'drawer');
    assert.equal(placeOfPress(inside('button'), false), 'layer');
    assert.equal(placeOfPress(inside('[data-shell]', '[data-drawer-row]', 'button'), false), 'control');
    assert.equal(placeOfPress(inside('[data-shell]', '[data-drawer-row]'), false), 'row');
    assert.equal(placeOfPress(inside('[data-shell]'), false), 'blank');
  });
});

describe('what a press on the page means for the drawer', () => {
  const press = { open: true, overlayAtPress: false, pressedOn: 'blank', releasedOn: 'blank' } as const;

  it('closes on blank ground and never while closed', () => {
    assert.equal(resolvePagePress(press), 'dismiss');
    assert.equal(resolvePagePress({ ...press, open: false }), 'ignore');
  });

  it('opens a row in one press, whether or not a drawer is open', () => {
    for (const open of [true, false]) {
      assert.equal(resolvePagePress({ ...press, open, pressedOn: 'row', releasedOn: 'row' }), 'open');
    }
  });

  it('leaves controls, layers and the drawer alone', () => {
    for (const place of ['control', 'layer', 'drawer'] as const) {
      assert.equal(resolvePagePress({ ...press, pressedOn: place, releasedOn: place }), 'ignore');
    }
  });

  it('does not close when a text selection is dragged out of the drawer', () => {
    assert.equal(resolvePagePress({ ...press, pressedOn: 'drawer' }), 'ignore');
    assert.equal(resolvePagePress({ ...press, pressedOn: 'drawer', releasedOn: 'row' }), 'ignore');
  });

  it('spends the press that closes a menu on the menu only', () => {
    assert.equal(resolvePagePress({ ...press, overlayAtPress: true }), 'swallow');
    assert.equal(resolvePagePress({ ...press, overlayAtPress: true, pressedOn: 'row', releasedOn: 'row' }), 'swallow');
    assert.equal(resolvePagePress({ ...press, overlayAtPress: true, pressedOn: 'layer', releasedOn: 'layer' }), 'ignore');
  });
});

describe('drafts', () => {
  it('holds the drawer while any one draft is open', () => {
    const drafts = new DraftLedger();
    drafts.set('key', true);
    drafts.set('form', true);
    drafts.set('key', false);
    assert.equal(drafts.dirty, true);
    drafts.set('form', false);
    assert.equal(drafts.dirty, false);
  });

  it('is not at stake when the drawer is asked for what it already shows', () => {
    const vendor = { kind: 'vendor', plugin: 'p', id: 'a' } as const;
    assert.equal(isSameDrawer(vendor, { ...vendor }), true);
    assert.equal(isSameDrawer(vendor, { ...vendor, id: 'b' }), false);
    assert.equal(isSameDrawer({ kind: 'new-agent' }, { kind: 'new-agent', id: undefined }), true);
    assert.equal(isSameDrawer({ kind: 'new-ext' }, { kind: 'new-ext' }), true);
    assert.equal(isSameDrawer({ kind: 'new-ext' }, { kind: 'new-ext', paths: ['/a.zip'] }), false);
    assert.equal(isSameDrawer({ kind: 'ext', key: 'a' }, { kind: 'ext', key: 'b' }), false);
    assert.equal(isSameDrawer({ kind: 'kit' }, null), false);
  });
});

describe('row scale', () => {
  it('turns dense at six entities and not before', () => {
    assert.equal(DENSE_FROM, 6);
    assert.deepEqual([entityScale(5).box, entityScale(5).row], [38, 'min-h-[80px]']);
    assert.deepEqual([entityScale(6).box, entityScale(6).row], [30, 'min-h-[64px]']);
  });
});

describe('a waiting agent and the gap between models and choices', () => {
  const vendor = (fetchState: string, ...on: boolean[]) => ({ fetchState, models: on.map((x) => ({ on: x })) });

  it('keeps waiting while the models are listed but the choices are not there yet', () => {
    assert.equal(fetchSettledEmpty(true, [vendor('ready', true, true)]), false);
  });

  it('gives up once the fetch ended with nothing to pick', () => {
    assert.equal(fetchSettledEmpty(true, [vendor('ready')]), true);
    assert.equal(fetchSettledEmpty(true, [vendor('ready', false)]), true);
    assert.equal(fetchSettledEmpty(true, [vendor('failed')]), true);
  });

  it('says nothing while a fetch still runs or none ran', () => {
    assert.equal(fetchSettledEmpty(true, [vendor('failed'), vendor('waiting')]), false);
    assert.equal(fetchSettledEmpty(false, [vendor('ready')]), false);
  });
});

describe('what the add-vendor form counts as a draft', () => {
  const none = { key: '', name: '', address: '', settingsChanged: false };
  const relay = { kind: 'address' as const, id: 'relay', label: 'Relay', baseUrl: 'https://relay.example.com' };

  it('holds nothing once it is back on the list, whatever was typed before', () => {
    assert.equal(isNewVendorDraft(null, { key: 'sk-test', name: 'A', address: 'B', settingsChanged: true }), false);
  });

  it('counts a key, a changed address and changed settings, but not what was filled in for people', () => {
    assert.equal(isNewVendorDraft({ kind: 'ready' }, none), false);
    assert.equal(isNewVendorDraft({ kind: 'ready' }, { ...none, key: 'sk-test' }), true);
    assert.equal(isNewVendorDraft({ kind: 'ready' }, { ...none, settingsChanged: true }), true);
    assert.equal(isNewVendorDraft(relay, { ...none, name: relay.label, address: relay.baseUrl }), false);
    assert.equal(isNewVendorDraft(relay, { ...none, name: 'Mine', address: relay.baseUrl }), true);
    assert.equal(isNewVendorDraft({ ...relay, id: '' }, none), false);
  });
});

describe('a press on the window header', () => {
  const setup = (t: TestContext) => {
    t.mock.timers.enable({ apis: ['setTimeout'] });
    const seen = { at: '0,0', closed: 0 };
    return { seen, header: new HeaderPress(180), at: () => seen.at, close: () => void seen.closed++ };
  };

  it('closes the drawer when the window stays where it is, and not when it was dragged', (t) => {
    const { seen, header, at, close } = setup(t);
    header.press(at, close);
    t.mock.timers.tick(180);
    assert.equal(seen.closed, 1);
    header.press(at, close);
    seen.at = '40,0';
    t.mock.timers.tick(180);
    assert.equal(seen.closed, 1);
  });

  it('is given up by the next press, so a drawer that was just swapped stays', (t) => {
    const { seen, header, at, close } = setup(t);
    header.press(at, close);
    t.mock.timers.tick(100);
    header.press(null, close);
    t.mock.timers.tick(500);
    assert.equal(seen.closed, 0);
  });
});
