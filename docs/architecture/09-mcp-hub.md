# ZenPie MCP 服务中枢（`mcp-hub`）架构规范

> 定位：记录核心组件 `mcp` 槽位（官方插件 `core/mcp-hub`）与 `zenpie serve` 薄宿主安全原语的职责边界、4 源发现黄页与待落地的本机 `stdio` 子进程池契约（[ADR-0019](../adr/0019-Remove-built-in-hubs-and-yellow-pages-fetchers-w.md)）。
> 配套文档：[PRODUCT.md](../../PRODUCT.md)、[01-architecture.md](01-architecture.md)、[02-layout.md](02-layout.md)、[03-plugin-abi.md](03-plugin-abi.md)、[07-websearch.md](07-websearch.md)、[08-multi-instance-federation.md](08-multi-instance-federation.md)、[10-skills-hub.md](10-skills-hub.md)。

---

## 1. 职责边界与已落地实现

- **纯插件 `mcp-hub` + `zenpie` 薄宿主原语**：远程 Streamable HTTP MCP 代理、联网搜索与网页抓取（`web_search` / `fetch`）、远程服务器工具汇聚以及全部 4 个发现黄页源（官方精选 `catalogs/mcp-curated.json`、Official MCP Registry、Glama、Smithery）均由独立插件仓 `ZenAppDev/zenpie-plugins` 中的 `core/mcp-hub` 承载，宿主不保留内置运行时回退。`zenpie-gateway` 仅提供 `/mcp` 入口、按 AI 工具白名单隔离、多密钥加密池、`mcp_registry.rs` 的安全二次复核（`HttpPolicy` + 安全头 + `sha256` 防篡改 `confirm` 提交）以及有界推理模拟搜索循环；未安装或未启用 `Slot::Mcp` 时，`/mcp` 明确拒绝并由桌面端引导一键前往插件市场安装。
- **只读目录与零静默执行**：发现黄页只拉取服务元数据，不自动下载 Node.js、Python、`uv` 或 Docker，也不在未经用户确认前连接或写入任何服务配置。
- **页内发现黄页与二维分配矩阵（对齐 [02-layout.md](02-layout.md)）**：桌面端 `MCP 服务` 页顶栏提供 **`已添加与分配 | 发现黄页`** 切换及 **`+ 手动添加 / 粘贴导入`**（自动识别粘贴的 `mcpServers` JSON 或 `https://.../mcp` 地址并将密钥移入掩码输入框）：
  - `已添加与分配` 以全宽二维矩阵按已装 AI 编程工具勾选启用状态与「常驻 / 按需」加载模式，点击行在右侧 `480px` 面板编辑鉴权密钥轮换与搜索源优先级。
  - `发现黄页` 支持按 4 类来源与分类标签浏览，免密钥服务支持 **`一键添加`**，需密钥服务弹出引导面板填写密钥并直接选择启用到哪些 AI 工具。

| 已落地能力 | 源码真源 |
| --- | --- |
| `/mcp` 端点、`zenpie_find_tools` / `zenpie_call_tool`、远程服务器 MCP 转发与模拟搜索循环 | [`crates/zenpie-gateway/src/gateway/inference.rs`](../../crates/zenpie-gateway/src/gateway/inference.rs) |
| Streamable HTTP 服务增删改查、多密钥加密与连通性测试委派 | [`crates/zenpie-gateway/src/gateway/mcp_servers.rs`](../../crates/zenpie-gateway/src/gateway/mcp_servers.rs) |
| 4 源发现黄页插件委派、`HttpPolicy` 二次复核与 `sha256` 确认提交 | [`crates/zenpie-gateway/src/gateway/mcp_registry.rs`](../../crates/zenpie-gateway/src/gateway/mcp_registry.rs)、[`crates/zenpie-api/src/lib.rs`](../../crates/zenpie-api/src/lib.rs) |
| 桌面端二维分配矩阵、页内发现黄页与粘贴导入控制器 | [`crates/zenpie-desktop/src/hub.rs`](../../crates/zenpie-desktop/src/hub.rs)、[`crates/zenpie-desktop/src/matrix.rs`](../../crates/zenpie-desktop/src/matrix.rs)、[`crates/zenpie-desktop/src/ui/matrix.rs`](../../crates/zenpie-desktop/src/ui/matrix.rs) |

---

## 2. 待落地契约：本机 `stdio` MCP 子进程池与统一单入口披露

### 2.1 本机 `stdio` MCP 子进程池安全约束

当前宿主仅启用远程 HTTP MCP 与 `zenpie mcp` 客户端桥接；后续启用本机 `stdio` 上游子进程池时必须满足：

1. **禁止 Shell 拼接**：只接受结构化 `(program, args[])` 直接执行，严禁经 `sh -c` 或 `cmd /c` 启动；添加前只读预检 `PATH` 中是否存在 `npx` / `uvx` 等运行时，缺失时清晰提示而不自动后台下载。
2. **加密环境变量与显式确认**：敏感环境变量以 `enc:v1:` 存储并在日志脱敏；添加确认面板醒目列出完整程序路径、参数与环境变量白名单。
3. **懒启动、闲置回收与零僵尸进程**：`dynamic` 模式下首次调用才拉起子进程，超过 `idle_reclaim_secs` 自动回收；Windows 绑定 `KILL_ON_JOB_CLOSE` Job Object（附 `CREATE_NO_WINDOW`），macOS/Linux 使用独立进程组（Linux 附 `PR_SET_PDEATHSIG`），退出后零残留进程。
4. **远程无头默认关闭**：无头/Docker `zenpie serve` 默认关闭 `--allow-stdio-mcp`，拒绝在远程容器内启动任意本地命令。

### 2.2 统一 `zenpie` 单入口渐进披露（MCP + 技能库）

当前 `/mcp` 已提供 `zenpie_find_tools` / `zenpie_call_tool`；后续将本机 `zenpie-agent` 的只读技能摘要经本机受控 IPC 汇入同一单入口后，AI 工具只需挂载 1 个 `zenpie` MCP 入口即可按权限同时检索并按需展开 MCP 工具 Schema 与 `SKILL.md` 正文（远程服务器不触碰任何本机文件）。

---

## 3. 待补齐端到端验收锚点

纳入 [06-e2e-testing.md](06-e2e-testing.md) 无外网本地 Fake 验收体系：

- **`E2E-MCPHUB-001..003`**：本机 `stdio` 服务添加与环境变量 `enc:v1:` 加密零明文、私有静态黄页源检索确认、粘贴 `mcpServers` JSON 自动拆分密钥占位且确认前零落盘。
- **`E2E-MCPHUB-004..006`**：统一 `zenpie` 单入口混合披露 MCP 与技能、`stdio` 懒启回收与远程默认禁启、桌面端全界面闭环零手调接口提示。
