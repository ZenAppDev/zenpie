use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use zenpie_x::dirs::Dirs;
use zenpie_x::ipc::{Endpoint, IpcServer};

#[cfg(windows)]
use super::is_windows_image_locked;
use super::{
    ADMIN_KEY_FILE, AlignOutcome, DaemonCtl, DaemonOptions, IpcProbe, VersionAlignmentDecision,
    align_running_daemon_version, classify_ipc_err_message, decide_version_alignment,
    is_same_exe_as_current, is_transient_spawn_failure, normalize_version, open_boot_log,
    parse_daemon_version_output, probe_binary_version, stop_running_daemon,
};

fn write_fake_version_binary(dir: &Path, name: &str, output_line: &str) -> PathBuf {
    #[cfg(windows)]
    {
        let path = dir.join(format!("{name}.cmd"));
        std::fs::write(&path, format!("@echo off\r\necho {output_line}\r\n"))
            .expect("write fake cmd");
        path
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\necho '{output_line}'\n")).expect("write fake sh");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod +x");
        path
    }
}

async fn spawn_mock_ipc_daemon(
    runtime_dir: &Path,
    version: &str,
    port_release_delay: Duration,
) -> (SocketAddr, Arc<AtomicBool>, tokio::task::JoinHandle<()>) {
    std::fs::create_dir_all(runtime_dir).expect("mkdir runtime");
    let ep = Endpoint::for_runtime(runtime_dir);
    let ipc_server = IpcServer::bind(&ep).await.expect("bind mock ipc");
    let tcp_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock tcp");
    let tcp_addr = tcp_listener.local_addr().expect("local addr");
    let stopped = Arc::new(AtomicBool::new(false));
    let stopped_flag = Arc::clone(&stopped);
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let stop_tx = Arc::new(std::sync::Mutex::new(Some(stop_tx)));
    let ver = version.to_string();
    let addr_str = tcp_addr.to_string();

    let task = tokio::spawn(async move {
        let _ = ipc_server
            .serve(
                move |req| {
                    let ver = ver.clone();
                    let addr_str = addr_str.clone();
                    let stop_tx = Arc::clone(&stop_tx);
                    let stopped_flag = Arc::clone(&stopped_flag);
                    async move {
                        let v: serde_json::Value = serde_json::from_slice(&req).unwrap_or_default();
                        match v.get("cmd").and_then(serde_json::Value::as_str) {
                            Some("status") => serde_json::to_vec(&json!({
                                "ok": {
                                    "version": ver,
                                    "inference_addr": addr_str,
                                    "admin_addr": addr_str,
                                }
                            }))
                            .unwrap_or_default(),
                            Some("stop") => {
                                stopped_flag.store(true, Ordering::SeqCst);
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
        // Simulate zenpie draining HTTP/observers AFTER IPC stops accepting connections.
        if !port_release_delay.is_zero() {
            tokio::time::sleep(port_release_delay).await;
        }
        drop(tcp_listener);
    });

    (tcp_addr, stopped, task)
}

async fn spawn_mock_status_http_server(
    instance_id: &str,
    max_requests: usize,
) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let http_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock admin http");
    let http_addr = http_listener.local_addr().expect("http addr");
    let instance_id = instance_id.to_string();
    let http_task = tokio::spawn(async move {
        let body = serde_json::to_string(&json!({
            "version": env!("CARGO_PKG_VERSION"),
            "instance_id": instance_id,
            "zone": "local",
            "federation_protocol_version": 1,
            "inference_addr": http_addr.to_string(),
            "admin_addr": http_addr.to_string(),
            "uptime_secs": 1,
            "safe_mode": false,
            "revision": 1,
            "mcp_enabled": false,
            "skills_enabled": false,
        }))
        .expect("status json");
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        for _ in 0..max_requests {
            let Ok((mut sock, _)) = http_listener.accept().await else {
                break;
            };
            let resp = response.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await;
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    (http_addr, http_task)
}

#[test]
fn boot_log_truncates_previous_run_output() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let logs_dir = tmp.path().join("logs");

    let (path, mut first) = open_boot_log(&logs_dir).expect("open first boot log");
    writeln!(first, "stale boot error from previous session").expect("write first");
    drop(first);

    let (path2, mut second) = open_boot_log(&logs_dir).expect("open second boot log");
    assert_eq!(path, path2);
    writeln!(second, "fresh boot line").expect("write second");
    drop(second);

    let content = std::fs::read_to_string(&path).expect("read boot log");
    assert_eq!(content.trim(), "fresh boot line");
}

#[test]
fn normalizes_and_parses_daemon_version_outputs() {
    assert_eq!(normalize_version("0.4.3"), Some("0.4.3"));
    assert_eq!(normalize_version(" v0.4.4 "), Some("0.4.4"));
    assert_eq!(normalize_version("V1.2.3-rc.1"), Some("1.2.3-rc.1"));
    assert_eq!(normalize_version(""), None);
    assert_eq!(normalize_version("  v  "), None);

    assert_eq!(
        parse_daemon_version_output("zenpie 0.0.1\n"),
        Some("0.0.1".into())
    );
    assert_eq!(
        parse_daemon_version_output("zenpie v0.0.2\r\n"),
        Some("0.0.2".into())
    );
    assert_eq!(parse_daemon_version_output("0.0.2"), Some("0.0.2".into()));
    assert_eq!(
        parse_daemon_version_output(r#"{"name":"zenpie","version":"0.0.3","stage":"m2"}"#),
        Some("0.0.3".into())
    );
    assert_eq!(parse_daemon_version_output("usage: zenpie [CMD]"), None);
    assert_eq!(parse_daemon_version_output(""), None);
}

#[test]
fn version_alignment_decision_matrix_and_loop_guard() {
    assert_eq!(
        decide_version_alignment(None, Some("0.4.4"), Some("0.4.4"), false),
        VersionAlignmentDecision::SkipCheck
    );
    assert_eq!(
        decide_version_alignment(Some("0.4.3"), None, Some("0.4.4"), false),
        VersionAlignmentDecision::SkipCheck
    );
    assert_eq!(
        decide_version_alignment(Some("v0.4.4"), Some("0.4.4"), Some("0.4.4"), false),
        VersionAlignmentDecision::AttachMatches
    );
    assert_eq!(
        decide_version_alignment(Some("0.4.3"), Some("0.4.4"), Some("0.4.4"), false),
        VersionAlignmentDecision::RestartToUpgrade {
            running: "0.4.3".into(),
            expected: "0.4.4".into(),
        }
    );
    assert_eq!(
        decide_version_alignment(Some("0.4.3"), Some("0.4.4"), None, false),
        VersionAlignmentDecision::AttachBinaryMismatch {
            running: "0.4.3".into(),
            expected: "0.4.4".into(),
            binary: None,
        }
    );
    assert_eq!(
        decide_version_alignment(Some("0.4.3"), Some("0.4.4"), Some("0.4.3"), false),
        VersionAlignmentDecision::AttachBinaryMismatch {
            running: "0.4.3".into(),
            expected: "0.4.4".into(),
            binary: Some("0.4.3".into()),
        }
    );
    assert_eq!(
        decide_version_alignment(Some("0.4.3"), Some("0.4.4"), Some("0.4.4"), true),
        VersionAlignmentDecision::AttachLoopGuardTriggered {
            running: "0.4.3".into(),
            expected: "0.4.4".into(),
        }
    );
}

#[tokio::test]
async fn stop_running_daemon_waits_for_ipc_and_tcp_port_release() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let runtime = tmp.path().join("run");
    let delay = Duration::from_millis(350);
    let (addr, stopped, task) = spawn_mock_ipc_daemon(&runtime, "0.4.3", delay).await;

    let started = Instant::now();
    let did_stop = stop_running_daemon(&runtime, None, Duration::from_secs(5))
        .await
        .expect("stop running daemon");
    let elapsed = started.elapsed();

    assert!(did_stop);
    assert!(stopped.load(Ordering::SeqCst));
    assert!(
        elapsed >= Duration::from_millis(300),
        "must wait until TCP ports finish draining after IPC closes (elapsed={elapsed:?})"
    );
    // Port must be immediately bindable right after stop_running_daemon returns.
    let rebound = tokio::net::TcpListener::bind(addr)
        .await
        .expect("port must be released before stop_running_daemon returns");
    drop(rebound);
    let _ = task.await;
}

#[tokio::test]
async fn align_running_daemon_drains_stale_version_and_guards_restart_loop() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dirs = Dirs::under(tmp.path());
    dirs.ensure().expect("ensure dirs");
    let bin_dir = tmp.path().join("bin");
    std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
    let new_bin = write_fake_version_binary(&bin_dir, "zenpie-new", "zenpie 0.4.4");
    assert_eq!(
        probe_binary_version(&new_bin).await.as_deref(),
        Some("0.4.4")
    );

    // 1. Stale 0.4.3 daemon running while on-disk binary is 0.4.4 -> must drain cleanly.
    let (addr, stopped1, task1) =
        spawn_mock_ipc_daemon(&dirs.runtime, "0.4.3", Duration::from_millis(120)).await;
    let outcome1 = align_running_daemon_version(&dirs, &new_bin, "0.4.4", Duration::from_secs(5))
        .await
        .expect("align first attempt");
    assert_eq!(
        outcome1,
        AlignOutcome::DrainedStale {
            from_version: "0.4.3".into(),
            to_version: "0.4.4".into(),
        }
    );
    assert!(stopped1.load(Ordering::SeqCst));
    let rebound = tokio::net::TcpListener::bind(addr)
        .await
        .expect("stale daemon port released");
    drop(rebound);
    let _ = task1.await;

    // 2. If another 0.4.3 daemon appears on the same runtime in the same session, the restart
    // loop guard must prevent a second automatic stop/restart cycle.
    let (_, stopped2, task2) = spawn_mock_ipc_daemon(&dirs.runtime, "0.4.3", Duration::ZERO).await;
    let outcome2 = align_running_daemon_version(&dirs, &new_bin, "0.4.4", Duration::from_secs(5))
        .await
        .expect("align second attempt");
    assert_eq!(
        outcome2,
        AlignOutcome::Skipped(VersionAlignmentDecision::AttachLoopGuardTriggered {
            running: "0.4.3".into(),
            expected: "0.4.4".into(),
        })
    );
    assert!(
        !stopped2.load(Ordering::SeqCst),
        "loop guard must not stop daemon a second time in the same session"
    );
    let _ = stop_running_daemon(&dirs.runtime, None, Duration::from_secs(5)).await;
    let _ = task2.await;
}

#[tokio::test]
async fn align_running_daemon_skips_restart_when_on_disk_binary_is_still_old() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dirs = Dirs::under(tmp.path());
    dirs.ensure().expect("ensure dirs");
    let bin_dir = tmp.path().join("bin");
    std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
    let stale_bin = write_fake_version_binary(&bin_dir, "zenpie-old", "zenpie 0.4.3");

    let (_, stopped, task) = spawn_mock_ipc_daemon(&dirs.runtime, "0.4.3", Duration::ZERO).await;
    let outcome = align_running_daemon_version(&dirs, &stale_bin, "0.4.4", Duration::from_secs(5))
        .await
        .expect("align with stale binary");
    assert_eq!(
        outcome,
        AlignOutcome::Skipped(VersionAlignmentDecision::AttachBinaryMismatch {
            running: "0.4.3".into(),
            expected: "0.4.4".into(),
            binary: Some("0.4.3".into()),
        })
    );
    assert!(
        !stopped.load(Ordering::SeqCst),
        "must not stop running daemon if on-disk binary does not match expected version"
    );
    let _ = stop_running_daemon(&dirs.runtime, None, Duration::from_secs(5)).await;
    let _ = task.await;
}

#[cfg(windows)]
#[test]
fn windows_image_lock_detects_running_executable_only() {
    let current = std::env::current_exe().expect("current_exe");
    assert!(
        is_windows_image_locked(&current),
        "running test executable must report image-locked on Windows"
    );
    let tmp = tempfile::tempdir().expect("tempdir");
    let idle = tmp.path().join("idle.exe");
    std::fs::write(&idle, b"not-running").expect("write idle");
    assert!(!is_windows_image_locked(&idle));
    assert!(!is_windows_image_locked(&tmp.path().join("missing.exe")));
}

#[test]
fn classifies_ipc_phase_errors_and_transient_spawn_failures() {
    assert!(matches!(
        classify_ipc_err_message("zenpie 网关正在启动中"),
        IpcProbe::Starting
    ));
    assert!(matches!(
        classify_ipc_err_message("zenpie 网关正在排空停止"),
        IpcProbe::Stopping
    ));
    assert!(matches!(
        classify_ipc_err_message("some other ipc error"),
        IpcProbe::Busy
    ));
    assert!(is_transient_spawn_failure(
        "zenpie: 已有 zenpie 网关实例在运行 (\\\\.\\pipe\\zenpie-abc)"
    ));
    assert!(is_transient_spawn_failure(
        "zenpie: 绑定 127.0.0.1:3625 失败：通常每个套接字地址只允许使用一次。 (os error 10048)"
    ));
    assert!(is_transient_spawn_failure("Address already in use"));
    assert!(!is_transient_spawn_failure(
        "zenpie: 配置错误：master.key 缺失"
    ));
}

#[tokio::test]
async fn stop_running_daemon_skips_windows_self_lock_stall_for_current_exe() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let runtime = tmp.path().join("run");
    std::fs::create_dir_all(&runtime).expect("mkdir runtime");
    let current = std::env::current_exe().expect("current_exe");
    assert!(is_same_exe_as_current(&current));

    let started = Instant::now();
    let did_stop = stop_running_daemon(&runtime, Some(&current), Duration::from_secs(5))
        .await
        .expect("stop when not running");
    assert!(!did_stop);
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "single-binary current_exe must never trigger 3s Windows self-lock stall"
    );
}

#[tokio::test]
async fn stop_running_daemon_waits_for_stopping_phase_ipc_to_release() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let runtime = tmp.path().join("run");
    std::fs::create_dir_all(&runtime).expect("mkdir runtime");
    let ep = Endpoint::for_runtime(&runtime);
    let ipc_server = IpcServer::bind(&ep).await.expect("bind stopping ipc");
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();

    let server_task = tokio::spawn(async move {
        let _ = ipc_server
            .serve(
                |_req| async move {
                    serde_json::to_vec(&json!({ "err": "zenpied 正在排空停止" }))
                        .unwrap_or_default()
                },
                async {
                    let _ = stop_rx.await;
                },
            )
            .await;
    });

    let release_task = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(280)).await;
        let _ = stop_tx.send(());
    });

    let started = Instant::now();
    let did_stop = stop_running_daemon(&runtime, None, Duration::from_secs(5))
        .await
        .expect("wait for already-stopping daemon");
    let elapsed = started.elapsed();

    assert!(did_stop);
    assert!(
        elapsed >= Duration::from_millis(240),
        "must wait until draining daemon releases IPC (elapsed={elapsed:?})"
    );
    let _ = release_task.await;
    let _ = server_task.await;
}

#[tokio::test]
async fn concurrent_starts_wait_for_starting_daemon_and_attach_without_spawning() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dirs = Dirs::under(tmp.path());
    dirs.ensure().expect("ensure dirs");

    // Pre-write a valid desktop-admin.key and serve minimal HTTP 200 JSON on a loopback port.
    let secret = "zpa_test_attach_secret";
    std::fs::write(
        dirs.data.join(ADMIN_KEY_FILE),
        serde_json::to_vec(&json!({ "id": "k1", "secret": secret })).expect("key json"),
    )
    .expect("write key file");

    let (http_addr, http_task) = spawn_mock_status_http_server("inst_mock", 8).await;

    // Mock daemon starts in `Starting` phase for 260ms, then transitions to `Ready`.
    let ep = Endpoint::for_runtime(&dirs.runtime);
    let ipc_server = IpcServer::bind(&ep).await.expect("bind mock ipc");
    let ready = Arc::new(AtomicBool::new(false));
    let ready_for_handler = Arc::clone(&ready);
    let ready_for_flip = Arc::clone(&ready);
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let addr_str = http_addr.to_string();

    let ipc_task = tokio::spawn(async move {
        let _ = ipc_server
            .serve(
                move |_req| {
                    let ready_flag = Arc::clone(&ready_for_handler);
                    let addr_str = addr_str.clone();
                    async move {
                        if !ready_flag.load(Ordering::SeqCst) {
                            return serde_json::to_vec(&json!({ "err": "zenpied 正在启动中" }))
                                .unwrap_or_default();
                        }
                        serde_json::to_vec(&json!({
                            "ok": {
                                "version": env!("CARGO_PKG_VERSION"),
                                "inference_addr": addr_str,
                                "admin_addr": addr_str,
                            }
                        }))
                        .unwrap_or_default()
                    }
                },
                async {
                    let _ = stop_rx.await;
                },
            )
            .await;
    });

    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(260)).await;
        ready_for_flip.store(true, Ordering::SeqCst);
    });

    // Point `bin` to a nonexistent path: if either concurrent `start()` tried to spawn instead
    // of waiting for `Starting -> Ready`, it would immediately fail with `DaemonError::Spawn`.
    let mut opts = DaemonOptions::new(tmp.path().join("nonexistent-zenpied"));
    opts.home = Some(tmp.path().to_path_buf());
    opts.inference_addr = "127.0.0.1:0".into();
    opts.admin_addr = "127.0.0.1:0".into();
    opts.ready_timeout = Duration::from_secs(5);

    let (r1, r2) = tokio::join!(DaemonCtl::start(&opts), DaemonCtl::start(&opts));
    let c1 = r1.expect("first concurrent start must attach after Starting->Ready");
    let c2 = r2.expect("second concurrent start must serialize and attach");
    assert!(c1.attached());
    assert!(c2.attached());
    assert_eq!(c1.inference_url(), format!("http://{http_addr}"));
    assert_eq!(c2.inference_url(), format!("http://{http_addr}"));

    let _ = stop_tx.send(());
    let _ = ipc_task.await;
    http_task.abort();
}

#[tokio::test]
async fn start_recovers_when_probed_daemon_exits_mid_handshake() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dirs = Dirs::under(tmp.path());
    dirs.ensure().expect("ensure dirs");

    let (http_addr, http_task) = spawn_mock_status_http_server("inst_recovered", 4).await;

    // Phase 1: dying daemon answers ONE `status` with a dead HTTP port and immediately drops IPC
    // before `admin-key.add` succeeds.
    // Phase 2: 120ms later, a replacement daemon comes up cleanly on IPC + healthy HTTP.
    let ep = Endpoint::for_runtime(&dirs.runtime);
    let dead_port = {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("ephemeral");
        l.local_addr().expect("dead addr")
    };
    let dying_server = IpcServer::bind(&ep).await.expect("bind dying ipc");
    let (dying_stop_tx, dying_stop_rx) = tokio::sync::oneshot::channel::<()>();
    let dying_stop_tx = Arc::new(std::sync::Mutex::new(Some(dying_stop_tx)));
    let calls = Arc::new(AtomicUsize::new(0));
    let (final_stop_tx, final_stop_rx) = tokio::sync::oneshot::channel::<()>();

    let ep_bg = ep.clone();
    let bg_task = tokio::spawn(async move {
        let calls_ref = Arc::clone(&calls);
        let stop_ref = Arc::clone(&dying_stop_tx);
        let dead_str = dead_port.to_string();
        let _ = dying_server
            .serve(
                move |_req| {
                    let c = calls_ref.fetch_add(1, Ordering::SeqCst);
                    let stop_ref = Arc::clone(&stop_ref);
                    let dead_str = dead_str.clone();
                    async move {
                        if c == 0 {
                            // Answer initial status, then shut down immediately to simulate
                            // an exiting daemon caught right at quit->reopen boundary.
                            if let Some(tx) = stop_ref
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .take()
                            {
                                let _ = tx.send(());
                            }
                            serde_json::to_vec(&json!({
                                "ok": {
                                    "version": env!("CARGO_PKG_VERSION"),
                                    "inference_addr": dead_str,
                                    "admin_addr": dead_str,
                                }
                            }))
                            .unwrap_or_default()
                        } else {
                            serde_json::to_vec(&json!({ "err": "zenpied 正在排空停止" }))
                                .unwrap_or_default()
                        }
                    }
                },
                async {
                    let _ = dying_stop_rx.await;
                },
            )
            .await;

        // Briefly pause then bring up the healthy daemon on the same endpoint.
        tokio::time::sleep(Duration::from_millis(120)).await;
        let fresh_server = IpcServer::bind(&ep_bg).await.expect("bind recovered ipc");
        let healthy_str = http_addr.to_string();
        let _ = fresh_server
            .serve(
                move |req| {
                    let healthy_str = healthy_str.clone();
                    async move {
                        let v: serde_json::Value = serde_json::from_slice(&req).unwrap_or_default();
                        match v.get("cmd").and_then(serde_json::Value::as_str) {
                            Some("status") => serde_json::to_vec(&json!({
                                "ok": {
                                    "version": env!("CARGO_PKG_VERSION"),
                                    "inference_addr": healthy_str,
                                    "admin_addr": healthy_str,
                                }
                            }))
                            .unwrap_or_default(),
                            Some("admin-key.add") => serde_json::to_vec(&json!({
                                "ok": {
                                    "id": "desktop-1",
                                    "secret": "zpa_recovered_secret",
                                }
                            }))
                            .unwrap_or_default(),
                            _ => br#"{"err":"unknown"}"#.to_vec(),
                        }
                    }
                },
                async {
                    let _ = final_stop_rx.await;
                },
            )
            .await;
    });

    let mut opts = DaemonOptions::new(tmp.path().join("nonexistent-zenpied"));
    opts.home = Some(tmp.path().to_path_buf());
    opts.inference_addr = "127.0.0.1:0".into();
    opts.admin_addr = "127.0.0.1:0".into();
    opts.ready_timeout = Duration::from_secs(5);

    let ctl = DaemonCtl::start(&opts)
        .await
        .expect("must recover after mid-handshake daemon exit");
    assert!(ctl.attached());
    assert_eq!(ctl.inference_url(), format!("http://{http_addr}"));

    let _ = final_stop_tx.send(());
    let _ = bg_task.await;
    http_task.abort();
}

#[test]
fn derive_admin_key_paths_and_force_terminate_self_guard() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dirs = Dirs::under(tmp.path());
    let paths = super::derive_admin_key_paths(&dirs.runtime);
    assert_eq!(paths.len(), 2);
    assert_eq!(paths[0], dirs.data.join(ADMIN_KEY_FILE));
    assert_eq!(paths[1], dirs.data.join("admin-key.json"));

    // Must never attempt to kill PID 0 or our own process ID.
    assert!(!super::force_terminate_daemon_pid(0));
    assert!(!super::force_terminate_daemon_pid(std::process::id()));
}

#[tokio::test]
async fn stop_running_daemon_falls_back_to_http_admin_shutdown_when_ipc_stop_fails() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let tmp = tempfile::tempdir().expect("tempdir");
    let dirs = Dirs::under(tmp.path());
    dirs.ensure().expect("ensure dirs");

    let secret = "zpa_http_fallback_secret";
    std::fs::write(
        dirs.data.join(ADMIN_KEY_FILE),
        serde_json::json!({ "id": "desktop-1", "secret": secret }).to_string(),
    )
    .expect("write admin key");

    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let stop_tx = Arc::new(std::sync::Mutex::new(Some(stop_tx)));

    let http_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock admin http");
    let http_addr = http_listener.local_addr().expect("http addr");
    let stop_tx_http = Arc::clone(&stop_tx);
    let http_task = tokio::spawn(async move {
        if let Ok((mut stream, _)) = http_listener.accept().await {
            let mut buf = [0u8; 2048];
            let n = stream.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            if req.contains(zenpie_api::paths::SHUTDOWN) && req.contains(secret) {
                if let Some(tx) = stop_tx_http
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take()
                {
                    let _ = tx.send(());
                }
                let body = r#"{"ok":true}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            }
        }
    });

    let ep = Endpoint::for_runtime(&dirs.runtime);
    let ipc_server = IpcServer::bind(&ep).await.expect("bind mock ipc");
    let addr_str = http_addr.to_string();
    let ipc_task = tokio::spawn(async move {
        let _ = ipc_server
            .serve(
                move |req| {
                    let addr_str = addr_str.clone();
                    async move {
                        let v: serde_json::Value = serde_json::from_slice(&req).unwrap_or_default();
                        match v.get("cmd").and_then(serde_json::Value::as_str) {
                            Some("status") => serde_json::to_vec(&json!({
                                "ok": {
                                    "version": env!("CARGO_PKG_VERSION"),
                                    "inference_addr": addr_str,
                                    "admin_addr": addr_str,
                                }
                            }))
                            .unwrap_or_default(),
                            // Simulate broken/rejected IPC stop so HTTP fallback must take over.
                            Some("stop") => br#"{"err":"ipc stop rejected"}"#.to_vec(),
                            _ => br#"{"err":"unknown"}"#.to_vec(),
                        }
                    }
                },
                async {
                    let _ = stop_rx.await;
                },
            )
            .await;
    });

    let stopped = stop_running_daemon(&dirs.runtime, None, Duration::from_secs(6))
        .await
        .expect("HTTP fallback must cleanly stop mock daemon");
    assert!(stopped);

    let _ = ipc_task.await;
    let _ = http_task.await;
}

async fn spawn_mock_legacy_ipc_daemon(
    runtime_dir: &Path,
    version: &str,
    port_release_delay: Duration,
) -> (SocketAddr, Arc<AtomicBool>, tokio::task::JoinHandle<()>) {
    std::fs::create_dir_all(runtime_dir).expect("mkdir runtime");
    let ep = Endpoint::for_legacy_runtime(runtime_dir);
    let ipc_server = IpcServer::bind(&ep).await.expect("bind legacy mock ipc");
    let tcp_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock tcp");
    let tcp_addr = tcp_listener.local_addr().expect("local addr");
    let stopped = Arc::new(AtomicBool::new(false));
    let stopped_flag = Arc::clone(&stopped);
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let stop_tx = Arc::new(std::sync::Mutex::new(Some(stop_tx)));
    let ver = version.to_string();
    let addr_str = tcp_addr.to_string();

    let task = tokio::spawn(async move {
        let _ = ipc_server
            .serve(
                move |req| {
                    let ver = ver.clone();
                    let addr_str = addr_str.clone();
                    let stop_tx = Arc::clone(&stop_tx);
                    let stopped_flag = Arc::clone(&stopped_flag);
                    async move {
                        let v: serde_json::Value = serde_json::from_slice(&req).unwrap_or_default();
                        match v.get("cmd").and_then(serde_json::Value::as_str) {
                            Some("status") => serde_json::to_vec(&json!({
                                "ok": {
                                    "version": ver,
                                    "inference_addr": addr_str,
                                    "admin_addr": addr_str,
                                }
                            }))
                            .unwrap_or_default(),
                            Some("stop") => {
                                stopped_flag.store(true, Ordering::SeqCst);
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
        if !port_release_delay.is_zero() {
            tokio::time::sleep(port_release_delay).await;
        }
        drop(tcp_listener);
    });

    (tcp_addr, stopped, task)
}

fn write_fake_failing_serve_binary(dir: &Path, name: &str, stderr_line: &str) -> PathBuf {
    #[cfg(windows)]
    {
        let path = dir.join(format!("{name}.cmd"));
        std::fs::write(
            &path,
            format!("@echo off\r\necho {stderr_line} 1>&2\r\nexit /b 1\r\n"),
        )
        .expect("write failing cmd");
        path
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(
            &path,
            format!("#!/bin/sh\necho '{stderr_line}' >&2\nexit 1\n"),
        )
        .expect("write failing sh");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod +x");
        path
    }
}

#[tokio::test]
async fn align_and_stop_drain_legacy_zenpied_ipc_endpoint() {
    let tmp1 = tempfile::tempdir().expect("tempdir1");
    let dirs1 = Dirs::under(tmp1.path());
    dirs1.ensure().expect("ensure dirs1");
    let bin_dir = tmp1.path().join("bin");
    std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
    let new_bin = write_fake_version_binary(&bin_dir, "zenpie-009", "zenpie 0.0.9");

    let (addr1, stopped1, task1) =
        spawn_mock_legacy_ipc_daemon(&dirs1.runtime, "0.0.6", Duration::from_millis(80)).await;
    let outcome = align_running_daemon_version(&dirs1, &new_bin, "0.0.9", Duration::from_secs(5))
        .await
        .expect("align must drain legacy zenpied endpoint");
    assert_eq!(
        outcome,
        AlignOutcome::DrainedStale {
            from_version: "0.0.6".into(),
            to_version: "0.0.9".into(),
        }
    );
    assert!(stopped1.load(Ordering::SeqCst));
    let rebound1 = tokio::net::TcpListener::bind(addr1)
        .await
        .expect("legacy zenpied port must be released");
    drop(rebound1);
    let _ = task1.await;

    let tmp2 = tempfile::tempdir().expect("tempdir2");
    let dirs2 = Dirs::under(tmp2.path());
    dirs2.ensure().expect("ensure dirs2");
    let (addr2, stopped2, task2) =
        spawn_mock_legacy_ipc_daemon(&dirs2.runtime, "0.0.6", Duration::from_millis(60)).await;
    let did_stop = stop_running_daemon(&dirs2.runtime, None, Duration::from_secs(5))
        .await
        .expect("stop_running_daemon must stop legacy zenpied");
    assert!(did_stop);
    assert!(stopped2.load(Ordering::SeqCst));
    let rebound2 = tokio::net::TcpListener::bind(addr2)
        .await
        .expect("legacy zenpied port must be released after stop");
    drop(rebound2);
    let _ = task2.await;
}

#[tokio::test]
async fn start_reclaims_orphaned_same_instance_daemon_and_fast_fails_foreign_port() {
    // Part 1: Orphaned same-instance HTTP daemon (no IPC socket) is reclaimed via desktop-admin.key.
    let tmp_orphan = tempfile::tempdir().expect("tempdir orphan");
    let dirs_orphan = Dirs::under(tmp_orphan.path());
    dirs_orphan.ensure().expect("ensure orphan dirs");
    let secret = "zpa_orphan_reclaim_secret";
    std::fs::write(
        dirs_orphan.data.join(ADMIN_KEY_FILE),
        serde_json::json!({ "id": "desktop-1", "secret": secret }).to_string(),
    )
    .expect("write admin key");

    let orphan_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind orphan http");
    let orphan_addr = orphan_listener.local_addr().expect("orphan addr");
    let reclaimed = Arc::new(AtomicBool::new(false));
    let reclaimed_bg = Arc::clone(&reclaimed);
    let orphan_task = tokio::spawn(async move {
        if let Ok((mut stream, _)) = orphan_listener.accept().await {
            let mut buf = [0u8; 2048];
            let n = stream.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            if req.contains(zenpie_api::paths::SHUTDOWN) && req.contains(secret) {
                reclaimed_bg.store(true, Ordering::SeqCst);
                let body = r#"{"ok":true}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            }
        }
        drop(orphan_listener);
    });

    let bin_dir = tmp_orphan.path().join("bin");
    std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
    let fake_bin = write_fake_failing_serve_binary(
        &bin_dir,
        "zenpie-post-reclaim",
        "fatal: post-reclaim stub",
    );
    let mut opts_orphan = DaemonOptions::new(&fake_bin);
    opts_orphan.home = Some(tmp_orphan.path().to_path_buf());
    opts_orphan.inference_addr = "127.0.0.1:0".into();
    opts_orphan.admin_addr = orphan_addr.to_string();
    opts_orphan.ready_timeout = Duration::from_secs(5);

    let err_orphan = DaemonCtl::start(&opts_orphan)
        .await
        .expect_err("stub binary exits after orphan reclaim");
    assert!(
        reclaimed.load(Ordering::SeqCst),
        "must issue authenticated HTTP shutdown to reclaim orphaned same-instance daemon"
    );
    assert!(err_orphan.to_string().contains("post-reclaim stub"));
    let _ = orphan_task.await;

    // Part 2: Foreign third-party listener holding inference port fails fast without 6x5s loop.
    let tmp_foreign = tempfile::tempdir().expect("tempdir foreign");
    let dirs_foreign = Dirs::under(tmp_foreign.path());
    dirs_foreign.ensure().expect("ensure foreign dirs");
    let foreign_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind foreign listener");
    let foreign_addr = foreign_listener.local_addr().expect("foreign addr");
    let foreign_bin_dir = tmp_foreign.path().join("bin");
    std::fs::create_dir_all(&foreign_bin_dir).expect("mkdir foreign bin");
    let conflict_bin = write_fake_failing_serve_binary(
        &foreign_bin_dir,
        "zenpie-addr-in-use",
        "zenpie: 绑定 127.0.0.1:3625 失败：Address already in use (os error 48)",
    );
    let mut opts_foreign = DaemonOptions::new(&conflict_bin);
    opts_foreign.home = Some(tmp_foreign.path().to_path_buf());
    opts_foreign.inference_addr = foreign_addr.to_string();
    opts_foreign.admin_addr = "127.0.0.1:0".into();
    opts_foreign.ready_timeout = Duration::from_secs(10);

    let started = Instant::now();
    let err_foreign = DaemonCtl::start(&opts_foreign)
        .await
        .expect_err("foreign port holder must fail");
    let elapsed = started.elapsed();
    assert!(
        err_foreign.to_string().contains("Address already in use"),
        "unexpected error: {err_foreign}"
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "foreign port conflict must fail fast without 6x5s retry stall (elapsed={elapsed:?})"
    );
    drop(foreign_listener);
}

#[test]
fn open_boot_log_appends_at_offset_zero_after_clear_log_files_truncation() {
    use std::io::Write;

    let tmp = tempfile::tempdir().expect("tempdir");
    let logs_dir = tmp.path().join("logs");

    let (log_path, mut handle) = super::open_boot_log(&logs_dir).expect("open_boot_log");
    writeln!(handle, "pre-clear-boot-error-line").expect("write pre-clear");
    handle.flush().expect("flush pre-clear");

    let summary = zenpie_x::logging::clear_log_files(&logs_dir).expect("clear_log_files");
    assert_eq!(summary.truncated_files, 1);

    writeln!(handle, "post-clear-fatal").expect("write post-clear");
    handle.flush().expect("flush post-clear");
    drop(handle);

    let raw = std::fs::read(&log_path).expect("read boot log");
    assert!(
        !raw.contains(&0),
        "boot log must not contain leading NUL bytes after in-place truncation, got: {raw:?}"
    );
    assert_eq!(
        String::from_utf8_lossy(&raw).replace("\r\n", "\n"),
        "post-clear-fatal\n"
    );
}
