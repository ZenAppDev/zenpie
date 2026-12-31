import type { DrawerState, TabKey, UiPluginSettings } from './types.ts';

export interface SavedPluginSettingsPayload {
  values: Record<string, unknown>;
  grantedHosts: string[] | null;
}

export type VendorSettingsSaveSource =
  | { kind: 'vendor'; plugin: string; id: string }
  | { kind: 'new-vendor' };

/**
 * Checks whether `drawer` is still the exact vendor / new-vendor drawer that initiated
 * an async `vendorSaveSettings` request.
 */
export function matchesVendorSettingsSaveSource(
  drawer: DrawerState,
  source: VendorSettingsSaveSource,
): boolean {
  if (!drawer || drawer.kind !== source.kind) return false;
  if (source.kind === 'new-vendor') return true;
  return drawer.kind === 'vendor' && drawer.plugin === source.plugin && drawer.id === source.id;
}

export interface WaitingAgentHandoff {
  nextDrawer: DrawerState;
  nextWaitingAgent: string | null;
  nextTab: TabKey | null;
  transitioned: boolean;
}

/**
 * Transitions a pending "enable agent after adding first vendor" flow into the
 * Agent confirmation drawer once at least one model choice is available.
 */
export function resolveWaitingAgentHandoff(
  waitingAgent: string | null,
  nextChoicesCount: number,
): WaitingAgentHandoff {
  if (waitingAgent !== null && nextChoicesCount > 0) {
    return {
      nextDrawer: { kind: 'agent', id: waitingAgent, confirming: true },
      nextWaitingAgent: null,
      nextTab: 'agents',
      transitioned: true,
    };
  }
  return {
    nextDrawer: null,
    nextWaitingAgent: waitingAgent,
    nextTab: null,
    transitioned: false,
  };
}

/**
 * Determines whether opening `nextDrawer` should keep a pending `waitingAgent` armed:
 * - Preserves `waitingAgent` while completing vendor onboarding (`new-vendor`, `vendor`,
 *   or the waiting agent's own drawer).
 * - Clears `waitingAgent` when the operator moves on to any unrelated drawer so a late
 *   background model refresh cannot hijack the open drawer.
 */
export function resolveWaitingAgentOnDrawerOpen(
  waitingAgent: string | null,
  nextDrawer: DrawerState,
): string | null {
  if (waitingAgent === null || !nextDrawer) return null;
  if (nextDrawer.kind === 'new-vendor' || nextDrawer.kind === 'vendor') {
    return waitingAgent;
  }
  if (nextDrawer.kind === 'agent' && nextDrawer.id === waitingAgent) {
    return waitingAgent;
  }
  return null;
}

/**
 * Clears a background `waitingAgent` (armed after auto-closing a vendor drawer with zero
 * choices) if an async `RefreshProviderModels` fails or finishes with no models available,
 * preventing a silent leftover `waitingAgent` from hijacking a future session state.
 */
export function shouldClearBackgroundWaitingAgent(input: {
  waitingAgent: string | null;
  currentDrawer: DrawerState;
  nextChoicesCount: number;
  freshError: boolean;
  waitingFetchSettled: boolean;
}): boolean {
  if (input.waitingAgent === null) return false;
  if (input.currentDrawer !== null) return false;
  if (input.nextChoicesCount > 0) return false;
  return input.freshError || input.waitingFetchSettled;
}

export interface PostVendorSettingsSaveOutcome {
  nextDrawer: DrawerState;
  nextWaitingAgent: string | null;
  nextTab: TabKey | null;
  closed: boolean;
}

/**
 * Resolves drawer and waitingAgent state after DeclarativeSettingsForm saves:
 * - If `waitingAgent` can immediately hand off (`nextChoicesCount > 0`), opens the
 *   Agent confirmation drawer instead of closing (`closed: false`).
 * - Otherwise, closes `currentDrawer` ONLY when it still matches `sourceDrawer`, while
 *   preserving `waitingAgent` so an asynchronous `RefreshProviderModels` snapshot can
 *   still trigger Agent confirmation.
 * - Never clobbers an unrelated drawer (including another vendor or new-vendor drawer)
 *   if the operator already navigated elsewhere before the save resolved.
 */
export function resolvePostVendorSettingsSave(input: {
  currentDrawer: DrawerState;
  sourceDrawer: VendorSettingsSaveSource;
  waitingAgent: string | null;
  nextChoicesCount: number;
}): PostVendorSettingsSaveOutcome {
  const handoff = resolveWaitingAgentHandoff(input.waitingAgent, input.nextChoicesCount);
  if (handoff.transitioned) {
    return {
      nextDrawer: handoff.nextDrawer,
      nextWaitingAgent: handoff.nextWaitingAgent,
      nextTab: handoff.nextTab,
      closed: false,
    };
  }
  const matchesSource = matchesVendorSettingsSaveSource(input.currentDrawer, input.sourceDrawer);
  return {
    nextDrawer: matchesSource ? null : input.currentDrawer,
    nextWaitingAgent: input.waitingAgent,
    nextTab: null,
    closed: matchesSource,
  };
}

/**
 * Applies a persisted DeclarativeSettingsForm payload onto cached `UiPluginSettings`
 * so reopening the same VendorDrawer within `LEAVE_MS` (260 ms) immediately reflects
 * the saved values instead of stale pre-save state.
 */
export function applySavedPluginSettings(
  current: UiPluginSettings | null,
  saved: SavedPluginSettingsPayload,
): UiPluginSettings | null {
  if (!current) return current;
  return {
    ...current,
    values: { ...saved.values },
    grantedHosts: saved.grantedHosts !== null ? [...saved.grantedHosts] : current.grantedHosts,
  };
}

export interface FocusContainerLike {
  contains(node: unknown): boolean;
}

export interface FocusTargetLike {
  isConnected?: boolean;
  focus(options?: { preventScroll?: boolean }): void;
}

/**
 * Restores keyboard focus to the trigger outside the drawer when the active element
 * currently resides inside the closing drawer container.
 */
export function restoreFocusOutside(
  drawerBox: FocusContainerLike | null,
  activeElement: unknown,
  outsideElement: FocusTargetLike | null,
): boolean {
  if (!drawerBox || !outsideElement || outsideElement.isConnected === false) return false;
  if (!drawerBox.contains(activeElement)) return false;
  outsideElement.focus({ preventScroll: true });
  return true;
}

export interface NoticeSyncState {
  shownNotice: string | null;
  activeToast: { id: string; title: string } | null;
}

export type NoticeSyncAction =
  | { kind: 'noop' }
  | { kind: 'reset' }
  | { kind: 'show'; title: string; closeToastId: string | null };

/**
 * Plans the next ToastSync action for `snapshot.lastNotice`:
 * - Suppresses duplicate snapshots carrying the same notice before `clearNotice` settles.
 * - Resets when `lastNotice` becomes null so rapid repeated saves show a fresh receipt.
 * - Replaces an in-flight toast with the identical title instead of stacking duplicates.
 */
export function planNoticeToast(
  state: NoticeSyncState,
  lastNotice: string | null,
): NoticeSyncAction {
  if (!lastNotice) {
    return state.shownNotice !== null ? { kind: 'reset' } : { kind: 'noop' };
  }
  if (lastNotice === state.shownNotice) {
    return { kind: 'noop' };
  }
  return {
    kind: 'show',
    title: lastNotice,
    closeToastId: state.activeToast?.title === lastNotice ? state.activeToast.id : null,
  };
}
