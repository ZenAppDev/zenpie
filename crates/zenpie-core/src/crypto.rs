use std::fmt;
use std::path::Path;

use zenpie_x::crypto::{
    CryptoPrimitiveError, MASTER_KEY_PREFIX, constant_time_eq, derive_enc_v1_key,
    generate_prefixed_secret, hex_lower, load_master_key_bytes_if_present,
    load_or_create_master_key_bytes, open_enc_v1_with_dk, random_bytes, seal_enc_v1_with_dk,
    sha256_hex,
};

pub const PREFIX: &str = MASTER_KEY_PREFIX;

#[derive(Debug)]
#[non_exhaustive]
pub enum CryptoError {
    MissingMasterKey(String),
    InvalidMasterKey(String),
    Io(String),
    NotEncrypted,
    Decrypt,
}

impl std::fmt::Display for CryptoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingMasterKey(v0) => {
                write!(f, "主密钥缺失：请设置 ZENPIE_MASTER_KEY 或提供 {v0}")
            }
            Self::InvalidMasterKey(v0) => write!(f, "主密钥格式错误：{v0}"),
            Self::Io(v0) => write!(f, "主密钥文件 IO 失败：{v0}"),
            Self::NotEncrypted => f.write_str("不是 enc:v1 密文"),
            Self::Decrypt => f.write_str("解密失败：主密钥不匹配、密文损坏或字段上下文不一致"),
        }
    }
}

impl std::error::Error for CryptoError {}

#[derive(Clone)]
pub struct MasterKey {
    raw: [u8; 32],
    dk: [u8; 32],
}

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
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        let dk = derive_enc_v1_key(&bytes);
        Self { raw: bytes, dk }
    }

    pub fn generate() -> Result<Self, CryptoError> {
        let mut k = [0u8; 32];
        random_bytes(&mut k).map_err(map_primitive_err)?;
        Ok(Self::from_bytes(k))
    }

    pub fn to_hex(&self) -> String {
        hex_lower(&self.raw)
    }

    pub fn load(key_file: &Path, create: bool) -> Result<Self, CryptoError> {
        if create {
            load_or_create_master_key_bytes(key_file)
                .map(Self::from_bytes)
                .map_err(map_primitive_err)
        } else {
            match load_master_key_bytes_if_present(key_file).map_err(map_primitive_err)? {
                Some(bytes) => Ok(Self::from_bytes(bytes)),
                None => Err(CryptoError::MissingMasterKey(
                    key_file.display().to_string(),
                )),
            }
        }
    }

    pub fn seal(&self, context: &str, plaintext: &[u8]) -> Result<String, CryptoError> {
        seal_enc_v1_with_dk(&self.dk, context, plaintext).map_err(map_primitive_err)
    }

    pub fn open(&self, context: &str, sealed: &str) -> Result<Vec<u8>, CryptoError> {
        if !sealed.starts_with(PREFIX) {
            return Err(CryptoError::NotEncrypted);
        }
        open_enc_v1_with_dk(&self.dk, context, sealed).map_err(|_| CryptoError::Decrypt)
    }
}

pub fn hash_secret(secret: &str) -> String {
    sha256_hex(secret.as_bytes())
}

pub fn verify_secret_hash(actual_hash: &str, stored_hash: &str) -> bool {
    constant_time_eq(actual_hash.as_bytes(), stored_hash.as_bytes())
}

pub fn generate_secret(prefix: &str) -> Result<String, CryptoError> {
    generate_prefixed_secret(prefix).map_err(map_primitive_err)
}
