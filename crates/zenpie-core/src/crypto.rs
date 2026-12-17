use std::fmt;
use std::path::Path;

use thiserror::Error;
use zenpie_x::crypto::{
    CryptoPrimitiveError, MASTER_KEY_PREFIX, constant_time_eq, generate_prefixed_secret, hex_lower,
    load_master_key_bytes_if_present, load_or_create_master_key_bytes, open_enc_v1, random_bytes,
    seal_enc_v1, sha256_hex,
};

pub const PREFIX: &str = MASTER_KEY_PREFIX;

#[derive(Debug, Error)]
#[non_exhaustive]
pub enum CryptoError {
    #[error("主密钥缺失：请设置 ZENPIE_MASTER_KEY 或提供 {0}")]
    MissingMasterKey(String),
    #[error("主密钥格式错误：{0}")]
    InvalidMasterKey(String),
    #[error("主密钥文件 IO 失败：{0}")]
    Io(String),
    #[error("不是 enc:v1 密文")]
    NotEncrypted,
    #[error("解密失败：主密钥不匹配、密文损坏或字段上下文不一致")]
    Decrypt,
}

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
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn generate() -> Result<Self, CryptoError> {
        let mut k = [0u8; 32];
        random_bytes(&mut k).map_err(map_primitive_err)?;
        Ok(Self(k))
    }

    pub fn to_hex(&self) -> String {
        hex_lower(&self.0)
    }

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

    pub fn seal(&self, context: &str, plaintext: &[u8]) -> Result<String, CryptoError> {
        seal_enc_v1(&self.0, context, plaintext).map_err(map_primitive_err)
    }

    pub fn open(&self, context: &str, sealed: &str) -> Result<Vec<u8>, CryptoError> {
        if !sealed.starts_with(PREFIX) {
            return Err(CryptoError::NotEncrypted);
        }
        open_enc_v1(&self.0, context, sealed).map_err(|_| CryptoError::Decrypt)
    }
}

pub fn hash_secret(secret: &str) -> String {
    sha256_hex(secret.as_bytes())
}

pub fn verify_secret_hash(actual_hash: &str, stored_hash: &str) -> bool {
    constant_time_eq(actual_hash.as_bytes(), stored_hash.as_bytes())
}

pub fn verify_secret(secret: &str, stored_hash: &str) -> bool {
    let actual = hash_secret(secret);
    verify_secret_hash(&actual, stored_hash)
}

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
