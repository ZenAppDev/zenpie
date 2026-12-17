
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GatewayTab {
    
    #[default]
    KeysAndRules,
    
    QuickStart,
    
    Pipeline,
}

#[derive(Debug, Clone, Default)]
pub struct GatewayLayoutProbe {
    pub active_tab: GatewayTab,
    pub tab_rects: [Option<cpui::Rect>; 3],
    pub endpoint_strip_rect: Option<cpui::Rect>,
    pub endpoint_identity_rect: Option<cpui::Rect>,
    pub endpoint_addrs_rect: Option<cpui::Rect>,
    pub endpoint_col_rects: [Option<cpui::Rect>; 3],
    pub zone_rules_card_rect: Option<cpui::Rect>,
    pub admin_keys_card_rect: Option<cpui::Rect>,
    pub admin_row_left_rect: Option<cpui::Rect>,
    pub admin_row_right_rect: Option<cpui::Rect>,
    pub quickstart_card_rect: Option<cpui::Rect>,
    pub matrix_card_rect: Option<cpui::Rect>,
    pub policy_card_rect: Option<cpui::Rect>,
}

std::thread_local! {
    pub static LAST_GATEWAY_PROBE: std::cell::RefCell<GatewayLayoutProbe> =
        std::cell::RefCell::new(GatewayLayoutProbe::default());
}
