use std::fmt;
use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::Path;

use base64::Engine as _;
use graviola::aead::AesGcm;
use graviola::hashing::hmac::Hmac;
use graviola::hashing::{Hash, HashContext, Sha256};
use subtle::ConstantTimeEq;
use thiserror::Error;

use crate::archive::STREAM_CHUNK_BYTES;
use crate::atomic_write_restricted;

pub const AES_256_KEY_LEN: usize = 32;
pub const AES_GCM_NONCE_LEN: usize = 12;
pub const AES_GCM_TAG_LEN: usize = 16;
pub const MASTER_KEY_PREFIX: &str = "enc:v1:";

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum CryptoPrimitiveError {
    #[error("生成随机字节失败")]
    Random,
    #[error("认证加密解密或完整性校验失败")]
    Decrypt,
    #[error("主密钥无效：{0}")]
    InvalidMasterKey(String),
    #[error("主密钥 IO 失败：{0}")]
    Io(String),
}

#[derive(Clone)]
pub struct Sha256Hasher(<Sha256 as Hash>::Context);

impl fmt::Debug for Sha256Hasher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Sha256Hasher").finish_non_exhaustive()
    }
}

impl Default for Sha256Hasher {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256Hasher {
    pub fn new() -> Self {
        Self(Sha256::new())
    }

    pub fn update(&mut self, bytes: impl AsRef<[u8]>) {
        self.0.update(bytes.as_ref());
    }

    pub fn finalize(self) -> [u8; 32] {
        let out = self.0.finish();
        let mut digest = [0u8; 32];
        digest.copy_from_slice(out.as_ref());
        digest
    }

    pub fn finalize_hex(self) -> String {
        hex_lower(&self.finalize())
    }
}

pub fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    let out = Sha256::hash(bytes);
    let mut digest = [0u8; 32];
    digest.copy_from_slice(out.as_ref());
    digest
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex_lower(&sha256(bytes))
}

pub fn sha256_file(path: &Path) -> io::Result<String> {
    let file = File::open(path)?;
    let mut reader = BufReader::with_capacity(STREAM_CHUNK_BYTES, file);
    let mut hasher = Sha256Hasher::new();
    let mut buf = [0u8; STREAM_CHUNK_BYTES];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize_hex())
}

pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut mac = Hmac::<Sha256>::new(key);
    mac.update(data);
    let out = mac.finish();
    let mut tag = [0u8; 32];
    tag.copy_from_slice(out.as_ref());
    tag
}

pub fn hkdf_sha256_extract(salt: Option<&[u8]>, ikm: &[u8]) -> [u8; 32] {
    const ZERO_SALT: [u8; 32] = [0u8; 32];
    hmac_sha256(salt.unwrap_or(&ZERO_SALT), ikm)
}

pub fn hkdf_sha256_expand(prk: &[u8; 32], info: &[u8], okm: &mut [u8]) {
    assert!(
        okm.len() <= 255 * 32,
        "HKDF-SHA256 输出长度不能超过 8160 字节"
    );
    let mut prev = [0u8; 32];
    let mut prev_len = 0usize;
    let mut written = 0usize;
    let mut counter = 1u8;
    while written < okm.len() {
        let mut mac = Hmac::<Sha256>::new(prk);
        if prev_len > 0 {
            mac.update(&prev[..prev_len]);
        }
        mac.update(info);
        mac.update([counter]);
        prev.copy_from_slice(mac.finish().as_ref());
        prev_len = 32;
        let take = (okm.len() - written).min(32);
        okm[written..written + take].copy_from_slice(&prev[..take]);
        written += take;
        counter = counter.wrapping_add(1);
    }
}

pub fn hkdf_sha256_32(salt: Option<&[u8]>, ikm: &[u8], info: &[u8]) -> [u8; 32] {
    let prk = hkdf_sha256_extract(salt, ikm);
    let mut okm = [0u8; 32];
    hkdf_sha256_expand(&prk, info, &mut okm);
    okm
}

pub fn aes_256_gcm_seal(
    key: &[u8; AES_256_KEY_LEN],
    nonce: &[u8; AES_GCM_NONCE_LEN],
    aad: &[u8],
    plaintext: &[u8],
) -> Vec<u8> {
    let cipher = AesGcm::new(key);
    let mut out = Vec::with_capacity(plaintext.len() + AES_GCM_TAG_LEN);
    out.extend_from_slice(plaintext);
    let mut tag = [0u8; AES_GCM_TAG_LEN];
    cipher.encrypt(nonce, aad, &mut out, &mut tag);
    out.extend_from_slice(&tag);
    out
}

pub fn aes_256_gcm_open(
    key: &[u8; AES_256_KEY_LEN],
    nonce: &[u8; AES_GCM_NONCE_LEN],
    aad: &[u8],
    ciphertext_and_tag: &[u8],
) -> Result<Vec<u8>, CryptoPrimitiveError> {
    if ciphertext_and_tag.len() < AES_GCM_TAG_LEN {
        return Err(CryptoPrimitiveError::Decrypt);
    }
    let (ciphertext, tag) = ciphertext_and_tag.split_at(ciphertext_and_tag.len() - AES_GCM_TAG_LEN);
    let mut buf = ciphertext.to_vec();
    AesGcm::new(key)
        .decrypt(nonce, aad, &mut buf, tag)
        .map_err(|_| CryptoPrimitiveError::Decrypt)?;
    Ok(buf)
}

pub fn random_bytes(out: &mut [u8]) -> Result<(), CryptoPrimitiveError> {
    graviola::random::fill(out).map_err(|_| CryptoPrimitiveError::Random)
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.ct_eq(b).into()
}

pub fn generate_prefixed_secret(prefix: &str) -> Result<String, CryptoPrimitiveError> {
    let mut b = [0u8; 32];
    random_bytes(&mut b)?;
    Ok(format!(
        "{prefix}_{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
    ))
}

pub fn parse_master_key_bytes(text: &str) -> Result<[u8; 32], CryptoPrimitiveError> {
    let t = text.trim();
    let bytes = if t.len() == 64 && t.bytes().all(|b| b.is_ascii_hexdigit()) {
        (0..32)
            .map(|i| u8::from_str_radix(&t[i * 2..i * 2 + 2], 16))
            .collect::<Result<Vec<u8>, _>>()
            .map_err(|e| CryptoPrimitiveError::InvalidMasterKey(e.to_string()))?
    } else {
        base64::engine::general_purpose::STANDARD
            .decode(t)
            .map_err(|_| {
                CryptoPrimitiveError::InvalidMasterKey("既不是 64 位十六进制也不是 Base64".into())
            })?
    };
    bytes
        .try_into()
        .map_err(|_| CryptoPrimitiveError::InvalidMasterKey("长度必须是 32 字节".into()))
}

pub fn load_master_key_bytes_if_present(
    key_file: &Path,
) -> Result<Option<[u8; 32]>, CryptoPrimitiveError> {
    if let Ok(env) = std::env::var("ZENPIE_MASTER_KEY")
        && !env.trim().is_empty()
    {
        return parse_master_key_bytes(&env).map(Some);
    }
    match std::fs::read_to_string(key_file) {
        Ok(text) => parse_master_key_bytes(&text).map(Some),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(CryptoPrimitiveError::Io(e.to_string())),
    }
}

pub fn load_or_create_master_key_bytes(key_file: &Path) -> Result<[u8; 32], CryptoPrimitiveError> {
    if let Some(existing) = load_master_key_bytes_if_present(key_file)? {
        return Ok(existing);
    }
    let mut key = [0u8; 32];
    random_bytes(&mut key)?;
    atomic_write_restricted(key_file, format!("{}\n", hex_lower(&key)).as_bytes())
        .map_err(|e| CryptoPrimitiveError::Io(e.to_string()))?;
    Ok(key)
}

pub fn seal_enc_v1(
    master_key: &[u8; 32],
    context: &str,
    plaintext: &[u8],
) -> Result<String, CryptoPrimitiveError> {
    let mut nonce = [0u8; AES_GCM_NONCE_LEN];
    random_bytes(&mut nonce)?;
    let dk = hkdf_sha256_32(Some(b"zenpie"), master_key, b"enc:v1");
    let mut blob = Vec::with_capacity(AES_GCM_NONCE_LEN + plaintext.len() + AES_GCM_TAG_LEN);
    blob.extend_from_slice(&nonce);
    blob.extend_from_slice(plaintext);
    let mut tag = [0u8; AES_GCM_TAG_LEN];
    AesGcm::new(&dk).encrypt(
        &nonce,
        context.as_bytes(),
        &mut blob[AES_GCM_NONCE_LEN..],
        &mut tag,
    );
    blob.extend_from_slice(&tag);
    let mut out = String::with_capacity(MASTER_KEY_PREFIX.len() + blob.len().div_ceil(3) * 4);
    out.push_str(MASTER_KEY_PREFIX);
    base64::engine::general_purpose::STANDARD.encode_string(&blob, &mut out);
    Ok(out)
}

pub fn open_enc_v1(
    master_key: &[u8; 32],
    context: &str,
    sealed: &str,
) -> Result<Vec<u8>, CryptoPrimitiveError> {
    let body = sealed
        .strip_prefix(MASTER_KEY_PREFIX)
        .ok_or(CryptoPrimitiveError::Decrypt)?;
    let mut blob = base64::engine::general_purpose::STANDARD
        .decode(body)
        .map_err(|_| CryptoPrimitiveError::Decrypt)?;
    if blob.len() < AES_GCM_NONCE_LEN + AES_GCM_TAG_LEN {
        return Err(CryptoPrimitiveError::Decrypt);
    }
    let mut nonce = [0u8; AES_GCM_NONCE_LEN];
    nonce.copy_from_slice(&blob[..AES_GCM_NONCE_LEN]);
    let tag_start = blob.len() - AES_GCM_TAG_LEN;
    let mut tag = [0u8; AES_GCM_TAG_LEN];
    tag.copy_from_slice(&blob[tag_start..]);
    let dk = hkdf_sha256_32(Some(b"zenpie"), master_key, b"enc:v1");
    let ct_len = tag_start - AES_GCM_NONCE_LEN;
    blob.copy_within(AES_GCM_NONCE_LEN..tag_start, 0);
    blob.truncate(ct_len);
    AesGcm::new(&dk)
        .decrypt(&nonce, context.as_bytes(), &mut blob, &tag)
        .map_err(|_| CryptoPrimitiveError::Decrypt)?;
    Ok(blob)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unhex(s: &str) -> Vec<u8> {
        let clean: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
        let (pairs, rem) = clean.as_chunks::<2>();
        assert!(rem.is_empty());
        pairs
            .iter()
            .map(|pair| {
                let text = std::str::from_utf8(pair).expect("ascii hex");
                u8::from_str_radix(text, 16).expect("hex byte")
            })
            .collect()
    }

    #[test]
    fn sha256_oneshot_streaming_and_file_match_fips_180_4() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );

        let mut h = Sha256Hasher::new();
        h.update(b"abcdbcdecdefdefgefghfghighij");
        h.update(b"hijkijkljklmklmnlmnomnopnopq");
        assert_eq!(
            h.finalize_hex(),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("payload.bin");
        let payload = vec![b'Z'; STREAM_CHUNK_BYTES * 2 + 37];
        std::fs::write(&path, &payload).expect("write");
        assert_eq!(
            sha256_file(&path).expect("sha256_file"),
            sha256_hex(&payload)
        );
    }

    #[test]
    fn hmac_sha256_matches_rfc_4231_vectors() {
        assert_eq!(
            hex_lower(&hmac_sha256(b"Jefe", b"what do ya want for nothing?")),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        let long_key = [0xaau8; 131];
        assert_eq!(
            hex_lower(&hmac_sha256(
                &long_key,
                b"Test Using Larger Than Block-Size Key - Hash Key First"
            )),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    #[test]
    fn hkdf_sha256_matches_rfc_5869_test_vectors() {
        let ikm_a1 = [0x0bu8; 22];
        let salt_a1 = unhex("000102030405060708090a0b0c");
        let info_a1 = unhex("f0f1f2f3f4f5f6f7f8f9");
        let prk_a1 = hkdf_sha256_extract(Some(&salt_a1), &ikm_a1);
        assert_eq!(
            hex_lower(&prk_a1),
            "077709362c2e32df0ddc3f0dc47bba6390b6c73bb50f9c3122ec844ad7c2b3e5"
        );
        let mut okm_a1 = [0u8; 42];
        hkdf_sha256_expand(&prk_a1, &info_a1, &mut okm_a1);
        assert_eq!(
            hex_lower(&okm_a1),
            "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865"
        );
        assert_eq!(
            hkdf_sha256_32(Some(&salt_a1), &ikm_a1, &info_a1),
            okm_a1[..32]
        );

        let ikm_a2: Vec<u8> = (0x00u8..=0x4fu8).collect();
        let salt_a2: Vec<u8> = (0x60u8..=0xafu8).collect();
        let info_a2: Vec<u8> = (0xb0u8..=0xffu8).collect();
        let prk_a2 = hkdf_sha256_extract(Some(&salt_a2), &ikm_a2);
        assert_eq!(
            hex_lower(&prk_a2),
            "06a6b88c5853361a06104c9ceb35b45cef760014904671014a193f40c15fc244"
        );
        let mut okm_a2 = [0u8; 82];
        hkdf_sha256_expand(&prk_a2, &info_a2, &mut okm_a2);
        assert_eq!(
            hex_lower(&okm_a2),
            "b11e398dc80327a1c8e7f78c596a49344f012eda2d4efad8a050cc4c19afa97c\
             59045a99cac7827271cb41c65e590e09da3275600c2f09b8367793a9aca3db71\
             cc30c58179ec3e87c14c01d5c1f3434f1d87"
        );

        let ikm_a3 = [0x0bu8; 22];
        let prk_none = hkdf_sha256_extract(None, &ikm_a3);
        let prk_empty = hkdf_sha256_extract(Some(&[]), &ikm_a3);
        assert_eq!(prk_none, prk_empty);
        assert_eq!(
            hex_lower(&prk_none),
            "19ef24a32c717b167f33a91d6f648bdf96596776afdb6377ac434c1c293ccb04"
        );
        let mut okm_a3 = [0u8; 42];
        hkdf_sha256_expand(&prk_none, &[], &mut okm_a3);
        assert_eq!(
            hex_lower(&okm_a3),
            "8da4e775a563c18f715f802a063c5a31b8a11f5c5ee1879ec3454e5f3c738d2d9d201395faa4b61a96c8"
        );
    }

    #[test]
    fn aes_256_gcm_seal_open_and_nist_vector() {
        let zero_key = [0u8; 32];
        let zero_nonce = [0u8; 12];
        let sealed = aes_256_gcm_seal(&zero_key, &zero_nonce, &[], &[0u8; 16]);
        assert_eq!(
            hex_lower(&sealed),
            "cea7403d4d606b6e074ec5d3baf39d18d0d1c8a799996bf0265b98b5d48ab919"
        );
        assert_eq!(
            aes_256_gcm_open(&zero_key, &zero_nonce, &[], &sealed).expect("open"),
            vec![0u8; 16]
        );

        let mut key = [0u8; 32];
        let mut nonce = [0u8; 12];
        random_bytes(&mut key).expect("rand key");
        random_bytes(&mut nonce).expect("rand nonce");
        assert_ne!(key, [0u8; 32]);

        let ct = aes_256_gcm_seal(&key, &nonce, b"ctx:a", b"secret-payload");
        assert_eq!(
            aes_256_gcm_open(&key, &nonce, b"ctx:a", &ct).expect("open"),
            b"secret-payload"
        );
        assert_eq!(
            aes_256_gcm_open(&key, &nonce, b"ctx:b", &ct),
            Err(CryptoPrimitiveError::Decrypt)
        );
        let mut tampered = ct.clone();
        *tampered.last_mut().expect("non-empty") ^= 0x01;
        assert_eq!(
            aes_256_gcm_open(&key, &nonce, b"ctx:a", &tampered),
            Err(CryptoPrimitiveError::Decrypt)
        );
        assert_eq!(
            aes_256_gcm_open(&key, &nonce, b"ctx:a", &[0u8; 15]),
            Err(CryptoPrimitiveError::Decrypt)
        );
    }

    #[test]
    fn enc_v1_master_key_roundtrip_and_aad_isolation() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mk_path = dir.path().join("master.key");
        assert_eq!(
            load_master_key_bytes_if_present(&mk_path).expect("none"),
            None
        );
        let mk = load_or_create_master_key_bytes(&mk_path).expect("create mk");
        assert_eq!(
            load_master_key_bytes_if_present(&mk_path).expect("reload"),
            Some(mk)
        );
        let sealed = seal_enc_v1(&mk, "desktop_nodes/nas/admin_key", b"zp_adm_123").expect("seal");
        assert!(sealed.starts_with(MASTER_KEY_PREFIX));
        assert_eq!(
            open_enc_v1(&mk, "desktop_nodes/nas/admin_key", &sealed).expect("open"),
            b"zp_adm_123"
        );
        assert_eq!(
            open_enc_v1(&mk, "desktop_nodes/other/admin_key", &sealed),
            Err(CryptoPrimitiveError::Decrypt)
        );
        assert!(constant_time_eq(b"secret", b"secret"));
        assert!(!constant_time_eq(b"secret", b"secreu"));
        let token = generate_prefixed_secret("zp").expect("gen secret");
        assert!(token.starts_with("zp_") && token.len() == 46);
    }
}
