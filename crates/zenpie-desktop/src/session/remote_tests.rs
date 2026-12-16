use std::collections::BTreeMap;

use zenpie_api::{NetworkZone, PeerHealth, PeerInfo};

use super::remote::{
    RemoteHealthEntry, apply_desktop_node_update, build_workspace_summaries,
    resolve_reachable_inference_url,
};
use super::{ConnectRemoteRequest, UpdateRemoteServerRequest, WorkspaceTarget};
use crate::federation::{DesktopNodeRecord, DesktopNodeStore};

#[test]
fn workspace_target_scope_keys_roundtrip_and_migrate_legacy_federation_all() {
    assert_eq!(WorkspaceTarget::from_scope_key(""), WorkspaceTarget::Local);
    assert_eq!(
        WorkspaceTarget::from_scope_key("local"),
        WorkspaceTarget::Local
    );
    assert_eq!(
        WorkspaceTarget::from_scope_key("federation_all"),
        WorkspaceTarget::Local
    );
    assert_eq!(
        WorkspaceTarget::from_scope_key("node:local"),
        WorkspaceTarget::Local
    );
    assert_eq!(
        WorkspaceTarget::from_scope_key("node:home-nas"),
        WorkspaceTarget::Remote("home-nas".into())
    );
    assert_eq!(
        WorkspaceTarget::Remote("cloud-hk".into()).to_scope_key(),
        "node:cloud-hk"
    );
    assert_eq!(WorkspaceTarget::Local.to_scope_key(), "local");
}

#[test]
fn resolve_reachable_inference_url_replaces_wildcard_docker_bind_and_redacts_secrets() {
    assert_eq!(
        resolve_reachable_inference_url("http://192.168.1.50:3626", "0.0.0.0:3625"),
        "http://192.168.1.50:3625"
    );
    assert_eq!(
        resolve_reachable_inference_url("http://192.168.1.50:4626", "http://0.0.0.0:4625"),
        "http://192.168.1.50:4625"
    );
    assert_eq!(
        resolve_reachable_inference_url("https://zenpie.example.com", "0.0.0.0:3625"),
        "https://zenpie.example.com"
    );
    assert_eq!(
        resolve_reachable_inference_url("http://[fd00::5]:3626", "[::]:3625"),
        "http://[fd00::5]:3625"
    );

    let req = ConnectRemoteRequest {
        id: Some("home-nas".into()),
        name: "Home NAS".into(),
        zone: NetworkZone::Intranet,
        inference_url: "http://192.168.1.50:3625".into(),
        admin_url: "http://192.168.1.50:3626".into(),
        admin_key: "zp_adm_super_secret_do_not_log".into(),
        api_key: Some("zp_sk_super_secret_do_not_log".into()),
        allow_local_forwarding: true,
        allow_insecure_http: true,
        switch_immediately: true,
    };
    let dbg = format!("{req:?}");
    assert!(!dbg.contains("zp_adm_super_secret_do_not_log"));
    assert!(!dbg.contains("zp_sk_super_secret_do_not_log"));
    assert!(dbg.contains("<redacted>"));
}

#[test]
fn build_workspace_summaries_merges_managed_and_inference_only_peers() {
    let managed = vec![DesktopNodeRecord {
        id: "home-nas".into(),
        name: "家里 NAS".into(),
        zone: NetworkZone::Intranet,
        env: None,
        inference_url: "http://192.168.1.50:3625".into(),
        admin_url: Some("http://192.168.1.50:3626".into()),
        admin_key: Some("zp_adm_123".into()),
    }];
    let peers = vec![
        PeerInfo {
            id: "home-nas".into(),
            name: "家里 NAS".into(),
            instance_id: Some("inst_nas".into()),
            zone: NetworkZone::Intranet,
            env: None,
            inference_url: "http://192.168.1.50:3625".into(),
            admin_url: Some("http://192.168.1.50:3626".into()),
            enabled: true,
            health: PeerHealth::Online,
            latency_ms: Some(12),
            last_error: None,
            model_count: 0,
            models: Vec::new(),
            mcp_tool_count: 0,
            mcp_services: Vec::new(),
            revision: 1,
            proxy: None,
            allow_insecure_http: true,
        },
        PeerInfo {
            id: "ro-cloud".into(),
            name: "只读云端".into(),
            instance_id: None,
            zone: NetworkZone::External,
            env: None,
            inference_url: "https://ro.example.com".into(),
            admin_url: None,
            enabled: true,
            health: PeerHealth::Online,
            latency_ms: Some(45),
            last_error: None,
            model_count: 0,
            models: Vec::new(),
            mcp_tool_count: 0,
            mcp_services: Vec::new(),
            revision: 1,
            proxy: None,
            allow_insecure_http: false,
        },
    ];
    let mut cache = BTreeMap::new();
    cache.insert(
        "home-nas".into(),
        RemoteHealthEntry {
            online: true,
            latency_ms: Some(8),
            version: Some("0.0.1".into()),
            last_error: None,
        },
    );

    let list = build_workspace_summaries(&managed, &peers, &cache);
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].id, "home-nas");
    assert!(list[0].manageable);
    assert_eq!(list[0].online, Some(true));
    assert_eq!(list[0].latency_ms, Some(8));

    assert_eq!(list[1].id, "ro-cloud");
    assert!(!list[1].manageable);
    assert_eq!(list[1].online, Some(true));
    assert_eq!(list[1].latency_ms, Some(45));

    // When health_cache is empty and peer is still probing, workspace summary stays probing (`None`)
    // instead of flashing disconnected (`Some(false)`).
    let probing_peers = vec![
        PeerInfo {
            health: PeerHealth::Probing,
            latency_ms: None,
            ..peers[0].clone()
        },
        PeerInfo {
            health: PeerHealth::Probing,
            latency_ms: None,
            ..peers[1].clone()
        },
    ];
    let probing_list = build_workspace_summaries(&managed, &probing_peers, &BTreeMap::new());
    assert_eq!(probing_list.len(), 2);
    assert_eq!(probing_list[0].online, None);
    assert_eq!(probing_list[1].online, None);
}

#[test]
fn apply_desktop_node_update_preserves_admin_key_and_upgrades_peer_when_key_added() {
    let tmp = std::env::temp_dir().join(format!(
        "zenpie-desktop-update-node-test-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).expect("temp dir");
    let store = DesktopNodeStore::in_data_dir(&tmp);
    store
        .upsert(DesktopNodeRecord {
            id: "home-nas".into(),
            name: "旧名称".into(),
            zone: NetworkZone::Intranet,
            env: None,
            inference_url: "http://192.168.1.50:3625".into(),
            admin_url: Some("http://192.168.1.50:3626".into()),
            admin_key: Some("zpa_existing_secret".into()),
        })
        .expect("seed node");

    // 1. Editing without a new admin_key preserves the existing admin_key while updating metadata.
    let (touched, list, saved) = apply_desktop_node_update(
        &store,
        &UpdateRemoteServerRequest {
            id: "home-nas".into(),
            name: "家里 NAS 新名".into(),
            zone: Some(NetworkZone::External),
            env: Some("家庭机房".into()),
            inference_url: "https://nas.example.com/".into(),
            admin_url: Some("https://admin.nas.example.com/".into()),
            admin_key: None,
            api_key: None,
            proxy: None,
            enabled: true,
            allow_insecure_http: false,
        },
    )
    .expect("update existing node");
    assert!(touched);
    assert_eq!(list.len(), 1);
    let saved = saved.expect("saved record");
    assert_eq!(saved.name, "家里 NAS 新名");
    assert_eq!(saved.zone, NetworkZone::External);
    assert_eq!(saved.env.as_deref(), Some("家庭机房"));
    assert_eq!(saved.inference_url, "https://nas.example.com");
    assert_eq!(
        saved.admin_url.as_deref(),
        Some("https://admin.nas.example.com")
    );
    assert_eq!(saved.admin_key.as_deref(), Some("zpa_existing_secret"));

    // 2. Peer-only node without admin_key leaves DesktopNodeStore untouched.
    let (touched_peer, list_peer, saved_peer) = apply_desktop_node_update(
        &store,
        &UpdateRemoteServerRequest {
            id: "cloud-hk".into(),
            name: "香港节点".into(),
            zone: Some(NetworkZone::External),
            env: None,
            inference_url: "https://hk.example.com".into(),
            admin_url: None,
            admin_key: None,
            api_key: None,
            proxy: None,
            enabled: true,
            allow_insecure_http: false,
        },
    )
    .expect("peer-only update");
    assert!(!touched_peer);
    assert_eq!(list_peer.len(), 1);
    assert!(saved_peer.is_none());

    // 3. Supplying an admin_key upgrades the peer-only node into DesktopNodeStore.
    let (touched_upgrade, list_upgrade, saved_upgrade) = apply_desktop_node_update(
        &store,
        &UpdateRemoteServerRequest {
            id: "cloud-hk".into(),
            name: "香港节点".into(),
            zone: Some(NetworkZone::External),
            env: Some("云端".into()),
            inference_url: "https://hk.example.com".into(),
            admin_url: Some("https://hk.example.com".into()),
            admin_key: Some("zpa_hk_admin".into()),
            api_key: None,
            proxy: None,
            enabled: true,
            allow_insecure_http: false,
        },
    )
    .expect("upgrade peer node");
    assert!(touched_upgrade);
    assert_eq!(list_upgrade.len(), 2);
    let saved_upgrade = saved_upgrade.expect("upgraded record");
    assert_eq!(saved_upgrade.id, "cloud-hk");
    assert_eq!(saved_upgrade.admin_key.as_deref(), Some("zpa_hk_admin"));

    let _ = std::fs::remove_dir_all(&tmp);
}
