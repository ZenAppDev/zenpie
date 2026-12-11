//! 模型页远程节点/供应商查询、OAuth 设备码授权流与自定义 `provider-std` CRUD（`DesktopModel`）。

use std::collections::BTreeSet;

use zenpie_api::{
    PoolKeyStatus, PoolStatus, ProviderCapabilityInfo, ProviderFinishRequest,
    ProviderModelFetchStatus, ProviderModelItem, ProviderModelsEntry,
};

use super::{
    CustomProviderSavePlan, ProviderStdInstanceInfo, canonical_protocol_for_std,
    is_oauth_auth_method, mask_pool_secret, normalize_std_protocol, parse_provider_std_instances,
    pool_key_health_node_status,
};
use crate::demo::DemoKeyMeta;
use crate::hub::{remove_provider_std_instance, upsert_provider_std_instance};
use crate::orrery::math::NodeStatus;
use crate::ui::components::StatusTone;
use crate::ui::shell::NavTab;
use crate::ui::state::{CustomProviderDraft, DesktopModel, OAuthFlowStage, OAuthFlowState};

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

    pub(super) fn insert_local_pool_key_masked(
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

    pub(super) fn ensure_demo_provider_models_entry(&mut self, plugin: &str, provider: &str) {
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

    pub(super) fn recompute_pool_primary_flags(&mut self, plugin: &str, pool: &str) {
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
