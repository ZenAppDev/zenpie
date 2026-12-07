//! 架构守门集成测试：对真实工作区跑 §7 / §8 的规则。
//!
//! 这一层不重复规则逻辑，只负责把 `cargo metadata` 的真结果喂给
//! `zenpie_deps_guard`，因此规则单测（`src/lib.rs`）失败时这里一定也失败。

use zenpie_deps_guard::{Violation, check_all, workspace_crate_names};

fn workspace_metadata() -> cargo_metadata::Metadata {
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("Cargo.toml");
    // 不传 --all-features：默认视角即「本平台实际会编译的依赖树」，
    // 跨平台差异由 deny.toml 的 [[bans]] 与 CI 三平台矩阵兜住。
    cargo_metadata::MetadataCommand::new()
        .manifest_path(manifest)
        .exec()
        .expect("必须能读取工作区元数据")
}

fn report(violations: &[Violation]) -> String {
    violations
        .iter()
        .map(|v| format!("[{}] {}", v.rule, v.detail))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn workspace_builds_with_zero_c_dependencies() {
    let md = workspace_metadata();
    let violations: Vec<_> = check_all(&md)
        .into_iter()
        .filter(|v| v.rule == "banned-crate")
        .collect();
    assert!(
        violations.is_empty(),
        "依赖树违反 §7 零 C 编译红线：\n{}",
        report(&violations)
    );
}

#[test]
fn workspace_respects_module_layering() {
    let md = workspace_metadata();
    let violations: Vec<_> = check_all(&md)
        .into_iter()
        .filter(|v| v.rule != "banned-crate")
        .collect();
    assert!(
        violations.is_empty(),
        "工作区违反 §8 分层约束：\n{}",
        report(&violations)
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
        "zenpie-plugin-test",
        "zenpie-api",
        "zenpie-client",
        "zenpie-edit",
        "zenpie-x",
        "zenpie-host",
        "zenpie-core",
        "zenpied",
        "zenpie-agent",
        "desktop",
    ] {
        assert!(
            names.iter().any(|n| n == expected),
            "§8 布局缺少 crate `{expected}`，当前成员：{names:?}"
        );
    }
}
