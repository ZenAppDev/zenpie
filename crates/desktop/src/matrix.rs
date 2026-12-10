//! 能力中心三维矩阵控制器（02-layout.md §4.1，E2E-DESKTOP-002）。
//!
//! 每个条目三个维度：加载什么（`enabled`）× 给谁（`targets`）× 静态还是动态（`load_mode`），
//! 统一存成独占总控插件模块设置里的 `assignments`（`zenpie_decl::Assignment`）。
//!
//! - MCP（含反射为 MCP 工具的 `web_search` / `fetch`，07-websearch.md）在网关跑：经管理 API 写 `zenpied` 的插件设置，
//!   网关随即广播 `plugin.settings_changed`；
//! - 对等节点导出的 MCP 工具（08-multi-instance-federation.md §5.1）按节点一行 `peer:<peer_id>` 进同一矩阵，
//!   未分配时默认不可见（§7.3：新增对等节点不会自动扩大任何 Agent 的可见范围）；
//! - Skills 在本机跑：写内嵌 `zenpie-agent` 的插件设置（落盘持久化），下次 `list-index` 即生效。

use std::sync::Arc;

use serde_json::{Value, json};
use thiserror::Error;
use zenpie_agent::LocalHost;
use zenpie_client::AdminClient;
use zenpie_decl::{Assignment, LoadMode, Targets, assignments_of};

/// 设置模块名。
pub const MODULE: &str = "default";

/// 矩阵的一类能力。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Capability {
    /// MCP 服务与内置搜索工具（网关 `mcp` 槽位）。
    Mcp,
    /// Skills（本机 `skills` 槽位）。
    Skills,
}

impl Capability {
    /// 槽位名。
    pub fn slot(self) -> &'static str {
        match self {
            Capability::Mcp => "mcp",
            Capability::Skills => "skills",
        }
    }
}

/// 矩阵的一行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatrixRow {
    /// 能力。
    pub capability: Capability,
    /// 承载它的独占插件 id。
    pub plugin_id: String,
    /// 当前分配（未配置时为「全局默认、静态常驻」）。
    pub assignment: Assignment,
}

/// 矩阵操作失败。
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum MatrixError {
    /// 该能力没有上线的总控插件。
    #[error("没有上线的 {0} 总控插件")]
    NoHub(&'static str),
    /// 条目不存在。
    #[error("条目 {0} 不存在")]
    UnknownEntry(String),
    /// 管理 API。
    #[error("管理 API 失败：{0}")]
    Api(String),
    /// 本机宿主。
    #[error("本机宿主失败：{0}")]
    Local(String),
}

/// 对等节点在 MCP 矩阵里的分配 id 前缀（与 `Slot::Mcp` 插件约定一致）。
pub const PEER_PREFIX: &str = "peer:";

/// `Slot::Mcp` 反射的联网搜索 MCP 工具（07-websearch.md §2.1）：`(工具 id, 展示名)`。
pub const SEARCH_TOOLS: [(&str, &str); 2] = [("web_search", "Web Search"), ("fetch", "Fetch")];

fn default_assignment(id: &str, label: &str) -> Assignment {
    Assignment {
        id: id.to_string(),
        label: label.to_string(),
        enabled: true,
        targets: Targets::Global,
        load_mode: LoadMode::Static,
    }
}

/// 未分配时的默认值：上游 MCP Server 与 Skills 为「全局默认、静态常驻」；
/// 搜索工具（07-websearch.md §5）与对等节点工具（08 规范 §7.3）默认不可见，需要在矩阵里显式开启并勾选 Agent。
fn unassigned(id: &str, label: &str) -> Assignment {
    if SEARCH_TOOLS.iter().any(|(t, _)| *t == id) || id.starts_with(PEER_PREFIX) {
        Assignment {
            enabled: false,
            ..default_assignment(id, label)
        }
    } else {
        default_assignment(id, label)
    }
}

/// 从插件设置里列出条目（纯函数）：MCP 取 `servers` 并附加内置搜索工具 `web_search` / `fetch`，Skills 取 `skills`。
pub fn rows_of(capability: Capability, plugin_id: &str, settings: &Value) -> Vec<MatrixRow> {
    rows_with_peers(capability, plugin_id, settings, &[])
}

/// 同 [`rows_of`]，MCP 再附加已关联对等节点各一行（`peer:<peer_id>`，展示名 `节点 · <名称>`）。
///
/// `peers` 为 `(peer_id, 展示名)`；已有分配记录但节点已解绑的 `peer:*` 行也保留，便于用户看到并清理。
pub fn rows_with_peers(
    capability: Capability,
    plugin_id: &str,
    settings: &Value,
    peers: &[(String, String)],
) -> Vec<MatrixRow> {
    let (list, label_key) = match capability {
        Capability::Mcp => ("servers", "label"),
        Capability::Skills => ("skills", "name"),
    };
    let mut entries: Vec<(String, String)> = settings
        .get(list)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|e| {
            let id = e.get("id")?.as_str()?.to_string();
            let label = e
                .get(label_key)
                .and_then(Value::as_str)
                .unwrap_or(&id)
                .to_string();
            Some((id, label))
        })
        .collect();
    let assigned = assignments_of(settings);
    if capability == Capability::Mcp {
        entries.extend(
            SEARCH_TOOLS
                .iter()
                .map(|(id, label)| (id.to_string(), label.to_string())),
        );
        let mut peer_ids: Vec<(String, String)> = peers
            .iter()
            .map(|(id, name)| (format!("{PEER_PREFIX}{id}"), format!("节点 · {name}")))
            .collect();
        for a in &assigned {
            if let Some(id) = a.id.strip_prefix(PEER_PREFIX)
                && !peer_ids.iter().any(|(pid, _)| pid == &a.id)
            {
                peer_ids.push((a.id.clone(), format!("节点 · {id}（已解绑）")));
            }
        }
        entries.extend(peer_ids);
    }
    entries
        .into_iter()
        .map(|(id, label)| MatrixRow {
            capability,
            plugin_id: plugin_id.to_string(),
            assignment: match assigned.iter().find(|a| a.id == id) {
                // 分配记录不一定带展示名：沿用条目自身的名称
                Some(a) if a.label.is_empty() => Assignment {
                    label: label.clone(),
                    ..a.clone()
                },
                Some(a) => a.clone(),
                None => unassigned(&id, &label),
            },
        })
        .collect()
}

/// 写入（覆盖同 id）一条分配，其余设置字段原样保留（纯函数）。
pub fn upsert(settings: &Value, assignment: &Assignment) -> Value {
    let mut out = if settings.is_object() {
        settings.clone()
    } else {
        json!({})
    };
    let mut list = assignments_of(settings);
    match list.iter_mut().find(|a| a.id == assignment.id) {
        Some(a) => *a = assignment.clone(),
        None => list.push(assignment.clone()),
    }
    out["assignments"] = serde_json::to_value(list).unwrap_or(Value::Null);
    out
}

/// 矩阵控制器：管理 API（网关侧）+ 内嵌 `zenpie-agent`（本机侧）。
#[derive(Debug, Clone)]
pub struct Matrix {
    admin: AdminClient,
    agent: Option<Arc<LocalHost>>,
}

impl Matrix {
    /// `agent` 为 `None` 时只管理网关侧（远端无头实例没有本机插件）。
    pub fn new(admin: AdminClient, agent: Option<Arc<LocalHost>>) -> Self {
        Self { admin, agent }
    }

    async fn gateway_hub(&self, slot: &str) -> Result<Option<String>, MatrixError> {
        let plugins = self
            .admin
            .plugins()
            .await
            .map_err(|e| MatrixError::Api(e.to_string()))?;
        Ok(plugins
            .into_iter()
            .find(|p| {
                p.enabled
                    && matches!(p.state, zenpie_api::PluginState::Active { .. })
                    && p.slots.iter().any(|s| s.slot == slot)
            })
            .map(|p| p.id))
    }

    async fn hub(&self, c: Capability) -> Result<Option<String>, MatrixError> {
        match c {
            Capability::Skills => Ok(self.agent.as_ref().and_then(|a| a.skills_hub())),
            other => self.gateway_hub(other.slot()).await,
        }
    }

    async fn settings(&self, c: Capability, plugin: &str) -> Result<Value, MatrixError> {
        match (c, &self.agent) {
            (Capability::Skills, Some(a)) => Ok(a.settings(plugin, MODULE)),
            (Capability::Skills, None) => Err(MatrixError::NoHub("skills")),
            _ => self
                .admin
                .settings(plugin, MODULE)
                .await
                .map_err(|e| MatrixError::Api(e.to_string())),
        }
    }

    /// 网关已关联的对等节点 `(peer_id, 展示名)`（读取失败时视为没有，矩阵其余部分照常可用）。
    async fn peers(&self) -> Vec<(String, String)> {
        self.admin
            .peers()
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|p| {
                let name = if p.name.is_empty() {
                    p.id.clone()
                } else {
                    p.name
                };
                (p.id, name)
            })
            .collect()
    }

    async fn rows_for(&self, c: Capability, plugin: &str, settings: &Value) -> Vec<MatrixRow> {
        match c {
            Capability::Mcp => rows_with_peers(c, plugin, settings, &self.peers().await),
            Capability::Skills => rows_of(c, plugin, settings),
        }
    }

    /// 全部能力的当前矩阵（没有总控插件的能力跳过）。
    pub async fn rows(&self) -> Result<Vec<MatrixRow>, MatrixError> {
        let mut out = Vec::new();
        for c in [Capability::Mcp, Capability::Skills] {
            if let Some(plugin) = self.hub(c).await? {
                let settings = self.settings(c, &plugin).await?;
                out.extend(self.rows_for(c, &plugin, &settings).await);
            }
        }
        Ok(out)
    }

    /// 修改一个条目的三维分配，同步到承载它的宿主。返回写入后的设置。
    pub async fn set(&self, c: Capability, assignment: Assignment) -> Result<Value, MatrixError> {
        self.set_batch(c, &[assignment]).await
    }

    /// 原子批量更新同能力下的多条三维分配（如 Skills 一键全选应用默认配置），只落盘一次。
    pub async fn set_batch(
        &self,
        c: Capability,
        assignments: &[Assignment],
    ) -> Result<Value, MatrixError> {
        let plugin = self.hub(c).await?.ok_or(MatrixError::NoHub(c.slot()))?;
        let current = self.settings(c, &plugin).await?;
        let known = self.rows_for(c, &plugin, &current).await;
        let mut next = current;
        for assignment in assignments {
            if !known.iter().any(|r| r.assignment.id == assignment.id) {
                return Err(MatrixError::UnknownEntry(assignment.id.clone()));
            }
            next = upsert(&next, assignment);
        }
        match (c, &self.agent) {
            (Capability::Skills, Some(a)) => a
                .set_settings(&plugin, MODULE, next.clone())
                .map_err(|e| MatrixError::Local(e.to_string()))?,
            _ => {
                self.admin
                    .put_settings(&plugin, MODULE, &next)
                    .await
                    .map_err(|e| MatrixError::Api(e.to_string()))?;
            }
        }
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_default_to_global_static_and_upsert_preserves_fields() {
        let s = json!({
            "servers": [{"id": "docs"}, {"id": "lab", "label": "Lab"}],
            "assignments": [{"id": "lab", "targets": {"mode": "specific", "agents": ["claude"]}, "load_mode": "dynamic"}]
        });
        let rows = rows_of(Capability::Mcp, "mcp-hub", &s);
        assert_eq!(rows.len(), 4, "2 个上游服务 + 内置 web_search / fetch");
        assert_eq!(rows[0].assignment, default_assignment("docs", "docs"));
        assert_eq!(rows[1].assignment.load_mode, LoadMode::Dynamic);
        assert_eq!(
            rows[1].assignment.label, "Lab",
            "分配记录无名称时沿用条目名称"
        );

        let mut a = rows[0].assignment.clone();
        a.enabled = false;
        let next = upsert(&s, &a);
        assert_eq!(next["servers"], s["servers"], "其余字段原样保留");
        let after = rows_of(Capability::Mcp, "mcp-hub", &next);
        assert!(!after[0].assignment.enabled);
        assert_eq!(after[1].assignment.load_mode, LoadMode::Dynamic);
        let search: Vec<Assignment> = rows_of(Capability::Mcp, "m", &json!({}))
            .into_iter()
            .map(|r| r.assignment)
            .collect();
        assert_eq!(
            search.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
            ["web_search", "fetch"]
        );
        assert!(
            search.iter().all(|a| !a.enabled),
            "搜索工具未分配时默认不可见（07-websearch.md §5）"
        );
        let skills = rows_of(
            Capability::Skills,
            "s",
            &json!({"skills": [{"id": "pdf", "name": "PDF"}]}),
        );
        assert_eq!(skills[0].assignment.label, "PDF");
    }

    #[test]
    fn peer_rows_default_hidden_and_keep_detached_assignments() {
        let s = json!({
            "assignments": [
                {"id": "peer:corp-gpu", "targets": {"mode": "specific", "agents": ["claude"]}},
                {"id": "peer:old-node", "enabled": true}
            ]
        });
        let peers = [
            ("corp-gpu".to_string(), "公司机房".to_string()),
            ("cloud-hk".to_string(), "香港云".to_string()),
        ];
        let rows = rows_with_peers(Capability::Mcp, "mcp-hub", &s, &peers);
        let ids: Vec<&str> = rows.iter().map(|r| r.assignment.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "web_search",
                "fetch",
                "peer:corp-gpu",
                "peer:cloud-hk",
                "peer:old-node"
            ]
        );
        assert_eq!(rows[2].assignment.label, "节点 · 公司机房");
        assert!(rows[2].assignment.enabled, "已分配的节点沿用分配记录");
        assert!(!rows[3].assignment.enabled, "未分配的节点默认不可见");
        assert!(rows[4].assignment.label.contains("已解绑"));
        assert!(
            rows_with_peers(Capability::Skills, "s", &s, &peers).is_empty(),
            "Skills 矩阵不含对等节点"
        );
    }
}
