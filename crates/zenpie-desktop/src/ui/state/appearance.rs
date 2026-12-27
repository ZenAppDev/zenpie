use cpui::Ui;

use crate::ui::ShellView;
use crate::ui::theme_sync::{apply_theme_to_ui, apply_window_backdrop};
use desktop_model::prefs::DesktopPrefs;
use desktop_model::tokens::{
    AppearanceMode, DEFAULT_TEXT_SCALE, Palette, ThemeMode, ThemePreset, clamp_text_scale,
    step_text_scale,
};

impl ShellView {
    pub fn with_initial_prefs(mut self, prefs: &DesktopPrefs, explicit_theme: bool) -> Self {
        self.text_scale = clamp_text_scale(prefs.text_scale);
        self.reduce_motion = prefs.reduce_motion;
        self.hide_accounts = prefs.hide_accounts;
        self.sidebar_collapsed = prefs.sidebar_collapsed;
        if !explicit_theme {
            self.theme_preset = prefs.theme_preset;
            self.appearance_mode = prefs.appearance_mode;
            self.system_is_dark = prefs.appearance_mode.resolve_dark(false);
        }
        self.refresh_palette();
        self.theme_sync_needed = true;
        self
    }

    pub(in crate::ui) fn is_appearance_customized(&self) -> bool {
        self.theme_preset != ThemePreset::default()
            || self.appearance_mode != AppearanceMode::default()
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
        self.text_scale = DEFAULT_TEXT_SCALE;
        self.reduce_motion = false;
        self.hide_accounts = false;
        self.commit_theme(ui, true);
        self.push_toast("已恢复默认外观与配色", false);
    }

    pub(in crate::ui) fn hydrate_prefs(&mut self, prefs: &DesktopPrefs) {
        self.theme_preset = prefs.theme_preset;
        self.appearance_mode = prefs.appearance_mode;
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
