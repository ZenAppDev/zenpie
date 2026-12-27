use std::collections::BTreeSet;
use std::sync::mpsc;

use cpui::{FontKind, Ui};

use crate::ui::theme_sync::{
    apply_theme_to_ui, apply_window_backdrop, live_mono_font_kind, live_ui_font_kind,
};
use crate::ui::{ShellView, font_store};
use desktop_model::prefs::DesktopPrefs;
use desktop_model::tokens::{
    AppearanceMode, DEFAULT_TEXT_SCALE, Palette, ThemeMode, ThemePreset, clamp_text_scale, fonts,
    step_text_scale,
};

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

fn discover_seed_fonts() -> BTreeSet<String> {
    let mut names = vec![
        fonts::default_ui_font().to_string(),
        fonts::default_mono_font().to_string(),
        fonts::classic_mono_font().to_string(),
    ];
    for &scheme in fonts::FontScheme::ALL {
        if !scheme.is_downloadable_scheme() {
            names.extend(
                [scheme.ui_font(), scheme.mono_font()]
                    .into_iter()
                    .flatten()
                    .map(str::to_string),
            );
        }
    }
    if let Some(dir) = font_store::fonts_dir() {
        names.extend(
            font_store::DOWNLOADABLE_FONTS
                .iter()
                .filter(|spec| dir.join(spec.file_name).is_file())
                .map(|spec| spec.family.to_string()),
        );
    }
    font_store::installed_font_set(&names)
}

fn normalize_opt_font(font: Option<String>) -> Option<String> {
    font.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

impl ShellView {
    pub fn with_preview_appearance(
        mut self,
        preset: ThemePreset,
        appearance_mode: AppearanceMode,
        reduce_motion: bool,
    ) -> Self {
        self.theme_preset = preset;
        self.appearance_mode = appearance_mode;
        self.reduce_motion = reduce_motion;
        self.system_is_dark = appearance_mode.resolve_dark(false);
        self.refresh_palette();
        self.theme_sync_needed = true;
        self
    }

    pub(in crate::ui) fn active_ui_font_kind(&self) -> FontKind {
        live_ui_font_kind(
            self.ui_font.as_deref(),
            self.startup_ui_font.as_deref(),
            &self.startup_registered_fonts,
        )
        .0
    }

    pub(in crate::ui) fn active_mono_font_kind(&self) -> FontKind {
        live_mono_font_kind(
            self.mono_font.as_deref(),
            self.startup_mono_font.as_deref(),
            &self.startup_registered_fonts,
        )
        .0
    }

    pub(in crate::ui) fn fonts_applied_live(&self) -> bool {
        live_ui_font_kind(
            self.ui_font.as_deref(),
            self.startup_ui_font.as_deref(),
            &self.startup_registered_fonts,
        )
        .1 && live_mono_font_kind(
            self.mono_font.as_deref(),
            self.startup_mono_font.as_deref(),
            &self.startup_registered_fonts,
        )
        .1
    }

    pub(in crate::ui) fn is_appearance_customized(&self) -> bool {
        self.theme_preset != ThemePreset::default()
            || self.appearance_mode != AppearanceMode::default()
            || self.ui_font.is_some()
            || self.mono_font.is_some()
            || (self.text_scale - DEFAULT_TEXT_SCALE).abs() > 0.001
            || self.reduce_motion
            || self.hide_accounts
    }

    fn commit_theme(&mut self, ui: &mut Ui<'_>, refresh: bool) {
        if refresh {
            self.refresh_palette();
        }
        self.theme_sync_needed = true;
        self.sync_window_theme(ui);
        self.persist_prefs();
    }

    pub(in crate::ui) fn reset_appearance_defaults(&mut self, ui: &mut Ui<'_>) {
        self.theme_preset = ThemePreset::default();
        self.appearance_mode = AppearanceMode::default();
        self.ui_font = None;
        self.mono_font = None;
        self.text_scale = DEFAULT_TEXT_SCALE;
        self.reduce_motion = false;
        self.hide_accounts = false;
        self.font_download_error = None;
        self.font_restart_notice = None;
        self.commit_theme(ui, true);
        self.push_toast("已恢复默认外观与系统字体", false);
    }

    pub(in crate::ui) fn hydrate_prefs(&mut self, prefs: &DesktopPrefs) {
        self.theme_preset = prefs.theme_preset;
        self.appearance_mode = prefs.appearance_mode;
        self.ui_font = prefs.ui_font.clone();
        self.mono_font = prefs.mono_font.clone();
        if !self.startup_fonts_captured {
            self.startup_fonts_captured = true;
            self.startup_ui_font = prefs.ui_font.clone();
            self.startup_mono_font = prefs.mono_font.clone();
        }
        self.text_scale = clamp_text_scale(prefs.text_scale);
        self.reduce_motion = prefs.reduce_motion;
        self.hide_accounts = prefs.hide_accounts;
        self.sidebar_collapsed = prefs.sidebar_collapsed;
        self.refresh_palette();
        self.theme_sync_needed = true;
    }

    pub(in crate::ui) fn refresh_palette(&mut self) {
        self.palette = Palette::resolve(
            self.theme_preset,
            self.appearance_mode.resolve_dark(self.system_is_dark),
        );
        self.mode = if self.palette.is_dark() {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        };
    }

    pub(in crate::ui) fn sync_window_theme(&mut self, ui: &mut Ui<'_>) {
        if self.appearance_mode == AppearanceMode::System {
            let dark = ui.theme().is_dark();
            if self.system_is_dark != dark {
                self.system_is_dark = dark;
                self.refresh_palette();
                self.theme_sync_needed = true;
            }
        }
        if std::mem::take(&mut self.theme_sync_needed) {
            apply_theme_to_ui(
                ui,
                self.theme_preset,
                self.appearance_mode,
                self.text_scale,
                self.reduce_motion,
            );
        }
        let backdrop = (self.palette.backdrop, self.palette.is_dark());
        if self.applied_backdrop != Some(backdrop) {
            apply_window_backdrop(ui, backdrop.0, backdrop.1);
            self.applied_backdrop = Some(backdrop);
        }
    }

    pub(in crate::ui) fn set_theme(&mut self, mode: ThemeMode, ui: &mut Ui<'_>) {
        self.appearance_mode = mode.appearance_mode();
        self.commit_theme(ui, true);
    }

    pub(in crate::ui) fn set_theme_preset(&mut self, preset: ThemePreset, ui: &mut Ui<'_>) {
        self.theme_preset = preset;
        self.commit_theme(ui, true);
    }

    pub(in crate::ui) fn set_appearance_mode(&mut self, mode: AppearanceMode, ui: &mut Ui<'_>) {
        self.appearance_mode = mode;
        if mode == AppearanceMode::System {
            self.system_is_dark = ui.theme().is_dark();
        }
        self.commit_theme(ui, true);
    }

    fn apply_font_change(&mut self) {
        self.refresh_font_live_status();
        self.persist_prefs();
    }

    pub(in crate::ui) fn set_ui_font(&mut self, font: Option<String>) {
        self.ui_font = normalize_opt_font(font);
        self.apply_font_change();
    }

    pub(in crate::ui) fn set_mono_font(&mut self, font: Option<String>) {
        self.mono_font = normalize_opt_font(font);
        self.apply_font_change();
    }

    pub(in crate::ui) fn set_font_scheme(&mut self, scheme: fonts::FontScheme) {
        self.ui_font = scheme.ui_font().map(str::to_string);
        self.mono_font = scheme.mono_font().map(str::to_string);
        self.apply_font_change();
    }

    fn refresh_font_live_status(&mut self) {
        self.font_restart_notice = (!self.fonts_applied_live()).then(|| {
            format!(
                "已保存字体设置（{} · {}），当前字体为新下载或扩展字体，重启应用后全面生效",
                fonts::display_ui_font(self.ui_font.as_deref()),
                fonts::display_mono_font(self.mono_font.as_deref())
            )
        });
    }

    pub(in crate::ui) fn load_cached_fonts_once(&mut self, waker: cpui::Waker) {
        self.fonts_initialized = true;
        let seed = discover_seed_fonts();
        self.installed_fonts = seed.clone();
        self.startup_registered_fonts = seed;
        let (tx, rx) = mpsc::channel();
        self.font_probe_rx = Some(rx);
        let _ = std::thread::Builder::new()
            .name("zenpie-font-probe".into())
            .spawn(move || {
                let _ = tx.send(font_store::probe_curated_system_fonts());
                waker.wake();
            });
    }

    pub(in crate::ui) fn poll_font_probe(&mut self) -> bool {
        let Some(rx) = &self.font_probe_rx else {
            return false;
        };
        let set = match rx.try_recv() {
            Ok(set) => set,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.font_probe_rx = None;
                return false;
            }
        };
        self.font_probe_rx = None;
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
        true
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

    fn select_single_font(&mut self, font: Option<String>, is_mono: bool, ui: &Ui<'_>) {
        self.font_download_error = None;
        let Some(family) = normalize_opt_font(font) else {
            if is_mono {
                self.set_mono_font(None)
            } else {
                self.set_ui_font(None)
            }
            return;
        };
        if font_store::is_font_installed(&self.installed_fonts, &family) {
            if is_mono {
                self.set_mono_font(Some(family))
            } else {
                self.set_ui_font(Some(family))
            }
            return;
        }
        if let Some(spec) = font_store::find_downloadable(&family) {
            let target = if is_mono {
                PendingFontSelection::Mono(spec.family.to_string())
            } else {
                PendingFontSelection::Ui(spec.family.to_string())
            };
            self.download_and_apply_fonts(vec![spec], target, ui.waker());
        } else {
            self.font_download_error = Some(format!("当前系统未安装字体「{family}」"));
        }
    }

    pub(in crate::ui) fn select_ui_font(&mut self, font: Option<String>, ui: &Ui<'_>) {
        self.select_single_font(font, false, ui);
    }

    pub(in crate::ui) fn select_mono_font(&mut self, font: Option<String>, ui: &Ui<'_>) {
        self.select_single_font(font, true, ui);
    }

    pub(in crate::ui) fn select_font_scheme(&mut self, scheme: fonts::FontScheme, ui: &Ui<'_>) {
        self.font_download_error = None;
        match font_store::missing_downloadables_for_scheme(scheme, &self.installed_fonts) {
            Ok(missing) if missing.is_empty() => self.set_font_scheme(scheme),
            Ok(missing) => self.download_and_apply_fonts(
                missing,
                PendingFontSelection::Scheme(scheme),
                ui.waker(),
            ),
            Err(_) if self.installed_fonts.is_empty() => self.set_font_scheme(scheme),
            Err(unavail) => {
                self.font_download_error =
                    Some(format!("当前系统未安装所需字体：{}", unavail.join("、")))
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
            .map(|s| font_store::normalize_family(s.family))
            .collect();
        self.downloading_fonts.clear();
        self.downloading_fonts.extend(keys.iter().cloned());
        self.font_download_error = None;
        let (tx, rx) = mpsc::channel();
        self.font_download_rx = Some(rx);
        std::thread::spawn(move || {
            let result = specs
                .into_iter()
                .try_for_each(|spec| font_store::download_font_blocking(spec, &dir).map(|_| ()));
            let _ = tx.send(FontDownloadOutcome {
                keys,
                target,
                result,
            });
            waker.wake();
        });
    }

    pub(in crate::ui) fn poll_font_download(&mut self) -> bool {
        let Some(rx) = &self.font_download_rx else {
            return false;
        };
        let out = match rx.try_recv() {
            Ok(out) => out,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.font_download_rx = None;
                self.downloading_fonts.clear();
                return false;
            }
        };
        self.font_download_rx = None;
        for key in &out.keys {
            self.downloading_fonts.remove(key);
        }
        match out.result {
            Ok(()) => {
                self.installed_fonts.extend(out.keys);
                self.font_download_error = None;
                match out.target {
                    PendingFontSelection::Ui(fam) => self.set_ui_font(Some(fam)),
                    PendingFontSelection::Mono(fam) => self.set_mono_font(Some(fam)),
                    PendingFontSelection::Scheme(scheme) => self.set_font_scheme(scheme),
                }
                let msg = if self.fonts_applied_live() {
                    "字体已就绪并立即生效"
                } else {
                    "字体已下载并保存，重启应用后全面生效"
                };
                self.push_toast(msg, false);
            }
            Err(err) => self.font_download_error = Some(err),
        }
        true
    }

    pub(in crate::ui) fn set_text_scale(&mut self, scale: f32, ui: &mut Ui<'_>) {
        let clamped = clamp_text_scale(scale);
        if (self.text_scale - clamped).abs() >= 0.001 {
            self.text_scale = clamped;
            self.commit_theme(ui, false);
        }
    }

    pub(in crate::ui) fn step_zoom(&mut self, delta: i8, ui: &mut Ui<'_>) {
        self.set_text_scale(step_text_scale(self.text_scale, delta), ui);
    }

    pub(in crate::ui) fn toggle_hide_accounts(&mut self) {
        self.hide_accounts = !self.hide_accounts;
        self.persist_prefs();
    }

    pub(in crate::ui) fn set_reduce_motion(&mut self, reduced: bool, ui: &mut Ui<'_>) {
        self.reduce_motion = reduced;
        self.commit_theme(ui, false);
    }
}
