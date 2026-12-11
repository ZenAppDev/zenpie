//! 天体仪单帧几何投影：三环、Agent 子午弧、模型密钥池、工具星点、在途路由与 ZenPie 核心点云。

use std::collections::HashMap;
use std::f64::consts::TAU;

use super::constants::{
    HALFTONE_SEAM_WIDTH_PX, KEY_SATELLITE_MAX_PERIOD_SECS, KEY_SATELLITE_MIN_PERIOD_SECS,
    OPERATIONAL_SLAB_WIDTH_PX, PHI, POOL_LIBRATION_MAX_DEG, POOL_SPACING_DEG,
    RING_II_PARTICLE_COUNT, STARTUP_CORE_CONDENSE_SECS,
};
use super::frame::{
    DotSize, HitRegion, HitTarget, OperationalSlabGeometry, OrreryFrame, ProjectedAgent,
    ProjectedKeySatellite, ProjectedPool, ProjectedRoute, ProjectedTool, RoutePhase,
};
use super::point_cloud::{CorePointProjected, ZenPiePointCloud};
use super::primitives::{
    CubicBezier2D, Vec2, Vec3, deterministic_unit, ease_out, fnv1a_hash, smoothstep,
    snap_to_device_pixel, starburst_envelope,
};
use super::rings::{
    RingIIParticle, RingId, RingSnapshot, RingTick, detect_alignments, golden_angle_longitude_rad,
    ring_point_3d,
};
use super::routing::{build_and_time_route_path, sample_route_at};
use super::scene::NodeStatus;
use super::simulation::{
    CoreTraversalHighlight, FrameGeometry, OrrerySimulation, TrackedAgent, TrackedPool, TrackedTool,
};

impl OrrerySimulation {
    /// 计算当前帧的完整几何与交互投影快照。
    #[must_use]
    pub fn project_frame(&self, viewport_width: f64, scale_factor: f64) -> OrreryFrame {
        let width = if viewport_width.is_finite() && viewport_width > 0.0 {
            viewport_width
        } else {
            self.last_viewport_width
        };
        let geom = FrameGeometry::compute(
            width,
            self.morph_m,
            self.orbit_time_secs,
            self.reduced_motion,
        );

        let startup_progress = self.startup_progress();
        let startup_complete = self.startup_complete();
        let labels_opacity = if self.reduced_motion {
            1.0
        } else {
            ease_out(((self.startup_elapsed_secs - 1.35) / 0.45).clamp(0.0, 1.0))
        };

        // 1. 三个三维倾角同心环、精密刻度与 II 环 360 颗黄金角粒子带
        let rings = self.project_rings(&geom, scale_factor);

        // 2. 纪元对齐线（沿三维倾角环投影）
        let mut alignments = detect_alignments(self.orbit_time_secs);
        for line in &mut alignments {
            let outer_r = geom.ring_base_radius * line.outer.radius_ratio();
            let (end_pt, _, _) = ring_point_3d(
                geom.center,
                outer_r + 12.0,
                line.outer.inclination_deg(),
                line.longitude_rad,
                geom.ez,
                geom.tk,
            );
            line.start = geom.center;
            line.end = end_pt;
        }

        // 3. Agents（固定在西侧子午弧 / 操作态左侧列位，永不漂移）与西侧子午弧线
        let (agents, agent_map, west_meridian) = self.project_agents(&geom);

        // 4. 模型密钥池与 API Key 卫星（带 3D 世界坐标与活跃池标记）
        let (pools, pool_map) = self.project_pools(&geom);

        // 5. 工具星点（II/III 环黄金角排布，三维倾角投影）
        let tools = self.project_tools(&geom);

        // 6. 在途连续路由（22 段 420ms 拖尾 + 连续弧长引力井轨迹）+ 核心斜穿照明段
        let mut core_highlights = Vec::new();
        let routes = self.project_routes(&geom, &agent_map, &pool_map, &mut core_highlights);

        // 7. ZenPie 4-Path 折面点云核心（含 1.7s 开场凝聚、斜向高光带与 200ms 斜穿依次点亮）
        let core_points = self.project_core_points(&geom, scale_factor, &core_highlights);

        // 8. 命中区域（不依赖绘制对象，含核心点击切换姿态）
        let mut hit_regions = Vec::with_capacity(agents.len() + pools.len() + tools.len() + 1);
        for a in &agents {
            if a.opacity > 0.15 {
                hit_regions.push(HitRegion {
                    target: HitTarget::Agent(a.id.clone()),
                    center: a.position,
                    radius_px: 18.0,
                });
            }
        }
        for p in &pools {
            if p.opacity > 0.15 {
                hit_regions.push(HitRegion {
                    target: HitTarget::Pool(p.id.clone()),
                    center: p.position,
                    radius_px: 20.0,
                });
            }
        }
        for t in &tools {
            if t.opacity > 0.15 {
                hit_regions.push(HitRegion {
                    target: HitTarget::Tool(t.id.clone()),
                    center: t.position,
                    radius_px: 12.0,
                });
            }
        }
        hit_regions.push(HitRegion {
            target: HitTarget::Core,
            center: geom.center,
            radius_px: (30.0 * geom.core_k).max(14.0),
        });

        OrreryFrame {
            viewport_width: geom.width,
            hero_height: geom.hero_height,
            morph_m: geom.morph_m,
            tilt_deg: geom.tilt_deg,
            core_k: geom.core_k,
            ez: geom.ez,
            tk: geom.tk,
            plate_x: geom.plate_x,
            core_sway_y: geom.rot_y,
            center: geom.center,
            ring_base_radius: geom.ring_base_radius,
            core_scale_px: geom.core_scale_px,
            startup_progress,
            startup_complete,
            labels_opacity,
            operational_slab: OperationalSlabGeometry {
                solid_width_px: OPERATIONAL_SLAB_WIDTH_PX,
                halftone_seam_width_px: HALFTONE_SEAM_WIDTH_PX,
                condensation: geom.morph_m,
            },
            west_meridian,
            rings,
            alignments,
            core_points,
            agents,
            pools,
            tools,
            routes,
            hit_regions,
        }
    }

    fn project_rings(&self, geom: &FrameGeometry, scale_factor: f64) -> [RingSnapshot; 3] {
        let mut snapshots = Vec::with_capacity(3);
        for (idx, ring) in RingId::ALL.into_iter().enumerate() {
            let radius = geom.ring_base_radius * ring.radius_ratio();
            let inc_deg = ring.inclination_deg();
            let rx = radius * inc_deg.to_radians().cos();
            let ry = radius * geom.ez;
            let epoch_lon = ring.epoch_longitude_rad(self.orbit_time_secs);

            let draw_progress = if self.reduced_motion {
                1.0
            } else {
                let start = 0.05 + (idx as f64) * 0.12;
                let span = 1.35;
                ease_out(((self.startup_elapsed_secs - start) / span).clamp(0.0, 1.0))
            };

            let has_stroke = ring != RingId::RingII;
            let mut ticks = Vec::new();
            let mut particles = Vec::new();

            if has_stroke {
                // I 环 48 刻度（7.5°，每 45° 一主刻度）；III 环 72 刻度（5°，每 30° 一主刻度）
                let (tick_count, major_every, scale) = match ring {
                    RingId::RingI => (48usize, 6usize, 1.0_f64),
                    RingId::RingIII => (72usize, 6usize, 0.85_f64),
                    RingId::RingII => (0, 1, 1.0),
                };
                ticks.reserve(tick_count);
                for i in 0..tick_count {
                    let lon = (epoch_lon + TAU * (i as f64) / (tick_count as f64)).rem_euclid(TAU);
                    let is_epoch = i == 0;
                    let is_major = is_epoch || (i % major_every == 0);
                    let half_len = if is_epoch {
                        6.5 * scale
                    } else if is_major {
                        4.2 * scale
                    } else {
                        2.4 * scale
                    };
                    let (p_inner, depth, _) = ring_point_3d(
                        geom.center,
                        (radius - half_len).max(1.0),
                        inc_deg,
                        lon,
                        geom.ez,
                        geom.tk,
                    );
                    let (p_outer, _, _) = ring_point_3d(
                        geom.center,
                        radius + half_len,
                        inc_deg,
                        lon,
                        geom.ez,
                        geom.tk,
                    );
                    ticks.push(RingTick {
                        longitude_rad: lon,
                        is_epoch,
                        is_major,
                        inner_point: p_inner,
                        outer_point: p_outer,
                        depth,
                    });
                }
            } else {
                // II 环不画线：纪元短标 + 360 颗按黄金角排布的粒子带（+10° 倾角）
                let (epoch_p_in, depth, _) = ring_point_3d(
                    geom.center,
                    (radius - 6.0).max(1.0),
                    inc_deg,
                    epoch_lon,
                    geom.ez,
                    geom.tk,
                );
                let (epoch_p_out, _, _) = ring_point_3d(
                    geom.center,
                    radius + 6.0,
                    inc_deg,
                    epoch_lon,
                    geom.ez,
                    geom.tk,
                );
                ticks.push(RingTick {
                    longitude_rad: epoch_lon,
                    is_epoch: true,
                    is_major: true,
                    inner_point: epoch_p_in,
                    outer_point: epoch_p_out,
                    depth,
                });

                particles.reserve(RING_II_PARTICLE_COUNT);
                for i in 0..RING_II_PARTICLE_COUNT {
                    let base_lon = golden_angle_longitude_rad(i);
                    let lon = (base_lon + epoch_lon).rem_euclid(TAU);
                    let f = ((i as f64) * PHI).fract();
                    let radial_jitter = (f - 0.5) * 7.0;
                    let (raw, p_depth, _) = ring_point_3d(
                        geom.center,
                        radius + radial_jitter,
                        inc_deg,
                        lon,
                        geom.ez,
                        geom.tk,
                    );
                    let pos = Vec2::new(
                        snap_to_device_pixel(raw.x, scale_factor),
                        snap_to_device_pixel(raw.y, scale_factor),
                    );
                    let size = if i % 11 == 0 {
                        DotSize::Px1_5
                    } else {
                        DotSize::Px1
                    };
                    particles.push(RingIIParticle {
                        index: i,
                        longitude_rad: lon,
                        position: pos,
                        depth: p_depth,
                        size,
                    });
                }
            }

            snapshots.push(RingSnapshot {
                id: ring,
                radius,
                inclination_deg: inc_deg,
                radius_x: rx,
                radius_y: ry,
                epoch_longitude_rad: epoch_lon,
                draw_progress,
                has_stroke,
                ticks,
                particles,
            });
        }

        let mut iter = snapshots.into_iter();
        let r1 = iter.next().expect("RingId::ALL has 3 elements (RingI)");
        let r2 = iter.next().expect("RingId::ALL has 3 elements (RingII)");
        let r3 = iter.next().expect("RingId::ALL has 3 elements (RingIII)");
        [r1, r2, r3]
    }

    pub(super) fn project_agents(
        &self,
        geom: &FrameGeometry,
    ) -> (
        Vec<ProjectedAgent>,
        HashMap<String, ProjectedAgent>,
        Vec<Vec2>,
    ) {
        let mut ordered: Vec<&TrackedAgent> = self.agents.values().collect();
        ordered.sort_by_key(|a| (a.order_rank, a.id.as_str()));

        let active_count = ordered.iter().filter(|a| !a.fading_out).count().max(1);
        let mut list = Vec::with_capacity(ordered.len());
        let mut map = HashMap::with_capacity(ordered.len());

        // 展开态西侧子午弧几何；操作态紧贴半色调过渡带右侧的整洁竖列（并保证上下 >= 8px 安全边距）。
        let rx_w = (geom.width * 0.270)
            .min(346.0)
            .min(geom.center.x - 108.0)
            .max(geom.ring_base_radius * 1.35)
            .max(96.0);
        let ry_w = 128.0_f64;
        let operational_x = (OPERATIONAL_SLAB_WIDTH_PX + HALFTONE_SEAM_WIDTH_PX + 32.0)
            .min(geom.center.x - 76.0)
            .max(OPERATIONAL_SLAB_WIDTH_PX + 108.0);

        // 操作态行中心 y 严格约束在 [14px, hero_height - 14px] 内，保证 11px 文字距顶/底边框 >= 8px
        let op_half_span = (geom.hero_height * 0.5 - 14.0).max(10.0);
        let op_step = if active_count <= 1 {
            0.0
        } else {
            ((op_half_span * 2.0) / ((active_count - 1) as f64)).min(13.5)
        };

        for agent in ordered {
            let centered_slot = agent.slot_pos - 0.5 * ((active_count - 1) as f64);

            // 展开态西侧子午弧（对称展开，14°/槽，上限 ±40°）
            let arc_step_deg = if active_count <= 5 {
                14.0
            } else {
                80.0 / ((active_count - 1) as f64)
            };
            let arc_rad = (180.0 - centered_slot * arc_step_deg).to_radians();
            let expanded_pos = Vec2::new(
                geom.center.x + rx_w * arc_rad.cos(),
                geom.center.y + ry_w * arc_rad.sin(),
            );

            let op_y = (geom.center.y + centered_slot * op_step)
                .clamp(14.0, (geom.hero_height - 14.0).max(14.0));
            let operational_pos = Vec2::new(operational_x, op_y);

            let position = expanded_pos.lerp(operational_pos, geom.morph_m);

            let entry_local = ZenPiePointCloud::entry_anchor_local(agent.slot_pos, active_count);
            let (conduit_entry, _) = ZenPiePointCloud::project_local(
                entry_local,
                geom.center,
                geom.core_scale_px,
                geom.rot_y,
                geom.rot_x,
            );
            let conduit_curve = CubicBezier2D::horizontal_conduit(position, conduit_entry);
            let status = self
                .agent_statuses
                .get(&agent.id)
                .copied()
                .unwrap_or(NodeStatus::Neutral);

            let projected = ProjectedAgent {
                id: agent.id.clone(),
                label: agent.label.clone(),
                selected: agent.selected,
                status,
                position,
                conduit_entry,
                conduit_curve,
                opacity: agent.opacity,
            };
            map.insert(projected.id.clone(), projected.clone());
            list.push(projected);
        }

        // 西侧子午弧线（138°..=222°，每 3° 采样，随 m 线性收拢为竖线段）
        let mut west_meridian = Vec::with_capacity(29);
        let mut deg = 138.0_f64;
        while deg <= 222.0 + 1e-6 {
            let rad = deg.to_radians();
            let e = Vec2::new(
                geom.center.x + rx_w * rad.cos(),
                geom.center.y + ry_w * rad.sin(),
            );
            let c = Vec2::new(operational_x, geom.center.y + ((deg - 180.0) / 42.0) * 30.0);
            west_meridian.push(e.lerp(c, geom.morph_m));
            deg += 3.0;
        }

        (list, map, west_meridian)
    }

    pub(super) fn project_pools(
        &self,
        geom: &FrameGeometry,
    ) -> (Vec<ProjectedPool>, HashMap<String, ProjectedPool>) {
        let mut ordered: Vec<&TrackedPool> = self.pools.values().collect();
        ordered.sort_by_key(|p| (p.order_rank, p.id.as_str()));

        let active_count = ordered.iter().filter(|p| !p.fading_out).count().max(1);
        let mut list = Vec::with_capacity(ordered.len());
        let mut map = HashMap::with_capacity(ordered.len());

        // 找出当前悬停（优先）或选中 Agent 正在使用的主密钥池（用于强调 Agent → Core → Pool 脊梁线）
        let primary_active_pool: Option<&str> = self
            .hovered_agent_id
            .as_deref()
            .and_then(|id| self.agents.get(id).filter(|a| !a.fading_out))
            .or_else(|| self.agents.values().find(|a| a.selected && !a.fading_out))
            .or_else(|| self.agents.values().find(|a| !a.fading_out))
            .and_then(|a| a.pool_ids.first().map(String::as_str));

        let r1 = geom.ring_base_radius * RingId::RingI.radius_ratio();
        let inc1 = RingId::RingI.inclination_deg();
        // 操作态密钥池铺展到 W - 186px，使导出导管横跨整条 86px 操作栏
        let operational_x = (geom.width - 186.0)
            .max(geom.center.x + 110.0)
            .min(geom.width - 96.0);

        let op_half_span = (geom.hero_height * 0.5 - 14.0).max(10.0);
        let op_step = if active_count <= 1 {
            0.0
        } else {
            ((op_half_span * 2.0) / ((active_count - 1) as f64)).min(17.5)
        };

        for (pool_idx, pool) in ordered.into_iter().enumerate() {
            let centered_slot = pool.slot_pos - 0.5 * ((active_count - 1) as f64);
            // I 环东侧以 36° 等距排布
            let base_lon_deg = centered_slot * POOL_SPACING_DEG;
            // 仅作 ≤ ±1.6° 的微幅天平动，绝不漂移
            let libration_deg = if self.reduced_motion {
                0.0
            } else {
                let lib_period = 37.0 + (pool_idx as f64) * 7.0;
                POOL_LIBRATION_MAX_DEG
                    * (TAU * self.orbit_time_secs / lib_period + pool.libration_phase).sin()
            };
            let lon_rad = (base_lon_deg + libration_deg).to_radians();
            let (expanded_pos, _, world_pos) =
                ring_point_3d(geom.center, r1, inc1, lon_rad, geom.ez, geom.tk);

            let op_y = (geom.center.y + centered_slot * op_step)
                .clamp(14.0, (geom.hero_height - 14.0).max(14.0));
            let operational_pos = Vec2::new(operational_x, op_y);
            let position = expanded_pos.lerp(operational_pos, geom.morph_m);

            let light_dir_to_core = (geom.center - position).normalized_or(Vec2::new(-1.0, 0.0));
            let is_active = primary_active_pool == Some(pool.id.as_str());
            let glint = self
                .pool_glints
                .get(&pool.id)
                .map_or(0.0, |age| (-age * 4.0).exp());

            let exit_local = ZenPiePointCloud::exit_anchor_local(pool.slot_pos, active_count);
            let (conduit_exit, _) = ZenPiePointCloud::project_local(
                exit_local,
                geom.center,
                geom.core_scale_px,
                geom.rot_y,
                geom.rot_x,
            );
            let conduit_curve = CubicBezier2D::horizontal_conduit(conduit_exit, position);

            // 仅启用中的 API Key 显示为绕池卫星（周期 11..=19s，含前后深度用于行星遮挡排序）
            let sat_count = pool.satellite_keys.len();
            let mut satellites = Vec::with_capacity(sat_count);
            let rm = if is_active { 11.0 } else { 9.5 };
            for (k_idx, key) in pool.satellite_keys.iter().enumerate() {
                let hash = fnv1a_hash(&key.id);
                let period = KEY_SATELLITE_MIN_PERIOD_SECS
                    + (KEY_SATELLITE_MAX_PERIOD_SECS - KEY_SATELLITE_MIN_PERIOD_SECS)
                        * deterministic_unit(hash, 7);
                let initial_phase = if sat_count > 0 {
                    TAU * (k_idx as f64) / (sat_count as f64)
                } else {
                    0.0
                };
                let phase = (initial_phase + TAU * self.orbit_time_secs / period).rem_euclid(TAU);
                let (sp, cp) = phase.sin_cos();
                let sat_pos = Vec2::new(
                    position.x + rm * cp,
                    position.y + rm * sp * geom.ez * 0.9 - rm * cp * 0.12,
                );
                satellites.push(ProjectedKeySatellite {
                    id: key.id.clone(),
                    status: key.status,
                    position: sat_pos,
                    depth: sp,
                    orbit_period_secs: period,
                    phase_rad: phase,
                });
            }

            let projected = ProjectedPool {
                id: pool.id.clone(),
                label: pool.label.clone(),
                status: pool.status,
                is_active,
                base_longitude_rad: base_lon_deg.to_radians(),
                libration_deg,
                position,
                world_pos,
                light_dir_to_core,
                conduit_exit,
                conduit_curve,
                available_keys: pool.available_keys,
                total_keys: pool.total_keys,
                satellites,
                glint,
                opacity: pool.opacity,
            };
            map.insert(projected.id.clone(), projected.clone());
            list.push(projected);
        }

        (list, map)
    }

    fn project_tools(&self, geom: &FrameGeometry) -> Vec<ProjectedTool> {
        let mut ordered: Vec<&TrackedTool> = self.tools.values().collect();
        ordered.sort_by_key(|t| (t.ring, t.golden_index));

        let mut list = Vec::with_capacity(ordered.len());

        for tool in ordered {
            // 1:1 对齐 HTML 原型 `starTheta`：`base_deg + golden_index * GOLDEN_ANGLE + w * T`
            let lon = tool
                .ring
                .tool_longitude_rad(tool.golden_index, self.orbit_time_secs);
            let r = geom.ring_base_radius * tool.ring.radius_ratio();
            let (position, depth, _) = ring_point_3d(
                geom.center,
                r,
                tool.ring.inclination_deg(),
                lon,
                geom.ez,
                geom.tk,
            );
            let starburst_intensity = tool.starburst_age.map_or(0.0, starburst_envelope);

            list.push(ProjectedTool {
                id: tool.id.clone(),
                label: tool.label.clone(),
                kind: tool.kind,
                ring: tool.ring,
                golden_index: tool.golden_index,
                longitude_rad: lon,
                position,
                depth,
                starburst_intensity,
                opacity: tool.opacity,
            });
        }

        list
    }

    fn project_routes(
        &self,
        geom: &FrameGeometry,
        agent_map: &HashMap<String, ProjectedAgent>,
        pool_map: &HashMap<String, ProjectedPool>,
        core_highlights: &mut Vec<CoreTraversalHighlight>,
    ) -> Vec<ProjectedRoute> {
        const TRAIL_SEGMENTS: usize = 22;
        const TRAIL_STEP_SECS: f64 = 0.019; // 22 * 19ms ≈ 418ms 彗尾

        let width_px = geom.width.round() as i32;
        let morph_milli = (geom.morph_m * 1000.0).round() as i32;
        let mut out = Vec::with_capacity(self.active_routes.len());
        for route in &self.active_routes {
            let Some(agent) = agent_map.get(&route.request.agent_id) else {
                continue;
            };
            let Some(pool) = pool_map.get(&route.request.pool_id) else {
                continue;
            };

            // 视口尺寸/姿态未变时零拷贝复用缓存路径；resize/morph 首帧即无缝重投影，绝不脱锚
            let temp_path;
            let cache_valid = route.path.is_some()
                && route.cached_width_px == width_px
                && route.cached_morph_milli == morph_milli
                && route.cached_agent_pos.distance(agent.position) <= 1.0
                && route.cached_pool_pos.distance(pool.position) <= 1.0;
            let path = if cache_valid {
                route.path.as_ref().expect("checked cache_valid")
            } else {
                let tool_target = if route.has_tool_leg && geom.morph_m < 0.5 {
                    route
                        .predicted_tool_ring
                        .zip(route.predicted_tool_longitude_rad)
                } else {
                    None
                };
                temp_path =
                    build_and_time_route_path(geom, agent, pool, tool_target, route.total_duration);
                &temp_path
            };

            let eval = sample_route_at(&path.samples, route.total_duration, route.elapsed);

            let t_in = path.tau_in;
            let t_out = path.tau_out;
            let dwell_span = (t_out - t_in).max(1e-4);
            if route.elapsed >= t_in - 0.02 && route.elapsed <= t_out + 0.14 {
                let seg_t = ((route.elapsed - t_in) / dwell_span).clamp(0.0, 1.0);
                core_highlights.push(CoreTraversalHighlight {
                    entry: agent.conduit_entry,
                    exit: pool.conduit_exit,
                    progress: seg_t,
                    status: route.request.status,
                });
            }

            // 22 段 420ms 彗尾采样（新 → 旧），O(log N) 二分查询，核心内部隐藏，外环后半球衰减 0.5
            let mut trail = Vec::with_capacity(TRAIL_SEGMENTS + 1);
            let mut trail_vis = Vec::with_capacity(TRAIL_SEGMENTS + 1);
            for k in 0..=TRAIL_SEGMENTS {
                let sample_t = (route.elapsed - (k as f64) * TRAIL_STEP_SECS).max(0.0);
                let sample = sample_route_at(&path.samples, route.total_duration, sample_t);
                let vis = if sample.phase == RoutePhase::CoreTraversal {
                    0.0
                } else if sample.phase == RoutePhase::SpiralToTool && !sample.front {
                    0.5
                } else {
                    1.0
                };
                trail.push(sample.position);
                trail_vis.push(vis);
            }

            let predicted_tool_intercept = route
                .predicted_tool_longitude_rad
                .zip(route.predicted_tool_ring)
                .map(|(lon, ring)| {
                    let r = geom.ring_base_radius * ring.radius_ratio();
                    ring_point_3d(
                        geom.center,
                        r,
                        ring.inclination_deg(),
                        lon,
                        geom.ez,
                        geom.tk,
                    )
                    .0
                });

            // 若指向外环工具且临近/处于转移阶段，直接复用已采样的 110 点三维等角转移螺线（零重复三角计算）
            let t_pool = path.tau_pool;
            let has_spiral_samples = path.samples.len() > path.pool_idx + 1;
            let (spiral_path, spiral_opacity) =
                if route.has_tool_leg && has_spiral_samples && route.elapsed > t_pool - 0.30 {
                    let fade_in = smoothstep(t_pool - 0.30, t_pool + 0.10, route.elapsed);
                    let fade_out = if route.elapsed > route.total_duration {
                        (1.0 - (route.elapsed - route.total_duration) / 0.40).clamp(0.0, 1.0)
                    } else {
                        1.0
                    };
                    let opacity = fade_in.min(fade_out);
                    let path_pts: Vec<(Vec2, bool)> = path.samples[path.pool_idx..]
                        .iter()
                        .map(|s| (Vec2::new(s.x, s.y), s.front))
                        .collect();
                    (path_pts, opacity)
                } else {
                    (Vec::new(), 0.0)
                };

            out.push(ProjectedRoute {
                id: route.request.id,
                agent_id: route.request.agent_id.clone(),
                pool_id: route.request.pool_id.clone(),
                tool_id: route.request.tool_id.clone(),
                status: route.request.status,
                phase: eval.phase,
                progress: (route.elapsed / route.total_duration).clamp(0.0, 1.0),
                head_position: eval.position,
                head_inside_core: eval.phase == RoutePhase::CoreTraversal,
                head_front: eval.front,
                velocity_dir: eval.velocity_dir,
                trail,
                trail_vis,
                predicted_tool_intercept,
                spiral_path,
                spiral_opacity,
            });
        }
        out
    }

    fn project_core_points(
        &self,
        geom: &FrameGeometry,
        scale_factor: f64,
        highlights: &[CoreTraversalHighlight],
    ) -> Vec<CorePointProjected> {
        let mut out = Vec::with_capacity(self.core_cloud.samples().len());
        let condense_norm = if self.reduced_motion {
            1.0
        } else {
            (self.startup_elapsed_secs / STARTUP_CORE_CONDENSE_SECS).clamp(0.0, 1.0)
        };
        let band0 = geom.rot_y * 1.4;
        let dot_base = (1.25 * geom.core_k + 0.12).max(0.70);
        let core_center = Vec2::new(geom.center.x, geom.center.y - 2.0 * geom.core_k);

        for sample in self.core_cloud.samples() {
            let local_t = if self.reduced_motion {
                1.0
            } else {
                let span = (1.0 - sample.condense_delay).max(0.15);
                ease_out(((condense_norm - sample.condense_delay) / span).clamp(0.0, 1.0))
            };

            let scattered = Vec3::new(
                sample.local.x + sample.scatter_offset.x * (1.0 - local_t),
                sample.local.y + sample.scatter_offset.y * (1.0 - local_t),
                sample.local.z * local_t,
            );
            let (raw_pos, depth) = ZenPiePointCloud::project_local(
                scattered,
                core_center,
                geom.core_scale_px,
                geom.rot_y,
                geom.rot_x,
            );
            let pos = Vec2::new(
                snap_to_device_pixel(raw_pos.x, scale_factor),
                snap_to_device_pixel(raw_pos.y, scale_factor),
            );

            // 检查是否被正在斜穿标志的请求波前点亮
            let mut illumination = 0.0_f64;
            let mut tint = NodeStatus::Live;
            let sigma2 = 2.0 * 25.0 * geom.core_k * geom.core_k;
            for h in highlights {
                let seg = h.exit - h.entry;
                for j in 0..4 {
                    let p_t = (h.progress - (j as f64) * 0.18).clamp(0.0, 1.0);
                    let probe = h.entry + seg.scale(p_t);
                    let dx = pos.x - probe.x;
                    let dy = pos.y - probe.y;
                    let w = 1.0 - (j as f64) * 0.22;
                    let e = (-(dx * dx + dy * dy) / sigma2.max(4.0)).exp() * w;
                    if e > illumination {
                        illumination = e;
                        tint = h.status;
                    }
                }
            }

            // 2 暗折面 @ 0.46 alpha vs 2 实折面 @ 0.96 alpha + 随三维摆动滑动的对角高光带
            let base_facet = if sample.dim { 0.46 } else { 0.96 };
            let mut alpha = base_facet * (0.55 + 0.45 * sample.coverage);
            let band = ((pos.x - core_center.x) + (pos.y - core_center.y) * 0.6)
                / (40.0 * geom.core_k.max(0.2))
                - band0;
            let sheen = 0.28 * (-(band * band) / 0.05).exp() * (if sample.dim { 0.6 } else { 1.0 });
            alpha += sheen;
            if illumination > 0.02 {
                alpha += 0.6 * illumination;
            }
            let intro_alpha = smoothstep(0.0, 0.25, local_t);
            alpha *= (0.88 + 0.12 * depth.clamp(-1.0, 1.0)) * intro_alpha;

            let render_size_px = dot_base * (0.7 + 0.3 * sample.coverage);
            let size = if illumination > 0.35 {
                DotSize::Px2
            } else if render_size_px >= 1.25 {
                DotSize::Px1_5
            } else {
                DotSize::Px1
            };

            out.push(CorePointProjected {
                position: pos,
                depth,
                alpha: alpha.clamp(0.0, 1.0),
                illumination,
                tint,
                dim: sample.dim,
                render_size_px,
                size,
            });
        }
        out
    }
}
