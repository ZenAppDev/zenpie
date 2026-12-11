//! 模型页帧同步弹簧动画、事件亮起褪色时钟与仓库状态同步。

use std::collections::BTreeSet;
use std::time::Instant;

use gpui_kit::{App, Context, Entity, Window};

use crate::orrery::spring::VernierSpring;
use crate::ui::state::{DesktopStore, EVENT_LIT_DURATION_MS};

use super::ModelsView;
use super::quota::{PoolQuotaDisplay, derive_pool_quota};

/// 单帧步进最大 `dt`（秒），防止窗口长期切到后台恢复后弹簧瞬跳。
const MAX_FRAME_DT_SECS: f64 = 0.05;

impl ModelsView {
    pub(super) fn sync_from_store(&mut self, store: &Entity<DesktopStore>, cx: &mut Context<Self>) {
        let reduced_motion = cx.reduce_motion();
        let now = Instant::now();

        let (drawer_pool, toast_id, is_demo, lit_keys, quota_targets) = {
            let model = store.read(cx).model();
            let now_ms = model.now_ms();
            let mut lit = Vec::new();
            for key in ["quotas", "models"] {
                if model.is_event_lit(key, now_ms) {
                    lit.push(key.to_string());
                }
            }
            let mut targets = Vec::new();
            for pool in model.keypools() {
                let qk = format!("quota:{}", pool.pool);
                if model.is_event_lit(&qk, now_ms) {
                    lit.push(qk);
                }
                let pk = format!("provider:{}", pool.pool);
                if model.is_event_lit(&pk, now_ms) {
                    lit.push(pk);
                }
                if let PoolQuotaDisplay::Ok { remaining_pct, .. } = derive_pool_quota(model, pool) {
                    targets.push((pool.pool.clone(), remaining_pct));
                }
            }
            (
                model.models_drawer_pool.clone(),
                model.toast.as_ref().map(|t| t.id),
                model.is_demo(),
                lit,
                targets,
            )
        };

        // 1. 同步抽屉状态（退场由 `base::Presence` 原生驱动，零后台定时任务）
        if drawer_pool != self.last_open_drawer_pool {
            self.clear_remove_provider_arm();
            if let Some(ref next_open) = drawer_pool {
                self.last_open_drawer_pool = Some(next_open.clone());
            }
        }

        if let Some(pool) = drawer_pool {
            self.selected_pool = Some(pool);
        } else {
            self.ensure_valid_selection(cx);
        }

        // 2. 更新各池 VernierSpring 目标值（新池直接初始化，已有池按真实读数变化平滑追赶）
        let active_ids: BTreeSet<String> = quota_targets.iter().map(|(id, _)| id.clone()).collect();
        self.quota_springs.retain(|id, _| active_ids.contains(id));
        for (pool_id, target_pct) in quota_targets {
            match self.quota_springs.get_mut(&pool_id) {
                Some(spring) => {
                    if (spring.target() - target_pct).abs() > 1e-3 {
                        spring.set_target(target_pct, reduced_motion);
                    } else if reduced_motion && !spring.is_settled() {
                        spring.snap_to(target_pct);
                    }
                }
                None => {
                    self.quota_springs
                        .insert(pool_id, VernierSpring::new(target_pct));
                }
            }
        }

        // 3. 记录 --demo 模式下新触发的 event_lit 壁钟起点，确保 1.4s 平滑褪色同样生效
        let toast_bumped = toast_id != self.last_observed_toast_id;
        self.last_observed_toast_id = toast_id;
        if is_demo && !reduced_motion {
            for key in lit_keys {
                if toast_bumped || !self.demo_lit_wall_starts.contains_key(&key) {
                    self.demo_lit_wall_starts.insert(key, now);
                }
            }
        }
    }

    pub(super) fn trigger_local_lit(&mut self, key: &str, cx: &mut Context<Self>) {
        if !cx.reduce_motion() {
            self.local_lit_starts
                .insert(key.to_string(), Instant::now());
        }
    }

    pub(super) fn restart_store_lit_in_demo(&mut self, keys: &[String], cx: &mut Context<Self>) {
        if cx.reduce_motion() {
            return;
        }
        let now = Instant::now();
        for key in keys {
            self.demo_lit_wall_starts.insert(key.clone(), now);
        }
        cx.notify();
    }

    /// 计算指定业务键当前的 `live` 亮起强度（`1.0 -> 0.0`），统一复用 `DesktopModel::event_lit_intensity`。
    pub(super) fn watched_lit_intensity(&self, key: &str, cx: &App) -> f32 {
        let model = self.store.read(cx).model();
        let store_intensity = if model.is_demo() {
            if let Some(started) = self.demo_lit_wall_starts.get(key) {
                let elapsed = started.elapsed().as_millis() as u64;
                let effective_now = model.now_ms().saturating_add(elapsed);
                model.event_lit_intensity(key, effective_now)
            } else {
                0.0
            }
        } else {
            model.event_lit_intensity(key, model.now_ms())
        };

        let local_intensity = self.local_lit_starts.get(key).map_or(0.0, |started| {
            let elapsed = started.elapsed().as_millis() as u64;
            if elapsed >= EVENT_LIT_DURATION_MS {
                0.0
            } else {
                1.0 - (elapsed as f32 / EVENT_LIT_DURATION_MS as f32)
            }
        });

        store_intensity.max(local_intensity)
    }

    fn needs_animation_tick(&self, cx: &App) -> bool {
        if cx.reduce_motion() {
            return false;
        }
        if self.quota_springs.values().any(|s| !s.is_settled()) {
            return true;
        }
        if self
            .local_lit_starts
            .values()
            .any(|started| (started.elapsed().as_millis() as u64) < EVENT_LIT_DURATION_MS)
        {
            return true;
        }
        let model = self.store.read(cx).model();
        if model.is_demo() {
            if self.demo_lit_wall_starts.iter().any(|(k, started)| {
                let effective_now = model
                    .now_ms()
                    .saturating_add(started.elapsed().as_millis() as u64);
                model.event_lit_intensity(k, effective_now) > 0.0
            }) {
                return true;
            }
        } else {
            let now_ms = model.now_ms();
            if model.event_lit_intensity("quotas", now_ms) > 0.0
                || model.event_lit_intensity("models", now_ms) > 0.0
                || model.keypools().iter().any(|p| {
                    model.event_lit_intensity(&format!("quota:{}", p.pool), now_ms) > 0.0
                        || model.event_lit_intensity(&format!("provider:{}", p.pool), now_ms) > 0.0
                })
            {
                return true;
            }
        }
        false
    }

    /// 帧同步推进配额游标弹簧与 1.4s 事件亮起褪色：仅在有活跃动画时请求下一帧，空闲态零后台定时任务。
    pub(super) fn step_animations_for_frame(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if cx.reduce_motion() {
            for spring in self.quota_springs.values_mut() {
                if !spring.is_settled() {
                    let target = spring.target();
                    spring.snap_to(target);
                }
            }
            self.local_lit_starts.clear();
            self.demo_lit_wall_starts.clear();
            self.last_animation_tick = None;
            return;
        }

        if !self.needs_animation_tick(cx) {
            self.last_animation_tick = None;
            return;
        }

        let now = Instant::now();
        if let Some(prev) = self.last_animation_tick {
            let dt_secs = now
                .saturating_duration_since(prev)
                .as_secs_f64()
                .min(MAX_FRAME_DT_SECS);
            for spring in self.quota_springs.values_mut() {
                if !spring.is_settled() {
                    spring.step(dt_secs, false);
                }
            }
        }
        self.last_animation_tick = Some(now);

        self.local_lit_starts
            .retain(|_, started| (started.elapsed().as_millis() as u64) < EVENT_LIT_DURATION_MS);
        let is_demo = self.store.read(cx).model().is_demo();
        if is_demo {
            let model = self.store.read(cx).model();
            self.demo_lit_wall_starts.retain(|k, started| {
                let effective_now = model
                    .now_ms()
                    .saturating_add(started.elapsed().as_millis() as u64);
                model.event_lit_intensity(k, effective_now) > 0.0
            });
        }

        if self.needs_animation_tick(cx) {
            window.request_animation_frame();
        } else {
            self.last_animation_tick = None;
        }
    }
}
