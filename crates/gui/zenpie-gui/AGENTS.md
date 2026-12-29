# 桌面宿主与菜单栏规范（`crates/zenpie-desktop`）

本文件仅保留测试尚未覆盖的运行时生命周期与内存红线。全局命令与沙箱规范见根目录 `AGENTS.md`，架构背景见 ADR-0003。

## C2 生命周期红线（`src/gui.rs`、`src/app_actor.rs`）

- **启动防白屏**：主窗口初始化必须设 `visible(false)` 并按 `ZENPIE_THEME` 预设浅/深底色，待前端提交首帧调用 `ui_ready` 后再 `show()`（非 `ZENPIE_NO_FOCUS` 时 `set_focus()`）。
- **关窗必先落盘再退进程**：`AppActor` 持有窗口无关的 8 秒撤销删除定时器（`UNDO_FOR`）；`WindowEvent::CloseRequested` 必须先同步执行 `actor.flush_pending_removals()`，再调用 `app_handle.exit(0)` 退出进程，确保全部 WebKit XPC 辅助进程完全回收。

## 原生菜单栏内存预算（`src/tray.rs`）

- 后台常驻 `tray`（经 `reclaim_tray_idle_memory()` 与 `TrayWindowLifecycle` 回收）与 `serve` 合计物理内存须 `≤ 35 MiB`；点击「打开 ZenPie」时拉起独立 `zenpie --gui` 子进程。
