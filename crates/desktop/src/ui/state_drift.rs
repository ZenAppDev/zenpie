//! 同步 Diff 与外部漂移（Drift）决策状态扩展（`DesktopModel` / `DesktopStore`）。
//!
//! 负责处理受管文件被外部手工修改后暂停覆盖的逐文件跳过/覆盖决策及演示模拟入口；
//! 与 `state.rs` 主体解耦。
