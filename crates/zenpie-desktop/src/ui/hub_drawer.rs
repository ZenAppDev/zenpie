pub use super::state::format_synced_ago;
use desktop_model::hub::Request;
pub use desktop_model::session::{HubStream as InnerHubStream, HubStreamEvent, SessionClient};
pub use desktop_model::util::open_external_url;

pub struct HubStream {
    inner: InnerHubStream,
}

impl HubStream {
    pub fn send(tx: &SessionClient, request: Request) -> Result<Self, String> {
        let inner = tx.hub(request)?;
        Ok(Self { inner })
    }

    pub fn drain(&self) -> (Vec<HubStreamEvent>, bool) {
        self.inner.drain()
    }
}
