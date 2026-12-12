//! 专用浏览器扩展凭据（`zpb_...`）：按插件隔离的 `MasterKey` 加密持久化、常量时间校验与密钥轮换。
//!
//! - 凭据落盘于 `<data>/browser-keys.json`（Unix `0600` 原子写），磁盘绝不保存明文 `zpb_...`；
//! - 每把密钥均归属指定 `plugin_id`（旧版无 `plugin_id` 记录自动迁移归属 `tools-browser`），
//!   以 `MasterKey::seal("browser_keys/<plugin_id>/<id>", secret)` 绑定上下文 AAD 加密，
//!   并保存小写十六进制 SHA-256 供 WS 首帧常量时间验证；
//! - `status` 与 `Debug` 绝不输出任何明文凭据、密文或哈希。

use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zenpie_core::crypto::{MasterKey, generate_secret, hash_secret};
use zenpie_x::crypto::constant_time_eq;

use crate::gateway::GatewayError;

/// 默认官方浏览器插件 ID（用于旧版未记录 `plugin_id` 的密钥记录迁移）。
pub(crate) const DEFAULT_BROWSER_PLUGIN_ID: &str = "tools-browser";

const BROWSER_KEYS_FILE: &str = "browser-keys.json";
const BROWSER_KEY_PREFIX: &str = "zpb";
const BROWSER_KEY_ID_PREFIX: &str = "bkey";
const SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Serialize)]
struct BrowserKeyRecord {
    id: String,
    plugin_id: String,
    label: String,
    own: bool,
    sha256: String,
    secret_enc: String,
    created_at: u64,
    #[serde(skip_serializing)]
    legacy_aad: bool,
}

#[derive(Deserialize)]
struct RawBrowserKeyRecord {
    id: String,
    #[serde(default)]
    plugin_id: Option<String>,
    label: String,
    own: bool,
    sha256: String,
    secret_enc: String,
    created_at: u64,
}

impl fmt::Debug for BrowserKeyRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrowserKeyRecord")
            .field("id", &self.id)
            .field("plugin_id", &self.plugin_id)
            .field("label", &self.label)
            .field("own", &self.own)
            .field("created_at", &self.created_at)
            .finish_non_exhaustive()
    }
}

#[derive(Serialize)]
struct BrowserKeysFileOut<'a> {
    schema_version: u32,
    keys: &'a [BrowserKeyRecord],
}

#[derive(Deserialize)]
struct BrowserKeysFileIn {
    schema_version: u32,
    #[serde(default)]
    keys: Vec<RawBrowserKeyRecord>,
}

/// 仅用于向 `zenpie-config.js` 注入配置的临时明文凭据载体；`Debug` 脱敏。
#[derive(Clone)]
pub(crate) struct BrowserKeyMaterial {
    pub(crate) key_id: String,
    pub(crate) secret: String,
    pub(crate) rotated: bool,
}

impl fmt::Debug for BrowserKeyMaterial {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrowserKeyMaterial")
            .field("key_id", &self.key_id)
            .field("secret", &"zpb_••••")
            .field("rotated", &self.rotated)
            .finish()
    }
}

/// 面向管理面与插件 `status` 的非敏感密钥摘要（绝不含明文、密文或哈希）。
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub(crate) struct BrowserKeySummary {
    pub(crate) has_key: bool,
    pub(crate) key_id: Option<String>,
    pub(crate) created_at: Option<u64>,
}

/// 首帧认证通过后的浏览器密钥身份（包含归属插件 ID）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VerifiedBrowserKey {
    pub(crate) key_id: String,
    pub(crate) plugin_id: String,
    pub(crate) own: bool,
}

/// 按插件隔离的专用浏览器密钥存储。
pub(crate) struct BrowserKeyStore {
    path: PathBuf,
    master_key: MasterKey,
    keys: Vec<BrowserKeyRecord>,
}

impl fmt::Debug for BrowserKeyStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrowserKeyStore")
            .field("path", &self.path)
            .field("key_count", &self.keys.len())
            .finish()
    }
}

fn scoped_aad_context(plugin_id: &str, key_id: &str) -> String {
    format!("browser_keys/{plugin_id}/{key_id}")
}

fn legacy_aad_context(key_id: &str) -> String {
    format!("browser_keys/{key_id}")
}

fn open_record_secret(
    master_key: &MasterKey,
    plugin_id: &str,
    key_id: &str,
    secret_enc: &str,
    allow_legacy_aad: bool,
) -> Result<(String, bool), GatewayError> {
    let scoped_ctx = scoped_aad_context(plugin_id, key_id);
    let (plain, used_legacy) = match master_key.open(&scoped_ctx, secret_enc) {
        Ok(p) => (p, false),
        Err(scoped_err) if allow_legacy_aad => {
            let legacy_ctx = legacy_aad_context(key_id);
            match master_key.open(&legacy_ctx, secret_enc) {
                Ok(p) => (p, true),
                Err(_) => {
                    return Err(GatewayError::Config(format!(
                        "解密浏览器密钥 {key_id} 失败：{scoped_err}"
                    )));
                }
            }
        }
        Err(e) => {
            return Err(GatewayError::Config(format!(
                "解密浏览器密钥 {key_id} 失败：{e}"
            )));
        }
    };
    let secret = String::from_utf8(plain)
        .map_err(|_| GatewayError::Config(format!("浏览器密钥 {key_id} 明文不是合法 UTF-8")))?;
    if !secret.starts_with(&format!("{BROWSER_KEY_PREFIX}_")) {
        return Err(GatewayError::Config(format!(
            "浏览器密钥 {key_id} 前缀无效"
        )));
    }
    Ok((secret, used_legacy))
}

fn new_key_id() -> Result<String, GatewayError> {
    let raw = generate_secret(BROWSER_KEY_ID_PREFIX)
        .map_err(|e| GatewayError::Config(format!("生成浏览器密钥 ID 失败：{e}")))?;
    Ok(raw
        .chars()
        .take(BROWSER_KEY_ID_PREFIX.len() + 1 + 10)
        .collect())
}

impl BrowserKeyStore {
    /// 从 `<data>/browser-keys.json` 加载并校验全部加密凭据（文件不存在时为空；损坏或主密钥不匹配时 fail-closed）。
    ///
    /// 旧版缺少 `plugin_id` 的记录自动迁移为 `tools-browser` 并兼容其旧 AAD。
    pub(crate) fn load(data_dir: &Path, master_key: MasterKey) -> Result<Self, GatewayError> {
        let path = data_dir.join(BROWSER_KEYS_FILE);
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self {
                    path,
                    master_key,
                    keys: Vec::new(),
                });
            }
            Err(e) => {
                return Err(GatewayError::Config(format!(
                    "读取浏览器密钥文件 {} 失败：{e}",
                    path.display()
                )));
            }
        };
        let file: BrowserKeysFileIn = serde_json::from_slice(&bytes).map_err(|e| {
            GatewayError::Config(format!("解析浏览器密钥文件 {} 失败：{e}", path.display()))
        })?;
        if file.schema_version != SCHEMA_VERSION {
            return Err(GatewayError::Config(format!(
                "浏览器密钥文件 {} 的 schema_version 不受支持：{}",
                path.display(),
                file.schema_version
            )));
        }

        let mut loaded = Vec::with_capacity(file.keys.len());
        for raw in file.keys {
            if raw.id.is_empty() {
                return Err(GatewayError::Config("浏览器密钥文件包含空 key_id".into()));
            }
            let (plugin_id, allow_legacy) = match raw.plugin_id {
                None => (DEFAULT_BROWSER_PLUGIN_ID.to_string(), true),
                Some(pid) => {
                    let trimmed = pid.trim();
                    if trimmed.is_empty() {
                        return Err(GatewayError::Config(format!(
                            "浏览器密钥 {} 的 plugin_id 不能为空",
                            raw.id
                        )));
                    }
                    let allow = trimmed == DEFAULT_BROWSER_PLUGIN_ID;
                    (trimmed.to_string(), allow)
                }
            };
            let (secret, used_legacy) = open_record_secret(
                &master_key,
                &plugin_id,
                &raw.id,
                &raw.secret_enc,
                allow_legacy,
            )?;
            let actual_hash = hash_secret(&secret);
            if !constant_time_eq(actual_hash.as_bytes(), raw.sha256.as_bytes()) {
                return Err(GatewayError::Config(format!(
                    "浏览器密钥 {} 完整性校验失败",
                    raw.id
                )));
            }
            loaded.push(BrowserKeyRecord {
                id: raw.id,
                plugin_id,
                label: raw.label,
                own: raw.own,
                sha256: raw.sha256,
                secret_enc: raw.secret_enc,
                created_at: raw.created_at,
                legacy_aad: used_legacy,
            });
        }
        Ok(Self {
            path,
            master_key,
            keys: loaded,
        })
    }

    /// 返回指定插件（或管理面全局视图）的非敏感密钥摘要（绝不含任何 secret / hash / ciphertext）。
    pub(crate) fn summary(&self, plugin_id: Option<&str>) -> BrowserKeySummary {
        let rec = match plugin_id {
            Some(pid) => self
                .keys
                .iter()
                .find(|k| k.plugin_id == pid && k.own)
                .or_else(|| self.keys.iter().find(|k| k.plugin_id == pid)),
            None => self
                .keys
                .iter()
                .find(|k| k.plugin_id == DEFAULT_BROWSER_PLUGIN_ID && k.own)
                .or_else(|| self.keys.iter().find(|k| k.own))
                .or_else(|| self.keys.first()),
        };
        match rec {
            Some(k) => BrowserKeySummary {
                has_key: true,
                key_id: Some(k.id.clone()),
                created_at: Some(k.created_at),
            },
            None => BrowserKeySummary {
                has_key: false,
                key_id: None,
                created_at: None,
            },
        }
    }

    /// 获取或生成指定插件的专用 `own` Browser Key；`rotate = true` 时仅吊销该插件旧 `own` 密钥并原子落盘新密钥。
    ///
    /// 返回 `(material, revoked_key_ids)`；调用方应对 `revoked_key_ids` 立即断开已有连接。
    pub(crate) fn ensure_own_key(
        &mut self,
        plugin_id: &str,
        rotate: bool,
    ) -> Result<(BrowserKeyMaterial, Vec<String>), GatewayError> {
        let pid = plugin_id.trim();
        if pid.is_empty() {
            return Err(GatewayError::Invalid("plugin_id 不能为空".into()));
        }
        if !rotate && let Some(rec) = self.keys.iter().find(|k| k.plugin_id == pid && k.own) {
            let (secret, _) = open_record_secret(
                &self.master_key,
                &rec.plugin_id,
                &rec.id,
                &rec.secret_enc,
                rec.legacy_aad,
            )?;
            return Ok((
                BrowserKeyMaterial {
                    key_id: rec.id.clone(),
                    secret,
                    rotated: false,
                },
                Vec::new(),
            ));
        }

        let revoked_ids: Vec<String> = self
            .keys
            .iter()
            .filter(|k| k.plugin_id == pid && k.own)
            .map(|k| k.id.clone())
            .collect();
        let id = new_key_id()?;
        let secret = generate_secret(BROWSER_KEY_PREFIX)
            .map_err(|e| GatewayError::Config(format!("生成浏览器密钥失败：{e}")))?;
        let sha256 = hash_secret(&secret);
        let secret_enc = self
            .master_key
            .seal(&scoped_aad_context(pid, &id), secret.as_bytes())
            .map_err(|e| GatewayError::Config(format!("加密浏览器密钥失败：{e}")))?;
        let record = BrowserKeyRecord {
            id: id.clone(),
            plugin_id: pid.to_string(),
            label: "own".into(),
            own: true,
            sha256,
            secret_enc,
            created_at: zenpie_x::now_unix_secs(),
            legacy_aad: false,
        };

        let mut next_keys: Vec<BrowserKeyRecord> = self
            .keys
            .iter()
            .filter(|k| !(k.plugin_id == pid && k.own))
            .cloned()
            .collect();
        next_keys.push(record);
        self.save_keys(&next_keys)?;
        self.keys = next_keys;

        let was_rotated = rotate && !revoked_ids.is_empty();
        Ok((
            BrowserKeyMaterial {
                key_id: id,
                secret,
                rotated: was_rotated,
            },
            revoked_ids,
        ))
    }

    /// 常量时间校验 `(key_id, presented_secret)`；全表遍历不短路，返回包含归属 `plugin_id` 的身份。
    pub(crate) fn verify(
        &self,
        key_id: &str,
        presented_secret: &str,
    ) -> Option<VerifiedBrowserKey> {
        let valid_shape =
            !key_id.is_empty() && presented_secret.starts_with(&format!("{BROWSER_KEY_PREFIX}_"));
        let presented_hash = hash_secret(presented_secret);
        let mut matched: Option<VerifiedBrowserKey> = None;
        for rec in &self.keys {
            let id_ok = constant_time_eq(rec.id.as_bytes(), key_id.as_bytes());
            let hash_ok = constant_time_eq(presented_hash.as_bytes(), rec.sha256.as_bytes());
            if valid_shape && id_ok && hash_ok {
                matched = Some(VerifiedBrowserKey {
                    key_id: rec.id.clone(),
                    plugin_id: rec.plugin_id.clone(),
                    own: rec.own,
                });
            }
        }
        matched
    }

    fn save_keys(&self, keys: &[BrowserKeyRecord]) -> Result<(), GatewayError> {
        let payload = BrowserKeysFileOut {
            schema_version: SCHEMA_VERSION,
            keys,
        };
        let bytes = serde_json::to_vec_pretty(&payload)
            .map_err(|e| GatewayError::Config(format!("序列化浏览器密钥失败：{e}")))?;
        zenpie_x::atomic_write_restricted(&self.path, &bytes).map_err(|e| {
            GatewayError::Config(format!(
                "写入浏览器密钥文件 {} 失败：{e}",
                self.path.display()
            ))
        })
    }
}
