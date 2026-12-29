use std::collections::BTreeSet;

use crate::{
    ActionSpec, ConfigSchema, DeclNode, FieldKind, FieldSpec, MAX_ACTIONS, MAX_CONFIG_FIELDS,
    MAX_DEPTH, MAX_NODES, MAX_STATUS_ITEMS, PageLayout, StatusView, UiDeclError,
};

pub fn validate_tree(root: &DeclNode) -> Result<(), UiDeclError> {
    let count = root.node_count();
    if count > MAX_NODES {
        return Err(UiDeclError::TooManyNodes {
            actual: count,
            max: MAX_NODES,
        });
    }
    let depth = root.depth();
    if depth > MAX_DEPTH {
        return Err(UiDeclError::DepthExceeded {
            depth,
            max: MAX_DEPTH,
        });
    }
    Ok(())
}

pub fn validate_layout(layout: &PageLayout) -> Result<(), UiDeclError> {
    match layout {
        PageLayout::Unknown => Err(UiDeclError::UnknownLayout {
            layout: "unknown".to_string(),
        }),
        _ => Ok(()),
    }
}

pub fn is_safe_key(key: &str) -> bool {
    let bytes = key.as_bytes();
    (1..=64).contains(&bytes.len())
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

pub fn is_safe_pool_name(pool: &str) -> bool {
    let bytes = pool.as_bytes();
    (1..=64).contains(&bytes.len())
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes.iter().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.')
        })
}

pub fn validate_fields(fields: &[FieldSpec]) -> Result<(), UiDeclError> {
    if fields.len() > MAX_CONFIG_FIELDS {
        return Err(UiDeclError::TooManyFields {
            actual: fields.len(),
            max: MAX_CONFIG_FIELDS,
        });
    }
    let mut seen_keys = BTreeSet::new();
    for field in fields {
        if !is_safe_key(&field.key) {
            return Err(UiDeclError::InvalidIdentifier {
                kind: "字段键",
                value: field.key.clone(),
            });
        }
        if !seen_keys.insert(field.key.as_str()) {
            return Err(UiDeclError::DuplicateKey {
                key: field.key.clone(),
            });
        }
        match &field.kind {
            FieldKind::Integer {
                min: Some(lo),
                max: Some(hi),
            } if lo > hi => {
                return Err(UiDeclError::InvalidBounds {
                    key: field.key.clone(),
                    reason: format!("min ({lo}) 大于 max ({hi})"),
                });
            }
            FieldKind::Number { min, max } => {
                if let Some(lo) = min
                    && !lo.is_finite()
                {
                    return Err(UiDeclError::InvalidBounds {
                        key: field.key.clone(),
                        reason: "min 必须是有限数值".into(),
                    });
                }
                if let Some(hi) = max
                    && !hi.is_finite()
                {
                    return Err(UiDeclError::InvalidBounds {
                        key: field.key.clone(),
                        reason: "max 必须是有限数值".into(),
                    });
                }
                if let (Some(lo), Some(hi)) = (min, max)
                    && lo > hi
                {
                    return Err(UiDeclError::InvalidBounds {
                        key: field.key.clone(),
                        reason: format!("min ({lo}) 大于 max ({hi})"),
                    });
                }
            }
            FieldKind::Select { options } | FieldKind::MultiSelect { options } => {
                if options.is_empty() {
                    return Err(UiDeclError::InvalidBounds {
                        key: field.key.clone(),
                        reason: "选项列表不能为空".into(),
                    });
                }
                let mut seen_opts = BTreeSet::new();
                for opt in options {
                    if opt.value.trim().is_empty() {
                        return Err(UiDeclError::InvalidBounds {
                            key: field.key.clone(),
                            reason: "选项值不能为空".into(),
                        });
                    }
                    if !seen_opts.insert(opt.value.as_str()) {
                        return Err(UiDeclError::InvalidBounds {
                            key: field.key.clone(),
                            reason: format!("选项值 `{}` 重复", opt.value),
                        });
                    }
                }
            }
            FieldKind::Secret { pool } if !is_safe_pool_name(pool) => {
                return Err(UiDeclError::InvalidIdentifier {
                    kind: "KeyPool 名称",
                    value: pool.clone(),
                });
            }
            _ => {}
        }
        if let Some(cond) = &field.visible_when
            && !is_safe_key(&cond.field)
        {
            return Err(UiDeclError::InvalidIdentifier {
                kind: "条件依赖字段键",
                value: cond.field.clone(),
            });
        }
    }
    Ok(())
}

pub fn validate_config_schema(schema: &ConfigSchema) -> Result<(), UiDeclError> {
    if let Some(module) = &schema.module
        && !is_safe_key(module)
    {
        return Err(UiDeclError::InvalidIdentifier {
            kind: "模块名",
            value: module.clone(),
        });
    }
    validate_fields(&schema.fields)?;
    validate_actions(&schema.actions)?;
    Ok(())
}

pub fn validate_actions(actions: &[ActionSpec]) -> Result<(), UiDeclError> {
    if actions.len() > MAX_ACTIONS {
        return Err(UiDeclError::TooManyActions {
            actual: actions.len(),
            max: MAX_ACTIONS,
        });
    }
    let mut seen_ids = BTreeSet::new();
    for action in actions {
        if !is_safe_key(&action.id) {
            return Err(UiDeclError::InvalidIdentifier {
                kind: "动作 ID",
                value: action.id.clone(),
            });
        }
        if !seen_ids.insert(action.id.as_str()) {
            return Err(UiDeclError::DuplicateKey {
                key: action.id.clone(),
            });
        }
        validate_fields(&action.inputs)?;
    }
    Ok(())
}

pub fn validate_status_view(view: &StatusView) -> Result<(), UiDeclError> {
    if view.items.len() > MAX_STATUS_ITEMS {
        return Err(UiDeclError::TooManyStatusItems {
            actual: view.items.len(),
            max: MAX_STATUS_ITEMS,
        });
    }
    Ok(())
}
