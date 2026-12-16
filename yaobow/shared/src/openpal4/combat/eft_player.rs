//! Runtime player for decoded PAL4 `.eft` effect scripts in combat.
//!
//! Drives authored `ClumpObject` 3D meshes, `RtkPrtStdAtomicObject` /
//! `BillBordObject` particle emitters, `Sound3DObject` SFX cues, and
//! `CameraObject` cinematic camera tracks along the `.eft` `TaskList` timeline.

use std::{collections::HashMap, rc::Rc};

use crosscom::ComRc;
use fileformats::pal4::eft::{EftEffect, EftObjectKind, EftParticle, EftTaskKind};
use radiance::{
    comdef::{IEntity, IEntityExt, IScene},
    math::{Transform, Vec3},
};

use crate::openpal4::asset_loader::AssetLoader;

/// Active screen-projected particle or billboard sprite emitted by an `.eft` script.
#[derive(Debug, Clone)]
pub struct EftParticleSprite {
    pub world_pos: Vec3,
    pub size: f32,
    pub rgba: [f32; 4],
    pub additive: bool,
}

/// Authored `.eft` camera pose evaluated at the current playback time.
#[derive(Debug, Clone, Copy)]
pub struct EftCameraPose {
    pub eye: Vec3,
    pub look_at: Vec3,
}

struct LiveParticle {
    pos: Vec3,
    vel: Vec3,
    age: f32,
    life: f32,
    start_size: f32,
    end_size: f32,
    start_rgba: [f32; 4],
    end_rgba: [f32; 4],
    additive: bool,
}

struct EftObjectRuntime {
    visible: bool,
    entity: Option<ComRc<IEntity>>,
    clump_slot: Option<(String, usize)>,
    base_pos: Vec3,
    base_rot: Vec3,
    base_scale: Vec3,
    cur_pos: Vec3,
    cur_rot: Vec3,
    cur_scale: Vec3,
    emit_accum: f32,
    emit_seed: u32,
    particles: Vec<LiveParticle>,
    camera_active: bool,
    cam_base_pos: Vec3,
    cam_base_look_at: Vec3,
    cam_cur_pos: Vec3,
    cam_cur_look_at: Vec3,
}

struct ActiveEftInstance {
    effect: Rc<EftEffect>,
    anchor_pos: Vec3,
    yaw_rad: f32,
    age: f32,
    duration: f32,
    objects: Vec<EftObjectRuntime>,
    fired_tasks: Vec<bool>,
}

/// Manages decoded `.eft` caches and active playback instances in a combat scene.
pub struct EftCombatPlayer {
    cache: HashMap<String, Option<Rc<EftEffect>>>,
    clump_pool: HashMap<String, Vec<(ComRc<IEntity>, bool)>>,
    active: Vec<ActiveEftInstance>,
    pub active_camera: Option<EftCameraPose>,
    pub pending_sounds: Vec<String>,
}

impl Default for EftCombatPlayer {
    fn default() -> Self {
        Self {
            cache: HashMap::new(),
            clump_pool: HashMap::new(),
            active: Vec::new(),
            active_camera: None,
            pending_sounds: Vec::new(),
        }
    }
}

impl EftCombatPlayer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Loads (or retrieves from cache) an `.eft` script by name and starts
    /// playback anchored at `anchor_pos` facing `target_pos`.
    /// Returns `true` if a real `.eft` script was found and started.
    pub fn play(
        &mut self,
        effect_name: &str,
        anchor_pos: Vec3,
        target_pos: Vec3,
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
    ) -> bool {
        let key = effect_name.trim().to_ascii_uppercase();
        if key.is_empty() {
            return false;
        }
        let cached = self
            .cache
            .entry(key)
            .or_insert_with(|| loader.load_effect_script(effect_name).map(Rc::new))
            .clone();

        let Some(effect) = cached else {
            return false;
        };

        // Keep active instances bounded so heavy AoE spells never stall rendering.
        if self.active.len() >= 6 {
            let oldest = self.active.remove(0);
            self.release_instance(oldest);
        }

        let dx = target_pos.x - anchor_pos.x;
        let dz = target_pos.z - anchor_pos.z;
        let yaw_rad = if dx * dx + dz * dz > 1e-4 {
            dx.atan2(dz)
        } else {
            0.0
        };

        let mut runtimes = Vec::with_capacity(effect.objects.len());
        for (idx, obj) in effect.objects.iter().enumerate() {
            let (base_pos, base_rot, base_scale, entity, clump_slot, cam_pos, cam_look) =
                match &obj.kind {
                    EftObjectKind::Clump(c) => {
                        let (ent, slot) = match self.acquire_clump(&c.file_name, scene, loader) {
                            Some((e, k, i)) => (Some(e), Some((k, i))),
                            None => (None, None),
                        };
                        (
                            vec3_from(c.position),
                            vec3_from(c.rotate),
                            vec3_from(c.scale),
                            ent,
                            slot,
                            Vec3::new(0.0, 0.0, 0.0),
                            Vec3::new(0.0, 0.0, 0.0),
                        )
                    }
                    EftObjectKind::Particle(p) => (
                        vec3_from(p.position),
                        vec3_from(p.rotate),
                        vec3_from(p.scale),
                        None,
                        None,
                        Vec3::new(0.0, 0.0, 0.0),
                        Vec3::new(0.0, 0.0, 0.0),
                    ),
                    EftObjectKind::Billboard(b) => (
                        vec3_from(b.position),
                        vec3_from(b.rotate),
                        Vec3::new(b.scale_width.max(0.1), b.scale_height.max(0.1), 1.0),
                        None,
                        None,
                        Vec3::new(0.0, 0.0, 0.0),
                        Vec3::new(0.0, 0.0, 0.0),
                    ),
                    EftObjectKind::Cylinder(c) => (
                        vec3_from(c.position),
                        vec3_from(c.rotate),
                        vec3_from(c.scale),
                        None,
                        None,
                        Vec3::new(0.0, 0.0, 0.0),
                        Vec3::new(0.0, 0.0, 0.0),
                    ),
                    EftObjectKind::Camera(cam) => (
                        vec3_from(cam.position),
                        Vec3::new(cam.pitch, cam.yaw, cam.roll),
                        Vec3::new(1.0, 1.0, 1.0),
                        None,
                        None,
                        vec3_from(cam.position),
                        vec3_from(cam.look_at),
                    ),
                    EftObjectKind::Sound3D(s) => (
                        vec3_from(s.position),
                        Vec3::new(0.0, 0.0, 0.0),
                        Vec3::new(1.0, 1.0, 1.0),
                        None,
                        None,
                        Vec3::new(0.0, 0.0, 0.0),
                        Vec3::new(0.0, 0.0, 0.0),
                    ),
                    EftObjectKind::SubEffect(sub) => (
                        vec3_from(sub.position),
                        vec3_from(sub.rotate),
                        vec3_from(sub.scale),
                        None,
                        None,
                        Vec3::new(0.0, 0.0, 0.0),
                        Vec3::new(0.0, 0.0, 0.0),
                    ),
                    EftObjectKind::Other { position, .. } => (
                        vec3_from(*position),
                        Vec3::new(0.0, 0.0, 0.0),
                        Vec3::new(1.0, 1.0, 1.0),
                        None,
                        None,
                        Vec3::new(0.0, 0.0, 0.0),
                        Vec3::new(0.0, 0.0, 0.0),
                    ),
                };

            if let Some(ref e) = entity {
                e.set_visible(false);
            }

            runtimes.push(EftObjectRuntime {
                visible: false,
                entity,
                clump_slot,
                base_pos,
                base_rot,
                base_scale,
                cur_pos: base_pos,
                cur_rot: base_rot,
                cur_scale: base_scale,
                emit_accum: 0.0,
                emit_seed: (idx as u32).wrapping_mul(2654435761) ^ 0x517cc1b7,
                particles: Vec::new(),
                camera_active: false,
                cam_base_pos: cam_pos,
                cam_base_look_at: cam_look,
                cam_cur_pos: cam_pos,
                cam_cur_look_at: cam_look,
            });
        }

        let duration = effect.total_duration();
        let task_count = effect.tasks.len();
        self.active.push(ActiveEftInstance {
            effect,
            anchor_pos,
            yaw_rad,
            age: 0.0,
            duration,
            objects: runtimes,
            fired_tasks: vec![false; task_count],
        });
        true
    }

    pub fn update(&mut self, dt: f32) {
        self.active_camera = None;
        let mut finished_indices = Vec::new();

        for (inst_idx, inst) in self.active.iter_mut().enumerate() {
            inst.age += dt;
            let t = inst.age;
            let scheduled = inst.effect.scheduled_tasks();

            // Reset interpolated transforms to base before applying active tasks.
            for obj in &mut inst.objects {
                obj.cur_pos = obj.base_pos;
                obj.cur_rot = obj.base_rot;
                obj.cur_scale = obj.base_scale;
                obj.cam_cur_pos = obj.cam_base_pos;
                obj.cam_cur_look_at = obj.cam_base_look_at;
            }

            for (task_idx, st) in scheduled.iter().enumerate() {
                let Some(obj_rt) = inst.objects.get_mut(st.task.object_index) else {
                    continue;
                };
                if t < st.start_time {
                    continue;
                }

                let just_started = !inst.fired_tasks[task_idx];
                if just_started {
                    inst.fired_tasks[task_idx] = true;
                }

                let progress = if st.end_time > st.start_time {
                    ((t - st.start_time) / (st.end_time - st.start_time)).clamp(0.0, 1.0)
                } else {
                    1.0
                };

                match &st.task.kind {
                    EftTaskKind::ShowObj | EftTaskKind::PlayEffect { .. } => {
                        obj_rt.visible = true;
                    }
                    EftTaskKind::HideObj | EftTaskKind::StopEffect { .. } => {
                        obj_rt.visible = false;
                    }
                    EftTaskKind::StartCamera => {
                        obj_rt.camera_active = true;
                    }
                    EftTaskKind::StopCamera => {
                        obj_rt.camera_active = false;
                    }
                    EftTaskKind::PlaySound3D { .. } => {
                        if just_started {
                            if let Some(EftObjectKind::Sound3D(snd)) = inst
                                .effect
                                .objects
                                .get(st.task.object_index)
                                .map(|o| &o.kind)
                            {
                                if !snd.sound_file.trim().is_empty() {
                                    self.pending_sounds.push(snd.sound_file.clone());
                                }
                            }
                        }
                    }
                    EftTaskKind::Position {
                        target,
                        rollback,
                        result_relative,
                        ..
                    } => {
                        let k = if *rollback {
                            1.0 - (2.0 * progress - 1.0).abs()
                        } else {
                            progress
                        };
                        let dst = if *result_relative {
                            Vec3::new(
                                obj_rt.base_pos.x + target[0],
                                obj_rt.base_pos.y + target[1],
                                obj_rt.base_pos.z + target[2],
                            )
                        } else {
                            vec3_from(*target)
                        };
                        obj_rt.cur_pos = lerp_vec3(obj_rt.base_pos, dst, k);
                        obj_rt.cam_cur_pos = lerp_vec3(obj_rt.cam_base_pos, dst, k);
                    }
                    EftTaskKind::Scale { scale, rollback } => {
                        let k = if *rollback {
                            1.0 - (2.0 * progress - 1.0).abs()
                        } else {
                            progress
                        };
                        let dst = Vec3::new(
                            if scale[0].abs() > 1e-3 {
                                scale[0]
                            } else {
                                obj_rt.base_scale.x
                            },
                            if scale[1].abs() > 1e-3 {
                                scale[1]
                            } else {
                                obj_rt.base_scale.y
                            },
                            if scale[2].abs() > 1e-3 {
                                scale[2]
                            } else {
                                obj_rt.base_scale.z
                            },
                        );
                        obj_rt.cur_scale = lerp_vec3(obj_rt.base_scale, dst, k);
                    }
                    EftTaskKind::Rotate {
                        angle, rollback, ..
                    } => {
                        let k = if *rollback {
                            1.0 - (2.0 * progress - 1.0).abs()
                        } else {
                            progress
                        };
                        let delta = Vec3::new(angle[0] * k, angle[1] * k, angle[2] * k);
                        obj_rt.cur_rot = Vec3::new(
                            obj_rt.base_rot.x + delta.x,
                            obj_rt.base_rot.y + delta.y,
                            obj_rt.base_rot.z + delta.z,
                        );
                    }
                    EftTaskKind::Revolute { angle, .. } => {
                        let yaw_deg = angle[1] * progress;
                        let yaw = yaw_deg.to_radians();
                        let rel = Vec3::new(
                            obj_rt.cam_cur_pos.x - obj_rt.cam_cur_look_at.x,
                            obj_rt.cam_cur_pos.y - obj_rt.cam_cur_look_at.y,
                            obj_rt.cam_cur_pos.z - obj_rt.cam_cur_look_at.z,
                        );
                        let (s, c) = yaw.sin_cos();
                        obj_rt.cam_cur_pos = Vec3::new(
                            obj_rt.cam_cur_look_at.x + rel.x * c - rel.z * s,
                            obj_rt.cam_cur_look_at.y + rel.y,
                            obj_rt.cam_cur_look_at.z + rel.x * s + rel.z * c,
                        );
                    }
                    _ => {}
                }
            }

            // Update 3D Clump entities, particle emitters, and camera track.
            for (obj_idx, obj_rt) in inst.objects.iter_mut().enumerate() {
                let def = &inst.effect.objects[obj_idx];
                let world_pos = transform_point(inst.anchor_pos, inst.yaw_rad, obj_rt.cur_pos);

                if let Some(ref entity) = obj_rt.entity {
                    entity.set_visible(obj_rt.visible);
                    if obj_rt.visible {
                        let mut xform = Transform::new();
                        xform.set_position(&world_pos);
                        let rot_y = inst.yaw_rad + obj_rt.cur_rot.y.to_radians();
                        if rot_y.abs() > 1e-4 {
                            xform.rotate_axis_angle(&Vec3::UP, rot_y);
                        }
                        let sx = obj_rt.cur_scale.x.clamp(0.05, 12.0);
                        let sy = obj_rt.cur_scale.y.clamp(0.05, 12.0);
                        let sz = obj_rt.cur_scale.z.clamp(0.05, 12.0);
                        xform.scale_local(&Vec3::new(sx, sy, sz));
                        *entity.transform().borrow_mut() = xform;
                    }
                }

                if let EftObjectKind::Particle(p) = &def.kind {
                    update_emitter(obj_rt, p, world_pos, inst.yaw_rad, dt);
                }

                if obj_rt.camera_active {
                    let eye = transform_point(inst.anchor_pos, inst.yaw_rad, obj_rt.cam_cur_pos);
                    let look_at =
                        transform_point(inst.anchor_pos, inst.yaw_rad, obj_rt.cam_cur_look_at);
                    // Guard against degenerate zero-length look vectors.
                    let dx = eye.x - look_at.x;
                    let dy = eye.y - look_at.y;
                    let dz = eye.z - look_at.z;
                    if dx * dx + dy * dy + dz * dz > 1.0 {
                        self.active_camera = Some(EftCameraPose { eye, look_at });
                    }
                }
            }

            if inst.age >= inst.duration {
                finished_indices.push(inst_idx);
            }
        }

        for idx in finished_indices.into_iter().rev() {
            let inst = self.active.remove(idx);
            self.release_instance(inst);
        }
    }

    /// Collects all live particles and visible billboards for 2D overlay rendering.
    pub fn collect_sprites(&self) -> Vec<EftParticleSprite> {
        let mut out = Vec::new();
        for inst in &self.active {
            for (obj_idx, obj_rt) in inst.objects.iter().enumerate() {
                for p in &obj_rt.particles {
                    let k = (p.age / p.life).clamp(0.0, 1.0);
                    out.push(EftParticleSprite {
                        world_pos: p.pos,
                        size: p.start_size + (p.end_size - p.start_size) * k,
                        rgba: [
                            p.start_rgba[0] + (p.end_rgba[0] - p.start_rgba[0]) * k,
                            p.start_rgba[1] + (p.end_rgba[1] - p.start_rgba[1]) * k,
                            p.start_rgba[2] + (p.end_rgba[2] - p.start_rgba[2]) * k,
                            (p.start_rgba[3] + (p.end_rgba[3] - p.start_rgba[3]) * k)
                                * (1.0 - k * 0.4),
                        ],
                        additive: p.additive,
                    });
                }
                if obj_rt.visible {
                    if let EftObjectKind::Billboard(b) = &inst.effect.objects[obj_idx].kind {
                        let world_pos =
                            transform_point(inst.anchor_pos, inst.yaw_rad, obj_rt.cur_pos);
                        let sz = (b.width * obj_rt.cur_scale.x)
                            .max(b.height * obj_rt.cur_scale.y)
                            .clamp(6.0, 120.0);
                        out.push(EftParticleSprite {
                            world_pos,
                            size: sz,
                            rgba: rgba_u8_to_f32(b.color_rgba),
                            additive: b.alpha_blend,
                        });
                    }
                }
            }
        }
        out
    }

    pub fn active_count(&self) -> usize {
        self.active.len()
    }

    fn acquire_clump(
        &mut self,
        file_name: &str,
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
    ) -> Option<(ComRc<IEntity>, String, usize)> {
        let key = file_name.trim().to_ascii_uppercase();
        if key.is_empty() {
            return None;
        }
        let pool = self.clump_pool.entry(key.clone()).or_default();
        if let Some((idx, (entity, in_use))) =
            pool.iter_mut().enumerate().find(|(_, (_, used))| !*used)
        {
            *in_use = true;
            return Some((entity.clone(), key, idx));
        }
        if pool.len() >= 4 {
            return None;
        }
        let entity = loader.load_effect_clump_rel(file_name)?;
        entity.set_visible(false);
        scene.add_entity(entity.clone());
        let idx = pool.len();
        pool.push((entity.clone(), true));
        Some((entity, key, idx))
    }

    fn release_instance(&mut self, inst: ActiveEftInstance) {
        for obj in inst.objects {
            if let Some(ent) = obj.entity {
                ent.set_visible(false);
            }
            if let Some((key, idx)) = obj.clump_slot {
                if let Some(slot) = self.clump_pool.get_mut(&key).and_then(|p| p.get_mut(idx)) {
                    slot.1 = false;
                }
            }
        }
    }
}

fn update_emitter(
    rt: &mut EftObjectRuntime,
    spec: &EftParticle,
    world_pos: Vec3,
    yaw_rad: f32,
    dt: f32,
) {
    // Advance existing particles.
    for p in &mut rt.particles {
        p.age += dt;
        p.vel.x += spec.force[0] * dt;
        p.vel.y += spec.force[1] * dt;
        p.vel.z += spec.force[2] * dt;
        p.pos.x += p.vel.x * dt;
        p.pos.y += p.vel.y * dt;
        p.pos.z += p.vel.z * dt;
    }
    rt.particles.retain(|p| p.age < p.life);

    if !rt.visible {
        return;
    }

    rt.emit_accum += dt;
    let gap = spec.emit_gap.max(0.03);
    let max_prt = (spec.max_prt as usize).min(48);
    while rt.emit_accum >= gap && rt.particles.len() < max_prt {
        rt.emit_accum -= gap;
        for _ in 0..spec.prt_emit.clamp(1, 6) {
            if rt.particles.len() >= max_prt {
                break;
            }
            let rx = next_rand_signed(&mut rt.emit_seed);
            let ry = next_rand_signed(&mut rt.emit_seed);
            let rz = next_rand_signed(&mut rt.emit_seed);
            let dir = rotate_y(
                Vec3::new(
                    spec.init_dir[0] + rx * 0.35,
                    spec.init_dir[1] + ry * 0.35,
                    spec.init_dir[2] + rz * 0.35,
                ),
                yaw_rad,
            );
            let vel = Vec3::new(
                dir.x * spec.init_vel,
                dir.y * spec.init_vel,
                dir.z * spec.init_vel,
            );
            rt.particles.push(LiveParticle {
                pos: Vec3::new(
                    world_pos.x + rx * 6.0,
                    world_pos.y + ry.abs() * 6.0,
                    world_pos.z + rz * 6.0,
                ),
                vel,
                age: 0.0,
                life: spec.prt_life.clamp(0.15, 3.0),
                start_size: spec.start_size[0].max(spec.start_size[1]).clamp(4.0, 48.0),
                end_size: spec.end_size[0].max(spec.end_size[1]).clamp(2.0, 64.0),
                start_rgba: rgba_u8_to_f32(spec.start_color),
                end_rgba: rgba_u8_to_f32(spec.end_color),
                additive: spec.alpha_blend,
            });
        }
    }
}

fn next_rand_signed(seed: &mut u32) -> f32 {
    *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
    ((*seed >> 8) as f32 / (1u32 << 24) as f32) * 2.0 - 1.0
}

fn vec3_from(v: [f32; 3]) -> Vec3 {
    Vec3::new(v[0], v[1], v[2])
}

fn lerp_vec3(a: Vec3, b: Vec3, k: f32) -> Vec3 {
    Vec3::new(
        a.x + (b.x - a.x) * k,
        a.y + (b.y - a.y) * k,
        a.z + (b.z - a.z) * k,
    )
}

fn rotate_y(v: Vec3, yaw: f32) -> Vec3 {
    let (s, c) = yaw.sin_cos();
    Vec3::new(v.x * c + v.z * s, v.y, -v.x * s + v.z * c)
}

fn transform_point(anchor: Vec3, yaw: f32, local: Vec3) -> Vec3 {
    let r = rotate_y(local, yaw);
    Vec3::new(anchor.x + r.x, anchor.y + r.y, anchor.z + r.z)
}

fn rgba_u8_to_f32(c: [u8; 4]) -> [f32; 4] {
    [
        c[0] as f32 / 255.0,
        c[1] as f32 / 255.0,
        c[2] as f32 / 255.0,
        c[3] as f32 / 255.0,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use fileformats::pal4::eft::{EftCamera, EftObject, EftSound3D, EftTask};

    #[test]
    fn eft_player_evaluates_camera_track_particles_and_sounds() {
        let effect = Rc::new(EftEffect {
            camera_start: 1.0,
            distance_clip: 0.0,
            objects: vec![
                EftObject {
                    label: "cam".into(),
                    kind: EftObjectKind::Camera(EftCamera {
                        position: [0.0, 30.0, 80.0],
                        look_at: [0.0, 20.0, 0.0],
                        lock_look_at: true,
                        ..Default::default()
                    }),
                },
                EftObject {
                    label: "prt".into(),
                    kind: EftObjectKind::Particle(EftParticle {
                        position: [0.0, 10.0, 0.0],
                        start_size: [10.0, 10.0],
                        end_size: [20.0, 20.0],
                        start_color: [255, 128, 0, 255],
                        end_color: [255, 0, 0, 0],
                        init_vel: 15.0,
                        init_dir: [0.0, 1.0, 0.0],
                        emit_gap: 0.05,
                        prt_emit: 2,
                        max_prt: 16,
                        prt_life: 1.0,
                        is_billboard: true,
                        alpha_blend: true,
                        ..Default::default()
                    }),
                },
                EftObject {
                    label: "sfx".into(),
                    kind: EftObjectKind::Sound3D(EftSound3D {
                        sound_file: "WE221.wav".into(),
                        is_2d: true,
                        position: [0.0; 3],
                    }),
                },
            ],
            tasks: vec![
                EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 0.0,
                    expect_time: 0.0,
                    kind: EftTaskKind::StartCamera,
                },
                EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 0.0,
                    expect_time: 1.0,
                    kind: EftTaskKind::Position {
                        target: [0.0, 50.0, 120.0],
                        face_target: false,
                        rollback: false,
                        result_relative: false,
                    },
                },
                EftTask {
                    object_index: 0,
                    wait_mode: 1,
                    wait_time: 0.0,
                    expect_time: 0.0,
                    kind: EftTaskKind::StopCamera,
                },
                EftTask {
                    object_index: 1,
                    wait_mode: 2,
                    wait_time: 0.0,
                    expect_time: 1.0,
                    kind: EftTaskKind::ShowObj,
                },
                EftTask {
                    object_index: 2,
                    wait_mode: 2,
                    wait_time: 0.1,
                    expect_time: 0.0,
                    kind: EftTaskKind::PlaySound3D { looping: false },
                },
            ],
            targets: vec![],
        });

        let mut player = EftCombatPlayer::new();
        let runtimes = vec![
            EftObjectRuntime {
                visible: false,
                entity: None,
                clump_slot: None,
                base_pos: Vec3::new(0.0, 30.0, 80.0),
                base_rot: Vec3::new(0.0, 0.0, 0.0),
                base_scale: Vec3::new(1.0, 1.0, 1.0),
                cur_pos: Vec3::new(0.0, 30.0, 80.0),
                cur_rot: Vec3::new(0.0, 0.0, 0.0),
                cur_scale: Vec3::new(1.0, 1.0, 1.0),
                emit_accum: 0.0,
                emit_seed: 1,
                particles: vec![],
                camera_active: false,
                cam_base_pos: Vec3::new(0.0, 30.0, 80.0),
                cam_base_look_at: Vec3::new(0.0, 20.0, 0.0),
                cam_cur_pos: Vec3::new(0.0, 30.0, 80.0),
                cam_cur_look_at: Vec3::new(0.0, 20.0, 0.0),
            },
            EftObjectRuntime {
                visible: false,
                entity: None,
                clump_slot: None,
                base_pos: Vec3::new(0.0, 10.0, 0.0),
                base_rot: Vec3::new(0.0, 0.0, 0.0),
                base_scale: Vec3::new(1.0, 1.0, 1.0),
                cur_pos: Vec3::new(0.0, 10.0, 0.0),
                cur_rot: Vec3::new(0.0, 0.0, 0.0),
                cur_scale: Vec3::new(1.0, 1.0, 1.0),
                emit_accum: 0.0,
                emit_seed: 2,
                particles: vec![],
                camera_active: false,
                cam_base_pos: Vec3::new(0.0, 0.0, 0.0),
                cam_base_look_at: Vec3::new(0.0, 0.0, 0.0),
                cam_cur_pos: Vec3::new(0.0, 0.0, 0.0),
                cam_cur_look_at: Vec3::new(0.0, 0.0, 0.0),
            },
            EftObjectRuntime {
                visible: false,
                entity: None,
                clump_slot: None,
                base_pos: Vec3::new(0.0, 0.0, 0.0),
                base_rot: Vec3::new(0.0, 0.0, 0.0),
                base_scale: Vec3::new(1.0, 1.0, 1.0),
                cur_pos: Vec3::new(0.0, 0.0, 0.0),
                cur_rot: Vec3::new(0.0, 0.0, 0.0),
                cur_scale: Vec3::new(1.0, 1.0, 1.0),
                emit_accum: 0.0,
                emit_seed: 3,
                particles: vec![],
                camera_active: false,
                cam_base_pos: Vec3::new(0.0, 0.0, 0.0),
                cam_base_look_at: Vec3::new(0.0, 0.0, 0.0),
                cam_cur_pos: Vec3::new(0.0, 0.0, 0.0),
                cam_cur_look_at: Vec3::new(0.0, 0.0, 0.0),
            },
        ];

        player.active.push(ActiveEftInstance {
            duration: effect.total_duration(),
            fired_tasks: vec![false; effect.tasks.len()],
            effect,
            anchor_pos: Vec3::new(0.0, 0.0, 0.0),
            yaw_rad: 0.0,
            age: 0.0,
            objects: runtimes,
        });

        // Halfway through: camera interpolated to (0, 40, 100), particles spawned, sound queued.
        player.update(0.5);
        let cam = player.active_camera.expect("camera track should be active");
        assert!((cam.eye.y - 40.0).abs() < 1e-3);
        assert!((cam.eye.z - 100.0).abs() < 1e-3);
        assert!(!player.collect_sprites().is_empty());
        assert_eq!(player.pending_sounds, vec!["WE221.wav".to_string()]);

        // Past StopCameraTask (t = 1.05): camera released.
        player.update(0.55);
        assert!(player.active_camera.is_none());
    }
}
