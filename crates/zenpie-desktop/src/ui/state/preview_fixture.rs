use super::ShellView;
use desktop_model::shell::PageId;
pub use desktop_model::state::preview_fixture::{
    data, preview_agents, preview_live_matrix, preview_matrix_rows,
};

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
