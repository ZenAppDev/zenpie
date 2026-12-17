pub use desktop_widgets::ui::protocol::matrix_view::*;




use crate::plugins::PluginHost;
use crate::session::Command;
use crate::shell::PageId;
use crate::ui::ShellView;
use crate::ui::settings::GatewayTab;

impl ShellView {
    
    pub fn open_protocol_details(&mut self) {
        self.gateway_tab = GatewayTab::QuickStart;
        self.goto(PageId::Gateway);
    }

    pub(in crate::ui) fn apply_protocol_actions(&mut self, actions: Vec<ProtocolAction>) {
        for action in actions {
            match action {
                ProtocolAction::SelectProtocol(id) => {
                    self.models_ui.protocol_ui.selected_protocol = Some(id);
                }
                ProtocolAction::OpenMatrixDrawer => {
                    self.models_ui.protocol_ui.matrix_drawer_open = true;
                }
                ProtocolAction::CloseMatrixDrawer => {
                    self.models_ui.protocol_ui.matrix_drawer_open = false;
                }
                ProtocolAction::EnablePlugin(id) => {
                    if let Some(live) = &self.live {
                        let _ = live.tx.send(Command::SwitchExclusive {
                            id,
                            slot: "protocol".into(),
                            host: PluginHost::Gateway,
                        });
                    }
                }
                ProtocolAction::DisablePlugin(id) => {
                    if let Some(live) = &self.live {
                        let _ = live.tx.send(Command::SetPluginEnabled {
                            id,
                            host: PluginHost::Gateway,
                            enabled: false,
                        });
                    }
                }
                ProtocolAction::OpenPlugins(section, category) => {
                    self.models_ui.protocol_ui.matrix_drawer_open = false;
                    self.open_plugins(section, category);
                }
                ProtocolAction::Goto(page) => {
                    self.models_ui.protocol_ui.matrix_drawer_open = false;
                    self.goto(page);
                }
                ProtocolAction::SaveProtocol(next_cfg) => {
                    if let Some(live) = &self.live {
                        let _ = live.tx.send(Command::SaveProtocol(next_cfg));
                    }
                }
                ProtocolAction::CopyNotice(msg) => {
                    if let Some(live) = &mut self.live {
                        live.message = Some(msg.clone());
                    }
                    self.push_toast(msg, false);
                }
            }
        }
    }
}
