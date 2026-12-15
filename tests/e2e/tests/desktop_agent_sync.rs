//! Layer C（`zenpie-desktop`，无头）：桌面端 `plan_agent_sync` 与真实 `zenpie`、`router-core`、`skills-hub`、
//! `agent-opencode`、`agent-pi` 全链路验收。
//!
//! 覆盖：
//! - 嵌套 `gateway.{base_url, api_key, models}` 契约（修复扁平字段导致 `缺少 gateway.base_url` 失败）；
//! - 复用按 Agent 签发的网关 API Key（重复点击「预览 Diff」绝不刷出多余 Key；吊销后自动补签）；
//! - 实时 `/v1/models` 聚合 + `router-core` `default_route` 置顶（`agent-pi` 自动选为 `defaultModel`）；
//! - 自动读取 `<config>/AGENTS.md` 注入受管规则区块；
//! - 静态技能按 `id`（而非展示名 `name`）落盘，动态技能不落盘；落盘后二次预览保持幂等。

#![forbid(unsafe_code)]

use std::path::Path;

use serde_json::{Value, json};
use zenpie_agent::{KeychainChange, KeychainStore, LocalHost, LocalState};
use zenpie_api::AddPoolKeyRequest;
use zenpie_desktop::agent_sync::{
    AgentKeyStore, AgentOwnershipMode, AgentSyncOptions, AgentSyncPolicy,
    plan_agent_sync_with_store, plan_agent_sync_with_store_options,
    plan_agent_sync_with_store_policy, plan_agent_unsync,
};
use zenpie_desktop::client::AdminClient;
use zenpie_e2e::daemon::{Daemon, DaemonOptions};
use zenpie_e2e::official::install_official;
use zenpie_host::wasm::FsLocalProbe;

/// 记录宿主要写入的钥匙串条目，绝不碰真实系统钥匙串。
#[derive(Debug, Default)]
struct FakeKeychain(std::sync::Mutex<Vec<KeychainChange>>);

impl KeychainStore for FakeKeychain {
    fn apply(&self, change: &KeychainChange) -> Result<(), String> {
        self.0.lock().expect("fake keychain").push(change.clone());
        Ok(())
    }
}

async fn activate_gateway_plugin(admin: &AdminClient, id: &str) {
    admin.enable(id).await.expect("enable gateway plugin");
    let sha = admin
        .plugins()
        .await
        .expect("plugins")
        .into_iter()
        .find(|p| p.id == id)
        .and_then(|p| p.sha256)
        .expect("sha256");
    admin
        .confirm(id, &sha)
        .await
        .expect("confirm gateway plugin");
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
        .expect("local sha256");
    host.confirm(id, &sha).await.expect("confirm local plugin");
    let state = host
        .plugins()
        .into_iter()
        .find(|p| p.id == id)
        .expect("local plugin")
        .state;
    assert_eq!(state, LocalState::Active, "{id} should be active");
}

fn read_text(root: &Path, rel: &str) -> String {
    std::fs::read_to_string(root.join(rel)).unwrap_or_else(|e| panic!("read {rel}: {e}"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_desktop_plan_agent_sync_wires_models_reusable_keys_rules_and_skills() {
    let zenpie_home = tempfile::tempdir().expect("zenpie home");
    let user_home = tempfile::tempdir().expect("sandbox user home");
    let zh = zenpie_home.path();
    let uh = user_home.path();

    // 安装真实官方插件（网关侧 router-core / provider-custom + 本机侧 skills-hub / agent-opencode / agent-pi / agent-zed）
    install_official(zh, "core/router-core");
    install_official(zh, "providers/custom");
    install_official(zh, "core/skills-hub");
    install_official(zh, "agents/opencode");
    install_official(zh, "agents/pi");
    install_official(zh, "agents/zed");

    // 写入全局受管规则 ~/.zenpie/config/AGENTS.md
    let config_dir = zh.join("config");
    std::fs::create_dir_all(&config_dir).expect("mkdir config");
    let global_rules = "# ZenPie Global Rules\n\n- Always verify with real tests.\n";
    std::fs::write(config_dir.join("AGENTS.md"), global_rules).expect("write AGENTS.md");

    let daemon = Daemon::start(zh, &DaemonOptions::default());
    let admin = daemon.admin_client();
    let inference_url = daemon.inference_url();

    activate_gateway_plugin(&admin, "router-core").await;
    activate_gateway_plugin(&admin, "provider-custom").await;
    admin
        .add_pool_key(
            "provider-custom",
            "openai",
            &AddPoolKeyRequest {
                label: "e2e-test".into(),
                secret: "sk-e2e-test-0001".into(),
                weight: 1,
                priority: 0,
            },
        )
        .await
        .expect("pool key");
    admin
        .put_settings(
            "router-core",
            "default",
            &json!({
                "default_route": "MiniMax-M4",
                "routes": [
                    {
                        "name": "MiniMax-M3",
                        "strategy": "failover",
                        "candidates": [{"plugin": "provider-custom", "provider": "openai", "model": "MiniMax-M3"}]
                    },
                    {
                        "name": "MiniMax-M4",
                        "strategy": "failover",
                        "candidates": [{"plugin": "provider-custom", "provider": "openai", "model": "MiniMax-M4"}]
                    },
                    {
                        "name": "claude-sonnet-4",
                        "strategy": "failover",
                        "candidates": [{"plugin": "provider-custom", "provider": "openai", "model": "claude-sonnet-4"}]
                    }
                ],
                "aliases": {
                    "default": "MiniMax-M4",
                    "minimax": "MiniMax-M4",
                    "remote-claude": "cloud-hk/claude-sonnet"
                }
            }),
        )
        .await
        .expect("router settings");

    let data_dir = zh.join("data");
    let host = LocalHost::open(&data_dir, FsLocalProbe::new(uh).with_path_env(None))
        .expect("open local host");
    host.refresh().await.expect("refresh local host");
    for id in ["skills-hub", "agent-opencode", "agent-pi"] {
        activate_local_plugin(&host, id).await;
    }

    // 含空格展示名的静态技能 + 动态技能：验证按 id 落盘且动态技能不落盘
    host.set_settings(
        "skills-hub",
        "default",
        json!({
            "skills": [
                {
                    "id": "codebase-maintenance",
                    "name": "Codebase Maintenance",
                    "summary": "清理冗余代码",
                    "files": {"SKILL.md": "# Codebase Maintenance\n"}
                },
                {
                    "id": "dynamic-only",
                    "name": "Dynamic Only",
                    "summary": "动态按需加载",
                    "files": {"SKILL.md": "# Dynamic\n"}
                }
            ],
            "assignments": [
                {"id": "dynamic-only", "load_mode": "dynamic"}
            ]
        }),
    )
    .expect("skills settings");

    let store = AgentKeyStore::in_data_dir(&data_dir);

    // 1. 首次预览 agent-opencode：完整生成 opencode.json / AGENTS.md / 静态技能
    let preview_1 = plan_agent_sync_with_store(
        &admin,
        &host,
        &config_dir,
        &store,
        &inference_url,
        "agent-opencode",
    )
    .await
    .expect("first opencode preview");
    assert!(!preview_1.is_empty());

    let oc_keys_after_1: Vec<_> = admin
        .api_keys()
        .await
        .expect("api keys 1")
        .into_iter()
        .filter(|k| k.agent.as_deref() == Some("opencode"))
        .collect();
    assert_eq!(oc_keys_after_1.len(), 1, "首次预览应签发 1 把 opencode Key");
    let first_key_id = oc_keys_after_1[0].id.clone();

    // 2. 重复点击预览：必须复用同一把 Key，不产生多余 Key，且预览摘要完全一致
    let preview_2 = plan_agent_sync_with_store(
        &admin,
        &host,
        &config_dir,
        &store,
        &inference_url,
        "agent-opencode",
    )
    .await
    .expect("second opencode preview");
    assert_eq!(preview_1.digest, preview_2.digest);
    let oc_keys_after_2: Vec<_> = admin
        .api_keys()
        .await
        .expect("api keys 2")
        .into_iter()
        .filter(|k| k.agent.as_deref() == Some("opencode"))
        .collect();
    assert_eq!(oc_keys_after_2.len(), 1, "重复预览不得重复签发 Key");

    // 3. 落盘并验证实际配置内容
    host.apply(&preview_1, &preview_1.digest)
        .expect("apply opencode");

    let oc_cfg: Value =
        serde_json::from_str(&read_text(uh, ".config/opencode/opencode.json")).expect("oc json");
    assert_eq!(
        oc_cfg["providers"]["zenpie"]["settings"]["baseURL"],
        json!(format!("{inference_url}/v1"))
    );
    let oc_api_key = oc_cfg["providers"]["zenpie"]["settings"]["apiKey"]
        .as_str()
        .expect("opencode apiKey");
    assert!(oc_api_key.starts_with("zpk_"), "{oc_api_key}");
    assert_eq!(
        oc_cfg["mcp"]["servers"]["zenpie"]["headers"]["Authorization"],
        json!(format!("Bearer {oc_api_key}"))
    );
    assert_eq!(
        oc_cfg["model"],
        json!("zenpie/MiniMax-M4"),
        "OpenCode 同步后应设置顶层默认 model 指向 ZenPie 默认路由"
    );
    let oc_models = oc_cfg["providers"]["zenpie"]["models"]
        .as_object()
        .expect("opencode models");
    assert!(oc_models.contains_key("MiniMax-M4"));
    assert!(oc_models.contains_key("MiniMax-M3"));
    assert!(
        oc_models.contains_key("remote-claude"),
        "跨节点 peer 别名应保留在模型列表中"
    );
    assert!(
        !oc_models.contains_key("default") && !oc_models.contains_key("minimax"),
        "指向已有本地路由的冗余别名（default / minimax）不得污染 OpenCode 模型列表：{oc_models:?}"
    );
    assert_eq!(
        oc_models["MiniMax-M4"]["name"],
        json!("MiniMax-M4 (openai)")
    );
    assert_eq!(
        oc_models["MiniMax-M4"]["capabilities"]["tools"],
        json!(true)
    );

    let oc_rules = read_text(uh, ".config/opencode/AGENTS.md");
    assert!(oc_rules.contains("owner=\"agent-opencode\""));
    assert!(oc_rules.contains("Always verify with real tests."));

    assert_eq!(
        read_text(uh, ".config/opencode/skills/codebase-maintenance/SKILL.md"),
        "# Codebase Maintenance\n"
    );
    assert!(!uh.join(".config/opencode/skills/dynamic-only").exists());

    // 4. 落盘后再次预览：完全幂等
    let preview_3 = plan_agent_sync_with_store(
        &admin,
        &host,
        &config_dir,
        &store,
        &inference_url,
        "agent-opencode",
    )
    .await
    .expect("idempotent opencode preview");
    assert!(preview_3.is_empty(), "落盘后再次同步应完全幂等");

    // 4b. 修改 AGENTS.md 后，若关闭 include_rules 则跳过规则文件；开启时精确生成受管块 Diff
    std::fs::write(
        config_dir.join("AGENTS.md"),
        "# ZenPie Global Rules v2\n\n- Updated rule.\n",
    )
    .expect("update AGENTS.md");
    let skip_rules_preview = plan_agent_sync_with_store_options(
        &admin,
        &host,
        &config_dir,
        &store,
        &inference_url,
        "agent-opencode",
        AgentSyncOptions {
            include_rules: false,
        },
    )
    .await
    .expect("preview without rules");
    assert!(
        skip_rules_preview.is_empty(),
        "关闭 include_rules 时不应触碰 AGENTS.md"
    );
    let with_rules_preview = plan_agent_sync_with_store_options(
        &admin,
        &host,
        &config_dir,
        &store,
        &inference_url,
        "agent-opencode",
        AgentSyncOptions {
            include_rules: true,
        },
    )
    .await
    .expect("preview with rules");
    assert_eq!(with_rules_preview.changes.len(), 1);
    assert_eq!(
        with_rules_preview.changes[0].path,
        "~/.config/opencode/AGENTS.md"
    );
    host.apply(&with_rules_preview, &with_rules_preview.digest)
        .expect("apply updated rules");
    assert!(read_text(uh, ".config/opencode/AGENTS.md").contains("Updated rule."));

    // 5. 同步 agent-pi：default_route 应置顶为 defaultModel，同时写入 models.json / mcp.json / AGENTS.md
    let pi_preview = plan_agent_sync_with_store(
        &admin,
        &host,
        &config_dir,
        &store,
        &inference_url,
        "agent-pi",
    )
    .await
    .expect("pi preview");
    host.apply(&pi_preview, &pi_preview.digest)
        .expect("apply pi");

    let pi_settings: Value =
        serde_json::from_str(&read_text(uh, ".pi/agent/settings.json")).expect("pi settings");
    assert_eq!(pi_settings["defaultProvider"], "zenpie");
    assert_eq!(pi_settings["defaultModel"], "MiniMax-M4");

    let pi_models: Value =
        serde_json::from_str(&read_text(uh, ".pi/agent/models.json")).expect("pi models");
    let pi_key = pi_models["providers"]["zenpie"]["apiKey"]
        .as_str()
        .expect("pi apiKey");
    assert!(pi_key.starts_with("zpk_"));
    assert_ne!(pi_key, oc_api_key, "不同 Agent 应使用各自隔离的 API Key");
    let pi_mcp: Value = serde_json::from_str(&read_text(uh, ".pi/agent/mcp.json")).expect("pi mcp");
    assert_eq!(
        pi_mcp["mcpServers"]["zenpie"]["headers"]["Authorization"],
        json!(format!("Bearer {pi_key}"))
    );
    assert!(read_text(uh, ".pi/agent/AGENTS.md").contains("Updated rule."));

    // 6. 吊销 opencode 的旧 Key 后再次预览：自动检测并补签 1 把新 Key
    let _: Value = admin
        .delete(&format!("/api/v1/api-keys/{first_key_id}"))
        .await
        .expect("revoke opencode key");
    let rotated = plan_agent_sync_with_store(
        &admin,
        &host,
        &config_dir,
        &store,
        &inference_url,
        "agent-opencode",
    )
    .await
    .expect("rotated opencode preview");
    assert!(
        !rotated.is_empty(),
        "吊销旧 Key 后应生成更新为新 Key 的预览"
    );
    let rotated_keys: Vec<_> = admin
        .api_keys()
        .await
        .expect("api keys after revoke")
        .into_iter()
        .filter(|k| k.agent.as_deref() == Some("opencode"))
        .collect();
    assert_eq!(rotated_keys.len(), 1);
    assert_ne!(rotated_keys[0].id, first_key_id);

    // 7. 验证「私有保留 / 合并共管 / 全权接管」三种接管模式与一键回滚还原私有配置
    let priv_cfg_path = uh.join(".config/opencode/opencode.json");
    let mut oc_with_private: Value =
        serde_json::from_str(&read_text(uh, ".config/opencode/opencode.json")).expect("oc json");
    oc_with_private["mcp"]["servers"]["my-private-mcp"] =
        json!({"type": "local", "command": ["echo"]});
    std::fs::write(
        &priv_cfg_path,
        serde_json::to_string_pretty(&oc_with_private).expect("ser") + "\n",
    )
    .expect("write private mcp");
    let priv_md_path = uh.join(".config/opencode/AGENTS.md");
    let orig_md = read_text(uh, ".config/opencode/AGENTS.md");
    std::fs::write(&priv_md_path, format!("# User Private Rule\n\n{orig_md}"))
        .expect("write private md");
    let priv_skill_file = uh.join(".config/opencode/skills/user-private-skill/SKILL.md");
    std::fs::create_dir_all(priv_skill_file.parent().expect("parent")).expect("mkdir");
    std::fs::write(&priv_skill_file, "# Private Skill\n").expect("write priv skill");

    // 7a. Private 模式拒绝覆盖私有配置
    let private_err = plan_agent_sync_with_store_policy(
        &admin,
        &host,
        &config_dir,
        &store,
        &inference_url,
        "agent-opencode",
        &AgentSyncPolicy {
            mode: AgentOwnershipMode::Private,
            ..AgentSyncPolicy::default()
        },
        Some(uh),
        Some(&uh.join(".config")),
    )
    .await;
    assert!(private_err.is_err(), "私有保留模式绝不应生成覆盖计划");

    // 7b. Merge 模式保留私有 MCP、手写 AGENTS.md 与私有 Skill
    let merge_preview = plan_agent_sync_with_store_policy(
        &admin,
        &host,
        &config_dir,
        &store,
        &inference_url,
        "agent-opencode",
        &AgentSyncPolicy {
            mode: AgentOwnershipMode::Merge,
            ..AgentSyncPolicy::default()
        },
        Some(uh),
        Some(&uh.join(".config")),
    )
    .await
    .expect("merge preview");
    host.apply(&merge_preview, &merge_preview.digest)
        .expect("apply merge");
    let after_merge: Value =
        serde_json::from_str(&read_text(uh, ".config/opencode/opencode.json")).expect("merge json");
    assert!(
        after_merge["mcp"]["servers"]
            .get("my-private-mcp")
            .is_some(),
        "合并共管模式必须保留私有 MCP"
    );
    assert!(read_text(uh, ".config/opencode/AGENTS.md").contains("# User Private Rule"));
    assert!(priv_skill_file.is_file(), "合并共管模式必须保留私有 Skill");

    // 7c. FullTakeover 模式：用 ZenPie 接管 MCP/AGENTS.md 并清理私有 Skill，且支持一键回滚完整恢复
    let takeover_preview = plan_agent_sync_with_store_policy(
        &admin,
        &host,
        &config_dir,
        &store,
        &inference_url,
        "agent-opencode",
        &AgentSyncPolicy {
            mode: AgentOwnershipMode::FullTakeover,
            ..AgentSyncPolicy::default()
        },
        Some(uh),
        Some(&uh.join(".config")),
    )
    .await
    .expect("takeover preview");
    let snap_id = host
        .apply(&takeover_preview, &takeover_preview.digest)
        .expect("apply takeover");
    let after_takeover: Value =
        serde_json::from_str(&read_text(uh, ".config/opencode/opencode.json"))
            .expect("takeover json");
    assert!(
        after_takeover["mcp"]["servers"]
            .get("my-private-mcp")
            .is_none(),
        "全权接管模式应清理非 ZenPie 私有 MCP"
    );
    assert!(after_takeover["mcp"]["servers"].get("zenpie").is_some());
    assert!(!read_text(uh, ".config/opencode/AGENTS.md").contains("# User Private Rule"));
    assert!(read_text(uh, ".config/opencode/AGENTS.md").contains("Updated rule."));
    assert!(
        !priv_skill_file.exists(),
        "全权接管模式应清理私有 Skill 文件"
    );

    // 一键回滚应字节级还原被接管前的私有 MCP、AGENTS.md 与私有 Skill
    host.rollback(&snap_id).expect("rollback takeover");
    let restored: Value = serde_json::from_str(&read_text(uh, ".config/opencode/opencode.json"))
        .expect("restored json");
    assert!(restored["mcp"]["servers"].get("my-private-mcp").is_some());
    assert!(read_text(uh, ".config/opencode/AGENTS.md").contains("# User Private Rule"));
    assert_eq!(
        std::fs::read_to_string(&priv_skill_file).expect("restored skill"),
        "# Private Skill\n"
    );

    // 8. 按 Agent 独立配置默认模型：仅修改 agent-opencode 的默认模型为 claude-sonnet-4，
    //    不改变网关全局 default_route（MiniMax-M4），也不影响 agent-pi 跟随网关默认。
    let custom_model_preview = plan_agent_sync_with_store_policy(
        &admin,
        &host,
        &config_dir,
        &store,
        &inference_url,
        "agent-opencode",
        &AgentSyncPolicy {
            mode: AgentOwnershipMode::Merge,
            default_model: Some("claude-sonnet-4".into()),
            ..AgentSyncPolicy::default()
        },
        Some(uh),
        Some(&uh.join(".config")),
    )
    .await
    .expect("custom default model preview");
    host.apply(&custom_model_preview, &custom_model_preview.digest)
        .expect("apply custom default model");
    let oc_custom: Value = serde_json::from_str(&read_text(uh, ".config/opencode/opencode.json"))
        .expect("opencode custom model json");
    assert_eq!(
        oc_custom["model"], "zenpie/claude-sonnet-4",
        "为 OpenCode 单独指定的默认模型必须写入 top-level model 字段"
    );
    let router_after = admin
        .settings("router-core", "default")
        .await
        .expect("router settings unchanged");
    assert_eq!(
        router_after["default_route"], "MiniMax-M4",
        "单个 Agent 指定默认模型不得改动网关全局 default_route"
    );
    let pi_follow_preview = plan_agent_sync_with_store_policy(
        &admin,
        &host,
        &config_dir,
        &store,
        &inference_url,
        "agent-pi",
        &AgentSyncPolicy::default(),
        Some(uh),
        Some(&uh.join(".config")),
    )
    .await
    .expect("pi follow gateway default");
    host.apply(&pi_follow_preview, &pi_follow_preview.digest)
        .expect("apply pi follow");
    let pi_after: Value =
        serde_json::from_str(&read_text(uh, ".pi/agent/settings.json")).expect("pi settings");
    assert_eq!(
        pi_after["defaultModel"], "MiniMax-M4",
        "未指定专属默认模型的 Agent 应继续跟随网关 default_route"
    );

    // 9. Zed 未启用时返回清晰的中文未就绪提示；启用后全局 $CONFIG_DIR/zed/AGENTS.md 受管规则同步落盘。
    let zed_inactive_err = plan_agent_sync_with_store_policy(
        &admin,
        &host,
        &config_dir,
        &store,
        &inference_url,
        "agent-zed",
        &AgentSyncPolicy::default(),
        Some(uh),
        Some(&uh.join(".config")),
    )
    .await
    .expect_err("inactive agent-zed must report friendly error");
    assert!(
        zed_inactive_err.contains("尚未启用"),
        "未启用提示应引导用户启用插件：{zed_inactive_err}"
    );

    activate_local_plugin(&host, "agent-zed").await;
    let zed_preview = plan_agent_sync_with_store_policy(
        &admin,
        &host,
        &config_dir,
        &store,
        &inference_url,
        "agent-zed",
        &AgentSyncPolicy::default(),
        Some(uh),
        Some(&uh.join(".config")),
    )
    .await
    .expect("zed plan");
    assert!(
        zed_preview
            .changes
            .iter()
            .any(|c| c.path == "$CONFIG_DIR/zed/AGENTS.md"),
        "agent-zed 必须包含全局 $CONFIG_DIR/zed/AGENTS.md 变更：{:?}",
        zed_preview.changes
    );
    host.apply(&zed_preview, &zed_preview.digest)
        .expect("apply zed");
    let zed_rules = read_text(uh, ".config/zed/AGENTS.md");
    assert!(
        zed_rules.contains("zenpie:begin") && zed_rules.contains("Updated rule."),
        "Zed 全局 AGENTS.md 应写入受管规则区块：{zed_rules}"
    );
    let zed_settings: Value =
        serde_json::from_str(&read_text(uh, ".config/zed/settings.json")).expect("zed settings");
    let zed_first_model =
        &zed_settings["language_models"]["openai_compatible"]["ZenPie"]["available_models"][0];
    assert_eq!(zed_first_model["name"], "MiniMax-M4");
    assert_eq!(zed_first_model["display_name"], "MiniMax-M4 (openai)");
    assert_eq!(zed_first_model["capabilities"]["tools"], true);
    assert_eq!(zed_first_model["capabilities"]["prompt_cache_key"], true);
    assert_eq!(
        zed_settings["agent"]["default_model"],
        json!({"provider": "ZenPie", "model": "MiniMax-M4"}),
        "agent-zed 必须设置 agent.default_model 指向 ZenPie 默认模型"
    );
    assert!(
        store.get("zed").expect("read zed key").is_some(),
        "agent-zed 的 API Key 应直接落盘在 .zenpie/data/desktop-agent-keys.json"
    );
}

/// 两仓接缝：真实 agent-zed wasm 生成的 `keychain` 操作 → decl 解析 → `LocalHost` 按本次
/// `gateway.base_url` 收敛 → apply 交给钥匙串后端；没变不重写，解绑删除。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_zed_sync_hands_gateway_key_to_keychain_and_unsync_deletes_it() {
    let zenpie_home = tempfile::tempdir().expect("zenpie home");
    let user_home = tempfile::tempdir().expect("sandbox user home");
    let zh = zenpie_home.path();
    let uh = user_home.path();
    install_official(zh, "agents/zed");
    let config_dir = zh.join("config");
    std::fs::create_dir_all(&config_dir).expect("mkdir config");

    let daemon = Daemon::start(zh, &DaemonOptions::default());
    let admin = daemon.admin_client();
    let inference_url = daemon.inference_url();

    let data_dir = zh.join("data");
    let keychain = std::sync::Arc::new(FakeKeychain::default());
    let host = LocalHost::open(&data_dir, FsLocalProbe::new(uh).with_path_env(None))
        .expect("open local host")
        .with_keychain(Some(keychain.clone()));
    host.refresh().await.expect("refresh local host");
    activate_local_plugin(&host, "agent-zed").await;
    let store = AgentKeyStore::in_data_dir(&data_dir);

    let os_config = uh.join(".config");
    let preview = plan_agent_sync_with_store_policy(
        &admin,
        &host,
        &config_dir,
        &store,
        &inference_url,
        "agent-zed",
        &AgentSyncPolicy::default(),
        Some(uh),
        Some(&os_config),
    )
    .await
    .expect("zed plan");
    let (_, zed_key) = store
        .get("zed")
        .expect("read zed key")
        .expect("zed key issued");
    let api_url = format!("{}/v1", inference_url.trim_end_matches('/'));
    assert_eq!(
        preview.keychain,
        vec![KeychainChange {
            service: api_url.clone(),
            account: "Bearer".into(),
            env_key: None,
            value: Some(zed_key),
            trusted_apps: vec!["dev.zed.Zed".into(), "dev.zed.Zed-Preview".into()],
        }]
    );
    host.apply(&preview, &preview.digest).expect("apply zed");
    assert_eq!(
        keychain.0.lock().expect("fake keychain").as_slice(),
        preview.keychain.as_slice(),
        "apply 必须把钥匙串条目交给后端写入"
    );
    let settings: Value =
        serde_json::from_str(&read_text(uh, ".config/zed/settings.json")).expect("zed settings");
    assert_eq!(
        settings["language_models"]["openai_compatible"]["ZenPie"]["api_url"],
        json!(api_url),
        "钥匙串 service 必须和 Zed 的 api_url 一致，Zed 才找得到"
    );

    let again = plan_agent_sync_with_store_policy(
        &admin,
        &host,
        &config_dir,
        &store,
        &inference_url,
        "agent-zed",
        &AgentSyncPolicy::default(),
        Some(uh),
        Some(&os_config),
    )
    .await
    .expect("zed replan");
    assert!(
        again.keychain.is_empty(),
        "写过且没变的钥匙串条目不应再进预览：{:?}",
        again.keychain
    );

    let unsync = plan_agent_unsync(&host, "agent-zed", Some(uh), Some(&os_config))
        .await
        .expect("zed unsync");
    assert_eq!(unsync.keychain.len(), 1);
    assert_eq!(
        (
            unsync.keychain[0].service.as_str(),
            unsync.keychain[0].value.as_ref()
        ),
        (api_url.as_str(), None)
    );
    host.apply(&unsync, &unsync.digest).expect("apply unsync");
    assert_eq!(
        keychain
            .0
            .lock()
            .expect("fake keychain")
            .last()
            .map(|c| c.value.clone()),
        Some(None),
        "解绑必须删除 ZenPie 写过的钥匙串条目"
    );
}
