use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::Ordering;

use crate::crypto::sha256_hex as sha256_bytes;

use super::*;
use archive::{extract_verified_binaries, parse_checksum_sidecar};
use replace::{apply_manifest_atomic, lock_path_for};

#[test]
fn target_spec_supports_macos_windows_and_linux_musl() {
    assert_eq!(
        target_spec("macos", "aarch64"),
        Some(("aarch64-apple-darwin", "tar.gz"))
    );
    assert_eq!(
        target_spec("windows", "x86_64"),
        Some(("x86_64-pc-windows-msvc", "zip"))
    );
    assert_eq!(
        target_spec("windows", "aarch64"),
        Some(("aarch64-pc-windows-msvc", "zip"))
    );
    assert_eq!(
        target_spec("linux", "x86_64"),
        Some(("x86_64-unknown-linux-musl", "tar.gz"))
    );
    assert_eq!(
        target_spec("linux", "aarch64"),
        Some(("aarch64-unknown-linux-musl", "tar.gz"))
    );
    assert_eq!(target_spec("linux", "arm"), None);
    assert_eq!(target_spec("macos", "x86_64"), None);
}

#[test]
fn semver_parsing_and_ordering() {
    let v012 = SemVer::parse("v0.1.2").expect("v0.1.2");
    assert_eq!(
        v012,
        SemVer {
            major: 0,
            minor: 1,
            patch: 2,
            prerelease: vec![],
        }
    );
    assert!(!v012.is_prerelease());
    assert_eq!(v012.to_string(), "0.1.2");
    assert_eq!(v012.macos_bundle_version(), "0.1.2");

    let rc1 = SemVer::parse("v0.1.0-rc.1").expect("rc.1");
    let rc2 = SemVer::parse("0.1.0-rc.2").expect("rc.2");
    let rc10 = SemVer::parse("0.1.0-rc.10").expect("rc.10");
    let stable = SemVer::parse("0.1.0").expect("0.1.0");
    assert!(rc1.is_prerelease());
    assert_eq!(rc1.to_string(), "0.1.0-rc.1");
    assert_eq!(rc1.macos_bundle_version(), "0.1.0.1");
    assert_eq!(rc10.macos_bundle_version(), "0.1.0.10");
    assert!(rc1 < rc2);
    assert!(rc2 < rc10, "数字预发布段必须按数值比较而非字典序");
    assert!(rc10 < stable, "正式版必须大于同基线任何预发布版");
    assert!(SemVer::parse("0.1.10") > SemVer::parse("0.1.2"));

    for bad in [
        "0.1",
        "01.0.0",
        "0.1.0-",
        "0.1.0-rc.01",
        "0.1.0-rc.",
        "0.1.0+build.1",
        "0.1.0-rc..1",
    ] {
        assert_eq!(SemVer::parse(bad), None, "must reject {bad}");
    }
}

#[test]
fn download_url_whitelist_rejects_tampering() {
    let base = "https://github.com/ZenAppDev/zenpie";
    let tag = "v0.1.2";
    let name = "zenpie-v0.1.2-aarch64-apple-darwin.tar.gz";
    let ok = format!("{base}/releases/download/{tag}/{name}");
    validate_download_url(base, tag, name, &ok, false).expect("exact match");

    for bad in [
        format!("http://github.com/ZenAppDev/zenpie/releases/download/{tag}/{name}"),
        format!("{ok}?token=1"),
        format!("{ok}#frag"),
        format!("{ok}%20"),
        format!("{base}/releases/download/{tag}/../{name}"),
        format!("https://evil.example/releases/download/{tag}/{name}"),
    ] {
        assert!(
            validate_download_url(base, tag, name, &bad, false).is_err(),
            "must reject {bad}"
        );
    }
}

#[test]
fn checksum_sidecar_validation() {
    let hex = "a".repeat(64);
    assert_eq!(
        parse_checksum_sidecar(
            format!("{hex}  zenpie.tar.gz\n").as_bytes(),
            Some("zenpie.tar.gz")
        )
        .expect("valid"),
        hex
    );
    assert!(parse_checksum_sidecar(b"not-hex  zenpie.tar.gz", None).is_err());
    assert!(
        parse_checksum_sidecar(
            format!("{hex}  other.tar.gz").as_bytes(),
            Some("zenpie.tar.gz")
        )
        .is_err()
    );
}

#[test]
fn shell_quote_keeps_metacharacters_literal() {
    let tricky = "/tmp/a'b $HOME `id` \"x\"";
    let quoted = crate::shell_wrapper::posix_single_quote(tricky);
    assert_eq!(quoted, "'/tmp/a'\\''b $HOME `id` \"x\"'");
}

#[test]
fn tar_gz_rejects_traversal_symlink_and_bomb() {
    let dir = tempfile::tempdir().expect("tempdir");

    let trav = dir.path().join("trav.tar.gz");
    {
        let gz = flate2::write::GzEncoder::new(
            File::create(&trav).expect("create"),
            flate2::Compression::default(),
        );
        let mut tar = tar::Builder::new(gz);
        let mut header = tar::Header::new_gnu();
        header.set_size(4);
        header.set_cksum();
        let raw = header.as_gnu_mut().expect("gnu");
        raw.name[..9].copy_from_slice(b"../zenpie");
        header.set_cksum();
        tar.append(&header, &b"evil"[..]).expect("append");
        tar.finish().expect("finish");
    }
    assert!(
        extract_verified_binaries(
            &trav,
            false,
            AssetFamily::Zenpie,
            "macos",
            &dir.path().join("out1"),
            1024
        )
        .is_err()
    );

    let sym = dir.path().join("sym.tar.gz");
    {
        let gz = flate2::write::GzEncoder::new(
            File::create(&sym).expect("create"),
            flate2::Compression::default(),
        );
        let mut tar = tar::Builder::new(gz);
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Symlink);
        header.set_size(0);
        tar.append_link(&mut header, "zenpie", "/etc/passwd")
            .expect("link");
        tar.finish().expect("finish");
    }
    assert!(
        extract_verified_binaries(
            &sym,
            false,
            AssetFamily::Zenpie,
            "macos",
            &dir.path().join("out2"),
            1024
        )
        .is_err()
    );

    let bomb = dir.path().join("bomb.tar.gz");
    {
        let gz = flate2::write::GzEncoder::new(
            File::create(&bomb).expect("create"),
            flate2::Compression::default(),
        );
        let mut tar = tar::Builder::new(gz);
        let data = vec![b'A'; 4096];
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        tar.append_data(&mut header, "pkg/zenpie", &data[..])
            .expect("append");
        tar.finish().expect("finish");
    }
    assert!(matches!(
        extract_verified_binaries(
            &bomb,
            false,
            AssetFamily::Zenpie,
            "macos",
            &dir.path().join("out3"),
            1024
        ),
        Err(OtaError::SizeLimitExceeded { .. })
    ));
}

#[test]
fn zip_extracts_whitelist_and_rejects_bomb() {
    let dir = tempfile::tempdir().expect("tempdir");
    let zip_path = dir.path().join("suite.zip");
    {
        let mut zw = zip::ZipWriter::new(File::create(&zip_path).expect("create"));
        let opts = zip::write::SimpleFileOptions::default();
        zw.start_file("zenpie/zenpie.exe", opts).expect("start");
        zw.write_all(b"zenpie-v2").expect("write");
        zw.start_file("zenpie/extra.exe", opts).expect("start");
        zw.write_all(b"ignored-extra").expect("write");
        zw.finish().expect("finish");
    }
    let out_dir = dir.path().join("out");
    let bins = extract_verified_binaries(
        &zip_path,
        true,
        AssetFamily::Zenpie,
        "windows",
        &out_dir,
        1024,
    )
    .expect("extract");
    assert_eq!(bins.len(), 1);
    assert_eq!(bins[0].name, "zenpie.exe");
    assert!(!out_dir.join("extra.exe").exists(), "非白名单文件不得解压");

    let bomb_out = dir.path().join("out2");
    assert!(matches!(
        extract_verified_binaries(
            &zip_path,
            true,
            AssetFamily::Zenpie,
            "windows",
            &bomb_out,
            5
        ),
        Err(OtaError::SizeLimitExceeded { .. })
    ));
    assert!(
        !bomb_out.join("zenpie.exe").exists(),
        "超限解压文件在 Windows 上也必须被删除，不得因句柄未关闭残留"
    );
}

#[test]
fn parse_apply_args_os_preserves_spaces_and_unicode_paths() {
    let path = PathBuf::from(r"C:\Users\测试 用户\ZenPie App\update\manifest.json");
    let parsed = replace::parse_apply_args_os([
        std::ffi::OsStr::new("zenpie-update-helper.exe"),
        std::ffi::OsStr::new(APPLY_ARG),
        std::ffi::OsStr::new("--manifest"),
        path.as_os_str(),
        std::ffi::OsStr::new("--wait-pid"),
        std::ffi::OsStr::new("4242"),
        std::ffi::OsStr::new("--relaunch"),
    ])
    .expect("ok")
    .expect("some");
    assert_eq!(parsed.manifest, path);
    assert_eq!(parsed.wait_pids, vec![4242]);
    assert!(parsed.relaunch);
}

#[test]
fn parse_apply_args_os_skips_invocations_without_apply_flag() {
    assert_eq!(
        replace::parse_apply_args_os(["zenpie", "--version"]).expect("ok"),
        None
    );
}

#[test]
fn tasklist_csv_matches_exact_pid_column_only() {
    let running = "\"zenpie.exe\",\"26344\",\"Console\",\"1\",\"86,916 K\"\r\n";
    assert!(replace::parse_tasklist_csv_has_pid(running, 26344));
    assert!(!replace::parse_tasklist_csv_has_pid(running, 1));
    assert!(!replace::parse_tasklist_csv_has_pid(running, 2634));
    assert!(!replace::parse_tasklist_csv_has_pid(
        "INFO: No tasks are running which match the specified criteria.\r\n",
        26344
    ));
    assert!(!replace::parse_tasklist_csv_has_pid(
        "信息: 没有运行的任务匹配指定标准。\r\n",
        26344
    ));
}

#[test]
fn atomic_replace_rolls_back_when_target_fails() {
    let dir = tempfile::tempdir().expect("tempdir");
    let bin_dir = dir.path().join("bin");
    let update_dir = dir.path().join("data/update");
    fs::create_dir_all(&bin_dir).expect("bin");
    fs::create_dir_all(&update_dir).expect("upd");

    let primary = bin_dir.join("zenpie.exe");
    let blocked = bin_dir.join("blocked.exe");
    fs::write(&primary, b"zenpie-v1").expect("w1");
    fs::create_dir(&blocked).expect("dir blocker");
    fs::write(blocked.join("occupied"), b"block").expect("occupied");

    let p_new = b"zenpie-v2";
    let b_new = b"blocked-v2";
    fs::write(update_dir.join("zenpie.exe.pending"), p_new).expect("p1");
    fs::write(update_dir.join("blocked.exe.pending"), b_new).expect("p2");

    let manifest = PendingManifest {
        version: "0.0.2".into(),
        family: AssetFamily::Zenpie,
        entries: vec![
            PendingBinary {
                name: "zenpie.exe".into(),
                pending_file: "zenpie.exe.pending".into(),
                target_path: primary.clone(),
                sha256: sha256_bytes(p_new),
            },
            PendingBinary {
                name: "blocked.exe".into(),
                pending_file: "blocked.exe.pending".into(),
                target_path: blocked.clone(),
                sha256: sha256_bytes(b_new),
            },
        ],
        relaunch_target: Some(primary.clone()),
        relaunch_args: vec!["--gui".into()],
        release_notes: None,
        notes_url: None,
    };
    let mpath = update_dir.join("manifest.json");
    fs::write(&mpath, crate::json::to_vec(&manifest).expect("ser")).expect("m");

    assert!(apply_manifest_atomic(&mpath, false).is_err());
    assert_eq!(
        fs::read(&primary).expect("rolled back"),
        b"zenpie-v1",
        "替换失败时目标二进制必须回滚到旧版本"
    );
    assert!(
        !bin_dir.join("zenpie.exe.zenpie-incoming").exists(),
        "回滚后应清理残留的 .zenpie-incoming"
    );
}

#[test]
fn cleanup_previous_binaries_removes_suffixed_backups_and_respects_lock() {
    let dir = tempfile::tempdir().expect("tempdir");
    let bin_dir = dir.path().join("bin");
    let data_dir = dir.path().join("data");
    let update_dir = data_dir.join("update");
    fs::create_dir_all(&bin_dir).expect("bin");
    fs::create_dir_all(&update_dir).expect("upd");

    let target = bin_dir.join("zenpie.exe");
    fs::write(&target, b"cur").expect("cur");
    let prev = bin_dir.join("zenpie.exe.zenpie-previous");
    let prev_alt = bin_dir.join("zenpie.exe.zenpie-previous.123-456-0");
    let inc = bin_dir.join("zenpie.exe.zenpie-incoming");
    let helper = update_dir.join("zenpie-update-helper-123-456-0.exe");
    fs::write(&prev, b"old1").expect("p1");
    fs::write(&prev_alt, b"old2").expect("p2");
    fs::write(&inc, b"inc").expect("inc");
    fs::write(&helper, b"helper").expect("helper");

    let lock_path = lock_path_for(&target);
    let lock_file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .expect("open lock");
    lock_file.lock().expect("lock");
    cleanup_previous_binaries(&data_dir, std::slice::from_ref(&target));
    assert!(prev.exists() && prev_alt.exists() && inc.exists() && helper.exists());

    drop(lock_file);
    cleanup_previous_binaries(&data_dir, std::slice::from_ref(&target));
    assert!(!prev.exists());
    assert!(!prev_alt.exists());
    assert!(!inc.exists());
    assert!(!helper.exists());
}

#[test]
fn atomic_replace_is_idempotent_and_renders_unix_script() {
    let dir = tempfile::tempdir().expect("tempdir");
    let bin_dir = dir.path().join("bin");
    let update_dir = dir.path().join("data/update");
    fs::create_dir_all(&bin_dir).expect("bin");
    fs::create_dir_all(&update_dir).expect("upd");

    let binary = bin_dir.join("zenpie");
    fs::write(&binary, b"zenpie-v1").expect("w1");

    let b_new = b"zenpie-v2";
    fs::write(update_dir.join("zenpie.pending"), b_new).expect("p1");

    let manifest = PendingManifest {
        version: "0.0.2".into(),
        family: AssetFamily::Zenpie,
        entries: vec![PendingBinary {
            name: "zenpie".into(),
            pending_file: "zenpie.pending".into(),
            target_path: binary.clone(),
            sha256: sha256_bytes(b_new),
        }],
        relaunch_target: Some(binary.clone()),
        relaunch_args: vec!["--home".into(), "/tmp/a b".into(), "serve".into()],
        release_notes: None,
        notes_url: None,
    };
    let mpath = update_dir.join("manifest.json");
    fs::write(&mpath, crate::json::to_vec(&manifest).expect("ser")).expect("m");

    apply_manifest_atomic(&mpath, false).expect("apply 1");
    assert_eq!(fs::read(&binary).expect("r1"), b_new);
    assert!(lock_path_for(&binary).exists(), "排他锁文件永不 unlink");

    fs::remove_file(update_dir.join("zenpie.pending")).expect("rm");
    apply_manifest_atomic(&mpath, false).expect("idempotent");
}

#[test]
fn reconcile_circuit_breaks_after_three_attempts() {
    let dir = tempfile::tempdir().expect("tempdir");
    let data_dir = dir.path().join("data");
    let update_dir = data_dir.join("update");
    fs::create_dir_all(&update_dir).expect("upd");
    let payload = b"new-bin";
    fs::write(update_dir.join("zenpie.pending"), payload).expect("p");
    let manifest = PendingManifest {
        version: "0.0.2".into(),
        family: AssetFamily::Zenpie,
        entries: vec![PendingBinary {
            name: "zenpie".into(),
            pending_file: "zenpie.pending".into(),
            target_path: dir.path().join("zenpie"),
            sha256: sha256_bytes(payload),
        }],
        relaunch_target: None,
        relaunch_args: Vec::new(),
        release_notes: None,
        notes_url: None,
    };
    fs::write(
        update_dir.join("manifest.json"),
        crate::json::to_vec(&manifest).expect("ser"),
    )
    .expect("m");

    for attempt in 1..=3 {
        let r = reconcile_pending_update(&data_dir, "0.0.1", |_, _| Ok(()));
        assert_eq!(r, PendingUpdate::Armed("0.0.2".into()));
        assert_eq!(
            fs::read_to_string(update_dir.join("attempts")).expect("att"),
            attempt.to_string()
        );
    }
    let r = reconcile_pending_update(&data_dir, "0.0.1", |_, _| Ok(()));
    assert_eq!(r, PendingUpdate::None);
    assert!(!update_dir.join("manifest.json").exists());
}

#[test]
fn reconcile_applied_cleans_staging() {
    let dir = tempfile::tempdir().expect("tempdir");
    let data_dir = dir.path().join("data");
    let update_dir = data_dir.join("update");
    fs::create_dir_all(&update_dir).expect("upd");
    let manifest = PendingManifest {
        version: "0.0.2".into(),
        family: AssetFamily::Zenpie,
        entries: vec![],
        relaunch_target: None,
        relaunch_args: Vec::new(),
        release_notes: None,
        notes_url: None,
    };
    fs::write(
        update_dir.join("manifest.json"),
        crate::json::to_vec(&manifest).expect("ser"),
    )
    .expect("m");
    assert_eq!(
        reconcile_pending_update(&data_dir, "0.0.2", |_, _| Ok(())),
        PendingUpdate::Applied("0.0.2".into())
    );
    assert!(!update_dir.join("manifest.json").exists());
}

async fn spawn_mock_http_server<F>(
    handler: F,
) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>)
where
    F: Fn(&str, Option<&str>) -> (u16, Option<&'static str>, String) + Send + Sync + 'static,
{
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let hits_bg = std::sync::Arc::clone(&hits);
    let handler = std::sync::Arc::new(handler);
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let hits_req = std::sync::Arc::clone(&hits_bg);
            let handler_req = std::sync::Arc::clone(&handler);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                hits_req.fetch_add(1, Ordering::SeqCst);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                let if_none_match = req.lines().skip(1).find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    k.trim()
                        .eq_ignore_ascii_case("if-none-match")
                        .then(|| v.trim().to_string())
                });
                let (status, etag, body) = handler_req(path, if_none_match.as_deref());
                let reason = match status {
                    200 => "OK",
                    304 => "Not Modified",
                    404 => "Not Found",
                    _ => "Error",
                };
                let mut resp = format!("HTTP/1.1 {status} {reason}\r\n");
                if let Some(tag) = etag {
                    resp.push_str(&format!("ETag: {tag}\r\n"));
                }
                resp.push_str(&format!(
                    "Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                ));
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });
    (format!("http://{addr}"), hits)
}

fn direct_ota_client() -> reqwest::Client {
    let cfg = crate::proxy::NetworkConfig {
        default_target: crate::proxy::ProxyTarget::Direct,
        ..crate::proxy::NetworkConfig::default()
    };
    http_client_with_network_config(&[], &cfg).expect("direct client")
}

fn make_release_json(
    base: &str,
    tag: &str,
    draft: bool,
    prerelease: bool,
    asset_name: &str,
) -> serde_json::Value {
    serde_json::json!({
        "tag_name": tag,
        "draft": draft,
        "prerelease": prerelease,
        "html_url": format!("{base}/releases/tag/{tag}"),
        "assets": [{
            "name": asset_name,
            "browser_download_url": format!("{base}/releases/download/{tag}/{asset_name}")
        }]
    })
}

#[tokio::test]
async fn stable_channel_is_default_for_0x_and_ignores_prereleases() {
    let asset_002_rc1 = "zenpie-v0.0.2-rc.1-x86_64-pc-windows-msvc.zip";
    let asset_002 = "zenpie-v0.0.2-x86_64-pc-windows-msvc.zip";
    let (base, hits) = spawn_mock_http_server(move |path, _| {
        let dl_base = "http://downloads.local/ZenAppDev/zenpie";
        if path.ends_with("/releases/latest") {
            return (404, None, r#"{"message":"Not Found"}"#.into());
        }
        if path.ends_with("/releases?per_page=20") {
            let payload = serde_json::json!([
                make_release_json(dl_base, "v0.1.0", true, true, asset_002),
                make_release_json(dl_base, "v0.0.2-rc.1", false, true, asset_002_rc1),
                make_release_json(dl_base, "v0.0.2", false, true, asset_002),
            ]);
            return (200, None, payload.to_string());
        }
        (404, None, "{}".into())
    })
    .await;

    let mut cfg = OtaConfig::official(AssetFamily::Zenpie, "0.0.1");
    assert_eq!(
        cfg.channel,
        UpdateChannel::Stable,
        "0.x 默认必须走稳定版通道"
    );
    cfg.api_base = format!("{base}/repos/ZenAppDev/zenpie");
    cfg.download_base = "http://downloads.local/ZenAppDev/zenpie".into();
    cfg.os = "windows".into();
    cfg.arch = "x86_64".into();
    cfg.allow_http_for_tests = true;

    let client = direct_ota_client();
    assert_eq!(
        check_latest(&client, &cfg).await.expect("stable check ok"),
        None,
        "Stable 通道在无正式 Latest 时绝不回退拉取预发布"
    );
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    cfg.channel = UpdateChannel::Prerelease;
    let offer = check_latest(&client, &cfg)
        .await
        .expect("prerelease check ok")
        .expect("must detect highest non-draft release");
    assert_eq!(offer.version, "0.0.2");
    assert!(offer.is_prerelease);
}

#[tokio::test]
async fn prerelease_channel_tracks_rc_progression_and_graduates_to_stable() {
    let asset_rc1 = "zenpie-v0.0.4-rc.1-x86_64-pc-windows-msvc.zip";
    let asset_rc2 = "zenpie-v0.0.4-rc.2-x86_64-pc-windows-msvc.zip";
    let asset_004 = "zenpie-v0.0.4-x86_64-pc-windows-msvc.zip";
    let graduated = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let graduated_srv = std::sync::Arc::clone(&graduated);
    let (base, _) = spawn_mock_http_server(move |path, _| {
        let dl_base = "http://downloads.local/ZenAppDev/zenpie";
        if path.ends_with("/releases?per_page=20") {
            let mut items = Vec::new();
            if graduated_srv.load(Ordering::SeqCst) {
                items.push(make_release_json(
                    dl_base, "v0.0.4", false, false, asset_004,
                ));
            }
            items.push(make_release_json(
                dl_base,
                "v0.0.4-rc.2",
                false,
                true,
                asset_rc2,
            ));
            items.push(make_release_json(
                dl_base,
                "v0.0.4-rc.1",
                false,
                true,
                asset_rc1,
            ));
            return (200, None, serde_json::Value::Array(items).to_string());
        }
        (404, None, "{}".into())
    })
    .await;

    let client = direct_ota_client();
    let mut cfg_rc = OtaConfig::official(AssetFamily::Zenpie, "0.0.4-rc.1")
        .with_channel(UpdateChannel::Prerelease);
    cfg_rc.api_base = format!("{base}/repos/ZenAppDev/zenpie");
    cfg_rc.download_base = "http://downloads.local/ZenAppDev/zenpie".into();
    cfg_rc.os = "windows".into();
    cfg_rc.arch = "x86_64".into();
    cfg_rc.allow_http_for_tests = true;

    let offer_rc2 = check_latest(&client, &cfg_rc)
        .await
        .expect("rc check ok")
        .expect("must detect 0.0.4-rc.2");
    assert_eq!(offer_rc2.version, "0.0.4-rc.2");
    assert_eq!(offer_rc2.tag, "v0.0.4-rc.2");
    assert!(offer_rc2.is_prerelease);

    graduated.store(true, Ordering::SeqCst);

    let mut cfg_stable =
        OtaConfig::official(AssetFamily::Zenpie, "0.0.4-rc.1").with_channel(UpdateChannel::Stable);
    cfg_stable.api_base = format!("{base}/repos/ZenAppDev/zenpie");
    cfg_stable.download_base = "http://downloads.local/ZenAppDev/zenpie".into();
    cfg_stable.os = "windows".into();
    cfg_stable.arch = "x86_64".into();
    cfg_stable.allow_http_for_tests = true;

    let offer_stable = check_latest(&client, &cfg_stable)
        .await
        .expect("stable check ok")
        .expect("rc.1 must graduate to formal 0.0.4");
    assert_eq!(offer_stable.version, "0.0.4");
    assert!(!offer_stable.is_prerelease);
}

#[tokio::test]
async fn stable_1x_ignores_prereleases_by_default_and_honors_opt_in() {
    let asset_101_rc1 = "zenpie-v1.0.1-rc.1-x86_64-pc-windows-msvc.zip";
    let (base, _) = spawn_mock_http_server(move |path, _| {
        if path.ends_with("/releases/latest") {
            return (404, None, r#"{"message":"Not Found"}"#.into());
        }
        if path.ends_with("/releases?per_page=20") {
            let dl_base = "http://downloads.local/ZenAppDev/zenpie";
            let payload = serde_json::json!([make_release_json(
                dl_base,
                "v1.0.1-rc.1",
                false,
                true,
                asset_101_rc1
            )]);
            return (200, None, payload.to_string());
        }
        (404, None, "{}".into())
    })
    .await;

    let mut cfg = OtaConfig::official(AssetFamily::Zenpie, "1.0.0");
    assert_eq!(cfg.channel, UpdateChannel::Stable, "1.0+ 默认忽略预发布");
    cfg.api_base = format!("{base}/repos/ZenAppDev/zenpie");
    cfg.download_base = "http://downloads.local/ZenAppDev/zenpie".into();
    cfg.os = "windows".into();
    cfg.arch = "x86_64".into();
    cfg.allow_http_for_tests = true;

    let client = direct_ota_client();
    assert_eq!(
        check_latest(&client, &cfg).await.expect("check ok"),
        None,
        "1.0.0 默认不得接收 prerelease"
    );

    cfg.channel = UpdateChannel::Prerelease;
    let opted = check_latest(&client, &cfg)
        .await
        .expect("opt-in ok")
        .expect("opt-in must see v1.0.1-rc.1");
    assert_eq!(opted.version, "1.0.1-rc.1");
    assert!(opted.is_prerelease);
}

#[tokio::test]
async fn cached_check_respects_ttl_etag_and_channel_isolation() {
    let asset_002_rc1 = "zenpie-v0.0.2-rc.1-x86_64-pc-windows-msvc.zip";
    let asset_001 = "zenpie-v0.0.1-x86_64-pc-windows-msvc.zip";
    let (base, hits) = spawn_mock_http_server(move |path, if_none_match| {
        let dl_base = "http://downloads.local/ZenAppDev/zenpie";
        if path.ends_with("/releases/latest") {
            if if_none_match == Some("\"etag-stable\"") {
                return (304, Some("\"etag-stable\""), String::new());
            }
            return (
                200,
                Some("\"etag-stable\""),
                make_release_json(dl_base, "v0.0.1", false, false, asset_001).to_string(),
            );
        }
        if path.ends_with("/releases?per_page=20") {
            if if_none_match == Some("\"etag-pre\"") {
                return (304, Some("\"etag-pre\""), String::new());
            }
            let payload = serde_json::json!([make_release_json(
                dl_base,
                "v0.0.2-rc.1",
                false,
                true,
                asset_002_rc1
            )]);
            return (200, Some("\"etag-pre\""), payload.to_string());
        }
        (404, None, "{}".into())
    })
    .await;

    let tmp = tempfile::tempdir().expect("tempdir");
    let cache_path = tmp.path().join("ota-latest.json");

    let mut cfg = OtaConfig::official(AssetFamily::Zenpie, "0.0.1");
    cfg.api_base = format!("{base}/repos/ZenAppDev/zenpie");
    cfg.download_base = "http://downloads.local/ZenAppDev/zenpie".into();
    cfg.os = "windows".into();
    cfg.arch = "x86_64".into();
    cfg.allow_http_for_tests = true;

    let client = direct_ota_client();
    assert_eq!(
        check_latest_cached(&client, &cfg, &cache_path, false)
            .await
            .expect("stable check"),
        None
    );
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert_eq!(
        check_latest_cached(&client, &cfg, &cache_path, false)
            .await
            .expect("stable cached"),
        None
    );
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    cfg.channel = UpdateChannel::Prerelease;
    let offer = check_latest_cached(&client, &cfg, &cache_path, false)
        .await
        .expect("prerelease check")
        .expect("must detect v0.0.2-rc.1");
    assert_eq!(offer.version, "0.0.2-rc.1");
    assert!(offer.is_prerelease);
    let hits_after_pre = hits.load(Ordering::SeqCst);
    assert_eq!(hits_after_pre, 2);

    let saved: OtaLatestCache = crate::load_cache_json(&cache_path).expect("cache written");
    assert_eq!(saved.schema_version, OTA_CACHE_SCHEMA_VERSION);
    assert_eq!(saved.channel, UpdateChannel::Prerelease);

    let cached_again = check_latest_cached(&client, &cfg, &cache_path, false)
        .await
        .expect("fresh hit")
        .expect("offer from cache");
    assert_eq!(cached_again.version, "0.0.2-rc.1");
    assert_eq!(hits.load(Ordering::SeqCst), hits_after_pre);

    let revalidated = check_latest_cached(&client, &cfg, &cache_path, true)
        .await
        .expect("304 revalidate")
        .expect("offer after 304");
    assert_eq!(revalidated.version, "0.0.2-rc.1");
    assert_eq!(hits.load(Ordering::SeqCst), hits_after_pre + 1);
}

#[cfg(unix)]
#[test]
fn is_pid_alive_treats_unreaped_zombie_child_as_exited() {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    let mut child = Command::new("/bin/sh")
        .args(["-c", "exit 0"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn short-lived child");
    let pid = child.id();

    let deadline = Instant::now() + Duration::from_secs(2);
    while replace::is_pid_alive(pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        !replace::is_pid_alive(pid),
        "unreaped zombie child (pid={pid}) must be reported as exited"
    );

    let status = child.wait().expect("reap zombie child");
    assert!(status.success());
    assert!(!replace::is_pid_alive(pid));
}

#[test]
fn release_offer_parses_trimmed_body_and_manifest_defaults_missing_notes() {
    let dl_base = "https://github.com/ZenAppDev/zenpie";
    let asset = "zenpie-v0.0.9-x86_64-pc-windows-msvc.zip";
    let mut cfg = OtaConfig::official(AssetFamily::Zenpie, "0.0.8");
    cfg.os = "windows".into();
    cfg.arch = "x86_64".into();
    let current = SemVer::parse("0.0.8").expect("semver");

    let mut rel = make_release_json(dl_base, "v0.0.9", false, false, asset);
    rel["body"] = serde_json::json!("  ## Highlights\n- Faster routing\n  ");
    let parsed: GithubRelease = crate::json::from_str(&rel.to_string()).expect("parse");
    let offer = release_to_offer(parsed, &cfg, &current)
        .expect("offer ok")
        .expect("has offer");
    assert_eq!(
        offer.release_notes.as_deref(),
        Some("## Highlights\n- Faster routing")
    );

    rel["body"] = serde_json::json!("   \n\t  ");
    let blank_parsed: GithubRelease = crate::json::from_str(&rel.to_string()).expect("parse blank");
    let blank_offer = release_to_offer(blank_parsed, &cfg, &current)
        .expect("blank offer ok")
        .expect("has blank offer");
    assert_eq!(blank_offer.release_notes, None);

    let legacy_manifest: PendingManifest =
        crate::json::from_str(r#"{"version":"0.0.9","family":"zenpie","entries":[]}"#)
            .expect("legacy manifest deserializes");
    assert_eq!(legacy_manifest.release_notes, None);
    assert_eq!(legacy_manifest.notes_url, None);
}

#[test]
fn linux_musl_selects_tar_gz_asset_and_skips_incomplete_release() {
    let dl_base = "https://github.com/ZenAppDev/zenpie";
    let linux_asset = "zenpie-v0.3.0-aarch64-unknown-linux-musl.tar.gz";
    let win_only_asset = "zenpie-v0.3.1-x86_64-pc-windows-msvc.zip";
    let mut cfg = OtaConfig::official(AssetFamily::Zenpie, "0.2.2");
    cfg.os = "linux".into();
    cfg.arch = "aarch64".into();
    let current = SemVer::parse("0.2.2").expect("semver");

    let rel_win_raw = make_release_json(dl_base, "v0.3.1", false, false, win_only_asset);
    let rel_linux_raw = make_release_json(dl_base, "v0.3.0", false, false, linux_asset);
    let rel_win: GithubRelease =
        crate::json::from_str(&rel_win_raw.to_string()).expect("parse v0.3.1");
    let rel_linux: GithubRelease =
        crate::json::from_str(&rel_linux_raw.to_string()).expect("parse v0.3.0");

    let offer = select_best_from_list(vec![rel_win, rel_linux], &cfg, &current)
        .expect("select ok")
        .expect("linux musl offer");
    let expected_dl = format!("{dl_base}/releases/download/v0.3.0/{linux_asset}");
    let expected_sha = format!("{expected_dl}.sha256");
    assert_eq!(offer.version, "0.3.0");
    assert_eq!(offer.asset_name, linux_asset);
    assert!(!offer.is_zip);
    assert_eq!(offer.download_url, expected_dl);
    assert_eq!(offer.checksum_url, expected_sha);
}
