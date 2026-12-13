//! Stage 1 目录摘要的验收测试（03-plugin-abi.md 的「加载器的七个阶段」一节，扫描阶段）。

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use zenpie_host::{Manifest, ScanError, combine_sha256, digest_dir};

const MANIFEST: &str = r#"
schema_version = 1
id = "digest-demo"
name = "Digest Demo"
version = "1.0.0"
abi_version = "1.0"
kind = "wasm"
activation = "lazy"
repository = "https://github.com/example/digest-demo"
description = "digest fixture"

[[modules]]
slot = "provider"
name = "default"
cardinality = "multi"
"#;

fn fixture() -> (tempfile::TempDir, Manifest) {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    fs::write(root.join("plugin.toml"), MANIFEST).expect("write manifest");
    fs::write(root.join("plugin.wasm"), b"\0asm").expect("write wasm");
    fs::create_dir_all(root.join("assets/sub")).expect("mkdir assets");
    fs::write(root.join("assets/a.json"), b"{}").expect("write asset");
    fs::write(root.join("assets/sub/b.txt"), b"b").expect("write nested asset");
    let manifest = Manifest::parse(MANIFEST).expect("parse manifest");
    (dir, manifest)
}

fn digest(root: &Path, manifest: &Manifest) -> String {
    digest_dir(root, manifest).expect("digest")
}

#[test]
fn digest_covers_manifest_entry_and_assets_with_slash_paths() {
    let (dir, manifest) = fixture();
    let expected: BTreeMap<String, Vec<u8>> = [
        ("plugin.toml", MANIFEST.as_bytes()),
        ("plugin.wasm", b"\0asm".as_slice()),
        ("assets/a.json", b"{}".as_slice()),
        ("assets/sub/b.txt", b"b".as_slice()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_vec()))
    .collect();
    // 相对路径固定用 `/`，Windows 上也必须得到同一个值。
    assert_eq!(digest(dir.path(), &manifest), combine_sha256(&expected));
}

#[test]
fn runtime_data_and_unrelated_files_do_not_change_digest() {
    let (dir, manifest) = fixture();
    let before = digest(dir.path(), &manifest);
    fs::create_dir_all(dir.path().join("data")).expect("mkdir data");
    fs::write(dir.path().join("data/kv.bin"), b"state").expect("write data");
    fs::write(dir.path().join("README.md"), b"notes").expect("write readme");
    assert_eq!(digest(dir.path(), &manifest), before);
}

#[test]
fn changing_any_asset_changes_digest() {
    let (dir, manifest) = fixture();
    let before = digest(dir.path(), &manifest);
    fs::write(dir.path().join("assets/sub/b.txt"), b"B").expect("rewrite asset");
    assert_ne!(digest(dir.path(), &manifest), before);
}

#[test]
fn missing_assets_dir_is_fine() {
    let (dir, manifest) = fixture();
    fs::remove_dir_all(dir.path().join("assets")).expect("rm assets");
    assert!(digest_dir(dir.path(), &manifest).is_ok());
}

#[test]
fn missing_entry_is_an_error() {
    let (dir, manifest) = fixture();
    fs::remove_file(dir.path().join("plugin.wasm")).expect("rm wasm");
    assert!(matches!(
        digest_dir(dir.path(), &manifest),
        Err(ScanError::Io { .. })
    ));
}

#[cfg(unix)]
#[test]
fn symlink_inside_assets_is_rejected() {
    let (dir, manifest) = fixture();
    let outside = tempfile::NamedTempFile::new().expect("outside file");
    std::os::unix::fs::symlink(outside.path(), dir.path().join("assets/escape")).expect("symlink");
    assert!(matches!(
        digest_dir(dir.path(), &manifest),
        Err(ScanError::Symlink { .. })
    ));
}

#[cfg(unix)]
#[test]
fn symlinked_entry_is_rejected() {
    let (dir, manifest) = fixture();
    let real = dir.path().join("real.wasm");
    fs::rename(dir.path().join("plugin.wasm"), &real).expect("move wasm");
    std::os::unix::fs::symlink(&real, dir.path().join("plugin.wasm")).expect("symlink");
    assert!(matches!(
        digest_dir(dir.path(), &manifest),
        Err(ScanError::Symlink { .. })
    ));
}
