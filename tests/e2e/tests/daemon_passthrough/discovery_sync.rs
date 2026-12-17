//! `E2E-PASS-005`：`supported_apis` 协议推导、`auto_discovered` 存量路由自愈、`GET /v1/models` 协议暴露与桌面端 `plan_agent_sync` 编程 Agent 零污染同步。

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Value, json};
use zenpie_agent::{LocalHost, LocalState};
use zenpie_api::{
    AddPoolKeyRequest, RefreshProviderModelsRequest, RouterCandidateDto, RouterConfigDto,
    RouterRouteDto,
};
use zenpie_desktop::agent_sync::{
    AgentKeyStore, AgentSyncPolicy, plan_agent_sync_with_store_policy,
};
use zenpie_e2e::daemon::{Daemon, DaemonOptions, http_client};
use zenpie_e2e::{GuestVariant, PluginSpec, guest_wasm};
use zenpie_host::Slot;
use zenpie_host::wasm::FsLocalProbe;

use crate::{
    activate, install_gateway_plugin, install_protocol_plugin, issue_api_key, post_bearer_json,
    provider_candidate, resp_json,
};

fn install_local_agent_plugin(data_dir: &Path, id: &str) {
    let plugins_dir = data_dir.join("plugins");
    std::fs::create_dir_all(&plugins_dir).expect("mkdir local plugins");
    let spec = PluginSpec::new(id, Slot::Agent)
        .agent_paths(&["$HOME/.codex/**"])
        .entry_bytes(guest_wasm(GuestVariant::Local).to_vec());
    spec.write_to_dir(&plugins_dir.join(id));
}

async fn activate_local_plugin(host: &LocalHost, id: &str) {
    host.set_enabled(id, true)
        .await
        .expect("enable local plugin");
    let sha = host
        .plugins()
        .into_iter()
        .find(|p| p.id == id)
        .and_then(|p| p.sha256)
        .expect("local plugin sha256");
    host.confirm(id, &sha).await.expect("confirm local plugin");
    let state = host
        .plugins()
        .into_iter()
        .find(|p| p.id == id)
        .expect("local plugin info")
        .state;
    assert_eq!(state, LocalState::Active, "{id} should be active");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_pass_005_supported_apis_auto_discovery_and_coding_agent_zero_pollution_sync() {
    let zenpie_home = tempfile::tempdir().expect("zenpie home");
    let user_home = tempfile::tempdir().expect("sandbox user home");
    let zh = zenpie_home.path();
    let uh = user_home.path();

    install_gateway_plugin(zh, "e2e-router", Slot::Router, false);
    install_gateway_plugin(zh, "e2e-provider", Slot::Provider, false);
    install_protocol_plugin(zh, "e2e-protocol");

    let config_dir = zh.join("config");
    std::fs::create_dir_all(&config_dir).expect("mkdir config");
    std::fs::write(
        config_dir.join("AGENTS.md"),
        "# ZenPie Passthrough Test Rules\n\n- Keep chat selectors clean.\n",
    )
    .expect("write AGENTS.md");

    let daemon = Daemon::start(zh, &DaemonOptions::default());
    let admin = daemon.admin_client();
    let inference_url = daemon.inference_url();

    activate(&admin, "e2e-router").await;
    activate(&admin, "e2e-provider").await;
    activate(&admin, "e2e-protocol").await;

    // 预置两条存量路由：
    // 1) 旧缓存遗留的 auto_discovered = true 嵌入路由 bge-m3，当时错误标为 protocols: ["openai"] -> 刷新后必须原地自愈为 ["embeddings"]；
    // 2) 用户手建的 auto_discovered = false 无协议标签路由 my-custom-coder -> 刷新后绝不被篡改，且继续保留在编程 Agent 模型列表中。
    admin
        .put_router_config(&RouterConfigDto {
            routes: vec![
                RouterRouteDto {
                    name: "bge-m3".into(),
                    auto_discovered: true,
                    candidates: vec![RouterCandidateDto {
                        target: Some("provider".into()),
                        plugin: Some("e2e-provider".into()),
                        provider: Some("zenmux".into()),
                        model: "bge-m3".into(),
                        protocols: vec!["openai".into()],
                        ..RouterCandidateDto::default()
                    }],
                    ..RouterRouteDto::default()
                },
                RouterRouteDto {
                    name: "my-custom-coder".into(),
                    auto_discovered: false,
                    candidates: vec![provider_candidate(
                        "e2e-provider",
                        "zenmux",
                        "custom-coder-v1",
                        None,
                    )],
                    ..RouterRouteDto::default()
                },
            ],
            aliases: BTreeMap::new(),
            default_route: Some("zenmux/claude-sonnet-4-5".into()),
            ..RouterConfigDto::default()
        })
        .await
        .expect("seed router config");

    // 配置 e2e-provider 的供应商描述符（默认声明 protocols: ["openai"]）与包含对话 + 多能力 + 三类纯透传模型的目录
    admin
        .put_settings(
            "e2e-provider",
            "default",
            &json!({
                "providers": [
                    {
                        "id": "zenmux",
                        "name": "ZenMux Aggregator",
                        "protocols": ["openai"],
                        "endpoints": [{
                            "id": "systemone",
                            "method": "POST",
                            "path": "/v1/systemone",
                            "error_style": "openai",
                            "is_passthrough": true,
                            "aliases": ["jev", "decisions"]
                        }]
                    }
                ],
                "models_by_provider": {
                    "zenmux": [
                        {
                            "id": "claude-sonnet-4-5",
                            "name": "Claude Sonnet 4.5",
                            "protocols": ["openai"],
                            "supported_apis": ["/v1/chat.completions", "/v1/messages"],
                            "reasoning_efforts": ["low", "medium", "high"]
                        },
                        {
                            "id": "gpt-5.2",
                            "name": "GPT-5.2",
                            "protocols": ["openai"],
                            "supported_apis": ["chat.completions", "responses"],
                            "reasoning_efforts": ["low", "medium", "high"]
                        },
                        {
                            "id": "omni-hybrid-v1",
                            "name": "Omni Hybrid Chat+Embed",
                            "protocols": ["openai"],
                            "supported_apis": ["chat.completions", "embeddings"]
                        },
                        {
                            "id": "bge-m3",
                            "name": "BGE M3 Embedding",
                            "protocols": ["openai"],
                            "supported_apis": ["/v1/embeddings"],
                            "reasoning_efforts": ["high"]
                        },
                        {
                            "id": "rerank-v3.5",
                            "name": "Cohere Rerank 3.5",
                            "protocols": ["openai"],
                            "supported_apis": ["rerank"],
                            "reasoning_efforts": ["medium"]
                        },
                        {
                            "id": "jev-router-v1",
                            "name": "TypeSafe Jev SystemOne",
                            "protocols": ["systemone"],
                            "supported_apis": ["systemone"],
                            "reasoning_efforts": ["low"]
                        }
                    ]
                }
            }),
        )
        .await
        .expect("put provider discovery settings");

    admin
        .add_pool_key(
            "e2e-provider",
            "zenmux",
            &AddPoolKeyRequest {
                label: "zenmux-main".into(),
                secret: "sk-zenmux-discovery".into(),
                weight: 1,
                priority: 0,
            },
        )
        .await
        .expect("add zenmux key");

    // ------------------------------------------------------------------ 1. 触发供应商模型刷新与增量/自愈路由同步
    let refreshed = admin
        .refresh_provider_models(&RefreshProviderModelsRequest {
            plugin_id: Some("e2e-provider".into()),
            provider_id: Some("zenmux".into()),
            sync_routes: true,
        })
        .await
        .expect("refresh provider models");
    let entry = refreshed
        .providers
        .iter()
        .find(|e| e.plugin_id == "e2e-provider" && e.provider_id == "zenmux")
        .expect("zenmux provider entry");
    let pm_of = |id: &str| {
        entry
            .models
            .iter()
            .find(|m| m.id == id)
            .unwrap_or_else(|| panic!("missing model {id} in provider_models: {entry:?}"))
    };

    // 纯透传模型必须剔除兜底 "openai"/"openai_chat" 并清空 reasoning_efforts
    assert_eq!(pm_of("bge-m3").protocols, vec!["embeddings"]);
    assert!(pm_of("bge-m3").reasoning_efforts.is_empty());
    assert_eq!(pm_of("rerank-v3.5").protocols, vec!["rerank"]);
    assert!(pm_of("rerank-v3.5").reasoning_efforts.is_empty());
    assert_eq!(pm_of("jev-router-v1").protocols, vec!["systemone"]);
    assert!(pm_of("jev-router-v1").reasoning_efforts.is_empty());

    // 对话与混合能力模型保留既有协议并补齐 supported_apis 推导协议
    let has_norm_proto = |id: &str, want: &str| -> bool {
        pm_of(id)
            .protocols
            .iter()
            .any(|p| zenpie_core::router::normalize_protocol(p) == want)
    };
    assert!(has_norm_proto("claude-sonnet-4-5", "openai_chat"));
    assert!(has_norm_proto("claude-sonnet-4-5", "anthropic"));
    assert!(has_norm_proto("gpt-5.2", "openai_chat"));
    assert!(has_norm_proto("gpt-5.2", "openai_responses"));
    assert!(has_norm_proto("omni-hybrid-v1", "openai_chat"));
    assert!(has_norm_proto("omni-hybrid-v1", "embeddings"));

    // 核验历史遗留 auto_discovered == true 的 bge-m3 路由已被清理，
    // 而 auto_discovered == false 的 my-custom-coder 原样未动。
    let router_after = admin
        .router_config()
        .await
        .expect("router config after sync");
    assert!(
        router_after.routes.iter().all(|r| !r.auto_discovered),
        "遗留 auto_discovered 路由应被清理，不再向路由表注入裸名聚合条目"
    );

    let custom_route = router_after
        .routes
        .iter()
        .find(|r| r.name == "my-custom-coder")
        .expect("my-custom-coder route");
    assert!(!custom_route.auto_discovered);
    assert!(custom_route.candidates[0].protocols.is_empty());
    assert!(custom_route.candidates[0].protocol.is_none());

    // 纯透传模型 zenmux/bge-m3 绝不得接受 /v1/chat/completions
    let probe_key = issue_api_key(&admin, "catalog-probe", None).await;
    let bge_chat = post_bearer_json(
        &format!("{inference_url}/v1/chat/completions"),
        &probe_key,
        &json!({"model": "zenmux/bge-m3", "messages": [{"role": "user", "content": "hi"}]}),
    )
    .await;
    assert_eq!(
        bge_chat.status(),
        404,
        "纯透传直连模型 zenmux/bge-m3 绝不得再被当作聊天模型匹配"
    );

    // ------------------------------------------------------------------ 2. GET /v1/models 完整列出自定义线路与带前缀直连模型并携带准确 protocols，且纯透传模型不标记 translated: true
    let v1_models = resp_json(
        http_client()
            .get(format!("{inference_url}/v1/models"))
            .header("authorization", format!("Bearer {probe_key}"))
            .send()
            .await
            .expect("get /v1/models"),
    )
    .await;
    let items = v1_models["data"].as_array().expect("/v1/models data");
    let item_of = |id: &str| -> &Value {
        items
            .iter()
            .find(|m| m["id"] == id)
            .unwrap_or_else(|| panic!("missing {id} in /v1/models: {v1_models}"))
    };

    for expected_all in [
        "zenmux/claude-sonnet-4-5",
        "zenmux/gpt-5.2",
        "zenmux/omni-hybrid-v1",
        "my-custom-coder",
        "zenmux/bge-m3",
        "zenmux/rerank-v3.5",
        "zenmux/jev-router-v1",
    ] {
        let _ = item_of(expected_all);
    }

    for (pure_id, expected_proto) in [
        ("zenmux/bge-m3", "embeddings"),
        ("zenmux/rerank-v3.5", "rerank"),
        ("zenmux/jev-router-v1", "systemone"),
    ] {
        let item = item_of(pure_id);
        assert_eq!(
            item["protocols"],
            json!([expected_proto]),
            "{pure_id} protocols in /v1/models: {item}"
        );
        assert!(
            !item["translated"].as_bool().unwrap_or(false),
            "纯透传模型 {pure_id} 在 /v1/models 中绝不得标记 translated: true: {item}"
        );
    }
    let hybrid_protos: Vec<&str> = item_of("zenmux/omni-hybrid-v1")["protocols"]
        .as_array()
        .expect("hybrid protocols")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        hybrid_protos.contains(&"openai_chat") && hybrid_protos.contains(&"embeddings"),
        "混合能力模型应同时暴露对话与透传协议: {hybrid_protos:?}"
    );

    // ------------------------------------------------------------------ 3. 桌面端 plan_agent_sync 落盘仅含对话模型，零纯透传模型污染
    let data_dir = zh.join("data");
    install_local_agent_plugin(&data_dir, "agent-codex");
    let host = LocalHost::open(&data_dir, FsLocalProbe::new(uh).with_path_env(None))
        .expect("open local host");
    host.refresh().await.expect("refresh local host");
    activate_local_plugin(&host, "agent-codex").await;

    let store = AgentKeyStore::in_data_dir(&data_dir);
    let preview = plan_agent_sync_with_store_policy(
        &admin,
        &host,
        &config_dir,
        &store,
        &inference_url,
        "agent-codex",
        &AgentSyncPolicy::default(),
        Some(uh),
        Some(&uh.join(".config")),
    )
    .await
    .expect("plan_agent_sync for agent-codex");
    assert!(!preview.is_empty());
    host.apply(&preview, &preview.digest)
        .expect("apply agent-codex sync plan");

    let synced_raw = std::fs::read_to_string(uh.join(".codex/zenpie-gateway.json"))
        .expect("read synced .codex/zenpie-gateway.json");
    let synced_json: Value = serde_json::from_str(&synced_raw).expect("parse synced gateway json");
    let synced_models: Vec<&str> = synced_json["models"]
        .as_array()
        .expect("synced models array")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let synced_detail_ids: Vec<&str> = synced_json["model_details"]
        .as_array()
        .expect("synced model_details array")
        .iter()
        .filter_map(|d| d["id"].as_str())
        .collect();

    assert_eq!(
        synced_models.first().copied(),
        Some("zenmux/claude-sonnet-4-5"),
        "default_route 应置顶"
    );
    for chat_id in [
        "zenmux/claude-sonnet-4-5",
        "zenmux/gpt-5.2",
        "zenmux/omni-hybrid-v1",
        "my-custom-coder",
    ] {
        assert!(
            synced_models.contains(&chat_id),
            "对话/混合能力/自定义无标签路由 {chat_id} 应保留在编程 Agent 模型列表中: {synced_models:?}"
        );
        assert!(
            synced_detail_ids.contains(&chat_id),
            "model_details 应包含 {chat_id}: {synced_detail_ids:?}"
        );
    }
    for pure_passthrough in [
        "zenmux/bge-m3",
        "zenmux/rerank-v3.5",
        "zenmux/jev-router-v1",
    ] {
        assert!(
            !synced_models.contains(&pure_passthrough),
            "纯透传模型 {pure_passthrough} 绝不得污染编程 Agent gateway.models: {synced_models:?}"
        );
        assert!(
            !synced_detail_ids.contains(&pure_passthrough),
            "纯透传模型 {pure_passthrough} 绝不得污染编程 Agent gateway.model_details: {synced_detail_ids:?}"
        );
    }

    // 额外校验：当网关没有 provider_models 缓存（如仅通过手动路由或远端联邦节点暴露纯透传模型）时，
    // plan_agent_sync 依赖实时 GET /v1/models 返回的 InferenceModelItem.protocols 同样能过滤纯透传模型。
    let zh2 = tempfile::tempdir().expect("zenpie home 2");
    let uh2 = tempfile::tempdir().expect("user home 2");
    install_gateway_plugin(zh2.path(), "e2e-router", Slot::Router, false);
    install_gateway_plugin(zh2.path(), "e2e-provider", Slot::Provider, false);
    let cfg2 = zh2.path().join("config");
    std::fs::create_dir_all(&cfg2).expect("mkdir cfg2");
    let daemon2 = Daemon::start(zh2.path(), &DaemonOptions::default());
    let admin2 = daemon2.admin_client();
    let inf2 = daemon2.inference_url();
    activate(&admin2, "e2e-router").await;
    activate(&admin2, "e2e-provider").await;
    admin2
        .put_router_config(&RouterConfigDto {
            routes: vec![
                RouterRouteDto {
                    name: "manual-chat".into(),
                    candidates: vec![provider_candidate(
                        "e2e-provider",
                        "passthrough",
                        "gpt-manual",
                        Some("openai_chat"),
                    )],
                    ..RouterRouteDto::default()
                },
                RouterRouteDto {
                    name: "manual-embed".into(),
                    candidates: vec![provider_candidate(
                        "e2e-provider",
                        "passthrough",
                        "emb-manual",
                        Some("embeddings"),
                    )],
                    ..RouterRouteDto::default()
                },
                RouterRouteDto {
                    name: "manual-rerank".into(),
                    candidates: vec![provider_candidate(
                        "e2e-provider",
                        "passthrough",
                        "rrk-manual",
                        Some("rerank"),
                    )],
                    ..RouterRouteDto::default()
                },
                RouterRouteDto {
                    name: "manual-sys1".into(),
                    candidates: vec![provider_candidate(
                        "e2e-provider",
                        "passthrough",
                        "sys1-manual",
                        Some("systemone"),
                    )],
                    ..RouterRouteDto::default()
                },
            ],
            aliases: BTreeMap::new(),
            default_route: Some("manual-chat".into()),
            ..RouterConfigDto::default()
        })
        .await
        .expect("put manual router config");

    let data2 = zh2.path().join("data");
    install_local_agent_plugin(&data2, "agent-codex");
    let host2 = LocalHost::open(&data2, FsLocalProbe::new(uh2.path()).with_path_env(None))
        .expect("open host2");
    host2.refresh().await.expect("refresh host2");
    activate_local_plugin(&host2, "agent-codex").await;
    let store2 = AgentKeyStore::in_data_dir(&data2);
    let preview2 = plan_agent_sync_with_store_policy(
        &admin2,
        &host2,
        &cfg2,
        &store2,
        &inf2,
        "agent-codex",
        &AgentSyncPolicy::default(),
        Some(uh2.path()),
        Some(&uh2.path().join(".config")),
    )
    .await
    .expect("plan_agent_sync live-only");
    host2
        .apply(&preview2, &preview2.digest)
        .expect("apply preview2");
    let synced2: Value = serde_json::from_str(
        &std::fs::read_to_string(uh2.path().join(".codex/zenpie-gateway.json"))
            .expect("read synced2"),
    )
    .expect("parse synced2");
    assert_eq!(synced2["models"], json!(["manual-chat"]));
}
