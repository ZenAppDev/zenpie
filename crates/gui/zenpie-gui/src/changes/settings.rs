//! The settings that differ between two versions of a JSON or TOML file. The order of the keys and
//! the way the file is laid out do not count.

use serde::Serialize;
use serde_json::{Map, Value};
use zenpie_gui_model::i18n::{HostKey, host_f, host_plural};

use crate::secrets::{HIDDEN, LineMask, is_secret_name, without_keys};

const MAX_VALUE: usize = 300;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiSetting {
    /// The top-level key it lies under. Empty for a top-level key itself.
    pub group: String,
    pub name: String,
    pub before: Option<String>,
    pub after: Option<String>,
}

fn read(path: &str, text: &str) -> Option<Map<String, Value>> {
    if text.trim().is_empty() {
        return Some(Map::new());
    }
    let value: Value = match path.rsplit('.').next()? {
        "json" | "jsonc" => serde_json::from_str(&zenpie_x::strip_jsonc(text)).ok()?,
        "toml" => {
            let abi = zenpie_x::toml_codec::from_str::<zenpie_abi::json::Value>(text).ok()?;
            crate::json_bridge::abi_to_serde(&abi)
        }
        _ => return None,
    };
    match value {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

/// `None` when the file is no set of settings and only its lines can be compared.
pub fn settings_between(path: &str, before: &str, after: &str) -> Option<Vec<UiSetting>> {
    let (old, new) = (read(path, before)?, read(path, after)?);
    let mut out = Vec::new();
    compare(&mut Vec::new(), &old, &new, &mut out);
    // A replaced value matters more than one that comes along, and single keys come before groups.
    out.sort_by_key(|s: &UiSetting| {
        let rank = match (&s.before, &s.after) {
            (Some(_), Some(_)) => 0,
            (Some(_), None) => 1,
            _ => 2,
        };
        (s.group.clone(), rank)
    });
    Some(out)
}

fn compare(
    at: &mut Vec<String>,
    old: &Map<String, Value>,
    new: &Map<String, Value>,
    out: &mut Vec<UiSetting>,
) {
    let empty = Map::new();
    let added = new.keys().filter(|k| !old.contains_key(*k));
    for key in old.keys().chain(added) {
        let (a, b) = (old.get(key), new.get(key));
        if a == b {
            continue;
        }
        at.push(key.clone());
        match (a, b) {
            (Some(Value::Object(a)), Some(Value::Object(b))) => compare(at, a, b, out),
            (Some(Value::Object(a)), None) if !a.is_empty() => compare(at, a, &empty, out),
            (None, Some(Value::Object(b))) if !b.is_empty() => compare(at, &empty, b, out),
            _ => {
                let secret = at.iter().any(|part| is_secret_name(part));
                let (group, name) = match at.as_slice() {
                    [one] => (String::new(), one.clone()),
                    [group, rest @ ..] => (group.clone(), rest.join(".")),
                    [] => continue,
                };
                let before = a.map(|v| shown(v, secret));
                let mut after = b.map(|v| shown(v, secret));
                if !secret && before == after {
                    after = after.map(|text| {
                        host_f(HostKey::ChangesContentUpdated, &[("text", &text)])
                    });
                }
                out.push(UiSetting {
                    group,
                    name,
                    before,
                    after,
                });
            }
        }
        at.pop();
    }
}

fn shown(value: &Value, secret: bool) -> String {
    let text = match value {
        Value::Bool(_) | Value::Null | Value::Number(_) => value.to_string(),
        _ if secret => HIDDEN.into(),
        Value::String(text) => without_keys(text),
        // The entries themselves are for the raw lines.
        Value::Array(list) if list.iter().any(Value::is_object) => host_plural(
            HostKey::ChangesItemCountOne,
            HostKey::ChangesItemCountOther,
            list.len() as u64,
            &[],
        ),
        other => LineMask::default().show(&other.to_string()),
    };
    text.chars().take(MAX_VALUE).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drawn(path: &str, before: &str, after: &str) -> Vec<String> {
        settings_between(path, before, after)
            .into_iter()
            .flatten()
            .map(|s| {
                let side = |v: Option<String>| v.unwrap_or("-".into());
                format!(
                    "{}/{}: {} > {}",
                    s.group,
                    s.name,
                    side(s.before),
                    side(s.after)
                )
            })
            .collect()
    }

    #[test]
    fn a_new_order_or_layout_is_no_change() {
        let before = "// mine\n{ \"b\": 1, \"a\": { \"x\": [1, 2] } }";
        let after = "{\n  \"a\": {\n    \"x\": [1, 2]\n  },\n  \"b\": 1\n}\n";
        assert_eq!(settings_between("~/.x/s.json", before, after), Some(vec![]));
    }

    #[test]
    fn each_setting_is_one_entry_and_keys_are_hidden() {
        let before = r#"{ "model": "opus", "env": { "URL": "https://a.example", "MY_TOKEN": "abc", "OLD": "1" } }"#;
        let after = r#"{ "model": "sonnet", "env": { "URL": "http://b.example", "MY_TOKEN": "def" }, "hooks": { "a": { "on": true } } }"#;
        assert_eq!(
            drawn("s.json", before, after),
            [
                "/model: opus > sonnet",
                "env/MY_TOKEN: ••• > •••",
                "env/URL: https://a.example > http://b.example",
                "env/OLD: 1 > -",
                "hooks/a.on: - > true",
            ]
        );
    }

    #[test]
    fn a_list_of_objects_is_counted() {
        let before = r#"{ "a": [{ "x": 1 }], "b": ["one"] }"#;
        let after = r#"{ "a": [{ "x": 2 }], "b": ["one", "two"], "c": [{}, {}] }"#;
        assert_eq!(
            drawn("s.json", before, after),
            [
                "/a: 1 项 > 1 项，内容已更新",
                "/b: [\"one\"] > [\"one\",\"two\"]",
                "/c: - > 2 项",
            ]
        );
    }

    #[test]
    fn toml_is_read_too_and_plain_text_is_not() {
        let after = "model = \"a\"\n[servers.x]\nurl = \"http://b.example\"\n";
        assert_eq!(
            drawn("~/.codex/config.toml", "", after),
            ["/model: - > a", "servers/x.url: - > http://b.example"]
        );
        assert!(settings_between("CLAUDE.md", "", "# a").is_none());
        assert!(settings_between("broken.json", "{", "{}").is_none());
    }
}
