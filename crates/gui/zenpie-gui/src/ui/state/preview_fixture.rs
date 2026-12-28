use super::ShellView;
use crate::model::shell::PageId;
use crate::model::state::preview_fixture::preview_live_matrix;

impl ShellView {
    pub fn with_preview_live(mut self) -> Self {
        if self.drawer && self.page == PageId::Plugins {
            self.inspected_plugin_id = Some("middleware-redact".to_string());
        }
        let (live, caps) = preview_live_matrix(&self.page, self.drawer);
        self.live = Some(live);
        self.capabilities = caps;
        self.rebuild_nav();
        self
    }
}
