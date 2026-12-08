//! 网关持久化配置（`<data>/gateway.json`）。
//!
//! - 管理 Key（`X-Zenpie-Admin-Key`）与 API Key 只存 SHA-256，明文只在创建时返回一次；
//! - KeyPool 凭据以 `enc:v1:` 落盘，加载时整体解密到内存，任一失败整份配置加载失败（fail-closed）；
//! - 插件设置是不透明 JSON，按 `plugin_id → module_id` 存放，宿主只负责持久化与下发，
//!   能力中心三维矩阵（加载什么 / 给谁 / 静动态）就保存在独占总控插件的设置里。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::crypto::{CryptoError, MasterKey};
use crate::strategy::Strategy;

/// 当前配置格式版本。
pub const CONFIG_SCHEMA_VERSION: u32 = 1;

/// 配置读写失败。
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ConfigError {
    /// IO。
    #[error("读写 {path} 失败：{reason}")]
    Io {
        /// 路径。
        path: String,
        /// 原因。
        reason: String,
    },
    /// 格式错误。
    #[error("{path} 格式错误：{reason}")]
    Parse {
        /// 路径。
        path: String,
        /// 原因。
        reason: String,
    },
    /// 版本不支持。
    #[error("配置 schema_version {0} 不受支持")]
    Schema(u32),
    /// 凭据解密失败。
    #[error("凭据 {context} 无法解密：{source}")]
    Crypto {
        /// 字段上下文。
        context: String,
        /// 原因。
        #[source]
        source: CryptoError,
    },
}

/// 一把管理 Key（多设备组，可轮换）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminKeyRecord {
    /// 稳定 id。
    pub id: String,
    /// 备注（设备名）。
    pub label: String,
    /// SHA-256。
    pub sha256: String,
    /// 创建时间（Unix 秒）。
    pub created_at: u64,
}

/// 一把推理面 API Key：可绑定到某个 Agent，按 Agent 收窄模型与 MCP 工具（含 `web_search` / `fetch`）可见范围（§6）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiKeyRecord {
    /// 稳定 id。
    pub id: String,
    /// 备注。
    pub label: String,
    /// SHA-256。
    pub sha256: String,
    /// 绑定的 Agent id（如 `claude`）；`None` 表示全局默认身份。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// 允许的模型（空为不限）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
    /// 创建时间（Unix 秒）。
    pub created_at: u64,
}

/// KeyPool 里的一把 Key（落盘形态：明文已加密）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredKey {
    /// 池内稳定 id。
    pub id: u64,
    /// 备注。
    #[serde(default)]
    pub label: String,
    /// `enc:v1:` 密文。
    pub secret: String,
    /// 权重（round_robin / random）。
    #[serde(default = "one")]
    pub weight: u32,
    /// 优先级（failover，越小越优先）。
    #[serde(default)]
    pub priority: u32,
}

fn one() -> u32 {
    1
}

/// 一个 KeyPool 的配置。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PoolSpec {
    /// 调度策略。
    #[serde(default)]
    pub strategy: Strategy,
    /// Key 列表。
    #[serde(default)]
    pub keys: Vec<StoredKey>,
}

/// 出站网络设置。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct NetSettings {
    /// 显式代理。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<String>,
    /// 额外信任的根证书文件（PEM）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_roots: Vec<PathBuf>,
}

/// `gateway.json` 的全部内容。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayConfig {
    /// 格式版本。
    pub schema_version: u32,
    /// 管理 Key。
    #[serde(default)]
    pub admin_keys: Vec<AdminKeyRecord>,
    /// 推理面 API Key。
    #[serde(default)]
    pub api_keys: Vec<ApiKeyRecord>,
    /// 启用的插件 id。
    #[serde(default)]
    pub active_plugins: Vec<String>,
    /// 插件设置：`plugin_id → module_id → JSON`。
    #[serde(default)]
    pub plugin_settings: BTreeMap<String, BTreeMap<String, Value>>,
    /// KeyPool：`plugin_id → pool_id → 配置`。
    #[serde(default)]
    pub keypools: BTreeMap<String, BTreeMap<String, PoolSpec>>,
    /// 用户运行期为插件授权的额外主机：`plugin_id → [host]`（如自建 MCP 服务、OpenAI 兼容端点）。
    #[serde(default)]
    pub granted_hosts: BTreeMap<String, Vec<String>>,
    /// 出站网络。
    #[serde(default)]
    pub net: NetSettings,
}

impl Default for GatewayConfig {
    fn default() -> Self {
        Self {
            schema_version: CONFIG_SCHEMA_VERSION,
            admin_keys: Vec::new(),
            api_keys: Vec::new(),
            active_plugins: Vec::new(),
            plugin_settings: BTreeMap::new(),
            keypools: BTreeMap::new(),
            granted_hosts: BTreeMap::new(),
            net: NetSettings::default(),
        }
    }
}

/// KeyPool 凭据的加密上下文。
pub fn key_context(plugin_id: &str, pool_id: &str, key_id: u64) -> String {
    format!("keypools/{plugin_id}/{pool_id}/{key_id}")
}

/// 新增一把池 Key 的参数。
#[derive(Debug, Clone, Copy)]
pub struct NewPoolKey<'a> {
    /// 备注。
    pub label: &'a str,
    /// 明文。
    pub secret: &'a str,
    /// 权重。
    pub weight: u32,
    /// 优先级。
    pub priority: u32,
}

/// 解密后的一把 Key。
#[derive(Clone, PartialEq, Eq)]
pub struct PlainKey {
    /// 池内 id。
    pub id: u64,
    /// 备注。
    pub label: String,
    /// 明文。
    pub secret: String,
    /// 权重。
    pub weight: u32,
    /// 优先级。
    pub priority: u32,
}

impl std::fmt::Debug for PlainKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlainKey")
            .field("id", &self.id)
            .field("label", &self.label)
            .field("secret", &"••••")
            .finish()
    }
}

impl GatewayConfig {
    /// 读取；文件不存在时返回默认配置。所有 KeyPool 凭据会被试解密一遍（fail-closed）。
    pub fn load(path: &Path, key: &MasterKey) -> Result<Self, ConfigError> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => {
                return Err(ConfigError::Io {
                    path: path.display().to_string(),
                    reason: e.to_string(),
                });
            }
        };
        let cfg: Self = serde_json::from_str(&text).map_err(|e| ConfigError::Parse {
            path: path.display().to_string(),
            reason: e.to_string(),
        })?;
        if cfg.schema_version != CONFIG_SCHEMA_VERSION {
            return Err(ConfigError::Schema(cfg.schema_version));
        }
        cfg.decrypt_all(key)?;
        Ok(cfg)
    }

    /// 原子写回（`0600`）。
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        let io = |e: std::io::Error| ConfigError::Io {
            path: path.display().to_string(),
            reason: e.to_string(),
        };
        let text = serde_json::to_vec_pretty(self).map_err(|e| ConfigError::Parse {
            path: path.display().to_string(),
            reason: e.to_string(),
        })?;
        zenpie_x::atomic_write(path, &text).map_err(io)?;
        zenpie_x::dirs::restrict_file(path).map_err(io)
    }

    /// 解密某个池的全部 Key。
    pub fn pool_keys(
        &self,
        key: &MasterKey,
        plugin_id: &str,
        pool_id: &str,
    ) -> Result<Vec<PlainKey>, ConfigError> {
        let Some(pool) = self.keypools.get(plugin_id).and_then(|p| p.get(pool_id)) else {
            return Ok(Vec::new());
        };
        pool.keys
            .iter()
            .map(|k| {
                let context = key_context(plugin_id, pool_id, k.id);
                let secret =
                    key.open(&context, &k.secret)
                        .map_err(|source| ConfigError::Crypto {
                            context: context.clone(),
                            source,
                        })?;
                Ok(PlainKey {
                    id: k.id,
                    label: k.label.clone(),
                    secret: String::from_utf8_lossy(&secret).into_owned(),
                    weight: k.weight,
                    priority: k.priority,
                })
            })
            .collect()
    }

    fn decrypt_all(&self, key: &MasterKey) -> Result<(), ConfigError> {
        for (plugin, pools) in &self.keypools {
            for pool in pools.keys() {
                self.pool_keys(key, plugin, pool)?;
            }
        }
        Ok(())
    }

    /// 往池里加一把 Key（明文在这里加密），返回分配的 id。
    pub fn add_pool_key(
        &mut self,
        key: &MasterKey,
        plugin_id: &str,
        pool_id: &str,
        new: NewPoolKey<'_>,
    ) -> Result<u64, ConfigError> {
        let NewPoolKey {
            label,
            secret,
            weight,
            priority,
        } = new;
        let pool = self
            .keypools
            .entry(plugin_id.to_string())
            .or_default()
            .entry(pool_id.to_string())
            .or_default();
        let id = pool.keys.iter().map(|k| k.id).max().unwrap_or(0) + 1;
        let context = key_context(plugin_id, pool_id, id);
        let sealed = key
            .seal(&context, secret.as_bytes())
            .map_err(|source| ConfigError::Crypto { context, source })?;
        pool.keys.push(StoredKey {
            id,
            label: label.to_string(),
            secret: sealed,
            weight: weight.max(1),
            priority,
        });
        Ok(id)
    }

    /// 某个插件某个模块的设置（没有时为空对象）。
    pub fn settings(&self, plugin_id: &str, module_id: &str) -> Value {
        self.plugin_settings
            .get(plugin_id)
            .and_then(|m| m.get(module_id))
            .cloned()
            .unwrap_or_else(|| Value::Object(Default::default()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_fail_closed_on_wrong_key() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("gateway.json");
        let key = MasterKey::generate().expect("key");
        let mut cfg = GatewayConfig::default();
        let id = cfg
            .add_pool_key(
                &key,
                "provider-std",
                "openai",
                NewPoolKey {
                    label: "main",
                    secret: "sk-live-1",
                    weight: 1,
                    priority: 0,
                },
            )
            .expect("add");
        cfg.save(&path).expect("save");
        let raw = std::fs::read_to_string(&path).expect("read");
        assert!(
            !raw.contains("sk-live-1") && raw.contains("enc:v1:"),
            "明文不得落盘"
        );

        let loaded = GatewayConfig::load(&path, &key).expect("load");
        let keys = loaded
            .pool_keys(&key, "provider-std", "openai")
            .expect("keys");
        assert_eq!(keys[0].id, id);
        assert_eq!(keys[0].secret, "sk-live-1");
        assert!(!format!("{keys:?}").contains("sk-live-1"), "Debug 必须打码");

        let wrong = MasterKey::generate().expect("key");
        assert!(matches!(
            GatewayConfig::load(&path, &wrong),
            Err(ConfigError::Crypto { .. })
        ));
        std::fs::write(&path, "{not json").expect("write");
        assert!(matches!(
            GatewayConfig::load(&path, &key),
            Err(ConfigError::Parse { .. })
        ));
        assert_eq!(
            GatewayConfig::load(&dir.path().join("missing.json"), &key).expect("default"),
            GatewayConfig::default()
        );
    }
}
