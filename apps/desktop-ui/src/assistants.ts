import type { UiInstalledPlugin } from './types.ts';

export type AssistantKind = NonNullable<UiInstalledPlugin['companion']>;
export const sessionSources = ['codex', 'claude', 'cursor', 'opencode', 'kimi'] as const;
export type SessionSource = (typeof sessionSources)[number];

export interface AssistantState {
  running: boolean;
  paired: boolean;
  pid: number | null;
  port: number | null;
  version: string | null;
  digest: string | null;
  issue: string | null;
  last: string | null;
}
export interface AssistantSnapshot {
  browser: AssistantState & { installPath: string };
  sessions: AssistantState & { sources: SessionSource[] | null };
}

/** A gateway may be updated separately from the desktop. A status probe must
 * succeed for this plugin before the installed row offers a management action. */
export function supportedCompanions(result: AssistantSnapshot | { code: string; pid: number } | null) {
  if (!result || 'code' in result) return [];
  return (['browser', 'sessions'] as const).filter((kind) => {
    const state = result[kind];
    return typeof state?.running === 'boolean' && state.issue !== 'pluginMissing' && state.issue !== 'pluginInactive';
  });
}
export type AssistantRequest =
  | { action: 'status' }
  | { action: 'pair'; kind: 'browser'; pid: number }
  | { action: 'stop'; kind: AssistantKind; pid: number }
  | ({ action: 'start' | 'restart'; digest: string; pid: number | null } & (
      | { kind: 'browser' }
      | { kind: 'sessions'; sources: SessionSource[] }
    ));

export function editSources({ sessions }: AssistantSnapshot, sources: SessionSource[]) {
  return { pid: sessions.pid, digest: sessions.digest, sources };
}

/** A draft belongs only to the process and package that were on screen when it was edited. */
export function pendingSources({ sessions }: AssistantSnapshot, draft: ReturnType<typeof editSources> | null) {
  if (!draft || draft.pid !== sessions.pid || draft.digest !== sessions.digest) return null;
  const active = sessions.sources ?? [];
  return active.length === draft.sources.length && active.every((s) => draft.sources.includes(s))
    ? null
    : draft.sources;
}

export function toggleSource(sources: SessionSource[], source: SessionSource) {
  return sources.includes(source) ? sources.filter((s) => s !== source) : [...sources, source];
}

export function launchRequest(
  snapshot: AssistantSnapshot,
  kind: AssistantKind,
  sources: SessionSource[],
): AssistantRequest | null {
  const state = snapshot[kind];
  if (!state.digest || state.issue || state.running !== (state.pid !== null)) return null;
  const action: 'restart' | 'start' = state.running ? 'restart' : 'start';
  const run = { action, pid: state.pid, digest: state.digest };
  if (kind === 'browser') return { ...run, kind };
  return sources.length ? { ...run, kind, sources } : null;
}

// The host may be newer or older than the UI. Never display raw IPC failures.
const issues = [
  'localOnly',
  'unavailable',
  'invalidRequest',
  'invalidSources',
  'invalidPort',
  'portBusy',
  'pairConflict',
  'authorizationChanged',
  'alreadyRunning',
  'processChanged',
  'notRunning',
  'exited',
  'nodeMissing',
  'nodeUnsupported',
  'pluginMissing',
  'pluginInactive',
  'upgradeRequired',
  'pluginChanged',
  'hubInactive',
  'bridgeMissing',
  'launchFailed',
  'stopFailed',
  'copyFailed',
] as const;

export type IssueName = (typeof issues)[number];

export function issueName(error: unknown): IssueName {
  const message = error instanceof Error ? error.message : error;
  return issues.find((issue) => issue === message) ?? 'unavailable';
}

const mutedIssues: readonly IssueName[] = ['hubInactive', 'bridgeMissing', 'upgradeRequired'];

export function problemNoticeTone(problem: unknown): 'muted' | 'danger' {
  return mutedIssues.includes(issueName(problem)) ? 'muted' : 'danger';
}

const staleIssues: readonly IssueName[] = [
  'alreadyRunning',
  'processChanged',
  'notRunning',
  'pluginChanged',
];

const snapshotReportedIssues: readonly IssueName[] = [
  'pluginMissing',
  'pluginInactive',
  'upgradeRequired',
  'hubInactive',
  'invalidPort',
  'pairConflict',
  'bridgeMissing',
];

export interface AssistantFailureContext {
  issue: IssueName;
  running: boolean | null;
  pid: number | null;
  digest: string | null;
  stateIssue: string | null;
}

export function isStaleIssue(issue: IssueName): boolean {
  return staleIssues.includes(issue);
}

/**
 * Keeps an existing snapshot during transient background status failures so unsaved
 * session source drafts stay intact. Clears only for `localOnly` or initial load failures.
 */
export function shouldClearSnapshotOnStatusError(issue: IssueName, hasSnapshot: boolean): boolean {
  return issue === 'localOnly' || !hasSnapshot;
}

/**
 * Decides whether a freshly fetched status snapshot supersedes an earlier action failure.
 * Keeps still-relevant launch errors (such as `portBusy` or `nodeMissing`) visible across
 * unchanged background polls while clearing stale or resolved errors once status refreshes.
 */
export function shouldClearFailureOnStatus(
  failure: AssistantFailureContext | null,
  next: AssistantState,
): boolean {
  if (!failure) return false;
  // A successful status request confirms that the local gateway is accessible again.
  if (failure.issue === 'unavailable' || failure.issue === 'localOnly') return true;
  if (snapshotReportedIssues.includes(failure.issue)) return true;
  const stateChanged =
    failure.running !== next.running ||
    failure.pid !== next.pid ||
    failure.digest !== next.digest ||
    failure.stateIssue !== next.issue;
  if (isStaleIssue(failure.issue)) {
    return (
      stateChanged ||
      next.last !== null ||
      (failure.issue === 'alreadyRunning' && next.running) ||
      (failure.issue === 'notRunning' && !next.running)
    );
  }
  return (
    failure.running !== next.running ||
    failure.pid !== next.pid ||
    failure.digest !== next.digest ||
    (next.issue !== null && next.issue !== failure.stateIssue)
  );
}
