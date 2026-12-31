use std::sync::Arc;

use zenpie_api::SystemInfoDto;

use super::Shared;
use super::admin::ok_json;
use super::admin::rpc::{DispatchMatch, RpcRequest};
use crate::gateway::Json;

pub(crate) async fn dispatch_admin(method: &str, segs: &[&str], req: &RpcRequest) -> DispatchMatch {
    match (method, segs) {
        ("GET", ["system", "info"]) => ok_json(system_info(req.shared()).await.0),
        (_, ["system", "info"]) => DispatchMatch::MethodNotAllowed,
        _ => DispatchMatch::NotFound,
    }
}

async fn system_info(s: Arc<Shared>) -> Json<SystemInfoDto> {
    Json(SystemInfoDto {
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        headless: !s.local_host_enabled,
        local_host_enabled: s.local_host_enabled,
    })
}
