# M0 桌面端主骨架原型

> 日期：2026-12-08。对应 [01-architecture.md §10](../architecture/01-architecture.md) M0「`gpui-component` 主骨架与 4 套模板三平台实跑」，
> 规范见 [02-layout.md](../architecture/02-layout.md)，场景 `E2E-DESKTOP-001`。

## 范围

- **已落地**：固定三段式 App Shell（顶部栏 / 左侧导航 / 主工作区）、能力中心只挂激活的独占插件、
  4 套标准模板（`MasterDetail` / `GridCards` / `FormSettings` / `Dashboard`）、`AgentTargets` 与 `LoadMode` 交互、
  `Plan-Only` Diff 审批抽屉、`Node::Unknown` 逐节点降级、浅色 / 深色双主题、窗口宽度断点（导航折叠、网格列数）。
- **原型数据**：页面内容是贴近线框图的静态数据（`crates/desktop/src/pages.rs`）；接管理 API、`zenpie-agent` 落盘与插件声明渲染在 M2。

## 实现要点

- 渲染基于 `gpui-kit` 0.13（`gpui-pre` + `gpui-component`）。尺寸、颜色、字号全部来自 `crates/desktop/src/tokens.rs`，
  与 02-layout.md §1 一一对应；开关、复选框、主按钮用 gpui-component，并把它的主题 Token 对齐到钴蓝强调色。
- 连通分段控件按 §1.3 自绘（轨道 `bg.hover`、选中段抬升底色 + 强调色文字）：组件库的描边按钮选中态在深色主题下不可辨。
- GridCards 列数先按窗口宽度取 2 / 3 列，单张卡片窄于 260 px 时再减列（抽屉打开时主区只剩约 430 px）。
- 导航模型与模板映射是纯 Rust（`shell.rs`），由 `crates/desktop/tests/layout.rs` 无头验证；
  三平台窗口冒烟由 CI `Desktop Smoke` 拉起真实窗口截图并校验干净退出。

## macOS 截图（Apple Silicon，1240 × 800）

| 模板 | 截图 |
| --- | --- |
| Dashboard（总览） | ![overview](assets/m0-desktop/macos-overview-dashboard.png) |
| MasterDetail（MCP） | ![mcp](assets/m0-desktop/macos-mcp-master-detail.png) |
| GridCards + Diff 抽屉（Agent 接入） | ![agents](assets/m0-desktop/macos-agents-grid-drawer.png) |
| FormSettings（设置） | ![settings](assets/m0-desktop/macos-settings-form.png) |
| 深色主题（WebSearch + KeyPool 表格；M0 时的独立页面，搜索源与 KeyPool 现已归入 MCP 详情页） | ![dark](assets/m0-desktop/macos-websearch-dark.png) |

Linux（Xvfb + lavapipe）与 Windows 截图见 CI `Desktop Smoke` 的 `desktop-screenshots-*` 产物。

## 复现

```bash
cargo run -p desktop -- --page agents --drawer
.github/scripts/desktop-smoke.sh target/debug/zenpie-desktop shots macos
```
