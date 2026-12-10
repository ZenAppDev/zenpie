//! ZenPie 桌面端单色品牌与能力图标资源及解析器。
//!
//! 规范依据：根目录 `DESIGN.md` 的「Iconography / AI 品牌图标规范」与 `docs/guides/desktop-ui-workflow.md`。
//! - AI 品牌图标（Agent、模型供应商、MCP / 搜索 / 协议）统一优先取自 **LobeHub Icons**
//!   （`@lobehub/icons-static-svg` v1.107.0，MIT 许可，单色 `currentColor` 变体）。
//! - ZenPie 品牌标取自 `assets/brand/`（ADR-0008），归一化为 `currentColor` 单色版。
//! - 未被 LobeHub 收录的工具与通用兜底使用克制的 24×24 单色几何线性 SVG。
//! - 所有 SVG 经 `include_bytes!` 随二进制分发，并通过 [`DesktopAssets`] 实现 [`AssetSource`]，
//!   未命中自定义图标时自动回退至 [`gpui_kit::assets::Assets`]。

use std::borrow::Cow;

use gpui_kit::{AssetSource, Result, SharedString};

/// 随包分发的 LobeHub Icons MIT 许可文本。
pub const BUNDLED_LOBEHUB_ICONS_LICENSE: &str =
    include_str!("../assets/icons/LICENSE-lobehub-icons.txt");

/// ZenPie 官方单色品牌标路径（派生自 `assets/brand/svg/symbol/zenpie-symbol-mono-ink.svg`）。
pub const ZENPIE_MARK_ICON: &str = "icons/zenpie-mark.svg";

macro_rules! define_bundled_icons {
    ($(($path:literal, $file:literal)),+ $(,)?) => {
        /// 全部内置单色品牌与工具图标的资源路径列表。
        pub const BUNDLED_ICON_PATHS: &[&str] = &[$($path),+];

        fn lookup_bundled_icon(path: &str) -> Option<&'static [u8]> {
            match path {
                $($path => Some(include_bytes!(concat!("../assets/icons/", $file))),)+
                _ => None,
            }
        }
    };
}

define_bundled_icons!(
    // Brand
    ("icons/zenpie-mark.svg", "zenpie-mark.svg"),
    // Agents (LobeHub Icons + monochrome geometric)
    ("icons/claude-code.svg", "claude-code.svg"),
    ("icons/opencode.svg", "opencode.svg"),
    ("icons/codex.svg", "codex.svg"),
    ("icons/cursor.svg", "cursor.svg"),
    ("icons/windsurf.svg", "windsurf.svg"),
    ("icons/gemini-cli.svg", "gemini-cli.svg"),
    ("icons/zed.svg", "zed.svg"),
    ("icons/pi.svg", "pi.svg"),
    ("icons/dsh.svg", "dsh.svg"),
    // Model Providers (LobeHub Icons + neutral fallback)
    ("icons/anthropic.svg", "anthropic.svg"),
    ("icons/openai.svg", "openai.svg"),
    ("icons/deepseek.svg", "deepseek.svg"),
    ("icons/minimax.svg", "minimax.svg"),
    ("icons/google.svg", "google.svg"),
    ("icons/gemini.svg", "gemini.svg"),
    ("icons/openrouter.svg", "openrouter.svg"),
    ("icons/zenmux.svg", "zenmux.svg"),
    ("icons/qwen.svg", "qwen.svg"),
    ("icons/kimi.svg", "kimi.svg"),
    ("icons/zhipu.svg", "zhipu.svg"),
    ("icons/ollama.svg", "ollama.svg"),
    ("icons/xai.svg", "xai.svg"),
    ("icons/mistral.svg", "mistral.svg"),
    ("icons/groq.svg", "groq.svg"),
    ("icons/provider.svg", "provider.svg"),
    // Capabilities / MCP / Search / Skills
    ("icons/mcp.svg", "mcp.svg"),
    ("icons/github.svg", "github.svg"),
    ("icons/tavily.svg", "tavily.svg"),
    ("icons/exa.svg", "exa.svg"),
    ("icons/perplexity.svg", "perplexity.svg"),
    ("icons/brave.svg", "brave.svg"),
    ("icons/notion.svg", "notion.svg"),
    ("icons/figma.svg", "figma.svg"),
    ("icons/firecrawl.svg", "firecrawl.svg"),
    ("icons/context7.svg", "context7.svg"),
    ("icons/postgres.svg", "postgres.svg"),
    ("icons/linear.svg", "linear.svg"),
    ("icons/sentry.svg", "sentry.svg"),
    ("icons/fetch.svg", "fetch.svg"),
    ("icons/search.svg", "search.svg"),
    ("icons/skill.svg", "skill.svg"),
);

/// ZenPie 桌面端统一资源源。
///
/// 优先提供 `crates/desktop/assets/icons/` 下内嵌的单色品牌与能力 SVG，
/// 其余路径（包括全部 `gpui-kit` / Lucide 图标）透明回退至 [`gpui_kit::assets::Assets`]。
#[derive(Debug, Clone, Copy, Default)]
pub struct DesktopAssets;

impl AssetSource for DesktopAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = lookup_bundled_icon(path) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        let prefix = path.trim_end_matches('/');
        for &icon_path in BUNDLED_ICON_PATHS {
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
        "dsh" => return "icons/dsh.svg",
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
    } else {
        "icons/dsh.svg"
    }
}

/// 解析模型供应商 / 密钥池对应的单色 SVG 路径（自动去除 `provider-` 前缀并兼容带区域/套餐后缀的 ID）。
pub fn provider_icon_path(provider_id: &str) -> &'static str {
    let trimmed = provider_id.trim().to_ascii_lowercase();
    let norm = trimmed.strip_prefix("provider-").unwrap_or(&trimmed);

    if norm.contains("anthropic") || norm.contains("claude") {
        "icons/anthropic.svg"
    } else if norm.contains("zenmux") {
        "icons/zenmux.svg"
    } else if norm.contains("openai") || norm.contains("gpt") {
        "icons/openai.svg"
    } else if norm.contains("deepseek") {
        "icons/deepseek.svg"
    } else if norm.contains("minimax") {
        "icons/minimax.svg"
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
    } else if norm.contains("xai") || norm.contains("grok") {
        "icons/xai.svg"
    } else if norm.contains("mistral") {
        "icons/mistral.svg"
    } else if norm.contains("groq") {
        "icons/groq.svg"
    } else {
        "icons/provider.svg"
    }
}

/// 解析能力（MCP / 联网搜索 / Skills）对应的单色 SVG 路径。
pub fn tool_icon_path(tool_id: &str, is_skill: bool, is_search: bool) -> &'static str {
    if is_skill {
        return "icons/skill.svg";
    }

    let norm = tool_id.trim().to_ascii_lowercase();

    if norm.contains("context7") {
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
    } else if norm.contains("fetch") {
        "icons/fetch.svg"
    } else if norm.contains("search") || is_search {
        "icons/search.svg"
    } else {
        "icons/mcp.svg"
    }
}

#[cfg(test)]
mod tests {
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
    fn bundled_lobehub_license_is_mit() {
        assert!(BUNDLED_LOBEHUB_ICONS_LICENSE.contains("MIT License"));
        assert!(BUNDLED_LOBEHUB_ICONS_LICENSE.contains("LobeHub"));
    }

    #[test]
    fn every_bundled_svg_is_valid_monochrome_and_loadable() {
        assert!(
            BUNDLED_ICON_PATHS.contains(&ZENPIE_MARK_ICON),
            "应包含 ZenPie 品牌标"
        );
        for &path in BUNDLED_ICON_PATHS {
            let loaded = DesktopAssets
                .load(path)
                .expect("DesktopAssets::load 不应报错")
                .expect("内置图标路径必须存在");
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
    fn desktop_assets_falls_back_to_gpui_kit_icons_and_lists_both() {
        let lucide_path = IconName::Search.path();
        let lucide = DesktopAssets
            .load(lucide_path.as_ref())
            .expect("回退加载 gpui-kit 图标不应报错");
        assert!(lucide.is_some(), "应能回退加载 Lucide 图标 {lucide_path}");

        let listed = DesktopAssets
            .list("icons")
            .expect("list(\"icons\") 不应报错");
        assert!(
            listed.iter().any(|p| p.as_ref() == ZENPIE_MARK_ICON),
            "list(\"icons\") 应包含内置自定义图标"
        );
        assert!(
            listed.iter().any(|p| p.as_ref() == lucide_path.as_ref()),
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
            ("zed", "icons/zed.svg"),
            ("agent-zed", "icons/zed.svg"),
            ("dsh", "icons/dsh.svg"),
            ("agent-dsh", "icons/dsh.svg"),
            ("cursor", "icons/cursor.svg"),
            ("windsurf", "icons/windsurf.svg"),
            ("gemini-cli", "icons/gemini-cli.svg"),
            ("unknown-custom-agent", "icons/dsh.svg"),
        ];
        for (id, expected) in agent_cases {
            let resolved = agent_icon_path(id);
            assert_eq!(resolved, expected, "agent_icon_path({id:?})");
            assert!(
                DesktopAssets
                    .load(resolved)
                    .expect("load agent icon")
                    .is_some(),
                "agent 图标必须可加载: {resolved}"
            );
        }

        let provider_cases = [
            ("anthropic", "icons/anthropic.svg"),
            ("provider-anthropic", "icons/anthropic.svg"),
            ("zenmux-builder", "icons/zenmux.svg"),
            ("provider-zenmux", "icons/zenmux.svg"),
            ("openai", "icons/openai.svg"),
            ("deepseek", "icons/deepseek.svg"),
            ("minimax-cn", "icons/minimax.svg"),
            ("google", "icons/google.svg"),
            ("gemini", "icons/gemini.svg"),
            ("openrouter", "icons/openrouter.svg"),
            ("qwen-plus", "icons/qwen.svg"),
            ("moonshot-v1", "icons/kimi.svg"),
            ("zhipu-glm", "icons/zhipu.svg"),
            ("ollama-local", "icons/ollama.svg"),
            ("xai", "icons/xai.svg"),
            ("mistral", "icons/mistral.svg"),
            ("groq", "icons/groq.svg"),
            ("northwind-enterprise-gateway", "icons/provider.svg"),
        ];
        for (id, expected) in provider_cases {
            let resolved = provider_icon_path(id);
            assert_eq!(resolved, expected, "provider_icon_path({id:?})");
            assert!(
                DesktopAssets
                    .load(resolved)
                    .expect("load provider icon")
                    .is_some(),
                "provider 图标必须可加载: {resolved}"
            );
        }

        let tool_cases = [
            ("context7", false, false, "icons/context7.svg"),
            ("github", false, false, "icons/github.svg"),
            ("postgres-ro", false, false, "icons/postgres.svg"),
            ("linear-docs", false, false, "icons/linear.svg"),
            ("sentry", false, false, "icons/sentry.svg"),
            ("tavily", false, true, "icons/tavily.svg"),
            ("exa", false, true, "icons/exa.svg"),
            ("perplexity", false, true, "icons/perplexity.svg"),
            ("brave", false, true, "icons/brave.svg"),
            ("web_search", false, true, "icons/search.svg"),
            ("fetch", false, false, "icons/fetch.svg"),
            ("custom-search-engine", false, true, "icons/search.svg"),
            ("rust-review", true, false, "icons/skill.svg"),
            ("github-skill", true, false, "icons/skill.svg"),
            ("custom-internal-mcp", false, false, "icons/mcp.svg"),
        ];
        for (id, is_skill, is_search, expected) in tool_cases {
            let resolved = tool_icon_path(id, is_skill, is_search);
            assert_eq!(
                resolved, expected,
                "tool_icon_path({id:?}, skill={is_skill}, search={is_search})"
            );
            assert!(
                DesktopAssets
                    .load(resolved)
                    .expect("load tool icon")
                    .is_some(),
                "tool 图标必须可加载: {resolved}"
            );
        }
    }
}
