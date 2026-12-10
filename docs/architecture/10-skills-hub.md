# zenpie Skills Hub 架构规范

> 定位：记录本机 `skills` 独立独占插件（`core/skills-hub`）与 `zenpie-agent` 薄宿主原语（只读 `$ZENPIE_SKILLS/**`、固定提交直连审阅、`skills-lock.json` 与 `SyncExecutor`）的职责边界及**待落地设计契约**（见 [ADR-0019](../adr/0019-Remove-built-in-hubs-and-yellow-pages-fetchers-w.md)）。
> 配套文档：[PRODUCT.md](../../PRODUCT.md)、[01-architecture.md](01-architecture.md)、[02-layout.md](02-layout.md)、[03-plugin-abi.md](03-plugin-abi.md)、[discovery.rs](../../crates/zenpie-host/src/discovery.rs)、[06-e2e-testing.md](06-e2e-testing.md)、[09-mcp-hub.md](09-mcp-hub.md)、[11-persistence-and-caching.md](11-persistence-and-caching.md)。

## 1. 宿主边界与已落地实现

- **纯插件 `skills-hub` + `zenpie-agent` 薄宿主原语（D2 / D5 / [ADR-0019](../adr/0019-Remove-built-in-hubs-and-yellow-pages-fetchers-w.md)）**：`core/skills-hub`（v1.2.0）维护在 `ZenAppDev/zenpie-plugins` 中，负责按 Agent 过滤的 L1 轻索引、静态文件聚合、L2/L3 按需渐进披露，以及经 `ui-decl::invoke-action`（`skills-capabilities`/`skills-search`/`skills-discover`）执行 `skills.sh` 搜索与 GitHub 提交/目录树发现，并在插件隔离存储（`data/plugins/<id>/data/`）维护 SWR/ETag/LRU 缓存。宿主彻底移除内置 Skills Hub 回退与 `CatalogCache`：`zenpie-agent` 为插件接线可热重载的 `ReqwestTransport` 并注入 `now_unix_secs`，同时保留不可下放给 Wasm 的安全与落盘原语——刻意不向插件放行 `raw.githubusercontent.com`，由 `crates/zenpie-agent/src/skills_discovery.rs` 直接按已校验的 40 位 commit SHA 拉取有界原始文件并执行静态风险扫描与 YAML frontmatter 校验，再经 `<data>/skills/` 受管库、`skills-lock.json` 完整性校验、`SyncExecutor`（Plan-Only 落盘/回滚）与只读虚拟根 `$ZENPIE_SKILLS/**`（[`crates/zenpie-host/src/wasm/services.rs`](../../crates/zenpie-host/src/wasm/services.rs) 禁止写入）落盘。`LocalSettings::settings()` 仅向外部 Wasm 插件传递轻量元数据，消除 16 MiB ABI 上限；未激活 `Slot::Skills` 时返回显式拒绝错误；远端无头 `zenpied` 永不触碰本地文件。
- **POSIX 相对路径、远端/本地隔离与防膨胀存储**：技能路径统一由 `normalize_skill_rel_path` 归一化为 POSIX 相对路径（拒绝绝对路径、反斜杠与 `..` 穿越）并按需惰性读取磁盘正文；远端锁入技能（`origin: "remote"`，`path: "<id>"`，登记于 `~/.zenpie/data/skills-lock.json`）与用户私有本地技能（`origin: "local"`，`path: "local/<id>"`）物理隔离，远端安装不得覆盖本地技能。`~/.zenpie/data/agent-settings.json` 严禁内联写入 `skills[].files` 正文，启动与保存时自动压缩迁移旧膨胀数据（将本地内联文件外置至 `data/skills/local/<id>/` 并剥离远端正文）。
- **纯 Rust、零 Node.js 依赖（D6）**：兼容 `agentskills.io` / `skills.sh` 开放结构，真源库位于 `~/.zenpie/data/skills/`（支持 `ZENPIE_HOME` 覆写），不下载外部运行时。
- **零静默执行与用户手改优先**：ZenPie 永不自动执行技能 `scripts/`；外部手改受管文件触发 SHA-256 漂移暂停；停用、解绑或卸载仅清理锁文件登记项，不误删用户手写同名技能。

| 已落地能力 | 源码与测试真源 |
| --- | --- |
| `LocalHost` 插件生命周期、可热重载 `ReqwestTransport`、`ui-decl` 委派与旧 `agent-settings.json` 自动压缩迁移 | [host.rs](../../crates/zenpie-agent/src/host.rs)、[skills_library.rs](../../crates/zenpie-agent/src/skills_library.rs) |
| 插件发现结果校验、40 位 commit SHA 固定原始文件有界直连下载、frontmatter 与静态风险扫描 | [skills_discovery.rs](../../crates/zenpie-agent/src/skills_discovery.rs) |
| `~/.zenpie/data/skills/`（远端 `<id>/` 与本地 `local/<id>/`）、POSIX 相对路径与 `skills-lock.json` 原子入库 | [skills_library.rs](../../crates/zenpie-agent/src/skills_library.rs) |
| 拷贝模式 `SyncSkill`、`.zenpie-managed.json` 漂移检测与快照回滚 | [sync.rs](../../crates/zenpie-agent/src/sync.rs)、[sync_executor.rs](../../crates/zenpie-agent/tests/sync_executor.rs) |
| 桌面端 `Skills` 列表、2-Tab 抽屉与端到端同步测试 | [hub_drawer.rs](../../crates/zenpie-desktop/src/ui/hub_drawer.rs)、[inproc_agent.rs](../../tests/e2e/tests/inproc_agent.rs)、[desktop_agent_sync.rs](../../tests/e2e/tests/desktop_agent_sync.rs) |

---

## 2. 待落地契约一：本机目录纳管与 GUI 手动编辑

当前桌面端抽屉仅支持 `skills.sh` 搜索与 GitHub URL 导入，尚未落地以下两条本地入口：

1. **单目录纳管**：通过原生文件夹选择器导入含 `SKILL.md` 的本机目录，支持二选一：
   - **引用模式（`link`）**：保留原路径继续用任意编辑器修改，仅纳入分配矩阵与跨 Agent 同步；
   - **受管导入（`copy`）**：复制入 `~/.zenpie/data/skills/<skill-id>/` 统一托管与备份。
2. **存量生态只读导入**：仅在用户显式点击「从已有目录导入」时读取指定的 `.agents/skills/`、`skills-lock.json` 或某个 Agent 目录（如 `~/.claude/skills/`）做只读清单预览并勾选纳管，绝不后台静默扫描。
3. **GUI 手动新建与编辑**：在原生表单填写小写 slug ID（校验唯一性）、展示名、触发摘要（写入 frontmatter `description`）、等宽 `SKILL.md` 正文（带实时字数与估算 Token）及可选 `references/` 附件；保存即写入真源库并可立即分发同步。

---

## 3. 待落地契约二：放置冲突保护、链接物化与 `dynamic` 披露

### 3.1 放置位置（Placement Scope）与冲突保护

支持全局默认与按技能 / 按 Agent 覆写：

| 策略 | 落盘目标 | 可见性边界 |
| --- | --- | --- |
| `global_agents` | `~/.agents/skills/<skill-id>/`（项目级 `./.agents/skills/<skill-id>/`） | 支持 `.agents/skills/` 约定的 Agent（Codex、OpenCode、Pi 等）一处共享发现 |
| `per_agent` | 各 `agent.*` 插件声明的白名单技能目录 | 按 Agent 精确可见或隐藏；未勾选 Agent 目录下物理上不存在该技能 |

**冲突保护**：若某技能对任意支持 `.agents/skills/` 的 Agent 设为隐藏，桌面端必须提示冲突并建议切为 `per_agent`，防止落盘至全局目录后被隐藏目标绕过发现。

### 3.2 物化方式（Materialization Mode）

- **`link`（默认）**：macOS / Linux 同卷使用 `symlink`，Windows 优先使用免管理员提权的 **NTFS Junction**，指向 `~/.zenpie/data/skills/<skill-id>/`；跨卷或权限受限时确定性降级为带 SHA-256 记录的受管副本并在界面标注。
- **`copy`**：完整拷贝并在 `skills-lock.json` 登记文件级 SHA-256（基础路径见 [sync.rs](../../crates/zenpie-agent/src/sync.rs)）。

### 3.3 `dynamic` 模式的 L1 / L2 / L3 渐进披露

- **三层拆分**：L1 为轻索引元数据（`name`、`description` 与可选触发关键词，单条通常低于 60 tokens）；L2 为完整 `SKILL.md` 正文；L3 为 `references/`、`assets/` 与 `scripts/`，仅在正文显式引用且任务需要时由 Agent 按需读取。
- **双通道协同**：
  1. **统一 `zenpie` 单入口**：本机 `zenpie-agent` 经受控本机 IPC 向本机 `zenpied` 暴露只读 Skills 索引（见 [09-mcp-hub.md §3](09-mcp-hub.md)），Agent 看到授权给自己的 L1 摘要后调用 `zenpie_load_skill` 按需展开 L2 正文与 L3 资源清单。
  2. **原生轻索引落盘**：对自带渐进加载器的 Agent，支持在受管索引块中仅写 L1 摘要并指向真源目录。

---

## 4. 待落地契约三：单技能更新 Diff、自定义索引与本机 CLI

- **单技能更新与回滚**：比对远端最新 commit SHA 与本地 `skills-lock.json`；发现变更后拉取至隔离暂存区，强制展示 `SKILL.md` 与 `scripts/` 行级 Diff 及静态风险复查，确认后原子替换并保留上一版本快照支持一键回滚。
- **手改漂移二选一**：除「以真源库覆盖」外，支持「保留手改（反向吸收入库或脱离托管）」，不提供一键全部覆盖。
- **自定义索引**：支持由 `core/skills-hub` 订阅静态 `skills-index.json` 或团队 GitHub 仓库 `skills/` 目录，使用 `ETag`/TTL 缓存在插件隔离存储 `data/plugins/<id>/data/` 中，离线时回退本地缓存并注明同步时间。
- **本机 `zenpie skills` CLI**（走纯 Rust `reqwest` + `rustls`，未经 `--review` 确认不写盘）：
  - `zenpie skills list [--json]`
  - `zenpie skills search <query> [--source skills-sh|<custom>]`
  - `zenpie skills add <owner/repo[/subpath]> | --from-skills-sh <slug> [--review]`
  - `zenpie skills adopt <local-dir> [--mode link|copy]`
  - `zenpie skills check-updates | update [<skill-id>] [--review]`
  - `zenpie skills rollback <skill-id> | remove <skill-id>`

---

## 5. 待补齐 E2E 验收锚点

纳入 [06-e2e-testing.md](06-e2e-testing.md)（基于本地 Hermetic Fake 索引与压缩包夹具，零外网与零 Node.js）：

| 锚点 | 层级 | 待补齐重点 |
| --- | --- | --- |
| `E2E-SKILLSHUB-001` | Layer C | 纯 Rust 对接 Fake `skills.sh` 索引完成检索、拉取、审计弹窗与安装 |
| `E2E-SKILLSHUB-002` | Layer C | 多技能 Monorepo URL 勾选导入并记录 commit SHA 至 `skills-lock.json` |
| `E2E-SKILLSHUB-003` | Layer C | 含 `scripts/`、隐藏零宽字符或路径穿越的恶意包被拦截，确认前磁盘零改动 |
| `E2E-SKILLSHUB-004` | Layer C | `global_agents` / `per_agent` 冲突保护、`link`（含 Junction 降级）/`copy` 切换与 `dynamic` L1→L2→L3 披露 |
| `E2E-SKILLSHUB-005` | Layer C | 手改触发漂移暂停（保留或覆盖）；解绑/卸载零残留且不误删手写同名技能 |
| `E2E-SKILLSHUB-006` | Layer C | 桌面端全 GUI 完成手动新建、本地纳管、`skills.sh` 添加与单技能 Diff 更新回滚 |
