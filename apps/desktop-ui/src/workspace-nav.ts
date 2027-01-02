import type { SettingsSection } from './pages/SettingsPage';
import type { VendorView } from './pages/VendorsPage';
import type { TabKey } from './types';

export interface WorkspaceViewState {
  tab: TabKey;
  extView: string;
  vendorView: VendorView;
  settingsSection: SettingsSection;
}

export type WorkspaceViewMemory = Record<string, WorkspaceViewState>;

export function defaultWorkspaceView(workspaceId: string): WorkspaceViewState {
  return {
    tab: workspaceId === 'local' ? 'agents' : 'prov',
    extView: 'all',
    vendorView: 'vendors',
    settingsSection: 'plugins',
  };
}

export function isNodeManagementView(view: WorkspaceViewState): boolean {
  return view.tab === 'set' && view.settingsSection === 'sync';
}

export function sanitizeWorkspaceView(
  workspaceId: string,
  view: WorkspaceViewState,
): WorkspaceViewState {
  if (workspaceId !== 'local' && view.tab === 'agents') {
    return { ...view, tab: 'prov' };
  }
  return view;
}

/**
 * Remember the active page for a workspace unless it is the transient node-switching screen
 * (`设置 → 节点与同步`), so returning later restores the user's real working tab.
 */
export function rememberWorkspaceView(
  memory: WorkspaceViewMemory,
  workspaceId: string,
  view: WorkspaceViewState,
): WorkspaceViewMemory {
  if (isNodeManagementView(view)) {
    return memory;
  }
  return {
    ...memory,
    [workspaceId]: sanitizeWorkspaceView(workspaceId, view),
  };
}

/**
 * Transition view state when switching from `fromId` to `toId` using per-workspace tab memory:
 * - Local defaults to `Agent`; remote nodes default to `供应商`.
 * - Each workspace remembers its own last working tab and sub-views independently.
 * - Switching away from `设置 → 节点与同步` never traps the source or destination on the sync tab.
 */
export function transitionWorkspaceView(
  memory: WorkspaceViewMemory,
  fromId: string,
  currentView: WorkspaceViewState,
  toId: string,
): { nextMemory: WorkspaceViewMemory; nextView: WorkspaceViewState } {
  const nextMemory = rememberWorkspaceView(memory, fromId, currentView);
  const remembered = nextMemory[toId];
  const candidate =
    remembered && !isNodeManagementView(remembered)
      ? remembered
      : defaultWorkspaceView(toId);
  return {
    nextMemory,
    nextView: sanitizeWorkspaceView(toId, candidate),
  };
}

export interface NavigateAction {
  tab: TabKey;
  vendorView?: VendorView;
  settingsSection?: SettingsSection;
  checkOta?: boolean;
}

/**
 * Resolve a host `zenpie:navigate` page key into the target tab and sub-view.
 * Explicitly resets `vendorView` to `'vendors'` so navigating from the tray while
 * the main window is on the `routes` sub-view lands back on the vendor list.
 */
export function resolveNavigatePage(page: string | null | undefined): NavigateAction | null {
  const p = page?.toLowerCase();
  if (!p) return null;
  if (p === 'agents') return { tab: 'agents' };
  if (p === 'tools' || p === 'ext' || p === 'matrix' || p === 'mcp' || p === 'skills') {
    return { tab: 'ext' };
  }
  if (p === 'models' || p === 'vendors' || p === 'prov') {
    return { tab: 'prov', vendorView: 'vendors' };
  }
  if (p === 'live' || p === 'requests') return { tab: 'live' };
  if (p === 'usage' || p === 'use') return { tab: 'use' };
  if (p === 'settings:general' || p === 'general' || p === 'app') {
    return { tab: 'set', settingsSection: 'general' };
  }
  if (p === 'settings:network' || p === 'network') {
    return { tab: 'set', settingsSection: 'network' };
  }
  if (p === 'settings:sync' || p === 'sync') {
    return { tab: 'set', settingsSection: 'sync' };
  }
  if (p === 'update' || p === 'ota') {
    return { tab: 'set', settingsSection: 'general', checkOta: true };
  }
  if (p === 'settings' || p === 'set' || p === 'plugins') return { tab: 'set' };
  return null;
}
