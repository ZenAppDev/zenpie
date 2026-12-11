//! ZenPie 品牌点云核心（直接由 `assets/brand/svg/symbol/zenpie-symbol-mono-ink.svg` 推导）。

use std::f64::consts::TAU;

use super::constants::{
    CORE_SWAY_X_MAX_RAD, CORE_SWAY_X_PERIOD_SECS, CORE_SWAY_Y_MAX_RAD, CORE_SWAY_Y_PERIOD_SECS,
};
use super::frame::DotSize;
use super::primitives::{CubicBezier2D, Vec2, Vec3, deterministic_unit};
use super::rings::golden_angle_longitude_rad;
use super::scene::NodeStatus;

/// ZenPie 标志上下两块折面。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CorePiece {
    Upper,
    Lower,
}

/// ZenPie 点云中的单个局部采样点（启动时生成一次，逐帧仅做三维旋转与投影）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CorePointSample {
    /// 归一化局部三维坐标（约 `[-1, 1]`）。
    pub local: Vec3,
    /// 开场凝聚起始时刻在点阵上的散落偏移（局部归一化单位）。
    pub scatter_offset: Vec2,
    /// 逐点错峰延迟（`0.0..=0.55`）。
    pub condense_delay: f64,
    /// 是否属于暗折面（2 块暗折面 0.46 alpha / -15 z，2 块实折面 0.96 alpha / +15 z）。
    pub dim: bool,
    /// 3×3 超采样覆盖率（`0.2..=1.0`）。
    pub coverage: f64,
    /// 确定性种子（用于开场点阵散落位置）。
    pub seed: f64,
    pub piece: CorePiece,
}

/// 投影到屏幕空间的 ZenPie 核心点。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CorePointProjected {
    pub position: Vec2,
    pub depth: f64,
    /// 基础透明度（含暗/实折面对比、斜向高光带、开场凝聚与三维前后深度微调）。
    pub alpha: f64,
    /// 请求斜穿标志时点亮的光强（`0.0..=1.0`）。
    pub illumination: f64,
    /// 斜穿请求对应的状态色语义。
    pub tint: NodeStatus,
    /// 是否属于暗折面。
    pub dim: bool,
    /// 实际绘制方点边长（px，按覆盖率与缩放微调）。
    pub render_size_px: f64,
    pub size: DotSize,
}

/// 品牌符号 256×256 画布归一化基准（来自 `zenpie-symbol-mono-ink.svg`）。
const MARK_CENTER_X: f64 = 128.0;
const MARK_CENTER_Y: f64 = 128.2;
const MARK_HALF_EXTENT: f64 = 107.1;

/// 实折面相对暗折面的 Z 轴浮起偏移（SVG 单位 ±15，归一化后 ±0.140）。
const LOGO_LZ_NORMALIZED: f64 = 15.0 / MARK_HALF_EXTENT;

/// 入口导管（标志左下方竖向实心带外沿：`x = 29, y ∈ [152, 183]`）。
const ENTRY_EDGE_SVG_X: f64 = 29.0;
const ENTRY_EDGE_SVG_Y_TOP: f64 = 152.0;
const ENTRY_EDGE_SVG_Y_BOTTOM: f64 = 183.0;

/// 出口导管（标志右上方竖向实心带外沿：`x = 227, y ∈ [86, 144]`）。
const EXIT_EDGE_SVG_X: f64 = 227.0;
const EXIT_EDGE_SVG_Y_TOP: f64 = 86.0;
const EXIT_EDGE_SVG_Y_BOTTOM: f64 = 144.0;

/// ZenPie 点云核心模型。
#[derive(Debug, Clone)]
pub struct ZenPiePointCloud {
    samples: Vec<CorePointSample>,
}

impl Default for ZenPiePointCloud {
    fn default() -> Self {
        Self::generate()
    }
}

impl ZenPiePointCloud {
    /// 由 ZenPie 品牌 4 条折面 SVG 路径（2 暗面 + 2 实面）按 `step = 6.6` 与 3×3 超采样一次性生成点云。
    #[must_use]
    pub fn generate() -> Self {
        let facets: [(Vec<Vec2>, bool, CorePiece); 4] = [
            (sample_upper_dim_polygon(), true, CorePiece::Upper),
            (sample_upper_solid_polygon(), false, CorePiece::Upper),
            (sample_lower_dim_polygon(), true, CorePiece::Lower),
            (sample_lower_solid_polygon(), false, CorePiece::Lower),
        ];

        let mut samples = Vec::with_capacity(560);
        let step = 6.6_f64;
        let sub_offsets = [-0.33_f64, 0.0, 0.33];
        let mut idx = 0usize;

        let mut y = 14.0;
        while y <= 242.0 {
            let mut x = 26.0;
            while x <= 230.0 {
                let mut hits = 0u32;
                let mut hit_facet: Option<(bool, CorePiece)> = None;

                for &sy in &sub_offsets {
                    for &sx in &sub_offsets {
                        let probe = Vec2::new(x + sx * step, y + sy * step);
                        for (poly, is_dim, piece) in &facets {
                            if point_in_polygon(probe, poly) {
                                hits += 1;
                                if hit_facet.is_none() {
                                    hit_facet = Some((*is_dim, *piece));
                                }
                                break;
                            }
                        }
                    }
                }

                let coverage = f64::from(hits) / 9.0;
                if coverage >= 0.2
                    && let Some((dim, piece)) = hit_facet
                {
                    let nx = (x - MARK_CENTER_X) / MARK_HALF_EXTENT;
                    let ny = (y - MARK_CENTER_Y) / MARK_HALF_EXTENT;
                    let nz = if dim {
                        -LOGO_LZ_NORMALIZED
                    } else {
                        LOGO_LZ_NORMALIZED
                    };
                    let seed = deterministic_unit(
                        ((x * 100.0).round() as u64).wrapping_mul(31)
                            ^ ((y * 100.0).round() as u64).wrapping_mul(77),
                        19,
                    );
                    let scatter_angle = golden_angle_longitude_rad(idx);
                    let scatter_r = 1.6 + 2.4 * deterministic_unit(idx as u64, 17);
                    let scatter_offset = Vec2::new(
                        scatter_r * scatter_angle.cos(),
                        scatter_r * scatter_angle.sin(),
                    );
                    let condense_delay = 0.08 + 0.42 * seed;

                    samples.push(CorePointSample {
                        local: Vec3::new(nx, ny, nz),
                        scatter_offset,
                        condense_delay,
                        dim,
                        coverage,
                        seed,
                        piece,
                    });
                    idx += 1;
                }
                x += step;
            }
            y += step;
        }

        Self { samples }
    }

    /// 静态点云采样点集合。
    #[must_use]
    pub fn samples(&self) -> &[CorePointSample] {
        &self.samples
    }

    /// 标志在时刻 `t` 的三维摆动欧拉角 `(rot_y_vertical, rot_x_horizontal)`（rad）。
    #[must_use]
    pub fn sway_angles(time_secs: f64, reduced_motion: bool) -> (f64, f64) {
        if reduced_motion {
            return (0.0, 0.0);
        }
        let rot_y = CORE_SWAY_Y_MAX_RAD * (TAU * time_secs / CORE_SWAY_Y_PERIOD_SECS).sin();
        let rot_x = CORE_SWAY_X_MAX_RAD * (TAU * time_secs / CORE_SWAY_X_PERIOD_SECS).sin();
        (rot_y, rot_x)
    }

    /// 入口边缘（左下方竖向实心带外沿）第 `slot / count` 个等距局部三维锚点。
    #[must_use]
    pub fn entry_anchor_local(slot: f64, count: usize) -> Vec3 {
        let frac = distributed_edge_fraction(slot, count);
        let svg_y = ENTRY_EDGE_SVG_Y_TOP + (ENTRY_EDGE_SVG_Y_BOTTOM - ENTRY_EDGE_SVG_Y_TOP) * frac;
        let nx = (ENTRY_EDGE_SVG_X - MARK_CENTER_X) / MARK_HALF_EXTENT;
        let ny = (svg_y - MARK_CENTER_Y) / MARK_HALF_EXTENT;
        Vec3::new(nx, ny, LOGO_LZ_NORMALIZED)
    }

    /// 出口边缘（右上方竖向实心带外沿）第 `slot / count` 个等距局部三维锚点。
    #[must_use]
    pub fn exit_anchor_local(slot: f64, count: usize) -> Vec3 {
        let frac = distributed_edge_fraction(slot, count);
        let svg_y = EXIT_EDGE_SVG_Y_TOP + (EXIT_EDGE_SVG_Y_BOTTOM - EXIT_EDGE_SVG_Y_TOP) * frac;
        let nx = (EXIT_EDGE_SVG_X - MARK_CENTER_X) / MARK_HALF_EXTENT;
        let ny = (svg_y - MARK_CENTER_Y) / MARK_HALF_EXTENT;
        Vec3::new(nx, ny, LOGO_LZ_NORMALIZED)
    }

    /// 将局部三维点绕 Y（竖轴）与 X（横轴）旋转并投影到屏幕坐标。
    #[must_use]
    pub fn project_local(
        local: Vec3,
        center: Vec2,
        scale_px: f64,
        rot_y: f64,
        rot_x: f64,
    ) -> (Vec2, f64) {
        let (sy, cy) = rot_y.sin_cos();
        let (sx, cx) = rot_x.sin_cos();

        // 先绕竖轴 Y 旋转，再绕横轴 X 旋转（正交 3D 投影，保持折面棱角锐利）。
        let x1 = local.x * cy + local.z * sy;
        let z1 = -local.x * sy + local.z * cy;
        let y2 = local.y * cx - z1 * sx;
        let z2 = local.y * sx + z1 * cx;

        let screen = Vec2::new(center.x + x1 * scale_px, center.y + y2 * scale_px);
        (screen, z2)
    }
}

fn distributed_edge_fraction(slot: f64, count: usize) -> f64 {
    if count <= 1 {
        0.5
    } else {
        (slot / ((count - 1) as f64)).clamp(0.0, 1.0)
    }
}

fn push_cubic_segment(out: &mut Vec<Vec2>, p0: Vec2, p1: Vec2, p2: Vec2, p3: Vec2, steps: usize) {
    let curve = CubicBezier2D { p0, p1, p2, p3 };
    for i in 1..=steps {
        let t = (i as f64) / (steps as f64);
        out.push(curve.eval(t));
    }
}

/// 路径 1（上暗折面，dim = true，z = -15）。
fn sample_upper_dim_polygon() -> Vec<Vec2> {
    let mut pts = Vec::with_capacity(48);
    pts.push(Vec2::new(174.8, 115.58));
    let p1 = Vec2::new(38.83, 68.23);
    pts.push(p1);
    push_cubic_segment(
        &mut pts,
        p1,
        Vec2::new(35.91, 67.21),
        Vec2::new(35.65, 63.18),
        Vec2::new(38.42, 61.79),
        6,
    );
    let p2 = Vec2::new(114.0, 23.99);
    pts.push(p2);
    push_cubic_segment(
        &mut pts,
        p2,
        Vec2::new(120.94, 20.52),
        Vec2::new(129.09, 20.47),
        Vec2::new(136.07, 23.85),
        8,
    );
    let p3 = Vec2::new(212.81, 61.0);
    pts.push(p3);
    push_cubic_segment(
        &mut pts,
        p3,
        Vec2::new(217.28, 63.16),
        Vec2::new(220.57, 66.23),
        Vec2::new(222.6, 70.06),
        6,
    );
    pts
}

/// 路径 2（上实折面，dim = false，z = +15）。
fn sample_upper_solid_polygon() -> Vec<Vec2> {
    let mut pts = Vec::with_capacity(48);
    let p0 = Vec2::new(222.6, 70.06);
    pts.push(p0);
    push_cubic_segment(
        &mut pts,
        p0,
        Vec2::new(224.19, 73.07),
        Vec2::new(225.0, 76.55),
        Vec2::new(225.0, 80.44),
        6,
    );
    let p1 = Vec2::new(225.0, 149.25);
    pts.push(p1);
    push_cubic_segment(
        &mut pts,
        p1,
        Vec2::new(225.0, 161.93),
        Vec2::new(216.43, 168.36),
        Vec2::new(207.33, 165.08),
        8,
    );
    let p2 = Vec2::new(152.09, 145.19);
    pts.push(p2);
    push_cubic_segment(
        &mut pts,
        p2,
        Vec2::new(149.29, 144.19),
        Vec2::new(148.54, 140.58),
        Vec2::new(150.69, 138.53),
        6,
    );
    pts.push(Vec2::new(174.8, 115.58));
    pts
}

/// 路径 3（下暗折面，dim = true，z = -15）。
fn sample_lower_dim_polygon() -> Vec<Vec2> {
    let mut pts = Vec::with_capacity(48);
    pts.push(Vec2::new(85.23, 158.41));
    let p1 = Vec2::new(186.28, 195.99);
    pts.push(p1);
    push_cubic_segment(
        &mut pts,
        p1,
        Vec2::new(189.49, 197.18),
        Vec2::new(189.81, 201.59),
        Vec2::new(186.82, 203.24),
        6,
    );
    let p2 = Vec2::new(134.87, 231.92);
    pts.push(p2);
    push_cubic_segment(
        &mut pts,
        p2,
        Vec2::new(127.2, 236.15),
        Vec2::new(118.0, 236.55),
        Vec2::new(109.99, 233.0),
        8,
    );
    let p3 = Vec2::new(40.58, 202.24);
    pts.push(p3);
    push_cubic_segment(
        &mut pts,
        p3,
        Vec2::new(37.46, 200.86),
        Vec2::new(35.03, 198.81),
        Vec2::new(33.4, 196.25),
        6,
    );
    pts
}

/// 路径 4（下实折面，dim = false，z = +15）。
fn sample_lower_solid_polygon() -> Vec<Vec2> {
    let mut pts = Vec::with_capacity(48);
    let p0 = Vec2::new(33.4, 196.25);
    pts.push(p0);
    push_cubic_segment(
        &mut pts,
        p0,
        Vec2::new(31.83, 193.77),
        Vec2::new(31.0, 190.82),
        Vec2::new(31.0, 187.52),
        6,
    );
    let p1 = Vec2::new(31.0, 147.27);
    pts.push(p1);
    push_cubic_segment(
        &mut pts,
        p1,
        Vec2::new(31.0, 142.43),
        Vec2::new(33.51, 138.62),
        Vec2::new(37.95, 136.71),
        6,
    );
    let p2 = Vec2::new(91.74, 113.54);
    pts.push(p2);
    push_cubic_segment(
        &mut pts,
        p2,
        Vec2::new(94.3, 112.44),
        Vec2::new(96.4, 112.24),
        Vec2::new(98.31, 112.71),
        4,
    );
    let p3 = Vec2::new(105.19, 114.43);
    pts.push(p3);
    push_cubic_segment(
        &mut pts,
        p3,
        Vec2::new(109.23, 115.43),
        Vec2::new(111.04, 120.15),
        Vec2::new(108.71, 123.6),
        6,
    );
    pts.push(Vec2::new(85.23, 158.41));
    pts
}

fn point_in_polygon(pt: Vec2, polygon: &[Vec2]) -> bool {
    let n = polygon.len();
    if n < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = n - 1;
    for i in 0..n {
        let pi = polygon[i];
        let pj = polygon[j];
        let intersects = ((pi.y > pt.y) != (pj.y > pt.y))
            && (pt.x < (pj.x - pi.x) * (pt.y - pi.y) / (pj.y - pi.y) + pi.x);
        if intersects {
            inside = !inside;
        }
        j = i;
    }
    inside
}
