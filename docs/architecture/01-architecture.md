# zenpie 架构：微内核插件加载器与通用 Agent 接入中心（纯 Rust）

> 状态：v15（2026-12-10，统一单二进制 `zenpie` 与三 crate 分层见 [ADR-0020](../adr/0020-Unify-desktop-and-gateway-into-single-zenpie-binary.md)，纯插件化宿主瘦身、多源黄页下沉与混合 WebSearch 见 [ADR-0019](../adr/0019-Remove-built-in-hubs-and-yellow-pages-fetchers-w.md)），决策状态见 §11。配套详细规范见 [docs/INDEX.md](../INDEX.md)（桌面布局 [02-layout.md](02-layout.md)、插件 ABI [03-plugin-abi.md](03-plugin-abi.md)、CI/CD 与 OTA [04-cicd-ota.md](04-cicd-ota.md)、E2E [06-e2e-testing.md](06-e2e-testing.md)、MCP Hub [09-mcp-hub.md](09-mcp-hub.md)、Skills Hub [10-skills-hub.md](10-skills-hub.md)、持久化与缓存 [11-persistence-and-caching.md](11-persistence-and-caching.md)、跨设备同步 [13-cross-device-sync.md](13-cross-device-sync.md)、M×N 协议转换 [14-protocol-translation.md](14-protocol-translation.md)）。
> 核心定位：**zenpie 是纯 Rust 核心底座与微内核插件加载器**（核心、宿主与网关库严格零 C 编译，见 [ADR-0012](../adr/0012-Allow-mimalloc-and-vc-ltl-with-core-zero-C-guard.md)）：以单一可执行文件 `zenpie` 承载默认 CLI/无头网关与 `--gui` 桌面工作台（[ADR-0020](../adr/0020-Unify-desktop-and-gateway-into-single-zenpie-binary.md)），内置路由与四协议兜底转换并保留 MCP/Skills 底层安全原语，宿主不保留内置 MCP/Skills 运行时回退，通过统一 ABI 运行独立的 `mcp-hub` / `skills-hub` 独占插件与多例 `provider` / `agent` / `middleware` / `observer` 插件（[ADR-0019](../adr/0019-Remove-built-in-hubs-and-yellow-pages-fetchers-w.md)）。

## 0. 已确定的核心决策

| # | 决策 |
| --- | --- |
| D1 | **薄宿主安全原语 + 独立插件中枢（[ADR-0019](../adr/0019-Remove-built-in-hubs-and-yellow-pages-fetchers-w.md)）**：内核内置纯 Rust 路由与四协议兜底转换，并保留插件加载与沙箱隔离、能力槽位总线、网络与 `KeyPool` 调度原语、加密存储、保格式编辑执行器（`zenpie-edit` / `SyncExecutor`）、`<data>/skills/` 受管库安全审阅原语及 `zenpie-decl 1.1` 类型化声明骨架；宿主彻底移除内置 MCP/Skills 运行时与黄页抓取器，`mcp-hub` 与 `skills-hub` 作为独立独占插件维护在 `ZenAppDev/zenpie-plugins`，官方与社区插件共用同一公开接口，无内核特权后门 |
| D2 | **插槽基数约束（`exclusive` vs `multi`）**：`router`、`mcp`、`protocol`、`skills` 为**独占槽位**（全局严格只准激活 1 个；`router` 与 `protocol` 保留内置兜底且外部插件优先接管，`mcp` 与 `skills` 由独立独占插件提供全部运行与黄页能力，未激活时宿主显式拒绝并引导一键安装；联网搜索反射为 MCP 工具由 `mcp-hub` 承载并与原生搜索互转协同，见 [07-websearch.md](07-websearch.md)）；`provider`、`agent`、`middleware`、`observer` 为**多例槽位**（可同时激活 0..N 个，也是日常第三方插件扩展主阵地）（§1.1） |
| D3 | **全 GUI 掌控、单入口渐进披露与三维矩阵**：`mcp`（[09-mcp-hub.md](09-mcp-hub.md)）、`skills`（[10-skills-hub.md](10-skills-hub.md)）两个独占总控插件将「手动/多源黄页索引一键添加（Curated / Official MCP Registry / Glama / Smithery、`skills.sh` / GitHub）+ 加载什么 × 给哪几个 Agent × 静态直出（`static`）还是统一 `zenpie` 单入口渐进披露（`dynamic`）」全部在桌面端 GUI 原生闭环呈现，绝不将高频配置推给手调管理 API（WebSearch 作为 MCP 工具归入 `mcp` 统一编排）（§1.2） |
| D4 | **宿主通用 `KeyPool` 原语**：模型 `provider` 与 `mcp` 联网搜索工具等能力共用宿主两层调度引擎（跨源回退 + 单源多 API Key 池），内置 `random`、`round_robin`、`failover` 与 `429`/故障自动冷却（§1.3、[07-websearch.md §4](07-websearch.md)） |
| D5 | **统一单二进制与双宿主硬边界（[ADR-0020](../adr/0020-Unify-desktop-and-gateway-into-single-zenpie-binary.md)）**：全仓仅产出唯一二进制 `zenpie`（默认 CLI/网关、`--gui` 启动桌面并拉起自身 `serve`）；运行时仍保持双进程隔离：`zenpie serve`（`zenpie-gateway` 库）仅承载网关侧插件，可经 `--no-default-features` 无头构建运行于远端/Docker 且绝不触碰本机 Agent 目录；桌面模式（`zenpie-desktop` 库）内嵌 `zenpie-agent` 运行本机 `skills` 与 `agent.*` 插件（§2） |
| D6 | **核心/宿主/网关库真·零 C 编译 + 入口/桌面白名单守门**：核心、宿主与网关库（`zenpie-core` / `zenpie-host` / `zenpie-gateway` 含 `wasmi` 与纯 Rust TLS）100% 纯 Rust 零 C 编译、零豁免，CI 以 `CC=/bin/false` 断言；统一入口 `zenpie` 经白名单启用 Microsoft `mimalloc`（Windows MSVC 另以 `vc-ltl` 共享系统 CRT，无 `cc` 依赖）；桌面侧另按平台豁免 `gpui` 图形依赖（`freetype-sys` / `wayland-backend` 仅限 Linux、`embed-resource` / `vswhom-sys` 仅限 Windows）；全仓封禁 `aws-lc-sys`、`openssl-sys`、`zstd-sys`、`libz-sys`、`bzip2-sys`、`libsqlite3-sys`，网关与无头入口严禁 `ring`（[ADR-0012](../adr/0012-Allow-mimalloc-and-vc-ltl-with-core-zero-C-guard.md)、ADR-0002、§7、§8） |
| D7 | **纯 Rust `tokio` HTTP 栈**：服务端用 `axum` + `hyper` 1.x + `tower`；客户端用 **`reqwest`（关闭默认特性，启用 `rustls-tls-no-provider` / `http2` / `stream` 并注入纯 Rust `CryptoProvider`）**，统一代理、白名单与打码（§7） |
| D8 | **独立 GitHub 仓库分发与索引自发现**：主仓库只发纯净微内核；官方与社区插件经 [`ZenAppDev/zenpie-plugins`](https://github.com/ZenAppDev/zenpie-plugins)（含 `registry.json` 索引）及任意社区 GitHub 仓库分发 `.zenpie-plugin`（`.tar.gz`），客户端基于 `registry.json` 自发现新上架插件与已装插件新版本，不设复杂密钥签名体系，靠来源仓库 URL + SHA-256 + `plugin.toml` 权限 Diff 人工确认守门（§3、[03-plugin-abi.md](03-plugin-abi.md)、[ADR-0013](../adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md)） |
| D9 | **纯 Rust `wasmi` 为 `1.0` 稳定基线 + Track B 延后可选扩展**：`1.0` 契约基线覆盖 `declarative` 与纯 Rust Core Wasm 解释器（**`wasmi`** + `wasm32-unknown-unknown`，以 `wit/zenpie-plugin.wit` 为接口真源，零 C 编译且无 JIT，见 ADR-0002、ADR-0003）；纯 Rust 稳定 ABI 动态库（Track B：`rust-dylib` / `abi_stable` + `async_ffi`）经 [ADR-0006](../adr/0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md) 移出 `1.0` 范围，保留清单字段与 Stage 2 无头拦截，待真实吞吐/原生系统调用需求触发时以独立可选扩展包增量引入（§3、[03-plugin-abi.md](03-plugin-abi.md)） |
| D10 | **最小权限、热重载与崩溃隔离**：Stage 0 仅扫 `plugin.toml`（零代码执行）；强制拦截越权网络/总线/探测；`wasmi` 支持 Fuel 计费 + 内存上限、零重启热换与 100% 内存回收，动态库采用独立 inode 副本加载与排空退役（不调 `dlclose`/`FreeLibrary`），配单插件初始化崩溃探针隔离与 3 次连续崩溃安全模式（§3、[03-plugin-abi.md](03-plugin-abi.md)） |
| D11 | **三层插件化桌面端布局**：基于 `gpui` + `gpui-component` 提供固定主骨架（仅独占插件进「能力中心」，多例插件聚合进固定工作区）、4 套标准页面模板及 3 个内置高阶声明组件（§4、[02-layout.md](02-layout.md)） |
| D12 | **首批 6 家独立 `agent` 插件 + `Plan-Only` 安全落盘**：首批仅覆盖 `opencode`、`claude`、`codex`、`pi`、`dsh`、`zed`（一 Agent 一独立插件）；插件只有白名单只读探测权并输出 `SyncPlan`，由宿主 `zenpie-edit` 原子写入、自动备份与一键回滚（§5） |
| D13 | **双端口鉴权、纯 Rust 密码学与三平台对等**：推理/MCP 面（`3625`）与管理面（`3626`）分端口鉴权；落盘凭据用纯 Rust `aes-gcm` + `hkdf` 加密；图形、后台驻留、目录、IPC、钥匙串/DPAPI、原子写与子进程回收三平台对等封装（§2.2、§6） |
| D14 | **人工克制发版与单二进制纯 Rust OTA**：PR 仅全量验证不发版，仅含 `[release]` 标记的 `main` 推送经临时引用统一构建三平台单一 `zenpie` 家族产物（macOS / Windows 含 GUI + CLI，Linux 与 Docker 仅无头 CLI/网关）与 `.sha256` 并无强推回写主干；`zenpie` 基于 GitHub Releases、四重流式 SHA-256、持久化暂存与平台原生原子替换完成自更新（§8.2、[04-cicd-ota.md](04-cicd-ota.md)） |
| D15 | **本地优先持久化与多层 SWR 缓存**：三平台统一收拢在 `~/.zenpie/`（`config/`、`data/`、`state/`、`cache/`、`logs/`、`run/`）并严守单写者边界；启动与打开插件中心先秒读本地已装插件、偏好、运行态与持久化缓存，所有外网索引/黄页/OTA 刷新一律走 Fresh TTL + Single-Flight + `ETag` 后台异步对账，绝不阻塞本地资产呈现（[11-persistence-and-caching.md](11-persistence-and-caching.md)） |

---

## 1. 纯加载器模型：槽位基数、三维可控矩阵与 `KeyPool`

系统按 **“微内核加载器 + 独占总控槽位 + 多例扩展槽位”** 分层；插件间不直接互调，统一经宿主 **能力槽位总线（Capability Slot Bus）** 按 `use_slots` 白名单授权通信。

### 1.1 插件槽位矩阵与基数约束

| 槽位 | 基数 | 运行宿主 | 默认内置实现与核心职责 | 可选 / 官方外部插件（独立仓库） |
| --- | --- | --- | --- | --- |
| `router` | **`exclusive`** | `zenpie serve` | **内置**（[`crates/zenpie-core/src/router.rs`](../../crates/zenpie-core/src/router.rs)）：路由组、多上游策略、3 次失败熔断与冷却回退 | 可选覆写：`router-core` |
| `mcp` | **`exclusive`** | `zenpie serve` | 薄宿主原语：`/mcp` 端点、按 Agent 隔离、`HostKeyPools`、`HostGrants`、安全二次校验与防 TOCTOU 提交（[`crates/zenpie-gateway/src/gateway/mcp_registry.rs`](../../crates/zenpie-gateway/src/gateway/mcp_registry.rs)）、薄推理模拟搜索循环（无内置运行时回退） | 官方独立插件：`mcp-hub`（含 4 源黄页、联网搜索与联邦对等工具，[09-mcp-hub.md](09-mcp-hub.md)、[07-websearch.md](07-websearch.md)） |
| `protocol` | **`exclusive`** | `zenpie serve` | **内置兜底**（[`crates/zenpie-gateway/src/gateway/protocol_codec.rs`](../../crates/zenpie-gateway/src/gateway/protocol_codec.rs)）：四协议 12 组有向流式/非流式转换（[14-protocol-translation.md](14-protocol-translation.md)、[ADR-0010](../adr/0010-Add-exclusive-protocol-slot-with-ABI-1-1-for-MxN.md)） | 官方独立插件：`protocol-bridge` |
| `skills` | **`exclusive`** | `zenpie-agent` | 薄宿主原语：`<data>/skills/` 托管库、`skills-lock.json` 校验、固定提交原始文件拉取与安全审阅（[`crates/zenpie-agent/src/skills_discovery.rs`](../../crates/zenpie-agent/src/skills_discovery.rs)）、`SyncExecutor`、可热重载插件 HTTP 传输与只读 `$ZENPIE_SKILLS/**`（[`crates/zenpie-agent/src/skills_library.rs`](../../crates/zenpie-agent/src/skills_library.rs)，无内置运行时回退） | 官方独立插件：`skills-hub`（L1/L2/L3 渐进披露与 `skills.sh`/GitHub 发现，[10-skills-hub.md](10-skills-hub.md)） |
| `provider` | **`multi`** | `zenpie serve` | 注册新模型/订阅供应商及其鉴权表单、多 Key 池与流式调用 | `provider-std`、首批订阅插件 |
| `agent` | **`multi`** | `zenpie-agent` | 一 Agent 一独立插件：受限只读探测 + 四维 `SyncPlan` 生成 | `agent-opencode`、`agent-claude`、`agent-codex`、`agent-pi`、`agent-dsh`、`agent-zed` |
| `middleware` / `observer` | **`multi`** | `zenpie serve` | 请求/响应脱敏改写中间件；只读账本、指标与事件导出器 | `middleware-redact`、`observer-ledger` |

> **独占硬规则**：同一 `exclusive` 槽位同一时刻全局最多激活 1 个；切换时原子停用旧插件并排空后再激活新插件；配置冲突直接报 `exclusive_slot_conflict` 拒绝启动。

### 1.2 界面可控的三维分配矩阵（加载什么 · 给谁用 · 静态还是动态）

对 `mcp`（详设见 [09-mcp-hub.md](09-mcp-hub.md)）、`skills`（详设见 [10-skills-hub.md](10-skills-hub.md)）两大能力中心，条目来源接入（自行添加 + 外部黄页索引搜索一键添加）与三维分配控制全部开放到桌面端 GUI，由用户按条目、按 Agent 精细掌控（联网搜索作为 MCP 工具直接归入 `mcp` 统一配置，见 [07-websearch.md](07-websearch.md)）：

| 维度 | `mcp` 表现（含反射为 MCP 工具的 `web_search` / `fetch`） | `skills` 表现 |
| --- | --- | --- |
| **1. 加载什么** | 勾选启用哪些上游 MCP Server、单个工具及内置搜索工具/搜索源配置 | 勾选启用哪些本地/Git/插件 Skills |
| **2. 给哪个 Agent** | 全局默认，或按单 Agent（`opencode`/`claude`/`codex`/`pi`/`dsh`/`zed`…）绑定独立 MCP Profile | 仅将勾选给该 Agent 的技能同步或暴露给它 |
| **3. 静态直出 vs 单入口渐进披露** | `static`：完整工具 Schema 直出；`dynamic`（推荐）：统一收归进给 Agent 可见的 **1 个 `zenpie` 聚合入口**（入口描述列出本机已装且授权的 MCP、WebSearch 与 Skills 摘要，命中再展开 Schema 并懒启子进程） | `static`：按用户所选落盘到全局 `~/.agents/skills/` 或各自 Agent 独立目录（支持 `symlink`/NTFS Junction 或 `copy` 受管副本，各自目录精准发现/隐藏）；`dynamic`：统一收进 `zenpie` 单入口或 L1 轻索引 → L2 命中载正文 → L3 按需读附属文件 |

### 1.3 宿主通用 `KeyPool` 多凭据调度原语

由宿主统一提供、供模型 `provider` 与 `mcp` 联网搜索工具（[07-websearch.md §4](07-websearch.md)）等多凭据能力复用的调度池：支持 **单源多 Key 池 + 跨源回退** 两层组合；内置 **`random`**、**`round_robin`（可加权）**、**`failover`** 三种策略；遇 `429`/额度耗尽/`5xx`/超时按 `Retry-After` 或指数退避冷却并自动半开探活，遇 `401`/`403` 失效 Key 立即标错跳过。

---

## 2. 组件架构与三平台对等集成

```text
┌───────────────────────────── 用户电脑（macOS / Windows / Linux）─────────────────────────────┐
│  ZenPie Desktop (gpui + gpui-component)：固定主骨架 + 4 模板 + zenpie-agent 本地加载器        │
│    ├─ 独占 skills 插件 + 多例 agent.*（opencode/claude/codex/pi/dsh/zed）                    │
│    └─ 安全落盘执行器（白名单复核 → 自动备份 → zenpie-edit / 受管块 / 目录映射）──▶ 本地 Agent │
│               │ 管理 API + SSE                           │ 管理 API + SSE (HTTPS)            │
│               ▼                                          ▼                                   │
│  zenpied（本地，单一纯净二进制）               zenpied（远端无头，同一份二进制）               │
│    127.0.0.1:3625 (/v1/*, /mcp)                 /v1/*, /mcp, /api/v1/*                       │
│    127.0.0.1:3626 (/api/v1/*, SSE)              默认仅开放 declarative / wasm 插件            │
│    zenpie-host 加载器：router / mcp + provider.* / middleware.* / observer.*                  │
└──────────────────────────────────────────────────────────────────────────────────────────────┘
```

### 2.1 统一 `zenpie` 单二进制与运行模式分工

- **`zenpie` 默认 CLI / 网关模式（`zenpie-gateway` 库）**：内置双端口 `axum`、纯 Rust `reqwest` 受控客户端、通用 `KeyPool`、加密存储与 `zenpie-host`；本机 CLI 子命令经平台安全 IPC 委托运行中的 `zenpie serve` 执行，确保数据目录唯一写入者。核心子命令：`serve`、`mcp [--profile <name>]`（stdio→`/mcp` 桥接）、`admin-header list|add|remove|rotate`、`plugins list|install <repo-or-pkg>|install --dev <dir>|confirm|activate|disable|reload|remove|pack`、`peers`、`sync`、`update check|apply`、`status`、`stop`、`safe-mode status|clear`、`version [--json]`。
- **`zenpie --gui` 桌面模式（`zenpie-desktop` 库）**：负责渲染插件声明 UI、多实例联邦与透明下钻管理（[08-multi-instance-federation.md](08-multi-instance-federation.md)）及 `daemonctl` 托管（通过 `std::env::current_exe()` 启动同份二进制的 `serve`）；内嵌 `zenpie-agent` 运行 `skills` 与 `agent.*` 插件并执行 `Plan-Only` 安全落盘。macOS `ZenPie.app` 通过 `LSEnvironment` 注入 `ZENPIE_GUI=1`，Windows 快捷方式传入 `--gui` 且资源管理器双击无参自动进入 GUI 模式。

### 2.2 三平台系统集成对等表（macOS · Windows · Linux）

统一抽象在 `zenpie-x` 与 `desktop::platform`：

| 维度 | macOS | Windows | Linux |
| --- | --- | --- | --- |
| **图形与高分屏** | Metal + CoreText（Retina） | DirectX + DirectWrite（`PerMonitorV2`，RDP/VM 自动回退 WARP） | Vulkan + Wayland / X11 |
| **后台驻留与自启** | 用户级 `LaunchAgent` + 菜单栏 Status Bar | `HKCU\...\Run`（默认 `--minimized`）+ `CREATE_NO_WINDOW` + `~/.zenpie/bin/` 自安装与纯 Rust COM 快捷方式 + 托盘 | `systemd --user` + StatusNotifierItem 托盘 |
| **默认配置与数据目录** | 统一默认 **`~/.zenpie/`**（`config/`、`data/`、`state/`、`cache/`、`logs/`、`run/`，权限 `0700`，详设见 [11-persistence-and-caching.md §2](11-persistence-and-caching.md)）；支持 `ZENPIE_HOME` 覆写 | 统一默认 **`%USERPROFILE%\.zenpie\`**（`bin\`、`config\`、`data\`、`state\`、`cache\`、`logs\`、`run\`，落盘前剥离 `\\?\`）；支持 `ZENPIE_HOME` 覆写 | 统一默认 **`~/.zenpie/`**（`config/`、`data/`、`state/`、`cache/`、`logs/`、`run/`，权限 `0700`）；支持 `ZENPIE_HOME` 覆写 |
| **本机 IPC / 单实例** | Unix Domain Socket（`0600`） | Named Pipe（当前用户 SID DACL + `FIRST_PIPE_INSTANCE`） | Unix Domain Socket（`$XDG_RUNTIME_DIR`，`0600`） |
| **主密钥与钥匙串** | Keychain（Security.framework，单根主密钥） | DPAPI（`CurrentUser`）+ Credential Manager | Secret Service（libsecret / KWallet）或 `0600` 文件 |
| **原子写与动态加载** | 写新文件 `fsync` + `rename` 新 inode（防 Apple Silicon 签名失效 `SIGKILL`/`SIGBUS`） | `FILE_SHARE_DELETE` + 退避 `rename`；独立副本加载 `.dll` 防锁死 | 同目录临时文件 `fsync` + 原子 `rename` + 目录 `fsync` |
| **子进程与 PATH** | 解析 Login Shell 补齐 `PATH`；独立进程组回收 | 按 `PATHEXT` 解析 + `CREATE_NO_WINDOW` + `KILL_ON_JOB_CLOSE` Job Object | 独立进程组 / `PR_SET_PDEATHSIG` 自动清理 |
| **Skills 目录映射** | 支持全局 `~/.agents/skills/` 或各自 Agent 独立目录（精准可见/隐藏）；同步方式可选 `symlink` 或带 SHA-256 `copy` 受管副本 | 支持全局 `%USERPROFILE%\.agents\skills\` 或各自 Agent 独立目录（精准可见/隐藏）；同步方式可选免提权 **NTFS Junction** 或带 SHA-256 `copy` 受管副本 | 支持全局 `~/.agents/skills/` 或各自 Agent 独立目录（精准可见/隐藏）；同步方式可选 `symlink` 或带 SHA-256 `copy` 受管副本 |

> 三平台安装打包、分阶段代码签名/公证（含 macOS Hardened Runtime）与运行中二进制 OTA 原子替换详见 [04-cicd-ota.md](04-cicd-ota.md)。

---

## 3. 插件系统总览

完整 WIT 定义、`abi_stable` 骨架、`plugin.toml` Schema、7 阶段加载器状态机与一致性测试详见 **[03-plugin-abi.md](03-plugin-abi.md)**。核心设计要点：

- **纯 Rust `wasmi` 为 `1.0` 主力运行时（Track B 延后为 Post-1.0 可选扩展）**：除纯声明包（`declarative`）外，`1.0` 契约主力为 **Core WebAssembly 模块**（`wasm32-unknown-unknown` + 100% 纯 Rust **`wasmi`** 解释器，以 `wit/zenpie-plugin.wit` 为接口真源，内置 `Fuel` 计费、`ResourceLimiter` 与 `ResumableCall` 异步宿主桥接，免跨平台 AOT 序列化缓存与 JIT 权限）；原生动态库（`rust-dylib` / `abi_stable` + `async_ffi`）经 [ADR-0006](../adr/0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md) 移出 `1.0` 范围，仅保留 `plugin.toml` 字段与 Stage 2 策略守门，未来按需以独立扩展包增量接入。
- **一套源码，双端编译（`zenpie-plugin` SDK）**：控制面用 UTF-8 JSON 字节过边界，数据面流式响应走零拷贝 `BodyHandle` 直通；作者只写一套异步纯 Rust 代码，可同时产出跨平台 `plugin.wasm` 与原生动态库（[03-plugin-abi.md §3–§5](03-plugin-abi.md)）。
- **GitHub 仓库索引自发现、更新与透明信任**：通过 `ZenAppDev/zenpie-plugins` 及任意社区集合仓的 `registry.json` 索引分发纯 Rust `tar`+`flate2` 打包的 `.zenpie-plugin`（`.tar.gz`），客户端经 `ETag` 增量同步自发现新上架插件与已装插件新版本；不引入密钥签名体系，依靠「来源仓库 URL + SHA-256 + `plugin.toml` 权限 Diff 人工确认」守门（[03-plugin-abi.md §6](03-plugin-abi.md)、[ADR-0013](../adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md)）。
- **7 阶段安全加载与热重载**：Stage 0/1 仅扫 `plugin.toml` 算联合 SHA-256（零代码执行）→ 校验权限/哈希与独占基数 → `lazy` 懒加载与缓存（`wasmi::Module` 内存字节码共享 + 动态库独立 inode 副本）→ 布局核验与实例化 → 能力拦截与闲置回收 → 旁路预热原子切流排空退役（Wasm 100% 释放内存；动态库析构实例并保留库句柄至退出，不调 `dlclose`/`FreeLibrary`）→ 单插件初始化崩溃探针隔离与 3 次/60s 全局安全模式（[03-plugin-abi.md §7](03-plugin-abi.md)）；ABI 版本演进与 `zenpie-plugin-test` 一致性测试见 [03-plugin-abi.md §8](03-plugin-abi.md)。

---

## 4. 全插件化桌面端界面架构

色彩 Token、排版阶梯、线框图、交互细节与边界态规范详见 **[02-layout.md](02-layout.md)**。核心三层约束：

1. **固定三段式主骨架（App Shell）**：顶部实例切换 + `⌘K/Ctrl+K` 命令面板；左侧导航分为「核心工作区（总览 / 模型与路由 / Agent 接入）」「能力中心（仅动态挂载当前激活的独占总控插件：`MCP` / `Skills` 等）」「系统管理（插件中心 / 用量与日志 / 设置）」。**多例插件（`provider.*`、`agent.*`、`middleware.*`、`observer.*`）严禁直插主侧边栏**，统一聚合在对应固定工作区内。
2. **4 套标准页面模板（`PageLayout`）**：插件仅声明 `MasterDetail`（左列表+右详情）、`GridCards`（响应式卡片+右侧抽屉）、`FormSettings`（分组表单）或 `Dashboard`（指标+图表+明细表），由宿主 `desktop::ui` 统一视觉渲染。
3. **类型化声明契约（`zenpie-decl 1.1`）与安全降级**：在保留 `1.0` `SettingType::KeyPool`、`AgentTargets`、`LoadMode` 与 `Node::Unknown` 逐节点降级的基础上，[`crates/zenpie-decl/src/schema.rs`](../../crates/zenpie-decl/src/schema.rs) 以加法形式新增 `1.1` 类型化 `ConfigSchema`、`ActionSpec` 与 `StatusView`；SVG 图标经 `usvg` 清洗（`<= 32 KB`）；权限审批、独占切换与写盘 Diff 均为系统原生对话框，插件无法伪造。

---

## 5. 通用 Agent 接入中心：四维编排与 `Plan-Only` 安全落盘

1. **四维正交 Profile 编排**：按 Global / Project Profile 组合 ① **模型与路由**（`provider.*` + `router`）、② **MCP**（含反射为 MCP 工具的 `web_search` / `fetch`，目标 Agent 勾选条目 + 静/动态模式，见 [07-websearch.md](07-websearch.md)）、③ **Skills**（目标 Agent 勾选技能 + 静/动态模式）、④ **`AGENTS.md` 指令规则**。
2. **首批 6 家独立 `agent.*` 插件 + `Plan-Only` 沙箱落盘**：
   - 首批覆盖 **`opencode`、`claude`、`codex`、`pi`、`dsh`、`zed`** 六家独立插件，更多 Agent 由社区独立仓库按需扩展。
   - 插件仅通过受限只读 `host-local-probe` 探测声明过的 `agent_paths` 与 `probe_binaries`，输出结构化 **`SyncPlan`**（`EditStructured`、`EditManagedMarkdown`、`SyncSkill`、`ManageOwnedFile`），绝不直接写盘。
   - 宿主复核路径白名单并自动创建快照备份，经用户确认 Diff 后，由 **`zenpie-edit`**（保留注释、缩进、BOM 与 CRLF）、**受管区块引擎**（`<!-- zenpie:begin ... sha256="..." -->` 哈希漂移保护）及跨平台目录映射器原子落盘，随时支持一键回滚或干净解绑。

---

## 6. 通信、鉴权与纯 Rust 密钥体系

- **双端口物理隔离**：推理与 MCP 面（默认 `127.0.0.1:3625`：`/v1/*`、`/mcp`、`/healthz`）用 API Key 哈希鉴权（按目标 Agent 收窄模型与 MCP 工具可见范围）；管理面（默认 `127.0.0.1:3626`：`/api/v1/*`、`/api/v1/events` SSE、`/healthz`）用多设备组 `X-Zenpie-Admin-Key` 哈希鉴权（纯 Rust `sha2` + `subtle` 常量时间比对）。
- **纯 Rust 凭证加密（`enc:v1:`）**：上游账号、多 Key 池与插件 `secret` 设置全用纯 Rust `aes-gcm` + `hkdf` 加密落盘；主密钥按平台自 `ZENPIE_MASTER_KEY`、Keychain、DPAPI 或 Secret Service / `0600` 文件加载；鉴权或密钥文件读取失败一律拒绝启动（fail-closed）。

---

## 7. 纯 Rust 技术栈（零 C 编译规范）

| 领域 | 技术选型 | 零 C 编译说明 |
| --- | --- | --- |
| 异步与 HTTP 服务端 | `tokio` + `axum` + `hyper` 1.x + `tower` | `tokio` 官方纯 Rust 异步服务端栈 |
| HTTP 客户端 | **`reqwest`（`default-features = false`，开 `rustls-tls-no-provider`、`http2`、`stream`、`charset`）** | 注入纯 Rust `CryptoProvider`，零 C 编译，统一代理、重定向与流式传输 |
| TLS 与密码学 | `rustls`（禁默认特性）+ `rustls-graviola`（或 RustCrypto Provider）+ `rustls-native-certs` + `webpki-roots`；`aes-gcm`、`chacha20poly1305`、`hkdf`、`sha2`、`hmac`、`subtle`、`getrandom` | 全套纯 Rust 实现，**严禁 `ring`、`aws-lc-rs`、`openssl-sys`** |
| 归档与压缩 | `tar` + `flate2`（纯 Rust `miniz_oxide` / `zlib-rs` 后端） | 打包 `.zenpie-plugin`（`.tar.gz`），**严禁 `zstd-sys`、`libz-sys`、`bzip2-sys`** |
| 插件运行时 | **`wasmi`**（纯 Rust Core Wasm 解释器，支持 Fuel 计费、`ResourceLimiter` 与 `ResumableCall`）+ `wit/zenpie-plugin.wit` 接口真源（Track B 动态库按 [ADR-0006](../adr/0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md) 延后） | 100% 纯 Rust 零 C 编译，免 JIT 与平台 AOT 缓存 |
| 保格式编辑与系统原语 | `zenpie-edit`（`toml_edit` / JSONC CST / 行级 YAML / Markdown 受管块）；`zenpie-x`（`tempfile`、`fs4`、`dunce`、OS 原生绑定与纯 Rust 文件存储） | 零第三方 C 源码编译，**不引 `libsqlite3-sys`** |
| 桌面 UI 封装 | `gpui-component`（锁 `gpui`）、`tray-icon`、`muda`、`keyring`、`usvg`/`resvg` | 业务仅调 `desktop::ui` 与 `desktop::platform`；CI 门禁、打包与 OTA 工具链见 [04-cicd-ota.md](04-cicd-ota.md) |

---

## 8. 双仓库布局、自动化守门与发版 / OTA 总览

### 8.1 双仓库布局与架构守门

```text
# 仓库 1：ZenAppDev/zenpie（主仓库：纯加载器底座 + ABI 契约 + 桌面端外壳）
zenpie/
├── deny.toml                       # 许可证 + 封禁 cc/cmake/ring/aws-lc-sys/openssl-sys/zstd-sys/libz-sys/libsqlite3-sys
├── wit/zenpie-plugin.wit           # WebAssembly 组件契约真源
├── crates/
│   ├── zenpie-decl/                # 独立发版 1.x：布局模板、KeyPool/AgentTargets/LoadMode 与 SyncPlan
│   ├── zenpie-abi/                 # 独立发版 1.x：Core Wasm JSON ABI 常量表（WIT 真源映射）
│   ├── zenpie-plugin/              # 独立发版 1.x：插件作者纯 Rust SDK（Core Wasm）
│   ├── zenpie-plugin-test/         # 独立发版 1.x：FakeHost、越权/基数冲突检测与 dump_decl 一致性套件
│   ├── zenpie-api/  zenpie-client/ # 管理 API 契约（独立发版 1.x）与纯 Rust reqwest 客户端
│   ├── zenpie-edit/ zenpie-x/      # 保格式编辑器与三平台系统原语
│   ├── zenpie-host/ zenpie-core/   # 核心加载器/能力总线 + 网关双平面/KeyPool/加密存储
│   ├── zenpie-gateway/             # 网关运行时库（零 C、无图形与无 zenpie-agent 依赖）
│   ├── zenpie-agent/               # 桌面端内嵌本地加载器
│   ├── zenpie-desktop/             # gpui 桌面端库（#![forbid(unsafe_code)]，严守 §8 边界）
│   └── zenpie/                     # 唯一二进制入口（default=["gui"]，--no-default-features 无头构建）
├── tools/zenpie-preview/           # 插件声明式界面离线预览工具
└── tests/{deps,e2e}/               # 依赖树零 C 守门、架构解耦守门与端到端测试

# 仓库 2：ZenAppDev/zenpie-plugins（独立插件仓库，按类别分目录，仅依赖公开 zenpie-plugin / zenpie-decl）
zenpie-plugins/
├── core/                           # 3 个独占总控插件（WebSearch 收归 mcp-hub，见 07-websearch.md）
│   └── {router-core,mcp-hub,skills-hub}/
├── providers/                      # 多例模型供应商插件
│   └── std/                        # id: provider-std
├── agents/                         # 首批 6 家独立 Agent 插件（id: agent-opencode .. agent-zed）
│   └── {opencode,claude,codex,pi,dsh,zed}/
└── registry.json                   # 目录索引（经 path 指向源码目录与 Release 包；本地仍平铺安装至 <plugins-dir>/<id>/）
```

**自动化架构守门（`tests/deps`）**：① 核心、宿主与网关库（`zenpie-core` / `zenpie-host` / `zenpie-gateway`，含 `wasmi` 与纯 Rust TLS）零 C 编译（`CC=/bin/false` 可过），无头 `zenpie --no-default-features` 入口仅白名单放行 `libmimalloc-sys` / `embed-resource` / `vswhom-sys` 且严禁任何图形框架（Windows MSVC 另允许零 `cc` 的 `vc-ltl`），全仓封禁 `aws-lc-sys`、`openssl-sys`、`zstd-sys`、`libz-sys`、`bzip2-sys`、`libsqlite3-sys`，桌面侧按平台白名单豁免 `gpui` 图形来源（[ADR-0012](../adr/0012-Allow-mimalloc-and-vc-ltl-with-core-zero-C-guard.md)、ADR-0002、[ADR-0020](../adr/0020-Unify-desktop-and-gateway-into-single-zenpie-binary.md)）；② 插件与主仓库物理分离，天然杜绝内核特权；③ `zenpie-desktop` UI 库不依赖 `zenpie-core`/`zenpie-gateway`/`zenpie-host`/`zenpie-plugin`/`zenpie`，`zenpie-gateway` 不依赖图形框架与 `zenpie-agent`。

### 8.2 CI/CD 发版、宿主 OTA 与插件自发现总览

完整三平台 CI 矩阵、主仓发版与 OTA 规范详见 **[04-cicd-ota.md](04-cicd-ota.md)**，插件仓库索引自发现与版本更新决策详见 **[ADR-0013](../adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md)**。核心设计要点：

- **受控 `[release]` 四段发版流水线**：PR 仅做三平台全量检查与发版脚本自测，永不发版；仅当 `main` 推送（非 bot）包含 `[release]` 标记且 `CHANGELOG.md` 具备真实变更说明时，才在临时引用 `ci/release-<ver>-<run_id>` 上统一锁定版本并并行构建三平台产物，全绿后发布 GitHub Release 与 `.sha256` sidecar，再无强推推进 `main` 并回收临时引用（[04-cicd-ota.md §2–§3](04-cicd-ota.md)）。
- **三平台对等产物与分阶段签名**：同步产出桌面套件（`zenpie-desktop` + 同版本 `zenpied`）与独立无头 `zenpied`（含多架构 OCI 镜像）；早期 0→1 阶段免外部证书依赖（macOS ad-hoc `.dmg` + 全量 `.sha256`），公开版本 `v0.1+` 切入 Developer ID 公证（因 `wasmi` 无 JIT，无需 `allow-jit`）与 Authenticode 签名（[04-cicd-ota.md §4](04-cicd-ota.md)）。
- **双进程纯 Rust OTA 与崩溃韧性对账**：复用纯 Rust `reqwest` + `rustls-graviola` + 流式四重 SHA-256 校验，将验证后的双二进制持久暂存至 `<data-dir>/update/` 并立即装弹替换器（Windows 自拷贝脱离 helper + 排他锁；Unix 严格单引号原子 `mv` 新 inode）；替换前经 `daemonctl` 优雅排空本地 `zenpied`，启动期自动对账（3 次失败熔断防死循环），默认不越界且无遥测（[04-cicd-ota.md §5](04-cicd-ota.md)）。
- **插件索引自发现与安全热更新**：插件仓库 CI 自动重建校验 `registry.json`（含 `revision`、各插件版本、兼容字段与 SHA-256）；客户端坚持**本地优先 + SWR 缓存**——先秒显本机已装插件与本地缓存目录，双宿主共享缓存并经 Fresh TTL + Single-Flight + `ETag` 后台增量同步，自动识别新上架插件与已装插件新版本，经 Stage 0 权限 Diff 人工确认后保留 `data/` 原子热更新并留存上一版快照秒级回滚（[ADR-0013](../adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md)、[11-persistence-and-caching.md](11-persistence-and-caching.md)）。

---

## 9. 风险与验证

| 风险 | 对策 / 验证方式 |
| --- | --- |
| 纯 Rust `reqwest` + `rustls-graviola` 复杂代理与证书链兼容性 | M0 实测主流模型/搜索 API、HTTP/SOCKS5 代理与企业自签 CA，`cargo tree` 验零 `cc` |
| 全插件化与 `wasmi` 解释执行延迟开销 | 控制面走轻 JSON、数据面走 `BodyHandle` 零拷贝直通（流式 SSE 字节不进 Wasm 内存）+ `wasmi::Module` 字节码常驻；M0 压测代理附加开销 `< 1 ms`，极限计算型插件可切 Track B `rust-dylib` |
| 独占切换或静/动态模式即时切换并发竞态 | `ArcSwap` 原子切流 + single-flight 懒加载 + 变更即时触发目标 Profile 重新同步 |
| 插件 UI 体验割裂或侧栏膨胀 | 强制固定主骨架 + 仅独占总控进能力中心 + 4 套标准模板 + 原生系统弹窗 |
| 三平台运行期系统差异 | M0 实测 Windows 动态库副本与 RDP WARP、Linux Wayland/X11（macOS 公证、打包签名与 OTA 替换风险见 [04-cicd-ota.md §8](04-cicd-ota.md)） |

---

## 10. 分期

| 阶段 | 核心交付 | 完成标准 |
| --- | --- | --- |
| **M0 加载器与布局原型** | 纯 Rust `reqwest` + `tests/deps` 与三平台 CI 守门；`zenpie-host` Stage 0–7（基于纯 Rust **`wasmi`** Core Wasm 运行时原型、独占互斥、总线、`ResumableCall` 异步桥接与 `KeyPool`）；`gpui-component` 主骨架与 4 套模板三平台实跑 | 网关全树（含 `wasmi`）`CC=/bin/false` 全绿；`wasmi::Module` 加载 `< 5 ms`、流式代理开销 `< 1 ms`；独占互斥与故障隔离全绿；三平台截图 |
| **M1 网关与首批网关插件** | `zenpied` 双平面底座与加密存储；建 `ZenAppDev/zenpie-plugins` 交付 `router-core`、`provider-std`、首个订阅插件、`mcp-hub`（含 WebSearch MCP 工具，见 [07-websearch.md](07-websearch.md)）与自动生成 `registry.json`；落地 `[release]` 发版流水线与插件索引发现/更新（[ADR-0013](../adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md)） | 装入插件后模型流式推理、多 Key 冷却回退与静/动态 MCP（含联网搜索工具）全通；插件索引自发现、权限 Diff 更新与内部三平台发版冒烟全通 |
| **M2 桌面端与首批 6 家 Agent** | 桌面端主骨架、能力中心导航与 `daemonctl`；`zenpie-agent` 与 `zenpie-edit`；`skills-hub` 与 `agent-{opencode,claude,codex,pi,dsh,zed}`；双进程 OTA 原子替换与插件中心索引更新弹窗（[04-cicd-ota.md §7](04-cicd-ota.md)、[ADR-0013](../adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md)） | 三平台界面自由勾选 MCP（含 WebSearch 工具）/Skills 分配与静/动态模式，Diff 预览落盘与回滚全通；三平台实机 OTA 与插件热更新全通（首个公开版 `v0.1`） |
| **M3 多实例与社区生态** | 多实例对等联邦管理（多机平等无序互联、默认单跳非传递汇聚、桌面端零黑盒直管与安全域防外泄，见 [08-multi-instance-federation.md](08-multi-instance-federation.md)）；对接 `registry.json` 与任意社区 GitHub 仓库一键安装/独占切换；`zenpie-preview`；`api`/`abi`/`decl` 定版 `1.0`（Track A Core Wasm + `declarative`，Track B 延后见 [ADR-0006](../adr/0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md)） | 本地与远端/内网多节点并发使用且 GUI 零黑盒管理全通；社区新建 GitHub 仓库数分钟即可开发发布新供应商、新 Agent 或替代型独占插件；`zenpie-abi` / `zenpie-decl` / `zenpie-api` `1.0` 契约与双宿主合规套件全绿 |
| **M4 生态深化** | 网关多例 `middleware.*` 洋葱拦截链与异步只读 `observer.*` 扇出总线（[12-middleware-and-observer.md](12-middleware-and-observer.md)，含 `middleware-redact` / `observer-ledger` 参考插件）；基于用户自有私有 Git 仓库与系统 `git` CLI 的跨设备配置、四维 Profile 与可选 E2EE 凭据（`enc:sync:v1:`）安全同步（[13-cross-device-sync.md](13-cross-device-sync.md)、[ADR-0007](../adr/0007-Use-a-private-Git-repo-via-system-git-CLI-for-de.md)） | 多例中间件顺序确定性、洋葱短路对称、流式 `BodyHandle` 零拷贝/改写防泄漏、`fail_open`/`fail_closed` 隔离与异步观察者零热路径阻塞/强制脱敏/停机 `flush()` 全绿（`E2E-ECO-001`）；本地裸仓双设备往返同步、可选 `enc:sync:v1:` 端到端加密与未变零 Diff、跨 OS 路径解耦、三方哈希漂移冲突暂停裁决及 Git 钩子加固与原生 Agent `Plan-Only` 边界全绿（`E2E-ECO-002`） |

---

## 11. 决策状态

### 已落地

1. **发行命名与接口标识（[ADR-0020](../adr/0020-Unify-desktop-and-gateway-into-single-zenpie-binary.md)）**。统一可执行文件名为 `zenpie`（默认 CLI/网关，`--gui` 启动桌面），全平台采用单一发行产物家族 `zenpie`（macOS / Windows 含 GUI + CLI，Linux 与 Docker 仅无头 CLI/网关），插件归档使用 `.zenpie-plugin`，环境变量使用 `ZENPIE_` 前缀，管理面使用 `X-Zenpie-Admin-Key`。推理面与管理面默认端口分别为 `3625` 和 `3626`。macOS 发行包使用 Bundle ID `com.zenappdev.zenpie`（`CFBundleExecutable = zenpie`，`LSEnvironment.ZENPIE_GUI = 1`）。[管理 API 常量](../../crates/zenpie-api/src/lib.rs)、[macOS 打包脚本](../../scripts/release/make_dmg.sh)
2. **官方容器的无头后端策略**。OCI 镜像（`ghcr.io/zenappdev/zenpie/zenpie`）使用 `--no-default-features` 无头构建，入口默认传入 `zenpie serve --headless`。Stage 2 拒绝 `rust-dylib`，当前运行时支持 `declarative` 和 Core Wasm。Track B 的未来启用机制按 ADR-0006 延后。[镜像入口](../../Dockerfile)、[宿主策略](../../crates/zenpie-host/src/manifest.rs)、[ADR-0006](../adr/0006-Defer-Track-B-rust-dylib-out-of-1-0-ABI-scope.md)

### 待决策

- **开发版标识与端口**。`com.zenappdev.zenpie.dev` 和 `3635`／`3636` 是原提案的候选值，仍待开发版打包和启动流程采用。
