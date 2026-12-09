# ZenPie 桌面端 UI/UX 架构边界

> 状态：待重设计（2026-12-09）。旧版桌面端视觉、排版、导航与页面线框图草案已归档，不作为新版 UI/UX 设计的预设约束。

本文只保留桌面端重构必须遵守的架构与契约硬边界；具体视觉系统、信息架构、组件库与交互规范待新版 UI/UX 设计系统确立后补齐。

## 必须保留的边界

1. **产品原则与定位**：遵循 [PRODUCT.md](../../PRODUCT.md)（本地优先、默认不越界、最小侵入落盘与 Diff 确认、克制但不牺牲好用、底层强隔离、不静默失败）。
2. **品牌资产**：Logo、字标与 App 图标以 `assets/brand/` 和 [ADR-0008](../adr/0008-Generate-brand-assets-from-code-with-graphite-li.md) 为唯一真源，不在本次重设计中推翻。
3. **模块分层**：`crates/desktop` 仅通过 `zenpie-api`、`zenpie-client`、`zenpie-decl`、`zenpie-agent` 与 `zenpie-x` 交互，不依赖 `zenpie-core`、`zenpied`、`zenpie-host` 或 `zenpie-plugin`（由 `tests/deps/tests/workspace.rs` 强制校验）。
4. **插件契约兼容**：`crates/zenpie-decl` 已按 [ADR-0011](../adr/0011-Version-contract-crates-at-1-0-and-retire-ABI-0-1.md) 冻结为 `1.0` 跨仓契约。新版桌面端可以自由重设计视觉风格、导航结构与交互流程，但必须保持对插件声明的 `PageLayout`、`DeclNode`（含 `Unknown` 安全降级）与 `SettingType` 的向后兼容渲染。
5. **安全确认不可仿造**：插件权限确认、独占槽位切换、高危写盘 Diff 确认与远端节点高危操作由桌面端宿主原生承载，插件不能绕过或伪造。
6. **三平台与零 C 红线**：桌面端基于 `gpui-kit` 覆盖 macOS、Windows 与 Linux 三平台，依赖边界受 [ADR-0012](../adr/0012-Allow-mimalloc-and-vc-ltl-with-core-zero-C-guard.md) 和 `tests/deps/tests/workspace.rs` 约束。
