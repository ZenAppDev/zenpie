use std::fmt;
use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::Path;

use graviola::aead::AesGcm;
use graviola::hashing::hmac::Hmac;
use graviola::hashing::{Hash, HashContext, Sha256};

use crate::archive::STREAM_CHUNK_BYTES;
use crate::atomic_write_restricted;

pub const AES_256_KEY_LEN: usize = 32;
pub const AES_GCM_NONCE_LEN: usize = 12;
pub const AES_GCM_TAG_LEN: usize = 16;
pub const MASTER_KEY_PREFIX: &str = "enc:v1:";

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CryptoPrimitiveError {
    Random,
    Decrypt,
    InvalidMasterKey(String),
    Io(String),
}

impl std::fmt::Display for CryptoPrimitiveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Random => f.write_str("生成随机字节失败"),
            Self::Decrypt => f.write_str("认证加密解密或完整性校验失败"),
            Self::InvalidMasterKey(v0) => write!(f, "主密钥无效：{v0}"),
            Self::Io(v0) => write!(f, "主密钥 IO 失败：{v0}"),
        }
    }
}

impl std::error::Error for CryptoPrimitiveError {}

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

pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xefcd_ab89;
    let mut h2: u32 = 0x98ba_dcfe;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xc3d2_e1f0;
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(data.len() + 72);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    let mut w = [0u32; 80];
    for chunk in msg.as_chunks::<64>().0 {
        for (i, slot) in w.iter_mut().take(16).enumerate() {
            let off = i * 4;
            *slot =
                u32::from_be_bytes([chunk[off], chunk[off + 1], chunk[off + 2], chunk[off + 3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5a82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ed9_eba1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdc_u32),
                _ => (b ^ c ^ d, 0xca62_c1d6u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }
    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

pub fn websocket_accept_key(sec_websocket_key: &str) -> String {
    let mut input = Vec::with_capacity(sec_websocket_key.len() + 36);
    input.extend_from_slice(sec_websocket_key.trim().as_bytes());
    input.extend_from_slice(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    crate::base64::encode_standard(&sha1(&input))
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
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    std::hint::black_box(diff) == 0
}

pub fn generate_prefixed_secret(prefix: &str) -> Result<String, CryptoPrimitiveError> {
    let mut b = [0u8; 32];
    random_bytes(&mut b)?;
    Ok(format!("{prefix}_{}", crate::base64::encode_url_no_pad(&b)))
}

pub fn parse_master_key_bytes(text: &str) -> Result<[u8; 32], CryptoPrimitiveError> {
    let t = text.trim();
    let bytes = if t.len() == 64 && t.bytes().all(|b| b.is_ascii_hexdigit()) {
        (0..32)
            .map(|i| u8::from_str_radix(&t[i * 2..i * 2 + 2], 16))
            .collect::<Result<Vec<u8>, _>>()
            .map_err(|e| CryptoPrimitiveError::InvalidMasterKey(e.to_string()))?
    } else {
        crate::base64::decode_standard(t).map_err(|_| {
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

pub fn derive_enc_v1_key(master_key: &[u8; 32]) -> [u8; 32] {
    hkdf_sha256_32(Some(b"zenpie"), master_key, b"enc:v1")
}

pub fn seal_enc_v1_with_dk(
    dk: &[u8; 32],
    context: &str,
    plaintext: &[u8],
) -> Result<String, CryptoPrimitiveError> {
    let mut nonce = [0u8; AES_GCM_NONCE_LEN];
    random_bytes(&mut nonce)?;
    let mut blob = Vec::with_capacity(AES_GCM_NONCE_LEN + plaintext.len() + AES_GCM_TAG_LEN);
    blob.extend_from_slice(&nonce);
    blob.extend_from_slice(plaintext);
    let mut tag = [0u8; AES_GCM_TAG_LEN];
    AesGcm::new(dk).encrypt(
        &nonce,
        context.as_bytes(),
        &mut blob[AES_GCM_NONCE_LEN..],
        &mut tag,
    );
    blob.extend_from_slice(&tag);
    let mut out = String::with_capacity(MASTER_KEY_PREFIX.len() + blob.len().div_ceil(3) * 4);
    out.push_str(MASTER_KEY_PREFIX);
    crate::base64::encode_standard_into(&blob, &mut out);
    Ok(out)
}

pub fn open_enc_v1_with_dk(
    dk: &[u8; 32],
    context: &str,
    sealed: &str,
) -> Result<Vec<u8>, CryptoPrimitiveError> {
    let body = sealed
        .strip_prefix(MASTER_KEY_PREFIX)
        .ok_or(CryptoPrimitiveError::Decrypt)?;
    let mut blob =
        crate::base64::decode_standard(body).map_err(|_| CryptoPrimitiveError::Decrypt)?;
    if blob.len() < AES_GCM_NONCE_LEN + AES_GCM_TAG_LEN {
        return Err(CryptoPrimitiveError::Decrypt);
    }
    let mut nonce = [0u8; AES_GCM_NONCE_LEN];
    nonce.copy_from_slice(&blob[..AES_GCM_NONCE_LEN]);
    let tag_start = blob.len() - AES_GCM_TAG_LEN;
    let mut tag = [0u8; AES_GCM_TAG_LEN];
    tag.copy_from_slice(&blob[tag_start..]);
    let ct_len = tag_start - AES_GCM_NONCE_LEN;
    blob.copy_within(AES_GCM_NONCE_LEN..tag_start, 0);
    blob.truncate(ct_len);
    AesGcm::new(dk)
        .decrypt(&nonce, context.as_bytes(), &mut blob, &tag)
        .map_err(|_| CryptoPrimitiveError::Decrypt)?;
    Ok(blob)
}
