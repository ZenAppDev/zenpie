use crate::model::session::Command;
use crate::model::shell::{
    NavGroupId, NavModel, PageId, PluginCategory, PluginSection, SettingsSection,
};
use crate::ui::ShellView;

impl ShellView {
    pub fn navigate_to(&mut self, page: PageId) {
        self.palette_open = false;
        self.remote_sheet_open = false;
        self.goto(page);
    }

    pub fn navigate_to_agent(&mut self, plugin_id: String) {
        if let Some(live) = self.live.as_mut() {
            live.pending_focus_agent = Some(plugin_id);
        }
        self.navigate_to(PageId::Agents);
    }

    pub fn navigate_to_trace(&mut self, request_id: String) {
        self.navigate_to(PageId::Requests);
        self.select_trace(Some(request_id));
    }

    pub fn plugin_section(&self) -> PluginSection {
        self.live
            .as_ref()
            .map_or(PluginSection::Installed, |l| l.plugin_section)
    }

    pub fn installed_plugin_category(&self) -> PluginCategory {
        self.live
            .as_ref()
            .map_or(PluginCategory::All, |l| l.installed_plugin_category)
    }

    pub fn marketplace_plugin_category(&self) -> PluginCategory {
        self.live
            .as_ref()
            .map_or(PluginCategory::All, |l| l.marketplace_plugin_category)
    }

    pub fn open_plugins(&mut self, section: PluginSection, category: PluginCategory) {
        if let Some(live) = &mut self.live {
            live.plugin_section = section;
            match section {
                PluginSection::Installed => live.installed_plugin_category = category,
                PluginSection::Marketplace => {
                    live.marketplace_plugin_category = category;
                    let _ = live.tx.send(Command::SyncPlugins {
                        force: false,
                        mark_seen: true,
                    });
                }
            }
        }
        self.goto(PageId::Plugins);
    }

    pub fn set_plugin_section(&mut self, section: PluginSection) {
        if let Some(live) = &mut self.live {
            live.plugin_section = section;
        }
        self.persist_prefs();
    }

    pub fn set_plugin_category(&mut self, category: PluginCategory) {
        if let Some(live) = &mut self.live {
            match live.plugin_section {
                PluginSection::Installed => live.installed_plugin_category = category,
                PluginSection::Marketplace => live.marketplace_plugin_category = category,
            }
        }
        self.persist_prefs();
    }

    fn slot_enabled(&self, slot: &str, live_flag: impl FnOnce(&super::LiveMatrix) -> bool) -> bool {
        match &self.live {
            Some(live) => live_flag(live),
            None => self.capabilities.iter().any(|c| c.slot == slot),
        }
    }

    pub(in crate::ui) fn is_mcp_enabled(&self) -> bool {
        self.slot_enabled("mcp", |l| l.mcp_enabled)
    }

    pub(in crate::ui) fn is_skills_enabled(&self) -> bool {
        self.slot_enabled("skills", |l| l.skills_enabled)
    }

    pub(in crate::ui) fn is_router_enabled(&self) -> bool {
        self.slot_enabled("router", |l| l.router_enabled)
    }

    fn is_page_hidden(&self, page: &PageId, overview_hydrated: bool) -> bool {
        overview_hydrated
            && match page {
                PageId::Mcp => !self.is_mcp_enabled(),
                PageId::Skills => !self.is_skills_enabled(),
                PageId::Routing => !self.is_router_enabled(),
                _ => false,
            }
    }

    pub(in crate::ui) fn rebuild_nav(&mut self) {
        self.nav = NavModel::build_with_visibility(
            &self.capabilities,
            self.is_mcp_enabled(),
            self.is_skills_enabled(),
            self.is_router_enabled(),
        );
        let overview_hydrated = self.live.as_ref().is_none_or(|l| l.overview.is_some());
        let snapshot_hydrated = self.live.as_ref().is_none_or(|l| l.snapshot_loaded);
        let ctx = self.workspace_context();
        let invalid = !self.page.is_available(ctx)
            || self.is_page_hidden(&self.page, overview_hydrated)
            || matches!(
                &self.page,
                PageId::Capability(pid) if snapshot_hydrated && !self.capabilities.iter().any(|c| &c.plugin_id == pid)
            );
        if invalid {
            self.page = PageId::Overview;
            self.clear_inactive_page_views();
        }
    }

    pub(in crate::ui) fn on_page_entered(&mut self) {
        let Some(live) = &mut self.live else { return };
        match &self.page {
            PageId::Providers => {
                live.models_tab = 0;
                let _ = live.tx.send(Command::EnsureProviderModelsFresh);
            }
            PageId::Routing => {
                live.models_tab = 1;
                let _ = live.tx.send(Command::EnsureProviderModelsFresh);
            }
            PageId::Agents | PageId::AgentDefaults => {
                let _ = live.tx.send(Command::EnsureProviderModelsFresh);
            }
            PageId::Plugins if live.remote_catalog.is_none() && !live.catalog_syncing => {
                let _ = live.tx.send(Command::SyncPlugins {
                    force: false,
                    mark_seen: false,
                });
            }
            PageId::Usage | PageId::Overview => {
                let now = crate::model::util::now_unix_secs();
                let stale = live.provider_quotas.is_none()
                    || live.provider_quotas_fetched_at.is_none_or(|ts| {
                        now.saturating_sub(ts) >= zenpie_api::PROVIDER_QUOTA_TTL_SECS
                    });
                if stale && !live.provider_quotas_loading {
                    let _ = live.tx.send(Command::EnsureProviderQuotasFresh);
                }
            }
            PageId::Logs => {
                let _ = live.tx.send(Command::LoadLogFiles(live.log_source));
            }
            PageId::Settings(SettingsSection::Network) => {
                let _ = live.tx.send(Command::LoadNetworkConfig);
            }
            PageId::Settings(SettingsSection::General) => {
                let _ = live.tx.send(Command::RefreshCliInstall);
            }
            PageId::Capability(pid) => {
                if !live.plugin_ui_cache.contains_key(pid) && !live.plugin_ui_loading.contains(pid)
                {
                    let _ = live.tx.send(Command::LoadPluginUi(pid.clone()));
                }
                if self
                    .capabilities
                    .iter()
                    .any(|c| c.plugin_id == *pid && matches!(c.slot.as_str(), "tools" | "provider"))
                {
                    let _ = live.tx.send(Command::EnsureProviderModelsFresh);
                }
            }
            _ => {}
        }
    }

    pub(in crate::ui) fn toggle_nav_group(&mut self, group: NavGroupId) {
        if !self.expanded_groups.remove(&group) {
            self.expanded_groups.insert(group);
        }
    }

    pub(in crate::ui) fn goto(&mut self, page: PageId) {
        let ctx = self.workspace_context();
        if !page.is_available(ctx) {
            if !self.page.is_available(ctx) {
                self.goto(PageId::Overview);
            }
            return;
        }
        let overview_hydrated = self.live.as_ref().is_some_and(|l| l.overview.is_some());
        let page = if self.is_page_hidden(&page, overview_hydrated) {
            PageId::Overview
        } else {
            page
        };
        if let Some(parent) = page.parent_group() {
            self.expanded_groups.insert(parent);
        }
        if self.page != page
            && let Some(live) = &mut self.live
        {
            live.selected_trace_id = None;
        }
        self.page = page;
        self.clear_inactive_page_views();
        self.on_page_entered();
        self.persist_prefs();
    }
}
