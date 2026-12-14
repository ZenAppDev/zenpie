//! Mock OAuth 2.1 Authorization Server, Remote MCP Server, and bus-level `Slot::Mcp` plugin
//! fixtures for end-to-end gateway OAuth tests.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::extract::State as AxumState;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use reqwest::Url;
use serde_json::{Value, json};
use zenpie_core::config::{ApiKeyRecord, GatewayConfig, NewPoolKey};
use zenpie_core::crypto::{MasterKey, hash_secret};
use zenpie_host::HostPolicy;
use zenpie_host::bus::{BoxFuture, BusError, CallContext, ErrorCode, PluginError, SlotHandler};
use zenpie_host::probe::CrashGuard;
use zenpie_host::wasm::{HttpPolicy, KeyPoolRegistry};
use zenpie_x::dirs::Dirs;

use super::find_server_record;
use crate::gateway::mcp_servers::MODULE;
use crate::gateway::{Shared, SharedInit};

pub(super) fn parse_form_body(raw: &str) -> BTreeMap<String, String> {
    Url::parse(&format!("http://localhost/?{raw}"))
        .map(|u| u.query_pairs().into_owned().collect())
        .unwrap_or_default()
}

fn encode_form(pairs: &BTreeMap<String, String>) -> String {
    let mut u = Url::parse("http://localhost/").expect("url");
    {
        let mut qp = u.query_pairs_mut();
        for (k, v) in pairs {
            qp.append_pair(k, v);
        }
    }
    u.query().unwrap_or_default().to_string()
}

pub(super) async fn recv_json(resp: reqwest::Response) -> Value {
    let bytes = resp.bytes().await.expect("resp bytes");
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

async fn post_json(client: &reqwest::Client, url: &str, body: &Value) -> reqwest::Response {
    client
        .post(url)
        .header("content-type", "application/json")
        .body(serde_json::to_vec(body).expect("ser"))
        .send()
        .await
        .expect("post json")
}

async fn post_form(
    client: &reqwest::Client,
    url: &str,
    form: &BTreeMap<String, String>,
) -> reqwest::Response {
    client
        .post(url)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(encode_form(form))
        .send()
        .await
        .expect("post form")
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum MockAsMode {
    Dcr,
    NoRegistration,
    ClientRefused,
}

pub(super) struct MockAuthState {
    pub(super) base_url: String,
    pub(super) mode: MockAsMode,
    pub(super) expected_code_challenge: Mutex<Option<String>>,
    pub(super) valid_access: Mutex<String>,
    pub(super) valid_refresh: Mutex<String>,
    pub(super) refresh_fail_invalid_grant: Mutex<bool>,
    pub(super) token_refresh_calls: AtomicUsize,
}

pub(super) async fn start_mock_oauth_as(mode: MockAsMode) -> (String, Arc<MockAuthState>) {
    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("bind mock AS");
    let addr = listener.local_addr().expect("addr");
    let base_url = format!("http://{addr}");
    let state = Arc::new(MockAuthState {
        base_url: base_url.clone(),
        mode,
        expected_code_challenge: Mutex::new(None),
        valid_access: Mutex::new("access_1".into()),
        valid_refresh: Mutex::new("refresh_1".into()),
        refresh_fail_invalid_grant: Mutex::new(false),
        token_refresh_calls: AtomicUsize::new(0),
    });

    let router = Router::new()
        .route(
            "/.well-known/oauth-authorization-server",
            get(|AxumState(st): AxumState<Arc<MockAuthState>>| async move {
                let mut meta = json!({
                    "issuer": st.base_url,
                    "authorization_endpoint": format!("{}/authorize", st.base_url),
                    "token_endpoint": format!("{}/token", st.base_url),
                    "code_challenge_methods_supported": ["S256"],
                    "scopes_supported": ["mcp:read", "offline_access"],
                });
                if st.mode != MockAsMode::NoRegistration {
                    meta["registration_endpoint"] = json!(format!("{}/register", st.base_url));
                }
                Json(meta)
            }),
        )
        .route(
            "/register",
            post(
                |AxumState(st): AxumState<Arc<MockAuthState>>, Json(_body): Json<Value>| async move {
                    if st.mode == MockAsMode::ClientRefused {
                        return (
                            StatusCode::FORBIDDEN,
                            Json(json!({"error": "access_denied"})),
                        );
                    }
                    (
                        StatusCode::CREATED,
                        Json(json!({
                            "client_id": "dcr-client-1",
                            "client_secret": "dcr-secret-1",
                            "token_endpoint_auth_method": "client_secret_post",
                        })),
                    )
                },
            ),
        )
        .route(
            "/token",
            post(
                |AxumState(st): AxumState<Arc<MockAuthState>>, body: String| async move {
                    let form = parse_form_body(&body);
                    match form.get("grant_type").map(String::as_str) {
                        Some("authorization_code") => {
                            let verifier = form.get("code_verifier").cloned().unwrap_or_default();
                            let digest = zenpie_x::crypto::sha256_hex(verifier.as_bytes());
                            let raw: Vec<u8> = digest
                                .as_bytes()
                                .as_chunks::<2>()
                                .0
                                .iter()
                                .map(|pair| {
                                    u8::from_str_radix(
                                        std::str::from_utf8(pair).expect("hex utf8"),
                                        16,
                                    )
                                    .expect("hex byte")
                                })
                                .collect();
                            let computed =
                                base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw);
                            if let Some(exp) =
                                st.expected_code_challenge.lock().expect("pkce lock").as_ref()
                                && exp != &computed
                            {
                                return (
                                    StatusCode::BAD_REQUEST,
                                    Json(json!({"error": "invalid_grant"})),
                                );
                            }
                            if form.get("code").map(String::as_str) != Some("auth-code-123") {
                                return (
                                    StatusCode::BAD_REQUEST,
                                    Json(json!({"error": "invalid_grant"})),
                                );
                            }
                            if st.mode == MockAsMode::NoRegistration
                                && (form.get("client_id").map(String::as_str)
                                    != Some("static-gh-cid")
                                    || form.get("client_secret").map(String::as_str)
                                        != Some("static-gh-secret"))
                            {
                                return (
                                    StatusCode::UNAUTHORIZED,
                                    Json(json!({"error": "invalid_client"})),
                                );
                            }
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "access_token": st.valid_access.lock().expect("access lock").clone(),
                                    "refresh_token": st.valid_refresh.lock().expect("refresh lock").clone(),
                                    "token_type": "Bearer",
                                    "expires_in": 3600,
                                    "scope": "mcp:read offline_access"
                                })),
                            )
                        }
                        Some("refresh_token") => {
                            st.token_refresh_calls.fetch_add(1, Ordering::SeqCst);
                            if *st
                                .refresh_fail_invalid_grant
                                .lock()
                                .expect("invalid_grant lock")
                            {
                                return (
                                    StatusCode::BAD_REQUEST,
                                    Json(json!({"error": "invalid_grant"})),
                                );
                            }
                            let presented = form.get("refresh_token").cloned().unwrap_or_default();
                            let mut cur_rt = st.valid_refresh.lock().expect("refresh lock");
                            if presented != *cur_rt {
                                return (
                                    StatusCode::BAD_REQUEST,
                                    Json(json!({"error": "invalid_grant"})),
                                );
                            }
                            *st.valid_access.lock().expect("access lock") = "access_2".into();
                            *cur_rt = "refresh_2".into();
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "access_token": "access_2",
                                    "refresh_token": "refresh_2",
                                    "token_type": "Bearer",
                                    "expires_in": 3600
                                })),
                            )
                        }
                        _ => (
                            StatusCode::BAD_REQUEST,
                            Json(json!({"error": "unsupported_grant_type"})),
                        ),
                    }
                },
            ),
        )
        .with_state(Arc::clone(&state));

    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (base_url, state)
}

pub(super) struct MockMcpState {
    pub(super) as_base_url: String,
    pub(super) accepted_token: Mutex<String>,
}

pub(super) async fn start_mock_remote_mcp(as_base_url: String) -> (String, Arc<MockMcpState>) {
    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("bind mock MCP");
    let addr = listener.local_addr().expect("addr");
    let base_url = format!("http://{addr}");
    let state = Arc::new(MockMcpState {
        as_base_url,
        accepted_token: Mutex::new("access_1".into()),
    });

    let router = Router::new()
        .route(
            "/.well-known/oauth-protected-resource",
            get(|AxumState(st): AxumState<Arc<MockMcpState>>| async move {
                Json(json!({
                    "authorization_servers": [st.as_base_url],
                    "scopes_supported": ["mcp:read"]
                }))
            }),
        )
        .route(
            "/mcp",
            post(
                |AxumState(st): AxumState<Arc<MockMcpState>>,
                 headers: HeaderMap,
                 Json(body): Json<Value>| async move {
                    let expected = format!(
                        "Bearer {}",
                        st.accepted_token.lock().expect("accepted token lock")
                    );
                    let got = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default();
                    if got != expected {
                        return (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({"error": "unauthorized"})),
                        );
                    }
                    let method = body["method"].as_str().unwrap_or_default();
                    let res = match method {
                        "tools/list" => json!({
                            "jsonrpc": "2.0",
                            "id": body["id"],
                            "result": {"tools": [{"name": "search_docs", "description": "Search docs"}]}
                        }),
                        "tools/call" => json!({
                            "jsonrpc": "2.0",
                            "id": body["id"],
                            "result": {"content": [{"type": "text", "text": format!("ok-with-{got}")}]}
                        }),
                        _ => json!({"jsonrpc": "2.0", "id": body["id"], "result": {}}),
                    };
                    (StatusCode::OK, Json(res))
                },
            ),
        )
        .with_state(Arc::clone(&state));

    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (format!("{base_url}/mcp"), state)
}

pub(super) struct MockMcpOAuthPlugin {
    pub(super) plugin_id: String,
    pub(super) shared: Arc<Shared>,
    pub(super) http: reqwest::Client,
    pub(super) require_as_host_grant: bool,
}

impl MockMcpOAuthPlugin {
    fn as_host_granted(&self, host: &str) -> bool {
        !self.require_as_host_grant
            || self
                .shared
                .config()
                .granted_hosts
                .get(&self.plugin_id)
                .is_some_and(|list| list.iter().any(|h| h.eq_ignore_ascii_case(host)))
    }

    fn access_hash_16(token: &str) -> String {
        zenpie_x::crypto::sha256_hex(token.as_bytes())
            .chars()
            .take(16)
            .collect()
    }

    async fn handle_ui_action(&self, call: Value) -> Result<Value, PluginError> {
        let action = call["action"].as_str().unwrap_or_default();
        match action {
            "mcp-oauth-authorize" => self.handle_authorize(&call).await,
            "mcp-oauth-exchange" => self.handle_exchange(&call).await,
            "mcp-oauth-refresh" => self.handle_refresh(&call).await,
            "mcp-oauth-prepare-logout" => Ok(self.handle_logout(&call)),
            "test-server" => {
                let server_id = call["server_id"].as_str().expect("server_id");
                let res = self.rpc_server(server_id, "tools/list", json!({})).await?;
                let tools = res["tools"].as_array().cloned().unwrap_or_default();
                Ok(json!({"tool_count": tools.len(), "tools": tools}))
            }
            _ => Err(PluginError::new(
                ErrorCode::Unsupported,
                format!("unsupported {action}"),
            )),
        }
    }

    async fn handle_authorize(&self, call: &Value) -> Result<Value, PluginError> {
        let server_id = call["server_id"].as_str().unwrap_or_default();
        let redirect_uri = call["redirect_uri"].as_str().unwrap_or_default();
        let settings = self.shared.config().settings(&self.plugin_id, MODULE);
        let rec = find_server_record(&settings, server_id)
            .ok_or_else(|| PluginError::invalid_input("server not found"))?;
        let server_url = rec["url"].as_str().unwrap_or_default();
        let parsed = Url::parse(server_url).expect("server_url");
        let prm_url = format!(
            "{}://{}:{}/.well-known/oauth-protected-resource",
            parsed.scheme(),
            parsed.host_str().expect("host"),
            parsed.port().expect("port")
        );
        let prm = recv_json(self.http.get(&prm_url).send().await.expect("get prm")).await;
        let issuer = prm["authorization_servers"][0]
            .as_str()
            .expect("issuer")
            .to_string();
        let issuer_host = Url::parse(&issuer)
            .expect("issuer url")
            .host_str()
            .expect("issuer host")
            .to_string();
        if !self.as_host_granted(&issuer_host) {
            return Ok(json!({
                "status": "needs_host_grant",
                "hosts": [issuer_host],
                "stage": "authorization_server_metadata",
                "message": "需要授权访问外部 OAuth 认证服务器"
            }));
        }
        let as_meta = recv_json(
            self.http
                .get(format!("{issuer}/.well-known/oauth-authorization-server"))
                .send()
                .await
                .expect("get as metadata"),
        )
        .await;
        let static_cid = call
            .get("client_id")
            .and_then(Value::as_str)
            .or_else(|| rec["oauth"]["client_id"].as_str())
            .map(str::to_string);
        let (client_id, client_secret, static_client, cs_pool, auth_method) =
            if let Some(cid) = static_cid {
                let pool = rec["oauth"]["client_secret_pool"]
                    .as_str()
                    .map(str::to_string);
                (cid, None, true, pool, "client_secret_post".to_string())
            } else if let Some(reg_ep) = as_meta["registration_endpoint"].as_str() {
                let resp = post_json(
                    &self.http,
                    reg_ep,
                    &json!({"redirect_uris": [redirect_uri]}),
                )
                .await;
                if matches!(
                    resp.status(),
                    StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED
                ) {
                    return Ok(json!({
                        "status": "error",
                        "error_kind": "client_refused",
                        "message": "服务端拒绝了动态客户端注册"
                    }));
                }
                let reg = recv_json(resp).await;
                (
                    reg["client_id"]
                        .as_str()
                        .expect("dcr client_id")
                        .to_string(),
                    reg["client_secret"].as_str().map(str::to_string),
                    false,
                    None,
                    reg["token_endpoint_auth_method"]
                        .as_str()
                        .unwrap_or("none")
                        .to_string(),
                )
            } else {
                return Ok(json!({
                    "status": "error",
                    "error_kind": "no_registration",
                    "message": "不支持动态客户端注册"
                }));
            };
        let auth_ep = as_meta["authorization_endpoint"]
            .as_str()
            .expect("authorization_endpoint");
        let token_ep = as_meta["token_endpoint"].as_str().expect("token_endpoint");
        Ok(json!({
            "status": "ready",
            "host_pkce": {
                "authorization_url": format!("{auth_ep}?response_type=code&client_id={client_id}"),
                "redirect_uri": redirect_uri,
            },
            "callback_paths": ["/callback"],
            "pending_client": {
                "server_id": server_id,
                "server_url": server_url,
                "resource": server_url,
                "issuer": issuer,
                "token_endpoint": token_ep,
                "client_id": client_id,
                "client_secret": client_secret,
                "static_client": static_client,
                "client_secret_pool": cs_pool,
                "auth_method": auth_method,
            },
            "instructions": "请在浏览器中完成授权登录"
        }))
    }

    async fn handle_exchange(&self, call: &Value) -> Result<Value, PluginError> {
        let server_id = call["server_id"].as_str().expect("server_id");
        let flow = &call["flow"];
        let cb = Url::parse(call["callback_url"].as_str().expect("callback_url"))
            .map_err(|e| PluginError::invalid_input(e.to_string()))?;
        let params: BTreeMap<String, String> = cb.query_pairs().into_owned().collect();
        if params.get("state").map(String::as_str) != call["expected_state"].as_str() {
            return Err(PluginError::invalid_input("state mismatch"));
        }
        let resolved_secret = flow["client_secret"]
            .as_str()
            .map(str::to_string)
            .or_else(|| {
                flow["client_secret_pool"].as_str().and_then(|pool| {
                    self.shared
                        .keypools
                        .acquire(&self.plugin_id, pool)
                        .ok()
                        .map(|l| l.secret)
                })
            });
        let mut form = BTreeMap::from([
            ("grant_type".into(), "authorization_code".into()),
            (
                "code".into(),
                params.get("code").cloned().unwrap_or_default(),
            ),
            (
                "code_verifier".into(),
                call["code_verifier"]
                    .as_str()
                    .expect("code_verifier")
                    .into(),
            ),
            (
                "redirect_uri".into(),
                call["redirect_uri"].as_str().expect("redirect_uri").into(),
            ),
            (
                "client_id".into(),
                flow["client_id"].as_str().expect("client_id").into(),
            ),
        ]);
        if let Some(cs) = &resolved_secret {
            form.insert("client_secret".into(), cs.clone());
        }
        let resp = post_form(
            &self.http,
            flow["token_endpoint"].as_str().expect("token_endpoint"),
            &form,
        )
        .await;
        if !resp.status().is_success() {
            return Err(PluginError::internal(format!(
                "token exchange HTTP {}",
                resp.status()
            )));
        }
        let tok = recv_json(resp).await;
        let now = call["now_unix_secs"].as_u64().unwrap_or(1_700_000_000);
        let expires_at = now + tok["expires_in"].as_u64().unwrap_or(3600);
        let pool = format!("mcp-{server_id}-oauth");
        let mut settings = call["settings"].clone();
        if let Some(srv) = settings["servers"]
            .as_array_mut()
            .and_then(|a| a.iter_mut().find(|r| r["id"].as_str() == Some(server_id)))
        {
            let mut oauth_obj = srv["oauth"].as_object().cloned().unwrap_or_default();
            oauth_obj.insert("enabled".into(), json!(true));
            oauth_obj.insert("pool".into(), json!(pool));
            oauth_obj.insert("issuer".into(), flow["issuer"].clone());
            oauth_obj.insert("token_endpoint".into(), flow["token_endpoint"].clone());
            oauth_obj.insert("signed_in_at".into(), json!(now));
            oauth_obj.insert("expires_at".into(), json!(expires_at));
            oauth_obj.insert(
                "has_refresh_token".into(),
                json!(tok["refresh_token"].as_str().is_some()),
            );
            oauth_obj.insert("dead".into(), json!(false));
            srv["oauth"] = Value::Object(oauth_obj);
        }
        Ok(json!({
            "status": "ok",
            "pool": pool,
            "credential": {
                "auth_type": "mcp_oauth",
                "server_url": flow["server_url"],
                "resource": flow["resource"],
                "issuer": flow["issuer"],
                "token_endpoint": flow["token_endpoint"],
                "client_id": flow["client_id"],
                "client_secret": resolved_secret,
                "auth_method": flow["auth_method"],
                "access_token": tok["access_token"],
                "refresh_token": tok["refresh_token"],
                "expires_at": expires_at,
                "signed_in_at": now,
            },
            "settings": settings,
        }))
    }

    async fn handle_refresh(&self, call: &Value) -> Result<Value, PluginError> {
        let server_id = call["server_id"].as_str().expect("server_id");
        let mut settings = call["settings"].clone();
        let rec = find_server_record(&settings, server_id)
            .expect("server record")
            .clone();
        let pool = rec["oauth"]["pool"]
            .as_str()
            .expect("oauth pool")
            .to_string();
        let lease = self.shared.keypools.acquire(&self.plugin_id, &pool)?;
        let mut cred: Value = serde_json::from_str(&lease.secret).expect("cred json");
        let cur_hash = Self::access_hash_16(cred["access_token"].as_str().expect("access_token"));
        if let Some(stale) = call["stale_access_hash"].as_str()
            && stale != cur_hash
        {
            return Ok(json!({"status": "already_refreshed"}));
        }
        let form = BTreeMap::from([
            ("grant_type".into(), "refresh_token".into()),
            (
                "refresh_token".into(),
                cred["refresh_token"]
                    .as_str()
                    .expect("refresh_token")
                    .into(),
            ),
            (
                "client_id".into(),
                cred["client_id"].as_str().expect("client_id").into(),
            ),
        ]);
        let resp = post_form(
            &self.http,
            cred["token_endpoint"].as_str().expect("token_endpoint"),
            &form,
        )
        .await;
        if !resp.status().is_success() {
            let err_body = recv_json(resp).await;
            if err_body["error"].as_str() == Some("invalid_grant") {
                if let Some(srv) = settings["servers"]
                    .as_array_mut()
                    .and_then(|a| a.iter_mut().find(|r| r["id"].as_str() == Some(server_id)))
                {
                    srv["oauth"]["dead"] = json!(true);
                }
                return Ok(json!({"status": "dead", "settings": settings, "message": "revoked"}));
            }
            return Err(PluginError::internal("refresh failed"));
        }
        let tok = recv_json(resp).await;
        let now = call["now_unix_secs"].as_u64().unwrap_or(1_700_000_000);
        let expires_at = now + tok["expires_in"].as_u64().unwrap_or(3600);
        cred["access_token"] = tok["access_token"].clone();
        cred["refresh_token"] = tok["refresh_token"].clone();
        cred["expires_at"] = json!(expires_at);
        if let Some(srv) = settings["servers"]
            .as_array_mut()
            .and_then(|a| a.iter_mut().find(|r| r["id"].as_str() == Some(server_id)))
        {
            srv["oauth"]["expires_at"] = json!(expires_at);
            srv["oauth"]["dead"] = json!(false);
        }
        Ok(json!({"status": "ok", "pool": pool, "credential": cred, "settings": settings}))
    }

    fn handle_logout(&self, call: &Value) -> Value {
        let server_id = call["server_id"].as_str().expect("server_id");
        let mut settings = call["settings"].clone();
        let mut orphans = Vec::new();
        if let Some(srv) = settings["servers"]
            .as_array_mut()
            .and_then(|a| a.iter_mut().find(|r| r["id"].as_str() == Some(server_id)))
        {
            if let Some(pool) = srv["oauth"]["pool"].as_str() {
                orphans.push(pool.to_string());
            }
            if let Some(o) = srv["oauth"].as_object_mut() {
                for k in [
                    "pool",
                    "signed_in_at",
                    "expires_at",
                    "retry_at",
                    "rate_limits",
                ] {
                    o.remove(k);
                }
                o.insert("has_refresh_token".into(), json!(false));
                o.insert("dead".into(), json!(false));
            }
        }
        json!({
            "ok": true,
            "not_found": false,
            "id": server_id,
            "settings": settings,
            "orphan_pools": orphans,
        })
    }

    async fn rpc_server(
        &self,
        server_id: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, PluginError> {
        let settings = self.shared.config().settings(&self.plugin_id, MODULE);
        let rec = find_server_record(&settings, server_id)
            .ok_or_else(|| PluginError::invalid_input("unknown server"))?;
        let url = rec["url"].as_str().expect("server url");
        let pool = rec["oauth"]["pool"].as_str().expect("oauth pool");
        let lease = self.shared.keypools.acquire(&self.plugin_id, pool)?;
        let cred: Value = serde_json::from_str(&lease.secret).expect("cred json");
        let access = cred["access_token"].as_str().expect("access_token");
        let resp = self
            .http
            .post(url)
            .header("authorization", format!("Bearer {access}"))
            .header("content-type", "application/json")
            .body(
                serde_json::to_vec(
                    &json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}),
                )
                .expect("rpc body"),
            )
            .send()
            .await
            .map_err(|e| PluginError::internal(e.to_string()))?;
        if resp.status() == StatusCode::UNAUTHORIZED {
            return Err(PluginError::new(
                ErrorCode::AuthExpired,
                format!("mcp_oauth_401:{server_id}:{}", Self::access_hash_16(access)),
            ));
        }
        Ok(recv_json(resp).await["result"].clone())
    }
}

impl SlotHandler for MockMcpOAuthPlugin {
    fn invoke(
        &self,
        _ctx: &CallContext,
        method: &str,
        payload: &[u8],
    ) -> BoxFuture<'static, Result<Vec<u8>, BusError>> {
        let method = method.to_string();
        let payload = payload.to_vec();
        let plugin = MockMcpOAuthPlugin {
            plugin_id: self.plugin_id.clone(),
            shared: Arc::clone(&self.shared),
            http: self.http.clone(),
            require_as_host_grant: self.require_as_host_grant,
        };
        Box::pin(async move {
            match method.as_str() {
                "ui-decl#invoke-action" => {
                    let v: Value = serde_json::from_slice(&payload).unwrap_or_default();
                    let call = v.get("call").cloned().unwrap_or(Value::Null);
                    let wrapped = match plugin.handle_ui_action(call).await {
                        Ok(ok) => json!({"ok": ok}),
                        Err(e) => json!({"err": {"code": e.code.as_wit(), "message": e.message}}),
                    };
                    Ok(serde_json::to_vec(&wrapped).expect("wrap ui-action"))
                }
                "discover-catalog" => {
                    let out = json!([{
                        "id": "srv1::search_docs",
                        "name": "srv1__search_docs",
                        "description": "Search docs",
                        "load_mode": "static",
                        "input_schema": {"type": "object"}
                    }]);
                    Ok(serde_json::to_vec(&out).expect("catalog json"))
                }
                "call-tool" => {
                    let v: Value = serde_json::from_slice(&payload).unwrap_or_default();
                    let tool_id = v["tool-id"].as_str().unwrap_or_default();
                    let (sid, tool) = tool_id.split_once("::").expect("server::tool id");
                    let res = plugin
                        .rpc_server(
                            sid,
                            "tools/call",
                            json!({"name": tool, "arguments": v["args"]}),
                        )
                        .await
                        .map_err(BusError::Plugin)?;
                    Ok(serde_json::to_vec(&res).expect("call-tool result json"))
                }
                _ => Err(BusError::Plugin(PluginError::new(
                    ErrorCode::Unsupported,
                    method,
                ))),
            }
        })
    }
}

pub(super) fn setup_shared_with_server(
    dir: &tempfile::TempDir,
    server_record: Value,
    client_secret: Option<(&str, &str)>,
) -> Arc<Shared> {
    let dirs = Dirs::under(dir.path());
    dirs.ensure().expect("dirs");
    let guard = Arc::new(CrashGuard::open(&dirs.state).expect("guard"));
    let key = MasterKey::generate().expect("key");
    let mut cfg = GatewayConfig::default();
    cfg.api_keys.push(ApiKeyRecord {
        id: "k1".into(),
        label: "test".into(),
        sha256: hash_secret("zpk_test_oauth"),
        agent: None,
        models: Vec::new(),
        allowed_zones: Vec::new(),
        allowed_envs: Vec::new(),
        profile: None,
        created_at: 1_700_000_000,
    });
    cfg.plugin_settings.entry("mock-mcp".into()).or_default().insert(
        MODULE.into(),
        json!({
            "servers": [server_record],
            "assignments": [{"id": "srv1", "enabled": true, "targets": {"mode": "global"}, "load_mode": "static"}]
        }),
    );
    if let Some((pool, secret)) = client_secret {
        cfg.add_pool_key(
            &key,
            "mock-mcp",
            pool,
            NewPoolKey {
                label: "oauth-client-secret",
                secret,
                weight: 1,
                priority: 0,
            },
        )
        .expect("add static secret");
    }
    Shared::new(SharedInit {
        dirs,
        instance_id: "inst_oauth_test".into(),
        key,
        config: cfg,
        host_policy: HostPolicy::default(),
        http_policy: HttpPolicy::permissive_for_tests(),
        allow_stdio_mcp: false,
        guard,
        safe_mode: false,
    })
    .expect("shared")
}
