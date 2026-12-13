//! Layer B（`daemon`）：社区多源零特权、独立单插件仓库（无 `registry.json`）直装、
//! 同独占槽位原子切换与 `pin` 版本锁（用例 `E2E-DISCOVERY-003`，测试规则见 docs/architecture/05-e2e-testing.md 的「写测试的规则」一节）。

#![forbid(unsafe_code)]

use serde_json::{Value, json};
use zenpie_api::PluginState;
use zenpie_core::config::GatewayConfig;
use zenpie_e2e::daemon::{Daemon, DaemonOptions};
use zenpie_e2e::netfakes::test_ca_path;
use zenpie_e2e::upstream::{Reply, Upstream};
use zenpie_e2e::{GuestVariant, PluginSpec, guest_wasm};
use zenpie_host::Slot;

fn router_spec(id: &str, version: &str, repository: &str) -> PluginSpec {
    PluginSpec::new(id, Slot::Router)
        .version(version)
        .repository_and_source(repository, repository)
        .entry_bytes(guest_wasm(GuestVariant::Gateway).to_vec())
}

fn cli_raw(d: &Daemon, args: &[&str]) -> (bool, String) {
    tokio::task::block_in_place(|| d.cli(args))
}

fn cli_json(d: &Daemon, args: &[&str]) -> Value {
    tokio::task::block_in_place(|| d.cli_json(args))
}

/// E2E-DISCOVERY-003：
/// 1. 社区多插件源与官方源零特权差异安装第一个 `router` 插件；
/// 2. 独立社区单插件仓库（无 `registry.json`）经 GitHub Release API + `.zenpie-plugin` + `.sha256` 直装第二个 `router` 插件；
/// 3. `activate-exclusive` 与 `zenpie plugins switch` 原子切换独占槽位，旧占据者自动停用、新占据者激活；
/// 4. `pin` 版本锁阻止该插件被更新。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_discovery_003_community_repo_and_exclusive_slot_switch() {
    let up = Upstream::start_tls().await;
    let base = up.base_url();

    // 1. 社区多插件源（提供 community-router v1.0.0 与后续 v2.0.0）
    let comm_repo_path = "/community-org/zenpie-community";
    let comm_repo_url = format!("{base}{comm_repo_path}");
    let spec_a_v1 = router_spec("community-router", "1.0.0", &comm_repo_url);
    let tmp_a1 = tempfile::tempdir().expect("a1");
    spec_a_v1.write_to_dir(&tmp_a1.path().join("community-router"));
    let (bytes_a1, sha_a1) =
        zenpie_host::package::pack(&tmp_a1.path().join("community-router")).expect("pack a1");
    let dl_a1 = format!(
        "{comm_repo_path}/releases/download/community-router-v1.0.0/community-router-1.0.0.zenpie-plugin"
    );
    up.always("GET", &dl_a1, Reply::bytes(200, bytes_a1));

    let index_entries = std::sync::Arc::new(std::sync::Mutex::new(vec![json!({
        "id": "community-router",
        "name": "Community Router",
        "description": "Community multi-plugin registry router",
        "path": "core/community-router",
        "version": "1.0.0",
        "tag": "community-router-v1.0.0",
        "abi_version": zenpie_host::ABI_VERSION,
        "kind": "wasm",
        "targets": ["*"],
        "slots": [{"slot": "router", "cardinality": "exclusive"}],
        "download_url": format!("{base}{dl_a1}"),
        "sha256": sha_a1,
        "published_at": "2026-01-01T00:00:00Z",
        "summary": "v1.0.0",
    })]));
    let entries_ref = std::sync::Arc::clone(&index_entries);
    let comm_repo_for_idx = comm_repo_url.clone();
    up.handler(
        "GET",
        &format!("{comm_repo_path}/registry.json"),
        move |_| {
            let plugins = entries_ref
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            Some(Reply::json(
                200,
                &json!({
                    "schema_version": 1,
                    "repository": comm_repo_for_idx,
                    "revision": plugins.len(),
                    "updated_at": "2026-01-01T00:00:00Z",
                    "plugins": plugins,
                }),
            ))
        },
    );

    // 2. 独立单插件仓库（无 registry.json，直接挂 GitHub Release JSON + .zenpie-plugin + .sha256）
    let solo_repo_path = "/indie-dev/zenpie-alt-router";
    let solo_repo_url = format!("{base}{solo_repo_path}");
    let spec_b = router_spec("alt-router", "1.0.0", &solo_repo_url);
    let tmp_b = tempfile::tempdir().expect("b");
    spec_b.write_to_dir(&tmp_b.path().join("alt-router"));
    let (bytes_b, sha_b) =
        zenpie_host::package::pack(&tmp_b.path().join("alt-router")).expect("pack b");
    let dl_b = format!("{solo_repo_path}/releases/download/v1.0.0/alt-router-1.0.0.zenpie-plugin");
    let sha_b_path = format!("{dl_b}.sha256");
    up.always("GET", &dl_b, Reply::bytes(200, bytes_b));
    up.always(
        "GET",
        &sha_b_path,
        Reply::bytes(
            200,
            format!("{sha_b}  alt-router-1.0.0.zenpie-plugin\n").into_bytes(),
        ),
    );
    let release_api_path = "/api/repos/indie-dev/zenpie-alt-router/releases/latest";
    up.always(
        "GET",
        release_api_path,
        Reply::json(
            200,
            &json!({
                "tag_name": "v1.0.0",
                "published_at": "2026-02-01T00:00:00Z",
                "assets": [
                    {
                        "name": "alt-router-1.0.0.zenpie-plugin",
                        "browser_download_url": format!("{base}{dl_b}")
                    },
                    {
                        "name": "alt-router-1.0.0.zenpie-plugin.sha256",
                        "browser_download_url": format!("{base}{sha_b_path}")
                    }
                ]
            }),
        ),
    );

    let home = tempfile::tempdir().expect("home");
    let mut cfg = GatewayConfig::default();
    cfg.net.extra_roots = vec![test_ca_path()];
    std::fs::create_dir_all(home.path().join("data")).expect("data");
    cfg.save(&home.path().join("data/gateway.json"))
        .expect("save cfg");
    let d = Daemon::start(home.path(), &DaemonOptions::default());
    let admin = d.admin_client();

    // 替换默认官方源为本地社区多插件源
    cli_raw(&d, &["plugins", "sources", "remove", "official"]);
    let comm_index = format!("{comm_repo_url}/registry.json");
    let (ok_add, out_add) = cli_raw(
        &d,
        &[
            "plugins",
            "sources",
            "add",
            "community",
            &comm_repo_url,
            "--index-url",
            &comm_index,
        ],
    );
    assert!(ok_add, "add community source failed: {out_add}");
    let (ok_ref, out_ref) = cli_raw(&d, &["plugins", "discover", "--source", "community"]);
    assert!(ok_ref, "discover failed: {out_ref}");

    // 安装并激活社区多插件源中的 community-router
    let preview_a = admin
        .install_preview("community-router", Some("community"))
        .await
        .expect("preview community-router");
    let apply_a = admin
        .update_apply(&preview_a.id, &preview_a.new_combined_sha256)
        .await
        .expect("apply community-router");
    assert!(apply_a.applied);
    admin
        .enable("community-router")
        .await
        .expect("enable community-router");

    // 从独立单插件仓库（无 registry.json）预览并安装 alt-router
    let release_api_url = format!("{base}{release_api_path}");
    let preview_b = admin
        .install_repo_preview(&solo_repo_url, Some(&release_api_url))
        .await
        .expect("preview standalone repo");
    assert_eq!(preview_b.id, "alt-router");
    let apply_b = admin
        .update_apply(&preview_b.id, &preview_b.new_combined_sha256)
        .await
        .expect("apply standalone repo");
    assert!(apply_b.applied);

    // 验证初始时 community-router 处于 Active，而 alt-router 不能越过独占槽位互斥
    let list_before = admin.plugins().await.expect("plugins before switch");
    let a_before = list_before
        .iter()
        .find(|p| p.id == "community-router")
        .expect("a");
    assert!(matches!(a_before.state, PluginState::Active { .. }));

    // 使用 activate-exclusive 原子将独占槽位 router 切换至 alt-router
    admin
        .activate_exclusive("alt-router")
        .await
        .expect("activate exclusive alt-router");
    let list_mid = admin.plugins().await.expect("plugins mid");
    let a_mid = list_mid
        .iter()
        .find(|p| p.id == "community-router")
        .expect("a mid");
    let b_mid = list_mid
        .iter()
        .find(|p| p.id == "alt-router")
        .expect("b mid");
    assert!(
        matches!(b_mid.state, PluginState::Active { .. }),
        "alt-router should be active: {:?}",
        b_mid.state
    );
    assert!(
        !matches!(a_mid.state, PluginState::Active { .. }),
        "community-router should be deactivated: {:?}",
        a_mid.state
    );

    // 通过 CLI `zenpie plugins switch` 原子切回 community-router
    let (ok_sw, out_sw) = cli_raw(&d, &["plugins", "switch", "community-router"]);
    assert!(ok_sw, "cli switch failed: {out_sw}");
    let list_after = admin.plugins().await.expect("plugins after");
    assert!(matches!(
        list_after
            .iter()
            .find(|p| p.id == "community-router")
            .expect("a after")
            .state,
        PluginState::Active { .. }
    ));
    assert!(!matches!(
        list_after
            .iter()
            .find(|p| p.id == "alt-router")
            .expect("b after")
            .state,
        PluginState::Active { .. }
    ));

    // 版本锁 pin：先锁定 community-router，再往社区源发布 v2.0.0，断言 check-updates 报告 pinned
    let (ok_pin, out_pin) = cli_raw(&d, &["plugins", "pin", "community-router"]);
    assert!(ok_pin, "pin failed: {out_pin}");

    let spec_a_v2 = router_spec("community-router", "2.0.0", &comm_repo_url);
    let tmp_a2 = tempfile::tempdir().expect("a2");
    spec_a_v2.write_to_dir(&tmp_a2.path().join("community-router"));
    let (bytes_a2, sha_a2) =
        zenpie_host::package::pack(&tmp_a2.path().join("community-router")).expect("pack a2");
    let dl_a2 = format!(
        "{comm_repo_path}/releases/download/community-router-v2.0.0/community-router-2.0.0.zenpie-plugin"
    );
    up.always("GET", &dl_a2, Reply::bytes(200, bytes_a2));
    {
        let mut g = index_entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        g.clear();
        g.push(json!({
            "id": "community-router",
            "name": "Community Router",
            "description": "Community multi-plugin registry router",
            "path": "core/community-router",
            "version": "2.0.0",
            "tag": "community-router-v2.0.0",
            "abi_version": zenpie_host::ABI_VERSION,
            "kind": "wasm",
            "targets": ["*"],
            "slots": [{"slot": "router", "cardinality": "exclusive"}],
            "download_url": format!("{base}{dl_a2}"),
            "sha256": sha_a2,
            "published_at": "2026-03-01T00:00:00Z",
            "summary": "v2.0.0",
        }));
    }
    let _ = cli_raw(&d, &["plugins", "discover", "--source", "community"]);
    let updates = cli_json(&d, &["plugins", "check-updates"]);
    let status = updates
        .as_array()
        .expect("updates array")
        .iter()
        .find(|u| u["id"] == "community-router")
        .and_then(|u| u["status"].as_str())
        .unwrap_or_default();
    assert_eq!(status, "pinned", "updates={updates}");
}
