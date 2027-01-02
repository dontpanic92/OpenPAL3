use std::{
    collections::{HashMap, VecDeque},
    rc::Rc,
};

use crosscom::ComRc;
use fileformats::swd5::{
    fld::{FldTrap, FldTrigger},
    msk::MskFile,
    nav::NavGraph,
};
use radiance::{
    comdef::{
        IArmatureComponent, IArmatureComponentExt, IEntity, IEntityExt, IHAnimBoneComponent,
        IHAnimBoneComponentExt, IScene, ISceneExt,
    },
    components::mesh::{
        armature::ArmatureComponent, hanim_bone::HAnimBoneComponent, skinned_mesh::AnimationState,
    },
    math::{Transform, Vec3},
    scene::CoreEntity,
};

use super::{
    asset_loader::{AssetLoader, FieldCollision, Swd5BodySphere},
    head_watch::{HeadWatch, watch_move_point},
    navigation::{advance_recovery, recovery_waypoints},
};
use crate::{GameType, loaders::dff::DffMaterialDraw};

const SWDHC_HEAD_BONE_ID: u32 = 5400;
pub const SWDHC_MOTION_IDLE: i32 = 100;
pub const SWDHC_MOTION_WALK: i32 = 103;
pub const SWDHC_MOTION_RUN: i32 = 104;
pub const SWDHC_FACE_MOTION_NORMAL: i32 = 300;
pub const SWDHC_FACE_MOTION_BLINK: i32 = 302;
const DEFAULT_MOVE_RATE: f32 = 30.0;
pub(super) const WAYPOINT_ARRIVAL_DISTANCE: f32 = 0.1;
const ROLE_ROTATE_DEG_PER_SEC: f32 = 240.0;
const EXPANSION_RUN_MAX_STEP: f32 = 0.5;
pub(super) const RUN_GROUND_PROBE: f32 = 3.5;
const EXPANSION_RUN_SPHERE_HEIGHT: f32 = 7.0;
const EXPANSION_RUN_SPHERE_RADIUS: f32 = 3.5;
const EXPANSION_RUN_FALLBACK_DEPTH: f32 = 10.0;

fn probe_ground(collision: &FieldCollision, x: f32, z: f32, top: f32, depth: f32) -> Option<f32> {
    collision
        .meshes()
        .filter_map(|mesh| mesh.sample_ground_y(x, z, Some(top), 0.0, depth))
        .reduce(f32::max)
}

fn resolve_expansion_run_step(
    collision: &FieldCollision,
    [x, y, z]: [f32; 3],
    [dx, dz]: [f32; 2],
) -> Option<[f32; 3]> {
    let try_step = |dx, dz| {
        let (x, z) = (x + dx, z + dz);
        let top = y + RUN_GROUND_PROBE;
        let ground = probe_ground(collision, x, z, top, top - y)
            // The native miss path builds waypoints; retain a bounded descent until it is modeled.
            .or_else(|| probe_ground(collision, x, z, y, EXPANSION_RUN_FALLBACK_DEPTH))?;
        let center = [x, ground + EXPANSION_RUN_SPHERE_HEIGHT, z];
        (!collision
            .meshes()
            .any(|mesh| mesh.overlaps_sphere(center, EXPANSION_RUN_SPHERE_RADIUS)))
        .then_some([x, ground, z])
    };
    try_step(dx, dz).or_else(|| MskFile::try_projected_slide([dx, dz], try_step))
}

#[derive(Debug, PartialEq)]
enum Swd5RunStep {
    Move([f32; 3]),
    Recover([f32; 3]),
    Blocked,
}

fn resolve_swd5_run_step(
    walkmesh: &MskFile,
    [x, y, z]: [f32; 3],
    [dx, dy, dz]: [f32; 3],
    sphere: Swd5BodySphere,
) -> Swd5RunStep {
    let (next_x, candidate_y, next_z) = (x + dx, y + dy, z + dz);
    let top = candidate_y + RUN_GROUND_PROBE;
    let target = [next_x, candidate_y, next_z];
    let Some(ground) = walkmesh.sample_ground_y(next_x, next_z, Some(top), 0.0, top - candidate_y)
    else {
        return Swd5RunStep::Recover(target);
    };
    if (ground - y).abs() > RUN_GROUND_PROBE {
        return Swd5RunStep::Recover(target);
    }
    let center = [next_x, candidate_y + sphere.center_height, next_z];
    if walkmesh.overlaps_sphere(center, sphere.radius) {
        Swd5RunStep::Blocked
    } else {
        Swd5RunStep::Move([next_x, ground, next_z])
    }
}

fn resolve_player_move(
    collision: &FieldCollision,
    game: GameType,
    mut pos: [f32; 3],
    [dx, dy, dz]: [f32; 3],
) -> [f32; 3] {
    let Some(walkmesh) = collision.primary() else {
        return [pos[0] + dx, pos[1] + dy, pos[2] + dz];
    };
    let mut remaining = dx.hypot(dz);
    if !matches!(game, GameType::SWDHC | GameType::SWDCF) {
        return walkmesh.resolve_move(pos, [dx, dz]).unwrap_or(pos);
    }
    if remaining == 0.0 {
        return pos;
    }

    let (ux, uz) = (dx / remaining, dz / remaining);
    while remaining > 0.0 {
        let step = remaining.min(EXPANSION_RUN_MAX_STEP);
        let Some(next) = resolve_expansion_run_step(collision, pos, [ux * step, uz * step]) else {
            break;
        };
        pos = next;
        remaining -= step;
    }
    pos
}

pub struct Swd5Role {
    pub entity: ComRc<IEntity>,
    pub armature: Option<ComRc<IArmatureComponent>>,
    pub hair_armature: Option<ComRc<IArmatureComponent>>,
    pub face_entity: Option<ComRc<IEntity>>,
    pub face_armature: Option<ComRc<IArmatureComponent>>,
    pub head_bone: Option<ComRc<IEntity>>,
    pub position: Vec3,
    pub direction_deg: f32,
    move_rate: f32,
    movement: Option<ScriptMovement>,
    body_sphere: Option<Swd5BodySphere>,
    pub rot_target: Option<f32>,
    pub visible: bool,
    pub motion_looping: bool,
    pub current_motion_id: Option<i32>,
    pub current_face_motion_id: Option<i32>,
    face_material: Option<DffMaterialDraw>,
    weapons: [RoleWeapon; 2],
    head_watch: HeadWatch,
    face_pose_observer: Option<Rc<dyn Fn()>>,
}

enum ScriptMovement {
    Direct(Vec3),
    Waypoints(VecDeque<Vec3>),
    Recovery(VecDeque<Vec3>),
}

#[derive(Default)]
struct RoleWeapon {
    visible: bool,
    entity: Option<ComRc<IEntity>>,
}

struct Swd5Trap {
    entity: Option<ComRc<IEntity>>,
    armature: Option<ComRc<IArmatureComponent>>,
    resource_id: i32,
    position: Vec3,
    direction_deg: f32,
    scale: Vec3,
    visible: bool,
}

impl Swd5Trap {
    fn from_field(record: FldTrap, asset_loader: &AssetLoader) -> Self {
        let [x, y, z] = record.position;
        let [sx, sy, sz] = record.scale_percent.map(|percent| percent * 0.01);
        let entity = asset_loader.load_trap_dff(record.instance_id, record.resource_id);
        let trap = Self {
            armature: entity.as_ref().and_then(find_armature),
            entity,
            resource_id: record.resource_id,
            position: Vec3::new(x, y, z),
            direction_deg: record.yaw_deg,
            scale: Vec3::new(sx, sy, sz),
            visible: !record.hidden,
        };
        trap.apply_transform();
        if let Some(entity) = &trap.entity {
            entity.set_visible(trap.visible);
        }
        trap
    }

    fn apply_transform(&self) {
        if let Some(entity) = &self.entity {
            let mut transform = Transform::new();
            transform
                .rotate_axis_angle(&Vec3::UP, self.direction_deg.to_radians())
                .scale_local(&self.scale)
                .set_position(&self.position);
            entity
                .transform()
                .borrow_mut()
                .set_matrix(*transform.matrix());
        }
    }
}

impl Swd5Role {
    fn apply_transform(&self) {
        self.entity
            .transform()
            .borrow_mut()
            .set_matrix(radiance::math::Mat44::new_identity())
            .set_position(&self.position)
            .rotate_axis_angle_local(&Vec3::UP, self.direction_deg.to_radians());
    }

    fn sync_face_to_head_bone(&self) {
        if let (Some(face), Some(head_bone)) = (self.face_entity.as_ref(), self.head_bone.as_ref())
        {
            let m = *head_bone.world_transform().matrix();
            face.transform().borrow_mut().set_matrix(m);
        }
    }

    fn head_position(&self) -> Option<Vec3> {
        let head = self.head_bone.as_ref()?.world_transform().position();
        Some(Vec3::crossed_mat(
            &head,
            self.entity.transform().borrow().matrix(),
        ))
    }

    fn update_head_watch(&mut self, game: GameType) {
        if !self.head_watch.is_active() {
            return;
        }
        let (Some(armature), Some(head), Some(position)) =
            (&self.armature, &self.head_bone, self.head_position())
        else {
            return;
        };
        let Some(rotation) = self.head_watch.tick(game, position, self.direction_deg) else {
            return;
        };
        if let Some(bone) = head
            .get_component(IHAnimBoneComponent::uuid())
            .and_then(|component| component.query_interface::<IHAnimBoneComponent>())
        {
            bone.inner::<HAnimBoneComponent>()
                .set_local_rotation_offset(rotation);
            let armature = armature.inner::<ArmatureComponent>();
            if armature.animation_state() != AnimationState::Playing {
                armature.refresh_detached_pose();
            }
        }
    }

    /// Returns `true` when the current movement request finishes.
    fn update(
        &mut self,
        delta_sec: f32,
        waypoint_collision: Option<&FieldCollision>,
        recovery_mesh: Option<&MskFile>,
    ) -> bool {
        let mut dirty = false;
        let mut arrived = false;

        if let Some(ScriptMovement::Recovery(route)) = &mut self.movement {
            arrived = recovery_mesh.is_none_or(|mesh| {
                advance_recovery(
                    mesh,
                    route,
                    &mut self.position,
                    &mut self.direction_deg,
                    self.move_rate * delta_sec.max(0.),
                )
            });
            if arrived {
                self.movement = None;
            }
            dirty = true;
        } else if let Some(movement) = &mut self.movement {
            let (target, waypoint) = match movement {
                ScriptMovement::Direct(target) => (*target, false),
                ScriptMovement::Waypoints(queue) => (queue[0], true),
                ScriptMovement::Recovery(_) => unreachable!(),
            };
            let dx = target.x - self.position.x;
            let dy = target.y - self.position.y;
            let dz = target.z - self.position.z;
            let dist = (dx * dx + dy * dy + dz * dz).sqrt();
            let step = self.move_rate * delta_sec.max(0.0);
            if let ScriptMovement::Waypoints(queue) = movement
                && dist <= WAYPOINT_ARRIVAL_DISTANCE
            {
                queue.pop_front();
                arrived = queue.is_empty();
            } else if !waypoint && dist == 0.0 {
                arrived = true;
            } else if step != 0.0 {
                if dx.abs() > 1e-4 || dz.abs() > 1e-4 {
                    self.direction_deg = yaw_deg_to(self.position, target);
                }
                let next = if dist <= step {
                    target
                } else {
                    let inv = step / dist;
                    Vec3::new(
                        self.position.x + dx * inv,
                        self.position.y + dy * inv,
                        self.position.z + dz * inv,
                    )
                };
                // The waypoint segment admits the step; it does not replace the authored Y.
                if !waypoint
                    || waypoint_collision.is_none_or(|collision| {
                        let top = next.y + RUN_GROUND_PROBE;
                        probe_ground(collision, next.x, next.z, top, top - next.y).is_some()
                    })
                {
                    self.position = next;
                    arrived = !waypoint && dist <= step;
                }
                dirty = true;
            }
            if arrived {
                self.movement = None;
            }
        }

        if let Some(target_deg) = self.rot_target {
            let step = ROLE_ROTATE_DEG_PER_SEC * delta_sec;
            let next = move_angle_toward(self.direction_deg, target_deg, step);
            self.direction_deg = next;
            if shortest_angle_diff(next, target_deg).abs() < 1e-2 {
                self.direction_deg = target_deg;
                self.rot_target = None;
            }
            dirty = true;
        }

        if dirty {
            self.apply_transform();
        }
        if self.face_pose_observer.is_none() {
            self.sync_face_to_head_bone();
        }
        arrived
    }

    /// Returns `true` if movement was snapped to completion.
    fn finish_anims(&mut self) -> bool {
        let mut dirty = false;
        let mut finished_move = false;
        if let Some(movement) = self.movement.take() {
            let target = match movement {
                ScriptMovement::Direct(target) => Some(target),
                ScriptMovement::Waypoints(mut queue) => queue.pop_back(),
                recovery @ ScriptMovement::Recovery(_) => {
                    self.movement = Some(recovery);
                    None
                }
            };
            if let Some(target) = target {
                if (target.x - self.position.x).abs() > 1e-4
                    || (target.z - self.position.z).abs() > 1e-4
                {
                    self.direction_deg = yaw_deg_to(self.position, target);
                }
                self.position = target;
                dirty = true;
                finished_move = true;
            }
        }
        if let Some(target_deg) = self.rot_target.take() {
            self.direction_deg = target_deg;
            dirty = true;
        }
        if dirty {
            self.apply_transform();
        }
        finished_move
    }
}

enum CameraAnim {
    ViewLerp {
        start: [f32; 3],
        target: [f32; 3],
        elapsed: f32,
        duration: f32,
    },
    PositionLerp {
        start: Vec3,
        target: Vec3,
        elapsed: f32,
        duration: f32,
    },
    Rotate {
        target_dx: f32,
        target_dy: f32,
        deg_per_sec: f32,
    },
}

pub struct Swd5Scene {
    pub scene: ComRc<IScene>,
    pub camera_look_at: Vec3,
    pub camera_position: Vec3,
    camera_dx: f32,
    camera_dy: f32,
    camera_dis: f32,
    camera_anim: Option<CameraAnim>,
    roles: HashMap<i32, Swd5Role>,
    traps: HashMap<i32, Swd5Trap>,
    triggers: Vec<FldTrigger>,
    collision: FieldCollision,
    nav: Option<NavGraph>,
}

impl Swd5Scene {
    pub fn load(asset_loader: &AssetLoader, map_id: i32) -> anyhow::Result<Self> {
        let fld = asset_loader.load_fld(map_id)?;
        let map = asset_loader.load_map(fld.map_file.to_string())?;
        let swdcf = asset_loader.game() == GameType::SWDCF;
        let (scene, collision) = asset_loader.load_map_scene(&map, asset_loader.load_msk(map_id));
        {
            let mut camera = scene.camera_mut();
            if swdcf {
                // Retail's 4:3 RenderWare view window and world-space clip planes.
                camera.set_perspective_longest_axis_half_tan(0.5);
                camera.set_clip_planes(1., 5000.);
            } else {
                camera.set_fov43(60_f32.to_radians());
            }
        }
        if let Some(fog) = asset_loader.load_field_fog(map_id, scene.camera().far_clip()) {
            let mut lighting = scene.lighting().clone();
            lighting.fog = Some(fog);
            scene.set_lighting(lighting);
        }

        let mut field = Self::new(scene, fld.contents.triggers, collision);
        field.nav = asset_loader.load_swd5_nav(map_id);
        for record in fld.contents.traps {
            field.add_field_trap(record, asset_loader);
        }
        asset_loader.add_static_field_models(&field.scene, &fld.contents.static_models);
        Ok(field)
    }

    fn new(scene: ComRc<IScene>, triggers: Vec<FldTrigger>, collision: FieldCollision) -> Self {
        Self {
            scene,
            camera_look_at: Vec3::new(0., 0., 0.),
            camera_position: Vec3::new(0., 0., 0.),
            camera_dx: 0.,
            camera_dy: 0.,
            camera_dis: 15.,
            camera_anim: None,
            roles: HashMap::new(),
            traps: HashMap::new(),
            triggers,
            collision,
            nav: None,
        }
    }

    pub fn ground_y(&self, x: f32, z: f32, ref_y: Option<f32>) -> Option<f32> {
        self.collision
            .primary()?
            .sample_ground_y(x, z, ref_y, 6.0, 10.0)
    }

    pub fn triggers(&self) -> &[FldTrigger] {
        &self.triggers
    }

    pub fn find_trigger_at(&self, pos: Vec3) -> Option<&FldTrigger> {
        let p = [pos.x, pos.y, pos.z];
        self.triggers
            .iter()
            .find(|t| !t.script_name.is_empty() && t.contains_point(p))
    }

    pub fn roles_snapshot(&self) -> Vec<(i32, Vec3, bool)> {
        let mut out: Vec<(i32, Vec3, bool)> = self
            .roles
            .iter()
            .map(|(&id, r)| (id, r.position, r.visible))
            .collect();
        out.sort_by_key(|(id, _, _)| *id);
        out
    }

    pub fn find_nearest_role_matching<F>(
        &self,
        exclude_role_id: i32,
        origin: Vec3,
        max_dist: f32,
        mut predicate: F,
    ) -> Option<(i32, f32)>
    where
        F: FnMut(i32) -> bool,
    {
        let mut best: Option<(i32, f32)> = None;
        for (&id, role) in &self.roles {
            if id == exclude_role_id || !role.visible || !predicate(id) {
                continue;
            }
            let dx = role.position.x - origin.x;
            let dz = role.position.z - origin.z;
            let dist = (dx * dx + dz * dz).sqrt();
            if dist <= max_dist && best.map_or(true, |(_, d)| dist < d) {
                best = Some((id, dist));
            }
        }
        best
    }

    /// Player-driven movement in free-roam mode. Resolves input against the
    /// scene's walkmesh, faces `yaw_deg`, and plays the direct-run motion.
    pub fn move_role_player(
        &mut self,
        asset_loader: &AssetLoader,
        role_id: i32,
        direction: Vec3,
        yaw_deg: f32,
        delta_sec: f32,
    ) -> Option<Vec3> {
        let role = self.roles.get_mut(&role_id)?;
        if role.movement.is_some() {
            return None;
        }
        let step = role.move_rate * delta_sec.max(0.0);
        if step == 0.0 {
            return None;
        }
        role.rot_target = None;
        role.direction_deg = yaw_deg;

        let from = [role.position.x, role.position.y, role.position.z];
        let delta = [direction.x * step, direction.y * step, direction.z * step];
        let mut motion = SWDHC_MOTION_RUN;
        let [nx, ny, nz] =
            if let (Some(sphere), Some(mesh)) = (role.body_sphere, self.collision.primary()) {
                match resolve_swd5_run_step(mesh, from, delta, sphere) {
                    Swd5RunStep::Move(position) => position,
                    Swd5RunStep::Recover(target) => {
                        if let Some(route) = self
                            .nav
                            .as_ref()
                            .and_then(|nav| recovery_waypoints(nav, mesh, from, target))
                        {
                            role.movement = Some(ScriptMovement::Recovery(route));
                            motion = SWDHC_MOTION_WALK;
                        }
                        from
                    }
                    Swd5RunStep::Blocked => from,
                }
            } else {
                resolve_player_move(&self.collision, asset_loader.game(), from, delta)
            };
        role.position = Vec3::new(nx, ny, nz);

        role.apply_transform();
        let position = role.position;
        self.set_role_locomotion_motion(asset_loader, role_id, motion);
        Some(position)
    }

    /// Position the third-person follow camera around `target_pos` (at chest
    /// height) using the same orbit convention as `set_camera_delta`.
    pub fn set_follow_camera(
        &mut self,
        target_pos: Vec3,
        yaw_deg: f32,
        pitch_deg: f32,
        distance: f32,
    ) {
        self.camera_anim = None;
        self.camera_look_at = Vec3::new(target_pos.x, target_pos.y + 12.0, target_pos.z);
        self.set_camera_delta(yaw_deg, pitch_deg, distance);
    }

    pub fn update(&mut self, asset_loader: &AssetLoader, delta_sec: f32, waypoint_bypass: bool) {
        let game = asset_loader.game();
        let waypoint_collision = (!waypoint_bypass
            && matches!(game, GameType::SWDHC | GameType::SWDCF)
            && self.collision.primary().is_some())
        .then_some(&self.collision);
        let mut motion_transitions: Vec<(i32, i32)> = Vec::new();
        for (&role_id, role) in &mut self.roles {
            let was_waypoint = matches!(
                role.movement,
                Some(ScriptMovement::Waypoints(_) | ScriptMovement::Recovery(_))
            );
            let arrived = role.update(delta_sec, waypoint_collision, self.collision.primary());
            role.update_head_watch(game);
            let walking_or_running = matches!(
                role.current_motion_id,
                Some(SWDHC_MOTION_WALK | SWDHC_MOTION_RUN)
            );
            if arrived && (!was_waypoint || walking_or_running) {
                motion_transitions.push((role_id, SWDHC_MOTION_IDLE));
            } else if role.movement.is_some()
                && if was_waypoint {
                    if game == GameType::SWDCF {
                        role.current_motion_id == Some(SWDHC_MOTION_IDLE)
                    } else {
                        role.current_motion_id != Some(SWDHC_MOTION_WALK)
                    }
                } else {
                    !walking_or_running
                }
            {
                motion_transitions.push((role_id, SWDHC_MOTION_WALK));
            }
        }
        for (role_id, motion_id) in motion_transitions {
            self.set_role_locomotion_motion(asset_loader, role_id, motion_id);
        }
        self.update_camera(delta_sec);
    }

    fn update_camera(&mut self, delta_sec: f32) {
        let anim = match self.camera_anim.take() {
            Some(a) => a,
            None => return,
        };

        match anim {
            CameraAnim::ViewLerp {
                start,
                target,
                mut elapsed,
                duration,
            } => {
                elapsed += delta_sec;
                let t = if duration <= 0. {
                    1.
                } else {
                    (elapsed / duration).clamp(0., 1.)
                };
                let dx = start[0] + (target[0] - start[0]) * t;
                let dy = start[1] + (target[1] - start[1]) * t;
                let dis = start[2] + (target[2] - start[2]) * t;
                self.set_camera_delta(dx, dy, dis);
                if t < 1. {
                    self.camera_anim = Some(CameraAnim::ViewLerp {
                        start,
                        target,
                        elapsed,
                        duration,
                    });
                }
            }
            CameraAnim::PositionLerp {
                start,
                target,
                mut elapsed,
                duration,
            } => {
                elapsed += delta_sec;
                let t = (elapsed / duration).clamp(0., 1.);
                let eye = Vec3::lerp(&start, &target, t);
                self.set_camera_pos(eye.x, eye.y, eye.z);
                if t < 1. {
                    self.camera_anim = Some(CameraAnim::PositionLerp {
                        start,
                        target,
                        elapsed,
                        duration,
                    });
                }
            }
            CameraAnim::Rotate {
                target_dx,
                target_dy,
                deg_per_sec,
            } => {
                let step = deg_per_sec.abs() * delta_sec;
                let next_dx = move_toward(self.camera_dx, target_dx, step);
                let next_dy = move_toward(self.camera_dy, target_dy, step);
                let dis = self.camera_dis;
                self.set_camera_delta(next_dx, next_dy, dis);
                let done = (next_dx - target_dx).abs() < 1e-3 && (next_dy - target_dy).abs() < 1e-3;
                if !done {
                    self.camera_anim = Some(CameraAnim::Rotate {
                        target_dx,
                        target_dy,
                        deg_per_sec,
                    });
                }
            }
        }
    }

    pub fn is_camera_running(&self) -> bool {
        // Lua polls the timed camera mode, not the controller's orbit rotation flags.
        matches!(
            self.camera_anim,
            Some(CameraAnim::ViewLerp { .. } | CameraAnim::PositionLerp { .. })
        )
    }

    pub fn finish_camera_anim(&mut self) {
        if let Some(anim) = self.camera_anim.take() {
            match anim {
                CameraAnim::ViewLerp { target, .. } => {
                    self.set_camera_delta(target[0], target[1], target[2]);
                }
                CameraAnim::PositionLerp { target, .. } => {
                    self.set_camera_pos(target.x, target.y, target.z);
                }
                CameraAnim::Rotate {
                    target_dx,
                    target_dy,
                    ..
                } => {
                    let dis = self.camera_dis;
                    self.set_camera_delta(target_dx, target_dy, dis);
                }
            }
        }
    }

    pub fn start_camera_view(&mut self, dx: f32, dy: f32, dis: f32, milliseconds: f32) {
        if milliseconds <= 0. {
            self.camera_anim = None;
            self.set_camera_delta(dx, dy, dis);
        } else {
            self.camera_anim = Some(CameraAnim::ViewLerp {
                start: [self.camera_dx, self.camera_dy, self.camera_dis],
                target: [dx, dy, dis],
                elapsed: 0.,
                duration: milliseconds / 1000.,
            });
        }
    }

    pub fn start_camera_position(&mut self, target: Vec3, duration: f32) {
        if duration <= 0. {
            self.camera_anim = None;
            self.set_camera_pos(target.x, target.y, target.z);
        } else {
            self.camera_anim = Some(CameraAnim::PositionLerp {
                start: self.camera_position,
                target,
                elapsed: 0.,
                duration,
            });
        }
    }

    pub fn camera_orbit(&self) -> (f32, f32, f32) {
        (self.camera_dx, self.camera_dy, self.camera_dis)
    }

    pub fn start_camera_rot(&mut self, target_dx: f32, target_dy: f32, speed: f32) {
        if speed == 0. {
            self.camera_anim = None;
            let dis = self.camera_dis;
            self.set_camera_delta(target_dx, target_dy, dis);
            return;
        }
        // SWD5/SWDHC passes small per-frame angular increments (e.g. -0.03 deg/tick at ~60fps).
        // Scale to degrees/sec with a sensible floor so slow cutscenes remain responsive.
        let deg_per_sec = (speed.abs() * 60.).max(1.5);
        self.camera_anim = Some(CameraAnim::Rotate {
            target_dx,
            target_dy,
            deg_per_sec,
        });
    }

    pub fn set_camera_delta(&mut self, dx: f32, dy: f32, dz: f32) {
        self.camera_dx = dx;
        self.camera_dy = dy;
        self.camera_dis = dz;
        {
            let mut c = self.scene.camera_mut();
            c.transform_mut()
                .set_position(&self.camera_look_at)
                .look_at(&Vec3::new(
                    self.camera_look_at.x,
                    self.camera_look_at.y,
                    self.camera_look_at.z + 1.,
                ))
                .rotate_axis_angle_local(&Vec3::UP, -dx.to_radians())
                .rotate_axis_angle_local(&Vec3::EAST, -dy.to_radians())
                .translate_local(&Vec3::new(0., 0., dz));
        };

        self.camera_position = self.scene.camera().transform().position();
    }

    pub fn set_camera_lookat(&mut self, x: f32, y: f32, z: f32) {
        self.camera_look_at = Vec3::new(x, y, z);
        {
            let mut c = self.scene.camera_mut();
            c.transform_mut().look_at(&self.camera_look_at);
        };
    }

    pub fn set_camera_pos(&mut self, x: f32, y: f32, z: f32) {
        self.camera_position = Vec3::new(x, y, z);
        {
            let mut c = self.scene.camera_mut();
            c.transform_mut()
                .set_position(&self.camera_position)
                .look_at(&self.camera_look_at);
        };
    }

    pub fn spawn_or_move_role(&mut self, asset_loader: &AssetLoader, role_id: i32, pos: Vec3) {
        if let Some(role) = self.roles.get_mut(&role_id) {
            role.position = pos;
            role.movement = None;
            role.apply_transform();
            return;
        }

        match asset_loader.load_role_dff(role_id) {
            Ok(model) => {
                let entity = model.entity;
                let armature = find_armature(&entity);
                let head_bone = armature
                    .as_ref()
                    .and_then(|a| find_bone_by_id(a, SWDHC_HEAD_BONE_ID));

                let hair_armature = asset_loader
                    .load_role_hair_dff(role_id, armature.as_ref())
                    .and_then(|hair| {
                        let hair_arm = find_armature(&hair);
                        entity.attach(hair);
                        hair_arm
                    });

                let (face_entity, face_armature) = match asset_loader.load_role_face_dff(role_id) {
                    Some(face) => {
                        let face_arm = find_armature(&face);
                        // SWDHC face DFFs bake the head bone's rest transform into
                        // `frame[0]` so the face renders at head height standalone.
                        // When driven by the body's animated head bone (`5400`),
                        // reset `frame[0]` to identity so the face inherits the
                        // head bone's animated pose directly (upright, facing +Z
                        // with the body and hair).
                        let identity = radiance::math::Mat44::new_identity();
                        for child in face.children() {
                            child.transform().borrow_mut().set_matrix(identity.clone());
                        }
                        entity.attach(face.clone());
                        (Some(face), face_arm)
                    }
                    None => (None, None),
                };

                let face_pose_observer = match (&armature, &head_bone, &face_entity) {
                    (Some(armature), Some(head), Some(face)) => {
                        let armature = armature.inner::<ArmatureComponent>();
                        if armature.is_frame_driven() {
                            None
                        } else {
                            let (head, face) = (head.clone(), face.clone());
                            let sync: Rc<dyn Fn()> = Rc::new(move || {
                                face.transform()
                                    .borrow_mut()
                                    .set_matrix(*head.world_transform().matrix());
                            });
                            armature.set_detached_pose_observer(Some(Rc::downgrade(&sync)));
                            Some(sync)
                        }
                    }
                    _ => None,
                };

                entity.set_visible(true);
                let role = Swd5Role {
                    entity: entity.clone(),
                    armature,
                    hair_armature,
                    face_entity,
                    face_armature,
                    head_bone,
                    position: pos,
                    direction_deg: 0.,
                    move_rate: DEFAULT_MOVE_RATE,
                    movement: None,
                    body_sphere: model.body_sphere,
                    rot_target: None,
                    visible: true,
                    motion_looping: true,
                    current_motion_id: None,
                    current_face_motion_id: None,
                    face_material: model.face_material,
                    weapons: Default::default(),
                    head_watch: HeadWatch::default(),
                    face_pose_observer,
                };
                role.apply_transform();
                role.sync_face_to_head_bone();
                self.scene.add_entity(entity);
                self.roles.insert(role_id, role);
                self.apply_default_role_motions(asset_loader, role_id);
            }
            Err(e) => {
                log::warn!("Failed to load role {} model: {}", role_id, e);
            }
        }
    }

    fn apply_default_role_motions(&mut self, asset_loader: &AssetLoader, role_id: i32) {
        self.try_set_role_motion(asset_loader, role_id, SWDHC_MOTION_IDLE, false);
        if !self.try_set_role_face_motion(asset_loader, role_id, SWDHC_FACE_MOTION_BLINK, false) {
            self.try_set_role_face_motion(asset_loader, role_id, SWDHC_FACE_MOTION_NORMAL, false);
        }
    }

    fn try_set_role_motion(
        &mut self,
        asset_loader: &AssetLoader,
        role_id: i32,
        motion_id: i32,
        warn_on_err: bool,
    ) -> bool {
        let role = match self.roles.get_mut(&role_id) {
            Some(r) => r,
            None => return false,
        };
        let armature = match role.armature.as_ref() {
            Some(a) => a,
            None => return false,
        };
        match asset_loader.load_role_motion(role_id, motion_id) {
            Ok(motion) => {
                if role.current_motion_id == Some(motion_id)
                    && motion.looping
                    && armature.animation_state() == AnimationState::Playing
                {
                    return true;
                }
                if let Some(hair_armature) = role.hair_armature.as_ref() {
                    let hair_motion = asset_loader
                        .load_role_hair_motion(role_id, motion_id)
                        .unwrap_or_else(|| motion.clone());
                    hair_armature.set_animation(hair_motion.keyframes, vec![]);
                    hair_armature.set_looping(hair_motion.looping);
                    hair_armature.set_repeat_count(hair_motion.repeat_count);
                    hair_armature.set_hold_end(true);
                }
                armature.set_animation(motion.keyframes, vec![]);
                armature.set_looping(motion.looping);
                armature.set_repeat_count(motion.repeat_count);
                armature.set_hold_end(true);
                role.motion_looping = motion.looping;
                role.current_motion_id = Some(motion_id);
                true
            }
            Err(e) => {
                if warn_on_err {
                    log::warn!(
                        "Failed to load motion {} for role {}: {}",
                        motion_id,
                        role_id,
                        e
                    );
                }
                false
            }
        }
    }

    pub fn set_role_motion(&mut self, asset_loader: &AssetLoader, role_id: i32, motion_id: i32) {
        self.try_set_role_motion(asset_loader, role_id, motion_id, true);
    }

    pub fn set_role_locomotion_motion(
        &mut self,
        asset_loader: &AssetLoader,
        role_id: i32,
        motion_id: i32,
    ) {
        if self
            .roles
            .get(&role_id)
            .is_some_and(|r| r.current_motion_id == Some(motion_id))
        {
            return;
        }
        if !self.try_set_role_motion(asset_loader, role_id, motion_id, false) {
            if motion_id == SWDHC_MOTION_WALK {
                self.try_set_role_motion(asset_loader, role_id, SWDHC_MOTION_RUN, false);
            } else if motion_id == SWDHC_MOTION_RUN {
                self.try_set_role_motion(asset_loader, role_id, SWDHC_MOTION_WALK, false);
            }
        }
    }

    pub fn is_role_in_locomotion(&self, role_id: i32) -> bool {
        self.roles.get(&role_id).is_some_and(|r| {
            matches!(
                r.current_motion_id,
                Some(SWDHC_MOTION_WALK) | Some(SWDHC_MOTION_RUN)
            )
        })
    }

    fn try_set_role_face_motion(
        &mut self,
        asset_loader: &AssetLoader,
        role_id: i32,
        motion_id: i32,
        warn_on_err: bool,
    ) -> bool {
        let role = match self.roles.get_mut(&role_id) {
            Some(r) => r,
            None => return false,
        };
        let face_armature = match role.face_armature.as_ref() {
            Some(a) => a,
            None => return false,
        };
        match asset_loader.load_role_face_motion(role_id, motion_id) {
            Ok(motion) => {
                if role.current_face_motion_id == Some(motion_id)
                    && motion.looping
                    && face_armature.animation_state() == AnimationState::Playing
                {
                    return true;
                }
                face_armature.set_animation(motion.keyframes, vec![]);
                face_armature.set_looping(motion.looping);
                face_armature.set_repeat_count(motion.repeat_count);
                face_armature.set_hold_end(true);
                role.current_face_motion_id = Some(motion_id);
                true
            }
            Err(e) => {
                if warn_on_err {
                    log::warn!(
                        "Failed to load face motion {} for role {}: {}",
                        motion_id,
                        role_id,
                        e
                    );
                }
                false
            }
        }
    }

    pub fn set_role_face_motion(
        &mut self,
        asset_loader: &AssetLoader,
        role_id: i32,
        motion_id: i32,
    ) {
        self.try_set_role_face_motion(asset_loader, role_id, motion_id, true);
    }

    pub fn set_role_face(
        &mut self,
        asset_loader: &AssetLoader,
        role_id: i32,
        face_id: i32,
    ) -> anyhow::Result<()> {
        let material = self
            .roles
            .get(&role_id)
            .and_then(|role| role.face_material.as_ref())
            .ok_or_else(|| anyhow::anyhow!("Role {role_id} has no face material"))?;
        material.set_base_texture(asset_loader.load_role_face_texture(face_id)?);
        Ok(())
    }

    pub fn is_role_motion_playing(&self, role_id: i32) -> bool {
        let role = match self.roles.get(&role_id) {
            Some(r) => r,
            None => return false,
        };
        if role.motion_looping {
            return false;
        }
        match role.armature.as_ref() {
            Some(armature) => armature.animation_state() == AnimationState::Playing,
            None => false,
        }
    }

    pub fn finish_role_anims(&mut self, asset_loader: &AssetLoader) {
        let mut idle_roles = Vec::new();
        for (&role_id, role) in &mut self.roles {
            if role.finish_anims() {
                idle_roles.push(role_id);
            }
        }
        for role_id in idle_roles {
            self.set_role_locomotion_motion(asset_loader, role_id, SWDHC_MOTION_IDLE);
        }
    }

    pub fn set_role_move_rate(&mut self, role_id: i32, rate: i32) {
        if let Some(role) = self.roles.get_mut(&role_id) {
            role.move_rate = rate as f32;
        }
    }

    pub fn role_goto(&mut self, role_id: i32, target: Vec3, waypoint: bool) {
        if let Some(role) = self.roles.get_mut(&role_id) {
            role.movement = match role.movement.take() {
                Some(ScriptMovement::Waypoints(mut queue)) if waypoint => {
                    if !queue
                        .back()
                        .is_some_and(|p| p.x == target.x && p.y == target.y && p.z == target.z)
                    {
                        queue.push_back(target);
                    }
                    Some(ScriptMovement::Waypoints(queue))
                }
                _ if waypoint => Some(ScriptMovement::Waypoints(VecDeque::from([target]))),
                _ => Some(ScriptMovement::Direct(target)),
            };
        }
    }

    pub fn is_role_moving(&self, role_id: i32) -> bool {
        self.roles
            .get(&role_id)
            .is_some_and(|r| r.movement.is_some())
    }

    pub fn stop_role_goto(&mut self, asset_loader: &AssetLoader, role_id: i32) {
        let was_moving = if let Some(role) = self.roles.get_mut(&role_id) {
            role.movement.take().is_some()
        } else {
            false
        };
        if was_moving && self.is_role_in_locomotion(role_id) {
            self.set_role_locomotion_motion(asset_loader, role_id, SWDHC_MOTION_IDLE);
        }
    }

    pub fn set_role_pos(&mut self, role_id: i32, pos: Vec3) {
        if let Some(role) = self.roles.get_mut(&role_id) {
            role.position = pos;
            role.movement = None;
            role.apply_transform();
        }
    }

    pub fn get_role_pos(&self, role_id: i32) -> Option<Vec3> {
        self.roles.get(&role_id).map(|r| r.position)
    }

    pub fn get_role_dir(&self, role_id: i32) -> f32 {
        self.roles.get(&role_id).map_or(0., |r| r.direction_deg)
    }

    pub fn set_role_dir(&mut self, role_id: i32, dir_deg: f32, smooth: bool) {
        if let Some(role) = self.roles.get_mut(&role_id) {
            if smooth {
                role.rot_target = Some(dir_deg);
            } else {
                role.rot_target = None;
                role.direction_deg = dir_deg;
                role.apply_transform();
            }
        }
    }

    pub fn is_role_rotating(&self, role_id: i32) -> bool {
        self.roles
            .get(&role_id)
            .is_some_and(|r| r.rot_target.is_some())
    }

    pub fn angle_between_roles(&self, role_id: i32, target_role_id: i32) -> f32 {
        let (Some(src), Some(dst)) = (self.roles.get(&role_id), self.roles.get(&target_role_id))
        else {
            return self.get_role_dir(role_id);
        };
        yaw_deg_to(src.position, dst.position)
    }

    pub fn set_role_watch_role(&mut self, role_id: i32, target_role_id: i32) {
        let target = self
            .roles
            .get(&target_role_id)
            .and_then(Swd5Role::head_position);
        if let (Some(role), Some(target)) = (self.roles.get_mut(&role_id), target) {
            role.head_watch.target = Some(target);
        }
    }

    pub fn set_role_watch_move(&mut self, game: GameType, role_id: i32, mode: i32) {
        if let Some(role) = self.roles.get_mut(&role_id)
            && let Some(head) = role.head_position()
        {
            role.head_watch.target = Some(watch_move_point(
                game,
                mode,
                role.position,
                head.y,
                role.direction_deg,
            ));
        }
    }

    pub fn set_role_watch_back(&mut self, role_id: i32) {
        if let Some(role) = self.roles.get_mut(&role_id) {
            role.head_watch.target = None;
        }
    }

    pub fn set_role_visible(&mut self, role_id: i32, visible: bool) {
        if let Some(role) = self.roles.get_mut(&role_id) {
            role.visible = visible;
            role.entity.set_visible(visible);
        }
    }

    pub fn set_role_weapon(
        &mut self,
        loader: &AssetLoader,
        role_id: i32,
        weapon_id: i32,
        secondary: bool,
    ) {
        let Some(role) = self.roles.get_mut(&role_id) else {
            return;
        };
        let socket_id = 5003 + u32::from(secondary);
        let Some(socket) = role.armature.as_ref().and_then(|armature| {
            armature
                .inner::<ArmatureComponent>()
                .frame_for_bone_id(socket_id)
        }) else {
            log::debug!("SWD role {role_id} has no weapon socket {socket_id}");
            return;
        };
        let slot = &mut role.weapons[usize::from(secondary)];
        match loader.load_weapon_dff(weapon_id) {
            Ok(entity) => {
                entity.set_visible(slot.visible);
                if let Some(old) = slot.entity.replace(entity.clone()) {
                    socket.inner::<CoreEntity>().replace_child(&old, entity);
                } else {
                    socket.attach(entity);
                }
            }
            Err(error) => {
                if let Some(old) = slot.entity.take() {
                    socket.inner::<CoreEntity>().detach_first(&old.name());
                }
                log::warn!("Failed to mount SWD weapon {weapon_id} on role {role_id}: {error:#}");
            }
        }
    }

    pub fn use_role_weapon(&mut self, role_id: i32, visible: bool, secondary: bool) {
        if let Some(role) = self.roles.get_mut(&role_id) {
            let slot = &mut role.weapons[usize::from(secondary)];
            slot.visible = visible;
            if let Some(entity) = &slot.entity {
                entity.set_visible(visible);
            }
        }
    }

    fn add_field_trap(&mut self, record: FldTrap, asset_loader: &AssetLoader) {
        let id = record.instance_id;
        let trap = Swd5Trap::from_field(record, asset_loader);
        self.remove_field_trap(id);
        if let Some(entity) = &trap.entity {
            self.scene.add_entity(entity.clone());
        }
        self.traps.insert(id, trap);
    }

    pub(super) fn remove_field_trap(&mut self, id: i32) {
        if let Some(entity) = self.traps.remove(&id).and_then(|trap| trap.entity) {
            self.scene.remove_entity(&entity);
        }
    }

    pub(super) fn place_field_object(&mut self, loader: &AssetLoader, id: i32, pos: Vec3) {
        if self.traps.contains_key(&id) {
            self.set_trap_pos(id, pos);
        } else if let Some(mut record) = loader.find_transferred_trap(id) {
            record.position = [pos.x, pos.y, pos.z];
            self.add_field_trap(record, loader);
        } else {
            self.spawn_or_move_role(loader, id, pos);
        }
    }

    pub fn set_trap_visible(&mut self, trap_id: i32, visible: bool) {
        if let Some(trap) = self.traps.get_mut(&trap_id) {
            trap.visible = visible;
            if let Some(entity) = &trap.entity {
                entity.set_visible(visible);
            }
        }
    }

    pub fn set_trap_pos(&mut self, trap_id: i32, pos: Vec3) {
        if let Some(trap) = self.traps.get_mut(&trap_id) {
            trap.position = pos;
            trap.apply_transform();
        }
    }

    pub fn get_trap_pos(&self, trap_id: i32) -> Vec3 {
        self.traps
            .get(&trap_id)
            .map_or(Vec3::new(0., 0., 0.), |t| t.position)
    }

    pub fn set_trap_dir(&mut self, trap_id: i32, dir_deg: f32) {
        if let Some(trap) = self.traps.get_mut(&trap_id) {
            trap.direction_deg = dir_deg;
            trap.apply_transform();
        }
    }

    pub fn set_trap_motion(&self, asset_loader: &AssetLoader, trap_id: i32, motion_id: i32) {
        if motion_id == -1 {
            return;
        }
        let Some(trap) = self.traps.get(&trap_id) else {
            return;
        };
        let Some(armature) = &trap.armature else {
            return;
        };
        match asset_loader.load_trap_motion(trap.resource_id, motion_id) {
            Ok(motion) => {
                armature.set_animation(motion.keyframes, vec![]);
                armature.set_looping(motion.looping);
                armature.set_repeat_count(motion.repeat_count);
                armature.set_hold_end(true);
            }
            Err(error) => {
                log::warn!("Failed to load motion {motion_id} for trap {trap_id}: {error:#}");
            }
        }
    }

    pub fn is_trap_motion(&self, trap_id: i32) -> bool {
        self.traps
            .get(&trap_id)
            .and_then(|trap| trap.armature.as_ref())
            .is_some_and(|armature| armature.animation_state() == AnimationState::Playing)
    }

    pub fn angle_role_to_trap(&self, game: GameType, role_id: i32, trap_id: i32) -> f64 {
        let (Some(role), Some(trap)) = (self.roles.get(&role_id), self.traps.get(&trap_id)) else {
            return 0.;
        };
        swd_heading_deg(game, role.position, trap.position)
    }
}

pub(super) fn swd_heading_deg(game: GameType, source: Vec3, target: Vec3) -> f64 {
    const AXIS_NUDGE: f32 = 0.99999;
    let mut x = source.x - target.x;
    let mut z = source.z - target.z;
    let length = x.hypot(z);
    if length > 0. {
        x /= length;
        z /= length;
    }

    // Retail compares the normalized target-to-source vector against -Z.
    if z >= 1. {
        z = AXIS_NUDGE;
    } else if z <= -1. && matches!(game, GameType::SWDHC | GameType::SWDCF) {
        z = -AXIS_NUDGE;
    }
    let angle =
        ((-f64::from(z)).clamp(-1., 1.).acos() * f64::from(x.hypot(z)) * 57.2958).max(1.1e-9);
    let heading = if x > 0. { 360. - angle } else { angle };
    if game == GameType::SWDHC {
        f64::from(heading as f32)
    } else {
        heading
    }
}

pub(super) fn yaw_deg_to(src: Vec3, dst: Vec3) -> f32 {
    let dx = dst.x - src.x;
    let dz = dst.z - src.z;
    if dx.abs() < 1e-6 && dz.abs() < 1e-6 {
        0.
    } else {
        dx.atan2(dz).to_degrees()
    }
}

pub(super) fn shortest_angle_diff(current_deg: f32, target_deg: f32) -> f32 {
    let mut diff = (target_deg - current_deg) % 360.0;
    if diff > 180.0 {
        diff -= 360.0;
    } else if diff < -180.0 {
        diff += 360.0;
    }
    diff
}

fn move_angle_toward(current_deg: f32, target_deg: f32, max_delta: f32) -> f32 {
    let diff = shortest_angle_diff(current_deg, target_deg);
    if diff.abs() <= max_delta {
        target_deg
    } else {
        current_deg + diff.signum() * max_delta
    }
}

fn find_armature(entity: &ComRc<IEntity>) -> Option<ComRc<IArmatureComponent>> {
    if let Some(a) = entity
        .get_component(IArmatureComponent::uuid())
        .and_then(|c| c.query_interface::<IArmatureComponent>())
    {
        return Some(a);
    }
    for child in entity.children() {
        if let Some(a) = find_armature(&child) {
            return Some(a);
        }
    }
    None
}

fn find_bone_by_id(armature: &ComRc<IArmatureComponent>, bone_id: u32) -> Option<ComRc<IEntity>> {
    for bone in armature.bones() {
        if let Some(comp) = bone
            .get_component(IHAnimBoneComponent::uuid())
            .and_then(|c| c.query_interface::<IHAnimBoneComponent>())
        {
            if comp.bone_id() == bone_id {
                return Some(bone);
            }
        }
    }
    None
}

fn move_toward(current: f32, target: f32, max_delta: f32) -> f32 {
    let diff = target - current;
    if diff.abs() <= max_delta {
        target
    } else {
        current + diff.signum() * max_delta
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn level_floor(x_min: f32, x_max: f32, y: f32) -> [[[f32; 3]; 3]; 2] {
        let a = [x_min, y, -10.];
        let b = [x_max, y, -10.];
        let c = [x_max, y, 10.];
        let d = [x_min, y, 10.];
        [[a, b, c], [a, c, d]]
    }

    fn mask1(triangles: impl IntoIterator<Item = [[f32; 3]; 3]>) -> FieldCollision {
        FieldCollision {
            msk: Some(MskFile::from_triangles(triangles).unwrap()),
            dff_mask: None,
        }
    }

    #[test]
    fn swd5_run_checks_the_role_sphere_before_turning_ground_into_position() {
        let wall = [[4., 0., -10.], [4., 10., 0.], [4., 0., 10.]];
        let geometry = mask1(level_floor(-10., 10., 0.).into_iter().chain([wall]));
        let mesh = geometry.primary().unwrap();
        let sphere = Swd5BodySphere {
            center_height: 5.,
            radius: 3.,
        };
        let start = [0., 0., 0.];
        let delta = [2., 0., 1.];
        assert_eq!(
            resolve_swd5_run_step(mesh, start, delta, sphere),
            Swd5RunStep::Blocked
        );
        assert_eq!(
            resolve_swd5_run_step(
                mesh,
                start,
                delta,
                Swd5BodySphere {
                    radius: 1.,
                    ..sphere
                },
            ),
            Swd5RunStep::Move([2., 0., 1.])
        );
    }

    #[test]
    fn swd5_run_miss_queues_a_grounded_walk_instead_of_snapping_downhill() {
        let floors = mask1(
            level_floor(-2., 0., 0.)
                .into_iter()
                .chain(level_floor(0., 1., -2.))
                .chain(level_floor(1., 2., -4.)),
        );
        let floors = floors.primary().unwrap();
        let start = [-0.5, 0., 0.];
        let target = [0.5, 0., 0.];
        assert_eq!(
            resolve_swd5_run_step(
                floors,
                start,
                [1., 0., 0.],
                Swd5BodySphere {
                    center_height: 5.,
                    radius: 3.,
                },
            ),
            Swd5RunStep::Recover(target)
        );
        let nav = NavGraph { nodes: vec![] };
        let mut route = recovery_waypoints(&nav, floors, start, target).unwrap();
        assert_eq!(route.len(), 1);
        assert_eq!([route[0].x, route[0].y, route[0].z], [0.5, -2., 0.]);
        let mut position = Vec3::new(-0.5, 0., 0.);
        let mut yaw = 0.;
        assert!(!advance_recovery(
            floors,
            &mut route,
            &mut position,
            &mut yaw,
            0.5
        ));
        assert_eq!(position.y, 0.);
        assert!(advance_recovery(
            floors,
            &mut route,
            &mut position,
            &mut yaw,
            3.
        ));
        assert_eq!([position.x, position.y, position.z], [0.5, -2., 0.]);
        assert!(route.is_empty());
        assert!(recovery_waypoints(&nav, floors, start, [3., 0., 0.]).is_none());
        let steep = MskFile::from_triangles(
            level_floor(-2., 0., 0.)
                .into_iter()
                .chain(level_floor(0., 2., -4.)),
        )
        .unwrap();
        assert!(recovery_waypoints(&nav, &steep, start, target).is_none());
        let mut invalid_route = VecDeque::from([Vec3::new(0.5, -4., 0.)]);
        let mut position = Vec3::new(0., 0., 0.);
        assert!(advance_recovery(
            &steep,
            &mut invalid_route,
            &mut position,
            &mut yaw,
            1.
        ));
        assert_eq!([position.x, position.y, position.z], [0., 0., 0.]);
    }

    #[test]
    fn swd5_recovery_follows_authored_links_when_the_direct_segment_is_blocked() {
        use fileformats::swd5::nav::NavNode;

        let wall = [[0., 0., -3.], [0., 12., 0.], [0., 0., 3.]];
        let field = mask1(level_floor(-10., 10., 0.).into_iter().chain([wall]));
        let mesh = field.primary().unwrap();
        let nav = NavGraph {
            nodes: vec![
                NavNode {
                    position: [-4., 7., 0.],
                    links: vec![(1, 8.), (4, 100.)],
                },
                NavNode {
                    position: [-4., 7., 8.],
                    links: vec![(2, 8.)],
                },
                NavNode {
                    position: [4., 7., 8.],
                    links: vec![(3, 8.)],
                },
                NavNode {
                    position: [4., 7., 0.],
                    links: vec![(2, 8.)],
                },
                NavNode {
                    position: [-4., 7., -8.],
                    links: vec![(3, 100.)],
                },
            ],
        };
        let route = recovery_waypoints(&nav, mesh, [-4., 0., 0.], [4., 0., 0.]).unwrap();
        let points: Vec<_> = route.iter().map(|p| [p.x, p.y, p.z]).collect();
        assert_eq!(points, [[-4., 0., 8.], [4., 0., 8.], [4., 0., 0.]]);
    }

    #[cfg(not(target_os = "vita"))]
    #[test]
    #[ignore = "requires retail SWD5 assets and Vulkan; set SWD5_ASSET_ROOT"]
    fn stock_swd5_run_uses_body_bounds_on_the_opening_field() {
        use radiance::rendering::HeadlessSceneRenderer;

        let renderer = HeadlessSceneRenderer::try_new(320, 240).unwrap();
        let loader = AssetLoader::new(
            renderer.factory(),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("SWD5_ASSET_ROOT").unwrap(),
                None,
            )),
            GameType::SWD5,
        );
        let mut field = Swd5Scene::load(&loader, 14036).unwrap();
        let (x, z) = (307.17, 172.09);
        let y = field.ground_y(x, z, None).unwrap();
        field.spawn_or_move_role(&loader, 1, Vec3::new(x, y, z));
        let sphere = field.roles[&1].body_sphere.unwrap();
        assert!(
            sphere.radius > 0. && sphere.center_height > sphere.radius,
            "radius={}, center offset={}",
            sphere.radius,
            sphere.center_height
        );
        let pos = field
            .move_role_player(&loader, 1, Vec3::new(0., 0., 1.), 0., 1. / 30.)
            .unwrap();
        assert_eq!(pos.z, z + 1.);
        assert!((pos.y - field.ground_y(pos.x, pos.z, Some(pos.y)).unwrap()).abs() < 0.001);
        let nav = field
            .nav
            .as_ref()
            .expect("opening field uses an authored NAV");
        let mesh = field.collision.primary().unwrap();
        let (start, delta) = nav
            .nodes
            .iter()
            .filter(|node| !node.links.is_empty())
            .find_map(|node| {
                let [x, y, z] = node.position;
                let floor = mesh.sample_ground_y(x, z, Some(y + 3.5), 0., 15.)?;
                let start = [x, floor, z];
                for delta in [[1., 0., 0.], [-1., 0., 0.], [0., 0., 1.], [0., 0., -1.]] {
                    if let Swd5RunStep::Recover(target) =
                        resolve_swd5_run_step(mesh, start, delta, sphere)
                        && recovery_waypoints(nav, mesh, start, target)
                            .is_some_and(|route| route.len() == 1 && route[0].y < floor - 0.01)
                    {
                        return Some((start, delta));
                    }
                }
                None
            })
            .expect("authored opening field has a walkable downhill probe miss");
        field.set_role_pos(1, start.into());
        let queued = field
            .move_role_player(&loader, 1, delta.into(), 0., 1. / 30.)
            .unwrap();
        assert_eq!([queued.x, queued.y, queued.z], start);
        assert!(field.is_role_moving(1));
        assert_eq!(field.roles[&1].current_motion_id, Some(SWDHC_MOTION_WALK));
        field.finish_role_anims(&loader);
        assert!(field.is_role_moving(1));
        for _ in 0..8 {
            field.update(&loader, 1. / 60., false);
        }
        let landed = field.get_role_pos(1).unwrap();
        assert!(landed.y < start[1] - 0.01);
        assert!((landed.x - start[0] - delta[0]).hypot(landed.z - start[2] - delta[2]) <= 0.1);
        assert!(!field.is_role_moving(1));
    }

    #[test]
    fn expansion_run_queries_both_mask_sources() {
        let mut collision = mask1(level_floor(-10., 10., 1.));
        let wall = [[4., 0., -10.], [4., 12., 0.], [4., 0., 10.]];
        collision.dff_mask =
            MskFile::from_triangles(level_floor(-10., 10., 2.).into_iter().chain([wall]));
        for game in [GameType::SWDHC, GameType::SWDCF] {
            let start = [-1., 1., 0.];
            let delta = [0.5, 0., 0.];
            let [x, y, z] = resolve_player_move(&collision, game, start, delta);
            assert_eq!([x, z], [-0.5, 0.]);
            assert!((y - 2.).abs() < 1e-5);
            let near_wall = [0.25, 2., 0.];
            assert_eq!(
                resolve_player_move(&collision, game, near_wall, delta),
                near_wall
            );
        }
    }

    #[test]
    fn expansion_run_probes_from_above_and_can_follow_a_downslope() {
        let stacked = mask1(
            level_floor(-2., 2., 0.)
                .into_iter()
                .chain(level_floor(0.25, 2., 2.)),
        );
        let slope = mask1([
            [[-1., 1., -2.], [1., -1., -2.], [1., -1., 2.]],
            [[-1., 1., -2.], [1., -1., 2.], [-1., 1., 2.]],
        ]);
        for game in [GameType::SWDHC, GameType::SWDCF] {
            assert_eq!(
                resolve_player_move(&stacked, game, [0., 0., 0.], [0.5, 0., 0.]),
                [0.5, 2., 0.]
            );
            assert_eq!(
                resolve_player_move(&slope, game, [0., 0., 0.], [0.5, 0., 0.]),
                [0.5, -0.5, 0.]
            );
        }
    }

    #[test]
    fn expansion_run_wall_contact_uses_the_raised_sphere() {
        let with_wall = |height| {
            let a = [4., 0., -10.];
            let b = [4., 0., 10.];
            let c = [4., height, 10.];
            let d = [4., height, -10.];
            mask1(
                level_floor(-10., 10., 0.)
                    .into_iter()
                    .chain([[a, b, c], [a, c, d]]),
            )
        };
        let tall_wall = with_wall(12.);
        let low_wall = with_wall(3.);
        for game in [GameType::SWDHC, GameType::SWDCF] {
            let start = [0.25, 0., 0.];
            assert_eq!(
                resolve_player_move(&tall_wall, game, start, [0.5, 0., 0.]),
                start
            );
            let slid = resolve_player_move(&tall_wall, game, start, [0.4, 0., 0.2]);
            assert!(slid[0] < 0.5 && slid[2] > 0.);
            assert_eq!(
                resolve_player_move(&low_wall, game, [3.75, 0., 0.], [0.5, 0., 0.]),
                [4.25, 0., 0.]
            );
        }
    }

    #[test]
    fn expansion_run_checks_ground_between_the_start_and_destination() {
        let mesh = mask1([
            [[-1., 0., -1.], [0.125, 0., -1.], [0.125, 0., 1.]],
            [[-1., 0., -1.], [0.125, 0., 1.], [-1., 0., 1.]],
            [[1., 0., -1.], [2., 0., -1.], [2., 0., 1.]],
            [[1., 0., -1.], [2., 0., 1.], [1., 0., 1.]],
        ]);
        let start = [0., 0., 0.];
        let delta = [1.25, 0., 0.];
        assert_eq!(
            resolve_player_move(&mesh, GameType::SWD5, start, delta),
            [1.25, 0., 0.]
        );
        for game in [GameType::SWDHC, GameType::SWDCF] {
            assert_eq!(resolve_player_move(&mesh, game, start, delta), start);
            assert_eq!(
                resolve_player_move(&mesh, game, [1.75, 0., 0.], [-0.625, 0., 0.]),
                [1.125, 0., 0.]
            );
        }
    }

    #[cfg(not(target_os = "vita"))]
    #[test]
    #[ignore = "requires retail SWD assets and Vulkan; set SWD5_ASSET_ROOT, SWDHC_ASSET_ROOT and SWDCF_ASSET_ROOT"]
    fn stock_swd_movement_uses_shared_rate_and_native_waypoint_gait() {
        use radiance::{rendering::HeadlessSceneRenderer, scene::CoreScene};

        let renderer = HeadlessSceneRenderer::try_new(320, 240).unwrap();
        for (game, root_var) in [
            (GameType::SWD5, "SWD5_ASSET_ROOT"),
            (GameType::SWDHC, "SWDHC_ASSET_ROOT"),
            (GameType::SWDCF, "SWDCF_ASSET_ROOT"),
        ] {
            let loader = AssetLoader::new(
                renderer.factory(),
                Rc::new(packfs::init_virtual_fs(
                    std::env::var(root_var).unwrap(),
                    None,
                )),
                game,
            );
            let mut field = Swd5Scene::new(CoreScene::create(), vec![], FieldCollision::default());
            field.spawn_or_move_role(&loader, 1, Vec3::new(0., 0., 0.));
            field.set_role_motion(&loader, 1, SWDHC_MOTION_WALK);
            assert_eq!(field.roles[&1].current_motion_id, Some(SWDHC_MOTION_WALK));
            let position = field
                .move_role_player(&loader, 1, Vec3::new(0., 0., 1.), 0., 0.5)
                .unwrap();
            assert_eq!(position.z, 15.);
            assert_eq!(
                field.roles[&1].current_motion_id,
                Some(SWDHC_MOTION_RUN),
                "{game:?}: direct movement must play the authored run"
            );

            field.set_role_move_rate(1, 12);
            let position = field
                .move_role_player(&loader, 1, Vec3::new(0., 0., 1.), 0., 0.5)
                .unwrap();
            assert_eq!(position.z, 21.);
            let first = Vec3::new(0., 12., 21.);
            let second = Vec3::new(0., 24., 21.);
            field.role_goto(1, first, true);
            field.role_goto(1, first, true);
            field.role_goto(1, second, true);
            field.update(&loader, 0., false);
            assert_eq!(field.get_role_pos(1).unwrap().y, 0.);
            assert!(field.is_role_moving(1));
            assert_eq!(
                field.roles[&1].current_motion_id,
                Some(if game == GameType::SWDCF {
                    SWDHC_MOTION_RUN
                } else {
                    SWDHC_MOTION_WALK
                })
            );
            field.update(&loader, 0.5, false);
            assert_eq!(field.get_role_pos(1).unwrap().y, 6.);
            field.update(&loader, 0.5, false);
            assert_eq!(field.get_role_pos(1).unwrap().y, 12.);
            field.update(&loader, 0.5, false);
            field.update(&loader, 0.5, false);
            assert_eq!(field.get_role_pos(1).unwrap().y, 18.);
            field.stop_role_goto(&loader, 1);
            field.update(&loader, 1., false);
            assert_eq!(field.get_role_pos(1).unwrap().y, 18.);

            field.set_role_move_rate(1, 0);
            field.role_goto(1, second, false);
            field.update(&loader, 1., false);
            assert_eq!(field.get_role_pos(1).unwrap().y, 18.);
            assert!(field.is_role_moving(1));

            field.collision = mask1([[[-1., 1., -1.], [1., 1., -1.], [0., 1., 1.]]]);
            field.spawn_or_move_role(&loader, 1, Vec3::new(0., 0., 0.));
            assert_eq!(field.get_role_pos(1).unwrap().y, 0.);
            assert!(!field.is_role_moving(1));

            field.set_role_move_rate(1, 1);
            field.role_goto(1, Vec3::new(0., 0., 2.), true);
            field.update(&loader, 0.5, false);
            let position = field.get_role_pos(1).unwrap();
            assert_eq!(position.z, 0.5);
            assert_eq!(position.y, 0.);
            field.update(&loader, 1., false);
            assert_eq!(
                field.get_role_pos(1).unwrap().z,
                if game == GameType::SWD5 { 1.5 } else { 0.5 }
            );
            field.update(&loader, 1., true);
            assert_eq!(
                field.get_role_pos(1).unwrap().z,
                if game == GameType::SWD5 { 2. } else { 1.5 }
            );
        }
    }

    #[cfg(not(target_os = "vita"))]
    #[test]
    #[ignore = "requires retail SWD assets and Vulkan; set SWD5_ASSET_ROOT, SWDHC_ASSET_ROOT and SWDCF_ASSET_ROOT"]
    fn stock_swd_head_turns_leave_the_body_facing_and_restore_the_sample() {
        use radiance::{rendering::HeadlessSceneRenderer, scene::CoreScene};

        fn collect_draw_positions(entity: &ComRc<IEntity>, positions: &mut Vec<[f32; 3]>) {
            if let Some(rendering) = entity.get_rendering_component() {
                for object in rendering.vulkan_render_objects() {
                    let vertices = object.vertices();
                    positions.extend((0..vertices.count()).map(|i| {
                        let p = vertices.position(i).unwrap();
                        [p.x, p.y, p.z]
                    }));
                }
            }
            for child in entity.children() {
                collect_draw_positions(&child, positions);
            }
        }

        fn head_skin_positions(field: &Swd5Scene, game: GameType) -> Vec<[f32; 3]> {
            let body = &field.roles[&1].entity;
            let model = if game == GameType::SWD5 {
                body.clone()
            } else {
                body.children()
                    .into_iter()
                    .find(|entity| entity.name() == "role_1_hair")
                    .expect("stock lead has a separate head/hair mesh")
            };
            let mut positions = vec![];
            collect_draw_positions(&model, &mut positions);
            assert!(!positions.is_empty(), "{game:?}: no head skin draw");
            positions
        }

        let renderer = HeadlessSceneRenderer::try_new(320, 240).unwrap();
        for (game, root_var) in [
            (GameType::SWD5, "SWD5_ASSET_ROOT"),
            (GameType::SWDHC, "SWDHC_ASSET_ROOT"),
            (GameType::SWDCF, "SWDCF_ASSET_ROOT"),
        ] {
            let loader = AssetLoader::new(
                renderer.factory(),
                Rc::new(packfs::init_virtual_fs(
                    std::env::var(root_var).unwrap(),
                    None,
                )),
                game,
            );
            let make_scene = || {
                let mut field =
                    Swd5Scene::new(CoreScene::create(), vec![], FieldCollision::default());
                field.spawn_or_move_role(&loader, 1, Vec3::new(0., 0., 0.));
                field.spawn_or_move_role(&loader, 4, Vec3::new(7., 0., 20.));
                field.scene.load();
                field.scene.update(0.);
                field
            };
            let mut field = make_scene();
            let mut reference = make_scene();
            assert_eq!(
                head_skin_positions(&field, game),
                head_skin_positions(&reference, game),
                "{game:?}: initial head skin"
            );
            let role = &field.roles[&1];
            let head = role.head_bone.clone().unwrap();
            let body = role.entity.clone();
            let body_pose = *body.transform().borrow().matrix().floats();
            let reference_head = reference.roles[&1].head_bone.clone().unwrap();
            let socket = role
                .armature
                .as_ref()
                .unwrap()
                .inner::<ArmatureComponent>()
                .frame_for_bone_id(SWDHC_HEAD_BONE_ID)
                .unwrap();
            let head_matrix = |head: &ComRc<IEntity>| *head.world_transform().matrix().floats();
            let target = field.roles[&4].head_position().unwrap();
            field.set_role_watch_role(1, 4);
            field.spawn_or_move_role(&loader, 4, Vec3::new(-20., 0., 7.));
            let sampled = field.roles[&1].head_watch.target.unwrap();
            assert!((Vec3::sub(&target, &sampled)).norm2() < 1e-8, "{game:?}");
            for f in [&mut field, &mut reference] {
                f.update(&loader, 1. / 60., false);
                f.scene.update(1. / 60.);
            }
            assert_eq!(field.get_role_dir(1), 0.);
            assert_eq!(*body.transform().borrow().matrix().floats(), body_pose);
            assert_ne!(head_matrix(&head), head_matrix(&reference_head), "{game:?}");
            assert_ne!(
                head_skin_positions(&field, game),
                head_skin_positions(&reference, game),
                "{game:?}: watch turn did not reach the head skin draw"
            );
            assert_eq!(
                head_matrix(&head),
                *socket.world_transform().matrix().floats()
            );
            if let Some(face) = &field.roles[&1].face_entity {
                assert_eq!(
                    head_matrix(&head),
                    *face.transform().borrow().matrix().floats()
                );
            }

            field.set_role_watch_move(game, 1, 2);
            field.update(&loader, 1. / 60., false);
            field.scene.update(1. / 60.);
            reference.update(&loader, 1. / 60., false);
            reference.scene.update(1. / 60.);
            field.set_role_watch_back(1);
            for _ in 0..30 {
                for f in [&mut field, &mut reference] {
                    f.update(&loader, 1. / 60., false);
                    f.scene.update(1. / 60.);
                }
            }
            assert_eq!(head_matrix(&head), head_matrix(&reference_head), "{game:?}");
            assert_eq!(
                head_skin_positions(&field, game),
                head_skin_positions(&reference, game),
                "{game:?}: head skin did not return to the unmodified animation"
            );
        }
    }

    #[cfg(not(target_os = "vita"))]
    #[test]
    #[ignore = "requires retail SWD assets and Vulkan; set SWD5_ASSET_ROOT, SWDHC_ASSET_ROOT and SWDCF_ASSET_ROOT"]
    fn stock_swd_weapon_mount_follows_the_animated_socket() {
        use radiance::{rendering::HeadlessSceneRenderer, scene::CoreScene};
        use std::rc::Rc;

        let renderer = HeadlessSceneRenderer::try_new(320, 240).unwrap();
        for (game, root_var, role_id, secondary) in [
            (GameType::SWD5, "SWD5_ASSET_ROOT", 1, false),
            (GameType::SWDHC, "SWDHC_ASSET_ROOT", 46, false),
            (GameType::SWDCF, "SWDCF_ASSET_ROOT", 1, true),
        ] {
            let root = std::env::var(root_var).unwrap();
            let loader = AssetLoader::new(
                renderer.factory(),
                Rc::new(packfs::init_virtual_fs(root, None)),
                game,
            );
            let mut field = Swd5Scene::new(CoreScene::create(), vec![], FieldCollision::default());
            if game == GameType::SWD5 {
                field.spawn_or_move_role(&loader, 46, Vec3::new(0., 0., 0.));
                field.set_role_weapon(&loader, 46, 3021, false);
                field.use_role_weapon(46, true, false);
                assert!(field.roles[&46].weapons[0].entity.is_none());
            }
            field.spawn_or_move_role(&loader, role_id, Vec3::new(0., 0., 0.));
            let role = &field.roles[&role_id];
            let socket = role
                .armature
                .as_ref()
                .unwrap()
                .inner::<ArmatureComponent>()
                .frame_for_bone_id(5003 + u32::from(secondary))
                .unwrap_or_else(|| panic!("{game:?}: missing weapon socket"));
            field.set_role_weapon(&loader, role_id, 3021, secondary);
            let weapon = field.roles[&role_id].weapons[usize::from(secondary)]
                .entity
                .clone()
                .unwrap_or_else(|| panic!("{game:?}: weapon did not mount"));
            assert!(
                socket
                    .children()
                    .iter()
                    .any(|child| child.name() == weapon.name())
            );
            assert!(!weapon.visible());
            field.use_role_weapon(role_id, true, secondary);
            assert!(weapon.visible());
            if secondary {
                field.set_role_weapon(&loader, role_id, 3021, false);
                assert!(
                    !field.roles[&role_id].weapons[0]
                        .entity
                        .as_ref()
                        .unwrap()
                        .visible()
                );
                assert!(weapon.visible());
            }
            field.scene.load();
            field.scene.update(0.);
            let before = *weapon.world_transform().matrix().floats();
            for _ in 0..5 {
                field.scene.update(0.1);
            }
            assert_eq!(
                weapon.world_transform().matrix().floats(),
                socket.world_transform().matrix().floats()
            );
            assert_ne!(
                *weapon.world_transform().matrix().floats(),
                before,
                "{game:?}"
            );
            field.set_role_weapon(&loader, role_id, 3021, secondary);
            assert!(
                field.roles[&role_id].weapons[usize::from(secondary)]
                    .entity
                    .as_ref()
                    .unwrap()
                    .visible()
            );
            assert_eq!(
                socket
                    .children()
                    .iter()
                    .filter(|child| child.name() == weapon.name())
                    .count(),
                1
            );
            field.use_role_weapon(role_id, false, secondary);
            assert!(
                !field.roles[&role_id].weapons[usize::from(secondary)]
                    .entity
                    .as_ref()
                    .unwrap()
                    .visible()
            );
        }
    }

    #[test]
    fn trap_heading_matches_retail_quadrants_and_axis_nudges() {
        let role = Vec3::new(10., 4., 20.);
        for (game, forward) in [
            (GameType::SWD5, 0.),
            (GameType::SWDHC, 0.2564),
            (GameType::SWDCF, 0.2564),
        ] {
            for (dx, dz, expected) in [
                (0., 8., forward),
                (0., -8., 179.7419),
                (8., 0., 90.),
                (-8., 0., 270.),
                (-8., 8., 315.),
                (0., 0., 0.),
            ] {
                let trap = Vec3::new(role.x + dx, 500., role.z + dz);
                let actual = swd_heading_deg(game, role, trap);
                assert!((actual - expected).abs() < 0.001, "{game:?}: {actual}");
            }
        }
    }

    #[test]
    fn trap_commands_do_not_register_missing_instances() {
        let mut scene = Swd5Scene::new(
            radiance::scene::CoreScene::create(),
            vec![],
            FieldCollision::default(),
        );
        scene.set_trap_pos(1, Vec3::new(10., 20., 30.));
        scene.set_trap_dir(2, 45.);
        scene.set_trap_visible(3, false);
        assert!(scene.traps.is_empty());
    }

    #[cfg(not(target_os = "vita"))]
    #[test]
    #[ignore = "requires retail SWDCF assets and Vulkan; set SWDCF_ASSET_ROOT"]
    fn stock_swdcf_opening_transfers_and_animates_dream_trap() {
        use radiance::rendering::HeadlessSceneRenderer;

        let renderer = HeadlessSceneRenderer::try_new(320, 240).unwrap();
        let root = std::env::var("SWDCF_ASSET_ROOT").unwrap();
        let loader = AssetLoader::new(
            renderer.factory(),
            Rc::new(packfs::init_virtual_fs(root, None)),
            GameType::SWDCF,
        );
        let mut dream = Swd5Scene::load(&loader, 10).unwrap();
        assert!(!dream.traps.contains_key(&7201));
        dream.place_field_object(&loader, 7201, Vec3::new(50., -1000., 0.));
        dream.set_trap_visible(7201, false);
        let role_position = Vec3::new(398., 0., 401.);
        dream.set_trap_pos(7201, role_position);
        dream.set_trap_visible(7201, true);
        let pos = dream.get_trap_pos(7201);
        assert_eq!([pos.x, pos.y, pos.z], [398., 0., 401.]);
        assert!(dream.traps[&7201].entity.as_ref().unwrap().visible());
        dream.set_trap_motion(&loader, 7201, 1);
        assert!(dream.is_trap_motion(7201));
        dream.remove_field_trap(7201);
        assert!(!dream.traps.contains_key(&7201));

        let mut destination = Swd5Scene::load(&loader, 310).unwrap();
        assert_eq!(destination.traps[&7201].resource_id, 22342);
        let return_pos = Vec3::new(50., -1000., 0.);
        destination.place_field_object(&loader, 7201, return_pos);
        let pos = destination.get_trap_pos(7201);
        assert_eq!([pos.x, pos.y, pos.z], [50., -1000., 0.]);
    }

    #[cfg(not(target_os = "vita"))]
    #[test]
    #[ignore = "requires retail assets and Vulkan; set SWD5_ASSET_ROOT, SWDHC_ASSET_ROOT and SWDCF_ASSET_ROOT"]
    fn stock_swd_trap_motions_finish_or_loop_as_authored() {
        use radiance::rendering::HeadlessSceneRenderer;
        use std::rc::Rc;

        let renderer = HeadlessSceneRenderer::try_new(320, 240).unwrap();
        for (game, root_var, finite, looping) in [
            (
                GameType::SWD5,
                "SWD5_ASSET_ROOT",
                (14021, 7665),
                (14036, 7109),
            ),
            (GameType::SWDHC, "SWDHC_ASSET_ROOT", (30, 7607), (20, 7235)),
            (GameType::SWDCF, "SWDCF_ASSET_ROOT", (300, 7602), (20, 7345)),
        ] {
            let root = std::env::var(root_var).unwrap();
            let loader = AssetLoader::new(
                renderer.factory(),
                Rc::new(packfs::init_virtual_fs(root, None)),
                game,
            );
            for ((map_id, trap_id), looping) in [(finite, false), (looping, true)] {
                let field = Swd5Scene::load(&loader, map_id).unwrap();
                field.scene.load();
                assert!(!field.is_trap_motion(trap_id));
                field.set_trap_motion(&loader, trap_id, 100);
                assert!(field.is_trap_motion(trap_id), "{game:?} trap {trap_id}");
                let trap = &field.traps[&trap_id];
                let armature = trap.armature.as_ref().unwrap();
                let duration = loader
                    .load_trap_motion(trap.resource_id, 100)
                    .unwrap()
                    .keyframes
                    .iter()
                    .filter_map(|track| track.last().map(|key| key.timestamp))
                    .fold(0., f32::max);
                assert!(duration > 0.);
                field.scene.update(0.);
                let bones = armature.bones();
                let starting_pose: Vec<_> = bones
                    .iter()
                    .map(|bone| *bone.transform().borrow().matrix())
                    .collect();
                field.scene.update(duration * 0.5);
                assert!(
                    bones.iter().zip(starting_pose).any(|(bone, start)| {
                        let transform = bone.transform();
                        let pose = transform.borrow();
                        (0..3).any(|i| {
                            (0..4).any(|j| (pose.matrix()[i][j] - start[i][j]).abs() > 1e-4)
                        })
                    }),
                    "{game:?} trap {trap_id} did not animate"
                );
                field.set_trap_motion(&loader, trap_id, -1);
                assert!(field.is_trap_motion(trap_id));
                field.scene.update(duration);
                assert_eq!(
                    field.is_trap_motion(trap_id),
                    looping,
                    "{game:?} trap {trap_id}"
                );
                if !looping {
                    field.set_trap_motion(&loader, trap_id, 100);
                    assert!(field.is_trap_motion(trap_id));
                }
            }
        }
    }

    #[test]
    fn camera_position_tween_keeps_the_look_at_target_and_finishes() {
        let mut scene = Swd5Scene::new(
            radiance::scene::CoreScene::create(),
            vec![],
            FieldCollision::default(),
        );
        scene.set_camera_lookat(0., 1., 0.);
        scene.set_camera_pos(0., 2., 4.);
        let target = Vec3::new(8., 4., 4.);
        scene.start_camera_position(target, 0.1);

        assert!(scene.is_camera_running());
        scene.update_camera(0.05);
        assert!(Vec3::sub(&scene.camera_position, &Vec3::new(4., 3., 4.)).norm() < 1e-4);
        assert!(Vec3::sub(&scene.camera_look_at, &Vec3::new(0., 1., 0.)).norm() < 1e-4);
        assert!(scene.is_camera_running());

        scene.update_camera(0.05);
        assert!(Vec3::sub(&scene.camera_position, &target).norm() < 1e-4);
        assert!(!scene.is_camera_running());
    }

    #[test]
    fn camera_view_wait_uses_milliseconds_and_excludes_orbit_rotation() {
        let mut scene = Swd5Scene::new(
            radiance::scene::CoreScene::create(),
            vec![],
            FieldCollision::default(),
        );
        scene.set_camera_delta(0., 0., 10.);
        scene.start_camera_view(10., 20., 30., 250.);
        assert!(scene.is_camera_running());
        scene.update_camera(0.125);
        assert_eq!(scene.camera_orbit(), (5., 10., 20.));
        assert!(scene.is_camera_running());
        scene.update_camera(0.125);
        assert_eq!(scene.camera_orbit(), (10., 20., 30.));
        assert!(!scene.is_camera_running());

        scene.start_camera_rot(20., 20., 0.02);
        assert!(!scene.is_camera_running());
        scene.update_camera(0.1);
        assert!(scene.camera_orbit().0 > 10.);
    }

    #[test]
    fn yaw_deg_to_faces_cardinal_directions() {
        let origin = Vec3::new(0., 0., 0.);
        assert!((yaw_deg_to(origin, Vec3::new(0., 0., 5.)) - 0.).abs() < 1e-4);
        assert!((yaw_deg_to(origin, Vec3::new(5., 0., 0.)) - 90.).abs() < 1e-4);
        assert!((yaw_deg_to(origin, Vec3::new(-5., 0., 0.)) - -90.).abs() < 1e-4);
        assert!((yaw_deg_to(origin, Vec3::new(0., 0., -5.)).abs() - 180.).abs() < 1e-4);
    }

    #[test]
    fn move_angle_toward_wraps_shortest_path() {
        let next = move_angle_toward(170., -170., 15.);
        assert!(
            (shortest_angle_diff(next, -175.)).abs() < 1e-4,
            "next={next}"
        );
        let done = move_angle_toward(170., -170., 25.);
        assert!((done - -170.).abs() < 1e-4, "done={done}");
    }
}
