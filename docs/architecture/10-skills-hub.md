# zenpie Skills Hub 架构规范：开放技能标准、`skills.sh` 一键发现与渐进加载

> 状态：草案 v1（2026-12-08）。
> 配套文档：总体架构见 [01-architecture.md](01-architecture.md)，桌面端布局见 [02-layout.md](02-layout.md)，插件 ABI 与加载器见 [03-plugin-abi.md](03-plugin-abi.md)，CI/CD 发版与 OTA 见 [04-cicd-ota.md](04-cicd-ota.md)，插件索引自发现与更新见 [05-plugin-discovery-update.md](05-plugin-discovery-update.md)，端到端测试规范见 [06-e2e-testing.md](06-e2e-testing.md)，WebSearch 反射规范见 [07-websearch.md](07-websearch.md)，多实例对等联邦规范见 [08-multi-instance-federation.md](08-multi-instance-federation.md)，MCP Hub 规范见 [09-mcp-hub.md](09-mcp-hub.md)，本地优先持久化与多层缓存规范见 [11-persistence-and-caching.md](11-persistence-and-caching.md)。
> 适用范围：将官方独占 `skills` 总控插件（`skills-hub`）的技能标准模型、四种来源接入（含 `skills.sh` 一键发现、GitHub 导入、本地纳管与 GUI 手动新建）、安全审查门禁、三层渐进加载（L1/L2/L3）与安全落盘规范从总览文档中独立成篇。

---

## 1. 定位、宿主边界与核心原则

### 1.1 为什么将 `Skills Hub` 独立于 `MCP Hub` 成篇

虽然 `MCP` 和 `Skills` 在桌面端「能力中心」共用同一套 `MasterDetail` 布局与三维分配矩阵（加载什么 · 给哪个 Agent · `static` / `dynamic`），但两者的运行宿主、数据形态与安全威胁截然不同：

| 维度 | `mcp-hub`（[09-mcp-hub.md](09-mcp-hub.md)） | `skills-hub`（本文） |
| --- | --- | --- |
| **运行宿主（D5 硬边界）** | `zenpied` 网关进程（可无头跑远端/Docker） | 桌面端内嵌的 **`zenpie-agent` 本地加载器**（绝不放进远端无头 `zenpied`） |
| **资产形态** | 远程 HTTP 服务、受控 `stdio` 子进程、反射 WebSearch 工具 | 遵循 `SKILL.md` 开放标准的本地目录（指令文档 + `references/` + `scripts/` + `assets/`） |
| **主要生态黄页** | Official MCP Registry (`registry.modelcontextprotocol.io`)、Glama、Smithery、PulseMCP | **`skills.sh`**（`agentskills.io` 生态）、任意 GitHub 技能仓库、本机已有目录 |
| **核心风险面** | SSRF、凭据泄露、任意命令执行、子进程泄漏 | **提示词注入（Prompt Injection）**、隐蔽恶意脚本（`scripts/`）、越界写盘、覆写用户手改文件 |
| **分发到 Agent 的方式** | 经 `/mcp`（或 `zenpied mcp` stdio 桥接）动态服务 | 经独立 `agent.*` 插件产出 `SyncPlan::SyncSkill`，由宿主三平台映射器安全落盘（`symlink` / NTFS Junction / 哈希受管副本）或按 L1/L2/L3 渐进暴露 |

### 1.2 核心原则与非目标（对齐 [PRODUCT.md](../../PRODUCT.md)）

- **独占 `skills` 槽位、本机单写者（D2 / D5）**：同一时刻本机只激活 1 个 `skills` 总控插件，社区可整块替换；所有落盘操作都经由本机 `zenpie-agent` + `Plan-Only` Diff 审批执行，远端无头 `zenpied` 永不触碰用户本地文件。
- **全 GUI 原生掌控（零手调 API / 零强依赖命令行）**：装完 `skills-hub` 后，搜 `skills.sh` 一键安装、粘 GitHub 链接导入、纳管本地目录、手动新建/编辑 `SKILL.md`、分配给 6 家 Agent 与一键更新回滚，**全部在桌面端 GUI 内原生完成**。
- **纯 Rust 原生拉取，零 Node.js / `npx` 强制依赖（D6）**：兼容 `skills.sh` 与 `agentskills.io` 开放规范及 `.agents/skills/`、`skills-lock.json` 目录习惯，但底层全部由宿主纯 Rust `reqwest` + `rustls` + `tar`/`flate2` 只读拉取，**无需用户预装 Node.js，也绝不在后台下载额外运行时**。
- **用户手改优先与干净还原**：任何外部手动修改过的技能文件都会触发 SHA-256 漂移暂停保护，由用户逐项选择保留或覆盖；停用、解绑或卸载后，各 Agent 原生技能目录可一键还原、零残留。
- **绝不静默执行技能脚本**：ZenPie 只负责管理、审查与按授权同步技能文件，**自身永不自动执行技能包内的 `scripts/`**。

---

## 2. 开放 `SKILL.md` 资产模型与 `~/.zenpie/` 目录结构

三平台配置与受管技能真源统一默认收拢在当前用户主目录下的 **`~/.zenpie/`**（macOS / Linux 为 `~/.zenpie/`，Windows 为 `%USERPROFILE%\.zenpie\`，支持 `ZENPIE_HOME` 覆写），直观易找且零跨平台路径分裂。

ZenPie 原生对齐 **`agentskills.io` / `skills.sh` 开放技能规范**，不对标准技能做私有魔改，确保一个技能包写一次即可跨 `opencode`、`claude`、`codex`、`pi`、`dsh`、`zed` 等全部 Agent 复用：

```text
~/.zenpie/data/skills/<skill-id>/            # ZenPie 本机受管技能真源库（唯一编辑与同步源）
├── SKILL.md                                 # 必填：YAML frontmatter (name, description, ...) + 正文指令
├── references/                              # 可选：L3 参考资料与规范文档
├── scripts/                                 # 可选：L3 辅助脚本（导入时高亮审计，ZenPie 不自动执行）
└── assets/                                  # 可选：模板、样式、静态资源

~/.zenpie/data/skills-lock.json              # 来源仓库、pinned commit SHA、内容 SHA-256 与各 Agent 映射记录
~/.zenpie/cache/skills-registries/           # skills.sh / 自定义技能目录 ETag 缓存
```

`SKILL.md` 最小合法结构：

```markdown
---
name: rust-zero-c-audit
description: Audit Cargo dependency trees for unintended C/C++ build scripts or native crates.
license: MIT
---

# Rust Zero-C Dependency Audit
...
```

- **L1（轻索引元数据）**：仅提取 `name`、`description` 与可选触发关键词（通常 `< 60 tokens`/条），用于桌面端检索与 `dynamic` 渐进模式的首屏暴露。
- **L2（正文指令）**：完整 `SKILL.md` 正文，在 `static` 模式下直接落盘，在 `dynamic` 模式下命中该技能后按需加载。
- **L3（附属资源与脚本）**：`references/`、`assets/` 与 `scripts/`，仅在正文显式引用且任务需要时由目标 Agent 按需读取。

---

## 3. 安装后的四种添加方式（自行添加 + `skills.sh` 一键添加）

装完并激活 `skills-hub` 后，用户在桌面端「能力中心 → `Skills`」点击左栏 **`+ 添加技能`**，滑出原生抽屉，提供四种即点即用的添加途径：

### 3.1 方式一：从 `skills.sh` 及社区技能索引搜索一键添加（推荐默认入口）

| 索引源 | 角色与默认状态 | 获取方式（100% 纯 Rust，无需 `npx`） | 说明 |
| --- | --- | --- | --- |
| **`skills.sh` 目录**（`vercel-labs/skills` / `agentskills.io` 生态） | **默认开启主源** | 只读 HTTPS 查询公开搜索/目录接口（带本地 `ETag`/TTL 缓存），解析对应开源 GitHub `owner/repo` 及技能子路径，再经 GitHub Archive / Contents 只读拉取指定 commit 文件 | 支持关键词搜索、热门榜单浏览与来源仓库/审计信号查看；彻底摆脱 Node.js / `npx` 强依赖 |
| **自定义 / 团队 Git 技能索引** | 用户自行订阅 | 静态 `skills-index.json`（或指定团队 GitHub 仓库的 `skills/` 目录） | 团队沉淀内部规范与领域技能，与 `skills.sh` 享有完全一致的一键搜索与版本更新体验 |

**`skills.sh` 一键添加安全闭环：**

1. **搜索与筛选**：在原生抽屉输入关键词搜索 `skills.sh` 与已订阅团队目录，每条结果素净呈现技能名、一句话触发说明、来源 `owner/repo`、是否含可执行 `scripts/` 标记及安全信号（不做彩色营销角标）。
2. **只读拉取至隔离暂存区**：用户点击 **`查看并安装`** 后，宿主在临时隔离目录下载该技能对应 **固定 commit SHA** 的归档（流式限流 `<= 16 MiB`、防路径穿越/符号链接越界、最多 256 个文件），**零代码执行**。
3. **强制安全审计预览弹窗（系统原生模态）**：
   - 展示来源仓库 URL、锁定 commit SHA、文件树完整清单；
   - **静态风险扫描提示**（纯 Rust 本地规则，零外发）：
     - 若包含 `scripts/` 或 `.sh`/`.ps1`/`.bat`/`.py`/`.js` 可执行文件 → **琥珀色高亮逐文件列出**；
     - 检出隐藏零宽字符/双向控制符（防隐形提示词注入）、外链下载执行模式（如 `curl ... | sh`）或敏感路径引用（`~/.ssh`、`~/.aws` 等）→ 逐行高亮警示；
   - 直接内联只读展示 `SKILL.md` 全文，让用户看清到底要交给 Agent 什么指令。
4. **确认入库与锁版本**：点击 **`确认并添加`** 后原子移入 `~/.zenpie/data/skills/<skill-id>/`，将 `source_repo`、`subpath`、`commit_sha` 与目录联合 SHA-256 写入 `~/.zenpie/data/skills-lock.json`；新装技能默认按抽屉中勾选的目标 Agent 生效，**绝不自动放宽既有受限 Agent 白名单**。

### 3.2 方式二：粘贴任意 GitHub / Git 仓库 URL 直接添加

用户看到任何开源技能仓库（即便未上 `skills.sh` 榜单），可直接粘贴以下任意格式：

- `owner/repo`（如 `anthropics/skills`）
- `https://github.com/<owner>/<repo>`
- `https://github.com/<owner>/<repo>/tree/<branch-or-sha>/<subpath>`

若仓库根目录或 `skills/` 下包含多个技能（Monorepo），抽屉自动列出全部包含 `SKILL.md` 的候选子目录供勾选导入，并走与 `skills.sh` 完全一致的静态安全预览与 commit SHA 锁定流程。

### 3.3 方式三：纳管本机已有目录或导入现有生态目录

- **单目录纳管**：通过系统原生文件夹选择器选中本机某个含 `SKILL.md` 的目录，提供清晰二选一：
  - **引用模式（Link）**：保留在用户原路径继续用任意编辑器修改，ZenPie 仅将其纳入三维分配矩阵与跨 Agent 同步；
  - **受管导入（Copy）**：复制一份进入 `~/.zenpie/data/skills/` 由 ZenPie 统一管理与备份。
- **存量生态只读导入（用户显式触发，绝不静默扫描）**：在抽屉点击「从已有目录导入」，可主动选择本机 `.agents/skills/`、`skills-lock.json` 或某个 Agent 目录（如 `~/.claude/skills/`）做只读清单预览，由用户勾选哪些纳管进 `skills-hub`。

### 3.4 方式四：在 GUI 内手动新建与编辑

点击 **`手动新建技能`**，直接在桌面端表单填写：

- 技能 ID（小写 slug，自动校验唯一性）、展示名、触发摘要（写入 YAML frontmatter `description`）；
- `SKILL.md` 正文编辑器（等宽字体 + 即时字数/估算 Token 显示）；
- 可选附加只读参考文件（`references/`）；
- 保存即落盘至 `~/.zenpie/data/skills/<id>/SKILL.md`，立即可勾选分发到各个 Agent 并触发 Diff 预览同步。

---

## 4. 三维分配矩阵、渐进加载与安全落盘

### 4.1 条目配置与三维分配（`zenpie-agent` 本地持久化）

沿用与 `mcp-hub` 一致的 `assignments` 模型（`zenpie_decl::Assignment`），在桌面端内嵌 `zenpie-agent` 中持久化，彻底不经过远端网关：

```json
{
  "skills": [
    {
      "id": "rust-zero-c-audit",
      "name": "Rust Zero-C Audit",
      "description": "Audit Cargo trees for C/C++ build scripts or native crates.",
      "source": {
        "kind": "skills_sh",
        "repository": "https://github.com/example/rust-skills",
        "subpath": "skills/rust-zero-c-audit",
        "commit_sha": "9f2a4c1e...",
        "has_scripts": false
      },
      "content_sha256": "e3b0c442..."
    }
  ],
  "assignments": [
    {
      "id": "rust-zero-c-audit",
      "label": "Rust Zero-C Audit",
      "enabled": true,
      "targets": { "mode": "specific", "agents": ["claude", "codex", "opencode"] },
      "load_mode": "dynamic"
    }
  ]
}
```

### 4.2 放置位置（全局 `.agents` vs 各自 Agent 独立目录）与落盘方式（软链 vs 副本拷贝）

为兼顾「极简一处共享」与「按 Agent 精确发现/隐藏」，桌面端将**放置位置**与**落盘物化方式**全部开放为用户可选项（全局默认 + 按技能/按 Agent 覆写）：

1. **放置位置（Placement Scope）二选一**：

| 放置策略 | 落盘目标路径 | 适用场景与可见性控制 |
| --- | --- | --- |
| **全局共享目录（`global_agents`）** | `~/.agents/skills/<skill-id>/`（项目级 `./.agents/skills/<skill-id>/`） | 适合支持 `.agents/skills/` 开放约定的 Agent（如 Codex、OpenCode、Pi 等），一处落盘即可被全部支持的 Agent 共同发现，目录最干净 |
| **各自 Agent 独立目录（`per_agent`，精细隔离推荐）** | 各家原生技能目录（如 `~/.claude/skills/`、`~/.codex/skills/`、`~/.config/opencode/skills/`、`~/.pi/agent/skills/` 等，由对应 `agent.*` 插件声明白名单路径） | **支持针对单个 Agent 精准控制「发现或隐藏」**：只把勾选分配给该 Agent 的技能落盘到它的目录；未勾选的 Agent 目录下物理上不存在该技能，彻底隔离 |

> **全局共享与单 Agent 隐藏的冲突保护**：若某技能同时被配置为“对某个支持 `.agents` 的 Agent 隐藏”，桌面端会自动提示并建议将该技能切为 **各自 Agent 独立目录（`per_agent`）** 模式，防止因放入全局 `~/.agents/skills/` 而被隐藏目标绕过发现。

2. **落盘物化方式（Materialization Mode）二选一**：

| 方式 | 跨平台实现 | 特点与适用场景 |
| --- | --- | --- |
| **软链接 / 目录联接（`link`，默认）** | macOS / Linux 用 `symlink`；Windows 用免管理员提权的 **NTFS Junction**，指向 `~/.zenpie/data/skills/<skill-id>/` | 零冗余磁盘占用，编辑真源即时同步；跨磁盘卷或权限受限时自动回退为受管副本并在界面标注 |
| **直接 Copy 受管副本（`copy`）** | 完整拷贝技能目录并在 `skills-lock.json` 登记文件级 SHA-256 | 完全不依赖符号链接支持（适配容器挂载、特殊文件系统、防误改原件），同样享有手改漂移保护与解绑一键清理 |

### 4.3 `static` 直出 vs `dynamic` 渐进式披露（含统一 `zenpie` 单入口）

| 模式 | 同步与运行时行为 | 上下文 Token 开销 | 适用场景 |
| --- | --- | --- | --- |
| **`static`（静态直出）** | 通过各目标 `agent.*` 插件生成 `SyncPlan::SyncSkill`，按 §4.2 所选放置位置（全局 `~/.agents/skills/` 或各自 Agent 独立目录）与物化方式（`link` 或 `copy`）直接落盘，由 Agent 原生加载 | 随启用技能数增长（每个 Agent 直接发现并加载） | 高频核心工作流、少量必用团队规范、无需依赖 MCP 入口的纯文件同步 |
| **`dynamic`（渐进式披露 · L1/L2/L3，推荐）** | 支持两条协同通道：<br>1. **统一 `zenpie` 单入口聚合披露（类 Magpie 模式，见 [09-mcp-hub.md §4.3](09-mcp-hub.md)）**：Agent 仅需可见 **1 个 `zenpie` 入口**，入口描述动态列出本机已安装且授权给当前 Agent 的全部 **Skills + MCP（含 `web_search`/`fetch`）** 一句话轻目录（**L1**）；命中后再通过 `zenpie_load_skill` 按需展开 **L2 `SKILL.md` 正文**与 **L3 `references/`/`scripts/` 清单**；<br>2. **原生轻索引落盘**：对自带渐进技能加载器的 Agent，亦可在受管索引块中只写入 L1 摘要，按需读取 `~/.zenpie/data/skills/<id>/` | 极低（首屏数十个 Skills + MCP 仅占数百 Tokens） | 安装了数十个领域技能、希望统一管理按 Agent 可见/隐藏且保持上下文极简的开发者 |

### 4.4 与 6 家 Agent 的协同、漂移保护与无残留还原

1. **`Plan-Only` 审批落盘**：修改 Skills 分配后，在「Agent 接入」抽屉（或点击 `skills-hub` 顶栏提示条直达）生成结构化 `SyncPlan`，展示涉及的每一个新增/更新/移除技能路径与逐行 Diff，并自动创建还原快照。
2. **用户手改优先（零暴力覆盖）**：`zenpie-agent` 比对落盘副本的 SHA-256 与 `skills-lock.json` 记录——一旦发现用户在 Agent 原生目录里手动改过某个技能文件，立即暂停该条目同步并亮出琥珀色漂移提示，由用户逐条选择「保留手改（反向吸收入库或脱离托管）」还是「以真源库覆盖」，绝不提供一键全部覆盖。
3. **来源更新与 Diff 升级**：对于来自 `skills.sh` 或 GitHub 仓库的技能，用户点击「检查技能更新」时，宿主比对远端最新 commit SHA 与本地 `skills-lock.json`；发现变更后拉取至暂存区，**强制展示 `SKILL.md` 与 `scripts/` 的完整行级 Diff 和静态风险复查**，经确认后原子更新并保留上一版本快照一键回退。
4. **干净解绑与零残留**：停用某条 Skill、将其从某 Agent 取消勾选、或卸载 `skills-hub` 时，仅移除 ZenPie 自己创建并登记在锁文件中的映射/受管副本，绝不误删用户自己在 Agent 目录下手写的同名技能，一键还原至接入前状态。

---

## 5. 桌面端 GUI 交互规范（对齐 [02-layout.md §3 / §4.1](02-layout.md)）

严格沿用 `02-layout.md` 的 **模板 A（`MasterDetail`）**，保持与 `MCP` 页 100% 一致的肌肉记忆：

```text
┌───────────────────────────┬────────────────────────────────────────────────────────────┐
│ Skills          [+ 添加]  │ Rust Zero-C Audit                                 [启用 ●] │
│ [ 搜索技能名或摘要…    ]  │ skills.sh · github.com/example/rust-skills @ 9f2a4c1       │
│ [ 全部 | 静态 | 动态 ]    ├────────────────────────────────────────────────────────────┤
│ ───────────────────────── │ 内容与文件  |  分发与加载  |  来源与更新  |  安全审计      │
│ ▌ Rust Zero-C Audit   ●   ├────────────────────────────────────────────────────────────┤
│   3 个 Agent · 动态渐进   │                                                            │
│                           │  分发给哪些 Agent                                          │
│   PR Review Checklist ●   │  [ 全局默认 | 指定 Agent ]                                 │
│   2 个 Agent · 静态常驻   │  [✓] opencode   [✓] claude   [✓] codex                     │
│                           │  [ ] pi         [ ] dsh      [ ] zed                       │
│   Local SQL Helper    ○   │  ────────────────────────────────────────────────────────  │
│   已停用 · 本地目录       │  加载模式                                                  │
│                           │  [ 静态常驻 Static | 动态渐进 Dynamic ]                    │
│                           │  L1 轻索引预览（约 38 tokens）：                           │
│                           │  name: rust-zero-c-audit                                   │
│                           │  desc: Audit Cargo trees for C/C++ build scripts...        │
│                           │  附属文件：references/ (1) · scripts/ (0 · 无可执行脚本)   │
│                           │                                      [ 取消 ] [ 保存变更 ] │
└───────────────────────────┴────────────────────────────────────────────────────────────┘
```

- **点击左栏 `[+ 添加]`**：滑出 `520px` 原生抽屉，顶部分段切换 **`skills.sh 搜索` | `GitHub URL` | `本地 / 手动新建`**，空状态直接把这 3 个入口摆在主画布，绝不要求命令行或管理 API。
- **远端无头节点作用域提示**：当顶栏切入某个远端无头 `zenpied` 节点时，本页清晰说明「Skills 仅在桌面端本机 `zenpie-agent` 运行与安全落盘」，提供一键返回「本机 / 联邦视图」按钮（坚守 D5 边界）。

---

## 6. 本地控制器与 CLI 对等接口

因为 `skills-hub` 运行在桌面端内嵌 `zenpie-agent`（不进远端 `zenpied`），桌面端直接通过本机异步命令通道调用 `zenpie-agent` 执行所有操作；同时保留面向终端爱好者的本机 CLI 能力：

```text
zenpie skills list [--json]
zenpie skills search <query> [--source skills-sh|<custom>]
zenpie skills add <owner/repo[/subpath]> | --from-skills-sh <slug> [--review]
zenpie skills adopt <local-dir> [--mode link|copy]
zenpie skills check-updates | update [<skill-id>] [--review]
zenpie skills rollback <skill-id> | remove <skill-id>
```

> 所有涉及外部网络下载的操作均走宿主纯 Rust `reqwest` + `rustls`，支持系统代理与企业 CA，且在无 `--review` 交互确认前绝不把下载内容写入 `~/.zenpie/data/skills/` 或任何 Agent 目录。

---

## 7. 安全边界与失败行为

- **防提示词注入与隐藏字符审计**：`SKILL.md` 导入与更新前强制执行静态检查，识别零宽/双向控制字符、可疑远程脚本管道指令与敏感目录访问，在原生确认弹窗中显性标出，绝不静默放行。
- **归档安全解压**：纯 Rust `tar` + `flate2` 解压，严格拦截 `..` 路径穿越、绝对路径、盘符前缀、越界软链及超大归档（文件数 `<= 256`、实际写入字节 `<= 16 MiB`）。
- **绝不静默执行与零特权**：ZenPie 自身不执行技能 `scripts/`；纯声明式技能或社区 `skills` 替代插件无法绕过宿主 `Plan-Only` 路径白名单直接写盘。
- **三平台映射降级确定性**：Windows 优先免提权 NTFS Junction，跨卷或权限受限时自动降级为带 SHA-256 记录的受管副本并在界面清晰标注；macOS/Linux 同卷使用 `symlink`，跨卷或需转换时走受管副本。
- **离线可用性与缓存优先**：遵循 [11-persistence-and-caching.md §4–§5](11-persistence-and-caching.md) 的本地优先 + SWR 策略，打开 `Skills` 页第一时间渲染本地已装技能与缓存目录；无外网时，本地已装技能管理、手动新建、本机目录纳管、Agent 分配同步与快照回滚 100% 离线可用，索引搜索优雅回退到本地缓存并注明上次同步时间。

---

## 8. E2E 验收锚点

纳入 [06-e2e-testing.md](06-e2e-testing.md) 体系（全链路基于本地 Hermetic Fake `skills.sh` 索引与本地压缩包夹具，零外网依赖）：

| 锚点 | 所属层 | 验收重点 |
| --- | --- | --- |
| `E2E-SKILLSHUB-001` | Layer C (`desktop` / `zenpie-agent`) | 纯 Rust 对接本地 Fake `skills.sh` 索引完成关键词搜索、归档拉取、静态风险审计弹窗与一键安装（全程零 Node.js/`npx` 依赖） |
| `E2E-SKILLSHUB-002` | Layer C (`desktop` / `zenpie-agent`) | 粘贴多技能 Monorepo GitHub 夹具 URL，勾选子技能导入并记录 commit SHA 至 `skills-lock.json` |
| `E2E-SKILLSHUB-003` | Layer C (`desktop` / `zenpie-agent`) | 含 `scripts/`、隐藏零宽字符或路径穿越的恶意技能包被准确高亮拦截或拒绝解压，未确认前磁盘零改动 |
| `E2E-SKILLSHUB-004` | Layer C (`desktop` / `zenpie-agent`) | 全局 `~/.agents/skills/` 与各自 Agent 独立目录（精准可见/隐藏）、`link`/`copy` 物化切换，以及 `dynamic` 统一 `zenpie` 单入口 L1→L2→L3 渐进披露与按 Agent 裁剪全通 |
| `E2E-SKILLSHUB-005` | Layer C (`desktop` / `zenpie-agent`) | 外部手动修改目标 Agent 技能文件触发漂移保护暂停覆盖；解绑/卸载后一键还原零残留且不误删用户手写同名技能 |
| `E2E-SKILLSHUB-006` | Layer C (`desktop`) | 桌面端「能力中心 → `Skills`」全 GUI 完成手动新建、本地目录纳管、`skills.sh` 搜索添加与 Diff 更新回滚 |
