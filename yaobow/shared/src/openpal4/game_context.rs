//! Host-implemented `IPal4GameContext`.
//!
//! Shares the active leader, field navigation, camera-follow state and scene
//! event dispatch with the party controller.

use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};

use crosscom::ComRc;
use radiance::comdef::{IArmatureComponent, IEntity, IEntityExt, IScene};
use radiance::components::collision::CollisionWorldComponent;
use radiance::components::mesh::armature::ArmatureComponent;
use radiance::math::{Mat44, Vec3};
use radiance::scene::{Frustum, ISceneExt};
use radiance::utils::ray_casting::RayCaster;

use super::camera_collision::{CameraAxes, CameraCollision, FollowCameraCollision};
use super::comdef::{IPal4GameContext, IPal4GameContextImpl};
use super::floor_audio::{FieldFootVisuals, FloorSurface};
use super::platforms::{
    PlatformRide, floating_floor_hit, ground_handoff_exceeds_limit, ground_hit,
};
use super::scene::actor_animation_controller;
use super::session::FieldLocomotion;

const MOVEMENT_PROBE_RADIUS: f32 = 18.;

pub struct Pal4GameContext {
    current_leader: Rc<Cell<usize>>,
    session: Rc<RefCell<Weak<RefCell<super::session::Pal4Session>>>>,
    scene: ComRc<IScene>,
    player_diameters: Cell<[f32; 4]>,
    player_local_centers: Cell<[Option<Vec3>; 4]>,
    player_animation_rates: [Rc<Cell<f32>>; 4],
    platform_rider: Rc<RefCell<Option<PlatformRide>>>,
    movement_rows: RefCell<Vec<MovementRow>>,
    pending_monster_contacts: RefCell<Vec<MonsterMovementContact>>,
    pending_events: RefCell<Vec<String>>,
    active_events: RefCell<Vec<String>>,
    ignore_static_walls: Cell<bool>,
    leap_zone_contact: [Cell<bool>; 4],
    leap_preview_hidden: [Cell<bool>; 4],
    pub(super) leaps: [RefCell<super::leap::Leap>; 4],
    leap_restore_origin: Cell<Option<Vec3>>,
    camera_collision: RefCell<CameraCollision>,
    follow_camera_collision: RefCell<FollowCameraCollision>,
    camera_tick_delta: Cell<Option<f32>>,
    field_tick_delta: Cell<Option<(bool, f32)>>,
    obstacle_slow: Cell<Option<ObstacleSlow>>,
    pub(super) floor_surface: Rc<RefCell<FloorSurface>>,
    pub(super) foot_visuals: Rc<RefCell<FieldFootVisuals>>,
    pub(super) field_claim: RefCell<super::field_picker::Pal4FieldClaimState>,
    manual_camera_locked: Cell<bool>,
}

#[derive(Clone, Copy)]
struct ObstacleSlow {
    duration: f32,
    elapsed: f32,
}

pub(super) enum MovementEvfKind {
    Barrier,
    Script(String),
    WallBypass,
    LeapZone,
}

struct MovementEvf {
    id: usize,
    kind: MovementEvfKind,
    geometry: RayCaster,
    contacting: bool,
}

enum MovementRow {
    Evf(MovementEvf),
    Party {
        slot: usize,
        actor: ComRc<IEntity>,
        atomic: ActorCollisionAtomic,
    },
    Monster {
        actor: ComRc<IEntity>,
        atomic: ActorCollisionAtomic,
        contacting: bool,
        starts_battle: bool,
    },
}

#[derive(Clone, Copy)]
struct MonsterContactOrigin {
    pos: Vec3,
    forward: Option<Vec3>,
}

pub(super) struct MonsterMovementContact {
    pub(super) actor: ComRc<IEntity>,
    pub(super) player_pos: Vec3,
    pub(super) player_forward: Option<Vec3>,
    pub(super) monster_pos: Vec3,
    pub(super) monster_forward: Vec3,
    starts_battle: bool,
}

pub(super) struct ActorCollisionAtomic {
    mesh: RayCaster,
    frame: ComRc<IEntity>,
    center: Vec3,
    radius: f32,
    in_camera: bool,
    fully_visible: bool,
}

impl ActorCollisionAtomic {
    pub(super) fn new(mesh: RayCaster, frame: ComRc<IEntity>, center: Vec3, radius: f32) -> Self {
        Self {
            mesh,
            frame,
            center,
            radius,
            in_camera: false,
            fully_visible: true,
        }
    }

    fn sample_render_gates(&mut self, frustum: &Frustum, eye: Vec3, distance_cutoff: Option<f32>) {
        let center = Vec3::crossed_mat(&self.center, self.frame.world_transform().matrix());
        self.in_camera = frustum
            .planes
            .iter()
            .all(|&[x, y, z, d]| x * center.x + y * center.y + z * center.z + d >= -self.radius);
        if let Some(limit) = distance_cutoff {
            let distance = super::native_math::vector_length(Vec3::sub(&center, &eye));
            self.fully_visible = f64::from(limit) - f64::from(distance) > 50.;
        }
    }

    fn sphere_contact(&self, local_center: Vec3) -> Option<Vec3> {
        self.mesh
            .meshes()
            .find_map(|mesh| mesh.sphere_contact(&local_center, MOVEMENT_PROBE_RADIUS))
    }

    fn overlaps_proposed_body(&self, centers: [Vec3; 2], step: Vec3) -> bool {
        let inverse = Mat44::inversed(self.frame.world_transform().matrix());
        centers.into_iter().rev().any(|center| {
            let end = Vec3::add(&center, &step);
            self.sphere_contact(Vec3::crossed_mat(&end, &inverse))
                .is_some()
        })
    }

    fn resolve(
        &self,
        centers: [Vec3; 2],
        step: Vec3,
        resolved: &mut Vec3,
        separation: &mut [Vec3; 2],
    ) -> bool {
        let world = self.frame.world_transform();
        let inverse = Mat44::inversed(world.matrix());
        let local_start = Vec3::crossed_mat(&centers[0], &inverse);
        let local_end = Vec3::crossed_mat(&Vec3::add(&centers[0], &step), &inverse);
        if self
            .mesh
            .cast_ray(&local_start, &Vec3::sub(&local_end, &local_start))
            .is_some_and(|t| t <= 1.)
        {
            return true;
        }
        for (center, accumulated) in centers.iter().zip(separation).rev() {
            let end = Vec3::add(center, resolved);
            let local_end = Vec3::crossed_mat(&end, &inverse);
            if let Some(point) = self.sphere_contact(local_end) {
                apply_probe_overlap(
                    end,
                    Vec3::crossed_mat(&point, world.matrix()),
                    resolved,
                    accumulated,
                );
            }
        }
        false
    }
}

ComObject_Pal4GameContext!(super::Pal4GameContext);

impl Pal4GameContext {
    pub fn create(scene: ComRc<IScene>) -> ComRc<IPal4GameContext> {
        ComRc::from_object(Self {
            current_leader: Rc::new(Cell::new(0)),
            session: Rc::default(),
            scene,
            player_diameters: Cell::new([0.; 4]),
            player_local_centers: Cell::new([None; 4]),
            player_animation_rates: std::array::from_fn(|_| Rc::new(Cell::new(1.))),
            platform_rider: Rc::new(RefCell::new(None)),
            movement_rows: RefCell::new(Vec::new()),
            pending_monster_contacts: RefCell::default(),
            pending_events: RefCell::default(),
            active_events: RefCell::default(),
            ignore_static_walls: Cell::new(false),
            leap_zone_contact: Default::default(),
            leap_preview_hidden: Default::default(),
            leaps: Default::default(),
            leap_restore_origin: Cell::new(None),
            camera_collision: RefCell::new(CameraCollision::default()),
            follow_camera_collision: RefCell::new(FollowCameraCollision::default()),
            camera_tick_delta: Cell::new(None),
            field_tick_delta: Cell::new(None),
            obstacle_slow: Cell::new(None),
            floor_surface: Rc::default(),
            foot_visuals: Rc::default(),
            field_claim: RefCell::default(),
            manual_camera_locked: Cell::new(false),
        })
    }

    pub(super) fn set_manual_camera_locked(&self, locked: bool) {
        self.manual_camera_locked.set(locked);
    }

    pub(super) fn field_arena_ready(&self) -> bool {
        self.scene.visible()
    }

    pub(super) fn manual_camera_locked(&self) -> bool {
        self.manual_camera_locked.get()
    }

    pub(super) fn on_set_leader_invalidation(&self) {
        self.field_claim.borrow_mut().on_set_leader();
    }

    pub(super) fn on_lock_player_invalidation(&self) {
        self.field_claim.borrow_mut().on_lock_player();
    }

    pub(super) fn walk_suppressed_this_tick(&self) -> bool {
        self.field_claim.borrow().walk_suppressed_this_tick
    }

    pub(super) fn on_ordinary_movement_entry(&self) {
        if let Some(super::field_picker::PeekRestoreMode::Seek { yaw, pitch }) =
            self.field_claim.borrow_mut().on_ordinary_movement()
        {
            let orbit = self.camera_orbit();
            self.set_camera_orbit(yaw, pitch, orbit[2]);
        }
    }

    pub(super) fn apply_pending_peek_restore(&self) {
        let restore = self.field_claim.borrow_mut().last_peek_restore.take();
        if let Some(super::field_picker::PeekRestoreMode::ImmediateNoSeek { yaw, pitch }) = restore
        {
            let orbit = self.camera_orbit();
            self.set_camera_orbit(yaw, pitch, orbit[2]);
        }
    }

    pub(super) fn set_camera_collision(&self, collision: CameraCollision) {
        self.camera_collision.replace(collision);
    }

    pub(super) fn npc_bsp_clear(&self, a: Vec3, b: Vec3) -> bool {
        self.camera_collision.borrow().npc_bsp_clear(a, b)
    }

    pub(super) fn set_camera_occluder_enabled(&self, id: usize, enabled: bool) {
        self.camera_collision
            .borrow_mut()
            .set_occluder_enabled(id, enabled);
    }

    pub(super) fn set_camera_tick_delta(&self, dt: f32) {
        self.camera_tick_delta.set(Some(dt));
    }

    pub(super) fn camera_tick_delta(&self, fallback: f32) -> f32 {
        self.camera_tick_delta.get().unwrap_or(fallback)
    }

    pub(super) fn set_field_tick_delta(&self, advance: bool, dt: f32) {
        self.field_tick_delta.set(Some((advance, dt)));
    }

    pub(super) fn bind_field_animation(&self, slot: usize, player: &ComRc<IEntity>) {
        let armature = player
            .get_component(IArmatureComponent::uuid())
            .expect("field player must carry an armature");
        armature
            .inner::<ArmatureComponent>()
            .bind_playback_rate(self.player_animation_rates[slot].clone());
    }

    pub(super) fn set_field_gait_rate(&self, slot: usize, gait: FieldLocomotion) {
        if self.foot_visuals.borrow().exterior_control() {
            self.player_animation_rates[slot].set(if gait == FieldLocomotion::Fast {
                1.4
            } else {
                1.
            });
        }
    }

    pub(super) fn reset_field_animation_rate(&self, slot: usize) {
        if let Some(rate) = self.player_animation_rates.get(slot) {
            rate.set(1.);
        }
    }

    pub(super) fn field_tick_delta(&self, fallback: f32) -> f32 {
        match self.field_tick_delta.get() {
            Some((true, dt)) => dt,
            Some((false, _)) => 0.,
            None => fallback,
        }
    }

    pub(super) fn apply_obstacle_slow(&self, duration: f32) {
        if self.obstacle_slow.get().is_none() {
            self.obstacle_slow.set(Some(ObstacleSlow {
                duration,
                elapsed: 0.,
            }));
            self.foot_visuals
                .borrow_mut()
                .set_controller_mode_zero(true);
        }
    }

    pub(super) fn clear_obstacle_slow(&self) {
        self.obstacle_slow.set(None);
        self.foot_visuals
            .borrow_mut()
            .set_controller_mode_zero(false);
    }

    pub(super) fn scan_obstacle_slow(&self, fallback_dt: f32) -> bool {
        let Some(mut slow) = self.obstacle_slow.get() else {
            return false;
        };
        if matches!(self.field_tick_delta.get(), Some((false, _)))
            || self
                .session
                .borrow()
                .upgrade()
                .is_some_and(|session| session.borrow().camera_input_blocked())
        {
            return true;
        }
        let dt = self.field_tick_delta(fallback_dt);
        if dt.is_finite() && dt >= 0. {
            let elapsed = f64::from(slow.elapsed) + f64::from(dt);
            if elapsed >= f64::from(slow.duration) {
                self.clear_obstacle_slow();
                return false;
            }
            slow.elapsed = elapsed as f32;
            self.obstacle_slow.set(Some(slow));
        }
        true
    }

    pub(super) fn follow_camera_radius(&self, axes: &CameraAxes, desired: f32, dt: f32) -> f32 {
        let (revision, enabled) = self
            .session
            .borrow()
            .upgrade()
            .map_or((0, true), |session| {
                let session = session.borrow();
                (
                    session.camera_pose_revision(),
                    session.camera_collide_enabled(),
                )
            });
        self.follow_camera_collision.borrow_mut().update(
            &self.camera_collision.borrow(),
            axes,
            (revision, desired),
            enabled,
            dt,
        )
    }

    pub(super) fn set_player_diameters(&self, diameters: [f32; 4]) {
        self.player_diameters.set(diameters);
    }

    pub(super) fn player_diameters(&self) -> [f32; 4] {
        self.player_diameters.get()
    }

    pub(super) fn set_player_local_centers(&self, centers: [Option<Vec3>; 4]) {
        self.player_local_centers.set(centers);
    }

    pub(super) fn player_local_center(&self, leader: usize) -> Option<Vec3> {
        self.player_local_centers.get()[leader]
    }

    pub(super) fn platform_rider(&self) -> Rc<RefCell<Option<PlatformRide>>> {
        self.platform_rider.clone()
    }

    pub(super) fn take_pending_events(&self) -> Vec<String> {
        self.pending_events.take()
    }

    pub(super) fn set_active_events(&self, events: Vec<String>) {
        self.active_events.replace(events);
    }

    pub(super) fn leap_zone_contact(&self, leader: usize) -> bool {
        self.leap_zone_contact[leader].get()
    }

    pub(super) fn take_leap_preview_hide(&self, leader: usize) -> bool {
        self.leap_preview_hidden[leader].replace(false)
    }

    pub(super) fn leap_in_flight(&self, leader: usize) -> bool {
        self.leaps[leader].borrow().in_flight()
    }

    pub(super) fn leap_owns_movement(&self) -> bool {
        self.leaps[self.current_leader.get()]
            .borrow()
            .owns_movement()
    }

    pub(super) fn record_leap_launch(&self, origin: Vec3) {
        self.leap_restore_origin.set(Some(origin));
    }

    pub(super) fn reset_bound_leap(&self) -> Option<(usize, Vec3)> {
        let leader = self.current_leader.get();
        self.leaps.get(leader)?.borrow_mut().reset();
        self.leap_restore_origin
            .get()
            .map(|origin| (leader, origin))
    }

    pub(super) fn queue_movement_event(&self, function: &str) -> bool {
        let mut pending = self.pending_events.borrow_mut();
        if self
            .active_events
            .borrow()
            .iter()
            .any(|key| key.eq_ignore_ascii_case(function))
            || pending.iter().any(|key| key.eq_ignore_ascii_case(function))
        {
            return false;
        }
        pending.push(function.to_owned());
        true
    }

    pub(super) fn leap_start_support(&self, leader: usize) -> Option<ComRc<IEntity>> {
        let mut ride = self.platform_rider.borrow_mut();
        if ride.as_ref().is_some_and(|ride| ride.belongs_to(leader)) {
            ride.take().map(|ride| ride.platform().clone())
        } else {
            None
        }
    }

    pub(super) fn leap_landing(
        &self,
        leader: usize,
        from: Vec3,
        to: Vec3,
        platform: &mut Option<ComRc<IEntity>>,
        descending: bool,
    ) -> Option<Vec3> {
        let world = self.scene.collision_world();
        let world = world.inner::<CollisionWorldComponent>();
        let rise = 0.35 * self.player_diameters.get()[leader];
        if let Some(support) = ground_hit(world, to, rise, 2000.) {
            *platform = support.platform;
        }
        if descending {
            world.cast_support_segment(platform.as_ref(), &from, &to)
        } else {
            None
        }
    }

    pub(super) fn leap_needs_walls(&self, floating_support: bool, end: Vec3, height: f32) -> bool {
        let world = self.scene.collision_world();
        let world = world.inner::<CollisionWorldComponent>();
        let origin = Vec3::new(end.x, end.y + 100., end.z);
        let depth = if floating_support {
            floating_floor_hit(world, &origin).map(|(_, depth)| depth)
        } else {
            world.static_floor_depth(&origin)
        };
        !depth.is_some_and(|depth| depth <= 200. && 100. - depth <= height)
    }

    pub(super) fn leap_preview_ground(&self, end: Vec3) -> Option<Vec3> {
        let world = self.scene.collision_world();
        let world = world.inner::<CollisionWorldComponent>();
        let origin = Vec3::new(end.x, end.y + 100., end.z);
        // Unlike walking, native preview returns the first support hit.
        let depth = world
            .static_floor_depth(&origin)
            .filter(|depth| *depth <= 200.)
            .or_else(|| {
                floating_floor_hit(world, &origin)
                    .map(|(_, depth)| depth)
                    .filter(|depth| *depth <= 200.)
            })?;
        Some(Vec3::new(end.x, origin.y - depth, end.z))
    }

    pub(super) fn detach_movement_evf(&self, id: usize) {
        self.movement_rows
            .borrow_mut()
            .retain(|row| !matches!(row, MovementRow::Evf(region) if region.id == id));
    }

    pub(super) fn has_party_collision(&self, slot: usize) -> bool {
        self.movement_rows.borrow().iter().any(
            |row| matches!(row, MovementRow::Party { slot: registered, .. } if *registered == slot),
        )
    }

    pub(super) fn attach_party_collision(
        &self,
        slot: usize,
        actor: &ComRc<IEntity>,
        atomics: Vec<ActorCollisionAtomic>,
    ) {
        self.movement_rows
            .borrow_mut()
            .extend(atomics.into_iter().map(|atomic| MovementRow::Party {
                slot,
                actor: actor.clone(),
                atomic,
            }));
    }

    pub(super) fn detach_party_collision(&self, slot: usize) {
        self.movement_rows.borrow_mut().retain(|row| {
            !matches!(row, MovementRow::Party { slot: registered, .. } if *registered == slot)
        });
    }

    pub(super) fn attach_monster_collision(
        &self,
        actor: &ComRc<IEntity>,
        atomics: Vec<ActorCollisionAtomic>,
        starts_battle: bool,
    ) {
        self.movement_rows
            .borrow_mut()
            .extend(atomics.into_iter().map(|atomic| MovementRow::Monster {
                actor: actor.clone(),
                atomic,
                contacting: false,
                starts_battle,
            }));
    }

    pub(super) fn has_monster_collision(&self, actor: &ComRc<IEntity>) -> bool {
        self.movement_rows.borrow().iter().any(|row| {
            matches!(row, MovementRow::Monster { actor: owner, .. } if owner.ptr_value() == actor.ptr_value())
        })
    }

    pub(super) fn detach_monster_collision(&self, actor: &ComRc<IEntity>) {
        self.movement_rows.borrow_mut().retain(|row| {
            !matches!(row, MovementRow::Monster { actor: owner, .. } if owner.ptr_value() == actor.ptr_value())
        });
        self.pending_monster_contacts
            .borrow_mut()
            .retain(|contact| contact.actor.ptr_value() != actor.ptr_value());
    }

    pub(super) fn take_monster_contacts(&self) -> Vec<MonsterMovementContact> {
        self.pending_monster_contacts.take()
    }

    pub(super) fn admits_monster_movement_contact(&self) -> bool {
        self.session.borrow().upgrade().is_some_and(|session| {
            let session = session.borrow();
            !session.player_input_blocked()
                && !session.state().player_locked()
                && !session.has_pending_scene_load()
                && !session.has_pending_battle()
        })
    }

    pub(super) fn publish_party_collision_gates(&self, limit: f32) {
        let mut rows = self.movement_rows.borrow_mut();
        if !rows.iter().any(|row| !matches!(row, MovementRow::Evf(_))) || !self.scene.visible() {
            return;
        }
        let camera = self.scene.camera();
        let eye = camera.transform().position();
        let frustum = camera.frustum();
        let cutoff = self.scene.camera_distance_opt_enabled().then_some(limit);
        for row in rows.iter_mut() {
            if let MovementRow::Party { actor, atomic, .. }
            | MovementRow::Monster { actor, atomic, .. } = row
            {
                if actor.visible() {
                    atomic.sample_render_gates(&frustum, eye, cutoff);
                } else {
                    atomic.in_camera = false;
                }
            }
        }
    }

    pub(super) fn attach_wall_bypass(&self, id: usize, vertices: Vec<Vec3>) {
        if vertices.len() < 3 {
            log::warn!("PAL4 wall-bypass EVF polygon has fewer than three vertices");
            return;
        }
        // Native EVF polygons alternate ears from the two ends of the perimeter.
        let (mut low, mut high) = (0, vertices.len() as u32 - 1);
        let mut indices = Vec::with_capacity((vertices.len() - 2) * 3);
        while high - low > 1 {
            indices.extend([low, low + 1, high]);
            low += 1;
            if high - low > 1 {
                indices.extend([high, low, high - 1]);
                high -= 1;
            }
        }
        self.attach_movement_evf(id, MovementEvfKind::WallBypass, vertices, indices);
    }

    pub(super) fn attach_movement_evf(
        &self,
        id: usize,
        kind: MovementEvfKind,
        vertices: Vec<Vec3>,
        indices: Vec<u32>,
    ) {
        let mut geometry = RayCaster::new();
        geometry.add_mesh(vertices, indices);
        self.movement_rows
            .borrow_mut()
            .push(MovementRow::Evf(MovementEvf {
                id,
                kind,
                geometry,
                contacting: false,
            }));
    }

    #[cfg(test)]
    fn resolve_movement_evfs(
        &self,
        leader: usize,
        centers: [Vec3; 2],
        step: Vec3,
        floating_support: bool,
    ) -> Vec3 {
        self.resolve_movement_rows(
            leader,
            centers,
            step,
            floating_support,
            Some(MonsterContactOrigin {
                pos: centers[0],
                forward: None,
            }),
        )
    }

    fn resolve_movement_rows(
        &self,
        leader: usize,
        centers: [Vec3; 2],
        step: Vec3,
        floating_support: bool,
        monster_contact_origin: Option<MonsterContactOrigin>,
    ) -> Vec3 {
        let feet_ray = Vec3::new(0., -2.5 * MOVEMENT_PROBE_RADIUS, 0.);
        let mut resolved = step;
        let mut separation = [Vec3::new(0., 0., 0.); 2];
        for row in self.movement_rows.borrow_mut().iter_mut() {
            let region = match row {
                MovementRow::Evf(region) => region,
                MovementRow::Party { slot, atomic, .. } => {
                    if !floating_support
                        && *slot != leader
                        && atomic.in_camera
                        && atomic.fully_visible
                        && atomic.resolve(centers, step, &mut resolved, &mut separation)
                    {
                        return Vec3::new(0., 0., 0.);
                    }
                    continue;
                }
                MovementRow::Monster {
                    actor,
                    atomic,
                    contacting,
                    starts_battle,
                } => {
                    if !floating_support && atomic.in_camera && atomic.fully_visible {
                        let mut pending = self.pending_monster_contacts.borrow_mut();
                        if pending
                            .iter()
                            .any(|contact| contact.actor.ptr_value() == actor.ptr_value())
                        {
                            // Callback-only clumps are already retired from subsequent native scans.
                            continue;
                        }
                        let overlap = atomic.overlaps_proposed_body(centers, resolved);
                        let was_contacting = std::mem::replace(contacting, overlap);
                        if overlap
                            && !was_contacting
                            && let Some(origin) = monster_contact_origin
                            && self.admits_monster_movement_contact()
                        {
                            if !pending.last().is_some_and(|contact| contact.starts_battle) {
                                let transform = actor.transform();
                                let transform = transform.borrow();
                                pending.push(MonsterMovementContact {
                                    actor: actor.clone(),
                                    player_pos: origin.pos,
                                    player_forward: origin.forward,
                                    monster_pos: transform.position(),
                                    monster_forward: super::scene::actor_forward(
                                        transform.matrix(),
                                    ),
                                    starts_battle: *starts_battle,
                                });
                            }
                            break;
                        }
                    }
                    continue;
                }
            };
            if matches!(region.kind, MovementEvfKind::Barrier) {
                if region
                    .geometry
                    .cast_ray(&centers[0], &step)
                    .is_some_and(|t| t <= 1.)
                {
                    return Vec3::new(0., 0., 0.);
                }
                for (center, accumulated) in centers.iter().zip(&mut separation).rev() {
                    separate_movement_probe(&region.geometry, center, &mut resolved, accumulated);
                }
                continue;
            }
            if floating_support {
                continue;
            }
            let contacting = centers.iter().any(|center| {
                let end = Vec3::add(center, &resolved);
                region
                    .geometry
                    .meshes()
                    .any(|mesh| mesh.sphere_contact(&end, MOVEMENT_PROBE_RADIUS).is_some())
            }) || region
                .geometry
                .cast_ray(&centers[0], &feet_ray)
                .is_some_and(|t| t <= 1.);
            let was_contacting = std::mem::replace(&mut region.contacting, contacting);
            match &region.kind {
                MovementEvfKind::Script(function) if contacting && !was_contacting => {
                    if self.queue_movement_event(function) {
                        break;
                    }
                }
                MovementEvfKind::WallBypass if contacting || was_contacting => {
                    self.ignore_static_walls.set(contacting);
                }
                MovementEvfKind::LeapZone if contacting || was_contacting => {
                    self.leap_zone_contact[leader].set(contacting);
                    if !contacting {
                        self.leap_preview_hidden[leader].set(true);
                    }
                }
                _ => {}
            }
        }
        resolved
    }

    fn has_floating_support(&self, leader: usize) -> bool {
        self.platform_rider
            .borrow()
            .as_ref()
            .is_some_and(|ride| ride.belongs_to(leader))
    }

    pub(super) fn random_placement_support(&self, leader: usize, point: Vec3) -> Option<Vec3> {
        let diameter = *self.player_diameters.get().get(leader)?;
        if !diameter.is_finite() || diameter <= 0. {
            return None;
        }
        let world = self.scene.collision_world();
        super::platforms::placement_support(
            world.inner::<CollisionWorldComponent>(),
            self.has_floating_support(leader),
            point,
            0.35 * diameter,
            2.53 * diameter,
        )
    }

    pub(super) fn publish_random_placement(&self, player: &ComRc<IEntity>, position: Vec3) {
        let transform = player.transform();
        let published = {
            let mut transform = transform.borrow_mut();
            if actor_animation_controller(player).is_some() {
                transform.set_position(&position);
            }
            transform.position()
        };
        self.record_mechanism_minimap_position(published);
    }

    #[cfg(test)]
    pub(super) fn resolve_movement_step(&self, leader: usize, from: Vec3, step: Vec3) -> Vec3 {
        self.resolve_walk_step(leader, from, step, false, None)
    }

    pub(super) fn resolve_walk_step(
        &self,
        leader: usize,
        from: Vec3,
        step: Vec3,
        selected_zero_delta: bool,
        forward: Option<Vec3>,
    ) -> Vec3 {
        let diameter = self.player_diameters.get()[leader];
        if !diameter.is_finite() || diameter <= 0. {
            return step;
        }
        self.resolve_collision_step(
            leader,
            Some(MonsterContactOrigin { pos: from, forward }),
            movement_probe_centers(from, diameter),
            step,
            selected_zero_delta || step.norm2() != 0.,
            self.has_floating_support(leader),
        )
    }

    pub(super) fn resolve_flight_step(
        &self,
        leader: usize,
        center: Option<Vec3>,
        step: Vec3,
        static_walls: bool,
        floating_support: bool,
    ) -> Vec3 {
        let diameter = self.player_diameters.get()[leader];
        let Some(center) = center.filter(|_| diameter.is_finite() && diameter > 0.) else {
            return step;
        };
        let centers = [-0.35, 0.25]
            .map(|height| Vec3::add(&center, &Vec3::new(0., height * (diameter * 0.5), 0.)));
        self.resolve_collision_step(
            leader,
            // The native leap owner rejects the action without skipping the row's latch.
            None,
            centers,
            step,
            static_walls && step.norm2() != 0.,
            floating_support,
        )
    }

    fn resolve_collision_step(
        &self,
        leader: usize,
        monster_contact_origin: Option<MonsterContactOrigin>,
        centers: [Vec3; 2],
        mut step: Vec3,
        static_walls: bool,
        floating_support: bool,
    ) -> Vec3 {
        // The floating registry has class-0 barriers, but no static wall mesh.
        if static_walls && !floating_support && !self.ignore_static_walls.get() {
            let world = self.scene.collision_world();
            let world = world.inner::<CollisionWorldComponent>();
            let (resolved, blocked_evfs) =
                resolve_static_walls(&world.static_colliders(), centers, step);
            if blocked_evfs {
                return resolved;
            }
            step = resolved;
        }
        self.resolve_movement_rows(
            leader,
            centers,
            step,
            floating_support,
            monster_contact_origin,
        )
    }

    pub(super) fn movement_ground(&self, leader: usize, point: Vec3) -> Option<f32> {
        self.refresh_floor_support(leader, point, 0.53)
    }

    pub(super) fn submit_obstacle_force(
        &self,
        leader: usize,
        player: &ComRc<IEntity>,
        step: Vec3,
        delta: f32,
    ) {
        let transform = player.transform();
        let (from, forward) = {
            let pose = transform.borrow();
            (pose.position(), super::scene::actor_forward(pose.matrix()))
        };
        if let Some(position) = self.obstacle_destination(leader, from, step, Some(forward)) {
            transform.borrow_mut().set_position(&position);
            self.record_mechanism_minimap_position(position);
        }
        self.foot_visuals
            .borrow_mut()
            .submit_obstacle(leader, delta, &self.floor_surface.borrow());
    }

    pub(super) fn record_mechanism_minimap_position(&self, position: Vec3) {
        if let Some(session) = self.session.borrow().upgrade() {
            session.borrow().record_mechanism_minimap_position(position);
        }
    }

    fn obstacle_destination(
        &self,
        leader: usize,
        from: Vec3,
        step: Vec3,
        forward: Option<Vec3>,
    ) -> Option<Vec3> {
        let target = Vec3::add(
            &from,
            &self.resolve_walk_step(leader, from, step, false, forward),
        );
        self.movement_ground(leader, target)
            .map(|height| Vec3::new(target.x, height, target.z))
    }

    pub(super) fn refresh_script_position_surface(&self, player: usize, point: Vec3) {
        if player == self.current_leader.get() {
            self.refresh_floor_support(player, point, 2.53);
        }
    }

    fn refresh_floor_support(
        &self,
        leader: usize,
        point: Vec3,
        drop_diameters: f32,
    ) -> Option<f32> {
        let diameter = self.player_diameters.get()[leader];
        if !diameter.is_finite() || diameter <= 0. {
            return None;
        }

        let world = self.scene.collision_world();
        // Native locomotion and scripted positioning share the rise, not the drop.
        let support = ground_hit(
            world.inner::<CollisionWorldComponent>(),
            point,
            0.35 * diameter,
            drop_diameters * diameter,
        )?;
        let riding = self.has_floating_support(leader);
        if riding != support.platform.is_some()
            && ground_handoff_exceeds_limit(point.y, support.height)
        {
            return None;
        }
        self.floor_surface.borrow_mut().refresh(support.prelight);
        Some(support.height)
    }

    /// Engine-side setter for the active party leader. Called by
    /// `Pal4VmContext::set_leader`. Script reads via
    /// `IPal4GameContext::current_leader()`.
    pub fn set_current_leader(&self, leader: usize) {
        let outgoing = self.current_leader.replace(leader);
        let Some(incoming_rate) = self.player_animation_rates.get(leader) else {
            return;
        };
        let fast_configured =
            self.session.borrow().upgrade().is_some_and(|session| {
                session.borrow().field_locomotion() == FieldLocomotion::Fast
            });
        // The outgoing Fast-only cleanup is separate from the incoming controller reset.
        if fast_configured {
            self.reset_field_animation_rate(outgoing);
        }
        incoming_rate.set(1.);
    }

    pub(crate) fn leader_index(&self) -> Rc<Cell<usize>> {
        self.current_leader.clone()
    }

    pub fn set_session(&self, session: Weak<RefCell<super::session::Pal4Session>>) {
        self.foot_visuals.borrow_mut().set_session(session.clone());
        *self.session.borrow_mut() = session;
    }

    pub(super) fn camera_target_reader(&self) -> impl Fn() -> Option<Vec3> + use<> {
        let session = self.session.clone();
        move || session.borrow().upgrade()?.borrow().state().camera_target()
    }

    fn camera_orbit(&self) -> [f32; 3] {
        self.session
            .borrow()
            .upgrade()
            .map(|session| session.borrow().state().camera_orbit())
            .unwrap_or_else(super::states::persistent_state::default_camera_orbit)
    }
}

pub(super) fn field_camera_target(mut actor_position: Vec3, diameter: f32) -> Vec3 {
    actor_position.y += diameter * 0.9;
    actor_position
}

fn movement_probe_centers(from: Vec3, diameter: f32) -> [Vec3; 2] {
    [0.375, 0.625].map(|height| Vec3::add(&from, &Vec3::new(0., height * diameter, 0.)))
}

fn separate_movement_probe(
    geometry: &RayCaster,
    center: &Vec3,
    step: &mut Vec3,
    accumulated: &mut Vec3,
) {
    let end = Vec3::add(center, step);
    if let Some(point) = geometry
        .meshes()
        .find_map(|mesh| mesh.sphere_contact(&end, MOVEMENT_PROBE_RADIUS))
    {
        apply_probe_overlap(end, point, step, accumulated);
    }
}

fn apply_probe_overlap(end: Vec3, point: Vec3, step: &mut Vec3, accumulated: &mut Vec3) {
    let offset = Vec3::sub(&end, &point);
    let distance = offset.norm();
    if distance > 0. {
        *accumulated = Vec3::add(accumulated, &Vec3::scalar_mul(1. / distance, &offset));
    }
    *step = Vec3::add(
        step,
        &Vec3::scalar_mul(MOVEMENT_PROBE_RADIUS - distance, accumulated),
    );
}

fn resolve_static_walls(walls: &RayCaster, centers: [Vec3; 2], delta: Vec3) -> (Vec3, bool) {
    let radius = MOVEMENT_PROBE_RADIUS;
    let mut resolved = delta;
    let mut separation = [Vec3::new(0., 0., 0.); 2];
    let mut contacted = false;
    for wall in walls.meshes() {
        // The direct test retains the original segment even if a prior atomic pushed it.
        if wall.cast_ray(&centers[0], &delta).is_some_and(|t| t <= 1.) {
            return (Vec3::new(0., 0., 0.), true);
        }
        for (center, accumulated) in centers.iter().zip(&mut separation).rev() {
            let end = Vec3::add(center, &resolved);
            if let Some(point) = wall.sphere_contact(&end, radius) {
                apply_probe_overlap(end, point, &mut resolved, accumulated);
                contacted = true;
            }
        }
    }
    let length = resolved.norm();
    if contacted && length > 0. {
        let follow_up = Vec3::scalar_mul(1.5 * radius / length, &resolved);
        if walls
            .cast_ray(&centers[1], &follow_up)
            .is_some_and(|t| t <= 1.)
        {
            return (Vec3::new(0., 0., 0.), false);
        }
    }
    // Only the direct segment hit sets the native dispatcher's scan-stop flag.
    (resolved, false)
}

impl IPal4GameContextImpl for Pal4GameContext {
    fn camera_orbit_rotation(&self) -> f32 {
        self.camera_orbit()[0]
    }

    fn camera_orbit_height(&self) -> f32 {
        self.camera_orbit()[1]
    }

    fn camera_orbit_distance(&self) -> f32 {
        self.camera_orbit()[2]
    }

    fn set_camera_orbit(&self, rotation: f32, height: f32, distance: f32) {
        if let Some(session) = self.session.borrow().upgrade() {
            session
                .borrow_mut()
                .state_mut()
                .set_camera_orbit(rotation, height, distance);
        }
    }

    fn camera_follow_enabled(&self) -> bool {
        self.session.borrow().upgrade().map_or(true, |session| {
            session
                .borrow()
                .state()
                .camera_follows_player(self.current_leader.get())
        })
    }

    fn camera_collide_enabled(&self) -> bool {
        self.session
            .borrow()
            .upgrade()
            .map_or(true, |session| session.borrow().camera_collide_enabled())
    }

    fn set_camera_target(&self, x: f32, y: f32, z: f32) {
        if let Some(session) = self.session.borrow().upgrade() {
            let mut session = session.borrow_mut();
            let target = Vec3::new(x, y, z);
            if let Some(height) = session
                .state()
                .camera_quake()
                .and_then(|quake| quake.active_height())
            {
                super::camera_quake::apply_height(
                    self.scene.camera_mut().transform_mut(),
                    session.state_mut(),
                    target,
                    height,
                );
            } else {
                session.state_mut().set_camera_target(Some(target));
            }
            let effective_target = session.state().camera_target().unwrap_or(target);
            self.scene
                .camera_mut()
                .set_audio_listener_position(Some(effective_target));
        }
    }

    fn rotate_fixed_camera_yaw(&self, delta_degrees: f32) {
        use std::f32::consts::{FRAC_PI_4, SQRT_2, TAU};
        if self.manual_camera_locked() || !delta_degrees.is_finite() || delta_degrees == 0. {
            return;
        }
        let Some(session) = self.session.borrow().upgrade() else {
            return;
        };
        let mut session = session.borrow_mut();
        if session.player_input_blocked()
            || session.state().player_locked()
            || session
                .state()
                .camera_follows_player(self.current_leader.get())
        {
            return;
        }
        let Some(target) = session.state().camera_target() else {
            return;
        };
        let mut camera = self.scene.camera_mut();
        let transform = camera.transform_mut();
        let Some((rotated, horizontal)) =
            super::vm_context::turn_target_camera_yaw(transform, target, delta_degrees)
        else {
            return;
        };
        session.state_mut().set_camera_orbit(
            (rotated.x.atan2(rotated.z) - FRAC_PI_4).rem_euclid(TAU),
            rotated.y,
            horizontal / SQRT_2,
        );
    }

    fn menu_input_blocked(&self) -> bool {
        self.session
            .borrow()
            .upgrade()
            .is_some_and(|session| session.borrow().player_input_blocked())
    }

    fn current_leader(&self) -> std::os::raw::c_int {
        self.current_leader.get() as i32
    }

    fn field_locomotion_mode(&self) -> i32 {
        self.session
            .borrow()
            .upgrade()
            .map_or_else(super::session::FieldLocomotion::default, |session| {
                session.borrow().effective_field_locomotion()
            }) as i32
    }

    fn check_event_triggers(&self, ox: f32, oy: f32, oz: f32, mx: f32, my: f32, mz: f32) {
        let origin = Vec3::new(ox, oy, oz);
        let leader = self.current_leader.get();
        let diameter = self.player_diameters.get()[leader];
        if diameter.is_finite() && diameter > 0. {
            self.resolve_movement_rows(
                leader,
                movement_probe_centers(origin, diameter),
                Vec3::new(mx, my, mz),
                self.has_floating_support(leader),
                Some(MonsterContactOrigin {
                    pos: origin,
                    forward: None,
                }),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn actor_collision_distance_fade_uses_the_retail_diagonal_boundary() {
        use radiance::{math::Transform, scene::CoreEntity};

        let frame = CoreEntity::create("collision frame".into(), true);
        let mut atomic =
            ActorCollisionAtomic::new(RayCaster::new(), frame.clone(), Vec3::new_zeros(), 30.);
        let frustum = Frustum {
            planes: [[0.; 4]; 6],
        };
        for (x, z, fully_visible) in [
            (34.899498, -999.3908, true),
            (0., -1000., false),
            (0., -999.5, true),
        ] {
            frame.set_position(x, 0., z);
            frame.update_world_transform(&Transform::new());
            atomic.sample_render_gates(&frustum, Vec3::new_zeros(), Some(1050.));
            assert_eq!(atomic.fully_visible, fully_visible);
        }
    }

    #[test]
    fn party_collision_rows_respect_owner_and_both_render_gates() {
        use radiance::{
            math::Transform,
            scene::{CoreEntity, CoreScene},
        };
        let scene = CoreScene::create();
        let game = Pal4GameContext::create(scene.clone());
        let game = game.inner::<Pal4GameContext>();
        let actor = CoreEntity::create("party collider".into(), true);
        let frame = CoreEntity::create("body".into(), true);
        frame.set_position(0., 0., -100.);
        frame.update_world_transform(&Transform::new());
        let mut mesh = RayCaster::new();
        mesh.add_mesh(
            vec![
                Vec3::new(0., -20., -20.),
                Vec3::new(0., 20., -20.),
                Vec3::new(0., 0., 20.),
            ],
            vec![0, 1, 2],
        );
        game.attach_party_collision(
            1,
            &actor,
            vec![ActorCollisionAtomic::new(
                mesh,
                frame,
                Vec3::new_zeros(),
                30.,
            )],
        );
        let centers = [Vec3::new(-30., 0., -100.), Vec3::new(-30., 16., -100.)];
        let step = Vec3::new(60., 0., 0.);
        let resolve = |leader| game.resolve_movement_evfs(leader, centers, step, false);
        assert_eq!(resolve(0).x, 60.); // No camera classification until publication.
        game.publish_party_collision_gates(200.);
        assert_eq!(resolve(0).norm2(), 0.);
        assert_eq!(resolve(1).x, 60.);
        game.publish_party_collision_gates(140.);
        assert_eq!(resolve(0).x, 60.); // Still in camera but in the fade band.
        scene.set_camera_distance_opt_enabled(false);
        game.publish_party_collision_gates(200.);
        assert_eq!(resolve(0).x, 60.); // Disabling fade retains its published state.
        scene.set_camera_distance_opt_enabled(true);
        game.publish_party_collision_gates(200.);
        assert_eq!(resolve(0).norm2(), 0.);
        scene
            .camera_mut()
            .transform_mut()
            .set_position(&Vec3::new(0., 0., -200.));
        game.publish_party_collision_gates(200.);
        assert_eq!(resolve(0).x, 60.); // Within distance but behind camera.
        game.detach_party_collision(1);
        assert!(!game.has_party_collision(1));
        assert_eq!(resolve(0).x, 60.);
    }

    #[test]
    #[ignore = "requires original PAL4 actor models; set PAL4_ASSET_ROOT"]
    fn stock_field_collision_loads_party_and_monster_atomics() {
        use super::super::object_blend::tests::eft_fixture_loader;
        use fileformats::rwbs::read_dff;
        use radiance::{math::Transform, scene::CoreScene};

        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let actor_dir = root.join("gamedata/PALActor");
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false)
                .mount("/gamedata/PALActor", mini_fs::LocalFs::new(&actor_dir)),
        );
        let monster = loader.load_actor("m01-01-01", "401", None).unwrap();
        let atomics = loader
            .load_actor_collision_atomics(&monster, "401")
            .unwrap();
        assert_eq!(atomics.len(), 8);
        let stream_first = atomics.last().unwrap();
        // Face probe from the native model 401 atomic-0 comparison.
        let near = Vec3::new(8.4909, 0.53004, -10.789937);
        assert!(stream_first.sphere_contact(near).is_some());
        assert!(
            stream_first
                .sphere_contact(Vec3::add(&near, &Vec3::new(1234., 0., 0.)))
                .is_none()
        );
        for (model, count) in [("103", 34), ("104", 44)] {
            let scene = CoreScene::create();
            let game = Pal4GameContext::create(scene);
            let game = game.inner::<Pal4GameContext>();
            let actor = loader.load_actor("Lingsha", model, None).unwrap();
            actor.update_world_transform(&Transform::new());
            let mut atomics = loader.load_actor_collision_atomics(&actor, model).unwrap();
            assert_eq!(atomics.len(), count);
            let root_atomic = atomics.last().unwrap();
            let world = root_atomic.frame.world_transform();
            let bytes = std::fs::read(actor_dir.join(model).join(format!("{model}.dff"))).unwrap();
            let clumps = read_dff(&bytes).unwrap();
            let geometry = &clumps[0].geometries[clumps[0].atomics[0].geometry as usize];
            let vertices = geometry.morph_targets[0].vertices.as_ref().unwrap();
            let (center, normal) = geometry
                .triangles
                .iter()
                .find_map(|triangle| {
                    let [a, b, c] = triangle.index.map(|i| {
                        let p = &vertices[i as usize];
                        Vec3::crossed_mat(&Vec3::new(p.x, p.y, p.z), world.matrix())
                    });
                    let normal = Vec3::cross(&Vec3::sub(&b, &a), &Vec3::sub(&c, &a));
                    (normal.norm() > 1.).then(|| {
                        (
                            Vec3::scalar_mul(1. / 3., &Vec3::add(&a, &Vec3::add(&b, &c))),
                            Vec3::normalized(&normal),
                        )
                    })
                })
                .unwrap();
            let start = Vec3::add(&center, &Vec3::scalar_mul(2., &normal));
            let step = Vec3::scalar_mul(-4., &normal);
            for atomic in &mut atomics {
                atomic.in_camera = true;
            }
            game.attach_party_collision(1, &actor, atomics);
            assert_eq!(
                game.resolve_movement_evfs(0, [start; 2], step, false)
                    .norm2(),
                0.
            );
            assert_eq!(
                game.resolve_movement_evfs(1, [start; 2], step, false)
                    .norm2(),
                step.norm2()
            );
            game.detach_party_collision(1);
            assert_eq!(
                game.resolve_movement_evfs(0, [start; 2], step, false)
                    .norm2(),
                step.norm2()
            );
        }
    }
    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_class_five_volumes_do_not_fire_on_movement() {
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::evf::EvfFile};
        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let bytes = vfs.read_to_end("/gamedata/scenedata/M08/2/2.evf").unwrap();
        let evf = EvfFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
        let mut skipped = Vec::new();
        for event in evf.events.iter().filter(|event| event.event_class == 5) {
            assert!(!event.is_script_trigger());
            skipped.push(event.name.to_string().unwrap());
        }
        assert_eq!(skipped, ["ctrl01", "ctrl02"]);
    }

    use super::*;
    use crate::openpal4::platforms::tests::UnrenderedFactory;
    use crate::openpal4::session::Pal4Session;
    use radiance::scene::CoreScene;
    use std::rc::Rc;

    #[test]
    fn field_animation_leader_handoff_resets_incoming_and_only_fast_outgoing() {
        let context = Pal4GameContext::create(CoreScene::create());
        let host = context.inner::<Pal4GameContext>();
        let session = Rc::new(RefCell::new(Pal4Session::new()));
        host.set_session(Rc::downgrade(&session));
        host.set_field_gait_rate(0, FieldLocomotion::Fast);
        host.set_field_gait_rate(1, FieldLocomotion::Fast);

        host.set_current_leader(1);
        assert_eq!(host.player_animation_rates[0].get(), 1.4);
        assert_eq!(host.player_animation_rates[1].get(), 1.);

        session.borrow().cycle_field_locomotion();
        host.set_field_gait_rate(1, FieldLocomotion::Fast);
        host.set_current_leader(0);
        assert_eq!(host.player_animation_rates[1].get(), 1.);
        assert_eq!(host.player_animation_rates[0].get(), 1.);
    }

    fn static_wall(y_min: f32, y_max: f32) -> RayCaster {
        let mut walls = RayCaster::new();
        walls.add_mesh(
            vec![
                Vec3::new(0., y_min, -100.),
                Vec3::new(0., y_max, -100.),
                Vec3::new(0., y_max, 100.),
                Vec3::new(0., y_min, 100.),
            ],
            vec![0, 1, 2, 0, 2, 3],
        );
        walls
    }

    #[test]
    fn random_placement_publishes_xyz_and_the_matching_minimap_point() {
        use super::super::{
            actor::Pal4ActorAnimationController, comdef::IPal4ActorAnimationController,
            object_blend::tests::eft_fixture_loader,
        };
        use radiance::comdef::IComponent;

        let context = Pal4GameContext::create(CoreScene::create());
        let game = context.inner::<Pal4GameContext>();
        let session = Rc::new(RefCell::new(Pal4Session::new()));
        game.set_session(Rc::downgrade(&session));
        let actor = radiance::scene::CoreEntity::create("player".into(), true);
        let start = Vec3::new(4., 7., 13.);
        actor.transform().borrow_mut().set_position(&start);
        let position = Vec3::new(29., 65., -17.);

        game.publish_random_placement(&actor, position);
        let actual = actor.transform().borrow().position();
        assert_eq!([actual.x, actual.y, actual.z], [start.x, start.y, start.z]);
        assert_eq!(
            session.borrow().take_minimap_updates(),
            [super::super::session::MinimapUpdate::MechanismPosition {
                x: start.x,
                z: start.z,
                exploring: true,
            }]
        );

        let armature = ComRc::<IArmatureComponent>::from_object(
            ArmatureComponent::new_frame_driven(actor.clone(), Vec::new()),
        );
        let loader = eft_fixture_loader(mini_fs::MiniFs::new(false));
        let controller = Pal4ActorAnimationController::create("player".into(), loader, armature);
        actor.add_component(
            IPal4ActorAnimationController::uuid(),
            controller.query_interface::<IComponent>().unwrap(),
        );

        game.publish_random_placement(&actor, position);
        let actual = actor.transform().borrow().position();
        assert_eq!([actual.x, actual.y, actual.z], [29., 65., -17.]);
        assert_eq!(
            session.borrow().take_minimap_updates(),
            [super::super::session::MinimapUpdate::MechanismPosition {
                x: actual.x,
                z: actual.z,
                exploring: true,
            }]
        );
    }

    #[test]
    fn obstacle_submissions_do_not_combine_across_a_floor_miss() {
        let scene = CoreScene::create();
        let floor = radiance::debug::create_box_entity(Rc::new(UnrenderedFactory(false)));
        scene
            .collision_world()
            .inner::<CollisionWorldComponent>()
            .attach_static_floor(&floor);
        let context = Pal4GameContext::create(scene);
        let context = context.inner::<Pal4GameContext>();
        let session = Rc::new(RefCell::new(Pal4Session::new()));
        context.set_session(Rc::downgrade(&session));
        context.set_player_diameters([80.; 4]);
        let start = Vec3::new(0., 3., 0.);
        let suction = Vec3::new(4., 0., 0.);
        let thrust = Vec3::new(-2., 0., 0.);
        let player = radiance::scene::CoreEntity::create("leader".into(), true);
        let hook = radiance::scene::CoreEntity::create("hook_ef_bottom".into(), true);
        hook.transform()
            .borrow_mut()
            .set_position(&Vec3::new(0., 1.5, 0.))
            .rotate_axis_angle_local(&Vec3::UP, std::f32::consts::FRAC_PI_2);
        player.attach(hook);
        player
            .transform()
            .borrow_mut()
            .set_position(&start)
            .rotate_axis_angle_local(&Vec3::UP, std::f32::consts::FRAC_PI_2);
        context.foot_visuals.borrow_mut().bind_actor(0, &player);
        context
            .floor_surface
            .borrow_mut()
            .refresh(Some([u32::from_le_bytes([255, 204, 153, 255]); 3]));
        context.submit_obstacle_force(0, &player, suction, 0.1);
        assert_eq!(player.transform().borrow().position().x, start.x);
        assert!(context.foot_visuals.borrow_mut().take_pending().is_empty());
        context.submit_obstacle_force(0, &player, thrust, 0.1);
        let accepted = player.transform().borrow().position();
        assert_eq!((accepted.x, accepted.y), (-2., 3.));
        assert_eq!(
            session.borrow().take_minimap_updates(),
            [super::super::session::MinimapUpdate::MechanismPosition {
                x: -2.,
                z: 0.,
                exploring: true,
            }]
        );
        player
            .transform()
            .borrow_mut()
            .set_position(&start)
            .clear_rotation();
        let requests = context.foot_visuals.borrow_mut().take_pending();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].name, "foot_2");
        assert_eq!((requests[0].origin.x, requests[0].origin.y), (-2., 4.5));
        assert!((requests[0].rotation[0][2] - 1.).abs() < 1e-6);
        assert!(requests[0].rotation[2][2].abs() < 1e-6);
        let summed = context
            .obstacle_destination(0, start, Vec3::add(&suction, &thrust), None)
            .unwrap();
        assert_eq!(summed.x, 2.);
    }

    #[test]
    fn static_wall_cancels_direct_crossing_but_preserves_glancing_motion() {
        let walls = static_wall(0., 100.);
        let from = Vec3::new(-24., 0., 0.);
        let centers = movement_probe_centers(from, 80.);
        let (crossed, blocked) = resolve_static_walls(&walls, centers, Vec3::new(30., 0., 10.));
        assert!(blocked && crossed.norm2() == 0.);
        let (glancing, blocked) = resolve_static_walls(&walls, centers, Vec3::new(12., 0., 20.));
        assert!(!blocked && Vec3::sub(&glancing, &Vec3::new(6., 0., 20.)).norm() < 0.001);
        let (grazing, blocked) = resolve_static_walls(&walls, centers, Vec3::new(12., 0., 0.));
        assert!(!blocked);
        assert_eq!(grazing.norm2(), 0., "the follow-up ray still hits the wall");
    }

    #[test]
    fn oblique_static_wall_matches_native_displacement_and_evf_dispatch() {
        use radiance::{
            comdef::IStaticMeshComponent,
            components::mesh::{Geometry, StaticMeshComponent},
            rendering::SimpleMaterialDef,
            scene::CoreEntity,
        };

        let scene = CoreScene::create();
        let wall = CoreEntity::create("wall".into(), true);
        let mesh = Geometry::new(
            &[
                Vec3::new(0., 0., -100.),
                Vec3::new(0., 100., -100.),
                Vec3::new(0., 100., 100.),
                Vec3::new(0., 0., 100.),
            ],
            None,
            &[],
            vec![0, 1, 2, 0, 2, 3],
            SimpleMaterialDef::create2("wall", None),
        );
        wall.add_component(
            IStaticMeshComponent::uuid(),
            ComRc::from_object(StaticMeshComponent::new(
                wall.clone(),
                vec![mesh],
                Rc::new(UnrenderedFactory(false)),
            )),
        );
        scene
            .collision_world()
            .inner::<CollisionWorldComponent>()
            .attach_collider(&wall);
        let context = Pal4GameContext::create(scene);
        let game = context.inner::<Pal4GameContext>();
        game.set_player_diameters([80.; 4]);
        let from = Vec3::new(-24., 0., 0.);
        for (attempt, expected, events) in [
            (
                Vec3::new(12., 0., 20.),
                Vec3::new(6., 0., 20.),
                &["far"][..],
            ),
            (Vec3::new(30., 0., 10.), Vec3::new_zeros(), &[][..]),
            (Vec3::new(12., 0., 1.), Vec3::new_zeros(), &["near"][..]),
        ] {
            for (id, name, z) in [(0, "far", 37.), (1, "near", -17.)] {
                game.attach_movement_evf(
                    id,
                    MovementEvfKind::Script(name.into()),
                    vec![
                        Vec3::new(-24., 0., z),
                        Vec3::new(-24., 100., z),
                        Vec3::new(-12., 100., z),
                        Vec3::new(-12., 0., z),
                    ],
                    vec![0, 1, 2, 0, 2, 3],
                );
            }
            let accepted = game.resolve_movement_step(0, from, attempt);
            assert!(Vec3::sub(&accepted, &expected).norm() < 0.001);
            assert_eq!(game.take_pending_events(), events);
            game.detach_movement_evf(0);
            game.detach_movement_evf(1);
        }
    }

    #[test]
    fn static_wall_upper_probe_resolves_edge_only_contact_at_actor_scaled_height() {
        let walls = static_wall(56., 80.);
        let from = Vec3::new(-24., 0., 0.);
        let step = Vec3::new(12., 0., 20.);
        let (small_actor, contacted) =
            resolve_static_walls(&walls, movement_probe_centers(from, 40.), step);
        assert!(!contacted && Vec3::sub(&small_actor, &step).norm2() == 0.);

        let (graze, blocked) =
            resolve_static_walls(&walls, movement_probe_centers(from, 80.), step);
        assert!(!blocked && graze.x < step.x && graze.y < 0.);
        assert!((graze.z - step.z).abs() < 0.001);
        let end = Vec3::add(&from, &graze);
        assert!((Vec3::new(end.x, end.y + 50. - 56., 0.).norm() - 18.).abs() < 0.001);
    }

    #[test]
    fn static_wall_exact_plane_contact_leaves_step_and_evf_scan_intact() {
        let wall = static_wall(48., 52.);
        let from = Vec3::new(-30., 0., 0.);
        let step = Vec3::new(30., 0., 0.);
        let (resolved, blocked) =
            resolve_static_walls(&wall, movement_probe_centers(from, 80.), step);
        assert!(!blocked);
        assert_eq!(resolved.x, step.x);
    }

    #[test]
    fn static_wall_corrected_direction_rechecks_only_the_upper_probe() {
        let from = Vec3::new(0., 0., -20.);
        let step = Vec3::new(0., 0., 8.);
        for (height, blocked) in [(30., false), (50., true)] {
            let mut wall = RayCaster::new();
            wall.add_mesh(
                vec![
                    Vec3::new(-30., height - 2., 0.),
                    Vec3::new(-30., height + 2., 0.),
                    Vec3::new(30., height + 2., 0.),
                    Vec3::new(30., height - 2., 0.),
                ],
                vec![0, 1, 2, 0, 2, 3],
            );
            let (resolved, blocked_evfs) =
                resolve_static_walls(&wall, movement_probe_centers(from, 80.), step);
            assert!(!blocked_evfs);
            assert!((resolved.z - if blocked { 0. } else { 2. }).abs() < 0.001);
        }
    }

    #[test]
    fn airborne_barrier_sweep_uses_the_world_clump_center_and_radius() {
        let context = Pal4GameContext::create(CoreScene::create());
        let game = context.inner::<Pal4GameContext>();
        game.set_player_diameters([80.; 4]);
        let feet = Vec3::new(-24., 0., 0.);
        let center = Vec3::new(-20., 100., 50.);
        let step = Vec3::new(48., 0., 0.);
        for (height, z, grounded_blocked, flight_blocked) in [
            (30., 0., true, false),
            (86., 50., false, true),
            (86., 0., false, false),
            (110., 50., false, false),
        ] {
            game.attach_movement_evf(
                0,
                MovementEvfKind::Barrier,
                vec![
                    Vec3::new(0., height - 1., z - 10.),
                    Vec3::new(0., height + 1., z - 10.),
                    Vec3::new(0., height + 1., z + 10.),
                    Vec3::new(0., height - 1., z + 10.),
                ],
                vec![0, 1, 2, 0, 2, 3],
            );
            assert_eq!(
                game.resolve_movement_step(0, feet, step).x == 0.,
                grounded_blocked
            );
            for floating in [false, true] {
                assert_eq!(
                    game.resolve_flight_step(0, Some(center), step, true, floating)
                        .x
                        == 0.,
                    flight_blocked
                );
            }
            game.detach_movement_evf(0);
        }
    }

    #[test]
    fn static_wall_response_skips_evf_before_grounding() {
        let scene = CoreScene::create();
        let context = Pal4GameContext::create(scene.clone());
        let game = context.inner::<Pal4GameContext>();
        game.set_player_diameters([4.; 4]);
        let world = scene.collision_world();
        let world = world.inner::<CollisionWorldComponent>();
        game.attach_movement_evf(
            7,
            MovementEvfKind::Script("entry".into()),
            vec![
                Vec3::new(4., 0., -40.),
                Vec3::new(4., 20., -40.),
                Vec3::new(4., 20., 40.),
                Vec3::new(4., 0., 40.),
            ],
            vec![0, 1, 2, 0, 2, 3],
        );
        let from = Vec3::new(-24., 0., 0.);
        let step = Vec3::new(30., 0., 0.);
        world.attach_collider(&radiance::debug::create_box_entity(Rc::new(
            UnrenderedFactory(false),
        )));
        assert_eq!(game.resolve_movement_step(0, from, step).norm2(), 0.);
        assert!(game.take_pending_events().is_empty());

        game.resolve_movement_step(0, Vec3::new(-24., 0., 30.), step);
        assert_eq!(game.take_pending_events(), ["entry"]);
    }

    #[test]
    fn class_zero_barrier_sweeps_from_the_lower_body_probe() {
        let context = Pal4GameContext::create(CoreScene::create());
        let game = context.inner::<Pal4GameContext>();
        game.set_player_diameters([80.; 4]);
        let from = Vec3::new(-30., 0., 0.);
        let crossing = Vec3::new(60., 0., 0.);
        for (height, blocked) in [(0., false), (30., true)] {
            game.attach_movement_evf(
                0,
                MovementEvfKind::Barrier,
                vec![
                    Vec3::new(0., height - 2., -30.),
                    Vec3::new(0., height + 2., -30.),
                    Vec3::new(0., height + 2., 30.),
                    Vec3::new(0., height - 2., 30.),
                ],
                vec![0, 1, 2, 0, 2, 3],
            );
            let resolved = game.resolve_movement_step(0, from, crossing);
            assert_eq!(resolved.x, if blocked { 0. } else { crossing.x });
            game.detach_movement_evf(0);
        }
    }

    #[test]
    fn class_zero_barrier_separates_the_upper_probe_first() {
        let context = Pal4GameContext::create(CoreScene::create());
        let game = context.inner::<Pal4GameContext>();
        game.set_player_diameters([80.; 4]);
        game.attach_movement_evf(
            0,
            MovementEvfKind::Barrier,
            vec![
                Vec3::new(0., 29., -4.),
                Vec3::new(0., 31., -4.),
                Vec3::new(0., 31., -2.),
                Vec3::new(0., 29., -2.),
                Vec3::new(-20., 49., 0.),
                Vec3::new(-20., 51., 0.),
                Vec3::new(-12., 51., 0.),
                Vec3::new(-12., 49., 0.),
            ],
            vec![0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7],
        );
        let from = Vec3::new(-24., 0., -3.);
        let step = Vec3::new(8., 0., 0.);
        let resolved = game.resolve_movement_step(0, from, step);
        assert!((resolved.x - step.x).abs() < 0.001);
        assert!((resolved.z + 15.).abs() < 0.001);
    }

    #[test]
    fn barrier_and_script_evfs_run_in_registration_order() {
        let context = Pal4GameContext::create(CoreScene::create());
        let game = context.inner::<Pal4GameContext>();
        game.set_player_diameters([80.; 4]);
        let attach = |id, kind| {
            game.attach_movement_evf(
                id,
                kind,
                vec![
                    Vec3::new(0., -10., -100.),
                    Vec3::new(0., 100., -100.),
                    Vec3::new(0., 100., 100.),
                    Vec3::new(0., -10., 100.),
                ],
                vec![0, 1, 2, 0, 2, 3],
            );
        };
        attach(0, MovementEvfKind::Barrier);
        attach(1, MovementEvfKind::Script("entry".into()));
        let from = Vec3::new(-24., 0., 0.);
        let crossing = Vec3::new(28., 0., 0.);
        assert_eq!(game.resolve_movement_step(0, from, crossing).norm2(), 0.);
        assert!(game.take_pending_events().is_empty());
        let slide = game.resolve_movement_step(0, from, Vec3::new(12., 0., 20.));
        assert!((slide.x - 6.).abs() < 0.001 && slide.z == 20.);

        game.detach_movement_evf(0);
        attach(0, MovementEvfKind::Barrier);
        assert_eq!(game.resolve_movement_step(0, from, crossing).x, crossing.x);
        assert_eq!(game.take_pending_events(), ["entry"]);
        assert_eq!(game.resolve_movement_step(0, from, crossing).norm2(), 0.);
        assert!(game.take_pending_events().is_empty());
    }

    #[test]
    fn duplicate_scene_key_does_not_stop_later_evf_and_still_latches_contact() {
        let context = Pal4GameContext::create(CoreScene::create());
        let game = context.inner::<Pal4GameContext>();
        game.set_player_diameters([80.; 4]);
        for (i, function) in ["active", "other"].into_iter().enumerate() {
            game.attach_movement_evf(
                i,
                MovementEvfKind::Script(function.into()),
                vec![
                    Vec3::new(0., -10., -100.),
                    Vec3::new(0., 100., -100.),
                    Vec3::new(0., 100., 100.),
                    Vec3::new(0., -10., 100.),
                ],
                vec![0, 1, 2, 0, 2, 3],
            );
        }
        let outside = Vec3::new(-40., 0., 0.);
        let crossing = Vec3::new(40., 0., 0.);
        game.set_active_events(vec!["ACTIVE".into()]);
        game.resolve_movement_step(0, outside, crossing);
        assert_eq!(game.take_pending_events(), ["other"]);
        game.set_active_events(vec![]);
        game.resolve_movement_step(0, outside, crossing);
        assert!(game.take_pending_events().is_empty());
        game.resolve_movement_step(0, outside, Vec3::new(0., 0., 0.));
        game.resolve_movement_step(0, outside, crossing);
        assert_eq!(game.take_pending_events(), ["active"]);
    }

    #[test]
    fn wall_bypass_evf_uses_current_lower_probe_and_changes_the_next_wall_step() {
        let scene = CoreScene::create();
        let context = Pal4GameContext::create(scene.clone());
        let game = context.inner::<Pal4GameContext>();
        let world = scene.collision_world();
        let world = world.inner::<CollisionWorldComponent>();
        let wall = radiance::debug::create_box_entity(Rc::new(UnrenderedFactory(false)));
        wall.transform()
            .borrow_mut()
            .scale_local(&Vec3::new(1., 30., 20.));
        world.attach_collider(&wall);
        game.attach_wall_bypass(
            0,
            vec![
                Vec3::new(-40., 0.1, -3.),
                Vec3::new(40., 0.1, -3.),
                Vec3::new(40., 0.1, 3.),
                Vec3::new(-40., 0.1, 3.),
            ],
        );
        let from = Vec3::new(-30., 0., 0.);
        let cross = Vec3::new(60., 0., 0.);
        let leave = Vec3::new(0., 0., 25.);
        let outside = Vec3::add(&from, &leave);
        game.set_player_diameters([128.; 4]);
        game.resolve_movement_step(0, from, leave);
        assert_eq!(game.resolve_movement_step(0, outside, cross).norm2(), 0.);

        game.set_player_diameters([80.; 4]);
        assert_eq!(game.resolve_movement_step(0, from, cross).norm2(), 0.);
        // The earlier wall hit prevented the EVF from entering. A clear
        // step off the polygon still enters via the pre-step vertical ray.
        assert_eq!(game.resolve_movement_step(0, from, leave).z, leave.z);
        assert_eq!(game.resolve_movement_step(0, outside, cross).x, cross.x);
        assert_eq!(game.resolve_movement_step(0, from, cross).norm2(), 0.);

        let near = Vec3::new(-24., 0., 0.);
        let graze = Vec3::new(12., 0., 0.);
        assert_eq!(game.resolve_movement_step(0, near, graze).norm2(), 0.);
        assert!(game.ignore_static_walls.get());
        game.detach_movement_evf(0);
        game.resolve_movement_step(0, outside, leave);
        assert!(game.ignore_static_walls.get());
    }

    #[test]
    fn camera_orbit_bridge_shares_preset_and_controller_adjustments() {
        let session = Rc::new(RefCell::new(Pal4Session::new()));
        let context = Pal4GameContext::create(CoreScene::create());
        context
            .inner::<Pal4GameContext>()
            .set_session(Rc::downgrade(&session));
        session.borrow_mut().state_mut().set_camera_mode(5);
        let expected = session.borrow().state().camera_orbit();
        assert_eq!(context.camera_orbit_rotation(), expected[0]);
        assert_eq!(context.camera_orbit_height(), expected[1]);
        assert_eq!(context.camera_orbit_distance(), expected[2]);
        context.set_camera_orbit(0.8, 35., 200.);
        assert_eq!(session.borrow().state().camera_orbit(), [0.8, 35., 200.]);
        let replacement = Pal4GameContext::create(CoreScene::create());
        replacement
            .inner::<Pal4GameContext>()
            .set_session(Rc::downgrade(&session));
        assert_eq!(replacement.camera_orbit_rotation(), 0.8);
        assert_eq!(replacement.camera_orbit_height(), 35.);
        context.set_camera_orbit(f32::NAN, 0., 0.);
        assert_eq!(replacement.camera_orbit_distance(), 200.);
    }

    #[test]
    fn fixed_camera_yaw_preserves_known_pivot_and_current_pose_across_save() {
        use radiance::math::Transform;
        let session = Rc::new(RefCell::new(Pal4Session::new()));
        let scene = CoreScene::create();
        let context = Pal4GameContext::create(scene.clone());
        context
            .inner::<Pal4GameContext>()
            .set_session(Rc::downgrade(&session));
        let target = Vec3::new(10., 20., 30.);
        scene
            .camera_mut()
            .transform_mut()
            .set_position(&Vec3::new(110., 70., 30.))
            .look_at(&target);
        {
            let mut session = session.borrow_mut();
            session.state_mut().set_player_locked(false);
            session.state_mut().set_camera_auto_seek(false);
            session.state_mut().set_camera_mode(5);
        }
        context.set_camera_target(target.x, target.y, target.z);
        context.rotate_fixed_camera_yaw(90.);
        let transform = scene.camera().transform().clone();
        assert!(Vec3::sub(&transform.position(), &Vec3::new(10., 70., -70.)).norm() < 0.001);
        assert!(super::super::vm_context::camera_faces_target(
            &transform, target
        ));
        let orbit = session.borrow().state().camera_orbit();
        assert!((orbit[1] - 50.).abs() < 0.001);
        assert!((orbit[2] - 100. / std::f32::consts::SQRT_2).abs() < 0.001);
        assert!(!context.camera_follow_enabled());
        assert_eq!(session.borrow().state().camera_mode(), Some(5));

        session
            .borrow_mut()
            .state_mut()
            .set_camera(Some(transform.clone()));
        let saved = serde_json::to_string(session.borrow().state()).unwrap();
        let state = serde_json::from_str(&saved).unwrap();
        let snapshot = session.borrow_mut().restore_saved_state(state);
        assert!(Vec3::sub(&snapshot.camera_target.unwrap(), &target).norm() < Transform::EPS);
        let replacement_scene = CoreScene::create();
        replacement_scene
            .camera_mut()
            .transform_mut()
            .set_matrix(*snapshot.camera.unwrap().matrix());
        let replacement = Pal4GameContext::create(replacement_scene.clone());
        replacement
            .inner::<Pal4GameContext>()
            .set_session(Rc::downgrade(&session));
        replacement.rotate_fixed_camera_yaw(-90.);
        assert!(
            Vec3::sub(
                &replacement_scene.camera().transform().position(),
                &Vec3::new(110., 70., 30.)
            )
            .norm()
                < 0.001
        );
    }

    #[test]
    fn fixed_camera_yaw_preserves_retail_euler_pitch_and_roll() {
        use radiance::math::Mat44;

        let session = Rc::new(RefCell::new(Pal4Session::new()));
        let scene = CoreScene::create();
        let context = Pal4GameContext::create(scene.clone());
        context
            .inner::<Pal4GameContext>()
            .set_session(Rc::downgrade(&session));
        {
            let mut session = session.borrow_mut();
            session.state_mut().set_player_locked(false);
            session.state_mut().set_camera_auto_seek(false);
            session
                .state_mut()
                .set_camera_target(Some(Vec3::new(10., 20., 30.)));
        }
        let mut matrix = Mat44::new_identity();
        for (row, values) in [
            [0.6123725, -0.7178434, 0.3312111, 188.19154],
            [0.3535534, 0.6233909, 0.6974122, 395.20776],
            [-0.7071067, -0.3099752, 0.6355434, 371.92236],
        ]
        .into_iter()
        .enumerate()
        {
            for (col, value) in values.into_iter().enumerate() {
                matrix[row][col] = value;
            }
        }
        scene.camera_mut().transform_mut().set_matrix(matrix);

        context.rotate_fixed_camera_yaw(25.);

        let camera = scene.camera();
        let matrix = camera.transform().matrix();
        for (row, expected) in [
            [0.2961980, -0.8061424, 0.5122510, 285.59100],
            [0.1710100, 0.5724114, 0.8019356, 451.44135],
            [-0.9396927, -0.1499317, 0.3074056, 195.38419],
        ]
        .into_iter()
        .enumerate()
        {
            for (col, value) in expected.into_iter().enumerate() {
                let tolerance = if col == 3 { 0.001 } else { 1e-5 };
                assert!((matrix[row][col] - value).abs() < tolerance, "{row}, {col}");
            }
        }
    }

    #[test]
    fn fixed_camera_yaw_rejects_unknown_invalid_and_input_owned_views() {
        use radiance::math::Transform;
        let session = Rc::new(RefCell::new(Pal4Session::new()));
        let scene = CoreScene::create();
        let context = Pal4GameContext::create(scene.clone());
        context
            .inner::<Pal4GameContext>()
            .set_session(Rc::downgrade(&session));
        let target = Vec3::new(10., 20., 30.);
        let mut initial = Transform::new();
        initial
            .set_position(&Vec3::new(110., 70., 30.))
            .look_at(&target);
        let input = Rc::new(Cell::new(false));
        session.borrow().bind_camera_input(&input);
        for case in 0..8 {
            scene
                .camera_mut()
                .transform_mut()
                .set_matrix(*initial.matrix());
            {
                let mut session = session.borrow_mut();
                session.state_mut().set_player_locked(case == 3);
                session.state_mut().set_camera_auto_seek(case == 4);
                session.state_mut().set_camera_target(Some(target));
                if case == 5 {
                    session.set_dialog_open(true);
                }
                if case == 0 {
                    session.state_mut().set_camera_target(None);
                } else if case == 1 {
                    session
                        .state_mut()
                        .set_camera_target(Some(Vec3::new(1., 2., 3.)));
                }
            }
            if case == 2 {
                let mut matrix = *initial.matrix();
                matrix[0][0] *= 2.;
                matrix[2][0] *= 2.;
                scene.camera_mut().transform_mut().set_matrix(matrix);
            }
            input.set(case == 6);
            let before = *scene.camera().transform().matrix();
            let orbit = session.borrow().state().camera_orbit();
            context.rotate_fixed_camera_yaw(if case == 7 { f32::NAN } else { 20. });
            let after = *scene.camera().transform().matrix();
            assert!(
                (0..4).all(|row| (0..4).all(|column| before[row][column] == after[row][column])),
                "{case}"
            );
            assert_eq!(session.borrow().state().camera_orbit(), orbit, "{case}");
            if case == 5 {
                session.borrow().set_dialog_open(false);
                session.borrow().advance_menu_input_frame();
                session.borrow().advance_menu_input_frame();
            }
        }
        input.set(false);
        context.set_camera_target(f32::NAN, 1., 2.);
        assert!(
            Vec3::sub(&session.borrow().state().camera_target().unwrap(), &target).norm()
                < Transform::EPS
        );
    }

    #[test]
    fn camera_follow_reads_bound_session_for_the_selected_controller_player() {
        let session = Rc::new(RefCell::new(Pal4Session::new()));
        let context = Pal4GameContext::create(CoreScene::create());
        let host = context.inner::<Pal4GameContext>();
        host.set_session(Rc::downgrade(&session));
        session.borrow_mut().state_mut().set_camera_auto_seek(false);
        assert!(!context.camera_follow_enabled());
        assert!(!context.menu_input_blocked());
        session.borrow_mut().state_mut().set_leader(2);
        session.borrow_mut().state_mut().set_camera_auto_seek(true);
        assert!(!context.camera_follow_enabled());
        host.set_current_leader(2);
        assert!(context.camera_follow_enabled());
        host.set_current_leader(1);
        assert!(!context.camera_follow_enabled());
        assert!(!context.menu_input_blocked());
    }
}
