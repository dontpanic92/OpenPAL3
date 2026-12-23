//! Clean-room PAL3/PAL3A `EffectKind::Meteor` (`0x4cdda041`, native `CEffMeteor`
//! in `EffMeteor.cpp`) playback and GPU draw submission via the shared
//! `ClipSpaceQuadDraw` / `QuadSubmission` pipeline.
//!
//! Recovered from `PAL3unpacked.exe` (`0x56f978`: `Create` `0x4cb5e0`, `Init`
//! `0x4cb800`, `Render` `0x4cbc50`, `Update` `0x4cbfc0`, `RunTask` `0x4cc4c0`,
//! `Launch` `0x4ccda0`, `Step` `0x4ccef0`, `CMeteorTail` `0x4cd0d0..0x4cd7d4`).

use std::{collections::VecDeque, rc::Rc};

use fileformats::pal3::effect::{EffectKind, EffectTemplate, EffectTrack};

use super::{effect_playback::PlaybackError, quad_primitives::QuadDraw};

const MAX_TASKS: usize = 32;
const MAX_METEORS: usize = 256;
const MAX_TAIL_SEGMENTS: usize = 4096;
const FIXED_SUBSTEP: f32 = 0.02;

/// Parsed template for `EffectKind::Meteor` (native `CEffMeteor`).
#[derive(Debug, Clone, PartialEq)]
pub struct MeteorTemplate {
    pub texture_name: String,
    pub atlas: [[f32; 4]; 256],
    pub frame_count: u8,
    pub frame_speed: f32,
    pub position_offset: [f32; 3],
    pub target_offset: [f32; 3],
    pub initial_rotation_deg: [f32; 3],
    pub initial_scale: f32,
    pub initial_color: u32,
    pub additive: bool,
    pub no_z: bool,
    pub count: usize,
    pub show_head: bool,
    pub tail_segments: usize,
    pub tail_base_width: f32,
    pub tail_alpha_decay: f32,
    pub tail_width_decay: f32,
    pub tail_base_alpha: f32,
    pub launch_vel_x: f32,
    pub launch_spread_y: f32,
    pub launch_spread_z: f32,
}

impl MeteorTemplate {
    pub fn from_template(template: &EffectTemplate) -> Result<Self, PlaybackError> {
        if template.kind != EffectKind::Meteor {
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
        let count_f = f32::from_bits(p[14]);
        let tail_base_width = f32::from_bits(p[15]);
        let tail_segments_f = f32::from_bits(p[16]);
        let launch_spread_y = f32::from_bits(p[17]);
        let launch_spread_z = f32::from_bits(p[18]);
        let tail_alpha_decay = f32::from_bits(p[19]);
        let tail_width_decay = f32::from_bits(p[20]);
        let target_offset = [
            f32::from_bits(p[21]),
            f32::from_bits(p[22]),
            f32::from_bits(p[23]),
        ];
        let launch_vel_x = f32::from_bits(p[24]);
        let tail_base_alpha = f32::from_bits(p[25]);

        let all_finite = frame_speed.is_finite()
            && position_offset.iter().all(|v| v.is_finite())
            && target_offset.iter().all(|v| v.is_finite())
            && initial_rotation_deg.iter().all(|v| v.is_finite())
            && initial_scale.is_finite()
            && count_f.is_finite()
            && tail_base_width.is_finite()
            && tail_segments_f.is_finite()
            && launch_spread_y.is_finite()
            && launch_spread_z.is_finite()
            && tail_alpha_decay.is_finite()
            && tail_width_decay.is_finite()
            && launch_vel_x.is_finite()
            && tail_base_alpha.is_finite();
        if !all_finite {
            return Err(PlaybackError::InvalidParameters);
        }

        let count = (count_f as i32).unsigned_abs() as usize;
        let show_head = count_f > 0.0;
        let tail_segments = (tail_segments_f as i32).max(0) as usize;
        if count == 0 || count > MAX_METEORS || tail_segments > MAX_TAIL_SEGMENTS {
            return Err(PlaybackError::InvalidParameters);
        }

        Ok(Self {
            texture_name,
            atlas,
            frame_count,
            frame_speed,
            position_offset,
            target_offset,
            initial_rotation_deg,
            initial_scale,
            initial_color,
            additive,
            no_z,
            count,
            show_head,
            tail_segments,
            tail_base_width,
            tail_alpha_decay,
            tail_width_decay,
            tail_base_alpha,
            launch_vel_x,
            launch_spread_y,
            launch_spread_z,
        })
    }

    pub fn head_material_slot(&self) -> usize {
        2 * usize::from(!self.no_z) + usize::from(!self.additive)
    }
}

#[derive(Debug, Clone, Copy)]
struct MeteorTask {
    delay: f32,
    duration: f32,
    scale_x_rate: f32,
    scale_y_rate: f32,
    velocity: [f32; 3],
    orbit_axis: [f32; 3],
    orbit_radius: f32,
    orbit_speed: f32,
    rotation_speed_deg: [f32; 3],
    color_rates: [f32; 4],
    launch_delay: f32,
    launched: bool,
    elapsed: f32,
    started: bool,
    finished: bool,
}

impl MeteorTask {
    fn from_track(track: &EffectTrack) -> Result<Self, PlaybackError> {
        let w = &track.words;
        let f = |idx: usize| f32::from_bits(w[idx]);
        let scale_x_rate = f(0);
        let velocity = [f(1), f(2), f(3)];
        let orbit_axis = [f(5), f(6), f(7)];
        let orbit_radius = f(8);
        let orbit_speed = f(9);
        let rotation_speed_deg = [f(10), f(11), f(12)];
        let color_rates = [f(14), f(15), f(16), f(17)];
        let launch_delay = f(15);
        let delay = f(18);
        let duration = f(19);
        let scale_y_rate = f(21);

        let all_finite = delay.is_finite()
            && duration.is_finite()
            && scale_x_rate.is_finite()
            && scale_y_rate.is_finite()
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
            scale_y_rate,
            velocity,
            orbit_axis,
            orbit_radius,
            orbit_speed,
            rotation_speed_deg,
            color_rates,
            launch_delay,
            launched: false,
            elapsed: 0.0,
            started: false,
            finished: false,
        })
    }
}

#[derive(Debug, Clone, Copy)]
struct MeteorBody {
    pos: [f32; 3],
    vel: [f32; 3],
    target: [f32; 3],
}

#[derive(Debug, Clone, Copy)]
struct TailNode {
    pos: [f32; 3],
    alpha: f32,
    width: f32,
    dt: f32,
}

#[derive(Debug, Clone)]
struct MeteorTail {
    capacity: usize,
    nodes: VecDeque<TailNode>,
}

impl MeteorTail {
    fn new(capacity: usize) -> Self {
        Self {
            capacity,
            nodes: VecDeque::with_capacity(capacity),
        }
    }

    fn clear(&mut self) {
        self.nodes.clear();
    }

    fn push(&mut self, pos: [f32; 3], base_alpha: f32, base_width: f32, dt: f32) {
        if self.capacity < 2 {
            return;
        }
        if self.nodes.len() >= self.capacity {
            self.nodes.pop_back();
        }
        self.nodes.push_front(TailNode {
            pos,
            alpha: base_alpha,
            width: base_width,
            dt,
        });
    }

    fn update_decay(
        &mut self,
        base_alpha: f32,
        alpha_decay: f32,
        base_width: f32,
        width_decay: f32,
    ) {
        let mut age = 0.0f32;
        for node in &mut self.nodes {
            node.alpha = (base_alpha - age * alpha_decay).clamp(0.0, 255.0);
            node.width = (base_width - age * width_decay).max(0.0);
            age += node.dt;
        }
    }
}

/// Runtime playback for `EffectKind::Meteor` (native `CEffMeteor`).
pub struct MeteorPlayback {
    template: Rc<MeteorTemplate>,
    origin: [f32; 3],
    position: [f32; 3],
    target: [f32; 3],
    offset_pos: [f32; 3],
    rotation_deg: [f32; 3],
    scale_x: f32,
    scale_y: f32,
    color_argb: [f32; 4],
    packed_color: u32,
    tail_alpha: f32,
    frame_cursor: f32,
    substep_accum: f32,
    visible: bool,
    bodies: Vec<MeteorBody>,
    tails: Vec<MeteorTail>,
    head_uv: [f32; 4],
    tasks: Vec<MeteorTask>,
    clock: f32,
    age: f32,
}

impl MeteorPlayback {
    pub fn new(
        template: Rc<MeteorTemplate>,
        origin: [f32; 3],
        now: f32,
    ) -> Result<Self, PlaybackError> {
        if !now.is_finite() || origin.iter().any(|v| !v.is_finite()) {
            return Err(PlaybackError::InvalidParameters);
        }
        let bodies = vec![
            MeteorBody {
                pos: [0.0; 3],
                vel: [0.0; 3],
                target: [0.0; 3],
            };
            template.count
        ];
        let tails = (0..template.count)
            .map(|_| MeteorTail::new(template.tail_segments))
            .collect();
        let mut playback = Self {
            origin,
            position: [0.0; 3],
            target: [0.0; 3],
            offset_pos: [0.0; 3],
            rotation_deg: template.initial_rotation_deg,
            scale_x: template.initial_scale,
            scale_y: template.initial_scale,
            color_argb: unpack_argb(template.initial_color),
            packed_color: template.initial_color,
            tail_alpha: template.tail_base_alpha,
            frame_cursor: 0.0,
            substep_accum: 0.0,
            visible: false,
            bodies,
            tails,
            head_uv: template.atlas[0],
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
        self.target = [
            origin[0] + self.template.target_offset[0],
            origin[1] + self.template.target_offset[1],
            origin[2] + self.template.target_offset[2],
        ];
        self.offset_pos = [0.0; 3];
        self.rotation_deg = self.template.initial_rotation_deg;
        self.scale_x = self.template.initial_scale;
        self.scale_y = self.template.initial_scale;
        self.color_argb = unpack_argb(self.template.initial_color);
        self.packed_color = self.template.initial_color;
        self.tail_alpha = self.template.tail_base_alpha;
        self.frame_cursor = 0.0;
        self.substep_accum = 0.0;
        self.visible = false;
        self.head_uv = self.template.atlas[0];
        for body in &mut self.bodies {
            body.pos = self.position;
            body.vel = [0.0; 3];
            body.target = self.target;
        }
        for tail in &mut self.tails {
            tail.clear();
        }
    }

    pub fn schedule(&mut self, track: &EffectTrack) -> Result<(), PlaybackError> {
        if self.tasks.len() >= MAX_TASKS {
            return Err(PlaybackError::InvalidParameters);
        }
        self.tasks.push(MeteorTask::from_track(track)?);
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

    fn launch_bodies(&mut self) {
        let count = self.template.count;
        for (idx, body) in self.bodies.iter_mut().enumerate() {
            body.pos = self.position;
            body.target = self.target;
            let (vy, vz) = if count == 1 {
                (self.template.launch_spread_y, self.template.launch_spread_z)
            } else {
                let angle = (idx as f32) * std::f32::consts::TAU / (count as f32);
                let (s, c) = angle.sin_cos();
                (
                    s * self.template.launch_spread_y,
                    c * self.template.launch_spread_z,
                )
            };
            body.vel = [self.template.launch_vel_x, vy, vz];
        }
        for tail in &mut self.tails {
            tail.clear();
        }
        self.substep_accum = 0.0;
    }

    fn step_bodies(&mut self, dt: f32) {
        self.substep_accum += dt;
        let steps = (self.substep_accum / FIXED_SUBSTEP).floor() as usize;
        self.substep_accum -= (steps as f32) * FIXED_SUBSTEP;
        for _ in 0..steps.min(32) {
            for (body, tail) in self.bodies.iter_mut().zip(&mut self.tails) {
                let acc = [
                    body.target[0] - body.pos[0],
                    body.target[1] - body.pos[1],
                    body.target[2] - body.pos[2],
                ];
                for axis in 0..3 {
                    body.vel[axis] += acc[axis] * FIXED_SUBSTEP;
                    body.pos[axis] += body.vel[axis] * FIXED_SUBSTEP;
                }
                tail.push(
                    body.pos,
                    self.tail_alpha,
                    self.template.tail_base_width,
                    FIXED_SUBSTEP,
                );
            }
        }
    }

    pub fn advance_to(&mut self, now: f32) -> Result<(), PlaybackError> {
        if !now.is_finite() || now < self.clock {
            return Err(PlaybackError::InvalidClock);
        }
        let dt = now - self.clock;
        self.clock = now;
        self.age += dt;

        let mut should_launch = false;
        let mut step_dt_sum = 0.0f32;
        let mut clear_tails = false;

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

            if !task.launched && task.elapsed >= task.launch_delay.max(0.0) {
                should_launch = true;
                task.launched = true;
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
            if task.color_rates.iter().any(|&rate| rate != 0.0) {
                for ch in 0..4 {
                    self.color_argb[ch] =
                        (self.color_argb[ch] + task.color_rates[ch] * step_dt).clamp(0.0, 255.0);
                }
                self.tail_alpha =
                    (self.tail_alpha + task.color_rates[0] * step_dt).clamp(0.0, 255.0);
                self.packed_color = pack_argb(self.color_argb);
            }
            self.scale_x += task.scale_x_rate * step_dt;
            self.scale_y += task.scale_y_rate * step_dt;
            if task.launched {
                step_dt_sum += step_dt;
            }

            if task.elapsed >= task.duration {
                clear_tails = true;
                task.finished = true;
            }
        }

        if should_launch {
            self.launch_bodies();
        }
        if step_dt_sum > 0.0 {
            self.step_bodies(step_dt_sum);
        }
        if self.visible {
            for tail in &mut self.tails {
                tail.update_decay(
                    self.tail_alpha,
                    self.template.tail_alpha_decay,
                    self.template.tail_base_width,
                    self.template.tail_width_decay,
                );
            }
            if self.template.show_head {
                self.frame_cursor += dt * self.template.frame_speed;
                let frame_idx = if self.template.frame_count == 0 {
                    0
                } else {
                    (self.frame_cursor.round().abs() as usize)
                        % usize::from(self.template.frame_count)
                };
                self.head_uv = self.template.atlas[frame_idx];
            }
        }
        if clear_tails {
            for tail in &mut self.tails {
                tail.clear();
            }
        }
        if self.finished() {
            self.visible = false;
        }
        Ok(())
    }

    #[cfg(not(vita))]
    pub(super) fn prepare_draws(
        &self,
        view: [[f32; 4]; 4],
        camera_pos: [f32; 3],
        projection: &super::quad_projection::QuadProjection,
        texture: std::sync::Arc<radiance::rendering::TextureDef>,
        context: super::quad_material::QuadRenderContext,
        out: &mut Vec<radiance::rendering::ClipSpaceQuadDraw>,
    ) -> Result<(), PlaybackError> {
        if !self.visible {
            return Ok(());
        }

        // 1. Camera-facing ribbon trails in world space (`CMeteorTail::Render` `0x4cd500`).
        let mut tail_quads = Vec::new();
        let rgb = self.packed_color & 0x00ff_ffff;
        for tail in &self.tails {
            let n = tail.nodes.len();
            if n < 2 {
                continue;
            }
            let mut edges: Vec<([f32; 3], [f32; 3], u32)> = Vec::with_capacity(n);
            let mut last_side = [0.0f32; 3];
            for i in 0..n {
                let node = tail.nodes[i];
                if let Some(next) = tail.nodes.get(i + 1) {
                    let to_cam = [
                        node.pos[0] - camera_pos[0],
                        node.pos[1] - camera_pos[1],
                        node.pos[2] - camera_pos[2],
                    ];
                    let dir = [
                        node.pos[0] - next.pos[0],
                        node.pos[1] - next.pos[1],
                        node.pos[2] - next.pos[2],
                    ];
                    let side = normalize(cross(dir, to_cam));
                    let half = node.width * 0.5;
                    last_side = [side[0] * half, side[1] * half, side[2] * half];
                }
                let left = [
                    node.pos[0] - last_side[0],
                    node.pos[1] - last_side[1],
                    node.pos[2] - last_side[2],
                ];
                let right = [
                    node.pos[0] + last_side[0],
                    node.pos[1] + last_side[1],
                    node.pos[2] + last_side[2],
                ];
                let alpha = (node.alpha.clamp(0.0, 255.0) as u32) << 24;
                edges.push((left, right, rgb | alpha));
            }
            let inv_segs = 1.0 / ((n - 1) as f32);
            for i in 0..(n - 1) {
                let v0 = (i as f32) * inv_segs;
                let v1 = ((i + 1) as f32) * inv_segs;
                tail_quads.push(QuadDraw {
                    primitive_slot: tail_quads.len(),
                    vertices: [edges[i].0, edges[i].1, edges[i + 1].1, edges[i + 1].0],
                    uv_rect: [0.0, v0, 1.0, v1],
                    color: edges[i].2,
                });
            }
        }
        if !tail_quads.is_empty() {
            let submission = super::quad_draw::QuadSubmission {
                material_slot: 2, // additive + z-test (`[eff_mgr + 0x10]` at `0x4cd525`)
                transform: view,
                quads: &tail_quads,
            };
            let draw = submission.gpu_draw(projection, texture.clone(), context)?;
            out.try_reserve(1)
                .map_err(|_| PlaybackError::AllocationFailed)?;
            out.push(draw);
        }

        // 2. View-space billboarded head quads (`CEffModel::Render` `0x4cbdd5..0x4cbf43`).
        if self.template.show_head && !self.bodies.is_empty() {
            let (s, c) = self.rotation_deg[2].to_radians().sin_cos();
            let hx = self.scale_x;
            let hy = self.scale_y;
            let mut head_quads = Vec::with_capacity(self.bodies.len());
            for (idx, body) in self.bodies.iter().enumerate() {
                let center = transform_point(body.pos, view);
                let corners = [[-hx, -hy], [hx, -hy], [hx, hy], [-hx, hy]];
                let vertices = corners.map(|[lx, ly]| {
                    [
                        center[0] + lx * c - ly * s,
                        center[1] + lx * s + ly * c,
                        center[2],
                    ]
                });
                head_quads.push(QuadDraw {
                    primitive_slot: idx,
                    vertices,
                    uv_rect: self.head_uv,
                    color: self.packed_color,
                });
            }
            let submission = super::quad_draw::QuadSubmission {
                material_slot: self.template.head_material_slot(),
                transform: [
                    [1.0, 0.0, 0.0, 0.0],
                    [0.0, 1.0, 0.0, 0.0],
                    [0.0, 0.0, 1.0, 0.0],
                    [0.0, 0.0, 0.0, 1.0],
                ],
                quads: &head_quads,
            };
            let draw = submission.gpu_draw(projection, texture, context)?;
            out.try_reserve(1)
                .map_err(|_| PlaybackError::AllocationFailed)?;
            out.push(draw);
        }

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
fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[cfg(not(vita))]
fn normalize(v: [f32; 3]) -> [f32; 3] {
    let len_sq = v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
    if len_sq <= f32::EPSILON {
        return [1.0, 0.0, 0.0];
    }
    let inv = len_sq.sqrt().recip();
    [v[0] * inv, v[1] * inv, v[2] * inv]
}

#[cfg(not(vita))]
fn transform_point(p: [f32; 3], m: [[f32; 4]; 4]) -> [f32; 3] {
    [
        p[0] * m[0][0] + p[1] * m[1][0] + p[2] * m[2][0] + m[3][0],
        p[0] * m[0][1] + p[1] * m[1][1] + p[2] * m[2][1] + m[3][1],
        p[0] * m[0][2] + p[1] * m[1][2] + p[2] * m[2][2] + m[3][2],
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
        properties[8] = 8.0f32.to_bits();
        properties[9] = 0xffff_ffff;
        properties[11] = 1 << 8; // additive
        properties[14] = 3.0f32.to_bits(); // 3 meteors, show_head=true
        properties[15] = 6.0f32.to_bits(); // tail_base_width
        properties[16] = 12.0f32.to_bits(); // tail_segments
        properties[17] = 20.0f32.to_bits(); // spread_y
        properties[18] = 20.0f32.to_bits(); // spread_z
        properties[19] = 100.0f32.to_bits(); // alpha_decay
        properties[20] = 2.0f32.to_bits(); // width_decay
        properties[21] = 100.0f32.to_bits(); // target_x
        properties[24] = 30.0f32.to_bits(); // launch_vel_x
        properties[25] = 255.0f32.to_bits(); // tail_base_alpha
        EffectTemplate {
            id: 3,
            kind: EffectKind::Meteor,
            name: "test_meteor".to_string(),
            audio_prefix: None,
            resource_name: Some("Effect\\Texture\\meteor.tga".to_string()),
            properties,
        }
    }

    #[test]
    fn launches_homing_meteors_and_populates_ribbon_tails() {
        let parsed = Rc::new(MeteorTemplate::from_template(&sample_template()).unwrap());
        let mut playback = MeteorPlayback::new(parsed, [0.0; 3], 0.0).unwrap();
        let mut words = [0u32; 31];
        words[18] = 0.0f32.to_bits();
        words[19] = 1.0f32.to_bits();
        playback.schedule(&EffectTrack { words }).unwrap();

        playback.advance_to(0.2).unwrap();
        assert!(playback.visible());
        assert!(playback.bodies[0].pos[0] > 0.0);
        assert!(playback.tails[0].nodes.len() >= 2);

        playback.advance_to(1.2).unwrap();
        assert!(playback.finished());
        assert!(!playback.visible());
        assert!(playback.tails[0].nodes.is_empty());
    }
}
