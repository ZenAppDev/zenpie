//! `wit/zenpie-plugin.wit` 的契约自检。
//!
//! 契约真源是仓库根目录的 `wit/zenpie-plugin.wit`（03-plugin-abi.md §3.1）。
//! 这里只做「文件存在、能被 WIT 解析器接受、世界与导出齐全」这三件事，
//! 防止规范文档与实现悄悄漂移。

use std::path::PathBuf;

fn contract_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../wit")
}

fn parse() -> wit_parser::Resolve {
    let mut resolve = wit_parser::Resolve::default();
    resolve
        .push_path(contract_path())
        .expect("wit/ 目录必须能被 WIT 解析器接受");
    resolve
}

#[test]
fn contract_parses() {
    let resolve = parse();
    assert!(resolve.worlds.len() > 0, "契约里至少要有一个 world 定义");
}

#[test]
fn all_nine_slots_have_a_world() {
    let resolve = parse();
    let worlds: Vec<&str> = resolve
        .worlds
        .iter()
        .map(|(_, world)| world.name.as_str())
        .collect();

    // 9 类槽位（01-architecture.md §1.1 + 14-protocol-translation.md）必须各有对应的 world，供加载器按槽位挑选实例化入口。
    for expected in [
        "provider-plugin",
        "router-plugin",
        "mcp-hub-plugin",
        "middleware-plugin",
        "observer-plugin",
        "protocol-plugin",
        "tools-plugin",
        "skills-hub-plugin",
        "agent-plugin",
    ] {
        assert!(
            worlds.contains(&expected),
            "缺少 world `{expected}`，当前有：{worlds:?}"
        );
    }
}

#[test]
fn package_identity_is_stable() {
    let resolve = parse();
    let pkg = resolve
        .packages
        .iter()
        .map(|(_, pkg)| pkg)
        .find(|pkg| pkg.name.namespace == "zenpie" && pkg.name.name == "plugin")
        .expect("包标识必须是 zenpie:plugin");
    assert_eq!(
        pkg.name
            .version
            .as_ref()
            .map(ToString::to_string)
            .as_deref(),
        Some(zenpie_abi::core::WIT_VERSION),
        "WIT 包版本必须与 ABI 常量表一致"
    );
}
