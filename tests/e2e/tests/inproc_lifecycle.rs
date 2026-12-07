//! Layer A（`inproc`）：从磁盘到上线的完整生命周期——Stage 0–2 守门之后，由 `Loader` 走完 Stage 3–7。
//!
//! 场景目录对照见 `docs/architecture/06-e2e-testing.md` §2.2（`E2E-LOADER-007`、`E2E-LOADER-010`、
//! `E2E-LOADER-011`）。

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
    let payload = serde_json::to_vec(&json!({"query": {"endpoint": SEARCH_URL}})).expect("json");
    bus.invoke(&CallContext::host(), Slot::Websearch, "search", &payload)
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
    let spec = wasm_spec("websearch-hub", Slot::Websearch)
        .activation(Activation::Eager)
        .allow_hosts(&["search.example.com"]);
    let dir = world.given_plugin(spec.clone());
    let boot = boot_ready(&mut world, &["websearch-hub"]);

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
        search_services(&http, "websearch-hub"),
    )
    .with_drain_limit(Duration::from_secs(5));
    let gen1 = loader
        .activate(&dir, &candidate(&boot, "websearch-hub"))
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
    let cand2 = candidate(&boot2, "websearch-hub");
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
    assert_eq!(bus.active(Slot::Websearch).expect("active").generation, 2);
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
        .reload(&dir, &candidate(&boot3, "websearch-hub"))
        .await
        .expect_err("损坏的新一代必须被拒");
    assert_eq!(err.code(), "wasm_compile_failed");
    assert_eq!(
        bus.active(Slot::Websearch).expect("active").generation,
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
    let dir = world.given_plugin(
        wasm_spec("websearch-hub", Slot::Websearch).allow_hosts(&["search.example.com"]),
    );
    let boot = boot_ready(&mut world, &["websearch-hub"]);
    let http = FakeHttp::new();
    http.respond_always(SEARCH_URL, FakeResponse::ok("{\"ok\":true}"));
    let bus = Arc::new(SlotBus::new());
    let loader = Loader::new(
        WasmRuntime::default(),
        Arc::clone(&bus),
        search_services(&http, "websearch-hub"),
    );

    let info = loader
        .activate(&dir, &candidate(&boot, "websearch-hub"))
        .await
        .expect("activate");
    assert!(!info.instantiated);
    assert_eq!(
        loader.runtime().compiles(),
        0,
        "Dormant 不编译、不分配运行时内存"
    );
    assert!(!bus.active(Slot::Websearch).expect("route").instantiated);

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

    // Then：只隔离 crashy，steady 正常上线
    let err = loader
        .activate(&bad_dir, &candidate(&boot, "crashy"))
        .await
        .expect_err("隔离");
    assert_eq!(err.code(), "quarantined");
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

    // 修复：清除安全模式、解除隔离后恢复
    assert!(guard.clear_safe_mode().expect("clear"));
    assert!(guard.release("crashy").expect("release"));
    loader
        .activate(&good_dir, &candidate(&boot, "steady"))
        .await
        .expect("恢复");
    loader
        .activate(&bad_dir, &candidate(&boot, "crashy"))
        .await
        .expect("解除隔离后可加载");
}
