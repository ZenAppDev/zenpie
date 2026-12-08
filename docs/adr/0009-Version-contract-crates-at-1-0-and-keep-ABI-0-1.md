---
sources: ["crates/zenpie-abi/**", "crates/zenpie-host/src/wasm/**", crates/zenpie-host/src/manifest.rs, scripts/release/releaselib.py, Cargo.toml, docs/specs/core-wasm-abi.md]
recheck-when: "wasmi gains native Component Model support, the host ships 2.0 and retires LEGACY_0_1, or a contract crate must release in lockstep with the host"
created: 2026-12-08
---

# Version contract crates at 1.0 and keep ABI 0.1 side by side

## 背景

ADR-0006 确定了 `1.0` 的范围，但还有两件事没定：

1. **已发布插件怎么办**。Core Wasm ABI 把 WIT 包版本拼进导入模块名和导出名（core-wasm-abi.md §3）。WIT 从 `0.1.0` 升到 `1.0.0` 后，按旧规则，宿主会拒绝全部已发布插件（2026-12-08 时，插件仓共 11 个，全部是 `abi_version = "0.1"`），装了它们的用户升级宿主后会直接不可用。
2. **契约 crate 用什么版本号**。之前所有 crate 都继承工作区版本，发版流水线每次 bump 都会一起改。这样 `1.0` 定版后，宿主的下一个补丁版本也会改动契约 crate 的版本号，和 04-cicd-ota.md §8 里「契约 crate 独立发版」的定位冲突。

## 结论

1. **按「代」并存兼容**：`zenpie_abi::core::GENERATIONS` 登记宿主支持的每一代（当前是 `1.0` 和 `0.1`）。宿主按插件 `zenpie:abi` 段里的 `abi` + `wit` 精确选出它属于哪一代，导入白名单、导出名核对和运行期调用都按那一代的命名。两代的函数表、签名和 JSON 编码完全相同，宿主用 `wasmi::Linker::alias_module` 把同一套导入实现挂到旧模块名下，不需要第二份实现。一个插件只能用一代的命名，混用会被拒绝。`0.1` 兼容保留到 `2.0`。
2. **契约 crate 独立 `1.0.0`**：`zenpie-abi`、`zenpie-decl`、`zenpie-api`、`zenpie-plugin`、`zenpie-plugin-test` 不再继承工作区版本。发版脚本（`releaselib.rewrite_cargo_toml` / `rewrite_cargo_lock`）只改写版本号等于旧工作区版本的内部 crate。
3. **结构体演进**：契约 crate 的公开结构体都实现 `Default`，`1.x` 只追加带 `#[serde(default)]` 的字段，下游构造时写 `..Default::default()`。没有给结构体加 `#[non_exhaustive]`。

## 否决的方案

- **硬切到 `1.0`，不兼容 `0.1`**：改动最少，但用户升级宿主后，所有已装插件都会停止加载，直到插件仓全部重发、用户逐个更新为止。
- **宽松匹配，忽略模块名里的版本号**：等于把导入白名单放开到任意版本，以后真有不兼容的主版本时就拦不住了。
- **契约 crate 继续跟随工作区版本**：宿主每次补丁发版都会让契约 crate 的版本号跳一次，插件作者看不出契约本身有没有变化。
- **所有契约结构体加 `#[non_exhaustive]`**：可以由编译器强制保证，但跨 crate 就不能再用字面量构造，约 40 个结构体都要补构造函数，宿主和测试里约 70 处要重写；收益和 `Default` 约定相比不足以抵消改动量。

## 重查条件

- `wasmi` 原生支持 Component Model，或宿主改用 Canonical ABI：命名方式和兼容机制都要重新设计。
- 发布 `2.0`：届时删除 `LEGACY_0_1`，并在前一个版本的 CHANGELOG 里提前公告。
- 某个契约 crate 需要和宿主同步发版（例如契约变更必须配合宿主同时上线）：重新评估是否要回到统一版本号。
