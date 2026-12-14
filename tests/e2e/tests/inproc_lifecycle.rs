//! Layer A（`inproc`）：从磁盘到上线的完整生命周期——Stage 0–2 守门之后，由 `Loader` 走完 Stage 3–7。
//!
//! 用例 `E2E-LOADER-007`、`E2E-LOADER-010`、
//! `E2E-LOADER-011` 以 tests/e2e/tests/ 源码为准，测试规则见 `docs/architecture/05-e2e-testing.md` 的「写测试的规则」一节。

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use serde_json::{Value, json};
use zenpie_core::{KeyId, KeySlot, ManualClock, PoolConfig};
use zenpie_e2e::{
    BootOutcome, E2eWorld, FakeHttp, FakeResponse, GuestVariant, PluginSpec, guest_wasm,
};
use zenpie_host::bus::{CallContext, SlotBus};
use zenpie_host::loader::Loader;
use zenpie_host::probe::CrashGuard;
use zenpie_host::wasm::{HostKeyPools, HostServices, LoadError, WasmRuntime};
use zenpie_host::{Activation, Candidate, PluginKind, Slot};

const SEARCH_URL: &str = "https://search.example.com/q";

fn wasm_spec(id: &str, slot: Slot) -> PluginSpec {
    PluginSpec::new(id, slot).entry_bytes(guest_wasm(GuestVariant::Gateway).to_vec())
}

fn candidate(boot: &BootOutcome, id: &str) -> Candidate {
    boot.candidates
        .iter()
        .find(|c| c.id() == id)
        .cloned()
        .unwrap_or_else(|| panic!("缺少候选 {id}"))
}

fn search_services(http: &FakeHttp, plugin_id: &str) -> HostServices {
    let pools = Arc::new(HostKeyPools::default());
    pools.insert(
        plugin_id,
        "search-main",
        PoolConfig::default(),
        vec![(KeySlot::new(KeyId(1)), "sk-test-0001".to_string())],
        Arc::new(ManualClock::new()),
    );
    HostServices {
        http: Some(http.transport()),
        keypools: Some(pools),
        ..HostServices::default()
    }
}

async fn search(bus: &SlotBus) -> Result<Value, String> {
    let payload = serde_json::to_vec(
        &json!({"ctx": {}, "tool-id": "web_search", "args": {"endpoint": SEARCH_URL}}),
    )
    .expect("json");
    bus.invoke(&CallContext::host(), Slot::Mcp, "call-tool", &payload)
        .await
        .map(|b| serde_json::from_slice(&b).expect("json"))
        .map_err(|e| e.to_string())
}

fn boot_ready(world: &mut E2eWorld, ids: &[&str]) -> BootOutcome {
    world.given_active(ids);
    world.given_trusted(ids);
    let boot = world.when_boot_gate();
    for id in ids {
        assert!(
            boot.ready_ids().contains(id),
            "{id} 必须通过 Stage 2：{:?}",
            boot.gate
        );
    }
    boot
}

/// E2E-LOADER-010: 独占插件热重载——旁路构建新一代后原子切流，旧代在途请求零丢失跑完，
/// 排空后旧代 `Module` 100% 释放；构建失败的新一代不切流，旧代继续服务。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_loader_010_hot_reload_drains_and_frees_old_generation() {
    let mut world = E2eWorld::new("E2E-LOADER-010");
    let spec = wasm_spec("mcp-hub", Slot::Mcp)
        .activation(Activation::Eager)
        .allow_hosts(&["search.example.com"]);
    let dir = world.given_plugin(spec.clone());
    let boot = boot_ready(&mut world, &["mcp-hub"]);

    let http = FakeHttp::new();
    let slow: Vec<Bytes> = vec![Bytes::from_static(b"{\"v\":"), Bytes::from_static(b"1}")];
    http.respond_once(
        SEARCH_URL,
        FakeResponse::stream(slow, Duration::from_millis(300)),
    );
    http.respond_always(SEARCH_URL, FakeResponse::ok("{\"v\":2}"));
    let bus = Arc::new(SlotBus::new());
    let loader = Loader::new(
        WasmRuntime::default(),
        Arc::clone(&bus),
        search_services(&http, "mcp-hub"),
    )
    .with_drain_limit(Duration::from_secs(5));
    let gen1 = loader
        .activate(&dir, &candidate(&boot, "mcp-hub"))
        .await
        .expect("activate");
    assert!(gen1.instantiated, "eager 插件上线即实例化");

    // Given：旧代上有一个慢请求在途
    let inflight = {
        let bus = Arc::clone(&bus);
        tokio::spawn(async move { search(&bus).await })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;

    // When：换一个新包（assets 变化 → 新摘要）并热重载
    world.when_replace_plugin_preserving_data(spec.clone().asset("version.txt", "2"));
    let boot2 = world.when_boot_gate();
    let cand2 = candidate(&boot2, "mcp-hub");
    assert_ne!(cand2.sha256, gen1.sha256);
    let reload = loader.reload(&dir, &cand2);
    let new_request = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        search(&bus).await
    };
    let (report, fresh) = tokio::join!(reload, new_request);
    let report = report.expect("reload");

    // Then：新请求落到新代，旧代在途请求完整跑完
    assert_eq!(fresh.expect("新代服务")["upstream"], json!({"v": 2}));
    assert_eq!(
        inflight.await.expect("join").expect("旧代在途请求不丢")["upstream"],
        json!({"v": 1})
    );
    assert!(report.drained);
    assert!(report.new_generation > report.old_generation);
    assert_eq!(bus.active(Slot::Mcp).expect("active").generation, 2);
    assert_eq!(loader.cached_modules(), 1, "旧摘要的编译缓存必须清掉");
    let weak = report.old_module.expect("旧代模块");
    for _ in 0..100 {
        if !weak.is_alive() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!weak.is_alive(), "Wasm 旧代排空后必须 100% 释放");

    // 构建失败（模块损坏）的新一代不切流
    world.when_replace_plugin_preserving_data(spec.clone().entry_bytes(b"\0asm-garbage".to_vec()));
    let boot3 = world.when_boot_gate();
    let err = loader
        .reload(&dir, &candidate(&boot3, "mcp-hub"))
        .await
        .expect_err("损坏的新一代必须被拒");
    assert_eq!(err.code(), "wasm_compile_failed");
    assert_eq!(
        bus.active(Slot::Mcp).expect("active").generation,
        2,
        "失败不切流"
    );
    assert!(search(&bus).await.is_ok(), "旧代继续服务");
}

/// E2E-LOADER-007（Stage 3）：`lazy` 插件上线只登记 Dormant 路由；并发首次命中 single-flight，
/// 只编译、只实例化一次。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_loader_007_lazy_dormant_and_single_flight() {
    let mut world = E2eWorld::new("E2E-LOADER-007-lazy");
    let dir =
        world.given_plugin(wasm_spec("mcp-hub", Slot::Mcp).allow_hosts(&["search.example.com"]));
    let boot = boot_ready(&mut world, &["mcp-hub"]);
    let http = FakeHttp::new();
    http.respond_always(SEARCH_URL, FakeResponse::ok("{\"ok\":true}"));
    let bus = Arc::new(SlotBus::new());
    let loader = Loader::new(
        WasmRuntime::default(),
        Arc::clone(&bus),
        search_services(&http, "mcp-hub"),
    );

    let info = loader
        .activate(&dir, &candidate(&boot, "mcp-hub"))
        .await
        .expect("activate");
    assert!(!info.instantiated);
    assert_eq!(
        loader.runtime().compiles(),
        0,
        "Dormant 不编译、不分配运行时内存"
    );
    assert!(!bus.active(Slot::Mcp).expect("route").instantiated);

    let calls: Vec<_> = (0..8)
        .map(|_| {
            let bus = Arc::clone(&bus);
            tokio::spawn(async move { search(&bus).await })
        })
        .collect();
    for c in calls {
        c.await.expect("join").expect("search");
    }
    assert_eq!(loader.runtime().compiles(), 1, "并发首次命中只编译一次");
    assert!(loader.loaded()[0].instantiated);
}

/// Stage 3 前置守门：扫描之后被篡改的包、`rust-dylib`（Track B 未落地）均拒绝上线；
/// 多例槽位插件经 `Loader::plugin` 取用。
#[tokio::test]
async fn e2e_loader_preflight_rejects_tampering_and_unsupported_kinds() {
    let mut world = E2eWorld::new("E2E-LOADER-preflight");
    let dir = world.given_plugin(wasm_spec("observer-ledger", Slot::Observer));
    let dylib_dir = world
        .given_plugin(PluginSpec::new("native-thing", Slot::Provider).kind(PluginKind::RustDylib));
    let boot = boot_ready(&mut world, &["observer-ledger", "native-thing"]);
    let loader = Loader::new(
        WasmRuntime::default(),
        Arc::new(SlotBus::new()),
        HostServices::default(),
    );

    let err = loader
        .activate(&dylib_dir, &candidate(&boot, "native-thing"))
        .await
        .expect_err("Track B 未落地");
    assert_eq!(err.code(), "unsupported_kind");

    // 多例插件
    loader
        .activate(&dir, &candidate(&boot, "observer-ledger"))
        .await
        .expect("activate");
    let plugin = loader.plugin("observer-ledger").await.expect("plugin");
    let out = plugin
        .call(
            &CallContext::host(),
            "observer",
            "on-event",
            br#"{"event-type":"echo","payload":7}"#.to_vec(),
        )
        .await
        .expect("call")
        .into_result()
        .expect("ok");
    assert_eq!(out, json!(7));
    assert!(loader.deactivate("observer-ledger").await);
    assert!(loader.loaded().is_empty());
    assert_eq!(loader.cached_modules(), 0);

    // 篡改：Stage 1 之后改动 plugin.wasm
    let mut wasm = guest_wasm(GuestVariant::Gateway).to_vec();
    wasm.push(0);
    std::fs::write(dir.join("plugin.wasm"), wasm).expect("tamper");
    let err = loader
        .activate(&dir, &candidate(&boot, "observer-ledger"))
        .await
        .expect_err("篡改必须被拒");
    assert!(matches!(err, LoadError::DigestMismatch { .. }), "{err}");
}

/// E2E-LOADER-011: 初始化崩溃残留探针 → 下次启动精确隔离该 `(id, sha256)`；
/// 60 秒内 3 次非正常退出 → 全局安全模式，跳过全部插件直到显式清除。
#[tokio::test]
async fn e2e_loader_011_crash_probe_quarantine_and_safe_mode() {
    let mut world = E2eWorld::new("E2E-LOADER-011");
    let bad_dir = world.given_plugin(wasm_spec("crashy", Slot::Observer));
    let good_dir = world.given_plugin(wasm_spec("steady", Slot::Observer));
    let boot = boot_ready(&mut world, &["crashy", "steady"]);
    let state: PathBuf = world.state_dir().to_path_buf();
    let t0 = SystemTime::now();

    // Given：上次运行在初始化 crashy 时进程死掉（探针留在磁盘）
    {
        let guard = CrashGuard::open(&state).expect("open");
        guard.startup(t0).expect("startup");
        let probe = guard
            .begin_loading("crashy", "0.1.0", &candidate(&boot, "crashy").sha256)
            .expect("probe");
        std::mem::forget(probe);
    }

    // When：下次启动
    let guard = Arc::new(CrashGuard::open(&state).expect("open"));
    let report = guard.startup(t0 + Duration::from_secs(5)).expect("startup");
    assert_eq!(
        report
            .newly_quarantined
            .as_ref()
            .map(|q| q.plugin_id.as_str()),
        Some("crashy")
    );
    assert!(report.safe_mode.is_none());
    let loader = Loader::new(
        WasmRuntime::default(),
        Arc::new(SlotBus::new()),
        HostServices::default(),
    )
    .with_crash_guard(Arc::clone(&guard));

    // Then：沙箱 Wasm 插件不会导致宿主进程崩溃，Loader::preflight 会自动释放遗留隔离记录并自愈上线；
    // steady 与 crashy 均正常上线且不残留探针
    assert!(guard.is_quarantined("crashy", &candidate(&boot, "crashy").sha256));
    loader
        .activate(&bad_dir, &candidate(&boot, "crashy"))
        .await
        .expect("Wasm 插件遗留隔离应自动自愈释放");
    assert!(
        !guard.is_quarantined("crashy", &candidate(&boot, "crashy").sha256),
        "自愈后应清除 Wasm 隔离记录"
    );
    loader
        .activate(&good_dir, &candidate(&boot, "steady"))
        .await
        .expect("steady 不受影响");
    assert!(
        !state.join("loading-probe.json").exists(),
        "成功初始化后不残留探针"
    );

    // 连续两次非正常退出（加上上面那次，共 3 次 / 60 秒）→ 安全模式
    let mut last = None;
    for secs in [10, 20] {
        let g = CrashGuard::open(&state).expect("open");
        last = Some(g.startup(t0 + Duration::from_secs(secs)).expect("startup"));
    }
    let state_now = last.expect("report").safe_mode.expect("进入安全模式");
    assert_eq!(state_now.crashes_ms.len(), 3);
    let guard = Arc::new(CrashGuard::open(&state).expect("open"));
    let loader = Loader::new(
        WasmRuntime::default(),
        Arc::new(SlotBus::new()),
        HostServices::default(),
    )
    .with_crash_guard(Arc::clone(&guard));
    let err = loader
        .activate(&good_dir, &candidate(&boot, "steady"))
        .await
        .expect_err("安全模式");
    assert_eq!(err.code(), "safe_mode");

    // 修复：清除安全模式后恢复加载
    assert!(guard.clear_safe_mode().expect("clear"));
    loader
        .activate(&good_dir, &candidate(&boot, "steady"))
        .await
        .expect("恢复");
    loader
        .activate(&bad_dir, &candidate(&boot, "crashy"))
        .await
        .expect("清除安全模式后可加载");
}

/// 并发 Barrier 回归测试：`Loader::reload` 切流后，旧代在途请求排空期迟到的 `mem.*` 写回被围栏静默拦截，
/// 既不污染新一代内存表，又保留持久化键（`state.json`）正常完成；`deactivate` 同步清空 `mem.*`。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn loader_reload_and_deactivate_fence_blocks_stale_old_gen_volatile_writes() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::Notify;
    use zenpie_host::wasm::{
        Body, DirStorage, HttpTransport, InboundResponse, OutboundRequest, PluginStorage,
    };

    struct GateHttp {
        entered: Arc<Notify>,
        release: Arc<Notify>,
        calls: AtomicUsize,
    }
    impl HttpTransport for GateHttp {
        fn send(
            &self,
            _req: OutboundRequest,
        ) -> zenpie_host::bus::BoxFuture<
            'static,
            Result<InboundResponse, zenpie_host::bus::PluginError>,
        > {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            let entered = Arc::clone(&self.entered);
            let release = Arc::clone(&self.release);
            Box::pin(async move {
                if n == 0 {
                    entered.notify_one();
                    release.notified().await;
                }
                Ok(InboundResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: Body::from_bytes(b"ok".to_vec()),
                })
            })
        }
    }

    let mut world = E2eWorld::new("E2E-RELOAD-MEM-FENCE");
    let spec = wasm_spec("fence-obs", Slot::Observer)
        .activation(Activation::Eager)
        .with_storage(true)
        .allow_hosts(&["gate.example.com"]);
    let dir = world.given_plugin(spec.clone());
    let boot = boot_ready(&mut world, &["fence-obs"]);

    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let http = Arc::new(GateHttp {
        entered: Arc::clone(&entered),
        release: Arc::clone(&release),
        calls: AtomicUsize::new(0),
    });
    let storage = Arc::new(DirStorage::new(world.plugins_dir()));
    let loader = Arc::new(
        Loader::new(
            WasmRuntime::default(),
            Arc::new(SlotBus::new()),
            HostServices {
                http: Some(http),
                storage: Some(storage.clone()),
                ..HostServices::default()
            },
        )
        .with_drain_limit(Duration::from_secs(5)),
    );

    loader
        .activate(&dir, &candidate(&boot, "fence-obs"))
        .await
        .expect("activate gen1");
    let gen1_plugin = loader.plugin("fence-obs").await.expect("gen1");
    storage
        .write("fence-obs", "mem.old_before_reload", b"v1")
        .expect("seed old mem");

    // 1. 启动旧代在途请求，确定性停在 http-send 挂起点
    let inflight = tokio::spawn(async move {
        gen1_plugin
            .call(
                &CallContext::host(),
                "observer",
                "on-event",
                serde_json::to_vec(&json!({
                    "event-type": "http-then-storage",
                    "payload": {
                        "req": {"method": "GET", "url": "https://gate.example.com/hold", "headers": []},
                        "writes": [
                            {"key": "mem.stale", "value": "gen1"},
                            {"key": "mem.fresh", "value": "clobbered"},
                            {"key": "state.json", "value": "persisted"}
                        ]
                    }
                }))
                .expect("json"),
            )
            .await
            .expect("call")
            .into_result()
            .expect("ok")
    });
    entered.notified().await;

    // 2. 触发热重载到新一代，并立刻让新一代写入 mem.fresh = "gen2"
    world.when_replace_plugin_preserving_data(spec.clone().asset("gen.txt", "2"));
    let boot2 = world.when_boot_gate();
    let cand2 = candidate(&boot2, "fence-obs");
    let report = loader.reload(&dir, &cand2).await.expect("reload");
    assert!(report.drained);
    assert_eq!(
        storage
            .read("fence-obs", "mem.old_before_reload")
            .expect("cleared"),
        None,
        "重载必须清空旧代 mem.* 键"
    );

    let gen2_plugin = loader.plugin("fence-obs").await.expect("gen2");
    gen2_plugin
        .call(
            &CallContext::host(),
            "observer",
            "on-event",
            serde_json::to_vec(&json!({
                "event-type": "storage",
                "payload": {"op": "write", "key": "mem.fresh", "value": "gen2"}
            }))
            .expect("json"),
        )
        .await
        .expect("gen2 write")
        .into_result()
        .expect("ok");

    // 3. 放行旧代在途请求继续写回 mem.stale / mem.fresh / state.json
    release.notify_one();
    let _ = inflight.await.expect("join gen1");

    assert_eq!(
        storage.read("fence-obs", "mem.stale").expect("read stale"),
        None,
        "旧代迟到的 mem.* 写回必须被围栏拦截"
    );
    assert_eq!(
        storage.read("fence-obs", "mem.fresh").expect("read fresh"),
        Some(b"gen2".to_vec()),
        "新一代 mem.* 不得被旧代覆盖"
    );
    assert_eq!(
        storage.read("fence-obs", "state.json").expect("read disk"),
        Some(b"persisted".to_vec()),
        "持久化键仍正常落盘"
    );

    // 4. 停用插件后清空全部 mem.*
    assert!(loader.deactivate("fence-obs").await);
    assert_eq!(
        storage
            .read("fence-obs", "mem.fresh")
            .expect("after deactivate"),
        None
    );
}
