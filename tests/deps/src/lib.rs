pub mod hygiene;
pub mod layers;
pub mod plugin_boundary;
pub mod tree;

use cargo_metadata::{DependencyKind, Metadata, Package, PackageId, Target};
use std::collections::{BTreeMap, BTreeSet};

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

pub const BUILD_TOOL_CRATES: &[&str] = &["cc", "cmake", "bindgen"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuditedCc {
    pub name: &'static str,
    pub os: &'static [&'static str],
    pub reason: &'static str,
}

pub const GATEWAY_AUDITED_CC_CONSUMERS: &[AuditedCc] = &[
    AuditedCc {
        name: "libmimalloc-sys",
        os: &["windows", "macos", "linux"],
        reason: "zenpie 可执行入口经 mimalloc 启用微软高性能全局分配器（MIT），编译 mimalloc v3 static.c；仅限可执行入口，gateway/core/host 严禁引入",
    },
    AuditedCc {
        name: "embed-resource",
        os: &["windows", "macos", "linux"],
        reason: "zenpie 的 Windows build-dependency：只在 Windows 用 rc.exe 嵌入品牌 .ico 资源，不编译 C；仅限可执行入口，非 Windows 为空操作",
    },
    AuditedCc {
        name: "vswhom-sys",
        os: &["windows", "macos", "linux"],
        reason: "embed-resource 的构建脚本依赖：仅当构建主机是 Windows MSVC 时编译一个定位 Visual Studio 的 C++ 小文件",
    },
];

pub const AUDITED_CC_CONSUMERS: &[AuditedCc] = &[
    AuditedCc {
        name: "libmimalloc-sys",
        os: &["windows", "macos", "linux"],
        reason: "zenpie 可执行入口经 mimalloc 启用微软高性能全局分配器（MIT），编译 mimalloc v3 static.c",
    },
    AuditedCc {
        name: "embed-resource",
        os: &["windows", "macos", "linux"],
        reason: "zenpie 的 Windows build-dependency：只在 Windows 用 rc.exe 编译 .rc 资源，不编译 C；其他平台为空操作",
    },
    AuditedCc {
        name: "vswhom-sys",
        os: &["windows", "macos", "linux"],
        reason: "embed-resource 的构建脚本依赖：仅当构建主机是 Windows MSVC 时编译一个定位 Visual Studio 的 C++ 小文件",
    },
    AuditedCc {
        name: "wayland-backend",
        os: &["linux"],
        reason: "cpui 经 winit/softbuffer 在 Linux 下启用 wayland-backend 的 log 特性，编译 log_shim.c 转发 libwayland 日志；仅桌面 Linux",
    },
];

pub const DESKTOP_BANNED_EXCEPTIONS: &[(&str, &str)] = &[];

pub const CORE_ZERO_C_ROOTS: &[&str] = &["zenpie-gateway", "zenpie-host", "zenpie-core"];

pub const HEADLESS_BIN_ROOT: &str = "zenpie";

pub const GATEWAY_ROOTS: &[&str] = &["zenpie-gateway", "zenpie-host", "zenpie-core"];

pub const PLATFORMS: &[(&str, &str)] = &[
    ("aarch64-apple-darwin", "macos"),
    ("x86_64-unknown-linux-gnu", "linux"),
    ("x86_64-pc-windows-msvc", "windows"),
];

pub const GRAPHICS_CRATES: &[&str] = &[
    "cpui",
    "cpui-render",
    "cpui-desktop",
    "cpui-icons",
    "winit",
    "softbuffer",
    "gpui",
    "gpui-pre",
    "gpui-kit",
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

pub fn check_banned_crates(metadata: &Metadata) -> Vec<Violation> {
    check_banned_crates_for(metadata, None)
}

pub fn check_banned_crates_for(metadata: &Metadata, os: Option<&str>) -> Vec<Violation> {
    let active = active_graph(metadata);
    let mut out = Vec::new();
    for pkg in &metadata.packages {
        if !active.contains_key(&pkg.id) {
            continue;
        }
        let exempt = os.is_some_and(|os| {
            DESKTOP_BANNED_EXCEPTIONS
                .iter()
                .any(|(name, allowed)| *name == pkg.name.as_str() && *allowed == os)
        });
        if exempt {
            continue;
        }
        if BANNED_FFI_CRATES.contains(&pkg.name.as_str()) {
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

pub fn check_cc_consumers(metadata: &Metadata) -> Vec<Violation> {
    check_cc_consumers_for(metadata, None)
}

fn cc_consumers(metadata: &Metadata) -> BTreeMap<String, &PackageId> {
    let by_id: BTreeMap<&PackageId, &Package> =
        metadata.packages.iter().map(|p| (&p.id, p)).collect();
    let mut out = BTreeMap::new();
    for (id, children) in active_graph(metadata) {
        let Some(pkg) = by_id.get(id) else {
            continue;
        };
        if BUILD_TOOL_CRATES.contains(&pkg.name.as_str()) {
            continue;
        }
        let pulls = children.iter().any(|child| {
            by_id
                .get(child)
                .is_some_and(|dep| BUILD_TOOL_CRATES.contains(&dep.name.as_str()))
        });
        if pulls {
            out.insert(pkg.name.to_string(), id);
        }
    }
    out
}

pub fn check_cc_consumers_for(metadata: &Metadata, os: Option<&str>) -> Vec<Violation> {
    if metadata.resolve.is_none() {
        return Vec::new();
    }
    let audited: BTreeSet<&str> = AUDITED_CC_CONSUMERS
        .iter()
        .filter(|a| os.is_none_or(|os| a.os.contains(&os)))
        .map(|a| a.name)
        .collect();
    cc_consumers(metadata)
        .into_keys()
        .filter(|name| !audited.contains(name.as_str()))
        .map(|name| Violation {
            rule: "unaudited-cc-consumer",
            detail: format!(
                "{name} 会调用 C/C++ 构建工具，但未在 AUDITED_CC_CONSUMERS 登记审计结论"
            ),
        })
        .collect()
}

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

pub fn check_daemon_is_headless(metadata: &Metadata) -> Vec<Violation> {
    let mut out = Vec::new();
    let Some(daemon) = metadata
        .packages
        .iter()
        .find(|p| p.name.as_str() == "zenpie-gateway")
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
                            detail: format!("zenpie-gateway 依赖了图形框架 {}", pkg.name),
                        });
                    }
                    stack.push(&dep.pkg);
                }
            }
        }
    }
    out
}

pub fn check_gateway_zero_c(metadata: &Metadata) -> Vec<Violation> {
    let graph = active_graph(metadata);
    let by_id: BTreeMap<&PackageId, &Package> =
        metadata.packages.iter().map(|p| (&p.id, p)).collect();
    let consumers: BTreeSet<&PackageId> = cc_consumers(metadata).into_values().collect();
    let gateway_audited: BTreeSet<&str> = GATEWAY_AUDITED_CC_CONSUMERS
        .iter()
        .map(|a| a.name)
        .collect();
    let mut out = Vec::new();
    for root in GATEWAY_ROOTS {
        let Some(start) = metadata
            .packages
            .iter()
            .find(|p| p.name.as_str() == *root && metadata.workspace_members.contains(&p.id))
        else {
            continue;
        };
        let strict_zero_c = CORE_ZERO_C_ROOTS.contains(root);
        let mut stack = vec![&start.id];
        let mut seen = BTreeSet::new();
        while let Some(id) = stack.pop() {
            if !seen.insert(id) {
                continue;
            }
            if let Some(pkg) = by_id.get(id) {
                let banned = BANNED_FFI_CRATES.contains(&pkg.name.as_str());
                let disallowed_cc = consumers.contains(id)
                    && (strict_zero_c || !gateway_audited.contains(pkg.name.as_str()));
                if banned || disallowed_cc {
                    out.push(Violation {
                        rule: "gateway-zero-c",
                        detail: format!(
                            "网关根 {root} 可达 {}，违反 ADR-0021 零 C 分层边界",
                            pkg.name
                        ),
                    });
                }
            }
            if let Some(children) = graph.get(id) {
                stack.extend(children.iter().copied());
            }
        }
    }
    out.sort_by(|a, b| a.detail.cmp(&b.detail));
    out.dedup();
    out
}

pub fn check_all(metadata: &Metadata) -> Vec<Violation> {
    check_all_for(metadata, None)
}

pub fn check_all_for(metadata: &Metadata, os: Option<&str>) -> Vec<Violation> {
    let mut out = Vec::new();
    out.extend(check_banned_crates_for(metadata, os));
    out.extend(check_cc_consumers_for(metadata, os));
    out.extend(check_gateway_zero_c(metadata));
    out.extend(check_forbidden_edges(metadata));
    out.extend(check_daemon_is_headless(metadata));
    out
}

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
                package("zenpie-gateway", "zenpie-gateway")
            ),
            &node("zenpie-gateway", &["ring"]),
            r#""zenpie-gateway""#,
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
                &format!(
                    "{},{}",
                    package(name, name),
                    package("zenpie-gateway", "zenpie-gateway")
                ),
                &node("zenpie-gateway", &[name]),
                r#""zenpie-gateway""#,
            );
            assert_eq!(check_banned_crates(&md).len(), 1, "{name} 必须被拦截");
        }
    }

    #[test]
    fn build_tool_itself_is_not_a_banned_crate() {
        let md = metadata(
            &format!(
                "{},{}",
                package("cc", "cc"),
                package("zenpie-gateway", "zenpie-gateway")
            ),
            &node("zenpie-gateway", &["cc"]),
            r#""zenpie-gateway""#,
        );
        assert!(check_banned_crates(&md).is_empty());
    }

    #[test]
    fn flags_unaudited_cc_consumer() {
        let md = metadata(
            &format!(
                "{},{},{}",
                package("zenpie-gateway", "zenpie-gateway"),
                package("unvetted-sys", "unvetted-sys"),
                package("cc", "cc")
            ),
            &format!(
                "{},{},{}",
                node("zenpie-gateway", &["unvetted-sys"]),
                node("unvetted-sys", &["cc"]),
                node("cc", &[])
            ),
            r#""zenpie-gateway""#,
        );
        let violations = check_cc_consumers(&md);
        assert_eq!(violations.len(), 1);
        assert_eq!(violations[0].rule, "unaudited-cc-consumer");
        assert!(violations[0].detail.contains("unvetted-sys"));
    }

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
                  "workspace_members": ["zenpie-gateway"],
                  "workspace_default_members": ["zenpie-gateway"],
                  "resolve": {{ "root": null, "nodes": [
                    {{"id":"zenpie-gateway","dependencies":[],"features":[],
                      "deps":[{{"name":"webpki","pkg":"webpki","dep_kinds":[{{"kind":null,"target":null}}]}}]}},
                    {{"id":"webpki","dependencies":[],"features":[{enabled}],
                      "deps":[{{"name":"ring","pkg":"ring","dep_kinds":[{{"kind":null,"target":null}}]}}]}},
                    {{"id":"ring","dependencies":[],"deps":[],"features":[]}}
                  ]}},
                  "target_directory": "/tmp/target",
                  "version": 1,
                  "workspace_root": "/tmp"
                }}"#,
                package("zenpie-gateway", "zenpie-gateway"),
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

    #[test]
    fn audited_cc_consumers_are_documented_desktop_sources() {
        for a in GATEWAY_AUDITED_CC_CONSUMERS
            .iter()
            .chain(AUDITED_CC_CONSUMERS.iter())
        {
            assert!(!a.os.is_empty() && a.reason.chars().count() > 10, "{a:?}");
            assert!(
                a.os.iter()
                    .all(|os| ["macos", "linux", "windows"].contains(os)),
                "{a:?}"
            );
        }
        let gw_names: Vec<&str> = GATEWAY_AUDITED_CC_CONSUMERS
            .iter()
            .map(|a| a.name)
            .collect();
        assert_eq!(
            gw_names,
            ["libmimalloc-sys", "embed-resource", "vswhom-sys"]
        );
        let names: Vec<&str> = AUDITED_CC_CONSUMERS.iter().map(|a| a.name).collect();
        assert_eq!(
            names,
            [
                "libmimalloc-sys",
                "embed-resource",
                "vswhom-sys",
                "wayland-backend"
            ]
        );
    }

    #[test]
    fn desktop_has_no_banned_ffi_exceptions() {
        assert!(DESKTOP_BANNED_EXCEPTIONS.is_empty());
        let md = metadata(
            &format!(
                "{},{}",
                package("zenpie-desktop", "zenpie-desktop"),
                package("freetype-sys", "freetype-sys")
            ),
            &node("zenpie-desktop", &["freetype-sys"]),
            r#""zenpie-desktop""#,
        );
        assert_eq!(check_banned_crates_for(&md, Some("linux")).len(), 1);
        assert_eq!(check_banned_crates_for(&md, Some("macos")).len(), 1);
        assert_eq!(check_banned_crates_for(&md, Some("windows")).len(), 1);
        assert_eq!(check_banned_crates_for(&md, None).len(), 1);
    }

    #[test]
    fn gateway_tree_enforces_adr_0012_boundary() {
        let md_desktop_cc = metadata(
            &format!(
                "{},{},{}",
                package("zenpie-gateway", "zenpie-gateway"),
                package("wayland-backend", "wayland-backend"),
                package("cc", "cc")
            ),
            &format!(
                "{},{},{}",
                node("zenpie-gateway", &["wayland-backend"]),
                node("wayland-backend", &["cc"]),
                node("cc", &[])
            ),
            r#""zenpie-gateway""#,
        );
        assert!(
            check_cc_consumers_for(&md_desktop_cc, Some("linux")).is_empty(),
            "全工作区白名单放行桌面 Linux 使用"
        );
        let v = check_gateway_zero_c(&md_desktop_cc);
        assert_eq!(v.len(), 1, "{v:?}");
        assert_eq!(v[0].rule, "gateway-zero-c");

        for root in CORE_ZERO_C_ROOTS {
            for allowed in ["libmimalloc-sys", "embed-resource", "vswhom-sys"] {
                let md = metadata(
                    &format!(
                        "{},{},{}",
                        package(root, root),
                        package(allowed, allowed),
                        package("cc", "cc")
                    ),
                    &format!(
                        "{},{},{}",
                        node(root, &[allowed]),
                        node(allowed, &["cc"]),
                        node("cc", &[])
                    ),
                    &format!(r#""{root}""#),
                );
                let violations = check_gateway_zero_c(&md);
                assert_eq!(
                    violations.len(),
                    1,
                    "{allowed} 在 {root} 中必须被拦截: {violations:?}"
                );
                assert_eq!(violations[0].rule, "gateway-zero-c");
            }
        }
    }

    #[test]
    fn accepts_pure_rust_tree() {
        let md = metadata(
            &format!(
                "{},{},{}",
                package("zenpie-gateway", "zenpie-gateway"),
                package("tokio", "tokio"),
                package("rustls", "rustls")
            ),
            &node("zenpie-gateway", &["tokio", "rustls"]),
            r#""zenpie-gateway""#,
        );
        assert!(check_all(&md).is_empty(), "{:?}", check_all(&md));
    }

    #[test]
    fn flags_desktop_depending_on_core() {
        let md = metadata(
            &format!(
                "{},{}",
                package("zenpie-desktop", "zenpie-desktop"),
                package("zenpie-core", "zenpie-core")
            ),
            &format!(
                "{},{}",
                node("zenpie-desktop", &["zenpie-core"]),
                node("zenpie-core", &[])
            ),
            r#""zenpie-desktop","zenpie-core""#,
        );
        let violations = check_forbidden_edges(&md);
        assert_eq!(violations.len(), 1);
        assert_eq!(violations[0].rule, "layering");
        assert!(
            violations[0].detail.contains("zenpie-desktop")
                && violations[0].detail.contains("zenpie-core")
        );
    }

    #[test]
    fn flags_desktop_depending_on_gateway_crates() {
        for target in ["zenpie-plugin", "zenpie-gateway", "zenpie-host", "zenpie"] {
            let md = metadata(
                &format!(
                    "{},{}",
                    package("zenpie-desktop", "zenpie-desktop"),
                    package(target, target)
                ),
                &format!(
                    "{},{}",
                    node("zenpie-desktop", &[target]),
                    node(target, &[])
                ),
                &format!(r#""zenpie-desktop","{target}""#),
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
                package("zenpie-desktop", "zenpie-desktop"),
                package("zenpie-plugin", "zenpie-plugin"),
                package("zenpie-gateway", "zenpie-gateway")
            ),
            &format!(
                "{},{},{}",
                node("zenpie-desktop", &[]),
                node("zenpie-plugin", &[]),
                node("zenpie-gateway", &[])
            ),
            r#""zenpie-desktop","zenpie-plugin","zenpie-gateway""#,
        );
        assert!(check_forbidden_edges(&md).is_empty());
    }

    #[test]
    fn flags_daemon_pulling_graphics() {
        let md = metadata(
            &format!(
                "{},{},{}",
                package("zenpie-gateway", "zenpie-gateway"),
                package("cpui", "cpui"),
                package("cpui-render", "cpui-render")
            ),
            &format!(
                "{},{},{}",
                node("zenpie-gateway", &["cpui"]),
                node("cpui", &["cpui-render"]),
                node("cpui-render", &[])
            ),
            r#""zenpie-gateway","cpui","cpui-render""#,
        );
        let violations = check_daemon_is_headless(&md);
        let details = violations
            .iter()
            .map(|v| v.detail.clone())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(details.contains("cpui"), "{details}");
        assert!(details.contains("cpui-render"), "{details}");
    }

    #[test]
    fn ignores_dev_only_graphics_in_daemon() {
        let md = metadata_from_json(&format!(
            r#"{{
              "packages": [{},{}],
              "workspace_members": ["zenpie-gateway"],
              "workspace_default_members": ["zenpie-gateway"],
              "resolve": {{ "root": null, "nodes": [
                {{"id":"zenpie-gateway","dependencies":[],"features":[],
                  "deps":[{{"name":"gpui","pkg":"gpui",
                           "dep_kinds":[{{"kind":"dev","target":null}}]}}]}},
                {{"id":"gpui","dependencies":[],"deps":[],"features":[]}}
              ]}},
              "target_directory": "/tmp/target",
              "version": 1,
              "workspace_root": "/tmp"
            }}"#,
            package("zenpie-gateway", "zenpie-gateway"),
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
                package("zenpie-desktop", "zenpie-desktop"),
                package("not-a-member", "not-a-member")
            ),
            &format!(
                "{},{},{}",
                node("zenpie-x", &[]),
                node("zenpie-desktop", &[]),
                node("not-a-member", &[])
            ),
            r#""zenpie-desktop","zenpie-x""#,
        );
        assert_eq!(
            workspace_crate_names(&md),
            vec!["zenpie-desktop", "zenpie-x"]
        );
    }
}
