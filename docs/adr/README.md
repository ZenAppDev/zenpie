# 项目决策与经验记录（`docs/adr/`）

这里记录代码里看不出来的决策、被否决的方案、实验数据和外部限制。每个文件是一条现在仍然有效的结论。

<!-- docstrata:begin 以下由 docstrata 生成，手改会被覆盖 -->

有效 3 条，共 3 条。

- [ADR-0002](0002-Use-wasmi-for-pure-Rust-zero-C-Wasm-plugins.md) Use wasmi for pure Rust zero-C Wasm plugins · `Cargo.toml` +4 · 重查：wasmtime removes C helper compilation or wasmi adds native Component Model
- [ADR-0003](0003-Use-a-JSON-field-named-Core-Wasm-ABI-instead-of.md) Use a JSON field-named Core Wasm ABI instead of the Canonical ABI · `docs/specs/core-wasm-abi.md` +4 · 重查：wasmi gains native Component Model support or plugin control-plane payloads routinely exceed tens of KB
- [ADR-0004](0004-Gateway-stays-zero-C-while-desktop-C-sources-are.md) Gateway stays zero C while desktop C sources are audited per platform · 别名 ADR-0001 · `crates/**` +2 · 重查：gpui-kit upgrade changes the desktop C sources or cargo metadata gains per-target feature resolution

<!-- docstrata:end -->
