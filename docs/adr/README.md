# 项目决策与经验记录（`docs/adr/`）

这里记录代码里看不出来的决策、被否决的方案、实验数据和外部限制。每个文件是一条现在仍然有效的结论。

<!-- docstrata:begin 以下由 docstrata 生成，手改会被覆盖 -->

有效 2 条，共 2 条。

- [ADR-0001](0001-Zero-C-dependency-applies-to-the-gateway-not-the.md) Zero C dependency applies to the gateway, not the desktop · `crates/**` +2 · 重查：gpui or wasmtime upgrade removes the C source dependency
- [ADR-0002](0002-Use-wasmi-for-pure-Rust-zero-C-Wasm-plugins.md) Use wasmi for pure Rust zero-C Wasm plugins · `Cargo.toml` +4 · 重查：wasmtime removes C helper compilation or wasmi adds native Component Model

<!-- docstrata:end -->
