use std::fmt;

use serde::{Deserialize, Serialize};

pub const PAIRING_SCHEME_PREFIX: &str = "zenpie://connect?";

#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PairingUri {
    pub url: String,
    pub token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl fmt::Debug for PairingUri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairingUri")
            .field("url", &self.url)
            .field("token", &"<redacted>")
            .field("name", &self.name)
            .finish()
    }
}

impl PairingUri {
    pub fn new(url: impl Into<String>, token: impl Into<String>, name: Option<String>) -> Self {
        Self {
            url: url.into().trim().trim_end_matches('/').to_string(),
            token: token.into().trim().to_string(),
            name: name.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
        }
    }

    pub fn to_uri(&self) -> String {
        let mut out = format!(
            "{PAIRING_SCHEME_PREFIX}url={}&token={}",
            percent_encode(self.url.trim().trim_end_matches('/')),
            percent_encode(self.token.trim()),
        );
        if let Some(name) = self
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.push_str("&name=");
            out.push_str(&percent_encode(name));
        }
        out
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        let query = trimmed
            .strip_prefix(PAIRING_SCHEME_PREFIX)
            .ok_or_else(|| "pairing URI must start with `zenpie://connect?`".to_string())?;
        let mut url = None;
        let mut token = None;
        let mut name = None;
        for part in query.split('&') {
            if part.is_empty() {
                continue;
            }
            let (k, v) = part
                .split_once('=')
                .ok_or_else(|| format!("invalid query parameter `{part}`"))?;
            let decoded = percent_decode(v)?;
            match k {
                "url" => url = Some(decoded),
                "token" => token = Some(decoded),
                "name" => name = Some(decoded),
                _ => {}
            }
        }
        let url = url
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "pairing URI missing `url` parameter".to_string())?;
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err("pairing URI `url` must start with `http://` or `https://`".to_string());
        }
        let token = token
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "pairing URI missing `token` parameter".to_string())?;
        let name = name.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        Ok(Self { url, token, name })
    }
}

fn percent_encode(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0F) as usize] as char);
        }
    }
    out
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode(input: &str) -> Result<String, String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                if i + 2 >= bytes.len() {
                    return Err("truncated percent-escape in pairing URI".to_string());
                }
                let hi = hex_nibble(bytes[i + 1])
                    .ok_or_else(|| "invalid hex digit in pairing URI".to_string())?;
                let lo = hex_nibble(bytes[i + 2])
                    .ok_or_else(|| "invalid hex digit in pairing URI".to_string())?;
                out.push((hi << 4) | lo);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).map_err(|_| "invalid UTF-8 in pairing URI".to_string())
}
