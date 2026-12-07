# zenpie 架构：微内核插件化 Agent 接入中心与模型/MCP 网关（纯 Rust）

> 状态：草案 v2（2026-12-07）。本文记录当前确定的技术架构与工程规范，待确认事项集中在 §11。
> 核心架构：**微内核宿主 + 万物皆插件**。全栈 100% 纯 Rust 实现（**零 C/C++ 代码与零 C 编译依赖**），基于 `tokio` / `hyper` 同构流式网络栈、`gpui` 原生桌面端，以及参考 Zed 的 **WebAssembly 组件 + `abi_stable` 纯 Rust 动态库双后端插件系统**；所有模型上游、路由策略、MCP、Skills 和每一家 Agent 适配器全部以独立插件交付，macOS、Windows、Linux 三平台对等设计。

## 0. 已确定的决策

**定位、微内核边界与纯 Rust 铁律**

| # | 决策 |
| --- | --- |
| D1 | **双核定位**：zenpie 是独立自研的**模型与 MCP 统一网关** + **本机通用 Agent 全维度接入中心**（统一编排模型路由、MCP、Skills 与 `AGENTS.md` 指令规则） |
| D2 | **微内核 + 万物皆插件**：宿主内核不硬编码任何具体模型厂商、路由算法、MCP 工具、技能源或具体 Agent 配置逻辑。**Upstream、Router、MCP、Skills、每个 Agent 适配器、Middleware、Observer 全部是独立插件**；官方首批内置能力只是随包预装的“第一批插件”，与社区插件使用完全相同的插件接口，无内核特权后门 |
| D3 | **每个 Agent 独立一个插件**：市面上 Agent 数量多、配置演进快（Claude Code、Codex、Cursor、Zed、Gemini CLI、Antigravity、Windsurf、OpenCode 等），每家 Agent 拆为独立插件仓库/包（如 `agent-claude-code`、`agent-codex`），初期官方提供首批种子插件，后期由社区各自独立维护与热更新，无需重发桌面端 |
| D4 | **桌面端 + 守护进程（`zenpied`）硬边界**：`zenpied` 只负责网关面（模型推理 + MCP 聚合，可无头运行在远端服务器/Docker，绝不触碰用户本机 Agent 目录）；本机 Agent 探测与配置同步全部运行在桌面端内嵌的 **`zenpie-agent` 本地宿主**中；本地与远端 `zenpied` 是同一份纯净二进制 |
| D5 | **100% 纯 Rust + 零 C 编译依赖**：全工程（HTTP、TLS、加解密、签名、压缩、存储、插件 ABI 与宿主）严禁引入任何需要 `cc` / `cmake` / NASM 编译的依赖（禁用 `ring`、`aws-lc-rs`、`openssl-sys`、`zstd-sys`、`libz-sys`、`libsqlite3-sys`），由 `cargo-deny` 与依赖测试强制拦截 |
| D6 | **HTTP 栈完全统一于 `tokio` 官方生态**：服务端用 `tokio` + `axum` + `hyper` 1.x + `tower`，客户端用自封装 `zenpie-http`（`tokio` + `hyper` 1.x + `hyper-util` + `tokio-rustls`，**不用 `reqwest`**），收发共享同一套 `http_body::Body` 流式抽象 |
| D7 | **原生桌面端**：用 `gpui`（macOS Metal / Windows DirectX / Linux Vulkan 原生 GPU 渲染）+ `gpui-component`（Apache-2.0 组件库，锁定配套版本），业务页面只调 `desktop::ui` 隔离封装层；Daemon 不提供 Web UI |

**插件系统：纯 Rust `abi_stable` + WebAssembly 双后端与加载器（参考 Zed）**

| # | 决策 |
| --- | --- |
| D8 | **运行时动态加载，永不重编宿主**：官方只发布单一、签名的微内核二进制；所有插件（含官方首批插件与社区插件）放在插件目录按需加载、独立升级，宿主升级绝不丢失插件 |
| D9 | **纯 Rust + Wasm 双执行引擎，不要 C ABI**：插件支持三种交付形态，共用 `plugin.toml` 清单——① **纯声明包**（无代码，静态配置/技能/规则包）；② **WebAssembly 组件**（`wasm32-wasip2`，`wasmtime` + `wit-bindgen`，单文件跨 macOS/Windows/Linux 通用强沙箱，社区首选，参考 Zed）；③ **纯 Rust 稳定 ABI 动态库**（`.dylib` / `.dll` / `.so`，基于 **`abi_stable` + `async_ffi`**，加载期自动校验 Rust 类型布局哈希，纯 Rust 编写，无需手写任何 C 代码或 `extern "C"` 裸指针） |
| D10 | **一套源码，双端编译（`zenpie-plugin` SDK）**：插件作者只面向 `zenpie-plugin` 编写普通异步 Rust trait；编译目标选 `wasm32-wasip2` 自动生成 WIT 组件，选原生 `cdylib` 自动生成 `abi_stable` `RootModule` 动态库（§3.3） |
| D11 | **静态清单先行与最小权限能力模型（Capabilities）**：加载任何代码前只解析 `plugin.toml`（声明导出的插件种类、ABI 版本、允许访问的域名白名单 `http_allow_hosts`、专属存储开关、Agent 受限探测路径）。宿主运行期强制拦截未声明的越权调用 |
| D12 | **分级信任与权限变更重确认**：官方签名预装插件默认受信任；第三方插件按 `(id, version, sha256, capabilities)` 确认，界面区分 **Wasm 沙箱插件** 与 **原生 Rust 动态库插件（共享进程空间，受 macOS Hardened Runtime 签名约束，高风险提示）**；插件升级若扩大权限自动退回 `unconfirmed` |
| D13 | **故障隔离与热更新**：Wasm 插件靠线性内存上限、`Store` 实例池与 Epoch 时间片中断隔离（Trap 只销毁单次实例，支持零重启热替换与彻底卸载）；Rust 动态库靠 `abi_stable` 布局核验与 `#[sabi_extern_fn]` 边界拦截 panic，采用**独立缓存副本加载 + 排空退役**（避开 macOS Apple Silicon 原地覆写 `SIGKILL/SIGBUS` 与 Windows `.dll` 文件锁，运行期不调 `dlclose`/`FreeLibrary`），辅以单插件初始化崩溃探针隔离与连续崩溃全局安全模式（§3.4） |

**声明式界面与四维通用 Agent 接入**

| # | 决策 |
| --- | --- |
| D14 | **插件不碰 UI 代码（`zenpie-decl`）**：所有种类插件的配置表单、授权引导、额度、监控面板和交互动作一律用 `zenpie-decl` 纯数据声明，由桌面端在固定插槽渲染；支持 `declVersion` 逐节点优雅降级 |
| D15 | **四维正交 Agent 同步**：对每个已安装的 `agent.*` 插件，用户可独立开关 4 项同步能力：**模型与路由网关**、**MCP 服务**、**Skills 技能集**、**`AGENTS.md` 指令规则** |
| D16 | **MCP 双模式 + Eager/Lazy 按需暴露**：支持汇聚所有 `mcp.*` 插件与上游 MCP 为单一 `/mcp` Streamable HTTP 端点（及 `zenpied mcp` stdio 桥），提供 Lazy 延迟暴露工具 Schema 以节省上下文 Token；也支持直接由 `agent.*` 插件下发目标 Agent 原生直连配置 |
| D17 | **`agent.*` 插件 `Plan-Only` 沙箱与无损编辑**：`agent.*` 插件只有白名单路径只读探测权，只输出结构化 `SyncPlan`；由宿主统一用 `zenpie-edit`（保注释/保格式改 JSONC/TOML/YAML/Env）和 `<!-- zenpie:begin/end -->` 受管区块引擎（带哈希漂移保护）原子落盘，自动备份并支持 Diff 预览与一键回滚 |

**网络、纯 Rust 密码学与三平台对等规范**

| # | 决策 |
| --- | --- |
| D18 | 推理/MCP 面（默认 `127.0.0.1:3625`）与管理面（默认 `127.0.0.1:3626`）分端口物理隔离；管理面用多设备组 HTTP header 哈希鉴权，推理/MCP 面用 API Key 哈希鉴权；Daemon 是自身数据目录唯一写入者 |
| D19 | **全栈纯 Rust 密码学**：TLS 用 `tokio-rustls` + `rustls`（`default-features = false`）+ 纯 Rust `CryptoProvider`（`rustls-graviola` 或 `RustCrypto`）；落盘加密、哈希与签名全用 `RustCrypto` / `dalek`（`aes-gcm`、`chacha20poly1305`、`hkdf`、`sha2`、`hmac`、`ed25519-dalek`） |
| D20 | **macOS · Windows · Linux 三端原生体验对等**：统一抽象目录规范、系统钥匙串/主密钥保护、用户态后台驻留（`launchd` / 当前用户无窗口进程 / `systemd --user`）、安全本机 IPC、免提权 Skills 目录链接与子进程组生命周期回收（§2.4） |

---

## 1. 万物皆插件：全景插件矩阵

宿主微内核只提供 **网络与流管道、插件加载与沙箱调度、加密存储、保格式文件执行器（`zenpie-edit`）、通用声明渲染器（`desktop::decl`）** 五项底座能力。所有业务扩展全部建立在统一的插件契约之上：

| 插件种类 | 运行宿主 | 核心职责 | 官方首批种子插件（示例） | 社区扩展方向 |
| --- | --- | --- | --- | --- |
| `upstream.*` | `zenpied` | 模型与订阅上游：OAuth/Key 鉴权、刷新、列模型、流式推理 `call`、额度查询 | `upstream.openai`、`upstream.anthropic`、`upstream.gemini`、首批订阅上游插件 | 国内外各家云厂商、私有推理集群、各类新兴订阅账号桥接 |
| `router.*` | `zenpied` | 候选模型路由策略：根据延迟、错误率、额度、会话键与请求特征选择上游候选序列 | `router.failover`（主备回退）、`router.weighted`（权重轮询）、`router.sticky`（会话亲和） | 最低成本路由、按 Prompt 复杂度分级路由、跨区域延迟自适应路由 |
| `mcp.*` | `zenpied` | MCP 工具/资源提供者与外部协议桥接：在沙箱内直接提供 MCP 能力或包装第三方 API | `mcp.http-bridge`、`mcp.stdio-bridge`、首批官方基础工具插件 | 各类 SaaS / 数据库 / 文档检索沙箱 MCP 插件（免用户装 Node/Python） |
| `skill.*` | `zenpie-agent` | Skills 技能包与动态技能源：提供标准化 `SKILL.md` 资产包，或从外部源拉取/编译技能方言 | `skill.local-library`、`skill.git-sync`、官方精选基础技能包 | 垂直领域技能包、第三方技能市场同步器、特定框架技能生成器 |
| `agent.*` | `zenpie-agent` | **单 Agent 专属接入器**（一 Agent 一插件）：探测安装状态，生成模型/MCP/Skills/指令四维 `SyncPlan` | `agent.claude-code`、`agent.codex`、`agent.cursor`、`agent.zed`、`agent.gemini`、`agent.antigravity`、`agent.opencode` | 任何新出现的 CLI / IDE / 桌面 Agent、内部自研 Agent 接入插件 |
| `middleware.*` | `zenpied` | 推理与 MCP 调用链路的请求/响应拦截：PII 脱敏、提示词注入防护、审计与参数改写 | `middleware.redact`（敏感信息打码） | 企业合规审计、自定义缓存、特定模型参数自动修补 |
| `observer.*` | `zenpied` | 只读事件订阅：推理账本、延迟指标与错误流的异步消费导出 | `observer.local-ledger` | OpenTelemetry 导出、Prometheus 指标、Webhook 预算告警 |

---

## 2. 组件架构与三平台系统集成

```
┌────────────────────────────────── 用户电脑（macOS / Windows / Linux）──────────────────────────────────┐
│                                                                                                        │
│  ┌──────────────────────────────────── ZenPie Desktop（gpui）───────────────────────────────────────┐  │
│  │ 通用 UI 层（desktop::ui ← gpui-component） · 插件声明式界面渲染器（desktop::decl ← zenpie-decl） │  │
│  │ 多实例连接与钥匙串 · 本地守护进程管理（daemonctl）                                               │  │
│  │ zenpie-agent 本地微内核：                                                                        │  │
│  │   ├─ 统一插件宿主（zenpie-host）──▶ 加载 skill.* 插件 与 各家独立 agent.* 插件（Wasm / abi_stable）│  │
│  │   ├─ 统一能力编排（Profile：模型路由源 + MCP 集合 + Skills 集合 + AGENTS.md 指令片段）           │  │
│  │   └─ 安全落盘执行器（校验 SyncPlan 路径 → 快照备份 → zenpie-edit 保格式改写 / 受管块 / 目录映射）│  │
│  └───────────┬─────────────────────────────────────────┬──────────────────────────────┬─────────────┘  │
│              │ 管理 API + SSE                          │ 管理 API + SSE               │ 无损写配置      │
│              ▼                                         │                              ▼                │
│  ┌────── zenpied（本地微内核，单一纯净二进制）───────┐ │        Claude Code / Codex / Cursor / Zed /   │
│  │ 127.0.0.1:3625（推理 /v1/* + 统一 /mcp）          │◀┼─────── Gemini / Antigravity / 社区任意 Agent  │
│  │ 127.0.0.1:3626（管理 /api/v1/* + SSE）            │ │          （直连推理端口 + /mcp 或 stdio 桥）  │
│  │ zenpie-http（tokio + hyper 1.x + 纯 Rust TLS）    │ │                                               │
│  │ zenpie-host 插件加载器（Wasm + abi_stable 动态库）│ │                                               │
│  │   └─ 运行：upstream.* / router.* / mcp.* /        │ │                                               │
│  │            middleware.* / observer.*              │ │                                               │
│  └───────────────────────────────────────────────────┘ │                                               │
└────────────────────────────────────────────────────────┼───────────────────────────────────────────────┘
                                                         │ HTTPS（反向代理终结 TLS）
                                                         ▼
                                    ┌─── zenpied（远端，同一份微内核二进制）───┐
                                    │ /v1/* + /mcp  ·  /api/v1/*               │
                                    │ 按需加载网关侧插件（默认仅开放 Wasm）    │
                                    └──────────────────────────────────────────┘
```

### 2.1 网关微内核：`zenpied`

- **协议转换与统一 IR**：内置仅保留多协议（OpenAI Chat/Responses、Anthropic Messages、Gemini）与内部强类型 IR 的无状态互转管道（未知 JSON 字段原样透传）及 MCP JSON-RPC 2.0 核心帧协议；**具体发往哪家上游（`upstream.*`）、按什么策略选路回退（`router.*`）、暴露哪些工具（`mcp.*`）、前后做什么过滤（`middleware.*`）全部由已激活插件驱动**。
- **同构流式 HTTP（`zenpie-http`）**：服务端 `axum` 与客户端 `hyper` 1.x 共享同一套 `tokio` 运行时和 `http_body::Body` 流式通道，上游 SSE 响应到下游 Agent 之间零中间缓冲。
- **管理面与安全控制通道**：`/api/v1/*` REST + `/api/v1/events` SSE（重连自带全局状态版本号校验防漏事件）；本机 CLI 子命令一律经平台安全 IPC 通道委托运行中的 `zenpied` 执行，保证数据目录单写者约束。

### 2.2 桌面端微内核：ZenPie Desktop

- **零插件硬编码界面**：插件中心、模型上游授权、路由策略参数表单、MCP 配置页、Agent 接入设置页全部根据对应插件导出的 `zenpie-decl` 数据动态渲染。
- **本地 Agent 宿主（`zenpie-agent`）**：复用同一套 `zenpie-host` 插件加载器，专门加载 `agent.*` 与 `skill.*` 插件；自身持有能力库、备份快照库与 `zenpie-edit` 保格式写入器。

### 2.3 `zenpied` 子命令

| 子命令 | 作用 |
| --- | --- |
| `zenpied serve` | 启动守护进程 |
| `zenpied mcp [--profile <name>]` | 本机 stdio 到 `/mcp` Streamable HTTP 的轻量流式桥接，兼容仅支持 stdio 的客户端 |
| `zenpied admin-header list\|add\|remove\|rotate` | 管理多设备组管理 header（明文仅创建/轮换时输出一次） |
| `zenpied plugins list\|install <pkg-or-url>\|install --dev <dir>` | 列出插件；安装 `.zenpie-plugin` 包或挂载本地开发目录（新装第三方插件默认停在 `unconfirmed`） |
| `zenpied plugins confirm <id>@<ver>\|enable <id>\|disable <id>\|reload <id>\|remove <id>` | 确认权限、启停、热重载、卸载插件 |
| `zenpied plugins pack <dir> [--sign <key>]` | 插件作者工具：校验清单，纯 Rust 打包 `.zenpie-plugin`（`.tar.gz`）并可选生成 Ed25519 签名 |
| `zenpied stop` / `zenpied safe-mode status\|clear` / `zenpied version [--json]` | 优雅排空退出、查询或解除崩溃安全模式、输出系统与 ABI 版本摘要 |

### 2.4 三平台系统集成规范（macOS · Windows · Linux 对等设计）

封装在 `zenpie-x` 与 `desktop::platform` 中，彻底屏蔽三大操作系统底层差异：

| 维度 | macOS | Windows | Linux |
| --- | --- | --- | --- |
| **图形渲染与高分屏** | Metal + CoreText（Retina 自适应） | DirectX + DirectWrite（`PerMonitorV2` DPI Manifest，RDP/虚拟机自动回退 WARP） | Vulkan + Wayland / X11 |
| **后台驻留与自启动** | 用户级 `LaunchAgent`（`~/Library/LaunchAgents/*.plist`）；关主窗驻留菜单栏 Status Bar | 当前用户会话 `HKCU\...\Run` / 用户计划任务 + `CREATE_NO_WINDOW` 拉起单一 `zenpied.exe`（零黑框、免 UAC）；关主窗驻留托盘 | `systemd --user` 服务 + StatusNotifierItem 托盘 |
| **标准目录划分** | `~/Library/Application Support/ZenPie`、`~/Library/Caches/ZenPie`、`~/Library/Logs/ZenPie` | `%LOCALAPPDATA%\ZenPie\{data,cache,logs}`（不用漫游目录；外部配置路径剥离 `\\?\` 前缀） | XDG：`~/.local/share/zenpie`、`~/.cache/zenpie`、`~/.local/state/zenpie` |
| **本机 IPC 与单实例** | Unix Domain Socket（权限 `0600`，启动前探测清理失活陈旧 socket） | Named Pipe（`\\.\pipe\zenpie-<sid>-*`，`FILE_FLAG_FIRST_PIPE_INSTANCE` + 禁远程 + 当前用户 SID DACL；唤醒配 `AllowSetForegroundWindow`） | Unix Domain Socket（`$XDG_RUNTIME_DIR/zenpie-*.sock`，权限 `0600`） |
| **主密钥与钥匙串** | Keychain（Security.framework，合并单条根主密钥 + 固定签名 Team ID，防止升级连环弹窗授权） | DPAPI（`CurrentUser` 封装主密钥文件）+ Credential Manager（单条 `< 256 B`） | Secret Service（libsecret / KWallet）或强制 `0600` 校验的 `master.key` |
| **文件原子写与升级** | 同目录写新文件 `fsync` 后 `rename` 切换新 inode（**严禁原地覆写已映射的二进制或 `.dylib`，防止 Apple Silicon 内核代码签名缓存失效触发 `SIGKILL` / `SIGBUS`**） | 全程带 `FILE_SHARE_DELETE` 打开，刷盘关句柄后退避 `rename`；升级时将运行中 `.exe` 改名为 `.exe.old` 后移入新文件，失败回滚 | 同目录临时文件 `fsync` + 原子 `rename` + 目录 `fsync` |
| **公证签名与动态加载** | 开启 **Hardened Runtime** 通过 Apple Notarization：声明 `com.apple.security.cs.allow-jit` 供 `wasmtime` JIT 使用；因 Library Validation 限制未签名第三方 `.dylib`，**macOS 社区插件默认走免签名阻碍的 Wasm 后端** | 用户态安装到 `%LOCALAPPDATA%\Programs\ZenPie`（装卸升级免 UAC），Authenticode 代码签名过 SmartScreen | AppImage / `.deb` / `.rpm` + Ed25519 更新包签名核验 |
| **本地子进程与 PATH** | 启动时解析用户 Login Shell 环境补齐 `PATH`（解决从 Dock/Finder 启动找不到 `/opt/homebrew/bin`、`~/.cargo/bin`、`uv`/`npx` 的问题）；独立进程组统一回收 | 按 `PATHEXT` 解析 `.exe`/`.cmd`，带 `CREATE_NO_WINDOW` 并绑入 `KILL_ON_JOB_CLOSE` 的 Job Object 防僵尸进程树 | 独立进程组 / `PR_SET_PDEATHSIG` 随父进程优雅清理 |
| **Skills 目录免提权映射** | 同卷免改写用 `symlink`，需方言转换用带 SHA-256 清单的受管副本 | 同卷免改写用免管理员权限的 **NTFS Junction**，需方言转换或跨卷用带哈希清单的受管副本 | 同卷免改写用 `symlink`，需方言转换用带哈希清单的受管副本 |

---

## 3. 插件 ABI 系统与运行时加载器（纯 Rust + Wasm）

### 3.1 为什么采用“Wasm 组件 + `abi_stable` 纯 Rust 动态库”双引擎

zenpie **完全不需要任何 C 代码或手写 C ABI**：

1. **WebAssembly 组件后端（`kind = "wasm"`，默认主力，参考 Zed）**：
   - 编译为 `wasm32-wasip2` 标准组件，由宿主 `wasmtime` 执行。
   - **一次编译，三端通用**：一份 `plugin.wasm`（通常几百 KB）无需重编即可在 macOS（ARM64/x64）、Windows（x64/ARM64）、Linux（glibc/musl）上直接运行，且天然绕开 macOS Gatekeeper 对未签名第三方 `.dylib` 的拦截。
   - **硬件/语言级强沙箱**：独立线性内存上限、Epoch 超时打断防死循环、零隐式文件与网络访问。
2. **纯 Rust 稳定 ABI 动态库后端（`kind = "rust-dylib"`，基于 `abi_stable` + `async_ffi`）**：
   - 面向官方内置高性能插件、企业内网私有部署或本机开发者原生调试，编译为 Rust `cdylib`（`.dylib` / `.dll` / `.so`）。
   - **100% 纯 Rust 稳定 ABI**：基于成熟的 **`abi_stable`** 框架——利用 `#[derive(StableAbi)]`、`#[sabi_trait]`、`RootModule` 和 `RString` / `RVec` / `RResult` / `RArc`，在**动态库加载瞬间自动递归校验所有结构体字段、枚举变体与虚表的方法签名内存布局**（哪怕宿主和插件用不同版本 `rustc` 编译，布局一致即可安全运行，不一致则优雅返回版本错误绝不崩溃）；`RVec` / `RString` 自带原模块析构虚表，彻底解决跨动态库内存释放问题；配合 **`async_ffi`**（`BorrowingFfiFuture`）零额外线程直接由宿主 `tokio` 轮询异步任务。

### 3.2 插件包目录结构与静态清单 `plugin.toml`

每个插件（无论官方预装还是第三方安装）都是一个遵循相同规范的独立目录或 `<id>-<version>.zenpie-plugin`（纯 Rust `.tar.gz`）包：

```text
<plugins-dir>/agent-claude-code/
├── plugin.toml              # 静态清单：加载任何代码前，宿主只读此文件
├── icon.svg                 # 可选静态图标（经 usvg 净化去脚本后渲染）
├── plugin.sig               # Ed25519 分离签名（官方预装插件必带，社区插件可选）
├── plugin.wasm              # kind = "wasm" 时的跨平台组件
├── lib/                     # kind = "rust-dylib" 时按 target triple 存放纯 Rust 动态库
│   ├── aarch64-apple-darwin/libplugin.dylib
│   ├── x86_64-pc-windows-msvc/plugin.dll
│   └── x86_64-unknown-linux-gnu/libplugin.so
├── assets/                  # 纯声明或混合插件携带的静态资产（如 SKILL.md、规则模板）
└── data/                    # 宿主挂载的专属可写目录（仅 capabilities.storage = true 时开放）
```

**`plugin.toml` 规范（参考 Zed `extension.toml`）**：

```toml
schema_version = 1
id = "agent-claude-code"                  # 唯一包 id（kebab-case，与目录名一致）
name = "Claude Code Adapter"
version = "0.2.0"
abi_version = "0.1"                       # 目标 zenpie-abi 版本
decl_version = "0.1"                      # 最低 zenpie-decl 版本
kind = "wasm"                             # "declarative" | "wasm" | "rust-dylib"
description = "Auto-discover and sync models, MCP, skills, and CLAUDE.md for Claude Code"
repository = "https://github.com/zenappdev/zenpie-plugins"

# 静态声明此包导出的所有模块；实例化后若实际注册列表不符，宿主直接报错拒绝激活
[[modules]]
kind = "agent"                            # upstream | router | mcp | skill | agent | middleware | observer
name = "claude-code"

# 最小权限能力声明：未声明的能力在宿主侧一律拒绝，权限扩大时强制要求用户重确认
[capabilities]
http_allow_hosts = []                     # upstream / mcp 插件在此列出允许访问的 HTTPS 域名白名单
storage = false                           # 是否允许读写自身 data/ 目录
agent_paths = [                           # 仅 agent.* / skill.* 插件可用：限定只读探测与 SyncPlan 允许落盘的路径范围
    "~/.claude.json",
    "~/.claude/settings.json",
    "~/.claude/CLAUDE.md",
    "~/.claude/skills/**",
    "$WORKSPACE/CLAUDE.md",
    "$WORKSPACE/.mcp.json",
    "$WORKSPACE/.claude/**",
]
probe_binaries = ["claude"]               # 仅允许宿主代查指定可执行文件的路径与版本号
```

### 3.3 统一 ABI 接口设计：`zenpie-abi` 与 `zenpie-plugin`

```
       插件源码（纯 Rust：实现 Upstream / Router / Mcp / Skill / Agent / Middleware / Observer）
                                                │
                                     crates/zenpie-plugin（SDK）
                          ┌─────────────────────┴─────────────────────┐
           target = wasm32-wasip2                            target = native cdylib
         （wit-bindgen 生成组件导出）                   （abi_stable RootModule + async_ffi 导出）
                          │                                           │
                          ▼                                           ▼
              WIT Component Canonical ABI                  Pure-Rust StableAbi Trait Layout
             （wit/zenpie-plugin.wit）                    （zenpie_abi::sabi 布局校验接口）
                          │                                           │
                          ▼                                           ▼
               wasmtime 组件宿主引擎                         abi_stable 动态库宿主引擎
                          └─────────────────────┬─────────────────────┘
                                     crates/zenpie-host（统一加载器与调度器）
```

**数据过边界与流式零拷贝机制**：

- **控制面走规范 JSON 字节**：插件元信息、设置 Schema、额度、受限视图树 `View`、路由上下文、Agent `SyncPlan` 等结构以 UTF-8 JSON 字节（Wasm `list<u8>` / `abi_stable` `RVec<u8>`）传输，`declVersion` 新增字段永远不会破坏底层 ABI 布局。
- **流式推理与 MCP 数据面走 `BodyHandle` 零拷贝直通**：宿主 `zenpie-http` 持有的 `hyper::body::Incoming` 网络流在宿主句柄表中映射为 `BodyHandle`（`u32`）。只做鉴权签名与请求头改写的 `upstream` / `middleware` 插件原样把 `BodyHandle` 交回宿主——宿主直接在底层 `hyper` 客户端流与 `axum` 响应流之间零拷贝管道直通，**流式 SSE 全程零字节拷入 Wasm 内存**；需要改写流内容的插件则通过 `body_new_pipe()` 按块异步读写。

#### 3.3.1 Track A：WebAssembly 组件契约（`wit/zenpie-plugin.wit`）

```wit
package zenpie:plugin@0.1.0;

interface types {
    type json-bytes = list<u8>;
    type body-handle = u32;
    type body-writer-handle = u32;

    enum error-code {
        needs-reauth, quota-exhausted, refused, device-unavailable,
        state-mismatch, auth-expired, invalid-input, unauthorized,
        capability-denied, timeout, unsupported, internal,
    }

    record plugin-error {
        code: error-code,
        message: string,
        retry-after-ms: option<u64>,
    }

    record http-header { name: string, value: list<u8> }

    record http-request {
        method: string,
        url: string,
        headers: list<http-header>,
        body: option<body-handle>,
        timeout-ms: option<u32>,
    }

    record http-response {
        status: u16,
        headers: list<http-header>,
        body: body-handle,
    }
}

/// 宿主注入给插件的受控基础能力
interface host {
    use types.{json-bytes, body-handle, body-writer-handle, http-request, http-response, plugin-error};

    log: func(level: u8, target: string, message: string, fields: json-bytes);
    settings: func(module-id: string, scope-id: option<string>) -> result<json-bytes, plugin-error>;
    emit: func(module-id: string, event: json-bytes);
    sleep-ms: func(ms: u64);

    // 经宿主 zenpie-http 发送，强制校验 http_allow_hosts 白名单、代理设置与凭证打码
    http-send: func(req: http-request) -> result<http-response, plugin-error>;

    // 流式 Body 资源句柄操作
    body-from-bytes: func(data: list<u8>) -> body-handle;
    body-read-chunk: func(body: body-handle, max-bytes: u32) -> result<option<list<u8>>, plugin-error>;
    body-new-pipe: func() -> tuple<body-handle, body-writer-handle>;
    body-write-chunk: func(writer: body-writer-handle, chunk: list<u8>) -> result<_, plugin-error>;
    body-finish: func(writer: body-writer-handle, err: option<plugin-error>);
    body-drop: func(body: body-handle);

    // 受 capabilities.storage 守门的专属键值/文件存储
    storage-read: func(key: string) -> result<option<list<u8>>, plugin-error>;
    storage-write: func(key: string, data: list<u8>) -> result<_, plugin-error>;
    storage-delete: func(key: string) -> result<_, plugin-error>;
}

/// 仅本地 zenpie-agent 宿主向 agent.* / skill.* 开放的受限只读探测能力
interface host-local-probe {
    use types.{json-bytes, plugin-error};

    path-exists: func(virtual-path: string) -> result<bool, plugin-error>;
    read-text-file: func(virtual-path: string, max-bytes: u32) -> result<option<string>, plugin-error>;
    list-dir: func(virtual-path: string) -> result<list<string>, plugin-error>;
    probe-binary: func(binary-name: string) -> result<option<json-bytes>, plugin-error>;
}

interface upstream {
    use types.{json-bytes, http-request, http-response, plugin-error};
    info: func(module: string) -> result<json-bytes, plugin-error>;
    authorize: func(module: string, method: string) -> result<json-bytes, plugin-error>;
    finish: func(module: string, auth-id: string, input: string) -> result<json-bytes, plugin-error>;
    refresh: func(module: string, cred: json-bytes) -> result<json-bytes, plugin-error>;
    models: func(module: string, cred: json-bytes) -> result<json-bytes, plugin-error>;
    call: func(module: string, cred: json-bytes, req: http-request) -> result<http-response, plugin-error>;
    quota: func(module: string, cred: json-bytes) -> result<json-bytes, plugin-error>;
    view: func(module: string, query: json-bytes) -> result<json-bytes, plugin-error>;
    action: func(module: string, call: json-bytes) -> result<json-bytes, plugin-error>;
}

interface router {
    use types.{json-bytes, plugin-error};
    info: func(module: string) -> result<json-bytes, plugin-error>;
    // 输入请求特征与候选健康状态快照，输出有序候选列表与回退策略
    select-candidates: func(module: string, route-ctx: json-bytes) -> result<json-bytes, plugin-error>;
    on-outcome: func(module: string, outcome: json-bytes);
}

interface mcp {
    use types.{json-bytes, plugin-error};
    info: func(module: string) -> result<json-bytes, plugin-error>;
    list-tools: func(module: string, ctx: json-bytes) -> result<json-bytes, plugin-error>;
    call-tool: func(module: string, ctx: json-bytes, tool: string, args: json-bytes) -> result<json-bytes, plugin-error>;
    list-resources: func(module: string, ctx: json-bytes) -> result<json-bytes, plugin-error>;
    read-resource: func(module: string, ctx: json-bytes, uri: string) -> result<json-bytes, plugin-error>;
}

interface middleware {
    use types.{json-bytes, http-request, http-response, plugin-error};
    info: func(module: string) -> result<json-bytes, plugin-error>;
    on-request: func(module: string, ctx: json-bytes, req: http-request) -> result<http-request, plugin-error>;
    on-response: func(module: string, ctx: json-bytes, resp: http-response) -> result<http-response, plugin-error>;
}

interface observer {
    use types.{json-bytes, plugin-error};
    info: func(module: string) -> result<json-bytes, plugin-error>;
    on-events: func(module: string, batch: json-bytes) -> result<_, plugin-error>;
}

interface skill {
    use types.{json-bytes, plugin-error};
    info: func(module: string) -> result<json-bytes, plugin-error>;
    list-skills: func(module: string) -> result<json-bytes, plugin-error>;
    load-skill: func(module: string, skill-id: string) -> result<json-bytes, plugin-error>;
}

interface agent {
    use types.{json-bytes, plugin-error};
    info: func(module: string) -> result<json-bytes, plugin-error>;
    detect: func(module: string) -> result<json-bytes, plugin-error>;
    plan-sync: func(module: string, input: json-bytes) -> result<json-bytes, plugin-error>;
    plan-unsync: func(module: string, input: json-bytes) -> result<json-bytes, plugin-error>;
}

world gateway-plugin {
    import host;
    export upstream;
    export router;
    export mcp;
    export middleware;
    export observer;
}

world local-plugin {
    import host;
    import host-local-probe;
    export skill;
    export agent;
}
```

#### 3.3.2 Track B：纯 Rust 稳定 ABI 动态库契约（`zenpie-abi::sabi`）

使用纯 Rust 的 `abi_stable` + `async_ffi`，**零手写 C 头文件或裸指针算术**：

- **自动递归布局校验**：加载动态库时调用 `ZenpieRootModule_Ref::load_from_file(path)`，`abi_stable` 自动比对宿主与插件两侧整棵类型树（`StableAbi` 类型指纹、对齐、大小、枚举判别式和 trait 虚表），任何不兼容在加载期直接返回 `LibraryError`，杜绝内存错位崩溃。
- **向后兼容扩展（Prefix Types）**：`ZenpieRootModule` 标 `#[sabi(kind(Prefix(prefix_ref = ZenpieRootModule_Ref)))]`，次版本在末尾追加新能力字段时旧版插件无需重编直接兼容。
- **跨库内存与 Panic 安全**：统一使用 `RStr`、`RString`、`RVec<u8>`、`RResult<T, RPluginError>`、`ROption<T>`；所有导出函数标 `#[sabi_extern_fn]`，自动在插件边界内捕获 Rust panic 并转换为错误，绝不跨动态库边界栈展开；宿主能力通过 `SabiHost_TO<'static, RArc<()>>` trait 对象反向注入插件，无需反向链接宿主可执行文件符号。

```rust
// crate zenpie-abi::sabi（100% 纯 Rust 稳定 ABI 定义示意）
use abi_stable::{
    library::RootModule,
    sabi_trait,
    sabi_types::VersionStrings,
    std_types::{RArc, RBox, ROption, RResult, RSlice, RStr, RString, RVec},
    StableAbi,
};
use async_ffi::BorrowingFfiFuture;

#[repr(C)]
#[derive(StableAbi)]
pub struct RPluginError {
    pub code: u16,
    pub message: RString,
    pub retry_after_ms: ROption<u64>,
}

/// 宿主通过 abi_stable 安全注入给动态库插件的能力对象
#[sabi_trait]
pub trait SabiHost: Send + Sync + 'static {
    fn log(&self, level: u8, target: RStr<'_>, message: RStr<'_>, fields_json: RSlice<'_, u8>);
    fn settings(&self, module: RStr<'_>, scope: ROption<RStr<'_>>) -> RResult<RVec<u8>, RPluginError>;
    fn emit(&self, module: RStr<'_>, event_json: RSlice<'_, u8>);
    fn sleep_ms(&self, ms: u64) -> BorrowingFfiFuture<'_, ()>;
    fn http_send(&self, req: RHttpRequest) -> BorrowingFfiFuture<'_, RResult<RHttpResponse, RPluginError>>;
    // 以及 body_* / storage_* / local_probe_* 等同构方法
}

/// 插件导出的模块实例（Upstream / Router / Mcp / Skill / Agent 等均通过 #[sabi_trait] 定义）
#[sabi_trait]
pub trait SabiPluginInstance: Send + Sync + 'static {
    fn registered_modules(&self) -> RVec<RModuleDescriptor>;
    fn call_upstream<'a>(
        &'a self,
        module: RStr<'a>,
        cred_json: RSlice<'a, u8>,
        req: RHttpRequest,
    ) -> BorrowingFfiFuture<'a, RResult<RHttpResponse, RPluginError>>;
    fn select_route<'a>(
        &'a self,
        module: RStr<'a>,
        ctx_json: RSlice<'a, u8>,
    ) -> BorrowingFfiFuture<'a, RResult<RVec<u8>, RPluginError>>;
    fn call_mcp_tool<'a>(
        &'a self,
        module: RStr<'a>,
        ctx_json: RSlice<'a, u8>,
        tool: RStr<'a>,
        args_json: RSlice<'a, u8>,
    ) -> BorrowingFfiFuture<'a, RResult<RVec<u8>, RPluginError>>;
    fn plan_agent_sync<'a>(
        &'a self,
        module: RStr<'a>,
        input_json: RSlice<'a, u8>,
    ) -> BorrowingFfiFuture<'a, RResult<RVec<u8>, RPluginError>>;
    // 其余 info / authorize / finish / refresh / view / action / skill / middleware / observer 方法同构
}

#[repr(C)]
#[derive(StableAbi)]
#[sabi(kind(Prefix(prefix_ref = ZenpieRootModule_Ref)))]
#[sabi(missing_field(panic))]
pub struct ZenpieRootModule {
    #[sabi(last_prefix_field)]
    pub instantiate: extern "C" fn(
        host: SabiHost_TO<'static, RArc<()>>,
    ) -> RResult<SabiPluginInstance_TO<'static, RBox<()>>, RPluginError>,
}

impl RootModule for ZenpieRootModule_Ref {
    abi_stable::declare_root_module_statics! { ZenpieRootModule_Ref }
    const BASE_NAME: &'static str = "zenpie_plugin";
    const NAME: &'static str = "zenpie_plugin";
    const VERSION_STRINGS: VersionStrings = abi_stable::package_version_strings!();
}
```

#### 3.3.3 插件作者统一 SDK：`zenpie-plugin`

无论是写 `upstream`、`router`、`mcp` 还是写某个社区 `agent` 插件，作者只需依赖 `zenpie-plugin`，完全感知不到底层是 WIT 还是 `abi_stable`：

```rust
// 示例：独立插件 zenpie-plugin-agent-codex 的 src/lib.rs
use zenpie_plugin::prelude::*;

pub struct CodexAgent {
    host: LocalHostHandle,
}

impl AgentPlugin for CodexAgent {
    fn info(&self) -> decl::AgentAdapterInfo {
        decl::AgentAdapterInfo::new("codex", "OpenAI Codex CLI")
            .supports([Dimension::Model, Dimension::Mcp, Dimension::Skills, Dimension::Instructions])
    }

    fn detect<'a>(&'a self) -> BoxFuture<'a, Result<AgentDetection, Error>> {
        Box::pin(async move {
            let bin = self.host.probe_binary("codex").await?;
            let has_cfg = self.host.path_exists("~/.codex/config.toml").await?;
            Ok(AgentDetection { installed: bin.is_some() || has_cfg, binary: bin })
        })
    }

    fn plan_sync<'a>(&'a self, input: &'a AgentSyncInput) -> BoxFuture<'a, Result<SyncPlan, Error>> {
        Box::pin(async move {
            let mut plan = SyncPlan::new();
            // 1. 模型网关写入 ~/.codex/config.toml（由宿主 zenpie-edit 保注释、保格式执行）
            if let Some(model_cfg) = &input.model {
                plan.edit_toml("~/.codex/config.toml", |t| {
                    t.set("model_provider", "zenpie");
                    t.set("model_providers.zenpie.base_url", &model_cfg.base_url);
                    t.set("model_providers.zenpie.env_key", "ZENPIE_API_KEY");
                });
            }
            // 2. MCP、Skills 目录与 ~/.codex/AGENTS.md 受管区块同步同理加入 plan
            Ok(plan)
        })
    }
}

zenpie_plugin::export_plugin! {
    fn register(r: &mut Registrar) {
        r.agent("codex", |host| Ok(Box::new(CodexAgent { host })));
    }
}
```

### 3.4 加载器（Loader）与 7 阶段生命周期（`zenpie-host::loader`）

```
[1. 静态扫描] ──▶ [2. 签名与权限守门] ──▶ [3. 产物准备与缓存] ──▶ [4. 布局核验与作用域实例化]
  只解析 plugin.toml   官方签名包直接放行       Wasm: 自管 .cwasm 缓存    Wasm: StorePool + 内存/时间片限制
  计算联合 SHA-256     社区包核对确认与能力集   Dylib: 复制新 inode 副本  Dylib: abi_stable 自动校验类型布局
  零代码执行！         权限扩大自动退回待确认                             核对实际导出模块 == plugin.toml
                                                                                  │
     ┌────────────────────────────────────────────────────────────────────────────┘
     ▼
[5. 运行期隔离执行] ──▶ [6. 热更新与排空退役] ──────────────────▶ [7. 单插件隔离探针与安全模式]
  强制拦截越权域名/路径   Wasm: 原子切流，排空后 100% 释放内存      加载前写探针：初始化崩则下次精准隔离该插件
  BodyHandle 零拷贝流     Dylib: 切流排空后析构实例，保留库至退出   连续 3 次 60s 内异常退出进全局安全模式
```

1. **零 C 依赖预编译与独立缓存副本（阶段 3）**：
   - **Wasm 预编译**：关闭 `wasmtime` 内置会引入 `zstd-sys` C 编译的 `cache` 特性，由 `zenpie-host` 直接调用 `Engine::precompile_component` 将 `.wasm` 预编译为 `<cache-dir>/wasm/<sha256>.cwasm`，二次启动加载耗时 `< 5 ms`。
   - **动态库独立缓存副本**：加载 `rust-dylib` 前，先校验哈希并复制到 `<cache-dir>/dylib/<id>-<sha256>-<gen>.{dylib,dll,so}` 全新文件节点再加载——**一举解决 macOS Apple Silicon 原地覆盖运行中 `.dylib` 触发内核代码签名强杀（`SIGKILL`/`SIGBUS`）以及 Windows `.dll` 文件被内核锁死无法升级卸载的两大跨平台难题**。
2. **并发实例池与防死循环（阶段 4–5）**：
   - Wasm 插件采用轻量 `StorePool`（基于预编译 `InstancePre`，按请求借用独立 `Store`，默认内存上限 64 MB，挂接 Epoch 超时中断）：某次请求 panic 或死循环触发 `Trap` 时只销毁该 `Store`，绝不拖垮同插件其他并发流。
   - 不能随前端请求断开而半途中断的操作（OAuth `refresh` single-flight、`finish` 换取凭证、Agent 配置原子回滚）一律由宿主 `spawn` 独立完成，拿到新凭证先加密落盘再返回。
3. **热重载与动态库安全退役（阶段 6）**：
   - **Wasm 插件与纯声明插件**：支持完全零重启热安装、热升级、热重载（`zenpied plugins reload <id>`）与彻底卸载释放内存。
   - **Rust 动态库插件**：停用、升级或卸载时，路由表切走并等待在途流排空后释放 `SabiPluginInstance_TO` 业务对象，但**故意保留底层动态库句柄至进程退出，不调用 `dlclose` / `FreeLibrary`**（规避线程本地存储 TLS 析构器悬垂崩溃），磁盘原目录文件因缓存副本机制可立即删改。
4. **单插件崩溃隔离 + 全局安全模式（阶段 7）**：
   - 加载每个 `rust-dylib` 前写 `loading-plugin.marker`，若初始化段错误导致进程秒退，下次启动精准将该插件置为 `quarantined` 跳过加载，不影响官方与其余正常插件；若启动 60 秒内仍连续崩溃 3 次，自动以全局 `safeMode` 启动（仅启动微内核管理面，供桌面端一键排障）。

---

## 4. 插件与桌面端：声明式界面（`zenpie-decl`）

- **统一插槽渲染**：桌面端不为任何具体 Upstream、Router、MCP、Skill 或 Agent 写死专属页面。插件卡片、权限确认摘要、订阅授权框、路由器策略参数编辑器、MCP 设置、Agent 专项配置与监控面板全部由 `desktop::decl` 根据 `zenpie-decl` 数据在固定插槽内渲染。
- **受限视图树（`View`）与动作回路（`Action`）**：提供 `Section`、`Text`、`KeyValue`、`Table`、`Meter`、`Chart`、`Badge`、`Button`、`Form`、`Link`（仅允许 `https://`，打开前展示 punycode 真实域名确认）固定组件集；严格限制 SVG 图标（≤ 32 KB，经 `usvg` 清洗去脚本）、节点数（≤ 300）、嵌套深度（≤ 6）和事件推送频率（≤ 4 次/秒，未打开面板只标脏不发请求）。
- **防伪造与优雅降级**：第三方插件内容始终框定在带来源与沙箱等级徽标的边框内；权限确认、管理密钥、Agent 配置 Diff 审批永远是系统原生界面。`zenpie-decl` 所有枚举带 `#[non_exhaustive]` 与 `Unknown` 分支，旧桌面端遇到高版本插件的新节点仅局部提示升级，绝不整页报错。

---

## 5. 通用 Agent 接入中心：四维编排与 `Plan-Only` 安全落盘

### 5.1 统一能力编排（Profile）

用户在桌面端将已装插件提供的能力组合成 **Global Profile**（全局默认）或 **Project Profile**（工作区级覆盖）：

1. **模型与路由**：选择目标 `zenpied` 实例以及由 `upstream.*` + `router.*` 插件暴露的模型或路由组。
2. **MCP 集合**：选择由 `mcp.*` 插件提供的服务；可配置走 **`zenpied` `/mcp` 统一聚合端点**（支持 **Eager / Lazy 按需工具 Schema 暴露**，避免几十个工具撑爆上下文窗口，第三方密钥集中加密保存在网关），或按需选择**原生直连下发**。
3. **Skills 技能集**：从 `skill.*` 插件提供的技能库中勾选要投递到目标 Agent 的技能。
4. **`AGENTS.md` 指令规则集**：组合全局规范与项目规则片段，准备投递到各家 Agent 对应的指令文件（`AGENTS.md`、`CLAUDE.md`、`GEMINI.md`、`.cursor/rules/*.mdc` 等）。

### 5.2 独立 `agent.*` 插件与宿主无损执行器协作

每家 Agent 对应一个独立的 `agent.<name>` 插件。为保证哪怕安装了社区编写的 `agent.*` 插件也绝不会损坏用户硬盘或窃取隐私，严格实行 **`Plan-Only` 职责分离**：

1. **受限只读探测**：`agent.*` 插件只能通过 `host-local-probe` 查询自己在 `plugin.toml` 中声明并经用户确认过的 `agent_paths` 与 `probe_binaries`，拿不到其他目录或系统钥匙串。
2. **产出 `SyncPlan` 数据**：插件根据当前 Profile 计算出结构化同步计划，仅包含四类安全原语：
   - `EditStructured`（指定 JSON / JSONC / TOML / YAML / Env 文件与键值变更路径）→ 由宿主 **`zenpie-edit`** 执行 CST / 行级保格式修改，100% 保留用户原有注释、缩进、键顺序、BOM 与换行符。
   - `EditManagedMarkdown`（指定 Markdown 文件与受管块 ID）→ 由宿主受管块引擎只更新 `<!-- zenpie:begin ... sha256="..." -->` 与 `<!-- zenpie:end -->` 之间内容；若检测到块内文本被用户手改过（哈希漂移），暂停自动覆盖并弹出合并对比。
   - `SyncSkill`（指定技能源与目标目录及可选 Frontmatter 方言补丁）→ 由宿主跨平台映射器建立符号链接 / NTFS Junction，或写入带 SHA-256 清单的受管副本（更新/解绑前校验哈希，绝不误删用户手改文件）。
   - `ManageOwnedFile`（仅限在插件受管子目录下维护 zenpie 专属独立规则文件）。
3. **路径白名单复核、快照备份与一键回滚**：宿主核验 `SyncPlan` 中每条路径合法后，先自动备份原文件到 `<data>/backups/<timestamp>-<agent>/`，支持界面预览完整 Diff 再应用，随时可一键还原或干净解绑。

---

## 6. 通信、鉴权与纯 Rust 密钥体系

- **双监听平面隔离**：
  - **推理与 MCP 面**（默认 `127.0.0.1:3625`）：`/v1/*` 各模型协议路径 + `/mcp`（Streamable HTTP）+ `/healthz`，使用 `Authorization: Bearer <api-key>` 认证（只存 SHA-256 哈希，支持按模型范围与 MCP Profile 收窄权限，绑定签发设备组）。
  - **管理面**（默认 `127.0.0.1:3626`）：`/api/v1/*` REST（实例握手、插件安装/确认/热重载、路由组、MCP 编排、账号授权、用量查询）+ `/api/v1/events` SSE + `/healthz`，使用 `X-Zenpie-Admin-Key` 多设备组哈希认证（纯 Rust `subtle` 常量时间比较）。
- **纯 Rust 加密落盘（`enc:v1:`）**：所有上游凭证、插件 `secret` 设置和 MCP 密钥统一由宿主用纯 Rust `aes-gcm`（AES-256-GCM）+ `hkdf` 加密存储；根主密钥按平台优先从 `ZENPIE_MASTER_KEY` 环境变量、macOS Keychain、Windows DPAPI 或 Linux Secret Service / `0600` 密钥文件加载。鉴权状态文件读取失败一律拒绝启动（失败关闭）。

---

## 7. 纯 Rust 技术栈（零 C 编译规范）

| 领域 | 技术选型 | 纯 Rust / 零 C 编译约束说明 |
| --- | --- | --- |
| 异步运行时 | `tokio`（多线程） | 宿主持有；跨 `abi_stable` 动态库通过 `async_ffi` 直接轮询 |
| HTTP 服务端 | `axum` + `hyper` 1.x + `tower` | `tokio` 官方服务端栈 |
| HTTP 客户端 | 自封装 `zenpie-http`：`tokio` + `hyper` 1.x + `hyper-util` + `http-body-util` + `tokio-rustls` | **不用 `reqwest`**；与 `axum` 共享 `http_body::Body` 实现流式零适配直通 |
| TLS | `tokio-rustls` + `rustls`（`default-features = false`）+ **`rustls-graviola`**（或 `RustCrypto` Provider）+ `rustls-native-certs` + `webpki-roots` | **严禁启用 `ring`、`aws-lc-rs` 或 OpenSSL**；纯 `rustc` 编译，兼容系统证书与企业自定义 CA |
| 加解密、哈希与签名 | `aes-gcm`、`chacha20poly1305`、`hkdf`、`sha2`、`hmac`、`ed25519-dalek`、`subtle`、`getrandom` | 全套 **RustCrypto / dalek 纯 Rust 实现**，零 C/汇编构建脚本 |
| 归档与压缩 | `tar` + `flate2`（纯 Rust `miniz_oxide` / `zlib-rs` 后端） | **禁止引入 `zstd-sys`、`libz-sys`、`bzip2-sys`** |
| Wasm 插件引擎 | `wasmtime`（`default-features = false`，开启 `runtime`、`cranelift`、`component-model`、`async`）+ `wit-bindgen` | **显式关闭会拉入 `zstd-sys` 的内置 `cache` 特性**，宿主自管 `.cwasm` 预编译缓存 |
| 纯 Rust 动态库 ABI | **`abi_stable`** + **`async_ffi`** + `libloading` | 100% 纯 Rust 类型布局自动核验、安全容器与异步 Future 跨库调用，**零 C 代码** |
| 保格式编辑 | `toml_edit`、JSONC CST 解析编辑器、纯 Rust 行级 YAML 键值编辑器、Markdown 受管块编辑器 | 封装在 `zenpie-edit`，完整保留注释、缩进、BOM 与换行风格 |
| 系统原语与存储 | `tempfile`、`fs4`、`dunce`、各平台原生系统 API 绑定（不编译第三方 C 源码） | 封装在 `zenpie-x`；状态与账本用纯 Rust 分片文件存储，不引 `libsqlite3-sys` |
| 桌面 UI 与集成 | `gpui-component`（锁定 `gpui`）、`tray-icon`、`muda`、`keyring`、`cargo-packager`、`usvg`/`resvg` | 业务代码只调 `desktop::ui` 与 `desktop::platform` |
| 测试与供应链守门 | `cargo-nextest`、`insta`、`cargo-deny`、`cargo auditable` | macOS / Windows / Linux 三平台 CI 实跑测试与 `clippy`，强制封禁 C 编译构建依赖 |

---

## 8. 仓库布局（建议）

```
zenpie/                             # Cargo workspace：微内核宿主 + 插件契约 + 官方首批种子插件
├── rust-toolchain.toml
├── Cargo.toml
├── deny.toml                       # cargo-deny：许可证核验 + 封禁 ring/aws-lc-sys/openssl-sys/zstd-sys/cc 等
├── wit/
│   └── zenpie-plugin.wit           # WebAssembly 组件模型插件契约真源
├── crates/
│   ├── zenpie-decl/                # 独立发版：插件界面与 SyncPlan 纯数据声明（只依赖 serde）
│   ├── zenpie-abi/                 # 独立发版：WIT 绑定与 abi_stable 纯 Rust 动态库契约定义
│   ├── zenpie-plugin/              # 独立发版：插件作者纯 Rust SDK（一套源码可编 wasm32-wasip2 与 rust-dylib）
│   ├── zenpie-plugin-test/         # 独立发版：插件一致性测试套件、假宿主、越权/阻塞检测、dump_decl
│   ├── zenpie-api/                 # 管理 API 请求/响应与 SSE 事件契约（引用 zenpie-decl）
│   ├── zenpie-http/                # 基于 tokio + hyper 1.x + tokio-rustls（纯 Rust TLS）的流式 HTTP 客户端
│   ├── zenpie-client/              # 管理 API 客户端（基于 zenpie-http，桌面端与 CLI 共用）
│   ├── zenpie-edit/                # 保格式配置编辑器（JSONC / TOML / YAML / Env / Markdown 受管块）
│   ├── zenpie-x/                   # 三平台系统原语（原子写、纯 Rust 加密封装、钥匙串/DPAPI、IPC、子进程组）
│   ├── zenpie-host/                # 统一插件加载器与沙箱调度（wasmtime 实例池 + abi_stable 缓存副本加载）
│   ├── zenpie-core/                # 网关微内核：多协议 IR 管道、MCP 协议帧与 Eager/Lazy 调度器、账本与存储
│   ├── zenpied/                    # 守护进程二进制入口与子命令
│   ├── zenpie-agent/               # 本地 Agent 接入微内核（Profile 编排、加载 agent.*/skill.*、执行 SyncPlan）
│   └── desktop/                    # 桌面端微内核（gpui + desktop::ui + desktop::decl 通用渲染器）
├── plugins/                        # 官方首批种子插件（全部只依赖 zenpie-plugin，无内核后门，后期可拆独立仓库）
│   ├── upstream-std/               # 标准 OpenAI / Anthropic / Gemini API 上游插件
│   ├── router-core/                # failover / weighted / sticky 首批路由策略插件
│   ├── mcp-bridges/                # HTTP / stdio MCP 桥接与官方基础工具插件
│   ├── skill-library/              # 本地技能库与 Git 技能源插件
│   ├── agent-claude-code/          # Claude Code 独立接入插件
│   ├── agent-codex/                # Codex 独立接入插件
│   ├── agent-cursor/               # Cursor 独立接入插件
│   ├── agent-zed/                  # Zed 独立接入插件
│   └── agent-gemini/               # Gemini CLI / Antigravity 独立接入插件
├── tools/zenpie-preview/           # 插件声明界面离线预览工具（mock 数据）
├── tests/
│   ├── deps/                       # cargo metadata 依赖边界与“零 C 编译依赖 / 插件零内核特权”守门测试
│   └── e2e/                        # Wasm + abi_stable 双后端加载、热重载、崩溃隔离与四维同步端到端测试
├── build/                          # 官方 Dockerfile 与三平台打包配置
└── docs/
```

**自动化架构守门规则（`tests/deps` 基于 `cargo metadata` 强制执行）**：

1. **零 C 编译守门**：`zenpied`、`zenpie-core`、`zenpie-http`、`zenpie-host`、`zenpie-agent`、`zenpie-plugin` 及 `plugins/*` 的依赖树中**严禁出现 `cc`、`cmake`、`ring`、`aws-lc-sys`、`openssl-sys`、`zstd-sys`、`libz-sys`、`bzip2-sys`、`libsqlite3-sys`**。
2. **万物皆插件无特权守门**：`plugins/*` 下的所有官方首批插件**只能依赖 `zenpie-plugin` 与 `zenpie-decl`**，严禁依赖 `zenpie-core`、`zenpie-host`、`zenpie-agent` 或 `desktop` 内部模块——从编译层面保证官方插件与社区插件地位完全平等。
3. **前后端解耦守门**：`desktop` UI 层不依赖 `zenpie-core`、`zenpied`、`zenpie-plugin`；`zenpie-core` 与 `zenpied` 不依赖 `desktop`、`gpui`、`gpui-component` 和 `zenpie-agent`。

---

## 9. 风险与验证

| 风险 | 对策 / 验证方式 |
| --- | --- |
| 纯 Rust TLS 后端对各类商业上游与企业自签 CA 的兼容性 | M0 用 `rustls`（`default-features = false`）+ `rustls-graviola`（及 `RustCrypto` 备选）实测主流模型 API 与企业代理握手及并发吞吐，`tests/deps` 校验零 `cc` |
| 微内核全插件化后的流式推理附加延迟 | `router.*` 选路走内存级快照，`upstream.*` 走 `BodyHandle` 零拷贝直通 + `.cwasm` 预编译缓存；M0 压测全插件链路附加开销（目标 `< 1 ms`） |
| macOS Hardened Runtime 公证对 JIT 与第三方 `.dylib` 的限制 | 桌面端与本地安装包签名携带 `com.apple.security.cs.allow-jit` 并通过 Apple Notarization 实测；社区跨平台分发默认统一走 `.wasm`，不受 macOS Library Validation 阻碍 |
| 各家 Agent 版本升级频繁导致配置结构变化 | 每个 Agent 独立一个轻量 Wasm 插件，配置格式变了只需单独热更新对应 `agent-*` 插件包（几十 KB），无需发版宿主；`zenpie-edit` + 受管块哈希校验 + 快照备份保证零数据丢失 |
| `gpui` 在不同系统窗口环境（macOS Retina、Windows RDP、Linux Wayland）的表现 | 锁死 `gpui-component` 版本并隔离在 `desktop::ui`；M0 在三平台实机与远程桌面/虚拟机环境逐一跑通验证 |

---

## 10. 分期

| 阶段 | 内容 | 完成标准 |
| --- | --- | --- |
| M0 微内核与双插件引擎验证 | ① **零 C 编译底座**：`zenpie-http`（`tokio` + `hyper` 1.x + 纯 Rust TLS）与 `tests/deps` 零 `cc` 守门通过；② **`zenpie-abi` + `zenpie-host` 原型**：同一份插件源码同时编出 `plugin.wasm` 与 `abi_stable` 动态库（`.dylib`/`.dll`/`.so`），跑通静态清单解析、能力白名单拦截、`BodyHandle` 零拷贝流直通、独立缓存副本热重载与异常隔离；③ `gpui-component` 在 macOS / Windows / Linux 跑通外壳、托盘/菜单栏、安全 IPC 与 `zenpie-decl` 面板渲染 | 三平台实测截图；`cargo tree` 确认核心与插件零 `cc`；Wasm `.cwasm` 加载耗时 `< 5 ms`、流式转发附加延迟 `< 1 ms`；macOS 公证与 Windows/Linux 热替换零报错 |
| M1 网关微内核 + 首批网关插件 | `zenpied` 多协议 IR 核心、MCP 聚合协议核（`/mcp` + `zenpied mcp` stdio 桥 + Eager/Lazy 调度）、双平面鉴权与纯 Rust `aes-gcm` 主密钥体系、7 阶段插件加载器；首批官方插件：`upstream-std`、首个订阅 `upstream` 插件、`router-core`、`mcp-bridges` | 微内核不带插件时为空壳管理面；装入首批网关插件后模型流式推理、路由回退与 `/mcp` 工具调用全通；越权拦截、死循环超时与崩溃隔离测试全绿 |
| M2 桌面端 + Agent 接入微内核 + 首批 Agent 插件 | 桌面端主界面、`daemonctl` 三平台后台托管与平滑回滚升级；`zenpie-agent` 与 `zenpie-edit`（保格式编辑、受管区块、免提权目录映射、快照回滚）；首批独立 Agent 插件（`agent-claude-code`、`agent-codex`、`agent-cursor`、`agent-zed`、`agent-gemini`）与 `skill-library` 插件；`zenpie-preview` | 用户在 macOS / Windows / Linux 安装桌面端后，即可通过插件完成订阅授权，并将模型、MCP、Skills、`AGENTS.md` 四维无损同步至各家 Agent，支持 Diff 预览与一键还原 |
| M3 多实例与开放社区插件生态 | 多实例并发管理与跨实例切换；插件在线安装/更新、纯 Rust Ed25519 签名工具链与社区插件开发模板仓库；受限视图完整组件集与跨版本降级测试；`apiVersion`、`abiVersion`、`declVersion` 定版 `1.0` | 同时管理本地与多个远端实例；社区开发者不拉取主仓库源码，仅凭 `zenpie-plugin` 即可在数分钟内开发、预览并发布一个新的 `agent-*` 或 `mcp-*` / `upstream-*` 插件 |
| M4 生态深化 | 开放更多高级 `middleware.*`、`observer.*`、`router.*` 与远程技能源插件；按社区反馈迭代插件索引与协作机制 | — |

---

## 11. 待决策事项

1. **命名与标识**：暂用 `zenpied`（Daemon）、ZenPie Desktop、插件包后缀 `.zenpie-plugin`、环境变量前缀 `ZENPIE_`、管理 header `X-Zenpie-Admin-Key`、默认端口 `3625` / `3626`（dev `3635` / `3636`），bundle id 建议 `io.github.zenappdev.zenpie`（dev 加 `.dev`）。
2. **官方首批种子插件的仓库组织**：开发期（M0–M2）放在主仓库 `plugins/*` 下统一用 `tests/deps` 守住“只依赖 `zenpie-plugin`”，M3 `abiVersion 1.0` 定版后是否将各 `agent-*` 插件拆到独立 GitHub 仓库交由社区 PR 维护。
3. **首批官方覆盖的 `agent-*` 插件名单**：建议 M2 首批提供 `claude-code`、`codex`、`cursor`、`zed`、`gemini`（含 Antigravity）、`opencode`；是否首期加入 `windsurf`、`cline`、`github-copilot`。
4. **社区插件索引机制**：初期支持直接从 URL / GitHub Releases 导入 `.zenpie-plugin`，是否同步建立一个类似 Zed `extensions` 的官方精选插件索引仓库（自动构建 Wasm 并附加签名）。
5. **远端无头实例的默认后端策略**：建议官方 Docker 镜像默认只启用 `declarative` 与 `wasm` 沙箱插件（`--allow-dylib-plugins=false`），需加载 `abi_stable` 原生动态库时显式开启。
