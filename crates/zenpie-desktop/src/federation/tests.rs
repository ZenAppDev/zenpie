use super::*;

fn dummy_client(url: &str) -> AdminClient {
    AdminClient::new(url, "test-admin-key").expect("valid client")
}

#[test]
fn groups_nodes_in_local_intranet_external_order_and_enforces_d5_boundary() {
    let mut ws = FederationWorkspace::new();
    ws.add_managed_node(
        InstanceConfig {
            id: "cloud-hk".into(),
            name: "香港云服务器".into(),
            zone: NetworkZone::External,
            env: Some("云服务器".into()),
            inference_url: "https://hk.example.com".into(),
            admin_url: Some("https://hk-admin.example.com".into()),
            is_local: false,
        },
        dummy_client("https://hk-admin.example.com"),
    );
    ws.register_local(
        "本地服务",
        "http://127.0.0.1:3625",
        "http://127.0.0.1:3626",
        dummy_client("http://127.0.0.1:3626"),
    );
    ws.add_inference_only_node(InstanceConfig {
        id: "corp-gpu".into(),
        name: "公司机房 GPU".into(),
        zone: NetworkZone::Intranet,
        env: Some("公司".into()),
        inference_url: "https://gpu.corp.local".into(),
        admin_url: None,
        is_local: false,
    });

    let groups = ws.grouped_nodes();
    let zones: Vec<NetworkZone> = groups.iter().map(|g| g.zone).collect();
    assert_eq!(
        zones,
        vec![
            NetworkZone::Local,
            NetworkZone::Intranet,
            NetworkZone::External
        ]
    );
    assert_eq!(groups[0].label, "本机");
    assert_eq!(groups[1].label, "局域网");
    assert_eq!(groups[2].label, "公网");

    assert!(ws.agent_sync_allowed_in_scope());
    assert!(ws.active_node_banner().is_none());

    assert!(ws.set_scope(InstanceScope::Node("local".into())));
    assert!(ws.agent_sync_allowed_in_scope());
    assert!(ws.active_node_banner().is_none());

    assert!(ws.set_scope(InstanceScope::Node("cloud-hk".into())));
    assert!(!ws.agent_sync_allowed_in_scope());
    let banner = ws.active_node_banner().expect("remote banner");
    assert!(banner.contains("香港云服务器"));
    assert!(banner.contains("公网"));
    assert!(banner.contains("可管理"));

    let header = ws
        .target_node_dialog_header("cloud-hk")
        .expect("target header");
    assert_eq!(header.zone_label, "公网");
    assert_eq!(
        header.admin_url.as_deref(),
        Some("https://hk-admin.example.com")
    );

    assert!(ws.remove_node("cloud-hk"));
    assert_eq!(ws.scope(), &InstanceScope::FederationAll);
}

#[tokio::test]
async fn inference_only_node_rejects_pool_writes_with_clear_error() {
    let mut ws = FederationWorkspace::new();
    ws.add_inference_only_node(InstanceConfig {
        id: "readonly-peer".into(),
        name: "只读服务器".into(),
        zone: NetworkZone::External,
        env: None,
        inference_url: "https://ro.example.com".into(),
        admin_url: None,
        is_local: false,
    });
    let err = ws
        .edit_node_pool_strategy("readonly-peer", "provider-openai", "default", "failover")
        .await
        .expect_err("readonly node must reject writes");
    assert!(matches!(err, FederationError::ReadOnlyNode(_)));
    assert!(err.to_string().contains("只读"));
}

fn sample_records() -> Vec<DesktopNodeRecord> {
    vec![DesktopNodeRecord {
        id: "corp-gpu".into(),
        name: "公司机房".into(),
        zone: NetworkZone::Intranet,
        env: Some("公司".into()),
        inference_url: "https://gpu.corp.local:3625".into(),
        admin_url: Some("https://gpu.corp.local:3626".into()),
        admin_key: Some("adm-secret-for-desktop-only".into()),
    }]
}

fn trace(instance: &str, via: &[&str], hops: Vec<TraceHop>) -> RequestTrace {
    RequestTrace {
        request_id: "req_1".into(),
        instance_id: instance.into(),
        started_at_ms: 0,
        kind: "inference".into(),
        agent: Some("claude".into()),
        key_id: Some("key_x".into()),
        model: Some("code-model".into()),
        protocol: Some("openai".into()),
        via: via.iter().map(|s| s.to_string()).collect(),
        status: 200,
        total_ms: 80,
        ttft_ms: Some(25),
        input_tokens: Some(400),
        output_tokens: Some(80),
        cache_read_tokens: Some(200),
        cache_write_tokens: Some(50),
        cross_zone_fallback: false,
        actual_model: Some("code-model-wire".into()),
        served_model: Some("code-model-20260201".into()),
        reasoning_effort: Some("high".into()),
        reasoning_tokens: Some(32),
        reasoning_observed: true,
        stop_reason: Some("end_turn".into()),
        error_summary: None,
        hops,
        decision: None,
        web_search_requests: None,
        web_search_mode: None,
        tools_offered: None,
        tool_calls: Vec::new(),
    }
}

fn th(target: &str, outcome: &str) -> TraceHop {
    TraceHop {
        target: target.into(),
        plugin: None,
        provider: None,
        peer_id: None,
        model: None,
        status: None,
        latency_ms: 0,
        outcome: outcome.into(),
        detail: None,
        upstream_protocol: None,
        translated: false,
        translation_warnings: Vec::new(),
    }
}

#[test]
fn trace_row_links_peer_hop_to_downstream_node_record() {
    let entry = trace(
        "inst_a",
        &[],
        vec![
            TraceHop {
                peer_id: Some("corp-gpu".into()),
                model: Some("corp-code".into()),
                detail: Some("服务器不可达（0 ms 快速失败）".into()),
                ..th("peer", "skipped")
            },
            TraceHop {
                peer_id: Some("cloud-hk".into()),
                model: Some("cloud-code".into()),
                status: Some(200),
                latency_ms: 42,
                ..th("peer", "ok")
            },
        ],
    );
    let remote = NodeTrace {
        node_id: "cloud-hk".into(),
        node_name: "香港云".into(),
        zone: NetworkZone::External,
        trace: trace(
            "inst_hk",
            &["inst_a"],
            vec![TraceHop {
                plugin: Some("provider-std".into()),
                provider: Some("openai".into()),
                model: Some("gpt-hk".into()),
                status: Some(200),
                latency_ms: 30,
                ..th("provider", "ok")
            }],
        ),
    };
    let local_echo = NodeTrace {
        node_id: "local".into(),
        node_name: "本机".into(),
        zone: NetworkZone::Local,
        trace: entry.clone(),
    };
    let row = trace_row(&entry, &[local_echo, remote]);
    assert!(row.linked);
    assert_eq!(
        row.chain,
        "claude → corp-gpu/corp-code（跳过：服务器不可达（0 ms 快速失败）） → cloud-hk/cloud-code 200·42ms ⟶ [香港云] provider-std/openai:gpt-hk 200·30ms"
    );
    let unlinked = trace_row(&entry, &[]);
    assert!(!unlinked.linked);
    assert_eq!(unlinked.target, "code-model");
    assert_eq!(unlinked.provider, "peer:cloud-hk");
    assert_eq!(unlinked.hops.len(), 2);
}

#[test]
fn admin_keys_persist_directly_in_0600_file_and_upsert_remove_work_cleanly() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let store = DesktopNodeStore::in_data_dir(tmp.path());
    store.save(&sample_records()).expect("save");
    assert!(store.path().ends_with("desktop-nodes.json"));
    let raw = std::fs::read_to_string(store.path()).expect("read");
    assert!(raw.contains("adm-secret-for-desktop-only"));
    assert!(!tmp.path().join("desktop-nodes.keys.json").exists());
    assert_eq!(store.load().expect("load"), sample_records());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(store.path())
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    let after_upsert = store
        .upsert(DesktopNodeRecord {
            id: "home-nas".into(),
            name: "家里 NAS".into(),
            zone: NetworkZone::Intranet,
            env: None,
            inference_url: "http://192.168.1.50:3625".into(),
            admin_url: Some("http://192.168.1.50:3626".into()),
            admin_key: Some("zpa_home".into()),
        })
        .expect("upsert");
    assert_eq!(after_upsert.len(), 2);
    assert_eq!(after_upsert[1].admin_key.as_deref(), Some("zpa_home"));

    let after_rm = store.remove("corp-gpu").expect("remove");
    assert_eq!(after_rm.len(), 1);
    assert_eq!(after_rm[0].id, "home-nas");
    assert_eq!(after_rm[0].admin_key.as_deref(), Some("zpa_home"));
}

#[test]
fn node_store_upsert_and_remove_refuse_to_wipe_corrupt_file() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let store = DesktopNodeStore::in_data_dir(tmp.path());
    std::fs::write(store.path(), b"{corrupt json").expect("write corrupt");

    let err_upsert = store
        .upsert(sample_records().into_iter().next().expect("sample"))
        .expect_err("corrupt file must not be silently overwritten");
    assert!(matches!(err_upsert, FederationError::Json(_)));

    let err_remove = store
        .remove("corp-gpu")
        .expect_err("corrupt file must not be silently overwritten");
    assert!(matches!(err_remove, FederationError::Json(_)));
    assert_eq!(
        std::fs::read_to_string(store.path()).expect("read intact"),
        "{corrupt json"
    );
}
