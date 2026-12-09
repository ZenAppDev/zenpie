//! 桌面端设计 Token（待新版 UI/UX 系统确立后填充）。
//!
//! 当前仅保留窗口基础尺寸常量与主题枚举，维持持久化偏好与主窗口编译。

/// 外观主题模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    /// 浅色主题。
    #[default]
    Light,
    /// 深色主题。
    Dark,
}

/// 窗口基础尺寸常量（像素）。
pub mod size {
    /// 最小窗口尺寸。
    pub const MIN_WINDOW: (f32, f32) = (960.0, 640.0);
    /// 历史旧版默认窗口尺寸（用于平滑迁移旧配置）。
    pub const LEGACY_DEFAULT_WINDOW: (f32, f32) = (1240.0, 800.0);
    /// 默认窗口尺寸。
    pub const DEFAULT_WINDOW: (f32, f32) = (1400.0, 880.0);
}
