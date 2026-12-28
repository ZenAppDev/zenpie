use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug)]
#[non_exhaustive]
pub enum NetError {
    RootCert(String),
    Tls(String),
    Proxy { url: String, reason: String },
    Build(String),
}

impl std::fmt::Display for NetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RootCert(v0) => write!(f, "根证书不合法：{v0}"),
            Self::Tls(v0) => write!(f, "TLS 配置失败：{v0}"),
            Self::Proxy { url, reason } => write!(f, "代理地址 `{url}` 不合法：{reason}"),
            Self::Build(v0) => write!(f, "HTTP 客户端构建失败：{v0}"),
        }
    }
}

impl std::error::Error for NetError {}

#[derive(Debug, Clone)]
pub struct NetConfig {
    pub proxy: Option<String>,
    pub no_proxy: bool,
    pub network: Option<zenpie_x::proxy::NetworkConfig>,
    pub resolved_proxy: Option<zenpie_x::proxy::ResolvedProxy>,
    pub extra_roots_pem: Vec<Vec<u8>>,
    pub native_roots: bool,
    pub webpki_roots: bool,
    pub connect_timeout: Duration,
    pub user_agent: String,
    pub max_redirects: usize,
}

impl Default for NetConfig {
    fn default() -> Self {
        Self {
            proxy: None,
            no_proxy: false,
            network: None,
            resolved_proxy: None,
            extra_roots_pem: Vec::new(),
            native_roots: true,
            webpki_roots: true,
            connect_timeout: Duration::from_secs(10),
            user_agent: concat!("zenpie/", env!("CARGO_PKG_VERSION")).to_string(),
            max_redirects: 0,
        }
    }
}

pub fn public_destination(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !matches!(
                (a, b, c),
                (0 | 10 | 127 | 224..=255, _, _)
                    | (100, 64..=127, _)
                    | (169, 254, _)
                    | (172, 16..=31, _)
                    | (192, 0, 0 | 2)
                    | (192, 168, _)
                    | (198, 18 | 19, _)
                    | (198, 51, 100)
                    | (203, 0, 113)
            )
        }
        IpAddr::V6(ip) => {
            let [a, b, ..] = ip.segments();
            (0x2000..=0x3fff).contains(&a)
                && !(a == 0x2001 && matches!(b, 0 | 0x0db8))
                && a != 0x2002
        }
    }
}

pub fn private_network_destination(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => {
            let [a, b, ..] = ip.octets();
            a == 10
                || a == 127
                || (a == 100 && (64..=127).contains(&b))
                || (a == 172 && (16..=31).contains(&b))
                || (a == 192 && b == 168)
        }
        IpAddr::V6(ip) => ip.is_loopback() || ip.segments()[0] & 0xfe00 == 0xfc00,
    }
}

pub fn allowed_outbound_destination(ip: IpAddr) -> bool {
    public_destination(ip) || private_network_destination(ip)
}

#[derive(Debug)]
struct OutboundDns;

impl reqwest::dns::Resolve for OutboundDns {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                .await?
                .filter(|address| allowed_outbound_destination(address.ip()))
                .collect();
            if addrs.is_empty() {
                return Err(std::io::Error::other("主机未解析到允许的公网、内网或回环地址").into());
            }
            Ok(Box::new(addrs.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

#[derive(Debug)]
struct PublicOnlyDns;

impl reqwest::dns::Resolve for PublicOnlyDns {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                .await?
                .filter(|address| public_destination(address.ip()))
                .collect();
            if addrs.is_empty() {
                return Err(std::io::Error::other("主机未解析到允许的公网地址").into());
            }
            Ok(Box::new(addrs.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DnsPolicy {
    Filtered,
    PublicOnly,
    Unrestricted,
}

pub fn plugin_http_client(
    config: &NetConfig,
    filter_dangerous: bool,
) -> Result<reqwest::Client, NetError> {
    build_http_client(
        config,
        if filter_dangerous {
            DnsPolicy::Filtered
        } else {
            DnsPolicy::Unrestricted
        },
    )
}

/// Builds an HTTP client whose DNS resolver rejects loopback, RFC1918 private,
/// CGNAT, link-local, and ULA destinations (anti-SSRF for untrusted public URLs).
pub fn public_http_client(config: &NetConfig) -> Result<reqwest::Client, NetError> {
    build_http_client(config, DnsPolicy::PublicOnly)
}

pub fn http_client(config: &NetConfig) -> Result<reqwest::Client, NetError> {
    build_http_client(config, DnsPolicy::Unrestricted)
}

fn map_tls_err(err: zenpie_x::tls::TlsError) -> NetError {
    match err {
        zenpie_x::tls::TlsError::RootCert(msg) => NetError::RootCert(msg),
        zenpie_x::tls::TlsError::Config(msg) => NetError::Tls(msg),
        other => NetError::Tls(other.to_string()),
    }
}

pub fn validate_net_config(config: &NetConfig) -> Result<(), NetError> {
    if !config.extra_roots_pem.is_empty() {
        let extra_roots: Vec<&[u8]> = config.extra_roots_pem.iter().map(Vec::as_slice).collect();
        let _ = zenpie_x::tls::validate_pem_roots(&extra_roots, true).map_err(map_tls_err)?;
    }
    let resolved = resolve_proxy_for_config(config);
    let _ = zenpie_x::proxy::try_apply_proxy_to_reqwest(reqwest::Client::builder(), &resolved)
        .map_err(|e| NetError::Proxy {
            url: e.url,
            reason: e.reason,
        })?;
    Ok(())
}

fn resolve_proxy_for_config(
    config: &NetConfig,
) -> std::borrow::Cow<'_, zenpie_x::proxy::ResolvedProxy> {
    if config.no_proxy {
        std::borrow::Cow::Owned(zenpie_x::proxy::ResolvedProxy::direct())
    } else if let Some(explicit) = &config.resolved_proxy {
        std::borrow::Cow::Borrowed(explicit)
    } else if let Some(net_cfg) = &config.network {
        std::borrow::Cow::Owned(zenpie_x::proxy::resolve_proxy(
            net_cfg,
            config.proxy.as_deref(),
        ))
    } else if let Some(url) = config
        .proxy
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let explicit_cfg = zenpie_x::proxy::NetworkConfig {
            no_proxy: String::new(),
            ..zenpie_x::proxy::NetworkConfig::default()
        };
        std::borrow::Cow::Owned(zenpie_x::proxy::resolve_proxy(&explicit_cfg, Some(url)))
    } else {
        let net_cfg = zenpie_x::proxy::load_default_network_config();
        std::borrow::Cow::Owned(zenpie_x::proxy::resolve_proxy(&net_cfg, None))
    }
}

fn build_http_client(
    config: &NetConfig,
    dns_policy: DnsPolicy,
) -> Result<reqwest::Client, NetError> {
    let tls = if config.extra_roots_pem.is_empty() {
        (*zenpie_x::tls::shared_client_config(config.webpki_roots, config.native_roots)
            .map_err(map_tls_err)?)
        .clone()
    } else {
        let extra_roots: Vec<&[u8]> = config.extra_roots_pem.iter().map(Vec::as_slice).collect();
        zenpie_x::tls::client_config_with_options(
            config.webpki_roots,
            config.native_roots,
            &extra_roots,
            true,
        )
        .map_err(map_tls_err)?
    };
    let builder = reqwest::Client::builder()
        .use_preconfigured_tls(tls)
        .connect_timeout(config.connect_timeout)
        .pool_idle_timeout(Duration::from_secs(90))
        .pool_max_idle_per_host(32)
        .user_agent(&config.user_agent)
        .redirect(match config.max_redirects {
            0 => reqwest::redirect::Policy::none(),
            n => reqwest::redirect::Policy::limited(n),
        });
    let resolved = resolve_proxy_for_config(config);
    let (mut builder, _) = zenpie_x::proxy::try_apply_proxy_to_reqwest(builder, &resolved)
        .map_err(|e| NetError::Proxy {
            url: e.url,
            reason: e.reason,
        })?;
    match dns_policy {
        DnsPolicy::Filtered => builder = builder.dns_resolver(Arc::new(OutboundDns)),
        DnsPolicy::PublicOnly => builder = builder.dns_resolver(Arc::new(PublicOnlyDns)),
        DnsPolicy::Unrestricted => {}
    }
    builder.build().map_err(|e| NetError::Build(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_destination_blocks_loopback_private_and_link_local() {
        for blocked in [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "::1",
            "fd00::1",
        ] {
            let ip: IpAddr = blocked.parse().expect("valid ip");
            assert!(!public_destination(ip), "{blocked} must not be public");
        }
        for allowed in ["1.1.1.1", "8.8.8.8", "2606:4700:4700::1111"] {
            let ip: IpAddr = allowed.parse().expect("valid ip");
            assert!(public_destination(ip), "{allowed} must be public");
        }
    }
}
