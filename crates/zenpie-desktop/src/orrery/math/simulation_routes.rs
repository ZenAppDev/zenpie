//! 在途路由发射、弓形波与有向点阵涟漪步进逻辑。

use super::constants::{
    BOW_WAVE_INTERVAL_SECS, BOW_WAVE_SPEED_MULTIPLIER, ROUTE_MODEL_EXPANDED_SECS,
    ROUTE_MODEL_OPERATIONAL_SECS, ROUTE_TOOL_SECS,
};
use super::frame::{RoutePhase, RouteRequest};
use super::primitives::Vec2;
use super::routing::{DirectionalRipple, build_and_time_route_path, sample_route_at};
use super::simulation::{ActiveRouteState, FrameGeometry, OrrerySimulation};

impl OrrerySimulation {
    pub(super) fn spawn_route_now(&mut self, request: RouteRequest) {
        // 匹配 `zenpie-orrery.html:2037`：仅展开态（morph_m < 0.5）启用外环工具转移段
        let has_tool_leg = self.morph_m < 0.5
            && request
                .tool_id
                .as_ref()
                .is_some_and(|tid| self.tools.contains_key(tid));

        let total_duration = if has_tool_leg {
            ROUTE_TOOL_SECS
        } else if self.morph_m > 0.5 {
            ROUTE_MODEL_OPERATIONAL_SECS
        } else {
            ROUTE_MODEL_EXPANDED_SECS
                + (ROUTE_MODEL_OPERATIONAL_SECS - ROUTE_MODEL_EXPANDED_SECS) * self.morph_m
        };

        // 若目标含工具星点，按 `starTheta(star, T + dur)` 锁定到达时刻的预测经度。
        let (predicted_tool_longitude_rad, predicted_tool_ring) = if has_tool_leg {
            if let Some(tid) = request.tool_id.as_ref()
                && let Some(tool) = self.tools.get(tid)
            {
                let arrival_orbit_time = self.orbit_time_secs + total_duration;
                let pred_lon = tool
                    .ring
                    .tool_longitude_rad(tool.golden_index, arrival_orbit_time);
                (Some(pred_lon), Some(tool.ring))
            } else {
                (None, None)
            }
        } else {
            (None, None)
        };

        // 立即用当前几何构建并积分连续弧长轨迹，保证首帧投影即可精准定位与发出出发涟漪
        let geom = FrameGeometry::compute(
            self.last_viewport_width,
            self.morph_m,
            self.orbit_time_secs,
            self.reduced_motion,
        );
        let (_, agent_map, _) = self.project_agents(&geom);
        let (_, pool_map) = self.project_pools(&geom);

        let mut cached_agent_pos = Vec2::default();
        let mut cached_pool_pos = Vec2::default();
        let path = if let (Some(agent), Some(pool)) = (
            agent_map.get(&request.agent_id),
            pool_map.get(&request.pool_id),
        ) {
            cached_agent_pos = agent.position;
            cached_pool_pos = pool.position;
            let tool_target = if has_tool_leg {
                predicted_tool_ring.zip(predicted_tool_longitude_rad)
            } else {
                None
            };
            Some(build_and_time_route_path(
                &geom,
                agent,
                pool,
                tool_target,
                total_duration,
            ))
        } else {
            None
        };

        self.active_routes.push(ActiveRouteState {
            request,
            elapsed: 0.0,
            total_duration,
            has_tool_leg,
            predicted_tool_longitude_rad,
            predicted_tool_ring,
            path,
            cached_width_px: geom.width.round() as i32,
            cached_morph_milli: (geom.morph_m * 1000.0).round() as i32,
            cached_agent_pos,
            cached_pool_pos,
            emitted_departure_wave: false,
            emitted_core_exit_wave: false,
            emitted_pool_hit: false,
            emitted_arrival_wave: false,
            next_bow_emit_secs: 0.0,
        });
    }

    pub(super) fn step_routes_and_ripples(&mut self, dt: f64) {
        // 先老化现有涟漪并移除过期项
        for ripple in &mut self.ripples {
            ripple.age_secs += dt;
        }
        self.ripples.retain(|r| r.age_secs < r.lifetime_secs);

        // 操作态（morph_m >= 0.5）抑制外环工具转移段，防止收起过程悬空
        if self.morph_m >= 0.5 {
            self.active_routes.retain(|r| !r.has_tool_leg);
        }

        if self.active_routes.is_empty() {
            return;
        }

        // 先计算一次当前节点几何，确保弓形波和冲量波方向严格对应实时连续弧长轨迹。
        let geom = FrameGeometry::compute(
            self.last_viewport_width,
            self.morph_m,
            self.orbit_time_secs,
            self.reduced_motion,
        );
        let (_, agent_map, _) = self.project_agents(&geom);
        let (_, pool_map) = self.project_pools(&geom);

        let width_px = geom.width.round() as i32;
        let morph_milli = (geom.morph_m * 1000.0).round() as i32;
        let quiet = if geom.morph_m > 0.5 { 0.45 } else { 1.0 };

        let mut new_ripples = Vec::new();
        let mut starburst_tools = Vec::new();
        let mut arrived_pools = Vec::new();

        for route in &mut self.active_routes {
            route.elapsed += dt;
            let Some(agent) = agent_map.get(&route.request.agent_id) else {
                continue;
            };
            let Some(pool) = pool_map.get(&route.request.pool_id) else {
                continue;
            };

            // 视口宽度、姿态 morph_m 或端点因 300ms 重排发生位移时，无缝重采样连续轨迹（绝不脱锚）
            let needs_rebuild = route.path.is_none()
                || route.cached_width_px != width_px
                || route.cached_morph_milli != morph_milli
                || route.cached_agent_pos.distance(agent.position) > 1.0
                || route.cached_pool_pos.distance(pool.position) > 1.0;
            if needs_rebuild {
                let tool_target = if route.has_tool_leg && geom.morph_m < 0.5 {
                    route
                        .predicted_tool_ring
                        .zip(route.predicted_tool_longitude_rad)
                } else {
                    None
                };
                route.path = Some(build_and_time_route_path(
                    &geom,
                    agent,
                    pool,
                    tool_target,
                    route.total_duration,
                ));
                route.cached_width_px = width_px;
                route.cached_morph_milli = morph_milli;
                route.cached_agent_pos = agent.position;
                route.cached_pool_pos = pool.position;
            }

            let Some(path) = route.path.as_ref() else {
                continue;
            };

            // 1. 出发有向弧形波（`dir: [hx, hy], lobe: 2`）
            if !route.emitted_departure_wave {
                route.emitted_departure_wave = true;
                let p0 = path.samples[0];
                new_ripples.push(DirectionalRipple {
                    origin: Vec2::new(p0.x, p0.y),
                    direction: Vec2::new(p0.hx, p0.hy).normalized_or(Vec2::new(1.0, 0.0)),
                    age_secs: 0.0,
                    lifetime_secs: 0.85,
                    speed_px_per_sec: 150.0,
                    amplitude: 0.95 * quiet,
                    width_px: 16.0,
                    has_back_rebound: false,
                    status: route.request.status,
                });
            }

            // 2. 飞行途中每 72ms 发射 1.3× 弓形波（始终跑在光点前面）
            while route.elapsed >= route.next_bow_emit_secs
                && route.next_bow_emit_secs < route.total_duration
            {
                let emit_t = route.next_bow_emit_secs;
                let q = sample_route_at(&path.samples, route.total_duration, emit_t);
                if q.phase != RoutePhase::CoreTraversal && emit_t > 0.040 {
                    let bow_speed =
                        (q.speed_px_per_sec * BOW_WAVE_SPEED_MULTIPLIER).clamp(150.0, 560.0);
                    let amp = 0.50 * quiet * (0.55 + q.speed_px_per_sec / 450.0).min(1.0);
                    new_ripples.push(DirectionalRipple {
                        origin: q.position,
                        direction: q.velocity_dir,
                        age_secs: (route.elapsed - emit_t).max(0.0),
                        lifetime_secs: 0.42,
                        speed_px_per_sec: bow_speed,
                        amplitude: amp,
                        width_px: 11.0,
                        has_back_rebound: false,
                        status: route.request.status,
                    });
                }
                route.next_bow_emit_secs += BOW_WAVE_INTERVAL_SECS;
            }

            // 3. 核心出口波（`tau_out`）
            if !route.emitted_core_exit_wave && route.elapsed >= path.tau_out {
                route.emitted_core_exit_wave = true;
                let p = path.samples[path.out_idx];
                new_ripples.push(DirectionalRipple {
                    origin: Vec2::new(p.x, p.y),
                    direction: Vec2::new(p.hx, p.hy).normalized_or(Vec2::new(1.0, 0.0)),
                    age_secs: 0.0,
                    lifetime_secs: 0.90,
                    speed_px_per_sec: 175.0,
                    amplitude: 0.85 * quiet,
                    width_px: 16.0,
                    has_back_rebound: false,
                    status: route.request.status,
                });
            }

            // 4. 触达/掠过密钥池（`tau_pool`）：记录行星微闪 + 惯性动量波与小回落环
            if !route.emitted_pool_hit && route.elapsed >= path.tau_pool {
                route.emitted_pool_hit = true;
                arrived_pools.push(route.request.pool_id.clone());
                let p = path.samples[path.pool_idx];
                new_ripples.push(DirectionalRipple {
                    origin: Vec2::new(p.x, p.y),
                    direction: Vec2::new(p.hx, p.hy).normalized_or(Vec2::new(1.0, 0.0)),
                    age_secs: 0.0,
                    lifetime_secs: if route.has_tool_leg { 0.70 } else { 1.05 },
                    speed_px_per_sec: 140.0,
                    amplitude: (if route.has_tool_leg { 0.45 } else { 0.85 }) * quiet,
                    width_px: 14.0,
                    has_back_rebound: !route.has_tool_leg,
                    status: route.request.status,
                });
            }

            // 5. 抵达外环工具星点（`total_duration`）：激发抵达波与 140ms+3s 衍射星芒
            if !route.emitted_arrival_wave && route.elapsed >= route.total_duration {
                route.emitted_arrival_wave = true;
                if route.has_tool_leg {
                    let p = *path.samples.last().expect("route path non-empty");
                    new_ripples.push(DirectionalRipple {
                        origin: Vec2::new(p.x, p.y),
                        direction: Vec2::new(p.hx, p.hy).normalized_or(Vec2::new(1.0, 0.0)),
                        age_secs: 0.0,
                        lifetime_secs: 1.05,
                        speed_px_per_sec: 140.0,
                        amplitude: 0.80 * quiet,
                        width_px: 16.0,
                        has_back_rebound: true,
                        status: route.request.status,
                    });
                    if let Some(tid) = route.request.tool_id.as_ref() {
                        let post_impact_age = (route.elapsed - route.total_duration).max(1e-4);
                        starburst_tools.push((tid.clone(), post_impact_age));
                    }
                }
            }
        }

        self.ripples.extend(new_ripples);
        if self.ripples.len() > 56 {
            let excess = self.ripples.len() - 56;
            self.ripples.drain(0..excess);
        }
        for pool_id in arrived_pools {
            self.pool_glints.insert(pool_id, 0.0);
        }
        for (tid, age) in starburst_tools {
            if let Some(tool) = self.tools.get_mut(&tid) {
                tool.starburst_age = Some(age);
            }
        }
        self.active_routes.retain(|r| r.elapsed < r.total_duration);
    }
}
