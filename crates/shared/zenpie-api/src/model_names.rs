use std::borrow::Cow;
use std::collections::BTreeMap;

use crate::ProviderModelItem;

use crate::AgentModelDetail;

pub fn bare_id<'a>(id: &'a str, provider: &str) -> &'a str {
    id.strip_prefix(provider.strip_prefix("peer:").unwrap_or(provider))
        .and_then(|rest| rest.strip_prefix('/'))
        .filter(|rest| !rest.is_empty())
        .unwrap_or(id)
}

fn split_colon_variant(id: &str) -> Option<(&str, &str)> {
    id.rsplit_once(':').filter(|(head, tail)| {
        head.contains('/')
            && !tail.is_empty()
            && !tail.contains(char::is_whitespace)
            && !tail.contains('/')
    })
}

pub fn display_model_name(model_id: &str) -> String {
    let trimmed = model_id.trim();
    let (base, suffix) = match split_colon_variant(trimmed) {
        Some((head, tail)) => (head, (!tail.eq_ignore_ascii_case("latest")).then_some(tail)),
        None => (trimmed, None),
    };
    let bare = base
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(base);
    let base_title = title(bare, "", None);
    match suffix {
        Some(tag) => format!("{base_title} · {tag}"),
        None => base_title.into_owned(),
    }
}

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

fn id_like(name: &str) -> bool {
    !name.bytes().any(|b| b.is_ascii_uppercase()) && !name.contains(char::is_whitespace)
}

fn title<'a>(id: &'a str, name: &'a str, catalog: Option<&'a str>) -> Cow<'a, str> {
    let raw_name = name.trim();
    let (name, had_vendor_prefix) = match raw_name.split_once(": ") {
        Some((vendor, rest))
            if !vendor.is_empty()
                && !rest.trim().is_empty()
                && !vendor.contains('/')
                && vendor.len() <= 32 =>
        {
            (rest.trim(), true)
        }
        _ => (raw_name, false),
    };
    let placeholder = name.is_empty() || name.eq_ignore_ascii_case(id) || id_like(name);
    if let Some(canonical) = catalog
        && (placeholder || had_vendor_prefix || same_spelling(name, canonical))
    {
        return Cow::Borrowed(canonical);
    }
    if had_vendor_prefix && let Some(guessed) = guess_title(id) {
        return Cow::Owned(guessed);
    }
    if !placeholder {
        return Cow::Borrowed(name);
    }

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

fn item_provider_suffix<'a>(id: &'a str, item: Option<&'a ProviderModelItem>) -> Option<&'a str> {
    item.and_then(|m| {
        m.provider_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                m.provider_slug
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
    })
    .or_else(|| {
        split_colon_variant(id)
            .map(|(_, tail)| tail)
            .filter(|t| !t.eq_ignore_ascii_case("latest"))
    })
}

fn title_with_variant<'a>(
    id: &'a str,
    name: &'a str,
    catalog: Option<&'a str>,
    provider: Option<&'a str>,
) -> Cow<'a, str> {
    let Some(provider) = provider else {
        return title(id, name, catalog);
    };
    let base_id = split_colon_variant(id).map_or(id, |(head, _)| head);
    let raw_name = name.trim();
    let base_name = if raw_name.eq_ignore_ascii_case(id) {
        ""
    } else if let Some((head, tail)) = raw_name.rsplit_once(" · ")
        && (tail.trim().eq_ignore_ascii_case(provider)
            || split_colon_variant(id)
                .is_some_and(|(_, slug)| tail.trim().eq_ignore_ascii_case(slug)))
    {
        head.trim()
    } else {
        raw_name
    };
    let base_title = title(base_id, base_name, catalog);
    if base_title == base_id {
        return Cow::Borrowed(id);
    }
    Cow::Owned(format!("{base_title} · {provider}"))
}

pub fn item_title(item: &ProviderModelItem) -> Cow<'_, str> {
    title_with_variant(
        &item.id,
        &item.name,
        catalog_name(item),
        item_provider_suffix(&item.id, Some(item)),
    )
}

pub fn matches_search(item: &ProviderModelItem, query: &str) -> bool {
    item.id.to_ascii_lowercase().contains(query)
        || item_title(item).to_ascii_lowercase().contains(query)
}

pub fn agent_title(id: &str, item: Option<&ProviderModelItem>, label: &str) -> String {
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
    title_with_variant(
        id,
        name,
        item.and_then(catalog_name),
        item_provider_suffix(id, item),
    )
    .into_owned()
}

pub fn agent_display_name(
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

pub fn disambiguate_duplicate_names(details: &mut [AgentModelDetail]) {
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

fn strip_date_suffix(id: &str) -> &str {
    if let Some((head, tail)) = id.rsplit_once('-')
        && tail.len() == 8
        && tail.starts_with("20")
        && tail.bytes().all(|b| b.is_ascii_digit())
    {
        return head;
    }
    id
}

fn is_dotted_version(s: &str) -> bool {
    !s.is_empty()
        && s.split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

fn format_family_token(word: &str) -> Option<String> {
    if word.is_empty() {
        return None;
    }
    if is_dotted_version(word) {
        return Some(word.to_string());
    }
    if let Some((first, rest)) = word.split_at_checked(1)
        && first.bytes().all(|b| b.is_ascii_lowercase())
        && !rest.is_empty()
        && is_dotted_version(rest)
    {
        return Some(format!("{}{rest}", first.to_ascii_uppercase()));
    }
    capitalized(word)
}

fn format_prefixed_family(brand: &str, rest: &str) -> Option<String> {
    let mut title = brand.to_string();
    let mut count = 0usize;
    for word in rest.split('-') {
        let formatted = format_family_token(word)?;
        title.push(' ');
        title.push_str(&formatted);
        count += 1;
    }
    (count > 0).then_some(title)
}

fn guess_title(id: &str) -> Option<String> {
    let id = strip_date_suffix(id.rsplit_once('/').map_or(id, |(_, bare)| bare));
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
    if let Some(rest) = id.strip_prefix("gpt-") {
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
                "mini" | "nano" => title.push_str(word),
                _ => title.push_str(&capitalized(word)?),
            }
        }
        return Some(title);
    }
    for (prefix, brand) in [
        ("deepseek-", "DeepSeek"),
        ("kimi-", "Kimi"),
        ("gemini-", "Gemini"),
        ("glm-", "GLM"),
    ] {
        if let Some(rest) = id.strip_prefix(prefix) {
            return format_prefixed_family(brand, rest);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guess_title_formats_common_non_gpt_and_non_claude_models() {
        assert_eq!(
            agent_title("deepseek/deepseek-flash", None, "peer"),
            "DeepSeek Flash"
        );
        assert_eq!(
            agent_title("tencent-cn/deepseek-v4.1-flash-1214", None, "peer"),
            "DeepSeek V4.1 Flash 1214"
        );
        assert_eq!(
            agent_title("kimi-cn/kimi-k3.1-pro", None, "peer"),
            "Kimi K3.1 Pro"
        );
        assert_eq!(
            agent_title("zenmux-payg/google/gemini-4-carbon", None, "peer"),
            "Gemini 4 Carbon"
        );
        assert_eq!(
            agent_title("zenmux-payg/google/gemini-helium", None, "peer"),
            "Gemini Helium"
        );
        assert_eq!(
            agent_title("codex/gpt-6.3-astra", None, "peer"),
            "GPT-6.3 Astra"
        );
        assert_eq!(
            agent_title("zenmux-payg/anthropic/claude-opus-5.6", None, "peer"),
            "Claude Opus 5.6"
        );
    }
}
