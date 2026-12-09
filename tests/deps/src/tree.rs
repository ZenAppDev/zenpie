//! 基于 `cargo tree --target <triple>` 的零 C 判定（ADR-0012）。
//!
//! 为什么不用 `cargo metadata`：metadata 的特性是**跨全部目标平台统一**计算的，即使加了
//! `--filter-platform` 也一样。gpui-kit 资源包只在 wasm 上依赖 `reqwest + rustls/ring`，
//! 却会让 macOS / Linux / Windows 的元数据里 `rustls` 也带上 `ring` 特性，产生假阳性。
//! `cargo tree --target` 走 resolver v2，和该平台真实构建一致。
//!
//! 输入是 `cargo tree --prefix depth -f "{p}"` 的输出：每行 `<深度><包名> v<版本> [(路径)] [(*)]`。

use std::collections::{BTreeMap, BTreeSet};

use crate::{
    AUDITED_CC_CONSUMERS, BANNED_FFI_CRATES, BUILD_TOOL_CRATES, DESKTOP_BANNED_EXCEPTIONS,
    GATEWAY_AUDITED_CC_CONSUMERS, Violation,
};

/// 一棵依赖树：出现过的包与父子关系（按包名，版本差异不影响零 C 判定）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TreeGraph {
    /// 出现过的包名。
    pub nodes: BTreeSet<String>,
    /// 父 → 直接子。
    pub children: BTreeMap<String, BTreeSet<String>>,
}

/// 解析 `cargo tree --prefix depth -f "{p}"` 的输出。
pub fn parse(output: &str) -> TreeGraph {
    let mut graph = TreeGraph::default();
    let mut stack: Vec<String> = Vec::new();
    for line in output.lines() {
        let digits = line.chars().take_while(char::is_ascii_digit).count();
        if digits == 0 {
            continue;
        }
        let Ok(depth) = line[..digits].parse::<usize>() else {
            continue;
        };
        let Some(name) = line[digits..].split_whitespace().next() else {
            continue;
        };
        stack.truncate(depth);
        if let Some(parent) = stack.last() {
            graph
                .children
                .entry(parent.clone())
                .or_default()
                .insert(name.to_string());
        }
        graph.nodes.insert(name.to_string());
        stack.push(name.to_string());
    }
    graph
}

impl TreeGraph {
    /// 直接拉到 `cc` / `cmake` / `bindgen` 的包。
    pub fn cc_consumers(&self) -> BTreeSet<&str> {
        self.children
            .iter()
            .filter(|(parent, kids)| {
                !BUILD_TOOL_CRATES.contains(&parent.as_str())
                    && kids.iter().any(|k| BUILD_TOOL_CRATES.contains(&k.as_str()))
            })
            .map(|(p, _)| p.as_str())
            .collect()
    }
}

/// 零 C 判定范围（ADR-0012）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeScope {
    /// 核心与宿主库（`zenpie-host` / `zenpie-core`）：零豁免，严禁任何 C 源码与构建工具使用者。
    CoreZeroC,
    /// 网关可执行入口（`zenpied`）：严禁 `BANNED_FFI_CRATES`，仅放行 [`GATEWAY_AUDITED_CC_CONSUMERS`]（`libmimalloc-sys`、`embed-resource`、`vswhom-sys`）。
    GatewayBin,
    /// 全工作区（含桌面端）：按 `os` 套用桌面豁免与 [`AUDITED_CC_CONSUMERS`]。
    Workspace,
}

/// 零 C 判定（兼容入口：`gateway = true` 对应 [`TreeScope::CoreZeroC`]，`false` 对应 [`TreeScope::Workspace`]）。
pub fn check_zero_c(tree: &TreeGraph, os: &str, gateway: bool) -> Vec<Violation> {
    check_zero_c_scope(
        tree,
        os,
        if gateway {
            TreeScope::CoreZeroC
        } else {
            TreeScope::Workspace
        },
    )
}

/// 按分层范围执行零 C 判定（ADR-0012）。
pub fn check_zero_c_scope(tree: &TreeGraph, os: &str, scope_kind: TreeScope) -> Vec<Violation> {
    let mut out = Vec::new();
    let (scope, strict_rule) = match scope_kind {
        TreeScope::CoreZeroC => ("核心/宿主", true),
        TreeScope::GatewayBin => ("网关", true),
        TreeScope::Workspace => ("工作区", false),
    };
    for name in &tree.nodes {
        let exempt = scope_kind == TreeScope::Workspace
            && DESKTOP_BANNED_EXCEPTIONS
                .iter()
                .any(|(n, allowed)| n == name && *allowed == os);
        if BANNED_FFI_CRATES.contains(&name.as_str()) && !exempt {
            out.push(Violation {
                rule: if strict_rule {
                    "gateway-zero-c"
                } else {
                    "banned-crate"
                },
                detail: format!("{scope}树（{os}）出现会编译 C 源码的 {name}"),
            });
        }
    }
    let audited_list: &[crate::AuditedCc] = match scope_kind {
        TreeScope::CoreZeroC => &[],
        TreeScope::GatewayBin => GATEWAY_AUDITED_CC_CONSUMERS,
        TreeScope::Workspace => AUDITED_CC_CONSUMERS,
    };
    for name in tree.cc_consumers() {
        let audited = audited_list
            .iter()
            .any(|a| a.name == name && a.os.contains(&os));
        if !audited {
            out.push(Violation {
                rule: if strict_rule {
                    "gateway-zero-c"
                } else {
                    "unaudited-cc-consumer"
                },
                detail: format!(
                    "{scope}树（{os}）中 {name} 会调用 C/C++ 构建工具，未在允许白名单登记"
                ),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
0desktop v0.0.0 (/w/crates/desktop)
1gpui-kit v0.13.0
2zed-font-kit v0.14.1
3freetype-sys v0.20.1
4cc v1.13.0
2embed-resource v3.0.12
3cc v1.13.0 (*)
1zenpie-decl v0.0.0 (/w/crates/zenpie-decl)
0zenpied v0.0.0 (/w/crates/zenpied)
1serde v1.0.0
";

    #[test]
    fn parses_depth_prefixed_output() {
        let g = parse(SAMPLE);
        assert!(g.nodes.contains("freetype-sys") && g.nodes.contains("zenpied"));
        assert_eq!(
            g.children["gpui-kit"],
            ["embed-resource", "zed-font-kit"].map(String::from).into()
        );
        assert_eq!(g.cc_consumers(), ["embed-resource", "freetype-sys"].into());
        assert!(!g.children.contains_key("zenpie-decl"));
    }

    #[test]
    fn desktop_whitelist_is_platform_scoped() {
        let g = parse(SAMPLE);
        assert!(
            check_zero_c(&g, "linux", false).is_empty(),
            "{:?}",
            check_zero_c(&g, "linux", false)
        );
        let mac = check_zero_c(&g, "macos", false);
        assert!(
            mac.iter()
                .any(|v| v.rule == "banned-crate" && v.detail.contains("freetype-sys")),
            "{mac:?}"
        );
    }

    #[test]
    fn core_zero_c_has_no_whitelist_and_gateway_bin_only_allows_audited() {
        let g = parse(SAMPLE);
        let v = check_zero_c(&g, "linux", true);
        assert!(v.iter().all(|v| v.rule == "gateway-zero-c"));
        assert_eq!(v.len(), 3, "{v:?}"); // freetype-sys 本身 + 两个构建工具使用者

        let audited_gateway_tree = parse(
            "\
0zenpied v0.4.0 (/w/crates/zenpied)
1mimalloc v0.1.52
2libmimalloc-sys v0.1.49
3cc v1.13.0
1embed-resource v3.0.12
2cc v1.13.0 (*)
2vswhom v0.1.0
3vswhom-sys v0.1.3
4cc v1.13.0 (*)
",
        );
        assert!(
            check_zero_c_scope(&audited_gateway_tree, "windows", TreeScope::GatewayBin).is_empty(),
            "zenpied 入口允许经审计的 libmimalloc-sys / embed-resource / vswhom-sys"
        );
        assert_eq!(
            check_zero_c_scope(&audited_gateway_tree, "windows", TreeScope::CoreZeroC).len(),
            3,
            "zenpie-host / zenpie-core 严禁任何 cc 使用者"
        );
    }
}
