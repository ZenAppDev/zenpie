# 协作指南（CONTRIBUTING）

ZenPie 是一个小型、自发、AI-native 的开源项目。**群聊只负责实时沟通与发链接，所有结论、任务与决策以 GitHub 仓库为准**，确保所有成员与 Coding Agent 共享同一份上下文。

## 1. 快速初始化（全员必做）

本项目使用项目级 `docstrata` 管理 ADR（架构决策记录）与文档索引，避免污染全局环境。拉取代码后执行一次（需 Node.js >= 18）：

```bash
npm install
npm run context:setup
```

常用命令：
- `npm run context:check`：先运行 `docstrata check`，检查文档目录、失效链接和索引是否同步；再运行 `scripts/context-lint.mjs`，检查常驻上下文大小、失效的路径引用、文档中抄写的源码和 skill 的加载方式。CI 会运行完整检查，本地 `pre-commit` 钩子只运行 `docstrata check`
- `npm run context:lint -- --all`：列出仓库中全部存量问题，`context:check` 默认只拦截本次改动新增的问题
- `npm run context:index`：修改或新增 ADR 后刷新 `docs/INDEX.md` 与 `AGENTS.md` 清单
- `npx docstrata record --title "<English conclusion title>"`：记录新的 ADR

## 2. 工具分工（GitHub 全家桶）

| 载体 | 负责什么 | 不做什么 |
| --- | --- | --- |
| **群聊** | 实时讨论、同步链接、提醒看 PR | 不作为决策归档；聊出结论后当天转成 GitHub 链接贴回群里 |
| **Discussions** | 开放脑暴、方向探讨、早期 RFC（`Ideas` / `RFC` / `Q&A`） | 不跟踪开发进度 |
| **Issues** | 明确待办任务、Spike、待决策项与认领防撞车 | 不当闲聊区 |
| **Pull Requests** | Spec-only PR（文档/接口方案）与 Code PR（代码实现） | 不接受未经讨论的超大 AI 生成 PR |

**防撞车认领规则**：动手前在对应 Issue 留言认领（或指派 `Assignee`）；认领后超过 **5 天** 无公开进展（Draft PR 或评论更新），他人询问 **24h** 无回复即可接手。

## 3. 协作与合并规则（0→1 探索期）

当前处于 0→1 探索期（M0–M1），目标是**强留痕、强 CI、软审批、高节奏**。待 M1 交付首个可用 MVP 或开放外部社区贡献时，升级为强制至少 1 人 Approve。

- **分支保护**：禁止直接向 `main` 推送，所有改动均通过分支 + PR 合入，统一使用 **`Squash and merge`**。
- **分支命名**：`<type>/<short-slug>`，例如 `feat/zenpie-http`、`fix/wasm-timeout`、`docs/adr-plugin-abi`、`spike/gpui-windows`。
- **PR 标题（Commit 规范）**：本地分支提交不限制；**PR 标题必须使用 Conventional Commits 英文前缀**（`feat:`、`fix:`、`docs:`、`refactor:`、`test:`、`perf:`、`build:`、`ci:`、`chore:`、`revert:`），描述**中文优先，兼容英文**（例如 `feat: 新增流式 HTTP 客户端封装`）。

### 分档共识机制

| 档位 | 适用范围 | 共识方式 | 合入要求 |
| --- | --- | --- | --- |
| **L1 常规改动** | Bugfix、单测、文档勘误、已认领任务的独立实现、M0 Spike 实验 | **Do-ocracy**（实干者主导） | CI 全绿即可自合；由 `CODEOWNERS` 自动通知相关人抽查 |
| **L2 方案 / 接口** | 新功能 Spec、公共 API/ABI 改动、M0 选型结论、重要新决策 | **24h Lazy Consensus**（懒人共识） | 先开 RFC Issue 或 Spec-only PR 并将链接贴群；**24h 内无有效 `-1` 即通过** |
| **L3 架构基线** | 改动 `docs/architecture/` 核心设计、推翻已定案约束、变更安全/依赖红线 | **显式共识** | 须获得架构负责人或维护者显式 `+1`；建议同步记录 ADR |

**表态约定**：`+1` 赞成；`0` 不反对、不阻拦；`-1` 否决（**必须附具体原因或替代方案**，否则视为无效）。技术争议超 24h 未收敛时，以最小可运行 PoC / 实测数据为准。

## 4. 文档与 Context 规范

- **语言**：文档正文**中文为主**；**文件名与 ADR 标题统一使用英文**（面向长期国际化开源协作）。
- **目录**：业务文档统一归入 `docs/` 规范子目录（`architecture/`、`specs/`、`guides/`、`knowledge/`、`adr/`、`archive/`），根目录不散放文档。
- **ADR 边界**：能写进类型、测试和代码注释的不写 ADR；代码表达不了的不可逆决策、被否决方案、实测数据与外部限制，按 [AGENTS.md](AGENTS.md) 中的 `docstrata` 规则记录（是否记录由架构师与开发者灵活判断，不机械拆分）。

## 5. AI 协作底线

- 鼓励全员使用 Coding Agent 提效，但 **PR 作者对每一行 diff 负责**：必须理解改动边界，不向仓库倾倒未经消化的代码。
- 中大型改动请先用 Spec-only PR 对齐，避免未经讨论直接提交超大 PR。
- 提交代码 PR 必须附带**真实运行的验证证据**（命令输出或截图），并尽量保持单 PR 聚焦。
