#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum UiDeclError {
    #[error("单页节点数 {actual} 超过上限 {max}")]
    TooManyNodes { actual: usize, max: usize },

    #[error("节点树深度 {depth} 超过上限 {max}")]
    DepthExceeded { depth: usize, max: usize },

    #[error("未知的页面模板 `{layout}`，需更新桌面端")]
    UnknownLayout { layout: String },

    #[error("配置字段数 {actual} 超过上限 {max}")]
    TooManyFields { actual: usize, max: usize },

    #[error("动作数 {actual} 超过上限 {max}")]
    TooManyActions { actual: usize, max: usize },

    #[error("状态条目数 {actual} 超过上限 {max}")]
    TooManyStatusItems { actual: usize, max: usize },

    #[error("存在重复的标识 `{key}`")]
    DuplicateKey { key: String },

    #[error("非法的{kind} `{value}`")]
    InvalidIdentifier { kind: &'static str, value: String },

    #[error("字段 `{key}` 约束不合法：{reason}")]
    InvalidBounds { key: String, reason: String },
}
