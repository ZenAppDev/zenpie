//! What a plugin asks for, as a list of permissions.
//!
//! The title belongs to the kind of permission and never changes. The line under it says how far it
//! goes, and `details` holds every entry the plugin declares, with paths written the way a user knows them.

use std::collections::BTreeMap;

use zenpie_api::CapabilityDiff;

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

    let mut out = needs_for_paths(agent_paths);
    if *shell_wrapper {
        let why = "从终端启动 Agent 时同样经过 ZenPie，可随时还原";
        out.push(need("write", "修改终端启动配置", why));
    }
    if *mcp_stdio {
        let why = "仅运行你添加的命令，其行为不受 ZenPie 限制";
        out.push(need("run", "启动本地 MCP 服务器", why));
    }
    if !local_import_paths.is_empty() {
        out.push(need("read", "读取本机登录凭据", "仅在你选择导入时读取").with(local_import_paths));
    }
    if !http_allow_hosts.is_empty() {
        out.push(need("net", "访问网络", sites(http_allow_hosts)).with(http_allow_hosts));
    }
    if *allow_private_network {
        out.push(need(
            "net",
            "访问本机与局域网",
            "用于连接自行部署的模型服务",
        ));
    }
    if *allow_local_http {
        out.push(need("net", "使用未加密连接（HTTP）", "仅用于你填写的地址"));
    }
    if !probe_binaries.is_empty() {
        let why = "仅检测是否已安装，不会运行";
        out.push(need("read", "检测本机程序", why).with(probe_binaries));
    }
    if *storage {
        let folder = format!("~/.zenpie/data/plugins/{plugin}/data");
        out.push(need("data", "存储插件数据", "仅限插件自己的目录").with(&[folder]));
    }
    if !use_slots.is_empty() {
        out.push(need("run", "调用其他插件", "仅限声明的插件类型").with(use_slots));
    }
    out
}

fn sites(hosts: &[String]) -> String {
    let mut sites: BTreeMap<String, usize> = BTreeMap::new();
    for host in hosts {
        let mut end: Vec<&str> = host.rsplit('.').take(2).collect();
        end.reverse();
        *sites.entry(end.join(".")).or_default() += 1;
    }
    let names: Vec<String> = sites.into_keys().collect();
    match names.as_slice() {
        [a] if hosts.len() == 1 => format!("仅限 {}", hosts.first().unwrap_or(a)),
        [a] => format!("仅限 {a} 的 {} 个域名", hosts.len()),
        [a, b] => format!("仅限 {a} 与 {b}"),
        _ => format!("仅限 {} 个网站的域名", names.len()),
    }
}

fn needs_for_paths(paths: &[String]) -> Vec<Need> {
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
            library.push("ZenPie 技能库".into());
        } else if let Some(rest) = path.strip_prefix("$WORKSPACE/") {
            project.push(format!("项目目录/{rest}"));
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
            "修改配置文件",
            "写入模型、MCP 等设置，停用后自动还原",
        ),
        (
            rules,
            "write",
            "写入全局规则",
            "仅维护带标记的段落，不影响你编写的内容",
        ),
        (
            skills,
            "copy",
            "同步技能",
            "将所选技能复制到该目录，不影响已有技能",
        ),
        (library, "read", "读取技能库", "只读，不会修改"),
        (
            project,
            "read",
            "访问项目内的配置",
            "当前版本不会使用此权限",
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
        let line = |hosts: &[&str]| sites(&all_of(hosts));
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
    }

    #[test]
    fn every_permission_has_a_title_and_no_declared_entry_is_left_out() {
        let asked = everything();
        let needs = needs_of("x", &asked);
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
        assert!(needs_of("x", &CapabilityDiff::default()).is_empty());
    }
}
