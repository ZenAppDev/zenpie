# ZenPie Agent Guide

ZenPie 是用纯 Rust 实现的插件加载器和 Agent 接入中心。官方插件放在独立仓库 `ZenAppDev/zenpie-plugins`。

- 设计新功能或判断某项能力是否属于 Core 时，先读 [PRODUCT.md](PRODUCT.md)。
- 提 PR、走共识流程时，按 [CONTRIBUTING.md](CONTRIBUTING.md) 操作。
- 修改某个文件前，在 [docs/INDEX.md](docs/INDEX.md) 的“按代码位置”一节查找相关的 ADR。

## 已由检查保证的规则

「改动只能通过 PR 合入 `main`，只允许 Squash merge」来自 GitHub ruleset `protect-main` 与仓库合并设置，不在本仓库代码里。其余规则全部由检查强制，违反时直接报错：PR 标题前缀、核心与网关零 C 编译、crate 分层与依赖方向、核心插件边界与冻结的 WIT ABI、网关顶层模块白名单、`docs/` 目录与失效链接、常驻上下文大小与文档抄写源码。执行位置见 [`.github/workflows/ci.yml`](.github/workflows/ci.yml)、[`.github/workflows/harness.yml`](.github/workflows/harness.yml) 与 [`tests/deps/`](tests/deps/)。

## 检查覆盖不到的约定

检查只能拦住写得出来的规则，下面两条要靠人判断。它们分别对应 [CONTRIBUTING.md](CONTRIBUTING.md) 分档共识表里的 L2 和 L3，条件写在那张表里。

1. **要改跨模块边界、公共 API 或 ABI，或者要设计新功能时，先公开方案。** 先提一个 Issue，或者一个只含方案的 PR，公示 24 小时。窗口内没有人反对，才可以开始写代码。
2. **要调整已有的架构约束时，先讨论，再记录 ADR，然后才改代码。** 把结论写进 ADR 之后再动代码，后来的人才知道当时为什么这么定。

## 写文档和维护规则

- 写或修改文档、PR 描述前，读 `.agents/skills/technical-writing/SKILL.md`。
- 同一类错误第二次出现时，按 `.agents/skills/correct/SKILL.md` 把它变成检查，不要在本文件追加提醒。
- 清理存量文档或规则时，按 `.agents/skills/no-prose/SKILL.md` 操作。

<!-- docstrata:begin 以下由 docstrata 生成，手改会被覆盖 -->

## 项目上下文（docstrata）

### 记录

定下方案取舍、测出关键数据或发现外部限制时，先把它写成测试、类型或代码旁的注释。写不进代码时，确认它同时满足下面四个条件，再用 `docstrata record` 记成一条 ADR：

1. **改回去的代价高。** 换掉要花很多时间，例如数据库、鉴权方式和模块边界。
2. **读代码的人会想知道原因。** 后来的人会疑惑为什么这样做，或者会重新提出被否决的方案。
3. **有过真实的取舍。** 当时有别的可行方案。实测数据和外部限制也算，它们是取舍的依据。
4. **现在仍然有效。**

只记录你能确认四个条件都成立的内容。记录之后，在回复末尾用一句话告诉用户记了什么。写法见 `docstrata` skill。

### 读取

提出方案或修改代码之前，先看下面的清单。清单中有相关的 ADR，或者某条 ADR 的代码路径包含你要修改的文件时，打开全文，核对它记录的日期和测试条件：

- **条件没有变化：** 引用原结论，并说明当时否决其他方案的原因。
- **条件已经变化：** 说明原结论只适用于旧条件，建议先做一次小样本重测。
- **结论已经被推翻：** 用 `docstrata record --supersedes <旧编号>` 记一条新 ADR，命令会删除旧文件。

### 文档目录

`docs/` 下的文档放进这些子目录：`adr/`、`guides/`、`architecture/`、`knowledge/`、`archive/`。文档使用英文/ASCII 文件名，例外文件可在 `.docstrata/config.json` 的 `keepOriginalNames` 中配置。提交前运行 `docstrata check`。

### ADR 清单（16 条）

全文在 `docs/adr/` 下，文件名以编号开头。

- ADR-0002 Use wasmi for pure Rust zero-C Wasm plugins · `Cargo.toml` +4
- ADR-0003 Use a JSON field-named Core Wasm ABI instead of the Canonical ABI · `docs/architecture/03-plugin-abi.md` +4
- ADR-0006 Defer Track B rust-dylib out of 1.0 ABI scope · `crates/zenpie-abi/**` +3
- ADR-0008 Generate brand assets from code with graphite-light default · `assets/brand/**` +2
- ADR-0010 Add exclusive protocol slot with ABI 1.1 for MxN translation · `docs/architecture/12-protocol-translation.md` +4
- ADR-0011 Version contract crates at 1.0 and retire ABI 0.1 · `crates/zenpie-abi/**` +5
- ADR-0013 Use static registry.json with source-bound SHA-256 and Stage 0 permission diff · `crates/zenpie-host/src/discovery.rs` +2
- ADR-0017 Redact then restore with host local detection · `docs/architecture/10-middleware-and-observer.md` +2
- ADR-0020 Unify desktop and gateway into a single zenpie binary · `Cargo.toml` +9
- ADR-0021 Use CPUI with zero-C guard · `crates/**` +5
- ADR-0022 Store all secrets as 0600 files under .zenpie/data without OS keyring · `crates/zenpie-desktop/src/federation.rs` +3
- ADR-0023 Pluginize gateway routing and protocol codecs with dynamic table · `PRODUCT.md` +22
- ADR-0024 Pluginize gateway catalog, telemetry, mcp, and sync planning · `tests/deps/src/plugin_boundary.rs` +24
- ADR-0025 Sync over the Slot::Tools HTTPS plugin instead of the system git CLI · `docs/architecture/11-cross-device-sync.md` +3
- ADR-0026 Pluginize usage recording and replace host trace ring with live InFlight phases · `docs/architecture/10-middleware-and-observer.md` +5
- ADR-0027 Keep provider local credential imports inside confirmed manifest capabilities · `crates/zenpie-decl/src/auth.rs` +5

<!-- docstrata:end -->
