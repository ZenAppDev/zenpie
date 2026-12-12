//! 本地 Agent 配置的保格式编辑。所有变换先在内存中生成预览。

mod jsonc;
mod markdown;
mod toml;
mod yaml;

pub use jsonc::{JsoncEditError, edit_jsonc};
pub use markdown::{BlockError, edit_managed_markdown};
pub use toml::{TomlEditError, edit_toml};
pub use yaml::{YamlEditError, edit_yaml};
