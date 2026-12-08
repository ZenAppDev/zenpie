<h1>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/svg/logo/zenpie-logo-horizontal-graphite-ondark.svg">
    <source media="(prefers-color-scheme: light)" srcset="assets/brand/svg/logo/zenpie-logo-horizontal-graphite-onlight.svg">
    <img alt="ZenPie" src="assets/brand/svg/logo/zenpie-logo-horizontal-graphite-onlight.svg" height="44">
  </picture>
</h1>

**面向多 Agent 的轻量桌面工作台。** ZenPie 以纯 Rust 内核和可替换插件，把模型、MCP 工具、Skills 和联网搜索集中到一处。

ZenPie 支持 macOS、Windows 和 Linux。网关 `zenpied` 也可以在服务器上独立运行。

[English](README.md) · [下载](https://github.com/ZenAppDev/zenpie/releases) · [插件目录](https://github.com/ZenAppDev/zenpie-plugins) · [开发指引](#开发指引) · [文档](docs/INDEX.md)

## 快速开始

从 [GitHub Releases](https://github.com/ZenAppDev/zenpie/releases) 下载对应平台的 `zenpie-desktop` 安装包。ZenPie 目前处于预发行阶段。

| 平台 | 文件名后缀 | 启动方式 |
| --- | --- | --- |
| macOS（Apple 芯片） | `aarch64-apple-darwin.dmg` | 将 `ZenPie.app` 拖入「应用程序」后打开。 |
| Windows（x64 或 ARM64） | `pc-windows-msvc.zip` | 解压后运行 `zenpie-desktop.exe`。 |
| Linux（x64 或 ARM64） | `unknown-linux-gnu.tar.gz` | 解压后，在解压目录运行 `./zenpie-desktop`。 |

桌面安装包自带 `zenpied`，打开应用时会启动本地网关。接入第一个 Agent 只需两步。

1. 在「插件中心」安装你正在使用的 Agent 对应的适配器，例如 `agent-codex`。核对所需权限后启用插件。
2. 在「Agent 接入」页为该适配器点击「预览 Diff」，检查 ZenPie 将如何修改 Agent 的原生配置，确认后再应用。ZenPie 会创建可用于回滚的备份。

### 试用独立网关

下载并解压对应平台的 `zenpied` 安装包，然后从解压目录启动网关。

```bash
./zenpied serve
```

Windows 上运行 `.\zenpied.exe serve`。打开 `http://127.0.0.1:3625/healthz`，看到 `{"ok":true}` 即表示网关已启动。网关默认监听本机回环地址，管理 API 使用 `3626` 端口。

## 能做什么

- **共享模型连接。** 通过 `zenpied` 的 OpenAI 和 Anthropic 兼容接口转发模型请求，用 `KeyPool` 管理供应商凭据的轮换和故障回退。
- **按 Agent 分配工具与 Skills。** 用 `mcp-hub` 分配 MCP 服务和联网搜索工具。可直接向 Agent 提供完整的工具 Schema，也可让 Agent 通过 `zenpie_find_tools` 按需查找。用 `skills-hub` 管理和分配 `SKILL.md` 技能。
- **预览 Agent 原生配置变更。** 官方适配器覆盖 OpenCode、Claude Code、Codex、Pi、DSH 和 Zed。适配器生成 `SyncPlan`，桌面端负责预览 Diff、备份文件并应用已确认的修改，保留受支持的文件格式和注释。
- **连接自有网关节点。** 从桌面端管理本地或远端 `zenpied` 实例。节点可使用直接对等节点共享的模型和 MCP 工具，跨节点访问由安全域策略控制。

## 总体架构

[![ZenPie 微内核双宿主架构总览](docs/architecture/assets/zenpie-architecture.png)](https://zenappdev.github.io/zenpie/zenpie-architecture.html)

[在线交互版](https://zenappdev.github.io/zenpie/zenpie-architecture.html) · [HTML 源码](docs/architecture/assets/zenpie-architecture.html) · [架构指南](docs/architecture/01-architecture.md)

| 宿主 | 职责 |
| --- | --- |
| **ZenPie Desktop** 与 `zenpie-agent` | 运行本地 Skills 和 Agent 插件，渲染插件声明的设置界面，应用经用户确认的本地 Agent 配置变更。 |
| **`zenpied`** | 承载模型路由、供应商和 MCP 插件，可在本机或服务器上独立运行。推理与 MCP 共用一个监听端口，需鉴权的管理 API 使用独立端口。网关可在没有 C/C++ 编译器的环境中构建，桌面端有各平台的图形依赖。[构建依赖审计](docs/adr/0004-Gateway-stays-zero-C-while-desktop-C-sources-are.md) |

微内核负责执行插件权限约束，官方与社区插件共用同一套接口。`router`、`mcp` 和 `skills` 各自为独占槽位，同一槽位最多启用一个插件。多个供应商和 Agent 插件可以同时运行。

## 插件生态

官方插件和 `registry.json` 目录收录在 [ZenAppDev/zenpie-plugins](https://github.com/ZenAppDev/zenpie-plugins)。社区可以在独立仓库发布 `.zenpie-plugin` 包。ZenPie 会校验包摘要，并展示权限变更供用户确认。[插件发现与更新](docs/architecture/05-plugin-discovery-update.md)

宿主 `0.3.0` 引入 `1.0` 版插件 ABI、声明式 UI 和管理 API 契约，同时兼容基于 ABI `0.1` 构建的插件。插件 `1.0` 基线覆盖纯声明包与由 `wasmi` 解释执行的 Core WebAssembly。插件作者可使用 `zenpie-plugin` Rust SDK、`zenpie-plugin-test` 合规测试套件，以及用于离线预览声明式页面的 `zenpie-preview`。[插件 ABI 指南](docs/architecture/03-plugin-abi.md) · [Core Wasm ABI](docs/specs/core-wasm-abi.md) · [变更日志](CHANGELOG.md)

[中间件与观察者管线](docs/architecture/12-middleware-and-observer.md)和[通过私有 Git 仓库跨设备同步](docs/architecture/13-cross-device-sync.md)是已完成设计、待实现的 M4 功能。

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
