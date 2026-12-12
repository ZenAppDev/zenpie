//! Core Wasm ABI 常量表（[`docs/architecture/03-plugin-abi.md`](../../../docs/architecture/03-plugin-abi.md) §4）。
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
///
/// `1.0` 起按 SemVer 演进（03-plugin-abi.md §8.1、ADR-0006、ADR-0010）：次版本只允许 WIT 新增可选接口/方法与
/// record 尾部可选字段，删改已有签名必须升主版本。
pub const ABI_VERSION: &str = "1.2";

/// 对应的 WIT 包标识（§2 的 `wit` 字段）。
pub const WIT_PACKAGE: &str = "zenpie:plugin@1.2.0";

/// WIT 包版本，拼进 Core 模块名（§3）。
pub const WIT_VERSION: &str = "1.2.0";

/// 自定义段名（§2）。
pub const CUSTOM_SECTION: &str = "zenpie:abi";

/// ABI 运行时导入模块（§3，不在 WIT 内）：`take` 与 `return`。
pub const ABI_MODULE: &str = "zenpie:abi@1.2";

/// 宿主导入模块：`zenpie:plugin/host@1.2.0`。
pub const HOST_MODULE: &str = "zenpie:plugin/host@1.2.0";

/// 本地只读探测导入模块：`zenpie:plugin/host-local-probe@1.2.0`（仅 `local-base` 系列 world）。
pub const LOCAL_PROBE_MODULE: &str = "zenpie:plugin/host-local-probe@1.2.0";

/// 宿主兼容的一个 ABI 版本：同一张函数表在 Core 层的全部命名（`03-plugin-abi.md` §8.1）。
///
/// 同主版本下的 `1.x` 次版本复用同一套基础函数表与 JSON 编码，仅模块名与导出名里的版本号不同，
/// 因此宿主把同一套导入实现按代别名挂载即可兼容同主版本下的多个次版本。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AbiGeneration {
    /// `zenpie:abi` 段与 `plugin.toml` 里的 `abi_version`（`major.minor`）。
    pub abi: &'static str,
    /// `zenpie:abi` 段里的 `wit`。
    pub wit_package: &'static str,
    /// 拼进导入模块名与导出名的 WIT 包版本。
    pub wit_version: &'static str,
    /// ABI 运行时导入模块。
    pub abi_module: &'static str,
    /// 宿主导入模块。
    pub host_module: &'static str,
    /// 本地只读探测导入模块。
    pub local_probe_module: &'static str,
}

impl AbiGeneration {
    /// 导出名：`zenpie:plugin/<interface>@<version>#<function>`（§3）。
    pub fn export_name(&self, interface: &str, function: &str) -> String {
        format!("zenpie:plugin/{interface}@{}#{function}", self.wit_version)
    }

    /// 按导入模块与字段名查表；模块名不属于本代或函数在本代尚未引入时返回 `None`。
    pub fn import(&self, module: &str, name: &str) -> Option<&'static CoreFn> {
        let table = if module == self.host_module {
            if !host_import_supported_in_generation(name, self) {
                return None;
            }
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

    /// 是否为本地只读探测模块。
    pub fn is_local_probe(&self, module: &str) -> bool {
        module == self.local_probe_module
    }
}

/// 当前代（`1.2`）：在 `1.1` 基础上新增受控浏览器扩展通道宿主原语
/// （`browser-list` / `browser-call` / `browser-ext-control`）。
pub const CURRENT: AbiGeneration = AbiGeneration {
    abi: ABI_VERSION,
    wit_package: WIT_PACKAGE,
    wit_version: WIT_VERSION,
    abi_module: ABI_MODULE,
    host_module: HOST_MODULE,
    local_probe_module: LOCAL_PROBE_MODULE,
};

/// `1.1` 稳定代：新增 `protocol` 独占槽位的次版本演进（ADR-0010）。
///
/// 不包含 `1.2` 新增的 `browser-*` 宿主导入，存量 `1.1` 插件无需重编即可加载。
pub const LEGACY_1_1: AbiGeneration = AbiGeneration {
    abi: "1.1",
    wit_package: "zenpie:plugin@1.1.0",
    wit_version: "1.1.0",
    abi_module: "zenpie:abi@1.1",
    host_module: "zenpie:plugin/host@1.1.0",
    local_probe_module: "zenpie:plugin/host-local-probe@1.1.0",
};

/// `1.0` 稳定代：v0.3.x / v0.4.x 时期发布的插件。
///
/// 不包含 `1.1+` 的 `protocol-plugin` world 与 `1.2+` 的 `browser-*` 宿主导入，
/// 存量插件无需重编即可加载。
pub const LEGACY_1_0: AbiGeneration = AbiGeneration {
    abi: "1.0",
    wit_package: "zenpie:plugin@1.0.0",
    wit_version: "1.0.0",
    abi_module: "zenpie:abi@1.0",
    host_module: "zenpie:plugin/host@1.0.0",
    local_probe_module: "zenpie:plugin/host-local-probe@1.0.0",
};

/// 宿主当前支持的全部 ABI 代，当前代在前。
///
/// 预发布 `0.1` 兼容代已退役（ADR-0011），宿主仅支持 `1.0` 起按 SemVer 演进的代。
pub const GENERATIONS: &[AbiGeneration] = &[CURRENT, LEGACY_1_1, LEGACY_1_0];

/// 按 `zenpie:abi` 段的 `abi` / `wit` 字段找到对应的代（两者都精确匹配）。
///
/// WIT 包版本拼在导入模块名里（§3），所以每一代都要显式登记：宿主把历史次版本代
/// 一起列进 [`GENERATIONS`]，旧插件照常加载，这正是 SemVer 次版本兼容的落地方式。
pub fn generation(abi: &str, wit: &str) -> Option<&'static AbiGeneration> {
    GENERATIONS
        .iter()
        .find(|g| g.abi == abi && g.wit_package == wit)
}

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
    json("browser-list"),
    json("browser-call"),
    json("browser-ext-control"),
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
/// `protocol`（`1.1` 新增：网关独占 M×N 协议转换槽位，ADR-0010）
pub const PROTOCOL: ExportInterface = ExportInterface {
    name: "protocol",
    functions: &["capabilities", "translate-request", "translate-response"],
};
/// `tools`（多例工具槽位，经宿主反射为标准 `/mcp` 工具）
pub const TOOLS: ExportInterface = ExportInterface {
    name: "tools",
    functions: &["discover-tools", "load-tool-schema", "call-tool"],
};

/// 全部可导出接口。
pub const EXPORT_INTERFACES: &[ExportInterface] = &[
    UI_DECL, PROVIDER, ROUTER, MCP_HUB, SKILLS_HUB, AGENT, MIDDLEWARE, OBSERVER, PROTOCOL, TOOLS,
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

/// 9 个槽位 world（WIT 末尾的 `world *-plugin` 声明）。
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

fn abi_at_least(abi: &str, min_major: u32, min_minor: u32) -> bool {
    let Some((maj, min)) = abi.split_once('.') else {
        return false;
    };
    matches!(
        (maj.parse::<u32>(), min.parse::<u32>()),
        (Ok(maj), Ok(min)) if maj == min_major && min >= min_minor
    )
}

/// 判断指定 ABI 代是否允许导入该 `host` 函数
/// （`browser-list` / `browser-call` / `browser-ext-control` 为 `1.2` 起新增）。
pub fn host_import_supported_in_generation(name: &str, generation: &AbiGeneration) -> bool {
    match name {
        "browser-list" | "browser-call" | "browser-ext-control" => {
            abi_at_least(generation.abi, 1, 2)
        }
        _ => true,
    }
}

/// 判断指定 ABI 代是否允许实现该 world（`protocol-plugin` 为 `1.1` 起新增）。
pub fn world_supported_in_generation(world_name: &str, generation: &AbiGeneration) -> bool {
    if world_name == "protocol-plugin" {
        abi_at_least(generation.abi, 1, 1)
    } else {
        true
    }
}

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

/// 当前代的导出名：`zenpie:plugin/<interface>@<version>#<function>`（§3）。
pub fn export_name(interface: &str, function: &str) -> String {
    CURRENT.export_name(interface, function)
}

/// 解析当前代的导出名，返回 `(interface, function)`；不是 WIT 导出名时返回 `None`。
pub fn parse_export_name(name: &str) -> Option<(&str, &str)> {
    let rest = name.strip_prefix("zenpie:plugin/")?;
    let (iface, rest) = rest.split_once('@')?;
    let (version, function) = rest.split_once('#')?;
    (version == WIT_VERSION).then_some((iface, function))
}

/// 按导入模块与字段名查当前代的表（宿主链接期校验用，§7 第 2 条）。
pub fn import(module: &str, name: &str) -> Option<&'static CoreFn> {
    CURRENT.import(module, name)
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
        let name = export_name("mcp-hub", "call-tool");
        assert_eq!(name, "zenpie:plugin/mcp-hub@1.2.0#call-tool");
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
        assert!(world_supported_in_generation(
            "protocol-plugin",
            &LEGACY_1_1
        ));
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
        for name in ["browser-list", "browser-call", "browser-ext-control"] {
            assert_eq!(import(HOST_MODULE, name).map(|f| f.sig), Some(SIG_JSON));
        }
        assert_eq!(
            import(HOST_MODULE, "body-read-chunk").map(|f| f.convention),
            Some(Convention::RawBytes)
        );
        assert!(import("env", "abort").is_none());
        assert!(import(ABI_MODULE, "take").is_some());
    }

    #[test]
    fn generations_share_one_function_table() {
        assert_eq!(GENERATIONS, &[CURRENT, LEGACY_1_1, LEGACY_1_0]);
        for g in GENERATIONS {
            assert_eq!(
                g.import(g.host_module, "http-send").map(|f| f.sig),
                Some(SIG_JSON)
            );
            assert!(g.import(g.abi_module, "take").is_some());
            assert!(g.is_local_probe(g.local_probe_module));
            assert!(g.wit_package.ends_with(g.wit_version));
        }
        for name in ["browser-list", "browser-call", "browser-ext-control"] {
            assert_eq!(
                CURRENT.import(CURRENT.host_module, name).map(|f| f.sig),
                Some(SIG_JSON),
                "1.2 必须允许导入 {name}"
            );
            assert!(
                LEGACY_1_1.import(LEGACY_1_1.host_module, name).is_none(),
                "1.1 不得允许导入 {name}"
            );
            assert!(
                LEGACY_1_0.import(LEGACY_1_0.host_module, name).is_none(),
                "1.0 不得允许导入 {name}"
            );
        }
        assert_eq!(
            CURRENT.export_name("mcp-hub", "call-tool"),
            "zenpie:plugin/mcp-hub@1.2.0#call-tool"
        );
        assert_eq!(
            LEGACY_1_1.export_name("mcp-hub", "call-tool"),
            "zenpie:plugin/mcp-hub@1.1.0#call-tool"
        );
        assert_eq!(
            LEGACY_1_0.export_name("mcp-hub", "call-tool"),
            "zenpie:plugin/mcp-hub@1.0.0#call-tool"
        );
        assert!(CURRENT.import(LEGACY_1_1.host_module, "log").is_none());
        assert!(CURRENT.import(LEGACY_1_0.host_module, "log").is_none());
        assert!(CURRENT.import("zenpie:plugin/host@0.1.0", "log").is_none());
    }

    #[test]
    fn generation_lookup_is_exact() {
        let cur = |abi| generation(abi, WIT_PACKAGE);
        assert_eq!(cur("1.2"), Some(&CURRENT));
        assert_eq!(cur("1.9"), None, "插件要求的次版本高于宿主");
        assert_eq!(cur("2.0"), None);
        assert_eq!(generation("1.1", "zenpie:plugin@1.1.0"), Some(&LEGACY_1_1));
        assert_eq!(generation("1.0", "zenpie:plugin@1.0.0"), Some(&LEGACY_1_0));
        assert_eq!(
            generation("0.1", "zenpie:plugin@0.1.0"),
            None,
            "预发布 0.1 代已不再支持"
        );
        assert_eq!(generation("0.2", "zenpie:plugin@0.1.0"), None);
        assert_eq!(
            generation("1.2", "zenpie:plugin@1.1.0"),
            None,
            "abi 与 wit 必须同代"
        );
        assert_eq!(
            generation("1.1", "zenpie:plugin@1.0.0"),
            None,
            "abi 与 wit 必须同代"
        );
    }
}
