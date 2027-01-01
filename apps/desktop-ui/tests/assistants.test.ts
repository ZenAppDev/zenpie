import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  editSources,
  isStaleIssue,
  issueName,
  launchRequest,
  pendingSources,
  problemNoticeTone,
  sessionSources,
  shouldClearFailureOnStatus,
  shouldClearSnapshotOnStatusError,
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

test('problem notice tone follows the active problem issue rather than stale snapshot state', () => {
  for (const muted of ['hubInactive', 'bridgeMissing', 'upgradeRequired']) {
    assert.equal(problemNoticeTone(muted), 'muted');
  }
  for (const danger of ['localOnly', 'unavailable', 'portBusy', 'exited', 'unknown error']) {
    assert.equal(problemNoticeTone(danger), 'danger');
  }
});

test('stale action failures trigger refresh and clear once status catches up', () => {
  for (const stale of ['alreadyRunning', 'processChanged', 'notRunning', 'pluginChanged'] as const) {
    assert.equal(isStaleIssue(stale), true);
  }
  for (const nonStale of ['portBusy', 'nodeMissing', 'launchFailed', 'unavailable'] as const) {
    assert.equal(isStaleIssue(nonStale), false);
  }

  // `alreadyRunning` while UI thought stopped clears once status shows running.
  assert.equal(
    shouldClearFailureOnStatus(
      { issue: 'alreadyRunning', running: false, pid: null, digest: 'sessions-digest', stateIssue: null },
      { ...snapshot.sessions, running: true, pid: 123 },
    ),
    true,
  );
  // `processChanged` clears once status shows a different pid or stopped process.
  assert.equal(
    shouldClearFailureOnStatus(
      { issue: 'processChanged', running: true, pid: 42, digest: 'sessions-digest', stateIssue: null },
      { ...snapshot.sessions, running: false, pid: null, last: 'exited' },
    ),
    true,
  );
  // `pluginChanged` stays visible if status still reports the exact same unchanged digest/state,
  // and clears once the gateway reports a new digest.
  assert.equal(
    shouldClearFailureOnStatus(
      { issue: 'pluginChanged', running: false, pid: null, digest: 'sessions-digest', stateIssue: null },
      snapshot.sessions,
    ),
    false,
  );
  assert.equal(
    shouldClearFailureOnStatus(
      { issue: 'pluginChanged', running: false, pid: null, digest: 'sessions-digest', stateIssue: null },
      { ...snapshot.sessions, digest: 'sessions-digest-v2' },
    ),
    true,
  );
  // Non-stale launch errors survive unchanged polls, but clear when state changes or a gateway issue supersedes.
  assert.equal(
    shouldClearFailureOnStatus(
      { issue: 'portBusy', running: false, pid: null, digest: 'sessions-digest', stateIssue: null },
      snapshot.sessions,
    ),
    false,
  );
  assert.equal(
    shouldClearFailureOnStatus(
      { issue: 'portBusy', running: false, pid: null, digest: 'sessions-digest', stateIssue: null },
      { ...snapshot.sessions, running: true, pid: 88 },
    ),
    true,
  );
  // Snapshot-reported prerequisite errors clear on refresh so `state.issue` is the single source of truth.
  assert.equal(
    shouldClearFailureOnStatus(
      { issue: 'hubInactive', running: false, pid: null, digest: 'sessions-digest', stateIssue: null },
      snapshot.sessions,
    ),
    true,
  );
  assert.equal(
    shouldClearFailureOnStatus(
      { issue: 'unavailable', running: null, pid: null, digest: null, stateIssue: null },
      snapshot.sessions,
    ),
    true,
  );
});

test('transient background status errors preserve existing snapshots and drafts', () => {
  assert.equal(shouldClearSnapshotOnStatusError('unavailable', true), false);
  assert.equal(shouldClearSnapshotOnStatusError('pluginInactive', true), false);
  assert.equal(shouldClearSnapshotOnStatusError('localOnly', true), true);
  assert.equal(shouldClearSnapshotOnStatusError('unavailable', false), true);
  assert.equal(shouldClearSnapshotOnStatusError('localOnly', false), true);
});

test('a successful local refresh clears the workspace warning even when the process is unchanged', () => {
  const { running, pid, digest, issue: stateIssue } = snapshot.sessions;
  assert.equal(
    shouldClearFailureOnStatus({ issue: 'localOnly', running, pid, digest, stateIssue }, snapshot.sessions),
    true,
  );
});
