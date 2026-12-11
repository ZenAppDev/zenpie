//! `DesktopModel` 密钥池策略、模型目录、Agent/全局策略与 MCP/Skills Hub 状态变更。

use zenpie_api::{
    McpServerTestResult, ModelPolicyDto, ProtocolConfig, RouterConfigDto, SearchConfigDto,
    UpdateProviderModelsSelectionRequest,
};

use super::DesktopModel;
use super::helpers::key_health_status;
use crate::agent_sync::AgentSyncPolicy;
use crate::demo::normalize_agent_id;
use crate::matrix::Capability;
use crate::orrery::math::NodeStatus;
use crate::prefs::DesktopPrefs;
use crate::ui::components::StatusTone;

impl DesktopModel {
    // ---------------------------------------------------------------- 密钥池、模型、策略与 Hub 变更

    /// 修改密钥池路由策略（如 `"failover"` / `"round_robin"`），工作台与模型页计量竖条同步变化。
    pub fn set_pool_strategy(&mut self, plugin: &str, pool: &str, strategy: &str) -> bool {
        let Some(kp) = self
            .keypools
            .iter_mut()
            .find(|p| p.plugin == plugin && p.pool == pool)
        else {
            return false;
        };
        kp.strategy = strategy.to_string();

        // 同步更新 key_meta 中的主承接标记
        let is_failover = strategy.eq_ignore_ascii_case("failover");
        let first_healthy = kp
            .keys
            .iter()
            .filter(|k| {
                let disabled = self
                    .key_meta
                    .get(&(kp.plugin.clone(), kp.pool.clone(), k.id))
                    .is_some_and(|m| m.disabled);
                !disabled && key_health_status(k) == NodeStatus::Neutral
            })
            .min_by_key(|k| (k.priority, k.id))
            .map(|k| k.id);

        for k in &kp.keys {
            let entry = self
                .key_meta
                .entry((kp.plugin.clone(), kp.pool.clone(), k.id))
                .or_default();
            entry.is_primary_active = if is_failover {
                first_healthy == Some(k.id)
            } else {
                !entry.disabled && key_health_status(k) == NodeStatus::Neutral
            };
        }

        self.mark_event_lit(format!("pool:{pool}"));
        let strategy_label = match strategy {
            "failover" => "故障转移",
            "round_robin" => "均衡轮询",
            other => other,
        };
        self.show_toast(
            format!("已将 {} 切换为{strategy_label}", self.pool_label(pool)),
            StatusTone::Neutral,
        );
        true
    }

    /// 从密钥池移除单把密钥（由二次点击确认后调用）。
    pub fn remove_pool_key(&mut self, plugin: &str, pool: &str, key_id: u64) -> bool {
        let Some(kp) = self
            .keypools
            .iter_mut()
            .find(|p| p.plugin == plugin && p.pool == pool)
        else {
            return false;
        };
        let before = kp.keys.len();
        kp.keys.retain(|k| k.id != key_id);
        if kp.keys.len() == before {
            return false;
        }
        self.key_meta
            .remove(&(plugin.to_string(), pool.to_string(), key_id));
        self.mark_event_lit(format!("pool:{pool}"));
        self.show_toast(
            format!("已移除密钥（{}，编号 {key_id}）", self.pool_label(pool)),
            StatusTone::Neutral,
        );
        true
    }

    /// 判断离线演示模式当前是否开启了 429 限流故障转移模拟。
    pub fn is_demo_429_simulated(&self) -> bool {
        if !self.is_demo() {
            return false;
        }
        let Some(pool) = self
            .find_pool("anthropic")
            .or_else(|| self.keypools.first())
        else {
            return false;
        };
        pool.keys.iter().any(|k| {
            let disabled = self
                .key_meta(&pool.plugin, &pool.pool, k.id)
                .is_some_and(|m| m.disabled);
            !disabled && key_health_status(k) == NodeStatus::Warn
        })
    }

    /// 离线演示模式按需切换 Anthropic 主密钥在健康与 429 冷却之间的状态（不污染默认启动态）。
    pub fn toggle_demo_429_simulation(&mut self) -> bool {
        if !self.is_demo() {
            return false;
        }
        let Some(pool_ix) = self
            .keypools
            .iter()
            .position(|p| p.pool == "anthropic")
            .or_else(|| {
                self.keypools.iter().position(|p| {
                    p.keys.iter().any(|k| {
                        !self
                            .key_meta
                            .get(&(p.plugin.clone(), p.pool.clone(), k.id))
                            .is_some_and(|m| m.disabled)
                    })
                })
            })
        else {
            return false;
        };

        let plugin = self.keypools[pool_ix].plugin.clone();
        let pool_name = self.keypools[pool_ix].pool.clone();
        let strategy = self.keypools[pool_ix].strategy.clone();
        let pool_label = self.pool_label(&pool_name);

        let target_key_ix = self.keypools[pool_ix]
            .keys
            .iter()
            .enumerate()
            .filter(|(_, k)| {
                !self
                    .key_meta
                    .get(&(plugin.clone(), pool_name.clone(), k.id))
                    .is_some_and(|m| m.disabled)
            })
            .min_by_key(|(_, k)| (k.priority, k.id))
            .map(|(ix, _)| ix);

        let Some(target_key_ix) = target_key_ix else {
            return false;
        };

        let target_key_id = self.keypools[pool_ix].keys[target_key_ix].id;
        let currently_limited =
            key_health_status(&self.keypools[pool_ix].keys[target_key_ix]) == NodeStatus::Warn;

        if currently_limited {
            let key = &mut self.keypools[pool_ix].keys[target_key_ix];
            key.health = "healthy".to_string();
            key.cooldown_secs = None;
            let meta = self
                .key_meta
                .entry((plugin.clone(), pool_name.clone(), target_key_id))
                .or_default();
            meta.last_error = None;
        } else {
            let key = &mut self.keypools[pool_ix].keys[target_key_ix];
            key.health = "cooldown".to_string();
            key.cooldown_secs = Some(42);
            let meta = self
                .key_meta
                .entry((plugin.clone(), pool_name.clone(), target_key_id))
                .or_default();
            meta.last_error = Some(format!("{pool_label} 返回 429，请求已切换至备用密钥"));
        }

        // 重新同步该密钥池的主承接标记（failover 切至下一个健康备用，round_robin 保持健康密钥均活跃）
        let is_failover = strategy.eq_ignore_ascii_case("failover");
        let next_primary_id = if is_failover {
            self.keypools[pool_ix]
                .keys
                .iter()
                .filter(|k| {
                    !self
                        .key_meta
                        .get(&(plugin.clone(), pool_name.clone(), k.id))
                        .is_some_and(|m| m.disabled)
                        && key_health_status(k) == NodeStatus::Neutral
                })
                .min_by_key(|k| (k.priority, k.id))
                .map(|k| k.id)
        } else {
            None
        };
        for k in &self.keypools[pool_ix].keys {
            let entry = self
                .key_meta
                .entry((plugin.clone(), pool_name.clone(), k.id))
                .or_default();
            entry.is_primary_active = if is_failover {
                next_primary_id == Some(k.id)
            } else {
                !entry.disabled && key_health_status(k) == NodeStatus::Neutral
            };
        }

        self.mark_event_lit(format!("pool:{pool_name}"));
        if currently_limited {
            self.show_toast(
                format!("已关闭 429 限流模拟：{pool_label} 主密钥已恢复正常"),
                StatusTone::Live,
            );
        } else {
            self.show_toast(
                format!("已开启 429 限流模拟：{pool_label} 主密钥冷却中，请求已切换至备用"),
                StatusTone::Warn,
            );
        }
        true
    }

    /// 演示模式立即刷新供应商配额，微调配额占用与延迟以驱动游标刻度尺弹簧并点亮 `live` 事件。
    pub fn refresh_quotas_demo(&mut self) {
        const USAGE_DELTAS: [f64; 6] = [4.0, 5.0, -3.0, 4.0, -6.0, -4.0];
        const LATENCY_DELTAS: [i64; 6] = [-8, 12, -6, 9, -11, 4];

        self.provider_quotas_loading = false;
        let now_secs = self.now_ms() / 1000;
        self.provider_quotas.fetched_at = now_secs;
        let step = self.demo_quota_refresh_seq as usize;
        self.demo_quota_refresh_seq = self.demo_quota_refresh_seq.wrapping_add(1);

        let ids: Vec<String> = self
            .provider_quotas
            .entries
            .iter_mut()
            .enumerate()
            .map(|(ix, entry)| {
                if entry.latency_ms > 0 {
                    let delta = LATENCY_DELTAS[(step + ix) % LATENCY_DELTAS.len()];
                    let next = (entry.latency_ms as i64 + delta).clamp(48, 420) as u64;
                    entry.latency_ms = next;
                }
                if entry.status == zenpie_api::ProviderQuotaStatus::Ok
                    && let Some(snapshot) = entry.quota.as_mut()
                {
                    let delta = USAGE_DELTAS[(step + ix) % USAGE_DELTAS.len()];
                    for window in &mut snapshot.windows {
                        if let Some(used_pct) = window.usage_percent
                            && (0.0..=100.0).contains(&used_pct)
                        {
                            let mut next_pct = (used_pct + delta).clamp(4.0, 96.0);
                            if (next_pct - used_pct).abs() < 0.1 {
                                next_pct = (used_pct - delta).clamp(4.0, 96.0);
                            }
                            let rounded_pct = (next_pct * 10.0).round() / 10.0;
                            window.usage_percent = Some(rounded_pct);
                            if let Some(limit) = window.limit
                                && limit > 0.0
                            {
                                let next_used =
                                    ((limit * rounded_pct / 100.0) * 100.0).round() / 100.0;
                                window.used = Some(next_used);
                            }
                        }
                    }
                    if snapshot.currency.as_deref() == Some("usd")
                        && snapshot.balance.is_some()
                        && let Some(first) = snapshot.windows.first()
                        && let (Some(used), Some(limit)) = (first.used, first.limit)
                        && limit > 0.0
                    {
                        let next_bal = (limit - used).max(0.0);
                        snapshot.balance = Some(next_bal);
                        snapshot.display = Some(format!("${next_bal:.2}"));
                    }
                }
                entry.provider_id.clone()
            })
            .collect();
        self.mark_event_lit("quotas");
        for id in ids {
            self.mark_event_lit(format!("quota:{id}"));
        }
        self.show_toast("已刷新供应商配额", StatusTone::Live);
    }

    /// 演示模式立即刷新供应商模型目录并点亮 `live` 事件时间戳。
    pub fn refresh_models_demo(&mut self) {
        self.provider_models_refreshing = false;
        let now_secs = self.now_ms() / 1000;
        self.provider_models.updated_at = now_secs;
        for entry in &mut self.provider_models.providers {
            entry.fetched_at = now_secs;
        }
        self.mark_event_lit("models");
        self.show_toast("已刷新供应商模型目录", StatusTone::Live);
    }

    /// 切换指定供应商下某个模型的启用状态，并返回同步到后端所需的 [`UpdateProviderModelsSelectionRequest`]。
    pub fn set_provider_model_enabled(
        &mut self,
        plugin_id: &str,
        provider_id: &str,
        model_id: &str,
        enabled: bool,
    ) -> Option<UpdateProviderModelsSelectionRequest> {
        let entry = self
            .provider_models
            .providers
            .iter_mut()
            .find(|p| p.plugin_id == plugin_id && p.provider_id == provider_id)?;
        let item = entry.models.iter_mut().find(|m| m.id == model_id)?;
        item.enabled = enabled;
        entry.enabled_count = entry.models.iter().filter(|m| m.enabled).count();

        let disabled: Vec<String> = entry
            .models
            .iter()
            .filter(|m| !m.enabled)
            .map(|m| m.id.clone())
            .collect();
        let req = UpdateProviderModelsSelectionRequest {
            plugin_id: plugin_id.to_string(),
            provider_id: provider_id.to_string(),
            mode: "all".to_string(),
            enabled: Vec::new(),
            disabled,
        };

        self.mark_event_lit(format!("provider:{provider_id}"));
        let verb = if enabled {
            "已启用模型"
        } else {
            "已停用模型"
        };
        self.show_toast(format!("{verb} {model_id}"), StatusTone::Neutral);
        Some(req)
    }

    /// 更新单个 Agent 的接管模式或分维度同步策略。
    pub fn save_agent_sync_policy(
        &mut self,
        plugin_or_agent_id: &str,
        policy: AgentSyncPolicy,
    ) -> bool {
        let norm = normalize_agent_id(plugin_or_agent_id);
        let Some(agent) = self
            .agents
            .iter_mut()
            .find(|a| a.agent_id == norm || a.plugin_id == plugin_or_agent_id)
        else {
            return false;
        };
        let agent_name = agent.name.clone();
        let agent_id = agent.agent_id.clone();
        agent.policy = policy;
        agent.pending_sync = true;
        self.recompute_pending_assignments();
        self.mark_event_lit(format!("agent:{agent_id}"));
        self.show_toast(format!("已更新 {agent_name} 同步策略"), StatusTone::Neutral);
        true
    }

    /// 更新全局及按 Agent 模型策略。
    pub fn save_model_policy(&mut self, policy: ModelPolicyDto) {
        self.model_policy = policy;
        self.mark_event_lit("model_policy");
        self.show_toast("已保存模型上下文与推理策略", StatusTone::Neutral);
    }

    /// 更新协议转换配置。
    pub fn save_protocol(&mut self, config: ProtocolConfig) {
        self.protocol_status.config = config;
        self.mark_event_lit("protocol");
        self.show_toast("已保存协议转换配置", StatusTone::Neutral);
    }

    /// 更新内置路由器配置。
    pub fn save_router_config(&mut self, config: RouterConfigDto) {
        self.router_config = config;
        self.mark_event_lit("router");
        self.show_toast("已保存模型路由配置", StatusTone::Neutral);
    }

    /// 启停 MCP 核心服务。
    pub fn set_mcp_enabled(&mut self, enabled: bool) {
        self.mcp_config.enabled = enabled;
        if let Some(status) = self.gateway_status.as_mut() {
            status.mcp_enabled = enabled;
        }
        self.mark_event_lit("hub:mcp");
        let label = if enabled {
            "已启用 MCP 核心服务"
        } else {
            "已停用 MCP 核心服务"
        };
        self.show_toast(label, StatusTone::Neutral);
    }

    /// 启停 Skills 核心服务。
    pub fn set_skills_enabled(&mut self, enabled: bool) {
        if let Some(status) = self.gateway_status.as_mut() {
            status.skills_enabled = enabled;
        }
        self.mark_event_lit("hub:skills");
        let label = if enabled {
            "已启用 Skills 核心服务"
        } else {
            "已停用 Skills 核心服务"
        };
        self.show_toast(label, StatusTone::Neutral);
    }

    /// 演示模式测试指定远程 MCP 服务连通性，并点亮 1.4s `live` 延迟读数。
    pub fn test_mcp_server_demo(&mut self, server_id: &str) -> Option<McpServerTestResult> {
        let server = self.mcp_servers.iter().find(|s| s.id == server_id)?;
        let label = server.label.clone();
        let latency_ms = 92 + ((server_id.len() as u64) * 11) % 140;
        let result = McpServerTestResult {
            id: server_id.to_string(),
            ok: true,
            tool_count: Some(6 + (server_id.len() % 5)),
            latency_ms,
            message: Some(format!("{label} 连接正常（{latency_ms}ms）")),
        };
        self.mcp_test_results
            .insert(server_id.to_string(), result.clone());
        self.mark_event_lit(format!("mcp:{server_id}"));
        self.show_toast(
            format!("{label} 连接正常（{latency_ms}ms）"),
            StatusTone::Live,
        );
        Some(result)
    }

    /// 移除指定远程 MCP 服务（由二次点击确认后调用）。
    pub fn delete_mcp_server(&mut self, server_id: &str) -> bool {
        let before = self.mcp_servers.len();
        self.mcp_servers.retain(|s| s.id != server_id);
        self.mcp_config.servers.retain(|s| s.id != server_id);
        self.mcp_config.assignments.retain(|a| a.id != server_id);
        self.matrix_rows
            .retain(|r| !(r.capability == Capability::Mcp && r.assignment.id == server_id));
        self.mcp_test_results.remove(server_id);
        self.capabilities_selected_ids.retain(|id| id != server_id);
        if self.capabilities_selected_ids.is_empty() {
            self.capabilities_drawer_open = false;
        }
        self.synced_assignments
            .retain(|(_, cap, tid), _| !(*cap == Capability::Mcp && tid == server_id));
        self.recompute_pending_assignments();

        if self.mcp_servers.len() < before {
            self.show_toast(format!("已移除 MCP 服务 {server_id}"), StatusTone::Neutral);
            true
        } else {
            false
        }
    }

    /// 保存联网搜索源配置。
    pub fn save_search_config(&mut self, search: SearchConfigDto) {
        self.mcp_search = search.clone();
        self.mcp_config.search = search;
        self.mark_event_lit("mcp:search");
        self.show_toast("已保存联网搜索源配置", StatusTone::Neutral);
    }

    /// 保存全局规则文本（并标记启用同步规则的已接管 Agent 为待写入）。
    pub fn save_global_rules_local(&mut self, content: String) {
        let changed = content != self.synced_global_rules_content;
        self.global_rules.bytes = content.len();
        self.global_rules.exists = true;
        self.global_rules.content = content;
        if changed {
            for agent in &mut self.agents {
                if agent.is_managed() && agent.policy.sync_rules {
                    agent.pending_sync = true;
                }
            }
            self.recompute_pending_assignments();
        }
        self.mark_event_lit("rules");
        self.show_toast("已保存全局指令（AGENTS.md）", StatusTone::Neutral);
    }

    /// 保存桌面端本地偏好配置。
    pub fn save_prefs(&mut self, prefs: DesktopPrefs) {
        self.prefs = prefs;
    }
}
