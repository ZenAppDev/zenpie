use std::collections::BTreeSet;

use thiserror::Error;
use wasmi::{ExternType, Module, ValType};
use zenpie_abi::core::{
    self, AbiGeneration, CUSTOM_SECTION, CoreSig, CoreType, EXPORT_ALLOC, EXPORT_FREE,
    EXPORT_MEMORY, SIG_ALLOC, SIG_FREE, SIG_JSON, World,
};

use crate::{Manifest, Slot};

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum LoadError {
    #[error("模块编译失败：{0}")]
    Compile(String),
    #[error("缺少 zenpie:abi 自定义段")]
    AbiSectionMissing,
    #[error("zenpie:abi 自定义段必须唯一，实际 {0} 个")]
    AbiSectionDuplicate(usize),
    #[error("zenpie:abi 自定义段不合法：{0}")]
    AbiSectionInvalid(String),
    #[error("ABI 版本不兼容：模块声明 abi={abi} wit={wit}，清单 abi_version={manifest}")]
    AbiIncompatible {
        abi: String,
        wit: String,
        manifest: String,
    },
    #[error("模块没有实现槽位 `{slot}` 对应的 world")]
    AbiWorldMissing { slot: String },
    #[error(
        "导入 `{module}::{name}` 不在 Core Wasm ABI 白名单内（插件可能依赖了 WASI 或 wasm-bindgen，请改用 zenpie-plugin 提供的宿主能力）"
    )]
    AbiImportUnknown { module: String, name: String },
    #[error("导入 `{module}::{name}` 签名不符")]
    AbiImportSignature { module: String, name: String },
    #[error("缺少导出 `{0}`")]
    AbiExportMissing(String),
    #[error("导出 `{0}` 签名不符")]
    AbiExportSignature(String),
    #[error("模块带 start 段，实例化前不得执行插件代码")]
    StartSectionForbidden,
    #[error("初始线性内存 {pages} 页超过上限 {limit} 页")]
    MemoryTooLarge { pages: u64, limit: u64 },
    #[error("当前宿主不支持插件形态 `{0}`")]
    UnsupportedKind(String),
    #[error("读取 `{path}` 失败：{reason}")]
    Io { path: String, reason: String },
    #[error("加载时摘要 {actual} 与已确认的 {expected} 不一致")]
    DigestMismatch { expected: String, actual: String },
    #[error("插件 `{0}` 已因初始化崩溃被隔离")]
    Quarantined(String),
    #[error("宿主处于安全模式，跳过插件加载")]
    SafeMode,
    #[error("实例化失败：{0}")]
    Instantiate(String),
}

impl LoadError {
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

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct AbiSection {
    pub abi: String,
    pub wit: String,
    pub worlds: Vec<String>,
    #[serde(default)]
    pub sdk: String,
}

impl AbiSection {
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

pub(crate) fn required_worlds(manifest: &Manifest) -> Vec<(Slot, &'static World)> {
    manifest
        .modules
        .iter()
        .filter_map(|m| core::world_for_slot(m.slot.as_str()).map(|w| (m.slot, w)))
        .collect()
}

pub fn validate_module(
    module: &Module,
    bytes: &[u8],
    manifest: &Manifest,
    max_memory_pages: u64,
) -> Result<AbiSection, LoadError> {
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
    let section: AbiSection = zenpie_x::json::from_slice(data)
        .map_err(|e| LoadError::AbiSectionInvalid(e.to_string()))?;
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
