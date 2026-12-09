//! 桌面端路由标识与插件能力挂载描述（最小数据模型；新版导航与壳体待重设计）。

use zenpie_decl::PageLayout;

/// 页面标识（供偏好持久化与启动参数解析使用）。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PageId {
    /// 总览。
    Overview,
    /// 模型与路由。
    Models,
    /// Agent 接入。
    Agents,
    /// 动态能力插件页（插件 id）。
    Capability(String),
    /// 插件中心。
    Plugins,
    /// 用量与日志。
    Usage,
    /// 设置。
    Settings,
}

impl PageId {
    /// 序列化为稳定的字符串键。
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

    /// 解析 [`PageId::as_key`] 产出的字符串键。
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

/// 已激活的独占总控插件描述（来自管理 API）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityPlugin {
    /// 插件 id。
    pub plugin_id: String,
    /// 独占槽位名。
    pub slot: String,
    /// 展示标签。
    pub label: String,
    /// 插件声明的页面布局类型。
    pub layout: PageLayout,
}
