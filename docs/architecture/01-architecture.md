# ZenPie 总体架构：纯 Rust 插件加载器与多 AI 工具接入工作台

> 官网：<https://zenappdev.com/> · 核心决策见 [ADR-0020](../adr/0020-Unify-desktop-and-gateway-into-single-zenpie-binary.md)（统一单二进制 `zenpie` 与三 crate 分层）、[ADR-0019](../adr/0019-Remove-built-in-hubs-and-yellow-pages-fetchers-w.md)（纯插件化中枢与混合联网搜索）、[ADR-0021](../adr/0021-Use-CPUI-with-zero-C-guard.md)（CPUI 桌面端与核心零 C 编译守门）。
> 配套规范：[02-layout.md](02-layout.md)、[03-plugin-abi.md](03-plugin-abi.md)、[04-cicd-ota.md](04-cicd-ota.md)、[06-e2e-testing.md](06-e2e-testing.md)、[07-websearch.md](07-websearch.md)、[08-multi-instance-federation.md](08-multi-instance-federation.md)、[09-mcp-hub.md](09-mcp-hub.md)、[10-skills-hub.md](10-skills-hub.md)、[11-persistence-and-caching.md](11-persistence-and-caching.md)、[12-middleware-and-observer.md](12-middleware-and-observer.md)、[13-cross-device-sync.md](13-cross-device-sync.md)、[14-protocol-translation.md](14-protocol-translation.md)。

---

## 0. 核心架构决策（D1–D15）

| # | 决策 |
| --- | --- |
| D1 | **薄宿主安全原语 + 独立插件（[ADR-0019](../adr/0019-Remove-built-in-hubs-and-yellow-pages-fetchers-w.md)）**：宿主内置模型路由与四协议兜底转换，并保留沙箱加载器、能力总线、多密钥轮换、加密存储、保格式落盘执行器（`zenpie-edit` / `SyncExecutor`）、`<data>/skills/` 安全审阅与 `zenpie-decl 1.1` 声明骨架；宿主不保留内置 MCP/Skills 运行时或黄页抓取器，官方与社区插件共用同一公开接口 |
| D2 | **9 类插件槽位（4 个核心独占 + 5 个多例扩展）**：`router`、`mcp`、`protocol`、`skills` 为核心独占槽位（全局最多激活 1 个）；`provider`、`agent`、`tools`、`middleware`、`observer` 为多例扩展槽位（可同时激活 `0..N` 个）（§1.1） |
| D3 | **全界面闭环与二维分配矩阵**：`MCP 服务` 与 `技能库` 将「页内发现黄页一键添加 + 已添加与分配二维矩阵（行 = 服务/技能，列 = 已装 AI 工具）+ 常驻直出（`static`）与按需披露（`dynamic`）」统一在桌面端闭环呈现，零手调管理接口 |
| D4 | **多密钥调度原语**：模型 `provider` 与 `mcp` 联网搜索工具共用宿主两层调度（跨源备用 + 单源多密钥轮换），支持 `random`、`round_robin`、`failover` 与 `429`/`5xx` 自动冷却（[03-plugin-abi.md §2.3](03-plugin-abi.md)） |
| D5 | **统一单二进制与双进程边界（[ADR-0020](../adr/0020-Unify-desktop-and-gateway-into-single-zenpie-binary.md)）**：全仓仅产出唯一可执行文件 `zenpie`（默认 CLI/后台服务，`--gui` 打开桌面工作台并拉起同份二进制的 `serve`）；`zenpie serve`（`zenpie-gateway` 库）绝不触碰本机 AI 工具配置目录，桌面端（`zenpie-desktop` 库）内嵌 `zenpie-agent` 运行 `skills` 与 `agent.*` 插件（§2） |
| D6 | **核心零 C 编译 + CPUI 桌面收口（[ADR-0021](../adr/0021-Use-CPUI-with-zero-C-guard.md)）**：`zenpie-core`、`zenpie-host`、`zenpie-gateway`（含 `wasmi` 与纯 Rust TLS）100% 零 C 编译（CI `CC=/bin/false` 断言）；`zenpie` 入口按白名单启用 `mimalloc`（Windows MSVC 另启用零 `cc` 的 `vc-ltl`），桌面 `gui` 特性采用纯 Rust CPU 渲染的 `cpui`（全仓零 `freetype-sys` 例外，仅 Linux 桌面放行 `wayland-backend` 日志垫片）；全仓封禁 `ring`、`aws-lc-*`、`openssl-sys`、`zstd-sys`、`libz-sys`、`bzip2-sys`、`libsqlite3-sys`、`freetype-sys` |
| D7 | **纯 Rust `tokio` HTTP 栈**：服务端用 `axum` + `hyper` + `tower`；客户端用关闭默认特性的 `reqwest` 注入纯 Rust `rustls` 提供方，统一代理、域名白名单与凭据脱敏 |
| D8 | **静态 `registry.json` 分发与权限变更确认（[ADR-0013](../adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md)）**：官方与社区插件经 [`ZenAppDev/zenpie-plugins`](https://github.com/ZenAppDev/zenpie-plugins) 及任意 GitHub 仓库分发 `.zenpie-plugin`，依靠来源绑定 URL、双 SHA-256 与安装前权限变更人工确认守门 |
| D9 | **`wasmi` Core Wasm `1.x` 稳定基线（[ADR-0002](../adr/0002-Use-wasmi-for-pure-Rust-zero-C-Wasm-plugins.md)、[ADR-0006](../adr/0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md)）**：主力运行时采用 `wasmi` 执行 `wasm32-unknown-unknown` Core Wasm（当前 ABI `1.1`，向下兼容 `1.0`）；原生动态库 `rust-dylib` 延后至 1.0 之后 |
| D10 | **最小权限、无停机重载与异常停用隔离**：Stage 0 零代码执行；`wasmi` 1M Fuel 分片 + 内存上限 + `ArcSwap` 排空重载；单插件崩溃探针自动标为异常停用，60 秒内 3 次异常退出进入全局安全模式（[03-plugin-abi.md §7](03-plugin-abi.md)） |
| D11 | **固定主骨架与声明式插件视图**：顶栏常驻 `本机 ▾ / 远程服务器 ▾` 切换器与 `⌘K/Ctrl+K` 命令面板；多例插件不进入一级侧栏，统一通过 `zenpie-decl 1.1` 类型化配置/动作/状态组件嵌入固定工作区（[02-layout.md](02-layout.md)） |
| D12 | **首批 6 款独立 `agent` 插件 + `Plan-Only` 落盘**：覆盖 `opencode`、`claude`、`codex`、`pi`、`dsh`、`zed`；插件只读探测并输出 `SyncPlan`，由宿主预览 Diff、自动备份并经 `zenpie-edit` 保格式写入与一键回滚（§5） |
| D13 | **双端口隔离与系统级密钥保护**：AI 接口（`3625`：`/v1/*`、`/mcp`）与管理接口（`3626`：`/api/v1/*`、SSE）分端口鉴权；本地凭据以 `enc:v1:` 加密落盘，远程服务器管理密钥仅存桌面端系统钥匙串（[ADR-0005](../adr/0005-Keep-node-admin-keys-in-the-OS-keyring-with-a-06.md)） |
| D14 | **克制发版、桌面原生归档与 Linux 纯 Docker 发行**：仅含 `[release]` 标记的 `main` 推送触发发布；macOS（`.dmg` + `.tar.gz`）与 Windows（`.zip`）发布统一 `zenpie` 原生包并支持纯 Rust 单二进制 OTA，Linux 仅发布多架构 Docker 镜像 `ghcr.io/zenappdev/zenpie`（[04-cicd-ota.md](04-cicd-ota.md)） |
| D15 | **本地优先持久化与后台增量刷新**：数据统一收拢在 `~/.zenpie/` 且严守单写者边界；界面首帧直读本地资产与缓存，所有远端索引/黄页/OTA 刷新一律后台 Single-Flight + `ETag` 异步执行（[11-persistence-and-caching.md](11-persistence-and-caching.md)） |

---

## 1. 9 类插件槽位与二维分配模型

### 1.1 插件槽位矩阵

全部 9 类槽位真源见 [`crates/zenpie-host/src/slot.rs`](../../crates/zenpie-host/src/slot.rs)：

| 槽位 | 基数 | 运行宿主 | 宿主原语与默认行为 | 官方参考插件（`ZenAppDev/zenpie-plugins`） |
| --- | --- | --- | --- | --- |
| `router` | `exclusive` | `zenpie serve` | **内置默认引擎**（[`crates/zenpie-core/src/router.rs`](../../crates/zenpie-core/src/router.rs)）：模型路线、别名、多候选备用与限流冷却 | `router-core`（支持智能选路与连续对话保持） |
| `mcp` | `exclusive` | `zenpie serve` | 薄宿主原语：`/mcp` 端点、按 AI 工具隔离、多密钥池、`HttpPolicy` 二次复核与有界模拟搜索循环（无内置回退） | `mcp-hub`（远程 MCP、4 源发现黄页、联网搜索与远程服务器工具，[09-mcp-hub.md](09-mcp-hub.md)） |
| `protocol` | `exclusive` | `zenpie serve` | **内置兜底转换**（[`crates/zenpie-gateway/src/gateway/protocol_codec.rs`](../../crates/zenpie-gateway/src/gateway/protocol_codec.rs)）：4 套对话格式 12 组互转；非对话接口（`/v1/embeddings`、`/v1/rerank`、`/v1/systemone`）同格式直通 | `protocol-bridge`（[14-protocol-translation.md](14-protocol-translation.md)） |
| `skills` | `exclusive` | `zenpie-agent` | 薄宿主原语：`<data>/skills/` 受管库、`skills-lock.json`、固定 40 位 commit SHA 直连下载与安全审阅、`SyncExecutor`、只读 `$ZENPIE_SKILLS/**`（无内置回退） | `skills-hub`（精选推荐、`skills.sh`/GitHub 发现与按需披露，[10-skills-hub.md](10-skills-hub.md)） |
| `provider` | `multi` | `zenpie serve` | 多密钥轮换、自动冷却、模型目录与按需配额汇总 | `provider-std` 及各家供应商插件 |
| `agent` | `multi` | `zenpie-agent` | 受限只读探测 + 四维 `SyncPlan` 生成 | `agent-{opencode,claude,codex,pi,dsh,zed}` |
| `tools` | `multi` | `zenpie serve` | 独立实用工具扩展（清理、迁移与批处理，与 `/mcp` 和请求拦截链解耦），按需渲染 `ui-decl` | 社区与官方实用工具插件 |
| `middleware` | `multi` | `zenpie serve` | 请求/响应有序洋葱拦截链，`fail_open` / `fail_closed` 故障隔离 | `middleware-redact`（[12-middleware-and-observer.md](12-middleware-and-observer.md)） |
| `observer` | `multi` | `zenpie serve` | 独立有界异步队列只读订阅脱敏事件，支持停机 `flush()` | `observer-ledger`、`observer-budget`、`observer-otel` |

### 1.2 二维分配矩阵（给哪些 AI 工具 · 常驻还是按需）

`MCP 服务`（含 `web_search` / `fetch`，见 [07-websearch.md](07-websearch.md)）与 `技能库` 在页内提供统一的「已添加与分配 | 发现黄页」切换：

- **二维开关矩阵**：行表示已添加的 MCP 服务或技能，列表示本机检测到的 AI 编程工具，支持单格即点开关与按列一键全开/全关。
- **常驻直出（`static`）与按需加载（`dynamic`）**：`static` 直接输出完整工具定义或将技能链接/拷贝到对应目录；`dynamic` 通过 `zenpie_find_tools` / `zenpie_call_tool` 或 L1→L2→L3 渐进披露降低初始上下文占用。

---

## 2. 统一单二进制、双宿主边界与远程服务器连接

```text
┌─────────────────────────── 本地电脑（macOS / Windows · zenpie --gui）───────────────────────────┐
│  ZenPie 桌面工作台（zenpie-desktop + 内嵌 zenpie-agent）                                        │
│    ├─ 顶栏切换器：[● 本机 ▾] ⇄ [🌐 远程服务器 ▾]（粘贴 zenpie://connect?... 一键配对直管）       │
│    └─ 本地加载器：skills-hub + agent.* ──▶ Diff 预览 / 备份 / 保格式落盘 ──▶ 本机 AI 编程工具   │
│               │ 本地管理接口 :3626                         │ 远程管理接口 (HTTPS + 管理密钥)     │
│               ▼                                            ▼                                    │
│  本地后台服务（zenpie serve）                  远程服务器（Docker: ghcr.io/zenappdev/zenpie）    │
│    127.0.0.1:3625 (/v1/*, /mcp)                  :3625 (/v1/*, /mcp) · :3626 (/api/v1/*)        │
│    127.0.0.1:3626 (/api/v1/*, SSE)               首启自动生成主密钥并打印 zenpie://connect 配对码│
│    router / mcp / protocol + provider / tools / middleware / observer                           │
└─────────────────────────────────────────────────────────────────────────────────────────────────┘
```

### 2.1 运行模式与 CLI 子命令

- **默认 CLI / 后台服务模式（`zenpie-gateway` 库）**：命令行默认执行无头服务与管理子命令，包括 `serve`、`stop`、`status`、`key`（`list` / `add --admin|--api` / `pair` / `remove` / `rotate`，随时签发管理密钥、AI 调用密钥与桌面端配对码）、`mcp [--profile <name>]`、`plugins`、`peers`、`sync`、`update`、`safe-mode`、`version`。`zenpie serve` 首次无头/Docker 启动时若未设置 `ZENPIE_MASTER_KEY` 且尚无密钥文件，会自动生成 `<data-dir>/master.key`（`0600`）并在尚无密钥时一次性打印包含 `zenpie://connect?...` 配对码的连接信息框。
- **桌面工作台模式（`zenpie --gui` / `zenpie-desktop` 库）**：由 `--gui`、macOS `ZenPie.app`（`LSEnvironment.ZENPIE_GUI=1`）或 Windows 资源管理器无参双击触发，通过 `std::env::current_exe()` 自动拉起本地 `zenpie serve`，并支持在顶栏无缝切换到远程 Docker 服务器直接管理模型、密钥、路由、插件、MCP 与日志（[08-multi-instance-federation.md](08-multi-instance-federation.md)）。

### 2.2 平台集成对照

| 维度 | macOS（原生桌面 + CLI） | Windows（原生桌面 + CLI） | Linux（Docker 远程服务器） |
| --- | --- | --- | --- |
| **官方发行物** | `.dmg`（`ZenPie.app`）+ `.tar.gz` | `.zip`（首次 GUI 启动免 UAC 自安装至 `%USERPROFILE%\.zenpie\bin\zenpie.exe` 并建 `--gui` 快捷方式） | 多架构镜像 `ghcr.io/zenappdev/zenpie`（`linux/amd64` + `linux/arm64`，`--no-default-features`） |
| **图形与驻留** | 纯 Rust CPU 渲染（`cpui` + `softbuffer` / `winit`，零 GPU 上下文）；菜单栏托盘与用户级自启 | 纯 Rust CPU 渲染（`cpui` + `softbuffer` / `winit`，零 GPU 上下文）；PE GUI 子系统（交互终端自动挂接控制台）+ 系统托盘与注册表自启 | 纯无头服务（零 X11/Wayland/Vulkan 依赖；源码开发构建见 [dev-environment.md](../guides/dev-environment.md)） |
| **数据根目录** | `~/.zenpie/`（`0700`，支持 `ZENPIE_HOME`） | `%USERPROFILE%\.zenpie\`（剥离 `\\?\`，支持 `ZENPIE_HOME`） | 容器挂载卷 `/data`（`ZENPIE_HOME=/data`，`0700`） |
| **本机 IPC** | Unix Domain Socket（`0600`） | 当前用户 SID Named Pipe | Unix Domain Socket（`0600`） |
| **密钥存储** | Keychain + `enc:v1:` | DPAPI / Credential Manager + `enc:v1:` | `ZENPIE_MASTER_KEY` 或 `<data-dir>/master.key`（`0600`）+ `enc:v1:` |

---

## 3. AI 工具安全落盘与双端口鉴权

- **四维编排与 `Plan-Only` 落盘**：按全局或项目组合「模型与路线、MCP 服务、技能库、`AGENTS.md` 指令规则」。6 款官方 `agent.*` 插件仅通过只读 `host-local-probe` 探测白名单路径并输出 `SyncPlan`（结构化配置编辑、受管 Markdown 区块、技能目录链接/拷贝、专属文件托管）；宿主核验白名单并备份快照，经用户确认 Diff 后由 `zenpie-edit` 保留原有注释与缩进原子写入，支持一键回滚。
- **双端口与加密体系**：AI 接口（默认 `127.0.0.1:3625`）使用 AI 调用密钥哈希鉴权并按目标工具收窄模型与 MCP 可见集；管理接口（默认 `127.0.0.1:3626`）使用 `X-Zenpie-Admin-Key` 常量时间哈希鉴权；所有已保存的上游密钥与插件机密字段均经纯 Rust AEAD + HKDF（`enc:v1:`）加密落盘，主密钥或密文损坏时严格拒绝启动（fail-closed）。

---

## 4. 技术栈与双仓库分层守门

### 4.1 纯 Rust 核心技术栈

| 领域 | 选型与边界 |
| --- | --- |
| 异步与 HTTP | `tokio` + `axum` + `hyper` + `tower`；`reqwest`（关闭默认特性，注入纯 Rust `rustls` 提供方） |
| TLS、密码学与压缩 | `rustls` + `graviola` / `rustls-graviola` + `rustls-native-certs` + `webpki-roots` + `subtle`；`tar` + `flate2` + 纯 Rust `zip`（严禁 `openssl-sys`、`aws-lc-*`、`zstd-sys`、`libz-sys`、`libsqlite3-sys`） |
| 插件沙箱 | `wasmi` Core Wasm 解释器 + [`wit/zenpie-plugin.wit`](../../wit/zenpie-plugin.wit)（无 JIT、零 C 编译） |
| 编辑与系统原语 | `zenpie-edit`（TOML / JSONC / YAML 保格式编辑与受管 Markdown 块）；`zenpie-x`（原子写盘、代理、日志、Git 同步与单二进制 OTA） |
| 桌面界面（`gui` 特性） | `cpui` + `cpui-desktop` + `cpui-icons`（纯 Rust 即时模式 CPU 渲染：`harfrust` + `skrifa` + `zeno` + `winit` + `softbuffer` + `accesskit`，自绘托盘浮层与右键菜单，无原生 OS 灰色菜单库）、`keyring` |

### 4.2 双仓库目录与架构守门（`tests/deps`）

```text
# 仓库 1：ZenAppDev/zenpie（微内核底座、1.x 契约与桌面端）
zenpie/
├── deny.toml & wit/zenpie-plugin.wit
├── crates/
│   ├── zenpie-decl/ zenpie-abi/ zenpie-api/ zenpie-plugin/ zenpie-plugin-test/  # 独立 1.x 契约与 SDK
│   ├── zenpie-client/ zenpie-edit/ zenpie-x/                                    # 管理客户端与系统原语
│   ├── zenpie-host/ zenpie-core/ zenpie-gateway/                                # 零 C 核心加载器与网关库
│   ├── zenpie-agent/ zenpie-desktop/                                            # 本机插件宿主与 #![forbid(unsafe_code)] 桌面库
│   └── zenpie/                                                                  # 唯一 [[bin]] zenpie（default=["gui"]）
├── tools/zenpie-preview/                                                        # 声明式界面离线预览工具
└── tests/{deps,e2e}/                                                            # 依赖零 C / 分层守门与端到端验收

# 仓库 2：ZenAppDev/zenpie-plugins（独立插件仓，仅依赖公开 zenpie-plugin / zenpie-decl）
zenpie-plugins/
├── core/{router-core,mcp-hub,skills-hub,protocol-bridge}/                       # 4 个核心组件插件
├── providers/*  agents/{opencode,claude,codex,pi,dsh,zed}/  middleware/*  observers/*
├── catalogs/                                                                    # 官方精选 MCP 与技能目录
└── registry.json                                                                # 静态发布索引
```

[`tests/deps`](../../tests/deps) 在 CI 常驻验证三条硬边界：① `zenpie-core`、`zenpie-host`、`zenpie-gateway` 零 C 编译零豁免；② 无头 `zenpie --no-default-features` 不引入任何图形框架且仅允许入口审计白名单；③ `zenpie-desktop` 不直接依赖 `zenpie-core`、`zenpie-gateway`、`zenpie-host`、`zenpie-plugin` 或 `zenpie`，`zenpie-gateway` 不依赖图形库与 `zenpie-agent`。

---

## 5. 关键标识约定

- **统一二进制与包格式**：可执行文件名为 `zenpie`（默认 CLI/后台服务，`--gui` 启动桌面），插件包后缀为 `.zenpie-plugin`，环境变量前缀为 `ZENPIE_`，管理鉴权头为 `X-Zenpie-Admin-Key`。AI 接口与管理接口默认端口分别为 `3625` 与 `3626`（常量真源见 [`crates/zenpie-api/src/lib.rs`](../../crates/zenpie-api/src/lib.rs)）。
- **macOS 与容器标识**：macOS Bundle ID 为 `com.zenappdev.zenpie`（`CFBundleExecutable = zenpie`，`LSEnvironment.ZENPIE_GUI = 1`，见 [`scripts/release/make_dmg.sh`](../../scripts/release/make_dmg.sh)）；Linux 官方容器镜像为 `ghcr.io/zenappdev/zenpie`（默认 `zenpie serve --headless`，见 [`Dockerfile`](../../Dockerfile)）。
