---
supersedes: [ADR-0001]
aliases: [ADR-0001]
sources: ["crates/**", "tests/deps/**", deny.toml]
recheck-when: gpui-kit upgrade changes the desktop C sources or cargo metadata gains per-target feature resolution
created: 2026-12-08
---

# Gateway stays zero C while desktop C sources are audited per platform

## 背景

ADR-0001 把 D6 拆成「网关真·零 C、桌面只允许 gpui 的少数 C 来源」，白名单来自 `gpui` 0.2 的实测。
M0 桌面端改用 `gpui-kit` 0.13 后 C 来源变了，接入 `wasmi` 与纯 Rust `reqwest` 时还暴露出守门工具的一个外部限制。

## 结论

1. **网关侧零 C，没有任何豁免**：`zenpied` / `zenpie-host` / `zenpie-core` 可达的依赖里不得出现会编 C 的 crate 或构建工具使用者。
2. **桌面侧 C 来源按平台逐条审计**，全部来自 gpui-kit 且关不掉：Linux 的 `freetype-sys`、`wayland-backend`，Windows 的 `embed-resource`、`vswhom-sys`（详见附录）。`psm` 已不再出现。
3. **零 C 判定用 `cargo tree --target <triple>`，不用 `cargo metadata`**。metadata 的特性跨全部目标平台统一计算，加 `--filter-platform` 也一样。
   因此 wasm 专属依赖打开的 `rustls/ring` 会出现在三平台元数据里；弱依赖特性指向的可选依赖也会被列成边。

## 否决的方案

- **继续用 metadata 并把 `ring` 加进白名单**：网关树真出现 `ring` 时也会被放行，守门失去意义。
- **桌面端退回 `gpui` 0.2 + `gpui-component` 0.12 维持旧白名单**：旧组合已停止演进，白名单成员变化不影响原则。
- **只靠 `cargo deny`**：它不区分网关树与桌面树，表达不了「同一 crate 桌面允许、网关禁止」。

## 重查条件

gpui-kit 升级导致 C 来源增减、网关新增依赖引入构建工具，或 cargo 的 metadata 支持按目标解析特性时，重写结论并同步 `tests/deps` 的 `AUDITED_CC_CONSUMERS` 与 `deny.toml`。

## 附录

实测条件：2026-12-08，macOS 26 / Apple Silicon，rustc 1.100.1，`wasmi` 2.0.5，`reqwest` 0.13（`rustls-no-provider`）+ `rustls-graviola`，`gpui-kit` 0.13.0（`gpui-pre` 0.3.16）。
网关三平台 `cargo tree -i cc` / `-i ring` 为空，`CC=/usr/bin/false` 构建通过。

| crate | 平台 | 编译内容 |
| --- | --- | --- |
| `freetype-sys`（经 `zed-font-kit`） | 仅 Linux | FreeType C 源码 |
| `wayland-backend`（gpui 开启 `log` 特性） | 仅 Linux | `log_shim.c` |
| `embed-resource` | 仅 Windows 生效 | `.rc` 应用清单（不编 C） |
| `vswhom-sys` | 仅 Windows 构建主机（build-dependency 按主机解析） | 定位 VS 安装目录的 C++ 小文件 |

`ring` 只出现在 wasm 目标（gpui-kit 资源包在 wasm 上用 `reqwest`）。守门落点：`tests/deps` 对三个目标分别跑 `cargo tree`，
网关树走 `gateway-zero-c` 规则（不看白名单）；`deny.toml` 用 `[graph] targets` 限定三平台，`freetype-sys` 只允许经 `zed-font-kit` 引入。

复现命令：

```bash
CC=/usr/bin/false CXX=/usr/bin/false cargo build -p zenpied -p zenpie-host -p zenpie-core
for t in aarch64-apple-darwin x86_64-unknown-linux-gnu x86_64-pc-windows-msvc; do
  cargo tree -p zenpied -p zenpie-host -p zenpie-core --target $t -e normal,build -i cc
  cargo tree --workspace --target $t -e normal,build -i cc --prefix none | sort -u
done
cargo test -p zenpie-deps-guard && cargo deny check bans licenses sources
```

逐 crate 数据见 [docs/knowledge/zero-c-dependency-audit.md](../../docs/knowledge/zero-c-dependency-audit.md)。
