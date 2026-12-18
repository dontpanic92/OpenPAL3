//! Clean-room PAL3/PAL3A `EffectKind::Model` (`0x43fb6563`, native `CEffModel`
//! in `EffModel.cpp`) playback for `.cvd` 3D combat VFX models.
//!
//! Recovered from `PAL3unpacked.exe` (`0x56f9dc`: `Create` `0x4cfe20`, `Init`
//! `0x4cfeb0`, `Update` `0x4cffb0`, `Render` `0x4d01c0`, `RunTask` `0x4d03b0`,
//! `LoadModel` `0x4d0950`).

use std::{
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};

use fileformats::pal3::effect::{EffectKind, EffectTemplate, EffectTrack};
use radiance::math::{Mat44, Transform, Vec3};

use super::effect_playback::PlaybackError;

const MAX_TASKS: usize = 32;
static NEXT_MODEL_INSTANCE_ID: AtomicU64 = AtomicU64::new(1);

/// Parsed template for `EffectKind::Model` (native `CEffModel`).
#[derive(Debug, Clone, PartialEq)]
pub struct ModelTemplate {
    pub resource_name: String,
    pub position_offset: [f32; 3],
    pub initial_rotation_deg: [f32; 3],
    pub initial_scale: f32,
}

impl ModelTemplate {
    pub fn from_template(template: &EffectTemplate) -> Result<Self, PlaybackError> {
        if template.kind != EffectKind::Model {
            return Err(PlaybackError::UnsupportedKind);
        }
        let resource_name = template
            .resource_name
            .as_deref()
            .filter(|name| !name.is_empty())
            .ok_or(PlaybackError::InvalidParameters)?
            .to_string();

        let p = &template.properties;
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

        let all_finite = position_offset.iter().all(|v| v.is_finite())
            && initial_rotation_deg.iter().all(|v| v.is_finite())
            && initial_scale.is_finite();
        if !all_finite {
            return Err(PlaybackError::InvalidParameters);
        }

        Ok(Self {
            resource_name,
            position_offset,
            initial_rotation_deg,
            initial_scale,
        })
    }
}

#[derive(Debug, Clone)]
struct ModelTask {
    delay: f32,
    duration: f32,
    velocity: [f32; 3],
    scale_rates: [f32; 3],
    rotation_rates_deg: [f32; 3],
    orbit_axis: [f32; 3],
    orbit_radius: f32,
    orbit_speed: f32,
    alpha_rate: f32,
    elapsed: f32,
    started: bool,
    finished: bool,
}

impl ModelTask {
    fn from_track(track: &EffectTrack) -> Result<Self, PlaybackError> {
        let w = &track.words;
        let f = |idx: usize| f32::from_bits(w[idx]);
        let scale_rates = [f(0), f(23), f(21)];
        let velocity = [f(1), f(2), f(3)];
        let orbit_axis = [f(5), f(6), f(7)];
        let orbit_radius = f(8);
        let orbit_speed = f(9);
        let rotation_rates_deg = [f(10), f(11), f(12)];
        let alpha_rate = f(14);
        let delay = f(18);
        let duration = f(19);

        let all_finite = delay.is_finite()
            && duration.is_finite()
            && velocity.iter().all(|v| v.is_finite())
            && scale_rates.iter().all(|v| v.is_finite())
            && rotation_rates_deg.iter().all(|v| v.is_finite())
            && orbit_axis.iter().all(|v| v.is_finite())
            && orbit_radius.is_finite()
            && orbit_speed.is_finite()
            && alpha_rate.is_finite();
        if !all_finite || delay < 0.0 || duration < 0.0 {
            return Err(PlaybackError::InvalidParameters);
        }

        Ok(Self {
            delay,
            duration,
            velocity,
            scale_rates,
            rotation_rates_deg,
            orbit_axis,
            orbit_radius,
            orbit_speed,
            alpha_rate,
            elapsed: 0.0,
            started: false,
            finished: false,
        })
    }
}

/// Current world-space pose and playback state for a live `EffectKind::Model`.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelPose {
    pub resource_name: String,
    pub visible: bool,
    pub position: [f32; 3],
    pub rotation_deg: [f32; 3],
    pub scale: [f32; 3],
    pub blend_opacity: Option<f32>,
    pub anim_time: f32,
    pub reset_generation: u32,
}

impl ModelPose {
    /// Converts native `CEffModel::Render` (`0x4d01c0`) transform
    /// `Translate(pos) * RotateX(rx) * RotateY(ry) * RotateZ(rz) * Scale(s)`
    /// into Radiance battle-arena space via `S = diag(-1, 1, -1, 1)` (`R_y(pi)`).
    pub fn radiance_matrix(&self) -> Mat44 {
        let mut transform = Transform::new();
        transform.set_position(&Vec3::new(
            -self.position[0],
            self.position[1],
            -self.position[2],
        ));
        transform.rotate_axis_angle_local(&Vec3::UP, std::f32::consts::PI);
        if self.rotation_deg[0] != 0.0 {
            transform.rotate_axis_angle_local(&Vec3::EAST, self.rotation_deg[0].to_radians());
        }
        if self.rotation_deg[1] != 0.0 {
            transform.rotate_axis_angle_local(&Vec3::UP, self.rotation_deg[1].to_radians());
        }
        if self.rotation_deg[2] != 0.0 {
            transform.rotate_axis_angle_local(
                &Vec3::new(0.0, 0.0, 1.0),
                self.rotation_deg[2].to_radians(),
            );
        }
        transform.scale_local(&Vec3::new(self.scale[0], self.scale[1], self.scale[2]));
        *transform.matrix()
    }
}

/// Live playback instance for `EffectKind::Model` (`CEffModel`).
#[derive(Debug, Clone)]
pub struct ModelPlayback {
    instance_id: u64,
    template: Rc<ModelTemplate>,
    tasks: Vec<ModelTask>,
    position: [f32; 3],
    offset_pos: [f32; 3],
    rotation_deg: [f32; 3],
    scale: [f32; 3],
    blend_opacity: Option<f32>,
    visible: bool,
    finished: bool,
    anim_time: f32,
    reset_generation: u32,
    last_time: f32,
}

impl ModelPlayback {
    pub fn new(
        template: Rc<ModelTemplate>,
        origin: [f32; 3],
        start_time: f32,
    ) -> Result<Self, PlaybackError> {
        if !start_time.is_finite() || !origin.iter().all(|v| v.is_finite()) {
            return Err(PlaybackError::InvalidParameters);
        }
        let position = [
            origin[0] + template.position_offset[0],
            origin[1] + template.position_offset[1],
            origin[2] + template.position_offset[2],
        ];
        let s = template.initial_scale;
        Ok(Self {
            instance_id: NEXT_MODEL_INSTANCE_ID.fetch_add(1, Ordering::Relaxed),
            rotation_deg: template.initial_rotation_deg,
            scale: [s, s, s],
            template,
            tasks: Vec::new(),
            position,
            offset_pos: [0.0; 3],
            blend_opacity: None,
            visible: false,
            finished: false,
            anim_time: 0.0,
            reset_generation: 0,
            last_time: start_time,
        })
    }

    pub fn reset(&mut self, origin: [f32; 3], start_time: f32) -> Result<(), PlaybackError> {
        if !start_time.is_finite() || !origin.iter().all(|v| v.is_finite()) {
            return Err(PlaybackError::InvalidParameters);
        }
        self.instance_id = NEXT_MODEL_INSTANCE_ID.fetch_add(1, Ordering::Relaxed);
        self.tasks.clear();
        self.position = [
            origin[0] + self.template.position_offset[0],
            origin[1] + self.template.position_offset[1],
            origin[2] + self.template.position_offset[2],
        ];
        self.offset_pos = [0.0; 3];
        self.rotation_deg = self.template.initial_rotation_deg;
        let s = self.template.initial_scale;
        self.scale = [s, s, s];
        self.blend_opacity = None;
        self.visible = false;
        self.finished = false;
        self.anim_time = 0.0;
        self.reset_generation = 0;
        self.last_time = start_time;
        Ok(())
    }

    pub fn instance_id(&self) -> u64 {
        self.instance_id
    }

    pub fn schedule(&mut self, track: &EffectTrack) -> Result<(), PlaybackError> {
        if self.tasks.len() >= MAX_TASKS {
            return Err(PlaybackError::QueueFull);
        }
        self.tasks.push(ModelTask::from_track(track)?);
        Ok(())
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    pub fn pose(&self) -> ModelPose {
        ModelPose {
            resource_name: self.template.resource_name.clone(),
            visible: self.visible && !self.finished,
            position: [
                self.position[0] + self.offset_pos[0],
                self.position[1] + self.offset_pos[1],
                self.position[2] + self.offset_pos[2],
            ],
            rotation_deg: self.rotation_deg,
            scale: self.scale,
            blend_opacity: self.blend_opacity,
            anim_time: self.anim_time,
            reset_generation: self.reset_generation,
        }
    }

    pub fn advance_to(&mut self, now: f32) -> Result<bool, PlaybackError> {
        if !now.is_finite() || now < self.last_time {
            return Err(PlaybackError::InvalidClock);
        }
        let dt = now - self.last_time;
        self.last_time = now;

        if self.finished {
            return Ok(false);
        }

        let mut active_count = 0usize;
        let mut just_reset = false;
        for task in &mut self.tasks {
            if task.finished {
                continue;
            }
            active_count += 1;

            if !task.started {
                if task.delay <= 0.0 {
                    task.started = true;
                    self.visible = true;
                    self.anim_time = 0.0;
                    self.reset_generation = self.reset_generation.wrapping_add(1);
                    just_reset = true;
                } else {
                    task.delay -= dt;
                    if task.delay <= 0.0 {
                        task.started = true;
                        self.visible = true;
                        self.anim_time = 0.0;
                        self.reset_generation = self.reset_generation.wrapping_add(1);
                        just_reset = true;
                    }
                    continue;
                }
            }

            if dt <= 0.0 {
                continue;
            }

            let step_dt = if task.duration > 0.0 {
                let remaining = (task.duration - task.elapsed).max(0.0);
                dt.min(remaining)
            } else {
                dt
            };
            task.elapsed += step_dt;

            for axis in 0..3 {
                self.position[axis] += task.velocity[axis] * step_dt;
                // Native RunTask (0x4d0695..0x4d06c8) adds scale/rotation per tick.
                self.scale[axis] += task.scale_rates[axis];
                self.rotation_deg[axis] += task.rotation_rates_deg[axis];
            }

            if task.orbit_radius != 0.0 && task.orbit_speed != 0.0 {
                let axis = normalize_or_default(task.orbit_axis, [0.0, 1.0, 0.0]);
                let angle_rad = (task.elapsed * task.orbit_speed).to_radians();
                self.offset_pos =
                    rotate_around_axis([0.0, 0.0, task.orbit_radius], axis, angle_rad);
            }

            if task.alpha_rate != 0.0 {
                let alpha = self.blend_opacity.unwrap_or(1.0);
                self.blend_opacity = Some((alpha + task.alpha_rate * step_dt).clamp(0.0, 1.0));
            }

            if task.elapsed >= task.duration {
                task.finished = true;
                active_count = active_count.saturating_sub(1);
            }
        }

        if active_count == 0 {
            self.finished = true;
            self.visible = false;
            return Ok(false);
        }

        if self.visible && !just_reset && dt > 0.0 {
            self.anim_time += dt;
        }
        Ok(true)
    }
}

fn normalize_or_default(v: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    let len_sq = v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
    if len_sq > 1e-12 {
        let inv = len_sq.sqrt().recip();
        [v[0] * inv, v[1] * inv, v[2] * inv]
    } else {
        fallback
    }
}

fn rotate_around_axis(v: [f32; 3], axis: [f32; 3], angle_rad: f32) -> [f32; 3] {
    let (s, c) = angle_rad.sin_cos();
    let one_minus_c = 1.0 - c;
    let dot = axis[0] * v[0] + axis[1] * v[1] + axis[2] * v[2];
    let cross = [
        axis[1] * v[2] - axis[2] * v[1],
        axis[2] * v[0] - axis[0] * v[2],
        axis[0] * v[1] - axis[1] * v[0],
    ];
    [
        v[0] * c + cross[0] * s + axis[0] * dot * one_minus_c,
        v[1] * c + cross[1] * s + axis[1] * dot * one_minus_c,
        v[2] * c + cross[2] * s + axis[2] * dot * one_minus_c,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_template() -> EffectTemplate {
        let mut properties = [0u32; 28];
        properties[4] = 10.0f32.to_bits();
        properties[5] = 20.0f32.to_bits();
        properties[6] = 30.0f32.to_bits();
        properties[7] = 45.0f32.to_bits(); // rot_y
        properties[8] = 2.0f32.to_bits(); // scale
        properties[12] = 15.0f32.to_bits(); // rot_x
        properties[13] = 30.0f32.to_bits(); // rot_z
        EffectTemplate {
            id: 0,
            kind: EffectKind::Model,
            name: "test-model".to_string(),
            resource_name: Some("effect\\mojian\\m01.cvd".to_string()),
            audio_prefix: None,
            properties,
        }
    }

    fn synthetic_track(delay: f32, duration: f32) -> EffectTrack {
        let mut words = [0u32; 31];
        words[0] = 0.1f32.to_bits(); // scale_x increment
        words[1] = 4.0f32.to_bits(); // vx
        words[2] = 6.0f32.to_bits(); // vy
        words[3] = (-2.0f32).to_bits(); // vz
        words[6] = 1.0f32.to_bits(); // orbit axis Y
        words[8] = 5.0f32.to_bits(); // orbit radius
        words[9] = 90.0f32.to_bits(); // orbit speed (deg/s)
        words[10] = 1.0f32.to_bits(); // rx inc
        words[11] = 2.0f32.to_bits(); // ry inc
        words[12] = 3.0f32.to_bits(); // rz inc
        words[14] = (-0.5f32).to_bits(); // alpha_rate
        words[18] = delay.to_bits();
        words[19] = duration.to_bits();
        words[21] = 0.3f32.to_bits(); // scale_z increment
        words[23] = 0.2f32.to_bits(); // scale_y increment
        EffectTrack { words }
    }

    #[test]
    fn template_and_task_drive_position_orbit_rotation_scale_and_alpha() {
        let template = Rc::new(ModelTemplate::from_template(&synthetic_template()).unwrap());
        let mut playback = ModelPlayback::new(template, [1.0, 2.0, 3.0], 0.0).unwrap();
        playback.schedule(&synthetic_track(0.1, 1.0)).unwrap();

        assert!(!playback.pose().visible);
        assert!(playback.advance_to(0.1).unwrap());
        let p0 = playback.pose();
        assert!(p0.visible);
        assert_eq!(p0.reset_generation, 1);
        assert_eq!(p0.position, [11.0, 22.0, 33.0]);
        assert_eq!(p0.rotation_deg, [15.0, 45.0, 30.0]);
        assert_eq!(p0.scale, [2.0, 2.0, 2.0]);

        assert!(playback.advance_to(0.6).unwrap());
        let p1 = playback.pose();
        assert!(p1.visible);
        assert!((p1.anim_time - 0.5).abs() < 1e-5);
        // At elapsed=0.5s, orbit rotates [0,0,5] around +Y by 45 deg -> [+5*sin45, 0, +5*cos45]
        let orb = 5.0 * std::f32::consts::FRAC_1_SQRT_2;
        assert!((p1.position[0] - (11.0 + 2.0 + orb)).abs() < 1e-4);
        assert!((p1.position[1] - (22.0 + 3.0)).abs() < 1e-4);
        assert!((p1.position[2] - (33.0 - 1.0 + orb)).abs() < 1e-4);
        assert_eq!(p1.rotation_deg, [16.0, 47.0, 33.0]);
        assert!((p1.scale[0] - 2.1).abs() < 1e-5);
        assert!((p1.scale[1] - 2.2).abs() < 1e-5);
        assert!((p1.scale[2] - 2.3).abs() < 1e-5);
        assert!((p1.blend_opacity.unwrap() - 0.75).abs() < 1e-5);

        assert!(!playback.advance_to(1.2).unwrap());
        assert!(playback.is_finished());
        assert!(!playback.pose().visible);
    }

    #[test]
    fn alpha_track_activates_blend_even_at_full_opacity() {
        let template = Rc::new(ModelTemplate::from_template(&synthetic_template()).unwrap());
        let mut playback = ModelPlayback::new(template, [0.; 3], 0.).unwrap();
        let mut idle = synthetic_track(0., 2.);
        idle.words[14] = 0;
        playback.schedule(&idle).unwrap();
        playback.advance_to(0.25).unwrap();
        assert_eq!(playback.pose().blend_opacity, None);

        let mut brighten = synthetic_track(0., 1.);
        brighten.words[14] = 0.5f32.to_bits();
        playback.schedule(&brighten).unwrap();
        playback.advance_to(0.5).unwrap();
        assert_eq!(playback.pose().blend_opacity, Some(1.));
    }

    #[test]
    fn radiance_matrix_maps_native_origin_and_basis_via_y_180() {
        let pose = ModelPose {
            resource_name: "effect\\mojian\\m01.cvd".to_string(),
            visible: true,
            position: [12.0, 5.0, -8.0],
            rotation_deg: [0.0, 0.0, 0.0],
            scale: [1.0, 1.0, 1.0],
            blend_opacity: None,
            anim_time: 0.0,
            reset_generation: 1,
        };
        let m = pose.radiance_matrix();
        let origin = Vec3::crossed_mat(&Vec3::new(0.0, 0.0, 0.0), &m);
        assert!((origin.x - (-12.0)).abs() < 1e-4);
        assert!((origin.y - 5.0).abs() < 1e-4);
        assert!((origin.z - 8.0).abs() < 1e-4);

        let local_x = Vec3::crossed_mat(&Vec3::new(1.0, 0.0, 0.0), &m);
        assert!((local_x.x - (-13.0)).abs() < 1e-4);
        assert!((local_x.y - 5.0).abs() < 1e-4);
        assert!((local_x.z - 8.0).abs() < 1e-4);
    }
}
