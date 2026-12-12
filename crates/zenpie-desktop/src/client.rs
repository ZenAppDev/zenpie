//! 管理 API 的纯 Rust `reqwest` 客户端（桌面端与 e2e 共用）。
//!
//! 依赖 `zenpie-api` 契约，并统一复用 `zenpie_x::tls::client_config` 注入纯 Rust `rustls-graviola` provider（ADR-0012）。

mod discovery_sync;
pub mod manager;
mod sse;
#[cfg(test)]
mod tests;

pub use manager::{
    DiscoveredPeerHint, InstanceConfig, InstanceManager, InstanceSnapshot, NodeAccessMode,
    NodeTrace,
};
pub use sse::EventStream;

use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use thiserror::Error;
use zenpie_api::{
    ADMIN_HEADER, AddMcpServerRequest, AddPoolKeyRequest, ApiError, ConfirmRequest,
    InferenceModelItem, KeySummary, LogEntry, LogFileInfo, LogTailResponse, McpServerInfo,
    McpServerTestResult, ModelPolicyDto, NetworkConfigDto, NetworkTestRequest,
    NetworkTestResultDto, NewKeyRequest, NewKeyResponse, PluginInfo, PluginUiDescribe, PoolStatus,
    ProviderAuthorizeRequest, ProviderCapabilityInfo, ProviderDescriptorInfo,
    ProviderFinishRequest, ProviderModelsResponse, ProviderQuotaResponse, ReflectedToolsResponse,
    RefreshProviderModelsRequest, RequestTrace, RouterConfigDto, Status, UpdateMcpServerRequest,
    UpdatePoolKeyRequest, UpdateProviderModelsSelectionRequest, WebSearchPolicyDto, paths,
};
pub use zenpie_api::{AffinityStats, RouteDecisionTrace, RouterGroupStatus, RouterStatus};

/// 浏览器扩展压缩包下载体积上限（16 MiB），避免异常或恶意响应耗尽桌面端内存。
pub const MAX_BROWSER_EXTENSION_ZIP_BYTES: usize = 16 * 1024 * 1024;

/// 非 2xx 错误响应体读取上限（64 KiB），防止大体积错误页撑爆内存同时保留结构化 `ApiError`。
const MAX_ERROR_BODY_BYTES: usize = 64 * 1024;

/// 客户端错误。
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ClientError {
    /// 网络 / TLS。
    #[error("请求失败：{0}")]
    Http(String),
    /// 服务端返回错误。
    #[error("[{status}] {code}: {message}")]
    Api {
        /// HTTP 状态。
        status: u16,
        /// 错误码。
        code: String,
        /// 说明。
        message: String,
    },
    /// 响应格式错误。
    #[error("响应格式错误：{0}")]
    Decode(String),
    /// 请求参数或目标路径被客户端安全策略拒绝。
    #[error("请求被拒绝：{0}")]
    InvalidRequest(String),
}

fn json_body<B: Serialize + ?Sized>(
    req: reqwest::RequestBuilder,
    body: &B,
) -> Result<reqwest::RequestBuilder, ClientError> {
    let bytes = serde_json::to_vec(body).map_err(|e| ClientError::Decode(e.to_string()))?;
    Ok(req.header("content-type", "application/json").body(bytes))
}

/// 查询参数百分号编码（只保留 RFC 3986 非保留字符）。
pub(crate) fn encode_query(raw: &str) -> String {
    zenpie_x::percent_encode(raw)
}

pub(crate) fn http_err(e: &reqwest::Error) -> ClientError {
    ClientError::Http(e.to_string())
}

fn build_http_inner(
    timeout: Option<Duration>,
    follow_redirects: bool,
) -> Result<reqwest::Client, ClientError> {
    let tls = zenpie_x::tls::client_config(true, &[], false)
        .map_err(|e| ClientError::Http(e.to_string()))?;
    let mut b = reqwest::Client::builder()
        .use_preconfigured_tls(tls)
        .no_proxy()
        .connect_timeout(Duration::from_secs(5));
    if !follow_redirects {
        b = b.redirect(reqwest::redirect::Policy::none());
    }
    if let Some(t) = timeout {
        b = b.timeout(t);
    }
    b.build().map_err(|e| http_err(&e))
}

pub(crate) fn build_http(timeout: Option<Duration>) -> Result<reqwest::Client, ClientError> {
    build_http_inner(timeout, true)
}

fn api_error_from_bytes(status: reqwest::StatusCode, bytes: &[u8]) -> ClientError {
    let e: ApiError = serde_json::from_slice(bytes).unwrap_or_else(|_| {
        let raw = String::from_utf8_lossy(bytes).trim().to_string();
        let message = if raw.is_empty() {
            status
                .canonical_reason()
                .unwrap_or("unexpected status")
                .to_string()
        } else {
            raw
        };
        ApiError {
            code: "http_error".into(),
            message,
        }
    });
    ClientError::Api {
        status: status.as_u16(),
        code: e.code,
        message: e.message,
    }
}

/// 管理面客户端。
#[derive(Debug, Clone)]
pub struct AdminClient {
    pub(crate) base: String,
    pub(crate) admin_key: String,
    pub(crate) http: reqwest::Client,
}

impl AdminClient {
    /// `base` 形如 `http://127.0.0.1:3626`。
    pub fn new(base: impl Into<String>, admin_key: impl Into<String>) -> Result<Self, ClientError> {
        Ok(Self {
            base: base.into().trim_end_matches('/').to_string(),
            admin_key: admin_key.into(),
            http: build_http(None)?,
        })
    }

    /// 管理面基础地址。
    pub fn base(&self) -> &str {
        &self.base
    }

    async fn send<T: DeserializeOwned>(
        &self,
        req: reqwest::RequestBuilder,
    ) -> Result<T, ClientError> {
        let resp = req
            .header(ADMIN_HEADER, &self.admin_key)
            .timeout(Duration::from_secs(60))
            .send()
            .await
            .map_err(|e| http_err(&e))?;
        let status = resp.status();
        let bytes = resp.bytes().await.map_err(|e| http_err(&e))?;
        if status.as_u16() >= 400 {
            return Err(api_error_from_bytes(status, &bytes));
        }
        serde_json::from_slice(&bytes).map_err(|e| ClientError::Decode(e.to_string()))
    }

    /// GET。
    pub async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, ClientError> {
        self.send(self.http.get(format!("{}{path}", self.base)))
            .await
    }

    /// POST JSON。
    pub async fn post<B: Serialize + ?Sized, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T, ClientError> {
        self.send(json_body(
            self.http.post(format!("{}{path}", self.base)),
            body,
        )?)
        .await
    }

    /// PUT JSON。
    pub async fn put<B: Serialize + ?Sized, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T, ClientError> {
        self.send(json_body(
            self.http.put(format!("{}{path}", self.base)),
            body,
        )?)
        .await
    }

    /// DELETE。
    pub async fn delete<T: DeserializeOwned>(&self, path: &str) -> Result<T, ClientError> {
        self.send(self.http.delete(format!("{}{path}", self.base)))
            .await
    }

    /// 健康检查（无需鉴权）。
    pub async fn healthz(&self) -> Result<bool, ClientError> {
        let resp = self
            .http
            .get(format!("{}{}", self.base, paths::HEALTHZ))
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .map_err(|e| http_err(&e))?;
        Ok(resp.status().is_success())
    }

    /// 搜索多源 MCP 黄页（委托给活跃 `Slot::Mcp` 插件）。
    pub async fn mcp_registry_search(
        &self,
        request: &zenpie_api::mcp_registry::Search,
    ) -> Result<zenpie_api::mcp_registry::SearchPage, ClientError> {
        self.post(paths::MCP_REGISTRY_SEARCH, request).await
    }

    /// 审阅明确版本的远程 MCP 服务。
    pub async fn mcp_registry_preview(
        &self,
        request: &zenpie_api::mcp_registry::PreviewRequest,
    ) -> Result<zenpie_api::mcp_registry::Preview, ClientError> {
        self.post(paths::MCP_REGISTRY_PREVIEW, request).await
    }

    /// 确认授权与添加，并探活新服务。
    pub async fn mcp_registry_confirm(
        &self,
        request: &zenpie_api::mcp_registry::Confirm,
    ) -> Result<zenpie_api::mcp_registry::Added, ClientError> {
        self.post(paths::MCP_REGISTRY_CONFIRM, request).await
    }

    /// 状态。
    pub async fn status(&self) -> Result<Status, ClientError> {
        self.get(paths::STATUS).await
    }

    /// 插件列表。
    pub async fn plugins(&self) -> Result<Vec<PluginInfo>, ClientError> {
        self.get(paths::PLUGINS).await
    }

    /// 确认插件。
    pub async fn confirm(&self, id: &str, sha256: &str) -> Result<Value, ClientError> {
        self.post(
            &paths::plugin(id, "confirm"),
            &ConfirmRequest {
                expected_sha256: sha256.into(),
            },
        )
        .await
    }

    /// 启用插件。
    pub async fn enable(&self, id: &str) -> Result<Value, ClientError> {
        self.post(&paths::plugin(id, "enable"), &json!({})).await
    }

    /// 停用插件。
    pub async fn disable(&self, id: &str) -> Result<Value, ClientError> {
        self.post(&paths::plugin(id, "disable"), &json!({})).await
    }

    /// 热重载插件实例。
    pub async fn reload_plugin(&self, id: &str) -> Result<Value, ClientError> {
        self.post(&paths::plugin(id, "reload"), &json!({})).await
    }

    /// Invoke a plugin's declarative UI method (`POST /api/v1/plugins/{id}/ui/{method}`):
    /// `describe`, `render-view`, or `invoke-action`.
    pub async fn plugin_ui_call(
        &self,
        id: &str,
        method: &str,
        args: &Value,
    ) -> Result<Value, ClientError> {
        self.post(&paths::plugin_ui(id, method), args).await
    }

    /// Fetch a plugin's declarative UI / `ConfigSchema` / `ActionSpec` description (`ui-decl#describe`).
    pub async fn plugin_ui_describe(
        &self,
        id: &str,
        module: &str,
    ) -> Result<PluginUiDescribe, ClientError> {
        let raw = self
            .plugin_ui_call(id, "describe", &json!({ "module": module }))
            .await?;
        serde_json::from_value(raw).map_err(|e| ClientError::Decode(e.to_string()))
    }

    /// Fetch a plugin's live status or declarative view (`ui-decl#render-view`).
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

    /// Execute a declared plugin action (`ui-decl#invoke-action`).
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

    /// 读插件模块设置。
    pub async fn settings(&self, id: &str, module: &str) -> Result<Value, ClientError> {
        self.get(&paths::settings(id, module)).await
    }

    /// 写插件模块设置。
    pub async fn put_settings(
        &self,
        id: &str,
        module: &str,
        value: &Value,
    ) -> Result<Value, ClientError> {
        self.put(&paths::settings(id, module), value).await
    }

    /// 读插件运行期授权主机列表。
    pub async fn granted_hosts(&self, id: &str) -> Result<Vec<String>, ClientError> {
        self.get(&paths::plugin(id, "granted-hosts")).await
    }

    /// 写插件运行期授权主机列表（自建供应商 / 搜索源 / MCP 服务域名白名单）。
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

    /// 签发推理面 API Key。
    pub async fn add_api_key(&self, req: &NewKeyRequest) -> Result<NewKeyResponse, ClientError> {
        self.post(paths::API_KEYS, req).await
    }

    /// 推理面 API Key 列表。
    pub async fn api_keys(&self) -> Result<Vec<KeySummary>, ClientError> {
        self.get(paths::API_KEYS).await
    }

    /// 吊销指定推理面 API Key。
    pub async fn remove_api_key(&self, id: &str) -> Result<Value, ClientError> {
        self.delete(&format!("{}/{id}", paths::API_KEYS)).await
    }

    /// 用推理面 API Key 查询本机网关 `/v1/models` 富模型元数据（含供应商归属、思考强度与裁剪后上下文上限）。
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
            let e: ApiError = serde_json::from_slice(&bytes).unwrap_or(ApiError {
                code: "http_error".into(),
                message: String::from_utf8_lossy(&bytes).into_owned(),
            });
            return Err(ClientError::Api {
                status,
                code: e.code,
                message: e.message,
            });
        }
        let payload: Value =
            serde_json::from_slice(&bytes).map_err(|e| ClientError::Decode(e.to_string()))?;
        let mut seen = std::collections::BTreeSet::new();
        let mut out = Vec::new();
        for item in payload
            .get("data")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Ok(mut parsed) = serde_json::from_value::<InferenceModelItem>(item.clone()) else {
                continue;
            };
            let trimmed = parsed.id.trim();
            if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
                parsed.id = trimmed.to_string();
                out.push(parsed);
            }
        }
        Ok(out)
    }

    /// 管理 Key 列表。
    pub async fn admin_keys(&self) -> Result<Vec<KeySummary>, ClientError> {
        self.get(paths::ADMIN_KEYS).await
    }

    /// 签发管理 Key。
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

    /// 吊销指定管理 Key（网关禁止删除最后一把管理 Key）。
    pub async fn remove_admin_key(&self, id: &str) -> Result<Value, ClientError> {
        self.delete(&format!("{}/{id}", paths::ADMIN_KEYS)).await
    }

    /// KeyPool 概览。
    pub async fn keypools(&self) -> Result<Vec<PoolStatus>, ClientError> {
        self.get(paths::KEYPOOLS).await
    }

    /// 列出全部活跃模型供应商插件声明的供应商（不触发上游配额查询）。
    pub async fn providers(&self) -> Result<Vec<ProviderDescriptorInfo>, ClientError> {
        self.get(paths::PROVIDERS).await
    }

    /// List active providers with extended capability hints (`protocols`, `supports_custom_instances`,
    /// `default_base_url`) from `GET /api/v1/providers`.
    pub async fn provider_capabilities(&self) -> Result<Vec<ProviderCapabilityInfo>, ClientError> {
        self.get(paths::PROVIDERS).await
    }

    /// Read the built-in Router configuration (`GET /api/v1/router`).
    pub async fn router_config(&self) -> Result<RouterConfigDto, ClientError> {
        self.get(paths::ROUTER).await
    }

    /// Replace the built-in Router configuration (`PUT /api/v1/router`).
    pub async fn put_router_config(&self, cfg: &RouterConfigDto) -> Result<Value, ClientError> {
        self.put(paths::ROUTER, cfg).await
    }

    /// 读取全局及按供应商的推理期联网搜索策略（`GET /api/v1/web-search/policy`）。
    pub async fn web_search_policy(&self) -> Result<WebSearchPolicyDto, ClientError> {
        self.get(paths::WEB_SEARCH_POLICY).await
    }

    /// 更新全局及按供应商的推理期联网搜索策略（`PUT /api/v1/web-search/policy`）。
    pub async fn put_web_search_policy(
        &self,
        policy: &WebSearchPolicyDto,
    ) -> Result<WebSearchPolicyDto, ClientError> {
        self.put(paths::WEB_SEARCH_POLICY, policy).await
    }

    /// 全部活跃供应商的配额与余额聚合快照（`GET /api/v1/providers/quota`，按需触发）。
    pub async fn provider_quotas(&self) -> Result<ProviderQuotaResponse, ClientError> {
        self.get(paths::PROVIDERS_QUOTA).await
    }

    /// 仅查询已配置 KeyPool 的活跃供应商配额与余额（默认命中后端 60 秒缓存）。
    pub async fn provider_quotas_configured(&self) -> Result<ProviderQuotaResponse, ClientError> {
        self.provider_quotas_configured_with_force(false).await
    }

    /// 仅查询已配置 KeyPool 的活跃供应商配额与余额；`force = true` 时绕过后端 60 秒缓存强制直查上游。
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

    /// 零阻塞读取网关已缓存的供应商模型目录快照（`GET /api/v1/providers/models`）。
    pub async fn provider_models(&self) -> Result<ProviderModelsResponse, ClientError> {
        self.get(paths::PROVIDERS_MODELS).await
    }

    /// 手动强制刷新供应商模型目录（`POST /api/v1/providers/models/refresh`，绕过 Fresh TTL）。
    pub async fn refresh_provider_models(
        &self,
        req: &RefreshProviderModelsRequest,
    ) -> Result<ProviderModelsResponse, ClientError> {
        self.post(paths::PROVIDERS_MODELS_REFRESH, req).await
    }

    /// 更新单个供应商的模型启用/停用选择（`PUT /api/v1/providers/models/selection`）。
    pub async fn put_provider_models_selection(
        &self,
        req: &UpdateProviderModelsSelectionRequest,
    ) -> Result<ProviderModelsResponse, ClientError> {
        self.put(paths::PROVIDERS_MODELS_SELECTION, req).await
    }

    /// 读取全局与按 Agent 的模型策略（`GET /api/v1/models/policy`）。
    pub async fn model_policy(&self) -> Result<ModelPolicyDto, ClientError> {
        self.get(paths::MODELS_POLICY).await
    }

    /// 更新全局与按 Agent 的模型策略（`PUT /api/v1/models/policy`）。
    pub async fn put_model_policy(
        &self,
        policy: &ModelPolicyDto,
    ) -> Result<ModelPolicyDto, ClientError> {
        self.put(paths::MODELS_POLICY, policy).await
    }

    /// 读取本机网络与代理配置（`GET /api/v1/network`）。
    pub async fn network_config(&self) -> Result<NetworkConfigDto, ClientError> {
        self.get(paths::NETWORK).await
    }

    /// 更新本机网络与代理配置并热重载网关客户端（`PUT /api/v1/network`）。
    pub async fn put_network_config(
        &self,
        cfg: &NetworkConfigDto,
    ) -> Result<NetworkConfigDto, ClientError> {
        self.put(paths::NETWORK, cfg).await
    }

    /// 测试本机网络/代理连通性（`POST /api/v1/network/test`）。
    pub async fn test_network_proxy(
        &self,
        req: &NetworkTestRequest,
    ) -> Result<NetworkTestResultDto, ClientError> {
        self.post(paths::NETWORK_TEST, req).await
    }

    /// 订阅/OAuth 供应商登录第一步（返回验证地址、设备码或引导说明）。
    pub async fn provider_authorize(
        &self,
        plugin: &str,
        provider: &str,
        req: &ProviderAuthorizeRequest,
    ) -> Result<Value, ClientError> {
        self.post(&paths::provider_authorize(plugin, provider), req)
            .await
    }

    /// 订阅/OAuth 供应商登录第二步（轮询或提交回填码换取凭据并加密写入 KeyPool）。
    pub async fn provider_finish(
        &self,
        plugin: &str,
        provider: &str,
        req: &ProviderFinishRequest,
    ) -> Result<Value, ClientError> {
        self.post(&paths::provider_finish(plugin, provider), req)
            .await
    }

    /// 往 KeyPool 加 Key。
    pub async fn add_pool_key(
        &self,
        plugin: &str,
        pool: &str,
        req: &AddPoolKeyRequest,
    ) -> Result<Value, ClientError> {
        self.post(&paths::pool_keys(plugin, pool), req).await
    }

    /// 原地更新 KeyPool 中的一把 Key（改备注/权重/优先级或轮换凭据明文）。
    pub async fn update_pool_key(
        &self,
        plugin: &str,
        pool: &str,
        key_id: u64,
        req: &UpdatePoolKeyRequest,
    ) -> Result<Value, ClientError> {
        self.put(&paths::pool_key(plugin, pool, key_id), req).await
    }

    /// 从 KeyPool 删除一把 Key。
    pub async fn remove_pool_key(
        &self,
        plugin: &str,
        pool: &str,
        key_id: u64,
    ) -> Result<Value, ClientError> {
        self.delete(&paths::pool_key(plugin, pool, key_id)).await
    }

    /// 列出已接入的远程 MCP 服务及其脱敏鉴权头配置。
    pub async fn mcp_servers(&self) -> Result<Vec<McpServerInfo>, ClientError> {
        self.get(paths::MCP_SERVERS).await
    }

    /// 列出全部活跃 `Slot::Tools` 插件动态反射出的 MCP 工具元数据（`GET /api/v1/mcp/tools`）。
    pub async fn mcp_tools(&self) -> Result<ReflectedToolsResponse, ClientError> {
        self.get(paths::MCP_TOOLS).await
    }

    /// 手动添加远程 MCP 服务（凭据经宿主加密写入 KeyPool，主机自动加入授权白名单）。
    pub async fn add_mcp_server(
        &self,
        req: &AddMcpServerRequest,
    ) -> Result<McpServerInfo, ClientError> {
        self.post(paths::MCP_SERVERS, req).await
    }

    /// 修改已接入远程 MCP 服务的名称、端点或鉴权头配置。
    pub async fn update_mcp_server(
        &self,
        id: &str,
        req: &UpdateMcpServerRequest,
    ) -> Result<McpServerInfo, ClientError> {
        self.put(&paths::mcp_server(id), req).await
    }

    /// 删除远程 MCP 服务（同步清理能力分配与独占 KeyPool）。
    pub async fn delete_mcp_server(&self, id: &str) -> Result<Value, ClientError> {
        self.delete(&paths::mcp_server(id)).await
    }

    /// 测试已接入远程 MCP 服务的连通性与可用工具数。
    pub async fn test_mcp_server(&self, id: &str) -> Result<McpServerTestResult, ClientError> {
        self.post(&paths::mcp_server_test(id), &json!({})).await
    }

    /// 修改 KeyPool 负载均衡策略（`random` / `round_robin` / `failover`）。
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

    /// 彻底卸载网关插件。
    pub async fn remove_plugin(&self, id: &str) -> Result<Value, ClientError> {
        self.delete(&paths::plugin_root(id)).await
    }

    /// 最近的网关与插件日志（已打码）。
    pub async fn logs(&self) -> Result<Vec<LogEntry>, ClientError> {
        self.get(paths::LOGS).await
    }

    /// 列出 `~/.zenpie/logs/` 下的持久化诊断与审计日志文件（`GET /api/v1/logs/files`）。
    pub async fn log_files(&self) -> Result<Vec<LogFileInfo>, ClientError> {
        self.get(paths::LOGS_FILES).await
    }

    /// 读取单个日志文件的最后 `lines` 行（`GET /api/v1/logs/tail`）。
    pub async fn log_tail(&self, file: &str, lines: usize) -> Result<LogTailResponse, ClientError> {
        let path = format!(
            "{}?file={}&lines={lines}",
            paths::LOGS_TAIL,
            encode_query(file)
        );
        self.get(&path).await
    }

    /// 本节点的请求追踪记录（最新在前）；给定 `request_id` 时只返回该 ID 的记录（08 规范 §6.2）。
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

    /// 带管理面鉴权头下载浏览器扩展 Zip 字节流。
    ///
    /// 严格仅允许 [`paths::BROWSER_EXTENSION_ZIP`]，禁用重定向，非 2xx 复用 [`ApiError`]，
    /// 并限制响应大小不超过 [`MAX_BROWSER_EXTENSION_ZIP_BYTES`]。
    pub async fn download_browser_extension_zip(&self, path: &str) -> Result<Vec<u8>, ClientError> {
        self.download_browser_extension_zip_with_limit(path, MAX_BROWSER_EXTENSION_ZIP_BYTES)
            .await
    }

    async fn download_browser_extension_zip_with_limit(
        &self,
        path: &str,
        max_bytes: usize,
    ) -> Result<Vec<u8>, ClientError> {
        if path != paths::BROWSER_EXTENSION_ZIP {
            return Err(ClientError::InvalidRequest(format!(
                "不允许的下载路径 `{path}`（仅允许 `{}`）",
                paths::BROWSER_EXTENSION_ZIP
            )));
        }
        let url = format!("{}{}", self.base, paths::BROWSER_EXTENSION_ZIP);
        let mut resp = build_http_inner(Some(Duration::from_secs(60)), false)?
            .get(url)
            .header(ADMIN_HEADER, &self.admin_key)
            .header("accept", "application/zip, application/octet-stream")
            .send()
            .await
            .map_err(|e| http_err(&e))?;

        let status = resp.status();
        if !status.is_success() {
            let mut err_buf = Vec::new();
            while let Some(chunk) = resp.chunk().await.map_err(|e| http_err(&e))? {
                let remaining = MAX_ERROR_BODY_BYTES.saturating_sub(err_buf.len());
                if remaining == 0 {
                    break;
                }
                let take = chunk.len().min(remaining);
                err_buf.extend_from_slice(&chunk[..take]);
                if err_buf.len() >= MAX_ERROR_BODY_BYTES {
                    break;
                }
            }
            return Err(api_error_from_bytes(status, &err_buf));
        }

        if let Some(len) = resp.content_length()
            && len > max_bytes as u64
        {
            return Err(ClientError::Decode(format!(
                "浏览器扩展压缩包体积超出上限（{len} 字节 > {max_bytes} 字节）"
            )));
        }

        let initial_cap = resp
            .content_length()
            .and_then(|n| usize::try_from(n).ok())
            .map_or(0, |n| n.min(max_bytes).min(256 * 1024));
        let mut buf = Vec::with_capacity(initial_cap);
        while let Some(chunk) = resp.chunk().await.map_err(|e| http_err(&e))? {
            if buf.len().saturating_add(chunk.len()) > max_bytes {
                return Err(ClientError::Decode(format!(
                    "浏览器扩展压缩包体积超出上限（最大 {max_bytes} 字节）"
                )));
            }
            buf.extend_from_slice(&chunk);
        }
        if buf.is_empty() {
            return Err(ClientError::Decode("浏览器扩展压缩包响应为空".into()));
        }
        Ok(buf)
    }
}
