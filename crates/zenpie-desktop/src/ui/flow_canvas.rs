//! Modern ZenPie real-time `Agent <-> ZenPie <-> Model` signal topology card rendered on both
//! Overview (`总览`) and Request Logs (`请求记录`).
//!
//! Pure 2D geometry (`Vec2`, `CubicBezier`, `FlowLayout`) and shared timing constants live here;
//! completion-anchored snapshots, 4-phase transit + 10-second post-completion retention, CPUI
//! `Painter` vector primitives, and the interactive tonal card view live in child modules under
//! `ui/flow_canvas/`.

mod engine;
mod paint;
mod scene;
mod scene_nodes;
mod snapshot;
#[cfg(test)]
mod tests;
mod view;

pub(super) use view::FlowCanvasView;

// ------------------------------------------------------------------ Constants

/// Fixed canvas stage height in logical pixels (header telemetry & bottom ticker live outside).
pub(super) const CANVAS_STAGE_HEIGHT_PX: f32 = 224.0;

/// Maximum left-column Agent pill nodes displayed simultaneously.
pub(super) const MAX_AGENT_NODES: usize = 5;

/// Maximum right-column Provider pill nodes displayed simultaneously.
pub(super) const MAX_PROVIDER_NODES: usize = 5;

/// Active window (milliseconds) for real-time `tok/s` calculation.
pub(super) const LIVE_TPS_WINDOW_MS: u64 = 90_000;

/// Exact post-completion retention duration (seconds) before a finished flow fades back to standby.
pub(super) const FLOW_RETENTION_SECS: f32 = 10.0;

/// Exact post-completion retention window (milliseconds) matching [`FLOW_RETENTION_SECS`].
pub(super) const LIVE_RETENTION_WINDOW_MS: u64 = 10_000;

/// Smooth ease-out fade duration at the tail end of the 10-second retention period.
pub(super) const RETENTION_FADE_SECS: f32 = 3.0;

/// Traces finished within this window on initial page load play a brief live transit before holding.
pub(super) const INITIAL_ANIMATED_WINDOW_MS: u64 = 2_500;

/// Duration of Phase 1 (`Agent -> ZenPie Hub` outbound pulse) in seconds.
pub(super) const PHASE1_SECS: f32 = 0.65;

/// Duration of Phase 2 (`ZenPie Hub -> Provider` outbound pulse) in seconds.
pub(super) const PHASE2_SECS: f32 = 0.65;

/// Brief processing charge peak at the Provider node before the return stream launches.
pub(super) const PROVIDER_DWELL_SECS: f32 = 0.20;

/// Duration of Phase 3 (`Provider -> ZenPie Hub` return pulse) in seconds.
pub(super) const PHASE3_SECS: f32 = 0.65;

/// Duration of Phase 4 (`ZenPie Hub -> Agent` return pulse) in seconds.
pub(super) const PHASE4_SECS: f32 = 0.65;

/// Total active 4-phase round-trip transit duration (`Agent -> Hub -> Provider -> Hub -> Agent`).
pub(super) const ROUND_TRIP_SECS: f32 =
    PHASE1_SECS + PHASE2_SECS + PROVIDER_DWELL_SECS + PHASE3_SECS + PHASE4_SECS;

/// Active outbound + rejection bounce duration for an error flight in seconds.
pub(super) const ERROR_TRANSIT_SECS: f32 = 1.40;

/// Lifetime of a subtle radial hub pulse ring in seconds.
pub(super) const HUB_RIPPLE_SECS: f32 = 1.15;

/// Number of compact horizontal meter bars in the integrated header telemetry strip.
pub(super) const METER_TICK_COUNT: usize = 12;

/// Maximum number of tracked request IDs for duplicate suppression and telemetry refresh tracking.
pub(super) const SEEN_ID_CAPACITY: usize = 256;

/// Maximum concurrent flights kept in memory (protects GPU frame budget during bursts).
pub(super) const MAX_CONCURRENT_FLIGHTS: usize = 18;

// ------------------------------------------------------------------ Pure 2D Math & Curves

/// Lightweight 2D point / vector in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct Vec2 {
    pub(crate) x: f32,
    pub(crate) y: f32,
}

impl Vec2 {
    #[inline]
    pub(crate) const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    #[inline]
    pub(crate) fn dist_sq(self, other: Self) -> f32 {
        let dx = self.x - other.x;
        let dy = self.y - other.y;
        dx * dx + dy * dy
    }

    #[inline]
    pub(crate) fn dist(self, other: Self) -> f32 {
        self.dist_sq(other).sqrt()
    }
}

/// Smooth cubic Bezier curve `P(t)` for `t in [0, 1]`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct CubicBezier {
    pub(crate) p0: Vec2,
    pub(crate) p1: Vec2,
    pub(crate) p2: Vec2,
    pub(crate) p3: Vec2,
}

impl CubicBezier {
    /// Construct the ingress curve from an Agent pill's right port into the Hub's left socket.
    pub(crate) fn agent_to_hub(agent_port: Vec2, ingress: Vec2) -> Self {
        let dx = (ingress.x - agent_port.x).max(24.0);
        Self {
            p0: agent_port,
            p1: Vec2::new(agent_port.x + dx * 0.48, agent_port.y),
            p2: Vec2::new(ingress.x - dx * 0.44, ingress.y),
            p3: ingress,
        }
    }

    /// Construct the egress curve from the Hub's right socket out to a Provider pill's left port.
    pub(crate) fn hub_to_provider(egress: Vec2, provider_port: Vec2) -> Self {
        let dx = (provider_port.x - egress.x).max(24.0);
        Self {
            p0: egress,
            p1: Vec2::new(egress.x + dx * 0.44, egress.y),
            p2: Vec2::new(provider_port.x - dx * 0.48, provider_port.y),
            p3: provider_port,
        }
    }

    /// Exact cubic Bernstein evaluation at parameter `t` (clamped to `0.0..=1.0`).
    #[inline]
    pub(crate) fn point_at(&self, t: f32) -> Vec2 {
        let t = t.clamp(0.0, 1.0);
        let u = 1.0 - t;
        let uu = u * u;
        let tt = t * t;
        let b0 = uu * u;
        let b1 = 3.0 * uu * t;
        let b2 = 3.0 * u * tt;
        let b3 = tt * t;
        Vec2::new(
            b0 * self.p0.x + b1 * self.p1.x + b2 * self.p2.x + b3 * self.p3.x,
            b0 * self.p0.y + b1 * self.p1.y + b2 * self.p2.y + b3 * self.p3.y,
        )
    }

    /// First derivative (unnormalized tangent vector) at parameter `t`.
    #[cfg(test)]
    #[inline]
    pub(crate) fn tangent_at(&self, t: f32) -> Vec2 {
        let t = t.clamp(0.0, 1.0);
        let u = 1.0 - t;
        let c0 = 3.0 * u * u;
        let c1 = 6.0 * u * t;
        let c2 = 3.0 * t * t;
        Vec2::new(
            c0 * (self.p1.x - self.p0.x)
                + c1 * (self.p2.x - self.p1.x)
                + c2 * (self.p3.x - self.p2.x),
            c0 * (self.p1.y - self.p0.y)
                + c1 * (self.p2.y - self.p1.y)
                + c2 * (self.p3.y - self.p2.y),
        )
    }

    /// Sample `steps + 1` points uniformly along `[t_start, t_end]` for tapered trail rendering.
    pub(crate) fn sample_range(&self, t_start: f32, t_end: f32, steps: usize) -> Vec<Vec2> {
        let a = t_start.clamp(0.0, 1.0);
        let b = t_end.clamp(0.0, 1.0);
        let count = steps.max(1);
        let mut pts = Vec::with_capacity(count + 1);
        for i in 0..=count {
            let frac = i as f32 / count as f32;
            let t = a + (b - a) * frac;
            pts.push(self.point_at(t));
        }
        pts
    }
}

/// Smooth ease-in-out cubic curve used for packet acceleration/deceleration.
#[inline]
pub(crate) fn ease_in_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        let f = -2.0 * t + 2.0;
        1.0 - (f * f * f) * 0.5
    }
}

/// Smooth ease-out cubic curve used for expanding pulse rings and smooth retention fade-out.
#[inline]
pub(crate) fn ease_out_cubic(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u
}

// ------------------------------------------------------------------ Responsive 3-Column Topology Layout

/// Computed pill geometry and anchor port for a single Agent or Provider node.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct NodePosition {
    pub(crate) key: String,
    /// Anchor port point where Bezier conduits connect (right edge for Agents, left edge for Providers).
    pub(crate) port: Vec2,
    /// Pill bounding box `(left, top, right, bottom)` for crisp pill painting and hover hit-testing.
    pub(crate) pill_bounds: (f32, f32, f32, f32),
}

/// Interactive hover target on the live flow canvas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HoverTarget {
    Agent(String),
    Provider(String),
    Hub,
}

/// Complete symmetric 3-column topology geometry computed for a given stage `(width, height)`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FlowLayout {
    pub(crate) width: f32,
    pub(crate) height: f32,
    pub(crate) hub_center: Vec2,
    pub(crate) hub_radius: f32,
    pub(crate) halo_radius: f32,
    pub(crate) ingress: Vec2,
    pub(crate) egress: Vec2,
    pub(crate) agents: Vec<NodePosition>,
    pub(crate) providers: Vec<NodePosition>,
    /// Ghost lane positions used in calm standby mode.
    pub(crate) standby_agent_pill: (f32, f32, f32, f32),
    pub(crate) standby_provider_pill: (f32, f32, f32, f32),
}

fn lane_y_positions(count: usize, height: f32, pill_h: f32) -> Vec<f32> {
    if count == 0 {
        return Vec::new();
    }
    if count == 1 {
        return vec![height * 0.50];
    }
    let pad_y = (pill_h * 0.5 + 16.0).min(height * 0.22);
    let usable = (height - pad_y * 2.0).max(24.0);
    let ideal_step = pill_h + 12.0;
    let total_span = (ideal_step * (count - 1) as f32).min(usable);
    let top_y = (height - total_span) * 0.5;
    let step = total_span / (count - 1) as f32;
    (0..count).map(|i| top_y + step * i as f32).collect()
}

impl FlowLayout {
    /// Compute balanced symmetric 3-column coordinates adapting smoothly from narrow (`460px`)
    /// to ultrawide (`1560px`) desktop viewports.
    pub(crate) fn compute(
        width: f32,
        height: f32,
        agent_keys: &[String],
        provider_keys: &[String],
    ) -> Self {
        let w = width.max(360.0);
        let h = height.max(180.0);

        let hub_center = Vec2::new(w * 0.50, h * 0.50);
        let hub_radius = (h * 0.172).clamp(32.0, 42.0).min(w * 0.085);
        let halo_radius = hub_radius * 1.48;
        let socket_offset = hub_radius + 7.0;
        let ingress = Vec2::new(hub_center.x - socket_offset, hub_center.y);
        let egress = Vec2::new(hub_center.x + socket_offset, hub_center.y);

        let side_pad = (w * 0.036).clamp(16.0, 40.0);
        let max_side_w = (ingress.x - side_pad - 56.0).clamp(112.0, 216.0);
        let agent_w = (w * 0.19).clamp(124.0, 178.0).min(max_side_w);
        let provider_w = (w * 0.22).clamp(140.0, 212.0).min(max_side_w);

        let agent_pill_h = if agent_keys.len() >= 5 { 34.0 } else { 38.0 };
        let provider_pill_h = if provider_keys.len() >= 5 { 38.0 } else { 44.0 };

        let agent_ys = lane_y_positions(agent_keys.len(), h, agent_pill_h);
        let mut agents = Vec::with_capacity(agent_keys.len());
        for (i, key) in agent_keys.iter().enumerate() {
            let cy = agent_ys[i];
            // Gentle outward bow for middle rows creates organic visual flow without colliding
            let norm = if agent_keys.len() <= 1 {
                0.0
            } else {
                (i as f32 / (agent_keys.len() - 1) as f32) * 2.0 - 1.0
            };
            let bow = (1.0 - norm * norm) * (w * 0.014).min(14.0);
            let left = (side_pad + bow).max(12.0);
            let right = (left + agent_w).min(ingress.x - 42.0);
            let top = cy - agent_pill_h * 0.5;
            let bottom = cy + agent_pill_h * 0.5;
            agents.push(NodePosition {
                key: key.clone(),
                port: Vec2::new(right, cy),
                pill_bounds: (left, top, right, bottom),
            });
        }

        let provider_ys = lane_y_positions(provider_keys.len(), h, provider_pill_h);
        let mut providers = Vec::with_capacity(provider_keys.len());
        for (i, key) in provider_keys.iter().enumerate() {
            let cy = provider_ys[i];
            let norm = if provider_keys.len() <= 1 {
                0.0
            } else {
                (i as f32 / (provider_keys.len() - 1) as f32) * 2.0 - 1.0
            };
            let bow = (1.0 - norm * norm) * (w * 0.014).min(14.0);
            let right = (w - side_pad - bow).min(w - 12.0);
            let left = (right - provider_w).max(egress.x + 42.0);
            let top = cy - provider_pill_h * 0.5;
            let bottom = cy + provider_pill_h * 0.5;
            providers.push(NodePosition {
                key: key.clone(),
                port: Vec2::new(left, cy),
                pill_bounds: (left, top, right, bottom),
            });
        }

        let standby_w = (w * 0.19).clamp(132.0, 184.0).min(max_side_w);
        let standby_h = 46.0_f32;
        let standby_inset = (w * 0.075).clamp(20.0, 88.0);
        let sa_left = standby_inset.min((ingress.x - standby_w - 48.0).max(12.0));
        let sa_right = (sa_left + standby_w).min(ingress.x - 42.0);
        let sp_right = (w - standby_inset)
            .max(egress.x + standby_w + 48.0)
            .min(w - 12.0);
        let sp_left = (sp_right - standby_w).max(egress.x + 42.0);
        let standby_agent_pill = (
            sa_left,
            hub_center.y - standby_h * 0.5,
            sa_right,
            hub_center.y + standby_h * 0.5,
        );
        let standby_provider_pill = (
            sp_left,
            hub_center.y - standby_h * 0.5,
            sp_right,
            hub_center.y + standby_h * 0.5,
        );

        Self {
            width: w,
            height: h,
            hub_center,
            hub_radius,
            halo_radius,
            ingress,
            egress,
            agents,
            providers,
            standby_agent_pill,
            standby_provider_pill,
        }
    }

    /// Hit-test local canvas pointer coordinates against Agent pills, Provider pills, and Center Hub.
    pub(crate) fn hit_test(&self, local: Vec2) -> Option<HoverTarget> {
        for a in &self.agents {
            let (l, t, r, b) = a.pill_bounds;
            if local.x >= l - 4.0 && local.x <= r + 8.0 && local.y >= t - 2.0 && local.y <= b + 2.0
            {
                return Some(HoverTarget::Agent(a.key.clone()));
            }
        }
        for p in &self.providers {
            let (l, t, r, b) = p.pill_bounds;
            if local.x >= l - 8.0 && local.x <= r + 4.0 && local.y >= t - 2.0 && local.y <= b + 2.0
            {
                return Some(HoverTarget::Provider(p.key.clone()));
            }
        }
        if local.dist(self.hub_center) <= self.halo_radius {
            return Some(HoverTarget::Hub);
        }
        None
    }
}
