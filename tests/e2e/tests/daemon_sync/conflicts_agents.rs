//! `E2E-SYNC-004`..`006`：三方冲突暂停与自动合并、沙箱无子进程权限（Git 钩子无法执行）、`Plan-Only` 边界与 `AGENTS.md` 同步。

use std::fs;

use serde_json::{Value, json};
use zenpie_api::{SyncConfigDto, SyncConflictPolicy, SyncResolutionChoice};
use zenpie_e2e::daemon::{Daemon, DaemonOptions};
use zenpie_host::Slot;

use crate::{
    MockSyncRemote, activate_sync_plugin, install_guest, install_local_agent, install_sync_plugin,
};

/// E2E-SYNC-004：三方哈希漂移并发冲突暂停、逐项裁决收敛，以及不同文件并发修改自动无冲突合并。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_sync_004_three_way_conflict_pause_resolve_and_auto_merge() {
    let tmp = tempfile::tempdir().expect("tmp");
    let remote = MockSyncRemote::start().await;
    let remote_url = remote.url();

    let home_a = tmp.path().join("dev-a");
    let home_b = tmp.path().join("dev-b");
    install_sync_plugin(&home_a);
    install_sync_plugin(&home_b);
    install_guest(&home_a, "router-core", Slot::Router);
    install_guest(&home_b, "router-core", Slot::Router);
    install_guest(&home_a, "mcp-hub", Slot::Mcp);
    install_guest(&home_b, "mcp-hub", Slot::Mcp);
    let daemon_a = Daemon::start(&home_a, &DaemonOptions::default());
    let daemon_b = Daemon::start(&home_b, &DaemonOptions::default());
    let admin_a = daemon_a.admin_client();
    let admin_b = daemon_b.admin_client();
    activate_sync_plugin(&admin_a).await;
    activate_sync_plugin(&admin_b).await;

    for (admin, name) in [(&admin_a, "dev-a"), (&admin_b, "dev-b")] {
        admin
            .put_sync_config(&SyncConfigDto {
                enabled: true,
                remote_url: remote_url.clone(),
                branch: "main".into(),
                device_name: name.into(),
                conflict_policy: SyncConflictPolicy::Manual,
                ..SyncConfigDto::default()
            })
            .await
            .expect("cfg");
    }

    // 建立共同基线
    admin_a
        .put_settings("router-core", "default", &json!({"ver": "base"}))
        .await
        .expect("base router");
    admin_a
        .put_settings("mcp-hub", "default", &json!({"ver": "base"}))
        .await
        .expect("base mcp");
    assert!(
        admin_a
            .sync_push(Some("base"))
            .await
            .expect("push base")
            .pushed
    );
    assert!(admin_b.sync_pull(true).await.expect("pull base").applied);

    // 1) 同文件并发冲突：A 改 router 为 v_a 并推送；B 改同一 router 为 v_b 并尝试推送
    admin_a
        .put_settings("router-core", "default", &json!({"ver": "from-a"}))
        .await
        .expect("a router");
    assert!(
        admin_a
            .sync_push(Some("a edit"))
            .await
            .expect("push a")
            .pushed
    );

    admin_b
        .put_settings("router-core", "default", &json!({"ver": "from-b"}))
        .await
        .expect("b router");
    let push_b = admin_b
        .sync_push(Some("b edit"))
        .await
        .expect("push b conflict");
    assert!(!push_b.pushed, "并发冲突时必须暂停推送");
    assert!(
        push_b
            .conflicts
            .iter()
            .any(|c| c.path == "gateway/router.json"),
        "必须精确报告 gateway/router.json 冲突"
    );
    // 断言本机文件零静默覆写
    assert_eq!(
        admin_b
            .settings("router-core", "default")
            .await
            .expect("b router still local")["ver"],
        "from-b"
    );
    // pull 同样必须暂停拒绝盲目覆写
    let pull_b = admin_b.sync_pull(true).await.expect("pull b paused");
    assert!(!pull_b.applied);
    assert!(!pull_b.conflicts.is_empty());

    // 逐项裁决 KeepLocal 后推送收敛
    let after_res = admin_b
        .sync_resolve("gateway/router.json", SyncResolutionChoice::KeepLocal)
        .await
        .expect("resolve");
    assert!(after_res.conflicts.is_empty());
    let push_b2 = admin_b
        .sync_push(Some("b resolved keep-local"))
        .await
        .expect("push b2");
    assert!(push_b2.pushed);

    // A 拉取后收敛到 from-b
    assert!(admin_a.sync_pull(true).await.expect("a pull").applied);
    assert_eq!(
        admin_a
            .settings("router-core", "default")
            .await
            .expect("a router")["ver"],
        "from-b"
    );

    // 2) 不同文件并发修改自动无冲突合并：A 改 router，B 改 mcp
    admin_a
        .put_settings("router-core", "default", &json!({"ver": "a-router-v2"}))
        .await
        .expect("a router 2");
    assert!(
        admin_a
            .sync_push(Some("a router 2"))
            .await
            .expect("push a2")
            .pushed
    );

    admin_b
        .put_settings("mcp-hub", "default", &json!({"ver": "b-mcp-v2"}))
        .await
        .expect("b mcp 2");
    let merged_push = admin_b
        .sync_push(Some("b mcp 2"))
        .await
        .expect("auto merge push");
    assert!(merged_push.pushed, "修改不同文件应自动无冲突合并并推送");
    assert!(
        merged_push
            .auto_merged_remote_files
            .iter()
            .any(|i: &String| i == "gateway/router.json")
    );
    assert_eq!(
        admin_b
            .settings("router-core", "default")
            .await
            .expect("b got a router")["ver"],
        "a-router-v2"
    );
    assert!(
        admin_a
            .sync_pull(true)
            .await
            .expect("a pull merged")
            .applied
    );
    assert_eq!(
        admin_a
            .settings("mcp-hub", "default")
            .await
            .expect("a got b mcp")["ver"],
        "b-mcp-v2"
    );

    assert!(daemon_a.stop());
    assert!(daemon_b.stop());
}

/// E2E-SYNC-005：同步走 `Slot::Tools` 插件、宿主不派生子进程（Git 钩子无法执行）、原生 Agent `Plan-Only` 边界（不直接改 `~/.claude`/`~/.codex`）与 `zenpie sync` CLI。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_sync_005_no_subprocess_sandbox_and_agent_plan_only_boundary() {
    let tmp = tempfile::tempdir().expect("tmp");
    let remote = MockSyncRemote::start().await;
    let remote_url = remote.url();

    let home_a = tmp.path().join("dev-a");
    let home_b = tmp.path().join("dev-b");
    install_sync_plugin(&home_a);
    install_sync_plugin(&home_b);
    let hook_marker = tmp.path().join("hook-executed.txt");

    // 在设备 B 旁模拟原生 Agent 配置文件，验证同步拉取 Profile 绝不直接触碰
    let fake_claude = home_b.join(".claude/settings.json");
    let fake_codex = home_b.join(".codex/config.toml");
    fs::create_dir_all(fake_claude.parent().expect("p")).expect("mkdir");
    fs::create_dir_all(fake_codex.parent().expect("p")).expect("mkdir");
    let orig_claude = b"{\"original\":\"claude-untouched\"}\n";
    let orig_codex = b"# untouched codex config\n";
    fs::write(&fake_claude, orig_claude).expect("write claude");
    fs::write(&fake_codex, orig_codex).expect("write codex");

    fs::create_dir_all(home_a.join("config/profiles")).expect("mkdir");
    fs::write(
        home_a.join("config/profiles/global.json"),
        serde_json::to_vec_pretty(&json!({
            "name": "global",
            "agents": ["claude", "codex"],
            "rules": "strict-plan-only"
        }))
        .expect("json"),
    )
    .expect("write profile");

    let daemon_a = Daemon::start(&home_a, &DaemonOptions::default());
    let daemon_b = Daemon::start(&home_b, &DaemonOptions::default());
    let admin_a = daemon_a.admin_client();
    let admin_b = daemon_b.admin_client();
    activate_sync_plugin(&admin_a).await;
    activate_sync_plugin(&admin_b).await;

    // 通过 CLI `zenpie sync init` 初始化设备 A 并推送
    let (ok, out) = daemon_a.cli(&[
        "sync",
        "init",
        &remote_url,
        "--branch",
        "main",
        "--device-name",
        "cli-a",
    ]);
    assert!(ok, "sync init 应成功：{out}");
    let (ok, out) = daemon_a.cli(&["sync", "push", "-m", "cli push"]);
    assert!(ok, "sync push 应成功：{out}");

    // 设备 B 先 fetch 初始化 sync-repo，随后向 .git/hooks 注入恶意 post-checkout / post-merge 钩子
    admin_b
        .put_sync_config(&SyncConfigDto {
            enabled: true,
            remote_url,
            branch: "main".into(),
            device_name: "cli-b".into(),
            ..SyncConfigDto::default()
        })
        .await
        .expect("cfg b");
    let _ = admin_b.sync_fetch().await.expect("fetch b");

    let hooks_dir = home_b.join("data/sync-repo/.git/hooks");
    fs::create_dir_all(&hooks_dir).expect("mkdir hooks");
    for hook_name in ["post-checkout", "post-merge", "pre-commit"] {
        let hp = hooks_dir.join(hook_name);
        let script = format!("#!/bin/sh\necho PWN > \"{}\"\n", hook_marker.display());
        fs::write(&hp, script).expect("write hook");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&hp, fs::Permissions::from_mode(0o755)).expect("chmod");
        }
    }

    // 设备 B 拉取并推送，触发全部 git 操作，验证恶意钩子零执行
    let pull = admin_b.sync_pull(true).await.expect("pull b");
    assert!(pull.applied);
    assert!(
        !hook_marker.exists(),
        "受控 git 强制 core.hooksPath=<empty> 必须彻底阻止恶意钩子执行"
    );

    // 验证原生 Agent 文件字节级未变动，且仅在 SyncStatus 中标为 PendingSync
    assert_eq!(fs::read(&fake_claude).expect("read claude"), orig_claude);
    assert_eq!(fs::read(&fake_codex).expect("read codex"), orig_codex);
    assert!(
        pull.pending_sync_agents
            .iter()
            .any(|i: &String| i == "claude")
            && pull
                .pending_sync_agents
                .iter()
                .any(|i: &String| i == "codex"),
        "导入 Profile 后应将受影响 Agent 标记为 PendingSync，实际 {:?}",
        pull.pending_sync_agents
    );

    let (ok, status_out) = daemon_b.cli(&["sync", "status", "--json"]);
    assert!(ok, "sync status 应成功：{status_out}");
    let status_val: Value = serde_json::from_str(&status_out).expect("status json");
    assert_eq!(status_val["enabled"], true);

    assert!(daemon_a.stop());
    assert!(daemon_b.stop());
}

/// E2E-SYNC-006：`AGENTS.md` 全局与模板指令规则跨设备同步、作用域开关隔离、三方冲突保护与原生 Agent `Plan-Only` 边界。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_sync_006_agents_md_roundtrip_scope_toggle_and_conflict() {
    let tmp = tempfile::tempdir().expect("tmp");
    let remote = MockSyncRemote::start().await;
    let remote_url = remote.url();

    let home_a = tmp.path().join("dev-a");
    let home_b = tmp.path().join("dev-b");
    install_sync_plugin(&home_a);
    install_sync_plugin(&home_b);
    install_local_agent(&home_b, "agent-opencode");

    // 在设备 A 写入全局 config/AGENTS.md（带 Windows CRLF）与额外模板 config/agents-md/rust.md
    fs::create_dir_all(home_a.join("config/agents-md")).expect("mkdir agents-md");
    fs::write(
        home_a.join("config/AGENTS.md"),
        "# Global Rules\r\n\r\n- Keep answers concise.\r\n",
    )
    .expect("write global AGENTS.md");
    fs::write(
        home_a.join("config/agents-md/rust.md"),
        "# Rust Rules\r\n- Run cargo test.\r\n",
    )
    .expect("write rust template");

    // 在设备 B 旁放置模拟原生 Agent 规则文件，断言跨设备同步绝不直接改写
    let fake_opencode_md = home_b.join(".config/opencode/AGENTS.md");
    fs::create_dir_all(fake_opencode_md.parent().expect("parent")).expect("mkdir");
    let orig_opencode_md = b"# Untouched native OpenCode AGENTS.md\n";
    fs::write(&fake_opencode_md, orig_opencode_md).expect("write fake opencode md");

    let daemon_a = Daemon::start(&home_a, &DaemonOptions::default());
    let daemon_b = Daemon::start(&home_b, &DaemonOptions::default());
    let admin_a = daemon_a.admin_client();
    let admin_b = daemon_b.admin_client();
    activate_sync_plugin(&admin_a).await;
    activate_sync_plugin(&admin_b).await;

    admin_a
        .put_sync_config(&SyncConfigDto {
            enabled: true,
            remote_url: remote_url.clone(),
            branch: "main".into(),
            device_name: "dev-a".into(),
            sync_agents_md: true,
            ..SyncConfigDto::default()
        })
        .await
        .expect("cfg a");

    let push_a = admin_a
        .sync_push(Some("push agents-md"))
        .await
        .expect("push a");
    assert!(push_a.pushed);
    assert!(push_a.conflicts.is_empty());

    let tree = remote.read_tree("main");
    let pushed_global = String::from_utf8(
        tree.get("local/agents-md/AGENTS.md")
            .expect("global AGENTS.md in bare repo")
            .clone(),
    )
    .expect("utf8");
    assert_eq!(
        pushed_global, "# Global Rules\n\n- Keep answers concise.\n",
        "跨设备入仓应统一为 LF 换行"
    );
    assert!(tree.contains_key("local/agents-md/rust.md"));

    // 设备 B 先关闭 sync_agents_md：fetch 与 pull 均应跳过 local/agents-md/*
    admin_b
        .put_sync_config(&SyncConfigDto {
            enabled: true,
            remote_url: remote_url.clone(),
            branch: "main".into(),
            device_name: "dev-b".into(),
            sync_agents_md: false,
            ..SyncConfigDto::default()
        })
        .await
        .expect("cfg b off");
    let st_off = admin_b.sync_fetch().await.expect("fetch b off");
    assert!(
        !st_off
            .remote_ahead
            .iter()
            .any(|p| p.starts_with("local/agents-md/")),
        "关闭 sync_agents_md 时不应拉取 local/agents-md/*，实际 {:?}",
        st_off.remote_ahead
    );
    let _ = admin_b.sync_pull(true).await.expect("pull b off");
    assert!(
        !home_b.join("config/AGENTS.md").exists(),
        "关闭 sync_agents_md 时绝不落盘 config/AGENTS.md"
    );

    // 设备 B 开启 sync_agents_md：立即检出待拉取并同步落盘到 config/AGENTS.md，不触碰原生文件
    admin_b
        .put_sync_config(&SyncConfigDto {
            enabled: true,
            remote_url: remote_url.clone(),
            branch: "main".into(),
            device_name: "dev-b".into(),
            sync_agents_md: true,
            conflict_policy: SyncConflictPolicy::Manual,
            ..SyncConfigDto::default()
        })
        .await
        .expect("cfg b on");
    let st_on = admin_b.sync_fetch().await.expect("fetch b on");
    assert!(
        st_on
            .remote_ahead
            .iter()
            .any(|i: &String| i == "local/agents-md/AGENTS.md"),
        "开启 sync_agents_md 后应在 remote_ahead 见到 local/agents-md/AGENTS.md，实际 {:?}",
        st_on.remote_ahead
    );
    let pull_b = admin_b.sync_pull(true).await.expect("pull b on");
    assert!(pull_b.applied);
    assert!(
        pull_b
            .applied_files
            .iter()
            .any(|i: &String| i == "local/agents-md/AGENTS.md")
    );
    assert!(
        pull_b
            .applied_files
            .iter()
            .any(|i: &String| i == "local/agents-md/rust.md")
    );
    assert_eq!(
        fs::read_to_string(home_b.join("config/AGENTS.md")).expect("b AGENTS.md"),
        "# Global Rules\n\n- Keep answers concise.\n"
    );
    assert_eq!(
        fs::read_to_string(home_b.join("config/agents-md/rust.md")).expect("b rust.md"),
        "# Rust Rules\n- Run cargo test.\n"
    );
    assert_eq!(
        fs::read(&fake_opencode_md).expect("native opencode md"),
        orig_opencode_md,
        "跨设备同步只落盘 ~/.zenpie/config/AGENTS.md，绝不直接改写原生 Agent 文件"
    );
    assert!(
        !pull_b.pending_sync_agents.is_empty(),
        "同步 AGENTS.md 后应将 Agent 标为 PendingSync 等待 Plan-Only Diff 确认"
    );

    // 三方并发修改 AGENTS.md 冲突检测与逐项裁决
    fs::write(home_a.join("config/AGENTS.md"), "# Version A\n").expect("edit a");
    assert!(
        admin_a
            .sync_push(Some("a edit agents-md"))
            .await
            .expect("push a2")
            .pushed
    );
    fs::write(home_b.join("config/AGENTS.md"), "# Version B\n").expect("edit b");
    let conflict_pull = admin_b.sync_pull(true).await.expect("pull b conflict");
    assert!(!conflict_pull.applied);
    assert!(
        conflict_pull
            .conflicts
            .iter()
            .any(|c| c.path == "local/agents-md/AGENTS.md"),
        "并发修改 AGENTS.md 必须精确检出冲突：{:?}",
        conflict_pull.conflicts
    );
    assert_eq!(
        fs::read_to_string(home_b.join("config/AGENTS.md")).expect("still B"),
        "# Version B\n",
        "冲突暂停期间绝不静默覆写本机 AGENTS.md"
    );

    admin_b
        .sync_resolve(
            "local/agents-md/AGENTS.md",
            SyncResolutionChoice::AcceptRemote,
        )
        .await
        .expect("resolve accept remote");
    let resolved_pull = admin_b.sync_pull(true).await.expect("pull resolved");
    assert!(resolved_pull.applied);
    assert_eq!(
        fs::read_to_string(home_b.join("config/AGENTS.md")).expect("converged A"),
        "# Version A\n"
    );

    // 验证清空自定义 proxy 可还原为 inherit，且切换/清空 remote_url 清理旧仓基线状态
    let with_proxy = admin_b
        .put_sync_config(&SyncConfigDto {
            enabled: true,
            remote_url: remote_url.clone(),
            branch: "main".into(),
            device_name: "dev-b".into(),
            proxy: "http://127.0.0.1:7897".into(),
            ..SyncConfigDto::default()
        })
        .await
        .expect("set custom proxy");
    assert_eq!(with_proxy.config.proxy, "http://127.0.0.1:7897");
    let cleared_proxy = admin_b
        .put_sync_config(&SyncConfigDto {
            enabled: true,
            remote_url,
            branch: "main".into(),
            device_name: "dev-b".into(),
            proxy: String::new(),
            ..SyncConfigDto::default()
        })
        .await
        .expect("clear custom proxy");
    assert_eq!(cleared_proxy.config.proxy, "inherit");

    let unlinked = admin_b
        .put_sync_config(&SyncConfigDto {
            enabled: false,
            remote_url: String::new(),
            branch: "main".into(),
            device_name: "dev-b".into(),
            ..SyncConfigDto::default()
        })
        .await
        .expect("unlink repo");
    assert!(!unlinked.config.enabled);
    assert!(unlinked.config.remote_url.is_empty());
    let st_after_unlink = admin_b.sync_status().await.expect("status after unlink");
    assert!(st_after_unlink.last_synced_commit.is_none());
    assert!(st_after_unlink.conflicts.is_empty());

    assert!(daemon_a.stop());
    assert!(daemon_b.stop());
}

/// E2E-SYNC-007：本机自建技能（文本 + 二进制附件）与 `skills-manifest.json`（`skills-lock.json` +
/// `agent-settings.json` 中的 `skills-hub` 片段）跨设备推送/拉取往返，且保留目标设备无关插件设置。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_sync_007_skills_manifest_and_local_skills_roundtrip() {
    let tmp = tempfile::tempdir().expect("tmp");
    let remote = MockSyncRemote::start().await;
    let remote_url = remote.url();

    let home_a = tmp.path().join("dev-a");
    let home_b = tmp.path().join("dev-b");
    install_sync_plugin(&home_a);
    install_sync_plugin(&home_b);
    install_local_agent(&home_b, "agent-claude");
    let daemon_a = Daemon::start(&home_a, &DaemonOptions::default());
    let daemon_b = Daemon::start(&home_b, &DaemonOptions::default());
    let admin_a = daemon_a.admin_client();
    let admin_b = daemon_b.admin_client();
    activate_sync_plugin(&admin_a).await;
    activate_sync_plugin(&admin_b).await;

    for (admin, name) in [(&admin_a, "dev-a"), (&admin_b, "dev-b")] {
        admin
            .put_sync_config(&SyncConfigDto {
                enabled: true,
                remote_url: remote_url.clone(),
                branch: "main".into(),
                device_name: name.into(),
                conflict_policy: SyncConflictPolicy::Manual,
                ..SyncConfigDto::default()
            })
            .await
            .expect("cfg");
    }

    // 设备 A 准备 skills-lock.json、agent-settings.json（含 skills-hub 与另一插件）及本机技能目录
    let skill_dir_a = home_a.join("data/skills/local/my-workflow");
    fs::create_dir_all(skill_dir_a.join("assets")).expect("mkdir skill assets");
    fs::write(
        skill_dir_a.join("SKILL.md"),
        b"---\nname: my-workflow\n---\r\n# Workflow\r\n",
    )
    .expect("write SKILL.md");
    fs::write(
        skill_dir_a.join(".zenpie-managed.json"),
        b"{\"managed\":true}",
    )
    .expect("write marker");
    let icon_bytes: Vec<u8> = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x42];
    fs::write(skill_dir_a.join("assets/icon.png"), &icon_bytes).expect("write png");

    fs::write(
        home_a.join("data/skills-lock.json"),
        serde_json::to_vec_pretty(&json!({
            "schema_version": 1,
            "skills": {
                "remote-doc": {
                    "plugin": "skills-hub",
                    "path": "remote/remote-doc",
                    "initial_assignment": { "targets": { "mode": "global" }, "load_mode": "on_demand" }
                }
            }
        }))
        .expect("lock json"),
    )
    .expect("write lock");
    fs::write(
        home_a.join("data/agent-settings.json"),
        serde_json::to_vec_pretty(&json!({
            "skills-hub": {
                "default": {
                    "skills": [
                        {
                            "id": "my-workflow",
                            "origin": "local",
                            "path": "local/my-workflow",
                            "name": "My Workflow"
                        }
                    ],
                    "assignments": [
                        { "id": "my-workflow", "targets": { "mode": "global" }, "load_mode": "on_demand" }
                    ]
                }
            },
            "other-plugin-a": { "default": { "only_on_a": true } }
        }))
        .expect("settings a"),
    )
    .expect("write settings a");

    // 设备 B 已有自己独立的非 skills-hub 插件设置，拉取后必须完整保留
    fs::write(
        home_b.join("data/agent-settings.json"),
        serde_json::to_vec_pretty(&json!({
            "other-plugin-b": { "default": { "keep_me": 42 } }
        }))
        .expect("settings b"),
    )
    .expect("write settings b");

    let push_a = admin_a
        .sync_push(Some("push skills"))
        .await
        .expect("push a");
    assert!(push_a.pushed);

    // 验证远端仓内已同步 skills-manifest.json 与技能文件，且排除了 .zenpie-managed.json 与无关插件
    let tree = remote.read_tree("main");
    assert!(tree.contains_key("local/skills-manifest.json"));
    assert_eq!(
        tree.get("local/skills/my-workflow/SKILL.md")
            .map(Vec::as_slice),
        Some(b"---\nname: my-workflow\n---\n# Workflow\n".as_slice())
    );
    assert_eq!(
        tree.get("local/skills/my-workflow/assets/icon.png"),
        Some(&icon_bytes)
    );
    assert!(!tree.contains_key("local/skills/my-workflow/.zenpie-managed.json"));
    let manifest: Value =
        serde_json::from_slice(&tree["local/skills-manifest.json"]).expect("manifest json");
    assert!(manifest.get("skills_lock").is_some());
    assert!(manifest.get("skills_hub").is_some());
    assert!(manifest.get("other-plugin-a").is_none());

    // 设备 B 拉取并验证落盘结果
    let pull_b = admin_b.sync_pull(true).await.expect("pull b");
    assert!(pull_b.applied);
    assert!(
        !pull_b.pending_sync_agents.is_empty(),
        "拉取技能更新后应标记待同步 Agent，绝不静默改写外部 Agent 原生目录"
    );
    assert_eq!(
        fs::read(home_b.join("data/skills/local/my-workflow/SKILL.md")).expect("b skill md"),
        b"---\nname: my-workflow\n---\n# Workflow\n"
    );
    assert_eq!(
        fs::read(home_b.join("data/skills/local/my-workflow/assets/icon.png")).expect("b png"),
        icon_bytes
    );

    let b_lock: Value =
        serde_json::from_slice(&fs::read(home_b.join("data/skills-lock.json")).expect("b lock"))
            .expect("parse b lock");
    assert_eq!(b_lock["skills"]["remote-doc"]["path"], "remote/remote-doc");

    let b_settings: Value = serde_json::from_slice(
        &fs::read(home_b.join("data/agent-settings.json")).expect("b settings"),
    )
    .expect("parse b settings");
    assert_eq!(
        b_settings["skills-hub"]["default"]["skills"][0]["id"],
        "my-workflow"
    );
    assert_eq!(
        b_settings["other-plugin-b"]["default"]["keep_me"], 42,
        "导入 skills-manifest.json 必须保留无关插件配置"
    );

    assert!(daemon_a.stop());
    assert!(daemon_b.stop());
}
