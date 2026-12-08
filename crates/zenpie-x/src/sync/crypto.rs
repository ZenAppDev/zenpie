//! 端到端加密凭据协议（`enc:sync:v1:`，13-cross-device-sync.md §4）。
//!
//! 100% 复用工作区纯 Rust 密码学原语（`hkdf`、`sha2`、`hmac`、`aes-gcm`、`subtle`、`getrandom`），
//! 与各设备本机 `MasterKey` 物理隔离，支持强字段 AAD 绑定与“未变零 Diff”幂等导出。

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine as _;
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use thiserror::Error;

use crate::atomic_write_restricted;

/// 密文前缀（13 规范 §4.2）。
pub const SYNC_ENVELOPE_PREFIX: &str = "enc:sync:v1:";
/// 恢复口令前缀（13 规范 §4.1）。
pub const SYNC_KEY_PREFIX: &str = "zp-sync-v1-";
/// `secrets/secrets.enc.json` 格式版本。
pub const SECRETS_ENVELOPE_SCHEMA_VERSION: u32 = 1;

const HKDF_SALT: &[u8] = b"zenpie-sync";
const ENC_KEY_INFO: &[u8] = b"enc:sync:v1";
const FP_KEY_INFO: &[u8] = b"fp:sync:v1";
const FP_MSG: &[u8] = b"zenpie-sync-v1";
const NONCE_LEN: usize = 12;

type HmacSha256 = Hmac<Sha256>;

/// 凭据加解密错误（严格 fail-closed）。
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum SyncCryptoError {
    /// 随机数生成失败。
    #[error("生成随机字节失败：{0}")]
    Random(String),
    /// 恢复口令格式不合法。
    #[error("SyncKey 恢复口令格式错误：{0}")]
    InvalidKey(String),
    /// 密钥指纹不匹配。
    #[error("SyncKey 指纹不匹配（远端要求 `{expected}`，当前为 `{actual}`）")]
    FingerprintMismatch {
        /// 远端 `manifest.json` 声明的指纹。
        expected: String,
        /// 当前 `SyncKey` 计算的指纹。
        actual: String,
    },
    /// 密文格式或认证失败（篡改、密钥错误或 AAD 条目路径不匹配）。
    #[error("密文 `{path}` 解密失败：{reason}")]
    Decrypt {
        /// 条目逻辑路径。
        path: String,
        /// 原因。
        reason: String,
    },
    /// 文件读写错误。
    #[error("读写 SyncKey 文件失败：{0}")]
    Io(String),
}

/// 独立 256 位跨设备同步主密钥（与本机 `MasterKey` 完全隔离）。
#[derive(Clone)]
pub struct SyncKey([u8; 32]);

impl fmt::Debug for SyncKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SyncKey")
            .field("fingerprint", &self.fingerprint())
            .finish()
    }
}

impl PartialEq for SyncKey {
    fn eq(&self, other: &Self) -> bool {
        self.0.ct_eq(&other.0).into()
    }
}

impl Eq for SyncKey {}

impl SyncKey {
    /// 生成一把全新的随机 256 位 `SyncKey`。
    pub fn generate() -> Result<Self, SyncCryptoError> {
        let mut raw = [0u8; 32];
        getrandom::fill(&mut raw).map_err(|e| SyncCryptoError::Random(e.to_string()))?;
        Ok(Self(raw))
    }

    /// 从 32 字节原始材料构造（测试用）。
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// 编码为一次性恢复口令 `zp-sync-v1-<base32>`（小写无填充 RFC 4648 base32）。
    pub fn to_recovery_phrase(&self) -> String {
        format!("{SYNC_KEY_PREFIX}{}", base32_encode(&self.0))
    }

    /// 解析恢复口令 `zp-sync-v1-<base32>`（忽略首尾空白与连字符分隔）。
    pub fn from_recovery_phrase(phrase: &str) -> Result<Self, SyncCryptoError> {
        let trimmed = phrase.trim();
        let rest = trimmed.strip_prefix(SYNC_KEY_PREFIX).ok_or_else(|| {
            SyncCryptoError::InvalidKey(format!("必须以 `{SYNC_KEY_PREFIX}` 开头"))
        })?;
        let cleaned: String = rest
            .chars()
            .filter(|c| !matches!(c, '-' | ' ' | '\t' | '\n' | '\r'))
            .collect();
        let bytes = base32_decode(&cleaned)?;
        let arr: [u8; 32] = bytes.try_into().map_err(|v: Vec<u8>| {
            SyncCryptoError::InvalidKey(format!("期望 32 字节密钥，实际 {} 字节", v.len()))
        })?;
        Ok(Self(arr))
    }

    /// 优先从 `ZENPIE_SYNC_KEY` 环境变量加载，其次从 `path`（`0600`）文件加载。
    pub fn load_from_env_or_file(path: &Path) -> Result<Option<Self>, SyncCryptoError> {
        if let Ok(env_val) = std::env::var("ZENPIE_SYNC_KEY")
            && !env_val.trim().is_empty()
        {
            return Self::from_recovery_phrase(&env_val).map(Some);
        }
        match std::fs::read_to_string(path) {
            Ok(text) if !text.trim().is_empty() => Self::from_recovery_phrase(&text).map(Some),
            Ok(_) => Ok(None),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(SyncCryptoError::Io(e.to_string())),
        }
    }

    /// 原子保存恢复口令到 `0600` 文件。
    pub fn save_to_file(&self, path: &Path) -> Result<(), SyncCryptoError> {
        let mut text = self.to_recovery_phrase();
        text.push('\n');
        atomic_write_restricted(path, text.as_bytes())
            .map_err(|e| SyncCryptoError::Io(e.to_string()))
    }

    fn derive_subkey(&self, info: &[u8]) -> [u8; 32] {
        let hk = Hkdf::<Sha256>::new(Some(HKDF_SALT), &self.0);
        let mut out = [0u8; 32];
        // 32 字节对于 HKDF-SHA256 永不超长
        let _ = hk.expand(info, &mut out);
        out
    }

    /// 计算不可逆密钥指纹：`hex(HMAC-SHA256(fp_key, "zenpie-sync-v1"))[0..16]`（13 规范 §4.1）。
    pub fn fingerprint(&self) -> String {
        let fp_key = self.derive_subkey(FP_KEY_INFO);
        let mut mac =
            <HmacSha256 as Mac>::new_from_slice(&fp_key).unwrap_or_else(|_| unreachable!());
        mac.update(FP_MSG);
        let tag = mac.finalize().into_bytes();
        let mut hex = String::with_capacity(16);
        for b in &tag[..8] {
            hex.push_str(&format!("{b:02x}"));
        }
        hex
    }

    /// 校验与远端 `manifest.json` 的 `sync_key_fingerprint` 是否一致。
    pub fn verify_fingerprint(&self, expected: &str) -> Result<(), SyncCryptoError> {
        let actual = self.fingerprint();
        if actual.as_bytes().ct_eq(expected.as_bytes()).into() {
            Ok(())
        } else {
            Err(SyncCryptoError::FingerprintMismatch {
                expected: expected.to_string(),
                actual,
            })
        }
    }

    /// 使用 `AAD = "enc:sync:v1|" + item_path` 与全新随机 96 位 nonce 加密单条凭据。
    pub fn seal_entry(&self, item_path: &str, plaintext: &[u8]) -> Result<String, SyncCryptoError> {
        let enc_key = self.derive_subkey(ENC_KEY_INFO);
        let cipher = Aes256Gcm::new_from_slice(&enc_key)
            .map_err(|e| SyncCryptoError::Random(e.to_string()))?;
        let mut nonce_bytes = [0u8; NONCE_LEN];
        getrandom::fill(&mut nonce_bytes).map_err(|e| SyncCryptoError::Random(e.to_string()))?;
        let aad = format!("enc:sync:v1|{item_path}");
        let ct = cipher
            .encrypt(
                Nonce::from_slice(&nonce_bytes),
                Payload {
                    msg: plaintext,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|e| SyncCryptoError::Random(e.to_string()))?;
        let mut blob = Vec::with_capacity(NONCE_LEN + ct.len());
        blob.extend_from_slice(&nonce_bytes);
        blob.extend_from_slice(&ct);
        let b64 = base64::engine::general_purpose::STANDARD.encode(blob);
        Ok(format!("{SYNC_ENVELOPE_PREFIX}{b64}"))
    }

    /// 解密单条凭据；校验前缀、长度、认证标签及 AAD 条目路径绑定。
    pub fn open_entry(&self, item_path: &str, sealed: &str) -> Result<Vec<u8>, SyncCryptoError> {
        let rest =
            sealed
                .strip_prefix(SYNC_ENVELOPE_PREFIX)
                .ok_or_else(|| SyncCryptoError::Decrypt {
                    path: item_path.to_string(),
                    reason: format!("缺少前缀 `{SYNC_ENVELOPE_PREFIX}`"),
                })?;
        let blob = base64::engine::general_purpose::STANDARD
            .decode(rest)
            .map_err(|e| SyncCryptoError::Decrypt {
                path: item_path.to_string(),
                reason: format!("base64 非法：{e}"),
            })?;
        if blob.len() < NONCE_LEN + 16 {
            return Err(SyncCryptoError::Decrypt {
                path: item_path.to_string(),
                reason: "密文长度不足".into(),
            });
        }
        let (nonce_bytes, ct) = blob.split_at(NONCE_LEN);
        let enc_key = self.derive_subkey(ENC_KEY_INFO);
        let cipher = Aes256Gcm::new_from_slice(&enc_key).map_err(|e| SyncCryptoError::Decrypt {
            path: item_path.to_string(),
            reason: e.to_string(),
        })?;
        let aad = format!("enc:sync:v1|{item_path}");
        cipher
            .decrypt(
                Nonce::from_slice(nonce_bytes),
                Payload {
                    msg: ct,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| SyncCryptoError::Decrypt {
                path: item_path.to_string(),
                reason: "密钥错误、密文被篡改或条目路径 AAD 不匹配".into(),
            })
    }

    /// 未变零 Diff 加密（13 规范 §4.2）：若仓库内已有同路径密文且常量时间比对明文未变化，
    /// 原样保留旧密文（0 行 Git Diff）；否则用新随机 nonce 重加密。
    pub fn seal_entry_idempotent(
        &self,
        item_path: &str,
        plaintext: &[u8],
        existing_sealed: Option<&str>,
    ) -> Result<String, SyncCryptoError> {
        if let Some(prev) = existing_sealed
            && let Ok(old_plain) = self.open_entry(item_path, prev)
            && old_plain.len() == plaintext.len()
            && bool::from(old_plain.as_slice().ct_eq(plaintext))
        {
            return Ok(prev.to_string());
        }
        self.seal_entry(item_path, plaintext)
    }
}

/// `secrets/secrets.enc.json` 规范信封结构（13 规范 §4.2）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretsEnvelope {
    /// 格式版本（固定 1）。
    pub schema_version: u32,
    /// 算法名（`aes-256-gcm`）。
    pub algorithm: String,
    /// 密钥派生算法（`hkdf-sha256`）。
    pub kdf: String,
    /// 按逻辑路径升序排列的密文条目。
    #[serde(default)]
    pub entries: BTreeMap<String, String>,
}

impl Default for SecretsEnvelope {
    fn default() -> Self {
        Self {
            schema_version: SECRETS_ENVELOPE_SCHEMA_VERSION,
            algorithm: "aes-256-gcm".into(),
            kdf: "hkdf-sha256".into(),
            entries: BTreeMap::new(),
        }
    }
}

impl SecretsEnvelope {
    /// 导出加密信封（对照已有信封实现未变条目零 Diff）。
    pub fn seal_map(
        key: &SyncKey,
        plains: &BTreeMap<String, String>,
        existing: Option<&SecretsEnvelope>,
    ) -> Result<Self, SyncCryptoError> {
        let mut entries = BTreeMap::new();
        for (path, secret) in plains {
            let prev = existing
                .and_then(|e| e.entries.get(path))
                .map(String::as_str);
            let sealed = key.seal_entry_idempotent(path, secret.as_bytes(), prev)?;
            entries.insert(path.clone(), sealed);
        }
        Ok(Self {
            entries,
            ..Self::default()
        })
    }

    /// 整体解密全部条目；任一条目失败则整份 fail-closed 返回错误。
    pub fn open_map(&self, key: &SyncKey) -> Result<BTreeMap<String, String>, SyncCryptoError> {
        if self.schema_version != SECRETS_ENVELOPE_SCHEMA_VERSION {
            return Err(SyncCryptoError::Decrypt {
                path: "secrets/secrets.enc.json".into(),
                reason: format!("不支持的信封版本 {}", self.schema_version),
            });
        }
        let mut out = BTreeMap::new();
        for (path, sealed) in &self.entries {
            let plain = key.open_entry(path, sealed)?;
            let text = String::from_utf8(plain).map_err(|_| SyncCryptoError::Decrypt {
                path: path.clone(),
                reason: "解密结果不是合法 UTF-8".into(),
            })?;
            out.insert(path.clone(), text);
        }
        Ok(out)
    }
}

const BASE32_ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";

fn base32_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity((bytes.len() * 8).div_ceil(5));
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;
    for &b in bytes {
        buf = (buf << 8) | u32::from(b);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(BASE32_ALPHABET[((buf >> bits) & 0x1f) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(BASE32_ALPHABET[((buf << (5 - bits)) & 0x1f) as usize] as char);
    }
    out
}

fn base32_decode(s: &str) -> Result<Vec<u8>, SyncCryptoError> {
    let mut out = Vec::with_capacity(s.len() * 5 / 8);
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;
    for ch in s.bytes() {
        let val = match ch.to_ascii_lowercase() {
            b'a'..=b'z' => ch.to_ascii_lowercase() - b'a',
            b'2'..=b'7' => ch - b'2' + 26,
            b'=' => continue,
            other => {
                return Err(SyncCryptoError::InvalidKey(format!(
                    "包含非法 base32 字符 `{}`",
                    other as char
                )));
            }
        };
        buf = (buf << 5) | u32::from(val);
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_phrase_fingerprint_aad_and_zero_diff() {
        let k1 = SyncKey::generate().expect("gen");
        let phrase = k1.to_recovery_phrase();
        assert!(phrase.starts_with(SYNC_KEY_PREFIX));
        let k2 = SyncKey::from_recovery_phrase(&phrase).expect("parse");
        assert_eq!(k1, k2);
        assert_eq!(k1.fingerprint().len(), 16);
        assert!(k2.verify_fingerprint(&k1.fingerprint()).is_ok());

        let wrong = SyncKey::generate().expect("wrong");
        assert!(matches!(
            wrong.verify_fingerprint(&k1.fingerprint()),
            Err(SyncCryptoError::FingerprintMismatch { .. })
        ));

        let mut plains = BTreeMap::new();
        plains.insert(
            "keypools/provider-std/openai/key-1".into(),
            "sk-live-abc".into(),
        );
        plains.insert("peers/cloud-hk/api_key".into(), "zpk_peer_999".into());

        let env1 = SecretsEnvelope::seal_map(&k1, &plains, None).expect("seal1");
        assert!(
            env1.entries["keypools/provider-std/openai/key-1"].starts_with(SYNC_ENVELOPE_PREFIX)
        );
        // 相同明文二次导出必须产生 0 Diff（完全相等密文）
        let env2 = SecretsEnvelope::seal_map(&k1, &plains, Some(&env1)).expect("seal2");
        assert_eq!(env1, env2, "未变凭据二次导出必须保留原密文实现 0 Diff");

        // 修改其中一条明文后仅该条重加密，另一条保持原密文
        let mut plains2 = plains.clone();
        plains2.insert("peers/cloud-hk/api_key".into(), "zpk_peer_new".into());
        let env3 = SecretsEnvelope::seal_map(&k1, &plains2, Some(&env2)).expect("seal3");
        assert_eq!(
            env3.entries["keypools/provider-std/openai/key-1"],
            env2.entries["keypools/provider-std/openai/key-1"]
        );
        assert_ne!(
            env3.entries["peers/cloud-hk/api_key"],
            env2.entries["peers/cloud-hk/api_key"]
        );

        // 正确密钥解密还原
        assert_eq!(env3.open_map(&k2).expect("open"), plains2);
        // 错误密钥 fail-closed
        assert!(env3.open_map(&wrong).is_err());

        // 置换条目路径（AAD 不匹配）必须 fail-closed
        let mut swapped = env1.clone();
        let a = swapped.entries["keypools/provider-std/openai/key-1"].clone();
        let b = swapped.entries["peers/cloud-hk/api_key"].clone();
        swapped
            .entries
            .insert("keypools/provider-std/openai/key-1".into(), b);
        swapped.entries.insert("peers/cloud-hk/api_key".into(), a);
        assert!(
            swapped.open_map(&k1).is_err(),
            "置换条目路径必须被 AAD 拦截"
        );
    }
}
