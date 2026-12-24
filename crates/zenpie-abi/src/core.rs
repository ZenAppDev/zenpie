pub const ABI_VERSION: &str = "1.1";

pub const WIT_PACKAGE: &str = "zenpie:plugin@1.1.0";

pub const WIT_VERSION: &str = "1.1.0";

pub const CUSTOM_SECTION: &str = "zenpie:abi";

pub const ABI_MODULE: &str = "zenpie:abi@1.1";

pub const HOST_MODULE: &str = "zenpie:plugin/host@1.1.0";

pub const LOCAL_PROBE_MODULE: &str = "zenpie:plugin/host-local-probe@1.1.0";

pub fn is_local_probe(module: &str) -> bool {
    module == LOCAL_PROBE_MODULE
}

pub const EXPORT_MEMORY: &str = "memory";

pub const EXPORT_ALLOC: &str = "zenpie_alloc";

pub const EXPORT_FREE: &str = "zenpie_free";

pub const STATUS_NONE: i64 = i64::MIN;

pub const MAX_MESSAGE_BYTES: usize = 16 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CoreType {
    I32,
    I64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CoreSig {
    pub params: &'static [CoreType],
    pub results: &'static [CoreType],
}

use CoreType::{I32, I64};

pub const SIG_JSON: CoreSig = CoreSig {
    params: &[I32, I32],
    results: &[I64],
};

pub const SIG_ALLOC: CoreSig = CoreSig {
    params: &[I32, I32],
    results: &[I32],
};

pub const SIG_FREE: CoreSig = CoreSig {
    params: &[I32, I32, I32],
    results: &[],
};

pub const SIG_PTR_LEN_UNIT: CoreSig = CoreSig {
    params: &[I32, I32],
    results: &[],
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CoreFn {
    pub name: &'static str,
    pub convention: Convention,
    pub sig: CoreSig,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Convention {
    Json,
    RawBytes,
    Runtime,
}

const fn json(name: &'static str) -> CoreFn {
    CoreFn {
        name,
        convention: Convention::Json,
        sig: SIG_JSON,
    }
}

const fn raw(
    name: &'static str,
    params: &'static [CoreType],
    results: &'static [CoreType],
) -> CoreFn {
    CoreFn {
        name,
        convention: Convention::RawBytes,
        sig: CoreSig { params, results },
    }
}

pub const HOST_IMPORTS: &[CoreFn] = &[
    json("log"),
    json("settings"),
    json("emit"),
    json("sleep-ms"),
    json("http-send"),
    json("mcp-stdio-call"),
    raw("body-from-bytes", &[I32, I32], &[I32]),
    raw("body-read-chunk", &[I32, I32, I32], &[I64]),
    raw("body-new-pipe", &[], &[I64]),
    raw("body-write-chunk", &[I32, I32, I32], &[I64]),
    raw("body-finish", &[I32, I32, I32], &[]),
    raw("body-drop", &[I32], &[]),
    json("keypool-acquire"),
    json("keypool-report"),
    json("bus-invoke"),
    raw("storage-read", &[I32, I32], &[I64]),
    raw("storage-write", &[I32, I32, I32, I32], &[I64]),
    raw("storage-delete", &[I32, I32], &[I64]),
    raw("asset-read", &[I32, I32], &[I64]),
];

pub const LOCAL_PROBE_IMPORTS: &[CoreFn] = &[
    json("path-exists"),
    json("read-text-file"),
    json("list-dir"),
    json("probe-binary"),
];

pub const ABI_IMPORTS: &[CoreFn] = &[
    CoreFn {
        name: "take",
        convention: Convention::Runtime,
        sig: SIG_PTR_LEN_UNIT,
    },
    CoreFn {
        name: "return",
        convention: Convention::Runtime,
        sig: SIG_PTR_LEN_UNIT,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExportInterface {
    pub name: &'static str,
    pub functions: &'static [&'static str],
}

pub const UI_DECL: ExportInterface = ExportInterface {
    name: "ui-decl",
    functions: &["describe", "render-view", "invoke-action"],
};
pub const PROVIDER: ExportInterface = ExportInterface {
    name: "provider",
    functions: &[
        "list-providers",
        "authorize",
        "finish",
        "refresh",
        "models",
        "call",
        "quota",
    ],
};
pub const ROUTER: ExportInterface = ExportInterface {
    name: "router",
    functions: &["select-candidates", "on-outcome"],
};
pub const MCP_HUB: ExportInterface = ExportInterface {
    name: "mcp-hub",
    functions: &["discover-catalog", "load-tool-schema", "call-tool"],
};
pub const SKILLS_HUB: ExportInterface = ExportInterface {
    name: "skills-hub",
    functions: &["list-index", "load-skill", "load-asset"],
};
pub const AGENT: ExportInterface = ExportInterface {
    name: "agent",
    functions: &["list-agents", "detect", "plan-sync", "plan-unsync"],
};
pub const MIDDLEWARE: ExportInterface = ExportInterface {
    name: "middleware",
    functions: &["on-request", "on-response"],
};
pub const OBSERVER: ExportInterface = ExportInterface {
    name: "observer",
    functions: &["on-event", "flush"],
};
pub const PROTOCOL: ExportInterface = ExportInterface {
    name: "protocol",
    functions: &["capabilities", "translate-request", "translate-response"],
};
pub const TOOLS: ExportInterface = ExportInterface {
    name: "tools",
    functions: &["discover-tools", "load-tool-schema", "call-tool"],
};

pub const EXPORT_INTERFACES: &[ExportInterface] = &[
    UI_DECL, PROVIDER, ROUTER, MCP_HUB, SKILLS_HUB, AGENT, MIDDLEWARE, OBSERVER, PROTOCOL, TOOLS,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct World {
    pub name: &'static str,
    pub slot: &'static str,
    pub local: bool,
    pub exports: &'static [ExportInterface],
}

pub const WORLDS: &[World] = &[
    World {
        name: "provider-plugin",
        slot: "provider",
        local: false,
        exports: &[UI_DECL, PROVIDER],
    },
    World {
        name: "router-plugin",
        slot: "router",
        local: false,
        exports: &[UI_DECL, ROUTER],
    },
    World {
        name: "mcp-hub-plugin",
        slot: "mcp",
        local: false,
        exports: &[UI_DECL, MCP_HUB],
    },
    World {
        name: "middleware-plugin",
        slot: "middleware",
        local: false,
        exports: &[UI_DECL, MIDDLEWARE],
    },
    World {
        name: "observer-plugin",
        slot: "observer",
        local: false,
        exports: &[UI_DECL, OBSERVER],
    },
    World {
        name: "protocol-plugin",
        slot: "protocol",
        local: false,
        exports: &[UI_DECL, PROTOCOL],
    },
    World {
        name: "tools-plugin",
        slot: "tools",
        local: false,
        exports: &[UI_DECL, TOOLS],
    },
    World {
        name: "skills-hub-plugin",
        slot: "skills",
        local: true,
        exports: &[UI_DECL, SKILLS_HUB],
    },
    World {
        name: "agent-plugin",
        slot: "agent",
        local: true,
        exports: &[UI_DECL, AGENT],
    },
];

pub fn world(name: &str) -> Option<&'static World> {
    WORLDS.iter().find(|w| w.name == name)
}

pub fn world_for_slot(slot: &str) -> Option<&'static World> {
    WORLDS.iter().find(|w| w.slot == slot)
}

pub fn slot_interface(slot: &str) -> Option<&'static ExportInterface> {
    world_for_slot(slot).and_then(|w| w.exports.iter().find(|i| i.name != UI_DECL.name))
}

pub fn export_name(interface: &str, function: &str) -> String {
    format!("zenpie:plugin/{interface}@{WIT_VERSION}#{function}")
}

pub fn parse_export_name(name: &str) -> Option<(&str, &str)> {
    let rest = name.strip_prefix("zenpie:plugin/")?;
    let (iface, rest) = rest.split_once('@')?;
    let (version, function) = rest.split_once('#')?;
    (version == WIT_VERSION).then_some((iface, function))
}

pub fn import(module: &str, name: &str) -> Option<&'static CoreFn> {
    let table = if module == HOST_MODULE {
        HOST_IMPORTS
    } else if module == LOCAL_PROBE_MODULE {
        LOCAL_PROBE_IMPORTS
    } else if module == ABI_MODULE {
        ABI_IMPORTS
    } else {
        return None;
    };
    table.iter().find(|f| f.name == name)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbiSection {
    pub abi: String,
    pub wit: String,
    pub worlds: Vec<String>,
    pub sdk: String,
}

pub const fn pack_ptr_len(ptr: u32, len: u32) -> i64 {
    (((ptr as u64) << 32) | len as u64) as i64
}

pub const fn unpack_ptr_len(packed: i64) -> (u32, u32) {
    let v = packed as u64;
    ((v >> 32) as u32, (v & 0xFFFF_FFFF) as u32)
}
