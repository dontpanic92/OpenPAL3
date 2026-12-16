//! Runtime player for decoded PAL4 `.eft` effect scripts in combat.
//!
//! Drives authored `ClumpObject` 3D meshes, `RtkPrtStdAtomicObject` /
//! `BillBordObject` particle emitters, `Sound3DObject` SFX cues, and
//! `CameraObject` cinematic camera tracks along the `.eft` `TaskList` timeline.

use std::{collections::HashMap, path::Path, rc::Rc};

use common::store_ext::StoreExt2;
use crosscom::ComRc;
use fileformats::pal4::eft::{EftEffect, EftObjectKind, EftParticle, EftTaskKind};
use radiance::{
    comdef::{IEntity, IEntityExt, IScene},
    math::{Transform, Vec2, Vec3},
    rendering::{
        BlendMode, CullMode, DepthMode, MaterialDef, MaterialParams, ShaderProgram, TextureStore,
        VertexBuffer, VertexComponents,
    },
    scene::CoreEntity,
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
    /// Dynamic 3D billboard quad entity for Particle / Billboard emitters (depth-tested).
    quad_entity: Option<ComRc<IEntity>>,
    quad_capacity: usize,
    base_pos: Vec3,
    base_rot: Vec3,
    base_scale: Vec3,
    cur_pos: Vec3,
    cur_rot: Vec3,
    cur_scale: Vec3,
    base_color: [f32; 4],
    cur_color: [f32; 4],
    emit_accum: f32,
    emit_seed: u32,
    rump_accum: f32,
    particles: Vec<LiveParticle>,
    camera_active: bool,
    cam_base_pos: Vec3,
    cam_base_look_at: Vec3,
    cam_cur_pos: Vec3,
    cam_cur_look_at: Vec3,
}

struct ActiveEftInstance {
    tag: Option<&'static str>,
    non_blocking: bool,
    effect: Rc<EftEffect>,
    anchor_pos: Vec3,
    target_pos: Vec3,
    yaw_rad: f32,
    age: f32,
    duration: f32,
    objects: Vec<EftObjectRuntime>,
    fired_tasks: Vec<bool>,
    /// Set when an authored `MessageTask` with `Attr_Task_Message_What = "ENDACT"` fires,
    /// releasing the combat action lock while lingering trail particles finish playing.
    end_act_fired: bool,
}

/// Manages decoded `.eft` caches and active playback instances in a combat scene.
pub struct EftCombatPlayer {
    cache: HashMap<String, Option<Rc<EftEffect>>>,
    clump_pool: HashMap<String, Vec<(ComRc<IEntity>, bool)>>,
    active: Vec<ActiveEftInstance>,
    pub active_camera: Option<EftCameraPose>,
    /// Active `.eft` `WobbleTask` camera quake `(range, fps)`.
    pub active_wobble: Option<(f32, f32)>,
    /// Active `.eft` `SlowMotionTask` time scale (`Attr_Task_SlowMotion_ScaleTime`).
    pub active_time_scale: Option<f32>,
    pub pending_sounds: Vec<String>,
    /// Authored `MessageTask` cues (`"ATK"`, `"ENDACT"`) emitted on their scheduled timestamp,
    /// paired with the effect's target world position.
    pub pending_messages: Vec<(String, Vec3)>,
}

impl Default for EftCombatPlayer {
    fn default() -> Self {
        Self {
            cache: HashMap::new(),
            clump_pool: HashMap::new(),
            active: Vec::new(),
            active_camera: None,
            active_wobble: None,
            active_time_scale: None,
            pending_sounds: Vec::new(),
            pending_messages: Vec::new(),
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
        self.play_internal(
            None,
            effect_name,
            anchor_pos,
            target_pos,
            false,
            scene,
            loader,
        )
    }

    /// Plays a tagged camera `.eft` script (replacing any existing instance with
    /// the same `tag`). When `non_blocking` is `true`, the camera track does not
    /// pause ATB via `has_blocking_effect()` (used for `CA15..CA18` UI-control
    /// orbit cameras and `CA47` victory orbit).
    pub fn play_camera(
        &mut self,
        tag: &'static str,
        effect_name: &str,
        anchor_pos: Vec3,
        target_pos: Vec3,
        non_blocking: bool,
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
    ) -> bool {
        self.stop_tag(tag);
        self.play_internal(
            Some(tag),
            effect_name,
            anchor_pos,
            target_pos,
            non_blocking,
            scene,
            loader,
        )
    }

    /// Stops and releases all active `.eft` instances matching `tag`
    /// (e.g. `re_close_ui_control` `0x53d050` stopping `CA15..CA18`).
    pub fn stop_tag(&mut self, tag: &'static str) {
        let mut i = 0;
        while i < self.active.len() {
            if self.active[i].tag == Some(tag) {
                let inst = self.active.remove(i);
                self.release_instance(inst);
            } else {
                i += 1;
            }
        }
    }

    fn play_internal(
        &mut self,
        tag: Option<&'static str>,
        effect_name: &str,
        anchor_pos: Vec3,
        target_pos: Vec3,
        non_blocking: bool,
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

        // Keep untagged VFX instances bounded so heavy AoE spells never stall rendering.
        if tag.is_none() && self.active.iter().filter(|i| i.tag.is_none()).count() >= 6 {
            if let Some(pos) = self.active.iter().position(|i| i.tag.is_none()) {
                let oldest = self.active.remove(pos);
                self.release_instance(oldest);
            }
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

            const CYLINDER_SEGMENTS: usize = 12;
            let (quad_entity, quad_capacity) = match &obj.kind {
                EftObjectKind::Particle(p) => {
                    let cap = (p.max_prt as usize).clamp(1, 48);
                    let ent = build_eft_quad_entity(loader, scene, &p.texture, p.additive, cap);
                    (ent, cap)
                }
                EftObjectKind::Billboard(b) => {
                    let ent = build_eft_quad_entity(loader, scene, &b.texture, b.alpha_blend, 1);
                    (ent, 1)
                }
                EftObjectKind::Cylinder(c) => {
                    let ent =
                        build_eft_quad_entity(loader, scene, &c.texture, true, CYLINDER_SEGMENTS);
                    (ent, CYLINDER_SEGMENTS)
                }
                _ => (None, 0),
            };
            let base_color = match &obj.kind {
                EftObjectKind::Billboard(b) => rgba_u8_to_f32(b.color_rgba),
                _ => [1.0, 1.0, 1.0, 1.0],
            };

            runtimes.push(EftObjectRuntime {
                visible: false,
                entity,
                clump_slot,
                quad_entity,
                quad_capacity,
                base_pos,
                base_rot,
                base_scale,
                cur_pos: base_pos,
                cur_rot: base_rot,
                cur_scale: base_scale,
                base_color,
                cur_color: base_color,
                emit_accum: 0.0,
                emit_seed: (idx as u32).wrapping_mul(2654435761) ^ 0x517cc1b7,
                rump_accum: 0.0,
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
            tag,
            non_blocking,
            effect,
            anchor_pos,
            target_pos,
            yaw_rad,
            age: 0.0,
            duration,
            objects: runtimes,
            fired_tasks: vec![false; task_count],
            end_act_fired: false,
        });
        true
    }

    pub fn update(&mut self, dt: f32) {
        self.update_with_camera(dt, Vec3::EAST, Vec3::UP);
    }

    pub fn update_with_camera(&mut self, dt: f32, cam_right: Vec3, cam_up: Vec3) {
        self.active_camera = None;
        self.active_wobble = None;
        self.active_time_scale = None;
        let mut finished_indices = Vec::new();

        for (inst_idx, inst) in self.active.iter_mut().enumerate() {
            inst.age += dt;
            let t = inst.age;
            let scheduled = inst.effect.scheduled_tasks();

            // Reset interpolated transforms to base before applying active tasks, and age
            // any existing `RumpShahdowTask` afterimages on non-Particle objects before
            // this frame spawns new ones.
            for (obj_idx, obj) in inst.objects.iter_mut().enumerate() {
                obj.cur_pos = obj.base_pos;
                obj.cur_rot = obj.base_rot;
                obj.cur_scale = obj.base_scale;
                obj.cur_color = obj.base_color;
                obj.cam_cur_pos = obj.cam_base_pos;
                obj.cam_cur_look_at = obj.cam_base_look_at;
                if !matches!(
                    inst.effect.objects[obj_idx].kind,
                    EftObjectKind::Particle(_)
                ) && !obj.particles.is_empty()
                {
                    for p in &mut obj.particles {
                        p.age += dt;
                    }
                    obj.particles.retain(|p| p.age < p.life);
                }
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
                    EftTaskKind::HideObj
                    | EftTaskKind::StopEffect { .. }
                    | EftTaskKind::PauseEffect => {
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
                    EftTaskKind::ChangeColor { end_rgba, rollback } => {
                        let k = if *rollback {
                            1.0 - (2.0 * progress - 1.0).abs()
                        } else {
                            progress
                        };
                        let dst = rgba_u8_to_f32(*end_rgba);
                        for ch in 0..4 {
                            obj_rt.cur_color[ch] =
                                obj_rt.base_color[ch] + (dst[ch] - obj_rt.base_color[ch]) * k;
                        }
                    }
                    EftTaskKind::Decress {
                        decress,
                        incress,
                        time,
                    } => {
                        let span = if *time > 1e-4 {
                            *time
                        } else {
                            (st.end_time - st.start_time).max(1e-4)
                        };
                        let k = ((t - st.start_time) / span).clamp(0.0, 1.0);
                        let alpha_mult = if *decress && !*incress {
                            1.0 - k
                        } else if *incress && !*decress {
                            k
                        } else {
                            1.0
                        };
                        obj_rt.cur_color[3] = (obj_rt.base_color[3] * alpha_mult).clamp(0.0, 1.0);
                    }
                    EftTaskKind::Wobble { fps, range } => {
                        let active_window = st.end_time <= st.start_time || t <= st.end_time;
                        if active_window && *range > 0.0 {
                            let next = match self.active_wobble {
                                Some((cur_r, cur_f)) if cur_r >= *range => (cur_r, cur_f),
                                _ => (*range, *fps),
                            };
                            self.active_wobble = Some(next);
                        }
                    }
                    EftTaskKind::SlowMotion { scale_time } => {
                        let active_window = st.end_time <= st.start_time || t <= st.end_time;
                        if active_window {
                            self.active_time_scale = Some(*scale_time);
                        }
                    }
                    EftTaskKind::Message { what } => {
                        if just_started && !what.is_empty() {
                            if what.eq_ignore_ascii_case("ENDACT") {
                                inst.end_act_fired = true;
                            }
                            self.pending_messages.push((what.clone(), inst.target_pos));
                        }
                    }
                    EftTaskKind::Track {
                        points,
                        track_time,
                        looping,
                        result_relative,
                        track_type,
                        ..
                    } => {
                        if let Some(sampled) = sample_track_points(
                            points,
                            t - st.start_time,
                            *track_time,
                            *looping,
                            *track_type,
                        ) {
                            let pos = if *result_relative {
                                Vec3::new(
                                    obj_rt.base_pos.x + sampled.x,
                                    obj_rt.base_pos.y + sampled.y,
                                    obj_rt.base_pos.z + sampled.z,
                                )
                            } else {
                                sampled
                            };
                            obj_rt.cur_pos = pos;
                            obj_rt.cam_cur_pos = pos;
                        }
                    }
                    EftTaskKind::RumpShadow {
                        fps,
                        life,
                        max_count,
                        ..
                    } => {
                        let active_window = st.end_time <= st.start_time || t <= st.end_time;
                        if active_window && obj_rt.visible {
                            obj_rt.rump_accum += dt;
                            let step = (1.0 / (*fps).max(1.0)).max(0.016);
                            while obj_rt.rump_accum >= step {
                                obj_rt.rump_accum -= step;
                                if obj_rt.particles.len() >= *max_count {
                                    obj_rt.particles.remove(0);
                                }
                                let world_pos =
                                    transform_point(inst.anchor_pos, inst.yaw_rad, obj_rt.cur_pos);
                                obj_rt.particles.push(LiveParticle {
                                    pos: world_pos,
                                    vel: Vec3::new(0.0, 0.0, 0.0),
                                    age: 0.0,
                                    life: *life,
                                    start_size: 16.0 * obj_rt.cur_scale.x.clamp(0.4, 3.0),
                                    end_size: 10.0 * obj_rt.cur_scale.x.clamp(0.4, 3.0),
                                    start_rgba: [
                                        obj_rt.cur_color[0],
                                        obj_rt.cur_color[1],
                                        obj_rt.cur_color[2],
                                        obj_rt.cur_color[3] * 0.55,
                                    ],
                                    end_rgba: [
                                        obj_rt.cur_color[0],
                                        obj_rt.cur_color[1],
                                        obj_rt.cur_color[2],
                                        0.0,
                                    ],
                                    additive: true,
                                });
                            }
                        }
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
                    if let Some(ref qe) = obj_rt.quad_entity {
                        update_particle_quad_mesh(
                            qe,
                            &obj_rt.particles,
                            obj_rt.quad_capacity,
                            cam_right,
                            cam_up,
                        );
                    }
                } else if let EftObjectKind::Billboard(b) = &def.kind {
                    if let Some(ref qe) = obj_rt.quad_entity {
                        update_billboard_quad_mesh(
                            qe,
                            obj_rt.visible,
                            world_pos,
                            (b.width * obj_rt.cur_scale.x).clamp(4.0, 140.0),
                            (b.height * obj_rt.cur_scale.y).clamp(4.0, 140.0),
                            obj_rt.cur_color,
                            cam_right,
                            cam_up,
                        );
                    }
                } else if let EftObjectKind::Cylinder(c) = &def.kind {
                    if let Some(ref qe) = obj_rt.quad_entity {
                        let rot_y = inst.yaw_rad + obj_rt.cur_rot.y.to_radians();
                        update_cylinder_quad_mesh(
                            qe,
                            obj_rt.visible,
                            obj_rt.quad_capacity,
                            world_pos,
                            rot_y,
                            (c.bottom_radius * obj_rt.cur_scale.x).clamp(1.0, 180.0),
                            ((c.bottom_radius - c.shrink_size).max(0.5) * obj_rt.cur_scale.x)
                                .clamp(0.5, 180.0),
                            (c.height * obj_rt.cur_scale.y).clamp(2.0, 320.0),
                            obj_rt.cur_color,
                        );
                    }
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

            let has_looping_track = inst
                .effect
                .tasks
                .iter()
                .any(|t| matches!(t.kind, EftTaskKind::Track { looping: true, .. }));
            if inst.age >= inst.duration
                && !(inst.non_blocking && (inst.duration <= 0.0 || has_looping_track))
            {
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
                            rgba: obj_rt.cur_color,
                            additive: b.alpha_blend,
                        });
                    }
                }
            }
        }
        out
    }

    /// Returns true if `.eft` particles/billboards are rendered as 3D depth-tested quads.
    pub fn renders_3d_quads(&self) -> bool {
        self.active
            .iter()
            .any(|inst| inst.objects.iter().any(|o| o.quad_entity.is_some()))
    }

    pub fn active_count(&self) -> usize {
        self.active.len()
    }

    /// Returns `true` while any blocking `.eft` instance is still running and has not yet
    /// signaled `MessageTask` `"ENDACT"`. Non-blocking ambient/UI/victory camera scripts
    /// (`CA9..11`, `CA15..18`, `CA47`) never stall ATB.
    pub fn has_blocking_effect(&self) -> bool {
        self.active
            .iter()
            .any(|inst| !inst.non_blocking && !inst.end_act_fired)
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
            if let Some(qent) = obj.quad_entity {
                qent.set_visible(false);
            }
            if let Some((key, idx)) = obj.clump_slot {
                if let Some(slot) = self.clump_pool.get_mut(&key).and_then(|p| p.get_mut(idx)) {
                    slot.1 = false;
                }
            }
        }
    }
}

/// Builds a depth-tested 3D textured quad-batch entity for an `.eft` particle emitter or billboard.
fn build_eft_quad_entity(
    loader: &AssetLoader,
    scene: &ComRc<IScene>,
    texture_rel: &str,
    additive: bool,
    quad_capacity: usize,
) -> Option<ComRc<IEntity>> {
    #[cfg(vita)]
    {
        let _ = (loader, scene, texture_rel, additive, quad_capacity);
        return None;
    }
    #[cfg(not(vita))]
    {
        let tex = load_eft_texture(loader, texture_rel);
        let blend = if additive {
            BlendMode::Additive
        } else {
            BlendMode::AlphaBlend
        };
        let material = MaterialDef::builder(ShaderProgram::Pal4Effect)
            .debug_name("PAL4 Combat EFT Quad")
            .textures(vec![tex])
            .params(MaterialParams {
                alpha_ref: -1.,
                fog_exempt: true,
                render_last: true,
                ..Default::default()
            })
            .blend(blend)
            .depth(DepthMode::TestOnly)
            .cull(CullMode::None)
            .build();

        let cap = quad_capacity.max(1);
        let mut vertices = VertexBuffer::new(
            VertexComponents::POSITION
                | VertexComponents::DIFFUSE_ARGB
                | VertexComponents::TEXCOORD,
            cap * 4,
        );
        let mut indices = Vec::with_capacity(cap * 6);
        for i in 0..cap {
            let base = (i * 4) as u32;
            for corner in 0..4 {
                let idx = i * 4 + corner;
                vertices.set_component(idx, VertexComponents::POSITION, |p: &mut Vec3| {
                    *p = Vec3::new(0.0, 0.0, 0.0);
                });
                vertices.set_component(idx, VertexComponents::DIFFUSE_ARGB, |c: &mut u32| {
                    *c = 0;
                });
                let uv = match corner {
                    0 => Vec2::new(0.0, 0.0),
                    1 => Vec2::new(1.0, 0.0),
                    2 => Vec2::new(0.0, 1.0),
                    _ => Vec2::new(1.0, 1.0),
                };
                vertices.set_component(idx, VertexComponents::TEXCOORD, |t: &mut Vec2| {
                    *t = uv;
                });
            }
            indices.extend_from_slice(&[base, base + 1, base + 2, base + 1, base + 3, base + 2]);
        }

        let factory = loader.component_factory();
        let object = factory.create_render_object(vertices, indices, &material, true);
        let rendering = factory.create_rendering_component(vec![object]);
        let entity = CoreEntity::create(format!("eft-quads-{texture_rel}"), false);
        entity.set_rendering_component(Some(Rc::new(rendering)));
        entity.set_visible(false);
        scene.add_entity(entity.clone());
        Some(entity)
    }
}

fn load_eft_texture(
    loader: &AssetLoader,
    texture_rel: &str,
) -> std::sync::Arc<radiance::rendering::TextureDef> {
    let clean = texture_rel.trim().replace('\\', "/");
    if !clean.is_empty() {
        let base = Path::new("/gamedata/effect/tex").join(&clean);
        let candidates = [
            base.clone(),
            base.with_extension("dds"),
            base.with_extension("tga"),
        ];
        for cand in &candidates {
            if loader.vfs().exists(cand) {
                let key = cand.to_string_lossy().into_owned();
                if let Ok(bytes) = loader.vfs().read_to_end(cand) {
                    if let Ok(img) = image::load_from_memory(&bytes) {
                        let rgba = img.to_rgba8();
                        return TextureStore::get_or_update_straight(&key, || Some(rgba));
                    }
                }
            }
        }
    }
    // Soft radial glow fallback texture (32x32) when an .eft references a missing texture.
    TextureStore::get_or_update_straight("pal4-combat:eft_radial_glow", || {
        let mut img = image::RgbaImage::new(32, 32);
        for y in 0..32u32 {
            for x in 0..32u32 {
                let dx = (x as f32 + 0.5) / 16.0 - 1.0;
                let dy = (y as f32 + 0.5) / 16.0 - 1.0;
                let r = (dx * dx + dy * dy).sqrt().clamp(0.0, 1.0);
                let a = ((1.0 - r).powi(2) * 255.0).round() as u8;
                img.put_pixel(x, y, image::Rgba([255, 255, 255, a]));
            }
        }
        Some(img)
    })
}

fn pack_argb_f32(rgba: [f32; 4]) -> u32 {
    let r = (rgba[0].clamp(0.0, 1.0) * 255.0).round() as u32;
    let g = (rgba[1].clamp(0.0, 1.0) * 255.0).round() as u32;
    let b = (rgba[2].clamp(0.0, 1.0) * 255.0).round() as u32;
    let a = (rgba[3].clamp(0.0, 1.0) * 255.0).round() as u32;
    (a << 24) | (r << 16) | (g << 8) | b
}

fn write_quad_vertices(
    vb: &mut VertexBuffer,
    quad_idx: usize,
    center: Vec3,
    half_w: f32,
    half_h: f32,
    argb: u32,
    cam_right: Vec3,
    cam_up: Vec3,
) {
    let rx = cam_right.x * half_w;
    let ry = cam_right.y * half_w;
    let rz = cam_right.z * half_w;
    let ux = cam_up.x * half_h;
    let uy = cam_up.y * half_h;
    let uz = cam_up.z * half_h;
    let corners = [
        Vec3::new(center.x - rx + ux, center.y - ry + uy, center.z - rz + uz),
        Vec3::new(center.x + rx + ux, center.y + ry + uy, center.z + rz + uz),
        Vec3::new(center.x - rx - ux, center.y - ry - uy, center.z - rz - uz),
        Vec3::new(center.x + rx - ux, center.y + ry - uy, center.z + rz - uz),
    ];
    for (c, pos) in corners.into_iter().enumerate() {
        let vi = quad_idx * 4 + c;
        vb.set_component(vi, VertexComponents::POSITION, |p: &mut Vec3| {
            *p = pos;
        });
        vb.set_component(vi, VertexComponents::DIFFUSE_ARGB, |col: &mut u32| {
            *col = argb;
        });
    }
}

fn clear_quad_vertices(vb: &mut VertexBuffer, quad_idx: usize) {
    for c in 0..4 {
        let vi = quad_idx * 4 + c;
        vb.set_component(vi, VertexComponents::POSITION, |p: &mut Vec3| {
            *p = Vec3::new(0.0, 0.0, 0.0);
        });
        vb.set_component(vi, VertexComponents::DIFFUSE_ARGB, |col: &mut u32| {
            *col = 0;
        });
    }
}

fn update_particle_quad_mesh(
    entity: &ComRc<IEntity>,
    particles: &[LiveParticle],
    capacity: usize,
    cam_right: Vec3,
    cam_up: Vec3,
) {
    if particles.is_empty() {
        entity.set_visible(false);
        return;
    }
    entity.set_visible(true);
    let Some(rc) = entity.get_rendering_component() else {
        return;
    };
    let Some(ro) = rc.render_objects().first() else {
        return;
    };
    ro.as_dyn().update_vertices(&|mut vb| {
        let n = particles.len().min(capacity);
        for (i, p) in particles.iter().take(n).enumerate() {
            let k = (p.age / p.life).clamp(0.0, 1.0);
            let half = (p.start_size + (p.end_size - p.start_size) * k) * 0.5;
            let rgba = [
                p.start_rgba[0] + (p.end_rgba[0] - p.start_rgba[0]) * k,
                p.start_rgba[1] + (p.end_rgba[1] - p.start_rgba[1]) * k,
                p.start_rgba[2] + (p.end_rgba[2] - p.start_rgba[2]) * k,
                (p.start_rgba[3] + (p.end_rgba[3] - p.start_rgba[3]) * k) * (1.0 - k * 0.4),
            ];
            write_quad_vertices(
                &mut vb,
                i,
                p.pos,
                half,
                half,
                pack_argb_f32(rgba),
                cam_right,
                cam_up,
            );
        }
        for i in n..capacity {
            clear_quad_vertices(&mut vb, i);
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn update_billboard_quad_mesh(
    entity: &ComRc<IEntity>,
    visible: bool,
    world_pos: Vec3,
    width: f32,
    height: f32,
    color_rgba: [f32; 4],
    cam_right: Vec3,
    cam_up: Vec3,
) {
    if !visible || color_rgba[3] <= 0.005 {
        entity.set_visible(false);
        return;
    }
    entity.set_visible(true);
    let Some(rc) = entity.get_rendering_component() else {
        return;
    };
    let Some(ro) = rc.render_objects().first() else {
        return;
    };
    let argb = pack_argb_f32(color_rgba);
    ro.as_dyn().update_vertices(&|mut vb| {
        write_quad_vertices(
            &mut vb,
            0,
            world_pos,
            width * 0.5,
            height * 0.5,
            argb,
            cam_right,
            cam_up,
        );
    });
}

#[allow(clippy::too_many_arguments)]
fn update_cylinder_quad_mesh(
    entity: &ComRc<IEntity>,
    visible: bool,
    segments: usize,
    world_pos: Vec3,
    rot_y: f32,
    bottom_radius: f32,
    top_radius: f32,
    height: f32,
    color_rgba: [f32; 4],
) {
    if !visible || segments == 0 || color_rgba[3] <= 0.005 {
        entity.set_visible(false);
        return;
    }
    entity.set_visible(true);
    let Some(rc) = entity.get_rendering_component() else {
        return;
    };
    let Some(ro) = rc.render_objects().first() else {
        return;
    };
    let argb = pack_argb_f32(color_rgba);
    ro.as_dyn().update_vertices(&|mut vb| {
        let step = std::f32::consts::TAU / segments as f32;
        for i in 0..segments {
            let a0 = rot_y + i as f32 * step;
            let a1 = rot_y + (i + 1) as f32 * step;
            let (s0, c0) = a0.sin_cos();
            let (s1, c1) = a1.sin_cos();
            let tl = Vec3::new(
                world_pos.x + c0 * top_radius,
                world_pos.y + height,
                world_pos.z + s0 * top_radius,
            );
            let tr = Vec3::new(
                world_pos.x + c1 * top_radius,
                world_pos.y + height,
                world_pos.z + s1 * top_radius,
            );
            let bl = Vec3::new(
                world_pos.x + c0 * bottom_radius,
                world_pos.y,
                world_pos.z + s0 * bottom_radius,
            );
            let br = Vec3::new(
                world_pos.x + c1 * bottom_radius,
                world_pos.y,
                world_pos.z + s1 * bottom_radius,
            );
            for (c, pos) in [tl, tr, bl, br].into_iter().enumerate() {
                let vi = i * 4 + c;
                vb.set_component(vi, VertexComponents::POSITION, |p: &mut Vec3| {
                    *p = pos;
                });
                vb.set_component(vi, VertexComponents::DIFFUSE_ARGB, |col: &mut u32| {
                    *col = argb;
                });
            }
        }
    });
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

fn sample_track_points(
    points: &[[f32; 3]],
    elapsed: f32,
    track_time: f32,
    looping: bool,
    track_type: i32,
) -> Option<Vec3> {
    if points.is_empty() {
        return None;
    }
    if points.len() == 1 {
        return Some(vec3_from(points[0]));
    }
    let dur = track_time.max(1e-4);
    let u = if looping {
        (elapsed / dur).rem_euclid(1.0)
    } else {
        (elapsed / dur).clamp(0.0, 1.0)
    };
    let n = points.len();
    let seg_count = if looping { n } else { n - 1 };
    let scaled = u * seg_count as f32;
    let idx = (scaled.floor() as usize).min(seg_count - 1);
    let local_t = (scaled - idx as f32).clamp(0.0, 1.0);
    let p1 = vec3_from(points[idx % n]);
    let p2 = vec3_from(points[(idx + 1) % n]);
    if track_type == 2 && n >= 4 {
        let p0 = vec3_from(points[(idx + n - 1) % n]);
        let p3 = vec3_from(points[(idx + 2) % n]);
        let t = local_t;
        let t2 = t * t;
        let t3 = t2 * t;
        let cr = |a: f32, b: f32, c: f32, d: f32| {
            0.5 * ((2.0 * b)
                + (-a + c) * t
                + (2.0 * a - 5.0 * b + 4.0 * c - d) * t2
                + (-a + 3.0 * b - 3.0 * c + d) * t3)
        };
        Some(Vec3::new(
            cr(p0.x, p1.x, p2.x, p3.x),
            cr(p0.y, p1.y, p2.y, p3.y),
            cr(p0.z, p1.z, p2.z, p3.z),
        ))
    } else {
        Some(lerp_vec3(p1, p2, local_t))
    }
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
                EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 0.2,
                    expect_time: 0.6,
                    kind: EftTaskKind::Wobble {
                        fps: 25.0,
                        range: 8.5,
                    },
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
                quad_entity: None,
                quad_capacity: 0,
                base_pos: Vec3::new(0.0, 30.0, 80.0),
                base_rot: Vec3::new(0.0, 0.0, 0.0),
                base_scale: Vec3::new(1.0, 1.0, 1.0),
                cur_pos: Vec3::new(0.0, 30.0, 80.0),
                cur_rot: Vec3::new(0.0, 0.0, 0.0),
                cur_scale: Vec3::new(1.0, 1.0, 1.0),
                base_color: [1.0, 1.0, 1.0, 1.0],
                cur_color: [1.0, 1.0, 1.0, 1.0],
                emit_accum: 0.0,
                emit_seed: 1,
                rump_accum: 0.0,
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
                quad_entity: None,
                quad_capacity: 0,
                base_pos: Vec3::new(0.0, 10.0, 0.0),
                base_rot: Vec3::new(0.0, 0.0, 0.0),
                base_scale: Vec3::new(1.0, 1.0, 1.0),
                cur_pos: Vec3::new(0.0, 10.0, 0.0),
                cur_rot: Vec3::new(0.0, 0.0, 0.0),
                cur_scale: Vec3::new(1.0, 1.0, 1.0),
                base_color: [1.0, 1.0, 1.0, 1.0],
                cur_color: [1.0, 1.0, 1.0, 1.0],
                emit_accum: 0.0,
                emit_seed: 2,
                rump_accum: 0.0,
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
                quad_entity: None,
                quad_capacity: 0,
                base_pos: Vec3::new(0.0, 0.0, 0.0),
                base_rot: Vec3::new(0.0, 0.0, 0.0),
                base_scale: Vec3::new(1.0, 1.0, 1.0),
                cur_pos: Vec3::new(0.0, 0.0, 0.0),
                cur_rot: Vec3::new(0.0, 0.0, 0.0),
                cur_scale: Vec3::new(1.0, 1.0, 1.0),
                base_color: [1.0, 1.0, 1.0, 1.0],
                cur_color: [1.0, 1.0, 1.0, 1.0],
                emit_accum: 0.0,
                emit_seed: 3,
                rump_accum: 0.0,
                particles: vec![],
                camera_active: false,
                cam_base_pos: Vec3::new(0.0, 0.0, 0.0),
                cam_base_look_at: Vec3::new(0.0, 0.0, 0.0),
                cam_cur_pos: Vec3::new(0.0, 0.0, 0.0),
                cam_cur_look_at: Vec3::new(0.0, 0.0, 0.0),
            },
        ];

        player.active.push(ActiveEftInstance {
            tag: None,
            non_blocking: false,
            duration: effect.total_duration(),
            fired_tasks: vec![false; effect.tasks.len()],
            effect,
            anchor_pos: Vec3::new(0.0, 0.0, 0.0),
            target_pos: Vec3::new(0.0, 0.0, 0.0),
            yaw_rad: 0.0,
            age: 0.0,
            objects: runtimes,
            end_act_fired: false,
        });

        // Halfway through: camera interpolated to (0, 40, 100), WobbleTask active, particles spawned, sound queued.
        player.update(0.5);
        let cam = player.active_camera.expect("camera track should be active");
        assert!((cam.eye.y - 40.0).abs() < 1e-3);
        assert!((cam.eye.z - 100.0).abs() < 1e-3);
        assert_eq!(player.active_wobble, Some((8.5, 25.0)));
        assert!(!player.collect_sprites().is_empty());
        assert_eq!(player.pending_sounds, vec!["WE221.wav".to_string()]);

        // Past StopCameraTask and WobbleTask (t = 1.05): camera and wobble released.
        player.update(0.55);
        assert!(player.active_camera.is_none());
        assert!(player.active_wobble.is_none());
    }

    #[test]
    fn eft_player_evaluates_change_color_and_decress_tasks() {
        use fileformats::pal4::eft::EftBillboard;
        let effect = Rc::new(EftEffect {
            camera_start: 0.0,
            distance_clip: 0.0,
            objects: vec![EftObject {
                label: "bb".into(),
                kind: EftObjectKind::Billboard(EftBillboard {
                    width: 20.0,
                    height: 20.0,
                    color_rgba: [255, 255, 255, 255],
                    ..Default::default()
                }),
            }],
            tasks: vec![
                EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 0.0,
                    expect_time: 0.0,
                    kind: EftTaskKind::ShowObj,
                },
                EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 0.0,
                    expect_time: 1.0,
                    kind: EftTaskKind::ChangeColor {
                        end_rgba: [0, 0, 255, 255],
                        rollback: false,
                    },
                },
                EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 0.0,
                    expect_time: 1.0,
                    kind: EftTaskKind::Decress {
                        decress: true,
                        incress: false,
                        time: 1.0,
                    },
                },
            ],
            targets: vec![],
        });

        let mut player = EftCombatPlayer::new();
        player.active.push(ActiveEftInstance {
            tag: None,
            non_blocking: false,
            duration: 1.5,
            fired_tasks: vec![false; effect.tasks.len()],
            effect,
            anchor_pos: Vec3::new(0.0, 0.0, 0.0),
            target_pos: Vec3::new(0.0, 0.0, 0.0),
            yaw_rad: 0.0,
            age: 0.0,
            end_act_fired: false,
            objects: vec![EftObjectRuntime {
                visible: false,
                entity: None,
                clump_slot: None,
                quad_entity: None,
                quad_capacity: 0,
                base_pos: Vec3::new(0.0, 0.0, 0.0),
                base_rot: Vec3::new(0.0, 0.0, 0.0),
                base_scale: Vec3::new(1.0, 1.0, 1.0),
                cur_pos: Vec3::new(0.0, 0.0, 0.0),
                cur_rot: Vec3::new(0.0, 0.0, 0.0),
                cur_scale: Vec3::new(1.0, 1.0, 1.0),
                base_color: [1.0, 1.0, 1.0, 1.0],
                cur_color: [1.0, 1.0, 1.0, 1.0],
                emit_accum: 0.0,
                emit_seed: 1,
                rump_accum: 0.0,
                particles: vec![],
                camera_active: false,
                cam_base_pos: Vec3::new(0.0, 0.0, 0.0),
                cam_base_look_at: Vec3::new(0.0, 0.0, 0.0),
                cam_cur_pos: Vec3::new(0.0, 0.0, 0.0),
                cam_cur_look_at: Vec3::new(0.0, 0.0, 0.0),
            }],
        });

        player.update(0.5);
        let sprites = player.collect_sprites();
        assert_eq!(sprites.len(), 1);
        assert!((sprites[0].rgba[0] - 0.5).abs() < 1e-3);
        assert!((sprites[0].rgba[2] - 1.0).abs() < 1e-3);
        assert!((sprites[0].rgba[3] - 0.5).abs() < 1e-3);
    }

    #[test]
    fn eft_player_emits_atk_and_endact_message_tasks() {
        use fileformats::pal4::eft::EftBillboard;
        let effect = Rc::new(EftEffect {
            camera_start: 0.0,
            distance_clip: 0.0,
            objects: vec![EftObject {
                label: "bb".into(),
                kind: EftObjectKind::Billboard(EftBillboard::default()),
            }],
            tasks: vec![
                EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 0.3,
                    expect_time: 0.0,
                    kind: EftTaskKind::Message { what: "ATK".into() },
                },
                EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 0.8,
                    expect_time: 0.0,
                    kind: EftTaskKind::Message {
                        what: "ENDACT".into(),
                    },
                },
            ],
            targets: vec![],
        });

        let mut player = EftCombatPlayer::new();
        player.active.push(ActiveEftInstance {
            tag: None,
            non_blocking: false,
            duration: 2.0,
            fired_tasks: vec![false; effect.tasks.len()],
            effect,
            anchor_pos: Vec3::new(0.0, 0.0, 0.0),
            target_pos: Vec3::new(10.0, 0.0, 20.0),
            yaw_rad: 0.0,
            age: 0.0,
            end_act_fired: false,
            objects: vec![EftObjectRuntime {
                visible: false,
                entity: None,
                clump_slot: None,
                quad_entity: None,
                quad_capacity: 0,
                base_pos: Vec3::new(0.0, 0.0, 0.0),
                base_rot: Vec3::new(0.0, 0.0, 0.0),
                base_scale: Vec3::new(1.0, 1.0, 1.0),
                cur_pos: Vec3::new(0.0, 0.0, 0.0),
                cur_rot: Vec3::new(0.0, 0.0, 0.0),
                cur_scale: Vec3::new(1.0, 1.0, 1.0),
                base_color: [1.0, 1.0, 1.0, 1.0],
                cur_color: [1.0, 1.0, 1.0, 1.0],
                emit_accum: 0.0,
                emit_seed: 1,
                rump_accum: 0.0,
                particles: vec![],
                camera_active: false,
                cam_base_pos: Vec3::new(0.0, 0.0, 0.0),
                cam_base_look_at: Vec3::new(0.0, 0.0, 0.0),
                cam_cur_pos: Vec3::new(0.0, 0.0, 0.0),
                cam_cur_look_at: Vec3::new(0.0, 0.0, 0.0),
            }],
        });

        player.update(0.2);
        assert!(player.pending_messages.is_empty());
        assert!(player.has_blocking_effect());

        player.update(0.2);
        assert_eq!(player.pending_messages.len(), 1);
        assert_eq!(player.pending_messages[0].0, "ATK");
        assert!(player.has_blocking_effect());

        player.pending_messages.clear();
        player.update(0.5);
        assert_eq!(player.pending_messages.len(), 1);
        assert_eq!(player.pending_messages[0].0, "ENDACT");
        assert!(!player.has_blocking_effect());
        assert_eq!(player.active_count(), 1);
    }

    #[test]
    fn eft_player_evaluates_track_and_rump_shadow_tasks() {
        use fileformats::pal4::eft::EftBillboard;
        let effect = Rc::new(EftEffect {
            camera_start: 0.0,
            distance_clip: 0.0,
            objects: vec![EftObject {
                label: "bb".into(),
                kind: EftObjectKind::Billboard(EftBillboard::default()),
            }],
            tasks: vec![
                EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 0.0,
                    expect_time: 0.0,
                    kind: EftTaskKind::ShowObj,
                },
                EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 0.0,
                    expect_time: 1.0,
                    kind: EftTaskKind::Track {
                        points: vec![[0.0, 0.0, 0.0], [100.0, 20.0, 0.0]],
                        track_time: 1.0,
                        looping: false,
                        result_relative: false,
                        track_type: 1,
                        autoface: false,
                    },
                },
                EftTask {
                    object_index: 0,
                    wait_mode: 2,
                    wait_time: 0.0,
                    expect_time: 1.0,
                    kind: EftTaskKind::RumpShadow {
                        fps: 10.0,
                        life: 0.5,
                        max_count: 6,
                        check_change: false,
                    },
                },
            ],
            targets: vec![],
        });

        let mut player = EftCombatPlayer::new();
        player.active.push(ActiveEftInstance {
            tag: None,
            non_blocking: false,
            duration: 1.5,
            fired_tasks: vec![false; effect.tasks.len()],
            effect,
            anchor_pos: Vec3::new(0.0, 0.0, 0.0),
            target_pos: Vec3::new(0.0, 0.0, 0.0),
            yaw_rad: 0.0,
            age: 0.0,
            end_act_fired: false,
            objects: vec![EftObjectRuntime {
                visible: false,
                entity: None,
                clump_slot: None,
                quad_entity: None,
                quad_capacity: 0,
                base_pos: Vec3::new(0.0, 0.0, 0.0),
                base_rot: Vec3::new(0.0, 0.0, 0.0),
                base_scale: Vec3::new(1.0, 1.0, 1.0),
                cur_pos: Vec3::new(0.0, 0.0, 0.0),
                cur_rot: Vec3::new(0.0, 0.0, 0.0),
                cur_scale: Vec3::new(1.0, 1.0, 1.0),
                base_color: [1.0, 1.0, 1.0, 1.0],
                cur_color: [1.0, 1.0, 1.0, 1.0],
                emit_accum: 0.0,
                emit_seed: 1,
                rump_accum: 0.0,
                particles: vec![],
                camera_active: false,
                cam_base_pos: Vec3::new(0.0, 0.0, 0.0),
                cam_base_look_at: Vec3::new(0.0, 0.0, 0.0),
                cam_cur_pos: Vec3::new(0.0, 0.0, 0.0),
                cam_cur_look_at: Vec3::new(0.0, 0.0, 0.0),
            }],
        });

        player.update(0.5);
        // Track halfway between (0,0,0) and (100,20,0) -> (50,10,0), plus RumpShadow ghosts spawned.
        let pos = player.active[0].objects[0].cur_pos;
        assert!((pos.x - 50.0).abs() < 1e-3);
        assert!((pos.y - 10.0).abs() < 1e-3);
        assert!(!player.active[0].objects[0].particles.is_empty());
    }
}
