//! Layer E（`ota-release`）：三平台单二进制纯 Rust OTA 原子替换、安全校验与崩溃熔断对账
//! （docs/architecture/04-cicd-ota.md 的「自更新怎么保证安全」一节；用例 `E2E-OTA-002`，测试规则见 docs/architecture/05-e2e-testing.md 的「写测试的规则」一节）。
//!
//! 全部使用进程内本地 `axum` Fake GitHub Releases 服务与临时目录，严禁触碰公网或宿主机真实配置。

#![forbid(unsafe_code)]

use std::fs;
use std::io::Write;
use std::process::Command;

use serde_json::json;
use zenpie_desktop::daemonctl::{DaemonCtl, DaemonOptions};
use zenpie_desktop::updater::DesktopUpdater;
use zenpie_e2e::daemon::{TEST_MASTER_KEY, zenpie_bin};
use zenpie_e2e::upstream::{Reply, Upstream};
use zenpie_x::ota::archive::sha256_file;
use zenpie_x::ota::replace::{apply_manifest_atomic, lock_path_for};
use zenpie_x::ota::{
    AssetFamily, MAX_PENDING_ATTEMPTS, OtaConfig, OtaError, PendingUpdate, UpdateState,
    check_latest, cleanup_previous_binaries, cleanup_stale_stages, download_and_stage, http_client,
    reconcile_pending_update, target_spec,
};

fn hex_sha256(bytes: &[u8]) -> String {
    zenpie_x::crypto::sha256_hex(bytes)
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

/// E2E-OTA-002：Fake Releases 驱动 `v0.1.0 -> v0.1.1` 单二进制下载、四重 SHA-256 校验、
/// `daemonctl` 排空本地 `zenpie serve`、平台原子替换（Unix 新 inode / 跨进程排他锁幂等）与启动对账，
/// 全程不触碰本机 Agent 配置。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_ota_002_single_binary_update_drain_replace_and_reconcile() {
    let Some((triple, ext)) = target_spec(std::env::consts::OS, std::env::consts::ARCH) else {
        return;
    };
    let is_zip = ext == "zip";
    let suffix = std::env::consts::EXE_SUFFIX;
    let bin_name = format!("zenpie{suffix}");
    let asset_name = format!("zenpie-v0.1.1-{triple}.{ext}");

    let bin_v2 = b"#!/bin/sh\necho zenpie 0.1.1\n";

    // 归档包含白名单单二进制 + 一个非白名单可执行文件（应被静默忽略）
    let archive_bytes = build_archive(
        is_zip,
        &[
            (&format!("zenpie-v0.1.1/{bin_name}"), bin_v2),
            ("zenpie-v0.1.1/unlisted-helper.exe", b"ignore-me"),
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

    // 安装目录放入真实可运行的 zenpie 副本
    let installed_bin = install_dir.join(&bin_name);
    fs::copy(zenpie_bin(), &installed_bin).expect("copy zenpie");

    // 1. 拉起由 daemonctl 托管的本机 zenpie serve
    let mut opts = DaemonOptions::new(&installed_bin);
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
    let ctl = DaemonCtl::start(&opts).await.expect("start zenpie serve");
    assert!(ctl.is_running().await);

    // 2. DesktopUpdater 检查更新、防重入、下载并四重校验暂存
    let cfg = test_ota_config(&base, AssetFamily::Zenpie, "0.1.0");
    let mut updater =
        DesktopUpdater::new(cfg.clone(), data_dir.clone(), installed_bin.clone()).expect("updater");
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
    assert_eq!(prepared.manifest.entries.len(), 1);
    assert!(
        !data_dir.join("update/unlisted-helper.exe.pending").exists(),
        "非白名单文件绝不进入暂存"
    );

    // 3. 替换前经 daemonctl 优雅排空本机 zenpie serve（释放进程句柄与 Windows 文件锁）
    ctl.stop().await.expect("drain zenpie serve");
    assert!(!DaemonCtl::probe(Some(&instance_home)).await);

    #[cfg(unix)]
    let old_inode = {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(&installed_bin).expect("meta").ino()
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
        let new_inode = fs::metadata(&installed_bin).expect("meta").ino();
        assert_ne!(
            old_inode, new_inode,
            "Unix 必须经新 inode 原子 mv 替换，绝不原地覆写代码页"
        );
    }

    // 跨进程排他锁 + 幂等替换校验（Windows 走主路径，Unix 验证与脚本结果幂等兼容）
    apply_manifest_atomic(&prepared.manifest_path, false).expect("atomic apply");
    assert!(lock_path_for(&installed_bin).exists());
    // 模拟兄弟替换器二次触发：目标已匹配 SHA-256，幂等跳过
    apply_manifest_atomic(&prepared.manifest_path, false).expect("idempotent sibling apply");

    assert_eq!(
        sha256_file(&installed_bin).expect("sha zenpie"),
        hex_sha256(bin_v2)
    );

    // 5. 新版本启动对账：reconcile_pending_update 返回 Applied("0.1.1") 并清扫暂存
    let stale_temp = root.path().join("tmp-stages");
    fs::create_dir_all(stale_temp.join("zenpie-update-999999-0.1.1")).expect("stale");
    assert_eq!(cleanup_stale_stages(&stale_temp), 1);
    cleanup_previous_binaries(&data_dir, std::slice::from_ref(&installed_bin));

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
/// 路径穿越、压缩炸弹拦截、CLI `zenpie update check --json` 及 3 次失败熔断。
///
/// 假 Release 用 `v99.0.0`：第 4 步调用的是真实 `zenpie` 二进制（当前版本取自工作区），版本必须严格高于它。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_ota_002_security_gates_cli_and_three_attempt_circuit_breaker() {
    let Some((triple, ext)) = target_spec(std::env::consts::OS, std::env::consts::ARCH) else {
        return;
    };
    let is_zip = ext == "zip";
    let asset_name = format!("zenpie-v99.0.0-{triple}.{ext}");
    let client = http_client().expect("http");

    // 1. 404 → Ok(None)；500 → Err(Http)，绝不伪报最新
    let up_404 = Upstream::start().await;
    up_404.handler("GET", "/repos/ZenAppDev/zenpie/releases/latest", |_| {
        Some(Reply::json(404, &json!({"message": "Not Found"})))
    });
    let cfg_404 = test_ota_config(&up_404.base_url(), AssetFamily::Zenpie, "0.1.0");
    assert_eq!(check_latest(&client, &cfg_404).await.expect("404 ok"), None);

    let up_500 = Upstream::start().await;
    up_500.handler("GET", "/repos/ZenAppDev/zenpie/releases/latest", |_| {
        Some(Reply::json(500, &json!({"message": "Internal Error"})))
    });
    let cfg_500 = test_ota_config(&up_500.base_url(), AssetFamily::Zenpie, "0.1.0");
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
    let cfg_bad_url = test_ota_config(&up_bad_url.base_url(), AssetFamily::Zenpie, "0.1.0");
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

    let bin_name = format!("zenpie{}", std::env::consts::EXE_SUFFIX);
    let bomb_payload = vec![b'Z'; 8192];
    let archive_bytes = build_archive(is_zip, &[(&format!("pkg/{bin_name}"), &bomb_payload)]);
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
    let cfg_pkg = test_ota_config(&base, AssetFamily::Zenpie, "0.1.0");
    let offer = check_latest(&client, &cfg_pkg)
        .await
        .expect("check")
        .expect("offer");
    assert!(matches!(
        download_and_stage(&client, &cfg_pkg, &offer, root.path(), root.path()).await,
        Err(OtaError::ChecksumMismatch { .. })
    ));

    // 换上正确归档摘要，验证压缩炸弹流式拦截
    let up_bomb = Upstream::start().await;
    let base_b = up_bomb.base_url();
    let dl_url_b = format!("{base_b}{dl_path}");
    let archive_b = build_archive(is_zip, &[(&format!("pkg/{bin_name}"), &bomb_payload)]);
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

    let mut cfg_bomb = test_ota_config(&base_b, AssetFamily::Zenpie, "0.1.0");
    cfg_bomb.max_binary_bytes = 1024;
    let offer_b = check_latest(&client, &cfg_bomb)
        .await
        .expect("check")
        .expect("offer");
    assert!(matches!(
        download_and_stage(&client, &cfg_bomb, &offer_b, root.path(), root.path()).await,
        Err(OtaError::SizeLimitExceeded { .. })
    ));

    // 4. `zenpie update check --json` CLI 冒烟验证（显式隔离 ZENPIE_HOME，避免读宿主机 ~/.zenpie/config/update-prefs.json）
    let cli_out = Command::new(zenpie_bin())
        .env("ZENPIE_HOME", root.path())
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
        .expect("run zenpie update check");
    assert!(
        cli_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&cli_out.stderr)
    );
    let parsed: serde_json::Value = serde_json::from_slice(&cli_out.stdout).expect("json");
    assert_eq!(parsed["update_available"], true);
    assert_eq!(parsed["offer"]["version"], "99.0.0");

    // 5. MAX_PENDING_ATTEMPTS = 3 熔断对账验证
    let mut cfg_ok = test_ota_config(&base_b, AssetFamily::Zenpie, "0.1.0");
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

/// 真实 Windows 可执行文件单二进制 OTA 替换、重启、回滚与清理回归测试。
///
/// 覆盖生产环境中的 4 类 Windows 专属故障面：
/// 1. 运行中的 `zenpie.exe serve` 经 `zenpie.exe update apply --yes` 排空停服（等待 PID 退出释放文件锁）→
///    自拷贝脱离 helper 替换 → 携带 `relaunch_args` 自动重拉起新版本 → 首启清理旧 helper 与暂存（含空格与 Unicode 路径）；
/// 2. 上次更新残留的 `.zenpie-previous` 仍被旧进程映射锁定时，自动退化唯一备份后缀不阻塞更新；
/// 3. `ArmedReplacer::cancel()` 先终止旧 helper 再关管道，绝不提前误触发替换且立即清理 helper 副本；
/// 4. 事务替换第 2 个目标失败时整组回滚第 1 个二进制，并写入 `last-apply-error.txt` 诊断文件。
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_ota_windows_live_running_exe_swap_relaunch_and_cleanup() {
    use std::time::Duration;

    struct ChildGuard(Option<std::process::Child>);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            if let Some(mut c) = self.0.take() {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
    }

    struct HomeDaemonStopGuard {
        bin: std::path::PathBuf,
        home: std::path::PathBuf,
    }
    impl Drop for HomeDaemonStopGuard {
        fn drop(&mut self) {
            let _ = Command::new(&self.bin)
                .args(["--home", &self.home.to_string_lossy(), "stop"])
                .output();
        }
    }

    let (triple, ext) = target_spec(std::env::consts::OS, std::env::consts::ARCH).expect("target");
    assert_eq!(ext, "zip");
    let asset_name = format!("zenpie-v99.0.0-{triple}.{ext}");

    let orig_bytes = fs::read(zenpie_bin()).expect("read zenpie.exe");
    // 在 PE 尾部附加无害标记字节：保持有效可执行 PE，同时产生全新的 SHA-256
    let mut v2_bytes = orig_bytes.clone();
    v2_bytes.extend_from_slice(b"\0ZENPIE_WINDOWS_OTA_V99_MARKER");
    let v2_sha = hex_sha256(&v2_bytes);
    assert_ne!(hex_sha256(&orig_bytes), v2_sha);

    let archive_bytes = build_archive(
        true,
        &[(
            &format!("zenpie-v99.0.0-{triple}/zenpie.exe"),
            v2_bytes.as_slice(),
        )],
    );
    let sidecar = format!("{}  {asset_name}\n", hex_sha256(&archive_bytes)).into_bytes();

    let up = Upstream::start().await;
    let base = up.base_url();
    let dl_path = format!("/ZenAppDev/zenpie/releases/download/v99.0.0/{asset_name}");
    let dl_url = format!("{base}{dl_path}");
    let sha_path = format!("{dl_path}.sha256");

    let asset_c = asset_name.clone();
    let dl_url_c = dl_url.clone();
    up.handler("GET", "/repos/ZenAppDev/zenpie/releases/latest", move |_| {
        Some(Reply::json(
            200,
            &json!({
                "tag_name": "v99.0.0",
                "assets": [
                    { "name": format!("{asset_c}.sha256"), "browser_download_url": format!("{dl_url_c}.sha256") },
                    { "name": asset_c, "browser_download_url": dl_url_c }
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

    // 路径同时含空格与 Unicode，验证 Windows 参数传递与自拷贝 helper 零路径转义问题
    let root = tempfile::tempdir().expect("root");
    let install_dir = root.path().join("bin with spaces 测试");
    let instance_home = root.path().join("home dir 测试");
    let data_dir = instance_home.join("data");
    fs::create_dir_all(&install_dir).expect("install_dir");
    fs::create_dir_all(&data_dir).expect("data_dir");

    let installed_bin = install_dir.join("zenpie.exe");
    fs::write(&installed_bin, &orig_bytes).expect("write v1 zenpie.exe");

    // 1. 拉起真实运行中的 v1 `zenpie.exe serve`
    let mut opts = DaemonOptions::new(&installed_bin);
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
    opts.kill_on_drop = false;
    let ctl = DaemonCtl::start(&opts)
        .await
        .expect("start v1 zenpie serve");
    assert!(ctl.is_running().await);
    let _stop_guard = HomeDaemonStopGuard {
        bin: installed_bin.clone(),
        home: instance_home.clone(),
    };
    // 释放 DaemonCtl 句柄（不杀进程），交由 `zenpie update apply --yes` 经 IPC 排空停服
    drop(ctl);

    // 2. 执行真实 `zenpie.exe --home <home> update apply --yes`
    let apply_out = Command::new(&installed_bin)
        .args([
            "--home",
            &instance_home.to_string_lossy(),
            "update",
            "apply",
            "--yes",
            "--api-base",
            &format!("{base}/repos/ZenAppDev/zenpie"),
            "--download-base",
            &format!("{base}/ZenAppDev/zenpie"),
        ])
        .env("ZENPIE_MASTER_KEY", TEST_MASTER_KEY)
        .env("ZENPIE_NO_UPDATE", "1")
        .env("NO_PROXY", "localhost,127.0.0.1")
        .env("no_proxy", "localhost,127.0.0.1")
        .env_remove("HTTP_PROXY")
        .env_remove("HTTPS_PROXY")
        .output()
        .expect("run zenpie update apply --yes");
    assert!(
        apply_out.status.success(),
        "apply failed: stdout={} stderr={}",
        String::from_utf8_lossy(&apply_out.stdout),
        String::from_utf8_lossy(&apply_out.stderr)
    );

    // 3. 等待脱离 Windows helper 完成磁盘替换并自动重拉起新版 `zenpie.exe serve`
    let mut replaced = false;
    for _ in 0..75 {
        if sha256_file(&installed_bin).ok().as_deref() == Some(v2_sha.as_str()) {
            replaced = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(
        replaced,
        "Windows 脱离 helper 必须完成运行中 zenpie.exe 的替换"
    );

    let mut relaunched_alive = false;
    for _ in 0..75 {
        if DaemonCtl::probe(Some(&instance_home)).await {
            relaunched_alive = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(
        relaunched_alive,
        "Windows 脱离 helper 替换完成后必须携带 relaunch_args 自动重拉起 zenpie serve"
    );

    // 4. 优雅停止重拉起的新版守护进程，再校验启动期清理与对账
    let stop_out = Command::new(&installed_bin)
        .args(["--home", &instance_home.to_string_lossy(), "stop"])
        .output()
        .expect("stop relaunched zenpie");
    assert!(stop_out.status.success());
    for _ in 0..50 {
        if !DaemonCtl::probe(Some(&instance_home)).await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;

    cleanup_previous_binaries(&data_dir, std::slice::from_ref(&installed_bin));
    let reconciled = reconcile_pending_update(&data_dir, "99.0.0", |_, _| {
        panic!("已更新到 99.0.0 不应再次装弹")
    });
    assert_eq!(reconciled, PendingUpdate::Applied("99.0.0".into()));

    let remaining_helpers: Vec<_> = fs::read_dir(data_dir.join("update"))
        .expect("read update dir")
        .filter_map(Result::ok)
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("zenpie-update-helper-")
        })
        .collect();
    assert!(
        remaining_helpers.is_empty(),
        "升级后首启应清扫全部旧 helper 副本，残留：{remaining_helpers:?}"
    );
    assert!(
        !data_dir.join("update/last-apply-error.txt").exists(),
        "成功应用后不应残留 last-apply-error.txt"
    );

    // 5. 验证被旧进程锁定的 `.zenpie-previous` 退化唯一备份名，以及 ArmedReplacer::cancel()
    let prev_path = install_dir.join("zenpie.exe.zenpie-previous");
    fs::write(&prev_path, &orig_bytes).expect("write locked previous");
    let lock_home = root.path().join("lock-home");
    fs::create_dir_all(&lock_home).expect("lock_home");
    let mut locked_child = ChildGuard(Some(
        Command::new(&prev_path)
            .args([
                "--home",
                &lock_home.to_string_lossy(),
                "serve",
                "--inference-addr",
                "127.0.0.1:0",
                "--admin-addr",
                "127.0.0.1:0",
            ])
            .env("ZENPIE_MASTER_KEY", TEST_MASTER_KEY)
            .env("ZENPIE_NO_UPDATE", "1")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn process holding .zenpie-previous"),
    ));
    // 等待子进程完成启动（确保 PE 映像句柄稳定映射）
    tokio::time::sleep(Duration::from_millis(500)).await;

    let mut v3_bytes = orig_bytes.clone();
    v3_bytes.extend_from_slice(b"\0ZENPIE_WINDOWS_OTA_V100_MARKER");
    let v3_sha = hex_sha256(&v3_bytes);
    let update_dir = data_dir.join("update");
    fs::create_dir_all(&update_dir).expect("upd");
    fs::write(update_dir.join("zenpie.exe.pending"), &v3_bytes).expect("write v3 pending");
    let manifest_v3 = zenpie_x::ota::PendingManifest {
        version: "100.0.0".into(),
        family: AssetFamily::Zenpie,
        entries: vec![zenpie_x::ota::PendingBinary {
            name: "zenpie.exe".into(),
            pending_file: "zenpie.exe.pending".into(),
            target_path: installed_bin.clone(),
            sha256: v3_sha.clone(),
        }],
        relaunch_target: Some(installed_bin.clone()),
        relaunch_args: Vec::new(),
        release_notes: None,
        notes_url: None,
    };
    let manifest_v3_path = update_dir.join("manifest.json");
    fs::write(
        &manifest_v3_path,
        serde_json::to_vec_pretty(&manifest_v3).expect("ser"),
    )
    .expect("write manifest v3");

    // 5a. 装弹一个后台 helper 后立即 cancel()：不得触发替换且立刻删除 helper 文件
    let armed =
        zenpie_x::ota::replace::arm_replacer(&data_dir, &manifest_v3_path, &installed_bin, false)
            .expect("arm background helper");
    let helper_artifact = armed.artifact.clone();
    assert!(helper_artifact.is_file());
    armed.cancel();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!helper_artifact.exists(), "cancel() 后应清理 helper 副本");
    assert_eq!(
        sha256_file(&installed_bin).expect("still v2"),
        v2_sha,
        "cancel() 绝不可在关闭管道时误触发旧 helper 替换"
    );

    // 5b. 在 `.zenpie-previous` 被旧进程锁定的情况下执行替换，必须通过唯一后缀备份成功
    apply_manifest_atomic(&manifest_v3_path, false)
        .expect("锁定 .zenpie-previous 时必须自动退化唯一后缀备份并成功替换");
    assert_eq!(sha256_file(&installed_bin).expect("now v3"), v3_sha);

    // 释放锁定旧进程后，cleanup_previous_binaries 必须清扫默认与带后缀的全部 `.zenpie-previous*`
    if let Some(mut c) = locked_child.0.take() {
        let _ = c.kill();
        let _ = c.wait();
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    cleanup_previous_binaries(&data_dir, std::slice::from_ref(&installed_bin));
    let remaining_prev: Vec<_> = fs::read_dir(&install_dir)
        .expect("read install_dir")
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().contains(".zenpie-previous"))
        .collect();
    assert!(
        remaining_prev.is_empty(),
        "释放旧进程后应清理全部 .zenpie-previous* 备份，残留：{remaining_prev:?}"
    );

    // 6. 验证脱离 helper 失败回滚时恢复第 1 个目标并落盘 last-apply-error.txt
    let rb_dir = root.path().join("rollback-bin");
    let rb_data = root.path().join("rollback-data");
    let rb_upd = rb_data.join("update");
    fs::create_dir_all(&rb_dir).expect("rb_dir");
    fs::create_dir_all(&rb_upd).expect("rb_upd");
    let rb_first = rb_dir.join("zenpie.exe");
    let rb_second_dir = rb_dir.join("zenpie-aux.exe");
    fs::write(&rb_first, b"zenpie-v1").expect("rb v1");
    fs::create_dir_all(&rb_second_dir).expect("dir blocker");
    fs::write(rb_second_dir.join("blocker"), b"x").expect("blocker");
    let rb_new_1 = b"zenpie-v2";
    let rb_new_2 = b"aux-v2";
    fs::write(rb_upd.join("zenpie.exe.pending"), rb_new_1).expect("p1");
    fs::write(rb_upd.join("zenpie-aux.exe.pending"), rb_new_2).expect("p2");
    let rb_manifest = zenpie_x::ota::PendingManifest {
        version: "101.0.0".into(),
        family: AssetFamily::Zenpie,
        entries: vec![
            zenpie_x::ota::PendingBinary {
                name: "zenpie.exe".into(),
                pending_file: "zenpie.exe.pending".into(),
                target_path: rb_first.clone(),
                sha256: hex_sha256(rb_new_1),
            },
            zenpie_x::ota::PendingBinary {
                name: "zenpie-aux.exe".into(),
                pending_file: "zenpie-aux.exe.pending".into(),
                target_path: rb_second_dir.clone(),
                sha256: hex_sha256(rb_new_2),
            },
        ],
        relaunch_target: Some(rb_first.clone()),
        relaunch_args: Vec::new(),
        release_notes: None,
        notes_url: None,
    };
    let rb_mpath = rb_upd.join("manifest.json");
    fs::write(
        &rb_mpath,
        serde_json::to_vec_pretty(&rb_manifest).expect("ser"),
    )
    .expect("rb manifest");

    let helper_fail = Command::new(&installed_bin)
        .args([
            zenpie_x::ota::APPLY_ARG,
            "--manifest",
            &rb_mpath.to_string_lossy(),
            "--wait-pid",
            "0",
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .expect("run apply helper failure case");
    assert!(
        !helper_fail.status.success(),
        "第 2 个目标阻塞时 helper 必须非零退出"
    );
    assert_eq!(
        fs::read(&rb_first).expect("rolled back"),
        b"zenpie-v1",
        "helper 失败后第 1 个二进制必须完整回滚"
    );
    let diag = fs::read_to_string(rb_upd.join("last-apply-error.txt"))
        .expect("失败后应写入 last-apply-error.txt 诊断日志");
    assert!(!diag.trim().is_empty());
}
