use cpui::Ui;
use zenpie_api::KeySummary;
use crate::tokens::{Palette, size};
use crate::ui::components::{
    c, c_alpha,
};

pub fn format_api_key_display(key: &KeySummary) -> (String, Option<&'static str>) {
    let raw = key.label.trim();
    if raw.is_empty() {
        return (key.id.clone(), None);
    }
    if raw == "initial-api" {
        return ("默认通用密钥".to_string(), Some("系统初始"));
    }
    if let Some(agent_slug) = crate::agent_sync::parse_desktop_sync_key_agent(raw) {
        let resolved = crate::agent_labels::resolve_agent_label(agent_slug);
        let name = if resolved.is_empty() {
            agent_slug.to_string()
        } else {
            resolved
        };
        return (format!("{name} 自动接入密钥"), Some("自动同步"));
    }
    (raw.to_string(), None)
}

pub fn outlined_card<'u, 'a>(ui: &'u mut Ui<'a>, p: &Palette) -> cpui::Container<'u, 'a> {
    let bg_alpha = if p.is_translucent() { 0.84 } else { 1.0 };
    ui.column()
        .w_fill()
        .rounded(size::CARD_RADIUS)
        .bg(c_alpha(p.canvas, bg_alpha))
        .border(1.0, c(p.hairline))
}
