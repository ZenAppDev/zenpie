# 桌面前端开发规范（`apps/desktop-ui`）

本文件仅保留静态检查无法替代的边界与交互坑。全局命令与沙箱红线见根目录 `AGENTS.md`，视觉与动效设计正本见 `../../DESIGN.md`。

## 纯展示边界

- 业务状态、撤销定时与密钥脱敏由 Rust `AppActor`/`UiSnapshot` 持有，前端不复制状态机，也不持久化密钥；所有宿主通信统一走 `src/bridge.ts`。

## 已知坑与交互规范

- **PanelUI `Dialog.Footer` 在 form 外**：`dialog.tsx` 会把 `Dialog.Footer` 移出内容面板渲染到独立底栏，位于 `<form>` 之外。提交按钮不要依赖隐式 `type="submit"`，须绑显式 `onClick` handler 或 `form` 属性。
- **滚动锚定**：主列表统一用 `src/scroll.tsx` 的 `<Scroll at={tab}>`（禁用原生 `overflow-anchor`，以 `ResizeObserver` + 底部补白锚定点击控件），折叠或展开不得跳动。
- **抽屉层叠**：配置抽屉统一由 `src/components/Drawer.tsx` 的 `DrawerHost` 承接，按 `Escape` 前须确认无打开的下拉或菜单浮层。
