//! 管理面 API 契约（`127.0.0.1:3626` 的 `/api/v1/*` 与 SSE，01-architecture.md §6、05 规范 §6.2）。
//!
//! `zenpied` 的 axum 路由与 `zenpie-client` 的请求方法共用这里的路径与类型；桌面端只认这层契约，
//! 不依赖网关实现（tests/deps 分层红线）。所有结构体对未知字段宽容，便于双端独立演进。

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use serde_json::Value;
pub use zenpie_decl::{Assignment, LoadMode, Targets};

/// 管理面鉴权头（§6）。
pub const ADMIN_HEADER: &str = "x-zenpie-admin-key";

/// 默认推理面端口。
pub const DEFAULT_INFERENCE_PORT: u16 = 3625;
/// 默认管理面端口。
pub const DEFAULT_ADMIN_PORT: u16 = 3626;

/// 路径常量。
pub mod paths {
    /// 两个平面共用的健康检查。
    pub const HEALTHZ: &str = "/healthz";
    /// 状态。
    pub const STATUS: &str = "/api/v1/status";
    /// 事件流（SSE）。
    pub const EVENTS: &str = "/api/v1/events";
    /// 插件列表。
    pub const PLUGINS: &str = "/api/v1/plugins";
    /// 管理 Key。
    pub const ADMIN_KEYS: &str = "/api/v1/admin-keys";
    /// 推理面 API Key。
    pub const API_KEYS: &str = "/api/v1/api-keys";
    /// KeyPool 概览。
    pub const KEYPOOLS: &str = "/api/v1/keypools";
    /// 订阅源。
    pub const SOURCES: &str = "/api/v1/plugins/sources";
    /// 自发现。
    pub const DISCOVER: &str = "/api/v1/plugins/discover";
    /// 更新检查。
    pub const CHECK_UPDATES: &str = "/api/v1/plugins/check-updates";
    /// 安装（从索引或包 URL）。
    pub const INSTALL: &str = "/api/v1/plugins/install";
    /// 网关停机（排空后退出，供 daemonctl / OTA 使用）。
    pub const SHUTDOWN: &str = "/api/v1/shutdown";

    /// `/api/v1/plugins/{id}/{action}`。
    pub fn plugin(id: &str, action: &str) -> String {
        format!("/api/v1/plugins/{id}/{action}")
    }

    /// `/api/v1/plugins/{id}/settings/{module}`。
    pub fn settings(id: &str, module: &str) -> String {
        format!("/api/v1/plugins/{id}/settings/{module}")
    }

    /// `/api/v1/keypools/{plugin}/{pool}/keys`。
    pub fn pool_keys(plugin: &str, pool: &str) -> String {
        format!("/api/v1/keypools/{plugin}/{pool}/keys")
    }
}

/// 错误响应体。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiError {
    /// 稳定错误码（`unauthorized`、`not_found`、`invalid_input` …）。
    pub code: String,
    /// 说明。
    pub message: String,
}

/// `GET /api/v1/status`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    /// 版本。
    pub version: String,
    /// 推理面地址。
    pub inference_addr: String,
    /// 管理面地址。
    pub admin_addr: String,
    /// 已启动秒数。
    pub uptime_secs: u64,
    /// 是否处于安全模式。
    pub safe_mode: bool,
    /// 配置修订号：任何管理写操作都会递增，桌面端据此无感刷新。
    pub revision: u64,
}

/// 插件在网关里的状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
#[non_exhaustive]
pub enum PluginState {
    /// 已上线（`lazy` 插件可能尚未实例化）。
    Active {
        /// 是否已实例化。
        instantiated: bool,
    },
    /// 通过守门但未启用。
    Inactive,
    /// 等待用户确认（首次安装、哈希或权限变化）。
    PendingConfirmation {
        /// 原因（人类可读）。
        reasons: Vec<String>,
    },
    /// 被拒绝（清单非法、版本不兼容、独占冲突 …）。
    Rejected {
        /// 原因。
        reason: String,
    },
    /// 初始化崩溃被隔离。
    Quarantined,
    /// 加载失败。
    Failed {
        /// 原因。
        reason: String,
    },
}

/// 插件声明的界面入口。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginUi {
    /// `capability` 或 `none`。
    pub nav_slot: String,
    /// 页面模板。
    pub layout: Option<String>,
    /// 标签。
    pub label: Option<String>,
}

/// 一个插件槽位声明。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotInfo {
    /// 槽位。
    pub slot: String,
    /// 基数。
    pub cardinality: String,
}

/// `GET /api/v1/plugins` 的一项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginInfo {
    /// id。
    pub id: String,
    /// 名称。
    pub name: String,
    /// 版本。
    pub version: String,
    /// 形态。
    pub kind: String,
    /// 槽位。
    pub slots: Vec<SlotInfo>,
    /// 联合 SHA-256。
    pub sha256: Option<String>,
    /// 来源。
    pub source: String,
    /// 是否被用户启用。
    pub enabled: bool,
    /// 状态。
    #[serde(flatten)]
    pub state: PluginState,
    /// 界面入口。
    pub ui: Option<PluginUi>,
    /// 申请的能力（权限审批展示用）。
    pub capabilities: Value,
}

/// `POST /api/v1/plugins/{id}/confirm`：确认当前摘要（防止确认的不是用户看到的那一版）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfirmRequest {
    /// 用户在对话框里看到的联合 SHA-256。
    pub expected_sha256: String,
}

/// 新建凭据请求。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewKeyRequest {
    /// 备注。
    pub label: String,
    /// 绑定 Agent（仅 API Key）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// 允许的模型（仅 API Key）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
}

/// 新建凭据响应：明文只在这里出现一次。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewKeyResponse {
    /// id。
    pub id: String,
    /// 明文。
    pub secret: String,
}

/// 凭据概览（不含明文与哈希）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeySummary {
    /// id。
    pub id: String,
    /// 备注。
    pub label: String,
    /// 绑定 Agent。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// 创建时间。
    pub created_at: u64,
}

/// 向 KeyPool 添加一把 Key。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddPoolKeyRequest {
    /// 备注。
    pub label: String,
    /// 明文（经 TLS / 本机回环传输，落盘即加密）。
    pub secret: String,
    /// 权重。
    #[serde(default = "one")]
    pub weight: u32,
    /// 优先级。
    #[serde(default)]
    pub priority: u32,
}

fn one() -> u32 {
    1
}

/// KeyPool 里一把 Key 的实时状态（02-layout.md §4.1 `KeyPoolEditor`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoolKeyStatus {
    /// id。
    pub id: u64,
    /// 备注。
    pub label: String,
    /// 掩码（`sk-••••9f2a`）。
    pub masked: String,
    /// `healthy` / `cooldown` / `half_open` / `invalid`。
    pub health: String,
    /// 冷却剩余秒数。
    pub cooldown_secs: Option<u64>,
    /// 权重。
    pub weight: u32,
    /// 优先级。
    pub priority: u32,
}

/// 一个 KeyPool 的概览。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoolStatus {
    /// 插件。
    pub plugin: String,
    /// 池 id。
    pub pool: String,
    /// 策略。
    pub strategy: String,
    /// Key 状态。
    pub keys: Vec<PoolKeyStatus>,
}

/// 管理面事件（`/api/v1/events` SSE 的 `event:` 名与 JSON 载荷）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    /// 事件名：`config.changed`、`plugin.state_changed`、`plugin.index_refreshed`、`plugin.updates_checked`、
    /// `plugin.updated`、`plugin.rolled_back`、`keypool.changed`。
    pub event: String,
    /// 配置修订号。
    pub revision: u64,
    /// 载荷。
    #[serde(default)]
    pub data: Value,
}

/// 掩码展示一把 Key：保留前 4 后 4。
pub fn mask_secret(secret: &str) -> String {
    let chars: Vec<char> = secret.chars().collect();
    if chars.len() <= 8 {
        return "••••".into();
    }
    let head: String = chars[..4].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}••••{tail}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_state_wire_shape() {
        let info = PluginInfo {
            id: "mcp-hub".into(),
            name: "MCP Hub".into(),
            version: "0.1.0".into(),
            kind: "wasm".into(),
            slots: vec![SlotInfo {
                slot: "mcp".into(),
                cardinality: "exclusive".into(),
            }],
            sha256: None,
            source: "x".into(),
            enabled: true,
            state: PluginState::Active {
                instantiated: false,
            },
            ui: None,
            capabilities: Value::Null,
        };
        let v = serde_json::to_value(&info).expect("ser");
        assert_eq!(v["state"], "active");
        assert_eq!(v["instantiated"], false);
        let back: PluginInfo = serde_json::from_value(v).expect("de");
        assert_eq!(back, info);
    }

    #[test]
    fn masking() {
        assert_eq!(mask_secret("tvly-abcdef9f2a"), "tvly••••9f2a");
        assert_eq!(mask_secret("short"), "••••");
        assert_eq!(
            paths::plugin("mcp-hub", "confirm"),
            "/api/v1/plugins/mcp-hub/confirm"
        );
    }
}
