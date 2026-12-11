//! 模型页密钥增改/轮换/优先级调整、供应商主模型绑定与高级路由抽屉（`DesktopModel`）。

use std::collections::BTreeSet;

use zenpie_api::{AddPoolKeyRequest, ModelPolicyDto, RouterConfigDto, UpdatePoolKeyRequest};

use super::mask_pool_secret;
use crate::agent_sync::AgentSyncPolicy;
use crate::demo::normalize_agent_id;
use crate::ui::components::StatusTone;
use crate::ui::shell::NavTab;
use crate::ui::state::DesktopModel;

impl DesktopModel {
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
}
