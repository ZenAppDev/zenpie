//! 声明式夹具插件构建器（`docs/architecture/05-e2e-testing.md` 的「五层测试」一节）。
//!
//! 通过链式 API 在临时目录动态生成合规（或特定变异）的 `plugin.toml`、入口产物、
//! `icon.svg`、`assets/` 与运行期 `data/` 文件，使每个 E2E 场景只凸显自身关心的差异字段。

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

/// 单个模块的声明构建项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleSpec {
    /// 所属槽位。
    pub slot: Slot,
    /// 模块名。
    pub name: String,
    /// 基数（默认与槽位内置规则一致，也可在负向测试中覆盖）。
    pub cardinality: Cardinality,
}

impl ModuleSpec {
    /// 创建基数自动匹配槽位内置约束的模块声明。
    pub fn new(slot: Slot, name: impl Into<String>) -> Self {
        Self {
            slot,
            name: name.into(),
            cardinality: slot.cardinality(),
        }
    }
}

/// 夹具插件完整规格：既可转成 [`Manifest`]，也可一键写入磁盘目录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginSpec {
    /// 插件唯一标识。
    pub id: String,
    /// 展示名称。
    pub name: String,
    /// SemVer 版本号。
    pub version: String,
    /// 兼容 ABI 版本。
    pub abi_version: String,
    /// 声明式 UI 协议版本。
    pub decl_version: Option<String>,
    /// 插件形态。
    pub kind: PluginKind,
    /// 激活策略。
    pub activation: Activation,
    /// 清单自述仓库 URL。
    pub repository: String,
    /// 一句话描述。
    pub description: String,
    /// SPDX 许可证。
    pub license: Option<String>,
    /// 最低宿主版本。
    pub min_host_version: Option<String>,
    /// 模块列表。
    pub modules: Vec<ModuleSpec>,
    /// 声明式界面配置。
    pub ui: Option<Ui>,
    /// 权限声明。
    pub capabilities: Capabilities,
    /// 资源期望。
    pub limits: Limits,
    /// 宿主侧安装记录中的真实来源标识（用于 Stage 2 `Candidate.source`）。
    pub source: String,
    /// 是否生成形态对应的默认入口产物（置为 `false` 可模拟缺失 `plugin.wasm` 的损坏包）。
    pub emit_entry_file: bool,
    /// 自定义入口产物字节；为 `None` 时按 `kind` 填充默认占位字节。
    pub custom_entry_bytes: Option<Vec<u8>>,
    /// 自定义 `icon.svg` 字节；`ui.nav_slot == Capability` 时默认自动写出合法 SVG。
    pub custom_icon_bytes: Option<Vec<u8>>,
    /// `assets/` 下的相对路径文件集合（纳入联合 SHA-256）。
    pub assets: BTreeMap<String, Vec<u8>>,
    /// `data/` 下的运行期状态文件集合（**不**纳入联合 SHA-256）。
    pub runtime_data: BTreeMap<String, Vec<u8>>,
    /// 根目录附加杂项文件（如 `README.md`，**不**纳入联合 SHA-256）。
    pub extra_files: BTreeMap<String, Vec<u8>>,
}

impl PluginSpec {
    /// 创建带单个 `"default"` 模块的最小合法 Wasm 夹具插件规格。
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

    /// 设置版本号（`source` 代表绑定来源仓库/通道，常规同源升级不改变 `source`）。
    #[must_use]
    pub fn version(mut self, version: impl Into<String>) -> Self {
        self.version = version.into();
        self
    }

    /// 设置插件形态（`Declarative` / `Wasm` / `RustDylib`）。
    #[must_use]
    pub fn kind(mut self, kind: PluginKind) -> Self {
        self.kind = kind;
        self
    }

    /// 设置激活时机（`Eager` / `Lazy`）。
    #[must_use]
    pub fn activation(mut self, activation: Activation) -> Self {
        self.activation = activation;
        self
    }

    /// 设置清单 `repository` 与宿主安装记录 `source`。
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

    /// 单独覆盖宿主侧记录的安装来源（例如模拟同一清单被切换到 fork 源）。
    #[must_use]
    pub fn source(mut self, source: impl Into<String>) -> Self {
        self.source = source.into();
        self
    }

    /// 设置 `min_host_version`。
    #[must_use]
    pub fn min_host_version(mut self, min: impl Into<String>) -> Self {
        self.min_host_version = Some(min.into());
        self
    }

    /// 为独占总控插件挂载「能力中心」声明式界面与默认 `icon.svg`。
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

    /// 配置 `http_allow_hosts` 白名单。
    #[must_use]
    pub fn allow_hosts(mut self, hosts: &[&str]) -> Self {
        self.capabilities.http_allow_hosts = hosts.iter().map(|s| (*s).to_string()).collect();
        self
    }

    /// 配置 `use_slots` 能力总线调用白名单。
    #[must_use]
    pub fn use_slots(mut self, slots: &[Slot]) -> Self {
        self.capabilities.use_slots = slots.to_vec();
        self
    }

    /// 配置是否开放 `data/` 隔离存储。
    #[must_use]
    pub fn with_storage(mut self, enabled: bool) -> Self {
        self.capabilities.storage = enabled;
        self
    }

    /// 配置本地 Agent 探测路径白名单（仅 `skills` / `agent` 槽位合法）。
    #[must_use]
    pub fn agent_paths(mut self, paths: &[&str]) -> Self {
        self.capabilities.agent_paths = paths.iter().map(|s| (*s).to_string()).collect();
        self
    }

    /// 配置允许探测的 CLI 二进制名（仅 `skills` / `agent` 槽位合法）。
    #[must_use]
    pub fn probe_binaries(mut self, bins: &[&str]) -> Self {
        self.capabilities.probe_binaries = bins.iter().map(|s| (*s).to_string()).collect();
        self
    }

    /// 自定义入口产物字节（`plugin.wasm` 或 `plugin.dylib`）。
    #[must_use]
    pub fn entry_bytes(mut self, bytes: impl Into<Vec<u8>>) -> Self {
        self.custom_entry_bytes = Some(bytes.into());
        self
    }

    /// 故意不写出入口产物文件，用于验证 Stage 0 `MissingEntry` 故障隔离。
    #[must_use]
    pub fn without_entry_file(mut self) -> Self {
        self.emit_entry_file = false;
        self
    }

    /// 添加 `assets/<rel_path>` 静态资产文件。
    #[must_use]
    pub fn asset(mut self, rel_path: impl Into<String>, bytes: impl Into<Vec<u8>>) -> Self {
        self.assets.insert(rel_path.into(), bytes.into());
        self
    }

    /// 添加 `data/<rel_path>` 运行期状态文件（验证不影响联合哈希与热更新保留）。
    #[must_use]
    pub fn runtime_data(mut self, rel_path: impl Into<String>, bytes: impl Into<Vec<u8>>) -> Self {
        self.runtime_data.insert(rel_path.into(), bytes.into());
        self
    }

    /// 添加插件根目录下的额外非摘要文件（如 `README.md`）。
    #[must_use]
    pub fn extra_file(mut self, rel_path: impl Into<String>, bytes: impl Into<Vec<u8>>) -> Self {
        self.extra_files.insert(rel_path.into(), bytes.into());
        self
    }

    /// 转换为 [`Manifest`] 结构。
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

    /// 序列化为标准 `plugin.toml` 文本。
    pub fn to_toml_string(&self) -> String {
        toml_edit::ser::to_string_pretty(&self.to_manifest())
            .expect("PluginSpec 序列化为 plugin.toml 不可失败")
    }

    /// 将完整插件目录落盘至 `target_dir`（若存在旧运行文件，默认保留既有 `data/` 子目录）。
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
