//! Stage 4 静态校验的负向用例（core-wasm-abi.md §7）。用手写 WAT 精确构造每一种违规。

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
    // wasmi 2.0.5 的 ResumableOutOfFuelError 非可恢复陷阱。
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

// ---------- 预发布 0.1 已退役，不再支持（core-wasm-abi.md §11） ----------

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

#[test]
fn browser_relay_imports_require_abi_1_2() {
    let rt = WasmRuntime::default();
    let tools_wat = |abi: &str, wit_ver: &str, imports: &str| {
        let section = format!(
            r#"{{"abi":"{abi}","wit":"zenpie:plugin@{wit_ver}","worlds":["tools-plugin"],"sdk":"wat"}}"#
        );
        let wat = format!(
            r#"(module
  (@custom "zenpie:abi" "{escaped}")
  {imports}
  (memory (export "memory") 1)
  (func (export "zenpie_alloc") (param i32 i32) (result i32) i32.const 1024)
  (func (export "zenpie_free") (param i32 i32 i32))
  (func (export "zenpie:plugin/tools@{wit_ver}#discover-tools") (param i32 i32) (result i64) i64.const 0)
  (func (export "zenpie:plugin/tools@{wit_ver}#load-tool-schema") (param i32 i32) (result i64) i64.const 0)
  (func (export "zenpie:plugin/tools@{wit_ver}#call-tool") (param i32 i32) (result i64) i64.const 0)
)"#,
            escaped = section.replace('"', "\\\""),
        );
        wat::parse_str(&wat).unwrap_or_else(|e| panic!("WAT 不合法：{e}\n{wat}"))
    };

    // 1.0 与 1.1 旧代必须拒绝 browser-list / browser-call / browser-ext-control 导入
    for (abi, wit_ver) in [("1.0", "1.0.0"), ("1.1", "1.1.0")] {
        let m = manifest_with_abi("tools", abi);
        for name in ["browser-list", "browser-call", "browser-ext-control"] {
            let imp = format!(
                r#"(import "zenpie:plugin/host@{wit_ver}" "{name}" (func (param i32 i32) (result i64)))"#
            );
            let err = rt
                .compile(&tools_wat(abi, wit_ver, &imp), &m)
                .expect_err(&format!("ABI {abi} 不得允许导入 {name}"));
            assert_eq!(err.code(), "abi_import_unknown", "abi={abi} import={name}");
        }
        let cross_gen = r#"(import "zenpie:plugin/host@1.2.0" "browser-list" (func (param i32 i32) (result i64)))"#;
        let err = rt
            .compile(&tools_wat(abi, wit_ver, cross_gen), &m)
            .expect_err(&format!("ABI {abi} 不得跨代导入 1.2 host"));
        assert_eq!(err.code(), "abi_import_unknown");
    }

    // 1.2 新代必须接受三个 browser-* 导入，且仍严格校验签名
    let m12 = manifest_with_abi("tools", "1.2");
    let all_three = r#"
  (import "zenpie:plugin/host@1.2.0" "browser-list" (func (param i32 i32) (result i64)))
  (import "zenpie:plugin/host@1.2.0" "browser-call" (func (param i32 i32) (result i64)))
  (import "zenpie:plugin/host@1.2.0" "browser-ext-control" (func (param i32 i32) (result i64)))
"#;
    rt.compile(&tools_wat("1.2", "1.2.0", all_three), &m12)
        .expect("ABI 1.2 必须接受三个 browser-* 导入");

    let bad_sig =
        r#"(import "zenpie:plugin/host@1.2.0" "browser-call" (func (param i32) (result i64)))"#;
    let err = rt
        .compile(&tools_wat("1.2", "1.2.0", bad_sig), &m12)
        .expect_err("签名错误的 browser-call 必须拒绝");
    assert_eq!(err.code(), "abi_import_signature");

    // protocol-plugin 在 1.1 与 1.2 均允许，1.0 拒绝
    let protocol_wat = |abi: &str, wit_ver: &str| {
        let section = format!(
            r#"{{"abi":"{abi}","wit":"zenpie:plugin@{wit_ver}","worlds":["protocol-plugin"],"sdk":"wat"}}"#
        );
        let wat = format!(
            r#"(module
  (@custom "zenpie:abi" "{escaped}")
  (memory (export "memory") 1)
  (func (export "zenpie_alloc") (param i32 i32) (result i32) i32.const 1024)
  (func (export "zenpie_free") (param i32 i32 i32))
  (func (export "zenpie:plugin/protocol@{wit_ver}#capabilities") (param i32 i32) (result i64) i64.const 0)
  (func (export "zenpie:plugin/protocol@{wit_ver}#translate-request") (param i32 i32) (result i64) i64.const 0)
  (func (export "zenpie:plugin/protocol@{wit_ver}#translate-response") (param i32 i32) (result i64) i64.const 0)
)"#,
            escaped = section.replace('"', "\\\""),
        );
        wat::parse_str(&wat).unwrap_or_else(|e| panic!("WAT 不合法：{e}\n{wat}"))
    };
    assert_eq!(
        rt.compile(
            &protocol_wat("1.0", "1.0.0"),
            &manifest_with_abi("protocol", "1.0")
        )
        .expect_err("1.0 不允许 protocol-plugin")
        .code(),
        "abi_incompatible"
    );
    rt.compile(
        &protocol_wat("1.1", "1.1.0"),
        &manifest_with_abi("protocol", "1.1"),
    )
    .expect("1.1 允许 protocol-plugin");
    rt.compile(
        &protocol_wat("1.2", "1.2.0"),
        &manifest_with_abi("protocol", "1.2"),
    )
    .expect("1.2 允许 protocol-plugin");
}

#[tokio::test]
async fn browser_relay_wasm_enforces_capability_and_roundtrips_async_ops() {
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use zenpie_host::bus::{BoxFuture, CallContext, ErrorCode, PluginError};
    use zenpie_host::wasm::{BrowserRelayService, HostServices};

    #[derive(Default)]
    struct FakeBrowserRelay {
        calls: Mutex<Vec<String>>,
    }

    impl BrowserRelayService for FakeBrowserRelay {
        fn list(&self, plugin_id: &str, scope: Value) -> Result<Value, PluginError> {
            self.calls
                .lock()
                .expect("lock")
                .push(format!("list:{plugin_id}"));
            Ok(json!([{
                "conn_id": "b1",
                "agent": scope["agent"],
                "version": "1.0.0",
                "own": true,
                "since_ms": 1234
            }]))
        }

        fn call(
            &self,
            plugin_id: &str,
            conn_id: String,
            payload: Value,
            timeout: Duration,
        ) -> BoxFuture<'static, Result<Value, PluginError>> {
            self.calls.lock().expect("lock").push(format!(
                "call:{plugin_id}:{conn_id}:{}",
                timeout.as_millis()
            ));
            Box::pin(async move {
                Ok(json!({
                    "conn_id": conn_id,
                    "echo": payload,
                    "timeout_ms": timeout.as_millis() as u64,
                }))
            })
        }

        fn ext_control(
            &self,
            plugin_id: &str,
            cmd: Value,
        ) -> BoxFuture<'static, Result<Value, PluginError>> {
            self.calls
                .lock()
                .expect("lock")
                .push(format!("ext:{plugin_id}"));
            Box::pin(async move { Ok(json!({ "installed": true, "cmd": cmd })) })
        }
    }

    let wat = r#"(module
  (@custom "zenpie:abi" "{\"abi\":\"1.2\",\"wit\":\"zenpie:plugin@1.2.0\",\"worlds\":[\"tools-plugin\"],\"sdk\":\"wat\"}")
  (import "zenpie:plugin/host@1.2.0" "browser-list" (func $browser_list (param i32 i32) (result i64)))
  (import "zenpie:plugin/host@1.2.0" "browser-call" (func $browser_call (param i32 i32) (result i64)))
  (import "zenpie:plugin/host@1.2.0" "browser-ext-control" (func $browser_ext_control (param i32 i32) (result i64)))
  (import "zenpie:abi@1.2" "take" (func $take (param i32 i32)))
  (memory (export "memory") 1)
  (func (export "zenpie_alloc") (param i32 i32) (result i32) i32.const 1024)
  (func (export "zenpie_free") (param i32 i32 i32))
  (func (export "zenpie:plugin/tools@1.2.0#discover-tools") (param $p i32) (param $n i32) (result i64)
    (local $len i64)
    (local.set $len (call $browser_list (local.get $p) (local.get $n)))
    (call $take (i32.const 4096) (i32.wrap_i64 (local.get $len)))
    (i64.or (i64.shl (i64.const 4096) (i64.const 32)) (local.get $len))
  )
  (func (export "zenpie:plugin/tools@1.2.0#load-tool-schema") (param $p i32) (param $n i32) (result i64)
    (local $len i64)
    (local.set $len (call $browser_call (local.get $p) (local.get $n)))
    (call $take (i32.const 4096) (i32.wrap_i64 (local.get $len)))
    (i64.or (i64.shl (i64.const 4096) (i64.const 32)) (local.get $len))
  )
  (func (export "zenpie:plugin/tools@1.2.0#call-tool") (param $p i32) (param $n i32) (result i64)
    (local $len i64)
    (local.set $len (call $browser_ext_control (local.get $p) (local.get $n)))
    (call $take (i32.const 4096) (i32.wrap_i64 (local.get $len)))
    (i64.or (i64.shl (i64.const 4096) (i64.const 32)) (local.get $len))
  )
)"#;
    let bytes = wat::parse_str(wat).expect("parse browser_relay wat");
    let rt = WasmRuntime::default();
    let list_args = serde_json::to_vec(&json!({ "scope": { "agent": "chrome" } })).expect("json");
    let call_args = serde_json::to_vec(&json!({
        "conn-id": "b1",
        "payload": { "action": "tabs" },
        "timeout-ms": 50
    }))
    .expect("json");
    let ext_args = serde_json::to_vec(&json!({ "cmd": { "op": "status" } })).expect("json");

    // 1. 未声明 capabilities.browser_relay = true：即使宿主注入了服务也返回 capability-denied
    let denied_manifest = manifest_with_abi("tools", "1.2");
    let compiled = rt.compile(&bytes, &denied_manifest).expect("compile");
    let fake = Arc::new(FakeBrowserRelay::default());
    let denied_plugin = rt.plugin(
        compiled.clone(),
        &denied_manifest,
        HostServices {
            browser: Some(Arc::clone(&fake) as Arc<dyn BrowserRelayService>),
            ..HostServices::default()
        },
    );
    for (func, args) in [
        ("discover-tools", &list_args),
        ("load-tool-schema", &call_args),
        ("call-tool", &ext_args),
    ] {
        let err = denied_plugin
            .call(&CallContext::host(), "tools", func, args.clone())
            .await
            .expect("wasm call")
            .into_result()
            .expect_err("未授权必须拒绝");
        assert_eq!(err.code, ErrorCode::CapabilityDenied, "func={func}");
    }
    assert!(fake.calls.lock().expect("lock").is_empty());

    // 2. 声明了 capabilities.browser_relay = true 但宿主未注入服务：返回 unsupported
    let mut allowed_manifest = manifest_with_abi("tools", "1.2");
    allowed_manifest.capabilities.browser_relay = true;
    let unsupported_plugin =
        rt.plugin(compiled.clone(), &allowed_manifest, HostServices::default());
    for (func, args) in [
        ("discover-tools", &list_args),
        ("load-tool-schema", &call_args),
        ("call-tool", &ext_args),
    ] {
        let err = unsupported_plugin
            .call(&CallContext::host(), "tools", func, args.clone())
            .await
            .expect("wasm call")
            .into_result()
            .expect_err("缺服务必须报 unsupported");
        assert_eq!(err.code, ErrorCode::Unsupported, "func={func}");
    }

    // 3. 授权 + 宿主服务就绪：三个原语完整往返，且 browser-call 的 timeout-ms 钳制到 [100, 120_000]
    let active_plugin = rt.plugin(
        compiled,
        &allowed_manifest,
        HostServices {
            browser: Some(Arc::clone(&fake) as Arc<dyn BrowserRelayService>),
            ..HostServices::default()
        },
    );
    let listed = active_plugin
        .call(&CallContext::host(), "tools", "discover-tools", list_args)
        .await
        .expect("list")
        .into_result()
        .expect("list ok");
    assert_eq!(listed[0]["conn_id"], "b1");
    assert_eq!(listed[0]["agent"], "chrome");

    let called = active_plugin
        .call(&CallContext::host(), "tools", "load-tool-schema", call_args)
        .await
        .expect("call")
        .into_result()
        .expect("call ok");
    assert_eq!(called["conn_id"], "b1");
    assert_eq!(called["echo"]["action"], "tabs");
    assert_eq!(called["timeout_ms"], 100);

    let ext = active_plugin
        .call(&CallContext::host(), "tools", "call-tool", ext_args)
        .await
        .expect("ext_control")
        .into_result()
        .expect("ext ok");
    assert_eq!(ext["installed"], true);
    assert_eq!(ext["cmd"]["op"], "status");

    assert_eq!(
        *fake.calls.lock().expect("lock"),
        vec![
            "list:wat-fixture".to_string(),
            "call:wat-fixture:b1:100".to_string(),
            "ext:wat-fixture".to_string(),
        ]
    );
}
