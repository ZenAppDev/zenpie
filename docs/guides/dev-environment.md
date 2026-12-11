# 开发环境搭建

## 工具链与平台依赖

安装 Git 和 `rustup`。进入仓库后，`rustup` 会按根目录的 [`rust-toolchain.toml`](../../rust-toolchain.toml) 安装 `nightly` 渠道的 Rust、`rustfmt`、`clippy`，以及端到端测试用于编译夹具的 `wasm32-unknown-unknown` 目标。nightly 跟随渠道浮动，`rustup update` 会一并更新它。运行文档检查还需要 Node.js 18 或更高版本。[项目工具配置](../../package.json)

核心、宿主与网关库（`zenpie-core` / `zenpie-host` / `zenpie-gateway`）可在没有 C/C++ 编译器的环境里构建；统一入口 `zenpie` 经审计白名单启用 `mimalloc`（Windows MSVC 另启用 `vc-ltl` 共享系统 CRT），默认启用的 `gui` 特性采用纯 Rust CPU 渲染的 `cpui`（零 GPU 着色器与 FreeType 依赖），使用 `--no-default-features` 可跳过图形依赖构建无头 `zenpie`。[构建依赖审计](../adr/0021-Use-CPUI-with-zero-C-guard.md) · [单二进制决策](../adr/0020-Unify-desktop-and-gateway-into-single-zenpie-binary.md)

### macOS

安装 Apple Command Line Tools 以提供 macOS SDK 和链接工具。可用 `xcode-select --install` 安装，使用 `xcrun --show-sdk-path` 检查 SDK 路径。`cpui` 在 CPU 侧完成排版与光栅化，不依赖 Metal 着色器编译。

### Linux

Linux 官方仅发布零图形依赖的多架构 Docker 镜像 `ghcr.io/zenappdev/zenpie`（内部以 `--no-default-features` 构建无头 `zenpie`）。在 Linux 上直接编译或调试无头服务无需图形库；得益于 `cpui` 采用纯 Rust `x11rb` 及运行时 `dlopen`（`fontconfig` / `xkbcommon`），源码编译含 `--gui` 的桌面模式也不需要安装 `libfontconfig-dev`、`libwayland-dev`、`libx11-xcb-dev`、`libxkbcommon-dev` 或 `libvulkan1`。若要在无显示器环境运行桌面单测或离线截图，按需安装系统字体与会话总线即可：

```bash
sudo apt-get update
sudo apt-get install -y fonts-dejavu-core fonts-noto-cjk
```

要在无显示器的 Linux 环境运行真实窗口冒烟测试，再安装 `xvfb` 和 `imagemagick`。[CI](../../.github/workflows/ci.yml)

### Windows

使用 Rust 的 `*-pc-windows-msvc` 主机工具链。安装 Visual Studio 或 Visual Studio Build Tools 的「使用 C++ 的桌面开发」工作负载，包含 MSVC 工具集和 Windows SDK，以便链接程序并编译桌面资源。

`zenpie` 启用默认 `gui` 特性时在 Windows 上以 `WINDOWS_GUI` 子系统构建（无头 `--no-default-features` 构建使用 `WINDOWS_CUI` 控制台子系统），并在后台拉起自身 `serve`、`git` 与 `reg.exe` 等子进程时统一附带 `CREATE_NO_WINDOW`，避免出现黑色控制台窗口。在终端中使用 CLI 子命令或 `--help` 时会自动挂接父终端并保留已重定向的标准输出/错误句柄（`mcp` stdio 桥接不挂接控制台）。

## 本地运行

在仓库根目录直接以 `--gui` 启动桌面端；桌面端会通过 `std::env::current_exe()` 自动拉起同份 `zenpie` 二进制的本地 `serve` 网关。

```bash
cargo run --locked -p zenpie -- --gui
```

只调试界面时，可用演示数据打开指定页面。`--demo` 模式无需启动网关或安装插件。

```bash
cargo run --locked -p zenpie -- --gui --demo --page capability:mcp-hub
```

单独调试网关（或跳过图形依赖编译）时，可以指定开发数据目录。以下命令会在终端前台运行。打开 `http://127.0.0.1:3625/healthz`，看到 `{"ok":true}` 即表示网关已就绪。按 `Ctrl+C` 可退出。

```bash
cargo run --locked -p zenpie --no-default-features -- --home target/dev-gateway serve
```

若已有实例占用 `3625` 或 `3626`，可停止该实例，或用 `serve --inference-addr 127.0.0.1:3635 --admin-addr 127.0.0.1:3636` 为独立网关换一组端口，并访问 `http://127.0.0.1:3635/healthz`。桌面端联调使用默认端口。要隔离桌面联调的 ZenPie 数据，启动前将 `ZENPIE_HOME` 设为单独的开发目录。

## 验证改动

在仓库根目录运行与 CI 对应的格式、Lint 和工作区测试。只改一个 crate 时，可先用 `cargo test --locked -p zenpie-abi` 这类命令做定向验证。

```bash
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets
cargo test --locked --workspace --exclude zenpie-e2e
```

### 端到端测试

部分场景会现场编译官方插件。在 ZenPie 仓库根目录准备一份与 CI 布局一致的插件检出。

```bash
git clone https://github.com/ZenAppDev/zenpie-plugins.git .zenpie-plugins
```

macOS 和 Linux 使用 POSIX shell 设置插件目录。

```bash
ZENPIE_PLUGINS_REPO="$PWD/.zenpie-plugins" cargo test --locked -p zenpie-e2e
```

Windows 使用 PowerShell 设置插件目录。

```powershell
$env:ZENPIE_PLUGINS_REPO = Join-Path $PWD '.zenpie-plugins'
cargo test --locked -p zenpie-e2e
```

已有插件仓检出时，可以将 `ZENPIE_PLUGINS_REPO` 改为其绝对路径。未设置变量时，测试会在 ZenPie 的同级目录查找 `../zenpie-plugins`。设置 `ZENPIE_E2E_ARTIFACT_DIR` 可在失败时保留诊断文件。要对照某次 CI 结果，请使用同一个插件仓提交。[端到端测试规范](../architecture/06-e2e-testing.md) · [CI](../../.github/workflows/ci.yml)

### 文档检查

首次协作时初始化项目级 docstrata，之后用 `context:check` 校验文档和 ADR 索引。分支、PR 和评审流程见[协作指南](../../CONTRIBUTING.md)。

```bash
npm install
npm run context:setup
npm run context:check
```

若使用较新版 `npm`（11+）拉取 `package.json` 中的 GitHub tarball 依赖时遇到 `EALLOWREMOTE`，改用 `npm install --allow-remote=all`。

## 常用开发命令

以下命令在仓库根目录运行。将 `path/to/...` 替换为实际目录。

| 目的 | 命令 |
| --- | --- |
| 离线检查插件目录，执行加载器 Stage 0–2 | `cargo run --locked -p zenpie --no-default-features -- plugins list --plugins-dir path/to/plugins` |
| 离线预览插件的声明式页面 | `cargo run --locked -p zenpie-preview -- path/to/plugin` |
| 管理远程服务器配对码、管理密钥与 AI 调用密钥 | `cargo run --locked -p zenpie --no-default-features -- key list`（支持 `add` / `pair` / `remove`） |
| 查看安全模式和插件异常停用状态 | `cargo run --locked -p zenpie --no-default-features -- safe-mode --state-dir path/to/state status` |
| 检查依赖边界及许可证 | `cargo test --locked -p zenpie-deps-guard` 和 `cargo deny check bans licenses sources`（需安装 `cargo-deny`） |
| 运行 Wasm 代理性能冒烟 | `cargo bench --locked -p zenpie-e2e --bench wasm_proxy_perf -- --quick` |
