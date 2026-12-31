---
sources: ["Cargo.toml", "crates/shared/zenpie-abi/src/json.rs", "tests/verify/tests/arch_guard.rs"]
recheck-when: 序列化栈出现更低代码膨胀且与 Tauri/axum 生态兼容的替代方案
created: 2026-12-31
---

# 统一全仓序列化栈至 serde 与 serde_json

ZenPie 工作区全部 crate（共享层、无头网关 `zenpie`、桌面端 `zenpie-gui` 与插件 SDK `zenpie-abi`/`zenpie-plugin`）统一使用 `serde` 与 `serde_json`，移除 `deser`、`deser-json` 及自研 `zenpie-abi::json` 状态机（修订 ADR-0004 中无头网关“纯 `deser`、零 `serde`”条款，双二进制分离边界不变）。

1. **消除双序列化栈与边界桥接**：此前网关与共享层使用 `deser`/`deser-json`，桌面端（Tauri 2）与 `zenpie-plugins` 使用 `serde`/`serde_json`，导致 `zenpie-gui` 边界需要 `json_bridge` 递归转换，且工作区同时编译并单态化两套序列化框架。
2. **消除自研 JSON 状态机与重复单态化**：`zenpie-abi/src/json.rs` 收敛为 `serde_json::{Value, Map, Number}` 的薄转发封装，`zenpie-x/src/toml_codec.rs` 改用 `toml_edit` 原生 `serde` 编解码，`request_meta.rs`、`PluginInfo` 与 `gateway.rs` 去除 `SinkHandle`/`StructEmitter`/`DeserializeDriver` 手写实现。
3. **保留既有隔离边界**：`arch_guard`、`ci.yml` 与 `scripts/dev.sh` 将网关与 `zenpie-abi` 的禁链列表由 `serde`/`serde_json` 改为 `deser`/`deser-json`，继续禁止 `reqwest`、`tokio-tungstenite`、C/FFI 加密库及 GUI/网关跨端链接。
