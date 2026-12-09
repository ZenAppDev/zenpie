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

### 安装桌面端

下载对应平台的 `zenpie-desktop` 安装包。桌面端自带 `zenpied`，打开应用时会启动本地网关。[GitHub Releases](https://github.com/ZenAppDev/zenpie/releases)

| 平台 | 文件名后缀 | 启动方式 |
| --- | --- | --- |
| macOS（Apple 芯片） | `aarch64-apple-darwin.dmg` | 将 `ZenPie.app` 拖入「应用程序」后打开。 |
| Windows（x64 或 ARM64） | `pc-windows-msvc.zip` | 解压后运行 `zenpie-desktop.exe`。 |
| Linux（x64 或 ARM64） | `unknown-linux-gnu.tar.gz` | 解压后，在解压目录运行 `./zenpie-desktop`。 |

### 接入第一个 Agent

1. **安装适配器。** 在「插件中心」选择你正在使用的 Agent 对应的适配器，例如 `agent-codex`。核对所需权限后启用插件。
2. **预览并应用变更。** 在「Agent 接入」页为该适配器点击「预览 Diff」，检查 Agent 原生配置的改动，再确认应用。ZenPie 会创建可用于回滚的备份。

### 试用独立网关

`zenpied` 可在本机或服务器上独立运行。下载并解压对应平台的安装包，然后在解压目录中运行以下命令。[网关下载](https://github.com/ZenAppDev/zenpie/releases)

```bash
./zenpied serve
```

Windows 上运行 `.\zenpied.exe serve`。打开 `http://127.0.0.1:3625/healthz`，看到 `{"ok":true}` 即表示网关已启动。网关默认监听本机回环地址，管理 API 使用 `3626` 端口。

## 能做什么

### 共享模型连接

通过 `zenpied` 的 OpenAI、Anthropic 和 Gemini 兼容接口转发模型请求，用 `KeyPool` 管理供应商凭据的轮换和故障回退。

### 按 Agent 分配工具与 Skills

用 `mcp-hub` 分配 MCP 服务和联网搜索工具。可直接向 Agent 提供完整的工具 Schema，也可让 Agent 通过 `zenpie_find_tools` 按需查找。用 `skills-hub` 管理和分配 `SKILL.md` 技能。

### 预览 Agent 原生配置变更

官方适配器覆盖 **OpenCode、Claude Code、Codex、Pi、DSH 和 Zed**。适配器生成 `SyncPlan`，桌面端负责预览 Diff、备份文件并应用已确认的修改，保留受支持的文件格式和注释。

### 连接自有网关节点

从桌面端管理本地或远端 `zenpied` 实例。节点可使用直接对等节点共享的模型和 MCP 工具，跨节点访问由安全域策略控制。

## 总体架构

<a href="https://zenappdev.github.io/zenpie/zenpie-architecture.html">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/architecture/assets/zenpie-architecture-dark.png">
    <img alt="ZenPie 微内核双宿主架构总览" src="docs/architecture/assets/zenpie-architecture.png">
  </picture>
</a>

[在线交互版](https://zenappdev.github.io/zenpie/zenpie-architecture.html) · [HTML 源码](docs/architecture/assets/zenpie-architecture.html) · [架构指南](docs/architecture/01-architecture.md)

| 宿主 | 职责 |
| --- | --- |
| **ZenPie Desktop** | 运行本地 Skills 和 Agent 插件，渲染插件声明的设置界面，应用经用户确认的本地 Agent 配置变更。 |
| **`zenpied`** | 承载模型路由、供应商和 MCP 插件，可在本机或服务器上独立运行。推理与 MCP 共用一个监听端口，需鉴权的管理 API 使用独立端口。核心与宿主库（`zenpie-core` / `zenpie-host` / `wasmi` / TLS）保持严格零 C 编译；可执行入口按审计白名单启用 `mimalloc`（Windows MSVC 另启用 `vc-ltl` 共享系统 CRT），桌面端有各平台的图形依赖。[构建依赖审计](docs/adr/0012-Allow-mimalloc-and-vc-ltl-with-core-zero-C-guard.md) |

微内核负责执行插件权限约束，官方与社区插件共用同一套接口。`router`、`mcp` 和 `skills` 各自为独占槽位，同一槽位最多启用一个插件。多个供应商和 Agent 插件可以同时运行。

## 插件生态

- **安装插件。** 官方插件仓库提供 `registry.json` 目录，社区也可以在独立仓库发布 `.zenpie-plugin` 包。ZenPie 会校验包摘要，并展示权限变更供用户确认。[官方插件](https://github.com/ZenAppDev/zenpie-plugins) · [插件发现与更新决策](docs/adr/0013-Use-static-registry-json-with-source-bound-SHA-2.md)
- **开发插件。** ZenPie 采用 `1.0` 版插件 ABI、声明式 UI 和管理 API 契约（预发布 `0.1` ABI 兼容已退役）。插件 `1.0` 基线覆盖纯声明包与由 `wasmi` 解释执行的 Core WebAssembly。开发时可使用 `zenpie-plugin` Rust SDK、`zenpie-plugin-test` 合规测试套件和离线预览工具 `zenpie-preview`。[插件 ABI 指南](docs/architecture/03-plugin-abi.md) · [Core Wasm ABI](docs/specs/core-wasm-abi.md) · [变更日志](CHANGELOG.md)
- **M4 计划。** 中间件与观察者管线、通过私有 Git 仓库跨设备同步均已完成设计，待实现。[中间件与观察者](docs/architecture/12-middleware-and-observer.md) · [跨设备同步](docs/architecture/13-cross-device-sync.md)

## 开发指引

### 本地运行

通过 `rustup` 安装 Rust。仓库已固定工具链版本和测试夹具使用的 Wasm 目标。构建桌面端前，先准备当前系统所需的图形工具链。[工具链配置](rust-toolchain.toml) · [平台依赖](docs/guides/dev-environment.md)

```bash
git clone https://github.com/ZenAppDev/zenpie.git
cd zenpie
cargo build --locked -p zenpied
cargo run --locked -p desktop --bin zenpie-desktop
```

桌面端会启动与它同目录的 `zenpied`。只开发网关时，在仓库根目录运行下面的命令，数据会写入 `target/dev-gateway`。打开 `http://127.0.0.1:3625/healthz`，可通过 `{"ok":true}` 确认网关已启动。

```bash
cargo run --locked -p zenpied -- --home target/dev-gateway serve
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
| 桌面界面和本地 Agent 接入 | [桌面端](crates/desktop) · [本地插件宿主](crates/zenpie-agent) |
| 网关、路由原语和插件加载 | [网关程序](crates/zenpied) · [网关内核](crates/zenpie-core) · [插件加载器](crates/zenpie-host) |
| 插件和管理契约 | [ABI](crates/zenpie-abi) · [声明式 UI 与同步计划](crates/zenpie-decl) · [管理 API](crates/zenpie-api) |
| 集成测试和依赖检查 | [端到端测试](tests/e2e) · [依赖检查](tests/deps) |

[文档索引](docs/INDEX.md)汇总了产品原则、各项能力指南和架构决策。

## 许可证

[MIT](LICENSE)
