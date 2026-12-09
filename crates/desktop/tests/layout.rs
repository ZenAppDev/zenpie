//! E2E-DESKTOP-001（无头轨道）：主骨架与 4 套模板的布局约束，不开窗口、不需要 GPU。
//!
//! 对照 `docs/architecture/02-layout.md` §1–§5。窗口截图冒烟见 CI `desktop-smoke` 与
//! `docs/guides/desktop-screenshots.md`。

use desktop::pages::{DeclRender, PageContent, decl_render, demo_capabilities, demo_page};
use desktop::shell::{CapabilityPlugin, NavModel, NavSection, PageId, template_for};
use desktop::tokens::{DARK, LIGHT, contrast_ratio, grid_columns, sidebar_collapsed, size};
use zenpie_decl::{DeclNode, PageLayout, validate_layout, validate_tree};

fn all_pages() -> Vec<PageId> {
    let nav = NavModel::build(&demo_capabilities());
    nav.items.into_iter().map(|i| i.page).collect()
}

/// §2.3：三段式导航——核心 3 项、能力中心只挂激活的独占插件、系统 3 项，固定顺序。
#[test]
fn e2e_desktop_001_three_section_navigation() {
    let nav = NavModel::build(&demo_capabilities());
    let labels = |s| nav.section(s).map(|i| i.label.as_str()).collect::<Vec<_>>();
    assert_eq!(
        labels(NavSection::Core),
        ["总览", "模型与路由", "Agent 接入"]
    );
    assert_eq!(labels(NavSection::Capability), ["MCP", "Skills"]);
    assert_eq!(
        labels(NavSection::System),
        ["插件中心", "用量与日志", "设置"]
    );

    // 独占插件停用即隐藏：能力中心不出现空壳菜单（§6 第 2 行）
    let empty = NavModel::build(&[]);
    assert_eq!(empty.section(NavSection::Capability).count(), 0);
    assert_eq!(empty.items.len(), 6);

    // 社区新增独占能力插件自动出现，不需要改桌面端代码
    let mut caps = demo_capabilities();
    caps.push(CapabilityPlugin {
        plugin_id: "translate-hub".into(),
        slot: "translate".into(),
        label: "Translate".into(),
        layout: PageLayout::FormSettings,
    });
    let nav = NavModel::build(&caps);
    assert_eq!(nav.section(NavSection::Capability).count(), 3);
    assert_eq!(
        template_for(&PageId::Capability("translate-hub".into()), &caps),
        PageLayout::FormSettings
    );
}

/// §3：每个页面都落在 4 套标准模板之一，且原型内容与模板映射一致。
#[test]
fn e2e_desktop_001_every_page_uses_a_standard_template() {
    let caps = demo_capabilities();
    let mut used = std::collections::BTreeSet::new();
    for page in all_pages() {
        let layout = template_for(&page, &caps);
        validate_layout(&layout).unwrap_or_else(|e| panic!("{page:?}: {e}"));
        let content = demo_page(&page, false);
        assert_eq!(content.layout(), layout, "{page:?}");
        used.insert(format!("{layout:?}"));
    }
    assert_eq!(used.len(), 4, "原型必须覆盖全部 4 套模板：{used:?}");
    assert_eq!(
        demo_page(&PageId::Capability("nope".into()), false),
        PageContent::Unsupported
    );
}

/// §5：插件声明的节点树受 `dump_decl` 阈值约束；未知节点逐节点降级，不影响已知节点。
#[test]
fn e2e_desktop_001_decl_nodes_degrade_per_node() {
    for page in all_pages() {
        if let PageContent::MasterDetail(md) = demo_page(&page, false) {
            let root = DeclNode::Section {
                title: "plugin".into(),
                children: md.detail.decl.clone(),
            };
            validate_tree(&root).unwrap_or_else(|e| panic!("{page:?}: {e}"));
        }
    }
    let md = match demo_page(&PageId::Capability("mcp-hub".into()), false) {
        PageContent::MasterDetail(md) => md,
        other => panic!("{other:?}"),
    };
    let kinds: Vec<DeclRender> = md.detail.decl.iter().map(decl_render).collect();
    assert!(matches!(kinds[0], DeclRender::KeyValue(..)));
    assert_eq!(kinds.last(), Some(&DeclRender::Unsupported));

    // 新版插件的 JSON 里出现旧版不认识的节点类型：反序列化为 Unknown，整棵树仍可用
    let json = r#"[{"type":"key_value","label":"a","value":"b"},{"type":"hologram","depth":3}]"#;
    let nodes: Vec<DeclNode> = serde_json::from_str(json).expect("合法 JSON");
    assert_eq!(decl_render(&nodes[1]), DeclRender::Unsupported);
    assert!(matches!(decl_render(&nodes[0]), DeclRender::KeyValue(..)));
}

/// §2.1 / §3：窗口尺度规则。
#[test]
fn e2e_desktop_001_window_breakpoints() {
    assert!(sidebar_collapsed(size::MIN_WINDOW.0));
    assert!(sidebar_collapsed(1079.0));
    assert!(!sidebar_collapsed(1080.0));
    assert!(!sidebar_collapsed(size::DEFAULT_WINDOW.0));
    assert!(
        size::DEFAULT_WINDOW.0 >= 1280.0 && size::DEFAULT_WINDOW.1 >= 840.0,
        "默认窗口应跨过三列网格断点并提供充裕工作区"
    );
    assert_eq!(grid_columns(960.0), 2);
    assert_eq!(grid_columns(1279.0), 2);
    assert_eq!(grid_columns(1280.0), 3);
    assert_eq!(grid_columns(size::DEFAULT_WINDOW.0), 3);
    assert_eq!(size::DRAWER_W, 520.0);
    assert_eq!(size::MASTER_LIST_W, 280.0);
    assert_eq!(size::FORM_MAX_W, 720.0);
}

/// §1.1：两套主题的正文对比度 > 12:1，辅助文字与强调文字满足 WCAG AA >= 4.5:1。
#[test]
fn e2e_desktop_001_theme_contrast() {
    for (name, p) in [("light", LIGHT), ("dark", DARK)] {
        assert!(
            contrast_ratio(p.text_primary, p.canvas) > 12.0,
            "{name} 主文字"
        );
        assert!(
            contrast_ratio(p.text_primary, p.elevated) > 12.0,
            "{name} 卡片主文字"
        );
        assert!(
            contrast_ratio(p.text_secondary, p.canvas) >= 4.5,
            "{name} 辅助文字"
        );
        assert!(
            contrast_ratio(p.text_secondary, p.sidebar) >= 4.5,
            "{name} 侧栏辅助文字"
        );
        assert!(
            contrast_ratio(p.text_secondary, p.elevated) >= 4.5,
            "{name} 卡片辅助文字"
        );
        assert!(
            contrast_ratio(p.accent_text(), p.elevated) >= 4.5,
            "{name} 强调文字在卡片上需满足 WCAG AA"
        );
        assert!(
            contrast_ratio(0xFFFFFF, p.accent) >= 3.5,
            "{name} 主按钮白字对比度需清晰可读"
        );
    }
}

/// 命令行与截图脚本使用的页面键稳定。
#[test]
fn e2e_desktop_001_page_keys_are_stable() {
    let keys: Vec<String> = all_pages().iter().map(PageId::as_key).collect();
    assert_eq!(
        keys,
        [
            "overview",
            "models",
            "agents",
            "capability:mcp-hub",
            "capability:skills-hub",
            "plugins",
            "usage",
            "settings"
        ]
    );
}
