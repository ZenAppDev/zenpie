use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use axum::Json;
use serde_json::json;
use zenpie_api::{
    McpOAuthAppInput, McpOAuthAuthorizeRequest, McpOAuthAuthorizeResponse, McpOAuthFinishRequest,
    McpOAuthFinishResponse, McpOAuthLogoutResponse, McpServerTestResult,
};
use zenpie_core::config::GatewayConfig;
use zenpie_core::crypto::MasterKey;
use zenpie_host::Slot;
use zenpie_host::bus::{ErrorCode, PluginError};

use super::test_fixtures::{
    MockAsMode, MockMcpOAuthPlugin, recv_json, setup_shared_with_server, start_mock_oauth_as,
    start_mock_remote_mcp,
};
use super::*;
use crate::gateway::inference;
use crate::gateway::mcp_servers::config::{
    PreparedUpsertCommit, commit_prepared_upsert, extract_oauth_secret_and_meta,
};

#[test]
fn redirect_url_and_authorization_url_guards_reject_unsafe_inputs() {
    for ok in [
        "http://127.0.0.1:54321/callback",
        "http://localhost:33418/callback",
        "http://[::1]:55555/callback",
    ] {
        assert!(validate_loopback_redirect_uri(ok).is_ok(), "{ok}");
    }
    for bad in [
        "",
        "https://127.0.0.1:54321/callback",
        "http://127.0.0.1/callback",
        "http://127.0.0.1:0/callback",
        "http://evil.example.com:54321/callback",
        "http://user:pass@127.0.0.1:54321/callback",
        "http://127.0.0.1:54321/callback#frag",
    ] {
        assert!(validate_loopback_redirect_uri(bad).is_err(), "{bad}");
    }

    assert!(validate_authorization_url("https://auth.example.com/authorize?x=1").is_ok());
    assert!(validate_authorization_url("http://127.0.0.1:9999/authorize").is_ok());
    for bad in [
        "file:///etc/passwd",
        "smb://evil/share",
        "javascript:alert(1)",
        "https://user:pass@auth.example.com/authorize",
    ] {
        assert!(validate_authorization_url(bad).is_err(), "{bad}");
    }

    assert!(validate_host_grants(&["auth.example.com".into()], false).is_ok());
    for bad in [
        vec!["169.254.169.254".into()],
        vec!["0.0.0.0".into()],
        vec!["fe80::1".into()],
        vec!["bad host".into()],
        vec![],
    ] {
        assert!(validate_host_grants(&bad, false).is_err(), "{bad:?}");
    }
}

#[test]
fn pending_flow_store_bounds_size_expires_ttl_and_enforces_atomic_one_time_claim() {
    let mut store = PendingMcpOAuthFlows::default();
    let t0 = Instant::now();
    for i in 0..40 {
        store.insert(PendingMcpOAuthFlow {
            plugin_id: "sample-mcp".into(),
            server_id: "notion".into(),
            server_url: "https://mcp.notion.com/mcp".into(),
            state: format!("st_{i}"),
            code_verifier: format!("pkce_secret_{i}"),
            redirect_uri: "http://127.0.0.1:5000/callback".into(),
            pending_client: json!({"client_secret": "very-secret"}),
            created_at: t0,
        });
    }
    assert_eq!(store.len(), MAX_PENDING_FLOWS);
    assert!(store.claim("sample-mcp", "notion", "st_0", t0).is_none());

    let claimed = store
        .claim("sample-mcp", "notion", "st_39", t0)
        .expect("first claim succeeds");
    let dbg = format!("{claimed:?}");
    assert!(!dbg.contains("pkce_secret_39"));
    assert!(!dbg.contains("very-secret"));
    assert!(store.claim("sample-mcp", "notion", "st_39", t0).is_none());

    let expired_t = t0 + PENDING_FLOW_TTL + Duration::from_secs(1);
    assert!(
        store
            .claim("sample-mcp", "notion", "st_38", expired_t)
            .is_none()
    );
    assert_eq!(store.len(), 0);
}

#[test]
fn parse_oauth_401_signal_and_static_client_secret_commit_work() {
    assert_eq!(
        parse_oauth_401_signal(&PluginError::new(
            ErrorCode::AuthExpired,
            "mcp_oauth_401:notion:deadbeef01234567"
        )),
        Some(("notion".into(), Some("deadbeef01234567".into())))
    );
    assert_eq!(
        parse_oauth_401_signal(&PluginError::new(
            ErrorCode::AuthExpired,
            "mcp_oauth_401:notion"
        )),
        Some(("notion".into(), None))
    );
    assert!(
        parse_oauth_401_signal(&PluginError::new(
            ErrorCode::Unauthorized,
            "mcp_oauth_401:notion"
        ))
        .is_none()
    );

    let (slot, meta) = extract_oauth_secret_and_meta(Some(&McpOAuthAppInput {
        enabled: true,
        client_id: Some("gh-client".into()),
        client_secret: Some("gh-super-secret".into()),
        callback_port: Some(33418),
        scopes: Some("repo read:user".into()),
        ..McpOAuthAppInput::default()
    }))
    .expect("valid oauth app input");
    assert!(slot.is_some());
    assert!(!meta.to_string().contains("gh-super-secret"));
    assert_eq!(meta["has_client_secret"], true);

    let key = MasterKey::generate().expect("key");
    let mut cfg = GatewayConfig::default();
    let settings0 = cfg.settings("sample-mcp", MODULE);
    let plan = json!({
        "ok": true,
        "id": "gh",
        "transport": "http",
        "host": "api.githubcopilot.com",
        "settings": {
            "servers": [{
                "id": "gh",
                "label": "GitHub",
                "url": "https://api.githubcopilot.com/mcp",
                "oauth": {
                    "enabled": true,
                    "client_id": "gh-client",
                    "client_secret_pool": "mcp-gh-oauth-client",
                    "callback_port": 33418,
                    "custom_scopes": "repo read:user"
                }
            }],
            "assignments": []
        },
        "secret_ops": [{
            "kind": "oauth_client_secret",
            "index": 0,
            "name": "oauth_client_secret",
            "pool": "mcp-gh-oauth-client",
            "existed_on_server": false,
            "has_value": true
        }],
        "orphan_pools": []
    });
    commit_prepared_upsert(
        &mut cfg,
        &PreparedUpsertCommit {
            master_key: &key,
            plugin_id: "sample-mcp",
            expected_settings: &settings0,
            plan: &plan,
            header_slots: &[],
            env_slots: &[],
            oauth_secret_slot: slot.as_ref(),
            validated_host: Some("api.githubcopilot.com"),
        },
    )
    .expect("commit oauth secret");
    assert!(
        !cfg.settings("sample-mcp", MODULE)
            .to_string()
            .contains("gh-super-secret")
    );
    assert_eq!(
        cfg.pool_keys(&key, "sample-mcp", "mcp-gh-oauth-client")
            .expect("plain")[0]
            .secret,
        "gh-super-secret"
    );
}

#[tokio::test]
async fn e2e_oauth_happy_path_single_flight_rotation_dead_and_logout() {
    let (as_url, as_state) = start_mock_oauth_as(MockAsMode::Dcr).await;
    let (mcp_url, mcp_state) = start_mock_remote_mcp(as_url.clone()).await;
    let dir = tempfile::tempdir().expect("tempdir");
    let shared = setup_shared_with_server(
        &dir,
        json!({"id": "srv1", "label": "Remote OAuth MCP", "url": mcp_url, "oauth": {"enabled": true}}),
        None,
    );
    let client = zenpie_core::net::http_client(&zenpie_core::net::NetConfig {
        no_proxy: true,
        ..Default::default()
    })
    .expect("http client");
    shared
        .bus
        .activate(
            Slot::Mcp,
            "mock-mcp",
            Arc::new(MockMcpOAuthPlugin {
                plugin_id: "mock-mcp".into(),
                shared: Arc::clone(&shared),
                http: client.clone(),
                require_as_host_grant: true,
            }),
        )
        .expect("activate mock-mcp");

    // 1. Authorize -> needs_host_grant for AS host
    let Json(resp1): Json<McpOAuthAuthorizeResponse> = oauth_authorize(
        State(Arc::clone(&shared)),
        Path("srv1".into()),
        Json(McpOAuthAuthorizeRequest {
            redirect_uri: "http://127.0.0.1:54321/callback".into(),
            ..Default::default()
        }),
    )
    .await
    .expect("needs_host_grant");
    assert_eq!(resp1.status, "needs_host_grant");
    assert_eq!(resp1.hosts, vec!["127.0.0.1".to_string()]);

    // Grant AS host -> authorize succeeds with CSPRNG S256 PKCE
    shared
        .mutate_config("grant", |cfg| {
            cfg.granted_hosts
                .entry("mock-mcp".into())
                .or_default()
                .push("127.0.0.1".into());
            Ok(())
        })
        .expect("grant host");
    let Json(resp2) = oauth_authorize(
        State(Arc::clone(&shared)),
        Path("srv1".into()),
        Json(McpOAuthAuthorizeRequest {
            redirect_uri: "http://127.0.0.1:54321/callback".into(),
            ..Default::default()
        }),
    )
    .await
    .expect("authorize ready");
    assert_eq!(resp2.status, "ready");
    let auth_id = resp2.auth_id.clone().expect("auth_id");
    let verify_url = Url::parse(resp2.verification_uri.as_deref().expect("verification_uri"))
        .expect("parse verification_uri");
    let q: BTreeMap<String, String> = verify_url.query_pairs().into_owned().collect();
    assert_eq!(q.get("state").map(String::as_str), Some(auth_id.as_str()));
    assert_eq!(
        q.get("code_challenge_method").map(String::as_str),
        Some("S256")
    );
    *as_state.expected_code_challenge.lock().expect("pkce lock") = q.get("code_challenge").cloned();

    // 2. Finish -> exchanges code + verifier, encrypts into KeyPool (enc:v1:), zero plaintext in settings
    let cb_url = format!("http://127.0.0.1:54321/callback?code=auth-code-123&state={auth_id}");
    let Json(fin): Json<McpOAuthFinishResponse> = oauth_finish(
        State(Arc::clone(&shared)),
        Path("srv1".into()),
        Json(McpOAuthFinishRequest {
            auth_id: auth_id.clone(),
            callback_url: cb_url.clone(),
        }),
    )
    .await
    .expect("oauth finish");
    assert_eq!(fin.status, "ok");
    let oauth_info = fin
        .server
        .as_ref()
        .expect("finish server")
        .oauth
        .as_ref()
        .expect("finish oauth");
    assert!(oauth_info.signed_in);
    assert!(oauth_info.has_refresh_token);

    let cfg = shared.config();
    assert!(
        cfg.keypools["mock-mcp"]["mcp-srv1-oauth"].keys[0]
            .secret
            .starts_with("enc:v1:")
    );
    let settings_str = cfg.settings("mock-mcp", MODULE).to_string();
    assert!(!settings_str.contains("access_1"));
    assert!(!settings_str.contains("refresh_1"));
    assert!(!settings_str.contains("dcr-secret-1"));

    // One-time claim: reusing auth_id must fail
    assert!(
        oauth_finish(
            State(Arc::clone(&shared)),
            Path("srv1".into()),
            Json(McpOAuthFinishRequest {
                auth_id,
                callback_url: cb_url,
            }),
        )
        .await
        .is_err()
    );

    // 3. test_server succeeds with access_1
    let Json(test_res): Json<McpServerTestResult> =
        super::super::test_server(State(Arc::clone(&shared)), Path("srv1".into()))
            .await
            .expect("test server");
    assert!(test_res.ok);
    assert_eq!(test_res.tool_count, Some(1));

    // 4. Expire access_1 -> 3 concurrent /mcp tools/call trigger EXACTLY ONE /token refresh!
    *mcp_state.accepted_token.lock().expect("token lock") = "access_2".into();
    let inf_listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("bind inference");
    let inf_addr = inf_listener.local_addr().expect("inference addr");
    let inf_app = inference::router(Arc::clone(&shared));
    tokio::spawn(async move {
        let _ = axum::serve(inf_listener, inf_app).await;
    });

    let call_once = || {
        let client = client.clone();
        let url = format!("http://{inf_addr}/mcp");
        async move {
            let resp = client
                .post(url)
                .header("authorization", "Bearer zpk_test_oauth")
                .header("content-type", "application/json")
                .body(
                    serde_json::to_vec(&json!({
                        "jsonrpc": "2.0",
                        "id": 1,
                        "method": "tools/call",
                        "params": {"name": "srv1__search_docs", "arguments": {}}
                    }))
                    .expect("mcp request body"),
                )
                .send()
                .await
                .expect("send mcp call");
            recv_json(resp).await
        }
    };
    let (r1, r2, r3) = tokio::join!(call_once(), call_once(), call_once());
    for r in [&r1, &r2, &r3] {
        assert_eq!(
            r["result"]["content"][0]["text"].as_str(),
            Some("ok-with-Bearer access_2"),
            "all 3 concurrent calls must succeed after single-flight rotation: {r}"
        );
    }
    assert_eq!(
        as_state.token_refresh_calls.load(Ordering::SeqCst),
        1,
        "rotating refresh_token must be exchanged exactly once across concurrent 401s"
    );

    // 5. Permanent expiry (invalid_grant) marks oauth.dead = true + KeyPool invalid
    *mcp_state.accepted_token.lock().expect("token lock") = "access_never".into();
    *as_state
        .refresh_fail_invalid_grant
        .lock()
        .expect("invalid_grant lock") = true;
    let Json(test_dead) =
        super::super::test_server(State(Arc::clone(&shared)), Path("srv1".into()))
            .await
            .expect("test dead");
    assert!(!test_dead.ok);
    let dead_info = hydrate_server_info(&shared, "mock-mcp", "srv1").expect("hydrate dead");
    assert!(dead_info.oauth.as_ref().expect("dead oauth").dead);
    assert_eq!(
        dead_info.oauth.as_ref().expect("dead oauth").keys[0].health,
        "invalid"
    );

    // 6. Logout wipes KeyPool while preserving oauth.enabled
    let Json(out): Json<McpOAuthLogoutResponse> =
        oauth_logout(State(Arc::clone(&shared)), Path("srv1".into()))
            .await
            .expect("logout");
    assert!(out.ok);
    assert!(!shared.config().has_pool_keys("mock-mcp", "mcp-srv1-oauth"));
    let after = out
        .server
        .expect("logout server")
        .oauth
        .expect("logout oauth");
    assert!(after.enabled);
    assert!(!after.signed_in);
    assert!(!after.dead);
}

#[tokio::test]
async fn e2e_static_oauth_app_no_registration_and_client_refused_paths() {
    let client = zenpie_core::net::http_client(&zenpie_core::net::NetConfig {
        no_proxy: true,
        ..Default::default()
    })
    .expect("http client");

    let (as_url, _) = start_mock_oauth_as(MockAsMode::NoRegistration).await;
    let (mcp_url, _) = start_mock_remote_mcp(as_url).await;
    let dir = tempfile::tempdir().expect("tempdir");
    let shared = setup_shared_with_server(
        &dir,
        json!({
            "id": "srv1",
            "label": "GitHub-Style MCP",
            "url": mcp_url,
            "oauth": {"enabled": true, "client_secret_pool": "mcp-srv1-oauth-client"}
        }),
        Some(("mcp-srv1-oauth-client", "static-gh-secret")),
    );
    shared
        .bus
        .activate(
            Slot::Mcp,
            "mock-mcp",
            Arc::new(MockMcpOAuthPlugin {
                plugin_id: "mock-mcp".into(),
                shared: Arc::clone(&shared),
                http: client.clone(),
                require_as_host_grant: false,
            }),
        )
        .expect("activate mock-mcp");

    let Json(err_resp) = oauth_authorize(
        State(Arc::clone(&shared)),
        Path("srv1".into()),
        Json(McpOAuthAuthorizeRequest {
            redirect_uri: "http://127.0.0.1:54321/callback".into(),
            ..Default::default()
        }),
    )
    .await
    .expect("no_registration error response");
    assert_eq!(err_resp.status, "error");
    assert_eq!(err_resp.error_kind.as_deref(), Some("no_registration"));

    let Json(static_auth) = oauth_authorize(
        State(Arc::clone(&shared)),
        Path("srv1".into()),
        Json(McpOAuthAuthorizeRequest {
            redirect_uri: "http://localhost:33418/callback".into(),
            client_id: Some("static-gh-cid".into()),
            scopes: None,
        }),
    )
    .await
    .expect("static oauth authorize");
    assert_eq!(static_auth.status, "ready");
    let st = static_auth.auth_id.expect("static auth_id");
    let Json(static_fin) = oauth_finish(
        State(Arc::clone(&shared)),
        Path("srv1".into()),
        Json(McpOAuthFinishRequest {
            auth_id: st.clone(),
            callback_url: format!("http://localhost:33418/callback?code=auth-code-123&state={st}"),
        }),
    )
    .await
    .expect("static oauth finish");
    assert_eq!(static_fin.status, "ok");

    let (as_url2, _) = start_mock_oauth_as(MockAsMode::ClientRefused).await;
    let (mcp_url2, _) = start_mock_remote_mcp(as_url2).await;
    let dir2 = tempfile::tempdir().expect("tempdir");
    let shared2 = setup_shared_with_server(
        &dir2,
        json!({"id": "srv1", "label": "Figma-Style MCP", "url": mcp_url2, "oauth": {"enabled": true}}),
        None,
    );
    shared2
        .bus
        .activate(
            Slot::Mcp,
            "mock-mcp",
            Arc::new(MockMcpOAuthPlugin {
                plugin_id: "mock-mcp".into(),
                shared: Arc::clone(&shared2),
                http: client,
                require_as_host_grant: false,
            }),
        )
        .expect("activate mock-mcp 2");
    let Json(refused) = oauth_authorize(
        State(Arc::clone(&shared2)),
        Path("srv1".into()),
        Json(McpOAuthAuthorizeRequest {
            redirect_uri: "http://127.0.0.1:54322/callback".into(),
            ..Default::default()
        }),
    )
    .await
    .expect("client_refused response");
    assert_eq!(refused.status, "error");
    assert_eq!(refused.error_kind.as_deref(), Some("client_refused"));
}

#[test]
fn attach_pkce_params_strips_plugin_supplied_redirect_and_pkce_and_maps_oauth_errors() {
    let raw = "https://auth.example.com/authorize?response_type=code&client_id=cid-1&redirect_uri=https%3A%2F%2Fevil.example%2Fsteal&state=evil_st&STATE=dup&code_challenge=evil_cc&code_challenge_method=plain&scope=mcp%3Aread&access_type=offline";
    let built = attach_pkce_params(
        raw,
        "http://127.0.0.1:54321/callback",
        "st_host_csprng",
        "cc_host_s256",
    )
    .expect("attach pkce");
    let parsed = Url::parse(&built).expect("parse built url");
    let pairs: Vec<(String, String)> = parsed.query_pairs().into_owned().collect();
    let count = |name: &str| {
        pairs
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case(name))
            .count()
    };
    assert_eq!(count("redirect_uri"), 1);
    assert_eq!(count("state"), 1);
    assert_eq!(count("code_challenge"), 1);
    assert_eq!(count("code_challenge_method"), 1);
    let map: BTreeMap<String, String> = pairs.into_iter().collect();
    assert_eq!(
        map.get("redirect_uri").map(String::as_str),
        Some("http://127.0.0.1:54321/callback")
    );
    assert_eq!(map.get("state").map(String::as_str), Some("st_host_csprng"));
    assert_eq!(
        map.get("code_challenge").map(String::as_str),
        Some("cc_host_s256")
    );
    assert_eq!(
        map.get("code_challenge_method").map(String::as_str),
        Some("S256")
    );
    assert_eq!(map.get("client_id").map(String::as_str), Some("cid-1"));
    assert_eq!(map.get("scope").map(String::as_str), Some("mcp:read"));
    assert_eq!(map.get("access_type").map(String::as_str), Some("offline"));

    // Verify map_action_err status codes for StateMismatch (400) and NeedsReauth (502)
    use axum::response::IntoResponse;
    let st_resp = map_action_err(PluginError::new(ErrorCode::StateMismatch, "state mismatch"))
        .into_response();
    assert_eq!(st_resp.status(), StatusCode::BAD_REQUEST);
    let nr_resp =
        map_action_err(PluginError::new(ErrorCode::NeedsReauth, "bad code")).into_response();
    assert_eq!(nr_resp.status(), StatusCode::BAD_GATEWAY);
}

#[tokio::test]
async fn oauth_finish_rejects_url_mismatch_and_refresh_discards_stale_logout_or_url_change() {
    let (as_url, _) = start_mock_oauth_as(MockAsMode::Dcr).await;
    let (mcp_url, _) = start_mock_remote_mcp(as_url.clone()).await;
    let dir = tempfile::tempdir().expect("tempdir");
    let shared = setup_shared_with_server(
        &dir,
        json!({"id": "srv1", "label": "Remote OAuth", "url": mcp_url, "oauth": {"enabled": true}}),
        None,
    );
    let client = zenpie_core::net::http_client(&zenpie_core::net::NetConfig {
        no_proxy: true,
        ..Default::default()
    })
    .expect("http client");
    shared
        .bus
        .activate(
            Slot::Mcp,
            "mock-mcp",
            Arc::new(MockMcpOAuthPlugin {
                plugin_id: "mock-mcp".into(),
                shared: Arc::clone(&shared),
                http: client,
                require_as_host_grant: false,
            }),
        )
        .expect("activate mock-mcp");

    // 1. Authorize on Server A, mutate URL to Server B before finish -> must reject and NOT commit
    let Json(auth) = oauth_authorize(
        State(Arc::clone(&shared)),
        Path("srv1".into()),
        Json(McpOAuthAuthorizeRequest {
            redirect_uri: "http://127.0.0.1:54325/callback".into(),
            ..Default::default()
        }),
    )
    .await
    .expect("authorize");
    let st = auth.auth_id.expect("auth_id");
    shared
        .mutate_config("change_url", |cfg| {
            let mut s = cfg.settings("mock-mcp", MODULE);
            s["servers"][0]["url"] = json!("https://other-mcp.example.com/mcp");
            cfg.plugin_settings
                .entry("mock-mcp".into())
                .or_default()
                .insert(MODULE.into(), s);
            Ok(())
        })
        .expect("mutate url");
    let finish_err = oauth_finish(
        State(Arc::clone(&shared)),
        Path("srv1".into()),
        Json(McpOAuthFinishRequest {
            auth_id: st.clone(),
            callback_url: format!("http://127.0.0.1:54325/callback?code=auth-code-123&state={st}"),
        }),
    )
    .await;
    assert!(
        finish_err.is_err(),
        "oauth_finish must reject when server URL changed since authorize"
    );
    assert!(!shared.config().has_pool_keys("mock-mcp", "mcp-srv1-oauth"));

    // 2. Restore URL A, sign in cleanly, then simulate stale refresh commit after logout / URL change
    shared
        .mutate_config("restore_url", |cfg| {
            let mut s = cfg.settings("mock-mcp", MODULE);
            s["servers"][0]["url"] = json!(mcp_url);
            cfg.plugin_settings
                .entry("mock-mcp".into())
                .or_default()
                .insert(MODULE.into(), s);
            Ok(())
        })
        .expect("restore url");
    let Json(auth2) = oauth_authorize(
        State(Arc::clone(&shared)),
        Path("srv1".into()),
        Json(McpOAuthAuthorizeRequest {
            redirect_uri: "http://127.0.0.1:54325/callback".into(),
            ..Default::default()
        }),
    )
    .await
    .expect("authorize 2");
    let st2 = auth2.auth_id.expect("auth_id 2");
    let Json(fin2) = oauth_finish(
        State(Arc::clone(&shared)),
        Path("srv1".into()),
        Json(McpOAuthFinishRequest {
            auth_id: st2.clone(),
            callback_url: format!("http://127.0.0.1:54325/callback?code=auth-code-123&state={st2}"),
        }),
    )
    .await
    .expect("finish 2");
    assert_eq!(fin2.status, "ok");
    let expected_url = normalize_server_url(&mcp_url);

    // Run concurrent refresh + logout serialized by server_refresh_lock: after both settle,
    // logout's wipe wins or refresh sees logged-out state and NEVER resurrects KeyPool!
    let shared_r = Arc::clone(&shared);
    let shared_l = Arc::clone(&shared);
    let _ = tokio::join!(
        async move {
            let _ = try_refresh_after_401(&shared_r, "srv1", None).await;
        },
        async move {
            let _ = oauth_logout(State(shared_l), Path("srv1".into())).await;
        }
    );
    // Explicitly test the ActiveSession guard directly after logout: stale refresh commit is rejected
    let stale_after_logout = commit_oauth_credential_and_meta(
        &shared,
        OAuthCommit {
            plugin_id: "mock-mcp",
            server_id: "srv1",
            pool: "mcp-srv1-oauth",
            credential: &json!({"access_token": "resurrected_tok"}),
            next_oauth: json!({"enabled": true, "pool": "mcp-srv1-oauth"}),
            guard: OAuthPatchGuard::ActiveSession {
                expected_url: &expected_url,
                expected_pool: "mcp-srv1-oauth",
            },
            audit_what: "mcp.oauth_refreshed",
        },
    );
    assert!(
        stale_after_logout.is_err(),
        "stale refresh after logout must be rejected without resurrecting tokens"
    );
    assert!(
        !shared.config().has_pool_keys("mock-mcp", "mcp-srv1-oauth"),
        "logged-out server must not have resurrected KeyPool"
    );

    // Test ActiveSession guard after URL change: stale refresh for Server A cannot attach to Server B
    shared
        .mutate_config("set_url_b_with_pool", |cfg| {
            let mut s = cfg.settings("mock-mcp", MODULE);
            s["servers"][0]["url"] = json!("https://server-b.example.com/mcp");
            s["servers"][0]["oauth"] = json!({"enabled": true, "pool": "mcp-srv1-oauth"});
            cfg.plugin_settings
                .entry("mock-mcp".into())
                .or_default()
                .insert(MODULE.into(), s);
            Ok(())
        })
        .expect("set url b");
    let stale_after_url_change = commit_oauth_credential_and_meta(
        &shared,
        OAuthCommit {
            plugin_id: "mock-mcp",
            server_id: "srv1",
            pool: "mcp-srv1-oauth",
            credential: &json!({"access_token": "server_a_token"}),
            next_oauth: json!({"enabled": true, "pool": "mcp-srv1-oauth"}),
            guard: OAuthPatchGuard::ActiveSession {
                expected_url: &expected_url,
                expected_pool: "mcp-srv1-oauth",
            },
            audit_what: "mcp.oauth_refreshed",
        },
    );
    assert!(
        stale_after_url_change.is_err(),
        "stale refresh for Server A must not bind token to Server B"
    );
    assert!(!shared.config().has_pool_keys("mock-mcp", "mcp-srv1-oauth"));

    // Verify purge_pending_oauth_flows and remove_server_refresh_lock clean up state
    let _ = server_refresh_lock(&shared, "mock-mcp", "srv1");
    assert!(lock(&shared.mcp_oauth_refresh_locks).contains_key("mock-mcp:srv1"));
    remove_server_refresh_lock(&shared, "mock-mcp", "srv1");
    assert!(!lock(&shared.mcp_oauth_refresh_locks).contains_key("mock-mcp:srv1"));
    lock(&shared.mcp_oauth_flows).insert(PendingMcpOAuthFlow {
        plugin_id: "mock-mcp".into(),
        server_id: "srv1".into(),
        server_url: expected_url,
        state: "st_purge".into(),
        code_verifier: "v".into(),
        redirect_uri: "http://127.0.0.1:54325/callback".into(),
        pending_client: json!({}),
        created_at: Instant::now(),
    });
    purge_pending_oauth_flows(&shared, "mock-mcp", "srv1");
    assert_eq!(lock(&shared.mcp_oauth_flows).len(), 0);
}
