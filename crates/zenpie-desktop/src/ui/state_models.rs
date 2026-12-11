//! 模型页视图专属状态扩展（`DesktopModel` / `DesktopStore`）。
//!
//! 负责 OAuth 设备码登录流程、自定义 `provider-std` 上游实例 CRUD、密钥标签编辑与轮换、
//! 远程节点模型来源识别，以及 468px 低频「高级路由」抽屉状态；与 `state.rs` 主体解耦。

use std::collections::BTreeSet;

use gpui_kit::Context;
use serde_json::Value;
use zenpie_api::{
    AddPoolKeyRequest, ModelPolicyDto, PoolKeyStatus, PoolStatus, ProviderCapabilityInfo,
    ProviderFinishRequest, ProviderModelFetchStatus, ProviderModelItem, ProviderModelsEntry,
    RouterConfigDto, UpdatePoolKeyRequest,
};

use crate::agent_sync::AgentSyncPolicy;
use crate::demo::{DemoKeyMeta, normalize_agent_id};
use crate::hub::{
    Request as HubRequest, remove_provider_std_instance, upsert_provider_std_instance,
};
use crate::orrery::math::NodeStatus;
use crate::session::Command;
use crate::ui::components::StatusTone;
use crate::ui::shell::NavTab;
use crate::ui::state::{
    CustomProviderDraft, DesktopModel, DesktopStore, OAuthFlowStage, OAuthFlowState, StoreEvent,
};

/// `provider-std` 自定义 OpenAI / Anthropic / Gemini 兼容上游实例元数据。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderStdInstanceInfo {
    /// 实例唯一标识（同时作为默认 KeyPool 名，仅允许小写字母、数字与 `-`/`_`）。
    pub id: String,
    /// 界面展示名称。
    pub label: String,
    /// 上游协议（`"openai"` | `"anthropic"` | `"gemini"`）。
    pub protocol: String,
    /// 上游 API 基础地址（`https://...` 或 `http://...`）。
    pub base_url: String,
}

/// 保存自定义 `provider-std` 实例后的后端派发计划。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomProviderSavePlan {
    /// 规范化实例 ID。
    pub id: String,
    /// 展示名称。
    pub label: String,
    /// 规范化协议（`"openai"` | `"anthropic"` | `"gemini"`）。
    pub protocol: String,
    /// 上游 Base URL。
    pub base_url: String,
    /// 可选首把 API Key（非空时在创建实例后同步调用 `AddPoolKey` 加密入池）。
    pub initial_api_key: Option<String>,
}

/// 从 `provider-std` `default` 设置 JSON 中解析全部自定义实例。
pub fn parse_provider_std_instances(settings: &Value) -> Vec<ProviderStdInstanceInfo> {
    settings
        .get("instances")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let id = item.get("id")?.as_str()?.trim().to_ascii_lowercase();
                    if id.is_empty() {
                        return None;
                    }
                    let label = item
                        .get("label")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&id)
                        .to_string();
                    let protocol = normalize_std_protocol(
                        item.get("protocol")
                            .and_then(Value::as_str)
                            .unwrap_or("openai"),
                    )
                    .to_string();
                    let base_url = item
                        .get("base_url")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or_default()
                        .to_string();
                    Some(ProviderStdInstanceInfo {
                        id,
                        label,
                        protocol,
                        base_url,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// 规范化 `provider-std` 上游协议名称（仅允许 `openai` / `anthropic` / `gemini`）。
pub fn normalize_std_protocol(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "anthropic" => "anthropic",
        "gemini" => "gemini",
        _ => "openai",
    }
}

/// 将 `provider-std` 协议名映射为规范推理协议标识。
fn canonical_protocol_for_std(protocol: &str) -> &'static str {
    match normalize_std_protocol(protocol) {
        "anthropic" => "anthropic",
        "gemini" => "gemini",
        _ => "openai_chat",
    }
}

/// 对密钥明文生成安全的脱敏摘要（绝不向视图或状态暴露明文）。
pub fn mask_pool_secret(secret: &str) -> String {
    let trimmed = secret.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 8 {
        "••••".to_string()
    } else {
        let prefix: String = chars[..4].iter().collect();
        let suffix: String = chars[chars.len() - 4..].iter().collect();
        format!("{prefix}••••{suffix}")
    }
}

/// 判断给定鉴权方式标识是否属于 OAuth / 设备码 / 订阅登录流。
pub fn is_oauth_auth_method(method: &str) -> bool {
    let lower = method.trim().to_ascii_lowercase();
    if lower.is_empty() || lower == "api_key" || lower == "apikey" {
        return false;
    }
    lower.contains("oauth") || lower.contains("device") || lower == "subscription"
}

/// 识别远程节点暴露的模型（`<peer_id>/<model>`），返回 `Some((peer_id, model_name))`。
///
/// 仅在 `owned_by` 带 `peer:` 前缀或 `/` 前缀命中已知远程节点集合时判定为远程节点模型，
/// 避免把普通带命名空间的云厂商模型（如 `openai/gpt-5.4`）误标为远程节点。
pub fn split_remote_node_model<'a>(
    model_id: &'a str,
    known_peer_ids: &BTreeSet<String>,
    owned_by: Option<&str>,
) -> Option<(&'a str, &'a str)> {
    let trimmed = model_id.trim();
    let (prefix, rest) = trimmed.split_once('/')?;
    if prefix.is_empty() || rest.is_empty() {
        return None;
    }
    if let Some(owner) = owned_by.map(str::trim)
        && let Some(peer) = owner.strip_prefix("peer:")
        && peer.eq_ignore_ascii_case(prefix)
    {
        return Some((prefix, rest));
    }
    if known_peer_ids
        .iter()
        .any(|peer| peer.eq_ignore_ascii_case(prefix))
    {
        return Some((prefix, rest));
    }
    None
}

impl DesktopModel {
    // ---------------------------------------------------------------- 远程节点与供应商投影查询

    /// 汇总全部已知远程节点 ID（来自 `peers`、路由器 `peer` 候选与 `detailed_models`）。
    pub fn known_remote_peer_ids(&self) -> BTreeSet<String> {
        let mut ids = BTreeSet::new();
        for peer in &self.peers {
            let id = peer.id.trim();
            if !id.is_empty() {
                ids.insert(id.to_string());
            }
        }
        for route in &self.router_config.routes {
            for cand in &route.candidates {
                if cand.target.as_deref() == Some("peer")
                    && let Some(pid) = cand.peer_id.as_deref().map(str::trim)
                    && !pid.is_empty()
                {
                    ids.insert(pid.to_string());
                }
            }
        }
        for item in &self.detailed_models {
            if let Some(pid) = item
                .owned_by
                .trim()
                .strip_prefix("peer:")
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                ids.insert(pid.to_string());
            }
        }
        ids
    }

    /// 列出 `provider-std` 中已配置的自定义上游实例。
    pub fn provider_std_instances(&self) -> Vec<ProviderStdInstanceInfo> {
        parse_provider_std_instances(&self.provider_std_settings)
    }

    /// 按实例 ID 查找自定义 `provider-std` 实例（大小写不敏感）。
    pub fn find_provider_std_instance(&self, id: &str) -> Option<ProviderStdInstanceInfo> {
        let target = id.trim();
        self.provider_std_instances()
            .into_iter()
            .find(|inst| inst.id.eq_ignore_ascii_case(target))
    }

    /// 判断某个密钥池是否对应 `provider-std` 的自定义实例。
    pub fn is_custom_provider_std_pool(&self, pool_id: &str) -> bool {
        self.find_provider_std_instance(pool_id).is_some()
    }

    /// 查询模型页完整可见的供应商列表：
    /// 1. 优先按原顺序保留全部真实 `keypools`（确保列表顺序与虚拟化索引严格稳定）；
    /// 2. 追加尚未写入密钥的自定义 `provider-std` 实例；
    /// 3. 追加尚未写入密钥的 OAuth / 设备码供应商（如 `github-copilot`）。
    pub fn visible_model_pools(&self) -> Vec<PoolStatus> {
        let mut list = self.keypools.clone();
        let mut seen: BTreeSet<String> = list.iter().map(|p| p.pool.clone()).collect();

        for inst in self.provider_std_instances() {
            if seen.insert(inst.id.clone()) {
                list.push(PoolStatus {
                    plugin: "provider-std".to_string(),
                    pool: inst.id,
                    strategy: "failover".to_string(),
                    keys: Vec::new(),
                });
            }
        }

        for cap in &self.provider_capabilities {
            if cap.auth.iter().any(|m| is_oauth_auth_method(m))
                && seen.insert(cap.provider_id.clone())
            {
                list.push(PoolStatus {
                    plugin: cap.plugin_id.clone(),
                    pool: cap.provider_id.clone(),
                    strategy: "failover".to_string(),
                    keys: Vec::new(),
                });
            }
        }

        for desc in &self.provider_descriptors {
            if desc.auth.iter().any(|m| is_oauth_auth_method(m))
                && seen.insert(desc.provider_id.clone())
            {
                list.push(PoolStatus {
                    plugin: desc.plugin_id.clone(),
                    pool: desc.provider_id.clone(),
                    strategy: "failover".to_string(),
                    keys: Vec::new(),
                });
            }
        }

        list
    }

    /// 按池名查找真实密钥池或尚未配置密钥的可见供应商（自定义实例 / OAuth 供应商）。
    pub fn find_pool_or_virtual(&self, pool_name: &str) -> Option<PoolStatus> {
        if let Some(real) = self.find_pool(pool_name) {
            return Some(real.clone());
        }
        self.visible_model_pools()
            .into_iter()
            .find(|p| p.pool == pool_name)
    }

    /// 解析指定供应商的人类可读展示名称（补充覆盖自定义 `provider-std` 实例与描述符）。
    pub fn resolve_pool_display_name(&self, pool_name: &str) -> String {
        if let Some(inst) = self.find_provider_std_instance(pool_name)
            && !inst.label.trim().is_empty()
        {
            return inst.label;
        }
        let base = self.pool_label(pool_name);
        if base != pool_name {
            return base;
        }
        if let Some(desc) = self
            .provider_descriptors
            .iter()
            .find(|d| d.provider_id == pool_name)
            && !desc.name.trim().is_empty()
        {
            return desc.name.clone();
        }
        base
    }

    /// 检测指定供应商是否支持 OAuth / 设备码登录，支持时返回首选鉴权方法标识。
    pub fn provider_oauth_method(&self, plugin_id: &str, provider_id: &str) -> Option<String> {
        let cap = self
            .provider_capabilities
            .iter()
            .find(|p| p.plugin_id == plugin_id && p.provider_id == provider_id)
            .or_else(|| {
                self.provider_capabilities
                    .iter()
                    .find(|p| p.provider_id == provider_id)
            });
        if let Some(method) = cap.and_then(|c| c.auth.iter().find(|m| is_oauth_auth_method(m))) {
            return Some(method.clone());
        }

        let desc = self
            .provider_descriptors
            .iter()
            .find(|p| p.plugin_id == plugin_id && p.provider_id == provider_id)
            .or_else(|| {
                self.provider_descriptors
                    .iter()
                    .find(|p| p.provider_id == provider_id)
            });
        desc.and_then(|d| d.auth.iter().find(|m| is_oauth_auth_method(m)).cloned())
    }

    /// 判断指定供应商是否具备 OAuth / 设备码授权能力。
    pub fn is_provider_oauth_capable(&self, plugin_id: &str, provider_id: &str) -> bool {
        self.provider_oauth_method(plugin_id, provider_id).is_some()
    }

    // ---------------------------------------------------------------- OAuth / 设备码登录流

    /// 启动 OAuth / 设备码浏览器授权第一步（Live 置为 `Authorizing`，Demo 立即生成设备码夹具）。
    pub fn start_provider_oauth(
        &mut self,
        plugin: &str,
        provider: &str,
        method: Option<&str>,
    ) -> (String, String, String) {
        let resolved_method = method
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(ToString::to_string)
            .or_else(|| self.provider_oauth_method(plugin, provider))
            .unwrap_or_else(|| "device_code".to_string());

        self.pending_danger_confirm = None;

        if self.is_demo() {
            let verification_uri = if provider.to_ascii_lowercase().contains("copilot")
                || plugin.to_ascii_lowercase().contains("copilot")
            {
                "https://github.com/login/device".to_string()
            } else {
                format!("https://auth.example.com/device?provider={provider}")
            };
            self.oauth_flow = Some(OAuthFlowState {
                plugin: plugin.to_string(),
                provider: provider.to_string(),
                method: resolved_method.clone(),
                stage: OAuthFlowStage::AwaitingUser,
                verification_uri: Some(verification_uri),
                user_code: Some("ZP42-K9Q7".to_string()),
                state_token: Some(format!("demo-auth-{provider}")),
                expires_in_secs: Some(900),
                callback_code: String::new(),
                error: None,
            });
            self.show_toast("已获取设备授权码，请在浏览器完成登录", StatusTone::Neutral);
        } else {
            self.oauth_flow = Some(OAuthFlowState {
                plugin: plugin.to_string(),
                provider: provider.to_string(),
                method: resolved_method.clone(),
                stage: OAuthFlowStage::Authorizing,
                verification_uri: None,
                user_code: None,
                state_token: None,
                expires_in_secs: None,
                callback_code: String::new(),
                error: None,
            });
        }

        (plugin.to_string(), provider.to_string(), resolved_method)
    }

    /// 更新当前 OAuth 会话中用户可选填入的回调授权码。
    pub fn set_oauth_callback_code(&mut self, code: impl Into<String>) {
        if let Some(flow) = self.oauth_flow.as_mut() {
            flow.callback_code = code.into();
        }
    }

    /// 执行 OAuth / 设备码授权第二步（完成授权并加密写入 KeyPool）。
    pub fn finish_provider_oauth(
        &mut self,
        callback_input: &str,
        label: Option<&str>,
    ) -> Result<(String, String, ProviderFinishRequest), String> {
        let Some(current) = self.oauth_flow.clone() else {
            return Err("当前没有进行中的浏览器授权会话".to_string());
        };
        let input = callback_input.trim().to_string();
        let auth_id = current
            .state_token
            .clone()
            .or_else(|| current.user_code.clone())
            .unwrap_or_else(|| format!("auth-{}", current.provider));
        let resolved_label = label
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("OAuth 订阅凭据")
            .to_string();
        let req = ProviderFinishRequest {
            auth_id,
            input: input.clone(),
            label: resolved_label.clone(),
        };

        if self.is_demo() {
            if input.eq_ignore_ascii_case("error") || input.eq_ignore_ascii_case("fail") {
                let err_msg = "授权码已过期或无效，请重新获取设备码".to_string();
                if let Some(flow) = self.oauth_flow.as_mut() {
                    flow.stage = OAuthFlowStage::Failed;
                    flow.callback_code = input;
                    flow.error = Some(err_msg.clone());
                }
                self.show_toast(err_msg.clone(), StatusTone::Err);
                return Err(err_msg);
            }

            let masked = if current.provider.to_ascii_lowercase().contains("copilot") {
                "ghu_••••a7c2".to_string()
            } else {
                "oaut••••9e4f".to_string()
            };
            self.insert_local_pool_key_masked(
                &current.plugin,
                &current.provider,
                &resolved_label,
                &masked,
            );
            self.ensure_demo_provider_models_entry(&current.plugin, &current.provider);

            if let Some(flow) = self.oauth_flow.as_mut() {
                flow.stage = OAuthFlowStage::Succeeded;
                flow.callback_code = input;
                flow.error = None;
            }
            let display = self.resolve_pool_display_name(&current.provider);
            self.mark_event_lit(format!("pool:{}", current.provider));
            self.show_toast(
                format!("已完成 {display} 授权并加密写入密钥池"),
                StatusTone::Live,
            );
        } else if let Some(flow) = self.oauth_flow.as_mut() {
            flow.stage = OAuthFlowStage::Finishing;
            flow.callback_code = input;
            flow.error = None;
        }

        Ok((current.plugin, current.provider, req))
    }

    /// 取消或关闭当前 OAuth 授权会话面板。
    pub fn cancel_provider_oauth(&mut self) {
        self.oauth_flow = None;
    }

    // ---------------------------------------------------------------- 自定义 provider-std CRUD

    /// 打开 468px「添加自定义供应商」抽屉（新增模式）。
    pub fn open_custom_provider_drawer_new(&mut self) {
        self.close_all_right_drawers();
        self.active_tab = NavTab::Models;
        self.custom_provider_drawer = Some(CustomProviderDraft {
            editing_id: None,
            id: String::new(),
            label: String::new(),
            protocol: "openai".to_string(),
            base_url: String::new(),
            initial_api_key: String::new(),
            saving: false,
            error: None,
        });
    }

    /// 打开 468px「编辑自定义供应商」抽屉并回填已有 `provider-std` 实例参数。
    pub fn open_custom_provider_drawer_edit(&mut self, id: &str) -> bool {
        let Some(inst) = self.find_provider_std_instance(id) else {
            return false;
        };
        self.close_all_right_drawers();
        self.active_tab = NavTab::Models;
        self.custom_provider_drawer = Some(CustomProviderDraft {
            editing_id: Some(inst.id.clone()),
            id: inst.id,
            label: inst.label,
            protocol: inst.protocol,
            base_url: inst.base_url,
            initial_api_key: String::new(),
            saving: false,
            error: None,
        });
        true
    }

    /// 关闭自定义 `provider-std` 实例抽屉。
    pub fn close_custom_provider_drawer(&mut self) {
        self.custom_provider_drawer = None;
    }

    /// 切换自定义供应商草稿的协议类型（`openai` / `anthropic` / `gemini`）。
    pub fn set_custom_provider_protocol(&mut self, protocol: &str) {
        if let Some(draft) = self.custom_provider_drawer.as_mut() {
            draft.protocol = normalize_std_protocol(protocol).to_string();
        }
    }

    /// 校验并保存自定义 `provider-std` 实例（支持新增与编辑，可选附带首把 API Key）。
    pub fn save_custom_provider(
        &mut self,
        raw_id: &str,
        raw_label: &str,
        raw_protocol: &str,
        raw_base_url: &str,
        raw_initial_key: Option<&str>,
    ) -> Result<CustomProviderSavePlan, String> {
        let id = raw_id.trim().to_ascii_lowercase();
        let label = if raw_label.trim().is_empty() {
            id.clone()
        } else {
            raw_label.trim().to_string()
        };
        let protocol = normalize_std_protocol(raw_protocol).to_string();
        let base_url = raw_base_url.trim().to_string();
        let initial_api_key = raw_initial_key
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        let (next_settings, _host) = match upsert_provider_std_instance(
            &self.provider_std_settings,
            &id,
            &label,
            &protocol,
            &base_url,
        ) {
            Ok(ok) => ok,
            Err(err) => {
                if let Some(draft) = self.custom_provider_drawer.as_mut() {
                    draft.saving = false;
                    draft.error = Some(err.clone());
                }
                return Err(err);
            }
        };

        let is_edit = self
            .custom_provider_drawer
            .as_ref()
            .and_then(|d| d.editing_id.as_ref())
            .is_some();

        self.provider_std_settings = next_settings;
        self.upsert_custom_provider_capability(&id, &label, &protocol, &base_url);

        // 确保自定义实例在 KeyPool 列表中可见
        if !self.keypools.iter().any(|p| p.pool == id) {
            self.keypools.push(PoolStatus {
                plugin: "provider-std".to_string(),
                pool: id.clone(),
                strategy: "failover".to_string(),
                keys: Vec::new(),
            });
        }

        if let Some(ref secret) = initial_api_key
            && self.is_demo()
        {
            let key_label = format!("{label} 默认密钥");
            let masked = mask_pool_secret(secret);
            self.insert_local_pool_key_masked("provider-std", &id, &key_label, &masked);
        }

        if self.is_demo() {
            self.ensure_demo_provider_models_entry("provider-std", &id);
            self.custom_provider_drawer = None;
            self.models_drawer_pool = Some(id.clone());
            self.mark_event_lit(format!("pool:{id}"));
            let msg = if is_edit {
                format!("已更新自定义供应商「{label}」")
            } else if initial_api_key.is_some() {
                format!("已添加自定义供应商「{label}」并加密写入密钥")
            } else {
                format!("已添加自定义供应商「{label}」")
            };
            self.show_toast(msg, StatusTone::Live);
        } else if let Some(draft) = self.custom_provider_drawer.as_mut() {
            draft.id = id.clone();
            draft.label = label.clone();
            draft.protocol = protocol.clone();
            draft.base_url = base_url.clone();
            draft.initial_api_key.clear();
            draft.saving = true;
            draft.error = None;
        }

        Ok(CustomProviderSavePlan {
            id,
            label,
            protocol,
            base_url,
            initial_api_key,
        })
    }

    /// 删除指定 `provider-std` 自定义实例并清理本地密钥池、能力与抽屉引用。
    pub fn delete_provider_std_instance(&mut self, id: &str) -> bool {
        let Some(inst) = self.find_provider_std_instance(id) else {
            return false;
        };
        let norm_id = inst.id.clone();
        self.provider_std_settings =
            remove_provider_std_instance(&self.provider_std_settings, &norm_id);
        self.keypools
            .retain(|p| !(p.plugin == "provider-std" && p.pool == norm_id));
        self.provider_capabilities
            .retain(|c| !(c.plugin_id == "provider-std" && c.provider_id == norm_id));
        self.provider_models
            .providers
            .retain(|m| !(m.plugin_id == "provider-std" && m.provider_id == norm_id));
        self.key_meta
            .retain(|(plugin, pool, _), _| !(plugin == "provider-std" && *pool == norm_id));

        if self.models_drawer_pool.as_deref() == Some(norm_id.as_str()) {
            self.models_drawer_pool = None;
        }
        if self
            .custom_provider_drawer
            .as_ref()
            .and_then(|d| d.editing_id.as_deref())
            == Some(norm_id.as_str())
        {
            self.custom_provider_drawer = None;
        }
        self.show_toast(
            format!("已删除自定义供应商「{}」", inst.label),
            StatusTone::Neutral,
        );
        true
    }

    // ---------------------------------------------------------------- 单把密钥新增、备注编辑与轮换

    /// 向指定 `(plugin, pool)` 本地添加一把脱敏密钥（Demo 立即生效，Live 供乐观展示后由后端快照对齐）。
    pub fn add_pool_key_local(
        &mut self,
        plugin: &str,
        pool: &str,
        label: &str,
        secret: &str,
    ) -> Result<AddPoolKeyRequest, String> {
        let clean_secret = secret.trim();
        if clean_secret.is_empty() {
            return Err("请输入 API Key 内容".to_string());
        }
        let clean_label = if label.trim().is_empty() {
            format!("{} 密钥", self.resolve_pool_display_name(pool))
        } else {
            label.trim().to_string()
        };

        let next_priority = self
            .keypools
            .iter()
            .find(|p| p.plugin == plugin && p.pool == pool)
            .map_or(0, |p| p.keys.len() as u32);

        if self.is_demo() {
            let masked = mask_pool_secret(clean_secret);
            self.insert_local_pool_key_masked(plugin, pool, &clean_label, &masked);
            self.ensure_demo_provider_models_entry(plugin, pool);
            self.mark_event_lit(format!("pool:{pool}"));
            self.show_toast(
                format!(
                    "已向 {} 添加密钥（{clean_label}）",
                    self.resolve_pool_display_name(pool)
                ),
                StatusTone::Live,
            );
        }

        Ok(AddPoolKeyRequest {
            label: clean_label,
            secret: clean_secret.to_string(),
            weight: 1,
            priority: next_priority,
        })
    }

    /// 原地编辑单把密钥备注或轮换密钥明文（轮换时自动重置健康与 429 冷却状态）。
    pub fn update_pool_key(
        &mut self,
        plugin: &str,
        pool: &str,
        key_id: u64,
        label: Option<&str>,
        secret: Option<&str>,
    ) -> Result<UpdatePoolKeyRequest, String> {
        let next_label = match label {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err("密钥备注不能为空".to_string());
                }
                Some(trimmed.to_string())
            }
            None => None,
        };
        let next_secret = match secret {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err("请输入新的密钥内容".to_string());
                }
                Some(trimmed.to_string())
            }
            None => None,
        };
        if next_label.is_none() && next_secret.is_none() {
            return Err("未提供需要更新的备注或密钥".to_string());
        }

        let Some(kp) = self
            .keypools
            .iter_mut()
            .find(|p| p.plugin == plugin && p.pool == pool)
        else {
            return Err(format!("未找到密钥池 {plugin}/{pool}"));
        };
        let Some(key) = kp.keys.iter_mut().find(|k| k.id == key_id) else {
            return Err(format!("未找到编号为 {key_id} 的密钥"));
        };

        if let Some(ref lbl) = next_label {
            key.label = lbl.clone();
        }
        let rotated = next_secret.is_some();
        if let Some(ref sec) = next_secret {
            key.masked = mask_pool_secret(sec);
            key.health = "healthy".to_string();
            key.cooldown_secs = None;
        }

        if rotated {
            let meta = self
                .key_meta
                .entry((plugin.to_string(), pool.to_string(), key_id))
                .or_default();
            meta.disabled = false;
            meta.last_error = None;
            self.recompute_pool_primary_flags(plugin, pool);
        }

        self.mark_event_lit(format!("pool:{pool}"));
        self.mark_event_lit(format!("pool:{pool}:key:{key_id}"));
        let pool_name = self.resolve_pool_display_name(pool);
        let toast_msg = if rotated {
            format!("已轮换 {pool_name} 密钥并重置健康状态")
        } else {
            format!("已更新 {pool_name} 密钥备注")
        };
        self.show_toast(
            toast_msg,
            if rotated {
                StatusTone::Live
            } else {
                StatusTone::Neutral
            },
        );

        Ok(UpdatePoolKeyRequest {
            label: next_label,
            secret: next_secret,
            weight: None,
            priority: None,
        })
    }

    /// 持久化更新单把密钥的故障转移优先级（数值越小越优先），同步重排池内顺序与主承接密钥标记。
    pub fn update_pool_key_priority(
        &mut self,
        plugin: &str,
        pool: &str,
        key_id: u64,
        priority: u32,
    ) -> Result<UpdatePoolKeyRequest, String> {
        let Some(kp) = self
            .keypools
            .iter_mut()
            .find(|p| p.plugin == plugin && p.pool == pool)
        else {
            return Err(format!("未找到密钥池 {plugin}/{pool}"));
        };
        let Some(key) = kp.keys.iter_mut().find(|k| k.id == key_id) else {
            return Err(format!("未找到编号为 {key_id} 的密钥"));
        };
        key.priority = priority;
        kp.keys.sort_by_key(|k| (k.priority, k.id));

        self.recompute_pool_primary_flags(plugin, pool);
        self.mark_event_lit(format!("pool:{pool}"));
        self.mark_event_lit(format!("pool:{pool}:key:{key_id}"));
        let pool_name = self.resolve_pool_display_name(pool);
        self.show_toast(
            format!("已更新 {pool_name} 密钥优先级"),
            StatusTone::Neutral,
        );

        Ok(UpdatePoolKeyRequest {
            label: None,
            secret: None,
            weight: None,
            priority: Some(priority),
        })
    }

    /// 统计待写入原生配置的总变更处数（能力分配待写入条数 + 仅发生策略/默认模型变更的待同步 Agent 数）。
    pub fn total_pending_write_count(&self) -> usize {
        let assignment_pending = self.pending_write_count();
        let policy_only_pending = self
            .managed_agents()
            .into_iter()
            .filter(|a| a.pending_sync && self.agent_pending_count(&a.agent_id) == 0)
            .count();
        assignment_pending + policy_only_pending
    }

    /// 解析指定供应商密钥池的首选主模型 ID（优先取路由表主候选，其次取供应商已启用模型列表）。
    pub fn primary_model_for_pool(&self, pool_id: &str) -> Option<String> {
        if let Some(route) = self.router_config.routes.iter().find(|r| {
            r.candidates
                .first()
                .and_then(|c| c.pool.as_deref().or(c.provider.as_deref()))
                == Some(pool_id)
        }) {
            return Some(route.name.clone());
        }
        if let Some(route) = self.router_config.routes.iter().find(|r| {
            r.candidates
                .iter()
                .any(|c| c.pool.as_deref().or(c.provider.as_deref()) == Some(pool_id))
        }) {
            return Some(route.name.clone());
        }
        if let Some(entry) = self
            .provider_models
            .providers
            .iter()
            .find(|e| e.pool == pool_id || e.provider_id == pool_id)
        {
            if let Some(enabled) = entry.models.iter().find(|m| m.enabled) {
                return Some(enabled.id.clone());
            }
            if let Some(first) = entry.models.first() {
                return Some(first.id.clone());
            }
        }
        if let Some(model) = self
            .detailed_models
            .iter()
            .find(|m| m.owned_by.eq_ignore_ascii_case(pool_id))
        {
            return Some(model.id.clone());
        }
        self.find_pool_or_virtual(pool_id)
            .map(|p| format!("{}-default", p.pool))
    }

    /// 判断给定模型 ID 是否属于指定供应商密钥池（综合路由器候选与供应商模型目录）。
    pub fn pool_matches_model(&self, pool_id: &str, model_id: &str) -> bool {
        if self.pools_for_model(model_id).iter().any(|p| p == pool_id) {
            return true;
        }
        self.provider_models.providers.iter().any(|entry| {
            (entry.pool == pool_id || entry.provider_id == pool_id)
                && entry.models.iter().any(|m| m.id == model_id)
        })
    }

    /// 在模型页将指定供应商的主模型绑定到已接管 Agent（或撤销尚未落盘的同模型待写入绑定）。
    ///
    /// 返回 `Some((plugin_id, next_policy, model_id, assigned))` 供 `DesktopStore` 在 Live 模式下发持久化命令。
    pub fn assign_pool_primary_model_to_agent(
        &mut self,
        pool_id: &str,
        agent_or_plugin_id: &str,
    ) -> Option<(String, AgentSyncPolicy, String, bool)> {
        let primary_model = self.primary_model_for_pool(pool_id)?;
        let norm = normalize_agent_id(agent_or_plugin_id);
        let synced_policy = self.synced_policies.get(&norm).cloned();

        let agent_idx = self
            .agents
            .iter()
            .position(|a| a.agent_id == norm || a.plugin_id == agent_or_plugin_id)?;
        if !self.agents[agent_idx].is_managed() {
            return None;
        }

        let plugin_id = self.agents[agent_idx].plugin_id.clone();
        let agent_id = self.agents[agent_idx].agent_id.clone();
        let agent_name = self.agents[agent_idx].name.clone();
        let pool_label = self.resolve_pool_display_name(pool_id);
        let current_default = self.agents[agent_idx].policy.default_model.clone();
        let synced_default = synced_policy.as_ref().and_then(|p| p.default_model.clone());

        // 若该 Agent 刚在内存中待写入指向同一模型，再次点击可干净撤回至已落盘基线
        if current_default.as_deref() == Some(primary_model.as_str())
            && current_default != synced_default
        {
            let mut reverted = self.agents[agent_idx].policy.clone();
            reverted.default_model = synced_default;
            let matches_synced = synced_policy.as_ref().is_some_and(|sp| *sp == reverted);
            let has_assignment_pending = self.agent_pending_count(&agent_id) > 0;
            self.agents[agent_idx].policy = reverted.clone();
            self.agents[agent_idx].pending_sync = !matches_synced || has_assignment_pending;
            self.recompute_pending_assignments();
            self.mark_event_lit(format!("agent:{agent_id}"));
            self.show_toast(
                format!("已取消 {agent_name} 待写入的 {pool_label} 模型绑定"),
                StatusTone::Neutral,
            );
            return Some((plugin_id, reverted, primary_model, false));
        }

        let mut next_policy = self.agents[agent_idx].policy.clone();
        next_policy.default_model = Some(primary_model.clone());
        let matches_synced = synced_policy.as_ref().is_some_and(|sp| *sp == next_policy);
        let has_assignment_pending = self.agent_pending_count(&agent_id) > 0;
        self.agents[agent_idx].policy = next_policy.clone();
        self.agents[agent_idx].pending_sync = !matches_synced || has_assignment_pending;
        self.recompute_pending_assignments();
        self.mark_event_lit(format!("agent:{agent_id}"));
        self.mark_event_lit(format!("pool:{pool_id}"));
        let toast_msg = if matches_synced {
            format!("{agent_name} 当前已使用 {pool_label}（{primary_model}）")
        } else {
            format!("已将 {pool_label}（{primary_model}）绑定至 {agent_name}，待预览 Diff 写入")
        };
        self.show_toast(
            toast_msg,
            if matches_synced {
                StatusTone::Neutral
            } else {
                StatusTone::Live
            },
        );
        Some((plugin_id, next_policy, primary_model, true))
    }

    // ---------------------------------------------------------------- 低频 468px 高级路由抽屉

    /// 打开 468px 低频「高级路由」抽屉（收起其他同层抽屉，保持单一工作台焦点）。
    pub fn open_advanced_routing_drawer(&mut self) {
        self.close_all_right_drawers();
        self.active_tab = NavTab::Models;
        self.advanced_routing_drawer_open = true;
    }

    /// 关闭 468px「高级路由」抽屉。
    pub fn close_advanced_routing_drawer(&mut self) {
        self.advanced_routing_drawer_open = false;
    }

    /// 汇总可供别名与全局默认路由选择的全部逻辑模型目标（含远程节点 `<peer_id>/<model>`）。
    pub fn available_route_targets(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        let mut push = |name: &str| {
            let trimmed = name.trim();
            if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
                out.push(trimmed.to_string());
            }
        };

        for route in &self.router_config.routes {
            push(&route.name);
        }
        for model in &self.detailed_models {
            push(&model.id);
        }
        for prov in &self.provider_models.providers {
            for item in &prov.models {
                if item.enabled {
                    push(&item.id);
                }
            }
        }
        out
    }

    /// 原子保存「高级路由」抽屉的路由器配置与全局上下文策略。
    pub fn save_advanced_routing(
        &mut self,
        router_config: RouterConfigDto,
        model_policy: ModelPolicyDto,
    ) {
        self.router_config = router_config;
        self.model_policy = model_policy;
        self.mark_event_lit("router");
        self.mark_event_lit("model_policy");
        self.show_toast("已保存高级路由与上下文策略", StatusTone::Live);
    }

    // ---------------------------------------------------------------- 内部辅助方法

    fn upsert_custom_provider_capability(
        &mut self,
        id: &str,
        label: &str,
        protocol: &str,
        base_url: &str,
    ) {
        let proto = canonical_protocol_for_std(protocol).to_string();
        if let Some(existing) = self
            .provider_capabilities
            .iter_mut()
            .find(|c| c.plugin_id == "provider-std" && c.provider_id == id)
        {
            existing.name = label.to_string();
            existing.protocols = vec![proto];
            existing.default_base_url = Some(base_url.to_string());
            existing.supports_custom_instances = true;
            return;
        }
        self.provider_capabilities.push(ProviderCapabilityInfo {
            plugin_id: "provider-std".to_string(),
            plugin_name: "Standard Providers".to_string(),
            provider_id: id.to_string(),
            name: label.to_string(),
            auth: vec!["api_key".to_string()],
            quota_supported: Some(false),
            quota_pool: None,
            protocols: vec![proto],
            supports_custom_instances: true,
            default_base_url: Some(base_url.to_string()),
            extra_pools: Vec::new(),
        });
    }

    fn insert_local_pool_key_masked(
        &mut self,
        plugin: &str,
        pool: &str,
        label: &str,
        masked: &str,
    ) -> u64 {
        let pool_ix = if let Some(ix) = self
            .keypools
            .iter()
            .position(|p| p.plugin == plugin && p.pool == pool)
        {
            ix
        } else {
            self.keypools.push(PoolStatus {
                plugin: plugin.to_string(),
                pool: pool.to_string(),
                strategy: "failover".to_string(),
                keys: Vec::new(),
            });
            self.keypools.len() - 1
        };

        let next_id = self.keypools[pool_ix]
            .keys
            .iter()
            .map(|k| k.id)
            .max()
            .unwrap_or(0)
            + 1;
        let next_priority = self.keypools[pool_ix].keys.len() as u32;
        self.keypools[pool_ix].keys.push(PoolKeyStatus {
            id: next_id,
            label: label.to_string(),
            masked: masked.to_string(),
            health: "healthy".to_string(),
            cooldown_secs: None,
            weight: 1,
            priority: next_priority,
        });
        self.key_meta.insert(
            (plugin.to_string(), pool.to_string(), next_id),
            DemoKeyMeta {
                disabled: false,
                requests: 0,
                latency_ms: Some(148),
                last_error: None,
                is_primary_active: next_priority == 0,
            },
        );
        self.recompute_pool_primary_flags(plugin, pool);
        next_id
    }

    fn ensure_demo_provider_models_entry(&mut self, plugin: &str, provider: &str) {
        if self
            .provider_models
            .providers
            .iter()
            .any(|p| p.plugin_id == plugin && (p.provider_id == provider || p.pool == provider))
        {
            return;
        }
        let label = self.resolve_pool_display_name(provider);
        let protocols = self
            .provider_capabilities
            .iter()
            .find(|c| c.plugin_id == plugin && c.provider_id == provider)
            .map(|c| c.protocols.clone())
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| vec!["openai_chat".to_string()]);
        let models = if provider.to_ascii_lowercase().contains("copilot") {
            vec![
                ProviderModelItem {
                    id: "gpt-4o".to_string(),
                    name: "GPT-4o".to_string(),
                    owned_by: Some("github-copilot".to_string()),
                    protocols: vec!["openai_chat".to_string()],
                    enabled: true,
                    ..ProviderModelItem::default()
                },
                ProviderModelItem {
                    id: "claude-sonnet-4-6".to_string(),
                    name: "Claude Sonnet 4.6".to_string(),
                    owned_by: Some("github-copilot".to_string()),
                    protocols: vec!["openai_chat".to_string()],
                    enabled: true,
                    ..ProviderModelItem::default()
                },
            ]
        } else {
            let sample_id = format!("{provider}-default");
            vec![ProviderModelItem {
                id: sample_id.clone(),
                name: format!("{label} Default"),
                owned_by: Some(provider.to_string()),
                protocols: protocols.clone(),
                enabled: true,
                ..ProviderModelItem::default()
            }]
        };
        let enabled_count = models.iter().filter(|m| m.enabled).count();
        self.provider_models.providers.push(ProviderModelsEntry {
            plugin_id: plugin.to_string(),
            provider_id: provider.to_string(),
            label,
            pool: provider.to_string(),
            protocols,
            status: ProviderModelFetchStatus::Ok,
            models,
            fetched_at: self.now_ms() / 1000,
            latency_ms: 148,
            enabled_count,
            ..ProviderModelsEntry::default()
        });
    }

    fn recompute_pool_primary_flags(&mut self, plugin: &str, pool: &str) {
        let Some(kp) = self
            .keypools
            .iter()
            .find(|p| p.plugin == plugin && p.pool == pool)
            .cloned()
        else {
            return;
        };
        let is_failover = kp.strategy.eq_ignore_ascii_case("failover");
        let first_healthy = if is_failover {
            kp.keys
                .iter()
                .filter(|k| {
                    let disabled = self
                        .key_meta(plugin, pool, k.id)
                        .is_some_and(|m| m.disabled);
                    !disabled && pool_key_health_node_status(k) == NodeStatus::Neutral
                })
                .min_by_key(|k| (k.priority, k.id))
                .map(|k| k.id)
        } else {
            None
        };
        for k in &kp.keys {
            let entry = self
                .key_meta
                .entry((plugin.to_string(), pool.to_string(), k.id))
                .or_default();
            entry.is_primary_active = if is_failover {
                first_healthy == Some(k.id)
            } else {
                !entry.disabled && pool_key_health_node_status(k) == NodeStatus::Neutral
            };
        }
    }
}

fn pool_key_health_node_status(key: &PoolKeyStatus) -> NodeStatus {
    let health = key.health.trim().to_ascii_lowercase();
    if matches!(
        health.as_str(),
        "error" | "invalid" | "auth_error" | "unauthorized" | "revoked"
    ) {
        return NodeStatus::Err;
    }
    if matches!(health.as_str(), "rate_limited" | "cooldown" | "degraded")
        || key.cooldown_secs.is_some_and(|s| s > 0)
    {
        return NodeStatus::Warn;
    }
    NodeStatus::Neutral
}

// ============================================================================
// DesktopStore 模型页响应式命令桥接
// ============================================================================

impl DesktopStore {
    /// 启动 OAuth / 设备码浏览器授权第一步（Live 派发 `HubRequest::ProviderAuthorize`）。
    pub fn start_provider_oauth(
        &mut self,
        plugin: &str,
        provider: &str,
        method: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let (plugin_id, provider_id, resolved_method) =
            self.model.start_provider_oauth(plugin, provider, method);
        if !self.model.is_demo() {
            self.send_hub_request(
                format!("oauth:authorize:{provider_id}"),
                HubRequest::ProviderAuthorize {
                    plugin: plugin_id,
                    provider: provider_id,
                    method: resolved_method,
                },
            );
        } else if let Some(toast) = self.model.toast.clone() {
            cx.emit(StoreEvent::ToastShown(toast));
        }
        cx.notify();
    }

    /// 更新当前 OAuth 会话中的可选回调授权码输入。
    pub fn set_oauth_callback_code(&mut self, code: impl Into<String>, cx: &mut Context<Self>) {
        self.model.set_oauth_callback_code(code);
        cx.notify();
    }

    /// 执行 OAuth / 设备码授权第二步并入池（Live 派发 `HubRequest::ProviderFinish`）。
    pub fn finish_provider_oauth(
        &mut self,
        callback_input: &str,
        label: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let res = self.model.finish_provider_oauth(callback_input, label);
        match res {
            Ok((plugin, provider, req)) => {
                if !self.model.is_demo() {
                    self.send_hub_request(
                        format!("oauth:finish:{provider}"),
                        HubRequest::ProviderFinish {
                            plugin,
                            provider,
                            req,
                        },
                    );
                } else if let Some(toast) = self.model.toast.clone() {
                    cx.emit(StoreEvent::ToastShown(toast));
                }
                cx.notify();
                Ok(())
            }
            Err(err) => {
                if let Some(toast) = self.model.toast.clone() {
                    cx.emit(StoreEvent::ToastShown(toast));
                }
                cx.notify();
                Err(err)
            }
        }
    }

    /// 取消当前 OAuth 授权流程。
    pub fn cancel_provider_oauth(&mut self, cx: &mut Context<Self>) {
        if self.model.oauth_flow.is_some() {
            self.model.cancel_provider_oauth();
            cx.notify();
        }
    }

    /// 打开 468px「添加自定义供应商」抽屉。
    pub fn open_custom_provider_drawer_new(&mut self, cx: &mut Context<Self>) {
        self.model.open_custom_provider_drawer_new();
        cx.notify();
    }

    /// 打开 468px「编辑自定义供应商」抽屉。
    pub fn open_custom_provider_drawer_edit(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        let ok = self.model.open_custom_provider_drawer_edit(id);
        if ok {
            cx.notify();
        }
        ok
    }

    /// 关闭自定义 `provider-std` 抽屉。
    pub fn close_custom_provider_drawer(&mut self, cx: &mut Context<Self>) {
        if self.model.custom_provider_drawer.is_some() {
            self.model.close_custom_provider_drawer();
            cx.notify();
        }
    }

    /// 切换自定义供应商草稿协议。
    pub fn set_custom_provider_protocol(&mut self, protocol: &str, cx: &mut Context<Self>) {
        self.model.set_custom_provider_protocol(protocol);
        cx.notify();
    }

    /// 保存自定义 `provider-std` 实例（Live 派发 `SaveProviderStdInstance`，若有首把 Key 同步派发 `AddPoolKey`）。
    pub fn save_custom_provider(
        &mut self,
        id: &str,
        label: &str,
        protocol: &str,
        base_url: &str,
        initial_api_key: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let res = self
            .model
            .save_custom_provider(id, label, protocol, base_url, initial_api_key);
        match res {
            Ok(plan) => {
                if !self.model.is_demo() {
                    self.send_hub_request(
                        format!("provider_std:save:{}", plan.id),
                        HubRequest::SaveProviderStdInstance {
                            id: plan.id.clone(),
                            label: plan.label.clone(),
                            protocol: plan.protocol,
                            base_url: plan.base_url,
                        },
                    );
                    if let Some(secret) = plan.initial_api_key {
                        self.send_hub_request(
                            format!("provider_std:key:{}", plan.id),
                            HubRequest::AddPoolKey {
                                plugin: "provider-std".to_string(),
                                pool: plan.id,
                                req: AddPoolKeyRequest {
                                    label: format!("{} 默认密钥", plan.label),
                                    secret,
                                    weight: 1,
                                    priority: 0,
                                },
                            },
                        );
                    }
                } else if let Some(toast) = self.model.toast.clone() {
                    cx.emit(StoreEvent::ToastShown(toast));
                }
                cx.notify();
                Ok(())
            }
            Err(err) => {
                cx.notify();
                Err(err)
            }
        }
    }

    /// 删除指定 `provider-std` 自定义实例（Live 派发 `DeleteProviderStdInstance`）。
    pub fn delete_provider_std_instance(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        let deleted = self.model.delete_provider_std_instance(id);
        if deleted {
            if !self.model.is_demo() {
                self.send_hub_request(
                    format!("provider_std:delete:{id}"),
                    HubRequest::DeleteProviderStdInstance { id: id.to_string() },
                );
            }
            if let Some(toast) = self.model.toast.clone() {
                cx.emit(StoreEvent::ToastShown(toast));
            }
            cx.notify();
        }
        deleted
    }

    /// 向指定 `(plugin, pool)` 添加一把密钥（Live 派发 `HubRequest::AddPoolKey`）。
    pub fn add_pool_key(
        &mut self,
        plugin: &str,
        pool: &str,
        label: &str,
        secret: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let req = self.model.add_pool_key_local(plugin, pool, label, secret)?;
        if !self.model.is_demo() {
            self.send_hub_request(
                format!("keypool:add:{pool}"),
                HubRequest::AddPoolKey {
                    plugin: plugin.to_string(),
                    pool: pool.to_string(),
                    req,
                },
            );
        } else if let Some(toast) = self.model.toast.clone() {
            cx.emit(StoreEvent::ToastShown(toast));
        }
        cx.notify();
        Ok(())
    }

    /// 原地编辑单把密钥备注或轮换密钥明文（Live 派发 `HubRequest::UpdatePoolKey`）。
    pub fn update_pool_key(
        &mut self,
        plugin: &str,
        pool: &str,
        key_id: u64,
        label: Option<&str>,
        secret: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let req = self
            .model
            .update_pool_key(plugin, pool, key_id, label, secret)?;
        if !self.model.is_demo() {
            self.send_hub_request(
                format!("keypool:update:{pool}:{key_id}"),
                HubRequest::UpdatePoolKey {
                    plugin: plugin.to_string(),
                    pool: pool.to_string(),
                    key_id,
                    req,
                },
            );
        }
        if let Some(toast) = self.model.toast.clone() {
            cx.emit(StoreEvent::ToastShown(toast));
        }
        cx.notify();
        Ok(())
    }

    /// 持久化更新单把密钥优先级（Live 派发 `HubRequest::UpdatePoolKey { priority: Some(..), .. }`）。
    pub fn update_pool_key_priority(
        &mut self,
        plugin: &str,
        pool: &str,
        key_id: u64,
        priority: u32,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let req = self
            .model
            .update_pool_key_priority(plugin, pool, key_id, priority)?;
        if !self.model.is_demo() {
            self.send_hub_request(
                format!("keypool:priority:{pool}:{key_id}"),
                HubRequest::UpdatePoolKey {
                    plugin: plugin.to_string(),
                    pool: pool.to_string(),
                    key_id,
                    req,
                },
            );
        }
        if let Some(toast) = self.model.toast.clone() {
            cx.emit(StoreEvent::ToastShown(toast));
        }
        cx.notify();
        Ok(())
    }

    /// 将指定供应商的主模型绑定至已接管 Agent（设置待同步态，Live 同步保存策略草稿）。
    pub fn assign_pool_primary_model_to_agent(
        &mut self,
        pool_id: &str,
        agent_or_plugin_id: &str,
        cx: &mut Context<Self>,
    ) -> Option<(String, bool)> {
        let (plugin_id, policy, model_id, assigned) = self
            .model
            .assign_pool_primary_model_to_agent(pool_id, agent_or_plugin_id)?;
        if !self.model.is_demo() {
            self.send_command(Command::SaveAgentSyncPolicy { plugin_id, policy });
        }
        if let Some(toast) = self.model.toast.clone() {
            cx.emit(StoreEvent::ToastShown(toast));
        }
        cx.notify();
        Some((model_id, assigned))
    }

    /// 打开 468px「高级路由」抽屉。
    pub fn open_advanced_routing_drawer(&mut self, cx: &mut Context<Self>) {
        self.model.open_advanced_routing_drawer();
        cx.notify();
    }

    /// 关闭 468px「高级路由」抽屉。
    pub fn close_advanced_routing_drawer(&mut self, cx: &mut Context<Self>) {
        if self.model.advanced_routing_drawer_open {
            self.model.close_advanced_routing_drawer();
            cx.notify();
        }
    }

    /// 保存「高级路由」抽屉的路由器配置与全局上下文策略（Live 同步发送 `SaveRouterConfig` + `SaveModelPolicy`）。
    pub fn save_advanced_routing(
        &mut self,
        router_config: RouterConfigDto,
        model_policy: ModelPolicyDto,
        cx: &mut Context<Self>,
    ) {
        self.model
            .save_advanced_routing(router_config.clone(), model_policy.clone());
        if !self.model.is_demo() {
            self.send_command(Command::SaveRouterConfig(router_config));
            self.send_command(Command::SaveModelPolicy(model_policy));
        }
        if let Some(toast) = self.model.toast.clone() {
            cx.emit(StoreEvent::ToastShown(toast));
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::AppContext as _;
    use tokio::sync::mpsc::unbounded_channel;

    use super::*;
    use crate::demo::DemoMode;
    use crate::session::Update;

    #[test]
    fn oauth_detection_and_demo_authorize_finish_flow_work() {
        let mut model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Models);
        // Normal 夹具中 github-copilot 具备 oauth_device 能力，anthropic 仅支持 api_key
        assert!(model.is_provider_oauth_capable("provider-copilot", "github-copilot"));
        assert_eq!(
            model
                .provider_oauth_method("provider-copilot", "github-copilot")
                .as_deref(),
            Some("oauth_device")
        );
        assert!(!model.is_provider_oauth_capable("provider-std", "anthropic"));

        // 未配置密钥的 github-copilot 与 deepseek 在 visible_model_pools 中可见且排在真实 keypools 之后
        let visible = model.visible_model_pools();
        assert_eq!(visible.len(), 6);
        assert_eq!(visible[0].pool, "anthropic");
        assert!(visible.iter().any(|p| p.pool == "deepseek"));
        assert!(visible.iter().any(|p| p.pool == "github-copilot"));

        // 第一步：获取设备码进入 AwaitingUser
        let (plugin, provider, method) =
            model.start_provider_oauth("provider-copilot", "github-copilot", None);
        assert_eq!(plugin, "provider-copilot");
        assert_eq!(provider, "github-copilot");
        assert_eq!(method, "oauth_device");
        let flow = model.oauth_flow().expect("oauth flow should exist");
        assert_eq!(flow.stage, OAuthFlowStage::AwaitingUser);
        assert_eq!(flow.user_code.as_deref(), Some("ZP42-K9Q7"));
        assert_eq!(
            flow.verification_uri.as_deref(),
            Some("https://github.com/login/device")
        );

        // 模拟错误回调 -> Failed + error，不写入密钥
        let err = model
            .finish_provider_oauth("error", None)
            .expect_err("error input should fail in demo");
        assert!(err.contains("过期"));
        assert_eq!(
            model.oauth_flow().expect("oauth flow").stage,
            OAuthFlowStage::Failed
        );
        assert!(model.find_pool("github-copilot").is_none());

        // 正常完成授权入池 -> Succeeded + 真实密钥写入 keypools
        let (_, _, req) = model
            .finish_provider_oauth("", Some("个人 Copilot"))
            .expect("finish oauth should succeed");
        assert_eq!(req.label, "个人 Copilot");
        assert_eq!(
            model.oauth_flow().expect("oauth flow").stage,
            OAuthFlowStage::Succeeded
        );
        let copilot_pool = model
            .find_pool("github-copilot")
            .expect("copilot pool should be created");
        assert_eq!(copilot_pool.keys.len(), 1);
        assert_eq!(copilot_pool.keys[0].label, "个人 Copilot");
        assert_eq!(copilot_pool.keys[0].health, "healthy");

        // Esc 顶层优先关闭 oauth_flow，不误关底层抽屉
        model.open_pool_in_models("github-copilot");
        assert!(model.handle_escape());
        assert!(model.oauth_flow().is_none());
        assert_eq!(model.models_drawer_pool.as_deref(), Some("github-copilot"));
        assert!(model.handle_escape());
        assert!(model.models_drawer_pool.is_none());
    }

    #[test]
    fn custom_provider_std_crud_and_validation_work_in_demo() {
        let mut model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Models);
        // 初始含预置自定义实例 deepseek
        assert!(model.is_custom_provider_std_pool("deepseek"));

        // 校验非法 ID 与非法 URL
        model.open_custom_provider_drawer_new();
        assert!(
            model
                .save_custom_provider(
                    "bad id!",
                    "Bad",
                    "openai",
                    "https://api.example.com/v1",
                    None
                )
                .is_err()
        );
        assert!(
            model
                .custom_provider_drawer()
                .and_then(|d| d.error.as_deref())
                .is_some()
        );
        assert!(
            model
                .save_custom_provider("acme-llm", "Acme", "openai", "not-a-url", None)
                .is_err()
        );

        // 新增带首把 API Key 的 Gemini 兼容供应商
        let plan = model
            .save_custom_provider(
                "acme-gemini",
                "Acme Gemini Proxy",
                "gemini",
                "https://gemini.acme.example.com/v1",
                Some("AIzaSyAcmeSecretKey9988"),
            )
            .expect("save custom provider");
        assert_eq!(plan.id, "acme-gemini");
        assert_eq!(plan.protocol, "gemini");
        assert!(model.custom_provider_drawer().is_none());
        assert_eq!(model.models_drawer_pool.as_deref(), Some("acme-gemini"));
        let pool = model
            .find_pool("acme-gemini")
            .expect("new custom pool should exist");
        assert_eq!(pool.keys.len(), 1);
        assert!(!pool.keys[0].masked.contains("SecretKey"));
        assert!(pool.keys[0].masked.ends_with("9988"));

        // 编辑已有自定义供应商
        assert!(model.open_custom_provider_drawer_edit("acme-gemini"));
        assert_eq!(
            model
                .custom_provider_drawer()
                .and_then(|d| d.editing_id.as_deref()),
            Some("acme-gemini")
        );
        model
            .save_custom_provider(
                "acme-gemini",
                "Acme Claude Proxy",
                "anthropic",
                "https://claude.acme.example.com",
                None,
            )
            .expect("edit custom provider");
        let updated = model
            .find_provider_std_instance("acme-gemini")
            .expect("updated instance");
        assert_eq!(updated.label, "Acme Claude Proxy");
        assert_eq!(updated.protocol, "anthropic");
        assert_eq!(updated.base_url, "https://claude.acme.example.com");

        // 删除自定义供应商
        assert!(model.delete_provider_std_instance("acme-gemini"));
        assert!(!model.is_custom_provider_std_pool("acme-gemini"));
        assert!(model.find_pool("acme-gemini").is_none());
        assert!(model.models_drawer_pool.is_none());
    }

    #[test]
    fn key_label_edit_and_secret_rotation_reset_health_state() {
        let mut model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Models);
        // 先触发 429 限流，让 Anthropic Key #1 进入 cooldown
        assert!(model.toggle_demo_429_simulation());
        let before = model.find_pool("anthropic").expect("anthropic");
        assert_eq!(before.keys[0].health, "cooldown");
        assert!(before.keys[0].cooldown_secs.is_some());

        // 1. 仅编辑备注：不重置健康态
        let req_label = model
            .update_pool_key("provider-std", "anthropic", 1, Some("生产主力 Key"), None)
            .expect("update key label");
        assert_eq!(req_label.label.as_deref(), Some("生产主力 Key"));
        assert!(req_label.secret.is_none());
        let after_label = model.find_pool("anthropic").expect("anthropic");
        assert_eq!(after_label.keys[0].label, "生产主力 Key");
        assert_eq!(after_label.keys[0].health, "cooldown");

        // 2. 轮换密钥：更新脱敏摘要并自动重置健康与 429 冷却态
        let req_rotate = model
            .update_pool_key(
                "provider-std",
                "anthropic",
                1,
                None,
                Some("sk-ant-api03-rotated-new-7z4k"),
            )
            .expect("rotate key secret");
        assert!(req_rotate.secret.is_some());
        let after_rotate = model.find_pool("anthropic").expect("anthropic");
        assert_eq!(after_rotate.keys[0].health, "healthy");
        assert_eq!(after_rotate.keys[0].cooldown_secs, None);
        assert!(after_rotate.keys[0].masked.ends_with("7z4k"));
        assert!(!after_rotate.keys[0].masked.contains("rotated"));
        assert!(
            model
                .key_meta("provider-std", "anthropic", 1)
                .and_then(|m| m.last_error.as_deref())
                .is_none()
        );
    }

    #[test]
    fn remote_node_model_split_only_matches_known_peers_or_peer_owner() {
        let model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Models);
        let peers = model.known_remote_peer_ids();
        assert!(peers.contains("hk-gpu"));
        assert_eq!(
            split_remote_node_model("hk-gpu/deepseek-r1", &peers, Some("peer:hk-gpu")),
            Some(("hk-gpu", "deepseek-r1"))
        );
        assert_eq!(
            split_remote_node_model("hk-gpu/deepseek-r1", &peers, None),
            Some(("hk-gpu", "deepseek-r1"))
        );
        // 普通云厂商模型前缀不误判为远程节点
        assert_eq!(
            split_remote_node_model("anthropic/claude-sonnet-4-6", &peers, Some("zenpie")),
            None
        );
    }

    #[gpui_kit::test]
    async fn live_store_dispatches_oauth_provider_std_key_update_and_advanced_routing_commands(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (cmd_tx, mut cmd_rx) = unbounded_channel::<Command>();
        let (upd_tx, upd_rx) = unbounded_channel::<Update>();

        let store =
            cx.new(|cx| DesktopStore::from_live_channel(NavTab::Models, cmd_tx, upd_rx, cx));

        // 1. Live OAuth Authorize -> ProviderAuthorized -> Finish
        store.update(cx, |s, cx| {
            s.start_provider_oauth(
                "provider-copilot",
                "github-copilot",
                Some("device_code"),
                cx,
            );
            assert_eq!(
                s.model().oauth_flow().map(|f| f.stage),
                Some(OAuthFlowStage::Authorizing)
            );
        });
        assert!(matches!(
            cmd_rx.try_recv().expect("ProviderAuthorize cmd"),
            Command::HubRequest { ref tag, ref request }
                if tag.starts_with("oauth:authorize:")
                    && matches!(**request, HubRequest::ProviderAuthorize { .. })
        ));

        upd_tx
            .send(Update::HubOutcome {
                tag: "oauth:authorize:github-copilot".into(),
                done: true,
                result: Ok(crate::hub::Response::ProviderAuthorized(
                    serde_json::json!({
                        "verification_uri": "https://github.com/login/device",
                        "user_code": "LIVE-9988",
                        "device_code": "dev-tok-1",
                        "expires_in": 600
                    }),
                )),
            })
            .expect("send ProviderAuthorized");
        cx.run_until_parked();

        store.update(cx, |s, cx| {
            let flow = s.model().oauth_flow().expect("oauth flow");
            assert_eq!(flow.stage, OAuthFlowStage::AwaitingUser);
            assert_eq!(flow.user_code.as_deref(), Some("LIVE-9988"));
            s.finish_provider_oauth("cb-123", Some("工作账号"), cx)
                .expect("finish live oauth");
            assert_eq!(
                s.model().oauth_flow().map(|f| f.stage),
                Some(OAuthFlowStage::Finishing)
            );
        });
        assert!(matches!(
            cmd_rx.try_recv().expect("ProviderFinish cmd"),
            Command::HubRequest { ref tag, ref request }
                if tag.starts_with("oauth:finish:")
                    && matches!(**request, HubRequest::ProviderFinish { .. })
        ));

        // 2. Live Custom provider-std Save (+ AddPoolKey) & Delete
        store.update(cx, |s, cx| {
            s.open_custom_provider_drawer_new(cx);
            s.save_custom_provider(
                "local-vllm",
                "Local vLLM",
                "openai",
                "http://127.0.0.1:8000/v1",
                Some("sk-local-vllm-0001"),
                cx,
            )
            .expect("save live custom provider");
        });
        assert!(matches!(
            cmd_rx.try_recv().expect("SaveProviderStdInstance cmd"),
            Command::HubRequest { ref request, .. }
                if matches!(**request, HubRequest::SaveProviderStdInstance { .. })
        ));
        assert!(matches!(
            cmd_rx.try_recv().expect("AddPoolKey cmd"),
            Command::HubRequest { ref request, .. }
                if matches!(**request, HubRequest::AddPoolKey { .. })
        ));

        store.update(cx, |s, cx| {
            assert!(s.delete_provider_std_instance("local-vllm", cx));
        });
        assert!(matches!(
            cmd_rx.try_recv().expect("DeleteProviderStdInstance cmd"),
            Command::HubRequest { ref request, .. }
                if matches!(**request, HubRequest::DeleteProviderStdInstance { .. })
        ));

        // 3. Live Key Update (UpdatePoolKey)
        upd_tx
            .send(Update::KeyPools(vec![PoolStatus {
                plugin: "provider-std".into(),
                pool: "openai".into(),
                strategy: "failover".into(),
                keys: vec![PoolKeyStatus {
                    id: 7,
                    label: "old".into(),
                    masked: "sk-o••••1111".into(),
                    health: "cooldown".into(),
                    cooldown_secs: Some(30),
                    weight: 1,
                    priority: 0,
                }],
            }]))
            .expect("send keypools");
        cx.run_until_parked();

        store.update(cx, |s, cx| {
            s.update_pool_key(
                "provider-std",
                "openai",
                7,
                Some("new-label"),
                Some("sk-new-secret-9999"),
                cx,
            )
            .expect("update live pool key");
        });
        assert!(matches!(
            cmd_rx.try_recv().expect("UpdatePoolKey cmd"),
            Command::HubRequest { ref request, .. }
                if matches!(**request, HubRequest::UpdatePoolKey { key_id: 7, .. })
        ));

        // 4. Live Advanced Routing Save (SaveRouterConfig + SaveModelPolicy)
        store.update(cx, |s, cx| {
            s.open_advanced_routing_drawer(cx);
            assert!(s.model().is_advanced_routing_drawer_open());
            let mut router = s.model().router_config().clone();
            router
                .aliases
                .insert("fast".into(), "hk-gpu/deepseek-r1".into());
            router.default_route = Some("hk-gpu/deepseek-r1".into());
            let mut policy = s.model().model_policy().clone();
            policy.global_max_context_tokens = Some(262_144);
            s.save_advanced_routing(router, policy, cx);
        });
        assert!(matches!(
            cmd_rx.try_recv().expect("SaveRouterConfig cmd"),
            Command::SaveRouterConfig(ref cfg) if cfg.aliases.get("fast").map(String::as_str) == Some("hk-gpu/deepseek-r1")
        ));
        assert!(matches!(
            cmd_rx.try_recv().expect("SaveModelPolicy cmd"),
            Command::SaveModelPolicy(ref pol) if pol.global_max_context_tokens == Some(262_144)
        ));

        // 5. Live Key Priority Persistence (UpdatePoolKey with priority: Some(..))
        store.update(cx, |s, cx| {
            s.update_pool_key_priority("provider-std", "openai", 7, 2, cx)
                .expect("update live pool key priority");
        });
        assert!(matches!(
            cmd_rx.try_recv().expect("UpdatePoolKey priority cmd"),
            Command::HubRequest { ref request, .. }
                if matches!(
                    **request,
                    HubRequest::UpdatePoolKey {
                        key_id: 7,
                        req: UpdatePoolKeyRequest { priority: Some(2), .. },
                        ..
                    }
                )
        ));
    }

    #[test]
    fn priority_persistence_drawer_exclusion_and_agent_primary_model_binding_work() {
        let mut model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Models);

        // 1. 打开系统抽屉后，打开自定义供应商 / 高级路由抽屉均应通过 close_all_right_drawers 互斥关闭系统抽屉
        model.open_system_drawer(crate::ui::state::SystemSection::Network);
        assert!(model.system_drawer.is_some());
        model.open_custom_provider_drawer_new();
        assert!(model.system_drawer.is_none());
        assert!(model.custom_provider_drawer().is_some());

        model.open_system_drawer(crate::ui::state::SystemSection::Federation);
        assert!(model.system_drawer.is_some());
        assert!(model.open_custom_provider_drawer_edit("deepseek"));
        assert!(model.system_drawer.is_none());
        assert!(model.custom_provider_drawer().is_some());

        model.open_system_drawer(crate::ui::state::SystemSection::Sync);
        assert!(model.system_drawer.is_some());
        model.open_advanced_routing_drawer();
        assert!(model.system_drawer.is_none());
        assert!(model.is_advanced_routing_drawer_open());

        // 2. 真实优先级更新：把 Anthropic Key #1 降为 1，Key #2 升为 0 -> 顺序与主承接密钥同步更新
        let req1 = model
            .update_pool_key_priority("provider-std", "anthropic", 1, 1)
            .expect("demote key 1");
        let req2 = model
            .update_pool_key_priority("provider-std", "anthropic", 2, 0)
            .expect("promote key 2");
        assert_eq!(req1.priority, Some(1));
        assert_eq!(req2.priority, Some(0));
        let pool = model.find_pool("anthropic").expect("anthropic pool");
        let ids: Vec<u64> = pool.keys.iter().map(|k| k.id).collect();
        assert_eq!(ids, vec![2, 1, 3]);
        assert!(
            model
                .key_meta("provider-std", "anthropic", 2)
                .is_some_and(|m| m.is_primary_active)
        );
        assert!(
            !model
                .key_meta("provider-std", "anthropic", 1)
                .is_some_and(|m| m.is_primary_active)
        );

        // 3. 将未使用供应商 minimax-cn 主模型绑定至已接管 Agent（claude）-> 待写入数 +1 且支持撤回
        assert_eq!(model.total_pending_write_count(), 0);
        let (_, _, bound_model, assigned) = model
            .assign_pool_primary_model_to_agent("minimax-cn", "claude")
            .expect("assign minimax-cn primary model to claude");
        assert!(assigned);
        assert!(!bound_model.is_empty());
        assert_eq!(model.total_pending_write_count(), 1);
        assert_eq!(
            model
                .find_agent("claude")
                .and_then(|a| a.policy.default_model.as_deref()),
            Some(bound_model.as_str())
        );
        assert!(model.open_pending_sync_diff(None).is_some());
        model.close_sync_diff_modal();

        // 再次点击同一未落盘绑定可干净撤回至基线
        let (_, _, _, still_assigned) = model
            .assign_pool_primary_model_to_agent("minimax-cn", "claude")
            .expect("revert pending binding");
        assert!(!still_assigned);
        assert_eq!(model.total_pending_write_count(), 0);
    }
}
