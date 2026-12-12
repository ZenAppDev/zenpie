//! Deterministic 4-phase round-trip + 10-second post-completion retention state machine
//! (`FlowEngine`) with telemetry-refresh awareness and zero-idle-CPU repaint cadence.

use std::collections::{HashMap, VecDeque};

use super::snapshot::{
    canonical_agent_key, resolve_trace_model_label, resolve_trace_provider_key,
    trace_activity_at_ms,
};
use super::{
    ERROR_TRANSIT_SECS, FLOW_RETENTION_SECS, HUB_RIPPLE_SECS, INITIAL_ANIMATED_WINDOW_MS,
    LIVE_RETENTION_WINDOW_MS, MAX_CONCURRENT_FLIGHTS, PHASE1_SECS, PHASE2_SECS, PHASE3_SECS,
    PHASE4_SECS, PROVIDER_DWELL_SECS, RETENTION_FADE_SECS, ROUND_TRIP_SECS, SEEN_ID_CAPACITY,
    ease_in_out_cubic, ease_out_cubic,
};
use crate::federation::TraceRow;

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

/// Repaint schedule tier allowing 60fps during active transit, gentle low-CPU updates during
/// 10-second retention, and strict 0% CPU when idle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AnimationCadence {
    /// Active packet transit or hub ripple (`16ms` / 60fps).
    ActiveTransit,
    /// Final 3-second smooth opacity fade-out of retained flows (`33ms` / 30fps).
    RetentionFade,
    /// Calm illuminated 10-second retention hold with live countdown (`250ms`).
    RetentionHold,
    /// Completely settled (`0%` CPU — no timer scheduled).
    Idle,
}

/// Distinct visual lifecycle stage of a tracked flow.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum FlightStage {
    /// Actively animating outbound / return surge.
    Active,
    /// Finished transit; retained visibly for 10 seconds with `(remaining_secs, opacity)`.
    Retained { remaining_secs: f32, opacity: f32 },
    /// Retention window has elapsed.
    Expired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TraceSignature {
    total_ms: u64,
    output_tokens: Option<u64>,
    status: u16,
}

impl TraceSignature {
    fn of(tr: &TraceRow) -> Self {
        Self {
            total_ms: tr.total_ms,
            output_tokens: tr.output_tokens,
            status: tr.status,
        }
    }
}

/// Active or 10-second-retained flight spawned by a real incoming request trace.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FlowFlight {
    pub(crate) request_id: String,
    pub(crate) agent_key: String,
    pub(crate) provider_key: String,
    pub(crate) model_label: String,
    pub(crate) is_error: bool,
    pub(crate) spawned_at: f64,
    /// Optional explicit anchor (in engine seconds) when the 10-second retention clock started
    /// (refreshed when streaming `update_telemetry` completes, or backdated on cold-open).
    pub(crate) retention_started_at: Option<f64>,
    pub(crate) outbound_hub_rippled: bool,
    pub(crate) return_hub_rippled: bool,
}

impl FlowFlight {
    #[inline]
    pub(crate) fn transit_secs(&self) -> f32 {
        if self.is_error {
            ERROR_TRANSIT_SECS
        } else {
            ROUND_TRIP_SECS
        }
    }

    #[inline]
    pub(crate) fn age(&self, now_secs: f64) -> f32 {
        (now_secs - self.spawned_at).max(0.0) as f32
    }

    /// Engine timestamp (seconds) at which this flight enters its 10-second post-completion hold.
    #[inline]
    pub(crate) fn retention_anchor(&self) -> f64 {
        self.retention_started_at
            .unwrap_or_else(|| self.spawned_at + f64::from(self.transit_secs()))
    }

    /// Engine timestamp (seconds) at which this flight expires completely.
    #[inline]
    pub(crate) fn expires_at(&self) -> f64 {
        self.retention_anchor() + f64::from(FLOW_RETENTION_SECS)
    }

    #[inline]
    pub(crate) fn is_alive(&self, now_secs: f64) -> bool {
        now_secs < self.expires_at()
    }

    /// Seconds remaining in the 10-second post-completion retention hold (`None` while in transit
    /// or after expiration).
    pub(crate) fn retention_remaining_secs(&self, now_secs: f64) -> Option<f32> {
        let anchor = self.retention_anchor();
        if now_secs < anchor {
            return None;
        }
        let elapsed = (now_secs - anchor) as f32;
        let rem = FLOW_RETENTION_SECS - elapsed;
        (rem > 0.0).then_some(rem.clamp(0.0, FLOW_RETENTION_SECS))
    }

    /// Normalized retention opacity (`1.0` during steady 7s hold, smooth cubic ease-out `1.0 -> 0.0`
    /// over final 3s).
    pub(crate) fn retention_opacity(&self, now_secs: f64) -> f32 {
        let Some(rem) = self.retention_remaining_secs(now_secs) else {
            return 0.0;
        };
        if rem >= RETENTION_FADE_SECS {
            1.0
        } else {
            let fade_progress = 1.0 - (rem / RETENTION_FADE_SECS).clamp(0.0, 1.0);
            (1.0 - ease_out_cubic(fade_progress)).clamp(0.0, 1.0)
        }
    }

    /// Current lifecycle stage at `now_secs`.
    #[cfg(test)]
    pub(crate) fn stage(&self, now_secs: f64) -> FlightStage {
        if !self.is_alive(now_secs) {
            return FlightStage::Expired;
        }
        if let Some(remaining_secs) = self.retention_remaining_secs(now_secs) {
            FlightStage::Retained {
                remaining_secs,
                opacity: self.retention_opacity(now_secs),
            }
        } else {
            FlightStage::Active
        }
    }

    #[inline]
    pub(crate) fn is_in_retention_fade(&self, now_secs: f64) -> bool {
        self.retention_remaining_secs(now_secs)
            .is_some_and(|rem| rem < RETENTION_FADE_SECS)
    }

    /// Phase 1 (`Agent -> Hub` outbound pulse) progress `Some(0.0..=1.0)` while in transit.
    pub(crate) fn phase1_t(&self, now_secs: f64) -> Option<f32> {
        if self.is_error || now_secs >= self.retention_anchor() {
            return None;
        }
        let age = self.age(now_secs);
        (age <= PHASE1_SECS).then(|| ease_in_out_cubic(age / PHASE1_SECS))
    }

    /// Phase 2 (`Hub -> Provider` outbound pulse) progress `Some(0.0..=1.0)` while in transit.
    pub(crate) fn phase2_t(&self, now_secs: f64) -> Option<f32> {
        if self.is_error || now_secs >= self.retention_anchor() {
            return None;
        }
        let age = self.age(now_secs);
        let start = PHASE1_SECS;
        let end = start + PHASE2_SECS;
        (age >= start && age <= end).then(|| ease_in_out_cubic((age - start) / PHASE2_SECS))
    }

    /// Brief dwell progress `Some(0.0..=1.0)` at the Provider node before response ignition.
    pub(crate) fn provider_dwell_t(&self, now_secs: f64) -> Option<f32> {
        if self.is_error || now_secs >= self.retention_anchor() {
            return None;
        }
        let age = self.age(now_secs);
        let start = PHASE1_SECS + PHASE2_SECS;
        let end = start + PROVIDER_DWELL_SECS;
        (age >= start && age <= end).then(|| ((age - start) / PROVIDER_DWELL_SECS).clamp(0.0, 1.0))
    }

    /// Phase 3 (`Provider -> Hub` return stream) curve parameter sweeping `1.0 -> 0.0`.
    pub(crate) fn phase3_return_t(&self, now_secs: f64) -> Option<f32> {
        if self.is_error || now_secs >= self.retention_anchor() {
            return None;
        }
        let age = self.age(now_secs);
        let start = PHASE1_SECS + PHASE2_SECS + PROVIDER_DWELL_SECS;
        let end = start + PHASE3_SECS;
        (age >= start && age <= end).then(|| 1.0 - ease_in_out_cubic((age - start) / PHASE3_SECS))
    }

    /// Phase 4 (`Hub -> Agent` return delivery) curve parameter sweeping `1.0 -> 0.0`.
    pub(crate) fn phase4_return_t(&self, now_secs: f64) -> Option<f32> {
        if self.is_error || now_secs >= self.retention_anchor() {
            return None;
        }
        let age = self.age(now_secs);
        let start = PHASE1_SECS + PHASE2_SECS + PROVIDER_DWELL_SECS + PHASE3_SECS;
        let end = start + PHASE4_SECS;
        (age >= start && age <= end).then(|| 1.0 - ease_in_out_cubic((age - start) / PHASE4_SECS))
    }

    /// Error surge progress `Some(0.0..=1.0)` traveling `Agent -> Hub`.
    pub(crate) fn error_pulse_t(&self, now_secs: f64) -> Option<f32> {
        if !self.is_error || now_secs >= self.retention_anchor() {
            return None;
        }
        let age = self.age(now_secs);
        let span = 0.65_f32;
        (age <= span).then(|| ease_in_out_cubic(age / span))
    }

    /// Error rejection bounce sweeping `1.0 -> 0.0` back along `Hub -> Agent`.
    pub(crate) fn error_return_t(&self, now_secs: f64) -> Option<f32> {
        if !self.is_error || now_secs >= self.retention_anchor() {
            return None;
        }
        let age = self.age(now_secs);
        let start = 0.78_f32;
        let span = 0.62_f32;
        (age >= start && age <= start + span).then(|| 1.0 - ease_in_out_cubic((age - start) / span))
    }

    #[inline]
    pub(crate) fn is_outbound(&self, now_secs: f64) -> bool {
        self.phase1_t(now_secs).is_some() || self.phase2_t(now_secs).is_some()
    }

    #[inline]
    pub(crate) fn is_returning(&self, now_secs: f64) -> bool {
        self.phase3_return_t(now_secs).is_some() || self.phase4_return_t(now_secs).is_some()
    }

    #[inline]
    pub(crate) fn is_in_transit(&self, now_secs: f64) -> bool {
        self.is_outbound(now_secs)
            || self.is_returning(now_secs)
            || self.provider_dwell_t(now_secs).is_some()
            || self.error_pulse_t(now_secs).is_some()
            || self.error_return_t(now_secs).is_some()
    }

    /// Active outbound ingress rail intensity (`0.0..=1.0`) while outbound transit is live.
    pub(crate) fn outbound_ingress_intensity(&self, now_secs: f64) -> f32 {
        if self.is_error || now_secs >= self.retention_anchor() {
            return 0.0;
        }
        let age = self.age(now_secs);
        let return_start = PHASE1_SECS + PHASE2_SECS + PROVIDER_DWELL_SECS + PHASE3_SECS;
        if age >= return_start + PHASE4_SECS * 0.90 {
            return 0.0;
        }
        let rise = (age / 0.14).clamp(0.30, 1.0);
        if age <= return_start {
            rise
        } else {
            let fade = 1.0 - ((age - return_start) / (PHASE4_SECS * 0.90)).clamp(0.0, 1.0);
            rise * fade * fade
        }
    }

    /// Return ingress rail intensity during active return (`1.0`) and 10s retention (`0.62 * fade`).
    pub(crate) fn return_ingress_intensity(&self, now_secs: f64) -> f32 {
        if self.is_error || !self.is_alive(now_secs) {
            return 0.0;
        }
        if self.retention_remaining_secs(now_secs).is_some() {
            return 0.62 * self.retention_opacity(now_secs);
        }
        let age = self.age(now_secs);
        let start = PHASE1_SECS + PHASE2_SECS + PROVIDER_DWELL_SECS + PHASE3_SECS * 0.90;
        if age < start {
            return 0.0;
        }
        ((age - start) / 0.18).clamp(0.0, 1.0)
    }

    pub(crate) fn ingress_intensity(&self, now_secs: f64) -> f32 {
        if !self.is_alive(now_secs) {
            return 0.0;
        }
        if self.is_error {
            if self.retention_remaining_secs(now_secs).is_some() {
                return 0.62 * self.retention_opacity(now_secs);
            }
            return (self.age(now_secs) / 0.18).clamp(0.25, 1.0);
        }
        self.outbound_ingress_intensity(now_secs)
            .max(self.return_ingress_intensity(now_secs))
    }

    pub(crate) fn outbound_egress_intensity(&self, now_secs: f64) -> f32 {
        if self.is_error || now_secs >= self.retention_anchor() {
            return 0.0;
        }
        let age = self.age(now_secs);
        let start = PHASE1_SECS * 0.88;
        let return_start = PHASE1_SECS + PHASE2_SECS + PROVIDER_DWELL_SECS;
        if age < start || age >= return_start + PHASE3_SECS * 0.90 {
            return 0.0;
        }
        let rise = ((age - start) / 0.16).clamp(0.0, 1.0);
        if age <= return_start {
            rise
        } else {
            let fade = 1.0 - ((age - return_start) / (PHASE3_SECS * 0.90)).clamp(0.0, 1.0);
            rise * fade * fade
        }
    }

    pub(crate) fn return_egress_intensity(&self, now_secs: f64) -> f32 {
        if self.is_error || !self.is_alive(now_secs) {
            return 0.0;
        }
        if self.retention_remaining_secs(now_secs).is_some() {
            return 0.62 * self.retention_opacity(now_secs);
        }
        let age = self.age(now_secs);
        let start = PHASE1_SECS + PHASE2_SECS + PROVIDER_DWELL_SECS * 0.55;
        if age < start {
            return 0.0;
        }
        ((age - start) / 0.18).clamp(0.0, 1.0)
    }

    pub(crate) fn egress_intensity(&self, now_secs: f64) -> f32 {
        if self.is_error || !self.is_alive(now_secs) {
            return 0.0;
        }
        self.outbound_egress_intensity(now_secs)
            .max(self.return_egress_intensity(now_secs))
    }

    /// Subtle arrival ripple at the Agent node when the return response lands.
    pub(crate) fn agent_return_pulse_t(&self, now_secs: f64) -> Option<f32> {
        if self.is_error || self.retention_started_at.is_some() {
            return None;
        }
        let arrival = ROUND_TRIP_SECS - 0.06;
        let age = self.age(now_secs);
        (age >= arrival && age <= arrival + 0.95).then(|| ease_out_cubic((age - arrival) / 0.95))
    }

    /// Subtle arrival ripple at the Provider node when outbound request arrives.
    pub(crate) fn provider_pulse_t(&self, now_secs: f64) -> Option<f32> {
        if self.is_error || self.retention_started_at.is_some() {
            return None;
        }
        let arrival = PHASE1_SECS + PHASE2_SECS * 0.90;
        let age = self.age(now_secs);
        (age >= arrival && age <= arrival + 0.95).then(|| ease_out_cubic((age - arrival) / 0.95))
    }
}

/// Concentric radial pulse wave emitted from the ZenPie Hub on outbound or return transit.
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
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct NodeVisualState {
    /// Active in-flight transit intensity (`0.0..=1.0`).
    pub(crate) active_intensity: f32,
    /// Active return-phase intensity (`0.0..=1.0`).
    pub(crate) return_intensity: f32,
    /// Error intensity (`0.0..=1.0`).
    pub(crate) error_intensity: f32,
    /// Post-completion 10-second retention opacity (`0.0..=1.0`) when not actively in transit.
    pub(crate) retained_opacity: f32,
    /// Remaining fraction (`1.0 -> 0.0`) of the 10-second retention period for the subtle node meter.
    pub(crate) retention_fraction: Option<f32>,
    /// Remaining integer seconds for badge/tooltip readout.
    pub(crate) retention_remaining_secs: Option<f32>,
    /// True if any flight involving this node is currently in active moving transit.
    pub(crate) is_in_transit: bool,
    pub(crate) pulse_progress: Option<f32>,
    pub(crate) return_pulse_progress: Option<f32>,
}

/// Aggregated directional flash intensities (`0.0..=1.0`) for Hub ingress & egress sockets.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct SocketFlashState {
    pub(crate) ingress_outbound: f32,
    pub(crate) ingress_return: f32,
    pub(crate) egress_outbound: f32,
    pub(crate) egress_return: f32,
}

/// Pure deterministic animation & 10-second retention state machine.
#[derive(Debug, Default)]
pub(crate) struct FlowEngine {
    initialized: bool,
    seen_ids: VecDeque<String>,
    seen_sigs: HashMap<String, TraceSignature>,
    flights: Vec<FlowFlight>,
    ripples: Vec<HubRipple>,
    halo_angle_deg: f32,
    last_tick_secs: Option<f64>,
}

impl FlowEngine {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Ingest the latest ordered trace list (newest-first).
    ///
    /// - On initial page open, traces completed within `LIVE_RETENTION_WINDOW_MS` (10s) are restored:
    ///   very recent (`<= 2.5s`) play a crisp transit, older (`2.5s..10s`) open calmly in Retained
    ///   state for their exact remaining seconds.
    /// - On live updates, new request IDs spawn a full transit + 10s retention; existing IDs whose
    ///   streaming telemetry updates (`total_ms` / `output_tokens` / `status`) refresh the 10-second
    ///   retention clock from completion time!
    pub(crate) fn ingest_traces(
        &mut self,
        traces: &[TraceRow],
        now_secs: f64,
        now_unix_ms: u64,
    ) -> bool {
        if !self.initialized {
            self.initialized = true;
            let retention_cutoff = now_unix_ms.saturating_sub(LIVE_RETENTION_WINDOW_MS);
            let mut spawned = 0usize;
            for tr in traces.iter().take(SEEN_ID_CAPACITY) {
                self.remember_trace(tr);
                let activity_ms = trace_activity_at_ms(tr);
                if tr.started_at_ms > 0 && activity_ms >= retention_cutoff && spawned < 4 {
                    let elapsed_ms = now_unix_ms.saturating_sub(activity_ms);
                    if elapsed_ms <= INITIAL_ANIMATED_WINDOW_MS {
                        let offset = (elapsed_ms as f64 / 1000.0).min(0.45);
                        self.push_flight(tr, now_secs - offset, None);
                    } else {
                        let elapsed_secs = elapsed_ms as f64 / 1000.0;
                        let anchor = now_secs - elapsed_secs;
                        self.push_flight(tr, anchor - f64::from(ROUND_TRIP_SECS), Some(anchor));
                    }
                    spawned += 1;
                }
            }
            return spawned > 0;
        }

        let mut fresh: Vec<&TraceRow> = Vec::new();
        let mut refreshed = false;
        for tr in traces.iter().take(32) {
            let sig = TraceSignature::of(tr);
            match self.seen_sigs.get(&tr.request_id).copied() {
                None => fresh.push(tr),
                Some(prev) if prev != sig => {
                    self.seen_sigs.insert(tr.request_id.clone(), sig);
                    let activity_ms = trace_activity_at_ms(tr);
                    if tr.started_at_ms > 0
                        && activity_ms >= now_unix_ms.saturating_sub(LIVE_RETENTION_WINDOW_MS)
                    {
                        self.refresh_completed_flight(tr, now_secs);
                        refreshed = true;
                    }
                }
                Some(_) => {}
            }
        }
        let spawned_any = !fresh.is_empty() || refreshed;
        for (idx, tr) in fresh.into_iter().rev().enumerate() {
            self.remember_trace(tr);
            let stagger = (idx as f64) * 0.14;
            self.push_flight(tr, now_secs + stagger, None);
        }
        spawned_any
    }

    fn remember_trace(&mut self, tr: &TraceRow) {
        if tr.request_id.is_empty() {
            return;
        }
        let sig = TraceSignature::of(tr);
        if let Some(existing) = self.seen_sigs.get_mut(&tr.request_id) {
            *existing = sig;
            return;
        }
        self.seen_sigs.insert(tr.request_id.clone(), sig);
        self.seen_ids.push_back(tr.request_id.clone());
        while self.seen_ids.len() > SEEN_ID_CAPACITY {
            if let Some(old) = self.seen_ids.pop_front() {
                self.seen_sigs.remove(&old);
            }
        }
    }

    fn refresh_completed_flight(&mut self, tr: &TraceRow, now_secs: f64) {
        let is_error = tr.status >= 400 || tr.error_summary.is_some();
        let model_label = resolve_trace_model_label(tr).unwrap_or_default();
        if let Some(existing) = self
            .flights
            .iter_mut()
            .find(|f| f.request_id == tr.request_id)
        {
            existing.is_error = is_error;
            if !model_label.is_empty() {
                existing.model_label = model_label;
            }
            // Keep active transit if still mid-animation; otherwise anchor 10s retention to NOW!
            let natural_end = existing.spawned_at + f64::from(existing.transit_secs());
            existing.retention_started_at = Some(now_secs.max(natural_end));
        } else {
            // Flight already expired while streaming was still running -> hold cleanly for 10s from completion.
            self.push_flight(tr, now_secs - f64::from(ROUND_TRIP_SECS), Some(now_secs));
        }
    }

    fn push_flight(&mut self, tr: &TraceRow, spawned_at: f64, retention_started_at: Option<f64>) {
        let agent_key = canonical_agent_key(&tr.agent);
        let provider_key = resolve_trace_provider_key(tr);
        let model_label = resolve_trace_model_label(tr).unwrap_or_default();
        let is_error = tr.status >= 400 || tr.error_summary.is_some();
        let already_retained = retention_started_at.is_some();
        self.flights.push(FlowFlight {
            request_id: tr.request_id.clone(),
            agent_key,
            provider_key,
            model_label,
            is_error,
            spawned_at,
            retention_started_at,
            outbound_hub_rippled: already_retained,
            return_hub_rippled: already_retained,
        });
        if self.flights.len() > MAX_CONCURRENT_FLIGHTS {
            let excess = self.flights.len() - MAX_CONCURRENT_FLIGHTS;
            self.flights.drain(0..excess);
        }
    }

    /// Advance internal timers, trigger outbound & return hub pulses, and prune expired items.
    pub(crate) fn advance(&mut self, now_secs: f64) {
        let dt = self
            .last_tick_secs
            .map(|prev| (now_secs - prev).clamp(0.0, 0.1) as f32)
            .unwrap_or(0.0);
        self.last_tick_secs = Some(now_secs);

        let return_trigger_at =
            PHASE1_SECS + PHASE2_SECS + PROVIDER_DWELL_SECS + PHASE3_SECS * 0.94;
        for f in &mut self.flights {
            let age = f.age(now_secs);
            let outbound_trigger = if f.is_error { 0.62 } else { PHASE1_SECS * 0.94 };
            if !f.outbound_hub_rippled && age >= outbound_trigger {
                f.outbound_hub_rippled = true;
                let impact_at = f.spawned_at + f64::from(outbound_trigger);
                if (now_secs - impact_at).max(0.0) < f64::from(HUB_RIPPLE_SECS) {
                    self.ripples.push(HubRipple {
                        spawned_at: impact_at,
                        kind: if f.is_error {
                            RippleKind::Error
                        } else {
                            RippleKind::Outbound
                        },
                    });
                }
            }
            if !f.is_error && !f.return_hub_rippled && age >= return_trigger_at {
                f.return_hub_rippled = true;
                let impact_at = f.spawned_at + f64::from(return_trigger_at);
                if (now_secs - impact_at).max(0.0) < f64::from(HUB_RIPPLE_SECS) {
                    self.ripples.push(HubRipple {
                        spawned_at: impact_at,
                        kind: RippleKind::Return,
                    });
                }
            }
        }

        self.flights.retain(|f| f.is_alive(now_secs));
        self.ripples
            .retain(|r| (now_secs - r.spawned_at).max(0.0) < f64::from(HUB_RIPPLE_SECS));

        let in_transit = self.flights.iter().any(|f| f.is_in_transit(now_secs));
        if in_transit {
            self.halo_angle_deg = (self.halo_angle_deg + 42.0 * dt) % 360.0;
        }
    }

    /// True if any flight is actively moving or any hub pulse ring is expanding.
    pub(crate) fn has_active_transit(&self, now_secs: f64) -> bool {
        self.flights.iter().any(|f| f.is_in_transit(now_secs))
            || self
                .ripples
                .iter()
                .any(|r| (now_secs - r.spawned_at).max(0.0) < f64::from(HUB_RIPPLE_SECS))
    }

    /// True if any flight or ripple is alive (either actively transiting or within 10s retention).
    #[cfg(test)]
    pub(crate) fn has_live_activity(&self, now_secs: f64) -> bool {
        self.flights.iter().any(|f| f.is_alive(now_secs))
            || self
                .ripples
                .iter()
                .any(|r| (now_secs - r.spawned_at).max(0.0) < f64::from(HUB_RIPPLE_SECS))
    }

    /// Determine the optimal CPU-saving repaint cadence at `now_secs`.
    pub(crate) fn repaint_cadence(&self, now_secs: f64) -> AnimationCadence {
        if self.has_active_transit(now_secs) {
            AnimationCadence::ActiveTransit
        } else if self
            .flights
            .iter()
            .any(|f| f.is_in_retention_fade(now_secs))
        {
            AnimationCadence::RetentionFade
        } else if !self.flights.is_empty() {
            AnimationCadence::RetentionHold
        } else {
            AnimationCadence::Idle
        }
    }

    /// Maximum remaining retention seconds across currently retained flights (`None` if none retained).
    pub(crate) fn max_retention_remaining_secs(&self, now_secs: f64) -> Option<f32> {
        self.flights
            .iter()
            .filter_map(|f| f.retention_remaining_secs(now_secs))
            .fold(None, |acc, v| Some(acc.map_or(v, |cur: f32| cur.max(v))))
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

    #[cfg(test)]
    pub(crate) fn agent_state(&self, agent_key: &str, now_secs: f64) -> NodeVisualState {
        agent_state_from_flights(&self.flights, agent_key, now_secs)
    }

    #[cfg(test)]
    pub(crate) fn provider_state(&self, provider_key: &str, now_secs: f64) -> NodeVisualState {
        provider_state_from_flights(&self.flights, provider_key, now_secs)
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
        let intensity = f.ingress_intensity(now_secs);
        if f.is_in_transit(now_secs) {
            st.is_in_transit = true;
        }
        if f.is_error {
            st.error_intensity = st.error_intensity.max(intensity);
        } else {
            st.active_intensity = st.active_intensity.max(intensity);
            st.return_intensity = st
                .return_intensity
                .max(f.return_ingress_intensity(now_secs));
        }
        if let Some(rem) = f.retention_remaining_secs(now_secs) {
            let op = f.retention_opacity(now_secs);
            st.retained_opacity = st.retained_opacity.max(op);
            st.retention_remaining_secs =
                Some(st.retention_remaining_secs.map_or(rem, |cur| cur.max(rem)));
            let frac = (rem / FLOW_RETENTION_SECS).clamp(0.0, 1.0);
            st.retention_fraction = Some(st.retention_fraction.map_or(frac, |cur| cur.max(frac)));
        }
        if let Some(rp) = f.agent_return_pulse_t(now_secs) {
            st.return_pulse_progress = Some(st.return_pulse_progress.map_or(rp, |cur| cur.min(rp)));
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
        let intensity = f.egress_intensity(now_secs);
        if f.is_in_transit(now_secs) {
            st.is_in_transit = true;
        }
        if !f.is_error {
            st.active_intensity = st.active_intensity.max(intensity);
            st.return_intensity = st.return_intensity.max(f.return_egress_intensity(now_secs));
        } else {
            st.error_intensity = st.error_intensity.max(f.ingress_intensity(now_secs) * 0.5);
        }
        if let Some(rem) = f.retention_remaining_secs(now_secs) {
            let op = f.retention_opacity(now_secs);
            st.retained_opacity = st.retained_opacity.max(op);
            st.retention_remaining_secs =
                Some(st.retention_remaining_secs.map_or(rem, |cur| cur.max(rem)));
            let frac = (rem / FLOW_RETENTION_SECS).clamp(0.0, 1.0);
            st.retention_fraction = Some(st.retention_fraction.map_or(frac, |cur| cur.max(frac)));
        }
        if let Some(p) = f.provider_pulse_t(now_secs) {
            st.pulse_progress = Some(st.pulse_progress.map_or(p, |cur| cur.min(p)));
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
        if let Some(t) = f.phase1_t(now_secs) {
            let near_hit = ((t - 0.65) / 0.35).clamp(0.0, 1.0);
            s.ingress_outbound = s.ingress_outbound.max(near_hit);
        }
        if let Some(t) = f.error_pulse_t(now_secs) {
            let near_hit = ((t - 0.65) / 0.35).clamp(0.0, 1.0);
            s.ingress_outbound = s.ingress_outbound.max(near_hit * 0.8);
        }
        if let Some(t) = f.phase2_t(now_secs) {
            let near_launch = (1.0 - t / 0.38).clamp(0.0, 1.0);
            s.egress_outbound = s.egress_outbound.max(near_launch);
        }
        if let Some(t) = f.phase3_return_t(now_secs) {
            let near_hit = ((0.35 - t) / 0.35).clamp(0.0, 1.0);
            s.egress_return = s.egress_return.max(near_hit);
        }
        if let Some(t) = f.phase4_return_t(now_secs) {
            let near_launch = ((t - 0.62) / 0.38).clamp(0.0, 1.0);
            s.ingress_return = s.ingress_return.max(near_launch);
        }
        s.ingress_outbound = s
            .ingress_outbound
            .max(f.outbound_ingress_intensity(now_secs) * 0.38);
        s.ingress_return = s
            .ingress_return
            .max(f.return_ingress_intensity(now_secs) * 0.48);
        s.egress_outbound = s
            .egress_outbound
            .max(f.outbound_egress_intensity(now_secs) * 0.38);
        s.egress_return = s
            .egress_return
            .max(f.return_egress_intensity(now_secs) * 0.48);
    }
    SocketFlashState {
        ingress_outbound: s.ingress_outbound.clamp(0.0, 1.0),
        ingress_return: s.ingress_return.clamp(0.0, 1.0),
        egress_outbound: s.egress_outbound.clamp(0.0, 1.0),
        egress_return: s.egress_return.clamp(0.0, 1.0),
    }
}

pub(crate) fn hub_charge_from_flights(flights: &[FlowFlight], now_secs: f64) -> (f32, f32) {
    let mut outbound: f32 = 0.0;
    let mut returning: f32 = 0.0;
    for f in flights {
        if f.is_error || !f.is_alive(now_secs) {
            continue;
        }
        if let Some(t) = f.phase1_t(now_secs) {
            outbound = outbound.max(((t - 0.60) / 0.40).clamp(0.0, 1.0));
        }
        if let Some(t) = f.phase2_t(now_secs) {
            outbound = outbound.max((1.0 - t * 0.65).clamp(0.25, 1.0));
        }
        if let Some(t) = f.phase3_return_t(now_secs) {
            returning = returning.max(((0.45 - t) / 0.45).clamp(0.0, 1.0));
        }
        if let Some(t) = f.phase4_return_t(now_secs) {
            returning = returning.max((0.25 + t * 0.75).clamp(0.25, 1.0));
        }
        if f.retention_remaining_secs(now_secs).is_some() {
            returning = returning.max(0.28 * f.retention_opacity(now_secs));
        }
    }
    (outbound.clamp(0.0, 1.0), returning.clamp(0.0, 1.0))
}
