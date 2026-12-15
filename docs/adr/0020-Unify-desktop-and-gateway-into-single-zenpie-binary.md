---
sources: [Cargo.toml, crates/zenpie/src/main.rs, crates/zenpie-gateway/Cargo.toml, crates/zenpie-desktop/Cargo.toml, "crates/zenpie-x/src/ota/**", scripts/release/package.py, scripts/release/make_dmg.sh, Dockerfile, .github/workflows/ci.yml, tests/deps/src/layers.rs]
recheck-when: "macOS or Windows packaging requires separate executable signatures, or desktop and gateway release cadences diverge"
created: 2026-12-10
---

# Unify desktop and gateway into a single zenpie binary

## 背景

以前桌面端和无头网关是两个二进制：`zenpie-desktop` 和 `zenpied`。这样一来，打包签名、Windows 自安装、双二进制 OTA 协调和 `main.rs` 的初始化逻辑都要维护两遍，用户还要记两个命令名。

## 结论

全仓只剩一个二进制 `zenpie`。`zenpied` 和 `zenpie-desktop` 两个可执行文件已经删掉，不保留兼容垫片，版本从 `0.0.1` 重新起步（工作区 crate 版本与 ABI 代数解耦规则见 [ADR-0011](0011-Version-contract-crates-at-1-0-and-retire-ABI-0-1.md)）。本地套接字和命名管道的默认端点名统一为 `zenpie`，桌面端和 CLI 在排空旧版后台服务时兼容探测历史端点 `zenpied`，见 [`crates/zenpie-x/src/ipc.rs`](../../crates/zenpie-x/src/ipc.rs)。

1. **三个 crate 分层**：`crates/zenpie-gateway`（纯库，不编译 C 代码，在 `CORE_ZERO_C_ROOTS` 里）、`crates/zenpie-desktop`（纯库，`#![forbid(unsafe_code)]`）和 `crates/zenpie`（唯一的 `[[bin]] name = "zenpie"`，默认启用 `gui`，也支持 `--no-default-features` 做无头构建）。分层约束由 [`tests/deps/src/layers.rs`](../../tests/deps/src/layers.rs) 检查，桌面端与网关的分工见 [01-architecture.md](../architecture/01-architecture.md) 的「两个仓库怎么分工」。
2. **默认跑 CLI，`--gui` 打开桌面并拉起自己的 `serve`**：命令行默认运行无头网关和 CLI 子命令。传 `--gui`（或由 macOS `ZenPie.app` 的 `ZENPIE_GUI=1`、Windows 快捷方式、资源管理器无参双击触发）时打开桌面界面，并用 `std::env::current_exe()` 启动一个 `serve` 子进程。
3. **桌面端发原生归档，Linux 只发 Docker 镜像**：macOS 和 Windows 发布含 GUI 与 CLI 的统一 `zenpie` 归档（macOS 另附 `.dmg`）。Linux 只用 `--no-default-features` 构建，发布官方多架构 Docker 镜像 `ghcr.io/zenappdev/zenpie`（`linux/amd64` + `linux/arm64`），不再分发原生 Linux `.tar.gz` 二进制包。
4. **单二进制 OTA**：IPC `status` 返回网关 PID，桌面端等这个进程退出后再替换文件。`DesktopUpdater` 写 `relaunch_args = ["--gui"]`。Windows 版用 GUI 子系统，在交互终端里按需附着父控制台（`mcp` 和重定向管道除外）。

## 否决的方案

- **保留 `zenpied` 兼容垫片**：两个二进制的打包、签名、自安装和 OTA 还是都要维护；在 `0.0.1` 这个节点一次删干净更省事。
- **默认无参就启动 GUI**：在 SSH、服务器或脚本里直接运行 `zenpie` 会错误地初始化图形栈。
- **合并成一个 crate**：会破坏 `zenpie-desktop` 的隔离约束和 `zenpie-gateway` 不编译 C 代码的检查。

## 重查条件

当 macOS 或 Windows 的分发要求桌面与网关用不同签名身份，或两端需要彻底拆开发布节奏时，重新评估本决策。

## 附录

| 平台 | 构建特性 | 发行产物 | 启动入口 |
| --- | --- | --- | --- |
| macOS (`aarch64`) | 默认 `gui` | `zenpie-v<ver>-aarch64-apple-darwin.{tar.gz,dmg}` | `ZenPie.app`（`LSEnvironment.ZENPIE_GUI=1`）或 `zenpie --gui` / `zenpie serve` |
| Windows (`x64`/`ARM64`) | 默认 `gui`（PE GUI 子系统） | `zenpie-v<ver>-*-pc-windows-msvc.zip` | 资源管理器双击 / `ZenPie.lnk`（`--gui`），终端默认 CLI |
| Linux（Docker 镜像） | `--no-default-features` | `ghcr.io/zenappdev/zenpie:v<ver>` / `:latest`（`linux/amd64` + `linux/arm64`） | `zenpie serve --headless`（纯无头，首启打印 `zenpie://connect?...` 配对码，支持 `zenpie key` 管理密钥） |
