//! 清单与扫描阶段的结构化错误。
//!
//! 全部错误都带可定位字段（插件 id / 字段名 / 路径），
//! 因为 Stage 0/1 失败要能直接展示给用户在插件中心里改。

use thiserror::Error;

/// `plugin.toml` 校验失败。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum ManifestError {
    /// TOML 语法错误。
    #[error("plugin.toml 解析失败：{0}")]
    Toml(String),

    /// 清单格式版本不受支持（固定为 `1`）。
    #[error("schema_version {actual} 不受支持，当前只接受 {expected}")]
    UnsupportedSchemaVersion { actual: u32, expected: u32 },

    /// ABI 版本不兼容。
    #[error("abi_version `{actual}` 不兼容，宿主支持 {expected}")]
    IncompatibleAbiVersion { actual: String, expected: String },

    /// 声明式 UI 版本不兼容（只在声明了 UI 时检查）。
    #[error("decl_version `{actual}` 不兼容，宿主支持 {expected}")]
    IncompatibleDeclVersion { actual: String, expected: String },

    /// 插件 id 不合法。
    #[error("id `{actual}` 不合法：{reason}")]
    InvalidId { actual: String, reason: String },

    /// 必填字段为空或超长。
    #[error("字段 `{field}` 不合法：{reason}")]
    InvalidField { field: String, reason: String },

    /// `repository` 不是公网 https 地址。
    #[error("repository `{actual}` 必须是 https 的 GitHub 仓库地址")]
    InvalidRepository { actual: String },

    /// 没有任何模块声明。
    #[error("至少需要声明一个 [[modules]]")]
    NoModules,

    /// 同一个模块名重复声明。
    #[error("模块名 `{name}` 重复声明")]
    DuplicateModuleName { name: String },

    /// 插件声明的基数与槽位内置约束冲突（清单伪报）。
    #[error("槽位 `{slot}` 只允许 {expected:?}，但插件声明了 {actual:?}")]
    CardinalityMismatch {
        slot: String,
        expected: crate::Cardinality,
        actual: crate::Cardinality,
    },

    /// 独占槽位插件试图进主侧边栏（03-plugin-abi.md 的「槽位与跨插件调用」一节与 02-layout.md 的「侧栏不随插件数量变长」一节）。
    #[error("槽位 `{slot}` 是独占槽位，nav_slot 只能是 `capability`")]
    InvalidNavSlot { slot: String },

    /// 能力声明越界：例如 `provider` 插件申请了只允许本地槽位使用的 `agent_paths`。
    #[error("能力 `{capability}` 只允许槽位 {allowed:?} 使用，当前插件槽位是 `{slot}`")]
    CapabilityNotAllowedForSlot {
        capability: String,
        slot: String,
        allowed: Vec<String>,
    },

    /// `http_allow_hosts` 里出现了非法主机名或带 scheme/端口的写法。
    #[error("http_allow_hosts 中的 `{host}` 不合法：只写主机名，不带 scheme、端口或路径")]
    InvalidAllowHost { host: String },

    /// `agent_paths` 里出现了未以 `$HOME` 或 `~` 开头的相对路径。
    #[error(
        "agent_paths 中的 `{path}` 不合法：必须以 `$HOME/`、`~/`、`$CONFIG_DIR/` 或 `$WORKSPACE/` 开头"
    )]
    InvalidAgentPath { path: String },

    /// `probe_binaries` 里出现了路径分隔符，等于绕过 PATH 探测。
    #[error("probe_binaries 中的 `{name}` 不合法：只写可执行文件名，不带路径")]
    InvalidProbeBinary { name: String },
}

/// Stage 0/1 扫描失败。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum ScanError {
    /// 目录不存在。
    #[error("插件目录 `{path}` 不存在")]
    MissingDir { path: String },

    /// 缺少 `plugin.toml`。
    #[error("`{path}` 缺少 plugin.toml")]
    MissingManifest { path: String },

    /// 清单本身不合法。
    #[error("`{path}` 的清单不合法：{source}")]
    InvalidManifest {
        path: String,
        #[source]
        source: ManifestError,
    },

    /// 清单声明的产物文件不存在。
    #[error("`{path}` 声明的 `{entry}` 不存在")]
    MissingEntry { path: String, entry: String },

    /// 摘要范围内出现符号链接（可能指向插件目录之外）。
    #[error("`{path}` 是符号链接，插件包内不允许出现")]
    Symlink { path: String },

    /// 读取文件失败。
    #[error("读取 `{path}` 失败：{reason}")]
    Io { path: String, reason: String },
}
