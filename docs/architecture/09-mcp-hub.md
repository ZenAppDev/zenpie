# zenpie MCP Hub 架构规范

> 定位：记录 `mcp` 独立独占插件（`core/mcp-hub`）与 `zenpied` 薄宿主安全原语的职责边界、外置精选黄页目录（`catalogs/mcp-curated.json`）及**待落地设计契约**（见 [ADR-0018](../adr/0018-Decouple-MCP-and-Skills-hubs-into-standalone-plu.md)）。
> 配套文档：[PRODUCT.md](../../PRODUCT.md)、[01-architecture.md](01-architecture.md)、[02-layout.md](02-layout.md)、[03-plugin-abi.md](03-plugin-abi.md)、[discovery.rs](../../crates/zenpie-host/src/discovery.rs)、[06-e2e-testing.md](06-e2e-testing.md)、[08-multi-instance-federation.md](08-multi-instance-federation.md)、[10-skills-hub.md](10-skills-hub.md)。

## 1. 职责边界与已落地实现

- **独立 `mcp-hub` 独占插件 + `zenpied` 薄宿主原语（D2 / D5 / [ADR-0018](../adr/0018-Decouple-MCP-and-Skills-hubs-into-standalone-plu.md)）**：远程 Streamable HTTP MCP 代理、5 种联网搜索/抓取源（`anysearch`/`tavily`/`exa`/`brave`/`searxng` + SSRF 防护）与联邦对等节点工具矩阵以独立插件 `core/mcp-hub` 维护在 `ZenAppDev/zenpie-plugins` 中，随 `registry.json` 独立升级；`zenpied` 保留 `/mcp` 端点、按 Agent 隔离、`HostKeyPools`、`HostGrants`、`CatalogCache` 及兼容回退（[mcp_hub.rs](../../crates/zenpied/src/gateway/mcp_hub.rs)），加载旧配置时自动将已有 `mcp`/`search` 镜像至 `plugin_settings["mcp-hub"]["default"]`。精选官方 MCP 黄页由 `ZenAppDev/zenpie-plugins` 的 `catalogs/mcp-curated.json` 经 `CatalogCache` 同步，离线时回退编译期内置目录（[mcp_registry.rs](../../crates/zenpied/src/gateway/mcp_registry.rs)）。
- **只读索引、零静默执行**：外部目录只拉取元数据，不自动安装或运行任何 MCP 服务，也不下载 Node.js、Python、`uv` 或 Docker。
- **全 GUI 闭环与服务端强隔离**：日常增删改查与三维分配在桌面端原生完成（零手调 API 空状态，见 [02-layout.md §2.2](02-layout.md)）；新条目不自动放宽受限 Agent 白名单，权限裁剪由 `zenpied` 强制执行。
- **目录收拢**：配置、凭据密文与黄页缓存默认位于 `~/.zenpie/config/mcp-registries.toml`、`~/.zenpie/data/` 与 `~/.zenpie/cache/mcp-registries/`（支持 `ZENPIE_HOME` 覆写）。

| 已落地能力 | 源码真源 |
| --- | --- |
| 内置纯 Rust MCP Hub、5 种内置搜索/抓取源与 `/api/v1/mcp/config` / `search` 端点 | [mcp_hub.rs](../../crates/zenpied/src/gateway/mcp_hub.rs)、[admin.rs](../../crates/zenpied/src/gateway/admin.rs) |
| Streamable HTTP CRUD、`KeyPool` 加密、`409 Conflict` 去重与探活 | [mcp_servers.rs](../../crates/zenpied/src/gateway/mcp_servers.rs) |
| Official MCP Registry 检索、预览与确认（`stdio` 当前标为不可用） | [mcp_registry.rs](../../crates/zenpied/src/gateway/mcp_registry.rs)、[mcp_registry.rs (api)](../../crates/zenpie-api/src/mcp_registry.rs) |
| 桌面端 `MCP` 列表、3-Tab 抽屉与三维矩阵 | [hub_drawer.rs](../../crates/desktop/src/ui/hub_drawer.rs)、[hub.rs](../../crates/desktop/src/hub.rs)、[matrix.rs](../../crates/desktop/src/ui/matrix.rs) |
| `/mcp`、`zenpie_find_tools` / `zenpie_call_tool`、`web_search`/`fetch` 与 Peer MCP | [inference.rs](../../crates/zenpied/src/gateway/inference.rs) |
| 社区 Wasm MCP 插件发现与安装审核 | [03-plugin-abi.md](03-plugin-abi.md)、[discovery.rs](../../crates/zenpie-host/src/discovery.rs) |

---

## 2. 待落地契约一：本机 `stdio` MCP 子进程池

当前 [mcp_registry.rs](../../crates/zenpied/src/gateway/mcp_registry.rs) 将 `stdio` 标为不可用，[process.rs](../../crates/zenpie-x/src/process.rs) 仅设置了 Windows `CREATE_NO_WINDOW`。落地时必须遵守：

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

- **多黄页源（`~/.zenpie/config/mcp-registries.toml`）**：除默认开启的 Official MCP Registry 外，支持可选开启 Glama、Smithery、PulseMCP 或团队私有源（兼容 `v0.1` API 或静态 HTTPS `mcp-registry.json`）。所有外部元数据视为不可信数据，走纯 Rust `reqwest` + `rustls` 并带 `ETag`/TTL 缓存。管理面端点：`GET/PUT /api/v1/mcp/registries` 及 `GET /api/v1/mcp/registries/search` 的 `source` / `transport` 过滤。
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
