//! Proactive and reactive single-flight OAuth 2.1 refresh wrapper for `/mcp` `Slot::Mcp` calls.

use zenpie_host::Slot;
use zenpie_host::bus::PluginError;

use crate::gateway::Shared;
use crate::gateway::inference::CONTROL_BUDGET;
use crate::gateway::mcp_servers::oauth::{
    ensure_oauth_ready, mark_oauth_rejected_dead, parse_oauth_401_signal, try_refresh_after_401,
};

/// Extracts the remote MCP server ID from `<server_id>::<tool>` (ignoring `tool:` and `peer:`).
pub(super) fn server_id_from_tool_id(tool_id: &str) -> Option<&str> {
    if tool_id.starts_with("tool:") || tool_id.starts_with("peer:") {
        return None;
    }
    let (sid, tool) = tool_id.split_once("::")?;
    (!sid.is_empty() && !tool.is_empty()).then_some(sid)
}

/// Invokes a `Slot::Mcp` bus method with:
/// 1. Proactive OAuth token refresh when approaching expiry (`ensure_oauth_ready`), and
/// 2. Reactive single-flight refresh + exactly one retry on `ErrorCode::AuthExpired`
///    (`mcp_oauth_401:<server_id>[:<hash>]`), marking the server dead if the retry still 401s.
pub(super) async fn invoke_mcp_bus_with_oauth_retry(
    s: &Shared,
    method: &str,
    payload: &[u8],
    server_id_hint: Option<&str>,
) -> Result<Vec<u8>, PluginError> {
    ensure_oauth_ready(s, server_id_hint).await;
    let first = s
        .bus
        .invoke(&s.mcp_call_ctx(CONTROL_BUDGET), Slot::Mcp, method, payload)
        .await
        .map_err(|e| e.into_plugin_error());
    let err = match first {
        Ok(bytes) => return Ok(bytes),
        Err(e) => e,
    };
    let Some((server_id, stale_hash)) = parse_oauth_401_signal(&err) else {
        return Err(err);
    };
    if !try_refresh_after_401(s, &server_id, stale_hash.as_deref()).await {
        return Err(err);
    }
    let retry = s
        .bus
        .invoke(&s.mcp_call_ctx(CONTROL_BUDGET), Slot::Mcp, method, payload)
        .await
        .map_err(|e| e.into_plugin_error());
    if let Err(ref retry_err) = retry
        && let Some((sid2, _)) = parse_oauth_401_signal(retry_err)
    {
        mark_oauth_rejected_dead(s, &sid2).await;
    }
    retry
}
