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
            name: "香港云网关".into(),
            zone: NetworkZone::External,
            env: Some("远端云".into()),
            inference_url: "https://hk.example.com".into(),
            admin_url: Some("https://hk-admin.example.com".into()),
            is_local: false,
        },
        dummy_client("https://hk-admin.example.com"),
    );
    ws.register_local(
        "本机网关",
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

    // 全局与本机作用域允许 Agent 同步；远端节点禁止（D5 边界）
    assert!(ws.agent_sync_allowed_in_scope());
    assert!(ws.active_node_banner().is_none());

    assert!(ws.set_scope(InstanceScope::Node("local".into())));
    assert!(ws.agent_sync_allowed_in_scope());
    assert!(ws.active_node_banner().is_none());

    assert!(ws.set_scope(InstanceScope::Node("cloud-hk".into())));
    assert!(!ws.agent_sync_allowed_in_scope());
    let banner = ws.active_node_banner().expect("remote banner");
    assert!(banner.contains("香港云网关"));
    assert!(banner.contains("远端"));

    // 高危确认弹窗头部必须带节点名、安全域与管理面 URL
    let header = ws
        .target_node_dialog_header("cloud-hk")
        .expect("target header");
    assert_eq!(header.zone_label, "远端");
    assert_eq!(
        header.admin_url.as_deref(),
        Some("https://hk-admin.example.com")
    );

    // 移除正在聚焦的节点时自动回到 FederationAll
    assert!(ws.remove_node("cloud-hk"));
    assert_eq!(ws.scope(), &InstanceScope::FederationAll);
}

#[tokio::test]
async fn inference_only_node_rejects_pool_writes_with_clear_error() {
    let mut ws = FederationWorkspace::new();
    ws.add_inference_only_node(InstanceConfig {
        id: "readonly-peer".into(),
        name: "只读节点".into(),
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
        ..RequestTrace::default()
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
                detail: Some("节点不可达（0ms 快速失败）".into()),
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
        "claude → corp-gpu/corp-code（跳过：节点不可达（0ms 快速失败））→ cloud-hk/cloud-code 200·42ms ⟶ [香港云] provider-std/openai:gpt-hk 200·30ms"
            .replace("）→", "） →")
    );
    let unlinked = trace_row(&entry, &[]);
    assert!(!unlinked.linked, "对端未纳入直管时只展示本节点视角");
    assert_eq!(unlinked.target, "code-model");
    assert_eq!(unlinked.provider, "peer:cloud-hk");
    assert_eq!(unlinked.ttft_ms, Some(25));
    assert_eq!(unlinked.input_tokens, Some(400));
    assert_eq!(unlinked.output_tokens, Some(80));
    assert_eq!(unlinked.cache_read_tokens, Some(200));
    assert_eq!(unlinked.cache_write_tokens, Some(50));
    assert_eq!(unlinked.key_id.as_deref(), Some("key_x"));
    assert_eq!(unlinked.protocol.as_deref(), Some("openai"));
    assert_eq!(unlinked.actual_model.as_deref(), Some("code-model-wire"));
    assert_eq!(
        unlinked.served_model.as_deref(),
        Some("code-model-20260201")
    );
    assert_eq!(unlinked.reasoning_effort.as_deref(), Some("high"));
    assert_eq!(unlinked.reasoning_tokens, Some(32));
    assert!(unlinked.reasoning_observed);
    assert_eq!(unlinked.stop_reason.as_deref(), Some("end_turn"));
    assert_eq!(unlinked.hops.len(), 2);
}

#[test]
fn admin_keys_go_to_secret_store_and_never_hit_the_file() {
    let tmp = tempdir("keyring");
    let secrets = Arc::new(MemorySecrets::default());
    let store = DesktopNodeStore::with_backend(&tmp, secrets.clone());
    store.save(&sample_records()).expect("save");
    let raw = std::fs::read_to_string(store.path()).expect("read");
    assert!(
        !raw.contains("adm-secret-for-desktop-only"),
        "明文不得落进文件"
    );
    assert!(raw.contains("\"admin_key_storage\": \"system\""));
    assert_eq!(
        store.load().expect("load"),
        sample_records(),
        "读回时从安全存储取回"
    );
    assert_eq!(
        store.storage_of().expect("storage"),
        vec![("corp-gpu".to_string(), AdminKeyStorage::System)]
    );
    // 安全存储条目丢失：降级为无管理 Key（只读推理），不报错
    secrets.delete("corp-gpu").expect("delete");
    assert!(store.load().expect("load")[0].admin_key.is_none());
    // 从清单移除节点时一并清理安全存储
    store.save(&sample_records()).expect("save");
    store.save(&[]).expect("save empty");
    assert_eq!(secrets.get("corp-gpu").expect("get"), None);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn falls_back_to_0600_file_when_secret_store_unavailable() {
    let tmp = tempdir("fallback");
    let store = DesktopNodeStore::with_backend(&tmp, Arc::new(FileOnly));
    store.save(&sample_records()).expect("save");
    assert_eq!(store.load().expect("load"), sample_records());
    assert_eq!(
        store.storage_of().expect("storage"),
        vec![("corp-gpu".to_string(), AdminKeyStorage::File)]
    );
    let _ = std::fs::remove_dir_all(&tmp);
}

fn tempdir(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("zenpie-desktop-nodes-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&p);
    p
}

#[test]
fn desktop_node_store_persists_isolated_file() {
    let tmp =
        std::env::temp_dir().join(format!("zenpie-desktop-nodes-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let store = DesktopNodeStore::with_backend(&tmp, Arc::new(FileOnly));
    assert!(store.load().expect("empty load").is_empty());

    let records = vec![DesktopNodeRecord {
        id: "corp-gpu".into(),
        name: "公司机房".into(),
        zone: NetworkZone::Intranet,
        env: Some("公司".into()),
        inference_url: "https://gpu.corp.local:3625".into(),
        admin_url: Some("https://gpu.corp.local:3626".into()),
        admin_key: Some("adm-secret-for-desktop-only".into()),
    }];
    store.save(&records).expect("save");
    assert_eq!(store.load().expect("reload"), records);
    assert!(store.path().ends_with("desktop-nodes.json"));
    let _ = std::fs::remove_dir_all(&tmp);
}
