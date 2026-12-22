use std::time::Duration;

use zenpie_desktop::tokens::ThemeMode;

use super::GuiArgs;
use super::single_instance::{
    GuiCommand, GuiIpcRequest, TrayCommand, acquire_gui_instance, acquire_tray_instance,
    handle_gui_ipc, is_ipc_ping,
};

#[test]
fn parses_gui_options_and_rejects_invalid_values() {
    use clap::Parser;
    let cli = crate::Cli::try_parse_from([
        "zenpie",
        "--gui",
        "--page",
        "overview",
        "--theme",
        "dark",
        "--drawer",
        "--size",
        "1240x800",
        "--exit-after-ms",
        "500",
        "--demo",
        "--agent",
        "agent-1",
    ])
    .expect("parse gui cli");
    let parsed = GuiArgs::from_cli(&cli).expect("valid gui args");
    assert_eq!(parsed.page, Some(zenpie_desktop::shell::PageId::Overview));
    assert_eq!(parsed.theme, Some(ThemeMode::Dark));
    assert!(parsed.drawer);
    assert_eq!(parsed.size, Some((1240.0, 800.0)));
    assert_eq!(parsed.exit_after, Some(Duration::from_millis(500)));
    assert!(parsed.demo);
    assert_eq!(parsed.agent.as_deref(), Some("agent-1"));
    assert_eq!(parsed.trace, None);
    let bad_theme = crate::Cli::try_parse_from(["zenpie", "--gui", "--theme", "neon"])
        .expect("clap accepts string theme");
    assert!(GuiArgs::from_cli(&bad_theme).is_err());
    let bad_size = crate::Cli::try_parse_from(["zenpie", "--gui", "--size", "bad"])
        .expect("clap accepts string size");
    assert!(GuiArgs::from_cli(&bad_size).is_err());
}

#[test]
fn process_memory_hooks_collect_and_trim_safely() {
    super::register_memory_hooks();
    let mut buf = vec![0xA5u8; 4 * 1024 * 1024];
    std::hint::black_box(buf.as_mut_ptr());
    drop(buf);
    zenpie_desktop::tray_memory::collect_allocator_memory();
    zenpie_desktop::tray_memory::reclaim_tray_idle_memory();
}

#[test]
fn gui_ipc_open_and_quit_dispatch_expected_commands() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    assert_eq!(
        handle_gui_ipc(br#"{"cmd":"focus"}"#, &tx),
        br#"{"ok":"focused"}"#
    );
    assert_eq!(rx.try_recv().expect("focus cmd"), GuiCommand::Focus);

    let open = GuiIpcRequest::open(Some("agents".into()), Some("claude".into()), None);
    let _ = handle_gui_ipc(&open.to_json(), &tx);
    assert_eq!(
        rx.try_recv().expect("open cmd"),
        GuiCommand::Open {
            page: Some(zenpie_desktop::shell::PageId::Agents),
            agent: Some("claude".into()),
            trace: None,
        }
    );

    let _ = handle_gui_ipc(&GuiIpcRequest::quit().to_json(), &tx);
    assert_eq!(rx.try_recv().expect("quit cmd"), GuiCommand::Quit);
}

#[test]
fn single_instance_release_frees_ipc_endpoint_before_drop() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let waker_slot = std::sync::Arc::new(std::sync::RwLock::new(None));
    let first = acquire_gui_instance(tmp.path(), &tx, &GuiIpcRequest::focus(), &waker_slot)
        .expect("bind first single-instance server")
        .expect("first instance must acquire lock");
    let release = first.release_handle();
    release.release();

    let mut second = None;
    for _ in 0..40 {
        if let Ok(Some(guard)) =
            acquire_gui_instance(tmp.path(), &tx, &GuiIpcRequest::focus(), &waker_slot)
        {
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
fn single_instance_ping_detects_gui_and_tray_liveness() {
    assert!(is_ipc_ping(br#"{"cmd":"ping"}"#));
    assert!(!is_ipc_ping(br#"{"cmd":"focus"}"#));
    assert!(!is_ipc_ping(b"invalid"));

    let tmp = tempfile::tempdir().expect("tempdir");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    assert!(!rt.block_on(crate::cli::serve_ota::is_desktop_running(tmp.path())));

    let waker_slot = std::sync::Arc::new(std::sync::RwLock::new(None));
    let (tray_tx, _tray_rx) = tokio::sync::mpsc::unbounded_channel();
    let tray_guard = acquire_tray_instance(tmp.path(), &tray_tx, &waker_slot)
        .expect("bind tray instance")
        .expect("acquire tray");
    assert!(
        rt.block_on(crate::cli::serve_ota::is_desktop_running(tmp.path())),
        "tray ping must suppress duplicate headless idle OTA"
    );
    drop(tray_guard);
    assert!(!rt.block_on(crate::cli::serve_ota::is_desktop_running(tmp.path())));

    let (gui_tx, _gui_rx) = tokio::sync::mpsc::unbounded_channel();
    let guard = acquire_gui_instance(tmp.path(), &gui_tx, &GuiIpcRequest::focus(), &waker_slot)
        .expect("bind gui instance")
        .expect("acquire gui");
    let ep = zenpie_x::ipc::Endpoint::for_named(tmp.path(), "zenpie-gui");
    let reply = rt
        .block_on(zenpie_x::ipc::call_with_timeout(
            &ep,
            br#"{"cmd":"ping"}"#,
            Duration::from_secs(2),
        ))
        .expect("ping call");
    assert_eq!(reply, br#"{"ok":"pong"}"#);
    assert!(rt.block_on(crate::cli::serve_ota::is_desktop_running(tmp.path())));

    guard.release_handle().release();
    drop(guard);
    assert!(!rt.block_on(crate::cli::serve_ota::is_desktop_running(tmp.path())));
}

#[test]
fn tray_ipc_quit_command_is_routed() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<TrayCommand>();
    assert_eq!(
        super::single_instance::handle_tray_ipc(br#"{"cmd":"quit"}"#, &tx),
        br#"{"ok":"quitting"}"#
    );
    assert_eq!(rx.try_recv().expect("tray quit"), TrayCommand::Quit);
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
