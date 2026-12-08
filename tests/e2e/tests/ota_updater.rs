//! Layer E（`ota-release`）：三平台双进程纯 Rust OTA 原子替换、安全校验与崩溃熔断对账
//! （04-cicd-ota.md §5、06-e2e-testing.md §2.4 `E2E-OTA-002`）。
//!
//! 全部使用进程内本地 `axum` Fake GitHub Releases 服务与临时目录，严禁触碰公网或宿主机真实配置。

#![forbid(unsafe_code)]

use std::fs;
use std::io::Write;
use std::process::Command;

use desktop::daemonctl::{DaemonCtl, DaemonOptions};
use desktop::updater::DesktopUpdater;
use serde_json::json;
use sha2::{Digest, Sha256};
use zenpie_e2e::daemon::{TEST_MASTER_KEY, zenpied_bin};
use zenpie_e2e::upstream::{Reply, Upstream};
use zenpie_x::ota::archive::sha256_file;
use zenpie_x::ota::replace::{apply_manifest_atomic, lock_path_for};
use zenpie_x::ota::{
    AssetFamily, MAX_PENDING_ATTEMPTS, OtaConfig, OtaError, PendingUpdate, UpdateState,
    check_latest, cleanup_previous_binaries, cleanup_stale_stages, download_and_stage, http_client,
    reconcile_pending_update, target_spec,
};

fn hex_sha256(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(64);
    for b in Sha256::digest(bytes) {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn build_archive(is_zip: bool, entries: &[(&str, &[u8])]) -> Vec<u8> {
    if is_zip {
        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut cursor);
            let opts = zip::write::SimpleFileOptions::default();
            for (name, data) in entries {
                zw.start_file(*name, opts).expect("zip start");
                zw.write_all(data).expect("zip write");
            }
            zw.finish().expect("zip finish");
        }
        cursor.into_inner()
    } else {
        let mut buf = Vec::new();
        {
            let gz = flate2::write::GzEncoder::new(&mut buf, flate2::Compression::default());
            let mut tar = tar::Builder::new(gz);
            for (name, data) in entries {
                let mut header = tar::Header::new_gnu();
                header.set_size(data.len() as u64);
                header.set_mode(0o755);
                header.set_cksum();
                tar.append_data(&mut header, *name, *data)
                    .expect("tar append");
            }
            let gz = tar.into_inner().expect("tar finish");
            gz.finish().expect("gz finish");
        }
        buf
    }
}

fn test_ota_config(base_url: &str, family: AssetFamily, current_version: &str) -> OtaConfig {
    let mut cfg = OtaConfig::official(family, current_version);
    cfg.api_base = format!("{base_url}/repos/ZenAppDev/zenpie");
    cfg.download_base = format!("{base_url}/ZenAppDev/zenpie");
    cfg.allow_http_for_tests = true;
    cfg
}

/// E2E-OTA-002：Fake Releases 驱动 `v0.1.0 -> v0.1.1` 双二进制下载、四重 SHA-256 校验、
/// `daemonctl` 排空本地 `zenpied`、平台原子替换（Unix 新 inode / 跨进程排他锁幂等）与启动对账，
/// 全程不触碰本机 Agent 配置。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_ota_002_dual_binary_update_drain_replace_and_reconcile() {
    let (triple, ext) = target_spec(std::env::consts::OS, std::env::consts::ARCH)
        .expect("CI 三平台均为官方受支持目标");
    let is_zip = ext == "zip";
    let suffix = std::env::consts::EXE_SUFFIX;
    let desktop_name = format!("zenpie-desktop{suffix}");
    let daemon_name = format!("zenpied{suffix}");
    let asset_name = format!("zenpie-desktop-v0.1.1-{triple}.{ext}");

    let desktop_v1 = b"#!/bin/sh\necho zenpie-desktop 0.1.0\n";
    let desktop_v2 = b"#!/bin/sh\necho zenpie-desktop 0.1.1\n";
    let daemon_v2 = b"#!/bin/sh\necho zenpied 0.1.1\n";

    // 归档包含白名单双二进制 + 一个非白名单可执行文件（应被静默忽略）
    let archive_bytes = build_archive(
        is_zip,
        &[
            (&format!("zenpie-desktop-v0.1.1/{desktop_name}"), desktop_v2),
            (&format!("zenpie-desktop-v0.1.1/{daemon_name}"), daemon_v2),
            ("zenpie-desktop-v0.1.1/unlisted-helper.exe", b"ignore-me"),
        ],
    );
    let archive_sha = hex_sha256(&archive_bytes);
    let sidecar = format!("{archive_sha}  {asset_name}\n").into_bytes();

    let up = Upstream::start().await;
    let base = up.base_url();
    let dl_path = format!("/ZenAppDev/zenpie/releases/download/v0.1.1/{asset_name}");
    let dl_url = format!("{base}{dl_path}");
    let sha_path = format!("{dl_path}.sha256");

    let asset_name_c = asset_name.clone();
    let dl_url_c = dl_url.clone();
    up.handler("GET", "/repos/ZenAppDev/zenpie/releases/latest", move |_| {
        Some(Reply::json(
            200,
            &json!({
                "tag_name": "v0.1.1",
                "html_url": "https://github.com/ZenAppDev/zenpie/releases/tag/v0.1.1",
                "assets": [
                    { "name": format!("{asset_name_c}.sha256"), "browser_download_url": format!("{dl_url_c}.sha256") },
                    { "name": asset_name_c, "browser_download_url": dl_url_c }
                ]
            }),
        ))
    });
    up.handler("GET", &dl_path, move |_| {
        Some(Reply::bytes(200, archive_bytes.clone()))
    });
    up.handler("GET", &sha_path, move |_| {
        Some(Reply::bytes(200, sidecar.clone()))
    });

    // 独立临时目录：安装目录 + 实例目录 + 沙箱 Agent 配置
    let root = tempfile::tempdir().expect("root");
    let install_dir = root.path().join("bin");
    let instance_home = root.path().join("home");
    let data_dir = instance_home.join("data");
    let agent_cfg_dir = root.path().join("sandbox-user/.claude");
    fs::create_dir_all(&install_dir).expect("install_dir");
    fs::create_dir_all(&data_dir).expect("data_dir");
    fs::create_dir_all(&agent_cfg_dir).expect("agent_cfg_dir");

    let agent_cfg_path = agent_cfg_dir.join("settings.json");
    let agent_cfg_sentinel = br#"{ "userOwned": true, "theme": "graphite" }"#;
    fs::write(&agent_cfg_path, agent_cfg_sentinel).expect("write agent cfg");

    // 安装目录放入 v0.1.0 桌面占位二进制 + 真实可运行的 zenpied 副本
    let installed_desktop = install_dir.join(&desktop_name);
    let installed_daemon = install_dir.join(&daemon_name);
    fs::write(&installed_desktop, desktop_v1).expect("desktop v1");
    fs::copy(zenpied_bin(), &installed_daemon).expect("copy zenpied");

    // 1. 拉起由 daemonctl 托管的本机 zenpied
    let mut opts = DaemonOptions::new(&installed_daemon);
    opts.home = Some(instance_home.clone());
    opts.inference_addr = "127.0.0.1:0".into();
    opts.admin_addr = "127.0.0.1:0".into();
    opts.env = vec![
        ("ZENPIE_MASTER_KEY".into(), TEST_MASTER_KEY.into()),
        ("ZENPIE_NO_UPDATE".into(), "1".into()),
        ("ZENPIE_LOG".into(), "warn".into()),
        ("NO_PROXY".into(), "localhost,127.0.0.1".into()),
        ("no_proxy".into(), "localhost,127.0.0.1".into()),
    ];
    opts.kill_on_drop = true;
    let ctl = DaemonCtl::start(&opts).await.expect("start zenpied");
    assert!(ctl.is_running().await);

    // 2. DesktopUpdater 检查更新、防重入、下载并四重校验暂存
    let cfg = test_ota_config(&base, AssetFamily::Desktop, "0.1.0");
    let mut updater = DesktopUpdater::new(cfg.clone(), data_dir.clone(), installed_desktop.clone())
        .expect("updater");
    assert_eq!(updater.topbar_hint(), None, "空闲时顶栏完全留白");
    assert!(
        !updater.prefs().auto_download,
        "默认不越界：自动下载默认关闭"
    );

    let offer = match updater.check().await.clone() {
        UpdateState::Available(o) => o,
        other => panic!("期望 Available，实际 {other:?}"),
    };
    assert_eq!(offer.version, "0.1.1");
    assert_eq!(updater.topbar_hint().as_deref(), Some("更新可用 v0.1.1"));

    let client = http_client().expect("http");
    let prepared = download_and_stage(&client, &cfg, &offer, &data_dir, &install_dir)
        .await
        .expect("download and stage");
    assert!(prepared.manifest_path.is_file());
    assert_eq!(prepared.manifest.entries.len(), 2);
    assert!(
        !data_dir.join("update/unlisted-helper.exe.pending").exists(),
        "非白名单文件绝不进入暂存"
    );

    // 3. 替换前经 daemonctl 优雅排空本机 zenpied（释放进程句柄与 Windows 文件锁）
    ctl.stop().await.expect("drain zenpied");
    assert!(!DaemonCtl::probe(Some(&instance_home)).await);

    #[cfg(unix)]
    let old_inode = {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(&installed_desktop).expect("meta").ino()
    };

    // 4. 执行真实平台原子替换（Unix 同时实跑生成的 /bin/sh 脱离脚本，验证新 inode mv -f 与自删）
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let script_body = zenpie_x::ota::replace::render_unix_script(
            &prepared.manifest_path,
            &prepared.manifest,
            0,
            false,
        )
        .expect("render unix script");
        let script_path = data_dir.join("update/test-apply.sh");
        fs::write(&script_path, script_body).expect("write script");
        let status = Command::new("/bin/sh")
            .arg(&script_path)
            .status()
            .expect("run sh");
        assert!(status.success(), "Unix 原子替换脚本必须成功退出");
        assert!(!script_path.exists(), "脚本完成后自动清理自身");
        let new_inode = fs::metadata(&installed_desktop).expect("meta").ino();
        assert_ne!(
            old_inode, new_inode,
            "Unix 必须经新 inode 原子 mv 替换，绝不原地覆写代码页"
        );
    }

    // 跨进程排他锁 + 幂等替换校验（Windows 走主路径，Unix 验证与脚本结果幂等兼容）
    apply_manifest_atomic(&prepared.manifest_path, false).expect("atomic apply");
    assert!(lock_path_for(&installed_desktop).exists());
    // 模拟兄弟替换器二次触发：目标已匹配 SHA-256，幂等跳过
    apply_manifest_atomic(&prepared.manifest_path, false).expect("idempotent sibling apply");

    assert_eq!(
        sha256_file(&installed_desktop).expect("sha desktop"),
        hex_sha256(desktop_v2)
    );
    assert_eq!(
        sha256_file(&installed_daemon).expect("sha daemon"),
        hex_sha256(daemon_v2)
    );

    // 5. 新版本启动对账：reconcile_pending_update 返回 Applied("0.1.1") 并清扫暂存
    let stale_temp = root.path().join("tmp-stages");
    fs::create_dir_all(stale_temp.join("zenpie-update-999999-0.1.1")).expect("stale");
    assert_eq!(cleanup_stale_stages(&stale_temp), 1);
    cleanup_previous_binaries(
        &data_dir,
        &[installed_desktop.clone(), installed_daemon.clone()],
    );

    let reconciled =
        reconcile_pending_update(&data_dir, "0.1.1", |_, _| panic!("已生效时不应重新装弹"));
    assert_eq!(reconciled, PendingUpdate::Applied("0.1.1".into()));
    assert!(
        !prepared.manifest_path.exists(),
        "对账成功后清理 manifest.json"
    );

    // 6. 本地 Agent 配置零触碰
    assert_eq!(
        fs::read(&agent_cfg_path).expect("read agent cfg"),
        agent_cfg_sentinel,
        "OTA 升级绝不触碰任何本地 Agent 配置文件"
    );
}

/// E2E-OTA-002（负向与熔断）：校验 URL 篡改拦截、404/500 语义区分、摘要不匹配、
/// 路径穿越、压缩炸弹拦截、CLI `zenpied update check --json` 及 3 次失败熔断。
///
/// 假 Release 用 `v99.0.0`：第 4 步调用的是真实 `zenpied` 二进制（当前版本取自工作区），版本必须严格高于它。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_ota_002_security_gates_cli_and_three_attempt_circuit_breaker() {
    let (triple, ext) = target_spec(std::env::consts::OS, std::env::consts::ARCH).expect("target");
    let is_zip = ext == "zip";
    let asset_name = format!("zenpied-v99.0.0-{triple}.{ext}");
    let client = http_client().expect("http");

    // 1. 404 → Ok(None)；500 → Err(Http)，绝不伪报最新
    let up_404 = Upstream::start().await;
    up_404.handler("GET", "/repos/ZenAppDev/zenpie/releases/latest", |_| {
        Some(Reply::json(404, &json!({"message": "Not Found"})))
    });
    let cfg_404 = test_ota_config(&up_404.base_url(), AssetFamily::Daemon, "0.1.0");
    assert_eq!(check_latest(&client, &cfg_404).await.expect("404 ok"), None);

    let up_500 = Upstream::start().await;
    up_500.handler("GET", "/repos/ZenAppDev/zenpie/releases/latest", |_| {
        Some(Reply::json(500, &json!({"message": "Internal Error"})))
    });
    let cfg_500 = test_ota_config(&up_500.base_url(), AssetFamily::Daemon, "0.1.0");
    assert!(matches!(
        check_latest(&client, &cfg_500).await,
        Err(OtaError::Http(_))
    ));

    // 2. URL 篡改拦截（外链 / query 注入）
    let up_bad_url = Upstream::start().await;
    let asset_c = asset_name.clone();
    up_bad_url.handler("GET", "/repos/ZenAppDev/zenpie/releases/latest", move |_| {
        Some(Reply::json(
            200,
            &json!({
                "tag_name": "v99.0.0",
                "assets": [{
                    "name": asset_c,
                    "browser_download_url": format!("https://evil.example/releases/download/v99.0.0/{asset_c}?x=1")
                }]
            }),
        ))
    });
    let cfg_bad_url = test_ota_config(&up_bad_url.base_url(), AssetFamily::Daemon, "0.1.0");
    assert!(matches!(
        check_latest(&client, &cfg_bad_url).await,
        Err(OtaError::UntrustedUrl(_))
    ));

    // 3. 归档摘要不匹配 & 压缩炸弹上限拦截
    let up_pkg = Upstream::start().await;
    let base = up_pkg.base_url();
    let dl_path = format!("/ZenAppDev/zenpie/releases/download/v99.0.0/{asset_name}");
    let dl_url = format!("{base}{dl_path}");
    let sha_path = format!("{dl_path}.sha256");

    let daemon_name = format!("zenpied{}", std::env::consts::EXE_SUFFIX);
    let bomb_payload = vec![b'Z'; 8192];
    let archive_bytes = build_archive(is_zip, &[(&format!("pkg/{daemon_name}"), &bomb_payload)]);
    let wrong_sidecar = format!("{}  {asset_name}\n", "0".repeat(64)).into_bytes();
    let right_sidecar = format!("{}  {asset_name}\n", hex_sha256(&archive_bytes)).into_bytes();

    let asset_c2 = asset_name.clone();
    let dl_url_c2 = dl_url.clone();
    up_pkg.handler(
        "GET",
        "/repos/ZenAppDev/zenpie/releases/latest",
        move |_| {
            Some(Reply::json(
                200,
                &json!({
                    "tag_name": "v99.0.0",
                    "assets": [{ "name": asset_c2, "browser_download_url": dl_url_c2 }]
                }),
            ))
        },
    );
    up_pkg.handler("GET", &dl_path, move |_| {
        Some(Reply::bytes(200, archive_bytes.clone()))
    });
    up_pkg.handler("GET", &sha_path, move |_| {
        Some(Reply::bytes(200, wrong_sidecar.clone()))
    });

    let root = tempfile::tempdir().expect("root");
    let cfg_pkg = test_ota_config(&base, AssetFamily::Daemon, "0.1.0");
    let offer = check_latest(&client, &cfg_pkg)
        .await
        .expect("check")
        .expect("offer");
    assert!(matches!(
        download_and_stage(&client, &cfg_pkg, &offer, root.path(), root.path()).await,
        Err(OtaError::ChecksumMismatch { .. })
    ));

    // 换上正确归档摘要，但设置小 max_binary_bytes 验证压缩炸弹流式拦截
    let up_bomb = Upstream::start().await;
    let base_b = up_bomb.base_url();
    let dl_url_b = format!("{base_b}{dl_path}");
    let archive_b = build_archive(is_zip, &[(&format!("pkg/{daemon_name}"), &bomb_payload)]);
    let asset_c3 = asset_name.clone();
    let dl_url_c3 = dl_url_b.clone();
    up_bomb.handler(
        "GET",
        "/repos/ZenAppDev/zenpie/releases/latest",
        move |_| {
            Some(Reply::json(
                200,
                &json!({
                    "tag_name": "v99.0.0",
                    "assets": [{ "name": asset_c3, "browser_download_url": dl_url_c3 }]
                }),
            ))
        },
    );
    up_bomb.handler("GET", &dl_path, move |_| {
        Some(Reply::bytes(200, archive_b.clone()))
    });
    up_bomb.handler("GET", &sha_path, move |_| {
        Some(Reply::bytes(200, right_sidecar.clone()))
    });

    let mut cfg_bomb = test_ota_config(&base_b, AssetFamily::Daemon, "0.1.0");
    cfg_bomb.max_binary_bytes = 1024;
    let offer_b = check_latest(&client, &cfg_bomb)
        .await
        .expect("check")
        .expect("offer");
    assert!(matches!(
        download_and_stage(&client, &cfg_bomb, &offer_b, root.path(), root.path()).await,
        Err(OtaError::SizeLimitExceeded { .. })
    ));

    // 4. `zenpied update check --json` CLI 冒烟验证
    let cli_out = Command::new(zenpied_bin())
        .args([
            "update",
            "check",
            "--json",
            "--api-base",
            &cfg_bomb.api_base,
            "--download-base",
            &cfg_bomb.download_base,
        ])
        .output()
        .expect("run zenpied update check");
    assert!(
        cli_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&cli_out.stderr)
    );
    let parsed: serde_json::Value = serde_json::from_slice(&cli_out.stdout).expect("json");
    assert_eq!(parsed["update_available"], true);
    assert_eq!(parsed["offer"]["version"], "99.0.0");

    // 5. MAX_PENDING_ATTEMPTS = 3 熔断对账验证
    let mut cfg_ok = test_ota_config(&base_b, AssetFamily::Daemon, "0.1.0");
    cfg_ok.max_binary_bytes = 64 * 1024;
    let stage_data = root.path().join("circuit-data");
    let stage_bin = root.path().join("circuit-bin");
    fs::create_dir_all(&stage_bin).expect("bin");
    let prepared = download_and_stage(&client, &cfg_ok, &offer_b, &stage_data, &stage_bin)
        .await
        .expect("stage ok");
    for expected_attempt in 1..=MAX_PENDING_ATTEMPTS {
        let state = reconcile_pending_update(&stage_data, "0.1.0", |_, _| Ok(()));
        assert_eq!(state, PendingUpdate::Armed("99.0.0".into()));
        let recorded = fs::read_to_string(stage_data.join("update/attempts")).expect("attempts");
        assert_eq!(recorded.trim(), expected_attempt.to_string());
    }
    let broken = reconcile_pending_update(&stage_data, "0.1.0", |_, _| {
        panic!("达到熔断上限后绝不再装弹")
    });
    assert_eq!(broken, PendingUpdate::None);
    assert!(!prepared.manifest_path.exists());
}
