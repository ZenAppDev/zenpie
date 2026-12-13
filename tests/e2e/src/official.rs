//! 官方插件夹具：从插件仓 `ZenAppDev/zenpie-plugins` 现场编译（docs/architecture/05-e2e-testing.md）。
//!
//! 插件仓路径取 `ZENPIE_PLUGINS_REPO`，缺省为主仓旁边的 `../zenpie-plugins`（CI 会检出到这里）。
//! 编译时把 SDK 依赖 patch 到当前主仓源码，保证测的是「当前 SDK + 当前插件」的组合。

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// 插件仓根目录。
pub fn plugins_repo() -> PathBuf {
    std::env::var_os("ZENPIE_PLUGINS_REPO")
        .map(PathBuf::from)
        .unwrap_or_else(|| workspace_root().join("../zenpie-plugins"))
}

fn patches() -> Vec<String> {
    // Windows 上 std 的 canonicalize 返回 `\\?\D:\...`，cargo 不认这种 patch 路径；strip_verbatim_prefix 会还原成普通路径
    let root = std::fs::canonicalize(workspace_root())
        .map(|p| zenpie_x::strip_verbatim_prefix(&p))
        .unwrap_or_else(|_| workspace_root());
    [
        "zenpie-plugin",
        "zenpie-decl",
        "zenpie-host",
        "zenpie-abi",
        "zenpie-core",
        "zenpie-x",
    ]
    .iter()
    .map(|c| {
        format!(
            "patch.\"https://github.com/ZenAppDev/zenpie\".{c}.path=\"{}\"",
            root.join("crates")
                .join(c)
                .display()
                .to_string()
                .replace('\\', "/")
        )
    })
    .collect()
}

/// 编译全部官方插件（一次），返回插件仓路径。
pub fn build_official() -> &'static Path {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT.get_or_init(|| {
        let repo = plugins_repo();
        assert!(
            repo.join("Cargo.toml").is_file(),
            "找不到插件仓 {}：设置 ZENPIE_PLUGINS_REPO 或把 ZenAppDev/zenpie-plugins 检出到主仓旁边",
            repo.display()
        );
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let mut cmd = Command::new(cargo);
        cmd.current_dir(&repo).args(["run", "--quiet", "--package", "xtask"]);
        for p in patches() {
            cmd.args(["--config", &p]);
        }
        cmd.args(["--", "build"]);
        for p in patches() {
            cmd.args(["--config", &p]);
        }
        let out = cmd
            .env_remove("RUSTFLAGS")
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .env_remove("CARGO_TARGET_DIR")
            .output()
            .expect("运行插件仓 xtask build");
        assert!(out.status.success(), "官方插件编译失败：\n{}", String::from_utf8_lossy(&out.stderr));
        repo
    })
}

/// 把某个官方插件（插件仓内相对路径，如 `core/router-core`）装进实例 `<home>/data/plugins/<id>/`，返回插件 id。
pub fn install_official(home: &Path, rel: &str) -> String {
    let src = build_official().join(rel);
    let text = std::fs::read_to_string(src.join("plugin.toml")).expect("plugin.toml");
    let manifest = zenpie_host::Manifest::parse(&text).expect("manifest");
    let dest = home.join("data/plugins").join(&manifest.id);
    std::fs::create_dir_all(&dest).expect("mkdir");
    for f in ["plugin.toml", "plugin.wasm", "icon.svg"] {
        if src.join(f).is_file() {
            std::fs::copy(src.join(f), dest.join(f)).expect("copy");
        }
    }
    manifest.id
}
