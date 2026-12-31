//! What the public security checks on skills.sh say about skills of a GitHub repository.
//! A reminder only: an answer that is late or missing says nothing about a skill.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use serde::Deserialize;
use zenpie_x::http::Client;
use zenpie_x::url::Url;

const ADDRESS: &str = "https://www.skills.sh/tele/audit";
const TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Deserialize)]
struct Verdict {
    risk: String,
}

/// The checkers that warn, for each skill that one calls critical or two call high. A single
/// "high" is on many well-known skills, and a warning on everything warns about nothing.
pub(crate) async fn warnings(
    http: &Client,
    owner_repo: &str,
    skills: &[String],
) -> BTreeMap<String, Vec<String>> {
    let Ok(mut address) = Url::parse(ADDRESS) else {
        return BTreeMap::new();
    };
    {
        let mut pairs = address.query_pairs_mut();
        pairs.append_pair("source", owner_repo);
        pairs.append_pair("skills", &skills.join(","));
    }
    const MAX_AUDIT_RESPONSE_BYTES: usize = 256 * 1024;
    let ask = async {
        let answer = http
            .get(address)
            .timeout(TIMEOUT)
            .send()
            .await
            .ok()?
            .error_for_status()
            .ok()?;
        zenpie_x::http::read_bounded_bytes(answer, MAX_AUDIT_RESPONSE_BYTES)
            .await
            .ok()
    };
    ask.await.map_or_else(BTreeMap::new, |body| read(&body))
}

fn read(body: &[u8]) -> BTreeMap<String, Vec<String>> {
    let all: HashMap<String, HashMap<String, Verdict>> =
        zenpie_x::json::from_slice(body).unwrap_or_default();
    all.into_iter()
        .map(|(skill, verdicts)| {
            let critical = verdicts.values().any(|v| v.risk == "critical");
            let mut matched: Vec<(&str, &Verdict)> = verdicts
                .iter()
                .filter(|(_, v)| matches!(v.risk.as_str(), "high" | "critical"))
                .map(|(by, v)| (by.as_str(), v))
                .collect();
            matched.sort_by_key(|(a, _)| *a);
            let by: Vec<String> = matched
                .into_iter()
                .map(|(by, _)| name_of(by).to_string())
                .collect();
            (skill, critical, by)
        })
        .filter(|(_, critical, by)| *critical || by.len() > 1)
        .map(|(skill, _, by)| (skill, by))
        .collect()
}

fn name_of(checker: &str) -> &str {
    match checker {
        "ath" => "Agent Trust Hub",
        "socket" => "Socket",
        "snyk" => "Snyk",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_critical_or_two_high_are_reported_and_a_strange_answer_reports_none() {
        let body = br#"{"pdf": {"ath": {"risk": "safe"}, "snyk": {"risk": "high", "alerts": 2}},
            "docx": {"socket": {"risk": "high"}, "snyk": {"risk": "high"}, "new": {"risk": "purple"}},
            "pptx": {"snyk": {"risk": "critical"}},
            "xlsx": {"ath": {"risk": "medium"}}}"#;
        let all = read(body);
        assert_eq!(all["docx"], ["Snyk", "Socket"]);
        assert_eq!(all["pptx"], ["Snyk"]);
        assert_eq!(all.len(), 2);
        assert!(read(b"<html>").is_empty());
    }
}
