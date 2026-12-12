//! ZenPie 桌面端 UI 基础组件、窗口壳与验收画廊。

pub mod capabilities;
pub mod components;
pub mod gallery;
pub mod models;
pub mod orrery_hero;
pub mod plugins_view;
pub mod runtime_console;
pub mod shell;
pub mod state;
mod state_capabilities;
mod state_drift;
mod state_models;
mod state_navigation;
mod state_system;
mod state_workbench;
pub mod sync_modal;
pub mod system_drawer;
pub mod workbench;

pub use capabilities::{CapabilitiesView, CapabilityFilter, bind_capabilities_keys};
pub use components::{
    AgentChip, AgentChipState, AgentStrip, CheckboxGridCell, CommandPalette, CommandPaletteItem,
    DetailDrawer, FilterInput, KeySegmentState, ListRow, MeterSegments, MeterSize,
    OverflowTooltipText, PageHead, PageHeadKv, ScrollEdgeFade, SegmentItem, SegmentedUnderline,
    StatusTone, Toast, VernierScaleView, VernierTone, ZpButton, ZpButtonSize, ZpButtonVariant,
    ZpCheckbox, ZpInput, ZpInputVariant, compact_latency_ms, compact_tps_label,
    format_hms_with_offset, format_local_hms, format_storage_bytes, render_overflow_tooltip_text,
    scroll_edge_fade_visibility, smart_truncate_path, strip_model_display_noise,
    truncate_chars_safe, truncate_sha_safe,
};
pub use gallery::GalleryView;
pub use models::{ModelsView, bind_models_keys};
pub use orrery_hero::{OrreryCallRecord, OrreryHeroEvent, OrreryHeroView};
pub use plugins_view::{PluginsFilter, PluginsView, bind_plugins_keys};
pub use runtime_console::{RuntimeConsoleView, bind_runtime_console_keys};
pub use shell::{AppShell, AppShellOptions, NavBadges, NavTab, bind_shell_keys, parse_orrery_pose};
pub use state::{
    CustomProviderDraft, DesktopModel, DesktopStore, DirtyAgentSummary, IntakeDraftState,
    IntakeTab, LastAppliedSyncNotice, NavReturnContext, OAuthFlowStage, OAuthFlowState,
    RuntimeConsoleTab, StoreEvent, StoreMode, SystemSection, TraceFilter,
};
pub use state_navigation::GLOBAL_RULES_CAPABILITY_ID;
pub use sync_modal::SyncDiffModal;
pub use system_drawer::SystemDrawerView;
pub use workbench::{ToolCategoryFilter, WorkbenchView, bind_workbench_keys};
