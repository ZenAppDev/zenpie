//! 10px 测量点阵布局缓存与实时点阵采样（引力透镜、背景噪声、半色调过渡带与涟漪叠加）。

use super::constants::{DOT_GRID_SPACING_PX, HALFTONE_SEAM_WIDTH_PX, HERO_HEIGHT_OPERATIONAL_PX};
use super::frame::{DotSize, MatrixDot, hero_height_for_morph};
use super::primitives::{
    Vec2, background_noise_value, core_k_for_morph, deterministic_unit, orrery_center,
    plate_x_for_morph, smoothstep, snap_to_device_pixel,
};
use super::scene::NodeStatus;
use super::simulation::OrrerySimulation;

/// 静态点阵布局缓存键（按量化视口尺寸、姿态与主题索引）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BaseDotGridKey {
    pub width_px: i32,
    pub height_px: i32,
    pub morph_hundredths: i32,
    pub is_dark: bool,
    pub operational: bool,
    pub scale_hundredths: i32,
}

/// 预计算的静态点阵单元：缓存引力透镜坐标、核心清空因子、固定颗粒与半色调过渡带，
/// 使静止巡航帧免于每帧执行数千次 `sin/cos/hypot/smoothstep`。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CachedBaseDot {
    pub grid_x: f32,
    pub grid_y: f32,
    pub lensed_x: f32,
    pub lensed_y: f32,
    pub col: u16,
    pub row: u16,
    pub grain: f32,
    pub core_alpha: f32,
    pub halftone_coverage: f32,
    pub halftone_side_px: f32,
    pub base_alpha: f32,
    pub base_size_px: f32,
}

/// 缓存的基础点阵布局与 O(1) 网格空间索引（稳态零重建、零 4Hz 跳变漂移）。
#[derive(Debug, Clone, Default)]
pub struct CachedBaseDotGrid {
    pub key: Option<BaseDotGridKey>,
    pub cols: usize,
    pub rows: usize,
    pub ox: f64,
    pub oy: f64,
    pub plate_x: f64,
    pub morph_m: f64,
    pub is_dark: bool,
    pub dots: Vec<CachedBaseDot>,
    /// `(row * cols + col) -> dots` 下标，`u32::MAX` 表示该格被裁剪跳过，供涟漪局部包围盒 O(1) 索引。
    dot_index: Vec<u32>,
}

impl CachedBaseDotGrid {
    /// 构建量化缓存键。
    #[must_use]
    pub fn make_key(
        viewport_width: f64,
        morph_m: f64,
        is_dark: bool,
        scale_factor: f64,
    ) -> BaseDotGridKey {
        let operational = morph_m > 0.99;
        let height = if operational {
            HERO_HEIGHT_OPERATIONAL_PX
        } else {
            hero_height_for_morph(morph_m)
        };
        BaseDotGridKey {
            width_px: (viewport_width / 2.0).round() as i32 * 2,
            height_px: height.round() as i32,
            morph_hundredths: if operational {
                100
            } else {
                (morph_m.clamp(0.0, 1.0) * 100.0).round() as i32
            },
            is_dark,
            operational,
            scale_hundredths: (scale_factor * 100.0).round() as i32,
        }
    }

    /// O(1) 查询 `(col, row)` 网格单元对应的预计算点（供活跃涟漪局部包围盒直接遍历，免扫描全表）。
    #[inline]
    #[must_use]
    pub fn dot_at(&self, col: usize, row: usize) -> Option<&CachedBaseDot> {
        if col >= self.cols || row >= self.rows {
            return None;
        }
        let idx = *self.dot_index.get(row * self.cols + col)?;
        if idx == u32::MAX {
            None
        } else {
            self.dots.get(idx as usize)
        }
    }

    /// 确保点阵基础布局与当前视口/姿态/主题同步；稳态命中缓存时彻底零计算、零 4Hz 步进漂移。
    ///
    /// 返回 `true` 表示本次触发了完整几何重建（用于离屏底图重建与缓存命中校验）。
    pub fn ensure_synced(
        &mut self,
        viewport_width: f64,
        morph_m: f64,
        _orbit_time_secs: f64,
        is_dark: bool,
        scale_factor: f64,
    ) -> bool {
        let width = if viewport_width.is_finite() && viewport_width > 0.0 {
            viewport_width
        } else {
            1200.0
        };
        let key = Self::make_key(width, morph_m, is_dark, scale_factor);
        if self.key == Some(key) {
            return false;
        }

        let m = if key.operational {
            1.0
        } else {
            morph_m.clamp(0.0, 1.0)
        };
        let height = if key.operational {
            HERO_HEIGHT_OPERATIONAL_PX
        } else {
            hero_height_for_morph(m)
        };
        let center = orrery_center(width, height, m);
        let k = core_k_for_morph(m);
        let plate_x = plate_x_for_morph(m);

        let cols = (width / DOT_GRID_SPACING_PX).ceil() as usize + 1;
        let rows = (height / DOT_GRID_SPACING_PX).ceil() as usize + 1;
        let ox = ((width - ((cols - 1) as f64) * DOT_GRID_SPACING_PX) * 0.5).round();
        let oy = 5.0;

        let lens_l2 = (27.0 * k).powi(2);
        let lens_influence_r = 280.0 * k + 60.0;
        let clear_in = 30.0 * k;
        let clear_out = 54.0 * k;
        let max_y = if key.operational {
            HERO_HEIGHT_OPERATIONAL_PX
        } else {
            height + DOT_GRID_SPACING_PX * 0.5
        };

        // 展开态适度提升点阵对比度，对齐 hero-light.png / hero-dark.png（操作态保持轻柔克制）
        let base_dot_a = if is_dark { 0.075_f32 } else { 0.085_f32 };
        let expanded_boost = 1.0 + 0.24 * (1.0 - m as f32);
        let scale_a = base_dot_a * expanded_boost;

        let mut col_sin = Vec::with_capacity(cols);
        let mut col_cos = Vec::with_capacity(cols);
        for col in 0..cols {
            let gx = ox + (col as f64) * DOT_GRID_SPACING_PX;
            let (s, c) = (gx * 0.019).sin_cos();
            col_sin.push(s as f32);
            col_cos.push(c as f32);
        }
        let mut row_sin = Vec::with_capacity(rows);
        let mut row_cos = Vec::with_capacity(rows);
        for row in 0..rows {
            let gy = oy + (row as f64) * DOT_GRID_SPACING_PX;
            let (s, c) = (gy * 0.026).sin_cos();
            row_sin.push(s as f32);
            row_cos.push(c as f32);
        }

        self.dots.clear();
        self.dots.reserve(cols * rows);
        self.dot_index.clear();
        self.dot_index.resize(cols * rows, u32::MAX);
        self.key = Some(key);
        self.cols = cols;
        self.rows = rows;
        self.ox = ox;
        self.oy = oy;
        self.plate_x = plate_x;
        self.morph_m = m;
        self.is_dark = is_dark;

        for row in 0..rows {
            let base_y = oy + (row as f64) * DOT_GRID_SPACING_PX;
            if base_y > max_y {
                break;
            }
            let r_sin = row_sin[row];
            let r_cos = row_cos[row];
            let row_offset = row * cols;

            for col in 0..cols {
                let base_x = ox + (col as f64) * DOT_GRID_SPACING_PX;
                if base_x > width + DOT_GRID_SPACING_PX * 0.5 {
                    break;
                }

                let halftone_coverage = if plate_x > -HALFTONE_SEAM_WIDTH_PX + 1e-4 {
                    smoothstep(plate_x + HALFTONE_SEAM_WIDTH_PX, plate_x, base_x)
                } else {
                    0.0
                };

                // 完全被左侧实面覆盖的格子直接跳过，零绘制原语
                if halftone_coverage > 0.999 && base_x + DOT_GRID_SPACING_PX * 0.5 <= plate_x {
                    continue;
                }

                let halftone_side_px = if halftone_coverage > 0.001 {
                    ((DOT_GRID_SPACING_PX * halftone_coverage.powf(0.85) * 2.0).round() * 0.5)
                        .clamp(0.0, DOT_GRID_SPACING_PX)
                } else {
                    0.0
                };

                let dx_core = base_x - center.x;
                let dy_core = base_y - center.y;
                let core_dist_sq = dx_core * dx_core + dy_core * dy_core;
                let mut lensed_x = base_x;
                let mut lensed_y = base_y;
                let core_alpha = if core_dist_sq < lens_influence_r * lens_influence_r {
                    let core_dist = core_dist_sq.sqrt();
                    if core_dist > 1e-4 {
                        let fall = (1.0 - core_dist / lens_influence_r).powi(2);
                        let push = (lens_l2 / core_dist.max(16.0)) * fall;
                        lensed_x += (dx_core / core_dist) * push;
                        lensed_y += (dy_core / core_dist) * push;
                        smoothstep(clear_in, clear_out, core_dist)
                    } else {
                        0.0
                    }
                } else {
                    1.0
                };

                // 核心内部彻底淡出且不在半色调过渡带内的点无需进入缓存
                if core_alpha <= 0.005 && halftone_coverage <= 0.001 {
                    continue;
                }

                let grain = deterministic_unit(
                    (col as u64).wrapping_mul(997) ^ (row as u64).wrapping_mul(31),
                    42,
                ) as f32;

                let n1 = col_sin[col] * r_cos;
                let n2 = col_cos[col] * r_sin;
                let bg_wave = 0.5 + 0.5 * (0.58 * n1 + 0.42 * n2);
                let cmb = bg_wave * 0.75 + grain * 0.25;
                let core_a = core_alpha as f32;
                let ht_cov = halftone_coverage as f32;
                let intensity = (0.58 + 0.62 * cmb) * core_a;
                let fade_out = (1.0 - ht_cov).clamp(0.0, 1.0);
                let base_alpha = (scale_a * intensity * fade_out).clamp(0.0, 0.78);
                let base_size_px = if intensity > 1.48 {
                    2.0
                } else if cmb > 0.72 {
                    1.5
                } else {
                    1.0
                };

                let dot_idx = self.dots.len() as u32;
                self.dot_index[row_offset + col] = dot_idx;
                self.dots.push(CachedBaseDot {
                    grid_x: base_x as f32,
                    grid_y: base_y as f32,
                    lensed_x: snap_to_device_pixel(lensed_x, scale_factor) as f32,
                    lensed_y: snap_to_device_pixel(lensed_y, scale_factor) as f32,
                    col: col as u16,
                    row: row as u16,
                    grain,
                    core_alpha: core_a,
                    halftone_coverage: ht_cov,
                    halftone_side_px: halftone_side_px as f32,
                    base_alpha,
                    base_size_px,
                });
            }
        }

        true
    }
}

impl OrrerySimulation {
    /// 采样 10px 测量点阵（含 >20s 背景噪声 + 固定 CMB 颗粒、宽 340px 引力透镜、有向涟漪与零切缝半色调过渡带）。
    #[must_use]
    pub fn sample_dot_matrix(&self, viewport_width: f64, scale_factor: f64) -> Vec<MatrixDot> {
        let mut out = Vec::new();
        self.sample_dot_matrix_into(viewport_width, scale_factor, &mut out);
        out
    }

    /// 将 10px 测量点阵写入复用缓冲区，避免渲染热路径重复堆分配。
    pub fn sample_dot_matrix_into(
        &self,
        viewport_width: f64,
        scale_factor: f64,
        out: &mut Vec<MatrixDot>,
    ) {
        out.clear();
        let width = if viewport_width.is_finite() && viewport_width > 0.0 {
            viewport_width
        } else {
            self.last_viewport_width
        };
        let m = self.morph_m;
        let operational = m > 0.99;
        let height = if operational {
            HERO_HEIGHT_OPERATIONAL_PX
        } else {
            hero_height_for_morph(m)
        };
        let center = orrery_center(width, height, m);
        let k = core_k_for_morph(m);
        let plate_x = plate_x_for_morph(m);

        let cols = (width / DOT_GRID_SPACING_PX).ceil() as usize + 1;
        let rows = (height / DOT_GRID_SPACING_PX).ceil() as usize + 1;
        out.reserve(cols * rows);

        let ox = ((width - ((cols - 1) as f64) * DOT_GRID_SPACING_PX) * 0.5).round();
        let oy = 5.0;

        let noise_t = self.orbit_time_secs;
        let lens_l2 = (27.0 * k).powi(2);
        let lens_influence_r = 280.0 * k + 60.0;
        let clear_in = 30.0 * k;
        let clear_out = 54.0 * k;
        let max_y = if operational {
            HERO_HEIGHT_OPERATIONAL_PX
        } else {
            height + DOT_GRID_SPACING_PX * 0.5
        };

        for row in 0..rows {
            let base_y = oy + (row as f64) * DOT_GRID_SPACING_PX;
            if base_y > max_y {
                break;
            }
            for col in 0..cols {
                let base_x = ox + (col as f64) * DOT_GRID_SPACING_PX;
                if base_x > width + DOT_GRID_SPACING_PX * 0.5 {
                    break;
                }
                let base_pos = Vec2::new(base_x, base_y);

                // 0. 零切缝半色调过渡带：plate_x 从 -132 滑入 176，方格边长 PITCH * u^0.85 从 10px -> 0px
                let halftone_coverage = if plate_x > -HALFTONE_SEAM_WIDTH_PX + 1e-4 {
                    smoothstep(plate_x + HALFTONE_SEAM_WIDTH_PX, plate_x, base_x)
                } else {
                    0.0
                };

                let render_size_px = if halftone_coverage > 0.001 {
                    ((DOT_GRID_SPACING_PX * halftone_coverage.powf(0.85) * 2.0).round() * 0.5)
                        .clamp(0.0, DOT_GRID_SPACING_PX)
                } else {
                    0.0
                };

                // 完全位于实面底板左侧的格子无需再计算背景噪声与涟漪
                if halftone_coverage > 0.999 && base_x + DOT_GRID_SPACING_PX * 0.5 <= plate_x {
                    out.push(MatrixDot {
                        position: base_pos,
                        grid_position: base_pos,
                        size: DotSize::Px1,
                        render_size_px: DOT_GRID_SPACING_PX,
                        brightness: 0.0,
                        halftone_coverage: 1.0,
                        tint: NodeStatus::Neutral,
                    });
                    continue;
                }

                // 1. 缓慢背景噪声（周期 > 20s）+ 固定 CMB 颗粒
                let bg_wave = background_noise_value(base_x, base_y, noise_t);
                let grain = deterministic_unit(
                    (col as u64).wrapping_mul(997) ^ (row as u64).wrapping_mul(31),
                    42,
                );
                let cmb = bg_wave * 0.75 + grain * 0.25;

                // 2. ZenPie 核心宽域引力透镜（~340px 展开态）向外弯曲 + 紧贴核心一圈淡出
                let from_core = base_pos - center;
                let core_dist = from_core.length();
                let mut disp = Vec2::default();
                let mut core_alpha = 1.0;
                if core_dist > 1e-4 && core_dist < lens_influence_r {
                    let radial = Vec2::new(from_core.x / core_dist, from_core.y / core_dist);
                    let fall = (1.0 - core_dist / lens_influence_r).powi(2);
                    let push = (lens_l2 / core_dist.max(16.0)) * fall;
                    disp = disp + radial.scale(push);
                    core_alpha = smoothstep(clear_in, clear_out, core_dist);
                } else if core_dist <= 1e-4 {
                    core_alpha = 0.0;
                }

                // 3. 有向点阵涟漪叠加（位移 + 亮度 + 对象级状态色）
                let mut ripple_boost = 0.0;
                let mut best_ripple_energy = 0.0;
                let mut tint = NodeStatus::Neutral;
                for ripple in &self.ripples {
                    let (r_disp, r_energy) = ripple.sample_at(base_pos);
                    if r_energy > 1e-4 {
                        disp = disp + r_disp;
                        ripple_boost += r_energy;
                        if ripple.status != NodeStatus::Neutral && r_energy > best_ripple_energy {
                            best_ripple_energy = r_energy;
                            tint = ripple.status;
                        }
                    }
                }

                let final_pos = Vec2::new(
                    snap_to_device_pixel(base_pos.x + disp.x, scale_factor),
                    snap_to_device_pixel(base_pos.y + disp.y, scale_factor),
                );

                // 4. 点尺寸严格取三档（1px / 1.5px / 2px）
                let intensity = (0.58 + 0.62 * cmb + ripple_boost * 1.55) * core_alpha;
                let size = if ripple_boost > 0.40 || intensity > 1.48 {
                    DotSize::Px2
                } else if cmb > 0.72 || ripple_boost > 0.16 {
                    DotSize::Px1_5
                } else {
                    DotSize::Px1
                };

                out.push(MatrixDot {
                    position: final_pos,
                    grid_position: base_pos,
                    size,
                    render_size_px: if halftone_coverage > 0.001 {
                        render_size_px
                    } else {
                        size.as_px()
                    },
                    brightness: intensity.max(0.0),
                    halftone_coverage,
                    tint,
                });
            }
        }
    }
}
