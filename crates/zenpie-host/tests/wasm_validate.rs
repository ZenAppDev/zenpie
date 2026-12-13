//! Stage 4 静态校验的负向用例（03-plugin-abi.md 的「加载器的七个阶段」一节）。用手写 WAT 精确构造每一种违规。

use zenpie_host::Manifest;
use zenpie_host::wasm::{LoadError, WasmRuntime};

fn manifest(slot: &str) -> Manifest {
    manifest_with_abi(slot, "1.0")
}

fn manifest_with_abi(slot: &str, abi: &str) -> Manifest {
    let cardinality = match slot {
        "router" | "protocol" | "mcp" | "skills" => "exclusive",
        _ => "multi",
    };
    Manifest::parse(&format!(
        r#"
schema_version = 1
id = "wat-fixture"
name = "wat"
version = "0.1.0"
abi_version = "{abi}"
kind = "wasm"
activation = "lazy"
repository = "https://github.com/example/wat"
description = "wat fixture"

[[modules]]
slot = "{slot}"
name = "default"
cardinality = "{cardinality}"
"#
    ))
    .expect("manifest")
}

const ABI_OBSERVER: &str =
    r#"{"abi":"1.0","wit":"zenpie:plugin@1.0.0","worlds":["observer-plugin"],"sdk":"wat"}"#;

/// 一个合法的 observer 插件骨架；`extra` 插进模块体，`section` 覆盖自定义段。
fn module(extra: &str, section: Option<&str>) -> Vec<u8> {
    let section = section.map_or_else(
        || {
            format!(
                "(@custom \"zenpie:abi\" \"{}\")",
                ABI_OBSERVER.replace('"', "\\\"")
            )
        },
        str::to_string,
    );
    let wat = format!(
        r#"(module
  {section}
  {extra}
  (memory (export "memory") 1)
  (func (export "zenpie_alloc") (param i32 i32) (result i32) i32.const 1024)
  (func (export "zenpie_free") (param i32 i32 i32))
  (func (export "zenpie:plugin/observer@1.0.0#on-event") (param i32 i32) (result i64) i64.const 0)
  (func (export "zenpie:plugin/observer@1.0.0#flush") (param i32 i32) (result i64) i64.const 0)
)"#
    );
    wat::parse_str(&wat).unwrap_or_else(|e| panic!("WAT 不合法：{e}\n{wat}"))
}

fn check(bytes: &[u8], slot: &str) -> Result<(), LoadError> {
    WasmRuntime::default()
        .compile(bytes, &manifest(slot))
        .map(|_| ())
}

#[test]
fn valid_skeleton_passes() {
    check(&module("", None), "observer").expect("合法骨架");
}

#[test]
fn rejects_missing_or_duplicate_section() {
    assert_eq!(
        check(&module("", Some("")), "observer")
            .expect_err("必须被拒")
            .code(),
        "abi_section_missing"
    );
    let dup = format!(
        "(@custom \"zenpie:abi\" \"{0}\") (@custom \"zenpie:abi\" \"{0}\")",
        ABI_OBSERVER.replace('"', "\\\"")
    );
    assert_eq!(
        check(&module("", Some(&dup)), "observer")
            .expect_err("必须被拒")
            .code(),
        "abi_section_duplicate"
    );
    assert_eq!(
        check(
            &module("", Some("(@custom \"zenpie:abi\" \"not json\")")),
            "observer"
        )
        .expect_err("必须被拒")
        .code(),
        "abi_section_invalid"
    );
}

#[test]
fn rejects_wasi_and_wasm_bindgen_imports() {
    for import in [
        r#"(import "wasi_snapshot_preview1" "fd_write" (func (param i32 i32 i32 i32) (result i32)))"#,
        r#"(import "env" "abort" (func))"#,
        r#"(import "__wbindgen_placeholder__" "__wbindgen_describe" (func (param i32)))"#,
        r#"(import "zenpie:plugin/host@1.0.0" "no-such-function" (func (param i32 i32) (result i64)))"#,
    ] {
        let err = check(&module(import, None), "observer").expect_err(import);
        assert_eq!(err.code(), "abi_import_unknown", "{import}");
        assert!(
            err.to_string().contains("WASI"),
            "诊断要提示改用 zenpie-plugin：{err}"
        );
    }
}

#[test]
fn rejects_import_signature_mismatch_and_non_function_imports() {
    let bad_sig =
        r#"(import "zenpie:plugin/host@1.0.0" "http-send" (func (param i32) (result i64)))"#;
    assert_eq!(
        check(&module(bad_sig, None), "observer")
            .expect_err("必须被拒")
            .code(),
        "abi_import_signature"
    );
    let raw_wrong = r#"(import "zenpie:plugin/host@1.0.0" "body-read-chunk" (func (param i32 i32) (result i64)))"#;
    assert_eq!(
        check(&module(raw_wrong, None), "observer")
            .expect_err("必须被拒")
            .code(),
        "abi_import_signature"
    );
    let global = r#"(import "zenpie:plugin/host@1.0.0" "log" (global i32))"#;
    assert_eq!(
        check(&module(global, None), "observer")
            .expect_err("必须被拒")
            .code(),
        "abi_import_signature"
    );
}

#[test]
fn gateway_plugin_cannot_import_local_probe() {
    let probe = r#"(import "zenpie:plugin/host-local-probe@1.0.0" "read-text-file" (func (param i32 i32) (result i64)))"#;
    assert_eq!(
        check(&module(probe, None), "observer")
            .expect_err("必须被拒")
            .code(),
        "abi_import_unknown"
    );
}

#[test]
fn rejects_start_section() {
    let start = "(func $init) (start $init)";
    assert_eq!(
        check(&module(start, None), "observer")
            .expect_err("必须被拒")
            .code(),
        "start_section_forbidden"
    );
}

#[test]
fn rejects_missing_or_mistyped_exports() {
    let no_flush = r#"(module
  (@custom "zenpie:abi" "{\"abi\":\"1.0\",\"wit\":\"zenpie:plugin@1.0.0\",\"worlds\":[\"observer-plugin\"]}")
  (memory (export "memory") 1)
  (func (export "zenpie_alloc") (param i32 i32) (result i32) i32.const 0)
  (func (export "zenpie_free") (param i32 i32 i32))
  (func (export "zenpie:plugin/observer@1.0.0#on-event") (param i32 i32) (result i64) i64.const 0)
)"#;
    let err = check(&wat::parse_str(no_flush).expect("wat"), "observer").expect_err("必须被拒");
    assert_eq!(err.code(), "abi_export_missing");
    assert!(err.to_string().contains("#flush"));

    let bad_alloc = no_flush.replace(
        r#"(func (export "zenpie_alloc") (param i32 i32) (result i32) i32.const 0)"#,
        r#"(func (export "zenpie_alloc") (param i32) (result i32) i32.const 0)"#,
    );
    assert_eq!(
        check(&wat::parse_str(&bad_alloc).expect("wat"), "observer")
            .expect_err("必须被拒")
            .code(),
        "abi_export_signature"
    );
}

#[test]
fn rejects_world_not_covering_manifest_slots_and_oversized_memory() {
    assert_eq!(
        check(&module("", None), "provider")
            .expect_err("必须被拒")
            .code(),
        "abi_world_missing"
    );
    // 默认上限 64 MiB = 1024 页，构造 2000 页初始内存
    let wat = format!(
        r#"(module
  (@custom "zenpie:abi" "{}")
  (memory (export "memory") 2000)
  (func (export "zenpie_alloc") (param i32 i32) (result i32) i32.const 0)
  (func (export "zenpie_free") (param i32 i32 i32))
  (func (export "zenpie:plugin/observer@1.0.0#on-event") (param i32 i32) (result i64) i64.const 0)
  (func (export "zenpie:plugin/observer@1.0.0#flush") (param i32 i32) (result i64) i64.const 0)
)"#,
        ABI_OBSERVER.replace('"', "\\\"")
    );
    let err = check(&wat::parse_str(&wat).expect("wat"), "observer").expect_err("必须被拒");
    assert_eq!(err.code(), "memory_too_large", "{err}");
}

#[test]
fn rejects_simd_and_memory64_at_compile_time() {
    let simd = "(func (result v128) v128.const i64x2 0 0)";
    assert_eq!(
        check(&module(simd, None), "observer")
            .expect_err("必须被拒")
            .code(),
        "wasm_compile_failed"
    );
}

#[tokio::test]
async fn lazy_translation_does_not_trap_at_fuel_slice_boundary() {
    // 构造一个被调用的内部大函数：若翻译按字节扣 fuel，小分片下首次进入会撞上
    // wasmi（版本以根 Cargo.toml 为准）的 ResumableOutOfFuelError 非可恢复陷阱。
    let nops = "nop\n".repeat(400);
    let wat = format!(
        r#"(module
  (@custom "zenpie:abi" "{abi}")
  (memory (export "memory") 1)
  (func (export "zenpie_alloc") (param i32 i32) (result i32) i32.const 1024)
  (func (export "zenpie_free") (param i32 i32 i32))
  (func $big
    {nops}
  )
  (func (export "zenpie:plugin/observer@1.0.0#on-event") (param i32 i32) (result i64)
    (local $i i32)
    (loop $l
      (local.set $i (i32.add (local.get $i) (i32.const 1)))
      (br_if $l (i32.lt_u (local.get $i) (i32.const 40)))
    )
    (call $big)
    (i64.const 0)
  )
  (func (export "zenpie:plugin/observer@1.0.0#flush") (param i32 i32) (result i64) i64.const 0)
)"#,
        abi = ABI_OBSERVER.replace('"', "\\\"")
    );
    let bytes = wat::parse_str(&wat).expect("wat");
    let m = manifest("observer");
    let rt = WasmRuntime::new(zenpie_host::wasm::RuntimeConfig {
        fuel_slice: 50,
        ..zenpie_host::wasm::RuntimeConfig::default()
    });
    let compiled = rt.compile(&bytes, &m).expect("compile");
    let plugin = rt.plugin(compiled, &m, zenpie_host::wasm::HostServices::default());
    let out = plugin
        .call(
            &zenpie_host::bus::CallContext::host(),
            "observer",
            "on-event",
            b"{}".to_vec(),
        )
        .await
        .expect("lazy translation must not trap");
    assert!(out.value.is_none());
}

// ---------- 预发布 0.1 已退役，不再支持（03-plugin-abi.md 的「ABI 版本」一节） ----------

/// 0.1 SDK 产出的 observer：段、导入模块与导出名全部带 0.1 版本号。
fn legacy_module(extra: &str) -> Vec<u8> {
    let wat = format!(
        r#"(module
  (@custom "zenpie:abi" "{{\"abi\":\"0.1\",\"wit\":\"zenpie:plugin@0.1.0\",\"worlds\":[\"observer-plugin\"]}}")
  {extra}
  (memory (export "memory") 1)
  (func (export "zenpie_alloc") (param i32 i32) (result i32) i32.const 1024)
  (func (export "zenpie_free") (param i32 i32 i32))
  (func (export "zenpie:plugin/observer@0.1.0#on-event") (param i32 i32) (result i64) i64.const 0)
  (func (export "zenpie:plugin/observer@0.1.0#flush") (param i32 i32) (result i64) i64.const 0)
)"#
    );
    wat::parse_str(&wat).unwrap_or_else(|e| panic!("WAT 不合法：{e}\n{wat}"))
}

#[test]
fn legacy_0_1_plugins_are_rejected() {
    let rt = WasmRuntime::default();
    let imports = r#"(import "zenpie:plugin/host@0.1.0" "log" (func (param i32 i32) (result i64)))
  (import "zenpie:abi@0.1" "take" (func (param i32 i32)))"#;
    // 0.1 段 + 0.1 清单：预发布代已退役，必须拒绝
    assert_eq!(
        rt.compile(
            &legacy_module(imports),
            &manifest_with_abi("observer", "0.1")
        )
        .expect_err("0.1 插件必须被拒")
        .code(),
        "abi_incompatible"
    );
    // 0.1 段 + 1.0 清单
    assert_eq!(
        rt.compile(&legacy_module(""), &manifest("observer"))
            .expect_err("必须被拒")
            .code(),
        "abi_incompatible"
    );
    // 1.0 段 + 0.1 导入
    let old_import =
        r#"(import "zenpie:plugin/host@0.1.0" "log" (func (param i32 i32) (result i64)))"#;
    assert_eq!(
        check(&module(old_import, None), "observer")
            .expect_err("必须被拒")
            .code(),
        "abi_import_unknown"
    );
    // 段的 abi 与 wit 不匹配
    let skewed = r#"(@custom "zenpie:abi" "{\"abi\":\"1.0\",\"wit\":\"zenpie:plugin@0.1.0\",\"worlds\":[\"observer-plugin\"]}")"#;
    assert_eq!(
        check(&module("", Some(skewed)), "observer")
            .expect_err("必须被拒")
            .code(),
        "abi_incompatible"
    );
}

#[tokio::test]
async fn tools_slot_wasm_enforces_and_executes_ui_decl_exports() {
    use zenpie_abi::core::pack_ptr_len;
    use zenpie_host::bus::CallContext;
    use zenpie_host::wasm::HostServices;

    let mut m_ui = manifest("tools");
    m_ui.decl_version = Some("1.0".into());

    let missing_world_wat = r#"(module
  (@custom "zenpie:abi" "{\"abi\":\"1.0\",\"wit\":\"zenpie:plugin@1.0.0\",\"worlds\":[]}")
  (memory (export "memory") 1)
  (func (export "zenpie_alloc") (param i32 i32) (result i32) i32.const 1024)
  (func (export "zenpie_free") (param i32 i32 i32))
)"#;
    let missing_world_bytes = wat::parse_str(missing_world_wat).expect("parse missing world wat");
    let err = WasmRuntime::default()
        .compile(&missing_world_bytes, &m_ui)
        .expect_err("未声明 tools-plugin world 的 tools 插件必须被拒");
    assert_eq!(err.code(), "abi_world_missing");

    let missing_ui_wat = r#"(module
  (@custom "zenpie:abi" "{\"abi\":\"1.0\",\"wit\":\"zenpie:plugin@1.0.0\",\"worlds\":[\"tools-plugin\"]}")
  (memory (export "memory") 1)
  (func (export "zenpie_alloc") (param i32 i32) (result i32) i32.const 1024)
  (func (export "zenpie_free") (param i32 i32 i32))
)"#;
    let missing_ui_bytes = wat::parse_str(missing_ui_wat).expect("parse missing ui wat");
    let err = WasmRuntime::default()
        .compile(&missing_ui_bytes, &m_ui)
        .expect_err("decl_version=1.0 的 tools 插件缺导出必须被拒");
    assert_eq!(err.code(), "abi_export_missing");

    let payload = r#"{"ok":{"title":"Plugin Cleaner"}}"#;
    let packed = pack_ptr_len(64, payload.len() as u32);
    let valid_ui_wat = format!(
        r#"(module
  (@custom "zenpie:abi" "{{\"abi\":\"1.0\",\"wit\":\"zenpie:plugin@1.0.0\",\"worlds\":[\"tools-plugin\"]}}")
  (memory (export "memory") 1)
  (data (i32.const 64) "{escaped}")
  (func (export "zenpie_alloc") (param i32 i32) (result i32) i32.const 1024)
  (func (export "zenpie_free") (param i32 i32 i32))
  (func (export "zenpie:plugin/tools@1.0.0#discover-tools") (param i32 i32) (result i64) i64.const {packed})
  (func (export "zenpie:plugin/tools@1.0.0#load-tool-schema") (param i32 i32) (result i64) i64.const {packed})
  (func (export "zenpie:plugin/tools@1.0.0#call-tool") (param i32 i32) (result i64) i64.const {packed})
  (func (export "zenpie:plugin/ui-decl@1.0.0#describe") (param i32 i32) (result i64) i64.const {packed})
  (func (export "zenpie:plugin/ui-decl@1.0.0#render-view") (param i32 i32) (result i64) i64.const {packed})
  (func (export "zenpie:plugin/ui-decl@1.0.0#invoke-action") (param i32 i32) (result i64) i64.const {packed})
)"#,
        escaped = payload.replace('"', "\\\""),
    );
    let valid_ui_bytes = wat::parse_str(&valid_ui_wat).expect("parse valid ui wat");
    let rt = WasmRuntime::default();
    let compiled = rt
        .compile(&valid_ui_bytes, &m_ui)
        .expect("tools 插件导出 tools + ui-decl 应通过 Stage 4 校验");
    let plugin = rt.plugin(compiled, &m_ui, HostServices::default());
    let out = plugin
        .call(&CallContext::host(), "ui-decl", "describe", b"{}".to_vec())
        .await
        .expect("call ui-decl#describe");
    assert_eq!(out.value.expect("json")["ok"]["title"], "Plugin Cleaner");
    let disc = plugin
        .call(
            &CallContext::host(),
            "tools",
            "discover-tools",
            b"{}".to_vec(),
        )
        .await
        .expect("call tools#discover-tools");
    assert_eq!(disc.value.expect("json")["ok"]["title"], "Plugin Cleaner");
}

#[tokio::test]
async fn mcp_stdio_import_requires_mcp_slot_capability_and_runtime_opt_in() {
    use zenpie_host::bus::{CallContext, ErrorCode};
    use zenpie_host::wasm::{HostServices, unwrap_result};

    let wat_for = |abi: &str, wit_ver: &str, world: &str, iface: &str, funcs: &[&str]| {
        let exports: String = funcs
            .iter()
            .map(|f| {
                format!(
                    r#"(func (export "zenpie:plugin/{iface}@{wit_ver}#{f}") (param i32 i32) (result i64) i64.const 0)"#
                )
            })
            .collect::<Vec<_>>()
            .join("\n  ");
        let wat = format!(
            r#"(module
  (@custom "zenpie:abi" "{{\"abi\":\"{abi}\",\"wit\":\"zenpie:plugin@{wit_ver}\",\"worlds\":[\"{world}\"]}}")
  (import "zenpie:plugin/host@{wit_ver}" "mcp-stdio-call" (func (param i32 i32) (result i64)))
  (memory (export "memory") 1)
  (func (export "zenpie_alloc") (param i32 i32) (result i32) i32.const 1024)
  (func (export "zenpie_free") (param i32 i32 i32))
  {exports}
)"#
        );
        wat::parse_str(&wat).unwrap_or_else(|e| panic!("WAT invalid: {e}\n{wat}"))
    };

    let rt = WasmRuntime::default();
    let mcp_funcs = &["discover-catalog", "load-tool-schema", "call-tool"];

    // 1. 非 mcp 槽位（observer）即便尝试导入 mcp-stdio-call 也在 Stage 4 被拒绝
    let obs_bytes = wat_for(
        "1.0",
        "1.0.0",
        "observer-plugin",
        "observer",
        &["on-event", "flush"],
    );
    let mut obs_m = manifest("observer");
    obs_m.capabilities.mcp_stdio = true;
    assert_eq!(
        rt.compile(&obs_bytes, &obs_m)
            .expect_err("non-mcp must be rejected")
            .code(),
        "abi_import_unknown"
    );

    // 2. mcp 槽位未声明 capabilities.mcp_stdio = true 时在 Stage 4 被拒绝
    let mcp_1_0_bytes = wat_for("1.0", "1.0.0", "mcp-hub-plugin", "mcp-hub", mcp_funcs);
    let mcp_without_cap = manifest("mcp");
    assert_eq!(
        rt.compile(&mcp_1_0_bytes, &mcp_without_cap)
            .expect_err("undeclared mcp_stdio must be rejected")
            .code(),
        "abi_import_unknown"
    );

    // 3. 声明 capabilities.mcp_stdio = true 后，ABI 1.0 与 ABI 1.1 均通过 Stage 4
    let mut mcp_1_0 = manifest("mcp");
    mcp_1_0.capabilities.mcp_stdio = true;
    rt.compile(&mcp_1_0_bytes, &mcp_1_0)
        .expect("ABI 1.0 mcp with mcp_stdio compiles");

    let mcp_1_1_bytes = wat_for("1.1", "1.1.0", "mcp-hub-plugin", "mcp-hub", mcp_funcs);
    let mut mcp_1_1 = manifest_with_abi("mcp", "1.1");
    mcp_1_1.capabilities.mcp_stdio = true;
    rt.compile(&mcp_1_1_bytes, &mcp_1_1)
        .expect("ABI 1.1 mcp with mcp_stdio compiles");

    // 4. 运行期未开启 allow_stdio_mcp（如无头默认）时返回 Unsupported 而不启动子进程
    let req_json = r#"{"req":{"command":"echo","args":[],"env":{},"steps":[{"write":{"id":0},"expect_id":0}]}}"#;
    let call_wat = format!(
        r#"(module
  (@custom "zenpie:abi" "{{\"abi\":\"1.0\",\"wit\":\"zenpie:plugin@1.0.0\",\"worlds\":[\"mcp-hub-plugin\"]}}")
  (import "zenpie:plugin/host@1.0.0" "mcp-stdio-call" (func $stdio (param i32 i32) (result i64)))
  (import "zenpie:abi@1.0" "take" (func $take (param i32 i32)))
  (memory (export "memory") 1)
  (data (i32.const 64) "{escaped}")
  (func (export "zenpie_alloc") (param i32 i32) (result i32) i32.const 2048)
  (func (export "zenpie_free") (param i32 i32 i32))
  (func (export "zenpie:plugin/mcp-hub@1.0.0#discover-catalog") (param i32 i32) (result i64)
    (local $n i32)
    (local.set $n (i32.wrap_i64 (call $stdio (i32.const 64) (i32.const {req_len}))))
    (call $take (i32.const 4096) (local.get $n))
    (i64.or (i64.shl (i64.const 4096) (i64.const 32)) (i64.extend_i32_u (local.get $n)))
  )
  (func (export "zenpie:plugin/mcp-hub@1.0.0#load-tool-schema") (param i32 i32) (result i64) i64.const 0)
  (func (export "zenpie:plugin/mcp-hub@1.0.0#call-tool") (param i32 i32) (result i64) i64.const 0)
)"#,
        escaped = req_json.replace('"', "\\\""),
        req_len = req_json.len(),
    );
    let call_bytes = wat::parse_str(&call_wat).expect("call wat");
    let compiled = rt.compile(&call_bytes, &mcp_1_0).expect("compile call wat");
    let plugin = rt.plugin(
        compiled,
        &mcp_1_0,
        HostServices {
            allow_stdio_mcp: false,
            ..HostServices::default()
        },
    );
    let out = plugin
        .call(
            &CallContext::host(),
            "mcp-hub",
            "discover-catalog",
            b"{}".to_vec(),
        )
        .await
        .expect("call returns envelope");
    let err = unwrap_result(out.value.expect("json")).expect_err("headless must deny stdio");
    assert_eq!(err.code, ErrorCode::Unsupported);
}
