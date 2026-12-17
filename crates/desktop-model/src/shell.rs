





use serde::{Deserialize, Serialize};
use zenpie_decl::PageLayout;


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
        match self {
            Self::Appearance => "appearance",
            Self::Network => "network",
            Self::General => "general",
            Self::Sync => "sync",
            Self::RemoteServers => "remote",
            Self::About => "about",
        }
    }

    
    pub fn parse(key: &str) -> Option<Self> {
        match key {
            "appearance" => Some(Self::Appearance),
            "network" => Some(Self::Network),
            "general" => Some(Self::General),
            "sync" => Some(Self::Sync),
            "remote" | "servers" => Some(Self::RemoteServers),
            "about" => Some(Self::About),
            _ => None,
        }
    }

    
    pub const fn label(self) -> &'static str {
        match self {
            Self::Appearance => "外观与字体",
            Self::Network => "网络与代理",
            Self::General => "系统与常规",
            Self::Sync => "备份与同步",
            Self::RemoteServers => "远程服务器",
            Self::About => "关于",
        }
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
    
    pub const ALL: &'static [Self] = &[Self::Installed, Self::Marketplace];

    
    pub const fn as_key(self) -> &'static str {
        match self {
            Self::Installed => "installed",
            Self::Marketplace => "marketplace",
        }
    }

    
    pub const fn key(self) -> &'static str {
        self.as_key()
    }

    
    pub const fn label(self) -> &'static str {
        match self {
            Self::Installed => "已安装",
            Self::Marketplace => "插件市场",
        }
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
        match self {
            Self::All => "all",
            Self::Core => "core",
            Self::Provider => "provider",
            Self::Agent => "agent",
            Self::Tools => "tools",
            Self::Middleware => "middleware",
            Self::Observer => "observer",
        }
    }

    
    pub const fn key(self) -> &'static str {
        self.as_key()
    }

    
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Core => "核心组件",
            Self::Provider => "模型供应商",
            Self::Agent => "AI 工具",
            Self::Tools => "实用工具",
            Self::Middleware => "请求处理",
            Self::Observer => "用量统计",
        }
    }

    
    pub fn from_slot(slot: &str) -> Self {
        match slot.trim() {
            "mcp" | "skills" | "router" | "protocol" | "catalog" => Self::Core,
            "provider" => Self::Provider,
            "agent" => Self::Agent,
            "tools" | "tool" => Self::Tools,
            "middleware" => Self::Middleware,
            "observer" => Self::Observer,
            _ => Self::All,
        }
    }

    fn is_model_catalog_plugin(plugin_id: &str, slots: &[String]) -> bool {
        let lower = plugin_id.trim().to_ascii_lowercase();
        lower == "model-catalog"
            || lower.ends_with("-model-catalog")
            || slots
                .iter()
                .any(|s| s.trim().eq_ignore_ascii_case("catalog"))
    }

    
    
    
    
    pub fn for_plugin(plugin_id: &str, slots: &[String]) -> Self {
        if Self::is_model_catalog_plugin(plugin_id, slots) {
            return Self::Core;
        }
        slots
            .iter()
            .map(|s| Self::from_slot(s))
            .find(|&cat| cat != Self::All)
            .unwrap_or(Self::All)
    }

    
    pub fn matches_slots(self, slots: &[String]) -> bool {
        match self {
            Self::All => true,
            target => slots.iter().any(|s| Self::from_slot(s) == target),
        }
    }

    
    
    
    
    pub fn matches_plugin(self, plugin_id: &str, slots: &[String]) -> bool {
        if self == Self::All {
            return true;
        }
        if Self::is_model_catalog_plugin(plugin_id, slots) {
            return self == Self::Core;
        }
        self.matches_slots(slots)
    }

    
    pub fn slot_label(slots: &[String]) -> &'static str {
        for slot in slots {
            match slot.trim() {
                "mcp" => return "MCPs",
                "skills" => return "技能库",
                "router" => return "模型路由",
                "protocol" => return "接口协议转换",
                "catalog" => return "模型目录",
                "provider" => return "模型供应商",
                "agent" => return "AI 工具",
                "tools" | "tool" => return "实用工具",
                "middleware" => return "请求处理",
                "observer" => return "用量统计",
                _ => {}
            }
        }
        "扩展插件"
    }

    
    pub fn plugin_slot_label(plugin_id: &str, slots: &[String]) -> &'static str {
        if Self::is_model_catalog_plugin(plugin_id, slots) {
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

impl PageId {
    
    pub fn as_key(&self) -> String {
        match self {
            PageId::Overview => "overview".into(),
            PageId::Agents => "agents".into(),
            PageId::AgentDefaults => "agents:defaults".into(),
            PageId::Mcp => "mcp".into(),
            PageId::Skills => "skills".into(),
            PageId::GlobalRules => "rules".into(),
            PageId::Capability(id) => format!("capability:{id}"),
            PageId::Providers => "providers".into(),
            PageId::Routing => "routing".into(),
            PageId::Gateway => "gateway".into(),
            PageId::Usage => "usage".into(),
            PageId::Requests => "requests".into(),
            PageId::Logs => "logs".into(),
            PageId::Plugins => "plugins".into(),
            PageId::Settings(section) => format!("settings:{}", section.as_key()),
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
            other => {
                if let Some(sec) = other.strip_prefix("settings:") {
                    PageId::Settings(SettingsSection::parse(sec)?)
                } else {
                    PageId::Capability(other.strip_prefix("capability:")?.to_string())
                }
            }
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

    
    pub fn is_local_only(&self) -> bool {
        matches!(
            self,
            PageId::GlobalRules
                | PageId::Capability(_)
                | PageId::Settings(
                    SettingsSection::Appearance
                        | SettingsSection::General
                        | SettingsSection::RemoteServers
                        | SettingsSection::About
                )
        ) || self.parent_group().is_some_and(NavGroupId::is_local_only)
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

impl NavSection {
    
    pub const fn heading(self) -> Option<&'static str> {
        match self {
            Self::Work => Some("工作台"),
            Self::Extend => Some("扩展"),
            Self::Top | Self::ModelsGateway | Self::Insights | Self::Footer => None,
        }
    }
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
    
    pub const fn as_key(self) -> &'static str {
        match self {
            Self::Agents => "agents",
            Self::Capabilities => "capabilities",
            Self::ModelsGateway => "models_gateway",
            Self::Insights => "insights",
            Self::Settings => "settings",
        }
    }

    
    pub const fn default_expanded(self) -> bool {
        match self {
            Self::Agents | Self::Capabilities | Self::ModelsGateway | Self::Insights => true,
            Self::Settings => false,
        }
    }

    
    pub const fn is_local_only(self) -> bool {
        matches!(self, Self::Agents)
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

    
    pub fn default_page_for(&self, is_remote: bool) -> PageId {
        if !is_remote || !self.default_page.is_local_only() {
            return self.default_page.clone();
        }
        self.children
            .iter()
            .find(|c| !c.page.is_local_only())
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
            NavNode::Item(i) => i.section,
            NavNode::Group(g) => g.section,
        }
    }
}


#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavModel {
    
    pub nodes: Vec<NavNode>,
    
    pub items: Vec<NavItem>,
    
    pub ignored: Vec<String>,
}

fn leaf(page: PageId, label: &str, glyph: &str, section: NavSection) -> NavItem {
    NavItem {
        page,
        label: label.to_string(),
        glyph: glyph.to_string(),
        section,
    }
}

impl NavModel {
    
    pub fn build(capabilities: &[CapabilityPlugin]) -> Self {
        let mcp_enabled = capabilities.iter().any(|c| c.slot == "mcp");
        let skills_enabled = capabilities.iter().any(|c| c.slot == "skills");
        Self::build_with_visibility(capabilities, mcp_enabled, skills_enabled)
    }

    
    pub fn build_with_visibility(
        capabilities: &[CapabilityPlugin],
        mcp_enabled: bool,
        skills_enabled: bool,
    ) -> Self {
        let mut caps: Vec<&CapabilityPlugin> = capabilities.iter().collect();
        caps.sort_by(|a, b| a.slot.cmp(&b.slot).then(a.plugin_id.cmp(&b.plugin_id)));
        let mut seen_slots = std::collections::BTreeSet::new();
        let mut ignored = Vec::new();
        let mut extra_cap_children = Vec::new();
        let mcp_label = "MCPs".to_string();
        let mut skills_label = "技能库".to_string();

        for cap in caps {
            if !seen_slots.insert(cap.slot.clone()) {
                ignored.push(cap.plugin_id.clone());
                continue;
            }
            match cap.slot.as_str() {
                "mcp" => {}
                "skills" => {
                    let trimmed = cap.label.trim();
                    if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("skills") {
                        skills_label = cap.label.clone();
                    }
                }
                _ => {
                    let glyph = cap
                        .label
                        .chars()
                        .next()
                        .map(|c| c.to_string())
                        .unwrap_or_default();
                    extra_cap_children.push(NavItem {
                        page: PageId::Capability(cap.plugin_id.clone()),
                        label: cap.label.clone(),
                        glyph,
                        section: NavSection::Work,
                    });
                }
            }
        }

        let mut capability_children = Vec::new();
        if mcp_enabled {
            capability_children.push(leaf(PageId::Mcp, &mcp_label, "M", NavSection::Work));
        }
        if skills_enabled {
            capability_children.push(leaf(PageId::Skills, &skills_label, "S", NavSection::Work));
        }
        capability_children.push(leaf(
            PageId::GlobalRules,
            "全局规则",
            "规",
            NavSection::Work,
        ));
        capability_children.extend(extra_cap_children);

        let mut nodes = vec![
            NavNode::Item(leaf(PageId::Overview, "总览", "总", NavSection::Top)),
            NavNode::Group(NavGroup {
                id: NavGroupId::Agents,
                label: "AI 工具".into(),
                section: NavSection::Work,
                default_page: PageId::Agents,
                children: vec![
                    leaf(PageId::Agents, "工具配置", "工", NavSection::Work),
                    leaf(PageId::AgentDefaults, "默认策略", "策", NavSection::Work),
                ],
            }),
        ];

        
        
        if let Some(first_cap) = capability_children.first() {
            nodes.push(NavNode::Group(NavGroup {
                id: NavGroupId::Capabilities,
                label: "工具与技能".into(),
                section: NavSection::Work,
                default_page: first_cap.page.clone(),
                children: capability_children,
            }));
        }

        nodes.push(NavNode::Group(NavGroup {
            id: NavGroupId::ModelsGateway,
            label: "模型与服务".into(),
            section: NavSection::ModelsGateway,
            default_page: PageId::Providers,
            children: vec![
                leaf(
                    PageId::Providers,
                    "模型供应商",
                    "供",
                    NavSection::ModelsGateway,
                ),
                leaf(
                    PageId::Routing,
                    "路由与转发",
                    "路",
                    NavSection::ModelsGateway,
                ),
                leaf(
                    PageId::Gateway,
                    "服务与密钥",
                    "服",
                    NavSection::ModelsGateway,
                ),
            ],
        }));

        nodes.push(NavNode::Group(NavGroup {
            id: NavGroupId::Insights,
            label: "使用情况".into(),
            section: NavSection::Insights,
            default_page: PageId::Usage,
            children: vec![
                leaf(PageId::Usage, "用量与额度", "用", NavSection::Insights),
                leaf(PageId::Requests, "请求与详情", "请", NavSection::Insights),
            ],
        }));

        nodes.push(NavNode::Item(leaf(
            PageId::Plugins,
            "插件管理",
            "插",
            NavSection::Extend,
        )));

        let settings_section_item = |sec: SettingsSection| {
            let glyph = sec
                .label()
                .chars()
                .next()
                .map(|c| c.to_string())
                .unwrap_or_default();
            leaf(
                PageId::Settings(sec),
                sec.label(),
                &glyph,
                NavSection::Footer,
            )
        };
        let settings_children = vec![
            settings_section_item(SettingsSection::General),
            settings_section_item(SettingsSection::Appearance),
            settings_section_item(SettingsSection::Network),
            settings_section_item(SettingsSection::Sync),
            settings_section_item(SettingsSection::RemoteServers),
            leaf(PageId::Logs, "日志与存储", "日", NavSection::Footer),
            settings_section_item(SettingsSection::About),
        ];

        nodes.push(NavNode::Group(NavGroup {
            id: NavGroupId::Settings,
            label: "设置".into(),
            section: NavSection::Footer,
            default_page: PageId::Settings(SettingsSection::General),
            children: settings_children,
        }));

        let mut items = Vec::new();
        for node in &nodes {
            match node {
                NavNode::Item(item) => items.push(item.clone()),
                NavNode::Group(group) => items.extend(group.children.iter().cloned()),
            }
        }

        Self {
            nodes,
            items,
            ignored,
        }
    }

    
    pub fn section(&self, section: NavSection) -> impl Iterator<Item = &NavItem> {
        self.items.iter().filter(move |i| i.section == section)
    }

    
    pub fn group(&self, id: NavGroupId) -> Option<&NavGroup> {
        self.nodes.iter().find_map(|n| match n {
            NavNode::Group(g) if g.id == id => Some(g),
            _ => None,
        })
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


pub fn template_for(page: &PageId, capabilities: &[CapabilityPlugin]) -> PageLayout {
    match page {
        PageId::Overview | PageId::Usage | PageId::Requests | PageId::Logs => PageLayout::Dashboard,
        PageId::Agents | PageId::Providers | PageId::Routing | PageId::Mcp | PageId::Skills => {
            PageLayout::MasterDetail
        }
        PageId::Plugins => PageLayout::GridCards,
        PageId::AgentDefaults | PageId::Gateway | PageId::GlobalRules | PageId::Settings(_) => {
            PageLayout::FormSettings
        }
        PageId::Capability(id) => capabilities
            .iter()
            .find(|c| &c.plugin_id == id)
            .map_or(PageLayout::Unknown, |c| c.layout.clone()),
    }
}


pub fn title_for(page: &PageId, nav: &NavModel) -> String {
    if let Some(found) = nav.items.iter().find(|i| &i.page == page) {
        return found.label.clone();
    }
    match page {
        PageId::Overview => "总览".into(),
        PageId::Agents => "工具配置".into(),
        PageId::AgentDefaults => "默认策略".into(),
        PageId::Mcp => "MCPs".into(),
        PageId::Skills => "技能库".into(),
        PageId::GlobalRules => "全局规则".into(),
        PageId::Providers => "模型供应商".into(),
        PageId::Routing => "路由与转发".into(),
        PageId::Gateway => "服务与密钥".into(),
        PageId::Usage => "用量与额度".into(),
        PageId::Requests => "请求与详情".into(),
        PageId::Logs => "日志与存储".into(),
        PageId::Plugins => "插件管理".into(),
        PageId::Settings(sec) => format!("设置 · {}", sec.label()),
        PageId::Capability(_) => "未知页面".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cap(id: &str, slot: &str, label: &str) -> CapabilityPlugin {
        CapabilityPlugin {
            plugin_id: id.into(),
            slot: slot.into(),
            label: label.into(),
            layout: PageLayout::MasterDetail,
        }
    }

    #[test]
    fn page_keys_roundtrip_and_legacy_aliases() {
        for p in [
            PageId::Overview,
            PageId::Agents,
            PageId::AgentDefaults,
            PageId::Mcp,
            PageId::Skills,
            PageId::GlobalRules,
            PageId::Capability("translate-hub".into()),
            PageId::Providers,
            PageId::Routing,
            PageId::Gateway,
            PageId::Usage,
            PageId::Requests,
            PageId::Logs,
            PageId::Plugins,
            PageId::Settings(SettingsSection::Appearance),
            PageId::Settings(SettingsSection::Network),
            PageId::Settings(SettingsSection::General),
            PageId::Settings(SettingsSection::Sync),
            PageId::Settings(SettingsSection::RemoteServers),
            PageId::Settings(SettingsSection::About),
        ] {
            assert_eq!(PageId::parse(&p.as_key()), Some(p));
        }
        assert_eq!(PageId::parse("agents:tools"), Some(PageId::Agents));
        assert_eq!(PageId::Agents.parent_group(), Some(NavGroupId::Agents));
        assert_eq!(
            PageId::AgentDefaults.parent_group(),
            Some(NavGroupId::Agents)
        );
        assert_eq!(
            PageId::parse("settings"),
            Some(PageId::Settings(SettingsSection::General))
        );
        assert_eq!(
            PageId::parse("capability:custom-hub"),
            Some(PageId::Capability("custom-hub".into()))
        );
        assert_eq!(PageId::parse("models"), None);
        assert_eq!(PageId::parse("settings:logs"), None);
        assert_eq!(PageId::parse("settings:storage"), None);
        assert_eq!(PageId::Logs.parent_group(), Some(NavGroupId::Settings));
        assert_eq!(PageId::parse("nope"), None);
    }

    #[test]
    fn plugin_category_partitions_all_canonical_slots_with_plain_labels() {
        assert_eq!(PluginSection::ALL.len(), 2);
        assert_eq!(PluginSection::Installed.label(), "已安装");
        assert_eq!(PluginSection::Marketplace.label(), "插件市场");

        assert_eq!(PluginCategory::ALL.len(), 7);
        let labels: Vec<&str> = PluginCategory::ALL.iter().map(|c| c.label()).collect();
        assert_eq!(
            labels,
            vec![
                "全部",
                "核心组件",
                "模型供应商",
                "AI 工具",
                "实用工具",
                "请求处理",
                "用量统计",
            ]
        );

        let canonical_slots = [
            ("mcp", PluginCategory::Core, "MCPs"),
            ("skills", PluginCategory::Core, "技能库"),
            ("router", PluginCategory::Core, "模型路由"),
            ("protocol", PluginCategory::Core, "接口协议转换"),
            ("catalog", PluginCategory::Core, "模型目录"),
            ("provider", PluginCategory::Provider, "模型供应商"),
            ("agent", PluginCategory::Agent, "AI 工具"),
            ("tools", PluginCategory::Tools, "实用工具"),
            ("middleware", PluginCategory::Middleware, "请求处理"),
            ("observer", PluginCategory::Observer, "用量统计"),
        ];
        for (slot, expected_cat, expected_slot_label) in canonical_slots {
            assert_eq!(PluginCategory::from_slot(slot), expected_cat);
            let slots = vec![slot.to_string()];
            assert!(PluginCategory::All.matches_slots(&slots));
            assert_eq!(PluginCategory::slot_label(&slots), expected_slot_label);

            let matching_non_all: Vec<PluginCategory> = PluginCategory::ALL
                .iter()
                .copied()
                .filter(|&c| c != PluginCategory::All && c.matches_slots(&slots))
                .collect();
            assert_eq!(
                matching_non_all,
                vec![expected_cat],
                "slot `{slot}` must map to exactly one non-All category"
            );
        }

        
        let tools_slots = vec!["tools".to_string()];
        assert_eq!(
            PluginCategory::for_plugin("tools-model-catalog", &tools_slots),
            PluginCategory::Core
        );
        assert_eq!(
            PluginCategory::plugin_slot_label("tools-model-catalog", &tools_slots),
            "模型目录"
        );
        assert!(PluginCategory::All.matches_plugin("tools-model-catalog", &tools_slots));
        assert!(PluginCategory::Core.matches_plugin("tools-model-catalog", &tools_slots));
        assert!(!PluginCategory::Tools.matches_plugin("tools-model-catalog", &tools_slots));
        let catalog_matched: Vec<PluginCategory> = PluginCategory::ALL
            .iter()
            .copied()
            .filter(|&c| {
                c != PluginCategory::All && c.matches_plugin("tools-model-catalog", &tools_slots)
            })
            .collect();
        assert_eq!(catalog_matched, vec![PluginCategory::Core]);

        
        assert_eq!(
            PluginCategory::for_plugin("tools-web-search", &tools_slots),
            PluginCategory::Tools
        );
        assert_eq!(
            PluginCategory::plugin_slot_label("tools-web-search", &tools_slots),
            "实用工具"
        );
        assert!(PluginCategory::Tools.matches_plugin("tools-web-search", &tools_slots));
        assert!(!PluginCategory::Core.matches_plugin("tools-web-search", &tools_slots));
    }

    #[test]
    fn duplicate_exclusive_slot_is_ignored() {
        let nav = NavModel::build(&[cap("mcp-a", "mcp", "MCP"), cap("mcp-b", "mcp", "MCP")]);
        let caps = nav
            .group(NavGroupId::Capabilities)
            .expect("capabilities group");
        assert_eq!(caps.children.len(), 2);
        assert_eq!(caps.children[0].page, PageId::Mcp);
        assert_eq!(caps.children[1].page, PageId::GlobalRules);
        assert_eq!(nav.ignored, vec!["mcp-b".to_string()]);
    }

    #[test]
    fn capabilities_strictly_omit_disabled_plugins_while_keeping_global_rules() {
        let nav = NavModel::build_with_visibility(&[], false, false);
        let group = nav
            .group(NavGroupId::Capabilities)
            .expect("capabilities group stays visible for built-in global rules");
        assert_eq!(group.children.len(), 1);
        assert_eq!(group.children[0].page, PageId::GlobalRules);
        assert_eq!(group.default_page, PageId::GlobalRules);
        assert!(
            !nav.items
                .iter()
                .any(|i| matches!(i.page, PageId::Mcp | PageId::Skills))
        );

        let mcp_only = NavModel::build_with_visibility(&[], true, false);
        let group = mcp_only
            .group(NavGroupId::Capabilities)
            .expect("mcp-only capabilities");
        assert_eq!(
            group.children.iter().map(|c| &c.page).collect::<Vec<_>>(),
            vec![&PageId::Mcp, &PageId::GlobalRules]
        );

        let skills_only = NavModel::build_with_visibility(&[], false, true);
        let group = skills_only
            .group(NavGroupId::Capabilities)
            .expect("skills-only capabilities");
        assert_eq!(
            group.children.iter().map(|c| &c.page).collect::<Vec<_>>(),
            vec![&PageId::Skills, &PageId::GlobalRules]
        );
    }

    #[test]
    fn local_only_flags_allow_remote_mcp_and_skills_while_blocking_local_pages() {
        assert!(NavGroupId::Agents.is_local_only());
        assert!(!NavGroupId::Capabilities.is_local_only());
        assert!(!NavGroupId::ModelsGateway.is_local_only());
        assert!(!NavGroupId::Insights.is_local_only());
        assert!(!NavGroupId::Settings.is_local_only());

        for page in [
            PageId::Agents,
            PageId::AgentDefaults,
            PageId::GlobalRules,
            PageId::Capability("custom-hub".into()),
            PageId::Settings(SettingsSection::Appearance),
            PageId::Settings(SettingsSection::General),
            PageId::Settings(SettingsSection::RemoteServers),
            PageId::Settings(SettingsSection::About),
        ] {
            assert!(page.is_local_only(), "{page:?} must be local-only");
        }

        for page in [
            PageId::Overview,
            PageId::Mcp,
            PageId::Skills,
            PageId::Providers,
            PageId::Routing,
            PageId::Gateway,
            PageId::Usage,
            PageId::Requests,
            PageId::Logs,
            PageId::Plugins,
            PageId::Settings(SettingsSection::Network),
            PageId::Settings(SettingsSection::Sync),
        ] {
            assert!(
                !page.is_local_only(),
                "{page:?} must remain available remotely"
            );
        }

        let nav = NavModel::build(&[]);
        let settings_group = nav.group(NavGroupId::Settings).expect("settings group");
        assert_eq!(
            settings_group.default_page_for(false),
            PageId::Settings(SettingsSection::General)
        );
        assert_eq!(
            settings_group.default_page_for(true),
            PageId::Settings(SettingsSection::Network)
        );
        assert_eq!(SettingsSection::General.label(), "系统与常规");
        assert_eq!(SettingsSection::Sync.label(), "备份与同步");
        assert_eq!(SettingsSection::RemoteServers.label(), "远程服务器");
    }
}
