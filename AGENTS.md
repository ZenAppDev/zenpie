# ZenPie 项目协作说明

本文件只保留高频命令、红线与按需入口，详细规范放对应文档与子目录 `AGENTS.md`。

## 常用命令（`rustup override` = `1.100.1`）

- 首次开发环境准备（自动 `cargo install` sccache / cargo-nextest）：`./scripts/dev.sh setup`（Windows 用 `dev.cmd setup`，会同时把 `rustc-wrapper = "sccache"` 写入用户级 `~/.cargo/config.toml`）
- Windows 快捷入口：`dev.cmd <setup|doctor|build|build-gateway|build-gui|test|check|clean [--all] [--cache]>`（PowerShell 脚本在 `scripts/dev.ps1`）
- 快环检查（Clippy + Nextest）：`./scripts/dev.sh check`（或 `dev.cmd check`）
- 视觉对比板（浅/深色静默截图 + 原生菜单栏）：`./scripts/dev.sh gallery [shot...]`
- 隔离 E2E 场景：`./scripts/dev.sh scene <first|model|vendor|install|offline|ext|link|ops>`
- 生成验收页（录像、截图、意见与决策）：`./scripts/dev.sh board`
- 节点过关清场：`./scripts/dev.sh clean`

## 三档边界

- **必做（Always）：**
  - 所有真实服务/界面验证必须走 `tests/scenes/in-box.sh` 沙箱与 `4625/4626` 端口，仅用假密钥。
  - 所有面向用户的桌面界面、原生托盘及 Rust 宿主/模型文案改动必须遵循 i18n 规范并同步覆盖全部已支持语言（`locales/zh-CN/` 与 `locales/en-US/`，禁止在源码中新增硬编码中文文案），通过 `scripts/check-i18n.py` 与 `scripts/check-words.py`。
  - 验收过关后执行 `./scripts/dev.sh clean` 清理 `/tmp/zenpie-lab`。
  - 不可逆架构决策用 `docstrata record` 记成 ADR。
- **先问（Ask first）：**
  - 改写后端配置落盘/还原语义、外部发布或改 Git 历史、全局装工具、清理工作区外文件。
- **禁碰（Never）：**
  - 严禁触碰日常端口 `3625/3626` 及宿主机真实 `~/.zenpie`、`~/.claude`、`~/.codex` 与钥匙串。
  - 日常迭代不顺手跑 `cargo build --release`。

## 按需入口

- 视觉设计体系正本：`DESIGN.md`（中文措辞、权限与差异规范见 `docs/guides/界面规范.md`）
- 国际化与文案资源：`locales/{zh-CN,en-US}/{desktop-pages,desktop-components,tray,host}.json`、`apps/desktop-ui/src/i18n/`、`crates/gui/zenpie-gui-model/src/i18n.rs`、`scripts/check-i18n.py`（语言覆盖：`--lang` / `ZENPIE_LANG`）
- 前端规范与源码：`apps/desktop-ui/AGENTS.md`、`apps/desktop-ui/`
- 桌面宿主与菜单栏规范：`crates/gui/zenpie-gui/AGENTS.md`、`crates/gui/zenpie-gui/`
- 端到端核心旅程与视觉验收：`tests/scenes/README.md`、`tests/scenes/`、`scripts/dev.sh`
- 风险分区与验证策略：`docs/guides/验证策略.md`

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

`docs/` 下的文档放进这些子目录：`adr/`、`specs/`、`guides/`、`architecture/`、`knowledge/`、`archive/`。给人阅读的文档用中文文件名，被程序或其他团队按原名引用的文件保持原名。提交前运行 `docstrata check`。

### ADR 清单（3 条）

全文在 `docs/adr/` 下，文件名以编号开头。

- ADR-0002 桌面验证强制走沙箱与 4625 隔离端口 · `tests/scenes/**`
- ADR-0004 双二进制分离与 C2 桌面三层混合架构 · `crates/gui/zenpie-gui/**` +2
- ADR-0005 统一全仓序列化栈至 serde 与 serde_json · `Cargo.toml` +2

<!-- docstrata:end -->
