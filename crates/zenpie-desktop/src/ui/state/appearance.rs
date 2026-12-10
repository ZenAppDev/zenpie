//! 主题偏好、字号缩放、动效开关与字体缓存/按需下载状态管理。

use std::borrow::Cow;

use gpui_kit::{App, Context, Window};

use crate::prefs::DesktopPrefs;
use crate::tokens::{
    AccentPreset, AppearanceMode, Palette, ThemeMode, ThemePreset, clamp_text_scale, fonts,
    step_text_scale,
};
use crate::ui::motion::sync_reduce_motion;
use crate::ui::theme_sync::apply_theme_spec;
use crate::ui::{ShellView, font_store};

enum PendingFontSelection {
    Ui(String),
    Mono(String),
    Scheme(fonts::FontScheme),
}

impl ShellView {
    pub(in crate::ui) fn hydrate_prefs(&mut self, prefs: &DesktopPrefs, cx: &mut App) {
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
        self.sidebar_prev_collapsed = prefs.sidebar_collapsed;
        sync_reduce_motion(self.reduce_motion, cx);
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

    pub(in crate::ui) fn sync_window_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.theme_sync_needed = false;
        sync_reduce_motion(self.reduce_motion, cx);
        apply_theme_spec(
            &self.palette,
            self.ui_font.as_deref(),
            self.mono_font.as_deref(),
            self.text_scale,
            Some(window),
            cx,
        );
    }

    pub(in crate::ui) fn set_theme(
        &mut self,
        mode: ThemeMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dark = mode == ThemeMode::Dark;
        self.theme_preset = self.theme_preset.with_polarity(dark);
        self.appearance_mode = mode.appearance_mode();
        self.refresh_palette();
        self.sync_window_theme(window, cx);
        self.persist_prefs();
        cx.notify();
    }

    pub(in crate::ui) fn set_theme_preset(
        &mut self,
        preset: ThemePreset,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
        self.sync_window_theme(window, cx);
        self.persist_prefs();
        cx.notify();
    }

    pub(in crate::ui) fn set_appearance_mode(
        &mut self,
        mode: AppearanceMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.appearance_mode = mode;
        match mode {
            AppearanceMode::Light => self.theme_preset = self.theme_preset.with_polarity(false),
            AppearanceMode::Dark => self.theme_preset = self.theme_preset.with_polarity(true),
            AppearanceMode::System => {}
        }
        self.refresh_palette();
        self.sync_window_theme(window, cx);
        self.persist_prefs();
        cx.notify();
    }

    pub(in crate::ui) fn set_accent(
        &mut self,
        accent: AccentPreset,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.accent = accent;
        self.refresh_palette();
        self.sync_window_theme(window, cx);
        self.persist_prefs();
        cx.notify();
    }

    pub(in crate::ui) fn set_ui_font(
        &mut self,
        font: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ui_font = font.filter(|s| !s.trim().is_empty());
        self.sync_window_theme(window, cx);
        self.persist_prefs();
        cx.notify();
    }

    pub(in crate::ui) fn set_mono_font(
        &mut self,
        font: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.mono_font = font.filter(|s| !s.trim().is_empty());
        self.sync_window_theme(window, cx);
        self.persist_prefs();
        cx.notify();
    }

    pub(in crate::ui) fn set_font_scheme(
        &mut self,
        scheme: fonts::FontScheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ui_font = scheme.ui_font().map(str::to_string);
        self.mono_font = scheme.mono_font().map(str::to_string);
        self.sync_window_theme(window, cx);
        self.persist_prefs();
        cx.notify();
    }

    pub(in crate::ui) fn load_cached_fonts_once(&mut self, cx: &mut Context<Self>) {
        self.fonts_initialized = true;
        if let Some(dir) = font_store::fonts_dir() {
            let cached = font_store::read_cached_font_files(&dir);
            if !cached.is_empty() {
                let payloads: Vec<Cow<'static, [u8]>> =
                    cached.into_iter().map(Cow::Owned).collect();
                if let Err(err) = cx.text_system().add_fonts(payloads) {
                    tracing::warn!(error = %err, "failed to register cached local fonts");
                }
            }
        }
        self.refresh_installed_fonts(cx);
    }

    fn refresh_installed_fonts(&mut self, cx: &App) {
        let names = cx.text_system().all_font_names();
        self.installed_fonts = font_store::installed_font_set(&names);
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

    pub(in crate::ui) fn select_ui_font(
        &mut self,
        font: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.font_download_error = None;
        let Some(family) = font.filter(|s| !s.trim().is_empty()) else {
            self.set_ui_font(None, window, cx);
            return;
        };
        if font_store::is_font_installed(&self.installed_fonts, &family) {
            self.set_ui_font(Some(family), window, cx);
            return;
        }
        if let Some(spec) = font_store::find_downloadable(&family) {
            self.download_and_apply_fonts(
                vec![spec],
                PendingFontSelection::Ui(spec.family.to_string()),
                window,
                cx,
            );
        } else {
            self.font_download_error = Some(format!("当前系统未安装字体「{family}」"));
            cx.notify();
        }
    }

    pub(in crate::ui) fn select_mono_font(
        &mut self,
        font: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.font_download_error = None;
        let Some(family) = font.filter(|s| !s.trim().is_empty()) else {
            self.set_mono_font(None, window, cx);
            return;
        };
        if font_store::is_font_installed(&self.installed_fonts, &family) {
            self.set_mono_font(Some(family), window, cx);
            return;
        }
        if let Some(spec) = font_store::find_downloadable(&family) {
            self.download_and_apply_fonts(
                vec![spec],
                PendingFontSelection::Mono(spec.family.to_string()),
                window,
                cx,
            );
        } else {
            self.font_download_error = Some(format!("当前系统未安装字体「{family}」"));
            cx.notify();
        }
    }

    pub(in crate::ui) fn select_font_scheme(
        &mut self,
        scheme: fonts::FontScheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.font_download_error = None;
        match font_store::missing_downloadables_for_scheme(scheme, &self.installed_fonts) {
            Ok(missing) if missing.is_empty() => {
                self.set_font_scheme(scheme, window, cx);
            }
            Ok(missing) => {
                self.download_and_apply_fonts(
                    missing,
                    PendingFontSelection::Scheme(scheme),
                    window,
                    cx,
                );
            }
            Err(_) if self.installed_fonts.is_empty() => {
                self.set_font_scheme(scheme, window, cx);
            }
            Err(unavailable) => {
                self.font_download_error = Some(format!(
                    "当前系统未安装所需字体：{}",
                    unavailable.join("、")
                ));
                cx.notify();
            }
        }
    }

    fn download_and_apply_fonts(
        &mut self,
        specs: Vec<&'static font_store::DownloadableFont>,
        target: PendingFontSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dir) = font_store::fonts_dir() else {
            self.font_download_error = Some("无法定位本地字体缓存目录 ~/.zenpie/data/fonts".into());
            cx.notify();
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
        cx.notify();

        self.font_download_task = Some(cx.spawn_in(window, async move |this, cx| {
            let download_result = cx
                .background_executor()
                .spawn(async move {
                    let mut blobs = Vec::with_capacity(specs.len());
                    for spec in specs {
                        let (_path, bytes) = font_store::download_font_blocking(spec, &dir)?;
                        blobs.push(bytes);
                    }
                    Ok::<Vec<Vec<u8>>, String>(blobs)
                })
                .await;

            let _ = this.update_in(cx, |this, window, cx| {
                this.font_download_task = None;
                for key in &keys {
                    this.downloading_fonts.remove(key);
                }
                match download_result {
                    Ok(blobs) => {
                        let payloads: Vec<Cow<'static, [u8]>> =
                            blobs.into_iter().map(Cow::Owned).collect();
                        if let Err(err) = cx.text_system().add_fonts(payloads) {
                            this.font_download_error = Some(format!("注册下载字体失败：{err}"));
                            cx.notify();
                            return;
                        }
                        this.refresh_installed_fonts(cx);
                        this.font_download_error = None;
                        match target {
                            PendingFontSelection::Ui(fam) => {
                                this.set_ui_font(Some(fam), window, cx);
                            }
                            PendingFontSelection::Mono(fam) => {
                                this.set_mono_font(Some(fam), window, cx);
                            }
                            PendingFontSelection::Scheme(scheme) => {
                                this.set_font_scheme(scheme, window, cx);
                            }
                        }
                    }
                    Err(err) => {
                        this.font_download_error = Some(err);
                        cx.notify();
                    }
                }
            });
        }));
    }

    pub(in crate::ui) fn set_text_scale(
        &mut self,
        scale: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let clamped = clamp_text_scale(scale);
        if (self.text_scale - clamped).abs() < 0.001 {
            return;
        }
        self.text_scale = clamped;
        self.sync_window_theme(window, cx);
        self.persist_prefs();
        cx.notify();
    }

    pub(in crate::ui) fn step_zoom(
        &mut self,
        delta: i8,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next = step_text_scale(self.text_scale, delta);
        self.set_text_scale(next, window, cx);
    }

    pub(in crate::ui) fn toggle_hide_accounts(&mut self, cx: &mut Context<Self>) {
        self.hide_accounts = !self.hide_accounts;
        self.persist_prefs();
        cx.notify();
    }

    pub(in crate::ui) fn set_reduce_motion(&mut self, reduced: bool, cx: &mut Context<Self>) {
        self.reduce_motion = reduced;
        sync_reduce_motion(reduced, cx);
        self.persist_prefs();
        cx.notify();
    }

    pub(in crate::ui) fn set_close_to_tray(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.close_to_tray = enabled;
        self.persist_prefs();
        cx.notify();
    }
}
