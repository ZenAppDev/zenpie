---
supersedes: [ADR-0004]
aliases: [ADR-0001, ADR-0004]
sources: ["crates/**", "tests/deps/**", Cargo.toml, deny.toml, Dockerfile, .github/workflows/ci.yml]
recheck-when: mimalloc or vc-ltl changes build requirements, gpui-kit changes desktop C sources, or core/host requires a C dependency
created: 2026-12-09
---

# Allow mimalloc and vc-ltl with core zero-C guard

本决策取代原 ADR-0004（及其前身 ADR-0001）。

## 背景

ADR-0004 曾要求整个网关依赖树（`zenpied` / `zenpie-host` / `zenpie-core`）无任何 `cc` 调用者，仅桌面侧按平台白名单豁免 `gpui-kit` 的 C 来源。随着网关与桌面端进入 `1.0` 发布优化阶段，出现两项明确的生产需求：

1. 长驻守护进程 `zenpied` 与图形客户端 `zenpie-desktop` 需要更低延迟、更低碎片的全局内存分配器（Microsoft **`mimalloc`** v3，MIT 许可）；
2. Windows MSVC 发布产物需要消除对独立 Visual C++ Redistributable（`VCRUNTIME140.dll` / `VCRUNTIME140_1.dll`）的运行期依赖并减小二进制体积（**`vc-ltl`**，EPL-2.0 许可），同时发布 Profile 统一升至 `opt-level = 3` + `lto = "fat"` + `codegen-units = 1` + `panic = "abort"` + `strip = "symbols"`。

`mimalloc` 依赖 `libmimalloc-sys` 经 `cc` 编译单个 `static.c`（MSVC 下通过薄 C++17 包装文件启用原子操作），需要把零 C 红线精准收束到「核心与宿主库零豁免、可执行入口单条审计白名单」。

## 结论

1. **核心、宿主与网关库继续保持真·零 C、零豁免**：`zenpie-gateway`、`zenpie-host` 与 `zenpie-core`（含 `wasmi` 插件运行时、`reqwest` + `rustls` + `rustls-graviola` 纯 Rust TLS、归档压缩与加密存储）严禁任何 C 源码或 `cc`/`cmake`/`bindgen` 使用者。CI `gateway-zero-c` 作业以 `CC=/bin/false CXX=/bin/false cargo build -p zenpie-gateway -p zenpie-host -p zenpie-core` 强制断言，`tests/deps` 通过 `CORE_ZERO_C_ROOTS` 与 `TreeScope::CoreZeroC` 零豁免守门。
2. **仅统一可执行入口白名单引入 `mimalloc`**：`mimalloc`（默认 v3 特性，不开启 `override`）仅挂在 `crates/zenpie/src/main.rs` 的 `#[global_allocator]`，绝不进入 `zenpie-gateway` / `zenpie-host` / `zenpie-core` 等库 crate（统一单二进制架构见 [ADR-0020](0020-Unify-desktop-and-gateway-into-single-zenpie-binary.md)）。`tests/deps` 的 `GATEWAY_AUDITED_CC_CONSUMERS` 登记无头 `zenpie --no-default-features` 入口允许的 `libmimalloc-sys`、`embed-resource` 与 `vswhom-sys`；全仓硬封禁的 `BANNED_FFI_CRATES`（`ring`、`aws-lc-sys`、`aws-lc-rs`、`openssl-sys`、`zstd-sys`、`libz-sys`、`bzip2-sys`、`libsqlite3-sys`、`freetype-sys`）在网关与无头入口侧依然零豁免。
3. **仅 Windows MSVC 目标引入 `vc-ltl` 共享系统 CRT**：`crates/zenpie/Cargo.toml` 在 `[target.'cfg(all(windows, target_env = "msvc"))'.dependencies]` 挂载 `vc-ltl = "5.3.1"`（并在 `crates/zenpie/src/main.rs` 显式 `extern crate vc_ltl as _;`）。`vc-ltl` 内置 `x64`/`ARM64` 预编译导入库，零 `cc` 依赖、零构建期网络下载，不出现在 macOS / Linux 依赖树中；`deny.toml` 同步放行文件级弱著佐权许可 `EPL-2.0`。
4. **桌面端 C 来源与 `cargo tree` 守门方式不变**：桌面端库 `zenpie-desktop` 与启用 `gui` 特性的 `zenpie` 入口按平台守门（Linux `freetype-sys`/`wayland-backend`，Windows `embed-resource`/`vswhom-sys`）；`tests/deps` 继续基于 `cargo tree --target <triple>`（resolver v2）执行零 C 与无头判定。

## 否决的方案

- **维持 `zenpied` 零 `cc` 而放弃 `mimalloc`**：`zenpied` 是高频路由与并发 SSE/HTTP 转发守护进程，保留 `zenpie-host`/`zenpie-core` 真·零 C 即可守住核心协议与沙箱纯净度，无需为拒绝单个 MIT 分配器牺牲运行期性能。
- **使用 `thunk-rs` 等构建期外网下载封装替代 `vc-ltl` crate**：构建脚本依赖宿主机 `curl`/`7z` 并现场联网下载二进制，破坏 `--locked` 离线可复现构建与 CI 稳定性；官方 `vc-ltl` crate 自带导入库且零传递依赖。
- **开启 `mimalloc` 的 `override` 特性**：Unix 上经符号拦截替换进程 C `malloc` 可能与 `gpui` 底层平台图形/系统库产生交互风险；Rust `#[global_allocator]` 在三平台行为一致且安全。
- **将 `mimalloc` 放入 `zenpie-core` / `zenpie-host`**：会污染可嵌入库 crate 的零 C 边界，并导致下游或 E2E 测试发生全局分配器冲突。

## 重查条件

当 `mimalloc` 或 `vc-ltl` 改变构建依赖/许可证、`gpui-kit` 升级导致桌面 C 来源变化，或核心/宿主库出现新的 C 依赖需求时，重写本结论并同步 `tests/deps` 与 `deny.toml`。

## 附录

实测条件：2026-12-09，Windows 11 x64（Visual Studio 2026 Insiders / MSVC 14.44），rustc 1.100.1，`mimalloc` 0.1.52（`libmimalloc-sys` 0.1.49），`vc-ltl` 5.3.1，`wasmi` 2.0.5，`reqwest` 0.13 + `rustls-graviola` 0.4，`gpui-kit` 0.13.0。

| crate | 作用域 | 平台 | 说明 |
| --- | --- | --- | --- |
| `libmimalloc-sys`（经 `mimalloc`） | 仅 `zenpie` 入口 | 全平台（macOS / Linux / Windows） | 编译 Microsoft mimalloc v3 `static.c`（MSVC 经 C++17 包装），MIT |
| `vc-ltl` | 仅 `zenpie` 入口 | 仅 Windows MSVC（x64 / ARM64） | 预编译导入库链接系统 `msvcrt.dll`/`ucrtbase.dll`，无 `cc` 调用，EPL-2.0 |
| `freetype-sys`（经 `zed-font-kit`） | 仅 `zenpie-desktop` / `zenpie/gui` | 仅 Linux | `gpui` 字体栅格化（FreeType C 源码） |
| `wayland-backend` | 仅 `zenpie-desktop` / `zenpie/gui` | 仅 Linux | `gpui` 开启 `log` 特性编译 `log_shim.c` |
| `embed-resource` | `zenpie` 入口与 `gpui-pre` | 仅 Windows 生效 | `rc.exe` 编译 `.rc` 应用图标清单（不编 C） |
| `vswhom-sys` | 随 `embed-resource` | 仅 Windows 构建主机 | 定位 Visual Studio 安装目录的 C++ 小文件 |

Windows 实测验证：`--release`（`opt-level = 3`、`lto = "fat"`、`codegen-units = 1`、`panic = "abort"`、`strip = "symbols"`）产出 `zenpied.exe` 体积为 12,897,792 字节（12.30 MiB），`dumpbin /dependents zenpied.exe` 仅依赖系统内置 DLL（`KERNEL32.dll`、`bcryptprimitives.dll`、`api-ms-win-core-synch-l1-2-0.dll`、`ws2_32.dll`、`ntdll.dll`、`crypt32.dll`、`advapi32.dll`、`msvcrt.dll`），无 `VCRUNTIME140.dll` / `VCRUNTIME140_1.dll`；四目标（`aarch64-apple-darwin`、`x86_64-unknown-linux-gnu`、`x86_64-pc-windows-msvc`、`aarch64-pc-windows-msvc`）`zenpie-host` + `zenpie-core` 的 `cargo tree -i cc` 全为空，`zenpied` 的 `cargo tree -i cc` 仅有 `libmimalloc-sys`，且 `vc-ltl` 仅出现在 Windows MSVC 目标。

复现命令：

```bash
CC=/usr/bin/false CXX=/usr/bin/false cargo build -p zenpie-gateway -p zenpie-host -p zenpie-core
for t in aarch64-apple-darwin x86_64-unknown-linux-gnu x86_64-pc-windows-msvc aarch64-pc-windows-msvc; do
  cargo tree -p zenpie-gateway -p zenpie-host -p zenpie-core --target $t -e normal,build -i cc
  cargo tree -p zenpie --no-default-features --target $t -e normal,build -i cc --prefix none | sort -u
done
cargo test -p zenpie-deps-guard && cargo deny check bans licenses sources
```

历史对照数据见 [docs/knowledge/zero-c-dependency-audit.md](../knowledge/zero-c-dependency-audit.md)。
