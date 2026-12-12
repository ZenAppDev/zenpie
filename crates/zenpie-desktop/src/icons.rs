//! ZenPie 桌面端零手绘三层图标资源与解析器。
//!
//! 规范依据：根目录 `DESIGN.md` 的「Iconography」与 `docs/guides/desktop-ui-workflow.md`。
//! - **项目唯一自持标志**：`icons/zenpie-mark.svg`（真源 `assets/brand/`，ADR-0008）。
//! - **Tier 1A AI 品牌图标**：`@lobehub/icons-static-svg`（MIT 许可，单色 `currentColor`）。
//! - **Tier 1B 非 AI 开发工具品牌**：`simple-icons`（CC0-1.0 许可，24×24 实心单色 `currentColor`）。
//!   以上两层由 `scripts/sync-icons.mjs` 同步至 `crates/desktop/assets/icons/` 并经 `RustEmbed` 嵌入。
//! - **Tier 2 UI 控件与通用兜底**：`gpui-kit-assets` 内置 Lucide（ISC/MIT 许可），通过
//!   `gpui_kit::assets::icon_assets!` 与 [`gpui_kit::assets::Assets`] 统一提供，零手绘通用 SVG。

use std::borrow::Cow;

use gpui_kit::{AssetSource, Result, SharedString};
use rust_embed::RustEmbed;

/// 随包分发的 LobeHub Icons MIT 许可文本。
pub const BUNDLED_LOBEHUB_ICONS_LICENSE: &str =
    include_str!("../assets/icons/LICENSE-lobehub-icons.txt");

/// 随包分发的 Simple Icons CC0-1.0 许可文本。
pub const BUNDLED_SIMPLE_ICONS_LICENSE: &str =
    include_str!("../assets/icons/LICENSE-simple-icons.txt");

/// ZenPie 官方单色品牌标路径（派生自 `assets/brand/svg/symbol/zenpie-symbol-mono-ink.svg`）。
pub const ZENPIE_MARK_ICON: &str = "icons/zenpie-mark.svg";

/// 内嵌品牌图标集（ZenPie 品牌标 + Tier 1A LobeHub + Tier 1B Simple Icons）。
#[derive(RustEmbed)]
#[folder = "assets/icons/"]
#[include = "*.svg"]
struct BrandIcons;

// Tier 2：按需嵌入不在 `gpui_kit::assets::Assets` 默认子集内或由解析器直接引用的 Lucide 图标。
gpui_kit::assets::icon_assets!(
    LucideFallbackAssets,
    [
        Terminal,
        Box,
        Globe,
        Search,
        BookOpen,
        FileCode,
        Cpu,
        Sparkles,
        Plug,
        Wrench,
        Database,
        Layers,
        Command,
        LayoutGrid,
        List,
        Grid3x3,
        Route,
        ArrowLeftRight,
        EyeOff,
        ScrollText,
        GripVertical,
        ArrowUpRight,
        Image,
    ]
);

/// 透明兼容遗留通用路径别名，避免既有视图在迁移完成前出现空图标。
fn resolve_legacy_alias(path: &str) -> &str {
    match path {
        "icons/dsh.svg" => "icons/terminal.svg",
        "icons/provider.svg" => "icons/box.svg",
        "icons/fetch.svg" => "icons/globe.svg",
        "icons/skill.svg" => "icons/book-open.svg",
        _ => path,
    }
}

/// 返回全部内嵌品牌 SVG 的规范资源路径（`icons/<file>.svg`）。
pub fn bundled_brand_icon_paths() -> Vec<String> {
    let mut paths: Vec<String> = BrandIcons::iter()
        .map(|file| format!("icons/{file}"))
        .collect();
    paths.sort();
    paths
}

/// ZenPie 桌面端统一资源源。
///
/// 查找顺位：
/// 1. `crates/desktop/assets/icons/` 下经 `RustEmbed` 打包的单色品牌 SVG（优先覆盖同名图标，如 `github.svg`）；
/// 2. 通过 `gpui_kit::assets::icon_assets!` 嵌入的 Lucide 分类兜底与控件图标；
/// 3. [`gpui_kit::assets::Assets`] 默认内置组件图标集。
#[derive(Debug, Clone, Copy, Default)]
pub struct DesktopAssets;

impl AssetSource for DesktopAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        let canonical = resolve_legacy_alias(path);
        if let Some(file) = canonical.strip_prefix("icons/")
            && let Some(embedded) = BrandIcons::get(file)
        {
            return Ok(Some(embedded.data));
        }
        if let Some(bytes) = LucideFallbackAssets.load(canonical)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(canonical)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(LucideFallbackAssets.list(path)?);
        let prefix = path.trim_end_matches('/');
        for file in BrandIcons::iter() {
            let icon_path = format!("icons/{file}");
            let matches = prefix.is_empty()
                || icon_path == prefix
                || icon_path
                    .strip_prefix(prefix)
                    .is_some_and(|rest| rest.starts_with('/'));
            if matches {
                paths.push(SharedString::from(icon_path));
            }
        }
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

/// 解析本机 Agent 对应的单色 SVG 路径（自动去除 `agent-` 前缀并忽略大小写）。
pub fn agent_icon_path(agent_id: &str) -> &'static str {
    let trimmed = agent_id.trim().to_ascii_lowercase();
    let norm = trimmed.strip_prefix("agent-").unwrap_or(&trimmed);

    match norm {
        "claude" | "claude-code" | "claudecode" => return "icons/claude-code.svg",
        "opencode" | "open-code" => return "icons/opencode.svg",
        "codex" => return "icons/codex.svg",
        "openai" => return "icons/openai.svg",
        "zed" => return "icons/zed.svg",
        "pi" => return "icons/pi.svg",
        "omp" | "oh-my-pi" | "ohmypi" => return "icons/omp.svg",
        "dsh" => return "icons/terminal.svg",
        "cursor" => return "icons/cursor.svg",
        "windsurf" => return "icons/windsurf.svg",
        "gemini" | "gemini-cli" | "geminicli" => return "icons/gemini-cli.svg",
        _ => {}
    }

    if norm.contains("claude") {
        "icons/claude-code.svg"
    } else if norm.contains("opencode") || norm.contains("open-code") {
        "icons/opencode.svg"
    } else if norm.contains("codex") {
        "icons/codex.svg"
    } else if norm.contains("openai") {
        "icons/openai.svg"
    } else if norm.contains("cursor") {
        "icons/cursor.svg"
    } else if norm.contains("windsurf") {
        "icons/windsurf.svg"
    } else if norm.contains("gemini") {
        "icons/gemini-cli.svg"
    } else if norm.contains("zed") {
        "icons/zed.svg"
    } else if norm.contains("oh-my-pi")
        || norm.contains("ohmypi")
        || norm.starts_with("omp-")
        || norm.ends_with("-omp")
    {
        "icons/omp.svg"
    } else {
        "icons/terminal.svg"
    }
}

/// 解析模型供应商 / 密钥池对应的单色 SVG 路径（自动去除 `provider-` 前缀并兼容带区域/套餐后缀的 ID）。
pub fn provider_icon_path(provider_id: &str) -> &'static str {
    let trimmed = provider_id.trim().to_ascii_lowercase();
    let norm = trimmed.strip_prefix("provider-").unwrap_or(&trimmed);

    if norm == "std" {
        "icons/provider-std.svg"
    } else if norm.contains("anthropic") || norm.contains("claude") {
        "icons/anthropic.svg"
    } else if norm.contains("zenmux") {
        "icons/zenmux.svg"
    } else if norm.contains("codex") {
        "icons/codex.svg"
    } else if norm.contains("copilot") {
        "icons/copilot.svg"
    } else if norm.contains("openai") || norm.contains("gpt") {
        "icons/openai.svg"
    } else if norm.contains("deepseek") {
        "icons/deepseek.svg"
    } else if norm.contains("minimax") {
        "icons/minimax.svg"
    } else if norm.contains("mimo") {
        "icons/mimo.svg"
    } else if norm.contains("opendesign") || norm.contains("open-design") {
        "icons/opendesign.svg"
    } else if norm.contains("gemini") {
        "icons/gemini.svg"
    } else if norm.contains("google") || norm.contains("vertex") {
        "icons/google.svg"
    } else if norm.contains("openrouter") {
        "icons/openrouter.svg"
    } else if norm.contains("qwen") || norm.contains("dashscope") {
        "icons/qwen.svg"
    } else if norm.contains("kimi") || norm.contains("moonshot") {
        "icons/kimi.svg"
    } else if norm.contains("zhipu") || norm.contains("glm") || norm.contains("bigmodel") {
        "icons/zhipu.svg"
    } else if norm.contains("ollama") {
        "icons/ollama.svg"
    } else if norm.contains("siliconflow") || norm.contains("siliconcloud") {
        "icons/siliconflow.svg"
    } else if norm.contains("stepfun") {
        "icons/stepfun.svg"
    } else if norm.contains("vercel") {
        "icons/vercel.svg"
    } else if norm.contains("volcengine") || norm.contains("doubao") {
        "icons/volcengine.svg"
    } else if norm.contains("xai") || norm.contains("grok") {
        "icons/xai.svg"
    } else if norm.contains("mistral") {
        "icons/mistral.svg"
    } else if norm.contains("groq") {
        "icons/groq.svg"
    } else {
        "icons/box.svg"
    }
}

/// 解析能力（MCP / 联网搜索 / Skills）对应的单色 SVG 路径。
pub fn tool_icon_path(tool_id: &str, is_skill: bool, is_search: bool) -> &'static str {
    if is_skill {
        return "icons/book-open.svg";
    }

    let norm = tool_id.trim().to_ascii_lowercase();

    if norm.contains("context7") || norm.contains("upstash") {
        "icons/context7.svg"
    } else if norm.contains("github") {
        "icons/github.svg"
    } else if norm.contains("tavily") {
        "icons/tavily.svg"
    } else if norm.contains("exa") {
        "icons/exa.svg"
    } else if norm.contains("perplexity") {
        "icons/perplexity.svg"
    } else if norm.contains("brave") {
        "icons/brave.svg"
    } else if norm.contains("postgres")
        || norm.contains("psql")
        || norm == "pg"
        || norm.starts_with("pg-")
        || norm.ends_with("-pg")
    {
        "icons/postgres.svg"
    } else if norm.contains("linear") {
        "icons/linear.svg"
    } else if norm.contains("sentry") {
        "icons/sentry.svg"
    } else if norm.contains("notion") {
        "icons/notion.svg"
    } else if norm.contains("figma") {
        "icons/figma.svg"
    } else if norm.contains("firecrawl") {
        "icons/firecrawl.svg"
    } else if norm.contains("media-gen") || norm.contains("mediagen") || norm.contains("image-gen")
    {
        "icons/image.svg"
    } else if norm.contains("fetch") {
        "icons/globe.svg"
    } else if norm.contains("search") || is_search {
        "icons/search.svg"
    } else {
        "icons/mcp.svg"
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use gpui_kit::component::{IconName, IconNamed as _};

    use super::*;

    fn has_hardcoded_hex_color(svg: &str) -> bool {
        let bytes = svg.as_bytes();
        for (i, &b) in bytes.iter().enumerate() {
            if b == b'#' {
                let hex_len = bytes[i + 1..]
                    .iter()
                    .take_while(|c| c.is_ascii_hexdigit())
                    .count();
                if matches!(hex_len, 3 | 4 | 6 | 8) {
                    return true;
                }
            }
        }
        false
    }

    #[test]
    fn bundled_licenses_cover_lobehub_and_simple_icons() {
        assert!(BUNDLED_LOBEHUB_ICONS_LICENSE.contains("MIT License"));
        assert!(BUNDLED_LOBEHUB_ICONS_LICENSE.contains("LobeHub"));
        assert!(BUNDLED_SIMPLE_ICONS_LICENSE.contains("CC0 1.0"));
        assert!(BUNDLED_SIMPLE_ICONS_LICENSE.contains("simple-icons"));
    }

    #[test]
    fn every_bundled_svg_is_valid_monochrome_and_loadable() {
        let paths = bundled_brand_icon_paths();
        assert_eq!(
            paths.len(),
            47,
            "应仅包含 3 个自持图标 + 37 个 LobeHub + 5 个 Simple Icons + 2 个官方品牌标 SVG"
        );
        assert!(
            paths.iter().any(|p| p == ZENPIE_MARK_ICON),
            "应包含 ZenPie 品牌标"
        );

        for path in &paths {
            let loaded = DesktopAssets
                .load(path)
                .expect("DesktopAssets::load 不应报错")
                .expect("内置品牌图标路径必须存在");
            assert!(!loaded.is_empty(), "{path} 不得为空");

            let text = std::str::from_utf8(&loaded).expect("SVG 必须为合法 UTF-8");
            let trimmed = text.trim();
            assert!(trimmed.starts_with("<svg"), "{path} 必须以 <svg 开头");
            assert!(trimmed.ends_with("</svg>"), "{path} 必须以 </svg> 结尾");
            assert!(
                trimmed.contains("viewBox=\""),
                "{path} 必须声明显式 viewBox"
            );
            assert!(
                trimmed.contains("width=\"24\"") && trimmed.contains("height=\"24\""),
                "{path} 必须声明显式 24x24 尺寸（width=\"24\" height=\"24\"）"
            );
            assert!(
                trimmed.contains("currentColor"),
                "{path} 必须使用 currentColor 以便按中性色/状态色染色"
            );
            assert!(
                !has_hardcoded_hex_color(trimmed),
                "{path} 不得包含硬编码 hex 颜色"
            );
            assert!(
                !trimmed.contains("<style") && !trimmed.contains("style=\""),
                "{path} 不得包含 style 标签或内联 style 属性"
            );
            assert!(
                !trimmed.contains("<filter"),
                "{path} 不得包含 SVG filter 标签"
            );
        }
    }

    #[test]
    fn zero_hand_drawn_generic_svgs_remain_in_assets_dir() {
        let assets_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/icons");
        for forbidden in [
            "search.svg",
            "fetch.svg",
            "provider.svg",
            "dsh.svg",
            "skill.svg",
        ] {
            assert!(
                BrandIcons::get(forbidden).is_none(),
                "不得在 BrandIcons 中保留手绘通用图标 {forbidden}"
            );
            assert!(
                !assets_dir.join(forbidden).exists(),
                "不得在 assets/icons/ 目录中保留手绘通用图标 {forbidden}"
            );
        }
    }

    #[test]
    fn pi_and_devtools_brands_are_official_upstream_svgs() {
        let pi_bytes = DesktopAssets
            .load("icons/pi.svg")
            .expect("load pi.svg")
            .expect("pi.svg must exist");
        let pi_svg = std::str::from_utf8(&pi_bytes).expect("pi.svg UTF-8");
        assert!(
            pi_svg.contains("<title>Pi</title>")
                && pi_svg.contains("fill-rule=\"evenodd\"")
                && pi_svg.contains("M1 1h16.5v11H12v5.5H6.5V23H1V1")
                && !pi_svg.contains("stroke-width="),
            "pi.svg 必须是 LobeHub 官方单色填充版"
        );

        for (file, title) in [
            ("icons/zed.svg", "<title>Zed Industries</title>"),
            ("icons/linear.svg", "<title>Linear</title>"),
            ("icons/sentry.svg", "<title>Sentry</title>"),
            ("icons/postgres.svg", "<title>PostgreSQL</title>"),
            ("icons/context7.svg", "<title>Upstash</title>"),
        ] {
            let bytes = DesktopAssets
                .load(file)
                .expect("load devtools brand svg")
                .expect("devtools brand svg must exist");
            let svg = std::str::from_utf8(&bytes).expect("brand svg UTF-8");
            assert!(svg.contains(title), "{file} 应来自 Simple Icons 官方源");
            assert!(
                svg.contains("fill=\"currentColor\"") && !svg.contains("stroke-width="),
                "{file} 必须归一化为 24×24 实心单色 currentColor"
            );
        }
    }

    #[test]
    fn desktop_assets_serves_lucide_icon_assets_fallback_and_legacy_aliases() {
        for lucide_path in [
            "icons/terminal.svg",
            "icons/box.svg",
            "icons/globe.svg",
            "icons/search.svg",
            "icons/book-open.svg",
            "icons/file-code.svg",
            "icons/cpu.svg",
            "icons/sparkles.svg",
            "icons/plug.svg",
            "icons/image.svg",
        ] {
            let loaded = DesktopAssets
                .load(lucide_path)
                .expect("加载 Lucide icon_assets! 图标不应报错")
                .expect("Lucide 图标必须可加载");
            assert!(!loaded.is_empty(), "{lucide_path} 字节不得为空");
            let text = std::str::from_utf8(&loaded).expect("Lucide SVG UTF-8");
            assert!(
                text.trim().starts_with("<svg"),
                "{lucide_path} 应为合法 SVG"
            );
        }

        // 校验旧路径透明别名与目标 Lucide 图标字节完全一致
        for (legacy, canonical) in [
            ("icons/dsh.svg", "icons/terminal.svg"),
            ("icons/provider.svg", "icons/box.svg"),
            ("icons/fetch.svg", "icons/globe.svg"),
            ("icons/skill.svg", "icons/book-open.svg"),
        ] {
            let legacy_bytes = DesktopAssets
                .load(legacy)
                .expect("load legacy alias")
                .expect("legacy alias must resolve");
            let canonical_bytes = DesktopAssets
                .load(canonical)
                .expect("load canonical target")
                .expect("canonical target must resolve");
            assert_eq!(
                legacy_bytes.as_ref(),
                canonical_bytes.as_ref(),
                "{legacy} 应透明路由至 {canonical}"
            );
        }

        let gpui_check = IconName::Check.path();
        let fallback = DesktopAssets
            .load(gpui_check.as_ref())
            .expect("回退加载 gpui-kit 图标不应报错");
        assert!(fallback.is_some(), "应能回退加载 Lucide 图标 {gpui_check}");

        let listed = DesktopAssets
            .list("icons")
            .expect("list(\"icons\") 不应报错");
        assert!(
            listed.iter().any(|p| p.as_ref() == ZENPIE_MARK_ICON),
            "list(\"icons\") 应包含内置品牌图标"
        );
        assert!(
            listed.iter().any(|p| p.as_ref() == "icons/terminal.svg"),
            "list(\"icons\") 应包含 icon_assets! 嵌入的 Lucide 图标"
        );
        assert!(
            listed.iter().any(|p| p.as_ref() == gpui_check.as_ref()),
            "list(\"icons\") 应保留 gpui-kit 内置图标"
        );
    }

    #[test]
    fn resolvers_map_all_demo_and_known_ids_to_loadable_assets() {
        let agent_cases = [
            ("claude", "icons/claude-code.svg"),
            ("agent-claude", "icons/claude-code.svg"),
            ("Claude-Code", "icons/claude-code.svg"),
            ("opencode", "icons/opencode.svg"),
            ("agent-opencode", "icons/opencode.svg"),
            ("open-code", "icons/opencode.svg"),
            ("codex", "icons/codex.svg"),
            ("agent-codex", "icons/codex.svg"),
            ("pi", "icons/pi.svg"),
            ("agent-pi", "icons/pi.svg"),
            ("omp", "icons/omp.svg"),
            ("agent-omp", "icons/omp.svg"),
            ("oh-my-pi", "icons/omp.svg"),
            ("zed", "icons/zed.svg"),
            ("agent-zed", "icons/zed.svg"),
            ("dsh", "icons/terminal.svg"),
            ("agent-dsh", "icons/terminal.svg"),
            ("cursor", "icons/cursor.svg"),
            ("windsurf", "icons/windsurf.svg"),
            ("gemini-cli", "icons/gemini-cli.svg"),
            ("unknown-custom-agent", "icons/terminal.svg"),
        ];
        for (id, expected) in agent_cases {
            let resolved = agent_icon_path(id);
            assert_eq!(resolved, expected, "agent_icon_path({id:?})");
            let loaded = DesktopAssets
                .load(resolved)
                .expect("load agent icon")
                .expect("agent 图标必须可加载");
            assert!(!loaded.is_empty(), "agent 图标不得为空: {resolved}");
        }

        let provider_cases = [
            ("provider-std", "icons/provider-std.svg"),
            ("std", "icons/provider-std.svg"),
            ("anthropic", "icons/anthropic.svg"),
            ("provider-anthropic", "icons/anthropic.svg"),
            ("zenmux-builder", "icons/zenmux.svg"),
            ("provider-zenmux", "icons/zenmux.svg"),
            ("provider-codex", "icons/codex.svg"),
            ("provider-copilot", "icons/copilot.svg"),
            ("openai", "icons/openai.svg"),
            ("deepseek", "icons/deepseek.svg"),
            ("minimax-cn", "icons/minimax.svg"),
            ("provider-mimo", "icons/mimo.svg"),
            ("provider-opendesign", "icons/opendesign.svg"),
            ("google", "icons/google.svg"),
            ("gemini", "icons/gemini.svg"),
            ("openrouter", "icons/openrouter.svg"),
            ("qwen-plus", "icons/qwen.svg"),
            ("moonshot-v1", "icons/kimi.svg"),
            ("zhipu-glm", "icons/zhipu.svg"),
            ("ollama-local", "icons/ollama.svg"),
            ("provider-siliconflow", "icons/siliconflow.svg"),
            ("provider-stepfun", "icons/stepfun.svg"),
            ("provider-vercel", "icons/vercel.svg"),
            ("provider-volcengine", "icons/volcengine.svg"),
            ("xai", "icons/xai.svg"),
            ("mistral", "icons/mistral.svg"),
            ("groq", "icons/groq.svg"),
            ("northwind-enterprise-gateway", "icons/box.svg"),
        ];
        for (id, expected) in provider_cases {
            let resolved = provider_icon_path(id);
            assert_eq!(resolved, expected, "provider_icon_path({id:?})");
            let loaded = DesktopAssets
                .load(resolved)
                .expect("load provider icon")
                .expect("provider 图标必须可加载");
            assert!(!loaded.is_empty(), "provider 图标不得为空: {resolved}");
        }

        let tool_cases = [
            ("context7", false, false, "icons/context7.svg"),
            ("upstash-redis", false, false, "icons/context7.svg"),
            ("github", false, false, "icons/github.svg"),
            ("postgres-ro", false, false, "icons/postgres.svg"),
            ("linear-docs", false, false, "icons/linear.svg"),
            ("sentry", false, false, "icons/sentry.svg"),
            ("tavily", false, true, "icons/tavily.svg"),
            ("exa", false, true, "icons/exa.svg"),
            ("perplexity", false, true, "icons/perplexity.svg"),
            ("brave", false, true, "icons/brave.svg"),
            ("web_search", false, true, "icons/search.svg"),
            ("fetch", false, false, "icons/globe.svg"),
            (
                "tool:tools-web-search::web_search",
                false,
                true,
                "icons/search.svg",
            ),
            (
                "tool:tools-web-search::fetch",
                false,
                false,
                "icons/globe.svg",
            ),
            ("custom-search-engine", false, true, "icons/search.svg"),
            ("rust-review", true, false, "icons/book-open.svg"),
            ("github-skill", true, false, "icons/book-open.svg"),
            ("tools-media-gen", false, false, "icons/image.svg"),
            ("custom-internal-mcp", false, false, "icons/mcp.svg"),
        ];
        for (id, is_skill, is_search, expected) in tool_cases {
            let resolved = tool_icon_path(id, is_skill, is_search);
            assert_eq!(
                resolved, expected,
                "tool_icon_path({id:?}, skill={is_skill}, search={is_search})"
            );
            let loaded = DesktopAssets
                .load(resolved)
                .expect("load tool icon")
                .expect("tool 图标必须可加载");
            assert!(!loaded.is_empty(), "tool 图标不得为空: {resolved}");
        }
    }
}
