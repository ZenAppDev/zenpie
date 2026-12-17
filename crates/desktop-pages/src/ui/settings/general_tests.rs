use std::path::PathBuf;

use cpui::{Context, Offscreen, Theme};

use crate::cli_install::{CliInstallInfo, CliInstallStatus};
use crate::session::{Command, Update};
use crate::shell::{PageId, SettingsSection};
use crate::tokens::ThemeMode;
use crate::ui::ShellView;
use crate::ui::state::LiveMatrix;

fn render_general_with_cli_info(info: CliInstallInfo, busy: bool) {
    let (mut live, _rx) = LiveMatrix::new_for_test();
    live.cli_install_info = info;
    live.cli_install_busy = busy;

    let mut app = ShellView::new(
        PageId::Settings(SettingsSection::General),
        ThemeMode::Light,
        false,
    );
    app.reduce_motion = true;
    app.live = Some(live);

    let mut off = Offscreen::new(1280.0, 820.0, 1.0).expect("offscreen surface");
    let mut ctx = Context::new(Theme::light());
    ctx.frame(&mut off, &mut app);
    ctx.frame(&mut off, &mut app);
    let snap = off.snapshot();
    assert!(
        !snap.pixels.is_empty(),
        "rendered General settings page must produce pixels"
    );
}

#[core::prelude::v1::test]
fn settings_general_renders_cli_install_card_in_all_states() {
    let exe = Some(PathBuf::from(
        "/Applications/ZenPie.app/Contents/MacOS/zenpie",
    ));
    let link = Some(PathBuf::from("/usr/local/bin/zenpie"));

    render_general_with_cli_info(
        CliInstallInfo {
            status: CliInstallStatus::NotInstalled,
            executable_path: exe.clone(),
            install_path: link.clone(),
            existing_target: None,
            dir_in_path: true,
            can_uninstall: false,
            requires_elevation: false,
        },
        false,
    );

    render_general_with_cli_info(
        CliInstallInfo {
            status: CliInstallStatus::NotInstalled,
            executable_path: exe.clone(),
            install_path: Some(PathBuf::from("/usr/local/bin/zenpie")),
            existing_target: None,
            dir_in_path: true,
            can_uninstall: false,
            requires_elevation: true,
        },
        true,
    );

    render_general_with_cli_info(
        CliInstallInfo {
            status: CliInstallStatus::Installed,
            executable_path: exe.clone(),
            install_path: link.clone(),
            existing_target: exe.clone(),
            dir_in_path: false,
            can_uninstall: true,
            requires_elevation: false,
        },
        false,
    );

    render_general_with_cli_info(
        CliInstallInfo {
            status: CliInstallStatus::NeedsUpdate,
            executable_path: exe.clone(),
            install_path: link.clone(),
            existing_target: Some(PathBuf::from("/old/ZenPie.app/Contents/MacOS/zenpie")),
            dir_in_path: true,
            can_uninstall: true,
            requires_elevation: false,
        },
        false,
    );

    render_general_with_cli_info(
        CliInstallInfo {
            status: CliInstallStatus::Conflict,
            executable_path: exe,
            install_path: link,
            existing_target: None,
            dir_in_path: true,
            can_uninstall: false,
            requires_elevation: false,
        },
        false,
    );
}

#[core::prelude::v1::test]
fn entering_general_settings_refreshes_cli_install_and_applies_updates() {
    let (live, mut rx) = LiveMatrix::new_for_test();
    let mut app = ShellView::new(PageId::Overview, ThemeMode::Light, false);
    app.live = Some(live);

    app.goto(PageId::Settings(SettingsSection::General));
    let mut saw_refresh = false;
    while let Ok(cmd) = rx.try_recv() {
        if matches!(cmd, Command::RefreshCliInstall) {
            saw_refresh = true;
        }
    }
    assert!(
        saw_refresh,
        "entering Settings -> General must request Command::RefreshCliInstall"
    );

    app.apply_session_update(Update::CliInstallBusy(true));
    assert!(app.live.as_ref().expect("live").cli_install_busy);

    let updated = CliInstallInfo {
        status: CliInstallStatus::Installed,
        executable_path: Some(PathBuf::from(
            "/Applications/ZenPie.app/Contents/MacOS/zenpie",
        )),
        install_path: Some(PathBuf::from("/usr/local/bin/zenpie")),
        existing_target: Some(PathBuf::from(
            "/Applications/ZenPie.app/Contents/MacOS/zenpie",
        )),
        dir_in_path: true,
        can_uninstall: true,
        requires_elevation: false,
    };
    app.apply_session_update(Update::CliInstallInfo(updated.clone()));
    app.apply_session_update(Update::CliInstallBusy(false));

    let live_ref = app.live.as_ref().expect("live");
    assert!(!live_ref.cli_install_busy);
    assert_eq!(live_ref.cli_install_info, updated);
}
