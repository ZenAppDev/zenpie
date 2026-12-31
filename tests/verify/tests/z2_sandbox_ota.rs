#![forbid(unsafe_code)]

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use zenpie_host::Capabilities;
use zenpie_host::wasm::{
    DirStorage, HttpPolicy, MAX_VOLATILE_VALUE_BYTES, PluginStorage, VOLATILE_CAS_MAGIC,
    validate_storage_key,
};
use zenpie_verify::TempDir;
use zenpie_x::ota::archive::parse_checksum_sidecar;
use zenpie_x::ota::{
    AssetFamily, BlockedVersions, DEFAULT_DOWNLOAD_BASE, OtaConfig, OtaLock, OtaStatus,
    PendingHealth, SemVer, expected_asset_name, validate_download_url,
};

fn cas_frame(expected_ver: u64, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + payload.len());
    out.extend_from_slice(VOLATILE_CAS_MAGIC);
    out.extend_from_slice(&expected_ver.to_le_bytes());
    out.extend_from_slice(payload);
    out
}

#[test]
fn http_policy_blocks_plain_http_userinfo_ungranted_hosts_and_bad_schemes() {
    let strict = HttpPolicy::default();
    let mut caps = Capabilities::default();
    caps.http_allow_hosts.push("api.openai.com".to_string());
    let granted = vec!["127.0.0.1".to_string()];

    assert!(
        strict
            .check("https://api.openai.com/v1/models", &caps, &granted)
            .is_ok()
    );
    assert!(
        strict
            .check("http://127.0.0.1:11434/api/tags", &caps, &granted)
            .is_ok()
    );

    assert!(
        strict
            .check("http://api.openai.com/v1/models", &caps, &granted)
            .is_err(),
        "public plain HTTP must be rejected by default"
    );
    assert!(
        strict
            .check(
                "https://user:pass@api.openai.com/v1/models",
                &caps,
                &granted
            )
            .is_err(),
        "URL with userinfo must be rejected"
    );
    assert!(
        strict
            .check("https://evil.example.com/steal", &caps, &granted)
            .is_err(),
        "ungranted host must be rejected"
    );
    assert!(
        strict.check("file:///etc/passwd", &caps, &granted).is_err(),
        "non-http(s) scheme must be rejected"
    );
    assert!(
        strict
            .check("http://0.0.0.0:8080/", &caps, &["0.0.0.0".to_string()])
            .is_err(),
        "unspecified 0.0.0.0 destination must be rejected"
    );

    let plain_ok = HttpPolicy {
        allow_plain_http: true,
        allow_private_ip: false,
    };
    assert!(
        plain_ok
            .check("http://api.openai.com/v1/models", &caps, &granted)
            .is_ok()
    );
}

#[test]
fn dir_storage_validates_keys_enforces_volatile_quota_and_cas() {
    for bad_key in [
        "",
        ".",
        "..",
        ".hidden",
        "../escape",
        "dir/file",
        r"dir\file",
        "key with space",
        &"a".repeat(129),
    ] {
        assert!(
            validate_storage_key(bad_key).is_err(),
            "storage key `{bad_key}` must be rejected"
        );
    }
    assert!(validate_storage_key("mem.router_state-v1").is_ok());

    let tmp = TempDir::new("storage");
    let storage = DirStorage::new(tmp.path());

    storage
        .write("plug-a", "config.json", br#"{"ok":true}"#)
        .expect("persistent write");
    assert_eq!(
        storage
            .read("plug-a", "config.json")
            .expect("persistent read"),
        Some(br#"{"ok":true}"#.to_vec())
    );

    let oversize = vec![b'x'; MAX_VOLATILE_VALUE_BYTES + 1];
    assert!(
        storage.write("plug-a", "mem.big", &oversize).is_err(),
        "volatile value above 1 MiB cap must fail"
    );

    storage
        .write("plug-a", "mem.counter", &cas_frame(0, b"first"))
        .expect("initial CAS v0 write");
    let raw = storage
        .read("plug-a", "mem.counter")
        .expect("read cas")
        .expect("exists");
    assert_eq!(&raw[..8], VOLATILE_CAS_MAGIC);
    let v1 = u64::from_le_bytes(raw[8..16].try_into().expect("ver bytes"));
    assert_eq!(v1, 1);
    assert_eq!(&raw[16..], b"first");

    assert!(
        storage
            .write("plug-a", "mem.counter", &cas_frame(0, b"stale"))
            .is_err(),
        "stale CAS version must be rejected"
    );
    storage
        .write("plug-a", "mem.counter", &cas_frame(1, b"second"))
        .expect("matching CAS v1 write");

    storage.clear_volatile("plug-a");
    assert_eq!(
        storage.read("plug-a", "mem.counter").expect("read cleared"),
        None
    );
    assert_eq!(
        storage
            .read("plug-a", "config.json")
            .expect("persistent survives clear_volatile"),
        Some(br#"{"ok":true}"#.to_vec())
    );

    // Concurrent persistent CAS write vs warm read: warm readers must not stall behind disk fsync,
    // and persistent CAS version increments stay strictly monotonic.
    let writer_storage = storage.clone();
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done_w = std::sync::Arc::clone(&done);
    let writer = std::thread::spawn(move || {
        for ver in 0..4u64 {
            let body = format!("payload-v{}", ver + 1);
            writer_storage
                .write("plug-a", "cas.bin", &cas_frame(ver, body.as_bytes()))
                .expect("sequential persistent CAS write");
        }
        done_w.store(true, std::sync::atomic::Ordering::Release);
    });
    let mut max_warm_read_ms = 0.0f64;
    let mut warm_reads = 0usize;
    while !done.load(std::sync::atomic::Ordering::Acquire) {
        let t0 = std::time::Instant::now();
        let got = storage.read("plug-a", "config.json").expect("warm read");
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        if ms > max_warm_read_ms {
            max_warm_read_ms = ms;
        }
        assert_eq!(got, Some(br#"{"ok":true}"#.to_vec()));
        warm_reads += 1;
        std::thread::yield_now();
    }
    writer.join().expect("writer join");
    assert!(
        warm_reads > 0,
        "expected concurrent warm reads during CAS fsync"
    );
    assert!(
        max_warm_read_ms < 5.0,
        "warm read stalled behind persistent CAS fsync ({max_warm_read_ms:.3} ms)"
    );
    let final_cas = storage
        .read("plug-a", "cas.bin")
        .expect("read final cas")
        .expect("cas exists");
    assert_eq!(&final_cas[..8], VOLATILE_CAS_MAGIC);
    assert_eq!(
        u64::from_le_bytes(final_cas[8..16].try_into().expect("ver")),
        4
    );
    assert_eq!(&final_cas[16..], b"payload-v4");
}

#[test]
fn ota_url_checksum_lock_and_blocklist_invariants() {
    let tag = "v0.2.3";
    let asset = "zenpie-v0.2.3-aarch64-apple-darwin.tar.gz";
    let good_url = format!("{DEFAULT_DOWNLOAD_BASE}/releases/download/{tag}/{asset}");

    assert!(validate_download_url(DEFAULT_DOWNLOAD_BASE, tag, asset, &good_url, false).is_ok());

    for bad_url in [
        format!("http://github.com/ZenAppDev/zenpie/releases/download/{tag}/{asset}"),
        format!("https://evil.example.com/releases/download/{tag}/{asset}"),
        format!("{good_url}?redirect=evil"),
        format!("{good_url}#frag"),
        format!("{DEFAULT_DOWNLOAD_BASE}/releases/download/../{tag}/{asset}"),
        format!("{DEFAULT_DOWNLOAD_BASE}/releases/download/%2e%2e/{tag}/{asset}"),
    ] {
        assert!(
            validate_download_url(DEFAULT_DOWNLOAD_BASE, tag, asset, &bad_url, false).is_err(),
            "untrusted OTA url must be rejected: {bad_url}"
        );
    }

    let valid_sha = "a".repeat(64);
    let sidecar = format!("{valid_sha}  {asset}\n");
    assert_eq!(
        parse_checksum_sidecar(sidecar.as_bytes(), Some(asset)).expect("valid checksum"),
        valid_sha
    );
    assert!(parse_checksum_sidecar(b"not-a-sha  file", Some(asset)).is_err());
    assert!(
        parse_checksum_sidecar(format!("{valid_sha}  wrong.tar.gz").as_bytes(), Some(asset))
            .is_err(),
        "mismatched checksum filename must fail"
    );
    assert!(parse_checksum_sidecar(b"", Some(asset)).is_err());

    let tmp = TempDir::new("ota");
    let update_dir = tmp.path().join("update");
    let lock1 = OtaLock::try_acquire(&update_dir).expect("first apply lock");
    assert!(
        OtaLock::try_acquire(&update_dir).is_none(),
        "second concurrent Apply lock must be rejected"
    );
    assert!(OtaLock::acquire_blocking(&update_dir, Duration::from_millis(60)).is_err());
    drop(lock1);
    assert!(OtaLock::try_acquire(&update_dir).is_some());

    let family = AssetFamily::Gateway;
    BlockedVersions::block(
        tmp.path(),
        family,
        "0.2.4",
        "startup health check timed out",
    );
    let status = OtaStatus::load(tmp.path(), family);
    assert!(status.blocked_versions.iter().any(|v| v == "0.2.4"));
    BlockedVersions::unblock(tmp.path(), family, "0.2.4");
    assert!(
        !OtaStatus::load(tmp.path(), family)
            .blocked_versions
            .iter()
            .any(|v| v == "0.2.4")
    );

    let pending = PendingHealth {
        target_version: "0.2.5".to_string(),
        previous_version: "0.2.3".to_string(),
        target_exe: tmp.path().join("zenpie"),
        created_at: 1_700_000_000,
    };
    pending
        .write(tmp.path(), family)
        .expect("write pending health");
    assert_eq!(
        PendingHealth::confirm_healthy(tmp.path(), family, "0.2.4"),
        None
    );
    assert_eq!(
        PendingHealth::confirm_healthy(tmp.path(), family, "0.2.5"),
        Some("0.2.3".to_string())
    );
    assert!(PendingHealth::load(tmp.path(), family).is_none());
}

#[cfg(unix)]
#[test]
fn ota_failed_startup_rolls_back_binary_and_blocks_version() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use zenpie_x::ota::archive::sha256_file;
    use zenpie_x::ota::replace::apply_manifest_with_options;
    use zenpie_x::ota::{OtaError, PendingBinary, PendingManifest};

    let tmp = TempDir::new("ota-rollback");
    let family = AssetFamily::Gateway;
    let data_dir = tmp.path().join("data");
    let update_dir = family.update_dir(&data_dir);
    let bin_dir = tmp.path().join("bin");
    fs::create_dir_all(&update_dir).expect("create update dir");
    fs::create_dir_all(&bin_dir).expect("create bin dir");

    let target_bin = bin_dir.join("zenpie-test-bin");
    let good_bytes = b"#!/bin/sh\n# good v0.2.3 binary\nexit 0\n";
    fs::write(&target_bin, good_bytes).expect("write good binary");
    fs::set_permissions(&target_bin, fs::Permissions::from_mode(0o755)).expect("chmod good");

    let pending_name = "zenpie-broken.pending";
    let pending_path = update_dir.join(pending_name);
    let broken_bytes = b"#!/bin/sh\n# broken v0.9.9 exits without confirming health\nexit 1\n";
    fs::write(&pending_path, broken_bytes).expect("write broken binary");
    let broken_sha = sha256_file(&pending_path).expect("hash broken binary");

    let manifest = PendingManifest {
        version: "0.9.9".to_string(),
        family: AssetFamily::Gateway,
        entries: vec![PendingBinary {
            name: "zenpie-test-bin".to_string(),
            pending_file: pending_name.to_string(),
            target_path: target_bin.clone(),
            sha256: broken_sha,
        }],
        app_bundle: None,
        relaunch_target: Some(target_bin.clone()),
        relaunch_args: Vec::new(),
        release_notes: None,
        notes_url: None,
    };
    let manifest_path = update_dir.join("pending.json");
    fs::write(
        &manifest_path,
        zenpie_x::json::to_vec_pretty(&manifest).expect("serialize manifest"),
    )
    .expect("write manifest");

    let res = apply_manifest_with_options(&manifest_path, true, true);
    assert!(
        matches!(res, Err(OtaError::Replace(_))),
        "crashing replacement binary must fail health check and trigger rollback, got: {res:?}"
    );
    assert_eq!(
        fs::read(&target_bin).expect("read restored binary"),
        good_bytes,
        "target binary must be restored byte-for-byte to previous good version"
    );
    assert!(
        PendingHealth::load(&data_dir, family).is_none(),
        "pending health marker must be cleaned up after rollback"
    );
    let blocked = BlockedVersions::load(&data_dir, family);
    assert!(
        blocked.versions.iter().any(|v| v.version == "0.9.9"),
        "failed version 0.9.9 must be recorded in BlockedVersions"
    );
}

/// Release assets the packaging script publishes for `ver`, read straight from `scripts/release.py`
/// so a rename on either side (updater or packaging) fails here instead of silently hiding updates.
fn published_release_assets(ver: &str) -> Vec<String> {
    let scripts_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .join("scripts");
    let script = r#"
import json, sys
sys.path.insert(0, sys.argv[1])
import release
print(json.dumps(sorted(release.expected_platform_assets(sys.argv[2], list(release.PLATFORMS)))))
"#;
    let mut last_err = String::new();
    for python in ["python3", "python"] {
        match Command::new(python)
            .arg("-c")
            .arg(script)
            .arg(&scripts_dir)
            .arg(ver)
            .output()
        {
            Ok(out) if out.status.success() => {
                return zenpie_x::json::from_slice(&out.stdout)
                    .expect("release.platform assets must be a JSON list of names");
            }
            Ok(out) => {
                last_err = format!(
                    "{python} exited with {}: {}",
                    out.status,
                    String::from_utf8_lossy(&out.stderr)
                );
            }
            Err(err) => last_err = format!("{python}: {err}"),
        }
    }
    panic!("cannot read release assets from scripts/release.py: {last_err}");
}

#[test]
fn ota_expected_asset_names_are_published_by_release_packaging() {
    let ver = SemVer::parse("9.9.9").expect("parse version");
    let published = published_release_assets("9.9.9");
    assert!(
        published
            .iter()
            .any(|n| n == "zenpie-gui-v9.9.9-aarch64-apple-darwin.dmg"),
        "release.py must publish named assets, got: {published:?}"
    );

    let platforms = [
        ("macos", "aarch64"),
        ("windows", "x86_64"),
        ("windows", "aarch64"),
        ("linux", "x86_64"),
        ("linux", "aarch64"),
    ];
    let mut checked = Vec::new();
    for family in [AssetFamily::Gateway, AssetFamily::Gui] {
        for (os, arch) in platforms {
            let prefer_macos_dmg = family == AssetFamily::Gui && os == "macos" && arch == "aarch64";
            let dmg_modes: &[bool] = if prefer_macos_dmg {
                &[false, true]
            } else {
                &[false]
            };
            for prefer in dmg_modes {
                let mut cfg = OtaConfig::official(family, "0.0.1");
                cfg.os = os.to_string();
                cfg.arch = arch.to_string();
                cfg.prefer_macos_dmg = *prefer;
                let name = expected_asset_name(&cfg, &ver)
                    .unwrap_or_else(|| panic!("no expected asset for {family:?} {os}/{arch}"));
                assert!(
                    published.contains(&name),
                    "updater expects `{name}` for {family:?} {os}/{arch} (prefer_macos_dmg={prefer}), \
                     but release.py publishes: {published:?}"
                );
                checked.push(name);
            }
        }
    }
    assert_eq!(
        checked.len(),
        11,
        "every platform/arch/family combination (plus the macOS GUI dmg) must be covered: {checked:?}"
    );
}
