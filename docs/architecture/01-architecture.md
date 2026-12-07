# zenpie 架构：微内核插件加载器与通用 Agent 接入中心（纯 Rust）

> 状态：草案 v6（2026-12-07），待决策事项见 §11。配套详细规范：桌面端界面与布局见 [02-layout.md](02-layout.md)，插件 ABI 契约与运行时加载器见 [03-plugin-abi.md](03-plugin-abi.md)，CI/CD 发版与 OTA 自更新规范见 [04-cicd-ota.md](04-cicd-ota.md)。
> 核心定位：**zenpie 是一个 100% 纯 Rust 微内核插件加载器与安全执行底座**（零 C/C++ 编译依赖），自身不写死任何模型供应商、Agent 适配逻辑、MCP 服务、Skills 或搜索引擎，全部能力经统一 ABI 插件动态加载，macOS、Windows、Linux 三平台对等设计。

## 0. 已确定的核心决策

| # | 决策 |
| --- | --- |
| D1 | **纯加载器底座定位**：内核仅提供插件加载与沙箱隔离、能力槽位总线、网络与 `KeyPool` 调度原语、加密存储、保格式编辑执行器（`zenpie-edit`）及声明式界面骨架；官方能力只是首批插件，与社区插件共用同一公开接口，无内核特权后门 |
| D2 | **插槽基数约束（`exclusive` vs `multi`）**：`router`、`mcp`、`skills`、`websearch` 为**独占槽位**（全局严格只准激活 1 个，允许装多个候选包并原子切换）；`provider`、`agent`、`middleware`、`observer` 为**多例槽位**（可同时激活 0..N 个）（§1.1） |
| D3 | **界面可控的三维矩阵**：`mcp`、`skills`、`websearch` 三个独立独占总控插件将「加载什么、分配给哪几个 Agent、静态常驻（`static`）还是动态渐进（`dynamic`）」全部交给用户在桌面端自由勾选（§1.2） |
| D4 | **宿主通用 `KeyPool` 原语**：模型 `provider` 与 `websearch` 共用宿主两层调度引擎（跨源回退 + 单源多 API Key 池），内置 `random`、`round_robin`、`failover` 与 `429`/故障自动冷却（§1.3） |
| D5 | **守护进程与桌面端硬边界**：`zenpied` 仅承载网关侧插件（可无头跑在远端/Docker，绝不触碰本机 Agent 目录）；本机 `skills` 与各独立 `agent.*` 插件运行在桌面端内嵌的 `zenpie-agent` 本地加载器中；本地与远端 `zenpied` 为同一纯净二进制（§2） |
| D6 | **100% 纯 Rust + 零 C 编译依赖**：全栈严禁引入需 `cc`/`cmake`/NASM 的依赖（封禁 `ring`、`aws-lc-sys`、`openssl-sys`、`zstd-sys`、`libz-sys`、`libsqlite3-sys`），由 `cargo-deny` 与 `tests/deps` 强制拦截（§7、§8） |
| D7 | **纯 Rust `tokio` HTTP 栈**：服务端用 `axum` + `hyper` 1.x + `tower`；客户端用 **`reqwest`（关闭默认特性，启用 `rustls-tls-no-provider` / `http2` / `stream` 并注入纯 Rust `CryptoProvider`）**，统一代理、白名单与打码（§7） |
| D8 | **独立 GitHub 仓库分发与透明信任模型**：主仓库只发纯净微内核；官方与社区插件经 [`ZenAppDev/zenpie-plugins`](https://github.com/ZenAppDev/zenpie-plugins)（含 `registry.json`）及任意社区 GitHub 仓库分发 `.zenpie-plugin`（`.tar.gz`），不设复杂密钥签名体系，靠来源仓库 URL + SHA-256 + `plugin.toml` 权限人工确认守门（§3、[03-plugin-abi.md](03-plugin-abi.md)） |
| D9 | **纯 Rust + Wasm 双后端与统一 SDK**：支持 `declarative`、WebAssembly 组件（`wasm32-wasip2` + `wit-bindgen`，参考 Zed；Wasm 运行时后端待 §11 `wasmtime` 三选一定案）与纯 Rust 稳定 ABI 动态库（`abi_stable` + `async_ffi`），不要 C ABI；作者用 `zenpie-plugin` 一套纯 Rust 源码双端编译（§3、[03-plugin-abi.md](03-plugin-abi.md)） |
| D10 | **最小权限、热重载与崩溃隔离**：Stage 0 仅扫 `plugin.toml`（零代码执行）；强制拦截越权网络/总线/探测；Wasm 支持零重启热换与 100% 内存回收，动态库采用独立 inode 副本加载与排空退役（不调 `dlclose`/`FreeLibrary`），配单插件初始化崩溃探针隔离与 3 次连续崩溃安全模式（§3、[03-plugin-abi.md](03-plugin-abi.md)） |
| D11 | **三层插件化桌面端布局**：基于 `gpui` + `gpui-component` 提供固定主骨架（仅独占插件进「能力中心」，多例插件聚合进固定工作区）、4 套标准页面模板及 3 个内置高阶声明组件（§4、[02-layout.md](02-layout.md)） |
| D12 | **首批 6 家独立 `agent` 插件 + `Plan-Only` 安全落盘**：首批仅覆盖 `opencode`、`claude`、`codex`、`pi`、`dsh`、`zed`（一 Agent 一独立插件）；插件只有白名单只读探测权并输出 `SyncPlan`，由宿主 `zenpie-edit` 原子写入、自动备份与一键回滚（§5） |
| D13 | **双端口鉴权、纯 Rust 密码学与三平台对等**：推理/MCP 面（`3625`）与管理面（`3626`）分端口鉴权；落盘凭据用纯 Rust `aes-gcm` + `hkdf` 加密；图形、后台驻留、目录、IPC、钥匙串/DPAPI、原子写与子进程回收三平台对等封装（§2.2、§6） |
| D14 | **人工克制发版与双进程纯 Rust OTA**：PR 仅全量验证不发版，仅含 `[release]` 标记的 `main` 推送经临时引用统一构建三平台产物与 `.sha256` 并无强推回写主干；`zenpie-desktop` 与 `zenpied` 基于 GitHub Releases、四重流式 SHA-256、持久化暂存与平台原生原子替换完成自更新（§8.2、[04-cicd-ota.md](04-cicd-ota.md)） |

---

## 1. 纯加载器模型：槽位基数、三维可控矩阵与 `KeyPool`

系统按 **“微内核加载器 + 独占总控槽位 + 多例扩展槽位”** 分层；插件间不直接互调，统一经宿主 **能力槽位总线（Capability Slot Bus）** 按 `use_slots` 白名单授权通信。

### 1.1 插件槽位矩阵与基数约束

| 槽位 | 基数 | 运行宿主 | 核心职责 | 首批官方插件（独立仓库） |
| --- | --- | --- | --- | --- |
| `router` | **`exclusive`** | `zenpied` | 唯一路由总控：路由组、多上游策略与冷却回退 | `router-core` |
| `mcp` | **`exclusive`** | `zenpied` | 唯一 MCP 总控：接入 HTTP / stdio / Wasm MCP，按界面配置静/动态暴露 | `mcp-hub` |
| `websearch` | **`exclusive`** | `zenpied` | 唯一联网搜索入口：内部多搜索引擎 + 单源多 Key 池调度 | `websearch-hub` |
| `skills` | **`exclusive`** | `zenpie-agent` | 唯一 Skills 总控：发现本地/Git/技能包，按界面配置静态同步或渐进加载 | `skills-hub` |
| `provider` | **`multi`** | `zenpied` | 注册新模型/订阅供应商及其鉴权表单、多 Key 池与流式调用 | `provider-std`、首批订阅插件 |
| `agent` | **`multi`** | `zenpie-agent` | 一 Agent 一独立插件：受限只读探测 + 四维 `SyncPlan` 生成 | `agent-opencode`、`agent-claude`、`agent-codex`、`agent-pi`、`agent-dsh`、`agent-zed` |
| `middleware` / `observer` | **`multi`** | `zenpied` | 请求/响应脱敏改写中间件；只读账本、指标与事件导出器 | `middleware-redact`、`observer-ledger` |

> **独占硬规则**：同一 `exclusive` 槽位同一时刻全局最多激活 1 个；切换时原子停用旧插件并排空后再激活新插件；配置冲突直接报 `exclusive_slot_conflict` 拒绝启动。

### 1.2 界面可控的三维分配矩阵（加载什么 · 给谁用 · 静态还是动态）

对 `mcp`、`skills`、`websearch` 三大能力中心，所有控制维度全部开放到桌面端界面，由用户按条目、按 Agent 精细勾选：

| 维度 | `mcp` 表现 | `skills` 表现 | `websearch` 表现 |
| --- | --- | --- | --- |
| **1. 加载什么** | 勾选启用哪些上游 MCP Server 或单个工具 | 勾选启用哪些本地/Git/插件 Skills | 勾选启用哪些搜索源、配置多 Key 池与调度策略 |
| **2. 给哪个 Agent** | 全局默认，或按单 Agent（`opencode`/`claude`/`codex`/`pi`/`dsh`/`zed`…）绑定独立 MCP Profile | 仅将勾选给该 Agent 的技能同步或暴露给它 | 仅对勾选的 Agent 开放搜索工具，未勾选者完全不可见 |
| **3. 静态 vs 动态渐进** | `static`：完整工具 Schema 直出；`dynamic`：先仅露检索入口，命中再展开 Schema 并懒启子进程 | `static`：完整 `SKILL.md` 直接同步；`dynamic`：L1 轻索引 → L2 命中载正文 → L3 按需读脚本 | `static`：直出 `web_search`/`fetch`；`dynamic`：纳入按需发现目录，首次调用懒实例化 |

### 1.3 宿主通用 `KeyPool` 多凭据调度原语

由宿主统一提供、供模型 `provider` 与 `websearch` 复用的多凭据池：支持 **单源多 Key 池 + 跨源回退** 两层组合；内置 **`random`**、**`round_robin`（可加权）**、**`failover`** 三种策略；遇 `429`/额度耗尽/`5xx`/超时按 `Retry-After` 或指数退避冷却并自动半开探活，遇 `401`/`403` 失效 Key 立即标错跳过。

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
│    zenpie-host 加载器：router / mcp / websearch + provider.* / middleware.* / observer.*      │
└──────────────────────────────────────────────────────────────────────────────────────────────┘
```

### 2.1 双进程分工与 `zenpied` CLI

- **`zenpied`（网关加载器）**：内置双端口 `axum`、纯 Rust `reqwest` 受控客户端、通用 `KeyPool`、加密存储与 `zenpie-host`；本机 CLI 子命令经平台安全 IPC 委托运行中的 `zenpied` 执行，确保数据目录唯一写入者。核心子命令：`serve`、`mcp [--profile <name>]`（stdio→`/mcp` 桥接）、`admin-header list|add|remove|rotate`、`plugins list|install <repo-or-pkg>|install --dev <dir>|confirm|activate|disable|reload|remove|pack`、`update check|apply`、`stop`、`safe-mode status|clear`、`version [--json]`。
- **ZenPie Desktop（外壳与本地加载器）**：负责渲染插件声明 UI、多实例管理与 `daemonctl` 托管；内嵌 `zenpie-agent` 运行 `skills` 与 `agent.*` 插件并执行 `Plan-Only` 安全落盘。

### 2.2 三平台系统集成对等表（macOS · Windows · Linux）

统一抽象在 `zenpie-x` 与 `desktop::platform`：

| 维度 | macOS | Windows | Linux |
| --- | --- | --- | --- |
| **图形与高分屏** | Metal + CoreText（Retina） | DirectX + DirectWrite（`PerMonitorV2`，RDP/VM 自动回退 WARP） | Vulkan + Wayland / X11 |
| **后台驻留与自启** | 用户级 `LaunchAgent` + 菜单栏 Status Bar | `HKCU\...\Run` + `CREATE_NO_WINDOW`（免 UAC）+ 托盘 | `systemd --user` + StatusNotifierItem 托盘 |
| **标准目录划分** | `~/Library/{Application Support,Caches,Logs}/ZenPie` | `%LOCALAPPDATA%\ZenPie\{data,cache,logs}`（落盘前剥离 `\\?\`） | XDG `~/.local/share`、`~/.cache`、`~/.local/state` |
| **本机 IPC / 单实例** | Unix Domain Socket（`0600`） | Named Pipe（当前用户 SID DACL + `FIRST_PIPE_INSTANCE`） | Unix Domain Socket（`$XDG_RUNTIME_DIR`，`0600`） |
| **主密钥与钥匙串** | Keychain（Security.framework，单根主密钥） | DPAPI（`CurrentUser`）+ Credential Manager | Secret Service（libsecret / KWallet）或 `0600` 文件 |
| **原子写与动态加载** | 写新文件 `fsync` + `rename` 新 inode（防 Apple Silicon 签名失效 `SIGKILL`/`SIGBUS`） | `FILE_SHARE_DELETE` + 退避 `rename`；独立副本加载 `.dll` 防锁死 | 同目录临时文件 `fsync` + 原子 `rename` + 目录 `fsync` |
| **子进程与 PATH** | 解析 Login Shell 补齐 `PATH`；独立进程组回收 | 按 `PATHEXT` 解析 + `CREATE_NO_WINDOW` + `KILL_ON_JOB_CLOSE` Job Object | 独立进程组 / `PR_SET_PDEATHSIG` 自动清理 |
| **Skills 目录映射** | 同卷 `symlink`，需转换用带 SHA-256 受管副本 | 同卷免提权 **NTFS Junction**，跨卷/转换用带哈希受管副本 | 同卷 `symlink`，需转换用带哈希受管副本 |

> 三平台安装打包、分阶段代码签名/公证（含 macOS Hardened Runtime）与运行中二进制 OTA 原子替换详见 [04-cicd-ota.md](04-cicd-ota.md)。

---

## 3. 插件系统总览

完整 WIT 定义、`abi_stable` 骨架、`plugin.toml` Schema、7 阶段加载器状态机与一致性测试详见 **[03-plugin-abi.md](03-plugin-abi.md)**。核心设计要点：

- **纯 Rust + Wasm 双运行时（零 C ABI）**：除纯声明包（`declarative`）外，默认主力为 **WebAssembly 组件**（`wasm32-wasip2`，`wasmtime` 关闭 `cache`/`zstd-sys` 并自管 `.cwasm` AOT 预编译缓存，`wit-bindgen`，参考 Zed）；原生扩展用 **纯 Rust 稳定 ABI 动态库**（`rust-dylib`，基于 `abi_stable` + `async_ffi` + `libloading`，加载期自动递归核验类型布局，零 C 代码）。
- **一套源码，双端编译（`zenpie-plugin` SDK）**：控制面用 UTF-8 JSON 字节过边界，数据面流式响应走零拷贝 `BodyHandle` 直通；作者只写一套异步纯 Rust 代码，可同时产出跨平台 `plugin.wasm` 与原生动态库（[03-plugin-abi.md §3–§5](03-plugin-abi.md)）。
- **GitHub 仓库分发与透明信任**：通过 `ZenAppDev/zenpie-plugins`（含 `registry.json`）及任意社区 GitHub 仓库分发纯 Rust `tar`+`flate2` 打包的 `.zenpie-plugin`（`.tar.gz`）；不引入密钥签名体系，依靠「来源仓库 URL + SHA-256 + `plugin.toml` 最小权限清单人工确认」守门（[03-plugin-abi.md §6](03-plugin-abi.md)）。
- **7 阶段安全加载与热重载**：Stage 0/1 仅扫 `plugin.toml` 算联合 SHA-256（零代码执行）→ 校验权限/哈希与独占基数 → `lazy` 懒加载与缓存（`.cwasm` + 动态库独立 inode 副本）→ 布局核验与实例化 → 能力拦截与闲置回收 → 旁路预热原子切流排空退役（Wasm 100% 释放内存；动态库析构实例并保留库句柄至退出，不调 `dlclose`/`FreeLibrary`）→ 单插件初始化崩溃探针隔离与 3 次/60s 全局安全模式（[03-plugin-abi.md §7](03-plugin-abi.md)）；ABI 版本演进与 `zenpie-plugin-test` 一致性测试见 [03-plugin-abi.md §8](03-plugin-abi.md)。

---

## 4. 全插件化桌面端界面架构

色彩 Token、排版阶梯、线框图、交互细节与边界态规范详见 **[02-layout.md](02-layout.md)**。核心三层约束：

1. **固定三段式主骨架（App Shell）**：顶部实例切换 + `⌘K/Ctrl+K` 命令面板；左侧导航分为「核心工作区（总览 / 模型与路由 / Agent 接入）」「能力中心（仅动态挂载当前激活的独占总控插件：`MCP` / `Skills` / `WebSearch` 等）」「系统管理（插件中心 / 用量与日志 / 设置）」。**多例插件（`provider.*`、`agent.*`、`middleware.*`、`observer.*`）严禁直插主侧边栏**，统一聚合在对应固定工作区内。
2. **4 套标准页面模板（`PageLayout`）**：插件仅声明 `MasterDetail`（左列表+右详情）、`GridCards`（响应式卡片+右侧抽屉）、`FormSettings`（分组表单）或 `Dashboard`（指标+图表+明细表），由宿主 `desktop::ui` 统一视觉渲染。
3. **3 个宿主内置高阶声明组件与安全降级**：`zenpie-decl` 原生提供 `SettingType::KeyPool`、`SettingType::AgentTargets`、`SettingType::LoadMode`；全部 `Node` 枚举带 `#[non_exhaustive]` + `Node::Unknown` 逐节点降级；SVG 图标经 `usvg` 清洗（`<= 32 KB`）；权限审批、独占切换与写盘 Diff 均为系统原生对话框，插件无法伪造。

---

## 5. 通用 Agent 接入中心：四维编排与 `Plan-Only` 安全落盘

1. **四维正交 Profile 编排**：按 Global / Project Profile 组合 ① **模型与路由**（`provider.*` + `router`）、② **MCP**（目标 Agent 勾选条目 + 静/动态模式）、③ **Skills**（目标 Agent 勾选技能 + 静/动态模式）、④ **WebSearch 与 `AGENTS.md` 指令规则**。
2. **首批 6 家独立 `agent.*` 插件 + `Plan-Only` 沙箱落盘**：
   - 首批覆盖 **`opencode`、`claude`、`codex`、`pi`、`dsh`、`zed`** 六家独立插件，更多 Agent 由社区独立仓库按需扩展。
   - 插件仅通过受限只读 `host-local-probe` 探测声明过的 `agent_paths` 与 `probe_binaries`，输出结构化 **`SyncPlan`**（`EditStructured`、`EditManagedMarkdown`、`SyncSkill`、`ManageOwnedFile`），绝不直接写盘。
   - 宿主复核路径白名单并自动创建快照备份，经用户确认 Diff 后，由 **`zenpie-edit`**（保留注释、缩进、BOM 与 CRLF）、**受管区块引擎**（`<!-- zenpie:begin ... sha256="..." -->` 哈希漂移保护）及跨平台目录映射器原子落盘，随时支持一键回滚或干净解绑。

---

## 6. 通信、鉴权与纯 Rust 密钥体系

- **双端口物理隔离**：推理与 MCP 面（默认 `127.0.0.1:3625`：`/v1/*`、`/mcp`、`/healthz`）用 API Key 哈希鉴权（按目标 Agent 收窄模型、MCP 与 WebSearch 可见范围）；管理面（默认 `127.0.0.1:3626`：`/api/v1/*`、`/api/v1/events` SSE、`/healthz`）用多设备组 `X-Zenpie-Admin-Key` 哈希鉴权（纯 Rust `sha2` + `subtle` 常量时间比对）。
- **纯 Rust 凭证加密（`enc:v1:`）**：上游账号、多 Key 池与插件 `secret` 设置全用纯 Rust `aes-gcm` + `hkdf` 加密落盘；主密钥按平台自 `ZENPIE_MASTER_KEY`、Keychain、DPAPI 或 Secret Service / `0600` 文件加载；鉴权或密钥文件读取失败一律拒绝启动（fail-closed）。

---

## 7. 纯 Rust 技术栈（零 C 编译规范）

| 领域 | 技术选型 | 零 C 编译说明 |
| --- | --- | --- |
| 异步与 HTTP 服务端 | `tokio` + `axum` + `hyper` 1.x + `tower` | `tokio` 官方纯 Rust 异步服务端栈 |
| HTTP 客户端 | **`reqwest`（`default-features = false`，开 `rustls-tls-no-provider`、`http2`、`stream`、`charset`）** | 注入纯 Rust `CryptoProvider`，零 C 编译，统一代理、重定向与流式传输 |
| TLS 与密码学 | `rustls`（禁默认特性）+ `rustls-graviola`（或 RustCrypto Provider）+ `rustls-native-certs` + `webpki-roots`；`aes-gcm`、`chacha20poly1305`、`hkdf`、`sha2`、`hmac`、`subtle`、`getrandom` | 全套纯 Rust 实现，**严禁 `ring`、`aws-lc-rs`、`openssl-sys`** |
| 归档与压缩 | `tar` + `flate2`（纯 Rust `miniz_oxide` / `zlib-rs` 后端） | 打包 `.zenpie-plugin`（`.tar.gz`），**严禁 `zstd-sys`、`libz-sys`、`bzip2-sys`** |
| 插件双引擎 | `wasmtime`（禁默认特性与 `cache`，开 `runtime`/`cranelift`/`component-model`/`async`）+ `wit-bindgen`；**`abi_stable` + `async_ffi` + `libloading`** | 自管 `.cwasm` 缓存；纯 Rust 布局核验与异步 FFI，零 C 代码 |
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
│   ├── zenpie-decl/                # 独立发版：布局模板、KeyPool/AgentTargets/LoadMode 与 SyncPlan
│   ├── zenpie-abi/                 # 独立发版：WIT 绑定与 abi_stable 纯 Rust 契约
│   ├── zenpie-plugin/              # 独立发版：插件作者统一纯 Rust SDK（双端编译）
│   ├── zenpie-plugin-test/         # 独立发版：FakeHost、越权/基数冲突检测与 dump_decl 一致性套件
│   ├── zenpie-api/  zenpie-client/ # 管理 API 契约与纯 Rust reqwest 客户端
│   ├── zenpie-edit/ zenpie-x/      # 保格式编辑器与三平台系统原语
│   ├── zenpie-host/ zenpie-core/   # 核心加载器/能力总线 + 网关双平面/KeyPool/加密存储
│   └── zenpied/  zenpie-agent/  desktop/  # 守护进程、本地加载器与 gpui 桌面端
├── tools/zenpie-preview/           # 插件声明式界面离线预览工具
└── tests/{deps,e2e}/               # 依赖树零 C 守门、架构解耦守门与端到端测试

# 仓库 2：ZenAppDev/zenpie-plugins（独立插件仓库，按类别分目录，仅依赖公开 zenpie-plugin / zenpie-decl）
zenpie-plugins/
├── core/                           # 4 个独占总控插件
│   └── {router-core,mcp-hub,skills-hub,websearch-hub}/
├── providers/                      # 多例模型供应商插件
│   └── std/                        # id: provider-std
├── agents/                         # 首批 6 家独立 Agent 插件（id: agent-opencode .. agent-zed）
│   └── {opencode,claude,codex,pi,dsh,zed}/
└── registry.json                   # 目录索引（经 path 指向源码目录与 Release 包；本地仍平铺安装至 <plugins-dir>/<id>/）
```

**自动化架构守门（`tests/deps`）**：① 依赖树严禁引入未审计的 C 源码依赖（封禁 `aws-lc-sys`、`openssl-sys`、`zstd-sys`、`libz-sys`、`bzip2-sys`、`libsqlite3-sys`，网关侧严禁 `ring`，`wasmtime` 选型见 §11）；② 插件与主仓库物理分离，天然杜绝内核特权；③ `desktop` UI 层不依赖 `zenpie-core`/`zenpied`/`zenpie-plugin`，`zenpied` 不依赖图形框架与 `zenpie-agent`。

### 8.2 CI/CD 发版与 OTA 自更新总览

完整三平台 CI 矩阵、发版脚本门禁、打包签名策略、双进程纯 Rust OTA 状态机及多仓协同详见 **[04-cicd-ota.md](04-cicd-ota.md)**。核心设计要点：

- **受控 `[release]` 四段发版流水线**：PR 仅做三平台全量检查与发版脚本自测，永不发版；仅当 `main` 推送（非 bot）包含 `[release]` 标记且 `CHANGELOG.md` 具备真实变更说明时，才在临时引用 `ci/release-<ver>-<run_id>` 上统一锁定版本并并行构建三平台产物，全绿后发布 GitHub Release 与 `.sha256` sidecar，再无强推推进 `main` 并回收临时引用（[04-cicd-ota.md §2–§3](04-cicd-ota.md)）。
- **三平台对等产物与分阶段签名**：同步产出桌面套件（`zenpie-desktop` + 同版本 `zenpied`）与独立无头 `zenpied`（含多架构 OCI 镜像）；早期 0→1 阶段免外部证书依赖（macOS ad-hoc `.dmg` + 全量 `.sha256`），公开版本 `v0.1+` 切入 Developer ID 公证与 Authenticode 签名（[04-cicd-ota.md §4](04-cicd-ota.md)）。
- **双进程纯 Rust OTA 与崩溃韧性对账**：复用纯 Rust `reqwest` + `rustls-graviola` + 流式四重 SHA-256 校验，将验证后的双二进制持久暂存至 `<data-dir>/update/` 并立即装弹替换器（Windows 自拷贝脱离 helper + 排他锁；Unix 严格单引号原子 `mv` 新 inode）；替换前经 `daemonctl` 优雅排空本地 `zenpied`，启动期自动对账（3 次失败熔断防死循环），默认不越界且无遥测（[04-cicd-ota.md §5](04-cicd-ota.md)）。
- **三类产物解耦协同**：主仓运行时（`vX.Y.Z`）、4 个独立发版契约 crate（crates.io）与 `ZenAppDev/zenpie-plugins`（`<plugin-id>-v<ver>` + `registry.json`）各自按语义版本独立演进（[04-cicd-ota.md §6](04-cicd-ota.md)）。

---

## 9. 风险与验证

| 风险 | 对策 / 验证方式 |
| --- | --- |
| 纯 Rust `reqwest` + `rustls-graviola` 复杂代理与证书链兼容性 | M0 实测主流模型/搜索 API、HTTP/SOCKS5 代理与企业自签 CA，`cargo tree` 验零 `cc` |
| 全插件化与跨槽位总线延迟开销 | `BodyHandle` 零拷贝直通 + `.cwasm` 预编译缓存 + 内存态总线；M0 压测附加开销 `< 1 ms` |
| 独占切换或静/动态模式即时切换并发竞态 | `ArcSwap` 原子切流 + single-flight 懒加载 + 变更即时触发目标 Profile 重新同步 |
| 插件 UI 体验割裂或侧栏膨胀 | 强制固定主骨架 + 仅独占总控进能力中心 + 4 套标准模板 + 原生系统弹窗 |
| 三平台运行期系统差异 | M0 实测 Windows 动态库副本与 RDP WARP、Linux Wayland/X11（macOS 公证、打包签名与 OTA 替换风险见 [04-cicd-ota.md §8](04-cicd-ota.md)） |
| `wasmtime` 极小 C 编译与零 C 边界冲突 | `wasmtime` 构建会编 `helpers.c`（Windows 另编 `windows.c`），无法靠 feature 关闭；M0 先收敛 §11 的 `wasmtime` 三选一再落地 Wasm 运行时原型（Stage 3–7） |

---

## 10. 分期

| 阶段 | 核心交付 | 完成标准 |
| --- | --- | --- |
| **M0 加载器与布局原型** | 纯 Rust `reqwest` + `tests/deps` 与三平台 CI 守门；`zenpie-host` Stage 0–2 静态扫描、独占互斥、总线与 `KeyPool`；`gpui-component` 主骨架与 4 套模板三平台实跑；**Wasm 运行时原型（[03-plugin-abi.md §7](03-plugin-abi.md) 的 Stage 3–7、`.cwasm < 5 ms`）取决于 §11 的 `wasmtime` 三选一决策** | 网关零 C 守门按决策口径全绿；Stage 0–2、独占互斥与 `KeyPool` 全绿；`wasmtime` 三选一定案后补齐 Wasm Stage 3–7（`.cwasm < 5 ms`、流式开销 `< 1 ms`）与故障隔离；三平台截图 |
| **M1 网关与首批网关插件** | `zenpied` 双平面底座与加密存储；建 `ZenAppDev/zenpie-plugins` 交付 `router-core`、`provider-std`、首个订阅插件、`mcp-hub`、`websearch-hub`；落地 `[release]` 发版流水线与脚本自测 | 装入插件后模型流式推理、多 Key 冷却回退、联网搜索与静/动态 MCP 全通；内部干跑三平台发版与 OTA 冒烟 |
| **M2 桌面端与首批 6 家 Agent** | 桌面端主骨架、能力中心导航与 `daemonctl`；`zenpie-agent` 与 `zenpie-edit`；`skills-hub` 与 `agent-{opencode,claude,codex,pi,dsh,zed}`；双进程 OTA 原子替换与启动对账（[04-cicd-ota.md §7](04-cicd-ota.md)） | 三平台界面自由勾选 MCP/Skills/WebSearch 分配与静/动态模式，Diff 预览落盘与回滚全通；三平台实机 OTA 升级全通（首个公开版 `v0.1`） |
| **M3 多实例与社区生态** | 多实例管理；对接 `registry.json` 与任意社区 GitHub 仓库一键安装/独占切换；`zenpie-preview`；`api`/`abi`/`decl` 定版 `1.0` | 社区新建 GitHub 仓库数分钟即可开发发布新供应商、新 Agent 或替代型独占插件 |
| **M4 生态深化** | 开放更多 `middleware.*`、`observer.*` 插件与跨设备配置同步 | — |

---

## 11. 待决策事项

1. **命名与标识**：暂用 `zenpied`、ZenPie Desktop、`.zenpie-plugin`、环境变量前缀 `ZENPIE_`、管理 header `X-Zenpie-Admin-Key`、默认端口 `3625`/`3626`（dev `3635`/`3636`），bundle id 建议 `io.github.zenappdev.zenpie`（dev 加 `.dev`）。
2. **`websearch-hub` 内部扩展粒度**：是在 `websearch-hub` 内置常见搜索源 + 自定义 HTTP 模板与 `KeyPool` 调度，还是进一步支持挂接二级搜索引擎子插件？
3. **远端无头实例默认后端策略**：建议官方 Docker 镜像默认只开放 `declarative` 与 `wasm` 插件（`--allow-dylib-plugins=false`），需加载 `rust-dylib` 时显式开启。
4. **`wasmtime` 三选一（决定 Wasm 运行时原型 [03-plugin-abi.md §7](03-plugin-abi.md) 的 Stage 3–7 与 `.cwasm < 5 ms` 实现路径）**：实测 `wasmtime` 构建期会编译极少量 C 辅助代码（`helpers.c`，Windows 上另含 `wasmtime-internal-fiber` 的 `windows.c`），无法靠 feature 关掉，须在落地 Wasm 运行时原型前从三条路线中定案：
   - **方案 A（换纯 Rust Wasm 引擎，如 `wasmi`）**：保持网关全树 `CC=/bin/false` 真·零 C 编译；代价是无 Cranelift 原生 AOT，需重新评估 `.cwasm < 5 ms` 目标与 WASI P2 Component Model 完整度。
   - **方案 B（保留 `wasmtime`，对极小 C 辅助文件登记白名单）**：完整保留 WASI P2 Component Model 与 `.cwasm < 5 ms` AOT 预编译；代价是将零 C 红线收窄为「网关核心（HTTP/TLS/密码学/归档/存储）零 C，审计白名单豁免 `wasmtime` 极小 C 辅助文件」（同时 macOS 公证需附 `allow-jit`）。
   - **方案 C（网关侧仅跑 `declarative` + `rust-dylib`，Wasm 下沉桌面端或独立执行器）**：保持无头 `zenpied` 真·零 C 编译；代价是与待决策项 #3（远端 Docker 默认仅开放 `declarative`/`wasm`）存在张力，需重新权衡远端无头扩展形态。
