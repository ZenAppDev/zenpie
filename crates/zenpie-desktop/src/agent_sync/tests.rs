use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::json;
use zenpie_agent::Preview;
use zenpie_api::{
    InferenceModelItem, ModelPolicyDto, ProviderModelFetchStatus, ProviderModelsEntry,
    ProviderModelsResponse,
};

use super::credentials::AGENT_KEYS_FILE;
use super::*;
use crate::federation::{AdminKeyStorage, FileOnly, MemorySecrets};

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
fn agent_key_store_uses_secret_backend_and_falls_back_to_0600_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mem = Arc::new(MemorySecrets::default());
    let store = AgentKeyStore::with_backend(dir.path(), mem);
    assert_eq!(store.get("opencode").expect("empty"), None);

    let storage = store
        .save("opencode", "key_1", "zpk_super_secret_123")
        .expect("save system");
    assert_eq!(storage, AdminKeyStorage::System);
    let on_disk = std::fs::read_to_string(dir.path().join(AGENT_KEYS_FILE)).expect("read json");
    assert!(
        !on_disk.contains("zpk_super_secret_123"),
        "系统安全存储可用时明文不得落盘：{on_disk}"
    );
    assert_eq!(
        store.get("opencode").expect("get system"),
        Some(("key_1".into(), "zpk_super_secret_123".into()))
    );

    let fallback_dir = tempfile::tempdir().expect("fallback dir");
    let file_store = AgentKeyStore::with_backend(fallback_dir.path(), Arc::new(FileOnly));
    let fallback_storage = file_store
        .save("pi", "key_2", "zpk_fallback_456")
        .expect("save file");
    assert_eq!(fallback_storage, AdminKeyStorage::File);
    assert_eq!(
        file_store.get("pi").expect("get file"),
        Some(("key_2".into(), "zpk_fallback_456".into()))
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
        backup_model: Some("gpt-5.4".into()),
        reasoning_effort: Some("high".into()),
    };
    assert_eq!(
        AgentSyncPolicy::default_private().mode,
        AgentOwnershipMode::Private
    );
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
            "gpt-5".to_string(),
        ]
    );

    // 旧格式 JSON 缺省 default_model 仍应兼容反序列化为 None
    let legacy: AgentSyncPolicy =
        serde_json::from_str(r#"{"mode":"merge","sync_models":true}"#).expect("legacy policy");
    assert_eq!(legacy.default_model, None);
}

#[test]
fn zed_credential_sync_detects_write_delete_and_non_zed_skip() {
    let sync_preview = Preview {
        agent: "agent-zed".into(),
        digest: "d1".into(),
        changes: vec![zenpie_agent::FileChange {
            path: "$CONFIG_DIR/zed/settings.json".into(),
            real: PathBuf::from("settings.json"),
            before: Some("{}".into()),
            after: Some(
                r#"{"language_models":{"openai_compatible":{"ZenPie":{"api_url":"http://127.0.0.1:3625/v1"}}}}"#
                    .into(),
            ),
        }],
    };
    assert_eq!(
        zed_credential_sync_for_preview("agent-opencode", &sync_preview, "http://127.0.0.1:3625"),
        None
    );
    assert_eq!(
        zed_credential_sync_for_preview("agent-zed", &sync_preview, "http://127.0.0.1:3625"),
        Some(ZedCredentialSync::Write {
            api_url: "http://127.0.0.1:3625/v1".into(),
        })
    );

    let unsync_preview = Preview {
        agent: "agent-zed".into(),
        digest: "d2".into(),
        changes: vec![zenpie_agent::FileChange {
            path: "$CONFIG_DIR/zed/settings.json".into(),
            real: PathBuf::from("settings.json"),
            before: Some(
                r#"{"language_models":{"openai_compatible":{"ZenPie":{"api_url":"http://127.0.0.1:3625/v1"}}}}"#
                    .into(),
            ),
            after: Some(r#"{"language_models":{"openai_compatible":{}}}"#.into()),
        }],
    };
    assert_eq!(
        zed_credential_sync_for_preview("agent-zed", &unsync_preview, "http://127.0.0.1:3625"),
        Some(ZedCredentialSync::Delete {
            api_url: "http://127.0.0.1:3625/v1".into(),
        })
    );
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
        Some("claude-sonnet-4 (Anthropic)")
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
        Some("claude-sonnet-4 (GitHub Copilot)")
    );
    // Smaller 128k model MUST NOT be inflated to 200k!
    assert_eq!(details[1].max_tokens, Some(128_000));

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
        "claude-sonnet-4 (Anthropic)"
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
    assert_eq!(avail, vec!["gpt-5".to_string()]);
}

#[test]
fn available_and_merged_models_filter_disabled_legacy_routes_and_unconfigured_providers() {
    // Legacy routes (without `auto_discovered: true`) pointing to disabled ZenMux models
    // and an unconfigured GLM Pay-As-You-Go variant MUST be filtered out.
    let router = json!({
        "default_route": "baidu/ernie-x1",
        "routes": [
            {
                "name": "glm-5.4",
                "candidates": [{"plugin": "provider-glm", "provider": "glm-bigmodel", "model": "glm-5.4"}]
            },
            {
                "name": "glm-coding-5.4",
                "candidates": [{"plugin": "provider-glm", "provider": "glm-bigmodel-coding", "model": "glm-5.4"}]
            },
            {
                "name": "anthropic/claude-sonnet-4",
                "candidates": [{"plugin": "provider-zenmux", "provider": "zenmux-builder", "model": "anthropic/claude-sonnet-4"}]
            },
            {
                "name": "baidu/ernie-x1",
                "candidates": [{"plugin": "provider-zenmux", "provider": "zenmux-builder", "model": "baidu/ernie-x1"}]
            },
            {
                "name": "deepseek/deepseek-r1",
                "candidates": [{"plugin": "provider-zenmux", "provider": "zenmux-builder", "model": "deepseek/deepseek-r1"}]
            }
        ],
        "aliases": {
            "baidu-alias": "baidu/ernie-x1",
            "remote-peer": "office-gpu/llama-4"
        }
    });
    let pm = ProviderModelsResponse {
        providers: vec![
            ProviderModelsEntry {
                plugin_id: "provider-glm".into(),
                provider_id: "glm-bigmodel-coding".into(),
                label: "Zhipu GLM Coding Plan (CN · BigModel)".into(),
                pool: "glm-bigmodel-coding".into(),
                selection_mode: "allowlist".into(),
                models: vec![
                    zenpie_api::ProviderModelItem {
                        id: "glm-5.4".into(),
                        enabled: true,
                        ..Default::default()
                    },
                    zenpie_api::ProviderModelItem {
                        id: "glm-4.5".into(),
                        enabled: false,
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
            ProviderModelsEntry {
                plugin_id: "provider-glm".into(),
                provider_id: "glm-bigmodel".into(),
                label: "Zhipu GLM Pay As You Go (CN · BigModel)".into(),
                pool: "glm-bigmodel".into(),
                status: ProviderModelFetchStatus::Unconfigured,
                models: vec![zenpie_api::ProviderModelItem {
                    id: "glm-5.4".into(),
                    enabled: true,
                    ..Default::default()
                }],
                ..Default::default()
            },
            ProviderModelsEntry {
                plugin_id: "provider-zenmux".into(),
                provider_id: "zenmux-builder".into(),
                label: "ZenMux Builder Plan".into(),
                pool: "zenmux-builder".into(),
                selection_mode: "allowlist".into(),
                models: vec![
                    zenpie_api::ProviderModelItem {
                        id: "anthropic/claude-sonnet-4".into(),
                        enabled: true,
                        ..Default::default()
                    },
                    zenpie_api::ProviderModelItem {
                        id: "baidu/ernie-x1".into(),
                        enabled: false,
                        ..Default::default()
                    },
                    zenpie_api::ProviderModelItem {
                        id: "deepseek/deepseek-r1".into(),
                        enabled: false,
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    let (gw_default, avail) = available_agent_models(&router, &pm);
    // Disabled default_route is cleared instead of resurrected.
    assert_eq!(gw_default, None);
    assert!(avail.iter().any(|s| s == "glm-coding-5.4"));
    assert!(avail.iter().any(|s| s == "glm-5.4"));
    assert!(avail.iter().any(|s| s == "anthropic/claude-sonnet-4"));
    assert!(avail.iter().any(|s| s == "remote-peer"));
    assert!(!avail.iter().any(|s| s == "baidu/ernie-x1"));
    assert!(!avail.iter().any(|s| s == "deepseek/deepseek-r1"));
    assert!(!avail.iter().any(|s| s == "baidu-alias"));
    assert!(!avail.iter().any(|s| s == "glm-4.5"));

    // `merge_gateway_models` must NOT resurrect disabled `default_route` when live /v1/models omitted it.
    let merged = merge_gateway_models(&["glm-5.4".into()], Some(&router));
    assert_eq!(merged, vec!["glm-5.4".to_string()]);

    // Explicit empty live `/v1/models` (0 enabled models) must stay empty instead of falling back.
    let empty_live = merge_live_or_fallback_models(Some(&[]), Some(&router), Some(&pm));
    assert!(empty_live.is_empty());

    // Offline fallback (live = None) uses filtered `available_agent_models`.
    let fallback = merge_live_or_fallback_models(None, Some(&router), Some(&pm));
    assert!(!fallback.iter().any(|s| s == "baidu/ernie-x1"));
    assert!(!fallback.iter().any(|s| s == "deepseek/deepseek-r1"));
}

#[test]
fn managed_agent_route_syncs_only_when_distinct_backup_is_configured() {
    assert_eq!(managed_agent_route_name("claude"), "zenpie-agent-claude");
    assert_eq!(
        managed_agent_route_name("agent-claude"),
        "zenpie-agent-claude"
    );

    let merged = vec!["claude-sonnet-4-6".to_string(), "gpt-5.4".to_string()];

    // 1. 主 + 备同时配置且不同 -> 首位解析为隔离托管路由并附加可读展示名
    let with_backup = AgentSyncPolicy {
        default_model: Some("claude-sonnet-4-6".into()),
        backup_model: Some("gpt-5.4".into()),
        ..AgentSyncPolicy::default()
    };
    let (ordered, managed) = resolve_agent_sync_models(merged.clone(), "claude", &with_backup);
    assert_eq!(ordered[0], "zenpie-agent-claude");
    assert_eq!(ordered[1], "claude-sonnet-4-6");
    assert_eq!(ordered[2], "gpt-5.4");
    assert!(managed.is_some());

    let mut details = vec![
        AgentModelDetail {
            id: "zenpie-agent-claude".into(),
            ..AgentModelDetail::default()
        },
        AgentModelDetail {
            id: "claude-sonnet-4-6".into(),
            max_tokens: Some(200_000),
            max_output_tokens: Some(64_000),
            reasoning_efforts: vec!["medium".into(), "high".into()],
            ..AgentModelDetail::default()
        },
    ];
    annotate_managed_route_detail(&mut details, managed.as_ref());
    assert_eq!(
        details[0].display_name.as_deref(),
        Some("claude-sonnet-4-6（备用 gpt-5.4）")
    );
    assert_eq!(details[0].max_tokens, Some(200_000));
    assert_eq!(details[0].max_output_tokens, Some(64_000));

    // 2. backup_model == None -> 直接同步裸主模型，不创建托管路由，且过滤其它 Agent 的 zenpie-agent-* 条目
    let merged_with_other_routes = vec![
        "zenpie-agent-claude".to_string(),
        "zenpie-agent-opencode".to_string(),
        "claude-sonnet-4-6".to_string(),
        "gpt-5.4".to_string(),
    ];
    let no_backup = AgentSyncPolicy {
        default_model: Some("claude-sonnet-4-6".into()),
        backup_model: None,
        ..AgentSyncPolicy::default()
    };
    let (ordered_raw, managed_none) =
        resolve_agent_sync_models(merged_with_other_routes.clone(), "codex", &no_backup);
    assert_eq!(ordered_raw, vec!["claude-sonnet-4-6", "gpt-5.4"]);
    assert!(
        ordered_raw
            .iter()
            .all(|m| !m.starts_with(MANAGED_AGENT_ROUTE_PREFIX)),
        "未配置备用的 Agent 不得泄漏其它 Agent 的托管路由：{ordered_raw:?}"
    );
    assert!(managed_none.is_none());

    // 3. default_model == None（跟随全局默认）+ backup_model == Some(...) -> 仍生成隔离托管路由并过滤它人路由
    let global_default_with_backup = AgentSyncPolicy {
        default_model: None,
        backup_model: Some("gpt-5.4".into()),
        ..AgentSyncPolicy::default()
    };
    let (ordered_global, managed_global) = resolve_agent_sync_models(
        merged_with_other_routes,
        "codex",
        &global_default_with_backup,
    );
    assert_eq!(
        ordered_global,
        vec!["zenpie-agent-codex", "claude-sonnet-4-6", "gpt-5.4"]
    );
    assert_eq!(
        managed_global,
        Some((
            "zenpie-agent-codex".to_string(),
            "claude-sonnet-4-6".to_string(),
            "gpt-5.4".to_string(),
        ))
    );
}
