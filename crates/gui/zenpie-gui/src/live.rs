//! What the backend last said, and what the operator just asked for. No drawing here.

mod extensions;
mod needs;
mod plugins;
mod vendors;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use zenpie_abi::json::Value;
use zenpie_api::{
    BudgetStatusDto, FlowMetricsDto, InFlightRequest, InferenceModelItem, McpServerInfo,
    ModelPolicyDto, NetworkConfigDto, NetworkTestResultDto, PeerInfo, PluginUiDescribe, PoolStatus,
    ProviderDescriptorInfo, ProviderModelItem, ProviderModelLimit, ProviderModelsResponse,
    ProviderQuotaEntry, RemoteQuotaNodeStatus, RequestPhase, RouterCandidateDto, RouterConfigDto,
    RouterRouteDto, RouterStatus, SyncStatus, UsageStatusDto, UsageSummaryDto,
    normalize_effort_list,
};
use zenpie_decl::Assignment;
use zenpie_gui_model::agent_sync::{
    AgentOwnershipMode, AgentSyncPolicy, GlobalRulesSnapshot, collect_known_pure_passthrough_ids,
    explicit_agent_effort, is_inference_model_pure_passthrough, merge_gateway_models,
    resolve_effective_agent_effort,
};
use zenpie_gui_model::cli_install::CliInstallInfo;
use zenpie_gui_model::federation::TraceRow;
use zenpie_gui_model::hub::CustomProviderPreset;
use zenpie_gui_model::local_gateway::LocalGatewayAvailability;
use zenpie_gui_model::matrix::{MatrixRow, canonical_agent_id};
use zenpie_gui_model::model_names::{agent_title, bare_id, display_model_name};
use zenpie_gui_model::plugins::{CatalogPluginRow, InstalledPluginRow};
use zenpie_gui_model::prefs::DesktopPrefs;
use zenpie_gui_model::session::{
    Command, InstanceConnectionState, LiveAgentRow, OtaSnapshot, RemoteProbeReport, Update,
    WorkspaceServerSummary, WorkspaceTarget,
};

pub use extensions::{ExtId, Extension, Kind, Kit, Tried, add_server, server_from_command};
pub use needs::Need;
pub use plugins::{Getting, NewAgent, NewPlugin};
pub use vendors::{
    Addable, AuthMethod, Fetch, Offer, Plan, Quota, RemoteQuotaRow, Removal, VendorId, VendorRow,
    protocol_of, protocol_text, save_address,
};

/// How long a requested change is shown before the backend's own answer wins.
const PENDING_FOR: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq)]
pub struct Vendor {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub id: String,
    pub name: String,
    pub vendor: Vendor,
    pub context: Option<u64>,
    pub max_output: Option<u64>,
    pub sees_images: bool,
    pub input_modalities: Vec<String>,
    pub output_modalities: Vec<String>,
    pub reasoning: bool,
    pub tool_call: bool,
    pub structured_output: bool,
    pub web_search: bool,
    pub caching: bool,
    pub input_price_per_million: Option<f64>,
    pub output_price_per_million: Option<f64>,
    pub is_route: bool,
    pub route_strategy: Option<String>,
    pub route_candidate_count: usize,
    pub efforts: Vec<String>,
}

const STANDARD_MODALITIES: [&str; 5] = ["text", "image", "pdf", "audio", "video"];
const AUTO_FALLBACK_ROUTES_KEY: &str = "auto_fallback_routes";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct AutoFallbackRecord {
    primary: String,
    fallback: String,
    display_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PendingFallbackOp {
    /// Waiting for `Update::RouterConfig` confirming `route_name` exists before writing
    /// its fingerprint and binding the agent.
    RouteCreated {
        route_name: String,
        record: Option<AutoFallbackRecord>,
        cleanup_old_route: Option<String>,
    },
    /// Waiting for `Update::Agents` confirming the agent switched to `expected_model`
    /// before deleting `cleanup_route`.
    AgentBound {
        expected_model: String,
        cleanup_route: String,
    },
    /// Waiting for `Update::RouterConfig` confirming `route_name` was removed before
    /// deleting its fingerprint from `prefs.extra`.
    RouteDeleted { route_name: String },
}

impl PendingFallbackOp {
    fn targets_route(&self, route_name: &str) -> bool {
        match self {
            Self::RouteCreated {
                route_name: target, ..
            } => target == route_name,
            Self::AgentBound { expected_model, .. } => expected_model == route_name,
            Self::RouteDeleted { .. } => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedCandidate {
    provider: Option<String>,
    peer_id: Option<String>,
    catalog_model: String,
    full_model_id: String,
}

#[derive(Debug, Clone, Default)]
struct ChoiceMeta {
    input_modalities: Vec<String>,
    output_modalities: Vec<String>,
    sees_images: bool,
    reasoning: bool,
    tool_call: bool,
    structured_output: bool,
    web_search: bool,
    caching: bool,
    max_output: Option<u64>,
    input_price_per_million: Option<f64>,
    output_price_per_million: Option<f64>,
}

impl Choice {
    pub fn matches(&self, query: &str) -> bool {
        let text = format!("{} {} {}", self.name, self.id, self.vendor.name).to_lowercase();
        query
            .to_lowercase()
            .split_whitespace()
            .all(|w| text.contains(w))
    }
}

const COMPLETED_HOLD: Duration = Duration::from_millis(900);
const FAILED_HOLD: Duration = Duration::from_secs(8);

#[derive(Default)]
pub struct Live {
    pub service: InstanceConnectionState,
    /// `None` until the backend has answered once.
    agents: Option<Vec<LiveAgentRow>>,
    pending: HashMap<String, (AgentSyncPolicy, Instant)>,
    choices: Vec<Choice>,
    callable: Vec<InferenceModelItem>,
    catalog: ProviderModelsResponse,
    router: Value,
    limits: ModelPolicyDto,
    inflight: HashMap<String, InFlightRequest>,
    flight_order: zenpie_gui_model::state::usage_state::InFlightOrder,
    finished_requests: std::collections::VecDeque<(String, u64)>,
    /// Short-lived completed/failed outcome per canonical agent id so terminal poses remain visible briefly.
    recent_terminal: HashMap<String, (RequestPhase, Instant)>,
    descriptors: Vec<ProviderDescriptorInfo>,
    pools: Vec<PoolStatus>,
    peers: Vec<PeerInfo>,
    quotas: Vec<ProviderQuotaEntry>,
    pub remote_quota_nodes: Vec<RemoteQuotaNodeStatus>,
    pub local_gateway: LocalGatewayAvailability,
    /// The plugin that takes a typed-in address, its settings, and the addresses it suggests.
    address_plugin: Option<String>,
    addresses: Value,
    templates: Vec<CustomProviderPreset>,
    installed: Vec<InstalledPluginRow>,
    /// What the index offers, in its order.
    offered: Vec<CatalogPluginRow>,
    /// Programs found on this machine, by the plugin that would look after them.
    found: HashSet<String>,
    pub index_loading: bool,
    pub plugins_updating: bool,
    pub updating_plugins: HashSet<String>,
    /// SVG marks from locally installed plugins (always take precedence over catalog icons).
    local_icons: HashMap<String, String>,
    /// SVG marks from remote plugin catalogs.
    catalog_icons: HashMap<String, String>,
    pub getting: Option<Getting>,
    last_request: u64,
    asked: HashSet<String>,
    asked_ui: HashSet<String>,
    plugin_uis: HashMap<String, PluginUiDescribe>,
    configured_plugins: HashSet<String>,
    vendor_order: Vec<VendorId>,
    /// Out of sight, and whether the backend was told already.
    removing: HashMap<Target, bool>,
    wanted_models: HashMap<VendorId, (HashSet<String>, Instant)>,
    /// Which agents use each skill and MCP server.
    rows: Vec<MatrixRow>,
    wanted_rows: HashMap<ExtId, (Assignment, Instant)>,
    servers: Vec<McpServerInfo>,
    tried: HashMap<String, Tried>,
    rules: Option<GlobalRulesSnapshot>,
    prefs: DesktopPrefs,
    pending_fallback: BTreeMap<String, PendingFallbackOp>,
    followup_commands: Vec<Command>,
    pub service_version: Option<String>,
    pub flow: Option<FlowMetricsDto>,
    pub traces: Vec<TraceRow>,
    pub usage_status: Option<UsageStatusDto>,
    pub usage_summary: Option<UsageSummaryDto>,
    pub usage_budget: Option<BudgetStatusDto>,
    pub router_config: Option<RouterConfigDto>,
    pub router_status: Option<RouterStatus>,
    pub network_config: Option<NetworkConfigDto>,
    pub network_testing: bool,
    pub network_test_result: Option<Result<NetworkTestResultDto, String>>,
    pub sync_status: Option<SyncStatus>,
    pub workspace_active: WorkspaceTarget,
    pub workspace_local_url: String,
    pub workspace_servers: Vec<WorkspaceServerSummary>,
    pub remote_probe_testing: bool,
    pub remote_probe_result: Option<Result<RemoteProbeReport, String>>,
    pub remote_connect_busy: bool,
    pub remote_connect_result: Option<Result<String, String>>,
    pub gui_ota: Option<OtaSnapshot>,
    pub gateway_ota: Option<OtaSnapshot>,
    pub autostart: bool,
    pub cli_install: Option<CliInstallInfo>,
    pub cli_busy: bool,
    pub last_notice: Option<String>,
}

/// Something that can be removed, and brought back for a few seconds.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Target {
    Vendor(VendorId),
    Key(VendorId, u64),
    Extension(ExtId),
    Kit(String),
}

impl Live {
    /// Take one backend message. Returns an error the operator must see.
    pub fn receive(&mut self, update: Update) -> Option<String> {
        match update {
            Update::LocalServiceState { state, version } => {
                self.service = state;
                if state == InstanceConnectionState::NotInstalled {
                    self.service_version = None;
                } else if version.is_some() {
                    self.service_version = version;
                }
            }
            Update::Agents(rows) => {
                self.pending.retain(|id, (wanted, since)| {
                    since.elapsed() < PENDING_FOR
                        && rows
                            .iter()
                            .any(|r| r.plugin_id == *id && r.policy != *wanted)
                });
                self.agents = Some(rows);
                self.advance_fallback_on_agents();
            }
            Update::DetailedModels(models) => {
                self.callable = models;
                self.list_choices();
            }
            Update::ProviderModels(catalog) => {
                self.catalog = catalog;
                self.settle_vendors();
                self.list_choices();
            }
            Update::RouterSettings(router) => {
                self.router = router;
                self.list_choices();
            }
            Update::RouterConfig(cfg) => {
                self.router_config = Some(cfg);
                self.list_choices();
                self.advance_fallback_on_router_config();
            }
            Update::RouterStatus(status) => self.router_status = Some(status),
            Update::FlowMetrics(flow) => self.flow = Some(flow),
            Update::Traces(traces) => self.traces = traces,
            Update::UsageStatus(status) => self.usage_status = Some(status),
            Update::UsageSummary(summary) => self.usage_summary = Some(summary),
            Update::UsageBudget(budget) => self.usage_budget = budget,
            Update::NetworkConfig(cfg) => self.network_config = Some(cfg),
            Update::NetworkTesting(testing) => self.network_testing = testing,
            Update::NetworkTestResult(res) => {
                self.network_testing = false;
                self.network_test_result = Some(res);
            }
            Update::Sync(status) => self.sync_status = Some(status),
            Update::WorkspaceState {
                active,
                local_inference_url,
                servers,
            } => {
                let changed = self.workspace_active != active;
                self.workspace_active = active;
                self.workspace_local_url = local_inference_url;
                self.workspace_servers = servers;
                if changed {
                    self.peers.clear();
                    self.inflight.clear();
                    self.flight_order.clear();
                    self.finished_requests.clear();
                    self.recent_terminal.clear();
                    self.flow = None;
                    self.traces.clear();
                    self.usage_summary = None;
                    self.usage_budget = None;
                    self.usage_status = None;
                    self.quotas.clear();
                    self.remote_quota_nodes.clear();
                    self.gateway_ota = None;
                    self.local_icons.clear();
                    self.catalog_icons.clear();
                    self.plugins_updating = false;
                    self.updating_plugins.clear();
                }
            }
            Update::RemoteProbeTesting(testing) => self.remote_probe_testing = testing,
            Update::RemoteProbeResult(res) => {
                self.remote_probe_testing = false;
                self.remote_probe_result = Some(res);
            }
            Update::RemoteConnectBusy(busy) => self.remote_connect_busy = busy,
            Update::RemoteConnectResult(res) => {
                self.remote_connect_busy = false;
                self.remote_connect_result = Some(res);
            }
            Update::LocalGatewayAvailability(avail) => self.local_gateway = avail,
            Update::GuiOta(ota) => self.gui_ota = Some(ota),
            Update::GatewayOta(ota) => self.gateway_ota = Some(ota),
            Update::Autostart(on) => self.autostart = on,
            Update::CliInstallInfo(info) => self.cli_install = Some(info),
            Update::CliInstallBusy(busy) => self.cli_busy = busy,
            Update::ModelPolicy(limits) => self.limits = limits,
            Update::Providers(all) => {
                self.descriptors = all;
                self.settle_vendors();
                self.list_choices();
            }
            Update::KeyPools(all) => {
                self.pools = all;
                self.settle_vendors();
            }
            Update::Peers(peers) => {
                self.peers = peers;
                self.list_choices();
            }
            Update::ProviderQuotas(all) => {
                self.quotas = all.entries;
                self.remote_quota_nodes = all.remote_nodes;
            }
            Update::ProviderQuotaEntryUpdated(entry) => {
                if let Some(existing) = self.quotas.iter_mut().find(|e| {
                    e.node_id == entry.node_id
                        && e.plugin_id == entry.plugin_id
                        && e.provider_id == entry.provider_id
                }) {
                    *existing = entry;
                } else {
                    self.quotas.push(entry);
                    zenpie_x::sort::sort_by(&mut self.quotas, |a, b| {
                        a.node_id
                            .is_some()
                            .cmp(&b.node_id.is_some())
                            .then_with(|| a.node_id.cmp(&b.node_id))
                            .then_with(|| a.plugin_id.cmp(&b.plugin_id))
                            .then_with(|| a.provider_id.cmp(&b.provider_id))
                    });
                }
            }
            Update::ProviderStdSettings(addresses) => {
                self.addresses = addresses;
                self.settle_vendors();
            }
            Update::LocalPlugins(plugins) => {
                let is_active = |id: &str| plugins.installed.iter().any(|p| p.active && p.id == id);
                self.asked.retain(|id| is_active(id));
                self.asked_ui.retain(|id| is_active(id));
                self.plugin_uis.retain(|id, _| is_active(id));
                self.configured_plugins.retain(|id| is_active(id));
                if self
                    .address_plugin
                    .as_deref()
                    .is_some_and(|id| !is_active(id))
                {
                    self.address_plugin = None;
                }
                self.installed = plugins.installed;
                self.local_icons = plugins.icons.into_iter().collect();
            }
            Update::PluginUiLoaded {
                plugin_id,
                describe,
                ..
            } => {
                if let Some(desc) = describe {
                    self.plugin_uis.insert(plugin_id, desc);
                } else {
                    self.plugin_uis.remove(&plugin_id);
                }
                self.settle_vendors();
            }
            Update::RemoteCatalog(index) => {
                self.offered = index.catalog;
                if !index.icons.is_empty() {
                    self.catalog_icons = index.icons.into_iter().collect();
                }
            }
            Update::CatalogIcons(icons) => self.catalog_icons = icons.into_iter().collect(),
            Update::CatalogSyncing(busy) => self.index_loading = busy,
            Update::SafePluginUpdatesRunning(busy) => self.plugins_updating = busy,
            Update::PluginUpdating {
                plugin_id,
                updating,
            } => {
                if updating {
                    self.updating_plugins.insert(plugin_id);
                } else {
                    self.updating_plugins.remove(&plugin_id);
                }
            }
            Update::InstallPreviewReady { request_id, dialog } => {
                self.previewed(request_id, Ok(dialog));
            }
            Update::InstallPreviewFailed { request_id, error } => {
                self.previewed(request_id, Err(error));
            }
            // Without any address saved the backend does not know the plugin, and says so again
            // and again; what `questions` found out stays.
            Update::CustomProviderPresets {
                plugin_id: Some(plugin),
                meta: Some(meta),
            } => {
                self.address_plugin = Some(plugin);
                self.templates = meta.templates;
                self.settle_vendors();
            }
            Update::ActiveConnectionLost | Update::SseConnected(false) => {
                self.inflight.clear();
                self.flight_order.clear();
                self.recent_terminal.clear();
            }
            Update::InFlightSnapshot {
                requested_at,
                mut items,
            } => {
                if !self
                    .flight_order
                    .reconcile(requested_at, &mut items, self.inflight.values())
                {
                    return None;
                }
                let mut previous = std::mem::take(&mut self.inflight);
                for mut req in items {
                    if req.phase.is_terminal() || self.ignore_flight(&req) {
                        continue;
                    }
                    if let Some(prior) = previous.remove(&req.request_id)
                        && prior.started_at_ms == req.started_at_ms
                        && (prior.phase_since_ms > req.phase_since_ms
                            || (prior.phase_since_ms == req.phase_since_ms
                                && prior.output_tokens_est > req.output_tokens_est))
                    {
                        req = prior;
                    }
                    self.inflight.insert(req.request_id.clone(), req);
                }
            }
            Update::RequestPhaseEvent(r) if r.phase.is_terminal() => {
                if self.inflight.get(&r.request_id).is_some_and(|newer| {
                    newer.started_at_ms > r.started_at_ms && r.started_at_ms > 0
                }) {
                    return None;
                }
                self.flight_order.observe(&r);
                self.inflight.remove(&r.request_id);
                self.finished_requests
                    .push_back((r.request_id.clone(), r.started_at_ms));
                if self.finished_requests.len() > 256 {
                    self.finished_requests.pop_front();
                }
                if let Some(agent) = r.agent.as_deref()
                    && matches!(r.phase, RequestPhase::Completed | RequestPhase::Failed)
                {
                    let key = canonical_agent_id(agent);
                    let still_active = self.inflight.values().any(|req| {
                        req.agent
                            .as_deref()
                            .is_some_and(|a| canonical_agent_id(a) == key)
                    });
                    if !still_active {
                        self.recent_terminal.insert(key, (r.phase, Instant::now()));
                    }
                }
            }
            Update::RequestPhaseEvent(r) => {
                if self.ignore_flight(&r)
                    || self
                        .inflight
                        .get(&r.request_id)
                        .is_some_and(|prev| prev.phase_since_ms > r.phase_since_ms)
                {
                    return None;
                }
                if let Some(agent) = r.agent.as_deref() {
                    self.recent_terminal.remove(&canonical_agent_id(agent));
                }
                self.flight_order.observe(&r);
                self.inflight.insert(r.request_id.clone(), r);
            }
            Update::Snapshot(_, rows, _, _) => self.listed_rows(rows),
            Update::Saved(row) => self.saved_rows(vec![row]),
            Update::SavedBatch(rows) => self.saved_rows(rows),
            Update::McpServers(servers) => self.servers = servers,
            Update::McpServerTested(result) => self.server_tried(result),
            Update::GlobalRules(rules) => self.rules = Some(rules),
            Update::DesktopPrefs(prefs) => self.prefs = prefs,
            Update::Notice(message) => {
                if !message.trim().is_empty() {
                    self.last_notice = Some(message);
                }
            }
            Update::Error(message) => {
                if self.is_failed_try(&message) {
                    return None;
                }
                if let Some(getting) = self.getting.as_mut().filter(|g| g.sending) {
                    getting.sending = false;
                    getting.problem = Some(message);
                    return None;
                }
                self.pending.clear();
                self.pending_fallback.clear();
                self.followup_commands.clear();
                self.wanted_models.clear();
                self.wanted_rows.clear();
                self.removing.retain(|_, sent| !*sent);
                return Some(message);
            }
            _ => {}
        }
        None
    }

    /// What to ask the backend now: follow-up commands for confirmed state transitions,
    /// which plugin takes a typed-in address, and the declarative settings schema for active
    /// provider plugins.
    pub fn questions(&mut self) -> Vec<Command> {
        let mut out = std::mem::take(&mut self.followup_commands);
        if self.address_plugin.is_none() {
            let silent: Vec<String> = self
                .running("provider")
                .map(|p| p.id.clone())
                .filter(|id| self.descriptors.iter().all(|d| d.plugin_id != *id))
                .filter(|id| !self.asked.contains(id))
                .collect();
            self.asked.extend(silent.iter().cloned());
            out.extend(silent.into_iter().map(Command::LoadCustomProviderPresets));
        }
        let ui_targets: Vec<String> = self
            .running("provider")
            .map(|p| p.id.clone())
            .filter(|id| self.address_plugin.as_deref() != Some(id.as_str()))
            .filter(|id| self.descriptors.iter().any(|d| d.plugin_id == *id))
            .filter(|id| !self.asked_ui.contains(id))
            .collect();
        self.asked_ui.extend(ui_targets.iter().cloned());
        out.extend(ui_targets.into_iter().map(Command::LoadPluginUi));
        out
    }

    pub fn plugin_ui(&self, plugin_id: &str) -> Option<&PluginUiDescribe> {
        self.plugin_uis.get(plugin_id)
    }

    pub fn mark_plugin_configured(&mut self, plugin_id: &str) {
        self.configured_plugins.insert(plugin_id.to_string());
        self.settle_vendors();
    }

    pub fn clear_plugin_configured(&mut self, plugin_id: &str) {
        self.configured_plugins.remove(plugin_id);
        self.settle_vendors();
    }

    /// Take something out of sight while it can still be undone.
    pub fn hide(&mut self, target: Target) {
        self.removing.insert(target, false);
    }

    /// Undo `hide`.
    pub fn restore(&mut self, target: &Target) {
        self.removing.remove(target);
    }

    /// Too late to undo. Empty when it was restored.
    pub fn finish_removal(&mut self, target: &Target) -> Removal {
        let Some(sent) = self.removing.get_mut(target) else {
            return Removal::default();
        };
        *sent = true;
        match target {
            Target::Vendor(at) => self.finish_vendor(at),
            Target::Key(at, key) => self.finish_key(at, *key),
            Target::Extension(at) => self.finish_extension(at),
            Target::Kit(id) => self.finish_kit(id),
        }
    }

    pub fn loaded(&self) -> bool {
        self.agents.is_some()
    }

    pub fn agents(&self) -> impl Iterator<Item = &LiveAgentRow> {
        self.agents.iter().flatten().filter(|a| a.active)
    }

    pub fn agent(&self, id: &str) -> Option<&LiveAgentRow> {
        self.agents().find(|a| a.plugin_id == id)
    }

    /// The settings to show: the operator's last request until the backend confirms or refuses it.
    pub fn policy<'a>(&'a self, agent: &'a LiveAgentRow) -> &'a AgentSyncPolicy {
        self.pending
            .get(&agent.plugin_id)
            .map_or(&agent.policy, |(wanted, _)| wanted)
    }

    /// How an agent is set once it is on, and whether it is on now.
    pub fn on_policy(&self, plugin_id: &str) -> Option<(AgentSyncPolicy, bool)> {
        let agent = self.agent(plugin_id)?;
        let on = self.is_on(agent);
        let mut policy = self.policy(agent).clone();
        if !on {
            self.settle_on(&mut policy, &agent.plugin_id, self.model(agent));
        }
        Some((policy, on))
    }

    fn settle_on(&self, policy: &mut AgentSyncPolicy, plugin_id: &str, model: Option<String>) {
        policy.mode = AgentOwnershipMode::Merge;
        let active_model = policy.default_model.clone().or(model);
        if policy.default_model.is_none() {
            policy.default_model = active_model.clone();
        }
        if let Some(m) = active_model.as_deref() {
            let efforts = self.efforts_of(Some(m));
            let key = canonical_agent_id(plugin_id);
            let gateway_effort = self.limits.reasoning_effort_for_agent(Some(&key));
            policy.reasoning_effort = resolve_effective_agent_effort(
                policy.reasoning_effort.as_deref(),
                gateway_effort,
                &efforts,
            );
        }
    }

    /// The reasoning effort that will actually take effect for this agent on the backend.
    pub fn effective_effort(&self, agent: &LiveAgentRow) -> Option<String> {
        let policy = self.policy(agent);
        let efforts = self.efforts_of(self.model(agent).as_deref());
        let key = canonical_agent_id(&agent.plugin_id);
        let gateway_effort = self.limits.reasoning_effort_for_agent(Some(&key));
        if efforts.is_empty() {
            return policy
                .reasoning_effort
                .clone()
                .or_else(|| gateway_effort.map(str::to_string));
        }
        explicit_agent_effort(policy.reasoning_effort.as_deref(), gateway_effort, &efforts)
    }

    pub fn is_on(&self, agent: &LiveAgentRow) -> bool {
        self.policy(agent).mode != AgentOwnershipMode::Private
    }

    /// Confirmed backend state vs in-flight takeover transition.
    pub fn takeover_state(&self, agent: &LiveAgentRow) -> &'static str {
        if let Some((wanted, _)) = self.pending.get(&agent.plugin_id) {
            return if wanted.mode != AgentOwnershipMode::Private {
                "applying"
            } else {
                "restoring"
            };
        }
        if agent.policy.mode != AgentOwnershipMode::Private {
            "on"
        } else {
            "off"
        }
    }

    /// The model this agent uses: its own, or the one the backend falls back to.
    pub fn model(&self, agent: &LiveAgentRow) -> Option<String> {
        let own = self.policy(agent).default_model.clone();
        own.or_else(|| self.fallback())
    }

    fn fallback(&self) -> Option<String> {
        let ids: Vec<String> = self.choices.iter().map(|c| c.id.clone()).collect();
        merge_gateway_models(&ids, Some(&self.router))
            .into_iter()
            .next()
    }

    pub fn choices(&self) -> &[Choice] {
        &self.choices
    }

    pub fn peers(&self) -> &[PeerInfo] {
        &self.peers
    }

    pub fn choice(&self, id: &str) -> Option<&Choice> {
        self.choices.iter().find(|c| c.id == id)
    }

    pub fn vendors(&self) -> Vec<&Vendor> {
        let mut out: Vec<&Vendor> = Vec::new();
        for c in &self.choices {
            if !out.contains(&&c.vendor) {
                out.push(&c.vendor);
            }
        }
        out
    }

    /// The request to show for an agent: the one that changed phase last.
    pub fn activity(&self, plugin_id: &str) -> Option<&InFlightRequest> {
        let id = canonical_agent_id(plugin_id);
        self.inflight
            .values()
            .filter(|r| {
                r.agent
                    .as_deref()
                    .is_some_and(|a| canonical_agent_id(a) == id)
            })
            .max_by(|a, b| {
                a.phase_since_ms
                    .cmp(&b.phase_since_ms)
                    .then_with(|| a.request_id.cmp(&b.request_id))
            })
    }

    fn ignore_flight(&self, r: &InFlightRequest) -> bool {
        r.request_id.trim().is_empty()
            || self
                .finished_requests
                .iter()
                .any(|(id, start)| *start == r.started_at_ms && *id == r.request_id)
    }

    pub fn busy(&self) -> bool {
        !self.inflight.is_empty()
    }

    pub fn inflight_requests(&self) -> Vec<&InFlightRequest> {
        let mut items: Vec<&InFlightRequest> = self.inflight.values().collect();
        zenpie_x::sort::sort_by(&mut items, |a, b| {
            std::cmp::Reverse(a.started_at_ms)
                .cmp(&std::cmp::Reverse(b.started_at_ms))
                .then_with(|| a.request_id.cmp(&b.request_id))
        });
        items
    }

    pub fn installed_plugins(&self) -> &[InstalledPluginRow] {
        &self.installed
    }

    pub fn catalog_plugins(&self) -> &[CatalogPluginRow] {
        &self.offered
    }

    pub fn prefs(&self) -> &DesktopPrefs {
        &self.prefs
    }

    pub fn set_prefs(&mut self, prefs: DesktopPrefs) {
        self.prefs = prefs;
    }

    pub fn router_plugin_id(&self) -> Option<String> {
        if let Some(p) = self
            .installed
            .iter()
            .find(|p| p.slots.iter().any(|s| s == "router"))
        {
            return Some(p.id.clone());
        }
        self.offered
            .iter()
            .find(|p| p.entry.slots.iter().any(|s| s.slot == "router"))
            .map(|p| p.entry.id.clone())
    }

    pub fn router_active(&self) -> bool {
        self.installed
            .iter()
            .any(|p| p.active && p.slots.iter().any(|s| s == "router"))
    }

    pub fn observer_plugin_id(&self) -> Option<String> {
        if let Some(p) = self
            .installed
            .iter()
            .find(|p| p.slots.iter().any(|s| s == "observer"))
        {
            return Some(p.id.clone());
        }
        self.offered
            .iter()
            .find(|p| p.entry.slots.iter().any(|s| s.slot == "observer"))
            .map(|p| p.entry.id.clone())
    }

    pub fn terminal_phase(&self, plugin_id: &str) -> Option<RequestPhase> {
        self.terminal_phase_at(plugin_id, Instant::now())
    }

    pub fn terminal_phase_at(&self, plugin_id: &str, now: Instant) -> Option<RequestPhase> {
        let key = canonical_agent_id(plugin_id);
        let &(phase, at) = self.recent_terminal.get(&key)?;
        let hold = match phase {
            RequestPhase::Completed => COMPLETED_HOLD,
            RequestPhase::Failed => FAILED_HOLD,
            _ => return None,
        };
        (now.saturating_duration_since(at) < hold).then_some(phase)
    }

    pub fn has_recent_terminal(&self) -> bool {
        let now = Instant::now();
        self.recent_terminal.values().any(|&(phase, at)| {
            let hold = match phase {
                RequestPhase::Completed => COMPLETED_HOLD,
                RequestPhase::Failed => FAILED_HOLD,
                _ => return false,
            };
            now.saturating_duration_since(at) < hold
        })
    }

    #[inline(never)]
    pub fn prepare_change(&self, plugin_id: &str) -> Option<AgentSyncPolicy> {
        self.agent(plugin_id)
            .map(|agent| self.policy(agent).clone())
    }

    #[inline(never)]
    pub fn apply_policy(&mut self, plugin_id: &str, policy: AgentSyncPolicy) -> Vec<Command> {
        let Some(agent) = self.agent(plugin_id) else {
            return Vec::new();
        };
        let before = self.policy(agent).clone();
        if policy == before {
            return Vec::new();
        }

        let mut commands = Vec::new();
        if policy.reasoning_effort != before.reasoning_effort {
            let key = canonical_agent_id(plugin_id);
            let efforts = &mut self.limits.per_agent_reasoning_effort;
            match &policy.reasoning_effort {
                Some(e) => efforts.insert(key, e.clone()),
                None => efforts.remove(&key),
            };
            commands.push(Command::SaveModelPolicy(self.limits.clone()));
        }
        self.pending
            .insert(plugin_id.to_string(), (policy.clone(), Instant::now()));
        commands.push(Command::SaveAgentSyncPolicy {
            plugin_id: plugin_id.to_string(),
            policy,
        });
        commands
    }

    /// Pick a model. The thinking level moves to the nearest one the new model has.
    pub fn choose(&mut self, plugin_id: &str, model: &str) -> Vec<Command> {
        let efforts = self.efforts_of(Some(model));
        let Some(mut policy) = self.prepare_change(plugin_id) else {
            return Vec::new();
        };
        policy.sync_models = true;
        policy.default_model = Some(model.to_string());
        let key = canonical_agent_id(plugin_id);
        let gateway_effort = self.limits.reasoning_effort_for_agent(Some(&key));
        policy.reasoning_effort = resolve_effective_agent_effort(
            policy.reasoning_effort.as_deref(),
            gateway_effort,
            &efforts,
        );
        self.apply_policy(plugin_id, policy)
    }

    /// Turning an agent on settles its model, so what is shown is what gets written.
    pub fn turn(&mut self, plugin_id: &str, on: bool) -> Vec<Command> {
        if !on {
            let Some(mut policy) = self.prepare_change(plugin_id) else {
                return Vec::new();
            };
            policy.mode = AgentOwnershipMode::Private;
            return self.apply_policy(plugin_id, policy);
        }
        match self.on_policy(plugin_id) {
            Some((policy, _)) => self.apply_policy(plugin_id, policy),
            None => Vec::new(),
        }
    }

    /// Set or clear a lightweight single-agent fallback model backed by a visible 2-candidate
    /// failover route.
    ///
    /// Mutations advance strictly across backend confirmations:
    /// 1. When creating a new route, emit only `SaveRouterConfig` first; bind the agent and record
    ///    its fingerprint only after `Update::RouterConfig` confirms the route exists.
    /// 2. When leaving an auto-created route (clear or switch), emit `SaveAgentSyncPolicy` first;
    ///    delete the old route only after `Update::Agents` confirms the agent switched away.
    /// 3. Delete the auto-fallback fingerprint from `prefs.extra` only after `Update::RouterConfig`
    ///    confirms the route was removed.
    pub fn set_fallback(
        &mut self,
        plugin_id: &str,
        fallback_model_id: Option<&str>,
    ) -> Vec<Command> {
        let Some(current_model) = self.agent(plugin_id).and_then(|agent| self.model(agent)) else {
            return Vec::new();
        };
        let fallback = fallback_model_id.map(str::trim).filter(|s| !s.is_empty());
        let cfg = self.effective_router_config();
        let records = self.auto_fallback_records();

        match fallback {
            Some(fb_id) => {
                let (primary_id, previous_route_name) =
                    if let Some(route) = cfg.routes.iter().find(|r| r.name == current_model) {
                        let Some((first, _)) = self.two_candidate_failover(route) else {
                            return Vec::new();
                        };
                        (first, Some(route.name.clone()))
                    } else {
                        (current_model.clone(), None)
                    };
                if fb_id == primary_id || cfg.routes.iter().any(|r| r.name == fb_id) {
                    return Vec::new();
                }

                let existing_name = cfg
                    .routes
                    .iter()
                    .find(|r| {
                        self.two_candidate_failover(r)
                            .is_some_and(|(p, f)| p == primary_id && f == fb_id)
                    })
                    .map(|r| r.name.clone());

                if let Some(name) = existing_name {
                    if current_model == name {
                        return Vec::new();
                    }
                    let cleanup_old = previous_route_name.filter(|prev| prev != &name);
                    let cmds = self.choose(plugin_id, &name);
                    if let Some(old) = cleanup_old
                        && !cmds.is_empty()
                    {
                        self.pending_fallback.insert(
                            plugin_id.to_string(),
                            PendingFallbackOp::AgentBound {
                                expected_model: name,
                                cleanup_route: old,
                            },
                        );
                    } else {
                        self.pending_fallback.remove(plugin_id);
                    }
                    return cmds;
                }

                if let Some(inflight_name) =
                    self.pending_fallback.values().find_map(|op| match op {
                        PendingFallbackOp::RouteCreated {
                            route_name,
                            record: Some(rec),
                            ..
                        } if rec.primary == primary_id && rec.fallback == fb_id => {
                            Some(route_name.clone())
                        }
                        _ => None,
                    })
                {
                    let cleanup_old = previous_route_name.filter(|prev| prev != &inflight_name);
                    self.pending_fallback.insert(
                        plugin_id.to_string(),
                        PendingFallbackOp::RouteCreated {
                            route_name: inflight_name,
                            record: None,
                            cleanup_old_route: cleanup_old,
                        },
                    );
                    return Vec::new();
                }

                let display_name = format!(
                    "{} → {}",
                    self.model_display_name(&primary_id),
                    self.model_display_name(fb_id)
                );
                let mut taken: HashSet<String> = cfg
                    .routes
                    .iter()
                    .map(|r| r.name.clone())
                    .chain(cfg.aliases.keys().cloned())
                    .chain(self.choices.iter().map(|c| c.id.clone()))
                    .chain(self.callable.iter().map(|m| m.id.clone()))
                    .collect();
                for op in self.pending_fallback.values() {
                    if let PendingFallbackOp::RouteCreated { route_name, .. } = op {
                        taken.insert(route_name.clone());
                    }
                }
                if let Some(prev) = &previous_route_name {
                    taken.insert(prev.clone());
                }
                let name = fallback_route_slug(&primary_id, fb_id, &taken);
                let mut next_cfg = cfg;
                next_cfg.routes.push(RouterRouteDto {
                    enabled: true,
                    name: name.clone(),
                    display_name: Some(display_name.clone()),
                    strategy: "failover".into(),
                    candidates: vec![
                        self.candidate_dto_for_model(&primary_id),
                        self.candidate_dto_for_model(fb_id),
                    ],
                    ..Default::default()
                });
                let record = AutoFallbackRecord {
                    primary: primary_id,
                    fallback: fb_id.to_string(),
                    display_name,
                };
                let cleanup_old = previous_route_name.filter(|prev| prev != &name);
                self.pending_fallback.insert(
                    plugin_id.to_string(),
                    PendingFallbackOp::RouteCreated {
                        route_name: name,
                        record: Some(record),
                        cleanup_old_route: cleanup_old,
                    },
                );
                vec![Command::SaveRouterConfig(next_cfg)]
            }
            None => {
                let Some(route) = cfg.routes.iter().find(|r| r.name == current_model) else {
                    return Vec::new();
                };
                let primary_id = if let Some((first, _)) = self.two_candidate_failover(route) {
                    first
                } else if let Some(record) = records.get(&current_model) {
                    route
                        .candidates
                        .iter()
                        .find(|c| c.enabled)
                        .and_then(|c| self.resolve_candidate_ids(c).map(|r| r.full_model_id))
                        .unwrap_or_else(|| record.primary.clone())
                } else {
                    return Vec::new();
                };

                let cmds = self.choose(plugin_id, &primary_id);
                if !cmds.is_empty() {
                    self.pending_fallback.insert(
                        plugin_id.to_string(),
                        PendingFallbackOp::AgentBound {
                            expected_model: primary_id,
                            cleanup_route: current_model,
                        },
                    );
                }
                cmds
            }
        }
    }

    fn advance_fallback_on_router_config(&mut self) {
        if self.pending_fallback.is_empty() {
            return;
        }
        let Some(cfg) = self.router_config.clone() else {
            return;
        };
        let mut records = self.auto_fallback_records();
        let mut prefs_dirty = false;
        let mut bind_ready: Vec<(String, String, Option<String>)> = Vec::new();
        let mut remaining = BTreeMap::new();

        for (plugin_id, op) in std::mem::take(&mut self.pending_fallback) {
            match op {
                PendingFallbackOp::RouteCreated {
                    route_name,
                    record,
                    cleanup_old_route,
                } => {
                    if cfg.routes.iter().any(|r| r.name == route_name) {
                        if let Some(rec) = record {
                            records.insert(route_name.clone(), rec);
                            prefs_dirty = true;
                        }
                        bind_ready.push((plugin_id, route_name, cleanup_old_route));
                    } else {
                        remaining.insert(
                            plugin_id,
                            PendingFallbackOp::RouteCreated {
                                route_name,
                                record,
                                cleanup_old_route,
                            },
                        );
                    }
                }
                PendingFallbackOp::RouteDeleted { route_name } => {
                    if !cfg.routes.iter().any(|r| r.name == route_name) {
                        if records.remove(&route_name).is_some() {
                            prefs_dirty = true;
                        }
                    } else {
                        remaining.insert(plugin_id, PendingFallbackOp::RouteDeleted { route_name });
                    }
                }
                other => {
                    remaining.insert(plugin_id, other);
                }
            }
        }

        self.pending_fallback = remaining;

        if prefs_dirty {
            self.write_auto_fallback_records(&records);
            self.followup_commands
                .push(Command::SaveDesktopPrefs(self.prefs.clone()));
        }

        for (plugin_id, route_name, cleanup_old_route) in bind_ready {
            if let Some(route) = cfg.routes.iter().find(|r| r.name == route_name)
                && !self.choices.iter().any(|c| c.id == route_name)
            {
                let optimistic = self.optimistic_route_choice(route);
                self.choices.push(optimistic);
            }
            let choose_cmds = self.choose(&plugin_id, &route_name);
            if let Some(old) = cleanup_old_route
                && !choose_cmds.is_empty()
            {
                self.pending_fallback.insert(
                    plugin_id,
                    PendingFallbackOp::AgentBound {
                        expected_model: route_name,
                        cleanup_route: old,
                    },
                );
            }
            self.followup_commands.extend(choose_cmds);
        }
    }

    fn advance_fallback_on_agents(&mut self) {
        if self.pending_fallback.is_empty() {
            return;
        }
        let mut next_cfg = self.effective_router_config();
        let records = self.auto_fallback_records();
        let mut router_dirty = false;
        let mut remaining = BTreeMap::new();
        let entries: Vec<(String, PendingFallbackOp)> = std::mem::take(&mut self.pending_fallback)
            .into_iter()
            .collect();

        for (plugin_id, op) in entries {
            match op {
                PendingFallbackOp::AgentBound {
                    expected_model,
                    cleanup_route,
                } => {
                    let confirmed = self.agents.iter().flatten().any(|agent| {
                        agent.plugin_id == plugin_id
                            && agent.policy.default_model.as_deref()
                                == Some(expected_model.as_str())
                    });
                    if !confirmed {
                        remaining.insert(
                            plugin_id,
                            PendingFallbackOp::AgentBound {
                                expected_model,
                                cleanup_route,
                            },
                        );
                        continue;
                    }
                    let referenced_by_remaining = remaining
                        .iter()
                        .any(|(pid, op)| pid != &plugin_id && op.targets_route(&cleanup_route));
                    if !referenced_by_remaining
                        && self.can_cleanup_auto_fallback_route(
                            &next_cfg,
                            &records,
                            &cleanup_route,
                            &plugin_id,
                        )
                    {
                        next_cfg.routes.retain(|r| r.name != cleanup_route);
                        router_dirty = true;
                        remaining.insert(
                            plugin_id,
                            PendingFallbackOp::RouteDeleted {
                                route_name: cleanup_route,
                            },
                        );
                    }
                }
                other => {
                    remaining.insert(plugin_id, other);
                }
            }
        }

        self.pending_fallback = remaining;
        if router_dirty {
            self.followup_commands
                .push(Command::SaveRouterConfig(next_cfg));
        }
    }

    fn effective_router_config(&self) -> RouterConfigDto {
        self.router_config.clone().unwrap_or_else(|| {
            serde_json::from_value::<RouterConfigDto>(self.router.clone()).unwrap_or_default()
        })
    }

    fn auto_fallback_records(&self) -> BTreeMap<String, AutoFallbackRecord> {
        self.prefs
            .extra
            .get(AUTO_FALLBACK_ROUTES_KEY)
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default()
    }

    fn write_auto_fallback_records(&mut self, records: &BTreeMap<String, AutoFallbackRecord>) {
        if records.is_empty() {
            self.prefs.extra.remove(AUTO_FALLBACK_ROUTES_KEY);
        } else if let Ok(value) = serde_json::to_value(records) {
            self.prefs
                .extra
                .insert(AUTO_FALLBACK_ROUTES_KEY.into(), value);
        }
    }

    fn is_route_referenced_by_other_agent(&self, route_name: &str, exclude_plugin: &str) -> bool {
        self.agents.iter().flatten().any(|agent| {
            agent.plugin_id != exclude_plugin
                && self.policy(agent).default_model.as_deref() == Some(route_name)
        }) || self
            .pending_fallback
            .iter()
            .any(|(pid, op)| pid != exclude_plugin && op.targets_route(route_name))
    }

    fn can_cleanup_auto_fallback_route(
        &self,
        cfg: &RouterConfigDto,
        records: &BTreeMap<String, AutoFallbackRecord>,
        route_name: &str,
        releasing_plugin_id: &str,
    ) -> bool {
        let Some(record) = records.get(route_name) else {
            return false;
        };
        if cfg.default_route.as_deref() == Some(route_name)
            || self.is_route_referenced_by_other_agent(route_name, releasing_plugin_id)
        {
            return false;
        }
        let Some(route) = cfg.routes.iter().find(|r| r.name == route_name) else {
            return false;
        };
        self.route_matches_auto_record(route, record)
    }

    fn resolve_candidate_ids(&self, cand: &RouterCandidateDto) -> Option<ResolvedCandidate> {
        let model = cand.model.trim();
        if model.is_empty() {
            return None;
        }
        if let Some(pid) = candidate_peer_id(cand) {
            let prefix = format!("{pid}/");
            let peer_models = self
                .peers
                .iter()
                .find(|p| p.id == pid)
                .map(|p| p.models.as_slice())
                .unwrap_or(&[]);
            let (catalog_model, full_model_id) = if peer_models.iter().any(|m| m.id.trim() == model)
            {
                let full = if model.starts_with(&prefix) {
                    model.to_string()
                } else {
                    format!("{prefix}{model}")
                };
                (model.to_string(), full)
            } else if let Some(stripped) = model.strip_prefix(&prefix).filter(|s| !s.is_empty()) {
                (stripped.to_string(), model.to_string())
            } else {
                (model.to_string(), format!("{prefix}{model}"))
            };
            return Some(ResolvedCandidate {
                provider: None,
                peer_id: Some(pid.to_string()),
                catalog_model,
                full_model_id,
            });
        }
        let provider = cand
            .provider
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(prov) = provider {
            let qualified = format!("{prov}/{model}");
            let prefix = format!("{prov}/");
            let (catalog_model, full_model_id) =
                if let Some(stripped) = model.strip_prefix(&prefix).filter(|s| !s.is_empty()) {
                    let matches_gateway_rule = self
                        .find_catalog_item(cand.plugin.as_deref(), Some(prov), model)
                        .is_some()
                        || self.callable.iter().any(|m| m.id == qualified);
                    let matches_legacy_prefixed = !matches_gateway_rule
                        && (self
                            .find_catalog_item(cand.plugin.as_deref(), Some(prov), stripped)
                            .is_some()
                            || self.callable.iter().any(|m| m.id == model));
                    if matches_legacy_prefixed {
                        (stripped.to_string(), model.to_string())
                    } else {
                        (model.to_string(), qualified)
                    }
                } else {
                    (model.to_string(), qualified)
                };
            return Some(ResolvedCandidate {
                provider: Some(prov.to_string()),
                peer_id: None,
                catalog_model,
                full_model_id,
            });
        }
        let (resolved_provider, catalog_model) = match model.split_once('/') {
            Some((prov, rest)) if !prov.is_empty() && !rest.is_empty() => {
                (Some(prov.to_string()), rest.to_string())
            }
            _ => (None, model.to_string()),
        };
        Some(ResolvedCandidate {
            provider: resolved_provider,
            peer_id: None,
            catalog_model,
            full_model_id: model.to_string(),
        })
    }

    fn two_candidate_failover(&self, route: &RouterRouteDto) -> Option<(String, String)> {
        if !route.enabled {
            return None;
        }
        let strategy = route.strategy.trim();
        if !strategy.is_empty() && !strategy.eq_ignore_ascii_case("failover") {
            return None;
        }
        if route.candidates.len() != 2 || !route.candidates.iter().all(|c| c.enabled) {
            return None;
        }
        let first = self
            .resolve_candidate_ids(&route.candidates[0])?
            .full_model_id;
        let second = self
            .resolve_candidate_ids(&route.candidates[1])?
            .full_model_id;
        Some((first, second))
    }

    fn route_matches_auto_record(
        &self,
        route: &RouterRouteDto,
        record: &AutoFallbackRecord,
    ) -> bool {
        let Some((first, second)) = self.two_candidate_failover(route) else {
            return false;
        };
        first == record.primary
            && second == record.fallback
            && route.display_name.as_deref() == Some(record.display_name.as_str())
    }

    fn model_display_name(&self, model_id: &str) -> String {
        self.choice(model_id)
            .map(|c| c.name.clone())
            .unwrap_or_else(|| display_model_name(model_id))
    }

    fn plugin_for_provider(&self, provider_id: &str) -> Option<String> {
        self.descriptors
            .iter()
            .find(|d| d.provider_id == provider_id)
            .map(|d| d.plugin_id.clone())
            .or_else(|| {
                self.catalog
                    .providers
                    .iter()
                    .find(|p| p.provider_id == provider_id)
                    .map(|p| p.plugin_id.clone())
            })
    }

    fn candidate_dto_for_model(&self, model_id: &str) -> RouterCandidateDto {
        let trimmed = model_id.trim();
        if let Some(m) = self.callable.iter().find(|m| m.id == trimmed) {
            if let Some(peer_id) = m.owned_by.strip_prefix("peer:") {
                return RouterCandidateDto {
                    enabled: true,
                    target: Some("peer".into()),
                    peer_id: Some(peer_id.to_string()),
                    model: bare_id(trimmed, &m.owned_by).to_string(),
                    ..Default::default()
                };
            }
            if let Some(origin) = m.providers.first() {
                let plugin = (!origin.plugin.is_empty())
                    .then(|| origin.plugin.clone())
                    .or_else(|| self.plugin_for_provider(&origin.provider));
                return RouterCandidateDto {
                    enabled: true,
                    target: Some("provider".into()),
                    plugin,
                    provider: Some(origin.provider.clone()),
                    model: bare_id(trimmed, &origin.provider).to_string(),
                    ..Default::default()
                };
            }
        }
        if let Some(peer) = self.peers.iter().find(|p| {
            trimmed
                .strip_prefix(&p.id)
                .is_some_and(|rest| rest.starts_with('/'))
        }) {
            let bare = trimmed
                .strip_prefix(&format!("{}/", peer.id))
                .unwrap_or(trimmed);
            return RouterCandidateDto {
                enabled: true,
                target: Some("peer".into()),
                peer_id: Some(peer.id.clone()),
                model: bare.to_string(),
                ..Default::default()
            };
        }
        if let Some((provider, rest)) = trimmed.split_once('/')
            && !provider.is_empty()
            && !rest.is_empty()
        {
            return RouterCandidateDto {
                enabled: true,
                target: Some("provider".into()),
                plugin: self.plugin_for_provider(provider),
                provider: Some(provider.to_string()),
                model: rest.to_string(),
                ..Default::default()
            };
        }
        RouterCandidateDto {
            enabled: true,
            target: Some("provider".into()),
            model: trimmed.to_string(),
            ..Default::default()
        }
    }

    fn optimistic_route_choice(&self, route: &RouterRouteDto) -> Choice {
        let resolved_ids: Vec<String> = route
            .candidates
            .iter()
            .filter(|c| c.enabled)
            .filter_map(|c| self.resolve_candidate_ids(c).map(|r| r.full_model_id))
            .collect();
        let first_choice = resolved_ids.first().and_then(|id| self.choice(id));
        let vendor = first_choice
            .map(|c| c.vendor.clone())
            .unwrap_or_else(|| Vendor {
                id: "zenpie".into(),
                name: "zenpie".into(),
            });
        let mut combined_efforts = Vec::new();
        for id in &resolved_ids {
            if let Some(c) = self.choice(id) {
                combined_efforts.extend(c.efforts.iter().cloned());
            }
        }
        let efforts = normalize_effort_list(&combined_efforts);
        let context = first_choice.and_then(|c| c.context);
        let meta = self.route_choice_meta(route, None);
        Choice {
            id: route.name.clone(),
            name: route
                .display_name
                .clone()
                .unwrap_or_else(|| route.name.clone()),
            vendor,
            context,
            max_output: meta.max_output,
            sees_images: meta.sees_images,
            input_modalities: meta.input_modalities,
            output_modalities: meta.output_modalities,
            reasoning: meta.reasoning,
            tool_call: meta.tool_call,
            structured_output: meta.structured_output,
            web_search: meta.web_search,
            caching: meta.caching,
            input_price_per_million: meta.input_price_per_million,
            output_price_per_million: meta.output_price_per_million,
            is_route: true,
            route_strategy: Some(route_strategy_label(&route.strategy)),
            route_candidate_count: route.candidates.iter().filter(|c| c.enabled).count(),
            efforts,
        }
    }

    fn find_catalog_item(
        &self,
        plugin: Option<&str>,
        provider: Option<&str>,
        bare_model: &str,
    ) -> Option<&ProviderModelItem> {
        let bare = bare_model.trim();
        if bare.is_empty() {
            return None;
        }
        if let (Some(plug), Some(prov)) = (
            plugin.map(str::trim).filter(|s| !s.is_empty()),
            provider.map(str::trim).filter(|s| !s.is_empty()),
        ) && let Some(item) = self
            .catalog
            .providers
            .iter()
            .filter(|p| p.plugin_id == plug && p.provider_id == prov)
            .flat_map(|p| &p.models)
            .find(|i| i.id.trim() == bare)
        {
            return Some(item);
        }
        if let Some(prov) = provider.map(str::trim).filter(|s| !s.is_empty())
            && let Some(item) = self
                .catalog
                .providers
                .iter()
                .filter(|p| p.provider_id == prov)
                .flat_map(|p| &p.models)
                .find(|i| i.id.trim() == bare)
        {
            return Some(item);
        }
        if provider.is_none() {
            return self
                .catalog
                .providers
                .iter()
                .flat_map(|p| &p.models)
                .find(|i| i.id.trim() == bare);
        }
        None
    }

    fn candidate_choice_meta(&self, cand: &RouterCandidateDto) -> ChoiceMeta {
        let Some(resolved) = self.resolve_candidate_ids(cand) else {
            return ChoiceMeta::default();
        };
        if let Some(pid) = resolved.peer_id.as_deref() {
            let peer_model = self.peers.iter().find(|p| p.id == pid).and_then(|p| {
                p.models
                    .iter()
                    .find(|m| m.id.trim() == resolved.catalog_model)
            });
            let efforts = peer_model
                .map(|m| m.reasoning_efforts.as_slice())
                .unwrap_or(&[]);
            let limit = peer_model.and_then(|m| m.limit.as_ref());
            return meta_from_item(None, efforts, limit);
        }
        let item = self.find_catalog_item(
            cand.plugin.as_deref(),
            resolved.provider.as_deref(),
            &resolved.catalog_model,
        );
        let callable_efforts = self
            .callable
            .iter()
            .find(|m| m.id == resolved.full_model_id)
            .map(|m| m.reasoning_efforts.as_slice())
            .unwrap_or(&[]);
        let limit = item.and_then(|i| i.limit.as_ref());
        meta_from_item(item, callable_efforts, limit)
    }

    fn route_choice_meta(
        &self,
        route: &RouterRouteDto,
        route_limit: Option<&ProviderModelLimit>,
    ) -> ChoiceMeta {
        let candidate_metas: Vec<ChoiceMeta> = route
            .candidates
            .iter()
            .filter(|c| c.enabled)
            .map(|c| self.candidate_choice_meta(c))
            .collect();
        intersect_route_meta(&candidate_metas, route_limit)
    }

    fn efforts_of(&self, model: Option<&str>) -> Vec<String> {
        model
            .and_then(|m| self.choice(m))
            .map(|c| c.efforts.clone())
            .unwrap_or_default()
    }

    fn list_choices(&mut self) {
        let passthrough =
            collect_known_pure_passthrough_ids(Some(&self.router), Some(&self.catalog));
        let router_cfg = self.effective_router_config();
        self.choices =
            self.callable
                .iter()
                .filter(|m| !is_inference_model_pure_passthrough(m, &passthrough))
                .map(|m| {
                    let vendor = m.providers.first().map_or_else(
                        || {
                            let name = m
                                .owned_by
                                .strip_prefix("peer:")
                                .map(|pid| {
                                    self.peers
                                        .iter()
                                        .find(|p| p.id == pid)
                                        .map(|p| {
                                            let n = p.name.trim();
                                            if n.is_empty() { p.id.as_str() } else { n }
                                        })
                                        .unwrap_or(pid)
                                        .to_string()
                                })
                                .unwrap_or_else(|| m.owned_by.clone());
                            Vendor {
                                id: m.owned_by.clone(),
                                name,
                            }
                        },
                        |p| Vendor {
                            id: p.provider.clone(),
                            name: self.title_of(&p.plugin, &p.provider).unwrap_or_else(|| {
                                let label = Some(&p.label).filter(|l| !l.is_empty());
                                label.unwrap_or(&p.provider).clone()
                            }),
                        },
                    );
                    let matched_route = router_cfg
                        .routes
                        .iter()
                        .find(|r| r.enabled && r.name == m.id);
                    let bare = bare_id(&m.id, &vendor.id);
                    let item = if matched_route.is_some() {
                        None
                    } else {
                        self.find_catalog_item(
                            m.providers.first().map(|p| p.plugin.as_str()),
                            Some(&vendor.id),
                            bare,
                        )
                    };
                    let name = m
                        .display_name
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .or_else(|| {
                            matched_route
                                .and_then(|r| r.display_name.as_deref())
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_string)
                        })
                        .unwrap_or_else(|| agent_title(bare, item, &vendor.name));
                    let (meta, is_route, route_strategy, route_candidate_count) =
                        if let Some(route) = matched_route {
                            (
                                self.route_choice_meta(route, m.limit.as_ref()),
                                true,
                                Some(route_strategy_label(&route.strategy)),
                                route.candidates.iter().filter(|c| c.enabled).count(),
                            )
                        } else {
                            (
                                meta_from_item(item, &m.reasoning_efforts, m.limit.as_ref()),
                                false,
                                None,
                                0,
                            )
                        };
                    let context =
                        m.limit.as_ref().and_then(|l| l.context).or_else(|| {
                            item.and_then(|i| i.limit.as_ref()).and_then(|l| l.context)
                        });
                    Choice {
                        id: m.id.clone(),
                        name,
                        context,
                        max_output: meta.max_output,
                        sees_images: meta.sees_images,
                        input_modalities: meta.input_modalities,
                        output_modalities: meta.output_modalities,
                        reasoning: meta.reasoning,
                        tool_call: meta.tool_call,
                        structured_output: meta.structured_output,
                        web_search: meta.web_search,
                        caching: meta.caching,
                        input_price_per_million: meta.input_price_per_million,
                        output_price_per_million: meta.output_price_per_million,
                        is_route,
                        route_strategy,
                        route_candidate_count,
                        efforts: m.reasoning_efforts.clone(),
                        vendor,
                    }
                })
                .collect();
    }
}

fn route_strategy_label(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        "failover".to_string()
    } else {
        trimmed.to_string()
    }
}

fn candidate_peer_id(cand: &RouterCandidateDto) -> Option<&str> {
    if let Some(pid) = cand
        .peer_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(pid);
    }
    if let Some(pid) = cand
        .provider
        .as_deref()
        .and_then(|p| p.trim().strip_prefix("peer:"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(pid);
    }
    if cand.target.as_deref().map(str::trim) == Some("peer")
        || cand.plugin.as_deref().map(str::trim) == Some("peer")
    {
        return cand
            .provider
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
    }
    None
}

fn slug_part(raw: &str) -> String {
    let tail = raw.rsplit('/').next().unwrap_or(raw);
    let mut out = String::new();
    let mut prev_dash = true;
    for ch in tail.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= 24 {
            break;
        }
    }
    out.trim_matches('-').to_string()
}

fn fallback_route_slug(primary_id: &str, fallback_id: &str, taken: &HashSet<String>) -> String {
    let p = slug_part(primary_id);
    let f = slug_part(fallback_id);
    let base = match (p.is_empty(), f.is_empty()) {
        (false, false) => format!("{p}-to-{f}"),
        (false, true) => format!("{p}-fallback"),
        (true, false) => format!("fallback-{f}"),
        (true, true) => "fallback-route".to_string(),
    };
    if !taken.contains(&base) {
        return base;
    }
    for n in 2usize.. {
        let candidate = format!("{base}-{n}");
        if !taken.contains(&candidate) {
            return candidate;
        }
    }
    unreachable!("infinite counter yields a unique slug")
}

fn normalize_modality(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "text" => Some("text"),
        "image" | "images" | "vision" => Some("image"),
        "pdf" => Some("pdf"),
        "audio" => Some("audio"),
        "video" | "videos" => Some("video"),
        _ => None,
    }
}

fn collect_modalities(val: &Value, dst: &mut Vec<&'static str>) {
    let mut push = |raw: &str| {
        if let Some(norm) = normalize_modality(raw)
            && !dst.contains(&norm)
        {
            dst.push(norm);
        }
    };
    match val {
        Value::Array(arr) => {
            for item in arr.iter().filter_map(Value::as_str) {
                push(item);
            }
        }
        Value::Object(map) => {
            for (k, v) in map {
                if v.as_bool() == Some(true) {
                    push(k);
                }
            }
        }
        _ => {}
    }
}

fn order_modalities(found: &[&'static str]) -> Vec<String> {
    STANDARD_MODALITIES
        .iter()
        .copied()
        .filter(|m| found.contains(m))
        .map(str::to_string)
        .collect()
}

fn cap_bool(caps: Option<&Value>, keys: &[&str]) -> Option<bool> {
    let obj = caps?.as_object()?;
    keys.iter()
        .find_map(|k| obj.get(*k).and_then(Value::as_bool))
}

fn extract_input_modalities(caps: Option<&Value>) -> Vec<String> {
    let Some(obj) = caps.and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    if let Some(v) = obj.get("modalities").and_then(|m| m.get("input")) {
        collect_modalities(v, &mut found);
    }
    if let Some(v) = obj.get("input_modalities") {
        collect_modalities(v, &mut found);
    }
    if let Some(v) = obj.get("input") {
        collect_modalities(v, &mut found);
    }
    let explicit_image_disabled = obj
        .get("input")
        .and_then(|i| i.get("image"))
        .and_then(Value::as_bool)
        == Some(false);
    if !explicit_image_disabled
        && obj.get("vision").and_then(Value::as_bool) == Some(true)
        && !found.contains(&"image")
    {
        found.push("image");
    }
    order_modalities(&found)
}

fn extract_output_modalities(item: Option<&ProviderModelItem>) -> Vec<String> {
    let Some(item) = item else {
        return Vec::new();
    };
    let mut found = Vec::new();
    if let Some(v) = item
        .capabilities
        .as_ref()
        .and_then(|c| c.get("modalities"))
        .and_then(|m| m.get("output"))
    {
        collect_modalities(v, &mut found);
    }
    for raw in item.output_modalities() {
        if let Some(norm) = normalize_modality(&raw)
            && !found.contains(&norm)
        {
            found.push(norm);
        }
    }
    order_modalities(&found)
}

fn meta_from_item(
    item: Option<&ProviderModelItem>,
    efforts: &[String],
    limit: Option<&ProviderModelLimit>,
) -> ChoiceMeta {
    let caps = item.and_then(|i| i.capabilities.as_ref());
    let input_modalities = extract_input_modalities(caps);
    let output_modalities = extract_output_modalities(item);
    let sees_images = input_modalities.iter().any(|m| m == "image");
    let reasoning = match cap_bool(caps, &["reasoning"]) {
        Some(flag) => flag,
        None => !efforts.is_empty() || item.is_some_and(|i| !i.reasoning_efforts.is_empty()),
    };
    let tool_call = cap_bool(
        caps,
        &["tool_call", "toolCall", "tools", "function_calling"],
    )
    .unwrap_or(false);
    let structured_output = cap_bool(
        caps,
        &[
            "structured_output",
            "structuredOutput",
            "structured_outputs",
        ],
    )
    .unwrap_or(false);
    let web_search = item.is_some_and(|i| i.web_search.is_some())
        || cap_bool(caps, &["web_search", "webSearch"]).unwrap_or(false);
    let pricing = item.and_then(ProviderModelItem::pricing);
    let caching = pricing.as_ref().is_some_and(|p| {
        p.cache_read.is_some()
            || p.over_200k.as_deref().and_then(|t| t.cache_read).is_some()
            || p.over_272k.as_deref().and_then(|t| t.cache_read).is_some()
    }) || cap_bool(caps, &["caching", "prompt_caching"]).unwrap_or(false);
    let max_output = limit
        .and_then(|l| l.output)
        .or_else(|| item.and_then(|i| i.limit.as_ref()).and_then(|l| l.output));
    ChoiceMeta {
        input_modalities,
        output_modalities,
        sees_images,
        reasoning,
        tool_call,
        structured_output,
        web_search,
        caching,
        max_output,
        input_price_per_million: pricing.as_ref().and_then(|p| p.input),
        output_price_per_million: pricing.as_ref().and_then(|p| p.output),
    }
}

fn uniform_price(candidates: &[ChoiceMeta], pick: fn(&ChoiceMeta) -> Option<f64>) -> Option<f64> {
    let first = pick(candidates.first()?)?;
    candidates
        .iter()
        .all(|c| pick(c) == Some(first))
        .then_some(first)
}

fn intersect_route_meta(
    candidates: &[ChoiceMeta],
    route_limit: Option<&ProviderModelLimit>,
) -> ChoiceMeta {
    if candidates.is_empty() {
        return ChoiceMeta {
            max_output: route_limit.and_then(|l| l.output),
            ..Default::default()
        };
    }
    let input_modalities: Vec<String> = STANDARD_MODALITIES
        .iter()
        .copied()
        .filter(|m| {
            candidates
                .iter()
                .all(|c| c.input_modalities.iter().any(|x| x == m))
        })
        .map(str::to_string)
        .collect();
    let output_modalities: Vec<String> = STANDARD_MODALITIES
        .iter()
        .copied()
        .filter(|m| {
            candidates
                .iter()
                .all(|c| c.output_modalities.iter().any(|x| x == m))
        })
        .map(str::to_string)
        .collect();
    let max_output = route_limit
        .and_then(|l| l.output)
        .or_else(|| candidates.iter().filter_map(|c| c.max_output).min());
    ChoiceMeta {
        sees_images: candidates.iter().all(|c| c.sees_images),
        reasoning: candidates.iter().all(|c| c.reasoning),
        tool_call: candidates.iter().all(|c| c.tool_call),
        structured_output: candidates.iter().all(|c| c.structured_output),
        web_search: candidates.iter().all(|c| c.web_search),
        caching: candidates.iter().all(|c| c.caching),
        input_modalities,
        output_modalities,
        max_output,
        input_price_per_million: uniform_price(candidates, |c| c.input_price_per_million),
        output_price_per_million: uniform_price(candidates, |c| c.output_price_per_million),
    }
}

pub fn phase_text_for(r: &InFlightRequest, locale: zenpie_gui_model::i18n::Locale) -> &str {
    use zenpie_gui_model::i18n::{HostKey, host_text};
    match r.phase {
        RequestPhase::Routing => host_text(locale, HostKey::PhaseRouting),
        RequestPhase::Thinking => host_text(locale, HostKey::PhaseThinking),
        RequestPhase::ToolCalling => r
            .active_tool
            .as_deref()
            .unwrap_or_else(|| host_text(locale, HostKey::PhaseToolCalling)),
        RequestPhase::Answering => host_text(locale, HostKey::PhaseAnswering),
        RequestPhase::Failed => host_text(locale, HostKey::PhaseFailed),
        _ => "",
    }
}

pub fn phase_text(r: &InFlightRequest) -> &str {
    phase_text_for(r, zenpie_gui_model::i18n::current_locale())
}

pub fn effort_text_for(effort: &str, locale: zenpie_gui_model::i18n::Locale) -> &str {
    use zenpie_gui_model::i18n::{HostKey, host_text};
    match effort {
        "none" => host_text(locale, HostKey::EffortNone),
        "minimal" => host_text(locale, HostKey::EffortMinimal),
        "low" => host_text(locale, HostKey::EffortLow),
        "medium" => host_text(locale, HostKey::EffortMedium),
        "high" => host_text(locale, HostKey::EffortHigh),
        "xhigh" => host_text(locale, HostKey::EffortXhigh),
        "max" => host_text(locale, HostKey::EffortMax),
        other => other,
    }
}

pub fn effort_text(effort: &str) -> &str {
    effort_text_for(effort, zenpie_gui_model::i18n::current_locale())
}

pub fn context_text(tokens: u64) -> String {
    match tokens {
        t if t >= 1_000_000 && t % 1_000_000 < 100_000 => format!("{}M", t / 1_000_000),
        t if t >= 1_000_000 => format!("{:.1}M", t as f64 / 1e6),
        t => format!("{}K", t / 1000),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use zenpie_api::{
        ModelProviderOrigin, ModelWebSearchCapability, ProviderModelFetchStatus,
        ProviderModelsEntry,
    };

    use super::*;
    use crate::snapshot::UiSnapshot;

    fn agent_row(plugin_id: &str, model: Option<&str>, effort: Option<&str>) -> LiveAgentRow {
        LiveAgentRow {
            plugin_id: plugin_id.into(),
            name: plugin_id.into(),
            version: String::new(),
            active: true,
            detected: true,
            binary_path: None,
            last_snapshot: None,
            rules_support: Default::default(),
            private_state: Default::default(),
            policy: AgentSyncPolicy {
                mode: AgentOwnershipMode::Merge,
                default_model: model.map(str::to_string),
                reasoning_effort: effort.map(str::to_string),
                ..Default::default()
            },
            launch_status: None,
            capabilities: Default::default(),
        }
    }

    fn seed_catalog_and_models() -> Live {
        let mut live = Live::default();
        live.receive(Update::ProviderModels(ProviderModelsResponse {
            providers: vec![
                ProviderModelsEntry {
                    plugin_id: "provider-anthropic".into(),
                    provider_id: "anthropic".into(),
                    label: "Anthropic".into(),
                    status: ProviderModelFetchStatus::Ok,
                    models: vec![ProviderModelItem {
                        id: "claude-sonnet-4-6".into(),
                        name: "Claude Sonnet 4.6".into(),
                        limit: Some(ProviderModelLimit {
                            context: Some(200_000),
                            output: Some(64_000),
                        }),
                        capabilities: Some(json!({
                            "modalities": {
                                "input": ["text", "image", "pdf"],
                                "output": ["text"]
                            },
                            "reasoning": true,
                            "tool_call": true,
                            "structured_output": true,
                            "pricing": {
                                "input": 3.0,
                                "output": 15.0,
                                "cache_read": 0.3
                            }
                        })),
                        reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
                        web_search: Some(ModelWebSearchCapability {
                            protocols: vec!["anthropic".into()],
                            with_function_tools: true,
                            quirks: Vec::new(),
                        }),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                ProviderModelsEntry {
                    plugin_id: "provider-openai".into(),
                    provider_id: "openai".into(),
                    label: "OpenAI".into(),
                    status: ProviderModelFetchStatus::Ok,
                    models: vec![
                        ProviderModelItem {
                            id: "gpt-5.3-codex".into(),
                            name: "GPT-5.3 Codex".into(),
                            limit: Some(ProviderModelLimit {
                                context: Some(400_000),
                                output: Some(128_000),
                            }),
                            capabilities: Some(json!({
                                "modalities": {
                                    "input": ["text", "image", "audio"],
                                    "output": ["text", "audio"]
                                },
                                "reasoning": true,
                                "tool_call": true,
                                "structured_output": false,
                                "pricing": {
                                    "input": 2.0,
                                    "output": 8.0
                                }
                            })),
                            reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
                            web_search: None,
                            ..Default::default()
                        },
                        ProviderModelItem {
                            id: "gpt-4o-mini".into(),
                            name: "GPT-4o Mini".into(),
                            limit: Some(ProviderModelLimit {
                                context: Some(128_000),
                                output: Some(16_384),
                            }),
                            capabilities: Some(json!({
                                "modalities": {
                                    "input": ["text", "image"],
                                    "output": ["text"]
                                },
                                "reasoning": false,
                                "tool_call": true,
                                "structured_output": true,
                                "pricing": {
                                    "input": 0.15,
                                    "output": 0.6,
                                    "cache_read": 0.075
                                }
                            })),
                            ..Default::default()
                        },
                    ],
                    ..Default::default()
                },
            ],
            ..Default::default()
        }));
        live.receive(Update::DetailedModels(vec![
            InferenceModelItem {
                id: "anthropic/claude-sonnet-4-6".into(),
                display_name: Some("Claude Sonnet 4.6".into()),
                owned_by: "Anthropic".into(),
                providers: vec![ModelProviderOrigin {
                    plugin: "provider-anthropic".into(),
                    provider: "anthropic".into(),
                    label: "Anthropic".into(),
                }],
                reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
                limit: Some(ProviderModelLimit {
                    context: Some(200_000),
                    output: Some(64_000),
                }),
                ..Default::default()
            },
            InferenceModelItem {
                id: "openai/gpt-5.3-codex".into(),
                display_name: Some("GPT-5.3 Codex".into()),
                owned_by: "OpenAI".into(),
                providers: vec![ModelProviderOrigin {
                    plugin: "provider-openai".into(),
                    provider: "openai".into(),
                    label: "OpenAI".into(),
                }],
                reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
                limit: Some(ProviderModelLimit {
                    context: Some(400_000),
                    output: Some(128_000),
                }),
                ..Default::default()
            },
            InferenceModelItem {
                id: "openai/gpt-4o-mini".into(),
                display_name: Some("GPT-4o Mini".into()),
                owned_by: "OpenAI".into(),
                providers: vec![ModelProviderOrigin {
                    plugin: "provider-openai".into(),
                    provider: "openai".into(),
                    label: "OpenAI".into(),
                }],
                limit: Some(ProviderModelLimit {
                    context: Some(128_000),
                    output: Some(16_384),
                }),
                ..Default::default()
            },
        ]));
        live
    }

    #[test]
    fn snapshot_projects_model_metadata_and_route_candidate_intersection() {
        let mut live = seed_catalog_and_models();
        let mut callable = live.callable.clone();
        callable.push(InferenceModelItem {
            id: "coding-primary".into(),
            display_name: Some("Coding Primary".into()),
            owned_by: "zenpie".into(),
            providers: vec![
                ModelProviderOrigin {
                    plugin: "provider-anthropic".into(),
                    provider: "anthropic".into(),
                    label: "Anthropic".into(),
                },
                ModelProviderOrigin {
                    plugin: "provider-openai".into(),
                    provider: "openai".into(),
                    label: "OpenAI".into(),
                },
            ],
            reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
            limit: Some(ProviderModelLimit {
                context: Some(200_000),
                output: Some(64_000),
            }),
            ..Default::default()
        });
        live.receive(Update::DetailedModels(callable));
        // RouterConfig arriving after DetailedModels must rebuild choices with route intersection.
        live.receive(Update::RouterConfig(RouterConfigDto {
            routes: vec![RouterRouteDto {
                enabled: true,
                name: "coding-primary".into(),
                display_name: Some("Coding Primary".into()),
                strategy: "failover".into(),
                candidates: vec![
                    RouterCandidateDto {
                        enabled: true,
                        target: Some("provider".into()),
                        plugin: Some("provider-anthropic".into()),
                        provider: Some("anthropic".into()),
                        model: "claude-sonnet-4-6".into(),
                        ..Default::default()
                    },
                    RouterCandidateDto {
                        enabled: true,
                        target: Some("provider".into()),
                        plugin: Some("provider-openai".into()),
                        provider: Some("openai".into()),
                        model: "gpt-5.3-codex".into(),
                        ..Default::default()
                    },
                    RouterCandidateDto {
                        enabled: false,
                        target: Some("provider".into()),
                        plugin: Some("provider-openai".into()),
                        provider: Some("openai".into()),
                        model: "gpt-4o-mini".into(),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }],
            ..Default::default()
        }));

        let snap = UiSnapshot::from_live(&live, None, Vec::new());
        let json_snap = serde_json::to_value(&snap).expect("serialize snapshot");
        let choices = json_snap["choices"].as_array().expect("choices array");

        let claude = choices
            .iter()
            .find(|c| c["id"] == "anthropic/claude-sonnet-4-6")
            .expect("claude choice");
        assert_eq!(claude["inputModalities"], json!(["text", "image", "pdf"]));
        assert_eq!(claude["outputModalities"], json!(["text"]));
        assert_eq!(claude["seesImages"], json!(true));
        assert_eq!(claude["reasoning"], json!(true));
        assert_eq!(claude["toolCall"], json!(true));
        assert_eq!(claude["structuredOutput"], json!(true));
        assert_eq!(claude["webSearch"], json!(true));
        assert_eq!(claude["caching"], json!(true));
        assert_eq!(claude["maxOutput"], json!(64_000));
        assert_eq!(claude["inputPricePerMillion"], json!(3.0));
        assert_eq!(claude["outputPricePerMillion"], json!(15.0));
        assert_eq!(claude["isRoute"], json!(false));
        assert_eq!(claude["routeStrategy"], Value::Null);
        assert_eq!(claude["routeCandidateCount"], json!(0));

        let route = choices
            .iter()
            .find(|c| c["id"] == "coding-primary")
            .expect("route choice");
        assert_eq!(route["isRoute"], json!(true));
        assert_eq!(route["routeStrategy"], json!("failover"));
        assert_eq!(route["routeCandidateCount"], json!(2));
        // Intersection of [text, image, pdf] & [text, image, audio] -> [text, image]
        assert_eq!(route["inputModalities"], json!(["text", "image"]));
        // Intersection of [text] & [text, audio] -> [text]
        assert_eq!(route["outputModalities"], json!(["text"]));
        assert_eq!(route["seesImages"], json!(true));
        assert_eq!(route["reasoning"], json!(true));
        assert_eq!(route["toolCall"], json!(true));
        assert_eq!(route["structuredOutput"], json!(false));
        assert_eq!(route["webSearch"], json!(false));
        assert_eq!(route["caching"], json!(false));
        assert_eq!(route["maxOutput"], json!(64_000));
        assert_eq!(route["inputPricePerMillion"], Value::Null);
        assert_eq!(route["outputPricePerMillion"], Value::Null);
    }

    /// Simulate the gateway + AppActor command/update loop until quiescent, returning all emitted commands.
    fn pump_commands(live: &mut Live, initial: Vec<Command>) -> Vec<Command> {
        let mut history = Vec::new();
        let mut queue: std::collections::VecDeque<Command> = initial.into();
        while let Some(cmd) = queue.pop_front() {
            match &cmd {
                Command::SaveRouterConfig(cfg) => {
                    live.receive(Update::RouterConfig(cfg.clone()));
                }
                Command::SaveAgentSyncPolicy { plugin_id, policy } => {
                    let mut rows: Vec<LiveAgentRow> = live.agents.clone().unwrap_or_default();
                    if let Some(row) = rows.iter_mut().find(|r| r.plugin_id == *plugin_id) {
                        row.policy = policy.clone();
                    }
                    live.receive(Update::Agents(rows));
                }
                Command::SaveDesktopPrefs(prefs) => {
                    live.receive(Update::DesktopPrefs(prefs.clone()));
                }
                _ => {}
            }
            history.push(cmd);
            for next in live.questions() {
                queue.push_back(next);
            }
        }
        history
    }

    #[test]
    fn set_fallback_creates_visible_route_and_reuses_same_pair_across_agents() {
        let mut live = seed_catalog_and_models();
        live.receive(Update::Agents(vec![
            agent_row("agent-a", Some("anthropic/claude-sonnet-4-6"), Some("high")),
            agent_row(
                "agent-b",
                Some("anthropic/claude-sonnet-4-6"),
                Some("medium"),
            ),
        ]));

        // Setting fallback identical to primary is a no-op.
        assert!(
            live.set_fallback("agent-a", Some("anthropic/claude-sonnet-4-6"))
                .is_empty()
        );

        // Step 1: only SaveRouterConfig is emitted before gateway confirmation.
        let initial_a = live.set_fallback("agent-a", Some("openai/gpt-5.3-codex"));
        assert_eq!(initial_a.len(), 1);
        assert!(matches!(initial_a[0], Command::SaveRouterConfig(_)));
        // Agent A must not be rebound yet before SaveRouterConfig succeeds.
        assert_eq!(
            live.policy(live.agent("agent-a").expect("agent-a"))
                .default_model
                .as_deref(),
            Some("anthropic/claude-sonnet-4-6")
        );

        // Confirm through the full gateway update loop.
        let all_a = pump_commands(&mut live, initial_a);
        let save_router_pos = all_a
            .iter()
            .position(|c| matches!(c, Command::SaveRouterConfig(_)))
            .expect("must save router config");
        let save_policy_pos = all_a
            .iter()
            .position(|c| matches!(c, Command::SaveAgentSyncPolicy { plugin_id, .. } if plugin_id == "agent-a"))
            .expect("must save agent-a policy after route confirmation");
        assert!(save_router_pos < save_policy_pos);
        assert!(
            all_a
                .iter()
                .any(|c| matches!(c, Command::SaveDesktopPrefs(_)))
        );

        let cfg = live.router_config.as_ref().expect("router config updated");
        assert_eq!(cfg.routes.len(), 1);
        let route = &cfg.routes[0];
        assert!(route.enabled);
        assert_eq!(route.strategy, "failover");
        assert_eq!(
            route.display_name.as_deref(),
            Some("Claude Sonnet 4.6 → GPT-5.3 Codex")
        );
        assert_eq!(route.candidates.len(), 2);
        assert_eq!(route.candidates[0].provider.as_deref(), Some("anthropic"));
        assert_eq!(
            route.candidates[0].plugin.as_deref(),
            Some("provider-anthropic")
        );
        assert_eq!(route.candidates[0].model, "claude-sonnet-4-6");
        assert_eq!(route.candidates[1].provider.as_deref(), Some("openai"));
        assert_eq!(
            route.candidates[1].plugin.as_deref(),
            Some("provider-openai")
        );
        assert_eq!(route.candidates[1].model, "gpt-5.3-codex");

        let route_name = route.name.clone();
        let policy_a = live.policy(live.agent("agent-a").expect("agent-a"));
        assert_eq!(policy_a.default_model.as_deref(), Some(route_name.as_str()));
        assert_eq!(policy_a.reasoning_effort.as_deref(), Some("high"));

        // Fingerprint persisted in prefs.extra["auto_fallback_routes"].
        let records = live.auto_fallback_records();
        assert_eq!(
            records.get(&route_name),
            Some(&AutoFallbackRecord {
                primary: "anthropic/claude-sonnet-4-6".into(),
                fallback: "openai/gpt-5.3-codex".into(),
                display_name: "Claude Sonnet 4.6 → GPT-5.3 Codex".into(),
            })
        );

        // Agent B picking the same (primary, fb) reuses the existing route without creating another.
        let initial_b = live.set_fallback("agent-b", Some("openai/gpt-5.3-codex"));
        let all_b = pump_commands(&mut live, initial_b);
        assert!(
            !all_b
                .iter()
                .any(|c| matches!(c, Command::SaveRouterConfig(_)))
        );
        assert!(
            !all_b
                .iter()
                .any(|c| matches!(c, Command::SaveDesktopPrefs(_)))
        );
        assert_eq!(
            live.router_config
                .as_ref()
                .expect("router config")
                .routes
                .len(),
            1
        );
        assert_eq!(
            live.policy(live.agent("agent-b").expect("agent-b"))
                .default_model
                .as_deref(),
            Some(route_name.as_str())
        );
    }

    #[test]
    fn clear_fallback_deletes_unmodified_unused_auto_route_and_preserves_shared_or_edited() {
        // 1. Untouched & unshared auto-created route is deleted only after agent policy confirms.
        let mut live = seed_catalog_and_models();
        live.receive(Update::Agents(vec![agent_row(
            "agent-a",
            Some("anthropic/claude-sonnet-4-6"),
            Some("medium"),
        )]));
        let init_set = live.set_fallback("agent-a", Some("openai/gpt-5.3-codex"));
        pump_commands(&mut live, init_set);

        let init_clear = live.set_fallback("agent-a", None);
        // Before Update::Agents confirms, SaveRouterConfig must NOT be emitted yet.
        assert!(
            !init_clear
                .iter()
                .any(|c| matches!(c, Command::SaveRouterConfig(_)))
        );
        assert!(
            !init_clear
                .iter()
                .any(|c| matches!(c, Command::SaveDesktopPrefs(_)))
        );
        let all_clear = pump_commands(&mut live, init_clear);
        let save_policy_pos = all_clear
            .iter()
            .position(|c| matches!(c, Command::SaveAgentSyncPolicy { plugin_id, .. } if plugin_id == "agent-a"))
            .expect("must switch agent back first");
        let save_router_pos = all_clear
            .iter()
            .position(|c| matches!(c, Command::SaveRouterConfig(_)))
            .expect("must delete unused auto route after policy confirms");
        let save_prefs_pos = all_clear
            .iter()
            .position(|c| matches!(c, Command::SaveDesktopPrefs(_)))
            .expect("must remove fingerprint after route deletion confirms");
        assert!(save_policy_pos < save_router_pos);
        assert!(save_router_pos < save_prefs_pos);
        assert_eq!(
            live.policy(live.agent("agent-a").expect("agent-a"))
                .default_model
                .as_deref(),
            Some("anthropic/claude-sonnet-4-6")
        );
        assert!(
            live.router_config
                .as_ref()
                .expect("router config")
                .routes
                .is_empty()
        );
        assert!(!live.prefs().extra.contains_key(AUTO_FALLBACK_ROUTES_KEY));

        // 2. Shared with agent-b: clearing agent-a keeps the route; clearing agent-b deletes it.
        let mut shared = seed_catalog_and_models();
        shared.receive(Update::Agents(vec![
            agent_row("agent-a", Some("anthropic/claude-sonnet-4-6"), None),
            agent_row("agent-b", Some("anthropic/claude-sonnet-4-6"), None),
        ]));
        let c = shared.set_fallback("agent-a", Some("openai/gpt-5.3-codex"));
        pump_commands(&mut shared, c);
        let c = shared.set_fallback("agent-b", Some("openai/gpt-5.3-codex"));
        pump_commands(&mut shared, c);

        let c = shared.set_fallback("agent-a", None);
        let cmds_clear_a = pump_commands(&mut shared, c);
        assert!(
            !cmds_clear_a
                .iter()
                .any(|c| matches!(c, Command::SaveRouterConfig(_)))
        );
        assert_eq!(
            shared
                .policy(shared.agent("agent-a").expect("agent-a"))
                .default_model
                .as_deref(),
            Some("anthropic/claude-sonnet-4-6")
        );
        assert_eq!(
            shared
                .router_config
                .as_ref()
                .expect("router config")
                .routes
                .len(),
            1
        );
        let c = shared.set_fallback("agent-b", None);
        pump_commands(&mut shared, c);
        assert!(
            shared
                .router_config
                .as_ref()
                .expect("router config")
                .routes
                .is_empty()
        );

        // 3. Manually renamed route is preserved when cleared.
        let mut renamed = seed_catalog_and_models();
        renamed.receive(Update::Agents(vec![agent_row(
            "agent-a",
            Some("anthropic/claude-sonnet-4-6"),
            None,
        )]));
        let c = renamed.set_fallback("agent-a", Some("openai/gpt-5.3-codex"));
        pump_commands(&mut renamed, c);
        renamed
            .router_config
            .as_mut()
            .expect("router config")
            .routes[0]
            .display_name = Some("My Primary Backup".into());
        let c = renamed.set_fallback("agent-a", None);
        let cmds_renamed = pump_commands(&mut renamed, c);
        assert!(
            !cmds_renamed
                .iter()
                .any(|c| matches!(c, Command::SaveRouterConfig(_)))
        );
        assert_eq!(
            renamed
                .policy(renamed.agent("agent-a").expect("agent-a"))
                .default_model
                .as_deref(),
            Some("anthropic/claude-sonnet-4-6")
        );
        assert_eq!(
            renamed
                .router_config
                .as_ref()
                .expect("router config")
                .routes
                .len(),
            1
        );

        // 4. Route with manually added 3rd candidate is preserved, while agent still returns to primary.
        let mut expanded = seed_catalog_and_models();
        expanded.receive(Update::Agents(vec![agent_row(
            "agent-a",
            Some("anthropic/claude-sonnet-4-6"),
            None,
        )]));
        let c = expanded.set_fallback("agent-a", Some("openai/gpt-5.3-codex"));
        pump_commands(&mut expanded, c);
        expanded
            .router_config
            .as_mut()
            .expect("router config")
            .routes[0]
            .candidates
            .push(RouterCandidateDto {
                enabled: true,
                target: Some("provider".into()),
                plugin: Some("provider-openai".into()),
                provider: Some("openai".into()),
                model: "gpt-4o-mini".into(),
                ..Default::default()
            });
        let c = expanded.set_fallback("agent-a", None);
        let cmds_expanded = pump_commands(&mut expanded, c);
        assert!(
            !cmds_expanded
                .iter()
                .any(|c| matches!(c, Command::SaveRouterConfig(_)))
        );
        assert_eq!(
            expanded
                .policy(expanded.agent("agent-a").expect("agent-a"))
                .default_model
                .as_deref(),
            Some("anthropic/claude-sonnet-4-6")
        );
        assert_eq!(
            expanded
                .router_config
                .as_ref()
                .expect("router config")
                .routes
                .len(),
            1
        );

        // 5. Route referenced by default_route is preserved when cleared.
        let mut defaulted = seed_catalog_and_models();
        defaulted.receive(Update::Agents(vec![agent_row(
            "agent-a",
            Some("anthropic/claude-sonnet-4-6"),
            None,
        )]));
        let c = defaulted.set_fallback("agent-a", Some("openai/gpt-5.3-codex"));
        pump_commands(&mut defaulted, c);
        let rname = defaulted
            .router_config
            .as_ref()
            .expect("router config")
            .routes[0]
            .name
            .clone();
        defaulted
            .router_config
            .as_mut()
            .expect("router config")
            .default_route = Some(rname);
        let c = defaulted.set_fallback("agent-a", None);
        let cmds_defaulted = pump_commands(&mut defaulted, c);
        assert!(
            !cmds_defaulted
                .iter()
                .any(|c| matches!(c, Command::SaveRouterConfig(_)))
        );
        assert_eq!(
            defaulted
                .router_config
                .as_ref()
                .expect("router config")
                .routes
                .len(),
            1
        );

        // 6. Pre-existing manual 2-candidate failover route is reused and never auto-deleted.
        let mut manual = seed_catalog_and_models();
        manual.receive(Update::RouterConfig(RouterConfigDto {
            routes: vec![RouterRouteDto {
                enabled: true,
                name: "my-pair".into(),
                display_name: Some("Manual Pair".into()),
                strategy: "failover".into(),
                candidates: vec![
                    RouterCandidateDto {
                        enabled: true,
                        target: Some("provider".into()),
                        plugin: Some("provider-anthropic".into()),
                        provider: Some("anthropic".into()),
                        model: "claude-sonnet-4-6".into(),
                        ..Default::default()
                    },
                    RouterCandidateDto {
                        enabled: true,
                        target: Some("provider".into()),
                        plugin: Some("provider-openai".into()),
                        provider: Some("openai".into()),
                        model: "gpt-5.3-codex".into(),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }],
            ..Default::default()
        }));
        manual.receive(Update::Agents(vec![agent_row(
            "agent-a",
            Some("anthropic/claude-sonnet-4-6"),
            None,
        )]));
        let c = manual.set_fallback("agent-a", Some("openai/gpt-5.3-codex"));
        let cmds_reuse = pump_commands(&mut manual, c);
        assert!(
            !cmds_reuse
                .iter()
                .any(|c| matches!(c, Command::SaveRouterConfig(_)))
        );
        assert_eq!(
            manual
                .policy(manual.agent("agent-a").expect("agent-a"))
                .default_model
                .as_deref(),
            Some("my-pair")
        );
        let c = manual.set_fallback("agent-a", None);
        let cmds_clear_manual = pump_commands(&mut manual, c);
        assert!(
            !cmds_clear_manual
                .iter()
                .any(|c| matches!(c, Command::SaveRouterConfig(_)))
        );
        assert_eq!(
            manual
                .policy(manual.agent("agent-a").expect("agent-a"))
                .default_model
                .as_deref(),
            Some("anthropic/claude-sonnet-4-6")
        );
        assert_eq!(
            manual
                .router_config
                .as_ref()
                .expect("router config")
                .routes
                .len(),
            1
        );
    }

    #[test]
    fn switching_fallback_cleans_up_previous_unused_auto_route() {
        let mut live = seed_catalog_and_models();
        live.receive(Update::Agents(vec![agent_row(
            "agent-a",
            Some("anthropic/claude-sonnet-4-6"),
            Some("high"),
        )]));
        let c = live.set_fallback("agent-a", Some("openai/gpt-5.3-codex"));
        pump_commands(&mut live, c);
        let first_route = live.router_config.as_ref().expect("router config").routes[0]
            .name
            .clone();

        // Step 1 of switching must keep first_route intact while saving the new route.
        let switch_init = live.set_fallback("agent-a", Some("openai/gpt-4o-mini"));
        assert_eq!(switch_init.len(), 1);
        let Command::SaveRouterConfig(ref next_cfg) = switch_init[0] else {
            panic!("expected SaveRouterConfig first");
        };
        assert_eq!(next_cfg.routes.len(), 2);
        assert!(next_cfg.routes.iter().any(|r| r.name == first_route));

        pump_commands(&mut live, switch_init);
        let cfg = live.router_config.as_ref().expect("router config");
        assert_eq!(cfg.routes.len(), 1);
        assert_ne!(cfg.routes[0].name, first_route);
        assert_eq!(
            cfg.routes[0].display_name.as_deref(),
            Some("Claude Sonnet 4.6 → GPT-4o Mini")
        );
        assert_eq!(
            live.policy(live.agent("agent-a").expect("agent-a"))
                .default_model
                .as_deref(),
            Some(cfg.routes[0].name.as_str())
        );
        assert!(!live.auto_fallback_records().contains_key(&first_route));
    }

    #[test]
    fn fallback_save_failures_preserve_state_and_allow_clean_retry() {
        // 1. Route creation fails: agent stays on primary, prefs untouched; retry succeeds.
        let mut live = seed_catalog_and_models();
        live.receive(Update::Agents(vec![agent_row(
            "agent-a",
            Some("anthropic/claude-sonnet-4-6"),
            Some("high"),
        )]));
        let create_cmds = live.set_fallback("agent-a", Some("openai/gpt-5.3-codex"));
        assert_eq!(create_cmds.len(), 1);
        assert!(matches!(create_cmds[0], Command::SaveRouterConfig(_)));
        live.receive(Update::Error("router save failed".into()));
        assert!(live.questions().is_empty());
        assert_eq!(
            live.policy(live.agent("agent-a").expect("agent-a"))
                .default_model
                .as_deref(),
            Some("anthropic/claude-sonnet-4-6")
        );
        assert!(live.auto_fallback_records().is_empty());

        // Retry creating route succeeds cleanly.
        let retry_create = live.set_fallback("agent-a", Some("openai/gpt-5.3-codex"));
        pump_commands(&mut live, retry_create);
        let route_name = live.router_config.as_ref().expect("router config").routes[0]
            .name
            .clone();
        assert_eq!(
            live.policy(live.agent("agent-a").expect("agent-a"))
                .default_model
                .as_deref(),
            Some(route_name.as_str())
        );

        // 2. Clear fallback fails on SaveAgentSyncPolicy: route & fingerprint stay intact.
        let clear_cmds = live.set_fallback("agent-a", None);
        assert!(
            clear_cmds
                .iter()
                .any(|c| matches!(c, Command::SaveAgentSyncPolicy { .. }))
        );
        assert!(
            !clear_cmds
                .iter()
                .any(|c| matches!(c, Command::SaveRouterConfig(_)))
        );
        live.receive(Update::Error("policy save failed".into()));
        assert!(live.questions().is_empty());
        // Agent A still points to the still-existing route and its fingerprint remains recorded.
        assert_eq!(
            live.policy(live.agent("agent-a").expect("agent-a"))
                .default_model
                .as_deref(),
            Some(route_name.as_str())
        );
        assert_eq!(
            live.router_config
                .as_ref()
                .expect("router config")
                .routes
                .len(),
            1
        );
        assert!(live.auto_fallback_records().contains_key(&route_name));

        // 3. Switch fallback: new route saves, then SaveAgentSyncPolicy fails -> old route preserved.
        let switch_cmds = live.set_fallback("agent-a", Some("openai/gpt-4o-mini"));
        let Command::SaveRouterConfig(saved_both) = switch_cmds
            .into_iter()
            .next()
            .expect("SaveRouterConfig for new route")
        else {
            panic!("expected SaveRouterConfig");
        };
        assert_eq!(saved_both.routes.len(), 2);
        live.receive(Update::RouterConfig(saved_both));
        let followups = live.questions();
        assert!(
            followups
                .iter()
                .any(|c| matches!(c, Command::SaveAgentSyncPolicy { .. }))
        );
        assert!(
            !followups
                .iter()
                .any(|c| matches!(c, Command::SaveRouterConfig(_)))
        );
        // Simulate SaveAgentSyncPolicy failure before agent moves to new route.
        live.receive(Update::Error("switch policy failed".into()));
        assert!(live.questions().is_empty());
        // Old route is still present and agent-a still validly points to it.
        assert!(
            live.router_config
                .as_ref()
                .expect("router config")
                .routes
                .iter()
                .any(|r| r.name == route_name)
        );
        assert_eq!(
            live.policy(live.agent("agent-a").expect("agent-a"))
                .default_model
                .as_deref(),
            Some(route_name.as_str())
        );

        // Retry switch reuses the already-created new route and cleans up old route after binding.
        let retry_switch = live.set_fallback("agent-a", Some("openai/gpt-4o-mini"));
        assert!(
            !retry_switch
                .iter()
                .any(|c| matches!(c, Command::SaveRouterConfig(_)))
        );
        pump_commands(&mut live, retry_switch);
        let cfg = live.router_config.as_ref().expect("router config");
        assert_eq!(cfg.routes.len(), 1);
        assert!(!cfg.routes.iter().any(|r| r.name == route_name));
        assert!(!live.auto_fallback_records().contains_key(&route_name));

        // 4. Retry clear succeeds and cleans up remaining auto route + fingerprint.
        let retry_clear = live.set_fallback("agent-a", None);
        pump_commands(&mut live, retry_clear);
        assert_eq!(
            live.policy(live.agent("agent-a").expect("agent-a"))
                .default_model
                .as_deref(),
            Some("anthropic/claude-sonnet-4-6")
        );
        assert!(
            live.router_config
                .as_ref()
                .expect("router config")
                .routes
                .is_empty()
        );
        assert!(!live.prefs().extra.contains_key(AUTO_FALLBACK_ROUTES_KEY));
    }

    #[test]
    fn provider_prefixed_catalog_id_roundtrips_intersection_reuse_and_clear() {
        let mut live = seed_catalog_and_models();
        let mut catalog = live.catalog.clone();
        catalog.providers.push(ProviderModelsEntry {
            plugin_id: "provider-openrouter".into(),
            provider_id: "openrouter".into(),
            label: "OpenRouter".into(),
            status: ProviderModelFetchStatus::Ok,
            models: vec![ProviderModelItem {
                id: "openrouter/free".into(),
                name: "OpenRouter Free".into(),
                limit: Some(ProviderModelLimit {
                    context: Some(256_000),
                    output: Some(32_000),
                }),
                capabilities: Some(json!({
                    "modalities": {
                        "input": ["text", "image", "pdf"],
                        "output": ["text"]
                    },
                    "reasoning": true,
                    "tool_call": true,
                    "structured_output": true,
                    "pricing": {
                        "input": 0.0,
                        "output": 0.0,
                        "cache_read": 0.0
                    }
                })),
                reasoning_efforts: vec!["low".into(), "medium".into()],
                web_search: Some(ModelWebSearchCapability {
                    protocols: vec!["openai_chat".into()],
                    with_function_tools: true,
                    quirks: Vec::new(),
                }),
                ..Default::default()
            }],
            ..Default::default()
        });
        live.receive(Update::ProviderModels(catalog));

        // Gateway emits qualified ID `format!("{provider_id}/{item.id}")` = `openrouter/openrouter/free`.
        let mut callable = live.callable.clone();
        callable.push(InferenceModelItem {
            id: "openrouter/openrouter/free".into(),
            display_name: Some("OpenRouter Free".into()),
            owned_by: "OpenRouter".into(),
            providers: vec![ModelProviderOrigin {
                plugin: "provider-openrouter".into(),
                provider: "openrouter".into(),
                label: "OpenRouter".into(),
            }],
            reasoning_efforts: vec!["low".into(), "medium".into()],
            limit: Some(ProviderModelLimit {
                context: Some(256_000),
                output: Some(32_000),
            }),
            ..Default::default()
        });
        live.receive(Update::DetailedModels(callable));

        live.receive(Update::Agents(vec![
            agent_row(
                "agent-a",
                Some("openrouter/openrouter/free"),
                Some("medium"),
            ),
            agent_row("agent-b", Some("openrouter/openrouter/free"), Some("low")),
        ]));

        // Agent A sets fallback -> builds candidate with provider="openrouter", model="openrouter/free".
        let c = live.set_fallback("agent-a", Some("anthropic/claude-sonnet-4-6"));
        pump_commands(&mut live, c);
        let route = &live.router_config.as_ref().expect("router config").routes[0];
        let route_name = route.name.clone();
        assert_eq!(route.candidates[0].provider.as_deref(), Some("openrouter"));
        assert_eq!(route.candidates[0].model, "openrouter/free");

        // Route intersection must resolve catalog item "openrouter/free" without stripping "openrouter/" twice.
        let mut callable_with_route = live.callable.clone();
        callable_with_route.push(InferenceModelItem {
            id: route_name.clone(),
            display_name: route.display_name.clone(),
            owned_by: "zenpie".into(),
            reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
            limit: Some(ProviderModelLimit {
                context: Some(200_000),
                output: Some(32_000),
            }),
            ..Default::default()
        });
        live.receive(Update::DetailedModels(callable_with_route));
        let route_choice = live.choice(&route_name).expect("route choice present");
        assert!(route_choice.is_route);
        assert_eq!(route_choice.input_modalities, vec!["text", "image", "pdf"]);
        assert_eq!(route_choice.output_modalities, vec!["text"]);
        assert!(route_choice.sees_images);
        assert!(route_choice.reasoning);
        assert!(route_choice.tool_call);
        assert!(route_choice.structured_output);
        assert!(route_choice.web_search);
        assert!(route_choice.caching);

        // Agent B selecting the same (openrouter/openrouter/free, anthropic/claude-sonnet-4-6) reuses the route.
        let c_b = live.set_fallback("agent-b", Some("anthropic/claude-sonnet-4-6"));
        let all_b = pump_commands(&mut live, c_b);
        assert!(
            !all_b
                .iter()
                .any(|c| matches!(c, Command::SaveRouterConfig(_)))
        );
        assert_eq!(
            live.router_config
                .as_ref()
                .expect("router config")
                .routes
                .len(),
            1
        );
        assert_eq!(
            live.policy(live.agent("agent-b").expect("agent-b"))
                .default_model
                .as_deref(),
            Some(route_name.as_str())
        );

        // Clearing B returns B to exact qualified ID `openrouter/openrouter/free`, keeping route for A.
        let clear_b = live.set_fallback("agent-b", None);
        pump_commands(&mut live, clear_b);
        assert_eq!(
            live.policy(live.agent("agent-b").expect("agent-b"))
                .default_model
                .as_deref(),
            Some("openrouter/openrouter/free")
        );
        assert_eq!(
            live.router_config
                .as_ref()
                .expect("router config")
                .routes
                .len(),
            1
        );

        // Clearing A returns A to `openrouter/openrouter/free` and cleans up route + fingerprint.
        let clear_a = live.set_fallback("agent-a", None);
        pump_commands(&mut live, clear_a);
        assert_eq!(
            live.policy(live.agent("agent-a").expect("agent-a"))
                .default_model
                .as_deref(),
            Some("openrouter/openrouter/free")
        );
        assert!(
            live.router_config
                .as_ref()
                .expect("router config")
                .routes
                .is_empty()
        );
        assert!(!live.prefs().extra.contains_key(AUTO_FALLBACK_ROUTES_KEY));
    }
}
