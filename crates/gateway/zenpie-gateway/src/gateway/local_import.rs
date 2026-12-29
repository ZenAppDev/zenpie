use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::routing::post;
use zenpie_api::{
    CompanionFieldSpec, LocalImportProbeRequest, LocalSourceKind, ProbedLocalImport,
    ProbedLocalSource, ProviderFinishLocalImportRequest, paths,
};
use zenpie_x::dirs::{Dirs, home_dir};
use zenpie_x::json::{Value, json};

use super::Shared;
use super::admin::{AdminError, AdminResult};
use crate::gateway::Json;

mod sqlite_read;
use self::sqlite_read::{SqliteKvQuery, read_sqlite_kv};

const MAX_JSON_FILE_BYTES: u64 = 256 * 1024;
const MAX_SQLITE_DB_BYTES: u64 = 64 * 1024 * 1024;
const MAX_SQLITE_VALUE_BYTES: usize = 256 * 1024;
const MAX_SOURCES: usize = 8;
const MAX_PATHS_PER_SOURCE: usize = 8;
const MAX_SQLITE_KEYS: usize = 16;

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

pub fn probe_local_import(authorize_val: &Value) -> Result<Option<ProbedLocalImport>, String> {
    let Some(spec) = authorize_val.get("local_import") else {
        return Ok(None);
    };
    probe_local_import_with_env(spec, &PathEnv::for_current_user()?).map(Some)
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
                        if !allowed_paths.contains(&manifest_path)
                            || !manifest_path.contains(&format!("{{{field}}}"))
                        {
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

pub fn read_local_import_source(
    source: &ProbedLocalSource,
    allowed_paths: &[String],
) -> Result<String, String> {
    read_local_import_source_with_env(source, allowed_paths, &PathEnv::for_current_user()?)
}

fn read_local_import_source_with_env(
    source: &ProbedLocalSource,
    allowed_paths: &[String],
    env: &PathEnv,
) -> Result<String, String> {
    let path = source
        .detected_path
        .as_ref()
        .ok_or_else(|| format!("本机未找到「{}」对应的凭据文件", source.label))?;
    env.check_allowed_path(path, &source.declared_path, allowed_paths)?;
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
            let companion = if let Some(spec) = companion_from_field
                && let Some(token) =
                    non_empty_trimmed(&parsed, &spec.field).filter(|s| is_safe_filename_token(s))
            {
                read_same_dir_companion(path, token, spec, allowed_paths, env)?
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
    zenpie_x::json::to_string(&payload).map_err(|e| format!("序列化本机导入载荷失败：{e}"))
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

pub(crate) fn admin_routes() -> Router<Arc<Shared>> {
    Router::new()
        .route(paths::LOCAL_IMPORT_PROBE, post(probe_route))
        .route(
            "/api/v1/providers/{plugin}/{provider}/finish-local-import",
            post(finish_local_import_route),
        )
}

async fn probe_route(
    State(s): State<Arc<Shared>>,
    Json(req): Json<LocalImportProbeRequest>,
) -> AdminResult<Option<ProbedLocalImport>> {
    s.require_local_host()?;
    let res = tokio::task::spawn_blocking(move || probe_local_import(&req.authorize_response))
        .await
        .map_err(|e| {
            AdminError::new(StatusCode::INTERNAL_SERVER_ERROR, "io_error", e.to_string())
        })?;
    res.map(Json)
        .map_err(|e| AdminError::new(StatusCode::BAD_REQUEST, "local_import_error", e))
}

async fn finish_local_import_route(
    State(s): State<Arc<Shared>>,
    AxumPath((plugin, provider)): AxumPath<(String, String)>,
    Json(mut body): Json<ProviderFinishLocalImportRequest>,
) -> AdminResult<Value> {
    s.require_local_host()?;
    let allowed_paths = s
        .loader
        .capabilities(&plugin)
        .map(|caps| caps.local_import_paths)
        .unwrap_or_default();
    let code =
        tokio::task::spawn_blocking(move || read_local_import_source(&body.source, &allowed_paths))
            .await
            .map_err(|e| {
                AdminError::new(StatusCode::INTERNAL_SERVER_ERROR, "io_error", e.to_string())
            })?
            .map_err(|e| AdminError::new(StatusCode::BAD_REQUEST, "local_import_error", e))?;
    body.req.input = code;
    super::admin::finish_provider_inner(&s, &plugin, &provider, body.req).await
}
