//! 声明式节点树。
//!
//! 每个节点都带一个固定的 `type` 标签；桌面端按标签映射到 `zenpie-desktop` 的 `ui` 组件。
//! 不认识的标签一律降级为 [`DeclNode::Unknown`] 并原样保留载荷——这是
//! 「新插件能安全跑在旧版桌面端上」（03-plugin-abi.md 的「ABI 版本」一节）的落点。

use serde::{Deserialize, Serialize};

/// 单页节点数上限（03-plugin-abi.md 的「合规测试套件」一节 `dump_decl_limits` 检查）。
pub const MAX_NODES: usize = 300;

/// 节点树深度上限（03-plugin-abi.md 的「合规测试套件」一节 `dump_decl_limits` 检查）。
pub const MAX_DEPTH: usize = 6;

/// 一个声明式节点。
///
/// 线上形态是「内部标签」：`{"type":"meter","label":"用量","value":0.42}`。
/// 未知的 `type` 由 `#[serde(other)]` 兜成 [`DeclNode::Unknown`]，
/// 不会让整棵树解析失败。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum DeclNode {
    /// 分组标题。
    Section {
        /// 标题文本。
        title: String,
        /// 子节点。
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        children: Vec<DeclNode>,
    },
    /// 键值对行。
    KeyValue {
        /// 左侧标签。
        label: String,
        /// 右侧值。
        value: String,
    },
    /// 数据表。
    Table {
        /// 列标题。
        columns: Vec<String>,
        /// 行数据，每行长度应与 `columns` 一致。
        #[serde(default)]
        rows: Vec<Vec<String>>,
    },
    /// 指标或进度条。
    Meter {
        /// 标签。
        label: String,
        /// 当前进度，取值区间 `0.0..=1.0`。
        value: f64,
    },
    /// 图表。
    Chart {
        /// 图表标题。
        title: String,
        /// 数据点。
        #[serde(default)]
        points: Vec<f64>,
    },
    /// 表单。
    Form {
        /// 子节点。
        #[serde(default)]
        children: Vec<DeclNode>,
    },
    /// 外链：点击前宿主必须先弹原生域名核对框，插件无法伪造。
    Link {
        /// 链接文本。
        label: String,
        /// 目标地址。
        url: String,
    },
    /// 未知节点：旧版桌面端遇到新版插件的节点时降级到这里。
    ///
    /// 桌面端用 `UnsupportedNodeBox` 显示「此区域需更新桌面端后显示」，
    /// 其余节点照常渲染（03-plugin-abi.md 的「合规测试套件」一节 `decl_forward_compat`）。
    #[serde(other)]
    Unknown,
}

impl DeclNode {
    /// 线上形态的固定 `type` 标签。
    pub fn kind_str(&self) -> &'static str {
        match self {
            DeclNode::Section { .. } => "section",
            DeclNode::KeyValue { .. } => "key_value",
            DeclNode::Table { .. } => "table",
            DeclNode::Meter { .. } => "meter",
            DeclNode::Chart { .. } => "chart",
            DeclNode::Form { .. } => "form",
            DeclNode::Link { .. } => "link",
            DeclNode::Unknown => "unknown",
        }
    }

    /// 子节点，供结构校验遍历。
    pub fn children(&self) -> &[DeclNode] {
        match self {
            DeclNode::Section { children, .. } | DeclNode::Form { children } => children,
            _ => &[],
        }
    }

    /// 统计子树节点数（含自身）。
    pub fn node_count(&self) -> usize {
        1 + self
            .children()
            .iter()
            .map(DeclNode::node_count)
            .sum::<usize>()
    }

    /// 计算子树深度（`self` 单独存在时为 1）。
    pub fn depth(&self) -> usize {
        1 + self
            .children()
            .iter()
            .map(DeclNode::depth)
            .max()
            .unwrap_or(0)
    }
}
