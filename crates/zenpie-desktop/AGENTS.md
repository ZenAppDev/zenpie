# ZenPie Desktop Agent Guide

修改 `crates/zenpie-desktop/` 下的界面、Token、组件或交互测试前，先读 [桌面端 UI/UX 规范索引与协作流程](../../docs/guides/desktop-ui-workflow.md) 确认规范优先级与按需 skill。

## 本 crate 硬约束

1. **严守分层红线**：`crates/zenpie-desktop` 只能通过 `zenpie-api`、`zenpie-client`、`zenpie-agent`、`zenpie-decl`、`zenpie-x` 与网关交互，不得依赖 `zenpie-core`、`zenpie-gateway`、`zenpie-host` 或 `zenpie-plugin`（由 `tests/deps/tests/workspace.rs` 守门）。
2. **严禁 `unsafe` 与 `.unwrap()`**：`crates/zenpie-desktop/src/lib.rs` 启用 `#![forbid(unsafe_code)]`，业务与测试代码中禁止 `.unwrap()`，用 `?` 或带上下文的 `.expect(...)`。
3. **单一依赖与真实 API**：所有 GPUI 与组件导入走 `gpui_kit::*` / `gpui_kit::component::*` / `gpui_kit::base::*`。严禁凭 Web/React 记忆编造方法名，写之前先查 `.agents/skills/gpui-kit/SKILL.md` 或本地 crate 源码。
4. **Token 单一事实源**：颜色、间距、圆角、字号与动效参数从 `crates/zenpie-desktop/src/tokens.rs` 与 `cx.theme()` 读取，不散落裸 hex/rgb 字面量。
5. **稳定标识与原生桌面默认**：列表与循环渲染元素使用业务域派生的稳定 `ElementId`（不用数组下标）；按钮使用默认箭头光标，仅外链使用 `Link`；禁止把高频核心操作藏在 hover 后；浮层必须支持 `Esc` 关闭并将焦点还给触发控件。
6. **最小侵入安全落盘**：任何写入用户本地 Agent 配置文件的操作必须先走 `Plan` 产出 Diff 预览并由用户显式确认，保留一键回滚入口，绝不提供无预览的一键覆盖。
