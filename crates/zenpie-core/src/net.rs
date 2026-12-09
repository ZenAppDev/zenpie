//! 纯 Rust 出站 HTTP 客户端（01-architecture.md D7 / §7，ADR-0004）。
//!
//! `reqwest`（关闭默认特性，`rustls-no-provider`）+ `rustls`（关闭默认特性）+ **`rustls-graviola`**
//! 纯 Rust `CryptoProvider`：整棵树没有 `ring` / `aws-lc-sys` / `openssl-sys`，`CC=/bin/false` 可构建。
//!
//! 关键点（零 C 依赖实测报告 §2）：必须显式 `use_preconfigured_tls`，否则 `reqwest` 会自己再挑一个 provider。

#[cfg(any(test, feature = "test-dns"))]
use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use thiserror::Error;

/// 构建客户端失败。
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum NetError {
    /// 根证书 PEM 无法解析或不被接受。
    #[error("根证书不合法：{0}")]
    RootCert(String),
    /// TLS 配置失败。
    #[error("TLS 配置失败：{0}")]
    Tls(String),
    /// 代理地址不合法。
    #[error("代理地址 `{url}` 不合法：{reason}")]
    Proxy {
        /// 代理地址。
        url: String,
        /// 原因。
        reason: String,
    },
    /// 客户端构建失败。
    #[error("HTTP 客户端构建失败：{0}")]
    Build(String),
}

/// 出站客户端配置。
#[derive(Debug, Clone)]
pub struct NetConfig {
    /// 显式代理：`http://`、`https://`、`socks5://`、`socks5h://`；`None` 时遵循统一网络配置与系统代理。
    pub proxy: Option<String>,
    /// 完全禁用代理（包括统一网络配置与环境变量）。
    pub no_proxy: bool,
    /// 可选显式传入的统一本机网络配置（`~/.zenpie/config/network.toml`）。
    ///
    /// - `Some(cfg)`：直接使用该配置，并在缺失自定义代理时回退 `self.proxy`；
    /// - `None`：若 `self.proxy` 为 `Some` 则优先使用显式 `self.proxy`（兼容旧调用与单 Peer 覆写）；
    ///   否则自动加载默认实例的 `config/network.toml`（缺失时按 `System` 解析环境变量与系统代理）。
    pub network: Option<zenpie_x::proxy::NetworkConfig>,
    /// 额外信任的根证书（PEM，可含多张），用于企业自签 CA。
    pub extra_roots_pem: Vec<Vec<u8>>,
    /// 是否加载系统根证书。
    pub native_roots: bool,
    /// 是否加载内置 Mozilla 根证书（`webpki-roots`）。
    pub webpki_roots: bool,
    /// 连接超时。
    pub connect_timeout: Duration,
    /// User-Agent。
    pub user_agent: String,
    /// 最多跟随的重定向次数。默认 `0`：插件出站不跟随重定向，3xx 原样交给插件，
    /// 下一跳由插件重新发起、重新经过 `http_allow_hosts` 白名单（否则上游可 302 到内网或白名单外主机）。
    pub max_redirects: usize,
    /// 测试用 DNS 解析结果注入；注入结果仍经过目标地址策略过滤。
    #[cfg(any(test, feature = "test-dns"))]
    pub dns_overrides: BTreeMap<String, Vec<IpAddr>>,
}

impl Default for NetConfig {
    fn default() -> Self {
        Self {
            proxy: None,
            no_proxy: false,
            network: None,
            extra_roots_pem: Vec::new(),
            native_roots: true,
            webpki_roots: true,
            connect_timeout: Duration::from_secs(10),
            user_agent: concat!("zenpie/", env!("CARGO_PKG_VERSION")).to_string(),
            max_redirects: 0,
            #[cfg(any(test, feature = "test-dns"))]
            dns_overrides: BTreeMap::new(),
        }
    }
}

/// 纯 Rust `CryptoProvider`（graviola）。
pub fn crypto_provider() -> Arc<rustls::crypto::CryptoProvider> {
    zenpie_x::tls::crypto_provider()
}

/// 按配置组装根证书库。
pub fn root_store(config: &NetConfig) -> Result<rustls::RootCertStore, NetError> {
    let mut store = if config.webpki_roots {
        zenpie_x::tls::webpki_root_store()
    } else {
        rustls::RootCertStore::empty()
    };
    if config.native_roots {
        // 系统证书库读失败不致命：容器里常常没有，webpki-roots 兜底。
        let native = rustls_native_certs::load_native_certs();
        for cert in native.certs {
            let _ = store.add(cert);
        }
    }
    for pem in &config.extra_roots_pem {
        let _ = zenpie_x::tls::add_pem_roots(&mut store, pem, true)
            .map_err(|e| NetError::RootCert(e.to_string()))?;
    }
    Ok(store)
}

/// 用 graviola provider 构建 `rustls` 客户端配置。
pub fn tls_config(config: &NetConfig) -> Result<rustls::ClientConfig, NetError> {
    let roots = root_store(config)?;
    zenpie_x::tls::client_config_with_roots(roots).map_err(|e| NetError::Tls(e.to_string()))
}

/// 判断直连目标地址是否属于公网，包含 IP 字面量与实际连接使用的 DNS 地址。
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

/// 判断是否属于允许显式授权访问的内网：仅 RFC1918 与 IPv6 ULA（`fc00::/7`）。
/// 回环、链路本地、CGNAT 与云元数据地址均不属于此范围。
pub fn private_network_destination(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => {
            let [a, b, ..] = ip.octets();
            a == 10 || a == 172 && (16..=31).contains(&b) || a == 192 && b == 168
        }
        IpAddr::V6(ip) => ip.segments()[0] & 0xfe00 == 0xfc00,
    }
}

#[derive(Debug)]
struct PublicDns {
    allow_private_networks: bool,
    #[cfg(any(test, feature = "test-dns"))]
    overrides: Arc<BTreeMap<String, Vec<IpAddr>>>,
}

impl reqwest::dns::Resolve for PublicDns {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_owned();
        let allow_private_networks = self.allow_private_networks;
        #[cfg(any(test, feature = "test-dns"))]
        let overrides = self.overrides.clone();
        Box::pin(async move {
            #[cfg(any(test, feature = "test-dns"))]
            let resolved: Vec<SocketAddr> = if let Some(ips) = overrides.get(&host) {
                ips.iter()
                    .copied()
                    .map(|ip| SocketAddr::new(ip, 0))
                    .collect()
            } else {
                tokio::net::lookup_host((host.as_str(), 0)).await?.collect()
            };
            #[cfg(not(any(test, feature = "test-dns")))]
            let resolved: Vec<SocketAddr> =
                tokio::net::lookup_host((host.as_str(), 0)).await?.collect();
            let addrs: Vec<_> = resolved
                .into_iter()
                .filter(|address| {
                    public_destination(address.ip())
                        || allow_private_networks && private_network_destination(address.ip())
                })
                .collect();
            if addrs.is_empty() {
                let message = if allow_private_networks {
                    "主机未解析到公网或 RFC1918/ULA 地址"
                } else {
                    "主机未解析到允许的公网地址"
                };
                return Err(std::io::Error::other(message).into());
            }
            Ok(Box::new(addrs.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DnsPolicy {
    PublicOnly,
    PrivateNetworks,
    Unrestricted,
}

/// 构建网关插件的出站客户端。直连时由连接器使用复核过的 DNS 地址。代理代解析的目标由代理策略约束。
pub fn plugin_http_client(
    config: &NetConfig,
    public_only: bool,
) -> Result<reqwest::Client, NetError> {
    build_http_client(
        config,
        if public_only {
            DnsPolicy::PublicOnly
        } else {
            DnsPolicy::Unrestricted
        },
    )
}

/// 构建已确认 provider 的内网客户端：额外放行 RFC1918 与 IPv6 ULA，继续拒绝回环和链路本地地址。
pub fn plugin_private_network_http_client(config: &NetConfig) -> Result<reqwest::Client, NetError> {
    build_http_client(config, DnsPolicy::PrivateNetworks)
}

/// 构建出站 `reqwest` 客户端。
pub fn http_client(config: &NetConfig) -> Result<reqwest::Client, NetError> {
    build_http_client(config, DnsPolicy::Unrestricted)
}

fn build_http_client(
    config: &NetConfig,
    dns_policy: DnsPolicy,
) -> Result<reqwest::Client, NetError> {
    let builder = reqwest::Client::builder()
        .use_preconfigured_tls(tls_config(config)?)
        .connect_timeout(config.connect_timeout)
        .user_agent(config.user_agent.clone())
        .redirect(match config.max_redirects {
            0 => reqwest::redirect::Policy::none(),
            n => reqwest::redirect::Policy::limited(n),
        });
    let resolved = if config.no_proxy {
        zenpie_x::proxy::ResolvedProxy::direct()
    } else if let Some(net_cfg) = &config.network {
        zenpie_x::proxy::resolve_proxy(net_cfg, config.proxy.as_deref())
    } else if let Some(url) = config
        .proxy
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        zenpie_x::proxy::resolve_proxy(&zenpie_x::proxy::NetworkConfig::default(), Some(url))
    } else {
        let net_cfg = zenpie_x::proxy::load_default_network_config();
        zenpie_x::proxy::resolve_proxy(&net_cfg, None)
    };
    let (mut builder, has_effective_proxy) =
        zenpie_x::proxy::try_apply_proxy_to_reqwest(builder, &resolved).map_err(|e| {
            NetError::Proxy {
                url: e.url,
                reason: e.reason,
            }
        })?;
    if !has_effective_proxy && dns_policy != DnsPolicy::Unrestricted {
        builder = builder.dns_resolver(Arc::new(PublicDns {
            allow_private_networks: dns_policy == DnsPolicy::PrivateNetworks,
            #[cfg(any(test, feature = "test-dns"))]
            overrides: Arc::new(config.dns_overrides.clone()),
        }));
    }
    builder.build().map_err(|e| NetError::Build(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_with_graviola_and_rejects_bad_inputs() {
        let cfg = NetConfig {
            native_roots: false,
            ..NetConfig::default()
        };
        http_client(&cfg).expect("默认配置可构建");
        let socks = NetConfig {
            proxy: Some("socks5h://127.0.0.1:1080".into()),
            ..cfg.clone()
        };
        http_client(&socks).expect("socks5h 代理可构建");
        let bad_proxy = NetConfig {
            proxy: Some("::not a url::".into()),
            ..cfg.clone()
        };
        assert!(matches!(
            http_client(&bad_proxy),
            Err(NetError::Proxy { .. })
        ));
        let bad_pem = NetConfig {
            extra_roots_pem: vec![b"not pem".to_vec()],
            ..cfg.clone()
        };
        assert!(matches!(http_client(&bad_pem), Err(NetError::RootCert(_))));

        // 显式传入 NetworkConfig：Direct 压过旧 proxy 字段，Custom 校验非法 URL
        let direct_over_legacy = NetConfig {
            proxy: Some("::not a url::".into()),
            network: Some(zenpie_x::proxy::NetworkConfig {
                mode: zenpie_x::proxy::ProxyMode::Direct,
                ..zenpie_x::proxy::NetworkConfig::default()
            }),
            ..cfg.clone()
        };
        plugin_http_client(&direct_over_legacy, true).expect("Direct 模式压过旧 proxy 且可构建");

        let custom_ok = NetConfig {
            network: Some(zenpie_x::proxy::NetworkConfig {
                mode: zenpie_x::proxy::ProxyMode::Custom,
                http_proxy: Some("http://127.0.0.1:7897".into()),
                https_proxy: Some("http://127.0.0.1:7897".into()),
                all_proxy: None,
                no_proxy: "localhost,127.0.0.1".into(),
            }),
            ..cfg.clone()
        };
        plugin_http_client(&custom_ok, true).expect("Custom 代理客户端可构建");

        let custom_bad = NetConfig {
            network: Some(zenpie_x::proxy::NetworkConfig {
                mode: zenpie_x::proxy::ProxyMode::Custom,
                all_proxy: Some("::bad::".into()),
                ..zenpie_x::proxy::NetworkConfig::default()
            }),
            ..cfg
        };
        assert!(matches!(
            http_client(&custom_bad),
            Err(NetError::Proxy { .. })
        ));
    }

    #[tokio::test]
    async fn private_dns_accepts_only_rfc1918_and_ula() {
        use reqwest::dns::Resolve as _;

        let injected = [
            "8.8.8.8",
            "10.58.131.197",
            "172.16.1.10",
            "192.168.1.10",
            "fd12:3456::1",
            "127.0.0.1",
            "::1",
            "169.254.169.254",
            "fe80::1",
            "100.64.0.1",
        ]
        .map(|ip| ip.parse::<IpAddr>().expect("IP"));
        let overrides = Arc::new(BTreeMap::from([(
            "ada.internal.test".to_string(),
            injected.to_vec(),
        )]));
        let resolver = PublicDns {
            allow_private_networks: true,
            overrides: Arc::clone(&overrides),
        };
        let resolved: Vec<_> = resolver
            .resolve("ada.internal.test".parse().expect("DNS name"))
            .await
            .expect("private DNS")
            .map(|address| address.ip())
            .collect();
        assert_eq!(
            resolved,
            [
                "8.8.8.8",
                "10.58.131.197",
                "172.16.1.10",
                "192.168.1.10",
                "fd12:3456::1",
            ]
            .map(|ip| ip.parse::<IpAddr>().expect("IP"))
        );

        let strict = PublicDns {
            allow_private_networks: false,
            overrides,
        };
        let resolved: Vec<_> = strict
            .resolve("ada.internal.test".parse().expect("DNS name"))
            .await
            .expect("public DNS")
            .map(|address| address.ip())
            .collect();
        assert_eq!(resolved, ["8.8.8.8".parse::<IpAddr>().expect("IP")]);
    }
}
