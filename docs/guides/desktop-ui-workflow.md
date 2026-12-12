# 桌面端 UI/UX 规范索引与协作流程

本文定义 ZenPie 桌面端（`crates/zenpie-desktop/`）的规范裁决顺位、技能入口与验证命令。界面偏好由 `crates/zenpie-desktop/src/prefs.rs` 持久化到 `config/desktop.json`。

## 1. 权威优先级

冲突时靠前条目无条件胜出：

1. **[PRODUCT.md](../../PRODUCT.md)**：产品边界、Core 与 Plugin 权责、写盘前 Diff 确认。
2. **`docs/adr/`**：优先核对 [ADR-0008](../adr/0008-Generate-brand-assets-from-code-with-graphite-li.md)、[ADR-0005](../adr/0005-Keep-node-admin-keys-in-the-OS-keyring-with-a-06.md)、[ADR-0012](../adr/0012-Allow-mimalloc-and-vc-ltl-with-core-zero-C-guard.md)、[ADR-0016](../adr/0016-Keep-desktop-single-workbench-with-tray-close-an.md)、[ADR-0017](../adr/0017-Keep-desktop-on-gpui-kit-GPU-rendering-instead-o.md)、[ADR-0018](../adr/0018-Unify-desktop-and-gateway-into-single-zenpie-bin.md)。
3. **[DESIGN.md](../../DESIGN.md) 与代码真源**：设计判断以 `DESIGN.md` 为准；Token、主题与图标以 `crates/zenpie-desktop/src/tokens.rs`、`crates/zenpie-desktop/src/theme.rs`、`crates/zenpie-desktop/src/icons.rs` 为唯一真源（不改动 `docs/architecture/`）。
4. **`gpui-kit-design-guides` 与 `gpui-kit`**（版本见根目录 `Cargo.toml`）：原生组件 API 与布局模式；与 `DESIGN.md` 冲突时以 `DESIGN.md` 为准（如 `ListRow` 左侧 `2px` `ink` 竖条、两次点击武装危险按钮、中文微文案）。
5. **`impeccable` 与 `emilkowalski/skills`**：视觉评审、极端数据压测与动效决策；动效实现一律映射到 GPUI `Presence`/`Transition` 与 `crates/zenpie-desktop/src/ui/components/motion.rs`，不照搬 Web CSS，也不运行面向 HTML/CSS 的 `impeccable detect`。

## 2. 技能分层与外部查询

调用 `gpui_kit::*` 或实现可打断过渡前先查本地技能或 crate 源码，不要按 Web/React 记忆猜测 API。`.agents/skills/` 中的桌面 UI/UX 技能分为两层：

### 自动触发核心技能（4 项，计入 `<skills>` 提示词预算）

- **`gpui-kit`**（`.agents/skills/gpui-kit/SKILL.md`）：原生组件签名、`Entity`/`RenderOnce`、焦点/快捷键与 `#[gpui_kit::test]`。
- **`gpui-kit-design-guides`**（`.agents/skills/gpui-kit-design-guides/SKILL.md`）：原生桌面布局、对齐脊线与 GPUI 裁剪特性。
- **`interrupt-ui`**（`.agents/skills/interrupt-ui/SKILL.md`）：开合/切换中途打断、连点防跳变与退场不阻塞点击。
- **`impeccable`**（`.agents/skills/impeccable/SKILL.md`，表面配置见 `.impeccable/config.json` 与 `.impeccable/surfaces/crates-zenpie-desktop-src-ui-shell-rs.md`）：用于视觉 critique、audit、polish 与方向锚定（pinning）；跳过面向 HTML/CSS 的 `impeccable detect` 与浏览器叠加层，改用 `cargo ui-shot` 验证真实渲染。

### 显式按需调用的 Emil 动效与打磨技能（9 项，`disable-model-invocation: true`，每轮自动注入 0 B）

需要时通过 `/skill` 显式调用，不会自动进入每轮对话提示词：

- **路由与品味**：`ask-emil`（按场景选技能）、`emil-design-eng`（组件交互与细节打磨）、`learn-taste`（把设计纠偏沉淀为规则）。
- **压测与评审**：`break-ui`（极端数据与窄宽压测）、`review-animations`（审查单个动效改动）、`improve-animations`（只读巡检全仓动效并出计划）。
- **动效增删与编排**：`animate`（从零决策并实现过渡）、`choreograph`（多元素时序编排）、`remove-animations`（删减多余动效）。

### 外部机器可读索引（按需检索）

- `https://gpui-kit.com/llms.txt`（单组件 `/component/<name>.md`）、Context7 ID（`/longbridge/gpui-kit`、`/websites/rs_gpui-component_gpui_component`、`/websites/rs_gpui-pre`），以及可选离线 stdio MCP `npx -y @dishuyl/gpui-kit-mcp`。

## 3. 原生验证命令

```bash
# 状态机、Token 对比度/动效、图标栈与 #[gpui_kit::test] 交互回归
cargo test -p zenpie-desktop

# 分层红线与桌面端 UI 静态卫生检查（tests/deps/src/ui_hygiene.rs）
cargo test -p zenpie-deps-guard

# 单进程多状态真窗实拍（调样式可用 cargo ui-inspector 或 --watch-tokens）
cargo ui-shot --story "workbench,models:drawer,dark:workbench,worst:models"

# 文档结构、引用、常驻上下文预算与图标校验
npm run context:check
```
