use zenpie_api::{McpOAuthAuthorizeRequest, McpOAuthFinishRequest};

use super::{Response, ensure_hosts_granted};
use crate::model::client::AdminClient;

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
