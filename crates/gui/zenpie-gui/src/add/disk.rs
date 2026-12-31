//! A file or folder of the operator: a skill, several of them, an archive, a bundle or a script.

use std::collections::VecDeque;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use zenpie_gui_model::i18n::{HostKey, host_f, host_t};
use zenpie_gui_model::matrix::paste::ParsedMcpServerItem;
use zenpie_x::archive::{ExtractOptions, ExtractTarget, extract_tar_gz_to_dir, extract_zip_with};
use zenpie_x::skill_folder::look_into_skill_folder;
use zenpie_x::tmp::TempDir;

use super::bundle::Bundle;
use super::{Found, SkillOnDisk};

const SKILL_MD: &str = "SKILL.md";
/// How deep, and through how many folders, skills are looked for.
const MAX_DEPTH: usize = 4;
const MAX_FOLDERS: usize = 2000;
const MAX_CONFIG_BYTES: u64 = 1024 * 1024;

const LIMITS: ExtractOptions = ExtractOptions {
    max_files: Some(20_000),
    max_file_bytes: Some(256 * 1024 * 1024),
    max_total_bytes: Some(512 * 1024 * 1024),
    sync_files: false,
};

pub enum Look {
    Found(Vec<Found>),
    /// A configuration to read like pasted text.
    Text(String),
}

/// The path in a typed or pasted text, when it is one: `/a/b`, `~/a`, `file:///a`, `C:\a`, with or
/// without quotes around it.
pub fn path_in(text: &str) -> Option<PathBuf> {
    let text = text.trim();
    let bare = ['"', '\'']
        .iter()
        .find_map(|q| text.strip_prefix(*q)?.strip_suffix(*q))
        .unwrap_or(text);
    if bare.contains('\n') {
        return None;
    }
    if let Some(rest) = bare.strip_prefix("~/") {
        return Some(zenpie_x::dirs::home_dir()?.join(rest));
    }
    let target = if let Some(url) = bare.strip_prefix("file://") {
        let decoded = url.replace("%20", " ");
        if cfg!(windows) {
            let trimmed = decoded.strip_prefix('/').unwrap_or(&decoded);
            if trimmed.as_bytes().get(1) == Some(&b':') {
                trimmed.to_string()
            } else {
                rooted_path(&decoded)
            }
        } else {
            decoded
        }
    } else if cfg!(windows) && bare.starts_with('/') && !bare.starts_with("//") {
        rooted_path(bare)
    } else {
        bare.replace("%20", " ")
    };
    let path = PathBuf::from(target);
    // `/usr/bin/tool --flag` is a command: only its first word is a path.
    let is_command = bare.contains(' ') && !path.exists();
    (path.is_absolute() && !is_command).then_some(path)
}

fn rooted_path(path: &str) -> String {
    let drive = std::env::current_dir()
        .ok()
        .and_then(|cwd| {
            cwd.components()
                .next()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "C:".into());
    format!("{drive}{}", path.replace('/', "\\"))
}

/// Look at `path`. Archives are unpacked below `scratch`.
pub fn look(path: &Path, scratch: &Path) -> Result<Look, String> {
    let meta = fs::metadata(path).map_err(|_| {
        let p = path.display().to_string();
        host_f(HostKey::AddDiskNotFound, &[("path", &p)])
    })?;
    if meta.is_dir() {
        return look_in(path, None).map(Look::Found);
    }
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    let ends = |all: &[&str]| all.iter().any(|end| name.ends_with(end));
    if name == "skill.md" {
        let dir = path
            .parent()
            .ok_or_else(|| host_t(HostKey::AddDiskSkillFolderNotFound).to_string())?;
        return look_in(dir, None).map(Look::Found);
    }
    if ends(&[".zip", ".skill", ".mcpb", ".dxt", ".tar.gz", ".tgz"]) {
        let dir = unpack(path, scratch, ends(&[".tar.gz", ".tgz"]))?;
        let at = dir.path().to_path_buf();
        return look_in(&at, Some(Arc::new(dir))).map(Look::Found);
    }
    if ends(&[".json"]) {
        if meta.len() > MAX_CONFIG_BYTES {
            return Err(host_t(HostKey::AddDiskFileTooLarge).into());
        }
        let text =
            fs::read_to_string(path).map_err(|_| host_t(HostKey::AddDiskReadFailed).to_string())?;
        return Ok(Look::Text(text));
    }
    let program = match name.rsplit_once('.').map(|(_, end)| end) {
        Some("py") => Some("python3"),
        Some("js" | "mjs" | "cjs") => Some("node"),
        _ if is_program(&meta) => None,
        _ => return Err(unknown()),
    };
    let full = path.display().to_string();
    let (command, args) = match program {
        Some(program) => (program.to_string(), vec![full]),
        None => (full, Vec::new()),
    };
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    Ok(Look::Found(vec![Found::Server(ParsedMcpServerItem {
        id: String::new(),
        label: stem.into_owned(),
        transport: "stdio".into(),
        url: String::new(),
        command,
        args,
        secrets: Vec::new(),
    })]))
}

fn unknown() -> String {
    host_t(HostKey::AddDiskUnknownFormat).into()
}

#[cfg(unix)]
fn is_program(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn is_program(_: &fs::Metadata) -> bool {
    false
}

fn unpack(archive: &Path, scratch: &Path, tar: bool) -> Result<TempDir, String> {
    let failed = |e: &dyn std::fmt::Display| {
        let detail = e.to_string();
        host_f(HostKey::AddDiskUnpackFailed, &[("detail", &detail)])
    };
    let dir = TempDir::create_in(scratch, "").map_err(|e| failed(&e))?;
    if tar {
        let file = File::open(archive).map_err(|e| failed(&e))?;
        extract_tar_gz_to_dir(file, dir.path(), &LIMITS).map_err(|e| failed(&e))?;
    } else {
        let to = |rel: &Path| Ok(ExtractTarget::Write(dir.path().join(rel)));
        extract_zip_with(archive, &LIMITS, to).map_err(|e| failed(&e))?;
    }
    Ok(dir)
}

/// A folder: an unpacked MCP bundle, or skills at any place in it.
fn look_in(dir: &Path, unpacked: Option<Arc<TempDir>>) -> Result<Vec<Found>, String> {
    if let Some(bundle) = Bundle::read(dir, unpacked.clone())? {
        return Ok(vec![Found::Bundle(bundle)]);
    }
    let mut out = Vec::new();
    let mut problem = None;
    let mut queue = VecDeque::from([(dir.to_path_buf(), 0)]);
    let mut seen = 0;
    while let Some((at, depth)) = queue.pop_front() {
        seen += 1;
        if seen > MAX_FOLDERS {
            return Err(host_t(HostKey::AddDiskFolderTooLarge).into());
        }
        if at.join(SKILL_MD).is_file() {
            match look_into_skill_folder(&at) {
                Ok(skill) => out.push(Found::Folder(SkillOnDisk {
                    dir: at,
                    skill,
                    _unpacked: unpacked.clone(),
                })),
                Err(e) => problem = Some(e.to_string()),
            }
            continue;
        }
        if depth < MAX_DEPTH {
            queue.extend(folders_in(&at).into_iter().map(|d| (d, depth + 1)));
        }
    }
    if out.is_empty() {
        return Err(problem.unwrap_or_else(unknown));
    }
    zenpie_x::sort::sort_by(&mut out, |a, b| a.name().cmp(&b.name()));
    Ok(out)
}

fn folders_in(dir: &Path) -> Vec<PathBuf> {
    const SKIPPED: [&str; 5] = [".git", "node_modules", ".venv", "target", "__MACOSX"];
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    entries
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|e| SKIPPED.iter().all(|s| e.file_name() != *s))
        .map(|e| e.path())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn lab() -> TempDir {
        TempDir::create_in(&std::env::temp_dir(), "zenpie-look-").expect("a folder")
    }

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().expect("inside")).expect("made");
        fs::write(path, text).expect("written");
    }

    fn names(path: &Path, scratch: &Path) -> Vec<String> {
        match look(path, scratch) {
            Ok(Look::Found(all)) => all.iter().map(Found::name).collect(),
            Ok(Look::Text(text)) => vec![text],
            Err(why) => vec![format!("!{why}")],
        }
    }

    #[test]
    fn a_folder_with_one_or_many_skills_is_read() {
        let lab = lab();
        let skill = |name: &str| format!("---\nname: {name}\ndescription: d\n---\n# x\n");
        write(&lab.path().join("repo/skills/pdf/SKILL.md"), &skill("pdf"));
        write(
            &lab.path().join("repo/skills/docx/SKILL.md"),
            &skill("docx"),
        );
        write(
            &lab.path().join("repo/node_modules/x/SKILL.md"),
            &skill("no"),
        );
        let scratch = lab.path().join("scratch");
        assert_eq!(names(&lab.path().join("repo"), &scratch), ["docx", "pdf"]);
        assert_eq!(
            names(&lab.path().join("repo/skills/pdf"), &scratch),
            ["pdf"]
        );
        assert_eq!(
            names(&lab.path().join("repo/skills/pdf/SKILL.md"), &scratch),
            ["pdf"]
        );
    }

    #[test]
    fn a_file_is_known_by_its_ending_and_anything_else_is_not_guessed() {
        let lab = lab();
        let scratch = lab.path().join("scratch");
        write(&lab.path().join("my server.py"), "");
        write(&lab.path().join("mcp.json"), "{\"mcpServers\": {}}");
        write(&lab.path().join("notes.txt"), "");
        write(&lab.path().join("empty/readme.md"), "");
        let Ok(Look::Found(found)) = look(&lab.path().join("my server.py"), &scratch) else {
            panic!("a script is a server");
        };
        let Some(Found::Server(server)) = found.first() else {
            panic!("a script is a server");
        };
        assert_eq!((server.command.as_str(), server.args.len()), ("python3", 1));
        assert_eq!(
            names(&lab.path().join("mcp.json"), &scratch),
            ["{\"mcpServers\": {}}"]
        );
        for unknown in ["notes.txt", "empty", "gone"] {
            assert!(
                names(&lab.path().join(unknown), &scratch)[0].starts_with('!'),
                "{unknown}"
            );
        }
    }

    /// A zip with stored files, written by hand.
    fn zip(path: &Path, files: &[(&str, &str)]) {
        let (mut body, mut directory) = (Vec::new(), Vec::new());
        for (name, text) in files {
            let sizes = (text.len() as u32).to_le_bytes();
            let name_len = (name.len() as u16).to_le_bytes();
            let at = (body.len() as u32).to_le_bytes();
            body.extend(b"PK\x03\x04");
            body.extend([0; 14]);
            body.extend(sizes);
            body.extend(sizes);
            body.extend(name_len);
            body.extend([0; 2]);
            body.extend(name.as_bytes());
            body.extend(text.as_bytes());
            directory.extend(b"PK\x01\x02");
            directory.extend([0; 16]);
            directory.extend(sizes);
            directory.extend(sizes);
            directory.extend(name_len);
            directory.extend([0; 12]);
            directory.extend(at);
            directory.extend(name.as_bytes());
        }
        let count = (files.len() as u16).to_le_bytes();
        let mut end = b"PK\x05\x06\0\0\0\0".to_vec();
        end.extend(count);
        end.extend(count);
        end.extend((directory.len() as u32).to_le_bytes());
        end.extend((body.len() as u32).to_le_bytes());
        end.extend([0; 2]);
        let mut file = File::create(path).expect("made");
        for part in [body, directory, end] {
            file.write_all(&part).expect("written");
        }
    }

    #[test]
    fn archives_are_unpacked_and_a_path_out_of_them_is_refused() {
        let lab = lab();
        let scratch = lab.path().join("scratch");
        let at = |name: &str| lab.path().join(name);
        zip(
            &at("a.skill"),
            &[("pdf/SKILL.md", "---\nname: pdf\n---\nx")],
        );
        let manifest = r#"{"name": "files", "server": {"type": "node", "entry_point": "a.js",
            "mcp_config": {"command": "node", "args": ["${__dirname}/a.js"]}}}"#;
        zip(&at("b.mcpb"), &[("manifest.json", manifest), ("a.js", "")]);
        zip(&at("c.zip"), &[("../out/SKILL.md", "x")]);
        assert_eq!(names(&at("a.skill"), &scratch), ["pdf"]);
        assert_eq!(names(&at("b.mcpb"), &scratch), ["files"]);
        assert!(names(&at("c.zip"), &scratch)[0].starts_with("!无法打开压缩包"));
        let left = fs::read_dir(&scratch).expect("made").count();
        assert_eq!(left, 0, "nothing stays when nobody looks at it any more");
    }

    #[test]
    fn a_path_is_told_from_a_command_and_a_link() {
        let home = zenpie_x::dirs::home_dir().expect("a home");
        assert_eq!(path_in("~/a b"), Some(home.join("a b")));
        if cfg!(windows) {
            assert_eq!(path_in("'/a'"), Some(rooted_path("/a").into()));
            assert_eq!(path_in("file:///C:/a%20b"), Some(PathBuf::from("C:\\a b")));
        } else {
            assert_eq!(path_in("'/a'"), Some("/a".into()));
            assert_eq!(path_in("file:///a%20b"), Some("/a b".into()));
        }
        for text in [
            "/usr/bin/python3 server.py",
            "npx -y x",
            "https://a.example",
            "a/b",
            "{\n}",
        ] {
            assert_eq!(path_in(text), None, "{text}");
        }
    }
}
