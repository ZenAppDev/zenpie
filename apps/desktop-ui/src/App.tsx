import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react';
import {
  ActivityIcon,
  BotIcon,
  ChartNoAxesColumnIcon,
  CloudIcon,
  SettingsIcon,
  WrenchIcon,
  XIcon,
} from 'lucide-react';
import { Button } from '@/components/panelui/button';
import { NavRail } from '@/components/panelui/nav-rail';
import { ScrollArea } from '@/components/panelui/scroll-area';
import { Toast, useToast } from '@/components/panelui/toast';
import { bridge } from './bridge';
import { Grain } from './components/Dither';
import { DrawerHost } from './components/Drawer';
import { Notice } from './components/shared';
import { WorkspaceSwitcher } from './components/WorkspaceSwitcher';
import {
  DraftLedger,
  isSameDrawer,
  planNoticeToast,
  fetchSettledEmpty,
  resolvePostVendorSettingsSave,
  resolveWaitingAgentHandoff,
  resolveWaitingAgentOnDrawerOpen,
  shouldClearBackgroundWaitingAgent,
  type VendorSettingsSaveSource,
} from './drawer-state';
import { installGatewayLabel, localGatewayText } from './format';
import { DraftContext } from './hooks';
import { I18nProvider, translate, useI18n, type PlainMessageKey, type TranslateFn } from './i18n';
import { AgentsPage } from './pages/AgentsPage';
import { LivePage } from './pages/LivePage';
import { SettingsPage, type SettingsSection } from './pages/SettingsPage';
import { ToolsPage } from './pages/ToolsPage';
import { UsagePage } from './pages/UsagePage';
import { VendorsPage, type VendorView } from './pages/VendorsPage';
import { Scroll } from './scroll';
import {
  defaultWorkspaceView,
  rememberWorkspaceView,
  transitionWorkspaceView,
  type WorkspaceViewMemory,
  type WorkspaceViewState,
} from './workspace-nav';
import type { DrawerState, Locale, LocalePreference, TabKey, UiSnapshot } from './types';

const NAV: { key: TabKey; labelKey: PlainMessageKey; icon: ReactNode }[] = [
  { key: 'agents', labelKey: 'nav.agents', icon: <BotIcon /> },
  { key: 'ext', labelKey: 'nav.ext', icon: <WrenchIcon /> },
  { key: 'prov', labelKey: 'nav.prov', icon: <CloudIcon /> },
  { key: 'live', labelKey: 'nav.live', icon: <ActivityIcon /> },
  { key: 'use', labelKey: 'nav.use', icon: <ChartNoAxesColumnIcon /> },
];

const NAV_W = 176;
const DRAWER_W = 440;
const EMPTY_LIST: string[] = [];
const IS_MAC = typeof navigator !== 'undefined' && /Mac/i.test(navigator.platform || navigator.userAgent);
const IS_WINDOWS = typeof navigator !== 'undefined' && /Win/i.test(navigator.platform || navigator.userAgent);

const EMPTY_SNAPSHOT: UiSnapshot = {
  loaded: false,
  service: 'connecting',
  themeOverride: null,
  localeOverride: null,
  agents: [],
  newAgents: [],
  choices: [],
  choiceVendors: [],
  vendors: [],
  addable: [],
  anyAddress: null,
  indexMissing: false,
  indexLoading: false,
  pluginsUpdating: false,
  getting: null,
  marks: {},
  extensions: [],
  extReady: [],
  rulesText: '',
  kits: [],
  inflight: [],
  flow: null,
  traces: [],
  usageStatus: null,
  usageSummary: null,
  usageBudget: null,
  router: { active: false, pluginId: null, defaultRoute: null, routes: [], directModels: [] },
  plugins: [],
  network: null,
  sync: null,
  workspace: {
    active: 'local',
    localUrl: '',
    servers: [],
    pairing: {
      probing: false,
      probeOk: null,
      probeError: null,
      connecting: false,
      connectError: null,
      lastConnectedId: null,
    },
  },
  ota: {
    currentVersion: '',
    state: 'idle',
    availableVersion: null,
    readyVersion: null,
    notesUrl: null,
    error: null,
    autoDisabled: false,
    downloadedBytes: 0,
    totalBytes: null,
    prefs: {
      channel: 'stable',
      autoCheck: true,
      autoDownload: true,
      autoApply: true,
      autoUpdatePlugins: true,
      autoUpdateSkills: true,
    },
  },
  prefs: {
    appearanceMode: 'light',
    locale: 'system',
    resolvedLocale: 'zh-CN',
    closeToTray: true,
    reduceMotion: false,
    hideAccounts: false,
    favoriteModels: [],
    hiddenAgents: [],
    autostart: false,
    cliInstalled: false,
    cliPath: null,
    cliBusy: false,
    serviceVersion: null,
  },
  lastError: null,
  lastNotice: null,
  pendingUndos: [],
};

type RestoredToast = {
  key: 'toast.agentAdded' | 'toast.agentDisabled';
  name: string;
};

function ToastSync({
  snapshot,
  restored,
  onClearRestored,
  onUndo,
  onClearError,
  onClearNotice,
}: {
  snapshot: UiSnapshot;
  restored: RestoredToast | null;
  onClearRestored: () => void;
  onUndo: (token: string) => void;
  onClearError: () => void;
  onClearNotice: () => void;
}) {
  const toast = useToast();
  const { t } = useI18n();
  const shownUndos = useRef<Map<string, string>>(new Map());
  const shownError = useRef<string | null>(null);
  const shownNotice = useRef<string | null>(null);
  const activeNoticeToast = useRef<{ id: string; title: string } | null>(null);

  useEffect(() => {
    const activeTokens = new Set(snapshot.pendingUndos.map((u) => u.token));
    for (const [token, toastId] of shownUndos.current.entries()) {
      if (!activeTokens.has(token)) {
        toast.close(toastId);
        shownUndos.current.delete(token);
      }
    }
    for (const u of snapshot.pendingUndos) {
      if (!shownUndos.current.has(u.token)) {
        const id = toast.add({
          title: t('toast.deleted', { label: u.label }),
          description: t('toast.undoShortcut', { shortcut: IS_MAC ? '⌘Z' : 'Ctrl+Z' }),
          timeout: Math.max(1000, u.remainingMs || 8000),
          actionProps: {
            children: t('common.undo'),
            onClick: () => {
              onUndo(u.token);
              toast.close(id);
              shownUndos.current.delete(u.token);
            },
          },
        });
        shownUndos.current.set(u.token, id);
      }
    }
  }, [snapshot.pendingUndos, toast, t, onUndo]);

  useEffect(() => {
    if (!restored) return;
    toast.add({
      title: t(restored.key, { name: restored.name }),
      type: 'success',
      timeout: 4500,
    });
    onClearRestored();
  }, [restored, toast, t, onClearRestored]);

  useEffect(() => {
    if (snapshot.lastError && snapshot.lastError !== shownError.current) {
      shownError.current = snapshot.lastError;
      toast.add({
        title: snapshot.lastError,
        type: 'destructive',
        timeout: 6000,
        onClose: onClearError,
      });
    } else if (!snapshot.lastError) {
      shownError.current = null;
    }
  }, [snapshot.lastError, toast, onClearError]);

  useEffect(() => {
    const action = planNoticeToast(
      { shownNotice: shownNotice.current, activeToast: activeNoticeToast.current },
      snapshot.lastNotice,
    );
    if (action.kind === 'reset') {
      shownNotice.current = null;
      return;
    }
    if (action.kind === 'show') {
      shownNotice.current = action.title;
      if (action.closeToastId) {
        toast.close(action.closeToastId);
      }
      const id = toast.add({
        title: action.title,
        type: 'success',
        timeout: 3500,
        onClose: () => {
          if (activeNoticeToast.current?.id === id) {
            activeNoticeToast.current = null;
          }
        },
      });
      activeNoticeToast.current = { id, title: action.title };
      onClearNotice();
    }
  }, [snapshot.lastNotice, toast, onClearNotice]);

  return null;
}

function DesktopShell() {
  const [snapshot, setSnapshot] = useState<UiSnapshot>(EMPTY_SNAPSHOT);
  const [tab, setTab] = useState<TabKey>('agents');
  const [drawer, setDrawerState] = useState<DrawerState>(null);
  const drawerRef = useRef<DrawerState>(null);
  const [extView, setExtView] = useState('all');
  const [vendorView, setVendorView] = useState<VendorView>('vendors');
  const [settingsSection, setSettingsSection] = useState<SettingsSection>('plugins');
  const [dropping, setDropping] = useState(false);
  const [waitingAgent, setWaitingAgent] = useState<string | null>(null);
  const waitingAgentRef = useRef<string | null>(null);
  const prevLastErrorRef = useRef<string | null>(null);
  const prevWaitingVendorFetchRef = useRef<boolean>(false);
  const activeWorkspaceRef = useRef<string>('local');
  const workspaceMemoryRef = useRef<WorkspaceViewMemory>({});
  const currentViewRef = useRef<WorkspaceViewState>(defaultWorkspaceView('local'));
  const draftsRef = useRef(new DraftLedger());
  const [pendingLeave, setPendingLeave] = useState<(() => void) | null>(null);
  const [restoredNotice, setRestoredNotice] = useState<RestoredToast | null>(null);
  const turningOffRef = useRef<Set<string>>(new Set());
  const prevAgentIdsRef = useRef<Set<string> | null>(null);
  const [systemDark, setSystemDark] = useState<boolean>(() => {
    if (typeof window === 'undefined') return false;
    return window.matchMedia('(prefers-color-scheme: dark)').matches;
  });
  const [themeOverrideActive, setThemeOverrideActive] = useState(true);
  const [localeOverrideActive, setLocaleOverrideActive] = useState(true);

  const setWaiting = useCallback((id: string | null) => {
    waitingAgentRef.current = id;
    setWaitingAgent(id);
  }, []);

  const setDrawer = useCallback(
    (next: DrawerState | ((curr: DrawerState) => DrawerState)) => {
      const resolved = typeof next === 'function' ? next(drawerRef.current) : next;
      drawerRef.current = resolved;
      setDrawerState(resolved);
    },
    [],
  );

  const reportDraft = useCallback((id: string, dirty: boolean) => {
    draftsRef.current.set(id, dirty);
    if (!draftsRef.current.dirty) setPendingLeave(null);
  }, []);

  const stayInDraft = useCallback(() => setPendingLeave(null), []);

  const leaveDraft = useCallback(() => {
    const act = pendingLeave;
    draftsRef.current.clear();
    setPendingLeave(null);
    act?.();
    return drawerRef.current === null;
  }, [pendingLeave]);

  /** Everything that takes the drawer away goes through here, so a draft is never lost in silence. */
  const guardLeave = useCallback((action: () => void) => {
    if (drawerRef.current && draftsRef.current.dirty) {
      setPendingLeave(() => action);
      return;
    }
    setPendingLeave(null);
    action();
  }, []);

  useEffect(() => {
    const view: WorkspaceViewState = { tab, extView, vendorView, settingsSection };
    currentViewRef.current = view;
    workspaceMemoryRef.current = rememberWorkspaceView(
      workspaceMemoryRef.current,
      activeWorkspaceRef.current,
      view,
    );
  }, [tab, extView, vendorView, settingsSection]);

  const commitSnapshot = useCallback(
    (next: UiSnapshot, opts?: { skipWaitingHandoff?: boolean }) => {
      setSnapshot(next);

      const hasWaitingVendor = next.vendors.some((v) => v.fetchState === 'waiting');
      const workspaceChanged = next.workspace.active !== activeWorkspaceRef.current;
      const current = drawerRef.current;
      if (current?.kind === 'plugin-companion' && !next.plugins.some((p) => p.id === current.id && p.companion)) {
        setDrawer(null);
      }
      const freshError =
        !workspaceChanged && next.lastError !== null && next.lastError !== prevLastErrorRef.current;
      const waitingFetchSettled =
        !workspaceChanged && fetchSettledEmpty(prevWaitingVendorFetchRef.current, next.vendors);
      prevLastErrorRef.current = next.lastError;
      prevWaitingVendorFetchRef.current = hasWaitingVendor;

      if (workspaceChanged) {
        const fromId = activeWorkspaceRef.current;
        const toId = next.workspace.active;
        const { nextMemory, nextView } = transitionWorkspaceView(
          workspaceMemoryRef.current,
          fromId,
          currentViewRef.current,
          toId,
        );
        workspaceMemoryRef.current = nextMemory;
        activeWorkspaceRef.current = toId;
        currentViewRef.current = nextView;
        prevAgentIdsRef.current = null;
        setWaiting(null);
        setDrawer(null);
        draftsRef.current.clear();
        setPendingLeave(null);
        setRestoredNotice(null);
        setTab(nextView.tab);
        setExtView(nextView.extView);
        setVendorView(nextView.vendorView);
        setSettingsSection(nextView.settingsSection);
      }

      if (!opts?.skipWaitingHandoff) {
        const handoff = resolveWaitingAgentHandoff(waitingAgentRef.current, next.choices.length);
        if (handoff.transitioned) {
          setWaiting(handoff.nextWaitingAgent);
          if (handoff.nextTab) setTab(handoff.nextTab);
          setDrawer(handoff.nextDrawer);
        } else if (
          shouldClearBackgroundWaitingAgent({
            waitingAgent: waitingAgentRef.current,
            currentDrawer: drawerRef.current,
            nextChoicesCount: next.choices.length,
            freshError,
            waitingFetchSettled,
          })
        ) {
          setWaiting(null);
        }
      }

    if (next.loaded) {
      const prev = prevAgentIdsRef.current;
      const currIds = new Set(next.agents.map((a) => a.id));
      prevAgentIdsRef.current = currIds;
      if (prev !== null && currIds.size === prev.size + 1) {
        let allPrevPresent = true;
        for (const id of prev) {
          if (!currIds.has(id)) {
            allPrevPresent = false;
            break;
          }
        }
        if (allPrevPresent) {
          const added = next.agents.find((a) => !prev.has(a.id));
          if (added) setRestoredNotice({ key: 'toast.agentAdded', name: added.name });
        }
      }
    }

      if (next.lastError) {
        turningOffRef.current.clear();
      } else if (turningOffRef.current.size > 0) {
        for (const id of [...turningOffRef.current]) {
          const a = next.agents.find((x) => x.id === id);
          if (a && a.takeover === 'off') {
            turningOffRef.current.delete(id);
            setRestoredNotice({ key: 'toast.agentDisabled', name: a.name });
          }
        }
      }
    },
    [setDrawer, setWaiting],
  );

  const apply = useCallback(
    (next: Promise<UiSnapshot>) => {
      void next.then((snap) => commitSnapshot(snap));
    },
    [commitSnapshot],
  );

  useEffect(() => {
    if (typeof window === 'undefined' || !window.matchMedia) return;
    const mq = window.matchMedia('(prefers-color-scheme: dark)');
    const onChange = (e: MediaQueryListEvent) => setSystemDark(e.matches);
    mq.addEventListener('change', onChange);
    return () => mq.removeEventListener('change', onChange);
  }, []);

  const effectiveOverride = themeOverrideActive ? snapshot.themeOverride : null;
  const themeMode = effectiveOverride ?? snapshot.prefs.appearanceMode;
  const effectiveLocaleOverride = localeOverrideActive ? snapshot.localeOverride : null;
  const localeMode: LocalePreference = effectiveLocaleOverride ?? snapshot.prefs.locale;
  const activeLocale: Locale = effectiveLocaleOverride ?? snapshot.prefs.resolvedLocale;
  const favorites = snapshot.prefs.favoriteModels;
  const hiddenAgents = snapshot.prefs.hiddenAgents ?? EMPTY_LIST;
  const handleThemeMode = useCallback(
    (mode: 'system' | 'light' | 'dark') => {
      setThemeOverrideActive(false);
      apply(bridge.prefsSave({ appearanceMode: mode }));
    },
    [apply],
  );
  const handleLocaleMode = useCallback(
    (mode: LocalePreference) => {
      setLocaleOverrideActive(false);
      apply(bridge.prefsSave({ locale: mode }));
    },
    [apply],
  );
  const handleFavoritesChange = useCallback(
    (favs: string[]) => apply(bridge.prefsSave({ favoriteModels: favs })),
    [apply],
  );
  const handleHideAgent = useCallback(
    (id: string) => {
      const lower = id.toLowerCase();
      if (!hiddenAgents.some((x) => x.toLowerCase() === lower)) {
        apply(bridge.prefsSave({ hiddenAgents: [...hiddenAgents, id] }));
      }
      setDrawer((curr) =>
        curr && (curr.kind === 'new-agent' || curr.kind === 'agent') && curr.id === id ? null : curr,
      );
    },
    [hiddenAgents, apply, setDrawer],
  );
  const handleShowAgent = useCallback(
    (id: string) => {
      const lower = id.toLowerCase();
      const next = hiddenAgents.filter((x) => x.toLowerCase() !== lower);
      if (next.length !== hiddenAgents.length) {
        apply(bridge.prefsSave({ hiddenAgents: next }));
      }
    },
    [hiddenAgents, apply],
  );

  const dark =
    themeMode === 'dark' ? true : themeMode === 'light' ? false : systemDark;

  useEffect(() => {
    const root = document.documentElement;
    if (dark) root.classList.add('dark');
    else root.classList.remove('dark');
  }, [dark]);

  useEffect(() => {
    const root = document.documentElement;
    if (snapshot.prefs.reduceMotion) root.dataset.reduceMotion = 'true';
    else delete root.dataset.reduceMotion;
  }, [snapshot.prefs.reduceMotion]);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let cancelled = false;

    void bridge
      .onSnapshot((next) => {
        if (!cancelled) commitSnapshot(next);
      })
      .then((fn) => {
        if (cancelled) fn();
        else unlisten = fn;
      })
      .catch(() => {});

    // Notify Rust host right after React commits the first DOM tree (avoiding hidden-window RAF pause on macOS).
    const clearInitialFocus = () => {
      if (document.activeElement instanceof HTMLElement && document.activeElement.closest('[data-slot="nav-rail"]')) {
        document.activeElement.blur();
      }
    };
    const onWinFocus = () => window.setTimeout(clearInitialFocus, 0);
    window.addEventListener('focus', onWinFocus, { once: true });

    const timer = window.setTimeout(() => {
      clearInitialFocus();
      void bridge
        .uiReady()
        .then((initial) => {
          if (!cancelled) commitSnapshot(initial);
          window.setTimeout(clearInitialFocus, 40);
        })
        .catch(() => {});
    }, 30);

    return () => {
      cancelled = true;
      window.removeEventListener('focus', onWinFocus);
      window.clearTimeout(timer);
      unlisten?.();
    };
  }, [commitSnapshot]);

  useEffect(() => {
    let stop: (() => void) | undefined;
    let gone = false;
    void bridge
      .onNavigate((nav) => {
        const p = nav.page?.toLowerCase();
        if (!p) return;
        if (p === 'agents') setTab('agents');
        else if (p === 'tools' || p === 'ext' || p === 'matrix' || p === 'mcp' || p === 'skills') setTab('ext');
        else if (p === 'models' || p === 'vendors' || p === 'prov') setTab('prov');
        else if (p === 'live' || p === 'requests') setTab('live');
        else if (p === 'usage' || p === 'use') setTab('use');
        else if (p === 'settings:general' || p === 'general' || p === 'app') {
          setTab('set');
          setSettingsSection('general');
        } else if (p === 'settings:network' || p === 'network') {
          setTab('set');
          setSettingsSection('network');
        } else if (p === 'settings:sync' || p === 'sync') {
          setTab('set');
          setSettingsSection('sync');
        } else if (p === 'update' || p === 'ota') {
          setTab('set');
          setSettingsSection('general');
          void bridge.otaCheck().then(commitSnapshot);
        } else if (p === 'settings' || p === 'set' || p === 'plugins') setTab('set');
      })
      .then((fn) => (gone ? fn() : (stop = fn)));
    return () => {
      gone = true;
      stop?.();
    };
  }, [commitSnapshot]);

  useEffect(() => {
    let stop: (() => void) | undefined;
    let gone = false;
    void bridge
      .onDrag((event) => {
        if (activeWorkspaceRef.current !== 'local') {
          setDropping(false);
          return;
        }
        setDropping(event.type === 'enter' || event.type === 'over');
        if (event.type !== 'drop' || event.paths.length === 0) return;
        const { paths } = event;
        guardLeave(() => {
          setTab('ext');
          setWaiting(null);
          setDrawer({ kind: 'new-ext', paths });
        });
      })
      .then((fn) => (gone ? fn() : (stop = fn)));
    return () => {
      gone = true;
      stop?.();
    };
  }, [guardLeave, setDrawer, setWaiting]);

  // The message stands in the middle of the part of the page that is not covered.
  const covered = drawer !== null;
  useEffect(() => {
    document.documentElement.style.setProperty('--toast-shift', covered ? `${NAV_W - DRAWER_W}px` : `${NAV_W}px`);
  }, [covered]);

  const openDrawer = useCallback(
    (next: DrawerState) => {
      if (isSameDrawer(drawerRef.current, next)) return;
      guardLeave(() => {
        setWaiting(resolveWaitingAgentOnDrawerOpen(waitingAgentRef.current, next));
        setDrawer(next);
      });
    },
    [guardLeave, setDrawer, setWaiting],
  );

  const closeDrawer = useCallback(() => {
    guardLeave(() => {
      setDrawer(null);
      setWaiting(null);
    });
    return drawerRef.current === null;
  }, [guardLeave, setDrawer, setWaiting]);

  const handleVendorSettingsSaved = useCallback(
    (next: UiSnapshot, source: VendorSettingsSaveSource): boolean => {
      const sameWorkspace = next.workspace.active === activeWorkspaceRef.current;
      const wasOpen = drawerRef.current !== null;
      const outcome = resolvePostVendorSettingsSave({
        currentDrawer: drawerRef.current,
        sourceDrawer: source,
        waitingAgent: sameWorkspace ? waitingAgentRef.current : null,
        nextChoicesCount: next.choices.length,
      });
      commitSnapshot(next, { skipWaitingHandoff: true });
      if (sameWorkspace) {
        setWaiting(outcome.nextWaitingAgent);
        if (outcome.nextTab) setTab(outcome.nextTab);
        setDrawer(outcome.nextDrawer);
        return outcome.closed;
      }
      return wasOpen;
    },
    [commitSnapshot, setDrawer, setWaiting],
  );

  /** Closes the drawer a new entry was made in, unless it already gave way to something else. */
  const finishCreate = useCallback(
    (source: 'new-vendor' | 'new-ext'): boolean => {
      if (drawerRef.current?.kind !== source) return false;
      setDrawer(null);
      return true;
    },
    [setDrawer],
  );

  const goTab = useCallback(
    (next: TabKey, toolsView?: string) => {
      guardLeave(() => {
        if (next === 'ext' && toolsView) setExtView(toolsView);
        setTab(next);
        setDrawer(null);
        setWaiting(null);
      });
    },
    [guardLeave, setDrawer, setWaiting],
  );

  const hasModels = snapshot.choices.length > 0;
  const handleTurn = useCallback(
    async (pluginId: string, on: boolean, confirmed = false) => {
      const target = snapshot.agents.find((a) => a.id === pluginId);
      if (on && !hasModels && (target?.syncModels ?? true)) {
        guardLeave(() => {
          setWaiting(pluginId);
          setDrawer({ kind: 'new-vendor' });
        });
        return;
      }
      if (on && !confirmed && target && !target.backedUp) {
        guardLeave(() => setDrawer({ kind: 'agent', id: pluginId, confirming: true }));
        return;
      }
      if (!on) turningOffRef.current.add(pluginId);
      else turningOffRef.current.delete(pluginId);
      const next = await bridge.agentTurn(pluginId, on);
      commitSnapshot(next);
      if (on && confirmed) {
        setDrawer((curr) => (curr?.kind === 'agent' && curr.id === pluginId ? null : curr));
      }
    },
    [hasModels, snapshot.agents, guardLeave, setDrawer, setWaiting, commitSnapshot],
  );

  const handleAddKey = useCallback(
    async (plugin: string, id: string, key: string) => {
      commitSnapshot(await bridge.vendorAddKey(plugin, id, key));
    },
    [commitSnapshot],
  );

  const handleSaveAddress = useCallback(
    async (plugin: string, id: string, name: string, address: string, protocol: string) => {
      commitSnapshot(await bridge.vendorSaveAddress(plugin, id, name, address, protocol));
    },
    [commitSnapshot],
  );

  const handleAddAddress = useCallback(
    async (template: string, name: string, address: string, protocol: string, key: string) => {
      const res = await bridge.vendorAddAddress(template, name, address, protocol, key);
      commitSnapshot(res.snapshot);
      return res;
    },
    [commitSnapshot],
  );

  const handleUndo = useCallback((token: string) => apply(bridge.undoRemove(token)), [apply]);

  useEffect(() => {
    if (snapshot.pendingUndos.length === 0) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (!(e.metaKey || e.ctrlKey) || e.shiftKey || e.key.toLowerCase() !== 'z') return;
      const el = document.activeElement;
      if (
        el instanceof HTMLInputElement ||
        el instanceof HTMLTextAreaElement ||
        (el instanceof HTMLElement && el.isContentEditable)
      ) {
        return;
      }
      const latest = snapshot.pendingUndos[snapshot.pendingUndos.length - 1];
      if (!latest) return;
      e.preventDefault();
      handleUndo(latest.token);
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [snapshot.pendingUndos, handleUndo]);

  const handleSyncIndex = useCallback(() => apply(bridge.pluginSyncIndex()), [apply]);
  const handleLookInto = useCallback((id: string) => apply(bridge.pluginLookInto(id)), [apply]);
  const handleConfirmInstall = useCallback(() => apply(bridge.pluginConfirmInstall()), [apply]);
  const handleClearGetting = useCallback(() => apply(bridge.pluginClearGetting()), [apply]);
  const handleClearError = useCallback(() => apply(bridge.clearError()), [apply]);
  const handleClearNotice = useCallback(() => apply(bridge.clearNotice()), [apply]);
  const handleLoadUsage = useCallback((range: string) => apply(bridge.usageLoad(range)), [apply]);
  const handleRefreshLive = useCallback(() => apply(bridge.usageLoad('today')), [apply]);
  const handleNetworkLoad = useCallback(() => apply(bridge.networkLoad()), [apply]);

  const handleInstallUsage = useCallback(
    (pluginId: string | null) => {
      if (pluginId) {
        openDrawer({ kind: 'plugin', id: pluginId, title: translate(activeLocale, 'app.plugin.usageTitle') });
      } else {
        goTab('set');
      }
    },
    [activeLocale, openDrawer, goTab],
  );

  const handleGoRoutes = useCallback(() => {
    guardLeave(() => {
      setTab('prov');
      setVendorView('routes');
      setDrawer(null);
      setWaiting(null);
    });
  }, [guardLeave, setDrawer, setWaiting]);

  const isRemote = snapshot.workspace.active !== 'local';
  const visibleNav = isRemote ? NAV.filter((n) => n.key !== 'agents') : NAV;
  const activeTab: TabKey = isRemote && tab === 'agents' ? 'prov' : tab;
  const activeNavItem = visibleNav.find((n) => n.key === activeTab);
  const title = translate(activeLocale, activeNavItem ? activeNavItem.labelKey : 'nav.set');
  const t: TranslateFn = (key, ...args) => translate(activeLocale, key, ...args);

  const localGateway = snapshot.workspace.localGateway;
  const gatewayMissing = !isRemote && localGateway !== undefined && localGateway.status !== 'available';
  /** Settings has its own row for installing the gateway. */
  const installsBelow = gatewayMissing && activeTab === 'set' && settingsSection === 'general';
  const appVersion = snapshot.ota.gui?.currentVersion || snapshot.ota.currentVersion;

  const handleSelectWorkspace = useCallback(
    (target: string) => {
      guardLeave(() => {
        setDrawer(null);
        setWaiting(null);
        apply(bridge.workspaceSelect(target));
      });
    },
    [guardLeave, setDrawer, setWaiting, apply],
  );

  const handleManageWorkspaces = useCallback(() => {
    guardLeave(() => {
      setTab('set');
      setSettingsSection('sync');
      setDrawer(null);
      setWaiting(null);
    });
  }, [guardLeave, setDrawer, setWaiting]);

  return (
    <I18nProvider locale={activeLocale}>
    <DraftContext value={reportDraft}>
    <div data-shell className="flex h-screen w-screen overflow-clip bg-sidebar text-foreground">
      <ScrollArea className="h-full shrink-0">
      <NavRail
        aria-label={translate(activeLocale, 'nav.mainLabel')}
        collapsible="none"
        expandedWidth={NAV_W}
        data-tauri-drag-region
        className="h-auto min-h-screen overflow-visible rounded-none bg-sidebar bg-none ring-0 dark:ring-0"
      >
        <NavRail.Header
          data-tauri-drag-region
          className="flex-col items-stretch gap-1.5 bg-sidebar bg-none px-0 pb-2"
        >
          {IS_MAC ? <div data-tauri-drag-region className="h-7 w-full" /> : null}
          <div
            data-tauri-drag-region
            data-t="app-brand"
            className="flex flex-col px-2.5 pt-1 pb-0.5 leading-tight select-none"
          >
            <span data-tauri-drag-region className="truncate text-[14px] font-semibold tracking-[-0.015em]">
              ZenPie
            </span>
            {appVersion ? (
              <span
                data-tauri-drag-region
                title={`v${appVersion}`}
                className="mt-0.5 truncate text-[12px] text-muted-foreground tabular-nums"
              >
                v{appVersion}
              </span>
            ) : null}
          </div>
          <WorkspaceSwitcher
            workspace={snapshot.workspace}
            service={snapshot.service}
            onSelect={handleSelectWorkspace}
            onManage={handleManageWorkspaces}
          />
        </NavRail.Header>
        <NavRail.Content data-tauri-drag-region>
          <NavRail.Group>
            {visibleNav.map((item) => (
              <NavRail.Item
                key={item.key}
                icon={item.icon}
                active={activeTab === item.key}
                data-t={`nav:${item.key}`}
                onClick={() => goTab(item.key)}
              >
                {translate(activeLocale, item.labelKey)}
              </NavRail.Item>
            ))}
          </NavRail.Group>
        </NavRail.Content>
        <div data-tauri-drag-region className="min-h-4 flex-1" />
        <NavRail.Footer data-tauri-drag-region className="bg-sidebar bg-none">
          <NavRail.Item
            icon={<SettingsIcon />}
            active={activeTab === 'set'}
            data-t="nav:set"
            onClick={() => goTab('set')}
          >
            {translate(activeLocale, 'nav.set')}
          </NavRail.Item>
        </NavRail.Footer>
      </NavRail>
      </ScrollArea>

      <div className="relative flex min-w-0 flex-1 flex-col overflow-clip border-l bg-background">
        <header
          data-tauri-drag-region
          className={`flex h-[62px] shrink-0 items-center justify-between gap-3 border-b pl-7 ${IS_WINDOWS ? 'pr-4' : 'pr-7'}`}
        >
          <h1 data-tauri-drag-region className="text-[19px] font-semibold tracking-[-0.01em] select-none">
            {title}
          </h1>
          {IS_WINDOWS ? (
            <button
              type="button"
              data-t="window-close"
              aria-label={translate(activeLocale, 'nav.closeWindow')}
              onClick={() => void bridge.closeWindow()}
              className="flex size-8 items-center justify-center rounded-lg text-muted-foreground outline-none transition-colors duration-150 hover:bg-destructive/12 hover:text-destructive focus-visible:ring-2 focus-visible:ring-ring active:scale-95 motion-reduce:transition-none"
            >
              <XIcon className="size-4" strokeWidth={1.75} />
            </button>
          ) : null}
        </header>

        <main className="flex min-h-0 flex-1 flex-col">
          {(snapshot.service === 'stopped' || snapshot.service === 'disconnected') && !installsBelow ? (
            <div className="shrink-0 px-7 pt-3">
              {gatewayMissing ? (
                <Notice
                  tone={localGateway.status === 'install_failed' ? 'danger' : 'muted'}
                  action={
                    <Button
                      size="sm"
                      variant="secondary"
                      data-t="install-local-gateway"
                      aria-label={installGatewayLabel(localGateway, t)}
                      loading={localGateway.status === 'installing'}
                      className="-my-1.5"
                      onClick={() => apply(bridge.installLocalGateway())}
                    >
                      {installGatewayLabel(localGateway, t)}
                    </Button>
                  }
                >
                  {localGatewayText(localGateway, t, 'app.gateway.missing')}
                </Notice>
              ) : (
                <Notice
                  tone="danger"
                  action={
                    isRemote ? (
                      <Button
                        size="sm"
                        variant="secondary"
                        data-t="switch-local-banner"
                        className="-my-1.5"
                        onClick={() => handleSelectWorkspace('local')}
                      >
                        {translate(activeLocale, 'app.service.switchLocal')}
                      </Button>
                    ) : (
                      <Button
                        size="sm"
                        variant="secondary"
                        data-t="restart-daemon"
                        className="-my-1.5"
                        onClick={() => void bridge.restartDaemon()}
                      >
                        {translate(activeLocale, 'app.service.start')}
                      </Button>
                    )
                  }
                >
                  {isRemote
                    ? translate(activeLocale, 'app.service.remoteDisconnected')
                    : translate(activeLocale, 'app.service.stopped')}
                </Notice>
              )}
            </div>
          ) : null}
          {activeTab === 'ext' ? (
            <div className="min-h-0 flex-1">
              <ToolsPage
                key={snapshot.workspace.active}
                snapshot={snapshot}
                drawer={drawer}
                view={extView}
                onView={(view) => {
                  guardLeave(() => {
                    setExtView(view);
                    setDrawer(null);
                    setWaiting(null);
                  });
                }}
                onOpenDrawer={openDrawer}
                onGoAgents={() => goTab('agents')}
                onSwitchLocal={() => handleSelectWorkspace('local')}
                apply={apply}
              />
            </div>
          ) : (
            <Scroll at={activeTab} className="flex-1" inset="px-7 pb-10">
              {activeTab === 'agents' ? (
                <AgentsPage
                  key={snapshot.workspace.active}
                  snapshot={snapshot}
                  drawer={drawer}
                  favorites={favorites}
                  hiddenAgents={hiddenAgents}
                  onFavoritesChange={handleFavoritesChange}
                  onHideAgent={handleHideAgent}
                  onOpenDrawer={openDrawer}
                  onRestartDaemon={() => void bridge.restartDaemon()}
                  onTurn={(id, on) => void handleTurn(id, on)}
                  onChooseModel={(id, m) => apply(bridge.agentChooseModel(id, m))}
                  onSetEffort={(id, e) => apply(bridge.agentSetEffort(id, e))}
                  onSyncIndex={handleSyncIndex}
                  onGoTools={() => goTab('ext')}
                  onGoRoutes={handleGoRoutes}
                  onGoAddVendor={() =>
                    guardLeave(() => {
                      setTab('prov');
                      setVendorView('vendors');
                      setDrawer({ kind: 'new-vendor' });
                    })
                  }
                />
              ) : activeTab === 'prov' ? (
                <VendorsPage
                  key={snapshot.workspace.active}
                  snapshot={snapshot}
                  view={vendorView}
                  onView={(view) =>
                    guardLeave(() => {
                      setVendorView(view);
                      setDrawer(null);
                      setWaiting(null);
                    })
                  }
                  drawer={drawer}
                  onOpenDrawer={openDrawer}
                  onOfferModels={(plugin, id, models, on) =>
                    apply(bridge.vendorOfferModels(plugin, id, models, on))
                  }
                  onSaveRouter={(routes, def) => apply(bridge.routerSave(routes, def))}
                  onSetDirectModels={(models, on) =>
                    apply(bridge.routerSetDirectModels(models, on))
                  }
                  onInstallRouter={(pluginId) => {
                    openDrawer({
                      kind: 'plugin',
                      id: pluginId,
                      title: translate(activeLocale, 'app.plugin.routerTitle'),
                    });
                  }}
                />
              ) : activeTab === 'live' ? (
                <LivePage
                  key={snapshot.workspace.active}
                  snapshot={snapshot}
                  onRefresh={handleRefreshLive}
                  onInstallUsage={handleInstallUsage}
                />
              ) : activeTab === 'use' ? (
                <UsagePage
                  key={snapshot.workspace.active}
                  snapshot={snapshot}
                  onLoadRange={handleLoadUsage}
                  onClearHistory={() => apply(bridge.usageClear())}
                  onInstallUsage={handleInstallUsage}
                />
              ) : (
                <SettingsPage
                  snapshot={snapshot}
                  section={settingsSection}
                  onSection={(section) => {
                    if (section === settingsSection) return;
                    guardLeave(() => {
                      setSettingsSection(section);
                      setDrawer(null);
                    });
                  }}
                  managedPlugin={drawer?.kind === 'plugin-companion' ? drawer.id : null}
                  onManagePlugin={(id) => openDrawer(id ? { kind: 'plugin-companion', id } : null)}
                  themeMode={themeMode}
                  onThemeMode={handleThemeMode}
                  localeMode={localeMode}
                  onLocaleMode={handleLocaleMode}
                  onSyncIndex={handleSyncIndex}
                  onApplyUpdates={() => apply(bridge.pluginApplyUpdates())}
                  onTogglePlugin={(id, host, on) => apply(bridge.pluginSetEnabled(id, host, on))}
                  onRemovePlugin={(id, host) => apply(bridge.pluginRemove(id, host))}
                  onNetworkLoad={handleNetworkLoad}
                  onNetworkSave={(t, np, url) => apply(bridge.networkSave(t, np, url))}
                  onNetworkTest={(t, np, url) => apply(bridge.networkTest(t, np, url))}
                  onSelectWorkspace={handleSelectWorkspace}
                  onRemoveWorkspace={(id) => apply(bridge.workspaceRemove(id))}
                  onProbeRemote={(args) => bridge.workspaceProbeRemote(args).then(commitSnapshot)}
                  onConnectRemote={(args) => bridge.workspaceConnectRemote(args).then(commitSnapshot)}
                  onOtaCheck={() => apply(bridge.otaCheck())}
                  onOtaSetPrefs={(patch) => apply(bridge.otaSetPrefs(patch))}
                  onOtaDownload={(target) => apply(bridge.otaDownload(target))}
                  onOtaApply={(target) => apply(bridge.otaApply(target))}
                  onInstallLocalGateway={() => apply(bridge.installLocalGateway())}
                  onOpenExternalUrl={(url) => void bridge.openExternalUrl(url)}
                  onSyncAction={(action) => apply(bridge.syncAction(action))}
                  onSavePrefs={(patch) => apply(bridge.prefsSave(patch))}
                  onSetAutostart={(on) => apply(bridge.setAutostart(on))}
                  onCliInstall={(install) => apply(bridge.cliInstall(install))}
                  onOpenLogsDir={() => void bridge.openLogsDir()}
                  onClearCache={() => apply(bridge.clearCache())}
                  onRestartDaemon={() => void bridge.restartDaemon()}
                />
              )}
            </Scroll>
          )}
        </main>

        <DrawerHost
          drawer={drawer}
          snapshot={snapshot}
          forAgent={snapshot.agents.find((a) => a.id === waitingAgent)?.name}
          favorites={favorites}
          hiddenAgents={hiddenAgents}
          onFavoritesChange={handleFavoritesChange}
          onHideAgent={handleHideAgent}
          onShowAgent={handleShowAgent}
          onClose={closeDrawer}
          apply={apply}
          onExtView={setExtView}
          onGoTools={() => goTab('ext', drawer?.kind === 'plugin-companion' ? 'mcp' : undefined)}
          onOpenDrawer={openDrawer}
          onChooseModel={(id, m) => apply(bridge.agentChooseModel(id, m))}
          onSetEffort={(id, e) => apply(bridge.agentSetEffort(id, e))}
          onUpdatePolicy={(pluginId, patch) => apply(bridge.agentUpdatePolicy({ pluginId, ...patch }))}
          onTurn={(id, on) => void handleTurn(id, on, true)}
          onOfferModels={(plugin, id, models, on) =>
            apply(bridge.vendorOfferModels(plugin, id, models, on))
          }
          onAddKey={handleAddKey}
          onSetStrategy={(plugin, pool, strategy) =>
            apply(bridge.vendorSetStrategy(plugin, pool, strategy))
          }
          onSaveAddress={handleSaveAddress}
          onAddAddress={handleAddAddress}
          onScheduleRemove={(plugin, id, keyId, label) =>
            apply(bridge.vendorScheduleRemove(plugin, id, keyId, label))
          }
          onSnapshot={commitSnapshot}
          onVendorSettingsSaved={handleVendorSettingsSaved}
          onSyncIndex={handleSyncIndex}
          onLookInto={handleLookInto}
          onConfirmInstall={handleConfirmInstall}
          onClearGetting={handleClearGetting}
          onPluginInstalled={(pluginId) => {
            if (pluginId === snapshot.usageStatus?.pluginId) {
              handleRefreshLive();
            }
          }}
          onOpenExternalUrl={(url) => void bridge.openExternalUrl(url)}
          onCreated={finishCreate}
          pendingLeave={pendingLeave !== null}
          onStay={stayInDraft}
          onLeave={leaveDraft}
        />
      </div>

      {dropping ? (
        <div className="pointer-events-none fixed inset-3 z-50 grid place-items-center overflow-clip rounded-xl border-2 border-dashed border-foreground/40 bg-background/90">
          <Grain />
          <span className="relative flex items-center gap-3 text-[17px] font-semibold">
            <WrenchIcon className="size-5" />
            {translate(activeLocale, 'app.dropTools')}
          </span>
        </div>
      ) : null}

      <ToastSync
        snapshot={snapshot}
        restored={restoredNotice}
        onClearRestored={() => setRestoredNotice(null)}
        onUndo={handleUndo}
        onClearError={handleClearError}
        onClearNotice={handleClearNotice}
      />
    </div>
    </DraftContext>
    </I18nProvider>
  );
}

export function App() {
  return (
    <Toast.Provider position="bottom-center" effect="timer" limit={3}>
      <DesktopShell />
    </Toast.Provider>
  );
}
