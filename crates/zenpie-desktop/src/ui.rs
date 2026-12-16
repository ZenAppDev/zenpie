//! 桌面端 UI：ZenPie CPUI immediate-mode rendering shell & 14-theme Graphite-first engine.
//!
//! Renders the outer chrome (`sidebar` / glass gradient), integrated TitleBar with always-visible
//! Workspace Switcher (`本机 ▾ / 🌐 远程服务器 ▾`), 2-level collapsible Navigation Drawer
//! (`228px` / `64px`), rounded inner workspace sheet (`16px` radius, `canvas`), 14-theme zero-scroll
//! Appearance popover, `Ctrl/Cmd+K` Command Palette, and 3s auto-dismiss top-right floating Toasts.

use std::collections::BTreeSet;
use std::sync::{Arc, RwLock, mpsc};
use std::time::{Duration, Instant};

use cpui::{App, AppControl, Bitmap, Key, Shortcut, Ui};
use tokio::sync::mpsc::UnboundedReceiver;
use zenpie_agent::ExternalSkill;

use crate::session::{SessionWakeSlot, Update};
use crate::shell::{CapabilityPlugin, NavGroupId, NavModel, PageId};
use crate::tokens::{
    AccentPreset, AppearanceMode, DEFAULT_TEXT_SCALE, Palette, ThemeMode, ThemePreset,
    WindowBackdrop, sidebar_collapsed, size,
};

mod agents;
mod chrome;
pub mod components;
mod flow_canvas;
mod font_store;
mod global_rules;
mod hub_drawer;
mod key_sheet;
pub(crate) mod matrix;
mod models;
pub mod motion;
mod overlays;
mod overview;
mod plugins;
pub(crate) mod protocol;
mod remote_sheet;
mod router;
mod settings;
mod state;
mod svg_icon;
mod theme_sync;
mod usage;

use components::{c_alpha, gradient_from_spec};
use state::{FontDownloadOutcome, LiveMatrix};

/// Duration after which a one-time post-update TopBar notice (`已更新到 vX.Y.Z`) auto-dismisses.
pub use state::APPLIED_NOTICE_AUTO_DISMISS;
/// Duration after which floating Shell toast notifications auto-dismiss.
pub use state::TOAST_AUTO_DISMISS;
pub(crate) use state::usage_state::{
    clean_mcp_tool_name, is_mcp_noise_inflight, is_mcp_noise_request_trace, strip_mcp_tool_prefix,
};
pub use state::{
    DiffKind, DiffLine, compact_host_port, format_bytes, format_synced_ago,
    pipeline_status_to_config, unified_diff_lines,
};
pub use theme_sync::{
    BackdropHook, apply_theme_to_ui, apply_window_backdrop, build_font_set, cached_font_file_count,
    cpui_appearance, palette_to_cpui_theme, register_backdrop_hook, theme_pair_for,
};
pub(crate) use usage::format_token_count;

const BRAND_ICON_LIGHT_PNG: &[u8] =
    include_bytes!("../../../assets/brand/png/icon/graphite/zenpie-icon-graphite-light-64.png");
const BRAND_ICON_DARK_PNG: &[u8] =
    include_bytes!("../../../assets/brand/png/icon/graphite/zenpie-icon-graphite-dark-64.png");

/// Cached process-wide decoded light brand icon (`64x64`), shared across ShellView, Tray, and Window options.
pub fn brand_icon_light() -> Option<Bitmap> {
    static ICON: std::sync::OnceLock<Option<Bitmap>> = std::sync::OnceLock::new();
    ICON.get_or_init(|| Bitmap::from_png(BRAND_ICON_LIGHT_PNG).ok())
        .clone()
}

/// Cached process-wide decoded dark brand icon (`64x64`), shared across ShellView and Tray popover.
pub fn brand_icon_dark() -> Option<Bitmap> {
    static ICON: std::sync::OnceLock<Option<Bitmap>> = std::sync::OnceLock::new();
    ICON.get_or_init(|| Bitmap::from_png(BRAND_ICON_DARK_PNG).ok())
        .clone()
}

/// Main window shell view: integrated TopBar + 2-level collapsible drawer + rounded workspace sheet.
pub struct ShellView {
    mode: ThemeMode,
    theme_preset: ThemePreset,
    appearance_mode: AppearanceMode,
    accent: AccentPreset,
    ui_font: Option<String>,
    mono_font: Option<String>,
    startup_ui_font: Option<String>,
    startup_mono_font: Option<String>,
    startup_fonts_captured: bool,
    fonts_initialized: bool,
    installed_fonts: BTreeSet<String>,
    startup_registered_fonts: BTreeSet<String>,
    downloading_fonts: BTreeSet<String>,
    font_download_error: Option<String>,
    font_restart_notice: Option<String>,
    font_download_rx: Option<mpsc::Receiver<FontDownloadOutcome>>,
    font_probe_rx: Option<mpsc::Receiver<BTreeSet<String>>>,
    text_scale: f32,
    close_to_tray: bool,
    reduce_motion: bool,
    hide_accounts: bool,
    sidebar_collapsed: bool,
    system_is_dark: bool,
    palette: Palette,
    theme_sync_needed: bool,
    applied_backdrop: Option<(WindowBackdrop, bool)>,
    brand_light: Option<Bitmap>,
    brand_dark: Option<Bitmap>,
    capabilities: Vec<CapabilityPlugin>,
    nav: NavModel,
    expanded_groups: BTreeSet<NavGroupId>,
    page: PageId,
    drawer: bool,
    live: Option<LiveMatrix>,
    updates_rx: Option<UnboundedReceiver<Update>>,
    wake_slot: SessionWakeSlot,
    ui_busy: crate::session::UiBusyFlag,
    waker_attached: bool,
    pending_quit: bool,
    external_skills: Vec<ExternalSkill>,
    external_skills_loading: bool,
    ota_hint: Option<String>,
    ota_hint_deadline: Option<Instant>,
    ota_restarting: bool,
    #[cfg(test)]
    pub(crate) ota_pill_rect: Option<cpui::Rect>,
    pending_toasts: Vec<(String, bool)>,
    toast_last_text: Option<String>,
    palette_open: bool,
    palette_query: String,
    palette_selected: usize,
    gateway_copied: bool,
    gateway_copied_until: Option<Instant>,
    remote_sheet_open: bool,
    pending_pairing_prefill: Option<String>,
    bounds_save_deadline: Option<Instant>,
    last_window_geometry: (f32, f32, Option<(f32, f32)>, bool),
    inspected_plugin_id: Option<String>,
    remote_sheet: Option<remote_sheet::RemotePairingSheetState>,
    flow_canvas_state: flow_canvas::FlowCanvasView,
    models_ui: models::ModelsWindowState,
    matrix_search: matrix::MatrixSearchStore,
    quota_key_modal: Option<key_sheet::PoolKeyModalState>,
    gateway_tab: settings::GatewayTab,
}

impl std::fmt::Debug for ShellView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShellView")
            .field("mode", &self.mode)
            .field("theme_preset", &self.theme_preset)
            .field("accent", &self.accent)
            .field("page", &self.page)
            .finish_non_exhaustive()
    }
}

impl ShellView {
    /// Construct the shell with initial page, theme polarity (`ADR-0008` Graphite default), and preview drawer flag.
    pub fn new(page: PageId, mode: ThemeMode, drawer: bool) -> Self {
        let capabilities = Vec::new();
        let nav = NavModel::build(&capabilities);
        let brand_light = brand_icon_light();
        let brand_dark = brand_icon_dark();
        let theme_preset = mode.default_preset();
        let appearance_mode = mode.appearance_mode();
        let accent = AccentPreset::Graphite;
        let palette = Palette::for_preset(theme_preset, accent);

        let mut expanded_groups = BTreeSet::new();
        for id in [
            NavGroupId::Agents,
            NavGroupId::Capabilities,
            NavGroupId::ModelsGateway,
            NavGroupId::Insights,
            NavGroupId::Settings,
        ] {
            if id.default_expanded() {
                expanded_groups.insert(id);
            }
        }
        if let Some(parent) = page.parent_group() {
            expanded_groups.insert(parent);
        }

        let mut view = Self {
            mode,
            theme_preset,
            appearance_mode,
            accent,
            ui_font: None,
            mono_font: None,
            startup_ui_font: None,
            startup_mono_font: None,
            startup_fonts_captured: false,
            fonts_initialized: false,
            installed_fonts: BTreeSet::new(),
            startup_registered_fonts: BTreeSet::new(),
            downloading_fonts: BTreeSet::new(),
            font_download_error: None,
            font_restart_notice: None,
            font_download_rx: None,
            font_probe_rx: None,
            text_scale: DEFAULT_TEXT_SCALE,
            close_to_tray: true,
            reduce_motion: false,
            hide_accounts: false,
            sidebar_collapsed: false,
            system_is_dark: mode == ThemeMode::Dark,
            palette,
            theme_sync_needed: true,
            applied_backdrop: None,
            brand_light,
            brand_dark,
            capabilities,
            nav,
            expanded_groups,
            page: PageId::Overview,
            drawer,
            live: None,
            updates_rx: None,
            wake_slot: Arc::new(RwLock::new(None)),
            ui_busy: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            waker_attached: false,
            pending_quit: false,
            external_skills: Vec::new(),
            external_skills_loading: false,
            ota_hint: None,
            ota_hint_deadline: None,
            ota_restarting: false,
            #[cfg(test)]
            ota_pill_rect: None,
            pending_toasts: Vec::new(),
            toast_last_text: None,
            palette_open: false,
            palette_query: String::new(),
            palette_selected: 0,
            gateway_copied: false,
            gateway_copied_until: None,
            remote_sheet_open: false,
            pending_pairing_prefill: None,
            bounds_save_deadline: None,
            last_window_geometry: (size::DEFAULT_WINDOW.0, size::DEFAULT_WINDOW.1, None, false),
            inspected_plugin_id: None,
            remote_sheet: None,
            flow_canvas_state: flow_canvas::FlowCanvasView::default(),
            models_ui: models::ModelsWindowState::default(),
            matrix_search: matrix::MatrixSearchStore::default(),
            quota_key_modal: None,
            gateway_tab: settings::GatewayTab::default(),
        };
        view.goto(page);
        view
    }

    /// Show one-time post-update notice in the TopBar (`已更新到 vX.Y.Z`).
    pub fn set_ota_hint(&mut self, hint: Option<String>) {
        let is_applied = hint.as_deref().is_some_and(state::is_applied_update_hint);
        self.ota_hint = hint;
        self.ota_hint_deadline = is_applied.then(|| Instant::now() + APPLIED_NOTICE_AUTO_DISMISS);
    }

    /// Current privacy mask flag (used by pages to mask account emails / identifiers).
    pub fn hide_accounts(&self) -> bool {
        self.hide_accounts
    }

    /// Current reduced-motion flag (honored by all motion helpers).
    pub fn reduce_motion(&self) -> bool {
        self.reduce_motion
    }

    /// Current close-to-tray preference (synced with `DesktopPrefs::close_to_tray`).
    pub fn close_to_tray(&self) -> bool {
        self.close_to_tray
    }

    /// Active resolved color palette.
    pub fn palette(&self) -> &Palette {
        &self.palette
    }

    /// Clear transient page caches for pages that are not currently active.
    pub(super) fn clear_inactive_page_views(&mut self) {
        if self.page != PageId::Plugins {
            self.clear_plugin_inspector();
            self.clear_plugin_sources_drawer();
        }
        if !matches!(self.page, PageId::Agents | PageId::AgentDefaults) {
            self.clear_agent_drawers();
        }
        if self.page != PageId::Overview {
            self.flow_canvas_state.reset();
        }
        self.models_ui.key_sheets.clear_all();
    }

    /// Drop transient subviews when hiding the window to the system tray.
    pub(super) fn drop_window_subviews(&mut self) {
        self.clear_plugin_inspector();
        self.clear_plugin_sources_drawer();
        self.clear_agent_drawers();
        self.remote_sheet = None;
        self.flow_canvas_state.reset();
        self.models_ui = models::ModelsWindowState::default();
        self.matrix_search = matrix::MatrixSearchStore::default();
    }

    fn schedule_pending_timers(&self, ui: &mut Ui<'_>) {
        let now = Instant::now();
        let mut earliest: Option<Duration> = None;
        for deadline in [
            self.ota_hint_deadline,
            self.gateway_copied_until,
            self.bounds_save_deadline,
        ]
        .into_iter()
        .flatten()
        {
            let rem = deadline.saturating_duration_since(now);
            earliest = Some(match earliest {
                Some(cur) => cur.min(rem),
                None => rem,
            });
        }
        if let Some(delay) = earliest {
            ui.request_repaint_after(delay);
        }
    }

    fn handle_global_shortcuts(&mut self, ui: &mut Ui<'_>) {
        if ui.shortcut_pressed(Shortcut::command('k')) {
            self.remote_sheet_open = false;
            self.palette_open = !self.palette_open;
            self.palette_query.clear();
            self.palette_selected = 0;
            return;
        }
        if ui.shortcut_pressed(Shortcut::command('='))
            || ui.shortcut_pressed(Shortcut::command('+'))
        {
            self.step_zoom(1, ui);
            return;
        }
        if ui.shortcut_pressed(Shortcut::command('-')) {
            self.step_zoom(-1, ui);
            return;
        }
        if ui.shortcut_pressed(Shortcut::command('0')) {
            self.set_text_scale(1.0, ui);
            return;
        }
        if ui.shortcut_pressed(Shortcut::command('b')) {
            self.toggle_sidebar_collapsed();
            return;
        }
        if !self.palette_open && ui.key_pressed(Key::Escape) && self.remote_sheet_open {
            self.remote_sheet_open = false;
            self.remote_sheet = None;
        }
    }

    /// Whether any interactive modal, sheet, drawer, unsaved draft, or active UI mutation is open
    /// (used to defer automatic idle OTA restarts until the user is not mid-interaction).
    pub(crate) fn is_ui_busy(&self) -> bool {
        if self.palette_open
            || self.remote_sheet_open
            || self.remote_sheet.is_some()
            || self.quota_key_modal.is_some()
            || self.inspected_plugin_id.is_some()
            || !self.downloading_fonts.is_empty()
            || self.models_ui.key_sheets.has_open_sheet()
        {
            return true;
        }
        self.live.as_ref().is_some_and(|l| {
            !l.drafts.is_empty()
                || l.approval.is_some()
                || l.pending_remove.is_some()
                || l.agent_preview.is_some()
                || l.batch_updating_plugins
                || !l.updating_plugins.is_empty()
                || l.catalog_syncing
                || l.remote_connect_busy
        })
    }

    fn sync_ui_busy(&self) {
        self.ui_busy
            .store(self.is_ui_busy(), std::sync::atomic::Ordering::Release);
    }

    /// Render the complete ZenPie main window shell inside a CPUI [`Ui`] frame.
    pub fn render_ui(&mut self, ui: &mut Ui<'_>) {
        if !self.waker_attached {
            self.waker_attached = true;
            self.attach_waker(ui.waker());
        }
        self.poll_updates();
        if self.pending_quit {
            ui.waker().wake();
        }
        if !self.fonts_initialized {
            self.load_cached_fonts_once(ui.waker());
        }
        self.poll_font_probe();
        self.sync_window_theme(ui);
        self.record_window_bounds(ui);
        self.handle_global_shortcuts(ui);

        let p = *self.palette();
        let (width, _) = ui.window_size();
        let effective_collapsed = self.sidebar_collapsed || sidebar_collapsed(width);
        let active_ui_font = self.active_ui_font_kind();

        // Root shell chrome (solid sidebar tone or translucent glass gradient) with live UI font
        // inheritance across all pages, TopBar, and Sidebar.
        ui.column()
            .fill()
            .font(active_ui_font)
            .when_some(p.shell_gradient, |col, grad| {
                col.bg_gradient(gradient_from_spec(grad))
            })
            .when(p.shell_gradient.is_none(), |col| {
                col.bg(c_alpha(p.sidebar, p.shell_alpha))
            })
            .children(|ui| {
                self.top_bar(ui, effective_collapsed);

                ui.row().fill().children(|ui| {
                    self.sidebar(ui, effective_collapsed);

                    // Rounded inner workspace sheet (16px radius, canvas surface)
                    ui.row().fill().pr(10.0).pb(10.0).children(|ui| {
                        let sheet_border_alpha = if p.is_translucent() { 0.82 } else { 0.90 };
                        ui.column()
                            .fill()
                            .rounded(size::SHEET_RADIUS)
                            .overflow_hidden()
                            .bg(c_alpha(p.canvas, p.canvas_alpha))
                            .border(1.0, c_alpha(p.hairline, sheet_border_alpha))
                            .when(!p.is_dark(), |col| col.shadow_sm())
                            .children(|ui| {
                                self.remote_workspace_banner(ui);
                                ui.column().fill().overflow_hidden().children(|ui| {
                                    self.content(ui);
                                    self.render_key_sheets_overlay(ui);
                                });
                            });
                    });
                });
            });

        // Floating overlays & toasts
        self.command_palette_overlay(ui);
        self.remote_pairing_sheet_overlay(ui);
        self.flush_toasts(ui);
        self.sync_ui_busy();
        self.schedule_pending_timers(ui);
    }
}

impl App for ShellView {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        self.render_ui(ui);
    }

    fn update(&mut self, app: &mut AppControl<'_>) {
        if !self.waker_attached {
            self.waker_attached = true;
            self.attach_waker(app.waker());
        }
        self.poll_updates();
        self.poll_font_probe();
        if self.take_quit_request() {
            app.quit();
        }
    }
}
