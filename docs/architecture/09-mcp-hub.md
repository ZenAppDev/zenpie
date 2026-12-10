# zenpie MCP Hub 架构规范

> 定位：记录 `mcp` 独立独占插件（`core/mcp-hub`）与 `zenpied` 薄宿主安全原语的职责边界、4 源黄页检索（Curated / Official / Glama / Smithery）及**待落地设计契约**（见 [ADR-0019](../adr/0019-Remove-built-in-hubs-and-yellow-pages-fetchers-w.md)）。
> 配套文档：[PRODUCT.md](../../PRODUCT.md)、[01-architecture.md](01-architecture.md)、[02-layout.md](02-layout.md)、[03-plugin-abi.md](03-plugin-abi.md)、[discovery.rs](../../crates/zenpie-host/src/discovery.rs)、[06-e2e-testing.md](06-e2e-testing.md)、[08-multi-instance-federation.md](08-multi-instance-federation.md)、[10-skills-hub.md](10-skills-hub.md)。

## 1. 职责边界与已落地实现

- **纯插件 `mcp-hub` + `zenpied` 薄宿主原语（D2 / D5 / [ADR-0019](../adr/0019-Remove-built-in-hubs-and-yellow-pages-fetchers-w.md)）**：远程 Streamable HTTP MCP 代理、联网搜索/抓取引擎（AnySearch/Tavily/Exa/Brave/DuckDuckGo、Mix 轮询去重、按状态码 Key 冷却与域名过滤）、联邦对等节点工具矩阵以及全部 4 个黄页源（Curated `catalogs/mcp-curated.json`、Official MCP Registry、Glama、Smithery）均由 `ZenAppDev/zenpie-plugins` 中的独立独占插件 `core/mcp-hub`（v1.2.0）承载，宿主不再保留内置 MCP 运行时回退或 `CatalogCache`。`zenpied` 仅保留 `/mcp` 端点、按 Agent 隔离、`HostKeyPools`、`HostGrants`、`mcp_registry.rs` 的安全二次校验（`HttpPolicy` + 安全头 + `sha256` 防 TOCTOU `confirm` 提交）与旧 `gateway.json` 一次性单向迁移垫片；未激活 `Slot::Mcp` 时 `/mcp` 显式拒绝并由桌面端引导一键安装。
- **只读索引、零静默执行**：外部目录只拉取元数据，不自动安装或运行任何 MCP 服务，也不下载 Node.js、Python、`uv` 或 Docker。
- **全 GUI 闭环与服务端强隔离**：日常增删改查、多源筛选与三维分配在桌面端原生完成（零手调 API 空状态，见 [02-layout.md §2.2](02-layout.md)）；新条目不自动放宽受限 Agent 白名单，权限裁剪由 `zenpied` 强制执行。
- **目录收拢**：凭据密文与插件设置位于 `~/.zenpie/data/gateway.json`，黄页 SWR/ETag 缓存保存在插件隔离存储 `~/.zenpie/data/plugins/<id>/data/`（支持 `ZENPIE_HOME` 覆写）。

| 已落地能力 | 源码真源 |
| --- | --- |
| `/mcp` 门面、`zenpie_find_tools` / `zenpie_call_tool`、Peer MCP 与推理模拟搜索循环 | [inference.rs](../../crates/zenpie-gateway/src/gateway/inference.rs) |
| Streamable HTTP CRUD、`KeyPool` 加密、`409 Conflict` 去重与 `test-server` 插件委派 | [mcp_servers.rs](../../crates/zenpie-gateway/src/gateway/mcp_servers.rs) |
| 4 源黄页（Curated/Official/Glama/Smithery）插件委派、安全二次校验与 `confirm` 提交 | [mcp_registry.rs](../../crates/zenpie-gateway/src/gateway/mcp_registry.rs)、[mcp_registry.rs (api)](../../crates/zenpie-api/src/mcp_registry.rs) |
| 桌面端 `MCP` 列表、多源黄页抽屉、空态一键安装引导与三维矩阵 | [hub_drawer.rs](../../crates/zenpie-desktop/src/ui/hub_drawer.rs)、[hub.rs](../../crates/zenpie-desktop/src/hub.rs)、[matrix.rs](../../crates/zenpie-desktop/src/ui/matrix.rs) |
| 社区 Wasm MCP 插件发现与安装审核 | [03-plugin-abi.md](03-plugin-abi.md)、[discovery.rs](../../crates/zenpie-host/src/discovery.rs) |

---

## 2. 待落地契约一：本机 `stdio` MCP 子进程池

当前 [mcp_registry.rs](../../crates/zenpie-gateway/src/gateway/mcp_registry.rs) 将 `stdio` 标为不可用，[process.rs](../../crates/zenpie-x/src/process.rs) 仅设置了 Windows `CREATE_NO_WINDOW`。落地时必须遵守：

1. **禁止 Shell 拼接**：只接受结构化 `(program, args[])` 直接 `exec`，严禁经 `sh -c` 或 `cmd /c` 执行。
2. **只读运行时预检**：添加前只读检查 `PATH` 是否存在 `npx`、`uvx`、`docker` 等程序；缺失时提示用户自行安装或改用远程端点，不在后台下载。
3. **凭据与权限确认**：敏感环境变量经 `enc:v1:` 存为 `$secret_ref`，运行时仅注入目标子进程且日志脱敏；确认抽屉以琥珀色醒目展示完整命令、参数与放行的环境变量白名单。
4. **懒启与闲置回收**：`dynamic` 模式下首次调用才启动子进程，闲置超过 `idle_reclaim_secs` 自动优雅回收。
5. **OS 进程组零僵尸清理**：Windows 绑定 `KILL_ON_JOB_CLOSE` Job Object，macOS/Linux 使用独立进程组与 `PR_SET_PDEATHSIG`（Linux）；停用、卸载或关闭网关后零僵尸进程。
6. **远端无头默认禁启**：远端无头 `zenpied` 默认 `--allow-stdio-mcp=false`，拒绝启动任意 `stdio` 命令；桌面端下钻该节点时禁用 `stdio` 选项卡并说明原因。
7. **单服务故障隔离**：单个上游超时、崩溃或返回畸形 JSON 时标记为 `Error`/`Cooldown` 并返回 `isError: true`，不影响其他 MCP 工具或推理。

---

## 3. 待落地契约二：统一 `zenpie` 单入口渐进披露（MCP + Skills）

当前 `/mcp` 已落地 `zenpie_find_tools` / `zenpie_call_tool`，尚未将本机 `zenpie-agent` 的 Skills 目录汇入单一入口。完整契约如下：

- **三层链路**：
  - **L1 入口摘要**：Agent 只需挂载 1 个 `zenpie` 入口；`dynamic` 模式下 `tools/list` 仅暴露极简元工具，并在入口描述中动态汇总授权给该 Agent 的 MCP 服务（含 `web_search`/`fetch`、HTTP、`stdio`、Peer MCP）和 Skills 名称及触发摘要。
  - **L2 按需展开**：`zenpie_find` / `zenpie_describe` 展开目标 MCP 工具 Schema；`zenpie_load_skill` 按需读取命中 Skill 的 L2 `SKILL.md` 正文与 L3 `references/`、`scripts/` 清单（见 [10-skills-hub.md §3](10-skills-hub.md)）。
  - **L3 按需执行**：`zenpie_call` 调用工具时才懒连远程或懒启 `stdio` 子进程。
- **混排与隔离**：允许高频工具切为 `static` 与 `dynamic` 混排；未授权的 MCP、WebSearch 或 Skill 不出现在入口描述中，越权调用返回与不存在一致的错误；同名工具按 `<server_id>__<tool>` 或 `<node_alias>__<tool>` 显式消歧。
- **D5 边界**：仅本机 `zenpied` 经受控本机 IPC 读取 `zenpie-agent` 的只读 Skills 索引；远端无头 `zenpied` 不触碰任何本地文件。

---

## 4. 待落地契约三：多黄页源、JSON 导入与无头 CLI

- **多黄页源插件化与私有源扩展**：Curated、Official MCP Registry、Glama 与 Smithery 已由 `core/mcp-hub` 通过 `ui-decl::invoke-action`（`registry-sources`/`registry-search`/`registry-preview`）统一承载，对应管理面端点 `GET /api/v1/mcp/registries/sources` 与 `GET /api/v1/mcp/registries/search`（含 `source` 过滤），并在插件隔离存储 `data/plugins/<id>/data/` 中维护 SWR/`ETag` 缓存。后续如需企业私有静态 `mcp-registry.json` 源，经用户授权的 `granted_hosts` 直接扩展即可，无需改动宿主。
- **JSON 导入预览**：`POST /api/v1/mcp/import-json` 用纯 Rust 解析标准 `mcpServers` JSON，将 `${VAR}` 或疑似密钥拆为加密凭据输入项，只返回预览与待确认权限清单，确认前不落盘。
- **`zenpied mcp-hub` CLI**：
  - `zenpied mcp-hub list [--json]`
  - `zenpied mcp-hub search <query> [--source official|glama|smithery|pulsemcp|<custom>]`
  - `zenpied mcp-hub add --from-registry <name> [--version <ver>] [--review]`
  - `zenpied mcp-hub add --http <url> --id <id> | --stdio <cmd> [--arg ...] --id <id>`
  - `zenpied mcp-hub import <mcp-servers.json> [--review]`
  - `zenpied mcp-hub test <id> | remove <id>`

---

## 5. 待补齐 E2E 验收锚点

纳入 [06-e2e-testing.md](06-e2e-testing.md)（全链路使用本地 Hermetic Fake Registry / Server，零外网依赖）：

| 锚点 | 层级 | 待补齐重点 |
| --- | --- | --- |
| `E2E-MCPHUB-001` | Layer B | `stdio` 新增与凭据 `enc:v1:` 加密存储，日志与响应零明文 |
| `E2E-MCPHUB-002` | Layer B | 多黄页源（含私有静态源）检索、运行时预检与确认添加 |
| `E2E-MCPHUB-003` | Layer B | `/api/v1/mcp/import-json` 拆分密钥占位，确认前不落盘 |
| `E2E-MCPHUB-004` | Layer B | 统一 `zenpie` 单入口披露 MCP + `web_search`/`fetch` + Skills、工具禁用与消歧 |
| `E2E-MCPHUB-005` | Layer B | `stdio` 懒启、闲置回收、退出零僵尸；`--allow-stdio-mcp=false` 拒绝越权 |
| `E2E-MCPHUB-006` | Layer C | 桌面端空状态与抽屉全 GUI 闭环，零手调 API 文案 |
