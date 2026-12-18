use tokio::sync::oneshot;
use zenpie_desktop::plugins::{PluginDrawerRequest, PluginDrawerResponse, PluginSessionTap};

pub fn next_drawer_action(
    tap: &mut PluginSessionTap,
) -> (
    PluginDrawerRequest,
    oneshot::Sender<Result<PluginDrawerResponse, String>>,
) {
    while let Some(ev) = tap.try_recv() {
        if let zenpie_desktop::plugins::PluginDispatchedEvent::DrawerAction { request, reply } = ev
        {
            return (request, reply);
        }
    }
    panic!("expected PluginDispatchedEvent::DrawerAction in PluginSessionTap");
}
