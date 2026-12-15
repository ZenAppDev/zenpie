//! 主题偏好、字号缩放、动效开关与字体缓存/按需下载状态管理（CPUI 即时模式）。

use std::collections::BTreeSet;
use std::sync::mpsc;

use cpui::{FontKind, Ui};

use crate::prefs::DesktopPrefs;
use crate::tokens::{
    AccentPreset, AppearanceMode, DEFAULT_TEXT_SCALE, Palette, ThemeMode, ThemePreset,
    clamp_text_scale, fonts, step_text_scale,
};
use crate::ui::theme_sync::{
    apply_theme_to_ui, apply_window_backdrop, live_mono_font_kind, live_ui_font_kind,
};
use crate::ui::{ShellView, font_store};

pub(in crate::ui) enum PendingFontSelection {
    Ui(String),
    Mono(String),
    Scheme(fonts::FontScheme),
}

pub(in crate::ui) struct FontDownloadOutcome {
    pub(in crate::ui) keys: Vec<String>,
    pub(in crate::ui) target: PendingFontSelection,
    pub(in crate::ui) result: Result<(), String>,
}

fn platform_seed_fonts() -> Vec<String> {
    let mut names = vec![
        fonts::default_ui_font().to_string(),
        fonts::default_mono_font().to_string(),
        fonts::classic_mono_font().to_string(),
    ];
    for &scheme in fonts::FontScheme::ALL {
        if !scheme.is_downloadable_scheme() {
            for fam in [scheme.ui_font(), scheme.mono_font()].into_iter().flatten() {
                names.push(fam.to_string());
            }
        }
    }
    names
}

fn discover_seed_fonts() -> BTreeSet<String> {
    let mut names = platform_seed_fonts();
    if let Some(dir) = font_store::fonts_dir() {
        for spec in font_store::DOWNLOADABLE_FONTS {
            let path = dir.join(spec.file_name);
            if path.is_file() {
                names.push(spec.family.to_string());
            }
        }
    }
    font_store::installed_font_set(&names)
}

fn normalize_opt_font(font: Option<String>) -> Option<String> {
    font.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

impl ShellView {
    /// Configure theme preset, appearance mode, accent, and motion flags for headless previews
    /// and offscreen visual tests without persisting to disk.
    pub fn with_preview_appearance(
        mut self,
        preset: ThemePreset,
        appearance_mode: AppearanceMode,
        accent: AccentPreset,
        reduce_motion: bool,
    ) -> Self {
        self.theme_preset = preset;
        self.appearance_mode = appearance_mode;
        self.accent = accent;
        self.reduce_motion = reduce_motion;
        self.system_is_dark = appearance_mode.resolve_dark(preset, preset.is_dark());
        self.refresh_palette();
        self.theme_sync_needed = true;
        self
    }

    /// Configure active UI and monospace fonts for headless previews and offscreen visual tests
    /// without persisting to disk.
    pub fn with_preview_fonts(
        mut self,
        ui_font: Option<String>,
        mono_font: Option<String>,
    ) -> Self {
        let ui = normalize_opt_font(ui_font);
        let mono = normalize_opt_font(mono_font);
        self.ui_font = ui;
        self.mono_font = mono;
        if !self.startup_fonts_captured {
            self.startup_fonts_captured = true;
            self.startup_ui_font = None;
            self.startup_mono_font = None;
        }
        self
    }

    /// Active CPUI [`FontKind`] for live UI text rendering across the shell and popovers.
    pub(in crate::ui) fn active_ui_font_kind(&self) -> FontKind {
        live_ui_font_kind(
            self.ui_font.as_deref(),
            self.startup_ui_font.as_deref(),
            &self.startup_registered_fonts,
        )
        .0
    }

    /// Active CPUI [`FontKind`] for live monospace code & log preview rendering.
    pub(in crate::ui) fn active_mono_font_kind(&self) -> FontKind {
        live_mono_font_kind(
            self.mono_font.as_deref(),
            self.startup_mono_font.as_deref(),
            &self.startup_registered_fonts,
        )
        .0
    }

    /// Whether the currently selected UI and monospace fonts are both applied live in this window.
    pub(in crate::ui) fn fonts_applied_live(&self) -> bool {
        let (_, ui_live) = live_ui_font_kind(
            self.ui_font.as_deref(),
            self.startup_ui_font.as_deref(),
            &self.startup_registered_fonts,
        );
        let (_, mono_live) = live_mono_font_kind(
            self.mono_font.as_deref(),
            self.startup_mono_font.as_deref(),
            &self.startup_registered_fonts,
        );
        ui_live && mono_live
    }

    /// Whether any appearance or typography preference differs from factory defaults.
    pub(in crate::ui) fn is_appearance_customized(&self) -> bool {
        self.theme_preset != ThemePreset::default()
            || self.appearance_mode != AppearanceMode::default()
            || self.accent != AccentPreset::default()
            || self.ui_font.is_some()
            || self.mono_font.is_some()
            || (self.text_scale - DEFAULT_TEXT_SCALE).abs() > 0.001
            || self.reduce_motion
            || self.hide_accounts
    }

    /// Reset theme, accent, fonts (back to System Default), text scale, and interface switches.
    pub(in crate::ui) fn reset_appearance_defaults(&mut self, ui: &mut Ui<'_>) {
        self.theme_preset = ThemePreset::default();
        self.appearance_mode = AppearanceMode::default();
        self.accent = AccentPreset::default();
        self.ui_font = None;
        self.mono_font = None;
        self.text_scale = DEFAULT_TEXT_SCALE;
        self.reduce_motion = false;
        self.hide_accounts = false;
        self.font_download_error = None;
        self.font_restart_notice = None;
        self.refresh_palette();
        self.theme_sync_needed = true;
        self.sync_window_theme(ui);
        self.persist_prefs();
        self.push_toast("已恢复默认外观与系统字体", false);
    }

    pub(in crate::ui) fn hydrate_prefs(&mut self, prefs: &DesktopPrefs) {
        self.theme_preset = prefs.theme_preset;
        self.appearance_mode = prefs.appearance_mode;
        self.accent = prefs.accent;
        self.ui_font = prefs.ui_font.clone();
        self.mono_font = prefs.mono_font.clone();
        if !self.startup_fonts_captured {
            self.startup_fonts_captured = true;
            self.startup_ui_font = prefs.ui_font.clone();
            self.startup_mono_font = prefs.mono_font.clone();
        }
        self.text_scale = clamp_text_scale(prefs.text_scale);
        self.close_to_tray = prefs.close_to_tray;
        self.reduce_motion = prefs.reduce_motion;
        self.hide_accounts = prefs.hide_accounts;
        self.sidebar_collapsed = prefs.sidebar_collapsed;
        self.refresh_palette();
        self.theme_sync_needed = true;
    }

    pub(in crate::ui) fn refresh_palette(&mut self) {
        let dark = self
            .appearance_mode
            .resolve_dark(self.theme_preset, self.system_is_dark);
        self.palette = Palette::resolve(self.theme_preset, self.accent, dark);
        self.mode = if self.palette.is_dark() {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        };
    }

    pub(in crate::ui) fn sync_window_theme(&mut self, ui: &mut Ui<'_>) {
        // Detect system dark-mode shifts while AppearanceMode::System is active.
        if self.appearance_mode == AppearanceMode::System {
            let cpui_dark = ui.theme().is_dark();
            if self.system_is_dark != cpui_dark {
                self.system_is_dark = cpui_dark;
                self.refresh_palette();
                self.theme_sync_needed = true;
            }
        }

        if self.theme_sync_needed {
            self.theme_sync_needed = false;
            apply_theme_to_ui(
                ui,
                self.theme_preset,
                self.appearance_mode,
                self.accent,
                self.text_scale,
                self.reduce_motion,
            );
        }

        let desired_backdrop = (self.palette.backdrop, self.palette.is_dark());
        if self.applied_backdrop != Some(desired_backdrop) {
            apply_window_backdrop(ui, desired_backdrop.0, desired_backdrop.1);
            self.applied_backdrop = Some(desired_backdrop);
        }
    }

    pub(in crate::ui) fn set_theme(&mut self, mode: ThemeMode, ui: &mut Ui<'_>) {
        let dark = mode == ThemeMode::Dark;
        self.theme_preset = self.theme_preset.with_polarity(dark);
        self.appearance_mode = mode.appearance_mode();
        self.refresh_palette();
        self.theme_sync_needed = true;
        self.sync_window_theme(ui);
        self.persist_prefs();
    }

    pub(in crate::ui) fn set_theme_preset(&mut self, preset: ThemePreset, ui: &mut Ui<'_>) {
        self.theme_preset = preset;
        if let Some(mode) = preset.fixed_appearance_mode() {
            self.appearance_mode = mode;
        }
        self.refresh_palette();
        self.theme_sync_needed = true;
        self.sync_window_theme(ui);
        self.persist_prefs();
    }

    pub(in crate::ui) fn set_appearance_mode(&mut self, mode: AppearanceMode, ui: &mut Ui<'_>) {
        self.appearance_mode = mode;
        match mode {
            AppearanceMode::Light => self.theme_preset = self.theme_preset.with_polarity(false),
            AppearanceMode::Dark => self.theme_preset = self.theme_preset.with_polarity(true),
            AppearanceMode::System => {
                self.system_is_dark = ui.theme().is_dark();
            }
        }
        self.refresh_palette();
        self.theme_sync_needed = true;
        self.sync_window_theme(ui);
        self.persist_prefs();
    }

    pub(in crate::ui) fn set_accent(&mut self, accent: AccentPreset, ui: &mut Ui<'_>) {
        self.accent = accent;
        self.refresh_palette();
        self.theme_sync_needed = true;
        self.sync_window_theme(ui);
        self.persist_prefs();
    }

    pub(in crate::ui) fn set_ui_font(&mut self, font: Option<String>) {
        self.ui_font = normalize_opt_font(font);
        self.refresh_font_live_status();
        self.persist_prefs();
    }

    pub(in crate::ui) fn set_mono_font(&mut self, font: Option<String>) {
        self.mono_font = normalize_opt_font(font);
        self.refresh_font_live_status();
        self.persist_prefs();
    }

    pub(in crate::ui) fn set_font_scheme(&mut self, scheme: fonts::FontScheme) {
        self.ui_font = scheme.ui_font().map(str::to_string);
        self.mono_font = scheme.mono_font().map(str::to_string);
        self.refresh_font_live_status();
        self.persist_prefs();
    }

    fn refresh_font_live_status(&mut self) {
        if self.fonts_applied_live() {
            self.font_restart_notice = None;
        } else {
            let ui_name = fonts::display_ui_font(self.ui_font.as_deref());
            let mono_name = fonts::display_mono_font(self.mono_font.as_deref());
            self.font_restart_notice = Some(format!(
                "已保存字体设置（{ui_name} · {mono_name}），当前字体为新下载或扩展字体，重启应用后全面生效"
            ));
        }
    }

    pub(in crate::ui) fn load_cached_fonts_once(&mut self, waker: cpui::Waker) {
        self.fonts_initialized = true;
        let seed = discover_seed_fonts();
        self.installed_fonts = seed.clone();
        self.startup_registered_fonts = seed;

        // Probe real OS-installed curated fonts in the background via `cpui::FontSpec::check()`
        // so frame 1 stays instantaneous while user-installed fonts (e.g. MiSans, Noto Sans SC,
        // JetBrains Mono) appear accurately as ready.
        let (tx, rx) = mpsc::channel();
        self.font_probe_rx = Some(rx);
        let _ = std::thread::Builder::new()
            .name("zenpie-font-probe".into())
            .spawn(move || {
                let probed = font_store::probe_curated_system_fonts();
                let _ = tx.send(probed);
                waker.wake();
            });
    }

    pub(in crate::ui) fn poll_font_probe(&mut self) -> bool {
        let probed = match &self.font_probe_rx {
            Some(rx) => match rx.try_recv() {
                Ok(set) => Some(set),
                Err(mpsc::TryRecvError::Empty) => return false,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.font_probe_rx = None;
                    return false;
                }
            },
            None => return false,
        };
        self.font_probe_rx = None;
        if let Some(set) = probed {
            self.startup_registered_fonts = set.clone();
            self.installed_fonts = set;
            if let Some(dir) = font_store::fonts_dir() {
                for spec in font_store::DOWNLOADABLE_FONTS {
                    if dir.join(spec.file_name).is_file() {
                        self.installed_fonts
                            .insert(font_store::normalize_family(spec.family));
                    }
                }
            }
            self.refresh_font_live_status();
            return true;
        }
        false
    }

    pub(in crate::ui) fn is_font_downloading(&self, family: &str) -> bool {
        self.downloading_fonts
            .contains(&font_store::normalize_family(family))
    }

    pub(in crate::ui) fn is_scheme_downloading(&self, scheme: fonts::FontScheme) -> bool {
        [scheme.ui_font(), scheme.mono_font()]
            .into_iter()
            .flatten()
            .any(|fam| self.is_font_downloading(fam))
    }

    pub(in crate::ui) fn select_ui_font(&mut self, font: Option<String>, ui: &Ui<'_>) {
        self.font_download_error = None;
        let Some(family) = normalize_opt_font(font) else {
            self.set_ui_font(None);
            return;
        };
        if font_store::is_font_installed(&self.installed_fonts, &family) {
            self.set_ui_font(Some(family));
            return;
        }
        if let Some(spec) = font_store::find_downloadable(&family) {
            self.download_and_apply_fonts(
                vec![spec],
                PendingFontSelection::Ui(spec.family.to_string()),
                ui.waker(),
            );
        } else {
            self.font_download_error = Some(format!("当前系统未安装字体「{family}」"));
        }
    }

    pub(in crate::ui) fn select_mono_font(&mut self, font: Option<String>, ui: &Ui<'_>) {
        self.font_download_error = None;
        let Some(family) = normalize_opt_font(font) else {
            self.set_mono_font(None);
            return;
        };
        if font_store::is_font_installed(&self.installed_fonts, &family) {
            self.set_mono_font(Some(family));
            return;
        }
        if let Some(spec) = font_store::find_downloadable(&family) {
            self.download_and_apply_fonts(
                vec![spec],
                PendingFontSelection::Mono(spec.family.to_string()),
                ui.waker(),
            );
        } else {
            self.font_download_error = Some(format!("当前系统未安装字体「{family}」"));
        }
    }

    pub(in crate::ui) fn select_font_scheme(&mut self, scheme: fonts::FontScheme, ui: &Ui<'_>) {
        self.font_download_error = None;
        match font_store::missing_downloadables_for_scheme(scheme, &self.installed_fonts) {
            Ok(missing) if missing.is_empty() => {
                self.set_font_scheme(scheme);
            }
            Ok(missing) => {
                self.download_and_apply_fonts(
                    missing,
                    PendingFontSelection::Scheme(scheme),
                    ui.waker(),
                );
            }
            Err(_) if self.installed_fonts.is_empty() => {
                self.set_font_scheme(scheme);
            }
            Err(unavailable) => {
                self.font_download_error = Some(format!(
                    "当前系统未安装所需字体：{}",
                    unavailable.join("、")
                ));
            }
        }
    }

    fn download_and_apply_fonts(
        &mut self,
        specs: Vec<&'static font_store::DownloadableFont>,
        target: PendingFontSelection,
        waker: cpui::Waker,
    ) {
        let Some(dir) = font_store::fonts_dir() else {
            self.font_download_error = Some("无法定位本地字体缓存目录 ~/.zenpie/data/fonts".into());
            return;
        };
        let keys: Vec<String> = specs
            .iter()
            .map(|spec| font_store::normalize_family(spec.family))
            .collect();
        self.downloading_fonts.clear();
        for key in &keys {
            self.downloading_fonts.insert(key.clone());
        }
        self.font_download_error = None;

        let (tx, rx) = mpsc::channel();
        self.font_download_rx = Some(rx);
        std::thread::spawn(move || {
            let result = (|| {
                for spec in specs {
                    let _ = font_store::download_font_blocking(spec, &dir)?;
                }
                Ok(())
            })();
            let _ = tx.send(FontDownloadOutcome {
                keys,
                target,
                result,
            });
            waker.wake();
        });
    }

    pub(in crate::ui) fn poll_font_download(&mut self) -> bool {
        let outcome = match &self.font_download_rx {
            Some(rx) => match rx.try_recv() {
                Ok(out) => Some(out),
                Err(mpsc::TryRecvError::Empty) => return false,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.font_download_rx = None;
                    self.downloading_fonts.clear();
                    return false;
                }
            },
            None => return false,
        };
        let Some(out) = outcome else {
            return false;
        };
        self.font_download_rx = None;
        for key in &out.keys {
            self.downloading_fonts.remove(key);
        }
        match out.result {
            Ok(()) => {
                for key in &out.keys {
                    self.installed_fonts.insert(key.clone());
                }
                self.font_download_error = None;
                match out.target {
                    PendingFontSelection::Ui(fam) => self.set_ui_font(Some(fam)),
                    PendingFontSelection::Mono(fam) => self.set_mono_font(Some(fam)),
                    PendingFontSelection::Scheme(scheme) => self.set_font_scheme(scheme),
                }
                if self.fonts_applied_live() {
                    self.push_toast("字体已就绪并立即生效", false);
                } else {
                    self.push_toast("字体已下载并保存，重启应用后全面生效", false);
                }
            }
            Err(err) => {
                self.font_download_error = Some(err);
            }
        }
        true
    }

    pub(in crate::ui) fn set_text_scale(&mut self, scale: f32, ui: &mut Ui<'_>) {
        let clamped = clamp_text_scale(scale);
        if (self.text_scale - clamped).abs() < 0.001 {
            return;
        }
        self.text_scale = clamped;
        self.theme_sync_needed = true;
        self.sync_window_theme(ui);
        self.persist_prefs();
    }

    pub(in crate::ui) fn step_zoom(&mut self, delta: i8, ui: &mut Ui<'_>) {
        let next = step_text_scale(self.text_scale, delta);
        self.set_text_scale(next, ui);
    }

    pub(in crate::ui) fn toggle_hide_accounts(&mut self) {
        self.hide_accounts = !self.hide_accounts;
        self.persist_prefs();
    }

    pub(in crate::ui) fn set_reduce_motion(&mut self, reduced: bool, ui: &mut Ui<'_>) {
        self.reduce_motion = reduced;
        self.theme_sync_needed = true;
        self.sync_window_theme(ui);
        self.persist_prefs();
    }

    /// Update the close-to-tray preference and persist to `desktop.json`.
    pub fn set_close_to_tray(&mut self, enabled: bool) {
        self.close_to_tray = enabled;
        self.persist_prefs();
    }
}
