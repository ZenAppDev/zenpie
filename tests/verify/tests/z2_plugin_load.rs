#![forbid(unsafe_code)]

use std::fs;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use zenpie_host::bus::SlotBus;
use zenpie_host::loader::Loader;
use zenpie_host::wasm::{HostServices, WasmRuntime};
use zenpie_host::{Candidate, Manifest, digest_dir};
use zenpie_verify::TempDir;

fn section(id: u8, body: &[u8]) -> Vec<u8> {
    let len = u8::try_from(body.len()).expect("a short section");
    assert!(len < 0x80, "one-byte leb128 only");
    [&[id, len], body].concat()
}

fn smallest_plugin() -> Vec<u8> {
    let name = |s: &str| [&[u8::try_from(s.len()).unwrap_or(0)], s.as_bytes()].concat();
    let abi = br#"{"abi":"1.1","wit":"zenpie:plugin@1.1.0","worlds":[]}"#;
    let exports = [
        &[3][..],
        &name("memory"),
        &[2, 0],
        &name("zenpie_alloc"),
        &[0, 0],
        &name("zenpie_free"),
        &[0, 1],
    ]
    .concat();
    [
        b"\0asm\x01\0\0\0".to_vec(),
        section(0, &[name("zenpie:abi"), abi.to_vec()].concat()),
        // types: (i32, i32) -> i32 and (i32, i32, i32) -> ()
        section(
            1,
            &[
                2, 0x60, 2, 0x7f, 0x7f, 1, 0x7f, 0x60, 3, 0x7f, 0x7f, 0x7f, 0,
            ],
        ),
        section(3, &[2, 0, 1]),
        section(5, &[1, 0, 1]),
        section(7, &exports),
        // bodies: `i32.const 0` and nothing
        section(10, &[2, 4, 0, 0x41, 0, 0x0b, 2, 0, 0x0b]),
    ]
    .concat()
}

const MANIFEST: &str = r#"
schema_version = 1
id = "smallest"
name = "Smallest"
version = "0.0.1"
abi_version = "1.1"
kind = "wasm"
activation = "lazy"
min_host_version = "0.0.1"
repository = "https://example.com/smallest"
license = "MIT"
description = "Loads and does nothing."
modules = []
"#;

#[test]
fn first_and_second_load_of_a_lazy_plugin_finish() {
    let dir = TempDir::new("loader");
    fs::write(dir.path().join("plugin.toml"), MANIFEST).expect("write manifest");
    fs::write(dir.path().join("plugin.wasm"), smallest_plugin()).expect("write module");
    let manifest = Manifest::parse(MANIFEST).expect("parse manifest");
    let candidate = Candidate {
        sha256: digest_dir(dir.path(), &manifest).expect("digest"),
        manifest,
        source: "test".into(),
    };
    let path = dir.path().to_path_buf();
    let (done, wait) = mpsc::channel();

    // A deadlock blocks the thread itself, so an async timeout could not report it.
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        rt.block_on(async {
            let loader = Loader::new(
                WasmRuntime::default(),
                Arc::new(SlotBus::new()),
                HostServices::default(),
            );
            loader.activate(&path, &candidate).await.expect("activate");
            for _ in 0..2 {
                loader.plugin("smallest").await.expect("load the plugin");
            }
            let _ = done.send((loader.cached_modules(), loader.runtime().compiles()));
        });
    });

    let (cached, compiles) = wait
        .recv_timeout(Duration::from_secs(10))
        .expect("loading a plugin for the first time must not block forever");
    assert_eq!((cached, compiles), (1, 1), "compile once, then reuse");
}
