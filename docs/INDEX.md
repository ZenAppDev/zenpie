# INDEX

本项目文档的索引。代码里看不出来的决策、实验数据和外部限制记在 `docs/adr/`，一条结论一个文件。修改下面“按代码位置”列出的文件之前，先打开对应的 ADR，核对它记录的条件。

<!-- docstrata:begin 以下由 docstrata 生成，手改会被覆盖 -->

## ADR（3 条）

- [ADR-0001](adr/0001-Zero-C-dependency-applies-to-the-gateway-not-the.md) Zero C dependency applies to the gateway, not the desktop · 重查：gpui or wasmtime upgrade removes the C source dependency
- [ADR-0002](adr/0002-Use-wasmi-for-pure-Rust-zero-C-Wasm-plugins.md) Use wasmi for pure Rust zero-C Wasm plugins · 重查：wasmtime removes C helper compilation or wasmi adds native Component Model
- [ADR-0003](adr/0003-Use-a-JSON-field-named-Core-Wasm-ABI-instead-of.md) Use a JSON field-named Core Wasm ABI instead of the Canonical ABI · 重查：wasmi gains native Component Model support or plugin control-plane payloads routinely exceed tens of KB

## 按代码位置

修改这些文件之前，先打开对应的 ADR。

- ``
  - `Cargo.toml`：ADR-0002
  - `deny.toml`：ADR-0001
- `crates/**`：ADR-0001
- `crates/zenpie-abi/**`：ADR-0002、ADR-0003
- `crates/zenpie-host/**`：ADR-0002、ADR-0003
- `crates/zenpie-plugin/**`：ADR-0002、ADR-0003
- `docs/architecture/03-plugin-abi.md`：ADR-0002
- `docs/specs/core-wasm-abi.md`：ADR-0003
- `tests/deps/**`：ADR-0001
- `wit/**`：ADR-0003

## 其他文档

- [specs/core-wasm-abi.md](specs/core-wasm-abi.md)
- [guides/dev-environment.md](guides/dev-environment.md)
- [architecture/01-architecture.md](architecture/01-architecture.md)
- [architecture/02-layout.md](architecture/02-layout.md)
- [architecture/03-plugin-abi.md](architecture/03-plugin-abi.md)
- [architecture/04-cicd-ota.md](architecture/04-cicd-ota.md)
- [architecture/05-plugin-discovery-update.md](architecture/05-plugin-discovery-update.md)
- [architecture/06-e2e-testing.md](architecture/06-e2e-testing.md)
- [knowledge/wasmi-spike-results.md](knowledge/wasmi-spike-results.md)
- [knowledge/zero-c-dependency-audit.md](knowledge/zero-c-dependency-audit.md)

<!-- docstrata:end -->
