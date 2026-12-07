# 开发环境搭建

> 目的：让第一次拉仓库的人能在三平台各跑通一次 `cargo test --workspace`，不必踩同样的坑。
> 工具链版本由仓库根的 `rust-toolchain.toml` 决定，不用手动 `rustup override`。

## 通用

```bash
git clone git@github.com:ZenAppDev/zenpie.git
cd zenpie
rustup target add wasm32-unknown-unknown   # e2e 会把夹具插件现场编译成 Core Wasm
cargo test --workspace        # 第一次会自动安装 1.100.1 工具链
npm install                   # 项目级 docstrata，用于 docs 校验
npm run context:check
```

常用入口：

| 目的 | 命令 |
| --- | --- |
| 运行桌面端原型 | `cargo run -p desktop -- --page capability:mcp-hub`（页面：`overview` / `models` / `agents` / `capability:<id>` / `plugins` / `usage` / `settings`，可加 `--theme dark`、`--drawer`、`--size 1440x860`） |
| 插件目录 Stage 0–2 体检 | `cargo run -p zenpied -- plugins list --plugins-dir <dir>` |
| 安全模式修复入口 | `cargo run -p zenpied -- safe-mode --state-dir <dir> status` |
| M0 性能基准 | `cargo bench -p zenpie-e2e --bench m0_perf`（CI 用 `-- --quick` 冒烟） |
| 零 C 守门 | `cargo test -p zenpie-deps-guard` 与 `cargo deny check bans licenses sources` |

`spikes/` 里是可复现的探针，已被根 `Cargo.toml` 的 `exclude` 挡在工作区外。
它们有自己的 `Cargo.lock`，跑起来不影响主工作区的依赖树。

## 桌面端依赖：gpui-kit

桌面端用 `gpui-kit` 0.13（`gpui-pre` + `gpui-component` 的官方门面，版本在根 `Cargo.toml` 锁定为 `=0.13.0`）。
它会把少数 C 来源带进**桌面树**，按平台审计见 [ADR-0004](../adr/0004-Gateway-stays-zero-C-while-desktop-C-sources-are.md)；网关树不受影响。

## macOS

**图形开发需要完整 Xcode，只有 CommandLineTools 不够。**

`gpui` 的 `build.rs` 会执行 `xcrun metal` 把 `src/platform/mac/shaders.metal` 离线编译成
`shaders.metallib`。只有 CommandLineTools 时表现为：

```text
metal shader compilation failed:
xcrun: error: unable to find utility "metal", not a developer tool or in PATH
```

两种解法，二选一：

| 方案 | 做法 | 代价 |
| --- | --- | --- |
| 装完整 Xcode | `xcode-select --install` 后从 App Store 装 Xcode，再 `sudo xcode-select -s /Applications/Xcode.app` | 体积大 |
| 开运行时编译 | `gpui = { version = "0.2", features = ["runtime_shaders"] }` | 首次启动多一次 WGSL 编译 |

接入 `desktop` crate 时必须先定下选哪个，否则 `cargo build -p desktop` 在新机器上会直接失败。
实测详见 [零 C 依赖实测报告](../knowledge/zero-c-dependency-audit.md)。

## Linux

`gpui` 走 Wayland / X11，系统需要典型图形开发包；`zed-font-kit` 会编译 FreeType C 源码、
`wayland-backend` 会编译日志转发 shim，因此**必须装 C 编译器**（这是 `desktop` 特有，`zenpied` 不需要，见 ADR-0004）。

Debian / Ubuntu（与 CI 一致）：

```bash
sudo apt-get install -y pkg-config libfontconfig-dev libwayland-dev libx11-xcb-dev \
  libxkbcommon-dev libxkbcommon-x11-dev libvulkan1
# 无显卡环境跑窗口（CI desktop-smoke 同款）：mesa-vulkan-drivers xvfb，中文字体 fonts-noto-cjk
```

## Windows

`gpui` 与 `gpui-pre` 用 `embed-resource` 编译 `.rc` 资源，需要 MSVC 工具链（`rustup` 默认的 `*-msvc` 目标即可）。

## 不需要 C 编译器的部分

`zenpied` / `zenpie-host` / `zenpie-core` 的依赖树是纯 Rust 的。可以这样自证：

```bash
CC=/bin/false CXX=/bin/false cargo build -p zenpied
```

CI 的 `Gateway Build (no C compiler)` 就是这条断言。
