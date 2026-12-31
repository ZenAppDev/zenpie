# 项目决策与经验记录（`docs/adr/`）

这里记录代码里看不出来的决策、被否决的方案、实验数据和外部限制。每个文件是一条现在仍然有效的结论。

<!-- docstrata:begin 以下由 docstrata 生成，手改会被覆盖 -->

有效 3 条，共 3 条。

- [ADR-0002](0002-桌面验证强制走沙箱与4625隔离端口.md) 桌面验证强制走沙箱与 4625 隔离端口 · `tests/scenes/**` · 重查：扩展到 Linux/Windows 端到端测试，或日常实例默认端口变更
- [ADR-0004](0004-双二进制分离与C2桌面三层混合架构.md) 双二进制分离与 C2 桌面三层混合架构 · `crates/gui/zenpie-gui/**` +2 · 重查：Windows/Linux 真机暴露 WebView2/WebKitGTK 不可修复阻断，或开窗内存超出产品容忍
- [ADR-0005](0005-统一序列化栈至serde与serde_json.md) 统一全仓序列化栈至 serde 与 serde_json · `Cargo.toml` +2 · 重查：序列化栈出现更低代码膨胀且与 Tauri/axum 生态兼容的替代方案

<!-- docstrata:end -->
