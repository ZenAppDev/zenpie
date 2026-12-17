pub const ABI_VERSION: &str = "1.1";

pub const WIT_PACKAGE: &str = "zenpie:plugin@1.1.0";

pub const WIT_VERSION: &str = "1.1.0";

pub const CUSTOM_SECTION: &str = "zenpie:abi";

pub const ABI_MODULE: &str = "zenpie:abi@1.1";

pub const HOST_MODULE: &str = "zenpie:plugin/host@1.1.0";

pub const LOCAL_PROBE_MODULE: &str = "zenpie:plugin/host-local-probe@1.1.0";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AbiGeneration {
    pub abi: &'static str,
    pub wit_package: &'static str,
    pub wit_version: &'static str,
    pub abi_module: &'static str,
    pub host_module: &'static str,
    pub local_probe_module: &'static str,
}

impl AbiGeneration {
    pub fn export_name(&self, interface: &str, function: &str) -> String {
        format!("zenpie:plugin/{interface}@{}#{function}", self.wit_version)
    }

    pub fn import(&self, module: &str, name: &str) -> Option<&'static CoreFn> {
        let table = if module == self.host_module {
            HOST_IMPORTS
        } else if module == self.local_probe_module {
            LOCAL_PROBE_IMPORTS
        } else if module == self.abi_module {
            ABI_IMPORTS
        } else {
            return None;
        };
        table.iter().find(|f| f.name == name)
    }

    pub fn is_local_probe(&self, module: &str) -> bool {
        module == self.local_probe_module
    }
}

pub const CURRENT: AbiGeneration = AbiGeneration {
    abi: ABI_VERSION,
    wit_package: WIT_PACKAGE,
    wit_version: WIT_VERSION,
    abi_module: ABI_MODULE,
    host_module: HOST_MODULE,
    local_probe_module: LOCAL_PROBE_MODULE,
};

pub const LEGACY_1_0: AbiGeneration = AbiGeneration {
    abi: "1.0",
    wit_package: "zenpie:plugin@1.0.0",
    wit_version: "1.0.0",
    abi_module: "zenpie:abi@1.0",
    host_module: "zenpie:plugin/host@1.0.0",
    local_probe_module: "zenpie:plugin/host-local-probe@1.0.0",
};

pub const GENERATIONS: &[AbiGeneration] = &[CURRENT, LEGACY_1_0];

pub fn generation(abi: &str, wit: &str) -> Option<&'static AbiGeneration> {
    GENERATIONS
        .iter()
        .find(|g| g.abi == abi && g.wit_package == wit)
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

pub fn world_supported_in_generation(world_name: &str, generation: &AbiGeneration) -> bool {
    if world_name == "protocol-plugin" {
        generation.abi == "1.1"
    } else {
        true
    }
}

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
    CURRENT.export_name(interface, function)
}

pub fn parse_export_name(name: &str) -> Option<(&str, &str)> {
    let rest = name.strip_prefix("zenpie:plugin/")?;
    let (iface, rest) = rest.split_once('@')?;
    let (version, function) = rest.split_once('#')?;
    (version == WIT_VERSION).then_some((iface, function))
}

pub fn import(module: &str, name: &str) -> Option<&'static CoreFn> {
    CURRENT.import(module, name)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_name_roundtrip() {
        let name = export_name("mcp-hub", "call-tool");
        assert_eq!(name, "zenpie:plugin/mcp-hub@1.1.0#call-tool");
        assert_eq!(parse_export_name(&name), Some(("mcp-hub", "call-tool")));
        assert_eq!(
            parse_export_name("zenpie:plugin/mcp-hub@9.9.9#call-tool"),
            None
        );
        assert_eq!(parse_export_name("memory"), None);
    }

    #[test]
    fn ptr_len_roundtrip() {
        for (p, l) in [(0, 0), (1, 2), (u32::MAX, u32::MAX), (0x8000_0000, 7)] {
            assert_eq!(unpack_ptr_len(pack_ptr_len(p, l)), (p, l));
        }
    }

    #[test]
    fn every_slot_has_exactly_one_world() {
        for slot in [
            "router",
            "mcp",
            "skills",
            "protocol",
            "provider",
            "agent",
            "middleware",
            "observer",
            "tools",
        ] {
            assert_eq!(
                WORLDS.iter().filter(|w| w.slot == slot).count(),
                1,
                "{slot}"
            );
            assert!(slot_interface(slot).is_some());
        }
        assert!(world_supported_in_generation("protocol-plugin", &CURRENT));
        assert!(!world_supported_in_generation(
            "protocol-plugin",
            &LEGACY_1_0
        ));
    }

    #[test]
    fn import_lookup() {
        assert_eq!(
            import(HOST_MODULE, "http-send").map(|f| f.sig),
            Some(SIG_JSON)
        );
        assert_eq!(
            import(HOST_MODULE, "body-read-chunk").map(|f| f.convention),
            Some(Convention::RawBytes)
        );
        assert!(import("env", "abort").is_none());
        assert!(import(ABI_MODULE, "take").is_some());
    }

    #[test]
    fn generations_share_one_function_table() {
        assert_eq!(GENERATIONS, &[CURRENT, LEGACY_1_0]);
        for g in GENERATIONS {
            assert_eq!(
                g.import(g.host_module, "http-send").map(|f| f.sig),
                Some(SIG_JSON)
            );
            assert!(g.import(g.abi_module, "take").is_some());
            assert!(g.is_local_probe(g.local_probe_module));
            assert!(g.wit_package.ends_with(g.wit_version));
        }
        assert_eq!(
            CURRENT.export_name("mcp-hub", "call-tool"),
            "zenpie:plugin/mcp-hub@1.1.0#call-tool"
        );
        assert_eq!(
            LEGACY_1_0.export_name("mcp-hub", "call-tool"),
            "zenpie:plugin/mcp-hub@1.0.0#call-tool"
        );
        assert!(CURRENT.import(LEGACY_1_0.host_module, "log").is_none());
        assert!(CURRENT.import("zenpie:plugin/host@0.1.0", "log").is_none());
    }

    #[test]
    fn generation_lookup_is_exact() {
        let cur = |abi| generation(abi, WIT_PACKAGE);
        assert_eq!(cur("1.1"), Some(&CURRENT));
        assert_eq!(cur("1.9"), None, "插件要求的次版本高于宿主");
        assert_eq!(cur("2.0"), None);
        assert_eq!(generation("1.0", "zenpie:plugin@1.0.0"), Some(&LEGACY_1_0));
        assert_eq!(
            generation("0.1", "zenpie:plugin@0.1.0"),
            None,
            "预发布 0.1 代已不再支持"
        );
        assert_eq!(generation("0.2", "zenpie:plugin@0.1.0"), None);
        assert_eq!(
            generation("1.1", "zenpie:plugin@1.0.0"),
            None,
            "abi 与 wit 必须同代"
        );
    }
}
