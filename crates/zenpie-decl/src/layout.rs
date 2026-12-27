use deser::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[deser(rename_all = "snake_case")]
#[non_exhaustive]
pub enum PageLayout {
    #[default]
    MasterDetail,
    GridCards,
    FormSettings,
    Dashboard,
    #[deser(other)]
    Unknown,
}
