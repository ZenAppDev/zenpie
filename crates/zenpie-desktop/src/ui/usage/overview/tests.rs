//! Unit and CPUI offscreen visual/geometry tests for `PageId::Usage` (`用量与额度`).

use cpui::{Context, Offscreen, Rect, Theme};
use zenpie_api::{
    ObserverCircuitState, ObserverRuntimeStatus, ProviderQuotaEntry, ProviderQuotaResponse,
    ProviderQuotaSnapshot, ProviderQuotaStatus, ProviderQuotaWindow, UsageStatusDto,
    UsageSummaryDto,
};

use super::quota_cards::format_quota_window_compact;
use super::{TEST_USAGE_BOUNDS, TEST_USAGE_SECTIONS};
use crate::plugins::{InstalledPluginRow, LocalPluginsSnapshot, PluginHost};
use crate::shell::PageId;
use crate::tokens::{
    AccentPreset, AppearanceMode, Palette, ThemeMode, ThemePreset, size, type_scale,
};
use crate::ui::state::LiveMatrix;
use crate::ui::{ShellView, build_font_set, palette_to_cpui_theme};

fn write_offscreen_png(dir: &str, filename: &str, snap: &cpui::Snapshot) {
    let mut rgba = Vec::with_capacity(snap.pixels.len() * 4);
    for &px in &snap.pixels {
        rgba.extend_from_slice(&[(px >> 16) as u8, (px >> 8) as u8, px as u8, 0xFF]);
    }
    if let Some(bmp) = cpui::Bitmap::from_rgba(snap.width, snap.height, rgba)
        && let Some(img) = cpui::ClipboardImage::from_bitmap(&bmp)
    {
        let _ = std::fs::write(std::path::Path::new(dir).join(filename), img.into_png());
    }
}

fn seed_rich_usage_shell(
    mode: ThemeMode,
    preset: ThemePreset,
    appearance: AppearanceMode,
    input_tokens: u64,
    output_tokens: u64,
) -> ShellView {
    let now_secs = zenpie_x::now_unix_secs();
    let mut shell = ShellView::new(PageId::Usage, mode, false)
        .with_preview_live()
        .with_preview_appearance(preset, appearance, AccentPreset::Graphite, true);

    if let Some(live) = shell.live.as_mut() {
        live.usage.status = Some(UsageStatusDto {
            available: true,
            ..UsageStatusDto::default()
        });
        live.usage.summary = Some(UsageSummaryDto {
            available: true,
            requests: 2_410,
            today_requests: 210,
            inference_requests: 199,
            tool_call_requests: 198,
            mcp_requests: 11,
            error_requests: 0,
            has_token_data: true,
            has_cache_data: true,
            input_tokens,
            output_tokens,
            reasoning_tokens: 282_000_000,
            cache_read_tokens: 11_950_000_000,
            cache_write_tokens: 42_500_000,
            cache_hit_rate_pct: Some(96.4),
            avg_ttft_ms: Some(5_880),
            avg_latency_ms: Some(11_680),
            output_tps: Some(290.8),
            ..UsageSummaryDto::default()
        });
        live.usage_last_refreshed = Some(now_secs.saturating_sub(15));
        live.provider_quotas = Some(ProviderQuotaResponse {
            fetched_at: now_secs.saturating_sub(15),
            entries: vec![
                ProviderQuotaEntry {
                    plugin_id: "provider-anthropic".into(),
                    provider_id: "anthropic".into(),
                    label: "Anthropic".into(),
                    status: ProviderQuotaStatus::Ok,
                    latency_ms: 145,
                    quota: Some(ProviderQuotaSnapshot {
                        tier: Some("Max 20x".into()),
                        unit: Some("%".into()),
                        windows: vec![
                            ProviderQuotaWindow {
                                name: "5 小时窗口".into(),
                                used: Some(32.0),
                                limit: Some(100.0),
                                usage_percent: Some(32.0),
                                resets_at: Some("2026-12-15T14:00:00Z".into()),
                                ..ProviderQuotaWindow::default()
                            },
                            ProviderQuotaWindow {
                                name: "7 天窗口".into(),
                                used: Some(86.0),
                                limit: Some(100.0),
                                usage_percent: Some(86.0),
                                resets_at: Some("2026-12-20T00:00:00Z".into()),
                                ..ProviderQuotaWindow::default()
                            },
                        ],
                        ..ProviderQuotaSnapshot::default()
                    }),
                    ..ProviderQuotaEntry::default()
                },
                ProviderQuotaEntry {
                    plugin_id: "provider-zenmux".into(),
                    provider_id: "zenmux".into(),
                    label: "ZenMux".into(),
                    status: ProviderQuotaStatus::Ok,
                    latency_ms: 92,
                    quota: Some(ProviderQuotaSnapshot {
                        display: Some("$18.50".into()),
                        tier: Some("Builder".into()),
                        top_up: Some(25.0),
                        currency: Some("USD".into()),
                        windows: vec![ProviderQuotaWindow {
                            name: "5 小时窗口".into(),
                            used: Some(420.0),
                            limit: Some(1_000.0),
                            usage_percent: Some(42.0),
                            unit: Some("Flows".into()),
                            ..ProviderQuotaWindow::default()
                        }],
                        ..ProviderQuotaSnapshot::default()
                    }),
                    ..ProviderQuotaEntry::default()
                },
                ProviderQuotaEntry {
                    plugin_id: "provider-xiaomi".into(),
                    provider_id: "xiaomi-mimo".into(),
                    label: "小米 MiMo".into(),
                    status: ProviderQuotaStatus::Ok,
                    latency_ms: 180,
                    quota: Some(ProviderQuotaSnapshot {
                        label: Some("Token Plan".into()),
                        unit: Some("M Tokens".into()),
                        windows: vec![ProviderQuotaWindow {
                            name: "Token Plan 月度额度".into(),
                            used: Some(160.0),
                            limit: Some(500.0),
                            usage_percent: Some(32.0),
                            resets_at: Some("2027-01-01T00:00:00Z".into()),
                            ..ProviderQuotaWindow::default()
                        }],
                        ..ProviderQuotaSnapshot::default()
                    }),
                    ..ProviderQuotaEntry::default()
                },
                ProviderQuotaEntry {
                    plugin_id: "provider-deepseek".into(),
                    provider_id: "deepseek".into(),
                    label: "DeepSeek".into(),
                    status: ProviderQuotaStatus::Ok,
                    latency_ms: 112,
                    quota: Some(ProviderQuotaSnapshot {
                        display: Some("¥128.40".into()),
                        tier: Some("按量计费".into()),
                        account_status: Some("正常".into()),
                        ..ProviderQuotaSnapshot::default()
                    }),
                    ..ProviderQuotaEntry::default()
                },
                ProviderQuotaEntry {
                    plugin_id: "provider-mimo".into(),
                    provider_id: "mimo-mgmt".into(),
                    label: "MiMo 管理额度".into(),
                    quota_pool: Some("mimo-quota".into()),
                    status: ProviderQuotaStatus::Unconfigured,
                    ..ProviderQuotaEntry::default()
                },
            ],
        });
        if let Some(lp) = live.local_plugins.as_mut() {
            lp.installed.push(InstalledPluginRow {
                id: "observer-usage".into(),
                name: "用量记录与上下文分析".into(),
                version: "0.1.0".into(),
                kind: "wasm".into(),
                slots: vec!["observer".into()],
                host: PluginHost::Gateway,
                source: "official".into(),
                enabled: true,
                active: true,
                state_label: "已激活".into(),
                sha256: None,
                update: None,
                can_rollback: false,
                pinned: false,
                pending_reasons: Vec::new(),
                capabilities: serde_json::json!({ "storage": true }),
            });
        } else {
            live.local_plugins = Some(LocalPluginsSnapshot::default());
        }
        live.pipeline.observers = vec![ObserverRuntimeStatus {
            plugin_id: "observer-usage".into(),
            enabled: true,
            active: true,
            circuit_state: ObserverCircuitState::Closed,
            delivered_events: 2_410,
            queued: 0,
            dropped_events: 0,
            circuit_open_drops: 0,
            ..ObserverRuntimeStatus::default()
        }];
    }
    shell
}

#[core::prelude::v1::test]
fn usage_page_hides_kpi_and_quota_cards_until_usage_plugin_is_enabled() {
    let (mut live, _rx) = LiveMatrix::new_for_test();
    live.usage.status = Some(UsageStatusDto {
        available: false,
        ..UsageStatusDto::default()
    });
    live.provider_quotas = Some(ProviderQuotaResponse {
        fetched_at: 1_700_000_000,
        entries: vec![ProviderQuotaEntry {
            plugin_id: "provider-zenmux".into(),
            provider_id: "zenmux".into(),
            label: "ZenMux".into(),
            status: ProviderQuotaStatus::Ok,
            quota: Some(ProviderQuotaSnapshot {
                display: Some("$18.50".into()),
                ..ProviderQuotaSnapshot::default()
            }),
            ..ProviderQuotaEntry::default()
        }],
    });

    let mut shell = ShellView::new(PageId::Usage, ThemeMode::Light, false);
    shell.live = Some(live);
    let mut target = Offscreen::new(1240.0, 800.0, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::light());
    ctx.frame(&mut target, &mut shell);
    ctx.frame(&mut target, &mut shell);

    let sections = TEST_USAGE_SECTIONS.with(|s| s.borrow().clone());
    assert_eq!(
        sections,
        vec!["empty_state"],
        "zeroed KPI strip and provider quota section must stay hidden when usage plugin is unavailable"
    );
    let button_labels: Vec<String> = ctx
        .accessibility()
        .nodes
        .iter()
        .filter_map(|(_, n)| n.label().map(str::to_string))
        .collect();
    assert!(button_labels.iter().any(|l| l == "前往插件市场安装"));
    assert!(button_labels.iter().any(|l| l == "前往模型供应商查看额度"));
    assert!(!button_labels.iter().any(|l| l == "刷新额度"));
    assert!(!button_labels.iter().any(|l| l == "去模型供应商管理"));

    // Clicking `前往模型供应商查看额度` navigates cleanly to `PageId::Providers`.
    let btn_bounds = ctx
        .accessibility()
        .nodes
        .iter()
        .find(|(_, n)| n.label() == Some("前往模型供应商查看额度"))
        .and_then(|(_, n)| n.bounds())
        .expect("goto providers button bounds");
    let cx = ((btn_bounds.x0 + btn_bounds.x1) * 0.5) as f32;
    let cy = ((btn_bounds.y0 + btn_bounds.y1) * 0.5) as f32;
    ctx.input.pointer = Some((cx, cy));
    ctx.input.pressed = true;
    ctx.input.down = true;
    ctx.frame(&mut target, &mut shell);
    ctx.input.pointer = Some((cx, cy));
    ctx.input.down = false;
    ctx.input.released = true;
    ctx.frame(&mut target, &mut shell);
    assert_eq!(shell.page, PageId::Providers);

    // Once usage plugin IS available, KPI strip + aggregated provider quotas + jump button render.
    shell.page = PageId::Usage;
    if let Some(live) = &mut shell.live {
        live.usage.status = Some(UsageStatusDto {
            available: true,
            ..UsageStatusDto::default()
        });
    }
    ctx.frame(&mut target, &mut shell);
    ctx.frame(&mut target, &mut shell);
    let active_sections = TEST_USAGE_SECTIONS.with(|s| s.borrow().clone());
    assert_eq!(active_sections, vec!["kpi_strip", "provider_quotas"]);
    let active_buttons: Vec<String> = ctx
        .accessibility()
        .nodes
        .iter()
        .filter_map(|(_, n)| n.label().map(str::to_string))
        .collect();
    assert!(active_buttons.iter().any(|l| l == "刷新额度"));
    assert!(active_buttons.iter().any(|l| l == "去模型供应商管理"));
}

#[core::prelude::v1::test]
fn format_quota_window_compact_handles_percent_units_and_partial_windows() {
    let pct_win = ProviderQuotaWindow {
        name: "5 小时窗口".into(),
        used: Some(32.0),
        limit: Some(100.0),
        usage_percent: Some(32.0),
        ..ProviderQuotaWindow::default()
    };
    assert_eq!(
        format_quota_window_compact(&pct_win, Some("%")),
        ("32%".into(), Some("剩余 68%".into()))
    );

    let token_win = ProviderQuotaWindow {
        name: "月度额度".into(),
        used: Some(160.0),
        limit: Some(500.0),
        usage_percent: Some(32.0),
        ..ProviderQuotaWindow::default()
    };
    assert_eq!(
        format_quota_window_compact(&token_win, Some("M Tokens")),
        (
            "32%".into(),
            Some("160 / 500 M Tokens · 剩余 340 M Tokens".into())
        )
    );

    let limit_only = ProviderQuotaWindow {
        name: "月度上限".into(),
        used: None,
        limit: Some(20_000.0),
        usage_percent: None,
        ..ProviderQuotaWindow::default()
    };
    assert_eq!(
        format_quota_window_compact(&limit_only, Some("Flows")),
        ("上限 20000 Flows".into(), None)
    );

    let pct_only = ProviderQuotaWindow {
        name: "周度窗口".into(),
        usage_percent: Some(42.5),
        ..ProviderQuotaWindow::default()
    };
    assert_eq!(
        format_quota_window_compact(&pct_only, None),
        ("42.5%".into(), None)
    );
}

#[core::prelude::v1::test]
fn usage_kpi_billion_scale_and_small_quota_cards_align_without_clipping() {
    let fonts = build_font_set(None, None);
    let maybe_out_dir = std::env::var("ZENPIE_USAGE_VISUAL_OUT_DIR").ok();

    for (w, h, expected_quota_cols, inp, out) in [
        (1560.0, 960.0, 3usize, 12_400_000_000u64, 890_500_000u64),
        (1240.0, 800.0, 2usize, 12_400_000_000u64, 890_500_000u64),
        (960.0, 640.0, 2usize, 123_450_000_000u64, 987_650_000_000u64),
    ] {
        let mut shell = seed_rich_usage_shell(
            ThemeMode::Dark,
            ThemePreset::GraphiteDark,
            AppearanceMode::Dark,
            inp,
            out,
        );
        let palette = Palette::for_preset(ThemePreset::GraphiteDark, AccentPreset::Graphite);
        let mut target = Offscreen::with_fonts(w, h, 1.0, &fonts).expect("offscreen");
        let mut ctx = Context::new(palette_to_cpui_theme(&palette, true));
        ctx.set_locale(cpui::Locale::zh_cn());
        ctx.frame(&mut target, &mut shell);
        ctx.frame(&mut target, &mut shell);

        let bounds = TEST_USAGE_BOUNDS.with(|s| s.borrow().clone());
        let tok_card = bounds["kpi-card-1"];
        let in_rect = bounds["kpi-token-input"];
        let out_rect = bounds["kpi-token-output"];
        assert!(
            in_rect.x >= tok_card.x - 0.5
                && in_rect.x + in_rect.w <= tok_card.x + tok_card.w + 0.5
                && in_rect.y >= tok_card.y - 0.5
                && in_rect.y + in_rect.h <= tok_card.y + tok_card.h + 0.5,
            "input B-scale readout {in_rect:?} escaped KPI card {tok_card:?} at {w}x{h}"
        );
        assert!(
            out_rect.x >= tok_card.x - 0.5
                && out_rect.x + out_rect.w <= tok_card.x + tok_card.w + 0.5
                && out_rect.y >= tok_card.y - 0.5
                && out_rect.y + out_rect.h <= tok_card.y + tok_card.h + 0.5,
            "output M/B-scale readout {out_rect:?} escaped KPI card {tok_card:?} at {w}x{h}"
        );

        let first_row: Vec<Rect> = (0..expected_quota_cols)
            .map(|i| bounds[&format!("quota-card-{i}")])
            .collect();
        let first = first_row[0];
        for (col_idx, &card) in first_row.iter().enumerate().skip(1) {
            assert!(
                (card.y - first.y).abs() <= 0.5,
                "quota card col {col_idx} top-edge drift at {w}x{h}: first={first:?} card={card:?}"
            );
            assert!(
                (card.h - first.h).abs() <= 0.5,
                "quota card col {col_idx} height mismatch at {w}x{h}: first={first:?} card={card:?}"
            );
            assert!(
                (card.w - first.w).abs() <= 0.5,
                "quota card col {col_idx} width mismatch at {w}x{h}: first={first:?} card={card:?}"
            );
            let gap = card.x - (first_row[col_idx - 1].x + first_row[col_idx - 1].w);
            assert!(
                (gap - size::GRID_GAP).abs() <= 1.0,
                "quota card horizontal gap {gap:.2} != {} at {w}x{h}",
                size::GRID_GAP
            );
        }

        if let Some(dir) = &maybe_out_dir
            && (w - 1560.0).abs() < 0.5
        {
            write_offscreen_png(dir, "after-usage-bscale-dark.png", target.snapshot());

            let mut light_shell = seed_rich_usage_shell(
                ThemeMode::Light,
                ThemePreset::GraphiteLight,
                AppearanceMode::Light,
                inp,
                out,
            );
            let light_pal = Palette::for_preset(ThemePreset::GraphiteLight, AccentPreset::Graphite);
            let mut light_target = Offscreen::with_fonts(w, h, 1.0, &fonts).expect("offscreen");
            let mut light_ctx = Context::new(palette_to_cpui_theme(&light_pal, true));
            light_ctx.set_locale(cpui::Locale::zh_cn());
            light_ctx.frame(&mut light_target, &mut light_shell);
            light_ctx.frame(&mut light_target, &mut light_shell);
            write_offscreen_png(dir, "after-usage-bscale-light.png", light_target.snapshot());
        }
    }
}

#[core::prelude::v1::test]
fn usage_kpi_request_note_chunks_never_split_across_lines() {
    let fonts = build_font_set(None, None);
    let maybe_out_dir = std::env::var("ZENPIE_USAGE_VISUAL_OUT_DIR").ok();
    let max_single_line_h = type_scale::CAPTION.2 + 2.0;

    let seed_with_errors = |mode: ThemeMode, preset: ThemePreset, appearance: AppearanceMode| {
        let mut shell =
            seed_rich_usage_shell(mode, preset, appearance, 12_400_000_000, 890_500_000);
        if let Some(summary) = shell.live.as_mut().and_then(|l| l.usage.summary.as_mut()) {
            summary.today_requests = 158;
            summary.inference_requests = 158;
            summary.tool_call_requests = 147;
            summary.mcp_requests = 0;
            summary.error_requests = 100;
        }
        shell
    };

    for (w, h, expect_single_line_req, expected_kpi_cols, shot_name) in [
        (
            1560.0,
            960.0,
            true,
            4usize,
            "kpi-request-notes-1560-dark.png",
        ),
        (
            1240.0,
            800.0,
            false,
            4usize,
            "kpi-request-notes-1240-dark.png",
        ),
        (960.0, 640.0, true, 2usize, "kpi-request-notes-960-dark.png"),
    ] {
        let mut shell = seed_with_errors(
            ThemeMode::Dark,
            ThemePreset::GraphiteDark,
            AppearanceMode::Dark,
        );
        let palette = Palette::for_preset(ThemePreset::GraphiteDark, AccentPreset::Graphite);
        let mut target = Offscreen::with_fonts(w, h, 1.0, &fonts).expect("offscreen");
        let mut ctx = Context::new(palette_to_cpui_theme(&palette, true));
        ctx.set_locale(cpui::Locale::zh_cn());
        ctx.frame(&mut target, &mut shell);
        ctx.frame(&mut target, &mut shell);

        let bounds = TEST_USAGE_BOUNDS.with(|s| s.borrow().clone());

        // Every KPI card in the first row shares top edge and equal stretched height.
        let first_kpi = bounds["kpi-card-0"];
        for col in 1..expected_kpi_cols {
            let card = bounds[&format!("kpi-card-{col}")];
            assert!(
                (card.y - first_kpi.y).abs() <= 0.5,
                "kpi card {col} top-edge drift at {w}x{h}: first={first_kpi:?} card={card:?}"
            );
            assert!(
                (card.h - first_kpi.h).abs() <= 0.5,
                "kpi card {col} height mismatch at {w}x{h}: first={first_kpi:?} card={card:?}"
            );
        }

        // Verify all 4 KPI cards' note chunks remain intact, single-line, contained, and non-overlapping.
        for (card_idx, expected_parts) in [(0usize, 4usize), (1, 2), (2, 2), (3, 2)] {
            let card = bounds[&format!("kpi-card-{card_idx}")];
            let parts: Vec<Rect> = (0..expected_parts)
                .map(|p_idx| {
                    *bounds
                        .get(&format!("kpi-note-{card_idx}-{p_idx}"))
                        .unwrap_or_else(|| {
                            panic!("missing kpi-note-{card_idx}-{p_idx} bound at {w}x{h}")
                        })
                })
                .collect();

            for (p_idx, &rect) in parts.iter().enumerate() {
                assert!(
                    rect.w > 1.0 && rect.h > 1.0,
                    "kpi-note-{card_idx}-{p_idx} collapsed {rect:?} at {w}x{h}"
                );
                assert!(
                    rect.h <= max_single_line_h,
                    "kpi-note-{card_idx}-{p_idx} wrapped internally (h={:.2} > {max_single_line_h:.2}) at {w}x{h}: {rect:?}",
                    rect.h
                );
                assert!(
                    rect.x >= card.x - 0.5
                        && rect.x + rect.w <= card.x + card.w + 0.5
                        && rect.y >= card.y - 0.5
                        && rect.y + rect.h <= card.y + card.h + 0.5,
                    "kpi-note-{card_idx}-{p_idx} {rect:?} escaped card {card:?} at {w}x{h}"
                );
            }

            // Adjacent chunks on the same visual line must not overlap horizontally.
            for pair in parts.windows(2) {
                let (a, b) = (pair[0], pair[1]);
                if (a.y - b.y).abs() < 2.0 {
                    assert!(
                        a.x + a.w <= b.x + 0.5,
                        "kpi card {card_idx} note chunks overlap at {w}x{h}: {a:?} vs {b:?}"
                    );
                }
            }

            if card_idx == 0 {
                let min_top = parts.iter().map(|r| r.y).fold(f32::INFINITY, f32::min);
                let max_bottom = parts
                    .iter()
                    .map(|r| r.y + r.h)
                    .fold(f32::NEG_INFINITY, f32::max);
                if expect_single_line_req {
                    for (p_idx, &rect) in parts.iter().enumerate().skip(1) {
                        assert!(
                            (rect.y - parts[0].y).abs() <= 0.5,
                            "expected single-line `今日请求` notes at {w}x{h}, but chunk {p_idx} wrapped: first={:?} chunk={rect:?}",
                            parts[0]
                        );
                    }
                } else {
                    let max_two_lines_h = 2.0 * type_scale::CAPTION.2 + 4.0;
                    assert!(
                        max_bottom - min_top <= max_two_lines_h,
                        "expected `今日请求` notes to fit within 2 clean lines at {w}x{h}, got span {:.2}px ({parts:?})",
                        max_bottom - min_top
                    );
                }
            }
        }

        if let Some(dir) = &maybe_out_dir {
            write_offscreen_png(dir, shot_name, target.snapshot());
            if (w - 1560.0).abs() < 0.5 {
                let mut light_shell = seed_with_errors(
                    ThemeMode::Light,
                    ThemePreset::GraphiteLight,
                    AppearanceMode::Light,
                );
                let light_pal =
                    Palette::for_preset(ThemePreset::GraphiteLight, AccentPreset::Graphite);
                let mut light_target = Offscreen::with_fonts(w, h, 1.0, &fonts).expect("offscreen");
                let mut light_ctx = Context::new(palette_to_cpui_theme(&light_pal, true));
                light_ctx.set_locale(cpui::Locale::zh_cn());
                light_ctx.frame(&mut light_target, &mut light_shell);
                light_ctx.frame(&mut light_target, &mut light_shell);
                write_offscreen_png(
                    dir,
                    "kpi-request-notes-1560-light.png",
                    light_target.snapshot(),
                );
            }
        }
    }
}
