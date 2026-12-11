use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use zenpie_x::dirs::Dirs;

use super::*;

fn base_ctx() -> InstallContext {
    InstallContext {
        is_windows: true,
        is_debug_build: false,
        demo_mode: false,
        has_exit_after: false,
        no_install_env: false,
        relaunched_env: false,
        current_exe: PathBuf::from(r"C:\Users\Alice\Downloads\zenpie.exe"),
        canonical_bin_dir: PathBuf::from(r"C:\Users\Alice\.zenpie\bin"),
    }
}

#[test]
fn decision_installs_for_windows_release_outside_bin_dir() {
    assert_eq!(decide_self_install(&base_ctx()), InstallDecision::Install);
}

#[test]
fn decision_honors_every_skip_condition() {
    let mut c = base_ctx();
    c.is_windows = false;
    assert_eq!(
        decide_self_install(&c),
        InstallDecision::Skip(SkipReason::NotWindows)
    );

    let mut c = base_ctx();
    c.is_debug_build = true;
    assert_eq!(
        decide_self_install(&c),
        InstallDecision::Skip(SkipReason::DebugBuild)
    );

    let mut c = base_ctx();
    c.demo_mode = true;
    assert_eq!(
        decide_self_install(&c),
        InstallDecision::Skip(SkipReason::DemoMode)
    );

    let mut c = base_ctx();
    c.has_exit_after = true;
    assert_eq!(
        decide_self_install(&c),
        InstallDecision::Skip(SkipReason::ExitAfterSmoke)
    );

    let mut c = base_ctx();
    c.no_install_env = true;
    assert_eq!(
        decide_self_install(&c),
        InstallDecision::Skip(SkipReason::DisabledByEnv)
    );

    let mut c = base_ctx();
    c.relaunched_env = true;
    assert_eq!(
        decide_self_install(&c),
        InstallDecision::Skip(SkipReason::AlreadyRelaunched)
    );

    let mut c = base_ctx();
    c.current_exe = PathBuf::from(r"c:/users/ALICE/.zenpie/BIN/zenpie.exe");
    assert_eq!(
        decide_self_install(&c),
        InstallDecision::Skip(SkipReason::AlreadyInstalled)
    );
}

#[test]
fn normalizes_windows_paths_case_insensitively_and_strips_verbatim_prefixes() {
    assert_eq!(
        normalize_windows_path(Path::new(r"\\?\C:\Users\Alice\.zenpie\bin\")),
        r"c:\users\alice\.zenpie\bin"
    );
    assert_eq!(
        normalize_windows_path(Path::new(r"c:/Users/ALICE/.zenpie/foo/../bin/")),
        r"c:\users\alice\.zenpie\bin"
    );
    assert_eq!(
        normalize_windows_path(Path::new(r"\\?\UNC\Server\Share\ZenPie\bin")),
        r"\\server\share\zenpie\bin"
    );
    assert_eq!(normalize_windows_path(Path::new(r"C:\")), r"c:\");

    let bin = Path::new(r"C:\Users\Alice\.zenpie\bin");
    assert!(is_exe_in_bin_dir(
        Path::new(r"\\?\c:\users\ALICE\.zenpie\bin\zenpie.exe"),
        bin
    ));
    assert!(is_exe_in_bin_dir(
        Path::new(r"C:/Users/Alice/.zenpie/bin/zenpie.exe"),
        bin
    ));
    // Prefix boundary: `bin-old` must NOT match `bin`.
    assert!(!is_exe_in_bin_dir(
        Path::new(r"C:\Users\Alice\.zenpie\bin-old\zenpie.exe"),
        bin
    ));
    assert!(!is_exe_in_bin_dir(
        Path::new(r"C:\Users\Alice\Downloads\zenpie.exe"),
        bin
    ));
}

#[test]
fn truthy_env_parsing() {
    for truthy in ["1", "true", "TRUE", " yes ", "On"] {
        assert!(
            is_truthy_env_value(Some(truthy)),
            "{truthy} should be truthy"
        );
    }
    for falsy in ["", "0", "false", "no", "off"] {
        assert!(!is_truthy_env_value(Some(falsy)), "{falsy} should be falsy");
    }
    assert!(!is_truthy_env_value(None));
}

#[test]
fn installs_unified_binary_atomically_and_skips_identical_sha256() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let download_dir = tmp.path().join("downloads");
    let bin_dir = tmp.path().join("home").join("bin");
    fs::create_dir_all(&download_dir).expect("mkdir downloads");

    let src = download_dir.join(WINDOWS_EXE);
    fs::write(&src, b"zenpie-binary-v1").expect("write zenpie");

    let r1 = install_binary_into(&src, &bin_dir).expect("first install");
    assert_eq!(r1.outcome, CopyOutcome::Copied);
    assert_eq!(
        fs::read(bin_dir.join(WINDOWS_EXE)).expect("read installed"),
        b"zenpie-binary-v1"
    );

    let r2 = install_binary_into(&src, &bin_dir).expect("second install");
    assert_eq!(r2.outcome, CopyOutcome::Unchanged);

    fs::write(&src, b"zenpie-binary-v2-updated").expect("write v2");
    let r3 = install_binary_into(&src, &bin_dir).expect("third install");
    assert_eq!(r3.outcome, CopyOutcome::Copied);
    assert_eq!(
        fs::read(bin_dir.join(WINDOWS_EXE)).expect("read v2"),
        b"zenpie-binary-v2-updated"
    );

    let leftovers: Vec<_> = fs::read_dir(&bin_dir)
        .expect("read_dir")
        .filter_map(Result::ok)
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with(".zenpie-install-")
        })
        .collect();
    assert!(leftovers.is_empty());
}

#[test]
fn cleans_up_stale_install_artifacts_only() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let bin = tmp.path();
    let keep = bin.join(WINDOWS_EXE);
    let stale_tmp = bin.join(".zenpie-install-123-0.tmp");
    let stale_prev = bin.join("zenpie.exe.zenpie-previous.123-0");
    fs::write(&keep, b"ok").expect("keep");
    fs::write(&stale_tmp, b"tmp").expect("tmp");
    fs::write(&stale_prev, b"prev").expect("prev");

    cleanup_stale_install_artifacts(bin);
    assert!(keep.is_file());
    assert!(!stale_tmp.exists());
    assert!(!stale_prev.exists());
}

#[test]
fn builds_shortcut_specs_and_reports_install_info() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dirs = Dirs::under(&tmp.path().join(".zenpie"));
    let desktop_dir = tmp.path().join("Desktop");
    let programs_dir = tmp.path().join("StartMenuPrograms");
    let bin_dir = canonical_bin_dir(&dirs);
    let target_exe = canonical_exe(&dirs);
    fs::create_dir_all(&bin_dir).expect("mkdir bin");
    fs::write(&target_exe, b"exe").expect("write exe");

    let mut recorded = Vec::new();
    let report = ensure_windows_shortcuts_with(
        &target_exe,
        Some(&desktop_dir),
        Some(&programs_dir),
        |spec| {
            recorded.push(spec.clone());
            if let Some(parent) = spec.link_path.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            fs::write(&spec.link_path, b"lnk").map_err(|e| e.to_string())?;
            Ok(())
        },
    )
    .expect("ensure shortcuts");

    assert_eq!(recorded.len(), 2);
    for spec in &recorded {
        assert_eq!(spec.target_path, target_exe);
        assert_eq!(spec.working_dir, bin_dir);
        assert_eq!(spec.icon_path, target_exe);
        assert_eq!(spec.icon_index, 0);
        assert_eq!(spec.description, SHORTCUT_DESCRIPTION);
        assert_eq!(spec.arguments, GUI_ARG);
    }
    assert_eq!(
        report.desktop_shortcut,
        Some(desktop_dir.join(SHORTCUT_NAME))
    );
    assert_eq!(
        report.start_menu_shortcut,
        Some(programs_dir.join(SHORTCUT_NAME))
    );

    let info = windows_install_info_for(
        &dirs,
        Some(&target_exe),
        report.desktop_shortcut.clone(),
        report.start_menu_shortcut.clone(),
        false,
    );
    assert!(info.running_from_install_dir);
    assert!(info.installed_exe_exists);
    assert!(info.desktop_shortcut_exists);
    assert!(info.start_menu_shortcut_exists);
    assert!(!info.portable_override);
}

#[test]
fn window_hooks_dispatch_and_report_visibility() {
    use std::sync::atomic::{AtomicBool, AtomicUsize};

    static DISPATCHED: AtomicUsize = AtomicUsize::new(0);
    static VISIBLE: AtomicBool = AtomicBool::new(true);

    fn mock_dispatch(cmd: WindowCommand) -> bool {
        DISPATCHED.fetch_add(1, Ordering::SeqCst);
        match cmd {
            WindowCommand::Hide => VISIBLE.store(false, Ordering::SeqCst),
            WindowCommand::Show | WindowCommand::Focus => {
                VISIBLE.store(true, Ordering::SeqCst);
            }
            WindowCommand::ToggleVisible => {
                let cur = VISIBLE.load(Ordering::SeqCst);
                VISIBLE.store(!cur, Ordering::SeqCst);
            }
        }
        true
    }

    fn mock_visible() -> bool {
        VISIBLE.load(Ordering::SeqCst)
    }

    register_window_hooks(WindowHooks {
        dispatch: mock_dispatch,
        is_visible: mock_visible,
    });

    assert!(is_main_window_visible());
    assert!(hide_main_window());
    assert!(!is_main_window_visible());
    assert!(focus_main_window());
    assert!(is_main_window_visible());
    assert!(toggle_main_window());
    assert!(!is_main_window_visible());
    assert!(show_main_window());
    assert!(is_main_window_visible());
    assert_eq!(DISPATCHED.load(Ordering::SeqCst), 4);
}

#[test]
fn autostart_config_passes_gui_and_minimized_while_shortcuts_pass_gui_only() {
    let exe = Path::new(r"C:\Users\Alice\.zenpie\bin\zenpie.exe");
    let cfg = autostart_desktop_config(exe);
    assert_eq!(cfg.program, exe);
    assert_eq!(
        cfg.args,
        vec![GUI_ARG.to_string(), MINIMIZED_ARG.to_string()]
    );
    let win_cmd = zenpie_x::autostart::render_windows_command(&cfg);
    assert!(win_cmd.ends_with(" --gui --minimized"), "{win_cmd}");

    let specs = shortcut_specs_for(
        exe,
        Some(Path::new(r"C:\Users\Alice\Desktop")),
        Some(Path::new(
            r"C:\Users\Alice\AppData\Roaming\Microsoft\Windows\Start Menu\Programs",
        )),
    );
    assert_eq!(specs.len(), 2);
    for spec in specs {
        assert_eq!(
            spec.arguments, GUI_ARG,
            "manual shortcuts must pass --gui without --minimized: {spec:?}"
        );
    }
}
