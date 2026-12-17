use crate::ui::plugins::decl_action_form::DeclActionFormState;
use serde_json::Map;
use zenpie_decl::ActionSpec;

pub struct ThirdPartyPendingAction {
    pub plugin_id: String,
    pub action: ActionSpec,
    pub form: DeclActionFormState,
    pub error: Option<String>,
}

pub fn build_third_party_pending_action(
    plugin_id: String,
    action: ActionSpec,
) -> ThirdPartyPendingAction {
    let form = DeclActionFormState::from_inputs(&action.inputs, &Map::new(), Map::new());
    ThirdPartyPendingAction {
        plugin_id,
        action,
        form,
        error: None,
    }
}
