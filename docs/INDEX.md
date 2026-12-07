# INDEX

本项目文档的索引。代码里看不出来的决策、实验数据和外部限制记在 `docs/adr/`，一条结论一个文件。修改下面“按代码位置”列出的文件之前，先打开对应的 ADR，核对它记录的条件。

<!-- docstrata:begin 以下由 docstrata 生成，手改会被覆盖 -->

## ADR（1 条）

- [ADR-0001](adr/0001-Zero-C-dependency-applies-to-the-gateway-not-the.md) Zero C dependency applies to the gateway, not the desktop · 重查：gpui or wasmtime upgrade removes the C source dependency

## 按代码位置

修改这些文件之前，先打开对应的 ADR。

- `crates/**`：ADR-0001
- `deny.toml`：ADR-0001
- `tests/deps/**`：ADR-0001

## 其他文档

- [guides/dev-environment.md](guides/dev-environment.md)
- [architecture/01-architecture.md](architecture/01-architecture.md)
- [architecture/02-layout.md](architecture/02-layout.md)
- [architecture/03-plugin-abi.md](architecture/03-plugin-abi.md)
- [architecture/04-cicd-ota.md](architecture/04-cicd-ota.md)
- [knowledge/zero-c-dependency-audit.md](knowledge/zero-c-dependency-audit.md)

<!-- docstrata:end -->
