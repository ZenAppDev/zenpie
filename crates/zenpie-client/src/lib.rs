//! 管理 API 的纯 Rust `reqwest` 客户端（桌面端与 e2e 共用）。
//!
//! 只依赖 `zenpie-api` 契约；远端 HTTPS 同样注入纯 Rust `rustls-graviola` provider（ADR-0004）。

#![forbid(unsafe_code)]

pub mod manager;

pub use manager::{
    DiscoveredPeerHint, InstanceConfig, InstanceManager, InstanceSnapshot, NodeAccessMode,
    NodeTrace,
};

use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use thiserror::Error;
use zenpie_api::{
    ADMIN_HEADER, AddMcpServerRequest, AddPeerRequest, AddPoolKeyRequest, ApiError,
    ApplyUpdateResult, CacheMode, ClearCacheResult, ConfirmRequest, DiscoverResponse, Event,
    InferenceModelItem, KeySummary, LogEntry, LogFileInfo, LogTailResponse, McpConfigDto,
    McpServerInfo, McpServerTestResult, ModelPolicyDto, NetworkConfigDto, NetworkTestRequest,
    NetworkTestResultDto, NewKeyRequest, NewKeyResponse, ObserverFlushResult, PeerInfo,
    PipelineConfig, PipelineStatus, PluginCatalogResponse, PluginInfo, PluginSyncRequest,
    PluginSyncResponse, PluginUiDescribe, PluginUpdateDiff, PluginUpdateStatus, PoolStatus,
    ProtocolConfig, ProtocolStatus, ProviderAuthorizeRequest, ProviderCapabilityInfo,
    ProviderDescriptorInfo, ProviderFinishRequest, ProviderModelsResponse, ProviderQuotaResponse,
    RefreshProviderModelsRequest, RequestTrace, RollbackResult, RouterConfigDto, SearchConfigDto,
    SkillsConfigDto, SourceInfo, SourcesList, Status, StorageStats, SyncConfigDto,
    SyncConfigUpdateResponse, SyncGatewaySnapshot, SyncImportResult, SyncPullRequest,
    SyncPullResult, SyncPushRequest, SyncPushResult, SyncResolutionChoice, SyncResolveRequest,
    SyncStatus, UpdateMcpConfigRequest, UpdateMcpServerRequest, UpdatePeerRequest,
    UpdatePoolKeyRequest, UpdateProviderModelsSelectionRequest, ZoneProfile, paths,
};
pub use zenpie_api::{AffinityStats, RouteDecisionTrace, RouterGroupStatus, RouterStatus};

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
}

fn json_body<B: Serialize + ?Sized>(
    req: reqwest::RequestBuilder,
    body: &B,
) -> Result<reqwest::RequestBuilder, ClientError> {
    let bytes = serde_json::to_vec(body).map_err(|e| ClientError::Decode(e.to_string()))?;
    Ok(req.header("content-type", "application/json").body(bytes))
}

/// 查询参数百分号编码（只保留 RFC 3986 非保留字符）。
fn encode_query(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn http_err(e: &reqwest::Error) -> ClientError {
    ClientError::Http(e.to_string())
}

/// 管理面客户端。
#[derive(Debug, Clone)]
pub struct AdminClient {
    base: String,
    admin_key: String,
    http: reqwest::Client,
}

fn build_http(timeout: Option<Duration>) -> Result<reqwest::Client, ClientError> {
    let provider = Arc::new(rustls_graviola::default_provider());
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| ClientError::Http(e.to_string()))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let mut b = reqwest::Client::builder()
        .use_preconfigured_tls(tls)
        .no_proxy()
        .connect_timeout(Duration::from_secs(5));
    if let Some(t) = timeout {
        b = b.timeout(t);
    }
    b.build().map_err(|e| http_err(&e))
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

    /// 搜索 Official MCP Registry 或只读取网关缓存。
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

    /// 用推理面 API Key 查询本机网关当前可路由的模型列表（`GET {inference_base}/v1/models`，直连不走代理）。
    pub async fn inference_models(
        &self,
        inference_base: &str,
        api_key: &str,
    ) -> Result<Vec<String>, ClientError> {
        let items = self
            .inference_models_detailed(inference_base, api_key)
            .await?;
        Ok(items.into_iter().map(|m| m.id).collect())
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

    /// Read the built-in MCP Hub overview (`GET /api/v1/mcp/config`).
    pub async fn mcp_config(&self) -> Result<McpConfigDto, ClientError> {
        self.get(paths::MCP_CONFIG).await
    }

    /// Update built-in MCP assignments and/or search sources (`PUT /api/v1/mcp/config`).
    pub async fn put_mcp_config(&self, req: &UpdateMcpConfigRequest) -> Result<Value, ClientError> {
        self.put(paths::MCP_CONFIG, req).await
    }

    /// Read the built-in WebSearch/Fetch source configuration (`GET /api/v1/mcp/search`).
    pub async fn mcp_search(&self) -> Result<SearchConfigDto, ClientError> {
        self.get(paths::MCP_SEARCH).await
    }

    /// Update the built-in WebSearch/Fetch source configuration (`PUT /api/v1/mcp/search`).
    pub async fn put_mcp_search(&self, cfg: &SearchConfigDto) -> Result<Value, ClientError> {
        self.put(paths::MCP_SEARCH, cfg).await
    }

    /// Read the built-in Skills Hub configuration (`GET /api/v1/skills/config`).
    pub async fn skills_config(&self) -> Result<SkillsConfigDto, ClientError> {
        self.get(paths::SKILLS_CONFIG).await
    }

    /// Update the built-in Skills Hub configuration (`PUT /api/v1/skills/config`).
    pub async fn put_skills_config(&self, cfg: &SkillsConfigDto) -> Result<Value, ClientError> {
        self.put(paths::SKILLS_CONFIG, cfg).await
    }

    /// 全部活跃供应商的配额与余额聚合快照（`GET /api/v1/providers/quota`，按需触发）。
    pub async fn provider_quotas(&self) -> Result<ProviderQuotaResponse, ClientError> {
        self.get(paths::PROVIDERS_QUOTA).await
    }

    /// 仅查询已配置 KeyPool 的活跃供应商配额与余额（自适应过滤未绑定供应商/区域）。
    pub async fn provider_quotas_configured(&self) -> Result<ProviderQuotaResponse, ClientError> {
        self.get(&format!("{}?configured_only=true", paths::PROVIDERS_QUOTA))
            .await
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

    /// 查询当前独占路由插件的动态决策窗口、熔断器与会话亲和统计。
    pub async fn router_status(&self) -> Result<RouterStatus, ClientError> {
        self.get(paths::ROUTER_STATUS).await
    }

    /// 列出安全域 Profile。
    pub async fn zone_profiles(&self) -> Result<Vec<ZoneProfile>, ClientError> {
        self.get(paths::ZONE_PROFILES).await
    }

    /// 新建安全域 Profile。
    pub async fn add_zone_profile(
        &self,
        profile: &ZoneProfile,
    ) -> Result<ZoneProfile, ClientError> {
        self.post(paths::ZONE_PROFILES, profile).await
    }

    /// 修改安全域 Profile（绑定它的全部 API Key 立即按新规则收窄）。
    pub async fn update_zone_profile(
        &self,
        profile: &ZoneProfile,
    ) -> Result<ZoneProfile, ClientError> {
        self.put(&paths::zone_profile(&profile.id), profile).await
    }

    /// 删除安全域 Profile（仍被 API Key 绑定时网关拒绝）。
    pub async fn remove_zone_profile(&self, id: &str) -> Result<Value, ClientError> {
        self.delete(&paths::zone_profile(id)).await
    }

    /// 读取中间件与观察者执行管线配置及运行态（12 规范 §5.2）。
    pub async fn pipeline(&self) -> Result<PipelineStatus, ClientError> {
        self.get(paths::PIPELINE).await
    }

    /// 原子更新中间件编排与观察者订阅配置（12 规范 §5.2）。
    pub async fn put_pipeline(&self, cfg: &PipelineConfig) -> Result<PipelineStatus, ClientError> {
        self.put(paths::PIPELINE, cfg).await
    }

    /// 读取独占 `protocol` 协议转换槽位配置与运行态（14 规范 §7.2）。
    pub async fn protocol(&self) -> Result<ProtocolStatus, ClientError> {
        self.get(paths::PROTOCOL).await
    }

    /// 原子更新协议转换配置（`lossy_mode` / `expose_warning_header` / `max_instances`，14 规范 §7.2）。
    pub async fn put_protocol(&self, cfg: &ProtocolConfig) -> Result<ProtocolStatus, ClientError> {
        self.put(paths::PROTOCOL, cfg).await
    }

    /// 手动触发指定观察者的 `flush()`（12 规范 §5.2）。
    pub async fn flush_observer(&self, id: &str) -> Result<ObserverFlushResult, ClientError> {
        self.post(&paths::observer_flush(id), &json!({})).await
    }

    /// 请求网关排空退出。
    pub async fn shutdown(&self) -> Result<Value, ClientError> {
        self.post(paths::SHUTDOWN, &json!({})).await
    }

    /// 订阅源清单。
    pub async fn sources(&self) -> Result<SourcesList, ClientError> {
        self.get(paths::SOURCES).await
    }

    /// 添加订阅源。
    pub async fn add_source(
        &self,
        id: &str,
        repository: &str,
        index_url: Option<&str>,
    ) -> Result<SourceInfo, ClientError> {
        self.post(
            paths::SOURCES,
            &json!({"id": id, "repository": repository, "index_url": index_url}),
        )
        .await
    }

    /// 删除订阅源。
    pub async fn remove_source(&self, id: &str) -> Result<Value, ClientError> {
        self.delete(&format!("{}/{id}", paths::SOURCES)).await
    }

    /// 纯本地只读索引目录（零外网请求，11 规范 §4.3）。
    pub async fn plugin_catalog(
        &self,
        source: Option<&str>,
        mark_seen: bool,
    ) -> Result<PluginCatalogResponse, ClientError> {
        let mut qs = Vec::new();
        if let Some(src) = source {
            qs.push(format!("source={}", encode_query(src)));
        }
        if mark_seen {
            qs.push("mark_seen=true".into());
        }
        let path = if qs.is_empty() {
            paths::PLUGIN_CATALOG.to_string()
        } else {
            format!("{}?{}", paths::PLUGIN_CATALOG, qs.join("&"))
        };
        self.get(&path).await
    }

    /// 纯本地只读更新比对（基于本地缓存索引，零外网请求，11 规范 §4.3）。
    pub async fn plugin_updates(&self) -> Result<Vec<PluginUpdateStatus>, ClientError> {
        self.get(paths::PLUGIN_UPDATES).await
    }

    /// 显式异步同步插件索引（Fresh TTL + Single-Flight + ETag，11 规范 §4.3）。
    pub async fn sync_plugins(
        &self,
        req: &PluginSyncRequest,
    ) -> Result<PluginSyncResponse, ClientError> {
        self.post(paths::PLUGIN_SYNC, req).await
    }

    /// 刷新索引自发现目录（绝不自动安装）。
    pub async fn discover(
        &self,
        source: Option<&str>,
        mark_seen: bool,
    ) -> Result<DiscoverResponse, ClientError> {
        self.post(
            paths::DISCOVER,
            &json!({"source": source, "mark_seen": mark_seen}),
        )
        .await
    }

    /// 按指定缓存模式读取或刷新索引自发现目录（11 规范 §4.3）。
    pub async fn discover_with_mode(
        &self,
        source: Option<&str>,
        mark_seen: bool,
        cache_mode: CacheMode,
    ) -> Result<DiscoverResponse, ClientError> {
        self.post(
            paths::DISCOVER,
            &json!({"source": source, "mark_seen": mark_seen, "cache_mode": cache_mode}),
        )
        .await
    }

    /// 检查已安装插件更新。
    pub async fn check_updates(&self) -> Result<Vec<PluginUpdateStatus>, ClientError> {
        self.post(paths::CHECK_UPDATES, &json!({})).await
    }

    /// 按指定缓存模式检查已安装插件更新（11 规范 §4.3）。
    pub async fn check_updates_with_mode(
        &self,
        cache_mode: CacheMode,
    ) -> Result<Vec<PluginUpdateStatus>, ClientError> {
        self.post(paths::CHECK_UPDATES, &json!({"cache_mode": cache_mode}))
            .await
    }

    /// 查询存储目录与缓存占用统计（11 规范 §5.3）。
    pub async fn storage_stats(&self) -> Result<StorageStats, ClientError> {
        self.get(paths::STORAGE).await
    }

    /// 清理可重建缓存（仅清空 `cache/`，11 规范 §5.3）。
    pub async fn clear_cache(&self) -> Result<ClearCacheResult, ClientError> {
        self.post(paths::STORAGE_CLEAR_CACHE, &json!({})).await
    }

    /// 从索引暂存安装并返回 Stage 0 权限 Diff。
    pub async fn install_preview(
        &self,
        id: &str,
        source: Option<&str>,
    ) -> Result<PluginUpdateDiff, ClientError> {
        self.post(paths::INSTALL, &json!({"id": id, "source": source}))
            .await
    }

    /// 从无 `registry.json` 的社区单插件仓库直接暂存安装并返回 Stage 0 权限 Diff。
    pub async fn install_repo_preview(
        &self,
        repository: &str,
        release_api_url: Option<&str>,
    ) -> Result<PluginUpdateDiff, ClientError> {
        self.post(
            paths::INSTALL,
            &json!({"repository": repository, "release_api_url": release_api_url}),
        )
        .await
    }

    /// 原子切换独占槽位到指定插件（停用同槽位旧插件并激活新插件）。
    pub async fn activate_exclusive(&self, id: &str) -> Result<Value, ClientError> {
        self.post(&paths::plugin(id, "activate-exclusive"), &json!({}))
            .await
    }

    /// 列出已关联的对等联邦节点。
    pub async fn peers(&self) -> Result<Vec<PeerInfo>, ClientError> {
        self.get(paths::PEERS).await
    }

    /// 添加一个对等联邦节点（推理 API Key 立即加密落盘）。
    pub async fn add_peer(&self, req: &AddPeerRequest) -> Result<PeerInfo, ClientError> {
        self.post(paths::PEERS, req).await
    }

    /// 更新对等联邦节点配置。
    pub async fn update_peer(
        &self,
        id: &str,
        req: &UpdatePeerRequest,
    ) -> Result<PeerInfo, ClientError> {
        self.put(&paths::peer(id), req).await
    }

    /// 移除对等联邦节点。
    pub async fn remove_peer(&self, id: &str) -> Result<Value, ClientError> {
        self.delete(&paths::peer(id)).await
    }

    /// 立即探活对等联邦节点并刷新对方自有能力目录。
    pub async fn probe_peer(&self, id: &str) -> Result<PeerInfo, ClientError> {
        self.post(&paths::peer_probe(id), &json!({})).await
    }

    /// 暂存已安装网关插件的更新并返回 Stage 0 权限 Diff。
    pub async fn update_preview(&self, id: &str) -> Result<PluginUpdateDiff, ClientError> {
        self.post(&paths::plugin(id, "update/preview"), &json!({}))
            .await
    }

    /// 携带用户确认的联合 SHA-256 应用更新并热重载。
    pub async fn update_apply(
        &self,
        id: &str,
        expected_combined_sha256: &str,
    ) -> Result<ApplyUpdateResult, ClientError> {
        self.post(
            &paths::plugin(id, "update/apply"),
            &json!({"expected_combined_sha256": expected_combined_sha256}),
        )
        .await
    }

    /// 回退插件到上一版本快照。
    pub async fn rollback_plugin(&self, id: &str) -> Result<RollbackResult, ClientError> {
        self.post(&paths::plugin(id, "rollback"), &json!({})).await
    }

    /// 锁定插件版本。
    pub async fn pin_plugin(&self, id: &str) -> Result<Value, ClientError> {
        self.post(&paths::plugin(id, "pin"), &json!({})).await
    }

    /// 解除插件版本锁定。
    pub async fn unpin_plugin(&self, id: &str) -> Result<Value, ClientError> {
        self.post(&paths::plugin(id, "unpin"), &json!({})).await
    }

    /// 读取跨设备同步状态（13 规范 §8.2）。
    pub async fn sync_status(&self) -> Result<SyncStatus, ClientError> {
        self.get(paths::SYNC_STATUS).await
    }

    /// 更新跨设备同步配置（可同时录入或生成 `SyncKey`）。
    pub async fn put_sync_config(
        &self,
        cfg: &SyncConfigDto,
    ) -> Result<SyncConfigUpdateResponse, ClientError> {
        self.put(paths::SYNC_CONFIG, cfg).await
    }

    /// 从网关导出规范 `gateway/*` 快照（单写者边界）。
    pub async fn sync_export(
        &self,
        include_secrets: bool,
    ) -> Result<SyncGatewaySnapshot, ClientError> {
        let path = if include_secrets {
            format!("{}?include_secrets=true", paths::SYNC_EXPORT)
        } else {
            paths::SYNC_EXPORT.to_string()
        };
        self.get(&path).await
    }

    /// 向网关导入规范 `gateway/*` 快照（单写者边界，由 `zenpied` 原子写盘并用本机 `MasterKey` 重加密凭据）。
    pub async fn sync_import(
        &self,
        snapshot: &SyncGatewaySnapshot,
    ) -> Result<SyncImportResult, ClientError> {
        self.post(paths::SYNC_IMPORT, snapshot).await
    }

    /// 仅执行只读 `git fetch` 并计算三方哈希差异，不修改本地配置。
    pub async fn sync_fetch(&self) -> Result<SyncStatus, ClientError> {
        self.post(paths::SYNC_FETCH, &json!({})).await
    }

    /// 预览或应用无冲突的远端同步变更。
    pub async fn sync_pull(&self, apply: bool) -> Result<SyncPullResult, ClientError> {
        self.post(paths::SYNC_PULL, &SyncPullRequest { apply })
            .await
    }

    /// 规范导出并提交推送本地配置变更（遇远端非快进且修改不同文件时自动无冲突合并）。
    pub async fn sync_push(&self, message: Option<&str>) -> Result<SyncPushResult, ClientError> {
        self.post(
            paths::SYNC_PUSH,
            &SyncPushRequest {
                message: message.map(str::to_string),
            },
        )
        .await
    }

    /// 逐项裁决三方并发冲突。
    pub async fn sync_resolve(
        &self,
        path: &str,
        choice: SyncResolutionChoice,
    ) -> Result<SyncStatus, ClientError> {
        self.post(
            paths::SYNC_RESOLVE,
            &SyncResolveRequest {
                path: path.to_string(),
                choice,
            },
        )
        .await
    }

    /// 订阅事件流（SSE）。
    pub async fn events(&self) -> Result<EventStream, ClientError> {
        let resp = build_http(None)?
            .get(format!("{}{}", self.base, paths::EVENTS))
            .header(ADMIN_HEADER, &self.admin_key)
            .header("accept", "text/event-stream")
            .send()
            .await
            .map_err(|e| http_err(&e))?;
        if !resp.status().is_success() {
            return Err(ClientError::Api {
                status: resp.status().as_u16(),
                code: "events_failed".into(),
                message: "无法订阅事件流".into(),
            });
        }
        Ok(EventStream {
            resp,
            buf: Vec::new(),
        })
    }
}

/// SSE 事件流。
#[derive(Debug)]
pub struct EventStream {
    resp: reqwest::Response,
    buf: Vec<u8>,
}

impl EventStream {
    /// 下一条事件；连接结束返回 `None`。
    pub async fn next(&mut self) -> Option<Result<Event, ClientError>> {
        loop {
            if let Some(pos) = find_frame_end(&self.buf) {
                let frame: Vec<u8> = self.buf.drain(..pos).collect();
                // 吃掉分隔空行
                while self.buf.first().is_some_and(|b| *b == b'\n' || *b == b'\r') {
                    self.buf.remove(0);
                }
                if let Some(ev) = parse_frame(&frame) {
                    return Some(ev);
                }
                continue;
            }
            match self.resp.chunk().await {
                Ok(Some(chunk)) => self.buf.extend_from_slice(&chunk),
                Ok(None) => return None,
                Err(e) => return Some(Err(http_err(&e))),
            }
        }
    }
}

fn find_frame_end(buf: &[u8]) -> Option<usize> {
    buf.windows(2)
        .position(|w| w == b"\n\n")
        .or_else(|| buf.windows(4).position(|w| w == b"\r\n\r\n"))
}

fn parse_frame(frame: &[u8]) -> Option<Result<Event, ClientError>> {
    let text = String::from_utf8_lossy(frame);
    let data: Vec<&str> = text
        .lines()
        .filter_map(|l| l.strip_prefix("data:").map(str::trim_start))
        .collect();
    if data.is_empty() {
        return None; // 注释 / keep-alive
    }
    Some(
        serde_json::from_str::<Event>(&data.join("\n"))
            .map_err(|e| ClientError::Decode(e.to_string())),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sse_frames() {
        let f = b"event: config.changed\ndata: {\"event\":\"config.changed\",\"revision\":3,\"data\":{}}";
        let ev = parse_frame(f).expect("frame").expect("event");
        assert_eq!(ev.revision, 3);
        assert!(parse_frame(b": keep-alive").is_none());
        assert_eq!(find_frame_end(b"a\n\nb"), Some(1));
    }
}
