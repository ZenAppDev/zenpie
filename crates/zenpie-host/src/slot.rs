use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Slot {
    Router,
    Mcp,
    Skills,
    Protocol,
    Provider,
    Agent,
    Middleware,
    Observer,
    Tools,
}

impl Slot {
    pub const ALL: [Slot; 9] = [
        Slot::Router,
        Slot::Mcp,
        Slot::Skills,
        Slot::Protocol,
        Slot::Provider,
        Slot::Agent,
        Slot::Middleware,
        Slot::Observer,
        Slot::Tools,
    ];

    pub fn parse(s: &str) -> Option<Slot> {
        Slot::ALL.into_iter().find(|slot| slot.as_str() == s)
    }

    pub const fn cardinality(self) -> Cardinality {
        match self {
            Slot::Router | Slot::Mcp | Slot::Skills | Slot::Protocol => Cardinality::Exclusive,
            Slot::Provider | Slot::Agent | Slot::Middleware | Slot::Observer | Slot::Tools => {
                Cardinality::Multi
            }
        }
    }

    pub const fn runs_in_gateway(self) -> bool {
        !matches!(self, Slot::Skills | Slot::Agent)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Slot::Router => "router",
            Slot::Mcp => "mcp",
            Slot::Skills => "skills",
            Slot::Protocol => "protocol",
            Slot::Provider => "provider",
            Slot::Agent => "agent",
            Slot::Middleware => "middleware",
            Slot::Observer => "observer",
            Slot::Tools => "tools",
        }
    }

    pub fn wit_interface(self) -> &'static str {
        zenpie_abi::core::slot_interface(self.as_str())
            .map(|iface| iface.name)
            .unwrap_or_else(|| self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cardinality {
    Exclusive,
    Multi,
}
