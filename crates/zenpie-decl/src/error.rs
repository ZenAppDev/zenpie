#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum UiDeclError {
    TooManyNodes { actual: usize, max: usize },

    DepthExceeded { depth: usize, max: usize },

    UnknownLayout { layout: String },

    TooManyFields { actual: usize, max: usize },

    TooManyActions { actual: usize, max: usize },

    TooManyStatusItems { actual: usize, max: usize },

    DuplicateKey { key: String },

    InvalidIdentifier { kind: &'static str, value: String },

    InvalidBounds { key: String, reason: String },
}

impl std::fmt::Display for UiDeclError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooManyNodes { actual, max } => write!(f, "单页节点数 {actual} 超过上限 {max}"),
            Self::DepthExceeded { depth, max } => write!(f, "节点树深度 {depth} 超过上限 {max}"),
            Self::UnknownLayout { layout } => write!(f, "未知的页面模板 `{layout}`，需更新桌面端"),
            Self::TooManyFields { actual, max } => write!(f, "配置字段数 {actual} 超过上限 {max}"),
            Self::TooManyActions { actual, max } => write!(f, "动作数 {actual} 超过上限 {max}"),
            Self::TooManyStatusItems { actual, max } => {
                write!(f, "状态条目数 {actual} 超过上限 {max}")
            }
            Self::DuplicateKey { key } => write!(f, "存在重复的标识 `{key}`"),
            Self::InvalidIdentifier { kind, value } => write!(f, "非法的{kind} `{value}`"),
            Self::InvalidBounds { key, reason } => write!(f, "字段 `{key}` 约束不合法：{reason}"),
        }
    }
}

impl std::error::Error for UiDeclError {}
