//! Real-time `RequestPhase`-driven signal topology engine (`FlowEngine`) with crisp `0.8s`
//! completion exit and strict `0.0%` idle CPU when no requests are in flight.

use std::collections::VecDeque;

use zenpie_api::{InFlightRequest, RequestPhase};

use super::snapshot::{canonical_agent_key, canonical_provider_key, short_model_label};
use super::{
    COMPLETION_EXIT_SECS, HUB_RIPPLE_SECS, LIVE_PULSE_CYCLE_SECS, MAX_CONCURRENT_FLIGHTS,
    ease_in_out_cubic, ease_out_cubic,
};
use crate::ui::state::usage_state::{TerminalFlight, clean_mcp_tool_name, is_mcp_noise_inflight};

/// Defensive upper bound for any single active flight (15 minutes) so orphaned entries cannot linger forever.
const MAX_ACTIVE_FLIGHT_AGE_MS: u64 = 15 * 60 * 1_000;
/// Maximum age (ms) for a fast-completing terminal flight to still spawn an exiting visual pulse.
const FAST_TERMINAL_PULSE_WINDOW_MS: u64 = 2_000;
/// Bounded ring of terminal request IDs already processed by `FlowEngine`.
const SEEN_TERMINAL_CAP: usize = 128;

/// Direction of a traveling signal pulse along a cubic Bezier conduit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FlowDirection {
    /// Outbound request traveling `Agent -> Hub -> Provider` (`t: 0.0 -> 1.0`).
    Forward,
    /// Return response flowing `Provider -> Hub -> Agent` (`t: 1.0 -> 0.0`).
    Reverse,
}

/// Visual polarity of an expanding radial pulse emitted from the ZenPie Hub.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RippleKind {
    Outbound,
    Return,
    Error,
}

/// Repaint schedule tier: `60fps` while live requests or short exit fades run, `0%` CPU when idle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AnimationCadence {
    /// Active in-flight request or hub pulse (`16ms` / 60fps).
    ActiveLive,
    /// Short `0.8s` completion fade-out (`16ms` / 60fps).
    Exiting,
    /// Completely settled (`0%` CPU — no timer scheduled).
    Idle,
}

/// Active or exiting (`<= 0.8s`) flight driven directly by real `InFlightRequest` phase events.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FlowFlight {
    pub(crate) request_id: String,
    pub(crate) agent_key: String,
    pub(crate) provider_key: String,
    pub(crate) model_label: String,
    pub(crate) phase: RequestPhase,
    pub(crate) active_tool: Option<String>,
    pub(crate) output_tokens_est: Option<u64>,
    pub(crate) is_error: bool,
    pub(crate) spawned_at: f64,
    pub(crate) phase_since_secs: f64,
    /// Set to `Some(now_secs)` the instant the request finishes; expires after `COMPLETION_EXIT_SECS`.
    pub(crate) completed_at: Option<f64>,
}

impl FlowFlight {
    #[inline]
    pub(crate) fn is_cancelled(&self) -> bool {
        self.phase == RequestPhase::Cancelled
    }

    #[inline]
    pub(crate) fn is_active(&self) -> bool {
        self.completed_at.is_none() && !self.phase.is_terminal()
    }

    #[inline]
    pub(crate) fn is_exiting(&self, now_secs: f64) -> bool {
        self.completed_at
            .is_some_and(|done| (now_secs - done).max(0.0) < f64::from(COMPLETION_EXIT_SECS))
    }

    #[inline]
    pub(crate) fn is_alive(&self, now_secs: f64) -> bool {
        self.is_active() || self.is_exiting(now_secs)
    }

    /// Opacity factor (`1.0` while live; smooth cubic ease-out `1.0 -> 0.0` over `0.8s` on exit).
    pub(crate) fn opacity(&self, now_secs: f64) -> f32 {
        let Some(done) = self.completed_at else {
            return 1.0;
        };
        let elapsed = (now_secs - done).max(0.0) as f32;
        let prog = (elapsed / COMPLETION_EXIT_SECS).clamp(0.0, 1.0);
        (1.0 - ease_out_cubic(prog)).clamp(0.0, 1.0)
    }

    /// Elapsed seconds in the current live phase (for `"思考中 · Xs"`).
    pub(crate) fn phase_elapsed_secs(&self, now_secs: f64) -> u64 {
        (now_secs - self.phase_since_secs).max(0.0).floor() as u64
    }

    /// Smooth `0.45..=1.0` breathing curve while the model is thinking.
    pub(crate) fn thinking_breath(&self, now_secs: f64) -> f32 {
        if !self.is_active() || self.phase != RequestPhase::Thinking {
            return 0.0;
        }
        let age = (now_secs - self.phase_since_secs).max(0.0) as f32;
        0.72 + 0.28 * (age * std::f32::consts::TAU / 1.8).sin()
    }

    /// Repeating normalized cycle `[0.0, 1.0)` for live directional transit pulses.
    fn cycle_t(&self, now_secs: f64) -> f32 {
        let age = (now_secs - self.spawned_at).max(0.0) as f32;
        (age % LIVE_PULSE_CYCLE_SECS) / LIVE_PULSE_CYCLE_SECS
    }

    /// Outbound `Agent -> Hub` pulse position during `Routing`.
    pub(crate) fn routing_ingress_t(&self, now_secs: f64) -> Option<f32> {
        if !self.is_active() || self.phase != RequestPhase::Routing {
            return None;
        }
        let u = self.cycle_t(now_secs);
        (u <= 0.50).then(|| ease_in_out_cubic(u / 0.50))
    }

    /// Outbound `Hub -> Provider` pulse position during `Routing`.
    pub(crate) fn routing_egress_t(&self, now_secs: f64) -> Option<f32> {
        if !self.is_active() || self.phase != RequestPhase::Routing {
            return None;
        }
        let u = self.cycle_t(now_secs);
        (u > 0.50).then(|| ease_in_out_cubic((u - 0.50) / 0.50))
    }

    /// Amber `Hub <-> Provider` pulse position during `ToolCalling`.
    pub(crate) fn tool_egress_t(&self, now_secs: f64) -> Option<f32> {
        if !self.is_active() || self.phase != RequestPhase::ToolCalling {
            return None;
        }
        let u = self.cycle_t(now_secs);
        if u <= 0.50 {
            Some(ease_in_out_cubic(u / 0.50))
        } else {
            Some(1.0 - ease_in_out_cubic((u - 0.50) / 0.50))
        }
    }

    /// Return `Provider -> Hub` pulse (`1.0 -> 0.0`) during `Answering`.
    pub(crate) fn answering_egress_t(&self, now_secs: f64) -> Option<f32> {
        if !self.is_active() || self.phase != RequestPhase::Answering {
            return None;
        }
        let u = self.cycle_t(now_secs);
        (u <= 0.50).then(|| 1.0 - ease_in_out_cubic(u / 0.50))
    }

    /// Return `Hub -> Agent` pulse (`1.0 -> 0.0`) during `Answering`.
    pub(crate) fn answering_ingress_t(&self, now_secs: f64) -> Option<f32> {
        if !self.is_active() || self.phase != RequestPhase::Answering {
            return None;
        }
        let u = self.cycle_t(now_secs);
        (u > 0.50).then(|| 1.0 - ease_in_out_cubic((u - 0.50) / 0.50))
    }

    /// Concise everyday Chinese status badge for this live flight.
    pub(crate) fn phase_badge(&self, now_secs: f64) -> String {
        if self.is_cancelled() {
            return "已取消".into();
        }
        if self.is_error {
            return "请求失败".into();
        }
        if !self.is_active() {
            return "已完成".into();
        }
        match self.phase {
            RequestPhase::Routing => "连接中".into(),
            RequestPhase::Thinking => {
                let secs = self.phase_elapsed_secs(now_secs).max(1);
                format!("思考中 · {secs}s")
            }
            RequestPhase::ToolCalling => match self
                .active_tool
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(tool) => {
                    let cleaned = clean_mcp_tool_name(tool).unwrap_or_else(|| tool.to_string());
                    let short = short_model_label(&cleaned).unwrap_or(cleaned);
                    format!("调用 {short}")
                }
                None => "调用工具".into(),
            },
            RequestPhase::Answering => match self.output_tokens_est.filter(|&v| v > 0) {
                Some(toks) => format!("回答中 · {toks} tok"),
                None => "回答中".into(),
            },
            RequestPhase::Completed => "已完成".into(),
            RequestPhase::Cancelled => "已取消".into(),
            RequestPhase::Failed => "请求失败".into(),
            _ => "处理中".into(),
        }
    }
}

/// Concentric radial pulse wave emitted from the ZenPie Hub on outbound or return transitions.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct HubRipple {
    pub(crate) spawned_at: f64,
    pub(crate) kind: RippleKind,
}

impl HubRipple {
    #[inline]
    pub(crate) fn progress(&self, now_secs: f64) -> Option<f32> {
        let age = (now_secs - self.spawned_at).max(0.0) as f32;
        (age <= HUB_RIPPLE_SECS).then(|| ease_out_cubic(age / HUB_RIPPLE_SECS))
    }
}

/// Aggregated visual state of a single node (Agent or Provider) at time `now_secs`.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct NodeVisualState {
    pub(crate) active_intensity: f32,
    pub(crate) thinking_intensity: f32,
    pub(crate) tool_intensity: f32,
    pub(crate) return_intensity: f32,
    pub(crate) error_intensity: f32,
    pub(crate) opacity: f32,
    pub(crate) is_live: bool,
    pub(crate) phase_badge: Option<String>,
}

/// Aggregated directional flash intensities (`0.0..=1.0`) for Hub ingress & egress sockets.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct SocketFlashState {
    pub(crate) ingress_outbound: f32,
    pub(crate) ingress_return: f32,
    pub(crate) egress_outbound: f32,
    pub(crate) egress_return: f32,
}

fn inflight_provider_key(f: &InFlightRequest) -> String {
    let raw = f.provider.as_deref().unwrap_or_default().trim();
    if f.kind == "mcp" {
        let lower = raw.to_ascii_lowercase();
        if raw.is_empty()
            || raw == "—"
            || raw == "-"
            || lower == "mcp"
            || lower.starts_with("mcp-")
            || lower.starts_with("tools-")
            || lower.starts_with("mcp:")
        {
            return "mcp".into();
        }
    }
    canonical_provider_key(raw)
}

fn is_stale_inflight(item: &InFlightRequest, now_unix_ms: u64) -> bool {
    item.started_at_ms > 0
        && now_unix_ms.saturating_sub(item.started_at_ms) > MAX_ACTIVE_FLIGHT_AGE_MS
}

fn clean_flight_target_label(item: &InFlightRequest) -> String {
    if item.kind == "mcp" {
        return item
            .active_tool
            .as_deref()
            .and_then(clean_mcp_tool_name)
            .or_else(|| item.model.as_deref().and_then(clean_mcp_tool_name))
            .and_then(|clean| short_model_label(&clean))
            .unwrap_or_default();
    }
    item.model
        .as_deref()
        .and_then(short_model_label)
        .or_else(|| {
            item.active_tool
                .as_deref()
                .and_then(clean_mcp_tool_name)
                .and_then(|clean| short_model_label(&clean))
        })
        .unwrap_or_default()
}

fn clean_flight_active_tool(item: &InFlightRequest) -> Option<String> {
    if item.kind == "mcp" {
        item.active_tool
            .as_deref()
            .and_then(clean_mcp_tool_name)
            .or_else(|| item.model.as_deref().and_then(clean_mcp_tool_name))
    } else {
        item.active_tool.clone()
    }
}

/// Pure deterministic real-time `RequestPhase` state machine.
#[derive(Debug, Default)]
pub(crate) struct FlowEngine {
    flights: Vec<FlowFlight>,
    ripples: Vec<HubRipple>,
    seen_terminal_ids: VecDeque<String>,
    halo_angle_deg: f32,
    last_tick_secs: Option<f64>,
}

impl FlowEngine {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    fn record_seen_terminal(&mut self, request_id: &str) {
        if request_id.is_empty() || self.seen_terminal_ids.iter().any(|id| id == request_id) {
            return;
        }
        self.seen_terminal_ids.push_back(request_id.to_string());
        while self.seen_terminal_ids.len() > SEEN_TERMINAL_CAP {
            self.seen_terminal_ids.pop_front();
        }
    }

    /// Synchronize live flights against the current in-flight snapshot and recent terminal events.
    pub(crate) fn sync_inflight(
        &mut self,
        inflight: &[InFlightRequest],
        recent_terminal: &VecDeque<TerminalFlight>,
        now_secs: f64,
        now_unix_ms: u64,
    ) {
        // 1. Mark previously active flights that disappeared from `inflight` (or turned stale) as exiting (0.8s fade).
        let mut newly_finished: Vec<String> = Vec::new();
        for existing in &mut self.flights {
            if existing.completed_at.is_some() {
                continue;
            }
            let still_running = inflight.iter().any(|f| {
                f.request_id == existing.request_id
                    && !f.phase.is_terminal()
                    && !is_mcp_noise_inflight(f)
                    && !is_stale_inflight(f, now_unix_ms)
            });
            if !still_running {
                let term = recent_terminal
                    .iter()
                    .rev()
                    .find(|t| t.req.request_id == existing.request_id);
                let cancelled = term.is_some_and(|t| t.req.phase == RequestPhase::Cancelled);
                let failed = !cancelled
                    && term.is_some_and(|t| t.is_error || t.req.phase == RequestPhase::Failed);
                if let Some(t) = term {
                    let pkey = inflight_provider_key(&t.req);
                    if existing.provider_key == "upstream" && !pkey.is_empty() && pkey != "upstream"
                    {
                        existing.provider_key = pkey;
                    }
                    if existing.model_label.is_empty() {
                        let label = clean_flight_target_label(&t.req);
                        if !label.is_empty() {
                            existing.model_label = label;
                        }
                    }
                }
                existing.is_error = failed;
                existing.phase = if cancelled {
                    RequestPhase::Cancelled
                } else if failed {
                    RequestPhase::Failed
                } else {
                    RequestPhase::Completed
                };
                existing.completed_at = Some(now_secs);
                newly_finished.push(existing.request_id.clone());
                if failed {
                    self.ripples.push(HubRipple {
                        spawned_at: now_secs,
                        kind: RippleKind::Error,
                    });
                }
            }
        }
        for id in newly_finished {
            self.record_seen_terminal(&id);
        }

        // 2. Upsert active in-flight requests.
        for item in inflight {
            if item.request_id.trim().is_empty()
                || item.phase.is_terminal()
                || is_mcp_noise_inflight(item)
                || is_stale_inflight(item, now_unix_ms)
                || self
                    .seen_terminal_ids
                    .iter()
                    .any(|id| id == &item.request_id)
            {
                continue;
            }
            let agent_key = canonical_agent_key(item.agent.as_deref().unwrap_or_default());
            let provider_key = inflight_provider_key(item);
            let model_label = clean_flight_target_label(item);
            let active_tool = clean_flight_active_tool(item);
            let phase_age_secs = if item.phase_since_ms > 0 {
                now_unix_ms.saturating_sub(item.phase_since_ms) as f64 / 1000.0
            } else {
                0.0
            };

            if let Some(existing) = self
                .flights
                .iter_mut()
                .find(|f| f.request_id == item.request_id)
            {
                let prev_phase = existing.phase;
                existing.agent_key = agent_key;
                if !provider_key.is_empty() && provider_key != "upstream" {
                    existing.provider_key = provider_key;
                }
                if !model_label.is_empty() {
                    existing.model_label = model_label;
                }
                let regressed_to_routing =
                    existing.phase != RequestPhase::Routing && item.phase == RequestPhase::Routing;
                if !regressed_to_routing {
                    existing.phase = item.phase;
                    existing.active_tool = active_tool;
                    existing.output_tokens_est = item.output_tokens_est;
                }
                existing.is_error = false;
                existing.completed_at = None;
                if prev_phase != existing.phase {
                    existing.phase_since_secs = (now_secs - phase_age_secs).max(0.0);
                    if existing.phase == RequestPhase::Answering {
                        self.ripples.push(HubRipple {
                            spawned_at: now_secs,
                            kind: RippleKind::Return,
                        });
                    }
                }
            } else {
                let spawned_age = if item.started_at_ms > 0 {
                    (now_unix_ms.saturating_sub(item.started_at_ms) as f64 / 1000.0).min(600.0)
                } else {
                    0.0
                };
                self.flights.push(FlowFlight {
                    request_id: item.request_id.clone(),
                    agent_key,
                    provider_key,
                    model_label,
                    phase: item.phase,
                    active_tool,
                    output_tokens_est: item.output_tokens_est,
                    is_error: false,
                    spawned_at: (now_secs - spawned_age).max(0.0),
                    phase_since_secs: (now_secs - phase_age_secs).max(0.0),
                    completed_at: None,
                });
                self.ripples.push(HubRipple {
                    spawned_at: now_secs,
                    kind: if item.phase == RequestPhase::Answering {
                        RippleKind::Return
                    } else {
                        RippleKind::Outbound
                    },
                });
            }
        }

        // 3. Surface fast-completing requests (e.g. 15ms MCP tool calls) that arrived and finished
        // between two animation frames as a crisp 0.8s exiting pulse, then settle back to Idle.
        for term in recent_terminal {
            let req = &term.req;
            if req.request_id.trim().is_empty()
                || self
                    .seen_terminal_ids
                    .iter()
                    .any(|id| id == &req.request_id)
            {
                continue;
            }
            if self.flights.iter().any(|f| f.request_id == req.request_id) {
                self.record_seen_terminal(&req.request_id);
                continue;
            }
            self.record_seen_terminal(&req.request_id);
            if is_mcp_noise_inflight(req) {
                continue;
            }
            if term.recorded_at_ms > 0
                && now_unix_ms.saturating_sub(term.recorded_at_ms) > FAST_TERMINAL_PULSE_WINDOW_MS
            {
                continue;
            }
            let agent_key = canonical_agent_key(req.agent.as_deref().unwrap_or_default());
            let provider_key = inflight_provider_key(req);
            let model_label = clean_flight_target_label(req);
            let active_tool = clean_flight_active_tool(req);
            let cancelled = req.phase == RequestPhase::Cancelled;
            let is_error = !cancelled && (term.is_error || req.phase == RequestPhase::Failed);
            self.flights.push(FlowFlight {
                request_id: req.request_id.clone(),
                agent_key,
                provider_key,
                model_label,
                phase: if cancelled {
                    RequestPhase::Cancelled
                } else if is_error {
                    RequestPhase::Failed
                } else {
                    RequestPhase::Completed
                },
                active_tool,
                output_tokens_est: req.output_tokens_est,
                is_error,
                spawned_at: now_secs,
                phase_since_secs: now_secs,
                completed_at: Some(now_secs),
            });
            if !cancelled {
                self.ripples.push(HubRipple {
                    spawned_at: now_secs,
                    kind: if is_error {
                        RippleKind::Error
                    } else if req.kind == "mcp" {
                        RippleKind::Outbound
                    } else {
                        RippleKind::Return
                    },
                });
            }
        }

        if self.flights.len() > MAX_CONCURRENT_FLIGHTS {
            let excess = self.flights.len() - MAX_CONCURRENT_FLIGHTS;
            self.flights.drain(0..excess);
        }
    }

    /// Advance orbital angle and prune expired (`> 0.8s`) flights & ripples.
    pub(crate) fn advance(&mut self, now_secs: f64) {
        let dt = self
            .last_tick_secs
            .map(|prev| (now_secs - prev).clamp(0.0, 0.1) as f32)
            .unwrap_or(0.0);
        self.last_tick_secs = Some(now_secs);

        self.flights.retain(|f| f.is_alive(now_secs));
        self.ripples
            .retain(|r| (now_secs - r.spawned_at).max(0.0) < f64::from(HUB_RIPPLE_SECS));

        if self.has_live_flights() {
            self.halo_angle_deg = (self.halo_angle_deg + 48.0 * dt) % 360.0;
        }
    }

    pub(crate) fn has_live_flights(&self) -> bool {
        self.flights.iter().any(FlowFlight::is_active)
    }

    pub(crate) fn repaint_cadence(&self, now_secs: f64) -> AnimationCadence {
        if self.has_live_flights()
            || self
                .ripples
                .iter()
                .any(|r| (now_secs - r.spawned_at).max(0.0) < f64::from(HUB_RIPPLE_SECS))
        {
            AnimationCadence::ActiveLive
        } else if self.flights.iter().any(|f| f.is_exiting(now_secs)) {
            AnimationCadence::Exiting
        } else {
            AnimationCadence::Idle
        }
    }

    pub(crate) fn halo_angle_deg(&self) -> f32 {
        self.halo_angle_deg
    }

    pub(crate) fn flights(&self) -> &[FlowFlight] {
        &self.flights
    }

    pub(crate) fn ripples(&self) -> &[HubRipple] {
        &self.ripples
    }
}

pub(crate) fn agent_state_from_flights(
    flights: &[FlowFlight],
    agent_key: &str,
    now_secs: f64,
) -> NodeVisualState {
    let mut st = NodeVisualState::default();
    for f in flights {
        if f.agent_key != agent_key || !f.is_alive(now_secs) {
            continue;
        }
        let op = f.opacity(now_secs);
        st.opacity = st.opacity.max(op);
        if f.is_active() {
            st.is_live = true;
            if st.phase_badge.is_none() {
                st.phase_badge = Some(f.phase_badge(now_secs));
            }
        }
        if f.is_error {
            st.error_intensity = st.error_intensity.max(op);
        } else {
            match f.phase {
                RequestPhase::Answering | RequestPhase::Completed => {
                    st.return_intensity = st.return_intensity.max(op);
                }
                RequestPhase::Thinking => {
                    st.thinking_intensity = st.thinking_intensity.max(f.thinking_breath(now_secs));
                }
                RequestPhase::ToolCalling | RequestPhase::Cancelled => {
                    st.tool_intensity = st.tool_intensity.max(op);
                }
                _ => {
                    st.active_intensity = st.active_intensity.max(op);
                }
            }
        }
    }
    st
}

pub(crate) fn provider_state_from_flights(
    flights: &[FlowFlight],
    provider_key: &str,
    now_secs: f64,
) -> NodeVisualState {
    let mut st = NodeVisualState::default();
    for f in flights {
        if f.provider_key != provider_key || !f.is_alive(now_secs) {
            continue;
        }
        let op = f.opacity(now_secs);
        st.opacity = st.opacity.max(op);
        if f.is_active() {
            st.is_live = true;
            st.phase_badge = Some(f.phase_badge(now_secs));
        }
        if f.is_error {
            st.error_intensity = st.error_intensity.max(op);
        } else {
            match f.phase {
                RequestPhase::Thinking => {
                    st.thinking_intensity = st.thinking_intensity.max(f.thinking_breath(now_secs));
                }
                RequestPhase::ToolCalling | RequestPhase::Cancelled => {
                    st.tool_intensity = st.tool_intensity.max(op);
                }
                RequestPhase::Answering | RequestPhase::Completed => {
                    st.return_intensity = st.return_intensity.max(op);
                }
                _ => {
                    st.active_intensity = st.active_intensity.max(op);
                }
            }
        }
    }
    st
}

pub(crate) fn socket_flashes_from_flights(
    flights: &[FlowFlight],
    now_secs: f64,
) -> SocketFlashState {
    let mut s = SocketFlashState::default();
    for f in flights {
        if !f.is_alive(now_secs) {
            continue;
        }
        let op = f.opacity(now_secs);
        match f.phase {
            RequestPhase::Routing => {
                s.ingress_outbound = s.ingress_outbound.max(0.75 * op);
                s.egress_outbound = s.egress_outbound.max(0.65 * op);
            }
            RequestPhase::Thinking => {
                s.egress_outbound = s.egress_outbound.max(0.55 * f.thinking_breath(now_secs));
            }
            RequestPhase::ToolCalling => {
                s.egress_outbound = s.egress_outbound.max(0.80 * op);
            }
            RequestPhase::Answering | RequestPhase::Completed => {
                s.egress_return = s.egress_return.max(0.80 * op);
                s.ingress_return = s.ingress_return.max(0.80 * op);
            }
            RequestPhase::Failed => {
                s.ingress_outbound = s.ingress_outbound.max(0.60 * op);
            }
            _ => {}
        }
    }
    s
}

pub(crate) fn hub_charge_from_flights(flights: &[FlowFlight], now_secs: f64) -> (f32, f32) {
    let mut outbound: f32 = 0.0;
    let mut returning: f32 = 0.0;
    for f in flights {
        if f.is_error || f.is_cancelled() || !f.is_alive(now_secs) {
            continue;
        }
        let op = f.opacity(now_secs);
        match f.phase {
            RequestPhase::Answering | RequestPhase::Completed => {
                returning = returning.max(0.85 * op);
            }
            RequestPhase::Thinking => {
                outbound = outbound.max(0.65 * f.thinking_breath(now_secs));
            }
            _ => {
                outbound = outbound.max(0.85 * op);
            }
        }
    }
    (outbound.clamp(0.0, 1.0), returning.clamp(0.0, 1.0))
}
