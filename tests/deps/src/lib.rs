//! zenpie 架构守门规则的纯函数实现。
//!
//! 这里只做「元数据 → 违规列表」的判定，不碰进程与文件系统，
//! 便于用合成数据单测规则本身，避免守门测试退化成永远通过的空壳。
//!
//! 规则来源：docs/architecture/01-architecture.md
//! - §7 技术栈：全栈零 C 编译依赖，封禁一批会触发 `cc`/`cmake` 的 crate。
//! - §8 布局：`desktop` UI 层不依赖 `zenpie-core`/`zenpied`/`zenpie-plugin`；
//!   `zenpied` 不依赖图形框架与 `zenpie-agent`。

use cargo_metadata::{DependencyKind, Metadata, PackageId, Target};
use std::collections::{BTreeMap, BTreeSet};

/// 直接触发 C/C++ 编译的构建工具与封装（§7 封禁清单）。
pub const BANNED_BUILD_TOOLS: &[&str] = &["cc", "cmake", "embassy-build"];

/// 自带 C 源码、必须编译 C 的加密与压缩实现（§7 封禁清单）。
pub const BANNED_FFI_CRATES: &[&str] = &[
    "ring",
    "aws-lc-sys",
    "aws-lc-rs",
    "openssl-sys",
    "zstd-sys",
    "libz-sys",
    "bzip2-sys",
    "libsqlite3-sys",
    "freetype-sys",
];

/// 打包脚本里通过 `\0` 分隔字符串声明的分层依赖禁止边：`(from, to)`。
pub const FORBIDDEN_EDGES: &[(&str, &str)] = &[
    ("desktop", "zenpie-core"),
    ("desktop", "zenpied"),
    ("desktop", "zenpie-plugin"),
    ("desktop", "zenpie-host"),
    ("zenpied", "zenpie-agent"),
    ("zenpied", "desktop"),
    ("zenpie-agent", "zenpied"),
];

/// `desktop` 允许使用的图形框架；`zenpied` 侧一旦出现即视为越界。
pub const GRAPHICS_CRATES: &[&str] = &[
    "gpui",
    "gpui-component",
    "tray-icon",
    "muda",
    "resvg",
    "usvg",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    pub rule: &'static str,
    pub detail: String,
}

fn name_of(pkg_name: &str) -> &str {
    pkg_name
}

/// 规则 1：依赖树中不得出现会触发 C/C++ 编译的 crate。
pub fn check_banned_crates(metadata: &Metadata) -> Vec<Violation> {
    let mut out = Vec::new();
    for pkg in &metadata.packages {
        let mut banned: Vec<&str> = Vec::new();
        if BANNED_BUILD_TOOLS.contains(&name_of(&pkg.name)) {
            banned.push("build-tool");
        }
        if BANNED_FFI_CRATES.contains(&name_of(&pkg.name)) {
            banned.push("c-ffi");
        }
        if !banned.is_empty() {
            out.push(Violation {
                rule: "banned-crate",
                detail: format!(
                    "{} v{} ({}) 出现在依赖树中：{}",
                    pkg.name,
                    pkg.version,
                    banned.join("/"),
                    pkg.manifest_path
                ),
            });
        }
    }
    out
}

/// 规则 2：工作区成员之间不得出现 §8 禁止的分层依赖边。
pub fn check_forbidden_edges(metadata: &Metadata) -> Vec<Violation> {
    let members: BTreeSet<&PackageId> = metadata.workspace_members.iter().collect();
    let mut out = Vec::new();
    for node in metadata
        .resolve
        .as_ref()
        .map_or(&[][..], |r| r.nodes.as_slice())
    {
        if !members.contains(&node.id) {
            continue;
        }
        let Some(from) = metadata.packages.iter().find(|p| p.id == node.id) else {
            continue;
        };
        for dep in &node.deps {
            let Some(to) = metadata.packages.iter().find(|p| p.id == dep.pkg) else {
                continue;
            };
            for (forbidden_from, forbidden_to) in FORBIDDEN_EDGES {
                if from.name.as_str() == *forbidden_from && to.name.as_str() == *forbidden_to {
                    out.push(Violation {
                        rule: "layering",
                        detail: format!("{} → {} 违反 §8 分层约束", from.name, to.name),
                    });
                }
            }
        }
    }
    out
}

/// 规则 3：`zenpied` 不得把图形框架拉进网关依赖树。
pub fn check_daemon_is_headless(metadata: &Metadata) -> Vec<Violation> {
    let mut out = Vec::new();
    let Some(daemon) = metadata
        .packages
        .iter()
        .find(|p| p.name.as_str() == "zenpied")
    else {
        return out;
    };
    let Some(resolve) = metadata.resolve.as_ref() else {
        return out;
    };
    let by_id: BTreeMap<&PackageId, &cargo_metadata::Package> =
        metadata.packages.iter().map(|p| (&p.id, p)).collect();
    let mut stack = vec![&daemon.id];
    let mut seen: BTreeSet<&PackageId> = BTreeSet::new();
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        for node in resolve.nodes.iter().filter(|n| &n.id == id) {
            for dep in &node.deps {
                if dep
                    .dep_kinds
                    .iter()
                    .all(|k| k.kind == DependencyKind::Development)
                {
                    continue;
                }
                if let Some(pkg) = by_id.get(&dep.pkg) {
                    if GRAPHICS_CRATES.contains(&pkg.name.as_str()) {
                        out.push(Violation {
                            rule: "headless-daemon",
                            detail: format!("zenpied 依赖了图形框架 {}", pkg.name),
                        });
                    }
                    stack.push(&dep.pkg);
                }
            }
        }
    }
    out
}

/// 所有规则一起跑。
pub fn check_all(metadata: &Metadata) -> Vec<Violation> {
    let mut out = Vec::new();
    out.extend(check_banned_crates(metadata));
    out.extend(check_forbidden_edges(metadata));
    out.extend(check_daemon_is_headless(metadata));
    out
}

/// 工作区里没有 `[[bin]]` 之外落单的 crate（防止有人绕过 workspace 成员）。
pub fn workspace_crate_names(metadata: &Metadata) -> Vec<String> {
    let mut names: Vec<String> = metadata
        .packages
        .iter()
        .filter(|p| metadata.workspace_members.contains(&p.id))
        .map(|p| p.name.to_string())
        .collect();
    names.sort();
    names
}

/// 某个 crate 的 target 列表，用于断言「库/二进制形态符合预期」。
pub fn targets_of<'a>(metadata: &'a Metadata, name: &str) -> Vec<&'a Target> {
    metadata
        .packages
        .iter()
        .filter(|p| p.name.as_str() == name)
        .flat_map(|p| p.targets.iter())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metadata_from_json(json: &str) -> Metadata {
        serde_json::from_str(json).expect("合成 metadata 应当可解析")
    }

    /// 最小可解析的 metadata 骨架，方便各用例注入包与依赖边。
    fn metadata(packages: &str, nodes: &str, members: &str) -> Metadata {
        metadata_from_json(&format!(
            r#"{{
              "packages": [{packages}],
              "workspace_members": [{members}],
              "workspace_default_members": [{members}],
              "resolve": {{ "nodes": [{nodes}], "root": null }},
              "target_directory": "/tmp/target",
              "version": 1,
              "workspace_root": "/tmp"
            }}"#
        ))
    }

    fn package(id: &str, name: &str) -> String {
        format!(
            r#"{{"name":"{name}","version":"1.0.0","id":"{id}","license":null,
                "license_file":null,"description":null,"source":null,
                "dependencies":[],"targets":[],"features":{{}},
                "manifest_path":"/tmp/{name}/Cargo.toml","metadata":null,
                "publish":null,"authors":[],"categories":[],"keywords":[],
                "readme":null,"repository":null,"homepage":null,
                "documentation":null,"edition":"2024","links":null,
                "default_run":null,"rust_version":null}}"#
        )
    }

    fn node(id: &str, deps: &[&str]) -> String {
        let deps = deps
            .iter()
            .map(|d| {
                format!(
                    r#"{{"name":"{d}","pkg":"{d}","dep_kinds":[{{"kind":null,"target":null}}]}}"#
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        format!(r#"{{"id":"{id}","dependencies":[],"deps":[{deps}],"features":[]}}"#)
    }

    #[test]
    fn flags_banned_build_tool() {
        let md = metadata(
            &format!("{},{}", package("cc", "cc"), package("zenpied", "zenpied")),
            &node("zenpied", &["cc"]),
            r#""zenpied""#,
        );
        let violations = check_banned_crates(&md);
        assert_eq!(violations.len(), 1);
        assert_eq!(violations[0].rule, "banned-crate");
        assert!(violations[0].detail.contains("cc v1.0.0"));
    }

    #[test]
    fn flags_each_crypto_and_compression_offender() {
        let names = [
            "ring",
            "aws-lc-sys",
            "openssl-sys",
            "zstd-sys",
            "libz-sys",
            "libsqlite3-sys",
        ];
        for name in names {
            let md = metadata(
                &format!("{},{}", package(name, name), package("zenpied", "zenpied")),
                &node("zenpied", &[name]),
                r#""zenpied""#,
            );
            assert_eq!(check_banned_crates(&md).len(), 1, "{name} 必须被拦截");
        }
    }

    #[test]
    fn accepts_pure_rust_tree() {
        let md = metadata(
            &format!(
                "{},{},{}",
                package("zenpied", "zenpied"),
                package("tokio", "tokio"),
                package("rustls", "rustls")
            ),
            &node("zenpied", &["tokio", "rustls"]),
            r#""zenpied""#,
        );
        assert!(check_all(&md).is_empty(), "{:?}", check_all(&md));
    }

    #[test]
    fn flags_desktop_depending_on_core() {
        let md = metadata(
            &format!(
                "{},{}",
                package("desktop", "desktop"),
                package("zenpie-core", "zenpie-core")
            ),
            &format!(
                "{},{}",
                node("desktop", &["zenpie-core"]),
                node("zenpie-core", &[])
            ),
            r#""desktop","zenpie-core""#,
        );
        let violations = check_forbidden_edges(&md);
        assert_eq!(violations.len(), 1);
        assert_eq!(violations[0].rule, "layering");
        assert!(violations[0].detail.contains("desktop → zenpie-core"));
    }

    #[test]
    fn flags_desktop_depending_on_gateway_crates() {
        for target in ["zenpie-plugin", "zenpied", "zenpie-host"] {
            let md = metadata(
                &format!(
                    "{},{}",
                    package("desktop", "desktop"),
                    package(target, target)
                ),
                &format!("{},{}", node("desktop", &[target]), node(target, &[])),
                &format!(r#""desktop","{target}""#),
            );
            let violations = check_forbidden_edges(&md);
            assert_eq!(violations.len(), 1, "{target} 必须被拦截");
            assert!(violations[0].detail.contains(target));
        }
    }

    #[test]
    fn allows_unrelated_workspace_edges() {
        let md = metadata(
            &format!(
                "{},{},{}",
                package("desktop", "desktop"),
                package("zenpie-plugin", "zenpie-plugin"),
                package("zenpied", "zenpied")
            ),
            &format!(
                "{},{},{}",
                node("desktop", &[]),
                node("zenpie-plugin", &[]),
                node("zenpied", &[])
            ),
            r#""desktop","zenpie-plugin","zenpied""#,
        );
        assert!(check_forbidden_edges(&md).is_empty());
    }

    #[test]
    fn flags_daemon_pulling_graphics() {
        let md = metadata(
            &format!(
                "{},{},{}",
                package("zenpied", "zenpied"),
                package("gpui", "gpui"),
                package("gpui-component", "gpui-component")
            ),
            &format!(
                "{},{},{}",
                node("zenpied", &["gpui-component"]),
                node("gpui", &[]),
                node("gpui-component", &["gpui"])
            ),
            r#""zenpied","gpui","gpui-component""#,
        );
        let violations = check_daemon_is_headless(&md);
        let details = violations
            .iter()
            .map(|v| v.detail.clone())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(details.contains("gpui-component"), "{details}");
        assert!(details.contains("gpui"), "{details}");
    }

    #[test]
    fn ignores_dev_only_graphics_in_daemon() {
        let md = metadata_from_json(&format!(
            r#"{{
              "packages": [{},{}],
              "workspace_members": ["zenpied"],
              "workspace_default_members": ["zenpied"],
              "resolve": {{ "root": null, "nodes": [
                {{"id":"zenpied","dependencies":[],"features":[],
                  "deps":[{{"name":"gpui","pkg":"gpui",
                           "dep_kinds":[{{"kind":"dev","target":null}}]}}]}},
                {{"id":"gpui","dependencies":[],"deps":[],"features":[]}}
              ]}},
              "target_directory": "/tmp/target",
              "version": 1,
              "workspace_root": "/tmp"
            }}"#,
            package("zenpied", "zenpied"),
            package("gpui", "gpui")
        ));
        assert!(check_daemon_is_headless(&md).is_empty());
    }

    #[test]
    fn lists_workspace_members_sorted_and_unique() {
        let md = metadata(
            &format!(
                "{},{},{}",
                package("zenpie-x", "zenpie-x"),
                package("desktop", "desktop"),
                package("not-a-member", "not-a-member")
            ),
            &format!(
                "{},{},{}",
                node("zenpie-x", &[]),
                node("desktop", &[]),
                node("not-a-member", &[])
            ),
            r#""desktop","zenpie-x""#,
        );
        assert_eq!(workspace_crate_names(&md), vec!["desktop", "zenpie-x"]);
    }
}
