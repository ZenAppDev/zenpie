macro_rules! rest_get {
    ($($name:ident => $path:expr => $ret:ty),* $(,)?) => {
        $(pub async fn $name(&self) -> Result<$ret, ClientError> {
            self.get($path).await
        })*
    };
}

macro_rules! rest_post {
    ($($name:ident($req:ident: &$req_ty:ty) => $path:expr => $ret:ty),* $(,)?) => {
        $(pub async fn $name(&self, $req: &$req_ty) -> Result<$ret, ClientError> {
            self.post($path, $req).await
        })*
    };
}

macro_rules! rest_put {
    ($($name:ident($req:ident: &$req_ty:ty) => $path:expr => $ret:ty),* $(,)?) => {
        $(pub async fn $name(&self, $req: &$req_ty) -> Result<$ret, ClientError> {
            self.put($path, $req).await
        })*
    };
}

macro_rules! rest_action {
    ($($name:ident => $path:expr => $ret:ty),* $(,)?) => {
        $(pub async fn $name(&self) -> Result<$ret, ClientError> {
            self.post($path, &json!({})).await
        })*
    };
}

mod discovery_sync;
pub mod manager;
mod sse;
mod usage;
mod ws;

pub use manager::{InstanceConfig, InstanceManager, NodeTrace};
pub use sse::EventStream;

use std::collections::BTreeSet;
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

use flate2::read::GzDecoder;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use zenpie_api::{
    ADMIN_HEADER, AddMcpServerRequest, AddPoolKeyRequest, ApiError, ConfirmRequest,
    InferenceModelItem, KeySummary, LogEntry, LogFileInfo, LogTailResponse,
    McpOAuthAuthorizeRequest, McpOAuthAuthorizeResponse, McpOAuthFinishRequest,
    McpOAuthFinishResponse, McpOAuthLogoutResponse, McpServerInfo, McpServerTestResult,
    ModelPolicyDto, NetworkConfigDto, NetworkTestRequest, NetworkTestResultDto, NewKeyRequest,
    NewKeyResponse, PluginInfo, PluginUiDescribe, PoolStatus, ProviderAuthorizeRequest,
    ProviderCapabilityInfo, ProviderDescriptorInfo, ProviderFinishRequest, ProviderModelsResponse,
    ProviderQuotaEntry, ProviderQuotaResponse, ReflectedToolsResponse,
    RefreshProviderModelsRequest, RefreshProviderQuotaRequest, RequestTrace, RouterConfigDto,
    Status, UpdateMcpServerRequest, UpdatePoolKeyRequest, UpdateProviderCustomModelsRequest,
    UpdateProviderModelsSelectionRequest, WebSearchPolicyDto, paths,
};
pub use zenpie_api::{AffinityStats, RouteDecisionTrace, RouterGroupStatus, RouterStatus};

#[derive(Debug)]
#[non_exhaustive]
pub enum ClientError {
    Http(String),
    Api {
        status: u16,
        code: String,
        message: String,
    },
    Decode(String),
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Http(v0) => write!(f, "请求失败：{v0}"),
            Self::Api {
                status,
                code,
                message,
            } => write!(f, "[{status}] {code}: {message}"),
            Self::Decode(v0) => write!(f, "响应格式错误：{v0}"),
        }
    }
}

impl std::error::Error for ClientError {}

pub fn encode_query(raw: &str) -> String {
    zenpie_x::percent_encode(raw)
}

pub fn http_err(e: &reqwest::Error) -> ClientError {
    ClientError::Http(e.to_string())
}

fn push_opt_param(params: &mut Vec<String>, key: &str, value: Option<&str>) {
    if let Some(v) = value.map(str::trim).filter(|s| !s.is_empty()) {
        params.push(format!("{key}={}", encode_query(v)));
    }
}

fn query_path(base: &str, params: Vec<String>) -> String {
    if params.is_empty() {
        base.to_string()
    } else {
        format!("{base}?{}", params.join("&"))
    }
}

fn decode_api_error(status: u16, bytes: &[u8]) -> ClientError {
    let e: ApiError = zenpie_x::json::from_slice(bytes).unwrap_or(ApiError {
        code: "http_error".into(),
        message: String::from_utf8_lossy(bytes).into_owned(),
    });
    ClientError::Api {
        status,
        code: e.code,
        message: e.message,
    }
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
        let http = build_http(None)?;
        let ws_http = build_ws_http_client(false)?;
        Ok(Self::from_parts(
            base.into(),
            admin_key.into(),
            http,
            ws_http,
        ))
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
        Self::from_parts(base.into(), admin_key.into(), http.clone(), ws_http.clone())
    }

    fn from_parts(
        mut base: String,
        admin_key: String,
        http: reqwest::Client,
        ws_http: reqwest::Client,
    ) -> Self {
        base.truncate(base.trim_end_matches('/').len());
        let ws = Arc::new(ws::WsMux::new(&base, &admin_key, ws_http.clone()));
        Self {
            base,
            admin_key,
            http,
            ws_http,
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
            if GzDecoder::new(&raw_bytes[..])
                .read_to_end(&mut decoded)
                .is_ok()
            {
                decoded
            } else {
                raw_bytes.to_vec()
            }
        } else {
            raw_bytes.to_vec()
        };
        if status >= 400 {
            return Err(decode_api_error(status, &bytes));
        }
        Ok(bytes)
    }

    async fn request_bytes(
        &self,
        method: &str,
        path: &str,
        body: Vec<u8>,
        timeout: Duration,
    ) -> Result<Vec<u8>, ClientError> {
        if let Some(res) = self.ws.request(method, path, body.clone(), timeout).await {
            return res;
        }
        let url = format!("{}{path}", self.base);
        let req = match method {
            "GET" => self.http.get(url),
            "DELETE" => self.http.delete(url),
            "POST" => self
                .http
                .post(url)
                .header("content-type", "application/json")
                .body(body),
            _ => self
                .http
                .put(url)
                .header("content-type", "application/json")
                .body(body),
        };
        self.send_bytes_with_timeout(req, timeout).await
    }

    pub async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, ClientError> {
        let bytes = self
            .request_bytes("GET", path, Vec::new(), Duration::from_secs(15))
            .await?;
        zenpie_x::json::from_slice(&bytes).map_err(|e| ClientError::Decode(e.to_string()))
    }

    pub async fn post<B: Serialize + ?Sized, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T, ClientError> {
        let raw = zenpie_x::json::to_vec(body).map_err(|e| ClientError::Decode(e.to_string()))?;
        let bytes = self
            .request_bytes("POST", path, raw, Duration::from_secs(60))
            .await?;
        zenpie_x::json::from_slice(&bytes).map_err(|e| ClientError::Decode(e.to_string()))
    }

    pub async fn put<B: Serialize + ?Sized, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T, ClientError> {
        let raw = zenpie_x::json::to_vec(body).map_err(|e| ClientError::Decode(e.to_string()))?;
        let bytes = self
            .request_bytes("PUT", path, raw, Duration::from_secs(60))
            .await?;
        zenpie_x::json::from_slice(&bytes).map_err(|e| ClientError::Decode(e.to_string()))
    }

    pub async fn delete<T: DeserializeOwned>(&self, path: &str) -> Result<T, ClientError> {
        let bytes = self
            .request_bytes("DELETE", path, Vec::new(), Duration::from_secs(60))
            .await?;
        zenpie_x::json::from_slice(&bytes).map_err(|e| ClientError::Decode(e.to_string()))
    }

    fn workspace_query_path(
        base: &str,
        range: Option<&str>,
        tz_offset_mins: Option<i32>,
    ) -> String {
        let mut params = Vec::new();
        push_opt_param(&mut params, "range", range);
        if let Some(tz) = tz_offset_mins {
            params.push(format!("tz_offset_mins={tz}"));
        }
        query_path(base, params)
    }

    rest_get!(
        status => paths::STATUS => Status,
        plugins => paths::PLUGINS => Vec<PluginInfo>,
        api_keys => paths::API_KEYS => Vec<KeySummary>,
        admin_keys => paths::ADMIN_KEYS => Vec<KeySummary>,
        keypools => paths::KEYPOOLS => Vec<PoolStatus>,
        providers => paths::PROVIDERS => Vec<ProviderDescriptorInfo>,
        provider_capabilities => paths::PROVIDERS => Vec<ProviderCapabilityInfo>,
        router_config => paths::ROUTER => RouterConfigDto,
        web_search_policy => paths::WEB_SEARCH_POLICY => WebSearchPolicyDto,
        provider_quotas => paths::PROVIDERS_QUOTA => ProviderQuotaResponse,
        provider_models => paths::PROVIDERS_MODELS => ProviderModelsResponse,
        model_policy => paths::MODELS_POLICY => ModelPolicyDto,
        network_config => paths::NETWORK => NetworkConfigDto,
        mcp_servers => paths::MCP_SERVERS => Vec<McpServerInfo>,
        mcp_tools => paths::MCP_TOOLS => ReflectedToolsResponse,
        logs => paths::LOGS => Vec<LogEntry>,
        log_files => paths::LOGS_FILES => Vec<LogFileInfo>,
    );

    rest_post!(
        mcp_registry_search(request: &zenpie_api::mcp_registry::Search) => paths::MCP_REGISTRY_SEARCH => zenpie_api::mcp_registry::SearchPage,
        mcp_registry_preview(request: &zenpie_api::mcp_registry::PreviewRequest) => paths::MCP_REGISTRY_PREVIEW => zenpie_api::mcp_registry::Preview,
        mcp_registry_confirm(request: &zenpie_api::mcp_registry::Confirm) => paths::MCP_REGISTRY_CONFIRM => zenpie_api::mcp_registry::Added,
        add_api_key(req: &NewKeyRequest) => paths::API_KEYS => NewKeyResponse,
        refresh_provider_models(req: &RefreshProviderModelsRequest) => paths::PROVIDERS_MODELS_REFRESH => ProviderModelsResponse,
        refresh_provider_quota(req: &RefreshProviderQuotaRequest) => paths::PROVIDERS_QUOTA_REFRESH => ProviderQuotaEntry,
        test_network_proxy(req: &NetworkTestRequest) => paths::NETWORK_TEST => NetworkTestResultDto,
        add_mcp_server(req: &AddMcpServerRequest) => paths::MCP_SERVERS => McpServerInfo,
    );

    rest_put!(
        put_router_config(cfg: &RouterConfigDto) => paths::ROUTER => Value,
        put_web_search_policy(policy: &WebSearchPolicyDto) => paths::WEB_SEARCH_POLICY => WebSearchPolicyDto,
        put_provider_models_selection(req: &UpdateProviderModelsSelectionRequest) => paths::PROVIDERS_MODELS_SELECTION => ProviderModelsResponse,
        put_provider_custom_models(req: &UpdateProviderCustomModelsRequest) => paths::PROVIDERS_MODELS_CUSTOM => ProviderModelsResponse,
        put_model_policy(policy: &ModelPolicyDto) => paths::MODELS_POLICY => ModelPolicyDto,
        put_network_config(cfg: &NetworkConfigDto) => paths::NETWORK => NetworkConfigDto,
        set_provider_protocol(req: &zenpie_api::UpdateProviderProtocolRequest) => paths::PROVIDER_PROTOCOL => Value,
    );

    pub async fn workspace_bootstrap(
        &self,
        range: Option<&str>,
        tz_offset_mins: Option<i32>,
    ) -> Result<zenpie_api::WorkspaceBootstrapDto, ClientError> {
        self.get(&Self::workspace_query_path(
            paths::WORKSPACE_BOOTSTRAP,
            range,
            tz_offset_mins,
        ))
        .await
    }

    pub async fn workspace_monitor(
        &self,
        range: Option<&str>,
        tz_offset_mins: Option<i32>,
    ) -> Result<zenpie_api::WorkspaceMonitorDto, ClientError> {
        self.get(&Self::workspace_query_path(
            paths::WORKSPACE_MONITOR,
            range,
            tz_offset_mins,
        ))
        .await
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
            return Err(decode_api_error(status, &bytes));
        }
        let mut payload: Value =
            zenpie_x::json::from_slice(&bytes).map_err(|e| ClientError::Decode(e.to_string()))?;
        let items = match payload.as_object_mut().and_then(|m| m.remove("data")) {
            Some(Value::Array(arr)) => arr,
            _ => Vec::new(),
        };
        let mut seen = BTreeSet::new();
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

    pub async fn provider_quotas_configured_with_force(
        &self,
        force: bool,
    ) -> Result<ProviderQuotaResponse, ClientError> {
        let qs = if force {
            "configured_only=true&force=true"
        } else {
            "configured_only=true"
        };
        self.get(&format!("{}?{qs}", paths::PROVIDERS_QUOTA)).await
    }

    pub async fn ensure_provider_models_fresh(
        &self,
        req: &RefreshProviderModelsRequest,
    ) -> Result<ProviderModelsResponse, ClientError> {
        self.post(
            &format!("{}?force=false", paths::PROVIDERS_MODELS_REFRESH),
            req,
        )
        .await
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

    pub async fn log_tail(&self, file: &str, lines: usize) -> Result<LogTailResponse, ClientError> {
        self.get(&format!(
            "{}?file={}&lines={lines}",
            paths::LOGS_TAIL,
            encode_query(file)
        ))
        .await
    }

    pub async fn requests(
        &self,
        request_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<RequestTrace>, ClientError> {
        let mut params = vec![format!("limit={limit}")];
        push_opt_param(&mut params, "request_id", request_id);
        self.get(&query_path(paths::REQUESTS, params)).await
    }
}
