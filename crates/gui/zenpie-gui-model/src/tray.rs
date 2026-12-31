mod snapshot;
mod worker;

use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::Duration;

use zenpie_api::RequestTrace;

use crate::i18n::{Locale, TrayKey, is_singular, tray_fmt, tray_text};
use crate::plugins::BatchUpdateOutcome;
use crate::shell::PageId;

pub use self::worker::{TraySyncHandle, spawn_tray_sync_worker_with_callbacks};

const TRAY_CLICK_REOPEN_SUPPRESSION: Duration = Duration::from_millis(500);

pub const TRAY_QUOTA_CACHE_TTL: Duration = Duration::from_secs(zenpie_api::PROVIDER_QUOTA_TTL_SECS);

pub fn should_refresh_tray_quotas(last_fetched_elapsed: Option<Duration>, force: bool) -> bool {
    force || last_fetched_elapsed.is_none_or(|elapsed| elapsed >= TRAY_QUOTA_CACHE_TTL)
}

pub fn should_show_main_on_reopen(last_tray_click_elapsed: Option<Duration>) -> bool {
    last_tray_click_elapsed.is_none_or(|elapsed| elapsed >= TRAY_CLICK_REOPEN_SUPPRESSION)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuitScope {
    UiOnly,
    All,
}

impl QuitScope {
    pub const fn should_stop_daemon(self, _owned_daemon: bool) -> bool {
        matches!(self, Self::All)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MainWindowState {
    #[default]
    Checking,
    Open,
    Closed,
}

impl MainWindowState {
    pub const fn action_label(self) -> &'static str {
        self.action_label_for(Locale::ZhCn)
    }

    pub const fn action_label_for(self, locale: Locale) -> &'static str {
        match self {
            Self::Checking => tray_text(locale, TrayKey::WindowChecking),
            Self::Open => tray_text(locale, TrayKey::WindowClose),
            Self::Closed => tray_text(locale, TrayKey::WindowOpen),
        }
    }

    pub const fn action_event(self) -> Option<TrayEvent> {
        match self {
            Self::Checking => None,
            Self::Open => Some(TrayEvent::CloseMainWindow),
            Self::Closed => Some(TrayEvent::OpenMainWindow(None)),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum TrayEvent {
    OpenMainWindow(Option<PageId>),
    CloseMainWindow,
    OpenAgentInMainWindow(String),
    OpenTraceInMainWindow(String),
    SetAgentContextCap {
        agent_id: String,
        cap: Option<u64>,
    },
    #[cfg(windows)]
    ToggleGateway,
    UpdateNow,
    QuitForUpdate,
    EnsureQuotasCached,
    RefreshQuotas,
    RefreshNow,
    QuitAll,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayStatusSummary {
    pub gateway_running: bool,
    pub gateway_addr: String,
    pub active_agents: usize,
    pub today_requests: u64,
    pub today_tokens: u64,
    pub avg_latency_ms: Option<u64>,
    pub mcp_enabled: bool,
    pub skills_enabled: bool,
    pub update_version: Option<String>,
}

impl Default for TrayStatusSummary {
    fn default() -> Self {
        Self {
            gateway_running: false,
            gateway_addr: format!("127.0.0.1:{}", zenpie_api::DEFAULT_INFERENCE_PORT),
            active_agents: 0,
            today_requests: 0,
            today_tokens: 0,
            avg_latency_ms: None,
            mcp_enabled: false,
            skills_enabled: false,
            update_version: None,
        }
    }
}

pub const TRAY_CONTEXT_PRESETS: &[(&str, u64)] = crate::context_presets::TRAY_CONTEXT_PRESETS;

pub use crate::context_presets::matches_context_cap_preset;

pub fn format_tray_context_cap(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        if tokens.is_multiple_of(1_048_576) {
            format!("{}M", tokens / 1_048_576)
        } else if tokens.is_multiple_of(1_000_000) {
            format!("{}M", tokens / 1_000_000)
        } else {
            format!("{:.1}M", tokens as f64 / 1_000_000.0)
        }
    } else if tokens >= 1_024 && tokens.is_multiple_of(1_024) && !tokens.is_multiple_of(1_000) {
        format!("{}K", tokens / 1_024)
    } else if tokens >= 1_000 {
        format!("{}K", (tokens + 500) / 1_000)
    } else {
        tokens.to_string()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayAgentItem {
    pub id: String,
    pub agent_id: String,
    pub name: String,
    pub active_model: String,
    pub icon_svg: Option<String>,
    pub synced: bool,
    pub mode_label: String,
    pub context_cap: Option<u64>,
    pub global_context_cap: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TrayQuotaItem {
    pub node_id: Option<String>,
    pub node_name: Option<String>,
    pub plugin_id: String,
    pub provider_id: String,
    pub label: String,
    pub used_pct: Option<f32>,
    pub remaining_text: String,
    pub reset_hint: Option<String>,
    pub healthy: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayMcpItem {
    pub id: String,
    pub label: String,
    pub url: String,
}

impl TrayMcpItem {
    pub fn display_tag(&self) -> &str {
        self.display_tag_for(Locale::ZhCn)
    }

    pub fn display_tag_for(&self, locale: Locale) -> &str {
        if self.id.starts_with(crate::matrix::TOOL_PREFIX) {
            tray_text(locale, TrayKey::McpToolPlugin)
        } else if self.id.starts_with(crate::matrix::PEER_PREFIX) {
            tray_text(locale, TrayKey::McpRemotePeer)
        } else {
            &self.id
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayInFlightItem {
    pub request_id: String,
    pub target: String,
    pub agent_label: String,
    pub phase: zenpie_api::RequestPhase,
    pub phase_label: String,
    pub active_tool: Option<String>,
    pub output_tokens_est: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayRequestItem {
    pub request_id: String,
    pub time_label: String,
    pub target: String,
    pub agent_label: String,
    pub latency_label: String,
    pub status: u16,
    pub is_error: bool,
    pub tokens_label: Option<String>,
    pub tool_call_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum TrayUpdatePhase {
    #[default]
    Idle,
    Checking,
    Downloading {
        version: String,
        percent: Option<u8>,
    },
    Applying {
        version: String,
    },
    Ready {
        version: String,
    },
    Failed(String),
}

impl TrayUpdatePhase {
    pub fn is_busy(&self) -> bool {
        matches!(
            self,
            Self::Checking | Self::Downloading { .. } | Self::Applying { .. }
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TraySnapshot {
    pub summary: TrayStatusSummary,
    pub uptime_secs: u64,
    pub version: String,
    pub gateway_busy: bool,
    pub checking_updates: bool,
    pub update_phase: TrayUpdatePhase,
    pub status_notice: Option<String>,
    pub agents: Vec<TrayAgentItem>,
    pub quotas: Vec<TrayQuotaItem>,
    pub quotas_loading: bool,
    pub mcp_servers: Vec<TrayMcpItem>,
    pub in_flight: Vec<TrayInFlightItem>,
    pub recent_requests: Vec<TrayRequestItem>,
    pub usage_available: bool,
    pub skills_count: usize,
    pub last_synced_secs: Option<u64>,
}

impl Default for TraySnapshot {
    fn default() -> Self {
        Self {
            summary: TrayStatusSummary::default(),
            uptime_secs: 0,
            version: env!("CARGO_PKG_VERSION").to_string(),
            gateway_busy: false,
            checking_updates: false,
            update_phase: TrayUpdatePhase::Idle,
            status_notice: None,
            agents: Vec::new(),
            quotas: Vec::new(),
            quotas_loading: false,
            mcp_servers: Vec::new(),
            in_flight: Vec::new(),
            recent_requests: Vec::new(),
            usage_available: true,
            skills_count: 0,
            last_synced_secs: None,
        }
    }
}

pub fn strip_leading_v(ver: &str) -> &str {
    ver.trim().trim_start_matches('v')
}

pub fn format_endpoint_url(addr: &str) -> String {
    crate::federation::normalize_http_url(addr)
}

#[cfg(windows)]
pub fn tray_gateway_menu_label(summary: &TrayStatusSummary, gateway_busy: bool) -> String {
    tray_gateway_menu_label_for(summary, gateway_busy, Locale::ZhCn)
}

pub fn tray_gateway_menu_label_for(
    summary: &TrayStatusSummary,
    gateway_busy: bool,
    locale: Locale,
) -> String {
    let key = if gateway_busy {
        if summary.gateway_running {
            TrayKey::GatewayPausing
        } else {
            TrayKey::GatewayStarting
        }
    } else if summary.gateway_running {
        TrayKey::GatewayRunning
    } else {
        TrayKey::GatewayPaused
    };
    tray_text(locale, key).into()
}

#[cfg(windows)]
pub fn tray_update_phase_label(summary: &TrayStatusSummary, phase: &TrayUpdatePhase) -> String {
    tray_update_phase_label_for(summary, phase, Locale::ZhCn)
}

pub fn tray_update_phase_label_for(
    summary: &TrayStatusSummary,
    phase: &TrayUpdatePhase,
    locale: Locale,
) -> String {
    match phase {
        TrayUpdatePhase::Checking => tray_text(locale, TrayKey::UpdateChecking).into(),
        TrayUpdatePhase::Downloading { version, percent } => {
            let ver = strip_leading_v(version);
            match percent {
                Some(pct) => {
                    let pct_s = pct.to_string();
                    tray_fmt(
                        locale,
                        TrayKey::UpdateDownloadingPct,
                        &[("version", ver), ("percent", &pct_s)],
                    )
                }
                None => tray_fmt(locale, TrayKey::UpdateDownloading, &[("version", ver)]),
            }
        }
        TrayUpdatePhase::Applying { version } => tray_fmt(
            locale,
            TrayKey::UpdateApplying,
            &[("version", strip_leading_v(version))],
        ),
        TrayUpdatePhase::Ready { version } => tray_fmt(
            locale,
            TrayKey::UpdateReady,
            &[("version", strip_leading_v(version))],
        ),
        TrayUpdatePhase::Failed(_) => match summary.update_version.as_deref() {
            Some(ver) => tray_fmt(
                locale,
                TrayKey::UpdateRetryVersion,
                &[("version", strip_leading_v(ver))],
            ),
            None => tray_text(locale, TrayKey::UpdateFailedRetry).into(),
        },
        TrayUpdatePhase::Idle => match summary.update_version.as_deref() {
            Some(ver) => tray_fmt(
                locale,
                TrayKey::UpdateAvailable,
                &[("version", strip_leading_v(ver))],
            ),
            None => tray_text(locale, TrayKey::UpdateCheckAndUpdate).into(),
        },
    }
}

pub fn format_tray_plugin_update_notice(outcome: &BatchUpdateOutcome) -> String {
    format_tray_plugin_update_notice_for(outcome, Locale::ZhCn)
}

pub fn format_tray_plugin_update_notice_for(
    outcome: &BatchUpdateOutcome,
    locale: Locale,
) -> String {
    let applied = outcome.applied.iter().filter(|r| r.applied).count();
    let review = outcome.needs_individual_review.len();
    let failed = outcome.failed.len();
    let applied_s = applied.to_string();
    let review_s = review.to_string();
    let failed_s = failed.to_string();
    match (applied, review, failed) {
        (0, 0, 0) => tray_text(locale, TrayKey::PluginUpdateAllUpToDate).into(),
        (a, 0, 0) => {
            let key = if is_singular(locale, a as u64) {
                TrayKey::PluginUpdateAppliedOne
            } else {
                TrayKey::PluginUpdateAppliedOther
            };
            tray_fmt(locale, key, &[("applied", &applied_s)])
        }
        (0, r, 0) => {
            let key = if is_singular(locale, r as u64) {
                TrayKey::PluginUpdateReviewOne
            } else {
                TrayKey::PluginUpdateReviewOther
            };
            tray_fmt(locale, key, &[("review", &review_s)])
        }
        (_, _, 0) => tray_fmt(
            locale,
            TrayKey::PluginUpdateAppliedAndReview,
            &[("applied", &applied_s), ("review", &review_s)],
        ),
        (0, 0, f) => {
            let key = if is_singular(locale, f as u64) {
                TrayKey::PluginUpdateFailedOne
            } else {
                TrayKey::PluginUpdateFailedOther
            };
            tray_fmt(locale, key, &[("failed", &failed_s)])
        }
        (_, _, _) => tray_fmt(
            locale,
            TrayKey::PluginUpdateMixed,
            &[
                ("applied", &applied_s),
                ("review", &review_s),
                ("failed", &failed_s),
            ],
        ),
    }
}

pub fn tray_tooltip(summary: &TrayStatusSummary) -> String {
    tray_tooltip_for(summary, Locale::ZhCn)
}

pub fn tray_tooltip_for(summary: &TrayStatusSummary, locale: Locale) -> String {
    let head = if summary.gateway_running {
        tray_text(locale, TrayKey::TooltipRunning)
    } else {
        tray_text(locale, TrayKey::TooltipPaused)
    };
    let mut parts = Vec::new();
    if summary.today_requests > 0 {
        let count_s = summary.today_requests.to_string();
        let key = if is_singular(locale, summary.today_requests) {
            TrayKey::TooltipTodayRequestsOne
        } else {
            TrayKey::TooltipTodayRequestsOther
        };
        parts.push(tray_fmt(locale, key, &[("count", &count_s)]));
    }
    if summary.today_tokens > 0 {
        let tokens_s = format_compact_tokens(summary.today_tokens);
        parts.push(tray_fmt(
            locale,
            TrayKey::TooltipTokens,
            &[("tokens", &tokens_s)],
        ));
    }
    if summary.active_agents > 0 {
        let count_s = summary.active_agents.to_string();
        let key = if is_singular(locale, summary.active_agents as u64) {
            TrayKey::TooltipAgentsOne
        } else {
            TrayKey::TooltipAgentsOther
        };
        parts.push(tray_fmt(locale, key, &[("count", &count_s)]));
    }
    if let Some(ver) = summary.update_version.as_deref() {
        parts.push(tray_fmt(
            locale,
            TrayKey::TooltipUpdateAvailable,
            &[("version", strip_leading_v(ver))],
        ));
    }
    if parts.is_empty() {
        head.to_string()
    } else {
        format!("{head}\n{}", parts.join(" · "))
    }
}

pub fn format_compact_tokens(tokens: u64) -> String {
    crate::format::format_token_count(tokens)
}

pub fn aggregate_today_usage(traces: &[RequestTrace], now_unix_ms: u64) -> (u64, u64, Option<u64>) {
    let day_start_ms =
        zenpie_x::local_time::local_day_start_unix_secs(now_unix_ms / 1_000).saturating_mul(1_000);
    let mut requests = 0u64;
    let mut tokens = 0u64;
    let mut inference_count = 0u64;
    let mut latency_sum = 0u64;

    for t in traces {
        if !t.via.is_empty() {
            continue;
        }
        if t.started_at_ms < day_start_ms {
            continue;
        }
        requests = requests.saturating_add(1);
        tokens = tokens
            .saturating_add(t.input_tokens.unwrap_or(0))
            .saturating_add(t.output_tokens.unwrap_or(0));
        if t.kind != "mcp" {
            inference_count = inference_count.saturating_add(1);
            latency_sum = latency_sum.saturating_add(t.total_ms);
        }
    }

    let avg_latency = latency_sum.checked_div(inference_count);
    (requests, tokens, avg_latency)
}

#[derive(Clone)]
pub struct TrayStore {
    inner: Arc<RwLock<TraySnapshot>>,
    revision: Arc<AtomicU64>,
}

impl std::fmt::Debug for TrayStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrayStore")
            .field("revision", &self.revision())
            .finish()
    }
}

impl TrayStore {
    pub fn new(initial: TraySnapshot) -> Self {
        Self {
            inner: Arc::new(RwLock::new(initial)),
            revision: Arc::new(AtomicU64::new(1)),
        }
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    pub fn read(&self) -> TrayRead<'_> {
        TrayRead(self.inner.read().unwrap_or_else(PoisonError::into_inner))
    }

    pub fn snapshot(&self) -> TraySnapshot {
        TraySnapshot::clone(&self.read())
    }

    pub fn edit(&self) -> TrayEdit<'_> {
        TrayEdit {
            guard: self.inner.write().unwrap_or_else(PoisonError::into_inner),
            revision: &self.revision,
        }
    }
}

pub struct TrayRead<'a>(RwLockReadGuard<'a, TraySnapshot>);

impl Deref for TrayRead<'_> {
    type Target = TraySnapshot;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

pub struct TrayEdit<'a> {
    guard: RwLockWriteGuard<'a, TraySnapshot>,
    revision: &'a AtomicU64,
}

impl Deref for TrayEdit<'_> {
    type Target = TraySnapshot;

    fn deref(&self) -> &Self::Target {
        &self.guard
    }
}

impl DerefMut for TrayEdit<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.guard
    }
}

impl Drop for TrayEdit<'_> {
    fn drop(&mut self) {
        self.revision.fetch_add(1, Ordering::AcqRel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::{ApprovalDialogModel, PluginHost};
    use zenpie_api::ApplyUpdateResult;

    fn mk_applied(applied: bool) -> ApplyUpdateResult {
        ApplyUpdateResult {
            applied,
            id: Some("p1".into()),
            version: Some("1.0.0".into()),
            rolled_back: None,
            reason: None,
        }
    }

    fn mk_review() -> ApprovalDialogModel {
        ApprovalDialogModel {
            plugin_id: "p2".into(),
            host: PluginHost::Local,
            repository: "repo".into(),
            from_version: Some("1.0.0".into()),
            to_version: "2.0.0".into(),
            old_combined_sha256: None,
            new_combined_sha256: String::new(),
            package_sha256: String::new(),
            kind: "provider".into(),
            kind_escalated: false,
            high_risk_amber: false,
            no_new_permissions: false,
            added: zenpie_api::CapabilityDiff::default(),
            permission_diffs: Vec::new(),
            primary_action: "approve",
        }
    }

    #[test]
    fn main_window_state_and_mcp_tags_localize() {
        assert_eq!(
            MainWindowState::Checking.action_label_for(Locale::ZhCn),
            "检测主窗口"
        );
        assert_eq!(
            MainWindowState::Open.action_label_for(Locale::ZhCn),
            "关闭主窗口"
        );
        assert_eq!(
            MainWindowState::Closed.action_label_for(Locale::ZhCn),
            "打开主窗口"
        );
        assert_eq!(
            MainWindowState::Checking.action_label_for(Locale::EnUs),
            "Checking window"
        );
        assert_eq!(
            MainWindowState::Open.action_label_for(Locale::EnUs),
            "Close window"
        );
        assert_eq!(
            MainWindowState::Closed.action_label_for(Locale::EnUs),
            "Open window"
        );

        let tool = TrayMcpItem {
            id: format!("{}search", crate::matrix::TOOL_PREFIX),
            label: "Search".into(),
            url: String::new(),
        };
        let peer = TrayMcpItem {
            id: format!("{}mac", crate::matrix::PEER_PREFIX),
            label: "Mac".into(),
            url: String::new(),
        };
        let plain = TrayMcpItem {
            id: "custom-mcp".into(),
            label: "Custom".into(),
            url: String::new(),
        };
        assert_eq!(tool.display_tag_for(Locale::ZhCn), "扩展工具");
        assert_eq!(tool.display_tag_for(Locale::EnUs), "Tool plugin");
        assert_eq!(peer.display_tag_for(Locale::ZhCn), "远程服务");
        assert_eq!(peer.display_tag_for(Locale::EnUs), "Remote service");
        assert_eq!(plain.display_tag_for(Locale::EnUs), "custom-mcp");
    }

    #[test]
    fn gateway_and_update_phase_labels_localize() {
        let running = TrayStatusSummary {
            gateway_running: true,
            update_version: Some("v0.5.0".into()),
            ..Default::default()
        };
        let stopped = TrayStatusSummary {
            gateway_running: false,
            ..Default::default()
        };

        assert_eq!(
            tray_gateway_menu_label_for(&running, false, Locale::ZhCn),
            "服务运行中"
        );
        assert_eq!(
            tray_gateway_menu_label_for(&running, false, Locale::EnUs),
            "Gateway running"
        );
        assert_eq!(
            tray_gateway_menu_label_for(&running, true, Locale::EnUs),
            "Stopping gateway…"
        );
        assert_eq!(
            tray_gateway_menu_label_for(&stopped, true, Locale::EnUs),
            "Starting gateway…"
        );
        assert_eq!(
            tray_gateway_menu_label_for(&stopped, false, Locale::EnUs),
            "Gateway stopped (click to start)"
        );

        assert_eq!(
            tray_update_phase_label_for(&running, &TrayUpdatePhase::Checking, Locale::EnUs),
            "Checking for updates…"
        );
        assert_eq!(
            tray_update_phase_label_for(
                &running,
                &TrayUpdatePhase::Downloading {
                    version: "v0.5.0".into(),
                    percent: Some(42)
                },
                Locale::EnUs
            ),
            "Downloading v0.5.0 (42%)…"
        );
        assert_eq!(
            tray_update_phase_label_for(
                &running,
                &TrayUpdatePhase::Ready {
                    version: "0.5.0".into()
                },
                Locale::EnUs
            ),
            "Restart to update v0.5.0"
        );
        assert_eq!(
            tray_update_phase_label_for(&running, &TrayUpdatePhase::Idle, Locale::EnUs),
            "Update to v0.5.0"
        );
        assert_eq!(
            tray_update_phase_label_for(&stopped, &TrayUpdatePhase::Idle, Locale::EnUs),
            "Check for updates"
        );
        assert_eq!(
            tray_update_phase_label_for(
                &stopped,
                &TrayUpdatePhase::Failed("err".into()),
                Locale::EnUs
            ),
            "Update failed (click to retry)"
        );
    }

    #[test]
    fn plugin_update_notice_and_tooltip_localize_with_pluralization() {
        let none = BatchUpdateOutcome {
            applied: Vec::new(),
            needs_individual_review: Vec::new(),
            failed: Vec::new(),
        };
        assert_eq!(
            format_tray_plugin_update_notice_for(&none, Locale::ZhCn),
            "应用与插件均已是最新版本"
        );
        assert_eq!(
            format_tray_plugin_update_notice_for(&none, Locale::EnUs),
            "App and plugins are up to date"
        );

        let one_applied = BatchUpdateOutcome {
            applied: vec![mk_applied(true)],
            needs_individual_review: Vec::new(),
            failed: Vec::new(),
        };
        assert_eq!(
            format_tray_plugin_update_notice_for(&one_applied, Locale::EnUs),
            "App up to date; updated 1 plugin"
        );

        let two_applied = BatchUpdateOutcome {
            applied: vec![mk_applied(true), mk_applied(true)],
            needs_individual_review: Vec::new(),
            failed: Vec::new(),
        };
        assert_eq!(
            format_tray_plugin_update_notice_for(&two_applied, Locale::EnUs),
            "App up to date; updated 2 plugins"
        );

        let one_review = BatchUpdateOutcome {
            applied: Vec::new(),
            needs_individual_review: vec![mk_review()],
            failed: Vec::new(),
        };
        assert_eq!(
            format_tray_plugin_update_notice_for(&one_review, Locale::EnUs),
            "App up to date; 1 plugin needs permission review"
        );

        let two_failed = BatchUpdateOutcome {
            applied: Vec::new(),
            needs_individual_review: Vec::new(),
            failed: vec![("a".into(), "e1".into()), ("b".into(), "e2".into())],
        };
        assert_eq!(
            format_tray_plugin_update_notice_for(&two_failed, Locale::EnUs),
            "App up to date; 2 plugin update checks failed"
        );

        let singular_summary = TrayStatusSummary {
            gateway_running: true,
            active_agents: 1,
            today_requests: 1,
            today_tokens: 1_500,
            update_version: Some("v0.5.1".into()),
            ..Default::default()
        };
        assert_eq!(
            tray_tooltip_for(&singular_summary, Locale::EnUs),
            "ZenPie · Running\n1 req today · 1.5K tok · 1 AI tool · Update v0.5.1 available"
        );
        assert_eq!(
            tray_tooltip_for(&singular_summary, Locale::ZhCn),
            "ZenPie · 运行中\n今日 1 次请求 · 1.5K Token · 1 个 AI 工具 · 有新版本 v0.5.1"
        );

        let plural_summary = TrayStatusSummary {
            gateway_running: false,
            active_agents: 3,
            today_requests: 42,
            today_tokens: 0,
            update_version: None,
            ..Default::default()
        };
        assert_eq!(
            tray_tooltip_for(&plural_summary, Locale::EnUs),
            "ZenPie · Stopped\n42 reqs today · 3 AI tools"
        );
    }
}
