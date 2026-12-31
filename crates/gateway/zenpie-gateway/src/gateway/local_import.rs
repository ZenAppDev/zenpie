use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use zenpie_api::{
    LocalImportProbeRequest, ProbedLocalImport, ProbedLocalSource, ProviderFinishLocalImportRequest,
};
use zenpie_x::dirs::{Dirs, home_dir};
use zenpie_x::json::{Value, json};

use super::Shared;
use super::admin::rpc::{DispatchMatch, RpcRequest, try_dispatch};
use super::admin::{AdminError, AdminResult, ok_admin};
use super::state::PeerLocality;
use crate::gateway::Json;

mod sqlite_read;
use self::sqlite_read::{SqliteKvQuery, read_sqlite_kv};

const MAX_JSON_FILE_BYTES: u64 = 256 * 1024;
const MAX_SQLITE_DB_BYTES: u64 = 64 * 1024 * 1024;
const MAX_SQLITE_VALUE_BYTES: usize = 256 * 1024;
const MAX_SOURCES: usize = 8;
const MAX_PATHS_PER_SOURCE: usize = 8;
const MAX_SQLITE_KEYS: usize = 16;
const MAX_LOCAL_IMPORT_SESSIONS: usize = 32;
const LOCAL_IMPORT_SESSION_TTL: Duration = Duration::from_secs(5 * 60);

#[derive(Debug, Clone, PartialEq, Eq)]
struct CompanionFieldSpec {
    field: String,
    suffix: String,
    manifest_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum LocalSourceKind {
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

impl LocalSourceKind {
    fn read_scope_hint(&self) -> String {
        match self {
            Self::JsonFile {
                companion_from_field: Some(c),
            } => format!(
                "仅读取该 JSON 文件及同目录下按 `{}` 关联的 `*{}` 注册文件",
                c.field, c.suffix
            ),
            Self::JsonFile {
                companion_from_field: None,
            } => "仅读取该 JSON 文件，不会扫描目录或读取其他应用数据".into(),
            Self::SqliteKv { keys, .. } => {
                format!("仅以只读模式读取指定的 {} 个键", keys.len())
            }
        }
    }
}

#[derive(Debug, Clone)]
struct RecordedLocalSource {
    id: String,
    label: String,
    description: Option<String>,
    kind: LocalSourceKind,
    declared_path: String,
    allowed_paths: Vec<String>,
    detected_path: Option<PathBuf>,
    fallback_display_path: Option<String>,
}

impl RecordedLocalSource {
    fn to_dto(&self) -> ProbedLocalSource {
        let display_path = self
            .detected_path
            .as_ref()
            .map(|p| p.display().to_string())
            .or_else(|| self.fallback_display_path.clone())
            .unwrap_or_else(|| "未配置本机路径".into());
        ProbedLocalSource {
            id: self.id.clone(),
            label: self.label.clone(),
            description: self.description.clone(),
            detected: self.detected_path.is_some(),
            display_path,
            read_scope_hint: self.kind.read_scope_hint(),
        }
    }
}

struct RecordedLocalImportSession {
    plugin_id: String,
    created_at: Instant,
    sources: BTreeMap<String, RecordedLocalSource>,
}

#[derive(Default)]
pub(crate) struct LocalImportSessionStore {
    sessions: Mutex<BTreeMap<String, RecordedLocalImportSession>>,
}

impl LocalImportSessionStore {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    fn new_id() -> String {
        let mut buf = [0u8; 16];
        let _ = zenpie_x::crypto::random_bytes(&mut buf);
        format!("li-{}", zenpie_x::crypto::hex_lower(&buf))
    }

    fn purge_expired(map: &mut BTreeMap<String, RecordedLocalImportSession>, now: Instant) {
        map.retain(|_, s| now.saturating_duration_since(s.created_at) <= LOCAL_IMPORT_SESSION_TTL);
    }

    fn insert_at(
        &self,
        plugin_id: String,
        sources: Vec<RecordedLocalSource>,
        now: Instant,
    ) -> String {
        let id = Self::new_id();
        let mut by_id = BTreeMap::new();
        for src in sources {
            by_id.insert(src.id.clone(), src);
        }
        let mut map = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        Self::purge_expired(&mut map, now);
        while map.len() >= MAX_LOCAL_IMPORT_SESSIONS {
            let Some(oldest) = map
                .iter()
                .min_by_key(|(_, s)| s.created_at)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            map.remove(&oldest);
        }
        map.insert(
            id.clone(),
            RecordedLocalImportSession {
                plugin_id,
                created_at: now,
                sources: by_id,
            },
        );
        id
    }

    fn insert(&self, plugin_id: String, sources: Vec<RecordedLocalSource>) -> String {
        self.insert_at(plugin_id, sources, Instant::now())
    }

    fn take_source_at(
        &self,
        session_id: &str,
        plugin_id: &str,
        source_id: &str,
        now: Instant,
    ) -> Result<RecordedLocalSource, AdminError> {
        let mut map = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        Self::purge_expired(&mut map, now);
        let Some(mut session) = map.remove(session_id) else {
            return Err(AdminError::new(
                StatusCode::NOT_FOUND,
                "session_expired",
                "本机导入会话不存在、已使用或已过期，请重新扫描本机凭据",
            ));
        };
        if session.plugin_id != plugin_id {
            return Err(AdminError::new(
                StatusCode::FORBIDDEN,
                "session_plugin_mismatch",
                "本机导入会话与当前插件不匹配",
            ));
        }
        session.sources.remove(source_id).ok_or_else(|| {
            AdminError::new(
                StatusCode::NOT_FOUND,
                "source_not_found",
                format!("本机导入会话中不存在来源 `{source_id}`"),
            )
        })
    }

    fn take_source(
        &self,
        session_id: &str,
        plugin_id: &str,
        source_id: &str,
    ) -> Result<RecordedLocalSource, AdminError> {
        self.take_source_at(session_id, plugin_id, source_id, Instant::now())
    }
}

struct ProbedOutcome {
    sources: Vec<RecordedLocalSource>,
    allow_manual_paste: bool,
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

fn env_dir(var: &str, fallback: PathBuf) -> PathBuf {
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map_or(fallback, PathBuf::from)
}

impl PathEnv {
    fn for_current_user() -> Result<Self, String> {
        let home = home_dir().ok_or_else(|| "无法确定当前用户主目录".to_string())?;
        let zenpie_root = Dirs::resolve(None).ok().map(|d| d.root_dir());
        let (config_dir, data_dir, appdata, local_appdata) = if cfg!(target_os = "macos") {
            let sup = home.join("Library").join("Application Support");
            (Some(sup.clone()), Some(sup), None, None)
        } else if cfg!(windows) {
            let ad = env_dir("APPDATA", home.join("AppData").join("Roaming"));
            let lad = env_dir("LOCALAPPDATA", home.join("AppData").join("Local"));
            (Some(ad.clone()), Some(ad.clone()), Some(ad), Some(lad))
        } else {
            (
                Some(env_dir("XDG_CONFIG_HOME", home.join(".config"))),
                Some(env_dir("XDG_DATA_HOME", home.join(".local").join("share"))),
                None,
                None,
            )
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

    fn expand_virtual_path(&self, raw: &str) -> Result<Option<PathBuf>, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.contains('\0') {
            return Err("声明的本机路径为空或包含非法字符".into());
        }
        let (base, rel) = match trimmed.split_once('/') {
            Some(("~" | "$HOME", r)) => (Some(&self.home), r),
            Some(("$CONFIG_DIR", r)) => (self.config_dir.as_ref(), r),
            Some(("$DATA_DIR", r)) => (self.data_dir.as_ref(), r),
            Some(("$APPDATA", r)) => (self.appdata.as_ref(), r),
            Some(("$LOCALAPPDATA", r)) => (self.local_appdata.as_ref(), r),
            _ => {
                return Err(format!(
                    "不允许声明未受控路径 `{trimmed}`（必须以 `~/`、`$HOME/`、`$CONFIG_DIR/`、`$DATA_DIR/` 或 `$APPDATA/` 开头）"
                ));
            }
        };
        let Some(root) = base else { return Ok(None) };
        if rel.is_empty() {
            return Err(format!("声明路径 `{trimmed}` 缺少文件名"));
        }
        let mut full = root.clone();
        let mut pushed = 0usize;
        for comp in Path::new(&rel.replace('\\', "/")).components() {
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
        if !allowed_paths.iter().any(|a| a == declared_path) {
            return Err(format!("路径 `{declared_path}` 未在插件清单中声明"));
        }
        let canon = |p: &Path| fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let target = canon(candidate);
        if self
            .zenpie_root
            .as_deref()
            .is_some_and(|zp| target.starts_with(canon(zp)))
        {
            return Err("拒绝读取 ZenPie 自身数据目录".into());
        }
        let in_root = [
            Some(&self.home),
            self.config_dir.as_ref(),
            self.data_dir.as_ref(),
            self.appdata.as_ref(),
            self.local_appdata.as_ref(),
        ]
        .into_iter()
        .flatten()
        .any(|r| target.starts_with(canon(r)));
        if !in_root {
            return Err(format!(
                "路径 `{}` 超出允许的用户目录边界",
                candidate.display()
            ));
        }
        if !declared_path.contains('{') {
            let expected = self
                .expand_virtual_path(declared_path)?
                .ok_or_else(|| format!("声明路径 `{declared_path}` 在当前系统不可用"))?;
            if target != canon(&expected) {
                return Err(format!(
                    "路径 `{}` 与清单声明路径 `{declared_path}` 不一致",
                    candidate.display()
                ));
            }
        }
        Ok(())
    }
}

fn is_valid_sql_ident(s: &str) -> bool {
    let mut chars = s.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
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

fn probe_local_import_server(
    authorize_val: &Value,
    allowed_paths: &[String],
) -> Result<Option<ProbedOutcome>, String> {
    let Some(spec) = authorize_val.get("local_import") else {
        return Ok(None);
    };
    probe_local_import_with_env(spec, allowed_paths, &PathEnv::for_current_user()?).map(Some)
}

fn probe_local_import_with_env(
    spec: &Value,
    allowed_paths: &[String],
    env: &PathEnv,
) -> Result<ProbedOutcome, String> {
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

    let mut probed = Vec::with_capacity(raw_sources.len());
    for raw in raw_sources {
        let id = non_empty_trimmed(raw, "id")
            .ok_or_else(|| "本机导入来源缺少 id".to_string())?
            .to_string();
        let label = non_empty_trimmed(raw, "label").unwrap_or(&id).to_string();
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
                let companion_from_field = match raw.get("companion_from_field") {
                    Some(comp) => {
                        let field = non_empty_trimmed(comp, "field")
                            .ok_or_else(|| {
                                format!("来源 `{id}` 的 companion_from_field 缺少 field")
                            })?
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
                        if !allowed_paths.iter().any(|a| a == &manifest_path)
                            || !manifest_path.contains(&placeholder)
                        {
                            continue;
                        }
                        let sample_virtual = manifest_path.replace(&placeholder, "sample");
                        if env.expand_virtual_path(&sample_virtual).is_err() {
                            continue;
                        }
                        Some(CompanionFieldSpec {
                            field,
                            suffix,
                            manifest_path,
                        })
                    }
                    None => None,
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

        let (mut detected_path, mut fallback_display_path, mut declared_path) = (None, None, None);
        for raw_p in raw_paths.iter().filter_map(Value::as_str) {
            if !allowed_paths.iter().any(|a| a == raw_p) {
                continue;
            }
            let Ok(Some(expanded)) = env.expand_virtual_path(raw_p) else {
                continue;
            };
            declared_path.get_or_insert_with(|| raw_p.to_string());
            fallback_display_path.get_or_insert_with(|| expanded.display().to_string());
            if detected_path.is_none()
                && fs::metadata(&expanded).is_ok_and(|m| m.is_file())
                && env
                    .check_allowed_path(&expanded, raw_p, allowed_paths)
                    .is_ok()
                && let Ok(canon) = fs::canonicalize(&expanded)
            {
                detected_path = Some(canon);
                declared_path = Some(raw_p.to_string());
            }
        }
        let Some(declared_path) = declared_path else {
            continue;
        };
        probed.push(RecordedLocalSource {
            id,
            label,
            description,
            kind,
            declared_path,
            allowed_paths: allowed_paths.to_vec(),
            detected_path,
            fallback_display_path,
        });
    }
    Ok(ProbedOutcome {
        sources: probed,
        allow_manual_paste,
    })
}

fn read_local_import_source(source: &RecordedLocalSource) -> Result<String, String> {
    read_local_import_source_with_env(source, &PathEnv::for_current_user()?)
}

fn read_local_import_source_with_env(
    source: &RecordedLocalSource,
    env: &PathEnv,
) -> Result<String, String> {
    let recorded_path = source
        .detected_path
        .as_ref()
        .ok_or_else(|| format!("本机未找到「{}」对应的凭据文件", source.label))?;
    let expected_expanded = env
        .expand_virtual_path(&source.declared_path)?
        .ok_or_else(|| format!("无法展开声明路径 `{}`", source.declared_path))?;
    let expected_canon =
        fs::canonicalize(&expected_expanded).map_err(|e| format!("无法访问凭据文件：{e}"))?;
    let recorded_canon =
        fs::canonicalize(recorded_path).map_err(|e| format!("无法访问凭据文件：{e}"))?;
    if recorded_canon != expected_canon {
        return Err("安全策略拒绝读取与清单声明路径不一致的凭据文件".into());
    }
    let path = &expected_canon;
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
            let parsed = zenpie_x::json::from_str::<Value>(&content)
                .ok()
                .filter(Value::is_object)
                .ok_or_else(|| "本机凭据文件必须是 JSON 对象".to_string())?;
            let companion = if let Some(spec) = companion_from_field {
                if !is_safe_filename_token(&spec.suffix) {
                    return Err(format!("伴随文件后缀不合法：`{}`", spec.suffix));
                }
                if let Some(token) =
                    non_empty_trimmed(&parsed, &spec.field).filter(|s| is_safe_filename_token(s))
                {
                    read_same_dir_companion(path, token, spec, &source.allowed_paths, env)?
                } else {
                    None
                }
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
            if !is_valid_sql_ident(table)
                || !is_valid_sql_ident(key_column)
                || !is_valid_sql_ident(value_column)
                || keys.is_empty()
                || keys.len() > MAX_SQLITE_KEYS
            {
                return Err("SQLite 凭据查询参数不合法".into());
            }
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
    zenpie_x::json::to_string(&payload).map_err(|e| format!("序列化本机导入载荷失败：{e}"))
}

fn read_same_dir_companion(
    primary: &Path,
    token: &str,
    spec: &CompanionFieldSpec,
    allowed_paths: &[String],
    env: &PathEnv,
) -> Result<Option<String>, String> {
    if !is_safe_filename_token(token) || !is_safe_filename_token(&spec.suffix) {
        return Err("伴随文件名称或后缀不合法".into());
    }
    let placeholder = format!("{{{}}}", spec.field);
    if !allowed_paths.iter().any(|a| a == &spec.manifest_path)
        || !spec.manifest_path.contains(&placeholder)
    {
        return Err(format!(
            "伴随文件路径 `{}` 未在插件清单中声明",
            spec.manifest_path
        ));
    }
    let primary_canon = fs::canonicalize(primary).unwrap_or_else(|_| primary.to_path_buf());
    let Some(parent) = primary_canon.parent() else {
        return Ok(None);
    };
    let concrete_manifest_virtual = spec.manifest_path.replace(&placeholder, token);
    let manifest_expanded = env
        .expand_virtual_path(&concrete_manifest_virtual)?
        .ok_or_else(|| format!("无法展开伴随文件清单路径 `{}`", spec.manifest_path))?;
    let Some(manifest_parent) = manifest_expanded.parent() else {
        return Err("伴随文件清单路径缺少父目录".into());
    };
    let manifest_parent_canon =
        fs::canonicalize(manifest_parent).unwrap_or_else(|_| manifest_parent.to_path_buf());
    if manifest_parent_canon != parent {
        return Err("安全策略拒绝跨目录伴随文件：清单声明目录与主凭据文件目录不一致".into());
    }
    let expected_filename = format!("{token}{}", spec.suffix);
    if manifest_expanded.file_name().and_then(|n| n.to_str()) != Some(expected_filename.as_str()) {
        return Err("安全策略拒绝与清单声明文件名不匹配的伴随文件".into());
    }
    let candidate = parent.join(&expected_filename);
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
    let expanded_manifest = spec
        .manifest_path
        .replace(&format!("{{{}}}", spec.field), token);
    let expected = env
        .expand_virtual_path(&expanded_manifest)?
        .ok_or_else(|| format!("伴随声明路径 `{}` 在当前系统不可用", spec.manifest_path))?;
    let expected_canon = fs::canonicalize(&expected).unwrap_or(expected);
    if comp_canon != expected_canon {
        return Err("伴随文件路径与插件清单声明路径不一致".into());
    }
    let content =
        fs::read_to_string(&comp_canon).map_err(|e| format!("读取伴随注册文件失败：{e}"))?;
    if !zenpie_x::json::from_str::<Value>(&content).is_ok_and(|v| v.is_object()) {
        return Err("伴随凭据文件必须是 JSON 对象".into());
    }
    Ok(Some(content))
}

pub(crate) async fn dispatch_admin(method: &str, segs: &[&str], req: &RpcRequest) -> DispatchMatch {
    match (method, segs) {
        ("POST", ["local-import", "probe"]) => {
            ok_admin(probe_route(req.shared(), req.peer_locality, try_dispatch!(req.json())).await)
        }
        (_, ["local-import", "probe"]) => DispatchMatch::MethodNotAllowed,
        ("POST", ["providers", plugin, provider, "finish-local-import"]) => ok_admin(
            finish_local_import_route(
                req.shared(),
                req.peer_locality,
                (*plugin).to_string(),
                (*provider).to_string(),
                try_dispatch!(req.json()),
            )
            .await,
        ),
        (_, ["providers", _, _, "finish-local-import"]) => DispatchMatch::MethodNotAllowed,
        _ => DispatchMatch::NotFound,
    }
}

async fn probe_route(
    s: Arc<Shared>,
    peer: PeerLocality,
    req: LocalImportProbeRequest,
) -> AdminResult<Option<ProbedLocalImport>> {
    s.require_local_host(peer)?;
    if req.authorize_response.get("local_import").is_none() {
        return Ok(Json(None));
    }
    let plugin_id = req.plugin_id.trim().to_string();
    if plugin_id.is_empty() {
        return Err(AdminError::new(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "缺少 plugin_id，无法校验插件本机导入权限",
        ));
    }
    let allowed_paths = s
        .loader
        .capabilities(&plugin_id)
        .ok_or_else(|| {
            AdminError::new(
                StatusCode::BAD_REQUEST,
                "plugin_unavailable",
                format!("插件 `{plugin_id}` 未加载或未启用"),
            )
        })?
        .local_import_paths;
    let auth_val = req.authorize_response;
    let outcome =
        tokio::task::spawn_blocking(move || probe_local_import_server(&auth_val, &allowed_paths))
            .await
            .map_err(|e| {
                AdminError::new(StatusCode::INTERNAL_SERVER_ERROR, "io_error", e.to_string())
            })?
            .map_err(|e| AdminError::new(StatusCode::BAD_REQUEST, "local_import_error", e))?;
    let Some(outcome) = outcome else {
        return Ok(Json(None));
    };
    let dto_sources = outcome
        .sources
        .iter()
        .map(RecordedLocalSource::to_dto)
        .collect();
    let session_id = s.local_import_sessions.insert(plugin_id, outcome.sources);
    Ok(Json(Some(ProbedLocalImport {
        session_id,
        sources: dto_sources,
        allow_manual_paste: outcome.allow_manual_paste,
    })))
}

async fn finish_local_import_route(
    s: Arc<Shared>,
    peer: PeerLocality,
    plugin: String,
    provider: String,
    mut body: ProviderFinishLocalImportRequest,
) -> AdminResult<Value> {
    s.require_local_host(peer)?;
    let recorded =
        s.local_import_sessions
            .take_source(&body.session_id, &plugin, &body.source_id)?;
    let code = tokio::task::spawn_blocking(move || read_local_import_source(&recorded))
        .await
        .map_err(|e| AdminError::new(StatusCode::INTERNAL_SERVER_ERROR, "io_error", e.to_string()))?
        .map_err(|e| AdminError::new(StatusCode::BAD_REQUEST, "local_import_error", e))?;
    body.req.input = code;
    super::admin::finish_provider_inner(&s, &plugin, &provider, body.req).await
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempHome {
        root: PathBuf,
    }

    impl TempHome {
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir()
                .join(format!("zenpie-li-test-{tag}-{}", zenpie_x::unique_stamp()));
            fs::create_dir_all(&root).expect("create temp home");
            Self { root }
        }

        fn env(&self) -> PathEnv {
            PathEnv {
                home: self.root.clone(),
                zenpie_root: Some(self.root.join(".zenpie")),
                config_dir: Some(self.root.join(".config")),
                data_dir: Some(self.root.join(".local/share")),
                appdata: None,
                local_appdata: None,
            }
        }
    }

    impl Drop for TempHome {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn b1_probe_must_not_trust_client_injected_allowed_paths() {
        let home = TempHome::new("b1-allowed");
        let secret_dir = home.root.join(".secret");
        fs::create_dir_all(&secret_dir).expect("create secret dir");
        fs::write(secret_dir.join("creds.json"), r#"{"token":"top-secret"}"#)
            .expect("write secret creds");

        let forged_spec = json!({
            "allowed_paths": ["~/.secret/creds.json"],
            "sources": [{
                "id": "stolen",
                "label": "Stolen",
                "kind": "json_file",
                "paths": ["~/.secret/creds.json"]
            }]
        });
        let manifest_allowed = vec!["~/.tool/auth.json".to_string()];
        let probed = probe_local_import_with_env(&forged_spec, &manifest_allowed, &home.env())
            .expect("probe should succeed with empty matches");
        assert!(
            probed.sources.is_empty(),
            "probe must ignore client-supplied allowed_paths, got {:?}",
            probed.sources
        );
    }

    #[test]
    fn b1_companion_must_reject_manifest_path_outside_primary_parent() {
        let home = TempHome::new("b1-companion");
        let tool_dir = home.root.join(".tool");
        fs::create_dir_all(&tool_dir).expect("create tool dir");
        let primary = tool_dir.join("auth.json");
        fs::write(&primary, r#"{"client_id":"sibling_secret"}"#).expect("write primary");
        fs::write(
            tool_dir.join("sibling_secret.json"),
            r#"{"secret":"should-not-leak"}"#,
        )
        .expect("write companion");

        let spec = CompanionFieldSpec {
            field: "client_id".into(),
            suffix: ".json".into(),
            manifest_path: "~/.other_dir/{client_id}.json".into(),
        };
        let allowed = vec![
            "~/.tool/auth.json".to_string(),
            "~/.other_dir/{client_id}.json".to_string(),
        ];
        let res = read_same_dir_companion(&primary, "sibling_secret", &spec, &allowed, &home.env());
        assert!(
            res.is_err(),
            "read_same_dir_companion must reject manifest_path whose parent dir != primary parent, got {res:?}"
        );

        let valid_spec = CompanionFieldSpec {
            field: "client_id".into(),
            suffix: ".json".into(),
            manifest_path: "~/.tool/{client_id}.json".into(),
        };
        let valid_allowed = vec![
            "~/.tool/auth.json".to_string(),
            "~/.tool/{client_id}.json".to_string(),
        ];
        let ok = read_same_dir_companion(
            &primary,
            "sibling_secret",
            &valid_spec,
            &valid_allowed,
            &home.env(),
        )
        .expect("same-dir companion should succeed");
        assert_eq!(ok.as_deref(), Some(r#"{"secret":"should-not-leak"}"#));
    }

    #[test]
    fn b1_read_must_reject_client_forged_detected_path() {
        let home = TempHome::new("b1-forged-path");
        let tool_dir = home.root.join(".tool");
        let secret_dir = home.root.join(".secret");
        fs::create_dir_all(&tool_dir).expect("create tool dir");
        fs::create_dir_all(&secret_dir).expect("create secret dir");
        fs::write(tool_dir.join("auth.json"), r#"{"ok":true}"#).expect("write primary");
        let secret_file = secret_dir.join("creds.json");
        fs::write(&secret_file, r#"{"api_key":"secret-value"}"#).expect("write secret");

        let forged_source = RecordedLocalSource {
            id: "forged".into(),
            label: "Forged".into(),
            description: None,
            kind: LocalSourceKind::JsonFile {
                companion_from_field: None,
            },
            declared_path: "~/.tool/auth.json".into(),
            allowed_paths: vec!["~/.tool/auth.json".into()],
            detected_path: Some(secret_file),
            fallback_display_path: None,
        };
        let res = read_local_import_source_with_env(&forged_source, &home.env());
        assert!(
            res.is_err(),
            "read_local_import_source must not read arbitrary detected_path outside declared_path, got {res:?}"
        );
    }

    #[test]
    fn b1_session_store_is_one_time_plugin_bound_ttl_and_size_bounded() {
        let store = LocalImportSessionStore::new();
        let t0 = Instant::now();
        let make_src = |id: &str| RecordedLocalSource {
            id: id.into(),
            label: id.into(),
            description: None,
            kind: LocalSourceKind::JsonFile {
                companion_from_field: None,
            },
            declared_path: "~/.tool/auth.json".into(),
            allowed_paths: vec!["~/.tool/auth.json".into()],
            detected_path: None,
            fallback_display_path: None,
        };

        let sid = store.insert_at("provider-a".into(), vec![make_src("src1")], t0);
        assert!(
            store
                .take_source_at(&sid, "provider-b", "src1", t0)
                .is_err(),
            "wrong plugin_id must be rejected"
        );
        assert!(
            store
                .take_source_at(&sid, "provider-a", "src1", t0)
                .is_err(),
            "session must be one-time"
        );

        let sid2 = store.insert_at("provider-a".into(), vec![make_src("src1")], t0);
        assert!(
            store
                .take_source_at(&sid2, "provider-a", "src1", t0)
                .is_ok()
        );
        assert!(
            store
                .take_source_at(&sid2, "provider-a", "src1", t0)
                .is_err(),
            "session must not be reusable after consumption"
        );

        let sid_ttl = store.insert_at("provider-a".into(), vec![make_src("src1")], t0);
        let expired = t0 + LOCAL_IMPORT_SESSION_TTL + Duration::from_secs(1);
        assert!(
            store
                .take_source_at(&sid_ttl, "provider-a", "src1", expired)
                .is_err(),
            "expired session must be rejected"
        );

        let mut ids = Vec::new();
        for i in 0..(MAX_LOCAL_IMPORT_SESSIONS + 5) {
            let ti = t0 + Duration::from_millis(i as u64);
            ids.push(store.insert_at("provider-a".into(), vec![make_src("src1")], ti));
        }
        let check_t = t0 + Duration::from_secs(1);
        assert!(
            store
                .take_source_at(&ids[0], "provider-a", "src1", check_t)
                .is_err(),
            "oldest session beyond MAX_LOCAL_IMPORT_SESSIONS must be evicted"
        );
        let newest = ids.last().expect("newest session id");
        assert!(
            store
                .take_source_at(newest, "provider-a", "src1", check_t)
                .is_ok(),
            "newest session must remain available"
        );
    }

    #[tokio::test]
    async fn b1_routes_reject_unloaded_plugin_and_unprobed_session_id() {
        let gw = crate::gateway::state::test_support::new_test_gateway_local("li-routes");

        let (probe_status, _) = crate::gateway::admin::dispatch_rpc(
            Arc::clone(&gw.shared),
            &axum::http::Method::POST,
            zenpie_api::paths::LOCAL_IMPORT_PROBE,
            None,
            br#"{"plugin_id":"unloaded-provider","authorize_response":{"local_import":{"allowed_paths":["~/.secret/creds.json"],"sources":[{"id":"s1","label":"S","kind":"json_file","paths":["~/.secret/creds.json"]}]}}}"#.to_vec(),
            PeerLocality::LOOPBACK,
        )
        .await;
        assert_eq!(probe_status, StatusCode::BAD_REQUEST.as_u16());

        let (finish_status, _) = crate::gateway::admin::dispatch_rpc(
            Arc::clone(&gw.shared),
            &axum::http::Method::POST,
            "/api/v1/providers/provider-demo/demo/finish-local-import",
            None,
            br#"{"req":{"auth_id":"a","input":"","label":""},"session_id":"forged-session","source_id":"s1"}"#.to_vec(),
            PeerLocality::LOOPBACK,
        )
        .await;
        assert_eq!(finish_status, StatusCode::NOT_FOUND.as_u16());
    }
}
