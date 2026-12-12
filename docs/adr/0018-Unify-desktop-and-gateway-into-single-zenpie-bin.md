---
sources: [Cargo.toml, crates/zenpie/src/main.rs, crates/zenpie-gateway/Cargo.toml, crates/zenpie-desktop/Cargo.toml, "crates/zenpie-x/src/ota/**", scripts/release/package.py, .github/workflows/ci.yml]
recheck-when: "macOS or Windows packaging requires separate executable signatures, or desktop and gateway release cadences diverge"
created: 2026-12-12
---

# Unify desktop and gateway into single zenpie binary

此前将桌面端与无头网关拆为 `zenpie-desktop` 和 `zenpied` 两个二进制，导致打包签名、Windows 自安装与双二进制 OTA 重复维护。

决定将全仓收敛为单一二进制 `zenpie`，彻底移除旧双二进制入口并保留三层 crate 边界。`crates/zenpie-gateway` 维持零 C 纯库，`crates/zenpie-desktop` 维持 gpui-kit 桌面纯库（见 ADR-0017），`crates/zenpie` 提供默认 CLI 与 `--gui` 桌面入口。Windows 与 macOS 发行含 GUI 的统一归档，Linux 仅发行 `--no-default-features` 无头多架构 Docker 镜像。

否决了保留 `zenpied` 兼容垫片、默认无参拉起 GUI 以及合并为单 crate 的方案。保留垫片仍需维护双二进制发版与 OTA，默认拉起 GUI 会破坏 SSH 无头场景，合并单 crate 会破坏桌面端隔离与网关零 C 守门。
