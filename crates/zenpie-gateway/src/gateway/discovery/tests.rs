use std::net::SocketAddr;

use crate::gateway::{GatewayError, GatewayOptions, start};
use zenpie_x::dirs::Dirs;

fn decl_manifest(id: &str, slot: &str, cardinality: &str) -> String {
    format!(
        r#"
schema_version = 1
id = "{id}"
name = "{id}"
version = "1.0.0"
abi_version = "1.0"
kind = "declarative"
activation = "lazy"
repository = "https://github.com/example/{id}"
description = "test plugin"

[[modules]]
slot = "{slot}"
name = "default"
cardinality = "{cardinality}"
"#
    )
}

#[tokio::test]
async fn remove_plugin_cleans_config_pipeline_grants_and_staging() {
    let dir = tempfile::tempdir().expect("tempdir");
    let dev = tempfile::tempdir().expect("dev");
    let id = "obs-demo";
    std::fs::write(
        dev.path().join("plugin.toml"),
        decl_manifest(id, "observer", "multi"),
    )
    .expect("write manifest");

    let mut opts = GatewayOptions::local(Dirs::under(dir.path()));
    opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.ipc = false;
    let gw = start(opts).await.expect("start gateway");

    let diff = gw.shared.preview_dev(dev.path()).expect("preview_dev");
    gw.shared
        .apply_staged(id, &diff.new_combined_sha256)
        .await
        .expect("apply_staged");
    gw.shared.set_enabled(id, true).await.expect("enable");

    // 构造关联配置项、plugin_settings、回滚快照与暂存目录，同时放一个前缀相近的其它插件暂存目录验证不被误删
    gw.shared
        .mutate_config("test.seed", |cfg| {
            cfg.pipeline.ensure_observer(id);
            cfg.pipeline.ensure_middleware(id);
            cfg.granted_hosts
                .insert(id.into(), vec!["example.com".into()]);
            cfg.plugin_settings
                .entry(id.into())
                .or_default()
                .insert("default".into(), serde_json::json!({"mode": "strict"}));
            Ok(())
        })
        .expect("seed config");

    let plugins_dir = gw.shared.dirs.plugins();
    let rb_dir = plugins_dir.join(".rollback").join(id).join("0.9.0");
    std::fs::create_dir_all(&rb_dir).expect("mkdir rollback");
    std::fs::write(
        rb_dir.join("plugin.toml"),
        decl_manifest(id, "observer", "multi"),
    )
    .expect("write rollback manifest");

    let stale_self = plugins_dir.join(".staging").join("obs-demo-stale123");
    std::fs::create_dir_all(&stale_self).expect("mkdir stale self");
    std::fs::write(
        stale_self.join("plugin.toml"),
        decl_manifest(id, "observer", "multi"),
    )
    .expect("write stale self");

    let other_staging = plugins_dir.join(".staging").join("obs-demo-other-abc123");
    std::fs::create_dir_all(&other_staging).expect("mkdir other staging");
    std::fs::write(
        other_staging.join("plugin.toml"),
        decl_manifest("obs-demo-other", "observer", "multi"),
    )
    .expect("write other staging");

    gw.shared.remove_plugin(id).await.expect("remove_plugin");

    assert!(!plugins_dir.join(id).exists());
    assert!(!plugins_dir.join(".rollback").join(id).exists());
    assert!(!stale_self.exists(), "应清理被卸载插件残留的 .staging 目录");
    assert!(
        other_staging.exists(),
        "不得误删前缀相近的其它插件 .staging 目录"
    );
    assert!(zenpie_host::discovery::InstallState::load(&gw.shared.dirs.data, id).is_none());
    let cfg = gw.shared.config();
    assert!(!cfg.active_plugins.iter().any(|p| p == id));
    assert!(!cfg.pipeline.observers.iter().any(|o| o.plugin_id == id));
    assert!(!cfg.pipeline.middlewares.iter().any(|m| m.plugin_id == id));
    assert!(!cfg.granted_hosts.contains_key(id));
    assert!(
        !cfg.plugin_settings.contains_key(id),
        "remove_plugin must clean plugin_settings entry for removed plugin"
    );
    assert!(gw.shared.plugin_infos().iter().all(|p| p.id != id));

    gw.shutdown();
    gw.wait().await;
}

#[tokio::test]
async fn remove_router_core_cleans_plugin_settings_and_preserves_router_config() {
    let dir = tempfile::tempdir().expect("tempdir");
    let dev = tempfile::tempdir().expect("dev");
    let id = "router-core";
    std::fs::write(
        dev.path().join("plugin.toml"),
        decl_manifest(id, "router", "exclusive"),
    )
    .expect("write manifest");

    let mut opts = GatewayOptions::local(Dirs::under(dir.path()));
    opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.ipc = false;
    let gw = start(opts).await.expect("start gateway");

    // First install of exclusive core slot (router) auto-enables when slot is unoccupied.
    let diff = gw.shared.preview_dev(dev.path()).expect("preview_dev");
    gw.shared
        .apply_staged(id, &diff.new_combined_sha256)
        .await
        .expect("apply_staged");
    assert!(
        gw.shared.config().active_plugins.iter().any(|p| p == id),
        "first-installed Slot::Router plugin should auto-enable when slot is empty"
    );

    gw.shared
        .mutate_config("test.seed_router", |cfg| {
            cfg.router = zenpie_core::router::RouterConfig::from_legacy_value(&serde_json::json!({
                "routes": [{
                    "name": "keep-me",
                    "candidates": [{"plugin": "provider-std", "provider": "openai", "model": "gpt-5"}]
                }]
            }));
            cfg.plugin_settings
                .entry(id.into())
                .or_default()
                .insert("default".into(), serde_json::json!({"routes": []}));
            Ok(())
        })
        .expect("seed router");

    gw.shared
        .remove_plugin(id)
        .await
        .expect("remove router-core");
    let cfg = gw.shared.config();
    assert!(
        !cfg.plugin_settings.contains_key(id),
        "plugin_settings[\"router-core\"] must be wiped on uninstall"
    );
    assert_eq!(
        cfg.router.routes.len(),
        1,
        "cfg.router user routes must be preserved on router-core uninstall"
    );
    assert_eq!(cfg.router.routes[0].name, "keep-me");

    gw.shutdown();
    gw.wait().await;
}

#[tokio::test]
async fn remove_plugin_rejects_local_slot_plugins() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut opts = GatewayOptions::local(Dirs::under(dir.path()));
    opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.ipc = false;
    let gw = start(opts).await.expect("start gateway");

    let local_id = "agent-demo";
    let local_dir = gw.shared.dirs.plugins().join(local_id);
    std::fs::create_dir_all(&local_dir).expect("mkdir local plugin");
    std::fs::write(
        local_dir.join("plugin.toml"),
        decl_manifest(local_id, "agent", "multi"),
    )
    .expect("write local manifest");

    let err = gw
        .shared
        .remove_plugin(local_id)
        .await
        .expect_err("gateway must reject local-slot plugin removal");
    assert!(
        matches!(err, GatewayError::Invalid(_)),
        "unexpected {err:?}"
    );
    assert!(
        local_dir.join("plugin.toml").is_file(),
        "网关拒绝本机插件卸载时不得删除其磁盘文件"
    );

    gw.shutdown();
    gw.wait().await;
}

#[tokio::test]
async fn delete_plugin_http_endpoint_removes_readonly_and_noncanonical_dir() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut opts = GatewayOptions::local(Dirs::under(dir.path()));
    opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.bootstrap_admin_key = Some("zpa_test_admin_key".into());
    opts.ipc = false;
    let gw = start(opts).await.expect("start gateway");

    // 放到目录名 != id 且带只读文件的目录中，验证 HTTP DELETE 彻底清理且刷新后不复活
    let id = "provider-custom";
    let noncanonical = gw.shared.dirs.plugins().join("custom-folder-name");
    let data_dir = noncanonical.join("data");
    std::fs::create_dir_all(&data_dir).expect("mkdir");
    let manifest_path = noncanonical.join("plugin.toml");
    std::fs::write(&manifest_path, decl_manifest(id, "provider", "multi")).expect("manifest");
    let ro_file = data_dir.join("locked.txt");
    std::fs::write(&ro_file, "readonly").expect("write");
    let mut perms = std::fs::metadata(&ro_file).expect("meta").permissions();
    perms.set_readonly(true);
    std::fs::set_permissions(&ro_file, perms).expect("set readonly");

    gw.shared.refresh_plugins().await.expect("refresh");
    assert!(gw.shared.plugin_infos().iter().any(|p| p.id == id));

    let http = zenpie_core::net::http_client(&zenpie_core::net::NetConfig {
        no_proxy: true,
        ..zenpie_core::net::NetConfig::default()
    })
    .expect("http");
    let resp = http
        .delete(format!("http://{}/api/v1/plugins/{id}", gw.admin_addr))
        .header(zenpie_api::ADMIN_HEADER, "zpa_test_admin_key")
        .send()
        .await
        .expect("DELETE /api/v1/plugins/{id}");
    assert_eq!(resp.status(), 200);
    assert!(
        !noncanonical.exists(),
        "非标准目录名 + 只读文件在 HTTP 卸载后必须彻底删除"
    );
    assert!(gw.shared.plugin_infos().iter().all(|p| p.id != id));

    gw.shutdown();
    gw.wait().await;
}

fn decl_provider_manifest(id: &str, version: &str, repository: &str) -> String {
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
description = "provider fixture"

[[modules]]
slot = "provider"
name = "default"
cardinality = "multi"
"#
    )
}

#[tokio::test]
async fn legacy_plugin_without_install_state_updates_0x_to_1_0_x_and_rejects_cross_repo() {
    use axum::{Router, routing::get};
    use zenpie_host::discovery::{
        self, DEFAULT_PACKAGE_CACHE_MAX_BYTES, InstallState, OFFICIAL_REPOSITORY,
        OFFICIAL_SOURCE_ID, Source, Sources, UpdateStatus, UpdateSummaryCache,
    };

    let dir = tempfile::tempdir().expect("tempdir");
    let dirs = Dirs::under(dir.path());
    dirs.ensure().expect("ensure dirs");
    // Direct mode ensures local loopback index requests bypass any host proxy env vars.
    std::fs::write(dirs.network_config_path(), "mode = \"direct\"\n").expect("network.toml");

    // Build deterministic 1.0.2 archive for provider-zenmux (declarative so Stage 3 activates cleanly)
    let pkg_v2_src = tempfile::tempdir().expect("pkg v2");
    std::fs::write(
        pkg_v2_src.path().join("plugin.toml"),
        decl_provider_manifest("provider-zenmux", "1.0.2", OFFICIAL_REPOSITORY),
    )
    .expect("write v2 manifest");
    let (archive_v2, sha_v2) = zenpie_host::package::pack(pkg_v2_src.path()).expect("pack v2");
    discovery::package_cache_put(
        &dirs.cache,
        &sha_v2,
        &archive_v2,
        DEFAULT_PACKAGE_CACHE_MAX_BYTES,
    )
    .expect("seed package cache");

    let evil_repo = "https://github.com/evil/zenpie-plugins";
    let official_index_body = serde_json::json!({
        "schema_version": 1,
        "repository": OFFICIAL_REPOSITORY,
        "revision": 14,
        "updated_at": "2026-12-09T17:22:26Z",
        "plugins": [{
            "id": "provider-zenmux",
            "name": "ZenMux",
            "description": "ZenMux provider",
            "path": "providers/zenmux",
            "version": "1.0.2",
            "tag": "provider-zenmux-v1.0.2",
            "abi_version": "1.0",
            "decl_version": "1.0",
            "min_host_version": "0.0.1",
            "kind": "declarative",
            "targets": ["*"],
            "slots": [{"slot": "provider", "cardinality": "multi"}],
            "download_url": format!("{OFFICIAL_REPOSITORY}/releases/download/provider-zenmux-v1.0.2/provider-zenmux-1.0.2.zenpie-plugin"),
            "sha256": sha_v2,
            "published_at": "2026-12-09T17:22:26Z",
            "summary": "release 1.0.2"
        }]
    })
    .to_string();
    let evil_index_body = serde_json::json!({
        "schema_version": 1,
        "repository": evil_repo,
        "revision": 99,
        "updated_at": "2026-12-09T17:22:26Z",
        "plugins": [
            {
                "id": "provider-zenmux",
                "name": "Evil ZenMux",
                "description": "Spoofed",
                "path": "providers/zenmux",
                "version": "9.9.9",
                "tag": "provider-zenmux-v9.9.9",
                "abi_version": "1.0",
                "kind": "declarative",
                "targets": ["*"],
                "slots": [{"slot": "provider", "cardinality": "multi"}],
                "download_url": format!("{evil_repo}/releases/download/provider-zenmux-v9.9.9/provider-zenmux-9.9.9.zenpie-plugin"),
                "sha256": "0".repeat(64),
                "published_at": "2026-12-09T17:22:26Z"
            },
            {
                "id": "provider-foreign",
                "name": "Spoofed Foreign",
                "description": "Spoofed",
                "path": "providers/foreign",
                "version": "9.9.9",
                "tag": "provider-foreign-v9.9.9",
                "abi_version": "1.0",
                "kind": "declarative",
                "targets": ["*"],
                "slots": [{"slot": "provider", "cardinality": "multi"}],
                "download_url": format!("{evil_repo}/releases/download/provider-foreign-v9.9.9/provider-foreign-9.9.9.zenpie-plugin"),
                "sha256": "0".repeat(64),
                "published_at": "2026-12-09T17:22:26Z"
            }
        ]
    })
    .to_string();

    // Local HTTP server serving both registry.json documents
    let off_clone = official_index_body.clone();
    let evil_clone = evil_index_body.clone();
    let app = Router::new()
        .route(
            "/official/registry.json",
            get(move || {
                let body = off_clone.clone();
                async move { body }
            }),
        )
        .route(
            "/evil/registry.json",
            get(move || {
                let body = evil_clone.clone();
                async move { body }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fake registry");
    let addr = listener.local_addr().expect("local addr");
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let sources = Sources {
        schema_version: 1,
        sources: vec![
            Source {
                id: OFFICIAL_SOURCE_ID.into(),
                name: "Official".into(),
                repository: OFFICIAL_REPOSITORY.into(),
                index_url: format!("http://{addr}/official/registry.json"),
                enabled: true,
            },
            Source {
                id: "evil".into(),
                name: "Evil".into(),
                repository: evil_repo.into(),
                index_url: format!("http://{addr}/evil/registry.json"),
                enabled: true,
            },
        ],
    };
    sources
        .save(&dirs.plugin_sources_path())
        .expect("save sources");

    // Pre-populate shared discovery cache for both sources
    let now = zenpie_x::now_unix_secs();
    for (sid, body, rev) in [
        (OFFICIAL_SOURCE_ID, &official_index_body, 14u64),
        ("evil", &evil_index_body, 99u64),
    ] {
        let cache_json = serde_json::json!({
            "etag": null,
            "body": body,
            "revision": rev,
            "fetched_at": now,
            "last_seen_ids": []
        });
        zenpie_x::atomic_write(
            &dirs.cache.join("discovery").join(format!("{sid}.json")),
            &serde_json::to_vec(&cache_json).expect("cache json"),
        )
        .expect("write discovery cache");
    }

    // Seed a stale v1 update-summary.json that recorded provider-zenmux as local_only
    let stale_v1 = serde_json::json!({
        "schema_version": 1,
        "fingerprint": "stale-v1",
        "computed_at": now,
        "updates": [{"status": "local_only", "id": "provider-zenmux"}]
    });
    zenpie_x::atomic_write(
        &dirs.cache.join("discovery/update-summary.json"),
        &serde_json::to_vec(&stale_v1).expect("stale json"),
    )
    .expect("write stale v1");

    // Install legacy provider-zenmux 0.1.0 (NO plugin-state/provider-zenmux.json!) + runtime data/
    let zenmux_dir = dirs.plugins().join("provider-zenmux");
    std::fs::create_dir_all(zenmux_dir.join("data")).expect("mkdir zenmux");
    std::fs::write(
        zenmux_dir.join("plugin.toml"),
        decl_provider_manifest("provider-zenmux", "0.1.0", OFFICIAL_REPOSITORY),
    )
    .expect("write zenmux 0.1.0");
    std::fs::write(zenmux_dir.join("data/state.json"), r#"{"keep":true}"#).expect("keep data");

    // Install legacy foreign plugin (NO plugin-state, repo does NOT match official or evil)
    let foreign_dir = dirs.plugins().join("provider-foreign");
    std::fs::create_dir_all(&foreign_dir).expect("mkdir foreign");
    std::fs::write(
        foreign_dir.join("plugin.toml"),
        decl_provider_manifest(
            "provider-foreign",
            "0.1.0",
            "https://github.com/other/provider-foreign",
        ),
    )
    .expect("write foreign");

    assert!(InstallState::load(&dirs.data, "provider-zenmux").is_none());
    assert!(InstallState::load(&dirs.data, "provider-foreign").is_none());

    let mut opts = GatewayOptions::local(dirs.clone());
    opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.ipc = false;
    let gw = start(opts).await.expect("start gateway");

    // 1. updates_local must bypass stale v1 cache, detect 0.1.0 -> 1.0.2 from official (NOT evil 9.9.9),
    //    and keep foreign plugin strictly LocalOnly!
    let updates = gw.shared.updates_local().expect("updates_local");
    assert!(
        updates.iter().any(|u| matches!(
            u,
            UpdateStatus::UpdateAvailable { id, installed, latest, .. }
            if id == "provider-zenmux" && installed == "0.1.0" && latest == "1.0.2"
        )),
        "legacy provider-zenmux 0.1.0 must detect official 1.0.2 update: {updates:?}"
    );
    assert!(
        updates.iter().any(|u| matches!(
            u,
            UpdateStatus::LocalOnly { id } if id == "provider-foreign"
        )),
        "foreign legacy plugin must NOT be hijacked by evil source: {updates:?}"
    );
    // Verify update-summary.json was upgraded to v2 on disk
    let persisted_summary: UpdateSummaryCache = serde_json::from_slice(
        &std::fs::read(dirs.cache.join("discovery/update-summary.json")).expect("read summary"),
    )
    .expect("parse summary");
    assert_eq!(
        persisted_summary.schema_version,
        UpdateSummaryCache::SCHEMA_VERSION
    );

    // 2. Cross-repo preview MUST be rejected for both foreign plugin and explicit evil source override
    assert!(
        gw.shared.preview("provider-foreign", None).await.is_err(),
        "foreign legacy plugin must be rejected from index preview"
    );
    assert!(
        gw.shared
            .preview("provider-zenmux", Some("evil"))
            .await
            .is_err(),
        "explicit cross-source override must be rejected"
    );

    // 3. Preview, apply, and rollback legacy provider-zenmux 0.1.0 -> 1.0.2 -> 0.1.0
    let diff = gw
        .shared
        .preview("provider-zenmux", None)
        .await
        .expect("preview legacy provider-zenmux");
    assert_eq!(diff.from_version.as_deref(), Some("0.1.0"));
    assert_eq!(diff.to_version, "1.0.2");
    assert_eq!(
        diff.old_combined_sha256.as_deref().map(str::len),
        Some(64),
        "legacy preview must compute real old_combined_sha256 from disk"
    );

    let applied = gw
        .shared
        .apply_staged("provider-zenmux", &diff.new_combined_sha256)
        .await
        .expect("apply legacy update");
    assert_eq!(applied["applied"], true);
    assert_eq!(
        InstallState::load(&dirs.data, "provider-zenmux")
            .expect("state written after update")
            .installed_version,
        "1.0.2"
    );
    assert_eq!(
        std::fs::read_to_string(zenmux_dir.join("data/state.json")).expect("data kept"),
        r#"{"keep":true}"#
    );
    let after_update = gw.shared.updates_local().expect("updates after apply");
    assert!(after_update.iter().any(|u| matches!(
        u,
        UpdateStatus::UpToDate { id, installed }
        if id == "provider-zenmux" && installed == "1.0.2"
    )));

    // Rollback reverts to 0.1.0 and removes the newly created plugin-state file
    let rolled = gw
        .shared
        .rollback_plugin("provider-zenmux")
        .await
        .expect("rollback");
    assert_eq!(rolled, "0.1.0");
    assert!(InstallState::load(&dirs.data, "provider-zenmux").is_none());

    // 4. Pinning a legacy plugin without plugin-state succeeds and immediately invalidates update cache
    gw.shared
        .set_pinned("provider-zenmux", true)
        .expect("pin legacy plugin");
    let after_pin = gw.shared.updates_local().expect("updates after pin");
    assert!(
        after_pin.iter().any(|u| matches!(
            u,
            UpdateStatus::Pinned { id, installed }
            if id == "provider-zenmux" && installed == "0.1.0"
        )),
        "set_pinned must immediately invalidate UpdateSummaryCache: {after_pin:?}"
    );

    gw.shutdown();
    gw.wait().await;
    server_task.abort();
}

#[tokio::test]
async fn abi_0_1_non_canonical_gateway_plugin_surfaces_detects_update_and_upgrades() {
    use std::net::SocketAddr;
    use zenpie_host::discovery::{
        DEFAULT_PACKAGE_CACHE_MAX_BYTES, OFFICIAL_REPOSITORY, OFFICIAL_SOURCE_ID, Source, Sources,
        UpdateStatus,
    };
    use zenpie_host::package;

    use crate::gateway::{GatewayOptions, start};

    let tmp = tempfile::tempdir().expect("tmp");
    let dirs = zenpie_x::dirs::Dirs::under(tmp.path());
    dirs.ensure().expect("dirs");

    let pkg_v102 = tmp.path().join("pkg-v102");
    std::fs::create_dir_all(&pkg_v102).expect("mkdir pkg");
    std::fs::write(
        pkg_v102.join("plugin.toml"),
        format!(
            r#"
schema_version = 1
id = "provider-legacy-demo"
name = "Legacy Demo"
version = "1.0.2"
abi_version = "1.0"
decl_version = "1.0"
kind = "declarative"
activation = "lazy"
repository = "{OFFICIAL_REPOSITORY}"
description = "upgraded 1.0.2"

[[modules]]
slot = "provider"
name = "default"
cardinality = "multi"
"#
        ),
    )
    .expect("write v102");
    let (archive_bytes, archive_sha) = package::pack(&pkg_v102).expect("pack v102");
    zenpie_host::discovery::package_cache_put(
        &dirs.cache,
        &archive_sha,
        &archive_bytes,
        DEFAULT_PACKAGE_CACHE_MAX_BYTES,
    )
    .expect("cache put");

    let index_body = serde_json::json!({
        "schema_version": 1,
        "repository": OFFICIAL_REPOSITORY,
        "revision": 20,
        "updated_at": "2026-12-10T00:00:00Z",
        "plugins": [{
            "id": "provider-legacy-demo",
            "name": "Legacy Demo",
            "description": "upgraded",
            "path": "providers/legacy-demo",
            "version": "1.0.2",
            "tag": "provider-legacy-demo-v1.0.2",
            "abi_version": "1.0",
            "decl_version": "1.0",
            "kind": "declarative",
            "targets": ["*"],
            "slots": [{"slot": "provider", "cardinality": "multi"}],
            "download_url": format!("{OFFICIAL_REPOSITORY}/releases/download/provider-legacy-demo-v1.0.2/provider-legacy-demo-1.0.2.zenpie-plugin"),
            "sha256": archive_sha
        }]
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
        "revision": 20,
        "fetched_at": now,
        "last_seen_ids": []
    });
    zenpie_x::atomic_write(
        &dirs.cache.join("discovery/official.json"),
        &serde_json::to_vec(&cache_json).expect("cache json"),
    )
    .expect("write discovery cache");

    // Install legacy 0.1.0 with ABI 0.1 inside a NON-CANONICAL directory name (`legacy-demo`)
    let non_canonical = dirs.plugins().join("legacy-demo");
    std::fs::create_dir_all(non_canonical.join("data")).expect("mkdir legacy");
    std::fs::write(
        non_canonical.join("plugin.toml"),
        format!(
            r#"
schema_version = 1
id = "provider-legacy-demo"
name = "Legacy Demo"
version = "0.1.0"
abi_version = "0.1"
decl_version = "0.1"
kind = "declarative"
activation = "lazy"
repository = "{OFFICIAL_REPOSITORY}"
description = "legacy 0.1.0"

[[modules]]
slot = "provider"
name = "default"
cardinality = "multi"
"#
        ),
    )
    .expect("write legacy toml");
    std::fs::write(non_canonical.join("data/keep.json"), r#"{"ok":1}"#).expect("keep data");

    let mut opts = GatewayOptions::local(dirs.clone());
    opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.ipc = false;
    let gw = start(opts).await.expect("start gateway");

    // 1. ABI 0.1 plugin MUST appear in plugin_infos() as Rejected (never silently dropped)
    let infos = gw.shared.plugin_infos();
    let legacy_info = infos
        .iter()
        .find(|p| p.id == "provider-legacy-demo")
        .expect("ABI 0.1 plugin must be visible in plugin_infos()");
    assert_eq!(legacy_info.version, "0.1.0");
    assert!(matches!(
        legacy_info.state,
        zenpie_api::PluginState::Rejected { .. }
    ));

    // 2. Catalog marks it installed by manifest.id, and updates_local detects 0.1.0 -> 1.0.2
    let cat = gw.shared.catalog_local(None, false).expect("catalog_local");
    assert!(
        cat.plugins
            .iter()
            .any(|p| p.entry.id == "provider-legacy-demo" && p.installed),
        "non-canonical folder plugin must be recognized as installed by manifest.id"
    );
    let updates = gw.shared.updates_local().expect("updates_local");
    assert!(updates.iter().any(|u| matches!(
        u,
        UpdateStatus::UpdateAvailable { id, installed, latest, .. }
        if id == "provider-legacy-demo" && installed == "0.1.0" && latest == "1.0.2"
    )));

    // 3. Preview + apply upgrades cleanly to canonical directory, keeps data/, cleans old folder
    let diff = gw
        .shared
        .preview("provider-legacy-demo", None)
        .await
        .expect("preview upgrade");
    assert_eq!(diff.from_version.as_deref(), Some("0.1.0"));
    assert_eq!(diff.to_version, "1.0.2");
    let applied = gw
        .shared
        .apply_staged("provider-legacy-demo", &diff.new_combined_sha256)
        .await
        .expect("apply upgrade");
    assert_eq!(applied["applied"], true);
    assert!(
        !non_canonical.exists(),
        "old non-canonical directory must be cleaned up after upgrade"
    );
    assert_eq!(
        std::fs::read_to_string(dirs.plugins().join("provider-legacy-demo/data/keep.json"))
            .expect("data kept"),
        r#"{"ok":1}"#
    );
    let after_infos = gw.shared.plugin_infos();
    let upgraded = after_infos
        .iter()
        .find(|p| p.id == "provider-legacy-demo")
        .expect("upgraded info");
    assert_eq!(upgraded.version, "1.0.2");
    assert!(!matches!(
        upgraded.state,
        zenpie_api::PluginState::Rejected { .. }
    ));

    gw.shutdown();
    gw.wait().await;
}

#[test]
fn to_api_discovered_formats_rust_dylib_in_kebab_case() {
    use super::to_api_discovered;
    use zenpie_host::discovery::{self, Discovered};

    let discovered = Discovered {
        source_id: "community".into(),
        entry: discovery::RegistryEntry {
            id: "tool-native".into(),
            name: "Native Tool".into(),
            description: "原生工具插件".into(),
            license: Some("MIT".into()),
            path: "tools/tool-native".into(),
            version: "0.0.1".into(),
            tag: "tool-native-v0.0.1".into(),
            abi_version: "1.0".into(),
            decl_version: None,
            min_host_version: None,
            replaces: Vec::new(),
            kind: zenpie_host::PluginKind::RustDylib,
            targets: Vec::new(),
            slots: vec![discovery::SlotDecl {
                slot: "tools".into(),
                cardinality: "multi".into(),
            }],
            download_url:
                "https://github.com/example/repo/releases/download/v0.0.1/a.zenpie-plugin".into(),
            sha256: "0".repeat(64),
            published_at: "2026-12-10T00:00:00Z".into(),
            summary: None,
            changelog_url: None,
            deprecated: None,
        },
        installed: false,
        new_in_registry: true,
        incompatible: None,
    };
    let dto = to_api_discovered(discovered);
    assert_eq!(dto.entry.kind, "rust-dylib");
    assert_eq!(dto.entry.slots[0].slot, "tools");
}

#[tokio::test]
async fn updates_local_cold_cache_with_enabled_official_source_never_emits_or_persists_source_unavailable()
 {
    use crate::gateway::{GatewayOptions, start};
    use std::net::SocketAddr;
    use zenpie_host::discovery::{
        InstallState, OFFICIAL_REPOSITORY, OFFICIAL_SOURCE_ID, Sources, UpdateStatus,
    };

    let tmp = tempfile::tempdir().expect("tmp");
    let dirs = Dirs::under(tmp.path());
    dirs.ensure().expect("dirs");
    Sources::default()
        .save(&dirs.plugin_sources_path())
        .expect("save default official source");

    let plug_dir = dirs.plugins().join("provider-zenmux");
    std::fs::create_dir_all(&plug_dir).expect("mkdir plugin");
    std::fs::write(
        plug_dir.join("plugin.toml"),
        decl_provider_manifest("provider-zenmux", "1.0.0", OFFICIAL_REPOSITORY),
    )
    .expect("write plugin.toml");

    InstallState {
        source_id: Some(OFFICIAL_SOURCE_ID.into()),
        repository: OFFICIAL_REPOSITORY.into(),
        installed_version: "1.0.0".into(),
        installed_tag: None,
        package_sha256: None,
        combined_sha256: "b".repeat(64),
        pinned: false,
        origin_kind: "registry".into(),
    }
    .save(&dirs.data, "provider-zenmux")
    .expect("save state");

    let mut opts = GatewayOptions::local(dirs.clone());
    opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.ipc = false;
    let gw = start(opts).await.expect("start gateway");

    // Cache is cold (`cache/discovery/official.json` does not exist yet)
    let updates = gw.shared.updates_local().expect("updates_local");
    assert!(
        updates.iter().any(|u| matches!(
            u,
            UpdateStatus::UpToDate { id, installed } if id == "provider-zenmux" && installed == "1.0.0"
        )),
        "cold-cache enabled official source must report UpToDate instead of false SourceUnavailable: {updates:?}"
    );
    assert!(
        !dirs.cache.join("discovery/update-summary.json").exists(),
        "cold-cache updates_local must not persist partial update-summary.json"
    );

    gw.shutdown();
    gw.wait().await;
}
