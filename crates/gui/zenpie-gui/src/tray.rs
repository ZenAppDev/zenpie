//! Lightweight platform-native menu bar preview (`zenpie --tray`).
//!
//! Architecture (B+):
//! - Cross-platform pure-Rust data layer (`TraySummary`, unified `QuotaAdapter`, `UsageRange`)
//!   reused across macOS, Windows, and Linux.
//! - macOS native AppKit + CoreGraphics presentation (zero WebView, <5ms toggle, ~25 MiB idle)
//!   with crisp embedded @2x brand icons, fine-stroke hoverable SF Symbols, semantic micro-pills,
//!   true SF Mono telemetry, and 1-click range cycling.

use std::collections::BTreeMap;

use zenpie_gui_model::i18n::{Locale, TrayKey, is_singular, tray_fmt, tray_text};
use zenpie_gui_model::session::quota_cache::parse_reset_unix_secs;
use zenpie_x::local_time::{civil_local_from_unix_secs, days_from_civil, parse_iso8601_unix_secs};

use crate::live::Live;
use crate::snapshot::{
    UiInFlight, UiQuota, UiRemoteQuotaRow, UiSnapshot, UiTraceRow, UiVendorRow, now_unix_ms,
};

const MAX_LIVE_ROWS: usize = 3;
const MAX_RECENT_ROWS: usize = 2;
const MAX_VENDOR_ROWS: usize = 4;
const MAX_WINDOWS_PER_VENDOR: usize = 2;
pub const PANEL_EDGE_MARGIN: f64 = 8.0;
pub const PANEL_TOP_GAP: f64 = 4.0;
pub const TRAY_ICON_ALPHA_NORMAL: f64 = 1.0;
pub const TRAY_ICON_ALPHA_OFFLINE: f64 = 0.35;

pub const fn status_icon_alpha(service_down: bool) -> f64 {
    if service_down {
        TRAY_ICON_ALPHA_OFFLINE
    } else {
        TRAY_ICON_ALPHA_NORMAL
    }
}

pub fn live_service_down(live: &Live) -> bool {
    use zenpie_gui_model::session::InstanceConnectionState;
    matches!(
        live.service,
        InstanceConnectionState::Stopped
            | InstanceConnectionState::Disconnected
            | InstanceConnectionState::NotInstalled
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayDeepLink {
    Default,
    Live,
    Vendors,
    Usage,
}

impl TrayDeepLink {
    pub const fn page_key(self) -> Option<&'static str> {
        match self {
            Self::Default => None,
            Self::Live => Some("live"),
            Self::Vendors => Some("vendors"),
            Self::Usage => Some("usage"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PanelRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Computes the flat borderless panel frame anchored below `anchor` and clamped inside `visible_screen`
/// (AppKit bottom-left screen coordinate system).
pub fn compute_panel_frame(
    anchor: PanelRect,
    visible_screen: PanelRect,
    panel_width: f64,
    panel_height: f64,
) -> PanelRect {
    let min_x = visible_screen.x + PANEL_EDGE_MARGIN;
    let max_x =
        (visible_screen.x + visible_screen.width - panel_width - PANEL_EDGE_MARGIN).max(min_x);
    let centered_x = anchor.x + (anchor.width - panel_width) * 0.5;
    let x = centered_x.clamp(min_x, max_x);

    let max_top = visible_screen.y + visible_screen.height - PANEL_TOP_GAP;
    let top = (anchor.y - PANEL_TOP_GAP).min(max_top);
    let min_y = visible_screen.y + PANEL_EDGE_MARGIN;
    let y = (top - panel_height).max(min_y);

    PanelRect {
        x,
        y,
        width: panel_width,
        height: panel_height,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UsageRange {
    #[default]
    Today,
    Days7,
    Days30,
}

impl UsageRange {
    pub fn label(self, locale: Locale) -> &'static str {
        match self {
            Self::Today => tray_text(locale, TrayKey::RangeToday),
            Self::Days7 => tray_text(locale, TrayKey::RangeDays7),
            Self::Days30 => tray_text(locale, TrayKey::RangeDays30),
        }
    }

    pub fn query_str(self) -> &'static str {
        match self {
            Self::Today => "today",
            Self::Days7 => "7d",
            Self::Days30 => "30d",
        }
    }

    pub fn from_query(s: &str) -> Self {
        match s {
            "7d" => Self::Days7,
            "30d" => Self::Days30,
            _ => Self::Today,
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Today => Self::Days7,
            Self::Days7 => Self::Days30,
            Self::Days30 => Self::Today,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusTone {
    Live,
    Warn,
    Error,
    Neutral,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayRequestRow {
    pub canonical_id: String,
    pub agent_name: String,
    pub model: String,
    pub status_text: String,
    pub tone: StatusTone,
    pub telemetry_left: String,
    pub telemetry_right: String,
    pub active: bool,
    pub failed: bool,
    pub rerouted: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TrayQuotaMeter {
    pub label: String,
    pub reset_hint: Option<String>,
    pub ratio: f64,
    pub pct_text: String,
    pub warn: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TrayQuotaDisplay {
    Meters {
        items: Vec<TrayQuotaMeter>,
        more_windows: usize,
    },
    Balance(String),
    Fallback {
        text: String,
        warn: bool,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct TrayQuotaEntry {
    pub name: String,
    pub plan: Option<String>,
    pub icon_svg: Option<String>,
    pub display: TrayQuotaDisplay,
    pub warn: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayUsageStrip {
    pub range: UsageRange,
    pub summary_text: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TraySummary {
    pub live_count: usize,
    pub is_live_mode: bool,
    pub requests: Vec<TrayRequestRow>,
    pub more_live: usize,
    pub vendors: Vec<TrayQuotaEntry>,
    pub more_vendors: usize,
    pub has_quota: bool,
    pub usage: Option<TrayUsageStrip>,
    pub service_down: bool,
}

impl TraySummary {
    pub const fn status_icon_alpha(&self) -> f64 {
        status_icon_alpha(self.service_down)
    }

    pub fn from_live(live: &Live) -> Self {
        Self::from_live_with_range_locale(live, UsageRange::Today, Locale::ZhCn)
    }

    pub fn from_live_with_range(live: &Live, selected_range: UsageRange) -> Self {
        Self::from_live_with_range_locale(live, selected_range, Locale::ZhCn)
    }

    pub fn from_live_with_range_locale(
        live: &Live,
        selected_range: UsageRange,
        locale: Locale,
    ) -> Self {
        let snap = UiSnapshot::from_live_with_locale(live, None, Vec::new(), locale);
        Self::from_snapshot_with_range_locale(&snap, selected_range, locale)
    }

    pub fn from_snapshot(snap: &UiSnapshot) -> Self {
        Self::from_snapshot_with_range_locale(snap, UsageRange::Today, Locale::ZhCn)
    }

    pub fn from_snapshot_with_range(snap: &UiSnapshot, selected_range: UsageRange) -> Self {
        Self::from_snapshot_with_range_locale(snap, selected_range, Locale::ZhCn)
    }

    pub fn from_snapshot_with_range_locale(
        snap: &UiSnapshot,
        selected_range: UsageRange,
        locale: Locale,
    ) -> Self {
        Self::from_snapshot_at_locale(snap, now_unix_ms(), selected_range, locale)
    }

    pub fn from_snapshot_at(snap: &UiSnapshot, now_ms: u64, selected_range: UsageRange) -> Self {
        Self::from_snapshot_at_locale(snap, now_ms, selected_range, Locale::ZhCn)
    }

    pub fn from_snapshot_at_locale(
        snap: &UiSnapshot,
        now_ms: u64,
        selected_range: UsageRange,
        locale: Locale,
    ) -> Self {
        let service_down = matches!(snap.service, "stopped" | "disconnected");

        let (live_count, is_live_mode, requests, more_live) = if !snap.inflight.is_empty() {
            let mut sorted: Vec<&UiInFlight> = snap.inflight.iter().collect();
            zenpie_x::sort::sort_by(&mut sorted, |a, b| {
                phase_priority(a.phase)
                    .cmp(&phase_priority(b.phase))
                    .then_with(|| b.elapsed_secs.cmp(&a.elapsed_secs))
                    .then_with(|| a.request_id.cmp(&b.request_id))
            });
            let total = sorted.len();
            let rows = sorted
                .into_iter()
                .take(MAX_LIVE_ROWS)
                .map(|r| project_inflight_row(r, locale))
                .collect();
            (total, true, rows, total.saturating_sub(MAX_LIVE_ROWS))
        } else if !snap.traces.is_empty() {
            let rows = snap
                .traces
                .iter()
                .take(MAX_RECENT_ROWS)
                .map(|t| project_trace_row(t, now_ms, locale))
                .collect();
            (0, false, rows, 0)
        } else {
            (0, true, Vec::new(), 0)
        };

        let has_quota =
            snap.vendors.iter().any(|v| v.quota.is_some()) || !snap.remote_quotas.is_empty();
        let mut adapted: Vec<(usize, QuotaSortKey, TrayQuotaEntry)> = snap
            .vendors
            .iter()
            .enumerate()
            .map(|(idx, v)| {
                let (mut entry, key) = adapt_vendor_quota_locale(v, locale, now_ms / 1000);
                entry.icon_svg = v.icon.clone().or_else(|| lookup_vendor_svg(&snap.marks, v));
                (idx, key, entry)
            })
            .collect();
        let local_len = adapted.len();
        for (offset, rq) in snap.remote_quotas.iter().enumerate() {
            let (mut entry, key) = adapt_remote_quota(rq, locale, now_ms / 1000);
            entry.icon_svg = rq
                .icon
                .clone()
                .or_else(|| lookup_svg_by_terms(&snap.marks, &[&rq.plugin, &rq.id, &rq.name]));
            adapted.push((local_len + offset, key, entry));
        }

        if has_quota {
            zenpie_x::sort::sort_by(&mut adapted, |a, b| {
                a.1.bucket
                    .cmp(&b.1.bucket)
                    .then_with(|| b.2.warn.cmp(&a.2.warn))
                    .then_with(|| a.1.min_remaining.total_cmp(&b.1.min_remaining))
                    .then_with(|| a.0.cmp(&b.0))
            });
        }

        let total_vendors = adapted.len();
        let vendors: Vec<TrayQuotaEntry> = adapted
            .into_iter()
            .take(MAX_VENDOR_ROWS)
            .map(|(_, _, entry)| entry)
            .collect();
        let more_vendors = total_vendors.saturating_sub(MAX_VENDOR_ROWS);

        let usage = snap
            .usage_summary
            .as_ref()
            .filter(|u| u.available && u.requests > 0)
            .map(|u| {
                let range = if u.range.is_empty() {
                    selected_range
                } else {
                    UsageRange::from_query(&u.range)
                };
                let mut parts = Vec::new();
                if u.billed_cost_usd >= 0.005 {
                    parts.push(format!("${:.2}", u.billed_cost_usd));
                }
                let tok_s = format_tokens(u.total_tokens);
                parts.push(tray_fmt(
                    locale,
                    TrayKey::UsageTokens,
                    &[("tokens", &tok_s)],
                ));
                let cache_hit = u.cache_hit_rate_pct.or_else(|| {
                    let denom = u
                        .input_tokens
                        .max(u.cache_read_tokens.saturating_add(u.cache_write_tokens));
                    (denom > 0).then_some((u.cache_read_tokens as f64 / denom as f64) * 100.0)
                });
                if let Some(hit) = cache_hit {
                    let pct_s = format!("{:.0}", hit.clamp(0.0, 100.0));
                    parts.push(tray_fmt(locale, TrayKey::UsageCacheHit, &[("pct", &pct_s)]));
                }
                let req_s = u.requests.to_string();
                let req_key = if is_singular(locale, u.requests) {
                    TrayKey::UsageRequestsOne
                } else {
                    TrayKey::UsageRequestsOther
                };
                parts.push(tray_fmt(locale, req_key, &[("count", &req_s)]));
                TrayUsageStrip {
                    range,
                    summary_text: parts.join("   "),
                }
            });

        Self {
            live_count,
            is_live_mode,
            requests,
            more_live,
            vendors,
            more_vendors,
            has_quota,
            usage,
            service_down,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct QuotaSortKey {
    /// 0 = percentage meter, 1 = prepaid balance, 2 = unquoted fallback
    pub bucket: u8,
    pub min_remaining: f64,
}

/// Unified presentation Adapter: turns any provider plugin's `UiQuota` schema into one of 3
/// standardized display primitives (multi-window `Meters`, prepaid `Balance`, or `Fallback`).
pub fn adapt_vendor_quota(v: &UiVendorRow) -> (TrayQuotaEntry, QuotaSortKey) {
    adapt_vendor_quota_locale(v, Locale::ZhCn, zenpie_x::now_unix_secs())
}

pub fn adapt_vendor_quota_locale(
    v: &UiVendorRow,
    locale: Locale,
    now_secs: u64,
) -> (TrayQuotaEntry, QuotaSortKey) {
    let Some(q) = &v.quota else {
        let enabled = v.models.iter().filter(|m| m.on).count();
        let text = match v.fetch_state {
            "failed" => v
                .fetch_error
                .clone()
                .unwrap_or_else(|| tray_text(locale, TrayKey::VendorStatusFailed).into()),
            "waiting" => tray_text(locale, TrayKey::VendorStatusWaiting).into(),
            _ if enabled > 0 => {
                let count_s = enabled.to_string();
                let key = if is_singular(locale, enabled as u64) {
                    TrayKey::VendorModelsOne
                } else {
                    TrayKey::VendorModelsOther
                };
                tray_fmt(locale, key, &[("count", &count_s)])
            }
            _ => {
                let count = v.keys.len();
                let count_s = count.to_string();
                let key = if is_singular(locale, count as u64) {
                    TrayKey::VendorKeysOne
                } else {
                    TrayKey::VendorKeysOther
                };
                tray_fmt(locale, key, &[("count", &count_s)])
            }
        };
        let warn = v.fetch_state == "failed";
        return (
            TrayQuotaEntry {
                name: v.title.clone(),
                plan: None,
                icon_svg: None,
                display: TrayQuotaDisplay::Fallback { text, warn },
                warn,
            },
            QuotaSortKey {
                bucket: 2,
                min_remaining: f64::INFINITY,
            },
        );
    };

    adapt_quota_fields(v.title.clone(), q, locale, now_secs)
}

fn adapt_remote_quota(
    rq: &UiRemoteQuotaRow,
    locale: Locale,
    now_secs: u64,
) -> (TrayQuotaEntry, QuotaSortKey) {
    let title = format!("{} · {}", rq.name, rq.node_name);
    adapt_quota_fields(title, &rq.quota, locale, now_secs)
}

fn adapt_quota_fields(
    title: String,
    q: &UiQuota,
    locale: Locale,
    now_secs: u64,
) -> (TrayQuotaEntry, QuotaSortKey) {
    // 1. Multi-window structured quota reported by provider plugin.
    let primary_windows: Vec<_> = {
        let non_aside: Vec<_> = q
            .windows
            .iter()
            .filter(|w| !w.aside && w.remaining.is_some())
            .collect();
        if non_aside.is_empty() {
            q.windows.iter().filter(|w| w.remaining.is_some()).collect()
        } else {
            non_aside
        }
    };

    if !primary_windows.is_empty() {
        let min_remaining = primary_windows
            .iter()
            .filter_map(|w| w.remaining)
            .fold(f64::INFINITY, f64::min);
        let more_windows = primary_windows.len().saturating_sub(MAX_WINDOWS_PER_VENDOR);
        let items: Vec<TrayQuotaMeter> = primary_windows
            .into_iter()
            .take(MAX_WINDOWS_PER_VENDOR)
            .map(|w| {
                let rem = w.remaining.unwrap_or(0.0).clamp(0.0, 100.0);
                let warn = rem < 20.0;
                TrayQuotaMeter {
                    label: if w.name.is_empty() {
                        tray_text(locale, TrayKey::QuotaDefaultLabel).into()
                    } else {
                        w.name.clone()
                    },
                    reset_hint: w
                        .resets_at
                        .as_deref()
                        .and_then(|raw| compact_reset_label(raw, now_secs, locale)),
                    ratio: (rem / 100.0).clamp(0.0, 1.0),
                    pct_text: format!("{rem:.0}%"),
                    warn,
                }
            })
            .collect();
        let warn = items.iter().any(|m| m.warn);
        return (
            TrayQuotaEntry {
                name: title,
                plan: q.plan.clone(),
                icon_svg: None,
                display: TrayQuotaDisplay::Meters {
                    items,
                    more_windows,
                },
                warn,
            },
            QuotaSortKey {
                bucket: 0,
                min_remaining,
            },
        );
    }

    // 2. Legacy single-percentage quota (no windows array populated).
    if let Some(rem) = q
        .remaining
        .or_else(|| q.used.map(|u| (100.0 - u).clamp(0.0, 100.0)))
    {
        let rem = rem.clamp(0.0, 100.0);
        let warn = rem < 20.0;
        let label = extract_reset_hint(&q.text).unwrap_or_default();
        let meter = TrayQuotaMeter {
            label,
            reset_hint: None,
            ratio: (rem / 100.0).clamp(0.0, 1.0),
            pct_text: format!("{rem:.0}%"),
            warn,
        };
        return (
            TrayQuotaEntry {
                name: title,
                plan: q.plan.clone(),
                icon_svg: None,
                display: TrayQuotaDisplay::Meters {
                    items: vec![meter],
                    more_windows: 0,
                },
                warn,
            },
            QuotaSortKey {
                bucket: 0,
                min_remaining: rem,
            },
        );
    }

    // 3. Prepaid wallet / credit balance (never fabricate a percentage bar).
    let balance = q
        .balance_text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| q.text.trim())
        .to_string();
    (
        TrayQuotaEntry {
            name: title,
            plan: q.plan.clone(),
            icon_svg: None,
            display: TrayQuotaDisplay::Balance(balance),
            warn: false,
        },
        QuotaSortKey {
            bucket: 1,
            min_remaining: f64::INFINITY,
        },
    )
}

fn lookup_svg_by_terms(marks: &BTreeMap<String, String>, raw: &[&str]) -> Option<String> {
    if marks.is_empty() {
        return None;
    }
    let needles: Vec<String> = raw.iter().map(|s| s.to_ascii_lowercase()).collect();
    for n in &needles {
        if let Some(svg) = marks.get(n.as_str()) {
            return Some(svg.clone());
        }
    }
    for (kw, svg) in marks {
        let low_kw = kw.to_ascii_lowercase();
        if !low_kw.is_empty() && needles.iter().any(|n| n.contains(&low_kw)) {
            return Some(svg.clone());
        }
    }
    None
}

fn lookup_vendor_svg(marks: &BTreeMap<String, String>, v: &UiVendorRow) -> Option<String> {
    lookup_svg_by_terms(marks, &[&v.plugin, &v.id, &v.name, &v.title])
}

#[cfg(target_os = "macos")]
fn is_monochrome_svg(svg: &str) -> bool {
    let lower = svg.to_ascii_lowercase();
    if lower.contains("lineargradient") || lower.contains("radialgradient") {
        return false;
    }
    let mut saw_hex_color = false;
    let bytes = lower.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'#' {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && bytes[end].is_ascii_hexdigit() {
                end += 1;
            }
            let hex = &lower[start..end];
            if hex.len() == 3 || hex.len() == 6 {
                saw_hex_color = true;
                let (r, g, b) = if hex.len() == 3 {
                    let c = |idx: usize| u8::from_str_radix(&hex[idx..=idx], 16).unwrap_or(0) * 17;
                    (c(0), c(1), c(2))
                } else {
                    let c = |idx: usize| u8::from_str_radix(&hex[idx..idx + 2], 16).unwrap_or(0);
                    (c(0), c(2), c(4))
                };
                let spread = r.max(g).max(b) - r.min(g).min(b);
                if spread > 18 {
                    return false;
                }
            }
            i = end;
        } else {
            i += 1;
        }
    }
    lower.contains("currentcolor") || !saw_hex_color || lower.contains("#000")
}

#[cfg(target_os = "macos")]
pub fn rasterize_svg_png(svg: &str, px: u32) -> Option<(Vec<u8>, bool)> {
    let trimmed = svg.trim();
    if trimmed.is_empty() || px == 0 || px > 256 {
        return None;
    }
    let is_template = is_monochrome_svg(trimmed);
    let normalized = trimmed
        .replace("currentColor", "#000000")
        .replace("currentcolor", "#000000")
        .replace("width=\"1em\"", "width=\"24\"")
        .replace("height=\"1em\"", "height=\"24\"")
        .replace("width='1em'", "width='24'")
        .replace("height='1em'", "height='24'");

    let opt = resvg::usvg::Options::default();
    let resolvers = resvg::usvg::Resolvers::default();
    let tree = resvg::usvg::Tree::from_str(&normalized, &opt, &resolvers).ok()?;
    let size = tree.size();
    let w = size.width();
    let h = size.height();
    if w <= 0.0 || h <= 0.0 {
        return None;
    }

    let pad = (px as f32 * 0.08).max(1.0);
    let inner = (px as f32 - pad * 2.0).max(1.0);
    let scale = (inner / w).min(inner / h);
    let tx = (px as f32 - w * scale) * 0.5;
    let ty = (px as f32 - h * scale) * 0.5;
    let transform = resvg::tiny_skia::Transform::from_scale(scale, scale).post_translate(tx, ty);

    let mut pixmap = resvg::tiny_skia::Pixmap::new(px, px)?;
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    let png = pixmap.encode_png().ok()?;
    Some((png, is_template))
}

#[cfg(target_os = "macos")]
fn cached_rasterize_svg_png(svg: &str, px: u32) -> Option<(Vec<u8>, bool)> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};

    const MAX_CACHE: usize = 64;
    type RasterCache = HashMap<u64, (Vec<u8>, bool)>;
    static CACHE: OnceLock<Mutex<RasterCache>> = OnceLock::new();
    let hash = svg.bytes().fold(0xcbf29ce484222325u64, |acc, b| {
        (acc ^ u64::from(b)).wrapping_mul(0x100000001b3)
    }) ^ (u64::from(px) << 32);

    let map = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = map.lock()
        && let Some(hit) = guard.get(&hash)
    {
        return Some(hit.clone());
    }
    let rendered = rasterize_svg_png(svg, px)?;
    if let Ok(mut guard) = map.lock() {
        if guard.len() >= MAX_CACHE {
            guard.clear();
        }
        guard.insert(hash, rendered.clone());
    }
    Some(rendered)
}

/// When a quota resets, as a local clock time that stays true without a timer.
/// `formatReset` in the desktop UI says the same.
fn compact_reset_label(raw: &str, now_secs: u64, locale: Locale) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    // A time without a zone is UTC.
    if let Some(at) =
        parse_reset_unix_secs(trimmed).or_else(|| parse_iso8601_unix_secs(trimmed, false))
    {
        return reset_clock_label(at, now_secs, locale, civil_local_from_unix_secs);
    }
    if trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    // A plugin may still send a ready-made hint such as "3h后".
    if locale == Locale::EnUs
        && let Some(dur) = trimmed.strip_suffix('后')
        && !dur.is_empty()
        && dur.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return Some(tray_fmt(
            locale,
            TrayKey::QuotaResetIn,
            &[("duration", dur)],
        ));
    }
    Some(trimmed.chars().take(12).collect())
}

fn reset_clock_label(
    at: u64,
    now_secs: u64,
    locale: Locale,
    civil: impl Fn(u64) -> (i64, u32, u32, u32, u32, u32, i32),
) -> Option<String> {
    if at <= now_secs || at >= MAX_RESET_SECS {
        return None;
    }
    let (year, month, day, hour, minute, ..) = civil(at);
    let (now_year, now_month, now_day, ..) = civil(now_secs);
    // Days of the calendar, which a change of the clocks does not stretch.
    let days_ahead =
        days_from_civil(year, month, day) - days_from_civil(now_year, now_month, now_day);
    let time = format!("{hour:02}:{minute:02}");
    if at - now_secs > 86_400 || days_ahead > 1 {
        let month = match locale {
            Locale::ZhCn => month.to_string(),
            Locale::EnUs => MONTHS_EN[month as usize - 1].to_string(),
        };
        let day = day.to_string();
        return Some(tray_fmt(
            locale,
            TrayKey::QuotaResetsOn,
            &[("month", &month), ("day", &day), ("time", &time)],
        ));
    }
    let key = if days_ahead == 0 {
        TrayKey::QuotaResetsAt
    } else {
        TrayKey::QuotaResetsTomorrow
    };
    Some(tray_fmt(locale, key, &[("time", &time)]))
}

/// Where the range of a JavaScript `Date` ends, so both formatters give up at the same size.
const MAX_RESET_SECS: u64 = 8_640_000_000_000;

const MONTHS_EN: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

fn phase_priority(phase: &str) -> u8 {
    match phase {
        "answering" => 0,
        "tool" => 1,
        "thinking" => 2,
        "routing" => 3,
        _ => 4,
    }
}

fn short_model_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some((_, tail)) = trimmed.rsplit_once('/')
        && !tail.is_empty()
    {
        return tail.to_string();
    }
    trimmed.to_string()
}

fn format_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.2}M", (n as f64) / 1_000_000.0)
    } else if n >= 10_000 {
        format!("{:.0}K", (n as f64) / 1_000.0)
    } else if n >= 1_000 {
        format!("{:.1}K", (n as f64) / 1_000.0)
    } else {
        n.to_string()
    }
}

fn format_ms(ms: u64) -> String {
    if ms >= 1000 {
        format!("{:.1}s", (ms as f64) / 1000.0)
    } else {
        format!("{ms}ms")
    }
}

fn format_elapsed(secs: u64) -> String {
    if secs >= 60 {
        format!("{}m{:02}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

fn format_relative_age(started_at_ms: u64, now_ms: u64, locale: Locale) -> String {
    if started_at_ms == 0 || now_ms <= started_at_ms {
        return tray_text(locale, TrayKey::TimeJustNow).into();
    }
    let diff_secs = (now_ms - started_at_ms) / 1000;
    if diff_secs < 45 {
        tray_text(locale, TrayKey::TimeJustNow).into()
    } else if diff_secs < 3600 {
        let mins = (diff_secs / 60).max(1).to_string();
        tray_fmt(locale, TrayKey::TimeMinutesAgo, &[("count", &mins)])
    } else if diff_secs < 86400 {
        let hours = (diff_secs / 3600).to_string();
        tray_fmt(locale, TrayKey::TimeHoursAgo, &[("count", &hours)])
    } else {
        let days = (diff_secs / 86400).to_string();
        tray_fmt(locale, TrayKey::TimeDaysAgo, &[("count", &days)])
    }
}

fn extract_reset_hint(quota_text: &str) -> Option<String> {
    let (_, hint) = quota_text.split_once('·')?;
    let trimmed = hint.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn cache_pct_of(input: Option<u64>, cache_read: Option<u64>) -> Option<u64> {
    let inp = input.filter(|v| *v > 0)?;
    let hit = cache_read.filter(|v| *v > 0)?;
    let pct = ((hit as f64 / inp as f64) * 100.0).round() as u64;
    Some(pct.min(100))
}

fn format_input_cache(locale: Locale, input_tokens: u64, pct: u64) -> String {
    let inp_s = format_tokens(input_tokens);
    let pct_s = pct.to_string();
    tray_fmt(
        locale,
        TrayKey::TelemetryInputCache,
        &[("input", &inp_s), ("pct", &pct_s)],
    )
}

fn project_inflight_row(r: &UiInFlight, locale: Locale) -> TrayRequestRow {
    let (status_text, tone, failed) = match r.phase {
        "answering" => (
            tray_text(locale, TrayKey::PhaseAnswering).to_string(),
            StatusTone::Live,
            false,
        ),
        "tool" => (
            tray_text(locale, TrayKey::PhaseTool).to_string(),
            StatusTone::Warn,
            false,
        ),
        "thinking" => (
            tray_text(locale, TrayKey::PhaseThinking).to_string(),
            StatusTone::Warn,
            false,
        ),
        "routing" => (
            tray_text(locale, TrayKey::PhaseRouting).to_string(),
            StatusTone::Neutral,
            false,
        ),
        "failed" => (
            tray_text(locale, TrayKey::PhaseFailed).to_string(),
            StatusTone::Error,
            true,
        ),
        _ => (r.phase_text.clone(), StatusTone::Neutral, false),
    };

    let mut left_parts = Vec::new();
    if let Some(tps) = r.live_tps
        && tps > 0.0
    {
        left_parts.push(format!("{tps:.1} tok/s"));
    }
    if let Some(ttft) = r.ttft_ms {
        left_parts.push(format_ms(ttft));
    }
    let telemetry_left = if !left_parts.is_empty() {
        left_parts.join("  ")
    } else if let Some(tool) = &r.active_tool {
        tool.clone()
    } else {
        tray_text(locale, TrayKey::TelemetryWaitingFirstToken).into()
    };

    let mut right_parts = Vec::new();
    if let Some(inp) = r.input_tokens
        && inp > 0
    {
        if let Some(pct) = cache_pct_of(Some(inp), r.cache_read_tokens) {
            right_parts.push(format_input_cache(locale, inp, pct));
        } else {
            right_parts.push(format!("↑{}", format_tokens(inp)));
        }
    }
    if r.input_tokens.is_none()
        && let Some(estimate) = r.input_tokens_est
    {
        right_parts.push(format!("↑~{}", format_tokens(estimate)));
    }
    if let Some(out) = r.output_tokens_est
        && out > 0
    {
        right_parts.push(format!("↓~{}", format_tokens(out)));
    }
    right_parts.push(format_elapsed(r.elapsed_secs));

    TrayRequestRow {
        canonical_id: r.canonical_id.clone(),
        agent_name: r.agent_name.clone(),
        model: short_model_name(r.model.as_deref().unwrap_or("")),
        status_text,
        tone,
        telemetry_left,
        telemetry_right: right_parts.join("  "),
        active: true,
        failed,
        rerouted: false,
    }
}

fn project_trace_row(t: &UiTraceRow, now_ms: u64, locale: Locale) -> TrayRequestRow {
    let failed = t.status == 0 || t.status >= 400;
    let rerouted = t.hops_count > 1;
    let (status_text, tone) = if failed {
        let code = if t.status > 0 {
            t.status.to_string()
        } else {
            tray_text(locale, TrayKey::PhaseFailedShort).into()
        };
        (code, StatusTone::Error)
    } else if rerouted {
        (format!("{} ↻", t.status), StatusTone::Warn)
    } else {
        (t.status.to_string(), StatusTone::Live)
    };

    let telemetry_left = if failed {
        t.error_summary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| format_ms(t.total_ms))
    } else {
        let mut parts = Vec::new();
        if let Some(tps) = t.tps
            && tps > 0.0
        {
            parts.push(format!("{tps:.1} tok/s"));
        }
        if let Some(ttft) = t.ttft_ms {
            parts.push(format_ms(ttft));
        }
        if parts.is_empty() {
            format_ms(t.total_ms)
        } else {
            parts.join("  ")
        }
    };

    let mut right_parts = Vec::new();
    // Z4 `input_tokens` is TOTAL prompt tokens (already including cache_read + cache_write).
    let cache_sum = t
        .cache_read_tokens
        .unwrap_or(0)
        .saturating_add(t.cache_write_tokens.unwrap_or(0));
    let total_in = t.input_tokens.unwrap_or(0).max(cache_sum);
    if total_in > 0 {
        if let Some(pct) = cache_pct_of(Some(total_in), t.cache_read_tokens) {
            right_parts.push(format_input_cache(locale, total_in, pct));
        } else {
            right_parts.push(format!("↑{}", format_tokens(total_in)));
        }
    }
    if let Some(out) = t.output_tokens
        && out > 0
    {
        right_parts.push(format!("↓{}", format_tokens(out)));
    }
    right_parts.push(format_relative_age(t.started_at_ms, now_ms, locale));

    TrayRequestRow {
        canonical_id: t.canonical_id.clone(),
        agent_name: t.agent.clone(),
        model: short_model_name(&t.model),
        status_text,
        tone,
        telemetry_left,
        telemetry_right: right_parts.join("  "),
        active: false,
        failed,
        rerouted,
    }
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn showcase_summary(kind: &str, locale: Locale) -> Option<TraySummary> {
    let resets = |key: TrayKey, time: &str| tray_fmt(locale, key, &[("time", time)]);
    let resets_on = |day: &str, time: &str| {
        let month = if locale == Locale::ZhCn { "1" } else { "Jan" };
        tray_fmt(
            locale,
            TrayKey::QuotaResetsOn,
            &[("month", month), ("day", day), ("time", time)],
        )
    };
    let usage_line = |cost: &str, tokens: &str, cache_pct: &str, reqs: &str| {
        [
            cost.to_string(),
            tray_fmt(locale, TrayKey::UsageTokens, &[("tokens", tokens)]),
            tray_fmt(locale, TrayKey::UsageCacheHit, &[("pct", cache_pct)]),
            tray_fmt(locale, TrayKey::UsageRequestsOther, &[("count", reqs)]),
        ]
        .join("   ")
    };
    let in_cache = |input: &str, pct: &str| {
        tray_fmt(
            locale,
            TrayKey::TelemetryInputCache,
            &[("input", input), ("pct", pct)],
        )
    };

    match kind {
        "normal" => Some(TraySummary {
            live_count: 2,
            is_live_mode: true,
            requests: vec![
                TrayRequestRow {
                    canonical_id: "claude".into(),
                    agent_name: "Claude Code".into(),
                    model: "claude-opus-5-6".into(),
                    status_text: tray_text(locale, TrayKey::PhaseAnswering).into(),
                    tone: StatusTone::Live,
                    telemetry_left: "92.4 tok/s  340ms".into(),
                    telemetry_right: format!("{}  ↓~620  6s", in_cache("42K", "78")),
                    active: true,
                    failed: false,
                    rerouted: false,
                },
                TrayRequestRow {
                    canonical_id: "codex".into(),
                    agent_name: "Codex".into(),
                    model: "gpt-5.3-codex".into(),
                    status_text: tray_text(locale, TrayKey::PhaseTool).into(),
                    tone: StatusTone::Warn,
                    telemetry_left: "78.1 tok/s  410ms".into(),
                    telemetry_right: "↓~280  11s".into(),
                    active: true,
                    failed: false,
                    rerouted: false,
                },
            ],
            more_live: 0,
            vendors: vec![
                TrayQuotaEntry {
                    name: "Anthropic".into(),
                    plan: Some("Max".into()),
                    icon_svg: None,
                    display: TrayQuotaDisplay::Meters {
                        items: vec![
                            TrayQuotaMeter {
                                label: tray_text(locale, TrayKey::QuotaWindow5h).into(),
                                reset_hint: Some(resets(TrayKey::QuotaResetsAt, "13:00")),
                                ratio: 0.78,
                                pct_text: "78%".into(),
                                warn: false,
                            },
                            TrayQuotaMeter {
                                label: tray_text(locale, TrayKey::QuotaWindowWeekly).into(),
                                reset_hint: Some(resets_on("3", "09:00")),
                                ratio: 0.62,
                                pct_text: "62%".into(),
                                warn: false,
                            },
                        ],
                        more_windows: 1,
                    },
                    warn: false,
                },
                TrayQuotaEntry {
                    name: "OpenAI".into(),
                    plan: Some("Plus".into()),
                    icon_svg: None,
                    display: TrayQuotaDisplay::Meters {
                        items: vec![TrayQuotaMeter {
                            label: tray_text(locale, TrayKey::QuotaWindow5h).into(),
                            reset_hint: Some(resets(TrayKey::QuotaResetsAt, "14:20")),
                            ratio: 0.89,
                            pct_text: "89%".into(),
                            warn: false,
                        }],
                        more_windows: 0,
                    },
                    warn: false,
                },
                TrayQuotaEntry {
                    name: "DeepSeek".into(),
                    plan: None,
                    icon_svg: None,
                    display: TrayQuotaDisplay::Balance("¥86.40".into()),
                    warn: false,
                },
            ],
            more_vendors: 0,
            has_quota: true,
            usage: Some(TrayUsageStrip {
                range: UsageRange::Today,
                summary_text: usage_line("$3.42", "2.10M", "78", "148"),
            }),
            service_down: false,
        }),
        "heavy" => Some(TraySummary {
            live_count: 6,
            is_live_mode: true,
            requests: vec![
                TrayRequestRow {
                    canonical_id: "claude".into(),
                    agent_name: "Claude Code".into(),
                    model: "claude-opus-5-6-20261201-extended".into(),
                    status_text: tray_text(locale, TrayKey::PhaseAnswering).into(),
                    tone: StatusTone::Live,
                    telemetry_left: "92.4 tok/s  340ms".into(),
                    telemetry_right: format!("{}  ↓~1.4K  18s", in_cache("66K", "81")),
                    active: true,
                    failed: false,
                    rerouted: false,
                },
                TrayRequestRow {
                    canonical_id: "gemini".into(),
                    agent_name: "Gemini CLI".into(),
                    model: "gemini-3.1-pro-preview-high".into(),
                    status_text: tray_text(locale, TrayKey::PhaseAnswering).into(),
                    tone: StatusTone::Live,
                    telemetry_left: "88.0 tok/s  390ms".into(),
                    telemetry_right: format!("{}  ↓~510  9s", in_cache("38K", "64")),
                    active: true,
                    failed: false,
                    rerouted: false,
                },
                TrayRequestRow {
                    canonical_id: "codex".into(),
                    agent_name: "Codex".into(),
                    model: "gpt-5.3-codex-enterprise".into(),
                    status_text: tray_text(locale, TrayKey::PhaseTool).into(),
                    tone: StatusTone::Warn,
                    telemetry_left: "78.1 tok/s  410ms".into(),
                    telemetry_right: "↓~280  11s".into(),
                    active: true,
                    failed: false,
                    rerouted: false,
                },
            ],
            more_live: 3,
            vendors: vec![
                TrayQuotaEntry {
                    name: "Anthropic".into(),
                    plan: Some("Max".into()),
                    icon_svg: None,
                    display: TrayQuotaDisplay::Meters {
                        items: vec![
                            TrayQuotaMeter {
                                label: tray_text(locale, TrayKey::QuotaWindow5h).into(),
                                reset_hint: Some(resets(TrayKey::QuotaResetsAt, "13:42")),
                                ratio: 0.14,
                                pct_text: "14%".into(),
                                warn: true,
                            },
                            TrayQuotaMeter {
                                label: tray_text(locale, TrayKey::QuotaWindowWeekly).into(),
                                reset_hint: Some(resets_on("3", "09:00")),
                                ratio: 0.41,
                                pct_text: "41%".into(),
                                warn: false,
                            },
                        ],
                        more_windows: 1,
                    },
                    warn: true,
                },
                TrayQuotaEntry {
                    name: "OpenAI".into(),
                    plan: Some("Pro".into()),
                    icon_svg: None,
                    display: TrayQuotaDisplay::Meters {
                        items: vec![
                            TrayQuotaMeter {
                                label: tray_text(locale, TrayKey::QuotaWindow5h).into(),
                                reset_hint: Some(resets(TrayKey::QuotaResetsTomorrow, "02:15")),
                                ratio: 0.32,
                                pct_text: "32%".into(),
                                warn: false,
                            },
                            TrayQuotaMeter {
                                label: tray_text(locale, TrayKey::QuotaWindowWeekly).into(),
                                reset_hint: Some(resets_on("6", "09:00")),
                                ratio: 0.74,
                                pct_text: "74%".into(),
                                warn: false,
                            },
                        ],
                        more_windows: 0,
                    },
                    warn: false,
                },
                TrayQuotaEntry {
                    name: "DeepSeek".into(),
                    plan: None,
                    icon_svg: None,
                    display: TrayQuotaDisplay::Balance("¥86.40".into()),
                    warn: false,
                },
                TrayQuotaEntry {
                    name: "Enterprise OpenRouter Gateway".into(),
                    plan: None,
                    icon_svg: None,
                    display: TrayQuotaDisplay::Balance("$23.75".into()),
                    warn: false,
                },
            ],
            more_vendors: 2,
            has_quota: true,
            usage: Some(TrayUsageStrip {
                range: UsageRange::Days7,
                summary_text: usage_line("$28.40", "19.4M", "79", "1.2K"),
            }),
            service_down: false,
        }),
        _ => None,
    }
}

#[cfg(target_os = "macos")]
#[expect(
    unsafe_code,
    reason = "macOS 原生菜单栏面板直接调用 AppKit 与 CoreGraphics 绘制定制界面、像素形象、真品牌图标与额度条，避免加载 WKWebView"
)]
mod macos {
    use std::borrow::Cow;
    use std::cell::{Cell, RefCell};
    use std::path::Path;
    use std::ptr::NonNull;
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
    use std::time::Duration;

    use block2::RcBlock;
    use dispatch2::DispatchQueue;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, NSObject, ProtocolObject};
    use objc2::{
        AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel,
    };
    use objc2_app_kit::{
        NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
        NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSBezierPath,
        NSBitmapImageFileType, NSBitmapImageRep, NSButton, NSColor, NSEvent, NSEventMask, NSFont,
        NSFontWeightLight, NSFontWeightMedium, NSFontWeightRegular, NSFontWeightSemibold, NSImage,
        NSImageScaling, NSImageSymbolConfiguration, NSImageSymbolScale, NSImageView,
        NSLayoutAttribute, NSLayoutConstraint, NSLayoutConstraintOrientation,
        NSLayoutPriorityDefaultHigh, NSLayoutPriorityDefaultLow, NSLayoutPriorityRequired,
        NSLineBreakMode, NSPanel, NSScreen, NSSquareStatusItemLength, NSStackView, NSStatusBar,
        NSStatusItem, NSStatusWindowLevel, NSTextAlignment, NSTextField, NSTrackingArea,
        NSTrackingAreaOptions, NSUserInterfaceLayoutOrientation, NSView, NSViewController,
        NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState,
        NSVisualEffectView, NSWindowAnimationBehavior, NSWindowCollectionBehavior,
        NSWindowDelegate, NSWindowStyleMask,
    };
    use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
    use objc2_foundation::{
        NSArray, NSData, NSDictionary, NSNotification, NSObjectProtocol, NSString,
    };
    use tokio::sync::mpsc::UnboundedSender;
    use zenpie_api::{UsageSummaryQuery, UsageTracesQuery};
    use zenpie_gui_model::i18n::{Locale, TrayKey, tray_fmt, tray_text};
    use zenpie_gui_model::session::{Command, connect_with_waker_and_ui_busy};
    use zenpie_gui_model::tray_memory::{TrayWindowLifecycle, reclaim_tray_idle_memory};

    use super::{
        PanelRect, StatusTone, TRAY_ICON_ALPHA_NORMAL, TrayDeepLink, TrayQuotaDisplay,
        TrayQuotaEntry, TrayQuotaMeter, TrayRequestRow, TraySummary, TrayUsageStrip, UsageRange,
        cached_rasterize_svg_png, compute_panel_frame, live_service_down, showcase_summary,
        status_icon_alpha,
    };
    use crate::live::Live;

    const POPOVER_W: CGFloat = 372.0;
    const PANEL_CORNER_RADIUS: CGFloat = 12.0;
    const ESC_KEY_CODE: u16 = 53;
    const ICON_PNG: &[u8] = include_bytes!("../icons/icon.png");

    // Official @lobehub/icons-static-svg 64x64 Retina PNG brand assets.
    const BRAND_CLAUDE: &[u8] = include_bytes!("../icons/brands/claude.png");
    const BRAND_OPENAI: &[u8] = include_bytes!("../icons/brands/openai.png");
    const BRAND_GOOGLE: &[u8] = include_bytes!("../icons/brands/google.png");
    const BRAND_DEEPSEEK: &[u8] = include_bytes!("../icons/brands/deepseek.png");
    const BRAND_OPENROUTER: &[u8] = include_bytes!("../icons/brands/openrouter.png");
    const BRAND_KIMI: &[u8] = include_bytes!("../icons/brands/kimi.png");
    const BRAND_QWEN: &[u8] = include_bytes!("../icons/brands/qwen.png");
    const BRAND_ZHIPU: &[u8] = include_bytes!("../icons/brands/zhipu.png");
    const BRAND_MINIMAX: &[u8] = include_bytes!("../icons/brands/minimax.png");
    const BRAND_COPILOT: &[u8] = include_bytes!("../icons/brands/copilot.png");

    type Rgba = (CGFloat, CGFloat, CGFloat, CGFloat);

    #[derive(Clone, Copy)]
    struct Palette {
        dark: bool,
        bg: Rgba,
        panel_border: Rgba,
        hover: Rgba,
        pill_neutral_bg: Rgba,
        ink: Rgba,
        ink2: Rgba,
        muted: Rgba,
        subtle: Rgba,
        line: Rgba,
        bar_track: Rgba,
        bar_fill: Rgba,
        green: Rgba,
        green_bg: Rgba,
        amber: Rgba,
        amber_bg: Rgba,
        red: Rgba,
        red_bg: Rgba,
        face_neutral: (CGFloat, CGFloat, CGFloat),
        eye: (CGFloat, CGFloat, CGFloat),
        icon_btn: Rgba,
        badge_bg: Rgba,
    }

    impl Palette {
        fn for_mode(dark: bool) -> Self {
            if dark {
                Self {
                    dark: true,
                    bg: (0.114, 0.118, 0.129, 1.0),
                    panel_border: (1.0, 1.0, 1.0, 0.14),
                    hover: (1.0, 1.0, 1.0, 0.065),
                    pill_neutral_bg: (1.0, 1.0, 1.0, 0.08),
                    ink: (0.940, 0.948, 0.964, 1.0),
                    ink2: (0.785, 0.804, 0.838, 1.0),
                    muted: (0.585, 0.615, 0.665, 1.0),
                    subtle: (0.465, 0.495, 0.545, 1.0),
                    line: (1.0, 1.0, 1.0, 0.085),
                    bar_track: (1.0, 1.0, 1.0, 0.13),
                    bar_fill: (0.855, 0.870, 0.905, 1.0),
                    green: (0.31, 0.83, 0.54, 1.0),
                    green_bg: (0.28, 0.80, 0.50, 0.14),
                    amber: (0.95, 0.70, 0.25, 1.0),
                    amber_bg: (0.94, 0.68, 0.22, 0.15),
                    red: (0.96, 0.43, 0.38, 1.0),
                    red_bg: (0.94, 0.40, 0.35, 0.16),
                    face_neutral: (0.76, 0.78, 0.82),
                    eye: (0.10, 0.11, 0.12),
                    icon_btn: (0.64, 0.67, 0.72, 1.0),
                    badge_bg: (0.20, 0.21, 0.24, 1.0),
                }
            } else {
                Self {
                    dark: false,
                    bg: (0.994, 0.994, 0.996, 1.0),
                    panel_border: (0.0, 0.0, 0.0, 0.10),
                    hover: (0.0, 0.0, 0.0, 0.048),
                    pill_neutral_bg: (0.0, 0.0, 0.0, 0.055),
                    ink: (0.095, 0.098, 0.110, 1.0),
                    ink2: (0.265, 0.280, 0.310, 1.0),
                    muted: (0.445, 0.470, 0.510, 1.0),
                    subtle: (0.560, 0.585, 0.625, 1.0),
                    line: (0.0, 0.0, 0.0, 0.070),
                    bar_track: (0.09, 0.10, 0.12, 0.09),
                    bar_fill: (0.14, 0.15, 0.17, 1.0),
                    green: (0.11, 0.54, 0.31, 1.0),
                    green_bg: (0.13, 0.57, 0.33, 0.10),
                    amber: (0.68, 0.40, 0.04, 1.0),
                    amber_bg: (0.74, 0.45, 0.05, 0.11),
                    red: (0.80, 0.20, 0.16, 1.0),
                    red_bg: (0.82, 0.21, 0.17, 0.10),
                    face_neutral: (0.31, 0.33, 0.36),
                    eye: (0.10, 0.08, 0.07),
                    icon_btn: (0.38, 0.41, 0.45, 1.0),
                    badge_bg: (0.93, 0.94, 0.955, 1.0),
                }
            }
        }
    }

    fn lock_unpoison<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn resolve_dark_mode(mtm: MainThreadMarker) -> (bool, Option<bool>) {
        if let Some(theme) = crate::theme_override_from_env() {
            let dark = theme == "dark";
            return (dark, Some(dark));
        }
        let app = NSApplication::sharedApplication(mtm);
        let appearance = app.effectiveAppearance();
        let name = appearance.name().to_string();
        (name.to_ascii_lowercase().contains("dark"), None)
    }

    fn weight_light() -> CGFloat {
        unsafe { NSFontWeightLight }
    }
    fn weight_regular() -> CGFloat {
        unsafe { NSFontWeightRegular }
    }
    fn weight_medium() -> CGFloat {
        unsafe { NSFontWeightMedium }
    }
    fn weight_semibold() -> CGFloat {
        unsafe { NSFontWeightSemibold }
    }

    fn color(c: Rgba) -> Retained<NSColor> {
        NSColor::colorWithSRGBRed_green_blue_alpha(c.0, c.1, c.2, c.3)
    }

    struct FillIvars {
        rgba: Rgba,
        radius: CGFloat,
        border: Option<Rgba>,
    }

    define_class!(
        #[unsafe(super(NSView))]
        #[thread_kind = MainThreadOnly]
        #[ivars = FillIvars]
        struct RoundedFillView;

        impl RoundedFillView {
            #[unsafe(method(drawRect:))]
            fn draw_rect(&self, _dirty: CGRect) {
                let iv = self.ivars();
                let bounds = self.bounds();
                if iv.rgba.3 > 0.0 {
                    color(iv.rgba).setFill();
                    if iv.radius > 0.0 {
                        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                            bounds, iv.radius, iv.radius,
                        )
                        .fill();
                    } else {
                        NSBezierPath::fillRect(bounds);
                    }
                }
                if let Some(border) = iv.border
                    && border.3 > 0.0
                {
                    color(border).setStroke();
                    let inset = CGRect::new(
                        CGPoint::new(bounds.origin.x + 0.5, bounds.origin.y + 0.5),
                        CGSize::new(
                            (bounds.size.width - 1.0).max(0.0),
                            (bounds.size.height - 1.0).max(0.0),
                        ),
                    );
                    let r = (iv.radius - 0.5).max(0.0);
                    let path =
                        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(inset, r, r);
                    path.setLineWidth(1.0);
                    path.stroke();
                }
            }
        }
    );

    impl RoundedFillView {
        fn new(
            mtm: MainThreadMarker,
            frame: CGRect,
            rgba: Rgba,
            radius: CGFloat,
        ) -> Retained<Self> {
            Self::new_bordered(mtm, frame, rgba, radius, None)
        }

        fn new_bordered(
            mtm: MainThreadMarker,
            frame: CGRect,
            rgba: Rgba,
            radius: CGFloat,
            border: Option<Rgba>,
        ) -> Retained<Self> {
            let this = mtm.alloc::<Self>().set_ivars(FillIvars {
                rgba,
                radius,
                border,
            });
            unsafe { msg_send![super(this), initWithFrame: frame] }
        }
    }

    struct BorderOverlayIvars {
        rgba: Rgba,
        radius: CGFloat,
    }

    define_class!(
        #[unsafe(super(NSView))]
        #[thread_kind = MainThreadOnly]
        #[ivars = BorderOverlayIvars]
        struct PanelBorderView;

        impl PanelBorderView {
            #[unsafe(method(hitTest:))]
            fn hit_test(&self, _point: CGPoint) -> *mut NSView {
                std::ptr::null_mut()
            }

            #[unsafe(method(drawRect:))]
            fn draw_rect(&self, _dirty: CGRect) {
                let iv = self.ivars();
                if iv.rgba.3 <= 0.0 {
                    return;
                }
                let b = self.bounds();
                let inset = CGRect::new(
                    CGPoint::new(b.origin.x + 0.5, b.origin.y + 0.5),
                    CGSize::new((b.size.width - 1.0).max(0.0), (b.size.height - 1.0).max(0.0)),
                );
                let r = (iv.radius - 0.5).max(0.0);
                color(iv.rgba).setStroke();
                let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(inset, r, r);
                path.setLineWidth(1.0);
                path.stroke();
            }
        }
    );

    impl PanelBorderView {
        fn new(mtm: MainThreadMarker, rgba: Rgba, radius: CGFloat) -> Retained<Self> {
            let this = mtm
                .alloc::<Self>()
                .set_ivars(BorderOverlayIvars { rgba, radius });
            let frame = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(POPOVER_W, 240.0));
            let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
            view.setTranslatesAutoresizingMaskIntoConstraints(false);
            view
        }
    }

    define_class!(
        #[unsafe(super(NSPanel))]
        #[thread_kind = MainThreadOnly]
        #[ivars = ()]
        struct TrayPanel;

        impl TrayPanel {
            #[unsafe(method(canBecomeKeyWindow))]
            fn can_become_key_window(&self) -> bool {
                true
            }

            #[unsafe(method(canBecomeMainWindow))]
            fn can_become_main_window(&self) -> bool {
                false
            }

            #[unsafe(method(cancelOperation:))]
            fn cancel_operation(&self, _sender: Option<&AnyObject>) {
                self.request_dismiss();
            }

            #[unsafe(method(keyDown:))]
            fn key_down(&self, event: &NSEvent) {
                if event.keyCode() == ESC_KEY_CODE {
                    self.request_dismiss();
                    return;
                }
                unsafe {
                    let _: () = msg_send![super(self), keyDown: event];
                }
            }
        }
    );

    impl TrayPanel {
        fn request_dismiss(&self) {
            if let Some(delegate) = self.delegate() {
                let obj: &AnyObject = ProtocolObject::as_ref(&delegate);
                unsafe {
                    let _: () = msg_send![obj, dismissPanel: self];
                }
            } else {
                self.orderOut(None);
            }
        }

        fn new(mtm: MainThreadMarker) -> Retained<Self> {
            let this = mtm.alloc::<Self>().set_ivars(());
            let rect = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(POPOVER_W, 240.0));
            let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
            let panel: Retained<Self> = unsafe {
                msg_send![
                    super(this),
                    initWithContentRect: rect,
                    styleMask: style,
                    backing: NSBackingStoreType::Buffered,
                    defer: false
                ]
            };
            panel.setFloatingPanel(true);
            panel.setBecomesKeyOnlyIfNeeded(false);
            panel.setWorksWhenModal(true);
            panel.setLevel(NSStatusWindowLevel);
            panel.setOpaque(false);
            panel.setBackgroundColor(Some(&NSColor::clearColor()));
            panel.setHasShadow(true);
            panel.setMovable(false);
            panel.setHidesOnDeactivate(false);
            panel.setAnimationBehavior(NSWindowAnimationBehavior::None);
            panel.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::FullScreenAuxiliary
                    | NSWindowCollectionBehavior::Transient
                    | NSWindowCollectionBehavior::IgnoresCycle,
            );
            panel
        }
    }

    struct HoverIvars {
        base_rgba: Rgba,
        hover_rgba: Rgba,
        radius: CGFloat,
        hovered: Cell<bool>,
    }

    define_class!(
        #[unsafe(super(NSView))]
        #[thread_kind = MainThreadOnly]
        #[ivars = HoverIvars]
        struct HoverHighlightView;

        impl HoverHighlightView {
            #[unsafe(method(drawRect:))]
            fn draw_rect(&self, _dirty: CGRect) {
                let iv = self.ivars();
                let fill = if iv.hovered.get() {
                    iv.hover_rgba
                } else {
                    iv.base_rgba
                };
                if fill.3 <= 0.0 {
                    return;
                }
                color(fill).setFill();
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                    self.bounds(),
                    iv.radius,
                    iv.radius,
                )
                .fill();
            }

            #[unsafe(method(mouseEntered:))]
            fn mouse_entered(&self, _event: &NSEvent) {
                self.ivars().hovered.set(true);
                self.setNeedsDisplay(true);
            }

            #[unsafe(method(mouseExited:))]
            fn mouse_exited(&self, _event: &NSEvent) {
                self.ivars().hovered.set(false);
                self.setNeedsDisplay(true);
            }
        }
    );

    impl HoverHighlightView {
        fn new(
            mtm: MainThreadMarker,
            base_rgba: Rgba,
            hover_rgba: Rgba,
            radius: CGFloat,
        ) -> Retained<Self> {
            let this = mtm.alloc::<Self>().set_ivars(HoverIvars {
                base_rgba,
                hover_rgba,
                radius,
                hovered: Cell::new(false),
            });
            let frame = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(24.0, 24.0));
            let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
            view.setTranslatesAutoresizingMaskIntoConstraints(false);
            let opts = NSTrackingAreaOptions::MouseEnteredAndExited
                | NSTrackingAreaOptions::ActiveAlways
                | NSTrackingAreaOptions::InVisibleRect;
            let area = unsafe {
                NSTrackingArea::initWithRect_options_owner_userInfo(
                    NSTrackingArea::alloc(),
                    CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(0.0, 0.0)),
                    opts,
                    Some(&view),
                    None,
                )
            };
            view.addTrackingArea(&area);
            view
        }
    }

    fn make_hairline(mtm: MainThreadMarker, rgba: Rgba) -> Retained<RoundedFillView> {
        let line = RoundedFillView::new(
            mtm,
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(340.0, 1.0)),
            rgba,
            0.0,
        );
        line.setTranslatesAutoresizingMaskIntoConstraints(false);
        line.heightAnchor()
            .constraintEqualToConstant(1.0)
            .setActive(true);
        line
    }

    fn make_status_dot(mtm: MainThreadMarker, rgba: Rgba) -> Retained<RoundedFillView> {
        let dot = RoundedFillView::new(
            mtm,
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(6.0, 6.0)),
            rgba,
            3.0,
        );
        dot.setTranslatesAutoresizingMaskIntoConstraints(false);
        dot.widthAnchor()
            .constraintEqualToConstant(6.0)
            .setActive(true);
        dot.heightAnchor()
            .constraintEqualToConstant(6.0)
            .setActive(true);
        dot
    }

    struct SpriteDef {
        rgb: Option<(CGFloat, CGFloat, CGFloat)>,
        ex: [usize; 2],
        ey: usize,
        grid: &'static [&'static str],
    }

    fn sprite_for_id(raw_id: &str) -> SpriteDef {
        let id = raw_id
            .trim()
            .trim_start_matches("agent-")
            .trim_end_matches("-cli")
            .trim_end_matches("-code");
        match id {
            "claude" => SpriteDef {
                rgb: Some((0.851, 0.467, 0.341)),
                ex: [3, 8],
                ey: 2,
                grid: &[
                    "..########..",
                    "..########..",
                    "..########..",
                    "############",
                    "############",
                    "..########..",
                    "..########..",
                    "..#.#..#.#..",
                    "..#.#..#.#..",
                ],
            },
            "codex" => SpriteDef {
                rgb: Some((0.498, 0.580, 0.961)),
                ex: [3, 8],
                ey: 3,
                grid: &[
                    "...###.##...",
                    "..########..",
                    ".##########.",
                    "############",
                    "############",
                    "############",
                    ".##########.",
                    "..########..",
                    "...##.###...",
                ],
            },
            "pi" => SpriteDef {
                rgb: Some((0.890, 0.671, 0.227)),
                ex: [3, 8],
                ey: 1,
                grid: &[
                    "############",
                    "############",
                    "############",
                    "############",
                    "..###..###..",
                    "..###..###..",
                    "..###..###..",
                    "..###..####.",
                    "..###..####.",
                ],
            },
            "gemini" => SpriteDef {
                rgb: Some((0.271, 0.659, 0.788)),
                ex: [4, 7],
                ey: 4,
                grid: &[
                    ".....##.....",
                    ".....##.....",
                    "....####....",
                    "..########..",
                    "############",
                    "############",
                    "..########..",
                    "....####....",
                    ".....##.....",
                    ".....##.....",
                ],
            },
            "opencode" => SpriteDef {
                rgb: None,
                ex: [3, 8],
                ey: 3,
                grid: &[
                    ".##########.",
                    ".##########.",
                    ".##########.",
                    ".##########.",
                    ".##########.",
                    ".##########.",
                    ".##########.",
                    ".##########.",
                    ".##########.",
                ],
            },
            "copilot" => SpriteDef {
                rgb: Some((0.431, 0.561, 0.910)),
                ex: [3, 8],
                ey: 3,
                grid: &[
                    "...######...",
                    "..########..",
                    "############",
                    "############",
                    "############",
                    "############",
                    ".##########.",
                    "..########..",
                    "..##....##..",
                ],
            },
            "qwen" => SpriteDef {
                rgb: Some((0.490, 0.471, 0.902)),
                ex: [3, 8],
                ey: 3,
                grid: &[
                    "....####....",
                    "..########..",
                    ".##########.",
                    "############",
                    "############",
                    "############",
                    ".##########.",
                    "..########..",
                    "....####....",
                ],
            },
            "kimi" => SpriteDef {
                rgb: Some((0.357, 0.561, 0.851)),
                ex: [3, 8],
                ey: 3,
                grid: &[
                    "....####....",
                    "..########..",
                    ".##########.",
                    ".##########.",
                    "############",
                    "############",
                    ".##########.",
                    "..##.##.##..",
                    "..#..##..#..",
                ],
            },
            "aider" => SpriteDef {
                rgb: Some((0.365, 0.651, 0.518)),
                ex: [3, 8],
                ey: 3,
                grid: &[
                    "..########..",
                    ".##########.",
                    ".##########.",
                    "############",
                    "############",
                    "############",
                    ".##########.",
                    "..###..###..",
                    "..##....##..",
                ],
            },
            "goose" => SpriteDef {
                rgb: Some((0.839, 0.565, 0.329)),
                ex: [4, 7],
                ey: 2,
                grid: &[
                    "...######...",
                    "..########..",
                    "..########..",
                    "..########..",
                    ".##########.",
                    "############",
                    ".##########.",
                    "..########..",
                    "...#....#...",
                ],
            },
            "crush" => SpriteDef {
                rgb: Some((0.800, 0.455, 0.588)),
                ex: [3, 8],
                ey: 3,
                grid: &[
                    ".##......##.",
                    ".###....###.",
                    ".##########.",
                    "############",
                    "############",
                    "############",
                    ".##########.",
                    "..########..",
                    "..##....##..",
                ],
            },
            "cursor" => SpriteDef {
                rgb: None,
                ex: [4, 7],
                ey: 4,
                grid: &[
                    ".....##.....",
                    "...######...",
                    "..########..",
                    ".##########.",
                    "############",
                    "############",
                    ".##########.",
                    "..########..",
                    "....####....",
                ],
            },
            "cline" => SpriteDef {
                rgb: Some((0.420, 0.620, 0.761)),
                ex: [3, 8],
                ey: 3,
                grid: &[
                    "....####....",
                    "..########..",
                    ".##########.",
                    "############",
                    "############",
                    "############",
                    ".##########.",
                    "..########..",
                    "...##..##...",
                ],
            },
            "agy" => SpriteDef {
                rgb: Some((0.310, 0.576, 0.902)),
                ex: [4, 7],
                ey: 2,
                grid: &[
                    "....####....",
                    "...######...",
                    "..########..",
                    "..########..",
                    ".##########.",
                    ".##########.",
                    ".###....###.",
                    "###......###",
                    "##........##",
                ],
            },
            "kiro-crew" => SpriteDef {
                rgb: Some((0.635, 0.482, 0.910)),
                ex: [4, 7],
                ey: 2,
                grid: &[
                    "...######...",
                    "..########..",
                    ".##########.",
                    ".##########.",
                    ".##########.",
                    ".##########.",
                    ".##########.",
                    ".##########.",
                    ".##..##..##.",
                ],
            },
            "trae" => SpriteDef {
                rgb: Some((0.271, 0.741, 0.525)),
                ex: [4, 8],
                ey: 3,
                grid: &[
                    "############",
                    "############",
                    "############",
                    "############",
                    "############",
                    "############",
                    "############",
                    "..##########",
                    "..##########",
                ],
            },
            "zed" => SpriteDef {
                rgb: Some((0.373, 0.498, 0.839)),
                ex: [3, 8],
                ey: 1,
                grid: &[
                    "############",
                    "############",
                    "############",
                    "############",
                    ".....#####..",
                    "...#####....",
                    ".#####......",
                    "############",
                    "############",
                ],
            },
            "roo" => SpriteDef {
                rgb: None,
                ex: [4, 7],
                ey: 4,
                grid: &[
                    "..##....##..",
                    "..##....##..",
                    "..###..###..",
                    "..########..",
                    "..########..",
                    "..########..",
                    "...######...",
                    "...######...",
                    "....####....",
                ],
            },
            "omp" => SpriteDef {
                rgb: Some((0.878, 0.404, 0.604)),
                ex: [3, 8],
                ey: 2,
                grid: &[
                    ".....##.....",
                    "############",
                    "############",
                    "############",
                    "############",
                    "..##....##..",
                    "..##....##..",
                    "..##....##..",
                    ".###....###.",
                ],
            },
            "freehand" => SpriteDef {
                rgb: Some((0.898, 0.541, 0.310)),
                ex: [4, 7],
                ey: 3,
                grid: &[
                    "..##.##.##..",
                    "..##.##.##..",
                    "..########..",
                    "..########..",
                    "############",
                    "############",
                    "..########..",
                    "..########..",
                    "...######...",
                ],
            },
            other => {
                let hash = other.bytes().fold(0usize, |acc, b| {
                    acc.wrapping_mul(31).wrapping_add(b as usize)
                });
                let shapes: [&[&str]; 3] = [
                    &[
                        "..########..",
                        ".##########.",
                        "############",
                        "############",
                        "############",
                        "############",
                        ".##########.",
                        "..########..",
                        "..##....##..",
                    ],
                    &[
                        "...######...",
                        "..########..",
                        ".##########.",
                        "############",
                        "############",
                        "############",
                        ".##########.",
                        "..########..",
                        "...######...",
                    ],
                    &[
                        ".##########.",
                        "############",
                        "############",
                        "############",
                        "############",
                        "############",
                        "############",
                        ".##########.",
                        "..##....##..",
                    ],
                ];
                SpriteDef {
                    rgb: None,
                    ex: [3, 8],
                    ey: 3,
                    grid: shapes[hash % shapes.len()],
                }
            }
        }
    }

    #[cfg(test)]
    mod sprite_tests {
        use super::*;

        const FACES: [&str; 20] = [
            "claude",
            "codex",
            "pi",
            "gemini",
            "opencode",
            "copilot",
            "qwen",
            "kimi",
            "aider",
            "goose",
            "crush",
            "cursor",
            "cline",
            "agy",
            "kiro-crew",
            "trae",
            "zed",
            "roo",
            "omp",
            "freehand",
        ];

        fn between<'a>(text: &'a str, from: &str, to: &str) -> &'a str {
            let tail = &text[text.find(from).expect(from) + from.len()..];
            &tail[..tail.find(to).expect(to)]
        }

        /// The tray draws the same characters as the main window, whose registry is the source.
        #[test]
        fn every_curated_face_matches_the_frontend_registry() {
            let source = include_str!("../../../../apps/desktop-ui/src/sprites.ts");
            let registry = between(source, "CURATED_SPRITES", "\n};");
            assert_eq!(registry.matches("    ey: ").count(), FACES.len());
            for id in FACES {
                let body = [format!("\n  {id}: {{"), format!("\n  '{id}': {{")]
                    .iter()
                    .find(|head| registry.contains(head.as_str()))
                    .map(|head| between(registry, head, "\n  },"))
                    .unwrap_or_else(|| panic!("{id} is missing in sprites.ts"));
                let grid: Vec<&str> = if body.contains("Array(9).fill(") {
                    vec![between(body, "fill('", "'"); 9]
                } else {
                    between(body, "g: [", "]")
                        .split('\'')
                        .filter(|row| row.len() == 12 && !row.contains(' '))
                        .collect()
                };
                let rgb = between(body, "c: '", "'").strip_prefix('#').map(|hex| {
                    [0, 2, 4].map(|at| u8::from_str_radix(&hex[at..at + 2], 16).expect("hex"))
                });
                for raw in [
                    id.to_string(),
                    format!("agent-{id}"),
                    format!("agent-{id}-cli"),
                ] {
                    let sprite = sprite_for_id(&raw);
                    assert_eq!(sprite.grid, grid, "{raw}");
                    assert_eq!(
                        format!("[{}, {}]", sprite.ex[0], sprite.ex[1]),
                        format!("[{}]", between(body, "ex: [", "]")),
                        "{raw}"
                    );
                    assert_eq!(sprite.ey.to_string(), between(body, "ey: ", ","), "{raw}");
                    assert_eq!(
                        sprite
                            .rgb
                            .map(|c| [c.0, c.1, c.2].map(|v| (v * 255.0).round() as u8)),
                        rgb,
                        "{raw}"
                    );
                }
            }
            assert_eq!(
                sprite_for_id("agent-claude-code").rgb,
                sprite_for_id("claude").rgb
            );
            assert_eq!(
                sprite_for_id("agent-roo-code").grid,
                sprite_for_id("roo").grid
            );
        }
    }

    struct FaceIvars {
        id: String,
        active: bool,
        failed: bool,
        pal: Palette,
    }

    define_class!(
        #[unsafe(super(NSView))]
        #[thread_kind = MainThreadOnly]
        #[ivars = FaceIvars]
        struct PixelFaceView;

        impl PixelFaceView {
            #[unsafe(method(drawRect:))]
            fn draw_rect(&self, _dirty: CGRect) {
                let iv = self.ivars();
                let sprite = sprite_for_id(&iv.id);
                let bounds = self.bounds();
                let rows = sprite.grid.len() as CGFloat;
                let cols = 12.0;
                let px = (bounds.size.width / cols).min(bounds.size.height / rows);
                let ox = (bounds.size.width - cols * px) * 0.5;
                let oy = (bounds.size.height - rows * px) * 0.5;

                let body_rgb = sprite.rgb.unwrap_or(iv.pal.face_neutral);
                let body_alpha = if iv.active {
                    1.0
                } else if iv.failed {
                    0.82
                } else {
                    0.78
                };
                color((body_rgb.0, body_rgb.1, body_rgb.2, body_alpha)).setFill();

                for (r_idx, row) in sprite.grid.iter().enumerate() {
                    for (c_idx, ch) in row.bytes().enumerate() {
                        if ch == b'#' {
                            let x = ox + (c_idx as CGFloat) * px;
                            let y = oy + (rows - 1.0 - r_idx as CGFloat) * px;
                            NSBezierPath::fillRect(CGRect::new(
                                CGPoint::new(x, y),
                                CGSize::new(px + 0.25, px + 0.25),
                            ));
                        }
                    }
                }

                let eye_rgb = if sprite.rgb.is_none() && !iv.pal.dark {
                    (0.96, 0.96, 0.98)
                } else {
                    iv.pal.eye
                };
                color((eye_rgb.0, eye_rgb.1, eye_rgb.2, 1.0)).setFill();
                for x_idx in sprite.ex {
                    if iv.failed {
                        let x = ox + (x_idx as CGFloat - 0.5) * px;
                        let y = oy + (rows - (sprite.ey as CGFloat) - 1.7) * px;
                        NSBezierPath::fillRect(CGRect::new(
                            CGPoint::new(x, y),
                            CGSize::new(px * 2.0, px * 0.72),
                        ));
                    } else {
                        let x = ox + (x_idx as CGFloat) * px;
                        let y = oy + (rows - (sprite.ey as CGFloat) - 2.0) * px;
                        NSBezierPath::fillRect(CGRect::new(
                            CGPoint::new(x, y),
                            CGSize::new(px, px * 2.0),
                        ));
                    }
                }
            }
        }
    );

    impl PixelFaceView {
        fn new(
            mtm: MainThreadMarker,
            id: &str,
            active: bool,
            failed: bool,
            pal: Palette,
        ) -> Retained<Self> {
            let this = mtm.alloc::<Self>().set_ivars(FaceIvars {
                id: id.to_string(),
                active,
                failed,
                pal,
            });
            let frame = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(22.0, 16.0));
            let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
            view.setTranslatesAutoresizingMaskIntoConstraints(false);
            view.widthAnchor()
                .constraintEqualToConstant(22.0)
                .setActive(true);
            view.heightAnchor()
                .constraintEqualToConstant(16.0)
                .setActive(true);
            view
        }
    }

    struct QuotaBarIvars {
        ratio: CGFloat,
        warn: bool,
        pal: Palette,
    }

    define_class!(
        #[unsafe(super(NSView))]
        #[thread_kind = MainThreadOnly]
        #[ivars = QuotaBarIvars]
        struct QuotaBarView;

        impl QuotaBarView {
            #[unsafe(method(drawRect:))]
            fn draw_rect(&self, _dirty: CGRect) {
                let iv = self.ivars();
                let b = self.bounds();
                let r: CGFloat = 2.0;
                color(iv.pal.bar_track).setFill();
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(b, r, r).fill();

                let fill_w = (b.size.width * iv.ratio.clamp(0.0, 1.0)).max(if iv.ratio > 0.0 {
                    4.0
                } else {
                    0.0
                });
                if fill_w > 0.0 {
                    let fill_rgba = if iv.warn { iv.pal.red } else { iv.pal.bar_fill };
                    color(fill_rgba).setFill();
                    let fill_rect = CGRect::new(b.origin, CGSize::new(fill_w, b.size.height));
                    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(fill_rect, r, r).fill();
                }
            }
        }
    );

    impl QuotaBarView {
        fn new(mtm: MainThreadMarker, ratio: f64, warn: bool, pal: Palette) -> Retained<Self> {
            let this = mtm.alloc::<Self>().set_ivars(QuotaBarIvars {
                ratio: ratio as CGFloat,
                warn,
                pal,
            });
            let frame = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(72.0, 5.0));
            let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
            view.setTranslatesAutoresizingMaskIntoConstraints(false);
            view.widthAnchor()
                .constraintEqualToConstant(72.0)
                .setActive(true);
            view.heightAnchor()
                .constraintEqualToConstant(5.0)
                .setActive(true);
            view
        }
    }

    fn brand_asset_for(vendor_name: &str) -> Option<(&'static [u8], bool)> {
        let lower = vendor_name.to_ascii_lowercase();
        if lower.contains("claude") || lower.contains("anthropic") {
            Some((BRAND_CLAUDE, false))
        } else if lower.contains("openai") || lower.contains("chatgpt") || lower.contains("codex") {
            Some((BRAND_OPENAI, true))
        } else if lower.contains("google") || lower.contains("gemini") {
            Some((BRAND_GOOGLE, false))
        } else if lower.contains("deepseek") {
            Some((BRAND_DEEPSEEK, false))
        } else if lower.contains("openrouter") {
            Some((BRAND_OPENROUTER, true))
        } else if lower.contains("kimi") || lower.contains("moonshot") {
            Some((BRAND_KIMI, true))
        } else if lower.contains("qwen") || lower.contains("dashscope") {
            Some((BRAND_QWEN, false))
        } else if lower.contains("zhipu") || lower.contains("glm") {
            Some((BRAND_ZHIPU, false))
        } else if lower.contains("minimax") {
            Some((BRAND_MINIMAX, false))
        } else if lower.contains("copilot") {
            Some((BRAND_COPILOT, true))
        } else {
            None
        }
    }

    fn make_brand_icon(
        mtm: MainThreadMarker,
        vendor_name: &str,
        icon_svg: Option<&str>,
        pal: Palette,
    ) -> Retained<NSView> {
        // Tier 1: Curated built-in top-10 Retina brand assets (zero-copy borrowed bytes).
        let image_spec: Option<(Cow<'static, [u8]>, bool)> = brand_asset_for(vendor_name)
            .map(|(bytes, is_template)| (Cow::Borrowed(bytes), is_template))
            // Tier 2: Dynamic plugin-supplied SVG rendered via pure-Rust `resvg`.
            .or_else(|| {
                icon_svg
                    .and_then(|svg| cached_rasterize_svg_png(svg, 64))
                    .map(|(bytes, is_template)| (Cow::Owned(bytes), is_template))
            });

        if let Some((bytes, is_template)) = image_spec {
            let data = NSData::with_bytes(&bytes);
            if let Some(img) = NSImage::initWithData(NSImage::alloc(), &data) {
                img.setSize(CGSize::new(15.0, 15.0));
                if is_template {
                    img.setTemplate(true);
                }
                let iv = NSImageView::imageViewWithImage(&img, mtm);
                iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
                if is_template {
                    iv.setContentTintColor(Some(&color(pal.ink)));
                }
                iv.setTranslatesAutoresizingMaskIntoConstraints(false);
                iv.widthAnchor()
                    .constraintEqualToConstant(15.0)
                    .setActive(true);
                iv.heightAnchor()
                    .constraintEqualToConstant(15.0)
                    .setActive(true);
                return Retained::into_super(Retained::into_super(iv));
            }
        }

        // Tier 3: Fallback crisp monogram for custom relay URLs without an icon.
        let letter = vendor_name
            .trim()
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_else(|| "V".into());
        let badge = RoundedFillView::new(
            mtm,
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(15.0, 15.0)),
            pal.badge_bg,
            3.5,
        );
        badge.setTranslatesAutoresizingMaskIntoConstraints(false);
        badge
            .widthAnchor()
            .constraintEqualToConstant(15.0)
            .setActive(true);
        badge
            .heightAnchor()
            .constraintEqualToConstant(15.0)
            .setActive(true);
        let lbl = make_label(
            mtm,
            &letter,
            8.5,
            weight_semibold(),
            pal.ink2,
            FontKind::Sans,
            false,
        );
        lbl.setAlignment(NSTextAlignment::Center);
        lbl.setTranslatesAutoresizingMaskIntoConstraints(false);
        badge.addSubview(&lbl);
        lbl.centerXAnchor()
            .constraintEqualToAnchor(&badge.centerXAnchor())
            .setActive(true);
        lbl.centerYAnchor()
            .constraintEqualToAnchor(&badge.centerYAnchor())
            .setActive(true);
        Retained::into_super(badge)
    }

    enum TrayData {
        Showcase {
            kind: String,
            range_override: Option<UsageRange>,
        },
        Live(Box<Live>),
    }

    struct TrayIvars {
        status_item: RefCell<Option<Retained<NSStatusItem>>>,
        icon_dimmed: Cell<bool>,
        panel: RefCell<Option<Retained<TrayPanel>>>,
        global_monitor: RefCell<Option<Retained<AnyObject>>>,
        local_key_monitor: RefCell<Option<Retained<AnyObject>>>,
        lifecycle: RefCell<TrayWindowLifecycle>,
        data: Arc<Mutex<TrayData>>,
        usage_range: Arc<Mutex<UsageRange>>,
        cmd_tx: Arc<Mutex<Option<UnboundedSender<Command>>>>,
        locale: Arc<Mutex<Locale>>,
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[ivars = TrayIvars]
        struct TrayController;

        unsafe impl NSObjectProtocol for TrayController {}

        unsafe impl NSWindowDelegate for TrayController {
            #[unsafe(method(windowDidResignKey:))]
            fn window_did_resign_key(&self, _notification: &NSNotification) {
                let screenshot_mode =
                    std::env::var_os("ZENPIE_TRAY_SCREENSHOT").is_some_and(|v| !v.is_empty());
                if screenshot_mode {
                    return;
                }
                let mtm = MainThreadMarker::from(self);
                if self.is_mouse_in_status_button(mtm) {
                    return;
                }
                self.close_panel();
            }
        }

        impl TrayController {
            #[unsafe(method(togglePanel:))]
            fn toggle_panel(&self, _sender: Option<&AnyObject>) {
                let mtm = MainThreadMarker::from(self);
                self.toggle_impl(mtm);
            }

            #[unsafe(method(dismissPanel:))]
            fn dismiss_panel(&self, _sender: Option<&AnyObject>) {
                self.close_panel();
            }

            #[unsafe(method(openMainWindow:))]
            fn open_main_window(&self, _sender: Option<&AnyObject>) {
                self.close_panel();
                launch_gui_process(TrayDeepLink::Default);
            }

            #[unsafe(method(openLivePage:))]
            fn open_live_page(&self, _sender: Option<&AnyObject>) {
                self.close_panel();
                launch_gui_process(TrayDeepLink::Live);
            }

            #[unsafe(method(openVendorsPage:))]
            fn open_vendors_page(&self, _sender: Option<&AnyObject>) {
                self.close_panel();
                launch_gui_process(TrayDeepLink::Vendors);
            }

            #[unsafe(method(openUsagePage:))]
            fn open_usage_page(&self, _sender: Option<&AnyObject>) {
                self.close_panel();
                launch_gui_process(TrayDeepLink::Usage);
            }

            #[unsafe(method(refreshNow:))]
            fn refresh_now(&self, _sender: Option<&AnyObject>) {
                self.request_backend_refresh();
            }

            #[unsafe(method(cycleUsageRange:))]
            fn cycle_usage_range(&self, _sender: Option<&AnyObject>) {
                let mtm = MainThreadMarker::from(self);
                let next_range = {
                    let mut guard = lock_unpoison(&self.ivars().usage_range);
                    *guard = guard.next();
                    *guard
                };
                {
                    let mut data = lock_unpoison(&self.ivars().data);
                    match &mut *data {
                        TrayData::Showcase { range_override, .. } => {
                            *range_override = Some(next_range);
                        }
                        // Keep the last confirmed range and values together until the response arrives.
                        TrayData::Live(_) => {}
                    }
                }
                if let Some(tx) = lock_unpoison(&self.ivars().cmd_tx).as_ref() {
                    let _ = tx.send(Command::LoadUsageSummary(UsageSummaryQuery {
                        range: Some(next_range.query_str().into()),
                        ..Default::default()
                    }));
                }
                self.rebuild_content(mtm);
            }

            #[unsafe(method(quitTray:))]
            fn quit_tray(&self, _sender: Option<&AnyObject>) {
                let mtm = MainThreadMarker::from(self);
                self.close_panel();
                NSApplication::sharedApplication(mtm).terminate(None);
            }
        }
    );

    impl TrayController {
        fn new(
            mtm: MainThreadMarker,
            data: Arc<Mutex<TrayData>>,
            usage_range: Arc<Mutex<UsageRange>>,
            cmd_tx: Arc<Mutex<Option<UnboundedSender<Command>>>>,
            locale: Arc<Mutex<Locale>>,
        ) -> Retained<Self> {
            let this = mtm.alloc::<Self>().set_ivars(TrayIvars {
                status_item: RefCell::new(None),
                icon_dimmed: Cell::new(false),
                panel: RefCell::new(None),
                global_monitor: RefCell::new(None),
                local_key_monitor: RefCell::new(None),
                lifecycle: RefCell::new(TrayWindowLifecycle::new()),
                data,
                usage_range,
                cmd_tx,
                locale,
            });
            unsafe { msg_send![super(this), init] }
        }

        fn current_locale(&self) -> Locale {
            *lock_unpoison(&self.ivars().locale)
        }

        fn update_status_tooltip(&self, mtm: MainThreadMarker) {
            let tip = tray_text(self.current_locale(), TrayKey::TooltipDefault);
            if let Some(item) = self.ivars().status_item.borrow().as_ref()
                && let Some(button) = item.button(mtm)
            {
                button.setToolTip(Some(&NSString::from_str(tip)));
            }
        }

        fn update_status_icon_opacity(&self, mtm: MainThreadMarker, service_down: bool) {
            if self.ivars().icon_dimmed.get() == service_down {
                return;
            }
            self.ivars().icon_dimmed.set(service_down);
            if let Some(item) = self.ivars().status_item.borrow().as_ref()
                && let Some(button) = item.button(mtm)
            {
                button.setAlphaValue(status_icon_alpha(service_down));
            }
        }

        fn current_range(&self) -> UsageRange {
            *lock_unpoison(&self.ivars().usage_range)
        }

        fn request_backend_refresh(&self) {
            let range = self.current_range();
            if let Some(tx) = lock_unpoison(&self.ivars().cmd_tx).as_ref() {
                send_tray_refresh(tx, range);
            }
        }

        fn setup_status_item(&self, mtm: MainThreadMarker) {
            let bar = NSStatusBar::systemStatusBar();
            let item = bar.statusItemWithLength(NSSquareStatusItemLength);
            if let Some(button) = item.button(mtm) {
                if let Some(img) = load_status_icon() {
                    button.setImage(Some(&img));
                } else {
                    button.setTitle(&NSString::from_str("Z"));
                }
                unsafe {
                    button.setTarget(Some(self));
                    button.setAction(Some(sel!(togglePanel:)));
                }
                let tip = tray_text(self.current_locale(), TrayKey::TooltipDefault);
                button.setToolTip(Some(&NSString::from_str(tip)));
                button.setAlphaValue(TRAY_ICON_ALPHA_NORMAL);
            }

            let panel = TrayPanel::new(mtm);
            panel.setDelegate(Some(ProtocolObject::from_ref(self)));

            *self.ivars().status_item.borrow_mut() = Some(item);
            *self.ivars().panel.borrow_mut() = Some(panel);
        }

        fn is_panel_shown(&self) -> bool {
            self.ivars()
                .panel
                .borrow()
                .as_ref()
                .is_some_and(|p| p.isVisible())
        }

        fn status_button_screen_rect(&self, mtm: MainThreadMarker) -> Option<CGRect> {
            let item = self.ivars().status_item.borrow().clone()?;
            let button = item.button(mtm)?;
            let win = button.window()?;
            let in_win = button.convertRect_toView(button.bounds(), None);
            Some(win.convertRectToScreen(in_win))
        }

        fn is_mouse_in_status_button(&self, mtm: MainThreadMarker) -> bool {
            let Some(rect) = self.status_button_screen_rect(mtm) else {
                return false;
            };
            let pt = NSEvent::mouseLocation();
            pt.x >= rect.origin.x
                && pt.x <= rect.origin.x + rect.size.width
                && pt.y >= rect.origin.y
                && pt.y <= rect.origin.y + rect.size.height
        }

        fn install_dismiss_monitors(&self) {
            self.remove_dismiss_monitors();
            let ctrl_ptr = (self as *const TrayController) as usize;
            let global_mask = NSEventMask::LeftMouseDown
                | NSEventMask::RightMouseDown
                | NSEventMask::OtherMouseDown;
            let global_block = RcBlock::new(move |_event: NonNull<NSEvent>| {
                if let Some(mtm) = MainThreadMarker::new() {
                    let ctrl = unsafe { &*(ctrl_ptr as *const TrayController) };
                    if ctrl.is_panel_shown() && !ctrl.is_mouse_in_status_button(mtm) {
                        ctrl.close_panel();
                    }
                }
            });
            let global_mon =
                NSEvent::addGlobalMonitorForEventsMatchingMask_handler(global_mask, &global_block);
            *self.ivars().global_monitor.borrow_mut() = global_mon;

            let local_block = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
                let ev = unsafe { event.as_ref() };
                if ev.keyCode() == ESC_KEY_CODE
                    && let Some(_mtm) = MainThreadMarker::new()
                {
                    let ctrl = unsafe { &*(ctrl_ptr as *const TrayController) };
                    if ctrl.is_panel_shown() {
                        ctrl.close_panel();
                        return std::ptr::null_mut();
                    }
                }
                event.as_ptr()
            });
            let local_mon = unsafe {
                NSEvent::addLocalMonitorForEventsMatchingMask_handler(
                    NSEventMask::KeyDown,
                    &local_block,
                )
            };
            *self.ivars().local_key_monitor.borrow_mut() = local_mon;
        }

        fn remove_dismiss_monitors(&self) {
            let global_mon = self.ivars().global_monitor.borrow_mut().take();
            let local_mon = self.ivars().local_key_monitor.borrow_mut().take();
            if let Some(mon) = global_mon {
                unsafe { NSEvent::removeMonitor(&mon) };
            }
            if let Some(mon) = local_mon {
                unsafe { NSEvent::removeMonitor(&mon) };
            }
        }

        fn toggle_impl(&self, mtm: MainThreadMarker) {
            if self.is_panel_shown() {
                self.close_panel();
            } else {
                self.show_panel(mtm);
            }
        }

        fn show_panel(&self, mtm: MainThreadMarker) {
            let screenshot_mode =
                std::env::var_os("ZENPIE_TRAY_SCREENSHOT").is_some_and(|v| !v.is_empty());
            self.request_backend_refresh();
            self.rebuild_content(mtm);
            self.ivars().lifecycle.borrow_mut().on_popup_opening();
            if let Some(panel) = self.ivars().panel.borrow().clone() {
                if screenshot_mode {
                    panel.orderFront(None);
                } else {
                    panel.makeKeyAndOrderFront(None);
                    let app = NSApplication::sharedApplication(mtm);
                    if app.respondsToSelector(sel!(activate)) {
                        app.activate();
                    } else {
                        #[expect(deprecated)]
                        app.activateIgnoringOtherApps(true);
                    }
                    self.install_dismiss_monitors();
                }
            }
        }

        fn close_panel(&self) {
            self.remove_dismiss_monitors();
            let was_open = !self.ivars().lifecycle.borrow().is_tray_idle();
            if was_open {
                self.ivars().lifecycle.borrow_mut().on_popup_closed();
            }
            if let Some(panel) = self.ivars().panel.borrow().clone() {
                panel.orderOut(None);
                panel.setContentViewController(None);
            }
            if was_open {
                reclaim_tray_idle_memory();
            }
        }

        fn refresh_if_open(&self, mtm: MainThreadMarker) {
            if self.is_panel_shown() {
                self.rebuild_content(mtm);
            }
        }

        fn position_panel(&self, mtm: MainThreadMarker, panel: &TrayPanel, height: CGFloat) {
            let anchor_rect = self.status_button_screen_rect(mtm).unwrap_or_else(|| {
                CGRect::new(CGPoint::new(800.0, 900.0), CGSize::new(24.0, 24.0))
            });
            let anchor_center = CGPoint::new(
                anchor_rect.origin.x + anchor_rect.size.width * 0.5,
                anchor_rect.origin.y + anchor_rect.size.height * 0.5,
            );
            let screens = NSScreen::screens(mtm);
            let target_screen = screens
                .iter()
                .find(|s| {
                    let f = s.frame();
                    anchor_center.x >= f.origin.x
                        && anchor_center.x <= f.origin.x + f.size.width
                        && anchor_center.y >= f.origin.y
                        && anchor_center.y <= f.origin.y + f.size.height
                })
                .or_else(|| NSScreen::mainScreen(mtm));
            let visible = target_screen
                .map(|s| s.visibleFrame())
                .unwrap_or_else(|| CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(1440.0, 875.0)));
            let frame = compute_panel_frame(
                PanelRect {
                    x: anchor_rect.origin.x,
                    y: anchor_rect.origin.y,
                    width: anchor_rect.size.width,
                    height: anchor_rect.size.height,
                },
                PanelRect {
                    x: visible.origin.x,
                    y: visible.origin.y,
                    width: visible.size.width,
                    height: visible.size.height,
                },
                POPOVER_W,
                height,
            );
            panel.setFrame_display(
                CGRect::new(
                    CGPoint::new(frame.x, frame.y),
                    CGSize::new(frame.width, frame.height),
                ),
                true,
            );
            panel.invalidateShadow();
        }

        fn rebuild_content(&self, mtm: MainThreadMarker) {
            let range = self.current_range();
            let locale = self.current_locale();
            let snap = {
                let data = lock_unpoison(&self.ivars().data);
                match &*data {
                    TrayData::Showcase {
                        kind,
                        range_override,
                    } => {
                        let mut sum = showcase_summary(kind, locale).unwrap_or_default();
                        if let Some(ov) = range_override
                            && let Some(u) = sum.usage.as_mut()
                        {
                            u.range = *ov;
                        }
                        sum
                    }
                    TrayData::Live(live) => {
                        TraySummary::from_live_with_range_locale(live, range, locale)
                    }
                }
            };
            self.update_status_icon_opacity(mtm, snap.service_down);
            let (dark, forced_dark) = resolve_dark_mode(mtm);
            let pal = Palette::for_mode(dark);
            let screenshot_mode =
                std::env::var_os("ZENPIE_TRAY_SCREENSHOT").is_some_and(|v| !v.is_empty());
            let (view, height) = build_panel_view(mtm, &snap, self, pal, locale, !screenshot_mode);
            let vc = NSViewController::new(mtm);
            vc.setView(&view);
            if let Some(panel) = self.ivars().panel.borrow().clone() {
                if let Some(force) = forced_dark {
                    let appearance_name = unsafe {
                        if force {
                            NSAppearanceNameDarkAqua
                        } else {
                            NSAppearanceNameAqua
                        }
                    };
                    if let Some(app_appearance) = NSAppearance::appearanceNamed(appearance_name) {
                        panel.setAppearance(Some(&app_appearance));
                    }
                }
                panel.setContentViewController(Some(&vc));
                self.position_panel(mtm, &panel, height);
            }
        }

        fn capture_screenshot(&self, mtm: MainThreadMarker, path: &Path) {
            self.show_panel(mtm);
            let Some(panel) = self.ivars().panel.borrow().clone() else {
                return;
            };
            let Some(vc) = panel.contentViewController() else {
                return;
            };
            let view = vc.view();
            view.layoutSubtreeIfNeeded();
            let bounds = view.bounds();
            let Some(rep): Option<Retained<NSBitmapImageRep>> =
                view.bitmapImageRepForCachingDisplayInRect(bounds)
            else {
                return;
            };
            view.cacheDisplayInRect_toBitmapImageRep(bounds, &rep);
            let empty_props = NSDictionary::new();
            if let Some(png_data) = unsafe {
                rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &empty_props)
            } {
                let bytes = png_data.to_vec();
                let _ = std::fs::write(path, bytes);
            }
        }
    }

    fn send_tray_refresh(tx: &UnboundedSender<Command>, range: UsageRange) {
        let _ = tx.send(Command::RefreshProviderQuotas);
        let _ = tx.send(Command::LoadUsageSummary(UsageSummaryQuery {
            range: Some(range.query_str().into()),
            ..Default::default()
        }));
        let _ = tx.send(Command::LoadUsageTraces(UsageTracesQuery {
            range: Some("today".into()),
            limit: Some(12),
            ..Default::default()
        }));
    }

    fn load_status_icon() -> Option<Retained<NSImage>> {
        let data = NSData::with_bytes(ICON_PNG);
        let img = NSImage::initWithData(NSImage::alloc(), &data)?;
        img.setSize(CGSize::new(18.0, 18.0));
        img.setTemplate(true);
        Some(img)
    }

    #[derive(Clone, Copy)]
    enum FontKind {
        Sans,
        Tabular,
        Mono,
    }

    fn make_label(
        mtm: MainThreadMarker,
        text: &str,
        size: CGFloat,
        weight: CGFloat,
        rgba: Rgba,
        kind: FontKind,
        truncate_tail: bool,
    ) -> Retained<NSTextField> {
        let tf = NSTextField::labelWithString(&NSString::from_str(text), mtm);
        let font = match kind {
            FontKind::Sans => NSFont::systemFontOfSize_weight(size, weight),
            FontKind::Tabular => NSFont::monospacedDigitSystemFontOfSize_weight(size, weight),
            FontKind::Mono => NSFont::monospacedSystemFontOfSize_weight(size, weight),
        };
        tf.setFont(Some(&font));
        tf.setTextColor(Some(&color(rgba)));
        tf.setMaximumNumberOfLines(1);
        if truncate_tail {
            tf.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        }
        tf
    }

    fn make_row(mtm: MainThreadMarker, left: &NSView, right: &NSView) -> Retained<NSStackView> {
        let spacer = NSView::new(mtm);
        spacer.setContentHuggingPriority_forOrientation(
            NSLayoutPriorityDefaultLow,
            NSLayoutConstraintOrientation::Horizontal,
        );
        spacer.setContentCompressionResistancePriority_forOrientation(
            NSLayoutPriorityDefaultLow,
            NSLayoutConstraintOrientation::Horizontal,
        );
        let row = NSStackView::new(mtm);
        row.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
        row.setAlignment(NSLayoutAttribute::CenterY);
        row.setSpacing(6.0);
        row.addArrangedSubview(left);
        row.addArrangedSubview(&spacer);
        row.addArrangedSubview(right);
        row
    }

    fn make_status_pill(
        mtm: MainThreadMarker,
        text: &str,
        tone: StatusTone,
        pal: Palette,
    ) -> Retained<RoundedFillView> {
        let (fg, bg) = match tone {
            StatusTone::Live => (pal.green, pal.green_bg),
            StatusTone::Warn => (pal.amber, pal.amber_bg),
            StatusTone::Error => (pal.red, pal.red_bg),
            StatusTone::Neutral => (pal.muted, pal.pill_neutral_bg),
        };
        let pill = RoundedFillView::new(
            mtm,
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(40.0, 18.0)),
            bg,
            4.5,
        );
        pill.setTranslatesAutoresizingMaskIntoConstraints(false);
        pill.setContentHuggingPriority_forOrientation(
            NSLayoutPriorityRequired,
            NSLayoutConstraintOrientation::Horizontal,
        );
        pill.setContentCompressionResistancePriority_forOrientation(
            NSLayoutPriorityRequired,
            NSLayoutConstraintOrientation::Horizontal,
        );

        let lbl = make_label(
            mtm,
            text,
            10.5,
            weight_medium(),
            fg,
            FontKind::Tabular,
            false,
        );
        lbl.setTranslatesAutoresizingMaskIntoConstraints(false);
        lbl.setContentCompressionResistancePriority_forOrientation(
            NSLayoutPriorityRequired,
            NSLayoutConstraintOrientation::Horizontal,
        );
        pill.addSubview(&lbl);
        let pad = NSArray::from_retained_slice(&[
            lbl.leadingAnchor()
                .constraintEqualToAnchor_constant(&pill.leadingAnchor(), 5.5),
            lbl.trailingAnchor()
                .constraintEqualToAnchor_constant(&pill.trailingAnchor(), -5.5),
            lbl.topAnchor()
                .constraintEqualToAnchor_constant(&pill.topAnchor(), 1.5),
            lbl.bottomAnchor()
                .constraintEqualToAnchor_constant(&pill.bottomAnchor(), -1.5),
        ]);
        NSLayoutConstraint::activateConstraints(&pad);
        pill
    }

    fn make_icon_button(
        mtm: MainThreadMarker,
        symbol: &str,
        fallback_glyph: &str,
        tooltip: &str,
        action: objc2::runtime::Sel,
        controller: &TrayController,
        pal: Palette,
    ) -> Retained<NSView> {
        let host = HoverHighlightView::new(mtm, (0.0, 0.0, 0.0, 0.0), pal.hover, 6.0);
        host.widthAnchor()
            .constraintEqualToConstant(24.0)
            .setActive(true);
        host.heightAnchor()
            .constraintEqualToConstant(24.0)
            .setActive(true);

        let btn = if let Some(base) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str(symbol),
            Some(&NSString::from_str(tooltip)),
        ) {
            let cfg = NSImageSymbolConfiguration::configurationWithPointSize_weight_scale(
                11.5,
                weight_light(),
                NSImageSymbolScale::Medium,
            );
            let styled = base.imageWithSymbolConfiguration(&cfg).unwrap_or(base);
            styled.setTemplate(true);
            unsafe {
                NSButton::buttonWithImage_target_action(
                    &styled,
                    Some(controller),
                    Some(action),
                    mtm,
                )
            }
        } else {
            unsafe {
                NSButton::buttonWithTitle_target_action(
                    &NSString::from_str(fallback_glyph),
                    Some(controller),
                    Some(action),
                    mtm,
                )
            }
        };
        btn.setBordered(false);
        btn.setContentTintColor(Some(&color(pal.icon_btn)));
        btn.setToolTip(Some(&NSString::from_str(tooltip)));
        btn.setTranslatesAutoresizingMaskIntoConstraints(false);
        host.addSubview(&btn);

        let pins = NSArray::from_retained_slice(&[
            btn.leadingAnchor()
                .constraintEqualToAnchor(&host.leadingAnchor()),
            btn.trailingAnchor()
                .constraintEqualToAnchor(&host.trailingAnchor()),
            btn.topAnchor().constraintEqualToAnchor(&host.topAnchor()),
            btn.bottomAnchor()
                .constraintEqualToAnchor(&host.bottomAnchor()),
        ]);
        NSLayoutConstraint::activateConstraints(&pins);
        Retained::into_super(host)
    }

    fn make_link_button(
        mtm: MainThreadMarker,
        title: &str,
        controller: &TrayController,
        action: objc2::runtime::Sel,
        pal: Palette,
    ) -> Retained<NSButton> {
        let btn = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str(title),
                Some(controller),
                Some(action),
                mtm,
            )
        };
        btn.setBordered(false);
        btn.setFont(Some(&NSFont::systemFontOfSize_weight(
            11.0,
            weight_medium(),
        )));
        btn.setContentTintColor(Some(&color(pal.muted)));
        btn.setContentCompressionResistancePriority_forOrientation(
            NSLayoutPriorityRequired,
            NSLayoutConstraintOrientation::Horizontal,
        );
        btn
    }

    struct HoverBox<'a> {
        tooltip: Option<&'a str>,
        inset_x: CGFloat,
        inset_y: CGFloat,
        base_rgba: Rgba,
    }

    fn wrap_hover_action(
        mtm: MainThreadMarker,
        content: &NSView,
        controller: &TrayController,
        action: objc2::runtime::Sel,
        spec: HoverBox<'_>,
        pal: Palette,
    ) -> Retained<NSView> {
        let host = HoverHighlightView::new(mtm, spec.base_rgba, pal.hover, 7.0);
        content.setTranslatesAutoresizingMaskIntoConstraints(false);
        host.addSubview(content);

        let hit = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str(""),
                Some(controller),
                Some(action),
                mtm,
            )
        };
        hit.setBordered(false);
        if let Some(tip) = spec.tooltip {
            hit.setToolTip(Some(&NSString::from_str(tip)));
        }
        hit.setTranslatesAutoresizingMaskIntoConstraints(false);
        host.addSubview(&hit);

        let pins = NSArray::from_retained_slice(&[
            content
                .leadingAnchor()
                .constraintEqualToAnchor_constant(&host.leadingAnchor(), spec.inset_x),
            content
                .trailingAnchor()
                .constraintEqualToAnchor_constant(&host.trailingAnchor(), -spec.inset_x),
            content
                .topAnchor()
                .constraintEqualToAnchor_constant(&host.topAnchor(), spec.inset_y),
            content
                .bottomAnchor()
                .constraintEqualToAnchor_constant(&host.bottomAnchor(), -spec.inset_y),
            hit.leadingAnchor()
                .constraintEqualToAnchor(&host.leadingAnchor()),
            hit.trailingAnchor()
                .constraintEqualToAnchor(&host.trailingAnchor()),
            hit.topAnchor().constraintEqualToAnchor(&host.topAnchor()),
            hit.bottomAnchor()
                .constraintEqualToAnchor(&host.bottomAnchor()),
        ]);
        NSLayoutConstraint::activateConstraints(&pins);
        Retained::into_super(host)
    }

    fn wrap_open_row(
        mtm: MainThreadMarker,
        content: &NSView,
        controller: &TrayController,
        action: objc2::runtime::Sel,
        inset_y: CGFloat,
        pal: Palette,
    ) -> Retained<NSView> {
        wrap_hover_action(
            mtm,
            content,
            controller,
            action,
            HoverBox {
                tooltip: None,
                inset_x: 6.0,
                inset_y,
                base_rgba: (0.0, 0.0, 0.0, 0.0),
            },
            pal,
        )
    }

    fn add_full_width(stack: &NSStackView, child: &NSView) {
        stack.addArrangedSubview(child);
        child
            .widthAnchor()
            .constraintEqualToAnchor(&stack.widthAnchor())
            .setActive(true);
    }

    fn add_bleed_row(stack: &NSStackView, row: &NSView) {
        stack.addArrangedSubview(row);
        row.leadingAnchor()
            .constraintEqualToAnchor_constant(&stack.leadingAnchor(), -6.0)
            .setActive(true);
        row.trailingAnchor()
            .constraintEqualToAnchor_constant(&stack.trailingAnchor(), 6.0)
            .setActive(true);
    }

    fn make_vendor_left(
        mtm: MainThreadMarker,
        v: &TrayQuotaEntry,
        shrink_name: bool,
        pal: Palette,
    ) -> Retained<NSStackView> {
        let left = NSStackView::new(mtm);
        left.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
        left.setAlignment(NSLayoutAttribute::CenterY);
        left.setSpacing(7.0);
        let logo = make_brand_icon(mtm, &v.name, v.icon_svg.as_deref(), pal);
        let name = make_label(
            mtm,
            &v.name,
            12.5,
            weight_medium(),
            pal.ink,
            FontKind::Sans,
            true,
        );
        if shrink_name {
            name.setContentCompressionResistancePriority_forOrientation(
                NSLayoutPriorityDefaultLow,
                NSLayoutConstraintOrientation::Horizontal,
            );
        }
        left.addArrangedSubview(&logo);
        left.addArrangedSubview(&name);
        left
    }

    fn build_header(
        mtm: MainThreadMarker,
        snap: &TraySummary,
        controller: &TrayController,
        pal: Palette,
        locale: Locale,
    ) -> Retained<NSStackView> {
        let (dot_rgba, state_text, state_rgba) = if snap.service_down {
            (
                pal.red,
                tray_text(locale, TrayKey::StatusServiceDown).to_string(),
                pal.red,
            )
        } else if snap.live_count > 0 {
            let count_str = snap.live_count.to_string();
            (
                pal.green,
                tray_fmt(locale, TrayKey::StatusActiveCount, &[("count", &count_str)]),
                pal.muted,
            )
        } else if snap.vendors.iter().any(|v| v.warn) {
            (
                pal.amber,
                tray_text(locale, TrayKey::StatusQuotaWarn).to_string(),
                pal.amber,
            )
        } else {
            (
                pal.green,
                tray_text(locale, TrayKey::StatusIdle).to_string(),
                pal.muted,
            )
        };

        let left = NSStackView::new(mtm);
        left.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
        left.setAlignment(NSLayoutAttribute::CenterY);
        left.setSpacing(7.0);
        let dot = make_status_dot(mtm, dot_rgba);
        let title = make_label(
            mtm,
            tray_text(locale, TrayKey::AppName),
            13.0,
            weight_semibold(),
            pal.ink,
            FontKind::Sans,
            false,
        );
        let state = make_label(
            mtm,
            &state_text,
            11.5,
            weight_regular(),
            state_rgba,
            FontKind::Tabular,
            false,
        );
        left.addArrangedSubview(&dot);
        left.addArrangedSubview(&title);
        left.addArrangedSubview(&state);

        let actions = NSStackView::new(mtm);
        actions.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
        actions.setAlignment(NSLayoutAttribute::CenterY);
        actions.setSpacing(3.0);

        let btn_refresh = make_icon_button(
            mtm,
            "arrow.clockwise",
            "↻",
            tray_text(locale, TrayKey::MenuRefresh),
            sel!(refreshNow:),
            controller,
            pal,
        );
        let btn_open = make_icon_button(
            mtm,
            "arrow.up.right.square",
            "↗",
            tray_text(locale, TrayKey::MenuOpen),
            sel!(openMainWindow:),
            controller,
            pal,
        );
        let btn_quit = make_icon_button(
            mtm,
            "power",
            "⏻",
            tray_text(locale, TrayKey::MenuQuit),
            sel!(quitTray:),
            controller,
            pal,
        );
        actions.addArrangedSubview(&btn_refresh);
        actions.addArrangedSubview(&btn_open);
        actions.addArrangedSubview(&btn_quit);

        let bar = make_row(mtm, &left, &actions);
        bar.heightAnchor()
            .constraintGreaterThanOrEqualToConstant(24.0)
            .setActive(true);
        bar
    }

    fn build_section_header(
        mtm: MainThreadMarker,
        title: &str,
        link_title: Option<String>,
        controller: &TrayController,
        action: objc2::runtime::Sel,
        pal: Palette,
    ) -> Retained<NSStackView> {
        let left = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str(title),
                Some(controller),
                Some(action),
                mtm,
            )
        };
        left.setBordered(false);
        left.setAlignment(NSTextAlignment::Left);
        left.setFont(Some(&NSFont::systemFontOfSize_weight(
            11.0,
            weight_medium(),
        )));
        left.setContentTintColor(Some(&color(pal.subtle)));
        left.setContentHuggingPriority_forOrientation(
            NSLayoutPriorityRequired,
            NSLayoutConstraintOrientation::Horizontal,
        );
        left.setContentCompressionResistancePriority_forOrientation(
            NSLayoutPriorityRequired,
            NSLayoutConstraintOrientation::Horizontal,
        );
        if let Some(link) = link_title {
            let right = make_link_button(mtm, &link, controller, action, pal);
            make_row(mtm, &left, &right)
        } else {
            let empty = NSView::new(mtm);
            make_row(mtm, &left, &empty)
        }
    }

    fn build_request_row(
        mtm: MainThreadMarker,
        r: &TrayRequestRow,
        controller: &TrayController,
        pal: Palette,
    ) -> Retained<NSView> {
        let row = NSStackView::new(mtm);
        row.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
        row.setAlignment(NSLayoutAttribute::CenterY);
        row.setSpacing(10.0);

        let face = PixelFaceView::new(mtm, &r.canonical_id, r.active, r.failed, pal);
        row.addArrangedSubview(&face);

        let col = NSStackView::new(mtm);
        col.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
        col.setAlignment(NSLayoutAttribute::Leading);
        col.setSpacing(3.0);

        // Line 1: Agent + SF Mono Model (truncatable) ... Semantic Micro-Pill
        let title_left = NSStackView::new(mtm);
        title_left.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
        title_left.setAlignment(NSLayoutAttribute::FirstBaseline);
        title_left.setSpacing(6.0);

        let agent_lbl = make_label(
            mtm,
            &r.agent_name,
            12.5,
            weight_medium(),
            pal.ink,
            FontKind::Sans,
            true,
        );
        agent_lbl.setContentCompressionResistancePriority_forOrientation(
            NSLayoutPriorityDefaultHigh,
            NSLayoutConstraintOrientation::Horizontal,
        );
        agent_lbl.setContentHuggingPriority_forOrientation(
            NSLayoutPriorityRequired,
            NSLayoutConstraintOrientation::Horizontal,
        );
        title_left.addArrangedSubview(&agent_lbl);

        if !r.model.is_empty() {
            let model_lbl = make_label(
                mtm,
                &r.model,
                11.0,
                weight_regular(),
                pal.muted,
                FontKind::Mono,
                true,
            );
            model_lbl.setContentCompressionResistancePriority_forOrientation(
                NSLayoutPriorityDefaultLow,
                NSLayoutConstraintOrientation::Horizontal,
            );
            title_left.addArrangedSubview(&model_lbl);
        }

        let pill = make_status_pill(mtm, &r.status_text, r.tone, pal);
        let line1 = make_row(mtm, &title_left, &pill);
        add_full_width(&col, &line1);

        // Line 2: SF Mono Telemetry left (TPS / TTFT) ... Right (Input / Cache / Output / Elapsed)
        let left_tel = make_label(
            mtm,
            &r.telemetry_left,
            10.5,
            weight_regular(),
            pal.muted,
            FontKind::Mono,
            true,
        );
        left_tel.setContentCompressionResistancePriority_forOrientation(
            NSLayoutPriorityDefaultLow,
            NSLayoutConstraintOrientation::Horizontal,
        );
        let right_tel = make_label(
            mtm,
            &r.telemetry_right,
            10.5,
            weight_regular(),
            pal.subtle,
            FontKind::Mono,
            false,
        );
        right_tel.setContentCompressionResistancePriority_forOrientation(
            NSLayoutPriorityRequired,
            NSLayoutConstraintOrientation::Horizontal,
        );
        right_tel.setContentHuggingPriority_forOrientation(
            NSLayoutPriorityRequired,
            NSLayoutConstraintOrientation::Horizontal,
        );

        let line2 = make_row(mtm, &left_tel, &right_tel);
        add_full_width(&col, &line2);

        row.addArrangedSubview(&col);
        wrap_open_row(mtm, &row, controller, sel!(openLivePage:), 4.0, pal)
    }

    fn build_meter_right(
        mtm: MainThreadMarker,
        m: &TrayQuotaMeter,
        pct_min_w: CGFloat,
        pal: Palette,
    ) -> Retained<NSStackView> {
        let right = NSStackView::new(mtm);
        right.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
        right.setAlignment(NSLayoutAttribute::CenterY);
        right.setSpacing(8.0);
        right.setContentCompressionResistancePriority_forOrientation(
            NSLayoutPriorityRequired,
            NSLayoutConstraintOrientation::Horizontal,
        );

        let bar = QuotaBarView::new(mtm, m.ratio, m.warn, pal);
        right.addArrangedSubview(&bar);

        let val = make_label(
            mtm,
            &m.pct_text,
            11.0,
            if m.warn {
                weight_semibold()
            } else {
                weight_medium()
            },
            if m.warn { pal.red } else { pal.ink },
            FontKind::Mono,
            false,
        );
        val.setAlignment(NSTextAlignment::Right);
        val.setContentCompressionResistancePriority_forOrientation(
            NSLayoutPriorityRequired,
            NSLayoutConstraintOrientation::Horizontal,
        );
        val.widthAnchor()
            .constraintGreaterThanOrEqualToConstant(pct_min_w)
            .setActive(true);
        right.addArrangedSubview(&val);
        right
    }

    fn build_vendor_entry(
        mtm: MainThreadMarker,
        v: &TrayQuotaEntry,
        controller: &TrayController,
        pal: Palette,
        locale: Locale,
    ) -> Retained<NSView> {
        match &v.display {
            TrayQuotaDisplay::Meters {
                items,
                more_windows,
            } if items.len() > 1 => {
                // Multi-window subscription cardless group: provider header + aligned window rows.
                let group = NSStackView::new(mtm);
                group.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
                group.setAlignment(NSLayoutAttribute::Leading);
                group.setSpacing(4.5);

                let head_left = make_vendor_left(mtm, v, false, pal);
                if let Some(plan) = &v.plan {
                    let plan_lbl = make_label(
                        mtm,
                        plan,
                        10.5,
                        weight_regular(),
                        pal.subtle,
                        FontKind::Sans,
                        false,
                    );
                    head_left.addArrangedSubview(&plan_lbl);
                }

                let head_right: Retained<NSView> = if *more_windows > 0 {
                    Retained::into_super(Retained::into_super(make_label(
                        mtm,
                        &format!("+{more_windows}"),
                        10.5,
                        weight_medium(),
                        pal.subtle,
                        FontKind::Mono,
                        false,
                    )))
                } else {
                    NSView::new(mtm)
                };
                let head = make_row(mtm, &head_left, &head_right);
                add_full_width(&group, &head);

                for m in items {
                    let sub_left = NSStackView::new(mtm);
                    sub_left.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
                    sub_left.setAlignment(NSLayoutAttribute::FirstBaseline);
                    sub_left.setSpacing(6.0);

                    // 22pt left optical indent aligns directly under provider name text.
                    let indent = NSView::new(mtm);
                    indent.setTranslatesAutoresizingMaskIntoConstraints(false);
                    indent
                        .widthAnchor()
                        .constraintEqualToConstant(16.0)
                        .setActive(true);
                    sub_left.addArrangedSubview(&indent);

                    let w_name = make_label(
                        mtm,
                        &m.label,
                        11.0,
                        weight_regular(),
                        pal.muted,
                        FontKind::Sans,
                        true,
                    );
                    sub_left.addArrangedSubview(&w_name);

                    if let Some(reset) = &m.reset_hint {
                        let r_lbl = make_label(
                            mtm,
                            reset,
                            10.0,
                            weight_regular(),
                            pal.subtle,
                            FontKind::Tabular,
                            false,
                        );
                        sub_left.addArrangedSubview(&r_lbl);
                    }

                    let sub_right = build_meter_right(mtm, m, 36.0, pal);
                    let sub_row = make_row(mtm, &sub_left, &sub_right);
                    add_full_width(&group, &sub_row);
                }

                wrap_open_row(mtm, &group, controller, sel!(openVendorsPage:), 4.0, pal)
            }
            TrayQuotaDisplay::Meters { items, .. } => {
                // Single-window compact row.
                let left = make_vendor_left(mtm, v, true, pal);
                if let Some(m) = items.first() {
                    let hint_text = match (m.label.is_empty(), &m.reset_hint) {
                        (false, Some(r)) => Some(format!("{} · {r}", m.label)),
                        (false, None) => Some(m.label.clone()),
                        (true, Some(r)) => Some(r.clone()),
                        (true, None) => None,
                    };
                    if let Some(hint) = hint_text {
                        let hint_lbl = make_label(
                            mtm,
                            &hint,
                            10.5,
                            weight_regular(),
                            pal.subtle,
                            FontKind::Tabular,
                            false,
                        );
                        hint_lbl.setContentCompressionResistancePriority_forOrientation(
                            NSLayoutPriorityDefaultHigh,
                            NSLayoutConstraintOrientation::Horizontal,
                        );
                        hint_lbl.setContentHuggingPriority_forOrientation(
                            NSLayoutPriorityRequired,
                            NSLayoutConstraintOrientation::Horizontal,
                        );
                        left.addArrangedSubview(&hint_lbl);
                    }
                    let right = build_meter_right(mtm, m, 36.0, pal);
                    let row = make_row(mtm, &left, &right);
                    wrap_open_row(mtm, &row, controller, sel!(openVendorsPage:), 3.5, pal)
                } else {
                    let empty = NSView::new(mtm);
                    let row = make_row(mtm, &left, &empty);
                    wrap_open_row(mtm, &row, controller, sel!(openVendorsPage:), 3.5, pal)
                }
            }
            TrayQuotaDisplay::Balance(bal) => {
                // Prepaid wallet balance: direct SF Mono figure, zero fake percentage bar.
                let left = make_vendor_left(mtm, v, true, pal);
                let tag = make_label(
                    mtm,
                    tray_text(locale, TrayKey::QuotaBalance),
                    10.5,
                    weight_regular(),
                    pal.subtle,
                    FontKind::Sans,
                    false,
                );
                left.addArrangedSubview(&tag);

                let val = make_label(
                    mtm,
                    bal,
                    12.0,
                    weight_medium(),
                    pal.ink,
                    FontKind::Mono,
                    false,
                );
                val.setAlignment(NSTextAlignment::Right);
                val.setContentCompressionResistancePriority_forOrientation(
                    NSLayoutPriorityRequired,
                    NSLayoutConstraintOrientation::Horizontal,
                );
                let row = make_row(mtm, &left, &val);
                wrap_open_row(mtm, &row, controller, sel!(openVendorsPage:), 3.5, pal)
            }
            TrayQuotaDisplay::Fallback { text, warn } => {
                let left = make_vendor_left(mtm, v, true, pal);
                let val = make_label(
                    mtm,
                    text,
                    11.5,
                    if *warn {
                        weight_medium()
                    } else {
                        weight_regular()
                    },
                    if *warn { pal.red } else { pal.muted },
                    FontKind::Tabular,
                    false,
                );
                val.setAlignment(NSTextAlignment::Right);
                val.setContentCompressionResistancePriority_forOrientation(
                    NSLayoutPriorityRequired,
                    NSLayoutConstraintOrientation::Horizontal,
                );
                let row = make_row(mtm, &left, &val);
                wrap_open_row(mtm, &row, controller, sel!(openVendorsPage:), 3.5, pal)
            }
        }
    }

    fn build_usage_strip(
        mtm: MainThreadMarker,
        usage: &TrayUsageStrip,
        controller: &TrayController,
        pal: Palette,
        locale: Locale,
    ) -> Retained<NSStackView> {
        // Left: 1-click range cycler pill (Today -> 7d -> 30d).
        let cycle_lbl = make_label(
            mtm,
            usage.range.label(locale),
            11.0,
            weight_medium(),
            pal.ink2,
            FontKind::Sans,
            false,
        );
        let cycle_pill = wrap_hover_action(
            mtm,
            &cycle_lbl,
            controller,
            sel!(cycleUsageRange:),
            HoverBox {
                tooltip: Some(tray_text(locale, TrayKey::RangeCycleTooltip)),
                inset_x: 6.0,
                inset_y: 2.5,
                base_rgba: pal.pill_neutral_bg,
            },
            pal,
        );
        cycle_pill.setContentCompressionResistancePriority_forOrientation(
            NSLayoutPriorityRequired,
            NSLayoutConstraintOrientation::Horizontal,
        );

        // Right: clickable summary metrics opening the main window.
        let right_lbl = make_label(
            mtm,
            &usage.summary_text,
            11.0,
            weight_regular(),
            pal.ink2,
            FontKind::Mono,
            true,
        );
        right_lbl.setAlignment(NSTextAlignment::Right);
        let right_btn = wrap_hover_action(
            mtm,
            &right_lbl,
            controller,
            sel!(openUsagePage:),
            HoverBox {
                tooltip: Some(tray_text(locale, TrayKey::UsageOpenTooltip)),
                inset_x: 4.0,
                inset_y: 2.0,
                base_rgba: (0.0, 0.0, 0.0, 0.0),
            },
            pal,
        );

        make_row(mtm, &cycle_pill, &right_btn)
    }

    fn build_panel_view(
        mtm: MainThreadMarker,
        snap: &TraySummary,
        controller: &TrayController,
        pal: Palette,
        locale: Locale,
        use_vibrancy: bool,
    ) -> (Retained<NSView>, CGFloat) {
        let frame = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(POPOVER_W, 240.0));
        let root: Retained<NSView> = if use_vibrancy {
            let vfx = unsafe {
                let alloc = mtm.alloc::<NSVisualEffectView>();
                let v: Retained<NSVisualEffectView> = msg_send![alloc, initWithFrame: frame];
                v
            };
            vfx.setMaterial(NSVisualEffectMaterial::Popover);
            vfx.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
            vfx.setState(NSVisualEffectState::Active);
            vfx.setWantsLayer(true);
            unsafe {
                let layer: *mut AnyObject = msg_send![&*vfx, layer];
                if !layer.is_null() {
                    let _: () = msg_send![layer, setCornerRadius: PANEL_CORNER_RADIUS];
                    let _: () = msg_send![layer, setMasksToBounds: true];
                }
            }
            Retained::into_super(vfx)
        } else {
            Retained::into_super(RoundedFillView::new_bordered(
                mtm,
                frame,
                pal.bg,
                PANEL_CORNER_RADIUS,
                Some(pal.panel_border),
            ))
        };
        root.setTranslatesAutoresizingMaskIntoConstraints(false);
        root.widthAnchor()
            .constraintEqualToConstant(POPOVER_W)
            .setActive(true);

        let stack = NSStackView::new(mtm);
        stack.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
        stack.setAlignment(NSLayoutAttribute::Leading);
        stack.setSpacing(0.0);
        stack.setTranslatesAutoresizingMaskIntoConstraints(false);
        root.addSubview(&stack);

        // Outer margins: 16pt visual edge; hoverable rows inset by 6pt so text sits cleanly at 16pt!
        let pad = NSArray::from_retained_slice(&[
            stack
                .leadingAnchor()
                .constraintEqualToAnchor_constant(&root.leadingAnchor(), 16.0),
            stack
                .trailingAnchor()
                .constraintEqualToAnchor_constant(&root.trailingAnchor(), -16.0),
            stack
                .topAnchor()
                .constraintEqualToAnchor_constant(&root.topAnchor(), 12.0),
            stack
                .bottomAnchor()
                .constraintEqualToAnchor_constant(&root.bottomAnchor(), -13.0),
        ]);
        NSLayoutConstraint::activateConstraints(&pad);

        // 1. Compact Header + single quiet hairline
        let header = build_header(mtm, snap, controller, pal, locale);
        add_full_width(&stack, &header);
        stack.setCustomSpacing_afterView(8.0, &header);

        let top_line = make_hairline(mtm, pal.line);
        add_full_width(&stack, &top_line);
        stack.setCustomSpacing_afterView(12.0, &top_line);

        // 2. Section 1: Live Traffic / Recent Traffic
        let route_sec = NSStackView::new(mtm);
        route_sec.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
        route_sec.setAlignment(NSLayoutAttribute::Leading);
        route_sec.setSpacing(3.0);

        let sec_title = if snap.is_live_mode {
            tray_text(locale, TrayKey::SectionLiveTraffic)
        } else {
            tray_text(locale, TrayKey::SectionRecentTraffic)
        };
        let more_link = (snap.more_live > 0).then(|| {
            let count_s = snap.more_live.to_string();
            tray_fmt(locale, TrayKey::SectionMoreLive, &[("count", &count_s)])
        });
        let route_hdr = build_section_header(
            mtm,
            sec_title,
            more_link,
            controller,
            sel!(openLivePage:),
            pal,
        );
        add_full_width(&route_sec, &route_hdr);
        route_sec.setCustomSpacing_afterView(4.0, &route_hdr);

        if snap.service_down {
            let down = make_label(
                mtm,
                tray_text(locale, TrayKey::EmptyServiceDown),
                12.0,
                weight_regular(),
                pal.red,
                FontKind::Sans,
                true,
            );
            route_sec.addArrangedSubview(&down);
        } else if snap.requests.is_empty() {
            let empty = make_label(
                mtm,
                tray_text(locale, TrayKey::EmptyNoRequests),
                12.0,
                weight_regular(),
                pal.muted,
                FontKind::Sans,
                false,
            );
            route_sec.addArrangedSubview(&empty);
        } else {
            for r in &snap.requests {
                let row = build_request_row(mtm, r, controller, pal);
                // Bleed hover container by 6pt on each side so inner text aligns flush with section header!
                add_bleed_row(&route_sec, &row);
            }
        }

        add_full_width(&stack, &route_sec);
        stack.setCustomSpacing_afterView(14.0, &route_sec);

        // 3. Section 2: Quota / Providers (separated purely by whitespace rhythm)
        let quota_sec = NSStackView::new(mtm);
        quota_sec.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
        quota_sec.setAlignment(NSLayoutAttribute::Leading);
        quota_sec.setSpacing(2.0);

        let quota_title = if snap.has_quota {
            tray_text(locale, TrayKey::SectionQuota)
        } else {
            tray_text(locale, TrayKey::SectionVendors)
        };
        let quota_link = (snap.more_vendors > 0).then(|| {
            let total_s = (snap.vendors.len() + snap.more_vendors).to_string();
            tray_fmt(
                locale,
                TrayKey::SectionViewAllVendors,
                &[("count", &total_s)],
            )
        });
        let quota_hdr = build_section_header(
            mtm,
            quota_title,
            quota_link,
            controller,
            sel!(openVendorsPage:),
            pal,
        );
        add_full_width(&quota_sec, &quota_hdr);
        quota_sec.setCustomSpacing_afterView(4.0, &quota_hdr);

        if snap.vendors.is_empty() {
            let empty = make_label(
                mtm,
                tray_text(locale, TrayKey::EmptyNoVendors),
                12.0,
                weight_regular(),
                pal.muted,
                FontKind::Sans,
                false,
            );
            quota_sec.addArrangedSubview(&empty);
        } else {
            for v in &snap.vendors {
                let row = build_vendor_entry(mtm, v, controller, pal, locale);
                add_bleed_row(&quota_sec, &row);
            }
        }

        add_full_width(&stack, &quota_sec);

        // 4. Optional Usage whisper footer with 1-click range cycle (Today / 7d / 30d)
        if let Some(usage) = &snap.usage {
            stack.setCustomSpacing_afterView(11.0, &quota_sec);
            let bot_line = make_hairline(mtm, pal.line);
            add_full_width(&stack, &bot_line);
            stack.setCustomSpacing_afterView(8.0, &bot_line);

            let strip = build_usage_strip(mtm, usage, controller, pal, locale);
            add_full_width(&stack, &strip);
        }

        if use_vibrancy {
            let border = PanelBorderView::new(mtm, pal.panel_border, PANEL_CORNER_RADIUS);
            root.addSubview(&border);
            let border_pins = NSArray::from_retained_slice(&[
                border
                    .leadingAnchor()
                    .constraintEqualToAnchor(&root.leadingAnchor()),
                border
                    .trailingAnchor()
                    .constraintEqualToAnchor(&root.trailingAnchor()),
                border
                    .topAnchor()
                    .constraintEqualToAnchor(&root.topAnchor()),
                border
                    .bottomAnchor()
                    .constraintEqualToAnchor(&root.bottomAnchor()),
            ]);
            NSLayoutConstraint::activateConstraints(&border_pins);
        }

        root.layoutSubtreeIfNeeded();
        let height = root.fittingSize().height.ceil().clamp(140.0, 620.0);
        root.setFrameSize(CGSize::new(POPOVER_W, height));
        (root, height)
    }

    fn launch_gui_process(target: TrayDeepLink) {
        let home = std::env::var_os("ZENPIE_HOME")
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from);
        let dirs = match home.as_deref() {
            Some(h) => zenpie_x::dirs::Dirs::under(h),
            None => zenpie_x::dirs::Dirs::resolve(None).unwrap_or_else(|_| {
                zenpie_x::dirs::Dirs::under(&std::env::temp_dir().join("zenpie"))
            }),
        };
        crate::host::process_link::open_main_window_async(
            home,
            dirs.runtime,
            target.page_key().map(str::to_owned),
            None,
            None,
        );
    }

    pub fn run_macos_tray(home: Option<std::path::PathBuf>) {
        zenpie_gui_model::i18n::register_os_locale_detector(crate::locale::detect_os_locale_tag);
        let Some(mtm) = MainThreadMarker::new() else {
            let loc = crate::locale::resolve_active_locale(
                zenpie_gui_model::i18n::LocalePreference::System,
            );
            zenpie_gui_model::i18n::set_current_locale(loc);
            eprintln!("{}", tray_text(loc, TrayKey::ErrorMainThreadOnly));
            return;
        };
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

        let screenshot_path = std::env::var_os("ZENPIE_TRAY_SCREENSHOT")
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from);
        let is_screenshot = screenshot_path.is_some();

        let dirs = match home.as_deref() {
            Some(h) => zenpie_x::dirs::Dirs::under(h),
            None => zenpie_x::dirs::Dirs::resolve(None).unwrap_or_else(|_| {
                zenpie_x::dirs::Dirs::under(&std::env::temp_dir().join("zenpie"))
            }),
        };

        let (tray_ipc_tx, mut tray_ipc_rx) = tokio::sync::mpsc::unbounded_channel();
        let _tray_guard = if !is_screenshot {
            // Commands are dispatched via `tray_ipc_rx` below so `ReloadPrefs` never terminates the tray.
            let wake = Arc::new(|| {});
            match crate::host::single_instance::acquire_tray_instance(
                &dirs.runtime,
                &tray_ipc_tx,
                wake,
            ) {
                Ok(Some(guard)) => Some(guard),
                Ok(None) => return,
                Err(e) => {
                    tracing::warn!(error = %e, "托盘单实例 IPC 绑定失败，继续运行");
                    None
                }
            }
        } else {
            None
        };

        let initial_pref = zenpie_gui_model::prefs::DesktopPrefs::load(&dirs.config)
            .0
            .locale;
        let initial_locale = crate::locale::resolve_active_locale(initial_pref);
        zenpie_gui_model::i18n::set_current_locale(initial_locale);
        let locale = Arc::new(Mutex::new(initial_locale));

        let showcase_kind = screenshot_path
            .as_ref()
            .and_then(|_| std::env::var("ZENPIE_TRAY_SHOWCASE").ok())
            .filter(|k| showcase_summary(k, initial_locale).is_some());
        let is_showcase = showcase_kind.is_some();

        let initial_data = match showcase_kind {
            Some(kind) => TrayData::Showcase {
                kind,
                range_override: None,
            },
            None => TrayData::Live(Box::default()),
        };
        let data = Arc::new(Mutex::new(initial_data));
        let usage_range = Arc::new(Mutex::new(UsageRange::Today));
        let cmd_tx: Arc<Mutex<Option<UnboundedSender<Command>>>> = Arc::new(Mutex::new(None));
        let controller = TrayController::new(
            mtm,
            Arc::clone(&data),
            Arc::clone(&usage_range),
            Arc::clone(&cmd_tx),
            Arc::clone(&locale),
        );
        controller.setup_status_item(mtm);

        if !is_screenshot {
            let _ = zenpie_x::ota::PendingHealth::confirm_healthy(
                &dirs.data,
                zenpie_gui_model::updater::AssetFamily::Gui,
                env!("CARGO_PKG_VERSION"),
            );
            let data_ipc = Arc::clone(&data);
            let locale_ipc = Arc::clone(&locale);
            let config_dir_ipc = dirs.config.clone();
            let ctrl_ptr_ipc = Retained::as_ptr(&controller) as usize;
            std::thread::spawn(move || {
                while let Some(cmd) = tray_ipc_rx.blocking_recv() {
                    match cmd {
                        crate::host::single_instance::TrayCommand::Quit
                        | crate::host::single_instance::TrayCommand::QuiesceForUpdate => {
                            DispatchQueue::main().exec_async(|| {
                                if let Some(mtm) = MainThreadMarker::new() {
                                    NSApplication::sharedApplication(mtm).terminate(None);
                                }
                            });
                            break;
                        }
                        crate::host::single_instance::TrayCommand::ReloadPrefs => {
                            let (prefs, _) =
                                zenpie_gui_model::prefs::DesktopPrefs::load(&config_dir_ipc);
                            let next_locale = crate::locale::resolve_active_locale(prefs.locale);
                            if let TrayData::Live(live) = &mut *lock_unpoison(&data_ipc) {
                                live.set_prefs(prefs);
                            }
                            zenpie_gui_model::i18n::set_current_locale(next_locale);
                            *lock_unpoison(&locale_ipc) = next_locale;
                            DispatchQueue::main().exec_async(move || {
                                if let Some(mtm) = MainThreadMarker::new() {
                                    let ctrl = unsafe { &*(ctrl_ptr_ipc as *const TrayController) };
                                    ctrl.update_status_tooltip(mtm);
                                    ctrl.refresh_if_open(mtm);
                                }
                            });
                        }
                    }
                }
            });
        }

        // Lightweight background Tokio runtime syncing local gateway updates into `Live`
        // without projecting a full `UiSnapshot` while the popover stays closed.
        if !is_showcase {
            let data_bg = Arc::clone(&data);
            let range_bg = Arc::clone(&usage_range);
            let cmd_tx_bg = Arc::clone(&cmd_tx);
            let locale_bg = Arc::clone(&locale);
            let ctrl_ptr = Retained::as_ptr(&controller) as usize;
            std::thread::spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return;
                };
                rt.block_on(async move {
                    let (commands, mut updates) =
                        connect_with_waker_and_ui_busy(Default::default(), Default::default());
                    *lock_unpoison(&cmd_tx_bg) = Some(commands.clone());
                    send_tray_refresh(&commands, UsageRange::Today);

                    let mut asked_usage = false;
                    while let Some(update) = updates.recv().await {
                        let is_prefs_update =
                            matches!(update, zenpie_gui_model::session::Update::DesktopPrefs(_));
                        let (questions, ask_usage, next_locale, service_down) = {
                            let mut guard = lock_unpoison(&data_bg);
                            let TrayData::Live(live) = &mut *guard else {
                                continue;
                            };
                            let _ = live.receive(update);
                            let next_locale = is_prefs_update
                                .then(|| crate::locale::resolve_active_locale(live.prefs().locale));
                            let questions = live.questions();
                            let ask = !asked_usage && live.usage_status.is_some();
                            if ask {
                                asked_usage = true;
                            }
                            let service_down = live_service_down(live);
                            (questions, ask, next_locale, service_down)
                        };
                        if let Some(loc) = next_locale {
                            zenpie_gui_model::i18n::set_current_locale(loc);
                            *lock_unpoison(&locale_bg) = loc;
                        }
                        for q in questions {
                            let _ = commands.send(q);
                        }
                        if ask_usage {
                            let cur_range = *lock_unpoison(&range_bg);
                            send_tray_refresh(&commands, cur_range);
                        }
                        DispatchQueue::main().exec_async(move || {
                            if let Some(mtm) = MainThreadMarker::new() {
                                let ctrl = unsafe { &*(ctrl_ptr as *const TrayController) };
                                if is_prefs_update {
                                    ctrl.update_status_tooltip(mtm);
                                }
                                ctrl.update_status_icon_opacity(mtm, service_down);
                                ctrl.refresh_if_open(mtm);
                            }
                        });
                    }
                });
            });
        }

        let exit_after_ms = std::env::var("ZENPIE_EXIT_AFTER_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|ms| *ms > 0);

        if screenshot_path.is_some() || exit_after_ms.is_some() {
            let ptr = Retained::as_ptr(&controller) as usize;
            let delay_ms = if is_showcase { 260 } else { 1100 };
            std::thread::spawn(move || {
                if let Some(path) = screenshot_path {
                    std::thread::sleep(Duration::from_millis(delay_ms));
                    let p = path.clone();
                    DispatchQueue::main().exec_async(move || {
                        if let Some(mtm) = MainThreadMarker::new() {
                            let ctrl = unsafe { &*(ptr as *const TrayController) };
                            ctrl.capture_screenshot(mtm, &p);
                        }
                    });
                }
                if let Some(ms) = exit_after_ms {
                    std::thread::sleep(Duration::from_millis(ms));
                    DispatchQueue::main().exec_async(move || {
                        if let Some(mtm) = MainThreadMarker::new() {
                            NSApplication::sharedApplication(mtm).terminate(None);
                        }
                    });
                }
            });
        }

        let _keep_alive = controller;
        app.run();
    }
}

pub fn run_tray_with_home(home: Option<std::path::PathBuf>) {
    zenpie_gui_model::i18n::register_os_locale_detector(crate::locale::detect_os_locale_tag);

    #[cfg(target_os = "macos")]
    macos::run_macos_tray(home);

    #[cfg(windows)]
    crate::host::win_tray::run_windows_tray(home);

    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let loc =
            crate::locale::resolve_active_locale(zenpie_gui_model::i18n::LocalePreference::System);
        zenpie_gui_model::i18n::set_current_locale(loc);
        eprintln!("{}", tray_text(loc, TrayKey::ErrorUnsupportedPlatform));
        crate::gui::run_window(crate::GuiStartOptions {
            home,
            ..Default::default()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot::{
        UiInFlight, UiKey, UiOffer, UiQuota, UiQuotaWindow, UiTraceRow, UiVendorRow,
    };
    use zenpie_api::UsageSummaryDto;
    use zenpie_gui_model::session::Update;

    fn mk_vendor(
        id: &str,
        title: &str,
        fetch_state: &'static str,
        models: usize,
        keys: usize,
        quota: Option<UiQuota>,
    ) -> UiVendorRow {
        UiVendorRow {
            plugin: "provider-test".into(),
            id: id.into(),
            name: title.into(),
            plan: String::new(),
            title: title.into(),
            pool: id.into(),
            keys: (0..keys)
                .map(|i| UiKey {
                    id: i as u64,
                    label: format!("k{i}"),
                    masked: "sk-***".into(),
                    health: "healthy".into(),
                    cooldown_secs: None,
                })
                .collect(),
            strategy: "priority".into(),
            address: None,
            models: (0..models)
                .map(|i| UiOffer {
                    id: format!("m{i}"),
                    name: format!("Model {i}"),
                    on: true,
                })
                .collect(),
            fetch_state,
            fetch_error: None,
            quota,
            used_by_agent_ids: Vec::new(),
            auth_methods: Vec::new(),
            keyless: false,
            has_settings: false,
            icon: None,
        }
    }

    #[test]
    fn usage_range_labels_localize_both_locales() {
        assert_eq!(UsageRange::Today.label(Locale::ZhCn), "今日");
        assert_eq!(UsageRange::Days7.label(Locale::ZhCn), "近 7 天");
        assert_eq!(UsageRange::Days30.label(Locale::ZhCn), "近 30 天");

        assert_eq!(UsageRange::Today.label(Locale::EnUs), "Today");
        assert_eq!(UsageRange::Days7.label(Locale::EnUs), "7d");
        assert_eq!(UsageRange::Days30.label(Locale::EnUs), "30d");
    }

    #[test]
    fn relative_age_and_reset_labels_localize_both_locales() {
        let now = 1_700_000_000_000u64;
        assert_eq!(format_relative_age(now - 10_000, now, Locale::ZhCn), "刚刚");
        assert_eq!(
            format_relative_age(now - 120_000, now, Locale::ZhCn),
            "2 分钟前"
        );
        assert_eq!(
            format_relative_age(now - 7_200_000, now, Locale::ZhCn),
            "2 小时前"
        );
        assert_eq!(
            format_relative_age(now - 172_800_000, now, Locale::ZhCn),
            "2 天前"
        );

        assert_eq!(
            format_relative_age(now - 10_000, now, Locale::EnUs),
            "Just now"
        );
        assert_eq!(
            format_relative_age(now - 120_000, now, Locale::EnUs),
            "2m ago"
        );
        assert_eq!(
            format_relative_age(now - 7_200_000, now, Locale::EnUs),
            "2h ago"
        );
        assert_eq!(
            format_relative_age(now - 172_800_000, now, Locale::EnUs),
            "2d ago"
        );

        let now_secs = now / 1000;
        for (raw, locale, want) in [
            ("42m后", Locale::ZhCn, Some("42m后")),
            ("42m后", Locale::EnUs, Some("in 42m")),
            ("  ", Locale::ZhCn, None),
            ("2001-01-01T00:00:00Z", Locale::ZhCn, None),
        ] {
            assert_eq!(compact_reset_label(raw, now_secs, locale).as_deref(), want);
        }
    }

    #[test]
    fn reset_times_are_local_clock_times() {
        // 2026-12-30 09:42 at UTC+8.
        let now = parse_reset_unix_secs("2026-12-30T01:42:00Z").expect("now");
        let east = |secs: u64| {
            let local = secs as i64 + 8 * 3600;
            let (y, m, d) = zenpie_x::local_time::civil_from_days(local.div_euclid(86_400));
            let of_day = local.rem_euclid(86_400) as u32;
            (
                y,
                m,
                d,
                of_day / 3600,
                of_day / 60 % 60,
                of_day % 60,
                8 * 3600,
            )
        };
        for (at, zh, en) in [
            ("2026-12-30T05:00:00Z", "13:00 重置", "Resets 13:00"),
            ("2026-12-30T15:59:00Z", "23:59 重置", "Resets 23:59"),
            (
                "2026-12-30T16:00:00Z",
                "明日 00:00 重置",
                "Resets tomorrow, 00:00",
            ),
            (
                "2026-12-30T18:15:00Z",
                "明日 02:15 重置",
                "Resets tomorrow, 02:15",
            ),
            (
                "2026-12-31T01:42:00Z",
                "明日 09:42 重置",
                "Resets tomorrow, 09:42",
            ),
            (
                "2026-12-31T01:43:00Z",
                "12月31日 09:43 重置",
                "Resets Dec 31, 09:43",
            ),
            (
                "2027-01-03T01:00:00Z",
                "1月3日 09:00 重置",
                "Resets Jan 3, 09:00",
            ),
        ] {
            let at = parse_reset_unix_secs(at).expect("reset");
            assert_eq!(
                reset_clock_label(at, now, Locale::ZhCn, east).as_deref(),
                Some(zh)
            );
            assert_eq!(
                reset_clock_label(at, now, Locale::EnUs, east).as_deref(),
                Some(en)
            );
        }
        assert_eq!(reset_clock_label(now, now, Locale::ZhCn, east), None);
    }

    /// New York in 2026: UTC-5, and UTC-4 from March 8 to November 1.
    fn new_york(secs: u64) -> (i64, u32, u32, u32, u32, u32, i32) {
        let at = |raw| parse_reset_unix_secs(raw).expect(raw);
        let summer = (at("2026-03-08T07:00:00Z")..at("2026-11-01T06:00:00Z")).contains(&secs);
        let offset = if summer { -4 * 3600 } else { -5 * 3600 };
        let local = secs as i64 + i64::from(offset);
        let (y, m, d) = zenpie_x::local_time::civil_from_days(local.div_euclid(86_400));
        let of_day = local.rem_euclid(86_400) as u32;
        (
            y,
            m,
            d,
            of_day / 3600,
            of_day / 60 % 60,
            of_day % 60,
            offset,
        )
    }

    #[test]
    fn reset_days_follow_the_calendar_across_clock_changes() {
        for (now, at, zh, en) in [
            // The clock jumps from 02:00 to 03:00 on March 8, a day of 23 hours.
            (
                "2026-03-08T04:30:00Z",
                "2026-03-08T07:30:00Z",
                "明日 03:30 重置",
                "Resets tomorrow, 03:30",
            ),
            // 24 hours later it is already the day after tomorrow.
            (
                "2026-03-08T04:30:00Z",
                "2026-03-09T04:30:00Z",
                "3月9日 00:30 重置",
                "Resets Mar 9, 00:30",
            ),
            // The clock falls back from 02:00 to 01:00 on November 1, a day of 25 hours.
            (
                "2026-11-01T04:30:00Z",
                "2026-11-02T04:30:00Z",
                "23:30 重置",
                "Resets 23:30",
            ),
            (
                "2026-11-01T16:00:00Z",
                "2026-11-02T05:00:00Z",
                "明日 00:00 重置",
                "Resets tomorrow, 00:00",
            ),
            // Over a year's end.
            (
                "2027-01-01T04:59:00Z",
                "2027-01-01T05:00:00Z",
                "明日 00:00 重置",
                "Resets tomorrow, 00:00",
            ),
        ] {
            let at = parse_reset_unix_secs(at).expect("reset");
            let now = parse_reset_unix_secs(now).expect("now");
            let label = |locale| reset_clock_label(at, now, locale, new_york);
            assert_eq!(label(Locale::ZhCn).as_deref(), Some(zh));
            assert_eq!(label(Locale::EnUs).as_deref(), Some(en));
        }
    }

    #[test]
    fn reset_labels_take_every_form_of_time_and_no_nonsense() {
        let now = parse_reset_unix_secs("2026-12-30T01:42:00Z").expect("now");
        let label = |raw: &str| compact_reset_label(raw, now, Locale::ZhCn);
        let want = label("2026-12-30T05:00:00Z").expect("label");
        assert!(want.ends_with("重置"), "{want}");
        for raw in [
            "1798606800",
            "1798606800000",
            "2026-12-30T13:00:00+08:00",
            // Without a time zone it is UTC, as in the desktop UI.
            "2026-12-30T05:00:00",
            "2026-12-30 05:00:00.250",
            "2026-12-30T05:00",
        ] {
            assert_eq!(label(raw).as_deref(), Some(want.as_str()), "{raw}");
        }
        for raw in [
            "0",
            "8640000000000001",
            "18446744073709551615",
            "99999999999999999999999999",
        ] {
            assert_eq!(label(raw), None, "{raw}");
        }
        assert_eq!(label("2d后").as_deref(), Some("2d后"));
        assert_eq!(
            compact_reset_label("2d后", now, Locale::EnUs).as_deref(),
            Some("in 2d")
        );
    }

    #[test]
    fn adapt_vendor_quota_locale_handles_pluralization_and_fallbacks() {
        let v_one_model = mk_vendor("m1", "OneModel", "ready", 1, 0, None);
        let v_three_models = mk_vendor("m3", "ThreeModels", "ready", 3, 0, None);
        let v_one_key = mk_vendor("k1", "OneKey", "ready", 0, 1, None);
        let v_two_keys = mk_vendor("k2", "TwoKeys", "ready", 0, 2, None);
        let v_failed = mk_vendor("f", "Failed", "failed", 0, 0, None);
        let v_waiting = mk_vendor("w", "Waiting", "waiting", 0, 0, None);
        let v_default_win = mk_vendor(
            "q",
            "QuotaVendor",
            "ready",
            0,
            0,
            Some(UiQuota {
                used: None,
                remaining: None,
                text: String::new(),
                resets_at: None,
                plan: None,
                balance_text: None,
                windows: vec![UiQuotaWindow {
                    name: String::new(),
                    used: None,
                    remaining: Some(50.0),
                    resets_at: Some("tonight".into()),
                    aside: false,
                }],
            }),
        );

        assert_eq!(
            adapt_vendor_quota_locale(&v_one_model, Locale::EnUs, 0)
                .0
                .display,
            TrayQuotaDisplay::Fallback {
                text: "1 model".into(),
                warn: false
            }
        );
        assert_eq!(
            adapt_vendor_quota_locale(&v_three_models, Locale::EnUs, 0)
                .0
                .display,
            TrayQuotaDisplay::Fallback {
                text: "3 models".into(),
                warn: false
            }
        );
        assert_eq!(
            adapt_vendor_quota_locale(&v_one_key, Locale::EnUs, 0)
                .0
                .display,
            TrayQuotaDisplay::Fallback {
                text: "1 key".into(),
                warn: false
            }
        );
        assert_eq!(
            adapt_vendor_quota_locale(&v_two_keys, Locale::EnUs, 0)
                .0
                .display,
            TrayQuotaDisplay::Fallback {
                text: "2 keys".into(),
                warn: false
            }
        );
        assert_eq!(
            adapt_vendor_quota_locale(&v_failed, Locale::EnUs, 0)
                .0
                .display,
            TrayQuotaDisplay::Fallback {
                text: "Error".into(),
                warn: true
            }
        );
        assert_eq!(
            adapt_vendor_quota_locale(&v_waiting, Locale::EnUs, 0)
                .0
                .display,
            TrayQuotaDisplay::Fallback {
                text: "Syncing".into(),
                warn: false
            }
        );
        assert_eq!(
            adapt_vendor_quota_locale(&v_one_model, Locale::ZhCn, 0)
                .0
                .display,
            TrayQuotaDisplay::Fallback {
                text: "1 个模型".into(),
                warn: false
            }
        );
        assert_eq!(
            adapt_vendor_quota_locale(&v_two_keys, Locale::ZhCn, 0)
                .0
                .display,
            TrayQuotaDisplay::Fallback {
                text: "2 个密钥".into(),
                warn: false
            }
        );

        match adapt_vendor_quota_locale(&v_default_win, Locale::EnUs, 0)
            .0
            .display
        {
            TrayQuotaDisplay::Meters { items, .. } => {
                assert_eq!(items[0].label, "Quota");
                assert_eq!(items[0].reset_hint.as_deref(), Some("tonight"));
            }
            other => panic!("expected Meters, got {other:?}"),
        }
    }

    #[test]
    fn from_snapshot_at_locale_renders_inflight_traces_and_usage_in_en_us_and_zh_cn() {
        let now_ms = 1_700_000_120_000u64;
        let mut live = Live::default();
        live.receive(Update::UsageSummary(UsageSummaryDto {
            available: true,
            range: "today".into(),
            requests: 1,
            input_tokens: 42_000,
            cache_read_tokens: 32_400,
            total_tokens: 43_000,
            billed_cost_usd: 0.24,
            ..Default::default()
        }));
        let mut snap = UiSnapshot::from_live(&live, None, Vec::new());
        snap.inflight = vec![
            UiInFlight {
                kind: "inference".into(),
                input_tokens_est: None,
                request_id: "r1".into(),
                agent_id: "a1".into(),
                agent_name: "Claude Code".into(),
                canonical_id: "claude".into(),
                agent_icon: None,
                model: Some("anthropic/claude-opus-5-6".into()),
                provider: Some("Anthropic".into()),
                phase: "answering",
                phase_text: String::new(),
                active_tool: None,
                elapsed_secs: 6,
                ttft_ms: Some(340),
                output_tokens_est: Some(620),
                input_tokens: Some(42_000),
                cache_read_tokens: Some(32_760),
                live_tps: Some(92.4),
                context_window: None,
            },
            UiInFlight {
                kind: "inference".into(),
                input_tokens_est: None,
                request_id: "r2".into(),
                agent_id: "a2".into(),
                agent_name: "Codex".into(),
                canonical_id: "codex".into(),
                agent_icon: None,
                model: Some("openai/gpt-5.3-codex".into()),
                provider: Some("OpenAI".into()),
                phase: "routing",
                phase_text: String::new(),
                active_tool: None,
                elapsed_secs: 1,
                ttft_ms: None,
                output_tokens_est: None,
                input_tokens: None,
                cache_read_tokens: None,
                live_tps: None,
                context_window: None,
            },
        ];

        let en =
            TraySummary::from_snapshot_at_locale(&snap, now_ms, UsageRange::Today, Locale::EnUs);
        assert_eq!(en.requests[0].status_text, "Answering");
        assert_eq!(en.requests[0].telemetry_right, "↑42K cache 78%  ↓~620  6s");
        assert_eq!(en.requests[1].status_text, "Connecting");
        assert_eq!(en.requests[1].telemetry_left, "Waiting…");
        assert_eq!(
            en.usage.as_ref().expect("usage").summary_text,
            "$0.24   43K tok   Cache 77%   1 req"
        );

        let zh =
            TraySummary::from_snapshot_at_locale(&snap, now_ms, UsageRange::Today, Locale::ZhCn);
        assert_eq!(zh.requests[0].status_text, "回答中");
        assert_eq!(zh.requests[0].telemetry_right, "↑42K 缓存78%  ↓~620  6s");
        assert_eq!(zh.requests[1].status_text, "连接中");
        assert_eq!(zh.requests[1].telemetry_left, "等待首字");
        assert_eq!(
            zh.usage.as_ref().expect("usage").summary_text,
            "$0.24   43K Token   缓存 77%   1 次"
        );

        // Traces + plural requests in English
        snap.inflight.clear();
        snap.traces = vec![UiTraceRow {
            kind: "inference".into(),
            request_id: "t1".into(),
            started_at_ms: now_ms - 180_000,
            agent: "Pi".into(),
            canonical_id: "pi".into(),
            agent_icon: None,
            model: "deepseek/deepseek-v4".into(),
            provider: "DeepSeek".into(),
            route_name: None,
            status: 0,
            total_ms: 500,
            ttft_ms: None,
            generation_ms: None,
            tps: None,
            input_tokens: Some(10_000),
            output_tokens: Some(0),
            cache_read_tokens: Some(5_000),
            cache_write_tokens: None,
            reasoning_tokens: None,
            context_window: None,
            billed_cost_usd: 0.0,
            list_cost_usd: 0.0,
            cache_saved_usd: 0.0,
            translated: false,
            stop_reason: None,
            error_summary: None,
            chain: String::new(),
            tool_calls: Vec::new(),
            hops_count: 1,
            hops: Vec::new(),
        }];
        if let Some(u) = snap.usage_summary.as_mut() {
            u.requests = 148;
        }
        let en_idle =
            TraySummary::from_snapshot_at_locale(&snap, now_ms, UsageRange::Today, Locale::EnUs);
        assert_eq!(en_idle.requests[0].status_text, "Failed");
        assert_eq!(
            en_idle.requests[0].telemetry_right,
            "↑10K cache 50%  3m ago"
        );
        assert_eq!(
            en_idle.usage.as_ref().expect("usage").summary_text,
            "$0.24   43K tok   Cache 77%   148 reqs"
        );
    }

    #[test]
    fn showcase_summary_localizes_normal_and_heavy() {
        let normal_en = showcase_summary("normal", Locale::EnUs).expect("normal en");
        assert_eq!(normal_en.requests[0].status_text, "Answering");
        assert_eq!(normal_en.requests[1].status_text, "Tool");
        assert!(normal_en.requests[0].telemetry_right.contains("cache 78%"));
        assert_eq!(
            normal_en.usage.as_ref().expect("usage").summary_text,
            "$3.42   2.10M tok   Cache 78%   148 reqs"
        );

        let heavy_en = showcase_summary("heavy", Locale::EnUs).expect("heavy en");
        assert_eq!(heavy_en.requests[0].status_text, "Answering");
        assert_eq!(heavy_en.requests[2].status_text, "Tool");
        match &heavy_en.vendors[0].display {
            TrayQuotaDisplay::Meters { items, .. } => {
                assert_eq!(items[0].label, "5h");
                assert_eq!(items[0].reset_hint.as_deref(), Some("Resets 13:42"));
                assert_eq!(items[1].label, "Weekly");
                assert_eq!(items[1].reset_hint.as_deref(), Some("Resets Jan 3, 09:00"));
            }
            other => panic!("expected Meters, got {other:?}"),
        }
        assert_eq!(
            heavy_en.usage.as_ref().expect("usage").summary_text,
            "$28.40   19.4M tok   Cache 79%   1.2K reqs"
        );

        let heavy_zh = showcase_summary("heavy", Locale::ZhCn).expect("heavy zh");
        assert_eq!(heavy_zh.requests[0].status_text, "回答中");
        assert_eq!(heavy_zh.requests[2].status_text, "调用工具");
        assert_eq!(
            heavy_zh.usage.as_ref().expect("usage").summary_text,
            "$28.40   19.4M Token   缓存 79%   1.2K 次"
        );
        assert!(showcase_summary("unknown", Locale::EnUs).is_none());
    }

    #[test]
    fn from_live_with_range_locale_respects_explicit_locale() {
        let mut live = Live::default();
        live.receive(Update::UsageSummary(UsageSummaryDto {
            available: true,
            range: "today".into(),
            requests: 1,
            input_tokens: 42_000,
            cache_read_tokens: 32_400,
            total_tokens: 43_000,
            billed_cost_usd: 0.24,
            ..Default::default()
        }));
        live.receive(Update::RequestPhaseEvent(zenpie_api::InFlightRequest {
            request_id: "req-live-locale".into(),
            agent: Some("claude".into()),
            model: Some("anthropic/claude-opus-5-6".into()),
            phase: zenpie_api::RequestPhase::Answering,
            started_at_ms: now_unix_ms().saturating_sub(4_000),
            input_tokens: Some(42_000),
            cache_read_tokens: Some(32_400),
            output_tokens_est: Some(510),
            ..Default::default()
        }));

        // Verify UiSnapshot::from_live_with_locale itself carries the explicit locale
        // independent of process-level current_locale().
        let snap_en = UiSnapshot::from_live_with_locale(&live, None, Vec::new(), Locale::EnUs);
        assert_eq!(snap_en.inflight[0].phase_text, "Answering");
        let snap_zh = UiSnapshot::from_live_with_locale(&live, None, Vec::new(), Locale::ZhCn);
        assert_eq!(snap_zh.inflight[0].phase_text, "回答中");

        let en = TraySummary::from_live_with_range_locale(&live, UsageRange::Today, Locale::EnUs);
        assert_eq!(en.requests[0].status_text, "Answering");
        assert!(en.requests[0].telemetry_right.starts_with("↑42K cache 77%"));
        assert_eq!(
            en.usage.as_ref().expect("usage").summary_text,
            "$0.24   43K tok   Cache 77%   1 req"
        );

        let zh = TraySummary::from_live_with_range_locale(&live, UsageRange::Today, Locale::ZhCn);
        assert_eq!(zh.requests[0].status_text, "回答中");
        assert!(zh.requests[0].telemetry_right.starts_with("↑42K 缓存77%"));
        assert_eq!(
            zh.usage.as_ref().expect("usage").summary_text,
            "$0.24   43K Token   缓存 77%   1 次"
        );
    }

    #[test]
    fn usage_strip_displays_zero_percent_cache_hit_when_input_tokens_positive() {
        let mut live = Live::default();
        live.receive(Update::UsageSummary(UsageSummaryDto {
            available: true,
            range: "today".into(),
            requests: 5,
            input_tokens: 12_000,
            cache_read_tokens: 0,
            total_tokens: 12_500,
            billed_cost_usd: 0.10,
            cache_hit_rate_pct: None,
            ..Default::default()
        }));
        let snap = UiSnapshot::from_live(&live, None, Vec::new());
        let zh =
            TraySummary::from_snapshot_with_range_locale(&snap, UsageRange::Today, Locale::ZhCn);
        assert_eq!(
            zh.usage.as_ref().expect("usage").summary_text,
            "$0.10   12K Token   缓存 0%   5 次"
        );
        let en =
            TraySummary::from_snapshot_with_range_locale(&snap, UsageRange::Today, Locale::EnUs);
        assert_eq!(
            en.usage.as_ref().expect("usage").summary_text,
            "$0.10   12K tok   Cache 0%   5 reqs"
        );

        // Explicit 0.0% from backend should also be shown instead of hidden.
        let mut snap_explicit = snap.clone();
        if let Some(u) = snap_explicit.usage_summary.as_mut() {
            u.cache_hit_rate_pct = Some(0.0);
        }
        let zh_explicit = TraySummary::from_snapshot_with_range_locale(
            &snap_explicit,
            UsageRange::Today,
            Locale::ZhCn,
        );
        assert!(
            zh_explicit
                .usage
                .as_ref()
                .expect("usage")
                .summary_text
                .contains("缓存 0%")
        );

        // When both input_tokens and cache tokens are zero, omit cache hit rate.
        let mut snap_zero = snap;
        if let Some(u) = snap_zero.usage_summary.as_mut() {
            u.input_tokens = 0;
            u.cache_read_tokens = 0;
            u.cache_write_tokens = 0;
            u.cache_hit_rate_pct = None;
        }
        let zh_zero = TraySummary::from_snapshot_with_range_locale(
            &snap_zero,
            UsageRange::Today,
            Locale::ZhCn,
        );
        assert!(
            !zh_zero
                .usage
                .as_ref()
                .expect("usage")
                .summary_text
                .contains("缓存")
        );
    }

    #[test]
    fn tray_deep_link_maps_targets_to_expected_pages() {
        assert_eq!(TrayDeepLink::Default.page_key(), None);
        assert_eq!(TrayDeepLink::Live.page_key(), Some("live"));
        assert_eq!(TrayDeepLink::Vendors.page_key(), Some("vendors"));
        assert_eq!(TrayDeepLink::Usage.page_key(), Some("usage"));
    }

    fn mk_trace(status: u16) -> UiTraceRow {
        UiTraceRow {
            kind: "inference".into(),
            request_id: format!("t-{status}"),
            started_at_ms: 1_700_000_000_000,
            agent: "Claude Code".into(),
            canonical_id: "claude".into(),
            agent_icon: None,
            model: "claude-opus-5-6".into(),
            provider: "Anthropic".into(),
            route_name: None,
            status,
            total_ms: 400,
            ttft_ms: None,
            generation_ms: None,
            tps: None,
            input_tokens: Some(1000),
            output_tokens: Some(100),
            cache_read_tokens: Some(0),
            cache_write_tokens: None,
            reasoning_tokens: None,
            context_window: None,
            billed_cost_usd: 0.0,
            list_cost_usd: 0.0,
            cache_saved_usd: 0.0,
            translated: false,
            stop_reason: None,
            error_summary: None,
            chain: String::new(),
            tool_calls: Vec::new(),
            hops_count: 1,
            hops: Vec::new(),
        }
    }

    #[test]
    fn status_icon_alpha_dims_only_when_service_offline() {
        use zenpie_gui_model::session::InstanceConnectionState;

        assert!((status_icon_alpha(false) - 1.0).abs() < f64::EPSILON);
        assert!((status_icon_alpha(true) - 0.35).abs() < f64::EPSILON);

        let base_live = Live::default();
        let mut snap = UiSnapshot::from_live(&base_live, None, Vec::new());
        snap.service = "connected";
        assert!((TraySummary::from_snapshot(&snap).status_icon_alpha() - 1.0).abs() < f64::EPSILON);

        // Service offline dims icon to 0.35; recovery restores 1.0.
        for state in ["stopped", "disconnected"] {
            let mut s = snap.clone();
            s.service = state;
            let sum = TraySummary::from_snapshot(&s);
            assert!(sum.service_down);
            assert!((sum.status_icon_alpha() - 0.35).abs() < f64::EPSILON);
        }
        snap.service = "connected";
        assert!((TraySummary::from_snapshot(&snap).status_icon_alpha() - 1.0).abs() < f64::EPSILON);

        // Failed recent trace (429 / 0) and failed inflight request do NOT dim icon.
        let mut s_fail = snap.clone();
        s_fail.traces = vec![mk_trace(429)];
        assert!(
            (TraySummary::from_snapshot(&s_fail).status_icon_alpha() - 1.0).abs() < f64::EPSILON
        );
        s_fail.traces = vec![mk_trace(0)];
        assert!(
            (TraySummary::from_snapshot(&s_fail).status_icon_alpha() - 1.0).abs() < f64::EPSILON
        );
        s_fail.inflight = vec![UiInFlight {
            kind: "inference".into(),
            input_tokens_est: None,
            request_id: "r-fail".into(),
            agent_id: "a1".into(),
            agent_name: "Claude Code".into(),
            canonical_id: "claude".into(),
            agent_icon: None,
            model: None,
            provider: None,
            phase: "failed",
            phase_text: String::new(),
            active_tool: None,
            elapsed_secs: 1,
            ttft_ms: None,
            output_tokens_est: None,
            input_tokens: None,
            cache_read_tokens: None,
            live_tps: None,
            context_window: None,
        }];
        assert!(
            (TraySummary::from_snapshot(&s_fail).status_icon_alpha() - 1.0).abs() < f64::EPSILON
        );

        // Low quota (< 10%) on multi-window, single-value, and remote node does NOT dim icon.
        let mut s_low = snap.clone();
        s_low.vendors = vec![
            mk_vendor(
                "a",
                "Anthropic",
                "ready",
                1,
                1,
                Some(UiQuota {
                    used: None,
                    remaining: None,
                    text: String::new(),
                    resets_at: None,
                    plan: None,
                    balance_text: None,
                    windows: vec![UiQuotaWindow {
                        name: "5h".into(),
                        used: Some(95.0),
                        remaining: Some(5.0),
                        resets_at: None,
                        aside: false,
                    }],
                }),
            ),
            mk_vendor(
                "b",
                "OpenAI",
                "ready",
                1,
                1,
                Some(UiQuota {
                    used: Some(94.0),
                    remaining: Some(6.0),
                    text: String::new(),
                    resets_at: None,
                    plan: None,
                    balance_text: None,
                    windows: Vec::new(),
                }),
            ),
        ];
        s_low.remote_quotas = vec![UiRemoteQuotaRow {
            node_id: "node-1".into(),
            node_name: "Studio".into(),
            plugin: "provider-anthropic".into(),
            id: "anthropic".into(),
            name: "Anthropic".into(),
            icon: None,
            quota: UiQuota {
                used: Some(92.0),
                remaining: Some(8.0),
                text: String::new(),
                resets_at: None,
                plan: None,
                balance_text: None,
                windows: Vec::new(),
            },
        }];
        let sum_low = TraySummary::from_snapshot(&s_low);
        assert!(sum_low.vendors.iter().any(|v| v.warn));
        assert!((sum_low.status_icon_alpha() - 1.0).abs() < f64::EPSILON);

        // Live path: only offline states dim the icon; terminal Failed event and low quota stay 1.0.
        let mut live = Live::default();
        for online in [
            InstanceConnectionState::Running,
            InstanceConnectionState::Connecting,
            InstanceConnectionState::SafeMode,
        ] {
            live.service = online;
            assert!(!live_service_down(&live));
            assert!((status_icon_alpha(live_service_down(&live)) - 1.0).abs() < f64::EPSILON);
        }
        for offline in [
            InstanceConnectionState::Stopped,
            InstanceConnectionState::Disconnected,
            InstanceConnectionState::NotInstalled,
        ] {
            live.service = offline;
            assert!(live_service_down(&live));
            assert!((status_icon_alpha(live_service_down(&live)) - 0.35).abs() < f64::EPSILON);
        }
        live.service = InstanceConnectionState::Running;
        live.receive(Update::RequestPhaseEvent(zenpie_api::InFlightRequest {
            request_id: "req-fail".into(),
            agent: Some("claude".into()),
            phase: zenpie_api::RequestPhase::Failed,
            started_at_ms: now_unix_ms(),
            ..Default::default()
        }));
        live.receive(Update::ProviderQuotas(zenpie_api::ProviderQuotaResponse {
            fetched_at: 1_700_000_000,
            entries: vec![zenpie_api::ProviderQuotaEntry {
                plugin_id: "provider-anthropic".into(),
                provider_id: "anthropic".into(),
                label: "Anthropic".into(),
                status: zenpie_api::ProviderQuotaStatus::Ok,
                quota: Some(zenpie_api::ProviderQuotaSnapshot {
                    windows: vec![zenpie_api::ProviderQuotaWindow {
                        name: "5h".into(),
                        usage_percent: Some(95.0),
                        resets_at: None,
                        aside: false,
                        ..Default::default()
                    }],
                    ..Default::default()
                }),
                ..Default::default()
            }],
            remote_nodes: Vec::new(),
        }));
        assert!(!live_service_down(&live));
        assert!((TraySummary::from_live(&live).status_icon_alpha() - 1.0).abs() < f64::EPSILON);

        // Ensure no red alert-dot subview remains in tray.rs (avoid self-matching literal tokens).
        let src = include_str!("tray.rs");
        let removed_view = concat!("StatusAlert", "DotView");
        let removed_ivar = concat!("alert_", "dot");
        assert!(!src.contains(removed_view));
        assert!(!src.contains(removed_ivar));
    }

    #[test]
    fn compute_panel_frame_positions_below_anchor_and_clamps_to_screen() {
        let screen = PanelRect {
            x: 0.0,
            y: 0.0,
            width: 1440.0,
            height: 875.0,
        };
        // Normal centered below status bar button
        let anchor = PanelRect {
            x: 700.0,
            y: 875.0,
            width: 24.0,
            height: 24.0,
        };
        let f = compute_panel_frame(anchor, screen, 372.0, 300.0);
        assert_eq!(f.x, 526.0);
        assert_eq!(f.y, 571.0);
        assert_eq!(f.width, 372.0);
        assert_eq!(f.height, 300.0);

        // Clamped to right edge with 8pt margin
        let right_anchor = PanelRect {
            x: 1400.0,
            y: 875.0,
            width: 24.0,
            height: 24.0,
        };
        let f_right = compute_panel_frame(right_anchor, screen, 372.0, 300.0);
        assert_eq!(f_right.x, 1440.0 - 372.0 - PANEL_EDGE_MARGIN);

        // Negative coordinate multi-monitor clamped to left edge
        let left_screen = PanelRect {
            x: -1920.0,
            y: 0.0,
            width: 1920.0,
            height: 1055.0,
        };
        let left_anchor = PanelRect {
            x: -1910.0,
            y: 1055.0,
            width: 24.0,
            height: 24.0,
        };
        let f_left = compute_panel_frame(left_anchor, left_screen, 372.0, 300.0);
        assert_eq!(f_left.x, -1920.0 + PANEL_EDGE_MARGIN);

        // Bottom edge clamped when panel exceeds screen height
        let f_tall = compute_panel_frame(anchor, screen, 372.0, 950.0);
        assert_eq!(f_tall.y, PANEL_EDGE_MARGIN);
    }
}
