//! 纯 Rust `rustls` + `rustls-graviola` 客户端 TLS 构造原语（零 C 编译，ADR-0021，取代原 ADR-0012）。
//!
//! 供 `zenpie-x::ota` 与 `zenpie-core::net` 共用，统一：
//! - 注入纯 Rust `rustls_graviola::default_provider()`（杜绝 `ring` / `aws-lc-rs` / `openssl-sys`）；
//! - 加载内置 `webpki-roots` 与自定义企业 CA PEM 根证书；
//! - 配置安全的默认 TLS 协议版本及 `h2` / `http/1.1` ALPN。

use std::sync::{Arc, OnceLock};

use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use thiserror::Error;

/// TLS 客户端配置错误。
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum TlsError {
    /// 根证书 PEM 无法解析或不被接受。
    #[error("根证书不合法：{0}")]
    RootCert(String),
    /// TLS 配置构建失败。
    #[error("TLS 配置失败：{0}")]
    Config(String),
}

static CRYPTO_PROVIDER: OnceLock<Arc<rustls::crypto::CryptoProvider>> = OnceLock::new();
static EMPTY_ROOTS: OnceLock<Arc<rustls::RootCertStore>> = OnceLock::new();
static WEBPKI_ROOTS: OnceLock<Arc<rustls::RootCertStore>> = OnceLock::new();
static NATIVE_ROOTS: OnceLock<Arc<rustls::RootCertStore>> = OnceLock::new();
static FULL_ROOTS: OnceLock<Arc<rustls::RootCertStore>> = OnceLock::new();

static EMPTY_CLIENT_CONFIG: OnceLock<Result<Arc<rustls::ClientConfig>, String>> = OnceLock::new();
static WEBPKI_CLIENT_CONFIG: OnceLock<Result<Arc<rustls::ClientConfig>, String>> = OnceLock::new();
static NATIVE_CLIENT_CONFIG: OnceLock<Result<Arc<rustls::ClientConfig>, String>> = OnceLock::new();
static FULL_CLIENT_CONFIG: OnceLock<Result<Arc<rustls::ClientConfig>, String>> = OnceLock::new();

/// 纯 Rust `CryptoProvider`（`rustls-graviola`，进程内单例共享）。
pub fn crypto_provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::clone(CRYPTO_PROVIDER.get_or_init(|| Arc::new(rustls_graviola::default_provider())))
}

/// 构造包含 Mozilla 内置根证书（`webpki-roots`）的根证书库。
pub fn webpki_root_store() -> rustls::RootCertStore {
    let mut store = rustls::RootCertStore::empty();
    store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    store
}

/// 解析 PEM 字节并追加到 `store`，返回成功添加的证书数量。
///
/// 当 `require_non_empty` 为 `true` 且 PEM 内没有任何证书时返回 [`TlsError::RootCert`]。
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

/// 将系统根证书追加到 `store`。
///
/// 容器环境中系统证书库可能为空或读失败，不致命（`webpki-roots` 兜底）。
pub fn add_native_roots(store: &mut rustls::RootCertStore) {
    let native = rustls_native_certs::load_native_certs();
    for cert in native.certs {
        let _ = store.add(cert);
    }
}

/// 按选项返回进程内共享的 `Arc<rustls::RootCertStore>`，避免重复加载 `webpki-roots` 与系统证书库。
pub fn shared_root_store(
    include_webpki_roots: bool,
    include_native_roots: bool,
) -> Arc<rustls::RootCertStore> {
    let slot = match (include_webpki_roots, include_native_roots) {
        (false, false) => &EMPTY_ROOTS,
        (true, false) => &WEBPKI_ROOTS,
        (false, true) => &NATIVE_ROOTS,
        (true, true) => &FULL_ROOTS,
    };
    Arc::clone(slot.get_or_init(|| {
        let mut store = if include_webpki_roots {
            webpki_root_store()
        } else {
            rustls::RootCertStore::empty()
        };
        if include_native_roots {
            add_native_roots(&mut store);
        }
        Arc::new(store)
    }))
}

/// 按选项组装根证书库。
pub fn root_store(
    include_webpki_roots: bool,
    include_native_roots: bool,
    extra_roots_pem: &[&[u8]],
    require_non_empty_pem: bool,
) -> Result<rustls::RootCertStore, TlsError> {
    let mut store = (*shared_root_store(include_webpki_roots, include_native_roots)).clone();
    for pem in extra_roots_pem {
        let _ = add_pem_roots(&mut store, pem, require_non_empty_pem)?;
    }
    Ok(store)
}

/// 使用共享根证书库和 `rustls-graviola` provider 构建 `rustls::ClientConfig`（启用 `h2` / `http/1.1` ALPN）。
pub fn client_config_with_shared_roots(
    roots: Arc<rustls::RootCertStore>,
) -> Result<rustls::ClientConfig, TlsError> {
    let mut tls = rustls::ClientConfig::builder_with_provider(crypto_provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| TlsError::Config(e.to_string()))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    tls.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(tls)
}

/// 使用给定根证书库和 `rustls-graviola` provider 构建 `rustls::ClientConfig`（启用 `h2` / `http/1.1` ALPN）。
pub fn client_config_with_roots(
    roots: rustls::RootCertStore,
) -> Result<rustls::ClientConfig, TlsError> {
    client_config_with_shared_roots(Arc::new(roots))
}

/// 返回进程内共享的无额外 PEM 根证书的 `Arc<rustls::ClientConfig>`。
///
/// 克隆该配置仅增加底层 `Arc<ServerCertVerifier>`（含 `Arc<RootCertStore>`）与 `Arc<CryptoProvider>` 引用计数，
/// 不重复拷贝证书库或重新调用系统证书枚举 API。
pub fn shared_client_config(
    include_webpki_roots: bool,
    include_native_roots: bool,
) -> Result<Arc<rustls::ClientConfig>, TlsError> {
    let slot = match (include_webpki_roots, include_native_roots) {
        (false, false) => &EMPTY_CLIENT_CONFIG,
        (true, false) => &WEBPKI_CLIENT_CONFIG,
        (false, true) => &NATIVE_CLIENT_CONFIG,
        (true, true) => &FULL_CLIENT_CONFIG,
    };
    let cached = slot.get_or_init(|| {
        let roots = shared_root_store(include_webpki_roots, include_native_roots);
        client_config_with_shared_roots(roots)
            .map(Arc::new)
            .map_err(|e| e.to_string())
    });
    match cached {
        Ok(cfg) => Ok(Arc::clone(cfg)),
        Err(msg) => Err(TlsError::Config(msg.clone())),
    }
}

/// 按完整选项（`webpki-roots` + 系统根证书 + 企业 PEM）构建纯 Rust `rustls::ClientConfig`。
///
/// 无 `extra_roots_pem` 时直接复用进程内共享 [`shared_client_config`]，避免重复分配根证书库与验证器。
pub fn client_config_with_options(
    include_webpki_roots: bool,
    include_native_roots: bool,
    extra_roots_pem: &[&[u8]],
    require_non_empty_pem: bool,
) -> Result<rustls::ClientConfig, TlsError> {
    if extra_roots_pem.is_empty() {
        return Ok((*shared_client_config(include_webpki_roots, include_native_roots)?).clone());
    }
    let roots = root_store(
        include_webpki_roots,
        include_native_roots,
        extra_roots_pem,
        require_non_empty_pem,
    )?;
    client_config_with_roots(roots)
}

/// 按选项组装根证书库并构建纯 Rust `rustls::ClientConfig`（不加载系统根证书）。
pub fn client_config(
    include_webpki_roots: bool,
    extra_roots_pem: &[&[u8]],
    require_non_empty_pem: bool,
) -> Result<rustls::ClientConfig, TlsError> {
    client_config_with_options(
        include_webpki_roots,
        false,
        extra_roots_pem,
        require_non_empty_pem,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_graviola_client_config_with_alpn() {
        let cfg = client_config(true, &[], true).expect("default tls config");
        assert_eq!(
            cfg.alpn_protocols,
            vec![b"h2".to_vec(), b"http/1.1".to_vec()]
        );
    }

    #[test]
    fn shares_crypto_provider_root_store_and_client_config() {
        let p1 = crypto_provider();
        let p2 = crypto_provider();
        assert!(Arc::ptr_eq(&p1, &p2));

        let r1 = shared_root_store(true, false);
        let r2 = shared_root_store(true, false);
        assert!(Arc::ptr_eq(&r1, &r2));
        assert!(!r1.is_empty());

        let c1 = shared_client_config(true, false).expect("shared client config 1");
        let c2 = shared_client_config(true, false).expect("shared client config 2");
        assert!(Arc::ptr_eq(&c1, &c2));
    }

    #[test]
    fn validates_pem_root_inputs() {
        let mut store = rustls::RootCertStore::empty();
        assert_eq!(
            add_pem_roots(&mut store, b"", false).expect("empty allowed"),
            0
        );
        assert!(matches!(
            add_pem_roots(&mut store, b"not a pem", true),
            Err(TlsError::RootCert(_))
        ));
        assert!(matches!(
            add_pem_roots(
                &mut store,
                b"-----BEGIN CERTIFICATE-----\n!!!\n-----END CERTIFICATE-----\n",
                false
            ),
            Err(TlsError::RootCert(_))
        ));
    }
}
