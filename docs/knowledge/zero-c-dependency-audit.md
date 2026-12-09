# 零 C 编译依赖实测报告

> 结论日期：2026-12-07。对应 [01-architecture.md §7](../architecture/01-architecture.md) 的 D6 红线与 §9 风险表第一行。
> 实测环境：macOS 26（Apple Silicon, aarch64-apple-darwin）、rustc 1.100.1、cargo 1.100.1。
> 探针代码见 [spikes/](../../spikes/README.md)，可复现。

## 2026-12-09 增补：入口启用 `mimalloc` 与 Windows MSVC `vc-ltl` 之后

最新分层边界已取代原 ADR-0004 并记为 [ADR-0012](../adr/0012-Allow-mimalloc-and-vc-ltl-with-core-zero-C-guard.md)：

| 树 | 平台 | `cc` 直接使用者（resolver v2，`cargo tree --target`） | 实际编译 / 链接 |
| --- | --- | --- | --- |
| 核心与宿主（`zenpie-host` / `zenpie-core`） | 三平台 + Windows ARM64 | 无 | 无；`CC=/usr/bin/false CXX=/usr/bin/false` 构建通过 |
| 网关入口（`zenpied`） | 全平台 | 仅 `libmimalloc-sys` | 编译 Microsoft mimalloc v3 `static.c`（Windows MSVC 另链零 `cc` 的 `vc-ltl`） |
| 桌面（`desktop`） | macOS | `libmimalloc-sys`、`embed-resource` | mimalloc v3；`embed-resource` 非 Windows 空操作 |
| 桌面（`desktop`） | Linux | `libmimalloc-sys`、`embed-resource`、`freetype-sys`、`wayland-backend` | mimalloc v3；FreeType C 源码；`log_shim.c` |
| 桌面（`desktop`） | Windows（及 Windows 主机交叉构建） | `libmimalloc-sys`、`embed-resource`、`vswhom-sys` | mimalloc v3；`.rc` 资源；定位 VS 的 C++ 小文件；另链零 `cc` 的 `vc-ltl` |

## 2026-12-08 增补：接入 wasmi、纯 Rust reqwest 与 gpui-kit 0.13 之后

当时的结论与守门方式曾记为原 ADR-0004（现已由 [ADR-0012](../adr/0012-Allow-mimalloc-and-vc-ltl-with-core-zero-C-guard.md) 取代），这里保留历史数据作对照。

| 树 | 平台 | `cc` 直接使用者（resolver v2，`cargo tree --target`） | 实际编译 |
| --- | --- | --- | --- |
| 网关（`zenpied` / `zenpie-host` / `zenpie-core`） | 三平台 | 无 | 无；`CC=/usr/bin/false` 构建通过 |
| 桌面（`desktop`） | macOS | `embed-resource` | 无（仅 Windows 编 `.rc`） |
| 桌面 | Linux | `embed-resource`、`freetype-sys`、`wayland-backend` | FreeType C 源码；`log_shim.c` |
| 桌面 | Windows（及任何在 Windows 主机上的构建） | `embed-resource`、`vswhom-sys` | `.rc` 资源；一个 C++ 小文件 |

`ring` 只出现在 wasm 目标（gpui-kit 资源包在 wasm 上依赖 `reqwest`），三平台实际构建树里都没有；
但 `cargo metadata` 会把它算进三平台的元数据（特性跨目标统一计算），这是 `tests/deps` 改用 `cargo tree` 的原因。

下文为 2026-12-07 基于 `gpui` 0.2 的原始实测，保留作对照。

## 一句话结论

**D6「零 C 编译依赖」按当前技术栈无法字面成立，但可以收窄成一个可守门的事实**：
网关侧（`zenpied` / `zenpie-host` / `zenpie-core`）**完全无需 C 编译器**；
桌面侧仅因 `gpui` 的字体栈（`freetype-sys`）与栈扩容汇编（`psm`）需要 C 工具链，且**仅 Linux 触发 C 编译**。

## 分项实测

### 1. 网关侧依赖树：零 C 编译，可用 `CC=/usr/bin/false` 证明

把 C 编译器换成必然失败的可执行文件后仍能 `cargo build` 成功，说明整棵树没有真正去编 C。

| 依赖 | `cc` 进树？ | 真的编 C？ | 说明 |
| --- | --- | --- | --- |
| `wasmtime` 51 | 是 | **是** | `build.rs` 编 `src/runtime/vm/helpers.c`（67 行，调试内建符号转发）。只在 `runtime` + 宿主语言后端 + 支持的操作系统组合下编译 |
| `wasmtime-internal-fiber` 51 | 是 | **仅 Windows** | 只为 `os == "windows"` 编 `src/windows.c`；macOS / Linux 走内联汇编，直接 `return` |
| `psm`（经 `stacker`） | 是 | 否（本平台） | 只汇编 `.s` 文件，用 `cc` 当汇编器驱动 |
| `rustls` + `rustls-graviola` | 否 | 否 | 显式关掉 `default-features`（默认是 `aws_lc_rs`），并 `install_default()` 注入 graviola provider |

**移除 `wasmtime` 之后，网关侧依赖树在 macOS / Linux / Windows 三平台的 `cargo tree -i cc` 均为空**，
`cargo tree -i ring` 同样为空。也就是说：D7 的 `reqwest` + `rustls` + `rustls-graviola` 组合**真正做到了零 C**。

### 2. `rustls` 默认特性是最大的坑

`rustls 0.23` 的 `default = ["aws_lc_rs"]`，一旦漏写 `default-features = false`，
`aws-lc-sys` 会带着 NASM/CMake 需求进来。实测必须三件套一起写：

```toml
rustls = { version = "0.23", default-features = false, features = ["std", "tls12", "logging"] }
rustls-graviola = "0.4"     # 自带 graviola provider，default 特性为空
```

`reqwest 0.13` 同理，并且要用 `rustls-no-provider` 而不是 `rustls`：

```toml
reqwest = { version = "0.13", default-features = false,
            features = ["rustls-no-provider", "http2", "stream", "charset", "socks"] }
```

然后显式 `use_preconfigured_tls(...)`，否则 reqwest 会自己再挑一个 provider。
**实测结果**：注入 graviola 后 `ClientConfig` 构建成功、真实 HTTPS 抓取成功（rust-lang.org 返回 18595 字节）、
`socks5h://` 代理客户端构建成功、`tar` + `flate2`(rust_backend) 打包成功。

### 3. 桌面侧：`gpui` 会把 C 工具链拖进来

| 来源 | 平台 | 编什么 | 能否关掉 |
| --- | --- | --- | --- |
| `gpui` → `zed-font-kit` → `freetype-sys` | **仅 Linux** | FreeType C 源码 | 关不掉（`font-kit` 是 Linux 的必需特性） |
| `gpui` → `stacker` → `psm` | 全平台 | 栈扩容**汇编**，不是 C | 关不掉，但只调汇编器 |
| `gpui-pre` / `gpui-kit-assets` → `embed-resource` | 仅 Windows | `.rc` 资源，不是 C | 关不掉 |

另有两条**可以关掉**的：

- `gpui_http_client` → `zed-reqwest`（Zed fork）**强制 `rustls` 的 `ring` 特性**，无法换成 graviola。
  这是 `ring` 出现在桌面依赖树的唯一来源。缓解方式是桌面端不直接用它发请求，一律走 `zenpie-client` 访问本地 `zenpied`。
- `gpui` 默认特性含 `wayland` / `x11`，其中 `wayland-backend` 在**开启 `log` 特性时**才会编 C
  （`src/sys/*/\_impl/log_shim.c`）。默认不开启，但 `cc` 作为 build-dependency 仍会进树。

### 4. 环境限制

`gpui` 在 macOS 上**必须用完整 Xcode**：`build.rs` 调 `xcrun metal` 编译 shader，
只有 CommandLineTools 时会报 `unable to find utility "metal"`。
两个可选解法，实测都可行：

- 装完整 Xcode；或
- 开启 `gpui` 的 `runtime_shaders` 特性（运行时编译 WGSL，跳过 Metal 离线编译）。**本机用这条路构建成功**。

## 对架构文档的影响（建议按 L3 流程记录 ADR）

1. **D6 需要改写成两条**：
   - 网关侧（`zenpied` 及其依赖）：零 C 编译，硬红线，`CC=/usr/bin/false` 可作 CI 断言；
   - 桌面侧：允许 C 工具链，但**只允许白名单内的三个来源**（`freetype-sys` / `psm` / `embed-resource`），
     且 macOS 与 Windows **不得出现 `freetype-sys`**（那是 Linux 专属）。
2. **`deny.toml` 不该 deny `cc`**。`cc` 在树里不代表编了 C（`psm` 只汇编、`embed-resource` 只编资源），
   deny 它只会制造噪音。改成：`deny` 真正的 C 源码 crate；`cc`/`cmake`/`bindgen` 的**使用者**必须逐条登记审计结论。
   这条已经落进 `tests/deps` 的 `check_cc_consumers`。
3. **`ring` 也应从「绝对禁止」改为「按组件禁止」**：桌面端依赖 `gpui` 就必然有 `ring`，
   但 `zenpied` 的依赖树必须没有它（`tests/deps` 的 `headless-daemon` 规则已覆盖）。
4. **D9 的 `wasmtime` 选型需要重新权衡**。它在本机直接违反 D6，且无法用特性关闭 C 编译。
   三条路：改用纯 Rust 解释器（如 `wasmi`，`cargo tree -i cc` 为空）、
   接受 `wasmtime` 并把 D6 收窄成「网关核心零 C」、或网关侧只跑声明式 + 动态库插件、把 Wasm 执行下沉到桌面端。
5. **`gpui` 版本约束**：需要 `runtime_shaders` 特性才能在只有 CommandLineTools 的机器上构建，
   建议把这条写进开发环境说明（`docs/guides/`）。

## 附：本次实测用到的判定命令

```bash
# 谁把 cc 拉进来了
cargo tree -i cc -e normal,build --target x86_64-unknown-linux-gnu --prefix none

# 某 crate 的构建脚本到底编不编 C
grep -o 'cc::Build\|\.compile(\|\.file(' <crate>/build.rs | sort -u

# 真·零 C 断言：把编译器换成必然失败的路径
CC=/usr/bin/false CXX=/usr/bin/false cargo build
```
