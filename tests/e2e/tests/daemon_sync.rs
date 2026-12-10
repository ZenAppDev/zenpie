//! Layer B/C（`daemon` + `sync`）：私有 Git 仓库跨设备配置与四维 Profile 安全同步端到端验收
//! （`docs/architecture/13-cross-device-sync.md` §9、`docs/architecture/06-e2e-testing.md` `E2E-ECO-002`）。
//!
//! 全部使用 `TempDir` 内 `git init --bare` 本地裸仓模拟私有远端 + 独立多台真实 `zenpie serve` 进程：
//! 100% 离线、零公网依赖、零共享状态。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;

use serde_json::{Value, json};
use zenpie_api::{
    AddPoolKeyRequest, MiddlewareBinding, MiddlewareErrorPolicy, NetworkZone, ObserverBinding,
    PipelineConfig, PipelineSurface, PluginState, SyncConfigDto, SyncResolutionChoice, ZoneProfile,
};
use zenpie_client::AdminClient;
use zenpie_e2e::daemon::{Daemon, DaemonOptions, TEST_ADMIN_KEY};
use zenpie_e2e::{GuestVariant, PluginSpec, guest_wasm};
use zenpie_host::{Activation, Slot};
use zenpie_x::sync::{
    GitRunner, PathContext, SecretsEnvelope, SyncKey, resolve_value_paths, sanitize_value_paths,
};

fn init_bare_repo(path: &Path) -> String {
    fs::create_dir_all(path).expect("mkdir bare");
    let out = Command::new("git")
        .args(["init", "--bare", path.to_str().expect("path")])
        .output()
        .expect("git init --bare");
    assert!(
        out.status.success(),
        "git init --bare 失败：{}",
        String::from_utf8_lossy(&out.stderr)
    );
    path.to_str().expect("bare str").to_string()
}

fn read_bare_tree(bare: &Path, branch: &str) -> BTreeMap<String, Vec<u8>> {
    let list_out = Command::new("git")
        .args([
            "--git-dir",
            bare.to_str().expect("bare"),
            "ls-tree",
            "-r",
            "-z",
            "--name-only",
            branch,
        ])
        .output()
        .expect("ls-tree");
    assert!(
        list_out.status.success(),
        "ls-tree 失败：{}",
        String::from_utf8_lossy(&list_out.stderr)
    );
    let mut map = BTreeMap::new();
    for raw in list_out.stdout.split(|&b| b == 0).filter(|s| !s.is_empty()) {
        let rel = String::from_utf8_lossy(raw).into_owned();
        let show = Command::new("git")
            .args([
                "--git-dir",
                bare.to_str().expect("bare"),
                "show",
                &format!("{branch}:{rel}"),
            ])
            .output()
            .expect("git show");
        assert!(show.status.success());
        map.insert(rel, show.stdout);
    }
    map
}

fn install_guest(home: &Path, id: &str, slot: Slot) {
    let plugins_dir = home.join("data/plugins");
    fs::create_dir_all(&plugins_dir).expect("mkdir plugins");
    let mut spec = PluginSpec::new(id, slot);
    spec.activation = Activation::Eager;
    spec.custom_entry_bytes = Some(guest_wasm(GuestVariant::Gateway).to_vec());
    spec.write_to_dir(&plugins_dir.join(id));
}

async fn activate_plugin(admin: &AdminClient, id: &str) {
    admin.enable(id).await.expect("enable");
    let sha = admin
        .plugins()
        .await
        .expect("plugins")
        .into_iter()
        .find(|p| p.id == id)
        .and_then(|p| p.sha256)
        .expect("sha256");
    admin.confirm(id, &sha).await.expect("confirm");
}

/// E2E-SYNC-001：双设备往返同步、硬排除清单验证、无明文/无二进制泄露，以及新插件停在 `PendingConfirmation`。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_sync_001_roundtrip_and_hard_exclusions() {
    let tmp = tempfile::tempdir().expect("tmp");
    let bare = tmp.path().join("remote.git");
    let remote_url = init_bare_repo(&bare);

    let home_a = tmp.path().join("dev-a");
    let home_b = tmp.path().join("dev-b");
    install_guest(&home_a, "sync-router", Slot::Router);
    install_guest(&home_a, "middleware-guard", Slot::Middleware);
    install_guest(&home_a, "observer-audit", Slot::Observer);
    // 设备 B 预放同款插件包但绝不提前写入 trust-ledger.toml
    install_guest(&home_b, "sync-router", Slot::Router);

    // 在设备 A 写入 Global Profile 与含窗口坐标的 desktop.json
    fs::create_dir_all(home_a.join("config/profiles")).expect("mkdir profiles");
    fs::write(
        home_a.join("config/profiles/global.json"),
        serde_json::to_vec_pretty(&json!({
            "name": "global",
            "agents": ["claude", "codex"],
            "default_model": "claude-sonnet"
        }))
        .expect("json"),
    )
    .expect("write global profile");
    fs::write(
        home_a.join("config/desktop.json"),
        serde_json::to_vec_pretty(&json!({
            "theme": "dark",
            "sidebar_collapsed": true,
            "window_bounds": {"x": 111, "y": 222, "width": 1440, "height": 900}
        }))
        .expect("json"),
    )
    .expect("write desktop prefs");

    let daemon_a = Daemon::start(
        &home_a,
        &DaemonOptions {
            master_key: "11".repeat(32),
            ..DaemonOptions::default()
        },
    );
    let daemon_b = Daemon::start(
        &home_b,
        &DaemonOptions {
            master_key: "22".repeat(32),
            ..DaemonOptions::default()
        },
    );
    let admin_a = daemon_a.admin_client();
    let admin_b = daemon_b.admin_client();

    let status_a = admin_a.status().await.expect("status a");
    let status_b = admin_b.status().await.expect("status b");
    assert_ne!(status_a.instance_id, status_b.instance_id);

    // 默认同步关闭（红线 1）
    assert!(!admin_a.sync_status().await.expect("sync status").enabled);

    // 设备 A 激活插件并配置路由、MCP 三维矩阵与安全域 Profile
    activate_plugin(&admin_a, "sync-router").await;
    admin_a
        .put_settings(
            "sync-router",
            "default",
            &json!({"routes": [{"name": "fast", "target": "local"}]}),
        )
        .await
        .expect("router settings");
    admin_a
        .put_settings(
            "mcp-hub",
            "default",
            &json!({"assignments": [{"id": "web_search", "mode": "static"}]}),
        )
        .await
        .expect("mcp settings");
    admin_a
        .add_zone_profile(&ZoneProfile {
            id: "corp-only".into(),
            label: "仅内网".into(),
            allowed_zones: vec![NetworkZone::Local, NetworkZone::Intranet],
            allowed_envs: vec!["公司".into()],
        })
        .await
        .expect("zone profile");
    admin_a
        .put_pipeline(&PipelineConfig {
            middlewares: vec![MiddlewareBinding {
                plugin_id: "middleware-guard".into(),
                enabled: true,
                surfaces: vec![PipelineSurface::Inference, PipelineSurface::Mcp],
                on_error: MiddlewareErrorPolicy::FailClosed,
                timeout_ms: 1500,
            }],
            observers: vec![ObserverBinding {
                plugin_id: "observer-audit".into(),
                enabled: true,
                events: vec!["request.completed".into(), "mcp.tool_called".into()],
                queue_capacity: 512,
                flush_interval_secs: 15,
                timeout_ms: 2500,
            }],
        })
        .await
        .expect("pipeline a");

    // 绑定裸仓并推送
    admin_a
        .put_sync_config(&SyncConfigDto {
            enabled: true,
            remote_url: remote_url.clone(),
            branch: "main".into(),
            device_name: "mac-a".into(),
            sync_secrets: false,
            sync_desktop_prefs: true,
            ..SyncConfigDto::default()
        })
        .await
        .expect("config a");
    let push_res = admin_a
        .sync_push(Some("initial push from A"))
        .await
        .expect("push a");
    assert!(push_res.pushed);
    assert!(push_res.conflicts.is_empty());

    // 审计裸仓内容：严禁包含硬排除敏感资产与窗口坐标
    let tree = read_bare_tree(&bare, "main");
    assert!(tree.contains_key("manifest.json"));
    assert!(tree.contains_key("gateway/router.json"));
    assert!(tree.contains_key("gateway/mcp.json"));
    assert!(tree.contains_key("gateway/pipeline.json"));
    assert!(tree.contains_key("gateway/plugins-desired.json"));
    assert!(tree.contains_key("local/profiles/global.json"));
    assert!(tree.contains_key("local/desktop-prefs.json"));
    assert!(
        !tree.keys().any(|k| k.starts_with("secrets/")),
        "默认 sync_secrets=false 时绝不创建 secrets/ 目录"
    );
    for (rel, bytes) in &tree {
        assert!(
            !rel.ends_with(".wasm")
                && !rel.contains("trust-ledger")
                && !rel.contains("master.key")
                && !rel.contains("instance.json"),
            "硬排除文件不得入仓：{rel}"
        );
        let text = String::from_utf8_lossy(bytes);
        assert!(
            !text.contains(&status_a.instance_id),
            "文件 {rel} 绝不得泄露本机 instance_id"
        );
        assert!(
            !text.contains(TEST_ADMIN_KEY),
            "文件 {rel} 绝不得泄露管理 Key"
        );
        assert!(
            !text.contains("window_bounds") && !text.contains("1440"),
            "文件 {rel} 绝不得同步窗口像素坐标"
        );
    }

    // 设备 B 绑定同一裸仓并拉取应用
    admin_b
        .put_sync_config(&SyncConfigDto {
            enabled: true,
            remote_url,
            branch: "main".into(),
            device_name: "linux-b".into(),
            sync_secrets: false,
            sync_desktop_prefs: true,
            ..SyncConfigDto::default()
        })
        .await
        .expect("config b");
    let pull_res = admin_b.sync_pull(true).await.expect("pull b");
    assert!(pull_res.applied);
    assert!(pull_res.conflicts.is_empty());

    // 验证设备 B 配置已一致同步，且 instance_id 保持各自独立
    let b_router = admin_b
        .settings("sync-router", "default")
        .await
        .expect("b router");
    assert_eq!(b_router["routes"][0]["name"], "fast");
    let b_mcp = admin_b.settings("mcp-hub", "default").await.expect("b mcp");
    assert_eq!(b_mcp["assignments"][0]["id"], "web_search");
    let b_profiles = admin_b.zone_profiles().await.expect("b profiles");
    assert!(b_profiles.iter().any(|z| z.id == "corp-only"));
    let b_pipeline = admin_b.pipeline().await.expect("b pipeline");
    assert_eq!(b_pipeline.middlewares.len(), 1);
    assert_eq!(b_pipeline.middlewares[0].plugin_id, "middleware-guard");
    assert_eq!(
        b_pipeline.middlewares[0].on_error,
        MiddlewareErrorPolicy::FailClosed
    );
    assert_eq!(b_pipeline.observers.len(), 1);
    assert_eq!(b_pipeline.observers[0].plugin_id, "observer-audit");
    assert_eq!(b_pipeline.observers[0].queue_capacity, 512);
    assert_eq!(
        admin_b.status().await.expect("b status 2").instance_id,
        status_b.instance_id,
        "设备 B 的 instance_id 绝不可被同步覆盖"
    );

    // 验证同步后的插件在设备 B 必须停在 PendingConfirmation，绝不跳过人工审批自动执行
    let b_plugins = admin_b.plugins().await.expect("b plugins");
    let b_router_plugin = b_plugins
        .iter()
        .find(|p| p.id == "sync-router")
        .expect("sync-router on B");
    assert!(
        matches!(
            b_router_plugin.state,
            PluginState::PendingConfirmation { .. }
        ),
        "设备 B 同步激活的新插件必须停在 PendingConfirmation，实际 {:?}",
        b_router_plugin.state
    );

    // 验证跨设备桌面偏好已落地且 Global Profile 已同步
    let b_desktop: Value = serde_json::from_str(
        &fs::read_to_string(home_b.join("config/desktop.json")).expect("b desktop"),
    )
    .expect("json");
    assert_eq!(b_desktop["theme"], "dark");
    assert!(b_desktop.get("window_bounds").is_none());

    assert!(daemon_a.stop());
    assert!(daemon_b.stop());
}

/// E2E-SYNC-002：可选 E2EE 凭据（`enc:sync:v1:`）、错误密钥/AAD 置换 fail-closed 与未变零 Diff。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_sync_002_e2ee_secrets_aad_fail_closed_and_zero_diff() {
    let tmp = tempfile::tempdir().expect("tmp");
    let bare = tmp.path().join("remote.git");
    let remote_url = init_bare_repo(&bare);

    let home_a = tmp.path().join("dev-a");
    let home_b = tmp.path().join("dev-b");
    let daemon_a = Daemon::start(
        &home_a,
        &DaemonOptions {
            master_key: "33".repeat(32),
            ..DaemonOptions::default()
        },
    );
    let daemon_b = Daemon::start(
        &home_b,
        &DaemonOptions {
            master_key: "44".repeat(32),
            ..DaemonOptions::default()
        },
    );
    let admin_a = daemon_a.admin_client();
    let admin_b = daemon_b.admin_client();

    admin_a
        .add_pool_key(
            "provider-std",
            "openai",
            &AddPoolKeyRequest {
                label: "primary".into(),
                secret: "sk-e2ee-secret-0001".into(),
                weight: 2,
                priority: 0,
            },
        )
        .await
        .expect("add key 1");
    admin_a
        .add_pool_key(
            "provider-std",
            "openai",
            &AddPoolKeyRequest {
                label: "backup".into(),
                secret: "sk-e2ee-secret-0002".into(),
                weight: 1,
                priority: 1,
            },
        )
        .await
        .expect("add key 2");

    // 1) 默认 sync_secrets=false：无 secrets/ 目录且裸仓零明文 Key
    admin_a
        .put_sync_config(&SyncConfigDto {
            enabled: true,
            remote_url: remote_url.clone(),
            branch: "main".into(),
            device_name: "a".into(),
            sync_secrets: false,
            ..SyncConfigDto::default()
        })
        .await
        .expect("cfg a off");
    admin_a.sync_push(Some("no secrets")).await.expect("push 1");
    let tree1 = read_bare_tree(&bare, "main");
    assert!(!tree1.contains_key("secrets/secrets.enc.json"));
    for bytes in tree1.values() {
        let s = String::from_utf8_lossy(bytes);
        assert!(!s.contains("sk-e2ee-secret-0001"));
    }

    // 2) 开启 sync_secrets=true 并生成独立 SyncKey 推送
    let updated = admin_a
        .put_sync_config(&SyncConfigDto {
            enabled: true,
            remote_url: remote_url.clone(),
            branch: "main".into(),
            device_name: "a".into(),
            sync_secrets: true,
            generate_sync_key: true,
            ..SyncConfigDto::default()
        })
        .await
        .expect("cfg a on");
    let phrase = updated
        .generated_sync_key
        .expect("应返回一次性 SyncKey 恢复口令");
    assert!(phrase.starts_with("zp-sync-v1-"));
    admin_a
        .sync_push(Some("with e2ee secrets"))
        .await
        .expect("push 2");

    let tree2 = read_bare_tree(&bare, "main");
    let sec_text =
        String::from_utf8(tree2["secrets/secrets.enc.json"].clone()).expect("utf8 secrets");
    assert!(sec_text.contains("enc:sync:v1:"));
    assert!(!sec_text.contains("sk-e2ee-secret-0001"));

    // 3) 仅改非敏感设置再推送一次，验证未变凭据产生 0 行 Git Diff
    admin_a
        .put_settings(
            "router-core",
            "default",
            &json!({"tag": "no-secret-change"}),
        )
        .await
        .expect("settings");
    let push3 = admin_a
        .sync_push(Some("change router only"))
        .await
        .expect("push 3");
    assert!(push3.pushed);
    let diff_out = Command::new("git")
        .args([
            "--git-dir",
            bare.to_str().expect("bare"),
            "diff",
            "--unified=0",
            "main~1",
            "main",
            "--",
            "secrets/secrets.enc.json",
        ])
        .output()
        .expect("git diff");
    assert!(diff_out.status.success());
    assert!(
        diff_out.stdout.is_empty(),
        "未变密钥连续两次推送必须对 secrets.enc.json 产生 0 行 Git Diff，实际：\n{}",
        String::from_utf8_lossy(&diff_out.stdout)
    );

    // 4) 设备 B 录入错误 SyncKey：严格 fail-closed 拒绝导入，保留本机既有凭据不被清空
    admin_b
        .add_pool_key(
            "provider-local",
            "keep",
            &AddPoolKeyRequest {
                label: "stay".into(),
                secret: "sk-local-keep-9999".into(),
                weight: 1,
                priority: 0,
            },
        )
        .await
        .expect("b local key");
    let wrong_phrase = SyncKey::generate().expect("wrong").to_recovery_phrase();
    admin_b
        .put_sync_config(&SyncConfigDto {
            enabled: true,
            remote_url: remote_url.clone(),
            branch: "main".into(),
            device_name: "b".into(),
            sync_secrets: true,
            sync_key_phrase: Some(wrong_phrase),
            ..SyncConfigDto::default()
        })
        .await
        .expect("cfg b wrong");
    assert!(
        admin_b.sync_pull(true).await.is_err(),
        "错误 SyncKey 必须 fail-closed 拒绝导入"
    );
    let b_pools_after_err = admin_b.keypools().await.expect("pools b err");
    assert!(
        b_pools_after_err
            .iter()
            .any(|p| p.plugin == "provider-local" && p.keys.len() == 1),
        "解密失败绝不可清空或覆盖本机既有凭据"
    );

    // 5) 设备 B 换入正确 SyncKey：解密成功并用设备 B 本机 MasterKey 封装为 enc:v1:
    admin_b
        .put_sync_config(&SyncConfigDto {
            enabled: true,
            remote_url: remote_url.clone(),
            branch: "main".into(),
            device_name: "b".into(),
            sync_secrets: true,
            sync_key_phrase: Some(phrase),
            ..SyncConfigDto::default()
        })
        .await
        .expect("cfg b ok");
    let pull_try = admin_b
        .sync_pull(true)
        .await
        .expect("pull b check conflict");
    if !pull_try.conflicts.is_empty() {
        for c in &pull_try.conflicts {
            admin_b
                .sync_resolve(&c.path, SyncResolutionChoice::AcceptRemote)
                .await
                .expect("resolve accept remote");
        }
        let pull_ok = admin_b
            .sync_pull(true)
            .await
            .expect("pull b ok after resolve");
        assert!(pull_ok.applied);
    } else {
        assert!(pull_try.applied);
    }
    let b_pools = admin_b.keypools().await.expect("pools b ok");
    let openai = b_pools
        .iter()
        .find(|p| p.plugin == "provider-std" && p.pool == "openai")
        .expect("openai pool on B");
    assert_eq!(openai.keys.len(), 2);
    assert_eq!(openai.keys[0].masked, "sk-e••••0001");
    let b_disk = fs::read_to_string(home_b.join("data/gateway.json")).expect("b gateway.json");
    assert!(b_disk.contains("enc:v1:"));
    assert!(!b_disk.contains("sk-e2ee-secret-0001"));
    assert!(!b_disk.contains("enc:sync:v1:"));

    // 6) 攻击者篡改/置换裸仓中两条密文的条目路径（AAD 不匹配），设备 B 拉取必须 fail-closed 拒绝
    let tamper_dir = tmp.path().join("tamper");
    let runner = GitRunner::new(tmp.path().join("tamper-hooks"), "direct").expect("runner");
    runner
        .ensure_worktree(&tamper_dir, &remote_url, "main")
        .expect("wt");
    let head = runner
        .fetch(&tamper_dir, "main")
        .expect("fetch")
        .expect("head");
    let mut tampered_tree = runner.read_tree(&tamper_dir, &head).expect("read");
    let mut env: SecretsEnvelope =
        serde_json::from_slice(&tampered_tree["secrets/secrets.enc.json"]).expect("env");
    let v1 = env.entries["keypools/provider-std/openai/key-1"].clone();
    let v2 = env.entries["keypools/provider-std/openai/key-2"].clone();
    env.entries
        .insert("keypools/provider-std/openai/key-1".into(), v2);
    env.entries
        .insert("keypools/provider-std/openai/key-2".into(), v1);
    tampered_tree.insert(
        "secrets/secrets.enc.json".into(),
        serde_json::to_vec_pretty(&env).expect("ser"),
    );
    runner
        .commit_and_push(
            &tamper_dir,
            "main",
            Some(&head),
            &tampered_tree,
            &[],
            "swap aad",
        )
        .expect("push tamper");
    assert!(
        admin_b.sync_pull(true).await.is_err(),
        "置换密文条目路径导致 AAD 不匹配必须 fail-closed 拦截"
    );

    assert!(daemon_a.stop());
    assert!(daemon_b.stop());
}

/// E2E-SYNC-003：跨 OS 路径解耦（Windows ↔ POSIX）与未映射裸绝对路径 fail-closed 拦截。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_sync_003_cross_os_path_decoupling_and_unmapped_rejection() {
    // 1) 跨 OS 路径双端清洗与还原验证
    let win_ctx = PathContext {
        home: r"C:\Users\Alice".into(),
        zenpie_home: r"C:\Users\Alice\.zenpie".into(),
        repo_root: Some(r"C:\Users\Alice\work\zenpie".into()),
        is_windows: true,
    };
    let mac_ctx = PathContext {
        home: "/Users/alice".into(),
        zenpie_home: "/Users/alice/.zenpie".into(),
        repo_root: Some("/Users/alice/code/zenpie".into()),
        is_windows: false,
    };
    let win_profile = json!({
        "repo_match": "github.com/ZenAppDev/zenpie",
        "project_path": r"\\?\C:\Users\Alice\work\zenpie",
        "workspace": r"C:\Users\Alice\work\zenpie\crates",
        "extra_roots": [r"C:\Users\Alice\.zenpie\certs\corp.pem"]
    });
    let logical = sanitize_value_paths(&win_profile, &win_ctx).expect("sanitize win");
    assert_eq!(logical["project_path"], "$REPO_ROOT");
    assert_eq!(logical["workspace"], "$REPO_ROOT/crates");
    assert_eq!(logical["extra_roots"][0], "$ZENPIE_HOME/certs/corp.pem");

    let on_mac = resolve_value_paths(&logical, &mac_ctx).expect("resolve mac");
    assert_eq!(on_mac["project_path"], "/Users/alice/code/zenpie");
    assert_eq!(on_mac["workspace"], "/Users/alice/code/zenpie/crates");
    assert_eq!(
        on_mac["extra_roots"][0],
        "/Users/alice/.zenpie/certs/corp.pem"
    );

    let back_win = resolve_value_paths(&logical, &win_ctx).expect("resolve win");
    assert_eq!(back_win["workspace"], r"C:\Users\Alice\work\zenpie\crates");

    // 2) 真实守护进程导出含未映射原始绝对路径的 Project Profile 时必须 fail-closed 拒绝
    let tmp = tempfile::tempdir().expect("tmp");
    let bare = tmp.path().join("remote.git");
    let remote_url = init_bare_repo(&bare);
    let home = tmp.path().join("dev-path");
    fs::create_dir_all(home.join("config/profiles/projects")).expect("mkdir");
    fs::write(
        home.join("config/profiles/projects/bad.json"),
        serde_json::to_vec_pretty(&json!({
            "repo_match": "github.com/example/bad",
            "project_path": "/Volumes/UnmappedExternalDrive/secret-repo"
        }))
        .expect("json"),
    )
    .expect("write bad profile");

    let daemon = Daemon::start(&home, &DaemonOptions::default());
    let admin = daemon.admin_client();
    admin
        .put_sync_config(&SyncConfigDto {
            enabled: true,
            remote_url,
            branch: "main".into(),
            device_name: "path-dev".into(),
            ..SyncConfigDto::default()
        })
        .await
        .expect("cfg");

    let err = admin
        .sync_push(Some("should fail"))
        .await
        .expect_err("未映射裸绝对路径必须 fail-closed 拦截");
    assert!(
        err.to_string().contains("unmapped_absolute_path") || err.to_string().contains("绝对路径"),
        "错误应清晰指明未映射绝对路径，实际：{err}"
    );
    assert!(daemon.stop());
}

/// E2E-SYNC-004：三方哈希漂移并发冲突暂停、逐项裁决收敛，以及不同文件并发修改自动无冲突合并。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_sync_004_three_way_conflict_pause_resolve_and_auto_merge() {
    let tmp = tempfile::tempdir().expect("tmp");
    let bare = tmp.path().join("remote.git");
    let remote_url = init_bare_repo(&bare);

    let home_a = tmp.path().join("dev-a");
    let home_b = tmp.path().join("dev-b");
    let daemon_a = Daemon::start(&home_a, &DaemonOptions::default());
    let daemon_b = Daemon::start(&home_b, &DaemonOptions::default());
    let admin_a = daemon_a.admin_client();
    let admin_b = daemon_b.admin_client();

    for (admin, name) in [(&admin_a, "dev-a"), (&admin_b, "dev-b")] {
        admin
            .put_sync_config(&SyncConfigDto {
                enabled: true,
                remote_url: remote_url.clone(),
                branch: "main".into(),
                device_name: name.into(),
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

/// E2E-SYNC-005：Git 钩子防 RCE 加固、原生 Agent `Plan-Only` 边界（不直接改 `~/.claude`/`~/.codex`）与 `zenpie sync` CLI。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_sync_005_git_hook_hardening_and_agent_plan_only_boundary() {
    let tmp = tempfile::tempdir().expect("tmp");
    let bare = tmp.path().join("remote.git");
    let remote_url = init_bare_repo(&bare);

    let home_a = tmp.path().join("dev-a");
    let home_b = tmp.path().join("dev-b");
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
    let admin_b = daemon_b.admin_client();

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
    let bare = tmp.path().join("remote.git");
    let remote_url = init_bare_repo(&bare);

    let home_a = tmp.path().join("dev-a");
    let home_b = tmp.path().join("dev-b");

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

    let tree = read_bare_tree(&bare, "main");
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
