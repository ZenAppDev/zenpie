//! ZenPie 桌面端 UI 基础组件、窗口壳与验收画廊。

pub mod components;
pub mod gallery;
pub mod orrery_hero;
pub mod shell;
pub mod state;

pub use components::{
    AgentChip, AgentChipState, AgentStrip, CheckboxGridCell, CommandPalette, CommandPaletteItem,
    DetailDrawer, FilterInput, KeySegmentState, ListRow, MeterSegments, MeterSize, PageHead,
    PageHeadKv, SegmentItem, SegmentedUnderline, StatusTone, Toast, VernierScaleView, VernierTone,
    ZpButton, ZpButtonSize, ZpButtonVariant, ZpInput, ZpInputVariant,
};
pub use gallery::GalleryView;
pub use shell::{AppShell, AppShellOptions, NavBadges, NavTab, bind_shell_keys};
