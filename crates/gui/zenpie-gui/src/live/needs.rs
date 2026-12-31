//! What a plugin asks for, as a list of permissions.
//!
//! The title belongs to the kind of permission and never changes. The line under it says how far it
//! goes, and `details` holds every entry the plugin declares, with paths written the way a user knows them.

use std::collections::HashMap;

use zenpie_api::CapabilityDiff;
use zenpie_gui_model::i18n::{HostKey, Locale, current_locale, host_fmt, host_text};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Need {
    /// Picks the sign: `net`, `write`, `copy`, `read`, `data` or `run`.
    pub kind: &'static str,
    pub text: &'static str,
    pub why: String,
    pub details: Vec<String>,
}

fn need(kind: &'static str, text: &'static str, why: impl Into<String>) -> Need {
    Need {
        kind,
        text,
        why: why.into(),
        details: Vec::new(),
    }
}

impl Need {
    fn with(mut self, details: &[String]) -> Self {
        self.details = details.to_vec();
        self
    }
}

/// Every permission has a title: a new field does not compile until it is named here.
pub(super) fn needs_of(plugin: &str, asked: &CapabilityDiff) -> Vec<Need> {
    needs_of_for(plugin, asked, current_locale())
}

pub(super) fn needs_of_for(plugin: &str, asked: &CapabilityDiff, locale: Locale) -> Vec<Need> {
    let CapabilityDiff {
        http_allow_hosts,
        allow_private_network,
        allow_local_http,
        mcp_stdio,
        use_slots,
        storage,
        agent_paths,
        local_import_paths,
        probe_binaries,
        shell_wrapper,
    } = asked;

    let mut out = needs_for_paths(agent_paths, locale);
    if *shell_wrapper {
        let why = host_text(locale, HostKey::NeedShellWrapperWhy);
        out.push(need(
            "write",
            host_text(locale, HostKey::NeedShellWrapperText),
            why,
        ));
    }
    if *mcp_stdio {
        let why = host_text(locale, HostKey::NeedMcpStdioWhy);
        out.push(need(
            "run",
            host_text(locale, HostKey::NeedMcpStdioText),
            why,
        ));
    }
    if !local_import_paths.is_empty() {
        out.push(
            need(
                "read",
                host_text(locale, HostKey::NeedLocalImportText),
                host_text(locale, HostKey::NeedLocalImportWhy),
            )
            .with(local_import_paths),
        );
    }
    if !http_allow_hosts.is_empty() {
        out.push(
            need(
                "net",
                host_text(locale, HostKey::NeedNetText),
                sites(http_allow_hosts, locale),
            )
            .with(http_allow_hosts),
        );
    }
    if *allow_private_network {
        out.push(need(
            "net",
            host_text(locale, HostKey::NeedPrivateNetText),
            host_text(locale, HostKey::NeedPrivateNetWhy),
        ));
    }
    if *allow_local_http {
        out.push(need(
            "net",
            host_text(locale, HostKey::NeedLocalHttpText),
            host_text(locale, HostKey::NeedLocalHttpWhy),
        ));
    }
    if !probe_binaries.is_empty() {
        let why = host_text(locale, HostKey::NeedProbeBinariesWhy);
        out.push(
            need(
                "read",
                host_text(locale, HostKey::NeedProbeBinariesText),
                why,
            )
            .with(probe_binaries),
        );
    }
    if *storage {
        let folder = format!("~/.zenpie/data/plugins/{plugin}/data");
        out.push(
            need(
                "data",
                host_text(locale, HostKey::NeedStorageText),
                host_text(locale, HostKey::NeedStorageWhy),
            )
            .with(&[folder]),
        );
    }
    if !use_slots.is_empty() {
        out.push(
            need(
                "run",
                host_text(locale, HostKey::NeedUseSlotsText),
                host_text(locale, HostKey::NeedUseSlotsWhy),
            )
            .with(use_slots),
        );
    }
    out
}

fn sites(hosts: &[String], locale: Locale) -> String {
    let mut sites: HashMap<String, usize> = HashMap::new();
    for host in hosts {
        let mut end: Vec<&str> = host.rsplit('.').take(2).collect();
        end.reverse();
        *sites.entry(end.join(".")).or_default() += 1;
    }
    let mut names: Vec<String> = sites.into_keys().collect();
    zenpie_x::sort::sort_by(&mut names, |a, b| a.cmp(b));
    match names.as_slice() {
        [a] if hosts.len() == 1 => host_fmt(
            locale,
            HostKey::NeedNetOnlySingle,
            &[("host", hosts.first().unwrap_or(a))],
        ),
        [a] => {
            let count = hosts.len().to_string();
            host_fmt(
                locale,
                HostKey::NeedNetOnlySiteCount,
                &[("site", a), ("count", &count)],
            )
        }
        [a, b] => host_fmt(locale, HostKey::NeedNetOnlyTwo, &[("a", a), ("b", b)]),
        _ => {
            let count = names.len().to_string();
            host_fmt(locale, HostKey::NeedNetOnlyMulti, &[("count", &count)])
        }
    }
}

fn needs_for_paths(paths: &[String], locale: Locale) -> Vec<Need> {
    let (mut library, mut skills, mut rules, mut settings, mut project) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for raw in paths {
        let path = raw.trim_end_matches("/**").trim_end_matches("/*");
        let path = path
            .strip_prefix("$HOME/")
            .map_or_else(|| path.into(), |p| format!("~/{p}"));
        let name = path
            .rsplit('/')
            .next()
            .unwrap_or(&path)
            .to_ascii_lowercase();
        if path.starts_with("$ZENPIE_SKILLS") {
            library.push(host_text(locale, HostKey::NeedPathSkillsLibrary).into());
        } else if let Some(rest) = path.strip_prefix("$WORKSPACE/") {
            project.push(host_fmt(
                locale,
                HostKey::NeedPathProjectDir,
                &[("rest", rest)],
            ));
        } else if name == "skills" {
            skills.push(path);
        } else if [".md", ".mdc", ".rules"]
            .iter()
            .any(|end| name.ends_with(end))
        {
            rules.push(path);
        } else {
            settings.push(path);
        }
    }
    let kinds = [
        (
            settings,
            "write",
            host_text(locale, HostKey::NeedPathSettingsText),
            host_text(locale, HostKey::NeedPathSettingsWhy),
        ),
        (
            rules,
            "write",
            host_text(locale, HostKey::NeedPathRulesText),
            host_text(locale, HostKey::NeedPathRulesWhy),
        ),
        (
            skills,
            "copy",
            host_text(locale, HostKey::NeedPathSkillsText),
            host_text(locale, HostKey::NeedPathSkillsWhy),
        ),
        (
            library,
            "read",
            host_text(locale, HostKey::NeedPathLibraryText),
            host_text(locale, HostKey::NeedPathLibraryWhy),
        ),
        (
            project,
            "read",
            host_text(locale, HostKey::NeedPathProjectText),
            host_text(locale, HostKey::NeedPathProjectWhy),
        ),
    ];
    kinds
        .into_iter()
        .filter(|(entries, ..)| !entries.is_empty())
        .map(|(entries, kind, text, why)| need(kind, text, why).with(&entries))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_of(entries: &[&str]) -> Vec<String> {
        entries.iter().map(|e| e.to_string()).collect()
    }

    fn everything() -> CapabilityDiff {
        CapabilityDiff {
            http_allow_hosts: all_of(&["a.example"]),
            allow_private_network: true,
            allow_local_http: true,
            mcp_stdio: true,
            use_slots: all_of(&["mcp"]),
            storage: true,
            agent_paths: all_of(&["~/.x/unknown-kind"]),
            local_import_paths: all_of(&["~/.x/auth.json"]),
            probe_binaries: all_of(&["x"]),
            shell_wrapper: true,
        }
    }

    #[test]
    fn paths_are_told_apart_and_all_of_them_are_listed() {
        let asked = CapabilityDiff {
            agent_paths: all_of(&[
                "~/.claude.json",
                "~/.claude/settings.json",
                "$HOME/.claude/CLAUDE.md",
                "~/.claude/skills/**",
                "$WORKSPACE/.mcp.json",
            ]),
            ..Default::default()
        };
        let needs = needs_of("agent-claude", &asked);
        let shown: Vec<(&str, Vec<&str>)> = needs
            .iter()
            .map(|n| (n.text, n.details.iter().map(String::as_str).collect()))
            .collect();
        assert_eq!(
            shown,
            [
                (
                    "修改配置文件",
                    vec!["~/.claude.json", "~/.claude/settings.json"]
                ),
                ("写入全局规则", vec!["~/.claude/CLAUDE.md"]),
                ("同步技能", vec!["~/.claude/skills"]),
                ("访问项目内的配置", vec!["项目目录/.mcp.json"]),
            ]
        );
    }

    #[test]
    fn the_line_under_the_network_says_how_far_it_goes() {
        let line = |hosts: &[&str]| sites(&all_of(hosts), Locale::ZhCn);
        assert_eq!(line(&["api.a.example"]), "仅限 api.a.example");
        assert_eq!(
            line(&["api.a.example", "auth.a.example"]),
            "仅限 a.example 的 2 个域名"
        );
        assert_eq!(
            line(&["api.a.example", "b.example"]),
            "仅限 a.example 与 b.example"
        );
        assert_eq!(line(&["a.x", "b.x", "a.y", "a.z"]), "仅限 4 个网站的域名");

        let en = |hosts: &[&str]| sites(&all_of(hosts), Locale::EnUs);
        assert_eq!(en(&["api.a.example"]), "Restricted to api.a.example");
        assert_eq!(
            en(&["api.a.example", "auth.a.example"]),
            "Restricted to 2 domains under a.example"
        );
        assert_eq!(
            en(&["api.a.example", "b.example"]),
            "Restricted to a.example and b.example"
        );
        assert_eq!(
            en(&["a.x", "b.x", "a.y", "a.z"]),
            "Restricted to domains across 4 sites"
        );
    }

    #[test]
    fn every_permission_has_a_title_and_no_declared_entry_is_left_out() {
        let asked = everything();
        for locale in [Locale::ZhCn, Locale::EnUs] {
            let needs = needs_of_for("x", &asked, locale);
            assert_eq!(needs.len(), 10);
            assert!(needs.iter().all(|n| !n.why.is_empty()));
            let listed: Vec<&String> = needs.iter().flat_map(|n| &n.details).collect();
            for entry in [
                &asked.http_allow_hosts,
                &asked.use_slots,
                &asked.agent_paths,
                &asked.local_import_paths,
                &asked.probe_binaries,
            ]
            .into_iter()
            .flatten()
            {
                assert!(listed.contains(&entry), "{entry}");
            }
            assert!(needs_of_for("x", &CapabilityDiff::default(), locale).is_empty());
        }
        let en_needs = needs_of_for("x", &asked, Locale::EnUs);
        assert!(en_needs.iter().any(|n| n.text == "Network access"));
        assert!(en_needs.iter().any(|n| n.text == "Modify config files"));
    }
}
