//! What the operator wants to add: found in a link, a command, a configuration or on this disk.
//!
//! Keys that came with it stay here; the page only learns which fields are filled.

pub mod bundle;
pub mod disk;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use serde::Serialize;
use serde_json::Value;
use zenpie_api::{RepositorySkillsDto, SkillFindingDto, SkillReviewDto};
use zenpie_gui_model::i18n::{HostKey, host_f, host_plural};
use zenpie_gui_model::matrix::paste::ParsedMcpServerItem;
use zenpie_x::skill_folder::{Finding, SkillFolder};
use zenpie_x::tmp::TempDir;

use crate::live::Kind;
use crate::secrets::without_keys;
use bundle::Bundle;

/// What the operator typed into the fields, by their names.
pub type Values = BTreeMap<String, Value>;

pub enum Found {
    /// On GitHub, at one commit.
    Skill {
        repository: Option<Arc<RepositorySkillsDto>>,
        path: String,
        review: Option<Arc<SkillReviewDto>>,
    },
    Folder(SkillOnDisk),
    Server(ParsedMcpServerItem),
    Bundle(Bundle),
}

pub struct SkillOnDisk {
    pub dir: PathBuf,
    pub skill: SkillFolder,
    /// Keeps the unpacked archive until it was copied.
    pub _unpacked: Option<Arc<TempDir>>,
}

/// Something to fill in before it can be added.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiField {
    pub name: String,
    pub label: String,
    pub note: String,
    /// `text`, `number`, `switch`, `folder` or `file`.
    pub kind: &'static str,
    pub many: bool,
    pub required: bool,
    pub secret: bool,
    /// A key came with what was pasted.
    pub filled: bool,
    pub value: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiTool {
    pub name: String,
    pub note: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiFound {
    pub kind: Kind,
    pub name: String,
    pub note: String,
    /// The command this machine will run.
    pub runs: Option<String>,
    /// The address it connects to.
    pub connects: Option<String>,
    pub fields: Vec<UiField>,
    pub tools: Vec<UiTool>,
    /// It was added before.
    pub there: bool,
    /// Why it would not work once added.
    pub warning: Option<String>,
    /// Why it cannot be added.
    pub blocked: Option<String>,
}

/// Something in a skill that the operator should know before it is added.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiRisk {
    pub name: String,
    pub text: String,
    pub files: Vec<String>,
}

pub fn risks_of(name: &str, findings: &[Finding]) -> Vec<UiRisk> {
    let mut by_reason: HashMap<&str, Vec<String>> = HashMap::new();
    for finding in findings {
        let files = by_reason.entry(finding.reason).or_default();
        if !files.contains(&finding.path) {
            files.push(finding.path.clone());
        }
    }
    let mut reasons: Vec<&str> = by_reason.keys().copied().collect();
    zenpie_x::sort::sort_by(&mut reasons, |a, b| a.cmp(b));
    reasons
        .into_iter()
        .filter_map(|reason| {
            let files = by_reason.remove(reason)?;
            Some(UiRisk {
                name: name.into(),
                text: host_plural(
                    HostKey::AddRiskFilesOne,
                    HostKey::AddRiskFilesOther,
                    files.len() as u64,
                    &[("reason", reason)],
                ),
                files,
            })
        })
        .collect()
}

pub fn risks_of_dto(name: &str, findings: &[SkillFindingDto]) -> Vec<UiRisk> {
    let mut by_reason: HashMap<&str, Vec<String>> = HashMap::new();
    for finding in findings {
        let files = by_reason.entry(finding.reason.as_str()).or_default();
        if !files.contains(&finding.path) {
            files.push(finding.path.clone());
        }
    }
    let mut reasons: Vec<&str> = by_reason.keys().copied().collect();
    zenpie_x::sort::sort_by(&mut reasons, |a, b| a.cmp(b));
    reasons
        .into_iter()
        .filter_map(|reason| {
            let files = by_reason.remove(reason)?;
            Some(UiRisk {
                name: name.into(),
                text: host_plural(
                    HostKey::AddRiskFilesOne,
                    HostKey::AddRiskFilesOther,
                    files.len() as u64,
                    &[("reason", reason)],
                ),
                files,
            })
        })
        .collect()
}

impl Found {
    pub fn kind(&self) -> Kind {
        match self {
            Self::Skill { .. } | Self::Folder(_) => Kind::Skill,
            Self::Server(_) | Self::Bundle(_) => Kind::Mcp,
        }
    }

    pub fn name(&self) -> String {
        match self {
            Self::Skill {
                review: Some(review),
                ..
            } => review.name.clone(),
            Self::Skill { path, .. } => path.rsplit('/').next().unwrap_or(path).into(),
            Self::Folder(on_disk) => on_disk.skill.name.clone(),
            Self::Server(item) => item.label.clone(),
            Self::Bundle(bundle) => bundle.name.clone(),
        }
    }

    /// The program this machine needs to run it, when it is looked up by name.
    pub fn program(&self) -> Option<&str> {
        let command = match self {
            Self::Server(item) => item.command_opt(),
            Self::Bundle(bundle) => Some(bundle.command.as_str()),
            _ => None,
        };
        command.filter(|c| !c.contains(['/', '\\', '$']))
    }

    /// As the page shows it. `there` and `warning` are for the caller to say.
    pub fn show(&self) -> UiFound {
        let mut shown = UiFound {
            kind: self.kind(),
            name: self.name(),
            note: String::new(),
            runs: None,
            connects: None,
            fields: Vec::new(),
            tools: Vec::new(),
            there: false,
            warning: None,
            blocked: None,
        };
        match self {
            Self::Skill { review, .. } => {
                let text = review
                    .as_ref()
                    .and_then(|r| r.files.get("SKILL.md").map(String::as_str));
                shown.note = text.map(description_in).unwrap_or_default();
            }
            Self::Folder(on_disk) => shown.note = on_disk.skill.description.clone(),
            Self::Server(item) => {
                let endpoint = Some(without_keys(&item.endpoint()));
                if item.command_opt().is_some() {
                    shown.runs = endpoint;
                } else {
                    shown.connects = endpoint;
                }
                shown.fields = item.secrets.iter().map(field_of).collect();
            }
            Self::Bundle(bundle) => {
                shown.note = bundle.note.clone();
                shown.runs = Some(bundle.shown_command());
                shown.fields = bundle.fields.clone();
                shown.tools = bundle.tools.clone();
                shown.blocked = bundle.blocked.clone();
            }
        }
        shown
    }
}

fn description_in(skill_md: &str) -> String {
    let line = skill_md
        .lines()
        .find_map(|l| l.strip_prefix("description:"));
    line.unwrap_or_default()
        .trim()
        .trim_matches(['"', '\''])
        .into()
}

/// People publish configurations with a stand-in where the key goes.
fn is_stand_in(value: &str) -> bool {
    let value = value.trim().to_ascii_lowercase();
    (value.starts_with('<') && value.ends_with('>'))
        || (value.starts_with("${") && value.ends_with('}'))
        || ["your-", "your_", "xxx", "..."]
            .iter()
            .any(|s| value.starts_with(s))
}

fn field_of(secret: &zenpie_gui_model::matrix::paste::ParsedMcpSecret) -> UiField {
    let stand_in = is_stand_in(&secret.value);
    UiField {
        name: secret.name.clone(),
        label: secret.name.clone(),
        note: String::new(),
        kind: "text",
        many: false,
        required: stand_in,
        secret: true,
        filled: !stand_in && !secret.value.is_empty(),
        value: Value::Null,
    }
}

/// A pasted server with the typed keys in it.
pub fn filled(item: &ParsedMcpServerItem, values: &Values) -> Result<ParsedMcpServerItem, String> {
    let mut item = item.clone();
    for secret in &mut item.secrets {
        if let Some(typed) = values.get(&secret.name).and_then(Value::as_str)
            && !typed.trim().is_empty()
        {
            secret.value = typed.trim().into();
        }
        if is_stand_in(&secret.value) {
            return Err(host_f(HostKey::AddFillSecret, &[("name", &secret.name)]));
        }
    }
    Ok(item)
}
