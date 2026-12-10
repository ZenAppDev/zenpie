---
sources: ["crates/zenpie-abi/**", "crates/zenpie-host/**", "crates/zenpie-plugin/**", "crates/zenpie-plugin-test/**", docs/architecture/03-plugin-abi.md]
recheck-when: a real plugin hits a wasmi throughput ceiling or requires native OS syscalls
created: 2026-12-08
---

# Defer Track B rust-dylib out of 1.0 ABI scope

## 背景

M3 要求完成 `api` / `abi` / `decl` 定版 `1.0`，但 `03-plugin-abi.md §8.2` 第 7 项原要求双端跑 `plugin.wasm` 与 `rust-dylib`，且 `E2E-LOADER-008` 仍阻塞在 `zenpie-abi::sabi`。
截至 2026-12-08，Track A（`wasmi` Core Wasm + `declarative`）已覆盖 M0–M3 全部官方与社区插件及 M4 参考插件，零真实业务插件依赖 `rust-dylib`。

## 结论

**将 Track B（`rust-dylib` / `abi_stable` + `async_ffi`）移出 `1.0` ABI 契约范围**，`1.0` 以 Track A（Core Wasm JSON ABI）与 `declarative` 为唯一基线：

1. **`1.0` 冻结范围**：覆盖 `zenpie-abi`（`zenpie:plugin@1.0.0`）、`zenpie-decl`、`zenpie-api`、`zenpie-plugin`（Track A）与 `zenpie-plugin-test`；`zenpie-abi` 保持 `#![forbid(unsafe_code)]`，不固化 `abi_stable` / `async-ffi`。
2. **Track B 降格为 Post-1.0 增量扩展**：保留 `plugin.toml` 的 `kind = "rust-dylib"` 与 Stage 2 无头拦截守门；未来按需以独立 crate（如 `zenpie-abi-sabi`）增量接入。
3. **一致性与 E2E 口径对齐**：`03-plugin-abi.md §8.2` 第 7 项在 `1.0` 界定为 `FakeHost == zenpie-host` 双宿主同构回归；`E2E-LOADER-008` 移入 `06-e2e-testing.md §2.7` Post-1.0 目录。

## 否决的方案

- **补齐 `sabi` 与动态库加载器再定 `1.0`**：零真实插件验证下冻结 `abi_stable 0.11` 布局极易过早僵化，并迫使 `zenpie-abi`/`zenpie-host` 放开 `unsafe_code`、维护 6 目标原生构建矩阵，违背 [PRODUCT.md](../../PRODUCT.md)。
- **不经共识直接跳过 Track B 发 `1.0`**：造成规范文档与发布物自相矛盾，留下未解释的 M0 `blocked` 项。

## 重查条件

当首个真实插件在 `wasmi` + `BodyHandle` 零拷贝下撞到吞吐天花板，或出现无法经宿主导入满足的原生系统调用需求时，重评并启用独立 Post-1.0 Track B 扩展包。

2026-12-10：`middleware-redact` 要运行本机识别模型，触发了吞吐天花板这一条。这个需求能经宿主导入满足，所以本条结论不变，Track B 继续推迟，做法见 [ADR-0017](0017-Redact-then-restore-with-host-local-detection.md)。

## 附录

2026-12-08 现状基线：工作区 `0.1.1`，`ABI_VERSION = "0.1"`，`crates/zenpie-abi` 仅含 `core` 模块且启用 `#![forbid(unsafe_code)]`；`wasmi` 实测冷加载 `< 5 ms`、流式零拷贝代理开销 `< 1 ms`（[ADR-0002](0002-Use-wasmi-for-pure-Rust-zero-C-Wasm-plugins.md)、[ADR-0003](0003-Use-a-JSON-field-named-Core-Wasm-ABI-instead-of.md)）。
相关规范：[01-architecture.md](../architecture/01-architecture.md)、[03-plugin-abi.md](../architecture/03-plugin-abi.md)、[06-e2e-testing.md](../architecture/06-e2e-testing.md)。
