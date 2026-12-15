//! 实时在途请求阶段、插件化用量统计与单条请求上下文拆解状态（供总览流转图、用量页与详情抽屉共享）。

use std::collections::VecDeque;

use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{
    FlowMetricsDto, InFlightRequest, RequestPhase, TraceDetailDto, TracePreviewDto, UsageStatusDto,
    UsageSummaryDto,
};

use crate::federation::TraceRow;
use crate::session::Command;
use crate::ui::usage::context_card::{ContextCardState, ContextPreviewState};

/// 最近终态请求缓存上限（供 `FlowEngine` 触发 `0.8s` 干净淡出并阻止陈旧快照回魂）。
const RECENT_TERMINAL_CAP: usize = 64;

/// 最近结束的请求终态快照（供流转图触发短退出动效，并让超快完成的 MCP 工具调用可见）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ui) struct TerminalFlight {
    pub(in crate::ui) req: InFlightRequest,
    pub(in crate::ui) is_error: bool,
    pub(in crate::ui) recorded_at_ms: u64,
}

pub(crate) fn is_mcp_control_method(raw: &str) -> bool {
    let s = raw.trim();
    matches!(
        s,
        "initialize"
            | "ping"
            | "tools/list"
            | "resources/list"
            | "resources/templates/list"
            | "prompts/list"
            | "roots/list"
            | "logging/setLevel"
            | "completion/complete"
    ) || s.starts_with("notifications/")
}

pub(crate) fn strip_mcp_tool_prefix(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("tool:")
        && let Some((_, tool)) = rest.split_once("::")
    {
        return tool.trim();
    }
    trimmed
}

fn is_mcp_noise_target(raw: &str) -> bool {
    let s = raw.trim();
    s.is_empty() || matches!(s, "—" | "–" | "-" | "zenpie_find_tools") || is_mcp_control_method(s)
}

/// Strip `tool:<plugin>::` prefix and reject blank / handshake / internal discovery noise.
pub(crate) fn clean_mcp_tool_name(raw: &str) -> Option<String> {
    let stripped = strip_mcp_tool_prefix(raw);
    if is_mcp_noise_target(stripped) || stripped == "tools/call" {
        None
    } else {
        Some(stripped.to_string())
    }
}

/// Returns `true` when an in-flight MCP event is blank, control/handshake, or internal tool discovery noise.
pub(crate) fn is_mcp_noise_inflight(req: &InFlightRequest) -> bool {
    if req.kind != "mcp" {
        return false;
    }
    if req.provider.as_deref().is_some_and(is_mcp_control_method) {
        return true;
    }
    req.active_tool
        .as_deref()
        .and_then(clean_mcp_tool_name)
        .or_else(|| req.model.as_deref().and_then(clean_mcp_tool_name))
        .is_none()
}

/// Returns `true` when a raw gateway `RequestTrace` is MCP handshake / control / discovery noise.
pub(crate) fn is_mcp_noise_request_trace(tr: &zenpie_api::RequestTrace) -> bool {
    if tr.kind != "mcp" {
        return false;
    }
    if tr
        .hops
        .last()
        .is_some_and(|h| is_mcp_control_method(&h.target))
    {
        return true;
    }
    let raw = tr.model.as_deref().unwrap_or_default();
    let stripped = strip_mcp_tool_prefix(raw);
    is_mcp_noise_target(stripped)
        || (stripped == "tools/call" && tr.status < 400 && tr.error_summary.is_none())
}

/// Returns `true` when a persisted or cached MCP `TraceRow` is blank / handshake / discovery noise.
pub(in crate::ui) fn is_mcp_noise_trace_row(tr: &TraceRow) -> bool {
    if tr.kind != "mcp" {
        return false;
    }
    if is_mcp_control_method(tr.provider.trim()) {
        return true;
    }
    let stripped = strip_mcp_tool_prefix(&tr.target);
    is_mcp_noise_target(stripped)
        || (stripped == "tools/call" && tr.status < 400 && tr.error_summary.is_none())
}

fn non_empty_opt(v: &Option<String>) -> bool {
    v.as_deref().is_some_and(|s| !s.trim().is_empty())
}

/// Merge an incoming in-flight update onto an existing record without regressing phase back to
/// `Routing` or wiping already-resolved provider/model/agent metadata.
fn merge_inflight_fields(existing: &mut InFlightRequest, incoming: InFlightRequest) {
    if !incoming.instance_id.trim().is_empty() {
        existing.instance_id = incoming.instance_id;
    }
    if !incoming.kind.trim().is_empty() {
        existing.kind = incoming.kind;
    }
    if non_empty_opt(&incoming.agent) {
        existing.agent = incoming.agent;
    }
    if non_empty_opt(&incoming.provider) {
        existing.provider = incoming.provider;
    }
    if non_empty_opt(&incoming.model) {
        existing.model = incoming.model;
    }
    if non_empty_opt(&incoming.protocol) {
        existing.protocol = incoming.protocol;
    }
    if incoming.started_at_ms > 0 {
        existing.started_at_ms = incoming.started_at_ms;
    }
    if incoming.ttft_ms.is_some() {
        existing.ttft_ms = incoming.ttft_ms;
    }
    let regressed_to_routing =
        existing.phase != RequestPhase::Routing && incoming.phase == RequestPhase::Routing;
    if !regressed_to_routing {
        existing.phase = incoming.phase;
        if incoming.phase_since_ms > 0 {
            existing.phase_since_ms = incoming.phase_since_ms;
        }
        existing.active_tool = incoming.active_tool;
        if incoming.output_tokens_est.is_some() {
            existing.output_tokens_est = incoming.output_tokens_est;
        }
    }
}

/// 集中存放实时在途请求、插件化用量汇总、流转图指标与当前打开抽屉的上下文拆解状态。
#[derive(Debug, Default)]
pub(in crate::ui) struct LiveUsageState {
    /// 当前仍在执行的在途请求（不含已结束终态）。
    pub(in crate::ui) inflight: Vec<InFlightRequest>,
    /// 最近结束的请求终态快照，供流转图触发短退出动效并防止陈旧快照回魂。
    pub(in crate::ui) recent_terminal: VecDeque<TerminalFlight>,
    /// `GET /api/v1/usage/status` 最新结果。
    pub(in crate::ui) status: Option<UsageStatusDto>,
    /// `GET /api/v1/usage/summary?range=today` 最新结果。
    pub(in crate::ui) summary: Option<UsageSummaryDto>,
    /// `GET /api/v1/usage/flow-metrics` 最新结果。
    pub(in crate::ui) flow_metrics: Option<FlowMetricsDto>,
    /// 当前正在查看详情的请求 ID。
    pub(in crate::ui) detail_request_id: Option<String>,
    /// 当前请求的完整详情（含 8 分区上下文明细）。
    pub(in crate::ui) detail: Option<TraceDetailDto>,
    /// 详情是否正在异步加载。
    pub(in crate::ui) detail_loading: bool,
    /// 上下文窗口分析卡片交互状态。
    pub(in crate::ui) context_card: ContextCardState,
}

impl LiveUsageState {
    /// 当用量插件明确上报不可用（`available == false`）时返回 `true`。
    pub(in crate::ui) fn is_plugin_unavailable(&self) -> bool {
        if let Some(st) = &self.status {
            return !st.available;
        }
        if let Some(sum) = &self.summary {
            return !sum.available;
        }
        false
    }

    fn was_recently_terminal(&self, request_id: &str) -> bool {
        !request_id.is_empty()
            && self
                .recent_terminal
                .iter()
                .any(|t| t.req.request_id == request_id)
    }

    fn push_terminal(&mut self, req: InFlightRequest, is_error: bool, recorded_at_ms: u64) {
        self.recent_terminal
            .retain(|t| t.req.request_id != req.request_id);
        self.recent_terminal.push_back(TerminalFlight {
            req,
            is_error,
            recorded_at_ms,
        });
        while self.recent_terminal.len() > RECENT_TERMINAL_CAP {
            self.recent_terminal.pop_front();
        }
    }

    /// 清空在途请求与近期终态缓存（切换工作区或 SSE 断开时调用，防止旧连接/旧节点幽灵条目残留）。
    pub(in crate::ui) fn clear_inflight(&mut self) {
        self.inflight.clear();
        self.recent_terminal.clear();
    }

    /// 用已落库的完成轨迹对在途列表做幂等对账，清除任何因 SSE 丢帧而遗留的已完成请求。
    pub(in crate::ui) fn prune_completed_traces(&mut self, traces: &[TraceRow]) {
        if self.inflight.is_empty() || traces.is_empty() {
            return;
        }
        let now_ms = zenpie_x::now_unix_ms();
        let prev = std::mem::take(&mut self.inflight);
        let mut kept = Vec::with_capacity(prev.len());
        let mut pruned: Vec<(InFlightRequest, RequestPhase, bool)> = Vec::new();
        for f in prev {
            if let Some(tr) = traces.iter().find(|t| t.request_id == f.request_id) {
                let is_cancelled = tr.status == 499;
                let is_err = !is_cancelled
                    && (tr.status == 0 || tr.status >= 400 || tr.error_summary.is_some());
                let phase = if is_cancelled {
                    RequestPhase::Cancelled
                } else if is_err {
                    RequestPhase::Failed
                } else {
                    RequestPhase::Completed
                };
                pruned.push((f, phase, is_err));
            } else {
                kept.push(f);
            }
        }
        self.inflight = kept;
        for (mut req, phase, is_err) in pruned {
            req.phase = phase;
            self.push_terminal(req, is_err, now_ms);
        }
    }

    /// 替换完整在途快照（冷启动水合或 SSE 重连）。
    ///
    /// 若先前活跃的请求已从网关权威快照中消失（例如客户端按 Esc 取消或丢帧错过终态事件），
    /// 将其记入 `recent_terminal` 以阻止迟到/乱序的 SSE 帧将其复活为僵尸「连接中」条目。
    pub(in crate::ui) fn set_inflight_snapshot(&mut self, items: Vec<InFlightRequest>) {
        let mut prev = std::mem::take(&mut self.inflight);
        let mut next: Vec<InFlightRequest> = Vec::with_capacity(items.len());
        for item in items {
            if item.request_id.trim().is_empty()
                || item.phase.is_terminal()
                || is_mcp_noise_inflight(&item)
                || self.was_recently_terminal(&item.request_id)
            {
                continue;
            }
            if let Some(pos) = prev.iter().position(|p| p.request_id == item.request_id) {
                let mut existing = prev.swap_remove(pos);
                merge_inflight_fields(&mut existing, item);
                next.push(existing);
            } else {
                next.push(item);
            }
        }
        self.inflight = next;
        if !prev.is_empty() {
            let now_ms = zenpie_x::now_unix_ms();
            for mut vanished in prev {
                if !vanished.request_id.trim().is_empty()
                    && !self.was_recently_terminal(&vanished.request_id)
                {
                    vanished.phase = RequestPhase::Completed;
                    self.push_terminal(vanished, false, now_ms);
                }
            }
        }
    }

    /// 合并单条 `request.phase` SSE 事件。
    pub(in crate::ui) fn apply_phase_event(&mut self, mut ev: InFlightRequest) {
        if ev.request_id.trim().is_empty() {
            return;
        }
        if ev.phase.is_terminal() {
            let prev = self
                .inflight
                .iter()
                .position(|f| f.request_id == ev.request_id)
                .map(|idx| self.inflight.remove(idx));
            if let Some(prev) = prev {
                if ev.kind.trim().is_empty() {
                    ev.kind = prev.kind;
                }
                if !non_empty_opt(&ev.agent) {
                    ev.agent = prev.agent;
                }
                if !non_empty_opt(&ev.provider) {
                    ev.provider = prev.provider;
                }
                if !non_empty_opt(&ev.model) {
                    ev.model = prev.model;
                }
                if !non_empty_opt(&ev.active_tool) {
                    ev.active_tool = prev.active_tool;
                }
                if ev.started_at_ms == 0 {
                    ev.started_at_ms = prev.started_at_ms;
                }
            }
            let is_err = ev.phase == RequestPhase::Failed;
            self.push_terminal(ev, is_err, zenpie_x::now_unix_ms());
            return;
        }
        if self.was_recently_terminal(&ev.request_id) || is_mcp_noise_inflight(&ev) {
            return;
        }
        if let Some(existing) = self
            .inflight
            .iter_mut()
            .find(|f| f.request_id == ev.request_id)
        {
            merge_inflight_fields(existing, ev);
        } else {
            self.inflight.push(ev);
        }
    }

    /// 打开单条请求抽屉时重置卡片状态并触发 `Command::LoadTraceDetail`。
    pub(in crate::ui) fn ensure_trace_detail_loaded(
        &mut self,
        request_id: &str,
        tx: &UnboundedSender<Command>,
    ) {
        if self.detail_request_id.as_deref() == Some(request_id) {
            return;
        }
        self.detail_request_id = Some(request_id.to_string());
        self.detail = None;
        self.detail_loading = true;
        self.context_card.reset_for_request(request_id);
        let _ = tx.send(Command::LoadTraceDetail {
            request_id: request_id.to_string(),
        });
    }

    /// 关闭请求抽屉时清理详情缓存。
    pub(in crate::ui) fn clear_trace_detail(&mut self) {
        self.detail_request_id = None;
        self.detail = None;
        self.detail_loading = false;
    }

    /// 接收异步单条详情结果。
    pub(in crate::ui) fn apply_trace_detail(
        &mut self,
        request_id: &str,
        result: Result<TraceDetailDto, String>,
    ) {
        if self.detail_request_id.as_deref() != Some(request_id) {
            return;
        }
        self.detail_loading = false;
        match result {
            Ok(dto) => self.detail = Some(dto),
            Err(_) => self.detail = None,
        }
    }

    /// 接收按需脱敏提示词预览结果并更新上下文卡片状态。
    pub(in crate::ui) fn apply_trace_preview(
        &mut self,
        request_id: &str,
        result: Result<TracePreviewDto, String>,
    ) {
        if self.context_card.request_id != request_id {
            return;
        }
        match result {
            Ok(dto) if dto.available => {
                self.context_card.preview = ContextPreviewState::Loaded(dto.sections);
            }
            Ok(dto) => {
                let reason = match dto.reason.as_deref() {
                    Some("hidden") => "提示词预览已关闭（可在「用量记录」插件设置中开启）",
                    Some("evicted") => "该请求的易失内存预览已过期淘汰",
                    Some("usage_plugin_required") => "未启用用量记录插件",
                    Some(other) if !other.is_empty() => other,
                    _ => "该请求暂无可展示的脱敏提示词预览",
                };
                self.context_card.preview = ContextPreviewState::Unavailable(reason.to_string());
            }
            Err(err) => {
                self.context_card.preview = ContextPreviewState::Unavailable(err);
            }
        }
    }
}
