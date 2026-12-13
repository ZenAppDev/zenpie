---
sources: ["crates/zenpie-abi/**", "crates/zenpie-host/**", "crates/zenpie-plugin/**", docs/architecture/03-plugin-abi.md]
recheck-when: a real plugin hits a wasmi throughput ceiling or requires native OS syscalls
created: 2026-12-08
---

# Defer Track B rust-dylib out of 1.0 ABI scope

## 背景

M3 要求把 `api` / `abi` / `decl` 定版 `1.0`。但 [03-plugin-abi.md](../architecture/03-plugin-abi.md) 原要求两个宿主都跑 `plugin.wasm` 与 `rust-dylib`，而 `E2E-LOADER-008` 还在等动态库那套契约落地。

截至 2026-12-08，Track A（`wasmi` Core Wasm + `declarative`）已覆盖全部官方与社区插件以及参考插件，没有真实业务插件依赖 `rust-dylib`。

## 结论

**把 Track B（`rust-dylib` / `abi_stable` + `async_ffi`）移出 `1.0` ABI 契约范围。** `1.0` 只以 Track A（Core Wasm JSON ABI）和 `declarative` 为基线：

1. **`1.0` 冻结范围**：覆盖 `zenpie-abi`（`zenpie:plugin@1.0.0`）、`zenpie-decl`、`zenpie-api` 与 `zenpie-plugin`（Track A，含 `testing` 合规测试特性）。`zenpie-abi` 保持 `#![forbid(unsafe_code)]`，不固化 `abi_stable` / `async-ffi`。
2. **Track B 降为 1.0 之后的增量扩展**：`plugin.toml` 里保留 `kind = "rust-dylib"`，无头宿主在加载前直接拒绝这类插件。将来需要时用独立 crate（如 `zenpie-abi-sabi`）接入。
3. **`1.0` 的双宿主一致性指的是 `FakeHost == zenpie-host` 同构回归**：`E2E-LOADER-008` 移到 [05-e2e-testing.md](../architecture/05-e2e-testing.md) 的待解锁清单，等 Track B 落地后再做。

## 否决的方案

- **补齐 `sabi` 与动态库加载器再定 `1.0`**：没有真实插件验证，此时冻结 `abi_stable 0.11` 的内存布局容易过早僵化；还要让 `zenpie-abi`、`zenpie-host` 放开 `unsafe_code`，并维护多平台原生构建，违背 [PRODUCT.md](../../PRODUCT.md)。
- **不经共识直接跳过 Track B 发 `1.0`**：规范文档和发布物会对不上。

## 重查条件

当首个真实插件撞上 `wasmi` 加 `BodyHandle` 直接转发的吞吐天花板，或出现无法经宿主导入满足的原生系统调用需求时，重新评估并启用独立的 1.0 之后 Track B 扩展包。

2026-12-10：`middleware-redact` 要运行本机识别模型，真的触发了这条重查条件。这个需求能经宿主导入满足，所以结论不变，Track B 继续推迟，做法见 [ADR-0017](0017-Redact-then-restore-with-host-local-detection.md)。

## 附录

2026-12-08 实测：`wasmi` 冷加载 `< 5 ms`，流式转发时宿主不改动内容的额外开销 `< 1 ms`（见 [ADR-0002](0002-Use-wasmi-for-pure-Rust-zero-C-Wasm-plugins.md)、[ADR-0003](0003-Use-a-JSON-field-named-Core-Wasm-ABI-instead-of.md)）。

相关规范：[01-architecture.md](../architecture/01-architecture.md)、[03-plugin-abi.md](../architecture/03-plugin-abi.md)、[05-e2e-testing.md](../architecture/05-e2e-testing.md)。
