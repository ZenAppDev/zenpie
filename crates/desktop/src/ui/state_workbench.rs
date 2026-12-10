//! 工作台视图专属状态扩展（`DesktopModel` / `DesktopStore`）。
//!
//! 负责本机 Agent 显式探测（`ProbeLocalAgents`）、请求追踪抽屉与筛选（`TraceFilter`）、
//! Agent 备用模型切换及工作台侧的离线演示交互扩展；与 `state.rs` 主体解耦。
