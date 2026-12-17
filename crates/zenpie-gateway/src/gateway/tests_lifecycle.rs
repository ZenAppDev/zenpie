use super::tests_api::{read_json, with_json};
use super::*;

#[tokio::test]
async fn disabled_models_and_keypool_removal_never_leak_into_catalog_endpoints() {
    use serde_json::Value;
    use zenpie_api::{
        ADMIN_HEADER, AddPoolKeyRequest, NewKeyRequest, NewKeyResponse, ProviderModelItem,
        ProviderModelsResponse, RouterCandidateDto, RouterConfigDto, RouterRouteDto,
        UpdateProviderModelsSelectionRequest, paths,
    };

    let tmp = tempfile::tempdir().expect("tempdir");
    let dirs = Dirs::under(tmp.path());
    let mut opts = GatewayOptions::local(dirs);
    opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.http_policy = HttpPolicy::permissive_for_tests();
    opts.bootstrap_admin_key = Some("zpa_test_filter_admin".into());
    opts.ipc = false;

    let gw = start(opts).await.expect("start gw");
    let shared = Arc::clone(&gw.shared);
    let admin_base = format!("http://{}", gw.admin_addr);
    let inf_base = format!("http://{}", gw.inference_addr);
    let client = zenpie_core::net::http_client(&zenpie_core::net::NetConfig {
        no_proxy: true,
        ..zenpie_core::net::NetConfig::default()
    })
    .expect("http client");

    // Add keys for glm-bigmodel-coding and zenmux-builder.
    let glm_key: Value = read_json(
        with_json(
            client
                .post(format!(
                    "{admin_base}{}",
                    paths::pool_keys("provider-glm", "glm-bigmodel-coding")
                ))
                .header(ADMIN_HEADER, "zpa_test_filter_admin"),
            &AddPoolKeyRequest {
                label: "glm".into(),
                secret: "sk-glm-1".into(),
                weight: 1,
                priority: 0,
            },
        )
        .send()
        .await
        .expect("add glm key"),
    )
    .await;
    let glm_key_id = glm_key["id"].as_u64().expect("glm key id");

    let _zen_key: Value = read_json(
        with_json(
            client
                .post(format!(
                    "{admin_base}{}",
                    paths::pool_keys("provider-zenmux", "zenmux-builder")
                ))
                .header(ADMIN_HEADER, "zpa_test_filter_admin"),
            &AddPoolKeyRequest {
                label: "zenmux".into(),
                secret: "sk-zen-1".into(),
                weight: 1,
                priority: 0,
            },
        )
        .send()
        .await
        .expect("add zenmux key"),
    )
    .await;

    shared.provider_models.record_result(
        provider_models::ProviderMeta {
            plugin_id: "provider-glm",
            provider_id: "glm-bigmodel-coding",
            label: "Zhipu GLM Coding Plan (CN · BigModel)",
            pool: "glm-bigmodel-coding",
            protocols: &["openai".into()],
        },
        Ok(vec![
            ProviderModelItem {
                id: "glm-5.4".into(),
                name: "GLM 5.4".into(),
                protocols: vec!["openai".into()],
                ..Default::default()
            },
            ProviderModelItem {
                id: "glm-4.5".into(),
                name: "GLM 4.5".into(),
                protocols: vec!["openai".into()],
                ..Default::default()
            },
        ]),
        10,
        1_700_000_000,
    );
    shared.provider_models.record_result(
        provider_models::ProviderMeta {
            plugin_id: "provider-zenmux",
            provider_id: "zenmux-builder",
            label: "ZenMux Builder Plan",
            pool: "zenmux-builder",
            protocols: &["openai".into()],
        },
        Ok(vec![
            ProviderModelItem {
                id: "anthropic/claude-sonnet-4".into(),
                name: "Claude Sonnet 4".into(),
                protocols: vec!["openai".into()],
                ..Default::default()
            },
            ProviderModelItem {
                id: "baidu/ernie-x1".into(),
                name: "ERNIE X1".into(),
                protocols: vec!["openai".into()],
                ..Default::default()
            },
            ProviderModelItem {
                id: "qwen/qwen3-coder".into(),
                name: "Qwen3 Coder".into(),
                protocols: vec!["openai".into()],
                ..Default::default()
            },
        ]),
        10,
        1_700_000_000,
    );

    // Seed legacy non-auto_discovered routes for ALL models (simulating v0.4.3 upgrade).
    let put_router = with_json(
        client
            .put(format!("{admin_base}{}", paths::ROUTER))
            .header(ADMIN_HEADER, "zpa_test_filter_admin"),
        &RouterConfigDto {
            routes: vec![
                RouterRouteDto {
                    name: "glm-5.4".into(),
                    auto_discovered: true,
                    candidates: vec![RouterCandidateDto {
                        plugin: Some("provider-glm".into()),
                        provider: Some("glm-bigmodel-coding".into()),
                        pool: Some("glm-bigmodel-coding".into()),
                        model: "glm-5.4".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                RouterRouteDto {
                    name: "glm-4.5".into(),
                    auto_discovered: false,
                    candidates: vec![RouterCandidateDto {
                        plugin: Some("provider-glm".into()),
                        provider: Some("glm-bigmodel-coding".into()),
                        pool: Some("glm-bigmodel-coding".into()),
                        model: "glm-4.5".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                RouterRouteDto {
                    name: "anthropic/claude-sonnet-4".into(),
                    auto_discovered: false,
                    candidates: vec![RouterCandidateDto {
                        plugin: Some("provider-zenmux".into()),
                        provider: Some("zenmux-builder".into()),
                        pool: Some("zenmux-builder".into()),
                        model: "anthropic/claude-sonnet-4".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                RouterRouteDto {
                    name: "baidu/ernie-x1".into(),
                    auto_discovered: false,
                    candidates: vec![RouterCandidateDto {
                        plugin: Some("provider-zenmux".into()),
                        provider: Some("zenmux-builder".into()),
                        pool: Some("zenmux-builder".into()),
                        model: "baidu/ernie-x1".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                RouterRouteDto {
                    name: "qwen/qwen3-coder".into(),
                    auto_discovered: false,
                    candidates: vec![RouterCandidateDto {
                        plugin: Some("provider-zenmux".into()),
                        provider: Some("zenmux-builder".into()),
                        pool: Some("zenmux-builder".into()),
                        model: "qwen/qwen3-coder".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
            ],
            aliases: Default::default(),
            default_route: Some("glm-5.4".into()),
            disabled_direct_models: Default::default(),
        },
    )
    .send()
    .await
    .expect("put router");
    assert_eq!(put_router.status(), 200);

    // Allowlist ONLY 1 model per provider: `glm-5.4` and `anthropic/claude-sonnet-4`.
    for (plugin_id, provider_id, enabled) in [
        ("provider-glm", "glm-bigmodel-coding", "glm-5.4"),
        (
            "provider-zenmux",
            "zenmux-builder",
            "anthropic/claude-sonnet-4",
        ),
    ] {
        let resp = with_json(
            client
                .put(format!("{admin_base}{}", paths::PROVIDERS_MODELS_SELECTION))
                .header(ADMIN_HEADER, "zpa_test_filter_admin"),
            &UpdateProviderModelsSelectionRequest {
                plugin_id: plugin_id.into(),
                provider_id: provider_id.into(),
                mode: "allowlist".into(),
                enabled: vec![enabled.into()],
                disabled: vec![],
            },
        )
        .send()
        .await
        .expect("put selection");
        assert_eq!(resp.status(), 200);
    }

    let api_key: NewKeyResponse = read_json(
        with_json(
            client
                .post(format!("{admin_base}{}", paths::API_KEYS))
                .header(ADMIN_HEADER, "zpa_test_filter_admin"),
            &NewKeyRequest {
                label: "filter-check".into(),
                ..Default::default()
            },
        )
        .send()
        .await
        .expect("api key"),
    )
    .await;

    struct ListModelsRouter(std::sync::Arc<crate::gateway::Shared>);
    impl zenpie_host::bus::SlotHandler for ListModelsRouter {
        fn invoke<'a>(
            &'a self,
            _ctx: &'a zenpie_host::bus::CallContext,
            _method: &'a str,
            _payload: &'a [u8],
        ) -> zenpie_host::bus::BoxFuture<'a, Result<Vec<u8>, zenpie_host::bus::BusError>> {
            let items: Vec<Value> = self
                .0
                .config()
                .router
                .routes
                .iter()
                .map(|r| serde_json::json!({"id": r.name}))
                .collect();
            let bytes = serde_json::to_vec(&Value::Array(items)).unwrap_or_default();
            Box::pin(async move { Ok(bytes) })
        }
    }
    gw.shared
        .bus
        .activate(
            zenpie_host::Slot::Router,
            "router-core",
            std::sync::Arc::new(ListModelsRouter(std::sync::Arc::clone(&gw.shared))),
        )
        .expect("activate mock router");

    let models_json: Value = read_json(
        client
            .get(format!("{inf_base}/v1/models"))
            .header("authorization", format!("Bearer {}", api_key.secret))
            .send()
            .await
            .expect("/v1/models"),
    )
    .await;
    let ids: Vec<&str> = models_json["data"]
        .as_array()
        .expect("data")
        .iter()
        .filter_map(|m| m["id"].as_str())
        .collect();
    assert_eq!(
        ids,
        vec![
            "glm-5.4",
            "anthropic/claude-sonnet-4",
            "glm-bigmodel-coding/glm-5.4",
            "zenmux-builder/anthropic/claude-sonnet-4",
        ]
    );
    assert!(!ids.contains(&"baidu/ernie-x1"));
    assert!(!ids.contains(&"qwen/qwen3-coder"));
    assert!(!ids.contains(&"glm-4.5"));

    // Deleting the last key of `glm-bigmodel-coding` immediately evicts its cached models & auto route.
    let del_resp = client
        .delete(format!(
            "{admin_base}{}",
            paths::pool_key("provider-glm", "glm-bigmodel-coding", glm_key_id)
        ))
        .header(ADMIN_HEADER, "zpa_test_filter_admin")
        .send()
        .await
        .expect("delete glm key");
    assert_eq!(del_resp.status(), 200);

    let pm_after: ProviderModelsResponse = read_json(
        client
            .get(format!("{admin_base}{}", paths::PROVIDERS_MODELS))
            .header(ADMIN_HEADER, "zpa_test_filter_admin")
            .send()
            .await
            .expect("provider models after delete"),
    )
    .await;
    assert!(
        !pm_after
            .providers
            .iter()
            .any(|p| p.provider_id == "glm-bigmodel-coding"),
        "emptied pool must be evicted from provider_models cache"
    );

    let models_after: Value = read_json(
        client
            .get(format!("{inf_base}/v1/models"))
            .header("authorization", format!("Bearer {}", api_key.secret))
            .send()
            .await
            .expect("/v1/models after delete"),
    )
    .await;
    let ids_after: Vec<&str> = models_after["data"]
        .as_array()
        .expect("data after")
        .iter()
        .filter_map(|m| m["id"].as_str())
        .collect();
    assert_eq!(
        ids_after,
        vec![
            "anthropic/claude-sonnet-4",
            "zenmux-builder/anthropic/claude-sonnet-4",
        ]
    );

    gw.shutdown();
    gw.wait().await;
}

#[tokio::test]
async fn router_core_supports_images_survives_settings_read_and_router_save() {
    use serde_json::{Value, json};
    use zenpie_api::{ADMIN_HEADER, RouterConfigDto, paths};

    const ADMIN: &str = "zpa_test_images_admin";

    let tmp = tempfile::tempdir().expect("tempdir");
    let mut opts = GatewayOptions::local(Dirs::under(tmp.path()));
    opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.http_policy = HttpPolicy::permissive_for_tests();
    opts.bootstrap_admin_key = Some(ADMIN.into());
    opts.ipc = false;

    let gw = start(opts).await.expect("start gw");
    struct NoopRouter;
    impl zenpie_host::bus::SlotHandler for NoopRouter {
        fn invoke<'a>(
            &'a self,
            _ctx: &'a zenpie_host::bus::CallContext,
            _method: &'a str,
            _payload: &'a [u8],
        ) -> zenpie_host::bus::BoxFuture<'a, Result<Vec<u8>, zenpie_host::bus::BusError>> {
            Box::pin(async move { Ok(b"[]".to_vec()) })
        }
    }
    gw.shared
        .bus
        .activate(
            zenpie_host::Slot::Router,
            "router-core",
            std::sync::Arc::new(NoopRouter),
        )
        .expect("activate mock router");
    let admin_base = format!("http://{}", gw.admin_addr);
    let settings_url = format!("{admin_base}{}", paths::settings("router-core", "default"));
    let router_url = format!("{admin_base}{}", paths::ROUTER);
    let client = zenpie_core::net::http_client(&zenpie_core::net::NetConfig {
        no_proxy: true,
        ..zenpie_core::net::NetConfig::default()
    })
    .expect("http client");

    // Raw Router Core settings, as saved from the plugin drawer JSON editor.
    let raw = json!({
        "routes": [{
            "name": "smart",
            "strategy": "failover",
            "decision": {"enabled": true, "kind": "openai_chat"},
            "candidates": [
                {"id": "text-fast", "supports_images": false, "plugin": "provider-std", "provider": "openai", "model": "gpt-4o-mini", "protocol": "openai"},
                {"id": "vision", "plugin": "provider-std", "provider": "openai", "model": "gpt-4o", "protocol": "openai"}
            ]
        }]
    });
    let put_settings = with_json(client.put(&settings_url).header(ADMIN_HEADER, ADMIN), &raw)
        .send()
        .await
        .expect("put settings");
    assert_eq!(put_settings.status(), 200);

    // Plugin drawer read overlays the built-in router config.
    let read: Value = read_json(
        client
            .get(&settings_url)
            .header(ADMIN_HEADER, ADMIN)
            .send()
            .await
            .expect("get settings"),
    )
    .await;
    assert_eq!(read["routes"][0]["candidates"][0]["supports_images"], false);
    assert!(
        read["routes"][0]["candidates"][1]
            .get("supports_images")
            .is_none()
    );

    // Routing page save: GET /api/v1/router, then PUT it back unchanged.
    let router: RouterConfigDto = read_json(
        client
            .get(&router_url)
            .header(ADMIN_HEADER, ADMIN)
            .send()
            .await
            .expect("get router"),
    )
    .await;
    assert_eq!(router.routes[0].candidates[0].supports_images, Some(false));
    let put_router = with_json(client.put(&router_url).header(ADMIN_HEADER, ADMIN), &router)
        .send()
        .await
        .expect("put router");
    assert_eq!(put_router.status(), 200);

    // Task 3: `PUT /api/v1/router` preserves `cfg.router` cleanly and reads back via synthesized
    // `GET /api/v1/plugins/router-core/settings/default`, without writing orphaned mirrors when
    // `router-core` is uninstalled.
    let saved_cfg = gw.shared.config();
    assert_eq!(
        saved_cfg.router.routes[0].candidates[0].supports_images,
        Some(false)
    );
    assert_eq!(
        saved_cfg.router.routes[0].candidates[1].supports_images,
        None
    );
    let read_after: Value = read_json(
        client
            .get(&settings_url)
            .header(ADMIN_HEADER, ADMIN)
            .send()
            .await
            .expect("get settings after put router"),
    )
    .await;
    assert_eq!(
        read_after["routes"][0]["candidates"][0]["supports_images"],
        false
    );
    assert!(
        read_after["routes"][0]["candidates"][1]
            .get("supports_images")
            .is_none()
    );

    gw.shutdown();
    gw.wait().await;
}

#[tokio::test]
async fn external_mcp_plugin_enable_and_disable_flips_status_mcp_enabled() {
    use zenpie_api::{ADMIN_HEADER, Status, paths};

    let dir = tempfile::tempdir().expect("tempdir");
    let dirs = Dirs::under(dir.path());
    dirs.ensure().expect("ensure dirs");

    // Install a declarative external `Slot::Mcp` plugin to verify `Status.mcp_enabled`
    // tracks solely whether a `Slot::Mcp` plugin is active.
    let ext_dir = dirs.plugins().join("mcp-ext-test");
    std::fs::create_dir_all(&ext_dir).expect("mkdir ext mcp");
    std::fs::write(
        ext_dir.join("plugin.toml"),
        r#"
schema_version = 1
id = "mcp-ext-test"
name = "External MCP Test"
version = "1.0.0"
abi_version = "1.0"
kind = "declarative"
activation = "lazy"
repository = "https://github.com/example/mcp-ext-test"
description = "test external mcp plugin"

[[modules]]
name = "default"
slot = "mcp"
cardinality = "exclusive"
"#,
    )
    .expect("write plugin.toml");

    let mut opts = GatewayOptions::local(dirs);
    opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.http_policy = HttpPolicy::permissive_for_tests();
    opts.bootstrap_admin_key = Some("zpa_test_mcp_toggle".into());
    opts.ipc = false;

    let gw = start(opts).await.expect("start gateway");
    let admin_base = format!("http://{}", gw.admin_addr);
    let client = zenpie_core::net::http_client(&zenpie_core::net::NetConfig {
        no_proxy: true,
        ..zenpie_core::net::NetConfig::default()
    })
    .expect("http client");

    let plugins: Vec<zenpie_api::PluginInfo> = read_json(
        client
            .get(format!("{admin_base}{}", paths::PLUGINS))
            .header(ADMIN_HEADER, "zpa_test_mcp_toggle")
            .send()
            .await
            .expect("list plugins"),
    )
    .await;
    let sha = plugins
        .iter()
        .find(|p| p.id == "mcp-ext-test")
        .and_then(|p| p.sha256.clone())
        .expect("ext sha256");
    let confirm_resp = with_json(
        client
            .post(format!(
                "{admin_base}{}",
                paths::plugin("mcp-ext-test", "confirm")
            ))
            .header(ADMIN_HEADER, "zpa_test_mcp_toggle"),
        &zenpie_api::ConfirmRequest {
            expected_sha256: sha,
        },
    )
    .send()
    .await
    .expect("confirm ext");
    assert_eq!(confirm_resp.status(), 200);
    let enable_resp = with_json(
        client
            .post(format!(
                "{admin_base}{}",
                paths::plugin("mcp-ext-test", "enable")
            ))
            .header(ADMIN_HEADER, "zpa_test_mcp_toggle"),
        &serde_json::json!({}),
    )
    .send()
    .await
    .expect("enable ext");
    assert_eq!(enable_resp.status(), 200);

    let status_on: Status = read_json(
        client
            .get(format!("{admin_base}{}", paths::STATUS))
            .header(ADMIN_HEADER, "zpa_test_mcp_toggle")
            .send()
            .await
            .expect("status on"),
    )
    .await;
    assert!(status_on.mcp_enabled);

    let disable_resp = with_json(
        client
            .post(format!(
                "{admin_base}{}",
                paths::plugin("mcp-ext-test", "disable")
            ))
            .header(ADMIN_HEADER, "zpa_test_mcp_toggle"),
        &serde_json::json!({}),
    )
    .send()
    .await
    .expect("disable ext");
    assert_eq!(disable_resp.status(), 200);

    let status_off: Status = read_json(
        client
            .get(format!("{admin_base}{}", paths::STATUS))
            .header(ADMIN_HEADER, "zpa_test_mcp_toggle")
            .send()
            .await
            .expect("status off"),
    )
    .await;
    assert!(!status_off.mcp_enabled);

    let plugins_after: Vec<zenpie_api::PluginInfo> = read_json(
        client
            .get(format!("{admin_base}{}", paths::PLUGINS))
            .header(ADMIN_HEADER, "zpa_test_mcp_toggle")
            .send()
            .await
            .expect("plugins after"),
    )
    .await;
    let ext_after = plugins_after
        .iter()
        .find(|p| p.id == "mcp-ext-test")
        .expect("ext present");
    assert!(!ext_after.enabled);

    gw.shutdown();
    gw.wait().await;
}

#[tokio::test]
async fn ipc_reports_stopping_during_drain_and_cleans_running_json_with_open_sse() {
    use std::time::Instant;
    use zenpie_api::{ADMIN_HEADER, paths};

    let tmp = tempfile::tempdir().expect("tempdir");
    let dirs = Dirs::under(tmp.path());
    let mut opts = GatewayOptions::local(dirs.clone());
    opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.bootstrap_admin_key = Some("zpa_test_shutdown_sse".into());
    opts.ipc = true;

    let gw = start(opts).await.expect("start gateway with ipc");
    let endpoint = gw.endpoint.clone().expect("ipc endpoint");
    let inf_addr = gw.inference_addr;
    let adm_addr = gw.admin_addr;
    assert!(
        dirs.state.join("running.json").is_file(),
        "running.json must exist while gateway is running"
    );

    // Open a real SSE stream against `/api/v1/events` and keep it open across shutdown.
    let client = zenpie_core::net::http_client(&zenpie_core::net::NetConfig {
        no_proxy: true,
        ..zenpie_core::net::NetConfig::default()
    })
    .expect("http client");
    let sse_resp = client
        .get(format!("http://{adm_addr}{}", paths::EVENTS))
        .header(ADMIN_HEADER, "zpa_test_shutdown_sse")
        .send()
        .await
        .expect("open sse");
    assert_eq!(sse_resp.status(), 200);

    // Verify IPC status works while running.
    let raw_ok =
        zenpie_x::ipc::call_with_timeout(&endpoint, br#"{"cmd":"status"}"#, Duration::from_secs(2))
            .await
            .expect("ipc status ok");
    let ok_json: serde_json::Value = serde_json::from_slice(&raw_ok).expect("json");
    assert!(ok_json.get("ok").is_some(), "expected ok status: {ok_json}");

    // Trigger shutdown via IPC while SSE client stays held, then ensure wait() finishes promptly.
    let stop_raw =
        zenpie_x::ipc::call_with_timeout(&endpoint, br#"{"cmd":"stop"}"#, Duration::from_secs(2))
            .await
            .expect("ipc stop");
    let stop_json: serde_json::Value = serde_json::from_slice(&stop_raw).expect("stop json");
    assert_eq!(stop_json["ok"], "stopping");

    // Immediately after stop (before wait() completes), status must report stopping error rather than ok.
    let stopping_raw =
        zenpie_x::ipc::call_with_timeout(&endpoint, br#"{"cmd":"status"}"#, Duration::from_secs(2))
            .await
            .expect("ipc responds while draining");
    let stopping_json: serde_json::Value =
        serde_json::from_slice(&stopping_raw).expect("stopping json");
    assert_eq!(
        stopping_json["err"].as_str(),
        Some(IPC_ERR_STOPPING),
        "IPC must report stopping during drain: {stopping_json}"
    );

    let started = Instant::now();
    gw.wait().await;
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "shutdown must stay bounded even with open SSE connection"
    );
    drop(sse_resp);

    // After wait() completes: running.json removed, IPC endpoint released, and TCP ports bindable.
    assert!(
        !dirs.state.join("running.json").exists(),
        "clean shutdown must remove running.json"
    );
    let rebound_ipc = IpcServer::bind(&endpoint)
        .await
        .expect("IPC endpoint must be released after wait()");
    drop(rebound_ipc);
    let rebound_inf = tokio::net::TcpListener::bind(inf_addr)
        .await
        .expect("inference port must be released after wait()");
    drop(rebound_inf);
    let rebound_adm = tokio::net::TcpListener::bind(adm_addr)
        .await
        .expect("admin port must be released after wait()");
    drop(rebound_adm);
}

#[tokio::test]
async fn failed_bind_cleans_up_running_json_and_ipc_without_false_crash_history() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dirs = Dirs::under(tmp.path());
    let occupied = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("occupy port");
    let busy_addr = occupied.local_addr().expect("busy addr");

    let mut opts = GatewayOptions::local(dirs.clone());
    opts.inference_addr = busy_addr;
    opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.ipc = false;

    let err = start(opts)
        .await
        .expect_err("must fail with Bind on occupied port");
    assert!(matches!(err, GatewayError::Bind { .. }), "got: {err}");
    assert!(
        !dirs.state.join("running.json").exists(),
        "clean startup bind failure must remove running.json so CrashGuard never trips Safe Mode"
    );

    // A subsequent clean startup must NOT record an abnormal exit or safe mode.
    drop(occupied);
    let mut opts2 = GatewayOptions::local(dirs.clone());
    opts2.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts2.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts2.ipc = true;
    let gw = start(opts2).await.expect("second start succeeds");
    assert!(!gw.shared.safe_mode);
    assert!(
        !dirs.state.join("crash-history.json").exists(),
        "previous bind error must not create crash-history.json"
    );
    gw.shutdown();
    gw.wait().await;
}

#[tokio::test]
async fn provider_plugin_disable_remove_safe_mode_and_enabled_non_active_route_protection() {
    use serde_json::{Value, json};
    use zenpie_api::{
        ADMIN_HEADER, NewKeyRequest, NewKeyResponse, PluginState, ProviderModelItem, paths,
    };
    use zenpie_core::router::RouterConfig;
    use zenpie_host::Slot;
    use zenpie_host::bus::{BoxFuture, BusError, CallContext, SlotHandler};

    struct ListModelsRouter(Arc<Shared>);
    impl SlotHandler for ListModelsRouter {
        fn invoke<'a>(
            &'a self,
            _ctx: &'a CallContext,
            _method: &'a str,
            _payload: &'a [u8],
        ) -> BoxFuture<'a, Result<Vec<u8>, BusError>> {
            let items: Vec<Value> = self
                .0
                .config()
                .router
                .routes
                .iter()
                .map(|r| json!({"id": r.name}))
                .collect();
            let bytes = serde_json::to_vec(&Value::Array(items)).unwrap_or_default();
            Box::pin(async move { Ok(bytes) })
        }
    }

    let write_provider = |plugins_dir: &std::path::Path, id: &str, ver: &str| {
        let pdir = plugins_dir.join(id);
        std::fs::create_dir_all(&pdir).expect("mkdir plugin");
        let toml = format!(
            "schema_version = 1\nid = \"{id}\"\nname = \"{id}\"\nversion = \"{ver}\"\n\
             abi_version = \"1.0\"\nkind = \"declarative\"\nactivation = \"lazy\"\n\
             repository = \"https://github.com/example/{id}\"\ndescription = \"test\"\n\
             [[modules]]\nslot = \"provider\"\nname = \"default\"\ncardinality = \"multi\"\n"
        );
        std::fs::write(pdir.join("plugin.toml"), toml).expect("write manifest");
    };

    let tmp = tempfile::tempdir().expect("tempdir");
    let dirs = Dirs::under(tmp.path());
    dirs.ensure().expect("ensure dirs");
    write_provider(&dirs.plugins(), "provider-alpha", "1.0.0");
    write_provider(&dirs.plugins(), "provider-beta", "1.0.0");
    write_provider(&dirs.plugins(), "provider-pending", "1.0.0");

    let mut opts = GatewayOptions::local(dirs.clone());
    opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.http_policy = HttpPolicy::permissive_for_tests();
    opts.bootstrap_admin_key = Some("zpa_test_plugin_evict".into());
    opts.ipc = false;
    let gw = start(opts).await.expect("start gw");
    let s = &gw.shared;

    // Confirm & enable alpha and beta; enable pending WITHOUT confirming (stays PendingConfirmation).
    for pid in ["provider-alpha", "provider-beta"] {
        let sha = s
            .plugin_infos()
            .into_iter()
            .find(|p| p.id == pid)
            .and_then(|p| p.sha256)
            .expect("sha");
        s.confirm_plugin(pid, &sha).await.expect("confirm");
        s.set_enabled(pid, true).await.expect("enable");
    }
    s.set_enabled("provider-pending", true)
        .await
        .expect("enable pending");
    assert!(matches!(
        s.plugin_infos()
            .into_iter()
            .find(|p| p.id == "provider-pending")
            .expect("pending")
            .state,
        PluginState::PendingConfirmation { .. }
    ));

    s.bus
        .activate(
            Slot::Router,
            "mock-router",
            Arc::new(ListModelsRouter(Arc::clone(s))),
        )
        .expect("activate router");

    let seed = |shared: &Arc<Shared>| {
        shared
            .mutate_config("test.seed_providers", |cfg| {
                if !cfg.active_plugins.iter().any(|p| p == "provider-synced") {
                    cfg.active_plugins.push("provider-synced".into());
                }
                for (plugin, pool) in [
                    ("provider-alpha", "alpha"),
                    ("provider-beta", "beta"),
                    ("provider-pending", "pending"),
                ] {
                    if !provider_models::has_configured_key(cfg, plugin, pool) {
                        let nk = zenpie_core::config::NewPoolKey {
                            label: pool,
                            secret: "sk-test",
                            weight: 1,
                            priority: 0,
                        };
                        cfg.add_pool_key(&shared.key, plugin, pool, nk)
                            .expect("key");
                    }
                }
                cfg.router = RouterConfig::from_legacy_value(&json!({
                    "default_route": "alpha-pro",
                    "routes": [
                        {"name": "alpha-pro", "candidates": [{"plugin": "provider-alpha", "provider": "alpha", "pool": "alpha", "model": "alpha-pro"}]},
                        {"name": "shared-chat", "candidates": [
                            {"plugin": "provider-alpha", "provider": "alpha", "pool": "alpha", "model": "alpha-pro"},
                            {"plugin": "provider-beta", "provider": "beta", "pool": "beta", "model": "beta-sonnet"}
                        ]},
                        {"name": "beta-sonnet", "candidates": [{"plugin": "provider-beta", "provider": "beta", "pool": "beta", "model": "beta-sonnet"}]},
                        {"name": "pending-pro", "candidates": [{"plugin": "provider-pending", "provider": "pending", "pool": "pending", "model": "pending-pro"}]},
                        {"name": "synced-pro", "candidates": [{"plugin": "provider-synced", "provider": "synced", "pool": "synced", "model": "synced-pro"}]}
                    ]
                }));
                Ok(())
            })
            .expect("seed cfg");
        for (plugin, prov, label, mid) in [
            ("provider-alpha", "alpha", "Alpha", "alpha-pro"),
            ("provider-beta", "beta", "Beta", "beta-sonnet"),
            ("provider-pending", "pending", "Pending", "pending-pro"),
        ] {
            let meta = provider_models::ProviderMeta {
                plugin_id: plugin,
                provider_id: prov,
                label,
                pool: prov,
                protocols: &["openai".into()],
            };
            let item = ProviderModelItem {
                id: mid.into(),
                name: mid.into(),
                protocols: vec!["openai".into()],
                ..Default::default()
            };
            shared
                .provider_models
                .record_result(meta, Ok(vec![item]), 5, 1_700_000_000);
        }
    };
    let drain_events = |rx: &mut tokio::sync::broadcast::Receiver<zenpie_api::Event>| {
        std::iter::from_fn(|| rx.try_recv().ok())
            .map(|ev| ev.event)
            .collect::<Vec<_>>()
    };

    let client = zenpie_core::net::http_client(&zenpie_core::net::NetConfig {
        no_proxy: true,
        ..Default::default()
    })
    .expect("http");
    let api_key: NewKeyResponse = read_json(
        with_json(
            client
                .post(format!("http://{}{}", gw.admin_addr, paths::API_KEYS))
                .header(ADMIN_HEADER, "zpa_test_plugin_evict"),
            &NewKeyRequest {
                label: "evict-check".into(),
                ..Default::default()
            },
        )
        .send()
        .await
        .expect("api key"),
    )
    .await;

    // 1. Disabling provider-alpha evicts cache, prunes alpha routes, clears default_route,
    //    emits SSE, AND preserves enabled-but-PendingConfirmation + cross-device-synced routes/cache!
    seed(s);
    let mut rx = s.events.subscribe();
    s.set_enabled("provider-alpha", false)
        .await
        .expect("disable");
    let seen = drain_events(&mut rx);
    assert!(seen.iter().any(|e| e == "provider.models_updated"));
    assert!(seen.iter().any(|e| e == "router.changed"));
    let p1 = s.provider_models.snapshot(1_700_000_001).providers;
    assert!(p1.iter().all(|p| p.plugin_id != "provider-alpha"));
    assert!(
        p1.iter().any(|p| p.plugin_id == "provider-pending"),
        "enabled PendingConfirmation provider cache must be preserved on disk"
    );
    let cfg_after = s.config();
    assert_eq!(cfg_after.router.default_route, None);
    let names: Vec<_> = cfg_after
        .router
        .routes
        .iter()
        .map(|r| r.name.as_str())
        .collect();
    assert_eq!(
        names,
        vec!["shared-chat", "beta-sonnet", "pending-pro", "synced-pro"]
    );
    assert_eq!(cfg_after.router.routes[0].candidates.len(), 1);
    assert_eq!(
        cfg_after.router.routes[0].candidates[0].plugin.as_deref(),
        Some("provider-beta")
    );

    // 2. Runtime `/v1/models` hides disabled AND PendingConfirmation/uninstalled plugins while
    //    their persisted routes remain safe on disk!
    let v1_models: Value = read_json(
        client
            .get(format!("http://{}/v1/models", gw.inference_addr))
            .header("authorization", format!("Bearer {}", api_key.secret))
            .send()
            .await
            .expect("/v1/models"),
    )
    .await;
    let ids: Vec<_> = v1_models["data"]
        .as_array()
        .expect("data")
        .iter()
        .filter_map(|m| m["id"].as_str())
        .collect();
    assert!(!ids.contains(&"alpha-pro"));
    assert!(!ids.contains(&"pending-pro"));
    assert!(!ids.contains(&"synced-pro"));
    assert!(ids.contains(&"beta-sonnet"));

    // 3. Re-enabling then uninstalling provider-alpha evicts cache, prunes routes, and emits SSE.
    s.set_enabled("provider-alpha", true)
        .await
        .expect("re-enable");
    seed(s);
    let mut rx_rm = s.events.subscribe();
    s.remove_plugin("provider-alpha").await.expect("remove");
    let rm_events = drain_events(&mut rx_rm);
    assert!(rm_events.iter().any(|e| e == "provider.models_updated"));
    assert!(rm_events.iter().any(|e| e == "router.changed"));
    let p2 = s.provider_models.snapshot(1_700_000_002).providers;
    assert!(p2.iter().all(|p| p.plugin_id != "provider-alpha"));
    assert!(
        s.config()
            .router
            .routes
            .iter()
            .all(|r| r.name != "alpha-pro")
    );

    gw.shutdown();
    gw.wait().await;

    // 4. Restarting in `safe_mode = true` (via CrashGuard `safe-mode.json`) MUST NOT wipe
    //    routes or `provider-models.json`!
    std::fs::write(
        dirs.state.join("safe-mode.json"),
        serde_json::to_vec(&json!({"since_ms": 1, "reason": "test", "crashes_ms": [1, 2, 3]}))
            .expect("safe-mode json"),
    )
    .expect("write safe-mode.json");
    let mut safe_opts = GatewayOptions::local(dirs);
    safe_opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    safe_opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    safe_opts.http_policy = HttpPolicy::permissive_for_tests();
    safe_opts.ipc = false;
    let safe_gw = start(safe_opts).await.expect("start safe gw");
    assert!(safe_gw.shared.safe_mode);
    let safe_routes: Vec<String> = safe_gw
        .shared
        .config()
        .router
        .routes
        .iter()
        .map(|r| r.name.clone())
        .collect();
    assert!(
        safe_routes.iter().any(|r| r == "beta-sonnet")
            && safe_routes.iter().any(|r| r == "pending-pro")
            && safe_routes.iter().any(|r| r == "synced-pro"),
        "safe_mode startup must preserve all routes on disk: {safe_routes:?}"
    );
    let safe_snap = provider_models::refresh_models(
        &safe_gw.shared,
        &safe_gw.shared.provider_models,
        provider_models::RefreshFilter {
            plugin_id: None,
            provider_id: None,
            sync_routes: true,
            force: false,
        },
    )
    .await;
    assert!(
        safe_snap
            .providers
            .iter()
            .any(|p| p.plugin_id == "provider-beta"),
        "safe_mode refresh_models must not wipe cached provider models"
    );
    safe_gw.shutdown();
    safe_gw.wait().await;
}
