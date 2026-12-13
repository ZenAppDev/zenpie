//! Offscreen CPUI geometry regression tests for equal-height card grid alignment (Task 2).
//!
//! Asserts that multi-column card grids built with `ui.grid_cols(cols).w_fill().items_stretch()`
//! align same-row cards strictly along their top edge (`rect.y` delta <= 0.5px), bottom edge /
//! height (`rect.h` delta <= 0.5px), and column width (`rect.w` delta <= 0.5px) even when sibling
//! cards contain drastically different amounts of text and badges.

use std::collections::BTreeMap;

use cpui::{App, Context, Locale, Offscreen, Rect, Ui};
use zenpie_api::{RegistryEntryInfo, RegistrySlot, SourceSyncInfo};
use zenpie_desktop::plugins::{
    CatalogPluginRow, LocalPluginsSnapshot, PluginHost, RemoteCatalogSnapshot,
};
use zenpie_desktop::shell::{PageId, PluginCategory, PluginSection};
use zenpie_desktop::tokens::{AccentPreset, Palette, ThemeMode, ThemePreset, size};
use zenpie_desktop::ui::{ShellView, build_font_set, palette_to_cpui_theme};

struct SyntheticGridApp {
    rects: Vec<Rect>,
}

impl App for SyntheticGridApp {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        self.rects.clear();
        let bodies = [
            "简短一行。",
            "这是一段很长的多行卡片内容，用于模拟真实技能或 MCP 发现卡片中标题、标签、仓库来源以及较长中文描述共同撑开卡片高度的场景，确保同一行里的其余短卡片能够自动等高拉伸而不是垂直居中错落排布。",
            "中等长度的两行描述，测试同排拉伸对齐。",
            "第二行第一张卡：包含更多说明文字、权限标签以及版本信息，故意比同一行的第二张与第三张卡高出很多，以验证第二行也同样严格齐平。",
            "短卡。",
            "第二行第三张卡，中等描述内容。",
        ];

        ui.column().w_fill().p(24.0).children(|ui| {
            ui.grid_cols(3)
                .w_fill()
                .gap(size::GRID_GAP)
                .items_stretch()
                .children(|ui| {
                    for (idx, body) in bodies.iter().enumerate() {
                        let (_, resp) = ui.key(format!("synthetic-card-{idx}"), |ui| {
                            ui.column()
                                .w_fill()
                                .p(16.0)
                                .gap(10.0)
                                .rounded(size::CARD_RADIUS)
                                .justify_between()
                                .children_with_response(|ui| {
                                    ui.column().w_fill().gap(6.0).children(|ui| {
                                        ui.text(format!("卡片 #{idx}"))
                                            .text_size(15.0)
                                            .line_height(21.0);
                                        ui.text(*body).text_size(13.0).line_height(19.0);
                                    });
                                    ui.text("底部操作区").text_size(12.0).line_height(16.0);
                                })
                        });
                        self.rects.push(resp.rect());
                    }
                });
        });
    }
}

fn assert_grid_rows_aligned(rects: &[Rect], cols: usize, context: &str) {
    assert!(
        rects.len() >= cols,
        "{context}: expected at least {cols} cards, got {}",
        rects.len()
    );
    let mut rows: Vec<Vec<Rect>> = Vec::new();
    for &rect in rects {
        assert!(
            rect.w > 100.0 && rect.h > 40.0,
            "{context}: degenerate card bounds {rect:?}"
        );
        if let Some(row) = rows.iter_mut().find(|r| (r[0].y - rect.y).abs() <= 24.0) {
            row.push(rect);
        } else {
            rows.push(vec![rect]);
        }
    }
    rows.sort_by(|a, b| a[0].y.total_cmp(&b[0].y));
    for (row_idx, row) in rows.iter_mut().enumerate() {
        row.sort_by(|a, b| a.x.total_cmp(&b.x));
        let first = row[0];
        for (col_idx, &card) in row.iter().enumerate().skip(1) {
            assert!(
                (card.y - first.y).abs() <= 0.5,
                "{context}: row {row_idx} col {col_idx} top-edge drift: first={first:?} card={card:?}"
            );
            assert!(
                (card.h - first.h).abs() <= 0.5,
                "{context}: row {row_idx} col {col_idx} height mismatch: first={first:?} card={card:?}"
            );
            assert!(
                (card.w - first.w).abs() <= 0.5,
                "{context}: row {row_idx} col {col_idx} width mismatch: first={first:?} card={card:?}"
            );
            let prev = row[col_idx - 1];
            let gap = card.x - (prev.x + prev.w);
            assert!(
                (gap - size::GRID_GAP).abs() <= 1.0,
                "{context}: row {row_idx} col {col_idx} horizontal gap {gap:.2} != {}",
                size::GRID_GAP
            );
        }
    }
    for pair in rows.windows(2) {
        let top_row = pair[0][0];
        let next_row = pair[1][0];
        let v_gap = next_row.y - (top_row.y + top_row.h);
        assert!(
            (v_gap - size::GRID_GAP).abs() <= 1.0,
            "{context}: vertical row gap {v_gap:.2} != {} (top={top_row:?}, next={next_row:?})",
            size::GRID_GAP
        );
    }
}

#[core::prelude::v1::test]
fn grid_cols_stretch_aligns_uneven_cards_within_half_pixel() {
    let fonts = build_font_set(None, None);
    let palette = Palette::for_preset(ThemePreset::GraphiteLight, AccentPreset::Graphite);
    let mut target =
        Offscreen::with_fonts(size::DEFAULT_WINDOW.0, size::DEFAULT_WINDOW.1, 1.0, &fonts)
            .expect("offscreen");
    let mut ctx = Context::new(palette_to_cpui_theme(&palette, true));
    ctx.set_locale(Locale::zh_cn());

    let mut app = SyntheticGridApp { rects: Vec::new() };
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);

    assert_eq!(app.rects.len(), 6);
    assert_grid_rows_aligned(&app.rects, 3, "synthetic 3-col grid");
}

fn catalog_row(
    id: &str,
    name: &str,
    description: &str,
    slot: &str,
    source_id: &str,
    is_new: bool,
) -> CatalogPluginRow {
    CatalogPluginRow {
        source_id: source_id.into(),
        entry: RegistryEntryInfo {
            id: id.into(),
            name: name.into(),
            description: description.into(),
            path: format!("plugins/{id}"),
            version: "1.0.0".into(),
            tag: format!("{id}-v1.0.0"),
            abi_version: "1.0".into(),
            kind: "wasm".into(),
            targets: vec!["*".into()],
            slots: vec![RegistrySlot {
                slot: slot.into(),
                cardinality: if slot == "mcp" || slot == "skills" {
                    "exclusive".into()
                } else {
                    "multi".into()
                },
            }],
            download_url: format!("https://example.com/{id}.zenpie-plugin"),
            sha256: "0".repeat(64),
            published_at: "2026-12-10T00:00:00Z".into(),
            deprecated: None,
            ..RegistryEntryInfo::default()
        },
        host: PluginHost::for_slots(&[slot.to_string()]),
        installed: false,
        new_in_registry: is_new,
        incompatible: None,
    }
}

#[core::prelude::v1::test]
fn marketplace_card_grid_aligns_same_row_cards_at_default_window_size() {
    let fonts = build_font_set(None, None);
    let palette = Palette::for_preset(ThemePreset::GraphiteDark, AccentPreset::Graphite);
    let mut shell = ShellView::new(PageId::Plugins, ThemeMode::Dark, false);
    shell.set_reduce_motion_for_test(true);
    let _tap = shell.connect_plugin_test_tap();

    let items = vec![
        catalog_row(
            "provider-short",
            "短卡",
            "短简介。",
            "provider",
            "official",
            false,
        ),
        catalog_row(
            "provider-long",
            "超长模型供应商插件名称示例",
            "支持多模态对话、推理模型思考预算配置、提示词缓存命中统计以及多密钥自动轮换故障转移的完整企业级模型供应商适配器插件。",
            "provider",
            "official",
            true,
        ),
        catalog_row(
            "agent-med",
            "Claude Code",
            "一键同步模型网关与全局规则。",
            "agent",
            "community-mirror",
            false,
        ),
        catalog_row(
            "tools-long",
            "媒体与文档生成工具套件",
            "集成图片生成、多格式文档解析、语音转写与本地工作区辅助脚本，包含完整状态说明和社区来源标签。",
            "tools",
            "community-hub",
            true,
        ),
        catalog_row(
            "middleware-short",
            "脱敏",
            "自动脱敏。",
            "middleware",
            "official",
            false,
        ),
        catalog_row(
            "observer-med",
            "本地用量记录",
            "统计 Token 用量、缓存读取与延迟分布。",
            "observer",
            "official",
            false,
        ),
    ];
    let ids: Vec<String> = items.iter().map(|i| i.entry.id.clone()).collect();

    let local = LocalPluginsSnapshot {
        installed: Vec::new(),
        exclusive_slots: Vec::new(),
        update_count: 0,
        diagnostics: BTreeMap::new(),
        descriptions: BTreeMap::new(),
        icons: BTreeMap::new(),
    };
    let remote = RemoteCatalogSnapshot {
        catalog: items,
        new_count: 2,
        last_synced_at: Some(1_700_000_000),
        stale: false,
        sources: vec![SourceSyncInfo {
            source: "official".into(),
            outcome: "updated".into(),
            ..SourceSyncInfo::default()
        }],
        icons: BTreeMap::new(),
    };

    shell.seed_plugin_test_state(local, Some(remote));
    shell.open_plugins(PluginSection::Marketplace, PluginCategory::All);

    let mut target =
        Offscreen::with_fonts(size::DEFAULT_WINDOW.0, size::DEFAULT_WINDOW.1, 1.0, &fonts)
            .expect("offscreen");
    let mut ctx = Context::new(palette_to_cpui_theme(&palette, true));
    ctx.set_locale(Locale::zh_cn());
    ctx.frame(&mut target, &mut shell);
    ctx.frame(&mut target, &mut shell);

    let rects: Vec<Rect> = ids
        .iter()
        .map(|id| {
            shell
                .plugin_debug_bounds(&format!("marketplace-card-{id}"))
                .unwrap_or_else(|| panic!("missing marketplace-card-{id} debug bounds"))
        })
        .collect();

    assert_eq!(rects.len(), 6);
    assert_grid_rows_aligned(&rects, 3, "live marketplace 3-col grid");
}
