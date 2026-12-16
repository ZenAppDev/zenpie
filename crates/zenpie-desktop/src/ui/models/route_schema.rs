//! Dynamic `zenpie-decl 1.1` schema extraction and validation payload builders for `PageId::Routing`.
//!
//! Drives route composer options, field labels/placeholders, cross-zone toggle copy, alias editor
//! labels, and default-route copy from the active `Slot::Router` plugin's cached `PluginUiDescribe`
//! (`edit_route`, `edit_alias`, `set_default_route`), with clean fallback metadata while describe
//! is still loading.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};
use zenpie_api::{RouterCandidateDto, RouterConfigDto, RouterRouteDto};
use zenpie_decl::{ActionSpec, FieldKind, FieldSpec, PluginUiDescribe, SelectOption};

use crate::ui::plugins::decl_action_form::{
    field_display_label, field_placeholder, find_action, find_input, select_options,
};

pub(super) const ACTION_EDIT_ROUTE: &str = "edit_route";
pub(super) const ACTION_EDIT_ALIAS: &str = "edit_alias";
pub(super) const ACTION_SET_DEFAULT_ROUTE: &str = "set_default_route";
pub(super) const ACTION_VALIDATE_ROUTE: &str = "validate_route";
pub(super) const ACTION_VALIDATE_ALIAS: &str = "validate_alias";

/// Resolved `ui-decl 1.1` view of the active `Slot::Router` plugin for `PageId::Routing`.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct RouterUiSchema {
    pub(super) plugin_id: Option<String>,
    pub(super) describe_loaded: bool,
    pub(super) edit_route_inputs: Vec<FieldSpec>,
    pub(super) edit_route_title: String,
    pub(super) edit_alias_title: String,
    pub(super) alias_key_label: String,
    pub(super) alias_key_placeholder: String,
    pub(super) alias_target_label: String,
    pub(super) alias_target_placeholder: String,
    pub(super) default_route_label: String,
    pub(super) default_route_placeholder: String,
}

impl Default for RouterUiSchema {
    fn default() -> Self {
        Self::from_describe(None, None)
    }
}

fn fallback_edit_route_inputs() -> Vec<FieldSpec> {
    vec![
        FieldSpec {
            key: "name".into(),
            label: "路线名称".into(),
            kind: FieldKind::Text,
            required: true,
            default: None,
            placeholder: Some("例如 fast、coding 或 gpt-5".into()),
            description: Some("节点限流或超时时自动按下方顺序切换下一供应商".into()),
            advanced: false,
            visible_when: None,
            group: None,
        },
        FieldSpec {
            key: "strategy".into(),
            label: "分配方式".into(),
            kind: FieldKind::Select {
                options: vec![
                    SelectOption {
                        value: "failover".into(),
                        label: "按顺序故障转移".into(),
                        description: Some("优先第一项，异常自动切下一项".into()),
                    },
                    SelectOption {
                        value: "round_robin".into(),
                        label: "轮询分摊".into(),
                        description: Some("在多个候选之间轮流分配".into()),
                    },
                    SelectOption {
                        value: "random".into(),
                        label: "随机分配".into(),
                        description: Some("从可用候选中随机选取".into()),
                    },
                ],
            },
            required: true,
            default: Some(Value::String("failover".into())),
            placeholder: None,
            description: None,
            advanced: false,
            visible_when: None,
            group: None,
        },
        FieldSpec {
            key: "allow_cross_zone_fallback".into(),
            label: "允许切换到远程服务器".into(),
            kind: FieldKind::Bool,
            required: false,
            default: Some(Value::Bool(false)),
            placeholder: None,
            description: Some("仅在显式开启时允许跨节点切换".into()),
            advanced: false,
            visible_when: None,
            group: None,
        },
    ]
}

fn non_empty_action_label(action: Option<&ActionSpec>, fallback: &str) -> String {
    action
        .map(|a| a.label.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback)
        .to_string()
}

fn field_placeholder_or(field: Option<&FieldSpec>, fallback: &str) -> String {
    field
        .map(field_placeholder)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback)
        .to_string()
}

fn field_label_or(field: Option<&FieldSpec>, fallback: &str) -> String {
    field
        .map(field_display_label)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback)
        .to_string()
}

impl RouterUiSchema {
    /// Extract route/alias/default-route field specs from `describe`, falling back cleanly
    /// when `describe` is `None` (still loading) or omits optional fields.
    pub(super) fn from_describe(
        plugin_id: Option<String>,
        describe: Option<&PluginUiDescribe>,
    ) -> Self {
        let edit_route = describe.and_then(|d| find_action(d, ACTION_EDIT_ROUTE));
        let edit_alias = describe.and_then(|d| find_action(d, ACTION_EDIT_ALIAS));
        let set_default = describe.and_then(|d| find_action(d, ACTION_SET_DEFAULT_ROUTE));

        let edit_route_inputs = edit_route
            .filter(|a| !a.inputs.is_empty())
            .map(|a| a.inputs.clone())
            .unwrap_or_else(fallback_edit_route_inputs);

        let alias_field = edit_alias.and_then(|a| find_input(a, "alias"));
        let target_field = edit_alias.and_then(|a| find_input(a, "target"));
        let default_field = set_default.and_then(|a| find_input(a, "default_route"));

        Self {
            plugin_id,
            describe_loaded: describe.is_some(),
            edit_route_inputs,
            edit_route_title: non_empty_action_label(edit_route, "编辑模型路线"),
            edit_alias_title: non_empty_action_label(edit_alias, "模型简称与别名"),
            alias_key_label: field_label_or(alias_field, "模型别名"),
            alias_key_placeholder: field_placeholder_or(alias_field, "例如 default-chat"),
            alias_target_label: field_label_or(target_field, "目标路线或模型"),
            alias_target_placeholder: field_placeholder_or(target_field, "例如 claude-sonnet-4"),
            default_route_label: field_label_or(default_field, "默认模型路线"),
            default_route_placeholder: field_placeholder_or(
                default_field,
                "未指定模型时使用的默认路线",
            ),
        }
    }

    /// Strategy select options declared by `edit_route`'s `strategy` field.
    pub(super) fn strategy_options(&self) -> &[SelectOption] {
        self.edit_route_inputs
            .iter()
            .find(|f| f.key == "strategy")
            .map(select_options)
            .unwrap_or(&[])
    }

    /// Default strategy value declared by `edit_route`'s `strategy` field.
    pub(super) fn default_strategy(&self) -> String {
        self.edit_route_inputs
            .iter()
            .find(|f| f.key == "strategy")
            .and_then(|f| {
                f.default
                    .as_ref()
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .or_else(|| select_options(f).first().map(|o| o.value.clone()))
            })
            .unwrap_or_else(|| "failover".into())
    }

    /// Human-readable label for a strategy value (resolved dynamically from `edit_route` schema).
    pub(super) fn strategy_label(&self, value: &str) -> String {
        let trimmed = value.trim();
        if let Some(opt) = self
            .strategy_options()
            .iter()
            .find(|o| o.value.eq_ignore_ascii_case(trimmed))
        {
            let lbl = opt.label.trim();
            if !lbl.is_empty() {
                return lbl.to_string();
            }
        }
        if trimmed.is_empty() {
            self.default_strategy()
        } else {
            trimmed.to_string()
        }
    }

    /// Label for the cross-zone fallback switch (used in badges/pills on saved routes).
    pub(super) fn cross_zone_label(&self) -> String {
        self.edit_route_inputs
            .iter()
            .find(|f| f.key == "allow_cross_zone_fallback")
            .map(field_display_label)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("允许切换到远程服务器")
            .to_string()
    }

    /// Optional helper description for a field inside `edit_route`.
    #[cfg(test)]
    pub(super) fn route_field_description(&self, key: &str) -> Option<&str> {
        self.edit_route_inputs
            .iter()
            .find(|f| f.key == key)
            .and_then(crate::ui::plugins::decl_action_form::field_description)
    }
}

/// Build the initial form value map for `edit_route` from an existing route (or defaults for new).
pub(super) fn route_form_initial_values(
    schema: &RouterUiSchema,
    route: Option<&RouterRouteDto>,
) -> Map<String, Value> {
    let mut map = Map::new();
    match route {
        Some(r) => {
            let strat = if r.strategy.trim().is_empty() {
                schema.default_strategy()
            } else {
                r.strategy.clone()
            };
            map.insert("name".into(), Value::String(r.name.clone()));
            map.insert("strategy".into(), Value::String(strat));
            map.insert(
                "allow_cross_zone_fallback".into(),
                Value::Bool(r.allow_cross_zone_fallback),
            );
        }
        None => {
            map.insert("name".into(), Value::String(String::new()));
            map.insert("strategy".into(), Value::String(schema.default_strategy()));
            map.insert("allow_cross_zone_fallback".into(), Value::Bool(false));
        }
    }
    map
}

/// Build `router-core`'s `ui-decl#invoke-action` payload for `validate_route`.
pub(super) fn build_validate_route_call(
    name: &str,
    strategy: &str,
    allow_cross_zone_fallback: bool,
    candidates: &[RouterCandidateDto],
    existing_routes: &[RouterRouteDto],
    editing_original: Option<&str>,
) -> Value {
    let existing_names: Vec<&str> = existing_routes
        .iter()
        .map(|r| r.name.as_str())
        .filter(|n| editing_original != Some(*n))
        .collect();
    json!({
        "action": ACTION_VALIDATE_ROUTE,
        "input": {
            "name": name,
            "strategy": strategy,
            "allow_cross_zone_fallback": allow_cross_zone_fallback,
            "candidates": candidates,
            "existing_names": existing_names,
        }
    })
}

/// Build `router-core`'s `ui-decl#invoke-action` payload for `validate_alias`.
pub(super) fn build_validate_alias_call(
    alias: &str,
    target: &str,
    existing_aliases: &BTreeMap<String, String>,
    editing_original: Option<&str>,
) -> Value {
    let mut filtered = existing_aliases.clone();
    if let Some(orig) = editing_original {
        filtered.remove(orig);
    }
    json!({
        "action": ACTION_VALIDATE_ALIAS,
        "input": {
            "alias": alias,
            "target": target,
            "existing_aliases": filtered,
        }
    })
}

/// Apply normalized fields returned by `validate_route` onto a staged `RouterConfigDto`.
pub(super) fn apply_validated_route_response(
    mut next_cfg: RouterConfigDto,
    editing_original: Option<&str>,
    fallback_name: &str,
    response: &Value,
) -> RouterConfigDto {
    let norm_name = response
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_name)
        .to_string();
    let norm_strategy = response
        .get("strategy")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let norm_cross_zone = response
        .get("allow_cross_zone_fallback")
        .and_then(Value::as_bool);
    let norm_efforts = response
        .get("reasoning_efforts")
        .and_then(Value::as_array)
        .map(|arr| {
            let raw: Vec<String> = arr
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect();
            zenpie_api::normalize_effort_list(&raw)
        })
        .filter(|v| !v.is_empty());

    if let Some(first) = next_cfg.routes.first_mut() {
        first.name = norm_name.clone();
        if let Some(s) = norm_strategy {
            first.strategy = s;
        }
        if let Some(cz) = norm_cross_zone {
            first.allow_cross_zone_fallback = cz;
        }
        // Preserve user-configured `reasoning_efforts` from `next_cfg` when the external
        // `validate_route` plugin response omits or does not echo the field.
        if let Some(efforts) = norm_efforts {
            first.reasoning_efforts = efforts;
        }
    }
    if let Some(orig) = editing_original
        && next_cfg.default_route.as_deref() == Some(orig)
    {
        next_cfg.default_route = Some(norm_name);
    }
    next_cfg
}

/// Apply normalized fields returned by `validate_alias` onto a staged `RouterConfigDto`.
pub(super) fn apply_validated_alias_response(
    mut next_cfg: RouterConfigDto,
    editing_original: Option<&str>,
    fallback_alias: &str,
    fallback_target: &str,
    response: &Value,
) -> RouterConfigDto {
    let norm_alias = response
        .get("alias")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_alias)
        .to_string();
    let norm_target = response
        .get("target")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_target)
        .to_string();
    if let Some(orig) = editing_original {
        next_cfg.aliases.remove(orig);
    }
    if norm_alias != fallback_alias {
        next_cfg.aliases.remove(fallback_alias);
    }
    next_cfg.aliases.insert(norm_alias, norm_target);
    next_cfg
}
