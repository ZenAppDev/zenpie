pub use desktop_widgets::ui::settings::sync::*;

mod conflicts;
mod policy_cards;
mod status_card;

use crate::session::Command;
use crate::shell::{PageId, PluginCategory, PluginSection};
use crate::ui::ShellView;
use crate::ui::components::{padded_page, page_header_bar, scroll_column};
use cpui::Ui;
use desktop_widgets::ui::settings::sync::sheets::{
    SyncDrawerCtx, SyncSheetsState, render_sync_sheets,
};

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

        ui.column().fill().overflow_hidden().children(|ui| {
            padded_page(ui).gap(16.0).children(|ui| {
                page_header_bar(ui, &p, title, Some(subtitle), |_| {});

                scroll_column(ui).gap(16.0).children(|ui| {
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
            *slot = state;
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
            let (resolve_cmd, inspect_item) = self.render_sync_conflicts_box(ui, &sync.conflicts);
            if let Some(cmd) = resolve_cmd {
                actions.sync_cmd = Some(cmd);
            }
            if let Some(item) = inspect_item {
                actions.open_conflict_item = Some(item);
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
            let single_target = self
                .live
                .as_ref()
                .and_then(|live| live.sync.as_ref())
                .and_then(|sync| sync.backend_ui.as_deref())
                .is_some_and(|hints| !hints.supports_owner_repo);
            sheets.open_config(ui, cfg, focus_key, single_target);
        }
        if actions.open_snapshot_sheet {
            sheets.open_snapshot(ui);
        }
        if let Some(item) = actions.open_conflict_item {
            sheets.open_conflict(ui, item);
        }
        if let Some(cfg) = actions.update_cfg
            && let Some(live) = &self.live
        {
            let _ = live.tx.send(Command::SyncUpdateConfig(cfg));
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
        if let Some(cmd) = actions.sync_cmd
            && let Some(live) = &self.live
        {
            let _ = live.tx.send(cmd);
        }
    }
}

#[cfg(test)]
mod tests {
    use cpui::{Context, Offscreen, Theme};
    use zenpie_api::{SyncBackendUiHints, SyncConfigDto, SyncStatus};

    use crate::shell::{PageId, SettingsSection};
    use crate::tokens::ThemeMode;
    use crate::ui::ShellView;
    use crate::ui::state::LiveMatrix;
    use crate::ui::test_support::{click_rect, collect_texts, find_bounds};

    #[test]
    fn sync_page_hides_remote_controls_when_plugin_missing_and_stays_separated_from_remote_servers()
    {
        let (mut live, _rx) = LiveMatrix::new_for_test();
        live.sync = Some(SyncStatus {
            git_available: false,
            ..Default::default()
        });
        let mut app = ShellView::new(
            PageId::Settings(SettingsSection::Sync),
            ThemeMode::Light,
            false,
        );
        app.reduce_motion = true;
        app.live = Some(live);

        let mut off = Offscreen::new(1280.0, 820.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::light());
        ctx.frame(&mut off, &mut app);
        ctx.frame(&mut off, &mut app);

        let texts = collect_texts(&ctx);
        assert!(
            texts.iter().any(|t| t.contains("开启多设备自动同步")),
            "uninstalled sync state must render clean onboarding empty card"
        );
        assert!(
            texts.iter().any(|t| t.contains("离线备份与迁移")),
            "offline backup card must remain available without sync plugin"
        );
        assert!(
            !texts.iter().any(|t| t.contains("推送本机变更")),
            "uninstalled sync state must hide unusable remote push button"
        );
        assert!(
            !texts.iter().any(|t| t.contains("一键粘贴配对码")),
            "Sync section must not embed Remote Servers card (now in SettingsSection::RemoteServers)"
        );

        app.goto(PageId::Settings(SettingsSection::RemoteServers));
        ctx.frame(&mut off, &mut app);
        ctx.frame(&mut off, &mut app);
        let texts_remote = collect_texts(&ctx);
        assert!(
            !texts_remote
                .iter()
                .any(|t| t.contains("开启多设备自动同步")),
            "RemoteServers section must render independently without Sync cards"
        );
    }

    #[test]
    fn sync_page_installed_renders_grouped_cards_and_dynamic_backend_drawer() {
        let (mut live, _rx) = LiveMatrix::new_for_test();
        live.sync = Some(SyncStatus {
            enabled: true,
            git_available: true,
            sync_plugin_id: Some("tools-custom-sync".into()),
            sync_plugin_name: Some("私有云盘同步".into()),
            config: SyncConfigDto {
                enabled: true,
                remote_url: "alice/zenpie-backup".into(),
                github_owner: "alice".into(),
                github_repo: "zenpie-backup".into(),
                branch: "main".into(),
                has_git_token: true,
                ..Default::default()
            },
            backend_ui: Some(Box::new(SyncBackendUiHints {
                dialog_title: Some("配置私有云盘同步".into()),
                owner_label: Some("空间命名".into()),
                repo_label: Some("备份目录".into()),
                token_label: Some("访问密钥".into()),
                supports_owner_repo: true,
                ..Default::default()
            })),
            ..Default::default()
        });
        let mut app = ShellView::new(
            PageId::Settings(SettingsSection::Sync),
            ThemeMode::Dark,
            false,
        );
        app.reduce_motion = true;
        app.live = Some(live);

        let mut off = Offscreen::new(1440.0, 900.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());
        ctx.frame(&mut off, &mut app);
        ctx.frame(&mut off, &mut app);

        let texts = collect_texts(&ctx);
        assert!(texts.iter().any(|t| t.contains("私有云盘同步")));
        assert!(texts.iter().any(|t| t.contains("同步范围与自动化")));
        assert!(texts.iter().any(|t| t.contains("端到端加密同步密钥")));
        assert!(texts.iter().any(|t| t.contains("离线备份与迁移")));

        let cfg_btn = find_bounds(&ctx, "连接设置").expect("连接设置 button");
        click_rect(&mut ctx, &mut off, &mut app, cfg_btn);
        let drawer_texts = collect_texts(&ctx);
        assert!(
            drawer_texts.iter().any(|t| t.contains("配置私有云盘同步")),
            "config drawer title must come dynamically from backend_ui"
        );
        assert!(
            drawer_texts.iter().any(|t| t.contains("空间命名")),
            "config drawer owner label must come dynamically from backend_ui"
        );
    }

    #[test]
    fn sync_page_single_target_backend_renders_one_pasted_repo_input() {
        let (mut live, _rx) = LiveMatrix::new_for_test();
        live.sync = Some(SyncStatus {
            enabled: true,
            git_available: true,
            sync_plugin_id: Some("tools-git-sync".into()),
            sync_plugin_name: Some("GitHub 私有仓库同步".into()),
            config: SyncConfigDto {
                enabled: true,
                remote_url: "alice/zenpie-backup".into(),
                github_owner: "alice".into(),
                github_repo: "zenpie-backup".into(),
                branch: "main".into(),
                has_git_token: true,
                ..Default::default()
            },
            backend_ui: Some(Box::new(SyncBackendUiHints {
                dialog_title: Some("绑定 GitHub 私有仓库".into()),
                target_label: Some("GitHub 私有仓库".into()),
                target_placeholder: Some("直接粘贴 owner/repo 或 github.com/owner/repo".into()),
                token_label: Some("GitHub 访问令牌（PAT）".into()),
                supports_owner_repo: false,
                ..Default::default()
            })),
            ..Default::default()
        });
        let mut app = ShellView::new(
            PageId::Settings(SettingsSection::Sync),
            ThemeMode::Dark,
            false,
        );
        app.reduce_motion = true;
        app.live = Some(live);

        let mut off = Offscreen::new(1440.0, 900.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());
        ctx.frame(&mut off, &mut app);
        ctx.frame(&mut off, &mut app);

        let cfg_btn = find_bounds(&ctx, "连接设置").expect("连接设置 button");
        click_rect(&mut ctx, &mut off, &mut app, cfg_btn);
        let drawer_texts = collect_texts(&ctx);
        assert!(
            drawer_texts
                .iter()
                .any(|t| t.contains("绑定 GitHub 私有仓库")),
            "single-target drawer title must come from backend_ui"
        );
        assert!(
            drawer_texts.iter().any(|t| t.contains("GitHub 私有仓库")),
            "single-target drawer must show the target label"
        );
        assert!(
            drawer_texts
                .iter()
                .any(|t| t.contains("已识别：alice/zenpie-backup")),
            "prefilled slug must be recognised inline"
        );
        assert!(
            !drawer_texts.iter().any(|t| t.contains("账号或组织名")),
            "single-target drawer must not render the split owner box"
        );
    }
}
