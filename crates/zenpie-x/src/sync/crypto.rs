use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use serde::{Deserialize, Serialize};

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
const BASE32_ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";

#[derive(Debug)]
#[non_exhaustive]
pub enum SyncCryptoError {
    Random(String),
    InvalidKey(String),
    FingerprintMismatch { expected: String, actual: String },
    Decrypt { path: String, reason: String },
    Io(String),
}

impl fmt::Display for SyncCryptoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Random(v0) => write!(f, "生成随机字节失败：{v0}"),
            Self::InvalidKey(v0) => write!(f, "SyncKey 恢复口令格式错误：{v0}"),
            Self::FingerprintMismatch { expected, actual } => write!(
                f,
                "SyncKey 指纹不匹配（远端要求 `{expected}`，当前为 `{actual}`）"
            ),
            Self::Decrypt { path, reason } => write!(f, "密文 `{path}` 解密失败：{reason}"),
            Self::Io(v0) => write!(f, "读写 SyncKey 文件失败：{v0}"),
        }
    }
}

impl std::error::Error for SyncCryptoError {}

fn decrypt_err(path: &str, reason: impl Into<String>) -> SyncCryptoError {
    SyncCryptoError::Decrypt {
        path: path.to_string(),
        reason: reason.into(),
    }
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
        let rest = phrase.trim().strip_prefix(SYNC_KEY_PREFIX).ok_or_else(|| {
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
        if let Ok(v) = std::env::var("ZENPIE_SYNC_KEY")
            && !v.trim().is_empty()
        {
            return Self::from_recovery_phrase(&v).map(Some);
        }
        match std::fs::read_to_string(path) {
            Ok(text) if !text.trim().is_empty() => Self::from_recovery_phrase(&text).map(Some),
            Ok(_) => Ok(None),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(SyncCryptoError::Io(e.to_string())),
        }
    }

    pub fn save_to_file(&self, path: &Path) -> Result<(), SyncCryptoError> {
        atomic_write_restricted(path, format!("{}\n", self.to_recovery_phrase()).as_bytes())
            .map_err(|e| SyncCryptoError::Io(e.to_string()))
    }

    fn derive_subkey(&self, info: &[u8]) -> [u8; 32] {
        hkdf_sha256_32(Some(HKDF_SALT), &self.0, info)
    }

    pub fn fingerprint(&self) -> String {
        hex_lower(&hmac_sha256(&self.derive_subkey(FP_KEY_INFO), FP_MSG)[..8])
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
        let mut nonce = [0u8; AES_GCM_NONCE_LEN];
        random_bytes(&mut nonce).map_err(|e| SyncCryptoError::Random(e.to_string()))?;
        let aad = format!("enc:sync:v1|{item_path}");
        let ct = aes_256_gcm_seal(
            &self.derive_subkey(ENC_KEY_INFO),
            &nonce,
            aad.as_bytes(),
            plaintext,
        );
        let blob = [nonce.as_slice(), ct.as_slice()].concat();
        Ok(format!(
            "{SYNC_ENVELOPE_PREFIX}{}",
            crate::base64::encode_standard(&blob)
        ))
    }

    pub fn open_entry(&self, item_path: &str, sealed: &str) -> Result<Vec<u8>, SyncCryptoError> {
        let rest = sealed
            .strip_prefix(SYNC_ENVELOPE_PREFIX)
            .ok_or_else(|| decrypt_err(item_path, format!("缺少前缀 `{SYNC_ENVELOPE_PREFIX}`")))?;
        let blob = crate::base64::decode_standard(rest)
            .map_err(|e| decrypt_err(item_path, format!("base64 非法：{e}")))?;
        if blob.len() < AES_GCM_NONCE_LEN + AES_GCM_TAG_LEN {
            return Err(decrypt_err(item_path, "密文长度不足"));
        }
        let (nonce_slice, ct) = blob.split_at(AES_GCM_NONCE_LEN);
        let mut nonce = [0u8; AES_GCM_NONCE_LEN];
        nonce.copy_from_slice(nonce_slice);
        let aad = format!("enc:sync:v1|{item_path}");
        aes_256_gcm_open(
            &self.derive_subkey(ENC_KEY_INFO),
            &nonce,
            aad.as_bytes(),
            ct,
        )
        .map_err(|_| decrypt_err(item_path, "密钥错误、密文被篡改或条目路径 AAD 不匹配"))
    }

    pub fn seal_entry_idempotent(
        &self,
        item_path: &str,
        plaintext: &[u8],
        existing_sealed: Option<&str>,
    ) -> Result<String, SyncCryptoError> {
        if let Some(prev) = existing_sealed
            && let Ok(old) = self.open_entry(item_path, prev)
            && old.len() == plaintext.len()
            && constant_time_eq(&old, plaintext)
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
            entries.insert(
                path.clone(),
                key.seal_entry_idempotent(path, secret.as_bytes(), prev)?,
            );
        }
        Ok(Self {
            entries,
            ..Self::default()
        })
    }

    pub fn open_map(&self, key: &SyncKey) -> Result<BTreeMap<String, String>, SyncCryptoError> {
        if self.schema_version != SECRETS_ENVELOPE_SCHEMA_VERSION {
            return Err(decrypt_err(
                "secrets/secrets.enc.json",
                format!("不支持的信封版本 {}", self.schema_version),
            ));
        }
        let mut out = BTreeMap::new();
        for (path, sealed) in &self.entries {
            let text = String::from_utf8(key.open_entry(path, sealed)?)
                .map_err(|_| decrypt_err(path, "解密结果不是合法 UTF-8"))?;
            out.insert(path.clone(), text);
        }
        Ok(out)
    }
}

fn base32_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity((bytes.len() * 8).div_ceil(5));
    let (mut buf, mut bits) = (0u32, 0u8);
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
    let (mut buf, mut bits) = (0u32, 0u8);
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
