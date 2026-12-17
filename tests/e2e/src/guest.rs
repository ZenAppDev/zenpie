use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuestVariant {
    Gateway,
    Local,
    Protocol,
}

impl GuestVariant {
    fn dir_name(self) -> &'static str {
        match self {
            GuestVariant::Gateway => "gateway",
            GuestVariant::Local => "local",
            GuestVariant::Protocol => "protocol",
        }
    }
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn build(variant: GuestVariant) -> Vec<u8> {
    let manifest = workspace_root().join("tests/e2e/fixtures/guest/Cargo.toml");
    let target_root = std::env::var_os("CARGO_TARGET_DIR")
        .map_or_else(|| workspace_root().join("target"), PathBuf::from);
    let target_dir = target_root
        .join("zenpie-e2e-fixtures")
        .join(variant.dir_name());

    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut cmd = Command::new(cargo);
    cmd.args([
        "build",
        "--release",
        "--target",
        "wasm32-unknown-unknown",
        "--manifest-path",
    ])
    .arg(&manifest)
    .arg("--target-dir")
    .arg(&target_dir)
    .env("RUSTFLAGS", "-C link-arg=-zstack-size=262144")
    .env_remove("CARGO_ENCODED_RUSTFLAGS")
    .env_remove("CARGO_BUILD_TARGET");
    match variant {
        GuestVariant::Gateway => {}
        GuestVariant::Local => {
            cmd.args(["--features", "local"]);
        }
        GuestVariant::Protocol => {
            cmd.args(["--features", "protocol"]);
        }
    }
    let out = cmd.output().expect("无法启动 cargo 编译夹具插件");
    assert!(
        out.status.success(),
        "夹具插件编译失败（需要 `rustup target add wasm32-unknown-unknown`）：\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let wasm = target_dir.join("wasm32-unknown-unknown/release/zenpie_fixture_guest.wasm");
    std::fs::read(&wasm).unwrap_or_else(|e| panic!("读取 {} 失败：{e}", wasm.display()))
}

pub fn guest_wasm(variant: GuestVariant) -> &'static [u8] {
    static GATEWAY: OnceLock<Vec<u8>> = OnceLock::new();
    static LOCAL: OnceLock<Vec<u8>> = OnceLock::new();
    static PROTOCOL: OnceLock<Vec<u8>> = OnceLock::new();
    let cell = match variant {
        GuestVariant::Gateway => &GATEWAY,
        GuestVariant::Local => &LOCAL,
        GuestVariant::Protocol => &PROTOCOL,
    };
    cell.get_or_init(|| build(variant))
}
