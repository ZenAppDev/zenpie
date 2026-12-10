//! App Shell 2-level collapsible navigation model, orthogonal 2-axis Plugin Management
//! categories, and template mapping.
//!
//! Pure Rust with zero `gpui` dependency so headless layout tests verify navigation hierarchy,
//! dynamic capability visibility (`mcp_enabled` / `skills_enabled`), and template routing directly.

use serde::{Deserialize, Serialize};
use zenpie_decl::PageLayout;

/// Settings 2nd-level sub-page.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum SettingsSection {
    /// 外观与字体 (themes, accents, UI/Mono fonts, text scale).
    #[default]
    Appearance,
    /// 网络与代理 (proxy, listen addresses, remote server access rules).
    Network,
    /// 常规与托盘 (autostart, close-to-tray, local service lifecycle).
    General,
    /// 多设备同步 (cross-device git sync & remote servers).
    Sync,
    /// 存储与更新 (`~/.zenpie` disk usage, cache cleanup, pure-Rust OTA).
    Storage,
}

impl SettingsSection {
    /// Ordered list of all Settings sub-pages.
    pub const ALL: &'static [Self] = &[
        Self::Appearance,
        Self::Network,
        Self::General,
        Self::Sync,
        Self::Storage,
    ];

    /// Stable key segment for CLI & persistence (`settings:<key>`).
    pub const fn as_key(self) -> &'static str {
        match self {
            Self::Appearance => "appearance",
            Self::Network => "network",
            Self::General => "general",
            Self::Sync => "sync",
            Self::Storage => "storage",
        }
    }

    /// Parse a settings sub-page key.
    pub fn parse(key: &str) -> Option<Self> {
        match key {
            "appearance" => Some(Self::Appearance),
            "network" => Some(Self::Network),
            "general" => Some(Self::General),
            "sync" => Some(Self::Sync),
            "storage" => Some(Self::Storage),
            _ => None,
        }
    }

    /// Concise display label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Appearance => "外观与字体",
            Self::Network => "网络与代理",
            Self::General => "常规与托盘",
            Self::Sync => "多设备同步",
            Self::Storage => "存储与更新",
        }
    }
}

/// Primary 2-way view axis in `插件管理` (`已安装的插件` vs `插件市场`).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum PluginSection {
    /// 已安装的插件。
    #[default]
    Installed,
    /// 官方与自定义来源插件市场。
    Marketplace,
}

impl PluginSection {
    /// Ordered list of primary plugin sections.
    pub const ALL: &'static [Self] = &[Self::Installed, Self::Marketplace];

    /// Stable key for scroll IDs & persistence (`installed` / `marketplace`).
    pub const fn as_key(self) -> &'static str {
        match self {
            Self::Installed => "installed",
            Self::Marketplace => "marketplace",
        }
    }

    /// Alias of [`Self::as_key`] for scroll/state helpers.
    pub const fn key(self) -> &'static str {
        self.as_key()
    }

    /// Plain-Chinese display label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Installed => "已安装的插件",
            Self::Marketplace => "插件市场",
        }
    }
}

/// Shared 7-category filter axis orthogonal to [`PluginSection`], partitioning all canonical slots.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum PluginCategory {
    /// 全部插件（含未知/未来社区槽位）。
    #[default]
    All,
    /// 核心组件（独占槽位：`mcp`、`skills`、`router`、`protocol`）。
    Core,
    /// 模型供应商（`provider`）。
    Provider,
    /// AI 工具（`agent`）。
    Agent,
    /// 实用工具（`tools`）。
    Tools,
    /// 请求处理（`middleware`）。
    Middleware,
    /// 用量统计（`observer`）。
    Observer,
}

impl PluginCategory {
    /// Ordered list of all 7 plugin categories.
    pub const ALL: &'static [Self] = &[
        Self::All,
        Self::Core,
        Self::Provider,
        Self::Agent,
        Self::Tools,
        Self::Middleware,
        Self::Observer,
    ];

    /// Stable key (`all`, `core`, `provider`, `agent`, `tools`, `middleware`, `observer`).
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

    /// Alias of [`Self::as_key`] for scroll/state helpers.
    pub const fn key(self) -> &'static str {
        self.as_key()
    }

    /// Plain-Chinese product label (`全部 / 核心组件 / 模型供应商 / AI 工具 / 实用工具 / 请求处理 / 用量统计`).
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

    /// Map a single canonical slot identifier to its unique [`PluginCategory`].
    pub fn from_slot(slot: &str) -> Self {
        match slot.trim() {
            "mcp" | "skills" | "router" | "protocol" => Self::Core,
            "provider" => Self::Provider,
            "agent" => Self::Agent,
            "tools" | "tool" => Self::Tools,
            "middleware" => Self::Middleware,
            "observer" => Self::Observer,
            _ => Self::All,
        }
    }

    /// Check whether a plugin declaring `slots` belongs to this category.
    pub fn matches_slots(self, slots: &[String]) -> bool {
        match self {
            Self::All => true,
            target => slots.iter().any(|s| Self::from_slot(s) == target),
        }
    }

    /// Plain-Chinese slot badge label for a plugin's declared `slots`.
    pub fn slot_label(slots: &[String]) -> &'static str {
        for slot in slots {
            match slot.trim() {
                "mcp" => return "MCP 工具",
                "skills" => return "技能库",
                "router" => return "模型路由",
                "protocol" => return "接口格式转换",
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
}

/// Legacy Plugin Management tab kept temporarily for zero-conflict compilation with untouched pages
/// until `impl-ui-plugins` migrates all call sites to [`PluginSection`] + [`PluginCategory`].
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum PluginTab {
    /// 全部插件。
    #[default]
    All,
    /// 模型供应商插件。
    Provider,
    /// AI 工具插件。
    Agent,
    /// 请求处理插件。
    Middleware,
    /// 用量统计插件。
    Observer,
    /// 官方与社区插件市场。
    Catalog,
}

impl PluginTab {
    /// Ordered list of all legacy Plugin Management tabs.
    pub const ALL: &'static [Self] = &[
        Self::All,
        Self::Provider,
        Self::Agent,
        Self::Middleware,
        Self::Observer,
        Self::Catalog,
    ];

    /// Stable key.
    pub const fn as_key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Provider => "provider",
            Self::Agent => "agent",
            Self::Middleware => "middleware",
            Self::Observer => "observer",
            Self::Catalog => "catalog",
        }
    }

    /// Concise plain-Chinese display label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Provider => "模型供应商",
            Self::Agent => "AI 工具",
            Self::Middleware => "请求处理",
            Self::Observer => "用量统计",
            Self::Catalog => "插件市场",
        }
    }
}

/// Page identifier across the 2-level ZenPie navigation hierarchy.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PageId {
    /// 总览 (top-level).
    Overview,
    /// 工作台 · AI 工具.
    Agents,
    /// 工具与技能 · MCP 工具 (strictly omitted when `!mcp_enabled`).
    Mcp,
    /// 工具与技能 · 技能库 (strictly omitted when `!skills_enabled`).
    Skills,
    /// 工具与技能 · 社区扩展核心组件 (e.g. `translate-hub`).
    Capability(String),
    /// 模型与服务 · 模型供应商.
    Providers,
    /// 模型与服务 · 路由与限制.
    Routing,
    /// 模型与服务 · 服务与密钥.
    Gateway,
    /// 使用情况 · 用量与额度.
    Usage,
    /// 使用情况 · 请求记录.
    Requests,
    /// 使用情况 · 运行日志.
    Logs,
    /// 扩展 · 插件管理.
    Plugins,
    /// 设置（含二级子页）.
    Settings(SettingsSection),
}

impl PageId {
    /// Stable key for CLI `--page`, screenshot harness, and `desktop.json`.
    pub fn as_key(&self) -> String {
        match self {
            PageId::Overview => "overview".into(),
            PageId::Agents => "agents".into(),
            PageId::Mcp => "mcp".into(),
            PageId::Skills => "skills".into(),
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

    /// Parse [`PageId::as_key`] with backward-compatible aliases for legacy persisted keys.
    pub fn parse(key: &str) -> Option<Self> {
        Some(match key {
            "overview" => PageId::Overview,
            "agents" => PageId::Agents,
            "mcp" | "capability:mcp-hub" => PageId::Mcp,
            "skills" | "capability:skills-hub" => PageId::Skills,
            "providers" | "models" => PageId::Providers,
            "routing" => PageId::Routing,
            "gateway" => PageId::Gateway,
            "usage" => PageId::Usage,
            "requests" => PageId::Requests,
            "logs" => PageId::Logs,
            "plugins" => PageId::Plugins,
            "settings" => PageId::Settings(SettingsSection::Appearance),
            other => {
                if let Some(sec) = other.strip_prefix("settings:") {
                    PageId::Settings(SettingsSection::parse(sec)?)
                } else {
                    PageId::Capability(other.strip_prefix("capability:")?.to_string())
                }
            }
        })
    }

    /// Which collapsible parent group owns this page, if any.
    pub fn parent_group(&self) -> Option<NavGroupId> {
        match self {
            PageId::Mcp | PageId::Skills | PageId::Capability(_) => Some(NavGroupId::Capabilities),
            PageId::Providers | PageId::Routing | PageId::Gateway => {
                Some(NavGroupId::ModelsGateway)
            }
            PageId::Usage | PageId::Requests | PageId::Logs => Some(NavGroupId::Insights),
            PageId::Settings(_) => Some(NavGroupId::Settings),
            PageId::Overview | PageId::Agents | PageId::Plugins => None,
        }
    }
}

/// Active exclusive capability plugin descriptor reported by the service / local environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityPlugin {
    /// Plugin identifier (e.g. `mcp-hub`, `skills-hub`, `translate-hub`).
    pub plugin_id: String,
    /// Exclusive slot name (`mcp` / `skills` / community slot).
    pub slot: String,
    /// Sidebar display label (`[ui].label`).
    pub label: String,
    /// Page template (`[ui].layout`).
    pub layout: PageLayout,
}

/// Top-level semantic sidebar regions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NavSection {
    /// Top-level entry (`总览`).
    Top,
    /// 工作台 (`AI 工具` + collapsible `工具与技能` when enabled).
    Work,
    /// 模型与服务 (`模型供应商`, `路由与限制`, `服务与密钥`).
    ModelsGateway,
    /// 使用情况 (`用量与额度`, `请求记录`, `运行日志`).
    Insights,
    /// 扩展 (`插件管理`).
    Extend,
    /// Pinned bottom footer (`设置` + service alert pill).
    Footer,
}

impl NavSection {
    /// Section heading shown only for grouped workspace regions.
    pub const fn heading(self) -> Option<&'static str> {
        match self {
            Self::Work => Some("工作台"),
            Self::Extend => Some("扩展"),
            Self::Top | Self::ModelsGateway | Self::Insights | Self::Footer => None,
        }
    }
}

/// Collapsible 2-level navigation parent group identifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NavGroupId {
    /// 工具与技能 (`MCP 工具`, `技能库`, and any active community capability slots).
    Capabilities,
    /// 模型与服务 (`模型供应商`, `路由与限制`, `服务与密钥`).
    ModelsGateway,
    /// 使用情况 (`用量与额度`, `请求记录`, `运行日志`).
    Insights,
    /// 设置 (`外观与字体`, `网络与代理`, `常规与托盘`, `多设备同步`, `存储与更新`).
    Settings,
}

impl NavGroupId {
    /// Stable identifier for UI element IDs and persistence.
    pub const fn as_key(self) -> &'static str {
        match self {
            Self::Capabilities => "capabilities",
            Self::ModelsGateway => "models_gateway",
            Self::Insights => "insights",
            Self::Settings => "settings",
        }
    }

    /// Whether this group starts expanded by default on initial launch.
    pub const fn default_expanded(self) -> bool {
        match self {
            Self::Capabilities | Self::ModelsGateway | Self::Insights => true,
            Self::Settings => false,
        }
    }
}

/// A leaf navigation item (either 1st-level or 2nd-level inside a [`NavGroup`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavItem {
    /// Target page.
    pub page: PageId,
    /// Concise display label.
    pub label: String,
    /// Compact fallback glyph when rendered in non-icon contexts.
    pub glyph: String,
    /// Owning sidebar region.
    pub section: NavSection,
}

/// A collapsible 2-level navigation parent with indented children and a 1px guide rail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavGroup {
    /// Stable group identifier.
    pub id: NavGroupId,
    /// Parent row label.
    pub label: String,
    /// Owning sidebar region.
    pub section: NavSection,
    /// Default destination when clicked in collapsed 64px icon-rail mode.
    pub default_page: PageId,
    /// Indented 2nd-level child items.
    pub children: Vec<NavItem>,
}

impl NavGroup {
    /// Whether `page` matches any child item in this group.
    pub fn contains_page(&self, page: &PageId) -> bool {
        self.children.iter().any(|c| &c.page == page)
    }
}

/// A node in the 2-level navigation tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavNode {
    /// Standalone 1st-level pill item.
    Item(NavItem),
    /// Collapsible parent with indented 2nd-level children.
    Group(NavGroup),
}

impl NavNode {
    /// Owning sidebar region.
    pub const fn section(&self) -> NavSection {
        match self {
            NavNode::Item(i) => i.section,
            NavNode::Group(g) => g.section,
        }
    }
}

/// Complete 2-level navigation model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavModel {
    /// Structured 2-level tree (main scrollable area + pinned footer).
    pub nodes: Vec<NavNode>,
    /// Flattened leaf items in display order (for command palette, tests, and title lookup).
    pub items: Vec<NavItem>,
    /// Duplicate exclusive-slot plugins ignored during deduplication.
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
    /// Build navigation inferring `mcp_enabled` / `skills_enabled` from `capabilities`.
    pub fn build(capabilities: &[CapabilityPlugin]) -> Self {
        let mcp_enabled = capabilities.iter().any(|c| c.slot == "mcp");
        let skills_enabled = capabilities.iter().any(|c| c.slot == "skills");
        Self::build_with_visibility(capabilities, mcp_enabled, skills_enabled)
    }

    /// Build 2-level navigation using authoritative `mcp_enabled` and `skills_enabled` flags.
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
        let mut mcp_label = "MCP 工具".to_string();
        let mut skills_label = "技能库".to_string();

        for cap in caps {
            if !seen_slots.insert(cap.slot.clone()) {
                ignored.push(cap.plugin_id.clone());
                continue;
            }
            match cap.slot.as_str() {
                "mcp" => {
                    let trimmed = cap.label.trim();
                    if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("mcp") {
                        mcp_label = cap.label.clone();
                    }
                }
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
        capability_children.extend(extra_cap_children);

        let mut nodes = vec![
            NavNode::Item(leaf(PageId::Overview, "总览", "总", NavSection::Top)),
            NavNode::Item(leaf(PageId::Agents, "AI 工具", "A", NavSection::Work)),
        ];

        // Strictly omit Capabilities parent if zero children are enabled.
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
                    "路由与限制",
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
                leaf(PageId::Requests, "请求记录", "请", NavSection::Insights),
                leaf(PageId::Logs, "运行日志", "日", NavSection::Insights),
            ],
        }));

        nodes.push(NavNode::Item(leaf(
            PageId::Plugins,
            "插件管理",
            "插",
            NavSection::Extend,
        )));

        nodes.push(NavNode::Group(NavGroup {
            id: NavGroupId::Settings,
            label: "设置".into(),
            section: NavSection::Footer,
            default_page: PageId::Settings(SettingsSection::Appearance),
            children: SettingsSection::ALL
                .iter()
                .map(|&sec| {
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
                })
                .collect(),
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

    /// Iterate over leaf items belonging to `section`.
    pub fn section(&self, section: NavSection) -> impl Iterator<Item = &NavItem> {
        self.items.iter().filter(move |i| i.section == section)
    }

    /// Find a collapsible group by its [`NavGroupId`].
    pub fn group(&self, id: NavGroupId) -> Option<&NavGroup> {
        self.nodes.iter().find_map(|n| match n {
            NavNode::Group(g) if g.id == id => Some(g),
            _ => None,
        })
    }

    /// Iterate over top-level nodes excluding the pinned footer.
    pub fn main_nodes(&self) -> impl Iterator<Item = &NavNode> {
        self.nodes
            .iter()
            .filter(|n| n.section() != NavSection::Footer)
    }

    /// Iterate over pinned footer nodes (`Settings`).
    pub fn footer_nodes(&self) -> impl Iterator<Item = &NavNode> {
        self.nodes
            .iter()
            .filter(|n| n.section() == NavSection::Footer)
    }
}

/// Standard page template mapping for each [`PageId`].
pub fn template_for(page: &PageId, capabilities: &[CapabilityPlugin]) -> PageLayout {
    match page {
        PageId::Overview | PageId::Usage | PageId::Requests | PageId::Logs => PageLayout::Dashboard,
        PageId::Providers | PageId::Routing | PageId::Mcp | PageId::Skills => {
            PageLayout::MasterDetail
        }
        PageId::Agents | PageId::Plugins => PageLayout::GridCards,
        PageId::Gateway | PageId::Settings(_) => PageLayout::FormSettings,
        PageId::Capability(id) => capabilities
            .iter()
            .find(|c| &c.plugin_id == id)
            .map_or(PageLayout::Unknown, |c| c.layout.clone()),
    }
}

/// Human-readable title for `page`.
pub fn title_for(page: &PageId, nav: &NavModel) -> String {
    if let Some(found) = nav.items.iter().find(|i| &i.page == page) {
        return found.label.clone();
    }
    match page {
        PageId::Overview => "总览".into(),
        PageId::Agents => "AI 工具".into(),
        PageId::Mcp => "MCP 工具".into(),
        PageId::Skills => "技能库".into(),
        PageId::Providers => "模型供应商".into(),
        PageId::Routing => "路由与限制".into(),
        PageId::Gateway => "服务与密钥".into(),
        PageId::Usage => "用量与额度".into(),
        PageId::Requests => "请求记录".into(),
        PageId::Logs => "运行日志".into(),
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
            PageId::Mcp,
            PageId::Skills,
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
            PageId::Settings(SettingsSection::Storage),
        ] {
            assert_eq!(PageId::parse(&p.as_key()), Some(p));
        }
        assert_eq!(PageId::parse("models"), Some(PageId::Providers));
        assert_eq!(
            PageId::parse("settings"),
            Some(PageId::Settings(SettingsSection::Appearance))
        );
        assert_eq!(PageId::parse("capability:mcp-hub"), Some(PageId::Mcp));
        assert_eq!(PageId::parse("capability:skills-hub"), Some(PageId::Skills));
        assert_eq!(PageId::parse("nope"), None);
    }

    #[test]
    fn plugin_category_partitions_all_canonical_slots_with_plain_labels() {
        assert_eq!(PluginSection::ALL.len(), 2);
        assert_eq!(PluginSection::Installed.label(), "已安装的插件");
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
            ("mcp", PluginCategory::Core, "MCP 工具"),
            ("skills", PluginCategory::Core, "技能库"),
            ("router", PluginCategory::Core, "模型路由"),
            ("protocol", PluginCategory::Core, "接口格式转换"),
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
    }

    #[test]
    fn duplicate_exclusive_slot_is_ignored() {
        let nav = NavModel::build(&[cap("mcp-a", "mcp", "MCP"), cap("mcp-b", "mcp", "MCP")]);
        let caps = nav
            .group(NavGroupId::Capabilities)
            .expect("capabilities group");
        assert_eq!(caps.children.len(), 1);
        assert_eq!(nav.ignored, vec!["mcp-b".to_string()]);
    }

    #[test]
    fn capabilities_group_is_strictly_omitted_when_disabled() {
        let nav = NavModel::build_with_visibility(&[], false, false);
        assert!(nav.group(NavGroupId::Capabilities).is_none());
        assert!(
            !nav.items
                .iter()
                .any(|i| matches!(i.page, PageId::Mcp | PageId::Skills))
        );

        let mcp_only = NavModel::build_with_visibility(&[], true, false);
        let group = mcp_only
            .group(NavGroupId::Capabilities)
            .expect("mcp-only capabilities");
        assert_eq!(group.children.len(), 1);
        assert_eq!(group.children[0].page, PageId::Mcp);

        let skills_only = NavModel::build_with_visibility(&[], false, true);
        let group = skills_only
            .group(NavGroupId::Capabilities)
            .expect("skills-only capabilities");
        assert_eq!(group.children.len(), 1);
        assert_eq!(group.children[0].page, PageId::Skills);
    }
}
