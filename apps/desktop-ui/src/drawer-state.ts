import type { DrawerState, TabKey, UiPluginSettings } from './types.ts';

export interface SavedPluginSettingsPayload {
  values: Record<string, unknown>;
  grantedHosts: string[] | null;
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
 * - Otherwise, closes an open vendor / new-vendor drawer while preserving `waitingAgent`
 *   so an asynchronous `RefreshProviderModels` snapshot can still trigger Agent confirmation.
 * - Never clobbers an unrelated drawer if the operator already navigated elsewhere.
 */
export function resolvePostVendorSettingsSave(input: {
  currentDrawer: DrawerState;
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
  const isVendorDrawer =
    input.currentDrawer?.kind === 'vendor' || input.currentDrawer?.kind === 'new-vendor';
  return {
    nextDrawer: isVendorDrawer ? null : input.currentDrawer,
    nextWaitingAgent: input.waitingAgent,
    nextTab: null,
    closed: isVendorDrawer,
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
