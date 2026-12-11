//! 已激活独占总控插件的最小元数据描述（新版导航与壳体待重设计）。

use zenpie_decl::PageLayout;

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
