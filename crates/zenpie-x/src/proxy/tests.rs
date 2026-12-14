use crate::dirs::Dirs;

use super::detect::{ProxyEndpoints, parse_macos_scutil_proxy, parse_windows_internet_settings};
use super::*;

#[test]
fn network_config_load_save_roundtrip_and_0600_on_unix() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dirs = Dirs::under(tmp.path());
    dirs.ensure().expect("ensure");

    let initial = load_network_config(&dirs).expect("default load");
    assert_eq!(initial.default_target, ProxyTarget::System);
    assert!(load_network_config_if_exists(&dirs).expect("opt").is_none());

    let cfg = NetworkConfig {
        default_target: ProxyTarget::Profile("local".into()),
        proxies: vec![ProxyProfile {
            id: " local ".into(),
            name: " Local Proxy ".into(),
            url: " http://user:secret@127.0.0.1:7897 ".into(),
            no_proxy: Some("   ".into()),
        }],
        no_proxy: "localhost, 127.0.0.1, .local".into(),
        ..NetworkConfig::default()
    };
    save_network_config(&dirs, &cfg).expect("save");
    let path = dirs.network_config_path();
    assert!(path.is_file());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    let loaded = load_network_config(&dirs).expect("reload");
    assert_eq!(loaded.default_target, ProxyTarget::Profile("local".into()));
    assert_eq!(loaded.proxies.len(), 1);
    assert_eq!(loaded.proxies[0].id, "local");
    assert_eq!(loaded.proxies[0].name, "Local Proxy");
    assert_eq!(loaded.proxies[0].url, "http://user:secret@127.0.0.1:7897");
    assert_eq!(loaded.proxies[0].no_proxy, None);
    assert_eq!(loaded.no_proxy, "localhost, 127.0.0.1, .local");
    assert!(load_network_config_if_exists(&dirs).expect("opt").is_some());

    let bad = NetworkConfig {
        default_target: ProxyTarget::Profile("bad".into()),
        proxies: vec![ProxyProfile {
            id: "bad".into(),
            name: "Bad".into(),
            url: "::not a url::".into(),
            no_proxy: None,
        }],
        ..NetworkConfig::default()
    };
    assert!(save_network_config(&dirs, &bad).is_err());
}

#[test]
fn windows_proxy_registry_parsing_handles_single_per_scheme_and_override() {
    let reg_single = r#"
HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Internet Settings
    ProxyEnable    REG_DWORD    0x1
    ProxyServer    REG_SZ    127.0.0.1:7897
    ProxyOverride    REG_SZ    localhost;127.*;192.168.*;*.local;<local>
"#;
    let s = parse_windows_internet_settings(reg_single, None).expect("enabled");
    assert_eq!(s.all.as_deref(), Some("http://127.0.0.1:7897"));
    let np = s.no_proxy.as_deref().expect("no_proxy");
    assert!(np.contains("localhost"));
    assert!(np.contains("127.0.0.0/8"));
    assert!(np.contains("192.168.0.0/16"));
    assert!(np.contains(".local"));
    assert!(np.contains("127.0.0.1"));
    assert!(reqwest::NoProxy::from_string(np).is_some());

    let reg_split = r#"
HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Internet Settings
    ProxyEnable    REG_DWORD    0x1
    ProxyServer    REG_SZ    http=127.0.0.1:8080;https=127.0.0.1:8443;socks=127.0.0.1:1080
"#;
    let s2 = parse_windows_internet_settings(reg_split, Some("example.internal")).expect("split");
    assert_eq!(s2.http.as_deref(), Some("http://127.0.0.1:8080"));
    assert_eq!(s2.https.as_deref(), Some("http://127.0.0.1:8443"));
    assert_eq!(s2.all.as_deref(), Some("socks5h://127.0.0.1:1080"));
    assert_eq!(s2.no_proxy.as_deref(), Some("example.internal"));

    let reg_off = r#"
HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Internet Settings
    ProxyEnable    REG_DWORD    0x0
    ProxyServer    REG_SZ    127.0.0.1:7897
"#;
    assert!(parse_windows_internet_settings(reg_off, None).is_none());
}

#[test]
fn macos_scutil_proxy_parser_handles_http_https_socks_and_exceptions() {
    let scutil = r#"
<dictionary> {
  ExceptionsList : <array> {
    0 : *.local
    1 : 169.254/16
    2 : localhost
    3 : 127.0.0.1
  }
  FTPPassive : 1
  HTTPEnable : 1
  HTTPPort : 7897
  HTTPProxy : 127.0.0.1
  HTTPSEnable : 1
  HTTPSPort : 7897
  HTTPSProxy : 127.0.0.1
  SOCKSEnable : 1
  SOCKSPort : 7898
  SOCKSProxy : ::1
}
"#;
    let parsed = parse_macos_scutil_proxy(scutil, Some("corp.internal")).expect("parsed");
    assert_eq!(parsed.http.as_deref(), Some("http://127.0.0.1:7897"));
    assert_eq!(parsed.https.as_deref(), Some("http://127.0.0.1:7897"));
    assert_eq!(parsed.all.as_deref(), Some("socks5h://[::1]:7898"));
    let np = parsed.no_proxy.as_deref().expect("no_proxy");
    assert!(np.contains(".local"));
    assert!(np.contains("169.254.0.0/16"));
    assert!(np.contains("localhost"));
    assert!(np.contains("corp.internal"));
    assert!(reqwest::NoProxy::from_string(np).is_some());

    let disabled = r#"
<dictionary> {
  HTTPEnable : 0
  HTTPProxy : 127.0.0.1
  HTTPPort : 7897
}
"#;
    assert!(parse_macos_scutil_proxy(disabled, None).is_none());
}

#[test]
fn precedence_direct_over_custom_over_system_and_no_proxy_rules() {
    let env = ProxyEndpoints {
        http: Some("http://env-proxy:8080".into()),
        https: Some("http://env-proxy:8080".into()),
        all: None,
        no_proxy: Some("env.local".into()),
    };
    let os = (
        "macos-scutil",
        ProxyEndpoints {
            http: None,
            https: None,
            all: Some("http://os-proxy:7897".into()),
            no_proxy: Some(".local".into()),
        },
    );

    let direct_cfg = NetworkConfig {
        default_target: ProxyTarget::Direct,
        proxies: vec![ProxyProfile {
            id: "socks".into(),
            name: "Socks".into(),
            url: "socks5h://127.0.0.1:1080".into(),
            no_proxy: None,
        }],
        no_proxy: "localhost".into(),
        ..NetworkConfig::default()
    };
    let r_direct =
        resolve_proxy_with_sources(&direct_cfg, Some("http://legacy:9000"), &env, Some(&os));
    assert!(r_direct.is_direct());
    assert!(!r_direct.has_proxy());
    assert_eq!(r_direct.source, "direct");

    let custom_cfg = NetworkConfig {
        default_target: ProxyTarget::Profile("corp".into()),
        proxies: vec![ProxyProfile {
            id: "corp".into(),
            name: "Corp".into(),
            url: "http://user:pw@custom-https:8443".into(),
            no_proxy: Some("localhost;*.corp.local".into()),
        }],
        no_proxy: "10.*".into(),
        ..NetworkConfig::default()
    };
    let r_custom =
        resolve_proxy_with_sources(&custom_cfg, Some("http://legacy:9000"), &env, Some(&os));
    assert_eq!(r_custom.mode, ProxyMode::Custom);
    assert_eq!(r_custom.source, "profile:corp");
    assert_eq!(r_custom.http, None);
    assert_eq!(r_custom.https, None);
    assert_eq!(
        r_custom.all.as_deref(),
        Some("http://user:pw@custom-https:8443")
    );
    assert_eq!(
        r_custom.no_proxy.as_deref(),
        Some("localhost,.corp.local,10.0.0.0/8")
    );
    let summary = r_custom.summary_redacted().expect("summary");
    assert!(!summary.contains("pw"), "密码必须脱敏：{summary}");
    assert!(summary.contains("user:***@custom-https:8443"));

    let sys_cfg = NetworkConfig {
        default_target: ProxyTarget::System,
        no_proxy: ".extra.local".into(),
        ..NetworkConfig::default()
    };
    let r_fb = resolve_proxy_with_sources(&sys_cfg, Some("http://legacy:9000"), &env, Some(&os));
    assert_eq!(r_fb.source, "fallback");
    assert_eq!(r_fb.all.as_deref(), Some("http://legacy:9000"));
    assert_eq!(r_fb.no_proxy.as_deref(), Some(".extra.local,env.local"));

    let r_env = resolve_proxy_with_sources(&sys_cfg, None, &env, Some(&os));
    assert_eq!(r_env.source, "env");
    assert_eq!(r_env.http.as_deref(), Some("http://env-proxy:8080"));
    assert_eq!(r_env.no_proxy.as_deref(), Some("env.local,.extra.local"));

    let empty_env = ProxyEndpoints::default();
    let r_os = resolve_proxy_with_sources(&sys_cfg, None, &empty_env, Some(&os));
    assert_eq!(r_os.source, "macos-scutil");
    assert_eq!(r_os.all.as_deref(), Some("http://os-proxy:7897"));
    assert_eq!(r_os.no_proxy.as_deref(), Some(".local,.extra.local"));

    let r_none = resolve_proxy_with_sources(&sys_cfg, None, &empty_env, None);
    assert_eq!(r_none.source, "none");
    assert!(!r_none.has_proxy());
}

#[tokio::test]
async fn test_proxy_connectivity_against_local_http_server() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let mut buf = [0u8; 512];
        let _ = stream.read(&mut buf).await;
        let _ = stream
            .write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await;
    });

    let cfg = NetworkConfig {
        default_target: ProxyTarget::Direct,
        ..NetworkConfig::default()
    };
    let res = test_proxy_connectivity(&cfg, &format!("http://{addr}/ping"))
        .await
        .expect("connectivity ok");
    assert_eq!(res.status, 204);
    assert_eq!(res.mode, ProxyMode::Direct);
    assert_eq!(res.source, "direct");
    assert_eq!(res.effective_proxy, None);
    server.await.expect("server");

    assert!(
        test_proxy_connectivity(&cfg, "ftp://example.com")
            .await
            .is_err()
    );
}

#[tokio::test]
async fn test_proxy_connectivity_covers_proxy_pass_407_502_custom_mismatch_and_dead_proxy() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn spawn_one_shot_http(status_line: &'static str) -> std::net::SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock proxy");
        let addr = listener.local_addr().expect("local addr");
        tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf).await;
                let reply =
                    format!("{status_line}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                let _ = stream.write_all(reply.as_bytes()).await;
            }
        });
        addr
    }

    let proxy_200 = spawn_one_shot_http("HTTP/1.1 200 OK").await;
    let ok_cfg = NetworkConfig {
        default_target: ProxyTarget::Profile("main".into()),
        proxies: vec![ProxyProfile {
            id: "main".into(),
            name: "Main".into(),
            url: format!("http://alice:topsecret@{proxy_200}"),
            no_proxy: None,
        }],
        no_proxy: "localhost,127.0.0.1".into(),
        ..NetworkConfig::default()
    };
    let ok_res = test_proxy_connectivity(&ok_cfg, "http://probe.example.test/health")
        .await
        .expect("200 via mock proxy must pass");
    assert_eq!(ok_res.status, 200);
    assert_eq!(ok_res.mode, ProxyMode::Custom);
    assert_eq!(ok_res.source, "profile:main");
    assert_eq!(
        ok_res.effective_proxy,
        Some(format!("http://alice:***@{proxy_200}"))
    );

    let proxy_407 = spawn_one_shot_http("HTTP/1.1 407 Proxy Authentication Required").await;
    let cfg_407 = NetworkConfig {
        default_target: ProxyTarget::Profile("auth".into()),
        proxies: vec![ProxyProfile {
            id: "auth".into(),
            name: "Auth".into(),
            url: format!("http://{proxy_407}"),
            no_proxy: None,
        }],
        ..NetworkConfig::default()
    };
    let err_407 = test_proxy_connectivity(&cfg_407, "http://probe.example.test/auth")
        .await
        .expect_err("HTTP 407 must fail");
    assert!(err_407.contains("407"), "unexpected 407 msg: {err_407}");

    let proxy_502 = spawn_one_shot_http("HTTP/1.1 502 Bad Gateway").await;
    let cfg_502 = NetworkConfig {
        default_target: ProxyTarget::Profile("badgw".into()),
        proxies: vec![ProxyProfile {
            id: "badgw".into(),
            name: "BadGw".into(),
            url: format!("http://{proxy_502}"),
            no_proxy: None,
        }],
        ..NetworkConfig::default()
    };
    let err_502 = test_proxy_connectivity(&cfg_502, "http://probe.example.test/badgw")
        .await
        .expect_err("HTTP 502 must fail");
    assert!(err_502.contains("502"), "unexpected 502 msg: {err_502}");

    let bypass_custom = NetworkConfig {
        default_target: ProxyTarget::Profile("bypass".into()),
        proxies: vec![ProxyProfile {
            id: "bypass".into(),
            name: "Bypass".into(),
            url: format!("http://{proxy_200}"),
            no_proxy: None,
        }],
        no_proxy: "localhost,127.0.0.1,.internal.test".into(),
        ..NetworkConfig::default()
    };
    let err_bypass = test_proxy_connectivity(&bypass_custom, "http://api.internal.test/ping")
        .await
        .expect_err("no_proxy bypassed target in Custom mode must fail");
    assert!(
        err_bypass.contains("no_proxy"),
        "unexpected bypass msg: {err_bypass}"
    );

    let closed_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral");
    let dead_addr = closed_listener.local_addr().expect("dead addr");
    drop(closed_listener);
    let dead_cfg = NetworkConfig {
        default_target: ProxyTarget::Profile("dead".into()),
        proxies: vec![ProxyProfile {
            id: "dead".into(),
            name: "Dead".into(),
            url: format!("http://{dead_addr}"),
            no_proxy: None,
        }],
        ..NetworkConfig::default()
    };
    let err_dead = test_proxy_connectivity(&dead_cfg, "http://probe.example.test/dead")
        .await
        .expect_err("dead proxy must fail");
    assert!(
        err_dead.contains("连接测试地址失败"),
        "unexpected dead proxy msg: {err_dead}"
    );

    let fallback_proxy = spawn_one_shot_http("HTTP/1.1 200 OK").await;
    let sys_cfg = NetworkConfig::default();
    let fb_res = test_proxy_connectivity_with_fallback(
        &sys_cfg,
        Some(&format!("http://bob:pw123@{fallback_proxy}")),
        "http://probe.example.test/fb",
    )
    .await
    .expect("fallback proxy pass");
    assert_eq!(fb_res.status, 200);
    assert_eq!(fb_res.source, "fallback");
    assert_eq!(
        fb_res.effective_proxy,
        Some(format!("http://bob:***@{fallback_proxy}"))
    );
}

#[test]
fn multi_proxy_table_toml_roundtrip_validation_and_scope_precedence() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dirs = Dirs::under(tmp.path());
    dirs.ensure().expect("ensure");

    let cfg = NetworkConfig {
        no_proxy: DEFAULT_NO_PROXY.into(),
        default_target: ProxyTarget::Profile("corp".into()),
        proxies: vec![
            ProxyProfile {
                id: "corp".into(),
                name: "Company Gateway".into(),
                url: "http://corp-user:secret1@10.0.0.10:8080".into(),
                no_proxy: Some(".corp.internal".into()),
            },
            ProxyProfile {
                id: "us-edge".into(),
                name: "Overseas SOCKS5".into(),
                url: "socks5h://edge:secret2@127.0.0.1:7898".into(),
                no_proxy: None,
            },
        ],
        scopes: NetworkScopeRoutes {
            ota_update: ProxyTarget::Profile("us-edge".into()),
            git_sync: ProxyTarget::Direct,
            plugin_registry: ProxyTarget::Profile("us-edge".into()),
            mcp_and_tools: ProxyTarget::Inherit,
        },
        provider_routes: BTreeMap::from([
            (
                "provider-std/openai".into(),
                ProxyTarget::Profile("us-edge".into()),
            ),
            ("provider-std".into(), ProxyTarget::Direct),
            ("ollama".into(), ProxyTarget::Direct),
        ]),
        agent_routes: BTreeMap::from([("claude-code".into(), ProxyTarget::Direct)]),
        plugin_routes: BTreeMap::from([(
            "tools-git-sync".into(),
            ProxyTarget::Profile("us-edge".into()),
        )]),
    };

    save_network_config(&dirs, &cfg).expect("save multi-proxy network.toml");
    let loaded = load_network_config(&dirs).expect("reload multi-proxy network.toml");
    assert_eq!(loaded, cfg.normalized());

    // Precedence: Inference (agent > plugin/provider > plugin > provider > default_target)
    let r_agent = loaded.resolve_for_scope(ProxyScope::Inference {
        agent_id: Some("claude-code"),
        plugin_id: "provider-std",
        provider_id: Some("openai"),
    });
    assert!(r_agent.is_direct());
    assert_eq!(r_agent.source, "direct");

    let r_composite = loaded.resolve_for_scope(ProxyScope::Inference {
        agent_id: Some("codex"),
        plugin_id: "provider-std",
        provider_id: Some("openai"),
    });
    assert_eq!(r_composite.source, "profile:us-edge");
    assert_eq!(
        r_composite.all.as_deref(),
        Some("socks5h://edge:secret2@127.0.0.1:7898")
    );
    let summary = r_composite.summary_redacted().expect("redacted summary");
    assert!(!summary.contains("secret2"));
    assert!(summary.contains("edge:***@127.0.0.1:7898"));

    let r_plugin = loaded.resolve_for_scope(ProxyScope::Inference {
        agent_id: None,
        plugin_id: "provider-std",
        provider_id: Some("anthropic"),
    });
    assert!(r_plugin.is_direct());

    let r_provider_only = loaded.resolve_for_scope(ProxyScope::Inference {
        agent_id: None,
        plugin_id: "provider-custom",
        provider_id: Some("ollama"),
    });
    assert!(r_provider_only.is_direct());

    let r_default = loaded.resolve_for_scope(ProxyScope::Inference {
        agent_id: None,
        plugin_id: "provider-deepseek",
        provider_id: Some("deepseek"),
    });
    assert_eq!(r_default.source, "profile:corp");
    assert!(
        r_default
            .no_proxy
            .as_deref()
            .is_some_and(|np| np.contains(".corp.internal") && np.contains("127.0.0.1"))
    );

    // Scopes: GitSync (plugin_routes > scopes.git_sync), OTA, PluginRegistry, McpAndTools
    let r_sync_override = loaded.resolve_for_scope(ProxyScope::GitSync {
        plugin_id: Some("tools-git-sync"),
    });
    assert_eq!(r_sync_override.source, "profile:us-edge");

    let r_sync_scope = loaded.resolve_for_scope(ProxyScope::GitSync {
        plugin_id: Some("other-sync"),
    });
    assert!(r_sync_scope.is_direct());

    let r_ota = loaded.resolve_for_scope(ProxyScope::OtaUpdate);
    assert_eq!(r_ota.source, "profile:us-edge");

    let r_reg = loaded.resolve_for_scope(ProxyScope::PluginRegistry);
    assert_eq!(r_reg.source, "profile:us-edge");

    let r_mcp = loaded.resolve_for_scope(ProxyScope::McpAndTools {
        plugin_id: Some("mcp-hub"),
    });
    assert_eq!(r_mcp.source, "profile:corp");

    // Validation errors: duplicate id, invalid id, dangling profile ref
    let dup = NetworkConfig {
        proxies: vec![
            ProxyProfile {
                id: "dup".into(),
                name: "A".into(),
                url: "http://127.0.0.1:7897".into(),
                no_proxy: None,
            },
            ProxyProfile {
                id: "dup".into(),
                name: "B".into(),
                url: "http://127.0.0.1:7898".into(),
                no_proxy: None,
            },
        ],
        ..NetworkConfig::default()
    };
    assert!(dup.validate().is_err());

    let bad_id = NetworkConfig {
        proxies: vec![ProxyProfile {
            id: "bad:id".into(),
            name: "Bad".into(),
            url: "http://127.0.0.1:7897".into(),
            no_proxy: None,
        }],
        ..NetworkConfig::default()
    };
    assert!(bad_id.validate().is_err());

    let dangling = NetworkConfig {
        scopes: NetworkScopeRoutes {
            ota_update: ProxyTarget::Profile("missing".into()),
            ..NetworkScopeRoutes::default()
        },
        ..NetworkConfig::default()
    };
    assert!(dangling.validate().is_err());
}

#[tokio::test]
async fn test_proxy_target_connectivity_supports_profile_and_ad_hoc_url() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn spawn_ok_proxy() -> std::net::SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf).await;
                let _ = stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                    )
                    .await;
            }
        });
        addr
    }

    let p1 = spawn_ok_proxy().await;
    let p2 = spawn_ok_proxy().await;
    let cfg = NetworkConfig {
        proxies: vec![ProxyProfile {
            id: "office".into(),
            name: "Office".into(),
            url: format!("http://u:pw@{p1}"),
            no_proxy: None,
        }],
        ..NetworkConfig::default()
    };

    let res_profile = test_proxy_target_connectivity(
        &cfg,
        Some(&ProxyTarget::Profile("office".into())),
        None,
        "http://probe.example.test/ok",
    )
    .await
    .expect("profile target passes");
    assert_eq!(res_profile.status, 200);
    assert_eq!(res_profile.source, "profile:office");
    assert_eq!(
        res_profile.effective_proxy,
        Some(format!("http://u:***@{p1}"))
    );

    let res_adhoc = test_proxy_target_connectivity(
        &cfg,
        None,
        Some(&format!("http://{p2}")),
        "http://probe.example.test/adhoc",
    )
    .await
    .expect("ad-hoc proxy passes");
    assert_eq!(res_adhoc.status, 200);
    assert_eq!(res_adhoc.source, "custom");

    let missing_err = test_proxy_target_connectivity(
        &cfg,
        Some(&ProxyTarget::Profile("ghost".into())),
        None,
        "http://probe.example.test/ghost",
    )
    .await
    .expect_err("missing profile must fail");
    assert!(missing_err.contains("ghost"));
}

#[test]
fn default_no_proxy_protects_loopback_while_honoring_explicit_empty() {
    let fresh = NetworkConfig::default();
    assert_eq!(fresh.no_proxy, DEFAULT_NO_PROXY);

    let from_empty_toml: NetworkConfig =
        toml_edit::de::from_str("").expect("parse empty network.toml");
    assert_eq!(from_empty_toml.no_proxy, DEFAULT_NO_PROXY);

    let with_profile = NetworkConfig {
        default_target: ProxyTarget::Profile("corp".into()),
        proxies: vec![ProxyProfile {
            id: "corp".into(),
            name: "Corp".into(),
            url: "http://proxy.corp.local:8080".into(),
            no_proxy: None,
        }],
        ..NetworkConfig::default()
    };
    let resolved = with_profile.resolve_for_scope(ProxyScope::PluginRegistry);
    assert_eq!(resolved.no_proxy.as_deref(), Some(DEFAULT_NO_PROXY));

    let explicit_empty: NetworkConfig =
        toml_edit::de::from_str("no_proxy = \"\"\n").expect("parse explicit empty no_proxy");
    assert!(explicit_empty.no_proxy.is_empty());
}
