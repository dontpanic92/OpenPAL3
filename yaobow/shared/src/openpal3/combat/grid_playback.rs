//! Clean-room PAL3/PAL3A `CEffGrid` (`EffectKind::Grid`, `0x67726964`)
//! playback and GPU draw submission via the shared `ClipSpaceQuadDraw` / `QuadSubmission` pipeline.
//!
//! Recovered from `PAL3unpacked.exe` (`CEffGrid` vtable `0x56f920`:
//! `Create` `0x4c9750`, `Init` `0x4c98f0`, `Render` `0x4c9ca0`, `Update` `0x4c9ed0`,
//! `RunTask` `0x4ca450`, `LoadAtlas` `0x4cab30`, `InitGeometry` `0x4cac70`,
//! `StitchQuads` `0x4cad10`, `DeformXZ` `0x4cb000`, `DeformY` `0x4cb0c0`).

use std::rc::Rc;

use fileformats::pal3::effect::{EffectKind, EffectTemplate, EffectTrack};

use super::{effect_playback::PlaybackError, quad_primitives::QuadDraw};

const MAX_TASKS: usize = 32;
const MAX_GRID_QUADS: usize = 4096;

/// Parsed template for `EffectKind::Grid` (`CEffGrid`).
#[derive(Debug, Clone, PartialEq)]
pub struct GridTemplate {
    pub texture_name: String,
    pub atlas: [[f32; 4]; 256],
    pub frame_count: u8,
    pub frame_speed: f32,
    pub position_offset: [f32; 3],
    pub initial_rotation_deg: [f32; 3],
    pub initial_scale: f32,
    pub initial_color: u32,
    pub additive: bool,
    pub no_z: bool,
    pub cols: usize,
    pub rows: usize,
    pub cell_size: f32,
    pub xz_amplitude: f32,
    pub xz_frequency: f32,
    pub y_amplitude: f32,
    pub y_frequency: f32,
}

impl GridTemplate {
    pub fn from_template(template: &EffectTemplate) -> Result<Self, PlaybackError> {
        if template.kind != EffectKind::Grid {
            return Err(PlaybackError::UnsupportedKind);
        }
        let texture_name = template
            .resource_name
            .as_deref()
            .filter(|name| !name.is_empty())
            .ok_or(PlaybackError::InvalidParameters)?
            .to_string();

        let p = &template.properties;
        let atlas_cols = p[0] as i32;
        let atlas_rows = p[1] as i32;
        if atlas_cols <= 0 || atlas_rows <= 0 {
            return Err(PlaybackError::InvalidParameters);
        }
        let atlas = build_atlas(atlas_cols, atlas_rows)?;
        let frame_count = (p[2] & 0xff) as u8;
        let frame_speed = f32::from_bits(p[3]);
        let position_offset = [
            f32::from_bits(p[4]),
            f32::from_bits(p[5]),
            f32::from_bits(p[6]),
        ];
        let initial_rotation_deg = [
            f32::from_bits(p[12]),
            f32::from_bits(p[7]),
            f32::from_bits(p[13]),
        ];
        let initial_scale = f32::from_bits(p[8]);
        let initial_color = p[9];
        let flags = p[11];
        let additive = ((flags >> 8) & 0xff) != 0;
        let no_z = ((flags >> 24) & 0xff) != 0;
        let cols_f = f32::from_bits(p[14]);
        let cell_size = f32::from_bits(p[15]);
        let rows_f = f32::from_bits(p[16]);
        let xz_amplitude = f32::from_bits(p[19]);
        let xz_frequency = f32::from_bits(p[20]);
        let y_frequency = f32::from_bits(p[21]);
        let y_amplitude = f32::from_bits(p[25]);

        let all_finite = frame_speed.is_finite()
            && position_offset.iter().all(|v| v.is_finite())
            && initial_rotation_deg.iter().all(|v| v.is_finite())
            && initial_scale.is_finite()
            && cols_f.is_finite()
            && rows_f.is_finite()
            && cell_size.is_finite()
            && xz_amplitude.is_finite()
            && xz_frequency.is_finite()
            && y_amplitude.is_finite()
            && y_frequency.is_finite();
        if !all_finite {
            return Err(PlaybackError::InvalidParameters);
        }

        let cols = (cols_f as i32).max(0) as usize;
        let rows = (rows_f as i32).max(0) as usize;
        if cols == 0 || rows == 0 || cols.saturating_mul(rows) > MAX_GRID_QUADS {
            return Err(PlaybackError::InvalidParameters);
        }

        Ok(Self {
            texture_name,
            atlas,
            frame_count,
            frame_speed,
            position_offset,
            initial_rotation_deg,
            initial_scale,
            initial_color,
            additive,
            no_z,
            cols,
            rows,
            cell_size,
            xz_amplitude,
            xz_frequency,
            y_amplitude,
            y_frequency,
        })
    }

    pub fn material_slot(&self) -> usize {
        2 * usize::from(!self.no_z) + usize::from(!self.additive)
    }
}

#[derive(Debug, Clone, Copy)]
struct GridTask {
    delay: f32,
    duration: f32,
    scale_x_rate: f32,
    scale_z_rate: f32,
    velocity: [f32; 3],
    orbit_axis: [f32; 3],
    orbit_radius: f32,
    orbit_speed: f32,
    rotation_speed_deg: [f32; 3],
    color_rates: [f32; 4],
    elapsed: f32,
    started: bool,
    finished: bool,
}

impl GridTask {
    fn from_track(track: &EffectTrack) -> Result<Self, PlaybackError> {
        let w = &track.words;
        let f = |idx: usize| f32::from_bits(w[idx]);
        let delay = f(18);
        let duration = f(19);
        let scale_x_rate = f(0);
        let velocity = [f(1), f(2), f(3)];
        let orbit_axis = [f(5), f(6), f(7)];
        let orbit_radius = f(8);
        let orbit_speed = f(9);
        let rotation_speed_deg = [f(10), f(11), f(12)];
        let color_rates = [f(14), f(15), f(16), f(17)];
        let scale_z_rate = f(21);

        let all_finite = delay.is_finite()
            && duration.is_finite()
            && scale_x_rate.is_finite()
            && scale_z_rate.is_finite()
            && velocity.iter().all(|v| v.is_finite())
            && orbit_axis.iter().all(|v| v.is_finite())
            && orbit_radius.is_finite()
            && orbit_speed.is_finite()
            && rotation_speed_deg.iter().all(|v| v.is_finite())
            && color_rates.iter().all(|v| v.is_finite());
        if !all_finite || delay < 0.0 || duration < 0.0 {
            return Err(PlaybackError::InvalidParameters);
        }

        Ok(Self {
            delay,
            duration,
            scale_x_rate,
            scale_z_rate,
            velocity,
            orbit_axis,
            orbit_radius,
            orbit_speed,
            rotation_speed_deg,
            color_rates,
            elapsed: 0.0,
            started: false,
            finished: false,
        })
    }
}

fn build_rest_grid(template: &GridTemplate) -> Vec<[f32; 3]> {
    let mut verts = Vec::with_capacity((template.rows + 1) * (template.cols + 1));
    let s = template.cell_size;
    let x_start = -(template.cols as f32) * s * 0.5;
    let z_start = (template.rows as f32) * s * 0.5;
    for r in 0..=template.rows {
        let z = z_start - (r as f32) * s;
        for c in 0..=template.cols {
            let x = x_start + (c as f32) * s;
            verts.push([x, 0.0, z]);
        }
    }
    verts
}

/// Runtime playback for `EffectKind::Grid` (`CEffGrid`).
pub struct GridPlayback {
    template: Rc<GridTemplate>,
    origin: [f32; 3],
    position: [f32; 3],
    offset_pos: [f32; 3],
    rotation_deg: [f32; 3],
    scale_x: f32,
    scale_z: f32,
    color_argb: [f32; 4],
    packed_color: u32,
    frame_cursor: f32,
    visible: bool,
    rest_grid: Vec<[f32; 3]>,
    work_grid: Vec<[f32; 3]>,
    quads: Vec<QuadDraw>,
    tasks: Vec<GridTask>,
    clock: f32,
    age: f32,
}

impl GridPlayback {
    pub fn new(
        template: Rc<GridTemplate>,
        origin: [f32; 3],
        now: f32,
    ) -> Result<Self, PlaybackError> {
        if !now.is_finite() || origin.iter().any(|v| !v.is_finite()) {
            return Err(PlaybackError::InvalidParameters);
        }
        let rest_grid = build_rest_grid(&template);
        let work_grid = rest_grid.clone();
        let quads = (0..template.rows * template.cols)
            .map(|slot| QuadDraw {
                primitive_slot: slot,
                vertices: [[0.0; 3]; 4],
                uv_rect: [0.0; 4],
                color: template.initial_color,
            })
            .collect();
        let mut playback = Self {
            origin,
            position: [0.0; 3],
            offset_pos: [0.0; 3],
            rotation_deg: template.initial_rotation_deg,
            scale_x: template.initial_scale,
            scale_z: template.initial_scale,
            color_argb: unpack_argb(template.initial_color),
            packed_color: template.initial_color,
            frame_cursor: 0.0,
            visible: false,
            rest_grid,
            work_grid,
            quads,
            tasks: Vec::new(),
            clock: now,
            age: 0.0,
            template,
        };
        playback.reset_state(origin);
        Ok(playback)
    }

    pub fn reset(&mut self, origin: [f32; 3], now: f32) -> Result<(), PlaybackError> {
        if !now.is_finite() || origin.iter().any(|v| !v.is_finite()) {
            return Err(PlaybackError::InvalidParameters);
        }
        self.origin = origin;
        self.clock = now;
        self.age = 0.0;
        self.tasks.clear();
        self.reset_state(origin);
        Ok(())
    }

    fn reset_state(&mut self, origin: [f32; 3]) {
        self.position = [
            origin[0] + self.template.position_offset[0],
            origin[1] + self.template.position_offset[1],
            origin[2] + self.template.position_offset[2],
        ];
        self.offset_pos = [0.0; 3];
        self.rotation_deg = self.template.initial_rotation_deg;
        self.scale_x = self.template.initial_scale;
        self.scale_z = self.template.initial_scale;
        self.color_argb = unpack_argb(self.template.initial_color);
        self.packed_color = self.template.initial_color;
        self.frame_cursor = 0.0;
        self.visible = false;
        self.work_grid.copy_from_slice(&self.rest_grid);
        self.stitch_quads();
        self.apply_frame_uv_and_color();
    }

    pub fn schedule(&mut self, track: &EffectTrack) -> Result<(), PlaybackError> {
        if self.tasks.len() >= MAX_TASKS {
            return Err(PlaybackError::InvalidParameters);
        }
        self.tasks.push(GridTask::from_track(track)?);
        Ok(())
    }

    pub fn texture_name(&self) -> &str {
        &self.template.texture_name
    }

    pub fn visible(&self) -> bool {
        self.visible
    }

    pub fn finished(&self) -> bool {
        self.tasks.iter().all(|task| task.finished)
    }

    pub fn advance_to(&mut self, now: f32) -> Result<(), PlaybackError> {
        if !now.is_finite() || now < self.clock {
            return Err(PlaybackError::InvalidClock);
        }
        let dt = now - self.clock;
        self.clock = now;
        self.age += dt;

        let mut deform_mesh = false;

        for task in &mut self.tasks {
            if task.finished {
                continue;
            }
            if !task.started {
                if self.age < task.delay {
                    continue;
                }
                task.started = true;
                self.visible = true;
            }

            let step_dt = if task.duration > 0.0 {
                let remaining = (task.duration - task.elapsed).max(0.0);
                dt.min(remaining)
            } else {
                0.0
            };
            task.elapsed += step_dt;

            for axis in 0..3 {
                self.rotation_deg[axis] += task.rotation_speed_deg[axis] * step_dt;
                self.position[axis] += task.velocity[axis] * step_dt;
            }

            if task.orbit_radius != 0.0 {
                let angle_rad = (task.orbit_speed * task.elapsed).to_radians();
                self.offset_pos = rotate_point_about_axis(
                    [0.0, 0.0, task.orbit_radius],
                    task.orbit_axis,
                    angle_rad,
                );
            }

            if task.color_rates.iter().any(|&rate| rate != 0.0) {
                for ch in 0..4 {
                    self.color_argb[ch] =
                        (self.color_argb[ch] + task.color_rates[ch] * step_dt).clamp(0.0, 255.0);
                }
                self.packed_color = pack_argb(self.color_argb);
            }

            self.scale_x += task.scale_x_rate * step_dt;
            self.scale_z += task.scale_z_rate * step_dt;
            deform_mesh = true;

            if task.elapsed >= task.duration {
                task.finished = true;
            }
        }

        if deform_mesh {
            self.deform_and_stitch();
        }
        if self.visible {
            self.frame_cursor += dt * self.template.frame_speed;
            self.apply_frame_uv_and_color();
        }
        if self.finished() {
            self.visible = false;
        }
        Ok(())
    }

    /// Native `CEffMeteor` deformation (`0x4cb000` XZ ripple + `0x4cb0c0` Y wave + `0x4cad10` stitch).
    fn deform_and_stitch(&mut self) {
        self.work_grid.copy_from_slice(&self.rest_grid);
        let t = self.clock;
        let xz_amp = self.template.xz_amplitude;
        let xz_freq = self.template.xz_frequency;
        let y_amp = self.template.y_amplitude;
        let y_freq = self.template.y_frequency;
        let stride = self.template.cols + 1;

        for r in 0..=self.template.rows {
            let rf = (r as f32) + 1.0;
            for c in 0..=self.template.cols {
                let cf = (c as f32) + 1.0;
                let s = ((cf + t) * xz_freq + rf).sin();
                let co = ((rf + t) * xz_freq + cf).cos();
                let v = &mut self.work_grid[r * stride + c];
                v[0] += (s - co) * xz_amp;
                v[2] += (s + co) * xz_amp;
                v[1] += (t * y_freq + (c as f32)).sin() * y_amp;
            }
        }
        self.stitch_quads();
    }

    fn stitch_quads(&mut self) {
        let stride = self.template.cols + 1;
        let mut idx = 0usize;
        for r in 0..self.template.rows {
            for c in 0..self.template.cols {
                let v00 = self.work_grid[r * stride + c];
                let v01 = self.work_grid[r * stride + c + 1];
                let v11 = self.work_grid[(r + 1) * stride + c + 1];
                let v10 = self.work_grid[(r + 1) * stride + c];
                self.quads[idx].vertices = [v00, v01, v11, v10];
                idx += 1;
            }
        }
    }

    fn apply_frame_uv_and_color(&mut self) {
        let frame_idx = if self.template.frame_count == 0 {
            0
        } else {
            (self.frame_cursor.round().abs() as usize) % usize::from(self.template.frame_count)
        };
        let cell = self.template.atlas[frame_idx];
        let du = (cell[2] - cell[0]) / (self.template.cols as f32);
        let dv = (cell[3] - cell[1]) / (self.template.rows as f32);
        let color = self.packed_color;

        let mut idx = 0usize;
        for row in 0..self.template.rows {
            let v0 = cell[1] + (row as f32) * dv;
            let v1 = v0 + dv;
            for col in 0..self.template.cols {
                let u0 = cell[0] + (col as f32) * du;
                let u1 = u0 + du;
                if let Some(quad) = self.quads.get_mut(idx) {
                    quad.uv_rect = [u0, v0, u1, v1];
                    quad.color = color;
                }
                idx += 1;
            }
        }
    }

    #[cfg(not(vita))]
    fn render_transform(&self, view: [[f32; 4]; 4]) -> [[f32; 4]; 4] {
        let scale = [
            [self.scale_x, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, self.scale_z, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        let rx = rot_x_matrix(self.rotation_deg[0]);
        let ry = rot_y_matrix(self.rotation_deg[1]);
        let rz = rot_z_matrix(self.rotation_deg[2]);
        let translate = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [
                self.position[0] + self.offset_pos[0],
                self.position[1] + self.offset_pos[1],
                self.position[2] + self.offset_pos[2],
                1.0,
            ],
        ];
        let m = mul_matrix(scale, rz);
        let m = mul_matrix(m, ry);
        let m = mul_matrix(m, rx);
        let m = mul_matrix(m, translate);
        mul_matrix(m, view)
    }

    #[cfg(not(vita))]
    pub(super) fn prepare_draws(
        &self,
        view: [[f32; 4]; 4],
        projection: &super::quad_projection::QuadProjection,
        texture: std::sync::Arc<radiance::rendering::TextureDef>,
        context: super::quad_material::QuadRenderContext,
        out: &mut Vec<radiance::rendering::ClipSpaceQuadDraw>,
    ) -> Result<(), PlaybackError> {
        if !self.visible || self.quads.is_empty() {
            return Ok(());
        }
        let submission = super::quad_draw::QuadSubmission {
            material_slot: self.template.material_slot(),
            transform: self.render_transform(view),
            quads: &self.quads,
        };
        let draw = submission.gpu_draw(projection, texture, context)?;
        out.try_reserve(1)
            .map_err(|_| PlaybackError::AllocationFailed)?;
        out.push(draw);
        Ok(())
    }
}

fn build_atlas(cols: i32, rows: i32) -> Result<[[f32; 4]; 256], PlaybackError> {
    if cols <= 0 || rows <= 0 {
        return Err(PlaybackError::InvalidParameters);
    }
    let du = 1.0_f32 / (cols as f32);
    let dv = 1.0_f32 / (rows as f32);
    let mut cells = [[0.0_f32; 4]; 256];
    let mut index = 0usize;
    for r in 0..rows {
        let v1 = 1.0_f32 - (r as f32) * dv;
        let v0 = v1 - dv;
        for c in 0..cols {
            if index >= cells.len() {
                break;
            }
            let u0 = (c as f32) * du;
            let u1 = u0 + du;
            cells[index] = [u0, v0, u1, v1];
            index += 1;
        }
    }
    Ok(cells)
}

#[cfg(not(vita))]
fn mul_matrix(lhs: [[f32; 4]; 4], rhs: [[f32; 4]; 4]) -> [[f32; 4]; 4] {
    let mut out = [[0.0_f32; 4]; 4];
    for r in 0..4 {
        for c in 0..4 {
            out[r][c] = lhs[r][0] * rhs[0][c]
                + lhs[r][1] * rhs[1][c]
                + lhs[r][2] * rhs[2][c]
                + lhs[r][3] * rhs[3][c];
        }
    }
    out
}

#[cfg(not(vita))]
fn rot_x_matrix(deg: f32) -> [[f32; 4]; 4] {
    let (s, c) = deg.to_radians().sin_cos();
    [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, c, s, 0.0],
        [0.0, -s, c, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

#[cfg(not(vita))]
fn rot_y_matrix(deg: f32) -> [[f32; 4]; 4] {
    let (s, c) = deg.to_radians().sin_cos();
    [
        [c, 0.0, -s, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [s, 0.0, c, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

#[cfg(not(vita))]
fn rot_z_matrix(deg: f32) -> [[f32; 4]; 4] {
    let (s, c) = deg.to_radians().sin_cos();
    [
        [c, s, 0.0, 0.0],
        [-s, c, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

fn unpack_argb(color: u32) -> [f32; 4] {
    [
        ((color >> 24) & 0xff) as f32,
        ((color >> 16) & 0xff) as f32,
        ((color >> 8) & 0xff) as f32,
        (color & 0xff) as f32,
    ]
}

fn pack_argb(argb: [f32; 4]) -> u32 {
    let a = argb[0].clamp(0.0, 255.0) as u32;
    let r = argb[1].clamp(0.0, 255.0) as u32;
    let g = argb[2].clamp(0.0, 255.0) as u32;
    let b = argb[3].clamp(0.0, 255.0) as u32;
    (a << 24) | (r << 16) | (g << 8) | b
}

fn rotate_point_about_axis(point: [f32; 3], axis: [f32; 3], angle_rad: f32) -> [f32; 3] {
    let len_sq = axis[0] * axis[0] + axis[1] * axis[1] + axis[2] * axis[2];
    if len_sq <= f32::EPSILON {
        return point;
    }
    let inv = len_sq.sqrt().recip();
    let k = [axis[0] * inv, axis[1] * inv, axis[2] * inv];
    let (s, c) = angle_rad.sin_cos();
    let dot = k[0] * point[0] + k[1] * point[1] + k[2] * point[2];
    let cross = [
        k[1] * point[2] - k[2] * point[1],
        k[2] * point[0] - k[0] * point[2],
        k[0] * point[1] - k[1] * point[0],
    ];
    [
        point[0] * c + cross[0] * s + k[0] * dot * (1.0 - c),
        point[1] * c + cross[1] * s + k[1] * dot * (1.0 - c),
        point[2] * c + cross[2] * s + k[2] * dot * (1.0 - c),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_template() -> EffectTemplate {
        let mut properties = [0u32; 28];
        properties[0] = 1; // atlas_cols
        properties[1] = 1; // atlas_rows
        properties[2] = 1; // frame_count
        properties[3] = 1.0f32.to_bits();
        properties[8] = 1.0f32.to_bits();
        properties[9] = 0xffff_ffff;
        properties[11] = 1 << 8; // additive=true, no_z=false
        properties[14] = 2.0f32.to_bits(); // cols
        properties[15] = 10.0f32.to_bits(); // cell_size
        properties[16] = 2.0f32.to_bits(); // rows
        properties[19] = 3.0f32.to_bits(); // xz_amplitude
        properties[20] = 2.0f32.to_bits(); // xz_frequency
        properties[21] = 4.0f32.to_bits(); // y_frequency
        properties[25] = 5.0f32.to_bits(); // y_amplitude
        EffectTemplate {
            id: 2,
            kind: EffectKind::Grid,
            name: "test_grid".to_string(),
            audio_prefix: None,
            resource_name: Some("Effect\\Texture\\grid.tga".to_string()),
            properties,
        }
    }

    fn sample_track(delay: f32, duration: f32) -> EffectTrack {
        let mut words = [0u32; 31];
        words[18] = delay.to_bits();
        words[19] = duration.to_bits();
        EffectTrack { words }
    }

    #[test]
    fn stitches_shared_vertex_grid_and_deforms_with_waves() {
        let parsed = Rc::new(GridTemplate::from_template(&sample_template()).unwrap());
        let mut playback = GridPlayback::new(parsed, [0.0; 3], 0.0).unwrap();
        playback.schedule(&sample_track(0.0, 1.0)).unwrap();

        assert_eq!(playback.quads.len(), 4);
        assert_eq!(playback.quads[0].vertices[1], playback.quads[1].vertices[0]);
        let rest_v0 = playback.quads[0].vertices[0];

        playback.advance_to(0.25).unwrap();
        assert!(playback.visible());
        assert_ne!(playback.quads[0].vertices[0], rest_v0);
        // Shared edge vertex between quad[0] and quad[1] remains stitched after deformation
        assert_eq!(playback.quads[0].vertices[1], playback.quads[1].vertices[0]);

        playback.advance_to(1.25).unwrap();
        assert!(playback.finished());
        assert!(!playback.visible());
    }
}
