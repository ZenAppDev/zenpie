//! 本地优先持久化与多层 SWR 缓存端到端验收（docs/architecture/09-persistence-and-caching.md、`E2E-PERSIST-001`–`006`）。
//!
//! 全部基于本地 `TempDir` 与进程内 HTTPS Fake Registry（测试 CA）：零外网、零宿主机真实目录触碰。

#![forbid(unsafe_code)]

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use zenpie_agent::LocalHost;
use zenpie_api::{PluginState, PluginSyncRequest};
use zenpie_core::config::{GatewayConfig, NewPoolKey};
use zenpie_core::crypto::MasterKey;
use zenpie_core::{KeyId, KeySlot, PoolConfig, SystemClock};
use zenpie_desktop::plugins::PluginCenter;
use zenpie_desktop::prefs::DesktopPrefs;
use zenpie_desktop::shell::{PageId, PluginSection};
use zenpie_desktop::tokens::ThemeMode;
use zenpie_e2e::daemon::{Daemon, DaemonOptions, TEST_MASTER_KEY};
use zenpie_e2e::netfakes::test_ca_path;
use zenpie_e2e::upstream::{Reply, Upstream};
use zenpie_e2e::{E2eWorld, GuestVariant, PluginSpec, guest_wasm};
use zenpie_host::wasm::{FsLocalProbe, HostKeyPools, KeyOutcome, KeyPoolRegistry};
use zenpie_host::{Manifest, ScanIndex, Slot, digest_dir, digest_dir_cached};
use zenpie_x::dirs::Dirs;

struct FakeRegistry {
    up: Upstream,
    repo_path: String,
    index: Arc<Mutex<(u64, Vec<Value>)>>,
    index_hits: Arc<AtomicUsize>,
    pkg_hits: Arc<AtomicUsize>,
}

impl FakeRegistry {
    fn new(up: &Upstream, repo_path: &str, response_delay: Duration) -> Self {
        let index = Arc::new(Mutex::new((1u64, Vec::new())));
        let index_hits = Arc::new(AtomicUsize::new(0));
        let pkg_hits = Arc::new(AtomicUsize::new(0));
        let s = Self {
            up: up.clone(),
            repo_path: repo_path.to_string(),
            index,
            index_hits,
            pkg_hits,
        };
        let repository = s.repository();
        let index = Arc::clone(&s.index);
        let hits = Arc::clone(&s.index_hits);
        up.handler("GET", &format!("{repo_path}/registry.json"), move |req| {
            hits.fetch_add(1, Ordering::SeqCst);
            if !response_delay.is_zero() {
                std::thread::sleep(response_delay);
            }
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

    fn publish(&self, spec: &PluginSpec) -> String {
        let work = tempfile::tempdir().expect("work");
        let dir = work.path().join(&spec.id);
        spec.write_to_dir(&dir);
        let (bytes, sha) = zenpie_host::package::pack(&dir).expect("pack");
        let tag = format!("{}-v{}", spec.id, spec.version);
        let file = format!("{}-{}.zenpie-plugin", spec.id, spec.version);
        let rel = format!("{}/releases/download/{tag}/{file}", self.repo_path);
        let pkg_hits = Arc::clone(&self.pkg_hits);
        self.up.handler("GET", &rel, move |_| {
            pkg_hits.fetch_add(1, Ordering::SeqCst);
            Some(Reply::bytes(200, bytes.clone()))
        });
        let entry = json!({
            "id": spec.id,
            "name": spec.name,
            "description": spec.description,
            "path": format!("observers/{}", spec.id),
            "version": spec.version,
            "tag": tag,
            "abi_version": zenpie_host::ABI_VERSION,
            "kind": "wasm",
            "targets": ["*"],
            "slots": [{"slot": "observer", "cardinality": "multi"}],
            "download_url": format!("{}{rel}", self.up.base_url()),
            "sha256": sha,
            "published_at": "2026-12-08T00:00:00Z",
            "summary": format!("release {}", spec.version),
        });
        let mut g = self.index.lock().unwrap_or_else(PoisonError::into_inner);
        g.0 += 1;
        g.1.retain(|p| p["id"] != spec.id.as_str());
        g.1.push(entry);
        sha
    }
}

fn observer_spec(repo: &str, id: &str, version: &str) -> PluginSpec {
    PluginSpec::new(id, Slot::Observer)
        .version(version)
        .repository_and_source(repo, repo)
        .entry_bytes(guest_wasm(GuestVariant::Gateway).to_vec())
}

fn test_master_key() -> MasterKey {
    let mut bytes = [0u8; 32];
    for (i, slot) in bytes.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&TEST_MASTER_KEY[i * 2..i * 2 + 2], 16).expect("hex");
    }
    MasterKey::from_bytes(bytes)
}

fn prepare_home_with_ca(home: &Path) {
    let mut cfg = GatewayConfig::default();
    cfg.net.extra_roots = vec![test_ca_path()];
    fs::create_dir_all(home.join("data")).expect("data");
    cfg.save(&home.join("data/gateway.json")).expect("config");
}

/// E2E-PERSIST-001: 本地优先零阻塞：远端 Fake Registry 故意挂起或断网时，本地已装插件与上次缓存目录毫秒级返回。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_persist_001_local_first_zero_blocking() {
    let world = E2eWorld::new("E2E-PERSIST-001");
    let up = Upstream::start_tls().await;
    let reg = FakeRegistry::new(&up, "/ZenAppDev/zenpie-plugins", Duration::ZERO);
    reg.publish(&observer_spec(&reg.repository(), "obs-local", "1.0.0"));

    prepare_home_with_ca(world.root());
    // 预装一个本地插件，保证本地资产非空
    observer_spec(&reg.repository(), "obs-installed", "1.0.0")
        .write_to_dir(&world.root().join("data/plugins/obs-installed"));

    let d = Daemon::start(world.root(), &DaemonOptions::default());
    let admin = d.admin_client();
    let _ = admin.remove_source("official").await;
    admin
        .add_source("official", &reg.repository(), Some(&reg.index_url()))
        .await
        .expect("add source");

    // 首次同步写入本地共享缓存
    let synced = admin
        .sync_plugins(&PluginSyncRequest {
            source: None,
            force: true,
            mark_seen: false,
        })
        .await
        .expect("initial sync");
    assert_eq!(synced.synced, 1);
    assert_eq!(reg.index_hits.load(Ordering::SeqCst), 1);

    // 换上一个会挂起 5s 的慢源，模拟远端网络极慢/不可达
    let slow_up = Upstream::start_tls().await;
    let slow_reg = FakeRegistry::new(&slow_up, "/ZenAppDev/slow", Duration::from_secs(5));
    slow_reg.publish(&observer_spec(&slow_reg.repository(), "obs-slow", "1.0.0"));
    admin
        .add_source("slow", &slow_reg.repository(), Some(&slow_reg.index_url()))
        .await
        .expect("add slow source");

    // 纯本地读路径：GET /api/v1/plugins、GET /api/v1/plugins/catalog、PluginCenter::local_snapshot + cached_catalog
    // 必须零阻塞、零外网请求立即返回本地已装插件与缓存目录！
    let center = PluginCenter::new(
        admin.clone(),
        None,
        world.root().join("data"),
        world.root().join("cache"),
    );
    let t0 = Instant::now();
    let local = center.local_snapshot().await.expect("local snapshot");
    let catalog = center.cached_catalog(false).await.expect("cached catalog");
    let elapsed = t0.elapsed();

    assert!(
        elapsed < Duration::from_millis(500),
        "纯本地读路径不应被远端 5s 挂起阻塞，实际耗时 {elapsed:?}"
    );
    assert!(
        local.installed.iter().any(|p| p.id == "obs-installed"),
        "本地已装插件必须立即呈现"
    );
    assert!(
        catalog.catalog.iter().any(|c| c.entry.id == "obs-local"),
        "缓存目录必须立即呈现"
    );
    assert_eq!(
        slow_reg.index_hits.load(Ordering::SeqCst),
        0,
        "纯本地读严禁触发任何外网请求"
    );
    assert_eq!(
        reg.index_hits.load(Ordering::SeqCst),
        1,
        "已有缓存的源也不应被纯本地读再次打网"
    );
    d.stop();
}

/// E2E-PERSIST-002: Fresh TTL 零网络 + 并发 5 路 Single-Flight 合并为 1 次带 If-None-Match 的 304 请求 + 零回流风暴。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_persist_002_fresh_ttl_single_flight_and_zero_storm() {
    let world = E2eWorld::new("E2E-PERSIST-002");
    let up = Upstream::start_tls().await;
    // 轻微延迟 200ms 确保 5 路并发确实重叠在途，检验 Single-Flight 合并
    let reg = FakeRegistry::new(&up, "/ZenAppDev/zenpie-plugins", Duration::from_millis(200));
    reg.publish(&observer_spec(&reg.repository(), "obs-sf", "1.0.0"));

    prepare_home_with_ca(world.root());
    let d = Daemon::start(world.root(), &DaemonOptions::default());
    let admin = d.admin_client();
    let _ = admin.remove_source("official").await;
    admin
        .add_source("official", &reg.repository(), Some(&reg.index_url()))
        .await
        .expect("add source");

    // 第 1 次同步落盘缓存（外网请求 = 1）
    let first = admin
        .sync_plugins(&PluginSyncRequest {
            source: None,
            force: false,
            mark_seen: false,
        })
        .await
        .expect("first sync");
    assert_eq!(first.synced, 1);
    assert_eq!(reg.index_hits.load(Ordering::SeqCst), 1);

    // Fresh TTL（30 分钟）内连续 5 次同步 + 读目录：外网请求数必须严格保持 1（+0）
    for _ in 0..5 {
        let res = admin
            .sync_plugins(&PluginSyncRequest {
                source: None,
                force: false,
                mark_seen: false,
            })
            .await
            .expect("fresh sync");
        assert_eq!(res.synced, 0);
        assert_eq!(res.skipped_fresh, 1);
        let _ = admin.plugin_catalog(None, false).await.expect("catalog");
    }
    assert_eq!(
        reg.index_hits.load(Ordering::SeqCst),
        1,
        "Fresh TTL 内绝不应发外网请求"
    );

    // 人为将缓存 fetched_at 回拨至 2 小时前模拟过期
    let cache_file = world.root().join("cache/discovery/official.json");
    let mut cache_json: Value =
        serde_json::from_slice(&fs::read(&cache_file).expect("read cache")).expect("json");
    let old_ts = 1_700_000_000u64;
    cache_json["fetched_at"] = json!(old_ts);
    fs::write(
        &cache_file,
        serde_json::to_vec(&cache_json).expect("encode"),
    )
    .expect("write stale");

    // 并发 5 路同步同一过期源 → Single-Flight 严格合并为 1 次带 If-None-Match 的请求，收到 304 并刷新 fetched_at
    let mut futs = Vec::new();
    for _ in 0..5 {
        let client = admin.clone();
        futs.push(async move {
            client
                .sync_plugins(&PluginSyncRequest {
                    source: Some("official".into()),
                    force: false,
                    mark_seen: false,
                })
                .await
        });
    }
    let results = futures_util::future::join_all(futs).await;
    for r in results {
        let r = r.expect("concurrent sync ok");
        assert_eq!(r.sources[0].outcome, "not_modified");
    }
    assert_eq!(
        reg.index_hits.load(Ordering::SeqCst),
        2,
        "过期后并发 5 路刷新必须经 Single-Flight 严格合并为 1 次外网请求"
    );
    // 验证第 2 次请求携带了 If-None-Match 且磁盘 fetched_at 已被 304 更新
    let seen = up.recorded();
    assert_eq!(seen.len(), 2);
    assert!(seen[1].header("if-none-match").is_some());
    let updated_cache: Value =
        serde_json::from_slice(&fs::read(&cache_file).expect("read updated")).expect("json");
    assert!(updated_cache["fetched_at"].as_u64().unwrap_or(0) > old_ts);

    d.stop();
}

/// E2E-PERSIST-003: 跨重启全量持久化：desktop.json、agent-sync-state.json、discovery-seen.json、keypool-health.json、JSONL 日志与索引缓存全部恢复。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_persist_003_cross_restart_full_persistence() {
    let world = E2eWorld::new("E2E-PERSIST-003");
    let dirs = Dirs::under(world.root());
    dirs.ensure().expect("ensure dirs");

    // 1. desktop.json 持久化
    let mut prefs = DesktopPrefs::default();
    prefs.set_theme_mode(ThemeMode::Dark);
    prefs.set_last_page(&PageId::Plugins);
    prefs.plugin_section = PluginSection::Marketplace;
    prefs.save(&dirs.config).expect("save desktop.json");

    // 2. agent-sync-state.json 持久化（通过 LocalHost::apply 落盘）
    let fake_user_home = world.root().join("fake-user");
    fs::create_dir_all(&fake_user_home).expect("user home");
    let agent_host = LocalHost::open_with_dirs(dirs.clone(), FsLocalProbe::new(&fake_user_home))
        .expect("open local host");
    let fake_target = fake_user_home.join(".codex/config.toml");
    let preview = zenpie_agent::Preview {
        agent: "agent-codex".into(),
        changes: vec![zenpie_agent::FileChange {
            path: "$HOME/.codex/config.toml".into(),
            real: fake_target.clone(),
            before: None,
            after: Some("model = \"gpt-5\"\n".into()),
        }],
        keychain: Vec::new(),
        digest: String::new(),
    };
    let digest =
        zenpie_x::crypto::sha256_hex(&serde_json::to_vec(&preview.changes).expect("changes"));
    let preview = zenpie_agent::Preview {
        digest: digest.clone(),
        ..preview
    };
    let snap_id = agent_host.apply(&preview, &digest).expect("apply preview");
    drop(agent_host);

    // 3. 准备带 KeyPool 与 Fake Registry 的网关实例
    let up = Upstream::start_tls().await;
    let reg = FakeRegistry::new(&up, "/ZenAppDev/zenpie-plugins", Duration::ZERO);
    reg.publish(&observer_spec(&reg.repository(), "obs-persist", "1.0.0"));

    let master = test_master_key();
    let mut cfg = GatewayConfig::default();
    cfg.net.extra_roots = vec![test_ca_path()];
    let k1 = cfg
        .add_pool_key(
            &master,
            "provider-std",
            "openai",
            NewPoolKey {
                label: "k1",
                secret: "sk-live-secret-key-one-9999",
                weight: 1,
                priority: 0,
            },
        )
        .expect("add k1");
    let k2 = cfg
        .add_pool_key(
            &master,
            "provider-std",
            "openai",
            NewPoolKey {
                label: "k2",
                secret: "sk-live-secret-key-two-8888",
                weight: 1,
                priority: 1,
            },
        )
        .expect("add k2");
    cfg.save(&dirs.data.join("gateway.json")).expect("save gw");

    // 生成初始 KeyPool 健康态（k1=cooldown 300s, k2=invalid）写入 state/keypool-health.json
    // 验明文件绝不含明文密钥，再由真实 zenpie serve 进程启动加载、优雅停机刷盘并二次重启复核
    let pools_helper = HostKeyPools::default();
    pools_helper.insert(
        "provider-std",
        "openai",
        PoolConfig::default(),
        vec![
            (
                KeySlot::new(KeyId(k1)),
                "sk-live-secret-key-one-9999".into(),
            ),
            (
                KeySlot::new(KeyId(k2)),
                "sk-live-secret-key-two-8888".into(),
            ),
        ],
        Arc::new(SystemClock),
    );
    pools_helper.report(
        "provider-std",
        "openai",
        &k1.to_string(),
        KeyOutcome::QuotaExhausted(Some(Duration::from_secs(300))),
    );
    pools_helper.report(
        "provider-std",
        "openai",
        &k2.to_string(),
        KeyOutcome::Unauthorized,
    );
    let now_ms = zenpie_x::now_unix_ms();
    let health_payload = json!({
        "schema_version": 1,
        "updated_at_ms": now_ms,
        "entries": pools_helper.export_health(now_ms),
    });
    zenpie_x::atomic_write(
        &dirs.keypool_health_path(),
        &serde_json::to_vec_pretty(&health_payload).expect("health json"),
    )
    .expect("write health");

    // 启动真实 zenpie serve 进程 #1：同步索引并标记已读，产生 JSONL 启动日志，优雅停机刷盘
    {
        let d1 = Daemon::start(world.root(), &DaemonOptions::default());
        let admin1 = d1.admin_client();
        let _ = admin1.remove_source("official").await;
        admin1
            .add_source("official", &reg.repository(), Some(&reg.index_url()))
            .await
            .expect("add src");
        admin1
            .sync_plugins(&PluginSyncRequest {
                source: None,
                force: true,
                mark_seen: true,
            })
            .await
            .expect("sync + mark seen");
        d1.stop();
    }

    // 核查 zenpie 网关停机刷盘后的 keypool-health.json 绝不含明文密钥且保留冷却/失效记录
    let health_raw = fs::read_to_string(dirs.keypool_health_path()).expect("read health");
    assert!(!health_raw.contains("sk-live-secret-key"));
    assert!(health_raw.contains("cooldown") && health_raw.contains("invalid"));

    // --- 模拟全部重启 ---
    // A. desktop.json 完整恢复
    let (loaded_prefs, q) = DesktopPrefs::load(&dirs.config);
    assert!(q.is_none());
    assert_eq!(loaded_prefs.theme_mode(), ThemeMode::Dark);
    assert_eq!(loaded_prefs.resolve_page(&[]), PageId::Plugins);
    assert_eq!(loaded_prefs.plugin_section, PluginSection::Marketplace);

    // B. agent-sync-state.json 完整恢复
    let agent_host2 = LocalHost::open_with_dirs(dirs.clone(), FsLocalProbe::new(&fake_user_home))
        .expect("reopen local host");
    let restored_sync = agent_host2
        .agent_sync_state("agent-codex")
        .expect("restored agent sync state");
    assert_eq!(restored_sync.last_snapshot_id, snap_id);

    // C. 重启真实 zenpie serve 进程 #2：恢复 KeyPool 冷却/失效、JSONL 历史日志、索引缓存与已读基线
    let d2 = Daemon::start(world.root(), &DaemonOptions::default());
    let client2 = d2.admin_client();

    let pools = client2.keypools().await.expect("keypools");
    let openai = pools
        .iter()
        .find(|p| p.plugin == "provider-std" && p.pool == "openai")
        .expect("openai pool");
    assert_eq!(
        openai.keys.iter().find(|k| k.id == k1).expect("k1").health,
        "cooldown"
    );
    assert_eq!(
        openai.keys.iter().find(|k| k.id == k2).expect("k2").health,
        "invalid"
    );

    let logs = client2.logs().await.expect("logs");
    assert!(
        logs.iter()
            .filter(|l| l.message.contains("zenpie 网关已启动"))
            .count()
            >= 2,
        "重启后应从 JSONL 回填上一进程历史启动日志，当前日志数：{}",
        logs.len()
    );

    let catalog = client2
        .plugin_catalog(None, false)
        .await
        .expect("catalog after restart");
    assert_eq!(catalog.plugins.len(), 1);
    assert!(
        !catalog.plugins[0].new_in_registry,
        "已读基线来自 state/discovery-seen.json，重启后不重弹新上架"
    );
    assert_eq!(
        reg.index_hits.load(Ordering::SeqCst),
        1,
        "重启后读 catalog 走本地缓存，外网请求数仍为 1"
    );

    d2.stop();
}

/// E2E-PERSIST-004: L1 扫描快检命中毫秒级完成；任意篡改 plugin.wasm 或 assets/ 字节仍被准确拦截为 PendingConfirmation。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_persist_004_scan_index_fast_path_and_tamper_detection() {
    let world = E2eWorld::new("E2E-PERSIST-004");
    prepare_home_with_ca(world.root());

    let plugin_dir = world.root().join("data/plugins/obs-tamper");
    let mut spec = observer_spec(
        "https://github.com/ZenAppDev/zenpie-plugins",
        "obs-tamper",
        "1.0.0",
    );
    spec.assets
        .insert("note.txt".into(), b"hello-asset-v1".to_vec());
    spec.write_to_dir(&plugin_dir);

    // 1. 验证 ScanIndex 快检命中性能与正确性
    let scan_path = world.root().join("cache/scan-index.json");
    let manifest =
        Manifest::parse(&fs::read_to_string(plugin_dir.join("plugin.toml")).expect("toml"))
            .expect("parse");
    let mut idx = ScanIndex::load(&scan_path);
    let (sha1, hit1) = digest_dir_cached(&plugin_dir, &manifest, &mut idx, false).expect("first");
    assert!(!hit1, "首次扫描应计算全量哈希");
    idx.save(&scan_path).expect("save scan index");

    let mut idx2 = ScanIndex::load(&scan_path);
    let t0 = Instant::now();
    let (sha2, hit2) = digest_dir_cached(&plugin_dir, &manifest, &mut idx2, false).expect("second");
    assert!(hit2, "未变动插件必须命中 scan-index.json");
    assert_eq!(sha1, sha2);
    assert!(t0.elapsed() < Duration::from_millis(50));

    // 2. 启动网关，确认并激活插件
    let d = Daemon::start(world.root(), &DaemonOptions::default());
    let admin = d.admin_client();
    let real_sha = digest_dir(&plugin_dir, &manifest).expect("real sha");
    admin
        .confirm("obs-tamper", &real_sha)
        .await
        .expect("confirm");
    admin.enable("obs-tamper").await.expect("enable");
    let list = admin.plugins().await.expect("plugins");
    assert!(matches!(
        list.iter().find(|p| p.id == "obs-tamper").expect("p").state,
        PluginState::Active { .. }
    ));
    d.stop();

    // 3. 篡改 assets/note.txt 同长度字节后重启网关：快检必须失效并重新算哈希，Stage 2 拦截为 PendingConfirmation
    std::thread::sleep(Duration::from_millis(20));
    fs::write(plugin_dir.join("assets/note.txt"), b"hello-asset-v2").expect("tamper asset");

    let d2 = Daemon::start(world.root(), &DaemonOptions::default());
    let list2 = d2
        .admin_client()
        .plugins()
        .await
        .expect("plugins after tamper");
    let tampered = list2.iter().find(|p| p.id == "obs-tamper").expect("p");
    assert!(
        matches!(tampered.state, PluginState::PendingConfirmation { .. }),
        "篡改 assets/ 字节必须被 Stage 2 拦截为 PendingConfirmation，实际：{:?}",
        tampered.state
    );
    d2.stop();
}

/// E2E-PERSIST-005: 内容寻址归档缓存命中零下载；缓存包被破坏后自动清理并安全重新下载校验。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_persist_005_package_cache_hit_and_corrupt_self_heal() {
    let world = E2eWorld::new("E2E-PERSIST-005");
    let up = Upstream::start_tls().await;
    let reg = FakeRegistry::new(&up, "/ZenAppDev/zenpie-plugins", Duration::ZERO);
    let pkg_sha = reg.publish(&observer_spec(&reg.repository(), "obs-pkg", "1.0.0"));

    prepare_home_with_ca(world.root());
    let d = Daemon::start(world.root(), &DaemonOptions::default());
    let admin = d.admin_client();
    let _ = admin.remove_source("official").await;
    admin
        .add_source("official", &reg.repository(), Some(&reg.index_url()))
        .await
        .expect("add source");

    // 第 1 次 preview：回源下载并写入 cache/packages/<sha256>.zenpie-plugin
    let diff1 = admin
        .install_preview("obs-pkg", Some("official"))
        .await
        .expect("preview 1");
    assert_eq!(diff1.package_sha256, pkg_sha);
    assert_eq!(reg.pkg_hits.load(Ordering::SeqCst), 1);
    let cached_pkg = world
        .root()
        .join(format!("cache/packages/{pkg_sha}.zenpie-plugin"));
    assert!(cached_pkg.is_file());

    // 第 2 次 preview：直接命中内容寻址归档缓存（下载计数保持 1，+0 下载）
    let diff2 = admin
        .install_preview("obs-pkg", Some("official"))
        .await
        .expect("preview 2");
    assert_eq!(diff2.new_combined_sha256, diff1.new_combined_sha256);
    assert_eq!(
        reg.pkg_hits.load(Ordering::SeqCst),
        1,
        "同 SHA-256 二次预览必须直接命中 cache/packages/ 零下载"
    );

    // 人为破坏本地归档缓存字节 → 第 3 次 preview 自动检测哈希不匹配、删除坏缓存并安全重新下载校验
    fs::write(&cached_pkg, b"corrupted archive bytes").expect("corrupt cache pkg");
    let diff3 = admin
        .install_preview("obs-pkg", Some("official"))
        .await
        .expect("preview 3 after corrupt");
    assert_eq!(diff3.package_sha256, pkg_sha);
    assert_eq!(
        reg.pkg_hits.load(Ordering::SeqCst),
        2,
        "破坏缓存包后必须自动剔除并重新安全下载校验"
    );
    d.stop();
}

/// E2E-PERSIST-006: 分级损坏自愈（cache 静默重建 / desktop.json 备份回退 / gateway.json 严格 fail-closed）与清理缓存安全性。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_persist_006_graded_self_heal_and_safe_clear_cache() {
    let world = E2eWorld::new("E2E-PERSIST-006");
    let dirs = Dirs::under(world.root());
    dirs.ensure().expect("ensure");

    // 1. cache/ 损坏静默删除重建
    let bad_cache = dirs.cache.join("discovery/official.json");
    zenpie_x::atomic_write(&bad_cache, b"{corrupt cache json").expect("write bad cache");
    let bad_scan = dirs.scan_index_path();
    zenpie_x::atomic_write(&bad_scan, b"{corrupt scan").expect("write bad scan");
    assert!(ScanIndex::load(&bad_scan).entries.is_empty());
    assert!(!bad_scan.exists(), "损坏的 scan-index.json 应被静默删除");

    // 2. config/desktop.json 损坏备份 .corrupt.<ts> 并回退安全默认
    let desktop_cfg = dirs.desktop_config_path();
    fs::write(&desktop_cfg, b"{broken desktop prefs").expect("write bad desktop");
    let (prefs, backup) = DesktopPrefs::load(&dirs.config);
    let backup_path = backup.expect("desktop.json 损坏必须留证备份");
    assert!(backup_path.is_file());
    assert_eq!(prefs.theme_mode(), ThemeMode::Light);
    assert_eq!(prefs.plugin_section, PluginSection::Installed);

    // 3. data/gateway.json 密文损坏必须严格 fail-closed
    let master = test_master_key();
    let bad_gw_path = world.root().join("bad-gateway.json");
    let mut cfg = GatewayConfig::default();
    cfg.add_pool_key(
        &master,
        "provider-std",
        "openai",
        NewPoolKey {
            label: "k",
            secret: "sk-real-secret",
            weight: 1,
            priority: 0,
        },
    )
    .expect("add key");
    cfg.save(&bad_gw_path).expect("save");
    let tampered_gw = fs::read_to_string(&bad_gw_path)
        .expect("read")
        .replace("enc:v1:", "enc:v1:corrupted");
    fs::write(&bad_gw_path, tampered_gw).expect("tamper gw");
    assert!(
        GatewayConfig::load(&bad_gw_path, &master).is_err(),
        "data/gateway.json 密文损坏必须严格 fail-closed 拒绝加载"
    );

    // 4. 一键清理缓存：仅清空 cache/，严格保留已装插件、凭据、desktop.json 与 state/discovery-seen.json
    let up = Upstream::start_tls().await;
    let reg = FakeRegistry::new(&up, "/ZenAppDev/zenpie-plugins", Duration::ZERO);
    reg.publish(&observer_spec(&reg.repository(), "obs-keep", "1.0.0"));

    prepare_home_with_ca(world.root());
    observer_spec(&reg.repository(), "obs-keep", "1.0.0")
        .write_to_dir(&dirs.plugins().join("obs-keep"));
    prefs.save(&dirs.config).expect("save clean desktop.json");

    let d = Daemon::start(world.root(), &DaemonOptions::default());
    let admin = d.admin_client();
    let _ = admin.remove_source("official").await;
    admin
        .add_source("official", &reg.repository(), Some(&reg.index_url()))
        .await
        .expect("add source");
    admin
        .sync_plugins(&PluginSyncRequest {
            source: None,
            force: true,
            mark_seen: true,
        })
        .await
        .expect("sync");
    // 再写入一个归档缓存确保 cache_bytes > 0
    zenpie_x::atomic_write(
        &dirs.packages_cache_dir().join("dummy.zenpie-plugin"),
        &[b'z'; 4096],
    )
    .expect("dummy pkg");

    let before = admin.storage_stats().await.expect("stats before");
    assert!(before.cache_bytes >= 4096);

    let cleared = admin.clear_cache().await.expect("clear cache");
    assert!(cleared.freed_bytes >= 4096);

    let after = admin.storage_stats().await.expect("stats after");
    assert_eq!(after.cache_bytes, 0);

    // 验证真源与已读基线毫发无损
    assert!(dirs.plugins().join("obs-keep/plugin.toml").is_file());
    assert!(dirs.data.join("gateway.json").is_file());
    assert!(dirs.desktop_config_path().is_file());
    assert!(dirs.discovery_seen_path().is_file());

    // 重新同步后，已读基线依然有效（obs-keep 已安装且已在 discovery-seen.json，不重弹新上架）
    let synced = admin
        .sync_plugins(&PluginSyncRequest {
            source: None,
            force: true,
            mark_seen: false,
        })
        .await
        .expect("resync after clear");
    assert_eq!(synced.new, 0);
    d.stop();
}
