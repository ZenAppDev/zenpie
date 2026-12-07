//! 本地 Agent 配置的保格式编辑。所有变换先在内存中生成预览。

#![forbid(unsafe_code)]

mod markdown;
mod toml;

pub use markdown::{BlockError, edit_managed_markdown};
pub use toml::{TomlEditError, edit_toml};
