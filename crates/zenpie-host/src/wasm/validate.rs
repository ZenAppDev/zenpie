//! Stage 4 实例化之前的静态校验（03-plugin-abi.md 的「加载器的七个阶段」一节）。全程只解析字节，**不执行任何插件代码**。

use std::collections::BTreeSet;

use thiserror::Error;
use wasmi::{ExternType, Module, ValType};
use zenpie_abi::core::{
    self, AbiGeneration, CUSTOM_SECTION, CoreSig, CoreType, EXPORT_ALLOC, EXPORT_FREE,
    EXPORT_MEMORY, SIG_ALLOC, SIG_FREE, SIG_JSON, World,
};

use crate::{Manifest, Slot};

/// Wasm 插件加载失败。错误码稳定，供插件中心与诊断展示。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum LoadError {
    /// 字节码未通过 `wasmi` 校验（含越界特性 SIMD / memory64）。
    #[error("模块编译失败：{0}")]
    Compile(String),
    /// 缺少 `zenpie:abi` 自定义段。
    #[error("缺少 zenpie:abi 自定义段")]
    AbiSectionMissing,
    /// 出现多个 `zenpie:abi` 自定义段。
    #[error("zenpie:abi 自定义段必须唯一，实际 {0} 个")]
    AbiSectionDuplicate(usize),
    /// 自定义段不是合法 JSON 或缺字段。
    #[error("zenpie:abi 自定义段不合法：{0}")]
    AbiSectionInvalid(String),
    /// ABI / WIT 版本不兼容。
    #[error("ABI 版本不兼容：模块声明 abi={abi} wit={wit}，清单 abi_version={manifest}")]
    AbiIncompatible {
        /// 模块声明的 abi。
        abi: String,
        /// 模块声明的 wit。
        wit: String,
        /// 清单的 abi_version。
        manifest: String,
    },
    /// 自定义段的 world 没有覆盖清单的全部槽位。
    #[error("模块没有实现槽位 `{slot}` 对应的 world")]
    AbiWorldMissing {
        /// 未覆盖的槽位。
        slot: String,
    },
    /// 导入了白名单外的模块或函数（WASI / wasm-bindgen 等）。
    #[error(
        "导入 `{module}::{name}` 不在 Core Wasm ABI 白名单内（插件可能依赖了 WASI 或 wasm-bindgen，请改用 zenpie-plugin 提供的宿主能力）"
    )]
    AbiImportUnknown {
        /// 导入模块名。
        module: String,
        /// 导入字段名。
        name: String,
    },
    /// 导入签名与常量表不一致，或导入了非函数实体。
    #[error("导入 `{module}::{name}` 签名不符")]
    AbiImportSignature {
        /// 导入模块名。
        module: String,
        /// 导入字段名。
        name: String,
    },
    /// 缺少必须的导出。
    #[error("缺少导出 `{0}`")]
    AbiExportMissing(String),
    /// 导出签名不符。
    #[error("导出 `{0}` 签名不符")]
    AbiExportSignature(String),
    /// 模块带 `start` 段（实例化会执行插件代码）。
    #[error("模块带 start 段，实例化前不得执行插件代码")]
    StartSectionForbidden,
    /// 初始线性内存超过上限。
    #[error("初始线性内存 {pages} 页超过上限 {limit} 页")]
    MemoryTooLarge {
        /// 初始页数。
        pages: u64,
        /// 上限页数。
        limit: u64,
    },
    /// 当前宿主不支持该插件形态（`rust-dylib` 后端尚未落地）。
    #[error("当前宿主不支持插件形态 `{0}`")]
    UnsupportedKind(String),
    /// 读取产物失败。
    #[error("读取 `{path}` 失败：{reason}")]
    Io {
        /// 路径。
        path: String,
        /// 原因。
        reason: String,
    },
    /// 加载时重新计算的摘要与 Stage 1 / 信任账本不一致（扫描后被篡改）。
    #[error("加载时摘要 {actual} 与已确认的 {expected} 不一致")]
    DigestMismatch {
        /// 已确认的摘要。
        expected: String,
        /// 加载时重新计算的摘要。
        actual: String,
    },
    /// 该插件此前初始化崩溃，已被隔离（Stage 7）。
    #[error("插件 `{0}` 已因初始化崩溃被隔离")]
    Quarantined(String),
    /// 宿主处于安全模式，跳过第三方插件（Stage 7）。
    #[error("宿主处于安全模式，跳过插件加载")]
    SafeMode,
    /// 首次实例化失败（Stage 4 后半段）。
    #[error("实例化失败：{0}")]
    Instantiate(String),
}

impl LoadError {
    /// 稳定错误码。
    pub const fn code(&self) -> &'static str {
        match self {
            LoadError::Compile(_) => "wasm_compile_failed",
            LoadError::AbiSectionMissing => "abi_section_missing",
            LoadError::AbiSectionDuplicate(_) => "abi_section_duplicate",
            LoadError::AbiSectionInvalid(_) => "abi_section_invalid",
            LoadError::AbiIncompatible { .. } => "abi_incompatible",
            LoadError::AbiWorldMissing { .. } => "abi_world_missing",
            LoadError::AbiImportUnknown { .. } => "abi_import_unknown",
            LoadError::AbiImportSignature { .. } => "abi_import_signature",
            LoadError::AbiExportMissing(_) => "abi_export_missing",
            LoadError::AbiExportSignature(_) => "abi_export_signature",
            LoadError::StartSectionForbidden => "start_section_forbidden",
            LoadError::MemoryTooLarge { .. } => "memory_too_large",
            LoadError::UnsupportedKind(_) => "unsupported_kind",
            LoadError::Io { .. } => "io",
            LoadError::DigestMismatch { .. } => "digest_mismatch",
            LoadError::Quarantined(_) => "quarantined",
            LoadError::SafeMode => "safe_mode",
            LoadError::Instantiate(_) => "instantiate_failed",
        }
    }
}

/// 解析后的 `zenpie:abi` 自定义段。
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct AbiSection {
    /// 规范版本。
    pub abi: String,
    /// WIT 包标识。
    pub wit: String,
    /// 实现的 world。
    pub worlds: Vec<String>,
    /// SDK 标识（仅诊断）。
    #[serde(default)]
    pub sdk: String,
}

impl AbiSection {
    /// 本模块所属的 ABI 代（静态校验通过的模块一定有）。宿主按它拼导出名调用插件。
    pub fn generation(&self) -> Option<&'static AbiGeneration> {
        core::generation(&self.abi, &self.wit)
    }
}

fn core_val_type(t: &CoreType) -> ValType {
    match t {
        CoreType::I32 => ValType::I32,
        CoreType::I64 => ValType::I64,
    }
}

fn func_matches(ty: &ExternType, sig: CoreSig) -> bool {
    let ExternType::Func(f) = ty else {
        return false;
    };
    f.params().len() == sig.params.len()
        && f.results().len() == sig.results.len()
        && f.params()
            .iter()
            .zip(sig.params)
            .all(|(actual, expected)| *actual == core_val_type(expected))
        && f.results()
            .iter()
            .zip(sig.results)
            .all(|(actual, expected)| *actual == core_val_type(expected))
}

/// 清单槽位要求的 world。
pub(crate) fn required_worlds(manifest: &Manifest) -> Vec<(Slot, &'static World)> {
    manifest
        .modules
        .iter()
        .filter_map(|m| core::world_for_slot(m.slot.as_str()).map(|w| (m.slot, w)))
        .collect()
}

/// 跑完03-plugin-abi.md 的「加载器的七个阶段」一节里校验阶段的第 1–4 项。返回解析后的自定义段。
///
/// 与规范的一处细化：`ui-decl` 导出只在清单声明了 `[ui]` 或 `decl_version` 时强制要求；
/// 无界面的插件（多数 `provider` / `observer`）不必为了凑 world 导出空实现。
pub fn validate_module(
    module: &Module,
    bytes: &[u8],
    manifest: &Manifest,
    max_memory_pages: u64,
) -> Result<AbiSection, LoadError> {
    // 第 1 项：自定义段
    let sections: Vec<&[u8]> = module
        .custom_sections()
        .filter(|s| s.name() == CUSTOM_SECTION)
        .map(|s| s.data())
        .collect();
    let data = match sections.as_slice() {
        [] => return Err(LoadError::AbiSectionMissing),
        [one] => *one,
        many => return Err(LoadError::AbiSectionDuplicate(many.len())),
    };
    let section: AbiSection =
        serde_json::from_slice(data).map_err(|e| LoadError::AbiSectionInvalid(e.to_string()))?;
    // 按段里的 abi / wit 选出对应的代（当前仅 1.0），之后的导入导出都按这一代的命名核对
    let generation = match core::generation(&section.abi, &section.wit) {
        Some(g) if section.abi == manifest.abi_version => g,
        _ => {
            return Err(LoadError::AbiIncompatible {
                abi: section.abi,
                wit: section.wit,
                manifest: manifest.abi_version.clone(),
            });
        }
    };
    let declared: BTreeSet<&str> = section.worlds.iter().map(String::as_str).collect();
    let required = required_worlds(manifest);
    for (slot, world) in &required {
        if !declared.contains(world.name) {
            return Err(LoadError::AbiWorldMissing {
                slot: slot.as_str().to_string(),
            });
        }
        if !core::world_supported_in_generation(world.name, generation) {
            return Err(LoadError::AbiIncompatible {
                abi: section.abi,
                wit: section.wit,
                manifest: manifest.abi_version.clone(),
            });
        }
    }
    let local_allowed = !required.is_empty() && required.iter().all(|(_, w)| w.local);
    let mcp_stdio_allowed = !required.is_empty()
        && required.iter().all(|(slot, _)| *slot == Slot::Mcp)
        && manifest.capabilities.mcp_stdio;

    // 第 2 项：导入白名单与签名
    for import in module.imports() {
        let (m, n) = (import.module(), import.name());
        let unknown = || LoadError::AbiImportUnknown {
            module: m.to_string(),
            name: n.to_string(),
        };
        if generation.is_local_probe(m) && !local_allowed {
            return Err(unknown());
        }
        if m == generation.host_module && n == "mcp-stdio-call" && !mcp_stdio_allowed {
            return Err(unknown());
        }
        let entry = generation.import(m, n).ok_or_else(unknown)?;
        if !func_matches(import.ty(), entry.sig) {
            return Err(LoadError::AbiImportSignature {
                module: m.to_string(),
                name: n.to_string(),
            });
        }
    }

    // 第 3 项：必须导出
    let export_ty = |name: &str| {
        module
            .exports()
            .find(|e| e.name() == name)
            .map(|e| e.ty().clone())
    };
    match export_ty(EXPORT_MEMORY) {
        Some(ExternType::Memory(mem)) => {
            if mem.minimum() > max_memory_pages {
                return Err(LoadError::MemoryTooLarge {
                    pages: mem.minimum(),
                    limit: max_memory_pages,
                });
            }
        }
        Some(_) => return Err(LoadError::AbiExportSignature(EXPORT_MEMORY.to_string())),
        None => return Err(LoadError::AbiExportMissing(EXPORT_MEMORY.to_string())),
    }
    for (name, sig) in [(EXPORT_ALLOC, SIG_ALLOC), (EXPORT_FREE, SIG_FREE)] {
        let ty = export_ty(name).ok_or_else(|| LoadError::AbiExportMissing(name.to_string()))?;
        if !func_matches(&ty, sig) {
            return Err(LoadError::AbiExportSignature(name.to_string()));
        }
    }
    let wants_ui = manifest.ui.is_some() || manifest.decl_version.is_some();
    let mut ui_validated = false;
    for (_, world) in &required {
        for iface in world.exports {
            if iface.name == core::UI_DECL.name {
                if !wants_ui {
                    continue;
                }
                ui_validated = true;
            }
            for f in iface.functions {
                let name = generation.export_name(iface.name, f);
                let ty =
                    export_ty(&name).ok_or_else(|| LoadError::AbiExportMissing(name.clone()))?;
                if !func_matches(&ty, SIG_JSON) {
                    return Err(LoadError::AbiExportSignature(name));
                }
            }
        }
    }
    if wants_ui && !ui_validated {
        for f in core::UI_DECL.functions {
            let name = generation.export_name(core::UI_DECL.name, f);
            let ty = export_ty(&name).ok_or_else(|| LoadError::AbiExportMissing(name.clone()))?;
            if !func_matches(&ty, SIG_JSON) {
                return Err(LoadError::AbiExportSignature(name));
            }
        }
    }

    // 第 4 项：start 段（wasmi 不暴露，用 wasmparser 预扫；规范保证 start 段必在 code/data 之前，遇 code/data 即可提前终止）
    for payload in wasmparser::Parser::new(0).parse_all(bytes) {
        match payload {
            Ok(wasmparser::Payload::StartSection { .. }) => {
                return Err(LoadError::StartSectionForbidden);
            }
            Ok(
                wasmparser::Payload::CodeSectionStart { .. } | wasmparser::Payload::DataSection(_),
            ) => break,
            Ok(_) => {}
            Err(e) => return Err(LoadError::Compile(e.to_string())),
        }
    }
    Ok(section)
}
