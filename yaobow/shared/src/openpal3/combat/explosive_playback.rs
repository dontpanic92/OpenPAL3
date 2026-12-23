//! Clean-room PAL3/PAL3A `CEffExplosive` (`EffectKind::Explosive`, `0xf8038d1f`)
//! playback and GPU draw submission via the shared `ClipSpaceQuadDraw` / `QuadSubmission` pipeline.
//!
//! Recovered from `PAL3unpacked.exe` (`CEffExplosive` vtable `0x56f878`:
//! `Init` `0x4c6a70`, `Create` `0x4c6c10`, `Render` `0x4c6f20`, `Update` `0x4c7150`,
//! `CallTask` `0x4c7450`, `RunTask` `0x4c76c0`, `LoadAtlas` `0x4c7c00`,
//! `InitGeometry` `0x4c7d40`, `TriggerExplode` `0x4c7e60`, `StepExplode` `0x4c8370`).

use std::rc::Rc;

use fileformats::pal3::effect::{EffectKind, EffectTemplate, EffectTrack};

use super::{
    effect_playback::PlaybackError, particle_shapes::ParticleRng, quad_primitives::QuadDraw,
};

const MAX_TASKS: usize = 32;
const MAX_EXPLOSIVE_TILES: usize = 4096;

/// Parsed template for `EffectKind::Explosive` (`CEffExplosive`, `0xf8038d1f`).
#[derive(Debug, Clone, PartialEq)]
pub struct ExplosiveTemplate {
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
    pub tile_size: f32,
    pub max_speed: f32,
    pub min_speed: f32,
    pub base_velocity: [f32; 3],
    pub speed_falloff: f32,
}

impl ExplosiveTemplate {
    pub fn from_template(template: &EffectTemplate) -> Result<Self, PlaybackError> {
        if template.kind != EffectKind::Explosive {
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
        let tile_size = f32::from_bits(p[15]);
        let rows_f = f32::from_bits(p[16]);
        let max_speed = f32::from_bits(p[19]);
        let min_speed = f32::from_bits(p[20]);
        let base_velocity = [
            f32::from_bits(p[21]),
            f32::from_bits(p[22]),
            f32::from_bits(p[25]),
        ];
        let speed_falloff = f32::from_bits(p[23]).max(0.0);

        let all_finite = frame_speed.is_finite()
            && position_offset.iter().all(|v| v.is_finite())
            && initial_rotation_deg.iter().all(|v| v.is_finite())
            && initial_scale.is_finite()
            && cols_f.is_finite()
            && rows_f.is_finite()
            && tile_size.is_finite()
            && max_speed.is_finite()
            && min_speed.is_finite()
            && base_velocity.iter().all(|v| v.is_finite())
            && speed_falloff.is_finite();
        if !all_finite {
            return Err(PlaybackError::InvalidParameters);
        }

        let cols = (cols_f as i32).max(0) as usize;
        let rows = (rows_f as i32).max(0) as usize;
        if cols == 0 || rows == 0 || cols.saturating_mul(rows) > MAX_EXPLOSIVE_TILES {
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
            tile_size,
            max_speed,
            min_speed,
            base_velocity,
            speed_falloff,
        })
    }

    pub fn material_slot(&self) -> usize {
        2 * usize::from(!self.no_z) + usize::from(!self.additive)
    }
}

#[derive(Debug, Clone, Copy)]
struct ExplosiveTileMotion {
    velocity: [f32; 3],
    angular_velocity_deg: [f32; 3],
}

#[derive(Debug, Clone, Copy)]
struct ExplosiveTask {
    delay: f32,
    duration: f32,
    scale_x_rate: f32,
    scale_z_rate: f32,
    velocity: [f32; 3],
    orbit_axis: [f32; 3],
    orbit_radius: f32,
    orbit_speed: f32,
    rotation_speed_deg: [f32; 3],
    alpha_rate: f32,
    explode_delay: f32,
    elapsed: f32,
    started: bool,
    finished: bool,
}

impl ExplosiveTask {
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
        let alpha_rate = f(14);
        let explode_delay = f(15);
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
            && alpha_rate.is_finite()
            && explode_delay.is_finite();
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
            alpha_rate,
            explode_delay,
            elapsed: 0.0,
            started: false,
            finished: false,
        })
    }
}

/// Builds the initial `rows * cols` XZ-plane square tiles matching `CEffExplosive::InitGeometry` (`0x4c7d40`).
pub fn build_explosive_tiles(template: &ExplosiveTemplate) -> Vec<QuadDraw> {
    let mut quads = Vec::with_capacity(template.rows * template.cols);
    let s = template.tile_size;
    let x_start = -(template.cols as f32) * s * 0.5;
    let z_start = (template.rows as f32) * s * 0.5;
    for row in 0..template.rows {
        let z = z_start - (row as f32) * s;
        for col in 0..template.cols {
            let x = x_start + (col as f32) * s;
            quads.push(QuadDraw {
                primitive_slot: row * template.cols + col,
                vertices: [
                    [x, 0.0, z],
                    [x + s, 0.0, z],
                    [x + s, 0.0, z - s],
                    [x, 0.0, z - s],
                ],
                uv_rect: [0.0; 4],
                color: template.initial_color,
            });
        }
    }
    quads
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TaskClock {
    Legacy,
    AwaitingFirstScan,
    Scanned,
}

/// Runtime playback for `EffectKind::Explosive` (`CEffExplosive`, `PAL3unpacked.exe:0x4c6960..0x4c863e`).
pub struct ExplosivePlayback {
    template: Rc<ExplosiveTemplate>,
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
    exploded: bool,
    quads: Vec<QuadDraw>,
    motion: Vec<ExplosiveTileMotion>,
    tasks: Vec<ExplosiveTask>,
    clock: f32,
    task_clock: TaskClock,
    age: f32,
}

impl ExplosivePlayback {
    pub fn new(
        template: Rc<ExplosiveTemplate>,
        origin: [f32; 3],
        now: f32,
    ) -> Result<Self, PlaybackError> {
        if !now.is_finite() || origin.iter().any(|v| !v.is_finite()) {
            return Err(PlaybackError::InvalidParameters);
        }
        let mut playback = Self {
            quads: build_explosive_tiles(&template),
            motion: vec![
                ExplosiveTileMotion {
                    velocity: [0.0; 3],
                    angular_velocity_deg: [0.0; 3],
                };
                template.rows * template.cols
            ],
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
            exploded: false,
            tasks: Vec::new(),
            clock: now,
            task_clock: TaskClock::Legacy,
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
        self.task_clock = TaskClock::Legacy;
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
        self.exploded = false;
        self.quads = build_explosive_tiles(&self.template);
        for item in &mut self.motion {
            *item = ExplosiveTileMotion {
                velocity: [0.0; 3],
                angular_velocity_deg: [0.0; 3],
            };
        }
        self.apply_frame_uv_and_color();
    }

    pub fn schedule(&mut self, track: &EffectTrack) -> Result<(), PlaybackError> {
        if self.tasks.len() >= MAX_TASKS {
            return Err(PlaybackError::InvalidParameters);
        }
        self.tasks.push(ExplosiveTask::from_track(track)?);
        Ok(())
    }

    pub(super) fn defer_task_start(&mut self) {
        self.task_clock = TaskClock::AwaitingFirstScan;
    }

    pub fn texture_name(&self) -> &str {
        &self.template.texture_name
    }

    pub fn visible(&self) -> bool {
        self.visible
    }

    pub fn exploded(&self) -> bool {
        self.exploded
    }

    pub fn finished(&self) -> bool {
        self.tasks.iter().all(|task| task.finished)
    }

    pub fn advance_to(&mut self, now: f32, rng: &mut ParticleRng) -> Result<(), PlaybackError> {
        if !now.is_finite() || now < self.clock {
            return Err(PlaybackError::InvalidClock);
        }
        let dt = now - self.clock;
        self.clock = now;
        // PAL3A 0x4b7e75 queues two barriers before the payload; even with zero
        // authored delay, 0x4c3833 waits for a later scan before starting it.
        if self.task_clock == TaskClock::AwaitingFirstScan {
            self.task_clock = TaskClock::Scanned;
            return Ok(());
        }
        let scheduled_start = self.task_clock == TaskClock::Scanned;
        if scheduled_start && dt == 0.0 {
            return Ok(());
        }
        self.age += dt;

        let mut trigger_explode = false;
        let mut step_explode_dt = None;

        for task in &mut self.tasks {
            if task.finished {
                continue;
            }
            let first_step = !task.started;
            if first_step {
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
            // The start scan animates by its frame delta, but timestamps the task at now.
            if !scheduled_start || !first_step {
                task.elapsed += step_dt;
            }

            if !self.exploded
                && (task.elapsed > task.explode_delay
                    || (!scheduled_start && task.elapsed == task.explode_delay))
            {
                trigger_explode = true;
            }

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

            self.scale_x += task.scale_x_rate * step_dt;
            self.scale_z += task.scale_z_rate * step_dt;

            if task.alpha_rate != 0.0 {
                self.color_argb[0] =
                    (self.color_argb[0] + task.alpha_rate * step_dt).clamp(0.0, 255.0);
                self.packed_color = pack_argb(self.color_argb);
            }

            if self.exploded || trigger_explode {
                step_explode_dt = Some(step_dt);
            }

            if task.elapsed >= task.duration {
                task.finished = true;
            }
        }

        if trigger_explode && !self.exploded {
            self.trigger_explode(rng);
        }
        if let Some(step_dt) = step_explode_dt
            && step_dt > 0.0
        {
            self.step_explode(step_dt);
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

    fn trigger_explode(&mut self, rng: &mut ParticleRng) {
        self.exploded = true;
        let cols = self.template.cols as i32;
        let rows = self.template.rows as i32;
        let half_cols = cols / 2;
        let half_rows = rows / 2;
        let max_speed_i = self.template.max_speed as i32;
        let min_speed = self.template.min_speed;
        let falloff = self.template.speed_falloff;

        let mut idx = 0usize;
        for c in 0..cols {
            for r in 0..rows {
                if idx >= self.motion.len() {
                    break;
                }
                let radial = ((r - half_cols).abs() * (c - half_rows).abs()) as f32;
                let mut span_f = (max_speed_i as f32) - radial * falloff;
                if span_f < min_speed {
                    span_f = min_speed;
                }
                let span = (span_f.round() as i32).max(1);
                let half_span = (span / 2) as f32;

                let mut vel = [
                    (rng.next_u15() as i32 % span) as f32 - half_span,
                    (rng.next_u15() as i32 % span) as f32 - half_span,
                    (rng.next_u15() as i32 % span) as f32 - half_span,
                ];
                let len_sq = vel[0] * vel[0] + vel[1] * vel[1] + vel[2] * vel[2];
                if len_sq > 0.0 && len_sq.sqrt() < min_speed {
                    let scale = min_speed / len_sq.sqrt();
                    vel[0] *= scale;
                    vel[1] *= scale;
                    vel[2] *= scale;
                }
                vel[0] += self.template.base_velocity[0];
                vel[1] += self.template.base_velocity[1];
                vel[2] += self.template.base_velocity[2];

                let ang = [
                    ((rng.next_u15() as i32 % 160) as f32 - 80.0) * 16.0,
                    ((rng.next_u15() as i32 % 160) as f32 - 80.0) * 16.0,
                    ((rng.next_u15() as i32 % 160) as f32 - 80.0) * 16.0,
                ];
                self.motion[idx] = ExplosiveTileMotion {
                    velocity: vel,
                    angular_velocity_deg: ang,
                };
                idx += 1;
            }
        }
    }

    fn step_explode(&mut self, dt: f32) {
        for (quad, motion) in self.quads.iter_mut().zip(&self.motion) {
            let mut center = [0.0f32; 3];
            for v in &quad.vertices {
                center[0] += v[0];
                center[1] += v[1];
                center[2] += v[2];
            }
            center[0] *= 0.25;
            center[1] *= 0.25;
            center[2] *= 0.25;

            let new_center = [
                center[0] + motion.velocity[0] * dt,
                center[1] + motion.velocity[1] * dt,
                center[2] + motion.velocity[2] * dt,
            ];

            let rot = mul_matrix(
                mul_matrix(
                    rot_z_matrix(motion.angular_velocity_deg[2] * dt),
                    rot_y_matrix(motion.angular_velocity_deg[1] * dt),
                ),
                rot_x_matrix(motion.angular_velocity_deg[0] * dt),
            );

            for v in &mut quad.vertices {
                let lx = v[0] - center[0];
                let ly = v[1] - center[1];
                let lz = v[2] - center[2];
                let rx = lx * rot[0][0] + ly * rot[1][0] + lz * rot[2][0];
                let ry = lx * rot[0][1] + ly * rot[1][1] + lz * rot[2][1];
                let rz = lx * rot[0][2] + ly * rot[1][2] + lz * rot[2][2];
                v[0] = rx + new_center[0];
                v[1] = ry + new_center[1];
                v[2] = rz + new_center[2];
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

fn rot_x_matrix(deg: f32) -> [[f32; 4]; 4] {
    let (s, c) = deg.to_radians().sin_cos();
    [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, c, s, 0.0],
        [0.0, -s, c, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

fn rot_y_matrix(deg: f32) -> [[f32; 4]; 4] {
    let (s, c) = deg.to_radians().sin_cos();
    [
        [c, 0.0, -s, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [s, 0.0, c, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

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
        properties[0] = 2; // atlas_cols
        properties[1] = 2; // atlas_rows
        properties[2] = 4; // frame_count
        properties[3] = 4.0f32.to_bits(); // frame_speed
        properties[8] = 1.0f32.to_bits(); // initial_scale
        properties[9] = 0xffff_ffff; // white
        properties[11] = 1 << 8; // additive=true, no_z=false
        properties[14] = 3.0f32.to_bits(); // cols
        properties[15] = 10.0f32.to_bits(); // tile_size
        properties[16] = 2.0f32.to_bits(); // rows
        properties[19] = 120.0f32.to_bits(); // max_speed
        properties[20] = 40.0f32.to_bits(); // min_speed
        properties[22] = 50.0f32.to_bits(); // base_vel_y
        properties[23] = 2.0f32.to_bits(); // falloff
        EffectTemplate {
            id: 1,
            kind: EffectKind::Explosive,
            name: "test_explosive".to_string(),
            audio_prefix: None,
            resource_name: Some("Effect\\Texture\\test.tga".to_string()),
            properties,
        }
    }

    fn sample_track(delay: f32, duration: f32, explode_delay: f32) -> EffectTrack {
        let mut words = [0u32; 31];
        words[15] = explode_delay.to_bits();
        words[18] = delay.to_bits();
        words[19] = duration.to_bits();
        EffectTrack { words }
    }

    #[test]
    fn builds_centered_xz_tile_grid_and_subdivided_uvs() {
        let parsed = Rc::new(ExplosiveTemplate::from_template(&sample_template()).unwrap());
        assert_eq!(parsed.cols, 3);
        assert_eq!(parsed.rows, 2);
        assert_eq!(parsed.material_slot(), 2); // additive=true, no_z=false -> 2*1 + 0

        let playback = ExplosivePlayback::new(parsed, [0.0; 3], 0.0).unwrap();
        assert_eq!(playback.quads.len(), 6);
        assert_eq!(playback.quads[0].vertices[0], [-15.0, 0.0, 10.0]);
        assert_eq!(playback.quads[0].vertices[2], [-5.0, 0.0, 0.0]);
        // Atlas cell 0 is [0,0.5]..[0.5,1.0], subdivided 3x2 -> tile 0 has u=[0..1/6], v=[0.5..0.75]
        assert!((playback.quads[0].uv_rect[0] - 0.0).abs() < 1e-6);
        assert!((playback.quads[0].uv_rect[1] - 0.5).abs() < 1e-6);
        assert!((playback.quads[0].uv_rect[2] - (0.5 / 3.0)).abs() < 1e-6);
        assert!((playback.quads[0].uv_rect[3] - 0.75).abs() < 1e-6);
    }

    #[test]
    fn triggers_explosion_and_scatters_tiles_after_explode_delay() {
        let parsed = Rc::new(ExplosiveTemplate::from_template(&sample_template()).unwrap());
        let mut playback = ExplosivePlayback::new(parsed, [0.0; 3], 0.0).unwrap();
        playback.schedule(&sample_track(0.1, 1.0, 0.2)).unwrap();

        let mut rng = ParticleRng::new(7);
        playback.advance_to(0.05, &mut rng).unwrap();
        assert!(!playback.visible());
        assert!(!playback.exploded());

        let initial_v0 = playback.quads[0].vertices[0];
        playback.advance_to(0.2, &mut rng).unwrap();
        assert!(playback.visible());
        assert!(!playback.exploded());
        assert_eq!(playback.quads[0].vertices[0], initial_v0);

        playback.advance_to(0.45, &mut rng).unwrap();
        assert!(playback.exploded());
        assert_ne!(playback.quads[0].vertices[0], initial_v0);

        playback.advance_to(1.5, &mut rng).unwrap();
        assert!(playback.finished());
        assert!(!playback.visible());
    }
}
