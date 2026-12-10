---
supersedes: [ADR-0009]
aliases: [ADR-0009]
sources: ["crates/zenpie-abi/**", "crates/zenpie-host/src/wasm/**", crates/zenpie-host/src/manifest.rs, scripts/release/releaselib.py, Cargo.toml, docs/architecture/03-plugin-abi.md]
recheck-when: "wasmi gains native Component Model support, or a contract crate must release in lockstep with the host"
created: 2026-12-09
---

# Version contract crates at 1.0 and retire ABI 0.1

本决策取代原 ADR-0009。

## 背景

ADR-0009 曾保留 `LEGACY_0_1`（`abi_version = "0.1"` / `zenpie:plugin@0.1.0`）以及 `decl_version = "0.1"` 的兼容路径，理由是当时官方插件仍停留在 `0.1` 预发布代。截至 2026-12-09，官方插件仓（`ZenAppDev/zenpie-plugins`）全部 15 个插件均已迁移至 `abi_version = "1.0"`、`decl_version = "1.0"` 并统一升级至 `1.0.0`，继续维护预发布 `0.1` 兼容分支只会增加 ABI 校验、测试夹具与文档的维护负担。

同时，契约 crate 独立 `1.0.0` 发版与结构体 `Default` 演进约定继续有效。

## 结论

1. **退役预发布 `0.1`，仅保留 `1.0+` 按代演进**：删除 `zenpie_abi::core::LEGACY_0_1`，`zenpie-host` 与 `zenpie-preview` 明确拒绝 `0.x` 版本；保留 `AbiGeneration`、`GENERATIONS` 与 `wasmi::Linker::alias_module` 按代挂载机制（现已登记 `1.1` `CURRENT` 与 `1.0` `LEGACY_1_0`，见 [ADR-0010](0010-Add-exclusive-protocol-slot-with-ABI-1-1-for-MxN.md)）。
2. **契约 crate 独立 `1.x` 版本**：`zenpie-decl`（`1.0.0`）、`zenpie-abi`、`zenpie-api`、`zenpie-plugin`、`zenpie-plugin-test`（`1.1.0`）独立维护 `1.x` 版本号，不跟随宿主工作区版本（`0.0.1`+）；发版脚本（`releaselib.rewrite_cargo_toml` / `rewrite_cargo_lock`）只改写版本号等于旧工作区版本的内部 crate。
3. **结构体演进**：契约 crate 的公开结构体全部实现 `Default`，`1.x` 只追加带 `#[serde(default)]` 的字段，下游构造时写 `..Default::default()`，不给结构体加 `#[non_exhaustive]`。

## 否决的方案

- **继续把 `LEGACY_0_1` 保留到宿主 `2.0`**：官方插件仓已全量迁移至 `1.0`，预发布 `0.1` 插件已无维护价值，继续保留会拖累 Stage 0/4 校验逻辑、测试矩阵与文档清晰度。
- **连同 `AbiGeneration` / `GENERATIONS` 机制一并删除**：将导致未来发布 ABI `1.1` 时需要重新实现按代命名和 `alias_module` 复用，保留轻量表结构成本极低且无运行时开销。
- **契约 crate 回到跟随工作区版本**或**对结构体加 `#[non_exhaustive]`**：否决理由沿用原 ADR-0009。

## 重查条件

- `wasmi` 原生支持 Component Model，或宿主改用 Canonical ABI：命名方式与按代兼容机制需要重新设计。
- 某个契约 crate 需要和宿主同步发版：重新评估是否回到统一版本号。
