//! 声明式界面的校验错误。
//!
//! 宿主在渲染前必须先跑一遍结构校验（上限定义在本 crate 的 node 模块；`dump_decl` 检查见 03-plugin-abi.md 的「合规测试套件」一节），
//! 失败时给插件作者可定位的错误，而不是让桌面端画出畸形界面。

/// 声明式界面在结构校验阶段可能出现的错误。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum UiDeclError {
    /// 单页节点数超过上限。
    #[error("单页节点数 {actual} 超过上限 {max}")]
    TooManyNodes { actual: usize, max: usize },

    /// 节点树深度超过上限。
    #[error("节点树深度 {depth} 超过上限 {max}")]
    DepthExceeded { depth: usize, max: usize },

    /// 声明里出现当前桌面端不认识的布局模板。
    ///
    /// 注意：节点级别的未知值会降级为 [`crate::Node::Unknown`] 而**不**报错，
    /// 只有整页级模板未知才需要提示用户升级桌面端。
    #[error("未知的页面模板 `{layout}`，需更新桌面端")]
    UnknownLayout { layout: String },

    /// 配置字段数超过上限。
    #[error("配置字段数 {actual} 超过上限 {max}")]
    TooManyFields { actual: usize, max: usize },

    /// 动作数超过上限。
    #[error("动作数 {actual} 超过上限 {max}")]
    TooManyActions { actual: usize, max: usize },

    /// 状态条目数超过上限。
    #[error("状态条目数 {actual} 超过上限 {max}")]
    TooManyStatusItems { actual: usize, max: usize },

    /// 字段键或动作标识重复。
    #[error("存在重复的标识 `{key}`")]
    DuplicateKey { key: String },

    /// 字段键、动作 ID 或 KeyPool 名不合法。
    #[error("非法的{kind} `{value}`")]
    InvalidIdentifier { kind: &'static str, value: String },

    /// 数值边界或选项声明不合法。
    #[error("字段 `{key}` 约束不合法：{reason}")]
    InvalidBounds { key: String, reason: String },
}
