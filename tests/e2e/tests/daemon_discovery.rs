#![forbid(unsafe_code)]

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::{Value, json};
use zenpie_core::config::GatewayConfig;
use zenpie_e2e::daemon::{Daemon, DaemonOptions};
use zenpie_e2e::netfakes::test_ca_path;
use zenpie_e2e::upstream::{Reply, Upstream};
use zenpie_e2e::{GuestVariant, PluginSpec, guest_wasm};
use zenpie_host::{Activation, Slot};

struct FakeSource {
    up: Upstream,
    repo_path: String,
    index: Arc<Mutex<(u64, Vec<Value>)>>,
}

impl FakeSource {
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
                "updated_at": "2026-01-01T00:00:00Z",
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

    fn publish(&self, spec: &PluginSpec, sha_override: Option<&str>) -> String {
        let work = tempfile::tempdir().expect("work");
        let dir = work.path().join(&spec.id);
        spec.write_to_dir(&dir);
        let (bytes, sha) = zenpie_host::package::pack(&dir).expect("pack");
        let tag = format!("{}-v{}", spec.id, spec.version);
        let file = format!("{}-{}.zenpie-plugin", spec.id, spec.version);
        let rel = format!("{}/releases/download/{tag}/{file}", self.repo_path);
        self.up.always("GET", &rel, Reply::bytes(200, bytes));
        let entry = json!({
            "id": spec.id,
            "name": spec.name,
            "description": spec.description,
            "path": format!("core/{}", spec.id),
            "version": spec.version,
            "tag": tag,
            "abi_version": zenpie_host::ABI_VERSION,
            "kind": "wasm",
            "targets": ["*"],
            "slots": [{"slot": "observer", "cardinality": "multi"}],
            "download_url": format!("{}{rel}", self.up.base_url()),
            "sha256": sha_override.unwrap_or(&sha),
            "published_at": "2026-01-01T00:00:00Z",
            "summary": format!("release {}", spec.version),
        });
        let mut g = self.index.lock().unwrap_or_else(PoisonError::into_inner);
        g.0 += 1;
        g.1.retain(|p| p["id"] != spec.id.as_str());
        g.1.push(entry);
        sha
    }
}

fn observer(source: &FakeSource, id: &str, version: &str) -> PluginSpec {
    PluginSpec::new(id, Slot::Observer)
        .version(version)
        .repository_and_source(source.repository(), source.repository())
        .entry_bytes(guest_wasm(GuestVariant::Gateway).to_vec())
}

fn cli(d: &Daemon, args: &[&str]) -> Value {
    tokio::task::block_in_place(|| d.cli_json(args))
}

fn cli_raw(d: &Daemon, args: &[&str]) -> (bool, String) {
    tokio::task::block_in_place(|| d.cli(args))
}

fn installed_version(home: &Path, id: &str) -> Option<String> {
    let text =
        std::fs::read_to_string(home.join("data/plugins").join(id).join("plugin.toml")).ok()?;
    Some(zenpie_host::Manifest::parse(&text).ok()?.version)
}

async fn plugin_state(d: &Daemon, id: &str) -> String {
    let list = d.admin_client().plugins().await.expect("plugins");
    let p = list.iter().find(|p| p.id == id).expect("plugin listed");
    serde_json::to_value(&p.state).expect("state")["state"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

fn status_of<'a>(updates: &'a Value, id: &str) -> &'a str {
    updates
        .as_array()
        .expect("array")
        .iter()
        .find(|u| u["id"] == id)
        .and_then(|u| u["status"].as_str())
        .unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_discovery_001_index_discovery_diff_update_and_rollback() {
    let up = Upstream::start_tls().await;
    let official = FakeSource::new(&up, "/ZenAppDev/zenpie-plugins");
    let evil = FakeSource::new(&up, "/evil/zenpie-plugins");
    official.publish(&observer(&official, "observer-a", "1.0.0"), None);
    official.publish(
        &observer(&official, "observer-b", "1.0.0"),
        Some(&"0".repeat(64)),
    );
    evil.publish(&observer(&evil, "observer-a", "9.0.0"), None);

    let home = tempfile::tempdir().expect("home");
    let mut cfg = GatewayConfig::default();
    cfg.net.extra_roots = vec![test_ca_path()];
    std::fs::create_dir_all(home.path().join("data")).expect("data");
    cfg.save(&home.path().join("data/gateway.json"))
        .expect("config");
    let d = Daemon::start(home.path(), &DaemonOptions::default());

    cli_raw(&d, &["plugins", "sources", "remove", "official"]);
    let repo = official.repository();
    let idx = official.index_url();
    cli(
        &d,
        &[
            "plugins",
            "sources",
            "add",
            "fake",
            &repo,
            "--index-url",
            &idx,
        ],
    );
    let (erepo, eidx) = (evil.repository(), evil.index_url());
    cli(
        &d,
        &[
            "plugins",
            "sources",
            "add",
            "evil",
            &erepo,
            "--index-url",
            &eidx,
        ],
    );

    let first = cli(&d, &["plugins", "discover", "--source", "fake", "--new"]);
    let mut new: Vec<&str> = first["plugins"]
        .as_array()
        .expect("plugins")
        .iter()
        .filter_map(|p| p["entry"]["id"].as_str())
        .collect();
    new.sort_unstable();
    assert_eq!(new, ["observer-a", "observer-b"]);
    assert!(
        installed_version(home.path(), "observer-a").is_none(),
        "自发现绝不自动安装"
    );
    let again = cli(&d, &["plugins", "discover", "--source", "fake", "--new"]);
    assert_eq!(
        again["plugins"].as_array().map(Vec::len),
        Some(0),
        "浏览后标记已读"
    );
    assert_eq!(again["sources"][0]["outcome"], "not_modified", "{again}");
    let conditional = up
        .hits("/ZenAppDev/zenpie-plugins/registry.json")
        .iter()
        .filter(|h| h.header("if-none-match").is_some())
        .count();
    assert!(conditional >= 1, "第二次拉取必须带 If-None-Match");

    let (ok, out) = cli_raw(
        &d,
        &["plugins", "install", "observer-b", "--source", "fake"],
    );
    assert!(!ok && out.contains("SHA-256"), "{out}");
    assert!(installed_version(home.path(), "observer-b").is_none());

    let diff = cli(
        &d,
        &["plugins", "install", "observer-a", "--source", "fake"],
    );
    assert_eq!(diff["to_version"], "1.0.0");
    assert!(
        installed_version(home.path(), "observer-a").is_none(),
        "未确认不落盘"
    );
    let sha = diff["new_combined_sha256"]
        .as_str()
        .expect("sha")
        .to_string();
    let (ok, out) = cli_raw(
        &d,
        &[
            "plugins",
            "install",
            "observer-a",
            "--source",
            "fake",
            "--sha256",
            &"f".repeat(64),
        ],
    );
    assert!(!ok, "错误摘要必须被拒：{out}");
    let diff = cli(
        &d,
        &["plugins", "install", "observer-a", "--source", "fake"],
    );
    assert_eq!(diff["new_combined_sha256"], sha.as_str(), "确定性打包");
    cli(
        &d,
        &[
            "plugins",
            "install",
            "observer-a",
            "--source",
            "fake",
            "--sha256",
            &sha,
        ],
    );
    cli_raw(&d, &["plugins", "enable", "observer-a"]);
    assert_eq!(
        installed_version(home.path(), "observer-a").as_deref(),
        Some("1.0.0")
    );
    assert_eq!(plugin_state(&d, "observer-a").await, "active");
    let data = home.path().join("data/plugins/observer-a/data");
    std::fs::create_dir_all(&data).expect("data dir");
    std::fs::write(data.join("state.json"), b"{\"keep\":true}").expect("runtime data");

    let updates = cli(&d, &["plugins", "check-updates"]);
    assert_eq!(status_of(&updates, "observer-a"), "up_to_date", "{updates}");

    official.publish(&observer(&official, "observer-a", "1.1.0"), None);
    let updates = cli(&d, &["plugins", "check-updates"]);
    assert_eq!(
        status_of(&updates, "observer-a"),
        "update_available",
        "{updates}"
    );
    let diff = cli(&d, &["plugins", "update", "observer-a"]);
    assert_eq!(diff["from_version"], "1.0.0");
    assert_eq!(diff["requires_individual_confirmation"], false, "{diff}");
    let sha = diff["new_combined_sha256"]
        .as_str()
        .expect("sha")
        .to_string();
    let applied = cli(&d, &["plugins", "update", "observer-a", "--sha256", &sha]);
    assert_eq!(applied["applied"], true, "{applied}");
    assert_eq!(
        installed_version(home.path(), "observer-a").as_deref(),
        Some("1.1.0")
    );
    assert_eq!(plugin_state(&d, "observer-a").await, "active");
    assert_eq!(
        std::fs::read(data.join("state.json")).expect("kept"),
        b"{\"keep\":true}"
    );

    let rolled = cli(&d, &["plugins", "rollback", "observer-a"]);
    assert_eq!(rolled["version"], "1.0.0");
    assert_eq!(
        installed_version(home.path(), "observer-a").as_deref(),
        Some("1.0.0")
    );
    assert_eq!(
        plugin_state(&d, "observer-a").await,
        "active",
        "回滚后信任记录随之恢复"
    );
    assert!(data.join("state.json").is_file());

    official.publish(
        &observer(&official, "observer-a", "1.2.0").allow_hosts(&["api.example.com"]),
        None,
    );
    let batch = cli(&d, &["plugins", "update", "--yes-unchanged-perms"]);
    assert_eq!(
        batch["applied"].as_array().map(Vec::len),
        Some(0),
        "{batch}"
    );
    assert_eq!(batch["needs_review"][0]["id"], "observer-a");
    assert_eq!(
        batch["needs_review"][0]["added"]["http_allow_hosts"][0],
        "api.example.com"
    );
    assert_eq!(
        installed_version(home.path(), "observer-a").as_deref(),
        Some("1.0.0")
    );
    let diff = cli(&d, &["plugins", "update", "observer-a"]);
    assert_eq!(diff["requires_individual_confirmation"], true);

    official.publish(
        &observer(&official, "observer-a", "1.3.0")
            .activation(Activation::Eager)
            .entry_bytes(b"\0asm-broken".to_vec()),
        None,
    );
    let diff = cli(&d, &["plugins", "update", "observer-a"]);
    let sha = diff["new_combined_sha256"]
        .as_str()
        .expect("sha")
        .to_string();
    let applied = cli(&d, &["plugins", "update", "observer-a", "--sha256", &sha]);
    assert_eq!(applied["applied"], false, "{applied}");
    assert_eq!(applied["rolled_back"], "1.0.0");
    assert_eq!(
        installed_version(home.path(), "observer-a").as_deref(),
        Some("1.0.0")
    );
    assert_eq!(plugin_state(&d, "observer-a").await, "active");
    assert!(data.join("state.json").is_file());

    let (ok, out) = cli_raw(&d, &["plugins", "pin", "observer-a"]);
    assert!(ok, "{out}");
    let updates = cli(&d, &["plugins", "check-updates"]);
    assert_eq!(status_of(&updates, "observer-a"), "pinned", "{updates}");

    assert!(tokio::task::block_in_place(|| d.stop()), "优雅停机");
}
