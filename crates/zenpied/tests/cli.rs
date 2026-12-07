//! `zenpied` 命令行冒烟：调用真实编译出的二进制。

use std::process::Command;
use std::time::{Duration, SystemTime};

use zenpie_host::probe::CrashGuard;

fn zenpied(args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_zenpied"))
        .args(args)
        .output()
        .expect("运行 zenpied");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), text)
}

#[test]
fn version_json_reports_stage() {
    let (ok, out) = zenpied(&["version", "--json"]);
    assert!(ok, "{out}");
    let v: serde_json::Value = serde_json::from_str(&out).expect("json");
    assert_eq!(v["name"], "zenpied");
    assert_eq!(v["stage"], "m0-loader");
}

/// E2E-LOADER-011（CLI 修复入口）：安全模式与隔离的查看、清除、解除。
#[test]
fn safe_mode_status_clear_and_release() {
    let dir = tempfile::tempdir().expect("tempdir");
    let state = dir.path().to_str().expect("utf8");

    let (ok, out) = zenpied(&["safe-mode", "--state-dir", state, "status"]);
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

    let (ok, out) = zenpied(&["safe-mode", "--state-dir", state, "status", "--json"]);
    assert!(ok, "{out}");
    let v: serde_json::Value = serde_json::from_str(&out).expect("json");
    assert!(!v["safe_mode"].is_null(), "{v}");
    assert_eq!(v["quarantined"][0]["plugin_id"], "crashy");

    let (ok, out) = zenpied(&["safe-mode", "--state-dir", state, "clear"]);
    assert!(ok && out.contains("已退出安全模式"), "{out}");
    let (ok, out) = zenpied(&["safe-mode", "--state-dir", state, "release", "crashy"]);
    assert!(ok, "{out}");
    let (ok, out) = zenpied(&["safe-mode", "--state-dir", state, "release", "crashy"]);
    assert!(!ok && out.contains("不在隔离列表"), "{out}");
    let (_, out) = zenpied(&["safe-mode", "--state-dir", state, "status", "--json"]);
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
abi_version = "0.1"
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
    let (ok, out) = zenpied(&["plugins", "list", "--plugins-dir", plugins, "--json"]);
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
