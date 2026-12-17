use serde_json::json;
use zenpie_api::{AddPoolKeyRequest, NetworkZone, NewKeyRequest, ZoneProfile};
use zenpie_desktop::client::{InstanceConfig, NodeAccessMode};
use zenpie_desktop::federation::{
    DesktopNodeRecord, DesktopNodeStore, FederationWorkspace, InstanceScope,
};
use zenpie_e2e::daemon::http_client;
use zenpie_e2e::upstream::{Reply, Upstream};

use crate::{
    activate, add_api_key, get_json, peer_req, post_json, resp_json, setup_provider_and_route,
    start_node,
};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_fed_004_dual_credential_isolation_and_scope_narrowing() {
    let up = Upstream::start().await;
    up.always(
        "POST",
        "/ext/v1/chat/completions",
        Reply::json(
            200,
            &json!({"id": "e1", "choices": [{"message": {"content": "ext"}}]}),
        ),
    );

    let home_a = tempfile::tempdir().expect("a");
    let home_ext = tempfile::tempdir().expect("ext");
    let node_a = start_node(home_a.path(), "local", "mac", &["core/router-core"]);
    let node_ext = start_node(
        home_ext.path(),
        "external",
        "cloud",
        &["core/router-core", "providers/custom"],
    );

    let admin_a = node_a.admin_client();
    let admin_ext = node_ext.admin_client();
    setup_provider_and_route(
        &admin_ext,
        &up.base_url(),
        "ext",
        "ext-llm",
        "gpt-ext",
        "sk-ext",
    )
    .await;

    let ext_inference_key = add_api_key(&admin_ext, "peer-only", vec![]).await;

    for path in ["/api/v1/status", "/api/v1/keypools"] {
        let resp = http_client()
            .get(format!("http://{}{path}", node_ext.admin))
            .header("authorization", format!("Bearer {ext_inference_key}"))
            .send()
            .await
            .expect("admin probe");
        assert_eq!(
            resp.status(),
            401,
            "inference key must be rejected on {path}"
        );
    }

    admin_a
        .add_peer(&peer_req(
            "cloud-ext",
            "公网节点",
            NetworkZone::External,
            Some("cloud"),
            node_ext.inference_url(),
            ext_inference_key,
        ))
        .await
        .expect("add ext");

    let restricted_key = add_api_key(
        &admin_a,
        "intranet-only-agent",
        vec![NetworkZone::Local, NetworkZone::Intranet],
    )
    .await;

    let models = get_json(
        &format!("{}/v1/models", node_a.inference_url()),
        &restricted_key,
    )
    .await;
    assert!(
        !models["data"]
            .as_array()
            .expect("data")
            .iter()
            .any(|m| m["id"] == "cloud-ext/ext-llm"),
        "restricted key must not see external models: {models}"
    );

    let forbidden = post_json(
        &format!("{}/v1/chat/completions", node_a.inference_url()),
        &restricted_key,
        &[],
        &json!({
            "model": "cloud-ext/ext-llm",
            "messages": [{"role": "user", "content": "forbidden"}]
        }),
    )
    .await;
    assert_eq!(forbidden.status(), 403);
    let body = resp_json(forbidden).await;
    assert_eq!(body["error"]["code"], "zone_not_allowed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_fed_005_desktop_federation_zero_blackbox_management() {
    let up = Upstream::start().await;
    let home_local = tempfile::tempdir().expect("local");
    let home_remote = tempfile::tempdir().expect("remote");
    let node_local = start_node(home_local.path(), "local", "mac", &["core/router-core"]);
    let node_remote = start_node(
        home_remote.path(),
        "intranet",
        "corp",
        &["core/router-core", "providers/custom"],
    );

    let admin_remote = node_remote.admin_client();
    setup_provider_and_route(
        &admin_remote,
        &up.base_url(),
        "remote",
        "corp-qwen",
        "qwen-72b",
        "sk-remote-initial",
    )
    .await;

    let mut ws = FederationWorkspace::new();
    ws.register_local(
        "本机 Mac",
        node_local.inference_url(),
        format!("http://{}", node_local.admin),
        node_local.admin_client(),
    );
    ws.add_managed_node(
        InstanceConfig {
            id: "corp-gpu".into(),
            name: "公司机房 GPU".into(),
            zone: NetworkZone::Intranet,
            env: Some("corp".into()),
            inference_url: node_remote.inference_url(),
            admin_url: Some(format!("http://{}", node_remote.admin)),
            is_local: false,
        },
        node_remote.admin_client(),
    );
    ws.add_inference_only_node(InstanceConfig {
        id: "partner-ro".into(),
        name: "只读伙伴节点".into(),
        zone: NetworkZone::External,
        env: Some("partner".into()),
        inference_url: "https://partner.example.com".into(),
        admin_url: None,
        is_local: false,
    });

    let snaps = ws.refresh_all().await;
    assert_eq!(snaps.len(), 3);
    assert_eq!(ws.online_summary(), (2, 1));

    let groups = ws.grouped_nodes();
    assert_eq!(groups.len(), 3);
    assert_eq!(groups[0].zone, NetworkZone::Local);
    assert_eq!(groups[1].zone, NetworkZone::Intranet);
    assert_eq!(groups[2].zone, NetworkZone::External);

    let remote_pools = ws.aggregated_keypools(Some(NetworkZone::Intranet));
    assert_eq!(remote_pools.len(), 1);
    assert_eq!(remote_pools[0].node_id, "corp-gpu");
    assert_eq!(remote_pools[0].pool.keys.len(), 1);
    assert_eq!(remote_pools[0].access, NodeAccessMode::Managed);

    ws.edit_node_pool_strategy("corp-gpu", "provider-custom", "openai", "round_robin")
        .await
        .expect("edit strategy");
    ws.add_node_pool_key(
        "corp-gpu",
        "provider-custom",
        "openai",
        &AddPoolKeyRequest {
            label: "backup-key".into(),
            secret: "sk-remote-second".into(),
            weight: 2,
            priority: 1,
        },
    )
    .await
    .expect("add remote key");

    let updated = ws.aggregated_keypools(Some(NetworkZone::Intranet));
    assert_eq!(updated[0].pool.strategy, "round_robin");
    assert_eq!(updated[0].pool.keys.len(), 2);

    let ro_err = ws
        .edit_node_pool_strategy("partner-ro", "provider-custom", "openai", "failover")
        .await
        .expect_err("readonly must fail");
    assert!(ro_err.to_string().contains("只读"));

    assert!(ws.set_scope(InstanceScope::Node("corp-gpu".into())));
    assert!(!ws.agent_sync_allowed_in_scope());
    assert!(ws.active_node_banner().is_some());
    let header = ws.target_node_dialog_header("corp-gpu").expect("header");
    assert!(header.instance_id.as_deref().is_some_and(|s| !s.is_empty()));

    let store = DesktopNodeStore::in_data_dir(home_local.path().join("data"));
    store
        .save(&[DesktopNodeRecord {
            id: "corp-gpu".into(),
            name: "公司机房 GPU".into(),
            zone: NetworkZone::Intranet,
            env: Some("corp".into()),
            inference_url: node_remote.inference_url(),
            admin_url: Some(format!("http://{}", node_remote.admin)),
            admin_key: Some("desktop-only-admin-key".into()),
        }])
        .expect("save desktop nodes");
    let gw_json =
        std::fs::read_to_string(home_local.path().join("data/gateway.json")).unwrap_or_default();
    assert!(!gw_json.contains("desktop-only-admin-key"));
    let nodes_json = std::fs::read_to_string(store.path()).expect("desktop-nodes.json");
    assert!(nodes_json.contains("desktop-only-admin-key"));
    let loaded = store.load().expect("load desktop nodes");
    assert_eq!(loaded.len(), 1);
    assert_eq!(
        loaded[0].admin_key.as_deref(),
        Some("desktop-only-admin-key")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_fed_007_zone_profiles_narrow_bound_keys() {
    let up = Upstream::start().await;
    for p in ["corp", "cloud"] {
        up.always(
            "POST",
            &format!("/{p}/v1/chat/completions"),
            Reply::json(
                200,
                &json!({"id": p, "choices": [{"message": {"content": format!("from-{p}")}}]}),
            ),
        );
    }
    let home_a = tempfile::tempdir().expect("a");
    let home_corp = tempfile::tempdir().expect("corp");
    let home_cloud = tempfile::tempdir().expect("cloud");
    let node_a = start_node(home_a.path(), "local", "mac", &["core/router-core"]);
    let node_corp = start_node(
        home_corp.path(),
        "intranet",
        "corp",
        &["core/router-core", "providers/custom"],
    );
    let node_cloud = start_node(
        home_cloud.path(),
        "external",
        "hk",
        &["core/router-core", "providers/custom"],
    );
    let admin_a = node_a.admin_client();
    activate(&admin_a, "router-core").await;
    setup_provider_and_route(
        &node_corp.admin_client(),
        &up.base_url(),
        "corp",
        "corp-code",
        "qwen",
        "sk-c",
    )
    .await;
    setup_provider_and_route(
        &node_cloud.admin_client(),
        &up.base_url(),
        "cloud",
        "cloud-code",
        "gpt",
        "sk-h",
    )
    .await;
    for (id, zone, env, node) in [
        ("corp-gpu", NetworkZone::Intranet, "公司", &node_corp),
        ("cloud-hk", NetworkZone::External, "远端云", &node_cloud),
    ] {
        let key = add_api_key(&node.admin_client(), id, vec![]).await;
        admin_a
            .add_peer(&peer_req(
                id,
                id,
                zone,
                Some(env),
                node.inference_url(),
                key,
            ))
            .await
            .expect("add peer");
    }
    admin_a
        .add_zone_profile(&ZoneProfile {
            id: "corp-repo".into(),
            label: "公司仓库 · 仅内网".into(),
            allowed_zones: vec![NetworkZone::Local, NetworkZone::Intranet],
            allowed_envs: vec![],
        })
        .await
        .expect("profile");
    let bound = |label: &'static str, agent: &'static str| {
        let admin = admin_a.clone();
        async move {
            admin
                .add_api_key(&NewKeyRequest {
                    label: label.into(),
                    agent: Some(agent.into()),
                    profile: Some("corp-repo".into()),
                    ..NewKeyRequest::default()
                })
                .await
                .expect("bound key")
                .secret
        }
    };
    let key_claude = bound("claude@corp", "claude").await;
    let key_codex = bound("codex@corp", "codex").await;
    let chat = |key: String, model: &'static str| {
        let url = format!("{}/v1/chat/completions", node_a.inference_url());
        async move {
            post_json(
                &url,
                &key,
                &[],
                &json!({"model": model, "messages": [{"role": "user", "content": "x"}]}),
            )
            .await
            .status()
            .as_u16()
        }
    };
    for k in [&key_claude, &key_codex] {
        assert_eq!(chat(k.clone(), "corp-gpu/corp-code").await, 200);
        assert_eq!(chat(k.clone(), "cloud-hk/cloud-code").await, 403);
        let models = get_json(&format!("{}/v1/models", node_a.inference_url()), k).await;
        assert!(!models.to_string().contains("cloud-hk/"), "{models}");
    }
    admin_a
        .update_zone_profile(&ZoneProfile {
            id: "corp-repo".into(),
            label: "公司仓库 · 仅本机".into(),
            allowed_zones: vec![NetworkZone::Local],
            allowed_envs: vec![],
        })
        .await
        .expect("update");
    for k in [&key_claude, &key_codex] {
        assert_eq!(chat(k.clone(), "corp-gpu/corp-code").await, 403);
    }
    admin_a
        .update_zone_profile(&ZoneProfile {
            id: "corp-repo".into(),
            label: "公司仓库".into(),
            allowed_zones: vec![NetworkZone::Local, NetworkZone::Intranet],
            allowed_envs: vec!["公司".into()],
        })
        .await
        .expect("update");
    let narrow = admin_a
        .add_api_key(&NewKeyRequest {
            label: "ext-only".into(),
            allowed_zones: vec![NetworkZone::External],
            profile: Some("corp-repo".into()),
            ..NewKeyRequest::default()
        })
        .await
        .expect("narrow")
        .secret;
    assert_eq!(chat(narrow.clone(), "corp-gpu/corp-code").await, 403);
    assert_eq!(chat(narrow, "cloud-hk/cloud-code").await, 403);
    assert_eq!(chat(key_claude.clone(), "corp-gpu/corp-code").await, 200);
    let err = admin_a
        .remove_zone_profile("corp-repo")
        .await
        .expect_err("bound profile must not be removed");
    assert!(err.to_string().contains("仍被"), "{err}");
    assert!(
        admin_a
            .add_api_key(&NewKeyRequest {
                label: "ghost".into(),
                profile: Some("missing".into()),
                ..NewKeyRequest::default()
            })
            .await
            .is_err()
    );
    let keys = admin_a.api_keys().await.expect("keys");
    assert_eq!(
        keys.iter()
            .filter(|k| k.profile.as_deref() == Some("corp-repo"))
            .count(),
        3
    );
    assert_eq!(admin_a.zone_profiles().await.expect("profiles").len(), 1);
}
