use crate::ui::plugins::decl_action_form::DeclActionFormState;
use zenpie_api::json::Map;
use zenpie_decl::ActionSpec;

pub struct ThirdPartyPendingAction {
    pub plugin_id: String,
    pub action: ActionSpec,
    pub form: DeclActionFormState,
    pub error: Option<String>,
}

pub fn build_third_party_pending_action(
    plugin_id: String,
    action: ActionSpec,
) -> ThirdPartyPendingAction {
    let form = DeclActionFormState::from_inputs(&action.inputs, &Map::new(), Map::new());
    ThirdPartyPendingAction {
        plugin_id,
        action,
        form,
        error: None,
    }
}

use crate::ui::components::ContainerDynExt;

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_decl::{ActionStyle, StatusTone};

use crate::ui::ShellView;
use crate::ui::components::{
    c, dot, empty_state_card, hairline_h, label, mask_account, mono_text, padded_page,
    page_header_bar, scroll_column, section_divider, status_color, surface_card, weight,
};
use desktop_model::pages::Status;
use desktop_model::session::Command;
use desktop_model::tokens::{Palette, type_scale};

impl ShellView {
    pub(super) fn live_third_party_capability(&mut self, ui: &mut Ui<'_>, plugin: &str) {
        let p = *self.palette();
        let hide_accounts = self.hide_accounts();
        let title = self
            .capabilities
            .iter()
            .find(|c| c.plugin_id == plugin)
            .map(|c| c.label.clone())
            .unwrap_or_else(|| plugin.to_string());

        let Some(live) = self.live.as_ref() else {
            return;
        };

        let describe = live.plugin_ui_cache.get(plugin).cloned();
        let status_view = live
            .plugin_status_views
            .get(plugin)
            .cloned()
            .or_else(|| describe.as_ref().and_then(|d| d.status.clone()));
        let loading = live.plugin_ui_loading.contains(plugin);
        let err = live.plugin_ui_errors.get(plugin).cloned();

        let all_actions = crate::ui::plugins::merged_actions(describe.as_ref());

        let mut refresh_clicked = false;
        let mut invoke_direct: Option<String> = None;
        let mut start_pending: Option<ActionSpec> = None;
        let mut cancel_pending = false;
        let mut confirm_pending = false;

        padded_page(ui).gap(16.0).show(|ui| {
            page_header_bar(ui, &p, &title, None, |ui| {
                if ui.button("刷新").outline().clicked() {
                    refresh_clicked = true;
                }
            });

            scroll_column(ui).gap(16.0).show(|ui| {
                if loading {
                    surface_card(ui, &p).p(20.0).show(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "正在加载扩展界面…");
                    });
                } else if let Some(err_msg) = &err {
                    surface_card(ui, &p).p(20.0).gap(8.0).show(|ui| {
                        label(ui, type_scale::GROUP, p.error, "无法加载扩展信息");
                        label(ui, type_scale::SUB, p.text_secondary, err_msg).w_fill();
                    });
                } else if let Some(view) = &status_view {
                    let overall = match view.tone {
                        StatusTone::Ok => Status::Ok,
                        StatusTone::Warn => Status::Warn,
                        StatusTone::Error => Status::Error,
                        _ => Status::Idle,
                    };
                    surface_card(ui, &p).p(20.0).gap(12.0).show(|ui| {
                        if let Some(summary) =
                            view.summary.as_deref().filter(|s| !s.trim().is_empty())
                        {
                            ui.row().items_center().gap(8.0).show(|ui| {
                                dot(ui, &p, overall);
                                label(ui, type_scale::BODY, p.text_primary, summary)
                                    .font_weight(weight(600));
                            });
                        }
                        for (idx, item) in view.items.iter().enumerate() {
                            let st = match item.tone {
                                StatusTone::Ok => Status::Ok,
                                StatusTone::Warn => Status::Warn,
                                StatusTone::Error => Status::Error,
                                _ => Status::Idle,
                            };
                            let show_dot =
                                !matches!(item.tone, StatusTone::Neutral | StatusTone::Unknown);
                            let val_text = mask_account(&item.value, hide_accounts);
                            let val_color = if show_dot {
                                status_color(&p, st)
                            } else {
                                p.text_primary
                            };
                            if idx > 0 || view.summary.is_some() {
                                hairline_h(ui, &p);
                            }
                            ui.row()
                                .w_fill()
                                .flex_wrap()
                                .items_center()
                                .justify_between()
                                .gap(12.0)
                                .show(|ui| {
                                    label(ui, type_scale::SUB, p.text_secondary, &item.label);
                                    ui.row().min_w(0.0).items_center().gap(6.0).show(|ui| {
                                        if show_dot {
                                            dot(ui, &p, st);
                                        }
                                        if item.mono {
                                            mono_text(ui, val_color, &val_text).selectable();
                                        } else {
                                            label(ui, type_scale::BODY, val_color, &val_text)
                                                .selectable();
                                        }
                                    });
                                });
                        }
                        for notice in &view.notices {
                            if !notice.trim().is_empty() {
                                label(ui, type_scale::SUB, p.warn, notice).w_fill();
                            }
                        }
                    });
                } else {
                    empty_state_card(
                        ui,
                        &p,
                        IconName::Modules,
                        "暂无扩展内容",
                        "点击右上角刷新以读取该扩展的最新状态。",
                        |_| {},
                    );
                }

                if !all_actions.is_empty() {
                    section_divider(ui, &p);
                    surface_card(ui, &p).p(18.0).gap(10.0).show(|ui| {
                        label(ui, type_scale::GROUP, p.text_primary, "可用操作");
                        ui.row().w_fill().flex_wrap().gap(8.0).show(|ui| {
                            for act in &all_actions {
                                let act_label = if act.label.trim().is_empty() {
                                    act.id.as_str()
                                } else {
                                    act.label.as_str()
                                };
                                let btn = ui.button(act_label);
                                let clicked = match act.style {
                                    ActionStyle::Primary => btn.primary().clicked(),
                                    ActionStyle::Danger => btn.danger().clicked(),
                                    ActionStyle::Default | ActionStyle::Unknown | _ => {
                                        btn.outline().clicked()
                                    }
                                };
                                if clicked {
                                    if act.confirm.is_some() || !act.inputs.is_empty() {
                                        start_pending = Some(act.clone());
                                    } else {
                                        invoke_direct = Some(act.id.clone());
                                    }
                                }
                            }
                        });

                        if let Some(pending) = self
                            .matrix_search
                            .third_party_action
                            .as_mut()
                            .filter(|pa| pa.plugin_id == plugin)
                        {
                            let (cancel, confirm) =
                                render_third_party_confirm_panel(ui, &p, pending);
                            cancel_pending = cancel;
                            confirm_pending = confirm;
                        }
                    });
                }
            });
        });

        if refresh_clicked && let Some(live) = &self.live {
            let _ = live.tx.send(Command::LoadPluginUi(plugin.to_string()));
        }
        if let Some(act) = start_pending {
            self.matrix_search.third_party_action =
                Some(build_third_party_pending_action(plugin.to_string(), act));
        } else if let Some(act_id) = invoke_direct {
            self.matrix_search.third_party_action = None;
            if let Some(live) = &self.live {
                let _ = live.tx.send(Command::InvokePluginAction {
                    plugin_id: plugin.to_string(),
                    action_id: act_id,
                    payload: zenpie_api::json::json!({}),
                });
            }
        }
        if cancel_pending {
            self.matrix_search.third_party_action = None;
        }
        if confirm_pending && let Some(pa) = self.matrix_search.third_party_action.as_mut() {
            match pa.form.build_values(&pa.action.inputs) {
                Ok(map) => {
                    let pa = self
                        .matrix_search
                        .third_party_action
                        .take()
                        .expect("checked");
                    if let Some(live) = &self.live {
                        let _ = live.tx.send(Command::InvokePluginAction {
                            plugin_id: pa.plugin_id,
                            action_id: pa.action.id,
                            payload: zenpie_api::json::Value::Object(map),
                        });
                    }
                }
                Err(err) => {
                    pa.error = Some(err);
                }
            }
        }
    }
}

fn render_third_party_confirm_panel(
    ui: &mut Ui<'_>,
    p: &Palette,
    pending: &mut ThirdPartyPendingAction,
) -> (bool, bool) {
    let confirm_msg = pending
        .action
        .confirm
        .clone()
        .unwrap_or_else(|| format!("确认执行「{}」？", pending.action.label));
    let mut cancelled = false;
    let mut confirmed = false;

    ui.column()
        .w_fill()
        .p(12.0)
        .rounded(10.0)
        .bg(c(p.surface_container_high))
        .gap(8.0)
        .show(|ui| {
            label(ui, type_scale::BODY, p.text_primary, &confirm_msg).w_fill();
            if let Some(err) = &pending.error {
                label(ui, type_scale::SUB, p.error, err).w_fill();
            }

            pending
                .form
                .render(ui, p, "tp-act", &pending.action.inputs, false);

            ui.row().w_fill().justify_end().gap(8.0).show(|ui| {
                if ui.button("取消").ghost().clicked() {
                    cancelled = true;
                }
                if ui.button("确认执行").primary().clicked() {
                    confirmed = true;
                }
            });
        });

    (cancelled, confirmed)
}
