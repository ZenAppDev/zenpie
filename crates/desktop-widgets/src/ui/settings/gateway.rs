#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GatewayTab {
    #[default]
    KeysAndRules,

    QuickStart,

    Pipeline,
}
