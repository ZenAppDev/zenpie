//! Looking at what the operator wants to add, and adding the chosen ones.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;
use zenpie_abi::json::Value;
use zenpie_api::{
    AdoptConflictPolicy, ImportSkillFilesRequest, RepositorySkillsDto, SkillReviewDto,
};
use zenpie_decl::{LoadMode, Targets};
use zenpie_gui_model::hub::{Request, Response};
use zenpie_gui_model::i18n::{HostKey, host_f, host_t};
use zenpie_gui_model::matrix::canonical_agent_id;
use zenpie_gui_model::matrix::paste::{
    ParsedMcpServerItem, decode_mcp_import_response, decode_skill_import_response,
};
use zenpie_gui_model::session::Command;
use zenpie_x::json::json;
use zenpie_x::skill_folder::read_skill_folder_files;

use super::AppActor;
use crate::add::bundle::{Bundle, keep};
use crate::add::disk::{Look, look, path_in};
use crate::add::{Found, UiFound, UiRisk, Values, filled, risks_of, risks_of_dto};
use crate::changes::{UiFileChange, changes_of_dto};
use crate::live::{ExtId, Kind, Kit, Live, add_server, server_from_command};
use crate::snapshot::UiSnapshot;

/// Past this many, asking the public checkers makes an address too long.
const MAX_CHECKED: usize = 60;

/// A repository and its found skills: place in the list, path and name of each.
type InRepository = (Arc<RepositorySkillsDto>, Vec<(usize, String, String)>);

/// The answer to a pasted text or a dropped file.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum UiLook {
    /// This plugin must run first.
    Plugin {
        id: String,
        paused: bool,
        slot: Kind,
    },
    #[serde(rename_all = "camelCase")]
    Found {
        items: Vec<UiFound>,
        /// The public repository they come from, whose name the checkers get to know.
        repository: Option<String>,
    },
}

/// Which of the found ones to add, the agents that get it, and what was typed for it.
#[derive(Debug, Clone, Deserialize)]
pub struct Wanted {
    pub index: usize,
    pub agents: Vec<String>,
    #[serde(default)]
    pub values: Values,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum UiAdded {
    /// Nothing was added yet.
    Risks {
        risks: Vec<UiRisk>,
    },
    Done {
        keys: Vec<String>,
    },
}

/// One of the chosen ones, ready to go.
enum Step {
    Server(ParsedMcpServerItem),
    Bundle {
        index: usize,
        dir: PathBuf,
        server: ParsedMcpServerItem,
    },
    Remote(Arc<SkillReviewDto>),
    Folder(ImportSkillFilesRequest),
}

impl AppActor {
    pub fn ext_give(&self, keys: &[String], plugin_id: &str, on: bool) -> UiSnapshot {
        let all: Vec<ExtId> = keys.iter().filter_map(|k| ExtId::parse(k)).collect();
        let mut st = self.begin_mutate();
        let cmds = st.live.give(&all, plugin_id, on);
        st.commit(cmds)
    }

    pub fn ext_set_lazy(&self, key: &str, lazy: bool) -> UiSnapshot {
        let mut st = self.begin_mutate();
        let cmds = match ExtId::parse(key) {
            Some(at) => st.live.load_when_needed(&at, lazy),
            None => Vec::new(),
        };
        st.commit(cmds)
    }

    pub fn mcp_try(&self, id: &str) -> UiSnapshot {
        let mut st = self.begin_mutate();
        let cmds = st.live.try_server(id);
        st.commit(cmds)
    }

    pub fn rules_save(&self, content: String) -> UiSnapshot {
        let st = self.begin_mutate();
        let cmds = vec![Command::SaveGlobalRules { content }];
        st.commit(cmds)
    }

    pub fn kit_save(&self, kit: Kit) -> UiSnapshot {
        let mut st = self.begin_mutate();
        let cmds = st.live.save_kit(kit);
        st.commit(cmds)
    }

    /// The text of a skill in the library.
    pub async fn skill_text(&self, id: &str) -> Option<String> {
        let (reply, answer) = std::sync::mpsc::channel();
        self.send_commands(vec![Command::ReadSkillMarkdown {
            skill_id: id.into(),
            reply,
        }]);
        tauri::async_runtime::spawn_blocking(move || answer.recv().ok().flatten())
            .await
            .ok()
            .flatten()
    }

    /// What ZenPie has changed in the files of an agent, or will change once it is on.
    pub async fn agent_changes(&self, plugin_id: &str) -> Result<Vec<UiFileChange>, String> {
        let (policy, applied) = self
            .lock_state()
            .live
            .on_policy(plugin_id)
            .ok_or_else(|| host_t(HostKey::ExtAgentNotFound).to_string())?;
        let (reply, answer) = oneshot::channel();
        self.send_commands(vec![Command::PreviewAgentChanges {
            plugin_id: plugin_id.into(),
            policy,
            applied,
            reply,
        }]);
        answer
            .await
            .map_err(|_| host_t(HostKey::ErrorNoResponse).to_string())?
            .map(changes_of_dto)
    }

    pub async fn ext_look(&self, text: &str, paths: Vec<PathBuf>) -> Result<UiLook, String> {
        self.lock_state().found.clear();
        let paths = match path_in(text) {
            Some(path) if paths.is_empty() => vec![path],
            _ => paths,
        };
        let mut found = Vec::new();
        let mut texts = Vec::new();
        if paths.is_empty() {
            texts.push(text.trim().to_string());
        } else {
            let looks = tauri::async_runtime::spawn_blocking(move || look_at_all(&paths));
            for one in looks.await.map_err(|e| e.to_string())?? {
                match one {
                    Look::Found(all) => found.extend(all),
                    Look::Text(config) => texts.push(config),
                }
            }
        }
        let mut kinds: HashSet<Kind> = found.iter().map(Found::kind).collect();
        kinds.extend(texts.iter().map(|t| Kind::of_text(t)));
        let mut kinds: Vec<Kind> = kinds.into_iter().collect();
        zenpie_x::sort::sort_by(&mut kinds, |a, b| a.cmp(b));
        for kind in kinds {
            if let Some(gate) = self.gate(kind)? {
                return Ok(gate);
            }
        }
        for text in texts {
            found.extend(self.look_for(&text).await?);
        }
        let named: Vec<String> = found
            .iter()
            .filter_map(|f| f.program().map(Into::into))
            .collect();
        let there = tauri::async_runtime::spawn_blocking(move || {
            let names: Vec<&str> = named.iter().map(String::as_str).collect();
            zenpie_x::process::programs_on_this_machine(&names)
        });
        let there = there.await.map_err(|e| e.to_string())?;

        let mut st = self.lock_state();
        let listed = st.live.extensions();
        let items = found
            .iter()
            .map(|f| {
                let mut item = f.show();
                item.there = listed.iter().any(|e| e.is_the(f.kind(), &item));
                let missing = f.program().filter(|p| !there.iter().any(|t| t == p));
                item.warning = missing.map(|p| match program_name(p) {
                    Some(name) => host_f(HostKey::ExtProgramMissing, &[("name", name)]),
                    None => host_f(HostKey::ExtCommandMissing, &[("cmd", p)]),
                });
                item
            })
            .collect();
        let repository = found.iter().find_map(|f| match f {
            Found::Skill {
                repository: Some(repository),
                ..
            } => Some(owner_repo_of(&repository.repository)),
            _ => None,
        });
        st.found = found;
        Ok(UiLook::Found { items, repository })
    }

    /// The plugin that looks after `kind`, when it is still missing.
    fn gate(&self, kind: Kind) -> Result<Option<UiLook>, String> {
        let st = self.lock_state();
        if st.live.hub(kind).is_some() {
            return Ok(None);
        }
        let plugin = st
            .live
            .missing_hub(kind)
            .ok_or_else(|| host_t(HostKey::ExtPluginsNotLoaded).to_string())?;
        Ok(Some(UiLook::Plugin {
            id: plugin.id,
            paused: plugin.paused,
            slot: kind,
        }))
    }

    async fn look_for(&self, text: &str) -> Result<Vec<Found>, String> {
        let kind = Kind::of_text(text);
        let hub = self.lock_state().live.hub(kind).map(str::to_string);
        let hub = hub.ok_or_else(|| host_t(HostKey::ExtPluginsNotLoaded).to_string())?;
        match kind {
            Kind::Skill => self.look_for_skills(hub, text).await,
            _ => self.look_for_servers(hub, text).await,
        }
    }

    async fn parse(&self, hub: String, action: &str, text: &str) -> Result<Value, String> {
        let request = Request::PluginUiAction {
            plugin_id: hub,
            module: "default".into(),
            call: json!({ "action": action, "input": { "raw": text } }),
        };
        match self.ask_hub(request).await? {
            Response::PluginUiAction(answer) => Ok(answer),
            _ => Err(host_t(HostKey::ExtUnrecognizedContent).into()),
        }
    }

    async fn look_for_servers(&self, hub: String, text: &str) -> Result<Vec<Found>, String> {
        if let Some(item) = server_from_command(text) {
            return Ok(vec![Found::Server(item)]);
        }
        let answer = self.parse(hub, "parse_mcp_import", text).await?;
        let parsed = decode_mcp_import_response(&answer)?;
        Ok(parsed.servers.into_iter().map(Found::Server).collect())
    }

    async fn look_for_skills(&self, hub: String, text: &str) -> Result<Vec<Found>, String> {
        let answer = self.parse(hub, "parse_skill_import", text).await?;
        let parsed = decode_skill_import_response(&answer)?;
        let request = Request::SkillsDiscover {
            repository: parsed.repository,
            skill: parsed.skill,
        };
        let answer = self.ask_hub(request).await.map_err(|why| {
            let lower = why.to_ascii_lowercase();
            if why.contains("限流") || lower.contains("rate limit") || lower.contains("429") {
                host_t(HostKey::ExtGithubRateLimit).into()
            } else {
                why
            }
        })?;
        match answer {
            Response::SkillsReview(review) => {
                let path = review.subpath.clone();
                Ok(vec![Found::Skill {
                    repository: None,
                    path,
                    review: Some(Arc::new(review)),
                }])
            }
            Response::SkillsCandidates(repository) if !repository.candidates.is_empty() => {
                let repository = Arc::new(repository);
                Ok(repository
                    .candidates
                    .iter()
                    .map(|path| Found::Skill {
                        repository: Some(Arc::clone(&repository)),
                        path: path.clone(),
                        review: None,
                    })
                    .collect())
            }
            _ => Err(host_t(HostKey::ExtRepoNoSkills).into()),
        }
    }

    fn found_in_repository(&self) -> Option<InRepository> {
        let st = self.lock_state();
        let mut source = None;
        let mut all = Vec::new();
        for (i, f) in st.found.iter().enumerate().take(MAX_CHECKED) {
            if let Found::Skill {
                repository: Some(repository),
                path,
                ..
            } = f
            {
                source = Some(Arc::clone(repository));
                all.push((i, path.clone(), f.name()));
            }
        }
        source.map(|repository| (repository, all))
    }

    /// Which public checkers warn about the found skills, by their place in the list.
    pub async fn ext_warnings(&self) -> HashMap<usize, Vec<String>> {
        let Some((repository, all)) = self.found_in_repository() else {
            return HashMap::new();
        };
        let request = Request::SkillsWarnings {
            discovery_id: repository.session_id.clone(),
            skills: all.iter().map(|(_, _, name)| name.clone()).collect(),
        };
        let Ok(Response::SkillsWarnings(by_name)) = self.ask_hub(request).await else {
            return HashMap::new();
        };
        all.into_iter()
            .filter_map(|(i, _, name)| Some((i, by_name.get(&name)?.clone())))
            .collect()
    }

    /// What the found skills are for, by their place in the list.
    pub async fn ext_notes(&self) -> HashMap<usize, String> {
        let Some((repository, all)) = self.found_in_repository() else {
            return HashMap::new();
        };
        let request = Request::SkillsSummaries {
            discovery_id: repository.session_id.clone(),
            paths: all.iter().map(|(_, path, _)| path.clone()).collect(),
        };
        let Ok(Response::SkillsSummaries(mut by_path)) = self.ask_hub(request).await else {
            return HashMap::new();
        };
        all.into_iter()
            .filter_map(|(i, path, _)| Some((i, by_path.remove(&path)?)))
            .collect()
    }

    /// Download the skill, to add exactly what was looked through.
    async fn review(&self, index: usize) -> Result<Arc<SkillReviewDto>, String> {
        let request = {
            let st = self.lock_state();
            match st.found.get(index) {
                Some(Found::Skill {
                    review: Some(review),
                    ..
                }) => return Ok(Arc::clone(review)),
                Some(Found::Skill {
                    repository: Some(repository),
                    path,
                    ..
                }) => Request::SkillsReview {
                    discovery_id: repository.session_id.clone(),
                    path: path.clone(),
                },
                _ => return Err(host_t(HostKey::ExtContentChanged).into()),
            }
        };
        let Response::SkillsReview(done) = self.ask_hub(request).await? else {
            return Err(host_t(HostKey::ExtSkillDownloadFailed).into());
        };
        let done = Arc::new(done);
        if let Some(Found::Skill { review, .. }) = self.lock_state().found.get_mut(index) {
            *review = Some(Arc::clone(&done));
        }
        Ok(done)
    }

    async fn step(&self, want: &Wanted, risks: &mut Vec<UiRisk>) -> Result<Step, String> {
        {
            let st = self.lock_state();
            match st
                .found
                .get(want.index)
                .ok_or_else(|| host_t(HostKey::ExtContentChanged).to_string())?
            {
                Found::Skill { .. } => {}
                Found::Folder(on_disk) => {
                    risks.extend(risks_of(&on_disk.skill.name, &on_disk.skill.findings));
                    let files = read_skill_folder_files(&on_disk.dir).map_err(|e| {
                        let detail = e.to_string();
                        host_f(HostKey::ExtReadLocalSkillFailed, &[("detail", &detail)])
                    })?;
                    return Ok(Step::Folder(ImportSkillFilesRequest {
                        desired_id: on_disk.skill.name.clone(),
                        files,
                        conflict_policy: AdoptConflictPolicy::Reject,
                        targets: Targets::Specific {
                            agents: agents_of(want),
                        },
                        load_mode: LoadMode::Static,
                    }));
                }
                Found::Server(item) => return Ok(Step::Server(filled(item, &want.values)?)),
                Found::Bundle(bundle) => {
                    let dir = bundle
                        .home()
                        .ok_or_else(|| host_t(HostKey::ExtMcpDirNotFound).to_string())?;
                    let server = bundle.server(&dir, &want.values)?;
                    return Ok(Step::Bundle {
                        index: want.index,
                        dir,
                        server,
                    });
                }
            }
        }
        let review = self.review(want.index).await?;
        risks.extend(risks_of_dto(&review.name, &review.findings));
        Ok(Step::Remote(review))
    }

    /// Add the chosen ones. Unless `sure`, stops before the first when a skill holds something
    /// the operator should know about, and says what. Every field is checked before the first is
    /// added. Answers when they are in the list.
    pub async fn ext_add(&self, wanted: Vec<Wanted>, sure: bool) -> Result<UiAdded, String> {
        let mut risks = Vec::new();
        let mut steps = Vec::new();
        for want in &wanted {
            steps.push(self.step(want, &mut risks).await?);
        }
        if !risks.is_empty() && !sure {
            return Ok(UiAdded::Risks { risks });
        }
        let before = self.keys();
        let count = steps.len();
        for (want, step) in wanted.iter().zip(steps) {
            self.add_one(want, step).await?;
        }
        Ok(UiAdded::Done {
            keys: self.new_keys(&before, count).await,
        })
    }

    async fn add_one(&self, want: &Wanted, step: Step) -> Result<(), String> {
        let kind = match step {
            Step::Server(_) | Step::Bundle { .. } => Kind::Mcp,
            Step::Remote(_) | Step::Folder(_) => Kind::Skill,
        };
        let plugin: String = {
            let mut st = self.begin_mutate();
            let plugin: String = st.live.hub(kind).unwrap_or_default().into();
            let cmds = st.live.open_for(kind, &want.agents);
            st.commit(cmds);
            plugin
        };
        let agents = agents_of(want);
        match step {
            Step::Server(item) => self
                .ask_hub(add_server(&item, &plugin, agents))
                .await
                .map(drop),
            Step::Remote(review) => {
                let request = Request::SkillsConfirm {
                    plugin: (!plugin.is_empty()).then_some(plugin),
                    review_id: review.session_id.clone(),
                    agents,
                };
                self.ask_hub(request).await.map(drop)
            }
            Step::Folder(request) => {
                let (reply, answer) = oneshot::channel();
                self.send_commands(vec![Command::ImportSkillFiles { request, reply }]);
                answer
                    .await
                    .map_err(|_| host_t(HostKey::ErrorNoResponse).to_string())?
            }
            Step::Bundle { index, dir, server } => {
                let moved = match self.lock_state().found.get(index) {
                    Some(Found::Bundle(bundle)) => keep(bundle, &dir),
                    _ => Err(host_t(HostKey::ExtContentChanged).into()),
                };
                moved?;
                let added = self.ask_hub(add_server(&server, &plugin, agents)).await;
                if added.is_err() {
                    self.drop_bundle(dir);
                }
                added.map(drop)
            }
        }
    }

    /// Delete the files of a bundle that no server uses any more.
    pub(super) fn drop_bundle(&self, dir: PathBuf) {
        if Bundle::is_kept_in(&dir) {
            tauri::async_runtime::spawn_blocking(move || {
                let _ = std::fs::remove_dir_all(dir);
            });
        }
    }

    fn keys(&self) -> HashSet<String> {
        let all = self.lock_state().live.extensions();
        all.iter().map(|e| e.at.to_string()).collect()
    }

    async fn new_keys(&self, before: &HashSet<String>, count: usize) -> Vec<String> {
        let new = |live: &Live| -> Vec<String> {
            let all = live.extensions().into_iter().map(|e| e.at.to_string());
            all.filter(|key| !before.contains(key)).collect()
        };
        self.wait_for(|live| new(live).len() >= count).await;
        new(&self.lock_state().live)
    }
}

fn owner_repo_of(repository: &str) -> String {
    repository
        .trim()
        .strip_prefix("https://github.com/")
        .or_else(|| repository.trim().strip_prefix("http://github.com/"))
        .unwrap_or(repository.trim())
        .trim_end_matches('/')
        .to_string()
}

fn agents_of(want: &Wanted) -> Vec<String> {
    want.agents.iter().map(|a| canonical_agent_id(a)).collect()
}

/// Where archives are unpacked while they are looked at.
pub(super) fn scratch() -> Option<PathBuf> {
    let dirs = zenpie_x::dirs::Dirs::resolve(None).ok()?;
    Some(dirs.cache.join("unpacked"))
}

fn look_at_all(paths: &[PathBuf]) -> Result<Vec<Look>, String> {
    let scratch = scratch().ok_or_else(|| host_t(HostKey::ExtHomeDirNotFound).to_string())?;
    paths
        .iter()
        .map(|p: &PathBuf| look(p as &Path, &scratch))
        .collect()
}

fn program_name(command: &str) -> Option<&'static str> {
    match command {
        "node" | "npx" | "npm" => Some("Node.js"),
        "uv" | "uvx" => Some("uv"),
        "python" | "python3" => Some("Python"),
        "docker" => Some("Docker"),
        "bun" | "bunx" => Some("Bun"),
        "deno" => Some("Deno"),
        _ => None,
    }
}
