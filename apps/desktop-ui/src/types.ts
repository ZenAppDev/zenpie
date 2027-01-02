export type ServiceState = 'connecting' | 'connected' | 'disconnected' | 'stopped';

export type Locale = 'zh-CN' | 'en-US';
export type LocalePreference = 'system' | Locale;

export type AgentPhase = 'off' | 'idle' | 'routing' | 'thinking' | 'tool' | 'answering' | 'completed' | 'failed';

export type TabKey = 'agents' | 'ext' | 'prov' | 'live' | 'use' | 'set';

export interface UiEffort {
  value: string;
  label: string;
}

export interface UiQuotaWindow {
  name: string;
  used: number | null;
  remaining: number | null;
  resetsAt?: string | null;
  aside?: boolean;
}

export interface UiQuota {
  used: number | null;
  remaining: number | null;
  text: string;
  /** When the window that `text` speaks of resets. */
  resetsAt?: string | null;
  plan?: string | null;
  balanceText?: string | null;
  windows?: UiQuotaWindow[];
}

export type TakeoverState = 'off' | 'applying' | 'on' | 'restoring';

export interface UiAgent {
  id: string;
  canonicalId: string;
  name: string;
  detected: boolean;
  on: boolean;
  takeover: TakeoverState;
  backedUp: boolean;
  phase: AgentPhase;
  statusText: string;
  modelId: string | null;
  modelName: string | null;
  vendorId: string | null;
  vendorName: string | null;
  contextText: string | null;
  effort: string | null;
  efforts: UiEffort[];
  yoloMode: boolean;
  syncModels: boolean;
  syncMcp: boolean;
  syncSkills: boolean;
  syncRules: boolean;
  icon: string | null;
  takes: ExtKind[];
  rulesPath: string | null;
  hasPrivateRules: boolean;
  hasManagedRules: boolean;
  skillsDir: string | null;
}

export interface UiNewAgent {
  id: string;
  canonicalId: string;
  name: string;
  found: boolean;
  paused: boolean;
  icon: string | null;
}

export interface UiChoice {
  id: string;
  name: string;
  vendorId: string;
  vendorName: string;
  context: number | null;
  contextText: string | null;
  maxOutput: number | null;
  seesImages: boolean;
  inputModalities: string[];
  outputModalities: string[];
  reasoning: boolean;
  toolCall: boolean;
  structuredOutput: boolean;
  webSearch: boolean;
  caching: boolean;
  inputPricePerMillion: number | null;
  outputPricePerMillion: number | null;
  isRoute: boolean;
  routeStrategy: string | null;
  routeCandidateCount: number;
  efforts: UiEffort[];
}

export interface UiVendorRef {
  id: string;
  name: string;
  icon?: string | null;
}

export interface UiOffer {
  id: string;
  name: string;
  on: boolean;
}

export interface UiKey {
  id: number;
  label: string;
  masked: string;
  health: string;
  cooldownSecs: number | null;
}

export interface UiAddress {
  label: string;
  baseUrl: string;
  protocol: string;
}

export interface UiAuthMethod {
  id: string;
  label: string;
  flow: string | null;
}

export interface UiLocalImportSource {
  id: string;
  label: string;
  description: string | null;
  detected: boolean;
  displayPath: string;
  readScopeHint: string;
}

export interface UiLocalImport {
  sessionId: string;
  sources: UiLocalImportSource[];
  allowManualPaste: boolean;
}

export interface UiAuthStart {
  authId: string;
  method: string;
  mode: 'local_import' | 'loopback' | 'callback_manual' | 'device_code';
  verificationUri: string | null;
  userCode: string | null;
  instructions: string | null;
  intervalSecs: number;
  hostCodeVerifier: string | null;
  redirectOrigin: string | null;
  loopbackHandleId: string | null;
  loopbackPort: number | null;
  loopbackError: string | null;
  localImport: UiLocalImport | null;
}

export type UiLoopbackPoll =
  | { status: 'pending' }
  | { status: 'received'; target: string }
  | { status: 'timeout' }
  | { status: 'error'; error: string };

export type UiAuthFinishResult =
  | { kind: 'done'; message: string; snapshot: UiSnapshot }
  | { kind: 'pending' }
  | { kind: 'hostGrantRequired'; grantToken: string; host: string };

export interface UiSelectOption {
  value: string;
  label: string;
  description: string | null;
}

export interface UiVisibleWhen {
  field: string;
  equals: unknown;
}

export interface UiConfigField {
  key: string;
  label: string;
  description: string | null;
  group: string | null;
  kind:
    | 'text'
    | 'multiline_text'
    | 'bool'
    | 'integer'
    | 'number'
    | 'select'
    | 'multi_select'
    | 'allow_hosts'
    | 'string_list'
    | 'json_object';
  required: boolean;
  default: unknown;
  placeholder: string | null;
  advanced: boolean;
  options: UiSelectOption[];
  min: number | null;
  max: number | null;
  visibleWhen: UiVisibleWhen | null;
}

export interface UiPluginSettings {
  plugin: string;
  module: string;
  title: string | null;
  description: string | null;
  fields: UiConfigField[];
  values: Record<string, unknown>;
  grantedHosts: string[];
  manifestHosts: string[];
  allowPrivateNetwork: boolean;
  hasTestAction: boolean;
  statusSummary: string | null;
}

export interface UiTestConnectionResult {
  ok: boolean;
  message: string;
}

export interface UiVendorRow {
  plugin: string;
  id: string;
  name: string;
  plan: string;
  title: string;
  pool: string;
  keys: UiKey[];
  strategy: string;
  address: UiAddress | null;
  models: UiOffer[];
  fetchState: 'waiting' | 'ready' | 'failed';
  fetchError: string | null;
  quota: UiQuota | null;
  usedByAgentIds: string[];
  authMethods: UiAuthMethod[];
  keyless: boolean;
  hasSettings: boolean;
  icon?: string | null;
}

export interface UiPlan {
  plugin: string;
  id: string;
  name: string;
  console: string | null;
  authMethods: UiAuthMethod[];
  keyless: boolean;
  hasSettings: boolean;
}

export type UiAddable =
  | { kind: 'plugin'; id: string; name: string; paused: boolean; isAnyAddress: boolean; icon?: string | null }
  | { kind: 'ready'; plugin: string; name: string; plans: UiPlan[]; icon?: string | null }
  | { kind: 'address'; id: string; label: string; protocol: string; baseUrl: string; isAnyAddress: boolean };

export interface UiNeed {
  kind: 'net' | 'write' | 'copy' | 'read' | 'data' | 'run';
  text: string;
  why: string;
  details: string[];
}

export interface UiGetting {
  id: string;
  needs: UiNeed[] | null;
  sending: boolean;
  problem: string | null;
  with: string | null;
}

export type ExtKind = 'rules' | 'skill' | 'mcp';

export interface UiTool {
  name: string;
  note: string;
}

export interface UiExtOAuth {
  signedIn: boolean;
  issuer: string | null;
  dead: boolean;
}

export type UiMcpOAuthStart =
  | {
      kind: 'ready';
      authId: string;
      verificationUri: string;
      loopbackHandleId: string | null;
      loopbackPort: number | null;
      loopbackError: string | null;
    }
  | {
      kind: 'hostGrantRequired';
      pluginId: string;
      hosts: string[];
      message: string | null;
    };

export type UiMcpOAuthFinish =
  | { kind: 'done'; message: string; snapshot: UiSnapshot }
  | { kind: 'hostGrantRequired'; pluginId: string; hosts: string[]; message: string | null };

export interface UiExtension {
  key: string;
  id: string;
  kind: ExtKind;
  name: string;
  note: string;
  /** Runs on this computer. */
  local: boolean;
  keys: { name: string; given: boolean }[];
  oauth: UiExtOAuth | null;
  source: { name: string; url: string } | null;
  lazy: boolean | null;
  removable: boolean;
  usedBy: string[];
  trying: boolean;
  tools: UiTool[] | null;
  problem: string | null;
}

export interface UiKit {
  id: string;
  name: string;
  items: string[];
}

export interface UiField {
  name: string;
  label: string;
  note: string;
  kind: 'text' | 'number' | 'switch' | 'folder' | 'file';
  many: boolean;
  required: boolean;
  secret: boolean;
  /** Came with a value that is not shown. */
  filled: boolean;
  value: string | number | boolean | string[] | null;
}

export interface UiFound {
  kind: ExtKind;
  name: string;
  note: string;
  /** The command it runs on this computer, or the address it connects to. */
  runs: string | null;
  connects: string | null;
  fields: UiField[];
  tools: UiTool[];
  there: boolean;
  warning: string | null;
  blocked: string | null;
}

export type UiLook =
  | { kind: 'plugin'; id: string; paused: boolean; slot: ExtKind }
  | { kind: 'found'; items: UiFound[]; repository: string | null };

export interface UiWanted {
  index: number;
  agents: string[];
  values: Record<string, string | boolean | string[]>;
}

export type UiAdded = { kind: 'risks'; risks: UiRisk[] } | { kind: 'done'; keys: string[] };

export interface UiSetting {
  /** The top-level key it lies under, empty for a top-level key itself. */
  group: string;
  name: string;
  before: string | null;
  after: string | null;
}

export interface UiFileChange {
  path: string;
  kind: 'new' | 'edit' | 'gone';
  added: number;
  removed: number;
  lines: { tag: 'same' | 'add' | 'del' | 'gap'; text: string }[];
  /** The same change as settings, when the file is made of them. */
  settings: UiSetting[] | null;
  replacedEndpoint: string | null;
  note: string | null;
}

export interface UiRisk {
  name: string;
  text: string;
  files: string[];
}

export interface UiUndoNotice {
  token: string;
  label: string;
  remainingMs: number;
}

export interface UiInFlight {
  kind: string;
  inputTokensEst: number | null;
  requestId: string;
  agentId: string;
  agentName: string;
  canonicalId: string;
  agentIcon?: string | null;
  model: string | null;
  provider: string | null;
  phase: AgentPhase;
  phaseText: string;
  activeTool: string | null;
  elapsedSecs: number;
  ttftMs: number | null;
  outputTokensEst: number | null;
  inputTokens?: number | null;
  cacheReadTokens?: number | null;
  liveTps: number | null;
  contextWindow: number | null;
}

export interface UiFlow {
  tokPerSec: number;
  p50TtftMs: number | null;
  requestsLastMin: number;
}

export interface UiBrowserCall {
  action: string;
  argument_tokens_est: number;
  result_tokens_est: number | null;
  image_count: number;
}

export interface UiTraceHop {
  browserCall?: UiBrowserCall;
  provider: string;
  model: string | null;
  status: number | null;
  latencyMs: number;
  outcome: string;
  detail: string | null;
}

export interface UiTraceRow {
  kind: string;
  requestId: string;
  startedAtMs: number;
  agent: string;
  canonicalId: string;
  agentIcon?: string | null;
  model: string;
  provider: string;
  routeName: string | null;
  status: number;
  totalMs: number;
  ttftMs: number | null;
  generationMs: number | null;
  tps: number | null;
  inputTokens: number | null;
  outputTokens: number | null;
  cacheReadTokens: number | null;
  cacheWriteTokens: number | null;
  reasoningTokens: number | null;
  contextWindow: number | null;
  billedCostUsd: number;
  listCostUsd: number;
  cacheSavedUsd: number;
  translated: boolean;
  stopReason: string | null;
  errorSummary: string | null;
  chain: string;
  toolCalls: { name: string; kind?: string; count: number }[];
  hopsCount: number;
  hops: UiTraceHop[];
}

export interface UiTraceInspection {
  context: {
    tokens: number;
    counted: boolean;
    parts: {
      kind: string;
      tokens: number;
      items: { name: string; tag: string; n: number; tokens: number }[];
    }[];
  } | null;
  sections: {
    kind: string;
    item_name: string;
    tag: string;
    pieces: { role: string; name: string; text: string; size: number }[];
  }[];
}

export interface UiUsageStatus {
  capturePromptPreview: boolean;
  available: boolean;
  reason: string | null;
  pluginId: string | null;
}

export interface UiUsagePoint {
  bucketStartMs: number;
  requests: number;
  errorRequests: number;
  inputTokens: number;
  outputTokens: number;
  cacheReadTokens: number;
  totalTokens: number;
  billedCostUsd: number;
}

export interface UiUsageBucket {
  key: string;
  label: string;
  icon?: string | null;
  requests: number;
  failedRequests: number;
  inputTokens: number;
  outputTokens: number;
  cacheReadTokens: number;
  totalTokens: number;
  billedCostUsd: number;
  avgTtftMs: number | null;
  avgTps: number | null;
  cacheHitRatePct: number | null;
}

export interface UiUsageSummary {
  available: boolean;
  range: string;
  requests: number;
  errorRequests: number;
  inputTokens: number;
  outputTokens: number;
  cacheReadTokens: number;
  cacheWriteTokens: number;
  reasoningTokens: number;
  totalTokens: number;
  cacheHitRatePct: number | null;
  avgTtftMs: number | null;
  p50TtftMs: number | null;
  outputTps: number | null;
  billedCostUsd: number;
  cacheSavedUsd: number;
  timeseries: UiUsagePoint[];
  byAgent: UiUsageBucket[];
  byModel: UiUsageBucket[];
  byProvider: UiUsageBucket[];
}

export interface UiBudget {
  available: boolean;
  todaySpentUsd: number;
  monthSpentUsd: number;
  dailyLimitUsd: number | null;
  monthlyLimitUsd: number | null;
  alertLevel: string;
}

export interface UiRouteCandidate {
  enabled: boolean;
  provider: string | null;
  model: string;
}

export interface UiRoute {
  enabled: boolean;
  name: string;
  displayName: string | null;
  strategy: string;
  candidates: UiRouteCandidate[];
  breakerState: string | null;
}

export interface UiDirectModel {
  id: string;
  name: string;
  vendorId: string;
  vendorName: string;
  vendorIcon?: string | null;
  enabled: boolean;
  isPeer: boolean;
}

export interface UiRouterState {
  active: boolean;
  pluginId: string | null;
  defaultRoute: string | null;
  routes: UiRoute[];
  directModels: UiDirectModel[];
}

export interface UiInstalledPlugin {
  id: string;
  name: string;
  version: string;
  kind: string;
  slots: string[];
  host: 'local' | 'gateway';
  enabled: boolean;
  active: boolean;
  stateLabel: string;
  hasUpdate: boolean;
  updating?: boolean;
  icon?: string | null;
}

export interface UiProxyProfile {
  id: string;
  name: string;
  url: string;
}

export interface UiNetworkTestResult {
  ok: boolean;
  message: string;
  latencyMs: number | null;
}

export interface UiNetworkState {
  defaultTarget: string;
  proxies: UiProxyProfile[];
  noProxy: string;
  effectiveSource: string | null;
  effectiveProxy: string | null;
  testing: boolean;
  testResult: UiNetworkTestResult | null;
}

export interface UiSyncState {
  enabled: boolean;
  gitAvailable: boolean;
  remoteUrl: string;
  branch: string;
  deviceName: string;
  hasSyncKey: boolean;
  lastSyncedAt: number | null;
  localAhead: number;
  remoteAhead: number;
  conflicts: number;
}

export interface UiWorkspaceServer {
  id: string;
  name: string;
  inferenceUrl: string;
  online: boolean | null;
  latencyMs: number | null;
  version: string | null;
}

export interface UiRemoteProbeReport {
  adminUrl: string;
  inferenceUrl: string;
  version: string;
  instanceId: string;
  zone: 'local' | 'intranet' | 'external';
  modelCount: number;
  latencyMs: number;
}

export interface UiRemotePairingState {
  probing: boolean;
  probeOk: UiRemoteProbeReport | null;
  probeError: string | null;
  connecting: boolean;
  connectError: string | null;
  lastConnectedId: string | null;
}

export interface UiRemoteQuotaRow {
  nodeId: string;
  nodeName: string;
  plugin: string;
  id: string;
  name: string;
  quota: UiQuota;
  icon?: string | null;
}

export interface UiRemoteQuotaNode {
  nodeId: string;
  nodeName: string;
  reachable: boolean;
  error: string | null;
}

export interface UiLocalGatewayState {
  status: 'available' | 'not_installed' | 'installing' | 'install_failed';
  path: string | null;
  error: string | null;
}

export interface UiWorkspaceState {
  active: string;
  localUrl: string;
  localGateway?: UiLocalGatewayState;
  servers: UiWorkspaceServer[];
  pairing: UiRemotePairingState;
}

export interface UiOtaComponentState {
  currentVersion: string;
  state: 'idle' | 'checking' | 'available' | 'downloading' | 'applying' | 'ready' | 'up_to_date' | 'failed';
  availableVersion: string | null;
  readyVersion: string | null;
  notesUrl: string | null;
  error: string | null;
  autoDisabled: boolean;
  downloadedBytes: number;
  totalBytes: number | null;
}

export interface UiOtaPrefs {
  channel: 'stable' | 'prerelease';
  autoCheck: boolean;
  autoDownload: boolean;
  autoApply: boolean;
  autoUpdatePlugins: boolean;
  autoUpdateSkills: boolean;
}

export interface UiOtaState {
  currentVersion: string;
  state: 'idle' | 'checking' | 'available' | 'downloading' | 'applying' | 'ready' | 'up_to_date' | 'failed';
  availableVersion: string | null;
  readyVersion: string | null;
  notesUrl: string | null;
  error: string | null;
  autoDisabled: boolean;
  downloadedBytes: number;
  totalBytes: number | null;
  prefs: UiOtaPrefs;
  gui?: UiOtaComponentState;
  gateway?: UiOtaComponentState;
}

export interface UiPrefs {
  appearanceMode: 'system' | 'light' | 'dark';
  locale: LocalePreference;
  resolvedLocale: Locale;
  closeToTray: boolean;
  reduceMotion: boolean;
  hideAccounts: boolean;
  favoriteModels: string[];
  hiddenAgents: string[];
  autostart: boolean;
  cliInstalled: boolean;
  cliPath: string | null;
  cliBusy: boolean;
  serviceVersion: string | null;
}

export interface UiSnapshot {
  loaded: boolean;
  service: ServiceState;
  themeOverride: 'light' | 'dark' | null;
  localeOverride: Locale | null;
  agents: UiAgent[];
  newAgents: UiNewAgent[];
  choices: UiChoice[];
  choiceVendors: UiVendorRef[];
  vendors: UiVendorRow[];
  remoteQuotas?: UiRemoteQuotaRow[];
  remoteQuotaNodes?: UiRemoteQuotaNode[];
  addable: UiAddable[];
  anyAddress: UiAddable | null;
  indexMissing: boolean;
  indexLoading: boolean;
  pluginsUpdating?: boolean;
  getting: UiGetting | null;
  marks: Record<string, string>;
  extensions: UiExtension[];
  extReady: ExtKind[];
  rulesText: string;
  kits: UiKit[];
  inflight: UiInFlight[];
  flow: UiFlow | null;
  traces: UiTraceRow[];
  usageStatus: UiUsageStatus | null;
  usageSummary: UiUsageSummary | null;
  usageBudget: UiBudget | null;
  router: UiRouterState;
  plugins: UiInstalledPlugin[];
  network: UiNetworkState | null;
  sync: UiSyncState | null;
  workspace: UiWorkspaceState;
  ota: UiOtaState;
  prefs: UiPrefs;
  lastError: string | null;
  lastNotice: string | null;
  pendingUndos: UiUndoNotice[];
}

export interface AddAddressResult {
  plugin: string;
  id: string;
  snapshot: UiSnapshot;
}

export type DrawerState =
  | { kind: 'agent'; id: string; confirming?: boolean }
  | { kind: 'new-agent'; id?: string }
  | { kind: 'vendor'; plugin: string; id: string }
  | { kind: 'new-vendor' }
  | { kind: 'kit'; id?: string }
  | { kind: 'ext'; key: string }
  | { kind: 'new-ext'; paths?: string[] }
  | { kind: 'plugin'; id: string; title: string }
  | null;
