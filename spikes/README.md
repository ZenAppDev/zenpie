# Spike 目录

M0 探索期的可运行探针，**不属于发布物**：根 `Cargo.toml` 已用 `exclude = ["spikes"]` 把它们挡在工作区之外，
所以这里的依赖不会进入主依赖树，也不会影响 `cargo deny` 与 `tests/deps` 的守门结论。

| 目录 | 用途 | 结论 |
| --- | --- | --- |
| `gateway/` | 网关侧最小可运行栈：纯 Rust TLS 注入、SOCKS5 代理、tar+gz 打包 | 见 [docs/knowledge/zero-c-dependency-audit.md](../docs/knowledge/zero-c-dependency-audit.md) |
| `desktop/` | 桌面侧依赖实测：`gpui` + `gpui-component` 与系统集成 crate | 同上 |
| `wasmi/` | Core Wasm ABI 原型与 `wasmi` 性能实测：编译、实例化、导入导出往返、流式改写、fuel 分片抢占 | 见 [docs/knowledge/wasmi-spike-results.md](../docs/knowledge/wasmi-spike-results.md) |

跑法：进入对应目录直接 `cargo run` / `cargo tree`，与主工作区互不干扰。
