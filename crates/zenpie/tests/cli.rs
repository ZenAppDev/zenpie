//! `zenpie` 命令行冒烟：调用真实编译出的统一二进制。

use std::process::Command;
use std::time::{Duration, SystemTime};

use zenpie_host::probe::CrashGuard;

fn zenpie(args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_zenpie"))
        .args(args)
        .output()
        .expect("运行 zenpie");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), text)
}

#[test]
fn version_json_reports_stage() {
    let (ok, out) = zenpie(&["version", "--json"]);
    assert!(ok, "{out}");
    let v: serde_json::Value = serde_json::from_str(&out).expect("json");
    assert_eq!(v["name"], "zenpie");
    assert_eq!(v["stage"], "m2");
}

#[test]
fn bare_cli_prints_help_without_launching_gui() {
    let (ok, out) = zenpie(&[]);
    assert!(ok, "{out}");
    assert!(
        out.contains("zenpie") && out.contains("--gui") && out.contains("serve"),
        "{out}"
    );
}

#[cfg(not(feature = "gui"))]
#[test]
fn headless_build_rejects_gui_flag_clearly() {
    let (ok, out) = zenpie(&["--gui"]);
    assert!(!ok, "无头构建收到 --gui 必须失败退出：{out}");
    assert!(
        out.contains("--no-default-features") || out.contains("GUI"),
        "{out}"
    );
}

/// E2E-LOADER-011（CLI 修复入口）：安全模式与隔离的查看、清除、解除。
#[test]
fn safe_mode_status_clear_and_release() {
    let dir = tempfile::tempdir().expect("tempdir");
    let state = dir.path().to_str().expect("utf8");

    let (ok, out) = zenpie(&["safe-mode", "--state-dir", state, "status"]);
    assert!(ok && out.contains("未开启"), "{out}");

    // 构造：一次初始化崩溃（隔离）+ 60 秒内 3 次非正常退出（安全模式）
    let t0 = SystemTime::now();
    let g = CrashGuard::open(dir.path()).expect("open");
    g.startup(t0).expect("startup");
    std::mem::forget(g.begin_loading("crashy", "0.1.0", "abc").expect("probe"));
    for s in [5, 10, 15] {
        CrashGuard::open(dir.path())
            .expect("open")
            .startup(t0 + Duration::from_secs(s))
            .expect("startup");
    }

    let (ok, out) = zenpie(&["safe-mode", "--state-dir", state, "status", "--json"]);
    assert!(ok, "{out}");
    let v: serde_json::Value = serde_json::from_str(&out).expect("json");
    assert!(!v["safe_mode"].is_null(), "{v}");
    assert_eq!(v["quarantined"][0]["plugin_id"], "crashy");

    let (ok, out) = zenpie(&["safe-mode", "--state-dir", state, "clear"]);
    assert!(ok && out.contains("已退出安全模式"), "{out}");
    let (ok, out) = zenpie(&["safe-mode", "--state-dir", state, "release", "crashy"]);
    assert!(ok, "{out}");
    let (ok, out) = zenpie(&["safe-mode", "--state-dir", state, "release", "crashy"]);
    assert!(!ok && out.contains("不在隔离列表"), "{out}");
    let (_, out) = zenpie(&["safe-mode", "--state-dir", state, "status", "--json"]);
    let v: serde_json::Value = serde_json::from_str(&out).expect("json");
    assert!(
        v["safe_mode"].is_null() && v["quarantined"].as_array().is_some_and(Vec::is_empty),
        "{v}"
    );
}

/// `plugins list` 只跑 Stage 0–2：首次安装待确认、坏清单单独报错，不执行任何插件代码。
#[test]
fn plugins_list_runs_stage_0_to_2() {
    let dir = tempfile::tempdir().expect("tempdir");
    let good = dir.path().join("observer-ledger");
    std::fs::create_dir_all(&good).expect("mkdir");
    std::fs::write(
        good.join("plugin.toml"),
        r#"
schema_version = 1
id = "observer-ledger"
name = "Ledger"
version = "0.1.0"
abi_version = "1.0"
kind = "wasm"
activation = "lazy"
repository = "https://github.com/example/ledger"
description = "ledger"

[[modules]]
slot = "observer"
name = "default"
cardinality = "multi"
"#,
    )
    .expect("manifest");
    std::fs::write(good.join("plugin.wasm"), b"\0asm\x01\0\0\0").expect("wasm");
    let bad = dir.path().join("broken");
    std::fs::create_dir_all(&bad).expect("mkdir");
    std::fs::write(bad.join("plugin.toml"), "not = [valid").expect("manifest");

    let plugins = dir.path().to_str().expect("utf8");
    let (ok, out) = zenpie(&["plugins", "list", "--plugins-dir", plugins, "--json"]);
    assert!(ok, "{out}");
    let rows: Vec<serde_json::Value> = serde_json::from_str(&out).expect("json");
    let ledger = rows
        .iter()
        .find(|r| r["id"] == "observer-ledger")
        .expect("row");
    assert!(
        ledger["outcome"]
            .as_str()
            .expect("str")
            .contains("FirstInstall"),
        "{ledger}"
    );
    assert_eq!(ledger["sha256"].as_str().map(str::len), Some(64));
    assert!(rows.iter().any(|r| {
        r["outcome"]
            .as_str()
            .is_some_and(|o| o.starts_with("scan failed"))
    }));
}

fn spawn_daemon(home: &std::path::Path) -> std::process::Child {
    use std::io::BufRead;
    use std::process::Stdio;

    let mut child = Command::new(env!("CARGO_BIN_EXE_zenpie"))
        .args([
            "--home",
            home.to_str().expect("utf8"),
            "serve",
            "--inference-addr",
            "127.0.0.1:0",
            "--admin-addr",
            "127.0.0.1:0",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn zenpie");
    let stdout = child.stdout.take().expect("stdout");
    let mut reader = std::io::BufReader::new(stdout);
    let mut line = String::new();
    reader.read_line(&mut line).expect("read ready");
    let v: serde_json::Value = serde_json::from_str(&line).expect("ready json");
    assert_eq!(v["event"], "ready", "{line}");
    child
}

/// `plugins install --dev <dir>`（预览 + 确认安装）与 `plugins remove <id>` 完整链路。
#[test]
fn plugins_install_dev_and_remove() {
    let home = tempfile::tempdir().expect("home");
    let dev = tempfile::tempdir().expect("dev");
    std::fs::write(
        dev.path().join("plugin.toml"),
        r#"
schema_version = 1
id = "dev-decl-demo"
name = "Dev Declarative Demo"
version = "0.2.0"
abi_version = "1.0"
kind = "declarative"
activation = "lazy"
repository = "https://github.com/example/dev-decl-demo"
description = "local dev plugin"

[[modules]]
slot = "observer"
name = "default"
cardinality = "multi"
"#,
    )
    .expect("manifest");

    let mut daemon = spawn_daemon(home.path());
    let home_str = home.path().to_str().expect("utf8");
    let dev_str = dev.path().to_str().expect("utf8");

    // 1. 不带 --sha256：只预览 Diff，不落盘
    let out = Command::new(env!("CARGO_BIN_EXE_zenpie"))
        .args(["--home", home_str, "plugins", "install", "--dev", dev_str])
        .output()
        .expect("preview");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let diff: serde_json::Value = serde_json::from_slice(&out.stdout).expect("diff json");
    assert_eq!(diff["id"], "dev-decl-demo");
    assert_eq!(diff["to_version"], "0.2.0");
    let sha = diff["new_combined_sha256"].as_str().expect("sha");
    assert!(!home.path().join("data/plugins/dev-decl-demo").exists());

    // 2. 回传 --sha256：落盘并记为 dev_dir
    let (ok, apply_out) = zenpie(&[
        "--home", home_str, "plugins", "install", "--dev", dev_str, "--sha256", sha,
    ]);
    assert!(ok, "{apply_out}");
    assert!(
        home.path()
            .join("data/plugins/dev-decl-demo/plugin.toml")
            .is_file()
    );
    let state_json: serde_json::Value = serde_json::from_slice(
        &std::fs::read(home.path().join("data/plugin-state/dev-decl-demo.json")).expect("state"),
    )
    .expect("state json");
    assert_eq!(state_json["origin_kind"], "dev_dir");

    // 3. 彻底卸载
    let (ok, rm_out) = zenpie(&["--home", home_str, "plugins", "remove", "dev-decl-demo"]);
    assert!(ok, "{rm_out}");
    assert!(!home.path().join("data/plugins/dev-decl-demo").exists());
    assert!(
        !home
            .path()
            .join("data/plugin-state/dev-decl-demo.json")
            .exists()
    );

    let (ok, stop_out) = zenpie(&["--home", home_str, "stop"]);
    assert!(ok, "{stop_out}");
    let _ = daemon.wait();
}

/// `zenpie mcp --profile <name>` stdio 桥接：签发临时 Key、转发 JSON-RPC 2.0、退出自动吊销。
#[test]
fn mcp_stdio_bridges_to_gateway() {
    use std::io::Write;
    use std::process::Stdio;

    let home = tempfile::tempdir().expect("home");
    let mut daemon = spawn_daemon(home.path());
    let home_str = home.path().to_str().expect("utf8");

    let mut child = Command::new(env!("CARGO_BIN_EXE_zenpie"))
        .args(["--home", home_str, "mcp", "--profile", "claude-code"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn mcp");
    {
        let stdin = child.stdin.as_mut().expect("stdin");
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2025-06-18"}}}}"#
        )
        .expect("write");
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
        )
        .expect("write");
        writeln!(stdin, r#"{{"jsonrpc":"2.0","id":2,"method":"ping"}}"#).expect("write");
        writeln!(stdin, r#"{{"jsonrpc":"2.0","id":3,"method":"tools/list"}}"#).expect("write");
    }
    let out = child.wait_with_output().expect("wait mcp");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stderr={stderr} stdout={stdout}");
    let lines: Vec<serde_json::Value> = stdout
        .lines()
        .map(|l| serde_json::from_str(l).expect("rpc line"))
        .collect();
    assert_eq!(lines.len(), 3, "{stdout}");
    assert_eq!(lines[0]["id"], 1);
    assert_eq!(lines[0]["result"]["serverInfo"]["name"], "zenpie");
    assert_eq!(lines[1]["id"], 2);
    assert_eq!(lines[2]["id"], 3);
    assert!(lines[2]["result"]["tools"].is_array());

    // 临时 API Key 应在退出时被自动清理
    let cfg: serde_json::Value = serde_json::from_slice(
        &std::fs::read(home.path().join("data/gateway.json")).expect("gateway.json"),
    )
    .expect("cfg");
    assert!(
        cfg["api_keys"].as_array().is_some_and(Vec::is_empty),
        "临时 API Key 未清理：{cfg}"
    );

    let (ok, stop_out) = zenpie(&["--home", home_str, "stop"]);
    assert!(ok, "{stop_out}");
    let _ = daemon.wait();
}
