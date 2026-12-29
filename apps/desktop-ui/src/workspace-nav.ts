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
