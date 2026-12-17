# 开发环境搭建

## 工具链与平台依赖

安装 Git 和 `rustup`。进入仓库后，`rustup` 会按根目录的 [`rust-toolchain.toml`](../../rust-toolchain.toml) 装好锁定日期的 `nightly` Rust、`rustfmt`、`clippy`，以及端到端测试编译夹具用的 `wasm32-unknown-unknown` 目标。按日期锁定可以避免 CI 与镜像构建缓存每天全量失效，需要升级时同步更新 `rust-toolchain.toml`、[`.github/workflows/ci.yml`](../../.github/workflows/ci.yml) 和 [`Dockerfile`](../../Dockerfile)。跑文档检查还需要 Node.js 18 或更高版本，见[项目工具配置](../../package.json)。

核心、宿主与网关库（`zenpie-core` / `zenpie-host` / `zenpie-gateway`）在没有 C/C++ 编译器的环境里就能构建。统一入口 `zenpie` 启用了 `mimalloc`；Windows 的 MSVC 构建还用 `vc-ltl` 共享系统 CRT。这两项只挂在 `zenpie` 可执行入口上，核心、宿主与网关库不引入。默认开启的 `gui` 特性用 `cpui` 在 CPU 上渲染，不需要 GPU 着色器，也不需要 FreeType。加上 `--no-default-features` 可以跳过图形依赖，构建无头的 `zenpie`。[构建依赖审计](../adr/0021-Use-CPUI-with-zero-C-guard.md) · [单二进制决策](../adr/0020-Unify-desktop-and-gateway-into-single-zenpie-binary.md)

### macOS

安装 Apple Command Line Tools，它提供 macOS SDK 和链接工具。可以用 `xcode-select --install` 安装，用 `xcrun --show-sdk-path` 检查 SDK 路径。`cpui` 在 CPU 上完成排版与光栅化，不需要编译 Metal 着色器。

### Linux

Linux 上官方只发布多架构镜像 `ghcr.io/zenappdev/zenpie`，镜像内部以 `--no-default-features` 构建无头 `zenpie`。

直接编译或调试无头服务不需要图形库。`cpui` 用 `x11rb`，并在运行时 `dlopen` `fontconfig` 与 `xkbcommon`，所以连带 `--gui` 的桌面模式也不需要安装 `libfontconfig-dev`、`libwayland-dev`、`libx11-xcb-dev`、`libxkbcommon-dev` 或 `libvulkan1`。

要在无显示器的环境跑桌面单测或离线截图，按需装系统字体：

```bash
sudo apt-get update
sudo apt-get install -y fonts-dejavu-core fonts-noto-cjk
```

要在无显示器的 Linux 环境跑真实窗口冒烟测试，再装 `xvfb` 和 `imagemagick`。[CI](../../.github/workflows/ci.yml)

### Windows

使用 Rust 的 `*-pc-windows-msvc` 主机工具链。安装 Visual Studio 或 Visual Studio Build Tools 的「使用 C++ 的桌面开发」工作负载，其中包含 MSVC 工具集和 Windows SDK，用来链接程序并编译桌面资源。

启用默认 `gui` 特性时，`zenpie` 在 Windows 上以 GUI 子系统构建。拉起自身和子进程时它带 `CREATE_NO_WINDOW`，不会弹出黑色控制台窗口；在终端里运行 CLI 时会自动接回父终端。

## 本地运行

在仓库根目录直接以 `--gui` 启动桌面端。桌面端会通过 `std::env::current_exe()` 自动拉起同份 `zenpie` 二进制的本地 `serve` 网关。

```bash
cargo run --locked -p zenpie -- --gui
```

只调试界面时，可以用演示数据打开指定页面。`--demo` 模式不用启动网关，也不用装插件。

```bash
cargo run --locked -p zenpie -- --gui --demo --page mcp
```

单独调试网关（或跳过图形依赖编译）时，可以指定开发数据目录。以下命令会在终端前台运行。打开 `http://127.0.0.1:3625/healthz`，看到 `{"ok":true}` 即表示网关已就绪。按 `Ctrl+C` 可退出。

```bash
cargo run --locked -p zenpie --no-default-features -- --home target/dev-gateway serve
```

若已有实例占用 `3625` 或 `3626`，可用 `serve --inference-addr 127.0.0.1:3635 --admin-addr 127.0.0.1:3636` 换一组端口，并访问 `http://127.0.0.1:3635/healthz`。桌面联调使用默认端口。

## 验证改动

与 CI 对应的格式、Lint、测试命令，以及 PR 要贴的证据清单，见[协作指南](../../CONTRIBUTING.md)。`clippy` 与工作区全量测试不在 PR 检查里，只在手动 `workflow_dispatch(release_mode=none)` 时由 CI 运行；本地跑它们属于建议。只改一个 crate 时先用 `cargo test --locked -p zenpie-abi` 这类定向命令。文档检查同样是 `npm run context:check`，命令说明见[协作指南](../../CONTRIBUTING.md) 的「快速初始化（全员必做）」一节。

### 文档同步

改了模块边界、公共接口、ABI、目录结构或检查命令时，要同步改 `docs/architecture/` 对应篇和 ADR。`context:check` 查不出文档与代码说法不一致这类漂移，这一步只能自己做。写法见 [technical-writing](../../.agents/skills/technical-writing/SKILL.md)。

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

已有插件仓检出时，可以将 `ZENPIE_PLUGINS_REPO` 改为其绝对路径。未设置变量时，测试会在 ZenPie 的同级目录查找 `../zenpie-plugins`。设置 `ZENPIE_E2E_ARTIFACT_DIR` 可在失败时保留诊断文件。要对照某次 CI 结果，请使用同一个插件仓提交。[端到端测试规范](../architecture/05-e2e-testing.md) · [CI](../../.github/workflows/ci.yml)

## 常用开发命令

以下命令在仓库根目录运行。将 `path/to/...` 替换为实际目录。

| 目的 | 命令 |
| --- | --- |
| 离线检查插件目录，执行加载器 Stage 0–2 | `cargo run --locked -p zenpie --no-default-features -- plugins list --plugins-dir path/to/plugins` |
| 离线预览插件的声明式页面 | `cargo run --locked -p zenpie-preview -- path/to/plugin` |
| 管理远程服务器配对码、管理密钥与 AI 调用密钥 | `cargo run --locked -p zenpie --no-default-features -- key list`（支持 `add` / `pair` / `remove` / `rotate`） |
| 查看安全模式和插件异常停用状态 | `cargo run --locked -p zenpie --no-default-features -- safe-mode --state-dir path/to/state status` |
| 检查依赖边界及许可证 | `cargo test --locked -p zenpie-deps-guard` 和 `cargo deny check bans licenses sources`（需安装 `cargo-deny`） |
| 运行 Wasm 代理性能冒烟 | `cargo bench --locked -p zenpie-e2e --bench wasm_proxy_perf -- --quick` |
