use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use zenpie_core::config::NewPoolKey;
use zenpie_host::{
    Activation, Candidate, Capabilities, Cardinality, Limits, Manifest, ModuleDecl, PluginKind,
    Slot,
};

use super::*;
use crate::gateway::state::PluginRecord;
use crate::gateway::state::test_support::{new_test_gateway, new_test_gateway_local};

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "zenpie-assistants-test-{tag}-{}",
            zenpie_x::unique_stamp()
        ));
        fs::create_dir_all(&dir).expect("create temp test dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write_executable(path: &Path, content: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(path, content).expect("write test executable");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))
            .expect("chmod test executable");
    }
}

fn register_assistant_plugin(
    shared: &Shared,
    id: &str,
    slot: Slot,
    version: &str,
    sha256: &str,
    state: PluginState,
) {
    let manifest = Manifest {
        schema_version: zenpie_host::SCHEMA_VERSION,
        id: id.to_string(),
        name: id.to_string(),
        version: version.to_string(),
        abi_version: "1".to_string(),
        decl_version: None,
        kind: PluginKind::Wasm,
        activation: Activation::Eager,
        repository: "https://github.com/example/test-plugin".to_string(),
        description: "test plugin".to_string(),
        license: None,
        min_host_version: None,
        replaces: Vec::new(),
        modules: vec![ModuleDecl {
            slot,
            name: "default".to_string(),
            cardinality: if slot == Slot::Mcp {
                Cardinality::Exclusive
            } else {
                Cardinality::Multi
            },
        }],
        ui: None,
        capabilities: Capabilities::default(),
        limits: Limits::default(),
    };
    let candidate = Candidate {
        manifest,
        sha256: sha256.to_string(),
        source: "official".to_string(),
    };
    let rec = PluginRecord {
        candidate: Some(candidate),
        rejected_manifest: None,
        rejected_source: None,
        dir: shared.dirs.plugins().join(id),
        state,
        icon_svg: None,
        pinned: false,
        can_rollback: false,
    };
    lock(&shared.plugins).insert(id.to_string(), rec);
}

fn spawn_sleeper() -> Child {
    #[cfg(unix)]
    let mut cmd = {
        let mut c = tokio::process::Command::new("sleep");
        c.arg("30");
        c
    };
    #[cfg(windows)]
    let mut cmd = {
        let mut c = tokio::process::Command::new("cmd");
        c.args(["/C", "ping", "-n", "30", "127.0.0.1"]);
        zenpie_x::process::configure_tokio_no_window(&mut c);
        c
    };
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("spawn sleeper child")
}

#[test]
fn rejects_arbitrary_command_fields() {
    for request in [
        json!({"action":"start","kind":"browser","binary":"other"}),
        json!({"action":"start","kind":"unknown"}),
        json!({"action":"start","kind":"sessions","project":"/stale"}),
        json!({"action":"start","kind":"sessions","sources":["codex"],"keys":{"key_a":"codex"}}),
        json!({"action":"restart","kind":"sessions","sources":["claude"],"agents":["codex"]}),
        json!({"action":"exec","kind":"sessions"}),
        json!({"action":"restart","kind":"sessions","env":{}}),
    ] {
        assert!(zenpie_x::json::from_value::<Request>(request).is_err());
    }
}

#[test]
fn sessions_need_only_explicit_sources() {
    let grant = |kind, sources| {
        let req = json!({"action":"start","kind":"sessions","sources":sources});
        Grant::resolve(
            kind,
            zenpie_x::json::from_value(req).expect("valid IPC fixture"),
        )
    };
    let valid = json!(["codex", "claude", "cursor", "opencode", "kimi"]);
    let allowed = grant(Kind::Sessions, valid.clone()).expect("sources accepted without API keys");
    assert_eq!(
        allowed.sources,
        ["codex", "claude", "cursor", "opencode", "kimi"]
    );
    assert!(matches!(grant(Kind::Browser, valid), Err("invalidRequest")));
    for sources in [
        json!([]),
        json!(["codex", "*"]),
        json!(["cursor", "cursor"]),
        json!(["other"]),
    ] {
        assert_eq!(grant(Kind::Sessions, sources).err(), Some("invalidSources"));
    }
}

#[test]
fn ports_must_be_unprivileged_and_match_settings() {
    let mut config = GatewayConfig::default();
    assert_eq!(Kind::Browser.port(&config), Ok(3697));
    config
        .plugin_settings
        .entry("tools-browser".into())
        .or_default()
        .insert("default".into(), json!({"port":null}));
    assert_eq!(Kind::Browser.port(&config), Ok(3697));
    assert_eq!(Kind::Sessions.port(&config), Ok(3698));
    for (value, expected) in [
        (json!(1023), Err("invalidPort")),
        (json!(65536), Err("invalidPort")),
        (json!("4628"), Ok(4628)),
        (json!(4629), Ok(4629)),
    ] {
        config
            .plugin_settings
            .entry("tools-sessions".into())
            .or_default()
            .insert("default".into(), json!({"port":value}));
        assert_eq!(Kind::Sessions.port(&config), expected);
    }
}

#[test]
fn node_resolution_handles_real_binaries_shims_and_clean_paths() {
    let tmp = TempDir::new("node-bin");
    let exe = format!("node{}", std::env::consts::EXE_SUFFIX);

    let direct_dir = tmp.path().join("nodejs");
    let direct_node = direct_dir.join(&exe);
    write_executable(&direct_node, b"\x7fELF-fake-node-binary");
    let direct = launch::find_node_in_dirs([direct_dir]).expect("resolve direct node");
    assert!(!direct.is_shim);
    assert!(
        !direct.program.to_string_lossy().starts_with(r"\\?\"),
        "resolved path must not keep Windows verbatim prefix"
    );
    assert_eq!(
        direct.program,
        zenpie_x::canonicalize_clean(&direct_node).expect("canonical direct")
    );

    let volta_dir = tmp.path().join(".volta").join("bin");
    let volta_node = volta_dir.join(&exe);
    write_executable(&volta_node, b"MZ-volta-shim");
    let volta = launch::find_node_in_dirs([volta_dir]).expect("resolve volta shim");
    assert!(volta.is_shim);
    assert_eq!(volta.program.file_name(), Some(OsStr::new(&exe)));
    assert!(
        !volta.program.to_string_lossy().starts_with(r"\\?\"),
        "shim path must not keep Windows verbatim prefix"
    );

    let shims_dir = tmp.path().join(".asdf").join("shims");
    let asdf_node = shims_dir.join(&exe);
    write_executable(
        &asdf_node,
        b"#!/usr/bin/env bash\nexec asdf exec node \"$@\"\n",
    );
    let asdf = launch::find_node_in_dirs([shims_dir]).expect("resolve asdf shim");
    assert!(asdf.is_shim);
    assert_eq!(asdf.program, zenpie_x::strip_verbatim_prefix(&asdf_node));

    #[cfg(unix)]
    {
        // Volta multicall 符号链接：必须保留 node 路径，不得规范化为 volta-shim。
        let sym_dir = tmp.path().join("custom-volta");
        let shim_target = sym_dir.join("volta-shim");
        write_executable(&shim_target, b"\x7fELF-volta-shim");
        let sym_node = sym_dir.join("node");
        std::os::unix::fs::symlink(&shim_target, &sym_node).expect("create volta symlink");
        let resolved = launch::find_node_in_dirs([sym_dir]).expect("resolve volta symlink");
        assert!(resolved.is_shim);
        assert_eq!(resolved.program, sym_node);
        assert_ne!(resolved.program.file_name(), Some(OsStr::new("volta-shim")));

        // Homebrew / fnm 等指向真实 node 二进制的符号链接仍归类为非 shim。
        let brew_dir = tmp.path().join("homebrew-bin");
        fs::create_dir_all(&brew_dir).expect("create brew dir");
        let brew_link = brew_dir.join("node");
        std::os::unix::fs::symlink(&direct_node, &brew_link).expect("create brew symlink");
        let resolved = launch::find_node_in_dirs([brew_dir]).expect("resolve brew symlink");
        assert!(!resolved.is_shim);
        assert_eq!(
            resolved.program,
            zenpie_x::canonicalize_clean(&direct_node).expect("canonical brew target")
        );
    }
}

#[test]
fn child_env_allowlist_forwards_platform_dirs_and_blocks_secrets() {
    let fake_env: HashMap<&str, OsString> = HashMap::from([
        ("HOME", OsString::from("/tmp/fake-home")),
        ("USERPROFILE", OsString::from(r"C:\Users\fake")),
        ("APPDATA", OsString::from(r"C:\Users\fake\AppData\Roaming")),
        (
            "LOCALAPPDATA",
            OsString::from(r"C:\Users\fake\AppData\Local"),
        ),
        (
            "XDG_DATA_HOME",
            OsString::from("/tmp/fake-home/.local/share"),
        ),
        ("XDG_CONFIG_HOME", OsString::from("/tmp/fake-home/.config")),
        ("SystemRoot", OsString::from(r"C:\Windows")),
        ("WINDIR", OsString::from(r"C:\Windows")),
        ("TMPDIR", OsString::from("/tmp")),
        ("TEMP", OsString::from(r"C:\Temp")),
        ("TMP", OsString::from(r"C:\Temp")),
        ("LANG", OsString::from("en_US.UTF-8")),
        ("VOLTA_HOME", OsString::from("/tmp/fake-home/.volta")),
        ("ASDF_DIR", OsString::from("/tmp/fake-home/.asdf")),
        ("ASDF_DATA_DIR", OsString::from("/tmp/fake-home/.asdf-data")),
        (
            "MISE_DATA_DIR",
            OsString::from("/tmp/fake-home/.local/share/mise"),
        ),
        (
            "MISE_CONFIG_DIR",
            OsString::from("/tmp/fake-home/.config/mise"),
        ),
        (
            "MISE_CACHE_DIR",
            OsString::from("/tmp/fake-home/.cache/mise"),
        ),
        ("NODENV_ROOT", OsString::from("/tmp/fake-home/.nodenv")),
        ("NODE_OPTIONS", OsString::from("--require=/evil.js")),
        ("HTTP_PROXY", OsString::from("http://127.0.0.1:8888")),
        ("HTTPS_PROXY", OsString::from("http://127.0.0.1:8888")),
        ("ZENPIE_ADMIN_KEY", OsString::from("secret-admin")),
        ("LD_PRELOAD", OsString::from("/evil.so")),
        ("DYLD_INSERT_LIBRARIES", OsString::from("/evil.dylib")),
    ]);
    let lookup = |k: &str| fake_env.get(k).cloned();
    let shim_path = OsStr::new("/usr/bin:/bin");

    let direct: HashMap<&str, OsString> = launch::collect_child_env(false, Some(shim_path), lookup)
        .into_iter()
        .collect();
    for expected in [
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "XDG_DATA_HOME",
        "XDG_CONFIG_HOME",
        "SystemRoot",
        "WINDIR",
        "TMPDIR",
        "TEMP",
        "TMP",
        "LANG",
    ] {
        assert!(direct.contains_key(expected), "missing base env {expected}");
    }
    for omitted in [
        "PATH",
        "VOLTA_HOME",
        "ASDF_DIR",
        "ASDF_DATA_DIR",
        "MISE_DATA_DIR",
        "NODE_OPTIONS",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ZENPIE_ADMIN_KEY",
        "LD_PRELOAD",
        "DYLD_INSERT_LIBRARIES",
    ] {
        assert!(
            !direct.contains_key(omitted),
            "direct node must not inherit {omitted}"
        );
    }

    let shim: HashMap<&str, OsString> = launch::collect_child_env(true, Some(shim_path), lookup)
        .into_iter()
        .collect();
    assert_eq!(shim.get("PATH").map(OsString::as_os_str), Some(shim_path));
    for expected in [
        "APPDATA",
        "LOCALAPPDATA",
        "XDG_DATA_HOME",
        "XDG_CONFIG_HOME",
        "VOLTA_HOME",
        "ASDF_DIR",
        "ASDF_DATA_DIR",
        "MISE_DATA_DIR",
        "MISE_CONFIG_DIR",
        "MISE_CACHE_DIR",
        "NODENV_ROOT",
    ] {
        assert!(shim.contains_key(expected), "missing shim env {expected}");
    }
    for blocked in [
        "NODE_OPTIONS",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ZENPIE_ADMIN_KEY",
        "LD_PRELOAD",
        "DYLD_INSERT_LIBRARIES",
    ] {
        assert!(
            !shim.contains_key(blocked),
            "shim must never inherit {blocked}"
        );
    }
}

#[test]
fn bridge_installed_rejects_missing_and_symlinks() {
    let tmp = TempDir::new("bridge");
    let exe = format!("zenpie-browser-bridge{}", std::env::consts::EXE_SUFFIX);
    let bin_dir = tmp.path().join("bin");
    let binary = bin_dir.join(&exe);
    assert!(!launch::bridge_installed(&binary));

    write_executable(&binary, b"fake-bridge");
    assert!(launch::bridge_installed(&binary));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let non_exec = bin_dir.join("non-exec-bridge");
        fs::write(&non_exec, b"not-executable").expect("write non-exec");
        fs::set_permissions(&non_exec, fs::Permissions::from_mode(0o644)).expect("chmod 644");
        assert!(!launch::bridge_installed(&non_exec));

        let linked_bin = bin_dir.join("linked-bridge");
        std::os::unix::fs::symlink(&binary, &linked_bin).expect("create file symlink");
        assert!(!launch::bridge_installed(&linked_bin));

        let linked_dir = tmp.path().join("linked-bin");
        std::os::unix::fs::symlink(&bin_dir, &linked_dir).expect("create dir symlink");
        assert!(!launch::bridge_installed(&linked_dir.join(&exe)));
    }
}

#[test]
fn pairing_and_save_initial_key_enforce_single_valid_hex_key() {
    let gw = new_test_gateway_local("assistants-pairing");
    let secret = "a".repeat(64);
    let other_secret = "b".repeat(64);

    assert_eq!(pairing(&gw.shared, Kind::Browser), Ok(None));
    assert_eq!(
        launch::save_initial_key(&gw.shared, Kind::Browser, &secret),
        Ok(())
    );
    assert_eq!(pairing(&gw.shared, Kind::Browser), Ok(Some(secret.clone())));

    // 已有密钥时禁止覆盖或新增第二把密钥。
    assert_eq!(
        launch::save_initial_key(&gw.shared, Kind::Browser, &other_secret),
        Err("pairConflict")
    );
    assert_eq!(pairing(&gw.shared, Kind::Browser), Ok(Some(secret)));

    // 非 64 位十六进制密钥视为冲突。
    {
        let mut edit = gw.shared.begin_config_edit("test.bad_key");
        edit.config
            .add_pool_key(
                &gw.shared.key,
                Kind::Sessions.plugin(),
                Kind::Sessions.pool(),
                NewPoolKey {
                    label: "bad",
                    secret: "not-64-hex",
                    weight: 1,
                    priority: 0,
                },
            )
            .expect("add bad key");
        edit.commit().expect("commit bad key");
    }
    assert_eq!(pairing(&gw.shared, Kind::Sessions), Err("pairConflict"));

    // 存在两把密钥时视为冲突。
    {
        let mut edit = gw.shared.begin_config_edit("test.second_key");
        edit.config
            .add_pool_key(
                &gw.shared.key,
                Kind::Browser.plugin(),
                Kind::Browser.pool(),
                NewPoolKey {
                    label: "second",
                    secret: &other_secret,
                    weight: 1,
                    priority: 0,
                },
            )
            .expect("add second key");
        edit.commit().expect("commit second key");
    }
    assert_eq!(pairing(&gw.shared, Kind::Browser), Err("pairConflict"));
}

#[tokio::test]
async fn handle_rejects_headless_and_shutdown_gateways() {
    let headless = new_test_gateway("assistants-headless", false);
    assert_eq!(
        handle(&headless.shared, &json!({"action": "status"})).await,
        Err("localOnly")
    );

    let local = new_test_gateway_local("assistants-shutdown");
    local.shared.request_shutdown();
    assert_eq!(
        handle(&local.shared, &json!({"action": "status"})).await,
        Err("localOnly")
    );
}

#[tokio::test]
async fn handle_status_reports_plugin_version_hub_and_bridge_issues() {
    let gw = new_test_gateway_local("assistants-status");

    let snap = handle(&gw.shared, &json!({"action": "status"}))
        .await
        .expect("status ok");
    assert_eq!(snap["browser"]["issue"], json!("pluginMissing"));
    assert_eq!(snap["sessions"]["issue"], json!("pluginMissing"));

    let digest = "1".repeat(64);
    register_assistant_plugin(
        &gw.shared,
        "tools-sessions",
        Slot::Tools,
        "0.0.1",
        &digest,
        PluginState::Active { instantiated: true },
    );
    let snap = handle(&gw.shared, &json!({"action": "status"}))
        .await
        .expect("status ok");
    assert_eq!(snap["sessions"]["issue"], json!("upgradeRequired"));

    register_assistant_plugin(
        &gw.shared,
        "tools-sessions",
        Slot::Tools,
        "0.0.2",
        &digest,
        PluginState::Active { instantiated: true },
    );
    let snap = handle(&gw.shared, &json!({"action": "status"}))
        .await
        .expect("status ok");
    assert_eq!(snap["sessions"]["issue"], json!("hubInactive"));

    register_assistant_plugin(
        &gw.shared,
        "mcp-hub",
        Slot::Mcp,
        "0.1.0",
        &digest,
        PluginState::Active { instantiated: true },
    );
    register_assistant_plugin(
        &gw.shared,
        "tools-browser",
        Slot::Tools,
        "0.1.0",
        &digest,
        PluginState::Active { instantiated: true },
    );
    let snap = handle(&gw.shared, &json!({"action": "status"}))
        .await
        .expect("status ok");
    assert!(snap["sessions"]["issue"].is_null());
    assert_eq!(snap["browser"]["issue"], json!("bridgeMissing"));

    write_executable(&launch::bridge_path(&gw.shared), b"fake-bridge");
    let snap = handle(&gw.shared, &json!({"action": "status"}))
        .await
        .expect("status ok");
    assert!(snap["browser"]["issue"].is_null());
}

#[tokio::test]
async fn handle_enforces_state_machine_pid_digest_and_authorization_revocation() {
    let gw = new_test_gateway_local("assistants-state-machine");
    let digest = "2".repeat(64);
    let secret = "c".repeat(64);

    register_assistant_plugin(
        &gw.shared,
        "mcp-hub",
        Slot::Mcp,
        "0.1.0",
        &digest,
        PluginState::Active { instantiated: true },
    );
    register_assistant_plugin(
        &gw.shared,
        "tools-browser",
        Slot::Tools,
        "0.1.0",
        &digest,
        PluginState::Active { instantiated: true },
    );
    register_assistant_plugin(
        &gw.shared,
        "tools-sessions",
        Slot::Tools,
        "0.0.2",
        &digest,
        PluginState::Active { instantiated: true },
    );
    launch::save_initial_key(&gw.shared, Kind::Browser, &secret).expect("save browser key");
    launch::save_initial_key(&gw.shared, Kind::Sessions, &secret).expect("save sessions key");

    // 缺少 kind / 未运行时的 Restart、Pair、错 PID Stop / 摘要不匹配 Start。
    assert_eq!(
        handle(&gw.shared, &json!({"action": "start"})).await,
        Err("invalidRequest")
    );
    assert_eq!(
        handle(&gw.shared, &json!({"action": "restart", "kind": "browser"})).await,
        Err("notRunning")
    );
    assert_eq!(
        handle(&gw.shared, &json!({"action": "pair", "kind": "browser"})).await,
        Err("notRunning")
    );
    assert_eq!(
        handle(
            &gw.shared,
            &json!({"action": "stop", "kind": "browser", "pid": 99999})
        )
        .await,
        Err("processChanged")
    );
    assert!(
        handle(&gw.shared, &json!({"action": "stop", "kind": "browser"}))
            .await
            .is_ok()
    );
    assert_eq!(
        handle(
            &gw.shared,
            &json!({"action": "start", "kind": "browser", "digest": "wrong"})
        )
        .await,
        Err("pluginChanged")
    );

    // 注入运行中的 Browser 进程，验证 alreadyRunning、processChanged、Pair 与 Stop。
    let child = spawn_sleeper();
    let pid = child.id().expect("child pid");
    let running = Running {
        child,
        port: 3697,
        digest: digest.clone(),
        pairing_hash: sha256_hex(secret.as_bytes()),
        grant: Grant::default(),
    };
    assert!(still_allowed(&gw.shared, Kind::Browser, &running));
    gw.shared
        .assistants
        .processes
        .lock()
        .await
        .running
        .insert(Kind::Browser, running);

    assert_eq!(
        handle(
            &gw.shared,
            &json!({"action": "start", "kind": "browser", "digest": digest})
        )
        .await,
        Err("alreadyRunning")
    );
    assert_eq!(
        handle(
            &gw.shared,
            &json!({"action": "stop", "kind": "browser", "pid": pid.wrapping_add(1)})
        )
        .await,
        Err("processChanged")
    );
    assert_eq!(
        handle(
            &gw.shared,
            &json!({"action": "pair", "kind": "browser", "pid": pid.wrapping_add(1)})
        )
        .await,
        Err("processChanged")
    );
    let pair = handle(
        &gw.shared,
        &json!({"action": "pair", "kind": "browser", "pid": pid}),
    )
    .await
    .expect("pair ok");
    assert_eq!(pair, json!({"code": secret, "pid": pid}));

    let stopped = handle(
        &gw.shared,
        &json!({"action": "stop", "kind": "browser", "pid": pid}),
    )
    .await
    .expect("stop ok");
    assert_eq!(stopped["browser"]["running"], json!(false));
    assert!(stopped["browser"]["last"].is_null());

    // 验证授权变化（如端口配置变更）时 still_allowed 返回 false 并由 refresh 自动停止。
    let child2 = spawn_sleeper();
    let running2 = Running {
        child: child2,
        port: 3698,
        digest: digest.clone(),
        pairing_hash: sha256_hex(secret.as_bytes()),
        grant: Grant {
            sources: vec!["codex".into()],
        },
    };
    assert!(still_allowed(&gw.shared, Kind::Sessions, &running2));
    gw.shared
        .assistants
        .processes
        .lock()
        .await
        .running
        .insert(Kind::Sessions, running2);

    {
        let mut edit = gw.shared.begin_config_edit("test.port_change");
        edit.config
            .plugin_settings
            .entry("tools-sessions".into())
            .or_default()
            .insert("default".into(), json!({"port": 4698}));
        edit.commit().expect("commit port change");
    }

    let snap = handle(&gw.shared, &json!({"action": "status"}))
        .await
        .expect("status after port change");
    assert_eq!(snap["sessions"]["running"], json!(false));
    assert_eq!(snap["sessions"]["last"], json!("authorizationChanged"));
}
