use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use zenpie_abi::core::pack_ptr_len;

use super::metadata_cache::{
    MetadataCache, MetadataCacheEntry, RecordingSettings, normalize_args_hash,
};
use super::*;
use crate::wasm::{
    DEFAULT_IDLE_RECLAIM, DEFAULT_LAZY_MODULE_EVICT_AFTER, MAX_POOLED_INSTANCE_MEMORY_BYTES,
    MemorySettings, RuntimeConfig,
};

fn write_plugin_dir(
    root: &Path,
    id: &str,
    slot: &str,
    activation: &str,
    wasm: &[u8],
) -> (PathBuf, Candidate) {
    let dir = root.join(id);
    std::fs::create_dir_all(&dir).expect("mkdir plugin");
    let cardinality = match slot {
        "router" | "protocol" | "mcp" | "skills" => "exclusive",
        _ => "multi",
    };
    let manifest_toml = format!(
        r#"
schema_version = 1
id = "{id}"
name = "{id}"
version = "0.1.0"
abi_version = "1.0"
kind = "wasm"
activation = "{activation}"
repository = "https://github.com/example/{id}"
description = "test fixture {id}"

[[modules]]
slot = "{slot}"
name = "default"
cardinality = "{cardinality}"
"#
    );
    std::fs::write(dir.join("plugin.toml"), &manifest_toml).expect("write manifest");
    std::fs::write(dir.join("plugin.wasm"), wasm).expect("write wasm");
    let manifest = Manifest::parse(&manifest_toml).expect("parse manifest");
    let sha256 = digest_dir(&dir, &manifest).expect("digest");
    let candidate = Candidate {
        manifest,
        sha256,
        source: "test".into(),
    };
    (dir, candidate)
}

fn build_wat_plugin(
    world: &str,
    exports: &[(&str, &str)],
    extra_wat: &str,
    memory_grow_pages: u32,
) -> Vec<u8> {
    let abi =
        format!(r#"{{"abi":"1.0","wit":"zenpie:plugin@1.0.0","worlds":["{world}"],"sdk":"wat"}}"#);
    let mut data_sections = String::new();
    let mut func_sections = String::new();
    let mut offset = 2048u32;
    for (idx, (export_name, json_payload)) in exports.iter().enumerate() {
        let bytes = json_payload.as_bytes();
        let escaped: String = bytes.iter().map(|b| format!("\\{b:02x}")).collect();
        let packed = pack_ptr_len(offset, bytes.len() as u32);
        let grow = if idx == 0 && memory_grow_pages > 0 {
            format!("(drop (memory.grow (i32.const {memory_grow_pages})))")
        } else {
            String::new()
        };
        data_sections.push_str(&format!("  (data (i32.const {offset}) \"{escaped}\")\n"));
        func_sections.push_str(&format!(
            "  (func (export \"{export_name}\") (param i32 i32) (result i64) {grow} i64.const {packed})\n"
        ));
        offset += bytes.len() as u32 + 64;
    }
    let wat = format!(
        r#"(module
  (@custom "zenpie:abi" "{abi_escaped}")
  {extra_wat}
  (memory (export "memory") 1)
{data_sections}
  (func (export "zenpie_alloc") (param i32 i32) (result i32) i32.const 512)
  (func (export "zenpie_free") (param i32 i32 i32))
{func_sections}
)"#,
        abi_escaped = abi.replace('"', "\\\"")
    );
    wat::parse_str(&wat).unwrap_or_else(|e| panic!("invalid wat: {e}\n{wat}"))
}

fn provider_wasm(payload: &str, memory_grow_pages: u32) -> Vec<u8> {
    build_wat_plugin(
        "provider-plugin",
        &[
            ("zenpie:plugin/provider@1.0.0#list-providers", payload),
            ("zenpie:plugin/provider@1.0.0#authorize", r#"{"ok":{}}"#),
            ("zenpie:plugin/provider@1.0.0#finish", r#"{"ok":{}}"#),
            ("zenpie:plugin/provider@1.0.0#refresh", r#"{"ok":{}}"#),
            ("zenpie:plugin/provider@1.0.0#models", r#"{"ok":[]}"#),
            ("zenpie:plugin/provider@1.0.0#call", r#"{"ok":{}}"#),
            ("zenpie:plugin/provider@1.0.0#quota", r#"{"ok":{}}"#),
        ],
        "",
        memory_grow_pages,
    )
}

fn tools_wasm(payload: &str) -> Vec<u8> {
    build_wat_plugin(
        "tools-plugin",
        &[
            ("zenpie:plugin/tools@1.0.0#discover-tools", payload),
            ("zenpie:plugin/tools@1.0.0#load-tool-schema", r#"{"ok":{}}"#),
            ("zenpie:plugin/tools@1.0.0#call-tool", r#"{"ok":{}}"#),
        ],
        "",
        0,
    )
}

fn mcp_wasm(payload: &str) -> Vec<u8> {
    build_wat_plugin(
        "mcp-hub-plugin",
        &[
            ("zenpie:plugin/mcp-hub@1.0.0#discover-catalog", payload),
            (
                "zenpie:plugin/mcp-hub@1.0.0#load-tool-schema",
                r#"{"ok":{}}"#,
            ),
            ("zenpie:plugin/mcp-hub@1.0.0#call-tool", payload),
        ],
        "",
        0,
    )
}

#[test]
fn runtime_config_defaults_tighten_idle_reclaim_and_pool_cap() {
    let cfg = RuntimeConfig::default();
    assert_eq!(cfg.default_idle_reclaim, Duration::from_secs(60));
    assert_eq!(cfg.default_idle_reclaim, DEFAULT_IDLE_RECLAIM);
    assert_eq!(cfg.max_pooled_instance_memory_bytes, 4 * 1024 * 1024);
    assert_eq!(
        cfg.max_pooled_instance_memory_bytes,
        MAX_POOLED_INSTANCE_MEMORY_BYTES
    );
    assert_eq!(cfg.lazy_module_evict_after, Duration::from_secs(300));
    assert_eq!(cfg.lazy_module_evict_after, DEFAULT_LAZY_MODULE_EVICT_AFTER);
}

#[tokio::test]
async fn release_drops_instance_exceeding_4mib_and_pools_small_instance() {
    let tmp = tempfile::tempdir().expect("tmp");
    let bus = Arc::new(SlotBus::new());
    let loader = Loader::new(WasmRuntime::default(), bus, HostServices::default());

    // 65 pages = 4.0625 MiB > 4 MiB threshold -> dropped on return to pool.
    let (big_dir, big_cand) = write_plugin_dir(
        tmp.path(),
        "provider-big",
        "provider",
        "lazy",
        &provider_wasm(r#"{"ok":[{"id":"big"}]}"#, 65),
    );
    let (small_dir, small_cand) = write_plugin_dir(
        tmp.path(),
        "provider-small",
        "provider",
        "lazy",
        &provider_wasm(r#"{"ok":[{"id":"small"}]}"#, 0),
    );
    loader
        .activate(&big_dir, &big_cand)
        .await
        .expect("activate big");
    loader
        .activate(&small_dir, &small_cand)
        .await
        .expect("activate small");

    let big = loader.plugin("provider-big").await.expect("load big");
    assert_eq!(big.idle_instances(), 1, "warm_up starts at 1 page <= 4 MiB");
    big.call(
        &CallContext::host(),
        "provider",
        "list-providers",
        b"{}".to_vec(),
    )
    .await
    .expect("call big");
    assert_eq!(
        big.idle_instances(),
        0,
        "instance grown beyond 4 MiB must be dropped instead of pooled"
    );

    let small = loader.plugin("provider-small").await.expect("load small");
    small
        .call(
            &CallContext::host(),
            "provider",
            "list-providers",
            b"{}".to_vec(),
        )
        .await
        .expect("call small");
    assert_eq!(
        small.idle_instances(),
        1,
        "small instance <= 4 MiB stays pooled for reuse"
    );
}

#[tokio::test]
async fn metadata_cache_keeps_lazy_plugins_dormant_and_persists_across_restarts() {
    let tmp = tempfile::tempdir().expect("tmp");
    let cache_path = tmp.path().join("plugin-metadata.json");
    let (prov_dir, prov_cand) = write_plugin_dir(
        tmp.path(),
        "provider-alpha",
        "provider",
        "lazy",
        &provider_wasm(r#"{"ok":[{"id":"alpha","name":"Alpha"}]}"#, 0),
    );
    let (tools_dir, tools_cand) = write_plugin_dir(
        tmp.path(),
        "tools-beta",
        "tools",
        "lazy",
        &tools_wasm(r#"{"ok":{"tools":[{"name":"search"}]}}"#),
    );

    let bus1 = Arc::new(SlotBus::new());
    let loader1 = Loader::new(WasmRuntime::default(), bus1, HostServices::default())
        .with_metadata_cache(cache_path.clone());
    loader1
        .activate(&prov_dir, &prov_cand)
        .await
        .expect("activate provider");
    loader1
        .activate(&tools_dir, &tools_cand)
        .await
        .expect("activate tools");

    let p1 = loader1
        .call_cached_metadata(
            "provider-alpha",
            &CallContext::host(),
            "provider",
            "list-providers",
            b"{}",
        )
        .await
        .expect("list-providers miss");
    assert_eq!(p1, json!([{"id": "alpha", "name": "Alpha"}]));
    assert_eq!(loader1.runtime().compiles(), 1);
    assert_eq!(
        loader1.cached_modules(),
        0,
        "ephemeral metadata probe must not retain compiled WasmModule"
    );
    assert!(
        loader1.loaded().iter().all(|info| !info.instantiated),
        "dormant lazy plugins must remain uninstantiated after metadata probe"
    );

    // Second call hits in-memory cache with zero recompiles.
    let p2 = loader1
        .call_cached_metadata(
            "provider-alpha",
            &CallContext::host(),
            "provider",
            "list-providers",
            b"{}",
        )
        .await
        .expect("list-providers hit");
    assert_eq!(p2, p1);
    assert_eq!(loader1.runtime().compiles(), 1);

    // `discover-tools` strips volatile `now_unix_secs` so repeated ticks hit cache.
    let t1 = loader1
        .call_cached_metadata(
            "tools-beta",
            &CallContext::host(),
            "tools",
            "discover-tools",
            br#"{"ctx":{"now_unix_secs":1000,"available_media_models":[]}}"#,
        )
        .await
        .expect("discover-tools miss");
    assert_eq!(t1, json!({"tools": [{"name": "search"}]}));
    assert_eq!(loader1.runtime().compiles(), 2);

    let t2 = loader1
        .call_cached_metadata(
            "tools-beta",
            &CallContext::host(),
            "tools",
            "discover-tools",
            br#"{"ctx":{"now_unix_secs":9999,"available_media_models":[]}}"#,
        )
        .await
        .expect("discover-tools hit ignoring volatile timestamp");
    assert_eq!(t2, t1);
    assert_eq!(loader1.runtime().compiles(), 2);

    // Changing non-volatile args (available_media_models) invalidates cache.
    let _ = loader1
        .call_cached_metadata(
            "tools-beta",
            &CallContext::host(),
            "tools",
            "discover-tools",
            br#"{"ctx":{"now_unix_secs":9999,"available_media_models":["img/v1"]}}"#,
        )
        .await
        .expect("discover-tools miss on changed models");
    assert_eq!(loader1.runtime().compiles(), 3);

    // Fresh Loader loading persisted cache file gets 0 compiles for both plugins.
    let bus2 = Arc::new(SlotBus::new());
    let loader2 = Loader::new(WasmRuntime::default(), bus2, HostServices::default())
        .with_metadata_cache(cache_path);
    loader2
        .activate(&prov_dir, &prov_cand)
        .await
        .expect("activate provider 2");
    loader2
        .activate(&tools_dir, &tools_cand)
        .await
        .expect("activate tools 2");

    let p3 = loader2
        .call_cached_metadata(
            "provider-alpha",
            &CallContext::host(),
            "provider",
            "list-providers",
            b"{}",
        )
        .await
        .expect("disk cache hit provider");
    assert_eq!(p3, p1);
    assert_eq!(
        loader2.runtime().compiles(),
        0,
        "restarted loader must serve cached metadata with zero Wasm compiles"
    );
}

#[test]
fn metadata_cache_invalidates_when_recorded_settings_or_sha_changes() {
    let settings = Arc::new(MemorySettings::default());
    settings.set("provider-std", "default", json!({"instances": ["a"]}));
    let recorder = RecordingSettings::new(Arc::clone(&settings) as Arc<dyn SettingsProvider>);
    let _ = recorder
        .settings("provider-std", "default", None)
        .expect("read settings");

    let cache = MetadataCache::in_memory();
    let args_hash = normalize_args_hash(b"{}");
    cache.put(
        "provider-std",
        "provider",
        "list-providers",
        MetadataCacheEntry {
            sha256: "sha-v1".into(),
            args_hash: args_hash.clone(),
            settings_deps: recorder.recorded_deps(),
            value: json!([{"id": "a"}]),
        },
    );

    assert_eq!(
        cache.get(
            "provider-std",
            "sha-v1",
            "provider",
            "list-providers",
            &args_hash,
            Some(settings.as_ref()),
        ),
        Some(json!([{"id": "a"}]))
    );
    // SHA mismatch misses cache.
    assert_eq!(
        cache.get(
            "provider-std",
            "sha-v2",
            "provider",
            "list-providers",
            &args_hash,
            Some(settings.as_ref()),
        ),
        None
    );
    // Updating recorded settings misses cache.
    settings.set("provider-std", "default", json!({"instances": ["a", "b"]}));
    assert_eq!(
        cache.get(
            "provider-std",
            "sha-v1",
            "provider",
            "list-providers",
            &args_hash,
            Some(settings.as_ref()),
        ),
        None
    );
    cache.remove_plugin("provider-std");
    assert_eq!(cache.len(), 0);
}

#[tokio::test(start_paused = true)]
async fn cold_eviction_releases_long_idle_lazy_module_and_recompiles_on_next_call() {
    let tmp = tempfile::tempdir().expect("tmp");
    let (mcp_dir, mcp_cand) = write_plugin_dir(
        tmp.path(),
        "mcp-lazy",
        "mcp",
        "lazy",
        &mcp_wasm(r#"{"ok":{"tools":["demo"]}}"#),
    );
    let (eager_dir, eager_cand) = write_plugin_dir(
        tmp.path(),
        "provider-eager",
        "provider",
        "eager",
        &provider_wasm(r#"{"ok":[{"id":"e"}]}"#, 0),
    );

    let bus = Arc::new(SlotBus::new());
    let loader = Loader::new(
        WasmRuntime::default(),
        Arc::clone(&bus),
        HostServices::default(),
    );
    loader
        .activate(&mcp_dir, &mcp_cand)
        .await
        .expect("activate lazy mcp");
    loader
        .activate(&eager_dir, &eager_cand)
        .await
        .expect("activate eager provider");

    assert!(!bus.active(Slot::Mcp).expect("mcp route").instantiated);
    let res = bus
        .invoke(&CallContext::host(), Slot::Mcp, "discover-catalog", b"{}")
        .await
        .expect("first lazy bus invoke");
    assert_eq!(
        serde_json::from_slice::<Value>(&res).expect("json"),
        json!({"tools": ["demo"]})
    );
    assert!(bus.active(Slot::Mcp).expect("mcp route").instantiated);
    assert_eq!(loader.cached_modules(), 2);

    let weak_lazy = loader
        .plugin("mcp-lazy")
        .await
        .expect("plugin")
        .module()
        .downgrade();
    let weak_eager = loader
        .plugin("provider-eager")
        .await
        .expect("eager")
        .module()
        .downgrade();

    // After 61s (> 60s default_idle_reclaim, < 300s lazy_module_evict_after):
    // idle instances are reclaimed, compiled WasmModule stays warm.
    tokio::time::advance(Duration::from_secs(61)).await;
    let reclaimed_step1 = loader.reclaim_idle();
    assert_eq!(reclaimed_step1, 2, "both plugins reclaim 1 idle instance");
    assert!(
        weak_lazy.is_alive(),
        "module stays warm before 300s cold threshold"
    );
    assert!(weak_eager.is_alive());

    // After 301s total (>= 300s lazy_module_evict_after):
    // lazy WasmModule is cold-evicted while eager WasmModule remains resident.
    tokio::time::advance(Duration::from_secs(240)).await;
    let reclaimed_step2 = loader.reclaim_idle();
    assert_eq!(reclaimed_step2, 1, "only lazy plugin cold-evicted");
    assert!(
        !weak_lazy.is_alive(),
        "cold-evicted lazy WasmModule must drop all strong refs"
    );
    assert!(
        weak_eager.is_alive(),
        "eager plugin must never be cold-evicted"
    );
    assert_eq!(loader.cached_modules(), 1);
    assert!(!bus.active(Slot::Mcp).expect("mcp route").instantiated);

    // Subsequent call transparently recompiles and succeeds.
    let res2 = bus
        .invoke(&CallContext::host(), Slot::Mcp, "discover-catalog", b"{}")
        .await
        .expect("re-invoke after cold eviction");
    assert_eq!(
        serde_json::from_slice::<Value>(&res2).expect("json"),
        json!({"tools": ["demo"]})
    );
    assert!(bus.active(Slot::Mcp).expect("mcp route").instantiated);
    assert_eq!(loader.cached_modules(), 2);
}

#[tokio::test]
async fn wasm_plugin_skips_crash_probe_and_auto_heals_stale_quarantine() {
    let tmp = tempfile::tempdir().expect("tmp");
    let state_dir = tmp.path().join("state");
    let (dir, cand) = write_plugin_dir(
        tmp.path(),
        "provider-healed",
        "provider",
        "eager",
        &provider_wasm(r#"{"ok":[{"id":"healed"}]}"#, 0),
    );

    // Simulate a poisoned quarantine entry left over from an older release.
    let guard = Arc::new(crate::probe::CrashGuard::open(&state_dir).expect("open guard"));
    let leaked = guard
        .begin_loading(&cand.manifest.id, &cand.manifest.version, &cand.sha256)
        .expect("probe");
    std::mem::forget(leaked);
    guard
        .startup(std::time::UNIX_EPOCH + Duration::from_secs(1_765_000_000))
        .expect("startup");
    assert!(guard.is_quarantined(&cand.manifest.id, &cand.sha256));

    let bus = Arc::new(SlotBus::new());
    let loader = Loader::new(WasmRuntime::default(), bus, HostServices::default())
        .with_crash_guard(Arc::clone(&guard));

    // Pure-Rust Wasm plugin must self-heal the stale quarantine entry and activate cleanly.
    let loaded = loader
        .activate(&dir, &cand)
        .await
        .expect("wasm plugin auto-heals stale quarantine");
    assert_eq!(loaded.id, "provider-healed");
    assert!(
        !guard.is_quarantined(&cand.manifest.id, &cand.sha256),
        "stale Wasm quarantine entry must be released automatically"
    );
    // And activating a Wasm plugin must not leave any loading-probe-*.json behind.
    let has_probe = std::fs::read_dir(&state_dir)
        .expect("read state dir")
        .flatten()
        .any(|e| {
            e.file_name()
                .to_str()
                .is_some_and(|n| n.starts_with("loading-probe"))
        });
    assert!(!has_probe, "Wasm build must never write loading probes");
}

#[tokio::test(start_paused = true)]
async fn reclaim_activity_notifies_after_insert_and_skips_active_lazy_calls() {
    let tmp = tempfile::tempdir().expect("tmp");
    let (eager_dir, eager_cand) = write_plugin_dir(
        tmp.path(),
        "provider-eager-wake",
        "provider",
        "eager",
        &provider_wasm(r#"{"ok":[{"id":"e"}]}"#, 0),
    );
    let slow_sleep_json = r#"{"ms":10000}"#;
    let slow_sleep_escaped: String = slow_sleep_json
        .as_bytes()
        .iter()
        .map(|b| format!("\\{b:02x}"))
        .collect();
    let slow_ok = r#"{"ok":{"tools":["slow"]}}"#;
    let slow_ok_escaped: String = slow_ok
        .as_bytes()
        .iter()
        .map(|b| format!("\\{b:02x}"))
        .collect();
    let sleep_ptr = 1024u32;
    let sleep_len = slow_sleep_json.len() as u32;
    let ok_ptr = 2048u32;
    let ok_packed = pack_ptr_len(ok_ptr, slow_ok.len() as u32);
    let abi =
        r#"{"abi":"1.0","wit":"zenpie:plugin@1.0.0","worlds":["mcp-hub-plugin"],"sdk":"wat"}"#;
    let slow_wat = format!(
        r#"(module
  (@custom "zenpie:abi" "{abi_escaped}")
  (import "{host_mod}" "sleep-ms" (func $sleep (param i32 i32) (result i64)))
  (memory (export "memory") 1)
  (data (i32.const {sleep_ptr}) "{slow_sleep_escaped}")
  (data (i32.const {ok_ptr}) "{slow_ok_escaped}")
  (func (export "zenpie_alloc") (param i32 i32) (result i32) i32.const 512)
  (func (export "zenpie_free") (param i32 i32 i32))
  (func (export "zenpie:plugin/mcp-hub@1.0.0#discover-catalog") (param i32 i32) (result i64)
    (drop (call $sleep (i32.const {sleep_ptr}) (i32.const {sleep_len})))
    i64.const {ok_packed})
  (func (export "zenpie:plugin/mcp-hub@1.0.0#load-tool-schema") (param i32 i32) (result i64)
    i64.const {ok_packed})
  (func (export "zenpie:plugin/mcp-hub@1.0.0#call-tool") (param i32 i32) (result i64)
    i64.const {ok_packed})
)"#,
        abi_escaped = abi.replace('"', "\\\""),
        host_mod = "zenpie:plugin/host@1.0.0",
    );
    let slow_wasm = wat::parse_str(&slow_wat).expect("parse slow mcp wat");
    let (lazy_dir, lazy_cand) =
        write_plugin_dir(tmp.path(), "mcp-slow-lazy", "mcp", "lazy", &slow_wasm);

    let cfg = RuntimeConfig {
        default_idle_reclaim: Duration::from_secs(2),
        lazy_module_evict_after: Duration::from_secs(5),
        ..RuntimeConfig::default()
    };
    let bus = Arc::new(SlotBus::new());
    let loader = Arc::new(Loader::new(
        WasmRuntime::new(cfg),
        Arc::clone(&bus),
        HostServices::default(),
    ));

    // 1. Eager activate must notify reclaimer AFTER inserting into self.plugins.
    assert!(loader.next_reclaim_delay().is_none());
    let l1 = Arc::clone(&loader);
    let wake_on_activate = tokio::spawn(async move {
        l1.wait_for_reclaim_activity().await;
        l1.next_reclaim_delay()
    });
    tokio::task::yield_now().await;
    loader
        .activate(&eager_dir, &eager_cand)
        .await
        .expect("activate eager");
    let delay_after_activate = wake_on_activate.await.expect("join activate wake");
    assert!(
        delay_after_activate.is_some(),
        "reclaimer must observe non-None delay immediately upon activation wakeup"
    );

    // Reclaim eager idle instance so loader goes back to None, then test reload wakeup ordering.
    tokio::time::advance(Duration::from_secs(3)).await;
    assert_eq!(loader.reclaim_idle(), 1);
    assert!(loader.next_reclaim_delay().is_none());

    let l2 = Arc::clone(&loader);
    let wake_on_reload = tokio::spawn(async move {
        l2.wait_for_reclaim_activity().await;
        l2.next_reclaim_delay()
    });
    tokio::task::yield_now().await;
    loader
        .reload(&eager_dir, &eager_cand)
        .await
        .expect("reload eager");
    let delay_after_reload = wake_on_reload.await.expect("join reload wake");
    assert!(
        delay_after_reload.is_some(),
        "reclaimer must observe non-None delay immediately upon reload wakeup"
    );
    tokio::time::advance(Duration::from_secs(3)).await;
    assert_eq!(loader.reclaim_idle(), 1);
    assert!(loader.next_reclaim_delay().is_none());

    // 2. Long in-flight Lazy call exceeding lazy_module_evict_after must NOT produce a 0ms/10Hz spin.
    loader
        .activate(&lazy_dir, &lazy_cand)
        .await
        .expect("activate lazy");
    assert!(loader.next_reclaim_delay().is_none());

    let bus_call = Arc::clone(&bus);
    let call_task = tokio::spawn(async move {
        bus_call
            .invoke(&CallContext::host(), Slot::Mcp, "discover-catalog", b"{}")
            .await
    });
    // Advance 6s (> 5s lazy_module_evict_after, < 10s sleep-ms) while call is still active.
    tokio::time::advance(Duration::from_secs(6)).await;
    tokio::task::yield_now().await;
    // Consume the stored wakeup emitted by LazyPluginSlot::get_or_try_init.
    loader.wait_for_reclaim_activity().await;
    let lazy_plugin = loader.plugin("mcp-slow-lazy").await.expect("lazy plugin");
    assert_eq!(lazy_plugin.active_calls(), 1);
    assert_eq!(lazy_plugin.idle_instances(), 0);
    assert_eq!(
        loader.next_reclaim_delay(),
        None,
        "in-flight Lazy call with empty pool must not schedule a 0ms/10Hz busy loop"
    );

    // Register reclaimer waiter before call finishes; when woken, active_calls must already be 0.
    let l3 = Arc::clone(&loader);
    let p3 = Arc::clone(&lazy_plugin);
    let wake_on_finish = tokio::spawn(async move {
        l3.wait_for_reclaim_activity().await;
        (p3.active_calls(), l3.next_reclaim_delay())
    });
    tokio::task::yield_now().await;

    tokio::time::advance(Duration::from_secs(5)).await;
    let res = call_task
        .await
        .expect("join slow call")
        .expect("slow call ok");
    assert_eq!(
        serde_json::from_slice::<Value>(&res).expect("json"),
        json!({"tools": ["slow"]})
    );
    let (active_at_wake, delay_at_wake) = wake_on_finish.await.expect("join finish wake");
    assert_eq!(
        active_at_wake, 0,
        "permit must be dropped before notify_activity wakes reclaimer"
    );
    assert!(
        delay_at_wake.is_some(),
        "reclaimer must see idle pooled instance immediately after call completion"
    );
}
