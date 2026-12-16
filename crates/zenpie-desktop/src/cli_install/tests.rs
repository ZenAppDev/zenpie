use std::ffi::OsStr;
#[cfg(unix)]
use std::fs;
use std::path::{Path, PathBuf};

use super::{
    applescript_double_quote, build_privileged_install_script, build_privileged_uninstall_script,
    parse_windows_reg_path_output, posix_shell_quote, unix_dir_in_path, windows_path_append,
    windows_path_contains, windows_path_remove,
};

#[cfg(unix)]
use super::{
    CliInstallStatus, UNIX_CLI_NAME, default_unix_candidate_dirs, inspect_unix_with,
    install_unix_with, uninstall_unix_with,
};

#[cfg(unix)]
fn write_fake_exe(path: &Path) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create fake exe parent");
    }
    fs::write(path, b"#!/bin/sh\nexit 0\n").expect("write fake exe");
}

#[cfg(unix)]
#[core::prelude::v1::test]
fn unix_install_inspect_update_and_uninstall_roundtrip() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let exe_v1 = tmp.path().join("app-v1/Contents/MacOS/zenpie");
    let exe_v2 = tmp.path().join("app-v2/Contents/MacOS/zenpie");
    write_fake_exe(&exe_v1);
    write_fake_exe(&exe_v2);

    let bin_dir = tmp.path().join("bin");
    fs::create_dir_all(&bin_dir).expect("create bin dir");
    let candidates = vec![bin_dir.clone()];
    let path_env = bin_dir.as_os_str();

    // 1. Fresh state: NotInstalled, pointing to preferred bin dir.
    let initial = inspect_unix_with(Some(&exe_v1), &candidates, Some(path_env), true);
    assert_eq!(initial.status, CliInstallStatus::NotInstalled);
    assert_eq!(initial.install_path, Some(bin_dir.join(UNIX_CLI_NAME)));
    assert!(initial.dir_in_path);
    assert!(!initial.can_uninstall);

    // 2. Install creates symlink and reports Installed.
    let installed = install_unix_with(&exe_v1, &candidates, Some(path_env), true, |_| {
        panic!("direct install into writable dir must not invoke elevation");
    })
    .expect("install symlink");
    assert_eq!(installed.status, CliInstallStatus::Installed);
    assert_eq!(installed.install_path, Some(bin_dir.join(UNIX_CLI_NAME)));
    assert!(installed.can_uninstall);
    assert!(
        fs::symlink_metadata(bin_dir.join(UNIX_CLI_NAME))
            .expect("symlink metadata")
            .file_type()
            .is_symlink()
    );

    // 3. When running from a newer exe path, inspect detects NeedsUpdate.
    let stale = inspect_unix_with(Some(&exe_v2), &candidates, Some(path_env), true);
    assert_eq!(stale.status, CliInstallStatus::NeedsUpdate);
    assert_eq!(stale.install_path, Some(bin_dir.join(UNIX_CLI_NAME)));
    assert_eq!(stale.existing_target, Some(exe_v1.clone()));
    assert!(stale.can_uninstall);

    // 4. Re-installing updates the symlink to exe_v2.
    let updated = install_unix_with(&exe_v2, &candidates, Some(path_env), true, |_| {
        panic!("updating writable symlink must not invoke elevation");
    })
    .expect("update symlink");
    assert_eq!(updated.status, CliInstallStatus::Installed);
    assert_eq!(
        fs::read_link(bin_dir.join(UNIX_CLI_NAME)).expect("read_link"),
        exe_v2
    );

    // 5. Uninstall removes the symlink and returns NotInstalled.
    let removed = uninstall_unix_with(Some(&exe_v2), &candidates, Some(path_env), true, |_| {
        panic!("uninstalling writable symlink must not invoke elevation");
    })
    .expect("uninstall symlink");
    assert_eq!(removed.status, CliInstallStatus::NotInstalled);
    assert!(!removed.can_uninstall);
    assert!(fs::symlink_metadata(bin_dir.join(UNIX_CLI_NAME)).is_err());
}

#[cfg(unix)]
#[core::prelude::v1::test]
fn unix_conflict_refuses_to_overwrite_or_delete_regular_file() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let exe = tmp.path().join("ZenPie.app/Contents/MacOS/zenpie");
    write_fake_exe(&exe);

    let bin_dir = tmp.path().join("bin");
    fs::create_dir_all(&bin_dir).expect("create bin dir");
    let conflict_file = bin_dir.join(UNIX_CLI_NAME);
    fs::write(&conflict_file, b"other-binary").expect("write conflict file");

    let candidates = vec![bin_dir.clone()];
    let info = inspect_unix_with(Some(&exe), &candidates, Some(bin_dir.as_os_str()), true);
    assert_eq!(info.status, CliInstallStatus::Conflict);
    assert_eq!(info.install_path, Some(conflict_file.clone()));
    assert!(!info.can_uninstall);

    let err = install_unix_with(&exe, &candidates, Some(bin_dir.as_os_str()), true, |_| {
        panic!("conflict must never invoke elevation");
    })
    .expect_err("install must reject regular file conflict");
    assert!(err.contains("非软链文件"), "unexpected error: {err}");
    assert_eq!(
        fs::read(&conflict_file).expect("conflict untouched"),
        b"other-binary"
    );

    let rm_err = uninstall_unix_with(
        Some(&exe),
        &candidates,
        Some(bin_dir.as_os_str()),
        true,
        |_| panic!("conflict uninstall must never invoke elevation"),
    )
    .expect_err("uninstall must reject non-symlink");
    assert!(rm_err.contains("软链"), "unexpected error: {rm_err}");
    assert!(conflict_file.is_file());
}

#[cfg(unix)]
#[core::prelude::v1::test]
fn unix_running_directly_from_path_reports_installed_without_uninstall() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let bin_dir = tmp.path().join("bin");
    let exe = bin_dir.join(UNIX_CLI_NAME);
    write_fake_exe(&exe);

    let candidates = vec![bin_dir.clone()];
    let info = inspect_unix_with(Some(&exe), &candidates, Some(bin_dir.as_os_str()), false);
    assert_eq!(info.status, CliInstallStatus::Installed);
    assert_eq!(info.install_path, Some(exe));
    assert!(!info.can_uninstall);
}

#[cfg(unix)]
#[core::prelude::v1::test]
fn macos_candidates_never_include_homebrew_prefix() {
    let dirs = default_unix_candidate_dirs(Some(Path::new("/Users/alice")));
    assert_eq!(
        dirs,
        vec![
            PathBuf::from("/usr/local/bin"),
            PathBuf::from("/Users/alice/.local/bin"),
        ]
    );
    assert!(
        !dirs
            .iter()
            .any(|d| d.to_string_lossy().contains("homebrew")),
        "non-Homebrew install must never write into Homebrew's managed bin directory"
    );
}

#[core::prelude::v1::test]
fn unix_path_and_privileged_script_quoting_helpers() {
    assert!(unix_dir_in_path(
        Path::new("/usr/local/bin"),
        Some(OsStr::new("/usr/bin:/usr/local/bin/:/bin"))
    ));
    assert!(!unix_dir_in_path(
        Path::new("/home/me/.local/bin"),
        Some(OsStr::new("/usr/bin:/bin"))
    ));

    let quoted = posix_shell_quote("/Applications/My 'Zen' App.app/zenpie").expect("quote");
    assert_eq!(quoted, r"'/Applications/My '\''Zen'\'' App.app/zenpie'");
    assert!(posix_shell_quote("bad\0path").is_err());

    let apple = applescript_double_quote(r#"echo "hi" \ there"#);
    assert_eq!(apple, r#""echo \"hi\" \\ there""#);

    let install_script = build_privileged_install_script(
        Path::new("/Applications/ZenPie.app/Contents/MacOS/zenpie"),
        Path::new("/usr/local/bin"),
        Path::new("/usr/local/bin/zenpie"),
    )
    .expect("install script");
    assert!(install_script.contains("mkdir -p '/usr/local/bin'"));
    assert!(install_script.contains("[ -L '/usr/local/bin/zenpie' ]"));
    assert!(install_script.contains(
        "ln -sf '/Applications/ZenPie.app/Contents/MacOS/zenpie' '/usr/local/bin/zenpie'"
    ));

    let uninstall_script =
        build_privileged_uninstall_script(Path::new("/usr/local/bin/zenpie")).expect("uninstall");
    assert_eq!(
        uninstall_script,
        "[ -L '/usr/local/bin/zenpie' ] && rm -f '/usr/local/bin/zenpie'"
    );
}

#[core::prelude::v1::test]
fn windows_reg_path_parse_append_and_remove_helpers() {
    let reg_stdout = "\r\nHKEY_CURRENT_USER\\Environment\r\n    Path    REG_EXPAND_SZ    %USERPROFILE%\\AppData\\Local\\bin;C:\\Users\\Alice\\.zenpie\\bin\\\r\n\r\n";
    let parsed = parse_windows_reg_path_output(reg_stdout).expect("parse reg output");
    assert_eq!(
        parsed,
        r"%USERPROFILE%\AppData\Local\bin;C:\Users\Alice\.zenpie\bin\"
    );

    let target = PathBuf::from(r"C:\Users\alice\.zenpie\bin");
    assert!(windows_path_contains(&parsed, &target));

    // Appending an already-present entry (different case / trailing slash) is a no-op.
    assert_eq!(windows_path_append(&parsed, &target), parsed);

    // Removing removes case-insensitively and keeps other entries intact.
    let removed = windows_path_remove(&parsed, &target);
    assert_eq!(removed, r"%USERPROFILE%\AppData\Local\bin");
    assert!(!windows_path_contains(&removed, &target));

    // Appending to an empty path produces no leading semicolon.
    assert_eq!(
        windows_path_append("", &target),
        r"C:\Users\alice\.zenpie\bin"
    );
    assert_eq!(
        windows_path_append(r"C:\Tools;", &target),
        r"C:\Tools;C:\Users\alice\.zenpie\bin"
    );
}
