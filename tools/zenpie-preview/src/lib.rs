//! `zenpie-preview`：插件声明式界面离线预览与 Stage 0 清单校验库（docs/architecture/03-plugin-abi.md 的「加载器的七个阶段」一节、用例 `E2E-PLUGIN-002`）。
//!
//! 让插件作者无需启动完整桌面端或网关，就能：
//! - 校验 `plugin.toml` 是否通过 Stage 0 静态检查；
//! - 解析并验证插件导出的声明式界面 JSON（含 `decl_version = "1.x"` 未知节点向 `DeclNode::Unknown` 的前向兼容降级）；
//! - 校验 `MAX_DEPTH` / `MAX_NODES` 边界并输出稳定的树形预览或 JSON 诊断报告。

#![forbid(unsafe_code)]

pub mod render;

use std::path::Path;

pub use render::{
    PageRenderRequest, PreviewTheme, RenderedFrame, STABLE_PAGE_KEYS, ShotSummary,
    all_stable_pages, encode_snapshot_png, page_filename_slug, parse_window_size,
    render_desktop_page, render_tray_menu, render_tray_popover, write_png_file,
};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use zenpie_decl::{
    DeclNode, MAX_DEPTH, MAX_NODES, PageLayout, UiDeclError, validate_layout, validate_tree,
};
use zenpie_host::{HostPolicy, Manifest, ManifestError};

/// `zenpie-preview` 离线校验与渲染错误。
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum PreviewError {
    /// 读取清单或声明式界面文件失败。
    #[error("{context}：{source}")]
    Io {
        /// 上下文说明（含路径）。
        context: String,
        /// 底层 IO 错误。
        #[source]
        source: std::io::Error,
    },
    /// `plugin.toml` 解析失败。
    #[error("解析 plugin.toml 失败（{path}）：{source}")]
    ManifestParse {
        /// 清单文件路径。
        path: String,
        /// 清单解析错误。
        #[source]
        source: ManifestError,
    },
    /// Stage 0 清单校验失败。
    #[error("Stage 0 清单校验失败（{path}）：{source}")]
    ManifestValidate {
        /// 清单文件路径。
        path: String,
        /// 清单校验错误。
        #[source]
        source: ManifestError,
    },
    /// 声明式界面 JSON 解析或序列化失败。
    #[error("{context}：{source}")]
    Json {
        /// 上下文说明。
        context: String,
        /// JSON 错误。
        #[source]
        source: serde_json::Error,
    },
    /// 页面模板或节点树违反 `zenpie-decl` 边界。
    #[error("{context}：{source}")]
    Decl {
        /// 上下文说明。
        context: String,
        /// 声明式树校验错误。
        #[source]
        source: UiDeclError,
    },
    /// `decl_version` 或节点总数超出预览器支持范围。
    #[error("{0}")]
    InvalidDocument(String),
}

/// `zenpie-preview` 统一返回结果。
pub type Result<T, E = PreviewError> = std::result::Result<T, E>;

/// 声明式界面文档（插件 `dump_decl` 或开发者离线编写的 `ui.json`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeclDocument {
    /// `zenpie-decl` 协议版本（支持 `"1.0"` / `"1.x"` 前向兼容）。
    #[serde(default = "default_decl_version")]
    pub decl_version: String,
    /// 页面标准模板。
    pub layout: PageLayout,
    /// 顶层声明式节点树。
    #[serde(default)]
    pub nodes: Vec<DeclNode>,
}

fn default_decl_version() -> String {
    zenpie_decl::DECL_VERSION.to_string()
}

/// 预览校验结果报告。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewReport {
    /// 插件 ID。
    pub plugin_id: String,
    /// 插件版本。
    pub plugin_version: String,
    /// `plugin.toml` 声明的槽位列表。
    pub slots: Vec<String>,
    /// 声明式文档版本号。
    pub decl_version: String,
    /// 页面模板。
    pub layout: String,
    /// 节点总数（递归统计）。
    pub total_nodes: usize,
    /// 最大嵌套深度。
    pub max_depth: usize,
    /// 安全降级为 `UnsupportedNodeBox`（`DeclNode::Unknown`）的未知节点数。
    pub unknown_nodes: usize,
    /// 人类可读的树形预览文本。
    pub rendered_tree: String,
}

/// 离线校验插件目录与声明式界面文档并产出预览报告。
pub fn preview_plugin_dir(plugin_dir: &Path, decl_path: Option<&Path>) -> Result<PreviewReport> {
    let manifest_path = plugin_dir.join("plugin.toml");
    let manifest_text =
        std::fs::read_to_string(&manifest_path).map_err(|source| PreviewError::Io {
            context: format!("读取插件清单失败：{}", manifest_path.display()),
            source,
        })?;
    let manifest =
        Manifest::parse(&manifest_text).map_err(|source| PreviewError::ManifestParse {
            path: manifest_path.display().to_string(),
            source,
        })?;
    manifest
        .validate(&HostPolicy::default())
        .map_err(|source| PreviewError::ManifestValidate {
            path: manifest_path.display().to_string(),
            source,
        })?;

    let doc = if let Some(path) = decl_path {
        load_decl_document(path)?
    } else {
        let default_ui = plugin_dir.join("ui.json");
        if default_ui.exists() {
            load_decl_document(&default_ui)?
        } else {
            default_preview_doc(&manifest)
        }
    };

    validate_decl_version(&doc.decl_version)?;
    validate_layout(&doc.layout).map_err(|source| PreviewError::Decl {
        context: "页面模板校验失败".into(),
        source,
    })?;
    let total_nodes: usize = doc.nodes.iter().map(DeclNode::node_count).sum();
    if total_nodes > MAX_NODES {
        return Err(PreviewError::InvalidDocument(format!(
            "声明式节点总数超出上限：{total_nodes} > {MAX_NODES}"
        )));
    }
    for node in &doc.nodes {
        validate_tree(node).map_err(|source| PreviewError::Decl {
            context: "声明式节点树超限或结构非法".into(),
            source,
        })?;
    }
    let max_depth = doc.nodes.iter().map(DeclNode::depth).max().unwrap_or(0);
    let unknown_nodes = count_unknown(&doc.nodes);
    let layout_name = serde_json::to_value(&doc.layout)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| format!("{:?}", doc.layout));

    let mut lines = vec![format!(
        "Plugin: {} v{}  (decl_version={}  layout={layout_name}  nodes={total_nodes}/{MAX_NODES}  depth={max_depth}/{MAX_DEPTH})",
        manifest.id, manifest.version, doc.decl_version
    )];
    for node in &doc.nodes {
        render_node(node, 1, &mut lines);
    }
    if unknown_nodes > 0 {
        lines.push(format!(
            "  [Notice] {unknown_nodes} unknown future node(s) safely degraded to UnsupportedNodeBox"
        ));
    }

    Ok(PreviewReport {
        plugin_id: manifest.id.clone(),
        plugin_version: manifest.version.clone(),
        slots: manifest
            .modules
            .iter()
            .map(|m| m.slot.as_str().to_string())
            .collect(),
        decl_version: doc.decl_version,
        layout: layout_name,
        total_nodes,
        max_depth,
        unknown_nodes,
        rendered_tree: lines.join("\n"),
    })
}

/// 从 JSON 文件读取声明式界面文档。
pub fn load_decl_document(path: &Path) -> Result<DeclDocument> {
    let raw = std::fs::read_to_string(path).map_err(|source| PreviewError::Io {
        context: format!("读取声明式界面文件失败：{}", path.display()),
        source,
    })?;
    serde_json::from_str(&raw).map_err(|source| PreviewError::Json {
        context: format!("解析声明式界面 JSON 失败：{}", path.display()),
        source,
    })
}

fn validate_decl_version(version: &str) -> Result<()> {
    let mut parts = version.trim().split('.');
    let major: u32 = parts
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| PreviewError::InvalidDocument(format!("非法 decl_version：`{version}`")))?;
    let _minor: u32 = parts
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| PreviewError::InvalidDocument(format!("非法 decl_version：`{version}`")))?;
    if parts.next().is_some() {
        return Err(PreviewError::InvalidDocument(format!(
            "非法 decl_version：`{version}`（应为 major.minor 格式）"
        )));
    }
    if major != 1 {
        return Err(PreviewError::InvalidDocument(format!(
            "不支持的主版本 decl_version `{version}`（当前预览器仅支持 1.x 前向降级）"
        )));
    }
    Ok(())
}

fn default_preview_doc(manifest: &Manifest) -> DeclDocument {
    let layout = manifest
        .ui
        .as_ref()
        .and_then(|u| u.layout.as_deref())
        .and_then(|s| {
            serde_json::from_value::<PageLayout>(serde_json::Value::String(s.into())).ok()
        })
        .unwrap_or(PageLayout::FormSettings);
    DeclDocument {
        decl_version: manifest
            .decl_version
            .clone()
            .unwrap_or_else(default_decl_version),
        layout,
        nodes: vec![DeclNode::Section {
            title: manifest.name.clone(),
            children: vec![
                DeclNode::KeyValue {
                    label: "插件 ID".into(),
                    value: manifest.id.clone(),
                },
                DeclNode::KeyValue {
                    label: "版本".into(),
                    value: manifest.version.clone(),
                },
            ],
        }],
    }
}

fn count_unknown(nodes: &[DeclNode]) -> usize {
    nodes
        .iter()
        .map(|n| {
            let self_unknown = usize::from(matches!(n, DeclNode::Unknown));
            self_unknown + count_unknown(n.children())
        })
        .sum()
}

fn render_node(node: &DeclNode, indent: usize, out: &mut Vec<String>) {
    let pad = "  ".repeat(indent);
    match node {
        DeclNode::Section { title, children } => {
            out.push(format!("{pad}[Section] {title}"));
            for child in children {
                render_node(child, indent + 1, out);
            }
        }
        DeclNode::KeyValue { label, value } => {
            out.push(format!("{pad}[KeyValue] {label}: {value}"));
        }
        DeclNode::Table { columns, rows } => {
            out.push(format!(
                "{pad}[Table] columns=[{}] rows={}",
                columns.join(", "),
                rows.len()
            ));
        }
        DeclNode::Meter { label, value } => {
            out.push(format!("{pad}[Meter] {label} = {:.0}%", value * 100.0));
        }
        DeclNode::Chart { title, points } => {
            out.push(format!("{pad}[Chart] {title} ({} points)", points.len()));
        }
        DeclNode::Form { children } => {
            out.push(format!("{pad}[Form]"));
            for child in children {
                render_node(child, indent + 1, out);
            }
        }
        DeclNode::Link { label, url } => {
            out.push(format!("{pad}[Link] {label} -> {url}"));
        }
        DeclNode::Unknown | _ => {
            out.push(format!(
                "{pad}[UnsupportedNodeBox] 此区域需更新桌面端后显示"
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_manifest() -> &'static str {
        r#"
schema_version = 1
id = "demo-preview"
name = "Demo Preview"
version = "1.0.0"
abi_version = "1.0"
decl_version = "1.0"
kind = "wasm"
activation = "lazy"
repository = "https://github.com/example/demo-preview"
description = "Offline preview demo plugin"

[[modules]]
slot = "provider"
name = "demo"
cardinality = "multi"
"#
    }

    #[test]
    fn degrades_1x_unknown_node_cleanly_while_rendering_known_siblings() {
        let tmp = std::env::temp_dir().join(format!("zenpie-preview-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).expect("mkdir");
        std::fs::write(tmp.join("plugin.toml"), sample_manifest()).expect("write manifest");
        let decl_path = tmp.join("ui.json");
        std::fs::write(
            &decl_path,
            r#"{
  "decl_version": "1.2",
  "layout": "form_settings",
  "nodes": [
    { "type": "key_value", "label": "Endpoint", "value": "https://api.example.com" },
    { "type": "future_gauge_v2", "value": 99 }
  ]
}"#,
        )
        .expect("write ui");

        let report = preview_plugin_dir(&tmp, Some(&decl_path)).expect("preview ok");
        assert_eq!(report.plugin_id, "demo-preview");
        assert_eq!(report.decl_version, "1.2");
        assert_eq!(report.total_nodes, 2);
        assert_eq!(report.unknown_nodes, 1);
        assert!(
            report
                .rendered_tree
                .contains("Endpoint: https://api.example.com")
        );
        assert!(report.rendered_tree.contains("[UnsupportedNodeBox]"));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn rejects_tree_exceeding_max_depth() {
        let tmp =
            std::env::temp_dir().join(format!("zenpie-preview-deep-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).expect("mkdir");
        std::fs::write(tmp.join("plugin.toml"), sample_manifest()).expect("write manifest");
        let mut node = serde_json::json!({ "type": "key_value", "label": "k", "value": "v" });
        for i in 0..=MAX_DEPTH {
            node = serde_json::json!({
                "type": "section",
                "title": format!("d{i}"),
                "children": [node]
            });
        }
        let decl_path = tmp.join("deep.json");
        std::fs::write(
            &decl_path,
            serde_json::to_string_pretty(&serde_json::json!({
                "decl_version": "1.0",
                "layout": "form_settings",
                "nodes": [node]
            }))
            .expect("json"),
        )
        .expect("write");

        assert!(preview_plugin_dir(&tmp, Some(&decl_path)).is_err());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn rejects_legacy_0_1_decl_version() {
        let err = validate_decl_version("0.1").expect_err("0.1 decl_version must be rejected");
        assert!(err.to_string().contains("1.x"));
        assert!(validate_decl_version("1.0").is_ok());
        assert!(validate_decl_version("1.2").is_ok());
        assert!(validate_decl_version("2.0").is_err());
    }

    #[test]
    fn stable_page_keys_preserve_all_17_pages_and_smoke_aliases() {
        use zenpie_desktop::shell::PageId;

        assert_eq!(STABLE_PAGE_KEYS.len(), 17);
        let pages = all_stable_pages();
        assert_eq!(pages.len(), 17);
        for (&key, page) in STABLE_PAGE_KEYS.iter().zip(pages.iter()) {
            assert_eq!(page.as_key(), key);
            assert_eq!(PageId::parse(key), Some(page.clone()));
        }
        assert_eq!(PageId::parse("mcp"), Some(PageId::Mcp));
        assert_eq!(PageId::parse("skills"), Some(PageId::Skills));
        assert_eq!(
            PageId::parse("capability:custom-cap"),
            Some(PageId::Capability("custom-cap".into()))
        );
        assert_eq!(
            PageId::parse("settings"),
            PageId::parse("settings:appearance")
        );
    }

    #[test]
    fn parses_theme_presets_and_window_sizes() {
        assert_eq!(
            PreviewTheme::parse("light").expect("light"),
            PreviewTheme::LIGHT
        );
        assert_eq!(
            PreviewTheme::parse("dark").expect("dark"),
            PreviewTheme::DARK
        );
        assert_eq!(
            PreviewTheme::parse("glass").expect("glass"),
            PreviewTheme::GLASS_LIGHT
        );
        assert_eq!(
            PreviewTheme::parse("glass-dark").expect("glass-dark"),
            PreviewTheme::GLASS_DARK
        );
        assert!(PreviewTheme::parse("sakura_glass").is_ok());
        assert!(PreviewTheme::parse("sakura-glass").is_ok());
        assert!(PreviewTheme::parse("frosted_obsidian").is_ok());
        assert!(PreviewTheme::parse("frosted-obsidian").is_ok());
        assert!(PreviewTheme::parse("graphite-light").is_ok());
        assert!(PreviewTheme::parse("nonexistent").is_err());

        assert_eq!(
            parse_window_size("1240x800").expect("size"),
            (1240.0, 800.0)
        );
        assert!(parse_window_size("invalid").is_err());
    }

    #[test]
    fn offscreen_renders_desktop_pages_across_light_dark_and_glass_themes() {
        use zenpie_desktop::shell::PageId;

        for (page, theme) in [
            (PageId::Overview, PreviewTheme::LIGHT),
            (PageId::Agents, PreviewTheme::DARK),
            (PageId::Mcp, PreviewTheme::GLASS_LIGHT),
            (PageId::Providers, PreviewTheme::GLASS_DARK),
        ] {
            let req = PageRenderRequest {
                page: page.clone(),
                theme,
                drawer: page == PageId::Agents,
                width: 1120.0,
                height: 720.0,
                scale: 1.0,
            };
            let frame = render_desktop_page(&req).expect("offscreen render");
            assert_eq!((frame.width, frame.height), (1120, 720));
            assert!(
                frame.png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
                "valid PNG signature for {page:?}"
            );
            assert!(
                frame.distinct_colors >= 6 && frame.non_background_pixels > 5_000,
                "non-blank frame expected for {page:?} / {}, got colors={} non_bg={}",
                theme.name,
                frame.distinct_colors,
                frame.non_background_pixels
            );
        }
    }

    #[test]
    fn offscreen_renders_tray_popover_and_quick_menu_to_valid_png() {
        use zenpie_desktop::tray::PopoverAnchorEdge;
        use zenpie_desktop::tray_popover::PopoverTab;

        let pop = render_tray_popover(
            PreviewTheme::GLASS_LIGHT,
            PopoverTab::Agents,
            PopoverAnchorEdge::Bottom,
            1.0,
        )
        .expect("tray popover render");
        assert_eq!((pop.width, pop.height), (440, 392));
        assert!(pop.png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(pop.distinct_colors >= 4 && pop.non_background_pixels > 1_000);

        let menu = render_tray_menu(PreviewTheme::DARK, 1.0).expect("tray menu render");
        assert_eq!((menu.width, menu.height), (248, 252));
        assert!(menu.png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(menu.distinct_colors >= 4 && menu.non_background_pixels > 500);
    }
}
