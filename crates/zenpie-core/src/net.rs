//! 纯 Rust 出站 HTTP 客户端（零 C 约束见 ADR-0021）。
//!
//! `reqwest`（关闭默认特性，`rustls-no-provider`）+ `zenpie_x::tls`（`rustls` + **`rustls-graviola`**
//! 纯 Rust `CryptoProvider`）：整棵树没有 `ring` / `aws-lc-sys` / `openssl-sys`，`CC=/bin/false` 可构建。
//!
//! 关键点（零 C 依赖实测的教训）：必须显式 `use_preconfigured_tls`，否则 `reqwest` 会自己再挑一个 provider。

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
    /// 可选已按作用域解析完成的代理覆写（优先级高于 `network` 与 `proxy`，仅在 `no_proxy == false` 时生效）。
    pub resolved_proxy: Option<zenpie_x::proxy::ResolvedProxy>,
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
            resolved_proxy: None,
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

/// 判断是否属于允许访问的内网或本机回环地址：RFC1918（`10/8`、`172.16/12`、`192.168/16`）、
/// CGNAT/Tailscale（`100.64/10`）、IPv6 ULA（`fc00::/7`）与回环（`127.0.0.0/8`、`::1`）。
/// 云元数据（`169.254.0.0/16`）、链路本地（`fe80::/10`）、多播与 `0.0.0.0` 均不属于此范围。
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

/// 判断目标地址是否属于允许出站访问的网络范围（公网、RFC1918、CGNAT/Tailscale、IPv6 ULA 与回环）。
/// 继续阻止云元数据（`169.254.0.0/16`）、链路本地（`fe80::/10`）、多播与 `0.0.0.0`/`::`。
pub fn allowed_outbound_destination(ip: IpAddr) -> bool {
    public_destination(ip) || private_network_destination(ip)
}

#[derive(Debug)]
struct OutboundDns {
    #[cfg(any(test, feature = "test-dns"))]
    overrides: Arc<BTreeMap<String, Vec<IpAddr>>>,
}

impl reqwest::dns::Resolve for OutboundDns {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_owned();
        #[cfg(any(test, feature = "test-dns"))]
        let overrides = self.overrides.clone();
        Box::pin(async move {
            #[cfg(any(test, feature = "test-dns"))]
            let addrs: Vec<SocketAddr> = if let Some(ips) = overrides.get(&host) {
                ips.iter()
                    .copied()
                    .filter(|ip| allowed_outbound_destination(*ip))
                    .map(|ip| SocketAddr::new(ip, 0))
                    .collect()
            } else {
                tokio::net::lookup_host((host.as_str(), 0))
                    .await?
                    .filter(|address| allowed_outbound_destination(address.ip()))
                    .collect()
            };
            #[cfg(not(any(test, feature = "test-dns")))]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DnsPolicy {
    Filtered,
    Unrestricted,
}

/// 构建网关插件的出站客户端。直连时由连接器过滤危险不可路由地址（云元数据、链路本地、多播与 `0.0.0.0`），
/// 放行公网、RFC1918、CGNAT/Tailscale、IPv6 ULA 与回环地址。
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

/// 构建内网出站客户端（与 [`plugin_http_client`] 保持一致的公网/内网/回环放行策略，继续拒绝云元数据、链路本地、多播与 `0.0.0.0`）。
pub fn plugin_private_network_http_client(config: &NetConfig) -> Result<reqwest::Client, NetError> {
    build_http_client(config, DnsPolicy::Filtered)
}

/// 构建出站 `reqwest` 客户端。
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
        .user_agent(&config.user_agent)
        .redirect(match config.max_redirects {
            0 => reqwest::redirect::Policy::none(),
            n => reqwest::redirect::Policy::limited(n),
        });
    let resolved: std::borrow::Cow<'_, zenpie_x::proxy::ResolvedProxy> = if config.no_proxy {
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
    };
    let (mut builder, _) = zenpie_x::proxy::try_apply_proxy_to_reqwest(builder, &resolved)
        .map_err(|e| NetError::Proxy {
            url: e.url,
            reason: e.reason,
        })?;
    if dns_policy != DnsPolicy::Unrestricted {
        builder = builder.dns_resolver(Arc::new(OutboundDns {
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

        // 显式传入 NetworkConfig：Direct 压过旧 proxy 字段，命名代理校验非法 URL
        let direct_over_legacy = NetConfig {
            proxy: Some("::not a url::".into()),
            network: Some(zenpie_x::proxy::NetworkConfig {
                default_target: zenpie_x::proxy::ProxyTarget::Direct,
                ..zenpie_x::proxy::NetworkConfig::default()
            }),
            ..cfg.clone()
        };
        plugin_http_client(&direct_over_legacy, true).expect("Direct 模式压过旧 proxy 且可构建");

        let custom_ok = NetConfig {
            network: Some(zenpie_x::proxy::NetworkConfig {
                default_target: zenpie_x::proxy::ProxyTarget::Profile("corp".into()),
                proxies: vec![zenpie_x::proxy::ProxyProfile {
                    id: "corp".into(),
                    name: "Corp".into(),
                    url: "http://127.0.0.1:7897".into(),
                    no_proxy: None,
                }],
                no_proxy: "localhost,127.0.0.1".into(),
                ..zenpie_x::proxy::NetworkConfig::default()
            }),
            ..cfg.clone()
        };
        plugin_http_client(&custom_ok, true).expect("命名代理客户端可构建");

        let custom_bad = NetConfig {
            network: Some(zenpie_x::proxy::NetworkConfig {
                default_target: zenpie_x::proxy::ProxyTarget::Profile("bad".into()),
                proxies: vec![zenpie_x::proxy::ProxyProfile {
                    id: "bad".into(),
                    name: "Bad".into(),
                    url: "::bad::".into(),
                    no_proxy: None,
                }],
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
    async fn outbound_dns_allows_public_intranet_loopback_and_blocks_metadata_link_local() {
        use reqwest::dns::Resolve as _;

        let injected = [
            "8.8.8.8",
            "10.58.131.197",
            "172.16.1.10",
            "192.168.1.10",
            "100.64.0.1",
            "fd12:3456::1",
            "127.0.0.1",
            "::1",
            "169.254.169.254",
            "::ffff:169.254.169.254",
            "0.0.0.0",
            "224.0.0.1",
            "fe80::1",
            "ff02::1",
        ]
        .map(|ip| ip.parse::<IpAddr>().expect("IP"));
        let overrides = Arc::new(BTreeMap::from([
            ("ada.internal.test".to_string(), injected.to_vec()),
            (
                "meta.bad.test".to_string(),
                vec![
                    "169.254.169.254".parse::<IpAddr>().expect("IP"),
                    "fe80::1".parse::<IpAddr>().expect("IP"),
                    "0.0.0.0".parse::<IpAddr>().expect("IP"),
                ],
            ),
        ]));
        let resolver = OutboundDns { overrides };
        let resolved: Vec<_> = resolver
            .resolve("ada.internal.test".parse().expect("DNS name"))
            .await
            .expect("outbound DNS")
            .map(|address| address.ip())
            .collect();
        assert_eq!(
            resolved,
            [
                "8.8.8.8",
                "10.58.131.197",
                "172.16.1.10",
                "192.168.1.10",
                "100.64.0.1",
                "fd12:3456::1",
                "127.0.0.1",
                "::1",
            ]
            .map(|ip| ip.parse::<IpAddr>().expect("IP"))
        );

        assert!(
            resolver
                .resolve("meta.bad.test".parse().expect("DNS name"))
                .await
                .is_err(),
            "云元数据、链路本地与 0.0.0.0 必须继续拒绝"
        );
    }

    #[tokio::test]
    async fn outbound_dns_blocks_metadata_even_when_proxy_is_active_and_bypassed_by_no_proxy() {
        let net_cfg = zenpie_x::proxy::NetworkConfig {
            default_target: zenpie_x::proxy::ProxyTarget::Profile("corp".into()),
            proxies: vec![zenpie_x::proxy::ProxyProfile {
                id: "corp".into(),
                name: "Corp".into(),
                url: "http://127.0.0.1:9".into(),
                no_proxy: None,
            }],
            no_proxy: "meta.bypass.test".into(),
            ..zenpie_x::proxy::NetworkConfig::default()
        }
        .normalized();
        let cfg = NetConfig {
            native_roots: false,
            network: Some(net_cfg),
            dns_overrides: BTreeMap::from([(
                "meta.bypass.test".to_string(),
                vec!["169.254.169.254".parse::<IpAddr>().expect("IP")],
            )]),
            ..NetConfig::default()
        };
        let client = plugin_http_client(&cfg, true).expect("plugin client with proxy");
        let err = client
            .get("http://meta.bypass.test:80/latest/meta-data/")
            .send()
            .await
            .expect_err("no_proxy 旁路主机解析到 169.254.169.254 必须被 OutboundDns 拦截");
        let chain = format!("{err:?}");
        assert!(
            chain.contains("主机未解析到允许的公网、内网或回环地址"),
            "期望 OutboundDns 拦截，实得：{chain}"
        );
    }
}
