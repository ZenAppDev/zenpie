//! 天体仪主仿真状态机与场景同步逻辑。

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::f64::consts::TAU;

use super::constants::{
    ACTIVATION_TRANSITION_SECS, COLLAPSE_DURATION_SECS, EXPAND_DURATION_SECS, STARBURST_BLOOM_SECS,
    STARBURST_DECAY_SECS, STARTUP_TOTAL_SECS,
};
use super::frame::{CameraPose, RouteRequest, camera_tilt_deg_for_morph, hero_height_for_morph};
use super::point_cloud::ZenPiePointCloud;
use super::primitives::{
    Vec2, core_k_for_morph, core_scale_for_morph, deterministic_unit, ease_drawer, ez_for_morph,
    fnv1a_hash, orrery_center, plate_x_for_morph, ring_base_radius_px, tk_for_morph,
};
use super::rings::RingId;
use super::routing::{DirectionalRipple, TimedRoutePath};
use super::scene::{NodeStatus, OrreryKeyInput, OrrerySceneInput, ToolKind, project_active_scene};

#[derive(Debug, Clone)]
pub(super) struct TrackedAgent {
    pub(super) id: String,
    pub(super) label: String,
    pub(super) selected: bool,
    pub(super) pool_ids: Vec<String>,
    pub(super) opacity: f64,
    pub(super) fading_out: bool,
    pub(super) slot_pos: f64,
    pub(super) target_slot_pos: f64,
    pub(super) order_rank: usize,
}

#[derive(Debug, Clone)]
pub(super) struct TrackedPool {
    pub(super) id: String,
    pub(super) label: String,
    pub(super) status: NodeStatus,
    pub(super) satellite_keys: Vec<OrreryKeyInput>,
    pub(super) available_keys: usize,
    pub(super) total_keys: usize,
    pub(super) opacity: f64,
    pub(super) fading_out: bool,
    pub(super) slot_pos: f64,
    pub(super) target_slot_pos: f64,
    pub(super) order_rank: usize,
    pub(super) libration_phase: f64,
}

#[derive(Debug, Clone)]
pub(super) struct TrackedTool {
    pub(super) id: String,
    pub(super) label: String,
    pub(super) kind: ToolKind,
    pub(super) ring: RingId,
    /// 一旦分配永不改变，保证新增工具时已有工具绝不移动。
    pub(super) golden_index: usize,
    pub(super) opacity: f64,
    pub(super) fading_out: bool,
    /// 若正在绽放星芒，记录自触发起的经过秒数。
    pub(super) starburst_age: Option<f64>,
}

#[derive(Debug, Clone)]
pub(super) struct ActiveRouteState {
    pub(super) request: RouteRequest,
    pub(super) elapsed: f64,
    pub(super) total_duration: f64,
    pub(super) has_tool_leg: bool,
    /// 目标工具到达时刻的预测经度（rad），在路由出发时锁定。
    pub(super) predicted_tool_longitude_rad: Option<f64>,
    pub(super) predicted_tool_ring: Option<RingId>,
    /// 缓存的连续弧长轨迹采样（稳态每帧 O(log N) 二分查询，视口/姿态变化时自动无缝重采样）。
    pub(super) path: Option<TimedRoutePath>,
    pub(super) cached_width_px: i32,
    pub(super) cached_morph_milli: i32,
    pub(super) cached_agent_pos: Vec2,
    pub(super) cached_pool_pos: Vec2,
    pub(super) emitted_departure_wave: bool,
    pub(super) emitted_core_exit_wave: bool,
    pub(super) emitted_pool_hit: bool,
    pub(super) emitted_arrival_wave: bool,
    pub(super) next_bow_emit_secs: f64,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct PoseTransition {
    pub(super) from_m: f64,
    pub(super) to_m: f64,
    pub(super) elapsed: f64,
    pub(super) duration: f64,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct CoreTraversalHighlight {
    pub(super) entry: Vec2,
    pub(super) exit: Vec2,
    pub(super) progress: f64,
    pub(super) status: NodeStatus,
}

/// 单帧投影共享的派生镜头与核心几何参数。
#[derive(Debug, Clone, Copy)]
pub(super) struct FrameGeometry {
    pub(super) width: f64,
    pub(super) hero_height: f64,
    pub(super) morph_m: f64,
    pub(super) tilt_deg: f64,
    pub(super) core_k: f64,
    pub(super) ez: f64,
    pub(super) tk: f64,
    pub(super) plate_x: f64,
    pub(super) center: Vec2,
    pub(super) ring_base_radius: f64,
    pub(super) core_scale_px: f64,
    pub(super) rot_y: f64,
    pub(super) rot_x: f64,
}

impl FrameGeometry {
    pub(super) fn compute(
        width: f64,
        morph_m: f64,
        orbit_time_secs: f64,
        reduced_motion: bool,
    ) -> Self {
        let hero_height = hero_height_for_morph(morph_m);
        let tilt_deg = camera_tilt_deg_for_morph(morph_m);
        let core_k = core_k_for_morph(morph_m);
        let ez = ez_for_morph(morph_m);
        let tk = tk_for_morph(morph_m);
        let plate_x = plate_x_for_morph(morph_m);
        let center = orrery_center(width, hero_height, morph_m);
        let ring_base_radius = ring_base_radius_px(width, morph_m);
        let core_scale_px = core_scale_for_morph(morph_m);
        let (rot_y, rot_x) = ZenPiePointCloud::sway_angles(orbit_time_secs, reduced_motion);
        Self {
            width,
            hero_height,
            morph_m,
            tilt_deg,
            core_k,
            ez,
            tk,
            plate_x,
            center,
            ring_base_radius,
            core_scale_px,
            rot_y,
            rot_x,
        }
    }
}

/// 天体仪完整仿真引擎。
#[derive(Debug, Clone)]
pub struct OrrerySimulation {
    pub(super) reduced_motion: bool,
    /// 连续墙钟仿真时间（用于路由、淡入淡出、姿态过渡、开场）。
    pub(super) sim_time_secs: f64,
    /// 轨道与背景噪声推进时间（`reduced_motion = true` 时冻结不动）。
    pub(super) orbit_time_secs: f64,
    /// 开场凝聚已推进时间（`0.0..=STARTUP_TOTAL_SECS`，每次启动仅播放一次）。
    pub(super) startup_elapsed_secs: f64,
    /// 当前镜头姿态目标与参数 `m ∈ [0, 1]`（0 展开，1 操作）。
    pub(super) pose: CameraPose,
    pub(super) morph_m: f64,
    pub(super) pose_transition: Option<PoseTransition>,
    /// 仅采样一次的 ZenPie 品牌点云。
    pub(super) core_cloud: ZenPiePointCloud,
    /// 是否已完成首次场景同步。
    pub(super) has_synced_scene: bool,
    pub(super) agents: BTreeMap<String, TrackedAgent>,
    /// 当前悬停聚焦的 Agent ID（优先高亮该 Agent 及其连接密钥池导管）。
    pub(super) hovered_agent_id: Option<String>,
    /// Agent 对象级状态覆盖（供上层同步冲突/待同步状态而不改动 `OrreryAgentInput` 结构体）。
    pub(super) agent_statuses: HashMap<String, NodeStatus>,
    pub(super) pools: BTreeMap<String, TrackedPool>,
    /// 模型密钥池路由抵达时的瞬间微闪年龄（秒，0.9s 后移除）。
    pub(super) pool_glints: HashMap<String, f64>,
    pub(super) tools: BTreeMap<String, TrackedTool>,
    /// 各环已分配的最大黄金角序号（单调递增，确保新工具不移动旧工具）。
    pub(super) next_golden_index_ring_ii: usize,
    pub(super) next_golden_index_ring_iii: usize,
    /// 开场结束前暂存的待发射路由队列。
    pub(super) pending_routes: VecDeque<RouteRequest>,
    /// 当前在途路由列表。
    pub(super) active_routes: Vec<ActiveRouteState>,
    /// 当前在点阵中传播的有向涟漪波。
    pub(super) ripples: Vec<DirectionalRipple>,
    /// 最近一次投影用的视口宽度（供 `step` 中发射物理速度一致的弓形波）。
    pub(super) last_viewport_width: f64,
}

impl OrrerySimulation {
    /// 创建处于启动开场态（展开姿态）的新天体仪仿真器。
    ///
    /// 若 `reduced_motion == true`，直接进入开场完成状态，公转与背景噪声静止。
    #[must_use]
    pub fn new(reduced_motion: bool) -> Self {
        Self {
            reduced_motion,
            sim_time_secs: 0.0,
            orbit_time_secs: 0.0,
            startup_elapsed_secs: if reduced_motion {
                STARTUP_TOTAL_SECS
            } else {
                0.0
            },
            pose: CameraPose::Expanded,
            morph_m: 0.0,
            pose_transition: None,
            core_cloud: ZenPiePointCloud::generate(),
            has_synced_scene: false,
            agents: BTreeMap::new(),
            hovered_agent_id: None,
            agent_statuses: HashMap::new(),
            pools: BTreeMap::new(),
            pool_glints: HashMap::new(),
            tools: BTreeMap::new(),
            next_golden_index_ring_ii: 0,
            next_golden_index_ring_iii: 0,
            pending_routes: VecDeque::new(),
            active_routes: Vec::new(),
            ripples: Vec::new(),
            last_viewport_width: 1200.0,
        }
    }

    /// 读取或切换系统“减少动态效果”标志。
    #[must_use]
    pub fn reduced_motion(&self) -> bool {
        self.reduced_motion
    }

    /// 更新“减少动态效果”模式：开启后开场与姿态立即完成，公转与背景噪声冻结。
    pub fn set_reduced_motion(&mut self, reduced_motion: bool) {
        self.reduced_motion = reduced_motion;
        if reduced_motion {
            self.startup_elapsed_secs = STARTUP_TOTAL_SECS;
            self.morph_m = self.pose.target_morph();
            self.pose_transition = None;
            for agent in self.agents.values_mut() {
                if agent.fading_out {
                    agent.opacity = 0.0;
                } else {
                    agent.opacity = 1.0;
                    agent.slot_pos = agent.target_slot_pos;
                }
            }
            self.agents.retain(|_, a| !a.fading_out);
            for pool in self.pools.values_mut() {
                if pool.fading_out {
                    pool.opacity = 0.0;
                } else {
                    pool.opacity = 1.0;
                    pool.slot_pos = pool.target_slot_pos;
                }
            }
            self.pools.retain(|_, p| !p.fading_out);
            for tool in self.tools.values_mut() {
                if tool.fading_out {
                    tool.opacity = 0.0;
                } else {
                    tool.opacity = 1.0;
                }
            }
            self.tools.retain(|_, t| !t.fading_out);
        }
    }

    /// 跳过开场动画（主要用于单测或还原已完成状态）。
    pub fn complete_startup(&mut self) {
        self.startup_elapsed_secs = STARTUP_TOTAL_SECS;
    }

    /// 当前是否处于开场完成状态（第一条请求只在开场完成后出发）。
    #[must_use]
    pub fn startup_complete(&self) -> bool {
        self.startup_elapsed_secs >= STARTUP_TOTAL_SECS - 1e-9
    }

    /// 开场进度（`0.0..=1.0`）。
    #[must_use]
    pub fn startup_progress(&self) -> f64 {
        (self.startup_elapsed_secs / STARTUP_TOTAL_SECS).clamp(0.0, 1.0)
    }

    /// 当前目标镜头姿态。
    #[must_use]
    pub fn pose(&self) -> CameraPose {
        self.pose
    }

    /// 当前姿态参数 `m ∈ [0, 1]`（0 为展开，1 为操作）。
    #[must_use]
    pub fn morph_m(&self) -> f64 {
        self.morph_m
    }

    /// 当前由 `m` 推导的 Hero 高度（px）。
    #[must_use]
    pub fn hero_height(&self) -> f64 {
        hero_height_for_morph(self.morph_m)
    }

    /// 当前轨道公转时间（秒）。
    #[must_use]
    pub fn orbit_time_secs(&self) -> f64 {
        self.orbit_time_secs
    }

    /// 当前在途路由数量。
    #[must_use]
    pub fn active_route_count(&self) -> usize {
        self.active_routes.len()
    }

    /// 当前活跃涟漪波列表（供测试或调试检查）。
    #[must_use]
    pub fn ripples(&self) -> &[DirectionalRipple] {
        &self.ripples
    }

    /// 是否正在执行双镜头姿态过渡。
    #[must_use]
    pub fn is_pose_transitioning(&self) -> bool {
        self.pose_transition.is_some()
    }

    /// 是否存在尚未释放的排队路由。
    #[must_use]
    pub fn has_pending_routes(&self) -> bool {
        !self.pending_routes.is_empty()
    }

    /// 是否存在正在绽放或衰减的工具星芒。
    #[must_use]
    pub fn has_active_starburst(&self) -> bool {
        self.tools.values().any(|t| t.starburst_age.is_some())
    }

    /// 是否存在正在衰减的密钥池抵达微闪。
    #[must_use]
    pub fn has_active_glints(&self) -> bool {
        !self.pool_glints.is_empty()
    }

    /// 是否存在节点淡入/淡出或槽位平滑重排动画。
    #[must_use]
    pub fn has_node_transitions(&self) -> bool {
        self.agents.values().any(|a| {
            a.fading_out || a.opacity < 1.0 - 1e-4 || (a.target_slot_pos - a.slot_pos).abs() > 1e-4
        }) || self.pools.values().any(|p| {
            p.fading_out || p.opacity < 1.0 - 1e-4 || (p.target_slot_pos - p.slot_pos).abs() > 1e-4
        }) || self
            .tools
            .values()
            .any(|t| t.fading_out || t.opacity < 1.0 - 1e-4)
    }

    /// 当前是否需要高频 60–120Hz 动画帧（开场、姿态变换、路由、星芒、微闪、涟漪或节点过渡）。
    #[must_use]
    pub fn has_high_rate_activity(&self) -> bool {
        !self.startup_complete()
            || self.is_pose_transitioning()
            || !self.active_routes.is_empty()
            || !self.pending_routes.is_empty()
            || !self.ripples.is_empty()
            || self.has_active_starburst()
            || self.has_active_glints()
            || self.has_node_transitions()
    }

    /// 只读访问 Agent 对象级状态映射。
    #[must_use]
    pub fn agent_statuses(&self) -> &HashMap<String, NodeStatus> {
        &self.agent_statuses
    }

    /// 读取当前悬停聚焦的 Agent ID。
    #[must_use]
    pub fn hovered_agent(&self) -> Option<&str> {
        self.hovered_agent_id.as_deref()
    }

    /// 设置或清除当前悬停聚焦的 Agent ID；返回是否发生变化。
    pub fn set_hovered_agent(&mut self, agent_id: Option<String>) -> bool {
        if self.hovered_agent_id == agent_id {
            return false;
        }
        self.hovered_agent_id = agent_id;
        true
    }

    /// 切换镜头姿态：收起 360ms、展开 440ms，曲线 `ease-drawer`；途中反向时按剩余距离比例缩放时长；`reduced_motion` 下直切。
    pub fn set_pose(&mut self, target: CameraPose) {
        self.pose = target;
        if target == CameraPose::Operational {
            // 匹配 `zenpie-orrery.html:1613`：操作态（86px）抑制外环工具转移段
            self.active_routes.retain(|r| !r.has_tool_leg);
        }
        let target_m = target.target_morph();
        let remaining_fraction = (target_m - self.morph_m).abs();
        if self.reduced_motion || remaining_fraction < 1e-6 {
            self.morph_m = target_m;
            self.pose_transition = None;
            return;
        }
        let base_duration = match target {
            CameraPose::Operational => COLLAPSE_DURATION_SECS,
            CameraPose::Expanded => EXPAND_DURATION_SECS,
        };
        let duration = if remaining_fraction < 0.999 {
            (base_duration * remaining_fraction).max(0.120)
        } else {
            base_duration
        };
        self.pose_transition = Some(PoseTransition {
            from_m: self.morph_m,
            to_m: target_m,
            elapsed: 0.0,
            duration,
        });
    }

    /// 设定指定 Agent 的对象级状态色（如冲突 `Err`、待同步 `Warn`、正常 `Neutral`）。
    pub fn set_agent_status(&mut self, agent_id: &str, status: NodeStatus) {
        if status == NodeStatus::Neutral {
            self.agent_statuses.remove(agent_id);
        } else {
            self.agent_statuses.insert(agent_id.to_owned(), status);
        }
    }

    /// 批量替换 Agent 对象级状态映射。
    pub fn set_agent_statuses(&mut self, statuses: HashMap<String, NodeStatus>) {
        self.agent_statuses = statuses;
    }

    /// 同步上游业务状态到天体仪（严格执行“仅激活对象”投影与 ~300ms 淡入淡出重排）。
    pub fn sync_scene(&mut self, input: &OrrerySceneInput) {
        let filtered = project_active_scene(input);
        let instant = !self.has_synced_scene || self.reduced_motion;

        // 1. 同步 Agents
        let active_agent_ids: BTreeSet<&str> =
            filtered.agents.iter().map(|a| a.id.as_str()).collect();
        for (id, tracked) in &mut self.agents {
            if !active_agent_ids.contains(id.as_str()) {
                tracked.fading_out = true;
                if instant {
                    tracked.opacity = 0.0;
                }
            }
        }
        for (rank, agent) in filtered.agents.iter().enumerate() {
            let slot = rank as f64;
            if let Some(existing) = self.agents.get_mut(&agent.id) {
                existing.label.clone_from(&agent.label);
                existing.selected = agent.selected;
                existing.pool_ids.clone_from(&agent.pool_ids);
                existing.fading_out = false;
                existing.target_slot_pos = slot;
                existing.order_rank = rank;
                if instant {
                    existing.opacity = 1.0;
                    existing.slot_pos = slot;
                }
            } else {
                self.agents.insert(
                    agent.id.clone(),
                    TrackedAgent {
                        id: agent.id.clone(),
                        label: agent.label.clone(),
                        selected: agent.selected,
                        pool_ids: agent.pool_ids.clone(),
                        opacity: if instant { 1.0 } else { 0.0 },
                        fading_out: false,
                        slot_pos: slot,
                        target_slot_pos: slot,
                        order_rank: rank,
                    },
                );
            }
        }
        if instant {
            self.agents.retain(|_, a| !a.fading_out);
        }

        // 2. 同步模型密钥池
        let active_pool_ids: BTreeSet<&str> =
            filtered.pools.iter().map(|p| p.id.as_str()).collect();
        for (id, tracked) in &mut self.pools {
            if !active_pool_ids.contains(id.as_str()) {
                tracked.fading_out = true;
                if instant {
                    tracked.opacity = 0.0;
                }
            }
        }
        for (rank, pool) in filtered.pools.iter().enumerate() {
            let slot = rank as f64;
            if let Some(existing) = self.pools.get_mut(&pool.id) {
                existing.label.clone_from(&pool.label);
                existing.status = pool.status;
                existing.satellite_keys.clone_from(&pool.satellite_keys);
                existing.available_keys = pool.available_keys;
                existing.total_keys = pool.total_keys;
                existing.fading_out = false;
                existing.target_slot_pos = slot;
                existing.order_rank = rank;
                if instant {
                    existing.opacity = 1.0;
                    existing.slot_pos = slot;
                }
            } else {
                let libration_phase = TAU * deterministic_unit(fnv1a_hash(&pool.id), 31);
                self.pools.insert(
                    pool.id.clone(),
                    TrackedPool {
                        id: pool.id.clone(),
                        label: pool.label.clone(),
                        status: pool.status,
                        satellite_keys: pool.satellite_keys.clone(),
                        available_keys: pool.available_keys,
                        total_keys: pool.total_keys,
                        opacity: if instant { 1.0 } else { 0.0 },
                        fading_out: false,
                        slot_pos: slot,
                        target_slot_pos: slot,
                        order_rank: rank,
                        libration_phase,
                    },
                );
            }
        }
        if instant {
            self.pools.retain(|_, p| !p.fading_out);
        }

        // 3. 同步工具星点（黄金角序号单调分配，永不移动已有对象）
        let active_tool_ids: BTreeSet<&str> =
            filtered.tools.iter().map(|t| t.id.as_str()).collect();
        for (id, tracked) in &mut self.tools {
            if !active_tool_ids.contains(id.as_str()) {
                tracked.fading_out = true;
                if instant {
                    tracked.opacity = 0.0;
                }
            }
        }
        for tool in &filtered.tools {
            let ring = tool.kind.ring();
            if let Some(existing) = self.tools.get_mut(&tool.id) {
                existing.label.clone_from(&tool.label);
                existing.kind = tool.kind;
                existing.fading_out = false;
                if instant {
                    existing.opacity = 1.0;
                }
            } else {
                let golden_index = match ring {
                    RingId::RingII => {
                        let idx = self.next_golden_index_ring_ii;
                        self.next_golden_index_ring_ii += 1;
                        idx
                    }
                    RingId::RingIII | RingId::RingI => {
                        let idx = self.next_golden_index_ring_iii;
                        self.next_golden_index_ring_iii += 1;
                        idx
                    }
                };
                self.tools.insert(
                    tool.id.clone(),
                    TrackedTool {
                        id: tool.id.clone(),
                        label: tool.label.clone(),
                        kind: tool.kind,
                        ring,
                        golden_index,
                        opacity: if instant { 1.0 } else { 0.0 },
                        fading_out: false,
                        starburst_age: None,
                    },
                );
            }
        }
        if instant {
            self.tools.retain(|_, t| !t.fading_out);
        }

        self.has_synced_scene = true;
    }

    /// 发射一条由真实网关请求驱动的连续路由。
    ///
    /// - 开场尚未结束时进入队列，待 `1.8s` 开场结束后立即出发；
    /// - `reduced_motion == true` 时不自动产生路由动画（返回 `false`）。
    pub fn launch_route(&mut self, request: RouteRequest) -> bool {
        if self.reduced_motion {
            return false;
        }
        if !self.agents.contains_key(&request.agent_id)
            || !self.pools.contains_key(&request.pool_id)
        {
            return false;
        }
        if !self.startup_complete() {
            self.pending_routes.push_back(request);
            return true;
        }
        self.spawn_route_now(request);
        true
    }

    /// 推进一帧仿真 `dt_secs` 秒（大步长自动按 `<= 25ms` 子步推进，保证弓形波与轨迹精度）。
    pub fn step(&mut self, dt_secs: f64, viewport_width: f64) {
        if viewport_width.is_finite() && viewport_width > 0.0 {
            self.last_viewport_width = viewport_width;
        }
        if !dt_secs.is_finite() || dt_secs <= 0.0 {
            return;
        }
        const MAX_SUBSTEP_SECS: f64 = 0.025;
        let total_dt = dt_secs.min(10.0);
        let substeps = (total_dt / MAX_SUBSTEP_SECS).ceil().max(1.0) as u32;
        let sub_dt = total_dt / f64::from(substeps);
        for _ in 0..substeps {
            self.step_substep(sub_dt);
        }
    }

    fn step_substep(&mut self, dt: f64) {
        self.sim_time_secs += dt;

        // 1. 轨道公转与背景噪声时钟（reduced_motion 下完全静止）
        if !self.reduced_motion {
            self.orbit_time_secs += dt;
            if self.startup_elapsed_secs < STARTUP_TOTAL_SECS {
                self.startup_elapsed_secs =
                    (self.startup_elapsed_secs + dt).min(STARTUP_TOTAL_SECS);
            }
        } else {
            self.startup_elapsed_secs = STARTUP_TOTAL_SECS;
        }

        // 2. 双镜头姿态过渡（ease-drawer）
        if let Some(mut tr) = self.pose_transition {
            if self.reduced_motion {
                self.morph_m = tr.to_m;
                self.pose_transition = None;
            } else {
                tr.elapsed += dt;
                let t = (tr.elapsed / tr.duration).clamp(0.0, 1.0);
                let eased = ease_drawer(t);
                self.morph_m = tr.from_m + (tr.to_m - tr.from_m) * eased;
                if t >= 1.0 {
                    self.morph_m = tr.to_m;
                    self.pose_transition = None;
                } else {
                    self.pose_transition = Some(tr);
                }
            }
        }

        // 3. 激活/停用对象约 300ms 淡入淡出与等距重排
        let fade_rate = dt / ACTIVATION_TRANSITION_SECS;
        let move_alpha = 1.0 - (-dt * 12.0).exp();

        for agent in self.agents.values_mut() {
            if agent.fading_out {
                agent.opacity = (agent.opacity - fade_rate).max(0.0);
            } else {
                agent.opacity = (agent.opacity + fade_rate).min(1.0);
                agent.slot_pos += (agent.target_slot_pos - agent.slot_pos) * move_alpha;
                if (agent.target_slot_pos - agent.slot_pos).abs() < 1e-4 {
                    agent.slot_pos = agent.target_slot_pos;
                }
            }
        }
        self.agents
            .retain(|_, a| !(a.fading_out && a.opacity <= 1e-5));

        for pool in self.pools.values_mut() {
            if pool.fading_out {
                pool.opacity = (pool.opacity - fade_rate).max(0.0);
            } else {
                pool.opacity = (pool.opacity + fade_rate).min(1.0);
                pool.slot_pos += (pool.target_slot_pos - pool.slot_pos) * move_alpha;
                if (pool.target_slot_pos - pool.slot_pos).abs() < 1e-4 {
                    pool.slot_pos = pool.target_slot_pos;
                }
            }
        }
        self.pools
            .retain(|_, p| !(p.fading_out && p.opacity <= 1e-5));

        for tool in self.tools.values_mut() {
            if tool.fading_out {
                tool.opacity = (tool.opacity - fade_rate).max(0.0);
            } else {
                tool.opacity = (tool.opacity + fade_rate).min(1.0);
            }
            if let Some(age) = tool.starburst_age {
                let next_age = age + dt;
                if next_age >= STARBURST_BLOOM_SECS + STARBURST_DECAY_SECS {
                    tool.starburst_age = None;
                } else {
                    tool.starburst_age = Some(next_age);
                }
            }
        }
        self.tools
            .retain(|_, t| !(t.fading_out && t.opacity <= 1e-5));

        // 4. 开场结束后释放排队路由
        if self.startup_complete() && !self.reduced_motion {
            while let Some(req) = self.pending_routes.pop_front() {
                if self.agents.contains_key(&req.agent_id) && self.pools.contains_key(&req.pool_id)
                {
                    self.spawn_route_now(req);
                }
            }
        }

        // 5. 推进在途路由、密钥池微闪与有向涟漪/弓形波
        self.pool_glints.retain(|_, age| {
            *age += dt;
            *age < 0.9
        });
        self.step_routes_and_ripples(dt);
    }
}
