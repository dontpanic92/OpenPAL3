use std::rc::Rc;

use fileformats::pal3::effect::{EffectKind, EffectTemplate, EffectTrack};

use super::{
    effect_playback::PlaybackError,
    quad_draw::{QuadSubmission, multiply_matrices},
    quad_geometry::axis_angle_matrix,
    quad_primitives::QuadDraw,
};

const ATLAS_CAPACITY: usize = 256;
const MAX_TRACKS: usize = 8;
const MAX_SEGMENTS: usize = 4096;
const DEG_TO_RAD: f32 = f32::from_bits(0x3c8efa35);
const ROUND_MAGIC: f32 = f32::from_bits(0x4b400000);

fn native_round_i32(value: f32) -> i32 {
    value.round_ties_even() as i32
}

fn native_color_byte(value: f32) -> u8 {
    let bits = (value + ROUND_MAGIC).to_bits();
    (bits & 0xff) as u8
}

/// Clean-room native `CEffCylinder` (`PAL3unpacked.exe:0x4c4060..0x4c4365`).
#[derive(Clone, Debug)]
pub struct CylinderTemplate {
    pub texture_name: String,
    pub atlas: [[f32; 4]; ATLAS_CAPACITY],
    pub frame_count: u8,
    pub frame_speed: f32,
    pub pos_offset: [f32; 3],
    pub rotation: [f32; 3],
    pub initial_scale_xz: f32,
    pub initial_color: u32,
    /// Native template+0xd5 (additive) and template+0xd7 (no_z).
    pub additive: u8,
    pub no_z: u8,
    pub total_angle_deg: f32,
    pub top_height: f32,
    pub segments: usize,
    pub top_radius_shrink: f32,
    pub bottom_radius_shrink: f32,
    pub top_radius: f32,
    pub bottom_radius: f32,
    pub top_radius_step: f32,
    pub bottom_radius_step: f32,
    pub top_y_step: f32,
    pub bottom_y_step: f32,
    pub u_repeat: f32,
    pub base_quads: Vec<QuadDraw>,
}

impl CylinderTemplate {
    pub fn from_template(template: &EffectTemplate) -> Result<Self, PlaybackError> {
        if template.kind != EffectKind::Cylinder {
            return Err(PlaybackError::UnsupportedKind);
        }
        let texture_name = template
            .resource_name
            .as_ref()
            .filter(|name| !name.is_empty() && !name.contains('\0'))
            .ok_or(PlaybackError::InvalidParameters)?
            .clone();
        let props = &template.properties;
        let columns = props[0];
        let rows = props[1];
        if columns == 0
            || rows == 0
            || columns
                .checked_mul(rows)
                .is_none_or(|cells| cells > ATLAS_CAPACITY as u32)
        {
            return Err(PlaybackError::InvalidParameters);
        }

        let frame_count = (props[2] & 0xff) as u8;
        let frame_speed = f32::from_bits(props[3]);
        let pos_offset = [
            f32::from_bits(props[4]),
            f32::from_bits(props[5]),
            f32::from_bits(props[6]),
        ];
        // Native 0x4c41fe..0x4c421c: rot_x = +0xd8 (props[12]), rot_y = +0xc4 (props[7]), rot_z = +0xdc (props[13]).
        let rotation = [
            f32::from_bits(props[12]),
            f32::from_bits(props[7]),
            f32::from_bits(props[13]),
        ];
        let initial_scale_xz = f32::from_bits(props[8]);
        let initial_color = props[9];
        let additive = ((props[11] >> 8) & 0xff) as u8;
        let no_z = ((props[11] >> 24) & 0xff) as u8;

        let total_angle_deg = f32::from_bits(props[14]);
        let top_height = f32::from_bits(props[15]);
        let segments_raw = f32::from_bits(props[16]);
        let top_radius_shrink = f32::from_bits(props[17]);
        let bottom_radius_shrink = f32::from_bits(props[18]);
        let top_radius = f32::from_bits(props[19]);
        let bottom_radius = f32::from_bits(props[20]);
        let top_radius_step = f32::from_bits(props[21]);
        let bottom_radius_step = f32::from_bits(props[22]);
        let top_y_step = f32::from_bits(props[23]);
        let bottom_y_step = f32::from_bits(props[24]);
        let u_repeat = f32::from_bits(props[25]);

        let floats = [
            frame_speed,
            pos_offset[0],
            pos_offset[1],
            pos_offset[2],
            rotation[0],
            rotation[1],
            rotation[2],
            initial_scale_xz,
            total_angle_deg,
            top_height,
            segments_raw,
            top_radius_shrink,
            bottom_radius_shrink,
            top_radius,
            bottom_radius,
            top_radius_step,
            bottom_radius_step,
            top_y_step,
            bottom_y_step,
            u_repeat,
        ];
        if floats.iter().any(|value| !value.is_finite()) {
            return Err(PlaybackError::InvalidParameters);
        }

        let segments_i32 = native_round_i32(segments_raw);
        if segments_i32 <= 0 || segments_i32 as usize > MAX_SEGMENTS {
            return Err(PlaybackError::InvalidParameters);
        }
        let segments = segments_i32 as usize;

        // Native 0x4c5210: identical 256-cell atlas table to CEffQuad (0x4d1fd0).
        let mut atlas = [[0.; 4]; ATLAS_CAPACITY];
        for row in 0..rows {
            let row_fraction = (f64::from(row) / f64::from(rows)) as f32;
            for column in 0..columns {
                let u = f64::from(column) / f64::from(columns);
                atlas[(row * columns + column) as usize] = [
                    u as f32,
                    (1. - (f64::from(row_fraction) + 1. / f64::from(rows))) as f32,
                    (u + 1. / f64::from(columns)) as f32,
                    (1. - f64::from(row_fraction)) as f32,
                ];
            }
        }

        let base_quads = build_cylinder_quads(
            segments,
            total_angle_deg,
            top_height,
            top_radius,
            bottom_radius,
            top_radius_shrink,
            bottom_radius_shrink,
            top_radius_step,
            bottom_radius_step,
            top_y_step,
            bottom_y_step,
            u_repeat,
            atlas[0],
            initial_color,
        )?;

        Ok(Self {
            texture_name,
            atlas,
            frame_count,
            frame_speed,
            pos_offset,
            rotation,
            initial_scale_xz,
            initial_color,
            additive,
            no_z,
            total_angle_deg,
            top_height,
            segments,
            top_radius_shrink,
            bottom_radius_shrink,
            top_radius,
            bottom_radius,
            top_radius_step,
            bottom_radius_step,
            top_y_step,
            bottom_y_step,
            u_repeat,
            base_quads,
        })
    }

    pub fn material_slot(&self) -> usize {
        2 * usize::from(self.no_z == 0) + usize::from(self.additive == 0)
    }
}

/// Clean-room `CEffCylinder::InitGeometry` (`0x4c5350..0x4c55e5`).
#[allow(clippy::too_many_arguments)]
fn build_cylinder_quads(
    segments: usize,
    total_angle_deg: f32,
    top_height: f32,
    mut top_radius: f32,
    mut bottom_radius: f32,
    top_radius_shrink: f32,
    bottom_radius_shrink: f32,
    top_radius_step: f32,
    bottom_radius_step: f32,
    top_y_step: f32,
    bottom_y_step: f32,
    u_repeat: f32,
    cell0: [f32; 4],
    initial_color: u32,
) -> Result<Vec<QuadDraw>, PlaybackError> {
    let mut quads = Vec::new();
    quads
        .try_reserve_exact(segments)
        .map_err(|_| PlaybackError::AllocationFailed)?;

    let d_angle = total_angle_deg / (segments as f32);
    let mut angle = 0.0_f64;
    let mut top_y = f64::from(top_height);
    let mut bottom_y = 0.0_f64;
    let mut dent = true;

    let mut cur_top_x = 0.0_f32;
    let mut cur_top_z = top_radius;
    let mut cur_bot_x = 0.0_f32;
    let mut cur_bot_z = bottom_radius;

    for _ in 0..segments {
        let v0 = [cur_bot_x, bottom_y as f32, cur_bot_z];
        let v3 = [cur_top_x, top_y as f32, cur_top_z];

        angle += f64::from(d_angle);
        top_radius =
            (f64::from(d_angle) * f64::from(top_radius_step) + f64::from(top_radius)) as f32;
        bottom_radius =
            (f64::from(d_angle) * f64::from(bottom_radius_step) + f64::from(bottom_radius)) as f32;
        top_y += f64::from(d_angle) * f64::from(top_y_step);
        bottom_y += f64::from(d_angle) * f64::from(bottom_y_step);

        let rad = angle * f64::from(DEG_TO_RAD);
        let sin_a = rad.sin() as f32;
        let cos_a = rad.cos() as f32;

        let (eff_top_r, eff_bot_r) = if dent {
            (
                top_radius - top_radius_shrink,
                bottom_radius - bottom_radius_shrink,
            )
        } else {
            (top_radius, bottom_radius)
        };
        dent = !dent;

        let next_top_x = eff_top_r * sin_a;
        let next_top_z = eff_top_r * cos_a;
        let next_bot_x = eff_bot_r * sin_a;
        let next_bot_z = eff_bot_r * cos_a;

        let v1 = [next_bot_x, bottom_y as f32, next_bot_z];
        let v2 = [next_top_x, top_y as f32, next_top_z];

        if [v0, v1, v2, v3]
            .iter()
            .flatten()
            .any(|value| !value.is_finite())
        {
            return Err(PlaybackError::InvalidParameters);
        }

        quads.push(QuadDraw {
            primitive_slot: quads.len(),
            vertices: [v0, v1, v2, v3],
            uv_rect: cell0,
            color: initial_color,
        });

        cur_top_x = next_top_x;
        cur_top_z = next_top_z;
        cur_bot_x = next_bot_x;
        cur_bot_z = next_bot_z;
    }

    apply_uv_strip(&mut quads, cell0, u_repeat, 0.0);
    Ok(quads)
}

/// Applies native UV strip layout (`0x4c478d..0x4c48bf` and `0x4c551a..0x4c55df`).
fn apply_uv_strip(quads: &mut [QuadDraw], cell: [f32; 4], u_repeat: f32, v_scroll: f32) {
    if quads.is_empty() {
        return;
    }
    let du = (cell[2] - cell[0]) * (u_repeat / (quads.len() as f32));
    let mut v0 = cell[1] + v_scroll;
    let mut v1 = cell[3] + v_scroll;
    let v0_int = native_round_i32(v0) as f32;
    if v0_int > 1.0 {
        v0 -= v0_int;
        v1 -= v0_int;
    }
    let mut u = cell[0];
    for quad in quads.iter_mut() {
        let su = u;
        u += du;
        quad.uv_rect = [su, v0, u, v1];
    }
}

/// Clean-room `CEffCylinder::CallTask` / `RunTask` track (`0x4c48d0..0x4c500a`).
#[derive(Clone, Copy, Debug)]
struct CylinderTrack {
    delay: f32,
    duration: f32,
    scale_xz_speed: f32,
    scale_y_speed: f32,
    velocity: [f32; 3],
    orbit_axis: [f32; 3],
    orbit_radius: f32,
    orbit_speed: f32,
    rot_speed: [f32; 3],
    color_speed: [f32; 4], // [A, R, G, B]
    v_scroll_speed: f32,
}

impl CylinderTrack {
    fn from_track(track: &EffectTrack) -> Result<Self, PlaybackError> {
        let w = &track.words;
        let delay = f32::from_bits(w[18]);
        let duration = f32::from_bits(w[19]);
        let scale_xz_speed = f32::from_bits(w[0]);
        let scale_y_speed = f32::from_bits(w[23]);
        let velocity = [
            f32::from_bits(w[1]),
            f32::from_bits(w[2]),
            f32::from_bits(w[3]),
        ];
        let orbit_axis = [
            f32::from_bits(w[5]),
            f32::from_bits(w[6]),
            f32::from_bits(w[7]),
        ];
        let orbit_radius = f32::from_bits(w[8]);
        let orbit_speed = f32::from_bits(w[9]);
        let rot_speed = [
            f32::from_bits(w[10]),
            f32::from_bits(w[11]),
            f32::from_bits(w[12]),
        ];
        let color_speed = [
            f32::from_bits(w[14]),
            f32::from_bits(w[15]),
            f32::from_bits(w[16]),
            f32::from_bits(w[17]),
        ];
        let v_scroll_speed = f32::from_bits(w[21]);

        let all = [
            delay,
            duration,
            scale_xz_speed,
            scale_y_speed,
            velocity[0],
            velocity[1],
            velocity[2],
            orbit_axis[0],
            orbit_axis[1],
            orbit_axis[2],
            orbit_radius,
            orbit_speed,
            rot_speed[0],
            rot_speed[1],
            rot_speed[2],
            color_speed[0],
            color_speed[1],
            color_speed[2],
            color_speed[3],
            v_scroll_speed,
        ];
        if all.iter().any(|value| !value.is_finite()) || delay < 0.0 || duration < 0.0 {
            return Err(PlaybackError::InvalidParameters);
        }
        Ok(Self {
            delay,
            duration,
            scale_xz_speed,
            scale_y_speed,
            velocity,
            orbit_axis,
            orbit_radius,
            orbit_speed,
            rot_speed,
            color_speed,
            v_scroll_speed,
        })
    }
}

#[derive(Clone, Copy, Debug)]
enum TrackPhase {
    Waiting,
    Running { start_time: f32 },
    Done,
}

#[derive(Clone, Copy, Debug)]
struct ActiveTrack {
    spec: CylinderTrack,
    scheduled_at: f32,
    phase: TrackPhase,
}

/// Live `CEffCylinder` playback instance.
pub struct CylinderPlayback {
    template: Rc<CylinderTemplate>,
    quads: Vec<QuadDraw>,
    now: f32,
    position: [f32; 3],
    orbit_offset: [f32; 3],
    rotation: [f32; 3],
    scale_xz: f32,
    scale_y: f32,
    color_channels: [f32; 4], // [A, R, G, B]
    color: u32,
    frame_phase: f32,
    v_scroll: f32,
    visible: bool,
    finished: bool,
    tracks: Vec<ActiveTrack>,
}

impl CylinderPlayback {
    pub fn new(
        template: Rc<CylinderTemplate>,
        origin: [f32; 3],
        now: f32,
    ) -> Result<Self, PlaybackError> {
        if !now.is_finite() || origin.iter().any(|value| !value.is_finite()) {
            return Err(PlaybackError::InvalidParameters);
        }
        let mut playback = Self {
            quads: template.base_quads.clone(),
            template,
            now,
            position: [0.; 3],
            orbit_offset: [0.; 3],
            rotation: [0.; 3],
            scale_xz: 1.0,
            scale_y: 1.0,
            color_channels: [255.; 4],
            color: 0xffff_ffff,
            frame_phase: 0.0,
            v_scroll: 0.0,
            visible: false,
            finished: false,
            tracks: Vec::new(),
        };
        playback.reset(origin, now)?;
        Ok(playback)
    }

    /// Clean-room `CEffCylinder::Init` (`0x4c3ec0..0x4c4059`).
    pub fn reset(&mut self, origin: [f32; 3], now: f32) -> Result<(), PlaybackError> {
        if !now.is_finite() || origin.iter().any(|value| !value.is_finite()) {
            return Err(PlaybackError::InvalidParameters);
        }
        self.now = now;
        self.finished = false;
        self.visible = false;
        self.position = std::array::from_fn(|axis| origin[axis] + self.template.pos_offset[axis]);
        self.orbit_offset = [0.; 3];
        self.rotation = self.template.rotation;
        self.scale_xz = self.template.initial_scale_xz;
        self.scale_y = 1.0;
        self.color = self.template.initial_color;
        self.color_channels = [
            ((self.color >> 24) & 0xff) as f32,
            ((self.color >> 16) & 0xff) as f32,
            ((self.color >> 8) & 0xff) as f32,
            (self.color & 0xff) as f32,
        ];
        self.frame_phase = 0.0;
        self.v_scroll = 0.0;
        self.tracks.clear();
        self.quads.clone_from(&self.template.base_quads);
        Ok(())
    }

    pub fn schedule(&mut self, track: &EffectTrack) -> Result<(), PlaybackError> {
        if self.tracks.len() >= MAX_TRACKS {
            return Err(PlaybackError::InvalidParameters);
        }
        let spec = CylinderTrack::from_track(track)?;
        self.tracks.push(ActiveTrack {
            spec,
            scheduled_at: self.now,
            phase: TrackPhase::Waiting,
        });
        Ok(())
    }

    pub fn finished(&self) -> bool {
        self.finished
    }

    pub fn texture_name(&self) -> &str {
        &self.template.texture_name
    }

    /// Clean-room `CEffCylinder::Update` (`0x4c45a0..0x4c48c6`).
    pub fn advance_to(&mut self, now: f32) -> Result<(), PlaybackError> {
        if !now.is_finite() || now < self.now {
            return Err(PlaybackError::InvalidParameters);
        }
        let delta = now - self.now;
        self.now = now;
        if delta <= 0.0 {
            return Ok(());
        }

        let mut active_count = 0usize;
        for index in 0..self.tracks.len() {
            let track = self.tracks[index];
            match track.phase {
                TrackPhase::Done => {}
                TrackPhase::Waiting => {
                    if now - track.scheduled_at > track.spec.delay {
                        self.tracks[index].phase = TrackPhase::Running { start_time: now };
                        let done = self.step_track(&track.spec, now, now, delta)?;
                        if done {
                            self.tracks[index].phase = TrackPhase::Done;
                        } else {
                            active_count += 1;
                        }
                    } else {
                        active_count += 1;
                    }
                }
                TrackPhase::Running { start_time } => {
                    let done = self.step_track(&track.spec, start_time, now, delta)?;
                    if done {
                        self.tracks[index].phase = TrackPhase::Done;
                    } else {
                        active_count += 1;
                    }
                }
            }
        }

        if active_count == 0 {
            self.finished = true;
            return Ok(());
        }

        // Native 0x4c475d..0x4c48bf: per-frame UV atlas & V-scroll update.
        let animate_frames = self.template.frame_speed != 0.0 && self.template.frame_count != 1;
        if animate_frames || self.v_scroll != 0.0 {
            self.frame_phase += self.template.frame_speed * delta;
            let frame_idx = if self.template.frame_count == 0 {
                0
            } else {
                (native_round_i32(self.frame_phase).unsigned_abs() as usize)
                    % (self.template.frame_count as usize)
            };
            let cell = self
                .template
                .atlas
                .get(frame_idx)
                .copied()
                .unwrap_or([0.; 4]);
            apply_uv_strip(&mut self.quads, cell, self.template.u_repeat, self.v_scroll);
        }
        Ok(())
    }

    fn step_track(
        &mut self,
        spec: &CylinderTrack,
        start_time: f32,
        now: f32,
        raw_delta: f32,
    ) -> Result<bool, PlaybackError> {
        let elapsed = now - start_time;
        let dt = if elapsed > spec.duration {
            raw_delta - (elapsed - spec.duration)
        } else {
            raw_delta
        };

        self.visible = true;

        for axis in 0..3 {
            self.rotation[axis] += dt * spec.rot_speed[axis];
            self.position[axis] += dt * spec.velocity[axis];
        }

        if spec.orbit_radius != 0.0 {
            let len_sq = spec.orbit_axis[0] * spec.orbit_axis[0]
                + spec.orbit_axis[1] * spec.orbit_axis[1]
                + spec.orbit_axis[2] * spec.orbit_axis[2];
            if len_sq > 0.0 {
                let inv = len_sq.sqrt().recip();
                let axis = [
                    spec.orbit_axis[0] * inv,
                    spec.orbit_axis[1] * inv,
                    spec.orbit_axis[2] * inv,
                ];
                let mat = axis_angle_matrix(axis, elapsed * spec.orbit_speed)?;
                self.orbit_offset = [
                    mat[2][0] * spec.orbit_radius,
                    mat[2][1] * spec.orbit_radius,
                    mat[2][2] * spec.orbit_radius,
                ];
            } else {
                self.orbit_offset = [0.0, 0.0, spec.orbit_radius];
            }
        } else {
            self.orbit_offset = [0.0; 3];
        }

        self.v_scroll += dt * spec.v_scroll_speed;
        if self.v_scroll > 1.0 {
            self.v_scroll = 0.0;
        }

        if spec.color_speed.iter().any(|&v| v != 0.0) {
            for channel in 0..4 {
                self.color_channels[channel] = (self.color_channels[channel]
                    + dt * spec.color_speed[channel])
                    .clamp(0.0, 255.0);
            }
            let a = u32::from(native_color_byte(self.color_channels[0]));
            let r = u32::from(native_color_byte(self.color_channels[1]));
            let g = u32::from(native_color_byte(self.color_channels[2]));
            let b = u32::from(native_color_byte(self.color_channels[3]));
            self.color = (a << 24) | (r << 16) | (g << 8) | b;
            for quad in &mut self.quads {
                quad.color = self.color;
            }
        }

        self.scale_xz += dt * spec.scale_xz_speed;
        self.scale_y += dt * spec.scale_y_speed;

        Ok(elapsed >= spec.duration)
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
        if self.finished || !self.visible || self.quads.is_empty() {
            return Ok(());
        }
        let center = std::array::from_fn(|axis| self.position[axis] + self.orbit_offset[axis]);
        if center
            .iter()
            .chain(self.rotation.iter())
            .chain([&self.scale_xz, &self.scale_y])
            .any(|value| !value.is_finite())
        {
            return Err(PlaybackError::InvalidParameters);
        }

        // Native 0x4c449b..0x4c4544: Translate(pos + orbit), RotateX, RotateY, RotateZ, Scale(xz, y, xz).
        let mut matrix = view;
        let [x, y, z] = center.map(f64::from);
        let m = matrix.map(|row| row.map(f64::from));
        matrix[3][0] = (((y * m[1][0] + z * m[2][0]) + x * m[0][0]) + m[3][0]) as f32;
        matrix[3][1] = (((x * m[0][1] + y * m[1][1]) + z * m[2][1]) + m[3][1]) as f32;
        matrix[3][2] = (((x * m[0][2] + y * m[1][2]) + z * m[2][2]) + m[3][2]) as f32;

        for (axis, angle) in [
            ([1., 0., 0.], self.rotation[0]),
            ([0., 1., 0.], self.rotation[1]),
            ([0., 0., 1.], self.rotation[2]),
        ] {
            let rot = axis_angle_matrix(axis, angle)?;
            matrix = multiply_matrices(rot, matrix);
        }

        let scale = [self.scale_xz, self.scale_y, self.scale_xz];
        for (row, factor) in matrix.iter_mut().take(3).zip(scale) {
            for cell in row.iter_mut() {
                *cell *= factor;
            }
        }

        let submission = QuadSubmission {
            material_slot: self.template.material_slot(),
            transform: matrix,
            quads: &self.quads,
        };
        let draw = submission.gpu_draw(projection, texture, context)?;
        out.try_reserve(1)
            .map_err(|_| PlaybackError::AllocationFailed)?;
        out.push(draw);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cylinder_template(segments: f32, additive: u8, no_z: u8) -> EffectTemplate {
        let mut properties = [0u32; 28];
        properties[0] = 1; // atlas_cols
        properties[1] = 1; // atlas_rows
        properties[2] = 1; // frame_count
        properties[3] = 0.0_f32.to_bits(); // frame_speed
        properties[4] = 1.0_f32.to_bits(); // pos_offset.x
        properties[5] = 2.0_f32.to_bits(); // pos_offset.y
        properties[6] = 3.0_f32.to_bits(); // pos_offset.z
        properties[7] = 0.0_f32.to_bits(); // rot_y
        properties[8] = 1.0_f32.to_bits(); // initial_scale_xz
        properties[9] = 0xff80_4020; // initial_color
        properties[11] = (u32::from(additive) << 8) | (u32::from(no_z) << 24);
        properties[14] = 360.0_f32.to_bits(); // total_angle_deg
        properties[15] = 10.0_f32.to_bits(); // top_height
        properties[16] = segments.to_bits(); // segments
        properties[17] = 2.0_f32.to_bits(); // top_radius_shrink
        properties[18] = 1.0_f32.to_bits(); // bottom_radius_shrink
        properties[19] = 8.0_f32.to_bits(); // top_radius
        properties[20] = 6.0_f32.to_bits(); // bottom_radius
        properties[25] = 2.0_f32.to_bits(); // u_repeat
        EffectTemplate {
            id: 42,
            kind: EffectKind::Cylinder,
            name: "test-cyl".into(),
            audio_prefix: None,
            resource_name: Some("effect\\cylinder.tga".into()),
            properties,
        }
    }

    #[test]
    fn cylinder_geometry_builds_segments_alternating_dent_and_uv_repeat() {
        let tpl = CylinderTemplate::from_template(&cylinder_template(4.0, 1, 1)).unwrap();
        assert_eq!(tpl.segments, 4);
        assert_eq!(tpl.base_quads.len(), 4);
        assert_eq!(tpl.material_slot(), 0);

        // Segment 0 starts at angle=0 (z=radius, x=0) and ends at angle=90 with dent applied.
        let q0 = tpl.base_quads[0];
        assert!((q0.vertices[0][0] - 0.0).abs() < 1e-4);
        assert!((q0.vertices[0][1] - 0.0).abs() < 1e-4);
        assert!((q0.vertices[0][2] - 6.0).abs() < 1e-4);
        assert!((q0.vertices[3][1] - 10.0).abs() < 1e-4);
        assert!((q0.vertices[3][2] - 8.0).abs() < 1e-4);
        // At 90 deg with dent: top radius = 8 - 2 = 6, bottom radius = 6 - 1 = 5.
        assert!((q0.vertices[2][0] - 6.0).abs() < 1e-3);
        assert!((q0.vertices[1][0] - 5.0).abs() < 1e-3);
        // UVs span u_repeat=2.0 across 4 segments -> 0.5 per segment.
        assert!((q0.uv_rect[0] - 0.0).abs() < 1e-5);
        assert!((q0.uv_rect[2] - 0.5).abs() < 1e-5);
        assert!((tpl.base_quads[3].uv_rect[2] - 2.0).abs() < 1e-5);
    }

    #[test]
    fn cylinder_playback_steps_delay_color_scale_vscroll_and_gpu_draw() {
        let tpl = Rc::new(CylinderTemplate::from_template(&cylinder_template(6.0, 0, 0)).unwrap());
        assert_eq!(tpl.material_slot(), 3);
        let mut pb = CylinderPlayback::new(tpl, [10., 20., 30.], 0.0).unwrap();

        let mut words = [0u32; 31];
        words[0] = 2.0_f32.to_bits(); // scale_xz_speed
        words[1] = 4.0_f32.to_bits(); // vel_x
        words[11] = 90.0_f32.to_bits(); // rot_y_speed
        words[14] = (-100.0_f32).to_bits(); // alpha_speed
        words[18] = 0.5_f32.to_bits(); // delay
        words[19] = 1.0_f32.to_bits(); // duration
        words[21] = 0.5_f32.to_bits(); // v_scroll_speed
        words[23] = 1.0_f32.to_bits(); // scale_y_speed
        pb.schedule(&EffectTrack { words }).unwrap();

        // Still waiting during delay.
        pb.advance_to(0.4).unwrap();
        assert!(!pb.visible);
        assert!(!pb.finished());

        // Track activates once now > delay.
        pb.advance_to(0.9).unwrap();
        assert!(pb.visible);
        assert!(!pb.finished());
        assert!((pb.scale_xz - 2.0).abs() < 1e-3);
        assert!((pb.scale_y - 1.5).abs() < 1e-3);
        assert!((pb.position[0] - 13.0).abs() < 1e-3);

        #[cfg(not(vita))]
        {
            use super::super::{quad_material::QuadRenderContext, quad_projection::QuadProjection};
            use radiance::rendering::{MipmapMode, TextureStore};
            let proj = QuadProjection::perspective(60., 800, 600, 1., 1000., 0).unwrap();
            let tex = TextureStore::get_or_update_straight("test::cyl-draw", || {
                Some(image::RgbaImage::from_pixel(
                    2,
                    2,
                    image::Rgba([255, 255, 255, 255]),
                ))
            });
            let mut draws = Vec::new();
            pb.prepare_draws(
                super::super::quad_draw::IDENTITY,
                &proj,
                tex,
                QuadRenderContext::frame_baseline(MipmapMode::Linear),
                &mut draws,
            )
            .unwrap();
            assert_eq!(draws.len(), 1);
            assert_eq!(
                draws[0].material().program(),
                &crate::openpal3::presentation::PAL3_QUAD_PROGRAM
            );
            assert_eq!(draws[0].vertices().count(), 6 * 6);
        }

        // Completes once elapsed >= duration.
        pb.advance_to(2.0).unwrap();
        assert!(pb.finished());
    }
}
