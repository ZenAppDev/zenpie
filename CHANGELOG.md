# Changelog

## [Unreleased]

## [0.3.0] - 2026-12-08

- 插件接口定版 1.0：插件 ABI、声明式界面协议和管理 API 从这一版起按语义化版本演进，1.x 内只新增、不删改，插件作者不必再为宿主小版本升级重新编译。新的插件 SDK 产出的插件声明 `abi_version = "1.0"`，需要本版或更新的宿主。
- 已发布的插件继续可用：`abi_version = "0.1"` 的插件不需要重新编译，本版宿主照常加载，这种兼容会保留到 2.0。插件仓的官方插件会随后以 1.0 重新发版，旧宿主上它们会显示为「需要升级宿主」，不会被推送更新。
- 面向插件和工具作者：`zenpie-abi`、`zenpie-decl`、`zenpie-api`、`zenpie-plugin`、`zenpie-plugin-test` 的版本号独立为 1.0.0，不再跟随宿主版本变化。这些 crate 里的结构体都可以用 `..Default::default()` 构造，以后新增字段不会让你的代码编译失败。

## [0.2.0] - 2026-12-08

- 新增多实例对等联邦：在「节点与联邦」里关联其他机器上的 `zenpied`，本机即可调用对端的模型和 MCP 工具。只汇聚一跳，不会经过对端再转给第三个节点；节点之间按本机、内网、远端划分安全域，默认不允许请求回退到更外层的节点。桌面端顶栏可以切换到任意受管节点，直接查看和编辑它的 Provider、KeyPool 与插件。命令行对应 `zenpied peers list|add|remove|probe`。
- 社区插件：没有 `registry.json` 的单插件 GitHub 仓库也能直接安装（读取其 Release 里的 `.zenpie-plugin` 和 `.sha256`）。router、mcp、skills 这类同时只能启用一个的插件，可以在插件中心或用 `zenpied plugins switch <id>` 一键切换。
- 插件开发工具：`zenpie-plugin-test` 提供 `FakeHost` 和 7 项合规检查；新增 `zenpie-preview`，离线校验 `plugin.toml` 并预览声明式页面。界面声明里出现旧版宿主不认识的节点时，会显示为占位框，不影响其他部分。
- 对等节点上的 MCP 工具改由本机 MCP 页面统一管理：每个节点占一行，可以选择给哪些 Agent 用、静态还是动态加载。新关联的节点默认对所有 Agent 隐藏，需要手动分配。需要 `mcp-hub` 0.3.0 或更高版本；旧版本 `mcp-hub` 下对等节点的工具不会出现。
- 新增安全域 Profile：把「只允许本机和公司内网」这类规则存成一个 Profile，多把 API Key 绑定后改一处即可同时收紧。Key 的实际可用范围是它自身限制和 Profile 的交集。
- 「用量与日志」新增跨节点请求追踪：按请求 ID 把本机和对端节点的记录串成一条调用链，显示每一跳的状态和耗时。对端节点需要先在「节点与联邦」里纳入直管，才会显示它内部的各跳。
- 其他节点的管理 Key 改存系统钥匙串（macOS 钥匙串、Windows 凭据管理器、Linux Secret Service）。Linux 上没有 Secret Service 时仍写在本地 `0600` 文件里。设置环境变量 `ZENPIE_SECRET_STORE=file` 可以强制只用文件。
- 路由插件 `router-core` 0.2.0（需要本版宿主）：路由候选可以直接指向对等节点；支持逻辑别名，把 `claude-sonnet-4-5` 这类无前缀模型名绑定到某个节点的模型；「允许跨安全域回退」开关可以设在整个路由组上，也可以设在单个候选上。

## [0.1.1] - 2026-12-08

- 联网搜索不再是单独的插件：搜索工具 `web_search` / `fetch` 改由 MCP 插件提供，在桌面端 MCP 页面里配置搜索源、Key 和可以使用它的 Agent。新加的搜索工具默认对所有 Agent 隐藏，需要手动分配。`fetch` 通过搜索服务商的正文抽取接口获取网页内容，不允许抓取本机或内网地址。
- 插件接口变更：取消独立的 `websearch` 槽位，按旧接口编写的联网搜索插件不能再加载。
- 升级提示：已安装 `websearch-hub` 0.1.0 的用户，升级后该插件会因槽位不受支持而停止加载，原有搜索源设置和 Key 不会自动迁移。请把 `mcp-hub` 更新到 0.2.0 或更高版本，在 MCP 页面重新添加搜索源和 Key，并把 `web_search` / `fetch` 分配给需要的 Agent。

## [0.1.0] - 2026-12-08

### Added

- **纯 Rust 微内核插件加载器（Zero-C）**：基于 `wasmi` 的 Core Wasm 插件沙箱与 7 阶段生命周期（Stage 0 清单与联合 SHA-256 → Stage 2 信任账本与独占槽位守门 → Stage 4 静态校验 → Stage 6 无中断热重载 → Stage 7 崩溃探针隔离与安全模式），零 C/C++ 编译依赖（`CC=/usr/bin/false` 验证通过）。
- **双端口网关守护进程 `zenpied`**：独立推理面（`127.0.0.1:3625`，OpenAI `/v1/chat/completions`、Anthropic `/v1/messages` 与聚合 `/mcp`）与管理面（`127.0.0.1:3626`，`X-Zenpie-Admin-Key` + SSE 事件流）；内置加密 KeyPool（随机 / 轮询 / 故障转移与 429/401 冷却隔离）、本机安全 IPC、`zenpied mcp` stdio 桥接、`zenpied plugins install --dev` / `remove` 与多架构零 C `Dockerfile`。
- **本地 Agent 接入宿主 `zenpie-agent`**：`Plan-Only` 声明式配置变更计划、原生 LCS 逐行 Diff 预览、SHA-256 确认原子落盘、自动快照与一键回滚，兼容 `claude` / `codex` / `opencode` / `pi` / `zed` / `dsh` 及 `skills-hub`。
- **原生跨平台桌面端 `zenpie-desktop`（gpui）**：三区侧栏与四套标准页面模板、总览 / 模型与 KeyPool / Agent 接入 / 能力中心矩阵 / 插件中心 / 用量与日志 / 通用设置全实景接入、`⌘K / Ctrl+K` 命令面板、三平台单实例锁与用户级开机自启。
- **插件自发现、热更新与纯 Rust 双进程 OTA**：官方/社区多源 `registry.json`（ETag / 304 / 离线缓存）、Stage 0 权限 Diff 原生审批、热重载失败自动回滚（保留 `data/`）；以及四重校验、持久化暂存、三振熔断与三平台原子替换的桌面端和无头 `zenpied` 自更新闭环。

[Unreleased]: https://github.com/ZenAppDev/zenpie/compare/v0.3.0...HEAD
[0.3.0]: https://github.com/ZenAppDev/zenpie/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/ZenAppDev/zenpie/compare/v0.1.1...v0.2.0
[0.1.1]: https://github.com/ZenAppDev/zenpie/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/ZenAppDev/zenpie/releases/tag/v0.1.0
