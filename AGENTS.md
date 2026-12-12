# ZenPie Agent Guide

ZenPie 是用纯 Rust 实现的插件加载器和 Agent 接入中心。官方插件放在独立仓库 `ZenAppDev/zenpie-plugins`。

- 设计新功能或判断某项能力是否属于 Core 时，先读 [PRODUCT.md](PRODUCT.md)。
- 提 PR、走共识流程时，按 [CONTRIBUTING.md](CONTRIBUTING.md) 操作。
- 修改某个文件前，在 [docs/INDEX.md](docs/INDEX.md) 的“按代码位置”一节查找相关的 ADR。
- 设计或修改桌面端 UI/UX（`crates/zenpie-desktop/`）前，先读 [docs/guides/desktop-ui-workflow.md](docs/guides/desktop-ui-workflow.md) 获取规范优先级与按需 skill 索引。

## 已由检查保证的规则

下列规则由 CI 或仓库设置强制执行，违反时会直接报错：

| 规则 | 执行位置 |
| --- | --- |
| 改动只能通过 PR 合入 `main`，只允许 Squash merge | GitHub ruleset `protect-main` 和仓库合并设置 |
| PR 标题使用 Conventional Commits 英文前缀 | `.github/workflows/harness.yml` |
| `zenpie-host` 和 `zenpie-core` 不依赖 C 编译器 | `.github/workflows/ci.yml` 中的 `gateway-zero-c`、`tests/deps/tests/workspace.rs`、`deny.toml` |
| crate 分层和依赖方向 | `tests/deps/tests/workspace.rs` |
| `docs/` 目录、英文文件名、ADR 格式和失效链接 | `npm run context:check` 中的 `docstrata check` |
| 常驻上下文大小、失效的路径引用、文档抄写源码、skill 按需加载 | `npm run context:check` 中的 `scripts/context-lint.mjs` |

## 检查覆盖不到的约定

1. 改动跨模块边界、公共 API 或 ABI，或者设计新功能时，先提 Issue 或只含方案的 PR，等待 24 小时无人反对。修改 `docs/architecture/` 需要维护者明确同意。
2. 某项架构约束需要调整时，先发起讨论并记录 ADR，再改代码。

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

`docs/` 下的文档放进这些子目录：`adr/`、`specs/`、`guides/`、`architecture/`、`knowledge/`、`archive/`。文档使用英文/ASCII 文件名，例外文件可在 `.docstrata/config.json` 的 `keepOriginalNames` 中配置。提交前运行 `docstrata check`。

### ADR 清单（15 条）

全文在 `docs/adr/` 下，文件名以编号开头。

- ADR-0002 Use wasmi for pure Rust zero-C Wasm plugins · `Cargo.toml` +4
- ADR-0003 Use a JSON field-named Core Wasm ABI instead of the Canonical ABI · `docs/specs/core-wasm-abi.md` +4
- ADR-0005 Keep node admin keys in the OS keyring with a 0600 file fallback · `crates/zenpie-desktop/src/federation.rs` +1
- ADR-0006 Defer Track B rust-dylib out of 1.0 ABI scope · `crates/zenpie-abi/**` +3
- ADR-0007 Use a private Git repo via system git CLI for device sync · `docs/architecture/13-cross-device-sync.md` +3
- ADR-0008 Generate brand assets from code with graphite-light default · `assets/brand/**` +2
- ADR-0010 Add exclusive protocol slot with ABI 1.1 for MxN translation · `docs/architecture/14-protocol-translation.md` +4
- ADR-0011 Version contract crates at 1.0 and retire ABI 0.1 · `crates/zenpie-abi/**` +5
- ADR-0012 Allow mimalloc and vc-ltl with core zero-C guard · `crates/**` +5
- ADR-0013 Use static registry.json with source-bound SHA-256 and Stage 0 permission diff · `crates/zenpie-host/src/discovery.rs` +2
- ADR-0014 Ship built-in core hubs with zenpie-decl 1.1 and Windows self-install · `PRODUCT.md` +10
- ADR-0015 Redact then restore values in middleware-redact · `docs/architecture/12-middleware-and-observer.md` +1
- ADR-0016 Keep desktop single-workbench with tray close and full quit · `DESIGN.md` +1
- ADR-0017 Keep desktop on gpui-kit GPU rendering instead of migrating to CPUI · `crates/zenpie-desktop/Cargo.toml` +1
- ADR-0018 Unify desktop and gateway into single zenpie binary · `Cargo.toml` +6

<!-- docstrata:end -->
