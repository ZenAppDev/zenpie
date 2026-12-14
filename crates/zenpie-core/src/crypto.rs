//! 纯 Rust 凭证加密 `enc:v1:`（01-architecture.md 的「安全边界」一节）。
//!
//! - 格式：`enc:v1:<base64(nonce[12] ‖ AES-256-GCM 密文+tag)>`；
//! - 数据密钥：`HKDF-SHA256(master_key, salt = "zenpie", info = "enc:v1")`；
//! - AAD：调用方给出的上下文（字段路径，例如 `keypools/provider-std/openai/3`），
//!   把密文绑定到它所在的位置，换个字段解密直接失败；
//! - 主密钥：`ZENPIE_MASTER_KEY`（64 位十六进制或标准 Base64 的 32 字节）优先，其次 `<data>/master.key`（`0600`）。
//!   读不到、格式不对、解密失败一律报错，调用方必须拒绝启动（fail-closed）；
//! - 密码学原语与 `enc:v1:` 编解码统一委托 [`zenpie_x::crypto`]（零 C 编译依赖）。

use std::fmt;
use std::path::Path;

use thiserror::Error;
use zenpie_x::crypto::{
    CryptoPrimitiveError, MASTER_KEY_PREFIX, constant_time_eq, generate_prefixed_secret, hex_lower,
    load_master_key_bytes_if_present, load_or_create_master_key_bytes, open_enc_v1, random_bytes,
    seal_enc_v1, sha256_hex,
};

/// 密文前缀。
pub const PREFIX: &str = MASTER_KEY_PREFIX;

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

fn map_primitive_err(err: CryptoPrimitiveError) -> CryptoError {
    match err {
        CryptoPrimitiveError::InvalidMasterKey(m) => CryptoError::InvalidMasterKey(m),
        CryptoPrimitiveError::Decrypt => CryptoError::Decrypt,
        other => CryptoError::Io(other.to_string()),
    }
}

impl MasterKey {
    /// 从原始字节构造。
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// 随机生成。
    pub fn generate() -> Result<Self, CryptoError> {
        let mut k = [0u8; 32];
        random_bytes(&mut k).map_err(map_primitive_err)?;
        Ok(Self(k))
    }

    /// 十六进制形式（写入密钥文件用）。
    pub fn to_hex(&self) -> String {
        hex_lower(&self.0)
    }

    /// 按优先级加载：`ZENPIE_MASTER_KEY` → `key_file`；`create` 为真且两者都没有时生成新密钥并以 `0600` 落盘。
    pub fn load(key_file: &Path, create: bool) -> Result<Self, CryptoError> {
        if create {
            load_or_create_master_key_bytes(key_file)
                .map(Self)
                .map_err(map_primitive_err)
        } else {
            match load_master_key_bytes_if_present(key_file).map_err(map_primitive_err)? {
                Some(bytes) => Ok(Self(bytes)),
                None => Err(CryptoError::MissingMasterKey(
                    key_file.display().to_string(),
                )),
            }
        }
    }

    /// 加密为 `enc:v1:`。
    pub fn seal(&self, context: &str, plaintext: &[u8]) -> Result<String, CryptoError> {
        seal_enc_v1(&self.0, context, plaintext).map_err(map_primitive_err)
    }

    /// 解密 `enc:v1:`。
    pub fn open(&self, context: &str, sealed: &str) -> Result<Vec<u8>, CryptoError> {
        if !sealed.starts_with(PREFIX) {
            return Err(CryptoError::NotEncrypted);
        }
        open_enc_v1(&self.0, context, sealed).map_err(|_| CryptoError::Decrypt)
    }
}

/// 凭据哈希（API Key / 管理 Key 只存哈希）：小写十六进制 SHA-256。
pub fn hash_secret(secret: &str) -> String {
    sha256_hex(secret.as_bytes())
}

/// 常量时间比较预计算的凭据哈希与已存哈希（避免在多把 Key 扫描时重复做 SHA-256）。
pub fn verify_secret_hash(actual_hash: &str, stored_hash: &str) -> bool {
    constant_time_eq(actual_hash.as_bytes(), stored_hash.as_bytes())
}

/// 常量时间比较凭据与已存哈希。
pub fn verify_secret(secret: &str, stored_hash: &str) -> bool {
    let actual = hash_secret(secret);
    verify_secret_hash(&actual, stored_hash)
}

/// 生成一个新凭据：`<prefix>_<43 位 Base64url>`（256 位随机）。
pub fn generate_secret(prefix: &str) -> Result<String, CryptoError> {
    generate_prefixed_secret(prefix).map_err(map_primitive_err)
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
