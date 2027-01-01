/** Source selection is local. The gateway resolves callers on every tool invocation. */
export type AssistantKind = 'browser' | 'sessions';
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
  if (!state.digest || state.issue) return null;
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

export function issueName(error: unknown) {
  const message = error instanceof Error ? error.message : error;
  return issues.find((issue) => issue === message) ?? 'unavailable';
}
