use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use zenpie_agent::LocalHost;
use zenpie_api::{InFlightRequest, ModelPolicyDto, RequestPhase, RequestTrace};
use zenpie_x::dirs::Dirs;

use super::snapshot::{
    apply_inflight_phase_event, build_agent_items_with_traffic, collect_traffic_agents,
    open_local_host_refreshed,
};
use super::worker::{SyncCommand, SyncWorker};
use super::{
    TRAY_CONTEXT_PRESETS, TraySnapshot, TrayStore, format_tray_context_cap,
    matches_context_cap_preset,
};

fn sample_agent_manifest(id: &str, name: &str, module: &str, binary: &str) -> String {
    format!(
        r#"
schema_version = 1
id = "{id}"
name = "{name}"
version = "1.0.0"
abi_version = "1.0"
kind = "declarative"
activation = "lazy"
repository = "https://github.com/example/{id}"
description = "test agent"

[[modules]]
slot = "agent"
name = "{module}"
cardinality = "multi"

[ui]
nav_slot = "none"
layout = "grid_cards"
label = "{name}"

[capabilities]
probe_binaries = ["{binary}"]
"#
    )
}

#[tokio::test]
async fn tray_worker_reloads_agents_enabled_and_synced_in_main_window_on_unidle() {
    let tmp = tempfile::tempdir().expect("tmp");
    let dirs = Dirs::under(tmp.path());
    dirs.ensure().expect("dirs");

    let store = TrayStore::new(TraySnapshot::default());
    let changed = Arc::new(AtomicU64::new(0));
    let changed_c = Arc::clone(&changed);

    // Start tray worker in idle mode before any agent plugins exist on disk.
    let mut worker = SyncWorker::new(
        store.clone(),
        dirs.clone(),
        true,
        true,
        Arc::new(move || {
            changed_c.fetch_add(1, Ordering::SeqCst);
        }),
        None,
    );
    worker.user_paused = false;
    worker.ensure_fresh_host(false).await;
    assert!(worker.host.is_some(), "LocalHost must open cleanly");
    assert!(store.snapshot().agents.is_empty());

    // Enter idle explicitly: `LocalHost` stays warm (never dropped to `None`).
    worker.handle_command(SyncCommand::SetIdle(true)).await;
    assert!(
        worker.host.is_some(),
        "SetIdle(true) must keep LocalHost warm instead of dropping it"
    );

    // Simulate the main window's separate `LocalHost` installing, confirming, enabling, and
    // syncing an agent tool (whose binary is not even in PATH, e.g. wrapper script).
    let pdir = dirs.plugins().join("agent-tray-unidle-cli");
    std::fs::create_dir_all(&pdir).expect("mkdir plugin");
    std::fs::write(
        pdir.join("plugin.toml"),
        sample_agent_manifest(
            "agent-tray-unidle-cli",
            "Tray Unidle CLI",
            "tray-unidle-cli",
            "zenpie-missing-unidle-bin-9999",
        ),
    )
    .expect("write manifest");

    let main_host = LocalHost::open_for_current_user_dirs(dirs.clone()).expect("open main host");
    main_host.refresh().await.expect("refresh main host");
    let sha = main_host
        .plugins()
        .into_iter()
        .find(|p| p.id == "agent-tray-unidle-cli")
        .and_then(|p| p.sha256)
        .expect("sha");
    main_host
        .confirm("agent-tray-unidle-cli", &sha)
        .await
        .expect("confirm");
    main_host
        .set_enabled("agent-tray-unidle-cli", true)
        .await
        .expect("enable");
    std::fs::write(
        dirs.agent_sync_state_path(),
        serde_json::json!({
            "schema_version": 1,
            "agents": {
                "agent-tray-unidle-cli": {
                    "last_snapshot_id": "snap-unidle-1",
                    "last_synced_at": 1_797_211_165u64,
                    "managed_files_sha256": {},
                    "drift_detected": false
                }
            }
        })
        .to_string(),
    )
    .expect("write sync state");
    std::fs::write(
        dirs.config.join("agent-sync-policies.json"),
        serde_json::json!({
            "schema_version": 1,
            "policies": {
                "agent-tray-unidle-cli": {
                    "mode": "merge",
                    "sync_models": true,
                    "default_model": "deepseek-v4.1-flash"
                }
            }
        })
        .to_string(),
    )
    .expect("write sync policy");

    // User clicks tray icon -> `SetIdle(false)` must detect disk stamp change, re-open LocalHost,
    // and publish the newly enabled & synced agent without requiring manual `RefreshAll`.
    worker.handle_command(SyncCommand::SetIdle(false)).await;
    let snap = store.snapshot();
    assert_eq!(snap.agents.len(), 1, "agents = {:?}", snap.agents);
    assert_eq!(snap.summary.active_agents, 1);
    assert_eq!(snap.agents[0].id, "agent-tray-unidle-cli");
    assert_eq!(snap.agents[0].agent_id, "tray-unidle-cli");
    assert_eq!(snap.agents[0].name, "Tray Unidle CLI");
    assert_eq!(snap.agents[0].active_model, "deepseek-v4.1-flash");
    assert!(snap.agents[0].synced);
    assert_eq!(snap.agents[0].mode_label, "合并共管");
}

#[tokio::test]
async fn traffic_and_inflight_agents_surface_in_tray_even_without_plugin_or_host() {
    let tmp = tempfile::tempdir().expect("tmp");
    let dirs = Dirs::under(tmp.path());
    dirs.ensure().expect("dirs");

    let traces = vec![
        RequestTrace {
            request_id: "req-1".into(),
            kind: "inference".into(),
            agent: Some("tray-traffic-alpha".into()),
            model: Some("deepseek-v4.1-flash".into()),
            status: 200,
            ..RequestTrace::default()
        },
        // Forwarded hop must be ignored.
        RequestTrace {
            request_id: "req-hop".into(),
            via: vec!["peer-a".into()],
            agent: Some("remote-only".into()),
            model: Some("m1".into()),
            status: 200,
            ..RequestTrace::default()
        },
    ];
    let in_flight = vec![InFlightRequest {
        request_id: "req-live".into(),
        kind: "inference".into(),
        agent: Some("tray-traffic-beta".into()),
        model: Some("glm-5.4".into()),
        phase: RequestPhase::Thinking,
        ..InFlightRequest::default()
    }];

    let traffic = collect_traffic_agents(&traces, &in_flight);
    assert_eq!(
        traffic.get("tray-traffic-alpha"),
        Some(&Some("deepseek-v4.1-flash".to_string()))
    );
    assert_eq!(
        traffic.get("tray-traffic-beta"),
        Some(&Some("glm-5.4".to_string()))
    );
    assert!(!traffic.contains_key("remote-only"));

    let policy = ModelPolicyDto {
        global_max_context_tokens: Some(512_000),
        per_agent_max_context_tokens: BTreeMap::from([("tray-traffic-alpha".to_string(), 524_288)]),
        ..ModelPolicyDto::default()
    };

    // Even with `host = None` and zero installed `agent-*` plugins, active traffic agents appear!
    let items = build_agent_items_with_traffic(None, &dirs, None, Some(&policy), &traffic, true);
    assert_eq!(items.len(), 2, "items = {items:?}");
    let alpha = items
        .iter()
        .find(|a| a.agent_id == "tray-traffic-alpha")
        .expect("alpha row");
    assert_eq!(alpha.active_model, "deepseek-v4.1-flash");
    assert!(alpha.synced);
    assert_eq!(alpha.mode_label, "已接入流量");
    assert_eq!(alpha.context_cap, Some(524_288));
    assert_eq!(alpha.global_context_cap, Some(512_000));

    // Also verify empty LocalHost (no agent plugins installed) still synthesizes active traffic tools.
    let empty_host = open_local_host_refreshed(&dirs).await.expect("empty host");
    let items_with_empty_host = build_agent_items_with_traffic(
        Some(&empty_host),
        &dirs,
        None,
        Some(&policy),
        &traffic,
        true,
    );
    assert_eq!(items_with_empty_host.len(), 2);

    // Live `request.phase` SSE event immediately upserts an unseen active tool into `TrayStore`.
    let store = TrayStore::new(TraySnapshot::default());
    let changed = apply_inflight_phase_event(
        &store,
        InFlightRequest {
            request_id: "req-stream-1".into(),
            kind: "inference".into(),
            agent: Some("tray-traffic-alpha".into()),
            provider: Some("opendesign".into()),
            model: Some("deepseek-v4.1-flash".into()),
            phase: RequestPhase::Thinking,
            ..InFlightRequest::default()
        },
    );
    assert!(changed);
    let snap = store.snapshot();
    assert_eq!(snap.in_flight.len(), 1);
    assert_eq!(snap.agents.len(), 1);
    assert_eq!(snap.summary.active_agents, 1);
    assert_eq!(snap.agents[0].agent_id, "tray-traffic-alpha");
    assert_eq!(snap.agents[0].active_model, "deepseek-v4.1-flash");
    assert_eq!(snap.agents[0].mode_label, "已接入流量");
}

#[test]
fn tray_context_cap_formatting_and_presets_match_desktop_ui() {
    for &(tokens, expected) in &[
        (128_000, "128K"),
        (131_072, "128K"),
        (200_000, "200K"),
        (256_000, "256K"),
        (262_144, "256K"),
        (512_000, "512K"),
        (524_288, "512K"),
        (1_000_000, "1M"),
        (1_048_576, "1M"),
    ] {
        assert_eq!(format_tray_context_cap(tokens), expected);
    }
    assert_eq!(
        TRAY_CONTEXT_PRESETS,
        &[
            ("128K", 128_000),
            ("200K", 200_000),
            ("256K", 256_000),
            ("512K", 512_000),
            ("1M", 1_000_000),
        ]
    );
    // Both canonical decimal and legacy binary values highlight their matching decimal preset.
    for (legacy, canonical) in [
        (131_072, 128_000),
        (262_144, 256_000),
        (524_288, 512_000),
        (1_048_576, 1_000_000),
    ] {
        assert!(matches_context_cap_preset(Some(canonical), Some(canonical)));
        assert!(matches_context_cap_preset(Some(legacy), Some(canonical)));
        assert!(matches_context_cap_preset(Some(canonical), Some(legacy)));
    }
    assert!(matches_context_cap_preset(None, None));
    assert!(!matches_context_cap_preset(Some(512_000), Some(256_000)));
}
