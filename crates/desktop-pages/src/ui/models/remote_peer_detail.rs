pub use desktop_widgets::ui::models::remote_peer_detail::*;

#[cfg(test)]
mod tests {
    use cpui::{Context, Offscreen, Theme};
    use zenpie_api::{FederationModel, InferenceModelItem, NetworkZone, PeerHealth, PeerInfo};

    use super::resolve_remote_peer_models;
    use crate::shell::PageId;
    use crate::tokens::ThemeMode;
    use crate::ui::ShellView;
    use crate::ui::state::LiveMatrix;

    #[core::prelude::v1::test]
    fn resolve_remote_peer_models_prefers_peer_models_and_falls_back_to_detailed_models() {
        let peer_with_models = PeerInfo {
            id: "cloud-hk".into(),
            name: "香港服务器".into(),
            zone: NetworkZone::External,
            inference_url: "https://hk.example.com".into(),
            enabled: true,
            health: PeerHealth::Online,
            model_count: 2,
            models: vec![
                FederationModel {
                    id: "gpt-5".into(),
                    protocols: vec!["openai_chat".into(), "openai".into()],
                    health: "healthy".into(),
                    upstream_summary: None,
                    reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
                    ..FederationModel::default()
                },
                FederationModel {
                    id: "cloud-hk/claude-sonnet-4".into(),
                    protocols: vec!["anthropic".into()],
                    health: "degraded".into(),
                    upstream_summary: Some("2/3 Key".into()),
                    ..FederationModel::default()
                },
            ],
            ..PeerInfo::default()
        };
        let rows = resolve_remote_peer_models(&peer_with_models, &[]);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].model_id, "gpt-5");
        assert_eq!(rows[0].qualified_id, "cloud-hk/gpt-5");
        assert_eq!(rows[0].protocols, vec!["OpenAI Chat"]);
        assert_eq!(rows[0].reasoning_efforts, vec!["low", "medium", "high"]);
        assert_eq!(rows[1].model_id, "claude-sonnet-4");
        assert_eq!(rows[1].qualified_id, "cloud-hk/claude-sonnet-4");
        assert_eq!(rows[1].protocols, vec!["Anthropic Messages"]);
        assert_eq!(rows[1].health, "degraded");
        assert_eq!(rows[1].upstream_summary.as_deref(), Some("2/3 Key"));

        let legacy_peer = PeerInfo {
            id: "home-nas".into(),
            name: "家里 NAS".into(),
            zone: NetworkZone::Intranet,
            inference_url: "http://192.168.1.50:3625".into(),
            enabled: true,
            health: PeerHealth::Online,
            model_count: 1,
            models: Vec::new(),
            ..PeerInfo::default()
        };
        let detailed = vec![
            InferenceModelItem {
                id: "home-nas/qwen3-coder".into(),
                owned_by: "peer:home-nas".into(),
                protocols: vec!["openai_chat".into()],
                ..InferenceModelItem::default()
            },
            InferenceModelItem {
                id: "other-peer/deepseek".into(),
                owned_by: "peer:other-peer".into(),
                protocols: vec!["openai_chat".into()],
                ..InferenceModelItem::default()
            },
        ];
        let fallback_rows = resolve_remote_peer_models(&legacy_peer, &detailed);
        assert_eq!(fallback_rows.len(), 1);
        assert_eq!(fallback_rows[0].model_id, "qwen3-coder");
        assert_eq!(fallback_rows[0].qualified_id, "home-nas/qwen3-coder");
    }

    #[core::prelude::v1::test]
    fn remote_peer_detail_renders_exposed_models_in_providers_page() {
        let (mut live, _rx) = LiveMatrix::new_for_test();
        live.peers = vec![PeerInfo {
            id: "cloud-hk".into(),
            name: "香港服务器".into(),
            zone: NetworkZone::External,
            inference_url: "https://hk.example.com".into(),
            enabled: true,
            health: PeerHealth::Online,
            latency_ms: Some(28),
            model_count: 2,
            models: vec![
                FederationModel {
                    id: "gpt-5".into(),
                    protocols: vec!["openai_chat".into()],
                    health: "healthy".into(),
                    upstream_summary: None,
                    reasoning_efforts: vec!["low".into(), "high".into()],
                    ..FederationModel::default()
                },
                FederationModel {
                    id: "claude-sonnet-4".into(),
                    protocols: vec!["anthropic".into()],
                    health: "healthy".into(),
                    upstream_summary: None,
                    ..FederationModel::default()
                },
            ],
            ..PeerInfo::default()
        }];

        let mut shell = ShellView::new(PageId::Providers, ThemeMode::Light, false);
        shell.live = Some(live);
        shell.models_ui.selected_group = Some("peer::cloud-hk".into());
        shell.models_ui.provider_modal_open = true;

        let mut off = Offscreen::new(1180.0, 760.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::light());
        ctx.frame(&mut off, &mut shell);
        ctx.frame(&mut off, &mut shell);

        let labels: Vec<String> = ctx
            .accessibility()
            .nodes
            .iter()
            .filter_map(|(_, n)| n.label().or_else(|| n.value()).map(str::to_string))
            .collect();
        assert!(
            labels.iter().any(|l| l.contains("可用模型 (2)")),
            "expected available models heading, got {labels:?}"
        );
        assert!(
            labels.iter().any(|l| l == "gpt-5"),
            "expected gpt-5 model row, got {labels:?}"
        );
        assert!(
            labels.iter().any(|l| l == "cloud-hk/gpt-5"),
            "expected qualified peer model ID, got {labels:?}"
        );
        assert!(
            labels.iter().any(|l| l == "复制模型 ID"),
            "expected copy model ID icon button, got {labels:?}"
        );
        assert!(
            labels.iter().any(|l| l == "claude-sonnet-4"),
            "expected claude-sonnet-4 model row, got {labels:?}"
        );
        assert!(
            labels.iter().any(|l| l == "深度思考"),
            "expected reasoning badge for peer model, got {labels:?}"
        );
        assert!(
            labels.iter().any(|l| l == "low / high"),
            "expected reasoning effort summary pill for peer model, got {labels:?}"
        );
    }
}
