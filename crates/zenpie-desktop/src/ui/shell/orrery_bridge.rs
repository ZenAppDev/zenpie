//! 天体仪遥测投影、工作台双向悬停桥接与离线演示低频路由定时器。

use std::collections::HashMap;
use std::time::Duration;

use gpui_kit::{App, AsyncApp, Context};

use super::{AppShell, NavTab};
use crate::demo::DEMO_REFERENCE_NOW_MS;
use crate::federation::TraceRow;
use crate::orrery::{AgentOrreryMeta, CameraPose, NodeStatus, OrrerySceneInput, RouteRequest};
use crate::ui::orrery_hero::OrreryCallRecord;
use crate::ui::state::DesktopModel;

/// 天体仪展开态底部展示的真实调用摘要上限。
const MAX_ORRERY_RECENT_CALLS: usize = 3;

/// 离线演示模式专属低频静默路由发射周期（4.6s，与参考原型一致；实时模式永不启用）。
const DEMO_ROUTE_INTERVAL: Duration = Duration::from_millis(4_600);

/// 演示模式合成路由起始 ID，避开真实追踪窗口的低序号。
pub(super) const DEMO_ROUTE_SEQ_START: u64 = 10_000;

/// 将 Unix 毫秒时间戳格式化为确定性 `HH:MM:SS`（UTC 钟面，零 C / 零 unsafe）。
pub(super) fn format_timestamp_hms(epoch_ms: u64) -> String {
    let total_secs = epoch_ms / 1_000;
    let day_secs = total_secs % 86_400;
    let hours = day_secs / 3_600;
    let minutes = (day_secs % 3_600) / 60;
    let seconds = day_secs % 60;
    format!("{hours:02}:{minutes:02}:{seconds:02}")
}

/// 精简模型标识用于天体仪调用日志目标列展示。
fn compact_model_short_label(raw: &str) -> String {
    let trimmed = raw.trim();
    let after_vendor = trimmed.rsplit('/').next().unwrap_or(trimmed);
    after_vendor
        .strip_prefix("claude-")
        .unwrap_or(after_vendor)
        .to_string()
}

/// 计算单条追踪记录在天体仪 4 列调用日志中的目标短标签（工具取服务名，推理取紧凑模型代号）。
fn short_call_target(row: &TraceRow, model: &DesktopModel, is_tool: bool) -> String {
    if is_tool {
        let raw = row.target.trim();
        if !raw.is_empty() && raw != "—" {
            return raw.split('/').next().unwrap_or(raw).to_string();
        }
        return if row.provider.trim().is_empty() {
            "MCP".to_string()
        } else {
            row.provider.clone()
        };
    }
    let raw = row
        .actual_model
        .as_deref()
        .filter(|s| !s.trim().is_empty() && s.trim() != "—")
        .unwrap_or(row.target.as_str())
        .trim();
    if !raw.is_empty() && raw != "—" {
        let after_vendor = raw.rsplit('/').next().unwrap_or(raw);
        return after_vendor
            .strip_prefix("claude-")
            .unwrap_or(after_vendor)
            .to_string();
    }
    if !row.provider.trim().is_empty() {
        model.pool_label(&row.provider)
    } else {
        "—".to_string()
    }
}

/// 从 `DesktopModel` 投影天体仪左下角展示的最近真实调用摘要（最多 3 条，4 列对齐，按时间倒序）。
pub(super) fn build_orrery_call_records(model: &DesktopModel) -> Vec<OrreryCallRecord> {
    let rows = model.trace_rows();
    let mut indices: Vec<usize> = (0..rows.len()).collect();
    indices.sort_by(|&a, &b| rows[b].started_at_ms.cmp(&rows[a].started_at_ms));

    indices
        .into_iter()
        .take(MAX_ORRERY_RECENT_CALLS)
        .map(|ix| {
            let row = &rows[ix];
            let agent_label = model
                .find_agent(&row.agent)
                .map_or_else(|| row.agent.clone(), |a| a.name.clone());
            let is_tool =
                row.kind.eq_ignore_ascii_case("mcp") || row.provider.eq_ignore_ascii_case("mcp");
            let target_label = short_call_target(row, model, is_tool);
            let status = if row.status == 429 || row.hops.iter().any(|h| h.status == Some(429)) {
                NodeStatus::Warn
            } else if row.status >= 500 || row.status == 401 || row.status == 403 {
                NodeStatus::Err
            } else {
                NodeStatus::Neutral
            };
            let mut record = OrreryCallRecord::new(
                row.request_id.clone(),
                agent_label,
                target_label,
                row.total_ms,
                status,
            )
            .with_is_tool(is_tool);
            if row.started_at_ms > 0 {
                record = record.with_timestamp(format_timestamp_hms(row.started_at_ms));
            }
            record
        })
        .collect()
}

/// 提取最近一次具备真实首字耗时记录的 TTFT（毫秒）。
pub(super) fn latest_ttft_ms(model: &DesktopModel) -> Option<u64> {
    model
        .trace_rows()
        .iter()
        .filter(|row| row.ttft_ms.is_some())
        .max_by_key(|row| row.started_at_ms)
        .and_then(|row| row.ttft_ms)
}

/// 聚合天体仪与网关状态浮层展示的 `(可用密钥数, 总密钥数)`（优先统计已激活密钥池）。
pub(super) fn aggregate_key_counts(model: &DesktopModel) -> Option<(usize, usize)> {
    let active = model.active_pools();
    let (avail, total) = if !active.is_empty() {
        active.into_iter().fold((0usize, 0usize), |(a, t), kp| {
            let (ka, kt) = model.pool_available_key_counts(kp);
            (a + ka, t + kt)
        })
    } else {
        model
            .keypools()
            .iter()
            .fold((0usize, 0usize), |(a, t), kp| {
                let (ka, kt) = model.pool_available_key_counts(kp);
                (a + ka, t + kt)
            })
    };
    (total > 0).then_some((avail, total))
}

/// 投影各已接管 Agent 在天体仪上的对象级状态色（与工作台侧栏口径一致）。
fn build_agent_statuses(
    model: &DesktopModel,
    scene: &OrrerySceneInput,
) -> HashMap<String, NodeStatus> {
    let pool_statuses: HashMap<&str, NodeStatus> = scene
        .pools
        .iter()
        .map(|p| (p.id.as_str(), p.status))
        .collect();
    let mut statuses = HashMap::with_capacity(scene.agents.len());
    for agent_input in &scene.agents {
        let mut pool_worst = NodeStatus::Neutral;
        for pid in &agent_input.pool_ids {
            match pool_statuses.get(pid.as_str()).copied() {
                Some(NodeStatus::Err) => {
                    pool_worst = NodeStatus::Err;
                    break;
                }
                Some(NodeStatus::Warn) => pool_worst = NodeStatus::Warn,
                _ => {}
            }
        }
        let has_pending = model.agent_pending_count(&agent_input.id) > 0
            || model
                .find_agent(&agent_input.id)
                .is_some_and(|a| a.pending_sync);
        let status = if pool_worst == NodeStatus::Err {
            NodeStatus::Err
        } else if has_pending || pool_worst == NodeStatus::Warn {
            NodeStatus::Warn
        } else if model.agent_tps(&agent_input.id) > 0.0 {
            NodeStatus::Live
        } else {
            NodeStatus::Neutral
        };
        statuses.insert(agent_input.id.clone(), status);
    }
    statuses
}

/// 投影全部 Agent 的天体仪悬停遥测元数据（TPS / TTFT），供画布悬停与侧栏悬停双向共享。
fn build_agent_metas(model: &DesktopModel) -> HashMap<String, AgentOrreryMeta> {
    model
        .agents()
        .iter()
        .map(|agent| {
            (
                agent.agent_id.clone(),
                AgentOrreryMeta {
                    tps: model.agent_tps(&agent.agent_id),
                    ttft_ms: model.agent_ttft_ms(&agent.agent_id),
                },
            )
        })
        .collect()
}

/// 计算当前选中 Agent 应驱动天体仪游标与 TTFT 读数的基线值。
///
/// - 若存在选中 Agent 且已接管：使用该 Agent 自身的实时 TPS / TTFT；
/// - 若存在选中 Agent 但为不接管态（如 `dsh`）：返回 `(0.0, None)` 使游标静默显示 `—`；
/// - 仅当无选中 Agent 时回退到全局窗口 TPS 与最近 TTFT。
pub(super) fn selected_orrery_telemetry(model: &DesktopModel) -> (f64, Option<u64>) {
    if let Some(agent) = model.selected_agent() {
        if agent.is_managed() {
            (
                model.agent_tps(&agent.agent_id),
                model.agent_ttft_ms(&agent.agent_id).map(u64::from),
            )
        } else {
            (0.0, None)
        }
    } else {
        (model.current_tps(), latest_ttft_ms(model))
    }
}

impl AppShell {
    /// 双向同步工作台侧栏或天体仪画布悬停的 Agent 游标 TPS 与 TTFT 预览。
    pub(super) fn sync_orrery_hover_preview(
        &mut self,
        agent_id: Option<&str>,
        update_conduit_hover: bool,
        cx: &mut Context<Self>,
    ) {
        let (preview_tps, preview_ttft) = match agent_id {
            Some(id) => {
                let model = self.store.read(cx).model();
                (Some(model.agent_tps(id)), model.agent_ttft_ms(id))
            }
            None => (None, None),
        };
        let hovered_owned = agent_id.map(str::to_string);
        self.orrery.update(cx, |hero, cx| {
            if update_conduit_hover {
                hero.set_hovered_agent(hovered_owned, cx);
            }
            hero.set_preview_tps(preview_tps, cx);
            hero.set_preview_ttft(preview_ttft, cx);
        });
    }

    /// 工作台发生滚动/展开模型选择器/勾选工具时，若天体仪处于展开态则平滑收起至 86px 操作态。
    pub(super) fn collapse_orrery_if_expanded(&mut self, cx: &mut Context<Self>) {
        if self.orrery.read(cx).pose() == CameraPose::Expanded {
            self.orrery.update(cx, |hero, cx| {
                hero.set_pose(CameraPose::Operational, cx);
            });
        }
    }

    /// 合并离线演示实时合成调用记录与追踪窗口记录，去重并限制至最近 3 条。
    ///
    /// 当本机 Agent 尚未探测（`!model.is_agents_probed()`）时严格抑制演示调用流，保持首屏安静。
    fn combined_recent_calls(&self, model: &DesktopModel) -> Vec<OrreryCallRecord> {
        if self.options.effective_demo_mode().is_some() && !model.is_agents_probed() {
            return Vec::new();
        }
        let mut combined = Vec::with_capacity(MAX_ORRERY_RECENT_CALLS);
        for rec in &self.demo_call_records {
            if combined.len() >= MAX_ORRERY_RECENT_CALLS {
                break;
            }
            combined.push(rec.clone());
        }
        for rec in build_orrery_call_records(model) {
            if combined.len() >= MAX_ORRERY_RECENT_CALLS {
                break;
            }
            if !combined.iter().any(|existing| existing.id == rec.id) {
                combined.push(rec);
            }
        }
        combined
    }

    pub(super) fn sync_orrery_from_store(
        &mut self,
        seed_initial_routes: bool,
        cx: &mut Context<Self>,
    ) {
        let (
            scene,
            tps,
            ttft_ms,
            key_counts,
            agent_statuses,
            agent_metas,
            recent_calls,
            initial_routes,
        ) = {
            let model = self.store.read(cx).model();
            let scene = model.orrery_scene_input();
            let agent_statuses = build_agent_statuses(model, &scene);
            let agent_metas = build_agent_metas(model);
            let (tps, ttft_ms) = selected_orrery_telemetry(model);
            let initial_routes =
                if seed_initial_routes && (!model.is_demo() || model.is_agents_probed()) {
                    model
                        .recent_orrery_routes()
                        .into_iter()
                        .rev()
                        .take(1)
                        .collect()
                } else {
                    Vec::new()
                };
            (
                scene,
                tps,
                ttft_ms,
                aggregate_key_counts(model),
                agent_statuses,
                agent_metas,
                self.combined_recent_calls(model),
                initial_routes,
            )
        };

        self.orrery.update(cx, |hero, cx| {
            hero.sync_scene(&scene, cx);
            hero.set_agent_metas(agent_metas, cx);
            hero.set_tps(tps, cx);
            hero.set_ttft_ms(ttft_ms, cx);
            match key_counts {
                Some((avail, total)) => hero.set_key_counts(avail, total, cx),
                None => hero.clear_key_counts(cx),
            }
            hero.set_agent_statuses(agent_statuses, cx);
            hero.set_recent_calls(recent_calls, cx);
            for route in initial_routes {
                hero.launch_route(route, cx);
            }
        });
    }

    /// 离线演示模式下判定低频演示路由定时器当前是否应暂停发射。
    fn is_demo_route_paused(&self, cx: &App) -> bool {
        let model = self.store.read(cx).model();
        !model.is_agents_probed()
            || model.active_tab != NavTab::Workbench
            || model.is_runtime_console_open()
            || self.effective_reduced_motion(cx)
            || self.orrery.read(cx).is_reduced_motion()
            || model.command_palette_open
            || model.sync_diff_modal.is_some()
            || model.system_drawer.is_some()
    }

    /// 仅在 `--demo` 模式下启动 4.6s 低频平静演示路由定时器（实时模式严格永不启用）。
    pub(super) fn ensure_demo_route_timer(&mut self, cx: &mut Context<Self>) {
        if !self.is_demo_mode(cx) {
            self.demo_route_task = None;
            return;
        }
        if self.demo_route_task.is_some() {
            return;
        }
        self.demo_route_task = Some(cx.spawn(async move |this, cx: &mut AsyncApp| {
            loop {
                cx.background_executor().timer(DEMO_ROUTE_INTERVAL).await;
                let keep_going = this
                    .update(cx, |shell, cx| {
                        if !shell.is_demo_mode(cx) {
                            shell.demo_route_task = None;
                            return false;
                        }
                        if !shell.is_demo_route_paused(cx) {
                            let _ = shell.emit_demo_route(None, None, cx);
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));
    }

    /// 仅在离线演示模式下向天体仪发射一条真实路由光点并同步更新调用日志。
    pub(super) fn emit_demo_route(
        &mut self,
        preferred_agent_id: Option<&str>,
        preferred_tool_id: Option<&str>,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.is_demo_mode(cx) || !self.store.read(cx).model().is_agents_probed() {
            return false;
        }
        let next_seq = self.demo_route_seq.saturating_add(1);
        let built = {
            let model = self.store.read(cx).model();
            let scene = model.orrery_scene_input();
            let managed: Vec<_> = scene
                .agents
                .iter()
                .filter(|a| a.takeover.is_managed() && !a.pool_ids.is_empty())
                .collect();
            if managed.is_empty() {
                None
            } else {
                let agent = preferred_agent_id
                    .and_then(|target| {
                        managed
                            .iter()
                            .copied()
                            .find(|a| a.id.eq_ignore_ascii_case(target))
                    })
                    .unwrap_or_else(|| {
                        let picked = managed[self.demo_route_cursor % managed.len()];
                        self.demo_route_cursor = self.demo_route_cursor.wrapping_add(1);
                        picked
                    });
                let pool_id = agent.pool_ids[0].clone();
                let tool_id = match preferred_tool_id {
                    Some(tid) => {
                        let known = scene.tools.iter().any(|t| t.id == tid)
                            || agent.enabled_tool_ids.iter().any(|t| t == tid);
                        known.then(|| tid.to_string())
                    }
                    None => {
                        if next_seq % 3 == 1 && !agent.enabled_tool_ids.is_empty() {
                            let idx = (next_seq as usize) % agent.enabled_tool_ids.len();
                            Some(agent.enabled_tool_ids[idx].clone())
                        } else {
                            None
                        }
                    }
                };
                let status = scene
                    .pools
                    .iter()
                    .find(|p| p.id == pool_id)
                    .map_or(NodeStatus::Neutral, |p| p.status);
                let agent_meta = model.find_agent(&agent.id);
                let agent_label = agent_meta
                    .map(|a| a.name.clone())
                    .unwrap_or_else(|| agent.label.clone());
                let target_label = if let Some(ref tid) = tool_id {
                    tid.clone()
                } else {
                    agent_meta
                        .and_then(|a| a.policy.default_model.as_deref())
                        .map(compact_model_short_label)
                        .unwrap_or_else(|| model.pool_label(&pool_id))
                };
                let latency_ms = if tool_id.is_some() {
                    148
                } else {
                    model.agent_ttft_ms(&agent.id).map_or(42, u64::from)
                };
                let ts_ms = DEMO_REFERENCE_NOW_MS
                    .saturating_add(next_seq.saturating_sub(DEMO_ROUTE_SEQ_START) * 4_600);
                let request_id = format!("demo-route-{next_seq}");
                let record = OrreryCallRecord::new(
                    request_id.clone(),
                    agent_label.clone(),
                    target_label.clone(),
                    latency_ms,
                    status,
                )
                .with_is_tool(tool_id.is_some())
                .with_timestamp(format_timestamp_hms(ts_ms));
                let request = RouteRequest {
                    id: next_seq,
                    agent_id: agent.id.clone(),
                    pool_id: pool_id.clone(),
                    tool_id: tool_id.clone(),
                    status,
                };
                Some((
                    request,
                    record,
                    (
                        request_id,
                        agent_label,
                        target_label,
                        pool_id,
                        latency_ms,
                        tool_id.is_some(),
                        status == NodeStatus::Warn,
                        ts_ms,
                    ),
                ))
            }
        };

        let Some((
            request,
            record,
            (req_id, agent_lbl, target_lbl, pool_id, latency_ms, is_tool, is_warn, ts_ms),
        )) = built
        else {
            return false;
        };
        self.demo_route_seq = next_seq;
        let launched = self
            .orrery
            .update(cx, |hero, cx| hero.launch_route(request, cx));
        if launched {
            self.store.update(cx, |s, cx| {
                s.record_demo_synthetic_trace(
                    req_id, agent_lbl, target_lbl, pool_id, latency_ms, is_tool, is_warn, ts_ms, cx,
                );
            });
            self.demo_call_records.insert(0, record);
            self.demo_call_records.truncate(MAX_ORRERY_RECENT_CALLS);
            let recent = self.combined_recent_calls(self.store.read(cx).model());
            self.orrery.update(cx, |hero, cx| {
                hero.set_recent_calls(recent, cx);
            });
        }
        launched
    }
}
