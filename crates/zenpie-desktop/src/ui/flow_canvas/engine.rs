//! Deterministic 4-phase round-trip animation state machine (`FlowEngine`) for real request flights.

use std::collections::{HashSet, VecDeque};

use super::snapshot::{canonical_agent_key, canonical_provider_key, short_model_label};
use super::{
    ERROR_LIFETIME_SECS, HUB_RIPPLE_SECS, INITIAL_RECENT_TRACE_WINDOW_MS, MAX_CONCURRENT_FLIGHTS,
    PHASE1_SECS, PHASE2_SECS, PHASE3_SECS, PHASE4_SECS, PROVIDER_DWELL_SECS, ROUND_TRIP_SECS,
    SEEN_ID_CAPACITY, SUCCESS_LIFETIME_SECS, ease_in_out_cubic, ease_out_cubic,
};
use crate::federation::TraceRow;

/// Direction of a traveling neon-charging surge along a cubic Bezier conduit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FlowDirection {
    /// Outbound request traveling `Agent -> Hub -> Provider` (`t: 0.0 -> 1.0`).
    Forward,
    /// Return response flowing `Provider -> Hub -> Agent` (`t: 1.0 -> 0.0`).
    Reverse,
}

/// Visual polarity of an expanding radial ripple emitted from the ZenPie Hub.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RippleKind {
    Outbound,
    Return,
    Error,
}

/// Active round-trip flight spawned by a real incoming request trace.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FlowFlight {
    pub(crate) request_id: String,
    pub(crate) agent_key: String,
    pub(crate) provider_key: String,
    pub(crate) model_label: String,
    pub(crate) is_error: bool,
    pub(crate) spawned_at: f64,
    pub(crate) outbound_hub_rippled: bool,
    pub(crate) return_hub_rippled: bool,
}

impl FlowFlight {
    #[inline]
    pub(crate) fn lifetime_secs(&self) -> f32 {
        if self.is_error {
            ERROR_LIFETIME_SECS
        } else {
            SUCCESS_LIFETIME_SECS
        }
    }

    #[inline]
    pub(crate) fn age(&self, now_secs: f64) -> f32 {
        (now_secs - self.spawned_at).max(0.0) as f32
    }

    /// Phase 1 (`Agent -> Hub` outbound charge) progress `Some(0.0..=1.0)` while in transit.
    pub(crate) fn phase1_t(&self, now_secs: f64) -> Option<f32> {
        if self.is_error {
            return None;
        }
        let age = self.age(now_secs);
        (age <= PHASE1_SECS).then(|| ease_in_out_cubic(age / PHASE1_SECS))
    }

    /// Phase 2 (`Hub -> Provider` outbound charge) progress `Some(0.0..=1.0)` while in transit.
    pub(crate) fn phase2_t(&self, now_secs: f64) -> Option<f32> {
        if self.is_error {
            return None;
        }
        let age = self.age(now_secs);
        let start = PHASE1_SECS;
        let end = start + PHASE2_SECS;
        (age >= start && age <= end).then(|| ease_in_out_cubic((age - start) / PHASE2_SECS))
    }

    /// Brief dwell progress `Some(0.0..=1.0)` at the Provider/Model node as response ignition flips.
    pub(crate) fn provider_dwell_t(&self, now_secs: f64) -> Option<f32> {
        if self.is_error {
            return None;
        }
        let age = self.age(now_secs);
        let start = PHASE1_SECS + PHASE2_SECS;
        let end = start + PROVIDER_DWELL_SECS;
        (age >= start && age <= end).then(|| ((age - start) / PROVIDER_DWELL_SECS).clamp(0.0, 1.0))
    }

    /// Phase 3 (`Provider -> Hub` return neon stream) curve parameter sweeping `1.0 -> 0.0`.
    pub(crate) fn phase3_return_t(&self, now_secs: f64) -> Option<f32> {
        if self.is_error {
            return None;
        }
        let age = self.age(now_secs);
        let start = PHASE1_SECS + PHASE2_SECS + PROVIDER_DWELL_SECS;
        let end = start + PHASE3_SECS;
        (age >= start && age <= end).then(|| 1.0 - ease_in_out_cubic((age - start) / PHASE3_SECS))
    }

    /// Phase 4 (`Hub -> Agent` return neon delivery) curve parameter sweeping `1.0 -> 0.0`.
    pub(crate) fn phase4_return_t(&self, now_secs: f64) -> Option<f32> {
        if self.is_error {
            return None;
        }
        let age = self.age(now_secs);
        let start = PHASE1_SECS + PHASE2_SECS + PROVIDER_DWELL_SECS + PHASE3_SECS;
        let end = start + PHASE4_SECS;
        (age >= start && age <= end).then(|| 1.0 - ease_in_out_cubic((age - start) / PHASE4_SECS))
    }

    /// Coral-red error surge progress `Some(0.0..=1.0)` traveling `Agent -> Hub`.
    pub(crate) fn error_pulse_t(&self, now_secs: f64) -> Option<f32> {
        if !self.is_error {
            return None;
        }
        let age = self.age(now_secs);
        let span = 0.75_f32;
        (age <= span).then(|| ease_in_out_cubic(age / span))
    }

    /// Coral-red error rejection bounce sweeping `1.0 -> 0.0` back along `Hub -> Agent`.
    pub(crate) fn error_return_t(&self, now_secs: f64) -> Option<f32> {
        if !self.is_error {
            return None;
        }
        let age = self.age(now_secs);
        let start = 0.85_f32;
        let span = 0.70_f32;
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

    pub(crate) fn outbound_ingress_intensity(&self, now_secs: f64) -> f32 {
        if self.is_error {
            return 0.0;
        }
        let age = self.age(now_secs);
        let return_start = PHASE1_SECS + PHASE2_SECS + PROVIDER_DWELL_SECS + PHASE3_SECS;
        if age >= return_start + PHASE4_SECS * 0.95 {
            return 0.0;
        }
        let rise = (age / 0.16).clamp(0.25, 1.0);
        if age <= return_start {
            rise
        } else {
            let fade = 1.0 - ((age - return_start) / (PHASE4_SECS * 0.95)).clamp(0.0, 1.0);
            rise * fade * fade
        }
    }

    pub(crate) fn return_ingress_intensity(&self, now_secs: f64) -> f32 {
        if self.is_error {
            return 0.0;
        }
        let age = self.age(now_secs);
        let life = self.lifetime_secs();
        let start = PHASE1_SECS + PHASE2_SECS + PROVIDER_DWELL_SECS + PHASE3_SECS * 0.92;
        if age < start || age >= life {
            return 0.0;
        }
        let rise = ((age - start) / 0.20).clamp(0.0, 1.0);
        let peak_end = ROUND_TRIP_SECS + 0.35;
        if age <= peak_end {
            rise
        } else {
            let tail = 1.0 - ((age - peak_end) / (life - peak_end)).clamp(0.0, 1.0);
            rise * tail * tail
        }
    }

    pub(crate) fn ingress_intensity(&self, now_secs: f64) -> f32 {
        let age = self.age(now_secs);
        let life = self.lifetime_secs();
        if age >= life {
            return 0.0;
        }
        if self.is_error {
            let rise = (age / 0.20).clamp(0.0, 1.0);
            let fade = if age < 2.1 {
                1.0
            } else {
                1.0 - ((age - 2.1) / (life - 2.1)).clamp(0.0, 1.0)
            };
            return rise * fade * fade;
        }
        self.outbound_ingress_intensity(now_secs)
            .max(self.return_ingress_intensity(now_secs))
    }

    pub(crate) fn outbound_egress_intensity(&self, now_secs: f64) -> f32 {
        if self.is_error {
            return 0.0;
        }
        let age = self.age(now_secs);
        let start = PHASE1_SECS * 0.88;
        let return_start = PHASE1_SECS + PHASE2_SECS + PROVIDER_DWELL_SECS;
        if age < start || age >= return_start + PHASE3_SECS * 0.95 {
            return 0.0;
        }
        let rise = ((age - start) / 0.20).clamp(0.0, 1.0);
        if age <= return_start {
            rise
        } else {
            let fade = 1.0 - ((age - return_start) / (PHASE3_SECS * 0.95)).clamp(0.0, 1.0);
            rise * fade * fade
        }
    }

    pub(crate) fn return_egress_intensity(&self, now_secs: f64) -> f32 {
        if self.is_error {
            return 0.0;
        }
        let age = self.age(now_secs);
        let life = self.lifetime_secs();
        let start = PHASE1_SECS + PHASE2_SECS + PROVIDER_DWELL_SECS * 0.55;
        if age < start || age >= life {
            return 0.0;
        }
        let rise = ((age - start) / 0.22).clamp(0.0, 1.0);
        let peak_end = ROUND_TRIP_SECS + 0.15;
        if age <= peak_end {
            rise
        } else {
            let tail = 1.0 - ((age - peak_end) / (life - peak_end)).clamp(0.0, 1.0);
            rise * tail * tail
        }
    }

    pub(crate) fn egress_intensity(&self, now_secs: f64) -> f32 {
        if self.is_error {
            return 0.0;
        }
        self.outbound_egress_intensity(now_secs)
            .max(self.return_egress_intensity(now_secs))
    }

    pub(crate) fn agent_pulse_t(&self, now_secs: f64) -> Option<f32> {
        let age = self.age(now_secs);
        (age <= 1.10).then(|| ease_out_cubic(age / 1.10))
    }

    pub(crate) fn agent_return_pulse_t(&self, now_secs: f64) -> Option<f32> {
        if self.is_error {
            return None;
        }
        let arrival = ROUND_TRIP_SECS - 0.06;
        let age = self.age(now_secs);
        (age >= arrival && age <= arrival + 1.25).then(|| ease_out_cubic((age - arrival) / 1.25))
    }

    pub(crate) fn provider_pulse_t(&self, now_secs: f64) -> Option<f32> {
        if self.is_error {
            return None;
        }
        let arrival = PHASE1_SECS + PHASE2_SECS * 0.92;
        let age = self.age(now_secs);
        (age >= arrival && age <= arrival + 1.25).then(|| ease_out_cubic((age - arrival) / 1.25))
    }
}

/// Concentric radial ripple wave emitted from the ZenPie Hub on outbound or return transit.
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
    pub(crate) active_intensity: f32,
    pub(crate) return_intensity: f32,
    pub(crate) error_intensity: f32,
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

#[cfg(test)]
impl SocketFlashState {
    #[inline]
    pub(crate) fn ingress(&self) -> f32 {
        self.ingress_outbound.max(self.ingress_return)
    }

    #[inline]
    pub(crate) fn egress(&self) -> f32 {
        self.egress_outbound.max(self.egress_return)
    }
}

/// Pure deterministic animation state machine driving real-time round-trip neon packets, ripples,
/// and bezel rotation strictly while real requests are in motion.
#[derive(Debug, Default)]
pub(crate) struct FlowEngine {
    initialized: bool,
    seen_ids: VecDeque<String>,
    seen_set: HashSet<String>,
    flights: Vec<FlowFlight>,
    ripples: Vec<HubRipple>,
    bezel_angle_deg: f32,
    last_tick_secs: Option<f64>,
}

impl FlowEngine {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Ingest the latest ordered trace list (newest-first).
    pub(crate) fn ingest_traces(
        &mut self,
        traces: &[TraceRow],
        now_secs: f64,
        now_unix_ms: u64,
    ) -> bool {
        if !self.initialized {
            self.initialized = true;
            let recent_cutoff = now_unix_ms.saturating_sub(INITIAL_RECENT_TRACE_WINDOW_MS);
            let mut spawned = 0usize;
            for tr in traces.iter().take(SEEN_ID_CAPACITY) {
                self.remember_id(&tr.request_id);
                if tr.started_at_ms >= recent_cutoff && tr.started_at_ms > 0 && spawned < 3 {
                    let elapsed_secs =
                        (now_unix_ms.saturating_sub(tr.started_at_ms) as f64) / 1000.0;
                    let offset = elapsed_secs.min(0.45);
                    self.push_flight(tr, now_secs - offset);
                    spawned += 1;
                }
            }
            return spawned > 0;
        }

        let mut fresh: Vec<&TraceRow> = Vec::new();
        for tr in traces.iter().take(32) {
            if !self.seen_set.contains(&tr.request_id) {
                fresh.push(tr);
            }
        }
        let spawned_any = !fresh.is_empty();
        for (idx, tr) in fresh.into_iter().rev().enumerate() {
            self.remember_id(&tr.request_id);
            let stagger = (idx as f64) * 0.14;
            self.push_flight(tr, now_secs + stagger);
        }
        spawned_any
    }

    fn remember_id(&mut self, id: &str) {
        if id.is_empty() || !self.seen_set.insert(id.to_string()) {
            return;
        }
        self.seen_ids.push_back(id.to_string());
        while self.seen_ids.len() > SEEN_ID_CAPACITY {
            if let Some(old) = self.seen_ids.pop_front() {
                self.seen_set.remove(&old);
            }
        }
    }

    fn push_flight(&mut self, tr: &TraceRow, spawned_at: f64) {
        let agent_key = canonical_agent_key(&tr.agent);
        let provider_key = if tr.kind == "mcp" {
            "mcp".to_string()
        } else {
            canonical_provider_key(&tr.provider)
        };
        let raw_model = if tr.kind == "mcp" {
            tr.target.as_str()
        } else {
            tr.actual_model
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(tr.target.as_str())
        };
        let model_label = short_model_label(raw_model).unwrap_or_default();
        let is_error = tr.status >= 400 || tr.error_summary.is_some();
        self.flights.push(FlowFlight {
            request_id: tr.request_id.clone(),
            agent_key,
            provider_key,
            model_label,
            is_error,
            spawned_at,
            outbound_hub_rippled: false,
            return_hub_rippled: false,
        });
        if self.flights.len() > MAX_CONCURRENT_FLIGHTS {
            let excess = self.flights.len() - MAX_CONCURRENT_FLIGHTS;
            self.flights.drain(0..excess);
        }
    }

    /// Advance internal timers, trigger outbound & return hub ripples, and prune expired items.
    pub(crate) fn advance(&mut self, now_secs: f64) {
        let dt = self
            .last_tick_secs
            .map(|prev| (now_secs - prev).clamp(0.0, 0.1) as f32)
            .unwrap_or(0.0);
        self.last_tick_secs = Some(now_secs);

        let return_trigger_at =
            PHASE1_SECS + PHASE2_SECS + PROVIDER_DWELL_SECS + PHASE3_SECS * 0.96;
        for f in &mut self.flights {
            let age = f.age(now_secs);
            let outbound_trigger = if f.is_error { 0.70 } else { PHASE1_SECS * 0.96 };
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

        self.flights.retain(|f| f.age(now_secs) < f.lifetime_secs());
        self.ripples
            .retain(|r| (now_secs - r.spawned_at).max(0.0) < HUB_RIPPLE_SECS as f64);

        let in_transit = self.flights.iter().any(|f| {
            f.is_outbound(now_secs)
                || f.is_returning(now_secs)
                || f.provider_dwell_t(now_secs).is_some()
                || f.error_pulse_t(now_secs).is_some()
                || f.error_return_t(now_secs).is_some()
        });
        let deg_per_sec = if in_transit {
            22.0
        } else if !self.flights.is_empty() {
            7.5
        } else {
            0.0
        };
        if deg_per_sec > 0.0 {
            self.bezel_angle_deg = (self.bezel_angle_deg + deg_per_sec * dt) % 360.0;
        }
    }

    pub(crate) fn has_active_motion(&self, now_secs: f64) -> bool {
        self.flights
            .iter()
            .any(|f| f.age(now_secs) < f.lifetime_secs())
            || self
                .ripples
                .iter()
                .any(|r| (now_secs - r.spawned_at).max(0.0) < HUB_RIPPLE_SECS as f64)
    }

    pub(crate) fn bezel_angle_deg(&self) -> f32 {
        self.bezel_angle_deg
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

    #[cfg(test)]
    pub(crate) fn socket_flashes(&self, now_secs: f64) -> (f32, f32) {
        let s = socket_flashes_from_flights(&self.flights, now_secs);
        (s.ingress(), s.egress())
    }
}

pub(crate) fn agent_state_from_flights(
    flights: &[FlowFlight],
    agent_key: &str,
    now_secs: f64,
) -> NodeVisualState {
    let mut st = NodeVisualState::default();
    for f in flights {
        if f.agent_key != agent_key {
            continue;
        }
        let intensity = f.ingress_intensity(now_secs);
        if f.is_error {
            st.error_intensity = st.error_intensity.max(intensity);
        } else {
            st.active_intensity = st.active_intensity.max(intensity);
            st.return_intensity = st
                .return_intensity
                .max(f.return_ingress_intensity(now_secs));
        }
        if let Some(p) = f.agent_pulse_t(now_secs) {
            st.pulse_progress = Some(st.pulse_progress.map_or(p, |cur| cur.min(p)));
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
        if f.provider_key != provider_key {
            continue;
        }
        let intensity = f.egress_intensity(now_secs);
        if !f.is_error {
            st.active_intensity = st.active_intensity.max(intensity);
            st.return_intensity = st.return_intensity.max(f.return_egress_intensity(now_secs));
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
        if let Some(t) = f.phase1_t(now_secs) {
            let near_hit = ((t - 0.68) / 0.32).clamp(0.0, 1.0);
            s.ingress_outbound = s.ingress_outbound.max(near_hit);
        }
        if let Some(t) = f.error_pulse_t(now_secs) {
            let near_hit = ((t - 0.68) / 0.32).clamp(0.0, 1.0);
            s.ingress_outbound = s.ingress_outbound.max(near_hit * 0.8);
        }
        if let Some(t) = f.phase2_t(now_secs) {
            let near_launch = (1.0 - t / 0.38).clamp(0.0, 1.0);
            s.egress_outbound = s.egress_outbound.max(near_launch);
        }
        if let Some(t) = f.phase3_return_t(now_secs) {
            let near_hit = ((0.34 - t) / 0.34).clamp(0.0, 1.0);
            s.egress_return = s.egress_return.max(near_hit);
        }
        if let Some(t) = f.phase4_return_t(now_secs) {
            let near_launch = ((t - 0.62) / 0.38).clamp(0.0, 1.0);
            s.ingress_return = s.ingress_return.max(near_launch);
        }
        s.ingress_outbound = s
            .ingress_outbound
            .max(f.outbound_ingress_intensity(now_secs) * 0.42);
        s.ingress_return = s
            .ingress_return
            .max(f.return_ingress_intensity(now_secs) * 0.50);
        s.egress_outbound = s
            .egress_outbound
            .max(f.outbound_egress_intensity(now_secs) * 0.42);
        s.egress_return = s
            .egress_return
            .max(f.return_egress_intensity(now_secs) * 0.50);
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
        if f.is_error {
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
    }
    (outbound.clamp(0.0, 1.0), returning.clamp(0.0, 1.0))
}
