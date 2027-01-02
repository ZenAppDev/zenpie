//! What the backend last said, and what the operator just asked for. No drawing here.

mod extensions;
mod needs;
mod plugins;
mod vendors;

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use zenpie_abi::json::Value;
use zenpie_api::{
    BudgetStatusDto, FlowMetricsDto, InFlightRequest, InferenceModelItem, McpServerInfo,
    ModelPolicyDto, NetworkConfigDto, NetworkTestResultDto, PeerInfo, PluginUiDescribe, PoolStatus,
    ProviderDescriptorInfo, ProviderModelsResponse, ProviderQuotaEntry, RemoteQuotaNodeStatus,
    RequestPhase, RouterConfigDto, RouterStatus, SyncStatus, UsageStatusDto, UsageSummaryDto,
};
use zenpie_decl::Assignment;
use zenpie_gui_model::agent_sync::{
    AgentOwnershipMode, AgentSyncPolicy, GlobalRulesSnapshot, cap_images,
    collect_known_pure_passthrough_ids, explicit_agent_effort, is_inference_model_pure_passthrough,
    merge_gateway_models, resolve_effective_agent_effort,
};
use zenpie_gui_model::cli_install::CliInstallInfo;
use zenpie_gui_model::federation::TraceRow;
use zenpie_gui_model::hub::CustomProviderPreset;
use zenpie_gui_model::local_gateway::LocalGatewayAvailability;
use zenpie_gui_model::matrix::{MatrixRow, canonical_agent_id};
use zenpie_gui_model::model_names::{agent_title, bare_id};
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
    pub sees_images: bool,
    pub efforts: Vec<String>,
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
            Update::RouterConfig(cfg) => self.router_config = Some(cfg),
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
                self.wanted_models.clear();
                self.wanted_rows.clear();
                self.removing.retain(|_, sent| !*sent);
                return Some(message);
            }
            _ => {}
        }
        None
    }

    /// What to ask the backend now: which plugin takes a typed-in address, and the declarative
    /// settings schema for active provider plugins.
    pub fn questions(&mut self) -> Vec<Command> {
        let mut out = Vec::new();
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

    fn efforts_of(&self, model: Option<&str>) -> Vec<String> {
        model
            .and_then(|m| self.choice(m))
            .map(|c| c.efforts.clone())
            .unwrap_or_default()
    }

    fn list_choices(&mut self) {
        let passthrough =
            collect_known_pure_passthrough_ids(Some(&self.router), Some(&self.catalog));
        self.choices = self
            .callable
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
                let bare = bare_id(&m.id, &vendor.id);
                let item = self
                    .catalog
                    .providers
                    .iter()
                    .filter(|p| p.provider_id == vendor.id)
                    .flat_map(|p| &p.models)
                    .find(|i| i.id.trim() == bare);
                let name = m
                    .display_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| agent_title(bare, item, &vendor.name));
                Choice {
                    id: m.id.clone(),
                    name,
                    context: m.limit.as_ref().and_then(|l| l.context),
                    sees_images: item
                        .and_then(|i| cap_images(&i.capabilities))
                        .unwrap_or(false),
                    efforts: m.reasoning_efforts.clone(),
                    vendor,
                }
            })
            .collect();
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
