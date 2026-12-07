//! App Shell 模型（02-layout.md §2）：导航三段式、能力中心挂载规则、页面到模板的映射。
//!
//! 纯 Rust、不依赖 gpui：渲染层只是把这里算好的结构画出来，无头测试直接断言这里的结果
//! （06-e2e-testing.md Layer C 的「无头布局」轨道）。

use zenpie_decl::PageLayout;

/// 页面标识。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PageId {
    /// 总览。
    Overview,
    /// 模型与路由。
    Models,
    /// Agent 接入。
    Agents,
    /// 能力中心里的一个独占总控插件页（插件 id）。
    Capability(String),
    /// 插件中心。
    Plugins,
    /// 用量与日志。
    Usage,
    /// 设置。
    Settings,
}

impl PageId {
    /// 命令行与截图脚本用的稳定名字：`overview`、`capability:mcp-hub` 等。
    pub fn as_key(&self) -> String {
        match self {
            PageId::Overview => "overview".into(),
            PageId::Models => "models".into(),
            PageId::Agents => "agents".into(),
            PageId::Capability(id) => format!("capability:{id}"),
            PageId::Plugins => "plugins".into(),
            PageId::Usage => "usage".into(),
            PageId::Settings => "settings".into(),
        }
    }

    /// 解析 [`PageId::as_key`]。
    pub fn parse(key: &str) -> Option<Self> {
        Some(match key {
            "overview" => PageId::Overview,
            "models" => PageId::Models,
            "agents" => PageId::Agents,
            "plugins" => PageId::Plugins,
            "usage" => PageId::Usage,
            "settings" => PageId::Settings,
            other => PageId::Capability(other.strip_prefix("capability:")?.to_string()),
        })
    }
}

/// 一个已激活、声明了 `nav_slot = "capability"` 的独占总控插件（来自管理 API）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityPlugin {
    /// 插件 id。
    pub plugin_id: String,
    /// 独占槽位（`mcp` / `skills` / `websearch` / …）。
    pub slot: String,
    /// 侧边栏标签（`[ui].label`）。
    pub label: String,
    /// 页面模板（`[ui].layout`）。
    pub layout: PageLayout,
}

/// 导航分段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavSection {
    /// 核心工作区（固定 3 项）。
    Core,
    /// 能力中心（只挂当前激活的独占总控插件）。
    Capability,
    /// 系统（固定 3 项）。
    System,
}

/// 一个导航项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavItem {
    /// 目标页面。
    pub page: PageId,
    /// 文字。
    pub label: String,
    /// 折叠为图标栏时显示的单字符。
    pub glyph: String,
    /// 所在分段。
    pub section: NavSection,
}

/// 三段式导航。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavModel {
    /// 全部导航项，按分段排序。
    pub items: Vec<NavItem>,
    /// 因同槽位重复而被忽略的插件（独占槽位全局只激活 1 个；出现重复说明上游状态不一致）。
    pub ignored: Vec<String>,
}

fn item(page: PageId, label: &str, glyph: &str, section: NavSection) -> NavItem {
    NavItem {
        page,
        label: label.to_string(),
        glyph: glyph.to_string(),
        section,
    }
}

impl NavModel {
    /// 构建导航：核心 3 项 + 能力中心（每个独占槽位最多 1 项，按槽位名排序）+ 系统 3 项。
    ///
    /// 多例插件（`provider.*`、`agent.*`、`middleware.*`、`observer.*`）不会出现在这里——
    /// 它们根本不是 [`CapabilityPlugin`]，由各自的固定工作区聚合展示（02-layout.md §2.3 硬约束）。
    pub fn build(capabilities: &[CapabilityPlugin]) -> Self {
        let mut items = vec![
            item(PageId::Overview, "总览", "总", NavSection::Core),
            item(PageId::Models, "模型与路由", "模", NavSection::Core),
            item(PageId::Agents, "Agent 接入", "A", NavSection::Core),
        ];
        let mut caps: Vec<&CapabilityPlugin> = capabilities.iter().collect();
        caps.sort_by(|a, b| a.slot.cmp(&b.slot).then(a.plugin_id.cmp(&b.plugin_id)));
        let mut seen = std::collections::BTreeSet::new();
        let mut ignored = Vec::new();
        for cap in caps {
            if !seen.insert(cap.slot.clone()) {
                ignored.push(cap.plugin_id.clone());
                continue;
            }
            let glyph = cap
                .label
                .chars()
                .next()
                .map(|c| c.to_string())
                .unwrap_or_default();
            items.push(NavItem {
                page: PageId::Capability(cap.plugin_id.clone()),
                label: cap.label.clone(),
                glyph,
                section: NavSection::Capability,
            });
        }
        items.extend([
            item(PageId::Plugins, "插件中心", "插", NavSection::System),
            item(PageId::Usage, "用量与日志", "用", NavSection::System),
            item(PageId::Settings, "设置", "设", NavSection::System),
        ]);
        Self { items, ignored }
    }

    /// 某个分段的导航项。
    pub fn section(&self, section: NavSection) -> impl Iterator<Item = &NavItem> {
        self.items.iter().filter(move |i| i.section == section)
    }
}

/// 页面使用的模板（02-layout.md §3 的适用范围）。
pub fn template_for(page: &PageId, capabilities: &[CapabilityPlugin]) -> PageLayout {
    match page {
        PageId::Overview | PageId::Usage => PageLayout::Dashboard,
        PageId::Models => PageLayout::MasterDetail,
        PageId::Agents | PageId::Plugins => PageLayout::GridCards,
        PageId::Settings => PageLayout::FormSettings,
        PageId::Capability(id) => capabilities
            .iter()
            .find(|c| &c.plugin_id == id)
            .map_or(PageLayout::Unknown, |c| c.layout.clone()),
    }
}

/// 页面标题。
pub fn title_for(page: &PageId, nav: &NavModel) -> String {
    nav.items
        .iter()
        .find(|i| &i.page == page)
        .map_or_else(|| "未知页面".to_string(), |i| i.label.clone())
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
    fn page_keys_roundtrip() {
        for p in [
            PageId::Overview,
            PageId::Models,
            PageId::Agents,
            PageId::Capability("mcp-hub".into()),
            PageId::Plugins,
            PageId::Usage,
            PageId::Settings,
        ] {
            assert_eq!(PageId::parse(&p.as_key()), Some(p));
        }
        assert_eq!(PageId::parse("nope"), None);
    }

    #[test]
    fn duplicate_exclusive_slot_is_ignored() {
        let nav = NavModel::build(&[cap("mcp-a", "mcp", "MCP"), cap("mcp-b", "mcp", "MCP")]);
        assert_eq!(nav.section(NavSection::Capability).count(), 1);
        assert_eq!(nav.ignored, vec!["mcp-b".to_string()]);
    }
}
