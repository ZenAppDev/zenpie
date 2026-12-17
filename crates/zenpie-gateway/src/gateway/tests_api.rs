use super::*;

pub(super) async fn read_json<T: serde::de::DeserializeOwned>(resp: reqwest::Response) -> T {
    let bytes = resp.bytes().await.expect("resp bytes");
    serde_json::from_slice(&bytes).expect("resp json")
}

pub(super) fn with_json<T: serde::Serialize>(
    req: reqwest::RequestBuilder,
    body: &T,
) -> reqwest::RequestBuilder {
    req.header("content-type", "application/json")
        .body(serde_json::to_vec(body).expect("ser json"))
}

#[tokio::test]
async fn root_endpoints_return_200_json_and_dual_stack_loopback_works() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut opts = GatewayOptions::local(Dirs::under(dir.path()));
    opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.ipc = false;

    let gw = start(opts).await.expect("start gateway");
    let client = zenpie_core::net::http_client(&zenpie_core::net::NetConfig {
        no_proxy: true,
        ..zenpie_core::net::NetConfig::default()
    })
    .expect("http client");

    let inf_resp = client
        .get(format!("http://{}/", gw.inference_addr))
        .send()
        .await
        .expect("GET inference /");
    assert_eq!(inf_resp.status(), 200);
    let inf_json: serde_json::Value =
        serde_json::from_slice(&inf_resp.bytes().await.expect("inf body")).expect("inf json");
    assert_eq!(inf_json["service"], "zenpie");
    assert_eq!(inf_json["surface"], "inference");
    assert_eq!(inf_json["ok"], true);

    let adm_resp = client
        .get(format!("http://{}/", gw.admin_addr))
        .send()
        .await
        .expect("GET admin /");
    assert_eq!(adm_resp.status(), 200);
    let adm_json: serde_json::Value =
        serde_json::from_slice(&adm_resp.bytes().await.expect("adm body")).expect("adm json");
    assert_eq!(adm_json["service"], "zenpie");
    assert_eq!(adm_json["surface"], "admin");
    assert_eq!(adm_json["ok"], true);
    assert_eq!(adm_json["auth_header"], zenpie_api::ADMIN_HEADER);

    // 若本机支持 IPv6 回环，确认 [::1] 同端口也可直接访问
    let v6_probe =
        tokio::net::TcpListener::bind(SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, 0)))
            .await
            .is_ok();
    if v6_probe {
        let v6_resp = client
            .get(format!("http://[::1]:{}/healthz", gw.inference_addr.port()))
            .send()
            .await
            .expect("GET [::1] /healthz");
        assert_eq!(v6_resp.status(), 200);
    }

    gw.shutdown();
    gw.wait().await;
}

#[tokio::test]
async fn builtin_hubs_work_out_of_the_box_with_zero_plugins() {
    use std::collections::BTreeMap;

    use serde_json::Value;
    use zenpie_api::{
        ADMIN_HEADER, AddMcpServerRequest, NewKeyRequest, NewKeyResponse, ProtocolStatus,
        RouterCandidateDto, RouterConfigDto, RouterRouteDto, Status, WebSearchMode,
        WebSearchPolicyDto, mcp_registry as reg_api, paths,
    };

    let dir = tempfile::tempdir().expect("tempdir");
    let mut opts = GatewayOptions::local(Dirs::under(dir.path()));
    opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.http_policy = HttpPolicy::permissive_for_tests();
    opts.bootstrap_admin_key = Some("zpa_test_builtin_admin".into());
    opts.ipc = false;

    let gw = start(opts).await.expect("start gateway");
    let admin_base = format!("http://{}", gw.admin_addr);
    let inf_base = format!("http://{}", gw.inference_addr);
    let client = zenpie_core::net::http_client(&zenpie_core::net::NetConfig {
        no_proxy: true,
        ..zenpie_core::net::NetConfig::default()
    })
    .expect("http client");

    // 1. Fresh zero-plugin install reports MCP and Skills inactive and WebSearchMode::Auto.
    let status: Status = read_json(
        client
            .get(format!("{admin_base}{}", paths::STATUS))
            .header(ADMIN_HEADER, "zpa_test_builtin_admin")
            .send()
            .await
            .expect("status"),
    )
    .await;
    assert!(!status.mcp_enabled);
    assert!(!status.skills_enabled);
    assert_eq!(status.web_search_mode, WebSearchMode::Auto);

    // 2. Pure-pluginized protocol slot reports `None` when no `Slot::Protocol` plugin is active.
    let proto: ProtocolStatus = read_json(
        client
            .get(format!("{admin_base}{}", paths::PROTOCOL))
            .header(ADMIN_HEADER, "zpa_test_builtin_admin")
            .send()
            .await
            .expect("protocol"),
    )
    .await;
    assert_eq!(proto.active_plugin, None);
    assert!(proto.capabilities.is_none());

    // 3. Router config roundtrips without writing orphaned `plugin_settings["router-core"]`, and
    //    hitting a configured route without `router-core` active returns 503 `router_plugin_required`.
    let router_cfg = RouterConfigDto {
        routes: vec![RouterRouteDto {
            name: "claude-sonnet".into(),
            candidates: vec![RouterCandidateDto {
                plugin: Some("provider-std".into()),
                provider: Some("anthropic".into()),
                model: "claude-sonnet-4".into(),
                protocol: Some("anthropic".into()),
                ..Default::default()
            }],
            ..Default::default()
        }],
        aliases: Default::default(),
        default_route: Some("claude-sonnet".into()),
        disabled_direct_models: Default::default(),
    };
    let put_r = with_json(
        client
            .put(format!("{admin_base}{}", paths::ROUTER))
            .header(ADMIN_HEADER, "zpa_test_builtin_admin"),
        &router_cfg,
    )
    .send()
    .await
    .expect("put router");
    assert_eq!(put_r.status(), 200);
    assert!(
        !gw.shared
            .config()
            .plugin_settings
            .contains_key("router-core"),
        "PUT /api/v1/router must not create orphaned plugin_settings[\"router-core\"]"
    );

    let api_key: NewKeyResponse = read_json(
        with_json(
            client
                .post(format!("{admin_base}{}", paths::API_KEYS))
                .header(ADMIN_HEADER, "zpa_test_builtin_admin"),
            &NewKeyRequest {
                label: "builtin-test".into(),
                ..Default::default()
            },
        )
        .send()
        .await
        .expect("add api key"),
    )
    .await;

    let chat_resp = with_json(
        client
            .post(format!("{inf_base}/v1/chat/completions"))
            .header("authorization", format!("Bearer {}", api_key.secret)),
        &serde_json::json!({
            "model": "claude-sonnet",
            "messages": [{"role": "user", "content": "hi"}]
        }),
    )
    .send()
    .await
    .expect("chat without router-core");
    assert_eq!(chat_resp.status(), 503);
    let err_json: Value = read_json(chat_resp).await;
    assert_eq!(err_json["error"]["code"], "router_plugin_required");
    assert!(
        err_json["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("router"),
        "expected router slot guidance: {err_json}"
    );

    // 4. Web search policy API roundtrips global and per-provider overrides and updates Status.
    let ws_put: WebSearchPolicyDto = read_json(
        with_json(
            client
                .put(format!("{admin_base}{}", paths::WEB_SEARCH_POLICY))
                .header(ADMIN_HEADER, "zpa_test_builtin_admin"),
            &WebSearchPolicyDto {
                mode: WebSearchMode::NativeOnly,
                per_provider: BTreeMap::from([(
                    "provider-std/deepseek".into(),
                    WebSearchMode::Emulate,
                )]),
            },
        )
        .send()
        .await
        .expect("put web search policy"),
    )
    .await;
    assert_eq!(ws_put.mode, WebSearchMode::NativeOnly);
    assert_eq!(
        ws_put.per_provider.get("provider-std/deepseek"),
        Some(&WebSearchMode::Emulate)
    );
    let status_after: Status = read_json(
        client
            .get(format!("{admin_base}{}", paths::STATUS))
            .header(ADMIN_HEADER, "zpa_test_builtin_admin")
            .send()
            .await
            .expect("status after"),
    )
    .await;
    assert_eq!(status_after.web_search_mode, WebSearchMode::NativeOnly);

    // 5. Without an active Slot::Mcp plugin, registry sources return empty and MCP mutations fail cleanly.
    let sources: Vec<reg_api::SourceDescriptor> = read_json(
        client
            .get(format!("{admin_base}{}", paths::MCP_REGISTRY_SOURCES))
            .header(ADMIN_HEADER, "zpa_test_builtin_admin")
            .send()
            .await
            .expect("sources"),
    )
    .await;
    assert!(sources.is_empty());

    let search_resp = with_json(
        client
            .post(format!("{admin_base}{}", paths::MCP_REGISTRY_SEARCH))
            .header(ADMIN_HEADER, "zpa_test_builtin_admin"),
        &reg_api::Search {
            query: "github".into(),
            ..Default::default()
        },
    )
    .send()
    .await
    .expect("registry search without plugin");
    assert_eq!(search_resp.status(), 503);

    let add_resp = with_json(
        client
            .post(format!("{admin_base}{}", paths::MCP_SERVERS))
            .header(ADMIN_HEADER, "zpa_test_builtin_admin"),
        &AddMcpServerRequest {
            id: Some("mock-mcp".into()),
            label: "Mock MCP".into(),
            url: "https://example.com/mcp".into(),
            ..Default::default()
        },
    )
    .send()
    .await
    .expect("add mcp server without plugin");
    assert_eq!(add_resp.status(), 400);

    gw.shutdown();
    gw.wait().await;
}

#[tokio::test]
async fn model_visibility_policy_network_hot_reload_and_log_files_apis() {
    use serde_json::{Value, json};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use zenpie_api::{
        ADMIN_HEADER, LogFileInfo, LogTailResponse, ModelPolicyDto, NetworkConfigDto,
        NetworkTestRequest, NetworkTestResultDto, NewKeyRequest, NewKeyResponse, ProviderModelItem,
        ProviderModelLimit, ProviderModelsResponse, UpdateProviderModelsSelectionRequest, paths,
    };

    let tmp = tempfile::tempdir().expect("tempdir");
    let dirs = Dirs::under(tmp.path());
    let mut opts = GatewayOptions::local(dirs.clone());
    opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.http_policy = HttpPolicy::permissive_for_tests();
    opts.bootstrap_admin_key = Some("zpa_test_w2_admin".into());
    opts.ipc = false;

    let gw = start(opts).await.expect("start gw");

    // Seed anthropic first (with 1M-context + 128k-context models), then sync its selection,
    // then seed a second provider (copilot) with overlapping `claude-sonnet-4` and sync.
    let shared = Arc::clone(&gw.shared);
    shared.provider_models.record_result(
        provider_models::ProviderMeta {
            plugin_id: "provider-std",
            provider_id: "anthropic",
            label: "Anthropic",
            pool: "anthropic",
            protocols: &["anthropic".into(), "openai".into()],
        },
        Ok(vec![
            ProviderModelItem {
                id: "claude-sonnet-4".into(),
                name: "Claude Sonnet 4".into(),
                protocols: vec!["anthropic".into(), "openai".into()],
                limit: Some(ProviderModelLimit {
                    context: Some(1_048_576),
                    output: Some(64_000),
                }),
                capabilities: Some(json!({"reasoning": true})),
                reasoning_efforts: vec!["low".into(), "medium".into(), "high".into(), "max".into()],
                ..ProviderModelItem::default()
            },
            ProviderModelItem {
                id: "claude-haiku-small".into(),
                name: "Claude Haiku".into(),
                protocols: vec!["anthropic".into(), "openai".into()],
                limit: Some(ProviderModelLimit {
                    context: Some(128_000),
                    output: Some(8_192),
                }),
                ..ProviderModelItem::default()
            },
        ]),
        25,
        1_700_000_000,
    );

    let admin_base = format!("http://{}", gw.admin_addr);
    let inf_base = format!("http://{}", gw.inference_addr);
    let client = zenpie_core::net::http_client(&zenpie_core::net::NetConfig {
        no_proxy: true,
        ..zenpie_core::net::NetConfig::default()
    })
    .expect("http client");

    // Activate mock Slot::Router exposing `cfg.router` routes for `/v1/models` BEFORE updating
    // model selection (per ADR-0023, `model_visibility` only syncs into `cfg.router` when a
    // `Slot::Router` plugin is active).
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

    // 1. Update selection to enable anthropic models & sync routes (All mode).
    let sel_all: ProviderModelsResponse = read_json(
        with_json(
            client
                .put(format!("{admin_base}{}", paths::PROVIDERS_MODELS_SELECTION))
                .header(ADMIN_HEADER, "zpa_test_w2_admin"),
            &UpdateProviderModelsSelectionRequest {
                plugin_id: "provider-std".into(),
                provider_id: "anthropic".into(),
                mode: "all".into(),
                enabled: vec![],
                disabled: vec![],
            },
        )
        .send()
        .await
        .expect("sel all"),
    )
    .await;
    let ant_entry = sel_all
        .providers
        .iter()
        .find(|p| p.provider_id == "anthropic")
        .expect("anthropic entry");
    assert_eq!(ant_entry.selection_mode, "all");
    assert_eq!(ant_entry.enabled_count, 2);

    // Now add a second provider exposing identically named `claude-sonnet-4`.
    shared.provider_models.record_result(
        provider_models::ProviderMeta {
            plugin_id: "provider-copilot",
            provider_id: "copilot",
            label: "GitHub Copilot",
            pool: "copilot",
            protocols: &["openai".into()],
        },
        Ok(vec![ProviderModelItem {
            id: "claude-sonnet-4".into(),
            name: "Claude Sonnet 4".into(),
            protocols: vec!["openai".into()],
            limit: Some(ProviderModelLimit {
                context: Some(200_000),
                output: Some(16_000),
            }),
            reasoning_efforts: vec!["low".into(), "high".into()],
            ..ProviderModelItem::default()
        }]),
        20,
        1_700_000_000,
    );

    // Create API key bound to `claude` and a global API key.
    let claude_key: NewKeyResponse = read_json(
        with_json(
            client
                .post(format!("{admin_base}{}", paths::API_KEYS))
                .header(ADMIN_HEADER, "zpa_test_w2_admin"),
            &NewKeyRequest {
                label: "claude".into(),
                agent: Some("claude".into()),
                ..Default::default()
            },
        )
        .send()
        .await
        .expect("claude key"),
    )
    .await;
    let global_key: NewKeyResponse = read_json(
        with_json(
            client
                .post(format!("{admin_base}{}", paths::API_KEYS))
                .header(ADMIN_HEADER, "zpa_test_w2_admin"),
            &NewKeyRequest {
                label: "global".into(),
                ..Default::default()
            },
        )
        .send()
        .await
        .expect("global key"),
    )
    .await;

    // 2. Configure global 512k cap and claude 200k cap + effort policy.
    let saved_policy: ModelPolicyDto = read_json(
        with_json(
            client
                .put(format!("{admin_base}{}", paths::MODELS_POLICY))
                .header(ADMIN_HEADER, "zpa_test_w2_admin"),
            &ModelPolicyDto {
                global_max_context_tokens: Some(524_288),
                per_agent_max_context_tokens: std::collections::BTreeMap::from([(
                    "claude".into(),
                    200_000,
                )]),
                per_agent_reasoning_effort: std::collections::BTreeMap::from([(
                    "claude".into(),
                    "high".into(),
                )]),
            },
        )
        .send()
        .await
        .expect("put policy"),
    )
    .await;
    assert_eq!(saved_policy.global_max_context_tokens, Some(524_288));

    // 3. Query /v1/models as global key: verify provider attribution, colliding provider-qualified ID,
    //    and 512k cap on 1M model while 128k model is NOT inflated!
    let global_models: Value = read_json(
        client
            .get(format!("{inf_base}/v1/models"))
            .header("authorization", format!("Bearer {}", global_key.secret))
            .send()
            .await
            .expect("global /v1/models"),
    )
    .await;
    let data = global_models["data"].as_array().expect("data array");
    let sonnet = data
        .iter()
        .find(|m| m["id"] == "anthropic/claude-sonnet-4")
        .expect("anthropic/claude-sonnet-4");
    assert_eq!(sonnet["owned_by"], "Anthropic");
    assert_eq!(sonnet["providers"][0]["provider"], "anthropic");
    assert_eq!(sonnet["providers"][0]["label"], "Anthropic");
    assert_eq!(sonnet["limit"]["context"], 524_288);
    assert_eq!(sonnet["limit"]["output"], 64_000);
    assert_eq!(
        sonnet["reasoning_efforts"],
        json!(["low", "medium", "high", "max"])
    );
    // Smaller model MUST NOT be inflated and is exposed directly with `{provider_id}/{model_id}` prefix.
    let haiku = data
        .iter()
        .find(|m| m["id"] == "anthropic/claude-haiku-small")
        .expect("anthropic/claude-haiku-small");
    assert_eq!(haiku["limit"]["context"], 128_000);
    assert!(
        !data.iter().any(|m| m["id"] == "claude-haiku-small"),
        "direct provider models are exposed with provider prefix instead of bare aggregated names"
    );
    // Both colliding providers are exposed unambiguously as `{provider_id}/{model_id}`!
    let anthropic_sonnet = data
        .iter()
        .find(|m| m["id"] == "anthropic/claude-sonnet-4")
        .expect("anthropic/claude-sonnet-4");
    assert_eq!(anthropic_sonnet["providers"][0]["provider"], "anthropic");
    assert_eq!(anthropic_sonnet["providers"][0]["label"], "Anthropic");
    assert_eq!(anthropic_sonnet["limit"]["context"], 524_288);
    let copilot_sonnet = data
        .iter()
        .find(|m| m["id"] == "copilot/claude-sonnet-4")
        .expect("copilot/claude-sonnet-4");
    assert_eq!(copilot_sonnet["providers"][0]["provider"], "copilot");
    assert_eq!(copilot_sonnet["providers"][0]["label"], "GitHub Copilot");
    assert_eq!(copilot_sonnet["limit"]["context"], 200_000);

    // Query /v1/models as claude key: per-agent 200k cap overrides 512k global cap!
    let claude_models: Value = read_json(
        client
            .get(format!("{inf_base}/v1/models"))
            .header("authorization", format!("Bearer {}", claude_key.secret))
            .send()
            .await
            .expect("claude /v1/models"),
    )
    .await;
    let claude_sonnet = claude_models["data"]
        .as_array()
        .expect("data")
        .iter()
        .find(|m| m["id"] == "anthropic/claude-sonnet-4")
        .expect("anthropic/claude-sonnet-4");
    assert_eq!(claude_sonnet["limit"]["context"], 200_000);

    // 4. Switch anthropic to Allowlist keeping ONLY claude-sonnet-4 -> claude-haiku-small disappears
    //    from /v1/models and /v1/federation/catalog!
    let sel_allow: ProviderModelsResponse = read_json(
        with_json(
            client
                .put(format!("{admin_base}{}", paths::PROVIDERS_MODELS_SELECTION))
                .header(ADMIN_HEADER, "zpa_test_w2_admin"),
            &UpdateProviderModelsSelectionRequest {
                plugin_id: "provider-std".into(),
                provider_id: "anthropic".into(),
                mode: "allowlist".into(),
                enabled: vec!["claude-sonnet-4".into()],
                disabled: vec![],
            },
        )
        .send()
        .await
        .expect("sel allowlist"),
    )
    .await;
    let ant_after = sel_allow
        .providers
        .iter()
        .find(|p| p.provider_id == "anthropic")
        .expect("ant");
    assert_eq!(ant_after.selection_mode, "allowlist");
    assert_eq!(ant_after.enabled_count, 1);

    let models_after: Value = read_json(
        client
            .get(format!("{inf_base}/v1/models"))
            .header("authorization", format!("Bearer {}", global_key.secret))
            .send()
            .await
            .expect("models after"),
    )
    .await;
    assert!(
        !models_after["data"]
            .as_array()
            .expect("data")
            .iter()
            .any(|m| m["id"] == "claude-haiku-small"),
        "disabled model must be filtered from /v1/models"
    );
    let fed_cat: Value = read_json(
        client
            .get(format!("{inf_base}{}", paths::FEDERATION_CATALOG))
            .header("authorization", format!("Bearer {}", global_key.secret))
            .send()
            .await
            .expect("fed catalog"),
    )
    .await;
    assert!(
        !fed_cat["models"]
            .as_array()
            .expect("fed models")
            .iter()
            .any(|m| m["id"] == "claude-haiku-small"),
        "disabled model must be filtered from /v1/federation/catalog"
    );

    // 5. /api/v1/network hot-reloads shared.http and plugin_transport without restart!
    let http_before = shared.http_client();
    let plugin_before = shared.plugin_transport.client();

    let put_net: NetworkConfigDto = read_json(
        with_json(
            client
                .put(format!("{admin_base}{}", paths::NETWORK))
                .header(ADMIN_HEADER, "zpa_test_w2_admin"),
            &NetworkConfigDto {
                default_target: zenpie_api::ProxyTargetDto::Direct,
                no_proxy: "localhost,127.0.0.1".into(),
                ..Default::default()
            },
        )
        .send()
        .await
        .expect("put network"),
    )
    .await;
    assert_eq!(put_net.default_target, zenpie_api::ProxyTargetDto::Direct);
    assert_eq!(put_net.effective_source.as_deref(), Some("direct"));
    assert!(dirs.network_config_path().is_file());
    assert!(!Arc::ptr_eq(&http_before, &shared.http_client()));
    assert!(!Arc::ptr_eq(
        &plugin_before,
        &shared.plugin_transport.client()
    ));

    // Local ephemeral HTTP server to verify POST /api/v1/network/test
    let ping_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ping");
    let ping_addr = ping_listener.local_addr().expect("ping addr");
    let ping_srv = tokio::spawn(async move {
        let (mut stream, _) = ping_listener.accept().await.expect("accept");
        let mut buf = [0u8; 512];
        let _ = stream.read(&mut buf).await;
        let _ = stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
            .await;
    });
    let test_net: NetworkTestResultDto = read_json(
        with_json(
            client
                .post(format!("{admin_base}{}", paths::NETWORK_TEST))
                .header(ADMIN_HEADER, "zpa_test_w2_admin"),
            &NetworkTestRequest {
                config: None,
                test_url: Some(format!("http://{ping_addr}/health")),
                ..Default::default()
            },
        )
        .send()
        .await
        .expect("test network"),
    )
    .await;
    assert_eq!(test_net.status, 200);
    assert_eq!(test_net.mode, "direct");
    ping_srv.await.expect("ping srv");

    // 6. /api/v1/logs/files & /api/v1/logs/tail + path-traversal 403 guard
    std::fs::write(
        dirs.logs.join("zenpie-runtime.2026-12-09.log"),
        "line-1\nline-2\nline-3\n",
    )
    .expect("write log");
    let log_files: Vec<LogFileInfo> = read_json(
        client
            .get(format!("{admin_base}{}", paths::LOGS_FILES))
            .header(ADMIN_HEADER, "zpa_test_w2_admin")
            .send()
            .await
            .expect("log files"),
    )
    .await;
    assert!(
        log_files
            .iter()
            .any(|f| f.name == "zenpie-runtime.2026-12-09.log")
    );
    let tail: LogTailResponse = read_json(
        client
            .get(format!(
                "{admin_base}{}?file=zenpie-runtime.2026-12-09.log&lines=2",
                paths::LOGS_TAIL
            ))
            .header(ADMIN_HEADER, "zpa_test_w2_admin")
            .send()
            .await
            .expect("log tail"),
    )
    .await;
    assert_eq!(tail.lines, 2);
    assert_eq!(tail.content, "line-2\nline-3");

    let escape_resp = client
        .get(format!(
            "{admin_base}{}?file=../data/gateway.json&lines=5",
            paths::LOGS_TAIL
        ))
        .header(ADMIN_HEADER, "zpa_test_w2_admin")
        .send()
        .await
        .expect("escape resp");
    assert_eq!(escape_resp.status(), 403);

    gw.shutdown();
    gw.wait().await;
}

#[tokio::test]
async fn multi_proxy_network_api_provider_protocol_api_and_quarantine_recovery() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use zenpie_api::{
        ADMIN_HEADER, NetworkConfigDto, NetworkScopeRoutesDto, NetworkTestRequest,
        NetworkTestResultDto, PluginState, ProxyProfileDto, ProxyTargetDto,
        UpdateProviderProtocolRequest, paths,
    };

    let dir = tempfile::tempdir().expect("tempdir");
    let dirs = Dirs::under(dir.path());
    dirs.ensure().expect("ensure dirs");

    let mut opts = GatewayOptions::local(dirs.clone());
    opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.ipc = false;
    let gw = start(opts).await.expect("start gateway");
    let admin_base = format!("http://{}", gw.admin_addr);

    gw.shared
        .mutate_config("test.admin_key", |cfg| {
            cfg.admin_keys.push(zenpie_core::config::AdminKeyRecord {
                id: "adm_multi".into(),
                label: "test".into(),
                sha256: zenpie_core::crypto::hash_secret("zpa_test_multi_admin"),
                created_at: 1,
            });
            Ok(())
        })
        .expect("seed admin key");

    let client = zenpie_core::net::http_client(&zenpie_core::net::NetConfig {
        no_proxy: true,
        ..zenpie_core::net::NetConfig::default()
    })
    .expect("http client");

    // 1. Multi-proxy table + scope routing via PUT/GET /api/v1/network
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock proxy");
    let mock_proxy_addr = listener.local_addr().expect("addr");
    let mock_proxy = tokio::spawn(async move {
        if let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf).await;
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await;
        }
    });

    let net_req = NetworkConfigDto {
        no_proxy: "localhost,127.0.0.1,::1".into(),
        default_target: ProxyTargetDto::Profile("corp".into()),
        proxies: vec![
            ProxyProfileDto {
                id: "corp".into(),
                name: "Corp Proxy".into(),
                url: format!("http://u:pw@{mock_proxy_addr}"),
                no_proxy: Some(".corp.local".into()),
            },
            ProxyProfileDto {
                id: "edge".into(),
                name: "Edge SOCKS".into(),
                url: "socks5h://127.0.0.1:7898".into(),
                no_proxy: None,
            },
        ],
        scopes: NetworkScopeRoutesDto {
            ota_update: ProxyTargetDto::Profile("edge".into()),
            git_sync: ProxyTargetDto::Direct,
            plugin_registry: ProxyTargetDto::Profile("edge".into()),
            mcp_and_tools: ProxyTargetDto::Inherit,
        },
        provider_routes: std::collections::BTreeMap::from([(
            "provider-std/openai".into(),
            ProxyTargetDto::Profile("edge".into()),
        )]),
        agent_routes: std::collections::BTreeMap::from([(
            "claude-code".into(),
            ProxyTargetDto::Direct,
        )]),
        plugin_routes: std::collections::BTreeMap::new(),
        ..Default::default()
    };
    let saved_net: NetworkConfigDto = read_json(
        with_json(
            client
                .put(format!("{admin_base}{}", paths::NETWORK))
                .header(ADMIN_HEADER, "zpa_test_multi_admin"),
            &net_req,
        )
        .send()
        .await
        .expect("PUT network"),
    )
    .await;
    assert_eq!(
        saved_net.default_target,
        ProxyTargetDto::Profile("corp".into())
    );
    assert_eq!(saved_net.proxies.len(), 2);
    assert_eq!(saved_net.effective_source.as_deref(), Some("profile:corp"));
    assert!(
        saved_net
            .effective_proxy
            .as_deref()
            .is_some_and(|p| !p.contains("pw") && p.contains("u:***"))
    );

    // Verify Shared::proxy_for_scope precedence on live gateway state.
    let agent_direct = gw
        .shared
        .proxy_for_scope(zenpie_x::proxy::ProxyScope::Inference {
            agent_id: Some("claude-code"),
            plugin_id: "provider-std",
            provider_id: Some("openai"),
        });
    assert!(agent_direct.is_direct());
    let prov_edge = gw
        .shared
        .proxy_for_scope(zenpie_x::proxy::ProxyScope::Inference {
            agent_id: None,
            plugin_id: "provider-std",
            provider_id: Some("openai"),
        });
    assert_eq!(prov_edge.source, "profile:edge");
    let sync_direct = gw
        .shared
        .proxy_for_scope(zenpie_x::proxy::ProxyScope::GitSync {
            plugin_id: Some("tools-git-sync"),
        });
    assert!(sync_direct.is_direct());
    let mcp_default = gw
        .shared
        .proxy_for_scope(zenpie_x::proxy::ProxyScope::McpAndTools {
            plugin_id: Some("mcp-hub"),
        });
    assert_eq!(mcp_default.source, "profile:corp");

    // 2. Single-row POST /api/v1/network/test targeting specific profile
    let row_test: NetworkTestResultDto = read_json(
        with_json(
            client
                .post(format!("{admin_base}{}", paths::NETWORK_TEST))
                .header(ADMIN_HEADER, "zpa_test_multi_admin"),
            &NetworkTestRequest {
                config: None,
                test_url: Some("http://probe.example.test/row".into()),
                target: Some(ProxyTargetDto::Profile("corp".into())),
                proxy_url: None,
            },
        )
        .send()
        .await
        .expect("test profile row"),
    )
    .await;
    assert_eq!(row_test.status, 200);
    assert_eq!(row_test.source, "profile:corp");
    mock_proxy.await.expect("mock proxy done");

    // 3. PUT /api/v1/providers/protocol sets, validates, and clears via "auto"
    let set_proto = with_json(
        client
            .put(format!("{admin_base}{}", paths::PROVIDER_PROTOCOL))
            .header(ADMIN_HEADER, "zpa_test_multi_admin"),
        &UpdateProviderProtocolRequest {
            plugin_id: "provider-std".into(),
            provider_id: "openai".into(),
            protocol: Some("openai_responses".into()),
        },
    )
    .send()
    .await
    .expect("PUT protocol");
    assert_eq!(set_proto.status(), 200);
    assert_eq!(
        gw.shared
            .config()
            .provider_preferred_protocol("provider-std", "openai")
            .as_deref(),
        Some("openai_responses")
    );

    let bad_proto = with_json(
        client
            .put(format!("{admin_base}{}", paths::PROVIDER_PROTOCOL))
            .header(ADMIN_HEADER, "zpa_test_multi_admin"),
        &UpdateProviderProtocolRequest {
            plugin_id: "provider-std".into(),
            provider_id: "openai".into(),
            protocol: Some("not_a_protocol".into()),
        },
    )
    .send()
    .await
    .expect("PUT bad protocol");
    assert_eq!(bad_proto.status(), 400);

    let clear_proto = with_json(
        client
            .put(format!("{admin_base}{}", paths::PROVIDER_PROTOCOL))
            .header(ADMIN_HEADER, "zpa_test_multi_admin"),
        &UpdateProviderProtocolRequest {
            plugin_id: "provider-std".into(),
            provider_id: "openai".into(),
            protocol: Some("auto".into()),
        },
    )
    .send()
    .await
    .expect("PUT auto protocol");
    assert_eq!(clear_proto.status(), 200);
    assert_eq!(
        gw.shared
            .config()
            .provider_preferred_protocol("provider-std", "openai"),
        None
    );

    // 4. #57 regressions: missing InstallState with matching trusted sha256 preserves source,
    //    and set_enabled(true) / remove_plugin release CrashGuard quarantine.
    let plugin_dir = dirs.plugins().join("decl-heal");
    std::fs::create_dir_all(&plugin_dir).expect("mkdir plugin");
    let manifest_toml = r#"
schema_version = 1
id = "decl-heal"
name = "Declarative Heal"
version = "0.0.1"
kind = "declarative"
activation = "lazy"
abi_version = "1.0"
decl_version = "1.0"
min_host_version = "0.0.1"
repository = "https://github.com/example/decl-heal"
description = "Declarative heal test fixture"
license = "MIT"

[[modules]]
id = "default"
name = "Default"
slot = "provider"
cardinality = "multi"
"#;
    std::fs::write(plugin_dir.join("plugin.toml"), manifest_toml).expect("write manifest");
    let manifest = zenpie_host::Manifest::parse(manifest_toml).expect("parse manifest");
    let sha = zenpie_host::digest_dir(&plugin_dir, &manifest).expect("digest");
    let trusted_source = "official (https://github.com/example/decl-heal)".to_string();
    {
        let mut ledger = gw.shared.ledger.lock().expect("ledger");
        ledger.confirm(&zenpie_host::Candidate {
            manifest: manifest.clone(),
            sha256: sha.clone(),
            source: trusted_source.clone(),
        });
    }
    gw.shared.save_ledger().expect("save ledger");
    // No InstallState file on disk, yet refresh_plugins must reuse trusted_source (no SourceChanged!).
    gw.shared
        .mutate_config("test.enable_decl", |cfg| {
            cfg.active_plugins.push("decl-heal".into());
            Ok(())
        })
        .expect("enable in cfg");
    gw.shared.refresh_plugins().await.expect("refresh");
    let info = gw
        .shared
        .plugin_infos()
        .into_iter()
        .find(|p| p.id == "decl-heal")
        .expect("decl-heal info");
    assert_eq!(info.source, trusted_source);
    assert!(
        matches!(info.state, PluginState::Active { .. }),
        "matching sha256 without InstallState must stay Active, got {:?}",
        info.state
    );

    // Manually poison CrashGuard for `decl-heal`, then verify set_enabled(true) & remove_plugin release it.
    let leaked = gw
        .shared
        .guard
        .begin_loading("decl-heal", "0.0.1", &sha)
        .expect("probe");
    std::mem::forget(leaked);
    gw.shared
        .guard
        .startup(std::time::UNIX_EPOCH + Duration::from_secs(1_765_000_000))
        .expect("startup");
    assert!(gw.shared.guard.is_quarantined("decl-heal", &sha));
    gw.shared
        .set_enabled("decl-heal", true)
        .await
        .expect("set_enabled releases quarantine");
    assert!(!gw.shared.guard.is_quarantined("decl-heal", &sha));

    let leaked2 = gw
        .shared
        .guard
        .begin_loading("decl-heal", "0.0.1", &sha)
        .expect("probe2");
    std::mem::forget(leaked2);
    gw.shared
        .guard
        .startup(std::time::UNIX_EPOCH + Duration::from_secs(1_765_000_100))
        .expect("startup2");
    assert!(gw.shared.guard.is_quarantined("decl-heal", &sha));
    gw.shared
        .remove_plugin("decl-heal")
        .await
        .expect("remove_plugin releases quarantine");
    assert!(!gw.shared.guard.is_quarantined("decl-heal", &sha));

    gw.shutdown();
    gw.wait().await;
}
