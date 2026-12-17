use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum ManifestError {
    #[error("plugin.toml 解析失败：{0}")]
    Toml(String),

    #[error("schema_version {actual} 不受支持，当前只接受 {expected}")]
    UnsupportedSchemaVersion { actual: u32, expected: u32 },

    #[error("abi_version `{actual}` 不兼容，宿主支持 {expected}")]
    IncompatibleAbiVersion { actual: String, expected: String },

    #[error("decl_version `{actual}` 不兼容，宿主支持 {expected}")]
    IncompatibleDeclVersion { actual: String, expected: String },

    #[error("id `{actual}` 不合法：{reason}")]
    InvalidId { actual: String, reason: String },

    #[error("字段 `{field}` 不合法：{reason}")]
    InvalidField { field: String, reason: String },

    #[error("repository `{actual}` 必须是 https 的 GitHub 仓库地址")]
    InvalidRepository { actual: String },

    #[error("至少需要声明一个 [[modules]]")]
    NoModules,

    #[error("模块名 `{name}` 重复声明")]
    DuplicateModuleName { name: String },

    #[error("槽位 `{slot}` 只允许 {expected:?}，但插件声明了 {actual:?}")]
    CardinalityMismatch {
        slot: String,
        expected: crate::Cardinality,
        actual: crate::Cardinality,
    },

    #[error("槽位 `{slot}` 是独占槽位，nav_slot 只能是 `capability`")]
    InvalidNavSlot { slot: String },

    #[error("能力 `{capability}` 只允许槽位 {allowed:?} 使用，当前插件槽位是 `{slot}`")]
    CapabilityNotAllowedForSlot {
        capability: String,
        slot: String,
        allowed: Vec<String>,
    },

    #[error("http_allow_hosts 中的 `{host}` 不合法：只写主机名，不带 scheme、端口或路径")]
    InvalidAllowHost { host: String },

    #[error(
        "agent_paths 中的 `{path}` 不合法：必须以 `$HOME/`、`~/`、`$CONFIG_DIR/` 或 `$WORKSPACE/` 开头"
    )]
    InvalidAgentPath { path: String },

    #[error("probe_binaries 中的 `{name}` 不合法：只写可执行文件名，不带路径")]
    InvalidProbeBinary { name: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum ScanError {
    #[error("插件目录 `{path}` 不存在")]
    MissingDir { path: String },

    #[error("`{path}` 缺少 plugin.toml")]
    MissingManifest { path: String },

    #[error("`{path}` 的清单不合法：{source}")]
    InvalidManifest {
        path: String,
        #[source]
        source: ManifestError,
    },

    #[error("`{path}` 声明的 `{entry}` 不存在")]
    MissingEntry { path: String, entry: String },

    #[error("`{path}` 是符号链接，插件包内不允许出现")]
    Symlink { path: String },

    #[error("读取 `{path}` 失败：{reason}")]
    Io { path: String, reason: String },
}
