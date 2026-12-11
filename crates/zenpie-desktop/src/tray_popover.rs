//! CPUI System Tray Mini Popover (`440px` wide × fixed `392px` at `1.0x`) and Right-Click Quick
//! Menu (`248px` wide × `220..340px`).
//!
//! 100% safe Rust (`#![forbid(unsafe_code)]`) preserving all pure layout, pagination, backdrop,
//! and privacy-mask invariants while delegating rendering to CPUI immediate mode.
//! Phase 1 (`cpui-tray-preview`) will expand full tab detail rows and pixel-exact styling from
//! `git show main:crates/zenpie-desktop/src/tray_popover.rs`.

mod agents_tab;
mod chrome;
mod menu;
mod tabs;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use cpui::{Color, Key, Ui};
use cpui_icons::IconName;

use crate::prefs::DesktopPrefs;
use crate::tokens::{Palette, WindowBackdrop, clamp_text_scale, type_scale};
use crate::tray::{
    POPOVER_FIXED_HEIGHT, POPOVER_MAX_HEIGHT, POPOVER_MIN_HEIGHT, PopoverAnchorEdge, TrayEvent,
    TraySnapshot, TrayStore,
};
use crate::ui::components::{c, c_alpha, hairline_h, label, segmented_control};

pub use self::menu::{TrayMenuView, desired_quick_menu_height};

/// Max AI tool rows rendered per page in the fixed-height tray popover (zero scrolling).
pub const AGENTS_PER_PAGE: usize = 4;
/// Max provider quota rows rendered per page in the fixed-height tray popover (zero scrolling).
pub const QUOTAS_PER_PAGE: usize = 3;
/// Max recent request rows rendered per page in the fixed-height tray popover (zero scrolling).
pub const REQUESTS_PER_PAGE: usize = 4;
/// Max MCP server rows rendered per page in the fixed-height tray popover (zero scrolling).
pub const MCP_PER_PAGE: usize = 3;

/// Pure slice pagination helper used by tray popover tabs to eliminate vertical scrollbars.
///
/// Returns `(page_slice, clamped_page_index, total_pages)` where `total_pages >= 1`.
pub fn paginate_slice<T>(items: &[T], page: usize, per_page: usize) -> (&[T], usize, usize) {
    let per_page = per_page.max(1);
    if items.is_empty() {
        return (&[], 0, 1);
    }
    let total_pages = items.len().div_ceil(per_page);
    let clamped = page.min(total_pages - 1);
    let start = clamped * per_page;
    let end = (start + per_page).min(items.len());
    (&items[start..end], clamped, total_pages)
}

/// Pill tabs inside the mini tray popover (everyday Chinese copy, zero jargon).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PopoverTab {
    /// Detected AI tools with active model and provider badge.
    #[default]
    Agents,
    /// Today's requests / tokens / latency + provider quota progress bars.
    Usage,
    /// Recent local gateway request traces with inline pagination and jump-to-main action.
    Requests,
    /// MCP & Skills summary — strictly omitted when both `mcp_enabled` and `skills_enabled` are false.
    Tools,
}

impl PopoverTab {
    /// Everyday Chinese display label for the segmented pill tab.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Agents => "AI 工具",
            Self::Usage => "用量",
            Self::Requests => "请求记录",
            Self::Tools => "工具与技能",
        }
    }

    /// Matching Lucide icon from `cpui-icons`.
    pub const fn icon(self) -> IconName {
        match self {
            Self::Agents => IconName::Terminal,
            Self::Usage => IconName::Cpu,
            Self::Requests => IconName::FileText,
            Self::Tools => IconName::Layers,
        }
    }

    /// Stable key suffix.
    pub const fn key(self) -> &'static str {
        match self {
            Self::Agents => "agents",
            Self::Usage => "usage",
            Self::Requests => "requests",
            Self::Tools => "tools",
        }
    }
}

/// Compute the ordered list of visible mini popover pill tabs.
///
/// Strictly omits [`PopoverTab::Tools`] (`工具与技能`) when BOTH `mcp_enabled` and `skills_enabled`
/// are `false`.
pub fn visible_tabs(mcp_enabled: bool, skills_enabled: bool) -> Vec<PopoverTab> {
    let mut tabs = vec![PopoverTab::Agents, PopoverTab::Usage, PopoverTab::Requests];
    if mcp_enabled || skills_enabled {
        tabs.push(PopoverTab::Tools);
    }
    tabs
}

/// Ensure the active tab stays valid when MCP / Skills capabilities are disabled dynamically.
pub const fn normalize_tab(
    current: PopoverTab,
    mcp_enabled: bool,
    skills_enabled: bool,
) -> PopoverTab {
    if matches!(current, PopoverTab::Tools) && !mcp_enabled && !skills_enabled {
        PopoverTab::Agents
    } else {
        current
    }
}

/// Compute the fixed mini popover height from user `text_scale` (`392px` at `1.0x`).
pub fn fixed_popover_height(text_scale: f32) -> f32 {
    let scale = clamp_text_scale(text_scale);
    (POPOVER_FIXED_HEIGHT * (0.72 + 0.28 * scale))
        .round()
        .clamp(POPOVER_MIN_HEIGHT, POPOVER_MAX_HEIGHT)
}

/// Compatibility wrapper returning [`fixed_popover_height`] for `text_scale`.
pub fn desired_popover_height_scaled(
    _snapshot: &TraySnapshot,
    _tab: PopoverTab,
    text_scale: f32,
) -> f32 {
    fixed_popover_height(text_scale)
}

/// Compatibility wrapper returning [`fixed_popover_height`] at `1.0x` text scale.
pub fn desired_popover_height(_snapshot: &TraySnapshot, _tab: PopoverTab) -> f32 {
    fixed_popover_height(1.0)
}

/// Resolve the tray popup [`WindowBackdrop`] for a given target OS.
pub const fn popover_backdrop_for_os(palette: &Palette, is_windows: bool) -> WindowBackdrop {
    if is_windows {
        WindowBackdrop::Transparent
    } else {
        match palette.backdrop {
            WindowBackdrop::Opaque => WindowBackdrop::Blurred,
            other => other,
        }
    }
}

/// Resolve the tray popup [`WindowBackdrop`] for the current compile target.
pub const fn popover_backdrop(palette: &Palette) -> WindowBackdrop {
    popover_backdrop_for_os(palette, cfg!(target_os = "windows"))
}

/// Resolve the outer rounded card background opacity for tray popups.
pub fn popup_surface_alpha(palette: &Palette, is_quick_menu: bool, is_windows: bool) -> f32 {
    if is_windows {
        if palette.is_translucent() {
            if is_quick_menu { 0.93 } else { 0.92 }
        } else if is_quick_menu {
            0.96
        } else {
            0.95
        }
    } else if is_quick_menu {
        if palette.is_translucent() { 0.82 } else { 0.90 }
    } else if palette.is_translucent() {
        if palette.is_dark() { 0.80 } else { 0.78 }
    } else {
        0.88
    }
}

/// Resolve gradient stop opacity for tray popups on translucent gradient themes.
pub fn popup_gradient_alpha(base_alpha: f32, is_windows: bool) -> f32 {
    let clamped = base_alpha.clamp(0.0, 1.0);
    if is_windows {
        clamped.max(0.92)
    } else {
        clamped
    }
}

/// Resolve the outer `1px` border color for tray popups.
pub fn popup_border_color(palette: &Palette, is_windows: bool) -> Color {
    if is_windows {
        c_alpha(
            palette.border_strong,
            if palette.is_dark() { 0.58 } else { 0.68 },
        )
    } else {
        c_alpha(palette.hairline, if palette.is_dark() { 0.72 } else { 0.85 })
    }
}

/// Mask sensitive account / provider labels when `hide_accounts` privacy mode is enabled.
pub fn mask_if_hidden(value: &str, hide_accounts: bool) -> String {
    if !hide_accounts {
        return value.to_string();
    }
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Some((local, domain)) = trimmed.split_once('@') {
        let head: String = local.chars().take(2).collect();
        return format!("{head}•••@{domain}");
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 4 {
        return "••••".into();
    }
    let head: String = chars.iter().take(2).collect();
    let tail: String = chars[chars.len() - 2..].iter().collect();
    format!("{head}••••{tail}")
}

/// Callback used by [`TrayPopoverView`] to emit [`TrayEvent`] actions to the application host.
pub type PopoverEventCallback = Arc<dyn Fn(TrayEvent) + Send + Sync>;
/// Callback invoked whenever the popover hides itself (blur, Esc, or action-induced dismiss).
pub type PopoverDismissCallback = Arc<dyn Fn() + Send + Sync>;

/// CPUI immediate-mode system tray mini popover view.
pub struct TrayPopoverView {
    store: TrayStore,
    prefs: DesktopPrefs,
    anchor_edge: PopoverAnchorEdge,
    tab: PopoverTab,
    agents_page: usize,
    quotas_page: usize,
    requests_page: usize,
    mcp_page: usize,
    on_event: PopoverEventCallback,
    on_dismiss: PopoverDismissCallback,
}

impl std::fmt::Debug for TrayPopoverView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrayPopoverView")
            .field("anchor_edge", &self.anchor_edge)
            .field("tab", &self.tab)
            .finish_non_exhaustive()
    }
}

impl TrayPopoverView {
    /// Construct a new CPUI tray popover bound to [`TrayStore`] and [`DesktopPrefs`].
    pub fn new(
        store: TrayStore,
        prefs: DesktopPrefs,
        anchor_edge: PopoverAnchorEdge,
        on_event: PopoverEventCallback,
        on_dismiss: PopoverDismissCallback,
    ) -> Self {
        Self {
            store,
            prefs,
            anchor_edge,
            tab: PopoverTab::Agents,
            agents_page: 0,
            quotas_page: 0,
            requests_page: 0,
            mcp_page: 0,
            on_event,
            on_dismiss,
        }
    }

    /// Update active preferences (theme, font, privacy mask).
    pub fn set_prefs(&mut self, prefs: DesktopPrefs) {
        self.prefs = prefs;
    }

    /// Render the CPUI tray mini popover into `ui`.
    pub fn render_ui(&mut self, ui: &mut Ui<'_>) {
        if ui.take_key(Key::Escape) {
            (self.on_dismiss)();
            return;
        }
        let snap = self.store.snapshot();
        let palette = self.prefs.resolve_palette(self.prefs.theme_preset.is_dark());
        self.tab = normalize_tab(
            self.tab,
            snap.summary.mcp_enabled,
            snap.summary.skills_enabled,
        );
        let tabs = visible_tabs(snap.summary.mcp_enabled, snap.summary.skills_enabled);
        let labels: Vec<&str> = tabs.iter().map(|t| t.label()).collect();
        let active_idx = tabs.iter().position(|t| *t == self.tab).unwrap_or(0);
        let bg = c_alpha(
            palette.canvas,
            popup_surface_alpha(&palette, false, cfg!(target_os = "windows")),
        );
        let border = popup_border_color(&palette, cfg!(target_os = "windows"));

        ui.column()
            .w_fill()
            .h_fill()
            .bg(bg)
            .border(1.0, border)
            .rounded(16.0)
            .p(14.0)
            .gap(10.0)
            .children(|ui| {
                ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                    let dot_col = if snap.summary.gateway_running {
                        c(palette.ok)
                    } else {
                        c(palette.warn)
                    };
                    ui.row().w(8.0).h(8.0).bg(dot_col).rounded(4.0);
                    label(ui, type_scale::GROUP, palette.text_primary, "ZenPie 本地网关");
                    ui.spacer();
                    if self.anchor_edge == PopoverAnchorEdge::Top
                        && ui.button("打开主窗口").ghost().clicked()
                    {
                        (self.on_event)(TrayEvent::OpenMainWindow(None));
                        (self.on_dismiss)();
                    }
                });

                if let Some(picked) = segmented_control(ui, &palette, &labels, active_idx)
                    && let Some(&tab) = tabs.get(picked)
                {
                    self.tab = tab;
                }

                ui.column().w_fill().h_fill().gap(6.0).children(|ui| match self.tab {
                    PopoverTab::Agents => {
                        let (slice, page, total) =
                            paginate_slice(&snap.agents, self.agents_page, AGENTS_PER_PAGE);
                        self.agents_page = page;
                        if slice.is_empty() {
                            label(
                                ui,
                                type_scale::SUB,
                                palette.text_secondary,
                                "暂未检测到已配置的 AI 工具",
                            );
                        } else {
                            for item in slice {
                                label(
                                    ui,
                                    type_scale::BODY,
                                    palette.text_primary,
                                    format!("{} · {}", item.name, item.active_model),
                                );
                            }
                            if total > 1 {
                                label(
                                    ui,
                                    type_scale::CAPTION,
                                    palette.text_tertiary,
                                    format!("第 {}/{total} 页", page + 1),
                                );
                            }
                        }
                    }
                    PopoverTab::Usage => {
                        let (slice, page, _) =
                            paginate_slice(&snap.quotas, self.quotas_page, QUOTAS_PER_PAGE);
                        self.quotas_page = page;
                        label(
                            ui,
                            type_scale::BODY,
                            palette.text_primary,
                            format!(
                                "今日 {} 次请求 · {} Tokens",
                                snap.summary.today_requests, snap.summary.today_tokens
                            ),
                        );
                        for q in slice {
                            label(
                                ui,
                                type_scale::SUB,
                                palette.text_secondary,
                                format!(
                                    "{} · {}",
                                    mask_if_hidden(&q.label, self.prefs.hide_accounts),
                                    q.used_pct
                                        .map(|pct| format!("{pct:.0}%"))
                                        .unwrap_or_else(|| "—".into())
                                ),
                            );
                        }
                    }
                    PopoverTab::Requests => {
                        let (slice, page, _) = paginate_slice(
                            &snap.recent_requests,
                            self.requests_page,
                            REQUESTS_PER_PAGE,
                        );
                        self.requests_page = page;
                        if slice.is_empty() {
                            label(ui, type_scale::SUB, palette.text_secondary, "暂无近期请求");
                        } else {
                            for r in slice {
                                label(
                                    ui,
                                    type_scale::SUB,
                                    palette.text_secondary,
                                    format!("{} · {} ({})", r.time_label, r.target, r.latency_label),
                                );
                            }
                        }
                    }
                    PopoverTab::Tools => {
                        let (slice, page, _) =
                            paginate_slice(&snap.mcp_servers, self.mcp_page, MCP_PER_PAGE);
                        self.mcp_page = page;
                        label(
                            ui,
                            type_scale::BODY,
                            palette.text_primary,
                            format!(
                                "MCP {} 台 · 技能 {} 项",
                                snap.mcp_servers.len(),
                                snap.skills_count
                            ),
                        );
                        for s in slice {
                            label(ui, type_scale::SUB, palette.text_secondary, &s.label);
                        }
                    }
                });

                hairline_h(ui, &palette);
                ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                    if self.anchor_edge == PopoverAnchorEdge::Bottom
                        && ui
                            .button("打开主窗口")
                            .icon(IconName::ExternalLink)
                            .clicked()
                    {
                        (self.on_event)(TrayEvent::OpenMainWindow(None));
                        (self.on_dismiss)();
                    }
                    ui.spacer();
                    if ui.button("退出").icon(IconName::LogOut).ghost().clicked() {
                        (self.on_event)(TrayEvent::QuitAll);
                        (self.on_dismiss)();
                    }
                });
            });
    }
}
