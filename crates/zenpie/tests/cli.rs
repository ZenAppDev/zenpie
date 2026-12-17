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
    assert!(!ok && out.contains("不在异常停用列表中"), "{out}");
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

    // 临时 API Key 应在退出时被自动清理（仅保留首次启动自动签发的 initial-api）
    let cfg: serde_json::Value = serde_json::from_slice(
        &std::fs::read(home.path().join("data/gateway.json")).expect("gateway.json"),
    )
    .expect("cfg");
    let api_keys = cfg["api_keys"].as_array().expect("api_keys array");
    assert!(
        !api_keys.iter().any(|k| {
            k["label"]
                .as_str()
                .is_some_and(|l| l.starts_with("mcp-stdio:"))
        }),
        "临时 API Key 未清理：{cfg}"
    );
    assert_eq!(api_keys.len(), 1, "{cfg}");
    assert_eq!(api_keys[0]["label"], "initial-api");

    let (ok, stop_out) = zenpie(&["--home", home_str, "stop"]);
    assert!(ok, "{stop_out}");
    let _ = daemon.wait();
}

#[test]
fn headless_first_boot_generates_master_key_and_prints_pairing_box_once() {
    use std::io::BufRead;
    use std::process::Stdio;

    let home = tempfile::tempdir().expect("home");
    let home_str = home.path().to_str().expect("utf8");

    let spawn_headless = || {
        let mut child = Command::new(env!("CARGO_BIN_EXE_zenpie"))
            .args([
                "--home",
                home_str,
                "serve",
                "--headless",
                "--inference-addr",
                "127.0.0.1:0",
                "--admin-addr",
                "127.0.0.1:0",
            ])
            .env_remove("ZENPIE_MASTER_KEY")
            .env_remove("ZENPIE_ADMIN_KEY")
            .env("ZENPIE_ENV", "docker-nas")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn headless zenpie");
        let stdout = child.stdout.take().expect("stdout");
        let mut reader = std::io::BufReader::new(stdout);
        let mut line = String::new();
        reader.read_line(&mut line).expect("read ready");
        let v: serde_json::Value = serde_json::from_str(&line).expect("ready json");
        assert_eq!(v["event"], "ready", "{line}");
        child
    };

    // 第 1 次启动：自动生成 master.key + 初始密钥，输出一次连接配对框
    let child1 = spawn_headless();
    assert!(
        home.path().join("data/master.key").is_file(),
        "无头首次启动应自动生成 data/master.key"
    );
    let (ok, stop_out) = zenpie(&["--home", home_str, "stop"]);
    assert!(ok, "{stop_out}");
    let out1 = child1.wait_with_output().expect("wait 1");
    let stderr1 = String::from_utf8_lossy(&out1.stderr);
    assert!(
        stderr1.contains("zenpie://connect?url=http://127.0.0.1:"),
        "首次启动应打印配对 URI：{stderr1}"
    );
    assert!(stderr1.contains("&key=zpa_"), "{stderr1}");
    assert!(stderr1.contains("&api_key=zpk_"), "{stderr1}");
    assert!(stderr1.contains("&name=docker-nas"), "{stderr1}");
    assert!(stderr1.contains("zenpie key pair"), "{stderr1}");
    assert!(stderr1.contains("zenpie key add"), "{stderr1}");

    // 第 2 次启动：已有密钥，不再打印首次启动配对框且不重复创建密钥
    let child2 = spawn_headless();
    let (ok, stop_out) = zenpie(&["--home", home_str, "stop"]);
    assert!(ok, "{stop_out}");
    let out2 = child2.wait_with_output().expect("wait 2");
    let stderr2 = String::from_utf8_lossy(&out2.stderr);
    assert!(
        !stderr2.contains("zenpie://connect?"),
        "二次启动不得重复打印首次配对框：{stderr2}"
    );

    let (ok, list_out) = zenpie(&["--home", home_str, "key", "list", "--json"]);
    assert!(ok, "{list_out}");
    let listed: serde_json::Value = serde_json::from_str(&list_out).expect("list json");
    assert_eq!(listed["admin_keys"].as_array().map(Vec::len), Some(1));
    assert_eq!(listed["api_keys"].as_array().map(Vec::len), Some(1));
}

#[test]
fn key_cli_subcommands_live_ipc_offline_fallback_and_hidden_alias() {
    let (_, help_out) = zenpie(&["--help"]);
    assert!(help_out.contains("key"), "{help_out}");
    assert!(
        !help_out.contains("admin-header"),
        "admin-header 应隐藏为兼容别名：{help_out}"
    );

    let home = tempfile::tempdir().expect("home");
    let mut daemon = spawn_daemon(home.path());
    let home_str = home.path().to_str().expect("utf8");

    let (ok, add_adm) = zenpie(&[
        "--home", home_str, "key", "add", "--admin", "--label", "ops", "--json",
    ]);
    assert!(ok, "{add_adm}");
    let adm: serde_json::Value = serde_json::from_str(&add_adm).expect("adm json");
    assert_eq!(adm["kind"], "admin");
    assert!(adm["secret"].as_str().expect("s").starts_with("zpa_"));
    let ops_id = adm["id"].as_str().expect("id").to_string();

    let (ok, add_api) = zenpie(&[
        "--home", home_str, "key", "add", "--api", "--label", "cursor", "--json",
    ]);
    assert!(ok, "{add_api}");
    let api: serde_json::Value = serde_json::from_str(&add_api).expect("api json");
    assert_eq!(api["kind"], "api");
    assert!(api["secret"].as_str().expect("s").starts_with("zpk_"));
    let cursor_id = api["id"].as_str().expect("id").to_string();

    let (ok, pair_out) = zenpie(&[
        "--home",
        home_str,
        "key",
        "pair",
        "--url",
        "http://192.168.1.50:3626",
        "--label",
        "macbook",
        "--json",
    ]);
    assert!(ok, "{pair_out}");
    let paired: serde_json::Value = serde_json::from_str(&pair_out).expect("pair json");
    assert_eq!(paired["admin_url"], "http://192.168.1.50:3626");
    assert!(
        paired["inference_url"]
            .as_str()
            .is_some_and(|u| u.starts_with("http://192.168.1.50:")),
        "{paired}"
    );
    let uri = paired["pairing_uri"].as_str().expect("uri");
    assert!(
        uri.starts_with("zenpie://connect?url=http://192.168.1.50:3626&key=zpa_"),
        "{uri}"
    );
    assert!(uri.contains("&api_key=zpk_"), "{uri}");

    let (ok, rot_out) = zenpie(&["--home", home_str, "key", "rotate", &cursor_id, "--json"]);
    assert!(ok, "{rot_out}");
    let rotated: serde_json::Value = serde_json::from_str(&rot_out).expect("rot json");
    assert_eq!(rotated["kind"], "api");
    assert_eq!(rotated["replaced_id"], cursor_id);
    assert_ne!(rotated["id"].as_str(), Some(cursor_id.as_str()));
    assert!(rotated["secret"].as_str().expect("s").starts_with("zpk_"));

    let (ok, rm_out) = zenpie(&["--home", home_str, "key", "remove", &ops_id]);
    assert!(ok, "{rm_out}");

    // 隐藏兼容别名 admin-header 仍然可用
    let (ok, alias_out) = zenpie(&["--home", home_str, "admin-header", "list"]);
    assert!(ok, "{alias_out}");
    let alias_list: Vec<serde_json::Value> = serde_json::from_str(&alias_out).expect("alias json");
    assert_eq!(alias_list.len(), 2, "{alias_out}");

    let (ok, stop_out) = zenpie(&["--home", home_str, "stop"]);
    assert!(ok, "{stop_out}");
    let _ = daemon.wait();

    // 网关停止后的离线回退模式
    let (ok, off_add) = zenpie(&[
        "--home",
        home_str,
        "key",
        "add",
        "--api",
        "--label",
        "offline-cli",
        "--json",
    ]);
    assert!(ok, "{off_add}");
    let (ok, off_list) = zenpie(&["--home", home_str, "key", "list", "--json"]);
    assert!(ok, "{off_list}");
    let off_json: serde_json::Value = serde_json::from_str(&off_list).expect("off list");
    assert!(
        off_json["api_keys"]
            .as_array()
            .expect("arr")
            .iter()
            .any(|k| k["label"] == "offline-cli"),
        "{off_list}"
    );

    let (ok, off_pair) = zenpie(&[
        "--home",
        home_str,
        "key",
        "pair",
        "--url",
        "192.168.1.50:3626",
        "--label",
        "offline-nas",
        "--json",
    ]);
    assert!(ok, "{off_pair}");
    let off_paired: serde_json::Value = serde_json::from_str(&off_pair).expect("off pair");
    assert_eq!(off_paired["admin_url"], "http://192.168.1.50:3626");
    assert_eq!(off_paired["inference_url"], "http://192.168.1.50:3625");
}

#[cfg(unix)]
#[test]
fn agent_run_and_env_inject_bypass_and_fallback_transparently() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().expect("tempdir");
    let user_home = tmp.path().join("home");
    let zenpie_home = user_home.join(".zenpie");
    let bin_dir = tmp.path().join("bin");
    std::fs::create_dir_all(zenpie_home.join("data")).expect("mkdir data");
    std::fs::create_dir_all(&bin_dir).expect("mkdir bin");

    // Create a mock agent CLI script that prints its env and args.
    let mock_bin = bin_dir.join("acme");
    std::fs::write(
        &mock_bin,
        "#!/bin/sh\nprintf 'KEY=%s\\nURL=%s\\nARGS=%s\\n' \"$ACME_API_KEY\" \"$ACME_BASE_URL\" \"$*\"\n",
    )
    .expect("write mock bin");
    std::fs::set_permissions(&mock_bin, std::fs::Permissions::from_mode(0o755)).expect("chmod");

    // Write desktop-agent-keys.json + config + agent-launchers.json.
    let cfg_path = user_home.join(".acme/zenpie-settings.json");
    std::fs::create_dir_all(cfg_path.parent().expect("parent")).expect("mkdir cfg");
    std::fs::write(&cfg_path, r#"{"model":"zenpie/demo-model:high"}"#).expect("write cfg");

    std::fs::write(
        zenpie_home.join("data/desktop-agent-keys.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "schema_version": 1,
            "agents": {
                "acme": { "key_id": "k1", "secret": "zpk_live_abc" }
            }
        }))
        .expect("keys json"),
    )
    .expect("write keys");

    std::fs::write(
        zenpie_home.join("data/agent-launchers.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "schema_version": 1,
            "launchers": {
                "acme": {
                    "plugin_id": "agent-acme",
                    "agent_id": "acme",
                    "binary": "acme",
                    "agent_key_id": "acme",
                    "gateway_url": "http://127.0.0.1:3625",
                    "config_path": "~/.acme/zenpie-settings.json",
                    "model_field": "model",
                    "model_flag": "--model",
                    "env": {
                        "ACME_API_KEY": "{key}",
                        "ACME_BASE_URL": "{url}"
                    },
                    "args": ["--settings", "{config}"],
                    "plain_args": ["remote-control", "--remote-control", "-remote-control"]
                }
            }
        }))
        .expect("launchers json"),
    )
    .expect("write launchers");

    let run_with_env = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_zenpie"))
            .args(args)
            .env("HOME", &user_home)
            .env("ZENPIE_HOME", &zenpie_home)
            .env("PATH", &bin_dir)
            .env_remove("ACME_API_KEY")
            .env_remove("ACME_BASE_URL")
            .output()
            .expect("run zenpie agent");
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };

    // 1. Active `agent run` injects env + --settings + --model + user args (including --help).
    let (ok, stdout, stderr) = run_with_env(&["agent", "run", "acme", "-p", "hi", "--help"]);
    assert!(ok, "stderr: {stderr}");
    assert!(stdout.contains("KEY=zpk_live_abc\n"), "{stdout}");
    assert!(stdout.contains("URL=http://127.0.0.1:3625\n"), "{stdout}");
    let expected_args = format!(
        "ARGS=--settings {} --model zenpie/demo-model:high -p hi --help\n",
        cfg_path.display()
    );
    assert!(stdout.contains(&expected_args), "{stdout}");

    // 2. Active `agent env` emits KEY=VALUE + arg= + model_flag= + model=.
    let (ok, env_out, stderr) = run_with_env(&["agent", "env", "acme"]);
    assert!(ok, "stderr: {stderr}");
    assert!(env_out.contains("ACME_API_KEY=zpk_live_abc\n"), "{env_out}");
    assert!(
        env_out.contains("ACME_BASE_URL=http://127.0.0.1:3625\n"),
        "{env_out}"
    );
    assert!(env_out.contains("arg=--settings\n"), "{env_out}");
    assert!(
        env_out.contains("model=zenpie/demo-model:high\n"),
        "{env_out}"
    );

    // 3. `plain_args` bypasses injection completely.
    let (ok, bypass_out, stderr) = run_with_env(&["agent", "run", "acme", "--remote-control"]);
    assert!(ok, "stderr: {stderr}");
    assert_eq!(bypass_out, "KEY=\nURL=\nARGS=--remote-control\n");

    // 4. Removing config file transparently execs unmodified native binary and silences `agent env`.
    std::fs::remove_file(&cfg_path).expect("remove cfg");
    let (ok, fallback_out, stderr) = run_with_env(&["agent", "run", "acme", "-p", "hi"]);
    assert!(ok, "stderr: {stderr}");
    assert_eq!(fallback_out, "KEY=\nURL=\nARGS=-p hi\n");

    let (ok, empty_env, stderr) = run_with_env(&["agent", "env", "acme"]);
    assert!(ok, "stderr: {stderr}");
    assert!(empty_env.is_empty(), "{empty_env}");
}
