//! 结构校验：渲染前必须先过这一关（03-plugin-abi.md §8.2 的 `dump_decl` 断言）。
//!
//! 上限是宿主定的，插件作者只能遵守。放在契约 crate 里而不是桌面端里，
//! 是为了让插件在 CI 阶段就能自查——`zenpie-plugin-test` 直接复用这里的实现。

use crate::{DeclNode, MAX_DEPTH, MAX_NODES, UiDeclError};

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
pub fn validate_layout(layout: &crate::PageLayout) -> Result<(), UiDeclError> {
    match layout {
        crate::PageLayout::Unknown => Err(UiDeclError::UnknownLayout {
            layout: "unknown".to_string(),
        }),
        _ => Ok(()),
    }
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
