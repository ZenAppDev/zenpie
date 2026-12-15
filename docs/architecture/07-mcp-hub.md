# MCP 服务

## 这篇讲什么

MCP 是把外部工具接给 AI 用的协议。ZenPie 用官方插件 `mcp-hub` 管 MCP 服务，宿主在旁边提供加密、密钥和主机白名单。这篇讲两者各做什么、本机 stdio 服务有哪些限制、工具太多时怎么让 AI 挑。

## 宿主与 mcp-hub 插件的分工

- 不预装任何 MCP 服务：默认配置、`mcp-hub` 和桌面端首次启动都没有预置服务，包括 `context7`。只有用户自己添加或粘贴导入后，才会写进配置。
- 握手、聚合、发现、导入解析与 OAuth 2.1 协议发现（RFC 9728 / RFC 8414 / RFC 7591 DCR / 令牌换取与刷新退避）都在插件 `mcp-hub`（插件仓 `core/mcp-hub`）里做。
- 宿主负责的都是基础设施：用主密钥加密、密钥池读写（含 OAuth JSON 令牌字段日志脱敏）、CSPRNG PKCE 与仅驻留内存的一次性登录会话、按服务串行化的单飞令牌刷新锁、主机白名单复核、已下发工具的白名单校验。明文凭据与 OAuth 令牌绝不落入插件明文目录或 `plugin_settings`，统一经宿主 `MasterKey`（`enc:v1:`）存进 KeyPool。
- 桌面端负责本机回环回调监听（`127.0.0.1` / `localhost` 临时或固定端口）、浏览器拉起、发现外部 OAuth 认证域时的显式域名授权确认弹窗，以及手动粘贴回调链接兜底。
- 没装 `mcp-hub` 时，`/mcp` 仍然提供 `Slot::Tools` 插件的工具。
- 生成的图片和视频落在本机缓存目录，用签名链接下载。链接绑定调用方的密钥，密钥吊销后链接立即失效。大视频不在 Wasm 里缓冲，宿主拿到上游的流就直接转给调用方，见 [`crates/zenpie-gateway/src/gateway/media.rs`](../../crates/zenpie-gateway/src/gateway/media.rs)。

## 本机 stdio MCP 的安全约束

本机 stdio MCP 是一个子进程，宿主通过标准输入输出的 JSON 行跟它交换数据。握手和工具列表由 `mcp-hub` 驱动，宿主这套行交换原语的约束见 [`crates/zenpie-host/src/wasm/mcp_stdio.rs`](../../crates/zenpie-host/src/wasm/mcp_stdio.rs)：

- 只接受结构化的命令和参数，直接执行，不经 shell。命令里拒绝控制字符和 `..` 路径穿越。
- 环境变量的值加密保存。启动子进程时只继承最少的一组系统变量，不继承 `ZENPIE_*` 这类宿主自己的变量。
- 每次调用按需启动子进程，结束后清理整棵进程树。
- 无头 `zenpie serve` 默认关闭 stdio MCP，要显式加 `--allow-stdio-mcp` 或设 `ZENPIE_ALLOW_STDIO_MCP=1`；本机桌面服务默认开放。桌面端切换到远程服务器工作区管理 MCP 时，会在页面顶部展示远程工作区提示条并在手动添加与粘贴导入中拦截本机命令行 `stdio` 条目（完整支持远程 HTTP / SSE MCP、OAuth 授权与工具矩阵分配，且绝不触碰本机 AI 工具配置）。
- 插件 HTTP 出站同时允许 `https://` 与 `http://`，只要目标主机位于清单 `http_allow_hosts` 或用户运行期授权的 `granted_hosts` 白名单内（含 `localhost`、回环地址、内网 RFC1918 / CGNAT / Tailscale、IPv6 ULA 与公网地址）；宿主始终拒绝 URL 内联凭据以及云元数据、链路本地、多播与 `0.0.0.0` 等危险地址，见 [`crates/zenpie-host/src/wasm/services.rs`](../../crates/zenpie-host/src/wasm/services.rs) 的 `HttpPolicy`。

## 工具太多时怎么给 AI 看

- `/mcp` 只给 AI 两个入口：`zenpie_find_tools` 和 `zenpie_call_tool`。AI 先按自己的权限检索，命中的工具才展开完整定义，再用第二个工具真正执行。
- 宿主只把调用方已授权的工具目录交给插件，插件返回的工具名必须落在这个集合里，否则丢弃，见 [`crates/zenpie-gateway/src/gateway/inference/mcp/progressive.rs`](../../crates/zenpie-gateway/src/gateway/inference/mcp/progressive.rs)。
- 按需加载的本机技能不走 `/mcp`，而是由桌面端合成 `zenpie-skills` 路由技能目录同步到各 AI 工具，见 [08-skills-hub.md](08-skills-hub.md)。
- `/mcp` 的握手、心跳、通知与工具列表探测（`initialize`、`ping`、`notifications/*`、`tools/list`）不记入业务请求追踪，避免「请求记录」里出现空白占位行；只有实际执行 `tools/call` 时才带上具体工具名上报，见 [`crates/zenpie-gateway/src/gateway/inference/mcp.rs`](../../crates/zenpie-gateway/src/gateway/inference/mcp.rs)。
