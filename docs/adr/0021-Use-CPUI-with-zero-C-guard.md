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

ADR-0012 已经要求 `zenpie-gateway` / `zenpie-host` / `zenpie-core` 不编译任何 C 代码，并给可执行入口登记了白名单（`mimalloc`、`vc-ltl`）。但在 Linux 桌面树上，它还要给 `gpui-kit` 经 `zed-font-kit` 引进的 `freetype-sys`（编 C 源码）和系统图形开发包开例外。

桌面端换成纯 Rust 的 CPU 即时模式框架 `cpui`（`cpui` / `cpui-desktop` / `cpui-icons`，基于 `harfrust` + `skrifa` + `zeno` + `winit` + `softbuffer` + `accesskit`）。字体排版和光栅化不再依赖 FreeType；`fontconfig` / `xkbcommon` 改成运行时 `dlopen`，X11 用纯 Rust 的 `x11rb`。`freetype-sys` 的例外和图形 `-dev` 头文件都不再需要。

## 结论

1. **核心、宿主与网关库不编译任何 C 代码，没有例外**：`zenpie-gateway`、`zenpie-host`、`zenpie-core`（含 `wasmi`、`reqwest` + `rustls` + `rustls-graviola`、归档压缩和加密存储）不允许出现 C 源码，也不允许 `cc` / `cmake` / `bindgen` 的使用者。CI 的 `gateway-zero-c` 作业用 `CC=/bin/false CXX=/bin/false cargo build -p zenpie-gateway -p zenpie-host -p zenpie-core` 检查，`tests/deps` 用 `CORE_ZERO_C_ROOTS` 检查，两个检查都没有例外名单。
2. **全工作区的禁止清单也没有例外（`freetype-sys` 例外已删）**：`deny.toml` 和 `tests/deps` 的 `BANNED_FFI_CRATES`（`ring`、`aws-lc-sys`、`aws-lc-rs`、`openssl-sys`、`zstd-sys`、`libz-sys`、`bzip2-sys`、`libsqlite3-sys`、`freetype-sys`）在三个平台上对整个工作区生效，`DESKTOP_BANNED_EXCEPTIONS` 已清空为 `&[]`。
3. **只有可执行入口和 Linux 桌面保留审计过的白名单**：
   - `zenpie` 可执行入口按 `GATEWAY_AUDITED_CC_CONSUMERS` 启用 `mimalloc`（`libmimalloc-sys`，`#[global_allocator]`，不开 `override`）、Windows 的 `embed-resource` / `vswhom-sys`，在 Windows MSVC 上挂不调用 `cc` 的 `vc-ltl`（`EPL-2.0`）。
   - 桌面侧 `AUDITED_CC_CONSUMERS` 只剩 Linux 的 `wayland-backend`（`cpui` 经 `winit` / `softbuffer` 打开 `log` 特性时编 `log_shim.c`）。macOS 和 Windows 桌面端没有额外的 `cc` 依赖，Linux 构建也不需要装 `libfontconfig-dev` / `libwayland-dev` / `libx11-xcb-dev` / `libxkbcommon-dev` / `libvulkan1`。
4. **检查方式不变**：`tests/deps` 仍用 `cargo tree --target <triple>`（resolver v2）检查三个平台不编译 C 代码，也检查无头构建不带图形依赖（`GRAPHICS_CRATES` 同时拦 `cpui*` / `winit` / `softbuffer` 和旧的 `gpui*`）。

## 否决的方案

- **继续用 `gpui-kit`，长期给 `freetype-sys` 开例外**：会带进大量传递依赖、GPU 上下文开销、Linux 图形 `-dev` 包，还要编 FreeType 的 C 源码，和轻量桌面、不编译 C 代码的方向相反。
- **无头入口放弃 `mimalloc`，或改用从外网下载的 CRT 封装**：网关需要低碎片的全局分配器，还要保持 `--locked` 离线可复现构建，理由沿用原 ADR-0012。
- **把 `mimalloc` 放进库 crate，或打开 `override` 特性**：会破坏核心库不编译 C 代码的边界，还会带来跨平台 C `malloc` 拦截风险。

## 重查条件

出现下面任一情况时，重写本结论并同步 `tests/deps` 和 `deny.toml`：`mimalloc` 或 `vc-ltl` 的构建依赖或开源许可证变了；`cpui` 引入了新的桌面 C 源码或系统 `-dev` 构建依赖；核心或宿主库需要新的 C 依赖。

## 附录

实测条件：2026-12-11，Windows 11 x64（Visual Studio 2026 Insiders / MSVC），rustc nightly。依赖版本以根 `Cargo.toml` 为准，本附录不写死版本号，避免升级后在文档里留下过期数字。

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
