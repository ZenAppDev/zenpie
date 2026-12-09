//! Layer C（`desktop`，无头）：桌面端 `plan_agent_sync` 与真实 `zenpied`、`router-core`、`skills-hub`、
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
use std::sync::Arc;

use desktop::agent_sync::{AgentKeyStore, plan_agent_sync_with_store};
use desktop::federation::MemorySecrets;
use serde_json::{Value, json};
use zenpie_agent::{LocalHost, LocalState};
use zenpie_client::AdminClient;
use zenpie_e2e::daemon::{Daemon, DaemonOptions};
use zenpie_e2e::official::install_official;
use zenpie_host::wasm::FsLocalProbe;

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

    // 安装真实官方插件（网关侧 router-core + 本机侧 skills-hub / agent-opencode / agent-pi）
    install_official(zh, "core/router-core");
    install_official(zh, "core/skills-hub");
    install_official(zh, "agents/opencode");
    install_official(zh, "agents/pi");

    // 写入全局受管规则 ~/.zenpie/config/AGENTS.md
    let config_dir = zh.join("config");
    std::fs::create_dir_all(&config_dir).expect("mkdir config");
    let global_rules = "# ZenPie Global Rules\n\n- Always verify with real tests.\n";
    std::fs::write(config_dir.join("AGENTS.md"), global_rules).expect("write AGENTS.md");

    let daemon = Daemon::start(zh, &DaemonOptions::default());
    let admin = daemon.admin_client();
    let inference_url = daemon.inference_url();

    activate_gateway_plugin(&admin, "router-core").await;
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
                        "candidates": [{"plugin": "provider-std", "provider": "openai", "model": "MiniMax-M3"}]
                    },
                    {
                        "name": "MiniMax-M4",
                        "strategy": "failover",
                        "candidates": [{"plugin": "provider-std", "provider": "openai", "model": "MiniMax-M4"}]
                    }
                ],
                "aliases": {
                    "smart": "MiniMax-M4"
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

    let store = AgentKeyStore::with_backend(&data_dir, Arc::new(MemorySecrets::default()));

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
    let oc_models = oc_cfg["providers"]["zenpie"]["models"]
        .as_object()
        .expect("opencode models");
    assert!(oc_models.contains_key("MiniMax-M4"));
    assert!(oc_models.contains_key("MiniMax-M3"));
    assert!(oc_models.contains_key("smart"));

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
    assert!(read_text(uh, ".pi/agent/AGENTS.md").contains("Always verify with real tests."));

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
}
