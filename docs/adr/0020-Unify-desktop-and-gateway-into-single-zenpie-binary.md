---
sources: [Cargo.toml, crates/zenpie/src/main.rs, crates/zenpie-gateway/Cargo.toml, crates/zenpie-desktop/Cargo.toml, crates/zenpie-x/src/ota/mod.rs, scripts/release/package.py, scripts/release/make_dmg.sh, Dockerfile, .github/workflows/ci.yml, tests/deps/src/layers.rs]
recheck-when: "macOS or Windows packaging requires separate executable signatures, or desktop and gateway release cadences diverge"
created: 2026-12-10
---

# Unify desktop and gateway into a single zenpie binary

## 背景

此前将桌面端和无头网关拆为 `zenpie-desktop` 与 `zenpied` 两个二进制。这导致打包签名、Windows 自安装、双二进制 OTA 协调以及 `main.rs` 初始化逻辑重复维护，且用户需要记忆两套命令名。

## 结论

将全仓收敛为唯一二进制 `zenpie`，彻底移除 `zenpied` 和 `zenpie-desktop`（不保留兼容垫片），并从 `0.0.1` 重新起步（5 个 `1.x` 契约 crate 保持不变）：

1. **三 crate 分层**：`crates/zenpie-gateway`（零 C 纯库，并入 `CORE_ZERO_C_ROOTS`）、`crates/zenpie-desktop`（`#![forbid(unsafe_code)]` 纯库，守住 §8 边界）与 `crates/zenpie`（唯一 `[[bin]] name = "zenpie"`，默认启用 `gui`，支持 `--no-default-features` 无头构建）。
2. **默认 CLI、`--gui` 启动桌面并拉起自身 `serve`**：命令行默认运行无头网关与 CLI 子命令；传入 `--gui`（或由 macOS `ZenPie.app` `ZENPIE_GUI=1`、Windows 快捷方式与资源管理器无参双击触发）打开桌面界面并调用 `std::env::current_exe()` 启动 `serve` 子进程。
3. **单一产物家族与 Linux 纯无头**：全平台只发单一 `zenpie` 家族归档。macOS 和 Windows 构建含 GUI + CLI 的统一版（macOS 另附 `.dmg`），Linux 与 Docker 统一以 `--no-default-features` 构建纯无头版。
4. **单二进制 OTA 闭环**：IPC `status` 返回网关 PID 供停服与替换前等待退出，`DesktopUpdater` 写入 `relaunch_args = ["--gui"]`，Windows 启用 GUI 子系统并在交互终端按需附着父控制台（`mcp` 与重定向管道除外）。

## 否决的方案

- **保留 `zenpied` 薄垫片**：仍需维护双二进制打包、签名、自安装与 OTA；在 `0.0.1` 节点直接切清更彻底。
- **默认无参启动 GUI**：在 SSH、服务器或脚本中直接运行 `zenpie` 会错误初始化图形栈。
- **合并为单个 crate**：会破坏 `zenpie-desktop` 隔离红线与 `zenpie-gateway` 零 C 守门。

## 重查条件

当 macOS/Windows 分发要求桌面与网关使用不同签名身份，或两端需要彻底拆开发布节奏时，重新评估本决策。

## 附录

| 平台 | 构建特性 | 发行产物 | 启动入口 |
| --- | --- | --- | --- |
| macOS (`aarch64`) | 默认 `gui` | `zenpie-v<ver>-aarch64-apple-darwin.{tar.gz,dmg}` | `ZenPie.app`（`LSEnvironment.ZENPIE_GUI=1`）或 `zenpie --gui` / `zenpie serve` |
| Windows (`x64`/`ARM64`) | 默认 `gui`（PE GUI 子系统） | `zenpie-v<ver>-*-pc-windows-msvc.zip` | 资源管理器双击 / `ZenPie.lnk`（`--gui`），终端默认 CLI |
| Linux (`x64`/`ARM64`) & Docker | `--no-default-features` | `zenpie-v<ver>-*-unknown-linux-gnu.tar.gz`、`ghcr.io/zenappdev/zenpie/zenpie` | `zenpie serve`（纯无头，无 X11/Wayland/Vulkan 依赖） |
