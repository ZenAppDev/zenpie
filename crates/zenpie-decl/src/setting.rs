use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum SettingType {
    #[default]
    KeyPool,
    AgentTargets,
    LoadMode,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum LoadMode {
    #[default]
    Static,
    Dynamic,
}

impl LoadMode {
    pub fn as_str(self) -> &'static str {
        match self {
            LoadMode::Static => "static",
            LoadMode::Dynamic => "dynamic",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "mode", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Targets {
    #[default]
    Global,
    Specific {
        agents: Vec<String>,
    },
}

impl Targets {
    pub fn includes(&self, agent: Option<&str>) -> bool {
        match self {
            Targets::Global => true,
            Targets::Specific { agents } => agent.is_some_and(|a| agents.iter().any(|x| x == a)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Assignment {
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub targets: Targets,
    #[serde(default)]
    pub load_mode: LoadMode,
}

fn yes() -> bool {
    true
}

impl Default for Assignment {
    fn default() -> Self {
        Self {
            id: String::new(),
            label: String::new(),
            enabled: yes(),
            targets: Targets::default(),
            load_mode: LoadMode::default(),
        }
    }
}

impl Assignment {
    pub fn visible_to(&self, agent: Option<&str>) -> bool {
        self.enabled && self.targets.includes(agent)
    }
}

pub fn assignments_of(settings: &serde_json::Value) -> Vec<Assignment> {
    settings
        .get("assignments")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default()
}
