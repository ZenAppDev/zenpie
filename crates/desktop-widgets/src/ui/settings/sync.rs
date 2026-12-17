use zenpie_api::{SyncConfigDto, SyncConflictItem};
use crate::ui::settings::sync::sheets::SyncSheetsState;
use crate::session::Command;

pub const SYNC_PAGE_STATE_KEY: &str = "settings-sync-page-state";

#[derive(Debug, Default)]
pub struct SyncPageState {
    pub sheets: SyncSheetsState,
    pub reveal_generated_key: bool,
}


#[derive(Default)]
pub struct SyncCardActions {
    pub open_config_sheet: Option<(SyncConfigDto, bool)>,
    pub open_snapshot_sheet: bool,
    pub open_conflict_item: Option<SyncConflictItem>,
    pub update_cfg: Option<SyncConfigDto>,
    pub copy_phrase: Option<String>,
    pub clear_generated_key: bool,
    pub goto_agents_md: bool,
    pub goto_plugins: bool,
    pub goto_sync_plugin: bool,
    pub goto_agents: bool,
    pub sync_cmd: Option<Command>,
}

pub mod sheets;
pub mod conflicts;
