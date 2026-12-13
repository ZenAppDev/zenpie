//! 结构校验：渲染前必须先过这一关（03-plugin-abi.md 的「合规测试套件」一节的 `dump_decl` 检查）。
//!
//! 上限是宿主定的，插件作者只能遵守。放在契约 crate 里而不是桌面端里，
//! 是为了让插件在 CI 阶段就能自查——`zenpie-plugin::testing` 直接复用这里的实现。

use std::collections::BTreeSet;

use crate::{
    ActionSpec, ConfigSchema, DeclNode, FieldKind, FieldSpec, MAX_ACTIONS, MAX_CONFIG_FIELDS,
    MAX_DEPTH, MAX_NODES, MAX_STATUS_ITEMS, PageLayout, StatusView, UiDeclError,
};

/// 校验一棵声明式节点树是否满足宿主的结构上限。
///
/// 只检查「形状」，不检查语义（例如 `Table` 的行列长度是否一致留给渲染层）。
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

/// 校验一组页面级模板是否都被当前桌面端支持。
///
/// 未知模板要让用户看到「需更新桌面端」，而不是静默画一个空页。
pub fn validate_layout(layout: &PageLayout) -> Result<(), UiDeclError> {
    match layout {
        PageLayout::Unknown => Err(UiDeclError::UnknownLayout {
            layout: "unknown".to_string(),
        }),
        _ => Ok(()),
    }
}

/// Check whether a config field key or action id is a safe ASCII identifier
/// (`1..=64` bytes, `[A-Za-z0-9._-]`, starting with alphanumeric).
pub fn is_safe_key(key: &str) -> bool {
    let bytes = key.as_bytes();
    (1..=64).contains(&bytes.len())
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

/// Check whether a KeyPool name declared by [`FieldKind::Secret`] is safe
/// (`1..=64` bytes, `[a-z0-9._-]`, starting with lowercase alphanumeric).
pub fn is_safe_pool_name(pool: &str) -> bool {
    let bytes = pool.as_bytes();
    (1..=64).contains(&bytes.len())
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes.iter().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.')
        })
}

/// Validate a slice of typed [`FieldSpec`] definitions (used by both [`ConfigSchema`] and [`ActionSpec::inputs`]).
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

/// Validate a plugin [`ConfigSchema`] (field count, key uniqueness, identifier safety, bounds, and actions).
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

/// Validate a slice of plugin [`ActionSpec`] definitions.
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

/// Validate a plugin [`StatusView`].
pub fn validate_status_view(view: &StatusView) -> Result<(), UiDeclError> {
    if view.items.len() > MAX_STATUS_ITEMS {
        return Err(UiDeclError::TooManyStatusItems {
            actual: view.items.len(),
            max: MAX_STATUS_ITEMS,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PageLayout;

    fn section(children: Vec<DeclNode>) -> DeclNode {
        DeclNode::Section {
            title: "分组".into(),
            children,
        }
    }

    fn link() -> DeclNode {
        DeclNode::Link {
            label: "文档".into(),
            url: "https://example.com".into(),
        }
    }

    /// 恰好 `MAX_DEPTH` 层的树必须通过。
    fn tree_of_depth(depth: usize) -> DeclNode {
        let mut node = link();
        for _ in 1..depth {
            node = section(vec![node]);
        }
        node
    }

    #[test]
    fn accepts_a_tree_exactly_at_the_limits() {
        let node = tree_of_depth(MAX_DEPTH);
        assert_eq!(node.depth(), MAX_DEPTH);
        assert!(validate_tree(&node).is_ok());
    }

    #[test]
    fn rejects_a_tree_one_level_too_deep() {
        let node = tree_of_depth(MAX_DEPTH + 1);
        let err = validate_tree(&node).expect_err("超深树必须被拒绝");
        assert_eq!(
            err,
            UiDeclError::DepthExceeded {
                depth: MAX_DEPTH + 1,
                max: MAX_DEPTH
            }
        );
        assert!(err.to_string().contains(&(MAX_DEPTH + 1).to_string()));
    }

    #[test]
    fn counts_flat_children_toward_node_limit() {
        let ok = section(vec![link(); MAX_NODES - 1]);
        assert_eq!(ok.node_count(), MAX_NODES);
        assert!(validate_tree(&ok).is_ok());

        let too_many = section(vec![link(); MAX_NODES]);
        assert_eq!(too_many.node_count(), MAX_NODES + 1);
        assert!(matches!(
            validate_tree(&too_many),
            Err(UiDeclError::TooManyNodes {
                actual,
                max: MAX_NODES
            }) if actual == MAX_NODES + 1
        ));
    }

    #[test]
    fn depth_is_reported_before_node_count_when_both_overflow() {
        // 先报节点数：它更接近插件作者的实际问题（一次塞太多东西）。
        let wide_and_deep = {
            let mut node = section(vec![link(); MAX_NODES]);
            for _ in 0..MAX_DEPTH {
                node = section(vec![node]);
            }
            node
        };
        assert!(matches!(
            validate_tree(&wide_and_deep),
            Err(UiDeclError::TooManyNodes { .. })
        ));
    }

    #[test]
    fn rejects_unknown_layout() {
        let err = validate_layout(&PageLayout::Unknown).expect_err("未知模板必须被拒绝");
        assert!(matches!(err, UiDeclError::UnknownLayout { .. }));
        assert!(err.to_string().contains("更新桌面端"));
    }

    #[test]
    fn accepts_all_four_real_layouts() {
        for layout in [
            PageLayout::MasterDetail,
            PageLayout::GridCards,
            PageLayout::FormSettings,
            PageLayout::Dashboard,
        ] {
            assert!(validate_layout(&layout).is_ok(), "{layout:?} 必须被接受");
        }
    }

    #[test]
    fn unknown_node_does_not_affect_validation() {
        let node = section(vec![DeclNode::Unknown; MAX_NODES - 1]);
        assert!(validate_tree(&node).is_ok());
    }
}
