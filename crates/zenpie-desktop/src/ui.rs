//! `desktop::ui`: ZenPie GPUI rendering shell & Graphite-first theme engine.
//!
//! Renders the outer chrome (`sidebar`), single-line TopBar with always-visible Workspace Switcher
//! (`本机 ▾ / 🌐 远程服务器 ▾`), 2-level collapsible Navigation Drawer (`228px` / `64px`), rounded
//! inner workspace sheet (`16px` radius, `canvas`), and `gpui-kit` `Presence` motion transitions.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme, Icon, IconName};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use zenpie_decl::LoadMode;

use crate::federation::{looks_like_pairing_uri, zone_label};
use crate::pages::{Status, demo_capabilities};
use crate::shell::{
    CapabilityPlugin, NavGroupId, NavModel, PageId, PluginCategory, PluginSection, SettingsSection,
};
use crate::tokens::{
    AccentPreset, AppearanceMode, DEFAULT_TEXT_SCALE, Palette, ThemeMode, ThemePreset,
    sidebar_collapsed, size, type_scale,
};

mod agents;
mod chrome;
mod components;
mod flow_canvas;
mod font_store;
mod hub_drawer;
mod key_sheet;
mod matrix;
mod models;
pub mod motion;
mod overlays;
mod overview;
mod plugins;
mod protocol;
mod remote_sheet;
mod router;
mod settings;
mod state;
mod theme_sync;
mod usage;

/// Preserve `hub_drawer.rs` import path `super::live::format_synced_ago` untouched.
mod live {
    pub(super) use super::state::format_synced_ago;
}

use components::{c, shadow_thumb, status_color, text, weight};
use motion::{animate_page_enter, state_layer_hover};
use state::LiveMatrix;

/// Duration after which a one-time post-update TopBar notice (`已更新到 vX.Y.Z`) auto-dismisses.
pub use state::APPLIED_NOTICE_AUTO_DISMISS;
/// Duration after which floating Shell toast notifications auto-dismiss.
pub use state::TOAST_AUTO_DISMISS;
pub use theme_sync::{apply_theme, apply_theme_spec, window_background_appearance};

const BRAND_ICON_LIGHT_PNG: &[u8] =
    include_bytes!("../../../assets/brand/png/icon/graphite/zenpie-icon-graphite-light-64.png");
const BRAND_ICON_DARK_PNG: &[u8] =
    include_bytes!("../../../assets/brand/png/icon/graphite/zenpie-icon-graphite-dark-64.png");

/// Main window shell view: single-line TopBar + 2-level collapsible drawer + rounded workspace sheet.
pub struct ShellView {
    mode: ThemeMode,
    theme_preset: ThemePreset,
    appearance_mode: AppearanceMode,
    accent: AccentPreset,
    ui_font: Option<String>,
    mono_font: Option<String>,
    custom_fonts_expanded: bool,
    fonts_initialized: bool,
    installed_fonts: BTreeSet<String>,
    downloading_fonts: BTreeSet<String>,
    font_download_error: Option<String>,
    font_download_task: Option<Task<()>>,
    text_scale: f32,
    close_to_tray: bool,
    reduce_motion: bool,
    hide_accounts: bool,
    sidebar_collapsed: bool,
    sidebar_prev_collapsed: bool,
    sidebar_anim_epoch: u64,
    system_is_dark: bool,
    palette: Palette,
    theme_sync_needed: bool,
    brand_light: Arc<Image>,
    brand_dark: Arc<Image>,
    capabilities: Vec<CapabilityPlugin>,
    nav: NavModel,
    expanded_groups: BTreeSet<NavGroupId>,
    group_anim_epochs: BTreeMap<NavGroupId, u64>,
    page: PageId,
    page_transition_seq: u64,
    drawer: bool,
    load_mode: LoadMode,
    targets_specific: bool,
    agents: Vec<(String, bool)>,
    filter: usize,
    live: Option<LiveMatrix>,
    ota_hint: Option<String>,
    ota_hint_dismiss_task: Option<Task<()>>,
    ota_hint_dismiss_pending: bool,
    toast_seq: u64,
    toast_dismiss_task: Option<Task<()>>,
    toast_last_text: Option<String>,
    palette_open: bool,
    palette_query: String,
    palette_selected: usize,
    appearance_menu_open: bool,
    overlay_epoch: u64,
    gateway_copied: bool,
    gateway_copy_task: Option<Task<()>>,
    focus_handle: Option<FocusHandle>,
    federation_menu_open: bool,
    remote_sheet_open: bool,
    pending_pairing_prefill: Option<String>,
    zone_filter: usize,
    window_bounds_sub: Option<Subscription>,
    window_appearance_sub: Option<Subscription>,
    bounds_save_task: Option<Task<()>>,
    remote_sheet: RefCell<Option<Entity<remote_sheet::RemotePairingSheetView>>>,
    inspected_plugin_id: RefCell<Option<String>>,
    plugin_inspector: RefCell<Option<Entity<plugins::PluginInspectorView>>>,
    logs_view: RefCell<Option<Entity<usage::LogsWorkspaceView>>>,
    network_view: RefCell<Option<Entity<settings::NetworkSettingsView>>>,
    flow_canvas_view: RefCell<Option<Entity<flow_canvas::FlowCanvasView>>>,
    models_ui: RefCell<models::ModelsWindowState>,
    matrix_search: RefCell<matrix::MatrixSearchStore>,
    third_party_action: RefCell<Option<matrix::ThirdPartyPendingAction>>,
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
    /// Construct the shell with initial page, theme polarity (`ADR-0008` Graphite default), and demo drawer state.
    pub fn new(page: PageId, mode: ThemeMode, drawer: bool) -> Self {
        let capabilities = demo_capabilities();
        let nav = NavModel::build(&capabilities);
        let brand_light = Arc::new(Image::from_bytes(
            ImageFormat::Png,
            BRAND_ICON_LIGHT_PNG.to_vec(),
        ));
        let brand_dark = Arc::new(Image::from_bytes(
            ImageFormat::Png,
            BRAND_ICON_DARK_PNG.to_vec(),
        ));
        let theme_preset = mode.default_preset();
        let appearance_mode = mode.appearance_mode();
        let accent = AccentPreset::Graphite;
        let palette = Palette::for_preset(theme_preset, accent);

        let mut expanded_groups = BTreeSet::new();
        for id in [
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
            custom_fonts_expanded: false,
            fonts_initialized: false,
            installed_fonts: BTreeSet::new(),
            downloading_fonts: BTreeSet::new(),
            font_download_error: None,
            font_download_task: None,
            text_scale: DEFAULT_TEXT_SCALE,
            close_to_tray: true,
            reduce_motion: false,
            hide_accounts: false,
            sidebar_collapsed: false,
            sidebar_prev_collapsed: false,
            sidebar_anim_epoch: 0,
            system_is_dark: mode == ThemeMode::Dark,
            palette,
            theme_sync_needed: true,
            brand_light,
            brand_dark,
            capabilities,
            nav,
            expanded_groups,
            group_anim_epochs: BTreeMap::new(),
            page: PageId::Overview,
            page_transition_seq: 0,
            drawer,
            load_mode: LoadMode::Static,
            targets_specific: true,
            agents: Vec::new(),
            filter: 0,
            live: None,
            ota_hint: None,
            ota_hint_dismiss_task: None,
            ota_hint_dismiss_pending: false,
            toast_seq: 0,
            toast_dismiss_task: None,
            toast_last_text: None,
            palette_open: false,
            palette_query: String::new(),
            palette_selected: 0,
            appearance_menu_open: false,
            overlay_epoch: 0,
            gateway_copied: false,
            gateway_copy_task: None,
            focus_handle: None,
            federation_menu_open: false,
            remote_sheet_open: false,
            pending_pairing_prefill: None,
            zone_filter: 0,
            window_bounds_sub: None,
            window_appearance_sub: None,
            bounds_save_task: None,
            remote_sheet: RefCell::new(None),
            inspected_plugin_id: RefCell::new(None),
            plugin_inspector: RefCell::new(None),
            logs_view: RefCell::new(None),
            network_view: RefCell::new(None),
            flow_canvas_view: RefCell::new(None),
            models_ui: RefCell::new(models::ModelsWindowState::default()),
            matrix_search: RefCell::new(matrix::MatrixSearchStore::default()),
            third_party_action: RefCell::new(None),
        };
        view.goto(page);
        view
    }

    /// Bind window focus handle for global shortcuts (`Ctrl/Cmd+K`, zoom, sidebar toggle).
    pub fn with_focus(mut self, cx: &mut Context<Self>) -> Self {
        self.focus_handle = Some(cx.focus_handle());
        self
    }

    /// Show one-time post-update notice in the TopBar (`已更新到 vX.Y.Z`).
    pub fn set_ota_hint(&mut self, hint: Option<String>) {
        let is_applied = hint.as_deref().is_some_and(state::is_applied_update_hint);
        self.ota_hint = hint;
        self.ota_hint_dismiss_task = None;
        self.ota_hint_dismiss_pending = is_applied;
    }

    pub(super) fn ensure_ota_dismiss_timer(&mut self, cx: &mut Context<Self>) {
        if !self
            .ota_hint
            .as_deref()
            .is_some_and(state::is_applied_update_hint)
        {
            self.ota_hint_dismiss_task = None;
            self.ota_hint_dismiss_pending = false;
            return;
        }
        if self.ota_hint_dismiss_task.is_some() && !self.ota_hint_dismiss_pending {
            return;
        }
        self.ota_hint_dismiss_pending = false;
        self.ota_hint_dismiss_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(APPLIED_NOTICE_AUTO_DISMISS)
                .await;
            let _ = this.update(cx, |this, cx| {
                this.ota_hint_dismiss_task = None;
                if state::dismiss_applied_ota_hint(&mut this.ota_hint) {
                    cx.notify();
                }
            });
        }));
    }

    pub(super) fn ensure_toast_dismiss_timer(&mut self, cx: &mut Context<Self>) {
        let current_msg = self
            .live
            .as_ref()
            .and_then(|live| live.message.as_ref())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        if current_msg == self.toast_last_text {
            return;
        }
        self.toast_seq = self.toast_seq.wrapping_add(1);
        let seq = self.toast_seq;
        match current_msg {
            None => {
                self.toast_last_text = None;
                self.toast_dismiss_task = None;
            }
            Some(msg) => {
                self.toast_last_text = Some(msg);
                self.toast_dismiss_task = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(TOAST_AUTO_DISMISS).await;
                    let _ = this.update(cx, |this, cx| {
                        if this.toast_seq == seq {
                            if let Some(live) = &mut this.live {
                                live.message = None;
                            }
                            this.toast_last_text = None;
                            this.toast_dismiss_task = None;
                            cx.notify();
                        }
                    });
                }));
            }
        }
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

    pub(super) fn palette(&self) -> &Palette {
        &self.palette
    }

    pub(super) fn select_trace(&mut self, trace_id: Option<String>, cx: &mut Context<Self>) {
        if let Some(live) = &mut self.live {
            live.selected_trace_id = trace_id;
        }
        cx.notify();
    }

    pub(super) fn clear_inactive_page_views(&self) {
        if self.page != PageId::Plugins {
            self.clear_plugin_inspector();
        }
        if self.page != PageId::Requests {
            *self.flow_canvas_view.borrow_mut() = None;
        }
        if !matches!(self.page, PageId::Capability(_)) {
            *self.third_party_action.borrow_mut() = None;
        }
    }

    pub(super) fn drop_window_subviews(&self) {
        self.clear_plugin_inspector();
        *self.remote_sheet.borrow_mut() = None;
        *self.logs_view.borrow_mut() = None;
        *self.network_view.borrow_mut() = None;
        *self.flow_canvas_view.borrow_mut() = None;
        *self.models_ui.borrow_mut() = models::ModelsWindowState::default();
        *self.matrix_search.borrow_mut() = matrix::MatrixSearchStore::default();
        *self.third_party_action.borrow_mut() = None;
    }

    pub(in crate::ui) fn page_header(&self, title: &str) -> Div {
        let p = self.palette();
        text(type_scale::H1, p.text_primary, title.to_string())
    }

    pub(in crate::ui) fn padded(&self) -> Div {
        div()
            .size_full()
            .max_w(px(size::CONTENT_MAX_W))
            .mx_auto()
            .pt(px(size::CONTENT_PAD.0))
            .px(px(size::CONTENT_PAD.1))
            .flex()
            .flex_col()
    }

    /// Apple / Linear 同心圆分段切换控件（外槽圆角 `8px`，内滑块 `5px` + 微阴影）。
    pub(in crate::ui) fn segmented(
        &self,
        id: &str,
        options: &[String],
        selected: usize,
        on_select: impl Fn(&mut Self, usize, &mut Window, &mut Context<Self>) + Clone + 'static,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        let hover_bg = state_layer_hover(p, false);
        let thumb_shadow = shadow_thumb(p);
        let mut track = div()
            .flex()
            .p(px(size::TRACK_PADDING))
            .gap(px(2.))
            .rounded(px(size::COMPACT_TRACK_RADIUS))
            .bg(c(p.segment_track));
        for (i, label) in options.iter().enumerate() {
            let active = i == selected;
            let f = on_select.clone();
            let fg = if active {
                p.text_primary
            } else {
                p.text_secondary
            };
            let thumb_shadows = thumb_shadow.clone();
            track = track.child(
                div()
                    .id(SharedString::from(format!("{id}-{i}")))
                    .h(px(26.))
                    .px(px(11.))
                    .flex()
                    .items_center()
                    .rounded(px(size::COMPACT_CONTROL_RADIUS))
                    .cursor_pointer()
                    .when(active, move |d| {
                        d.bg(c(p.segment_thumb)).shadow(thumb_shadows)
                    })
                    .when(!active, move |d| d.hover(move |h| h.bg(hover_bg)))
                    .child(
                        text(type_scale::SUB, fg, label.clone())
                            .font_weight(weight(if active { 600 } else { 500 }))
                            .whitespace_nowrap(),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        f(this, i, window, cx);
                        cx.notify();
                    })),
            );
        }
        div().flex().child(track)
    }
}

impl Render for ShellView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.fonts_initialized {
            self.load_cached_fonts_once(cx);
        }
        if self.theme_sync_needed {
            self.sync_window_theme(window, cx);
        }
        if self.ota_hint_dismiss_pending {
            self.ensure_ota_dismiss_timer(cx);
        }
        self.ensure_toast_dismiss_timer(cx);
        let p = *self.palette();
        let width = f32::from(window.viewport_size().width);
        let effective_collapsed = self.sidebar_collapsed || sidebar_collapsed(width);
        let ui_font_family = cx.theme().font_family.clone();

        let mut root = div()
            .id("zenpie-shell-root")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .font_family(ui_font_family)
            .text_color(c(p.text_primary));

        if let Some(grad) = p.shell_gradient {
            root = root.bg(linear_gradient(
                grad.angle_deg,
                linear_color_stop(c(grad.start_rgb).opacity(grad.start_alpha), 0.0),
                linear_color_stop(c(grad.end_rgb).opacity(grad.end_alpha), 1.0),
            ));
        } else {
            root = root.bg(c(p.sidebar).opacity(p.shell_alpha));
        }

        let remote_banner = self.remote_workspace_banner(cx);
        let page_container = animate_page_enter(
            div()
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .flex()
                .flex_col()
                .child(self.content(window, cx)),
            SharedString::from(format!(
                "page-enter-{}-{}",
                self.page.as_key(),
                self.page_transition_seq
            )),
            self.reduce_motion,
        );

        let workspace_sheet = div()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .pr(px(10.))
            .pb(px(10.))
            .flex()
            .child(
                div()
                    .size_full()
                    .rounded(px(size::SHEET_RADIUS))
                    .overflow_hidden()
                    .bg(c(p.canvas).opacity(p.canvas_alpha))
                    .border_1()
                    .border_color(c(p.hairline).opacity(if p.is_translucent() {
                        0.82
                    } else {
                        0.90
                    }))
                    .when(!p.is_dark(), |d| d.shadow_xs())
                    .flex()
                    .flex_col()
                    .when_some(remote_banner, |d, banner| d.child(banner))
                    .child(page_container),
            );

        let workspace_popover = self.workspace_popover_overlay(window, cx);
        let appearance_popover = self.appearance_popover_overlay(window, cx);
        let command_palette = self.command_palette_overlay(window, cx);
        let remote_pairing_sheet = self.remote_pairing_sheet_overlay(window, cx);
        let toast_bubble = self.toast_bubble_overlay(cx);

        root = root
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                let ks = &ev.keystroke;
                let cmd_mod = if cfg!(target_os = "macos") {
                    ks.modifiers.platform
                } else {
                    ks.modifiers.control
                };
                if cmd_mod && ks.key.eq_ignore_ascii_case("k") {
                    this.appearance_menu_open = false;
                    this.federation_menu_open = false;
                    this.remote_sheet_open = false;
                    this.palette_open = !this.palette_open;
                    this.palette_query.clear();
                    this.palette_selected = 0;
                    this.overlay_epoch = this.overlay_epoch.wrapping_add(1);
                    cx.notify();
                    return;
                }
                if cmd_mod
                    && (ks.key == "=" || ks.key == "+" || ks.key_char.as_deref() == Some("+"))
                {
                    this.step_zoom(1, window, cx);
                    return;
                }
                if cmd_mod && ks.key == "-" {
                    this.step_zoom(-1, window, cx);
                    return;
                }
                if cmd_mod && ks.key == "0" {
                    this.set_text_scale(1.0, window, cx);
                    return;
                }
                if cmd_mod && ks.key.eq_ignore_ascii_case("b") {
                    this.toggle_sidebar_collapsed(cx);
                    return;
                }
                if ks.key == "escape" && !this.palette_open {
                    if this.remote_sheet_open
                        || this.appearance_menu_open
                        || this.federation_menu_open
                    {
                        this.remote_sheet_open = false;
                        this.appearance_menu_open = false;
                        this.federation_menu_open = false;
                        cx.notify();
                    }
                    return;
                }
                if !this.palette_open {
                    return;
                }
                if cmd_mod && ks.key.eq_ignore_ascii_case("v") {
                    if let Some(clip) = cx.read_from_clipboard().and_then(|c| c.text()) {
                        let trimmed = clip.trim();
                        if looks_like_pairing_uri(trimmed) {
                            this.open_remote_pairing_sheet(Some(trimmed.to_string()), cx);
                        } else if !trimmed.is_empty() {
                            this.palette_query.push_str(trimmed);
                            this.palette_selected = 0;
                            cx.notify();
                        }
                    }
                    return;
                }
                let filtered = this.effective_palette_items();
                match ks.key.as_str() {
                    "escape" => {
                        this.palette_open = false;
                        this.palette_query.clear();
                        cx.notify();
                    }
                    "up" => {
                        this.palette_selected = this.palette_selected.saturating_sub(1);
                        cx.notify();
                    }
                    "down" => {
                        if !filtered.is_empty() {
                            this.palette_selected =
                                (this.palette_selected + 1).min(filtered.len() - 1);
                        }
                        cx.notify();
                    }
                    "enter" => {
                        let idx = this.palette_selected.min(filtered.len().saturating_sub(1));
                        if let Some(item) = filtered.get(idx) {
                            this.execute_palette_action(item.action.clone(), window, cx);
                        }
                    }
                    "backspace" => {
                        this.palette_query.pop();
                        this.palette_selected = 0;
                        cx.notify();
                    }
                    _ => {
                        if !ks.modifiers.platform
                            && !ks.modifiers.control
                            && !ks.modifiers.alt
                            && let Some(ch) = &ks.key_char
                        {
                            this.palette_query.push_str(ch);
                            this.palette_selected = 0;
                            cx.notify();
                        }
                    }
                }
            }))
            .child(self.top_bar(effective_collapsed, cx))
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .child(self.sidebar(effective_collapsed, cx))
                    .child(workspace_sheet),
            )
            .when_some(workspace_popover, |d, el| d.child(el))
            .when_some(appearance_popover, |d, el| d.child(el))
            .when_some(command_palette, |d, el| d.child(el))
            .when_some(remote_pairing_sheet, |d, el| d.child(el))
            .when_some(toast_bubble, |d, el| d.child(el));

        if let Some(fh) = &self.focus_handle {
            root = root.track_focus(fh);
        }
        root
    }
}
