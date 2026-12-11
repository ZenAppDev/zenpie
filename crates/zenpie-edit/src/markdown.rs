use std::ops::Range;

use graviola::hashing::{Hash, Sha256};
use thiserror::Error;

const BEGIN: &str = "<!-- zenpie:begin";
const END: &str = "<!-- zenpie:end -->";

/// 拒绝无法安全区分受管内容与手写内容的编辑。
#[derive(Debug, PartialEq, Eq, Error)]
pub enum BlockError {
    #[error("无效的受管区块所有者")]
    InvalidOwner,
    #[error("受管标记损坏、重复或嵌套")]
    InvalidMarkers,
    #[error("受管区块的内容已被修改")]
    Drift,
}

fn valid_owner(owner: &str) -> bool {
    !owner.is_empty()
        && owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn digest(body: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let hash = Sha256::hash(body.as_bytes());
    let mut out = String::with_capacity(64);
    for &b in hash.as_ref() {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn locate(doc: &str, owner: &str, allow_drift: bool) -> Result<Option<Range<usize>>, BlockError> {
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
                if !allow_drift && digest(&doc[body_start..pos]) != expected {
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

/// 预览指定所有者的受管区块变更。`None` 移除该区块。保留区块外字节与文档换行风格。
/// 默认严格拒绝受管区块被外部手改（[`BlockError::Drift`]）。
pub fn edit_managed_markdown(
    doc: &str,
    owner: &str,
    body: Option<&str>,
) -> Result<String, BlockError> {
    edit_managed_markdown_with_options(doc, owner, body, false)
}

/// 预览指定所有者的受管区块变更，可通过 `allow_drift` 显式允许覆写已漂移的受管区块并重算 `sha256` 标记。
pub fn edit_managed_markdown_with_options(
    doc: &str,
    owner: &str,
    body: Option<&str>,
    allow_drift: bool,
) -> Result<String, BlockError> {
    if !valid_owner(owner) {
        return Err(BlockError::InvalidOwner);
    }
    let range = locate(doc, owner, allow_drift)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_agents_share_a_document() {
        let original = "\u{feff}# 手写\r\n";
        let a = edit_managed_markdown(original, "agent-a", Some("one\ntwo")).expect("insert");
        let b = edit_managed_markdown(&a, "agent-b", Some("第二段")).expect("append");
        assert!(b.starts_with(&a));
        assert!(!b.replace("\r\n", "").contains('\n'));
        assert_eq!(
            edit_managed_markdown(&b, "agent-a", Some("one\ntwo")).expect("repeat"),
            b
        );
        let changed = edit_managed_markdown(&b, "agent-a", Some("three")).expect("replace");
        assert!(changed.ends_with(&b[a.len()..]));
        assert_eq!(
            edit_managed_markdown(&changed, "agent-a", None).expect("remove"),
            original.to_owned() + &b[a.len()..]
        );
    }

    #[test]
    fn refuses_drift_or_ambiguous_markers() {
        let a = edit_managed_markdown("", "a", Some("old")).expect("insert");
        let modified = a.replace("\nold\n", "\nnew\n");
        assert_eq!(
            edit_managed_markdown(&modified, "a", None),
            Err(BlockError::Drift)
        );
        for broken in [a.replace(END, ""), format!("{a}{a}"), END.into()] {
            assert_eq!(
                edit_managed_markdown(&broken, "a", None),
                Err(BlockError::InvalidMarkers)
            );
            assert_eq!(
                edit_managed_markdown_with_options(&broken, "a", Some("x"), true),
                Err(BlockError::InvalidMarkers)
            );
        }
    }

    #[test]
    fn allow_drift_replaces_drifted_block_and_recomputes_sha256() {
        let original = "\u{feff}# 手写说明\r\n";
        let with_a = edit_managed_markdown(original, "agent-a", Some("v1")).expect("insert a");
        let with_ab = edit_managed_markdown(&with_a, "agent-b", Some("other")).expect("insert b");
        let drifted = with_ab.replace("\r\nv1\r\n", "\r\nuser-edited\r\n");

        assert_eq!(
            edit_managed_markdown(&drifted, "agent-a", Some("v2")),
            Err(BlockError::Drift)
        );
        assert_eq!(
            edit_managed_markdown_with_options(&drifted, "agent-a", Some("v2"), false),
            Err(BlockError::Drift)
        );

        let overwritten = edit_managed_markdown_with_options(&drifted, "agent-a", Some("v2"), true)
            .expect("overwrite drifted block");
        assert!(overwritten.starts_with(original));
        assert!(overwritten.contains("\r\nv2\r\n"));
        assert!(!overwritten.contains("user-edited"));
        assert!(overwritten.contains("owner=\"agent-b\""));
        assert!(!overwritten.replace("\r\n", "").contains('\n'));

        // 重算 sha256 后，严格模式再次编辑必须直接通过
        let next =
            edit_managed_markdown(&overwritten, "agent-a", Some("v3")).expect("strict follow-up");
        assert!(next.contains("\r\nv3\r\n"));

        // allow_drift 也支持解绑移除已漂移区块
        let removed = edit_managed_markdown_with_options(&drifted, "agent-a", None, true)
            .expect("remove drifted block");
        assert!(!removed.contains("owner=\"agent-a\""));
        assert!(removed.contains("owner=\"agent-b\""));
    }
}
