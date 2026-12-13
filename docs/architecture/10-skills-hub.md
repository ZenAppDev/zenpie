# ZenPie 技能库（`skills-hub`）架构规范

> 定位：记录核心组件 `skills` 槽位（官方插件 `core/skills-hub`）与桌面端内嵌 `zenpie-agent` 薄宿主安全原语（只读 `$ZENPIE_SKILLS/**`、固定 40 位 commit SHA 直连审阅、`skills-lock.json` 与 `SyncExecutor`）的职责边界及本地编辑扩展契约（[ADR-0023](../adr/0023-Pluginize-gateway-routing-and-protocol-codecs-wi.md)、[ADR-0024](../adr/0024-Pluginize-gateway-catalog-telemetry-mcp-and-sync-planning.md)）。
> 配套文档：[PRODUCT.md](../../PRODUCT.md)、[01-architecture.md](01-architecture.md)、[02-layout.md](02-layout.md)、[03-plugin-abi.md](03-plugin-abi.md)、[09-mcp-hub.md](09-mcp-hub.md)、[11-persistence-and-caching.md](11-persistence-and-caching.md)。

---

## 1. 宿主安全边界与已落地实现

- **纯插件 `skills-hub` + `zenpie-agent` 固定提交安全审阅**：`core/skills-hub` 负责按 AI 工具过滤的轻索引、静态文件聚合、按需渐进披露，以及精选推荐元数据（`catalogs/skills-curated.json`、`skills-curated-meta`、`skills-capabilities` 主题表）、`skills.sh` 搜索与 GitHub 仓库目录树发现。宿主与桌面端不再硬编码精选技能目录或主题规则，也不硬编码 `"skills-hub"` 插件 ID，统一动态解析活跃或已配置的 `Slot::Skills` 插件。`skills-hub` 不申请 `raw.githubusercontent.com` 权限：发现元数据交回宿主后，由 [`crates/zenpie-agent/src/skills_discovery.rs`](../../crates/zenpie-agent/src/skills_discovery.rs) 按固定 40 位 commit SHA 下载原始文件，完成 frontmatter 解析与静态风险扫描，经用户确认后写入 `~/.zenpie/data/skills/` 与 `skills-lock.json`，再经只读虚拟根 `$ZENPIE_SKILLS/**` 暴露给插件。无头/Docker `zenpie serve` 不运行 `skills` 槽位，不触碰本地文件。
- **POSIX 相对路径与远端/本地物理隔离**：技能路径统一归一化为 POSIX 相对路径（拒绝绝对路径、反斜杠与 `..` 穿越）并惰性按需读取；远端锁定技能（`origin: "remote"`，目录 `<id>`，登记于 `skills-lock.json`）与本机自建技能（`origin: "local"`，目录 `local/<id>`）物理隔离，远端安装不得覆盖本机技能；`~/.zenpie/data/agent-settings.json` 仅保存分配元数据与相对路径，绝不内联保存技能正文。
- **页内发现黄页与多技能仓库聚合（对齐 [02-layout.md](02-layout.md)）**：桌面端 `技能库` 页顶栏提供 **`已添加与分配 | 发现黄页`** 切换：
  - `已添加与分配` 采用全宽二维矩阵按已装 AI 编程工具勾选启用状态与「常驻 / 按需」模式，内置「本机全局技能」扫描（聚合多工具目录、清理失效符号链接与无效本机空目录、一键挪入共管或仅复制，见 [`crates/zenpie-agent/src/skills_external.rs`](../../crates/zenpie-agent/src/skills_external.rs)），点击行在右侧详情面板预览渲染后的 `SKILL.md` 与锁定的 commit SHA。
  - `发现黄页`（[`crates/zenpie-desktop/src/ui/matrix/skills_directory.rs`](../../crates/zenpie-desktop/src/ui/matrix/skills_directory.rs)）合并本地精选目录浏览、关键词检索与 `owner/repo` / GitHub 仓库地址直查，同一仓库下的多技能折叠为单张仓库卡片（`选择技能 (N)…`），批量勾选并审阅安全扫描结果后入库；可管理的远程服务器技能同步通过 `/api/v1/skills*` 直管。
- **零自动执行与手改优先**：ZenPie 永不自动运行技能包内的 `scripts/`；同步落盘检测到外部手改导致 SHA-256 漂移时立即暂停交由用户决定保留或覆盖；解绑或卸载仅清理由锁文件登记的受管项，不误删用户手写同名技能。

| 已落地能力 | 源码与测试真源 |
| --- | --- |
| `LocalHost` 插件生命周期、可热替换 HTTP 传输与 `ui-decl` 动作委派 | [`crates/zenpie-agent/src/host.rs`](../../crates/zenpie-agent/src/host.rs) |
| 40 位 commit SHA 固定原始文件直连拉取、纯 Rust frontmatter 解析与静态安全扫描 | [`crates/zenpie-agent/src/skills_discovery.rs`](../../crates/zenpie-agent/src/skills_discovery.rs) |
| `~/.zenpie/data/skills/` 远端/本地分目录存储与 `skills-lock.json` 原子锁 | [`crates/zenpie-agent/src/skills_library.rs`](../../crates/zenpie-agent/src/skills_library.rs) |
| `SyncSkill` 落盘、`.zenpie-managed.json` 漂移检测与快照一键回滚 | [`crates/zenpie-agent/src/sync.rs`](../../crates/zenpie-agent/src/sync.rs)、[`crates/zenpie-agent/tests/sync_executor.rs`](../../crates/zenpie-agent/tests/sync_executor.rs) |
| 桌面端 `技能库` 二维矩阵、发现黄页与端到端同步测试 | [`crates/zenpie-desktop/src/ui/matrix.rs`](../../crates/zenpie-desktop/src/ui/matrix.rs)、[`tests/e2e/tests/inproc_agent.rs`](../../tests/e2e/tests/inproc_agent.rs)、[`tests/e2e/tests/desktop_agent_sync.rs`](../../tests/e2e/tests/desktop_agent_sync.rs) |

---

## 2. 待落地扩展契约：自定义目录纳管、链接物化与单技能更新

1. **自定义目录选择与可视化新建**：在已落地的多工具全局技能自动扫描与一键挪入共管（`skills_external.rs`）之外，后续支持通过系统文件夹选择器纳管任意自定义 `SKILL.md` 目录（`link` / `copy`），以及在表单中直接新建/编辑 `local/<id>` 技能。
2. **放置范围冲突保护与跨平台链接**：
   - `global_agents`（落盘至 `~/.agents/skills/<id>/`）与 `per_agent`（落盘至单个 AI 工具专属目录）：当某个支持 `.agents/skills/` 的工具将该技能设为关闭时，界面自动提示切换为 `per_agent` 防止绕过隐藏。
   - `link` 模式在 macOS/Linux 使用同卷 `symlink`、在 Windows 优先使用免管理员提权的 **NTFS Junction**（失败时自动降级为带 SHA-256 登记的 `copy` 受管副本）。
3. **单技能更新 Diff 与本机 CLI**：比对远端最新 commit SHA 与 `skills-lock.json`，展示 `SKILL.md` / `scripts/` 行级 Diff 与安全复查后原子更新并保留上一版回滚快照；后续配套提供 `zenpie skills` 本机子命令（未经 `--review` 确认不写盘）。

---

## 3. 待补齐端到端验收锚点

纳入 [06-e2e-testing.md](06-e2e-testing.md) 无外网本地 Fake 验收体系：

- **`E2E-SKILLSHUB-001..003`**：Fake `skills.sh` 检索与安全审阅入库、多技能单仓勾选导入写入 `skills-lock.json`、含危险脚本或路径穿越的恶意包拦截且确认前磁盘零改动。
- **`E2E-SKILLSHUB-004..006`**：`global_agents` / `per_agent` 冲突保护与 `link`（含 Junction 降级）/`copy` 切换、手改漂移暂停与卸载零误删、桌面端新建/纳管/更新回滚闭环。
