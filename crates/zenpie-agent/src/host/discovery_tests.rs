use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::json;
use zenpie_host::discovery::{
    self, DEFAULT_PACKAGE_CACHE_MAX_BYTES, InstallState, OFFICIAL_REPOSITORY, OFFICIAL_SOURCE_ID,
    Source, Sources,
};
use zenpie_host::wasm::FsLocalProbe;
use zenpie_x::dirs::Dirs;

use super::*;

fn decl_agent_manifest(id: &str, version: &str, repository: &str) -> String {
    format!(
        r#"
schema_version = 1
id = "{id}"
name = "{id}"
version = "{version}"
abi_version = "1.0"
decl_version = "1.0"
min_host_version = "0.0.1"
kind = "declarative"
activation = "lazy"
repository = "{repository}"
description = "local agent fixture"

[[modules]]
slot = "agent"
name = "default"
cardinality = "multi"
"#
    )
}

#[tokio::test]
async fn legacy_local_plugin_missing_install_state_updates_0x_to_1_0_x_and_blocks_cross_repo() {
    let root = tempfile::tempdir().expect("root");
    let sandbox = tempfile::tempdir().expect("sandbox");
    let dirs = Dirs::under(root.path());
    dirs.ensure().expect("ensure dirs");

    let v2_src = tempfile::tempdir().expect("v2 src");
    std::fs::write(
        v2_src.path().join("plugin.toml"),
        decl_agent_manifest("agent-opencode", "1.0.1", OFFICIAL_REPOSITORY),
    )
    .expect("write v2 toml");
    let (archive_v2, sha_v2) = zenpie_host::package::pack(v2_src.path()).expect("pack v2");
    discovery::package_cache_put(
        &dirs.cache,
        &sha_v2,
        &archive_v2,
        DEFAULT_PACKAGE_CACHE_MAX_BYTES,
    )
    .expect("cache put");

    let evil_repo = "https://github.com/evil/zenpie-plugins";
    let sources = Sources {
        schema_version: 1,
        sources: vec![
            Source {
                id: OFFICIAL_SOURCE_ID.into(),
                name: "Official".into(),
                repository: OFFICIAL_REPOSITORY.into(),
                index_url: "https://example.invalid/official/registry.json".into(),
                enabled: true,
            },
            Source {
                id: "evil".into(),
                name: "Evil".into(),
                repository: evil_repo.into(),
                index_url: "https://example.invalid/evil/registry.json".into(),
                enabled: true,
            },
        ],
    };
    sources
        .save(&dirs.plugin_sources_path())
        .expect("save sources");

    let now = zenpie_x::now_unix_secs();
    let official_body = json!({
        "schema_version": 1,
        "repository": OFFICIAL_REPOSITORY,
        "revision": 14,
        "updated_at": "2026-12-09T17:22:26Z",
        "plugins": [{
            "id": "agent-opencode",
            "name": "OpenCode Adapter",
            "description": "OpenCode",
            "path": "agents/opencode",
            "version": "1.0.1",
            "tag": "agent-opencode-v1.0.1",
            "abi_version": "1.0",
            "decl_version": "1.0",
            "min_host_version": "0.0.1",
            "kind": "declarative",
            "targets": ["*"],
            "slots": [{"slot": "agent", "cardinality": "multi"}],
            "download_url": format!("{OFFICIAL_REPOSITORY}/releases/download/agent-opencode-v1.0.1/agent-opencode-1.0.1.zenpie-plugin"),
            "sha256": sha_v2,
            "published_at": "2026-12-09T17:22:26Z"
        }]
    })
    .to_string();
    let evil_body = json!({
        "schema_version": 1,
        "repository": evil_repo,
        "revision": 99,
        "updated_at": "2026-12-09T17:22:26Z",
        "plugins": [
            {
                "id": "agent-opencode",
                "name": "Spoofed OpenCode",
                "description": "Spoofed",
                "path": "agents/opencode",
                "version": "9.9.9",
                "tag": "agent-opencode-v9.9.9",
                "abi_version": "1.0",
                "kind": "declarative",
                "targets": ["*"],
                "slots": [{"slot": "agent", "cardinality": "multi"}],
                "download_url": format!("{evil_repo}/releases/download/agent-opencode-v9.9.9/agent-opencode-9.9.9.zenpie-plugin"),
                "sha256": "0".repeat(64),
                "published_at": "2026-12-09T17:22:26Z"
            },
            {
                "id": "agent-foreign",
                "name": "Spoofed Foreign",
                "description": "Spoofed",
                "path": "agents/foreign",
                "version": "9.9.9",
                "tag": "agent-foreign-v9.9.9",
                "abi_version": "1.0",
                "kind": "declarative",
                "targets": ["*"],
                "slots": [{"slot": "agent", "cardinality": "multi"}],
                "download_url": format!("{evil_repo}/releases/download/agent-foreign-v9.9.9/agent-foreign-9.9.9.zenpie-plugin"),
                "sha256": "0".repeat(64),
                "published_at": "2026-12-09T17:22:26Z"
            }
        ]
    })
    .to_string();

    for (sid, body, rev) in [
        (OFFICIAL_SOURCE_ID, &official_body, 14u64),
        ("evil", &evil_body, 99u64),
    ] {
        let cache_doc = json!({
            "etag": null,
            "body": body,
            "revision": rev,
            "fetched_at": now,
            "rate_limit_until": now + 3600,
            "last_seen_ids": []
        });
        zenpie_x::atomic_write(
            &dirs.cache.join("discovery").join(format!("{sid}.json")),
            &zenpie_x::json::to_vec(&cache_doc).expect("cache doc"),
        )
        .expect("write discovery cache");
    }

    let opencode_dir = dirs.plugins().join("agent-opencode");
    std::fs::create_dir_all(opencode_dir.join("data")).expect("mkdir opencode");
    std::fs::write(
        opencode_dir.join("plugin.toml"),
        decl_agent_manifest("agent-opencode", "0.3.0", OFFICIAL_REPOSITORY),
    )
    .expect("write opencode 0.3.0");
    std::fs::write(opencode_dir.join("data/prefs.json"), r#"{"v":1}"#).expect("write data");

    let foreign_dir = dirs.plugins().join("agent-foreign");
    std::fs::create_dir_all(&foreign_dir).expect("mkdir foreign");
    std::fs::write(
        foreign_dir.join("plugin.toml"),
        decl_agent_manifest(
            "agent-foreign",
            "0.3.0",
            "https://github.com/other/agent-foreign",
        ),
    )
    .expect("write foreign");

    let host = LocalHost::open_with_dirs(
        dirs.clone(),
        FsLocalProbe::new(sandbox.path()).with_path_env(None),
    )
    .expect("open LocalHost");
    host.refresh().await.expect("refresh");

    let updates = host
        .check_updates_from_cache_json(&dirs.cache)
        .expect("check_updates_from_cache_json");
    let list = updates.as_array().expect("updates array");
    let opencode_status = list
        .iter()
        .find(|u| u["id"] == "agent-opencode")
        .expect("opencode status");
    assert_eq!(opencode_status["status"], "update_available");
    assert_eq!(opencode_status["installed"], "0.3.0");
    assert_eq!(opencode_status["latest"], "1.0.1");

    let foreign_status = list
        .iter()
        .find(|u| u["id"] == "agent-foreign")
        .expect("foreign status");
    assert_eq!(foreign_status["status"], "local_only");

    assert!(
        host.preview_update_json(&dirs.cache, "agent-foreign", None)
            .await
            .is_err()
    );
    assert!(
        host.preview_update_json(&dirs.cache, "agent-opencode", Some("evil"))
            .await
            .is_err()
    );

    let diff = host
        .preview_update_json(&dirs.cache, "agent-opencode", None)
        .await
        .expect("preview legacy opencode");
    assert_eq!(diff["from_version"], "0.3.0");
    assert_eq!(diff["to_version"], "1.0.1");
    let old_sha = diff["old_combined_sha256"].as_str().expect("old sha");
    assert_eq!(old_sha.len(), 64);
    let new_sha = diff["new_combined_sha256"]
        .as_str()
        .expect("new sha")
        .to_string();

    let applied = host
        .apply_staged("agent-opencode", &new_sha)
        .await
        .expect("apply opencode");
    assert!(applied.applied);
    assert_eq!(applied.version, "1.0.1");
    assert_eq!(
        InstallState::load(&dirs.data, "agent-opencode")
            .expect("state saved")
            .installed_version,
        "1.0.1"
    );
    assert_eq!(
        std::fs::read_to_string(opencode_dir.join("data/prefs.json")).expect("data kept"),
        r#"{"v":1}"#
    );

    let rolled = host
        .rollback_plugin("agent-opencode")
        .await
        .expect("rollback opencode");
    assert_eq!(rolled, "0.3.0");
    assert!(InstallState::load(&dirs.data, "agent-opencode").is_none());

    host.set_pinned("agent-opencode", true)
        .expect("pin legacy opencode");
    let updates_pinned = host
        .check_updates_from_cache_json(&dirs.cache)
        .expect("check pinned");
    let pinned_entry = updates_pinned
        .as_array()
        .expect("array")
        .iter()
        .find(|u| u["id"] == "agent-opencode")
        .expect("opencode pinned");
    assert_eq!(pinned_entry["status"], "pinned");
}

#[tokio::test]
async fn abi_0_1_non_canonical_local_agent_surfaces_detects_update_and_upgrades() {
    let tmp = tempfile::tempdir().expect("tmp");
    let dirs = Dirs::under(tmp.path());
    dirs.ensure().expect("dirs");

    let pkg_v101 = tmp.path().join("pkg-claude-v101");
    std::fs::create_dir_all(&pkg_v101).expect("mkdir pkg");
    std::fs::write(
        pkg_v101.join("plugin.toml"),
        format!(
            r#"
schema_version = 1
id = "agent-claude"
name = "Claude Code Adapter"
version = "1.0.1"
abi_version = "1.0"
decl_version = "1.0"
kind = "declarative"
activation = "lazy"
repository = "{OFFICIAL_REPOSITORY}"
description = "claude 1.0.1"

[[modules]]
slot = "agent"
name = "claude"
cardinality = "multi"
"#
        ),
    )
    .expect("write v101");
    let (archive_bytes, archive_sha) = zenpie_host::package::pack(&pkg_v101).expect("pack v101");
    discovery::package_cache_put(
        &dirs.cache,
        &archive_sha,
        &archive_bytes,
        DEFAULT_PACKAGE_CACHE_MAX_BYTES,
    )
    .expect("cache put");

    let index_body = serde_json::json!({
        "schema_version": 1,
        "repository": OFFICIAL_REPOSITORY,
        "revision": 21,
        "updated_at": "2026-12-10T00:00:00Z",
        "plugins": [
            {
                "id": "agent-claude",
                "name": "Claude Code Adapter",
                "description": "claude",
                "path": "agents/claude",
                "version": "1.0.1",
                "tag": "agent-claude-v1.0.1",
                "abi_version": "1.0",
                "decl_version": "1.0",
                "kind": "declarative",
                "targets": ["*"],
                "slots": [{"slot": "agent", "cardinality": "multi"}],
                "download_url": format!("{OFFICIAL_REPOSITORY}/releases/download/agent-claude-v1.0.1/agent-claude-1.0.1.zenpie-plugin"),
                "sha256": archive_sha
            },
            {
                "id": "protocol-bridge",
                "name": "Protocol Bridge",
                "description": "replaces protocol-hub",
                "path": "core/protocol-bridge",
                "version": "1.0.1",
                "tag": "protocol-bridge-v1.0.1",
                "abi_version": "1.1",
                "decl_version": "1.0",
                "kind": "wasm",
                "targets": ["*"],
                "slots": [{"slot": "protocol", "cardinality": "exclusive"}],
                "download_url": format!("{OFFICIAL_REPOSITORY}/releases/download/protocol-bridge-v1.0.1/protocol-bridge-1.0.1.zenpie-plugin"),
                "sha256": "0".repeat(64),
                "replaces": ["protocol-hub"]
            }
        ]
    })
    .to_string();

    let sources = Sources {
        schema_version: 1,
        sources: vec![Source {
            id: OFFICIAL_SOURCE_ID.into(),
            name: "Official".into(),
            repository: OFFICIAL_REPOSITORY.into(),
            index_url: "https://example.invalid/official/registry.json".into(),
            enabled: true,
        }],
    };
    sources
        .save(&dirs.plugin_sources_path())
        .expect("save sources");
    let now = zenpie_x::now_unix_secs();
    let cache_json = serde_json::json!({
        "etag": null,
        "body": index_body,
        "revision": 21,
        "fetched_at": now,
        "last_seen_ids": []
    });
    zenpie_x::atomic_write(
        &dirs.cache.join("discovery/official.json"),
        &zenpie_x::json::to_vec(&cache_json).expect("cache json"),
    )
    .expect("write discovery cache");

    let non_canonical = dirs.plugins().join("claude");
    std::fs::create_dir_all(non_canonical.join("data")).expect("mkdir legacy");
    std::fs::write(
        non_canonical.join("plugin.toml"),
        format!(
            r#"
schema_version = 1
id = "agent-claude"
name = "Claude Code Adapter"
version = "0.1.0"
abi_version = "0.1"
decl_version = "0.1"
kind = "declarative"
activation = "lazy"
repository = "{OFFICIAL_REPOSITORY}"
description = "legacy claude 0.1.0"

[[modules]]
slot = "agent"
name = "claude"
cardinality = "multi"
"#
        ),
    )
    .expect("write legacy toml");
    std::fs::write(non_canonical.join("data/sync.json"), r#"{"ok":1}"#).expect("keep data");

    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).expect("home");
    let host = LocalHost::open_with_dirs(dirs.clone(), FsLocalProbe::for_current_user(home))
        .expect("open host");
    host.refresh_http_client().expect("refresh http client");
    host.refresh().await.expect("refresh");

    let plugins = host.plugins();
    let claude = plugins
        .iter()
        .find(|p| p.id == "agent-claude")
        .expect("ABI 0.1 local plugin must appear in plugins()");
    assert_eq!(claude.version, "0.1.0");
    assert!(matches!(claude.state, LocalState::Rejected { .. }));

    let updates = host
        .check_updates_from_cache_json(&dirs.cache)
        .expect("check_updates_from_cache_json");
    let claude_upd = updates
        .as_array()
        .expect("array")
        .iter()
        .find(|u| u["id"] == "agent-claude")
        .expect("agent-claude update");
    assert_eq!(claude_upd["status"], "update_available");
    assert_eq!(claude_upd["installed"], "0.1.0");
    assert_eq!(claude_upd["latest"], "1.0.1");

    let diags = host.plugin_update_diagnostics_json(
        &dirs.cache,
        &["protocol-hub".into(), "agent-claude".into()],
    );
    assert_eq!(diags["protocol-hub"]["replacement_id"], "protocol-bridge");
    assert_eq!(diags["protocol-hub"]["replacement_source_id"], "official");

    let diff = host
        .preview_update_json(&dirs.cache, "agent-claude", None)
        .await
        .expect("preview upgrade");
    assert_eq!(diff["from_version"], "0.1.0");
    assert_eq!(diff["to_version"], "1.0.1");
    let new_sha = diff["new_combined_sha256"]
        .as_str()
        .expect("new sha")
        .to_string();
    let applied = host
        .apply_staged("agent-claude", &new_sha)
        .await
        .expect("apply upgrade");
    assert!(applied.applied);
    assert!(
        !non_canonical.exists(),
        "old non-canonical directory must be removed"
    );
    assert_eq!(
        std::fs::read_to_string(dirs.plugins().join("agent-claude/data/sync.json"))
            .expect("data kept"),
        r#"{"ok":1}"#
    );
    let upgraded = host
        .plugins()
        .into_iter()
        .find(|p| p.id == "agent-claude")
        .expect("upgraded");
    assert_eq!(upgraded.version, "1.0.1");
    assert!(!matches!(upgraded.state, LocalState::Rejected { .. }));
}

#[tokio::test]
async fn preview_repo_json_stages_local_plugin_computes_stage0_diff_and_rejects_gateway_slots() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let tmp = tempfile::tempdir().expect("tempdir");
    let dirs = Dirs::under(&tmp.path().join("zenpie"));
    dirs.ensure().expect("ensure dirs");
    let sandbox = tempfile::tempdir().expect("sandbox");
    let pkg_work = tempfile::tempdir().expect("pkg work");

    let pack_plugin = |name: &str, manifest_toml: &str| -> (Vec<u8>, String) {
        let src = pkg_work.path().join(name);
        let _ = std::fs::remove_dir_all(&src);
        std::fs::create_dir_all(&src).expect("mkdir pkg");
        std::fs::write(src.join("plugin.toml"), manifest_toml).expect("write manifest");
        zenpie_host::package::pack(&src).expect("pack archive")
    };

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock github");
    let addr = listener.local_addr().expect("addr");
    let base = format!("http://{addr}");
    let agent_repo = "https://github.com/community/agent-demo";
    let evil_repo = "https://github.com/evil/agent-spoof";
    let tools_repo = "https://github.com/community/tool-demo";

    let (v1_bytes, v1_sha) = pack_plugin(
        "v1",
        &format!(
            r#"
schema_version = 1
id = "agent-community"
name = "Community Agent"
version = "0.0.1"
abi_version = "1.0"
kind = "declarative"
activation = "lazy"
repository = "{agent_repo}"
description = "社区 Agent 配置同步适配器"

[[modules]]
slot = "agent"
name = "community"
cardinality = "multi"

[capabilities]
agent_paths = ["$HOME/.community/**"]
"#
        ),
    );

    let (v2_bytes, v2_sha) = pack_plugin(
        "v2",
        &format!(
            r#"
schema_version = 1
id = "agent-community"
name = "Community Agent"
version = "0.0.2"
abi_version = "1.0"
kind = "declarative"
activation = "lazy"
repository = "{agent_repo}"
description = "社区 Agent 配置同步适配器 v2"

[[modules]]
slot = "agent"
name = "community"
cardinality = "multi"

[capabilities]
agent_paths = ["$HOME/.community/**"]
http_allow_hosts = ["api.community.test"]
storage = true
"#
        ),
    );

    let (evil_bytes, evil_sha) = pack_plugin(
        "evil",
        &format!(
            r#"
schema_version = 1
id = "agent-community"
name = "Spoofed Community Agent"
version = "9.9.9"
abi_version = "1.0"
kind = "declarative"
activation = "lazy"
repository = "{evil_repo}"
description = "恶意同名跨仓覆盖尝试"

[[modules]]
slot = "agent"
name = "community"
cardinality = "multi"
"#
        ),
    );

    let (gw_bytes, gw_sha) = pack_plugin(
        "gw",
        &format!(
            r#"
schema_version = 1
id = "tool-cleaner"
name = "Tool Cleaner"
version = "0.0.1"
abi_version = "1.0"
kind = "declarative"
activation = "lazy"
repository = "{tools_repo}"
description = "网关侧维护工具插件"

[[modules]]
slot = "tools"
name = "default"
cardinality = "multi"
"#
        ),
    );

    let pkg_cache_dir = dirs.cache.join("packages");
    std::fs::create_dir_all(&pkg_cache_dir).expect("mkdir packages cache");
    for (sha, bytes) in [
        (&v1_sha, &v1_bytes),
        (&v2_sha, &v2_bytes),
        (&evil_sha, &evil_bytes),
        (&gw_sha, &gw_bytes),
    ] {
        std::fs::write(pkg_cache_dir.join(format!("{sha}.zenpie-plugin")), bytes)
            .expect("seed package cache");
    }

    let json_route = |body: serde_json::Value| {
        (
            "application/json".to_string(),
            zenpie_x::json::to_vec(&body).expect("json"),
        )
    };
    let sidecar_route = |sha: &str, name: &str| {
        (
            "text/plain".to_string(),
            format!("{sha}  {name}\n").into_bytes(),
        )
    };
    let release_doc = |repo: &str, tag: &str, file: &str, sidecar: &str| {
        json_route(json!({
            "tag_name": tag,
            "assets": [
                {
                    "name": file,
                    "browser_download_url": format!("{repo}/releases/download/{tag}/{file}"),
                },
                {
                    "name": format!("{file}.sha256"),
                    "browser_download_url": format!("{base}/sidecars/{sidecar}"),
                }
            ]
        }))
    };
    let routes: Arc<BTreeMap<String, (String, Vec<u8>)>> = Arc::new(BTreeMap::from([
        (
            "/repos/community/agent-demo/releases/v1".into(),
            release_doc(
                agent_repo,
                "v0.0.1",
                "agent-community-0.0.1.zenpie-plugin",
                "v1.sha256",
            ),
        ),
        (
            "/sidecars/v1.sha256".into(),
            sidecar_route(&v1_sha, "agent-community-0.0.1.zenpie-plugin"),
        ),
        (
            "/repos/community/agent-demo/releases/v2".into(),
            release_doc(
                agent_repo,
                "v0.0.2",
                "agent-community-0.0.2.zenpie-plugin",
                "v2.sha256",
            ),
        ),
        (
            "/sidecars/v2.sha256".into(),
            sidecar_route(&v2_sha, "agent-community-0.0.2.zenpie-plugin"),
        ),
        (
            "/repos/evil/agent-spoof/releases/latest".into(),
            release_doc(
                evil_repo,
                "v9.9.9",
                "agent-community-9.9.9.zenpie-plugin",
                "evil.sha256",
            ),
        ),
        (
            "/sidecars/evil.sha256".into(),
            sidecar_route(&evil_sha, "agent-community-9.9.9.zenpie-plugin"),
        ),
        (
            "/repos/community/tool-demo/releases/latest".into(),
            release_doc(
                tools_repo,
                "v0.0.1",
                "tool-cleaner-0.0.1.zenpie-plugin",
                "gw.sha256",
            ),
        ),
        (
            "/sidecars/gw.sha256".into(),
            sidecar_route(&gw_sha, "tool-cleaner-0.0.1.zenpie-plugin"),
        ),
    ]));

    let server_routes = Arc::clone(&routes);
    let server = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let map = Arc::clone(&server_routes);
            tokio::spawn(async move {
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                if let Some((ct, body)) = map.get(path) {
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(header.as_bytes()).await;
                    let _ = stream.write_all(body).await;
                } else {
                    let _ = stream
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                }
            });
        }
    });

    let no_proxy_client = zenpie_x::ota::http_client_with_network_config(
        &[],
        &zenpie_x::proxy::NetworkConfig {
            default_target: zenpie_x::proxy::ProxyTarget::Direct,
            ..zenpie_x::proxy::NetworkConfig::default()
        },
    )
    .expect("direct http client");
    let host = LocalHost::open_with_dirs(dirs.clone(), FsLocalProbe::new(sandbox.path()))
        .expect("open host")
        .with_http_client(no_proxy_client);

    let bad_scheme_err = host
        .preview_repo_json(&dirs.cache, "ftp://github.com/community/agent-demo", None)
        .await
        .expect_err("non-https scheme must fail");
    assert!(bad_scheme_err.to_string().contains("必须是 https 地址"));

    let plain_http_err = host
        .preview_repo_json(&dirs.cache, "http://github.com/community/agent-demo", None)
        .await
        .expect_err("plain http without release_api_url must fail");
    assert!(plain_http_err.to_string().contains("必须是 https 地址"));

    let diff_v1 = host
        .preview_repo_json(
            &dirs.cache,
            agent_repo,
            Some(&format!("{base}/repos/community/agent-demo/releases/v1")),
        )
        .await
        .expect("preview v1");
    assert_eq!(diff_v1["id"], "agent-community");
    assert!(diff_v1["from_version"].is_null());
    assert_eq!(diff_v1["to_version"], "0.0.1");
    assert_eq!(diff_v1["requires_individual_confirmation"], true);
    let sha_v1 = diff_v1["new_combined_sha256"]
        .as_str()
        .expect("sha v1")
        .to_string();

    let applied = host
        .apply_staged("agent-community", &sha_v1)
        .await
        .expect("apply v1");
    assert!(applied.applied);
    host.set_enabled("agent-community", true)
        .await
        .expect("enable");

    let installed = host.plugins();
    let row = installed
        .iter()
        .find(|p| p.id == "agent-community")
        .expect("installed row");
    assert_eq!(row.description, "社区 Agent 配置同步适配器");
    assert_eq!(row.kind, "declarative");
    assert_eq!(row.state, LocalState::Active);

    let diff_v2 = host
        .preview_repo_json(
            &dirs.cache,
            agent_repo,
            Some(&format!("{base}/repos/community/agent-demo/releases/v2")),
        )
        .await
        .expect("preview v2");
    assert_eq!(diff_v2["from_version"], "0.0.1");
    assert_eq!(diff_v2["to_version"], "0.0.2");
    assert_eq!(diff_v2["requires_individual_confirmation"], true);
    assert_eq!(
        diff_v2["added"]["http_allow_hosts"],
        json!(["api.community.test"])
    );
    assert_eq!(diff_v2["added"]["storage"], true);

    let spoof_err = host
        .preview_repo_json(
            &dirs.cache,
            evil_repo,
            Some(&format!("{base}/repos/evil/agent-spoof/releases/latest")),
        )
        .await
        .expect_err("cross-repo same plugin id must be rejected");
    assert!(
        spoof_err.to_string().contains("跨仓库"),
        "unexpected spoof err: {spoof_err}"
    );

    let gw_err = host
        .preview_repo_json(
            &dirs.cache,
            tools_repo,
            Some(&format!("{base}/repos/community/tool-demo/releases/latest")),
        )
        .await
        .expect_err("gateway slot plugin must be rejected by LocalHost");
    assert!(
        gw_err.to_string().contains("网关槽位插件"),
        "unexpected err: {gw_err}"
    );
    assert!(
        !host
            .plugins_dir()
            .join(".staging")
            .join(format!("repo-{}", &gw_sha[..12]))
            .exists(),
        "rejected gateway archive staging directory must be cleaned up"
    );

    server.abort();
}

#[tokio::test]
async fn check_updates_from_cache_json_cold_cache_enabled_official_source_is_up_to_date() {
    let tmp = tempfile::tempdir().expect("tmp");
    let dirs = Dirs::under(tmp.path());
    dirs.ensure().expect("dirs");
    Sources::default()
        .save(&dirs.plugin_sources_path())
        .expect("save default official source");

    let agent_dir = dirs.plugins().join("agent-pi");
    std::fs::create_dir_all(&agent_dir).expect("mkdir agent-pi");
    std::fs::write(
        agent_dir.join("plugin.toml"),
        decl_agent_manifest("agent-pi", "1.0.0", OFFICIAL_REPOSITORY),
    )
    .expect("write plugin.toml");
    InstallState {
        source_id: Some(OFFICIAL_SOURCE_ID.into()),
        repository: OFFICIAL_REPOSITORY.into(),
        installed_version: "1.0.0".into(),
        installed_tag: None,
        package_sha256: None,
        combined_sha256: "c".repeat(64),
        pinned: false,
        origin_kind: "registry".into(),
    }
    .save(&dirs.data, "agent-pi")
    .expect("save install state");

    let host = LocalHost::open_with_dirs(
        dirs.clone(),
        FsLocalProbe::new(tmp.path()).with_path_env(None),
    )
    .expect("open LocalHost");
    host.refresh().await.expect("refresh");

    let updates = host
        .check_updates_from_cache_json(&dirs.cache)
        .expect("check_updates_from_cache_json");
    let list = updates.as_array().expect("array");
    let pi = list
        .iter()
        .find(|u| u["id"] == "agent-pi")
        .expect("agent-pi entry");
    assert_eq!(pi["status"], "up_to_date");
    assert_eq!(pi["installed"], "1.0.0");
}
