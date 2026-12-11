//! 零 `DesktopModel::clone()` 的工作台单帧轻量渲染切片。

use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::SharedString;

use super::MAX_ROUTING_METER_SEGMENTS;
use super::helpers::{
    AUTO_BACKUP_MODEL_LABEL, CONTEXT_CAP_PRESETS, ModelPickerOption, ModelPickerProviderItem,
    REASONING_EFFORT_PRESETS, ToolCategoryFilter, active_pools_for_agent, agent_pool_health,
    available_model_options, filter_model_options, filter_tool_row_indices, format_context_tokens,
    format_global_default_label, infer_provider_id_for_model, is_search_row,
    model_picker_providers, short_rules_filename, strip_remote_node_prefix,
};
use crate::agent_sync::AgentOwnershipMode;
use crate::demo::AssignmentSyncState;
use crate::matrix::Capability;
use crate::orrery::math::NodeStatus;
use crate::prefs::WorkbenchToolsViewMode;
use crate::ui::components::{
    KeySegmentState, SegmentItem, compact_latency_ms, strip_model_display_noise,
};
use crate::ui::state::DesktopModel;
use crate::ui::state_navigation::GLOBAL_RULES_CAPABILITY_ID;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SidebarDotKind {
    None,
    Live,
    Warn,
    Err,
}

#[derive(Debug, Clone)]
pub(super) struct SidebarAgentRowData {
    pub(super) agent_id: String,
    pub(super) plugin_id: String,
    pub(super) name: String,
    pub(super) is_selected: bool,
    pub(super) is_managed: bool,
    pub(super) model_display: String,
    pub(super) model_full: String,
    pub(super) dot_kind: SidebarDotKind,
    pub(super) status_tooltip: Option<SharedString>,
}

#[derive(Debug, Clone)]
pub(super) struct DetailHeaderData {
    pub(super) agent_id: String,
    pub(super) plugin_id: String,
    pub(super) name: String,
    pub(super) is_managed: bool,
    pub(super) active: bool,
    pub(super) mode: AgentOwnershipMode,
    pub(super) config_path: Option<String>,
    pub(super) has_snapshot: bool,
    pub(super) nav_return_label: Option<String>,
    pub(super) preserved_summary: Option<String>,
}

#[derive(Debug, Clone)]
pub(super) struct PrimaryPoolData {
    pub(super) pool_id: String,
    pub(super) segments: Vec<KeySegmentState>,
    pub(super) avail: usize,
    pub(super) total: usize,
    pub(super) tone: NodeStatus,
    pub(super) tooltip: SharedString,
}

#[derive(Debug, Clone)]
pub(super) struct FallbackPoolData {
    pub(super) display: String,
}

#[derive(Debug, Clone)]
pub(super) struct RoutingStripData {
    pub(super) has_active_model: bool,
    pub(super) active_model_display: String,
    pub(super) active_model_full: String,
    pub(super) model_icon_source: String,
    pub(super) primary_remote_node: Option<String>,
    pub(super) primary_pool: Option<PrimaryPoolData>,
    pub(super) fallback_pool: Option<FallbackPoolData>,
    pub(super) backup_model: Option<String>,
    pub(super) backup_model_display: String,
    pub(super) backup_model_full: String,
    pub(super) backup_icon_source: Option<String>,
    pub(super) backup_remote_node: Option<String>,
    pub(super) has_policy_override: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PickerEntry {
    InheritDefault { label: String },
    AutoBackup { label: String },
    Model(ModelPickerOption),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ModelPickerTarget {
    Primary,
    Backup,
}

#[derive(Debug, Clone)]
pub(super) struct ModelPickerData {
    pub(super) target: ModelPickerTarget,
    pub(super) agent_id: String,
    pub(super) plugin_id: String,
    pub(super) current_override: Option<String>,
    pub(super) active_primary_display: String,
    pub(super) active_backup_display: String,
    pub(super) providers: Vec<ModelPickerProviderItem>,
    pub(super) entries: Rc<Vec<PickerEntry>>,
    pub(super) provider_filter_active: bool,
}

#[derive(Debug, Clone)]
pub(super) struct PolicyPanelData {
    pub(super) agent_id: String,
    pub(super) plugin_id: String,
    pub(super) sync_models: bool,
    pub(super) sync_mcp: bool,
    pub(super) sync_skills: bool,
    pub(super) sync_rules: bool,
    pub(super) skills_unsupported_reason: Option<String>,
    pub(super) cap_items: Vec<SegmentItem>,
    pub(super) active_cap_id: SharedString,
    pub(super) effort_items: Vec<SegmentItem>,
    pub(super) active_effort_id: SharedString,
    pub(super) global_rules_exists: bool,
    pub(super) global_rules_bytes: usize,
}

/// 工作台能力列表项：统一承载矩阵能力行与一等能力「全局指令（`AGENTS.md`）」。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WorkbenchCapabilityItem {
    Matrix(usize),
    GlobalRules,
}

pub(super) struct SelectedAgentSnapshot {
    pub(super) header: DetailHeaderData,
    pub(super) routing: RoutingStripData,
    pub(super) model_picker: Option<ModelPickerData>,
    pub(super) policy_panel: Option<PolicyPanelData>,
    pub(super) assigned_count: usize,
    pub(super) eligible_count: usize,
    pub(super) ordered_items: Rc<Vec<WorkbenchCapabilityItem>>,
}

pub(super) struct WorkbenchRenderSnapshot {
    pub(super) is_demo: bool,
    pub(super) agents_probed: bool,
    pub(super) total_key_count: usize,
    pub(super) has_custom_agent_order: bool,
    pub(super) tools_view_mode: WorkbenchToolsViewMode,
    pub(super) sidebar_rows: Vec<SidebarAgentRowData>,
    pub(super) selected: Option<SelectedAgentSnapshot>,
}

#[derive(Clone)]
pub(super) struct PickerExitSnapshot {
    pub(super) data: ModelPickerData,
    pub(super) provider_filter: Option<String>,
    pub(super) highlighted_ix: usize,
    pub(super) flipped_above: bool,
}

#[derive(Clone)]
pub(super) struct PolicyExitSnapshot {
    pub(super) data: PolicyPanelData,
    pub(super) flipped_above: bool,
}

pub(super) type FrozenSortCtx = (String, ToolCategoryFilter, String, usize);

/// 单次借用 `DesktopModel` 提取工作台全部渲染切片的输入参数包。
pub(super) struct SnapshotBuildParams<'a> {
    pub(super) model: &'a DesktopModel,
    pub(super) tool_category: ToolCategoryFilter,
    pub(super) filter_query: &'a str,
    pub(super) model_picker_open: bool,
    pub(super) model_picker_target: ModelPickerTarget,
    pub(super) model_picker_provider: Option<&'a str>,
    pub(super) model_picker_query: &'a str,
    pub(super) policy_panel_open: bool,
    pub(super) frozen_sort_keys: &'a mut Vec<String>,
    pub(super) frozen_sort_ctx: &'a mut Option<FrozenSortCtx>,
}

pub(super) fn build_picker_entries(
    default_route: Option<&str>,
    filtered_models: Vec<ModelPickerOption>,
    provider_filter: Option<&str>,
    query: &str,
) -> Vec<PickerEntry> {
    let mut entries = Vec::with_capacity(filtered_models.len() + 1);
    let needle = query.trim().to_ascii_lowercase();
    let show_inherit = provider_filter.is_none()
        && (needle.is_empty()
            || "全局默认".contains(&needle)
            || "跟随全局".contains(&needle)
            || "default".contains(&needle)
            || default_route.is_some_and(|r| r.to_ascii_lowercase().contains(&needle)));
    if show_inherit {
        entries.push(PickerEntry::InheritDefault {
            label: format_global_default_label(default_route),
        });
    }
    for opt in filtered_models {
        entries.push(PickerEntry::Model(opt));
    }
    entries
}

pub(super) fn build_backup_picker_entries(
    active_primary: Option<&str>,
    filtered_models: Vec<ModelPickerOption>,
    provider_filter: Option<&str>,
    query: &str,
) -> Vec<PickerEntry> {
    let mut entries = Vec::with_capacity(filtered_models.len() + 1);
    let needle = query.trim().to_ascii_lowercase();
    let show_auto = provider_filter.is_none()
        && (needle.is_empty()
            || "自动".contains(&needle)
            || "同名".contains(&needle)
            || "跨供应商".contains(&needle)
            || "auto".contains(&needle));
    if show_auto {
        entries.push(PickerEntry::AutoBackup {
            label: AUTO_BACKUP_MODEL_LABEL.to_string(),
        });
    }
    for opt in filtered_models {
        if active_primary.is_some_and(|p| p == opt.slug) {
            continue;
        }
        entries.push(PickerEntry::Model(opt));
    }
    entries
}

impl WorkbenchRenderSnapshot {
    pub(super) fn from_model(params: SnapshotBuildParams<'_>) -> Self {
        let SnapshotBuildParams {
            model,
            tool_category,
            filter_query,
            model_picker_open,
            model_picker_target,
            model_picker_provider,
            model_picker_query,
            policy_panel_open,
            frozen_sort_keys,
            frozen_sort_ctx,
        } = params;

        let is_demo = model.is_demo();
        let agents_probed = model.is_agents_probed();
        let total_key_count = model.total_configured_key_count();
        let has_custom_agent_order = model.has_custom_agent_order();
        let tools_view_mode = model.workbench_tools_view();
        let selected_id = model.selected_agent_id.as_deref();
        let default_route = model.router_config().default_route.as_deref();
        let nav_return_label = model.nav_return_label().map(str::to_string);

        let sidebar_rows: Vec<SidebarAgentRowData> = model
            .agents()
            .iter()
            .map(|agent| {
                let is_selected = selected_id == Some(agent.agent_id.as_str());
                let is_managed = agent.is_managed();
                let pending_count = model.agent_pending_count(&agent.agent_id);
                let has_pending = is_managed && (pending_count > 0 || agent.pending_sync);
                let pool_health = if is_managed {
                    agent_pool_health(model, agent)
                } else {
                    NodeStatus::Neutral
                };
                let tps = if is_managed {
                    model.agent_tps(&agent.agent_id)
                } else {
                    0.0
                };
                let is_live = is_managed && tps > 0.0;
                let primary_pool_id = if is_managed {
                    active_pools_for_agent(model, agent)
                        .first()
                        .map(|p| p.pool.as_str())
                } else {
                    None
                };

                let (model_display, model_full) = if is_managed {
                    match agent.policy.default_model.as_deref().or(default_route) {
                        Some(raw) => (
                            strip_model_display_noise(raw, primary_pool_id),
                            raw.to_string(),
                        ),
                        None => ("—".to_string(), "—".to_string()),
                    }
                } else {
                    ("—".to_string(), "—".to_string())
                };

                let (dot_kind, status_tooltip) = if !is_managed {
                    let tip = if !agent.active {
                        SharedString::from("插件未启用")
                    } else {
                        SharedString::from("不接管模式")
                    };
                    (SidebarDotKind::None, Some(tip))
                } else if pool_health == NodeStatus::Err {
                    (
                        SidebarDotKind::Err,
                        Some(SharedString::from("关联密钥池异常")),
                    )
                } else if has_pending {
                    let tip = if pending_count > 0 {
                        SharedString::from(format!("有 {pending_count} 项待写入变更"))
                    } else {
                        SharedString::from("存在待写入配置变更")
                    };
                    (SidebarDotKind::Warn, Some(tip))
                } else if pool_health == NodeStatus::Warn {
                    (
                        SidebarDotKind::Warn,
                        Some(SharedString::from("关联密钥池限流（429）或配额偏低")),
                    )
                } else if is_live {
                    let ttft_suffix = model
                        .agent_ttft_ms(&agent.agent_id)
                        .map(|ms| format!(" · TTFT {}", compact_latency_ms(ms)))
                        .unwrap_or_default();
                    (
                        SidebarDotKind::Live,
                        Some(SharedString::from(format!(
                            "运行中 {:.0}tok/s{ttft_suffix}",
                            tps
                        ))),
                    )
                } else {
                    (SidebarDotKind::None, None)
                };

                SidebarAgentRowData {
                    agent_id: agent.agent_id.clone(),
                    plugin_id: agent.plugin_id.clone(),
                    name: agent.name.clone(),
                    is_selected,
                    is_managed,
                    model_display,
                    model_full,
                    dot_kind,
                    status_tooltip,
                }
            })
            .collect();

        let selected = model.selected_agent().map(|agent| {
            let mut preserved_items = agent.private_state.private_mcp_names.clone();
            if let Some(rules_path) = agent.rules_support.global_path.as_deref() {
                preserved_items.push(short_rules_filename(rules_path).to_string());
            }
            let preserved_summary =
                (!preserved_items.is_empty()).then(|| preserved_items.join("、"));

            let header = DetailHeaderData {
                agent_id: agent.agent_id.clone(),
                plugin_id: agent.plugin_id.clone(),
                name: agent.name.clone(),
                is_managed: agent.is_managed(),
                active: agent.active,
                mode: agent.policy.mode,
                config_path: agent.config_path.clone(),
                has_snapshot: agent.last_snapshot.is_some(),
                nav_return_label: nav_return_label.clone(),
                preserved_summary,
            };

            let active_model = agent.policy.default_model.as_deref().or(default_route);
            let primary_remote_node =
                active_model.and_then(|slug| model.remote_node_for_model(slug));
            let pools = active_pools_for_agent(model, agent);
            let primary_pool_ref = pools.first().copied();
            let fallback_pools = if pools.len() > 1 { &pools[1..] } else { &[] };

            let model_icon_source = primary_pool_ref
                .map(|p| p.pool.as_str())
                .or(active_model)
                .unwrap_or("provider")
                .to_string();
            let (active_model_display, active_model_full) = match active_model {
                Some(raw) => {
                    let display = if primary_remote_node.is_some() {
                        strip_remote_node_prefix(raw, primary_remote_node.as_deref())
                    } else {
                        strip_model_display_noise(raw, primary_pool_ref.map(|p| p.pool.as_str()))
                    };
                    (display, raw.to_string())
                }
                None => ("未指定路由".to_string(), "未指定路由".to_string()),
            };

            let backup_model = agent
                .policy
                .backup_model
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let backup_remote_node = backup_model
                .as_deref()
                .and_then(|slug| model.remote_node_for_model(slug));
            let backup_icon_source = backup_model.as_deref().map(|slug| {
                if backup_remote_node.is_some() {
                    slug.to_string()
                } else {
                    infer_provider_id_for_model(model, slug)
                }
            });
            let (backup_model_display, backup_model_full) = match backup_model.as_deref() {
                Some(raw) => {
                    let display = if backup_remote_node.is_some() {
                        strip_remote_node_prefix(raw, backup_remote_node.as_deref())
                    } else {
                        strip_model_display_noise(raw, backup_icon_source.as_deref())
                    };
                    (display, raw.to_string())
                }
                None => (
                    AUTO_BACKUP_MODEL_LABEL.to_string(),
                    AUTO_BACKUP_MODEL_LABEL.to_string(),
                ),
            };

            let primary_pool = primary_pool_ref.map(|pool| {
                let pool_label = model.pool_label(&pool.pool);
                let segments: Vec<KeySegmentState> = model
                    .pool_meter_segments(pool)
                    .into_iter()
                    .take(MAX_ROUTING_METER_SEGMENTS)
                    .collect();
                let (avail, total) = model.pool_available_key_counts(pool);
                let tone = model.pool_status_tone(pool);
                let status_note = match tone {
                    NodeStatus::Err => "（异常）",
                    NodeStatus::Warn => "（限流或配额偏低）",
                    NodeStatus::Neutral | NodeStatus::Live => "",
                };
                PrimaryPoolData {
                    pool_id: pool.pool.clone(),
                    segments,
                    avail,
                    total,
                    tone,
                    tooltip: SharedString::from(format!(
                        "{pool_label} 密钥池 {avail}/{total}{status_note}，点击前往模型页"
                    )),
                }
            });

            let fallback_pool = fallback_pools.first().copied().map(|fb| {
                let fb_label = model.pool_label(&fb.pool);
                let extra_count = fallback_pools.len().saturating_sub(1);
                let display = if extra_count > 0 {
                    format!("{fb_label} +{extra_count}")
                } else {
                    fb_label
                };
                FallbackPoolData { display }
            });

            let model_policy = model.model_policy();
            let skills_eligibility =
                model
                    .eligibility()
                    .check(&agent.agent_id, Capability::Skills, "default");
            let skills_unsupported_reason = skills_eligibility.reason().map(str::to_string);
            let has_sync_dim_override = !agent.policy.sync_models
                || !agent.policy.sync_mcp
                || !agent.policy.sync_rules
                || (skills_eligibility.is_eligible() && !agent.policy.sync_skills);
            let has_policy_override = has_sync_dim_override
                || model_policy
                    .per_agent_max_context_tokens
                    .contains_key(&agent.agent_id)
                || model_policy
                    .per_agent_reasoning_effort
                    .contains_key(&agent.agent_id);

            let routing = RoutingStripData {
                has_active_model: active_model.is_some(),
                active_model_display,
                active_model_full,
                model_icon_source,
                primary_remote_node,
                primary_pool,
                fallback_pool,
                backup_model,
                backup_model_display,
                backup_model_full,
                backup_icon_source,
                backup_remote_node,
                has_policy_override,
            };

            let model_picker = if model_picker_open {
                let all_options = available_model_options(model);
                let providers = model_picker_providers(model, &all_options);
                let effective_provider =
                    model_picker_provider.filter(|pid| providers.iter().any(|p| p.id == *pid));
                let filtered_models =
                    filter_model_options(&all_options, effective_provider, model_picker_query);
                let (entries, current_override) = match model_picker_target {
                    ModelPickerTarget::Primary => (
                        build_picker_entries(
                            default_route,
                            filtered_models,
                            effective_provider,
                            model_picker_query,
                        ),
                        agent.policy.default_model.clone(),
                    ),
                    ModelPickerTarget::Backup => (
                        build_backup_picker_entries(
                            active_model,
                            filtered_models,
                            effective_provider,
                            model_picker_query,
                        ),
                        agent.policy.backup_model.clone(),
                    ),
                };
                Some(ModelPickerData {
                    target: model_picker_target,
                    agent_id: agent.agent_id.clone(),
                    plugin_id: agent.plugin_id.clone(),
                    current_override,
                    active_primary_display: routing.active_model_display.clone(),
                    active_backup_display: if routing.backup_model.is_some() {
                        routing.backup_model_display.clone()
                    } else {
                        "自动".to_string()
                    },
                    providers,
                    entries: Rc::new(entries),
                    provider_filter_active: effective_provider.is_some(),
                })
            } else {
                None
            };

            let policy_panel = if policy_panel_open {
                let current_cap = model_policy
                    .per_agent_max_context_tokens
                    .get(&agent.agent_id)
                    .copied();
                let active_cap_id: SharedString = match current_cap {
                    None => SharedString::from("inherit"),
                    Some(v) => SharedString::from(v.to_string()),
                };
                let global_cap_str = model_policy
                    .global_max_context_tokens
                    .map(format_context_tokens);
                let mut cap_items: Vec<SegmentItem> = CONTEXT_CAP_PRESETS
                    .iter()
                    .map(|(id, label, _)| {
                        let text = if *id == "inherit" {
                            format_global_default_label(global_cap_str.as_deref())
                        } else {
                            (*label).to_string()
                        };
                        SegmentItem::new(*id, text)
                    })
                    .collect();
                if let Some(custom_val) = current_cap
                    && !CONTEXT_CAP_PRESETS
                        .iter()
                        .any(|(_, _, v)| *v == Some(custom_val))
                {
                    cap_items.push(SegmentItem::new(
                        custom_val.to_string(),
                        format_context_tokens(custom_val),
                    ));
                }

                let current_effort = model_policy
                    .reasoning_effort_for_agent(Some(&agent.agent_id))
                    .map(str::to_string);
                let active_effort_id: SharedString = current_effort.as_deref().map_or_else(
                    || SharedString::from("default"),
                    |s| SharedString::from(s.to_string()),
                );
                let mut effort_items: Vec<SegmentItem> = REASONING_EFFORT_PRESETS
                    .iter()
                    .map(|(id, label, _)| SegmentItem::new(*id, *label))
                    .collect();
                if let Some(custom_effort) = current_effort.as_deref()
                    && !REASONING_EFFORT_PRESETS
                        .iter()
                        .any(|(id, _, _)| *id == custom_effort)
                {
                    effort_items.push(SegmentItem::new(
                        custom_effort.to_string(),
                        custom_effort.to_string(),
                    ));
                }

                let rules_snapshot = model.global_rules();
                Some(PolicyPanelData {
                    agent_id: agent.agent_id.clone(),
                    plugin_id: agent.plugin_id.clone(),
                    sync_models: agent.policy.sync_models,
                    sync_mcp: agent.policy.sync_mcp,
                    sync_skills: agent.policy.sync_skills,
                    sync_rules: agent.policy.sync_rules,
                    skills_unsupported_reason,
                    cap_items,
                    active_cap_id,
                    effort_items,
                    active_effort_id,
                    global_rules_exists: rules_snapshot.exists,
                    global_rules_bytes: rules_snapshot.bytes,
                })
            } else {
                None
            };

            let all_rows = model.matrix_rows();
            let filtered_indices = filter_tool_row_indices(all_rows, tool_category, filter_query);
            let mut matched_items: Vec<WorkbenchCapabilityItem> = filtered_indices
                .into_iter()
                .map(WorkbenchCapabilityItem::Matrix)
                .collect();
            if tool_category.matches_global_rules(filter_query) {
                matched_items.push(WorkbenchCapabilityItem::GlobalRules);
            }

            // 稳定冻结排序：已启用优先 → 分类顺序 → 名称，仅在切换 Agent/分类/搜索/集合规模变化时重排，
            // 原地点击勾选框绝不跳行（避免光标下条目突然移走）。
            let sort_ctx = (
                agent.agent_id.clone(),
                tool_category,
                filter_query.trim().to_ascii_lowercase(),
                matched_items.len(),
            );
            let item_key = |item: WorkbenchCapabilityItem| -> String {
                match item {
                    WorkbenchCapabilityItem::Matrix(ix) => all_rows.get(ix).map_or_else(
                        || format!("matrix:{ix}"),
                        |r| format!("{}:{}", r.capability.slot(), r.assignment.id),
                    ),
                    WorkbenchCapabilityItem::GlobalRules => {
                        format!("rules:{GLOBAL_RULES_CAPABILITY_ID}")
                    }
                }
            };
            if frozen_sort_ctx.as_ref() != Some(&sort_ctx) {
                matched_items.sort_by(|&a, &b| {
                    let sort_tuple = |item: WorkbenchCapabilityItem| -> (u8, u8, String, String) {
                        match item {
                            WorkbenchCapabilityItem::Matrix(ix) => {
                                let Some(row) = all_rows.get(ix) else {
                                    return (2, 9, String::new(), String::new());
                                };
                                let (st, _) = model.assignment_state(&agent.agent_id, row);
                                let enabled_rank = match st {
                                    AssignmentSyncState::Synced
                                    | AssignmentSyncState::PendingWrite => 0,
                                    AssignmentSyncState::Unassigned
                                    | AssignmentSyncState::PendingRemove => 1,
                                    AssignmentSyncState::Unsupported => 2,
                                };
                                let cat_rank = if row.capability == Capability::Mcp {
                                    if is_search_row(row) { 1 } else { 0 }
                                } else {
                                    2
                                };
                                let label = if row.assignment.label.trim().is_empty() {
                                    row.assignment.id.to_ascii_lowercase()
                                } else {
                                    row.assignment.label.to_ascii_lowercase()
                                };
                                (enabled_rank, cat_rank, label, item_key(item))
                            }
                            WorkbenchCapabilityItem::GlobalRules => {
                                let enabled_rank = if agent.policy.sync_rules { 0 } else { 1 };
                                (
                                    enabled_rank,
                                    3,
                                    "全局指令（agents.md）".to_string(),
                                    item_key(item),
                                )
                            }
                        }
                    };
                    sort_tuple(a).cmp(&sort_tuple(b))
                });
                *frozen_sort_keys = matched_items.iter().copied().map(&item_key).collect();
                *frozen_sort_ctx = Some(sort_ctx);
            } else {
                let rank_map: HashMap<&str, usize> = frozen_sort_keys
                    .iter()
                    .enumerate()
                    .map(|(ix, k)| (k.as_str(), ix))
                    .collect();
                matched_items.sort_by_key(|&item| {
                    let key = item_key(item);
                    (
                        rank_map.get(key.as_str()).copied().unwrap_or(usize::MAX),
                        key,
                    )
                });
            }

            let mut assigned_count = usize::from(agent.policy.sync_rules);
            let mut eligible_count = 1usize; // 全局指令（AGENTS.md）对所有受管 Agent 可用
            for row in all_rows {
                let (sync_state, _) = model.assignment_state(&agent.agent_id, row);
                if sync_state != AssignmentSyncState::Unsupported {
                    eligible_count += 1;
                    if matches!(
                        sync_state,
                        AssignmentSyncState::Synced | AssignmentSyncState::PendingWrite
                    ) {
                        assigned_count += 1;
                    }
                }
            }

            SelectedAgentSnapshot {
                header,
                routing,
                model_picker,
                policy_panel,
                assigned_count,
                eligible_count,
                ordered_items: Rc::new(matched_items),
            }
        });

        Self {
            is_demo,
            agents_probed,
            total_key_count,
            has_custom_agent_order,
            tools_view_mode,
            sidebar_rows,
            selected,
        }
    }
}
