//! 页面跳转、插件管理双轴深链（`PluginSection` × `PluginCategory`）与动态导航栏可见性状态。

use gpui_kit::Context;

use crate::pages::{PageContent, demo_page};
use crate::session::Command;
use crate::shell::{NavModel, PageId, PluginCategory, PluginSection, PluginTab, SettingsSection};
use crate::ui::ShellView;

fn map_section_category_to_legacy_tab(
    section: PluginSection,
    category: PluginCategory,
) -> PluginTab {
    match section {
        PluginSection::Marketplace => PluginTab::Catalog,
        PluginSection::Installed => match category {
            PluginCategory::All | PluginCategory::Core | PluginCategory::Tools => PluginTab::All,
            PluginCategory::Provider => PluginTab::Provider,
            PluginCategory::Agent => PluginTab::Agent,
            PluginCategory::Middleware => PluginTab::Middleware,
            PluginCategory::Observer => PluginTab::Observer,
        },
    }
}

impl ShellView {
    /// Navigate directly to `page` (used by system tray deep-links) and close transient overlays.
    pub fn navigate_to(&mut self, page: PageId, cx: &mut Context<Self>) {
        self.palette_open = false;
        self.appearance_menu_open = false;
        self.federation_menu_open = false;
        self.remote_sheet_open = false;
        self.goto(page);
        cx.notify();
    }

    /// Current active Plugin Center primary section (`Installed` vs `Marketplace`).
    pub fn plugin_section(&self) -> PluginSection {
        self.live
            .as_ref()
            .map_or(PluginSection::Installed, |l| l.plugin_section)
    }

    /// Current active category filter in the `已安装` tab.
    pub fn installed_plugin_category(&self) -> PluginCategory {
        self.live
            .as_ref()
            .map_or(PluginCategory::All, |l| l.installed_plugin_category)
    }

    /// Current active category filter in the `插件市场` tab.
    pub fn marketplace_plugin_category(&self) -> PluginCategory {
        self.live
            .as_ref()
            .map_or(PluginCategory::All, |l| l.marketplace_plugin_category)
    }

    /// Deep-link directly into `插件管理` with an explicit `(section, category)` selection.
    ///
    /// Also synchronizes temporary legacy `PluginTab` so untouched Wave 3 pages compile & behave
    /// cleanly until `impl-ui-plugins` deletes `PluginTab`.
    pub fn open_plugins(
        &mut self,
        section: PluginSection,
        category: PluginCategory,
        cx: &mut Context<Self>,
    ) {
        if let Some(live) = &mut self.live {
            live.plugin_section = section;
            match section {
                PluginSection::Installed => live.installed_plugin_category = category,
                PluginSection::Marketplace => live.marketplace_plugin_category = category,
            }
            live.selected_plugin_tab = map_section_category_to_legacy_tab(section, category);
        }
        self.goto(PageId::Plugins);
        cx.notify();
    }

    /// Switch active Plugin Center section (`已安装` / `插件市场`) and persist to `desktop.json`.
    pub fn set_plugin_section(&mut self, section: PluginSection, cx: &mut Context<Self>) {
        if let Some(live) = &mut self.live {
            live.plugin_section = section;
            let cat = match section {
                PluginSection::Installed => live.installed_plugin_category,
                PluginSection::Marketplace => live.marketplace_plugin_category,
            };
            live.selected_plugin_tab = map_section_category_to_legacy_tab(section, cat);
        }
        self.persist_prefs();
        cx.notify();
    }

    /// Switch active Plugin Center 7-category filter for the current section and persist.
    pub fn set_plugin_category(&mut self, category: PluginCategory, cx: &mut Context<Self>) {
        if let Some(live) = &mut self.live {
            match live.plugin_section {
                PluginSection::Installed => live.installed_plugin_category = category,
                PluginSection::Marketplace => live.marketplace_plugin_category = category,
            }
            live.selected_plugin_tab =
                map_section_category_to_legacy_tab(live.plugin_section, category);
        }
        self.persist_prefs();
        cx.notify();
    }

    /// Legacy temporary PluginTab getter (retained for zero-conflict compilation with `ui/plugins.rs`).
    pub fn plugin_filter_tab(&self) -> PluginTab {
        self.live
            .as_ref()
            .map_or(PluginTab::All, |l| l.selected_plugin_tab)
    }

    /// Legacy temporary PluginTab setter (retained for zero-conflict compilation with `ui/plugins.rs`).
    pub(in crate::ui) fn set_plugin_tab(&mut self, tab: PluginTab, cx: &mut Context<Self>) {
        if let Some(live) = &mut self.live {
            live.selected_plugin_tab = tab;
            match tab {
                PluginTab::Catalog => live.plugin_section = PluginSection::Marketplace,
                PluginTab::All => {
                    live.plugin_section = PluginSection::Installed;
                    live.installed_plugin_category = PluginCategory::All;
                }
                PluginTab::Provider => {
                    live.plugin_section = PluginSection::Installed;
                    live.installed_plugin_category = PluginCategory::Provider;
                }
                PluginTab::Agent => {
                    live.plugin_section = PluginSection::Installed;
                    live.installed_plugin_category = PluginCategory::Agent;
                }
                PluginTab::Middleware => {
                    live.plugin_section = PluginSection::Installed;
                    live.installed_plugin_category = PluginCategory::Middleware;
                }
                PluginTab::Observer => {
                    live.plugin_section = PluginSection::Installed;
                    live.installed_plugin_category = PluginCategory::Observer;
                }
            }
        }
        self.persist_prefs();
        cx.notify();
    }

    pub(in crate::ui) fn is_mcp_enabled(&self) -> bool {
        match &self.live {
            Some(live) => live.mcp_enabled,
            None => self.capabilities.iter().any(|c| c.slot == "mcp"),
        }
    }

    pub(in crate::ui) fn is_skills_enabled(&self) -> bool {
        match &self.live {
            Some(live) => live.skills_enabled,
            None => self.capabilities.iter().any(|c| c.slot == "skills"),
        }
    }

    pub(in crate::ui) fn rebuild_nav(&mut self) {
        let mcp_enabled = self.is_mcp_enabled();
        let skills_enabled = self.is_skills_enabled();
        self.nav = NavModel::build_with_visibility(&self.capabilities, mcp_enabled, skills_enabled);

        let overview_hydrated = self.live.as_ref().is_none_or(|l| l.overview.is_some());
        let snapshot_hydrated = self.live.as_ref().is_none_or(|l| l.snapshot_loaded);
        let invalid_page = match &self.page {
            PageId::Mcp => overview_hydrated && !mcp_enabled,
            PageId::Skills => overview_hydrated && !skills_enabled,
            PageId::Capability(pid) => {
                snapshot_hydrated && !self.capabilities.iter().any(|c| &c.plugin_id == pid)
            }
            _ => false,
        };
        if invalid_page {
            self.page = PageId::Overview;
            self.page_transition_seq = self.page_transition_seq.wrapping_add(1);
            self.clear_inactive_page_views();
        }
    }

    pub(in crate::ui) fn on_page_entered(&mut self) {
        let Some(live) = &mut self.live else {
            return;
        };
        match &self.page {
            PageId::Providers => live.models_tab = 0,
            PageId::Routing => live.models_tab = 1,
            PageId::Plugins if live.remote_catalog.is_none() && !live.catalog_syncing => {
                let _ = live.tx.send(Command::SyncPlugins {
                    force: false,
                    mark_seen: false,
                });
            }
            PageId::Usage if live.provider_quotas.is_none() && !live.provider_quotas_loading => {
                live.provider_quotas_loading = true;
                let _ = live.tx.send(Command::RefreshProviderQuotas);
            }
            PageId::Logs => {
                let _ = live.tx.send(Command::LoadLogFiles);
            }
            PageId::Settings(SettingsSection::Network) => {
                let _ = live.tx.send(Command::LoadNetworkConfig);
            }
            PageId::Capability(pid)
                if !live.plugin_ui_cache.contains_key(pid)
                    && !live.plugin_ui_loading.contains(pid) =>
            {
                let _ = live.tx.send(Command::LoadPluginUi(pid.clone()));
            }
            _ => {}
        }
    }

    pub(in crate::ui) fn goto(&mut self, page: PageId) {
        let overview_hydrated = self.live.as_ref().is_some_and(|l| l.overview.is_some());
        let page = match page {
            PageId::Mcp if overview_hydrated && !self.is_mcp_enabled() => PageId::Overview,
            PageId::Skills if overview_hydrated && !self.is_skills_enabled() => PageId::Overview,
            other => other,
        };
        if let PageContent::MasterDetail(md) = demo_page(&page, false) {
            self.load_mode = md.detail.load_mode;
            self.targets_specific = md.detail.targets_specific;
            self.agents = md.detail.agents.clone();
        }
        if let Some(parent) = page.parent_group()
            && self.expanded_groups.insert(parent)
        {
            let epoch = self.group_anim_epochs.entry(parent).or_insert(0);
            *epoch = epoch.wrapping_add(1);
        }
        let page_changed = self.page != page;
        if page_changed {
            self.page_transition_seq = self.page_transition_seq.wrapping_add(1);
            *self.third_party_action.borrow_mut() = None;
        }
        self.page = page;
        self.clear_inactive_page_views();
        self.on_page_entered();
        self.persist_prefs();
    }
}
