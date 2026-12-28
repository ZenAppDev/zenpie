pub const TEXT_SCALE_STEPS: [f32; 5] = [0.90, 1.00, 1.10, 1.15, 1.25];

pub const DEFAULT_TEXT_SCALE: f32 = 1.0;

pub const MIN_TEXT_SCALE: f32 = 0.90;

pub const MAX_TEXT_SCALE: f32 = 1.25;

pub fn clamp_text_scale(scale: f32) -> f32 {
    if !scale.is_finite() {
        return DEFAULT_TEXT_SCALE;
    }
    scale.clamp(MIN_TEXT_SCALE, MAX_TEXT_SCALE)
}

pub fn step_text_scale(current: f32, delta: i8) -> f32 {
    let clamped = clamp_text_scale(current);
    let nearest = TEXT_SCALE_STEPS
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| (*a - clamped).abs().total_cmp(&(*b - clamped).abs()))
        .map_or(1, |(i, _)| i);
    let next = if delta > 0 {
        (nearest + 1).min(TEXT_SCALE_STEPS.len() - 1)
    } else if delta < 0 {
        nearest.saturating_sub(1)
    } else {
        nearest
    };
    TEXT_SCALE_STEPS[next]
}

pub fn format_text_scale(scale: f32) -> String {
    format!("{}%", (clamp_text_scale(scale) * 100.0).round() as u32)
}

pub mod size {
    pub const TOPBAR_H: f32 = 52.0;

    pub const SIDEBAR_W: f32 = 240.0;

    pub const SIDEBAR_COLLAPSED_W: f32 = 72.0;

    pub const COLLAPSE_BELOW: f32 = 1080.0;

    pub const MIN_WINDOW: (f32, f32) = (960.0, 640.0);

    pub const DEFAULT_WINDOW: (f32, f32) = (1560.0, 960.0);

    pub const MACOS_TRAFFIC_LIGHTS: f32 = 76.0;

    pub const COMMAND_BAR_W: (f32, f32) = (340.0, 440.0);

    pub const TRACK_RADIUS: f32 = 10.0;

    pub const CONTROL_RADIUS: f32 = 7.0;

    pub const COMPACT_TRACK_RADIUS: f32 = 8.0;

    pub const COMPACT_CONTROL_RADIUS: f32 = 5.0;

    pub const TRACK_PADDING: f32 = 3.0;

    pub const CARD_RADIUS: f32 = 12.0;

    pub const DIALOG_RADIUS: f32 = 20.0;

    pub const SHEET_RADIUS: f32 = 16.0;

    pub const REMOTE_SHEET_W: f32 = 480.0;

    pub const WORKSPACE_POPOVER_W: f32 = 280.0;

    pub const REMOTE_BANNER_H: f32 = 28.0;

    pub const CONTENT_MAX_W: f32 = 1280.0;

    pub const SETTINGS_MAX_W: f32 = 920.0;

    pub const CONTENT_PAD: (f32, f32) = (24.0, 28.0);

    pub const GRID_GAP: f32 = 16.0;

    pub const MIN_CARD_W: f32 = 260.0;

    pub const MODAL_COMPACT_W: f32 = 480.0;

    pub const MODAL_STANDARD_W: f32 = 560.0;

    pub const MODAL_WIDE_W: f32 = 640.0;

    pub const MODAL_DETAIL_W: f32 = 720.0;
}

pub mod type_scale {
    pub const H1: (f32, u16, f32) = (22.0, 600, 30.0);

    pub const BODY: (f32, u16, f32) = (13.5, 400, 20.0);

    pub const GROUP: (f32, u16, f32) = (15.0, 600, 22.0);

    pub const SUB: (f32, u16, f32) = (13.0, 400, 19.0);

    pub const CAPTION: (f32, u16, f32) = (12.0, 400, 17.0);

    pub const CODE: (f32, u16, f32) = (12.0, 400, 18.0);

    pub const METRIC: (f32, u16, f32) = (24.0, 600, 30.0);
}

pub const fn grid_columns(window_width: f32) -> usize {
    if window_width >= 1280.0 { 3 } else { 2 }
}

pub const fn sidebar_collapsed(window_width: f32) -> bool {
    window_width < size::COLLAPSE_BELOW
}
