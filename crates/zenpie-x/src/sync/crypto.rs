use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::atomic_write_restricted;
use crate::crypto::{
    AES_GCM_NONCE_LEN, AES_GCM_TAG_LEN, aes_256_gcm_open, aes_256_gcm_seal, constant_time_eq,
    hex_lower, hkdf_sha256_32, hmac_sha256, random_bytes,
};

pub const SYNC_ENVELOPE_PREFIX: &str = "enc:sync:v1:";
pub const SYNC_KEY_PREFIX: &str = "zp-sync-v1-";
pub const SECRETS_ENVELOPE_SCHEMA_VERSION: u32 = 1;

const HKDF_SALT: &[u8] = b"zenpie-sync";
const ENC_KEY_INFO: &[u8] = b"enc:sync:v1";
const FP_KEY_INFO: &[u8] = b"fp:sync:v1";
const FP_MSG: &[u8] = b"zenpie-sync-v1";
const NONCE_LEN: usize = AES_GCM_NONCE_LEN;

#[derive(Debug, Error)]
#[non_exhaustive]
pub enum SyncCryptoError {
    #[error("生成随机字节失败：{0}")]
    Random(String),
    #[error("SyncKey 恢复口令格式错误：{0}")]
    InvalidKey(String),
    #[error("SyncKey 指纹不匹配（远端要求 `{expected}`，当前为 `{actual}`）")]
    FingerprintMismatch { expected: String, actual: String },
    #[error("密文 `{path}` 解密失败：{reason}")]
    Decrypt { path: String, reason: String },
    #[error("读写 SyncKey 文件失败：{0}")]
    Io(String),
}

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
        constant_time_eq(&self.0, &other.0)
    }
}

impl Eq for SyncKey {}

impl SyncKey {
    pub fn generate() -> Result<Self, SyncCryptoError> {
        let mut raw = [0u8; 32];
        random_bytes(&mut raw).map_err(|e| SyncCryptoError::Random(e.to_string()))?;
        Ok(Self(raw))
    }

    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn to_recovery_phrase(&self) -> String {
        format!("{SYNC_KEY_PREFIX}{}", base32_encode(&self.0))
    }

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

    pub fn save_to_file(&self, path: &Path) -> Result<(), SyncCryptoError> {
        let mut text = self.to_recovery_phrase();
        text.push('\n');
        atomic_write_restricted(path, text.as_bytes())
            .map_err(|e| SyncCryptoError::Io(e.to_string()))
    }

    fn derive_subkey(&self, info: &[u8]) -> [u8; 32] {
        hkdf_sha256_32(Some(HKDF_SALT), &self.0, info)
    }

    pub fn fingerprint(&self) -> String {
        let fp_key = self.derive_subkey(FP_KEY_INFO);
        let tag = hmac_sha256(&fp_key, FP_MSG);
        hex_lower(&tag[..8])
    }

    pub fn verify_fingerprint(&self, expected: &str) -> Result<(), SyncCryptoError> {
        let actual = self.fingerprint();
        if constant_time_eq(actual.as_bytes(), expected.as_bytes()) {
            Ok(())
        } else {
            Err(SyncCryptoError::FingerprintMismatch {
                expected: expected.to_string(),
                actual,
            })
        }
    }

    pub fn seal_entry(&self, item_path: &str, plaintext: &[u8]) -> Result<String, SyncCryptoError> {
        let enc_key = self.derive_subkey(ENC_KEY_INFO);
        let mut nonce_bytes = [0u8; NONCE_LEN];
        random_bytes(&mut nonce_bytes).map_err(|e| SyncCryptoError::Random(e.to_string()))?;
        let aad = format!("enc:sync:v1|{item_path}");
        let ct = aes_256_gcm_seal(&enc_key, &nonce_bytes, aad.as_bytes(), plaintext);
        let mut blob = Vec::with_capacity(NONCE_LEN + ct.len());
        blob.extend_from_slice(&nonce_bytes);
        blob.extend_from_slice(&ct);
        let b64 = base64::engine::general_purpose::STANDARD.encode(blob);
        Ok(format!("{SYNC_ENVELOPE_PREFIX}{b64}"))
    }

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
        if blob.len() < NONCE_LEN + AES_GCM_TAG_LEN {
            return Err(SyncCryptoError::Decrypt {
                path: item_path.to_string(),
                reason: "密文长度不足".into(),
            });
        }
        let (nonce_slice, ct) = blob.split_at(NONCE_LEN);
        let mut nonce_bytes = [0u8; NONCE_LEN];
        nonce_bytes.copy_from_slice(nonce_slice);
        let enc_key = self.derive_subkey(ENC_KEY_INFO);
        let aad = format!("enc:sync:v1|{item_path}");
        aes_256_gcm_open(&enc_key, &nonce_bytes, aad.as_bytes(), ct).map_err(|_| {
            SyncCryptoError::Decrypt {
                path: item_path.to_string(),
                reason: "密钥错误、密文被篡改或条目路径 AAD 不匹配".into(),
            }
        })
    }

    pub fn seal_entry_idempotent(
        &self,
        item_path: &str,
        plaintext: &[u8],
        existing_sealed: Option<&str>,
    ) -> Result<String, SyncCryptoError> {
        if let Some(prev) = existing_sealed
            && let Ok(old_plain) = self.open_entry(item_path, prev)
            && old_plain.len() == plaintext.len()
            && constant_time_eq(&old_plain, plaintext)
        {
            return Ok(prev.to_string());
        }
        self.seal_entry(item_path, plaintext)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretsEnvelope {
    pub schema_version: u32,
    pub algorithm: String,
    pub kdf: String,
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
        let env2 = SecretsEnvelope::seal_map(&k1, &plains, Some(&env1)).expect("seal2");
        assert_eq!(env1, env2, "未变凭据二次导出必须保留原密文实现 0 Diff");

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

        assert_eq!(env3.open_map(&k2).expect("open"), plains2);
        assert!(env3.open_map(&wrong).is_err());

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

    #[test]
    fn enc_sync_v1_wire_format_vector_is_bit_compatible() {
        let key = SyncKey::from_bytes([0x7a; 32]);
        assert_eq!(key.fingerprint(), "fb050c39e0c7ae92");
        let vector = "enc:sync:v1:AQIDBAUGBwgJCgsMk14A8KJ2g3elCOeSzowEpnW8jv8iMwJ3z4QX+3ro+TMYtS0=";
        let plain = key
            .open_entry("keypools/provider-std/openai/key-1", vector)
            .expect("open wire vector");
        assert_eq!(plain, b"sk-live-sync-compat");
    }
}
