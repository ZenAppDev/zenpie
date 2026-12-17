use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum PageLayout {
    #[default]
    MasterDetail,
    GridCards,
    FormSettings,
    Dashboard,
    #[serde(other)]
    Unknown,
}
