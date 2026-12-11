use std::process::Command;

use crate::dirs::Dirs;

use super::detect::{ProxyEndpoints, parse_macos_scutil_proxy, parse_windows_internet_settings};
use super::*;

#[test]
fn network_config_load_save_roundtrip_and_0600_on_unix() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dirs = Dirs::under(tmp.path());
    dirs.ensure().expect("ensure");

    let initial = load_network_config(&dirs).expect("default load");
    assert_eq!(initial.mode, ProxyMode::System);
    assert!(load_network_config_if_exists(&dirs).expect("opt").is_none());

    let cfg = NetworkConfig {
        mode: ProxyMode::Custom,
        http_proxy: Some(" http://127.0.0.1:7897 ".into()),
        https_proxy: Some("http://user:secret@127.0.0.1:7897".into()),
        all_proxy: Some("   ".into()),
        no_proxy: "localhost, 127.0.0.1, .local".into(),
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
    assert_eq!(loaded.mode, ProxyMode::Custom);
    assert_eq!(loaded.http_proxy.as_deref(), Some("http://127.0.0.1:7897"));
    assert_eq!(
        loaded.https_proxy.as_deref(),
        Some("http://user:secret@127.0.0.1:7897")
    );
    assert_eq!(loaded.all_proxy, None);
    assert_eq!(loaded.no_proxy, "localhost, 127.0.0.1, .local");
    assert!(load_network_config_if_exists(&dirs).expect("opt").is_some());

    let bad = NetworkConfig {
        mode: ProxyMode::Custom,
        all_proxy: Some("::not a url::".into()),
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
        mode: ProxyMode::Direct,
        http_proxy: Some("http://custom:8080".into()),
        https_proxy: None,
        all_proxy: Some("socks5h://127.0.0.1:1080".into()),
        no_proxy: "localhost".into(),
    };
    let r_direct =
        resolve_proxy_with_sources(&direct_cfg, Some("http://legacy:9000"), &env, Some(&os));
    assert!(r_direct.is_direct());
    assert!(!r_direct.has_proxy());
    assert_eq!(r_direct.source, "direct");

    let custom_cfg = NetworkConfig {
        mode: ProxyMode::Custom,
        http_proxy: Some("http://custom-http:8080".into()),
        https_proxy: Some("http://user:pw@custom-https:8443".into()),
        all_proxy: None,
        no_proxy: "localhost;*.corp.local;10.*".into(),
    };
    let r_custom =
        resolve_proxy_with_sources(&custom_cfg, Some("http://legacy:9000"), &env, Some(&os));
    assert_eq!(r_custom.mode, ProxyMode::Custom);
    assert_eq!(r_custom.source, "custom");
    assert_eq!(r_custom.http.as_deref(), Some("http://custom-http:8080"));
    assert_eq!(
        r_custom.https.as_deref(),
        Some("http://user:pw@custom-https:8443")
    );
    assert_eq!(r_custom.all, None);
    assert_eq!(
        r_custom.no_proxy.as_deref(),
        Some("localhost,.corp.local,10.0.0.0/8")
    );
    let summary = r_custom.summary_redacted().expect("summary");
    assert!(!summary.contains("pw"), "密码必须脱敏：{summary}");
    assert!(summary.contains("user:***@custom-https:8443"));

    let sys_cfg = NetworkConfig {
        mode: ProxyMode::System,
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

#[test]
fn git_cmd_proxy_env_injection_and_direct_clearing() {
    let mut cmd = Command::new("git");
    let resolved = ResolvedProxy {
        mode: ProxyMode::Custom,
        source: "custom".into(),
        http: Some("http://127.0.0.1:7897".into()),
        https: None,
        all: Some("socks5h://127.0.0.1:1080".into()),
        no_proxy: Some("localhost,127.0.0.1".into()),
    };
    apply_proxy_to_git_cmd(&mut cmd, &resolved);
    let envs: std::collections::BTreeMap<String, Option<String>> = cmd
        .get_envs()
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.map(|s| s.to_string_lossy().into_owned()),
            )
        })
        .collect();
    assert_eq!(
        envs.get("HTTP_PROXY").and_then(|v| v.as_deref()),
        Some("http://127.0.0.1:7897")
    );
    assert_eq!(
        envs.get("HTTPS_PROXY").and_then(|v| v.as_deref()),
        Some("socks5h://127.0.0.1:1080")
    );
    assert_eq!(
        envs.get("ALL_PROXY").and_then(|v| v.as_deref()),
        Some("socks5h://127.0.0.1:1080")
    );
    assert_eq!(
        envs.get("NO_PROXY").and_then(|v| v.as_deref()),
        Some("localhost,127.0.0.1")
    );

    let mut direct_cmd = Command::new("git");
    apply_proxy_to_git_cmd(&mut direct_cmd, &ResolvedProxy::direct());
    for key in [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
    ] {
        assert!(
            direct_cmd.get_envs().any(|(k, v)| {
                let matched = if cfg!(windows) {
                    k.to_string_lossy().eq_ignore_ascii_case(key)
                } else {
                    k == key
                };
                matched && v.is_none()
            }),
            "Direct 模式必须显式移除 {key}"
        );
    }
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
        mode: ProxyMode::Direct,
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
        mode: ProxyMode::Custom,
        http_proxy: Some(format!("http://alice:topsecret@{proxy_200}")),
        https_proxy: Some("http://127.0.0.1:9".into()),
        all_proxy: None,
        no_proxy: "localhost,127.0.0.1".into(),
    };
    let ok_res = test_proxy_connectivity(&ok_cfg, "http://probe.example.test/health")
        .await
        .expect("200 via mock proxy must pass");
    assert_eq!(ok_res.status, 200);
    assert_eq!(ok_res.mode, ProxyMode::Custom);
    assert_eq!(ok_res.source, "custom");
    assert_eq!(
        ok_res.effective_proxy,
        Some(format!("http://alice:***@{proxy_200}"))
    );

    let proxy_407 = spawn_one_shot_http("HTTP/1.1 407 Proxy Authentication Required").await;
    let cfg_407 = NetworkConfig {
        mode: ProxyMode::Custom,
        http_proxy: Some(format!("http://{proxy_407}")),
        ..NetworkConfig::default()
    };
    let err_407 = test_proxy_connectivity(&cfg_407, "http://probe.example.test/auth")
        .await
        .expect_err("HTTP 407 must fail");
    assert!(err_407.contains("407"), "unexpected 407 msg: {err_407}");

    let proxy_502 = spawn_one_shot_http("HTTP/1.1 502 Bad Gateway").await;
    let cfg_502 = NetworkConfig {
        mode: ProxyMode::Custom,
        http_proxy: Some(format!("http://{proxy_502}")),
        ..NetworkConfig::default()
    };
    let err_502 = test_proxy_connectivity(&cfg_502, "http://probe.example.test/badgw")
        .await
        .expect_err("HTTP 502 must fail");
    assert!(err_502.contains("502"), "unexpected 502 msg: {err_502}");

    let empty_custom = NetworkConfig {
        mode: ProxyMode::Custom,
        ..NetworkConfig::default()
    };
    let err_empty = test_proxy_connectivity(&empty_custom, "https://api.github.com")
        .await
        .expect_err("empty Custom must fail");
    assert!(
        err_empty.contains("未填写任何代理地址"),
        "unexpected empty msg: {err_empty}"
    );

    let http_only_custom = NetworkConfig {
        mode: ProxyMode::Custom,
        http_proxy: Some(format!("http://{proxy_200}")),
        https_proxy: None,
        all_proxy: None,
        no_proxy: String::new(),
    };
    let err_scheme = test_proxy_connectivity(&http_only_custom, "https://api.github.com")
        .await
        .expect_err("http_proxy-only against https:// must fail");
    assert!(
        err_scheme.contains("http_proxy")
            && err_scheme.contains("https_proxy")
            && err_scheme.contains("all_proxy"),
        "unexpected scheme mismatch msg: {err_scheme}"
    );

    let bypass_custom = NetworkConfig {
        mode: ProxyMode::Custom,
        http_proxy: Some(format!("http://{proxy_200}")),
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
        mode: ProxyMode::Custom,
        all_proxy: Some(format!("http://{dead_addr}")),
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
    let sys_cfg = NetworkConfig {
        mode: ProxyMode::System,
        ..NetworkConfig::default()
    };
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
