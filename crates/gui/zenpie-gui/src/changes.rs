//! What ZenPie changes in an agent's files, line by line and without keys.

use std::collections::BTreeMap;

use serde::Serialize;
use similar::{ChangeTag, TextDiff};
#[cfg(test)]
use zenpie_agent::{ChangeGroup, ChangeKind, FileChange, Preview};
use zenpie_api::{AgentFileChangeDto, AgentPreviewChangesResponse};

use crate::secrets::LineMask;

mod settings;
pub use settings::UiSetting;
use settings::settings_between;

/// Unchanged lines shown around a change.
const AROUND: usize = 2;
const MAX_LINES: usize = 400;
const MAX_LINE: usize = 400;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiLine {
    /// `same`, `add`, `del`, or `gap` where unchanged lines are left out.
    pub tag: &'static str,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiFileChange {
    pub path: String,
    /// `new`, `edit` or `gone`.
    pub kind: &'static str,
    pub added: usize,
    pub removed: usize,
    pub lines: Vec<UiLine>,
    /// The same change as settings, when the file is made of them.
    pub settings: Option<Vec<UiSetting>>,
    /// Existing non-ZenPie HTTP(S) gateway URL being replaced by ZenPie's local gateway.
    pub replaced_endpoint: Option<String>,
    /// Said instead of the lines.
    pub note: Option<String>,
}

#[cfg(test)]
fn word(kind: ChangeKind) -> &'static str {
    match kind {
        ChangeKind::Create => "new",
        ChangeKind::Update => "edit",
        ChangeKind::Delete => "gone",
    }
}

fn word_str(kind: &str) -> &'static str {
    match kind {
        "create" => "new",
        "delete" => "gone",
        _ => "edit",
    }
}

pub fn changes_of_dto(preview: AgentPreviewChangesResponse) -> Vec<UiFileChange> {
    let mut out = Vec::new();
    let mut skills: BTreeMap<String, (&'static str, usize)> = BTreeMap::new();
    for change in &preview.changes {
        if let Some(skill) = change.skill.as_deref() {
            let folder = format!("/{skill}/");
            let end = change.path.find(&folder).map(|at| at + folder.len() - 1);
            let path = change.path[..end.unwrap_or(change.path.len())].to_string();
            skills.entry(path).or_insert((word_str(&change.kind), 0)).1 += 1;
        } else {
            out.push(change_of_dto(change));
        }
    }
    out.extend(
        skills
            .into_iter()
            .map(|(path, (kind, files))| UiFileChange {
                path,
                kind,
                added: 0,
                removed: 0,
                lines: Vec::new(),
                settings: None,
                replaced_endpoint: None,
                note: Some(match kind {
                    "gone" => format!("移除技能 · {files} 个文件"),
                    _ => format!("同步技能 · {files} 个文件"),
                }),
            }),
    );
    out
}

fn change_of_dto(change: &AgentFileChangeDto) -> UiFileChange {
    change_of_parts(
        &change.path,
        word_str(&change.kind),
        change.before.as_deref(),
        change.after.as_deref(),
        change.is_binary,
    )
}

#[cfg(test)]
pub fn changes_of(preview: Preview) -> Vec<UiFileChange> {
    let mut out = Vec::new();
    let mut skills: BTreeMap<String, (ChangeKind, usize)> = BTreeMap::new();
    for change in &preview.changes {
        match &change.group {
            ChangeGroup::Config => out.push(change_of(change)),
            ChangeGroup::Skill { skill, .. } => {
                let folder = format!("/{skill}/");
                let end = change.path.find(&folder).map(|at| at + folder.len() - 1);
                let path = change.path[..end.unwrap_or(change.path.len())].to_string();
                skills.entry(path).or_insert((change.kind(), 0)).1 += 1;
            }
        }
    }
    out.extend(
        skills
            .into_iter()
            .map(|(path, (kind, files))| UiFileChange {
                path,
                kind: word(kind),
                added: 0,
                removed: 0,
                lines: Vec::new(),
                settings: None,
                replaced_endpoint: None,
                note: Some(match kind {
                    ChangeKind::Delete => format!("移除技能 · {files} 个文件"),
                    _ => format!("同步技能 · {files} 个文件"),
                }),
            }),
    );
    out.extend(preview.keychain.iter().map(|k| UiFileChange {
        path: format!("系统钥匙串 · {}", k.service),
        kind: "edit",
        added: 0,
        removed: 0,
        lines: Vec::new(),
        settings: None,
        replaced_endpoint: None,
        note: Some("保存此 Agent 专用的 ZenPie 密钥".into()),
    }));
    out
}

#[cfg(test)]
fn change_of(change: &FileChange) -> UiFileChange {
    change_of_parts(
        &change.path,
        word(change.kind()),
        change.before.as_deref(),
        change.after.as_deref(),
        change.is_binary,
    )
}

fn change_of_parts(
    path: &str,
    kind: &'static str,
    before_opt: Option<&str>,
    after_opt: Option<&str>,
    is_binary: bool,
) -> UiFileChange {
    let before = before_opt.unwrap_or_default();
    let after = after_opt.unwrap_or_default();
    let diff = TextDiff::from_lines(before, after);
    // One mask for each side, so that a name on one line hides the key on the next.
    let (mut old, mut new) = (LineMask::default(), LineMask::default());
    let mut shown = Vec::new();
    let (mut added, mut removed) = (0, 0);
    for change in diff.iter_all_changes() {
        let raw = change.value().trim_end_matches(['\n', '\r']);
        let (tag, text) = match change.tag() {
            ChangeTag::Equal => {
                new.show(raw);
                ("same", old.show(raw))
            }
            ChangeTag::Delete => {
                removed += 1;
                ("del", old.show(raw))
            }
            ChangeTag::Insert => {
                added += 1;
                ("add", new.show(raw))
            }
        };
        shown.push(UiLine {
            tag,
            text: text.chars().take(MAX_LINE).collect(),
        });
    }
    let is_text = before_opt.is_some() || after_opt.is_some();
    let settings = settings_between(path, before, after);
    let replaced_endpoint = settings.as_deref().and_then(find_replaced_endpoint);
    UiFileChange {
        path: path.replacen("$HOME/", "~/", 1),
        kind,
        added,
        removed,
        lines: near_changes(shown),
        settings,
        replaced_endpoint,
        note: (is_binary || !is_text).then(|| "非文本文件，不支持预览".into()),
    }
}

fn looks_like_http_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.starts_with("http://") || trimmed.starts_with("https://")
}

fn is_loopback_http_url(raw: &str) -> bool {
    let trimmed = raw.trim().to_ascii_lowercase();
    let Some(rest) = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))
    else {
        return false;
    };
    let host_port = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host_port
        .strip_prefix('[')
        .and_then(|s| s.split(']').next())
        .unwrap_or_else(|| host_port.split(':').next().unwrap_or(""));
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

fn normalize_url_cmp(raw: &str) -> String {
    raw.trim().trim_end_matches('/').to_ascii_lowercase()
}

/// Detects when enabling an Agent replaces an existing external/third-party gateway URL
/// (e.g. Magpie, CC-Switch, LiteLLM, corporate proxy) with ZenPie's local loopback gateway.
fn find_replaced_endpoint(settings: &[UiSetting]) -> Option<String> {
    for s in settings {
        let (Some(before), Some(after)) = (s.before.as_deref(), s.after.as_deref()) else {
            continue;
        };
        let b = before.trim();
        let a = after.trim();
        if looks_like_http_url(b)
            && is_loopback_http_url(a)
            && normalize_url_cmp(b) != normalize_url_cmp(a)
        {
            return Some(b.to_string());
        }
    }
    None
}

/// Leave out what is far from every change.
fn near_changes(all: Vec<UiLine>) -> Vec<UiLine> {
    let changed: Vec<usize> = (0..all.len()).filter(|i| all[*i].tag != "same").collect();
    let near = |i: usize| {
        let after = changed.partition_point(|c| *c < i.saturating_sub(AROUND));
        changed.get(after).is_some_and(|c| *c <= i + AROUND)
    };
    let mut out: Vec<UiLine> = Vec::new();
    let gap = || UiLine {
        tag: "gap",
        text: String::new(),
    };
    for (i, line) in all.into_iter().enumerate() {
        if out.len() >= MAX_LINES {
            out.push(gap());
            break;
        }
        if near(i) {
            out.push(line);
        } else if out.last().is_none_or(|l| l.tag != "gap") {
            out.push(gap());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preview(changes: Vec<FileChange>) -> Preview {
        Preview {
            agent: "agent-claude".into(),
            changes,
            keychain: Vec::new(),
            launcher: None,
            digest: String::new(),
            applied_fields: Default::default(),
        }
    }

    fn drawn(change: &UiFileChange) -> Vec<String> {
        let line = |l: &UiLine| format!("{} {}", l.tag, l.text);
        change.lines.iter().map(line).collect()
    }

    #[test]
    fn only_the_changed_lines_and_their_neighbours_are_shown_without_keys() {
        let before = "{\n  \"a\": 1,\n  \"b\": 2,\n  \"c\": 3,\n  \"theme\": \"dark\"\n}\n";
        let after = "{\n  \"a\": 1,\n  \"b\": 2,\n  \"c\": 3,\n  \"theme\": \"dark\",\n  \"token\": \"zpk_0123456789\"\n}\n";
        let change =
            FileChange::inline("~/.x/s.json", "/x", Some(before.into()), Some(after.into()));
        let all = changes_of(preview(vec![change]));
        assert_eq!((all[0].kind, all[0].added, all[0].removed), ("edit", 2, 1));
        assert_eq!(
            drawn(&all[0]),
            [
                "gap ",
                "same   \"b\": 2,",
                "same   \"c\": 3,",
                "del   \"theme\": \"dark\"",
                "add   \"theme\": \"dark\",",
                "add   \"token\": \"•••\"",
                "same }",
            ]
        );
    }

    #[test]
    fn a_new_file_is_all_new_and_a_skill_is_one_entry() {
        let new = FileChange::inline("$HOME/.x/s.json", "/x", None, Some("{}\n".into()));
        let mut one = FileChange::inline("~/.x/skills/pdf/SKILL.md", "/x", None, Some("a".into()));
        one.group = ChangeGroup::Skill {
            skill: "pdf".into(),
            rel_path: "SKILL.md".into(),
            dynamic: false,
            is_manifest: false,
        };
        let two = FileChange {
            path: "~/.x/skills/pdf/a/b.py".into(),
            ..one.clone()
        };
        let all = changes_of(preview(vec![new, one, two]));
        assert_eq!(all.len(), 2);
        assert_eq!((all[0].path.as_str(), all[0].kind), ("~/.x/s.json", "new"));
        assert_eq!(all[1].path, "~/.x/skills/pdf");
        assert_eq!(all[1].note.as_deref(), Some("同步技能 · 2 个文件"));
    }

    #[test]
    fn detects_replaced_external_relay_endpoint_without_vendor_hardcoding() {
        let before = r#"{"env":{"ANTHROPIC_BASE_URL":"http://127.0.0.1:8787/v1"}}"#;
        let after = r#"{"env":{"ANTHROPIC_BASE_URL":"http://127.0.0.1:3625"}}"#;
        let change = FileChange::inline(
            "~/.claude/settings.json",
            "/tmp/settings.json",
            Some(before.into()),
            Some(after.into()),
        );
        let all = changes_of(preview(vec![change]));
        assert_eq!(
            all[0].replaced_endpoint.as_deref(),
            Some("http://127.0.0.1:8787/v1")
        );

        let fresh = FileChange::inline(
            "~/.claude/settings.json",
            "/tmp/settings.json",
            Some("{}".into()),
            Some(after.into()),
        );
        let fresh_all = changes_of(preview(vec![fresh]));
        assert_eq!(fresh_all[0].replaced_endpoint, None);
    }
}
