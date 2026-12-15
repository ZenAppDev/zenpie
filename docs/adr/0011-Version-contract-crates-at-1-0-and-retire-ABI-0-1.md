---
supersedes: [ADR-0009]
aliases: [ADR-0009]
sources: ["crates/zenpie-abi/**", "crates/zenpie-host/src/wasm/**", crates/zenpie-host/src/manifest.rs, scripts/release/releaselib.py, Cargo.toml, docs/architecture/03-plugin-abi.md]
recheck-when: "wasmi gains native Component Model support, or contract crates split out into an independent repository"
created: 2026-12-09
---

# Unify workspace crate versions while keeping generational ABI 1.0+

本决策取代原 ADR-0009。

## 背景

ADR-0009 曾保留 `LEGACY_0_1`（`abi_version = "0.1"` / `zenpie:plugin@0.1.0`）和 `decl_version = "0.1"` 的兼容路径，因为当时官方插件还停在 `0.1` 预发布代。截至 2026-12-09，官方插件仓（`ZenAppDev/zenpie-plugins`）全部 15 个插件都已迁移到 `abi_version = "1.0"`、`decl_version = "1.0"`，并统一升到 `1.0.0`。继续维护预发布 `0.1` 兼容分支，只会增加 ABI 校验、测试夹具和文档的维护量。

公开结构体按 `Default` 演进的约定继续有效；全部工作区 crate 自 `0.0.3` 起统一跟随 `[workspace.package].version` 发布，而插件二进制兼容性继续由 `AbiGeneration` 独立判定。

## 结论

1. **退役预发布 `0.1`，只保留 `1.0+` 按代演进**：删除 `zenpie_abi::core::LEGACY_0_1`，`zenpie-host` 和 `zenpie-preview` 不再接受 `0.x` 版本。按代挂载机制保留下来：`AbiGeneration`、`GENERATIONS` 和 `wasmi::Linker::alias_module`，现在登记了 `1.1`（`CURRENT`）和 `1.0`（`LEGACY_1_0`），见 [ADR-0010](0010-Add-exclusive-protocol-slot-with-ABI-1-1-for-MxN.md)。
2. **工作区统一跟随主版本号（从 `0.0.3` 起）**：从 `0.0.3` 起，全部工作区成员 crate（含 4 个契约 crate）都通过 `version.workspace = true` 跟随 `[workspace.package].version` 发布，`releaselib` 会同步改写所有内部成员。协议兼容仍按 `AbiGeneration`（`1.0` / `1.1`）单独判定。
3. **结构体按 `Default` 演进**：契约 crate 的公开结构体都实现 `Default`，`1.x` 只追加带 `#[serde(default)]` 的字段，下游构造时写 `..Default::default()`，不给结构体加 `#[non_exhaustive]`。

## 否决的方案

- **把 `LEGACY_0_1` 留到宿主 `2.0`**：官方插件仓已经全部迁到 `1.0`，预发布 `0.1` 插件没有维护价值，留着会拖累 Stage 0/4 校验逻辑、测试矩阵和文档。
- **连同 `AbiGeneration` / `GENERATIONS` 机制一起删掉**：将来发 ABI `1.1` 时要重新实现按代命名和 `alias_module` 复用。这张表很轻，没有运行时开销。
- **给公开结构体加 `#[non_exhaustive]`**：会迫使所有下游放弃结构体字面量初始化；改用 `Default` + `#[serde(default)]` 既保留字面量写法，又能向后兼容追加字段。
- **在 `0.x` 阶段长期为契约 crate 维护独立版本号**：每次主仓与插件仓联动发版都要协调两套版本号；统一跟随工作区版本由 `tests/deps` 强制检查，协议兼容仍按 `AbiGeneration`（`1.0` / `1.1`）单独判定。

## 重查条件

- `wasmi` 原生支持 Component Model，或宿主改用 Canonical ABI：命名方式和按代兼容机制要重新设计。
- 某个独立仓库插件生态需要独立的 SemVer 节奏、并与宿主工作区解耦时，再评估拆出独立版本。
