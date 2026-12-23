mod discovery_sync;
pub mod manager;
mod sse;
mod usage;
mod ws;

pub use manager::{InstanceConfig, InstanceManager, NodeTrace};
pub use sse::EventStream;

use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

use flate2::read::GzDecoder;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use thiserror::Error;
use zenpie_api::{
    ADMIN_HEADER, AddMcpServerRequest, AddPoolKeyRequest, ApiError, ConfirmRequest,
    InferenceModelItem, KeySummary, LogEntry, LogFileInfo, LogTailResponse,
    McpOAuthAuthorizeRequest, McpOAuthAuthorizeResponse, McpOAuthFinishRequest,
    McpOAuthFinishResponse, McpOAuthLogoutResponse, McpServerInfo, McpServerTestResult,
    ModelPolicyDto, NetworkConfigDto, NetworkTestRequest, NetworkTestResultDto, NewKeyRequest,
    NewKeyResponse, PluginInfo, PluginUiDescribe, PoolStatus, ProviderAuthorizeRequest,
    ProviderCapabilityInfo, ProviderDescriptorInfo, ProviderFinishRequest, ProviderModelsResponse,
    ProviderQuotaResponse, ReflectedToolsResponse, RefreshProviderModelsRequest, RequestTrace,
    RouterConfigDto, Status, UpdateMcpServerRequest, UpdatePoolKeyRequest,
    UpdateProviderModelsSelectionRequest, WebSearchPolicyDto, paths,
};
pub use zenpie_api::{AffinityStats, RouteDecisionTrace, RouterGroupStatus, RouterStatus};

#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ClientError {
    #[error("请求失败：{0}")]
    Http(String),

    #[error("[{status}] {code}: {message}")]
    Api {
        status: u16,

        code: String,

        message: String,
    },

    #[error("响应格式错误：{0}")]
    Decode(String),
}

pub fn encode_query(raw: &str) -> String {
    zenpie_x::percent_encode(raw)
}

pub fn http_err(e: &reqwest::Error) -> ClientError {
    ClientError::Http(e.to_string())
}

pub fn build_http(timeout: Option<Duration>) -> Result<reqwest::Client, ClientError> {
    build_http_client(timeout, false)
}

pub fn build_ws_http_client(use_proxy: bool) -> Result<reqwest::Client, ClientError> {
    ws::build_ws_http_client(use_proxy)
}

pub fn build_http_client(
    timeout: Option<Duration>,
    use_proxy: bool,
) -> Result<reqwest::Client, ClientError> {
    let tls = zenpie_x::tls::client_config_with_options(true, true, &[], false)
        .map_err(|e| ClientError::Http(e.to_string()))?;
    let mut b = reqwest::Client::builder()
        .use_preconfigured_tls(tls)
        .connect_timeout(Duration::from_secs(5))
        .tcp_keepalive(Some(Duration::from_secs(15)))
        .pool_idle_timeout(Some(Duration::from_secs(90)))
        .http2_keep_alive_interval(Some(Duration::from_secs(20)))
        .http2_keep_alive_timeout(Duration::from_secs(10))
        .http2_keep_alive_while_idle(true);
    if !use_proxy {
        b = b.no_proxy();
    }
    if let Some(t) = timeout {
        b = b.timeout(t);
    }
    b.build().map_err(|e| http_err(&e))
}

#[derive(Debug, Clone)]
pub struct AdminClient {
    pub base: String,
    pub admin_key: String,
    pub http: reqwest::Client,
    ws_http: reqwest::Client,
    ws: Arc<ws::WsMux>,
}

impl AdminClient {
    pub fn new(base: impl Into<String>, admin_key: impl Into<String>) -> Result<Self, ClientError> {
        let mut base = base.into();
        let trimmed_len = base.trim_end_matches('/').len();
        base.truncate(trimmed_len);
        let admin_key = admin_key.into();
        let http = build_http(None)?;
        let ws_http = build_ws_http_client(false)?;
        let ws = Arc::new(ws::WsMux::new(&base, &admin_key, ws_http.clone()));
        Ok(Self {
            base,
            admin_key,
            http,
            ws_http,
            ws,
        })
    }

    pub fn with_shared_http(&self, base: impl Into<String>, admin_key: impl Into<String>) -> Self {
        self.with_http_clients(&self.http, &self.ws_http, base, admin_key)
    }

    pub fn with_http_clients(
        &self,
        http: &reqwest::Client,
        ws_http: &reqwest::Client,
        base: impl Into<String>,
        admin_key: impl Into<String>,
    ) -> Self {
        let mut base = base.into();
        let trimmed_len = base.trim_end_matches('/').len();
        base.truncate(trimmed_len);
        let admin_key = admin_key.into();
        let ws = Arc::new(ws::WsMux::new(&base, &admin_key, ws_http.clone()));
        Self {
            base,
            admin_key,
            http: http.clone(),
            ws_http: ws_http.clone(),
            ws,
        }
    }

    pub async fn connect_ws(&self) -> Result<(), ClientError> {
        match self.ws.connect().await {
            Ok(()) | Err(ws::WsConnectError::Fallback) => Ok(()),
            Err(ws::WsConnectError::Auth(e)) | Err(ws::WsConnectError::Transport(e)) => Err(e),
        }
    }

    pub fn disconnect_ws(&self) {
        self.ws.disconnect();
    }

    pub fn ws_http(&self) -> &reqwest::Client {
        &self.ws_http
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    async fn send_bytes_with_timeout(
        &self,
        req: reqwest::RequestBuilder,
        timeout: Duration,
    ) -> Result<Vec<u8>, ClientError> {
        let resp = req
            .header(ADMIN_HEADER, &self.admin_key)
            .header("accept-encoding", "gzip")
            .timeout(timeout)
            .send()
            .await
            .map_err(|e| http_err(&e))?;
        let status = resp.status().as_u16();
        let is_gzip = resp
            .headers()
            .get("content-encoding")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.to_ascii_lowercase().contains("gzip"));
        let raw_bytes = resp.bytes().await.map_err(|e| http_err(&e))?;
        let bytes = if is_gzip {
            let mut decoded = Vec::with_capacity(raw_bytes.len().saturating_mul(3));
            let mut decoder = GzDecoder::new(&raw_bytes[..]);
            if decoder.read_to_end(&mut decoded).is_ok() {
                decoded
            } else {
                raw_bytes.to_vec()
            }
        } else {
            raw_bytes.to_vec()
        };
        if status >= 400 {
            let e: ApiError = zenpie_x::json::from_slice(&bytes).unwrap_or(ApiError {
                code: "http_error".into(),
                message: String::from_utf8_lossy(&bytes).into_owned(),
            });
            return Err(ClientError::Api {
                status,
                code: e.code,
                message: e.message,
            });
        }
        Ok(bytes)
    }

    async fn get_bytes(&self, path: &str) -> Result<Vec<u8>, ClientError> {
        let timeout = Duration::from_secs(15);
        if let Some(res) = self.ws.request("GET", path, Vec::new(), timeout).await {
            return res;
        }
        self.send_bytes_with_timeout(self.http.get(format!("{}{path}", self.base)), timeout)
            .await
    }

    async fn post_bytes(&self, path: &str, body: Vec<u8>) -> Result<Vec<u8>, ClientError> {
        let timeout = Duration::from_secs(60);
        if let Some(res) = self.ws.request("POST", path, body.clone(), timeout).await {
            return res;
        }
        self.send_bytes_with_timeout(
            self.http
                .post(format!("{}{path}", self.base))
                .header("content-type", "application/json")
                .body(body),
            timeout,
        )
        .await
    }

    async fn put_bytes(&self, path: &str, body: Vec<u8>) -> Result<Vec<u8>, ClientError> {
        let timeout = Duration::from_secs(60);
        if let Some(res) = self.ws.request("PUT", path, body.clone(), timeout).await {
            return res;
        }
        self.send_bytes_with_timeout(
            self.http
                .put(format!("{}{path}", self.base))
                .header("content-type", "application/json")
                .body(body),
            timeout,
        )
        .await
    }

    async fn delete_bytes(&self, path: &str) -> Result<Vec<u8>, ClientError> {
        let timeout = Duration::from_secs(60);
        if let Some(res) = self.ws.request("DELETE", path, Vec::new(), timeout).await {
            return res;
        }
        self.send_bytes_with_timeout(self.http.delete(format!("{}{path}", self.base)), timeout)
            .await
    }

    pub async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, ClientError> {
        let bytes = self.get_bytes(path).await?;
        zenpie_x::json::from_slice(&bytes).map_err(|e| ClientError::Decode(e.to_string()))
    }

    pub async fn post<B: Serialize + ?Sized, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T, ClientError> {
        let raw = zenpie_x::json::to_vec(body).map_err(|e| ClientError::Decode(e.to_string()))?;
        let bytes = self.post_bytes(path, raw).await?;
        zenpie_x::json::from_slice(&bytes).map_err(|e| ClientError::Decode(e.to_string()))
    }

    pub async fn put<B: Serialize + ?Sized, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T, ClientError> {
        let raw = zenpie_x::json::to_vec(body).map_err(|e| ClientError::Decode(e.to_string()))?;
        let bytes = self.put_bytes(path, raw).await?;
        zenpie_x::json::from_slice(&bytes).map_err(|e| ClientError::Decode(e.to_string()))
    }

    pub async fn delete<T: DeserializeOwned>(&self, path: &str) -> Result<T, ClientError> {
        let bytes = self.delete_bytes(path).await?;
        zenpie_x::json::from_slice(&bytes).map_err(|e| ClientError::Decode(e.to_string()))
    }

    pub async fn mcp_registry_search(
        &self,
        request: &zenpie_api::mcp_registry::Search,
    ) -> Result<zenpie_api::mcp_registry::SearchPage, ClientError> {
        self.post(paths::MCP_REGISTRY_SEARCH, request).await
    }

    pub async fn mcp_registry_preview(
        &self,
        request: &zenpie_api::mcp_registry::PreviewRequest,
    ) -> Result<zenpie_api::mcp_registry::Preview, ClientError> {
        self.post(paths::MCP_REGISTRY_PREVIEW, request).await
    }

    pub async fn mcp_registry_confirm(
        &self,
        request: &zenpie_api::mcp_registry::Confirm,
    ) -> Result<zenpie_api::mcp_registry::Added, ClientError> {
        self.post(paths::MCP_REGISTRY_CONFIRM, request).await
    }

    pub async fn status(&self) -> Result<Status, ClientError> {
        self.get(paths::STATUS).await
    }

    pub async fn workspace_bootstrap(
        &self,
        range: Option<&str>,
        tz_offset_mins: Option<i32>,
    ) -> Result<zenpie_api::WorkspaceBootstrapDto, ClientError> {
        let mut params = Vec::new();
        if let Some(r) = range.map(str::trim).filter(|s| !s.is_empty()) {
            params.push(format!("range={}", encode_query(r)));
        }
        if let Some(tz) = tz_offset_mins {
            params.push(format!("tz_offset_mins={tz}"));
        }
        let path = if params.is_empty() {
            paths::WORKSPACE_BOOTSTRAP.to_string()
        } else {
            format!("{}?{}", paths::WORKSPACE_BOOTSTRAP, params.join("&"))
        };
        self.get(&path).await
    }

    pub async fn workspace_monitor(
        &self,
        range: Option<&str>,
        tz_offset_mins: Option<i32>,
    ) -> Result<zenpie_api::WorkspaceMonitorDto, ClientError> {
        let mut params = Vec::new();
        if let Some(r) = range.map(str::trim).filter(|s| !s.is_empty()) {
            params.push(format!("range={}", encode_query(r)));
        }
        if let Some(tz) = tz_offset_mins {
            params.push(format!("tz_offset_mins={tz}"));
        }
        let path = if params.is_empty() {
            paths::WORKSPACE_MONITOR.to_string()
        } else {
            format!("{}?{}", paths::WORKSPACE_MONITOR, params.join("&"))
        };
        self.get(&path).await
    }

    pub async fn plugins(&self) -> Result<Vec<PluginInfo>, ClientError> {
        self.get(paths::PLUGINS).await
    }

    pub async fn confirm(&self, id: &str, sha256: &str) -> Result<Value, ClientError> {
        self.post(
            &paths::plugin(id, "confirm"),
            &ConfirmRequest {
                expected_sha256: sha256.into(),
            },
        )
        .await
    }

    pub async fn enable(&self, id: &str) -> Result<Value, ClientError> {
        self.post(&paths::plugin(id, "enable"), &json!({})).await
    }

    pub async fn disable(&self, id: &str) -> Result<Value, ClientError> {
        self.post(&paths::plugin(id, "disable"), &json!({})).await
    }

    pub async fn reload_plugin(&self, id: &str) -> Result<Value, ClientError> {
        self.post(&paths::plugin(id, "reload"), &json!({})).await
    }

    pub async fn plugin_ui_call(
        &self,
        id: &str,
        method: &str,
        args: &Value,
    ) -> Result<Value, ClientError> {
        self.post(&paths::plugin_ui(id, method), args).await
    }

    pub async fn plugin_ui_describe(
        &self,
        id: &str,
        module: &str,
    ) -> Result<PluginUiDescribe, ClientError> {
        let raw = self
            .plugin_ui_call(id, "describe", &json!({ "module": module }))
            .await?;
        zenpie_x::json::from_value(raw).map_err(|e| ClientError::Decode(e.to_string()))
    }

    pub async fn plugin_ui_render_view(
        &self,
        id: &str,
        module: &str,
        query: &Value,
    ) -> Result<Value, ClientError> {
        self.plugin_ui_call(
            id,
            "render-view",
            &json!({ "module": module, "query": query }),
        )
        .await
    }

    pub async fn plugin_ui_invoke_action(
        &self,
        id: &str,
        module: &str,
        call: &Value,
    ) -> Result<Value, ClientError> {
        self.plugin_ui_call(
            id,
            "invoke-action",
            &json!({ "module": module, "call": call }),
        )
        .await
    }

    pub async fn settings(&self, id: &str, module: &str) -> Result<Value, ClientError> {
        self.get(&paths::settings(id, module)).await
    }

    pub async fn put_settings(
        &self,
        id: &str,
        module: &str,
        value: &Value,
    ) -> Result<Value, ClientError> {
        self.put(&paths::settings(id, module), value).await
    }

    pub async fn granted_hosts(&self, id: &str) -> Result<Vec<String>, ClientError> {
        self.get(&paths::plugin(id, "granted-hosts")).await
    }

    pub async fn put_granted_hosts(
        &self,
        id: &str,
        hosts: &[String],
    ) -> Result<Value, ClientError> {
        self.put(
            &paths::plugin(id, "granted-hosts"),
            &json!({"hosts": hosts}),
        )
        .await
    }

    pub async fn add_api_key(&self, req: &NewKeyRequest) -> Result<NewKeyResponse, ClientError> {
        self.post(paths::API_KEYS, req).await
    }

    pub async fn api_keys(&self) -> Result<Vec<KeySummary>, ClientError> {
        self.get(paths::API_KEYS).await
    }

    pub async fn remove_api_key(&self, id: &str) -> Result<Value, ClientError> {
        self.delete(&format!("{}/{id}", paths::API_KEYS)).await
    }

    pub async fn inference_models_detailed(
        &self,
        inference_base: &str,
        api_key: &str,
    ) -> Result<Vec<InferenceModelItem>, ClientError> {
        let base = inference_base.trim_end_matches('/');
        let resp = self
            .http
            .get(format!("{base}/v1/models"))
            .header("authorization", format!("Bearer {api_key}"))
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .map_err(|e| http_err(&e))?;
        let status = resp.status().as_u16();
        let bytes = resp.bytes().await.map_err(|e| http_err(&e))?;
        if status >= 400 {
            let e: ApiError = zenpie_x::json::from_slice(&bytes).unwrap_or(ApiError {
                code: "http_error".into(),
                message: String::from_utf8_lossy(&bytes).into_owned(),
            });
            return Err(ClientError::Api {
                status,
                code: e.code,
                message: e.message,
            });
        }
        let mut payload: Value =
            zenpie_x::json::from_slice(&bytes).map_err(|e| ClientError::Decode(e.to_string()))?;
        let items = match payload.as_object_mut().and_then(|m| m.remove("data")) {
            Some(Value::Array(arr)) => arr,
            _ => Vec::new(),
        };
        let mut seen = std::collections::BTreeSet::new();
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            let Ok(mut parsed) = zenpie_x::json::from_value::<InferenceModelItem>(item) else {
                continue;
            };
            let trimmed = parsed.id.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed.len() != parsed.id.len() {
                parsed.id = trimmed.to_string();
            }
            if seen.insert(parsed.id.clone()) {
                out.push(parsed);
            }
        }
        Ok(out)
    }

    pub async fn admin_keys(&self) -> Result<Vec<KeySummary>, ClientError> {
        self.get(paths::ADMIN_KEYS).await
    }

    pub async fn add_admin_key(&self, label: &str) -> Result<NewKeyResponse, ClientError> {
        self.post(
            paths::ADMIN_KEYS,
            &NewKeyRequest {
                label: label.into(),
                ..NewKeyRequest::default()
            },
        )
        .await
    }

    pub async fn remove_admin_key(&self, id: &str) -> Result<Value, ClientError> {
        self.delete(&format!("{}/{id}", paths::ADMIN_KEYS)).await
    }

    pub async fn keypools(&self) -> Result<Vec<PoolStatus>, ClientError> {
        self.get(paths::KEYPOOLS).await
    }

    pub async fn providers(&self) -> Result<Vec<ProviderDescriptorInfo>, ClientError> {
        self.get(paths::PROVIDERS).await
    }

    pub async fn provider_capabilities(&self) -> Result<Vec<ProviderCapabilityInfo>, ClientError> {
        self.get(paths::PROVIDERS).await
    }

    pub async fn router_config(&self) -> Result<RouterConfigDto, ClientError> {
        self.get(paths::ROUTER).await
    }

    pub async fn put_router_config(&self, cfg: &RouterConfigDto) -> Result<Value, ClientError> {
        self.put(paths::ROUTER, cfg).await
    }

    pub async fn web_search_policy(&self) -> Result<WebSearchPolicyDto, ClientError> {
        self.get(paths::WEB_SEARCH_POLICY).await
    }

    pub async fn put_web_search_policy(
        &self,
        policy: &WebSearchPolicyDto,
    ) -> Result<WebSearchPolicyDto, ClientError> {
        self.put(paths::WEB_SEARCH_POLICY, policy).await
    }

    pub async fn provider_quotas(&self) -> Result<ProviderQuotaResponse, ClientError> {
        self.get(paths::PROVIDERS_QUOTA).await
    }

    pub async fn provider_quotas_configured(&self) -> Result<ProviderQuotaResponse, ClientError> {
        self.provider_quotas_configured_with_force(false).await
    }

    pub async fn provider_quotas_configured_with_force(
        &self,
        force: bool,
    ) -> Result<ProviderQuotaResponse, ClientError> {
        let path = if force {
            format!("{}?configured_only=true&force=true", paths::PROVIDERS_QUOTA)
        } else {
            format!("{}?configured_only=true", paths::PROVIDERS_QUOTA)
        };
        self.get(&path).await
    }

    pub async fn provider_models(&self) -> Result<ProviderModelsResponse, ClientError> {
        self.get(paths::PROVIDERS_MODELS).await
    }

    pub async fn refresh_provider_models(
        &self,
        req: &RefreshProviderModelsRequest,
    ) -> Result<ProviderModelsResponse, ClientError> {
        self.post(paths::PROVIDERS_MODELS_REFRESH, req).await
    }

    pub async fn ensure_provider_models_fresh(
        &self,
        req: &RefreshProviderModelsRequest,
    ) -> Result<ProviderModelsResponse, ClientError> {
        let path = format!("{}?force=false", paths::PROVIDERS_MODELS_REFRESH);
        self.post(&path, req).await
    }

    pub async fn put_provider_models_selection(
        &self,
        req: &UpdateProviderModelsSelectionRequest,
    ) -> Result<ProviderModelsResponse, ClientError> {
        self.put(paths::PROVIDERS_MODELS_SELECTION, req).await
    }

    pub async fn model_policy(&self) -> Result<ModelPolicyDto, ClientError> {
        self.get(paths::MODELS_POLICY).await
    }

    pub async fn put_model_policy(
        &self,
        policy: &ModelPolicyDto,
    ) -> Result<ModelPolicyDto, ClientError> {
        self.put(paths::MODELS_POLICY, policy).await
    }

    pub async fn network_config(&self) -> Result<NetworkConfigDto, ClientError> {
        self.get(paths::NETWORK).await
    }

    pub async fn put_network_config(
        &self,
        cfg: &NetworkConfigDto,
    ) -> Result<NetworkConfigDto, ClientError> {
        self.put(paths::NETWORK, cfg).await
    }

    pub async fn test_network_proxy(
        &self,
        req: &NetworkTestRequest,
    ) -> Result<NetworkTestResultDto, ClientError> {
        self.post(paths::NETWORK_TEST, req).await
    }

    pub async fn set_provider_protocol(
        &self,
        req: &zenpie_api::UpdateProviderProtocolRequest,
    ) -> Result<Value, ClientError> {
        self.put(paths::PROVIDER_PROTOCOL, req).await
    }

    pub async fn provider_authorize(
        &self,
        plugin: &str,
        provider: &str,
        req: &ProviderAuthorizeRequest,
    ) -> Result<Value, ClientError> {
        self.post(&paths::provider_authorize(plugin, provider), req)
            .await
    }

    pub async fn provider_finish(
        &self,
        plugin: &str,
        provider: &str,
        req: &ProviderFinishRequest,
    ) -> Result<Value, ClientError> {
        self.post(&paths::provider_finish(plugin, provider), req)
            .await
    }

    pub async fn add_pool_key(
        &self,
        plugin: &str,
        pool: &str,
        req: &AddPoolKeyRequest,
    ) -> Result<Value, ClientError> {
        self.post(&paths::pool_keys(plugin, pool), req).await
    }

    pub async fn update_pool_key(
        &self,
        plugin: &str,
        pool: &str,
        key_id: u64,
        req: &UpdatePoolKeyRequest,
    ) -> Result<Value, ClientError> {
        self.put(&paths::pool_key(plugin, pool, key_id), req).await
    }

    pub async fn remove_pool_key(
        &self,
        plugin: &str,
        pool: &str,
        key_id: u64,
    ) -> Result<Value, ClientError> {
        self.delete(&paths::pool_key(plugin, pool, key_id)).await
    }

    pub async fn mcp_servers(&self) -> Result<Vec<McpServerInfo>, ClientError> {
        self.get(paths::MCP_SERVERS).await
    }

    pub async fn mcp_tools(&self) -> Result<ReflectedToolsResponse, ClientError> {
        self.get(paths::MCP_TOOLS).await
    }

    pub async fn add_mcp_server(
        &self,
        req: &AddMcpServerRequest,
    ) -> Result<McpServerInfo, ClientError> {
        self.post(paths::MCP_SERVERS, req).await
    }

    pub async fn update_mcp_server(
        &self,
        id: &str,
        req: &UpdateMcpServerRequest,
    ) -> Result<McpServerInfo, ClientError> {
        self.put(&paths::mcp_server(id), req).await
    }

    pub async fn delete_mcp_server(&self, id: &str) -> Result<Value, ClientError> {
        self.delete(&paths::mcp_server(id)).await
    }

    pub async fn test_mcp_server(&self, id: &str) -> Result<McpServerTestResult, ClientError> {
        self.post(&paths::mcp_server_test(id), &json!({})).await
    }

    pub async fn mcp_oauth_authorize(
        &self,
        id: &str,
        req: &McpOAuthAuthorizeRequest,
    ) -> Result<McpOAuthAuthorizeResponse, ClientError> {
        self.post(&paths::mcp_server_oauth_authorize(id), req).await
    }

    pub async fn mcp_oauth_finish(
        &self,
        id: &str,
        req: &McpOAuthFinishRequest,
    ) -> Result<McpOAuthFinishResponse, ClientError> {
        self.post(&paths::mcp_server_oauth_finish(id), req).await
    }

    pub async fn mcp_oauth_logout(&self, id: &str) -> Result<McpOAuthLogoutResponse, ClientError> {
        self.post(&paths::mcp_server_oauth_logout(id), &json!({}))
            .await
    }

    pub async fn set_pool_strategy(
        &self,
        plugin: &str,
        pool: &str,
        strategy: &str,
    ) -> Result<Value, ClientError> {
        self.put(
            &paths::pool_strategy(plugin, pool),
            &json!({"strategy": strategy}),
        )
        .await
    }

    pub async fn remove_plugin(&self, id: &str) -> Result<Value, ClientError> {
        self.delete(&paths::plugin_root(id)).await
    }

    pub async fn logs(&self) -> Result<Vec<LogEntry>, ClientError> {
        self.get(paths::LOGS).await
    }

    pub async fn log_files(&self) -> Result<Vec<LogFileInfo>, ClientError> {
        self.get(paths::LOGS_FILES).await
    }

    pub async fn log_tail(&self, file: &str, lines: usize) -> Result<LogTailResponse, ClientError> {
        let path = format!(
            "{}?file={}&lines={lines}",
            paths::LOGS_TAIL,
            encode_query(file)
        );
        self.get(&path).await
    }

    pub async fn requests(
        &self,
        request_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<RequestTrace>, ClientError> {
        let mut path = format!("{}?limit={limit}", paths::REQUESTS);
        if let Some(id) = request_id {
            path.push_str("&request_id=");
            path.push_str(&encode_query(id));
        }
        self.get(&path).await
    }
}
