use deser::{Deserialize, Serialize};
use zenpie_decl::PageLayout;

const SETTINGS_META: &[(SettingsSection, &str, &str)] = &[
    (SettingsSection::General, "general", "系统与常规"),
    (SettingsSection::Appearance, "appearance", "外观与字体"),
    (SettingsSection::Network, "network", "网络与代理"),
    (SettingsSection::Sync, "sync", "备份与同步"),
    (SettingsSection::RemoteServers, "remote", "远程服务器"),
    (SettingsSection::About, "about", "关于"),
];

const CATEGORY_META: &[(PluginCategory, &str, &str)] = &[
    (PluginCategory::All, "all", "全部"),
    (PluginCategory::Core, "core", "核心组件"),
    (PluginCategory::Provider, "provider", "模型供应商"),
    (PluginCategory::Agent, "agent", "AI 工具"),
    (PluginCategory::Tools, "tools", "实用工具"),
    (PluginCategory::Middleware, "middleware", "请求处理"),
    (PluginCategory::Observer, "observer", "用量统计"),
];

const SLOT_META: &[(&str, PluginCategory, &str)] = &[
    ("mcp", PluginCategory::Core, "MCPs"),
    ("skills", PluginCategory::Core, "技能库"),
    ("router", PluginCategory::Core, "模型路由"),
    ("protocol", PluginCategory::Core, "接口协议转换"),
    ("catalog", PluginCategory::Core, "模型目录"),
    ("provider", PluginCategory::Provider, "模型供应商"),
    ("agent", PluginCategory::Agent, "AI 工具"),
    ("tools", PluginCategory::Tools, "实用工具"),
    ("tool", PluginCategory::Tools, "实用工具"),
    ("middleware", PluginCategory::Middleware, "请求处理"),
    ("observer", PluginCategory::Observer, "用量统计"),
];

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[deser(rename_all = "snake_case")]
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
    pub const fn label(self) -> &'static str {
        SETTINGS_META[self as usize].2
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
#[deser(rename_all = "snake_case")]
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
#[deser(rename_all = "snake_case")]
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
    pub const fn label(self) -> &'static str {
        CATEGORY_META[self as usize].2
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

    pub fn slot_label(slots: &[String]) -> &'static str {
        slots
            .iter()
            .find_map(|s| {
                SLOT_META
                    .iter()
                    .find(|&&(k, _, _)| k == s.trim())
                    .map(|&(_, _, l)| l)
            })
            .unwrap_or("扩展插件")
    }

    pub fn plugin_slot_label(plugin_id: &str, slots: &[String]) -> &'static str {
        if Self::is_catalog(plugin_id, slots) {
            "模型目录"
        } else {
            Self::slot_label(slots)
        }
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
        PageId::Overview => ("overview", "总览"),
        PageId::Agents => ("agents", "工具配置"),
        PageId::AgentDefaults => ("agents:defaults", "默认策略"),
        PageId::Mcp => ("mcp", "MCPs"),
        PageId::Skills => ("skills", "技能库"),
        PageId::GlobalRules => ("rules", "全局规则"),
        PageId::Providers => ("providers", "模型供应商"),
        PageId::Routing => ("routing", "路由与转发"),
        PageId::Gateway => ("gateway", "服务与密钥"),
        PageId::Usage => ("usage", "用量与额度"),
        PageId::Requests => ("requests", "请求与详情"),
        PageId::Logs => ("logs", "日志与存储"),
        PageId::Plugins => ("plugins", "插件管理"),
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
        caps.sort_by(|a, b| a.slot.cmp(&b.slot).then(a.plugin_id.cmp(&b.plugin_id)));
        let (mut seen, mut ignored, mut extra) =
            (std::collections::BTreeSet::new(), Vec::new(), Vec::new());
        let mut skills_label = "技能库".to_string();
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
        cap_children.push(leaf(
            PageId::GlobalRules,
            "全局规则",
            "规",
            NavSection::Work,
        ));
        cap_children.extend(extra);
        let mut gw = vec![leaf(
            PageId::Providers,
            "模型供应商",
            "供",
            NavSection::ModelsGateway,
        )];
        if router_enabled {
            gw.push(leaf(
                PageId::Routing,
                "路由与转发",
                "路",
                NavSection::ModelsGateway,
            ));
        }
        gw.push(leaf(
            PageId::Gateway,
            "服务与密钥",
            "服",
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
        settings.insert(
            settings.len() - 1,
            leaf(PageId::Logs, "日志与存储", "日", NavSection::Footer),
        );
        let mut nodes = vec![
            NavNode::Item(leaf(PageId::Overview, "总览", "总", NavSection::Top)),
            group(
                NavGroupId::Agents,
                "AI 工具",
                NavSection::Work,
                PageId::Agents,
                vec![
                    leaf(PageId::Agents, "工具配置", "工", NavSection::Work),
                    leaf(PageId::AgentDefaults, "默认策略", "策", NavSection::Work),
                ],
            ),
        ];
        if let Some(first) = cap_children.first() {
            nodes.push(group(
                NavGroupId::Capabilities,
                "工具与技能",
                NavSection::Work,
                first.page.clone(),
                cap_children,
            ));
        }
        nodes.extend([
            group(
                NavGroupId::ModelsGateway,
                "模型与服务",
                NavSection::ModelsGateway,
                PageId::Providers,
                gw,
            ),
            group(
                NavGroupId::Insights,
                "使用情况",
                NavSection::Insights,
                PageId::Usage,
                vec![
                    leaf(PageId::Usage, "用量与额度", "用", NavSection::Insights),
                    leaf(PageId::Requests, "请求与详情", "请", NavSection::Insights),
                ],
            ),
            NavNode::Item(leaf(PageId::Plugins, "插件管理", "插", NavSection::Extend)),
            group(
                NavGroupId::Settings,
                "设置",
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
        PageId::Settings(s) => format!("设置 · {}", s.label()),
        PageId::Capability(_) => "未知页面".into(),
        _ => unreachable!(),
    }
}
