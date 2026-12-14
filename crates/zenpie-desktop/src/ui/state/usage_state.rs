//! 实时在途请求阶段、插件化用量统计与单条请求上下文拆解状态（供总览流转图、用量页与详情抽屉共享）。

use std::collections::VecDeque;

use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{
    FlowMetricsDto, InFlightRequest, RequestPhase, TraceDetailDto, TracePreviewDto, UsageStatusDto,
    UsageSummaryDto,
};

use crate::session::Command;
use crate::ui::usage::context_card::{ContextCardState, ContextPreviewState};

/// 最近终态请求缓存上限（供 `FlowEngine` 触发 `0.8s` 干净淡出）。
const RECENT_TERMINAL_CAP: usize = 64;

/// 集中存放实时在途请求、插件化用量汇总、流转图指标与当前打开抽屉的上下文拆解状态。
#[derive(Debug, Default)]
pub(in crate::ui) struct LiveUsageState {
    /// 当前仍在执行的在途请求（不含已结束终态）。
    pub(in crate::ui) inflight: Vec<InFlightRequest>,
    /// 最近结束的请求终态 `(request_id, is_error)`，供流转图触发短退出动效。
    pub(in crate::ui) recent_terminal: VecDeque<(String, bool)>,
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
    /// `yetone/magpie` 风格上下文窗口分析卡片交互状态。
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

    /// 替换完整在途快照（冷启动水合或 SSE 重连）。
    pub(in crate::ui) fn set_inflight_snapshot(&mut self, mut items: Vec<InFlightRequest>) {
        items.retain(|f| !f.phase.is_terminal());
        self.inflight = items;
    }

    /// 合并单条 `request.phase` SSE 事件。
    pub(in crate::ui) fn apply_phase_event(&mut self, ev: InFlightRequest) {
        if ev.phase.is_terminal() {
            self.inflight.retain(|f| f.request_id != ev.request_id);
            let is_err = ev.phase == RequestPhase::Failed;
            self.recent_terminal.push_back((ev.request_id, is_err));
            while self.recent_terminal.len() > RECENT_TERMINAL_CAP {
                self.recent_terminal.pop_front();
            }
            return;
        }
        if let Some(existing) = self
            .inflight
            .iter_mut()
            .find(|f| f.request_id == ev.request_id)
        {
            *existing = ev;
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
