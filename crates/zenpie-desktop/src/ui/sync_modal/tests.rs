use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, Bounds, Context, ElementId, Entity, IntoElement, ParentElement as _, Render,
    SharedString, Styled, TestAppContext, Window, WindowBounds, WindowOptions, div, px, size,
};

use super::*;
use crate::agent_sync::AgentOwnershipMode;
use crate::demo::DemoMode;
use crate::diff_util::{FileChangeKind, FileDiff};
use crate::matrix::Capability;
use crate::theme::{apply_theme, register_fonts};
use crate::tokens::ThemeMode;
use crate::ui::components::StatusTone;
use crate::ui::shell::NavTab;
use crate::ui::state::{DesktopModel, DesktopStore};

struct ModalTestHost {
    store: Entity<DesktopStore>,
    _sub: gpui_kit::Subscription,
}

impl ModalTestHost {
    fn new(store: Entity<DesktopStore>, cx: &mut Context<Self>) -> Self {
        let _sub = cx.observe(&store, |_, _, cx| cx.notify());
        Self { store, _sub }
    }
}

impl Render for ModalTestHost {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .relative()
            .size_full()
            .child(SyncDiffModal::new(&self.store))
    }
}

#[test]
fn pure_helpers_format_labels_summary_and_semantic_changes() {
    assert_eq!(sync_confirm_button_label(false, false), "确认写入");
    assert_eq!(sync_confirm_button_label(true, false), "确认解绑还原");
    assert_eq!(sync_confirm_button_label(false, true), "正在写入…");
    assert_eq!(sync_confirm_button_label(true, true), "正在写入…");

    assert_eq!(
        ownership_mode_display_label(AgentOwnershipMode::FullTakeover),
        "完全接管"
    );
    assert_eq!(
        ownership_mode_display_label(AgentOwnershipMode::Merge),
        "合并接管"
    );
    assert_eq!(
        ownership_mode_display_label(AgentOwnershipMode::Private),
        "不接管"
    );

    assert_eq!(file_change_kind_label(FileChangeKind::Added), "新增");
    assert_eq!(file_change_kind_label(FileChangeKind::Modified), "修改");
    assert_eq!(file_change_kind_label(FileChangeKind::Deleted), "删除");
    assert_eq!(file_change_kind_label(FileChangeKind::Unchanged), "无变更");

    assert_eq!(format_diff_summary(2, 14, 3), "2 个文件变更，+14 / -3 行");
    let make_diff = |path: &str| FileDiff {
        path: path.to_string(),
        kind: FileChangeKind::Modified,
        hunks: Vec::new(),
        lines_added: 1,
        lines_removed: 0,
    };
    assert_eq!(detect_diff_format_label(&[]), "DIFF");
    assert_eq!(
        detect_diff_format_label(&[make_diff("~/.claude/settings.json")]),
        "JSON"
    );
    assert_eq!(
        detect_diff_format_label(&[
            make_diff("~/.claude/settings.json"),
            make_diff("~/.claude/mcp.jsonc"),
        ]),
        "JSON"
    );
    assert_eq!(
        detect_diff_format_label(&[
            make_diff("~/.claude/CLAUDE.md"),
            make_diff("~/.claude/skills/docstrata/SKILL.md"),
        ]),
        "Markdown"
    );
    assert_eq!(
        detect_diff_format_label(&[
            make_diff("~/.claude/settings.json"),
            make_diff("~/.claude/CLAUDE.md"),
        ]),
        "多格式"
    );
    assert_eq!(
        short_file_label("~/.claude/skills/verify-test/SKILL.md"),
        "verify-test/SKILL.md"
    );
    assert_eq!(short_file_label("~/.claude.json"), "~/.claude.json");

    // 同级文件标签去重：全为 SKILL.md 时去除重复尾文件名与公共父目录
    assert_eq!(
        deduplicate_file_tab_labels(&[
            "~/.claude/skills/verify-test/SKILL.md",
            "~/.claude/skills/docstrata/SKILL.md",
            "~/.claude/skills/humanizer/SKILL.md",
        ]),
        vec!["verify-test", "docstrata", "humanizer"]
    );
    // 混合文件类型：去除共享父目录，仅重名文件保留父目录区分
    assert_eq!(
        deduplicate_file_tab_labels(&[
            "~/.claude/settings.json",
            "~/.claude/skills/verify-test/SKILL.md",
            "~/.claude/skills/docstrata/SKILL.md",
        ]),
        vec![
            "settings.json",
            "verify-test/SKILL.md",
            "docstrata/SKILL.md",
        ]
    );
    // 全部同级唯一文件名：仅展示文件名本身
    assert_eq!(
        deduplicate_file_tab_labels(&[
            "~/.claude/settings.json",
            "~/.claude/CLAUDE.md",
            "~/.claude/mcp.json",
        ]),
        vec!["settings.json", "CLAUDE.md", "mcp.json"]
    );

    // 验证语义变更摘要派生：在平静健康 Normal 基线下通过真实分配切换产生待写入/待移除变更
    let mut model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Workbench);
    assert_eq!(model.agent_pending_count("claude"), 0);
    let _ = model.toggle_tool_assignment("claude", Capability::Skills, "docstrata");
    let _ = model.begin_plan_agent_sync("claude", false);
    let session = model
        .sync_diff_modal
        .clone()
        .expect("claude sync session created");
    let rows = build_semantic_changes(&model, &session);
    assert!(
        rows.iter().any(|r| r.label == "接管模式"
            && r.detail == "完全接管"
            && r.tone == StatusTone::Neutral),
        "仅工具变更时未修改的接管模式应保持 Neutral: {rows:?}"
    );
    assert!(
        rows.iter().any(|r| r.label == "默认模型"
            && r.detail == "claude-opus-4-6"
            && r.detail_is_mono
            && r.tone == StatusTone::Neutral),
        "仅工具变更时未修改的默认模型应保持 Neutral: {rows:?}"
    );
    assert!(
        rows.iter()
            .any(|r| r.detail == "新增能力" && r.tone == StatusTone::Live),
        "语义摘要应含待写入能力变更: {rows:?}"
    );

    // OpenCode 默认处于 Merge 模式，切换已分配的 fetch 产生待移除变更
    let _ =
        model.toggle_tool_assignment("opencode", Capability::Mcp, "tool:tools-web-search::fetch");
    let _ = model.begin_plan_agent_sync("opencode", false);
    let oc_session = model
        .sync_diff_modal
        .clone()
        .expect("opencode sync session created");
    let oc_rows = build_semantic_changes(&model, &oc_session);
    assert!(
        oc_rows.iter().any(|r| r.label == "接管模式"
            && r.detail == "合并接管"
            && r.tone == StatusTone::Neutral),
        "Merge 模式未改动接管方式时应为 Neutral「合并接管」: {oc_rows:?}"
    );
    assert!(
        oc_rows
            .iter()
            .any(|r| r.detail == "移除能力" && r.tone == StatusTone::Err),
        "待移除能力应以 Err 色标明「移除能力」: {oc_rows:?}"
    );

    // 真实修改接管模式与默认模型后，仅改动字段标为 Warn
    let mut next_policy = model
        .find_agent("opencode")
        .expect("opencode exists")
        .policy
        .clone();
    next_policy.mode = AgentOwnershipMode::FullTakeover;
    assert!(model.save_agent_sync_policy("opencode", next_policy.clone()));
    let _ = model.begin_plan_agent_sync("opencode", false);
    let mode_changed_session = model
        .sync_diff_modal
        .clone()
        .expect("opencode mode change session");
    let mode_changed_rows = build_semantic_changes(&model, &mode_changed_session);
    assert!(
        mode_changed_rows
            .iter()
            .any(|r| r.label == "接管模式" && r.detail == "完全接管" && r.tone == StatusTone::Warn),
        "接管模式发生变更时应标为 Warn: {mode_changed_rows:?}"
    );
    assert!(
        mode_changed_rows
            .iter()
            .any(|r| r.label == "默认模型" && r.tone == StatusTone::Neutral),
        "未修改默认模型时应继续保持 Neutral: {mode_changed_rows:?}"
    );
    next_policy.default_model = Some("gpt-5.4".to_string());
    assert!(model.save_agent_sync_policy("opencode", next_policy));
    let _ = model.begin_plan_agent_sync("opencode", false);
    let model_changed_session = model
        .sync_diff_modal
        .clone()
        .expect("opencode model change session");
    let model_changed_rows = build_semantic_changes(&model, &model_changed_session);
    assert!(
        model_changed_rows
            .iter()
            .any(|r| r.label == "默认模型" && r.detail == "gpt-5.4" && r.tone == StatusTone::Warn),
        "默认模型发生变更时应标为 Warn: {model_changed_rows:?}"
    );

    // 解绑模式语义摘要使用正式清晰文案
    let _ = model.begin_plan_agent_sync("claude", true);
    let unsync_session = model
        .sync_diff_modal
        .clone()
        .expect("unsync session created");
    let unsync_rows = build_semantic_changes(&model, &unsync_session);
    assert!(
        unsync_rows
            .iter()
            .any(|r| r.label == "接管模式" && r.detail == "解除接管，移除 ZenPie 写入的配置"),
        "解绑语义摘要文案应清晰无黑话: {unsync_rows:?}"
    );
}

#[gpui_kit::test]
async fn sync_proof_sheet_renders_468px_right_drawer_toggles_diff_and_applies(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        register_fonts(cx);
        apply_theme(ThemeMode::Light, cx);
    });

    let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Workbench, cx));
    cx.update(|cx| {
        store.update(cx, |s, cx| {
            // 平静基线初始无待同步项，主动切换一项能力分配制造真实待写入 Diff
            s.toggle_tool_assignment("claude", Capability::Skills, "docstrata", cx);
            s.plan_agent_sync("claude", cx);
        });
    });

    let (handle, _host) = cx
        .update(|cx| {
            let store_for_win = store.clone();
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(960.0), px(640.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                move |_window, cx| cx.new(|cx| ModalTestHost::new(store_for_win, cx)),
            )
        })
        .await
        .expect("open sync proof sheet test window");

    let pending_before = cx.read_entity(&store, |s, _| s.model().agent_pending_count("claude"));
    assert!(pending_before > 0);

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);

        // 验证 468px 右侧 Proof Sheet 几何、语义摘要区与原生 FocusTrap 注册
        let sheet_bounds = window.find("sync-diff-modal").bounds();
        assert!((f32::from(sheet_bounds.size.width) - 468.0).abs() < 1.5);
        assert!((f32::from(sheet_bounds.size.height) - 640.0).abs() < 1.5);
        assert!(gpui_kit::base::active_focus_trap(window, cx).is_some());
        assert!(
            window
                .try_find((ElementId::from("sync-diff-modal"), "semantic-summary"))
                .is_some()
        );

        // 验证 gpui-component Diff 已挂载且获得有效视口高度
        let diff_bounds = window
            .find((ElementId::from("sync-diff-modal"), "diff-viewer"))
            .bounds();
        assert!(f32::from(diff_bounds.size.height) > 80.0);

        // 折叠再展开原文 Diff
        window.click((ElementId::from("sync-diff-modal"), "raw-diff-toggle"), cx);
        window.render_frame(cx);
        assert!(
            window
                .try_find((ElementId::from("sync-diff-modal"), "tab-all"))
                .is_none()
        );
        assert!(
            window
                .try_find((ElementId::from("sync-diff-modal"), "diff-viewer"))
                .is_none()
        );
        window.click((ElementId::from("sync-diff-modal"), "raw-diff-toggle"), cx);
        window.render_frame(cx);
        assert!(
            window
                .try_find((ElementId::from("sync-diff-modal"), "tab-all"))
                .is_some()
        );
        assert!(
            window
                .try_find((ElementId::from("sync-diff-modal"), "diff-viewer"))
                .is_some()
        );

        // 暗色主题 + reduced_motion 同样可完整渲染
        cx.set_reduce_motion(true);
        apply_theme(ThemeMode::Dark, cx);
        window.render_frame(cx);

        // 点击确认写入按钮后应写入并关闭 Proof Sheet、清空待同步计数
        window.click((ElementId::from("sync-diff-modal"), "apply-slot"), cx);
    })
    .expect("interact with sync proof sheet");

    cx.update(|cx| {
        let model = store.read(cx).model();
        assert!(model.sync_diff_modal.is_none());
        assert_eq!(model.agent_pending_count("claude"), 0);
    });
}

#[gpui_kit::test]
async fn sync_proof_sheet_rollback_button_restores_snapshot(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        register_fonts(cx);
        apply_theme(ThemeMode::Light, cx);
    });

    let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Workbench, cx));
    // 先为 pi 勾选工具、预览并写入以生成真实回滚快照，再重新打开 Proof Sheet 执行底栏回滚
    cx.update(|cx| {
        store.update(cx, |s, cx| {
            s.toggle_tool_assignment("pi", Capability::Mcp, "github", cx);
            s.plan_agent_sync("pi", cx);
            s.apply_sync_diff(cx);
        });
        assert_eq!(store.read(cx).model().agent_pending_count("pi"), 0);
        store.update(cx, |s, cx| s.plan_agent_sync("pi", cx));
    });

    let (handle, _host) = cx
        .update(|cx| {
            let store_for_win = store.clone();
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(960.0), px(640.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                move |_window, cx| cx.new(|cx| ModalTestHost::new(store_for_win, cx)),
            )
        })
        .await
        .expect("open rollback proof sheet window");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .try_find((ElementId::from("sync-diff-modal"), "rollback-slot"))
                .is_some()
        );
        // 首次点击进入两段危险确认待命态，不立即回滚也不关闭模态
        window.click((ElementId::from("sync-diff-modal"), "rollback-slot"), cx);
        window.render_frame(cx);
    })
    .expect("arm rollback confirmation from proof sheet footer");

    cx.update(|cx| {
        let model = store.read(cx).model();
        assert!(
            model.sync_diff_modal.is_some(),
            "首次点击还原快照仅武装二次确认，不应立即关闭模态"
        );
        assert_eq!(model.agent_pending_count("pi"), 0);
    });

    cx.update_window(handle, |_, window, cx| {
        // 第二次点击确认还原快照并关闭模态
        window.click((ElementId::from("sync-diff-modal"), "rollback-slot"), cx);
        window.render_frame(cx);
    })
    .expect("confirm rollback from proof sheet footer");

    cx.update(|cx| {
        let model = store.read(cx).model();
        assert!(model.sync_diff_modal.is_none());
        assert_eq!(model.agent_pending_count("pi"), 1);
    });
}

#[gpui_kit::test]
async fn sync_diff_modal_cancel_and_unsync_mode_behave_cleanly(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        register_fonts(cx);
        apply_theme(ThemeMode::Light, cx);
    });

    let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Workbench, cx));
    cx.update(|cx| {
        store.update(cx, |s, cx| s.plan_agent_unsync("claude", cx));
    });

    let (handle, _host) = cx
        .update(|cx| {
            let store_for_win = store.clone();
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(960.0), px(640.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                move |_window, cx| cx.new(|cx| ModalTestHost::new(store_for_win, cx)),
            )
        })
        .await
        .expect("open unsync modal test window");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("sync-diff-modal").is_some());
        window.click((ElementId::from("sync-diff-modal"), "cancel-slot"), cx);
        window.render_frame(cx);
        assert!(window.try_find("sync-diff-modal").is_none());
    })
    .expect("cancel unsync modal");

    cx.update(|cx| {
        let model = store.read(cx).model();
        assert!(model.sync_diff_modal.is_none());
        // 取消不写入，Claude 仍保持接管态
        assert!(
            model
                .find_agent("claude")
                .is_some_and(crate::demo::DemoAgent::is_managed)
        );
    });
}

#[gpui_kit::test]
async fn sync_diff_modal_supports_file_tab_filtering_and_blocks_dismiss_while_applying(
    cx: &mut TestAppContext,
) {
    use tokio::sync::mpsc::unbounded_channel;
    use zenpie_agent::{FileChange, Preview};

    cx.update(|cx| {
        gpui_kit::init(cx);
        register_fonts(cx);
        apply_theme(ThemeMode::Light, cx);
    });

    // 1. 多文件预览下验证单行横向页签切换、“全部文件”恢复及不折行高度约束
    let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Workbench, cx));
    cx.update(|cx| {
        store.update(cx, |s, cx| {
            s.toggle_tool_assignment("claude", Capability::Skills, "docstrata", cx);
            s.plan_agent_sync("claude", cx);
        });
    });

    let first_path = cx.read_entity(&store, |s, _| {
        s.model()
            .sync_diff_modal
            .as_ref()
            .and_then(|m| m.diff.as_ref())
            .and_then(|d| d.files.first())
            .map(|f| f.path.clone())
            .expect("preview should contain at least one file")
    });

    let (handle, _host) = cx
        .update(|cx| {
            let s = store.clone();
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(960.0), px(640.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                move |_window, cx| cx.new(|cx| ModalTestHost::new(s, cx)),
            )
        })
        .await
        .expect("open multi-file modal window");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        // 页签栏必须保持单行高度（不超过 44px），绝不折行吞噬 Diff 高度
        let tabs_bounds = window
            .find((ElementId::from("sync-diff-modal"), "file-tabs"))
            .bounds();
        assert!(
            f32::from(tabs_bounds.size.height) <= 44.0,
            "文件页签栏应为单行，实测高度 {:?}",
            tabs_bounds.size.height
        );

        let tab_id = (
            ElementId::from("sync-diff-modal"),
            SharedString::from(format!("tab:{first_path}")),
        );
        window.click(tab_id, cx);
        window.render_frame(cx);
        window.click((ElementId::from("sync-diff-modal"), "tab-all"), cx);
        window.render_frame(cx);
    })
    .expect("switch file tabs");

    // 2. Live 模式下多文件溢出时页签仍保持单行且出现横向翻页箭头，写入进行中锁定不可关闭
    let (cmd_tx, mut cmd_rx) = unbounded_channel();
    let (upd_tx, upd_rx) = unbounded_channel();
    let live_store =
        cx.new(|cx| DesktopStore::from_live_channel(NavTab::Workbench, cmd_tx, upd_rx, cx));
    let preview = Preview {
        agent: "agent-claude".into(),
        digest: "live-digest-01".into(),
        changes: vec![
            FileChange {
                path: "~/.claude/skills/verify-test-workflow/SKILL.md".into(),
                real: std::path::PathBuf::from("/tmp/1.md"),
                before: None,
                after: Some("# verify-test\n".into()),
            },
            FileChange {
                path: "~/.claude/skills/docstrata-architecture/SKILL.md".into(),
                real: std::path::PathBuf::from("/tmp/2.md"),
                before: None,
                after: Some("# docstrata\n".into()),
            },
            FileChange {
                path: "~/.claude/skills/humanizer-editorial/SKILL.md".into(),
                real: std::path::PathBuf::from("/tmp/3.md"),
                before: None,
                after: Some("# humanizer\n".into()),
            },
            FileChange {
                path: "~/.claude/skills/simplify-refactor/SKILL.md".into(),
                real: std::path::PathBuf::from("/tmp/4.md"),
                before: None,
                after: Some("# simplify\n".into()),
            },
            FileChange {
                path: "~/.claude/skills/impeccable-design/SKILL.md".into(),
                real: std::path::PathBuf::from("/tmp/5.md"),
                before: None,
                after: Some("# impeccable\n".into()),
            },
        ],
    };
    let _ = upd_tx.send(crate::session::Update::AgentPreview {
        plugin_id: "agent-claude".into(),
        preview,
    });
    cx.run_until_parked();

    let (live_handle, _live_host) = cx
        .update(|cx| {
            let s = live_store.clone();
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(960.0), px(640.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                move |_window, cx| cx.new(|cx| ModalTestHost::new(s, cx)),
            )
        })
        .await
        .expect("open live modal window");

    cx.update_window(live_handle, |_, window, cx| {
        // 首帧布局后触发次帧读取 max_offset，验证溢出箭头渲染与单行高度
        window.render_frame(cx);
        window.render_frame(cx);
        let tabs_bounds = window
            .find((ElementId::from("sync-diff-modal"), "file-tabs"))
            .bounds();
        assert!(
            f32::from(tabs_bounds.size.height) <= 44.0,
            "5 个长技能页签溢出时仍须保持单行，实测高度 {:?}",
            tabs_bounds.size.height
        );
        assert!(
            window
                .try_find((ElementId::from("sync-diff-modal"), "file-tabs-next"))
                .is_some(),
            "页签溢出时应呈现横向翻页箭头"
        );
        window.click((ElementId::from("sync-diff-modal"), "file-tabs-next"), cx);
        window.render_frame(cx);

        window.click((ElementId::from("sync-diff-modal"), "apply-slot"), cx);
        window.render_frame(cx);
        assert!(
            live_store
                .read(cx)
                .model()
                .sync_diff_modal
                .as_ref()
                .is_some_and(|m| m.applying)
        );
        // 写入进行中点击取消/关闭按钮不得误关模态
        window.click((ElementId::from("sync-diff-modal"), "cancel-slot"), cx);
        window.click((ElementId::from("sync-diff-modal"), "close-slot"), cx);
        window.render_frame(cx);
        assert!(live_store.read(cx).model().sync_diff_modal.is_some());
    })
    .expect("verify multi-file overflow tabs and applying lock");

    // 确认后端收到了 ApplyAgentSync 命令
    let cmd = cmd_rx.try_recv().expect("ApplyAgentSync command sent");
    assert!(matches!(
        cmd,
        crate::session::Command::ApplyAgentSync { plugin_id, .. } if plugin_id == "agent-claude"
    ));
}

#[gpui_kit::test]
async fn sync_diff_modal_drift_banner_supports_skip_and_overwrite_replan(cx: &mut TestAppContext) {
    use tokio::sync::mpsc::unbounded_channel;

    cx.update(|cx| {
        gpui_kit::init(cx);
        register_fonts(cx);
        apply_theme(ThemeMode::Light, cx);
    });

    // 1. Live 模式：收到 AgentSyncDrift 后渲染冲突横幅，分别验证「跳过」与「覆盖」立即重算预览
    let (cmd_tx, mut cmd_rx) = unbounded_channel();
    let (upd_tx, upd_rx) = unbounded_channel();
    let live_store =
        cx.new(|cx| DesktopStore::from_live_channel(NavTab::Workbench, cmd_tx, upd_rx, cx));

    let _ = upd_tx.send(crate::session::Update::AgentSyncDrift {
        plugin_id: "agent-claude".into(),
        path: "~/.claude/CLAUDE.md".into(),
        message: "~/.claude/CLAUDE.md 已被手动修改，已暂停自动覆盖".into(),
    });
    cx.run_until_parked();

    let (live_handle, _live_host) = cx
        .update(|cx| {
            let s = live_store.clone();
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(960.0), px(640.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                move |_window, cx| cx.new(|cx| ModalTestHost::new(s, cx)),
            )
        })
        .await
        .expect("open live drift modal window");

    cx.update_window(live_handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .try_find((ElementId::from("sync-diff-modal"), "drift-banner"))
                .is_some(),
            "漂移暂停时应展示冲突决议横幅"
        );
        assert!(
            window
                .try_find((ElementId::from("sync-diff-modal"), "drift-skip-slot"))
                .is_some()
        );
        assert!(
            window
                .try_find((ElementId::from("sync-diff-modal"), "drift-overwrite-slot"))
                .is_some()
        );

        // 点击「保留本机手改（跳过此文件）」立即记录并重算
        window.click((ElementId::from("sync-diff-modal"), "drift-skip-slot"), cx);
        window.render_frame(cx);
    })
    .expect("click drift skip");

    cx.update(|cx| {
        let model = live_store.read(cx).model();
        assert!(
            model
                .sync_drift_skip_paths()
                .contains("~/.claude/CLAUDE.md")
        );
        assert!(model.sync_drift_path().is_none());
    });
    let skip_cmd = cmd_rx
        .try_recv()
        .expect("PlanAgentSyncWithDrift command sent after skip");
    assert!(matches!(
        skip_cmd,
        crate::session::Command::PlanAgentSyncWithDrift {
            ref plugin_id,
            ref skip_paths,
            ref overwrite_paths,
            ..
        } if plugin_id == "agent-claude"
            && skip_paths.contains("~/.claude/CLAUDE.md")
            && overwrite_paths.is_empty()
    ));

    // 后端回报第二个文件的漂移，点击「仍用 ZenPie 覆盖此文件」
    let _ = upd_tx.send(crate::session::Update::AgentSyncDrift {
        plugin_id: "agent-claude".into(),
        path: "~/.claude/skills/docstrata/SKILL.md".into(),
        message: "~/.claude/skills/docstrata/SKILL.md 已被手动修改，已暂停自动覆盖".into(),
    });
    cx.run_until_parked();

    cx.update_window(live_handle, |_, window, cx| {
        window.render_frame(cx);
        window.click(
            (ElementId::from("sync-diff-modal"), "drift-overwrite-slot"),
            cx,
        );
        window.render_frame(cx);
    })
    .expect("click drift overwrite");

    let overwrite_cmd = cmd_rx
        .try_recv()
        .expect("PlanAgentSyncWithDrift command sent after overwrite");
    assert!(matches!(
        overwrite_cmd,
        crate::session::Command::PlanAgentSyncWithDrift {
            ref plugin_id,
            ref skip_paths,
            ref overwrite_paths,
            ..
        } if plugin_id == "agent-claude"
            && skip_paths.contains("~/.claude/CLAUDE.md")
            && overwrite_paths.contains("~/.claude/skills/docstrata/SKILL.md")
    ));

    // 2. Demo 模式：触发漂移后选择覆盖，立即展示精确覆盖 Diff 供用户核对后点击确认写入
    let demo_store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Workbench, cx));
    cx.update(|cx| {
        demo_store.update(cx, |s, cx| {
            assert!(s.trigger_demo_sync_drift("claude", cx));
        });
    });

    let (demo_handle, _demo_host) = cx
        .update(|cx| {
            let s = demo_store.clone();
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(960.0), px(640.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                move |_window, cx| cx.new(|cx| ModalTestHost::new(s, cx)),
            )
        })
        .await
        .expect("open demo drift modal window");

    cx.update_window(demo_handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .try_find((ElementId::from("sync-diff-modal"), "drift-banner"))
                .is_some()
        );
        window.click(
            (ElementId::from("sync-diff-modal"), "drift-overwrite-slot"),
            cx,
        );
        window.render_frame(cx);
        assert!(
            window
                .try_find((ElementId::from("sync-diff-modal"), "drift-banner"))
                .is_none(),
            "决议后冲突横幅应关闭并切换为可审阅的覆盖 Diff"
        );
        assert!(
            window
                .try_find((ElementId::from("sync-diff-modal"), "diff-viewer"))
                .is_some(),
            "覆盖决议后应立即可见精确原文 Diff"
        );
    })
    .expect("demo drift overwrite shows diff");

    cx.update(|cx| {
        let model = demo_store.read(cx).model();
        let modal = model.sync_diff_modal.as_ref().expect("ready modal");
        assert!(modal.is_ready_to_apply());
        assert!(modal.drift_path.is_none());
        assert!(
            modal
                .diff
                .as_ref()
                .is_some_and(|d| d.files.iter().any(|f| f.path == "~/.claude/CLAUDE.md"))
        );
    });
}
