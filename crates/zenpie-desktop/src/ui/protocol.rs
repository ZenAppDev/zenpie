pub mod detail_view;
pub mod matrix_view;
pub use desktop_model::viewmodels::protocol::{copy, snippets};

pub use desktop_model::viewmodels::protocol::*;
pub use detail_view::{render_compat_policy_controls, render_target_mapping_chip};
pub use matrix_view::{
    ProtocolAction, ProtocolWorkspaceState, endpoint_list_protocols, passthrough_list_protocols,
    render_protocol_engine_drawer_body,
};
