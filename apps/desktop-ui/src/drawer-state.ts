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

/**
 * Whether the model fetch a waiting agent hangs on ended with nothing to pick. A vendor's
 * models arrive a moment before the choices made from them, so models that are on mean the
 * choices are still coming.
 */
export function fetchSettledEmpty(
  wasWaiting: boolean,
  vendors: { fetchState: string; models: { on: boolean }[] }[],
): boolean {
  return (
    wasWaiting &&
    !vendors.some((v) => v.fetchState === 'waiting' || v.models.some((m) => m.on))
  );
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

/** What floats over the page and closes by itself on a press outside. */
export const FLOATING_OVERLAY_SELECTOR =
  '[data-slot="select-content"],[data-slot="model-picker-content"],[data-slot="dialog-content"],[role="menu"],[role="listbox"]';

/** What acts on a press by itself, so the drawer has no say in it. */
const PAGE_CONTROL_SELECTOR =
  'button,a,input,textarea,select,label,summary,[contenteditable="true"],[role="button"],[role="switch"],[role="tab"],[role="combobox"],[role="slider"]';

export interface PressTargetLike {
  closest(selector: string): unknown;
}

export type PressPlace = 'drawer' | 'layer' | 'control' | 'row' | 'blank';

/** Sorts a press by where it lands: in the drawer, on a layer over the window, or on the page. */
export function placeOfPress(target: PressTargetLike, inDrawer: boolean): PressPlace {
  if (inDrawer) return 'drawer';
  if (!target.closest('[data-shell]')) return 'layer';
  if (target.closest(PAGE_CONTROL_SELECTOR)) return 'control';
  if (target.closest('[data-drawer-row]')) return 'row';
  return 'blank';
}

/**
 * Decides what a press on the page means for the drawer, which has no layer behind it:
 * - A press that closes a floating menu does only that (`swallow`).
 * - A row opens from anywhere on it, which swaps the drawer in place (`open`).
 * - A control does its own work (`ignore`).
 * - Blank ground closes the drawer (`dismiss`), unless the press began elsewhere, such as
 *   a text selection that is dragged out of the drawer.
 */
export function resolvePagePress(input: {
  open: boolean;
  overlayAtPress: boolean;
  pressedOn: PressPlace | null;
  releasedOn: PressPlace;
}): 'ignore' | 'swallow' | 'open' | 'dismiss' {
  const { open, overlayAtPress, pressedOn, releasedOn } = input;
  if (overlayAtPress && (releasedOn === 'row' || releasedOn === 'blank')) return 'swallow';
  if (pressedOn === 'row' && releasedOn === 'row') return 'open';
  return open && pressedOn === 'blank' && releasedOn === 'blank' ? 'dismiss' : 'ignore';
}

/** Whether `next` is what the drawer already shows, so a draft in it is not at stake. */
export function isSameDrawer(current: DrawerState, next: DrawerState): boolean {
  if (!current || !next || current.kind !== next.kind) return false;
  if (next.kind === 'new-ext') return !next.paths?.length;
  if (next.kind === 'vendor') return current.kind === 'vendor' && current.plugin === next.plugin && current.id === next.id;
  if (next.kind === 'ext') return current.kind === 'ext' && current.key === next.key;
  if (next.kind === 'new-vendor') return true;
  return (current as { id?: string }).id === next.id;
}

/**
 * Whether the add-vendor form holds something typed. Back on the list there is no form,
 * so nothing left over from it may hold the drawer.
 */
export function isNewVendorDraft(
  chosen: { kind: 'plugin' | 'ready' } | { kind: 'address'; id: string; label: string; baseUrl: string } | null,
  typed: { key: string; name: string; address: string; settingsChanged: boolean },
): boolean {
  if (!chosen) return false;
  if (typed.key.trim() !== '') return true;
  if (chosen.kind === 'ready') return typed.settingsChanged;
  if (chosen.kind !== 'address') return false;
  return typed.name !== (chosen.id ? chosen.label : '') || typed.address !== (chosen.id ? chosen.baseUrl : '');
}

/** Tells a press on the window's drag region from the start of a drag, by whether the window has moved after `waitMs`. */
export class HeaderPress {
  private readonly waitMs: number;
  private timer: ReturnType<typeof setTimeout> | undefined;
  constructor(waitMs: number) {
    this.waitMs = waitMs;
  }
  /** Any new press gives up the one before it. `windowAt` is null for a press anywhere else. */
  press(windowAt: (() => string) | null, onStill: () => void): void {
    this.cancel();
    if (!windowAt) return;
    const from = windowAt();
    this.timer = setTimeout(() => {
      if (windowAt() === from) onStill();
    }, this.waitMs);
  }
  cancel(): void {
    clearTimeout(this.timer);
  }
}

/** Drafts that are open in the drawer. Leaving waits for an answer while there is one. */
export class DraftLedger {
  private readonly open = new Set<string>();
  set(id: string, dirty: boolean): void {
    if (dirty) this.open.add(id);
    else this.open.delete(id);
  }
  clear(): void {
    this.open.clear();
  }
  get dirty(): boolean {
    return this.open.size > 0;
  }
}
