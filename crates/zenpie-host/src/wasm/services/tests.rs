use std::sync::{Arc, Barrier};
use std::time::Duration;

use crate::Capabilities;
use crate::bus::{ErrorCode, PluginError};

use super::local_probe::split_virtual;
use super::*;

fn caps(hosts: &[&str]) -> Capabilities {
    Capabilities {
        http_allow_hosts: hosts.iter().map(|s| s.to_string()).collect(),
        ..Capabilities::default()
    }
}

fn cas_frame(expected_ver: u64, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + payload.len());
    out.extend_from_slice(VOLATILE_CAS_MAGIC);
    out.extend_from_slice(&expected_ver.to_le_bytes());
    out.extend_from_slice(payload);
    out
}

fn parse_cas_frame(raw: &[u8]) -> (u64, &[u8]) {
    assert!(raw.len() >= 16 && &raw[..8] == VOLATILE_CAS_MAGIC);
    let mut ver = [0u8; 8];
    ver.copy_from_slice(&raw[8..16]);
    (u64::from_le_bytes(ver), &raw[16..])
}

#[test]
fn http_policy_enforces_allowlist_scheme_and_dangerous_ip_guards() {
    let strict = HttpPolicy::default();
    let c = caps(&["api.tavily.com", "127.0.0.1"]);
    assert!(
        strict
            .check("https://api.tavily.com/search", &c, &[])
            .is_ok()
    );
    assert!(
        strict
            .check("https://API.Tavily.com/search", &c, &[])
            .is_ok()
    );
    assert!(
        strict
            .check("http://api.tavily.com/search", &c, &[])
            .is_ok()
    );
    assert!(strict.check("https://127.0.0.1/", &c, &[]).is_ok());
    let deny = |r: Result<(), PluginError>| r.expect_err("must deny").code;
    assert_eq!(
        deny(strict.check("https://evil.com/", &c, &[])),
        ErrorCode::CapabilityDenied
    );
    assert_eq!(
        deny(strict.check("ftp://api.tavily.com/", &c, &[])),
        ErrorCode::CapabilityDenied
    );
    assert_eq!(
        deny(strict.check("https://u:p@api.tavily.com/", &c, &[])),
        ErrorCode::InvalidInput
    );
    assert_eq!(
        deny(strict.check("not a url", &c, &[])),
        ErrorCode::InvalidInput
    );
    assert!(
        HttpPolicy::permissive_for_tests()
            .check("http://127.0.0.1:8080/x", &c, &[])
            .is_ok()
    );

    let local = caps(&[
        "127.0.0.1",
        "::1",
        "localhost",
        "sub.localhost",
        "mcp.corp.internal",
        "192.168.1.2",
        "10.0.0.1",
        "172.16.0.1",
        "100.64.0.5",
        "169.254.169.254",
        "::ffff:169.254.169.254",
        "::ffff:127.0.0.1",
        "0.0.0.0",
        "224.0.0.1",
        "fe80::1",
        "ff02::1",
        "fc00::1",
    ]);
    for url in [
        "http://127.0.0.1:17321/mcp",
        "http://[::1]:17321/mcp",
        "https://127.0.0.1:17321/mcp",
        "https://[::1]:17321/mcp",
        "http://localhost:17321/mcp",
        "http://sub.localhost:17321/mcp",
        "http://mcp.corp.internal:8080/mcp",
        "http://192.168.1.2/mcp",
        "http://10.0.0.1/mcp",
        "http://172.16.0.1/mcp",
        "http://100.64.0.5:8080/mcp",
        "http://[fc00::1]/mcp",
        "http://[::ffff:127.0.0.1]:17321/mcp",
    ] {
        assert!(
            strict.check(url, &local, &[]).is_ok(),
            "应放行白名单 HTTP/内网/回环：{url}"
        );
    }
    // 未授予主机时即便目标为回环或内网也必须拒绝
    assert_eq!(
        strict
            .check("http://127.0.0.1:17321/mcp", &Capabilities::default(), &[])
            .expect_err("ungranted loopback must deny")
            .code,
        ErrorCode::CapabilityDenied
    );
    // 危险不可路由目标必须继续拒绝
    for url in [
        "http://169.254.169.254/latest/meta-data",
        "http://[::ffff:169.254.169.254]/latest/meta-data",
        "http://0.0.0.0:17321/mcp",
        "http://224.0.0.1:17321/mcp",
        "http://[fe80::1]/mcp",
        "http://[ff02::1]/mcp",
    ] {
        assert!(
            strict.check(url, &local, &[]).is_err(),
            "危险不可路由地址必须继续拒绝：{url}"
        );
    }
}

#[tokio::test]
async fn loopback_http_transport_succeeds_and_never_follows_redirect_to_metadata() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let addr = listener.local_addr().expect("local addr");
    let server = tokio::spawn(async move {
        for _ in 0..2 {
            let (mut sock, _) = listener.accept().await.expect("accept");
            let mut buf = [0u8; 1024];
            let n = sock.read(&mut buf).await.expect("read");
            let req = String::from_utf8_lossy(&buf[..n]);
            let resp = if req.starts_with("GET /redirect ") {
                "HTTP/1.1 302 Found\r\nLocation: http://169.254.169.254/latest/meta-data\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            } else {
                "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
            };
            sock.write_all(resp.as_bytes()).await.expect("write");
        }
    });

    let net = zenpie_core::net::NetConfig {
        no_proxy: true,
        native_roots: false,
        ..zenpie_core::net::NetConfig::default()
    };
    let client = zenpie_core::net::plugin_http_client(&net, true).expect("public_only client");
    let transport = crate::wasm::ReqwestTransport::new(client);

    let ok_resp = transport
        .send(OutboundRequest {
            method: "GET".into(),
            url: format!("http://{addr}/ok"),
            headers: Vec::new(),
            body: None,
            timeout: Some(Duration::from_secs(5)),
            proxy_override: None,
        })
        .await
        .expect("loopback ip literal succeeds");
    assert_eq!(ok_resp.status, 200);
    assert_eq!(ok_resp.body.collect().await.expect("body"), b"ok");

    let redir_resp = transport
        .send(OutboundRequest {
            method: "GET".into(),
            url: format!("http://{addr}/redirect"),
            headers: Vec::new(),
            body: None,
            timeout: Some(Duration::from_secs(5)),
            proxy_override: None,
        })
        .await
        .expect("302 returned directly without following");
    assert_eq!(
        redir_resp.status, 302,
        "不得自动跟随回环 302 重定向到元数据 IP"
    );
    server.await.expect("server done");
}

#[test]
fn provider_http_keeps_allowlist_and_dangerous_ip_guards() {
    let strict = HttpPolicy::default();
    let mut c = caps(&[
        "plain.example.com",
        "127.0.0.1",
        "::1",
        "localhost",
        "10.58.131.197",
        "172.16.1.10",
        "192.168.1.10",
        "100.64.0.10",
        "fd12:3456::1",
        "169.254.169.254",
        "0.0.0.0",
        "224.0.0.1",
        "fe80::1",
    ]);
    let granted = vec!["granted.example.com".to_string()];

    assert!(
        strict
            .check_provider("http://plain.example.com/v1/chat", &c, &[])
            .is_ok()
    );
    assert!(
        strict
            .check_provider("http://granted.example.com/v1/chat", &c, &granted)
            .is_ok()
    );
    assert!(
        strict
            .check_provider("http://evil.example.com/v1/chat", &c, &granted)
            .is_err(),
        "provider 仍受主机白名单约束"
    );
    c.allow_private_network = true;
    for url in [
        "http://10.58.131.197/v1/chat",
        "http://172.16.1.10/v1/chat",
        "http://192.168.1.10/v1/chat",
        "http://100.64.0.10/v1/chat",
        "http://[fd12:3456::1]/v1/chat",
        "http://127.0.0.1:11434/v1/chat",
        "http://[::1]:11434/v1/chat",
        "http://localhost:11434/v1/chat",
    ] {
        assert!(
            strict.check_provider(url, &c, &[]).is_ok(),
            "允许白名单内网与回环：{url}"
        );
    }
    for url in [
        "http://169.254.169.254/latest/meta-data",
        "http://0.0.0.0:11434/v1/chat",
        "http://224.0.0.1/v1/chat",
        "http://[fe80::1]/v1/chat",
    ] {
        assert!(
            strict.check_provider(url, &c, &[]).is_err(),
            "云元数据、链路本地、多播与 0.0.0.0 必须继续拒绝：{url}"
        );
    }
}

#[test]
fn storage_keys_are_constrained() {
    assert!(validate_storage_key("state.json").is_ok());
    for bad in ["", "../x", ".hidden", "a/b", "a\\b", &"x".repeat(129)] {
        assert!(validate_storage_key(bad).is_err(), "{bad}");
    }
}

#[test]
fn key_outcome_parsing() {
    use serde_json::json;
    assert_eq!(
        KeyOutcome::from_wire(&json!({"outcome":"ok"})),
        KeyOutcome::Ok
    );
    assert_eq!(
        KeyOutcome::from_wire(&json!({"outcome":"quota-exhausted","retry-after-ms":3000})),
        KeyOutcome::QuotaExhausted(Some(Duration::from_millis(3000)))
    );
    assert_eq!(
        KeyOutcome::from_wire(&json!({"outcome":"rate-limited","retry-after-ms":1500})),
        KeyOutcome::RateLimited(Some(Duration::from_millis(1500)))
    );
    assert_eq!(
        KeyOutcome::from_wire(&json!({"outcome":"unauthorized"})),
        KeyOutcome::Unauthorized
    );
    assert_eq!(
        KeyOutcome::from_wire(&json!({})),
        KeyOutcome::TransientError
    );
}

#[test]
fn only_confirmed_quota_exhausted_cools_keypool_slot() {
    let pools = HostKeyPools::default();
    let clock: Arc<dyn zenpie_core::Clock> = Arc::new(zenpie_core::SystemClock);
    pools.insert(
        "provider-std",
        "openai",
        zenpie_core::PoolConfig::default(),
        vec![(
            zenpie_core::KeySlot::new(zenpie_core::KeyId(1)),
            "sk-1".into(),
        )],
        clock,
    );
    let lease = pools.acquire("provider-std", "openai").expect("acquire");
    assert_eq!(lease.key_id, "1");

    // 502 / transient-error must NEVER cool down / blacklist the key
    pools.report("provider-std", "openai", "1", KeyOutcome::TransientError);
    assert!(pools.acquire("provider-std", "openai").is_ok());
    assert_eq!(
        pools.snapshot("provider-std", "openai")[0].health(),
        zenpie_core::Health::Healthy
    );

    // Unconfirmed transient 429 rate-limited must NEVER blacklist the only key
    pools.report(
        "provider-std",
        "openai",
        "1",
        KeyOutcome::RateLimited(Some(Duration::from_secs(30))),
    );
    assert!(pools.acquire("provider-std", "openai").is_ok());
    assert_eq!(
        pools.snapshot("provider-std", "openai")[0].health(),
        zenpie_core::Health::Healthy
    );

    // Confirmed quota exhaustion DOES cool down the key
    assert!(pools.report_last_quota_exhausted(
        "provider-std",
        "openai",
        Some(Duration::from_secs(60))
    ));
    assert_eq!(
        pools.snapshot("provider-std", "openai")[0].health(),
        zenpie_core::Health::Cooldown
    );
    assert_eq!(
        pools
            .acquire("provider-std", "openai")
            .expect_err("exhausted")
            .code,
        ErrorCode::QuotaExhausted
    );
}

#[cfg(unix)]
#[test]
fn resolve_for_write_allows_new_files_but_blocks_escape() {
    let home = tempfile::tempdir().expect("home");
    let outside = tempfile::tempdir().expect("outside");
    let probe = FsLocalProbe::new(home.path());
    let c = Capabilities {
        agent_paths: vec![
            "$HOME/.codex/config.toml".to_string(),
            "$HOME/.codex/skills/**".to_string(),
        ],
        ..Capabilities::default()
    };
    // 目录都还不存在：仍可解析到白名单内的新文件
    let p = probe
        .resolve_for_write(&c, "~/.codex/skills/pdf/SKILL.md")
        .expect("new file");
    assert!(p.ends_with(".codex/skills/pdf/SKILL.md"), "{}", p.display());
    probe
        .resolve_for_write(&c, "~/.codex/config.toml")
        .expect("exact entry");
    for bad in ["~/.codex/other.toml", "~/.codex/skills", "~/.ssh/config"] {
        assert_eq!(
            probe.resolve_for_write(&c, bad).expect_err(bad).code,
            ErrorCode::CapabilityDenied,
            "{bad}"
        );
    }
    // 白名单根之下的符号链接指向外部：写入被拒
    // （白名单根自身是用户建的符号链接时照常跟随，与只读 `resolve` 一致，兼容 dotfiles 管理器）
    std::fs::create_dir_all(home.path().join(".codex/skills")).expect("mkdir");
    std::os::unix::fs::symlink(outside.path(), home.path().join(".codex/skills/pdf"))
        .expect("symlink");
    let err = probe
        .resolve_for_write(&c, "~/.codex/skills/pdf/SKILL.md")
        .expect_err("escape");
    assert_eq!(err.code, ErrorCode::CapabilityDenied);
}

#[cfg(unix)]
#[test]
fn local_probe_blocks_symlink_escape() {
    let home = tempfile::tempdir().expect("home");
    let outside = tempfile::tempdir().expect("outside");
    std::fs::write(outside.path().join("secret.txt"), "top secret").expect("write");
    let codex = home.path().join(".codex");
    std::fs::create_dir_all(&codex).expect("mkdir");
    std::fs::write(codex.join("config.toml"), "model = \"x\"").expect("write");
    std::os::unix::fs::symlink(outside.path(), codex.join("escape")).expect("symlink");

    let probe = FsLocalProbe::new(home.path());
    let c = Capabilities {
        agent_paths: vec!["$HOME/.codex/**".to_string()],
        ..Capabilities::default()
    };
    assert_eq!(
        probe
            .read_text_file(&c, "$HOME/.codex/config.toml", 1024)
            .expect("read"),
        Some("model = \"x\"".to_string())
    );
    assert_eq!(
        probe
            .read_text_file(&c, "$HOME/.codex/escape/secret.txt", 1024)
            .expect_err("escape")
            .code,
        ErrorCode::CapabilityDenied
    );
    assert_eq!(
        probe
            .path_exists(&c, "$HOME/.ssh/id_rsa")
            .expect_err("outside")
            .code,
        ErrorCode::CapabilityDenied
    );
    assert_eq!(
        probe
            .path_exists(&c, "$HOME/.codex/../.ssh")
            .expect_err("dotdot")
            .code,
        ErrorCode::InvalidInput
    );
    assert!(
        !probe
            .path_exists(&c, "$HOME/.codex/missing")
            .expect("missing")
    );
    assert_eq!(
        probe.list_dir(&c, "$HOME/.codex").expect("list"),
        vec!["config.toml", "escape"]
    );
}

#[test]
fn config_dir_and_workspace_roots() {
    let home = tempfile::tempdir().expect("home");
    let ws = tempfile::tempdir().expect("ws");
    std::fs::create_dir_all(home.path().join(".config/zed")).expect("mkdir");
    std::fs::write(home.path().join(".config/zed/settings.json"), "{}").expect("write");
    std::fs::write(ws.path().join("AGENTS.md"), "rules").expect("write");
    let caps = Capabilities {
        agent_paths: vec![
            "$CONFIG_DIR/zed/settings.json".into(),
            "$WORKSPACE/AGENTS.md".into(),
        ],
        ..Capabilities::default()
    };
    let probe = FsLocalProbe::new(home.path());
    assert_eq!(
        probe
            .read_text_file(&caps, "$CONFIG_DIR/zed/settings.json", 64)
            .expect("read"),
        Some("{}".into())
    );
    assert_eq!(
        probe
            .path_exists(&caps, "$WORKSPACE/AGENTS.md")
            .expect_err("无项目")
            .code,
        ErrorCode::CapabilityDenied
    );
    let probe = probe.with_workspace(Some(ws.path().to_path_buf()));
    assert_eq!(
        probe
            .read_text_file(&caps, "$WORKSPACE/AGENTS.md", 64)
            .expect("read"),
        Some("rules".into())
    );
    assert!(split_virtual("$WORKSPACEX/a").is_none(), "前缀必须完整匹配");
}

#[test]
fn probe_binary_checks_standard_install_paths_and_ignores_orphan_configs() {
    let home = tempfile::tempdir().expect("home");
    // Orphan config files WITHOUT binaries MUST NOT trigger binary detection
    std::fs::create_dir_all(home.path().join(".config/opencode")).expect("mkdir oc");
    std::fs::write(home.path().join(".config/opencode/opencode.json"), "{}").expect("oc cfg");
    std::fs::create_dir_all(home.path().join(".claude")).expect("mkdir claude");
    std::fs::write(home.path().join(".claude/settings.json"), "{}").expect("claude cfg");
    std::fs::create_dir_all(home.path().join(".codex")).expect("mkdir codex");
    std::fs::write(home.path().join(".codex/config.toml"), "").expect("codex cfg");

    // Place real non-PATH binaries under standard self-managed install locations
    let pi_bin = if cfg!(windows) {
        home.path()
            .join(".pi")
            .join("agent")
            .join("bin")
            .join("pi.cmd")
    } else {
        home.path().join(".pi").join("agent").join("bin").join("pi")
    };
    std::fs::create_dir_all(pi_bin.parent().expect("pi dir")).expect("mkdir pi");
    std::fs::write(&pi_bin, "echo pi").expect("write pi");

    let zed_bin = if cfg!(windows) {
        home.path()
            .join("AppData")
            .join("Local")
            .join("Programs")
            .join("Zed")
            .join("bin")
            .join("Zed.exe")
    } else {
        home.path().join(".local").join("bin").join("zed")
    };
    std::fs::create_dir_all(zed_bin.parent().expect("zed dir")).expect("mkdir zed");
    std::fs::write(&zed_bin, "zed").expect("write zed");

    let omp_bin = if cfg!(windows) {
        home.path()
            .join("AppData")
            .join("Local")
            .join("omp")
            .join("omp.exe")
    } else {
        home.path().join(".local").join("bin").join("omp")
    };
    std::fs::create_dir_all(omp_bin.parent().expect("omp dir")).expect("mkdir omp");
    std::fs::write(&omp_bin, "omp").expect("write omp");

    let caps = Capabilities {
        probe_binaries: vec![
            "pi".into(),
            "omp".into(),
            "zed".into(),
            "claude".into(),
            "codex".into(),
            "opencode".into(),
        ],
        ..Capabilities::default()
    };
    let probe = FsLocalProbe::new(home.path()).with_path_env(None);

    let pi_found = probe
        .probe_binary(&caps, "pi")
        .expect("probe pi")
        .expect("pi found");
    assert_eq!(pi_found["name"], "pi");
    assert_eq!(pi_found["path"], pi_bin.display().to_string());

    let omp_found = probe
        .probe_binary(&caps, "omp")
        .expect("probe omp")
        .expect("omp found");
    assert_eq!(omp_found["name"], "omp");
    assert_eq!(omp_found["path"], omp_bin.display().to_string());

    let zed_found = probe
        .probe_binary(&caps, "zed")
        .expect("probe zed")
        .expect("zed found");
    assert_eq!(zed_found["name"], "zed");
    assert_eq!(zed_found["path"], zed_bin.display().to_string());

    // Orphan configs alone MUST return None
    assert!(
        probe
            .probe_binary(&caps, "claude")
            .expect("claude")
            .is_none()
    );
    assert!(probe.probe_binary(&caps, "codex").expect("codex").is_none());
    assert!(
        probe
            .probe_binary(&caps, "opencode")
            .expect("opencode")
            .is_none()
    );
    // Non-whitelisted binary still rejected
    assert_eq!(
        probe.probe_binary(&caps, "dsh").expect_err("unlisted").code,
        ErrorCode::CapabilityDenied
    );
}

#[test]
fn probe_binary_discovers_arbitrary_new_tools_by_generic_conventions() {
    let home = tempfile::tempdir().expect("home");
    let ext = if cfg!(windows) { ".exe" } else { "" };

    let cases = [
        (
            "nova",
            home.path()
                .join(".local")
                .join("bin")
                .join(format!("nova{ext}")),
        ),
        (
            "forge",
            home.path()
                .join(".bun")
                .join("bin")
                .join(format!("forge{ext}")),
        ),
        (
            "spark",
            home.path()
                .join(".cargo")
                .join("bin")
                .join(format!("spark{ext}")),
        ),
        (
            "bolt",
            home.path()
                .join(".bolt")
                .join("bin")
                .join(format!("bolt{ext}")),
        ),
        (
            "orbit",
            home.path()
                .join(".orbit")
                .join("agent")
                .join("bin")
                .join(format!("orbit{ext}")),
        ),
        (
            "zephyr",
            home.path()
                .join(".zephyr")
                .join("local")
                .join(format!("zephyr{ext}")),
        ),
    ];

    let mut probe_binaries = Vec::new();
    for (name, path) in &cases {
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, name).expect("write bin");
        probe_binaries.push((*name).to_string());
    }

    let win_cases = if cfg!(windows) {
        let list = vec![
            (
                "prism",
                home.path()
                    .join("AppData")
                    .join("Local")
                    .join("prism")
                    .join("prism.exe"),
            ),
            (
                "atlas",
                home.path()
                    .join("AppData")
                    .join("Local")
                    .join("Programs")
                    .join("Atlas")
                    .join("bin")
                    .join("Atlas.exe"),
            ),
            (
                "vortex",
                home.path()
                    .join("AppData")
                    .join("Local")
                    .join("Programs")
                    .join("Vortex")
                    .join("Vortex.exe"),
            ),
        ];
        for (name, path) in &list {
            std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            std::fs::write(path, name).expect("write win bin");
            probe_binaries.push((*name).to_string());
        }
        list
    } else {
        Vec::new()
    };

    // Orphan config for an uninstalled arbitrary tool must still return None
    std::fs::create_dir_all(home.path().join(".ghost")).expect("mkdir ghost");
    std::fs::write(home.path().join(".ghost/config.yml"), "theme: dark\n").expect("ghost cfg");
    probe_binaries.push("ghost".into());

    let caps = Capabilities {
        probe_binaries,
        ..Capabilities::default()
    };
    let probe = FsLocalProbe::new(home.path()).with_path_env(None);

    for (name, expected) in cases.iter().chain(win_cases.iter()) {
        let found = probe
            .probe_binary(&caps, name)
            .expect("probe")
            .unwrap_or_else(|| panic!("expected binary `{name}` to be discovered"));
        assert_eq!(found["name"], *name);
        assert_eq!(found["path"], expected.display().to_string());
    }
    assert!(probe.probe_binary(&caps, "ghost").expect("ghost").is_none());
}

#[test]
fn host_keypools_remove_retain_and_reset_health() {
    let pools = HostKeyPools::default();
    let clock: Arc<dyn zenpie_core::Clock> = Arc::new(zenpie_core::SystemClock);
    pools.insert(
        "provider-minimax",
        "minimax-cn",
        zenpie_core::PoolConfig::default(),
        vec![(
            zenpie_core::KeySlot::new(zenpie_core::KeyId(1)),
            "sk-secret-a".into(),
        )],
        Arc::clone(&clock),
    );
    pools.insert(
        "mcp-hub",
        "context7",
        zenpie_core::PoolConfig::default(),
        vec![(
            zenpie_core::KeySlot::new(zenpie_core::KeyId(1)),
            "ctx7-secret-b".into(),
        )],
        clock,
    );

    pools.report(
        "provider-minimax",
        "minimax-cn",
        "1",
        KeyOutcome::Unauthorized,
    );
    assert_eq!(
        pools.snapshot("provider-minimax", "minimax-cn")[0].health(),
        zenpie_core::Health::Invalid
    );
    assert!(pools.reset_key_health("provider-minimax", "minimax-cn", 1));
    assert_eq!(
        pools.snapshot("provider-minimax", "minimax-cn")[0].health(),
        zenpie_core::Health::Healthy
    );

    pools.retain_pools(|plugin, pool| plugin == "provider-minimax" && pool == "minimax-cn");
    assert!(pools.snapshot("mcp-hub", "context7").is_empty());
    assert_eq!(pools.redact("leak ctx7-secret-b"), "leak ctx7-secret-b");
    assert_eq!(pools.redact("leak sk-secret-a"), "leak ••••");

    assert!(pools.remove("provider-minimax", "minimax-cn"));
    assert!(!pools.remove("provider-minimax", "minimax-cn"));
    assert!(pools.snapshot("provider-minimax", "minimax-cn").is_empty());
}

#[test]
fn dir_storage_mem_prefix_never_touches_disk_and_isolates_plugins() {
    let root = tempfile::tempdir().expect("tempdir");
    let storage = DirStorage::new(root.path());
    let cloned = storage.clone();

    storage
        .write("plugin-a", "mem.aff.00", b"alpha")
        .expect("write a");
    storage
        .write("plugin-a", "mem.empty", b"")
        .expect("write empty");
    storage
        .write("plugin-b", "mem.aff.00", b"beta")
        .expect("write b");

    assert_eq!(
        cloned.read("plugin-a", "mem.aff.00").expect("read a"),
        Some(b"alpha".to_vec())
    );
    assert_eq!(
        cloned.read("plugin-a", "mem.empty").expect("read empty"),
        Some(Vec::new())
    );
    assert_eq!(
        cloned.read("plugin-b", "mem.aff.00").expect("read b"),
        Some(b"beta".to_vec())
    );
    assert!(
        !root.path().join("plugin-a/data").exists(),
        "mem.* 绝不创建磁盘 data 目录"
    );
    assert!(!root.path().join("plugin-b/data").exists());

    storage
        .write("plugin-a", "state.json", b"{}")
        .expect("disk write");
    assert!(root.path().join("plugin-a/data/state.json").is_file());

    storage.clear_volatile("plugin-a");
    assert_eq!(
        storage.read("plugin-a", "mem.aff.00").expect("cleared"),
        None
    );
    assert_eq!(
        storage.read("plugin-b", "mem.aff.00").expect("b intact"),
        Some(b"beta".to_vec())
    );
    assert_eq!(
        storage.read("plugin-a", "state.json").expect("disk intact"),
        Some(b"{}".to_vec())
    );

    storage.delete("plugin-b", "mem.aff.00").expect("delete b");
    assert_eq!(
        storage.read("plugin-b", "mem.aff.00").expect("deleted"),
        None
    );
}

#[test]
fn dir_storage_mem_enforces_key_validation_and_quotas() {
    let root = tempfile::tempdir().expect("tempdir");
    let storage = DirStorage::new(root.path());

    assert_eq!(
        storage
            .write("p", "mem./bad", b"x")
            .expect_err("slash")
            .code,
        ErrorCode::InvalidInput
    );
    assert_eq!(
        storage
            .write("p", "../mem.x", b"x")
            .expect_err("dotdot")
            .code,
        ErrorCode::InvalidInput
    );
    let too_long = format!("mem.{}", "a".repeat(125));
    assert_eq!(
        storage
            .write("p", &too_long, b"x")
            .expect_err("len > 128")
            .code,
        ErrorCode::InvalidInput
    );
    assert_eq!(
        storage
            .write("p", "mem.cas", b"\x00ZPCAS01short")
            .expect_err("short cas frame")
            .code,
        ErrorCode::InvalidInput
    );

    // 单值超过 1 MiB 被拒绝
    let huge = vec![1u8; MAX_VOLATILE_VALUE_BYTES + 1];
    assert_eq!(
        storage
            .write("p", "mem.big", &huge)
            .expect_err("value > 1 MiB")
            .code,
        ErrorCode::QuotaExhausted
    );

    // 单插件总字节超过 16 MiB 被拒绝，覆盖写回收旧配额不虚增
    let one_mib = vec![7u8; MAX_VOLATILE_VALUE_BYTES];
    for i in 0..16 {
        storage
            .write("p", &format!("mem.k{i:02}"), &one_mib)
            .expect("within 16 MiB");
    }
    // 覆盖已有键：16 - 1 + 1 == 16 MiB，允许
    storage
        .write("p", "mem.k00", &one_mib)
        .expect("overwrite reclaims old len");
    // 再新增第 17 个键超出 16 MiB
    assert_eq!(
        storage
            .write("p", "mem.overflow", b"x")
            .expect_err("total > 16 MiB")
            .code,
        ErrorCode::QuotaExhausted
    );
    storage.delete("p", "mem.k00").expect("delete frees quota");
    storage
        .write("p", "mem.overflow", b"ok")
        .expect("quota reclaimed");
}

#[test]
fn dir_storage_mem_cas_barrier_prevents_lost_updates() {
    let root = tempfile::tempdir().expect("tempdir");
    let storage = Arc::new(DirStorage::new(root.path()));
    let threads = 8usize;
    let start_barrier = Arc::new(Barrier::new(threads));

    // 第一阶段：8 线程同时以 expected_version = 0 写同一键，严格只有 1 个成功、7 个 StateMismatch
    let mut first_round = Vec::new();
    std::thread::scope(|s| {
        let mut handles = Vec::new();
        for tid in 0..threads {
            let st = Arc::clone(&storage);
            let bar = Arc::clone(&start_barrier);
            handles.push(s.spawn(move || {
                bar.wait();
                st.write(
                    "router-core",
                    "mem.aff.00",
                    &cas_frame(0, format!("[{tid}]").as_bytes()),
                )
            }));
        }
        for h in handles {
            first_round.push(h.join().expect("join"));
        }
    });
    let ok_count = first_round.iter().filter(|r| r.is_ok()).count();
    let mismatch_count = first_round
        .iter()
        .filter(|r| matches!(r, Err(e) if e.code == ErrorCode::StateMismatch))
        .count();
    assert_eq!(ok_count, 1, "同版本并发 CAS 只能有 1 个胜出");
    assert_eq!(mismatch_count, threads - 1);

    // 第二阶段：8 线程并发通过 CAS 重试循环各自追加 50 个唯一 ID，最终总数严格 400 零丢失
    storage.delete("router-core", "mem.aff.00").expect("reset");
    let append_barrier = Arc::new(Barrier::new(threads));
    std::thread::scope(|s| {
        for tid in 0..threads {
            let st = Arc::clone(&storage);
            let bar = Arc::clone(&append_barrier);
            s.spawn(move || {
                bar.wait();
                for seq in 0..50usize {
                    let item = format!("t{tid}-s{seq}");
                    loop {
                        let (ver, mut list): (u64, Vec<String>) =
                            match st.read("router-core", "mem.aff.00").expect("read") {
                                None => (0, Vec::new()),
                                Some(raw) => {
                                    let (v, body) = parse_cas_frame(&raw);
                                    (v, serde_json::from_slice(body).expect("json"))
                                }
                            };
                        list.push(item.clone());
                        let payload = serde_json::to_vec(&list).expect("ser");
                        match st.write("router-core", "mem.aff.00", &cas_frame(ver, &payload)) {
                            Ok(()) => break,
                            Err(e) if e.code == ErrorCode::StateMismatch => continue,
                            Err(e) => panic!("unexpected err: {e}"),
                        }
                    }
                }
            });
        }
    });
    let raw = storage
        .read("router-core", "mem.aff.00")
        .expect("final read")
        .expect("present");
    let (final_ver, body) = parse_cas_frame(&raw);
    let list: Vec<String> = serde_json::from_slice(body).expect("final json");
    assert_eq!(list.len(), 400, "400 条并发写入必须零丢失");
    assert_eq!(final_ver, 400);
}

#[test]
fn local_probe_zenpie_skills_is_read_only_and_sandboxed() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let skills_root = tmp.path().join("custom-data/skills");
    std::fs::create_dir_all(skills_root.join("pdf/scripts")).expect("mkdir");
    std::fs::write(skills_root.join("pdf/SKILL.md"), "# PDF Skill").expect("write skill");
    std::fs::write(skills_root.join("pdf/scripts/run.sh"), "echo hi").expect("write asset");
    std::fs::write(tmp.path().join("custom-data/secret.txt"), "top-secret").expect("write secret");

    let probe = FsLocalProbe::new(tmp.path()).with_skills_dir(&skills_root);
    let allowed_caps = Capabilities {
        agent_paths: vec!["$ZENPIE_SKILLS/**".into()],
        ..Capabilities::default()
    };
    let empty_caps = Capabilities::default();

    // 允许声明了 $ZENPIE_SKILLS/** 的插件只读探测与读取。
    assert!(
        probe
            .path_exists(&allowed_caps, "$ZENPIE_SKILLS/pdf/SKILL.md")
            .expect("exists")
    );
    assert_eq!(
        probe
            .read_text_file(&allowed_caps, "$ZENPIE_SKILLS/pdf/SKILL.md", 1024)
            .expect("read")
            .as_deref(),
        Some("# PDF Skill")
    );
    assert_eq!(
        probe
            .list_dir(&allowed_caps, "$ZENPIE_SKILLS/pdf")
            .expect("list_dir"),
        vec!["SKILL.md".to_string(), "scripts".to_string()]
    );

    // 未声明 $ZENPIE_SKILLS/** 时拒绝访问。
    assert_eq!(
        probe
            .read_text_file(&empty_caps, "$ZENPIE_SKILLS/pdf/SKILL.md", 1024)
            .expect_err("denied")
            .code,
        ErrorCode::CapabilityDenied
    );

    // 拒绝 `..` 路径穿越。
    assert_eq!(
        probe
            .read_text_file(&allowed_caps, "$ZENPIE_SKILLS/../secret.txt", 1024)
            .expect_err("traversal")
            .code,
        ErrorCode::InvalidInput
    );

    // 即使在白名单内，$ZENPIE_SKILLS/ 也绝对禁止写入。
    assert_eq!(
        probe
            .resolve_for_write(&allowed_caps, "$ZENPIE_SKILLS/pdf/SKILL.md")
            .expect_err("read-only")
            .code,
        ErrorCode::CapabilityDenied
    );
}

#[test]
fn reqwest_transport_proxy_client_pool_caches_by_resolved_proxy_and_clears_on_swap() {
    let base = zenpie_core::net::NetConfig {
        no_proxy: true,
        native_roots: false,
        ..zenpie_core::net::NetConfig::default()
    };
    let transport = crate::wasm::ReqwestTransport::from_plugin_config(&base, true).expect("init");
    assert_eq!(transport.pooled_client_count(), 0);

    let p1 = zenpie_x::proxy::ResolvedProxy {
        mode: zenpie_x::proxy::ProxyMode::Custom,
        source: "profile:corp".into(),
        http: None,
        https: None,
        all: Some("http://127.0.0.1:7897".into()),
        no_proxy: Some("localhost,127.0.0.1".into()),
    };
    let p1_same_endpoint = zenpie_x::proxy::ResolvedProxy {
        source: "custom".into(),
        ..p1.clone()
    };
    let p2 = zenpie_x::proxy::ResolvedProxy {
        mode: zenpie_x::proxy::ProxyMode::Custom,
        source: "profile:us".into(),
        http: None,
        https: None,
        all: Some("socks5h://127.0.0.1:7898".into()),
        no_proxy: Some("localhost".into()),
    };

    let c1 = transport.client_for_proxy(&p1).expect("p1");
    let c1_hit = transport
        .client_for_proxy(&p1_same_endpoint)
        .expect("p1 hit");
    assert!(
        Arc::ptr_eq(&c1, &c1_hit),
        "identical proxy endpoints must reuse the same pooled reqwest::Client"
    );
    assert_eq!(transport.pooled_client_count(), 1);

    let c2 = transport.client_for_proxy(&p2).expect("p2");
    assert!(!Arc::ptr_eq(&c1, &c2));
    assert_eq!(transport.pooled_client_count(), 2);

    let c_direct = transport
        .client_for_proxy(&zenpie_x::proxy::ResolvedProxy::direct())
        .expect("direct");
    assert!(!Arc::ptr_eq(&c1, &c_direct));
    assert_eq!(transport.pooled_client_count(), 3);

    let next_client = zenpie_core::net::plugin_http_client(&base, true).expect("rebuild");
    transport.swap_network_config(base, next_client);
    assert_eq!(
        transport.pooled_client_count(),
        0,
        "swap_network_config must evict stale proxy clients"
    );
}
