//! Serializable, redacted UI snapshot projected from `Live`.

mod extra;

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use zenpie_api::RequestPhase;
use zenpie_gui_model::i18n::{HostKey, Locale, current_locale, host_fmt, host_text};
use zenpie_gui_model::matrix::canonical_agent_id;
use zenpie_gui_model::session::{InstanceConnectionState, LiveAgentRow};

use crate::add::UiTool;
use crate::live::{
    Addable, AuthMethod, Extension, Fetch, Kind, Kit, Live, Need, Quota, RemoteQuotaRow, Tried,
    VendorRow, context_text, effort_text_for, phase_text_for,
};

pub use extra::*;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiEffort {
    pub value: String,
    pub label: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiQuotaWindow {
    pub name: String,
    pub used: Option<f64>,
    pub remaining: Option<f64>,
    pub resets_at: Option<String>,
    pub aside: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiQuota {
    pub used: Option<f64>,
    pub remaining: Option<f64>,
    pub text: String,
    /// When the window that `text` speaks of resets.
    pub resets_at: Option<String>,
    pub plan: Option<String>,
    pub balance_text: Option<String>,
    pub windows: Vec<UiQuotaWindow>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiAgent {
    pub id: String,
    pub canonical_id: String,
    pub name: String,
    pub detected: bool,
    pub on: bool,
    pub takeover: &'static str,
    pub backed_up: bool,
    pub phase: &'static str,
    pub status_text: String,
    pub model_id: Option<String>,
    pub model_name: Option<String>,
    pub vendor_id: Option<String>,
    pub vendor_name: Option<String>,
    pub context_text: Option<String>,
    pub effort: Option<String>,
    pub efforts: Vec<UiEffort>,
    pub yolo_mode: bool,
    pub sync_models: bool,
    pub sync_mcp: bool,
    pub sync_skills: bool,
    pub sync_rules: bool,
    pub icon: Option<String>,
    /// The kinds of extension it can use.
    pub takes: Vec<Kind>,
    /// Where its rules and its skills lie.
    pub rules_path: Option<String>,
    pub has_private_rules: bool,
    pub has_managed_rules: bool,
    pub skills_dir: Option<String>,
}

/// An agent that can be added.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiNewAgent {
    pub id: String,
    pub canonical_id: String,
    pub name: String,
    pub found: bool,
    pub paused: bool,
    pub icon: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiChoice {
    pub id: String,
    pub name: String,
    pub vendor_id: String,
    pub vendor_name: String,
    pub context: Option<u64>,
    pub context_text: Option<String>,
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
    pub efforts: Vec<UiEffort>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiVendorRef {
    pub id: String,
    pub name: String,
    pub icon: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiOffer {
    pub id: String,
    pub name: String,
    pub on: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiKey {
    pub id: u64,
    pub label: String,
    pub masked: String,
    pub health: String,
    pub cooldown_secs: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiAddress {
    pub label: String,
    pub base_url: String,
    pub protocol: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiAuthMethod {
    pub id: String,
    pub label: String,
    pub flow: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiVendorRow {
    pub plugin: String,
    pub id: String,
    pub name: String,
    pub plan: String,
    pub title: String,
    pub pool: String,
    pub keys: Vec<UiKey>,
    pub strategy: String,
    pub address: Option<UiAddress>,
    pub models: Vec<UiOffer>,
    pub fetch_state: &'static str,
    pub fetch_error: Option<String>,
    pub quota: Option<UiQuota>,
    pub used_by_agent_ids: Vec<String>,
    pub auth_methods: Vec<UiAuthMethod>,
    pub keyless: bool,
    pub has_settings: bool,
    pub icon: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiPlan {
    pub plugin: String,
    pub id: String,
    pub name: String,
    pub console: Option<String>,
    pub auth_methods: Vec<UiAuthMethod>,
    pub keyless: bool,
    pub has_settings: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum UiAddable {
    #[serde(rename_all = "camelCase")]
    Plugin {
        id: String,
        name: String,
        paused: bool,
        is_any_address: bool,
        icon: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    Ready {
        plugin: String,
        name: String,
        plans: Vec<UiPlan>,
        icon: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    Address {
        id: String,
        label: String,
        protocol: String,
        base_url: String,
        is_any_address: bool,
    },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiNeed {
    pub kind: &'static str,
    pub text: &'static str,
    pub why: String,
    pub details: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiGetting {
    pub id: String,
    pub needs: Option<Vec<UiNeed>>,
    pub sending: bool,
    pub problem: Option<String>,
    pub with: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiExtOAuth {
    pub signed_in: bool,
    pub issuer: Option<String>,
    pub dead: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiExtension {
    pub key: String,
    pub id: String,
    pub kind: Kind,
    pub name: String,
    pub note: String,
    /// An MCP server that this machine runs.
    pub local: bool,
    pub keys: Vec<UiExtKey>,
    pub oauth: Option<UiExtOAuth>,
    pub source: Option<UiSource>,
    pub lazy: Option<bool>,
    pub removable: bool,
    /// Plugins of the agents that use it.
    pub used_by: Vec<String>,
    pub trying: bool,
    pub tools: Option<Vec<UiTool>>,
    pub problem: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UiExtKey {
    pub name: String,
    pub given: bool,
}

/// Where something was downloaded from.
#[derive(Debug, Clone, Serialize)]
pub struct UiSource {
    pub name: String,
    pub url: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiUndoNotice {
    pub token: String,
    pub label: String,
    pub remaining_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiRemoteQuotaRow {
    pub node_id: String,
    pub node_name: String,
    pub plugin: String,
    pub id: String,
    pub name: String,
    pub quota: UiQuota,
    pub icon: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiRemoteQuotaNode {
    pub node_id: String,
    pub node_name: String,
    pub reachable: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiSnapshot {
    pub loaded: bool,
    pub service: &'static str,
    pub theme_override: Option<&'static str>,
    pub locale_override: Option<&'static str>,
    pub agents: Vec<UiAgent>,
    pub new_agents: Vec<UiNewAgent>,
    pub choices: Vec<UiChoice>,
    pub choice_vendors: Vec<UiVendorRef>,
    pub vendors: Vec<UiVendorRow>,
    pub remote_quotas: Vec<UiRemoteQuotaRow>,
    pub remote_quota_nodes: Vec<UiRemoteQuotaNode>,
    pub addable: Vec<UiAddable>,
    pub any_address: Option<UiAddable>,
    pub index_missing: bool,
    pub index_loading: bool,
    pub plugins_updating: bool,
    pub getting: Option<UiGetting>,
    pub marks: BTreeMap<String, String>,
    pub extensions: Vec<UiExtension>,
    /// The kinds whose plugin runs.
    pub ext_ready: Vec<Kind>,
    pub rules_text: String,
    pub kits: Vec<Kit>,
    pub inflight: Vec<UiInFlight>,
    pub flow: Option<UiFlow>,
    pub traces: Vec<UiTraceRow>,
    pub usage_status: Option<UiUsageStatus>,
    pub usage_summary: Option<UiUsageSummary>,
    pub usage_budget: Option<UiBudget>,
    pub router: UiRouterState,
    pub plugins: Vec<UiInstalledPlugin>,
    pub network: Option<UiNetworkState>,
    pub sync: Option<UiSyncState>,
    pub workspace: UiWorkspaceState,
    pub ota: UiOtaState,
    pub prefs: UiPrefs,
    pub last_error: Option<String>,
    pub last_notice: Option<String>,
    pub pending_undos: Vec<UiUndoNotice>,
}

impl UiSnapshot {
    pub fn from_live(
        live: &Live,
        last_error: Option<String>,
        pending_undos: Vec<UiUndoNotice>,
    ) -> Self {
        Self::from_live_with_locale(live, last_error, pending_undos, current_locale())
    }

    pub fn from_live_with_locale(
        live: &Live,
        last_error: Option<String>,
        pending_undos: Vec<UiUndoNotice>,
        locale: Locale,
    ) -> Self {
        let vendor_rows = live.vendor_rows();
        let agents = live
            .agents()
            .map(|a| project_agent(live, a, &vendor_rows, locale))
            .collect();
        let new_agents = live
            .new_agents()
            .into_iter()
            .map(|a| UiNewAgent {
                canonical_id: canonical_agent_id(&a.plugin.id),
                icon: live.icon(&a.plugin.id).map(Into::into),
                id: a.plugin.id,
                name: a.plugin.name,
                found: a.found,
                paused: a.plugin.paused,
            })
            .collect();
        let choices = live
            .choices()
            .iter()
            .map(|c| UiChoice {
                id: c.id.clone(),
                name: c.name.clone(),
                vendor_id: c.vendor.id.clone(),
                vendor_name: c.vendor.name.clone(),
                context: c.context,
                context_text: c.context.map(context_text),
                max_output: c.max_output,
                sees_images: c.sees_images,
                input_modalities: c.input_modalities.clone(),
                output_modalities: c.output_modalities.clone(),
                reasoning: c.reasoning,
                tool_call: c.tool_call,
                structured_output: c.structured_output,
                web_search: c.web_search,
                caching: c.caching,
                input_price_per_million: c.input_price_per_million,
                output_price_per_million: c.output_price_per_million,
                is_route: c.is_route,
                route_strategy: c.route_strategy.clone(),
                route_candidate_count: c.route_candidate_count,
                efforts: c
                    .efforts
                    .iter()
                    .map(|e| UiEffort {
                        value: e.clone(),
                        label: effort_text_for(e, locale).to_string(),
                    })
                    .collect(),
            })
            .collect();
        let choice_vendors = live
            .vendors()
            .into_iter()
            .map(|v| {
                let icon = vendor_rows
                    .iter()
                    .find(|row| row.at.id == v.id && row.address.is_none())
                    .and_then(|row| live.vendor_icon(&row.at.plugin))
                    .or_else(|| live.provider_icon(&v.id))
                    .map(Into::into);
                UiVendorRef {
                    id: v.id.clone(),
                    name: v.name.clone(),
                    icon,
                }
            })
            .collect();
        let vendors = vendor_rows
            .iter()
            .map(|row| project_vendor(live, row))
            .collect();
        let remote_quotas = live
            .remote_quota_rows()
            .into_iter()
            .map(|row| project_remote_quota(live, row))
            .collect();
        let active_remote_id = live.workspace_active.remote_id();
        let remote_quota_nodes = live
            .remote_quota_nodes
            .iter()
            .filter(|n| !active_remote_id.is_some_and(|active| active == n.node_id))
            .map(|n| UiRemoteQuotaNode {
                node_id: n.node_id.clone(),
                node_name: n.node_name.clone(),
                reachable: n.reachable,
                error: n.error.clone(),
            })
            .collect();
        let addable = live
            .addable("")
            .into_iter()
            .map(|item| project_addable(live, item))
            .collect();
        let any_address = live.any_address().map(|item| project_addable(live, item));
        let getting = live.getting.as_ref().map(|g| UiGetting {
            id: g.id().to_string(),
            needs: g
                .needs
                .as_ref()
                .map(|all| all.iter().cloned().map(project_need).collect()),
            sending: g.sending,
            problem: g.problem.clone(),
            with: g
                .with
                .as_ref()
                .map(|_| host_text(locale, HostKey::SnapshotProtocolBridgeWith).into()),
        });

        let mut marks = BTreeMap::new();
        for (words, svg) in live.marks() {
            for word in words {
                marks.entry(word).or_insert_with(|| svg.to_string());
            }
        }

        Self {
            loaded: live.loaded(),
            service: match live.service {
                InstanceConnectionState::Connecting => "connecting",
                InstanceConnectionState::Running | InstanceConnectionState::SafeMode => "connected",
                InstanceConnectionState::Disconnected => "disconnected",
                InstanceConnectionState::Stopped | InstanceConnectionState::NotInstalled => {
                    "stopped"
                }
            },
            theme_override: crate::theme_override_from_env(),
            locale_override: crate::locale::locale_override_code(),
            agents,
            new_agents,
            choices,
            choice_vendors,
            vendors,
            remote_quotas,
            remote_quota_nodes,
            addable,
            any_address,
            index_missing: live.index_missing(),
            index_loading: live.index_loading,
            plugins_updating: live.plugins_updating,
            getting,
            marks,
            extensions: live
                .extensions()
                .into_iter()
                .map(project_extension)
                .collect(),
            ext_ready: Kind::ALL
                .into_iter()
                .filter(|k| live.hub(*k).is_some())
                .collect(),
            rules_text: live.rules_text().into(),
            kits: live.kits(),
            inflight: project_inflight_with_locale(live, locale),
            flow: project_flow(live),
            traces: project_traces(live),
            usage_status: project_usage_status(live),
            usage_summary: project_usage_summary(live),
            usage_budget: project_budget(live),
            router: project_router(live),
            plugins: project_plugins(live),
            network: project_network(live),
            sync: project_sync(live),
            workspace: project_workspace(live),
            ota: project_ota(live),
            prefs: project_prefs(live),
            last_error,
            last_notice: live.last_notice.clone(),
            pending_undos,
        }
    }
}

fn project_agent(
    live: &Live,
    agent: &LiveAgentRow,
    vendor_rows: &[VendorRow],
    locale: Locale,
) -> UiAgent {
    let on = live.is_on(agent);
    let policy = live.policy(agent);
    let model_id = live.model(agent);
    let choice = model_id.as_deref().and_then(|id| live.choice(id));
    let model_name = match (choice, model_id.as_deref()) {
        (Some(c), _) => Some(c.name.clone()),
        (None, Some(m)) => Some(m.rsplit('/').next().unwrap_or(m).to_string()),
        (None, None) => None,
    };
    let vendor_name = choice.map(|c| {
        vendor_rows
            .iter()
            .find(|v| v.at.id == c.vendor.id)
            .map(|v| v.name.clone())
            .unwrap_or_else(|| c.vendor.name.clone())
    });
    let activity = live.activity(&agent.plugin_id);
    let terminal = if activity.is_none() {
        live.terminal_phase(&agent.plugin_id)
    } else {
        None
    };
    let phase = if !on {
        "off"
    } else if let Some(req) = activity {
        phase_str(req.phase)
    } else {
        match terminal {
            Some(RequestPhase::Completed) => "completed",
            Some(RequestPhase::Failed) => "failed",
            _ => "idle",
        }
    };
    let status_text = if !agent.detected {
        host_text(locale, HostKey::PhaseNotInstalled).into()
    } else if !on {
        String::new()
    } else if let Some(req) = activity {
        let secs = seconds_since(req.phase_since_ms).to_string();
        host_fmt(
            locale,
            HostKey::PhaseElapsed,
            &[("phase", phase_text_for(req, locale)), ("secs", &secs)],
        )
    } else if let Some(done) = terminal {
        match done {
            RequestPhase::Completed => host_text(locale, HostKey::PhaseCompleted).into(),
            RequestPhase::Failed => host_text(locale, HostKey::PhaseFailed).into(),
            _ => host_text(locale, HostKey::PhaseIdle).into(),
        }
    } else {
        host_text(locale, HostKey::PhaseIdle).into()
    };

    UiAgent {
        id: agent.plugin_id.clone(),
        canonical_id: canonical_agent_id(&agent.plugin_id),
        name: agent.name.clone(),
        detected: agent.detected,
        on,
        takeover: live.takeover_state(agent),
        backed_up: agent.last_snapshot.is_some(),
        phase,
        status_text,
        model_id,
        model_name,
        vendor_id: choice.map(|c| c.vendor.id.clone()),
        vendor_name,
        context_text: choice.and_then(|c| c.context).map(context_text),
        effort: live.effective_effort(agent),
        efforts: choice
            .map(|c| {
                c.efforts
                    .iter()
                    .map(|e| UiEffort {
                        value: e.clone(),
                        label: effort_text_for(e, locale).to_string(),
                    })
                    .collect()
            })
            .unwrap_or_default(),
        yolo_mode: policy.yolo_mode,
        sync_models: policy.sync_models,
        sync_mcp: policy.sync_mcp,
        sync_skills: policy.sync_skills,
        sync_rules: policy.sync_rules,
        icon: live.icon(&agent.plugin_id).map(Into::into),
        takes: Kind::ALL
            .into_iter()
            .filter(|k| live.takes(agent, *k))
            .collect(),
        rules_path: agent.rules_support.global_path.clone(),
        has_private_rules: agent.private_state.has_private_rules,
        has_managed_rules: agent.private_state.has_managed_rules,
        skills_dir: agent
            .capabilities
            .skills_dir
            .clone()
            .or_else(|| agent.private_state.skills_dir.clone()),
    }
}

fn project_need(need: Need) -> UiNeed {
    let Need {
        kind,
        text,
        why,
        details,
    } = need;
    UiNeed {
        kind,
        text,
        why,
        details,
    }
}

fn project_extension(e: Extension) -> UiExtension {
    let (trying, tools, problem) = match e.tried {
        None => (false, None, None),
        Some(Tried::Asking) => (true, None, None),
        Some(Tried::Tools(tools)) => (false, Some(tools), None),
        Some(Tried::Failed(why)) => (false, None, Some(why)),
    };
    UiExtension {
        key: e.at.to_string(),
        id: e.at.id,
        kind: e.at.kind,
        name: e.name,
        note: e.note,
        local: e.local,
        keys: e
            .keys
            .into_iter()
            .map(|(name, given)| UiExtKey { name, given })
            .collect(),
        oauth: e.oauth.map(|o| UiExtOAuth {
            signed_in: o.signed_in,
            issuer: o.issuer,
            dead: o.dead,
        }),
        source: e.source.map(|(repository, commit)| UiSource {
            url: format!("https://github.com/{repository}/tree/{commit}"),
            name: repository,
        }),
        lazy: e.lazy,
        removable: e.removable,
        used_by: e.used_by,
        trying,
        tools,
        problem,
    }
}

fn project_auth_methods(methods: &[AuthMethod]) -> Vec<UiAuthMethod> {
    methods
        .iter()
        .map(|m| UiAuthMethod {
            id: m.id.clone(),
            label: m.label.clone(),
            flow: m.flow.clone(),
        })
        .collect()
}

fn project_quota(q: &Quota) -> UiQuota {
    UiQuota {
        used: q.used,
        remaining: q.used.map(|u| (100.0 - u).clamp(0.0, 100.0)),
        text: q.text.clone(),
        resets_at: q.resets_at.clone(),
        plan: q.plan.clone(),
        balance_text: q.balance_text.clone(),
        windows: q
            .windows
            .iter()
            .map(|w| UiQuotaWindow {
                name: w.name.clone(),
                used: w.used,
                remaining: w.remaining,
                resets_at: w.resets_at.clone(),
                aside: w.aside,
            })
            .collect(),
    }
}

fn project_remote_quota(live: &Live, row: RemoteQuotaRow) -> UiRemoteQuotaRow {
    let icon = live
        .vendor_icon(&row.plugin)
        .or_else(|| live.provider_icon(&row.id))
        .map(Into::into);
    UiRemoteQuotaRow {
        node_id: row.node_id,
        node_name: row.node_name,
        plugin: row.plugin,
        id: row.id,
        name: row.name,
        quota: project_quota(&row.quota),
        icon,
    }
}

fn project_vendor(live: &Live, row: &VendorRow) -> UiVendorRow {
    let (fetch_state, fetch_error) = match &row.fetch {
        Fetch::Waiting => ("waiting", None),
        Fetch::Ready => ("ready", None),
        Fetch::Failed(err) => ("failed", Some(err.clone())),
    };
    let used_by_agent_ids = live
        .users_of(&row.at)
        .into_iter()
        .map(|a| canonical_agent_id(&a.plugin_id))
        .collect();

    UiVendorRow {
        plugin: row.at.plugin.clone(),
        id: row.at.id.clone(),
        name: row.name.clone(),
        plan: row.plan.clone(),
        title: row.title(),
        pool: row.pool.clone(),
        keys: row
            .keys
            .iter()
            .map(|k| UiKey {
                id: k.id,
                label: k.label.clone(),
                masked: k.masked.clone(),
                health: k.health.clone(),
                cooldown_secs: k.cooldown_secs,
            })
            .collect(),
        strategy: row.strategy.clone(),
        address: row.address.as_ref().map(|a| UiAddress {
            label: a.label.clone(),
            base_url: a.base_url.clone(),
            protocol: a.protocol.clone(),
        }),
        models: row
            .models
            .iter()
            .map(|m| UiOffer {
                id: m.id.clone(),
                name: m.name.clone(),
                on: m.on,
            })
            .collect(),
        fetch_state,
        fetch_error,
        quota: row.quota.as_ref().map(project_quota),
        used_by_agent_ids,
        auth_methods: project_auth_methods(&row.auth_methods),
        keyless: row.keyless,
        has_settings: row.has_settings,
        icon: row
            .address
            .is_none()
            .then(|| live.vendor_icon(&row.at.plugin))
            .flatten()
            .map(Into::into),
    }
}

fn project_addable(live: &Live, item: Addable) -> UiAddable {
    let is_any_address = item.is_any_address();
    match item {
        Addable::Plugin(p) => UiAddable::Plugin {
            icon: (!is_any_address)
                .then(|| live.vendor_icon(&p.id))
                .flatten()
                .map(Into::into),
            id: p.id,
            name: p.name,
            paused: p.paused,
            is_any_address,
        },
        Addable::Ready {
            plugin,
            name,
            plans,
        } => UiAddable::Ready {
            icon: live.vendor_icon(&plugin).map(Into::into),
            plugin,
            name,
            plans: plans
                .into_iter()
                .map(|p| UiPlan {
                    plugin: p.at.plugin,
                    id: p.at.id,
                    name: p.name,
                    console: p.console,
                    auth_methods: project_auth_methods(&p.auth_methods),
                    keyless: p.keyless,
                    has_settings: p.has_settings,
                })
                .collect(),
        },
        Addable::Address(p) => UiAddable::Address {
            id: p.id,
            label: p.label,
            protocol: p.kind,
            base_url: p.base_url,
            is_any_address,
        },
    }
}

pub(super) fn phase_str(phase: RequestPhase) -> &'static str {
    match phase {
        RequestPhase::Routing => "routing",
        RequestPhase::Thinking => "thinking",
        RequestPhase::ToolCalling => "tool",
        RequestPhase::Answering => "answering",
        RequestPhase::Completed => "completed",
        RequestPhase::Failed => "failed",
        _ => "idle",
    }
}

pub(crate) fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn seconds_since(ms: u64) -> u64 {
    now_unix_ms().saturating_sub(ms) / 1000
}
