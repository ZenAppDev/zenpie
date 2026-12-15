use std::time::Duration;

use zenpie_desktop::tokens::ThemeMode;
use zenpie_desktop::win_install::WindowCommand;

use super::GuiArgs;
use super::single_instance::{
    acquire_desktop_instance, is_ipc_ping, parse_ipc_window_command, process_memory,
};

#[test]
fn parses_gui_options_and_rejects_invalid_values() {
    let parsed = GuiArgs::from_cli(
        None,
        Some("dark"),
        true,
        Some("1240x800"),
        Some(500),
        true,
        true,
    )
    .expect("valid gui args");
    assert_eq!(
        parsed,
        GuiArgs {
            page: None,
            theme: Some(ThemeMode::Dark),
            drawer: true,
            size: Some((1240.0, 800.0)),
            exit_after: Some(Duration::from_millis(500)),
            demo: true,
            minimized: true,
        }
    );
    assert!(GuiArgs::from_cli(None, Some("neon"), false, None, None, false, false).is_err());
    assert!(GuiArgs::from_cli(None, None, false, Some("bad"), None, false, false).is_err());
}

#[test]
fn process_memory_hooks_collect_and_trim_safely() {
    process_memory::register_hooks();
    // Allocate and drop a sizable temporary buffer so mimalloc actually has pages to collect.
    let mut buf = vec![0xA5u8; 4 * 1024 * 1024];
    std::hint::black_box(buf.as_mut_ptr());
    drop(buf);
    zenpie_desktop::tray_memory::collect_allocator_memory();
    zenpie_desktop::tray_memory::reclaim_tray_idle_memory();
}

#[test]
fn parses_single_instance_ipc_window_commands() {
    assert_eq!(
        parse_ipc_window_command(br#"{"cmd":"focus"}"#),
        WindowCommand::Focus
    );
    assert_eq!(
        parse_ipc_window_command(br#"{"cmd":"show"}"#),
        WindowCommand::Show
    );
    assert_eq!(
        parse_ipc_window_command(br#"{"cmd":"hide"}"#),
        WindowCommand::Hide
    );
    assert_eq!(
        parse_ipc_window_command(br#"{"cmd":"toggle"}"#),
        WindowCommand::ToggleVisible
    );
    assert_eq!(parse_ipc_window_command(b"invalid"), WindowCommand::Focus);
}

#[cfg(target_os = "macos")]
#[test]
fn macos_login_item_hooks_are_safe_outside_app_bundle() {
    assert!(!super::macos_login_item::launched_as_login_item());
    assert_eq!(
        super::macos_login_item::status_for_test(),
        zenpie_desktop::autostart::MacOsLoginItemStatus::Unavailable
    );
    assert!(matches!(
        super::macos_login_item::register_for_test(),
        zenpie_desktop::autostart::MacOsLoginItemRegisterResult::FallbackToLaunchAgent(_)
    ));
}

#[test]
fn single_instance_release_frees_ipc_endpoint_before_drop() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let first = acquire_desktop_instance(tmp.path())
        .expect("bind first single-instance server")
        .expect("first instance must acquire lock");
    let release = first.release_handle();
    release.release();

    // Wait briefly for the background IPC thread to drop the bound server/pipe.
    let mut second = None;
    for _ in 0..40 {
        if let Ok(Some(guard)) = acquire_desktop_instance(tmp.path()) {
            second = Some(guard);
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(
        second.is_some(),
        "releasing single-instance handle must free endpoint for immediate relaunch"
    );
    drop(second);
    drop(first);
}

#[test]
fn single_instance_ping_replies_pong_without_focusing_and_detects_gui_liveness() {
    assert!(is_ipc_ping(br#"{"cmd":"ping"}"#));
    assert!(!is_ipc_ping(br#"{"cmd":"focus"}"#));
    assert!(!is_ipc_ping(b"invalid"));

    let tmp = tempfile::tempdir().expect("tempdir");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    assert!(
        !rt.block_on(crate::cli::serve_ota::is_desktop_gui_running(tmp.path())),
        "must report false when no GUI single-instance server is bound"
    );

    let guard = acquire_desktop_instance(tmp.path())
        .expect("bind single-instance")
        .expect("acquire");
    let ep = zenpie_x::ipc::Endpoint::for_named(tmp.path(), "zenpie-gui");
    let reply = rt
        .block_on(zenpie_x::ipc::call_with_timeout(
            &ep,
            br#"{"cmd":"ping"}"#,
            Duration::from_secs(2),
        ))
        .expect("ping call");
    assert_eq!(reply, br#"{"ok":"pong"}"#);
    assert!(
        rt.block_on(crate::cli::serve_ota::is_desktop_gui_running(tmp.path())),
        "headless serve must detect active GUI via non-activating ping"
    );

    guard.release_handle().release();
    drop(guard);
    assert!(
        !rt.block_on(crate::cli::serve_ota::is_desktop_gui_running(tmp.path())),
        "must report false once GUI releases single-instance endpoint"
    );
}

#[cfg(windows)]
#[test]
fn creates_and_roundtrips_windows_lnk_shortcut_in_temp_dir() {
    use zenpie_desktop::win_install::{
        GUI_ARG, SHORTCUT_DESCRIPTION, SHORTCUT_NAME, ensure_windows_shortcuts_with,
        normalize_windows_path,
    };

    let tmp = tempfile::tempdir().expect("tempdir");
    let bin_dir = tmp.path().join(".zenpie").join("bin");
    let target_exe = bin_dir.join("zenpie.exe");
    let desktop_dir = tmp.path().join("Desktop");
    let programs_dir = tmp.path().join("Programs");
    std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
    std::fs::write(&target_exe, b"MZfake").expect("write fake exe");

    let report = ensure_windows_shortcuts_with(
        &target_exe,
        Some(&desktop_dir),
        Some(&programs_dir),
        super::win_shell::create_shortcut,
    )
    .expect("create real Windows COM shortcuts");

    let desktop_lnk = report.desktop_shortcut.expect("desktop shortcut");
    let start_lnk = report.start_menu_shortcut.expect("start menu shortcut");
    assert_eq!(desktop_lnk, desktop_dir.join(SHORTCUT_NAME));
    assert_eq!(start_lnk, programs_dir.join(SHORTCUT_NAME));

    const LNK_HEADER_PREFIX: [u8; 20] = [
        0x4C, 0x00, 0x00, 0x00, 0x01, 0x14, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x46,
    ];
    for lnk in [&desktop_lnk, &start_lnk] {
        let bytes = std::fs::read(lnk).expect("read .lnk bytes");
        assert!(
            bytes.starts_with(&LNK_HEADER_PREFIX),
            "{} must start with valid MS-SHLLINK magic header",
            lnk.display()
        );
        let loaded = super::win_shell::read_shortcut(lnk).expect("read back .lnk via COM");
        assert_eq!(
            normalize_windows_path(&loaded.target_path),
            normalize_windows_path(&target_exe)
        );
        assert_eq!(
            normalize_windows_path(&loaded.working_dir),
            normalize_windows_path(&bin_dir)
        );
        assert_eq!(
            normalize_windows_path(&loaded.icon_path),
            normalize_windows_path(&target_exe)
        );
        assert_eq!(loaded.icon_index, 0);
        assert_eq!(loaded.description, SHORTCUT_DESCRIPTION);
        assert_eq!(loaded.arguments, GUI_ARG);
    }
}
