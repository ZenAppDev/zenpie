//! `DesktopModel` 同步 Diff 生命周期、二次确认危险操作、1.4s 事件亮起与提示条。

use std::collections::BTreeMap;

use zenpie_agent::Preview;

use super::helpers::{apply_agent_visibility, sync_mcp_config_assignment};
use super::{
    DangerAction, DangerClickOutcome, DemoRollbackSnapshot, DesktopModel, EVENT_LIT_DURATION_MS,
    LastAppliedSyncNotice, SyncDiffSession, ToastMessage,
};
use crate::agent_sync::{AgentOwnershipMode, AgentSyncPolicy};
use crate::demo::normalize_agent_id;
use crate::matrix::Capability;
use crate::ui::components::StatusTone;

impl DesktopModel {
    // ---------------------------------------------------------------- Sync Diff 生命周期（Plan -> Preview -> Apply -> Rollback）

    /// 启动单个 Agent 的配置同步预览（`is_unsync = false`）或解绑预览（`is_unsync = true`）。
    ///
    /// - 演示模式：立即生成包含最新变更的 [`Preview`] 与 [`PreviewDiff`] 并打开 `sync_diff_modal`；
    /// - 实时模式：将 `sync_diff_modal` 置为 `loading = true`，返回 `(plugin_id, policy)` 由 `DesktopStore` 发送后端命令。
    pub fn begin_plan_agent_sync(
        &mut self,
        agent_or_plugin_id: &str,
        is_unsync: bool,
    ) -> Option<(String, AgentSyncPolicy)> {
        let agent = self.find_agent(agent_or_plugin_id)?.clone();
        self.pending_danger_confirm = None;

        if self.is_demo() {
            let preview = self.build_demo_preview(&agent, is_unsync);
            self.sync_diff_modal = Some(SyncDiffSession::ready(
                agent.agent_id.clone(),
                agent.plugin_id.clone(),
                agent.name.clone(),
                preview,
                is_unsync,
            ));
        } else {
            self.sync_diff_modal = Some(SyncDiffSession::loading(
                agent.agent_id.clone(),
                agent.plugin_id.clone(),
                agent.name.clone(),
                is_unsync,
            ));
        }

        Some((agent.plugin_id, agent.policy))
    }

    /// 接收后端推送的 `Update::AgentPreview`，填充或打开同步 Diff 模态。
    pub fn receive_agent_preview(&mut self, plugin_id: &str, preview: Preview) {
        let (agent_id, agent_name, is_unsync) = match self.find_agent(plugin_id) {
            Some(a) => (
                a.agent_id.clone(),
                a.name.clone(),
                self.sync_diff_modal
                    .as_ref()
                    .is_some_and(|m| m.plugin_id == plugin_id && m.is_unsync),
            ),
            None => (
                normalize_agent_id(plugin_id),
                plugin_id.to_string(),
                self.sync_diff_modal
                    .as_ref()
                    .is_some_and(|m| m.plugin_id == plugin_id && m.is_unsync),
            ),
        };
        self.sync_diff_modal = Some(SyncDiffSession::ready(
            agent_id,
            plugin_id.to_string(),
            agent_name,
            preview,
            is_unsync,
        ));
    }

    /// 演示模式确认写入当前 `sync_diff_modal`：保存回滚快照、更新已落盘基线、清空待写入数并关闭模态。
    pub fn apply_current_sync_diff_demo(&mut self) -> Option<String> {
        let session = self.sync_diff_modal.clone()?;
        if !session.is_ready_to_apply() {
            return None;
        }
        let norm_agent = normalize_agent_id(&session.agent_id);
        let agent = self.find_agent(&norm_agent)?.clone();

        // 捕获当前落盘基线与策略用于一键回滚
        let mut previous_synced = BTreeMap::new();
        let mut previous_desired = BTreeMap::new();
        for row in &self.matrix_rows {
            if !self
                .eligibility
                .check(&norm_agent, row.capability, &row.assignment.id)
                .is_eligible()
            {
                continue;
            }
            let key = (
                norm_agent.clone(),
                row.capability,
                row.assignment.id.clone(),
            );
            let desired = row.assignment.visible_to(Some(&norm_agent));
            let synced = self
                .synced_assignments
                .get(&key)
                .copied()
                .unwrap_or(desired);
            previous_synced.insert((row.capability, row.assignment.id.clone()), synced);
            previous_desired.insert((row.capability, row.assignment.id.clone()), desired);
        }

        let snapshot_id = format!("snap-{}-{:03}", norm_agent, self.demo_snapshot_seq);
        self.demo_snapshot_seq += 1;

        self.demo_rollback_snapshots.insert(
            (norm_agent.clone(), snapshot_id.clone()),
            DemoRollbackSnapshot {
                previous_snapshot: agent.last_snapshot.clone(),
                previous_policy: agent.policy.clone(),
                previous_synced_policy: self.synced_policies.get(&norm_agent).cloned(),
                previous_synced,
                previous_desired,
            },
        );

        if session.is_unsync {
            if let Some(target) = self.agents.iter_mut().find(|a| a.agent_id == norm_agent) {
                target.policy.mode = AgentOwnershipMode::Private;
                target.last_snapshot = Some(snapshot_id.clone());
                target.pending_sync = false;
                self.synced_policies
                    .insert(norm_agent.clone(), target.policy.clone());
            }
            // 解绑后将该 Agent 的已落盘标记清零
            for row in &self.matrix_rows {
                let key = (
                    norm_agent.clone(),
                    row.capability,
                    row.assignment.id.clone(),
                );
                self.synced_assignments.insert(key, false);
            }
        } else {
            self.mark_agent_synced_baseline(&norm_agent, Some(snapshot_id.clone()));
        }

        self.demo_previews.remove(&session.plugin_id);
        self.sync_diff_modal = None;
        self.recompute_pending_assignments();
        if self.dirty_agents_summary().is_empty() {
            self.synced_global_rules_content = self.global_rules.content.clone();
        }
        self.last_applied_sync = Some(LastAppliedSyncNotice {
            agent_id: norm_agent.clone(),
            plugin_id: session.plugin_id.clone(),
            agent_name: session.agent_name.clone(),
            snapshot_id: snapshot_id.clone(),
            is_unsync: session.is_unsync,
            applied_at_ms: self.now_ms(),
        });
        self.mark_event_lit(format!("agent:{norm_agent}"));

        let action = if session.is_unsync {
            "已解除接管"
        } else {
            "已写入配置"
        };
        self.show_toast(
            format!("{action}：{}（快照 {snapshot_id}）", session.agent_name),
            StatusTone::Live,
        );
        // 若仍有其他待写入 Agent，无缝切至下一位供连续审阅
        let _ = self.advance_sync_diff_to_next_dirty_agent();
        Some(snapshot_id)
    }

    /// 演示模式一键回滚指定 Agent 至目标快照（`snapshot_id` 为 `None` 时取该 Agent 最近一次快照）。
    pub fn rollback_agent_sync_demo(
        &mut self,
        agent_or_plugin_id: &str,
        snapshot_id: Option<&str>,
    ) -> bool {
        let norm_agent = normalize_agent_id(agent_or_plugin_id);
        let target_snapshot = snapshot_id.map(ToString::to_string).or_else(|| {
            self.find_agent(&norm_agent)
                .and_then(|a| a.last_snapshot.clone())
        });
        let Some(target_snapshot) = target_snapshot else {
            return false;
        };

        let Some(record) = self
            .demo_rollback_snapshots
            .remove(&(norm_agent.clone(), target_snapshot.clone()))
        else {
            return false;
        };

        let eligible_managed_all: Vec<String> = self
            .agents
            .iter()
            .filter(|a| a.is_managed())
            .map(|a| a.agent_id.clone())
            .collect();

        // 恢复该 Agent 的矩阵分配与已落盘基线
        for row in &mut self.matrix_rows {
            let key = (row.capability, row.assignment.id.clone());
            if let Some(&prev_desired) = record.previous_desired.get(&key) {
                let eligible_for_row: Vec<String> = eligible_managed_all
                    .iter()
                    .filter(|aid| {
                        self.eligibility
                            .check(aid, row.capability, &row.assignment.id)
                            .is_eligible()
                    })
                    .cloned()
                    .collect();
                apply_agent_visibility(
                    &mut row.assignment,
                    &norm_agent,
                    prev_desired,
                    &eligible_for_row,
                );
                if row.capability == Capability::Mcp {
                    sync_mcp_config_assignment(&mut self.mcp_config, &row.assignment);
                }
            }
            if let Some(&prev_synced) = record.previous_synced.get(&key) {
                self.synced_assignments.insert(
                    (
                        norm_agent.clone(),
                        row.capability,
                        row.assignment.id.clone(),
                    ),
                    prev_synced,
                );
            }
        }

        let agent_name =
            if let Some(agent) = self.agents.iter_mut().find(|a| a.agent_id == norm_agent) {
                agent.policy = record.previous_policy;
                agent.last_snapshot = record.previous_snapshot;
                agent.name.clone()
            } else {
                norm_agent.clone()
            };
        if let Some(prev_synced_policy) = record.previous_synced_policy {
            self.synced_policies
                .insert(norm_agent.clone(), prev_synced_policy);
        }

        self.recompute_pending_assignments();
        self.mark_event_lit(format!("agent:{norm_agent}"));
        self.show_toast(
            format!("已回滚 {agent_name} 配置（快照 {target_snapshot}）"),
            StatusTone::Neutral,
        );
        true
    }

    /// 关闭同步 Diff 确认模态。
    pub fn close_sync_diff_modal(&mut self) {
        self.sync_diff_modal = None;
    }

    // ---------------------------------------------------------------- 二次确认危险操作

    /// 触发不可逆操作的两段点击确认：
    /// - 若当前未武装或武装的是其他动作：记录本次动作并返回 [`DangerClickOutcome::Armed`]；
    /// - 若再次点击同一个已武装动作：清空待确认态并返回 [`DangerClickOutcome::Confirmed`]。
    pub fn trigger_danger_action(&mut self, action: DangerAction) -> DangerClickOutcome {
        if self.pending_danger_confirm.as_ref() == Some(&action) {
            self.pending_danger_confirm = None;
            DangerClickOutcome::Confirmed(action)
        } else {
            self.pending_danger_confirm = Some(action.clone());
            DangerClickOutcome::Armed(action)
        }
    }

    /// 检查指定危险动作是否正处于二次点击待命态。
    pub fn is_danger_armed(&self, action: &DangerAction) -> bool {
        self.pending_danger_confirm.as_ref() == Some(action)
    }

    /// 清除当前待确认的危险动作。
    pub fn clear_danger_confirm(&mut self) {
        self.pending_danger_confirm = None;
    }

    // ---------------------------------------------------------------- 事件亮起（1.4s）与提示条

    /// 记录指定业务键发生了一次真实事件（此后 1.4 秒内以 `live` 色高亮并褪回中性色）。
    pub fn mark_event_lit(&mut self, key: impl Into<String>) {
        let now = self.now_ms();
        self.event_lit.insert(key.into(), now);
    }

    /// 检查指定业务键在 `now_ms` 时刻是否仍处于 1.4 秒事件亮起窗口内。
    pub fn is_event_lit(&self, key: &str, now_ms: u64) -> bool {
        self.event_lit
            .get(key)
            .is_some_and(|&ts| now_ms >= ts && now_ms.saturating_sub(ts) < EVENT_LIT_DURATION_MS)
    }

    /// 返回指定业务键在 `now_ms` 时刻的 `live` 亮起强度（`1.0` 刚触发 → `0.0` 满 1.4s 褪回中性色）。
    pub fn event_lit_intensity(&self, key: &str, now_ms: u64) -> f32 {
        let Some(&ts) = self.event_lit.get(key) else {
            return 0.0;
        };
        if now_ms < ts {
            return 0.0;
        }
        let elapsed = now_ms.saturating_sub(ts);
        if elapsed >= EVENT_LIT_DURATION_MS {
            return 0.0;
        }
        1.0 - (elapsed as f32 / EVENT_LIT_DURATION_MS as f32)
    }

    /// 清理已超过 1.4 秒的事件亮起记录。
    pub fn prune_expired_event_lit(&mut self, now_ms: u64) {
        self.event_lit
            .retain(|_, ts| now_ms >= *ts && now_ms.saturating_sub(*ts) < EVENT_LIT_DURATION_MS);
    }

    /// 显示底部确认提示条并返回其快照。
    pub fn show_toast(&mut self, message: impl Into<String>, tone: StatusTone) -> ToastMessage {
        let id = self.next_toast_id;
        self.next_toast_id += 1;
        let toast = ToastMessage::new(id, message, tone, self.now_ms());
        self.toast = Some(toast.clone());
        toast
    }

    /// 手动关闭底部提示条。
    pub fn dismiss_toast(&mut self) {
        self.toast = None;
    }
}
