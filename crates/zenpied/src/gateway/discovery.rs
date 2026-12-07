//! 插件索引自发现、安装与更新的网关接线（05 规范）。完整实现见后续提交。

use std::path::Path;

use axum::Router;
use std::sync::Arc;
use zenpie_x::dirs::Dirs;

use super::Shared;

/// 已安装插件绑定的来源（`<data>/plugin-state/<id>.json`）；没有记录时返回 `None`。
pub fn installed_source(dirs: &Dirs, id: &str) -> Option<String> {
    let path = dirs.data.join("plugin-state").join(format!("{id}.json"));
    read_source(&path)
}

fn read_source(path: &Path) -> Option<String> {
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    let repo = v.get("repository")?.as_str()?;
    Some(
        match v.get("installed_tag").and_then(serde_json::Value::as_str) {
            Some(tag) => format!("{repo}@{tag}"),
            None => repo.to_string(),
        },
    )
}

pub(crate) fn admin_routes() -> Router<Arc<Shared>> {
    Router::new()
}
