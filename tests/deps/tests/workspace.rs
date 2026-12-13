//! 架构守门集成测试：对真实工作区跑 §7 / §8 的规则。
//!
//! 这一层不重复规则逻辑，只负责把 `cargo metadata` 的真结果喂给
//! `zenpie_deps_guard`，因此规则单测（`src/lib.rs`）失败时这里一定也失败。

use zenpie_deps_guard::{PLATFORMS, Violation, check_all_for, workspace_crate_names};

fn manifest() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("Cargo.toml")
}

fn workspace_metadata() -> cargo_metadata::Metadata {
    cargo_metadata::MetadataCommand::new()
        .manifest_path(manifest())
        .exec()
        .expect("必须能读取工作区元数据")
}

/// 三个目标平台各取一份「该平台实际会编译」的元数据（`--filter-platform`）。
///
/// 不过滤时元数据包含 wasm 等我们从不构建的目标专属依赖（例如 gpui-kit 资源包在 wasm 上才用的
/// reqwest + ring），会让守门报假阳性。
fn platform_metadata() -> Vec<(&'static str, cargo_metadata::Metadata)> {
    PLATFORMS
        .iter()
        .map(|(triple, os)| {
            let md = cargo_metadata::MetadataCommand::new()
                .manifest_path(manifest())
                .other_options(vec!["--filter-platform".to_string(), (*triple).to_string()])
                .exec()
                .unwrap_or_else(|e| panic!("读取 {triple} 元数据失败：{e}"));
            (*os, md)
        })
        .collect()
}

fn check(filter: impl Fn(&Violation) -> bool) -> Vec<String> {
    platform_metadata()
        .into_iter()
        .flat_map(|(os, md)| {
            check_all_for(&md, Some(os))
                .into_iter()
                .filter(|v| filter(v))
                .map(move |v| format!("[{os}][{}] {}", v.rule, v.detail))
        })
        .collect()
}

/// `cargo tree --target <triple>`（resolver v2，与真实构建一致）。
fn cargo_tree(
    triple: &str,
    packages: &[&str],
    no_default_features: bool,
) -> zenpie_deps_guard::tree::TreeGraph {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut cmd = std::process::Command::new(cargo);
    cmd.arg("tree").arg("--manifest-path").arg(manifest());
    if packages.is_empty() {
        cmd.args(["--workspace", "-e", "normal,build,dev"]);
    } else {
        for p in packages {
            cmd.args(["-p", p]);
        }
        if no_default_features {
            cmd.arg("--no-default-features");
        }
        cmd.args(["-e", "normal,build"]);
    }
    cmd.args(["--target", triple, "--prefix", "depth", "-f", "{p}"]);
    let out = cmd.output().expect("无法运行 cargo tree");
    assert!(
        out.status.success(),
        "cargo tree 失败：{}",
        String::from_utf8_lossy(&out.stderr)
    );
    zenpie_deps_guard::tree::parse(&String::from_utf8_lossy(&out.stdout))
}

#[test]
fn workspace_builds_with_zero_c_dependencies() {
    let mut violations = Vec::new();
    for (triple, os) in PLATFORMS {
        let core_host = cargo_tree(triple, zenpie_deps_guard::CORE_ZERO_C_ROOTS, false);
        let headless_bin = cargo_tree(triple, &[zenpie_deps_guard::HEADLESS_BIN_ROOT], true);
        let workspace = cargo_tree(triple, &[], false);
        for v in zenpie_deps_guard::tree::check_zero_c_scope(
            &core_host,
            os,
            zenpie_deps_guard::tree::TreeScope::CoreZeroC,
        )
        .into_iter()
        .chain(zenpie_deps_guard::tree::check_zero_c_scope(
            &headless_bin,
            os,
            zenpie_deps_guard::tree::TreeScope::GatewayBin,
        ))
        .chain(zenpie_deps_guard::tree::check_zero_c_scope(
            &workspace,
            os,
            zenpie_deps_guard::tree::TreeScope::Workspace,
        )) {
            violations.push(format!("[{os}][{}] {}", v.rule, v.detail));
        }
    }
    assert!(
        violations.is_empty(),
        "依赖树违反 §7 零 C 编译红线（ADR-0012）：\n{}",
        violations.join("\n")
    );
}

#[test]
fn workspace_respects_module_layering() {
    let mut violations = check(|v| v.rule == "layering" || v.rule == "headless-daemon");
    for (triple, os) in PLATFORMS {
        let headless_bin = cargo_tree(triple, &[zenpie_deps_guard::HEADLESS_BIN_ROOT], true);
        for v in zenpie_deps_guard::tree::check_headless(
            &headless_bin,
            os,
            "zenpie --no-default-features",
        ) {
            violations.push(format!("[{os}][{}] {}", v.rule, v.detail));
        }
    }
    assert!(
        violations.is_empty(),
        "工作区违反 §8 分层约束：\n{}",
        violations.join("\n")
    );
}

#[test]
fn workspace_contains_the_expected_crates() {
    let md = workspace_metadata();
    let names = workspace_crate_names(&md);
    for expected in [
        "zenpie-decl",
        "zenpie-abi",
        "zenpie-plugin",
        "zenpie-api",
        "zenpie-x",
        "zenpie-host",
        "zenpie-core",
        "zenpie-gateway",
        "zenpie-agent",
        "zenpie-desktop",
        "zenpie",
    ] {
        assert!(
            names.iter().any(|n| n == expected),
            "§8 布局缺少 crate `{expected}`，当前成员：{names:?}"
        );
    }
    for removed in [
        "zenpied",
        "desktop",
        "zenpie-edit",
        "zenpie-client",
        "zenpie-plugin-test",
    ] {
        assert!(
            !names.iter().any(|n| n == removed),
            "旧拆仓 crate `{removed}` 不应再存在，当前成员：{names:?}"
        );
    }
    let root_version = md
        .packages
        .iter()
        .find(|p| p.name.as_str() == "zenpie")
        .expect("工作区必须包含 zenpie")
        .version
        .clone();
    for pkg in md
        .packages
        .iter()
        .filter(|p| md.workspace_members.contains(&p.id))
    {
        assert_eq!(
            pkg.version, root_version,
            "工作区所有 crate 必须统一使用相同版本号（{} 为 {}，期望 {root_version}）",
            pkg.name, pkg.version
        );
    }
}

#[test]
fn workspace_enforces_hygiene_and_file_size_redlines() {
    let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(&repo_root)
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .output()
        .expect("无法运行 git ls-files");
    assert!(
        out.status.success(),
        "git ls-files 失败：{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let tracked: Vec<&str> = out
        .stdout
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| std::str::from_utf8(s).expect("git ls-files 路径必须是有效 UTF-8"))
        .collect();
    assert!(
        tracked.len() >= 100,
        "git ls-files 返回文件数异常偏少（{}），疑似未在仓库根运行",
        tracked.len()
    );

    let mut violations = Vec::new();
    for rel in tracked {
        let full = repo_root.join(rel);
        let Ok(bytes) = std::fs::read(&full) else {
            // Unstaged deletions in a dirty worktree are skipped; existing tracked files are checked.
            continue;
        };
        for v in zenpie_deps_guard::hygiene::check_tracked_file(rel, &bytes) {
            violations.push(format!("[{}] {}", v.rule, v.detail));
        }
    }

    assert!(
        violations.is_empty(),
        "仓库违反代码红线（0 mod.rs / 单文件 <= {} 行 / 0 allow 属性）：\n{}",
        zenpie_deps_guard::hygiene::MAX_TRACKED_FILE_LINES,
        violations.join("\n")
    );
}

#[test]
fn workspace_enforces_plugin_boundary_frozen_abi_and_gateway_modules() {
    let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut violations = Vec::new();

    // Rule B: Frozen Core WIT package version & `interface host` import allowlist.
    let wit_path = repo_root.join("wit/zenpie-plugin.wit");
    let wit_src = std::fs::read_to_string(&wit_path).expect("必须能读取 wit/zenpie-plugin.wit");
    for v in zenpie_deps_guard::plugin_boundary::check_wit_contract(&wit_src) {
        violations.push(format!("[{}] {}", v.rule, v.detail));
    }

    // Rule C: Frozen `crates/zenpie-gateway/src/gateway/` top-level module allowlist.
    let gw_dir = repo_root.join("crates/zenpie-gateway/src/gateway");
    let gw_files: Vec<String> = std::fs::read_dir(&gw_dir)
        .expect("必须能列举 crates/zenpie-gateway/src/gateway")
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    let gw_refs: Vec<&str> = gw_files.iter().map(String::as_str).collect();
    for v in zenpie_deps_guard::plugin_boundary::check_gateway_modules(&gw_refs) {
        violations.push(format!("[{}] {}", v.rule, v.detail));
    }

    // Rule A1, A2 & A3: Zero plugin-specific/browser-extension coupling, zero MCP protocol leaks in
    // host, and zero hardcoded agent tool names in core production code.
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(&repo_root)
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
            "crates/",
        ])
        .output()
        .expect("无法运行 git ls-files crates/");
    assert!(
        out.status.success(),
        "git ls-files 失败：{}",
        String::from_utf8_lossy(&out.stderr)
    );
    for raw in out.stdout.split(|b| *b == 0).filter(|s| !s.is_empty()) {
        let rel = std::str::from_utf8(raw).expect("有效 UTF-8 路径");
        if !zenpie_deps_guard::plugin_boundary::is_core_production_rust(rel) {
            continue;
        }
        let Ok(src) = std::fs::read_to_string(repo_root.join(rel)) else {
            continue;
        };
        for v in zenpie_deps_guard::plugin_boundary::check_core_plugin_coupling(rel, &src)
            .into_iter()
            .chain(zenpie_deps_guard::plugin_boundary::check_host_wasm_protocol_leak(rel, &src))
            .chain(zenpie_deps_guard::plugin_boundary::check_agent_hardcoding(
                rel, &src,
            ))
            .chain(zenpie_deps_guard::plugin_boundary::check_official_id_hardcoding(rel, &src))
        {
            violations.push(format!("[{}] {}", v.rule, v.detail));
        }
    }

    assert!(
        violations.is_empty(),
        "仓库违反插件边界 / 冻结 ABI / 网关模块白名单红线：\n{}",
        violations.join("\n")
    );
}
