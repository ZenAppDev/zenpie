use std::ops::Range;

const BEGIN: &str = "<!-- zenpie:begin";
const END: &str = "<!-- zenpie:end -->";

#[derive(Debug, PartialEq, Eq)]
pub enum BlockError {
    InvalidOwner,
    InvalidMarkers,
    Drift,
}

impl std::fmt::Display for BlockError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidOwner => f.write_str("无效的受管区块所有者"),
            Self::InvalidMarkers => f.write_str("受管标记损坏、重复或嵌套"),
            Self::Drift => f.write_str("受管区块的内容已被修改"),
        }
    }
}

impl std::error::Error for BlockError {}

fn valid_owner(owner: &str) -> bool {
    !owner.is_empty()
        && owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn digest(body: &str) -> String {
    zenpie_x::crypto::sha256_hex(body.as_bytes())
}

fn locate(doc: &str, owner: &str) -> Result<Option<Range<usize>>, BlockError> {
    let mut block = None;
    let mut current = None;
    let mut pos = doc.len() - doc.trim_start_matches('\u{feff}').len();
    for line in doc[pos..].split_inclusive('\n') {
        let marker = line.trim_end_matches(['\r', '\n']);
        if marker.starts_with(BEGIN) {
            let (id, checksum) = marker
                .strip_prefix("<!-- zenpie:begin owner=\"")
                .and_then(|s| s.strip_suffix("\" -->"))
                .and_then(|s| s.split_once("\" sha256=\""))
                .ok_or(BlockError::InvalidMarkers)?;
            if current.is_some()
                || !valid_owner(id)
                || checksum.len() != 64
                || !checksum.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err(BlockError::InvalidMarkers);
            }
            current = Some((id, checksum, pos, pos + line.len()));
        } else if marker.starts_with("<!-- zenpie:end") {
            let (id, expected, start, body_start) =
                current.take().ok_or(BlockError::InvalidMarkers)?;
            if marker != END {
                return Err(BlockError::InvalidMarkers);
            }
            if id == owner {
                if block.is_some() {
                    return Err(BlockError::InvalidMarkers);
                }
                if digest(&doc[body_start..pos]) != expected {
                    return Err(BlockError::Drift);
                }
                block = Some(start..pos + line.len());
            }
        }
        pos += line.len();
    }
    if current.is_some() {
        return Err(BlockError::InvalidMarkers);
    }
    Ok(block)
}

pub fn edit_managed_markdown(
    doc: &str,
    owner: &str,
    body: Option<&str>,
) -> Result<String, BlockError> {
    if !valid_owner(owner) {
        return Err(BlockError::InvalidOwner);
    }
    let range = locate(doc, owner)?;
    let mut result = doc.to_owned();
    let Some(body) = body else {
        if let Some(range) = range {
            result.replace_range(range, "");
        }
        return Ok(result);
    };
    if body
        .lines()
        .any(|l| l.starts_with(BEGIN) || l.starts_with("<!-- zenpie:end"))
    {
        return Err(BlockError::InvalidMarkers);
    }
    let newline = if doc
        .split_once('\n')
        .is_some_and(|(prefix, _)| prefix.ends_with('\r'))
    {
        "\r\n"
    } else {
        "\n"
    };
    let mut body = body.replace("\r\n", "\n").replace('\n', newline);
    if !body.is_empty() && !body.ends_with(newline) {
        body.push_str(newline);
    }
    let mut new = format!(
        "{BEGIN} owner=\"{owner}\" sha256=\"{}\" -->{newline}{body}{END}",
        digest(&body)
    );
    if let Some(range) = range {
        if doc[range.clone()].ends_with('\n') {
            new.push_str(newline);
        }
        result.replace_range(range, &new);
    } else {
        if !result.trim_start_matches('\u{feff}').is_empty() && !result.ends_with('\n') {
            result.push_str(newline);
        }
        result.push_str(&new);
        result.push_str(newline);
    }
    Ok(result)
}
