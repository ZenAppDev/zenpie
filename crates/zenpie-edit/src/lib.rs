//! 本地 Agent 配置的保格式编辑。所有变换先在内存中生成预览。

#![forbid(unsafe_code)]

mod jsonc;
mod markdown;
mod toml;

pub use jsonc::{JsoncEditError, edit_jsonc};
pub use markdown::{BlockError, edit_managed_markdown, edit_managed_markdown_with_options};
pub use toml::{TomlEditError, edit_toml};
