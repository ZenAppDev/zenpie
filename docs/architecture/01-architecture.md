# ZenPie 总体架构：纯 Rust 插件加载器与多 AI 工具接入工作台

> 核心决策：[ADR-0020](../adr/0020-Unify-desktop-and-gateway-into-single-zenpie-binary.md)（单二进制）、[ADR-0023](../adr/0023-Pluginize-gateway-routing-and-protocol-codecs-wi.md)（路由与协议插件化）、[ADR-0024](../adr/0024-Pluginize-gateway-catalog-telemetry-mcp-and-sync-planning.md)（目录/遥测/MCP/同步规划全插件化与零硬编码边界）、[ADR-0021](../adr/0021-Use-CPUI-with-zero-C-guard.md)（零 C）、[ADR-0022](../adr/0022-Store-all-secrets-as-0600-files-under-zenpie-dat.md)（`0600` 文件密钥）、[ADR-0025](../adr/0025-Sync-over-the-Slot-Tools-HTTPS-plugin-instead-of.md)（同步走 `Slot::Tools` 插件 HTTPS，不再派生 `git` 子进程）。其余规范见 [docs/INDEX.md](../INDEX.md)。

---

## 1. 薄宿主边界与二维分配模型

9 类槽位的定义、基数与宿主归属以 [`crates/zenpie-host/src/slot.rs`](../../crates/zenpie-host/src/slot.rs) 为唯一真源。代码和检查表达不了的只有下面三条边界：

- **四类核心槽位没有宿主内置业务回退**：`router`、`mcp`、`protocol`、`skills` 缺插件时直接返回 `503 router_plugin_required` / `503 protocol_plugin_required` 或安装引导，不回落到任何内置实现。
- **多例槽位不进入一级侧栏**：`provider`、`agent`、`tools`、`middleware`、`observer` 只能经 `zenpie-decl 1.1` 的配置、动作与状态组件嵌入固定工作区。
- **官方与社区同权**：宿主不硬编码任何官方插件 ID，官方插件与社区插件共用同一套公开接口与安装前权限确认。

### 1.1 二维分配矩阵（给哪些 AI 工具 · 常驻还是按需）

`MCP 服务`（含 `web_search` / `fetch`）与 `技能库` 在页内提供统一的「已添加与分配 | 发现黄页」切换：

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
| **密钥存储** | `<data-dir>/` `0600` 文件（`master.key`、`sync.key`、`desktop-nodes.json`、`desktop-agent-keys.json`）+ `enc:v1:`（零 OS 钥匙串） | 同左（`<data-dir>/` `0600` 文件 + `enc:v1:`，零 DPAPI/钥匙串） | `ZENPIE_MASTER_KEY` 或 `<data-dir>/master.key`（`0600`）+ `enc:v1:` |

---

## 3. AI 工具安全落盘与双端口鉴权

- **四维编排与 `Plan-Only` 落盘**：按全局或项目组合「模型与路线、MCP 服务、技能库、`AGENTS.md` 指令规则」。7 款官方 `agent.*` 插件（含外仓 `agent-omp`）仅通过只读 `host-local-probe` 探测白名单路径并输出 `SyncPlan`（结构化配置编辑、受管 Markdown 区块、技能目录链接/拷贝、专属文件托管）；宿主核验白名单并备份快照，经用户确认 Diff 后由 `zenpie-agent::edit` 保留原有注释与缩进原子写入，支持一键回滚。
- **双端口与加密体系**：AI 接口（默认 `127.0.0.1:3625`）使用 AI 调用密钥哈希鉴权并按目标工具收窄模型与 MCP 可见集；管理接口（默认 `127.0.0.1:3626`）使用 `X-Zenpie-Admin-Key` 常量时间哈希鉴权；所有已保存的上游密钥与插件机密字段均经纯 Rust AEAD + HKDF（`enc:v1:`）加密落盘，主密钥或密文损坏时严格拒绝启动（fail-closed）。

---

## 4. 双仓库分层守门（`tests/deps`）
仓库 1（`ZenAppDev/zenpie`）含微内核、公开契约与桌面端；仓库 2（`ZenAppDev/zenpie-plugins`）只依赖公开的 `zenpie-plugin` / `zenpie-decl`。crate 清单以根目录 `Cargo.toml` 为准，插件目录以插件仓根 `Cargo.toml` 为准，本节不另抄目录树。

[`tests/deps`](../../tests/deps) 在 CI 常驻验证四条硬边界：① `zenpie-core`、`zenpie-host`、`zenpie-gateway` 零 C 编译零豁免；② 无头 `zenpie --no-default-features` 不引入任何图形框架且仅允许入口审计白名单；③ `zenpie-desktop` 不直接依赖 `zenpie-core`、`zenpie-gateway`、`zenpie-host`、`zenpie-plugin` 或 `zenpie`，`zenpie-gateway` 不依赖图形库与 `zenpie-agent`；④ 插件边界守门（[`tests/deps/src/plugin_boundary.rs`](../../tests/deps/src/plugin_boundary.rs)）：冻结 `wit/zenpie-plugin.wit` `1.1.0` 接口、网关顶层模块白名单，并由 Rule A4 禁止 10 个核心非 UI crate 生产代码硬编码任何官方插件 ID 或 `"models.dev"`。

---

## 5. 关键标识约定

- **统一二进制与包格式**：可执行文件名为 `zenpie`（默认 CLI/后台服务，`--gui` 启动桌面），插件包后缀为 `.zenpie-plugin`，环境变量前缀为 `ZENPIE_`，管理鉴权头为 `X-Zenpie-Admin-Key`。AI 接口与管理接口默认端口分别为 `3625` 与 `3626`（常量真源见 [`crates/zenpie-api/src/lib.rs`](../../crates/zenpie-api/src/lib.rs)）。
- **macOS 与容器标识**：macOS Bundle ID 为 `com.zenappdev.zenpie`（`CFBundleExecutable = zenpie`，`LSEnvironment.ZENPIE_GUI = 1`，见 [`scripts/release/make_dmg.sh`](../../scripts/release/make_dmg.sh)）；Linux 官方容器镜像为 `ghcr.io/zenappdev/zenpie`（默认 `zenpie serve --headless`，见 [`Dockerfile`](../../Dockerfile)）。
