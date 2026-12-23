pub use desktop_widgets::ui::models::models_tab::*;

#[cfg(test)]
mod tests {
    use cpui::{Context, Offscreen, Theme};
    use serde_json::json;
    use zenpie_api::{
        ProviderCapabilityInfo, ProviderModelFetchStatus, ProviderModelItem, ProviderModelsEntry,
        ProviderModelsResponse, RouterStatus,
    };

    use super::ProviderModelsTabState;
    use crate::session::Command;
    use crate::shell::PageId;
    use crate::tokens::ThemeMode;
    use crate::ui::ShellView;
    use crate::ui::models::ProviderDetailTab;
    use crate::ui::models::capabilities::ModelCapabilityFilter;
    use crate::ui::state::LiveMatrix;

    fn sample_models() -> Vec<ProviderModelItem> {
        vec![
            ProviderModelItem {
                id: "o3-reasoner".into(),
                name: "o3 Reasoner".into(),
                reasoning_efforts: vec!["high".into()],
                capabilities: Some(json!({ "reasoning": true })),
                enabled: true,
                ..ProviderModelItem::default()
            },
            ProviderModelItem {
                id: "o4-mini".into(),
                name: "o4 Mini".into(),
                reasoning_efforts: vec!["medium".into()],
                capabilities: Some(json!({ "reasoning": true })),
                enabled: false,
                ..ProviderModelItem::default()
            },
            ProviderModelItem {
                id: "gpt-4.1".into(),
                name: "GPT-4.1".into(),
                enabled: true,
                ..ProviderModelItem::default()
            },
            ProviderModelItem {
                id: "gpt-4o-mini".into(),
                name: "GPT-4o Mini".into(),
                enabled: false,
                ..ProviderModelItem::default()
            },
        ]
    }

    fn click_label(ctx: &mut Context, off: &mut Offscreen, shell: &mut ShellView, label: &str) {
        let bounds = ctx
            .accessibility()
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some(label))
            .and_then(|(_, n)| n.bounds())
            .unwrap_or_else(|| panic!("expected accessibility node with label {label:?}"));
        let cx = ((bounds.x0 + bounds.x1) * 0.5) as f32;
        let cy = ((bounds.y0 + bounds.y1) * 0.5) as f32;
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
    }

    #[core::prelude::v1::test]
    fn batch_toggle_handles_all_filtered_and_only_enabled_views() {
        let models = sample_models();
        let mut st = ProviderModelsTabState {
            enabled_set: ["o3-reasoner".into(), "gpt-4.1".into()].into(),
            cap_filter: ModelCapabilityFilter::Reasoning,
            ..ProviderModelsTabState::default()
        };

        assert!(st.apply_batch_enabled(&models, true));
        assert!(st.enabled_set.contains("o3-reasoner"));
        assert!(st.enabled_set.contains("o4-mini"));
        assert!(!st.enabled_set.contains("gpt-4o-mini"));
        assert!(!st.apply_batch_enabled(&models, true));

        assert!(st.apply_batch_enabled(&models, false));
        assert!(!st.enabled_set.contains("o3-reasoner"));
        assert!(!st.enabled_set.contains("o4-mini"));
        assert!(st.enabled_set.contains("gpt-4.1"));

        st.cap_filter = ModelCapabilityFilter::All;
        st.only_enabled = true;
        assert!(st.apply_batch_enabled(&models, true));
        assert_eq!(st.enabled_set.len(), models.len());
        assert!(st.apply_batch_enabled(&models, false));
        assert!(st.enabled_set.is_empty());
    }

    #[core::prelude::v1::test]
    fn batch_actions_dropdown_renders_on_filter_row_right_and_dispatches_updates() {
        let (mut live, mut rx) = LiveMatrix::new_for_test();
        live.router_status = Some(RouterStatus {
            plugin_id: Some("router-core".into()),
            ..RouterStatus::default()
        });
        live.provider_capabilities = vec![ProviderCapabilityInfo {
            plugin_id: "provider-openai".into(),
            plugin_name: "OpenAI".into(),
            provider_id: "openai-main".into(),
            name: "OpenAI".into(),
            auth: vec!["api_key".into()],
            protocols: vec!["openai_chat".into()],
            ..ProviderCapabilityInfo::default()
        }];
        live.provider_models = ProviderModelsResponse {
            providers: vec![ProviderModelsEntry {
                plugin_id: "provider-openai".into(),
                provider_id: "openai-main".into(),
                label: "OpenAI".into(),
                pool: "openai-main".into(),
                status: ProviderModelFetchStatus::Ok,
                selection_mode: "allowlist".into(),
                models: sample_models(),
                ..ProviderModelsEntry::default()
            }],
            ..ProviderModelsResponse::default()
        };

        let mut shell = ShellView::new(PageId::Providers, ThemeMode::Light, true);
        shell.live = Some(live);
        shell.models_ui.selected_group = Some("provider-openai".into());
        shell.models_ui.provider_modal_open = true;
        shell.models_ui.provider_tab = ProviderDetailTab::Models;

        let mut off = Offscreen::new(1280.0, 820.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::light());
        ctx.frame(&mut off, &mut shell);
        ctx.frame(&mut off, &mut shell);

        let chip_bounds = ctx
            .accessibility()
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some("联网搜索") || n.value() == Some("联网搜索"))
            .and_then(|(_, n)| n.bounds())
            .expect("联网搜索 chip bounds");
        let batch_bounds = ctx
            .accessibility()
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some("批量操作 ▾"))
            .and_then(|(_, n)| n.bounds())
            .expect("批量操作 ▾ button bounds");
        assert!(
            batch_bounds.x0 > chip_bounds.x1,
            "batch dropdown must be to the right of filter chips: {batch_bounds:?} vs {chip_bounds:?}"
        );
        assert!(
            ((batch_bounds.y0 + batch_bounds.y1) * 0.5 - (chip_bounds.y0 + chip_bounds.y1) * 0.5)
                .abs()
                <= 6.0,
            "batch dropdown must align on the filter chip row: {batch_bounds:?} vs {chip_bounds:?}"
        );

        click_label(&mut ctx, &mut off, &mut shell, "批量操作 ▾");
        click_label(&mut ctx, &mut off, &mut shell, "全部启用");
        let enable_req = std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|cmd| match cmd {
                Command::UpdateProviderModelsSelection(req) => Some(req),
                _ => None,
            })
            .last()
            .expect("clicking 全部启用 must dispatch UpdateProviderModelsSelection");
        assert_eq!(enable_req.enabled.len(), 4);

        click_label(&mut ctx, &mut off, &mut shell, "批量操作 ▾");
        click_label(&mut ctx, &mut off, &mut shell, "全部停用");
        let disable_req = std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|cmd| match cmd {
                Command::UpdateProviderModelsSelection(req) => Some(req),
                _ => None,
            })
            .last()
            .expect("clicking 全部停用 must dispatch UpdateProviderModelsSelection");
        assert!(
            disable_req.enabled.is_empty(),
            "clicking 全部停用 must disable all models: {disable_req:?}"
        );
    }

    #[core::prelude::v1::test]
    fn provider_models_tab_works_without_router_plugin_installed() {
        let (mut live, mut rx) = LiveMatrix::new_for_test();
        live.router_status = Some(RouterStatus::default());
        live.local_plugins = Some(crate::plugins::LocalPluginsSnapshot::default());
        live.provider_capabilities = vec![ProviderCapabilityInfo {
            plugin_id: "provider-openai".into(),
            plugin_name: "OpenAI".into(),
            provider_id: "openai-main".into(),
            name: "OpenAI".into(),
            auth: vec!["api_key".into()],
            protocols: vec!["openai_chat".into()],
            ..ProviderCapabilityInfo::default()
        }];
        live.provider_models = ProviderModelsResponse {
            providers: vec![ProviderModelsEntry {
                plugin_id: "provider-openai".into(),
                provider_id: "openai-main".into(),
                label: "OpenAI".into(),
                pool: "openai-main".into(),
                status: ProviderModelFetchStatus::Ok,
                selection_mode: "allowlist".into(),
                models: sample_models(),
                ..ProviderModelsEntry::default()
            }],
            ..ProviderModelsResponse::default()
        };

        let mut shell = ShellView::new(PageId::Providers, ThemeMode::Light, true);
        shell.live = Some(live);
        shell.models_ui.selected_group = Some("provider-openai".into());
        shell.models_ui.provider_modal_open = true;
        shell.models_ui.provider_tab = ProviderDetailTab::Models;

        let mut off = Offscreen::new(1280.0, 820.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::light());
        ctx.frame(&mut off, &mut shell);
        ctx.frame(&mut off, &mut shell);

        let all_texts: Vec<String> = ctx
            .accessibility()
            .nodes
            .iter()
            .filter_map(|(_, n)| n.label().or_else(|| n.value()).map(ToString::to_string))
            .collect();
        assert!(
            !all_texts.iter().any(|t| t.contains("已锁定")),
            "provider models must NOT be locked without Slot::Router: {all_texts:?}"
        );

        click_label(&mut ctx, &mut off, &mut shell, "批量操作 ▾");
        click_label(&mut ctx, &mut off, &mut shell, "全部启用");
        let req = std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|cmd| match cmd {
                Command::UpdateProviderModelsSelection(req) => Some(req),
                _ => None,
            })
            .last()
            .expect("batch enable without Slot::Router must still persist model_visibility");
        assert_eq!(req.enabled.len(), 4);
    }
}
