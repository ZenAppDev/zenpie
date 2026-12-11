---
supersedes: [ADR-0012]
aliases: [ADR-0012, ADR-0001, ADR-0004]
sources: ["crates/**", "tests/deps/**", Cargo.toml, deny.toml, Dockerfile, .github/workflows/ci.yml]
recheck-when: "mimalloc or vc-ltl changes build requirements, cpui adds new desktop C sources, or core/host requires a C dependency"
created: 2026-12-11
---

# Use CPUI with zero-C guard

本决策取代原 ADR-0012（及其前身 ADR-0004、ADR-0001）。

## 背景

ADR-0012 守住了 `zenpie-gateway` / `zenpie-host` / `zenpie-core` 真·零 C 与入口白名单（`mimalloc`、`vc-ltl`）。但在 Linux 桌面树，它仍须豁免 `gpui-kit` 经 `zed-font-kit` 引入的 `freetype-sys`（C 源码编译）与系统图形开发包。

桌面端迁至纯 Rust CPU 即时模式框架 **`cpui`**（`cpui` / `cpui-desktop` / `cpui-icons`，基于 `harfrust` + `skrifa` + `zeno` + `winit` + `softbuffer` + `accesskit`）。字体排版与光栅化彻底脱离 FreeType，`fontconfig` / `xkbcommon` 走运行时 `dlopen`，X11 走纯 Rust `x11rb`，不再需要 `freetype-sys` 豁免或图形 `-dev` 头文件。

## 结论

1. **核心、宿主与网关库保持真·零 C、零豁免**：`zenpie-gateway`、`zenpie-host`、`zenpie-core`（含 `wasmi`、`reqwest` + `rustls` + `rustls-graviola`、归档压缩与加密存储）严禁任何 C 源码或 `cc`/`cmake`/`bindgen` 使用者。CI `gateway-zero-c` 以 `CC=/bin/false CXX=/bin/false cargo build -p zenpie-gateway -p zenpie-host -p zenpie-core` 断言，`tests/deps` 通过 `CORE_ZERO_C_ROOTS` 零豁免守门。
2. **全工作区硬封禁清单零豁免（删除 `freetype-sys` 例外）**：`deny.toml` 与 `tests/deps` 的 `BANNED_FFI_CRATES`（`ring`、`aws-lc-sys`、`aws-lc-rs`、`openssl-sys`、`zstd-sys`、`libz-sys`、`bzip2-sys`、`libsqlite3-sys`、`freetype-sys`）在三平台全工作区零豁免，`DESKTOP_BANNED_EXCEPTIONS` 清空为 `&[]`。
3. **仅入口与桌面 Linux 保留审计白名单**：
   - `zenpie` 可执行入口继续按 `GATEWAY_AUDITED_CC_CONSUMERS` 启用 `mimalloc`（`libmimalloc-sys`，`#[global_allocator]`，不开 `override`）、Windows `embed-resource` / `vswhom-sys`，并在 Windows MSVC 挂载零 `cc` 的 `vc-ltl`（`EPL-2.0`）。
   - 桌面侧 `AUDITED_CC_CONSUMERS` 仅保留 Linux 的 `wayland-backend`（`cpui` 经 `winit`/`softbuffer` 启用 `log` 特性编译 `log_shim.c`）；macOS 与 Windows 桌面端零额外 `cc` 依赖，Linux 构建无需安装 `libfontconfig-dev` / `libwayland-dev` / `libx11-xcb-dev` / `libxkbcommon-dev` / `libvulkan1`。
4. **守门方式不变**：`tests/deps` 继续基于 `cargo tree --target <triple>`（resolver v2）核验三平台零 C 与无头无图形边界（`GRAPHICS_CRATES` 同时拦截 `cpui*`/`winit`/`softbuffer` 与旧 `gpui*`）。

## 否决的方案

- **继续保留 `gpui-kit` 并长期豁免 `freetype-sys`**：拖入约 570+ 传递依赖、GPU 上下文开销、Linux 图形 `-dev` 包以及 FreeType C 源码编译，违背轻量桌面与零 C 方向。
- **在无头入口放弃 `mimalloc` 或改用外网下载的 CRT 封装**：网关需要低碎片全局分配器且须保持 `--locked` 离线可复现构建，沿用原 ADR-0012 否决理由。
- **将 `mimalloc` 放进库 crate 或开启 `override` 特性**：会破坏核心库零 C 边界并引入跨平台 C `malloc` 拦截风险。

## 重查条件

当 `mimalloc` 或 `vc-ltl` 改变构建依赖/许可证、`cpui` 引入新的桌面 C 源码或系统 `-dev` 构建依赖，或核心/宿主库出现新的 C 依赖需求时，重写本结论并同步 `tests/deps` 与 `deny.toml`。

## 附录

实测条件：2026-12-11，Windows 11 x64（Visual Studio 2026 Insiders / MSVC），rustc nightly。依赖版本为 `cpui` `0.2.1`（`DEEIX-AI/cpui` `dev` 分支）、`mimalloc` `0.1.52`、`vc-ltl` `5.3.1`、`wasmi` `2.0.5`、`reqwest` `0.13` + `rustls-graviola` `0.4`。

| crate | 作用域 | 平台 | 说明 |
| --- | --- | --- | --- |
| `libmimalloc-sys`（经 `mimalloc`） | 仅 `zenpie` 入口 | 全平台（macOS / Linux / Windows） | 编译 Microsoft mimalloc v3 `static.c`（MSVC 经 C++17 包装），MIT |
| `vc-ltl` | 仅 `zenpie` 入口 | 仅 Windows MSVC（x64 / ARM64） | 预编译导入库链接系统 CRT，无 `cc` 调用，EPL-2.0 |
| `embed-resource` / `vswhom-sys` | 仅 `zenpie` 入口 | 仅 Windows 构建主机 | `rc.exe` 嵌入 `.ico` 资源（不编应用 C 源码） |
| `wayland-backend` | 仅 `zenpie-desktop` / `zenpie/gui` | 仅 Linux | `winit`/`softbuffer` 开启 `log` 特性编译 `log_shim.c` |

验证命令：

```bash
CC=/usr/bin/false CXX=/usr/bin/false cargo build -p zenpie-gateway -p zenpie-host -p zenpie-core
cargo test -p zenpie-deps-guard && cargo deny check bans licenses sources
```
