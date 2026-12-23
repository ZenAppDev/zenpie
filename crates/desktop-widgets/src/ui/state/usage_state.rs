use crate::federation::TraceRow;
use crate::session::Command;
use crate::ui::usage::context_card::{ContextCardState, ContextPreviewState};
use std::collections::VecDeque;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{
    BudgetStatusDto, FlowMetricsDto, InFlightRequest, RequestPhase, TraceDetailDto,
    TracePreviewDto, UsageStatusDto, UsageSummaryDto, UsageSummaryQuery, UsageTraceSummaryDto,
    UsageTracesQuery,
};

pub const RECENT_TERMINAL_CAP: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalFlight {
    pub req: InFlightRequest,
    pub is_error: bool,
    pub recorded_at_ms: u64,
}

pub fn is_mcp_control_method(raw: &str) -> bool {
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

pub fn strip_mcp_tool_prefix(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("tool:")
        && let Some((_, tool)) = rest.split_once("::")
    {
        return tool.trim();
    }
    trimmed
}

pub fn is_mcp_noise_target(raw: &str) -> bool {
    let s = raw.trim();
    s.is_empty() || matches!(s, "—" | "–" | "-" | "zenpie_find_tools") || is_mcp_control_method(s)
}

pub fn clean_mcp_tool_name(raw: &str) -> Option<String> {
    let stripped = strip_mcp_tool_prefix(raw);
    if is_mcp_noise_target(stripped) || stripped == "tools/call" {
        None
    } else {
        Some(stripped.to_string())
    }
}

pub fn is_mcp_noise_inflight(req: &InFlightRequest) -> bool {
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

pub fn is_mcp_noise_request_trace(tr: &zenpie_api::RequestTrace) -> bool {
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

pub fn is_mcp_noise_trace_row(tr: &TraceRow) -> bool {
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

pub fn non_empty_opt(v: &Option<String>) -> bool {
    v.as_deref().is_some_and(|s| !s.trim().is_empty())
}

pub fn merge_inflight_fields(existing: &mut InFlightRequest, incoming: InFlightRequest) {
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

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UsageRequestsFilter {
    pub search: String,
    pub range: Option<String>,
    pub purpose: Option<String>,
    pub billing_mode: Option<String>,
    pub agent: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub route: Option<String>,
    pub key_id: Option<String>,
    pub status_class: Option<String>,
}

impl UsageRequestsFilter {
    pub fn is_empty(&self) -> bool {
        self.search.trim().is_empty()
            && self.range.is_none()
            && self.purpose.is_none()
            && self.billing_mode.is_none()
            && self.agent.is_none()
            && self.provider.is_none()
            && self.model.is_none()
            && self.route.is_none()
            && self.key_id.is_none()
            && self.status_class.is_none()
    }

    pub fn has_scoped_filters(&self) -> bool {
        self.range.is_some()
            || self.purpose.is_some()
            || self.billing_mode.is_some()
            || self.agent.is_some()
            || self.provider.is_some()
            || self.model.is_some()
            || self.route.is_some()
            || self.key_id.is_some()
            || self.status_class.is_some()
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn active_chips(&self) -> Vec<(&'static str, String)> {
        let mut out = Vec::new();
        if let Some(v) = &self.range {
            out.push(("range", v.clone()));
        }
        if let Some(v) = &self.purpose {
            out.push(("purpose", v.clone()));
        }
        if let Some(v) = &self.billing_mode {
            out.push(("billing_mode", v.clone()));
        }
        if let Some(v) = &self.agent {
            out.push(("agent", v.clone()));
        }
        if let Some(v) = &self.provider {
            out.push(("provider", v.clone()));
        }
        if let Some(v) = &self.model {
            out.push(("model", v.clone()));
        }
        if let Some(v) = &self.route {
            out.push(("route", v.clone()));
        }
        if let Some(v) = &self.key_id {
            out.push(("key_id", v.clone()));
        }
        if let Some(v) = &self.status_class {
            out.push(("status_class", v.clone()));
        }
        out
    }

    pub fn clear_chip(&mut self, key: &str) {
        match key {
            "range" => self.range = None,
            "purpose" => self.purpose = None,
            "billing_mode" => self.billing_mode = None,
            "agent" => self.agent = None,
            "provider" => self.provider = None,
            "model" => self.model = None,
            "route" => self.route = None,
            "key_id" => self.key_id = None,
            "status_class" => self.status_class = None,
            _ => {}
        }
    }

    pub fn to_traces_query(&self) -> UsageTracesQuery {
        let search = self.search.trim();
        UsageTracesQuery {
            limit: Some(200),
            range: self.range.clone(),
            purpose: self.purpose.clone(),
            billing_mode: self.billing_mode.clone(),
            agent: self.agent.clone(),
            provider: self.provider.clone(),
            model: self.model.clone(),
            route: self.route.clone(),
            key_id: self.key_id.clone(),
            status_class: self.status_class.clone(),
            search: (!search.is_empty()).then(|| search.to_string()),
            ..UsageTracesQuery::default()
        }
    }

    pub fn matches_trace(&self, t: &TraceRow, detail: Option<&UsageTraceSummaryDto>) -> bool {
        let q = self.search.trim().to_ascii_lowercase();
        if !q.is_empty() {
            let hay = [
                t.request_id.as_str(),
                t.agent.as_str(),
                t.provider.as_str(),
                t.provider_raw.as_str(),
                t.target.as_str(),
                t.actual_model.as_deref().unwrap_or(""),
                t.served_model.as_deref().unwrap_or(""),
                t.key_id.as_deref().unwrap_or(""),
                t.error_summary.as_deref().unwrap_or(""),
            ];
            if !hay.iter().any(|h| h.to_ascii_lowercase().contains(&q)) {
                return false;
            }
        }
        if let Some(agent) = self.agent.as_deref() {
            let ok = if agent.eq_ignore_ascii_case("direct") {
                t.agent.is_empty() || t.agent == "—" || t.agent.eq_ignore_ascii_case("direct")
            } else {
                t.agent.eq_ignore_ascii_case(agent)
            };
            if !ok {
                return false;
            }
        }
        if let Some(prov) = self.provider.as_deref() {
            let stripped = t.provider.strip_prefix("peer:").unwrap_or(&t.provider);
            let ok = t.provider.eq_ignore_ascii_case(prov)
                || t.provider_raw.eq_ignore_ascii_case(prov)
                || stripped.eq_ignore_ascii_case(prov);
            if !ok {
                return false;
            }
        }
        if let Some(model) = self.model.as_deref() {
            let m_hit = t.target.eq_ignore_ascii_case(model)
                || t.actual_model
                    .as_deref()
                    .is_some_and(|m| m.eq_ignore_ascii_case(model))
                || t.served_model
                    .as_deref()
                    .is_some_and(|m| m.eq_ignore_ascii_case(model));
            if !m_hit {
                return false;
            }
        }
        if let Some(route) = self.route.as_deref() {
            let effective_route = t
                .route_name
                .as_deref()
                .or_else(|| detail.and_then(|d| d.route_name.as_deref()));
            let r_hit = if route.eq_ignore_ascii_case("direct") {
                effective_route
                    .is_none_or(|r| r.trim().is_empty() || r.eq_ignore_ascii_case("direct"))
            } else {
                effective_route.is_some_and(|r| r.eq_ignore_ascii_case(route))
                    || t.target.eq_ignore_ascii_case(route)
            };
            if !r_hit {
                return false;
            }
        }
        if let Some(kid) = self.key_id.as_deref()
            && t.key_id.as_deref() != Some(kid)
        {
            return false;
        }
        if let Some(purpose) = self.purpose.as_deref() {
            let effective_purpose = t.purpose.or_else(|| detail.map(|d| d.purpose));
            let matched = match effective_purpose {
                Some(p) => p.as_str().eq_ignore_ascii_case(purpose),
                None => match purpose {
                    "mcp_tool" => t.kind == "mcp",
                    "web_search" => t.web_search_requests.unwrap_or(0) > 0,
                    "tool_use" => {
                        t.kind != "mcp"
                            && (!t.tool_calls.is_empty()
                                || matches!(
                                    t.stop_reason.as_deref(),
                                    Some("tool_use" | "tool_calls")
                                ))
                    }
                    "chat" => t.kind != "mcp" && t.tool_calls.is_empty(),
                    _ => true,
                },
            };
            if !matched {
                return false;
            }
        }
        if let Some(bm) = self.billing_mode.as_deref()
            && let Some(actual_bm) = t.billing_mode.or_else(|| detail.map(|d| d.billing_mode))
            && !actual_bm.as_str().eq_ignore_ascii_case(bm)
        {
            return false;
        }
        if let Some(sc) = self.status_class.as_deref() {
            let ok = match sc {
                "2xx" => (200..300).contains(&t.status),
                "4xx" => (400..500).contains(&t.status),
                "5xx" => t.status >= 500,
                "error" => t.status >= 400 || t.error_summary.is_some(),
                _ => true,
            };
            if !ok {
                return false;
            }
        }
        true
    }
}

#[derive(Debug, Default)]
pub struct LiveUsageState {
    pub inflight: Vec<InFlightRequest>,

    pub recent_terminal: VecDeque<TerminalFlight>,

    pub status: Option<UsageStatusDto>,

    pub summary: Option<UsageSummaryDto>,

    pub budget: Option<BudgetStatusDto>,

    pub query: UsageSummaryQuery,

    pub requests_filter: UsageRequestsFilter,

    pub flow_metrics: Option<FlowMetricsDto>,

    pub detail_request_id: Option<String>,

    pub detail: Option<TraceDetailDto>,

    pub detail_loading: bool,

    pub context_card: ContextCardState,
}

impl LiveUsageState {
    pub fn apply_dimension_drilldown(&mut self, dim: &str, key: &str) {
        let keep_range = self.query.range.clone().filter(|r| r != "all");
        let keep_bm = (dim != "billing_mode")
            .then(|| self.query.billing_mode.clone())
            .flatten();
        self.requests_filter.clear();
        self.requests_filter.range = keep_range;
        self.requests_filter.billing_mode = keep_bm;
        let val = Some(key.to_string());
        match dim {
            "purpose" => self.requests_filter.purpose = val,
            "billing_mode" => self.requests_filter.billing_mode = val,
            "agent" => self.requests_filter.agent = val,
            "provider" => self.requests_filter.provider = val,
            "model" => self.requests_filter.model = val,
            "route" => self.requests_filter.route = val,
            "key_id" => self.requests_filter.key_id = val,
            "tool" => self.requests_filter.search = key.to_string(),
            _ => {}
        }
    }

    pub fn is_plugin_unavailable(&self) -> bool {
        if let Some(st) = &self.status {
            return !st.available;
        }
        if let Some(sum) = &self.summary {
            return !sum.available;
        }
        false
    }

    pub fn was_recently_terminal(&self, request_id: &str) -> bool {
        !request_id.is_empty()
            && self
                .recent_terminal
                .iter()
                .any(|t| t.req.request_id == request_id)
    }

    pub fn push_terminal(&mut self, req: InFlightRequest, is_error: bool, recorded_at_ms: u64) {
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

    pub fn clear_inflight(&mut self) {
        self.inflight.clear();
        self.recent_terminal.clear();
    }

    pub fn prune_completed_traces(&mut self, traces: &[TraceRow]) {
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

    pub fn set_inflight_snapshot(&mut self, items: Vec<InFlightRequest>) {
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

    pub fn apply_phase_event(&mut self, mut ev: InFlightRequest) {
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

    pub fn ensure_trace_detail_loaded(&mut self, request_id: &str, tx: &UnboundedSender<Command>) {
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

    pub fn clear_trace_detail(&mut self) {
        self.detail_request_id = None;
        self.detail = None;
        self.detail_loading = false;
    }

    pub fn apply_trace_detail(&mut self, request_id: &str, result: Result<TraceDetailDto, String>) {
        if self.detail_request_id.as_deref() != Some(request_id) {
            return;
        }
        self.detail_loading = false;
        match result {
            Ok(dto) => self.detail = Some(dto),
            Err(_) => self.detail = None,
        }
    }

    pub fn apply_trace_preview(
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
