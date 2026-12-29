# INDEX

本项目文档的索引。代码里看不出来的决策、实验数据和外部限制记在 `docs/adr/`，一条结论一个文件。修改下面“按代码位置”列出的文件之前，先打开对应的 ADR，核对它记录的条件。

<!-- docstrata:begin 以下由 docstrata 生成，手改会被覆盖 -->

## ADR（2 条）

- [ADR-0002](adr/0002-桌面验证强制走沙箱与4625隔离端口.md) 桌面验证强制走沙箱与 4625 隔离端口 · 重查：扩展到 Linux/Windows 端到端测试，或日常实例默认端口变更
- [ADR-0004](adr/0004-双二进制分离与C2桌面三层混合架构.md) 双二进制分离与 C2 桌面三层混合架构 · 重查：Windows/Linux 真机暴露 WebView2/WebKitGTK 不可修复阻断，或开窗内存超出产品容忍

## 按代码位置

修改这些文件之前，先打开对应的 ADR。

- `apps/desktop-ui/**`：ADR-0004
- `crates/gateway/zenpie-gateway/Cargo.toml`：ADR-0004
- `crates/gui/zenpie-gui/**`：ADR-0004
- `tests/scenes/**`：ADR-0002

## 其他文档

- [guides/界面规范.md](guides/界面规范.md)
- [guides/验证策略.md](guides/验证策略.md)

<!-- docstrata:end -->
