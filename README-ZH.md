<div align="center">
  <h1>
    <img alt="ZenPie" src="assets/banner/zenpie-banner-dotmatrix.png" width="1440">
  </h1>
  <p><strong>面向多款 AI 编程工具的轻量桌面工作台</strong></p>
  <p>ZenPie 把你的 API 密钥、模型供应商、MCP 服务与技能集中在一处，并替你写好各款 AI 编程工具的配置文件。</p>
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

**Windows** 与 **macOS** 只提供一个 `zenpie` 程序。在终端里它默认是 CLI 和本地后台服务；加 `--gui` 就打开桌面界面。打开桌面界面时会一并启动本地服务。

**Linux** 只提供官方多架构 Docker 镜像 `ghcr.io/zenappdev/zenpie`，支持 `linux/amd64` 与 `linux/arm64`。

[官方网站](https://zenappdev.com/) · [GitHub Releases](https://github.com/ZenAppDev/zenpie/releases)

| 平台 | 安装包 / 镜像 | 怎么装、怎么开 |
| --- | --- | --- |
| **macOS**（Apple 芯片） | `zenpie-v<ver>-aarch64-apple-darwin.dmg`<br>`zenpie-v<ver>-aarch64-apple-darwin.tar.gz` | **桌面端 + CLI。** 把 `ZenPie.app` 拖进「应用程序」再打开，它会自动设好 `ZENPIE_GUI=1`。也可以在终端运行 `./zenpie --gui` 或 `./zenpie serve`。 |
| **Windows**（x64 或 ARM64） | `zenpie-v<ver>-*-pc-windows-msvc.zip` | **桌面端 + CLI。** 解压后双击 `zenpie.exe`，或运行 `.\zenpie.exe --gui`。发布版第一次打开会把自己装到 `%USERPROFILE%\.zenpie\bin\zenpie.exe`，并创建桌面和开始菜单快捷方式。设 `ZENPIE_NO_INSTALL=1` 就是便携模式。 |
| **Linux**（x64 或 ARM64） | `ghcr.io/zenappdev/zenpie:latest`<br>`ghcr.io/zenappdev/zenpie:v<ver>` | **只有 Docker 服务器。** 用 Docker 直接跑，不需要 X11 或 Wayland。用 `zenpie://connect?...` 配对码连到 Windows 或 macOS 桌面端。 |

### 接入第一款 AI 编程工具

1. **装好你要用的工具适配器。** 打开「插件管理 → 插件市场」，按需选择你正在用的 AI 编程工具适配器。看清它申请的权限再安装。
2. **先预览，再写入。** 打开「AI 工具」，确认配置改动后再写入磁盘。ZenPie 会备份原文件，并保留你原有的注释和格式，随时可以还原。

## 连接远程 Docker 服务器

在家里的 NAS、局域网里的 GPU 机或云端 Linux 服务器上跑 ZenPie：

```bash
docker run -d --name zenpie \
  -p 3625:3625 -p 3626:3626 \
  -v zenpie-data:/data \
  ghcr.io/zenappdev/zenpie:latest
```

- **配对码只打印一次。** 首次启动时，如果没设 `ZENPIE_MASTER_KEY`，`zenpie serve` 会生成 `/data/master.key`，签发一把**管理密钥**和一把 **AI 调用密钥**，并在 `docker logs zenpie` 里打印一个连接信息框。框里是 `zenpie://connect?url=...&key=...` 配对码。
- **在桌面端管理这台服务器。** 在顶栏点 **`本机 ▾ → + 连接远程服务器…`**，或把配对码粘进 `Ctrl/Cmd + K`。顶栏能在「本机」和「远程服务器」之间切换，你就能在桌面端直接管理那台机器上的供应商、密钥、路线、插件、MCP 服务和日志。本机发出的 AI 请求也会经过它。
- **随时用 CLI 换密钥。** 在容器里，或任意本地服务上执行：

```bash
zenpie key pair --url https://ai.example.com:3626
zenpie key list
zenpie key add --api --label laptop
```

## 能做什么

### 共用模型供应商、轮换密钥、提供工具认得的接口

- **供应商与多把密钥。** 按品牌分组，在同一页里添加并测试密钥。ZenPie 会轮流使用这些密钥，或按优先级先用靠前的；某把密钥被限流就先冷却。模型目录按需由 `tools-model-catalog` 插件加载，订阅额度和按量余额可在「模型供应商 → 密钥与接入」与「用量与额度」查看。
- **一套接口对接所有工具。** 宿主提供 OpenAI Chat（`/v1/chat/completions`）、OpenAI Responses（`/v1/responses`）、Anthropic Messages（`/v1/messages`）、Gemini（`/v1beta/models/...`）以及标准透传接口（`/v1/embeddings`、`/v1/rerank`），协议插件也可动态声明额外的厂商端点。请求格式和上游一致时，宿主不改动内容，把上游返回的数据直接转给调用方。选路线和转换格式交给 `router` 与 `protocol` 槽位插件（[ADR-0023](docs/adr/0023-Pluginize-gateway-routing-and-protocol-codecs-wi.md)、[ADR-0024](docs/adr/0024-Pluginize-gateway-catalog-telemetry-mcp-and-sync-planning.md)）。没装这两个插件，`{provider}/{model}` 直连照样能用。

### 按工具开关 MCP 服务与技能

- **一张表，一个格子管一个工具。** 装上 `mcp` 与 `skills` 核心组件后，在一张全宽表格里操作。一行是一个 MCP 服务（远程 HTTP 或 stdio）、一个自动反射的 `tools` 扩展插件，或一项 `SKILL.md` 技能。每一列是一款你装好的 AI 编程工具，点一格就是给这款工具开关这一项。点列头一次开关整列。两个 hub 会按插件元数据归并工具并依据规范标识去重服务。
- **用到时才给 AI 看完整列表。** 每一项要么一直开着，要么等某个工具用到时才加载。后一种模式下，ZenPie 先给 AI 工具名和简介，再给一个 `zenpie-skills` 路由技能，需要时去取完整定义。搜索同时匹配中英文名。
- **逛目录，或者直接粘贴。** 同一页里能浏览当前活跃 `mcp` / `skills` 插件声明的目录与社区来源，以及包含多个技能的 Git 仓库。你也可以直接粘 `mcpServers` JSON、MCP 地址或 `owner/repo` 链接。粘贴的 JSON 里的密钥会被打码，安装前还会核对提交。

### 安静的石墨界面、托盘图标与私密同步

- **石墨界面、实时阶段流向图、上下文拆解、托盘图标。** 默认是 `GraphiteLight` 和 `GraphiteDark` 两套配色，还能换别的主题，强调色按 WCAG AA 对比度检查过。总览页实时绘制每次请求的执行阶段（连接、思考、调用工具、回答），完成后顺滑退出且空闲零占用。装上可选的用量统计观察者插件后，点开请求详情即可用交互式面积图 / 全宽 20×10 华夫格查看上下文窗口构成与按需加载的脱敏提示词预览；在托盘小窗里点任意请求记录也会直接跳到主窗口打开详情抽屉。字体方案随时切换，不用重启；系统默认排在最前，开源字体点了才下载。关掉窗口后 ZenPie 留在托盘里，占用很小；更新只发一个程序文件。[桌面端界面规则](docs/architecture/02-layout.md)
- **用自己的私有 GitHub 仓库同步多台电脑。** 路线、供应商布局和配置方案在你的 Mac 与 Windows 电脑之间同步，密钥可以端到端加密。`tools-git-sync` Wasm 插件通过 HTTPS 访问 `api.github.com`，先算出三方合并，有冲突先给你看再动手。不需要系统里装 `git`，也不需要第三方的云账号。[多设备同步](docs/architecture/11-cross-device-sync.md)

## 总体架构

<a href="https://zenappdev.github.io/zenpie/zenpie-architecture.html">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/architecture/assets/zenpie-architecture-dark.png">
    <img alt="ZenPie 单二进制架构总览" src="docs/architecture/assets/zenpie-architecture.png">
  </picture>
</a>

[官方网站](https://zenappdev.com/) · [在线交互架构图](https://zenappdev.github.io/zenpie/zenpie-architecture.html) · [HTML 源码](docs/architecture/assets/zenpie-architecture.html) · [总体架构](docs/architecture/01-architecture.md)

| 运行模式 | 它做什么 |
| --- | --- |
| **`zenpie --gui`**（`zenpie-desktop`） | 运行 `zenpie-agent`，加载本机的 `skills` 与 `agent` 插件。它负责管理 `$ZENPIE_SKILLS/**` 下按提交锁定的远端技能并保护用户本地技能，写配置文件时不动原有格式；并按 `zenpie-decl` 声明渲染插件的设置表单、状态视图与快捷动作。顶栏能在「本机」和「远程服务器」两个工作区之间切换，同一份程序会拉起本地 `zenpie serve`。 |
| **`zenpie serve`**（`zenpie-gateway`） | 在 `:3625` 提供 AI 接口与 `/mcp`，在 `:3626` 提供要密钥的管理接口。宿主只留基础部分：协议表、`{provider}/{model}` 直连、每个供应商一把加密的密钥池、格式已经对得上时原样转发请求体。选路线、转换格式、补齐模型目录、算同步三方合并都交给插件；缺 `router` 或 `protocol` 插件时，这些请求会被拒绝。宿主的代码里不写死任何官方插件 ID，[`tests/deps`](tests/deps/src/plugin_boundary.rs) 里的检查会盯住这一点。`zenpie-core`、`zenpie-host` 和 `zenpie-gateway` 里没有 C 代码。`zenpie` 程序另外启用审计过的 `mimalloc`（Windows MSVC 还启用 `vc-ltl`），加 `--no-default-features` 就只构建无界面版本。[ADR-0023](docs/adr/0023-Pluginize-gateway-routing-and-protocol-codecs-wi.md) · [ADR-0024](docs/adr/0024-Pluginize-gateway-catalog-telemetry-mcp-and-sync-planning.md) · [ADR-0021](docs/adr/0021-Use-CPUI-with-zero-C-guard.md) · [ADR-0020](docs/adr/0020-Unify-desktop-and-gateway-into-single-zenpie-binary.md) |

## 插件生态

- **已安装、插件市场与权限。** 两个视图：**已安装** 列出你装过的，**插件市场** 列出能装的。插件市场把插件分成 **全部**、**核心组件**、**模型供应商**、**AI 工具**、**实用工具**、**请求处理** 和 **用量统计**。每次安装、每次新增权限，都要对着一份取自插件源码的 SHA-256 摘要逐项确认。[官方插件仓库](https://github.com/ZenAppDev/zenpie-plugins) · [插件发现与更新决策](docs/adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md)
- **两类插件怎么开发。** Core Wasm 插件是一个 `.wasm` 文件，在 `wasmi` 沙箱里跑，接口约定见 [03-plugin-abi.md](docs/architecture/03-plugin-abi.md)。声明式插件不带代码：它只声明自己要哪些设置项、按钮和状态条目，由桌面端画出来；约定写在 [`crates/zenpie-decl/src/lib.rs`](crates/zenpie-decl/src/lib.rs)。两类都用 `zenpie-plugin` 开发（可选的 `testing` 特性会跑合规检查），界面用 `zenpie-preview` 离线预览。[变更日志](CHANGELOG.md)

## 开发指引

用 `rustup` 安装 Rust。[`rust-toolchain.toml`](rust-toolchain.toml) 跟随 `nightly` 渠道，不锁日期，并带上 `wasm32-unknown-unknown` 目标。

各平台的开发配置、端到端测试夹具和文档检查见[开发环境搭建](docs/guides/dev-environment.md)与[协作指南](CONTRIBUTING.md)。

PR 必须通过的检查包括 `fmt`、`deps`、`gateway-zero-c`、`publishable`、`check-release` 与 `Project Harness`（`npm run context:check`）。`clippy` 与全量测试建议本地运行，也会在手动 `workflow_dispatch` 且 `release_mode=none` 时执行。

本地构建用 `cargo run --locked -p zenpie -- --gui`；只想跑后台服务，用 `cargo run --locked -p zenpie --no-default-features -- --home target/dev-gateway serve`。

## 许可证

[MIT](LICENSE)
