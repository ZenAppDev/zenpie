use std::collections::{HashMap, VecDeque};
use std::time::Instant;

use zenpie_api::{
    BudgetStatusDto, ContextPreviewSectionDto, FlowMetricsDto, InFlightRequest, RequestPhase,
    TraceDetailDto, TracePreviewDto, UsageStatusDto, UsageSummaryDto, UsageSummaryQuery,
    UsageTraceSummaryDto, UsageTracesQuery,
};

use crate::federation::TraceRow;
use crate::i18n::{HostKey, host_t};
use crate::session::{Command, SessionClient};

pub const RECENT_TERMINAL_CAP: usize = 64;

#[derive(Debug, Clone, Default, PartialEq)]
pub enum ContextPreviewState {
    #[default]
    Idle,
    Loading,
    Unavailable(String),
    Loaded(Vec<ContextPreviewSectionDto>),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ContextVizMode {
    #[default]
    Treemap,
    Waffle,
}

#[derive(Debug, Clone, Default)]
pub struct ContextCardState {
    pub request_id: String,
    pub viz_mode: ContextVizMode,
    pub selected_kind: Option<String>,
    pub hovered_kind: Option<String>,
    pub expanded_item: Option<(String, String)>,
    pub preview: ContextPreviewState,
}

impl ContextCardState {
    pub fn reset_for_request(&mut self, request_id: &str) {
        if self.request_id != request_id {
            self.request_id = request_id.to_string();
            self.selected_kind = None;
            self.hovered_kind = None;
            self.expanded_item = None;
            self.preview = ContextPreviewState::Idle;
        }
    }
}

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
    let t = raw.trim();
    t.strip_prefix("tool:")
        .and_then(|rest| rest.split_once("::"))
        .map_or(t, |(_, tool)| tool.trim())
}

pub fn is_mcp_noise_target(raw: &str) -> bool {
    let s = raw.trim();
    s.is_empty() || matches!(s, "—" | "–" | "-" | "zenpie_find_tools") || is_mcp_control_method(s)
}

pub fn clean_mcp_tool_name(raw: &str) -> Option<String> {
    let s = strip_mcp_tool_prefix(raw);
    (!is_mcp_noise_target(s) && s != "tools/call").then(|| s.to_string())
}

pub fn is_mcp_noise_inflight(req: &InFlightRequest) -> bool {
    if req.kind != "mcp" {
        return false;
    }
    req.provider.as_deref().is_some_and(is_mcp_control_method)
        || req
            .active_tool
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
    let s = strip_mcp_tool_prefix(tr.model.as_deref().unwrap_or_default());
    is_mcp_noise_target(s) || (s == "tools/call" && tr.status < 400 && tr.error_summary.is_none())
}

pub fn is_mcp_noise_trace_row(tr: &TraceRow) -> bool {
    if tr.kind != "mcp" {
        return false;
    }
    if is_mcp_control_method(tr.provider.trim()) {
        return true;
    }
    let s = strip_mcp_tool_prefix(&tr.target);
    is_mcp_noise_target(s) || (s == "tools/call" && tr.status < 400 && tr.error_summary.is_none())
}

pub fn non_empty_opt(v: &Option<String>) -> bool {
    v.as_deref().is_some_and(|s| !s.trim().is_empty())
}

macro_rules! take_non_empty_opt {
    ($dst:expr, $src:expr, $($field:ident),+ $(,)?) => {
        $(if non_empty_opt(&$src.$field) { $dst.$field = $src.$field; })+
    };
}

pub fn merge_inflight_fields(existing: &mut InFlightRequest, incoming: InFlightRequest) {
    if !incoming.instance_id.trim().is_empty() {
        existing.instance_id = incoming.instance_id;
    }
    if !incoming.kind.trim().is_empty() {
        existing.kind = incoming.kind;
    }
    take_non_empty_opt!(existing, incoming, agent, provider, model, protocol);
    if incoming.started_at_ms > 0 {
        existing.started_at_ms = incoming.started_at_ms;
    }
    existing.input_tokens_est = incoming.input_tokens_est.or(existing.input_tokens_est);
    existing.input_tokens = incoming.input_tokens.or(existing.input_tokens);
    existing.cache_read_tokens = incoming.cache_read_tokens.or(existing.cache_read_tokens);
    if incoming.ttft_ms.is_some() {
        existing.ttft_ms = incoming.ttft_ms;
    }
    if !(existing.phase != RequestPhase::Routing && incoming.phase == RequestPhase::Routing) {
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

macro_rules! for_filter_fields {
    ($self:ident, $op:ident) => {
        $op!(
            $self,
            range,
            purpose,
            billing_mode,
            agent,
            provider,
            model,
            route,
            key_id,
            status_class
        )
    };
}

impl UsageRequestsFilter {
    pub fn is_empty(&self) -> bool {
        macro_rules! all_none {
            ($s:ident, $($f:ident),+) => { $s.search.trim().is_empty() $(&& $s.$f.is_none())+ };
        }
        for_filter_fields!(self, all_none)
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn active_chips(&self) -> Vec<(&'static str, String)> {
        let mut out = Vec::new();
        macro_rules! push_some {
            ($s:ident, $($f:ident),+) => {
                $(if let Some(v) = &$s.$f { out.push((stringify!($f), v.clone())); })+
            };
        }
        for_filter_fields!(self, push_some);
        out
    }

    pub fn clear_chip(&mut self, key: &str) {
        macro_rules! clear_match {
            ($s:ident, $($f:ident),+) => {
                match key { $(stringify!($f) => $s.$f = None,)+ _ => {} }
            };
        }
        for_filter_fields!(self, clear_match);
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
            ..Default::default()
        }
    }

    pub fn matches_trace(&self, t: &TraceRow, detail: Option<&UsageTraceSummaryDto>) -> bool {
        let q = self.search.trim();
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
            let matched = if q.is_ascii() {
                let qb = q.as_bytes();
                hay.iter().any(|h| {
                    let hb = h.as_bytes();
                    hb.len() >= qb.len() && hb.windows(qb.len()).any(|w| w.eq_ignore_ascii_case(qb))
                })
            } else {
                let q_low = q.to_lowercase();
                hay.iter().any(|h| h.to_lowercase().contains(&q_low))
            };
            if !matched {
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
        if let Some(prov) = self.provider.as_deref()
            && !t.provider.eq_ignore_ascii_case(prov)
            && !t.provider_raw.eq_ignore_ascii_case(prov)
            && !t
                .provider
                .strip_prefix("peer:")
                .unwrap_or(&t.provider)
                .eq_ignore_ascii_case(prov)
        {
            return false;
        }
        if let Some(model) = self.model.as_deref()
            && !t.target.eq_ignore_ascii_case(model)
            && !t
                .actual_model
                .as_deref()
                .is_some_and(|m| m.eq_ignore_ascii_case(model))
            && !t
                .served_model
                .as_deref()
                .is_some_and(|m| m.eq_ignore_ascii_case(model))
        {
            return false;
        }
        if let Some(route) = self.route.as_deref() {
            let eff = t
                .route_name
                .as_deref()
                .or_else(|| detail.and_then(|d| d.route_name.as_deref()));
            let hit = if route.eq_ignore_ascii_case("direct") {
                eff.is_none_or(|r| r.trim().is_empty() || r.eq_ignore_ascii_case("direct"))
            } else {
                eff.is_some_and(|r| r.eq_ignore_ascii_case(route))
                    || t.target.eq_ignore_ascii_case(route)
            };
            if !hit {
                return false;
            }
        }
        if let Some(kid) = self.key_id.as_deref()
            && t.key_id.as_deref() != Some(kid)
        {
            return false;
        }
        if let Some(purpose) = self.purpose.as_deref() {
            let matched = match t.purpose.or_else(|| detail.map(|d| d.purpose)) {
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
            && let Some(actual) = t.billing_mode.or_else(|| detail.map(|d| d.billing_mode))
            && !actual.as_str().eq_ignore_ascii_case(bm)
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

/// Phase events and snapshot queries arrive independently. Use the local
/// query start as a watermark, including when a snapshot contains no rows.
#[derive(Debug, Default)]
pub struct InFlightOrder {
    applied: Option<Instant>,
    events: HashMap<String, Instant>,
}

impl InFlightOrder {
    pub fn clear(&mut self) {
        self.applied = Some(Instant::now());
        self.events.clear();
    }

    pub fn observe(&mut self, req: &InFlightRequest) {
        if req.phase.is_terminal() {
            self.events.remove(&req.request_id);
        } else {
            self.events.insert(req.request_id.clone(), Instant::now());
        }
    }

    pub fn reconcile<'a>(
        &mut self,
        requested_at: Instant,
        items: &mut Vec<InFlightRequest>,
        current: impl Iterator<Item = &'a InFlightRequest>,
    ) -> bool {
        if self.applied.is_some_and(|prev| prev > requested_at) {
            return false;
        }
        self.applied = Some(requested_at);
        self.events.retain(|_, at| *at >= requested_at);
        if !self.events.is_empty() {
            items.retain(|r| !self.events.contains_key(&r.request_id));
            items.extend(
                current
                    .filter(|r| self.events.contains_key(&r.request_id))
                    .cloned(),
            );
        }
        true
    }
}

#[derive(Debug, Default)]
pub struct LiveUsageState {
    pub(super) flight_order: InFlightOrder,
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
        self.status.as_ref().map_or_else(
            || self.summary.as_ref().is_some_and(|s| !s.available),
            |st| !st.available,
        )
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
        self.flight_order.clear();
        self.inflight.clear();
        self.recent_terminal.clear();
    }

    pub fn prune_completed_traces(&mut self, traces: &[TraceRow]) {
        if self.inflight.is_empty() || traces.is_empty() {
            return;
        }
        let now_ms = zenpie_x::now_unix_ms();
        let prev = std::mem::take(&mut self.inflight);
        let mut pruned = Vec::new();
        for f in prev {
            if let Some(tr) = traces.iter().find(|t| t.request_id == f.request_id) {
                let cancelled = tr.status == 499;
                let is_err = !cancelled
                    && (tr.status == 0 || tr.status >= 400 || tr.error_summary.is_some());
                let phase = if cancelled {
                    RequestPhase::Cancelled
                } else if is_err {
                    RequestPhase::Failed
                } else {
                    RequestPhase::Completed
                };
                pruned.push((f, phase, is_err));
            } else {
                self.inflight.push(f);
            }
        }
        for (mut req, phase, is_err) in pruned {
            req.phase = phase;
            self.push_terminal(req, is_err, now_ms);
        }
    }

    pub fn set_inflight_snapshot(&mut self, items: Vec<InFlightRequest>) {
        let mut prev = std::mem::take(&mut self.inflight);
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
                self.inflight.push(existing);
            } else {
                self.inflight.push(item);
            }
        }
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

    pub fn apply_phase_event(&mut self, mut ev: InFlightRequest) {
        if ev.request_id.trim().is_empty() {
            return;
        }
        if ev.phase.is_terminal() {
            if let Some(idx) = self
                .inflight
                .iter()
                .position(|f| f.request_id == ev.request_id)
            {
                let prev = self.inflight.remove(idx);
                if ev.kind.trim().is_empty() {
                    ev.kind = prev.kind;
                }
                for (dst, src) in [
                    (&mut ev.agent, prev.agent),
                    (&mut ev.provider, prev.provider),
                    (&mut ev.model, prev.model),
                    (&mut ev.active_tool, prev.active_tool),
                ] {
                    if !non_empty_opt(dst) {
                        *dst = src;
                    }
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

    pub fn ensure_trace_detail_loaded(&mut self, request_id: &str, tx: &SessionClient) {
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
        if self.detail_request_id.as_deref() == Some(request_id) {
            self.detail_loading = false;
            match result {
                Ok(detail) => self.detail = Some(detail),
                Err(_) => {
                    self.detail = None;
                    self.detail_request_id = None;
                }
            }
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
        self.context_card.preview = match result {
            Ok(dto) if dto.available => ContextPreviewState::Loaded(dto.sections),
            Ok(dto) => ContextPreviewState::Unavailable(
                match dto.reason.as_deref() {
                    Some("hidden") => host_t(HostKey::StatePromptHidden),
                    Some("evicted") => host_t(HostKey::StatePromptEvicted),
                    Some("usage_plugin_required") => host_t(HostKey::StatePromptPluginRequired),
                    Some(other) if !other.is_empty() => other,
                    _ => host_t(HostKey::StatePromptUnavailable),
                }
                .to_string(),
            ),
            Err(err) => ContextPreviewState::Unavailable(err),
        };
    }
}
