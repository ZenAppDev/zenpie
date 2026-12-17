use std::collections::{BTreeMap, BTreeSet};

use serde_json::json;
use zenpie_api::{
    InferenceModelItem, ModelPolicyDto, ProviderModelFetchStatus, ProviderModelsEntry,
    ProviderModelsResponse,
};

use super::keys::AGENT_KEYS_FILE;
use super::*;

#[test]
fn build_agent_sync_input_matches_official_agent_kit_contract() {
    let skills = extract_static_skills(&json!({
        "skills": [
            {
                "id": "codebase-maintenance",
                "name": "Codebase Maintenance",
                "load_mode": "static",
                "files": {"SKILL.md": "# cleanup\n"}
            },
            {
                "id": "dynamic-only",
                "name": "Dynamic Only",
                "load_mode": "dynamic",
                "files": {"SKILL.md": "# dyn\n"}
            },
            {
                "id": "empty-files",
                "name": "Empty",
                "load_mode": "static",
                "files": {}
            }
        ]
    }));
    assert_eq!(skills.len(), 1);
    assert_eq!(skills[0]["name"], "codebase-maintenance");

    let input = build_agent_sync_input(
        "http://127.0.0.1:3625/",
        Some("zpk_opencode_test"),
        &["MiniMax-M4".into(), "gemini-2.5-pro".into()],
        Some("# Global Rules\nUse ZenPie."),
        &skills,
    );
    assert_eq!(input["scope"], "global");
    assert_eq!(input["gateway"]["base_url"], "http://127.0.0.1:3625");
    assert_eq!(input["gateway"]["api_key"], "zpk_opencode_test");
    assert_eq!(
        input["gateway"]["models"],
        json!(["MiniMax-M4", "gemini-2.5-pro"])
    );
    assert_eq!(input["rules"], "# Global Rules\nUse ZenPie.");
    assert_eq!(
        input["skills"],
        json!([{"name": "codebase-maintenance", "files": {"SKILL.md": "# cleanup\n"}}])
    );
    // 不再发出旧版扁平字段
    assert!(input.get("gateway_url").is_none());
    assert!(input.get("mcp_url").is_none());

    // 空 rules 与空 skills 时省略对应字段，避免清空用户现有文件
    let minimal = build_agent_sync_input("http://127.0.0.1:3625", None, &[], Some("   \n"), &[]);
    assert_eq!(minimal["scope"], "global");
    assert!(minimal["gateway"].get("api_key").is_none());
    assert_eq!(minimal["gateway"]["models"], json!([]));
    assert!(minimal.get("rules").is_none());
    assert!(minimal.get("skills").is_none());

    let unsync = build_agent_unsync_input("global", &["codebase-maintenance".into()]);
    assert_eq!(
        unsync,
        json!({"scope": "global", "skills": ["codebase-maintenance"]})
    );
}

#[test]
fn merge_gateway_models_promotes_default_route_filters_redundant_aliases_and_keeps_peer_aliases() {
    let settings = json!({
        "default_route": "MiniMax-M4",
        "routes": [
            {"name": "MiniMax-M3"},
            {"name": "MiniMax-M4"}
        ],
        "aliases": {
            "default": "MiniMax-M4",
            "minimax": "MiniMax-M4",
            "fast": "MiniMax-M3",
            "claude-sonnet": "cloud-hk/claude-sonnet"
        }
    });

    // 实时 /v1/models 存在时：保留真实路由与远端别名、将 default_route 置顶，并过滤指向本地已有路由的冗余别名（default / minimax / fast）
    let merged = merge_gateway_models(
        &[
            "MiniMax-M3".into(),
            "MiniMax-M4".into(),
            "default".into(),
            "minimax".into(),
            "fast".into(),
            "claude-sonnet".into(),
            "peer-a/claude-sonnet".into(),
        ],
        Some(&settings),
    );
    assert_eq!(
        merged,
        vec![
            "MiniMax-M4",
            "MiniMax-M3",
            "claude-sonnet",
            "peer-a/claude-sonnet"
        ]
    );

    // 实时 /v1/models 为空时：回退到 router settings（default_route 优先 + routes + 非冗余 peer 别名）
    let fallback = merge_gateway_models(&[], Some(&settings));
    assert_eq!(fallback, vec!["MiniMax-M4", "MiniMax-M3", "claude-sonnet"]);
}

#[test]
fn read_and_save_global_rules_and_parse_manifest_rules_support() {
    let dir = tempfile::tempdir().expect("tempdir");
    let empty = load_global_rules_snapshot(dir.path()).expect("missing snapshot");
    assert!(!empty.exists);
    assert!(empty.content.is_empty());
    assert_eq!(read_global_rules(dir.path()).expect("missing"), None);

    std::fs::write(dir.path().join("AGENTS.md"), "  \n\t\n").expect("write blank");
    assert_eq!(read_global_rules(dir.path()).expect("blank"), None);

    let saved = save_global_rules(
        dir.path(),
        "# ZenPie Global Instructions\r\n\r\n- Reply concisely.",
    )
    .expect("save rules");
    assert!(saved.exists);
    assert_eq!(
        saved.content,
        "# ZenPie Global Instructions\n\n- Reply concisely.\n"
    );
    assert_eq!(
        read_global_rules(dir.path()).expect("rules").as_deref(),
        Some("# ZenPie Global Instructions\n\n- Reply concisely.\n")
    );

    // 校验从 plugin.toml 解析规则路径
    let plugins_dir = dir.path().join("plugins");
    std::fs::create_dir_all(plugins_dir.join("agent-opencode")).expect("mkdir oc");
    std::fs::write(
        plugins_dir.join("agent-opencode/plugin.toml"),
        "agent_paths = [\n  \"~/.config/opencode/opencode.json\",\n  \"~/.config/opencode/AGENTS.md\",\n  \"$WORKSPACE/AGENTS.md\",\n]\n",
    )
    .expect("write oc manifest");
    let oc = rules_support_from_manifest(&plugins_dir, "agent-opencode");
    assert_eq!(
        oc.global_path.as_deref(),
        Some("~/.config/opencode/AGENTS.md")
    );
    assert_eq!(oc.workspace_path.as_deref(), Some("$WORKSPACE/AGENTS.md"));

    std::fs::create_dir_all(plugins_dir.join("agent-zed")).expect("mkdir zed");
    std::fs::write(
        plugins_dir.join("agent-zed/plugin.toml"),
        "agent_paths = [\n  \"$CONFIG_DIR/zed/settings.json\",\n  \"$CONFIG_DIR/zed/AGENTS.md\",\n  \"$WORKSPACE/.rules\",\n]\n",
    )
    .expect("write zed manifest");
    let zed = rules_support_from_manifest(&plugins_dir, "agent-zed");
    assert_eq!(
        zed.global_path.as_deref(),
        Some("$CONFIG_DIR/zed/AGENTS.md")
    );
    assert_eq!(zed.workspace_path.as_deref(), Some("$WORKSPACE/.rules"));

    std::fs::create_dir_all(plugins_dir.join("agent-workspace-only")).expect("mkdir ws");
    std::fs::write(
        plugins_dir.join("agent-workspace-only/plugin.toml"),
        "agent_paths = [\n  \"$WORKSPACE/.rules\",\n]\n",
    )
    .expect("write ws manifest");
    let ws_only = rules_support_from_manifest(&plugins_dir, "agent-workspace-only");
    assert_eq!(ws_only.global_path, None);
    assert_eq!(ws_only.workspace_path.as_deref(), Some("$WORKSPACE/.rules"));
}

#[test]
fn agent_key_store_persists_directly_in_0600_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = AgentKeyStore::in_data_dir(dir.path());
    assert_eq!(store.get("opencode").expect("empty"), None);

    store
        .save("opencode", "key_1", "zpk_super_secret_123")
        .expect("save key");
    let on_disk = std::fs::read_to_string(dir.path().join(AGENT_KEYS_FILE)).expect("read json");
    assert!(on_disk.contains("zpk_super_secret_123"));
    assert_eq!(
        store.get("opencode").expect("get key"),
        Some(("key_1".into(), "zpk_super_secret_123".into()))
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.path().join(AGENT_KEYS_FILE))
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    store
        .save("pi", "key_2", "zpk_second_456")
        .expect("save second key");
    assert_eq!(
        store.get("pi").expect("get second key"),
        Some(("key_2".into(), "zpk_second_456".into()))
    );
}

#[test]
fn agent_sync_policy_persists_and_inspects_private_configs() {
    let dir = tempfile::tempdir().expect("tempdir");
    assert!(load_agent_sync_policies(dir.path()).is_empty());

    let policy = AgentSyncPolicy {
        mode: AgentOwnershipMode::FullTakeover,
        sync_models: true,
        sync_mcp: true,
        sync_skills: true,
        sync_rules: false,
        default_model: Some("claude-sonnet-4".into()),
        reasoning_effort: Some("high".into()),
    };
    let saved =
        save_agent_sync_policy(dir.path(), "agent-opencode", policy.clone()).expect("save policy");
    assert_eq!(saved.get("agent-opencode"), Some(&policy));
    assert_eq!(
        load_agent_sync_policies(dir.path()).get("agent-opencode"),
        Some(&policy)
    );

    let home = dir.path().join("home");
    let plugins_dir = dir.path().join("plugins");
    std::fs::create_dir_all(plugins_dir.join("agent-opencode")).expect("mkdir plugin");
    std::fs::write(
        plugins_dir.join("agent-opencode/plugin.toml"),
        "agent_paths = [\n  \"~/.config/opencode/opencode.json\",\n  \"~/.config/opencode/AGENTS.md\",\n  \"~/.config/opencode/skills/**\",\n]\n",
    )
    .expect("manifest");
    let oc_dir = home.join(".config/opencode");
    std::fs::create_dir_all(oc_dir.join("skills/my-private-skill")).expect("mkdir priv skill");
    std::fs::create_dir_all(oc_dir.join("skills/zen-skill")).expect("mkdir zen skill");
    std::fs::write(
        oc_dir.join("opencode.json"),
        r#"{
          // user comment
          "mcp": { "servers": { "browse": {"type": "local"}, "zenpie": {"type": "remote"} } }
        }"#,
    )
    .expect("write oc json");
    std::fs::write(
        oc_dir.join("AGENTS.md"),
        "# My Private Header\n<!-- zenpie:begin owner=\"agent-opencode\" sha256=\"0000\" -->\nmanaged\n<!-- zenpie:end -->\n",
    )
    .expect("write agents md");
    std::fs::write(
        oc_dir.join("skills/my-private-skill/SKILL.md"),
        "# Private skill\n",
    )
    .expect("write priv skill");
    std::fs::write(
        oc_dir.join("skills/zen-skill/.zenpie-managed.json"),
        r#"{"owner":"agent-opencode","files":{}}"#,
    )
    .expect("write managed manifest");

    let inspected = inspect_agent_private_state_in_dirs(
        &plugins_dir,
        "agent-opencode",
        &home,
        &home.join(".config"),
    );
    assert!(inspected.has_rules_file);
    assert!(inspected.has_private_rules);
    assert!(inspected.has_managed_rules);
    assert_eq!(inspected.private_mcp_names, vec!["browse"]);
    assert_eq!(inspected.private_skill_names, vec!["my-private-skill"]);
    assert_eq!(inspected.managed_skill_names, vec!["zen-skill"]);
    assert!(inspected.has_any_private());

    // When `detect()` reports `private_mcp_servers`, desktop uses it directly instead of JSONC guessing.
    let parsed_detect = parse_detect_private_mcp_servers(&json!({
        "agent": "opencode",
        "installed": true,
        "private_mcp_servers": ["github", "context7", "github"]
    }))
    .expect("detect private_mcp_servers");
    assert_eq!(parsed_detect, vec!["context7", "github"]);
    assert_eq!(
        parse_detect_private_mcp_servers(&json!({"agent": "opencode", "installed": true})),
        None
    );

    let from_detect = inspect_agent_private_state_in_dirs_with_detect(
        &plugins_dir,
        "agent-opencode",
        &home,
        &home.join(".config"),
        Some(&parsed_detect),
    );
    assert_eq!(from_detect.private_mcp_names, vec!["context7", "github"]);
    let empty_detect = inspect_agent_private_state_in_dirs_with_detect(
        &plugins_dir,
        "agent-opencode",
        &home,
        &home.join(".config"),
        Some(&[]),
    );
    assert!(empty_detect.private_mcp_names.is_empty());

    let prune = collect_private_skill_prune_files(
        &plugins_dir,
        "agent-opencode",
        &home,
        &home.join(".config"),
        &BTreeSet::new(),
    );
    assert_eq!(
        prune,
        vec!["~/.config/opencode/skills/my-private-skill/SKILL.md"]
    );

    let takeover_input = build_agent_sync_input_with_policy(
        "http://127.0.0.1:3625",
        Some("zpk_1"),
        &["MiniMax-M4".into()],
        Some("# Rules"),
        &[],
        &["zen-skill".into()],
        &prune,
        &AgentSyncPolicy {
            mode: AgentOwnershipMode::FullTakeover,
            ..AgentSyncPolicy::default()
        },
    );
    assert_eq!(takeover_input["mode"], "full_takeover");
    assert_eq!(takeover_input["remove_skills"], json!(["zen-skill"]));
    assert_eq!(takeover_input["prune_files"], json!(prune));
}

#[test]
fn per_agent_default_model_promotes_or_prepends_and_collects_available_models() {
    let base = vec![
        "MiniMax-M4".to_string(),
        "claude-sonnet-4".to_string(),
        "gpt-5".to_string(),
    ];
    assert_eq!(apply_agent_default_model(base.clone(), None), base);
    assert_eq!(apply_agent_default_model(base.clone(), Some("   ")), base);
    assert_eq!(
        apply_agent_default_model(base.clone(), Some("claude-sonnet-4")),
        vec![
            "claude-sonnet-4".to_string(),
            "MiniMax-M4".to_string(),
            "gpt-5".to_string(),
        ]
    );
    assert_eq!(
        apply_agent_default_model(base, Some("office-gpu/deepseek-r1")),
        vec![
            "office-gpu/deepseek-r1".to_string(),
            "MiniMax-M4".to_string(),
            "claude-sonnet-4".to_string(),
            "gpt-5".to_string(),
        ]
    );

    let router = json!({
        "default_route": "MiniMax-M4",
        "routes": [
            {"name": "claude-sonnet-4"},
            {"name": "MiniMax-M4"}
        ],
        "aliases": {
            "default": "MiniMax-M4",
            "minimax": "MiniMax-M4",
            "remote-claude": "peer-office/claude-sonnet-4"
        }
    });
    let provider_models = ProviderModelsResponse {
        providers: vec![zenpie_api::ProviderModelsEntry {
            plugin_id: "provider-std".into(),
            provider_id: "openai".into(),
            models: vec![
                zenpie_api::ProviderModelItem {
                    id: "gpt-5".into(),
                    ..Default::default()
                },
                zenpie_api::ProviderModelItem {
                    id: "MiniMax-M4".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        }],
        ..Default::default()
    };
    let (gw_default, avail) = available_agent_models(&router, &provider_models);
    assert_eq!(gw_default.as_deref(), Some("MiniMax-M4"));
    assert_eq!(
        avail,
        vec![
            "MiniMax-M4".to_string(),
            "claude-sonnet-4".to_string(),
            "remote-claude".to_string(),
            "openai/gpt-5".to_string(),
            "openai/MiniMax-M4".to_string(),
        ]
    );

    // 旧格式 JSON 缺省 default_model 仍应兼容反序列化为 None
    let legacy: AgentSyncPolicy =
        serde_json::from_str(r#"{"mode":"merge","sync_models":true}"#).expect("legacy policy");
    assert_eq!(legacy.default_model, None);
}

#[test]
fn enriched_model_details_cap_context_preserve_provider_labels_and_effort_in_sync_input() {
    let policy = ModelPolicyDto {
        global_max_context_tokens: Some(524_288),
        per_agent_max_context_tokens: BTreeMap::from([("zed".into(), 200_000)]),
        per_agent_reasoning_effort: BTreeMap::from([("zed".into(), "high".into())]),
    };
    let live_items = vec![
        InferenceModelItem {
            id: "claude-sonnet-4".into(),
            owned_by: "Anthropic".into(),
            providers: vec![zenpie_api::ModelProviderOrigin {
                plugin: "provider-std".into(),
                provider: "anthropic".into(),
                label: "Anthropic".into(),
            }],
            reasoning_efforts: vec!["low".into(), "medium".into(), "high".into(), "max".into()],
            limit: Some(zenpie_api::ProviderModelLimit {
                context: Some(1_048_576),
                output: Some(64_000),
            }),
            ..Default::default()
        },
        InferenceModelItem {
            id: "copilot/claude-sonnet-4".into(),
            owned_by: "GitHub Copilot".into(),
            providers: vec![zenpie_api::ModelProviderOrigin {
                plugin: "provider-copilot".into(),
                provider: "copilot".into(),
                label: "GitHub Copilot".into(),
            }],
            reasoning_efforts: vec!["low".into(), "high".into()],
            limit: Some(zenpie_api::ProviderModelLimit {
                context: Some(128_000),
                output: Some(16_000),
            }),
            ..Default::default()
        },
    ];

    let models = vec![
        "claude-sonnet-4".to_string(),
        "copilot/claude-sonnet-4".to_string(),
    ];
    let details =
        build_agent_model_details(&models, &live_items, None, None, Some(&policy), Some("zed"));
    assert_eq!(details.len(), 2);
    assert_eq!(details[0].id, "claude-sonnet-4");
    assert_eq!(
        details[0].display_name.as_deref(),
        Some("Claude Sonnet 4 (Anthropic)")
    );
    assert_eq!(details[0].provider.as_deref(), Some("anthropic"));
    assert_eq!(details[0].provider_label.as_deref(), Some("Anthropic"));
    // Capped by zed's 200k override
    assert_eq!(details[0].max_tokens, Some(200_000));
    assert_eq!(details[0].max_output_tokens, Some(64_000));
    assert_eq!(
        details[0].reasoning_efforts,
        vec!["low", "medium", "high", "max"]
    );

    assert_eq!(details[1].id, "copilot/claude-sonnet-4");
    // Provider prefix stripped in human-facing display_name
    assert_eq!(
        details[1].display_name.as_deref(),
        Some("Claude Sonnet 4 (GitHub Copilot)")
    );
    // Smaller 128k model MUST NOT be inflated to 200k!
    assert_eq!(details[1].max_tokens, Some(128_000));

    // `supports_images` extracted from `ProviderModelItem::capabilities` and serialized into `model_details`.
    let pm_caps = ProviderModelsResponse {
        providers: vec![
            ProviderModelsEntry {
                plugin_id: "provider-std".into(),
                provider_id: "anthropic".into(),
                label: "Anthropic".into(),
                status: ProviderModelFetchStatus::Ok,
                models: vec![zenpie_api::ProviderModelItem {
                    id: "claude-sonnet-4".into(),
                    enabled: true,
                    capabilities: Some(json!({"input": {"text": true, "image": true}})),
                    ..Default::default()
                }],
                ..Default::default()
            },
            ProviderModelsEntry {
                plugin_id: "provider-copilot".into(),
                provider_id: "copilot".into(),
                label: "GitHub Copilot".into(),
                status: ProviderModelFetchStatus::Ok,
                models: vec![zenpie_api::ProviderModelItem {
                    id: "claude-sonnet-4".into(),
                    enabled: true,
                    capabilities: Some(json!({"input": {"text": true, "image": false}})),
                    ..Default::default()
                }],
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let details_with_vision = build_agent_model_details(
        &models,
        &live_items,
        Some(&pm_caps),
        None,
        Some(&policy),
        Some("zed"),
    );
    assert_eq!(details_with_vision[0].supports_images, Some(true));
    assert_eq!(details_with_vision[1].supports_images, Some(false));
    let vision_input = build_agent_sync_input_with_details(
        "http://127.0.0.1:3625",
        Some("zpk_zed"),
        &models,
        &details_with_vision,
        policy.reasoning_effort_for_agent(Some("zed")),
        None,
        &[],
        &[],
        &[],
        &AgentSyncPolicy::default(),
    );
    assert_eq!(
        vision_input["gateway"]["model_details"][0]["supports_images"],
        json!(true)
    );
    assert_eq!(
        vision_input["gateway"]["model_details"][1]["supports_images"],
        json!(false)
    );

    let sync_input = build_agent_sync_input_with_details(
        "http://127.0.0.1:3625",
        Some("zpk_zed"),
        &models,
        &details,
        policy.reasoning_effort_for_agent(Some("zed")),
        None,
        &[],
        &[],
        &[],
        &AgentSyncPolicy::default(),
    );
    // Legacy gateway.models preserved alongside enriched gateway.model_details + gateway.reasoning_effort!
    assert_eq!(
        sync_input["gateway"]["models"],
        json!(["claude-sonnet-4", "copilot/claude-sonnet-4"])
    );
    assert_eq!(
        sync_input["gateway"]["model_details"][0]["display_name"],
        "Claude Sonnet 4 (Anthropic)"
    );
    assert_eq!(
        sync_input["gateway"]["model_details"][0]["max_tokens"],
        200_000
    );
    assert_eq!(
        sync_input["gateway"]["model_details"][1]["max_tokens"],
        128_000
    );
    assert_eq!(sync_input["gateway"]["reasoning_effort"], "high");

    // Disabled provider models are excluded from available_agent_models
    let pm = ProviderModelsResponse {
        providers: vec![zenpie_api::ProviderModelsEntry {
            plugin_id: "provider-std".into(),
            provider_id: "openai".into(),
            models: vec![
                zenpie_api::ProviderModelItem {
                    id: "gpt-5".into(),
                    enabled: true,
                    ..Default::default()
                },
                zenpie_api::ProviderModelItem {
                    id: "gpt-disabled".into(),
                    enabled: false,
                    ..Default::default()
                },
            ],
            ..Default::default()
        }],
        ..Default::default()
    };
    let (_, avail) = available_agent_models(&json!({}), &pm);
    assert_eq!(avail, vec!["openai/gpt-5".to_string()]);
}

#[test]
fn mcp_description_derives_per_agent_capabilities_and_clamps_to_250_chars() {
    use zenpie_api::{McpServerInfo, ReflectedToolInfo};

    use super::plan::{
        MCP_DESCRIPTION_MAX_CHARS, build_agent_mcp_description, normalize_and_clamp_mcp_description,
    };

    let mcp_settings = json!({
        "servers": [
            {"id": "github", "label": "GitHub"},
            {"id": "context7", "label": "Context7"}
        ],
        "assignments": [
            {"id": "tool:tools-media-gen", "enabled": true, "targets": {"mode": "global"}},
            {"id": "tool:tools-web-search", "enabled": true, "targets": {"mode": "global"}},
            {"id": "tool:tools-web-search::fetch", "enabled": true, "targets": {"mode": "specific", "agents": ["claude"]}},
            {"id": "tool:tools-removed", "enabled": true, "targets": {"mode": "global"}},
            {"id": "github", "enabled": true, "targets": {"mode": "global"}},
            {"id": "context7", "enabled": true, "targets": {"mode": "specific", "agents": ["claude"]}},
            {"id": "peer:corp-gpu/corp-search", "enabled": true, "targets": {"mode": "specific", "agents": ["pi"]}},
            {"id": "peer:removed-node/old-svc", "enabled": true, "targets": {"mode": "global"}}
        ]
    });
    let servers = vec![
        McpServerInfo {
            id: "github".into(),
            plugin_id: "mcp-hub".into(),
            label: "GitHub".into(),
            url: "https://api.githubcopilot.com/mcp".into(),
            command: None,
            args: Vec::new(),
            env: Vec::new(),
            auth_pool: None,
            auth_headers: Vec::new(),
            source: None,
            canonical_slug: None,
            oauth: None,
        },
        McpServerInfo {
            id: "context7".into(),
            plugin_id: "mcp-hub".into(),
            label: "Context7".into(),
            url: "https://mcp.context7.com/mcp".into(),
            command: None,
            args: Vec::new(),
            env: Vec::new(),
            auth_pool: None,
            auth_headers: Vec::new(),
            source: None,
            canonical_slug: None,
            oauth: None,
        },
    ];
    let peers = vec![zenpie_api::PeerInfo {
        id: "corp-gpu".into(),
        name: "Corp GPU".into(),
        enabled: true,
        health: zenpie_api::PeerHealth::Online,
        mcp_tool_count: 1,
        mcp_services: vec![zenpie_api::FederationMcpService {
            id: "corp-search".into(),
            label: "Corp Search".into(),
            endpoint: Some("https://corp-search.internal/mcp".into()),
            tool_count: 1,
            tools: Vec::new(),
        }],
        ..zenpie_api::PeerInfo::default()
    }];
    let reflected_tools = vec![
        ReflectedToolInfo {
            tool_id: "tool:tools-media-gen::generate_image".into(),
            plugin_id: "tools-media-gen".into(),
            plugin_name: "生图与生视频".into(),
            name: "generate_image".into(),
            title: Some("Generate Image".into()),
            description: "Generate images".into(),
            category: Some("media".into()),
            input_schema: None,
            annotations: None,
            ..ReflectedToolInfo::default()
        },
        ReflectedToolInfo {
            tool_id: "tool:tools-media-gen::generate_video".into(),
            plugin_id: "tools-media-gen".into(),
            plugin_name: "生图与生视频".into(),
            name: "generate_video".into(),
            title: Some("Generate Video".into()),
            description: "Generate videos".into(),
            category: Some("media".into()),
            input_schema: None,
            annotations: None,
            ..ReflectedToolInfo::default()
        },
        ReflectedToolInfo {
            tool_id: "tool:tools-web-search::web_search".into(),
            plugin_id: "tools-web-search".into(),
            plugin_name: "联网搜索".into(),
            name: "web_search".into(),
            title: Some("Web Search".into()),
            description: "Search web".into(),
            category: Some("search".into()),
            input_schema: None,
            annotations: None,
            ..ReflectedToolInfo::default()
        },
        ReflectedToolInfo {
            tool_id: "tool:tools-web-search::fetch".into(),
            plugin_id: "tools-web-search".into(),
            plugin_name: "联网搜索".into(),
            name: "fetch".into(),
            title: Some("Web Fetch".into()),
            description: "Fetch page".into(),
            category: Some("search".into()),
            input_schema: None,
            annotations: None,
            ..ReflectedToolInfo::default()
        },
    ];

    let pi_desc = build_agent_mcp_description(
        "pi",
        "mcp-hub",
        &mcp_settings,
        &servers,
        &peers,
        &reflected_tools,
    )
    .expect("pi mcp description");
    assert_eq!(
        pi_desc,
        "ZenPie MCP: generate_image, generate_video, web_search, GitHub, Corp Search"
    );
    assert!(
        !pi_desc.contains("Context7") && !pi_desc.contains("fetch") && !pi_desc.contains("removed"),
        "agent-scoped and detached entries must be filtered out: {pi_desc}"
    );

    let claude_desc = build_agent_mcp_description(
        "claude",
        "mcp-hub",
        &mcp_settings,
        &servers,
        &peers,
        &reflected_tools,
    )
    .expect("claude mcp description");
    assert_eq!(
        claude_desc,
        "ZenPie MCP: generate_image, generate_video, web_search, fetch, GitHub, Context7"
    );

    // Empty / disabled MCP returns None and omits `gateway.mcp_description`.
    let empty_desc = build_agent_mcp_description("pi", "mcp-hub", &json!({}), &[], &[], &[]);
    assert_eq!(empty_desc, None);

    let policy = AgentSyncPolicy::default();
    let payload_with = build_agent_sync_input_for(AgentSyncInputSpec {
        base_url: "http://127.0.0.1:3625",
        api_key: Some("zpk_pi"),
        models: &["claude-sonnet-4".into()],
        model_details: &[],
        reasoning_effort: None,
        mcp_description: Some(&pi_desc),
        rules: None,
        skills: &[],
        dynamic_skills: &[],
        remove_skills: &[],
        prune_files: &[],
        policy: &policy,
    });
    assert_eq!(payload_with["gateway"]["mcp_description"], pi_desc);

    let no_mcp_policy = AgentSyncPolicy {
        sync_mcp: false,
        ..AgentSyncPolicy::default()
    };
    let payload_no_mcp = build_agent_sync_input_for(AgentSyncInputSpec {
        base_url: "http://127.0.0.1:3625",
        api_key: Some("zpk_pi"),
        models: &[],
        model_details: &[],
        reasoning_effort: None,
        mcp_description: Some(&pi_desc),
        rules: None,
        skills: &[],
        dynamic_skills: &[],
        remove_skills: &[],
        prune_files: &[],
        policy: &no_mcp_policy,
    });
    assert!(payload_no_mcp["gateway"].get("mcp_description").is_none());

    // Overflow clamping keeps whole items + remaining counter strictly <= 250 chars.
    let many_servers: Vec<McpServerInfo> = (0..40)
        .map(|i| McpServerInfo {
            id: format!("srv-{i:02}"),
            plugin_id: "mcp-hub".into(),
            label: format!("EnterpriseServerCatalog-{i:02}"),
            url: format!("https://mcp-{i}.example.com/mcp"),
            command: None,
            args: Vec::new(),
            env: Vec::new(),
            auth_pool: None,
            auth_headers: Vec::new(),
            source: None,
            canonical_slug: None,
            oauth: None,
        })
        .collect();
    let clamped = build_agent_mcp_description("pi", "mcp-hub", &json!({}), &many_servers, &[], &[])
        .expect("clamped desc");
    assert!(
        clamped.chars().count() <= MCP_DESCRIPTION_MAX_CHARS,
        "clamped len {} > 250: {clamped}",
        clamped.chars().count()
    );
    assert!(clamped.starts_with("ZenPie MCP: EnterpriseServerCatalog-00"));
    assert!(
        clamped.contains("more)"),
        "expected overflow suffix: {clamped}"
    );

    // Direct raw normalization & clamping handles multiline whitespace and >250-char strings.
    let raw_huge = format!("  ZenPie\n  MCP:\t{}  ", "x".repeat(300));
    let norm = normalize_and_clamp_mcp_description(&raw_huge, MCP_DESCRIPTION_MAX_CHARS)
        .expect("normalized huge");
    assert_eq!(norm.chars().count(), MCP_DESCRIPTION_MAX_CHARS);
    assert!(norm.ends_with('…'));
    assert_eq!(
        normalize_and_clamp_mcp_description("   \n\t ", MCP_DESCRIPTION_MAX_CHARS),
        None
    );
}

#[test]
fn dynamic_skills_extraction_disk_loading_and_router_keep_names() {
    use super::plan::{
        DYNAMIC_SKILLS_ROUTER_NAME, collect_managed_skill_keep_names, extract_dynamic_skills,
        extract_dynamic_skills_with_root,
    };

    let dir = tempfile::tempdir().expect("tempdir");
    let skills_root = dir.path().join("skills");
    std::fs::create_dir_all(skills_root.join("sql-tune/refs")).expect("mkdir sql-tune");
    std::fs::write(
        skills_root.join("sql-tune/SKILL.md"),
        "---\nname: sql-tune\ndescription: Optimize Postgres queries.\n---\n# SQL Tune\n",
    )
    .expect("write sql-tune SKILL.md");
    std::fs::write(
        skills_root.join("sql-tune/refs/checklist.md"),
        "- Run EXPLAIN ANALYZE\n",
    )
    .expect("write ref");
    std::fs::write(
        skills_root.join("sql-tune/.zenpie-managed.json"),
        r#"{"ignored": true}"#,
    )
    .expect("write hidden file");

    let index = json!({
        "skills": [
            {
                "id": "static-review",
                "name": "Static Review",
                "load_mode": "static",
                "files": {"SKILL.md": "# Static\n"}
            },
            {
                "id": "pdf-extract",
                "name": "PDF Extract",
                "summary": "Extract text and tables from PDF documents.",
                "load_mode": "dynamic",
                "files": {
                    "SKILL.md": "# PDF Extract\n",
                    "../escape.md": "bad"
                }
            },
            {
                "id": "sql-tune",
                "name": "SQL Tune",
                "summary": "  Tune   Postgres\nindexes  ",
                "path": "sql-tune",
                "load_mode": "dynamic"
            },
            {
                "id": "remote-only",
                "name": "Remote Only",
                "summary": "External path only.",
                "path": "remote-only",
                "load_mode": "dynamic"
            },
            {
                "id": "zenpie-skills",
                "name": "Reserved Router Collision",
                "load_mode": "dynamic",
                "files": {"SKILL.md": "# Collision\n"}
            }
        ]
    });

    // Without skills_root: inline files sanitized, disk-only entries keep `path`.
    let pure_dyn = extract_dynamic_skills(&index);
    assert_eq!(pure_dyn.len(), 3);
    assert_eq!(pure_dyn[0]["name"], "pdf-extract");
    assert_eq!(
        pure_dyn[0]["description"],
        "Extract text and tables from PDF documents."
    );
    assert_eq!(pure_dyn[0]["files"], json!({"SKILL.md": "# PDF Extract\n"}));
    assert_eq!(pure_dyn[1]["name"], "sql-tune");
    assert_eq!(pure_dyn[1]["description"], "Tune Postgres indexes");
    assert_eq!(pure_dyn[1]["path"], "sql-tune");
    assert!(pure_dyn[1].get("files").is_none());

    // With skills_root: `sql-tune` loads local bundle (excluding dotfiles) into `files`,
    // while `remote-only` (missing on disk) falls back to resolved SKILL.md path.
    let disk_dyn = extract_dynamic_skills_with_root(&index, Some(&skills_root));
    assert_eq!(disk_dyn.len(), 3);
    assert_eq!(
        disk_dyn[1]["files"]["SKILL.md"],
        "---\nname: sql-tune\ndescription: Optimize Postgres queries.\n---\n# SQL Tune\n"
    );
    assert_eq!(
        disk_dyn[1]["files"]["refs/checklist.md"],
        "- Run EXPLAIN ANALYZE\n"
    );
    assert!(
        disk_dyn[1]["files"]
            .as_object()
            .is_some_and(|m| !m.contains_key(".zenpie-managed.json"))
    );
    assert!(disk_dyn[1].get("path").is_none());
    assert!(
        disk_dyn[2]["path"]
            .as_str()
            .is_some_and(|p| p.ends_with("/remote-only/SKILL.md"))
    );

    // Payload wiring: emits `dynamic_skills` when sync_skills is enabled, omits when empty or disabled.
    let static_skills = extract_static_skills(&index);
    let policy = AgentSyncPolicy::default();
    let payload = build_agent_sync_input_for(AgentSyncInputSpec {
        base_url: "http://127.0.0.1:3625",
        api_key: Some("zpk_pi"),
        models: &["claude-sonnet-4".into()],
        model_details: &[],
        reasoning_effort: None,
        mcp_description: None,
        rules: None,
        skills: &static_skills,
        dynamic_skills: &disk_dyn,
        remove_skills: &[],
        prune_files: &[],
        policy: &policy,
    });
    assert_eq!(payload["dynamic_skills"], Value::Array(disk_dyn.clone()));
    assert_eq!(payload["skills"].as_array().map(Vec::len), Some(1));

    let no_skills_policy = AgentSyncPolicy {
        sync_skills: false,
        ..AgentSyncPolicy::default()
    };
    let payload_disabled = build_agent_sync_input_for(AgentSyncInputSpec {
        base_url: "http://127.0.0.1:3625",
        api_key: None,
        models: &[],
        model_details: &[],
        reasoning_effort: None,
        mcp_description: None,
        rules: None,
        skills: &static_skills,
        dynamic_skills: &disk_dyn,
        remove_skills: &[],
        prune_files: &[],
        policy: &no_skills_policy,
    });
    assert!(payload_disabled.get("dynamic_skills").is_none());

    // `keep_names` retains `zenpie-skills` when dynamic_skills is non-empty,
    // and drops it when empty so stale `zenpie-skills` gets queued for removal!
    let keep_with_dyn = collect_managed_skill_keep_names(&static_skills, &disk_dyn);
    assert!(keep_with_dyn.contains("static-review"));
    assert!(keep_with_dyn.contains(DYNAMIC_SKILLS_ROUTER_NAME));

    let keep_without_dyn = collect_managed_skill_keep_names(&static_skills, &[]);
    assert!(keep_without_dyn.contains("static-review"));
    assert!(!keep_without_dyn.contains(DYNAMIC_SKILLS_ROUTER_NAME));

    let previously_managed = [
        "static-review".to_string(),
        DYNAMIC_SKILLS_ROUTER_NAME.to_string(),
        "stale-old".to_string(),
    ];
    let remove_with_dyn: Vec<String> = previously_managed
        .iter()
        .filter(|name| !keep_with_dyn.contains(name.as_str()))
        .cloned()
        .collect();
    assert_eq!(remove_with_dyn, vec!["stale-old"]);

    let remove_without_dyn: Vec<String> = previously_managed
        .iter()
        .filter(|name| !keep_without_dyn.contains(name.as_str()))
        .cloned()
        .collect();
    assert_eq!(
        remove_without_dyn,
        vec![DYNAMIC_SKILLS_ROUTER_NAME, "stale-old"]
    );
}

#[test]
fn inspect_ignores_nested_empty_skill_dirs_and_stale_router_residue() {
    let dir = tempfile::tempdir().expect("tempdir");
    let plugins_dir = dir.path().join("plugins");
    let home = dir.path().join("home");
    std::fs::create_dir_all(plugins_dir.join("agent-pi")).expect("mkdir plugin");
    std::fs::write(
        plugins_dir.join("agent-pi/plugin.toml"),
        "schema_version = 1\nid = \"agent-pi\"\n[capabilities]\nagent_paths = [\"~/.pi/agent/skills/**\"]\n",
    )
    .expect("manifest");
    let skills = home.join(".pi/agent/skills");
    std::fs::create_dir_all(skills.join("zenpie-skills/.skills/deep-research"))
        .expect("mkdir empty router skeleton");
    std::fs::create_dir_all(skills.join("removed-static/scripts/nested"))
        .expect("mkdir empty static skeleton");

    let inspected =
        inspect_agent_private_state_in_dirs(&plugins_dir, "agent-pi", &home, &home.join(".config"));
    assert!(inspected.private_skill_names.is_empty(), "{inspected:?}");
    assert!(!inspected.has_any_private());

    // Even if OS metadata (e.g. `.DS_Store`) sits inside stale `zenpie-skills` without `SKILL.md`,
    // it must not be flagged as a user private skill; a real private skill still is.
    std::fs::write(skills.join("zenpie-skills/.DS_Store"), b"meta").expect("write ds_store");
    std::fs::create_dir_all(skills.join("user-own")).expect("mkdir user skill");
    std::fs::write(skills.join("user-own/SKILL.md"), "# User\n").expect("write user skill");
    let inspected_with_real =
        inspect_agent_private_state_in_dirs(&plugins_dir, "agent-pi", &home, &home.join(".config"));
    assert_eq!(inspected_with_real.private_skill_names, vec!["user-own"]);
    assert!(inspected_with_real.has_any_private());
}
