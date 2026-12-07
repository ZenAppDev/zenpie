---
sources: ["crates/**", "tests/deps/**", deny.toml]
recheck-when: gpui or wasmtime upgrade removes the C source dependency
created: 2026-12-07
---

# Zero C dependency applies to the gateway, not the desktop

## 背景

[01-architecture.md §7](../../docs/architecture/01-architecture.md) 的 D6 要求「全栈零 C 编译依赖」。
在写第一行 Rust 代码之前必须确认这条红线能否按字面落地，否则 ABI 与桌面端选型都会返工。

## 结论

D6 无法按字面成立，2026-12-07 在 macOS 26 / Apple Silicon、rustc 1.100.1 上实测后拆成两条可验证的约束：

**网关侧（`zenpied` 及其依赖）零 C 编译。** 移除 `wasmtime` 后，`cargo tree -i cc` 与 `cargo tree -i ring`
在 macOS / Linux / Windows 三平台均为空；`reqwest` + `rustls`（`default-features = false`）+
`rustls-graviola` 能完成真实 HTTPS 请求与 SOCKS5 代理，不需要任何 C 编译器。
这一条可用 `CC=/usr/bin/false cargo build` 作为 CI 断言。

**桌面侧允许 C 工具链，但只允许三个来源**：`freetype-sys`（仅 Linux）、`psm`（只汇编）、`embed-resource`（仅 Windows），
都来自 `gpui` 且关不掉。`ring` 同理只在桌面树出现，网关树必须没有。

## 否决的方案

**deny 掉 `cc` / `cmake` / `bindgen` 本身。** 它们在树里不代表真的编了 C，真会编 C 的 `wasmtime` 反而藏在下面；
改为 deny 真正的 C 源码 crate，`cc` 的使用者必须在 `AUDITED_CC_CONSUMERS` 逐条登记审计结论。

**把 `ring` 放宽成「随便用」。** 改为按组件判定，由 `tests/deps` 的 `headless-daemon` 规则保证。
**`wasmtime` 保持默认特性。** 它的 `build.rs` 无条件编译 `helpers.c`，选型另行决策，本文不预设结论。

## 重查条件

`gpui`、`wasmtime`、`zed-reqwest` 升级到能去掉对应 C 来源的版本，或 `wasmtime` 选型落地时，重写「结论」一节。

## 附录

实测条件：网关探针把 `CC`、`CXX` 指向 `/usr/bin/false` 后仍需 `cargo build` 成功；
桌面探针单独隔离，用于区分「网关树」与「UI 树」。

逐 crate 数据、`gpui` 的 `xcrun metal` 环境要求、以及复现命令见
[docs/knowledge/zero-c-dependency-audit.md](../../docs/knowledge/zero-c-dependency-audit.md)。
