//! High-craft Swiss-instrument real-time `Agent <-> ZenPie <-> Model` neon-charging orbital flow
//! canvas rendered at the top of the Request Logs (`请求记录`) page.
//!
//! Architecture & design invariants:
//! - Pure-data geometry (`CubicBezier`, `TiltedEllipse`, `FlowLayout`), real telemetry metrics
//!   (`FlowTelemetry`), topology normalization (`FlowSnapshot`), and deterministic 4-phase
//!   round-trip animation lifecycle (`FlowEngine`) live cleanly separated from GPUI painting so
//!   every curve, node coordinate, metric, outbound charge, return response stream, and decay phase
//!   is exhaustively unit-tested.
//! - Zero fake traffic: every agent node, provider/model node, key ratio (`healthy/total`),
//!   throughput (`tok/s`), latency (`首字延迟`), and live neon charging pulse comes directly from
//!   real gateway traces (enriched with live keypool health). When no requests have arrived yet,
//!   renders a calm standby orbital instrument with zero side nodes or hairlines, igniting the
//!   instant a real request arrives.
//! - Official ZenPie geometric symbol is painted as crisp resolution-independent vectors derived
//!   from `assets/brand/svg/symbol/zenpie-symbol-graphite-*.svg` (ADR-0008).
//! - Zero background CPU/GPU waste: the cached `FlowCanvasView` entity is dropped when leaving
//!   `PageId::Requests` or closing the window; 60fps animation frames run strictly while this page
//!   is visible, window is active/hovered, `reduce_motion` is off, and active flights/ripples are
//!   in motion, stopping completely (`0%` CPU) once idle.

use std::cell::Cell;
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::f32::consts::{PI, TAU};
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::component::ActiveTheme;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use zenpie_api::{PoolStatus, ProviderDescriptorInfo};

use super::ShellView;
use super::components::{c, scaled_rem, weight};
use super::state::LiveMatrix;
use super::usage::format_timestamp_hms;
use crate::federation::TraceRow;
use crate::session::{LiveAgentRow, LiveOverview};
use crate::tokens::Palette;

// ------------------------------------------------------------------ Constants

/// Fixed hero canvas height in logical pixels.
pub(super) const CANVAS_HEIGHT_PX: f32 = 312.0;

/// Maximum left-arc Agent nodes displayed simultaneously.
const MAX_AGENT_NODES: usize = 7;

/// Maximum right-arc Provider nodes displayed simultaneously.
const MAX_PROVIDER_NODES: usize = 7;

/// Active window (milliseconds) for real-time `tok/s` calculation.
const LIVE_TPS_WINDOW_MS: u64 = 90_000;

/// Traces newer than this threshold when first opening the page receive a subtle settling glow.
const INITIAL_RECENT_TRACE_WINDOW_MS: u64 = 20_000;

/// Duration of Phase 1 (`Agent -> ZenPie Hub` outbound neon charge) in seconds.
const PHASE1_SECS: f32 = 0.85;

/// Duration of Phase 2 (`ZenPie Hub -> Model/Provider` outbound neon charge) in seconds.
const PHASE2_SECS: f32 = 0.85;

/// Brief model processing charge peak at the Provider node before the return stream launches.
const PROVIDER_DWELL_SECS: f32 = 0.24;

/// Duration of Phase 3 (`Model/Provider -> ZenPie Hub` return neon stream) in seconds.
const PHASE3_SECS: f32 = 0.85;

/// Duration of Phase 4 (`ZenPie Hub -> Agent` return neon delivery) in seconds.
const PHASE4_SECS: f32 = 0.85;

/// Total active 4-phase round-trip transit duration (`Agent -> Hub -> Provider -> Hub -> Agent`).
const ROUND_TRIP_SECS: f32 =
    PHASE1_SECS + PHASE2_SECS + PROVIDER_DWELL_SECS + PHASE3_SECS + PHASE4_SECS;

/// Total afterglow lifetime of a successful round-trip flight in seconds.
const SUCCESS_LIFETIME_SECS: f32 = 5.6;

/// Total dashed fade-out lifetime of an error flight in seconds.
const ERROR_LIFETIME_SECS: f32 = 5.4;

/// Lifetime of a radial hub impact ripple in seconds.
const HUB_RIPPLE_SECS: f32 = 1.25;

/// Number of vertical precision ticks in the top-left throughput meter.
const METER_TICK_COUNT: usize = 24;

/// Maximum number of tracked request IDs for duplicate suppression.
const SEEN_ID_CAPACITY: usize = 256;

/// Maximum concurrent flights kept in memory (protects GPU frame budget during bursts).
const MAX_CONCURRENT_FLIGHTS: usize = 18;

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
    fn to_gpui(self, origin: Point<Pixels>) -> Point<Pixels> {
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
    #[inline]
    #[allow(dead_code)]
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

    fn build_arc_path(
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
    /// Approximate label bounding box `(left, top, right, bottom)` for accurate hover hit-testing.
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

        // Slightly shift hub right of center when wide so the top-left HUD & bottom-left ticker
        // enjoy generous architectural whitespace (matching the reference instrument composition).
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

        // Left orbital arc for Agents: keep clear of top-left HUD & bottom-left ticker gutter.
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

        // Right orbital arc for Providers: reserve right gutter for provider name + `3/4` key ratio.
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

// ------------------------------------------------------------------ Real Data & Telemetry Model

/// Agent node displayed on the left orbital arc.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AgentNode {
    pub(crate) key: String,
    pub(crate) label: String,
    pub(crate) detected: bool,
    pub(crate) recent_requests: usize,
}

/// Provider node displayed on the right orbital arc.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProviderNode {
    pub(crate) key: String,
    pub(crate) label: String,
    pub(crate) latest_model: Option<String>,
    pub(crate) healthy_keys: usize,
    pub(crate) total_keys: usize,
    pub(crate) recent_requests: usize,
}

/// Compact row in the bottom-left progressive-fade live mini-ticker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TickerItem {
    pub(crate) request_id: String,
    pub(crate) time_hms: String,
    pub(crate) agent_label: String,
    pub(crate) target_label: String,
    pub(crate) latency_label: String,
    pub(crate) is_error: bool,
}

/// Real-time telemetry metrics displayed in the top-left HUD.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct FlowTelemetry {
    /// Live weighted output generation throughput (`tok/s`) across recent requests (`0.0` when idle).
    pub(crate) tok_per_sec: f64,
    /// Calibrated gauge fill ratio in `0.0..=1.0`.
    pub(crate) meter_ratio: f32,
    /// Number of lit ticks out of `METER_TICK_COUNT`.
    pub(crate) lit_ticks: usize,
    /// Representative TTFT (or latency fallback) in milliseconds; `None` if no traces yet.
    pub(crate) ttft_ms: Option<u64>,
    /// Whether `ttft_ms` is genuine TTFT (`true`) or total latency fallback (`false`).
    pub(crate) is_ttft: bool,
    /// Healthy upstream keys across all configured pools.
    pub(crate) healthy_keys: usize,
    /// Total configured upstream keys across all pools.
    pub(crate) total_keys: usize,
    /// Requests seen in the last 60 seconds.
    pub(crate) requests_last_min: usize,
}

/// Pure immutable snapshot fed to the flow canvas on every state sync.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FlowSnapshot {
    pub(crate) gateway_online: bool,
    pub(crate) agents: Vec<AgentNode>,
    pub(crate) providers: Vec<ProviderNode>,
    pub(crate) telemetry: FlowTelemetry,
    pub(crate) ticker: Vec<TickerItem>,
    /// Most recent observed `(agent_key, provider_key)` pairs for hover route previews.
    pub(crate) recent_edges: Vec<(String, String)>,
}

impl FlowSnapshot {
    /// True when no real traffic has been observed yet (empty left and right orbital arcs).
    pub(crate) fn is_standby(&self) -> bool {
        self.agents.is_empty() && self.providers.is_empty()
    }
}

fn strip_agent_adapter_suffix(raw: &str) -> &str {
    let mut s = raw.trim();
    loop {
        if s.eq_ignore_ascii_case("adapter") {
            return "";
        }
        let mut next_val = None;
        for suffix in [" adapter", "-adapter", "_adapter"] {
            let n = suffix.len();
            if s.len() >= n
                && s.is_char_boundary(s.len() - n)
                && s[s.len() - n..].eq_ignore_ascii_case(suffix)
            {
                next_val = Some(s[..s.len() - n].trim_end());
                break;
            }
        }
        if let Some(next) = next_val {
            s = next;
        } else {
            break;
        }
    }
    s
}

/// Canonicalize a raw agent string (`"agent-claude"`, `"OpenCode Adapter"`, `""`) into a stable key.
pub(crate) fn canonical_agent_key(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "direct".into();
    }
    let stripped = trimmed
        .strip_prefix("agent-")
        .or_else(|| trimmed.strip_prefix("agent_"))
        .unwrap_or(trimmed);
    let cleaned = strip_agent_adapter_suffix(stripped);
    if cleaned.is_empty() {
        return "direct".into();
    }
    let lower = cleaned.to_ascii_lowercase();
    match lower.as_str() {
        "claude" | "claude-code" | "claude code" | "claudecode" => "claude".into(),
        "opencode" | "open-code" | "open code" => "opencode".into(),
        "codex" | "codex-cli" => "codex".into(),
        "zed" | "zed-editor" => "zed".into(),
        "pi" => "pi".into(),
        "dsh" => "dsh".into(),
        "cursor" => "cursor".into(),
        "windsurf" => "windsurf".into(),
        _ => lower,
    }
}

/// Friendly display label for an Agent node matching ZenPie conventions.
pub(crate) fn friendly_agent_label(raw: &str) -> String {
    match canonical_agent_key(raw).as_str() {
        "claude" => "Claude Code".into(),
        "opencode" => "OpenCode".into(),
        "codex" => "Codex".into(),
        "zed" => "Zed".into(),
        "pi" => "Pi".into(),
        "dsh" => "DSH".into(),
        "cursor" => "Cursor".into(),
        "windsurf" => "Windsurf".into(),
        "direct" => "Local Client".into(),
        _ => {
            let trimmed = raw.trim();
            let stripped = trimmed
                .strip_prefix("agent-")
                .or_else(|| trimmed.strip_prefix("agent_"))
                .unwrap_or(trimmed);
            let cleaned = strip_agent_adapter_suffix(stripped);
            if cleaned.is_empty() {
                "Local Client".into()
            } else {
                cleaned.to_string()
            }
        }
    }
}

/// Canonicalize a provider or trace upstream label into a stable grouping key.
pub(crate) fn canonical_provider_key(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "—" || trimmed == "-" {
        return "upstream".into();
    }
    let lower = trimmed
        .strip_prefix("provider-")
        .unwrap_or(trimmed)
        .to_ascii_lowercase();
    if lower == "mcp" || lower.starts_with("mcp:") || lower.contains("mcp-hub") {
        return "mcp".into();
    }
    if lower.starts_with("zenmux") {
        return "zenmux".into();
    }
    if lower.starts_with("glm") || lower.contains("zhipu") || lower.contains("bigmodel") {
        return "glm".into();
    }
    if lower.starts_with("minimax") {
        return "minimax".into();
    }
    if lower.starts_with("anthropic") || lower.starts_with("claude") {
        return "anthropic".into();
    }
    if lower.starts_with("openai") {
        return "openai".into();
    }
    if lower.starts_with("deepseek") {
        return "deepseek".into();
    }
    if lower.starts_with("gemini") || lower.starts_with("google") {
        return "gemini".into();
    }
    if lower.contains("opendesign")
        || lower.contains("open-design")
        || lower.contains("open design")
    {
        return "opendesign".into();
    }
    lower
}

/// Concise, readable display label for a right-arc Provider node.
pub(crate) fn friendly_provider_label(key: &str, raw_name: Option<&str>) -> String {
    match key {
        "anthropic" => "Anthropic".into(),
        "openai" => "OpenAI".into(),
        "zenmux" => "ZenMux".into(),
        "deepseek" => "DeepSeek".into(),
        "glm" => "Zhipu GLM".into(),
        "minimax" => "MiniMax".into(),
        "gemini" => "Gemini".into(),
        "opendesign" => "Open Design".into(),
        "mcp" => "MCP Hub".into(),
        "upstream" => "Upstream".into(),
        _ => {
            if let Some(name) = raw_name.map(str::trim).filter(|s| !s.is_empty()) {
                // Keep concise brand name if descriptor includes parenthetical region suffix.
                name.split('(').next().unwrap_or(name).trim().to_string()
            } else {
                let mut chars = key.chars();
                match chars.next() {
                    Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                    None => "Upstream".into(),
                }
            }
        }
    }
}

/// Shorten a raw model or MCP target name cleanly for right-arc sub-labels and live phase pills.
pub(crate) fn short_model_label(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "—" || trimmed == "-" {
        return None;
    }
    // Strip optional `provider/` namespace prefix so `anthropic/claude-sonnet-4` reads crisply.
    let base = trimmed
        .rsplit_once('/')
        .map(|(_, m)| m.trim())
        .filter(|m| !m.is_empty())
        .unwrap_or(trimmed);
    const MAX_CHARS: usize = 22;
    let count = base.chars().count();
    if count <= MAX_CHARS {
        Some(base.to_string())
    } else {
        let truncated: String = base.chars().take(MAX_CHARS - 1).collect();
        Some(format!("{truncated}…"))
    }
}

/// Compact tabular latency formatting (`9ms`, `1.2s`, `2m10s`) for the mini-ticker.
pub(crate) fn format_duration_ms_compact(ms: u64) -> String {
    if ms >= 60_000 {
        format!("{}m{}s", ms / 60_000, (ms % 60_000) / 1_000)
    } else if ms >= 1_000 {
        let s = format!("{:.1}", ms as f64 / 1_000.0);
        format!("{}s", s.trim_end_matches('0').trim_end_matches('.'))
    } else {
        format!("{ms}ms")
    }
}

/// Spaced tabular latency formatting (`29 ms`, `1.2 s`) for the top-left Telemetry HUD.
pub(crate) fn format_duration_ms_hud(ms: u64) -> String {
    if ms >= 60_000 {
        format!("{}m {}s", ms / 60_000, (ms % 60_000) / 1_000)
    } else if ms >= 1_000 {
        let s = format!("{:.2}", ms as f64 / 1_000.0);
        format!("{} s", s.trim_end_matches('0').trim_end_matches('.'))
    } else {
        format!("{ms} ms")
    }
}

/// Map live `tok/s` onto a smooth logarithmic gauge ratio in `0.0..=1.0`.
/// Calibrated so `0 -> 0.0`, `30 -> ~0.33`, `150 -> ~0.81`, `>= 260 -> 1.0`.
pub(crate) fn meter_fill_ratio(tok_per_sec: f64) -> f32 {
    if !tok_per_sec.is_finite() || tok_per_sec <= 0.0 {
        return 0.0;
    }
    let scale = 28.0_f64;
    let max_tps = 260.0_f64;
    let ratio = (1.0 + tok_per_sec / scale).ln() / (1.0 + max_tps / scale).ln();
    ratio.clamp(0.0, 1.0) as f32
}

/// Convert `tok/s` into discrete lit vertical ticks (`0..=total_ticks`).
pub(crate) fn lit_tick_count(tok_per_sec: f64, total_ticks: usize) -> usize {
    if total_ticks == 0 || !tok_per_sec.is_finite() || tok_per_sec <= 0.0 {
        return 0;
    }
    let ratio = meter_fill_ratio(tok_per_sec);
    ((ratio * total_ticks as f32).round() as usize).clamp(1, total_ticks)
}

/// Compute real telemetry metrics from traces, overview counters, and keypools.
pub(crate) fn compute_telemetry(
    traces: &[TraceRow],
    overview: Option<&LiveOverview>,
    keypools: &[PoolStatus],
    now_ms: u64,
) -> FlowTelemetry {
    let tps_cutoff = now_ms.saturating_sub(LIVE_TPS_WINDOW_MS);
    let rpm_cutoff = now_ms.saturating_sub(60_000);

    let mut tps_tokens: u64 = 0;
    let mut tps_gen_ms: u64 = 0;
    let mut requests_last_min: usize = 0;

    let mut ttft_samples: Vec<u64> = Vec::new();
    let mut latency_samples: Vec<u64> = Vec::new();

    for (idx, tr) in traces.iter().enumerate() {
        if tr.started_at_ms >= rpm_cutoff && tr.started_at_ms > 0 {
            requests_last_min += 1;
        }
        if idx < 24 {
            if let Some(ttft) = tr.ttft_ms {
                ttft_samples.push(ttft);
            }
            if tr.total_ms > 0 {
                latency_samples.push(tr.total_ms);
            }
        }
        if tr.kind == "mcp" {
            continue;
        }
        if tr.started_at_ms >= tps_cutoff
            && tr.started_at_ms > 0
            && let Some(out) = tr.output_tokens.filter(|&v| v > 0)
        {
            let gen_ms = match tr.ttft_ms {
                Some(ttft) if tr.total_ms > ttft => tr.total_ms - ttft,
                _ => tr.total_ms,
            };
            if gen_ms > 0 {
                tps_tokens = tps_tokens.saturating_add(out);
                tps_gen_ms = tps_gen_ms.saturating_add(gen_ms);
            }
        }
    }

    let tok_per_sec = if tps_tokens > 0 && tps_gen_ms > 0 {
        tps_tokens as f64 / (tps_gen_ms as f64 / 1000.0)
    } else {
        0.0
    };

    let (ttft_ms, is_ttft) = if !ttft_samples.is_empty() {
        ttft_samples.sort_unstable();
        (Some(ttft_samples[ttft_samples.len() / 2]), true)
    } else if !latency_samples.is_empty() {
        latency_samples.sort_unstable();
        (Some(latency_samples[latency_samples.len() / 2]), false)
    } else {
        (None, true)
    };

    let (pool_healthy, pool_total) = keypools.iter().fold((0usize, 0usize), |(h, t), pool| {
        let healthy = pool.keys.iter().filter(|k| k.health == "healthy").count();
        (h + healthy, t + pool.keys.len())
    });

    let (healthy_keys, total_keys) = match overview {
        Some(ov) if ov.key_count > 0 => (ov.healthy_keys, ov.key_count),
        _ => (pool_healthy, pool_total),
    };

    FlowTelemetry {
        tok_per_sec,
        meter_ratio: meter_fill_ratio(tok_per_sec),
        lit_ticks: lit_tick_count(tok_per_sec, METER_TICK_COUNT),
        ttft_ms,
        is_ttft,
        healthy_keys,
        total_keys,
        requests_last_min,
    }
}

/// Pure input bundle for deriving a [`FlowSnapshot`] from real gateway state.
pub(crate) struct FlowSnapshotInput<'a> {
    pub(crate) traces: &'a [TraceRow],
    pub(crate) agent_rows: &'a [LiveAgentRow],
    pub(crate) providers: &'a [ProviderDescriptorInfo],
    pub(crate) keypools: &'a [PoolStatus],
    pub(crate) overview: Option<&'a LiveOverview>,
    pub(crate) gateway_online: bool,
    pub(crate) now_ms: u64,
}

/// Build the pure topology & telemetry snapshot from real desktop state (never fabricating traffic).
pub(crate) fn build_snapshot_from_parts(input: FlowSnapshotInput<'_>) -> FlowSnapshot {
    let FlowSnapshotInput {
        traces,
        agent_rows,
        providers,
        keypools,
        overview,
        gateway_online,
        now_ms,
    } = input;
    // 1. Agents: ONLY include agents actually observed in real traces (`recent_requests > 0`).
    // Installed `agent_rows` are consulted purely to improve display names of observed custom
    // plugins (never to synthesize idle/unused left-arc nodes).
    let mut installed_agent_labels: BTreeMap<String, String> = BTreeMap::new();
    for row in agent_rows {
        let key = canonical_agent_key(&row.plugin_id);
        let label = if row.name.trim().is_empty() {
            friendly_agent_label(&row.plugin_id)
        } else {
            friendly_agent_label(&row.name)
        };
        installed_agent_labels.entry(key).or_insert(label);
    }

    let mut agent_map: BTreeMap<String, AgentNode> = BTreeMap::new();
    let mut agent_recency: BTreeMap<String, u64> = BTreeMap::new();
    for tr in traces.iter().take(60) {
        let key = canonical_agent_key(&tr.agent);
        let entry = agent_map.entry(key.clone()).or_insert_with(|| {
            let label = installed_agent_labels
                .get(&key)
                .cloned()
                .unwrap_or_else(|| friendly_agent_label(&tr.agent));
            AgentNode {
                key: key.clone(),
                label,
                detected: true,
                recent_requests: 0,
            }
        });
        entry.recent_requests += 1;
        let ts = agent_recency.entry(key).or_insert(0);
        *ts = (*ts).max(tr.started_at_ms);
    }

    let mut agents: Vec<AgentNode> = agent_map.into_values().collect();
    agents.sort_by(|a, b| {
        let ra = agent_recency.get(&a.key).copied().unwrap_or(0);
        let rb = agent_recency.get(&b.key).copied().unwrap_or(0);
        rb.cmp(&ra).then_with(|| a.label.cmp(&b.label))
    });
    agents.truncate(MAX_AGENT_NODES);
    // Keep visual order crisp and predictable on the left arc (alphabetical once selected).
    agents.sort_by(|a, b| a.label.cmp(&b.label));

    // 2. Providers: ONLY include providers actually observed in real traces (`recent_requests > 0`),
    // enriched with live `healthy_keys`/`total_keys` from `keypools` and clean names from `providers`.
    let mut descriptor_labels: BTreeMap<String, String> = BTreeMap::new();
    for desc in providers {
        let key = canonical_provider_key(if desc.provider_id.trim().is_empty() {
            &desc.plugin_id
        } else {
            &desc.provider_id
        });
        descriptor_labels
            .entry(key.clone())
            .or_insert_with(|| friendly_provider_label(&key, Some(&desc.name)));
    }

    let mut pool_counts: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut aux_pool_counts: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for pool in keypools {
        // Ignore auxiliary management/quota pools when counting inference keys unless it's the only pool.
        let is_aux_pool = pool.pool.eq_ignore_ascii_case("mgr")
            || pool.pool.eq_ignore_ascii_case("quota")
            || pool.pool.eq_ignore_ascii_case("management");
        let raw_id = if pool.pool.trim().is_empty() || is_aux_pool {
            &pool.plugin
        } else {
            &pool.pool
        };
        let key = canonical_provider_key(raw_id);
        let healthy = pool.keys.iter().filter(|k| k.health == "healthy").count();
        let total = pool.keys.len();
        let target = if is_aux_pool {
            &mut aux_pool_counts
        } else {
            &mut pool_counts
        };
        let slot = target.entry(key).or_insert((0, 0));
        slot.0 += healthy;
        slot.1 += total;
    }

    let mut provider_map: BTreeMap<String, ProviderNode> = BTreeMap::new();
    let mut provider_recency: BTreeMap<String, u64> = BTreeMap::new();
    let mut recent_edges: Vec<(String, String)> = Vec::new();
    let mut seen_edges: HashSet<(String, String)> = HashSet::new();

    for tr in traces.iter().take(60) {
        let pkey = if tr.kind == "mcp" {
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
        let model_label = short_model_label(raw_model);
        let entry = provider_map.entry(pkey.clone()).or_insert_with(|| {
            let label = descriptor_labels
                .get(&pkey)
                .cloned()
                .unwrap_or_else(|| friendly_provider_label(&pkey, Some(&tr.provider)));
            let (healthy_keys, total_keys) = pool_counts
                .get(&pkey)
                .or_else(|| aux_pool_counts.get(&pkey))
                .copied()
                .unwrap_or((0, 0));
            ProviderNode {
                key: pkey.clone(),
                label,
                latest_model: model_label.clone(),
                healthy_keys,
                total_keys,
                recent_requests: 0,
            }
        });
        let ts = provider_recency.entry(pkey.clone()).or_insert(0);
        if tr.started_at_ms >= *ts {
            *ts = tr.started_at_ms;
            if model_label.is_some() {
                entry.latest_model = model_label;
            }
        }
        entry.recent_requests += 1;

        let akey = canonical_agent_key(&tr.agent);
        if seen_edges.insert((akey.clone(), pkey.clone())) {
            recent_edges.push((akey, pkey));
        }
    }

    let mut provider_nodes: Vec<ProviderNode> = provider_map.into_values().collect();
    provider_nodes.sort_by(|a, b| {
        let ra = provider_recency.get(&a.key).copied().unwrap_or(0);
        let rb = provider_recency.get(&b.key).copied().unwrap_or(0);
        rb.cmp(&ra)
            .then_with(|| (b.total_keys > 0).cmp(&(a.total_keys > 0)))
            .then_with(|| b.healthy_keys.cmp(&a.healthy_keys))
            .then_with(|| a.label.cmp(&b.label))
    });
    provider_nodes.truncate(MAX_PROVIDER_NODES);
    provider_nodes.sort_by(|a, b| a.label.cmp(&b.label));

    // 3. Telemetry HUD.
    let telemetry = compute_telemetry(traces, overview, keypools, now_ms);

    // 4. Bottom-left live mini-ticker (latest 4 real requests).
    let ticker: Vec<TickerItem> = traces
        .iter()
        .take(4)
        .map(|tr| {
            let time_hms =
                format_timestamp_hms(tr.started_at_ms).unwrap_or_else(|| "--:--:--".into());
            let target_label = if tr.kind == "mcp" {
                tr.target.clone()
            } else {
                tr.actual_model
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(&tr.target)
                    .to_string()
            };
            TickerItem {
                request_id: tr.request_id.clone(),
                time_hms,
                agent_label: friendly_agent_label(&tr.agent),
                target_label,
                latency_label: format_duration_ms_compact(tr.total_ms),
                is_error: tr.status >= 400 || tr.error_summary.is_some(),
            }
        })
        .collect();

    FlowSnapshot {
        gateway_online,
        agents,
        providers: provider_nodes,
        telemetry,
        ticker,
        recent_edges,
    }
}

fn build_snapshot(live: &LiveMatrix, gateway_online: bool, now_ms: u64) -> FlowSnapshot {
    build_snapshot_from_parts(FlowSnapshotInput {
        traces: &live.traces,
        agent_rows: &live.agent_rows,
        providers: &live.providers,
        keypools: &live.keypools,
        overview: live.overview.as_ref(),
        gateway_online,
        now_ms,
    })
}

// ------------------------------------------------------------------ Deterministic Animation Engine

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
    /// Outbound request arrived at the Hub (`Agent -> Hub`).
    Outbound,
    /// Upstream response returned through the Hub (`Provider -> Hub`).
    Return,
    /// Failed request impacted the Hub.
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
    /// Total lifetime (including calm neon afterglow decay) before this flight expires.
    #[inline]
    pub(crate) fn lifetime_secs(&self) -> f32 {
        if self.is_error {
            ERROR_LIFETIME_SECS
        } else {
            SUCCESS_LIFETIME_SECS
        }
    }

    /// Elapsed seconds since spawn.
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

    /// Whether the outbound neon charge (`Agent -> Hub -> Provider`) is currently in transit.
    #[inline]
    pub(crate) fn is_outbound(&self, now_secs: f64) -> bool {
        self.phase1_t(now_secs).is_some() || self.phase2_t(now_secs).is_some()
    }

    /// Whether the return neon response (`Provider -> Hub -> Agent`) is currently in transit.
    #[inline]
    pub(crate) fn is_returning(&self, now_secs: f64) -> bool {
        self.phase3_return_t(now_secs).is_some() || self.phase4_return_t(now_secs).is_some()
    }

    /// Outbound cyan conduit intensity (`0.0..=1.0`) for `Agent -> Hub`.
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

    /// Return emerald conduit intensity (`0.0..=1.0`) for `Hub -> Agent`.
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

    /// Combined route highlight intensity (`0.0..=1.0`) for ingress (`Agent <-> Hub`).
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

    /// Outbound cyan conduit intensity (`0.0..=1.0`) for `Hub -> Provider`.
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

    /// Return emerald conduit intensity (`0.0..=1.0`) for `Provider -> Hub`.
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

    /// Combined route highlight intensity (`0.0..=1.0`) for egress (`Hub <-> Provider`).
    pub(crate) fn egress_intensity(&self, now_secs: f64) -> f32 {
        if self.is_error {
            return 0.0;
        }
        self.outbound_egress_intensity(now_secs)
            .max(self.return_egress_intensity(now_secs))
    }

    /// Expanding radial pulse ring progress (`0.0..=1.0`) on the source Agent node upon send.
    pub(crate) fn agent_pulse_t(&self, now_secs: f64) -> Option<f32> {
        let age = self.age(now_secs);
        (age <= 1.10).then(|| ease_out_cubic(age / 1.10))
    }

    /// Expanding neon-emerald delivery ring progress (`0.0..=1.0`) on the Agent when Phase 4 returns.
    pub(crate) fn agent_return_pulse_t(&self, now_secs: f64) -> Option<f32> {
        if self.is_error {
            return None;
        }
        let arrival = ROUND_TRIP_SECS - 0.06;
        let age = self.age(now_secs);
        (age >= arrival && age <= arrival + 1.25).then(|| ease_out_cubic((age - arrival) / 1.25))
    }

    /// Expanding radial pulse ring progress (`0.0..=1.0`) on the target Provider node upon arrival.
    pub(crate) fn provider_pulse_t(&self, now_secs: f64) -> Option<f32> {
        if self.is_error {
            return None;
        }
        let arrival = PHASE1_SECS + PHASE2_SECS * 0.92;
        let age = self.age(now_secs);
        (age >= arrival && age <= arrival + 1.25).then(|| ease_out_cubic((age - arrival) / 1.25))
    }
}

/// Concentric radial ripple wave emitted from the ZenPie Gateway Hub on outbound or return transit.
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
    ///
    /// On first call, seeds historical request IDs without replaying old history — only traces that
    /// occurred within `INITIAL_RECENT_TRACE_WINDOW_MS` of `now_unix_ms` trigger an immediate smooth
    /// round-trip neon pulse so switching to the page right after a request shows it live.
    /// On subsequent calls, every previously unseen `request_id` spawns a full real-time flight.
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
                    // Clamp offset so very fresh traces still showcase the full outbound -> return arc.
                    let offset = elapsed_secs.min(0.45);
                    self.push_flight(tr, now_secs - offset);
                    spawned += 1;
                }
            }
            return spawned > 0;
        }

        // Collect brand-new traces (newest first in slice, spawn oldest-first with slight stagger
        // so simultaneous burst requests read cleanly as distinct neon energy waves).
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

    /// Advance internal timers, trigger outbound & return hub ripples at arrival instants, and prune
    /// expired items.
    pub(crate) fn advance(&mut self, now_secs: f64) {
        let dt = self
            .last_tick_secs
            .map(|prev| (now_secs - prev).clamp(0.0, 0.1) as f32)
            .unwrap_or(0.0);
        self.last_tick_secs = Some(now_secs);

        // Trigger hub impact ripples at physical outbound AND return arrival instants (never
        // spawning ghost ripples for flights that already expired while the window was hidden).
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

        // Prune expired flights & ripples.
        self.flights.retain(|f| f.age(now_secs) < f.lifetime_secs());
        self.ripples
            .retain(|r| (now_secs - r.spawned_at).max(0.0) < HUB_RIPPLE_SECS as f64);

        // Rotate outer compass bezel smoothly strictly during real flights (0 deg/s when idle so
        // the view drops to 0% CPU with zero background repaint timer).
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

    /// Whether animation frames (`60fps`) are currently required. Returns `false` when idle so the
    /// canvas consumes `0%` CPU / `0%` GPU.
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

/// Shared pure aggregator for left-arc Agent node visual intensity & pulse progress.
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

/// Shared pure aggregator for right-arc Provider/Model node visual intensity & pulse progress.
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

/// Shared pure aggregator for Hub ingress/egress port socket directional flashes (`0.0..=1.0`).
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
            // Sweeps `1.0 -> 0.0` back into Hub egress socket at `t = 0.0`.
            let near_hit = ((0.34 - t) / 0.34).clamp(0.0, 1.0);
            s.egress_return = s.egress_return.max(near_hit);
        }
        if let Some(t) = f.phase4_return_t(now_secs) {
            // Launches from Hub ingress socket (`t = 1.0`) back toward Agent (`t = 0.0`).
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

/// Compute `(outbound_charge, return_charge)` energy levels (`0.0..=1.0`) on the Center Hub medallion.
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

// ------------------------------------------------------------------ GPUI Vector Paint Primitives

/// Curated theme-aware neon-charging optical palette for both dark obsidian and light porcelain
/// drafting canvases.
#[derive(Clone, Copy)]
struct NeonPalette {
    outbound_bloom: Hsla,
    outbound_tube: Hsla,
    outbound_core: Hsla,
    return_bloom: Hsla,
    return_tube: Hsla,
    return_core: Hsla,
    error_bloom: Hsla,
    error_tube: Hsla,
    error_core: Hsla,
}

impl NeonPalette {
    fn for_theme(p: Palette) -> Self {
        if p.is_dark() {
            Self {
                outbound_bloom: c(0x00D4FF),
                outbound_tube: c(0x38E8FF),
                outbound_core: c(0xF0FCFF),
                return_bloom: c(0x00E599),
                return_tube: c(0x34F5B5),
                return_core: c(0xEEFFF8),
                error_bloom: c(0xFF4D6D),
                error_tube: c(p.error),
                error_core: c(0xFFE5EA),
            }
        } else {
            Self {
                outbound_bloom: c(0x00B4FF),
                outbound_tube: c(0x0284C7),
                outbound_core: c(0xE8FAFF),
                return_bloom: c(0x10E5A0),
                return_tube: c(0x059669),
                return_core: c(0xEBFFF6),
                error_bloom: c(0xFB7185),
                error_tube: c(p.error),
                error_core: c(0xFFF1F2),
            }
        }
    }
}

/// Stroke a single smooth round-capped polyline onto `window` (one draw call per pass).
fn paint_polyline_stroke(
    window: &mut Window,
    origin: Point<Pixels>,
    pts: &[Vec2],
    width: f32,
    color: Hsla,
) {
    if pts.len() < 2 || width <= 0.1 || color.a <= 0.003 {
        return;
    }
    let mut pb = PathBuilder::stroke(px(width)).with_style(PathStyle::Stroke(StrokeOptions {
        line_width: width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    }));
    pb.move_to(pts[0].to_gpui(origin));
    for pt in &pts[1..] {
        pb.line_to(pt.to_gpui(origin));
    }
    if let Ok(path) = pb.build() {
        window.paint_path(path, color);
    }
}

/// Paint a 3-layer neon-charging glass conduit along `[t_start, t_end]` of `curve`.
#[allow(clippy::too_many_arguments)]
fn paint_neon_charged_rail(
    window: &mut Window,
    origin: Point<Pixels>,
    curve: CubicBezier,
    t_start: f32,
    t_end: f32,
    intensity: f32,
    bloom_col: Hsla,
    tube_col: Hsla,
    core_col: Hsla,
    dark: bool,
) {
    let a = t_start.clamp(0.0, 1.0);
    let b = t_end.clamp(0.0, 1.0);
    if (b - a).abs() < 0.008 || intensity <= 0.01 {
        return;
    }
    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
    let steps = (((hi - lo) * 28.0).ceil() as usize).clamp(8, 28);
    let pts = curve.sample_range(lo, hi, steps);

    // Layer 1: Wide soft neon outer aura
    paint_polyline_stroke(
        window,
        origin,
        &pts,
        if dark { 11.5 } else { 9.5 },
        bloom_col.alpha((if dark { 0.20 } else { 0.14 }) * intensity),
    );
    // Layer 2: Mid saturated neon conduit tube
    paint_polyline_stroke(
        window,
        origin,
        &pts,
        if dark { 4.4 } else { 3.8 },
        tube_col.alpha((if dark { 0.56 } else { 0.44 }) * intensity),
    );
    // Layer 3: Razor-crisp bright charging inner filament
    paint_polyline_stroke(
        window,
        origin,
        &pts,
        1.65,
        if dark {
            core_col.alpha(0.90 * intensity)
        } else {
            tube_col.alpha(0.95 * intensity)
        },
    );
}

/// Paint a directional neon-charging plasma surge with a wide luminous outer bloom trail,
/// bright tapered inner filament, rhythmic charging energy beads, and incandescent plasma head.
#[allow(clippy::too_many_arguments)]
fn paint_neon_charging_beam(
    window: &mut Window,
    origin: Point<Pixels>,
    curve: CubicBezier,
    head_t: f32,
    direction: FlowDirection,
    bloom_col: Hsla,
    tube_col: Hsla,
    core_col: Hsla,
    dark: bool,
) {
    let head_t = head_t.clamp(0.0, 1.0);
    let tail_span = 0.42_f32;
    let tail_t = match direction {
        FlowDirection::Forward => (head_t - tail_span).max(0.0),
        FlowDirection::Reverse => (head_t + tail_span).min(1.0),
    };

    // Sample ordered strictly from tail -> head so `frac = 0..1` always thickens toward the head!
    let steps = 14usize;
    let mut samples = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let frac = i as f32 / steps as f32;
        let t = tail_t + (head_t - tail_t) * frac;
        samples.push(curve.point_at(t));
    }

    let total_segs = samples.len().saturating_sub(1).max(1);
    for i in 0..total_segs {
        let frac = (i + 1) as f32 / total_segs as f32;
        let eased = frac * frac;
        let p0 = samples[i].to_gpui(origin);
        let p1 = samples[i + 1].to_gpui(origin);

        // Pass 1: Wide soft neon outer bloom trail
        let bloom_w = (3.4 + 9.2 * eased) * if dark { 1.0 } else { 0.88 };
        let bloom_a = (if dark { 0.34 } else { 0.24 }) * (0.06 + 0.94 * eased);
        let mut pb =
            PathBuilder::stroke(px(bloom_w)).with_style(PathStyle::Stroke(StrokeOptions {
                line_width: bloom_w,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Default::default()
            }));
        pb.move_to(p0);
        pb.line_to(p1);
        if let Ok(path) = pb.build() {
            window.paint_path(path, bloom_col.alpha(bloom_a));
        }

        // Pass 2: Saturated mid neon plasma tube
        let tube_w = 1.4 + 3.2 * eased;
        let tube_a = (if dark { 0.90 } else { 0.86 }) * (0.10 + 0.90 * eased);
        let mut pb2 =
            PathBuilder::stroke(px(tube_w)).with_style(PathStyle::Stroke(StrokeOptions {
                line_width: tube_w,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Default::default()
            }));
        pb2.move_to(p0);
        pb2.line_to(p1);
        if let Ok(path) = pb2.build() {
            window.paint_path(path, tube_col.alpha(tube_a));
        }

        // Pass 3: White-hot inner specular plasma filament on leading 70% of the surge
        if frac > 0.30 {
            let lead = ((frac - 0.30) / 0.70).clamp(0.0, 1.0);
            let core_w = 0.85 + 1.55 * lead;
            let core_a = (if dark { 0.96 } else { 0.82 }) * lead;
            let mut pb3 =
                PathBuilder::stroke(px(core_w)).with_style(PathStyle::Stroke(StrokeOptions {
                    line_width: core_w,
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    ..Default::default()
                }));
            pb3.move_to(p0);
            pb3.line_to(p1);
            if let Ok(path) = pb3.build() {
                window.paint_path(path, core_col.alpha(core_a));
            }
        }
    }

    // Rhythmic charging energy beads riding along the neon cable behind the head.
    let sign = match direction {
        FlowDirection::Forward => -1.0_f32,
        FlowDirection::Reverse => 1.0_f32,
    };
    for (idx, lag) in [0.11_f32, 0.22, 0.33].into_iter().enumerate() {
        let bt = head_t + sign * lag;
        if bt > 0.015 && bt < 0.985 {
            let fade = 1.0 - (idx as f32) * 0.26;
            let bpt = curve.point_at(bt);
            paint_disc(
                window,
                origin,
                bpt,
                4.8 * fade,
                bloom_col.alpha((if dark { 0.34 } else { 0.24 }) * fade),
                0.0,
                transparent_black(),
            );
            paint_disc(
                window,
                origin,
                bpt,
                1.85 * fade,
                core_col.alpha(0.92 * fade),
                0.0,
                transparent_black(),
            );
        }
    }

    // Multi-layered incandescent neon charging head right at `head_t`.
    let head = curve.point_at(head_t);
    paint_disc(
        window,
        origin,
        head,
        if dark { 14.0 } else { 12.0 },
        bloom_col.alpha(if dark { 0.22 } else { 0.18 }),
        0.0,
        transparent_black(),
    );
    paint_disc(
        window,
        origin,
        head,
        7.2,
        tube_col.alpha(if dark { 0.56 } else { 0.44 }),
        0.0,
        transparent_black(),
    );
    paint_circle_stroke(
        window,
        origin,
        head,
        5.0,
        1.0,
        core_col.alpha(if dark { 0.60 } else { 0.50 }),
        None,
    );
    paint_disc(
        window,
        origin,
        head,
        3.1,
        if dark { core_col } else { tube_col },
        0.0,
        transparent_black(),
    );
    if !dark {
        paint_disc(
            window,
            origin,
            head,
            1.65,
            core_col,
            0.0,
            transparent_black(),
        );
    }
}

/// Stroke a single cubic Bezier curve onto `window`.
fn paint_bezier_stroke(
    window: &mut Window,
    origin: Point<Pixels>,
    curve: CubicBezier,
    width: f32,
    color: Hsla,
    dash: Option<&[Pixels]>,
) {
    let mut pb = PathBuilder::stroke(px(width)).with_style(PathStyle::Stroke(StrokeOptions {
        line_width: width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    }));
    if let Some(arr) = dash {
        pb = pb.dash_array(arr);
    }
    pb.move_to(curve.p0.to_gpui(origin));
    // Note: GPUI `cubic_bezier_to(to, control_a, control_b)` takes `to` FIRST!
    pb.cubic_bezier_to(
        curve.p3.to_gpui(origin),
        curve.p1.to_gpui(origin),
        curve.p2.to_gpui(origin),
    );
    if let Ok(path) = pb.build() {
        window.paint_path(path, color);
    }
}

/// Paint a crisp stroked circle using a closed smooth polygon approximation.
fn paint_circle_stroke(
    window: &mut Window,
    origin: Point<Pixels>,
    center: Vec2,
    radius: f32,
    width: f32,
    color: Hsla,
    dash: Option<&[Pixels]>,
) {
    if radius <= 0.5 || color.a <= 0.002 {
        return;
    }
    let segments = ((radius * 1.1) as usize).clamp(24, 96);
    let mut pb = PathBuilder::stroke(px(width));
    if let Some(arr) = dash {
        pb = pb.dash_array(arr);
    }
    for i in 0..=segments {
        let a = (i as f32 / segments as f32) * TAU;
        let pt =
            Vec2::new(center.x + radius * a.cos(), center.y + radius * a.sin()).to_gpui(origin);
        if i == 0 {
            pb.move_to(pt);
        } else {
            pb.line_to(pt);
        }
    }
    pb.close();
    if let Ok(path) = pb.build() {
        window.paint_path(path, color);
    }
}

/// Paint a crisp filled disc (optionally with an outline ring) via hardware-accelerated `paint_quad`.
fn paint_disc(
    window: &mut Window,
    origin: Point<Pixels>,
    center: Vec2,
    radius: f32,
    fill_color: Hsla,
    border_width: f32,
    border_color: Hsla,
) {
    if radius <= 0.25 {
        return;
    }
    let d = radius * 2.0;
    let b = Bounds::new(
        point(
            origin.x + px(center.x - radius),
            origin.y + px(center.y - radius),
        ),
        gpui_kit::size(px(d), px(d)),
    );
    window.paint_quad(quad(
        b,
        Corners::all(px(radius)),
        fill_color,
        Edges::all(px(border_width)),
        border_color,
        BorderStyle::Solid,
    ));
}

/// Paint the official 4-piece ZenPie geometric emblem (ADR-0008, `assets/brand/svg/symbol/`)
/// centered at `center` with logical height `height_px`.
fn paint_zenpie_symbol(
    window: &mut Window,
    origin: Point<Pixels>,
    center: Vec2,
    height_px: f32,
    dark: bool,
) {
    // Official viewBox: 226 x 246.05 with translate(-15, -5.35).
    const VB_W: f32 = 226.0;
    const VB_H: f32 = 246.05;
    let scale = height_px / VB_H;
    let ox = center.x - (VB_W * 0.5) * scale;
    let oy = center.y - (VB_H * 0.5) * scale;

    let pt = |raw_x: f32, raw_y: f32| -> Point<Pixels> {
        let vx = (raw_x - 15.0) * scale + ox;
        let vy = (raw_y - 5.35) * scale + oy;
        point(origin.x + px(vx), origin.y + px(vy))
    };

    let (light_facet, dark_facet) = if dark {
        (c(0xDCE2EE), c(0x8B93A4))
    } else {
        (c(0x636975), c(0x272C36))
    };

    // Facet 1: Top ribbon
    {
        let mut pb = PathBuilder::fill();
        pb.move_to(pt(169.67, 113.79));
        pb.line_to(pt(34.36, 66.67));
        pb.cubic_bezier_to(pt(34.18, 63.91), pt(33.1, 66.23), pt(32.99, 64.5));
        pb.line_to(pt(114.0, 23.99));
        pb.cubic_bezier_to(pt(136.07, 23.85), pt(120.94, 20.52), pt(129.09, 20.47));
        pb.line_to(pt(214.84, 61.98));
        pb.cubic_bezier_to(pt(220.17, 65.7), pt(216.93, 62.99), pt(218.71, 64.24));
        pb.close();
        if let Ok(path) = pb.build() {
            window.paint_path(path, light_facet);
        }
    }

    // Facet 2: Right wing
    {
        let mut pb = PathBuilder::fill();
        pb.move_to(pt(220.17, 65.7));
        pb.cubic_bezier_to(pt(225.0, 78.18), pt(223.35, 68.9), pt(225.0, 73.12));
        pb.line_to(pt(225.0, 156.67));
        pb.cubic_bezier_to(pt(211.75, 169.19), pt(225.0, 166.8), pt(218.57, 171.65));
        pb.line_to(pt(142.05, 144.1));
        pb.cubic_bezier_to(pt(141.35, 140.77), pt(140.65, 143.59), pt(140.27, 141.79));
        pb.line_to(pt(169.67, 113.79));
        pb.close();
        if let Ok(path) = pb.build() {
            window.paint_path(path, dark_facet);
        }
    }

    // Facet 3: Bottom ribbon
    {
        let mut pb = PathBuilder::fill();
        pb.move_to(pt(89.75, 160.09));
        pb.line_to(pt(190.37, 197.51));
        pb.cubic_bezier_to(pt(190.64, 201.13), pt(191.97, 198.1), pt(192.13, 200.31));
        pb.line_to(pt(134.87, 231.92));
        pb.cubic_bezier_to(pt(109.99, 233.0), pt(127.2, 236.15), pt(118.0, 236.55));
        pb.line_to(pt(40.58, 202.24));
        pb.cubic_bezier_to(pt(33.5, 196.39), pt(37.51, 200.89), pt(35.12, 198.89));
        pb.close();
        if let Ok(path) = pb.build() {
            window.paint_path(path, light_facet);
        }
    }

    // Facet 4: Left wing
    {
        let mut pb = PathBuilder::fill();
        pb.move_to(pt(33.5, 196.39));
        pb.cubic_bezier_to(pt(31.0, 187.52), pt(31.86, 193.89), pt(31.0, 190.88));
        pb.line_to(pt(31.0, 147.27));
        pb.cubic_bezier_to(pt(37.95, 136.71), pt(31.0, 142.43), pt(33.51, 138.62));
        pb.line_to(pt(97.65, 111.0));
        pb.cubic_bezier_to(pt(103.5, 110.26), pt(99.93, 110.01), pt(101.8, 109.84));
        pb.line_to(pt(113.57, 112.77));
        pb.cubic_bezier_to(pt(116.51, 120.42), pt(116.94, 113.61), pt(118.45, 117.54));
        pb.line_to(pt(89.75, 160.09));
        pb.close();
        if let Ok(path) = pb.build() {
            window.paint_path(path, dark_facet);
        }
    }
}

/// Paint a crisp single-line canvas text label aligned left, center, or right relative to `anchor`.
#[allow(clippy::too_many_arguments)]
fn paint_canvas_label(
    window: &mut Window,
    cx: &mut App,
    origin: Point<Pixels>,
    anchor: Vec2,
    text_str: impl Into<SharedString>,
    font_family: SharedString,
    font_size_px: f32,
    font_weight: FontWeight,
    color: Hsla,
    align: TextAlign,
    tabular: bool,
) -> Pixels {
    let text: SharedString = text_str.into();
    if text.is_empty() || color.a <= 0.005 {
        return px(0.0);
    }
    let font = Font {
        family: font_family,
        features: if tabular {
            FontFeatures(std::sync::Arc::new(vec![("tnum".to_string(), 1)]))
        } else {
            FontFeatures::default()
        },
        fallbacks: None,
        weight: font_weight,
        style: FontStyle::Normal,
    };
    let run = TextRun {
        len: text.len(),
        font,
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line_height = px(font_size_px * 1.25);
    let shaped = window
        .text_system()
        .shape_line(text, px(font_size_px), &[run], None);
    let width = shaped.width;
    let x_offset = match align {
        TextAlign::Left => px(0.0),
        TextAlign::Center => -width * 0.5,
        TextAlign::Right => -width,
    };
    let pos = point(
        origin.x + px(anchor.x) + x_offset,
        origin.y + px(anchor.y) - line_height * 0.5,
    );
    let _ = shaped.paint(pos, line_height, TextAlign::Left, None, window, cx);
    width
}

// ------------------------------------------------------------------ GPUI View & Canvas Renderer

/// Self-contained interactive GPUI view rendering the real-time orbital flow instrument.
///
/// Lifecycle: held strongly on `ShellView.flow_canvas_view` strictly while `PageId::Requests`
/// is active; cleared immediately on page exit or window close so idle CPU/GPU stays 0%.
pub(super) struct FlowCanvasView {
    shell: WeakEntity<ShellView>,
    palette: Palette,
    reduce_motion: bool,
    snapshot: FlowSnapshot,
    engine: FlowEngine,
    epoch: Instant,
    hovered: Option<HoverTarget>,
    last_bounds: Rc<Cell<Bounds<Pixels>>>,
}

impl FlowCanvasView {
    fn new(
        shell: WeakEntity<ShellView>,
        palette: Palette,
        reduce_motion: bool,
        live: &LiveMatrix,
        gateway_online: bool,
    ) -> Self {
        let now_unix_ms = zenpie_x::now_unix_secs().saturating_mul(1_000);
        let snapshot = build_snapshot(live, gateway_online, now_unix_ms);
        let mut engine = FlowEngine::new();
        let _ = engine.ingest_traces(&live.traces, 0.0, now_unix_ms);
        engine.advance(0.0);
        Self {
            shell,
            palette,
            reduce_motion,
            snapshot,
            engine,
            epoch: Instant::now(),
            hovered: None,
            last_bounds: Rc::new(Cell::new(Bounds::default())),
        }
    }

    fn sync(
        &mut self,
        palette: Palette,
        reduce_motion: bool,
        live: &LiveMatrix,
        gateway_online: bool,
    ) -> bool {
        let mut changed = false;
        if self.palette != palette {
            self.palette = palette;
            changed = true;
        }
        if self.reduce_motion != reduce_motion {
            self.reduce_motion = reduce_motion;
            changed = true;
        }
        let now_secs = self.epoch.elapsed().as_secs_f64();
        let now_unix_ms = zenpie_x::now_unix_secs().saturating_mul(1_000);
        let next_snapshot = build_snapshot(live, gateway_online, now_unix_ms);
        if self.snapshot != next_snapshot {
            self.snapshot = next_snapshot;
            changed = true;
        }
        if self
            .engine
            .ingest_traces(&live.traces, now_secs, now_unix_ms)
        {
            changed = true;
        }
        changed
    }

    fn schedule_animation_if_needed(
        &mut self,
        active_motion: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        // Respect reduced motion, pause when window is unfocused/unhovered, and stop ticking
        // completely (0% CPU / 0% GPU) whenever no real request flights or ripples are active.
        let window_engaged = window.is_window_active() || window.is_window_hovered();
        if self.reduce_motion || !window_engaged || !active_motion {
            return;
        }

        let entity = cx.entity().downgrade();
        window.on_next_frame(move |_, cx| {
            let _ = entity.update(cx, |_, cx| cx.notify());
        });
    }

    /// Paint the full multi-layered Swiss-instrument orbital canvas.
    #[allow(clippy::too_many_arguments)]
    fn paint_scene(
        bounds: Bounds<Pixels>,
        p: Palette,
        snapshot: &FlowSnapshot,
        layout: &FlowLayout,
        flights: &[FlowFlight],
        ripples: &[HubRipple],
        bezel_angle_deg: f32,
        now_secs: f64,
        hovered: Option<&HoverTarget>,
        ui_font: SharedString,
        mono_font: SharedString,
        window: &mut Window,
        cx: &mut App,
    ) {
        let origin = bounds.origin;
        let w = f32::from(bounds.size.width);
        let h = f32::from(bounds.size.height);
        if w < 100.0 || h < 80.0 {
            return;
        }

        let dark = p.is_dark();
        let ink = c(p.text_primary);
        let sub_ink = c(p.text_secondary);
        let muted_ink = c(p.text_tertiary);
        let accent = c(p.accent);
        let ok_col = c(p.ok);
        let err_col = c(p.error);
        let neon = NeonPalette::for_theme(p);

        // Curated drafting-plate surface & crisp instrument ink tokens.
        let medallion_fill = if dark { c(0x1C222E) } else { c(0xFFFFFF) };
        let medallion_rim = if dark {
            c(0xFFFFFF).alpha(0.14)
        } else {
            c(0x1F2430).alpha(0.12)
        };

        // -------------------------------------------------- Layer 1: Architectural Dot Grid
        let grid_step = 18.0_f32;
        let dot_alpha = if dark { 0.10 } else { 0.11 };
        let dot_color = ink.alpha(dot_alpha);
        let mut gx = 10.0_f32;
        while gx < w - 8.0 {
            let mut gy = 10.0_f32;
            while gy < h - 8.0 {
                window.paint_quad(fill(
                    Bounds::new(
                        point(origin.x + px(gx), origin.y + px(gy)),
                        gpui_kit::size(px(1.3), px(1.3)),
                    ),
                    dot_color,
                ));
                gy += grid_step;
            }
            gx += grid_step;
        }

        // -------------------------------------------------- Layer 2: Axes, Tilted Orbits & Accents
        let axis_col = ink.alpha(if dark { 0.06 } else { 0.055 });
        // Horizontal center axis
        window.paint_quad(fill(
            Bounds::new(
                point(origin.x, origin.y + px(layout.hub_center.y)),
                gpui_kit::size(px(w), px(1.0)),
            ),
            axis_col,
        ));
        // Vertical meridian axis
        window.paint_quad(fill(
            Bounds::new(
                point(origin.x + px(layout.hub_center.x), origin.y + px(14.0)),
                gpui_kit::size(px(1.0), px(h - 20.0)),
            ),
            axis_col,
        ));

        // 3 concentric tilted elliptical orbital guide rings matching the reference drafting plate.
        let rx_base = (w * 0.19).clamp(110.0, 215.0);
        let ry_base = (h * 0.25).clamp(64.0, 88.0);
        let orbits = [
            // Inner tilted orbit (solid subtle + stronger lower arc)
            (
                TiltedEllipse {
                    center: layout.hub_center,
                    rx: rx_base * 0.92,
                    ry: ry_base * 0.96,
                    tilt_rad: -0.14,
                },
                false,
                if dark { 0.14 } else { 0.12 },
            ),
            // Middle tilted orbit (refined dashed hairline)
            (
                TiltedEllipse {
                    center: layout.hub_center,
                    rx: rx_base * 1.48,
                    ry: ry_base * 1.38,
                    tilt_rad: -0.11,
                },
                true,
                if dark { 0.14 } else { 0.13 },
            ),
            // Outer sweeping wide orbit
            (
                TiltedEllipse {
                    center: Vec2::new(layout.hub_center.x - 10.0, layout.hub_center.y + 4.0),
                    rx: rx_base * 1.98,
                    ry: ry_base * 1.66,
                    tilt_rad: -0.07,
                },
                false,
                if dark { 0.08 } else { 0.075 },
            ),
        ];

        let dash_orbit = [px(3.5), px(4.5)];
        for (orbit, dashed, alpha) in &orbits {
            if let Some(path) = orbit.build_arc_path(
                origin,
                (0.0, TAU),
                96,
                1.0,
                dashed.then_some(dash_orbit.as_slice()),
                true,
            ) {
                window.paint_path(path, ink.alpha(*alpha));
            }
        }

        // Accentuated crisp lower-arc segment on inner orbit (subtle Swiss-instrument emphasis).
        if let Some(arc_path) =
            orbits[0]
                .0
                .build_arc_path(origin, (0.35, PI - 0.35), 40, 1.35, None, false)
        {
            window.paint_path(arc_path, ink.alpha(if dark { 0.28 } else { 0.24 }));
        }

        // Tiny orbital reference dots & `+` calibration crosshairs on middle/outer orbits.
        let micro_col = ink.alpha(if dark { 0.22 } else { 0.18 });
        for (orbit_idx, angle) in [(0, -0.45_f32), (1, 0.65), (1, 2.55), (2, -0.32), (2, 2.72)] {
            let pt = orbits[orbit_idx].0.point_at(angle);
            if pt.x > 16.0 && pt.x < w - 16.0 && pt.y > 16.0 && pt.y < h - 16.0 {
                paint_disc(window, origin, pt, 1.5, micro_col, 0.0, transparent_black());
            }
        }
        // Subtle `+` crosshairs at top-right & bottom-left orbital stations
        for cross_pt in [orbits[1].0.point_at(-0.22), orbits[1].0.point_at(PI - 0.42)] {
            if cross_pt.x > 30.0
                && cross_pt.x < w - 24.0
                && cross_pt.y > 24.0
                && cross_pt.y < h - 24.0
            {
                let cross_c = ink.alpha(if dark { 0.20 } else { 0.16 });
                window.paint_quad(fill(
                    Bounds::new(
                        point(
                            origin.x + px(cross_pt.x - 4.0),
                            origin.y + px(cross_pt.y - 0.5),
                        ),
                        gpui_kit::size(px(8.0), px(1.0)),
                    ),
                    cross_c,
                ));
                window.paint_quad(fill(
                    Bounds::new(
                        point(
                            origin.x + px(cross_pt.x - 0.5),
                            origin.y + px(cross_pt.y - 4.0),
                        ),
                        gpui_kit::size(px(1.0), px(8.0)),
                    ),
                    cross_c,
                ));
            }
        }

        let is_standby = snapshot.is_standby();

        // Compass micro-labels: `0°` at top of meridian, plus either `I` / `II` / `III` (active
        // topology) or a calm centered standby subtitle when no requests have arrived yet.
        let compass_col = muted_ink.alpha(if dark { 0.42 } else { 0.36 });
        paint_canvas_label(
            window,
            cx,
            origin,
            Vec2::new(layout.hub_center.x, 10.0),
            "0°",
            mono_font.clone(),
            9.0,
            weight(400),
            compass_col,
            TextAlign::Center,
            true,
        );
        if is_standby {
            let subtitle_y = (layout.hub_center.y + layout.bezel_radius + 24.0).min(h - 22.0);
            paint_canvas_label(
                window,
                cx,
                origin,
                Vec2::new(layout.hub_center.x, subtitle_y),
                "等待请求流入 · 产生真实调用后自动展示路径",
                ui_font.clone(),
                12.0,
                weight(400),
                muted_ink.alpha(if dark { 0.86 } else { 0.80 }),
                TextAlign::Center,
                false,
            );
        } else {
            for (idx, roman) in ["I", "II", "III"].into_iter().enumerate() {
                let y_pos = layout.hub_center.y + layout.bezel_radius + 14.0 + (idx as f32) * 26.0;
                if y_pos < h - 10.0 {
                    paint_canvas_label(
                        window,
                        cx,
                        origin,
                        Vec2::new(layout.hub_center.x, y_pos),
                        roman,
                        mono_font.clone(),
                        9.0,
                        weight(400),
                        compass_col.alpha(compass_col.a * (1.0 - idx as f32 * 0.20)),
                        TextAlign::Center,
                        false,
                    );
                }
            }
        }

        // -------------------------------------------------- Layer 3: Cubic Bezier Routes
        // Determine which routes are emphasized by user hover.
        let hovered_agent = match hovered {
            Some(HoverTarget::Agent(k)) => Some(k.as_str()),
            _ => None,
        };
        let hovered_provider = match hovered {
            Some(HoverTarget::Provider(k)) => Some(k.as_str()),
            _ => None,
        };
        let hover_active = hovered.is_some();

        // Lookup maps for agent & provider geometry by canonical key.
        let agent_pos_map: BTreeMap<&str, Vec2> = layout
            .agents
            .iter()
            .map(|n| (n.key.as_str(), n.center))
            .collect();
        let provider_pos_map: BTreeMap<&str, Vec2> = layout
            .providers
            .iter()
            .map(|n| (n.key.as_str(), n.center))
            .collect();

        // 3a. Calm glass track rails (all Agents -> Hub ingress, Hub egress -> all Providers)
        let base_track_alpha = if dark { 0.065 } else { 0.05 };
        let base_idle_alpha = if dark { 0.16 } else { 0.13 };
        let dimmed_idle_alpha = base_idle_alpha * 0.45;
        let hover_route_col = if dark {
            neon.outbound_tube.alpha(0.68)
        } else {
            neon.outbound_tube.alpha(0.55)
        };

        for node in &layout.agents {
            let curve = CubicBezier::agent_to_hub(node.center, layout.ingress);
            let is_direct_hover = hovered_agent == Some(node.key.as_str())
                || matches!(hovered, Some(HoverTarget::Hub))
                || hovered_provider.is_some_and(|pk| {
                    snapshot
                        .recent_edges
                        .iter()
                        .any(|(ak, p)| ak == &node.key && p == pk)
                });
            // Recessed subtle glass track channel
            paint_bezier_stroke(
                window,
                origin,
                curve,
                3.4,
                ink.alpha(if hover_active && !is_direct_hover {
                    base_track_alpha * 0.45
                } else {
                    base_track_alpha
                }),
                None,
            );
            if is_direct_hover {
                paint_bezier_stroke(
                    window,
                    origin,
                    curve,
                    5.5,
                    neon.outbound_bloom.alpha(if dark { 0.14 } else { 0.10 }),
                    None,
                );
                paint_bezier_stroke(window, origin, curve, 1.65, hover_route_col, None);
            } else {
                let alpha = if hover_active {
                    dimmed_idle_alpha
                } else {
                    base_idle_alpha
                };
                paint_bezier_stroke(window, origin, curve, 1.05, ink.alpha(alpha), None);
            }
        }

        for node in &layout.providers {
            let curve = CubicBezier::hub_to_provider(layout.egress, node.center);
            let is_direct_hover = hovered_provider == Some(node.key.as_str())
                || matches!(hovered, Some(HoverTarget::Hub))
                || hovered_agent.is_some_and(|ak| {
                    snapshot
                        .recent_edges
                        .iter()
                        .any(|(a, pk)| a == ak && pk == &node.key)
                });
            paint_bezier_stroke(
                window,
                origin,
                curve,
                3.4,
                ink.alpha(if hover_active && !is_direct_hover {
                    base_track_alpha * 0.45
                } else {
                    base_track_alpha
                }),
                None,
            );
            if is_direct_hover {
                paint_bezier_stroke(
                    window,
                    origin,
                    curve,
                    5.5,
                    neon.return_bloom.alpha(if dark { 0.14 } else { 0.10 }),
                    None,
                );
                paint_bezier_stroke(window, origin, curve, 1.65, hover_route_col, None);
            } else {
                let alpha = if hover_active {
                    dimmed_idle_alpha
                } else {
                    base_idle_alpha
                };
                paint_bezier_stroke(window, origin, curve, 1.05, ink.alpha(alpha), None);
            }
        }

        // 3b. Active bidirectional neon-charging conduits + traveling plasma surges
        let dash_error = [px(5.0), px(4.5)];
        for flight in flights {
            if let Some(&agent_pt) = agent_pos_map.get(flight.agent_key.as_str()) {
                let in_curve = CubicBezier::agent_to_hub(agent_pt, layout.ingress);
                if flight.is_error {
                    let err_int = flight.ingress_intensity(now_secs);
                    if err_int > 0.01 {
                        paint_bezier_stroke(
                            window,
                            origin,
                            in_curve,
                            6.5,
                            neon.error_bloom.alpha(0.16 * err_int),
                            None,
                        );
                        paint_bezier_stroke(
                            window,
                            origin,
                            in_curve,
                            1.7,
                            neon.error_tube.alpha(0.78 * err_int),
                            Some(&dash_error),
                        );
                    }
                    if let Some(t) = flight.error_pulse_t(now_secs) {
                        paint_neon_charging_beam(
                            window,
                            origin,
                            in_curve,
                            t,
                            FlowDirection::Forward,
                            neon.error_bloom,
                            neon.error_tube,
                            neon.error_core,
                            dark,
                        );
                    } else if let Some(t) = flight.error_return_t(now_secs) {
                        paint_neon_charging_beam(
                            window,
                            origin,
                            in_curve,
                            t,
                            FlowDirection::Reverse,
                            neon.error_bloom,
                            neon.error_tube,
                            neon.error_core,
                            dark,
                        );
                    }
                } else {
                    let out_int = flight.outbound_ingress_intensity(now_secs);
                    let ret_int = flight.return_ingress_intensity(now_secs);
                    let p1_t = flight.phase1_t(now_secs);
                    let p4_t = flight.phase4_return_t(now_secs);

                    // Outbound electric-cyan rail charges progressively `0.0 -> t` in Phase 1.
                    if out_int > 0.01 {
                        let end_t = p1_t.unwrap_or(1.0);
                        paint_neon_charged_rail(
                            window,
                            origin,
                            in_curve,
                            0.0,
                            end_t,
                            out_int,
                            neon.outbound_bloom,
                            neon.outbound_tube,
                            neon.outbound_core,
                            dark,
                        );
                    }
                    // Return emerald-neon rail progressively sweeps `1.0 -> t` back into Agent.
                    if ret_int > 0.01 {
                        let start_t = p4_t.unwrap_or(0.0);
                        paint_neon_charged_rail(
                            window,
                            origin,
                            in_curve,
                            start_t,
                            1.0,
                            ret_int,
                            neon.return_bloom,
                            neon.return_tube,
                            neon.return_core,
                            dark,
                        );
                    }
                    if let Some(t) = p1_t {
                        paint_neon_charging_beam(
                            window,
                            origin,
                            in_curve,
                            t,
                            FlowDirection::Forward,
                            neon.outbound_bloom,
                            neon.outbound_tube,
                            neon.outbound_core,
                            dark,
                        );
                    } else if let Some(t) = p4_t {
                        paint_neon_charging_beam(
                            window,
                            origin,
                            in_curve,
                            t,
                            FlowDirection::Reverse,
                            neon.return_bloom,
                            neon.return_tube,
                            neon.return_core,
                            dark,
                        );
                    }
                }
            }

            if !flight.is_error
                && let Some(&provider_pt) = provider_pos_map.get(flight.provider_key.as_str())
            {
                let out_curve = CubicBezier::hub_to_provider(layout.egress, provider_pt);
                let out_int = flight.outbound_egress_intensity(now_secs);
                let ret_int = flight.return_egress_intensity(now_secs);
                let p2_t = flight.phase2_t(now_secs);
                let p3_t = flight.phase3_return_t(now_secs);

                // Outbound electric-cyan rail charges progressively `0.0 -> t` in Phase 2.
                if out_int > 0.01 {
                    let end_t = p2_t.unwrap_or(1.0);
                    paint_neon_charged_rail(
                        window,
                        origin,
                        out_curve,
                        0.0,
                        end_t,
                        out_int,
                        neon.outbound_bloom,
                        neon.outbound_tube,
                        neon.outbound_core,
                        dark,
                    );
                }
                // Return emerald-neon rail progressively sweeps `1.0 -> t` from Model back to Hub.
                if ret_int > 0.01 {
                    let start_t = p3_t.unwrap_or(0.0);
                    paint_neon_charged_rail(
                        window,
                        origin,
                        out_curve,
                        start_t,
                        1.0,
                        ret_int,
                        neon.return_bloom,
                        neon.return_tube,
                        neon.return_core,
                        dark,
                    );
                }
                if let Some(t) = p2_t {
                    paint_neon_charging_beam(
                        window,
                        origin,
                        out_curve,
                        t,
                        FlowDirection::Forward,
                        neon.outbound_bloom,
                        neon.outbound_tube,
                        neon.outbound_core,
                        dark,
                    );
                } else if let Some(t) = p3_t {
                    paint_neon_charging_beam(
                        window,
                        origin,
                        out_curve,
                        t,
                        FlowDirection::Reverse,
                        neon.return_bloom,
                        neon.return_tube,
                        neon.return_core,
                        dark,
                    );
                }
            }
        }

        // -------------------------------------------------- Layer 4: Center Hub Medallion
        let hub_hovered = matches!(hovered, Some(HoverTarget::Hub));
        let (hub_out_charge, hub_ret_charge) = hub_charge_from_flights(flights, now_secs);

        // 4a. Expanding radial hub neon ripples (cyan on outbound transit, emerald on return)
        for ripple in ripples {
            if let Some(prog) = ripple.progress(now_secs) {
                let r = layout.hub_radius + (layout.bezel_radius * 0.90) * prog;
                let fade = (1.0 - prog) * (1.0 - prog);
                let (bloom_c, ring_c) = match ripple.kind {
                    RippleKind::Outbound => (neon.outbound_bloom, neon.outbound_tube),
                    RippleKind::Return => (neon.return_bloom, neon.return_tube),
                    RippleKind::Error => (neon.error_bloom, neon.error_tube),
                };
                paint_circle_stroke(
                    window,
                    origin,
                    layout.hub_center,
                    r,
                    4.5,
                    bloom_c.alpha((if dark { 0.24 } else { 0.16 }) * fade),
                    None,
                );
                paint_circle_stroke(
                    window,
                    origin,
                    layout.hub_center,
                    r,
                    1.55,
                    ring_c.alpha((if dark { 0.72 } else { 0.56 }) * fade),
                    None,
                );
            }
        }

        // 4b. Precision outer rotating compass bezel ring + 48 graduation ticks
        let bezel_alpha = if hub_hovered {
            if dark { 0.30 } else { 0.24 }
        } else if dark {
            0.16
        } else {
            0.14
        };
        paint_circle_stroke(
            window,
            origin,
            layout.hub_center,
            layout.bezel_radius,
            1.0,
            ink.alpha(bezel_alpha),
            None,
        );
        paint_circle_stroke(
            window,
            origin,
            layout.hub_center,
            layout.bezel_radius - 7.5,
            0.9,
            ink.alpha(bezel_alpha * 0.65),
            Some(&[px(2.0), px(3.5)]),
        );

        let rot_rad = bezel_angle_deg.to_radians();
        for i in 0..48 {
            let angle = rot_rad + (i as f32 / 48.0) * TAU;
            let is_cardinal = i % 12 == 0;
            let is_major = i % 4 == 0;
            let inner_r = if is_cardinal {
                layout.bezel_radius - 10.0
            } else if is_major {
                layout.bezel_radius - 6.0
            } else {
                layout.bezel_radius - 3.2
            };
            let outer_r = layout.bezel_radius - 0.8;
            let tick_w = if is_cardinal { 1.35 } else { 0.9 };
            let tick_alpha = if is_cardinal {
                bezel_alpha * 1.9
            } else if is_major {
                bezel_alpha * 1.25
            } else {
                bezel_alpha * 0.72
            };
            let p0 = Vec2::new(
                layout.hub_center.x + inner_r * angle.cos(),
                layout.hub_center.y + inner_r * angle.sin(),
            );
            let p1 = Vec2::new(
                layout.hub_center.x + outer_r * angle.cos(),
                layout.hub_center.y + outer_r * angle.sin(),
            );
            let mut pb = PathBuilder::stroke(px(tick_w));
            pb.move_to(p0.to_gpui(origin));
            pb.line_to(p1.to_gpui(origin));
            if let Ok(path) = pb.build() {
                window.paint_path(path, ink.alpha(tick_alpha));
            }
        }

        // 4c. Elevated circular dial medallion with multi-layer soft elevation shadows
        let med_d = layout.hub_radius * 2.0;
        let med_bounds = Bounds::new(
            point(
                origin.x + px(layout.hub_center.x - layout.hub_radius),
                origin.y + px(layout.hub_center.y - layout.hub_radius),
            ),
            gpui_kit::size(px(med_d), px(med_d)),
        );
        let hub_glow_strength = hub_out_charge.max(hub_ret_charge);
        let (hub_glow_bloom, hub_glow_tube) = if hub_ret_charge >= hub_out_charge {
            (neon.return_bloom, neon.return_tube)
        } else {
            (neon.outbound_bloom, neon.outbound_tube)
        };
        let med_shadows = if dark {
            [
                BoxShadow {
                    color: Hsla::black().alpha(0.42),
                    offset: point(px(0.0), px(8.0)),
                    blur_radius: px(22.0),
                    spread_radius: px(1.0),
                    inset: false,
                },
                BoxShadow {
                    color: if hub_glow_strength > 0.05 {
                        hub_glow_bloom.alpha(0.14 + 0.28 * hub_glow_strength)
                    } else {
                        accent.alpha(if hub_hovered { 0.22 } else { 0.08 })
                    },
                    offset: point(px(0.0), px(0.0)),
                    blur_radius: px(16.0 + 10.0 * hub_glow_strength),
                    spread_radius: px(0.0),
                    inset: false,
                },
            ]
        } else {
            [
                BoxShadow {
                    color: c(0x0F172A).alpha(0.11),
                    offset: point(px(0.0), px(8.0)),
                    blur_radius: px(20.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
                BoxShadow {
                    color: if hub_glow_strength > 0.05 {
                        hub_glow_bloom.alpha(0.12 + 0.20 * hub_glow_strength)
                    } else {
                        c(0x0F172A).alpha(0.05)
                    },
                    offset: point(px(0.0), px(2.0)),
                    blur_radius: px(8.0 + 12.0 * hub_glow_strength),
                    spread_radius: px(0.0),
                    inset: false,
                },
            ]
        };
        window.paint_drop_shadows(
            med_bounds,
            Corners::all(px(layout.hub_radius)),
            &med_shadows,
        );

        // Active neon charging ring wrapping the ZenPie medallion during transit
        if hub_glow_strength > 0.04 {
            paint_circle_stroke(
                window,
                origin,
                layout.hub_center,
                layout.hub_radius + 2.4,
                5.0,
                hub_glow_bloom.alpha((if dark { 0.26 } else { 0.18 }) * hub_glow_strength),
                None,
            );
            paint_circle_stroke(
                window,
                origin,
                layout.hub_center,
                layout.hub_radius + 1.4,
                1.6,
                hub_glow_tube.alpha((if dark { 0.85 } else { 0.72 }) * hub_glow_strength),
                None,
            );
        }

        // Medallion body & subtle inner hairline ring
        paint_disc(
            window,
            origin,
            layout.hub_center,
            layout.hub_radius,
            medallion_fill,
            1.1,
            if hub_glow_strength > 0.08 {
                hub_glow_tube.alpha(0.45 * hub_glow_strength)
            } else {
                medallion_rim
            },
        );
        paint_circle_stroke(
            window,
            origin,
            layout.hub_center,
            layout.hub_radius - 3.5,
            0.85,
            ink.alpha(if dark { 0.09 } else { 0.06 }),
            None,
        );

        // Official ZenPie geometric vector emblem centered cleanly in upper dial
        let symbol_h = (layout.hub_radius * 0.64).clamp(23.0, 30.0);
        paint_zenpie_symbol(
            window,
            origin,
            Vec2::new(
                layout.hub_center.x,
                layout.hub_center.y - layout.hub_radius * 0.16,
            ),
            symbol_h,
            dark,
        );

        // Clean minimal brand/status wordmark beneath emblem (zero raw `:3625` port clutter)
        let hub_caption = if !snapshot.gateway_online {
            "离线"
        } else {
            "ZENPIE"
        };
        paint_canvas_label(
            window,
            cx,
            origin,
            Vec2::new(
                layout.hub_center.x,
                layout.hub_center.y + layout.hub_radius * 0.45,
            ),
            hub_caption,
            mono_font.clone(),
            9.5,
            weight(600),
            if !snapshot.gateway_online {
                err_col
            } else if hub_glow_strength > 0.12 {
                hub_glow_tube
            } else {
                muted_ink.alpha(if dark { 0.86 } else { 0.82 })
            },
            TextAlign::Center,
            false,
        );

        // 4d. Ingress & Egress port sockets perched on left & right of the medallion
        // (shown only once real topology nodes are present so standby stays spotless).
        if !is_standby {
            let flashes = socket_flashes_from_flights(flights, now_secs);
            let sockets = [
                (
                    layout.ingress,
                    flashes.ingress_outbound,
                    flashes.ingress_return,
                ),
                (
                    layout.egress,
                    flashes.egress_outbound,
                    flashes.egress_return,
                ),
            ];

            for (socket_pt, out_f, ret_f) in sockets {
                let flash = out_f.max(ret_f);
                let (s_bloom, s_tube) = if ret_f > out_f {
                    (neon.return_bloom, neon.return_tube)
                } else {
                    (neon.outbound_bloom, neon.outbound_tube)
                };
                if flash > 0.05 {
                    paint_disc(
                        window,
                        origin,
                        socket_pt,
                        8.5 + 4.0 * flash,
                        s_bloom.alpha((if dark { 0.34 } else { 0.24 }) * flash),
                        0.0,
                        transparent_black(),
                    );
                }
                paint_disc(
                    window,
                    origin,
                    socket_pt,
                    5.2,
                    medallion_fill,
                    if flash > 0.15 { 1.4 } else { 1.0 },
                    if flash > 0.15 {
                        s_tube.alpha(0.75 * flash)
                    } else {
                        ink.alpha(if dark { 0.26 } else { 0.18 })
                    },
                );
                paint_disc(
                    window,
                    origin,
                    socket_pt,
                    2.4,
                    if flash > 0.20 {
                        s_tube
                    } else {
                        ink.alpha(0.78)
                    },
                    0.0,
                    transparent_black(),
                );
            }
        }

        // -------------------------------------------------- Layer 5: Left Agent & Right Provider Nodes
        let node_surface = if dark { c(0x161B26) } else { c(0xFFFFFF) };

        // Left Arc: Agents
        for (idx, pos) in layout.agents.iter().enumerate() {
            let Some(agent) = snapshot.agents.get(idx) else {
                continue;
            };
            let is_hov = hovered_agent == Some(pos.key.as_str());
            let state = agent_state_from_flights(flights, &pos.key, now_secs);
            let active_int = state.active_intensity;
            let ret_int = state.return_intensity;
            let error_int = state.error_intensity;
            let is_ret_dom = ret_int >= active_int * 0.65 && ret_int > 0.12;
            let (node_bloom, node_tube) = if is_ret_dom {
                (neon.return_bloom, neon.return_tube)
            } else {
                (neon.outbound_bloom, neon.outbound_tube)
            };

            // Expanding outbound launch pulse ring
            if let Some(prog) = state.pulse_progress {
                let pr = 8.5 + 15.0 * prog;
                let pcol = if error_int > active_int {
                    neon.error_tube
                } else {
                    neon.outbound_tube
                };
                paint_circle_stroke(
                    window,
                    origin,
                    pos.center,
                    pr,
                    1.4,
                    pcol.alpha(0.55 * (1.0 - prog)),
                    None,
                );
            }

            // Expanding neon-emerald return delivery completion pulse ring
            if let Some(rprog) = state.return_pulse_progress {
                let pr = 9.0 + 18.0 * rprog;
                paint_circle_stroke(
                    window,
                    origin,
                    pos.center,
                    pr,
                    3.2,
                    neon.return_bloom.alpha(0.24 * (1.0 - rprog)),
                    None,
                );
                paint_circle_stroke(
                    window,
                    origin,
                    pos.center,
                    pr,
                    1.5,
                    neon.return_tube.alpha(0.75 * (1.0 - rprog)),
                    None,
                );
            }

            if active_int > 0.12 {
                // Neon-charged active state: soft bloom + outer precision ring + solid glowing core
                paint_disc(
                    window,
                    origin,
                    pos.center,
                    10.5,
                    node_bloom.alpha((if dark { 0.26 } else { 0.18 }) * active_int),
                    0.0,
                    transparent_black(),
                );
                paint_circle_stroke(
                    window,
                    origin,
                    pos.center,
                    8.4,
                    1.35,
                    node_tube.alpha(0.40 + 0.50 * active_int),
                    None,
                );
                paint_disc(
                    window,
                    origin,
                    pos.center,
                    4.4,
                    node_tube,
                    0.0,
                    transparent_black(),
                );
            } else if error_int > 0.12 {
                // Error state: coral-red precision hollow ring + soft halo
                paint_disc(
                    window,
                    origin,
                    pos.center,
                    8.5,
                    neon.error_bloom.alpha(0.20 * error_int),
                    0.0,
                    transparent_black(),
                );
                paint_disc(
                    window,
                    origin,
                    pos.center,
                    4.0,
                    node_surface,
                    1.7,
                    neon.error_tube,
                );
            } else if is_hov {
                // Hovered state: crisp emphasized ring
                paint_circle_stroke(
                    window,
                    origin,
                    pos.center,
                    8.0,
                    1.0,
                    neon.outbound_tube.alpha(0.50),
                    None,
                );
                paint_disc(window, origin, pos.center, 4.2, node_surface, 1.7, ink);
            } else {
                // Calm resting hollow ring
                let stroke_a = if agent.detected { 0.34 } else { 0.20 };
                paint_disc(
                    window,
                    origin,
                    pos.center,
                    3.6,
                    node_surface,
                    1.25,
                    ink.alpha(stroke_a),
                );
            }

            // Right-aligned Agent label to the left of the node dot
            let label_col = if active_int > 0.2 || is_hov {
                ink
            } else if error_int > 0.2 {
                ink.alpha(0.86)
            } else if agent.detected {
                sub_ink
            } else {
                muted_ink.alpha(0.75)
            };
            let label_weight = if active_int > 0.2 || is_hov {
                weight(600)
            } else {
                weight(400)
            };
            paint_canvas_label(
                window,
                cx,
                origin,
                Vec2::new(pos.center.x - 14.0, pos.center.y),
                agent.label.clone(),
                ui_font.clone(),
                12.5,
                label_weight,
                label_col,
                TextAlign::Right,
                false,
            );
        }

        // Right Arc: Providers / Models + optional latest model sub-label + tabular key ratios
        let show_model_sub = layout.providers.len() <= 4;
        for (idx, pos) in layout.providers.iter().enumerate() {
            let Some(prov) = snapshot.providers.get(idx) else {
                continue;
            };
            let is_hov = hovered_provider == Some(pos.key.as_str());
            let state = provider_state_from_flights(flights, &pos.key, now_secs);
            let active_int = state.active_intensity;
            let ret_int = state.return_intensity;
            let is_ret_dom = ret_int >= active_int * 0.60 && ret_int > 0.12;
            let (node_bloom, node_tube) = if is_ret_dom {
                (neon.return_bloom, neon.return_tube)
            } else {
                (neon.outbound_bloom, neon.outbound_tube)
            };

            if let Some(prog) = state.pulse_progress {
                let pr = 9.0 + 16.0 * prog;
                paint_circle_stroke(
                    window,
                    origin,
                    pos.center,
                    pr,
                    3.0,
                    node_bloom.alpha(0.22 * (1.0 - prog)),
                    None,
                );
                paint_circle_stroke(
                    window,
                    origin,
                    pos.center,
                    pr,
                    1.4,
                    node_tube.alpha(0.68 * (1.0 - prog)),
                    None,
                );
            }

            if active_int > 0.12 {
                paint_disc(
                    window,
                    origin,
                    pos.center,
                    10.5,
                    node_bloom.alpha((if dark { 0.26 } else { 0.18 }) * active_int),
                    0.0,
                    transparent_black(),
                );
                paint_circle_stroke(
                    window,
                    origin,
                    pos.center,
                    8.4,
                    1.35,
                    node_tube.alpha(0.40 + 0.50 * active_int),
                    None,
                );
                paint_disc(
                    window,
                    origin,
                    pos.center,
                    4.4,
                    node_tube,
                    0.0,
                    transparent_black(),
                );
            } else if is_hov {
                paint_circle_stroke(
                    window,
                    origin,
                    pos.center,
                    8.0,
                    1.0,
                    neon.return_tube.alpha(0.50),
                    None,
                );
                paint_disc(window, origin, pos.center, 4.2, node_surface, 1.7, ink);
            } else {
                let stroke_a = if prov.total_keys > 0 { 0.34 } else { 0.20 };
                paint_disc(
                    window,
                    origin,
                    pos.center,
                    3.6,
                    node_surface,
                    1.25,
                    ink.alpha(stroke_a),
                );
            }

            let label_col = if active_int > 0.2 || is_hov {
                ink
            } else if prov.total_keys > 0 || prov.recent_requests > 0 {
                sub_ink
            } else {
                muted_ink.alpha(0.75)
            };
            let label_weight = if active_int > 0.2 || is_hov {
                weight(600)
            } else {
                weight(400)
            };

            let has_model_sub = show_model_sub && prov.latest_model.is_some();
            let title_y = if has_model_sub {
                pos.center.y - 5.5
            } else {
                pos.center.y
            };
            let label_anchor = Vec2::new(pos.center.x + 14.0, title_y);
            let label_w = paint_canvas_label(
                window,
                cx,
                origin,
                label_anchor,
                prov.label.clone(),
                ui_font.clone(),
                12.5,
                label_weight,
                label_col,
                TextAlign::Left,
                false,
            );

            // Real available/total key ratio (`3/4`) in subtle tabular monospace alongside node.
            if prov.total_keys > 0 {
                let ratio_str = format!("{}/{}", prov.healthy_keys, prov.total_keys);
                let ratio_col = if prov.healthy_keys == 0 {
                    err_col.alpha(0.85)
                } else if prov.healthy_keys < prov.total_keys {
                    c(p.warn).alpha(0.88)
                } else if active_int > 0.2 || is_hov {
                    ok_col.alpha(0.90)
                } else {
                    muted_ink.alpha(0.78)
                };
                paint_canvas_label(
                    window,
                    cx,
                    origin,
                    Vec2::new(pos.center.x + 14.0 + f32::from(label_w) + 9.0, title_y),
                    ratio_str,
                    mono_font.clone(),
                    11.0,
                    weight(400),
                    ratio_col,
                    TextAlign::Left,
                    true,
                );
            }

            if has_model_sub && let Some(model_name) = prov.latest_model.as_deref() {
                let model_col = if active_int > 0.25 {
                    node_tube.alpha(0.92)
                } else if is_hov {
                    sub_ink
                } else {
                    muted_ink.alpha(0.78)
                };
                paint_canvas_label(
                    window,
                    cx,
                    origin,
                    Vec2::new(pos.center.x + 14.0, pos.center.y + 8.5),
                    model_name.to_string(),
                    mono_font.clone(),
                    10.0,
                    weight(400),
                    model_col,
                    TextAlign::Left,
                    false,
                );
            }
        }
    }

    /// Top-left integrated Telemetry HUD (`tok/s` + 24-bar precision tick meter + TTFT + Keys).
    fn render_top_left_hud(&self, cx: &App) -> Div {
        let p = &self.palette;
        let tel = &self.snapshot.telemetry;
        let mono_family = cx.theme().mono_font_family.clone();
        let tnum = FontFeatures(std::sync::Arc::new(vec![("tnum".to_string(), 1)]));

        let tps_display = if tel.tok_per_sec >= 100.0 {
            format!("{:.0}", tel.tok_per_sec)
        } else if tel.tok_per_sec >= 1.0 {
            format!("{:.0}", tel.tok_per_sec.round())
        } else {
            "0".into()
        };

        let mut meter = div().flex().items_end().gap(px(2.5)).h(px(11.));
        for idx in 0..METER_TICK_COUNT {
            let is_tip = tel.lit_ticks > 0 && idx + 1 == tel.lit_ticks;
            let is_lit = idx < tel.lit_ticks;
            let tick_h = if is_tip {
                px(10.5)
            } else if idx % 6 == 0 {
                px(8.5)
            } else {
                px(6.5)
            };
            let tick_color = if is_tip {
                c(p.ok)
            } else if is_lit {
                c(p.text_primary).alpha(if p.is_dark() { 0.85 } else { 0.78 })
            } else {
                c(p.text_primary).alpha(if p.is_dark() { 0.14 } else { 0.12 })
            };
            meter = meter.child(div().w(px(1.5)).h(tick_h).rounded(px(0.75)).bg(tick_color));
        }

        let latency_label = if tel.is_ttft {
            "首字延迟"
        } else {
            "平均延迟"
        };
        let latency_val = tel
            .ttft_ms
            .map(format_duration_ms_hud)
            .unwrap_or_else(|| "—".into());
        let keys_val = format!("{} / {}", tel.healthy_keys, tel.total_keys);

        div()
            .absolute()
            .top(px(16.))
            .left(px(20.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap(px(6.))
                            .child(
                                div()
                                    .font_family(mono_family.clone())
                                    .font_features(tnum.clone())
                                    .text_size(scaled_rem(32.))
                                    .font_weight(weight(600))
                                    .line_height(scaled_rem(34.))
                                    .text_color(c(p.text_primary))
                                    .child(tps_display),
                            )
                            .child(
                                div()
                                    .font_family(mono_family.clone())
                                    .text_size(scaled_rem(12.))
                                    .font_weight(weight(400))
                                    .text_color(c(p.text_tertiary()))
                                    .child("tok/s"),
                            ),
                    )
                    .child(meter),
            )
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(20.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(scaled_rem(11.))
                                    .text_color(c(p.text_tertiary()))
                                    .child(latency_label),
                            )
                            .child(
                                div()
                                    .font_family(mono_family.clone())
                                    .font_features(tnum.clone())
                                    .text_size(scaled_rem(13.))
                                    .font_weight(weight(500))
                                    .text_color(c(p.text_primary))
                                    .child(latency_val),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(scaled_rem(11.))
                                    .text_color(c(p.text_tertiary()))
                                    .child("可用密钥"),
                            )
                            .child(
                                div()
                                    .font_family(mono_family)
                                    .font_features(tnum)
                                    .text_size(scaled_rem(13.))
                                    .font_weight(weight(500))
                                    .text_color(c(p.text_primary))
                                    .child(keys_val),
                            ),
                    ),
            )
    }

    /// Top-right quiet status / hover telemetry badge.
    fn render_top_right_badge(&self, active_motion: bool, now_secs: f64, cx: &App) -> Div {
        let p = &self.palette;
        let neon = NeonPalette::for_theme(*p);
        let mono_family = cx.theme().mono_font_family.clone();

        let (dot_color, label) = match &self.hovered {
            Some(HoverTarget::Agent(key)) => {
                let info = self
                    .snapshot
                    .agents
                    .iter()
                    .find(|a| &a.key == key)
                    .map(|a| format!("{} · 近 {} 次请求", a.label, a.recent_requests))
                    .unwrap_or_else(|| key.clone());
                (neon.outbound_tube, info)
            }
            Some(HoverTarget::Provider(key)) => {
                let info = self
                    .snapshot
                    .providers
                    .iter()
                    .find(|pr| &pr.key == key)
                    .map(|pr| match (&pr.latest_model, pr.total_keys) {
                        (Some(m), total) if total > 0 => {
                            format!("{} · {} · {}/{} 密钥", pr.label, m, pr.healthy_keys, total)
                        }
                        (Some(m), _) => format!("{} · {}", pr.label, m),
                        (None, total) if total > 0 => {
                            format!("{} · {}/{} 可用密钥", pr.label, pr.healthy_keys, total)
                        }
                        (None, _) => format!("{} · 路由节点", pr.label),
                    })
                    .unwrap_or_else(|| key.clone());
                (neon.return_tube, info)
            }
            Some(HoverTarget::Hub) => (
                if self.snapshot.gateway_online {
                    neon.return_tube
                } else {
                    c(p.error)
                },
                if self.snapshot.gateway_online {
                    "ZenPie 路由中枢 · 在线".into()
                } else {
                    "ZenPie 路由中枢 · 离线".into()
                },
            ),
            None => {
                if !self.snapshot.gateway_online {
                    (c(p.error), "网关离线".into())
                } else if active_motion {
                    let flights = self.engine.flights();
                    let out_flight = flights.iter().rev().find(|f| f.is_outbound(now_secs));
                    let ret_flight = flights.iter().rev().find(|f| f.is_returning(now_secs));
                    match (out_flight, ret_flight) {
                        (Some(_), Some(_)) => (neon.return_tube, "双向实时流转中".into()),
                        (None, Some(rf)) if !rf.model_label.is_empty() => {
                            (neon.return_tube, format!("响应回传 ← {}", rf.model_label))
                        }
                        (None, Some(_)) => (neon.return_tube, "响应回传中".into()),
                        (Some(of), None) if !of.model_label.is_empty() => {
                            (neon.outbound_tube, format!("请求发出 → {}", of.model_label))
                        }
                        (Some(_), None) => (neon.outbound_tube, "请求发出中".into()),
                        (None, None) => (neon.return_tube, "实时流转中".into()),
                    }
                } else if self.snapshot.telemetry.requests_last_min > 0 {
                    (
                        c(p.ok),
                        format!("{} req/min", self.snapshot.telemetry.requests_last_min),
                    )
                } else {
                    (c(p.text_tertiary()), "实时拓扑 · 待命".into())
                }
            }
        };

        div()
            .absolute()
            .top(px(14.))
            .right(px(16.))
            .px(px(10.))
            .py(px(4.))
            .rounded_full()
            .bg(c(p.canvas).alpha(if p.is_dark() { 0.65 } else { 0.78 }))
            .border_1()
            .border_color(c(p.outline_variant()).alpha(0.75))
            .flex()
            .items_center()
            .gap(px(6.))
            .child(div().size(px(6.)).rounded_full().bg(dot_color))
            .child(
                div()
                    .font_family(mono_family)
                    .text_size(scaled_rem(11.))
                    .text_color(c(p.text_secondary))
                    .whitespace_nowrap()
                    .child(label),
            )
    }

    /// Bottom-left subtle fading live mini-ticker of the latest 3–4 real requests.
    fn render_bottom_left_ticker(&self, cx: &mut Context<Self>) -> Div {
        let p = &self.palette;
        let mono_family = cx.theme().mono_font_family.clone();
        let tnum = FontFeatures(std::sync::Arc::new(vec![("tnum".to_string(), 1)]));

        let mut stack = div()
            .absolute()
            .bottom(px(12.))
            .left(px(20.))
            .flex()
            .flex_col()
            .gap(px(3.));

        if self.snapshot.ticker.is_empty() {
            if self.snapshot.is_standby() {
                return stack;
            }
            return stack.child(
                div()
                    .font_family(mono_family)
                    .text_size(scaled_rem(11.))
                    .text_color(c(p.text_tertiary()).alpha(0.68))
                    .child("等待实时请求流入…"),
            );
        }

        let fade_alphas = [0.96_f32, 0.66, 0.42, 0.24];
        for (idx, item) in self.snapshot.ticker.iter().take(4).enumerate() {
            let row_alpha = fade_alphas.get(idx).copied().unwrap_or(0.22);
            let req_id = item.request_id.clone();
            let target_color = if item.is_error { c(p.error) } else { c(p.ok) };

            stack = stack.child(
                div()
                    .id(SharedString::from(format!("flow-ticker-row-{idx}")))
                    .opacity(row_alpha)
                    .cursor_pointer()
                    .rounded(px(4.))
                    .px(px(4.))
                    .mx(px(-4.))
                    .hover(|d| d.opacity(1.0))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .font_family(mono_family.clone())
                    .font_features(tnum.clone())
                    .text_size(scaled_rem(11.))
                    .line_height(scaled_rem(15.))
                    .child(
                        div()
                            .w(px(54.))
                            .flex_none()
                            .text_color(c(p.text_tertiary()))
                            .child(item.time_hms.clone()),
                    )
                    .child(
                        div()
                            .w(px(70.))
                            .flex_none()
                            .font_weight(weight(if idx == 0 { 600 } else { 400 }))
                            .text_color(c(p.text_primary))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(item.agent_label.clone()),
                    )
                    .child(
                        div()
                            .w(px(86.))
                            .flex_none()
                            .text_color(target_color)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(item.target_label.clone()),
                    )
                    .child(
                        div()
                            .w(px(40.))
                            .flex_none()
                            .text_right()
                            .text_color(c(p.text_secondary))
                            .child(item.latency_label.clone()),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(shell) = this.shell.upgrade() {
                            let id = req_id.clone();
                            shell.update(cx, |shell, cx| {
                                shell.select_trace(Some(id), cx);
                            });
                        }
                    })),
            );
        }

        stack
    }
}

impl Render for FlowCanvasView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now_secs = self.epoch.elapsed().as_secs_f64();
        self.engine.advance(now_secs);
        let active_motion = self.engine.has_active_motion(now_secs);
        self.schedule_animation_if_needed(active_motion, window, cx);

        let p = self.palette;
        let dark = p.is_dark();
        let snapshot = self.snapshot.clone();
        let flights = self.engine.flights().to_vec();
        let ripples = self.engine.ripples().to_vec();
        let bezel_angle = self.engine.bezel_angle_deg();
        let hovered = self.hovered.clone();
        let last_bounds = self.last_bounds.clone();
        let ui_font = cx.theme().font_family.clone();
        let mono_font = cx.theme().mono_font_family.clone();

        // Warm porcelain drafting surface (light) or deep refined obsidian (dark).
        let surface_bg = if dark {
            c(0x131721).opacity(if p.is_translucent() { 0.80 } else { 1.0 })
        } else {
            c(0xFAFBFD).opacity(if p.is_translucent() { 0.86 } else { 1.0 })
        };

        let vector_canvas = canvas(
            move |bounds, _window, _cx| {
                last_bounds.set(bounds);
                let agent_keys: Vec<String> =
                    snapshot.agents.iter().map(|a| a.key.clone()).collect();
                let provider_keys: Vec<String> =
                    snapshot.providers.iter().map(|pr| pr.key.clone()).collect();
                let layout = FlowLayout::compute(
                    f32::from(bounds.size.width),
                    f32::from(bounds.size.height),
                    &agent_keys,
                    &provider_keys,
                );
                (snapshot, layout)
            },
            move |bounds, (snapshot, layout), window, cx| {
                FlowCanvasView::paint_scene(
                    bounds,
                    p,
                    &snapshot,
                    &layout,
                    &flights,
                    &ripples,
                    bezel_angle,
                    now_secs,
                    hovered.as_ref(),
                    ui_font,
                    mono_font,
                    window,
                    cx,
                );
            },
        )
        .size_full();

        let hide_ticker_narrow = f32::from(self.last_bounds.get().size.width) > 0.0
            && f32::from(self.last_bounds.get().size.width) < 700.0;

        div()
            .id("live-flow-canvas-hero")
            .relative()
            .w_full()
            .h(px(CANVAS_HEIGHT_PX))
            .flex_none()
            .rounded(px(14.))
            .overflow_hidden()
            .bg(surface_bg)
            .border_1()
            .border_color(c(p.outline_variant()).opacity(if dark { 0.85 } else { 0.95 }))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                let b = this.last_bounds.get();
                let w = f32::from(b.size.width);
                let h = f32::from(b.size.height);
                if w <= 1.0 || h <= 1.0 {
                    return;
                }
                let local = Vec2::new(
                    f32::from(ev.position.x - b.origin.x),
                    f32::from(ev.position.y - b.origin.y),
                );
                let agent_keys: Vec<String> =
                    this.snapshot.agents.iter().map(|a| a.key.clone()).collect();
                let provider_keys: Vec<String> = this
                    .snapshot
                    .providers
                    .iter()
                    .map(|pr| pr.key.clone())
                    .collect();
                let layout = FlowLayout::compute(w, h, &agent_keys, &provider_keys);
                let next = layout.hit_test(local);
                if this.hovered != next {
                    this.hovered = next;
                    cx.notify();
                }
            }))
            .on_hover(cx.listener(|this, is_hovered: &bool, _, cx| {
                if !*is_hovered && this.hovered.is_some() {
                    this.hovered = None;
                    cx.notify();
                }
            }))
            .child(vector_canvas)
            .child(self.render_top_left_hud(cx))
            .child(self.render_top_right_badge(active_motion, now_secs, cx))
            .when(!hide_ticker_narrow, |d| {
                d.child(self.render_bottom_left_ticker(cx))
            })
    }
}

// ------------------------------------------------------------------ ShellView Integration Hook

impl ShellView {
    /// Mount and synchronize the real-time `Agent <-> ZenPie <-> Model` neon-charging flow
    /// visualization for `PageId::Requests`.
    #[inline(never)]
    pub(super) fn live_flow_canvas(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = *self.palette();
        let reduce_motion = self.reduce_motion();
        let (_, gw_status) = self.gateway_endpoint_and_status();
        let gw_online = !matches!(gw_status, crate::pages::Status::Error);
        let shell_weak = cx.entity().downgrade();

        let view = {
            let mut slot = self.flow_canvas_view.borrow_mut();
            if let Some(existing) = slot.as_ref() {
                existing.clone()
            } else {
                let created =
                    cx.new(|_| FlowCanvasView::new(shell_weak, p, reduce_motion, live, gw_online));
                *slot = Some(created.clone());
                created
            }
        };

        view.update(cx, |v, cx| {
            if v.sync(p, reduce_motion, live, gw_online) {
                cx.notify();
            }
        });

        view.into_any_element()
    }
}

// ------------------------------------------------------------------ Unit Tests

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_sync::{AgentPrivateState, AgentRulesSupport, AgentSyncPolicy};
    use zenpie_api::{PoolKeyStatus, Status as GatewayStatus};

    #[allow(clippy::too_many_arguments)]
    fn sample_trace(
        id: &str,
        started_at_ms: u64,
        agent: &str,
        provider: &str,
        status: u16,
        total_ms: u64,
        ttft_ms: Option<u64>,
        output_tokens: Option<u64>,
    ) -> TraceRow {
        TraceRow {
            request_id: id.into(),
            started_at_ms,
            kind: "inference".into(),
            agent: agent.into(),
            target: "claude-sonnet-4".into(),
            provider: provider.into(),
            status,
            total_ms,
            ttft_ms,
            output_tokens,
            ..TraceRow::default()
        }
    }

    #[core::prelude::v1::test]
    fn cubic_bezier_endpoints_tangents_and_sampling() {
        let agent = Vec2::new(220.0, 96.0);
        let ingress = Vec2::new(480.0, 156.0);
        let curve = CubicBezier::agent_to_hub(agent, ingress);

        let p0 = curve.point_at(0.0);
        let p1 = curve.point_at(1.0);
        assert!((p0.x - agent.x).abs() < 1e-4 && (p0.y - agent.y).abs() < 1e-4);
        assert!((p1.x - ingress.x).abs() < 1e-4 && (p1.y - ingress.y).abs() < 1e-4);

        // Clamping out-of-range parameters safely snaps to endpoints.
        assert_eq!(curve.point_at(-0.5), p0);
        assert_eq!(curve.point_at(1.5), p1);

        // Midpoint lies smoothly between agent and ingress.
        let mid = curve.point_at(0.5);
        assert!(mid.x > agent.x && mid.x < ingress.x);
        assert!(mid.y > agent.y && mid.y < ingress.y);

        // Tangent points strictly rightward (+x) along ingress flow.
        let tan = curve.tangent_at(0.5);
        assert!(tan.x > 0.0);

        // Egress curve connects right socket to provider symmetrically.
        let egress = Vec2::new(560.0, 156.0);
        let provider = Vec2::new(780.0, 210.0);
        let out_curve = CubicBezier::hub_to_provider(egress, provider);
        assert!((out_curve.point_at(0.0).x - egress.x).abs() < 1e-4);
        assert!((out_curve.point_at(1.0).x - provider.x).abs() < 1e-4);
        assert!(out_curve.tangent_at(0.5).x > 0.0);

        // Range sampling returns expected length and monotonic x progression.
        let samples = curve.sample_range(0.2, 0.8, 10);
        assert_eq!(samples.len(), 11);
        for pair in samples.windows(2) {
            assert!(pair[1].x >= pair[0].x);
        }
    }

    #[core::prelude::v1::test]
    fn tilted_ellipse_points_maintain_radius_and_symmetry() {
        let ellipse = TiltedEllipse {
            center: Vec2::new(500.0, 160.0),
            rx: 200.0,
            ry: 90.0,
            tilt_rad: -0.12,
        };
        let a = ellipse.point_at(0.0);
        let b = ellipse.point_at(PI);
        // Antipodal points average back to center.
        assert!(((a.x + b.x) * 0.5 - ellipse.center.x).abs() < 1e-3);
        assert!(((a.y + b.y) * 0.5 - ellipse.center.y).abs() < 1e-3);
        // Major-axis vertex distance equals `rx`.
        assert!((a.dist(ellipse.center) - ellipse.rx).abs() < 1e-3);
    }

    #[core::prelude::v1::test]
    fn orbital_layout_respects_bounds_and_hit_testing_across_viewports() {
        let agents: Vec<String> = ["claude", "codex", "opencode", "pi", "zed"]
            .into_iter()
            .map(String::from)
            .collect();
        let providers: Vec<String> = ["anthropic", "openai", "zenmux", "deepseek"]
            .into_iter()
            .map(String::from)
            .collect();

        for (w, h) in [(480.0_f32, 280.0_f32), (920.0, 312.0), (1440.0, 340.0)] {
            let layout = FlowLayout::compute(w, h, &agents, &providers);
            assert_eq!(layout.agents.len(), agents.len());
            assert_eq!(layout.providers.len(), providers.len());

            // Ingress left of hub, egress right of hub.
            assert!(layout.ingress.x < layout.hub_center.x);
            assert!(layout.egress.x > layout.hub_center.x);

            // All agents strictly left of ingress and ordered top-to-bottom within bounds.
            for pair in layout.agents.windows(2) {
                assert!(pair[0].center.y < pair[1].center.y);
            }
            for a in &layout.agents {
                assert!(a.center.x > 0.0 && a.center.x < layout.ingress.x);
                assert!(a.center.y > 0.0 && a.center.y < h);
                assert_eq!(
                    layout.hit_test(a.center),
                    Some(HoverTarget::Agent(a.key.clone()))
                );
            }

            // All providers strictly right of egress and ordered top-to-bottom within bounds.
            for pair in layout.providers.windows(2) {
                assert!(pair[0].center.y < pair[1].center.y);
            }
            for pr in &layout.providers {
                assert!(pr.center.x > layout.egress.x && pr.center.x < w);
                assert!(pr.center.y > 0.0 && pr.center.y < h);
                assert_eq!(
                    layout.hit_test(pr.center),
                    Some(HoverTarget::Provider(pr.key.clone()))
                );
            }

            // Hub hit test works at hub center.
            assert_eq!(layout.hit_test(layout.hub_center), Some(HoverTarget::Hub));

            // On desktop widths >= 860px, left-arc nodes sit clear of top-left HUD (`x > 220`).
            if w >= 860.0 {
                for a in &layout.agents {
                    assert!(
                        a.center.x > 220.0,
                        "agent {} at x={} should clear top-left HUD at width={}",
                        a.key,
                        a.center.x,
                        w
                    );
                }
            }
        }
    }

    #[core::prelude::v1::test]
    fn telemetry_computes_real_tps_ttft_latency_and_key_ratios() {
        let now_ms = 1_760_000_100_000u64;
        let traces = vec![
            // Recent inference: 300 output tokens in (2400 - 400 = 2000ms) => 150 tok/s
            sample_trace(
                "r1",
                now_ms - 5_000,
                "opencode",
                "zenmux",
                200,
                2_400,
                Some(400),
                Some(300),
            ),
            // Recent inference: 150 output tokens in (1100 - 100 = 1000ms) => 150 tok/s
            sample_trace(
                "r2",
                now_ms - 20_000,
                "claude",
                "anthropic",
                200,
                1_100,
                Some(100),
                Some(150),
            ),
            // Old inference outside 90s live window: must NOT inflate live tok/s
            sample_trace(
                "r3",
                now_ms - 600_000,
                "codex",
                "openai",
                200,
                500,
                Some(50),
                Some(9_000),
            ),
        ];

        let pools = vec![
            PoolStatus {
                plugin: "provider-zenmux".into(),
                pool: "zenmux".into(),
                strategy: "round_robin".into(),
                keys: vec![
                    PoolKeyStatus {
                        health: "healthy".into(),
                        ..Default::default()
                    },
                    PoolKeyStatus {
                        health: "healthy".into(),
                        ..Default::default()
                    },
                    PoolKeyStatus {
                        health: "cooldown".into(),
                        ..Default::default()
                    },
                ],
            },
            PoolStatus {
                plugin: "provider-std".into(),
                pool: "openai".into(),
                strategy: "round_robin".into(),
                keys: vec![PoolKeyStatus {
                    health: "healthy".into(),
                    ..Default::default()
                }],
            },
        ];

        let tel = compute_telemetry(&traces, None, &pools, now_ms);
        assert!((tel.tok_per_sec - 150.0).abs() < 1e-4);
        assert!(tel.meter_ratio > 0.7 && tel.meter_ratio < 0.95);
        assert!(tel.lit_ticks >= 16 && tel.lit_ticks <= METER_TICK_COUNT);
        assert_eq!(tel.ttft_ms, Some(100)); // median of [50, 100, 400]
        assert!(tel.is_ttft);
        assert_eq!(tel.healthy_keys, 3);
        assert_eq!(tel.total_keys, 4);
        assert_eq!(tel.requests_last_min, 2);

        // When traces are stale (> 90s old), live throughput settles cleanly to 0.0 tok/s.
        let idle_tel = compute_telemetry(&traces, None, &pools, now_ms + 300_000);
        assert_eq!(idle_tel.tok_per_sec, 0.0);
        assert_eq!(idle_tel.lit_ticks, 0);
        assert_eq!(idle_tel.requests_last_min, 0);

        // Overview key counts take precedence when populated.
        let ov = LiveOverview {
            status: GatewayStatus {
                version: "0.4.3".into(),
                inference_addr: "127.0.0.1:3625".into(),
                admin_addr: "127.0.0.1:3626".into(),
                uptime_secs: 120,
                safe_mode: false,
                revision: 1,
                mcp_enabled: true,
                skills_enabled: true,
                ..Default::default()
            },
            active_plugins: 4,
            total_plugins: 4,
            agent_count: 3,
            pool_count: 2,
            key_count: 16,
            healthy_keys: 14,
        };
        let tel_with_ov = compute_telemetry(&traces, Some(&ov), &pools, now_ms);
        assert_eq!(tel_with_ov.healthy_keys, 14);
        assert_eq!(tel_with_ov.total_keys, 16);
    }

    #[core::prelude::v1::test]
    fn snapshot_shows_only_observed_trace_nodes_and_clean_standby_when_idle() {
        let now_ms = 1_760_000_100_000u64;

        // Adapter suffix stripping & canonicalization.
        assert_eq!(canonical_agent_key("OpenCode Adapter"), "opencode");
        assert_eq!(friendly_agent_label("OpenCode Adapter"), "OpenCode");
        assert_eq!(canonical_agent_key("Claude Code adapter"), "claude");
        assert_eq!(friendly_agent_label("Claude Code adapter"), "Claude Code");
        assert_eq!(canonical_agent_key("My Custom Adapter"), "my custom");
        assert_eq!(friendly_agent_label("My Custom Adapter"), "My Custom");

        // Standby layout with zero nodes keeps hub hit-testing intact.
        let standby_layout = FlowLayout::compute(920.0, 312.0, &[], &[]);
        assert!(standby_layout.agents.is_empty());
        assert!(standby_layout.providers.is_empty());
        assert_eq!(
            standby_layout.hit_test(standby_layout.hub_center),
            Some(HoverTarget::Hub)
        );

        let agent_rows = vec![
            LiveAgentRow {
                plugin_id: "agent-opencode".into(),
                name: "OpenCode Adapter".into(),
                version: "0.9".into(),
                active: true,
                detected: true,
                binary_path: None,
                last_snapshot: None,
                rules_support: AgentRulesSupport::default(),
                private_state: AgentPrivateState::default(),
                policy: AgentSyncPolicy::default(),
            },
            LiveAgentRow {
                plugin_id: "agent-zed".into(),
                name: "Zed Adapter".into(),
                version: "1.0".into(),
                active: true,
                detected: true,
                binary_path: None,
                last_snapshot: None,
                rules_support: AgentRulesSupport::default(),
                private_state: AgentPrivateState::default(),
                policy: AgentSyncPolicy::default(),
            },
            LiveAgentRow {
                plugin_id: "agent-claude".into(),
                name: "Claude Code Adapter".into(),
                version: "1.0".into(),
                active: true,
                detected: true,
                binary_path: None,
                last_snapshot: None,
                rules_support: AgentRulesSupport::default(),
                private_state: AgentPrivateState::default(),
                policy: AgentSyncPolicy::default(),
            },
        ];
        let pools = vec![
            PoolStatus {
                plugin: "provider-zenmux".into(),
                pool: "zenmux-builder".into(),
                strategy: "round_robin".into(),
                keys: vec![
                    PoolKeyStatus {
                        health: "healthy".into(),
                        ..Default::default()
                    },
                    PoolKeyStatus {
                        health: "healthy".into(),
                        ..Default::default()
                    },
                    PoolKeyStatus {
                        health: "invalid".into(),
                        ..Default::default()
                    },
                ],
            },
            PoolStatus {
                plugin: "provider-std".into(),
                pool: "openai".into(),
                strategy: "round_robin".into(),
                keys: vec![PoolKeyStatus {
                    health: "healthy".into(),
                    ..Default::default()
                }],
            },
        ];
        let provider_descs = vec![
            ProviderDescriptorInfo {
                plugin_id: "provider-std".into(),
                provider_id: "deepseek".into(),
                name: "DeepSeek".into(),
                ..Default::default()
            },
            ProviderDescriptorInfo {
                plugin_id: "provider-std".into(),
                provider_id: "openai".into(),
                name: "OpenAI".into(),
                ..Default::default()
            },
        ];

        // 1. Empty traces -> ZERO agents & ZERO providers (standby), even when agents, providers,
        // and keypools are all populated!
        let empty_bare = build_snapshot_from_parts(FlowSnapshotInput {
            traces: &[],
            agent_rows: &[],
            providers: &[],
            keypools: &[],
            overview: None,
            gateway_online: true,
            now_ms,
        });
        assert!(empty_bare.is_standby());
        assert!(empty_bare.agents.is_empty());
        assert!(empty_bare.providers.is_empty());
        assert_eq!(empty_bare.telemetry.tok_per_sec, 0.0);
        assert!(empty_bare.ticker.is_empty());

        let idle_populated = build_snapshot_from_parts(FlowSnapshotInput {
            traces: &[],
            agent_rows: &agent_rows,
            providers: &provider_descs,
            keypools: &pools,
            overview: None,
            gateway_online: true,
            now_ms,
        });
        assert!(idle_populated.is_standby());
        assert!(
            idle_populated.agents.is_empty(),
            "idle installed agents like OpenCode Adapter must not appear before real traces"
        );
        assert!(
            idle_populated.providers.is_empty(),
            "idle configured/unconfigured providers must not appear before real traces"
        );
        // Keypool totals still surface in top-left Telemetry HUD.
        assert_eq!(idle_populated.telemetry.healthy_keys, 3);
        assert_eq!(idle_populated.telemetry.total_keys, 4);

        // 2. Real traces arrive -> ONLY observed agents and providers appear, with clean labels & key counts.
        let mut mcp_trace = sample_trace(
            "mcp_1",
            now_ms - 1_000,
            "OpenCode Adapter",
            "MCP",
            200,
            18,
            None,
            None,
        );
        mcp_trace.kind = "mcp".into();
        mcp_trace.target = "context7".into();

        let traces = vec![
            mcp_trace,
            sample_trace(
                "inf_1",
                now_ms - 3_000,
                "claude",
                "zenmux-builder",
                200,
                920,
                Some(120),
                Some(88),
            ),
        ];

        let snap = build_snapshot_from_parts(FlowSnapshotInput {
            traces: &traces,
            agent_rows: &agent_rows,
            providers: &provider_descs,
            keypools: &pools,
            overview: None,
            gateway_online: true,
            now_ms,
        });
        assert!(!snap.is_standby());
        let agent_labels: Vec<(&str, &str)> = snap
            .agents
            .iter()
            .map(|a| (a.key.as_str(), a.label.as_str()))
            .collect();
        assert_eq!(
            agent_labels,
            vec![("claude", "Claude Code"), ("opencode", "OpenCode")],
            "only observed agents appear, Zed stays hidden, and Adapter suffix is stripped"
        );
        assert!(snap.agents.iter().all(|a| a.recent_requests > 0));

        let prov_keys: Vec<&str> = snap.providers.iter().map(|p| p.key.as_str()).collect();
        assert_eq!(
            prov_keys,
            vec!["mcp", "zenmux"],
            "only observed providers appear; idle openai & deepseek stay hidden"
        );
        let zenmux = snap
            .providers
            .iter()
            .find(|p| p.key == "zenmux")
            .expect("zenmux provider");
        assert_eq!(zenmux.healthy_keys, 2);
        assert_eq!(zenmux.total_keys, 3);
        assert_eq!(zenmux.recent_requests, 1);
        assert_eq!(zenmux.latest_model.as_deref(), Some("claude-sonnet-4"));
        assert_eq!(
            short_model_label("anthropic/claude-sonnet-4").as_deref(),
            Some("claude-sonnet-4")
        );
        assert_eq!(short_model_label("   "), None);

        assert_eq!(snap.ticker.len(), 2);
        assert_eq!(snap.ticker[0].agent_label, "OpenCode");
        assert_eq!(snap.ticker[0].target_label, "context7");
        assert_eq!(format_duration_ms_compact(29), "29ms");
        assert_eq!(format_duration_ms_hud(29), "29 ms");
        assert_eq!(format_duration_ms_hud(1_450), "1.45 s");
    }

    #[core::prelude::v1::test]
    fn flow_engine_lifecycle_covers_bidirectional_neon_round_trip_and_zero_idle_motion() {
        let now_ms = 1_760_000_100_000u64;
        let mut engine = FlowEngine::new();

        // First sync with an OLD trace (10 minutes ago): seeds seen set, spawns ZERO fake flights,
        // and keeps idle bezel completely still (0% idle CPU).
        let old = sample_trace(
            "old_req",
            now_ms - 600_000,
            "claude",
            "anthropic",
            200,
            800,
            Some(90),
            Some(120),
        );
        engine.ingest_traces(std::slice::from_ref(&old), 0.0, now_ms);
        engine.advance(0.0);
        engine.advance(0.5);
        assert!(!engine.has_active_motion(0.5));
        assert!(engine.flights().is_empty());
        assert_eq!(engine.bezel_angle_deg(), 0.0);

        // Brand-new successful request arrives at t = 1.0s!
        let live_ok = sample_trace(
            "live_1",
            now_ms + 1_000,
            "opencode",
            "zenmux",
            200,
            1_100,
            Some(42),
            Some(140),
        );
        engine.ingest_traces(&[live_ok.clone(), old.clone()], 1.0, now_ms + 1_000);
        engine.advance(1.0);
        assert!(engine.has_active_motion(1.0));
        assert_eq!(engine.flights().len(), 1);

        // Phase 1 (t = 1.40s, age = 0.40s): Outbound Agent -> Hub charge sweeps forward `0 -> 1`.
        engine.advance(1.40);
        let f = &engine.flights()[0];
        let p1_early = f.phase1_t(1.25).expect("early phase1");
        let p1_mid = f.phase1_t(1.40).expect("mid phase1");
        assert!(p1_mid > p1_early);
        assert!(f.phase2_t(1.40).is_none());
        assert!(f.phase3_return_t(1.40).is_none());
        assert!(f.phase4_return_t(1.40).is_none());
        assert!(f.is_outbound(1.40) && !f.is_returning(1.40));
        assert!(engine.agent_state("opencode", 1.40).active_intensity > 0.5);
        assert!(engine.ripples().is_empty());
        assert!(engine.bezel_angle_deg() > 0.0);

        // Phase 2 (t = 2.15s, age = 1.15s): Outbound Hub ripple emitted, Hub -> Provider charging!
        engine.advance(2.15);
        assert_eq!(engine.ripples().len(), 1);
        assert_eq!(engine.ripples()[0].kind, RippleKind::Outbound);
        let f = &engine.flights()[0];
        assert!(f.phase1_t(2.15).is_none());
        assert!(f.phase2_t(2.15).is_some());
        assert!(engine.provider_state("zenmux", 2.15).active_intensity > 0.5);
        let (in_flash, out_flash) = engine.socket_flashes(2.15);
        assert!(in_flash > 0.0 && out_flash > 0.0);
        let (hub_out, _) = hub_charge_from_flights(engine.flights(), 2.15);
        assert!(hub_out > 0.0);

        // Provider dwell (t = 2.80s, age = 1.80s): Model processing peak before return launches.
        engine.advance(2.80);
        assert!(engine.flights()[0].provider_dwell_t(2.80).is_some());

        // Phase 3 Return (t = 3.35s, age = 2.35s): Provider -> Hub response sweeps BACKWARD `1 -> 0`!
        engine.advance(3.35);
        let f = &engine.flights()[0];
        let p3_early = f.phase3_return_t(3.15).expect("early phase3 return");
        let p3_late = f.phase3_return_t(3.55).expect("late phase3 return");
        assert!(
            p3_early > p3_late,
            "Phase 3 return must sweep backward from Provider (1.0) to Hub (0.0)"
        );
        assert!(f.is_returning(3.35) && !f.is_outbound(3.35));
        assert!(engine.provider_state("zenmux", 3.35).return_intensity > 0.7);

        // Phase 4 Return (t = 4.15s, age = 3.15s): Return Hub ripple emitted, Hub -> Agent sweeps BACKWARD!
        engine.advance(4.15);
        assert!(
            engine
                .ripples()
                .iter()
                .any(|r| r.kind == RippleKind::Return),
            "Return transit through Hub must emit a distinct Return ripple"
        );
        let f = &engine.flights()[0];
        let p4_early = f.phase4_return_t(3.95).expect("early phase4 return");
        let p4_late = f.phase4_return_t(4.35).expect("late phase4 return");
        assert!(
            p4_early > p4_late,
            "Phase 4 return must sweep backward from Hub (1.0) to Agent (0.0)"
        );
        let (_, hub_ret) = hub_charge_from_flights(engine.flights(), 4.15);
        assert!(hub_ret > 0.0);
        let flashes = socket_flashes_from_flights(engine.flights(), 4.15);
        assert!(flashes.ingress_return > 0.0);
        assert!(engine.agent_state("opencode", 4.15).return_intensity > 0.5);

        // Agent Return Delivery Pulse (t = 4.70s, age = 3.70s): completion ring ignites at Agent!
        engine.advance(4.70);
        assert!(
            engine
                .agent_state("opencode", 4.70)
                .return_pulse_progress
                .is_some(),
            "Return arrival at Agent must ignite completion delivery ring"
        );

        // Error request arrives at t = 5.0s: sends outbound error surge AND bounces back to Agent.
        let live_err = sample_trace(
            "live_err",
            now_ms + 5_000,
            "codex",
            "openai",
            429,
            120,
            None,
            None,
        );
        engine.ingest_traces(&[live_err, live_ok, old], 5.0, now_ms + 5_000);
        engine.advance(5.35);
        let err_flight = engine
            .flights()
            .iter()
            .find(|f| f.request_id == "live_err")
            .expect("error flight");
        assert!(err_flight.error_pulse_t(5.35).is_some());
        engine.advance(6.15);
        assert!(
            engine.ripples().iter().any(|r| r.kind == RippleKind::Error),
            "Error arrival at Hub must emit an Error ripple"
        );
        let err_flight = engine
            .flights()
            .iter()
            .find(|f| f.request_id == "live_err")
            .expect("error flight during bounce");
        assert!(err_flight.error_return_t(6.15).is_some());
        let err_st = engine.agent_state("codex", 6.15);
        assert!(err_st.error_intensity > 0.7);
        assert_eq!(err_st.active_intensity, 0.0);

        // After full lifetime expires (t = 14.0s): everything prunes cleanly and motion stops at 0%!
        engine.advance(14.0);
        assert!(!engine.has_active_motion(14.0));
        assert!(engine.flights().is_empty());
        assert!(engine.ripples().is_empty());
        let rested_angle = engine.bezel_angle_deg();
        engine.advance(15.0);
        assert_eq!(
            engine.bezel_angle_deg(),
            rested_angle,
            "Bezel must stop rotating once idle so zero background frames are scheduled"
        );
    }
}
