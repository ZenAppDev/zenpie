---
sources: [crates/zenpie-desktop/src/federation.rs, crates/zenpie-desktop/Cargo.toml]
recheck-when: "keyring switches its Linux backend to libdbus, zbus or secret-service gains a C build dependency, or cpui drops zbus"
created: 2026-12-08
---

# Keep node admin keys in the OS keyring with a 0600 file fallback

## 背景

[08-multi-instance-federation.md §7.1](../architecture/08-multi-instance-federation.md) 要求桌面端把远程服务器的管理密钥（`X-Zenpie-Admin-Key`）存进系统安全存储，`zenpie` 网关绝不保存其他服务器的管理密钥。早期原型曾把它们明文写在 `<data-dir>/desktop-nodes.json`（`0600`）。

Linux 上访问 Secret Service 有两条路线。一条经 `libdbus`（`dbus` / `libdbus-sys`）链接系统 C 库，`vendored` 特性还会用 `cc` 现场编译 libdbus。另一条是纯 Rust 的 `zbus` D-Bus 实现。另外，无头机器、WSL、精简窗口管理器上常常没有 Secret Service 守护进程（gnome-keyring / KWallet），这时任何路线都存不进去。

## 结论

1. **三平台都优先存系统安全存储**：桌面端经 `keyring` 4.x（`default-features = false, features = ["v1"]`）存取，服务名 `com.zenappdev.zenpie`，账户名 `node-admin-key:<节点 id>`。macOS 用 Keychain，Windows 用 Credential Manager，Linux 用 `zbus-secret-service-keyring-store`（纯 Rust `zbus` + `crypto-rust`）。
2. **写入失败才降级到 `0600` 文件**：写系统安全存储失败（典型是 Linux 没有 Secret Service 守护进程）时，管理 Key 写进 `desktop-nodes.json`，按条标记 `admin_key_storage = "file"`。写入成功的条目文件里只留 `admin_key_storage = "system"`，不留明文。读不到安全存储条目时，该节点降级为只读推理节点，不阻断其他节点。设 `ZENPIE_SECRET_STORE=file` 可强制只用文件。
3. **代码落点**：`crates/zenpie-desktop/src/federation.rs` 的 `SecretBackend` / `SystemKeyring` / `DesktopNodeStore`；回退路径由单测 `falls_back_to_0600_file_when_secret_store_unavailable` 守住。

## 否决的方案

- **Linux 一律只存 `0600` 文件**：最初的提议，理由是 Linux 会引入 C 依赖。实测纯 Rust 的 `zbus` 路线零 C，而且 `zbus` 已经经 `cpui-desktop` / `accesskit_unix` 在桌面端 Linux 依赖树里，所以 C 依赖的理由不成立。只存文件会让有 Secret Service 的主流桌面发行版白白失去系统级保护。
- **用 `keyring` 的 `dbus-secret-service-keyring-store`（libdbus）**：要么链接系统 `libdbus-1`，要么用 `vendored` 特性经 `cc` 编译 libdbus C 源码。两者都违反 [ADR-0021](0021-Use-CPUI-with-zero-C-guard.md)（原 ADR-0012 / ADR-0004）：桌面端的 C 来源要逐条审计，只允许白名单登记的极少数来源。
- **安全存储不可用时拒绝保存（fail-closed）**：无头 / WSL 用户会完全无法管理远端节点。管理 Key 只授予管理面，`0600` 文件已与 `gateway.json` 物理隔离，降级的风险可以接受，而且降级会在落盘形态里显式标出。

## 重查条件

`keyring` 默认 Linux 后端改为 libdbus，或 `zbus` / `secret-service` 引入 C 构建依赖，或 `cpui` 不再依赖 `zbus` 时，重写结论并重跑附录命令。后续若为剔除 `zbus-secret-service-keyring-store` 引入的 `smol`/`async-io` 重复运行时，可改为直接依赖 `keyring-core` + 平台原生 store（Linux 直接使用纯 Rust `secret-service` 6 `rt-tokio-crypto-rust`）。

## 附录

实测条件：2026-12-08，macOS 26 / Apple Silicon，rustc 1.100.1；2026-12-11 迁至 `cpui` `0.2.1` 后复核：`cpui-desktop` 与 `accesskit_unix` 在 Linux 上仍复用 `zbus` 5.19，纯 Rust 零 C 结论保持有效。

依赖版本：`keyring` 4.2.0、`keyring-core` 1.1.0；Linux 经 `zbus-secret-service-keyring-store` 1.0.1 → `secret-service` 5.2.0 + `zbus` 5.19.0；macOS 为 `apple-native-keyring-store` 1.0.3；Windows 为 `windows-native-keyring-store` 1.1.0。

- 三个目标上 `cargo tree -p keyring -e normal,build -i cc` 都不经过 `keyring` 子树，`cc` 只来自 ADR-0021 已审计白名单。`cargo test -p zenpie-deps-guard` 通过，`AUDITED_CC_CONSUMERS` 未变。
- `keyring` 子树新增的 `-sys` crate：macOS 为 `security-framework-sys`（系统框架绑定，不编 C），Windows 为 `windows-sys`，Linux 只有 `linux-raw-sys`（纯 Rust）。
- 新增依赖的许可证都在 `deny.toml` 白名单内（MIT / Apache-2.0，`sha1_smol` 为 BSD-3-Clause）。

复现命令：

```bash
for t in aarch64-apple-darwin x86_64-unknown-linux-gnu x86_64-pc-windows-msvc; do
  cargo tree -p keyring --target $t -e normal,build -i cc
  cargo tree -p keyring --target $t -e normal --prefix none | grep -- '-sys v' | sort -u
done
cargo test -p zenpie-deps-guard && cargo test -p zenpie-desktop --lib federation
```
