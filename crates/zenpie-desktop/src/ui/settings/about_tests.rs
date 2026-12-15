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

#[core::prelude::v1::test]
fn topbar_ready_pill_clicks_send_restart_command_and_has_no_hover_tooltip() {
    use std::time::Duration;

    use crate::session::{Command, Update};

    let _guard = crate::updater::OTA_APPLY_TEST_GUARD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let mut shell = ShellView::new(PageId::Overview, ThemeMode::Light, false)
        .with_preview_live()
        .with_preview_appearance(
            ThemePreset::GraphiteLight,
            AppearanceMode::Light,
            AccentPreset::Graphite,
            true,
        );
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel::<Command>();
    let (upd_tx, upd_rx) = tokio::sync::mpsc::unbounded_channel::<Update>();
    shell.updates_rx = Some(upd_rx);
    if let Some(live) = shell.live.as_mut() {
        live.tx = cmd_tx;
    }

    let ready_snap = OtaSnapshot {
        state: UpdateState::Ready(PreparedUpdate {
            version: "0.0.10".into(),
            manifest_path: std::path::PathBuf::from("manifest.json"),
            manifest: PendingManifest {
                version: "0.0.10".into(),
                family: AssetFamily::Zenpie,
                entries: Vec::new(),
                relaunch_target: None,
                relaunch_args: vec!["--gui".into()],
                release_notes: Some("### Fixed\n- 修复重启更新按钮".into()),
                notes_url: None,
            },
        }),
        prefs: UpdatePreferences::default(),
        auto_disabled: false,
        topbar_hint: Some("重启以更新".into()),
    };
    upd_tx.send(Update::Ota(ready_snap)).expect("send ota");

    let palette = Palette::for_preset(ThemePreset::GraphiteLight, AccentPreset::Graphite);
    let mut target = Offscreen::new(1240.0, 800.0, 1.0).expect("offscreen");
    let mut ctx = Context::new(palette_to_cpui_theme(&palette, false));
    ctx.frame(&mut target, &mut shell);
    ctx.frame(&mut target, &mut shell);

    let rect = shell.ota_pill_rect.expect("top-right OTA pill rect");
    assert!(rect.w > 0.0 && rect.h > 0.0, "empty pill rect: {rect:?}");
    let cx = rect.x + rect.w * 0.5;
    let cy = rect.y + rect.h * 0.5;

    // 1. Hovering past CPUI's tooltip delay must NOT render any tooltip bubble for the OTA pill.
    ctx.input.pointer = Some((cx, cy));
    ctx.frame(&mut target, &mut shell);
    std::thread::sleep(Duration::from_millis(140));
    ctx.input.pointer = Some((cx, cy));
    ctx.frame(&mut target, &mut shell);
    let has_tooltip = ctx
        .accessibility()
        .nodes
        .iter()
        .any(|(_, n)| n.role() == cpui::accesskit::Role::Tooltip);
    assert!(
        !has_tooltip,
        "top-right OTA pill must not show a duplicate hover tooltip"
    );

    // 2. Clicking the top-right "重启以更新" pill must dispatch Command::OtaRestartAndApply directly.
    ctx.input.pointer = Some((cx, cy));
    ctx.input.pressed = true;
    ctx.input.down = true;
    ctx.frame(&mut target, &mut shell);
    ctx.input.pointer = Some((cx, cy));
    ctx.input.pressed = false;
    ctx.input.down = false;
    ctx.input.released = true;
    ctx.frame(&mut target, &mut shell);
    ctx.input.released = false;
    ctx.frame(&mut target, &mut shell);

    let mut commands = Vec::new();
    while let Ok(cmd) = cmd_rx.try_recv() {
        commands.push(cmd);
    }
    assert!(
        commands
            .iter()
            .any(|c| matches!(c, Command::OtaRestartAndApply)),
        "clicking top-right 重启以更新 pill must send Command::OtaRestartAndApply, got: {commands:?}"
    );
    assert_eq!(
        shell.current_page(),
        PageId::Overview,
        "clicking Ready pill must restart directly instead of only navigating to About"
    );

    // 3. Clicking again while restarting must not send duplicate restart commands.
    ctx.input.pointer = Some((cx, cy));
    ctx.input.pressed = true;
    ctx.input.down = true;
    ctx.frame(&mut target, &mut shell);
    ctx.input.pointer = Some((cx, cy));
    ctx.input.pressed = false;
    ctx.input.down = false;
    ctx.input.released = true;
    ctx.frame(&mut target, &mut shell);
    ctx.input.released = false;
    let mut dup_commands = Vec::new();
    while let Ok(cmd) = cmd_rx.try_recv() {
        dup_commands.push(cmd);
    }
    assert!(
        !dup_commands
            .iter()
            .any(|c| matches!(c, Command::OtaRestartAndApply)),
        "duplicate clicks while restarting must be ignored, got: {dup_commands:?}"
    );

    // 4. Receiving an Error resets the restarting guard so the user can retry.
    upd_tx
        .send(Update::Error("安装目录不可写".into()))
        .expect("send error");
    ctx.frame(&mut target, &mut shell);
    let retry_rect = shell.ota_pill_rect.expect("retry OTA pill rect");
    let rx_cx = retry_rect.x + retry_rect.w * 0.5;
    let rx_cy = retry_rect.y + retry_rect.h * 0.5;
    ctx.input.pointer = Some((rx_cx, rx_cy));
    ctx.input.pressed = true;
    ctx.input.down = true;
    ctx.frame(&mut target, &mut shell);
    ctx.input.pointer = Some((rx_cx, rx_cy));
    ctx.input.pressed = false;
    ctx.input.down = false;
    ctx.input.released = true;
    ctx.frame(&mut target, &mut shell);
    let mut retry_commands = Vec::new();
    while let Ok(cmd) = cmd_rx.try_recv() {
        retry_commands.push(cmd);
    }
    assert!(
        retry_commands
            .iter()
            .any(|c| matches!(c, Command::OtaRestartAndApply)),
        "after an OTA error, clicking the pill again must retry Command::OtaRestartAndApply, got: {retry_commands:?}"
    );
}

#[core::prelude::v1::test]
fn topbar_available_pill_clicks_navigate_to_about_without_restarting() {
    use zenpie_x::ota::ReleaseOffer;

    use crate::session::{Command, Update};

    let _guard = crate::updater::OTA_APPLY_TEST_GUARD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let mut shell = ShellView::new(PageId::Overview, ThemeMode::Light, false)
        .with_preview_live()
        .with_preview_appearance(
            ThemePreset::GraphiteLight,
            AppearanceMode::Light,
            AccentPreset::Graphite,
            true,
        );
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel::<Command>();
    let (upd_tx, upd_rx) = tokio::sync::mpsc::unbounded_channel::<Update>();
    shell.updates_rx = Some(upd_rx);
    if let Some(live) = shell.live.as_mut() {
        live.tx = cmd_tx;
    }

    let offer = ReleaseOffer {
        version: "0.0.10".into(),
        tag: "v0.0.10".into(),
        asset_name: "zenpie.zip".into(),
        download_url: "https://github.com/ZenAppDev/zenpie/releases/download/v0.0.10/zenpie.zip"
            .into(),
        checksum_url:
            "https://github.com/ZenAppDev/zenpie/releases/download/v0.0.10/zenpie.zip.sha256".into(),
        notes_url: None,
        release_notes: None,
        is_zip: true,
        is_prerelease: false,
    };
    upd_tx
        .send(Update::Ota(OtaSnapshot {
            state: UpdateState::Available(offer),
            prefs: UpdatePreferences::default(),
            auto_disabled: false,
            topbar_hint: Some("更新可用 v0.0.10".into()),
        }))
        .expect("send ota");

    let palette = Palette::for_preset(ThemePreset::GraphiteLight, AccentPreset::Graphite);
    let mut target = Offscreen::new(1240.0, 800.0, 1.0).expect("offscreen");
    let mut ctx = Context::new(palette_to_cpui_theme(&palette, false));
    ctx.frame(&mut target, &mut shell);
    ctx.frame(&mut target, &mut shell);

    let rect = shell.ota_pill_rect.expect("available pill rect");
    let cx = rect.x + rect.w * 0.5;
    let cy = rect.y + rect.h * 0.5;
    ctx.input.pointer = Some((cx, cy));
    ctx.input.pressed = true;
    ctx.input.down = true;
    ctx.frame(&mut target, &mut shell);
    ctx.input.pointer = Some((cx, cy));
    ctx.input.pressed = false;
    ctx.input.down = false;
    ctx.input.released = true;
    ctx.frame(&mut target, &mut shell);

    assert_eq!(
        shell.current_page(),
        PageId::Settings(SettingsSection::About)
    );
    while let Ok(cmd) = cmd_rx.try_recv() {
        assert!(
            !matches!(cmd, Command::OtaRestartAndApply),
            "Available pill must not dispatch OtaRestartAndApply"
        );
    }
}
