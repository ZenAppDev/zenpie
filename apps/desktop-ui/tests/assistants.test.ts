import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  editSources,
  issueName,
  launchRequest,
  pendingSources,
  sessionSources,
  supportedCompanions,
  toggleSource,
  type AssistantSnapshot,
} from '../src/assistants.ts';

const stopped = {
  running: false,
  pid: null,
  port: 4627,
  digest: 'browser-digest',
  version: '0.0.2',
  issue: null,
  last: null,
  paired: false,
};
const snapshot: AssistantSnapshot = {
  browser: { ...stopped, installPath: '/tmp/test' },
  sessions: { ...stopped, port: 4628, digest: 'sessions-digest', sources: null },
};
const sources = [...sessionSources];

test('only a supported status response can expose installed plugin controls', () => {
  assert.deepEqual(supportedCompanions(null), []);
  assert.deepEqual(supportedCompanions({ pid: 61, code: 'test' }), []);
  assert.deepEqual(supportedCompanions(snapshot), ['browser', 'sessions']);
  assert.deepEqual(supportedCompanions({
    ...snapshot,
    browser: { ...snapshot.browser, issue: 'pluginMissing' },
    sessions: { ...snapshot.sessions, issue: 'pluginInactive' },
  }), []);
  // Installed plugins with a missing dependency still need their setup instructions.
  assert.deepEqual(supportedCompanions({
    ...snapshot,
    browser: { ...snapshot.browser, issue: 'bridgeMissing' },
    sessions: { ...snapshot.sessions, issue: 'pluginMissing' },
  }), ['browser']);
});

test('sessions start with just the selected sources, even before an agent is configured', () => {
  assert.equal(launchRequest(snapshot, 'sessions', []), null);
  assert.deepEqual(launchRequest(snapshot, 'sessions', ['claude']), {
    sources: ['claude'],
    pid: null,
    kind: 'sessions',
    action: 'start',
    digest: 'sessions-digest',
  });
});

test('browser commands never contain session permissions and cannot bypass missing prerequisites', () => {
  assert.deepEqual(launchRequest(snapshot, 'browser', sources), {
    kind: 'browser',
    pid: null,
    action: 'start',
    digest: 'browser-digest',
  });
  for (const patch of [{ digest: null }, { issue: 'bridgeMissing' }]) {
    assert.equal(launchRequest({ ...snapshot, browser: { ...snapshot.browser, ...patch } }, 'browser', sources), null);
  }
});

test('editing the sources leaves the running selection unchanged until restart', () => {
  const running = { ...snapshot, sessions: { ...snapshot.sessions, sources, running: true, pid: 42 } };
  const draft = editSources(running, toggleSource(sources, 'cursor'));
  assert.ok(!draft.sources.includes('cursor'));
  assert.deepEqual(running.sessions.sources, sessionSources);
  assert.deepEqual(launchRequest(running, 'sessions', draft.sources), {
    sources: draft.sources,
    pid: 42,
    kind: 'sessions',
    action: 'restart',
    digest: 'sessions-digest',
  });
  assert.deepEqual(pendingSources(running, editSources(running, [])), []);
  assert.equal(pendingSources(running, editSources(running, toggleSource(draft.sources, 'cursor'))), null);
});

test('a stale status cannot restart a different process', () => {
  for (const patch of [{ running: true, pid: null }, { running: false, pid: 42 }]) {
    const stale = { ...snapshot, sessions: { ...snapshot.sessions, ...patch } };
    assert.equal(launchRequest(stale, 'sessions', sources), null);
  }
});

test('source drafts survive polling but cannot overwrite another process or package', () => {
  const edit = editSources(snapshot, sources);
  assert.deepEqual(pendingSources(snapshot, edit), sources);
  for (const patch of [{ pid: 20 }, { digest: 'updated' }]) {
    assert.equal(pendingSources({ ...snapshot, sessions: { ...snapshot.sessions, ...patch } }, edit), null);
  }
});

test('only known error names can reach the UI', () => {
  assert.equal(issueName(new Error('nodeMissing')), 'nodeMissing');
  assert.equal(issueName('portBusy'), 'portBusy');
  assert.equal(issueName(new Error('unsupported gateway: internal detail')), 'unavailable');
});
