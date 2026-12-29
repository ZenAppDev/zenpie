//! Keeping keys out of everything the window shows.

pub const HIDDEN: &str = "•••";

/// How keys of well-known services start.
const KEY_STARTS: [&str; 9] = [
    "sk-",
    "zpk_",
    "ghp_",
    "gho_",
    "github_pat_",
    "xoxb-",
    "xoxp-",
    "AIza",
    "eyJ",
];

/// A setting, flag or header whose value is a key, judged by its name.
pub fn is_secret_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    [
        "key", "token", "secret", "password", "auth", "bearer", "cookie",
    ]
    .iter()
    .any(|word| name.contains(word))
}

/// A word that looks like a key by itself: a known start, or a long mix of letters and digits.
fn looks_like_key(word: &str) -> bool {
    if KEY_STARTS.iter().any(|start| word.starts_with(start)) {
        return word.len() > 8;
    }
    word.split(|c: char| !c.is_ascii_alphanumeric()).any(|run| {
        run.len() >= 24
            && run.bytes().any(|b| b.is_ascii_digit())
            && run.bytes().any(|b| b.is_ascii_alphabetic())
    })
}

/// Whether the word after this one is a key: `--api-key abc`, `Bearer abc`.
fn announces_key(word: &str) -> bool {
    (word.starts_with('-') && !word.contains('=') && is_secret_name(word))
        || word.eq_ignore_ascii_case("bearer")
}

fn hide_in_word(word: &str) -> String {
    if let Some((scheme, rest)) = word.split_once("://") {
        let (path, query) = rest
            .split_once('?')
            .map_or((rest, ""), |(p, _)| (p, "?•••"));
        let host_end = path.find('/').unwrap_or(path.len());
        let host = path[..host_end].rfind('@').map_or(0, |at| at + 1);
        let shown = path[host..]
            .split('/')
            .map(|part| if looks_like_key(part) { HIDDEN } else { part });
        return format!("{scheme}://{}{query}", shown.collect::<Vec<_>>().join("/"));
    }
    match word.split_once('=') {
        Some((name, value)) if is_secret_name(name) || looks_like_key(value) => {
            format!("{name}={HIDDEN}")
        }
        _ if looks_like_key(word) => HIDDEN.into(),
        _ => word.into(),
    }
}

/// An address or a command as it may be shown.
pub fn without_keys(endpoint: &str) -> String {
    let mut hide_next = false;
    hide_in_text(endpoint, &mut hide_next)
}

fn hide_in_text(text: &str, hide_next: &mut bool) -> String {
    let words = text.split(' ').map(|word| {
        if word.is_empty() {
            return String::new();
        }
        if std::mem::take(hide_next) {
            return HIDDEN.into();
        }
        *hide_next = announces_key(word);
        hide_in_word(word)
    });
    words.collect::<Vec<_>>().join(" ")
}

/// Hides the keys in a settings file, line after line. A name can stand on the line before its key.
#[derive(Default)]
pub struct LineMask {
    hide_next: bool,
}

impl LineMask {
    pub fn show(&mut self, line: &str) -> String {
        let mut out = String::with_capacity(line.len());
        let mut rest = line;
        while let Some(start) = rest.find('"') {
            let bare = self.bare(&rest[..start]);
            out.push_str(&bare);
            let inner = &rest[start + 1..];
            let Some(end) = closing_quote(inner) else {
                out.push('"');
                out.push_str(&self.value(inner));
                return out;
            };
            let after = &inner[end + 1..];
            let is_name = after.trim_start().starts_with([':', '=']);
            let text = &inner[..end];
            out.push('"');
            if is_name {
                self.hide_next = is_secret_name(text);
                out.push_str(text);
            } else {
                out.push_str(&self.value(text));
            }
            out.push('"');
            rest = after;
        }
        out.push_str(&self.bare(rest));
        out
    }

    fn value(&mut self, text: &str) -> String {
        if std::mem::take(&mut self.hide_next) && !text.is_empty() {
            return HIDDEN.into();
        }
        hide_in_text(text, &mut self.hide_next)
    }

    /// Text outside quotes: punctuation, numbers, `name =`, or a whole line of shell.
    fn bare(&mut self, text: &str) -> String {
        let name = text.trim_end();
        if let Some(name) = name
            .strip_suffix(['=', ':'])
            .filter(|n| !n.trim().is_empty())
        {
            self.hide_next =
                is_secret_name(name.rsplit(' ').find(|w| !w.is_empty()).unwrap_or(name));
            return text.into();
        }
        if text.contains(['}', '{']) || text.trim() == "," {
            let ends = text.contains('}');
            self.hide_next &= !ends;
            return text.into();
        }
        if !text.chars().any(char::is_alphanumeric) {
            return text.into();
        }
        self.hide_next = false;
        hide_in_text(text, &mut false)
    }
}

fn closing_quote(text: &str) -> Option<usize> {
    let mut escaped = false;
    text.char_indices().find_map(|(at, c)| {
        let closes = c == '"' && !escaped;
        escaped = c == '\\' && !escaped;
        closes.then_some(at)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_in_an_address_or_a_command_are_not_shown() {
        for (endpoint, shown) in [
            (
                "https://me:pass@mcp.example.com/mcp?api_key=abc",
                "https://mcp.example.com/mcp?•••",
            ),
            (
                "https://mcp.example.com/@scope/mcp",
                "https://mcp.example.com/@scope/mcp",
            ),
            (
                "https://mcp.example.com/s/a1b2c3d4e5f6a7b8c9d0e1f2/mcp",
                "https://mcp.example.com/s/•••/mcp",
            ),
            (
                "npx -y server --api-key abc --port 80",
                "npx -y server --api-key ••• --port 80",
            ),
            ("npx -y server --token=abc", "npx -y server --token=•••"),
            (
                "npx mcp-remote --header Authorization: Bearer abc",
                "npx mcp-remote --header Authorization: Bearer •••",
            ),
            ("npx -y server ghp_0123456789abcdef", "npx -y server •••"),
        ] {
            assert_eq!(without_keys(endpoint), shown);
        }
    }

    fn shown(text: &str) -> String {
        let mut mask = LineMask::default();
        text.lines()
            .map(|l| mask.show(l))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn keys_in_a_settings_file_are_not_shown() {
        for (text, wanted) in [
            (
                r#"  "ANTHROPIC_AUTH_TOKEN": "zpk_abc","#,
                r#"  "ANTHROPIC_AUTH_TOKEN": "•••","#,
            ),
            (
                r#"  "ANTHROPIC_BASE_URL": "http://127.0.0.1:3625","#,
                r#"  "ANTHROPIC_BASE_URL": "http://127.0.0.1:3625","#,
            ),
            (
                r#"{"headers": {"Authorization": "Bearer x y"}, "model": "a/b"}"#,
                r#"{"headers": {"Authorization": "•••"}, "model": "a/b"}"#,
            ),
            (r#"  "maxTokens": 200000,"#, r#"  "maxTokens": 200000,"#),
            (r#"api_key = "abc""#, r#"api_key = "•••""#),
            ("export OPENAI_API_KEY=abc", "export OPENAI_API_KEY=•••"),
            (
                "  \"args\": [\n    \"--api-key\",\n    \"abc\",\n    \"--port\"",
                "  \"args\": [\n    \"--api-key\",\n    \"•••\",\n    \"--port\"",
            ),
            (r#"  "apiKeyHelper": "","#, r#"  "apiKeyHelper": "","#),
            (
                r#"  "said": "she said \"hi\" and left""#,
                r#"  "said": "she said \"hi\" and left""#,
            ),
            (
                r#"  "model": "claude-sonnet-4-6-20260219""#,
                r#"  "model": "claude-sonnet-4-6-20260219""#,
            ),
            ("  key: sk-0123456789", "  key: •••"), // gitleaks:allow
        ] {
            assert_eq!(shown(text), wanted, "{text}");
        }
    }
}
