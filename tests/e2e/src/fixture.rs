use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use zenpie_host::{
    ABI_VERSION, Activation, Capabilities, Cardinality, DECL_VERSION, Limits, Manifest, ModuleDecl,
    NavSlot, PluginKind, SCHEMA_VERSION, Slot, Ui,
};

const DEFAULT_WASM_BYTES: &[u8] = b"\0asm\x01\x00\x00\x00";
const DEFAULT_DYLIB_BYTES: &[u8] = b"ZENPIE_FAKE_DYLIB_STUB";
const DEFAULT_ICON_SVG: &[u8] =
    b"<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 16 16\"><rect width=\"16\" height=\"16\"/></svg>";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleSpec {
    pub slot: Slot,
    pub name: String,
    pub cardinality: Cardinality,
}

impl ModuleSpec {
    pub fn new(slot: Slot, name: impl Into<String>) -> Self {
        Self {
            slot,
            name: name.into(),
            cardinality: slot.cardinality(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginSpec {
    pub id: String,
    pub name: String,
    pub version: String,
    pub abi_version: String,
    pub decl_version: Option<String>,
    pub kind: PluginKind,
    pub activation: Activation,
    pub repository: String,
    pub description: String,
    pub license: Option<String>,
    pub min_host_version: Option<String>,
    pub modules: Vec<ModuleSpec>,
    pub ui: Option<Ui>,
    pub capabilities: Capabilities,
    pub limits: Limits,
    pub source: String,
    pub emit_entry_file: bool,
    pub custom_entry_bytes: Option<Vec<u8>>,
    pub custom_icon_bytes: Option<Vec<u8>>,
    pub assets: BTreeMap<String, Vec<u8>>,
    pub runtime_data: BTreeMap<String, Vec<u8>>,
    pub extra_files: BTreeMap<String, Vec<u8>>,
}

impl PluginSpec {
    pub fn new(id: impl Into<String>, slot: Slot) -> Self {
        let id = id.into();
        let repository = "https://github.com/ZenAppDev/zenpie-plugins".to_string();
        let version = "0.1.0".to_string();
        let source = repository.clone();
        Self {
            name: id.clone(),
            id,
            version,
            abi_version: if slot == Slot::Protocol {
                ABI_VERSION.to_string()
            } else {
                "1.0".to_string()
            },
            decl_version: None,
            kind: PluginKind::Wasm,
            activation: Activation::Lazy,
            repository,
            description: "zenpie e2e fixture plugin".to_string(),
            license: Some("MIT".to_string()),
            min_host_version: None,
            modules: vec![ModuleSpec::new(slot, "default")],
            ui: None,
            capabilities: Capabilities::default(),
            limits: Limits::default(),
            source,
            emit_entry_file: true,
            custom_entry_bytes: None,
            custom_icon_bytes: None,
            assets: BTreeMap::new(),
            runtime_data: BTreeMap::new(),
            extra_files: BTreeMap::new(),
        }
    }

    #[must_use]
    pub fn version(mut self, version: impl Into<String>) -> Self {
        self.version = version.into();
        self
    }

    #[must_use]
    pub fn kind(mut self, kind: PluginKind) -> Self {
        self.kind = kind;
        self
    }

    #[must_use]
    pub fn activation(mut self, activation: Activation) -> Self {
        self.activation = activation;
        self
    }

    #[must_use]
    pub fn repository_and_source(
        mut self,
        repository: impl Into<String>,
        source: impl Into<String>,
    ) -> Self {
        self.repository = repository.into();
        self.source = source.into();
        self
    }

    #[must_use]
    pub fn source(mut self, source: impl Into<String>) -> Self {
        self.source = source.into();
        self
    }

    #[must_use]
    pub fn min_host_version(mut self, min: impl Into<String>) -> Self {
        self.min_host_version = Some(min.into());
        self
    }

    #[must_use]
    pub fn capability_ui(mut self, layout: impl Into<String>, label: impl Into<String>) -> Self {
        self.decl_version = Some(DECL_VERSION.to_string());
        self.ui = Some(Ui {
            nav_slot: NavSlot::Capability,
            layout: Some(layout.into()),
            label: Some(label.into()),
            icon: "icon.svg".to_string(),
        });
        self
    }

    #[must_use]
    pub fn allow_hosts(mut self, hosts: &[&str]) -> Self {
        self.capabilities.http_allow_hosts = hosts.iter().map(|s| (*s).to_string()).collect();
        self
    }

    #[must_use]
    pub fn use_slots(mut self, slots: &[Slot]) -> Self {
        self.capabilities.use_slots = slots.to_vec();
        self
    }

    #[must_use]
    pub fn with_storage(mut self, enabled: bool) -> Self {
        self.capabilities.storage = enabled;
        self
    }

    #[must_use]
    pub fn agent_paths(mut self, paths: &[&str]) -> Self {
        self.capabilities.agent_paths = paths.iter().map(|s| (*s).to_string()).collect();
        self
    }

    #[must_use]
    pub fn probe_binaries(mut self, bins: &[&str]) -> Self {
        self.capabilities.probe_binaries = bins.iter().map(|s| (*s).to_string()).collect();
        self
    }

    #[must_use]
    pub fn entry_bytes(mut self, bytes: impl Into<Vec<u8>>) -> Self {
        self.custom_entry_bytes = Some(bytes.into());
        self
    }

    #[must_use]
    pub fn without_entry_file(mut self) -> Self {
        self.emit_entry_file = false;
        self
    }

    #[must_use]
    pub fn asset(mut self, rel_path: impl Into<String>, bytes: impl Into<Vec<u8>>) -> Self {
        self.assets.insert(rel_path.into(), bytes.into());
        self
    }

    #[must_use]
    pub fn runtime_data(mut self, rel_path: impl Into<String>, bytes: impl Into<Vec<u8>>) -> Self {
        self.runtime_data.insert(rel_path.into(), bytes.into());
        self
    }

    #[must_use]
    pub fn extra_file(mut self, rel_path: impl Into<String>, bytes: impl Into<Vec<u8>>) -> Self {
        self.extra_files.insert(rel_path.into(), bytes.into());
        self
    }

    pub fn to_manifest(&self) -> Manifest {
        Manifest {
            schema_version: SCHEMA_VERSION,
            id: self.id.clone(),
            name: self.name.clone(),
            version: self.version.clone(),
            abi_version: self.abi_version.clone(),
            decl_version: self.decl_version.clone(),
            kind: self.kind,
            activation: self.activation,
            repository: self.repository.clone(),
            description: self.description.clone(),
            license: self.license.clone(),
            min_host_version: self.min_host_version.clone(),
            replaces: Vec::new(),
            modules: self
                .modules
                .iter()
                .map(|m| ModuleDecl {
                    slot: m.slot,
                    name: m.name.clone(),
                    cardinality: m.cardinality,
                })
                .collect(),
            ui: self.ui.clone(),
            capabilities: self.capabilities.clone(),
            limits: self.limits.clone(),
        }
    }

    pub fn to_toml_string(&self) -> String {
        toml_edit::ser::to_string_pretty(&self.to_manifest())
            .expect("PluginSpec 序列化为 plugin.toml 不可失败")
    }

    pub fn write_to_dir(&self, target_dir: &Path) {
        fs::create_dir_all(target_dir).expect("创建夹具插件目录失败");
        fs::write(target_dir.join("plugin.toml"), self.to_toml_string())
            .expect("写入 plugin.toml 失败");

        if self.emit_entry_file
            && let Some(entry_name) = self.kind.entry_name()
        {
            let default_bytes = match self.kind {
                PluginKind::Declarative => &[][..],
                PluginKind::Wasm => DEFAULT_WASM_BYTES,
                PluginKind::RustDylib => DEFAULT_DYLIB_BYTES,
            };
            let bytes = self.custom_entry_bytes.as_deref().unwrap_or(default_bytes);
            fs::write(target_dir.join(entry_name), bytes).expect("写入插件入口产物失败");
        }

        if self
            .ui
            .as_ref()
            .is_some_and(|ui| ui.nav_slot == NavSlot::Capability)
        {
            let icon = self
                .custom_icon_bytes
                .as_deref()
                .unwrap_or(DEFAULT_ICON_SVG);
            fs::write(target_dir.join("icon.svg"), icon).expect("写入 icon.svg 失败");
        }

        for (rel, bytes) in &self.assets {
            write_nested(&target_dir.join("assets"), rel, bytes);
        }
        for (rel, bytes) in &self.runtime_data {
            write_nested(&target_dir.join("data"), rel, bytes);
        }
        for (rel, bytes) in &self.extra_files {
            write_nested(target_dir, rel, bytes);
        }
    }
}

fn write_nested(base: &Path, rel: &str, bytes: &[u8]) {
    let full = rel
        .split('/')
        .fold(base.to_path_buf(), |acc, seg| acc.join(seg));
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).expect("创建夹具嵌套父目录失败");
    }
    fs::write(&full, bytes).expect("写入夹具嵌套文件失败");
}
