//! Generic, declaration-driven local credential importer for `Slot::Provider` login flows.
//!
//! Security boundary:
//! - Candidate paths must exactly match `local_import_paths` from the confirmed plugin manifest;
//!   the gateway injects that trusted allowlist into the `authorize` response.
//! - The desktop UI displays the resolved local file path(s) and requires explicit user
//!   confirmation before reading any file contents.
//! - Bare absolute paths, `..` traversal, symlink escapes and undeclared files are denied.

use std::fs;
use std::path::{Component, Path, PathBuf};

use serde_json::{Value, json};
use zenpie_x::dirs::{Dirs, home_dir};

mod sqlite_read;
use self::sqlite_read::{SqliteKvQuery, read_sqlite_kv};

const MAX_JSON_FILE_BYTES: u64 = 256 * 1024;
const MAX_SQLITE_DB_BYTES: u64 = 64 * 1024 * 1024;
const MAX_SQLITE_VALUE_BYTES: usize = 256 * 1024;
const MAX_SOURCES: usize = 8;
const MAX_PATHS_PER_SOURCE: usize = 8;
const MAX_SQLITE_KEYS: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CompanionFieldSpec {
    pub(super) field: String,
    pub(super) suffix: String,
    pub(super) manifest_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum LocalSourceKind {
    JsonFile {
        companion_from_field: Option<CompanionFieldSpec>,
    },
    SqliteKv {
        table: String,
        key_column: String,
        value_column: String,
        keys: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ProbedLocalSource {
    pub(super) id: String,
    pub(super) label: String,
    pub(super) description: Option<String>,
    pub(super) kind: LocalSourceKind,
    pub(super) declared_path: String,
    pub(super) allowed_paths: Vec<String>,
    /// First existing, safety-validated file path for this source.
    pub(super) detected_path: Option<PathBuf>,
    /// Display candidate path when not found on this machine.
    pub(super) fallback_display_path: Option<String>,
}

impl ProbedLocalSource {
    pub(super) fn is_detected(&self) -> bool {
        self.detected_path.is_some()
    }

    pub(super) fn display_path(&self) -> String {
        if let Some(p) = &self.detected_path {
            p.display().to_string()
        } else if let Some(fb) = &self.fallback_display_path {
            fb.clone()
        } else {
            "未配置本机路径".into()
        }
    }

    pub(super) fn read_scope_hint(&self) -> String {
        match &self.kind {
            LocalSourceKind::JsonFile {
                companion_from_field: Some(c),
            } => format!(
                "仅读取该 JSON 文件及同目录下按 `{}` 关联的 `*{} ` 注册文件",
                c.field, c.suffix
            )
            .replace(" ` 注册", "` 注册"),
            LocalSourceKind::JsonFile {
                companion_from_field: None,
            } => "仅读取该 JSON 凭据文件".into(),
            LocalSourceKind::SqliteKv { table, keys, .. } => {
                format!("仅只读查询表 `{table}` 中的 {} 个凭据键", keys.len())
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ProbedLocalImport {
    pub(super) sources: Vec<ProbedLocalSource>,
    pub(super) allow_manual_paste: bool,
}

impl ProbedLocalImport {
    pub(super) fn first_detected_index(&self) -> Option<usize> {
        self.sources.iter().position(ProbedLocalSource::is_detected)
    }
}

#[derive(Debug, Clone)]
struct PathEnv {
    home: PathBuf,
    zenpie_root: Option<PathBuf>,
    config_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    appdata: Option<PathBuf>,
    local_appdata: Option<PathBuf>,
}

impl PathEnv {
    fn for_current_user() -> Result<Self, String> {
        let home = home_dir().ok_or_else(|| "无法确定当前用户主目录".to_string())?;
        let zenpie_root = Dirs::resolve(None).ok().map(|d| d.root_dir());
        let (config_dir, data_dir, appdata, local_appdata) = if cfg!(target_os = "macos") {
            let app_sup = home.join("Library").join("Application Support");
            (Some(app_sup.clone()), Some(app_sup), None, None)
        } else if cfg!(windows) {
            let ad = std::env::var_os("APPDATA")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join("AppData").join("Roaming"));
            let lad = std::env::var_os("LOCALAPPDATA")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join("AppData").join("Local"));
            (Some(ad.clone()), Some(ad.clone()), Some(ad), Some(lad))
        } else {
            let cfg = std::env::var_os("XDG_CONFIG_HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".config"));
            let data = std::env::var_os("XDG_DATA_HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".local").join("share"));
            (Some(cfg), Some(data), None, None)
        };
        Ok(Self {
            home,
            zenpie_root,
            config_dir,
            data_dir,
            appdata,
            local_appdata,
        })
    }

    #[cfg(test)]
    fn for_test(home: PathBuf) -> Self {
        let zenpie_root = Some(home.join(".zenpie"));
        let config_dir = Some(home.join(".config"));
        let data_dir = Some(home.join(".local").join("share"));
        let appdata = Some(home.join("AppData").join("Roaming"));
        let local_appdata = Some(home.join("AppData").join("Local"));
        Self {
            home,
            zenpie_root,
            config_dir,
            data_dir,
            appdata,
            local_appdata,
        }
    }

    fn expand_virtual_path(&self, raw: &str) -> Result<Option<PathBuf>, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.contains('\0') {
            return Err("声明的本机路径为空或包含非法字符".into());
        }
        let (base, rel): (Option<&PathBuf>, &str) = if let Some(r) = trimmed.strip_prefix("~/") {
            (Some(&self.home), r)
        } else if let Some(r) = trimmed.strip_prefix("$HOME/") {
            (Some(&self.home), r)
        } else if let Some(r) = trimmed.strip_prefix("$CONFIG_DIR/") {
            (self.config_dir.as_ref(), r)
        } else if let Some(r) = trimmed.strip_prefix("$DATA_DIR/") {
            (self.data_dir.as_ref(), r)
        } else if let Some(r) = trimmed.strip_prefix("$APPDATA/") {
            (self.appdata.as_ref(), r)
        } else if let Some(r) = trimmed.strip_prefix("$LOCALAPPDATA/") {
            (self.local_appdata.as_ref(), r)
        } else {
            return Err(format!(
                "不允许声明未受控路径 `{trimmed}`（必须以 `~/`、`$HOME/`、`$CONFIG_DIR/`、`$DATA_DIR/` 或 `$APPDATA/` 开头）"
            ));
        };

        let Some(root) = base else {
            // Platform-specific variable not applicable on this OS (e.g. $APPDATA on macOS).
            return Ok(None);
        };
        if rel.is_empty() {
            return Err(format!("声明路径 `{trimmed}` 缺少文件名"));
        }

        let rel_normalized = rel.replace('\\', "/");
        let mut full = root.clone();
        let mut pushed = 0usize;
        for comp in Path::new(&rel_normalized).components() {
            match comp {
                Component::Normal(seg) => {
                    full.push(seg);
                    pushed += 1;
                }
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(format!("声明路径 `{trimmed}` 包含非法跳转片段"));
                }
            }
        }
        if pushed == 0 {
            return Err(format!("声明路径 `{trimmed}` 无有效文件名"));
        }

        Ok(Some(full))
    }

    fn check_allowed_path(
        &self,
        candidate: &Path,
        declared_path: &str,
        allowed_paths: &[String],
    ) -> Result<(), String> {
        if !allowed_paths.iter().any(|allowed| allowed == declared_path) {
            return Err(format!("路径 `{declared_path}` 未在插件清单中声明"));
        }
        let canonical_home = fs::canonicalize(&self.home).unwrap_or_else(|_| self.home.clone());
        let check_target = fs::canonicalize(candidate).unwrap_or_else(|_| candidate.to_path_buf());

        if let Some(zp) = &self.zenpie_root {
            let zp_canon = fs::canonicalize(zp).unwrap_or_else(|_| zp.clone());
            if check_target.starts_with(&zp_canon) {
                return Err("拒绝读取 ZenPie 自身数据目录".into());
            }
        }

        let allowed_roots: Vec<PathBuf> = [
            Some(&canonical_home),
            self.config_dir.as_ref(),
            self.data_dir.as_ref(),
            self.appdata.as_ref(),
            self.local_appdata.as_ref(),
        ]
        .into_iter()
        .flatten()
        .map(|p| fs::canonicalize(p).unwrap_or_else(|_| p.clone()))
        .collect();

        if !allowed_roots.iter().any(|r| check_target.starts_with(r)) {
            return Err(format!(
                "路径 `{}` 超出允许的用户目录边界",
                candidate.display()
            ));
        }

        Ok(())
    }
}

fn is_valid_sql_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && s.len() <= 64
}

fn is_safe_filename_token(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && !s.contains("..")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn non_empty_trimmed<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Parse and probe a declarative `local_import` descriptor returned by `provider#authorize`.
///
/// Only checks file existence (`is_file()`); **never reads file contents**.
pub(super) fn probe_local_import(
    authorize_val: &Value,
) -> Result<Option<ProbedLocalImport>, String> {
    let Some(spec) = authorize_val.get("local_import") else {
        return Ok(None);
    };
    let env = PathEnv::for_current_user()?;
    probe_local_import_with_env(spec, &env).map(Some)
}

fn probe_local_import_with_env(spec: &Value, env: &PathEnv) -> Result<ProbedLocalImport, String> {
    let raw_sources = spec
        .get("sources")
        .and_then(Value::as_array)
        .ok_or_else(|| "插件返回了无效的本机导入声明（缺少 sources 列表）".to_string())?;
    if raw_sources.is_empty() || raw_sources.len() > MAX_SOURCES {
        return Err("插件声明的本机导入来源数量无效".into());
    }

    let allow_manual_paste = spec
        .get("allow_manual_paste")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let allowed_paths: Vec<String> = spec
        .get("allowed_paths")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();

    let mut probed = Vec::with_capacity(raw_sources.len());
    for raw in raw_sources {
        let id = non_empty_trimmed(raw, "id")
            .ok_or_else(|| "本机导入来源缺少 id".to_string())?
            .to_string();
        let label = non_empty_trimmed(raw, "label")
            .unwrap_or(id.as_str())
            .to_string();
        let description = non_empty_trimmed(raw, "description").map(str::to_string);
        let raw_paths = raw
            .get("paths")
            .and_then(Value::as_array)
            .ok_or_else(|| format!("本机导入来源 `{id}` 缺少 paths"))?;
        if raw_paths.is_empty() || raw_paths.len() > MAX_PATHS_PER_SOURCE {
            return Err(format!("本机导入来源 `{id}` 声明的路径数量超出范围"));
        }

        let kind = match non_empty_trimmed(raw, "kind") {
            Some("json_file") => {
                let companion_from_field = if let Some(comp) = raw.get("companion_from_field") {
                    let field = non_empty_trimmed(comp, "field")
                        .ok_or_else(|| format!("来源 `{id}` 的 companion_from_field 缺少 field"))?
                        .to_string();
                    let suffix = non_empty_trimmed(comp, "suffix")
                        .unwrap_or(".json")
                        .to_string();
                    if !is_safe_filename_token(&suffix) {
                        return Err(format!("来源 `{id}` 的伴随文件后缀不合法：`{suffix}`"));
                    }
                    let manifest_path = non_empty_trimmed(comp, "manifest_path")
                        .ok_or_else(|| format!("来源 `{id}` 的伴随文件缺少清单路径"))?
                        .to_string();
                    let placeholder = format!("{{{field}}}");
                    if !allowed_paths.contains(&manifest_path)
                        || !manifest_path.contains(&placeholder)
                    {
                        continue;
                    }
                    Some(CompanionFieldSpec {
                        field,
                        suffix,
                        manifest_path,
                    })
                } else {
                    None
                };
                LocalSourceKind::JsonFile {
                    companion_from_field,
                }
            }
            Some("sqlite_kv") => {
                let table = non_empty_trimmed(raw, "table")
                    .ok_or_else(|| format!("来源 `{id}` 缺少 SQLite 表名"))?;
                let key_column = non_empty_trimmed(raw, "key_column").unwrap_or("key");
                let value_column = non_empty_trimmed(raw, "value_column").unwrap_or("value");
                if !is_valid_sql_ident(table)
                    || !is_valid_sql_ident(key_column)
                    || !is_valid_sql_ident(value_column)
                {
                    return Err(format!("来源 `{id}` 的 SQLite 表名或列名不合法"));
                }
                let keys: Vec<String> = raw
                    .get("keys")
                    .and_then(Value::as_array)
                    .ok_or_else(|| format!("来源 `{id}` 缺少 SQLite keys 列表"))?
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
                if keys.is_empty() || keys.len() > MAX_SQLITE_KEYS {
                    return Err(format!("来源 `{id}` 的 SQLite keys 数量不合法"));
                }
                LocalSourceKind::SqliteKv {
                    table: table.to_string(),
                    key_column: key_column.to_string(),
                    value_column: value_column.to_string(),
                    keys,
                }
            }
            other => {
                return Err(format!(
                    "不支持的本机导入类型：{}",
                    other.unwrap_or("<empty>")
                ));
            }
        };

        let mut detected_path: Option<PathBuf> = None;
        let mut fallback_display_path: Option<String> = None;
        let mut declared_path: Option<String> = None;
        for p_val in raw_paths {
            let Some(raw_p) = p_val.as_str() else {
                continue;
            };
            if !allowed_paths.iter().any(|allowed| allowed == raw_p) {
                continue;
            }
            let Ok(Some(expanded)) = env.expand_virtual_path(raw_p) else {
                continue;
            };
            declared_path.get_or_insert_with(|| raw_p.to_string());
            if fallback_display_path.is_none() {
                fallback_display_path = Some(expanded.display().to_string());
            }
            if detected_path.is_none()
                && fs::metadata(&expanded).is_ok_and(|m| m.is_file())
                && env
                    .check_allowed_path(&expanded, raw_p, &allowed_paths)
                    .is_ok()
            {
                detected_path = Some(expanded);
                declared_path = Some(raw_p.to_string());
            }
        }
        let Some(declared_path) = declared_path else {
            continue;
        };

        probed.push(ProbedLocalSource {
            id,
            label,
            description,
            kind,
            declared_path,
            allowed_paths: allowed_paths.clone(),
            detected_path,
            fallback_display_path,
        });
    }

    Ok(ProbedLocalImport {
        sources: probed,
        allow_manual_paste,
    })
}

/// Read the user-confirmed local credential source and package it into the standard JSON payload
/// sent to `provider#finish` as `input`.
pub(super) fn read_local_import_source(source: &ProbedLocalSource) -> Result<String, String> {
    let env = PathEnv::for_current_user()?;
    read_local_import_source_with_env(source, &env)
}

fn read_local_import_source_with_env(
    source: &ProbedLocalSource,
    env: &PathEnv,
) -> Result<String, String> {
    let path = source
        .detected_path
        .as_ref()
        .ok_or_else(|| format!("本机未找到「{}」对应的凭据文件", source.label))?;
    env.check_allowed_path(path, &source.declared_path, &source.allowed_paths)?;

    let payload = match &source.kind {
        LocalSourceKind::JsonFile {
            companion_from_field,
        } => {
            let meta = fs::metadata(path).map_err(|e| format!("无法访问凭据文件：{e}"))?;
            if !meta.is_file() {
                return Err("目标路径不是普通文件".into());
            }
            if meta.len() > MAX_JSON_FILE_BYTES {
                return Err("凭据文件超过 256 KiB 安全上限".into());
            }
            let content = fs::read_to_string(path).map_err(|e| format!("读取凭据文件失败：{e}"))?;
            if !serde_json::from_str::<Value>(&content).is_ok_and(|v| v.is_object()) {
                return Err("本机凭据文件必须是 JSON 对象".into());
            }
            let companion = if let Some(spec) = companion_from_field
                && let Ok(parsed) = serde_json::from_str::<Value>(&content)
                && let Some(raw_token) = parsed
                    .get(&spec.field)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| is_safe_filename_token(s))
            {
                read_same_dir_companion(path, raw_token, spec, &source.allowed_paths, env)?
            } else {
                None
            };
            json!({
                "local_import": {
                    "source_id": source.id,
                    "kind": "json_file",
                    "content": content,
                    "companion": companion,
                }
            })
        }
        LocalSourceKind::SqliteKv {
            table,
            key_column,
            value_column,
            keys,
        } => {
            let kv = read_sqlite_kv(
                path,
                &SqliteKvQuery {
                    table,
                    key_column,
                    value_column,
                    keys,
                    max_db_bytes: MAX_SQLITE_DB_BYTES,
                    max_value_bytes: MAX_SQLITE_VALUE_BYTES,
                },
            )?;
            if kv.is_empty() {
                return Err(format!(
                    "在「{}」数据库中未找到已登录的凭据记录，请先在对应客户端完成登录",
                    source.label
                ));
            }
            json!({
                "local_import": {
                    "source_id": source.id,
                    "kind": "sqlite_kv",
                    "kv": kv,
                }
            })
        }
    };

    serde_json::to_string(&payload).map_err(|e| format!("序列化本机导入载荷失败：{e}"))
}

fn read_same_dir_companion(
    primary: &Path,
    token: &str,
    spec: &CompanionFieldSpec,
    allowed_paths: &[String],
    env: &PathEnv,
) -> Result<Option<String>, String> {
    let primary_canon = fs::canonicalize(primary).unwrap_or_else(|_| primary.to_path_buf());
    let Some(parent) = primary_canon.parent() else {
        return Ok(None);
    };
    let candidate = parent.join(format!("{token}{}", spec.suffix));
    let Ok(meta) = fs::metadata(&candidate) else {
        return Ok(None);
    };
    if !meta.is_file() || meta.len() > MAX_JSON_FILE_BYTES {
        return Ok(None);
    }
    let comp_canon = fs::canonicalize(&candidate).map_err(|e| format!("校验伴随文件失败：{e}"))?;
    if comp_canon.parent() != Some(parent) {
        return Err("安全策略拒绝跨目录符号链接伴随文件".into());
    }
    env.check_allowed_path(&comp_canon, &spec.manifest_path, allowed_paths)?;
    let content =
        fs::read_to_string(&comp_canon).map_err(|e| format!("读取伴随注册文件失败：{e}"))?;
    if !serde_json::from_str::<Value>(&content).is_ok_and(|v| v.is_object()) {
        return Err("伴随凭据文件必须是 JSON 对象".into());
    }
    Ok(Some(content))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_sensitive_paths_traversal_and_absolute_paths() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let env = PathEnv::for_test(tmp.path().to_path_buf());

        for bad in [
            "/etc/passwd",
            "~/.aws/sso/cache/../../credentials",
            "$HOME/../secret.json",
        ] {
            let spec = json!({
                "allowed_paths": [bad],
                "sources": [{
                    "id": "bad",
                    "label": "Bad",
                    "kind": "json_file",
                    "paths": [bad]
                }]
            });
            let probed = probe_local_import_with_env(&spec, &env).expect("bad path is skipped");
            assert!(probed.sources.is_empty(), "expected `{bad}` to be skipped");
            assert!(probed.allow_manual_paste);
        }
    }

    #[test]
    fn probes_and_reads_json_file_with_same_dir_companion() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let cache_dir = tmp.path().join(".aws").join("sso").join("cache");
        fs::create_dir_all(&cache_dir).expect("mkdir");
        fs::write(
            cache_dir.join("token.json"),
            r#"{"accessToken":"at_1","refreshToken":"rt_1","clientIdHash":"hash123"}"#,
        )
        .expect("write token");
        fs::write(
            cache_dir.join("hash123.json"),
            r#"{"clientId":"cid_1","clientSecret":"csec_1"}"#,
        )
        .expect("write companion");

        let env = PathEnv::for_test(tmp.path().to_path_buf());
        let spec = json!({
            "allowed_paths": [
                "~/.aws/sso/cache/token.json",
                "~/.aws/sso/cache/{clientIdHash}.json"
            ],
            "sources": [{
                "id": "ide",
                "label": "IDE Token",
                "kind": "json_file",
                "paths": ["~/.aws/sso/cache/token.json"],
                "companion_from_field": {
                    "field": "clientIdHash",
                    "suffix": ".json",
                    "manifest_path": "~/.aws/sso/cache/{clientIdHash}.json"
                }
            }]
        });

        let probed = probe_local_import_with_env(&spec, &env).expect("probe");
        assert_eq!(probed.sources.len(), 1);
        assert!(probed.sources[0].is_detected());

        let raw = read_local_import_source_with_env(&probed.sources[0], &env).expect("read");
        let parsed: Value = serde_json::from_str(&raw).expect("json");
        assert_eq!(parsed["local_import"]["source_id"], "ide");
        assert!(
            parsed["local_import"]["content"]
                .as_str()
                .expect("content")
                .contains("at_1")
        );
        assert!(
            parsed["local_import"]["companion"]
                .as_str()
                .expect("companion")
                .contains("cid_1")
        );
    }

    #[test]
    fn ignores_malicious_companion_traversal_field() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let cache_dir = tmp.path().join(".aws").join("sso").join("cache");
        fs::create_dir_all(&cache_dir).expect("mkdir");
        fs::write(
            cache_dir.join("token.json"),
            r#"{"accessToken":"at_1","clientIdHash":"../../secret"}"#,
        )
        .expect("write token");

        let env = PathEnv::for_test(tmp.path().to_path_buf());
        let spec = json!({
            "allowed_paths": [
                "~/.aws/sso/cache/token.json",
                "~/.aws/sso/cache/{clientIdHash}.json"
            ],
            "sources": [{
                "id": "ide",
                "label": "IDE Token",
                "kind": "json_file",
                "paths": ["~/.aws/sso/cache/token.json"],
                "companion_from_field": {
                    "field": "clientIdHash",
                    "suffix": ".json",
                    "manifest_path": "~/.aws/sso/cache/{clientIdHash}.json"
                }
            }]
        });
        let probed = probe_local_import_with_env(&spec, &env).expect("probe");
        let raw = read_local_import_source_with_env(&probed.sources[0], &env).expect("read");
        let parsed: Value = serde_json::from_str(&raw).expect("json");
        assert!(parsed["local_import"]["companion"].is_null());
    }

    #[test]
    fn undeclared_secret_file_is_not_probed() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path().join(".config").join("gh");
        fs::create_dir_all(&dir).expect("mkdir");
        fs::write(dir.join("hosts.yml"), "oauth_token: secret").expect("write");
        let spec = json!({
            "allowed_paths": [],
            "sources": [{
                "id": "not-granted",
                "kind": "json_file",
                "paths": ["~/.config/gh/hosts.yml"]
            }]
        });
        let probed =
            probe_local_import_with_env(&spec, &PathEnv::for_test(tmp.path().to_path_buf()))
                .expect("probe");
        assert!(probed.sources.is_empty());
    }

    #[test]
    fn missing_candidate_does_not_invalidate_other_paths_or_manual_paste() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let spec = json!({
            "allow_manual_paste": true,
            "allowed_paths": ["~/.missing/client.json"],
            "sources": [{
                "id": "missing",
                "kind": "json_file",
                "paths": ["~/.missing/client.json"]
            }]
        });
        let probed =
            probe_local_import_with_env(&spec, &PathEnv::for_test(tmp.path().to_path_buf()))
                .expect("missing path is not an error");
        assert!(probed.allow_manual_paste);
        assert_eq!(probed.sources.len(), 1);
        assert!(!probed.sources[0].is_detected());
    }

    #[test]
    fn probes_and_reads_sqlite_kv_source_when_sqlite3_is_available() {
        if std::process::Command::new("sqlite3")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let tmp = tempfile::tempdir().expect("tempdir");
        let db_dir = tmp.path().join(".local").join("share").join("demo-cli");
        fs::create_dir_all(&db_dir).expect("mkdir");
        let db_path = db_dir.join("data.sqlite3");
        let status = std::process::Command::new("sqlite3")
            .arg(&db_path)
            .arg(
                "CREATE TABLE auth_kv (key TEXT PRIMARY KEY, value TEXT);\
                 INSERT INTO auth_kv VALUES ('demo:token', '{\"access_token\":\"at1\",\"refresh_token\":\"rt1\"}');\
                 INSERT INTO auth_kv VALUES ('demo:reg', '{\"client_id\":\"c1\",\"client_secret\":\"s1\"}');",
            )
            .status()
            .expect("run sqlite3");
        assert!(status.success());

        let env = PathEnv::for_test(tmp.path().to_path_buf());
        let spec = json!({
            "allowed_paths": ["$DATA_DIR/demo-cli/data.sqlite3"],
            "sources": [{
                "id": "demo_cli",
                "label": "Demo CLI",
                "kind": "sqlite_kv",
                "paths": ["$DATA_DIR/demo-cli/data.sqlite3"],
                "table": "auth_kv",
                "key_column": "key",
                "value_column": "value",
                "keys": ["demo:token", "demo:reg"]
            }]
        });
        let probed = probe_local_import_with_env(&spec, &env).expect("probe");
        assert!(probed.sources[0].is_detected());
        let raw = read_local_import_source_with_env(&probed.sources[0], &env).expect("read");
        let parsed: Value = serde_json::from_str(&raw).expect("json");
        assert_eq!(parsed["local_import"]["kind"], "sqlite_kv");
        assert!(
            parsed["local_import"]["kv"]["demo:token"]
                .as_str()
                .expect("token")
                .contains("at1")
        );
        assert!(
            parsed["local_import"]["kv"]["demo:reg"]
                .as_str()
                .expect("reg")
                .contains("c1")
        );
    }
}
