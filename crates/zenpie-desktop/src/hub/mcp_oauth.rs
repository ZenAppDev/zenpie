//! Background hub handlers & prepared-payload helpers for MCP OAuth 2.1 login, host-grant
//! consent roundtrip, and logout.

use serde_json::{Map, Value};
use zenpie_api::{
    AddMcpServerRequest, McpAuthHeaderInput, McpEnvInput, McpOAuthAppInput,
    McpOAuthAuthorizeRequest, McpOAuthFinishRequest, UpdateMcpServerRequest,
};

use super::{PreparedMcpSecret, Response, ensure_hosts_granted};
use crate::client::AdminClient;

fn opt_trimmed_str(obj: &Map<String, Value>, key: &str) -> Option<String> {
    obj.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn string_vec(obj: &Map<String, Value>, key: &str) -> Vec<String> {
    obj.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn split_prepared_secrets(
    secrets: &[PreparedMcpSecret],
) -> (Vec<McpAuthHeaderInput>, Vec<McpEnvInput>, Option<String>) {
    let mut headers = Vec::new();
    let mut env = Vec::new();
    let mut oauth_client_secret = None;
    for s in secrets {
        if s.kind == "oauth_client_secret" {
            if let Some(sec) = s.secret.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
                oauth_client_secret = Some(sec.to_string());
            }
            continue;
        }
        let name = s.name.trim().to_string();
        if name.is_empty() {
            continue;
        }
        if s.kind == "env" {
            env.push(McpEnvInput {
                label: Some(name.clone()),
                name,
                pool: s.existing_pool.clone(),
                secret: s.secret.as_ref().filter(|v| !v.is_empty()).cloned(),
            });
        } else {
            headers.push(McpAuthHeaderInput {
                label: Some(name.clone()),
                name,
                bearer: s.bearer,
                pool: s.existing_pool.clone(),
                secret: s
                    .secret
                    .as_deref()
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(str::to_string),
            });
        }
    }
    (headers, env, oauth_client_secret)
}

/// Convert normalized `prepare_mcp_server` output + local secrets into `AddMcpServerRequest`.
pub(crate) fn add_request_from_prepared(
    plugin_id: &str,
    prepared: &Value,
    secrets: &[PreparedMcpSecret],
    agents: Vec<String>,
) -> Result<AddMcpServerRequest, String> {
    let obj = prepared
        .as_object()
        .ok_or_else(|| "插件返回的 MCPs 配置格式无效".to_string())?;
    let transport = opt_trimmed_str(obj, "transport").unwrap_or_else(|| "http".to_string());
    let id = opt_trimmed_str(obj, "id");
    let label = opt_trimmed_str(obj, "label").unwrap_or_default();
    let url = opt_trimmed_str(obj, "url").unwrap_or_default();
    let command = opt_trimmed_str(obj, "command");
    let args = string_vec(obj, "args");
    let (auth_headers, env, oauth_secret) = split_prepared_secrets(secrets);
    if transport == "stdio" {
        Ok(AddMcpServerRequest {
            plugin_id: Some(plugin_id.to_string()),
            id,
            label,
            url: String::new(),
            command,
            args,
            env,
            auth_headers: Vec::new(),
            agents,
            oauth: None,
        })
    } else {
        let oauth = oauth_input_from_prepared(obj, oauth_secret);
        Ok(AddMcpServerRequest {
            plugin_id: Some(plugin_id.to_string()),
            id,
            label,
            url,
            command: None,
            args: Vec::new(),
            env: Vec::new(),
            auth_headers,
            agents,
            oauth,
        })
    }
}

/// Convert normalized `prepare_mcp_server` output + local secrets into `UpdateMcpServerRequest`.
pub(crate) fn update_request_from_prepared(
    plugin_id: &str,
    prepared: &Value,
    secrets: &[PreparedMcpSecret],
) -> Result<UpdateMcpServerRequest, String> {
    let obj = prepared
        .as_object()
        .ok_or_else(|| "插件返回的 MCPs 配置格式无效".to_string())?;
    let transport = opt_trimmed_str(obj, "transport").unwrap_or_else(|| "http".to_string());
    let label = opt_trimmed_str(obj, "label");
    let (auth_headers, env, oauth_secret) = split_prepared_secrets(secrets);
    if transport == "stdio" {
        Ok(UpdateMcpServerRequest {
            plugin_id: Some(plugin_id.to_string()),
            label,
            command: opt_trimmed_str(obj, "command"),
            args: Some(string_vec(obj, "args")),
            env: Some(env),
            ..UpdateMcpServerRequest::default()
        })
    } else {
        let oauth = oauth_input_from_prepared(obj, oauth_secret).or_else(|| {
            matches!(
                opt_trimmed_str(obj, "auth_mode").as_deref(),
                Some("none" | "headers")
            )
            .then(|| McpOAuthAppInput {
                enabled: false,
                ..McpOAuthAppInput::default()
            })
        });
        Ok(UpdateMcpServerRequest {
            plugin_id: Some(plugin_id.to_string()),
            label,
            url: opt_trimmed_str(obj, "url"),
            auth_headers: Some(auth_headers),
            oauth,
            ..UpdateMcpServerRequest::default()
        })
    }
}

/// Extracts optional `McpOAuthAppInput` from a `prepare_mcp_server` plugin response and
/// merges any locally held static `client_secret` (which is never sent to the plugin).
pub(super) fn oauth_input_from_prepared(
    prepared: &Map<String, Value>,
    client_secret: Option<String>,
) -> Option<McpOAuthAppInput> {
    let oauth_obj = prepared.get("oauth").and_then(Value::as_object)?;
    let enabled = oauth_obj
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let clear_client_secret = oauth_obj
        .get("clear_client_secret")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let callback_port = oauth_obj
        .get("callback_port")
        .and_then(Value::as_u64)
        .and_then(|n| u16::try_from(n).ok())
        .filter(|p| *p > 0);
    Some(McpOAuthAppInput {
        enabled,
        client_id: opt_trimmed_str(oauth_obj, "client_id"),
        client_secret: if clear_client_secret {
            None
        } else {
            client_secret
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        },
        clear_client_secret,
        callback_port,
        scopes: opt_trimmed_str(oauth_obj, "scopes")
            .or_else(|| opt_trimmed_str(oauth_obj, "custom_scopes")),
    })
}

pub(super) async fn run_oauth_authorize(
    admin: &AdminClient,
    server_id: &str,
    req: &McpOAuthAuthorizeRequest,
) -> Result<Response, String> {
    admin
        .mcp_oauth_authorize(server_id, req)
        .await
        .map(Response::McpOAuthAuthorized)
        .map_err(|e| e.to_string())
}

pub(super) async fn run_grant_hosts_and_authorize(
    admin: &AdminClient,
    plugin_id: &str,
    server_id: &str,
    hosts: &[String],
    req: &McpOAuthAuthorizeRequest,
) -> Result<Response, String> {
    ensure_hosts_granted(admin, plugin_id, hosts).await?;
    run_oauth_authorize(admin, server_id, req).await
}

pub(super) async fn run_oauth_finish(
    admin: &AdminClient,
    server_id: &str,
    req: &McpOAuthFinishRequest,
) -> Result<Response, String> {
    admin
        .mcp_oauth_finish(server_id, req)
        .await
        .map(Response::McpOAuthFinished)
        .map_err(|e| e.to_string())
}

pub(super) async fn run_grant_hosts_and_finish(
    admin: &AdminClient,
    plugin_id: &str,
    server_id: &str,
    hosts: &[String],
    req: &McpOAuthFinishRequest,
) -> Result<Response, String> {
    ensure_hosts_granted(admin, plugin_id, hosts).await?;
    run_oauth_finish(admin, server_id, req).await
}

pub(super) async fn run_oauth_logout(
    admin: &AdminClient,
    server_id: &str,
) -> Result<Response, String> {
    admin
        .mcp_oauth_logout(server_id)
        .await
        .map(Response::McpOAuthLoggedOut)
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    use serde_json::json;

    use super::*;

    #[test]
    fn oauth_input_from_prepared_merges_local_client_secret_without_exposing_to_plugin() {
        let prepared = json!({
            "transport": "http",
            "oauth": {
                "enabled": true,
                "client_id": "cid-1",
                "callback_port": 33418,
                "scopes": "read write",
                "clear_client_secret": false
            }
        });
        let parsed = oauth_input_from_prepared(
            prepared.as_object().expect("prepared object"),
            Some("  secret-xyz  ".into()),
        )
        .expect("oauth input");
        assert!(parsed.enabled);
        assert_eq!(parsed.client_id.as_deref(), Some("cid-1"));
        assert_eq!(parsed.client_secret.as_deref(), Some("secret-xyz"));
        assert_eq!(parsed.callback_port, Some(33418));
        assert_eq!(parsed.scopes.as_deref(), Some("read write"));
    }

    #[test]
    fn update_request_disables_oauth_on_none_or_headers_and_propagates_clear_client_secret() {
        for mode in ["none", "headers"] {
            let prepared = json!({
                "transport": "http",
                "label": "Linear",
                "url": "https://mcp.linear.app/mcp",
                "auth_mode": mode,
                "oauth": null
            });
            let req =
                update_request_from_prepared("sample-mcp", &prepared, &[]).expect("update request");
            let oauth = req
                .oauth
                .expect("switching to none/headers must emit oauth.enabled = false");
            assert!(!oauth.enabled, "mode={mode}");
        }

        let clear_prepared = json!({
            "transport": "http",
            "label": "GitHub",
            "url": "https://api.githubcopilot.com/mcp/",
            "auth_mode": "oauth",
            "oauth": {
                "enabled": true,
                "client_id": "gh-cid",
                "clear_client_secret": true
            }
        });
        let clear_req = update_request_from_prepared("sample-mcp", &clear_prepared, &[])
            .expect("clear secret request");
        let oauth = clear_req.oauth.expect("oauth input");
        assert!(oauth.enabled);
        assert!(oauth.clear_client_secret);
        assert!(oauth.client_secret.is_none());

        let legacy_prepared = json!({
            "transport": "http",
            "label": "Legacy",
            "url": "https://mcp.example.com/mcp",
            "oauth": null
        });
        let legacy_req = update_request_from_prepared("sample-mcp", &legacy_prepared, &[])
            .expect("legacy request");
        assert!(
            legacy_req.oauth.is_none(),
            "omitted auth_mode leaves oauth untouched"
        );
    }

    #[tokio::test]
    async fn grant_hosts_and_authorize_roundtrip_grants_hosts_then_retries_authorize() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind mock admin");
        let port = listener.local_addr().expect("mock admin addr").port();
        let granted: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let granted_srv = Arc::clone(&granted);

        std::thread::spawn(move || {
            for _ in 0..3 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut buf = [0u8; 8192];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or_default();
                let body_part = req.split("\r\n\r\n").nth(1).unwrap_or_default();
                let resp_body = if first_line.starts_with("GET /api/v1/plugins/") {
                    json!({ "hosts": granted_srv.lock().expect("hosts lock").clone() }).to_string()
                } else if first_line.starts_with("PUT /api/v1/plugins/") {
                    if let Ok(v) = serde_json::from_str::<Value>(body_part)
                        && let Some(arr) = v["hosts"].as_array()
                    {
                        *granted_srv.lock().expect("hosts lock") = arr
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect();
                    }
                    json!({ "ok": true }).to_string()
                } else {
                    let has_host = granted_srv
                        .lock()
                        .expect("hosts lock")
                        .iter()
                        .any(|h| h == "auth.example.com");
                    if has_host {
                        json!({
                            "status": "ready",
                            "plugin_id": "sample-mcp",
                            "auth_id": "st_ok",
                            "verification_uri": "https://auth.example.com/authorize?state=st_ok"
                        })
                        .to_string()
                    } else {
                        json!({
                            "status": "needs_host_grant",
                            "plugin_id": "sample-mcp",
                            "hosts": ["auth.example.com"]
                        })
                        .to_string()
                    }
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp_body.len(),
                    resp_body
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let admin =
            AdminClient::new(format!("http://127.0.0.1:{port}"), "zpa_test").expect("admin client");
        let res = run_grant_hosts_and_authorize(
            &admin,
            "sample-mcp",
            "notion",
            &["auth.example.com".into()],
            &McpOAuthAuthorizeRequest {
                redirect_uri: "http://127.0.0.1:54321/callback".into(),
                ..Default::default()
            },
        )
        .await
        .expect("grant + authorize");
        match res {
            Response::McpOAuthAuthorized(auth) => {
                assert_eq!(auth.status, "ready");
                assert_eq!(auth.auth_id.as_deref(), Some("st_ok"));
            }
            other => panic!("unexpected response: {other:?}"),
        }
        assert_eq!(
            *granted.lock().expect("hosts lock"),
            vec!["auth.example.com".to_string()]
        );
    }
}
