use std::time::{Duration, Instant};

use cpui::{Context, Offscreen, Rect, Theme};

use super::test_support::{click_rect, find_all_bounds};
use super::{ShellView, state::LiveMatrix};
use crate::shell::{NavGroupId, PageId, SettingsSection};
use crate::tokens::{ThemeMode, size};

const WINDOW: (f32, f32) = (1280.0, 820.0);
const FRAME: Duration = Duration::from_millis(16);

fn shell_with_full_nav() -> ShellView {
    let (mut live, _rx) = LiveMatrix::new_for_test();
    live.mcp_enabled = true;
    live.skills_enabled = true;
    live.router_enabled = true;
    let mut shell = ShellView::new(PageId::Overview, ThemeMode::Light, false);
    shell.live = Some(live);
    shell.rebuild_nav();
    shell
}

fn advance(
    ctx: &mut Context,
    off: &mut Offscreen,
    shell: &mut ShellView,
    at: &mut Instant,
    frames: usize,
) {
    for _ in 0..frames {
        *at += FRAME;
        ctx.input.time = Some(*at);
        ctx.frame(off, shell);
    }
}

fn sidebar_entry(ctx: &Context, label: &str) -> Option<Rect> {
    find_all_bounds(ctx, label)
        .into_iter()
        .filter(|rect| rect.x < size::SIDEBAR_W && rect.w > 0.0 && rect.h > 0.0)
        .min_by(|a, b| a.x.total_cmp(&b.x))
}

#[test]
fn sidebar_groups_lay_out_their_children_and_children_navigate() {
    let mut shell = shell_with_full_nav();
    let mut off = Offscreen::new(WINDOW.0, WINDOW.1, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::light());
    let mut at = Instant::now();
    advance(&mut ctx, &mut off, &mut shell, &mut at, 3);

    let global_rules = sidebar_entry(&ctx, "全局规则").expect("全局规则 in the sidebar");
    let providers = sidebar_entry(&ctx, "模型供应商").expect("模型供应商 in the sidebar");
    let usage = sidebar_entry(&ctx, "用量与额度").expect("用量与额度 in the sidebar");
    assert!(
        global_rules.y + global_rules.h <= providers.y,
        "工具与技能 runs into 模型与服务: {global_rules:?} then {providers:?}"
    );
    assert!(
        providers.y + providers.h <= usage.y,
        "模型与服务 runs into 使用情况: {providers:?} then {usage:?}"
    );

    click_rect(&mut ctx, &mut off, &mut shell, global_rules);
    assert_eq!(shell.page, PageId::GlobalRules);
}

#[test]
fn settings_group_opens_after_its_expand_animation_and_its_children_navigate() {
    let mut shell = shell_with_full_nav();
    let mut off = Offscreen::new(WINDOW.0, WINDOW.1, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::light());
    let mut at = Instant::now();
    advance(&mut ctx, &mut off, &mut shell, &mut at, 3);
    assert!(
        !shell.expanded_groups.contains(&NavGroupId::Settings)
            && sidebar_entry(&ctx, "日志与存储").is_none(),
        "设置 starts collapsed"
    );

    shell.goto(PageId::Settings(SettingsSection::General));
    advance(&mut ctx, &mut off, &mut shell, &mut at, 30);

    let logs = sidebar_entry(&ctx, "日志与存储").expect("设置 lists its sections once expanded");
    click_rect(&mut ctx, &mut off, &mut shell, logs);
    assert_eq!(shell.page, PageId::Logs);
}
