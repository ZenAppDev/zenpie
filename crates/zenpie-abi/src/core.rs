//! Core Wasm ABI 常量表（[`docs/specs/core-wasm-abi.md`](../../../docs/specs/core-wasm-abi.md)）。
//!
//! 规范 §8 第 2 条：「由 WIT 机械推导每个函数的 Core 名称与签名，生成常量表，
//! 宿主链接器与 SDK 宏都只读这张表」。这里就是那张表：
//!
//! - 宿主（`zenpie-host`）按 [`HOST_IMPORTS`] / [`LOCAL_PROBE_IMPORTS`] / [`ABI_IMPORTS`] 注册导入，
//!   按 [`WORLDS`] 核验插件导出；
//! - SDK（`zenpie-plugin`）按同一张表生成导入声明与导出名。
//!
//! 表本身是手写的常量，**与 WIT 的一致性由 `tests/core_table.rs` 用 `wit-parser` 逐函数核对**：
//! WIT 新增、删除或改签名而表没跟上，测试立即失败（§8 第 1、2 条）。

/// 本规范版本（`zenpie:abi` 自定义段里的 `abi` 字段，§2）。
pub const ABI_VERSION: &str = "0.1";

/// 对应的 WIT 包标识（§2 的 `wit` 字段）。
pub const WIT_PACKAGE: &str = "zenpie:plugin@0.1.0";

/// WIT 包版本，拼进 Core 模块名（§3）。
pub const WIT_VERSION: &str = "0.1.0";

/// 自定义段名（§2）。
pub const CUSTOM_SECTION: &str = "zenpie:abi";

/// ABI 运行时导入模块（§3，不在 WIT 内）：`take` 与 `return`。
pub const ABI_MODULE: &str = "zenpie:abi@0.1";

/// 宿主导入模块：`zenpie:plugin/host@0.1.0`。
pub const HOST_MODULE: &str = "zenpie:plugin/host@0.1.0";

/// 本地只读探测导入模块：`zenpie:plugin/host-local-probe@0.1.0`（仅 `local-base` 系列 world）。
pub const LOCAL_PROBE_MODULE: &str = "zenpie:plugin/host-local-probe@0.1.0";

/// 必须导出的线性内存名（§1）。
pub const EXPORT_MEMORY: &str = "memory";

/// 必须导出的分配函数名（§1）：`(size: i32, align: i32) -> i32`。
pub const EXPORT_ALLOC: &str = "zenpie_alloc";

/// 必须导出的释放函数名（§1）：`(ptr: i32, size: i32, align: i32)`。
pub const EXPORT_FREE: &str = "zenpie_free";

/// 数据面 i64 状态字里的「空」（§5.3 的 `NONE`）。
pub const STATUS_NONE: i64 = i64::MIN;

/// 单条控制面消息的默认上限（§4）：16 MiB。
pub const MAX_MESSAGE_BYTES: usize = 16 << 20;

/// Core Wasm 值类型。规范只用到 `i32` 与 `i64`（§5）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CoreType {
    /// `i32`
    I32,
    /// `i64`
    I64,
}

/// 一个 Core 函数签名。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CoreSig {
    /// 参数类型。
    pub params: &'static [CoreType],
    /// 返回类型（0 或 1 个）。
    pub results: &'static [CoreType],
}

use CoreType::{I32, I64};

/// JSON 约定（§5.1 / §5.2）：`(ptr: i32, len: i32) -> i64`。
pub const SIG_JSON: CoreSig = CoreSig {
    params: &[I32, I32],
    results: &[I64],
};

/// `zenpie_alloc`：`(size: i32, align: i32) -> i32`。
pub const SIG_ALLOC: CoreSig = CoreSig {
    params: &[I32, I32],
    results: &[I32],
};

/// `zenpie_free`：`(ptr: i32, size: i32, align: i32)`。
pub const SIG_FREE: CoreSig = CoreSig {
    params: &[I32, I32, I32],
    results: &[],
};

/// `take` / `return`：`(ptr: i32, len: i32)`。
pub const SIG_PTR_LEN_UNIT: CoreSig = CoreSig {
    params: &[I32, I32],
    results: &[],
};

/// 一个导入或导出函数在 Core 层的样子。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CoreFn {
    /// WIT 函数名（kebab-case），即 Core 导入字段名或导出名 `#` 之后的部分。
    pub name: &'static str,
    /// 调用约定。
    pub convention: Convention,
    /// Core 签名。
    pub sig: CoreSig,
}

/// 调用约定。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Convention {
    /// 默认 JSON 约定（§5.1 / §5.2）。
    Json,
    /// 数据面原始字节约定（§5.3），签名逐函数查表。
    RawBytes,
    /// ABI 运行时（§5.2 `take`、§5.6 `return`）。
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

/// `host` 接口的全部导入（WIT 声明顺序）。
pub const HOST_IMPORTS: &[CoreFn] = &[
    json("log"),
    json("settings"),
    json("emit"),
    json("sleep-ms"),
    json("http-send"),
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

/// `host-local-probe` 接口的全部导入。
pub const LOCAL_PROBE_IMPORTS: &[CoreFn] = &[
    json("path-exists"),
    json("read-text-file"),
    json("list-dir"),
    json("probe-binary"),
];

/// ABI 运行时导入（模块 [`ABI_MODULE`]）。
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

/// 一个可导出的 WIT 接口与它的全部函数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExportInterface {
    /// WIT 接口名。
    pub name: &'static str,
    /// 函数名（全部走 JSON 约定，§5.1）。
    pub functions: &'static [&'static str],
}

/// `ui-decl`
pub const UI_DECL: ExportInterface = ExportInterface {
    name: "ui-decl",
    functions: &["describe", "render-view", "invoke-action"],
};
/// `provider`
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
/// `router`
pub const ROUTER: ExportInterface = ExportInterface {
    name: "router",
    functions: &["select-candidates", "on-outcome"],
};
/// `mcp-hub`
pub const MCP_HUB: ExportInterface = ExportInterface {
    name: "mcp-hub",
    functions: &["discover-catalog", "load-tool-schema", "call-tool"],
};
/// `websearch`
pub const WEBSEARCH: ExportInterface = ExportInterface {
    name: "websearch",
    functions: &["search", "fetch"],
};
/// `skills-hub`
pub const SKILLS_HUB: ExportInterface = ExportInterface {
    name: "skills-hub",
    functions: &["list-index", "load-skill", "load-asset"],
};
/// `agent`
pub const AGENT: ExportInterface = ExportInterface {
    name: "agent",
    functions: &["list-agents", "detect", "plan-sync", "plan-unsync"],
};
/// `middleware`
pub const MIDDLEWARE: ExportInterface = ExportInterface {
    name: "middleware",
    functions: &["on-request", "on-response"],
};
/// `observer`
pub const OBSERVER: ExportInterface = ExportInterface {
    name: "observer",
    functions: &["on-event", "flush"],
};

/// 全部可导出接口。
pub const EXPORT_INTERFACES: &[ExportInterface] = &[
    UI_DECL, PROVIDER, ROUTER, MCP_HUB, WEBSEARCH, SKILLS_HUB, AGENT, MIDDLEWARE, OBSERVER,
];

/// 一个 world：导入哪些宿主接口、导出哪些槽位接口。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct World {
    /// world 名。
    pub name: &'static str,
    /// 槽位名（与 `plugin.toml` 的 `[[modules]].slot` 一致）。
    pub slot: &'static str,
    /// 是否属于 `local-base` 系列（可导入 `host-local-probe`）。
    pub local: bool,
    /// 导出的接口（含 `ui-decl`）。
    pub exports: &'static [ExportInterface],
}

/// 8 个槽位 world（WIT 末尾的 `world *-plugin` 声明）。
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
        name: "websearch-plugin",
        slot: "websearch",
        local: false,
        exports: &[UI_DECL, WEBSEARCH],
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

/// 按 world 名查表。
pub fn world(name: &str) -> Option<&'static World> {
    WORLDS.iter().find(|w| w.name == name)
}

/// 按槽位名查 world。
pub fn world_for_slot(slot: &str) -> Option<&'static World> {
    WORLDS.iter().find(|w| w.slot == slot)
}

/// 槽位对应的主导出接口（`ui-decl` 之外的那个）。
pub fn slot_interface(slot: &str) -> Option<&'static ExportInterface> {
    world_for_slot(slot).and_then(|w| w.exports.iter().find(|i| i.name != UI_DECL.name))
}

/// 导出名：`zenpie:plugin/<interface>@<version>#<function>`（§3）。
pub fn export_name(interface: &str, function: &str) -> String {
    format!("zenpie:plugin/{interface}@{WIT_VERSION}#{function}")
}

/// 解析导出名，返回 `(interface, function)`；不是 WIT 导出名时返回 `None`。
pub fn parse_export_name(name: &str) -> Option<(&str, &str)> {
    let rest = name.strip_prefix("zenpie:plugin/")?;
    let (iface, rest) = rest.split_once('@')?;
    let (version, function) = rest.split_once('#')?;
    (version == WIT_VERSION).then_some((iface, function))
}

/// 按导入模块与字段名查表（宿主链接期校验用，§7 第 2 条）。
pub fn import(module: &str, name: &str) -> Option<&'static CoreFn> {
    let table = match module {
        HOST_MODULE => HOST_IMPORTS,
        LOCAL_PROBE_MODULE => LOCAL_PROBE_IMPORTS,
        ABI_MODULE => ABI_IMPORTS,
        _ => return None,
    };
    table.iter().find(|f| f.name == name)
}

/// `zenpie:abi` 自定义段的载荷（§2）。
///
/// 手写最小 JSON 解析会引入歧义；这里只定义字段，解析交给调用方的 JSON 库。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbiSection {
    /// 本规范版本（`major.minor`）。
    pub abi: String,
    /// WIT 包标识。
    pub wit: String,
    /// 实现的 world 列表。
    pub worlds: Vec<String>,
    /// 生成该模块的 SDK 与版本（仅诊断）。
    pub sdk: String,
}

/// 把返回值打包成 i64：高 32 位指针、低 32 位长度（§5.1）。
pub const fn pack_ptr_len(ptr: u32, len: u32) -> i64 {
    (((ptr as u64) << 32) | len as u64) as i64
}

/// 拆开 [`pack_ptr_len`]。
pub const fn unpack_ptr_len(packed: i64) -> (u32, u32) {
    let v = packed as u64;
    ((v >> 32) as u32, (v & 0xFFFF_FFFF) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_name_roundtrip() {
        let name = export_name("websearch", "search");
        assert_eq!(name, "zenpie:plugin/websearch@0.1.0#search");
        assert_eq!(parse_export_name(&name), Some(("websearch", "search")));
        assert_eq!(
            parse_export_name("zenpie:plugin/websearch@9.9.9#search"),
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
            "websearch",
            "skills",
            "provider",
            "agent",
            "middleware",
            "observer",
        ] {
            assert_eq!(
                WORLDS.iter().filter(|w| w.slot == slot).count(),
                1,
                "{slot}"
            );
            assert!(slot_interface(slot).is_some());
        }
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
}
