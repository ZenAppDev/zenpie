//! 只有通过 MCP 工具分配的本机请求才能取得 local_mcp_agent。
//! TCP 来源由网关判定，HTTP 头只能排除转发或网页请求，不能证明本机身份。
use axum::http::HeaderMap;
use zenpie_api::federation_headers;

use crate::gateway::state::PeerLocality;

pub(super) struct ToolOrigin {
    pub(super) base_url: String,
    pub(super) direct_local: bool,
}

pub(super) fn direct_local(peer: PeerLocality, headers: &HeaderMap) -> bool {
    peer.is_loopback()
        && ![
            federation_headers::VIA,
            "forwarded",
            "via",
            "x-real-ip",
            "origin",
            "referer",
            "sec-fetch-site",
            "sec-fetch-dest",
            "sec-fetch-user",
        ]
        .iter()
        .any(|name| headers.contains_key(*name))
        && !headers.keys().any(|h| h.as_str().starts_with("x-forwarded-"))
        // Node.js 的 fetch 也发送 Sec-Fetch-Mode: cors，不能单独用它识别网页。
        && !headers.get("user-agent").is_some_and(|v| v.as_bytes().starts_with(b"Mozilla/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn local_transport_cannot_be_asserted_by_headers() {
        let mut headers = HeaderMap::new();
        headers.insert("host", HeaderValue::from_static("localhost"));
        headers.insert(federation_headers::AGENT, HeaderValue::from_static("codex"));
        headers.insert("user-agent", HeaderValue::from_static("node"));
        headers.insert("sec-fetch-mode", HeaderValue::from_static("cors"));
        assert!(direct_local(PeerLocality::LOOPBACK, &headers));
        assert!(!direct_local(PeerLocality::REMOTE, &headers));
        for name in [
            federation_headers::VIA,
            "forwarded",
            "x-forwarded-for",
            "x-forwarded-host",
            "x-real-ip",
            "origin",
            "referer",
            "sec-fetch-site",
            "sec-fetch-dest",
            "user-agent",
        ] {
            let mut other = headers.clone();
            other.insert(name, HeaderValue::from_static("Mozilla/5.0"));
            assert!(!direct_local(PeerLocality::LOOPBACK, &other), "{name}");
        }
    }
}
