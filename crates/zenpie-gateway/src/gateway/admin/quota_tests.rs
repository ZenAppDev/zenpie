#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use tower::ServiceExt;
use zenpie_api::{
    ADMIN_HEADER, FederationCatalog, NetworkZone, PeerHealth, ProviderQuotaEntry,
    ProviderQuotaResponse, ProviderQuotaSnapshot, ProviderQuotaStatus, RefreshProviderQuotaRequest,
    federation_headers, paths,
};
use zenpie_core::config::{AdminKeyRecord, ApiKeyRecord, GatewayConfig, PeerRecord};
use zenpie_core::crypto::{MasterKey, hash_secret};
use zenpie_host::HostPolicy;
use zenpie_host::probe::CrashGuard;
use zenpie_host::wasm::HttpPolicy;
use zenpie_x::dirs::Dirs;
use zenpie_x::json::{Value, json};

use super::providers::DesktopNodeRecord;
use crate::gateway::federation::PeerRuntime;
use crate::gateway::{Json, Query, Shared, SharedInit, admin, inference};

struct TempDirs {
    root: PathBuf,
    dirs: Dirs,
}

impl TempDirs {
    fn new(name: &str) -> Self {
        static SEQ: AtomicUsize = AtomicUsize::new(1);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "zenpie-gw-quota-test-{name}-{}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let dirs = Dirs::under(&root);
        dirs.ensure().expect("ensure temp dirs");
        Self { root, dirs }
    }
}

impl Drop for TempDirs {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

const TEST_ADMIN_KEY: &str = "adm_test_secret_key_1234";
const TEST_API_KEY: &str = "zp_test_api_key_5678";

fn make_shared(name: &str, instance_id: &str) -> (TempDirs, Arc<Shared>) {
    let tmp = TempDirs::new(name);
    let key = MasterKey::load(&tmp.dirs.data.join("master.key"), true).expect("master key");
    let mut cfg = GatewayConfig {
        instance_id: instance_id.to_string(),
        ..GatewayConfig::default()
    };
    cfg.admin_keys.push(AdminKeyRecord {
        id: "adm-test".into(),
        label: "test".into(),
        sha256: hash_secret(TEST_ADMIN_KEY),
        created_at: 1,
    });
    cfg.api_keys.push(ApiKeyRecord {
        id: "api-test".into(),
        label: "test".into(),
        sha256: hash_secret(TEST_API_KEY),
        agent: None,
        models: Vec::new(),
        allowed_zones: Vec::new(),
        allowed_envs: Vec::new(),
        profile: None,
        purpose: None,
        created_at: 1,
    });
    cfg.save(&tmp.dirs.data.join("gateway.json"))
        .expect("save gateway config");
    let guard = Arc::new(CrashGuard::open(&tmp.dirs.state).expect("crash guard"));
    let shared = Shared::new(SharedInit {
        dirs: tmp.dirs.clone(),
        instance_id: instance_id.to_string(),
        key,
        config: cfg,
        host_policy: HostPolicy::default(),
        http_policy: HttpPolicy::default(),
        allow_stdio_mcp: false,
        local_host_enabled: false,
        ota_relaunch_args: Vec::new(),
        guard,
        safe_mode: false,
    })
    .expect("build shared");
    (tmp, shared)
}

#[allow(clippy::too_many_arguments)]
fn add_peer_record(
    s: &Shared,
    id: &str,
    name: &str,
    zone: NetworkZone,
    inference_url: &str,
    admin_url: Option<&str>,
    api_key: &str,
    enabled: bool,
) {
    let sealed = GatewayConfig::seal_peer_api_key(&s.key, id, api_key).expect("seal peer key");
    s.mutate_config("test.add_peer", |cfg| {
        cfg.peers.push(PeerRecord {
            id: id.into(),
            name: name.into(),
            zone: zone.as_str().into(),
            env: None,
            inference_url: inference_url.into(),
            admin_url: admin_url.map(str::to_string),
            api_key: sealed.clone(),
            proxy: Some("direct".into()),
            extra_roots: Vec::new(),
            allow_insecure_http: true,
            enabled,
        });
        Ok(())
    })
    .expect("mutate peers");
}

fn write_desktop_nodes(s: &Shared, nodes: &[DesktopNodeRecord]) {
    let bytes = zenpie_x::json::to_vec_pretty(&nodes).expect("serialize desktop nodes");
    std::fs::write(s.dirs.data.join("desktop-nodes.json"), bytes).expect("write desktop nodes");
}

async fn spawn_mock_server(app: Router) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock server");
    let addr = listener.local_addr().expect("local addr");
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (addr, handle)
}

async fn response_json<T: for<'a> deser::Deserialize<'a>>(resp: axum::response::Response) -> T {
    let bytes = to_bytes(resp.into_body(), usize::MAX)
        .await
        .expect("read body");
    zenpie_x::json::from_slice(&bytes).expect("parse json body")
}

fn sample_entry(
    plugin_id: &str,
    provider_id: &str,
    status: ProviderQuotaStatus,
    balance: Option<f64>,
    raw: Option<Value>,
    fetched_at: u64,
) -> ProviderQuotaEntry {
    ProviderQuotaEntry {
        plugin_id: plugin_id.into(),
        provider_id: provider_id.into(),
        label: provider_id.to_uppercase(),
        quota_pool: None,
        status,
        quota: balance.map(|b| ProviderQuotaSnapshot {
            balance: Some(b),
            currency: Some("USD".into()),
            raw,
            ..ProviderQuotaSnapshot::default()
        }),
        message: (status == ProviderQuotaStatus::Error).then(|| "upstream error".into()),
        latency_ms: 15,
        fetched_at,
        node_id: None,
        node_name: None,
        node_zone: None,
    }
}

#[tokio::test]
async fn federation_catalog_advertises_quota_capability() {
    let (_tmp, shared) = make_shared("cat-cap", "inst_cat_cap");
    let app = inference::router(Arc::clone(&shared));

    let req = Request::builder()
        .method("GET")
        .uri(paths::FEDERATION_CATALOG)
        .header("authorization", format!("Bearer {TEST_API_KEY}"))
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let cat: FederationCatalog = response_json(resp).await;
    assert!(cat.capabilities.iter().any(|c| c == "quota"));
}

#[tokio::test]
async fn federation_quota_enforces_auth_loop_detection_and_sanitization() {
    let (_tmp, shared) = make_shared("fed-quota", "inst_remote_a");
    let now = zenpie_x::now_unix_secs();
    let mut ok_entry = sample_entry(
        "provider-openai",
        "openai",
        ProviderQuotaStatus::Ok,
        Some(42.5),
        Some(json!({"secret_raw": "must-strip"})),
        now,
    );
    ok_entry.node_id = Some("stale-node".into());
    ok_entry.node_name = Some("Stale".into());
    ok_entry.node_zone = Some(NetworkZone::External);

    let err_entry = sample_entry(
        "provider-claude",
        "anthropic",
        ProviderQuotaStatus::Error,
        None,
        None,
        now,
    );
    let unconf_entry = sample_entry(
        "provider-a",
        "unconf",
        ProviderQuotaStatus::Unconfigured,
        None,
        None,
        now,
    );
    let unsupp_entry = sample_entry(
        "provider-b",
        "unsupp",
        ProviderQuotaStatus::Unsupported,
        None,
        None,
        now,
    );
    shared.quota_cache.seed_local_for_test(
        true,
        now,
        ProviderQuotaResponse {
            fetched_at: now,
            entries: vec![ok_entry, err_entry, unconf_entry, unsupp_entry],
            remote_nodes: Vec::new(),
        },
    );

    let app = inference::router(Arc::clone(&shared));

    // 1. Missing auth -> 401
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(paths::FEDERATION_QUOTA)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // 2. Loop detected -> 508
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(paths::FEDERATION_QUOTA)
                .header("authorization", format!("Bearer {TEST_API_KEY}"))
                .header(federation_headers::VIA, "inst_other, inst_remote_a")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::LOOP_DETECTED);

    // 3. Valid request -> sanitized entries, raw stripped, Unconfigured/Unsupported dropped, request-id attached
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("{}?force=false", paths::FEDERATION_QUOTA))
                .header("authorization", format!("Bearer {TEST_API_KEY}"))
                .header(federation_headers::VIA, "inst_caller")
                .header(federation_headers::REQUEST_ID, "req_test_fed_1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get(federation_headers::REQUEST_ID)
            .and_then(|v| v.to_str().ok()),
        Some("req_test_fed_1")
    );
    let body: ProviderQuotaResponse = response_json(resp).await;
    assert!(body.remote_nodes.is_empty());
    assert_eq!(body.entries.len(), 2);
    assert_eq!(body.entries[0].provider_id, "openai");
    assert_eq!(body.entries[0].node_id, None);
    assert_eq!(body.entries[0].node_name, None);
    assert_eq!(body.entries[0].node_zone, None);
    assert!(body.entries[0].quota.as_ref().unwrap().raw.is_none());
    assert_eq!(body.entries[0].quota.as_ref().unwrap().balance, Some(42.5));
    assert_eq!(body.entries[1].provider_id, "anthropic");
    assert_eq!(body.entries[1].status, ProviderQuotaStatus::Error);

    // 4. Refresh auth, loop detection, and 400 validation
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(paths::FEDERATION_QUOTA_REFRESH)
                .header("content-type", "application/json")
                .body(Body::from(r#"{"plugin_id":"p","provider_id":"x"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(paths::FEDERATION_QUOTA_REFRESH)
                .header("authorization", format!("Bearer {TEST_API_KEY}"))
                .header(federation_headers::VIA, "inst_remote_a")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"plugin_id":"p","provider_id":"x"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::LOOP_DETECTED);

    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(paths::FEDERATION_QUOTA_REFRESH)
                .header("authorization", format!("Bearer {TEST_API_KEY}"))
                .header(federation_headers::REQUEST_ID, "req_bad_1")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"plugin_id":"  ","provider_id":"x"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        resp.headers()
            .get(federation_headers::REQUEST_ID)
            .and_then(|v| v.to_str().ok()),
        Some("req_bad_1")
    );
}

#[tokio::test]
async fn admin_quota_aggregation_merging_fallback_unreachable_and_cache() {
    let (_tmp, shared) = make_shared("agg-test", "inst_local_main");
    let now = zenpie_x::now_unix_secs();

    // Seed local quota cache with 1 local entry.
    shared.quota_cache.seed_local_for_test(
        true,
        now,
        ProviderQuotaResponse {
            fetched_at: now - 10,
            entries: vec![sample_entry(
                "provider-local",
                "local-p",
                ProviderQuotaStatus::Ok,
                Some(10.0),
                None,
                now - 10,
            )],
            remote_nodes: Vec::new(),
        },
    );

    // Mock Peer A: supports federation quota API.
    let peer_a_hits = Arc::new(AtomicUsize::new(0));
    let peer_a_hits_c = Arc::clone(&peer_a_hits);
    let peer_a_app = Router::new().route(
        paths::FEDERATION_QUOTA,
        get(move |headers: HeaderMap| {
            let hits = Arc::clone(&peer_a_hits_c);
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                assert_eq!(
                    headers.get("authorization").and_then(|v| v.to_str().ok()),
                    Some("Bearer key-peer-a")
                );
                assert_eq!(
                    headers
                        .get(federation_headers::VIA)
                        .and_then(|v| v.to_str().ok()),
                    Some("inst_local_main")
                );
                assert_eq!(
                    headers
                        .get(federation_headers::HOPS_REMAINING)
                        .and_then(|v| v.to_str().ok()),
                    Some("0")
                );
                let ts = zenpie_x::now_unix_secs() + 5;
                Json(ProviderQuotaResponse {
                    fetched_at: ts,
                    entries: vec![
                        sample_entry(
                            "provider-z",
                            "z-prov",
                            ProviderQuotaStatus::Ok,
                            Some(99.0),
                            Some(json!({"raw": "strip-me"})),
                            ts,
                        ),
                        sample_entry(
                            "provider-a",
                            "a-prov",
                            ProviderQuotaStatus::Error,
                            None,
                            None,
                            ts,
                        ),
                        sample_entry(
                            "provider-skip",
                            "skip-unconf",
                            ProviderQuotaStatus::Unconfigured,
                            None,
                            None,
                            ts,
                        ),
                    ],
                    remote_nodes: Vec::new(),
                })
            }
        }),
    );
    let (peer_a_addr, peer_a_task) = spawn_mock_server(peer_a_app).await;

    // Mock Peer B: older gateway -> 404 on federation quota, falls back to Admin API.
    let peer_b_fed_hits = Arc::new(AtomicUsize::new(0));
    let peer_b_admin_hits = Arc::new(AtomicUsize::new(0));
    let peer_b_fed_c = Arc::clone(&peer_b_fed_hits);
    let peer_b_admin_c = Arc::clone(&peer_b_admin_hits);
    let peer_b_app = Router::new()
        .route(
            paths::FEDERATION_QUOTA,
            get(move || {
                let hits = Arc::clone(&peer_b_fed_c);
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    StatusCode::NOT_FOUND
                }
            }),
        )
        .route(
            paths::PROVIDERS_QUOTA,
            get(
                move |headers: HeaderMap,
                      Query(q): Query<std::collections::BTreeMap<String, String>>| {
                    let hits = Arc::clone(&peer_b_admin_c);
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        assert_eq!(
                            headers.get(ADMIN_HEADER).and_then(|v| v.to_str().ok()),
                            Some("adm-key-peer-b")
                        );
                        assert_eq!(q.get("configured_only").map(String::as_str), Some("true"));
                        assert!(!q.contains_key("include_remotes"));
                        let ts = zenpie_x::now_unix_secs();
                        Json(ProviderQuotaResponse {
                            fetched_at: ts,
                            entries: vec![
                                sample_entry(
                                    "provider-b",
                                    "b-prov",
                                    ProviderQuotaStatus::Ok,
                                    Some(25.0),
                                    Some(json!({"raw": "strip-b"})),
                                    ts,
                                ),
                                sample_entry(
                                    "provider-b",
                                    "b-unsupp",
                                    ProviderQuotaStatus::Unsupported,
                                    None,
                                    None,
                                    ts,
                                ),
                            ],
                            remote_nodes: Vec::new(),
                        })
                    }
                },
            ),
        );
    let (peer_b_addr, peer_b_task) = spawn_mock_server(peer_b_app).await;

    // Mock Peer C: Unreachable peer (must NOT be hit when !force).
    let peer_c_hits = Arc::new(AtomicUsize::new(0));
    let peer_c_hits_c = Arc::clone(&peer_c_hits);
    let peer_c_app = Router::new().route(
        paths::FEDERATION_QUOTA,
        get(move || {
            let hits = Arc::clone(&peer_c_hits_c);
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                let ts = zenpie_x::now_unix_secs();
                Json(ProviderQuotaResponse {
                    fetched_at: ts,
                    entries: vec![sample_entry(
                        "provider-c",
                        "c-prov",
                        ProviderQuotaStatus::Ok,
                        Some(7.0),
                        None,
                        ts,
                    )],
                    remote_nodes: Vec::new(),
                })
            }
        }),
    );
    let (peer_c_addr, peer_c_task) = spawn_mock_server(peer_c_app).await;

    // Mock Desktop-only Node D (no PeerRecord, only desktop-nodes.json).
    let desk_d_hits = Arc::new(AtomicUsize::new(0));
    let desk_d_hits_c = Arc::clone(&desk_d_hits);
    let desk_d_app = Router::new().route(
        paths::PROVIDERS_QUOTA,
        get(move |headers: HeaderMap| {
            let hits = Arc::clone(&desk_d_hits_c);
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                assert_eq!(
                    headers.get(ADMIN_HEADER).and_then(|v| v.to_str().ok()),
                    Some("adm-key-desk-d")
                );
                let ts = zenpie_x::now_unix_secs();
                Json(ProviderQuotaResponse {
                    fetched_at: ts,
                    entries: vec![sample_entry(
                        "provider-d",
                        "d-prov",
                        ProviderQuotaStatus::Ok,
                        Some(55.0),
                        None,
                        ts,
                    )],
                    remote_nodes: Vec::new(),
                })
            }
        }),
    );
    let (desk_d_addr, desk_d_task) = spawn_mock_server(desk_d_app).await;

    add_peer_record(
        &shared,
        "peer-a",
        "Office Mac",
        NetworkZone::Intranet,
        &format!("http://{peer_a_addr}"),
        None,
        "key-peer-a",
        true,
    );
    add_peer_record(
        &shared,
        "peer-b",
        "Legacy Box",
        NetworkZone::External,
        &format!("http://{peer_b_addr}"),
        Some(&format!("http://{peer_b_addr}")),
        "key-peer-b",
        true,
    );
    add_peer_record(
        &shared,
        "peer-c",
        "Down Box",
        NetworkZone::Intranet,
        &format!("http://{peer_c_addr}"),
        None,
        "key-peer-c",
        true,
    );
    add_peer_record(
        &shared,
        "peer-disabled",
        "Disabled Box",
        NetworkZone::External,
        &format!("http://{peer_a_addr}"),
        None,
        "key-disabled",
        false,
    );
    shared.peers.set_runtime(
        "peer-c",
        PeerRuntime {
            health: PeerHealth::Unreachable,
            last_error: Some("connection refused".into()),
            ..PeerRuntime::default()
        },
    );
    write_desktop_nodes(
        &shared,
        &[
            DesktopNodeRecord {
                id: "peer-b".into(),
                name: "Legacy Box".into(),
                zone: NetworkZone::External,
                env: None,
                inference_url: format!("http://{peer_b_addr}"),
                admin_url: Some(format!("http://{peer_b_addr}")),
                admin_key: Some("adm-key-peer-b".into()),
            },
            DesktopNodeRecord {
                id: "desk-d".into(),
                name: "Desktop Only".into(),
                zone: NetworkZone::Intranet,
                env: None,
                inference_url: format!("http://{desk_d_addr}"),
                admin_url: Some(format!("http://{desk_d_addr}")),
                admin_key: Some("adm-key-desk-d".into()),
            },
            DesktopNodeRecord {
                id: "peer-disabled".into(),
                name: "Disabled Box".into(),
                zone: NetworkZone::External,
                env: None,
                inference_url: format!("http://{peer_a_addr}"),
                admin_url: Some(format!("http://{peer_a_addr}")),
                admin_key: Some("adm-disabled".into()),
            },
        ],
    );

    let app = admin::rpc_router(Arc::clone(&shared));

    // 1. include_remotes=false (default) -> zero remote calls, local only.
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("{}?configured_only=true", paths::PROVIDERS_QUOTA))
                .header(ADMIN_HEADER, TEST_ADMIN_KEY)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let local_only: ProviderQuotaResponse = response_json(resp).await;
    assert_eq!(local_only.entries.len(), 1);
    assert!(local_only.remote_nodes.is_empty());
    assert_eq!(peer_a_hits.load(Ordering::SeqCst), 0);
    assert_eq!(peer_b_fed_hits.load(Ordering::SeqCst), 0);
    assert_eq!(desk_d_hits.load(Ordering::SeqCst), 0);

    // 2. include_remotes=true -> concurrent fetch, 404 fallback, unreachable fast path, disabled excluded.
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!(
                    "{}?configured_only=true&include_remotes=true",
                    paths::PROVIDERS_QUOTA
                ))
                .header(ADMIN_HEADER, TEST_ADMIN_KEY)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let agg: ProviderQuotaResponse = response_json(resp).await;

    // Remote nodes sorted by node_id: desk-d, peer-a, peer-b, peer-c (peer-disabled excluded).
    let node_ids: Vec<&str> = agg
        .remote_nodes
        .iter()
        .map(|n| n.node_id.as_str())
        .collect();
    assert_eq!(node_ids, vec!["desk-d", "peer-a", "peer-b", "peer-c"]);
    assert!(agg.remote_nodes[0].reachable);
    assert!(agg.remote_nodes[1].reachable);
    assert!(agg.remote_nodes[2].reachable);
    assert!(!agg.remote_nodes[3].reachable);
    assert_eq!(
        agg.remote_nodes[3].error.as_deref(),
        Some("connection refused")
    );

    // Unreachable peer-c was NOT hit on the network!
    assert_eq!(peer_c_hits.load(Ordering::SeqCst), 0);
    // Peer B tried federation (404) and fell back to Admin API.
    assert_eq!(peer_b_fed_hits.load(Ordering::SeqCst), 1);
    assert_eq!(peer_b_admin_hits.load(Ordering::SeqCst), 1);

    // Entries order: local first, then remote sorted by (node_id, plugin_id, provider_id).
    let entry_keys: Vec<(Option<&str>, &str, &str)> = agg
        .entries
        .iter()
        .map(|e| {
            (
                e.node_id.as_deref(),
                e.plugin_id.as_str(),
                e.provider_id.as_str(),
            )
        })
        .collect();
    assert_eq!(
        entry_keys,
        vec![
            (None, "provider-local", "local-p"),
            (Some("desk-d"), "provider-d", "d-prov"),
            (Some("peer-a"), "provider-a", "a-prov"),
            (Some("peer-a"), "provider-z", "z-prov"),
            (Some("peer-b"), "provider-b", "b-prov"),
        ]
    );
    // Verify raw stripped & node metadata stamped.
    let peer_a_z = agg
        .entries
        .iter()
        .find(|e| e.node_id.as_deref() == Some("peer-a") && e.provider_id == "z-prov")
        .unwrap();
    assert_eq!(peer_a_z.node_name.as_deref(), Some("Office Mac"));
    assert_eq!(peer_a_z.node_zone, Some(NetworkZone::Intranet));
    assert!(peer_a_z.quota.as_ref().unwrap().raw.is_none());
    // fetched_at is max across local and remote.
    assert!(agg.fetched_at >= now + 5);

    // 3. Second non-force call uses per-node remote cache -> no additional hits!
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!(
                    "{}?configured_only=true&include_remotes=true",
                    paths::PROVIDERS_QUOTA
                ))
                .header(ADMIN_HEADER, TEST_ADMIN_KEY)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(peer_a_hits.load(Ordering::SeqCst), 1);
    assert_eq!(peer_b_admin_hits.load(Ordering::SeqCst), 1);
    assert_eq!(desk_d_hits.load(Ordering::SeqCst), 1);

    // 4. force=true bypasses cache AND bypasses Unreachable fast path -> peer-c is now queried!
    let resp = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!(
                    "{}?configured_only=true&include_remotes=true&force=true",
                    paths::PROVIDERS_QUOTA
                ))
                .header(ADMIN_HEADER, TEST_ADMIN_KEY)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let forced: ProviderQuotaResponse = response_json(resp).await;
    assert_eq!(peer_a_hits.load(Ordering::SeqCst), 2);
    assert_eq!(peer_c_hits.load(Ordering::SeqCst), 1);
    let peer_c_status = forced
        .remote_nodes
        .iter()
        .find(|n| n.node_id == "peer-c")
        .unwrap();
    assert!(peer_c_status.reachable);
    assert!(
        forced
            .entries
            .iter()
            .any(|e| e.node_id.as_deref() == Some("peer-c") && e.provider_id == "c-prov")
    );

    // 5. Removing a peer clears its remote quota cache entry.
    assert!(shared.quota_cache.get_remote_stale("peer-a").is_some());
    shared.remove_peer("peer-a").expect("remove peer-a");
    assert!(shared.quota_cache.get_remote_stale("peer-a").is_none());

    peer_a_task.abort();
    peer_b_task.abort();
    peer_c_task.abort();
    desk_d_task.abort();
}

#[tokio::test]
async fn admin_remote_quota_refresh_routes_federation_and_admin_fallback() {
    let (_tmp, shared) = make_shared("remote-refresh", "inst_local_ref");
    let now = zenpie_x::now_unix_secs();

    // Mock Peer A: supports POST /v1/federation/quota/refresh.
    let peer_a_app = Router::new()
        .route(
            paths::FEDERATION_QUOTA,
            get(move || async move {
                Json(ProviderQuotaResponse {
                    fetched_at: now,
                    entries: vec![sample_entry(
                        "provider-openai",
                        "openai",
                        ProviderQuotaStatus::Ok,
                        Some(10.0),
                        None,
                        now,
                    )],
                    remote_nodes: Vec::new(),
                })
            }),
        )
        .route(
            paths::FEDERATION_QUOTA_REFRESH,
            post(
                move |headers: HeaderMap, Json(req): Json<RefreshProviderQuotaRequest>| async move {
                    assert_eq!(
                        headers.get("authorization").and_then(|v| v.to_str().ok()),
                        Some("Bearer key-ref-a")
                    );
                    assert_eq!(
                        headers
                            .get(federation_headers::HOPS_REMAINING)
                            .and_then(|v| v.to_str().ok()),
                        Some("0")
                    );
                    assert_eq!(req.node_id, None);
                    assert_eq!(req.plugin_id, "provider-openai");
                    assert_eq!(req.provider_id, "openai");
                    Json(sample_entry(
                        &req.plugin_id,
                        &req.provider_id,
                        ProviderQuotaStatus::Ok,
                        Some(88.8),
                        Some(json!({"raw": "must-strip"})),
                        now + 10,
                    ))
                },
            ),
        );
    let (peer_a_addr, peer_a_task) = spawn_mock_server(peer_a_app).await;

    // Mock Peer B: 405 on federation refresh -> falls back to Admin API refresh.
    let peer_b_app = Router::new()
        .route(
            paths::FEDERATION_QUOTA_REFRESH,
            post(|| async { StatusCode::METHOD_NOT_ALLOWED }),
        )
        .route(
            paths::PROVIDERS_QUOTA_REFRESH,
            post(
                move |headers: HeaderMap, Json(req): Json<RefreshProviderQuotaRequest>| async move {
                    assert_eq!(
                        headers.get(ADMIN_HEADER).and_then(|v| v.to_str().ok()),
                        Some("adm-ref-b")
                    );
                    assert_eq!(req.node_id, None);
                    Json(sample_entry(
                        &req.plugin_id,
                        &req.provider_id,
                        ProviderQuotaStatus::Ok,
                        Some(77.7),
                        Some(json!({"raw": "strip-b"})),
                        now + 12,
                    ))
                },
            ),
        );
    let (peer_b_addr, peer_b_task) = spawn_mock_server(peer_b_app).await;

    // Mock Desktop-only Node C: no PeerRecord, routes directly to Admin API refresh.
    let desk_c_app = Router::new().route(
        paths::PROVIDERS_QUOTA_REFRESH,
        post(
            move |headers: HeaderMap, Json(req): Json<RefreshProviderQuotaRequest>| async move {
                assert_eq!(
                    headers.get(ADMIN_HEADER).and_then(|v| v.to_str().ok()),
                    Some("adm-ref-c")
                );
                assert_eq!(req.node_id, None);
                Json(sample_entry(
                    &req.plugin_id,
                    &req.provider_id,
                    ProviderQuotaStatus::Ok,
                    Some(66.6),
                    Some(json!({"raw": "strip-c"})),
                    now + 15,
                ))
            },
        ),
    );
    let (desk_c_addr, desk_c_task) = spawn_mock_server(desk_c_app).await;

    add_peer_record(
        &shared,
        "peer-a",
        "Mac A",
        NetworkZone::Intranet,
        &format!("http://{peer_a_addr}"),
        None,
        "key-ref-a",
        true,
    );
    add_peer_record(
        &shared,
        "peer-b",
        "Legacy B",
        NetworkZone::External,
        &format!("http://{peer_b_addr}"),
        Some(&format!("http://{peer_b_addr}")),
        "key-ref-b",
        true,
    );
    write_desktop_nodes(
        &shared,
        &[
            DesktopNodeRecord {
                id: "peer-b".into(),
                name: "Legacy B".into(),
                zone: NetworkZone::External,
                env: None,
                inference_url: format!("http://{peer_b_addr}"),
                admin_url: Some(format!("http://{peer_b_addr}")),
                admin_key: Some("adm-ref-b".into()),
            },
            DesktopNodeRecord {
                id: "desk-c".into(),
                name: "Desktop C".into(),
                zone: NetworkZone::Intranet,
                env: None,
                inference_url: format!("http://{desk_c_addr}"),
                admin_url: Some(format!("http://{desk_c_addr}")),
                admin_key: Some("adm-ref-c".into()),
            },
        ],
    );

    let app = admin::rpc_router(Arc::clone(&shared));

    // Warm peer-a cache first via include_remotes=true.
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!(
                    "{}?configured_only=true&include_remotes=true",
                    paths::PROVIDERS_QUOTA
                ))
                .header(ADMIN_HEADER, TEST_ADMIN_KEY)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // 1. Refresh peer-a via Federation API.
    let req_body = zenpie_x::json::to_vec(&RefreshProviderQuotaRequest {
        plugin_id: "provider-openai".into(),
        provider_id: "openai".into(),
        node_id: Some("peer-a".into()),
    })
    .unwrap();
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(paths::PROVIDERS_QUOTA_REFRESH)
                .header(ADMIN_HEADER, TEST_ADMIN_KEY)
                .header("content-type", "application/json")
                .body(Body::from(req_body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let refreshed_a: ProviderQuotaEntry = response_json(resp).await;
    assert_eq!(refreshed_a.node_id.as_deref(), Some("peer-a"));
    assert_eq!(refreshed_a.node_name.as_deref(), Some("Mac A"));
    assert_eq!(refreshed_a.node_zone, Some(NetworkZone::Intranet));
    assert_eq!(refreshed_a.quota.as_ref().unwrap().balance, Some(88.8));
    assert!(refreshed_a.quota.as_ref().unwrap().raw.is_none());

    // Cached remote entry for peer-a was updated in place!
    let cached_a = shared.quota_cache.get_remote_stale("peer-a").unwrap();
    assert_eq!(cached_a.entries.len(), 1);
    assert_eq!(
        cached_a.entries[0].quota.as_ref().unwrap().balance,
        Some(88.8)
    );

    // 2. Refresh peer-b falls back to Admin API on 405.
    let req_body = zenpie_x::json::to_vec(&RefreshProviderQuotaRequest {
        plugin_id: "provider-claude".into(),
        provider_id: "anthropic".into(),
        node_id: Some("peer-b".into()),
    })
    .unwrap();
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(paths::PROVIDERS_QUOTA_REFRESH)
                .header(ADMIN_HEADER, TEST_ADMIN_KEY)
                .header("content-type", "application/json")
                .body(Body::from(req_body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let refreshed_b: ProviderQuotaEntry = response_json(resp).await;
    assert_eq!(refreshed_b.node_id.as_deref(), Some("peer-b"));
    assert_eq!(refreshed_b.node_name.as_deref(), Some("Legacy B"));
    assert_eq!(refreshed_b.node_zone, Some(NetworkZone::External));
    assert_eq!(refreshed_b.quota.as_ref().unwrap().balance, Some(77.7));
    assert!(refreshed_b.quota.as_ref().unwrap().raw.is_none());

    // 3. Refresh desktop-only node routes directly to Admin API.
    let req_body = zenpie_x::json::to_vec(&RefreshProviderQuotaRequest {
        plugin_id: "provider-gemini".into(),
        provider_id: "gemini".into(),
        node_id: Some("desk-c".into()),
    })
    .unwrap();
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(paths::PROVIDERS_QUOTA_REFRESH)
                .header(ADMIN_HEADER, TEST_ADMIN_KEY)
                .header("content-type", "application/json")
                .body(Body::from(req_body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let refreshed_c: ProviderQuotaEntry = response_json(resp).await;
    assert_eq!(refreshed_c.node_id.as_deref(), Some("desk-c"));
    assert_eq!(refreshed_c.node_name.as_deref(), Some("Desktop C"));
    assert_eq!(refreshed_c.node_zone, Some(NetworkZone::Intranet));
    assert_eq!(refreshed_c.quota.as_ref().unwrap().balance, Some(66.6));
    assert!(refreshed_c.quota.as_ref().unwrap().raw.is_none());

    // 4. Unknown node_id returns 404.
    let req_body = zenpie_x::json::to_vec(&RefreshProviderQuotaRequest {
        plugin_id: "provider-openai".into(),
        provider_id: "openai".into(),
        node_id: Some("nonexistent".into()),
    })
    .unwrap();
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(paths::PROVIDERS_QUOTA_REFRESH)
                .header(ADMIN_HEADER, TEST_ADMIN_KEY)
                .header("content-type", "application/json")
                .body(Body::from(req_body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    peer_a_task.abort();
    peer_b_task.abort();
    desk_c_task.abort();
}

#[tokio::test]
async fn admin_remote_quota_failure_preserves_stale_cache_and_invalidate_clears() {
    let (_tmp, shared) = make_shared("stale-preserve", "inst_local_stale");
    let now = zenpie_x::now_unix_secs();

    let call_count = Arc::new(AtomicUsize::new(0));
    let call_count_c = Arc::clone(&call_count);
    let peer_app = Router::new().route(
        paths::FEDERATION_QUOTA,
        get(move || {
            let count = Arc::clone(&call_count_c);
            async move {
                let n = count.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    (
                        StatusCode::OK,
                        Json(ProviderQuotaResponse {
                            fetched_at: now,
                            entries: vec![sample_entry(
                                "provider-openai",
                                "openai",
                                ProviderQuotaStatus::Ok,
                                Some(33.3),
                                None,
                                now,
                            )],
                            remote_nodes: Vec::new(),
                        }),
                    )
                        .into_response()
                } else {
                    (StatusCode::INTERNAL_SERVER_ERROR, "boom").into_response()
                }
            }
        }),
    );
    let (peer_addr, peer_task) = spawn_mock_server(peer_app).await;
    add_peer_record(
        &shared,
        "peer-flaky",
        "Flaky Node",
        NetworkZone::External,
        &format!("http://{peer_addr}"),
        None,
        "key-flaky",
        true,
    );

    let app = admin::rpc_router(Arc::clone(&shared));

    // First call succeeds and populates remote cache.
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!(
                    "{}?configured_only=true&include_remotes=true",
                    paths::PROVIDERS_QUOTA
                ))
                .header(ADMIN_HEADER, TEST_ADMIN_KEY)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let first: ProviderQuotaResponse = response_json(resp).await;
    assert_eq!(first.remote_nodes.len(), 1);
    assert!(first.remote_nodes[0].reachable);
    assert_eq!(first.entries.len(), 1);
    assert_eq!(first.entries[0].quota.as_ref().unwrap().balance, Some(33.3));

    // Second call with force=true hits 500 -> keeps stale cached entry, marks reachable=false + error.
    let resp = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!(
                    "{}?configured_only=true&include_remotes=true&force=true",
                    paths::PROVIDERS_QUOTA
                ))
                .header(ADMIN_HEADER, TEST_ADMIN_KEY)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let second: ProviderQuotaResponse = response_json(resp).await;
    assert_eq!(second.remote_nodes.len(), 1);
    assert!(!second.remote_nodes[0].reachable);
    assert!(
        second.remote_nodes[0]
            .error
            .as_deref()
            .is_some_and(|e| e.contains("500"))
    );
    assert_eq!(second.remote_nodes[0].fetched_at, now);
    assert_eq!(second.entries.len(), 1);
    assert_eq!(
        second.entries[0].quota.as_ref().unwrap().balance,
        Some(33.3)
    );

    // quota_cache.invalidate() clears remote cache entries too.
    shared.quota_cache.invalidate();
    assert!(shared.quota_cache.get_remote_stale("peer-flaky").is_none());

    peer_task.abort();
}
