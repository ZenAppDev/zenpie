# ZenPie MCP 服务中枢（`mcp-hub`）与 `Slot::Tools` 动态反射架构规范

> 定位：记录核心组件 `mcp` 槽位（官方插件 `core/mcp-hub`）、通用工具槽位 `Slot::Tools` 动态反射、受控临时媒体缓存/零拷贝视频流代理，以及 `zenpie serve` 薄宿主安全原语的职责边界（[ADR-0023](../adr/0023-Pluginize-gateway-routing-and-protocol-codecs-wi.md)、[ADR-0024](../adr/0024-Pluginize-gateway-catalog-telemetry-mcp-and-sync-planning.md)）。
> 配套文档：[PRODUCT.md](../../PRODUCT.md)、[01-architecture.md](01-architecture.md)、[02-layout.md](02-layout.md)、[03-plugin-abi.md](03-plugin-abi.md)、[08-multi-instance-federation.md](08-multi-instance-federation.md)、[10-skills-hub.md](10-skills-hub.md)。

---

## 1. 职责边界与零预置原则

- **零预装 MCP 服务**：无论是 `zenpie-core` 默认配置、`zenpie-gateway` 运行态还是 `mcp-hub` / 桌面端首次启动，均保持 **0 个预安装 MCP 服务**（不预置 `context7` 或任何第三方服务）；发现黄页仅为只读浏览目录，只有用户显式确认添加或粘贴导入后才会写入受管配置。
- **纯插件 `mcp-hub` + `Slot::Tools` 动态反射 + 薄宿主原语**：MCP 协议握手、远程服务器工具汇聚、发现黄页、导入解析与渐进披露全部由官方插件 `mcp-hub` 承载，动作清单与实现见外仓 [mcp-hub README](https://github.com/ZenAppDev/zenpie-plugins/blob/main/core/mcp-hub/README.md)。宿主只负责 `MasterKey` 加密、KeyPool 密钥读写、`HttpPolicy` / `granted_hosts` 复核与已下发工具白名单校验，明文凭据不跨 Wasm 边界；`zenpie-gateway` 收集活跃 `Slot::Tools` 插件的工具（规范化 ID `tool:<plugin_id>::<name>`）并在未装 `mcp-hub` 时于 `/mcp` 独立反射。
- **受控临时媒体缓存与零拷贝视频流代理**：
  - 宿主维护 `<cache>/media/` 临时磁盘 LRU（`1h` TTL、`256 MiB` 上限、每次启动清空），暴露 `GET /v1/media/{id}?t=<exp>.<HMAC-SHA256>`（绑定调用方 API Key 并在 Key 吊销后立即返回 `403`、支持 `Range` 分片、强制 `X-Content-Type-Options: nosniff` 与严格 SVG 沙箱 CSP）。
  - 拦截 `Slot::Tools` 返回的 `_meta["zenpie/media_blobs"]`：落盘写入 `<cache>/media/`、剥离原始字节、填充 `_meta["zenpie/files"] = [{url, mime_type, inline}]`，仅在非 SVG 且体积 `<= 5 MiB` 时附带内联 MCP `image` 块。
  - 拦截 `_meta["zenpie/video_stream"]`（`{id, provider_plugin_id, provider_id, upstream_content_path, mime_type}`）：签发 `{base_url}/v1/videos/{id}/content?t=<exp>.<HMAC-SHA256>`，由 `GET /v1/videos/{id}/content` 通过 `Body::Channel` 零拷贝流式转发至 `provider:<plugin_id>` `GET <upstream_content_path>`（Wasm 侧 0 字节视频缓冲）。

---

## 2. 本机 `stdio` MCP 生命周期与统一单入口披露

### 2.1 本机 `stdio` MCP 安全约束

宿主经 `mcp-stdio-call` 仅提供协议无关的短生命周期 stdio JSON 行步骤交换原语（输入 `steps: [{write, expect_id?}]`，返回 `{responses}`），MCP 协议握手（`initialize` / `notifications/initialized`）与工具目录、Schema、调用及在线测试全部由 `core/mcp-hub` 驱动：

1. **禁止 Shell 拼接与路径穿越**：只接受结构化 `(command, args[])` 直接执行，不经 `sh -c` 或 `cmd /c`；`command` 拒绝控制字符与 `..` 路径穿越，参数数量/长度、步骤数（1–16 步）与 env 名称/值均设上限（env 名称须符合 `[A-Za-z_][A-Za-z0-9_]*`、最长 128 字节且大小写不敏感去重），Windows 使用 `CREATE_NO_WINDOW` 并拒绝 `.bat`/`.cmd` 参数中的换行符。
2. **加密环境变量、最小继承与显式确认**：`env` 在 `plugin_settings` 中仅保存 `{name, pool}`，值以 `enc:v1:` 存入 KeyPool（落盘 `0600`）并在错误与 `Debug` 输出中打码；子进程启动前清空继承环境，仅透传最小 OS/运行时白名单（严禁继承 `ZENPIE_*` 等宿主密钥）再叠加显式 `env`。插件导入同时要求纯 `mcp` world、清单 `mcp_stdio = true` 与宿主运行期开关，权限扩张需要重新确认。
3. **按需启动与进程树清理**：每次调用按 `steps` 写入单行 JSON 并匹配 `expect_id`（对子进程发来的含 `method` 与 `id` 的反向请求自动回复 `-32601`）；完成后关闭 stdin 并等待 100ms 优雅退出，未退出、超时/取消或异常则异步/后台强制清理整棵进程树并回收子进程。Unix 使用独立进程组（检查整组存活后再 `SIGKILL`），Windows 使用 `taskkill /T`；输出按行解析 JSON，单行上限 8 MiB，支持可选 `timeout_ms` 且钳制在 30 秒硬上限内。
4. **远程无头默认关闭**：`zenpie serve --headless`（含 Docker）默认拒绝添加和调用 stdio MCP，只有显式 `--allow-stdio-mcp` / `ZENPIE_ALLOW_STDIO_MCP=1` 才开放；本机桌面服务默认开放。
5. **回环 HTTP 边界**：`allow_local_http = true` 仅对 `mcp` 槽位开放，管理面与运行期 `HttpPolicy` 双重核验，明文 HTTP 仅接受回环 IP 字面量且主机必须来自用户授权；`localhost`、局域网、公网 HTTP 与回环 HTTPS 不因此放行。

### 2.2 统一 `zenpie` 单入口渐进披露（MCP + `Slot::Tools` + 技能库）

当前 `/mcp` 已提供 `zenpie_find_tools` / `zenpie_call_tool` 单入口：按权限检索并按需展开 MCP 工具与 `Slot::Tools` 工具的 Schema 后再调用，实现见 [`crates/zenpie-gateway/src/gateway/inference/mcp.rs`](../../crates/zenpie-gateway/src/gateway/inference/mcp.rs) 与 [`crates/zenpie-gateway/src/gateway/inference/mcp/progressive.rs`](../../crates/zenpie-gateway/src/gateway/inference/mcp/progressive.rs)。把本机 `zenpie-agent` 的只读技能摘要经本机受控 IPC 汇入同一入口仍在规划中（见 [10-skills-hub.md](10-skills-hub.md)）；远程服务器不触碰任何本机文件。