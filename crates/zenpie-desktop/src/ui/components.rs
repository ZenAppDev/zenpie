//! ZenPie 基础 UI 组件库（严格对齐 `DESIGN.md` Components 节）。
//!
//! 硬约束：
//! - 不出现裸 hex/rgb 字面量，所有色值与尺寸均从 `crate::theme::zp_tokens(cx)` 读取；
//! - 按钮保持原生桌面默认箭头光标，不使用手型光标；
//! - 列表与循环元素必须使用业务域稳定 `ElementId`；
//! - 严禁 `unsafe` 与 `.unwrap()`。

mod button_input;
mod checkbox;
mod drawer_palette;
mod format;
mod header_tabs;
mod list_meter;
mod motion;
mod overflow_fade;
mod vernier_agent;

#[cfg(test)]
mod tests_render_interaction;
#[cfg(test)]
mod tests_render_widgets;
#[cfg(test)]
mod tests_unit;

pub use button_input::{
    FilterInput, ZpButton, ZpButtonSize, ZpButtonVariant, ZpInput, ZpInputVariant,
};
pub use checkbox::{CheckboxGridCell, ZpCheckbox};
pub use drawer_palette::{CommandPalette, CommandPaletteItem, DetailDrawer, Toast};
pub use format::{
    compact_latency_ms, compact_tps_label, format_hms_with_offset, format_local_hms,
    format_storage_bytes, smart_truncate_path, strip_model_display_noise, truncate_chars_safe,
    truncate_sha_safe,
};
pub use header_tabs::{PageHead, PageHeadKv, SegmentItem, SegmentedUnderline};
pub use list_meter::{
    DrawerSummary, KeySegmentState, ListRow, MeterSegments, MeterSize, SectionLabel, SettingRow,
};
pub use motion::StatusTone;
pub(crate) use motion::{
    LeadingOpacitySpec, POPOVER_SLIDE_OFFSET_PX, blend_event_lit_color, event_lit_alpha,
    responsive_drawer_width, sample_leading_opacity, scale_shadows, smooth_hover_progress,
    smooth_lerp_hsla, use_smooth_hover, use_smooth_hover_with_motion, zp_tooltip_delay,
    zp_tooltip_mark_left, zp_tooltip_mark_shown, zp_tooltip_suppress,
};
#[cfg(test)]
use motion::{concentric_inner_radius, opacity_leads_motion, tactile_pop_easing};
pub use overflow_fade::{
    OverflowTooltipText, ScrollEdgeFade, render_overflow_tooltip_text, scroll_edge_fade_visibility,
};
pub use vernier_agent::{
    AgentChip, AgentChipState, AgentStrip, MAX_VISIBLE_AGENT_CHIPS, VernierScaleView, VernierTone,
};
#[cfg(test)]
use vernier_agent::{agent_chip_tooltip, vernier_scale_tip_index};
