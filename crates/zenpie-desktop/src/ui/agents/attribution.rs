use super::{AgentUiAction, with_agents_ui};
use crate::ui::components::ContainerDynExt;
use crate::ui::components::{
    label, modal_footer_bar, modal_header_bar, modal_window_sized, scroll_column,
};
use crate::ui::motion::modal_progress;
use cpui::Ui;
use desktop_model::agent_sync::AgentSyncPolicy;
use desktop_model::tokens::{Palette, type_scale};

#[derive(Clone)]
pub struct AgentAttributionSheetState {
    pub plugin_id: String,
    pub agent_name: String,
    pub policy: AgentSyncPolicy,
    pub enabled: bool,
    pub text: String,
}

pub fn commit_attribution_summary(policy: &AgentSyncPolicy) -> String {
    match policy.commit_attribution.as_deref() {
        None => "默认（Co-Authored-By: Claude）".to_string(),
        Some(text) if text.trim().is_empty() => "已关闭".to_string(),
        Some(text) => text.trim().to_string(),
    }
}

pub fn open_agent_attribution_sheet_state(
    plugin_id: String,
    agent_name: String,
    policy: AgentSyncPolicy,
) {
    let enabled = policy
        .commit_attribution
        .as_deref()
        .is_none_or(|text| !text.trim().is_empty());
    let text = policy
        .commit_attribution
        .clone()
        .unwrap_or_default()
        .trim()
        .to_string();
    with_agents_ui(|s| {
        s.attribution_sheet = Some(AgentAttributionSheetState {
            plugin_id,
            agent_name,
            policy,
            enabled,
            text,
        });
    });
}

pub fn render_agent_attribution_sheet(
    ui: &mut Ui<'_>,
    p: &Palette,
    allow_escape: bool,
    reduce_motion: bool,
    actions: &mut Vec<AgentUiAction>,
) -> bool {
    let is_open = with_agents_ui(|s| s.attribution_sheet.is_some());
    let progress = modal_progress(ui, "agent-attribution-sheet", is_open, reduce_motion);
    if !is_open || progress <= 0.0 {
        return false;
    }
    let Some(mut state) = with_agents_ui(|s| s.attribution_sheet.clone()) else {
        return false;
    };

    let mut close_sheet = false;
    let mut save_policy: Option<AgentSyncPolicy> = None;
    let title = format!("{} 的 Git 提交署名", state.agent_name);
    let subtitle = "控制 Claude Code 写入 Git 提交与 PR 的署名；关闭后不再附带 Co-Authored-By。";

    let modal = modal_window_sized(ui, p, 480.0, 520.0, progress, allow_escape, |ui| {
        if modal_header_bar(ui, p, &title, Some(subtitle)).clicked() {
            close_sheet = true;
        }

        scroll_column(ui)
            .px(20.0)
            .pt(16.0)
            .pb(16.0)
            .gap(12.0)
            .show(|ui| {
                ui.column().w_fill().gap(8.0).show(|ui| {
                    ui.switch(&mut state.enabled, "添加提交署名");
                    label(
                        ui,
                        type_scale::CAPTION,
                        p.text_secondary,
                        "关闭后不再写入任何提交或 PR 署名。",
                    );
                    if state.enabled {
                        ui.text_input(&mut state.text).placeholder(
                            "留空使用 Claude Code 默认署名，或输入自定义提交署名文本",
                        );
                        label(
                            ui,
                            type_scale::CAPTION,
                            p.text_secondary,
                            "自定义文本原样写入 attribution.commit；PR 署名与 Session 链接保持关闭。",
                        );
                    }
                });
            });

        modal_footer_bar(ui, p, |ui| {
            if ui.button("取消").ghost().clicked() {
                close_sheet = true;
            }
            if ui.button("保存").primary().clicked() {
                let mut next = state.policy.clone();
                next.commit_attribution = if state.enabled {
                    let trimmed = state.text.trim();
                    (!trimmed.is_empty()).then(|| trimmed.to_string())
                } else {
                    Some(String::new())
                };
                save_policy = Some(next);
                close_sheet = true;
            }
        });
    });
    if modal.should_close() {
        close_sheet = true;
    }

    if let Some(policy) = save_policy {
        actions.push(AgentUiAction::ApplyPolicy {
            plugin_id: state.plugin_id.clone(),
            policy,
        });
    }

    if close_sheet {
        with_agents_ui(|s| s.attribution_sheet = None);
    } else {
        with_agents_ui(|s| s.attribution_sheet = Some(state));
    }
    true
}
