//! zenpie 架构守门规则的纯函数实现。
//!
//! 这里只做「元数据 → 违规列表」的判定，不碰进程与文件系统，
//! 便于用合成数据单测规则本身，避免守门测试退化成永远通过的空壳。
//!
//! 规则来源：docs/architecture/01-architecture.md
//! - §7 技术栈：全栈零 C 编译依赖，封禁一批会触发 `cc`/`cmake` 的 crate。
//! - §8 布局：`desktop` UI 层不依赖 `zenpie-core`/`zenpied`/`zenpie-plugin`；
//!   `zenpied` 不依赖图形框架与 `zenpie-agent`。

pub mod layers;

use cargo_metadata::{DependencyKind, Metadata, Package, PackageId, Target};
use std::collections::{BTreeMap, BTreeSet};

/// 确实会编译 C/C++ 源码、且无法通过特性开关关掉的 crate（§7 硬封禁清单）。
///
/// 判据是「crate 内含 `.c`/`.cc` 源文件并由 `cc` 编译」，不是「依赖树里出现过 `cc`」：
/// `psm` 只汇编 `.s`、`embed-resource` 只编 Windows 资源，二者都依赖 `cc` 但不编 C。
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

/// 构建期 C/C++ 编译器调用者（`cc` / `cmake` / `bindgen`）。
///
/// 这些本身不是 C 依赖，但每一个使用者都必须人工审计过，
/// 因此用 `AUDITED_CC_CONSUMERS` 白名单防守，新增一个就报错。
pub const BUILD_TOOL_CRATES: &[&str] = &["cc", "cmake", "bindgen"];

/// 允许间接引入 `cc` 的第三方 crate，键为 crate 名，值为审计结论。
///
/// 目前为空：工作区还没有真正接线图形与插件运行时。
/// 将来接入 `gpui`（psm 汇编、Windows 资源）、`wasmtime`（`helpers.c`）时，
/// 必须在这里逐条写明「编译的是什么、为什么不能去掉」，
/// 否则 `cc_consumer_must_be_audited` 会失败。
pub const AUDITED_CC_CONSUMERS: &[(&str, &str)] = &[];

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

/// 一条依赖边是否真的被激活。
///
/// `cargo metadata` 的 resolve 图会把**弱依赖特性**（`feat = ["dep?/feat"]`）指向的可选依赖也列成边，
/// 即使该可选依赖根本没有启用。实测例子：`rustls-webpki` 的 `alloc = ["ring?/alloc"]` 会让 `ring`
/// 出现在图里，但 `cargo tree --target all` 里没有它，也不会被编译。
///
/// 判定：只要父包对该依赖有一条非可选声明就算激活；全是可选声明时，必须有已启用的特性
/// 显式开启它（同名特性、`dep:x`、`x` 或 `x/feat`），`x?/feat` 不算。
fn edge_is_active(
    parent: &Package,
    enabled: &[cargo_metadata::FeatureName],
    child: &Package,
) -> bool {
    let decls: Vec<&cargo_metadata::Dependency> = parent
        .dependencies
        .iter()
        .filter(|d| d.name == child.name.as_str())
        .collect();
    if decls.is_empty() || decls.iter().any(|d| !d.optional) {
        return true;
    }
    decls.iter().any(|d| {
        let key = d.rename.as_deref().unwrap_or(&d.name);
        let dep_prefix = format!("{key}/");
        enabled.iter().any(|f| {
            f.as_str() == key
                || parent.features.get(f.as_str()).is_some_and(|entries| {
                    entries.iter().any(|e| {
                        e == key || *e == format!("dep:{key}") || e.starts_with(&dep_prefix)
                    })
                })
        })
    })
}

/// 从工作区成员出发、只沿真正被激活的边可达的包（及其激活的子边）。
///
/// 没有 resolve 信息时保守地把全部包当作激活。
pub fn active_graph(metadata: &Metadata) -> BTreeMap<&PackageId, Vec<&PackageId>> {
    let by_id: BTreeMap<&PackageId, &Package> =
        metadata.packages.iter().map(|p| (&p.id, p)).collect();
    let Some(resolve) = metadata.resolve.as_ref() else {
        return metadata
            .packages
            .iter()
            .map(|p| (&p.id, Vec::new()))
            .collect();
    };
    let nodes: BTreeMap<&PackageId, &cargo_metadata::Node> =
        resolve.nodes.iter().map(|n| (&n.id, n)).collect();
    let mut graph: BTreeMap<&PackageId, Vec<&PackageId>> = BTreeMap::new();
    let mut stack: Vec<&PackageId> = metadata.workspace_members.iter().collect();
    while let Some(id) = stack.pop() {
        if graph.contains_key(id) {
            continue;
        }
        let mut children = Vec::new();
        if let (Some(node), Some(parent)) = (nodes.get(id), by_id.get(id)) {
            for dep in &node.deps {
                let Some(child) = by_id.get(&dep.pkg) else {
                    continue;
                };
                if edge_is_active(parent, &node.features, child) {
                    children.push(&dep.pkg);
                    stack.push(&dep.pkg);
                }
            }
        }
        graph.insert(id, children);
    }
    graph
}

/// 规则 1：依赖树中不得出现会编译 C/C++ 源码的 crate。
pub fn check_banned_crates(metadata: &Metadata) -> Vec<Violation> {
    let active = active_graph(metadata);
    let mut out = Vec::new();
    for pkg in &metadata.packages {
        if !active.contains_key(&pkg.id) {
            continue;
        }
        if BANNED_FFI_CRATES.contains(&name_of(&pkg.name)) {
            out.push(Violation {
                rule: "banned-crate",
                detail: format!(
                    "{} v{} 会编译 C 源码，违反 §7 零 C 红线（{}）",
                    pkg.name, pkg.version, pkg.manifest_path
                ),
            });
        }
    }
    out
}

/// 规则 1b：每一个间接引入 `cc`/`cmake`/`bindgen` 的 crate 都必须在白名单里。
///
/// 白名单为空时，只要树里出现构建工具就会失败；
/// 这是故意的——接入新依赖时强制写下审计结论，而不是静默放行。
pub fn check_cc_consumers(metadata: &Metadata) -> Vec<Violation> {
    if metadata.resolve.is_none() {
        return Vec::new();
    }
    let by_id: BTreeMap<&PackageId, &Package> =
        metadata.packages.iter().map(|p| (&p.id, p)).collect();

    // 只看真正被激活的边：哪些包直接拉到了构建工具。
    let mut consumers: BTreeSet<String> = BTreeSet::new();
    for (id, children) in active_graph(metadata) {
        let Some(pkg) = by_id.get(id) else {
            continue;
        };
        if BUILD_TOOL_CRATES.contains(&pkg.name.as_str()) {
            continue;
        }
        let pulls_build_tool = children.iter().any(|child| {
            by_id
                .get(child)
                .is_some_and(|dep_pkg| BUILD_TOOL_CRATES.contains(&dep_pkg.name.as_str()))
        });
        if pulls_build_tool {
            consumers.insert(pkg.name.to_string());
        }
    }

    let audited: BTreeSet<&str> = AUDITED_CC_CONSUMERS.iter().map(|(n, _)| *n).collect();
    consumers
        .into_iter()
        .filter(|name| !audited.contains(name.as_str()))
        .map(|name| Violation {
            rule: "unaudited-cc-consumer",
            detail: format!(
                "{name} 会调用 C/C++ 构建工具，但未在 AUDITED_CC_CONSUMERS 登记审计结论"
            ),
        })
        .collect()
}

/// 规则 2：依赖边必须落在 `layers` 分层表的允许集内。
///
/// 用允许集而非禁止边，新增 crate 默认什么都依赖不了，必须显式登记。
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
        let Some(from_layer) = layers::layer_of(from.name.as_str()) else {
            out.push(Violation {
                rule: "layering",
                detail: format!("{} 未登记在 layers 分层表中", from.name),
            });
            continue;
        };
        for dep in &node.deps {
            let Some(to) = metadata.packages.iter().find(|p| p.id == dep.pkg) else {
                continue;
            };
            // 只约束工作区内部边；第三方 crate 由 deny.toml 与 banned-crate 规则负责
            if !members.contains(&to.id) {
                continue;
            }
            if !from_layer.allows.contains(&to.name.as_str()) {
                out.push(Violation {
                    rule: "layering",
                    detail: format!(
                        "{}（{}）不允许依赖 {}，见 §8 与 tests/deps/src/layers.rs",
                        from.name, from_layer.role, to.name
                    ),
                });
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
    out.extend(check_cc_consumers(metadata));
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
    fn flags_banned_c_crate() {
        let md = metadata(
            &format!(
                "{},{}",
                package("ring", "ring"),
                package("zenpied", "zenpied")
            ),
            &node("zenpied", &["ring"]),
            r#""zenpied""#,
        );
        let violations = check_banned_crates(&md);
        assert_eq!(violations.len(), 1);
        assert_eq!(violations[0].rule, "banned-crate");
        assert!(violations[0].detail.contains("ring v1.0.0"));
    }

    #[test]
    fn flags_each_crypto_and_compression_offender() {
        let names = [
            "ring",
            "aws-lc-rs",
            "aws-lc-sys",
            "openssl-sys",
            "zstd-sys",
            "libz-sys",
            "bzip2-sys",
            "libsqlite3-sys",
            "freetype-sys",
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

    /// `cc` 本身不报 banned-crate：它是构建工具，不代表真的编译了 C。
    #[test]
    fn build_tool_itself_is_not_a_banned_crate() {
        let md = metadata(
            &format!("{},{}", package("cc", "cc"), package("zenpied", "zenpied")),
            &node("zenpied", &["cc"]),
            r#""zenpied""#,
        );
        assert!(check_banned_crates(&md).is_empty());
    }

    /// 但只要拉了 `cc` 又没登记审计结论，就必须报出来。
    #[test]
    fn flags_unaudited_cc_consumer() {
        let md = metadata(
            &format!(
                "{},{},{}",
                package("zenpied", "zenpied"),
                package("unvetted-sys", "unvetted-sys"),
                package("cc", "cc")
            ),
            &format!(
                "{},{},{}",
                node("zenpied", &["unvetted-sys"]),
                node("unvetted-sys", &["cc"]),
                node("cc", &[])
            ),
            r#""zenpied""#,
        );
        let violations = check_cc_consumers(&md);
        assert_eq!(violations.len(), 1);
        assert_eq!(violations[0].rule, "unaudited-cc-consumer");
        assert!(violations[0].detail.contains("unvetted-sys"));
    }

    /// 弱依赖特性（`dep?/feat`）不会激活可选依赖；显式开启（`dep:x` 或同名特性）才算。
    #[test]
    fn weak_optional_dependency_is_not_active() {
        let parent = |features: &str| {
            format!(
                r#"{{"name":"webpki","version":"1.0.0","id":"webpki","license":null,
                "license_file":null,"description":null,"source":null,
                "dependencies":[{{"name":"ring","source":null,"req":"^0.17","kind":null,
                  "rename":null,"optional":true,"uses_default_features":false,"features":[],
                  "target":null,"registry":null,"path":null}}],
                "targets":[],"features":{features},
                "manifest_path":"/tmp/webpki/Cargo.toml","metadata":null,
                "publish":null,"authors":[],"categories":[],"keywords":[],
                "readme":null,"repository":null,"homepage":null,
                "documentation":null,"edition":"2024","links":null,
                "default_run":null,"rust_version":null}}"#
            )
        };
        let build = |features: &str, enabled: &str| {
            metadata_from_json(&format!(
                r#"{{
                  "packages": [{},{},{}],
                  "workspace_members": ["zenpied"],
                  "workspace_default_members": ["zenpied"],
                  "resolve": {{ "root": null, "nodes": [
                    {{"id":"zenpied","dependencies":[],"features":[],
                      "deps":[{{"name":"webpki","pkg":"webpki","dep_kinds":[{{"kind":null,"target":null}}]}}]}},
                    {{"id":"webpki","dependencies":[],"features":[{enabled}],
                      "deps":[{{"name":"ring","pkg":"ring","dep_kinds":[{{"kind":null,"target":null}}]}}]}},
                    {{"id":"ring","dependencies":[],"deps":[],"features":[]}}
                  ]}},
                  "target_directory": "/tmp/target",
                  "version": 1,
                  "workspace_root": "/tmp"
                }}"#,
                package("zenpied", "zenpied"),
                parent(features),
                package("ring", "ring")
            ))
        };
        let weak = build(r#"{"alloc":["ring?/alloc"]}"#, r#""alloc""#);
        assert!(check_banned_crates(&weak).is_empty(), "弱依赖不应视为激活");
        let strong = build(
            r#"{"alloc":["ring?/alloc"],"ring":["dep:ring"]}"#,
            r#""alloc","ring""#,
        );
        assert_eq!(check_banned_crates(&strong).len(), 1, "显式开启必须拦截");
        let via_sub = build(r#"{"fast":["ring/alloc"]}"#, r#""fast""#);
        assert_eq!(
            check_banned_crates(&via_sub).len(),
            1,
            "`ring/alloc` 会激活 ring"
        );
    }

    /// 审计白名单是唯一的放行口，接入图形/插件运行时前必须保持为空。
    #[test]
    fn audited_cc_consumer_list_starts_empty() {
        assert!(AUDITED_CC_CONSUMERS.is_empty());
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
        assert!(
            violations[0].detail.contains("desktop")
                && violations[0].detail.contains("zenpie-core")
        );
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
