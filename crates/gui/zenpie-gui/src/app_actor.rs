//! Authoritative Rust state actor for the desktop window.
//!
//! Owns `Live`, talks to the local gateway session worker, runs sequential Hub requests,
//! and manages window-independent undo-delete timers so closing the window never drops commits.

mod extensions;
mod vendors;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;
use zenpie_api::{ProxyProfileDto, UsageSummaryQuery, UsageTracesQuery};
use zenpie_gui_model::hub::{Request, Response};
use zenpie_gui_model::i18n::{HostKey, host_t};
use zenpie_gui_model::plugins::PluginHost;
use zenpie_gui_model::session::{
    Command, SessionStartOptions, Update, WorkspaceTarget,
    connect_with_options_and_waker_and_ui_busy,
};

use crate::add::Found;
use crate::host::single_instance::SingleInstanceRelease;
use crate::live::{Live, Target, VendorId, save_address};
use crate::snapshot::{
    UiRoute, UiSnapshot, UiUndoNotice, build_router_routes_with_plugins, parse_proxy_target,
};
pub use extensions::{UiAdded, UiLook, Wanted};
pub use vendors::{
    UiAuthFinishResult, UiAuthStart, UiLoopbackPoll, UiMcpOAuthFinish, UiMcpOAuthStart,
    UiPluginSettings, UiTestConnectionResult, VendorAuthFinishArgs,
};

pub const SNAPSHOT_EVENT: &str = "zenpie:snapshot";
const UNDO_FOR: Duration = Duration::from_secs(8);
/// How long closing the window waits for the backend.
const FINISH_FOR: Duration = Duration::from_secs(3);
/// How long an addition waits to show up in the list.
const LISTED_FOR: Duration = Duration::from_secs(4);

struct PendingUndo {
    target: Target,
    label: String,
    expires_at: Instant,
    cancel: Option<oneshot::Sender<()>>,
}

struct State {
    live: Live,
    last_error: Option<String>,
    undos: HashMap<String, PendingUndo>,
    /// What the last pasted text held.
    found: Vec<Found>,
    oauth_loopback: Option<vendors::ActiveLoopback>,
    pending_host_grants: HashMap<String, vendors::PendingHostGrant>,
}

pub struct AppActor {
    state: Mutex<State>,
    commands: UnboundedSender<Command>,
    app: AppHandle,
    home: Option<std::path::PathBuf>,
    instance_release: SingleInstanceRelease,
    next_undo: AtomicU64,
}

struct StateEdit<'a> {
    actor: &'a AppActor,
    guard: std::sync::MutexGuard<'a, State>,
}

impl std::ops::Deref for StateEdit<'_> {
    type Target = State;

    fn deref(&self) -> &State {
        &self.guard
    }
}

impl std::ops::DerefMut for StateEdit<'_> {
    fn deref_mut(&mut self) -> &mut State {
        &mut self.guard
    }
}

impl StateEdit<'_> {
    #[inline(never)]
    fn commit(self, commands: Vec<Command>) -> UiSnapshot {
        let snap = snapshot_locked(&self.guard);
        drop(self.guard);
        self.actor.send_commands(commands);
        self.actor.emit_snapshot(&snap);
        snap
    }
}

fn validate_assistants_access(live: &Live, request: &serde_json::Value) -> Result<(), String> {
    if !live.workspace_active.is_local() {
        return Err("localOnly".into());
    }
    let kind = request.get("kind").and_then(serde_json::Value::as_str);
    let status = request.get("action").and_then(serde_json::Value::as_str) == Some("status");
    if !live
        .installed_plugins()
        .iter()
        .filter_map(|plugin| crate::snapshot::plugin_status(live, plugin).companion)
        .any(|allowed| status || kind == Some(allowed))
    {
        return Err("pluginInactive".into());
    }
    Ok(())
}

impl AppActor {
    /// Companion management is local IPC only. Recheck after the await so a workspace
    /// switch or plugin removal cannot deliver a pairing code to a different view.
    pub async fn assistants(
        &self,
        request: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        use zenpie_x::dirs::Dirs;
        use zenpie_x::ipc::{Endpoint, call_with_timeout, take_envelope_response};

        let check = || -> Result<(), String> {
            let state = self.lock_state();
            validate_assistants_access(&state.live, &request)
        };
        check()?;
        let dirs = match self.home.as_deref() {
            Some(root) => Dirs::under(root),
            None => Dirs::resolve(None).map_err(|_| "unavailable")?,
        };
        let endpoint = Endpoint::for_runtime(&dirs.runtime);
        let bytes = serde_json::to_vec(&serde_json::json!({"cmd":"assistants","request":request}))
            .map_err(|_| "invalidRequest")?;
        let response = call_with_timeout(&endpoint, &bytes, Duration::from_secs(12))
            .await
            .map_err(|_| "unavailable")?;
        let mut value = serde_json::from_slice(&response).map_err(|_| "unavailable")?;
        check()?;
        take_envelope_response(&mut value).ok_or("unavailable")?
    }

    pub fn spawn(
        app: AppHandle,
        home: Option<std::path::PathBuf>,
        session_options: SessionStartOptions,
        instance_release: SingleInstanceRelease,
    ) -> Arc<Self> {
        let (commands, mut updates) = connect_with_options_and_waker_and_ui_busy(
            session_options,
            Default::default(),
            Default::default(),
        );
        let actor = Arc::new(Self {
            state: Mutex::new(State {
                live: Live::default(),
                last_error: None,
                undos: HashMap::new(),
                found: Vec::new(),
                oauth_loopback: None,
                pending_host_grants: HashMap::new(),
            }),
            commands,
            app,
            home,
            instance_release,
            next_undo: AtomicU64::new(1),
        });

        let finder = Arc::clone(&actor);
        tauri::async_runtime::spawn_blocking(move || {
            // A window that was killed leaves them behind.
            if let Some(left) = extensions::scratch() {
                let _ = std::fs::remove_dir_all(left);
            }
            let there = zenpie_x::process::programs_on_this_machine;
            let mut st = finder.begin_mutate();
            st.live.look_for_agents(there);
            st.commit(Vec::new());
        });

        let bg = Arc::clone(&actor);
        tauri::async_runtime::spawn(async move {
            let ticking = Arc::new(AtomicBool::new(false));
            while let Some(update) = updates.recv().await {
                if matches!(update, Update::QuitApp) {
                    bg.instance_release.release();
                    if let Some(window) = bg.app.get_webview_window("main") {
                        let _ = window.hide();
                    }
                    bg.flush_pending_removals_async(Duration::from_millis(500))
                        .await;
                    bg.app.exit(0);
                    break;
                }
                let (questions, busy, snap, updated_locale) = {
                    let is_prefs_update = matches!(update, Update::DesktopPrefs(_));
                    let mut st = bg.lock_state();
                    if let Some(err) = st.live.receive(update) {
                        st.last_error = Some(err);
                    }
                    let updated_locale = is_prefs_update.then(|| {
                        let resolved = crate::locale::resolve_active_locale(st.live.prefs().locale);
                        zenpie_gui_model::i18n::set_current_locale(resolved);
                        resolved
                    });
                    let questions = st.live.questions();
                    let busy = st.live.busy() || st.live.has_recent_terminal();
                    let snap = snapshot_locked(&st);
                    (questions, busy, snap, updated_locale)
                };
                if let Some(locale) = updated_locale {
                    bg.refresh_menu(locale);
                }
                bg.send_commands(questions);
                bg.emit_snapshot(&snap);

                if busy
                    && ticking
                        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                        .is_ok()
                {
                    let ticker = Arc::clone(&bg);
                    let ticking_flag = Arc::clone(&ticking);
                    tauri::async_runtime::spawn(async move {
                        loop {
                            tokio::time::sleep(Duration::from_secs(1)).await;
                            let (still_busy, snap) = {
                                let st = ticker.lock_state();
                                let still_busy = st.live.busy() || st.live.has_recent_terminal();
                                if !still_busy {
                                    ticking_flag.store(false, Ordering::Release);
                                }
                                (still_busy, snapshot_locked(&st))
                            };
                            ticker.emit_snapshot(&snap);
                            if !still_busy {
                                break;
                            }
                        }
                    });
                }
            }
        });

        actor
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, State> {
        match self.state.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    pub fn snapshot(&self) -> UiSnapshot {
        let st = self.lock_state();
        snapshot_locked(&st)
    }

    fn emit_snapshot(&self, snap: &UiSnapshot) {
        let _ = self.app.emit(SNAPSHOT_EVENT, snap);
    }

    fn send_commands(&self, commands: Vec<Command>) {
        for cmd in commands {
            let _ = self.commands.send(cmd);
        }
    }

    #[inline(never)]
    fn begin_mutate(&self) -> StateEdit<'_> {
        StateEdit {
            actor: self,
            guard: self.lock_state(),
        }
    }

    pub fn restart_daemon(&self) {
        self.send_commands(vec![Command::RestartDaemon]);
    }

    pub fn agent_turn(&self, plugin_id: &str, on: bool) -> UiSnapshot {
        let mut st = self.begin_mutate();
        let cmds = st.live.turn(plugin_id, on);
        st.commit(cmds)
    }

    pub fn agent_choose_model(&self, plugin_id: &str, model_id: &str) -> UiSnapshot {
        let mut st = self.begin_mutate();
        let cmds = st.live.choose(plugin_id, model_id);
        st.commit(cmds)
    }

    pub fn agent_set_effort(&self, plugin_id: &str, effort: Option<String>) -> UiSnapshot {
        let mut st = self.begin_mutate();
        let before = st.live.prepare_change(plugin_id);
        let cmds = match before {
            Some(mut policy) => {
                policy.reasoning_effort = effort;
                st.live.apply_policy(plugin_id, policy)
            }
            None => Vec::new(),
        };
        st.commit(cmds)
    }

    pub fn agent_update_policy(
        &self,
        plugin_id: &str,
        yolo_mode: Option<bool>,
        sync_models: Option<bool>,
        sync_mcp: Option<bool>,
        sync_skills: Option<bool>,
        sync_rules: Option<bool>,
    ) -> UiSnapshot {
        let mut st = self.begin_mutate();
        let before = st.live.prepare_change(plugin_id);
        let cmds = match before {
            Some(mut policy) => {
                if let Some(v) = yolo_mode {
                    policy.yolo_mode = v;
                }
                if let Some(v) = sync_models {
                    policy.sync_models = v;
                }
                if let Some(v) = sync_mcp {
                    policy.sync_mcp = v;
                }
                if let Some(v) = sync_skills {
                    policy.sync_skills = v;
                }
                if let Some(v) = sync_rules {
                    policy.sync_rules = v;
                }
                st.live.apply_policy(plugin_id, policy)
            }
            None => Vec::new(),
        };
        st.commit(cmds)
    }

    pub fn vendor_offer_models(
        &self,
        plugin: String,
        id: String,
        models: Vec<String>,
        on: bool,
    ) -> UiSnapshot {
        let at = VendorId { plugin, id };
        let mut st = self.begin_mutate();
        let cmds = st.live.offer(&at, &models, on);
        st.commit(cmds)
    }

    pub fn vendor_set_strategy(
        &self,
        plugin: String,
        pool: String,
        strategy: String,
    ) -> UiSnapshot {
        let st = self.begin_mutate();
        let cmds = {
            vec![Command::SetPoolStrategy {
                plugin,
                pool,
                strategy,
            }]
        };
        st.commit(cmds)
    }

    pub async fn vendor_add_key(
        &self,
        plugin: String,
        id: String,
        key: String,
    ) -> Result<UiSnapshot, String> {
        let at = VendorId { plugin, id };
        let req = {
            let st = self.lock_state();
            st.live.add_key(&at, &key)
        };
        self.run_hub_requests(vec![req]).await?;
        let snap = self.snapshot();
        self.emit_snapshot(&snap);
        Ok(snap)
    }

    pub async fn vendor_save_address(
        &self,
        plugin: String,
        id: String,
        name: String,
        address: String,
        protocol: String,
    ) -> Result<UiSnapshot, String> {
        let at = VendorId { plugin, id };
        let req = save_address(&at, &name, &address, &protocol);
        self.run_hub_requests(vec![req]).await?;
        let snap = self.snapshot();
        self.emit_snapshot(&snap);
        Ok(snap)
    }

    pub async fn vendor_add_address(
        &self,
        template: String,
        name: String,
        address: String,
        protocol: String,
        key: String,
    ) -> Result<(VendorId, UiSnapshot), String> {
        let (at, requests) = {
            let st = self.lock_state();
            st.live
                .add_address(&template, &name, &address, &protocol, &key)?
        };
        self.run_hub_requests(requests).await?;
        self.wait_for(|live| live.vendor_rows().iter().any(|v| v.at == at))
            .await;
        let snap = self.snapshot();
        self.emit_snapshot(&snap);
        Ok((at, snap))
    }

    pub fn schedule_remove(self: &Arc<Self>, target: Target, label: String) -> UiSnapshot {
        let token = format!("u{}", self.next_undo.fetch_add(1, Ordering::Relaxed));
        let (tx, rx) = oneshot::channel();
        let snap = {
            let mut st = self.lock_state();
            st.live.hide(target.clone());
            st.undos.insert(
                token.clone(),
                PendingUndo {
                    target,
                    label,
                    expires_at: Instant::now() + UNDO_FOR,
                    cancel: Some(tx),
                },
            );
            snapshot_locked(&st)
        };
        self.emit_snapshot(&snap);

        let actor = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            tokio::select! {
                _ = rx => return,
                _ = tokio::time::sleep(UNDO_FOR) => {}
            }
            actor.commit_removal(&token).await;
        });

        snap
    }

    pub fn undo_remove(&self, token: &str) -> UiSnapshot {
        let snap = {
            let mut st = self.lock_state();
            if let Some(mut item) = st.undos.remove(token) {
                if let Some(tx) = item.cancel.take() {
                    let _ = tx.send(());
                }
                st.live.restore(&item.target);
            }
            snapshot_locked(&st)
        };
        self.emit_snapshot(&snap);
        snap
    }

    async fn commit_removal(&self, token: &str) {
        let entry = {
            let mut st = self.lock_state();
            st.undos.remove(token)
        };
        let Some(item) = entry else {
            return;
        };
        let removal = {
            let mut st = self.lock_state();
            st.live.finish_removal(&item.target)
        };
        if let Some(request) = removal.request
            && let Err(err) = self.run_hub_requests(vec![request]).await
        {
            let snap = {
                let mut st = self.lock_state();
                st.live.restore(&item.target);
                st.last_error = Some(err);
                snapshot_locked(&st)
            };
            self.emit_snapshot(&snap);
            return;
        }
        self.send_commands(removal.commands);
        if let Some(dir) = removal.bundle {
            self.drop_bundle(dir);
        }
        let snap = self.snapshot();
        self.emit_snapshot(&snap);
    }

    /// Wait until the backend's own news shows a change, but not for ever.
    async fn wait_for(&self, there: impl Fn(&Live) -> bool) {
        let seen = async {
            while !there(&self.lock_state().live) {
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
        };
        let _ = tokio::time::timeout(LISTED_FOR, seen).await;
    }

    async fn settle_within(&self, timeout: Duration) {
        let (reply, answer) = oneshot::channel();
        self.send_commands(vec![Command::Settle { reply }]);
        let _ = tokio::time::timeout(timeout, answer).await;
    }

    async fn settle(&self) {
        self.settle_within(FINISH_FOR).await;
    }

    pub async fn flush_pending_removals_async(&self, settle_timeout: Duration) {
        let tokens: Vec<String> = {
            let mut st = self.lock_state();
            for item in st.undos.values_mut() {
                if let Some(tx) = item.cancel.take() {
                    let _ = tx.send(());
                }
            }
            let mut tokens: Vec<String> = st.undos.keys().cloned().collect();
            zenpie_x::sort::sort_by(&mut tokens, |a, b| a.cmp(b));
            tokens
        };
        self.lock_state().found.clear();
        for token in tokens {
            self.commit_removal(&token).await;
        }
        self.settle_within(settle_timeout).await;
    }

    pub fn flush_pending_removals(&self) {
        tauri::async_runtime::block_on(self.flush_pending_removals_async(FINISH_FOR));
    }

    pub fn plugin_sync_index(&self) -> UiSnapshot {
        let mut st = self.begin_mutate();
        let cmds = {
            st.live.index_loading = true;
            vec![Command::SyncPlugins {
                force: true,
                mark_seen: false,
            }]
        };
        st.commit(cmds)
    }

    pub fn plugin_look_into(&self, id: &str) -> UiSnapshot {
        let mut st = self.begin_mutate();
        let cmds = match st.live.new_plugin(id) {
            Some(plugin) => st.live.look_into(&plugin),
            None => Vec::new(),
        };
        st.commit(cmds)
    }

    pub fn plugin_confirm_install(&self) -> UiSnapshot {
        let mut st = self.begin_mutate();
        let cmds = {
            let mut cmds = Vec::new();
            if let Some(id) = st.live.getting.as_ref().map(|g| g.id().to_string())
                && st
                    .live
                    .prefs()
                    .hidden_agents
                    .iter()
                    .any(|h| h.eq_ignore_ascii_case(&id))
            {
                let mut prefs = st.live.prefs().clone();
                prefs.hidden_agents.retain(|h| !h.eq_ignore_ascii_case(&id));
                st.live.set_prefs(prefs.clone());
                cmds.push(Command::SaveDesktopPrefs(prefs));
            }
            cmds.extend(st.live.get_plugin());
            cmds
        };
        st.commit(cmds)
    }

    pub fn plugin_clear_getting(&self) -> UiSnapshot {
        let mut st = self.begin_mutate();
        let cmds = {
            st.live.getting = None;
            Vec::new()
        };
        st.commit(cmds)
    }

    pub fn on_window_close(&self) {
        self.instance_release.release();
        if zenpie_gui_model::updater::is_ota_apply_in_progress() {
            tauri::async_runtime::block_on(
                self.flush_pending_removals_async(Duration::from_millis(500)),
            );
            return;
        }
        self.flush_pending_removals();
        let close_to_tray = self.lock_state().live.prefs().close_to_tray;
        let runtime_dir = match self.home.as_deref() {
            Some(h) => Ok(zenpie_x::dirs::Dirs::under(h).runtime),
            None => zenpie_x::dirs::Dirs::resolve(None).map(|d| d.runtime),
        };
        if close_to_tray {
            if let Ok(rt) = runtime_dir {
                crate::host::process_link::ensure_tray_running(&rt, self.home.as_deref());
            }
        } else {
            if let Ok(rt) = runtime_dir {
                crate::host::process_link::signal_tray_quit(&rt);
            }
            self.send_commands(vec![Command::ShutdownDaemon]);
            tauri::async_runtime::block_on(async {
                let _ = tokio::time::timeout(Duration::from_millis(800), self.settle()).await;
            });
        }
    }

    pub fn clear_error(&self) -> UiSnapshot {
        let mut st = self.begin_mutate();
        let cmds = {
            st.last_error = None;
            Vec::new()
        };
        st.commit(cmds)
    }

    pub fn clear_notice(&self) -> UiSnapshot {
        let mut st = self.begin_mutate();
        let cmds = {
            st.live.last_notice = None;
            Vec::new()
        };
        st.commit(cmds)
    }

    pub fn usage_load(&self, range: String) -> UiSnapshot {
        let st = self.begin_mutate();
        let cmds = {
            vec![
                Command::LoadUsageSummary(UsageSummaryQuery {
                    range: Some(range.clone()),
                    ..Default::default()
                }),
                Command::LoadUsageTraces(UsageTracesQuery {
                    range: Some(range),
                    limit: Some(60),
                    ..Default::default()
                }),
                Command::LoadUsageBudget {
                    tz_offset_mins: None,
                },
                Command::RefreshProviderQuotas,
            ]
        };
        st.commit(cmds)
    }

    pub fn usage_clear(&self) -> UiSnapshot {
        let st = self.begin_mutate();
        let cmds = vec![Command::ClearUsageHistory];
        st.commit(cmds)
    }

    pub fn router_save(&self, routes: Vec<UiRoute>, default_route: Option<String>) -> UiSnapshot {
        let mut st = self.begin_mutate();
        let cmds = {
            let mut cfg = st.live.router_config.clone().unwrap_or_default();
            let plugin_by_provider: std::collections::HashMap<String, String> = st
                .live
                .vendor_rows()
                .into_iter()
                .map(|v| (v.at.id, v.at.plugin))
                .collect();
            cfg.routes = build_router_routes_with_plugins(routes, &cfg.routes, &plugin_by_provider);
            cfg.default_route = default_route
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            st.live.router_config = Some(cfg.clone());
            vec![Command::SaveRouterConfig(cfg)]
        };
        st.commit(cmds)
    }

    pub fn router_set_direct_models(&self, models: Vec<String>, enabled: bool) -> UiSnapshot {
        let mut st = self.begin_mutate();
        let cmds = {
            let mut cfg = st.live.router_config.clone().unwrap_or_default();
            for raw in models {
                let id = raw.trim();
                if id.is_empty() {
                    continue;
                }
                if enabled {
                    cfg.disabled_direct_models.remove(id);
                } else {
                    cfg.disabled_direct_models.insert(id.to_string());
                }
            }
            st.live.router_config = Some(cfg.clone());
            vec![Command::SaveRouterConfig(cfg)]
        };
        st.commit(cmds)
    }

    pub fn plugin_set_enabled(&self, id: String, host: &str, enabled: bool) -> UiSnapshot {
        let host = parse_plugin_host(host);
        let st = self.begin_mutate();
        let cmds = vec![Command::SetPluginEnabled { id, host, enabled }];
        st.commit(cmds)
    }

    pub fn plugin_remove(&self, id: String, host: &str) -> UiSnapshot {
        let host = parse_plugin_host(host);
        let st = self.begin_mutate();
        let cmds = vec![Command::RemovePlugin { id, host }];
        st.commit(cmds)
    }

    pub fn plugin_apply_updates(&self) -> UiSnapshot {
        let mut st = self.begin_mutate();
        let cmds = {
            st.live.plugins_updating = true;
            vec![Command::ApplySafePluginUpdates]
        };
        st.commit(cmds)
    }

    pub fn network_load(&self) -> UiSnapshot {
        let st = self.begin_mutate();
        let cmds = vec![Command::LoadNetworkConfig];
        st.commit(cmds)
    }

    pub fn vendor_refresh_models(&self, plugin: String, id: String) -> UiSnapshot {
        let st = self.begin_mutate();
        let cmds = {
            vec![Command::RefreshProviderModels {
                plugin_id: Some(plugin),
                provider_id: Some(id),
                sync_routes: true,
            }]
        };
        st.commit(cmds)
    }

    pub fn network_save(
        &self,
        default_target: String,
        no_proxy: String,
        proxy_url: Option<String>,
    ) -> UiSnapshot {
        let mut st = self.begin_mutate();
        let cmds = {
            let mut cfg = st.live.network_config.clone().unwrap_or_default();
            cfg.no_proxy = no_proxy;
            let profile_id = default_target
                .trim()
                .strip_prefix("profile:")
                .filter(|s| !s.is_empty())
                .unwrap_or("custom");
            if let Some(url) = proxy_url
                .map(|u| u.trim().to_string())
                .filter(|u| !u.is_empty())
            {
                if let Some(existing) = cfg.proxies.iter_mut().find(|p| p.id == profile_id) {
                    existing.url = url;
                } else {
                    cfg.proxies.push(ProxyProfileDto {
                        id: profile_id.into(),
                        name: if profile_id == "custom" {
                            host_t(HostKey::ActorCustomProxy).into()
                        } else {
                            profile_id.into()
                        },
                        url,
                        no_proxy: None,
                    });
                }
            }
            cfg.default_target = parse_proxy_target(&default_target);
            st.live.network_config = Some(cfg.clone());
            vec![Command::SaveNetworkConfig(cfg)]
        };
        st.commit(cmds)
    }

    pub fn network_test(
        &self,
        default_target: Option<String>,
        no_proxy: Option<String>,
        proxy_url: Option<String>,
    ) -> UiSnapshot {
        let mut st = self.begin_mutate();
        let cmds = {
            st.live.network_testing = true;
            st.live.network_test_result = None;
            let mut cfg = st.live.network_config.clone().unwrap_or_default();
            if let Some(np) = no_proxy {
                cfg.no_proxy = np;
            }
            let target = default_target
                .as_deref()
                .map(parse_proxy_target)
                .unwrap_or_else(|| cfg.default_target.clone());
            cfg.default_target = target.clone();
            let clean_url = proxy_url
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            if let (zenpie_api::ProxyTargetDto::Profile(pid), Some(url)) =
                (&target, clean_url.as_ref())
            {
                if let Some(existing) = cfg.proxies.iter_mut().find(|p| p.id == *pid) {
                    existing.url = url.clone();
                } else {
                    cfg.proxies.push(ProxyProfileDto {
                        id: pid.clone(),
                        name: pid.clone(),
                        url: url.clone(),
                        no_proxy: None,
                    });
                }
            }
            vec![Command::TestNetworkProxy {
                config: Some(cfg),
                test_url: None,
                target: Some(target),
                proxy_url: clean_url,
            }]
        };
        st.commit(cmds)
    }

    fn refresh_menu(&self, locale: zenpie_gui_model::i18n::Locale) {
        #[cfg(target_os = "macos")]
        crate::native_menu::refresh(&self.app, locale);
        #[cfg(not(target_os = "macos"))]
        let _ = locale;
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors Tauri prefs_save IPC parameters one-to-one"
    )]
    pub fn prefs_save(
        &self,
        appearance_mode: Option<String>,
        locale: Option<String>,
        close_to_tray: Option<bool>,
        reduce_motion: Option<bool>,
        hide_accounts: Option<bool>,
        favorite_models: Option<Vec<String>>,
        hidden_agents: Option<Vec<String>>,
    ) -> UiSnapshot {
        let mut selected_locale = None;
        let mut st = self.begin_mutate();
        let cmds = {
            let mut prefs = st.live.prefs().clone();
            if let Some(mode) = appearance_mode {
                prefs.appearance_mode = match mode.as_str() {
                    "dark" => zenpie_gui_model::tokens::AppearanceMode::Dark,
                    "system" => zenpie_gui_model::tokens::AppearanceMode::System,
                    _ => zenpie_gui_model::tokens::AppearanceMode::Light,
                };
            }
            if let Some(raw_locale) = locale {
                let parsed = zenpie_gui_model::i18n::LocalePreference::parse(&raw_locale)
                    .unwrap_or_default();
                if prefs.locale != parsed {
                    prefs.locale = parsed;
                }
                let resolved = crate::locale::resolve_preference_locale(prefs.locale);
                zenpie_gui_model::i18n::set_current_locale(resolved);
                selected_locale = Some(resolved);
            }
            if let Some(v) = close_to_tray {
                prefs.close_to_tray = v;
            }
            if let Some(v) = reduce_motion {
                prefs.reduce_motion = v;
            }
            if let Some(v) = hide_accounts {
                prefs.hide_accounts = v;
            }
            if let Some(favs) = favorite_models {
                prefs.favorite_models = favs;
            }
            if let Some(hidden) = hidden_agents {
                prefs.hidden_agents = hidden;
                prefs.normalize();
            }
            st.live.set_prefs(prefs.clone());
            vec![Command::SaveDesktopPrefs(prefs)]
        };
        let snap = st.commit(cmds);

        if let Some(locale) = selected_locale {
            self.refresh_menu(locale);
            let runtime_dir = match self.home.as_deref() {
                Some(h) => Ok(zenpie_x::dirs::Dirs::under(h).runtime),
                None => zenpie_x::dirs::Dirs::resolve(None).map(|d| d.runtime),
            };
            if let Ok(rt) = runtime_dir {
                let (reply, answer) = oneshot::channel();
                self.send_commands(vec![Command::Settle { reply }]);
                tauri::async_runtime::spawn(async move {
                    let _ = tokio::time::timeout(Duration::from_millis(800), answer).await;
                    let _ = tokio::task::spawn_blocking(move || {
                        let _ = crate::host::single_instance::notify_tray_reload_prefs(&rt);
                    })
                    .await;
                });
            }
        }

        snap
    }

    pub fn set_autostart(&self, enabled: bool) -> UiSnapshot {
        let mut st = self.begin_mutate();
        let cmds = {
            st.live.autostart = enabled;
            vec![Command::SetAutostart(enabled)]
        };
        st.commit(cmds)
    }

    pub fn cli_install(&self, install: bool) -> UiSnapshot {
        let st = self.begin_mutate();
        let cmds = {
            vec![if install {
                Command::InstallCli
            } else {
                Command::UninstallCli
            }]
        };
        st.commit(cmds)
    }

    pub fn workspace_select(&self, target: &str) -> UiSnapshot {
        let next = if target == "local" {
            WorkspaceTarget::Local
        } else {
            WorkspaceTarget::Remote(target.to_string())
        };
        let st = self.begin_mutate();
        let cmds = vec![Command::SelectWorkspaceScope(next)];
        st.commit(cmds)
    }

    pub fn workspace_remove(&self, id: String) -> UiSnapshot {
        let st = self.begin_mutate();
        let cmds = vec![Command::RemoveRemoteServer { id }];
        st.commit(cmds)
    }

    pub fn workspace_probe_remote(
        &self,
        input: Option<String>,
        admin_url: Option<String>,
        admin_key: Option<String>,
    ) -> Result<UiSnapshot, String> {
        let parsed = match input.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => Some(
                zenpie_gui_model::federation::uri::parse_connect_input(raw)
                    .map_err(|e| e.to_string())?,
            ),
            None => None,
        };
        let explicit_admin = admin_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let resolved_admin = match (explicit_admin, &parsed) {
            (Some(a), _) => {
                zenpie_gui_model::federation::uri::derive_endpoints(a, Some(a), None)
                    .map_err(|e| e.to_string())?
                    .0
            }
            (None, Some(p)) => p.admin_url.clone(),
            (None, None) => return Err(host_t(HostKey::ActorEnterPairingOrAdmin).into()),
        };
        let resolved_key = admin_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| parsed.and_then(|p| p.admin_key))
            .unwrap_or_default();
        let mut st = self.begin_mutate();
        let cmds = {
            st.live.remote_probe_testing = true;
            st.live.remote_probe_result = None;
            vec![Command::ProbeRemoteServer {
                admin_url: resolved_admin,
                admin_key: resolved_key,
            }]
        };
        Ok(st.commit(cmds))
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "远程节点连接参数直接映射表单输入字段"
    )]
    pub fn workspace_connect_remote(
        &self,
        input: Option<String>,
        name: Option<String>,
        inference_url: Option<String>,
        admin_url: Option<String>,
        admin_key: Option<String>,
        api_key: Option<String>,
        switch_immediately: bool,
    ) -> Result<UiSnapshot, String> {
        use zenpie_gui_model::federation::uri::{
            derive_endpoints, infer_network_zone, parse_connect_input, sanitize_server_id,
        };
        let parsed = match input.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => Some(parse_connect_input(raw).map_err(|e| e.to_string())?),
            None => None,
        };
        let explicit_admin = admin_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let explicit_inf = inference_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let (resolved_admin, resolved_inf) = match (&parsed, explicit_admin, explicit_inf) {
            (Some(p), None, None) => (p.admin_url.clone(), p.inference_url.clone()),
            (Some(p), a, i) => derive_endpoints(&p.admin_url, a, i).map_err(|e| e.to_string())?,
            (None, Some(a), i) => derive_endpoints(a, Some(a), i).map_err(|e| e.to_string())?,
            (None, None, Some(i)) => {
                derive_endpoints(i, None, Some(i)).map_err(|e| e.to_string())?
            }
            (None, None, None) => return Err(host_t(HostKey::ActorEnterPairingOrRemote).into()),
        };
        let resolved_key = admin_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| parsed.as_ref().and_then(|p| p.admin_key.clone()))
            .unwrap_or_default();
        if resolved_key.is_empty() {
            return Err(host_t(HostKey::ActorMissingAdminKey).into());
        }
        let resolved_api_key = api_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| parsed.as_ref().and_then(|p| p.api_key.clone()));
        let resolved_name = name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| parsed.as_ref().map(|p| p.name.clone()))
            .unwrap_or_else(|| {
                zenpie_gui_model::federation::uri::compact_host_port(&resolved_admin)
            });
        let id = parsed
            .as_ref()
            .map(|p| p.id.clone())
            .unwrap_or_else(|| sanitize_server_id(&resolved_name));
        let zone = parsed
            .as_ref()
            .map(|p| p.zone)
            .unwrap_or_else(|| infer_network_zone(&resolved_admin));
        let allow_insecure_http = resolved_admin.starts_with("http://")
            || resolved_inf.starts_with("http://")
            || parsed.as_ref().is_some_and(|p| p.allow_insecure_http);

        let req = zenpie_gui_model::session::ConnectRemoteRequest {
            id: Some(id),
            name: resolved_name,
            zone,
            inference_url: resolved_inf,
            admin_url: resolved_admin,
            admin_key: resolved_key,
            api_key: resolved_api_key,
            allow_local_forwarding: true,
            allow_insecure_http,
            switch_immediately,
        };
        let mut st = self.begin_mutate();
        let cmds = {
            st.live.remote_connect_busy = true;
            st.live.remote_connect_result = None;
            vec![Command::ConnectRemoteServer(req)]
        };
        Ok(st.commit(cmds))
    }

    pub fn ota_check(&self) -> UiSnapshot {
        let st = self.begin_mutate();
        let cmds = vec![Command::OtaCheck];
        st.commit(cmds)
    }

    pub fn ota_set_prefs(
        &self,
        channel: Option<&str>,
        auto_check: Option<bool>,
        auto_download: Option<bool>,
        auto_apply: Option<bool>,
        auto_update_plugins: Option<bool>,
        auto_update_skills: Option<bool>,
    ) -> UiSnapshot {
        let mut st = self.begin_mutate();
        let cmds = {
            let mut prefs = st
                .live
                .gui_ota
                .as_ref()
                .or(st.live.gateway_ota.as_ref())
                .map(|o| o.prefs.clone())
                .unwrap_or_default();
            if let Some(ch) = channel {
                prefs.channel = if ch == "prerelease" {
                    zenpie_x::ota::UpdateChannel::Prerelease
                } else {
                    zenpie_x::ota::UpdateChannel::Stable
                };
            }
            if let Some(v) = auto_check {
                prefs.auto_check = v;
            }
            if let Some(v) = auto_download {
                prefs.auto_download = v;
            }
            if let Some(v) = auto_apply {
                prefs.auto_apply_when_idle = v;
            }
            if let Some(v) = auto_update_plugins {
                prefs.auto_update_plugins = v;
            }
            if let Some(v) = auto_update_skills {
                prefs.auto_update_skills = v;
            }
            if let Some(ota) = st.live.gui_ota.as_mut() {
                ota.prefs = prefs.clone();
            }
            if let Some(ota) = st.live.gateway_ota.as_mut() {
                ota.prefs = prefs.clone();
            }
            vec![Command::SetUpdatePrefs(prefs)]
        };
        st.commit(cmds)
    }

    pub fn ota_download(&self, target: Option<&str>) -> Result<UiSnapshot, String> {
        let cmd = {
            let st = self.lock_state();
            let gui_offer = match st.live.gui_ota.as_ref().map(|o| &o.state) {
                Some(zenpie_x::ota::UpdateState::Available(offer)) => Some(offer.clone()),
                _ => None,
            };
            let gw_offer = match st.live.gateway_ota.as_ref().map(|o| &o.state) {
                Some(zenpie_x::ota::UpdateState::Available(offer)) => Some(offer.clone()),
                _ => None,
            };
            match target {
                Some("gui") => Command::OtaDownloadGui(
                    gui_offer.ok_or_else(|| host_t(HostKey::ActorNoGuiUpdate).to_string())?,
                ),
                Some("gateway") => Command::OtaDownloadGateway(
                    gw_offer.ok_or_else(|| host_t(HostKey::ActorNoGatewayUpdate).to_string())?,
                ),
                _ => {
                    if let Some(offer) = gui_offer {
                        Command::OtaDownloadGui(offer)
                    } else if let Some(offer) = gw_offer {
                        Command::OtaDownloadGateway(offer)
                    } else {
                        return Err(host_t(HostKey::ActorNoUpdate).into());
                    }
                }
            }
        };
        let st = self.begin_mutate();
        Ok(st.commit(vec![cmd]))
    }

    pub fn ota_apply(&self, target: Option<&str>) -> UiSnapshot {
        let cmd = {
            let st = self.lock_state();
            select_ota_apply_command(
                target,
                st.live.workspace_active.is_local(),
                st.live.gui_ota.as_ref().map(|o| &o.state),
                st.live.gateway_ota.as_ref().map(|o| &o.state),
            )
        };
        let st = self.begin_mutate();
        let cmds = vec![cmd];
        st.commit(cmds)
    }

    pub fn install_local_gateway(&self) -> UiSnapshot {
        let st = self.begin_mutate();
        let cmds = vec![Command::InstallLocalGateway];
        st.commit(cmds)
    }

    pub fn skills_update_safe(&self) -> UiSnapshot {
        let st = self.begin_mutate();
        let cmds = vec![Command::UpdateSkillsSafe];
        st.commit(cmds)
    }

    pub fn recreate_windows_shortcuts(&self) -> UiSnapshot {
        #[cfg(windows)]
        {
            let st = self.begin_mutate();
            let cmds = vec![Command::RecreateWindowsShortcuts];
            st.commit(cmds)
        }
        #[cfg(not(windows))]
        {
            self.snapshot()
        }
    }

    pub fn sync_action(&self, action: &str) -> UiSnapshot {
        let st = self.begin_mutate();
        let cmds = {
            let cmd = match action {
                "pull" => Command::SyncPull { apply: true },
                "push" => Command::SyncPush { message: None },
                _ => Command::SyncFetch,
            };
            vec![cmd]
        };
        st.commit(cmds)
    }

    pub fn open_logs_dir(&self) {
        let _ = self.commands.send(Command::OpenLogsDir);
    }

    pub fn clear_cache(&self) -> UiSnapshot {
        let st = self.begin_mutate();
        let cmds = vec![Command::ClearCache];
        st.commit(cmds)
    }

    async fn run_hub_requests(&self, requests: Vec<Request>) -> Result<(), String> {
        for request in requests {
            self.ask_hub(request).await?;
        }
        Ok(())
    }

    async fn ask_hub(&self, request: Request) -> Result<Response, String> {
        let (reply, replies) = std::sync::mpsc::channel();
        self.commands
            .send(Command::Hub {
                request: Box::new(request),
                reply,
            })
            .map_err(|_| host_t(HostKey::ErrorNotConnected).to_string())?;
        tauri::async_runtime::spawn_blocking(move || {
            while let Ok((last, answer)) = replies.recv() {
                if last {
                    return answer;
                }
            }
            Err(host_t(HostKey::ErrorNoResponse).into())
        })
        .await
        .map_err(|_| host_t(HostKey::ErrorNoResponse).to_string())?
    }
}

fn select_ota_apply_command(
    target: Option<&str>,
    is_local: bool,
    gui_state: Option<&zenpie_x::ota::UpdateState>,
    gw_state: Option<&zenpie_x::ota::UpdateState>,
) -> Command {
    match target {
        Some("gui") => Command::OtaRestartGui,
        Some("gateway") => Command::OtaRestartGateway,
        Some("both") => Command::OtaApplyBoth,
        _ => {
            let gui_ready = matches!(gui_state, Some(zenpie_x::ota::UpdateState::Ready(_)));
            let gui_available = matches!(gui_state, Some(zenpie_x::ota::UpdateState::Available(_)));
            let gw_ready = matches!(gw_state, Some(zenpie_x::ota::UpdateState::Ready(_)));
            let gw_available = matches!(gw_state, Some(zenpie_x::ota::UpdateState::Available(_)));
            if is_local
                && ((gui_ready && (gw_ready || gw_available))
                    || (gw_ready && (gui_ready || gui_available)))
            {
                Command::OtaApplyBoth
            } else if gui_ready {
                Command::OtaRestartGui
            } else if gw_ready {
                Command::OtaRestartGateway
            } else {
                Command::OtaApplyBoth
            }
        }
    }
}

fn parse_plugin_host(host: &str) -> PluginHost {
    if host == "local" {
        PluginHost::Local
    } else {
        PluginHost::Gateway
    }
}

fn snapshot_locked(st: &State) -> UiSnapshot {
    let now = Instant::now();
    let mut tokens: Vec<&String> = st.undos.keys().collect();
    zenpie_x::sort::sort_by(&mut tokens, |a, b| a.cmp(b));
    let pending_undos = tokens
        .into_iter()
        .filter_map(|token| {
            let item = st.undos.get(token)?;
            Some(UiUndoNotice {
                token: token.clone(),
                label: item.label.clone(),
                remaining_ms: item.expires_at.saturating_duration_since(now).as_millis() as u64,
            })
        })
        .collect();
    UiSnapshot::from_live(&st.live, st.last_error.clone(), pending_undos)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zenpie_x::ota::{AssetFamily, PendingManifest, PreparedUpdate, ReleaseOffer, UpdateState};

    fn ready(family: AssetFamily) -> UpdateState {
        UpdateState::Ready(PreparedUpdate {
            version: "0.4.0-rc.12".into(),
            manifest_path: std::path::PathBuf::from("/tmp/manifest.json"),
            manifest: PendingManifest {
                version: "0.4.0-rc.12".into(),
                family,
                entries: Vec::new(),
                app_bundle: None,
                relaunch_target: None,
                relaunch_args: Vec::new(),
                release_notes: None,
                notes_url: None,
            },
        })
    }

    fn available() -> UpdateState {
        UpdateState::Available(ReleaseOffer {
            version: "0.4.0-rc.12".into(),
            tag: "v0.4.0-rc.12".into(),
            asset_name: "asset.zip".into(),
            download_url: "https://example.com/asset.zip".into(),
            checksum_url: "https://example.com/asset.zip.sha256".into(),
            notes_url: None,
            release_notes: None,
            is_zip: true,
            is_prerelease: true,
        })
    }

    #[test]
    fn ota_apply_selects_apply_both_when_local_and_both_ready_or_one_ready_one_available() {
        let g_ready = ready(AssetFamily::Gui);
        let gw_ready = ready(AssetFamily::Gateway);
        let avail = available();

        assert!(matches!(
            select_ota_apply_command(None, true, Some(&g_ready), Some(&gw_ready)),
            Command::OtaApplyBoth
        ));
        assert!(matches!(
            select_ota_apply_command(None, true, Some(&g_ready), Some(&avail)),
            Command::OtaApplyBoth
        ));
        assert!(matches!(
            select_ota_apply_command(None, true, Some(&avail), Some(&gw_ready)),
            Command::OtaApplyBoth
        ));
        assert!(matches!(
            select_ota_apply_command(None, true, Some(&g_ready), Some(&UpdateState::UpToDate)),
            Command::OtaRestartGui
        ));
        assert!(matches!(
            select_ota_apply_command(None, false, Some(&g_ready), Some(&avail)),
            Command::OtaRestartGui
        ));
    }

    #[test]
    fn validate_assistants_access_enforces_local_workspace_and_active_companion() {
        use zenpie_gui_model::plugins::{InstalledPluginRow, LocalPluginsSnapshot};
        use zenpie_gui_model::session::InstanceConnectionState;

        let mut live = Live::default();
        live.service = InstanceConnectionState::Running;
        let status_req = serde_json::json!({"action": "status"});
        let sessions_req = serde_json::json!({"action": "start", "kind": "sessions"});
        let browser_req = serde_json::json!({"action": "pair", "kind": "browser"});
        let missing_kind_req = serde_json::json!({"action": "start"});

        // No active companion plugins yet.
        assert_eq!(
            validate_assistants_access(&live, &status_req),
            Err("pluginInactive".into())
        );

        live.receive(Update::LocalPlugins(LocalPluginsSnapshot {
            installed: vec![InstalledPluginRow {
                id: "tools-sessions".into(),
                name: "Sessions".into(),
                version: "0.0.2".into(),
                kind: "wasm".into(),
                slots: vec!["tools".into()],
                host: PluginHost::Gateway,
                source: "official".into(),
                enabled: true,
                active: true,
                state_label: String::new(),
                sha256: None,
                update: None,
                can_rollback: false,
                pinned: false,
                pending_reasons: Vec::new(),
                capabilities: Default::default(),
            }],
            update_count: 0,
            icons: Default::default(),
            descriptions: Default::default(),
        }));

        assert_eq!(validate_assistants_access(&live, &status_req), Ok(()));
        assert_eq!(validate_assistants_access(&live, &sessions_req), Ok(()));
        assert_eq!(
            validate_assistants_access(&live, &browser_req),
            Err("pluginInactive".into())
        );
        assert_eq!(
            validate_assistants_access(&live, &missing_kind_req),
            Err("pluginInactive".into())
        );

        live.workspace_active = WorkspaceTarget::Remote("remote-1".into());
        assert_eq!(
            validate_assistants_access(&live, &status_req),
            Err("localOnly".into())
        );
        assert_eq!(
            validate_assistants_access(&live, &sessions_req),
            Err("localOnly".into())
        );
    }
}
