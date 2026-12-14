//! Declarative local-client credential import confirmation panel inside `login_sheet`.

use cpui::Ui;

use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, c_alpha, label, mono_text, pointer_on_hover, state_layer_hover, weight,
};
use crate::ui::key_sheet::field_label;
use crate::ui::models::local_import::ProbedLocalImport;

pub(super) struct LocalImportViewMut<'a> {
    pub(super) selected_source: &'a mut usize,
    pub(super) label_text: &'a mut String,
    pub(super) manual_text: &'a mut String,
    pub(super) error: &'a mut Option<String>,
}

pub(super) fn render_local_import_section(
    ui: &mut Ui<'_>,
    p: &Palette,
    instructions: Option<&str>,
    local: &ProbedLocalImport,
    state: LocalImportViewMut<'_>,
) {
    if let Some(inst) = instructions {
        label(ui, type_scale::SUB, p.text_secondary, inst);
    }
    let hover_bg = state_layer_hover(p, false);
    ui.column().w_fill().gap(8.0).children(|ui| {
        for (idx, src) in local.sources.iter().enumerate() {
            let detected = src.is_detected();
            let selected = idx == *state.selected_source && detected;
            let border_col = if selected {
                c(p.accent)
            } else {
                c_alpha(p.border_strong, 0.7)
            };
            let bg_col = if selected {
                c_alpha(p.accent, 0.08)
            } else {
                c(p.surface_container_low)
            };
            let (_, resp) = ui
                .column()
                .w_fill()
                .p(11.0)
                .gap(4.0)
                .rounded(size::CARD_RADIUS)
                .bg(bg_col)
                .border(1.0, border_col)
                .when(detected && !selected, |r| r.hover(|h| h.bg(hover_bg)))
                .children_with_response(|ui| {
                    ui.row()
                        .w_fill()
                        .items_center()
                        .justify_between()
                        .gap(8.0)
                        .children(|ui| {
                            label(
                                ui,
                                type_scale::SUB,
                                if detected {
                                    p.text_primary
                                } else {
                                    p.text_secondary
                                },
                                &src.label,
                            )
                            .font_weight(weight(600));
                            label(
                                ui,
                                type_scale::CAPTION,
                                if detected { p.ok } else { p.text_tertiary },
                                if selected {
                                    "已选中"
                                } else if detected {
                                    "已检测到"
                                } else {
                                    "未找到"
                                },
                            )
                            .font_weight(weight(600));
                        });
                    mono_text(ui, p.text_secondary, src.display_path()).selectable();
                    label(
                        ui,
                        type_scale::CAPTION,
                        p.text_tertiary,
                        src.read_scope_hint(),
                    );
                });
            if detected {
                pointer_on_hover(ui, &resp);
                if resp.clicked() {
                    *state.selected_source = idx;
                    *state.error = None;
                }
            }
        }
    });
    label(
        ui,
        type_scale::CAPTION,
        p.text_secondary,
        "安全提示：仅在点击确认后读取上方本机文件；导入后由当前网关独立保存与续期，若上游轮换刷新令牌，原客户端可能需要重新登录。",
    );
    field_label(ui, p, "账号备注", Some("留空自动使用账号邮箱"));
    ui.text_input(state.label_text)
        .placeholder("账号备注（留空自动使用账号邮箱）")
        .w_fill();
    if local.allow_manual_paste {
        field_label(
            ui,
            p,
            "或手动粘贴凭据 JSON（选填）",
            Some("支持直接粘贴单个或多个 JSON 文件内容"),
        );
        ui.textarea(state.manual_text)
            .multiline(3)
            .placeholder("若本机未检测到或需跨机导入，可在此粘贴凭据 JSON")
            .w_fill();
    }
}
