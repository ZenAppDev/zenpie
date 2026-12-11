//! `E2E-SYNC-008`：全量恢复（“一键如初”）、`LatestWins` 并发收敛、文件级时间戳稳定、
//! `pushed == false` 零提交幂等，以及缺失域（`router` / `policy` / `model_visibility` /
//! `agent-active.json` / `agent-sync-policies.json` / 扩展 `desktop-prefs.json`）端到端验证。

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;

use serde_json::{Value, json};
use zenpie_api::{
    AddPeerRequest, AddPoolKeyRequest, AgentPoliciesDto, AgentSyncPolicyDto, Assignment,
    InstallRemoteSkillRequest, LoadMode, ModelPolicyDto, NetworkZone, RouterCandidateDto,
    RouterConfigDto, RouterRouteDto, SyncConfigDto, SyncConflictPolicy, Targets,
    UpdateProviderModelsSelectionRequest, WebSearchMode, WebSearchPolicyDto,
};
use zenpie_e2e::daemon::{Daemon, DaemonOptions};
use zenpie_e2e::{GuestVariant, PluginSpec, guest_wasm};
use zenpie_host::{Candidate, Slot, TrustLedger, digest_dir, scan_root};
use zenpie_x::sync::SyncManifest;

use crate::{init_bare_repo, read_bare_tree};

fn install_local_agent(home: &Path, id: &str) {
    let plugins_dir = home.join("data/plugins");
    fs::create_dir_all(&plugins_dir).expect("mkdir plugins");
    let mut spec = PluginSpec::new(id, Slot::Agent);
    spec.custom_entry_bytes = Some(guest_wasm(GuestVariant::Local).to_vec());
    spec.write_to_dir(&plugins_dir.join(id));
}

fn trust_local_agent(home: &Path, id: &str) {
    let scan = scan_root(&home.join("data/plugins"), &Default::default());
    let dir = scan
        .plugins
        .into_iter()
        .find(|p| p.manifest.id == id)
        .expect("local agent plugin installed");
    let sha256 = digest_dir(&dir.path, &dir.manifest).expect("digest");
    let candidate = Candidate {
        source: dir.manifest.repository.clone(),
        manifest: dir.manifest,
        sha256,
    };
    let ledger_path = home.join("data/agent-trust-ledger.toml");
    let mut ledger = fs::read_to_string(&ledger_path)
        .ok()
        .and_then(|s| TrustLedger::from_toml(&s).ok())
        .unwrap_or_default();
    ledger.confirm(&candidate);
    fs::write(&ledger_path, ledger.to_toml().expect("ledger toml")).expect("write agent ledger");
}

fn git_rev_count(bare: &Path, branch: &str) -> u64 {
    let out = Command::new("git")
        .args([
            "--git-dir",
            bare.to_str().expect("bare"),
            "rev-list",
            "--count",
            branch,
        ])
        .output()
        .expect("git rev-list");
    assert!(out.status.success());
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<u64>()
        .expect("count")
}

/// E2E-SYNC-008：全量一键如初恢复、受管信任防绕过、`LatestWins` 自动收敛与零变更幂等不提交。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_sync_008_full_restore_latest_wins_and_zero_commit_idempotency() {
    let tmp = tempfile::tempdir().expect("tmp");
    let bare = tmp.path().join("remote.git");
    let remote_url = init_bare_repo(&bare);

    let home_a = tmp.path().join("dev-a");
    let home_b = tmp.path().join("dev-b");

    // 预置本机 Agent 插件：B 仅信任 agent-claude，未信任 agent-untrusted
    install_local_agent(&home_a, "agent-claude");
    install_local_agent(&home_a, "agent-untrusted");
    install_local_agent(&home_b, "agent-claude");
    install_local_agent(&home_b, "agent-untrusted");
    trust_local_agent(&home_b, "agent-claude");

    // B 预置原生 ~/.claude/settings.json（验证同步 agent-sync-policies.json 时绝不静默改写）
    let b_native_claude = home_b.join(".claude/settings.json");
    fs::create_dir_all(b_native_claude.parent().expect("p")).expect("mkdir");
    let orig_native_claude = b"{\"untouched\":true}\n";
    fs::write(&b_native_claude, orig_native_claude).expect("write native claude");

    // A 准备 agent-active.json、agent-sync-policies.json 与扩展 desktop.json
    fs::create_dir_all(home_a.join("data")).expect("mkdir a data");
    fs::create_dir_all(home_a.join("config")).expect("mkdir a config");
    fs::write(
        home_a.join("data/agent-active.json"),
        serde_json::to_vec_pretty(&json!(["agent-claude", "agent-untrusted"])).expect("json"),
    )
    .expect("write a agent-active");
    fs::write(
        home_a.join("config/agent-sync-policies.json"),
        serde_json::to_vec_pretty(&json!({
            "schema_version": 1,
            "policies": {
                "agent-claude": {
                    "mode": "merge",
                    "sync_models": true,
                    "sync_mcp": true,
                    "sync_skills": true,
                    "sync_rules": true,
                    "default_model": "smart",
                    "reasoning_effort": "high"
                },
                "agent-codex": {
                    "mode": "private",
                    "sync_models": false
                }
            }
        }))
        .expect("json"),
    )
    .expect("write a agent-sync-policies");
    fs::write(
        home_a.join("config/desktop.json"),
        serde_json::to_vec_pretty(&json!({
            "theme": "dark",
            "theme_preset": "graphite_dark",
            "appearance_mode": "dark",
            "accent": "cobalt",
            "ui_font": "Inter",
            "mono_font": "JetBrains Mono",
            "text_scale": 1.1,
            "close_to_tray": false,
            "reduce_motion": true,
            "hide_accounts": true,
            "sidebar_collapsed": true,
            "last_page": "models",
            "last_scope": "local",
            "preferred_scope": "local",
            "window": {
                "x": 100.0,
                "y": 150.0,
                "width": 1680.0,
                "height": 960.0,
                "maximized": true
            }
        }))
        .expect("json"),
    )
    .expect("write a desktop");

    // B 预置默认外观与自有窗口坐标（导入后非窗口字段应恢复，窗口坐标必须保留）
    fs::create_dir_all(home_b.join("config")).expect("mkdir b config");
    fs::write(
        home_b.join("config/desktop.json"),
        serde_json::to_vec_pretty(&json!({
            "schema_version": 1,
            "theme_preset": "graphite_light",
            "appearance_mode": "light",
            "accent": "graphite",
            "text_scale": 1.0,
            "close_to_tray": true,
            "reduce_motion": false,
            "hide_accounts": false,
            "sidebar_collapsed": false,
            "last_page": "overview",
            "last_scope": "local",
            "window": {
                "x": 12.0,
                "y": 24.0,
                "width": 1024.0,
                "height": 700.0,
                "maximized": false
            }
        }))
        .expect("json"),
    )
    .expect("write b desktop");

    let daemon_a = Daemon::start(
        &home_a,
        &DaemonOptions {
            master_key: "55".repeat(32),
            ..DaemonOptions::default()
        },
    );
    let daemon_b = Daemon::start(
        &home_b,
        &DaemonOptions {
            master_key: "66".repeat(32),
            ..DaemonOptions::default()
        },
    );
    let admin_a = daemon_a.admin_client();
    let admin_b = daemon_b.admin_client();

    // 在 A 上配置一等 Router、ModelPolicy、WebSearchPolicy、ModelVisibility 与 KeyPool
    admin_a
        .add_pool_key(
            "provider-std",
            "openai",
            &AddPoolKeyRequest {
                label: "main".into(),
                secret: "sk-restore-test-0001".into(),
                weight: 1,
                priority: 0,
            },
        )
        .await
        .expect("add key");
    admin_a
        .put_router_config(&RouterConfigDto {
            routes: vec![RouterRouteDto {
                name: "smart".into(),
                strategy: "failover".into(),
                candidates: vec![RouterCandidateDto {
                    target: Some("provider".into()),
                    plugin: Some("provider-std".into()),
                    provider: Some("openai".into()),
                    model: "gpt-4o".into(),
                    ..RouterCandidateDto::default()
                }],
                ..RouterRouteDto::default()
            }],
            aliases: BTreeMap::from([("fast".into(), "smart".into())]),
            default_route: Some("smart".into()),
        })
        .await
        .expect("put router a");
    admin_a
        .put_model_policy(&ModelPolicyDto {
            global_max_context_tokens: Some(131_072),
            per_agent_max_context_tokens: BTreeMap::from([("claude".into(), 65_536)]),
            per_agent_reasoning_effort: BTreeMap::from([("claude".into(), "high".into())]),
        })
        .await
        .expect("put model policy a");
    admin_a
        .put_web_search_policy(&WebSearchPolicyDto {
            mode: WebSearchMode::Emulate,
            per_provider: BTreeMap::from([(
                "provider-std/openai".into(),
                WebSearchMode::NativeOnly,
            )]),
        })
        .await
        .expect("put ws policy a");
    admin_a
        .put_provider_models_selection(&UpdateProviderModelsSelectionRequest {
            plugin_id: "provider-std".into(),
            provider_id: "openai".into(),
            mode: "allowlist".into(),
            enabled: vec!["gpt-4o".into()],
            disabled: vec![],
        })
        .await
        .expect("put model visibility a");

    // 1) A 启用同步（默认 auto_sync=true, LatestWins）并推送
    let cfg_a = admin_a
        .put_sync_config(&SyncConfigDto {
            enabled: true,
            remote_url: remote_url.clone(),
            branch: "main".into(),
            device_name: "restore-a".into(),
            sync_secrets: true,
            generate_sync_key: true,
            sync_desktop_prefs: true,
            sync_agents_md: true,
            ..SyncConfigDto::default()
        })
        .await
        .expect("cfg a");
    assert!(cfg_a.config.auto_sync);
    assert_eq!(cfg_a.config.conflict_policy, SyncConflictPolicy::LatestWins);
    let phrase = cfg_a.generated_sync_key.expect("sync key phrase");

    let push_a = admin_a
        .sync_push(Some("full restore baseline"))
        .await
        .expect("push a");
    assert!(push_a.pushed);

    // 验证裸仓中包含所有新域文件且无窗口坐标
    let tree = read_bare_tree(&bare, "main");
    assert!(tree.contains_key("gateway/router.json"));
    assert!(tree.contains_key("gateway/policy.json"));
    assert!(tree.contains_key("gateway/providers.json"));
    assert!(tree.contains_key("gateway/plugins-desired.json"));
    assert!(tree.contains_key("local/agent-sync-policies.json"));
    assert!(tree.contains_key("local/desktop-prefs.json"));
    let bare_desktop = String::from_utf8_lossy(&tree["local/desktop-prefs.json"]);
    assert!(!bare_desktop.contains("1680") && !bare_desktop.contains("\"window\""));

    // 2) 设备 B 一键全量拉取恢复
    admin_b
        .put_sync_config(&SyncConfigDto {
            enabled: true,
            remote_url: remote_url.clone(),
            branch: "main".into(),
            device_name: "restore-b".into(),
            sync_secrets: true,
            sync_key_phrase: Some(phrase),
            sync_desktop_prefs: true,
            sync_agents_md: true,
            ..SyncConfigDto::default()
        })
        .await
        .expect("cfg b");
    let pull_b = admin_b.sync_pull(true).await.expect("pull b");
    assert!(pull_b.applied);
    assert!(pull_b.conflicts.is_empty());

    // 校验所有缺失域完整恢复
    let b_router = admin_b.router_config().await.expect("b router");
    assert_eq!(b_router.default_route.as_deref(), Some("smart"));
    assert_eq!(
        b_router.aliases.get("fast").map(String::as_str),
        Some("smart")
    );
    assert_eq!(b_router.routes.len(), 1);
    assert_eq!(b_router.routes[0].candidates[0].model, "gpt-4o");

    let b_policy = admin_b.model_policy().await.expect("b model policy");
    assert_eq!(b_policy.global_max_context_tokens, Some(131_072));
    assert_eq!(
        b_policy.per_agent_max_context_tokens.get("claude").copied(),
        Some(65_536)
    );
    assert_eq!(
        b_policy
            .per_agent_reasoning_effort
            .get("claude")
            .map(String::as_str),
        Some("high")
    );

    let b_ws = admin_b.web_search_policy().await.expect("b ws policy");
    assert_eq!(b_ws.mode, WebSearchMode::Emulate);
    assert_eq!(
        b_ws.per_provider.get("provider-std/openai").copied(),
        Some(WebSearchMode::NativeOnly)
    );

    let b_gateway_disk: Value =
        serde_json::from_str(&fs::read_to_string(home_b.join("data/gateway.json")).expect("b gw"))
            .expect("json");
    assert_eq!(
        b_gateway_disk["model_visibility"]["provider-std/openai"]["mode"],
        "allowlist"
    );
    assert_eq!(
        b_gateway_disk["model_visibility"]["provider-std/openai"]["enabled"][0],
        "gpt-4o"
    );

    // 校验 agent-active.json 绝不绕过 agent-trust-ledger.toml
    let b_agent_active: Vec<String> = serde_json::from_slice(
        &fs::read(home_b.join("data/agent-active.json")).expect("b agent-active"),
    )
    .expect("json");
    assert_eq!(b_agent_active, vec!["agent-claude".to_string()]);
    assert!(
        pull_b
            .pending_install_plugins
            .iter()
            .any(|p| p == "agent-untrusted"),
        "未受信任的 agent-untrusted 必须进入 pending_install_plugins，实际 {:?}",
        pull_b.pending_install_plugins
    );

    // 校验 agent-sync-policies.json 恢复且未静默篡改原生 ~/.claude/settings.json
    let b_policies: Value = serde_json::from_slice(
        &fs::read(home_b.join("config/agent-sync-policies.json")).expect("b policies"),
    )
    .expect("json");
    assert_eq!(b_policies["policies"]["agent-claude"]["mode"], "merge");
    assert!(
        pull_b.pending_sync_agents.iter().any(|a| a == "claude"),
        "导入 agent-sync-policies.json 应标记 pending_sync_agents，实际 {:?}",
        pull_b.pending_sync_agents
    );
    assert_eq!(
        fs::read(&b_native_claude).expect("read native claude"),
        orig_native_claude
    );

    // 校验扩展 desktop-prefs.json 恢复并严格保留 B 本机窗口坐标
    let b_desktop: Value =
        serde_json::from_slice(&fs::read(home_b.join("config/desktop.json")).expect("b desktop"))
            .expect("json");
    assert_eq!(b_desktop["theme_preset"], "graphite_dark");
    assert_eq!(b_desktop["appearance_mode"], "dark");
    assert_eq!(b_desktop["accent"], "cobalt");
    assert_eq!(b_desktop["ui_font"], "Inter");
    assert_eq!(b_desktop["mono_font"], "JetBrains Mono");
    assert_eq!(b_desktop["close_to_tray"], false);
    assert_eq!(b_desktop["reduce_motion"], true);
    assert_eq!(b_desktop["hide_accounts"], true);
    assert_eq!(b_desktop["last_page"], "models");
    assert_eq!(b_desktop["window"]["width"], 1024.0);
    assert_eq!(b_desktop["window"]["maximized"], false);

    // 3) 验证无变更时 pushed == false 且零新增 commit
    let commits_before = git_rev_count(&bare, "main");
    let noop_a = admin_a.sync_push(Some("noop a")).await.expect("noop a");
    let noop_b = admin_b.sync_push(Some("noop b")).await.expect("noop b");
    assert!(
        !noop_a.pushed,
        "noop_a pushed_files: {:?}",
        noop_a.pushed_files
    );
    assert!(
        !noop_b.pushed,
        "noop_b pushed_files: {:?}",
        noop_b.pushed_files
    );
    assert_eq!(git_rev_count(&bare, "main"), commits_before);

    // 4) 验证 LatestWins 自动收敛（先 A 后 B -> B 胜出；先 B 后 A -> A 胜出）以及未变文件时间戳不刷新
    let manifest_before: SyncManifest =
        serde_json::from_slice(&tree["manifest.json"]).expect("manifest before");
    let mcp_ts_before = manifest_before.file_updated_at["gateway/mcp.json"];

    // 先等跨秒后由 A 改 router 并推送
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    admin_a
        .put_router_config(&RouterConfigDto {
            routes: vec![],
            aliases: BTreeMap::new(),
            default_route: Some("route-from-a".into()),
        })
        .await
        .expect("a edit router");
    assert!(
        admin_a
            .sync_push(Some("a router"))
            .await
            .expect("push a2")
            .pushed
    );

    let tree_after_a = read_bare_tree(&bare, "main");
    let manifest_after_a: SyncManifest =
        serde_json::from_slice(&tree_after_a["manifest.json"]).expect("manifest after a");
    assert_eq!(
        manifest_after_a.file_updated_at["gateway/mcp.json"], mcp_ts_before,
        "未变文件 gateway/mcp.json 的 file_updated_at 绝不能随无关提交刷新"
    );
    assert!(
        manifest_after_a.file_updated_at["gateway/router.json"]
            > manifest_before.file_updated_at["gateway/router.json"]
    );

    // 再等跨秒后由 B 改同一 router 并推送：B 更新，LatestWins 自动保留 B 并覆盖远端
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    admin_b
        .put_router_config(&RouterConfigDto {
            routes: vec![],
            aliases: BTreeMap::new(),
            default_route: Some("route-from-b-newer".into()),
        })
        .await
        .expect("b edit router");
    let push_b_wins = admin_b
        .sync_push(Some("b newer"))
        .await
        .expect("push b wins");
    assert!(push_b_wins.pushed);
    assert!(push_b_wins.conflicts.is_empty());

    assert!(admin_a.sync_pull(true).await.expect("a pull b").applied);
    assert_eq!(
        admin_a
            .router_config()
            .await
            .expect("a converged")
            .default_route
            .as_deref(),
        Some("route-from-b-newer")
    );

    // 反向：B 先改 model_policy 并 fetch 记录本地时间戳，跨秒后 A 再改并推送，B pull 自动采纳更新的 A
    admin_b
        .put_model_policy(&ModelPolicyDto {
            global_max_context_tokens: Some(32_768),
            ..ModelPolicyDto::default()
        })
        .await
        .expect("b edit policy older");
    let _ = admin_b.sync_fetch().await.expect("b snapshot ts");

    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    admin_a
        .put_model_policy(&ModelPolicyDto {
            global_max_context_tokens: Some(262_144),
            ..ModelPolicyDto::default()
        })
        .await
        .expect("a edit policy newer");
    assert!(
        admin_a
            .sync_push(Some("a newer policy"))
            .await
            .expect("push a3")
            .pushed
    );

    let pull_b_a_wins = admin_b.sync_pull(true).await.expect("b pull a wins");
    assert!(pull_b_a_wins.applied);
    assert!(pull_b_a_wins.conflicts.is_empty());
    assert_eq!(
        admin_b
            .model_policy()
            .await
            .expect("b converged a")
            .global_max_context_tokens,
        Some(262_144)
    );

    assert!(daemon_a.stop());
    assert!(daemon_b.stop());
}

/// E2E-SYNC-009：远程服务器列表（`peers-template.json` + `local/desktop-nodes.json`）含 E2EE 密钥
/// （`peers/*/api_key` 与 `desktop_nodes/*/admin_key`）跨设备同步恢复，以及远程 Agent 规则/策略/技能接口端到端验证。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_sync_009_remote_servers_and_encrypted_keys_roundtrip() {
    let tmp = tempfile::tempdir().expect("tmp");
    let bare = tmp.path().join("remote.git");
    let remote_url = init_bare_repo(&bare);

    let home_a = tmp.path().join("dev-a");
    let home_b = tmp.path().join("dev-b");
    fs::create_dir_all(home_a.join("data")).expect("mkdir a data");
    fs::create_dir_all(home_b.join("data")).expect("mkdir b data");

    let master_a_hex = "77".repeat(32);
    let master_b_hex = "88".repeat(32);
    let master_a = [0x77u8; 32];
    let master_b = [0x88u8; 32];
    let sealed_admin_on_a = zenpie_x::crypto::seal_enc_v1(
        &master_a,
        "desktop_nodes/home-nas/admin_key",
        b"zp_adm_remote_nas_secret",
    )
    .expect("seal admin key a");
    fs::write(
        home_a.join("data/desktop-nodes.json"),
        serde_json::to_vec_pretty(&json!([
            {
                "id": "home-nas",
                "name": "家里 NAS",
                "zone": "intranet",
                "inference_url": "http://192.168.1.50:3625",
                "admin_url": "http://192.168.1.50:3626",
                "admin_key_storage": "system"
            }
        ]))
        .expect("nodes json"),
    )
    .expect("write a nodes");
    fs::write(
        home_a.join("data/desktop-nodes.keys.json"),
        serde_json::to_vec_pretty(&json!({
            "home-nas": sealed_admin_on_a
        }))
        .expect("keys json"),
    )
    .expect("write a keys");

    let daemon_a = Daemon::start(
        &home_a,
        &DaemonOptions {
            master_key: master_a_hex,
            ..DaemonOptions::default()
        },
    );
    let daemon_b = Daemon::start(
        &home_b,
        &DaemonOptions {
            master_key: master_b_hex,
            ..DaemonOptions::default()
        },
    );
    let admin_a = daemon_a.admin_client();
    let admin_b = daemon_b.admin_client();

    // 在 A 上注册联邦对等节点（含 api_key）
    admin_a
        .add_peer(&AddPeerRequest {
            id: "home-nas".into(),
            name: "家里 NAS".into(),
            zone: Some(NetworkZone::Intranet),
            env: Some("家里".into()),
            inference_url: "http://192.168.1.50:3625".into(),
            admin_url: Some("http://192.168.1.50:3626".into()),
            api_key: "zp_sk_peer_nas_secret".into(),
            proxy: None,
            extra_roots: Vec::new(),
            allow_insecure_http: true,
            enabled: true,
        })
        .await
        .expect("add peer a");

    let cfg_a = admin_a
        .put_sync_config(&SyncConfigDto {
            enabled: true,
            remote_url: remote_url.clone(),
            branch: "main".into(),
            device_name: "sync-a".into(),
            sync_secrets: true,
            sync_peers_template: true,
            generate_sync_key: true,
            ..SyncConfigDto::default()
        })
        .await
        .expect("cfg a");
    let phrase = cfg_a.generated_sync_key.expect("sync key phrase");
    assert!(
        admin_a
            .sync_push(Some("push nodes"))
            .await
            .expect("push a")
            .pushed
    );

    // 审计裸仓：绝不泄露明文 admin_key / api_key
    let tree = read_bare_tree(&bare, "main");
    assert!(tree.contains_key("gateway/peers-template.json"));
    assert!(tree.contains_key("local/desktop-nodes.json"));
    assert!(tree.contains_key("secrets/secrets.enc.json"));
    for (rel, bytes) in &tree {
        let text = String::from_utf8_lossy(bytes);
        assert!(
            !text.contains("zp_adm_remote_nas_secret") && !text.contains("zp_sk_peer_nas_secret"),
            "裸仓文件 {rel} 严禁泄露任何明文远程服务器密钥"
        );
    }

    // 设备 B 拉取恢复
    admin_b
        .put_sync_config(&SyncConfigDto {
            enabled: true,
            remote_url,
            branch: "main".into(),
            device_name: "sync-b".into(),
            sync_secrets: true,
            sync_peers_template: true,
            sync_key_phrase: Some(phrase),
            ..SyncConfigDto::default()
        })
        .await
        .expect("cfg b");
    let pull_b = admin_b.sync_pull(true).await.expect("pull b");
    assert!(pull_b.applied);

    // 校验 B 上 peers 与 api_key 恢复，且 desktop-nodes.json 与 desktop-nodes.keys.json 用 B 的 MasterKey 重封装落盘
    let b_peers = admin_b.peers().await.expect("b peers");
    assert!(b_peers.iter().any(|p| p.id == "home-nas"));
    let b_gw_disk = fs::read_to_string(home_b.join("data/gateway.json")).expect("b gw");
    assert!(b_gw_disk.contains("enc:v1:"));
    assert!(!b_gw_disk.contains("zp_sk_peer_nas_secret"));

    let b_nodes: Value =
        serde_json::from_slice(&fs::read(home_b.join("data/desktop-nodes.json")).expect("b nodes"))
            .expect("json");
    assert_eq!(b_nodes[0]["id"], "home-nas");
    assert!(b_nodes[0].get("admin_key").is_none());

    let b_keys: BTreeMap<String, String> = serde_json::from_slice(
        &fs::read(home_b.join("data/desktop-nodes.keys.json")).expect("b keys"),
    )
    .expect("keys map");
    let sealed_on_b = b_keys.get("home-nas").expect("home-nas key on B");
    assert!(sealed_on_b.starts_with("enc:v1:"));
    let decrypted_admin =
        zenpie_x::crypto::open_enc_v1(&master_b, "desktop_nodes/home-nas/admin_key", sealed_on_b)
            .expect("open with B master key");
    assert_eq!(decrypted_admin, b"zp_adm_remote_nas_secret");

    // 校验远程 Agent 规则 / 策略 / 技能库管理面接口端到端可用
    let rules = admin_b
        .put_agent_rules("# Global Remote Rules\r\n- Always verify.\r\n")
        .await
        .expect("put rules");
    assert_eq!(rules.content, "# Global Remote Rules\n- Always verify.\n");
    assert_eq!(
        admin_b.agent_rules().await.expect("get rules").content,
        "# Global Remote Rules\n- Always verify.\n"
    );

    let policies = AgentPoliciesDto {
        schema_version: 1,
        policies: BTreeMap::from([(
            "agent-claude".into(),
            AgentSyncPolicyDto {
                mode: "merge".into(),
                default_model: Some("smart".into()),
                ..AgentSyncPolicyDto::default()
            },
        )]),
    };
    let saved_pol = admin_b
        .put_agent_policies(&policies)
        .await
        .expect("put policies");
    assert_eq!(
        saved_pol,
        admin_b.agent_policies().await.expect("get policies")
    );

    let installed = admin_b
        .install_remote_skill(&InstallRemoteSkillRequest {
            id: "remote-helper".into(),
            name: Some("Remote Helper".into()),
            summary: Some("Helps remotely".into()),
            files: BTreeMap::from([("SKILL.md".into(), "# Helper\nRun checks.\n".into())]),
            targets: Targets::Global,
            load_mode: LoadMode::Dynamic,
        })
        .await
        .expect("install skill");
    assert_eq!(installed.skills.len(), 1);
    assert_eq!(installed.skills[0].id, "remote-helper");
    assert_eq!(installed.assignments.len(), 1);

    let reassigned = admin_b
        .put_remote_skill_assignments(vec![Assignment {
            id: "remote-helper".into(),
            label: "Remote Helper".into(),
            enabled: false,
            targets: Targets::Global,
            load_mode: LoadMode::Static,
        }])
        .await
        .expect("reassign");
    assert!(!reassigned.assignments[0].enabled);

    let after_del = admin_b
        .delete_remote_skill("remote-helper")
        .await
        .expect("delete skill");
    assert!(after_del.skills.is_empty());

    assert!(daemon_a.stop());
    assert!(daemon_b.stop());
}
