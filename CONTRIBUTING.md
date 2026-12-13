# 协作指南（CONTRIBUTING）

ZenPie 是一个小型、自发、AI-native 的开源项目。群聊只用来实时沟通和发链接。所有结论、任务和决策都落到 GitHub 仓库里，这样每位成员和每个 Coding Agent 拿到的是同一份上下文。

## 1. 快速初始化（全员必做）

本项目用项目级的 `docstrata` 管理 ADR（架构决策记录）和文档索引，不往全局环境里装东西。拉下代码后执行一次（需要 Node.js >= 18）：

```bash
npm install
npm run context:setup
```

`npm run context:setup` 就是 `docstrata init`。它会在本地安装 git 的 pre-commit 钩子，钩子只运行 `docstrata check --no-write`。钩子由这一步生成，不在仓库里。

常用命令：
- `npm run context:check`：先跑 `docstrata check`，检查文档目录、失效链接和索引是否同步；再跑 `scripts/context-lint.mjs`，检查常驻上下文的大小、失效的路径引用、文档里抄写的源码和 skill 的加载方式。CI 跑完整检查，本地 pre-commit 钩子只跑 `docstrata check --no-write`。
- `npm run context:lint -- --all`：列出仓库里全部存量问题。`context:check` 默认只拦本次改动新增的问题。
- `npm run context:index`：改过或新增 ADR 后，刷新 `docs/INDEX.md` 和 `AGENTS.md` 里的清单。
- `npx docstrata record --title "<English conclusion title>"`：记录一条新的 ADR。

## 2. 工具分工

| 载体 | 负责什么 | 不做什么 |
| --- | --- | --- |
| **群聊** | 实时讨论、同步链接、提醒看 PR | 不做决策归档。聊出结论后当天转成 GitHub 链接贴回群里 |
| **Discussions** | 开放脑暴、方向探讨、早期 RFC（`Ideas` / `RFC` / `Q&A`） | 不跟开发进度 |
| **Issues** | 明确的待办任务、Spike、待决策项，以及认领 | 不当闲聊区 |
| **Pull Requests** | 只含方案的 PR（文档和接口方案）与代码 PR（代码实现） | 不接受没讨论过就提交的超大 AI 生成 PR |

**认领规则（避免两人做同一件事）**：动手前在对应 Issue 留言认领，或把自己指派为 `Assignee`。认领后超过 **5 天** 没有公开进展（没有 Draft PR，也没有评论更新），他人询问后 **24 小时** 内没有回复，就可以接手。

## 3. 协作与合并规则

当前处于 `0.x` 迭代期，做法是：每一次改动都留下记录，CI 必须全绿，合入不强制人工审批，节奏快。等进入稳定版并开放外部社区贡献后，升级为强制至少 1 人 Approve。

- **分支保护**：不允许直接向 `main` 推送。所有改动都走分支加 PR，统一用 **`Squash and merge`** 合入。
- **分支命名**：`<type>/<short-slug>`，例如 `feat/zenpie-http`、`fix/wasm-timeout`、`docs/adr-plugin-abi`、`spike/cpui-windows`。
- **PR 标题（Commit 规范）**：本地分支上的提交不限制。**PR 标题必须用 Conventional Commits 的英文前缀**（`feat:`、`fix:`、`docs:`、`refactor:`、`test:`、`perf:`、`build:`、`ci:`、`chore:`、`revert:`），描述中文优先，也可以用英文（例如 `feat: 新增流式 HTTP 客户端封装`）。

### 分档共识机制

| 档位 | 适用范围 | 共识方式 | 合入要求 |
| --- | --- | --- | --- |
| **L1 常规改动** | Bugfix、单测、文档勘误、已认领任务的独立实现、技术探针（Spike） | 谁做谁定。作者自己定方案，不需要先找人表态 | CI 全绿即可自行合并，`CODEOWNERS` 会自动通知相关人抽查 |
| **L2 方案 / 接口** | 跨模块边界、公共 API 或 ABI 的改动，以及设计新功能 | 先提 Issue 或只含方案的 PR，公示 24 小时。窗口内没有有效的 `-1` 就算通过 | CI 全绿，且公示期内无人反对 |
| **L3 架构基线** | 调整已有的架构约束，或修改 `docs/architecture/` 下的文档 | 调整约束时先发起讨论并记录一条 ADR，再改代码。改 `docs/architecture/` 需要维护者明确同意 | 维护者明确同意，需要时 ADR 已合入 |

**表决写法**：`+1` 赞成；`0` 不反对也不阻拦；`-1` 否决，必须附上具体原因或替代方案，否则不算数。技术争议超过 24 小时还没有结论时，按最小可运行的 PoC 或实测数据来定。

## 4. 文档与 Context 规范

- **语言**：文档正文以中文为主。文件名和 ADR 标题统一用英文，便于长期对外开放协作。
- **目录**：业务文档统一放进 `docs/` 下的 `architecture/`、`guides/`、`knowledge/`、`adr/`、`archive/` 五个子目录，允许放哪些目录写在 `.docstrata/config.json` 的 `docDirs` 里。根目录不散放文档。
- **ADR 边界**：能写进类型、测试和代码注释的，不写 ADR。其余按 [AGENTS.md](AGENTS.md) 里的 `docstrata` 规则记录。写文档的句子规则见 [`.agents/skills/technical-writing/SKILL.md`](.agents/skills/technical-writing/SKILL.md)。

## 5. AI 协作底线

- 鼓励大家用 Coding Agent 提效，但 **PR 作者对每一行 diff 负责**：要理解改动的边界，不往仓库里倒未经消化的代码。
- 中大型改动请先用只含方案的 PR 把设计说清楚，不要没讨论过就直接提交超大 PR。
- 提交代码 PR 必须附带 **真实跑过的验证证据**（命令输出或截图），并尽量让一个 PR 只做一件事。
