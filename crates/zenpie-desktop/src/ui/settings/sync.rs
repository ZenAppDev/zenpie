pub mod conflicts;
mod policy_cards;
pub mod sheets;
mod status_card;

use crate::ui::ShellView;
use crate::ui::components::{ContainerDynExt, padded_page, page_header_bar, scroll_column};
use crate::ui::settings::sync::sheets::{SyncDrawerCtx, SyncSheetsState, render_sync_sheets};
use cpui::Ui;
use desktop_model::session::Command;
use desktop_model::shell::{PageId, PluginCategory, PluginSection};
use desktop_model::tokens::size;
use zenpie_api::{SyncConfigDto, SyncConflictItem};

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
    pub sync_cmd: Option<Command>,
}

impl ShellView {
    pub(super) fn live_sync_settings_page(&mut self, ui: &mut Ui<'_>, title: &str, subtitle: &str) {
        let p = self.palette;
        let tx = self.live.as_ref().map(|l| l.tx.clone());
        let reduce_motion = self.reduce_motion();
        let allow_escape = !self.palette_open
            && !self.remote_sheet_open
            && !self.models_ui.key_sheets.has_open_sheet();
        let backend_ui = self
            .live
            .as_ref()
            .and_then(|l| l.sync.as_ref())
            .and_then(|s| s.backend_ui.clone());
        let mut state: SyncPageState =
            ui.local_mut(SYNC_PAGE_STATE_KEY, SyncPageState::default, std::mem::take);
        let mut actions = SyncCardActions::default();

        ui.column().fill().overflow_hidden().show(|ui| {
            padded_page(ui)
                .max_w(size::SETTINGS_MAX_W)
                .gap(16.0)
                .show(|ui| {
                    page_header_bar(ui, &p, title, Some(subtitle), |_| {});
                    scroll_column(ui).gap(16.0).show(|ui| {
                        self.render_sync_multi_device_body(
                            ui,
                            &mut state.reveal_generated_key,
                            &mut actions,
                        );
                    });
                });

            self.apply_sync_card_actions(
                ui,
                &mut state.sheets,
                &mut state.reveal_generated_key,
                actions,
            );

            render_sync_sheets(
                ui,
                &p,
                &mut state.sheets,
                SyncDrawerCtx {
                    tx: tx.as_ref(),
                    reduce_motion,
                    allow_escape,
                    backend_ui: backend_ui.as_deref(),
                },
            );
        });

        ui.local_mut(SYNC_PAGE_STATE_KEY, SyncPageState::default, |slot| {
            *slot = state
        });
    }

    fn render_sync_multi_device_body(
        &self,
        ui: &mut Ui<'_>,
        reveal_key: &mut bool,
        actions: &mut SyncCardActions,
    ) {
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let sync = live.sync.clone().unwrap_or_default();
        let hide = self.hide_accounts();

        if !sync.git_available {
            self.render_sync_uninstalled_card(ui, actions);
            self.render_offline_backup_card(ui, actions);
            return;
        }

        self.render_sync_hero_card(ui, &sync, hide, actions);
        if !sync.conflicts.is_empty() {
            let (cmd, item) = self.render_sync_conflicts_box(ui, &sync.conflicts);
            if cmd.is_some() {
                actions.sync_cmd = cmd;
            }
            if item.is_some() {
                actions.open_conflict_item = item;
            }
        }
        self.render_sync_scope_and_automation_card(ui, &sync, actions);
        self.render_sync_secrets_card(
            ui,
            &sync,
            live.generated_sync_key.as_deref(),
            hide,
            reveal_key,
            actions,
        );
        self.render_offline_backup_card(ui, actions);
    }

    fn apply_sync_card_actions(
        &mut self,
        ui: &mut Ui<'_>,
        sheets: &mut SyncSheetsState,
        reveal_key: &mut bool,
        actions: SyncCardActions,
    ) {
        if let Some((cfg, focus_key)) = actions.open_config_sheet {
            let single = self
                .live
                .as_ref()
                .and_then(|l| l.sync.as_ref())
                .and_then(|s| s.backend_ui.as_deref())
                .is_some_and(|h| !h.supports_owner_repo);
            sheets.open_config(ui, cfg, focus_key, single);
        }
        if actions.open_snapshot_sheet {
            sheets.open_snapshot(ui);
        }
        if let Some(item) = actions.open_conflict_item {
            sheets.open_conflict(ui, item);
        }
        if let Some(phrase) = actions.copy_phrase {
            ui.copy_text(&phrase);
            if let Some(live) = &mut self.live {
                live.message = Some("已复制同步恢复口令到剪贴板".into());
            }
            self.push_toast("已复制同步恢复口令到剪贴板", false);
        }
        if actions.clear_generated_key {
            if let Some(live) = &mut self.live {
                live.generated_sync_key = None;
            }
            *reveal_key = false;
        }
        if actions.goto_agents_md {
            self.goto(PageId::GlobalRules);
        } else if actions.goto_sync_plugin {
            self.open_plugins(PluginSection::Marketplace, PluginCategory::Tools);
        } else if actions.goto_plugins {
            self.open_plugins(PluginSection::Marketplace, PluginCategory::All);
        }
        if let Some(live) = &self.live {
            if let Some(cfg) = actions.update_cfg {
                let _ = live.tx.send(Command::SyncUpdateConfig(cfg));
            }
            if let Some(cmd) = actions.sync_cmd {
                let _ = live.tx.send(cmd);
            }
        }
    }
}
