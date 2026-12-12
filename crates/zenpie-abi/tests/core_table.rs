//! Core Wasm ABI 常量表与 WIT 真源的一致性守门（core-wasm-abi.md §8）。
//!
//! 1. 类型白名单：WIT 里出现 §4 未覆盖的类型即失败；
//! 2. 签名推导：常量表的每个函数都必须在 WIT 中存在且一一对应，数据面函数集合与 §5.3 一致；
//! 3. world：常量表的 world 与 WIT 的 world 导入导出完全一致。

use std::collections::BTreeSet;
use std::path::PathBuf;

use wit_parser::{Resolve, Type, TypeDefKind, WorldItem};
use zenpie_abi::core::{
    self, ABI_IMPORTS, Convention, EXPORT_INTERFACES, HOST_IMPORTS, LOCAL_PROBE_IMPORTS, SIG_JSON,
    WORLDS,
};

fn resolve() -> Resolve {
    let mut resolve = Resolve::default();
    resolve
        .push_path(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../wit"))
        .expect("wit/ 必须能被解析");
    resolve
}

fn interface_functions(resolve: &Resolve, name: &str) -> Vec<String> {
    let (_, iface) = resolve
        .interfaces
        .iter()
        .find(|(_, i)| i.name.as_deref() == Some(name))
        .unwrap_or_else(|| panic!("WIT 缺少接口 `{name}`"));
    iface.functions.keys().cloned().collect()
}

/// §4 的类型白名单。`nested_option` 用来拦截 `option<option<T>>`。
fn check_type(
    resolve: &Resolve,
    ty: &Type,
    path: &str,
    nested_option: bool,
    errors: &mut Vec<String>,
) {
    match ty {
        Type::Bool
        | Type::String
        | Type::U8
        | Type::U16
        | Type::U32
        | Type::U64
        | Type::S32
        | Type::S64 => {}
        Type::Id(id) => {
            let def = &resolve.types[*id];
            match &def.kind {
                TypeDefKind::Type(inner) => check_type(resolve, inner, path, nested_option, errors),
                TypeDefKind::Record(r) => {
                    for f in &r.fields {
                        check_type(resolve, &f.ty, &format!("{path}.{}", f.name), false, errors);
                    }
                }
                TypeDefKind::Enum(_) => {}
                TypeDefKind::List(inner) => check_type(resolve, inner, path, false, errors),
                TypeDefKind::Tuple(t) => {
                    for inner in &t.types {
                        check_type(resolve, inner, path, false, errors);
                    }
                }
                TypeDefKind::Option(inner) => {
                    if nested_option {
                        errors.push(format!("{path}: 禁止嵌套 option<option<T>>"));
                    }
                    check_type(resolve, inner, path, true, errors);
                }
                TypeDefKind::Result(r) => {
                    for inner in r.ok.iter().chain(r.err.iter()) {
                        check_type(resolve, inner, path, false, errors);
                    }
                }
                other => errors.push(format!("{path}: 类型 {other:?} 不在 §4 白名单内")),
            }
        }
        other => errors.push(format!("{path}: 类型 {other:?} 不在 §4 白名单内")),
    }
}

#[test]
fn every_wit_type_is_in_the_section_4_whitelist() {
    let resolve = resolve();
    let mut errors = Vec::new();
    for (_, iface) in &resolve.interfaces {
        let iface_name = iface.name.clone().unwrap_or_default();
        for (fname, func) in &iface.functions {
            for p in &func.params {
                check_type(
                    &resolve,
                    &p.ty,
                    &format!("{iface_name}.{fname}({})", p.name),
                    false,
                    &mut errors,
                );
            }
            if let Some(r) = &func.result {
                check_type(
                    &resolve,
                    r,
                    &format!("{iface_name}.{fname} -> "),
                    false,
                    &mut errors,
                );
            }
        }
    }
    assert!(
        errors.is_empty(),
        "WIT 出现 §4 未覆盖的类型：\n{}",
        errors.join("\n")
    );
}

#[test]
fn host_import_table_matches_wit_in_order() {
    let resolve = resolve();
    let wit: Vec<String> = interface_functions(&resolve, "host");
    let table: Vec<&str> = HOST_IMPORTS.iter().map(|f| f.name).collect();
    assert_eq!(wit, table, "host 导入表与 WIT 不一致");

    let wit: Vec<String> = interface_functions(&resolve, "host-local-probe");
    let table: Vec<&str> = LOCAL_PROBE_IMPORTS.iter().map(|f| f.name).collect();
    assert_eq!(wit, table, "host-local-probe 导入表与 WIT 不一致");
}

#[test]
fn raw_bytes_functions_are_exactly_section_5_3() {
    let raw: BTreeSet<&str> = HOST_IMPORTS
        .iter()
        .filter(|f| f.convention == Convention::RawBytes)
        .map(|f| f.name)
        .collect();
    let expected: BTreeSet<&str> = [
        "body-from-bytes",
        "body-read-chunk",
        "body-new-pipe",
        "body-write-chunk",
        "body-finish",
        "body-drop",
        "storage-read",
        "storage-write",
        "storage-delete",
    ]
    .into_iter()
    .collect();
    assert_eq!(raw, expected);
    for f in HOST_IMPORTS.iter().chain(LOCAL_PROBE_IMPORTS) {
        if f.convention == Convention::Json {
            assert_eq!(
                f.sig, SIG_JSON,
                "{} 走 JSON 约定，签名必须是 (i32,i32)->i64",
                f.name
            );
        }
    }
    assert!(
        ABI_IMPORTS
            .iter()
            .all(|f| f.convention == Convention::Runtime)
    );
}

#[test]
fn export_interface_table_matches_wit() {
    let resolve = resolve();
    for iface in EXPORT_INTERFACES {
        let wit = interface_functions(&resolve, iface.name);
        assert_eq!(
            wit, iface.functions,
            "导出接口 `{}` 与 WIT 不一致",
            iface.name
        );
    }
}

#[test]
fn world_table_matches_wit() {
    let resolve = resolve();
    let item_name = |item: &WorldItem| match item {
        WorldItem::Interface { id, .. } => resolve.interfaces[*id].name.clone(),
        _ => None,
    };
    let slot_worlds: Vec<_> = resolve
        .worlds
        .iter()
        .filter(|(_, w)| w.name.ends_with("-plugin"))
        .collect();
    assert_eq!(slot_worlds.len(), WORLDS.len(), "slot world 数量不一致");

    for (_, w) in slot_worlds {
        let table = core::world(&w.name).unwrap_or_else(|| panic!("常量表缺少 world `{}`", w.name));
        let exports: BTreeSet<String> = w.exports.values().filter_map(item_name).collect();
        let expected: BTreeSet<String> = table.exports.iter().map(|i| i.name.to_string()).collect();
        assert_eq!(exports, expected, "world `{}` 导出不一致", w.name);

        let imports: BTreeSet<String> = w.imports.values().filter_map(item_name).collect();
        assert!(imports.contains("host"), "world `{}` 必须导入 host", w.name);
        assert_eq!(
            imports.contains("host-local-probe"),
            table.local,
            "world `{}` 的 host-local-probe 导入与常量表不一致",
            w.name
        );
    }
}

#[test]
fn wit_package_version_and_generation_gates_match_table() {
    let resolve = resolve();
    let pkg = resolve
        .packages
        .iter()
        .map(|(_, p)| p)
        .find(|p| p.name.namespace == "zenpie" && p.name.name == "plugin")
        .expect("WIT 必须包含 zenpie:plugin 包");
    assert_eq!(
        pkg.name
            .version
            .as_ref()
            .map(ToString::to_string)
            .as_deref(),
        Some(core::WIT_VERSION),
        "WIT 包版本必须与 core::WIT_VERSION 一致"
    );

    assert_eq!(
        core::GENERATIONS,
        &[core::CURRENT, core::LEGACY_1_1, core::LEGACY_1_0]
    );
    for name in ["browser-list", "browser-call", "browser-ext-control"] {
        assert!(
            core::CURRENT
                .import(core::CURRENT.host_module, name)
                .is_some(),
            "1.2 必须接受 {name}"
        );
        assert!(
            core::LEGACY_1_1
                .import(core::LEGACY_1_1.host_module, name)
                .is_none(),
            "1.1 必须拒绝 {name}"
        );
        assert!(
            core::LEGACY_1_0
                .import(core::LEGACY_1_0.host_module, name)
                .is_none(),
            "1.0 必须拒绝 {name}"
        );
    }
}
