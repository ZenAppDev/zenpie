//! 纯 Rust 凭证加密 `enc:v1:`（01-architecture.md §6）。
//!
//! - 格式：`enc:v1:<base64(nonce[12] ‖ AES-256-GCM 密文+tag)>`；
//! - 数据密钥：`HKDF-SHA256(master_key, salt = "zenpie", info = "enc:v1")`；
//! - AAD：调用方给出的上下文（字段路径，例如 `keypools/provider-std/openai/3`），
//!   把密文绑定到它所在的位置，换个字段解密直接失败；
//! - 主密钥：`ZENPIE_MASTER_KEY`（64 位十六进制或标准 Base64 的 32 字节）优先，其次 `<data>/master.key`（`0600`）。
//!   读不到、格式不对、解密失败一律报错，调用方必须拒绝启动（fail-closed）。
//!
//! M1 先用密钥文件；macOS Keychain / Windows DPAPI / Secret Service 接入随桌面端安装流程推进
//! （见 PR 决策清单）。

use std::fmt;
use std::path::Path;

use base64::Engine as _;
use subtle::ConstantTimeEq;
use thiserror::Error;
use zenpie_x::crypto::{
    AES_GCM_NONCE_LEN, AES_GCM_TAG_LEN, aes_256_gcm_open, aes_256_gcm_seal, hex_lower,
    hkdf_sha256_32, random_bytes, sha256_hex,
};

/// 密文前缀。
pub const PREFIX: &str = "enc:v1:";

/// 加解密与主密钥错误。
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum CryptoError {
    /// 主密钥缺失（未设置环境变量且密钥文件不存在，又不允许创建）。
    #[error("主密钥缺失：请设置 ZENPIE_MASTER_KEY 或提供 {0}")]
    MissingMasterKey(String),
    /// 主密钥格式错误。
    #[error("主密钥格式错误：{0}")]
    InvalidMasterKey(String),
    /// 读写主密钥文件失败。
    #[error("主密钥文件 IO 失败：{0}")]
    Io(String),
    /// 不是 `enc:v1:` 密文。
    #[error("不是 enc:v1 密文")]
    NotEncrypted,
    /// 解密失败（主密钥不对、密文被篡改或上下文不匹配）。
    #[error("解密失败：主密钥不匹配、密文损坏或字段上下文不一致")]
    Decrypt,
}

/// 32 字节主密钥。`Debug` 不输出内容。
#[derive(Clone)]
pub struct MasterKey([u8; 32]);

impl fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MasterKey(••••)")
    }
}

fn parse_key(text: &str) -> Result<[u8; 32], CryptoError> {
    let t = text.trim();
    let bytes = if t.len() == 64 && t.bytes().all(|b| b.is_ascii_hexdigit()) {
        (0..32)
            .map(|i| u8::from_str_radix(&t[i * 2..i * 2 + 2], 16))
            .collect::<Result<Vec<u8>, _>>()
            .map_err(|e| CryptoError::InvalidMasterKey(e.to_string()))?
    } else {
        base64::engine::general_purpose::STANDARD
            .decode(t)
            .map_err(|_| {
                CryptoError::InvalidMasterKey("既不是 64 位十六进制也不是 Base64".into())
            })?
    };
    bytes
        .try_into()
        .map_err(|_| CryptoError::InvalidMasterKey("长度必须是 32 字节".into()))
}

impl MasterKey {
    /// 从原始字节构造。
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// 随机生成。
    pub fn generate() -> Result<Self, CryptoError> {
        let mut k = [0u8; 32];
        random_bytes(&mut k).map_err(|e| CryptoError::Io(e.to_string()))?;
        Ok(Self(k))
    }

    /// 十六进制形式（写入密钥文件用）。
    pub fn to_hex(&self) -> String {
        hex_lower(&self.0)
    }

    /// 按优先级加载：`ZENPIE_MASTER_KEY` → `key_file`；`create` 为真且两者都没有时生成新密钥并以 `0600` 落盘。
    pub fn load(key_file: &Path, create: bool) -> Result<Self, CryptoError> {
        if let Ok(env) = std::env::var("ZENPIE_MASTER_KEY")
            && !env.trim().is_empty()
        {
            return parse_key(&env).map(Self);
        }
        match std::fs::read_to_string(key_file) {
            Ok(text) => parse_key(&text).map(Self),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && create => {
                let key = Self::generate()?;
                zenpie_x::atomic_write(key_file, format!("{}\n", key.to_hex()).as_bytes())
                    .and_then(|()| zenpie_x::dirs::restrict_file(key_file))
                    .map_err(|e| CryptoError::Io(e.to_string()))?;
                Ok(key)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(
                CryptoError::MissingMasterKey(key_file.display().to_string()),
            ),
            Err(e) => Err(CryptoError::Io(e.to_string())),
        }
    }

    fn derived_key(&self) -> [u8; 32] {
        hkdf_sha256_32(Some(b"zenpie"), &self.0, b"enc:v1")
    }

    /// 加密为 `enc:v1:`。
    pub fn seal(&self, context: &str, plaintext: &[u8]) -> Result<String, CryptoError> {
        let mut nonce = [0u8; AES_GCM_NONCE_LEN];
        random_bytes(&mut nonce).map_err(|e| CryptoError::Io(e.to_string()))?;
        let dk = self.derived_key();
        let ct = aes_256_gcm_seal(&dk, &nonce, context.as_bytes(), plaintext);
        let mut blob = Vec::with_capacity(AES_GCM_NONCE_LEN + ct.len());
        blob.extend_from_slice(&nonce);
        blob.extend_from_slice(&ct);
        Ok(format!(
            "{PREFIX}{}",
            base64::engine::general_purpose::STANDARD.encode(blob)
        ))
    }

    /// 解密 `enc:v1:`。
    pub fn open(&self, context: &str, sealed: &str) -> Result<Vec<u8>, CryptoError> {
        let body = sealed
            .strip_prefix(PREFIX)
            .ok_or(CryptoError::NotEncrypted)?;
        let blob = base64::engine::general_purpose::STANDARD
            .decode(body)
            .map_err(|_| CryptoError::Decrypt)?;
        if blob.len() < AES_GCM_NONCE_LEN + AES_GCM_TAG_LEN {
            return Err(CryptoError::Decrypt);
        }
        let (nonce_slice, ct) = blob.split_at(AES_GCM_NONCE_LEN);
        let mut nonce = [0u8; AES_GCM_NONCE_LEN];
        nonce.copy_from_slice(nonce_slice);
        let dk = self.derived_key();
        aes_256_gcm_open(&dk, &nonce, context.as_bytes(), ct).map_err(|_| CryptoError::Decrypt)
    }
}

/// 凭据哈希（API Key / 管理 Key 只存哈希）：小写十六进制 SHA-256。
pub fn hash_secret(secret: &str) -> String {
    sha256_hex(secret.as_bytes())
}

/// 常量时间比较凭据与已存哈希。
pub fn verify_secret(secret: &str, stored_hash: &str) -> bool {
    let actual = hash_secret(secret);
    actual.as_bytes().ct_eq(stored_hash.as_bytes()).into()
}

/// 生成一个新凭据：`<prefix>_<43 位 Base64url>`（256 位随机）。
pub fn generate_secret(prefix: &str) -> Result<String, CryptoError> {
    let mut b = [0u8; 32];
    random_bytes(&mut b).map_err(|e| CryptoError::Io(e.to_string()))?;
    Ok(format!(
        "{prefix}_{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seal_open_roundtrip_and_context_binding() {
        let k = MasterKey::generate().expect("key");
        let s = k.seal("keypools/a/1", b"sk-secret").expect("seal");
        assert!(s.starts_with(PREFIX));
        assert_eq!(k.open("keypools/a/1", &s).expect("open"), b"sk-secret");
        assert!(
            matches!(k.open("keypools/a/2", &s), Err(CryptoError::Decrypt)),
            "换字段必须失败"
        );
        let other = MasterKey::generate().expect("key");
        assert!(matches!(
            other.open("keypools/a/1", &s),
            Err(CryptoError::Decrypt)
        ));
        let mut tampered = s.clone();
        tampered.pop();
        tampered.push('A');
        assert!(k.open("keypools/a/1", &tampered).is_err());
        assert!(matches!(
            k.open("x", "plain"),
            Err(CryptoError::NotEncrypted)
        ));
    }

    #[test]
    fn master_key_file_lifecycle_is_fail_closed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("master.key");
        assert!(matches!(
            MasterKey::load(&path, false),
            Err(CryptoError::MissingMasterKey(_))
        ));
        let created = MasterKey::load(&path, true).expect("create");
        let loaded = MasterKey::load(&path, false).expect("load");
        assert_eq!(created.to_hex(), loaded.to_hex());
        std::fs::write(&path, "garbage").expect("write");
        assert!(
            matches!(
                MasterKey::load(&path, true),
                Err(CryptoError::InvalidMasterKey(_))
            ),
            "损坏不得重建"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let p = dir.path().join("k2");
            MasterKey::load(&p, true).expect("create");
            assert_eq!(
                std::fs::metadata(&p).expect("meta").permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn secret_hash_verify() {
        let s = generate_secret("zp").expect("gen");
        assert!(s.starts_with("zp_") && s.len() > 40);
        let h = hash_secret(&s);
        assert!(verify_secret(&s, &h));
        assert!(!verify_secret("zp_wrong", &h));
    }

    #[test]
    fn enc_v1_wire_format_vector_is_bit_compatible() {
        let key = MasterKey::from_bytes([0x42; 32]);
        let vector = "enc:v1:AQIDBAUGBwgJCgsME2kulX3CiBb/tywxDsy0gQ5Us01N4xDLt8CQnwgGsm9V2KA=";
        let plain = key
            .open("keypools/provider-std/openai/1", vector)
            .expect("open wire vector");
        assert_eq!(plain, b"sk-live-wire-compat");
    }
}
