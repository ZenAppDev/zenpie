//! Swiss-instrument real-time `Agent <-> ZenPie <-> Model` orbital flow canvas rendered at the top
//! of the Request Logs (`请求记录`) page.
//!
//! Pure 2D geometry (`Vec2`, `CubicBezier`, `TiltedEllipse`, `FlowLayout`) and shared timing
//! constants live here; topology snapshots, deterministic 4-phase animation, vector painting, and
//! the GPUI view live in child modules under `ui/flow_canvas/`.

mod engine;
mod paint;
mod scene;
mod scene_nodes;
mod snapshot;
#[cfg(test)]
mod tests;
mod view;

use gpui_kit::*;

pub(super) use view::FlowCanvasView;

// ------------------------------------------------------------------ Constants

/// Fixed hero canvas height in logical pixels.
pub(super) const CANVAS_HEIGHT_PX: f32 = 312.0;

/// Maximum left-arc Agent nodes displayed simultaneously.
pub(super) const MAX_AGENT_NODES: usize = 7;

/// Maximum right-arc Provider nodes displayed simultaneously.
pub(super) const MAX_PROVIDER_NODES: usize = 7;

/// Active window (milliseconds) for real-time `tok/s` calculation.
pub(super) const LIVE_TPS_WINDOW_MS: u64 = 90_000;

/// Strict real-time window (milliseconds) during which a trace keeps its Agent/Provider nodes on
/// the orbital arcs before smoothly exiting back to standby.
pub(super) const LIVE_ACTIVE_WINDOW_MS: u64 = 8_000;

/// Traces newer than this threshold when first opening the page receive a subtle settling glow.
pub(super) const INITIAL_RECENT_TRACE_WINDOW_MS: u64 = 20_000;

/// Duration of Phase 1 (`Agent -> ZenPie Hub` outbound neon charge) in seconds.
pub(super) const PHASE1_SECS: f32 = 0.85;

/// Duration of Phase 2 (`ZenPie Hub -> Model/Provider` outbound neon charge) in seconds.
pub(super) const PHASE2_SECS: f32 = 0.85;

/// Brief model processing charge peak at the Provider node before the return stream launches.
pub(super) const PROVIDER_DWELL_SECS: f32 = 0.24;

/// Duration of Phase 3 (`Model/Provider -> ZenPie Hub` return neon stream) in seconds.
pub(super) const PHASE3_SECS: f32 = 0.85;

/// Duration of Phase 4 (`ZenPie Hub -> Agent` return neon delivery) in seconds.
pub(super) const PHASE4_SECS: f32 = 0.85;

/// Total active 4-phase round-trip transit duration (`Agent -> Hub -> Provider -> Hub -> Agent`).
pub(super) const ROUND_TRIP_SECS: f32 =
    PHASE1_SECS + PHASE2_SECS + PROVIDER_DWELL_SECS + PHASE3_SECS + PHASE4_SECS;

/// Total afterglow lifetime of a successful round-trip flight in seconds.
pub(super) const SUCCESS_LIFETIME_SECS: f32 = 5.6;

/// Total dashed fade-out lifetime of an error flight in seconds.
pub(super) const ERROR_LIFETIME_SECS: f32 = 5.4;

/// Lifetime of a radial hub impact ripple in seconds.
pub(super) const HUB_RIPPLE_SECS: f32 = 1.25;

/// Number of vertical precision ticks in the top-left throughput meter.
pub(super) const METER_TICK_COUNT: usize = 24;

/// Maximum number of tracked request IDs for duplicate suppression.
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

    #[inline]
    pub(super) fn to_gpui(self, origin: Point<Pixels>) -> Point<Pixels> {
        point(origin.x + px(self.x), origin.y + px(self.y))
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
    /// Construct the ingress curve from an Agent node on the left arc into the Hub's left socket.
    pub(crate) fn agent_to_hub(agent: Vec2, ingress: Vec2) -> Self {
        let dx = (ingress.x - agent.x).max(24.0);
        let dy = agent.y - ingress.y;
        Self {
            p0: agent,
            p1: Vec2::new(agent.x + dx * 0.44, agent.y),
            p2: Vec2::new(ingress.x - dx * 0.36, ingress.y + dy * 0.14),
            p3: ingress,
        }
    }

    /// Construct the egress curve from the Hub's right socket out to a Provider node on the right arc.
    pub(crate) fn hub_to_provider(egress: Vec2, provider: Vec2) -> Self {
        let dx = (provider.x - egress.x).max(24.0);
        let dy = provider.y - egress.y;
        Self {
            p0: egress,
            p1: Vec2::new(egress.x + dx * 0.36, egress.y + dy * 0.14),
            p2: Vec2::new(provider.x - dx * 0.44, provider.y),
            p3: provider,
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

/// Smooth ease-out cubic curve used for expanding pulse rings.
#[inline]
pub(crate) fn ease_out_cubic(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u
}

/// Tilted elliptical orbital guide ring centered at `center`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TiltedEllipse {
    pub(crate) center: Vec2,
    pub(crate) rx: f32,
    pub(crate) ry: f32,
    pub(crate) tilt_rad: f32,
}

impl TiltedEllipse {
    #[inline]
    pub(crate) fn point_at(&self, angle_rad: f32) -> Vec2 {
        let lx = self.rx * angle_rad.cos();
        let ly = self.ry * angle_rad.sin();
        let cos_t = self.tilt_rad.cos();
        let sin_t = self.tilt_rad.sin();
        Vec2::new(
            self.center.x + lx * cos_t - ly * sin_t,
            self.center.y + lx * sin_t + ly * cos_t,
        )
    }

    pub(super) fn build_arc_path(
        &self,
        origin: Point<Pixels>,
        angle_range: (f32, f32),
        segments: usize,
        width: f32,
        dash: Option<&[Pixels]>,
        closed: bool,
    ) -> Option<Path> {
        let (start_rad, end_rad) = angle_range;
        let segs = segments.max(8);
        let mut pb = PathBuilder::stroke(px(width));
        if let Some(arr) = dash {
            pb = pb.dash_array(arr);
        }
        let first = self.point_at(start_rad).to_gpui(origin);
        pb.move_to(first);
        for i in 1..=segs {
            let frac = i as f32 / segs as f32;
            let a = start_rad + (end_rad - start_rad) * frac;
            pb.line_to(self.point_at(a).to_gpui(origin));
        }
        if closed {
            pb.close();
        }
        pb.build().ok()
    }
}

// ------------------------------------------------------------------ Responsive Orbital Layout

/// Computed geometry for a single Agent or Provider node on its orbital arc.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct NodePosition {
    pub(crate) key: String,
    pub(crate) center: Vec2,
    /// Approximate label bounding box `(left, top, right, bottom)` for hover hit-testing.
    pub(crate) hit_bounds: (f32, f32, f32, f32),
}

/// Interactive hover target on the live flow canvas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HoverTarget {
    Agent(String),
    Provider(String),
    Hub,
}

/// Complete responsive geometry computed for a given canvas `(width, height)`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FlowLayout {
    pub(crate) width: f32,
    pub(crate) height: f32,
    pub(crate) hub_center: Vec2,
    pub(crate) hub_radius: f32,
    pub(crate) bezel_radius: f32,
    pub(crate) ingress: Vec2,
    pub(crate) egress: Vec2,
    pub(crate) agents: Vec<NodePosition>,
    pub(crate) providers: Vec<NodePosition>,
}

impl FlowLayout {
    /// Compute balanced orbital coordinates adapting smoothly from narrow (`460px`) to ultrawide viewports.
    pub(crate) fn compute(
        width: f32,
        height: f32,
        agent_keys: &[String],
        provider_keys: &[String],
    ) -> Self {
        let w = width.max(360.0);
        let h = height.max(220.0);

        let hub_x_ratio = if w >= 860.0 {
            0.585
        } else if w >= 640.0 {
            0.545
        } else {
            0.51
        };
        let hub_center = Vec2::new(w * hub_x_ratio, h * 0.49);
        let hub_radius = (h * 0.142).clamp(34.0, 45.0).min(w * 0.085);
        let bezel_radius = hub_radius * 1.46;
        let socket_offset = hub_radius + 7.0;
        let ingress = Vec2::new(hub_center.x - socket_offset, hub_center.y);
        let egress = Vec2::new(hub_center.x + socket_offset, hub_center.y);

        let left_margin = if w >= 860.0 {
            246.0
        } else if w >= 640.0 {
            176.0
        } else {
            106.0
        };
        let left_rx = (hub_center.x - left_margin).clamp(74.0, 248.0);
        let left_ry = (h * 0.35).clamp(68.0, 114.0);

        let n_agents = agent_keys.len();
        let max_agent_angle = if n_agents <= 1 {
            0.0
        } else {
            (0.27 * (n_agents - 1) as f32).min(1.02)
        };

        let mut agents = Vec::with_capacity(n_agents);
        for (i, key) in agent_keys.iter().enumerate() {
            let u = if n_agents <= 1 {
                0.0
            } else {
                (i as f32 / (n_agents - 1) as f32) * 2.0 - 1.0
            };
            let theta = u * max_agent_angle;
            let x = (hub_center.x - left_rx * (0.76 + 0.24 * theta.cos())).max(92.0);
            let y = (hub_center.y + left_ry * theta.sin()).clamp(34.0, h - 38.0);
            let center = Vec2::new(x, y);
            agents.push(NodePosition {
                key: key.clone(),
                center,
                hit_bounds: ((x - 108.0).max(8.0), y - 14.0, x + 16.0, y + 14.0),
            });
        }

        let right_margin = if w >= 860.0 { 164.0 } else { 112.0 };
        let right_rx = (w - hub_center.x - right_margin).clamp(72.0, 222.0);
        let right_ry = (h * 0.33).clamp(64.0, 108.0);

        let n_providers = provider_keys.len();
        let max_provider_angle = if n_providers <= 1 {
            0.0
        } else {
            (0.34 * (n_providers - 1) as f32).min(1.0)
        };

        let mut providers = Vec::with_capacity(n_providers);
        for (i, key) in provider_keys.iter().enumerate() {
            let u = if n_providers <= 1 {
                0.0
            } else {
                (i as f32 / (n_providers - 1) as f32) * 2.0 - 1.0
            };
            let theta = u * max_provider_angle;
            let x = (hub_center.x + right_rx * (0.72 + 0.28 * theta.cos())).min(w - 92.0);
            let y = (hub_center.y + right_ry * theta.sin()).clamp(30.0, h - 30.0);
            let center = Vec2::new(x, y);
            providers.push(NodePosition {
                key: key.clone(),
                center,
                hit_bounds: (x - 16.0, y - 14.0, (x + 148.0).min(w - 6.0), y + 14.0),
            });
        }

        Self {
            width: w,
            height: h,
            hub_center,
            hub_radius,
            bezel_radius,
            ingress,
            egress,
            agents,
            providers,
        }
    }

    /// Hit-test local canvas pointer coordinates against Agent nodes, Provider nodes, and Center Hub.
    pub(crate) fn hit_test(&self, local: Vec2) -> Option<HoverTarget> {
        for a in &self.agents {
            let (l, t, r, b) = a.hit_bounds;
            if local.x >= l && local.x <= r && local.y >= t && local.y <= b {
                return Some(HoverTarget::Agent(a.key.clone()));
            }
        }
        for p in &self.providers {
            let (l, t, r, b) = p.hit_bounds;
            if local.x >= l && local.x <= r && local.y >= t && local.y <= b {
                return Some(HoverTarget::Provider(p.key.clone()));
            }
        }
        if local.dist(self.hub_center) <= self.bezel_radius {
            return Some(HoverTarget::Hub);
        }
        None
    }
}
