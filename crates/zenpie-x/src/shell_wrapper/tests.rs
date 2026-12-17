use super::*;

#[test]
fn managed_block_roundtrip_is_byte_exact_and_detects_drift() {
    let exe = Path::new("/usr/local/bin/zenpie");
    let original = "# User zshrc\nexport EDITOR=vim\n";

    let installed =
        preview_install_wrapper(original, ShellKind::Zsh, "acme", "acme", exe).expect("install");
    assert!(installed.contains("# >>> zenpie acme >>>\n"));
    assert!(installed.contains("# zenpie-sha256: "));
    assert!(installed.contains("# <<< zenpie acme <<<\n"));
    assert!(installed.contains("unalias acme 2>/dev/null || true"));
    assert!(installed.contains("'/usr/local/bin/zenpie' agent run acme \"$@\""));
    assert!(matches!(
        inspect_managed_block(&installed, "acme"),
        ManagedBlockStatus::Present { .. }
    ));

    // Idempotent re-apply produces exact same bytes.
    let again = preview_install_wrapper(&installed, ShellKind::Zsh, "acme", "acme", exe)
        .expect("idempotent");
    assert_eq!(again, installed);

    // Drift detection refuses to overwrite or remove user-modified block.
    let drifted = installed.replace("command acme", "command acme --custom");
    assert_eq!(
        inspect_managed_block(&drifted, "acme"),
        ManagedBlockStatus::Drifted
    );
    assert_eq!(
        preview_remove_wrapper(&drifted, "acme"),
        Err(ShellBlockError::Drift)
    );
    assert_eq!(
        preview_install_wrapper(&drifted, ShellKind::Zsh, "acme", "acme", exe),
        Err(ShellBlockError::Drift)
    );

    // Clean removal restores user content byte-for-byte.
    let removed = preview_remove_wrapper(&installed, "acme").expect("remove");
    assert_eq!(removed, original);
    assert_eq!(
        inspect_managed_block(&removed, "acme"),
        ManagedBlockStatus::Absent
    );
}

#[test]
fn empty_file_and_two_agents_and_crlf_bom_roundtrip_cleanly() {
    let exe = Path::new("/opt/zenpie/bin/zenpie");

    // Empty file -> install -> remove -> empty file.
    let from_empty =
        preview_install_wrapper("", ShellKind::Bash, "alpha", "alpha", exe).expect("empty install");
    assert_eq!(
        preview_remove_wrapper(&from_empty, "alpha").expect("empty remove"),
        ""
    );

    // BOM + CRLF with two coexisting agents.
    let win_doc = "\u{feff}# Profile\r\nSet-Alias ll Get-ChildItem\r\n";
    let with_a = preview_install_wrapper(win_doc, ShellKind::PowerShell, "alpha", "alpha", exe)
        .expect("install alpha");
    assert!(!with_a.replace("\r\n", "").contains('\n'));
    let with_ab = preview_install_wrapper(&with_a, ShellKind::PowerShell, "beta", "beta", exe)
        .expect("install beta");
    let after_rm_a = preview_remove_wrapper(&with_ab, "alpha").expect("remove alpha");
    assert_eq!(
        inspect_managed_block(&after_rm_a, "alpha"),
        ManagedBlockStatus::Absent
    );
    assert!(matches!(
        inspect_managed_block(&after_rm_a, "beta"),
        ManagedBlockStatus::Present { .. }
    ));
    let after_rm_b = preview_remove_wrapper(&after_rm_a, "beta").expect("remove beta");
    assert_eq!(after_rm_b, win_doc);
}

#[test]
fn refuses_malformed_nested_or_duplicate_markers() {
    let exe = Path::new("/bin/zenpie");
    let valid =
        preview_install_wrapper("", ShellKind::Fish, "alpha", "alpha", exe).expect("install");
    let unclosed = valid.replace("# <<< zenpie alpha <<<", "");
    let duplicate = format!("{valid}{valid}");
    let mismatched = valid.replace("# <<< zenpie alpha <<<", "# <<< zenpie beta <<<");
    let stray_end = "# <<< zenpie alpha <<<\n".to_string();

    for broken in [unclosed, duplicate, mismatched, stray_end] {
        assert_eq!(
            inspect_managed_block(&broken, "alpha"),
            ManagedBlockStatus::Malformed
        );
        assert_eq!(
            preview_remove_wrapper(&broken, "alpha"),
            Err(ShellBlockError::InvalidMarkers)
        );
    }
}

#[test]
fn renders_all_shell_templates_with_safe_quoting() {
    let tricky_exe = Path::new("/Users/O'Brien/ZenPie App/zenpie");

    let posix = render_wrapper_body(ShellKind::Zsh, "demo", "demo", tricky_exe).expect("posix");
    assert!(posix.contains("'/Users/O'\\''Brien/ZenPie App/zenpie'"));
    assert!(posix.contains("agent run demo \"$@\""));

    let fish = render_wrapper_body(ShellKind::Fish, "demo", "demo", tricky_exe).expect("fish");
    assert!(fish.contains("'/Users/O\\'Brien/ZenPie App/zenpie'"));
    assert!(fish.contains("agent run demo $argv"));
    assert!(fish.contains("function demo --wraps=demo"));

    let ps = render_wrapper_body(ShellKind::PowerShell, "demo", "demo", tricky_exe).expect("ps");
    assert!(ps.contains("'/Users/O''Brien/ZenPie App/zenpie'"));
    assert!(ps.contains("& $zpExe agent env demo"));
    assert!(ps.contains("try {"));
    assert!(ps.contains("} finally {"));

    // Rejects unsafe agent ids or binary names.
    assert!(render_wrapper_body(ShellKind::Zsh, "bad;rm", "demo", tricky_exe).is_err());
    assert!(render_wrapper_body(ShellKind::Zsh, "demo", "../demo", tricky_exe).is_err());
    assert!(render_wrapper_body(ShellKind::Zsh, "demo", "bad bin", tricky_exe).is_err());
}

#[test]
fn discovers_profiles_confined_to_home() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("home");
    let outside = tmp.path().join("outside");
    fs::create_dir_all(home.join(".config/zsh")).expect("mkdir zdotdir");
    fs::create_dir_all(home.join(".config/fish")).expect("mkdir fish");
    fs::create_dir_all(&outside).expect("mkdir outside");
    fs::write(home.join(".config/zsh/.zshrc"), "# zsh\n").expect("write zshrc");
    fs::write(home.join(".bashrc"), "# bash\n").expect("write bashrc");
    fs::write(home.join(".config/fish/config.fish"), "# fish\n").expect("write fish");
    fs::write(outside.join(".zshrc"), "# evil\n").expect("write outside");

    let profiles = discover_shell_profiles_with(
        &home,
        Some(&home.join(".config/zsh")),
        Some("/bin/zsh"),
        None,
        false,
    );
    let paths: Vec<PathBuf> = profiles.iter().map(|p| p.path.clone()).collect();
    assert!(paths.contains(&home.join(".config/zsh/.zshrc")));
    assert!(paths.contains(&home.join(".bashrc")));
    assert!(paths.contains(&home.join(".config/fish/config.fish")));

    // Outside ZDOTDIR must be ignored and fall back to $HOME/.zshrc.
    let escaped = discover_shell_profiles_with(
        &home,
        Some(&outside),
        Some("/bin/zsh"),
        Some(&outside),
        false,
    );
    assert!(escaped.iter().all(|p| p.path.starts_with(&home)));
    assert!(!escaped.iter().any(|p| p.path.starts_with(&outside)));

    // Windows discovers both PowerShell 7+ and Windows PowerShell 5.1 profiles inside home.
    let win_profiles = discover_shell_profiles_with(&home, None, None, None, true);
    assert_eq!(win_profiles.len(), 2);
    assert!(
        win_profiles
            .iter()
            .all(|p| p.shell == ShellKind::PowerShell && p.path.starts_with(&home))
    );
}

#[cfg(unix)]
#[test]
fn find_real_binary_skips_self_exe_and_respects_probe_paths() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().expect("tempdir");
    let dir1 = tmp.path().join("bin1");
    let dir2 = tmp.path().join("bin2");
    let extra = tmp.path().join("extra");
    fs::create_dir_all(&dir1).expect("mkdir 1");
    fs::create_dir_all(&dir2).expect("mkdir 2");
    fs::create_dir_all(&extra).expect("mkdir extra");

    let fake_zenpie = dir1.join("tool-x");
    let real_tool = dir2.join("tool-x");
    let probe_only = extra.join("tool-y");
    for p in [&fake_zenpie, &real_tool, &probe_only] {
        fs::write(p, "#!/bin/sh\necho ok\n").expect("write script");
        fs::set_permissions(p, fs::Permissions::from_mode(0o755)).expect("chmod");
    }

    let path_env = std::env::join_paths([&dir1, &dir2]).expect("join PATH");
    // When `self_exe` is `dir1/tool-x`, lookup must skip `dir1/tool-x` and return `dir2/tool-x`.
    let found = find_real_binary_with(
        "tool-x",
        &[],
        Some(path_env.as_os_str()),
        Some(tmp.path()),
        Some(&fake_zenpie),
    );
    assert_eq!(found, Some(real_tool));

    // When not in PATH, probe_paths with `~/` expansion finds it.
    let found_probe = find_real_binary_with(
        "tool-y",
        &["~/extra/tool-y".to_string()],
        Some(path_env.as_os_str()),
        Some(tmp.path()),
        Some(&fake_zenpie),
    );
    assert_eq!(found_probe, Some(probe_only));
}
