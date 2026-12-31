use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

use zenpie_api::{
    SkillSafeUpdateFailedItem, SkillSafeUpdateItem, SkillSafeUpdateReviewItem,
    SkillsSafeUpdateResponse,
};
use zenpie_decl::{Assignment, LoadMode, Targets};
use zenpie_x::crypto::sha256_hex;
use zenpie_x::json::Value;

use crate::HostError;
use crate::host::LocalHost;
use crate::skills_discovery::frontmatter::parse_frontmatter_lenient;
use crate::skills_discovery::{
    Finding, MAX_BYTES, MAX_FILES, RepositorySkills, Review, audit, directory_digest,
    normalize_github_repo_slug,
};
use crate::skills_external::{detect_github_repository, normalize_skill_slug};
use crate::skills_library::{
    LOCAL_SKILLS_SUBDIR, normalize_inner_rel_path, normalize_skill_rel_path,
};
use crate::sync::SKILL_MANIFEST;

const MAX_REPOS_PER_LOCAL_SKILL: usize = 5;
const MAX_REVIEWS_PER_LOCAL_SKILL: usize = 5;

struct LocalSkillSnapshot {
    content_sha256: String,
    skill_md_sha256: String,
    skill_md_text: String,
    name: String,
    description: String,
    finding_keys: HashSet<(String, &'static str)>,
}

struct LocalSkillEntry {
    id: String,
    rel_path: String,
    git_repository: Option<String>,
    assignment: Assignment,
}

fn finding_key(f: &Finding) -> (String, &'static str) {
    (f.path.to_ascii_lowercase(), f.reason)
}

fn findings_subset(incoming: &[Finding], existing: &HashSet<(String, &'static str)>) -> bool {
    incoming.iter().all(|f| existing.contains(&finding_key(f)))
}

fn collect_dir_files(
    dir: &Path,
    prefix: &str,
    files: &mut HashMap<String, Vec<u8>>,
    findings: &mut Vec<Finding>,
    total_bytes: &mut usize,
) -> Result<(), HostError> {
    let rd = fs::read_dir(dir).map_err(|e| HostError::Skill(e.to_string()))?;
    for entry in rd.flatten() {
        let raw_name = entry.file_name().to_string_lossy().into_owned();
        if raw_name == ".git"
            || raw_name.eq_ignore_ascii_case(SKILL_MANIFEST)
            || zenpie_x::skill_folder::is_ignored_skill_runtime_entry(&raw_name)
        {
            continue;
        }
        let rel = if prefix.is_empty() {
            raw_name
        } else {
            format!("{prefix}/{raw_name}")
        };
        let Ok(norm_rel) = normalize_inner_rel_path(&rel) else {
            continue;
        };
        let path = entry.path();
        let Ok(lmeta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if lmeta.file_type().is_symlink() {
            continue;
        }
        if lmeta.is_dir() {
            collect_dir_files(&path, &norm_rel, files, findings, total_bytes)?;
            continue;
        }
        if !lmeta.is_file() || files.len() >= MAX_FILES {
            continue;
        }
        let remaining = MAX_BYTES.saturating_sub(*total_bytes);
        let mut buf = Vec::new();
        let Ok(file) = File::open(&path) else {
            continue;
        };
        if file
            .take(remaining as u64 + 1)
            .read_to_end(&mut buf)
            .is_err()
            || buf.len() > remaining
        {
            continue;
        }
        *total_bytes = total_bytes.saturating_add(buf.len());
        let exec = is_executable(&lmeta);
        if let Ok(text) = std::str::from_utf8(&buf) {
            audit(&norm_rel, text, exec, findings);
        } else {
            if exec {
                findings.push(Finding {
                    path: norm_rel.clone(),
                    line: None,
                    reason: "脚本或可执行文件",
                });
            }
            findings.push(Finding {
                path: norm_rel.clone(),
                line: None,
                reason: "二进制附属文件（跳过文本审计）",
            });
        }
        files.insert(norm_rel, buf);
    }
    Ok(())
}

fn is_executable(meta: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        false
    }
}

fn inspect_skill_dir(dir: &Path, fallback_id: &str) -> Option<LocalSkillSnapshot> {
    if !dir.is_dir() {
        return None;
    }
    let mut files = HashMap::new();
    let mut findings = Vec::new();
    let mut total_bytes = 0usize;
    collect_dir_files(dir, "", &mut files, &mut findings, &mut total_bytes).ok()?;
    let skill_md_bytes = files.get("SKILL.md")?;
    let skill_md_text = std::str::from_utf8(skill_md_bytes).ok()?.to_string();
    let skill_md_sha256 = sha256_hex(skill_md_bytes);
    let hashes: BTreeMap<String, String> = files
        .iter()
        .map(|(p, b)| (p.clone(), sha256_hex(b)))
        .collect();
    let content_sha256 = directory_digest(&hashes);
    let (name, description) = match parse_frontmatter_lenient(&skill_md_text) {
        Ok(Some(fm)) => (
            fm.name.unwrap_or_else(|| fallback_id.to_string()),
            fm.description.unwrap_or_default(),
        ),
        _ => (fallback_id.to_string(), String::new()),
    };
    let finding_keys = findings.iter().map(finding_key).collect();
    Some(LocalSkillSnapshot {
        content_sha256,
        skill_md_sha256,
        skill_md_text,
        name,
        description,
        finding_keys,
    })
}

fn normalize_ws(s: &str) -> String {
    s.split_whitespace()
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
}

fn tokenize_text(text: &str) -> HashSet<String> {
    text.split(|c: char| !c.is_alphanumeric() && c != '-' && c != '_')
        .map(str::to_ascii_lowercase)
        .filter(|tok| tok.chars().count() >= 3)
        .take(512)
        .collect()
}

fn jaccard(a: &HashSet<String>, b: &HashSet<String>) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let inter = a.intersection(b).count();
    let union = a.len() + b.len() - inter;
    if union == 0 {
        0.0
    } else {
        inter as f64 / union as f64
    }
}

fn candidate_matches_id(repo_slug: &str, subpath: &str, id: &str) -> bool {
    let target = id.to_ascii_lowercase();
    let last_seg = if subpath.is_empty() || subpath == "." {
        repo_slug.rsplit('/').next().unwrap_or(repo_slug)
    } else {
        subpath.rsplit('/').next().unwrap_or(subpath)
    };
    last_seg.eq_ignore_ascii_case(&target)
        || normalize_skill_slug(last_seg)
            .ok()
            .is_some_and(|s| s.eq_ignore_ascii_case(&target))
}

fn select_locked_candidate(repo: &RepositorySkills, subpath: &str, id: &str) -> Option<String> {
    if repo.candidates().iter().any(|c| c == subpath) {
        return Some(subpath.to_string());
    }
    let slug = repo.repository_slug();
    let matched: Vec<&String> = repo
        .candidates()
        .iter()
        .filter(|c| candidate_matches_id(&slug, c, id))
        .collect();
    if matched.len() == 1 {
        Some(matched[0].clone())
    } else {
        None
    }
}

async fn discover_cached<'a>(
    host: &LocalHost,
    repo_cache: &'a mut HashMap<String, Result<RepositorySkills, String>>,
    repo_slug: &str,
) -> Result<&'a RepositorySkills, String> {
    let key = repo_slug.to_ascii_lowercase();
    if !repo_cache.contains_key(&key) {
        let fetched = host
            .discover_skills(repo_slug, None)
            .await
            .map_err(|e| e.to_string());
        repo_cache.insert(key.clone(), fetched);
    }
    match repo_cache.get(&key) {
        Some(Ok(r)) => Ok(r),
        Some(Err(e)) => Err(e.clone()),
        None => Err("未找到仓库缓存".into()),
    }
}

fn read_local_skill_entries(
    settings: &Value,
    locked_ids_lower: &HashSet<String>,
) -> Vec<LocalSkillEntry> {
    let mut assignments_by_id: HashMap<String, Assignment> = HashMap::new();
    if let Some(arr) = settings.get("assignments").and_then(Value::as_array) {
        for raw in arr {
            if let Ok(a) = zenpie_x::json::from_value::<Assignment>(raw.clone())
                && !a.id.trim().is_empty()
            {
                assignments_by_id.insert(a.id.to_ascii_lowercase(), a);
            }
        }
    }
    let mut out = Vec::new();
    let Some(skills) = settings.get("skills").and_then(Value::as_array) else {
        return out;
    };
    for raw in skills {
        let Some(id) = raw
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let lower = id.to_ascii_lowercase();
        if locked_ids_lower.contains(&lower)
            || raw.get("origin").and_then(Value::as_str) == Some("remote")
        {
            continue;
        }
        let rel_path = raw
            .get("path")
            .and_then(Value::as_str)
            .and_then(|p| normalize_skill_rel_path(p).ok())
            .unwrap_or_else(|| format!("{LOCAL_SKILLS_SUBDIR}/{id}"));
        let git_repository = raw
            .get("source")
            .and_then(|s| s.get("git_repository"))
            .and_then(Value::as_str)
            .and_then(normalize_github_repo_slug);
        let label = raw
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(id)
            .to_string();
        let assignment = assignments_by_id.remove(&lower).unwrap_or(Assignment {
            id: id.to_string(),
            label,
            enabled: true,
            targets: Targets::Global,
            load_mode: LoadMode::Dynamic,
        });
        out.push(LocalSkillEntry {
            id: id.to_string(),
            rel_path,
            git_repository,
            assignment,
        });
    }
    out
}

fn pick_best_git_match(
    local: &LocalSkillSnapshot,
    local_id: &str,
    explicit_repo: Option<&str>,
    candidates: Vec<(String, Review)>,
) -> Option<(String, Review)> {
    if candidates.is_empty() {
        return None;
    }
    if let Some(pos) = candidates.iter().position(|(_, rev)| {
        rev.sha256() == local.content_sha256
            || rev
                .file("SKILL.md")
                .is_some_and(|s| sha256_hex(s.as_bytes()) == local.skill_md_sha256)
    }) {
        return candidates.into_iter().nth(pos);
    }
    if let Some(exp) = explicit_repo
        && let Some(pos) = candidates.iter().position(|(slug, rev)| {
            slug.eq_ignore_ascii_case(exp)
                && (rev.name().eq_ignore_ascii_case(local_id)
                    || rev.name().eq_ignore_ascii_case(&local.name))
        })
    {
        return candidates.into_iter().nth(pos);
    }
    let norm_desc = normalize_ws(&local.description);
    if !norm_desc.is_empty() {
        let desc_matches: Vec<usize> = candidates
            .iter()
            .enumerate()
            .filter(|(_, (_, rev))| normalize_ws(rev.summary()) == norm_desc)
            .map(|(i, _)| i)
            .collect();
        if desc_matches.len() == 1 {
            return candidates.into_iter().nth(desc_matches[0]);
        }
    }
    let local_tokens = tokenize_text(&local.skill_md_text);
    let mut scored: Vec<(usize, f64)> = candidates
        .iter()
        .enumerate()
        .map(|(idx, (_, rev))| {
            let remote_tokens = rev.file("SKILL.md").map(tokenize_text).unwrap_or_default();
            (idx, jaccard(&local_tokens, &remote_tokens))
        })
        .collect();
    zenpie_x::sort::sort_by(&mut scored, |a, b| b.1.total_cmp(&a.1));
    if candidates.len() == 1 {
        let (idx, score) = scored[0];
        let rev = &candidates[idx].1;
        if rev.name().eq_ignore_ascii_case(local_id)
            || rev.name().eq_ignore_ascii_case(&local.name)
            || score >= 0.25
        {
            return candidates.into_iter().nth(idx);
        }
        return None;
    }
    let (best_idx, best_score) = scored[0];
    let second_score = scored.get(1).map_or(0.0, |s| s.1);
    if best_score >= 0.45 && best_score - second_score >= 0.15 {
        return candidates.into_iter().nth(best_idx);
    }
    None
}

pub(crate) async fn update_skills_safe(
    host: &LocalHost,
) -> Result<SkillsSafeUpdateResponse, HostError> {
    let mut out = SkillsSafeUpdateResponse::default();
    let Some(plugin_id) = host.active_skills_plugin() else {
        return Ok(out);
    };
    let skills_root = host.skills_settings_root();
    let locked = host.locked_skills_for_plugin(&plugin_id)?;
    let locked_ids_lower: HashSet<String> =
        locked.iter().map(|s| s.id.to_ascii_lowercase()).collect();

    let mut repo_cache: HashMap<String, Result<RepositorySkills, String>> = HashMap::new();
    let mut known_repos: Vec<String> = Vec::new();
    let mut by_repo: HashMap<String, Vec<_>> = HashMap::new();
    for item in locked {
        let Some(slug) = normalize_github_repo_slug(&item.source.repository) else {
            continue;
        };
        if !known_repos.iter().any(|r| r.eq_ignore_ascii_case(&slug)) {
            known_repos.push(slug.clone());
        }
        by_repo.entry(slug).or_default().push(item);
    }

    let mut by_repo: Vec<(String, Vec<_>)> = by_repo.into_iter().collect();
    zenpie_x::sort::sort_by(&mut by_repo, |(a, _), (b, _)| a.cmp(b));
    for (repo_slug, items) in by_repo {
        let repo = match discover_cached(host, &mut repo_cache, &repo_slug).await {
            Ok(r) => r.clone(),
            Err(err) => {
                for item in items {
                    out.failed.push(SkillSafeUpdateFailedItem {
                        id: item.id,
                        error: err.clone(),
                    });
                }
                continue;
            }
        };
        for item in items {
            if repo.commit() == item.source.commit_sha {
                continue;
            }
            let Some(subpath) = select_locked_candidate(&repo, &item.source.subpath, &item.id)
            else {
                continue;
            };
            let review = match host.review_skill(&repo, &subpath).await {
                Ok(r) => r,
                Err(e) => {
                    out.failed.push(SkillSafeUpdateFailedItem {
                        id: item.id,
                        error: e.to_string(),
                    });
                    continue;
                }
            };
            let installed_dir = item
                .rel_path
                .split('/')
                .fold(skills_root.clone(), |acc, p| acc.join(p));
            let existing_findings = inspect_skill_dir(&installed_dir, &item.id)
                .map(|s| s.finding_keys)
                .unwrap_or_default();
            if !findings_subset(review.findings(), &existing_findings) {
                out.needs_review.push(SkillSafeUpdateReviewItem {
                    id: item.id,
                    repository: review.repository().to_string(),
                    reason: "新版本包含新增脚本或风险提示，需手动审阅".into(),
                });
                continue;
            }
            let prev_commit = item.source.commit_sha.clone();
            match host.update_locked_skill(&plugin_id, &item.id, &review) {
                Ok(true) => {
                    out.updated.push(SkillSafeUpdateItem {
                        id: item.id,
                        repository: review.repository().to_string(),
                        from_commit: Some(prev_commit),
                        to_commit: review.commit().to_string(),
                    });
                }
                Ok(false) => {}
                Err(e) => out.failed.push(SkillSafeUpdateFailedItem {
                    id: item.id,
                    error: e.to_string(),
                }),
            }
        }
    }

    let current_settings = host.settings(&plugin_id, "default");
    let local_entries = read_local_skill_entries(&current_settings, &locked_ids_lower);

    for local in local_entries {
        let local_dir = local
            .rel_path
            .split('/')
            .fold(skills_root.clone(), |acc, p| acc.join(p));
        let Some(local_snap) = inspect_skill_dir(&local_dir, &local.id) else {
            continue;
        };
        let explicit_repo = local
            .git_repository
            .clone()
            .or_else(|| detect_github_repository(&local_dir));

        let mut candidate_repos: Vec<String> = Vec::new();
        fn push_repo(repos: &mut Vec<String>, slug: String) {
            if repos.len() < MAX_REPOS_PER_LOCAL_SKILL
                && !repos.iter().any(|r| r.eq_ignore_ascii_case(&slug))
            {
                repos.push(slug);
            }
        }
        if let Some(ref r) = explicit_repo {
            push_repo(&mut candidate_repos, r.clone());
        }
        for r in &known_repos {
            push_repo(&mut candidate_repos, r.clone());
        }
        if candidate_repos.len() < MAX_REPOS_PER_LOCAL_SKILL
            && let Ok(Some(page)) = host.search_skills(&local.id, false).await
        {
            for hit in page.data {
                let id_matches = hit.skill_id.eq_ignore_ascii_case(&local.id)
                    || normalize_skill_slug(&hit.skill_id)
                        .ok()
                        .is_some_and(|s| s.eq_ignore_ascii_case(&local.id));
                if id_matches && let Some(slug) = normalize_github_repo_slug(&hit.repository) {
                    push_repo(&mut candidate_repos, slug);
                }
            }
        }

        let mut reviewed: Vec<(String, Review)> = Vec::new();
        for repo_slug in candidate_repos {
            if reviewed.len() >= MAX_REVIEWS_PER_LOCAL_SKILL {
                break;
            }
            let Ok(repo) = discover_cached(host, &mut repo_cache, &repo_slug).await else {
                continue;
            };
            let repo = repo.clone();
            let matching_subpaths: Vec<String> = repo
                .candidates()
                .iter()
                .filter(|c| candidate_matches_id(&repo_slug, c, &local.id))
                .cloned()
                .collect();
            for subpath in matching_subpaths {
                if reviewed.len() >= MAX_REVIEWS_PER_LOCAL_SKILL {
                    break;
                }
                if let Ok(rev) = host.review_skill(&repo, &subpath).await {
                    let rev_slug = normalize_skill_slug(rev.name()).ok();
                    let name_matches = rev.name().eq_ignore_ascii_case(&local.id)
                        || rev.name().eq_ignore_ascii_case(&local_snap.name)
                        || rev_slug
                            .as_deref()
                            .is_some_and(|s| s.eq_ignore_ascii_case(&local.id));
                    if name_matches || candidate_matches_id(&repo_slug, &subpath, &local.id) {
                        reviewed.push((repo_slug.clone(), rev));
                    }
                }
            }
        }

        let Some((_matched_slug, review)) =
            pick_best_git_match(&local_snap, &local.id, explicit_repo.as_deref(), reviewed)
        else {
            continue;
        };

        if !findings_subset(review.findings(), &local_snap.finding_keys) {
            out.needs_review.push(SkillSafeUpdateReviewItem {
                id: local.id,
                repository: review.repository().to_string(),
                reason: "远端同名 Git 技能包含新增脚本或风险提示，需手动审阅".into(),
            });
            continue;
        }

        let content_changed = review.sha256() != local_snap.content_sha256;
        match host.promote_local_skill_to_locked(
            &plugin_id,
            &local.id,
            &local.rel_path,
            &review,
            local.assignment,
        ) {
            Ok(()) => {
                let item = SkillSafeUpdateItem {
                    id: local.id,
                    repository: review.repository().to_string(),
                    from_commit: None,
                    to_commit: review.commit().to_string(),
                };
                out.bound.push(item.clone());
                if content_changed {
                    out.updated.push(item);
                }
            }
            Err(e) => out.failed.push(SkillSafeUpdateFailedItem {
                id: local.id,
                error: e.to_string(),
            }),
        }
    }

    Ok(out)
}
