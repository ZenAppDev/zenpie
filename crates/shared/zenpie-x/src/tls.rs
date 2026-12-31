mod verify;

use std::sync::{Arc, OnceLock};

use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;

#[derive(Debug)]
#[non_exhaustive]
pub enum TlsError {
    RootCert(String),
    Config(String),
}

impl std::fmt::Display for TlsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RootCert(v0) => write!(f, "根证书不合法：{v0}"),
            Self::Config(v0) => write!(f, "TLS 配置失败：{v0}"),
        }
    }
}

impl std::error::Error for TlsError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RootPolicy {
    #[default]
    System,
    WebpkiOnly,
    Empty,
}

#[derive(Debug)]
struct GraviolaRandom;

impl rustls::crypto::SecureRandom for GraviolaRandom {
    fn fill(&self, buf: &mut [u8]) -> Result<(), rustls::crypto::GetRandomFailed> {
        crate::crypto::random_bytes(buf).map_err(|_| rustls::crypto::GetRandomFailed)
    }
}

#[derive(Debug)]
struct ClientOnlyKeyProvider;

impl rustls::crypto::KeyProvider for ClientOnlyKeyProvider {
    fn load_private_key(
        &self,
        _key_der: rustls::pki_types::PrivateKeyDer<'static>,
    ) -> Result<Arc<dyn rustls::sign::SigningKey>, rustls::Error> {
        Err(rustls::Error::General(
            "client-only TLS provider does not load private keys".into(),
        ))
    }
}

static CRYPTO_PROVIDER: OnceLock<Arc<rustls::crypto::CryptoProvider>> = OnceLock::new();
static EMPTY_ROOTS: OnceLock<Arc<rustls::RootCertStore>> = OnceLock::new();
static WEBPKI_ROOTS: OnceLock<Arc<rustls::RootCertStore>> = OnceLock::new();
static SYSTEM_ROOTS: OnceLock<Arc<rustls::RootCertStore>> = OnceLock::new();

static EMPTY_CLIENT_CONFIG: OnceLock<Result<Arc<rustls::ClientConfig>, String>> = OnceLock::new();
static WEBPKI_CLIENT_CONFIG: OnceLock<Result<Arc<rustls::ClientConfig>, String>> = OnceLock::new();
static SYSTEM_CLIENT_CONFIG: OnceLock<Result<Arc<rustls::ClientConfig>, String>> = OnceLock::new();
static PREWARM_DEFAULT_CLIENT_CONFIG: OnceLock<()> = OnceLock::new();

pub fn prewarm_default_client_config() {
    PREWARM_DEFAULT_CLIENT_CONFIG.get_or_init(|| {
        let _ = std::thread::Builder::new()
            .name("zenpie-tls-prewarm".into())
            .spawn(|| {
                let _ = default_client_config();
            });
    });
}

pub fn crypto_provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::clone(CRYPTO_PROVIDER.get_or_init(|| {
        Arc::new(rustls::crypto::CryptoProvider {
            cipher_suites: rustls_graviola::suites::ALL_CIPHER_SUITES.to_vec(),
            kx_groups: vec![
                &rustls_graviola::kx::X25519,
                &rustls_graviola::kx::P256,
                &rustls_graviola::kx::P384,
            ],
            signature_verification_algorithms: verify::ALGORITHMS,
            secure_random: &GraviolaRandom,
            key_provider: &ClientOnlyKeyProvider,
        })
    }))
}

pub fn webpki_root_store() -> rustls::RootCertStore {
    let mut store = rustls::RootCertStore::empty();
    store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    store
}

pub fn add_pem_roots(
    store: &mut rustls::RootCertStore,
    pem: &[u8],
    require_non_empty: bool,
) -> Result<usize, TlsError> {
    let mut added = 0usize;
    for cert in CertificateDer::pem_slice_iter(pem) {
        let der = cert.map_err(|e| TlsError::RootCert(e.to_string()))?;
        store
            .add(der)
            .map_err(|e| TlsError::RootCert(e.to_string()))?;
        added += 1;
    }
    if require_non_empty && added == 0 {
        return Err(TlsError::RootCert("PEM 中没有证书".into()));
    }
    Ok(added)
}

pub fn validate_pem_roots(
    extra_roots_pem: &[&[u8]],
    require_non_empty: bool,
) -> Result<usize, TlsError> {
    let mut store = rustls::RootCertStore::empty();
    let mut total = 0usize;
    for pem in extra_roots_pem {
        total += add_pem_roots(&mut store, pem, require_non_empty)?;
    }
    Ok(total)
}

pub fn add_native_roots(store: &mut rustls::RootCertStore) {
    let native = rustls_native_certs::load_native_certs();
    for cert in native.certs {
        let _ = store.add(cert);
    }
}

fn roots_slot(policy: RootPolicy) -> &'static OnceLock<Arc<rustls::RootCertStore>> {
    match policy {
        RootPolicy::Empty => &EMPTY_ROOTS,
        RootPolicy::WebpkiOnly => &WEBPKI_ROOTS,
        RootPolicy::System => &SYSTEM_ROOTS,
    }
}

fn client_config_slot(
    policy: RootPolicy,
) -> &'static OnceLock<Result<Arc<rustls::ClientConfig>, String>> {
    match policy {
        RootPolicy::Empty => &EMPTY_CLIENT_CONFIG,
        RootPolicy::WebpkiOnly => &WEBPKI_CLIENT_CONFIG,
        RootPolicy::System => &SYSTEM_CLIENT_CONFIG,
    }
}

pub fn shared_root_store(policy: RootPolicy) -> Arc<rustls::RootCertStore> {
    Arc::clone(roots_slot(policy).get_or_init(|| {
        let mut store = rustls::RootCertStore::empty();
        match policy {
            RootPolicy::Empty => {}
            RootPolicy::WebpkiOnly => store = webpki_root_store(),
            RootPolicy::System => {
                add_native_roots(&mut store);
                if store.is_empty() {
                    store = webpki_root_store();
                }
            }
        }
        Arc::new(store)
    }))
}

pub fn root_store(
    policy: RootPolicy,
    extra_roots_pem: &[&[u8]],
    require_non_empty_pem: bool,
) -> Result<rustls::RootCertStore, TlsError> {
    let mut store = (*shared_root_store(policy)).clone();
    for pem in extra_roots_pem {
        let _ = add_pem_roots(&mut store, pem, require_non_empty_pem)?;
    }
    Ok(store)
}

pub fn client_config_with_shared_roots(
    roots: Arc<rustls::RootCertStore>,
) -> Result<rustls::ClientConfig, TlsError> {
    let mut tls = rustls::ClientConfig::builder_with_provider(crypto_provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| TlsError::Config(e.to_string()))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(tls)
}

pub fn shared_client_config(policy: RootPolicy) -> Result<Arc<rustls::ClientConfig>, TlsError> {
    let cached = client_config_slot(policy).get_or_init(|| {
        let roots = shared_root_store(policy);
        client_config_with_shared_roots(roots)
            .map(Arc::new)
            .map_err(|e| e.to_string())
    });
    match cached {
        Ok(cfg) => Ok(Arc::clone(cfg)),
        Err(msg) => Err(TlsError::Config(msg.clone())),
    }
}

pub fn default_client_config() -> Result<Arc<rustls::ClientConfig>, TlsError> {
    shared_client_config(RootPolicy::System)
}

pub fn client_config(
    policy: RootPolicy,
    extra_roots_pem: &[&[u8]],
    require_non_empty_pem: bool,
) -> Result<Arc<rustls::ClientConfig>, TlsError> {
    if extra_roots_pem.is_empty() {
        return shared_client_config(policy);
    }
    let roots = root_store(policy, extra_roots_pem, require_non_empty_pem)?;
    client_config_with_shared_roots(Arc::new(roots)).map(Arc::new)
}
