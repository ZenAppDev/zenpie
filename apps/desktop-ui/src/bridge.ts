import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import { getCurrentWebview, type DragDropEvent } from '@tauri-apps/api/webview';
import { translate } from './i18n';
import { CHANGES, FOUND_IN, SAMPLE, WORST } from './sample';
import type {
  AddAddressResult,
  Locale,
  UiAdded,
  UiAuthFinishResult,
  UiAuthStart,
  UiFileChange,
  UiKit,
  UiLook,
  UiLoopbackPoll,
  UiMcpOAuthFinish,
  UiMcpOAuthStart,
  UiPluginSettings,
  UiRoute,
  UiSnapshot,
  UiTestConnectionResult,
  UiTraceInspection,
  UiWanted,
} from './types';

const inApp = typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
const sample = !inApp && new URLSearchParams(location.search).get('data') === 'worst' ? WORST : SAMPLE;

function sampleLocale(): Locale {
  if (typeof document !== 'undefined' && document.documentElement.lang === 'en-US') {
    return 'en-US';
  }
  return sample.prefs.resolvedLocale;
}

/** Asks the app, or answers with the sample where there is no app. */
async function ask<T>(command: string, args: Record<string, unknown>, otherwise: T): Promise<T> {
  return inApp ? invoke<T>('dispatch', { cmd: command, args }) : otherwise;
}

/** A command that answers with the new state. */
function act(command: string, args: Record<string, unknown> = {}): Promise<UiSnapshot> {
  return ask(command, args, sample);
}

export const bridge = {
  uiReady: () => act('ui_ready'),

  async onSnapshot(cb: (snapshot: UiSnapshot) => void): Promise<UnlistenFn> {
    if (!inApp) return () => {};
    return listen<UiSnapshot>('zenpie:snapshot', (event) => cb(event.payload));
  },

  async onNavigate(
    cb: (nav: { page?: string | null; agent?: string | null; trace?: string | null }) => void,
  ): Promise<UnlistenFn> {
    if (!inApp) return () => {};
    return listen<{ page?: string | null; agent?: string | null; trace?: string | null }>(
      'zenpie:navigate',
      (event) => cb(event.payload),
    );
  },

  /** Files and folders that are dragged over the window and dropped on it. */
  async onDrag(cb: (event: DragDropEvent) => void): Promise<UnlistenFn> {
    if (!inApp) return () => {};
    return getCurrentWebview().onDragDropEvent((event) => cb(event.payload));
  },

  restartDaemon: () => ask<void>('restart_daemon', {}, undefined),

  agentTurn: (pluginId: string, on: boolean) => act('agent_turn', { pluginId, on }),
  agentChooseModel: (pluginId: string, modelId: string) => act('agent_choose_model', { pluginId, modelId }),
  agentSetFallback: (pluginId: string, fallbackModelId: string | null) =>
    act('agent_set_fallback', { pluginId, fallbackModelId }),
  agentSetEffort: (pluginId: string, effort: string | null) => act('agent_set_effort', { pluginId, effort }),
  agentUpdatePolicy: (args: {
    pluginId: string;
    yoloMode?: boolean;
    syncModels?: boolean;
    syncMcp?: boolean;
    syncSkills?: boolean;
    syncRules?: boolean;
  }) => act('agent_update_policy', args),
  /** What is changed in the agent's files, or would be when it is turned on. */
  agentChanges: (pluginId: string) => ask<UiFileChange[]>('agent_changes', { pluginId }, CHANGES),

  vendorOfferModels: (plugin: string, id: string, models: string[], on: boolean) =>
    act('vendor_offer_models', { plugin, id, models, on }),
  vendorAddKey: (plugin: string, id: string, key: string) => act('vendor_add_key', { plugin, id, key }),
  vendorSetStrategy: (plugin: string, pool: string, strategy: string) =>
    act('vendor_set_strategy', { plugin, pool, strategy }),
  vendorSaveAddress: (plugin: string, id: string, name: string, address: string, protocol: string) =>
    act('vendor_save_address', { plugin, id, name, address, protocol }),
  vendorAddAddress: (template: string, name: string, address: string, protocol: string, key: string) =>
    ask<AddAddressResult>(
      'vendor_add_address',
      { template, name, address, protocol, key },
      { plugin: sample.vendors[0].plugin, id: sample.vendors[0].id, snapshot: sample },
    ),
  vendorScheduleRemove: (plugin: string, id: string, keyId: number | null, label: string) =>
    act('vendor_schedule_remove', { plugin, id, keyId, label }),
  vendorAuthStart: (plugin: string, provider: string, method: string) =>
    ask<UiAuthStart>(
      'vendor_auth_start',
      { plugin, provider, method },
      {
        authId: 'sample-auth',
        method,
        mode: 'device_code',
        verificationUri: 'https://example.com/device',
        userCode: 'ABCD-1234',
        instructions: null,
        intervalSecs: 5,
        hostCodeVerifier: null,
        redirectOrigin: null,
        loopbackHandleId: null,
        loopbackPort: null,
        loopbackError: null,
        localImport: null,
      },
    ),
  vendorAuthPollLoopback: (handleId: string) =>
    ask<UiLoopbackPoll>('vendor_auth_poll_loopback', { handleId }, { status: 'pending' }),
  vendorAuthCancelLoopback: (handleId: string | null = null) =>
    ask<void>('vendor_auth_cancel_loopback', { handleId }, undefined),
  vendorAuthFinish: (args: {
    plugin: string;
    provider: string;
    authId: string;
    input: string;
    label: string;
    hostCodeVerifier: string | null;
    redirectOrigin: string | null;
  }) =>
    ask<UiAuthFinishResult>('vendor_auth_finish', args, {
      kind: 'done',
      message: translate(sampleLocale(), 'app.sample.authDone'),
      snapshot: sample,
    }),
  vendorAuthFinishLocalImport: (args: {
    plugin: string;
    provider: string;
    authId: string;
    sessionId: string;
    sourceId: string;
    label: string;
  }) =>
    ask<UiAuthFinishResult>('vendor_auth_finish_local_import', args, {
      kind: 'done',
      message: translate(sampleLocale(), 'app.sample.localImported'),
      snapshot: sample,
    }),
  vendorAuthGrantAndFinish: (grantToken: string) =>
    ask<UiAuthFinishResult>('vendor_auth_grant_and_finish', { grantToken }, {
      kind: 'done',
      message: translate(sampleLocale(), 'app.sample.grantedAndDone'),
      snapshot: sample,
    }),
  vendorLoadSettings: (plugin: string) =>
    ask<UiPluginSettings>(
      'vendor_load_settings',
      { plugin },
      {
        plugin,
        module: 'default',
        title: null,
        description: null,
        fields: [],
        values: {},
        grantedHosts: [],
        manifestHosts: [],
        allowPrivateNetwork: false,
        hasTestAction: false,
        statusSummary: null,
      },
    ),
  vendorSaveSettings: (args: {
    plugin: string;
    provider: string | null;
    module: string;
    values: Record<string, unknown>;
    grantedHosts: string[] | null;
  }) => act('vendor_save_settings', args),
  vendorTestConnection: (plugin: string) =>
    ask<UiTestConnectionResult>('vendor_test_connection', { plugin }, {
      ok: true,
      message: translate(sampleLocale(), 'app.sample.connectionOk'),
    }),
  vendorRefreshModels: (plugin: string, id: string) => act('vendor_refresh_models', { plugin, id }),
  undoRemove: (token: string) => act('undo_remove', { token }),

  extGive: (keys: string[], pluginId: string, on: boolean) => act('ext_give', { keys, pluginId, on }),
  extSetLazy: (key: string, lazy: boolean) => act('ext_set_lazy', { key, lazy }),
  extLook: (text: string, paths: string[]) => ask<UiLook>('ext_look', { text, paths }, FOUND_IN),
  /** What public checks say about the skills that were just found, by their place in the list. */
  extWarnings: () => ask<Record<number, string[]>>('ext_warnings', {}, { 1: ['Snyk'] }),
  /** What those skills are for, by their place in the list. */
  extNotes: () => ask<Record<number, string>>('ext_notes', {}, {}),
  extAdd: (wanted: UiWanted[], sure: boolean) =>
    ask<UiAdded>('ext_add', { wanted, sure }, { kind: 'done', keys: [sample.extensions[1].key] }),
  extScheduleRemove: (key: string, label: string) => act('ext_schedule_remove', { key, label }),
  mcpTry: (id: string) => act('mcp_try', { id }),
  mcpOAuthStart: (
    serverId: string,
    grantPluginId: string | null = null,
    grantHosts: string[] | null = null,
  ) =>
    ask<UiMcpOAuthStart>(
      'mcp_oauth_start',
      { serverId, grantPluginId, grantHosts },
      {
        kind: 'ready',
        authId: 'sample-mcp-auth',
        verificationUri: 'https://example.com/oauth',
        loopbackHandleId: null,
        loopbackPort: null,
        loopbackError: null,
      },
    ),
  mcpOAuthFinish: (args: {
    serverId: string;
    authId: string;
    callbackUrl: string;
    grantPluginId: string | null;
    grantHosts: string[] | null;
  }) =>
    ask<UiMcpOAuthFinish>('mcp_oauth_finish', args, {
      kind: 'done',
      message: translate(sampleLocale(), 'app.sample.mcpAuthDone'),
      snapshot: sample,
    }),
  mcpOAuthLogout: (serverId: string) => act('mcp_oauth_logout', { serverId }),
  skillText: (id: string) => ask<string | null>('skill_text', { id }, '# Skill\n\nRead, fill and make PDF files.'),
  rulesSave: (content: string) => act('rules_save', { content }),
  kitSave: (kit: UiKit) => act('kit_save', { kit }),
  kitScheduleRemove: (id: string, label: string) => act('kit_schedule_remove', { id, label }),
  /** The system's window for choosing files or folders. Empty when nothing was chosen. */
  pick: (folders: boolean) => ask<string[]>('pick', { folders }, ['/Users/me/skills/docx']),

  pluginSyncIndex: () => act('plugin_sync_index'),
  pluginLookInto: (id: string) => act('plugin_look_into', { id }),
  pluginConfirmInstall: () => act('plugin_confirm_install'),
  pluginClearGetting: () => act('plugin_clear_getting'),
  clearError: () => act('clear_error'),
  clearNotice: () => act('clear_notice'),
  refreshLive: () => ask<void>('refresh_live', {}, undefined),
  inspectTrace: (requestId: string, imageId?: string) =>
    ask<UiTraceInspection>('inspect_trace', { requestId, imageId }, { context: null, sections: [] }),
  usageLoad: (range: string) => act('usage_load', { range }),
  usageClear: () => act('usage_clear'),
  routerSave: (routes: UiRoute[], defaultRoute: string | null) => act('router_save', { routes, defaultRoute }),
  routerSetDirectModels: (models: string[], enabled: boolean) =>
    act('router_set_direct_models', { models, enabled }),
  pluginSetEnabled: (id: string, host: 'local' | 'gateway', enabled: boolean) =>
    act('plugin_set_enabled', { id, host, enabled }),
  pluginRemove: (id: string, host: 'local' | 'gateway') => act('plugin_remove', { id, host }),
  pluginApplyUpdates: () => act('plugin_apply_updates'),
  networkLoad: () => act('network_load'),
  networkSave: (defaultTarget: string, noProxy: string, proxyUrl: string | null) =>
    act('network_save', { defaultTarget, noProxy, proxyUrl }),
  networkTest: (defaultTarget: string, noProxy: string, proxyUrl: string | null) =>
    act('network_test', { defaultTarget, noProxy, proxyUrl }),
  prefsSave: (patch: {
    appearanceMode?: 'system' | 'light' | 'dark';
    locale?: 'system' | 'zh-CN' | 'en-US';
    closeToTray?: boolean;
    reduceMotion?: boolean;
    hideAccounts?: boolean;
    favoriteModels?: string[];
    hiddenAgents?: string[];
  }) => act('prefs_save', patch),
  setAutostart: (enabled: boolean) => act('set_autostart', { enabled }),
  cliInstall: (install: boolean) => act('cli_install', { install }),
  workspaceSelect: (target: string) => act('workspace_select', { target }),
  workspaceRemove: (id: string) => act('workspace_remove', { id }),
  workspaceProbeRemote: (args: { input?: string; adminUrl?: string; adminKey?: string }) =>
    act('workspace_probe_remote', args),
  workspaceConnectRemote: (args: {
    input?: string;
    name?: string;
    inferenceUrl?: string;
    adminUrl?: string;
    adminKey?: string;
    apiKey?: string;
    switchImmediately: boolean;
  }) => act('workspace_connect_remote', args),
  otaCheck: () => act('ota_check'),
  otaSetPrefs: (patch: {
    channel?: 'stable' | 'prerelease';
    autoCheck?: boolean;
    autoDownload?: boolean;
    autoApply?: boolean;
    autoUpdatePlugins?: boolean;
    autoUpdateSkills?: boolean;
  }) => act('ota_set_prefs', patch),
  otaDownload: (target: 'gui' | 'gateway' | null = null) => act('ota_download', { target }),
  otaApply: (target: 'gui' | 'gateway' | null = null) => act('ota_apply', { target }),
  installLocalGateway: () => act('install_local_gateway'),
  skillsUpdateSafe: () => act('skills_update_safe'),
  recreateWindowsShortcuts: () => act('recreate_windows_shortcuts'),
  syncAction: (action: 'fetch' | 'pull' | 'push') => act('sync_action', { action }),
  openLogsDir: () => ask<void>('open_logs_dir', {}, undefined),
  clearCache: () => act('clear_cache'),
  closeWindow: () => ask<void>('close_window', {}, undefined),
  openExternalUrl: (url: string) => ask<void>('open_external_url', { url }, undefined),
};
