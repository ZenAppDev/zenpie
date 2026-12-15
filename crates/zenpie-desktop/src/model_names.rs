//! 桌面展示用名称。路由、去重和配置写入始终使用原始模型 ID。

use std::borrow::Cow;
use std::collections::BTreeMap;

use zenpie_api::ProviderModelItem;

use crate::agent_sync::AgentModelDetail;

pub(crate) fn bare_id<'a>(id: &'a str, provider: &str) -> &'a str {
    id.strip_prefix(provider.strip_prefix("peer:").unwrap_or(provider))
        .and_then(|rest| rest.strip_prefix('/'))
        .filter(|rest| !rest.is_empty())
        .unwrap_or(id)
}

// 目录是可选插件。保留有额外信息的原名，仅统一 ID、大小写、分隔符和省略品牌的写法。
fn same_spelling(name: &str, canonical: &str) -> bool {
    let separator = |c: char| c.is_whitespace() || matches!(c, '-' | '_');
    let matches = |candidate: &str| {
        let mut expected = candidate.split(separator).filter(|w| !w.is_empty());
        name.split(separator).filter(|w| !w.is_empty()).all(|word| {
            expected
                .next()
                .is_some_and(|w| w.eq_ignore_ascii_case(word))
        }) && expected.next().is_none()
    };
    matches(canonical)
        || canonical
            .split_once(separator)
            .is_some_and(|(brand, rest)| {
                !brand.is_empty() && brand.chars().all(char::is_alphabetic) && matches(rest)
            })
}

// 写成 ID 样式（全小写、无空白）的名称不算名称，如 Kimi 的 `k3`、聚合器的 `vendor/model`，与 magpie 的 `idLike` 一致。
fn id_like(name: &str) -> bool {
    !name.bytes().any(|b| b.is_ascii_uppercase()) && !name.contains(char::is_whitespace)
}

// 聚合器加在名称前的“厂商: ”（`OpenAI: GPT-6.3 Astra`）不是名称的一部分，判定与 magpie 的 `unrouted` 一致。
fn unrouted(name: &str) -> Option<&str> {
    let (vendor, rest) = name.split_once(": ")?;
    let rest = rest.trim();
    let vendor_like = !vendor.is_empty() && vendor.len() <= 24 && vendor.matches(' ').count() <= 2;
    (vendor_like && !rest.is_empty()).then_some(rest)
}

fn title<'a>(id: &'a str, name: &'a str, catalog: Option<&'a str>) -> Cow<'a, str> {
    let name = name.trim();
    // 带厂商前缀的名称交给目录名；目录没有时用去掉前缀的部分。
    let routed = unrouted(name);
    let name = routed.unwrap_or(name);
    let placeholder =
        routed.is_some() || name.is_empty() || name.eq_ignore_ascii_case(id) || id_like(name);
    if let Some(canonical) = catalog
        && (placeholder || same_spelling(name, canonical))
    {
        return Cow::Borrowed(canonical);
    }
    if !placeholder {
        return Cow::Borrowed(name);
    }
    // 无法推断时，上游名称（如 `GLM-5.4`）仍优于原始 ID。
    let fallback = if name.is_empty() { id } else { name };
    guess_title(id).map_or(Cow::Borrowed(fallback), Cow::Owned)
}

fn catalog_name(item: &ProviderModelItem) -> Option<&str> {
    item.capabilities
        .as_ref()?
        .get("catalog_name")?
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != item.id && !s.contains(char::is_control))
}

pub(crate) fn item_title(item: &ProviderModelItem) -> Cow<'_, str> {
    title(&item.id, &item.name, catalog_name(item))
}

pub(crate) fn matches_search(item: &ProviderModelItem, query: &str) -> bool {
    item.id.to_ascii_lowercase().contains(query)
        || item_title(item).to_ascii_lowercase().contains(query)
}

/// 工具会另行标注来源，避免重复展示供应商插件附带的同一标签。
pub(crate) fn agent_title(id: &str, item: Option<&ProviderModelItem>, label: &str) -> String {
    let item = item.filter(|m| m.id.trim() == id);
    let name = item.map_or("", |m| m.name.trim());
    let strip_label = |suffix: &str| {
        name.strip_suffix(')')?
            .strip_suffix(suffix)?
            .strip_suffix(" (")
    };
    let name = strip_label(label)
        .or_else(|| strip_label(label.split_once(" (")?.0))
        .filter(|base| !base.is_empty())
        .unwrap_or(name);
    title(id, name, item.and_then(catalog_name)).into_owned()
}

/// Agent 同步下发的展示名：`{可读名称} ({供应商标签})`。没有供应商标签时不生成。
pub(crate) fn agent_display_name(
    model_id: &str,
    provider_id: Option<&str>,
    provider_label: Option<&str>,
    item: Option<&ProviderModelItem>,
) -> Option<String> {
    let label = provider_label.map(str::trim).filter(|s| !s.is_empty())?;
    let base = provider_id.map_or(model_id, |pid| bare_id(model_id, pid.trim()));
    let title = agent_title(base, item, label);
    Some(format!("{title} ({label})"))
}

/// 同一来源可能同时提供点号与连字符两种 ID。重名时保留完整 ID，便于在工具中区分。
pub(crate) fn disambiguate_duplicate_names(details: &mut [AgentModelDetail]) {
    let mut names = BTreeMap::new();
    for detail in details.iter() {
        if let Some(name) = &detail.display_name {
            *names.entry(name.clone()).or_insert(0) += 1;
        }
    }
    for detail in details {
        if let Some(name) = &mut detail.display_name
            && names[name] > 1
        {
            *name = format!("{name} [{}]", detail.id);
        }
    }
}

fn version_part(s: &str) -> bool {
    (1..=2).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit())
}

fn capitalized(word: &str) -> Option<String> {
    let (first, rest) = word.split_at_checked(1)?;
    word.bytes()
        .all(|b| b.is_ascii_lowercase())
        .then(|| first.to_ascii_uppercase() + rest)
}

// 与 magpie 的 `guessName` 一致：只认按固定规则命名的两家，家族名与变体词不设白名单（`claude-fable-5.2`、`gpt-6.2-astra`）。
fn guess_title(id: &str) -> Option<String> {
    if let Some(rest) = id.strip_prefix("claude-") {
        let (family, version) = rest.split_once('-')?;
        let family = capitalized(family)?;
        return match version.split_once(['.', '-']) {
            Some((major, minor)) if version_part(major) && version_part(minor) => {
                Some(format!("Claude {family} {major}.{minor}"))
            }
            None if version_part(version) => Some(format!("Claude {family} {version}")),
            _ => None,
        };
    }
    let rest = id.strip_prefix("gpt-")?;
    let (version, variant) = rest.split_at(rest.find('-').unwrap_or(rest.len()));
    let valid = match version.split_once('.') {
        Some((major, minor)) => version_part(major) && version_part(minor),
        None => version_part(version),
    };
    if !valid {
        return None;
    }
    let mut title = format!("GPT-{version}");
    for word in variant.split('-').skip(1) {
        title.push(' ');
        match word {
            // OpenAI 的写法：GPT-5.4 mini、GPT-4.1 nano。
            "mini" | "nano" => title.push_str(word),
            _ => title.push_str(&capitalized(word)?),
        }
    }
    Some(title)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_precedes_local_rules_and_preserves_distinct_names() {
        let mut item = ProviderModelItem {
            id: "claude-sonnet-5.5".into(),
            name: "claude-sonnet-5.5".into(),
            capabilities: Some(serde_json::json!({"catalog_name":"Claude Sonnet 5.5 Extended"})),
            ..Default::default()
        };
        assert_eq!(item_title(&item), "Claude Sonnet 5.5 Extended");
        assert!(matches_search(&item, "extended"));
        assert_eq!(
            agent_title(&item.id, Some(&item), "Kiro (AWS)"),
            "Claude Sonnet 5.5 Extended"
        );
        item.name = "Sonnet-5.5-Extended".into();
        assert_eq!(item_title(&item), "Claude Sonnet 5.5 Extended");
        item.name = "Team Sonnet (1M)".into();
        assert_eq!(item_title(&item), "Team Sonnet (1M)");
        item.name.clear();
        item.capabilities = None;
        assert_eq!(item_title(&item), "Claude Sonnet 5.5");
    }

    #[test]
    fn searches_the_title_and_the_original_id() {
        let item = ProviderModelItem {
            id: "claude-opus-5.5".into(),
            ..Default::default()
        };
        assert!(matches_search(&item, "claude opus 5.5"));
        assert!(matches_search(&item, "opus-5.5"));
        assert!(!matches_search(&item, "opus 5.6"));
    }

    #[test]
    fn formats_only_recognized_ids_and_keeps_explicit_names() {
        for (id, expected) in [
            ("claude-opus-5.5", "Claude Opus 5.5"),
            ("claude-opus-5-5", "Claude Opus 5.5"),
            ("claude-sonnet-4", "Claude Sonnet 4"),
            ("gpt-5.4-mini", "GPT-5.4 mini"),
            ("gpt-5.3-codex-spark", "GPT-5.3 Codex Spark"),
            ("gpt-5.2-pro", "GPT-5.2 Pro"),
            ("claude-fable-5.2", "Claude Fable 5.2"),
            ("gpt-6.2-astra", "GPT-6.2 Astra"),
        ] {
            assert_eq!(title(id, "", None), expected);
            assert_eq!(title(id, id, None), expected);
            assert_eq!(title(id, " Custom (1M) ", None), "Custom (1M)");
        }
        for id in [
            "claude-opus-5.5-thinking",
            "claude-opus-5.",
            "custom-route",
            "claude-3-5-sonnet",
            "gpt-5-",
            "gpt-5-v2",
        ] {
            assert_eq!(title(id, "", None), id);
        }
        assert_eq!(title("glm-5.4", "GLM-5.4", None), "GLM-5.4");
        assert_eq!(title("gpt-5.4", "GPT-5.4", None), "GPT-5.4");
        assert_eq!(
            title("claude-opus-5.5", "CLAUDE-OPUS-5.5", None),
            "Claude Opus 5.5"
        );
        assert_eq!(title("k3", "k3", Some("Kimi K3")), "Kimi K3");
        assert_eq!(title("k3", "K3", Some("Kimi K3")), "Kimi K3");
        assert_eq!(
            title("k3.1-pro", "k3.1-pro-alias", Some("Kimi K3.1 Pro")),
            "Kimi K3.1 Pro"
        );
        assert_eq!(
            title("claude-sonnet-5", "anthropic/claude-sonnet-5", None),
            "Claude Sonnet 5"
        );
        assert_eq!(title("custom-route", "My Route", Some("Other")), "My Route");
        assert_eq!(
            title(
                "deepseek/deepseek-v4.1-flash",
                "DeepSeek: DeepSeek V4.1 Flash 1214",
                Some("DeepSeek V4.1 Flash")
            ),
            "DeepSeek V4.1 Flash"
        );
        assert_eq!(
            title("cloudflare/clef-2", "Cloudflare: Clef-2", None),
            "Clef-2"
        );
        assert_eq!(
            title("claude-opus-5.5", "Anthropic: Opus (Fast)", None),
            "Claude Opus 5.5"
        );
        assert_eq!(
            title("route", "Our own team route: Sonnet", Some("Other")),
            "Our own team route: Sonnet"
        );
    }
}
