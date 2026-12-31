# 桌面宿主与菜单栏规范（`crates/gui/zenpie-gui`）

本文件仅保留测试尚未覆盖的运行时生命周期与内存红线。全局命令与沙箱规范见根目录 `AGENTS.md`，架构背景见 ADR。

## 双二进制与 C2 生命周期红线（`src/main.rs`、`src/gui.rs`、`src/app_actor.rs`）

- **进程边界**：桌面端（`zenpie-gui`）与无头网关（`zenpie`）严格分离；`zenpie-gui` 仅通过本地 IPC + WS 管理协议连接网关，绝不直接链接 `zenpie-gateway` / `zenpie-core` / `zenpie-host` / `zenpie-agent`。
- **启动防白屏**：主窗口初始化必须设 `visible(false)` 并按 `ZENPIE_THEME` / `--theme` 预设浅/深底色，待前端提交首帧调用 `ui_ready` 后再 `show()`（非 `ZENPIE_NO_FOCUS` 时 `set_focus()`）。

## Tauri v2 桌面宿主与 IPC 红线

- **权限默认全拒（`capabilities/default.json`）**：Tauri v2 默认拒绝所有窗口与插件操作。新增窗口能力（如 `core:window:allow-start-dragging`）或插件调用时，必须同步写入 `crates/gui/zenpie-gui/capabilities/default.json`，否则运行时静默失败。
- **单 `dispatch` 命令与双向闭合**：桌面宿主收敛为单一 `#[tauri::command] async fn dispatch(cmd: String, args: Option<serde_json::Value>)`，`src/gui.rs` 仅注册 `tauri::generate_handler![dispatch]`。新增或调整命令时，必须在 `dispatch_sync` / `dispatch_async` 的字符串分支中手动按 `camelCase` 键名从 `args` 取参，并与 `apps/desktop-ui/src/bridge.ts` 保持双向闭合；`tests/verify/tests/arch_guard.rs`（`gui_commands_match_frontend_bridge`）自动断言单一 `dispatch` 注册与两端命令集完全对齐。
- **异步命令所有权与序列化边界**：`async fn` 命令入口与异步分发参数须使用拥有所有权的类型（如 `String`，禁止 `&str`），错误返回须实现 `Serialize`（统一返回 `String`）。全仓已按 ADR-0005 统一使用 `serde` 与 `serde_json`（禁止重新引入 `deser` / `deser-json`），GUI 壳仍须严守双二进制边界、禁止直接链接网关 crate。
- **主线程零阻塞与 `listen` 退订**：文件与网络 I/O 严禁阻塞 Tauri 主线程，必须走 async 或 `spawn_blocking`。前端 `listen('zenpie:...')` 订阅必须在 `useEffect` 清理函数中处理异步竞态并调用 `unlisten()`。
- **所有退出路径先落盘再 `exit(0)`**：`AppActor` 持有窗口无关的 8 秒撤销删除队列（`UNDO_FOR`）。所有退出路径（含 `WindowEvent::CloseRequested` 经 `actor.on_window_close()`、`Update::QuitApp`、单实例 IPC `GuiCommand::Quit` / `GuiCommand::QuiesceForUpdate`、定时退出 `ZENPIE_EXIT_AFTER_MS` 及 `verify_exit`）都必须先执行 `flush_pending_removals()`（或 `flush_pending_removals_async()`）刷盘待定删除。关窗路径按 `close_to_tray` 决定保留托盘或关闭网关，随后统一调用 `exit(0)` 退出进程，确保回收全部 WebKit XPC 辅助进程。

## 原生菜单栏内存预算（`src/tray.rs`）

- 后台常驻 `zenpie-gui --tray`（经 `reclaim_tray_idle_memory()` 与 `TrayWindowLifecycle` 回收）与 `zenpie serve` 合计物理内存须 `≤ 35 MiB`；点击「打开 ZenPie」时优先通过 `zenpie-gui` 单实例 IPC 唤醒或拉起 `zenpie-gui` 主进程（严禁读取 `ZENPIE_DAEMON_BIN`）。
