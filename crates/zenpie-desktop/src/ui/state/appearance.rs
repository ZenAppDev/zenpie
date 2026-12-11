//! 主题偏好、字号缩放、动效开关与字体缓存/按需下载状态管理（CPUI 即时模式）。

use std::collections::BTreeSet;
use std::sync::mpsc;

use cpui::Ui;

use crate::prefs::DesktopPrefs;
use crate::tokens::{
    AccentPreset, AppearanceMode, Palette, ThemeMode, ThemePreset, clamp_text_scale, fonts,
    step_text_scale,
};
use crate::ui::theme_sync::{apply_theme_to_ui, apply_window_backdrop};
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

fn platform_builtin_fonts() -> Vec<String> {
    let mut names = vec![
        fonts::default_ui_font().to_string(),
        fonts::default_mono_font().to_string(),
    ];
    #[cfg(target_os = "windows")]
    names.extend(
        [
            "Segoe UI Variable Text",
            "Segoe UI",
            "Microsoft YaHei UI",
            "Consolas",
            "Cascadia Mono",
        ]
        .into_iter()
        .map(str::to_string),
    );
    #[cfg(target_os = "macos")]
    names.extend(
        [
            "PingFang SC",
            "SF Pro",
            "SF Mono",
            "Menlo",
            "Hiragino Sans GB",
        ]
        .into_iter()
        .map(str::to_string),
    );
    #[cfg(target_os = "linux")]
    names.extend(
        ["Noto Sans CJK SC", "DejaVu Sans", "DejaVu Sans Mono"]
            .into_iter()
            .map(str::to_string),
    );
    names
}

fn discover_available_fonts() -> BTreeSet<String> {
    let mut names = platform_builtin_fonts();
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

    pub(in crate::ui) fn hydrate_prefs(&mut self, prefs: &DesktopPrefs) {
        self.theme_preset = prefs.theme_preset;
        self.appearance_mode = prefs.appearance_mode;
        self.accent = prefs.accent;
        self.ui_font = prefs.ui_font.clone();
        self.mono_font = prefs.mono_font.clone();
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
        match preset {
            ThemePreset::GraphiteDark
            | ThemePreset::GoogleDark
            | ThemePreset::EspressoDark
            | ThemePreset::MidnightNord
            | ThemePreset::FrostedObsidian => {
                self.appearance_mode = AppearanceMode::Dark;
            }
            ThemePreset::GraphiteLight
            | ThemePreset::GoogleLight
            | ThemePreset::WarmPaper
            | ThemePreset::NordicFrost
            | ThemePreset::FrostedLight => {
                self.appearance_mode = AppearanceMode::Light;
            }
            ThemePreset::AuroraGlass
            | ThemePreset::MistGradient
            | ThemePreset::SunsetGlass
            | ThemePreset::SakuraGlass => {}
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
        self.ui_font = font.filter(|s| !s.trim().is_empty());
        self.persist_prefs();
    }

    pub(in crate::ui) fn set_mono_font(&mut self, font: Option<String>) {
        self.mono_font = font.filter(|s| !s.trim().is_empty());
        self.persist_prefs();
    }

    pub(in crate::ui) fn set_font_scheme(&mut self, scheme: fonts::FontScheme) {
        self.ui_font = scheme.ui_font().map(str::to_string);
        self.mono_font = scheme.mono_font().map(str::to_string);
        self.persist_prefs();
    }

    pub(in crate::ui) fn load_cached_fonts_once(&mut self) {
        self.fonts_initialized = true;
        self.installed_fonts = discover_available_fonts();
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
        let Some(family) = font.filter(|s| !s.trim().is_empty()) else {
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
        let Some(family) = font.filter(|s| !s.trim().is_empty()) else {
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
                self.installed_fonts = discover_available_fonts();
                self.font_download_error = None;
                match out.target {
                    PendingFontSelection::Ui(fam) => self.set_ui_font(Some(fam)),
                    PendingFontSelection::Mono(fam) => self.set_mono_font(Some(fam)),
                    PendingFontSelection::Scheme(scheme) => self.set_font_scheme(scheme),
                }
                self.push_toast("字体已下载并保存，下次打开窗口生效", false);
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
