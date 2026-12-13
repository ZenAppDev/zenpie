<div align="center">
  <h1>
    <img alt="ZenPie" src="assets/banner/zenpie-banner-dotmatrix.png" width="1440">
  </h1>
  <p><strong>面向多款 AI 编程工具的轻量桌面工作台</strong></p>
  <p>在一处统一管理模型供应商、自动备用路线、MCP 服务、技能库与远程 Docker 服务器。<br>
  基于纯 Rust 零 C 内核与可插拔插件架构构建。</p>
  <p>
    <a href="https://zenappdev.com/"><img alt="官方网站" src="https://img.shields.io/badge/%E5%AE%98%E7%BD%91-zenappdev.com-1C1C21?style=for-the-badge"></a>
    <a href="https://github.com/ZenAppDev/zenpie/releases"><img alt="下载 ZenPie" src="https://img.shields.io/badge/%E4%B8%8B%E8%BD%BD%20ZenPie-2563EB?style=for-the-badge"></a>
    <br><sub>Windows · macOS · Docker (Linux)</sub>
  </p>
  <p>
    <a href="https://zenappdev.com/">官方网站</a> ·
    <a href="#快速开始">快速开始</a> ·
    <a href="#连接远程-docker-服务器">远程服务器</a> ·
    <a href="#总体架构">总体架构</a> ·
    <a href="https://github.com/ZenAppDev/zenpie-plugins">官方插件</a> ·
    <a href="docs/INDEX.md">文档</a> ·
    <a href="README.md">English</a>
  </p>
</div>

## 快速开始

### 安装 ZenPie

**Windows** 与 **macOS** 提供单一 `zenpie` 安装包，同一份程序既支持终端 CLI / 本地后台服务（默认），也支持原生桌面界面（`--gui`），打开桌面界面时自动启动本地服务。**Linux** 统一通过官方多架构 Docker 镜像 `ghcr.io/zenappdev/zenpie`（`linux/amd64` + `linux/arm64`）部署，不再单独分发原生 Linux 二进制包。[官方网站](https://zenappdev.com/) · [GitHub Releases](https://github.com/ZenAppDev/zenpie/releases)

| 平台 | 安装包 / 镜像 | 启动与安装方式 |
| --- | --- | --- |
| **macOS**（Apple 芯片） | `zenpie-v<ver>-aarch64-apple-darwin.dmg`<br>`zenpie-v<ver>-aarch64-apple-darwin.tar.gz` | **桌面端 + CLI**。将 `ZenPie.app` 拖入「应用程序」后打开（自动设置 `ZENPIE_GUI=1`），或在终端运行 `./zenpie --gui` / `./zenpie serve`。 |
| **Windows**（x64 或 ARM64） | `zenpie-v<ver>-*-pc-windows-msvc.zip` | **桌面端 + CLI**。解压后双击 `zenpie.exe`（或运行 `.\zenpie.exe --gui`）。发布版首次打开界面会免管理员权限安装到 `%USERPROFILE%\.zenpie\bin\zenpie.exe` 并创建桌面与开始菜单快捷方式（设 `ZENPIE_NO_INSTALL=1` 为便携模式）。 |
| **Linux**（x64 或 ARM64） | `ghcr.io/zenappdev/zenpie:latest`<br>`ghcr.io/zenappdev/zenpie:v<ver>` | **Docker 远程服务器**。零图形依赖一键运行，通过配对码 `zenpie://connect?...` 直接连入 Windows / macOS 桌面端统一管理。 |

### 接入第一款 AI 编程工具

1. **安装工具适配器。** 打开「插件管理 → 插件市场」，选择你正在使用的 AI 工具（官方支持 **OpenCode、Claude Code、Codex、Pi、DSH、Zed**），核对所需权限后安装启用。
2. **预览变更并安全写入。** 在「AI 工具」页先预览配置文件改动，确认无误后再写入。ZenPie 会自动备份原文件并保留原有注释与格式，随时可一键还原。

## 连接远程 Docker 服务器

在家里 NAS、公司局域网 GPU 机或云端 Linux 服务器上一行命令启动 ZenPie：

```bash
docker run -d --name zenpie \
  -p 3625:3625 -p 3626:3626 \
  -v zenpie-data:/data \
  ghcr.io/zenappdev/zenpie:latest
```

- **首次启动自动打印配对码。** 首次运行 `zenpie serve` 时，若未设置 `ZENPIE_MASTER_KEY` 会自动生成 `/data/master.key`，签发初始**管理密钥**与 **AI 调用密钥**，并在 `docker logs zenpie` 中**仅首次显示一次**包含 `zenpie://connect?url=...&key=...` 的连接信息框。
- **桌面端一键配对与直接管理。** 在 Windows 或 macOS 桌面端顶栏点击 **`本机 ▾ → + 连接远程服务器…`**（或在 `Ctrl/Cmd + K` 命令面板直接粘贴配对串）即可完成连接。顶栏可随时在 **`本机`** 与 **`远程服务器`** 之间切换，直接在图形界面管理远程服务器上的模型、密钥、备用路线、插件、MCP 服务与运行日志，同时支持将本机 AI 请求单跳转发到该服务器。
- **随时通过 `zenpie key` 管理密钥。** 在容器内或任意本地服务上均可随时生成新配对码或轮换密钥：

```bash
zenpie key pair --url https://ai.example.com:3626
zenpie key list
zenpie key add --api --label laptop
```

## 能做什么

### 共享模型供应商、多密钥轮换与接口格式兼容

- **供应商与多密钥自动轮换。** 按品牌清晰管理供应商，页内直接添加并测试多把密钥（支持轮询或顺次优先备用，遇到限流自动冷却恢复），按需借助 `tools-model-catalog` 插件丰富完整模型能力目录，并统一查看规范化的订阅窗口或按量余额。
- **网关端点与插件格式转换。** 宿主提供 OpenAI Chat（`/v1/chat/completions`）、OpenAI Responses（`/v1/responses`）、Anthropic Messages（`/v1/messages`）与 Gemini（`/v1beta/models/...`）端点，同格式请求零拷贝直通。智能选路、跨格式转换、声明式遥测规则与入站路由特征检测由 `router-core`、`protocol-bridge` 插件承担（见 [ADR-0023](docs/adr/0023-Pluginize-gateway-routing-and-protocol-codecs-wi.md)、[ADR-0024](docs/adr/0024-Pluginize-gateway-catalog-telemetry-mcp-and-sync-planning.md)）；未安装时 `{provider}/{model}` 直连仍可用。向量与重排等非对话接口（`/v1/embeddings`、`/v1/rerank`、`/v1/systemone`）按原格式直通。

### 二维开关矩阵分配 MCP 服务与技能库 + 页内发现黄页

- **按 AI 工具一键开关的二维矩阵与渐进式披露。** 安装 `mcp-hub` 与 `skills-hub` 核心组件后，在一张全宽二维表格里为每款已装 AI 工具勾选远程 HTTP/stdio MCP 服务、联网搜索（`web_search` / `fetch`）、媒体生成与 `SKILL.md` 技能，支持按列全开/全关、由插件驱动的工具分组归一与服务去重，以及「常驻 / 按需」加载；按需模式自动下发动态 MCP 能力说明、中英词干排序搜索、按工具隔离的 MCP 摘要以及按需加载的 `zenpie-skills` 路由技能。
- **页内发现黄页与粘贴即导入。** 在页内直接浏览 4 大 MCP 黄页源（`mcp-hub` 提供的精选元数据、Official Registry、Glama、Smithery）以及 `skills-hub` 精选推荐 / `skills.sh` / 多技能 GitHub 仓库卡片；也支持直接粘贴 `mcpServers` JSON、MCP 地址或 `owner/repo`，自动将密钥转入掩码保护并按固定提交 SHA 完成安全审阅。

### 纯净石墨界面、系统托盘与私有 Git 多设备同步

- **纯净石墨工作台、总览实时流图与低内存托盘。** 默认采用清爽耐看的「纯净石墨浅色 / 深色」主题，内置 12 套以上主题与 WCAG AA 对比度校验强调色、总览实时请求拓扑流图（请求完成后保留 10 秒并保持 `0%` 空闲 CPU 占用）、6 套跨平台精选字体方案（`系统默认` 置顶、OS 已装字体探测、基于 CPUI `0.3.0` 的实时免重启切换与按需下载开源字体）、Windows/macOS `440px` 托盘快捷浮层、关闭窗口低内存驻留以及单二进制自动更新。[界面与布局规范](docs/architecture/02-layout.md)
- **基于个人私有 GitHub 仓库的多设备同步。** 通过纯 Rust `tools-git-sync` Wasm 插件经 HTTPS（`api.github.com`）在个人多台 Mac 与 Windows 电脑间同步路线、配置编排与可选端到端加密密钥（`enc:sync:v1:`），支持三方合并规划与冲突审阅，零系统 `git` CLI 依赖且无需注册第三方云账号。[多设备同步规范](docs/architecture/13-cross-device-sync.md)

## 总体架构

<a href="https://zenappdev.github.io/zenpie/zenpie-architecture.html">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/architecture/assets/zenpie-architecture-dark.png">
    <img alt="ZenPie 单二进制架构总览" src="docs/architecture/assets/zenpie-architecture.png">
  </picture>
</a>

[官方网站](https://zenappdev.com/) · [在线交互架构图](https://zenappdev.github.io/zenpie/zenpie-architecture.html) · [HTML 源码](docs/architecture/assets/zenpie-architecture.html) · [总体架构规范](docs/architecture/01-architecture.md)

| 运行模式 | 核心职责 |
| --- | --- |
| **`zenpie --gui`**（`zenpie-desktop`） | 内嵌 `zenpie-agent` 运行本机 `skills` 与 `agent.*` 插件（只读 `$ZENPIE_SKILLS/**`、固定提交安全审阅与保格式 `SyncExecutor`），渲染 `zenpie-decl 1.1` 插件设置面板，支持顶栏在「本机」与「远程服务器」工作区间即时切换，并自动通过同份程序拉起本地 `zenpie serve`。 |
| **`zenpie serve`**（`zenpie-gateway`） | 在 `:3625` 提供 AI 接口与 `/mcp`，在 `:3626` 提供需密钥鉴权的管理接口。宿主保持薄壳形态：仅保留动态协议表、同协议零拷贝透传、`{provider}/{model}` 直连、多密钥加密轮换与零官方插件 ID 硬编码（由 `tests/deps` Rule A4 强制守门）；选路、跨格式转换、声明式遥测规则、模型目录增强与同步三方合并规划均由插件承担，缺 `router` / `protocol` 插件时返回 `503 router_plugin_required` / `503 protocol_plugin_required`。承载网关侧 7 类插件槽位（`router`、`mcp`、`protocol`、`provider`、`tools`、`middleware`、`observer`）。`zenpie-core`、`zenpie-host`、`zenpie-gateway` 保持严格 100% 零 C 编译；`zenpie` 入口按审计白名单启用 `mimalloc`（Windows MSVC 另启用 `vc-ltl`），并支持 `--no-default-features` 无头构建。[网关全插件化 ADR-0023](docs/adr/0023-Pluginize-gateway-routing-and-protocol-codecs-wi.md) · [ADR-0024](docs/adr/0024-Pluginize-gateway-catalog-telemetry-mcp-and-sync-planning.md) · [零 C 依赖决策](docs/adr/0021-Use-CPUI-with-zero-C-guard.md) · [单二进制决策](docs/adr/0020-Unify-desktop-and-gateway-into-single-zenpie-binary.md) |

## 插件生态（9 类槽位 · 7 类管理分类）

- **「已安装 / 插件市场」双视图管理。** 按 **全部**、**核心组件**（`router`、`mcp`、`skills`、`protocol`）、**模型供应商**（`provider`）、**AI 工具**（`agent`）、**实用工具**（`tools`）、**请求处理**（`middleware`）与 **用量统计**（`observer`）7 大分类浏览与管理插件。每次安装或新增权限均基于来源绑定的 SHA-256 摘要要求用户明确确认；无需新增权限的常规更新可一键完成。[官方插件仓库](https://github.com/ZenAppDev/zenpie-plugins) · [插件发现与更新决策](docs/adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md)
- **用纯 Rust 开发插件。** ZenPie 运行 `wasmi` Core WebAssembly 沙箱插件（当前 ABI `1.1`，向下兼容 `1.0`）与纯声明包，配套提供 `zenpie-plugin` SDK（含 `testing` 合规测试特性）与 `zenpie-preview` 离线界面预览工具。[插件 ABI 与 Core Wasm 规范](docs/architecture/03-plugin-abi.md) · [变更日志](CHANGELOG.md)

## 开发指引

通过 `rustup` 安装 Rust（仓库通过 [`rust-toolchain.toml`](rust-toolchain.toml) 固定 `nightly` 渠道与 `wasm32-unknown-unknown` 目标）。各平台开发配置与测试命令见[开发环境搭建](docs/guides/dev-environment.md)。

```bash
git clone https://github.com/ZenAppDev/zenpie.git
cd zenpie
cargo run --locked -p zenpie -- --gui
```

仅调试后台服务（或使用 `--no-default-features` 跳过图形依赖编译，开发数据写入 `target/dev-gateway`，打开 `http://127.0.0.1:3625/healthz` 返回 `{"ok":true}`）：

```bash
cargo run --locked -p zenpie --no-default-features -- --home target/dev-gateway serve
```

<details>
<summary><strong>贡献者检查命令与代码目录</strong></summary>

```bash
npm install
npm run context:check

cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace --exclude zenpie-e2e
```

| 模块方向 | 代码位置 |
| --- | --- |
| 统一 `zenpie` 入口（默认 CLI，`--gui` 桌面） | [`crates/zenpie`](crates/zenpie) |
| 桌面工作台界面与本机 AI 工具配置同步 | [`crates/zenpie-desktop`](crates/zenpie-desktop) · [`crates/zenpie-agent`](crates/zenpie-agent) |
| 零 C 网关、路由原语与 Wasm 插件加载器 | [`crates/zenpie-gateway`](crates/zenpie-gateway) · [`crates/zenpie-core`](crates/zenpie-core) · [`crates/zenpie-host`](crates/zenpie-host) · [`crates/zenpie-x`](crates/zenpie-x) |
| 公开契约与插件 SDK | [`crates/zenpie-abi`](crates/zenpie-abi) · [`crates/zenpie-decl`](crates/zenpie-decl) · [`crates/zenpie-api`](crates/zenpie-api) · [`crates/zenpie-plugin`](crates/zenpie-plugin) |
| 端到端测试与依赖架构守门 | [`tests/e2e`](tests/e2e) · [`tests/deps`](tests/deps) · [贡献指南](CONTRIBUTING.md) · [文档索引](docs/INDEX.md) |

</details>

## 许可证

[MIT](LICENSE)
