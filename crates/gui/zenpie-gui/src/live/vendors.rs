//! Vendors: who can serve models, with which keys, and which of their models are open.

use std::collections::HashSet;
use std::time::Instant;

use zenpie_api::{
    AddPoolKeyRequest, FieldKind, PoolKeyStatus, ProviderDescriptorInfo, ProviderModelFetchStatus,
    ProviderModelsEntry, ProviderQuotaSnapshot, ProviderQuotaStatus,
    UpdateProviderModelsSelectionRequest,
};
use zenpie_gui_model::hub::{
    CustomProviderPreset, ProviderStdInstance, Request, provider_std_instances,
    upsert_provider_std_instance,
};
use zenpie_gui_model::i18n::{HostKey, host_f, host_t};
use zenpie_gui_model::model_names::agent_title;
use zenpie_gui_model::plugins::PluginHost;
use zenpie_gui_model::session::{Command, LiveAgentRow};
use zenpie_x::json::json;

use super::plugins::{ANY_ADDRESS, NewPlugin};
use super::{Live, PENDING_FOR, Target};

/// A vendor's identity: the plugin that talks to it, and its name inside that plugin.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VendorId {
    pub plugin: String,
    pub id: String,
}

impl VendorId {
    fn of(d: &ProviderDescriptorInfo) -> Self {
        Self {
            plugin: d.plugin_id.clone(),
            id: d.provider_id.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    pub id: String,
    pub name: String,
    pub on: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Fetch {
    /// No answer from the vendor yet.
    Waiting,
    Ready,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct QuotaWindow {
    pub name: String,
    pub used: Option<f64>,
    pub remaining: Option<f64>,
    pub resets_at: Option<String>,
    pub aside: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Quota {
    /// Used share of the tightest primary window, 0 to 100.
    pub used: Option<f64>,
    /// Speaks of the tightest primary window, and `resets_at` belongs to that same window.
    pub text: String,
    pub resets_at: Option<String>,
    pub plan: Option<String>,
    pub balance_text: Option<String>,
    pub windows: Vec<QuotaWindow>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RemoteQuotaRow {
    pub node_id: String,
    pub node_name: String,
    pub plugin: String,
    pub id: String,
    pub name: String,
    pub quota: Quota,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthMethod {
    pub id: String,
    pub label: String,
    pub flow: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VendorRow {
    pub at: VendorId,
    pub name: String,
    /// Which of the vendor's plans or regions this is, when it has several.
    pub plan: String,
    pub pool: String,
    pub keys: Vec<PoolKeyStatus>,
    pub strategy: String,
    /// Set for a vendor the operator typed in; an installed one knows its own address.
    pub address: Option<ProviderStdInstance>,
    pub models: Vec<Offer>,
    pub fetch: Fetch,
    pub quota: Option<Quota>,
    pub auth_methods: Vec<AuthMethod>,
    pub keyless: bool,
    pub has_settings: bool,
}

impl VendorRow {
    pub fn title(&self) -> String {
        format!("{} {}", self.name, self.plan).trim_end().into()
    }
}

/// One plan or region of a vendor. Each has its own keys.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub at: VendorId,
    pub name: String,
    pub console: Option<String>,
    pub auth_methods: Vec<AuthMethod>,
    pub keyless: bool,
    pub has_settings: bool,
}

/// Something the operator can add.
#[derive(Debug, Clone, PartialEq)]
pub enum Addable {
    /// Its plugin does not run yet.
    Plugin(NewPlugin),
    /// Waits for a key. Lists only the plans without one.
    Ready {
        plugin: String,
        name: String,
        plans: Vec<Plan>,
    },
    /// An address to fill in; `id` is empty for a blank one.
    Address(CustomProviderPreset),
}

impl Addable {
    pub fn name(&self) -> &str {
        match self {
            Self::Plugin(p) => &p.name,
            Self::Ready { name, .. } => name,
            Self::Address(p) => &p.label,
        }
    }

    /// Whether this is the way to add a vendor nobody has listed.
    pub fn is_any_address(&self) -> bool {
        match self {
            Self::Plugin(p) => p.id == ANY_ADDRESS,
            Self::Ready { .. } => false,
            Self::Address(p) => p.id.is_empty(),
        }
    }

    fn plugin(&self) -> &str {
        match self {
            Self::Plugin(p) => &p.id,
            Self::Ready { plugin, .. } => plugin,
            Self::Address(_) => ANY_ADDRESS,
        }
    }
}

/// What the backend has to delete once a removal can no longer be undone.
#[derive(Default)]
pub struct Removal {
    pub request: Option<Request>,
    pub commands: Vec<Command>,
    /// Files to delete once the request succeeded.
    pub bundle: Option<std::path::PathBuf>,
}

impl Live {
    pub fn vendor_rows(&self) -> Vec<VendorRow> {
        let mut rows: Vec<VendorRow> = self
            .descriptors
            .iter()
            .filter_map(|d| self.vendor_row_of(d))
            .collect();
        // A vendor added in this session stays at the end, where it was put.
        zenpie_x::sort::sort_by_key(&mut rows, |r| {
            self.vendor_order.iter().position(|at| *at == r.at)
        });
        rows
    }

    pub fn vendor_row(&self, at: &VendorId) -> Option<VendorRow> {
        self.descriptors
            .iter()
            .find(|d| VendorId::of(d) == *at)
            .and_then(|d| self.vendor_row_of(d))
    }

    fn vendor_row_of(&self, d: &ProviderDescriptorInfo) -> Option<VendorRow> {
        let at = VendorId::of(d);
        if self.removing.contains_key(&Target::Vendor(at.clone())) {
            return None;
        }
        let entry = self.entry(&at);
        let pool = self.pool_of(&at);
        let stored = self
            .pools
            .iter()
            .find(|p| p.plugin == at.plugin && p.pool == pool);
        let keys: Vec<PoolKeyStatus> = stored
            .into_iter()
            .flat_map(|p| &p.keys)
            .filter(|k| !self.removing.contains_key(&Target::Key(at.clone(), k.id)))
            .cloned()
            .collect();
        let address = self
            .takes_address(&at)
            .then(|| provider_std_instances(&self.addresses))
            .and_then(|all| all.into_iter().find(|i| i.id == at.id));
        let auth_methods = auth_methods_of(d);
        let keyless = auth_methods.iter().any(|m| m.id == "none");
        let has_settings = self.has_non_secret_settings(&at.plugin);
        let answers =
            entry.is_some_and(|e| e.status == ProviderModelFetchStatus::Ok && !e.models.is_empty());
        let configured_keyless = keyless && self.configured_plugins.contains(&at.plugin);
        if address.is_none() && keys.is_empty() && !answers && !configured_keyless {
            return None;
        }
        let (name, plan) = match &address {
            Some(a) => (a.label.clone(), String::new()),
            None => self.names_of(d),
        };
        Some(VendorRow {
            strategy: stored.map(|p| p.strategy.clone()).unwrap_or_default(),
            models: entry.map_or_else(Vec::new, |e| self.offers(&at, e, &name)),
            fetch: match entry {
                Some(e) if e.status == ProviderModelFetchStatus::Error => {
                    Fetch::Failed(problem_text(e.error.as_deref().unwrap_or_default()))
                }
                Some(e) if e.status != ProviderModelFetchStatus::Unconfigured => Fetch::Ready,
                // A refused key is set aside, and then the backend says there is none.
                _ if !keys.is_empty() && keys.iter().all(|k| k.health == "invalid") => {
                    Fetch::Failed(host_t(HostKey::VendorInvalidKey).into())
                }
                _ => Fetch::Waiting,
            },
            quota: self.quota_of(&at),
            at,
            name,
            plan,
            pool,
            keys,
            address,
            auth_methods,
            keyless,
            has_settings,
        })
    }

    fn has_non_secret_settings(&self, plugin: &str) -> bool {
        self.plugin_uis
            .get(plugin)
            .and_then(|ui| ui.config_schema.as_ref())
            .is_some_and(|schema| {
                schema
                    .fields
                    .iter()
                    .any(|f| !matches!(f.kind, FieldKind::Secret { .. }))
            })
    }

    /// What a vendor is called, and which of its plans this is.
    fn names_of(&self, d: &ProviderDescriptorInfo) -> (String, String) {
        let family: Vec<&ProviderDescriptorInfo> = self
            .descriptors
            .iter()
            .filter(|o| o.plugin_id == d.plugin_id)
            .collect();
        if family.len() < 2 || d.plugin_name.is_empty() {
            return (d.name.clone(), String::new());
        }
        let plan = plan_text(d, &family);
        let same = family.iter().filter(|o| plan_text(o, &family) == plan);
        let plan = if plan.is_empty() || same.count() > 1 {
            d.name.clone()
        } else {
            plan
        };
        (d.plugin_name.clone(), plan)
    }

    /// The name with the plan, for lists that show several vendors at once.
    pub(super) fn title_of(&self, plugin: &str, id: &str) -> Option<String> {
        let d = self
            .descriptors
            .iter()
            .find(|d| d.plugin_id == plugin && d.provider_id == id)?;
        let (name, plan) = self.names_of(d);
        (!plan.is_empty()).then(|| format!("{name} {plan}"))
    }

    fn entry(&self, at: &VendorId) -> Option<&ProviderModelsEntry> {
        self.catalog
            .providers
            .iter()
            .find(|p| p.plugin_id == at.plugin && p.provider_id == at.id)
    }

    fn pool_of(&self, at: &VendorId) -> String {
        self.entry(at)
            .map(|e| e.pool.clone())
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| at.id.clone())
    }

    fn takes_address(&self, at: &VendorId) -> bool {
        self.address_plugin.as_deref() == Some(&at.plugin)
    }

    fn offers(&self, at: &VendorId, entry: &ProviderModelsEntry, vendor: &str) -> Vec<Offer> {
        let wanted = self
            .wanted_models
            .get(at)
            .filter(|(_, since)| since.elapsed() < PENDING_FOR);
        entry
            .models
            .iter()
            .filter(|m| !m.id.trim().is_empty() && !m.is_media_only_model())
            .map(|m| {
                let id = m.id.trim().to_string();
                Offer {
                    name: agent_title(&id, Some(m), vendor),
                    on: wanted.map_or(m.enabled, |(open, _)| open.contains(&id)),
                    id,
                }
            })
            .collect()
    }

    fn quota_of(&self, at: &VendorId) -> Option<Quota> {
        let quota = self
            .quotas
            .iter()
            .find(|q| q.node_id.is_none() && q.plugin_id == at.plugin && q.provider_id == at.id)?
            .quota
            .as_ref()?;
        project_quota_snapshot(quota)
    }

    pub fn remote_quota_rows(&self) -> Vec<RemoteQuotaRow> {
        let active_remote_id = self.workspace_active.remote_id();
        self.quotas
            .iter()
            .filter(|q| q.status == ProviderQuotaStatus::Ok)
            .filter_map(|entry| {
                let node_id = entry
                    .node_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())?
                    .to_string();
                if active_remote_id.is_some_and(|active| active == node_id) {
                    return None;
                }
                let node_name = entry
                    .node_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| node_id.clone());
                let quota = project_quota_snapshot(entry.quota.as_ref()?)?;
                let name = if !entry.label.trim().is_empty() {
                    entry.label.trim().to_string()
                } else {
                    entry.provider_id.clone()
                };
                Some(RemoteQuotaRow {
                    node_id,
                    node_name,
                    plugin: entry.plugin_id.clone(),
                    id: entry.provider_id.clone(),
                    name,
                    quota,
                })
            })
            .collect()
    }

    /// The agents whose model comes from this vendor.
    pub fn users_of(&self, at: &VendorId) -> Vec<&LiveAgentRow> {
        let from_here = |a: &LiveAgentRow| {
            let model = self.model(a)?;
            Some(self.choice(&model)?.vendor.id == at.id)
        };
        self.agents()
            .filter(|a| self.is_on(a) && from_here(a) == Some(true))
            .collect()
    }

    /// Every vendor that can be added, whether its plugin runs or not. A search that names
    /// none looks at what they say about themselves.
    pub fn addable(&self, search: &str) -> Vec<Addable> {
        let mut plugins: Vec<&str> = Vec::new();
        for d in &self.descriptors {
            let id = d.plugin_id.as_str();
            if !plugins.contains(&id) && !self.takes_address(&VendorId::of(d)) {
                plugins.push(id);
            }
        }
        let ready = plugins.into_iter().filter_map(|id| self.ready(id));
        let new = self.new_plugins("provider").into_iter();
        let mut all: Vec<Addable> = ready
            .chain(new.filter(|p| p.id != ANY_ADDRESS).map(Addable::Plugin))
            .collect();
        // One order, so a vendor stays where it was when its plugin starts to run.
        zenpie_x::sort::sort_by_key(&mut all, |a| {
            let place = self.offered.iter().position(|p| p.entry.id == a.plugin());
            place.map_or(0, |n| n + 1)
        });
        all.extend(self.templates.iter().cloned().map(Addable::Address));

        let search = search.trim().to_lowercase();
        let named = |a: &Addable| {
            let id = match a {
                Addable::Address(p) => &p.id,
                _ => a.plugin(),
            };
            let text = format!("{} {id}", a.name()).to_lowercase();
            text.contains(&search)
        };
        let described = |a: &Addable| {
            let entry = self.offered.iter().find(|p| p.entry.id == a.plugin());
            entry.is_some_and(|p| p.entry.description.to_lowercase().contains(&search))
        };
        if all.iter().any(named) {
            all.retain(named);
        } else {
            all.retain(described);
        }
        all
    }

    fn ready(&self, plugin: &str) -> Option<Addable> {
        let mut name = String::new();
        let mut plans = Vec::new();
        let has_settings = self.has_non_secret_settings(plugin);
        for d in self.descriptors.iter().filter(|d| d.plugin_id == plugin) {
            let (vendor, plan) = self.names_of(d);
            name = vendor;
            if self.vendor_row_of(d).is_none() {
                let auth_methods = auth_methods_of(d);
                let keyless = auth_methods.iter().any(|m| m.id == "none");
                plans.push(Plan {
                    at: VendorId::of(d),
                    name: plan,
                    console: d.console_url.clone(),
                    auth_methods,
                    keyless,
                    has_settings,
                });
            }
        }
        (!plans.is_empty()).then(|| Addable::Ready {
            plugin: plugin.into(),
            name,
            plans,
        })
    }

    /// Adding a vendor by its address alone.
    pub fn any_address(&self) -> Option<Addable> {
        let label = String::from(host_t(HostKey::VendorCustomAddress));
        if self.address_plugin.is_some() {
            return Some(Addable::Address(CustomProviderPreset {
                label,
                kind: "openai".into(),
                ..Default::default()
            }));
        }
        let mut new = self.new_plugins("provider").into_iter();
        let mut plugin = new.find(|p| p.id == ANY_ADDRESS)?;
        plugin.name = label;
        Some(Addable::Plugin(plugin))
    }

    /// What to fill in for a plugin, once it runs.
    pub fn now_ready(&self, plugin: &str) -> Option<Addable> {
        if self.address_plugin.as_deref() == Some(plugin) {
            self.any_address()
        } else {
            self.ready(plugin)
        }
    }

    pub fn add_key(&self, at: &VendorId, key: &str) -> Request {
        Request::AddPoolKey {
            plugin: at.plugin.clone(),
            pool: self.pool_of(at),
            req: AddPoolKeyRequest {
                label: String::new(),
                secret: key.trim().into(),
                weight: 1,
                priority: 0,
            },
        }
    }

    /// The requests that add a vendor by address. The key goes first, so the first
    /// question to the vendor already carries it.
    pub fn add_address(
        &self,
        template: &str,
        name: &str,
        address: &str,
        protocol: &str,
        key: &str,
    ) -> Result<(VendorId, Vec<Request>), String> {
        let plugin = self
            .address_plugin
            .clone()
            .ok_or_else(|| host_t(HostKey::VendorNoCustomAddressPlugin).to_string())?;
        if name.trim().is_empty() {
            return Err(host_t(HostKey::VendorEnterName).into());
        }
        let taken: HashSet<&str> = self
            .descriptors
            .iter()
            .map(|d| d.provider_id.as_str())
            .collect();
        let id = free_id(if template.is_empty() { name } else { template }, &taken);
        // The same check the backend makes, before a key is stored for nothing.
        upsert_provider_std_instance(&json!({}), &[], &id, name, protocol, address)?;
        let at = VendorId { plugin, id };
        let mut requests = Vec::new();
        if !key.trim().is_empty() {
            requests.push(self.add_key(&at, key));
        }
        requests.push(save_address(&at, name, address, protocol));
        Ok((at, requests))
    }

    /// Open or close models. Shown now, and sent in the form the backend already keeps.
    pub fn offer(&mut self, at: &VendorId, models: &[String], on: bool) -> Vec<Command> {
        let Some(row) = self.vendor_row(at) else {
            return Vec::new();
        };
        let open: HashSet<String> = row
            .models
            .iter()
            .filter(|m| if models.contains(&m.id) { on } else { m.on })
            .map(|m| m.id.clone())
            .collect();
        let closed: Vec<String> = row
            .models
            .iter()
            .filter(|m| !open.contains(&m.id))
            .map(|m| m.id.clone())
            .collect();
        let mut request = UpdateProviderModelsSelectionRequest {
            plugin_id: at.plugin.clone(),
            provider_id: at.id.clone(),
            ..Default::default()
        };
        let picked = self
            .entry(at)
            .is_some_and(|e| e.selection_mode == "allowlist");
        if picked && !closed.is_empty() {
            request.mode = "allowlist".into();
            let mut enabled: Vec<String> = open.iter().cloned().collect();
            zenpie_x::sort::sort_by(&mut enabled, |a, b| a.cmp(b));
            request.enabled = enabled;
        } else {
            request.disabled = closed;
        }
        self.wanted_models
            .insert(at.clone(), (open, Instant::now()));
        vec![Command::UpdateProviderModelsSelection(request)]
    }

    pub(super) fn finish_key(&self, at: &VendorId, key_id: u64) -> Removal {
        Removal {
            commands: vec![Command::RemovePoolKey {
                plugin: at.plugin.clone(),
                pool: self.pool_of(at),
                key_id,
            }],
            ..Default::default()
        }
    }

    pub(super) fn finish_vendor(&mut self, at: &VendorId) -> Removal {
        let pool = self.pool_of(at);
        let mut commands: Vec<Command> = self
            .pools
            .iter()
            .filter(|p| p.plugin == at.plugin && p.pool == pool)
            .flat_map(|p| &p.keys)
            .flat_map(|k| self.finish_key(at, k.id).commands)
            .collect();
        let is_keyless = self
            .descriptors
            .iter()
            .find(|d| VendorId::of(d) == *at)
            .is_some_and(|d| auth_methods_of(d).iter().any(|m| m.id == "none"));
        if is_keyless {
            self.configured_plugins.remove(&at.plugin);
            commands.push(Command::SetPluginEnabled {
                id: at.plugin.clone(),
                host: PluginHost::Gateway,
                enabled: false,
            });
        }
        Removal {
            request: self
                .takes_address(at)
                .then(|| Request::DeleteProviderStdInstance {
                    plugin_id: at.plugin.clone(),
                    id: at.id.clone(),
                }),
            commands,
            ..Default::default()
        }
    }

    /// Keep the order vendors appeared in, and forget what the backend has now done.
    pub(super) fn settle_vendors(&mut self) {
        let (known, keyed, keyless_known): (
            HashSet<VendorId>,
            HashSet<VendorId>,
            HashSet<VendorId>,
        ) = (
            self.descriptors.iter().map(VendorId::of).collect(),
            self.descriptors
                .iter()
                .map(VendorId::of)
                .filter(|at| {
                    let pool = self.pool_of(at);
                    self.pools
                        .iter()
                        .any(|p| p.plugin == at.plugin && p.pool == pool && !p.keys.is_empty())
                })
                .collect(),
            self.descriptors
                .iter()
                .filter(|d| auth_methods_of(d).iter().any(|m| m.id == "none"))
                .map(VendorId::of)
                .collect(),
        );
        let address_plugin = self.address_plugin.clone();
        let keys: HashSet<u64> = self
            .pools
            .iter()
            .flat_map(|p| p.keys.iter().map(|k| k.id))
            .collect();
        self.removing.retain(|target, _| match target {
            Target::Vendor(at) if address_plugin.as_deref() == Some(&at.plugin) => {
                known.contains(at)
            }
            Target::Vendor(at) if keyless_known.contains(at) => known.contains(at),
            Target::Vendor(at) => keyed.contains(at),
            Target::Key(_, key) => keys.contains(key),
            Target::Extension(_) | Target::Kit(_) => true,
        });

        let catalog = &self.catalog;
        self.wanted_models.retain(|at, (open, since)| {
            since.elapsed() < PENDING_FOR
                && catalog
                    .providers
                    .iter()
                    .filter(|p| p.plugin_id == at.plugin && p.provider_id == at.id)
                    .flat_map(|p| &p.models)
                    .any(|m| !m.is_media_only_model() && m.enabled != open.contains(m.id.trim()))
        });

        self.vendor_order.retain(|at| known.contains(at));
        let listed: Vec<VendorId> = self
            .descriptors
            .iter()
            .filter_map(|d| self.vendor_row_of(d))
            .map(|r| r.at)
            .filter(|at| !self.vendor_order.contains(at))
            .collect();
        self.vendor_order.extend(listed);
    }
}

fn default_auth_label(id: &str) -> String {
    match id {
        "api_key" => host_t(HostKey::VendorAuthApiKey),
        "local_import" => host_t(HostKey::VendorAuthLocalImport),
        "device_code" => host_t(HostKey::VendorAuthDeviceCode),
        "oauth" => host_t(HostKey::VendorAuthOauth),
        "team" => host_t(HostKey::VendorAuthTeam),
        "none" => host_t(HostKey::VendorAuthNone),
        other => other,
    }
    .into()
}

pub(crate) fn auth_methods_of(d: &ProviderDescriptorInfo) -> Vec<AuthMethod> {
    let mut out: Vec<AuthMethod> = Vec::new();
    let mut push_unique = |id: &str, label: &str, flow: Option<String>| {
        let id = id.trim();
        if id.is_empty() || out.iter().any(|m| m.id == id) {
            return;
        }
        let label = label.trim();
        out.push(AuthMethod {
            id: id.into(),
            label: if label.is_empty() {
                default_auth_label(id)
            } else {
                label.into()
            },
            flow,
        });
    };
    for m in &d.auth_methods {
        push_unique(&m.id, &m.label, m.flow.clone());
    }
    for a in &d.auth {
        push_unique(a, "", None);
    }
    drop(push_unique);
    if out.is_empty() {
        out.push(AuthMethod {
            id: "api_key".into(),
            label: default_auth_label("api_key"),
            flow: None,
        });
    }
    out
}

fn plan_text(d: &ProviderDescriptorInfo, family: &[&ProviderDescriptorInfo]) -> String {
    let plans_differ = family.iter().any(|o| o.plan_label != family[0].plan_label);
    let regions_differ = family.iter().any(|o| o.region != family[0].region);
    let plan = match d.plan_label.as_deref().filter(|_| plans_differ) {
        Some("Pay As You Go") => Some(host_t(HostKey::VendorPlanPayg)),
        plan => plan,
    };
    let region = match d.region.as_deref().filter(|_| regions_differ) {
        Some("cn") => Some(host_t(HostKey::VendorRegionCn)),
        Some("global") => Some(host_t(HostKey::VendorRegionGlobal)),
        Some("sgp") => Some(host_t(HostKey::VendorRegionSgp)),
        Some("ams") => Some(host_t(HostKey::VendorRegionAms)),
        region => region,
    };
    let parts: Vec<&str> = plan.into_iter().chain(region).collect();
    parts.join(" ")
}

pub fn save_address(at: &VendorId, name: &str, address: &str, protocol: &str) -> Request {
    Request::SaveProviderStdInstance {
        plugin_id: at.plugin.clone(),
        id: at.id.clone(),
        label: name.trim().into(),
        protocol: protocol.into(),
        base_url: address.trim().into(),
    }
}

/// The protocol an address speaks, when the address itself says so.
pub fn protocol_of(address: &str) -> Option<&'static str> {
    let address = address.to_lowercase();
    if address.contains("anthropic") {
        Some("anthropic")
    } else if address.contains("googleapis") {
        Some("gemini")
    } else {
        None
    }
}

pub fn protocol_text(protocol: &str) -> &str {
    match protocol {
        "openai" => "OpenAI",
        "openai_responses" => "Responses",
        "anthropic" => "Anthropic",
        "gemini" => "Gemini",
        other => other,
    }
}

fn problem_text(error: &str) -> String {
    let error = error.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| error.contains(w));
    let text = if has(&["401", "403"]) {
        host_t(HostKey::VendorInvalidKey)
    } else if has(&["429"]) {
        host_t(HostKey::VendorRateLimited)
    } else if has(&["404"]) {
        host_t(HostKey::VendorInvalidAddress)
    } else if has(&[
        "连接",
        "超时",
        "网络",
        "connect",
        "timed out",
        "timeout",
        "dns",
    ]) {
        host_t(HostKey::VendorCannotConnect)
    } else {
        host_t(HostKey::VendorFetchModelsFailed)
    };
    text.into()
}

fn free_id(from: &str, taken: &HashSet<&str>) -> String {
    let mut slug = String::new();
    for c in from.to_lowercase().chars().take(48) {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = match slug.trim_end_matches('-') {
        "" => "vendor",
        s => s,
    };
    std::iter::once(slug.to_string())
        .chain((2..).map(|n| format!("{slug}-{n}")))
        .find(|id| !taken.contains(id.as_str()))
        .unwrap_or_default()
}

fn project_quota_snapshot(quota: &ProviderQuotaSnapshot) -> Option<Quota> {
    let windows: Vec<QuotaWindow> = quota
        .windows
        .iter()
        .filter_map(|w| {
            let used = w.usage_percent.map(|u| u.clamp(0., 100.));
            let remaining = used.map(|u| (100. - u).clamp(0., 100.));
            let name = w.name.trim().to_string();
            if used.is_none() && name.is_empty() {
                return None;
            }
            Some(QuotaWindow {
                name,
                used,
                remaining,
                resets_at: w.resets_at.clone().filter(|s| !s.trim().is_empty()),
                aside: w.aside,
            })
        })
        .collect();

    let balance_text = quota
        .display
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| {
            let unit = quota.currency.as_deref().unwrap_or_default().trim();
            let left = quota.balance?;
            Some(format!("{unit}{left:.2}").trim().to_string())
        });

    let plan = quota
        .plan
        .as_deref()
        .or(quota.tier.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let tightest = windows
        .iter()
        .filter(|w| !w.aside)
        .filter_map(|w| Some((w.used?, w)))
        .max_by(|a, b| a.0.total_cmp(&b.0));

    if let Some((used, window)) = tightest {
        let remaining = (100. - used).clamp(0., 100.);
        let pct = format!("{remaining:.0}");
        let text = match window.name.as_str() {
            "" => host_f(HostKey::VendorQuotaRemaining, &[("pct", &pct)]),
            name => host_f(
                HostKey::VendorQuotaRemainingWindow,
                &[("pct", &pct), ("window", name)],
            ),
        };
        return Some(Quota {
            used: Some(used),
            text,
            resets_at: window.resets_at.clone(),
            plan,
            balance_text,
            windows,
        });
    }
    let text = balance_text.clone()?;
    Some(Quota {
        used: None,
        text,
        resets_at: None,
        plan,
        balance_text,
        windows,
    })
}
