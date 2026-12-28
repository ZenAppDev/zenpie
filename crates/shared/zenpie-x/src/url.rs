use std::fmt;
use std::str::FromStr;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UrlParseError(String);

impl fmt::Display for UrlParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for UrlParseError {}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Url {
    scheme: String,
    username: String,
    password: Option<String>,
    host: Option<String>,
    port: Option<u16>,
    path: String,
    query: Option<String>,
    fragment: Option<String>,
    serialized: String,
}

#[derive(Debug, Clone)]
pub struct UrlOrigin {
    tuple: Option<(String, String, u16)>,
}

impl PartialEq for UrlOrigin {
    fn eq(&self, other: &Self) -> bool {
        match (&self.tuple, &other.tuple) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        }
    }
}

impl Url {
    pub fn parse(input: &str) -> Result<Self, UrlParseError> {
        let s = input.trim();
        let Some((scheme_raw, after_scheme)) = s.split_once("://") else {
            return Err(UrlParseError("missing scheme".into()));
        };
        if scheme_raw.is_empty()
            || !scheme_raw
                .bytes()
                .next()
                .is_some_and(|b| b.is_ascii_alphabetic())
            || !scheme_raw
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
        {
            return Err(UrlParseError("invalid scheme".into()));
        }
        let scheme = scheme_raw.to_ascii_lowercase();
        let (before_frag, fragment) = match after_scheme.split_once('#') {
            Some((a, b)) => (a, Some(b.to_string())),
            None => (after_scheme, None),
        };
        let (before_query, query) = match before_frag.split_once('?') {
            Some((a, b)) => (a, Some(b.to_string())),
            None => (before_frag, None),
        };
        let (authority, path_raw) = match before_query.find('/') {
            Some(idx) => (&before_query[..idx], &before_query[idx..]),
            None => (before_query, ""),
        };
        let (userinfo, hostport) = match authority.rsplit_once('@') {
            Some((u, h)) => (Some(u), h),
            None => (None, authority),
        };
        let (username, password) = match userinfo {
            Some(u) => match u.split_once(':') {
                Some((user, pass)) => (user.to_string(), Some(pass.to_string())),
                None => (u.to_string(), None),
            },
            None => (String::new(), None),
        };
        let (host, port) = parse_host_port(hostport)?;
        if host.is_none()
            && matches!(
                scheme.as_str(),
                "http" | "https" | "ws" | "wss" | "socks5" | "socks5h"
            )
        {
            return Err(UrlParseError("empty host".into()));
        }
        let path = if path_raw.is_empty() {
            "/".to_string()
        } else {
            normalize_path(path_raw)
        };
        let mut url = Self {
            scheme,
            username,
            password,
            host,
            port,
            path,
            query,
            fragment,
            serialized: String::new(),
        };
        url.rebuild_serialized();
        Ok(url)
    }

    pub fn scheme(&self) -> &str {
        &self.scheme
    }

    pub fn username(&self) -> &str {
        &self.username
    }

    pub fn set_username(&mut self, username: &str) -> Result<(), UrlParseError> {
        if self.host.is_none() {
            return Err(UrlParseError("URL 缺少主机名".into()));
        }
        self.username = username.to_string();
        self.rebuild_serialized();
        Ok(())
    }

    pub fn password(&self) -> Option<&str> {
        self.password.as_deref()
    }

    pub fn set_password(&mut self, password: Option<&str>) -> Result<(), UrlParseError> {
        if self.host.is_none() {
            return Err(UrlParseError("URL 缺少主机名".into()));
        }
        self.password = password.map(str::to_string);
        self.rebuild_serialized();
        Ok(())
    }

    pub fn host_str(&self) -> Option<&str> {
        self.host.as_deref()
    }

    pub fn port(&self) -> Option<u16> {
        self.port
    }

    pub fn port_or_known_default(&self) -> Option<u16> {
        self.port.or_else(|| default_port_for_scheme(&self.scheme))
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn query(&self) -> Option<&str> {
        self.query.as_deref()
    }

    pub fn set_query(&mut self, query: Option<&str>) {
        self.query = query.map(str::to_string);
        self.rebuild_serialized();
    }

    pub fn fragment(&self) -> Option<&str> {
        self.fragment.as_deref()
    }

    pub fn set_fragment(&mut self, fragment: Option<&str>) {
        self.fragment = fragment.map(str::to_string);
        self.rebuild_serialized();
    }

    pub fn query_pairs(&self) -> form_urlencoded::Parse<'_> {
        form_urlencoded::parse(self.query.as_deref().unwrap_or("").as_bytes())
    }

    pub fn query_pairs_mut(&mut self) -> QueryPairsMut<'_> {
        let existing = self.query.take().unwrap_or_default();
        QueryPairsMut {
            url: self,
            buf: existing,
        }
    }

    pub fn join(&self, input: &str) -> Result<Self, UrlParseError> {
        let s = input.trim();
        if s.is_empty() {
            let mut copy = self.clone();
            copy.set_fragment(None);
            return Ok(copy);
        }
        if has_scheme_prefix(s) {
            return Self::parse(s);
        }
        if let Some(rest) = s.strip_prefix("//") {
            return Self::parse(&format!("{}://{rest}", self.scheme));
        }
        let (before_frag, fragment) = match s.split_once('#') {
            Some((a, b)) => (a, Some(b.to_string())),
            None => (s, None),
        };
        let (path_part, query) = match before_frag.split_once('?') {
            Some((a, b)) => (a, Some(b.to_string())),
            None => (before_frag, None),
        };
        let mut out = self.clone();
        out.fragment = fragment;
        if path_part.is_empty() {
            if query.is_some() {
                out.query = query;
            }
        } else if path_part.starts_with('/') {
            out.path = normalize_path(path_part);
            out.query = query;
        } else {
            let base_dir = match self.path.rfind('/') {
                Some(idx) => &self.path[..=idx],
                None => "/",
            };
            out.path = normalize_path(&format!("{base_dir}{path_part}"));
            out.query = query;
        }
        out.rebuild_serialized();
        Ok(out)
    }

    pub fn as_str(&self) -> &str {
        &self.serialized
    }

    pub fn origin(&self) -> UrlOrigin {
        let tuple = self
            .host
            .as_ref()
            .zip(self.port_or_known_default())
            .map(|(h, p)| (self.scheme.clone(), h.clone(), p));
        UrlOrigin { tuple }
    }

    fn rebuild_serialized(&mut self) {
        let mut out = String::with_capacity(64);
        out.push_str(&self.scheme);
        out.push_str("://");
        if !self.username.is_empty() || self.password.is_some() {
            out.push_str(&self.username);
            if let Some(pass) = &self.password {
                out.push(':');
                out.push_str(pass);
            }
            out.push('@');
        }
        if let Some(host) = &self.host {
            out.push_str(host);
        }
        if let Some(port) = self.port
            && default_port_for_scheme(&self.scheme) != Some(port)
        {
            out.push(':');
            out.push_str(&port.to_string());
        }
        out.push_str(&self.path);
        if let Some(q) = &self.query {
            out.push('?');
            out.push_str(q);
        }
        if let Some(frag) = &self.fragment {
            out.push('#');
            out.push_str(frag);
        }
        self.serialized = out;
    }
}

pub struct QueryPairsMut<'a> {
    url: &'a mut Url,
    buf: String,
}

impl QueryPairsMut<'_> {
    pub fn clear(&mut self) -> &mut Self {
        self.buf.clear();
        self
    }

    pub fn append_pair(&mut self, name: &str, value: &str) -> &mut Self {
        if !self.buf.is_empty() {
            self.buf.push('&');
        }
        let encoded = form_urlencoded::Serializer::new(String::new())
            .append_pair(name, value)
            .finish();
        self.buf.push_str(&encoded);
        self
    }
}

impl Drop for QueryPairsMut<'_> {
    fn drop(&mut self) {
        self.url.query = (!self.buf.is_empty()).then(|| std::mem::take(&mut self.buf));
        self.url.rebuild_serialized();
    }
}

impl fmt::Display for Url {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.serialized)
    }
}

impl FromStr for Url {
    type Err = UrlParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl AsRef<str> for Url {
    fn as_ref(&self) -> &str {
        &self.serialized
    }
}

fn default_port_for_scheme(scheme: &str) -> Option<u16> {
    match scheme {
        "http" | "ws" => Some(80),
        "https" | "wss" => Some(443),
        "socks5" | "socks5h" => Some(1080),
        _ => None,
    }
}

fn parse_host_port(hostport: &str) -> Result<(Option<String>, Option<u16>), UrlParseError> {
    if hostport.is_empty() {
        return Ok((None, None));
    }
    if let Some(rest) = hostport.strip_prefix('[') {
        let Some((inside, after)) = rest.split_once(']') else {
            return Err(UrlParseError("unclosed IPv6 bracket".into()));
        };
        if inside.is_empty() || inside.parse::<std::net::Ipv6Addr>().is_err() {
            return Err(UrlParseError("invalid IPv6 host".into()));
        }
        let port = if after.is_empty() {
            None
        } else if let Some(p) = after.strip_prefix(':') {
            if p.is_empty() {
                None
            } else {
                Some(
                    p.parse::<u16>()
                        .map_err(|_| UrlParseError("invalid port".into()))?,
                )
            }
        } else {
            return Err(UrlParseError("invalid authority after IPv6".into()));
        };
        return Ok((Some(format!("[{}]", inside.to_ascii_lowercase())), port));
    }
    let (host_raw, port) = match hostport.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') => {
            let parsed_port = if p.is_empty() {
                None
            } else {
                Some(
                    p.parse::<u16>()
                        .map_err(|_| UrlParseError("invalid port".into()))?,
                )
            };
            (h, parsed_port)
        }
        _ => (hostport, None),
    };
    if host_raw.is_empty()
        || host_raw.bytes().any(|b| {
            b.is_ascii_control()
                || b.is_ascii_whitespace()
                || matches!(b, b':' | b'/' | b'\\' | b'@' | b'?' | b'#')
        })
    {
        return Err(UrlParseError("invalid host".into()));
    }
    Ok((Some(host_raw.to_ascii_lowercase()), port))
}

fn has_scheme_prefix(s: &str) -> bool {
    let Some(colon) = s.find(':') else {
        return false;
    };
    let scheme = &s[..colon];
    let mut bytes = scheme.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_alphabetic())
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
        && s[colon..].starts_with("://")
}

fn normalize_path(path: &str) -> String {
    let trailing_slash = path.ends_with('/');
    let trimmed = path.strip_prefix('/').unwrap_or(path);
    let trimmed = if trailing_slash {
        trimmed.strip_suffix('/').unwrap_or(trimmed)
    } else {
        trimmed
    };
    let mut stack: Vec<&str> = Vec::new();
    if !trimmed.is_empty() {
        for seg in trimmed.split('/') {
            match seg {
                "." => {}
                ".." => {
                    stack.pop();
                }
                other => stack.push(other),
            }
        }
    }
    let mut out = String::from("/");
    out.push_str(&stack.join("/"));
    if trailing_slash && !out.ends_with('/') {
        out.push('/');
    }
    out
}
