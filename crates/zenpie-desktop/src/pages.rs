//! 桌面端语义运行状态与 `zenpie-decl` 节点分类辅助。

use zenpie_decl::DeclNode;

/// 真实运行状态（只有它们能用彩色，02-layout.md）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// 正常 / 已同步 / 在线。
    Ok,
    /// 冷却 / 漂移 / 待确认。
    Warn,
    /// 失效 / 离线 / 隔离。
    Error,
    /// 未启用 / 未检测到。
    Idle,
}

/// 节点渲染分类（测试与渲染共用，不依赖具体组件类型）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeclRender {
    /// 键值行。
    KeyValue(String, String),
    /// 表格（列头、行）。
    Table(Vec<String>, Vec<Vec<String>>),
    /// 其他已识别的节点（含文字摘要）。
    Other(String),
    /// 未知节点：降级为占位框（02-layout.md）。
    Unsupported,
}

/// 将 [`DeclNode`] 归类渲染；未知变体一律落到 [`DeclRender::Unsupported`]。
pub fn decl_render(node: &DeclNode) -> DeclRender {
    match node {
        DeclNode::KeyValue { label, value } => DeclRender::KeyValue(label.clone(), value.clone()),
        DeclNode::Table { columns, rows } => DeclRender::Table(columns.clone(), rows.clone()),
        DeclNode::Section { title, .. } => DeclRender::Other(title.clone()),
        DeclNode::Chart { title, .. } => DeclRender::Other(title.clone()),
        DeclNode::Link { label, .. } => DeclRender::Other(label.clone()),
        DeclNode::Form { .. } => DeclRender::Other("表单".to_string()),
        _ => DeclRender::Unsupported,
    }
}
