#![forbid(unsafe_code)]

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
mod ops;
mod usage;
mod ws;

pub use manager::{InstanceConfig, InstanceManager, NodeTrace};
pub use ws::EventStream;
pub use zenpie_api::pairing::{PAIRING_SCHEME_PREFIX, PairingUri};
pub use zenpie_x::ws_rpc::WsAuthMode;

use std::future::Future;
use std::marker::PhantomData;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;
use zenpie_api::{
    AddMcpServerRequest, AddPoolKeyRequest, ConfirmRequest, KeySummary, LogFileInfo,
    LogTailResponse, McpOAuthAuthorizeRequest, McpOAuthAuthorizeResponse, McpOAuthFinishRequest,
    McpOAuthFinishResponse, McpOAuthLogoutResponse, McpServerInfo, McpServerTestResult,
    ModelPolicyDto, NetworkConfigDto, NetworkTestRequest, NetworkTestResultDto, NewKeyRequest,
    NewKeyResponse, PluginInfo, PoolStatus, ProviderAuthorizeRequest, ProviderCapabilityInfo,
    ProviderFinishRequest, ProviderModelsResponse, ProviderQuotaEntry, ProviderQuotaResponse,
    ReflectedToolsResponse, RefreshProviderModelsRequest, RefreshProviderQuotaRequest,
    RequestTrace, RouterConfigDto, Status, UpdatePoolKeyRequest, UpdateProviderCustomModelsRequest,
    UpdateProviderModelsSelectionRequest, WebSearchPolicyDto, paths,
};
use zenpie_x::json::{Value, json};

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

pub(crate) fn encode_query(raw: &str) -> String {
    zenpie_x::percent_encode(raw)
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

type BytesFuture<'a> = Pin<Box<dyn Future<Output = Result<Vec<u8>, ClientError>> + Send + 'a>>;

struct DecodeFuture<'a, T>(BytesFuture<'a>, PhantomData<fn() -> T>);

impl<T: DeserializeOwned> Future for DecodeFuture<'_, T> {
    type Output = Result<T, ClientError>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        self.0.as_mut().poll(cx).map(decode_json_bytes)
    }
}

fn decode_json_bytes<T: DeserializeOwned>(
    res: Result<Vec<u8>, ClientError>,
) -> Result<T, ClientError> {
    let bytes = res?;
    zenpie_x::json::from_slice(&bytes).map_err(map_decode_error)
}

#[inline(never)]
fn map_decode_error(err: zenpie_x::json::JsonError) -> ClientError {
    ClientError::Decode(err.to_string())
}

#[derive(Debug, Clone)]
pub struct AdminClient {
    pub base: String,
    pub admin_key: String,
    is_local: bool,
    auth_mode: WsAuthMode,
    ws: Arc<ws::WsMux>,
}

impl AdminClient {
    pub fn new(base: impl Into<String>, admin_key: impl Into<String>) -> Result<Self, ClientError> {
        Ok(Self::from_parts(
            base.into(),
            admin_key.into(),
            false,
            WsAuthMode::Header,
        ))
    }

    pub fn for_remote(base: impl Into<String>, admin_key: impl Into<String>) -> Self {
        Self::from_parts(base.into(), admin_key.into(), true, WsAuthMode::Header)
    }

    pub fn from_pairing_uri(pairing: &PairingUri) -> Self {
        let is_remote =
            zenpie_api::NetworkZone::infer_from_url(&pairing.url) != zenpie_api::NetworkZone::Local;
        Self::from_parts(
            pairing.url.clone(),
            pairing.token.clone(),
            is_remote,
            WsAuthMode::Header,
        )
    }

    pub fn with_auth_mode(self, auth_mode: WsAuthMode) -> Self {
        Self::from_parts(self.base, self.admin_key, !self.is_local, auth_mode)
    }

    pub fn is_local(&self) -> bool {
        self.is_local
    }

    pub fn auth_mode(&self) -> WsAuthMode {
        self.auth_mode
    }

    fn from_parts(
        mut base: String,
        admin_key: String,
        use_proxy: bool,
        auth_mode: WsAuthMode,
    ) -> Self {
        base.truncate(base.trim_end_matches('/').len());
        let ws = Arc::new(ws::WsMux::new(&base, &admin_key, use_proxy, auth_mode));
        Self {
            base,
            admin_key,
            is_local: !use_proxy,
            auth_mode,
            ws,
        }
    }

    pub async fn connect_ws(&self) -> Result<(), ClientError> {
        self.ws.connect().await
    }

    pub fn disconnect_ws(&self) {
        self.ws.disconnect();
    }

    pub async fn events(&self) -> Result<EventStream, ClientError> {
        Ok(EventStream::new(self.ws.subscribe_events().await?))
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    #[inline(never)]
    fn request_bytes<'a>(
        &'a self,
        method: &'static str,
        path: &'a str,
        body: Result<Vec<u8>, ClientError>,
        timeout: Duration,
    ) -> BytesFuture<'a> {
        Box::pin(async move {
            let body = body?;
            self.ws.request(method, path, body, timeout).await
        })
    }

    pub fn get<'a, T: DeserializeOwned>(
        &'a self,
        path: &'a str,
    ) -> impl Future<Output = Result<T, ClientError>> + Send + use<'a, T> {
        DecodeFuture(
            self.request_bytes("GET", path, Ok(Vec::new()), Duration::from_secs(15)),
            PhantomData,
        )
    }

    pub fn post<'a, B: Serialize + ?Sized, T: DeserializeOwned>(
        &'a self,
        path: &'a str,
        body: &B,
    ) -> impl Future<Output = Result<T, ClientError>> + Send + use<'a, B, T> {
        self.post_with_timeout(path, body, Duration::from_secs(60))
    }

    pub fn post_with_timeout<'a, B: Serialize + ?Sized, T: DeserializeOwned>(
        &'a self,
        path: &'a str,
        body: &B,
        timeout: Duration,
    ) -> impl Future<Output = Result<T, ClientError>> + Send + use<'a, B, T> {
        let raw = zenpie_x::json::to_vec(body).map_err(map_decode_error);
        DecodeFuture(self.request_bytes("POST", path, raw, timeout), PhantomData)
    }

    pub fn put<'a, B: Serialize + ?Sized, T: DeserializeOwned>(
        &'a self,
        path: &'a str,
        body: &B,
    ) -> impl Future<Output = Result<T, ClientError>> + Send + use<'a, B, T> {
        let raw = zenpie_x::json::to_vec(body).map_err(map_decode_error);
        DecodeFuture(
            self.request_bytes("PUT", path, raw, Duration::from_secs(60)),
            PhantomData,
        )
    }

    pub fn delete<'a, T: DeserializeOwned>(
        &'a self,
        path: &'a str,
    ) -> impl Future<Output = Result<T, ClientError>> + Send + use<'a, T> {
        DecodeFuture(
            self.request_bytes("DELETE", path, Ok(Vec::new()), Duration::from_secs(60)),
            PhantomData,
        )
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
        keypools => paths::KEYPOOLS => Vec<PoolStatus>,
        provider_capabilities => paths::PROVIDERS => Vec<ProviderCapabilityInfo>,
        router_config => paths::ROUTER => RouterConfigDto,
        web_search_policy => paths::WEB_SEARCH_POLICY => WebSearchPolicyDto,
        provider_models => paths::PROVIDERS_MODELS => ProviderModelsResponse,
        model_policy => paths::MODELS_POLICY => ModelPolicyDto,
        network_config => paths::NETWORK => NetworkConfigDto,
        mcp_servers => paths::MCP_SERVERS => Vec<McpServerInfo>,
        mcp_tools => paths::MCP_TOOLS => ReflectedToolsResponse,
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
            &paths::plugin(&encode_query(id), "confirm"),
            &ConfirmRequest {
                expected_sha256: sha256.into(),
            },
        )
        .await
    }

    pub async fn enable(&self, id: &str) -> Result<Value, ClientError> {
        self.post(&paths::plugin(&encode_query(id), "enable"), &json!({}))
            .await
    }

    pub async fn disable(&self, id: &str) -> Result<Value, ClientError> {
        self.post(&paths::plugin(&encode_query(id), "disable"), &json!({}))
            .await
    }

    pub async fn reload_plugin(&self, id: &str) -> Result<Value, ClientError> {
        self.post(&paths::plugin(&encode_query(id), "reload"), &json!({}))
            .await
    }

    pub async fn plugin_ui_call(
        &self,
        id: &str,
        method: &str,
        args: &Value,
    ) -> Result<Value, ClientError> {
        self.post(
            &paths::plugin_ui(&encode_query(id), &encode_query(method)),
            args,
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
        self.get(&paths::settings(&encode_query(id), &encode_query(module)))
            .await
    }

    pub async fn put_settings(
        &self,
        id: &str,
        module: &str,
        value: &Value,
    ) -> Result<Value, ClientError> {
        self.put(
            &paths::settings(&encode_query(id), &encode_query(module)),
            value,
        )
        .await
    }

    pub async fn granted_hosts(&self, id: &str) -> Result<Vec<String>, ClientError> {
        self.get(&paths::plugin(&encode_query(id), "granted-hosts"))
            .await
    }

    pub async fn put_granted_hosts(
        &self,
        id: &str,
        hosts: &[String],
    ) -> Result<Value, ClientError> {
        self.put(
            &paths::plugin(&encode_query(id), "granted-hosts"),
            &json!({"hosts": hosts}),
        )
        .await
    }

    pub async fn remove_api_key(&self, id: &str) -> Result<Value, ClientError> {
        self.delete(&format!("{}/{}", paths::API_KEYS, encode_query(id)))
            .await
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
        self.delete(&format!("{}/{}", paths::ADMIN_KEYS, encode_query(id)))
            .await
    }

    fn provider_quotas_query_path(force: bool, include_remotes: bool) -> String {
        let mut params = vec!["configured_only=true".to_string()];
        if force {
            params.push("force=true".to_string());
        }
        if include_remotes {
            params.push("include_remotes=true".to_string());
        }
        query_path(paths::PROVIDERS_QUOTA, params)
    }

    pub async fn provider_quotas_configured_with_options(
        &self,
        force: bool,
        include_remotes: bool,
    ) -> Result<ProviderQuotaResponse, ClientError> {
        self.get(&Self::provider_quotas_query_path(force, include_remotes))
            .await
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
        self.post(
            &paths::provider_authorize(&encode_query(plugin), &encode_query(provider)),
            req,
        )
        .await
    }

    pub async fn provider_finish(
        &self,
        plugin: &str,
        provider: &str,
        req: &ProviderFinishRequest,
    ) -> Result<Value, ClientError> {
        self.post(
            &paths::provider_finish(&encode_query(plugin), &encode_query(provider)),
            req,
        )
        .await
    }

    pub async fn add_pool_key(
        &self,
        plugin: &str,
        pool: &str,
        req: &AddPoolKeyRequest,
    ) -> Result<Value, ClientError> {
        self.post(
            &paths::pool_keys(&encode_query(plugin), &encode_query(pool)),
            req,
        )
        .await
    }

    pub async fn update_pool_key(
        &self,
        plugin: &str,
        pool: &str,
        key_id: u64,
        req: &UpdatePoolKeyRequest,
    ) -> Result<Value, ClientError> {
        self.put(
            &paths::pool_key(&encode_query(plugin), &encode_query(pool), key_id),
            req,
        )
        .await
    }

    pub async fn remove_pool_key(
        &self,
        plugin: &str,
        pool: &str,
        key_id: u64,
    ) -> Result<Value, ClientError> {
        self.delete(&paths::pool_key(
            &encode_query(plugin),
            &encode_query(pool),
            key_id,
        ))
        .await
    }

    pub async fn delete_mcp_server(&self, id: &str) -> Result<Value, ClientError> {
        self.delete(&paths::mcp_server(&encode_query(id))).await
    }

    pub async fn test_mcp_server(&self, id: &str) -> Result<McpServerTestResult, ClientError> {
        self.post(&paths::mcp_server_test(&encode_query(id)), &json!({}))
            .await
    }

    pub async fn mcp_oauth_authorize(
        &self,
        id: &str,
        req: &McpOAuthAuthorizeRequest,
    ) -> Result<McpOAuthAuthorizeResponse, ClientError> {
        self.post(&paths::mcp_server_oauth_authorize(&encode_query(id)), req)
            .await
    }

    pub async fn mcp_oauth_finish(
        &self,
        id: &str,
        req: &McpOAuthFinishRequest,
    ) -> Result<McpOAuthFinishResponse, ClientError> {
        self.post(&paths::mcp_server_oauth_finish(&encode_query(id)), req)
            .await
    }

    pub async fn mcp_oauth_logout(&self, id: &str) -> Result<McpOAuthLogoutResponse, ClientError> {
        self.post(
            &paths::mcp_server_oauth_logout(&encode_query(id)),
            &json!({}),
        )
        .await
    }

    pub async fn set_pool_strategy(
        &self,
        plugin: &str,
        pool: &str,
        strategy: &str,
    ) -> Result<Value, ClientError> {
        self.put(
            &paths::pool_strategy(&encode_query(plugin), &encode_query(pool)),
            &json!({"strategy": strategy}),
        )
        .await
    }

    pub async fn remove_plugin(&self, id: &str) -> Result<Value, ClientError> {
        self.delete(&paths::plugin_root(&encode_query(id))).await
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
