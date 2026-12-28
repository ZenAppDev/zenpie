use serde::{Deserialize, Serialize};

pub const MAX_NODES: usize = 300;

pub const MAX_DEPTH: usize = 6;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum DeclNode {
    Section {
        title: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        children: Vec<DeclNode>,
    },
    KeyValue {
        label: String,
        value: String,
    },
    Table {
        columns: Vec<String>,
        #[serde(default)]
        rows: Vec<Vec<String>>,
    },
    Meter {
        label: String,
        value: f64,
    },
    Chart {
        title: String,
        #[serde(default)]
        points: Vec<f64>,
    },
    Form {
        #[serde(default)]
        children: Vec<DeclNode>,
    },
    Link {
        label: String,
        url: String,
    },
    #[serde(other)]
    Unknown,
}

impl DeclNode {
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

    pub fn children(&self) -> &[DeclNode] {
        match self {
            DeclNode::Section { children, .. } | DeclNode::Form { children } => children,
            _ => &[],
        }
    }

    pub fn node_count(&self) -> usize {
        1 + self
            .children()
            .iter()
            .map(DeclNode::node_count)
            .sum::<usize>()
    }

    pub fn depth(&self) -> usize {
        1 + self
            .children()
            .iter()
            .map(DeclNode::depth)
            .max()
            .unwrap_or(0)
    }
}
