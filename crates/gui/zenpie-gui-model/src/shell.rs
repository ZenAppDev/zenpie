use serde::{Deserialize, Serialize};
use zenpie_decl::PageLayout;

use crate::i18n::{HostKey, Locale, current_locale, host_f, host_t, host_text};

const SETTINGS_META: &[(SettingsSection, &str, HostKey)] = &[
    (
        SettingsSection::General,
        "general",
        HostKey::ShellSettingsGeneral,
    ),
    (
        SettingsSection::Appearance,
        "appearance",
        HostKey::ShellSettingsAppearance,
    ),
    (
        SettingsSection::Network,
        "network",
        HostKey::ShellSettingsNetwork,
    ),
    (SettingsSection::Sync, "sync", HostKey::ShellSettingsSync),
    (
        SettingsSection::RemoteServers,
        "remote",
        HostKey::ShellSettingsRemote,
    ),
    (SettingsSection::About, "about", HostKey::ShellSettingsAbout),
];

const CATEGORY_META: &[(PluginCategory, &str, HostKey)] = &[
    (PluginCategory::All, "all", HostKey::ShellCatAll),
    (PluginCategory::Core, "core", HostKey::ShellCatCore),
    (
        PluginCategory::Provider,
        "provider",
        HostKey::ShellCatProvider,
    ),
    (PluginCategory::Agent, "agent", HostKey::ShellCatAgent),
    (PluginCategory::Tools, "tools", HostKey::ShellCatTools),
    (
        PluginCategory::Middleware,
        "middleware",
        HostKey::ShellCatMiddleware,
    ),
    (
        PluginCategory::Observer,
        "observer",
        HostKey::ShellCatObserver,
    ),
];

const SLOT_META: &[(&str, PluginCategory, Option<HostKey>)] = &[
    ("mcp", PluginCategory::Core, None),
    (
        "skills",
        PluginCategory::Core,
        Some(HostKey::ShellSlotSkills),
    ),
    (
        "router",
        PluginCategory::Core,
        Some(HostKey::ShellSlotRouter),
    ),
    (
        "protocol",
        PluginCategory::Core,
        Some(HostKey::ShellSlotProtocol),
    ),
    (
        "catalog",
        PluginCategory::Core,
        Some(HostKey::ShellSlotCatalog),
    ),
    (
        "provider",
        PluginCategory::Provider,
        Some(HostKey::ShellCatProvider),
    ),
    ("agent", PluginCategory::Agent, Some(HostKey::ShellCatAgent)),
    ("tools", PluginCategory::Tools, Some(HostKey::ShellCatTools)),
    ("tool", PluginCategory::Tools, Some(HostKey::ShellCatTools)),
    (
        "middleware",
        PluginCategory::Middleware,
        Some(HostKey::ShellCatMiddleware),
    ),
    (
        "observer",
        PluginCategory::Observer,
        Some(HostKey::ShellCatObserver),
    ),
];

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum SettingsSection {
    #[default]
    General,
    Appearance,
    Network,
    Sync,
    RemoteServers,
    About,
}

impl SettingsSection {
    pub const ALL: &'static [Self] = &[
        Self::General,
        Self::Appearance,
        Self::Network,
        Self::Sync,
        Self::RemoteServers,
        Self::About,
    ];
    pub const fn as_key(self) -> &'static str {
        SETTINGS_META[self as usize].1
    }
    pub const fn label_for(self, locale: Locale) -> &'static str {
        host_text(locale, SETTINGS_META[self as usize].2)
    }
    pub fn label(self) -> &'static str {
        self.label_for(current_locale())
    }
    pub fn parse(key: &str) -> Option<Self> {
        if key == "servers" {
            return Some(Self::RemoteServers);
        }
        SETTINGS_META
            .iter()
            .find(|&&(_, k, _)| k == key)
            .map(|&(s, _, _)| s)
    }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum PluginSection {
    #[default]
    Installed,
    Marketplace,
}

impl PluginSection {
    pub const fn as_key(self) -> &'static str {
        match self {
            Self::Installed => "installed",
            Self::Marketplace => "marketplace",
        }
    }
    pub const fn key(self) -> &'static str {
        self.as_key()
    }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum PluginCategory {
    #[default]
    All,
    Core,
    Provider,
    Agent,
    Tools,
    Middleware,
    Observer,
}

impl PluginCategory {
    pub const ALL: &'static [Self] = &[
        Self::All,
        Self::Core,
        Self::Provider,
        Self::Agent,
        Self::Tools,
        Self::Middleware,
        Self::Observer,
    ];
    pub const fn as_key(self) -> &'static str {
        CATEGORY_META[self as usize].1
    }
    pub const fn key(self) -> &'static str {
        self.as_key()
    }
    pub const fn label_for(self, locale: Locale) -> &'static str {
        host_text(locale, CATEGORY_META[self as usize].2)
    }
    pub fn label(self) -> &'static str {
        self.label_for(current_locale())
    }

    pub fn from_slot(slot: &str) -> Self {
        let s = slot.trim();
        SLOT_META
            .iter()
            .find(|&&(k, _, _)| k == s)
            .map_or(Self::All, |&(_, c, _)| c)
    }

    fn is_catalog(plugin_id: &str, slots: &[String]) -> bool {
        let l = plugin_id.trim().to_ascii_lowercase();
        l == "model-catalog"
            || l.ends_with("-model-catalog")
            || slots
                .iter()
                .any(|s| s.trim().eq_ignore_ascii_case("catalog"))
    }

    pub fn matches_slots(self, slots: &[String]) -> bool {
        self == Self::All || slots.iter().any(|s| Self::from_slot(s) == self)
    }

    pub fn matches_plugin(self, plugin_id: &str, slots: &[String]) -> bool {
        if self == Self::All {
            true
        } else if Self::is_catalog(plugin_id, slots) {
            self == Self::Core
        } else {
            self.matches_slots(slots)
        }
    }

    pub fn slot_label_for(slots: &[String], locale: Locale) -> &'static str {
        slots
            .iter()
            .find_map(|s| {
                SLOT_META
                    .iter()
                    .find(|&&(k, _, _)| k == s.trim())
                    .map(|&(_, _, key)| key.map_or("MCPs", |k| host_text(locale, k)))
            })
            .unwrap_or_else(|| host_text(locale, HostKey::ShellSlotFallback))
    }

    pub fn slot_label(slots: &[String]) -> &'static str {
        Self::slot_label_for(slots, current_locale())
    }

    pub fn plugin_slot_label_for(
        plugin_id: &str,
        slots: &[String],
        locale: Locale,
    ) -> &'static str {
        if Self::is_catalog(plugin_id, slots) {
            host_text(locale, HostKey::ShellSlotCatalog)
        } else {
            Self::slot_label_for(slots, locale)
        }
    }

    pub fn plugin_slot_label(plugin_id: &str, slots: &[String]) -> &'static str {
        Self::plugin_slot_label_for(plugin_id, slots, current_locale())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PageId {
    Overview,
    Agents,
    AgentDefaults,
    Mcp,
    Skills,
    GlobalRules,
    Capability(String),
    Providers,
    Routing,
    Gateway,
    Usage,
    Requests,
    Logs,
    Plugins,
    Settings(SettingsSection),
}

fn static_page_meta(page: &PageId) -> Option<(&'static str, &'static str)> {
    Some(match page {
        PageId::Overview => ("overview", host_t(HostKey::ShellPageOverview)),
        PageId::Agents => ("agents", host_t(HostKey::ShellPageAgents)),
        PageId::AgentDefaults => ("agents:defaults", host_t(HostKey::ShellPageAgentDefaults)),
        PageId::Mcp => ("mcp", "MCPs"),
        PageId::Skills => ("skills", host_t(HostKey::ShellSlotSkills)),
        PageId::GlobalRules => ("rules", host_t(HostKey::ShellPageGlobalRules)),
        PageId::Providers => ("providers", host_t(HostKey::ShellCatProvider)),
        PageId::Routing => ("routing", host_t(HostKey::ShellPageRouting)),
        PageId::Gateway => ("gateway", host_t(HostKey::ShellPageGateway)),
        PageId::Usage => ("usage", host_t(HostKey::ShellPageUsage)),
        PageId::Requests => ("requests", host_t(HostKey::ShellPageRequests)),
        PageId::Logs => ("logs", host_t(HostKey::ShellPageLogs)),
        PageId::Plugins => ("plugins", host_t(HostKey::ShellPagePlugins)),
        PageId::Capability(_) | PageId::Settings(_) => return None,
    })
}

impl PageId {
    pub fn as_key(&self) -> String {
        if let Some((k, _)) = static_page_meta(self) {
            return k.into();
        }
        match self {
            PageId::Capability(id) => format!("capability:{id}"),
            PageId::Settings(s) => format!("settings:{}", s.as_key()),
            _ => unreachable!(),
        }
    }

    pub fn parse(key: &str) -> Option<Self> {
        Some(match key {
            "overview" => PageId::Overview,
            "agents" | "agents:tools" => PageId::Agents,
            "agents:defaults" => PageId::AgentDefaults,
            "mcp" => PageId::Mcp,
            "skills" => PageId::Skills,
            "rules" => PageId::GlobalRules,
            "providers" => PageId::Providers,
            "routing" => PageId::Routing,
            "gateway" => PageId::Gateway,
            "usage" => PageId::Usage,
            "requests" => PageId::Requests,
            "logs" => PageId::Logs,
            "plugins" => PageId::Plugins,
            "settings" => PageId::Settings(SettingsSection::General),
            other => match other.strip_prefix("settings:") {
                Some(sec) => PageId::Settings(SettingsSection::parse(sec)?),
                None => PageId::Capability(other.strip_prefix("capability:")?.into()),
            },
        })
    }

    pub fn parent_group(&self) -> Option<NavGroupId> {
        match self {
            PageId::Agents | PageId::AgentDefaults => Some(NavGroupId::Agents),
            PageId::Mcp | PageId::Skills | PageId::GlobalRules | PageId::Capability(_) => {
                Some(NavGroupId::Capabilities)
            }
            PageId::Providers | PageId::Routing | PageId::Gateway => {
                Some(NavGroupId::ModelsGateway)
            }
            PageId::Usage | PageId::Requests => Some(NavGroupId::Insights),
            PageId::Logs | PageId::Settings(_) => Some(NavGroupId::Settings),
            PageId::Overview | PageId::Plugins => None,
        }
    }

    pub fn availability(&self) -> PageAvailability {
        match self {
            PageId::Overview
            | PageId::Logs
            | PageId::Settings(
                SettingsSection::Appearance
                | SettingsSection::General
                | SettingsSection::RemoteServers
                | SettingsSection::About,
            ) => PageAvailability::Always,
            PageId::Agents
            | PageId::AgentDefaults
            | PageId::GlobalRules
            | PageId::Capability(_) => PageAvailability::GatewayLocalHost,
            PageId::Mcp
            | PageId::Skills
            | PageId::Providers
            | PageId::Routing
            | PageId::Gateway
            | PageId::Usage
            | PageId::Requests
            | PageId::Plugins
            | PageId::Settings(SettingsSection::Network | SettingsSection::Sync) => {
                PageAvailability::ConnectedGateway
            }
        }
    }

    pub fn is_available(&self, ctx: WorkspaceContext) -> bool {
        self.availability().is_available(ctx)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageAvailability {
    Always,
    ConnectedGateway,
    GatewayLocalHost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WorkspaceContext {
    pub is_local_workspace: bool,
    pub gateway_connected: bool,
    pub gateway_has_host_local_fs: bool,
    pub has_local_gateway_binary: bool,
}

impl PageAvailability {
    pub const fn is_available(self, ctx: WorkspaceContext) -> bool {
        match self {
            Self::Always => true,
            Self::ConnectedGateway => ctx.gateway_connected,
            Self::GatewayLocalHost => {
                ctx.gateway_connected && ctx.is_local_workspace && ctx.gateway_has_host_local_fs
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityPlugin {
    pub plugin_id: String,
    pub slot: String,
    pub label: String,
    pub layout: PageLayout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NavSection {
    Top,
    Work,
    ModelsGateway,
    Insights,
    Extend,
    Footer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NavGroupId {
    Agents,
    Capabilities,
    ModelsGateway,
    Insights,
    Settings,
}

impl NavGroupId {
    pub const fn default_expanded(self) -> bool {
        !matches!(self, Self::Settings)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavItem {
    pub page: PageId,
    pub label: String,
    pub glyph: String,
    pub section: NavSection,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavGroup {
    pub id: NavGroupId,
    pub label: String,
    pub section: NavSection,
    pub default_page: PageId,
    pub children: Vec<NavItem>,
}

impl NavGroup {
    pub fn contains_page(&self, page: &PageId) -> bool {
        self.children.iter().any(|c| &c.page == page)
    }
    pub fn is_available(&self, ctx: WorkspaceContext) -> bool {
        self.children.iter().any(|c| c.page.is_available(ctx))
    }
    pub fn default_page_for(&self, ctx: WorkspaceContext) -> PageId {
        if self.default_page.is_available(ctx) {
            return self.default_page.clone();
        }
        self.children
            .iter()
            .find(|c| c.page.is_available(ctx))
            .map_or_else(|| self.default_page.clone(), |c| c.page.clone())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavNode {
    Item(NavItem),
    Group(NavGroup),
}

impl NavNode {
    pub const fn section(&self) -> NavSection {
        match self {
            Self::Item(i) => i.section,
            Self::Group(g) => g.section,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavModel {
    pub nodes: Vec<NavNode>,
    pub items: Vec<NavItem>,
    pub ignored: Vec<String>,
}

fn first_glyph(s: &str) -> String {
    s.chars().next().map(|c| c.to_string()).unwrap_or_default()
}
fn leaf(page: PageId, label: &str, glyph: &str, section: NavSection) -> NavItem {
    NavItem {
        page,
        label: label.into(),
        glyph: glyph.into(),
        section,
    }
}
fn group(
    id: NavGroupId,
    label: &str,
    section: NavSection,
    default_page: PageId,
    children: Vec<NavItem>,
) -> NavNode {
    NavNode::Group(NavGroup {
        id,
        label: label.into(),
        section,
        default_page,
        children,
    })
}

impl NavModel {
    pub fn build(capabilities: &[CapabilityPlugin]) -> Self {
        let has = |slot: &str| capabilities.iter().any(|c| c.slot == slot);
        Self::build_with_visibility(capabilities, has("mcp"), has("skills"), has("router"))
    }

    pub fn build_with_visibility(
        capabilities: &[CapabilityPlugin],
        mcp_enabled: bool,
        skills_enabled: bool,
        router_enabled: bool,
    ) -> Self {
        let mut caps: Vec<&CapabilityPlugin> = capabilities.iter().collect();
        zenpie_x::sort::sort_by(&mut caps, |a, b| {
            a.slot.cmp(&b.slot).then(a.plugin_id.cmp(&b.plugin_id))
        });
        let (mut seen, mut ignored, mut extra) =
            (std::collections::BTreeSet::new(), Vec::new(), Vec::new());
        let mut skills_label = host_t(HostKey::ShellSlotSkills).to_string();
        for cap in caps {
            if !seen.insert(cap.slot.as_str()) {
                ignored.push(cap.plugin_id.clone());
                continue;
            }
            match cap.slot.as_str() {
                "mcp" => {}
                "skills" => {
                    let t = cap.label.trim();
                    if !t.is_empty() && !t.eq_ignore_ascii_case("skills") {
                        skills_label = cap.label.clone();
                    }
                }
                _ => extra.push(leaf(
                    PageId::Capability(cap.plugin_id.clone()),
                    &cap.label,
                    &first_glyph(&cap.label),
                    NavSection::Work,
                )),
            }
        }
        let mut cap_children = Vec::new();
        if mcp_enabled {
            cap_children.push(leaf(PageId::Mcp, "MCPs", "M", NavSection::Work));
        }
        if skills_enabled {
            cap_children.push(leaf(PageId::Skills, &skills_label, "S", NavSection::Work));
        }
        let global_rules_lbl = host_t(HostKey::ShellPageGlobalRules);
        cap_children.push(leaf(
            PageId::GlobalRules,
            global_rules_lbl,
            &first_glyph(global_rules_lbl),
            NavSection::Work,
        ));
        cap_children.extend(extra);
        let providers_lbl = host_t(HostKey::ShellCatProvider);
        let mut gw = vec![leaf(
            PageId::Providers,
            providers_lbl,
            &first_glyph(providers_lbl),
            NavSection::ModelsGateway,
        )];
        if router_enabled {
            let routing_lbl = host_t(HostKey::ShellPageRouting);
            gw.push(leaf(
                PageId::Routing,
                routing_lbl,
                &first_glyph(routing_lbl),
                NavSection::ModelsGateway,
            ));
        }
        let gateway_lbl = host_t(HostKey::ShellPageGateway);
        gw.push(leaf(
            PageId::Gateway,
            gateway_lbl,
            &first_glyph(gateway_lbl),
            NavSection::ModelsGateway,
        ));
        let mut settings: Vec<NavItem> = SettingsSection::ALL
            .iter()
            .map(|&s| {
                leaf(
                    PageId::Settings(s),
                    s.label(),
                    &first_glyph(s.label()),
                    NavSection::Footer,
                )
            })
            .collect();
        let logs_lbl = host_t(HostKey::ShellPageLogs);
        settings.insert(
            settings.len() - 1,
            leaf(
                PageId::Logs,
                logs_lbl,
                &first_glyph(logs_lbl),
                NavSection::Footer,
            ),
        );
        let overview_lbl = host_t(HostKey::ShellPageOverview);
        let agents_lbl = host_t(HostKey::ShellPageAgents);
        let defaults_lbl = host_t(HostKey::ShellPageAgentDefaults);
        let usage_lbl = host_t(HostKey::ShellPageUsage);
        let requests_lbl = host_t(HostKey::ShellPageRequests);
        let plugins_lbl = host_t(HostKey::ShellPagePlugins);
        let mut nodes = vec![
            NavNode::Item(leaf(
                PageId::Overview,
                overview_lbl,
                &first_glyph(overview_lbl),
                NavSection::Top,
            )),
            group(
                NavGroupId::Agents,
                host_t(HostKey::ShellCatAgent),
                NavSection::Work,
                PageId::Agents,
                vec![
                    leaf(
                        PageId::Agents,
                        agents_lbl,
                        &first_glyph(agents_lbl),
                        NavSection::Work,
                    ),
                    leaf(
                        PageId::AgentDefaults,
                        defaults_lbl,
                        &first_glyph(defaults_lbl),
                        NavSection::Work,
                    ),
                ],
            ),
        ];
        if let Some(first) = cap_children.first() {
            nodes.push(group(
                NavGroupId::Capabilities,
                host_t(HostKey::ShellGroupToolsAndSkills),
                NavSection::Work,
                first.page.clone(),
                cap_children,
            ));
        }
        nodes.extend([
            group(
                NavGroupId::ModelsGateway,
                host_t(HostKey::ShellGroupModelsAndServices),
                NavSection::ModelsGateway,
                PageId::Providers,
                gw,
            ),
            group(
                NavGroupId::Insights,
                host_t(HostKey::ShellGroupInsights),
                NavSection::Insights,
                PageId::Usage,
                vec![
                    leaf(
                        PageId::Usage,
                        usage_lbl,
                        &first_glyph(usage_lbl),
                        NavSection::Insights,
                    ),
                    leaf(
                        PageId::Requests,
                        requests_lbl,
                        &first_glyph(requests_lbl),
                        NavSection::Insights,
                    ),
                ],
            ),
            NavNode::Item(leaf(
                PageId::Plugins,
                plugins_lbl,
                &first_glyph(plugins_lbl),
                NavSection::Extend,
            )),
            group(
                NavGroupId::Settings,
                host_t(HostKey::ShellPageSettings),
                NavSection::Footer,
                PageId::Settings(SettingsSection::General),
                settings,
            ),
        ]);
        let items = nodes
            .iter()
            .flat_map(|n| match n {
                NavNode::Item(i) => std::slice::from_ref(i),
                NavNode::Group(g) => g.children.as_slice(),
            })
            .cloned()
            .collect();
        Self {
            nodes,
            items,
            ignored,
        }
    }

    pub fn main_nodes(&self) -> impl Iterator<Item = &NavNode> {
        self.nodes
            .iter()
            .filter(|n| n.section() != NavSection::Footer)
    }
    pub fn footer_nodes(&self) -> impl Iterator<Item = &NavNode> {
        self.nodes
            .iter()
            .filter(|n| n.section() == NavSection::Footer)
    }
}

pub fn title_for(page: &PageId, nav: &NavModel) -> String {
    if let Some(f) = nav.items.iter().find(|i| &i.page == page) {
        return f.label.clone();
    }
    if let Some((_, t)) = static_page_meta(page) {
        return t.into();
    }
    match page {
        PageId::Settings(s) => host_f(HostKey::ShellPageSettingsSub, &[("section", s.label())]),
        PageId::Capability(_) => host_t(HostKey::ShellPageUnknown).into(),
        _ => unreachable!(),
    }
}
