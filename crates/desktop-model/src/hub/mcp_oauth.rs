use zenpie_api::{
    AddMcpServerRequest, McpAuthHeaderInput, McpEnvInput, McpOAuthAppInput,
    McpOAuthAuthorizeRequest, McpOAuthFinishRequest, UpdateMcpServerRequest,
};
use zenpie_x::json::{Map, Value};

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

pub fn add_request_from_prepared(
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

pub fn update_request_from_prepared(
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

pub fn oauth_input_from_prepared(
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

pub async fn run_oauth_authorize(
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

pub async fn run_grant_hosts_and_authorize(
    admin: &AdminClient,
    plugin_id: &str,
    server_id: &str,
    hosts: &[String],
    req: &McpOAuthAuthorizeRequest,
) -> Result<Response, String> {
    ensure_hosts_granted(admin, plugin_id, hosts).await?;
    run_oauth_authorize(admin, server_id, req).await
}

pub async fn run_oauth_finish(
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

pub async fn run_grant_hosts_and_finish(
    admin: &AdminClient,
    plugin_id: &str,
    server_id: &str,
    hosts: &[String],
    req: &McpOAuthFinishRequest,
) -> Result<Response, String> {
    ensure_hosts_granted(admin, plugin_id, hosts).await?;
    run_oauth_finish(admin, server_id, req).await
}

pub async fn run_oauth_logout(admin: &AdminClient, server_id: &str) -> Result<Response, String> {
    admin
        .mcp_oauth_logout(server_id)
        .await
        .map(Response::McpOAuthLoggedOut)
        .map_err(|e| e.to_string())
}
