<div align="center">
  <h1>
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="assets/brand/png/banner/zenpie-readme-banner-dark.png">
      <img alt="ZenPie" src="assets/brand/png/banner/zenpie-readme-banner-light.png" width="1440">
    </picture>
  </h1>
  <p><strong>面向多 Agent 的轻量桌面工作台</strong></p>
  <p>在一处管理模型、MCP 工具、Skills 和联网搜索。<br>
  ZenPie 采用纯 Rust 内核与可替换插件。</p>
  <p>
    <a href="https://github.com/ZenAppDev/zenpie/releases"><img alt="下载 ZenPie" src="https://img.shields.io/badge/%E4%B8%8B%E8%BD%BD%20ZenPie-2563EB?style=for-the-badge"></a>
    <br><sub>预发行版 · macOS · Windows · Linux</sub>
  </p>
  <p>
    <a href="#快速开始">快速开始</a> ·
    <a href="#总体架构">总体架构</a> ·
    <a href="https://github.com/ZenAppDev/zenpie-plugins">插件目录</a> ·
    <a href="#开发指引">开发指引</a> ·
    <a href="docs/INDEX.md">文档</a> ·
    <a href="README.md">English</a>
  </p>
</div>

## 快速开始

### 安装 ZenPie

下载对应平台的统一 `zenpie` 安装包。macOS 与 Windows 提供含桌面界面（`--gui`）和 CLI/网关（默认）的统一单二进制，打开桌面界面时自动拉起同份二进制的本地网关；Linux 与 Docker 统一提供零图形依赖的纯无头 CLI/网关版。[GitHub Releases](https://github.com/ZenAppDev/zenpie/releases)

| 平台 | 文件名 | 形态与启动方式 |
| --- | --- | --- |
| macOS（Apple 芯片） | `zenpie-v<ver>-aarch64-apple-darwin.dmg` | **桌面端 + CLI/网关**。将 `ZenPie.app` 拖入「应用程序」后打开（`Info.plist` 自动注入 `ZENPIE_GUI=1`）。 |
| Windows（x64 或 ARM64） | `zenpie-v<ver>-*-pc-windows-msvc.zip` | **桌面端 + CLI/网关**。解压后在资源管理器双击 `zenpie.exe`（或运行 `.\zenpie.exe --gui`）。发布版首次 GUI 启动会自动安装到 `~/.zenpie/bin/` 并创建携带 `--gui` 的桌面与开始菜单快捷方式（设 `ZENPIE_NO_INSTALL=1` 可保持便携模式）。 |
| Linux（x64 或 ARM64） | `zenpie-v<ver>-*-unknown-linux-gnu.tar.gz` | **仅无头 CLI/网关**。解压后运行 `./zenpie serve`（或使用官方 Docker 镜像 `ghcr.io/zenappdev/zenpie/zenpie`）。 |

### 接入第一个 Agent

1. **安装适配器。** 在「插件中心」选择你正在使用的 Agent 对应的适配器，例如 `agent-codex`。核对所需权限后启用插件。
2. **预览并应用变更。** 在「Agent 接入」页为该适配器点击「预览 Diff」，检查 Agent 原生配置的改动，再确认应用。ZenPie 会创建可用于回滚的备份。

### 试用独立无头网关

在任意平台的 `zenpie` 二进制、Linux 服务器或 Docker（`ghcr.io/zenappdev/zenpie/zenpie`）上直接运行无头网关。[下载](https://github.com/ZenAppDev/zenpie/releases)

```bash
./zenpie serve
```

Windows 上运行 `.\zenpie.exe serve`。打开 `http://127.0.0.1:3625/healthz`，看到 `{"ok":true}` 即表示网关已启动。网关默认监听本机回环地址，管理 API 使用 `3626` 端口。

## 能做什么

### 共享模型连接

通过 `zenpie serve` 的 OpenAI Chat、OpenAI Responses、Anthropic 与 Gemini 端点转发模型请求。内置路由引擎与四协议（12 组）兜底转换开箱可用。「路由与限制」采用内部二级导航栏，清晰划分上下文与思考强度、自定义路线与别名（自动同步的模型路线收纳在可搜索的折叠区）、协议转换矩阵与请求处理链。供应商按品牌家族与区域/计费方案两级组织，支持 `KeyPool` 轮换与故障回退、独立配额/管理密钥池（缺配额密钥时主动引导填写）、百余模型无截断滚动选择，以及跨网关目录与 AI 工具选型器的端到端模型启用过滤。

### 按 Agent 分配工具与 Skills

按需安装独立插件 `mcp-hub` 管理远程 MCP 服务、四源黄页与联网搜索工具，安装 `skills-hub` 管理 `SKILL.md` 技能（通过 POSIX 相对路径区分远端锁入技能与本机自建技能），支持完整 Schema 直出或经 `zenpie_find_tools` 按需查找。

### 预览 Agent 原生配置变更

官方适配器覆盖 **OpenCode、Claude Code、Codex、Pi、DSH 和 Zed**。「AI 工具」仅展示本机已安装的适配器插件，按模型真实能力自适应调节「思考强度」（支持思考的模型默认取最高支持档位，非思考模型隐藏档位），由桌面端预览 `SyncPlan` Diff、备份文件并应用已确认的修改，保留受支持的文件格式和注释。

### 节点联邦、本机代理与诊断日志

从桌面界面管理本地或远端 `zenpie` 网关实例，按安全域控制单跳对等节点访问。本机网络代理统一配置在 `~/.zenpie/config/network.toml`（不进入 Git 同步），按日滚动运行日志落盘至 `~/.zenpie/logs/`（默认保留 7 个文件）。

### Material 3 工作台与系统托盘

桌面端采用 Google Material 3 色调框架与日常中文文案，内置 12 套主题（实体双色、原生磨砂与双极性半透明渐变）、10 种通过 WCAG AA 校验的强调色（160 组配色全覆盖）、7 套精选字体方案（实时检测本机已装字体，支持按需一键下载开源字体至 `~/.zenpie/data/fonts/` 并热加载生效）与 `90–125%` 文本缩放、顶栏更新完成提示自动收起、可折叠二级侧栏，并在「用量与请求日志」提供仅展示真实调用路径的 `Agent -> ZenPie -> Provider` 流向画布（空闲时呈现待机罗盘）。Windows 与 macOS 常驻系统托盘，提供左对齐停靠托盘上方的 `440px` 紧凑快捷浮层（点击外部自动收起）、`248px` 自绘右键菜单（区分「仅退出界面」与「全部退出」）、关闭到托盘低内存回收（空闲销毁主窗口并脱离 GPU/VSync）、`--gui --minimized` 无头静默自启、退出后快速重开的网关排空与自恢复机制，以及单二进制纯 Rust OTA 更新。[界面与布局指南](docs/architecture/02-layout.md)

## 总体架构

<a href="https://zenappdev.github.io/zenpie/zenpie-architecture.html">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/architecture/assets/zenpie-architecture-dark.png">
    <img alt="ZenPie 微内核双宿主架构总览" src="docs/architecture/assets/zenpie-architecture.png">
  </picture>
</a>

[在线交互版](https://zenappdev.github.io/zenpie/zenpie-architecture.html) · [HTML 源码](docs/architecture/assets/zenpie-architecture.html) · [架构指南](docs/architecture/01-architecture.md)

| 运行模式 | 职责 |
| --- | --- |
| **`zenpie --gui`**（`zenpie-desktop`） | 内嵌 `zenpie-agent` 本机宿主运行 `skills` 与 `agent.*` 插件（提供只读 `$ZENPIE_SKILLS/**`、固定提交安全审阅与 `SyncExecutor`），渲染 `zenpie-decl 1.1` 声明式界面，应用经用户确认的本地 Agent 配置变更，并自动通过同份二进制拉起本地 `zenpie serve`。 |
| **`zenpie serve`**（`zenpie-gateway`） | 内置模型路由、四协议兜底转换与薄宿主安全/模拟原语（`KeyPool`、`HostGrants`、`/mcp` 隔离、有界 WebSearch 模拟循环），承载 `provider.*`、`middleware.*`、`observer.*` 及独占 `router`/`mcp`/`protocol` 插件，可在本机或服务器上独立运行。推理与 MCP 共用一个监听端口，需鉴权的管理 API 使用独立端口。核心、宿主与网关库（`zenpie-core` / `zenpie-host` / `zenpie-gateway` / `wasmi` / TLS）保持严格零 C 编译；统一入口 `zenpie` 按审计白名单启用 `mimalloc`（Windows MSVC 另启用 `vc-ltl` 共享系统 CRT），并支持 `--no-default-features` 无图形依赖的无头构建。[构建依赖审计](docs/adr/0012-Allow-mimalloc-and-vc-ltl-with-core-zero-C-guard.md) · [单二进制决策](docs/adr/0020-Unify-desktop-and-gateway-into-single-zenpie-binary.md) |

内核内置路由与四协议兜底转换，并保留 MCP / Skills 的薄宿主安全原语；`mcp-hub`（远程 MCP、联网搜索与 4 源黄页）与 `skills-hub`（`skills.sh`/GitHub 发现与渐进披露）完全以独立独占插件运行，宿主不再保留内置回退（[ADR-0019](docs/adr/0019-Remove-built-in-hubs-and-yellow-pages-fetchers-w.md)）。多个 `provider`、`agent`、`middleware` 和 `observer` 插件可在同一权限门禁下并行运行。

## 插件生态

- **安装与更新插件。** 官方插件仓库提供 `registry.json` 目录，社区也可以在独立仓库发布 `.zenpie-plugin` 包。ZenPie 按来源绑定校验包摘要（覆盖旧版 `0.x` 至 `1.0.x` 迁移），支持可选的安全插件自动更新与无权限扩张时一键直接更新；全新安装、权限扩张或升格为 `rust-dylib` 时始终强制 Stage 0 人工确认。[官方插件](https://github.com/ZenAppDev/zenpie-plugins) · [插件发现与更新决策](docs/adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md)
- **开发插件。** ZenPie 采用 `1.x` 插件 ABI（`wasmi` Core WebAssembly 与纯声明包，预发布 `0.1` 已退役）及加法兼容的 `zenpie-decl 1.1` 类型化配置/动作/状态 Schema。开发时可使用 `zenpie-plugin` Rust SDK、`zenpie-plugin-test` 合规测试套件和离线预览工具 `zenpie-preview`。[插件 ABI 指南](docs/architecture/03-plugin-abi.md) · [Core Wasm ABI](docs/specs/core-wasm-abi.md) · [变更日志](CHANGELOG.md)
- **中间件、观察者与跨设备同步。** 多例 `middleware.*` 洋葱拦截链、异步只读 `observer.*` 管线与基于私有 Git 仓库的跨设备同步（支持可选 `enc:sync:v1:` 凭据加密）均已内置落地。[中间件与观察者](docs/architecture/12-middleware-and-observer.md) · [跨设备同步](docs/architecture/13-cross-device-sync.md)

## 开发指引

### 本地运行

通过 `rustup` 安装 Rust。仓库已固定工具链渠道（`nightly`）和测试夹具使用的 Wasm 目标。构建桌面端前，先准备当前系统所需的图形工具链。[工具链配置](rust-toolchain.toml) · [平台依赖](docs/guides/dev-environment.md)

```bash
git clone https://github.com/ZenAppDev/zenpie.git
cd zenpie
cargo run --locked -p zenpie -- --gui
```

桌面模式会自动以同份 `zenpie` 二进制拉起本地网关。只开发网关（或需要 `--no-default-features` 无图形依赖构建）时，在仓库根目录运行下面的命令，数据会写入 `target/dev-gateway`。打开 `http://127.0.0.1:3625/healthz`，可通过 `{"ok":true}` 确认网关已启动。

```bash
cargo run --locked -p zenpie --no-default-features -- --home target/dev-gateway serve
```

<details>
<summary><strong>贡献者环境配置与检查</strong></summary>

### 初始化项目上下文

ZenPie 使用 docstrata 管理架构决策记录（ADR）和文档索引。首次拉取项目后，使用 Node.js 18 或更高版本在仓库根目录执行以下命令。

```bash
npm install
npm run context:setup
npm run context:check
```

初始化会安装 Git 的 pre-commit 钩子。也可以随时运行 `npm run context:check`，校验文档和 ADR 索引。

### 验证改动

```bash
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets
cargo test --locked --workspace --exclude zenpie-e2e
```

端到端测试会从官方插件仓库构建夹具。开发环境指南提供夹具配置和桌面演示模式。分支和 PR 约定见贡献指南。[开发环境](docs/guides/dev-environment.md) · [贡献指南](CONTRIBUTING.md)

</details>

### 代码入口

| 开发方向 | 代码入口 |
| --- | --- |
| 统一单二进制入口（默认 CLI，`--gui` 桌面） | [统一入口](crates/zenpie) |
| 桌面界面和本地 Agent 接入 | [桌面端库](crates/zenpie-desktop) · [本地插件宿主](crates/zenpie-agent) |
| 网关、路由原语和插件加载 | [网关库](crates/zenpie-gateway) · [网关内核](crates/zenpie-core) · [插件加载器](crates/zenpie-host) |
| 插件和管理契约 | [ABI](crates/zenpie-abi) · [声明式 UI 与同步计划](crates/zenpie-decl) · [管理 API](crates/zenpie-api) |
| 集成测试和依赖检查 | [端到端测试](tests/e2e) · [依赖检查](tests/deps) |

[文档索引](docs/INDEX.md)汇总了产品原则、各项能力指南和架构决策。

## 许可证

[MIT](LICENSE)
