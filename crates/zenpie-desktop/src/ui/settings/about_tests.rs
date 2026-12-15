//! Offscreen CPUI visual & accessibility tests for `SettingsSection::About` (`关于` + idle auto-update toggle).

use cpui::{Context, Offscreen};
use zenpie_x::ota::{AssetFamily, PendingManifest, PreparedUpdate, UpdateState};

use crate::session::OtaSnapshot;
use crate::shell::{PageId, SettingsSection};
use crate::tokens::{AccentPreset, AppearanceMode, Palette, ThemeMode, ThemePreset};
use crate::ui::{ShellView, build_font_set, palette_to_cpui_theme};
use crate::updater::UpdatePreferences;

fn write_offscreen_png(dir: &str, filename: &str, snap: &cpui::Snapshot) {
    let mut rgba = Vec::with_capacity(snap.pixels.len() * 4);
    for &px in &snap.pixels {
        rgba.extend_from_slice(&[(px >> 16) as u8, (px >> 8) as u8, px as u8, 0xFF]);
    }
    if let Some(bmp) = cpui::Bitmap::from_rgba(snap.width, snap.height, rgba)
        && let Some(img) = cpui::ClipboardImage::from_bitmap(&bmp)
    {
        let _ = std::fs::write(std::path::Path::new(dir).join(filename), img.into_png());
    }
}

fn seed_about_shell(mode: ThemeMode, preset: ThemePreset, appearance: AppearanceMode) -> ShellView {
    let mut shell = ShellView::new(PageId::Settings(SettingsSection::About), mode, false)
        .with_preview_live()
        .with_preview_appearance(preset, appearance, AccentPreset::Graphite, true);

    if let Some(live) = shell.live.as_mut() {
        live.ota = Some(OtaSnapshot {
            state: UpdateState::Ready(PreparedUpdate {
                version: "0.0.10".into(),
                manifest_path: std::path::PathBuf::from("manifest.json"),
                manifest: PendingManifest {
                    version: "0.0.10".into(),
                    family: AssetFamily::Zenpie,
                    entries: Vec::new(),
                    relaunch_target: None,
                    relaunch_args: vec!["--gui".into()],
                    release_notes: Some(
                        "### Added\n- 新增网关空闲自动重启更新机制（连续空闲 60 秒自动静默应用）\n### Fixed\n- 修复用量页 KPI 卡片换行异常"
                            .into(),
                    ),
                    notes_url: Some("https://github.com/ZenAppDev/zenpie/releases/tag/v0.0.10".into()),
                },
            }),
            prefs: UpdatePreferences {
                auto_check: true,
                auto_download: false,
                auto_apply_when_idle: true,
                auto_update_plugins: false,
                ..UpdatePreferences::default()
            },
            auto_disabled: false,
            topbar_hint: Some("重启以更新".into()),
        });
    }
    shell
}

#[core::prelude::v1::test]
fn about_page_renders_idle_auto_update_toggle_and_ready_hint() {
    let fonts = build_font_set(None, None);
    let maybe_out_dir = std::env::var("ZENPIE_ABOUT_VISUAL_OUT_DIR").ok();

    for (mode, preset, appearance, is_dark, shot_name) in [
        (
            ThemeMode::Dark,
            ThemePreset::GraphiteDark,
            AppearanceMode::Dark,
            true,
            "about-idle-ota-dark.png",
        ),
        (
            ThemeMode::Light,
            ThemePreset::GraphiteLight,
            AppearanceMode::Light,
            false,
            "about-idle-ota-light.png",
        ),
    ] {
        let mut shell = seed_about_shell(mode, preset, appearance);
        let palette = Palette::for_preset(preset, AccentPreset::Graphite);
        let mut target = Offscreen::with_fonts(1440.0, 960.0, 1.0, &fonts).expect("offscreen");
        let mut ctx = Context::new(palette_to_cpui_theme(&palette, is_dark));
        ctx.set_locale(cpui::Locale::zh_cn());
        ctx.frame(&mut target, &mut shell);
        ctx.frame(&mut target, &mut shell);

        let all_texts: Vec<String> = ctx
            .accessibility()
            .nodes
            .iter()
            .filter_map(|(_, n)| n.label().or_else(|| n.value()).map(str::to_string))
            .collect();
        assert!(
            all_texts.iter().any(|t| t == "网关空闲时自动重启更新"),
            "About page must render idle auto-update toggle tile"
        );
        assert!(
            all_texts
                .iter()
                .any(|t| t.contains("将在网关空闲后自动重启更新")),
            "Ready state must show automatic idle restart status copy"
        );
        assert!(
            !shell.is_ui_busy(),
            "idle About page with no open modal/draft must report ui_busy == false"
        );

        if let Some(dir) = &maybe_out_dir {
            write_offscreen_png(dir, shot_name, target.snapshot());
        }
    }
}
