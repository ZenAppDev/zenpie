use super::*;

static SHARED_OTA_TEST_GUARD: Mutex<()> = Mutex::new(());

fn sample_offer() -> ReleaseOffer {
    ReleaseOffer {
        version: "99.0.0".into(),
        tag: "v99.0.0".into(),
        asset_name: "zenpie-v99.0.0-x86_64-pc-windows-msvc.zip".into(),
        download_url: "https://github.com/ZenAppDev/zenpie/releases/download/v99.0.0/zenpie-v99.0.0-x86_64-pc-windows-msvc.zip".into(),
        checksum_url: "https://github.com/ZenAppDev/zenpie/releases/download/v99.0.0/zenpie-v99.0.0-x86_64-pc-windows-msvc.zip.sha256".into(),
        notes_url: Some("https://github.com/ZenAppDev/zenpie/releases/tag/v99.0.0".into()),
        release_notes: Some("### Added\n- 新增「关于」页面并展示新版本更新内容".into()),
        is_zip: true,
        is_prerelease: false,
    }
}

#[test]
fn apply_check_result_updates_authoritative_state_without_clobbering_ready() {
    let _shared = SHARED_OTA_TEST_GUARD
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let dir = tempfile::tempdir().expect("tempdir");
    let exe = dir.path().join("bin/zenpie.exe");
    let mut updater = DesktopUpdater::new(
        OtaConfig::official(AssetFamily::Zenpie, "0.0.1"),
        dir.path().join("data"),
        exe,
    )
    .expect("updater");
    assert!(!updater.is_ready());

    updater.apply_check_result(Ok(Some(sample_offer())));
    assert!(matches!(updater.state(), UpdateState::Available(_)));
    assert_eq!(updater.topbar_hint().as_deref(), Some("更新可用 v99.0.0"));

    updater.apply_check_result(Ok(None));
    assert_eq!(updater.state(), &UpdateState::UpToDate);

    updater.apply_check_result(Err(OtaError::Http("timeout".into())));
    assert!(matches!(updater.state(), UpdateState::Failed(_)));
}

#[test]
fn begin_download_fails_fast_when_target_dir_missing_and_recovers_state() {
    let dir = tempfile::tempdir().expect("tempdir");
    let missing_exe = dir.path().join("nonexistent-dir/zenpie.exe");
    let mut updater = DesktopUpdater::new(
        OtaConfig::official(AssetFamily::Zenpie, "0.0.1"),
        dir.path().join("data"),
        missing_exe,
    )
    .expect("updater");

    let err = updater
        .begin_background_download("99.0.0".into())
        .expect_err("must fail on non-writable/missing target dir");
    assert!(matches!(err, OtaError::TargetNotWritable(_)));
    assert!(
        matches!(updater.state(), UpdateState::Failed(_)),
        "失败后不能停留在 Downloading 阻塞后续重试"
    );
    assert!(!updater.state().is_busy_or_ready());
}

#[test]
fn begin_background_check_refreshes_network_config_and_guards_reentrancy() {
    let _shared = SHARED_OTA_TEST_GUARD
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let dir = tempfile::tempdir().expect("tempdir");
    let dirs = Dirs::under(dir.path());
    std::fs::create_dir_all(&dirs.config).expect("mkdir config");
    let exe = dir.path().join("bin/zenpie.exe");
    let mut updater = DesktopUpdater::new_with_dirs(
        OtaConfig::official(AssetFamily::Zenpie, "0.0.1"),
        dirs.clone(),
        exe,
    )
    .expect("updater");

    zenpie_x::proxy::save_network_config(
        &dirs,
        &NetworkConfig {
            default_target: zenpie_x::proxy::ProxyTarget::Profile("local".into()),
            proxies: vec![zenpie_x::proxy::ProxyProfile {
                id: "local".into(),
                name: "Local".into(),
                url: "http://127.0.0.1:7897".into(),
                no_proxy: None,
            }],
            no_proxy: zenpie_x::proxy::DEFAULT_NO_PROXY.into(),
            ..NetworkConfig::default()
        },
    )
    .expect("save network.toml");

    let started = updater
        .begin_background_check()
        .expect("begin check with valid custom proxy");
    assert!(started.is_some());
    assert_eq!(updater.state(), &UpdateState::Checking);

    let duplicate = updater
        .begin_background_check()
        .expect("re-entrant check returns None");
    assert!(duplicate.is_none());

    updater.apply_check_result(Ok(None));
    assert_eq!(updater.state(), &UpdateState::UpToDate);
    std::fs::write(dirs.network_config_path(), "mode = [invalid toml")
        .expect("write corrupt network.toml");

    let err = updater
        .begin_background_check()
        .expect_err("corrupt network.toml must be observed on refresh");
    assert!(matches!(err, OtaError::Http(_)));
    assert!(matches!(updater.state(), UpdateState::Failed(_)));
}

#[test]
fn has_pending_update_and_manifest_drain_targets_validate_staged_manifest() {
    let dir = tempfile::tempdir().expect("tempdir");
    let dirs = Dirs::under(dir.path());
    dirs.ensure().expect("ensure dirs");
    let update_dir = dirs.data.join("update");
    std::fs::create_dir_all(&update_dir).expect("mkdir update");
    let manifest_path = update_dir.join("manifest.json");

    assert!(!has_pending_update(&dirs.data, "0.0.1"));

    let bin_name = format!("zenpie{}", std::env::consts::EXE_SUFFIX);
    let bin_dir = dir.path().join("bin");
    let bin_target = bin_dir.join(&bin_name);

    let write_manifest = |version: &str, entries: Vec<zenpie_x::ota::PendingBinary>| {
        let manifest = zenpie_x::ota::PendingManifest {
            version: version.into(),
            family: AssetFamily::Zenpie,
            entries,
            relaunch_target: Some(bin_target.clone()),
            relaunch_args: vec!["--gui".into()],
            release_notes: None,
            notes_url: None,
        };
        std::fs::write(
            &manifest_path,
            zenpie_x::json::to_vec(&manifest).expect("serialize manifest"),
        )
        .expect("write manifest");
    };

    let sample_entries = vec![zenpie_x::ota::PendingBinary {
        name: bin_name,
        pending_file: "zenpie.pending".into(),
        target_path: bin_target.clone(),
        sha256: "a".repeat(64),
    }];

    write_manifest("0.0.1", sample_entries.clone());
    assert!(!has_pending_update(&dirs.data, "0.0.1"));
    write_manifest("0.0.2", Vec::new());
    assert!(!has_pending_update(&dirs.data, "0.0.1"));

    write_manifest("0.0.2", sample_entries);
    assert!(has_pending_update(&dirs.data, "0.0.1"));
}

#[tokio::test]
async fn restart_to_apply_drains_daemon_and_writes_gui_relaunch_args() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use zenpie_x::ipc::{Endpoint, IpcServer};

    let dir = tempfile::tempdir().expect("tempdir");
    let dirs = Dirs::under(dir.path());
    dirs.ensure().expect("ensure dirs");
    let bin_dir = dir.path().join("bin");
    std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
    let current_exe = if cfg!(windows) {
        std::env::current_exe().expect("current_exe")
    } else {
        bin_dir.join(format!("zenpie{}", std::env::consts::EXE_SUFFIX))
    };
    if !cfg!(windows) {
        std::fs::write(&current_exe, b"zenpie-v1").expect("write zenpie");
    }

    let update_dir = dirs.data.join("update");
    std::fs::create_dir_all(&update_dir).expect("mkdir update");
    let pending_bytes = b"zenpie-v2";
    std::fs::write(update_dir.join("zenpie.pending"), pending_bytes).expect("write pending");
    let manifest_path = update_dir.join("manifest.json");
    let manifest = zenpie_x::ota::PendingManifest {
        version: "0.0.2".into(),
        family: AssetFamily::Zenpie,
        entries: vec![zenpie_x::ota::PendingBinary {
            name: format!("zenpie{}", std::env::consts::EXE_SUFFIX),
            pending_file: "zenpie.pending".into(),
            target_path: current_exe.clone(),
            sha256: zenpie_x::crypto::sha256_hex(pending_bytes),
        }],
        relaunch_target: Some(current_exe.clone()),
        relaunch_args: Vec::new(),
        release_notes: None,
        notes_url: None,
    };
    std::fs::write(
        &manifest_path,
        zenpie_x::json::to_vec(&manifest).expect("serialize manifest"),
    )
    .expect("write manifest");

    let mut updater = DesktopUpdater::new_with_dirs(
        OtaConfig::official(AssetFamily::Zenpie, "0.0.1"),
        dirs.clone(),
        current_exe.clone(),
    )
    .expect("updater");
    updater.state = UpdateState::Ready(PreparedUpdate {
        version: "0.0.2".into(),
        manifest_path: manifest_path.clone(),
        manifest,
    });

    let ep = Endpoint::for_runtime(&dirs.runtime);
    let ipc_server = IpcServer::bind(&ep).await.expect("bind ipc");
    let tcp_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind tcp");
    let tcp_addr = tcp_listener.local_addr().expect("local addr");
    let stopped = Arc::new(AtomicBool::new(false));
    let stopped_c = Arc::clone(&stopped);
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let stop_tx = Arc::new(std::sync::Mutex::new(Some(stop_tx)));
    let addr_str = tcp_addr.to_string();
    let server_task = tokio::spawn(async move {
        let _ = ipc_server
            .serve(
                move |req| {
                    let addr_str = addr_str.clone();
                    let stop_tx = Arc::clone(&stop_tx);
                    let stopped_c = Arc::clone(&stopped_c);
                    async move {
                        let v: serde_json::Value =
                            zenpie_x::json::from_slice(&req).unwrap_or_default();
                        match v.get("cmd").and_then(serde_json::Value::as_str) {
                            Some("status") => zenpie_x::json::to_vec(&serde_json::json!({
                                "ok": {
                                    "version": "0.0.1",
                                    "inference_addr": addr_str,
                                    "admin_addr": addr_str,
                                }
                            }))
                            .unwrap_or_default(),
                            Some("stop") => {
                                stopped_c.store(true, Ordering::SeqCst);
                                if let Some(tx) = stop_tx
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                                    .take()
                                {
                                    let _ = tx.send(());
                                }
                                br#"{"ok":"stopping"}"#.to_vec()
                            }
                            _ => br#"{"err":"unknown"}"#.to_vec(),
                        }
                    }
                },
                async {
                    let _ = stop_rx.await;
                },
            )
            .await;
        tokio::time::sleep(Duration::from_millis(150)).await;
        drop(tcp_listener);
    });

    let armed = updater
        .restart_to_apply(None)
        .await
        .expect("restart_to_apply must drain running daemon even with ctl=None");
    armed.cancel();

    let persisted: zenpie_x::ota::PendingManifest =
        zenpie_x::json::from_slice(&std::fs::read(&manifest_path).expect("read manifest"))
            .expect("parse persisted manifest");
    assert_eq!(
        persisted.relaunch_args,
        vec![
            "--gui".to_string(),
            "--home".to_string(),
            dirs.root_dir().to_string_lossy().into_owned(),
        ]
    );

    assert!(
        stopped.load(Ordering::SeqCst),
        "restart_to_apply(None) must still stop the running local gateway via runtime IPC"
    );
    let rebound = tokio::net::TcpListener::bind(tcp_addr)
        .await
        .expect("TCP port must already be released when restart_to_apply returns");
    drop(rebound);
    let _ = server_task.await;
}

#[test]
fn update_preferences_serde_roundtrip() {
    let dir = tempfile::tempdir().expect("tempdir");
    let dirs = Dirs::under(dir.path());
    dirs.ensure().expect("ensure dirs");
    let custom = UpdatePreferences {
        auto_check: false,
        auto_download: true,
        auto_apply_when_idle: false,
        auto_update_plugins: true,
        channel: UpdateChannel::Prerelease,
    };
    custom.save(&dirs.config).expect("save prefs");
    let reloaded = UpdatePreferences::load_from_dirs(&dirs);
    assert_eq!(reloaded, custom);
}

#[test]
fn switching_channel_updates_config_clears_stale_offer_and_formats_prerelease_hint() {
    let _shared = SHARED_OTA_TEST_GUARD
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let dir = tempfile::tempdir().expect("tempdir");
    let dirs = Dirs::under(dir.path());
    dirs.ensure().expect("dirs");
    let exe = dir.path().join("bin/zenpie.exe");

    let mut cfg = OtaConfig::official(AssetFamily::Zenpie, "0.0.1");
    cfg.api_base = "https://channel-switch-test.invalid/repos/zenpie".into();
    let mut updater = DesktopUpdater::new_with_dirs(cfg, dirs, exe).expect("updater");
    assert_eq!(updater.prefs().channel, UpdateChannel::Stable);

    let rc_offer = ReleaseOffer {
        version: "0.0.2-rc.1".into(),
        tag: "v0.0.2-rc.1".into(),
        asset_name: "zenpie-v0.0.2-rc.1-x86_64-pc-windows-msvc.zip".into(),
        download_url: "https://github.com/ZenAppDev/zenpie/releases/download/v0.0.2-rc.1/zenpie-v0.0.2-rc.1-x86_64-pc-windows-msvc.zip".into(),
        checksum_url: "https://github.com/ZenAppDev/zenpie/releases/download/v0.0.2-rc.1/zenpie-v0.0.2-rc.1-x86_64-pc-windows-msvc.zip.sha256".into(),
        notes_url: None,
        release_notes: Some("## What's Changed\n* fix: prerelease update notes".into()),
        is_zip: true,
        is_prerelease: true,
    };

    assert!(!updater.seed_offer(rc_offer.clone()));

    let mut pre_prefs = updater.prefs().clone();
    pre_prefs.channel = UpdateChannel::Prerelease;
    updater.set_prefs(pre_prefs).expect("enable prerelease");
    assert_eq!(
        updater.background_check_params().1.channel,
        UpdateChannel::Prerelease
    );
    assert!(updater.seed_offer(rc_offer));
    assert_eq!(
        updater.topbar_hint().as_deref(),
        Some("预发布可用 v0.0.2-rc.1")
    );

    let mut stable_prefs = updater.prefs().clone();
    stable_prefs.channel = UpdateChannel::Stable;
    updater.set_prefs(stable_prefs).expect("restore stable");
    assert_eq!(
        updater.background_check_params().1.channel,
        UpdateChannel::Stable
    );
    assert_eq!(updater.state(), &UpdateState::Idle);
    assert_eq!(updater.topbar_hint(), None);
}

#[test]
fn shared_offer_hydrates_new_updater_without_redundant_check() {
    let _shared = SHARED_OTA_TEST_GUARD
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let dir = tempfile::tempdir().expect("tempdir");
    let dirs = Dirs::under(dir.path());
    dirs.ensure().expect("dirs");
    let exe = dir.path().join("bin/zenpie.exe");

    let mut cfg = OtaConfig::official(AssetFamily::Zenpie, "0.0.1");
    cfg.api_base = "https://shared-hydration-test.invalid/repos/zenpie".into();

    let mut tray_updater = DesktopUpdater::new_with_dirs(cfg.clone(), dirs.clone(), exe.clone())
        .expect("tray updater");
    tray_updater.apply_check_result(Ok(Some(sample_offer())));
    drop(tray_updater);

    let mut main_updater = DesktopUpdater::new_with_dirs(cfg, dirs, exe).expect("main updater");
    assert!(
        main_updater.hydrate_from_shared_or_staged(),
        "main window updater must hydrate previously discovered tray offer"
    );
    assert!(matches!(
        main_updater.state(),
        UpdateState::Available(o) if o.version == "99.0.0"
    ));
    assert_eq!(
        main_updater.topbar_hint().as_deref(),
        Some("更新可用 v99.0.0")
    );
}

#[test]
fn staged_manifest_on_disk_hydrates_ready_state() {
    let dir = tempfile::tempdir().expect("tempdir");
    let dirs = Dirs::under(dir.path());
    dirs.ensure().expect("dirs");
    let exe = dir.path().join("bin/zenpie.exe");
    let update_dir = dirs.data.join("update");
    std::fs::create_dir_all(&update_dir).expect("mkdir update");
    let pending_file = "zenpie.exe.pending";
    std::fs::write(update_dir.join(pending_file), b"MZfake").expect("write pending");
    let manifest = zenpie_x::ota::PendingManifest {
        version: "0.0.2".into(),
        family: AssetFamily::Zenpie,
        entries: vec![zenpie_x::ota::PendingBinary {
            name: "zenpie.exe".into(),
            pending_file: pending_file.into(),
            target_path: exe.clone(),
            sha256: zenpie_x::crypto::sha256_hex(b"MZfake"),
        }],
        relaunch_target: Some(exe.clone()),
        relaunch_args: vec!["--gui".into()],
        release_notes: Some("### Fixed\n- 修复暂存更新说明透传".into()),
        notes_url: Some("https://github.com/ZenAppDev/zenpie/releases/tag/v0.0.2".into()),
    };
    std::fs::write(
        update_dir.join("manifest.json"),
        zenpie_x::json::to_vec(&manifest).expect("manifest json"),
    )
    .expect("write manifest");

    let mut cfg = OtaConfig::official(AssetFamily::Zenpie, "0.0.1");
    cfg.api_base = "https://staged-hydration-test.invalid/repos/zenpie".into();
    let mut updater = DesktopUpdater::new_with_dirs(cfg, dirs, exe).expect("updater");
    assert!(updater.hydrate_from_shared_or_staged());
    assert!(updater.is_ready());
    assert_eq!(updater.topbar_hint().as_deref(), Some("重启以更新"));
    assert_eq!(
        updater.active_release_notes(),
        Some("### Fixed\n- 修复暂存更新说明透传")
    );
    assert_eq!(
        updater.active_notes_url(),
        Some("https://github.com/ZenAppDev/zenpie/releases/tag/v0.0.2")
    );
}

#[test]
fn ensure_relaunch_args_writes_tray_and_gui_args_to_memory_and_disk() {
    let dir = tempfile::tempdir().expect("tempdir");
    let manifest_path = dir.path().join("manifest.json");
    let mut manifest = zenpie_x::ota::PendingManifest {
        version: "0.0.9".into(),
        family: AssetFamily::Zenpie,
        entries: Vec::new(),
        relaunch_target: Some(dir.path().join("zenpie.exe")),
        relaunch_args: Vec::new(),
        release_notes: None,
        notes_url: None,
    };

    ensure_relaunch_args(&manifest_path, &mut manifest, &["--tray"]).expect("tray args");
    assert_eq!(manifest.relaunch_args, vec!["--tray"]);
    let disk_tray: zenpie_x::ota::PendingManifest =
        zenpie_x::json::from_slice(&std::fs::read(&manifest_path).expect("read tray"))
            .expect("parse");
    assert_eq!(disk_tray.relaunch_args, vec!["--tray"]);

    ensure_relaunch_args(&manifest_path, &mut manifest, &["--gui"]).expect("gui args");
    assert_eq!(manifest.relaunch_args, vec!["--gui"]);
    let disk_vis: zenpie_x::ota::PendingManifest =
        zenpie_x::json::from_slice(&std::fs::read(&manifest_path).expect("read vis"))
            .expect("parse");
    assert_eq!(disk_vis.relaunch_args, vec!["--gui"]);
}

#[test]
fn ota_apply_lock_is_exclusive_and_releases_on_drop() {
    let _guard = OTA_APPLY_TEST_GUARD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let dir = tempfile::tempdir().expect("tempdir");
    let update_dir = dir.path().join("update");
    assert!(!is_ota_apply_in_progress());
    let lock = OtaApplyLock::try_acquire(&update_dir).expect("first acquire");
    assert!(is_ota_apply_in_progress());
    assert!(
        OtaApplyLock::try_acquire(&update_dir).is_none(),
        "concurrent second acquire must fail while lock is held"
    );
    drop(lock);
    assert!(!is_ota_apply_in_progress());
    assert!(OtaApplyLock::try_acquire(&update_dir).is_some());
}

#[test]
fn dropping_updater_cancels_armed_background_helper_instead_of_leaving_artifact() {
    let dir = tempfile::tempdir().expect("tempdir");
    let dirs = Dirs::under(dir.path());
    dirs.ensure().expect("dirs");
    let bin_dir = dir.path().join("bin");
    std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
    let exe = bin_dir.join("zenpie.exe");
    let current_exe = std::env::current_exe().expect("current_exe");
    std::fs::copy(&current_exe, &exe).expect("copy test binary as mock exe");

    let update_dir = dirs.data.join("update");
    std::fs::create_dir_all(&update_dir).expect("mkdir update");
    let pending_file = "zenpie.exe.pending";
    std::fs::write(update_dir.join(pending_file), b"v2").expect("write pending");
    let manifest_path = update_dir.join("manifest.json");
    let manifest = zenpie_x::ota::PendingManifest {
        version: "99.0.0".into(),
        family: AssetFamily::Zenpie,
        entries: vec![zenpie_x::ota::PendingBinary {
            name: "zenpie.exe".into(),
            pending_file: pending_file.into(),
            target_path: exe.clone(),
            sha256: "0".repeat(64),
        }],
        relaunch_target: Some(exe.clone()),
        relaunch_args: vec!["--gui".into()],
        release_notes: None,
        notes_url: None,
    };
    std::fs::write(
        &manifest_path,
        zenpie_x::json::to_vec(&manifest).expect("manifest json"),
    )
    .expect("write manifest");

    let mut cfg = OtaConfig::official(AssetFamily::Zenpie, "0.0.1");
    cfg.api_base = "https://drop-cancel-test.invalid/repos/zenpie".into();
    let mut updater = DesktopUpdater::new_with_dirs(cfg, dirs, exe).expect("updater");
    let prepared = zenpie_x::ota::PreparedUpdate {
        version: "99.0.0".into(),
        manifest_path,
        manifest,
    };
    updater.mark_staged(prepared).expect("mark staged");
    let has_helper = std::fs::read_dir(&update_dir)
        .expect("read update dir")
        .filter_map(Result::ok)
        .any(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("zenpie-update-helper-")
        });
    assert!(
        !has_helper,
        "mark_staged must not spawn eager background helper artifacts"
    );
    drop(updater);
}

#[test]
fn hydrate_staged_from_disk_promotes_available_failed_and_up_to_date_states_to_ready() {
    let _shared = SHARED_OTA_TEST_GUARD
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let dir = tempfile::tempdir().expect("tempdir");
    let dirs = Dirs::under(dir.path());
    dirs.ensure().expect("dirs");
    let exe = dir.path().join("bin/zenpie.exe");
    let update_dir = dirs.data.join("update");
    std::fs::create_dir_all(&update_dir).expect("mkdir update");
    let pending_file = "zenpie.exe.pending";
    std::fs::write(update_dir.join(pending_file), b"MZfake").expect("write pending");
    let manifest = zenpie_x::ota::PendingManifest {
        version: "0.0.9".into(),
        family: AssetFamily::Zenpie,
        entries: vec![zenpie_x::ota::PendingBinary {
            name: "zenpie.exe".into(),
            pending_file: pending_file.into(),
            target_path: exe.clone(),
            sha256: zenpie_x::crypto::sha256_hex(b"MZfake"),
        }],
        relaunch_target: Some(exe.clone()),
        relaunch_args: vec!["--gui".into()],
        release_notes: None,
        notes_url: None,
    };
    std::fs::write(
        update_dir.join("manifest.json"),
        zenpie_x::json::to_vec(&manifest).expect("manifest json"),
    )
    .expect("write manifest");

    let mut cfg = OtaConfig::official(AssetFamily::Zenpie, "0.0.1");
    cfg.api_base = "https://hydrate-non-idle-test.invalid/repos/zenpie".into();

    for initial in [
        UpdateState::Available(sample_offer()),
        UpdateState::Failed("transient".into()),
        UpdateState::UpToDate,
    ] {
        let mut updater =
            DesktopUpdater::new_with_dirs(cfg.clone(), dirs.clone(), exe.clone()).expect("updater");
        updater.state = initial;
        assert!(
            updater.hydrate_staged_from_disk(),
            "hydrate_staged_from_disk must load staged manifest even outside UpdateState::Idle"
        );
        assert!(matches!(
            updater.state(),
            UpdateState::Ready(p) if p.version == "0.0.9"
        ));
    }
}
