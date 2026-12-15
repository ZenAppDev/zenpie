use super::*;

#[test]
fn writes_rolling_log_lists_and_reads_tail() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let logs_dir = tmp.path().join("logs");

    let (non_blocking, guard) =
        spawn_rolling_writer(&logs_dir, "zenpie-gateway", DEFAULT_MAX_LOG_FILES)
            .expect("rolling writer");
    let subscriber = tracing_subscriber::registry()
        .with(Targets::new().with_default(LevelFilter::INFO))
        .with(
            tracing_subscriber::fmt::layer()
                .with_timer(LocalRfc3339Timer)
                .with_writer(non_blocking)
                .with_ansi(false)
                .with_target(true),
        );
    tracing::subscriber::with_default(subscriber, || {
        tracing::debug!(target: "zenpie::test", "hidden-debug");
        tracing::info!(target: "zenpie::test", "line-one");
        tracing::warn!(target: "zenpie::test", "line-two");
        tracing::error!(target: "zenpie::test", "line-three");
    });
    drop(guard);

    let files = list_log_files(&logs_dir);
    assert_eq!(files.len(), 1, "应生成一个每日滚动日志文件");
    assert!(files[0].name.starts_with("zenpie-gateway."));
    assert!(files[0].name.ends_with(".log"));
    assert!(files[0].size_bytes > 0);

    let tail_by_name =
        read_log_tail(&logs_dir, Path::new(&files[0].name), 2).expect("tail by name");
    let tail_lines: Vec<&str> = tail_by_name.lines().collect();
    assert_eq!(tail_lines.len(), 2);
    assert!(tail_lines[0].contains("line-two"));
    assert!(tail_lines[1].contains("line-three"));
    assert!(
        !tail_by_name.contains('\x1b'),
        "落盘日志不得包含 ANSI 转义序列"
    );

    let tail_by_abs = read_log_tail(&logs_dir, &files[0].path, 1).expect("tail by abs");
    assert!(tail_by_abs.contains("line-three"));
}

#[test]
fn daily_rotation_and_retention_keeps_seven_files_and_ignores_other_logs() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let logs_dir = tmp.path().join("logs");
    fs::create_dir_all(&logs_dir).expect("mkdir");
    // 其他前缀与 jsonl 审计日志绝不能被误删
    fs::write(logs_dir.join("zenpie-gui.1970-01-01.log"), b"gui\n").expect("gui log");
    fs::write(logs_dir.join("zenpie-1970-01-01.jsonl"), b"{}\n").expect("jsonl log");

    let mut writer =
        RollingWriter::open(&logs_dir, "zenpie-gateway", 7, "1970-01-01").expect("open");
    for day in 1u64..=10 {
        writer.write_entry(
            &format!("1970-01-{day:02}"),
            format!("day-{day}\n").as_bytes(),
        );
    }
    writer.flush();
    drop(writer);

    assert!(logs_dir.join("zenpie-gui.1970-01-01.log").is_file());
    assert!(logs_dir.join("zenpie-1970-01-01.jsonl").is_file());

    let mut gw_files: Vec<String> = fs::read_dir(&logs_dir)
        .expect("read_dir")
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| is_dated_log_for_prefix(n, "zenpie-gateway"))
        .collect();
    gw_files.sort();
    assert_eq!(gw_files.len(), 7);
    assert_eq!(gw_files[0], "zenpie-gateway.1970-01-04.log");
    assert_eq!(gw_files[6], "zenpie-gateway.1970-01-10.log");
}

#[test]
fn local_timer_and_target_filter_parsing_cover_edge_cases() {
    let mut rendered = String::new();
    LocalRfc3339Timer
        .format_time(&mut Writer::new(&mut rendered))
        .expect("format local rfc3339");
    assert!(
        rendered.contains('T') && rendered.len() >= 25,
        "expected RFC3339 timestamp with offset, got: {rendered}"
    );
    let (y, m, d) = crate::local_time::civil_from_days(11_016);
    assert_eq!((y, m, d), (2000, 2, 29));
    let (y2, m2, d2) = crate::local_time::civil_from_days(19_782);
    assert_eq!((y2, m2, d2), (2024, 2, 29));
    let (y3, m3, d3) = crate::local_time::civil_from_days(19_783);
    assert_eq!((y3, m3, d3), (2024, 3, 1));

    assert!(parse_log_targets("").is_none());
    assert!(parse_log_targets("   ").is_none());
    assert!(parse_log_targets("zenpie[span]=debug").is_none());
    assert!(parse_log_targets("zenpie=notalevel").is_none());

    let filter = parse_log_targets(" warn , zenpie::quiet=off , zenpie::verbose=debug ")
        .expect("valid targets");
    let captured = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let cb_captured = Arc::clone(&captured);
    let sink: RuntimeLogCallback = Arc::new(move |_lvl, target, msg| {
        cb_captured
            .lock()
            .expect("lock")
            .push(format!("{target}:{msg}"));
    });
    let sub = tracing_subscriber::registry()
        .with(filter)
        .with(RuntimeLogBridgeLayer::with_sink(sink));
    tracing::subscriber::with_default(sub, || {
        tracing::info!(target: "zenpie::other", "suppressed-by-warn");
        tracing::warn!(target: "zenpie::other", "kept-warn");
        tracing::error!(target: "zenpie::quiet", "suppressed-by-off");
        tracing::info!(target: "zenpie::verbose", "kept-info-under-debug");
    });
    let rows = captured.lock().expect("lock").clone();
    assert_eq!(
        rows,
        vec![
            "zenpie::other:kept-warn",
            "zenpie::verbose:kept-info-under-debug"
        ]
    );
}

#[test]
fn read_log_tail_enforces_path_confinement() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let logs_dir = tmp.path().join("logs");
    fs::create_dir_all(&logs_dir).expect("mkdir logs");
    let secret = tmp.path().join("secret.log");
    fs::write(&secret, "top-secret\n").expect("write secret");
    let inside = logs_dir.join("app.log");
    fs::write(&inside, "a\nb\nc\n").expect("write inside");

    let err_parent =
        read_log_tail(&logs_dir, Path::new("../secret.log"), 10).expect_err("reject ..");
    assert_eq!(err_parent.kind(), io::ErrorKind::PermissionDenied);

    let err_outside = read_log_tail(&logs_dir, &secret, 10).expect_err("reject outside abs");
    assert_eq!(err_outside.kind(), io::ErrorKind::PermissionDenied);

    let err_dir = read_log_tail(&logs_dir, &logs_dir, 10).expect_err("reject dir");
    assert_eq!(err_dir.kind(), io::ErrorKind::PermissionDenied);

    assert_eq!(
        read_log_tail(&logs_dir, Path::new("app.log"), 2).expect("ok"),
        "b\nc"
    );
    assert_eq!(
        read_log_tail(&logs_dir, Path::new("app.log"), 0).expect("zero"),
        ""
    );
}

#[test]
fn unwritable_logs_dir_falls_back_gracefully_without_panicking() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let blocker = tmp.path().join("not-a-dir");
    fs::write(&blocker, b"occupied").expect("write blocker");

    let guard = init_file_logging(&blocker, "zenpie-gateway", false);
    assert!(!guard.is_file_enabled());
}

#[test]
fn runtime_log_bridge_layer_filters_formats_and_guards_reentrancy() {
    use std::sync::Mutex;

    let captured: Arc<Mutex<Vec<(String, String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let captured_cb = Arc::clone(&captured);
    let sink: RuntimeLogCallback = Arc::new(move |level, target, msg| {
        captured_cb.lock().expect("lock").push((
            level.to_string(),
            target.to_string(),
            msg.to_string(),
        ));
        tracing::warn!(target: "zenpie::reentrant", "nested log inside callback");
    });

    let subscriber = tracing_subscriber::registry()
        .with(Targets::new().with_default(LevelFilter::TRACE))
        .with(RuntimeLogBridgeLayer::with_sink(sink));

    tracing::subscriber::with_default(subscriber, || {
        tracing::trace!(target: "zenpie::test", "ignored trace");
        tracing::debug!(target: "zenpie::test", "ignored debug");
        tracing::info!(
            target: "zenpie_host::wasm::imports",
            plugin = "demo",
            "wasm host::log already routed to LogSink"
        );
        tracing::info!(target: "zenpie::boot", port = 3626u16, "gateway ready");
        tracing::warn!(target: "zenpie::net", "proxy degraded");
        tracing::error!(target: "zenpie::plugin", plugin = "tool-x", "load failed");
    });

    let rows = captured.lock().expect("lock").clone();
    assert_eq!(
        rows.len(),
        3,
        "only info/warn/error non-wasm-import events should bridge"
    );
    assert_eq!(rows[0].0, "info");
    assert_eq!(rows[0].1, "zenpie::boot");
    assert_eq!(rows[0].2, "gateway ready (port=3626)");
    assert_eq!(
        rows[1],
        ("warn".into(), "zenpie::net".into(), "proxy degraded".into())
    );
    assert_eq!(rows[2].0, "error");
    assert_eq!(rows[2].1, "zenpie::plugin");
    assert_eq!(rows[2].2, "load failed (plugin=tool-x)");
}

#[test]
fn per_layer_warn_filter_keeps_runtime_bridge_info_events() {
    use std::sync::Mutex;

    let captured: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let captured_cb = Arc::clone(&captured);
    let sink: RuntimeLogCallback = Arc::new(move |level, _target, msg| {
        captured_cb
            .lock()
            .expect("lock")
            .push(format!("{level}:{msg}"));
    });

    let warn_filter = parse_log_targets("warn").expect("parse warn");
    let fmt_buf: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
    let fmt_buf_writer = Arc::clone(&fmt_buf);
    let fmt_layer = tracing_subscriber::fmt::layer()
        .with_writer(move || {
            struct VecWriter(Arc<Mutex<Vec<u8>>>);
            impl Write for VecWriter {
                fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                    self.0.lock().expect("lock").extend_from_slice(buf);
                    Ok(buf.len())
                }
                fn flush(&mut self) -> io::Result<()> {
                    Ok(())
                }
            }
            VecWriter(Arc::clone(&fmt_buf_writer))
        })
        .with_ansi(false)
        .with_filter(warn_filter);
    let bridge = RuntimeLogBridgeLayer::with_sink(sink).with_filter(LevelFilter::INFO);
    let subscriber = tracing_subscriber::registry().with(fmt_layer).with(bridge);

    tracing::subscriber::with_default(subscriber, || {
        tracing::info!(target: "gateway", "zenpie 网关已启动");
        tracing::warn!(target: "gateway", "upstream slow");
    });

    let bridged = captured.lock().expect("lock").clone();
    assert_eq!(
        bridged,
        vec!["info:zenpie 网关已启动", "warn:upstream slow"]
    );
    let plain = String::from_utf8(fmt_buf.lock().expect("lock").clone()).expect("utf8");
    assert!(!plain.contains("zenpie 网关已启动"));
    assert!(plain.contains("upstream slow"));
}

#[test]
fn clear_log_files_removes_closed_logs_and_truncates_active_handles_in_place() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let logs_dir = tmp.path().join("logs");
    fs::create_dir_all(&logs_dir).expect("mkdir logs");

    let today = current_local_date();
    let active_gui_name = log_filename("zenpie-gui", &today);
    let active_gui_path = logs_dir.join(&active_gui_name);
    let boot_path = logs_dir.join("zenpie-boot.log");
    let old_gui_path = logs_dir.join("zenpie-gui.1970-01-01.log");
    let legacy_gw_path = logs_dir.join("zenpie-gateway.2026-12-10.log");
    let jsonl_path = logs_dir.join("zenpie-2026-12-10.jsonl");
    let keep_other = logs_dir.join("notes.txt");

    // Hold open append handles just like live GUI and daemonctl processes do.
    let mut gui_writer = RollingWriter::open(&logs_dir, "zenpie-gui", 7, &today).expect("gui");
    gui_writer.write_entry(&today, b"gui-before-clear\n");
    gui_writer.flush();

    let mut boot_handle = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&boot_path)
        .expect("boot open");
    boot_handle.write_all(b"boot-before-clear\n").expect("boot");
    boot_handle.flush().expect("boot flush");

    fs::write(&old_gui_path, b"old-gui").expect("old gui");
    fs::write(&legacy_gw_path, b"legacy-gw").expect("legacy gw");
    fs::write(&jsonl_path, b"{\"msg\":\"hi\"}\n").expect("jsonl");
    fs::write(&keep_other, b"non-log").expect("non-log");

    let summary = clear_log_files(&logs_dir).expect("clear logs");
    assert_eq!(summary.removed_files, 3);
    assert_eq!(summary.truncated_files, 2);
    let expected_freed = ("gui-before-clear\n".len()
        + "boot-before-clear\n".len()
        + "old-gui".len()
        + "legacy-gw".len()
        + "{\"msg\":\"hi\"}\n".len()) as u64;
    assert_eq!(summary.freed_bytes, expected_freed);

    assert!(!old_gui_path.exists());
    assert!(!legacy_gw_path.exists());
    assert!(!jsonl_path.exists());
    assert!(keep_other.is_file());
    assert!(active_gui_path.is_file());
    assert!(boot_path.is_file());
    assert_eq!(fs::read(&active_gui_path).expect("read gui").len(), 0);
    assert_eq!(fs::read(&boot_path).expect("read boot").len(), 0);

    // Second clear on already-empty active files is a clean no-op.
    let second = clear_log_files(&logs_dir).expect("second clear");
    assert_eq!(second, ClearLogsSummary::default());

    // Open handles remain usable after in-place truncation.
    gui_writer.write_entry(&today, b"gui-after-clear\n");
    gui_writer.flush();
    boot_handle
        .write_all(b"boot-after-clear\n")
        .expect("boot after");
    boot_handle.flush().expect("boot flush after");
    drop(gui_writer);
    drop(boot_handle);

    assert_eq!(
        fs::read_to_string(&active_gui_path).expect("gui after"),
        "gui-after-clear\n"
    );
    assert_eq!(
        fs::read_to_string(&boot_path).expect("boot after"),
        "boot-after-clear\n"
    );

    // Missing directory succeeds with zero counts.
    let missing = clear_log_files(&tmp.path().join("nonexistent")).expect("missing ok");
    assert_eq!(missing, ClearLogsSummary::default());
}
