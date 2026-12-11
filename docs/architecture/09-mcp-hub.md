# ZenPie MCP 服务中枢（`mcp-hub`）与 `Slot::Tools` 动态反射架构规范

> 定位：记录核心组件 `mcp` 槽位（官方插件 `core/mcp-hub`）、通用工具槽位 `Slot::Tools` 动态反射、受控临时媒体缓存/零拷贝视频流代理，以及 `zenpie serve` 薄宿主安全原语的职责边界（[ADR-0019](../adr/0019-Remove-built-in-hubs-and-yellow-pages-fetchers-w.md)）。
> 配套文档：[PRODUCT.md](../../PRODUCT.md)、[01-architecture.md](01-architecture.md)、[02-layout.md](02-layout.md)、[03-plugin-abi.md](03-plugin-abi.md)、[07-websearch.md](07-websearch.md)、[08-multi-instance-federation.md](08-multi-instance-federation.md)、[10-skills-hub.md](10-skills-hub.md)。

---

## 1. 职责边界、零预置原则与已落地实现

- **零预装 MCP 服务**：无论是 `zenpie-core` 默认配置、`zenpie-gateway` 运行态还是 `mcp-hub` / 桌面端首次启动，均保持 **0 个预安装 MCP 服务**（不预置 `context7` 或任何第三方服务）；发现黄页仅为只读浏览目录，只有用户显式确认添加或粘贴导入后才会写入受管配置。
- **纯插件 `mcp-hub` + `Slot::Tools` 动态反射 + 薄宿主原语**：
  - 远程 Streamable HTTP MCP 代理、远程服务器工具汇聚与 4 源只读发现黄页由 `core/mcp-hub` 承载；联网搜索、网页抓取、图像/视频生成等实用工具由独立的 `Slot::Tools` 插件（WIT `interface tools`）承载，并通过多实例槽位总线 `bus-invoke("provider:<plugin_id>", ...)`（受 `[capabilities].use_slots = ["provider"]` 门禁）按需调用已启用的模型供应商插件。
  - `zenpie-gateway` 自动收集所有活跃 `Slot::Tools` 插件的 `discover-tools` 结果（规范化 ID `tool:<plugin_id>::<name>`），在调用 `Slot::Mcp::discover-catalog` 时通过 `ctx.plugin_tools` 注入，且在未安装 `mcp-hub` 时也能在 `/mcp` 独立反射活跃的 `Slot::Tools` 工具；同时对外暴露 `GET /api/v1/mcp/tools` 供桌面端动态渲染。
  - `/mcp` `tools/list` 与 `tools/call` 支持动态 `load-tool-schema`（按调用方 API Key 权限注入 `available_media_models`，使生图/生视频的 `model` 枚举自动收窄到当前 Key 可用模型），并将 `tool:<plugin_id>::<name>` 直派至所属 `Slot::Tools` 插件（完整经过 API Key 鉴权、Middleware 与 `RequestTrace`）。
- **受控临时媒体缓存与零拷贝视频流代理**：
  - 宿主维护 `<cache>/media/` 临时磁盘 LRU（`1h` TTL、`256 MiB` 上限、每次启动清空），暴露 `GET /v1/media/{id}?t=<exp>.<HMAC-SHA256>`（绑定调用方 API Key 并在 Key 吊销后立即返回 `403`、支持 `Range` 分片、强制 `X-Content-Type-Options: nosniff` 与严格 SVG 沙箱 CSP）。
  - 拦截 `Slot::Tools` 返回的 `_meta["zenpie/media_blobs"]`：落盘写入 `<cache>/media/`、剥离原始字节、填充 `_meta["zenpie/files"] = [{url, mime_type, inline}]`，仅在非 SVG 且体积 `<= 5 MiB` 时附带内联 MCP `image` 块。
  - 拦截 `_meta["zenpie/video_stream"]`（`{id, provider_plugin_id, provider_id, upstream_content_path, mime_type}`）：签发 `{base_url}/v1/videos/{id}/content?t=<exp>.<HMAC-SHA256>`，由 `GET /v1/videos/{id}/content` 通过 `Body::Channel` 零拷贝流式转发至 `provider:<plugin_id>` `GET <upstream_content_path>`（Wasm 侧 0 字节视频缓冲）。
- **页内发现黄页与二维分配矩阵（对齐 [02-layout.md](02-layout.md)）**：桌面端 `MCP 服务` 页顶栏提供 **`已添加与分配 | 发现黄页`** 切换及 **`+ 手动添加 / 粘贴导入`**（自动识别粘贴的 `mcpServers` JSON 或 `https://.../mcp` 地址并将密钥移入掩码输入框）：
  - `已添加与分配` 以全宽二维矩阵动态展示远程 MCP 服务、所有反射的 `Slot::Tools` 工具（`web_search`、`fetch`、`generate_image`、`generate_video`、`generation_result` 等）与远程服务器转发，按 AI 工具勾选开关与「常驻 / 按需」模式；点击工具插件行可在右侧 `480px` 面板一键直达对应插件的通用 `ui-decl` 配置抽屉。
  - `发现黄页` 支持按 4 类来源与分类标签浏览，免密钥服务支持 **`一键添加`**，需密钥服务弹出引导面板填写密钥并直接选择启用到哪些 AI 工具。

| 已落地能力 | 源码真源 |
| --- | --- |
| `Slot::Tools` 运行器（`60s` 超时）与多实例 `provider:<id>` 总线 | [`crates/zenpie-host/src/slot.rs`](../../crates/zenpie-host/src/slot.rs)、[`crates/zenpie-host/src/bus.rs`](../../crates/zenpie-host/src/bus.rs) |
| `/mcp` 端点、`Slot::Tools` 动态反射、`load-tool-schema`、远程服务器转发与模拟搜索循环 | [`crates/zenpie-gateway/src/gateway/tools_reflect.rs`](../../crates/zenpie-gateway/src/gateway/tools_reflect.rs)、[`crates/zenpie-gateway/src/gateway/inference/mcp.rs`](../../crates/zenpie-gateway/src/gateway/inference/mcp.rs) |
| 受控临时媒体缓存（`/v1/media/{id}`）与零拷贝视频流代理（`/v1/videos/{id}/content`） | [`crates/zenpie-gateway/src/gateway/media.rs`](../../crates/zenpie-gateway/src/gateway/media.rs) |
| Streamable HTTP 服务增删改查、多密钥加密与连通性测试委派 | [`crates/zenpie-gateway/src/gateway/mcp_servers.rs`](../../crates/zenpie-gateway/src/gateway/mcp_servers.rs) |
| 4 源发现黄页插件委派、`HttpPolicy` 二次复核与 `sha256` 确认提交 | [`crates/zenpie-gateway/src/gateway/mcp_registry.rs`](../../crates/zenpie-gateway/src/gateway/mcp_registry.rs)、[`crates/zenpie-api/src/lib.rs`](../../crates/zenpie-api/src/lib.rs) |
| 桌面端二维分配矩阵、反射工具动态渲染、页内发现黄页与粘贴导入控制器 | [`crates/zenpie-desktop/src/hub.rs`](../../crates/zenpie-desktop/src/hub.rs)、[`crates/zenpie-desktop/src/matrix.rs`](../../crates/zenpie-desktop/src/matrix.rs)、[`crates/zenpie-desktop/src/ui/matrix.rs`](../../crates/zenpie-desktop/src/ui/matrix.rs) |

---

## 2. 待落地契约：本机 `stdio` MCP 子进程池与统一单入口披露

### 2.1 本机 `stdio` MCP 子进程池安全约束

当前宿主仅启用远程 HTTP MCP、`Slot::Tools` Wasm 插件反射与 `zenpie mcp` 客户端桥接；后续启用本机 `stdio` 上游子进程池时必须满足：

1. **禁止 Shell 拼接**：只接受结构化 `(program, args[])` 直接执行，严禁经 `sh -c` 或 `cmd /c` 启动；添加前只读预检 `PATH` 中是否存在 `npx` / `uvx` 等运行时，缺失时清晰提示而不自动后台下载。
2. **加密环境变量与显式确认**：敏感环境变量以 `enc:v1:` 存储并在日志脱敏；添加确认面板醒目列出完整程序路径、参数与环境变量白名单。
3. **懒启动、闲置回收与零僵尸进程**：`dynamic` 模式下首次调用才拉起子进程，超过 `idle_reclaim_secs` 自动回收；Windows 绑定 `KILL_ON_JOB_CLOSE` Job Object（附 `CREATE_NO_WINDOW`），macOS/Linux 使用独立进程组（Linux 附 `PR_SET_PDEATHSIG`），退出后零残留进程。
4. **远程无头默认关闭**：无头/Docker `zenpie serve` 默认关闭 `--allow-stdio-mcp`，拒绝在远程容器内启动任意本地命令。

### 2.2 统一 `zenpie` 单入口渐进披露（MCP + `Slot::Tools` + 技能库）

当前 `/mcp` 已提供 `zenpie_find_tools` / `zenpie_call_tool` 并动态纳入 `Slot::Tools` 工具；后续将本机 `zenpie-agent` 的只读技能摘要经本机受控 IPC 汇入同一单入口后，AI 工具只需挂载 1 个 `zenpie` MCP 入口即可按权限同时检索并按需展开 MCP 工具 Schema 与 `SKILL.md` 正文（远程服务器不触碰任何本机文件）。

---

## 3. 待补齐端到端验收锚点

纳入 [06-e2e-testing.md](06-e2e-testing.md) 无外网本地 Fake 验收体系：

- **`E2E-MCPHUB-001..003`**：本机 `stdio` 服务添加与环境变量 `enc:v1:` 加密零明文、私有静态黄页源检索确认、粘贴 `mcpServers` JSON 自动拆分密钥占位且确认前零落盘。
- **`E2E-MCPHUB-004..006`**：统一 `zenpie` 单入口混合披露 MCP/`Slot::Tools` 与技能、`stdio` 懒启回收与远程默认禁启、桌面端全界面闭环零手调接口提示。
