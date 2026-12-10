//! ZenPie 桌面端 UI 基础组件、窗口壳与验收画廊。

pub mod capabilities;
pub mod components;
pub mod gallery;
pub mod models;
pub mod orrery_hero;
pub mod shell;
pub mod state;
pub mod sync_modal;
pub mod system_drawer;
pub mod workbench;

pub use capabilities::{CapabilitiesView, CapabilityFilter, bind_capabilities_keys};
pub use components::{
    AgentChip, AgentChipState, AgentStrip, CheckboxGridCell, CommandPalette, CommandPaletteItem,
    DetailDrawer, FilterInput, KeySegmentState, ListRow, MeterSegments, MeterSize, PageHead,
    PageHeadKv, SegmentItem, SegmentedUnderline, StatusTone, Toast, VernierScaleView, VernierTone,
    ZpButton, ZpButtonSize, ZpButtonVariant, ZpCheckbox, ZpInput, ZpInputVariant,
};
pub use gallery::GalleryView;
pub use models::{ModelsView, bind_models_keys};
pub use orrery_hero::{OrreryCallRecord, OrreryHeroEvent, OrreryHeroView};
pub use shell::{AppShell, AppShellOptions, NavBadges, NavTab, bind_shell_keys, parse_orrery_pose};
pub use state::{DesktopModel, DesktopStore, StoreEvent, StoreMode, SystemSection};
pub use sync_modal::SyncDiffModal;
pub use system_drawer::SystemDrawerView;
pub use workbench::{ToolCategoryFilter, WorkbenchView, bind_workbench_keys};
