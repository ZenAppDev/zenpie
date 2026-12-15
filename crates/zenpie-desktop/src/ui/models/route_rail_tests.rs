//! Offscreen rendering and interaction tests for the left routing rail (`route_rail.rs`).

use std::collections::BTreeMap;

use cpui::{Context, Offscreen, Theme};
use zenpie_api::{RouterCandidateDto, RouterConfigDto, RouterRouteDto};

use super::RoutingSection;
use super::route_tests::{active_router_status, sample_router_describe};
use crate::shell::PageId;
use crate::tokens::ThemeMode;
use crate::ui::ShellView;
use crate::ui::state::LiveMatrix;

#[core::prelude::v1::test]
fn route_rail_copy_icons_copy_custom_and_auto_names_without_changing_selection() {
    let (mut live, _rx) = LiveMatrix::new_for_test();
    live.router_status = Some(active_router_status());
    live.plugin_ui_cache
        .insert("router-core".into(), sample_router_describe());
    live.router_config = RouterConfigDto {
        default_route: Some("coding-main".into()),
        aliases: BTreeMap::new(),
        routes: vec![
            RouterRouteDto {
                name: "coding-main".into(),
                strategy: "failover".into(),
                candidates: vec![RouterCandidateDto {
                    model: "claude-sonnet-4".into(),
                    ..RouterCandidateDto::default()
                }],
                ..RouterRouteDto::default()
            },
            RouterRouteDto {
                name: "fast-backup".into(),
                strategy: "round_robin".into(),
                candidates: vec![RouterCandidateDto {
                    model: "gpt-4.1-mini".into(),
                    ..RouterCandidateDto::default()
                }],
                ..RouterRouteDto::default()
            },
            RouterRouteDto {
                name: "openai/gpt-5.4".into(),
                strategy: "failover".into(),
                auto_discovered: true,
                candidates: vec![RouterCandidateDto {
                    model: "gpt-5.4".into(),
                    ..RouterCandidateDto::default()
                }],
                ..RouterRouteDto::default()
            },
        ],
    };

    let mut shell = ShellView::new(PageId::Routing, ThemeMode::Light, true);
    shell.live = Some(live);
    shell.models_ui.routing_section = RoutingSection::Routes;
    shell.models_ui.route_editor.selected_item = Some("route::coding-main".into());
    shell.models_ui.route_editor.show_auto_routes = true;

    let mut off = Offscreen::new(1280.0, 820.0, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::light());
    ctx.frame(&mut off, &mut shell);
    ctx.frame(&mut off, &mut shell);

    let click_copy = |ctx: &mut Context, off: &mut Offscreen, shell: &mut ShellView, name: &str| {
        let buttons = super::route_rail::LAST_ROUTE_COPY_BUTTONS.with(|slot| slot.borrow().clone());
        let rect = buttons
            .iter()
            .find_map(|(n, r)| (n == name).then_some(*r))
            .unwrap_or_else(|| panic!("expected copy icon for {name:?} in {buttons:?}"));
        assert!(
            rect.w > 0.0 && rect.h > 0.0 && rect.x + rect.w <= 490.0,
            "copy icon must render inside left rail: {rect:?}"
        );
        let cx = rect.x + rect.w * 0.5;
        let cy = rect.y + rect.h * 0.5;
        ctx.input.pointer = Some((cx, cy));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(off, shell);
        ctx.input.pressed = false;
        ctx.input.down = false;
        ctx.input.released = true;
        ctx.frame(off, shell);
        ctx.input.released = false;
        ctx.frame(off, shell);
    };

    // Clicking copy on an unselected custom route copies it without switching selection.
    click_copy(&mut ctx, &mut off, &mut shell, "fast-backup");
    assert_eq!(
        shell.models_ui.route_editor.selected_item.as_deref(),
        Some("route::coding-main")
    );
    assert_eq!(
        shell
            .models_ui
            .route_editor
            .copied_route
            .as_ref()
            .map(|(n, _)| n.as_str()),
        Some("fast-backup")
    );
    assert_eq!(
        shell.toast_last_text.as_deref(),
        Some("已复制「fast-backup」")
    );

    // Clicking copy on an auto-synced model copies it without switching selection.
    click_copy(&mut ctx, &mut off, &mut shell, "openai/gpt-5.4");
    assert_eq!(
        shell.models_ui.route_editor.selected_item.as_deref(),
        Some("route::coding-main")
    );
    assert_eq!(
        shell
            .models_ui
            .route_editor
            .copied_route
            .as_ref()
            .map(|(n, _)| n.as_str()),
        Some("openai/gpt-5.4")
    );
    assert_eq!(
        shell.toast_last_text.as_deref(),
        Some("已复制「openai/gpt-5.4」")
    );
}

#[core::prelude::v1::test]
fn custom_route_rail_items_render_visible_name_and_select_on_click() {
    let (mut live, _rx) = LiveMatrix::new_for_test();
    live.router_status = Some(active_router_status());
    live.plugin_ui_cache
        .insert("router-core".into(), sample_router_describe());
    let long_name = "deepseek-v4-1-flash-very-long-custom-route-name";
    let short_name = "deepseek-v4-1-flash";
    live.router_config = RouterConfigDto {
        default_route: Some(long_name.into()),
        aliases: BTreeMap::from([("ds".into(), short_name.into())]),
        routes: vec![
            RouterRouteDto {
                name: short_name.into(),
                strategy: "failover".into(),
                candidates: vec![RouterCandidateDto {
                    model: "deepseek/deepseek-v4.1-flash".into(),
                    ..RouterCandidateDto::default()
                }],
                ..RouterRouteDto::default()
            },
            RouterRouteDto {
                name: long_name.into(),
                strategy: "failover".into(),
                candidates: vec![RouterCandidateDto {
                    model: "deepseek-flash".into(),
                    ..RouterCandidateDto::default()
                }],
                ..RouterRouteDto::default()
            },
        ],
    };

    let mut shell = ShellView::new(PageId::Routing, ThemeMode::Light, true);
    shell.live = Some(live);
    shell.models_ui.routing_section = RoutingSection::Routes;
    shell.models_ui.route_editor.selected_item = Some(format!("route::{short_name}"));

    let fonts = crate::ui::build_font_set(None, None);
    let mut off = Offscreen::with_fonts(1280.0, 820.0, 1.0, &fonts).expect("offscreen");
    let mut ctx = Context::new(Theme::light());
    ctx.frame(&mut off, &mut shell);
    ctx.frame(&mut off, &mut shell);

    let rows = super::route_rail::LAST_CUSTOM_ROUTE_ROWS.with(|slot| slot.borrow().clone());
    let copies = super::route_rail::LAST_ROUTE_COPY_BUTTONS.with(|slot| slot.borrow().clone());
    let snap = off.snapshot();

    for name in [short_name, long_name] {
        let row_rect = rows
            .iter()
            .find_map(|(n, r)| (n == name).then_some(*r))
            .unwrap_or_else(|| panic!("expected custom route row rect for {name:?}"));
        let copy_rect = copies
            .iter()
            .find_map(|(n, r)| (n == name).then_some(*r))
            .unwrap_or_else(|| panic!("expected copy button rect for {name:?}"));

        assert!(
            row_rect.w >= 160.0 && row_rect.h >= 44.0,
            "custom route {name:?} row must fit title + subtitle without collapsing: {row_rect:?}"
        );
        assert!(
            copy_rect.x > row_rect.x + 100.0 && copy_rect.x + copy_rect.w <= 490.0,
            "custom route {name:?} copy icon must stay aligned on right inside left rail: row={row_rect:?}, copy={copy_rect:?}"
        );

        let x0 = ((row_rect.x + 8.0).max(0.0) as usize).min(snap.width as usize);
        let x1 = ((copy_rect.x - 4.0).max(0.0) as usize).min(snap.width as usize);
        let y0 = ((row_rect.y + 4.0).max(0.0) as usize).min(snap.height as usize);
        let y1 = ((row_rect.y + row_rect.h - 4.0).max(0.0) as usize).min(snap.height as usize);
        let mut distinct = std::collections::HashSet::new();
        for y in y0..y1 {
            let row = y * snap.width as usize;
            for x in x0..x1 {
                distinct.insert(snap.pixels[row + x]);
            }
        }
        assert!(
            distinct.len() > 4,
            "custom route {name:?} text area left of copy icon must paint visible glyphs, got only {} colors in x={x0}..{x1}, y={y0}..{y1}",
            distinct.len()
        );
    }

    // Clicking the text area of the unselected custom route switches selection.
    let target = rows
        .iter()
        .find_map(|(n, r)| (n == long_name).then_some(*r))
        .expect("long_name row rect");
    ctx.input.pointer = Some((target.x + 24.0, target.y + target.h * 0.5));
    ctx.input.pressed = true;
    ctx.input.down = true;
    ctx.frame(&mut off, &mut shell);
    ctx.input.pressed = false;
    ctx.input.down = false;
    ctx.input.released = true;
    ctx.frame(&mut off, &mut shell);
    ctx.input.released = false;
    ctx.frame(&mut off, &mut shell);

    assert_eq!(
        shell.models_ui.route_editor.selected_item.as_deref(),
        Some(format!("route::{long_name}").as_str())
    );
}
