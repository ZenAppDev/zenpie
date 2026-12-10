//! 零冲突兼容转发薄层：保留 `ui.rs` 既有模块声明与 `super::live::format_synced_ago` 引用路径，
//! 并将手动添加 / 粘贴导入配置类型转发至 `ui/matrix/paste_import.rs`。

pub(in crate::ui) use super::live::format_synced_ago;
pub(in crate::ui) use super::matrix::paste_import::{DrawerConfig, SelectExistingCallback};
