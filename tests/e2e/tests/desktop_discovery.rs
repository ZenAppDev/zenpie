//! Layer C（`zenpie-desktop`，无头）：桌面端插件中心索引自发现、原生权限 Diff 审批弹窗、
//! 网关 `zenpie` 与本机 `zenpie-agent` 双宿主不断流热更新与一键回退
//! （docs/architecture/03-plugin-abi.md 的「插件包与清单」与「加载器的七个阶段」两节、用例 `E2E-DISCOVERY-002`）。
//!
//! 全部对接本地 HTTPS Fake Registry（测试 CA 签发）：零公网、零宿主机真实目录触碰。

#![forbid(unsafe_code)]

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::{Value, json};
use zenpie_agent::{LocalHost, LocalState};
use zenpie_core::config::GatewayConfig;
use zenpie_desktop::daemonctl::{DaemonCtl, DaemonOptions};
use zenpie_desktop::plugins::{PluginCenter, PluginCenterError, PluginHost};
use zenpie_e2e::daemon::{TEST_MASTER_KEY, zenpie_bin};
use zenpie_e2e::netfakes::test_ca_path;
use zenpie_e2e::official::build_official;
use zenpie_e2e::upstream::{Reply, Upstream};
use zenpie_e2e::{GuestVariant, PluginSpec, guest_wasm};
use zenpie_host::wasm::FsLocalProbe;
use zenpie_host::{Capabilities, Slot};

struct FakeRegistry {
    up: Upstream,
    repo_path: String,
    index: Arc<Mutex<(u64, Vec<Value>)>>,
}

impl FakeRegistry {
    fn new(up: &Upstream, repo_path: &str) -> Self {
        let index = Arc::new(Mutex::new((1u64, Vec::new())));
        let s = Self {
            up: up.clone(),
            repo_path: repo_path.to_string(),
            index,
        };
        let repository = s.repository();
        let index = Arc::clone(&s.index);
        up.handler("GET", &format!("{repo_path}/registry.json"), move |req| {
            let (rev, plugins) = index.lock().unwrap_or_else(PoisonError::into_inner).clone();
            let etag = format!("\"rev-{rev}\"");
            if req.header("if-none-match").as_deref() == Some(etag.as_str()) {
                return Some(Reply::bytes(304, Vec::new()).header("etag", &etag));
            }
            let body = json!({
                "schema_version": 1,
                "repository": repository,
                "revision": rev,
                "updated_at": "2026-12-08T00:00:00Z",
                "plugins": plugins,
            });
            Some(Reply::json(200, &body).header("etag", &etag))
        });
        s
    }

    fn repository(&self) -> String {
        format!("{}{}", self.up.base_url(), self.repo_path)
    }

    fn index_url(&self) -> String {
        format!("{}/registry.json", self.repository())
    }

    fn publish_dir(&self, dir: &Path, path_in_repo: &str, slots: Value) -> String {
        let text = fs::read_to_string(dir.join("plugin.toml")).expect("plugin.toml");
        let m = zenpie_host::Manifest::parse(&text).expect("parse manifest");
        let (bytes, sha) = zenpie_host::package::pack(dir).expect("pack");
        let tag = format!("{}-v{}", m.id, m.version);
        let file = format!("{}-{}.zenpie-plugin", m.id, m.version);
        let rel = format!("{}/releases/download/{tag}/{file}", self.repo_path);
        self.up.always("GET", &rel, Reply::bytes(200, bytes));
        let entry = json!({
            "id": m.id,
            "name": m.name,
            "description": m.description,
            "path": path_in_repo,
            "version": m.version,
            "tag": tag,
            "abi_version": zenpie_host::ABI_VERSION,
            "kind": "wasm",
            "targets": ["*"],
            "slots": slots,
            "download_url": format!("{}{rel}", self.up.base_url()),
            "sha256": sha,
            "published_at": "2026-12-08T00:00:00Z",
            "summary": format!("release {}", m.version),
        });
        let mut g = self.index.lock().unwrap_or_else(PoisonError::into_inner);
        g.0 += 1;
        g.1.retain(|p| p["id"] != m.id.as_str());
        g.1.push(entry);
        sha
    }

    fn publish_gateway_observer(
        &self,
        id: &str,
        version: &str,
        extra_host: Option<&str>,
    ) -> String {
        let mut caps = Capabilities::default();
        if let Some(h) = extra_host {
            caps.http_allow_hosts.push(h.to_string());
        }
        let mut spec = PluginSpec::new(id, Slot::Observer)
            .version(version)
            .repository_and_source(self.repository(), self.repository())
            .entry_bytes(guest_wasm(GuestVariant::Gateway).to_vec());
        spec.capabilities = caps;
        let work = tempfile::tempdir().expect("work");
        let dir = work.path().join(id);
        spec.write_to_dir(&dir);
        self.publish_dir(
            &dir,
            &format!("observers/{id}"),
            json!([{"slot": "observer", "cardinality": "multi"}]),
        )
    }

    fn publish_skills_hub(&self, version: &str, extra_agent_path: Option<&str>) -> String {
        let official_dir = build_official().join("core/skills-hub");
        let work = tempfile::tempdir().expect("work");
        let dir = work.path().join("skills-hub");
        fs::create_dir_all(&dir).expect("mkdir");
        fs::copy(official_dir.join("plugin.wasm"), dir.join("plugin.wasm")).expect("wasm");
        if official_dir.join("icon.svg").is_file() {
            fs::copy(official_dir.join("icon.svg"), dir.join("icon.svg")).expect("icon");
        }
        let mut doc: toml_edit::DocumentMut = fs::read_to_string(official_dir.join("plugin.toml"))
            .expect("read toml")
            .parse()
            .expect("parse toml");
        doc["version"] = toml_edit::value(version);
        doc["repository"] = toml_edit::value(self.repository());
        if let Some(path) = extra_agent_path {
            let caps = doc["capabilities"]
                .or_insert(toml_edit::table())
                .as_table_mut()
                .expect("caps table");
            let mut arr = caps
                .get("agent_paths")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            arr.push(path);
            caps["agent_paths"] = toml_edit::value(arr);
        }
        fs::write(dir.join("plugin.toml"), doc.to_string()).expect("write toml");
        self.publish_dir(
            &dir,
            "core/skills-hub",
            json!([{"slot": "skills", "cardinality": "exclusive"}]),
        )
    }

    fn publish_agent_plugin(&self, rel: &str, version: &str) -> String {
        let official_dir = build_official().join(rel);
        let work = tempfile::tempdir().expect("work");
        let dir = work.path().join("agent");
        fs::create_dir_all(&dir).expect("mkdir");
        fs::copy(official_dir.join("plugin.wasm"), dir.join("plugin.wasm")).expect("wasm");
        let mut doc: toml_edit::DocumentMut = fs::read_to_string(official_dir.join("plugin.toml"))
            .expect("read toml")
            .parse()
            .expect("parse toml");
        doc["version"] = toml_edit::value(version);
        doc["repository"] = toml_edit::value(self.repository());
        fs::write(dir.join("plugin.toml"), doc.to_string()).expect("write toml");
        self.publish_dir(
            &dir,
            rel,
            json!([{"slot": "agent", "cardinality": "multi"}]),
        )
    }
}

/// E2E-DISCOVERY-002：插件中心素净展示 `新上架` 与双宿主更新计数；原生权限 Diff 确认模型
/// 展示双 SHA-256 与逐项权限变化（权限扩张琥珀色独立确认，绝不混入一键批量更新）；
/// 确认后 `zenpie` 网关与 `zenpie-agent` 双宿主保留 `data/` 不断流热更新并支持一键回退。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_discovery_002_desktop_plugin_center_dual_host_update_and_rollback() {
    let up = Upstream::start_tls().await;
    let reg = FakeRegistry::new(&up, "/ZenAppDev/zenpie-plugins");

    // 1. 初始索引：1 个网关插件 + 1 个本机独占 skills 插件
    reg.publish_gateway_observer("observer-a", "0.1.0", None);
    reg.publish_skills_hub("0.1.0", None);

    let root = tempfile::tempdir().expect("root");
    let sandbox_home = tempfile::tempdir().expect("sandbox");
    let home = root.path();
    fs::create_dir_all(home.join("data")).expect("data");

    let mut cfg = GatewayConfig::default();
    cfg.net.extra_roots = vec![test_ca_path()];
    cfg.save(&home.join("data/gateway.json")).expect("cfg");

    let mut opts = DaemonOptions::new(zenpie_bin());
    opts.home = Some(home.to_path_buf());
    opts.inference_addr = "127.0.0.1:0".into();
    opts.admin_addr = "127.0.0.1:0".into();
    opts.env = vec![
        ("ZENPIE_MASTER_KEY".into(), TEST_MASTER_KEY.into()),
        ("ZENPIE_NO_UPDATE".into(), "1".into()),
        ("ZENPIE_LOG".into(), "warn".into()),
        ("NO_PROXY".into(), "localhost,127.0.0.1".into()),
        ("no_proxy".into(), "localhost,127.0.0.1".into()),
    ];
    opts.kill_on_drop = true;

    let ctl = DaemonCtl::start(&opts).await.expect("start zenpie serve");
    let admin = ctl.admin().clone();

    // 将默认官方源切换至本地 HTTPS Fake Registry
    let _ = admin.remove_source("official").await;
    admin
        .add_source("official", &reg.repository(), Some(&reg.index_url()))
        .await
        .expect("add source");

    let local_http =
        zenpie_x::ota::http_client_with_extra_roots(&[test_ca_path()]).expect("local http");
    let agent = Arc::new(
        LocalHost::open(
            home.join("data"),
            FsLocalProbe::new(sandbox_home.path()).with_path_env(None),
        )
        .expect("open local host")
        .with_http_client(local_http),
    );
    agent.refresh().await.expect("refresh");

    let center = PluginCenter::new(
        admin.clone(),
        Some(Arc::clone(&agent)),
        ctl.dirs().data.clone(),
        ctl.dirs().cache.clone(),
    );

    // 2. 首次自发现：两个插件均标为 NewInRegistry，绝不自动安装
    let initial = center.snapshot(false).await.expect("initial snapshot");
    assert_eq!(initial.new_count, 2);
    assert_eq!(initial.update_count, 0);
    assert!(initial.installed.is_empty(), "自发现绝不自动安装");

    // 3. 经原生确认框分别安装网关插件与本机 skills-hub，并启用激活
    let gw_install = center
        .preview_install("observer-a", Some("official"), PluginHost::Gateway)
        .await
        .expect("preview gw install");
    assert_eq!(gw_install.primary_action, "安装并启用");
    assert_eq!(gw_install.package_sha256.len(), 64);
    assert_eq!(gw_install.new_combined_sha256.len(), 64);
    center
        .confirm_and_apply(&gw_install, &gw_install.new_combined_sha256)
        .await
        .expect("apply gw install");
    admin.enable("observer-a").await.expect("enable observer-a");

    let local_install = center
        .preview_install("skills-hub", Some("official"), PluginHost::Local)
        .await
        .expect("preview skills install");
    center
        .confirm_and_apply(&local_install, &local_install.new_combined_sha256)
        .await
        .expect("apply skills install");
    agent
        .set_enabled("skills-hub", true)
        .await
        .expect("enable skills-hub");
    assert_eq!(
        agent
            .plugins()
            .into_iter()
            .find(|p| p.id == "skills-hub")
            .map(|p| p.state),
        Some(LocalState::Active)
    );

    // 给两个插件各自写入 data/ 用户数据，验证升级与回滚全程保留
    for id in ["observer-a", "skills-hub"] {
        let data_dir = home.join("data/plugins").join(id).join("data");
        fs::create_dir_all(&data_dir).expect("data dir");
        fs::write(data_dir.join("user.json"), format!(r#"{{"owner":"{id}"}}"#)).expect("write");
    }
    agent
        .set_settings(
            "skills-hub",
            "default",
            json!({"skills": [{"id": "pdf", "name": "PDF", "files": {"SKILL.md": "# pdf\n"}}]}),
        )
        .expect("skills settings");
    let _ = center.snapshot(true).await.expect("mark seen");

    // 4. 索引升级至新修订版：
    //    - 新上架 agent-claude（NewInRegistry）
    //    - observer-a 0.1.1（权限未扩张）
    //    - skills-hub 0.1.1（权限扩张：新增本地探测路径 $HOME/.claude）
    reg.publish_agent_plugin("agents/claude", "0.1.0");
    reg.publish_gateway_observer("observer-a", "0.1.1", None);
    reg.publish_skills_hub("0.1.1", Some("$HOME/.claude"));

    let snap = center.snapshot(false).await.expect("updated snapshot");
    assert_eq!(snap.new_count, 1, "仅新上架的 agent-claude 标为新上架");
    assert!(
        snap.catalog
            .iter()
            .any(|c| c.entry.id == "agent-claude" && c.new_in_registry && !c.installed)
    );
    assert_eq!(snap.update_count, 2, "双宿主共检出 2 个可升级插件");

    // 5. 一键批量更新：只放行权限未扩张的 observer-a，权限扩张的 skills-hub 强制拦截并要求独立确认
    let batch = center.batch_update_unchanged().await.expect("batch");
    assert_eq!(batch.applied.len(), 1);
    assert_eq!(batch.applied[0].id.as_deref(), Some("observer-a"));
    assert_eq!(batch.applied[0].version.as_deref(), Some("0.1.1"));

    assert_eq!(batch.needs_individual_review.len(), 1);
    let skills_dialog = &batch.needs_individual_review[0];
    assert_eq!(skills_dialog.plugin_id, "skills-hub");
    assert_eq!(skills_dialog.host, PluginHost::Local);
    assert_eq!(skills_dialog.from_version.as_deref(), Some("0.1.0"));
    assert_eq!(skills_dialog.to_version, "0.1.1");
    assert!(skills_dialog.high_risk_amber, "权限扩张必须琥珀色高亮");
    assert!(!skills_dialog.no_new_permissions);
    assert!(
        skills_dialog
            .permission_diffs
            .iter()
            .any(|d| d.category == "本地只读路径" && d.value == "$HOME/.claude"),
        "{:?}",
        skills_dialog.permission_diffs
    );
    assert!(
        skills_dialog.old_combined_sha256.is_some()
            && skills_dialog.old_combined_sha256.as_deref()
                != Some(skills_dialog.new_combined_sha256.as_str())
    );

    // TOCTOU 防护：回传错误摘要立即拒绝
    assert!(matches!(
        center
            .confirm_and_apply(skills_dialog, &"0".repeat(64))
            .await,
        Err(PluginCenterError::ConfirmMismatch)
    ));

    // 6. 独立确认本机 skills-hub 更新：热重载不断流、保留 data/、立即响应调用
    let applied_local = center
        .confirm_and_apply(skills_dialog, &skills_dialog.new_combined_sha256)
        .await
        .expect("confirm skills-hub");
    assert!(applied_local.applied);
    assert_eq!(applied_local.version.as_deref(), Some("0.1.1"));
    let idx = agent
        .call_skills("list-index", json!({"scope": {"agent": "claude"}}))
        .await
        .expect("skills-hub callable after hot-reload");
    assert_eq!(idx["skills"].as_array().map(Vec::len), Some(1));

    // 验证双宿主 data/ 完好保留且均记录有回退快照
    for id in ["observer-a", "skills-hub"] {
        let content = fs::read_to_string(home.join("data/plugins").join(id).join("data/user.json"))
            .expect("data preserved");
        assert_eq!(content, format!(r#"{{"owner":"{id}"}}"#));
    }
    let after_update = center.snapshot(false).await.expect("after update");
    assert_eq!(after_update.update_count, 0);
    assert!(
        after_update
            .installed
            .iter()
            .all(|p| p.version == "0.1.1" && p.can_rollback && p.active)
    );

    // 7. 双宿主一键回退至 v0.1.0（无需联网），继续保持激活与 data/ 完整
    assert_eq!(
        center
            .rollback("observer-a", PluginHost::Gateway)
            .await
            .expect("rollback gw"),
        "0.1.0"
    );
    assert_eq!(
        center
            .rollback("skills-hub", PluginHost::Local)
            .await
            .expect("rollback local"),
        "0.1.0"
    );
    let idx_after_rb = agent
        .call_skills("list-index", json!({"scope": {"agent": "claude"}}))
        .await
        .expect("skills-hub callable after rollback");
    assert_eq!(idx_after_rb["skills"].as_array().map(Vec::len), Some(1));
    for id in ["observer-a", "skills-hub"] {
        let content = fs::read_to_string(home.join("data/plugins").join(id).join("data/user.json"))
            .expect("data preserved after rollback");
        assert_eq!(content, format!(r#"{{"owner":"{id}"}}"#));
    }

    // 8. 双宿主启停、安装本机 agent 插件与彻底卸载闭环（含磁盘/状态/目录缓存即时同步）
    center
        .set_enabled("observer-a", PluginHost::Gateway, false)
        .await
        .expect("disable observer-a");
    let after_disable = center.local_snapshot().await.expect("after disable");
    assert!(
        after_disable
            .installed
            .iter()
            .any(|p| p.id == "observer-a" && !p.enabled && !p.active)
    );
    center
        .set_enabled("observer-a", PluginHost::Gateway, true)
        .await
        .expect("re-enable observer-a");

    // 校验双宿主 Pin / Unpin、热重载、订阅源查询及权限与模块设置读写
    let sources = center.sources().await.expect("list sources");
    assert!(sources.iter().any(|s| s.id == "official"));

    center
        .set_pinned("observer-a", PluginHost::Gateway, true)
        .await
        .expect("pin observer-a");
    center
        .set_pinned("skills-hub", PluginHost::Local, true)
        .await
        .expect("pin skills-hub");
    let after_pin = center.local_snapshot().await.expect("after pin");
    assert!(
        after_pin
            .installed
            .iter()
            .any(|p| p.id == "observer-a" && p.pinned)
    );
    assert!(
        after_pin
            .installed
            .iter()
            .any(|p| p.id == "skills-hub" && p.pinned)
    );
    center
        .set_pinned("observer-a", PluginHost::Gateway, false)
        .await
        .expect("unpin observer-a");
    center
        .set_pinned("skills-hub", PluginHost::Local, false)
        .await
        .expect("unpin skills-hub");

    center
        .reload_plugin("observer-a", PluginHost::Gateway)
        .await
        .expect("reload gateway observer-a");
    center
        .reload_plugin("skills-hub", PluginHost::Local)
        .await
        .expect("reload local skills-hub");

    let gw_saved = center
        .save_plugin_detail(
            "observer-a",
            PluginHost::Gateway,
            "default",
            Some(&["api.example.com".to_string()]),
            &json!({"sample_rate": 0.5}),
        )
        .await
        .expect("save gw detail");
    assert_eq!(gw_saved.granted_hosts, vec!["api.example.com".to_string()]);
    assert_eq!(gw_saved.settings["sample_rate"], json!(0.5));
    let gw_loaded = center
        .load_plugin_detail("observer-a", PluginHost::Gateway, "default")
        .await
        .expect("load gw detail");
    assert_eq!(gw_loaded.granted_hosts, vec!["api.example.com".to_string()]);
    assert_eq!(gw_loaded.settings["sample_rate"], json!(0.5));

    let local_saved = center
        .save_plugin_detail(
            "skills-hub",
            PluginHost::Local,
            "default",
            None,
            &json!({"skills": [{"id": "pdf", "name": "PDF", "files": {"SKILL.md": "# pdf\n"}}], "tag": "ok"}),
        )
        .await
        .expect("save local detail");
    assert_eq!(local_saved.settings["tag"], json!("ok"));
    let local_loaded = center
        .load_plugin_detail("skills-hub", PluginHost::Local, "default")
        .await
        .expect("load local detail");
    assert_eq!(local_loaded.settings["tag"], json!("ok"));

    let agent_install = center
        .preview_install("agent-claude", Some("official"), PluginHost::Local)
        .await
        .expect("preview agent-claude");
    center
        .confirm_and_apply(&agent_install, &agent_install.new_combined_sha256)
        .await
        .expect("apply agent-claude");
    center
        .set_enabled("agent-claude", PluginHost::Local, true)
        .await
        .expect("enable agent-claude");
    assert!(agent.agent_ids().iter().any(|id| id == "claude"));

    center
        .remove_plugin("observer-a", PluginHost::Gateway)
        .await
        .expect("remove gateway observer-a");
    center
        .remove_plugin("skills-hub", PluginHost::Local)
        .await
        .expect("remove local skills-hub");
    center
        .remove_plugin("agent-claude", PluginHost::Local)
        .await
        .expect("remove local agent-claude");

    for id in ["observer-a", "skills-hub", "agent-claude"] {
        assert!(!home.join("data/plugins").join(id).exists());
        assert!(!home.join("data/plugins/.rollback").join(id).exists());
        assert!(
            !home
                .join("data/plugin-state")
                .join(format!("{id}.json"))
                .exists()
        );
    }
    let after_remove = center.local_snapshot().await.expect("after remove");
    assert!(after_remove.installed.is_empty());
    assert!(
        after_remove
            .exclusive_slots
            .iter()
            .all(|s| s.active_id.is_none())
    );
    assert!(agent.agent_ids().is_empty());
    let catalog_after_remove = center
        .cached_catalog(false)
        .await
        .expect("cached catalog after remove");
    assert!(
        catalog_after_remove.catalog.iter().all(|c| !c.installed),
        "双宿主卸载后仓库目录应立即恢复为未安装态"
    );

    ctl.stop().await.expect("stop");
}

#[test]
fn exclusive_slots_stay_in_sync_across_host_desktop_and_plugin_test() {
    use std::collections::BTreeSet;
    use zenpie_host::Cardinality;

    let host_exclusive: BTreeSet<&str> = Slot::ALL
        .into_iter()
        .filter(|s| s.cardinality() == Cardinality::Exclusive)
        .map(Slot::as_str)
        .collect();
    let desktop_exclusive: BTreeSet<&str> = zenpie_desktop::plugins::EXCLUSIVE_SLOTS
        .iter()
        .copied()
        .collect();
    let test_kit_exclusive: BTreeSet<&str> = zenpie_plugin::testing::EXCLUSIVE_SLOTS
        .iter()
        .copied()
        .collect();

    assert_eq!(
        desktop_exclusive, host_exclusive,
        "zenpie_desktop::plugins::EXCLUSIVE_SLOTS 与 zenpie_host::Slot 独占槽位定义漂移"
    );
    assert_eq!(
        test_kit_exclusive, host_exclusive,
        "zenpie_plugin::testing::EXCLUSIVE_SLOTS 与 zenpie_host::Slot 独占槽位定义漂移"
    );
    for slot in Slot::ALL {
        let expected_host = if slot.runs_in_gateway() {
            PluginHost::Gateway
        } else {
            PluginHost::Local
        };
        assert_eq!(
            PluginHost::for_slots(&[slot.as_str().to_string()]),
            expected_host,
            "槽位 `{}` 的桌面端宿主归属与 zenpie_host::Slot::runs_in_gateway 不一致",
            slot.as_str()
        );
    }
}
