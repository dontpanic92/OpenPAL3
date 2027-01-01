use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use crosscom::ComRc;
use radiance::comdef::{
    IArmatureComponent, IArmatureComponentExt, IEntity, IEntityExt, IHAnimBoneComponent, ISceneExt,
};
use radiance::components::mesh::skinned_mesh::{ArmatureComponent, HAnimBoneComponent};
use radiance::input::Key;
use radiance::math::{Mat44, Quaternion, Transform, Vec3};
use shared::GameType;
use shared::loaders::anm::load_anm;
use shared::openpal5::asset_loader::AssetLoader;
use shared::openpal5::ground::{ActorContacts, ActorFootprint};

use super::{
    CameraMode, EquippedTitles, Interactable, Npc, Pal5ScriptContext, camera::CameraPullDirection,
};

const IDLE: i32 = 200;
const WALK: i32 = 201;
const RUN: i32 = 202;
const WALK_BACK: i32 = 251;
const NPC_TURN_RATE: f32 = 270.0 * std::f32::consts::PI / 180.0;
const NPC_PATROL_SPEED: f32 = 30.0;
const NPC_DEFAULT_FOLLOW_DIST: f32 = 40.0;
const NPC_FOLLOW_HYSTERESIS: f32 = 10.0;
const ACTOR_WALK_SPEED: f32 = 40.0;
const PAL5_PLAYER_RUN_SPEED: f32 = 100.0;
const PAL5Q_PLAYER_RUN_SPEED: f32 = 120.0;
const PLAYER_SPEED_SCALE_MAX: f32 = 3.0;
const HEAD_BONE_ID: u32 = 115;

enum NpcPlacement {
    Ground,
    Explicit(f32),
    Monster,
}

#[derive(Clone, Copy)]
pub(super) struct NpcMove {
    pub(super) target: Vec3,
    speed: f32,
    grounded: Option<NpcGroundedMove>,
}

#[derive(Clone, Copy)]
struct NpcGroundedMove {
    clip: i32,
    step: ScriptedGroundMove,
}

#[derive(Default)]
pub(super) struct NpcMoveAnchors {
    walk: [f32; 3],
    run: [f32; 3],
}

#[derive(Clone, Copy, Default)]
pub(super) struct ScriptedGroundMove {
    side_preference: bool,
    stalled_for: f32,
}

#[derive(Clone, Copy, Default)]
pub(super) struct PlayerScriptedMove {
    ground: ScriptedGroundMove,
    backward_rate: Option<f32>,
    title_scale: Option<f32>,
}

#[derive(Default)]
pub(super) struct Pal5FieldActors {
    by_role: HashMap<i32, Pal5FieldActor>,
    active_order: Vec<i32>,
}

struct Pal5FieldActor {
    active: bool,
    position: Vec3,
    speed_scale: f32,
    move_mode: i32,
    movement: Option<(Vec3, PlayerScriptedMove)>,
    animation: Option<i32>,
}

impl Pal5FieldActors {
    fn enter(&mut self, role: i32, position: Vec3, allow_create: bool) -> bool {
        if let Some(actor) = self.by_role.get_mut(&role) {
            if actor.active {
                return false;
            }
            actor.active = true;
            actor.position = position;
        } else if allow_create {
            self.by_role.insert(
                role,
                Pal5FieldActor {
                    active: true,
                    position,
                    speed_scale: 1.0,
                    move_mode: 1,
                    movement: None,
                    animation: None,
                },
            );
        } else {
            return false;
        }
        self.active_order.push(role);
        true
    }

    fn active(&self, role: i32) -> Option<&Pal5FieldActor> {
        self.by_role.get(&role).filter(|actor| actor.active)
    }

    fn active_mut(&mut self, role: i32) -> Option<&mut Pal5FieldActor> {
        self.by_role.get_mut(&role).filter(|actor| actor.active)
    }

    fn remove_from_field(&mut self, role: i32) -> bool {
        let Some(actor) = self.active_mut(role) else {
            return false;
        };
        actor.active = false;
        self.active_order.retain(|&id| id != role);
        true
    }

    fn move_back_to(&mut self, role: i32, target: Vec3) -> bool {
        let Some(actor) = self.active_mut(role) else {
            return false;
        };
        actor.movement = Some((
            target,
            PlayerScriptedMove::backward(GameType::PAL5, actor.speed_scale),
        ));
        true
    }
}

fn face_party_entity(entity: &ComRc<IEntity>, facing: Vec3) {
    if facing.x != 0.0 || facing.z != 0.0 {
        let pos = entity.transform().borrow().position();
        entity
            .transform()
            .borrow_mut()
            .look_at(&actor_look_target(&pos, &facing));
    }
}

impl Pal5FieldActor {
    fn advance_movement(
        &mut self,
        dt: f32,
        resolve_step: impl FnOnce(Vec3, [f32; 2], &mut bool) -> Option<Vec3>,
        arrival_height: impl FnOnce(Vec3, Vec3) -> f32,
    ) -> Option<(Vec3, i32)> {
        let (target, movement) = self.movement.as_mut()?;
        let delta = Vec3::sub(target, &self.position);
        let distance = delta.x.hypot(delta.z);
        if distance <= 1.0 {
            self.position = Vec3::new(target.x, arrival_height(*target, self.position), target.z);
            self.movement = None;
            return Some((Vec3::new_zeros(), IDLE));
        }
        let (rate, clip, facing) = movement.locomotion(
            GameType::PAL5,
            player_is_walk_mode(self.move_mode),
            self.speed_scale,
            delta,
        );
        let step = rate * dt;
        if step <= 0.0 {
            return None;
        }
        let fraction = (step / distance).min(1.0);
        if let Some(position) = resolve_step(
            self.position,
            [delta.x * fraction, delta.z * fraction],
            &mut movement.ground.side_preference,
        ) {
            self.position = position;
            Some((facing, clip))
        } else {
            self.movement = None;
            Some((facing, IDLE))
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct ActorCarrier {
    handle: i32,
    offset: Vec3,
}

impl ActorCarrier {
    fn capture_offset(handle: i32, player_pos: Vec3, npcs: &HashMap<i32, Npc>) -> Option<Self> {
        let carrier_pos = npcs.get(&handle)?.entity.transform().borrow().position();
        Some(Self {
            handle,
            offset: Vec3::sub(&player_pos, &carrier_pos),
        })
    }

    fn update_npc_carriers(npcs: &mut HashMap<i32, Npc>, order: &[i32]) {
        for handle in order {
            let Some(carrier) = npcs.get(handle).and_then(|npc| npc.carrier) else {
                continue;
            };
            let position = carrier.rider_position(npcs);
            if let Some(npc) = npcs.get_mut(handle) {
                if let Some(position) = position {
                    npc.entity.transform().borrow_mut().set_position(&position);
                } else {
                    npc.carrier = None;
                }
            }
        }
    }

    fn rider_position(&self, npcs: &HashMap<i32, Npc>) -> Option<Vec3> {
        let carrier_pos = npcs
            .get(&self.handle)?
            .entity
            .transform()
            .borrow()
            .position();
        Some(Vec3::add(&carrier_pos, &self.offset))
    }
}

impl PlayerScriptedMove {
    fn backward(game: GameType, scale: f32) -> Self {
        Self {
            backward_rate: Some(player_locomotion_base(game, false) * scale),
            ..Self::default()
        }
    }

    fn locomotion(self, game: GameType, walk: bool, scale: f32, delta: Vec3) -> (f32, i32, Vec3) {
        match self.backward_rate {
            Some(rate) => (rate, WALK_BACK, Vec3::new(-delta.x, 0.0, -delta.z)),
            None => (
                player_locomotion_base(game, walk)
                    * self
                        .title_scale
                        .unwrap_or_else(|| clamp_player_speed_scale(scale)),
                player_locomotion_anim(walk),
                delta,
            ),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum BlockedScriptedStep {
    Retry,
    Cancel,
    Arrive,
}

impl ScriptedGroundMove {
    fn on_blocked(&mut self, player: bool, delta_sec: f32) -> BlockedScriptedStep {
        if player {
            return BlockedScriptedStep::Cancel;
        }
        if self.stall_timed_out(delta_sec) {
            BlockedScriptedStep::Arrive
        } else {
            BlockedScriptedStep::Retry
        }
    }

    fn stall_timed_out(&mut self, delta_sec: f32) -> bool {
        self.stalled_for += delta_sec;
        self.stalled_for >= 3.0
    }

    fn accepted_step_times_out(
        &mut self,
        anchor: &mut [f32; 3],
        position: Vec3,
        delta_sec: f32,
    ) -> bool {
        if Vec3::sub(&position, &(*anchor).into()).norm() < 1.0 {
            self.stall_timed_out(delta_sec)
        } else {
            *anchor = [position.x, position.y, position.z];
            self.stalled_for = 0.0;
            false
        }
    }
}

impl NpcGroundedMove {
    fn accepted_step_times_out(
        &mut self,
        anchors: &mut NpcMoveAnchors,
        position: Vec3,
        delta_sec: f32,
    ) -> bool {
        let anchor = if self.clip == RUN {
            &mut anchors.run
        } else {
            &mut anchors.walk
        };
        self.step
            .accepted_step_times_out(anchor, position, delta_sec)
    }
}

impl NpcMove {
    fn locomotion(target: Vec3, game: GameType, clip: i32, scale: f32) -> Self {
        Self {
            target,
            speed: player_locomotion_speed(game, clip == WALK, scale),
            grounded: Some(NpcGroundedMove {
                clip,
                step: ScriptedGroundMove::default(),
            }),
        }
    }

    fn is_backward(self) -> bool {
        self.grounded
            .is_some_and(|grounded| grounded.clip == WALK_BACK)
    }

    fn backward_facing(self, current: Vec3) -> Option<(f32, f32)> {
        let dx = current.x - self.target.x;
        let dz = current.z - self.target.z;
        (self.is_backward() && dx.hypot(dz) > 1.0).then_some((dx, dz))
    }

    fn step_distance(self, delta_sec: f32) -> f32 {
        self.speed * delta_sec
    }
}

fn float_to_step(current: Vec3, target: Vec3, step: f32) -> Option<Vec3> {
    let delta = Vec3::sub(&target, &current);
    let distance = delta.norm();
    if distance <= 1.0 {
        return None;
    }
    let mut next = Vec3::add(
        &current,
        &Vec3::scalar_mul(step.min(distance) / distance, &delta),
    );
    if delta.y.abs() <= 1.0 {
        next.y = current.y;
    }
    Some(next)
}

pub(super) struct HeadTurn {
    bone: ComRc<IHAnimBoneComponent>,
    angles: [f32; 2],
    target: [f32; 2],
    speed: f32,
}

impl HeadTurn {
    fn update(&mut self, dt: f32) {
        let [pitch, yaw] = self.angles;
        let delta = [self.target[0] - pitch, self.target[1] - yaw];
        let distance = delta[0].hypot(delta[1]);
        if distance == 0.0 {
            return;
        }
        let step = if self.speed > 0.0 && distance >= 0.1 {
            (dt * self.speed / distance).min(1.0)
        } else {
            1.0
        };
        self.angles = if step == 1.0 {
            self.target
        } else {
            [pitch + delta[0] * step, yaw + delta[1] * step]
        };
        let pitch = Quaternion::from_axis_angle(&Vec3::EAST, self.angles[0].to_radians())
            .to_rotate_matrix();
        let yaw_axis = Vec3::crossed_mat(&Vec3::UP, &pitch);
        let yaw =
            Quaternion::from_axis_angle(&yaw_axis, self.angles[1].to_radians()).to_rotate_matrix();
        self.bone
            .inner::<HAnimBoneComponent>()
            .set_local_rotation_offset(Some(Mat44::multiplied(&pitch, &yaw)));
    }
}

#[derive(Default)]
pub(super) struct NpcPatrol {
    points: Vec<[f32; 3]>,
    last_arrived: usize,
    next: usize,
    wait: f32,
    side_pref: bool,
    mode: PatrolMode,
    paused: bool,
    resume_pending: bool,
}

#[derive(Clone, Copy, Default)]
enum PatrolMode {
    #[default]
    Loop,
    Ascending,
    Descending,
    Once,
}

enum PatrolStep {
    Hold,
    Arrive(f32, f32, bool),
    Move(f32, f32, f32, f32, f32),
}

impl NpcPatrol {
    fn set_paused(&mut self, paused: bool) -> bool {
        let stopped = paused && !self.paused && !self.resume_pending && self.points.len() >= 2;
        if self.paused && !paused {
            self.resume_pending = true;
        }
        self.paused = paused;
        stopped
    }

    fn advance(&mut self, pos: Vec3, dt: f32, speed: f32) -> Option<PatrolStep> {
        let count = self.points.len();
        let ping_pong = matches!(self.mode, PatrolMode::Ascending | PatrolMode::Descending);
        if self.paused || count < 2 {
            return None;
        }
        if self.resume_pending {
            self.resume_pending = false;
            self.wait = 0.0;
        }
        if self.wait > 0.001 {
            self.wait -= dt;
            return Some(PatrolStep::Hold);
        }
        let [x, z, dwell] = self.points[self.next];
        let (dx, dz) = (x - pos.x, z - pos.z);
        let distance = dx.hypot(dz);
        if distance <= 1. {
            let arrived = self.next;
            if matches!(self.mode, PatrolMode::Once) && arrived + 1 == count {
                self.points.clear();
                self.last_arrived = 0;
                self.next = 0;
                self.wait = 0.;
                self.paused = true;
                return Some(PatrolStep::Arrive(x, z, true));
            }
            // Retail reads the saved waypoint's dwell before publishing the new arrival.
            self.wait = if ping_pong {
                self.points[self.last_arrived][2]
            } else {
                dwell
            };
            self.last_arrived = arrived;
            self.next = match self.mode {
                PatrolMode::Ascending if arrived + 1 == count => {
                    self.mode = PatrolMode::Descending;
                    self.wait = self.wait.max(1.0);
                    count - 2
                }
                PatrolMode::Descending if arrived == 0 => {
                    self.mode = PatrolMode::Ascending;
                    self.wait = self.wait.max(1.0);
                    1
                }
                PatrolMode::Descending => arrived - 1,
                _ => (arrived + 1) % count,
            };
            return Some(PatrolStep::Arrive(x, z, self.wait > 0.));
        }
        let step_dist = (dt * speed).min(distance);
        let fraction = step_dist / distance;
        Some(PatrolStep::Move(
            pos.x + dx * fraction,
            pos.z + dz * fraction,
            dx,
            dz,
            step_dist,
        ))
    }
}

impl Npc {
    fn snap_scripted_move(&mut self, target: Vec3, face_destination: bool) {
        if face_destination {
            let current = self.entity.transform().borrow().position();
            set_npc_facing(self, target.x - current.x, target.z - current.z);
        }
        self.move_target = None;
        self.entity.transform().borrow_mut().set_position(&target);
    }

    fn start_scripted_move(&mut self, movement: NpcMove) -> i32 {
        self.turn_target = None;
        self.follow = None;
        self.wander.task = None;
        let clip = match movement.grounded {
            Some(grounded) => {
                if !movement.is_backward() {
                    let current = self.entity.transform().borrow().position();
                    set_npc_facing(
                        self,
                        movement.target.x - current.x,
                        movement.target.z - current.z,
                    );
                }
                grounded.clip
            }
            None => RUN,
        };
        match clip {
            WALK => self.move_mode = 0,
            RUN => self.move_mode = 1,
            _ => {}
        }
        self.move_target = Some(movement);
        clip
    }

    fn advance_float_move(
        &mut self,
        current: Vec3,
        target: Vec3,
        step: f32,
        game: GameType,
        authored_idle: impl FnOnce() -> Option<i32>,
    ) -> Option<i32> {
        if let Some(next) = float_to_step(current, target, step) {
            self.entity.transform().borrow_mut().set_position(&next);
            return None;
        }
        self.entity.transform().borrow_mut().set_position(&target);
        self.move_target = None;
        // PAL5 releases the task directly; Prequel calls Actor::Stop before releasing it.
        (game == GameType::PAL5Q).then(|| authored_idle().filter(|&clip| clip != 0).unwrap_or(IDLE))
    }

    fn stop_motion(&mut self) {
        self.move_target = None;
        self.turn_target = None;
        self.follow = None;
        self.wander.task = None;
        if let Some(patrol) = &mut self.patrol {
            patrol.resume_pending = true;
        }
    }

    fn advance_patrol(&mut self, dt: f32) -> Option<PatrolStep> {
        let patrol = self.patrol.as_mut()?;
        if self.wander.task.is_some()
            || self.move_target.is_some()
            || (patrol.resume_pending && (self.turn_target.is_some() || self.follow.is_some()))
        {
            return None;
        }
        let pos = self.entity.transform().borrow().position();
        patrol.advance(pos, dt, NPC_PATROL_SPEED)
    }

    fn set_move_space(&mut self, radius: f32) {
        self.wander.radius = radius;
        self.wander.rejected = false;
        if let Some(patrol) = &mut self.patrol {
            patrol.points.clear();
            patrol.next = 0;
            patrol.last_arrived = 0;
        }
    }

    fn try_start_wander(
        &mut self,
        mut height: impl FnMut(f32, f32, f32) -> Option<f32>,
        mut draw: impl FnMut() -> u32,
    ) -> Result<bool, usize> {
        if self.wander.radius <= 0.1
            || self.wander.task.is_some()
            || self.wander.rejected
            || self.move_target.is_some()
            || self.turn_target.is_some()
            || self.follow.is_some()
        {
            return Ok(false);
        }
        match NpcWanderTask::start(
            self.wander.origin,
            self.wander.radius,
            self.speed_scale,
            &mut height,
            &mut draw,
        ) {
            Ok(task) => {
                self.wander.task = Some(task);
                Ok(true)
            }
            Err(count) => {
                self.wander.rejected = true;
                Err(count)
            }
        }
    }
}

pub(super) struct NpcWander {
    origin: Vec3,
    radius: f32,
    rejected: bool,
    task: Option<NpcWanderTask>,
    anchor: [f32; 3],
}

impl NpcWander {
    pub(super) fn new(origin: Vec3) -> Self {
        Self {
            origin,
            radius: 0.0,
            rejected: false,
            task: None,
            anchor: [0.0; 3],
        }
    }
}

struct NpcWanderTask {
    directions: Vec<(f32, f32)>,
    previous: Option<usize>,
    target: Vec3,
    dwell: f32,
    speed: f32,
    step: ScriptedGroundMove,
}

const WANDER_DWELL_EPSILON: f32 = 0.001;

impl NpcWanderTask {
    fn start(
        origin: Vec3,
        radius: f32,
        speed_scale: f32,
        height: &mut impl FnMut(f32, f32, f32) -> Option<f32>,
        draw: &mut impl FnMut() -> u32,
    ) -> Result<Self, usize> {
        let directions: Vec<_> = (0..36)
            .map(|index| (index as f32 * 10.0).to_radians().sin_cos())
            .filter(|&(dx, dz)| {
                height(
                    origin.x + dx * radius,
                    origin.z + dz * radius,
                    origin.y + 100.0,
                )
                .is_some()
            })
            .collect();
        if directions.len() < 2 {
            return Err(directions.len());
        }
        let mut task = Self {
            directions,
            previous: None,
            target: origin,
            dwell: 0.0,
            speed: NPC_PATROL_SPEED * speed_scale,
            step: ScriptedGroundMove::default(),
        };
        task.select_target(origin, radius, height, draw);
        Ok(task)
    }

    fn select_target(
        &mut self,
        origin: Vec3,
        radius: f32,
        height: &mut impl FnMut(f32, f32, f32) -> Option<f32>,
        draw: &mut impl FnMut() -> u32,
    ) {
        let last = self.directions.len() - 1;
        let mut index = draw() as usize % last;
        if self.previous == Some(index) {
            index = last;
        }
        self.previous = Some(index);
        let (dx, dz) = self.directions[index];
        let reach = (60 + draw() % 40) as f32 * 0.01 * radius;
        let (x, z) = (origin.x + dx * reach, origin.z + dz * reach);
        self.target = Vec3::new(x, height(x, z, origin.y + 100.0).unwrap_or(origin.y), z);
    }

    fn tick_dwell(
        &mut self,
        dt: f32,
        origin: Vec3,
        radius: f32,
        mut height: impl FnMut(f32, f32, f32) -> Option<f32>,
        mut draw: impl FnMut() -> u32,
    ) -> Option<i32> {
        if self.dwell <= WANDER_DWELL_EPSILON {
            return None;
        }
        self.dwell -= dt;
        if self.dwell < WANDER_DWELL_EPSILON {
            self.select_target(origin, radius, &mut height, &mut draw);
            self.dwell = 0.0;
            Some(WALK)
        } else {
            Some(IDLE)
        }
    }

    fn arrive(&mut self, draw: u32) -> i32 {
        self.dwell = 2.0 + 0.1 * (draw % 30) as f32;
        IDLE
    }

    fn advance(
        &mut self,
        pos: &mut Vec3,
        anchor: &mut [f32; 3],
        dt: f32,
        resolve: impl FnOnce(f32, &mut bool) -> Option<[f32; 3]>,
    ) -> bool {
        let distance = (self.target.x - pos.x).hypot(self.target.z - pos.z);
        if distance <= 1.0 {
            return true;
        }
        let step = (self.speed * dt).min(distance);
        if step <= 0.0 {
            return false;
        }
        if let Some(next) = resolve(step, &mut self.step.side_preference) {
            *pos = next.into();
            self.step.accepted_step_times_out(anchor, *pos, dt)
        } else {
            self.step.on_blocked(false, dt) == BlockedScriptedStep::Arrive
        }
    }
}

pub(super) struct NpcFollow {
    target: FollowTarget,
    waiting: bool,
    side_pref: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FollowTarget {
    Npc(i32),
    Player(i32),
}

fn bind_follow(npc: &mut Npc, target: Option<FollowTarget>, restart: bool) -> bool {
    // The actor remembers the binding even when an already-active FSM ignores re-entry.
    npc.follow_player_binding = match target {
        Some(FollowTarget::Player(role)) => Some(role),
        _ => None,
    };
    if !restart && npc.follow.is_some() {
        return false;
    }
    npc.move_target = None;
    npc.patrol = None;
    npc.turn_target = None;
    npc.wander.task = None;
    npc.follow = target.map(NpcFollow::new);
    true
}

fn rebind_leader_follow(npc: &mut Npc, former: i32, selected: Option<i32>) -> bool {
    if npc.follow_player_binding != Some(former) {
        return false;
    }
    bind_follow(npc, selected.map(FollowTarget::Player), true)
}

impl FollowTarget {
    fn pose(
        self,
        npcs: &HashMap<i32, Npc>,
        leader: Option<(i32, Vec3, i32)>,
    ) -> Option<(Vec3, i32)> {
        match self {
            Self::Npc(handle) => npcs
                .get(&handle)
                .map(|npc| (npc.entity.transform().borrow().position(), npc.move_mode)),
            Self::Player(role) => leader
                .filter(|&(leader_role, _, _)| role == leader_role)
                .map(|(_, pos, move_mode)| (pos, move_mode)),
        }
    }
}

#[derive(Debug, PartialEq)]
enum FollowStep {
    WaitFace(f32, f32),
    StopToIdle,
    ChaseHold(i32),
    ChaseMove {
        next_x: f32,
        next_z: f32,
        dx: f32,
        dz: f32,
        step_dist: f32,
        clip: i32,
        sync_move_mode: Option<i32>,
    },
}

impl NpcFollow {
    fn new(target: FollowTarget) -> Self {
        Self {
            target,
            waiting: true,
            side_pref: false,
        }
    }

    fn advance(
        &mut self,
        game: shared::GameType,
        pos: Vec3,
        target_pos: Vec3,
        follow_dist: f32,
        target_move_mode: i32,
        speed_scale: f32,
        dt: f32,
    ) -> FollowStep {
        let delta = Vec3::sub(&target_pos, &pos);
        let dist = delta.norm();
        let mut sync_move_mode = None;
        if self.waiting {
            if dist <= follow_dist + NPC_FOLLOW_HYSTERESIS {
                return FollowStep::WaitFace(delta.x, delta.z);
            }
            self.waiting = false;
            if game == shared::GameType::PAL5Q {
                sync_move_mode = Some(target_move_mode);
            }
        } else if dist < follow_dist {
            self.waiting = true;
            return FollowStep::StopToIdle;
        }

        let walk = player_is_walk_mode(target_move_mode);
        let clip = player_locomotion_anim(walk);
        let speed = player_locomotion_speed(game, walk, speed_scale);
        let (dx, dz) = (delta.x, delta.z);
        let xz_dist = dx.hypot(dz);
        if xz_dist <= 1.0 {
            return FollowStep::ChaseHold(clip);
        }
        let step_dist = (speed * dt).min(xz_dist);
        let fraction = step_dist / xz_dist;
        FollowStep::ChaseMove {
            next_x: pos.x + dx * fraction,
            next_z: pos.z + dz * fraction,
            dx,
            dz,
            step_dist,
            clip,
            sync_move_mode,
        }
    }
}

fn follow_dist_from_lua(dist: f64) -> Option<f32> {
    if !dist.is_finite() {
        return None;
    }
    Some((dist.trunc() as i32) as f32)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AppearState {
    Idle,
    Appearing,
    Disappearing,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct AppearFade {
    pub state: AppearState,
    pub alpha: f32,
    duration_secs: i32,
}

impl Default for AppearFade {
    fn default() -> Self {
        Self {
            state: AppearState::Idle,
            alpha: 1.0,
            duration_secs: 1,
        }
    }
}

impl AppearFade {
    pub(super) fn advance(&mut self, dt: f32, visible: &mut bool) -> bool {
        let step = if dt == 0.0 {
            0.0
        } else {
            dt / self.duration_secs as f32
        };
        match self.state {
            AppearState::Idle => false,
            AppearState::Appearing => {
                *visible = true;
                self.alpha += step;
                if self.alpha >= 0.99 {
                    self.alpha = 1.0;
                    self.state = AppearState::Idle;
                }
                true
            }
            AppearState::Disappearing => {
                self.alpha -= 2.0 * step;
                if self.alpha <= 0.01 {
                    self.alpha = 0.0;
                    self.state = AppearState::Idle;
                    *visible = false;
                    return true;
                }
                false
            }
        }
    }
}

impl Pal5ScriptContext {
    pub(super) fn update_npcs(&mut self, delta_sec: f32) {
        for npc in self.npcs.values_mut() {
            if npc.appear.advance(delta_sec, &mut npc.visible) {
                super::attachments::sync_npc_visibility(npc);
            }
        }
        for npc in self.npcs.values_mut().filter(|npc| !npc.effects.is_empty()) {
            npc.entity.update_world_transform(&Transform::new());
            npc.effects.retain_mut(|effect| effect.advance(delta_sec));
        }
        self.update_npc_turns(delta_sec);
        self.update_wanders(delta_sec);
        self.update_patrols(delta_sec);
        self.update_follows(delta_sec);
        let ground = self
            .scene
            .as_ref()
            .and_then(|scene| scene.ground_collision());
        let mut animation_chains = Vec::new();
        let mut movement_done = Vec::new();
        for (handle, npc) in self.npcs.iter_mut() {
            let animation_done = npc.animation.is_some()
                && npc
                    .entity
                    .get_component(IArmatureComponent::uuid())
                    .and_then(|component| component.query_interface::<IArmatureComponent>())
                    .map_or(false, |armature| {
                        matches!(
                            armature.animation_state(),
                            radiance::components::mesh::skinned_mesh::AnimationState::Stopped
                                | radiance::components::mesh::skinned_mesh::AnimationState::Paused
                                | radiance::components::mesh::skinned_mesh::AnimationState::NoAnimation
                        )
                    });
            if animation_done {
                if let Some(next) = npc.next_animation.take() {
                    animation_chains.push((*handle, next));
                }
            }
            let Some(movement) = npc.move_target else {
                continue;
            };
            let target = movement.target;
            let mut current = npc.entity.transform().borrow().position();
            let step = movement.step_distance(delta_sec);
            if let Some((dx, dz)) = movement.backward_facing(current) {
                set_npc_facing(npc, dx, dz);
            }
            if let (Some(ground), Some(grounded)) = (
                ground,
                npc.move_target
                    .as_mut()
                    .and_then(|movement| movement.grounded.as_mut()),
            ) {
                let distance = (target.x - current.x).hypot(target.z - current.z);
                if distance > 1.0 {
                    if step <= 0.0 {
                        continue;
                    }
                    if let Some([x, y, z]) = ground.resolve_npc_step(
                        [current.x, current.y, current.z],
                        [target.x, target.z],
                        step.min(distance),
                        &mut grounded.step.side_preference,
                    ) {
                        current = Vec3::new(x, y, z);
                        npc.entity.transform().borrow_mut().set_position(&current);
                        if !grounded.accepted_step_times_out(
                            &mut npc.move_anchors,
                            current,
                            delta_sec,
                        ) {
                            continue;
                        }
                    } else {
                        match grounded.step.on_blocked(false, delta_sec) {
                            BlockedScriptedStep::Retry => continue,
                            BlockedScriptedStep::Cancel => {
                                npc.move_target = None;
                                movement_done.push((*handle, IDLE));
                                continue;
                            }
                            BlockedScriptedStep::Arrive => {}
                        }
                    }
                }
                let y =
                    ground.scripted_walk_arrival_height(target.x, target.z, current.y, self.game);
                npc.entity
                    .transform()
                    .borrow_mut()
                    .set_position(&Vec3::new(target.x, y, target.z));
                npc.move_target = None;
                movement_done.push((*handle, IDLE));
                continue;
            }
            if movement.grounded.is_none() {
                let source_id = npc.source_id;
                if let Some(clip) = npc.advance_float_move(current, target, step, self.game, || {
                    self.asset_loader.npc_default_animation(source_id)
                }) {
                    movement_done.push((*handle, clip));
                }
                continue;
            }
            let delta = Vec3::sub(&target, &current);
            let distance = delta.norm();
            if step >= distance || distance < 0.001 {
                npc.entity.transform().borrow_mut().set_position(&target);
                npc.move_target = None;
                movement_done.push((*handle, IDLE));
            } else {
                let next = Vec3::add(&current, &Vec3::scalar_mul(step / distance, &delta));
                npc.entity.transform().borrow_mut().set_position(&next);
            }
        }
        ActorCarrier::update_npc_carriers(&mut self.npcs, &self.npc_contact_order);
        for (handle, animation) in animation_chains {
            self.npc_set_anim(handle as f64, animation as f64);
        }
        for (handle, clip) in movement_done {
            self.play_npc_anim(handle, clip, true);
        }
    }

    pub(super) fn update_npc_turns(&mut self, delta_sec: f32) {
        let finished: Vec<_> = self
            .npcs
            .iter_mut()
            .filter_map(|(&handle, npc)| {
                if let Some(turn) = &mut npc.head_turn {
                    turn.update(delta_sec);
                }
                advance_npc_turn(npc, NPC_TURN_RATE * delta_sec).then_some(handle)
            })
            .collect();
        for handle in finished {
            let npc = &self.npcs[&handle];
            if npc.animation == Some(WALK) && npc.move_target.is_none() {
                self.play_npc_anim(handle, IDLE, true);
            }
        }
    }

    pub(super) fn apply_player_position(&mut self, pos: Vec3) {
        self.player_pos = pos;
        for (&role, entity) in &self.players {
            if self.game != GameType::PAL5 || role == self.leader_role_id() {
                entity.transform().borrow_mut().set_position(&pos);
            }
        }
    }

    fn apply_player_facing(&mut self, dir: Vec3) {
        let len = (dir.x * dir.x + dir.z * dir.z).sqrt();
        if len < 1e-4 {
            return;
        }
        let fwd = Vec3::new(dir.x / len, 0.0, dir.z / len);
        self.player_facing = fwd;
        for (&role, entity) in &self.players {
            if self.game != GameType::PAL5 || role == self.leader_role_id() {
                face_party_entity(entity, fwd);
            }
        }
    }

    fn player_contact_footprint(&self) -> Option<ActorFootprint> {
        let leader = self.players.get(&self.leader_role_id())?;
        actor_footprint(leader, self.player_pos, [10.0, 10.0])
    }

    fn npc_contact_footprints(&self) -> Vec<ActorFootprint> {
        collect_npc_contact_footprints(&self.npcs, &self.npc_contact_order, |id| {
            self.asset_loader.npc_collision_extents(id)
        })
    }

    fn set_leader_anim(&mut self, animation_id: i32, looping: bool) {
        if self.player_anim == Some(animation_id) {
            return;
        }
        let leader_id = self.leader_role_id();
        let Some(entity) = self.players.get(&leader_id) else {
            return;
        };
        if Self::play_party_anim(&self.asset_loader, leader_id, entity, animation_id, looping) {
            self.player_anim = Some(animation_id);
        }
    }

    fn play_party_anim(
        asset_loader: &shared::openpal5::asset_loader::AssetLoader,
        role: i32,
        entity: &ComRc<IEntity>,
        animation_id: i32,
        looping: bool,
    ) -> bool {
        let Some(path) = asset_loader.animation_path(role, animation_id) else {
            return false;
        };
        let Some(armature) = npc_armature(entity) else {
            return false;
        };
        let Ok(keyframes) = load_anm(asset_loader.vfs(), format!("/Model/{path}")) else {
            return false;
        };
        armature.set_animation(keyframes, vec![]);
        armature.set_looping(looping);
        armature.set_hold_end(!looping);
        armature.play();
        true
    }

    pub(super) fn update_pal5_party_moves(&mut self, delta_sec: f32) {
        let leader = self.leader_role_id();
        if !self.party.iter().any(|&role| {
            role != leader
                && self
                    .pal5_field_actors
                    .active(role)
                    .is_some_and(|actor| actor.movement.is_some())
        }) {
            return;
        }
        let mut nearby = self.npc_contact_footprints();
        nearby.extend(self.player_contact_footprint());
        let scene = self.scene.as_ref();
        let ground = scene.and_then(|scene| scene.ground_collision().map(|ground| (scene, ground)));
        for &role in &self.pal5_field_actors.active_order {
            if role == leader {
                continue;
            }
            let Some(actor) = self.pal5_field_actors.by_role.get_mut(&role) else {
                continue;
            };
            let entity = self.players.get(&role);
            let contacts = ActorContacts {
                player: entity
                    .and_then(|entity| actor_footprint(entity, actor.position, [10.0, 10.0])),
                npcs: &nearby,
            };
            let result = actor.advance_movement(
                delta_sec,
                |current, delta, side| match ground {
                    Some((scene, ground)) => ground
                        .resolve_scripted_player_step(
                            [current.x, current.y, current.z],
                            delta,
                            side,
                            scene.server_map(),
                            contacts,
                        )
                        .map(Vec3::from),
                    None => {
                        let [x, z] = [current.x + delta[0], current.z + delta[1]];
                        Some(Vec3::new(
                            x,
                            scene
                                .and_then(|scene| scene.height_at(x, z))
                                .unwrap_or(current.y),
                            z,
                        ))
                    }
                },
                |target, current| {
                    ground.map_or(target.y, |(_, ground)| {
                        ground.scripted_walk_arrival_height(
                            target.x,
                            target.z,
                            current.y,
                            GameType::PAL5,
                        )
                    })
                },
            );
            if let Some(((facing, clip), entity)) = result.zip(entity) {
                entity
                    .transform()
                    .borrow_mut()
                    .set_position(&actor.position);
                face_party_entity(entity, facing);
                if actor.animation != Some(clip)
                    && Self::play_party_anim(&self.asset_loader, role, entity, clip, true)
                {
                    actor.animation = Some(clip);
                }
            }
        }
    }

    pub(super) fn update_player_script_move(&mut self, delta_sec: f32) {
        let Some(target) = self.player_move_target else {
            return;
        };
        let current = self.player_pos;
        let dx = target.x - current.x;
        let dz = target.z - current.z;
        let dist = (dx * dx + dz * dz).sqrt();
        let walk = player_is_walk_mode(self.player_move_mode);
        let (rate, clip, facing) = self.player_script_move.locomotion(
            self.game,
            walk,
            self.player_speed_scale,
            Vec3::new(dx, 0.0, dz),
        );
        let step = rate * delta_sec;
        if dist > 1.0 && self.player_script_move.backward_rate.is_some() {
            self.apply_player_facing(facing);
            self.set_leader_anim(clip, true);
        }
        if let Some((scene, ground)) = self
            .scene
            .as_ref()
            .and_then(|scene| scene.ground_collision().map(|ground| (scene, ground)))
        {
            if dist > 1.0 {
                if step <= 0.0 {
                    return;
                }
                let fraction = (step / dist).min(1.0);
                let contacts = ActorContacts {
                    player: self.player_contact_footprint(),
                    npcs: &self.npc_contact_footprints(),
                };
                if let Some([x, y, z]) = ground.resolve_scripted_player_step(
                    [current.x, current.y, current.z],
                    [dx * fraction, dz * fraction],
                    &mut self.player_script_move.ground.side_preference,
                    scene.server_map(),
                    contacts,
                ) {
                    self.apply_player_position(Vec3::new(x, y, z));
                    self.apply_player_facing(facing);
                    self.set_leader_anim(clip, true);
                    return;
                }
                match self.player_script_move.ground.on_blocked(true, delta_sec) {
                    BlockedScriptedStep::Retry => return,
                    BlockedScriptedStep::Cancel => {
                        self.player_stop();
                        return;
                    }
                    BlockedScriptedStep::Arrive => {}
                }
            }
            let y = ground.scripted_walk_arrival_height(target.x, target.z, current.y, self.game);
            self.apply_player_position(Vec3::new(target.x, y, target.z));
            self.player_stop();
        } else if dist < 1.0 || (step > 0.0 && step >= dist) {
            self.apply_player_position(target);
            self.player_stop();
        } else if step > 0.0 {
            let nx = current.x + dx * (step / dist);
            let nz = current.z + dz * (step / dist);
            let ny = self
                .scene
                .as_ref()
                .and_then(|s| s.height_at(nx, nz))
                .unwrap_or(current.y);
            self.apply_player_position(Vec3::new(nx, ny, nz));
            self.apply_player_facing(facing);
            self.set_leader_anim(clip, true);
        }
    }

    pub(super) fn update_player_exploration(&mut self, delta_sec: f32) {
        if self.player_move_target.is_some() {
            self.directional_movement.stop();
            return;
        }
        let walk_mod = player_is_walk_mode(self.player_move_mode);
        let (forward_in, right_in, orbit_in) = {
            let input = self.input_engine.borrow();
            let fwd = (input.get_key_state(Key::W).is_down()
                || input.get_key_state(Key::Up).is_down()) as i32
                - (input.get_key_state(Key::S).is_down()
                    || input.get_key_state(Key::Down).is_down()) as i32;
            let right = (input.get_key_state(Key::D).is_down()
                || input.get_key_state(Key::Right).is_down()) as i32
                - (input.get_key_state(Key::A).is_down()
                    || input.get_key_state(Key::Left).is_down()) as i32;
            let orbit = (input.get_key_state(Key::E).is_down() as i32)
                - (input.get_key_state(Key::Q).is_down() as i32);
            (fwd as f32, right as f32, orbit as f32)
        };

        if orbit_in != 0.0 && !matches!(self.cam_mode, CameraMode::FixedDegree) {
            self.follow_yaw += orbit_in * 1.8 * delta_sec;
        }

        if forward_in == 0.0 && right_in == 0.0 {
            self.directional_movement.stop();
            if matches!(self.player_anim, Some(WALK | RUN)) {
                self.auto_camera_pull.direction = CameraPullDirection::Grow;
            }
            self.set_leader_anim(200, true);
            return;
        }

        let direction = camera_relative_move(self.cam_eye, self.cam_look, forward_in, right_in);

        let speed = player_locomotion_base(self.game, walk_mod)
            * self
                .leader_title_scale()
                .unwrap_or_else(|| clamp_player_speed_scale(self.player_speed_scale));
        if speed <= 0.0 {
            self.directional_movement.stop();
            self.set_leader_anim(IDLE, true);
            return;
        }
        self.auto_camera_pull.direction = CameraPullDirection::Release;
        let delta = [
            direction.x * speed * delta_sec,
            direction.z * speed * delta_sec,
        ];
        let current = [self.player_pos.x, self.player_pos.y, self.player_pos.z];
        let next = if let Some(scene) = self.scene.as_ref() {
            match scene.ground_collision() {
                Some(ground) => {
                    let contacts = ActorContacts {
                        player: self.player_contact_footprint(),
                        npcs: &self.npc_contact_footprints(),
                    };
                    ground.resolve_directional_step(
                        current,
                        delta,
                        delta_sec,
                        &mut self.directional_movement,
                        scene.server_map(),
                        Default::default(),
                        contacts,
                    )
                }
                None => {
                    let [x, z] = [current[0] + delta[0], current[2] + delta[1]];
                    scene.height_at(x, z).map(|y| [x, y, z])
                }
            }
        } else {
            None
        };
        if let Some([x, y, z]) = next {
            self.apply_player_position(Vec3::new(x, y, z));
        }
        self.apply_player_facing(direction);
        self.set_leader_anim(player_locomotion_anim(walk_mod), true);
    }

    fn spawn_model(&self, model_id: i32, position: Vec3) -> Option<ComRc<IEntity>> {
        let scene = self.scene.as_ref()?;
        match self.asset_loader.load_story_actor_role(model_id as u32) {
            Ok(entity) => {
                entity.transform().borrow_mut().set_position(&position);
                scene.scene.add_entity(entity.clone());
                Some(entity)
            }
            Err(e) => {
                log::warn!("PAL5: cannot load actor role {model_id}: {e:#}");
                None
            }
        }
    }

    fn spawn_player_model(&self, role_id: i32, x: f32, z: f32) -> Option<ComRc<IEntity>> {
        let y = self.scene.as_ref()?.height_at(x, z).unwrap_or(0.0);
        self.spawn_player_at(role_id, Vec3::new(x, y, z))
    }

    fn spawn_player_at(&self, role_id: i32, position: Vec3) -> Option<ComRc<IEntity>> {
        let player = self.spawn_model(role_id, position)?;
        shared::openpal5::presentation::register_pal5_field_player_body(&player, self.game);
        if self.game == GameType::PAL5 && role_id == 2 {
            shared::openpal5::presentation::mark_alpha_replay_player(&player);
        }
        self.refresh_field_weapons(role_id, &player);
        Some(player)
    }

    // ---- command handlers: global --------------------------------

    pub(super) fn respawn_party(&mut self) {
        if self.scene.is_none() {
            return;
        }
        let pos = self.player_pos;
        let leader = self.leader_role_id();
        if self.game == GameType::PAL5 && !self.party.is_empty() {
            self.pal5_field_actors.enter(leader, pos, true);
            if let Some(actor) = self.pal5_field_actors.active_mut(leader) {
                actor.speed_scale = self.player_speed_scale;
                actor.move_mode = self.player_move_mode;
            }
        }
        let vis = *self.player_visible.get(&leader).unwrap_or(&true);
        if vis {
            if let Some(e) = self.spawn_player_model(leader, pos.x, pos.z) {
                e.set_visible(true);
                self.players.insert(leader, e);
            }
        }
        self.apply_player_facing(self.player_facing);
        self.player_anim = None;
        self.set_leader_anim(200, true);
    }

    pub fn player_create(&mut self, role_id: f64, x: f64, z: f64) {
        let position = grounded_script_position(x, z, |x, z| self.scripted_placement_height(x, z));
        if self.game == GameType::PAL5 {
            self.enter_pal5_party(role_id as i32, position, true);
        } else {
            self.create_party_member(role_id as i32, position);
        }
    }

    fn enter_pal5_party(&mut self, role: i32, position: Vec3, allow_create: bool) {
        if !self.pal5_field_actors.enter(role, position, allow_create) {
            return;
        }
        let first = self.party.is_empty();
        if !self.party.contains(&role) {
            self.party.push(role);
        }
        if !self.players.contains_key(&role)
            && let Some(entity) = self.spawn_player_at(role, position)
        {
            self.players.insert(role, entity);
        }
        let visible = *self.player_visible.entry(role).or_insert(true);
        if let Some(entity) = self.players.get(&role) {
            entity.set_visible(visible);
            entity.transform().borrow_mut().set_position(&position);
            if first {
                face_party_entity(entity, self.player_facing);
            }
            if self
                .pal5_field_actors
                .active(role)
                .is_some_and(|actor| actor.animation.is_none())
                && Self::play_party_anim(&self.asset_loader, role, entity, IDLE, true)
                && let Some(actor) = self.pal5_field_actors.active_mut(role)
            {
                actor.animation = Some(IDLE);
            }
        }
        if first {
            self.adopt_pal5_leader(role, position);
            self.initialize_leader_camera(position);
        }
    }

    pub fn player_add_pal5(&mut self, role: f64, x: f64, z: f64) {
        let position = grounded_script_position(x, z, |x, z| self.scripted_placement_height(x, z));
        self.enter_pal5_party(role as i32, position, false);
    }

    fn create_party_member(&mut self, role_id: i32, position: Vec3) {
        let first_leader = self.party.is_empty();
        if !self.party.contains(&role_id) {
            self.party.push(role_id);
        }
        let is_leader = role_id == self.leader_role_id();
        let vis = *self.player_visible.entry(role_id).or_insert(true);
        if self.party.len() == 1 {
            self.player_pos = position;
        }
        if !is_leader || !vis {
            return;
        }
        if first_leader {
            self.initialize_leader_camera(position);
        }
        if let Some(e) = self.spawn_player_at(role_id, position) {
            e.set_visible(true);
            self.players.insert(role_id, e);
            self.player_anim = None;
            self.set_leader_anim(200, true);
        }
    }

    pub fn player_add(&mut self, role_id: f64) {
        let pos = self.player_pos;
        let y = self
            .scene
            .as_ref()
            .and_then(|scene| scene.height_at(pos.x, pos.z))
            .unwrap_or(0.0);
        self.create_party_member(role_id as i32, Vec3::new(pos.x, y, pos.z));
    }

    pub fn player_set_pos(&mut self, x: f64, z: f64) {
        let y = self
            .scene
            .as_ref()
            .and_then(|scene| scene.height_at(x as f32, z as f32))
            .unwrap_or(0.0);
        self.player_move_target = None;
        self.apply_player_position(Vec3::new(x as f32, y, z as f32));
    }

    pub fn player_set_scripted_pos(&mut self, x: f64, z: f64) {
        let position = grounded_script_position(x, z, |x, z| self.scripted_placement_height(x, z));
        self.player_move_target = None;
        self.apply_player_position(position);
    }

    fn scripted_placement_height(&self, x: f32, z: f32) -> f32 {
        self.scene
            .as_ref()
            .map_or(0.0, |scene| scene.scripted_placement_height(x, z))
    }

    pub fn player_set_at(&mut self, role_id: f64, dx: f64, dz: f64) {
        if role_id as i32 == self.leader_role_id() {
            self.player_set_leader_at(dx, dz);
        }
    }

    pub fn player_set_leader_at(&mut self, dx: f64, dz: f64) {
        if !dx.is_finite() || !dz.is_finite() {
            log::warn!("PAL5: invalid player.SetAt direction ({dx}, {dz})");
            return;
        }
        let facing = Vec3::new(dx as i32 as f32, 0.0, dz as i32 as f32);
        if facing.x == 0.0 && facing.z == 0.0 {
            return;
        }
        self.apply_player_facing(facing);
        if self.players.contains_key(&self.leader_role_id()) {
            self.recenter_optional_follow_camera(self.player_facing);
        }
    }

    pub fn player_set_at_pos(&mut self, role_id: f64, x: f64, z: f64) {
        if !x.is_finite() || !z.is_finite() {
            log::warn!("PAL5: invalid player.SetAtPos position ({x}, {z})");
            return;
        }
        if role_id as i32 == self.leader_role_id() {
            self.apply_player_facing(Vec3::new(
                x as i32 as f32 - self.player_pos.x,
                0.0,
                z as i32 as f32 - self.player_pos.z,
            ));
        }
    }

    pub fn player_control(&mut self, on: f64) {
        self.player_control = on != 0.0;
        if self.player_control {
            self.player_move_target = None;
            if matches!(self.cam_mode, CameraMode::Static) {
                self.cam_mode = CameraMode::FollowPlayer;
            }
            self.set_leader_anim(200, true);
        }
    }

    pub fn player_stop(&mut self) {
        self.player_move_target = None;
        self.auto_camera_pull.direction = CameraPullDirection::Grow;
        self.set_leader_anim(200, true);
    }

    pub fn player_attach_npc(&mut self, handle: f64) {
        let handle_id = handle.trunc();
        if !(f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&handle_id) {
            log::warn!("PAL5: invalid player.AttachNpc handle {handle}");
            return;
        }
        let Some(carrier) =
            ActorCarrier::capture_offset(handle_id as i32, self.player_pos, &self.npcs)
        else {
            log::warn!("PAL5: player.AttachNpc could not find NPC {handle}");
            return;
        };
        if !self.players.contains_key(&self.leader_role_id()) {
            log::warn!("PAL5: player.AttachNpc has no active leader");
            return;
        }
        self.player_carrier = Some(carrier);
        self.player_move_target = None;
        self.directional_movement.stop();
        self.set_leader_anim(200, true);
    }

    pub fn player_detach_npc(&mut self) {
        self.player_carrier = None;
    }

    pub(super) fn update_player_carrier(&mut self) {
        let Some(carrier) = &self.player_carrier else {
            return;
        };
        if let Some(position) = carrier.rider_position(&self.npcs) {
            if self.players.contains_key(&self.leader_role_id()) {
                self.apply_player_position(position);
            }
        } else {
            self.player_detach_npc();
        }
    }

    pub fn player_move_to(&mut self, x: f64, z: f64) {
        self.auto_camera_pull.direction = CameraPullDirection::Release;
        if self.cutscene_skipping() {
            let target =
                grounded_script_position(x, z, |x, z| self.scripted_placement_height(x, z));
            self.snap_cutscene_player_move(target, true);
            return;
        }
        self.start_player_script_move(
            x,
            z,
            PlayerScriptedMove {
                title_scale: self.leader_title_scale(),
                ..PlayerScriptedMove::default()
            },
        );
    }

    fn start_player_script_move(&mut self, x: f64, z: f64, motion: PlayerScriptedMove) {
        self.player_script_move = motion;
        self.player_move_target = Some(grounded_script_position(x, z, |x, z| {
            self.scripted_placement_height(x, z)
        }));
    }

    fn snap_cutscene_player_move(&mut self, target: Vec3, face_destination: bool) {
        if face_destination {
            self.apply_player_facing(Vec3::sub(&target, &self.player_pos));
        }
        self.player_move_target = None;
        self.apply_player_position(target);
    }

    pub(super) fn finish_cutscene_moves(&mut self) {
        self.update_npc_turns(f32::INFINITY);
        let finished: Vec<_> = self
            .npcs
            .iter_mut()
            .filter_map(|(&handle, npc)| {
                let movement = npc.move_target?;
                npc.snap_scripted_move(movement.target, false);
                Some((handle, npc.source_id, movement.grounded.is_none()))
            })
            .collect();
        for (handle, source_id, floating) in finished {
            let idle = if floating {
                self.asset_loader
                    .npc_default_animation(source_id)
                    .filter(|&clip| clip != 0)
                    .unwrap_or(IDLE)
            } else {
                IDLE
            };
            self.play_npc_anim(handle, idle, true);
        }
        if let Some(target) = self.player_move_target {
            self.snap_cutscene_player_move(target, false);
            self.player_stop();
        }
    }

    pub fn player_move_back_to(&mut self, role_id: f64, x: f64, z: f64) {
        let role_id = role_id as i32;
        if role_id == self.leader_role_id() {
            if self.pal5_field_actors.active(role_id).is_some() {
                self.player_move_leader_back_to(x, z);
            }
        } else {
            let target =
                grounded_script_position(x, z, |x, z| self.scripted_placement_height(x, z));
            self.pal5_field_actors.move_back_to(role_id, target);
        }
    }

    pub fn player_move_leader_back_to(&mut self, x: f64, z: f64) {
        if !self.party.is_empty() {
            self.start_player_script_move(
                x,
                z,
                PlayerScriptedMove::backward(
                    self.game,
                    self.leader_title_scale()
                        .unwrap_or_else(|| clamp_player_speed_scale(self.player_speed_scale)),
                ),
            );
        }
    }

    fn leader_title_scale(&self) -> Option<f32> {
        equipped_field_speed_scale(
            self.game,
            self.scene_loaded && self.active_battle.is_none(),
            self.party.first().copied(),
            &self.equipped_titles,
            self.player_speed_scale,
        )
    }

    pub fn player_set_move_mode(&mut self, mode: f64) {
        let Some(mode) = player_move_mode_from_lua(mode) else {
            log::warn!("PAL5: invalid player.SetMoveMode({mode})");
            return;
        };
        self.player_move_mode = mode;
    }

    pub fn player_set_speed(&mut self, role_id: f64, speed: f64) {
        if !role_id.is_finite() {
            log::warn!("PAL5: invalid player.SetSpeed({role_id}, {speed})");
            return;
        }
        let Some(scale) = player_speed_scale_from_lua(speed) else {
            log::warn!("PAL5: invalid player.SetSpeed({role_id}, {speed})");
            return;
        };
        let role_id = role_id.trunc() as i32;
        if self.game == GameType::PAL5 {
            let leader = self.leader_role_id();
            if role_id >= 0 {
                // Native broadcast addresses the first four active field slots.
                for &role in self.pal5_field_actors.active_order.iter().take(4) {
                    if let Some(actor) = self.pal5_field_actors.by_role.get_mut(&role) {
                        actor.speed_scale = scale;
                        if role == leader {
                            self.player_speed_scale = scale;
                        }
                    }
                }
            } else if let Some(actor) = self.pal5_field_actors.active_mut(role_id) {
                actor.speed_scale = scale;
                if role_id == leader {
                    self.player_speed_scale = scale;
                }
            }
        } else if role_id >= 0 || role_id == self.leader_role_id() {
            self.player_speed_scale = scale;
        }
    }

    pub fn player_get_pos(&self, role_id: f64) -> (f64, f64, f64) {
        let role = role_id as i32;
        let position = if self.game != GameType::PAL5 {
            self.player_pos
        } else if let Some(actor) = self.pal5_field_actors.active(role) {
            if role == self.leader_role_id() {
                self.player_pos
            } else {
                actor.position
            }
        } else {
            Vec3::new_zeros()
        };
        (position.x as f64, position.y as f64, position.z as f64)
    }

    pub fn player_get_level(&mut self, _role_id: f64) -> f64 {
        1.0
    }

    pub fn player_set_anim(&mut self, _role_id: f64, anim_id: f64) {
        let anim = anim_id as i32;
        self.player_anim = None;
        self.set_leader_anim(anim, anim == 200);
    }

    pub fn player_is_arrive(&self, x: f64, z: f64) -> f64 {
        let (x, z) = (x as f32, z as f32);
        if !x.is_finite() || !z.is_finite() {
            log::warn!("PAL5: invalid player.IsArrive destination ({x}, {z})");
            return 0.0;
        }
        scripted_arrival_query(self.party.first().map(|_| self.player_pos), x, z, |x, z| {
            self.scripted_arrival_query_height(x, z, 10_000.0)
        })
    }

    pub fn player_at(&self, x: f64, z: f64) -> bool {
        position_wait_ready(
            Some(self.player_pos),
            self.player_move_target.is_some(),
            x,
            None,
            z,
            1.0,
        )
    }

    pub fn player_get_main_player(&mut self) -> f64 {
        self.leader_role_id() as f64
    }

    pub fn player_set_main_player(&mut self, role_id: f64) {
        let role_id = role_id as i32;
        let former = self.party.first().copied();
        if self.game == GameType::PAL5 {
            if self.pal5_field_actors.active(role_id).is_none() {
                return;
            }
            self.rebind_leader_followers(former, Some(role_id));
            if former != Some(role_id) {
                if let Some(former) = former {
                    self.save_pal5_leader(former);
                }
                self.party.retain(|&role| role != role_id);
                self.party.insert(0, role_id);
                self.adopt_pal5_leader(role_id, self.player_pos);
                self.apply_player_facing(self.player_facing);
            }
            return;
        }
        self.rebind_leader_followers(former, Some(role_id));
        if let Some(pos) = self.party.iter().position(|&id| id == role_id) {
            self.party.remove(pos);
        }
        self.party.insert(0, role_id);
        let leader = self.leader_role_id();
        for (&id, entity) in &self.players {
            let vis = self.player_visible.get(&id).copied().unwrap_or(true);
            entity.set_visible(vis && id == leader);
        }
        if !self.players.contains_key(&leader)
            && self.player_visible.get(&leader).copied().unwrap_or(true)
        {
            let pos = self.player_pos;
            if let Some(e) = self.spawn_player_model(leader, pos.x, pos.z) {
                e.set_visible(true);
                self.players.insert(leader, e);
            }
        }
        self.apply_player_position(self.player_pos);
        self.apply_player_facing(self.player_facing);
        self.player_anim = None;
        self.set_leader_anim(200, true);
    }

    pub fn player_set_visible(&mut self, role_id: f64, visible: f64) {
        let role_id = role_id as i32;
        let vis = visible != 0.0;
        if self.game == GameType::PAL5 {
            let Some(actor) = self.pal5_field_actors.by_role.get(&role_id) else {
                return;
            };
            let active = actor.active;
            let position = if role_id == self.leader_role_id() {
                self.player_pos
            } else {
                actor.position
            };
            let vis = visible as i32 != 0;
            self.player_visible.insert(role_id, vis);
            if let Some(entity) = self.players.get(&role_id) {
                entity.set_visible(active && vis);
            } else if active
                && vis
                && let Some(entity) = self.spawn_player_at(role_id, position)
            {
                if role_id == self.leader_role_id() {
                    face_party_entity(&entity, self.player_facing);
                    self.player_anim = None;
                }
                self.players.insert(role_id, entity);
            }
            return;
        }
        self.player_visible.insert(role_id, vis);
        if let Some(e) = self.players.get(&role_id) {
            e.set_visible(vis && role_id == self.leader_role_id());
        } else if vis && role_id == self.leader_role_id() {
            let pos = self.player_pos;
            if let Some(e) = self.spawn_player_model(role_id, pos.x, pos.z) {
                e.set_visible(true);
                self.players.insert(role_id, e);
                self.apply_player_facing(self.player_facing);
                self.player_anim = None;
                self.set_leader_anim(200, true);
            }
        }
    }

    pub fn player_remove(&mut self, role_id: f64) {
        let role_id = role_id as i32;
        if self.game == GameType::PAL5 {
            self.leave_pal5_party(role_id, false);
            return;
        }
        let was_leader = self.party.first() == Some(&role_id);
        self.party.retain(|&id| id != role_id);
        self.player_visible.remove(&role_id);
        self.player_effects.remove(&role_id);
        if let Some(e) = self.players.remove(&role_id) {
            e.set_visible(false);
        }
        if was_leader {
            self.rebind_leader_followers(Some(role_id), self.party.first().copied());
        }
    }

    pub fn player_destroy_pal5(&mut self, role_id: f64) {
        self.leave_pal5_party(role_id as i32, true);
    }

    fn save_pal5_leader(&mut self, role: i32) {
        if let Some(actor) = self.pal5_field_actors.active_mut(role) {
            actor.position = self.player_pos;
            actor.speed_scale = self.player_speed_scale;
            actor.move_mode = self.player_move_mode;
            actor.movement = self
                .player_move_target
                .map(|target| (target, self.player_script_move));
            actor.animation = self.player_anim;
        }
    }

    fn adopt_pal5_leader(&mut self, role: i32, position: Vec3) {
        let Some(actor) = self.pal5_field_actors.active(role) else {
            return;
        };
        self.player_speed_scale = actor.speed_scale;
        self.player_move_mode = actor.move_mode;
        self.player_move_target = actor.movement.map(|(target, _)| target);
        self.player_script_move = actor
            .movement
            .map(|(_, movement)| movement)
            .unwrap_or_default();
        self.player_anim = actor.animation;
        self.player_carrier = None;
        self.directional_movement.stop();
        self.apply_player_position(position);
    }

    fn leave_pal5_party(&mut self, role: i32, destroy: bool) {
        let was_leader = self.party.first() == Some(&role);
        if was_leader && !destroy {
            self.save_pal5_leader(role);
        }
        if destroy {
            if self.pal5_field_actors.by_role.remove(&role).is_none() {
                return;
            }
            self.pal5_field_actors.active_order.retain(|&id| id != role);
            self.player_visible.remove(&role);
            self.player_effects.remove(&role);
            if let Some(entity) = self.players.remove(&role)
                && let Some(scene) = &self.scene
            {
                scene.scene.remove_entity(&entity);
            }
        } else if self.pal5_field_actors.remove_from_field(role) {
            if let Some(entity) = self.players.get(&role) {
                entity.set_visible(false);
            }
        } else {
            return;
        }
        self.party.retain(|&id| id != role);
        if was_leader {
            self.player_move_target = None;
            self.player_carrier = None;
            self.player_anim = None;
            if let Some(&next) = self.party.first()
                && let Some(actor) = self.pal5_field_actors.active(next)
            {
                self.adopt_pal5_leader(next, actor.position);
            }
            let new_target = if destroy {
                None
            } else {
                self.party.first().copied()
            };
            self.rebind_leader_followers(Some(role), new_target);
        }
    }

    pub fn player_is_in_team(&mut self, role_id: f64) -> f64 {
        self.party.contains(&(role_id as i32)) as i32 as f64
    }

    pub fn player_get_item_count(&mut self, item_id: f64) -> f64 {
        *self.inventory.get(&(item_id as i32)).unwrap_or(&0) as f64
    }

    pub fn player_add_item(&mut self, item_id: f64, count: f64) {
        let id = item_id as i32;
        let delta = count as i32;
        let entry = self.inventory.entry(id).or_insert(0);
        *entry = (*entry + delta).max(0);
    }

    pub fn player_add_money(&mut self, amount: f64) {
        self.money = (self.money + amount as i32).max(0);
    }

    pub fn player_add_magic(&mut self, magic_id: f64) {
        let id = magic_id as i32;
        if !self.magics.contains(&id) {
            self.magics.push(id);
        }
    }

    // ---- command handlers: npc -----------------------------------

    pub fn npc_create(&mut self, npc_id: f64, handle: f64, x: f64, z: f64) {
        self.create_npc(npc_id, handle, x, z, NpcPlacement::Ground);
    }

    fn create_npc(&mut self, npc_id: f64, handle: f64, x: f64, z: f64, placement: NpcPlacement) {
        let npc_id = npc_id as i32;
        let (model_id, model_scale) = self
            .asset_loader
            .npc_model(npc_id)
            .unwrap_or((npc_id, Vec3::new(1.0, 1.0, 1.0)));
        let (x, z) = (x as f32, z as f32);
        let entity = self.scene.as_ref().and_then(|scene| {
            let y = match &placement {
                NpcPlacement::Explicit(y) => *y,
                NpcPlacement::Ground | NpcPlacement::Monster => {
                    scene.scripted_placement_height(x, z)
                }
            };
            let origin = Vec3::new(x, y, z);
            self.spawn_model(model_id, origin)
                .map(|entity| (entity, origin))
        });
        if let Some((e, origin)) = entity {
            e.transform().borrow_mut().scale_local(&model_scale);
            if !matches!(placement, NpcPlacement::Monster) {
                shared::openpal5::presentation::register_field_npc_body(&e, self.game, model_id);
            }
            if self.game == GameType::PAL5 && handle == 201.0 && model_id == 592 {
                shared::openpal5::presentation::mark_shushan_immediate_npc(&e);
            }
            let anim_speed = Rc::new(Cell::new(1.0));
            if let Some(armature) = npc_armature(&e) {
                armature
                    .inner::<ArmatureComponent>()
                    .bind_playback_rate(anim_speed.clone());
            }
            self.npc_destroy(handle);
            self.npc_contact_order.push(handle as i32);
            self.npcs.insert(
                handle as i32,
                Npc {
                    entity: e,
                    effects: Vec::new(),
                    visible: true,
                    se_visible: false,
                    disabled: false,
                    appear: AppearFade::default(),
                    model_id,
                    source_id: npc_id,
                    field_monster: matches!(placement, NpcPlacement::Monster),
                    collision_mask: 1,
                    model_scale,
                    facing: Vec3::new(0.0, 0.0, 1.0),
                    turn_target: None,
                    head_turn: None,
                    move_target: None,
                    move_anchors: NpcMoveAnchors::default(),
                    speed_scale: 1.0,
                    move_mode: 0,
                    anim_speed,
                    animation: None,
                    next_animation: None,
                    patrol: None,
                    wander: NpcWander::new(origin),
                    follow_dist: NPC_DEFAULT_FOLLOW_DIST,
                    follow: None,
                    follow_player_binding: None,
                    carrier: None,
                },
            );
            let default = if matches!(placement, NpcPlacement::Monster) {
                None
            } else {
                self.asset_loader.npc_default_animation(npc_id)
            };
            play_npc_startup_clips(self.game, default, |clip, repeat_override| {
                self.play_npc_anim_with_repeat(handle as i32, clip, repeat_override)
            });
        } else {
            log::warn!(
                "PAL5: npc.Create({npc_id}, {}) could not load model {model_id}",
                handle
            );
        }
    }

    pub fn npc_create_float(&mut self, npc_id: f64, handle: f64, x: f64, y: f64, z: f64) {
        self.create_npc(npc_id, handle, x, z, NpcPlacement::Explicit(y as f32));
    }

    pub fn npc_scale_to(&mut self, handle: f64, percent: f64, _seconds: f64) {
        let Some(npc) = self.npcs.get_mut(&(handle as i32)) else {
            return;
        };
        if !percent.is_finite() || percent <= 0. {
            log::warn!("PAL5: invalid npc.ScaleTo scale {percent}");
            return;
        }
        let base = self
            .asset_loader
            .npc_model(npc.source_id)
            .map_or(Vec3::new(1., 1., 1.), |(_, scale)| scale);
        npc.model_scale = Vec3::scalar_mul(percent as f32 * 0.01, &base);
        set_npc_facing(npc, npc.facing.x, npc.facing.z);
    }

    pub fn npc_set_patrol_type(&mut self, handle: f64, mode: f64) {
        let mode = match mode.trunc() {
            0.0 => PatrolMode::Loop,
            1.0 => PatrolMode::Ascending,
            2.0 => PatrolMode::Descending,
            10.0 if self.game == shared::GameType::PAL5Q => PatrolMode::Once,
            _ => {
                log::warn!("PAL5: unsupported NPC patrol type {mode}");
                return;
            }
        };
        if let Some(npc) = self.npcs.get_mut(&(handle as i32)) {
            if matches!(mode, PatrolMode::Loop | PatrolMode::Once) {
                npc.follow = None;
            }
            npc.patrol.get_or_insert_with(NpcPatrol::default).mode = mode;
        } else {
            log::warn!("PAL5: patrol type could not find NPC {handle}");
        }
    }

    pub fn npc_add_patrol_point(&mut self, handle: f64, x: f64, z: f64, dwell: f64) {
        let point = [x as f32, z as f32, dwell as f32];
        if !point.into_iter().all(f32::is_finite) || dwell < 0. {
            log::warn!("PAL5: invalid NPC patrol point ({x}, {z}, {dwell})");
            return;
        }
        if let Some(npc) = self.npcs.get_mut(&(handle as i32)) {
            npc.follow = None;
            npc.wander.radius = 0.0;
            npc.patrol
                .get_or_insert_with(NpcPatrol::default)
                .points
                .push(point);
        }
    }

    pub fn npc_set_move_space(&mut self, handle: f64, radius: f64) {
        let Some(radius) = move_space_radius(radius).filter(|_| handle.is_finite()) else {
            log::warn!("PAL5: invalid npc.SetMoveSpace({handle}, {radius})");
            return;
        };
        let handle = handle as i32;
        let Some(npc) = self.npcs.get_mut(&handle) else {
            log::warn!("PAL5: npc.SetMoveSpace could not find NPC {handle}");
            return;
        };
        npc.set_move_space(radius);
        if let Some(scene) = self.scene.as_ref()
            && let Some(ground) = scene.ground_collision()
            && start_npc_wander(handle, npc, |x, z, top| {
                ground.height_at_with_server_map(x, z, top, scene.server_map())
            })
        {
            self.play_npc_anim(handle, WALK, true);
        }
    }

    fn update_wanders(&mut self, dt: f32) {
        let Some(scene) = self.scene.as_ref() else {
            return;
        };
        let Some(ground) = scene.ground_collision() else {
            return;
        };
        let height = |x, z, top| ground.height_at_with_server_map(x, z, top, scene.server_map());
        let mut clips = Vec::new();
        for (&handle, npc) in &mut self.npcs {
            if start_npc_wander(handle, npc, height) {
                clips.push((handle, WALK));
                continue;
            }
            let wander = &mut npc.wander;
            let Some(task) = &mut wander.task else {
                continue;
            };
            if let Some(clip) =
                task.tick_dwell(dt, wander.origin, wander.radius, height, rand::random)
            {
                if npc.animation != Some(clip) {
                    clips.push((handle, clip));
                }
                continue;
            }
            let current = npc.entity.transform().borrow().position();
            let mut next = current;
            let target = task.target;
            let arrived = task.advance(&mut next, &mut wander.anchor, dt, |step, side| {
                ground.resolve_npc_step(
                    [current.x, current.y, current.z],
                    [target.x, target.z],
                    step,
                    side,
                )
            });
            npc.entity.transform().borrow_mut().set_position(&next);
            if arrived {
                clips.push((handle, task.arrive(rand::random())));
            } else {
                set_npc_facing(npc, target.x - current.x, target.z - current.z);
            }
        }
        for (handle, clip) in clips {
            self.play_npc_anim(handle, clip, true);
        }
    }

    pub fn npc_stop_patrol(&mut self, handle: f64) {
        self.npc_set_patrol_paused(handle, true);
    }

    pub fn npc_continue_patrol(&mut self, handle: f64) {
        self.npc_set_patrol_paused(handle, false);
    }

    fn npc_set_patrol_paused(&mut self, handle: f64, paused: bool) {
        let handle = handle as i32;
        let Some(npc) = self.npcs.get_mut(&handle) else {
            log::warn!("PAL5: patrol control could not find NPC {handle}");
            return;
        };
        let stopped = npc
            .patrol
            .get_or_insert_with(NpcPatrol::default)
            .set_paused(paused);
        if stopped
            && npc.move_target.is_none()
            && npc.follow.is_none()
            && npc.turn_target.is_none()
            && npc.animation == Some(WALK)
        {
            self.play_npc_anim(handle, IDLE, true);
        }
    }

    fn update_patrols(&mut self, dt: f32) {
        let mut steps = Vec::new();
        for (&handle, npc) in &mut self.npcs {
            if let Some(step) = npc.advance_patrol(dt) {
                steps.push((handle, step));
            }
        }
        for (handle, step) in steps {
            let (point, clip) = match step {
                PatrolStep::Hold => (None, Some(IDLE)),
                PatrolStep::Arrive(x, z, idle) => (Some((x, z, None, 0.)), idle.then_some(IDLE)),
                PatrolStep::Move(x, z, dx, dz, step_dist) => {
                    (Some((x, z, Some((dx, dz)), step_dist)), Some(WALK))
                }
            };
            let npc = self.npcs.get_mut(&handle).unwrap();
            if let Some((x, z, facing, step_dist)) = point {
                let resolved = if let Some(ground) = self
                    .scene
                    .as_ref()
                    .and_then(|scene| scene.ground_collision())
                {
                    let pos = npc.entity.transform().borrow().position();
                    if facing.is_none() {
                        let y = ground.height_at(x, z, pos.y + 10_000.).unwrap_or(pos.y);
                        [x, y, z]
                    } else {
                        let side_pref = &mut npc.patrol.as_mut().unwrap().side_pref;
                        let Some(next) = ground.resolve_npc_step(
                            [pos.x, pos.y, pos.z],
                            [x, z],
                            step_dist,
                            side_pref,
                        ) else {
                            // Retail patrol on_blocked (0x7c7f30) is a no-op: hold position.
                            continue;
                        };
                        next
                    }
                } else {
                    let Some(y) = self.scene.as_ref().and_then(|scene| scene.height_at(x, z))
                    else {
                        log::warn!("PAL5: NPC {handle} patrol stopped: no surface at {x}, {z}");
                        npc.patrol = None;
                        continue;
                    };
                    [x, y, z]
                };
                npc.entity.transform().borrow_mut().set_position(&Vec3::new(
                    resolved[0],
                    resolved[1],
                    resolved[2],
                ));
                if let Some((dx, dz)) = facing {
                    set_npc_facing(npc, dx, dz);
                }
            }
            if let Some(clip) = clip
                && npc.animation != Some(clip)
            {
                self.play_npc_anim(handle, clip, true);
            }
        }
    }

    pub fn npc_create_monster(&mut self, monster_id: f64, handle: f64, x: f64, z: f64) {
        self.create_npc(monster_id, handle, x, z, NpcPlacement::Monster);
    }

    pub fn npc_create_object(&mut self, obj_id: f64, handle: f64, x: f64, z: f64, script_id: f64) {
        self.npc_create(obj_id, handle, x, z);
        let sid = script_id as u32;
        if sid > 0 {
            self.interactables.push(Interactable {
                handle: handle as i32,
                x: x as f32,
                z: z as f32,
                script_id: sid,
            });
        }
    }

    pub fn npc_create_chest(&mut self, handle: f64, x: f64, z: f64, script_id: f64) {
        // Default chest model id 2041 (or skip gracefully if absent).
        self.npc_create_object(2041.0, handle, x, z, script_id);
    }

    pub fn npc_dash_to(&mut self, handle: f64, x: f64, z: f64) -> f64 {
        self.npc_run_to(handle, x, z)
    }

    pub fn npc_attach_npc(&mut self, rider: f64, carrier: f64, x: f64, y: f64, z: f64) {
        let args = [rider, carrier, x, y, z].map(f64::trunc);
        if !args
            .iter()
            .all(|arg| (f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(arg))
        {
            log::warn!("PAL5Q: invalid npc.AttachNpc arguments");
            return;
        }
        let [rider, carrier, x, y, z] = args.map(|arg| arg as i32);
        if rider == carrier || !self.npcs.contains_key(&carrier) {
            log::warn!("PAL5Q: npc.AttachNpc has invalid carrier {carrier} for rider {rider}");
            return;
        }
        let Some(npc) = self.npcs.get_mut(&rider) else {
            log::warn!("PAL5Q: npc.AttachNpc could not find rider {rider}");
            return;
        };
        npc.carrier = Some(ActorCarrier {
            handle: carrier,
            offset: Vec3::new(x as f32, y as f32, z as f32),
        });
    }

    pub fn npc_follow(&mut self, handle: f64, target: f64) {
        if !handle.is_finite() || !target.is_finite() {
            return;
        }
        let handle = handle.trunc() as i32;
        let target = target.trunc() as i32;
        if handle == target || !self.npcs.contains_key(&target) {
            return;
        }
        self.start_npc_follow(handle, FollowTarget::Npc(target));
    }

    pub fn npc_follow_player(&mut self, handle: f64) {
        if !handle.is_finite() {
            log::warn!("PAL5: invalid npc.FollowPlayer handle {handle}");
            return;
        }
        let Some(&role) = self.party.first() else {
            log::warn!("PAL5: npc.FollowPlayer({handle}) has no active leader");
            return;
        };
        self.start_npc_follow(handle as i32, FollowTarget::Player(role));
    }

    fn start_npc_follow(&mut self, handle: i32, target: FollowTarget) {
        let Some(npc) = self.npcs.get_mut(&handle) else {
            log::warn!("PAL5: could not start following for unknown NPC {handle}");
            return;
        };
        if bind_follow(npc, Some(target), false) {
            self.play_npc_anim(handle, IDLE, true);
        }
    }

    fn rebind_leader_followers(&mut self, former: Option<i32>, selected: Option<i32>) {
        let Some(former) = former else {
            return;
        };
        let changed: Vec<_> = self
            .npcs
            .iter_mut()
            .filter_map(|(&handle, npc)| {
                rebind_leader_follow(npc, former, selected).then_some(handle)
            })
            .collect();
        for handle in changed {
            self.play_npc_anim(handle, IDLE, true);
        }
    }

    pub fn npc_set_follow_dist(&mut self, handle: f64, dist: f64) {
        if !handle.is_finite() {
            return;
        }
        let Some(dist) = follow_dist_from_lua(dist) else {
            return;
        };
        if let Some(npc) = self.npcs.get_mut(&(handle.trunc() as i32)) {
            npc.follow_dist = dist;
        }
    }

    fn update_follows(&mut self, dt: f32) {
        let mut followers: Vec<i32> = self
            .npcs
            .iter()
            .filter_map(|(&handle, npc)| npc.follow.is_some().then_some(handle))
            .collect();
        followers.sort_unstable();
        let leader = self
            .party
            .first()
            .map(|&role| (role, self.player_pos, self.player_move_mode));

        for handle in followers {
            let Some((pos, follow_dist, speed_scale, target)) =
                self.npcs.get(&handle).and_then(|npc| {
                    npc.follow.as_ref().map(|follow| {
                        (
                            npc.entity.transform().borrow().position(),
                            npc.follow_dist,
                            npc.speed_scale,
                            follow.target,
                        )
                    })
                })
            else {
                continue;
            };
            let pose = match target {
                FollowTarget::Player(role) if self.game == GameType::PAL5 => {
                    self.pal5_field_actors.active(role).and_then(|actor| {
                        if self.party.first() == Some(&role) {
                            target.pose(&self.npcs, leader)
                        } else {
                            Some((actor.position, actor.move_mode))
                        }
                    })
                }
                _ => target.pose(&self.npcs, leader),
            };
            let Some((target_pos, target_move_mode)) = pose else {
                if let Some(npc) = self.npcs.get_mut(&handle) {
                    npc.follow = None;
                }
                if matches!(target, FollowTarget::Player(_)) {
                    self.play_npc_anim(handle, IDLE, true);
                }
                continue;
            };

            let step = {
                let npc = self.npcs.get_mut(&handle).unwrap();
                npc.follow.as_mut().unwrap().advance(
                    self.game,
                    pos,
                    target_pos,
                    follow_dist,
                    target_move_mode,
                    speed_scale,
                    dt,
                )
            };

            let mut desired_clip = None;
            match step {
                FollowStep::WaitFace(dx, dz) => {
                    if let Some(npc) = self.npcs.get_mut(&handle) {
                        set_npc_facing(npc, dx, dz);
                    }
                }
                FollowStep::StopToIdle => {
                    desired_clip = Some(IDLE);
                }
                FollowStep::ChaseHold(clip) => {
                    desired_clip = Some(clip);
                }
                FollowStep::ChaseMove {
                    next_x,
                    next_z,
                    dx,
                    dz,
                    step_dist,
                    clip,
                    sync_move_mode,
                } => {
                    desired_clip = Some(clip);
                    let resolved = if let Some(ground) = self
                        .scene
                        .as_ref()
                        .and_then(|scene| scene.ground_collision())
                    {
                        let side_pref = &mut self
                            .npcs
                            .get_mut(&handle)
                            .unwrap()
                            .follow
                            .as_mut()
                            .unwrap()
                            .side_pref;
                        ground.resolve_npc_step(
                            [pos.x, pos.y, pos.z],
                            [next_x, next_z],
                            step_dist,
                            side_pref,
                        )
                    } else {
                        let y = self
                            .scene
                            .as_ref()
                            .and_then(|scene| scene.height_at(next_x, next_z))
                            .unwrap_or(pos.y);
                        Some([next_x, y, next_z])
                    };
                    if let Some(npc) = self.npcs.get_mut(&handle) {
                        if let Some(mode) = sync_move_mode {
                            npc.move_mode = mode;
                        }
                        if let Some(resolved) = resolved {
                            npc.entity.transform().borrow_mut().set_position(&Vec3::new(
                                resolved[0],
                                resolved[1],
                                resolved[2],
                            ));
                        }
                        set_npc_facing(npc, dx, dz);
                    }
                }
            }

            if let Some(clip) = desired_clip
                && self
                    .npcs
                    .get(&handle)
                    .is_some_and(|npc| npc.animation != Some(clip))
            {
                self.play_npc_anim(handle, clip, true);
            }
        }
    }

    pub fn npc_stop(&mut self, handle: f64) {
        if let Some(npc) = self.npcs.get_mut(&(handle as i32)) {
            npc.stop_motion();
        }
        self.play_npc_anim(handle as i32, IDLE, true);
    }

    pub fn npc_set_pos(&mut self, handle: f64, x: f64, z: f64) {
        let position = grounded_script_position(x, z, |x, z| self.scripted_placement_height(x, z));
        self.npc_set_pos_3d(
            handle,
            f64::from(position.x),
            f64::from(position.y),
            f64::from(position.z),
        );
    }

    pub fn npc_set_pos_3d(&mut self, handle: f64, x: f64, y: f64, z: f64) {
        if let Some(npc) = self.npcs.get_mut(&(handle as i32)) {
            npc.move_target = None;
            npc.entity
                .transform()
                .borrow_mut()
                .set_position(&Vec3::new(x as f32, y as f32, z as f32));
        }
    }

    pub fn npc_move_to(&mut self, handle: f64, x: f64, z: f64) -> f64 {
        self.start_npc_move(
            handle as i32,
            x.trunc() as f32,
            None,
            z.trunc() as f32,
            Some(WALK),
        )
    }

    pub fn npc_run_to(&mut self, handle: f64, x: f64, z: f64) -> f64 {
        self.start_npc_move(
            handle as i32,
            x.trunc() as f32,
            None,
            z.trunc() as f32,
            Some(RUN),
        )
    }

    pub fn npc_move_back_to(&mut self, handle: f64, x: f64, z: f64) -> f64 {
        self.start_npc_move(
            handle as i32,
            x.trunc() as f32,
            None,
            z.trunc() as f32,
            Some(WALK_BACK),
        )
    }

    pub fn npc_set_visible(&mut self, handle: f64, visible: f64) {
        if let Some(npc) = self.npcs.get_mut(&(handle as i32)) {
            npc.visible = visible != 0.0;
            npc.appear.state = AppearState::Idle;
            npc.appear.alpha = if npc.visible { 1.0 } else { 0.0 };
            super::attachments::sync_npc_visibility(npc);
        }
    }

    pub fn npc_set_appear_time(&mut self, handle: f64, seconds: f64) {
        let (handle, seconds) = (handle.trunc(), seconds.trunc());
        let range = f64::from(i32::MIN)..=f64::from(i32::MAX);
        if !range.contains(&handle) || !range.contains(&seconds) {
            log::warn!("PAL5: invalid npc.SetAppearTime({handle}, {seconds})");
            return;
        }
        let Some(npc) = self.npcs.get_mut(&(handle as i32)) else {
            log::warn!("PAL5: npc.SetAppearTime could not find NPC {handle}");
            return;
        };
        npc.appear.duration_secs = seconds as i32;
    }

    pub fn npc_set_appear(&mut self, handle: f64, mode: f64, wait: f64) -> f64 {
        if !handle.is_finite() || !mode.is_finite() || !wait.is_finite() {
            log::warn!("PAL5: invalid npc.SetAppear({handle}, {mode}, {wait})");
            return 0.0;
        }
        let handle = handle.trunc() as i32;
        let mode = mode.trunc() as i32;
        let wait = wait.trunc() as i32;
        let Some(npc) = self.npcs.get_mut(&handle) else {
            return 0.0;
        };
        let disappear_mode = if self.game == shared::GameType::PAL5Q {
            0
        } else {
            2
        };
        if mode == 1 {
            npc.visible = true;
            npc.appear.state = AppearState::Appearing;
            super::attachments::sync_npc_visibility(npc);
            0.0
        } else if mode == disappear_mode {
            npc.appear.state = AppearState::Disappearing;
            if self.game == shared::GameType::PAL5Q && wait != 0 {
                1.0
            } else {
                0.0
            }
        } else {
            0.0
        }
    }

    pub fn npc_disappear_done(&self, handle: f64) -> f64 {
        let done = self
            .npcs
            .get(&(handle.trunc() as i32))
            .is_none_or(|npc| npc.appear.state != AppearState::Disappearing);
        if done { 1.0 } else { 0.0 }
    }

    pub fn npc_set_se_visible(&mut self, handle: f64, visible: f64) {
        if let Some(npc) = self.npcs.get_mut(&(handle as i32)) {
            npc.se_visible = visible != 0.0;
            super::attachments::sync_npc_visibility(npc);
        }
    }

    pub fn npc_disable(&mut self, handle: f64) {
        self.npc_set_disabled(handle, true);
    }

    pub fn npc_enable(&mut self, handle: f64) {
        self.npc_set_disabled(handle, false);
    }

    fn npc_set_disabled(&mut self, handle: f64, disabled: bool) {
        let handle = handle as i32;
        let Some(npc) = self.npcs.get_mut(&handle) else {
            log::warn!("PAL5: DisableNpc: unknown npc handle {handle}");
            return;
        };
        npc.disabled = disabled;
    }

    pub fn map_clear_all_monsters(&mut self) {
        for handle in field_monster_handles(&self.npcs, &self.npc_contact_order) {
            self.npc_destroy(f64::from(handle));
        }
    }

    pub fn map_destroy_monster(&mut self, handle: f64) {
        let handle = handle.trunc();
        if !(f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&handle) {
            log::warn!("PAL5Q: invalid map.DestroyMonster handle {handle}");
            return;
        }
        if self
            .npcs
            .get(&(handle as i32))
            .is_some_and(|npc| npc.field_monster)
        {
            self.npc_destroy(handle);
        }
    }

    pub fn npc_destroy(&mut self, handle: f64) {
        let handle = handle as i32;
        if self
            .player_carrier
            .as_ref()
            .is_some_and(|carrier| carrier.handle == handle)
        {
            self.player_detach_npc();
        }
        self.interactables.retain(|item| item.handle != handle);
        for npc in self.npcs.values_mut() {
            if npc.carrier.is_some_and(|carrier| carrier.handle == handle) {
                npc.carrier = None;
            }
            if npc
                .follow
                .as_ref()
                .is_some_and(|follow| follow.target == FollowTarget::Npc(handle))
            {
                npc.follow = None;
            }
        }
        if let Some(npc) = self.npcs.remove(&handle) {
            self.npc_contact_order.retain(|entry| *entry != handle);
            npc.entity.set_visible(false);
        }
    }

    pub fn npc_set_collision_type(&mut self, handle: f64, mask: f64) {
        if let Some(npc) = self.npcs.get_mut(&(handle as i32)) {
            npc.collision_mask = mask as i32;
        }
    }

    pub fn npc_is_created(&mut self, handle: f64) -> f64 {
        self.npcs.contains_key(&(handle as i32)) as i32 as f64
    }

    pub fn npc_is_arrive(&self, handle: f64, x: f64, z: f64) -> f64 {
        let (x, z) = (x as f32, z as f32);
        if !handle.is_finite() || !x.is_finite() || !z.is_finite() {
            log::warn!("PAL5: invalid npc.IsArrive arguments ({handle}, {x}, {z})");
            return 0.0;
        }
        let Some(npc) = self.npcs.get(&(handle as i32)) else {
            log::warn!("PAL5: npc.IsArrive could not find NPC {handle}");
            return 0.0;
        };
        let position = npc.entity.transform().borrow().position();
        scripted_arrival_query(Some(position), x, z, |x, z| {
            self.scripted_arrival_query_height(x, z, 100_000.0)
        })
    }

    fn scripted_arrival_query_height(&self, x: f32, z: f32, ray_top: f32) -> f32 {
        self.scene
            .as_ref()
            .and_then(|scene| {
                let ground = scene.ground_collision()?;
                Some(ground.scripted_arrival_query_height(x, z, ray_top, scene.server_map()))
            })
            .unwrap_or(0.0)
    }

    pub fn npc_at(&self, handle: f64, x: f64, y: Option<f64>, z: f64) -> bool {
        let npc = self.npcs.get(&((handle as f32).trunc() as i32));
        position_wait_ready(
            npc.map(|npc| npc.entity.transform().borrow().position()),
            npc.is_some_and(|npc| npc.move_target.is_some()),
            x,
            y,
            z,
            5.0,
        )
    }

    pub fn npc_animation_done(&self, handle: f64) -> bool {
        let Some(npc) = self.npcs.get(&(handle as i32)) else {
            return true;
        };
        npc_armature(&npc.entity).map_or(true, |armature| {
            matches!(
                armature.animation_state(),
                radiance::components::mesh::skinned_mesh::AnimationState::Stopped
                    | radiance::components::mesh::skinned_mesh::AnimationState::Paused
                    | radiance::components::mesh::skinned_mesh::AnimationState::NoAnimation
            ) || armature
                .inner::<radiance::components::mesh::skinned_mesh::ArmatureComponent>()
                .animation_looping()
        })
    }

    pub fn npc_set_speed(&mut self, handle: f64, speed: f64) {
        if let Some(npc) = self.npcs.get_mut(&(handle as i32)) {
            if speed.is_finite() && speed > 0.0 {
                npc.speed_scale = speed as f32;
            }
        }
    }

    pub fn npc_set_anim_speed(&mut self, handle: f64, speed: f64) {
        let Some(rate) = anim_speed_from_lua(speed) else {
            log::warn!("PAL5: invalid npc.SetAnimSpeed({handle}, {speed})");
            return;
        };
        if let Some(npc) = self.npcs.get(&(handle.trunc() as i32)) {
            npc.anim_speed.set(rate);
        }
    }

    pub fn npc_set_anim(&mut self, handle: f64, animation_id: f64) {
        self.play_npc_anim_with_repeat(handle as i32, animation_id as i32, None);
    }

    pub(in crate::openpal5) fn seek_harbor_hull_capture(&mut self, time: f32) -> bool {
        const SHIP: i32 = 527;
        if !self
            .npcs
            .get(&SHIP)
            .is_some_and(|npc| npc.source_id == 3149 && npc.model_id == 13581)
        {
            return false;
        }
        if !self.play_npc_anim_with_repeat(SHIP, 0, None) {
            return false;
        }
        let Some(armature) = npc_armature(&self.npcs[&SHIP].entity) else {
            return false;
        };
        armature
            .inner::<ArmatureComponent>()
            .seek_sampled_animation(time);
        true
    }

    fn play_npc_anim(&mut self, handle: i32, animation_id: i32, looping: bool) {
        self.play_npc_anim_with_repeat(handle, animation_id, Some(u32::from(!looping)));
    }

    fn play_npc_anim_with_repeat(
        &mut self,
        handle: i32,
        animation_id: i32,
        repeat_override: Option<u32>,
    ) -> bool {
        let Some(npc) = self.npcs.get_mut(&handle) else {
            return false;
        };
        let Some(clip) = self.asset_loader.role_animation(npc.model_id, animation_id) else {
            log::debug!(
                "PAL5: model {} has no animation {animation_id}",
                npc.model_id
            );
            return false;
        };
        let path = &clip.path;
        let repeat_count = repeat_override.unwrap_or(clip.repeat_count);
        match load_anm(self.asset_loader.vfs(), format!("/Model/{path}")) {
            Ok(keyframes) => {
                if let Some(armature) = npc_armature(&npc.entity) {
                    armature.set_animation(keyframes, vec![]);
                    armature.set_looping(repeat_count == 0);
                    armature.set_repeat_count(repeat_count);
                    armature.set_hold_end(repeat_count != 0);
                    armature.play();
                    npc.animation = Some(animation_id);
                    npc.next_animation = None;
                    return true;
                } else {
                    log::warn!("PAL5: npc {handle} has no armature for animation {animation_id}");
                }
            }
            Err(e) => log::warn!("PAL5: animation {animation_id} ('{path}') failed: {e}"),
        }
        false
    }

    fn start_npc_move(
        &mut self,
        handle: i32,
        x: f32,
        explicit_y: Option<f32>,
        z: f32,
        locomotion: Option<i32>,
    ) -> f64 {
        let y = explicit_y.unwrap_or_else(|| self.scripted_placement_height(x, z));
        let skipping = self.cutscene_skipping();
        let Some(npc) = self.npcs.get_mut(&handle) else {
            log::warn!("PAL5: scripted movement could not find NPC {handle}");
            return 0.0;
        };
        let target = Vec3::new(x, y, z);
        if skipping {
            npc.snap_scripted_move(target, locomotion.is_some_and(|clip| clip != WALK_BACK));
            return 1.0;
        }
        let movement = if let Some(clip) = locomotion {
            NpcMove::locomotion(target, self.game, clip, npc.speed_scale)
        } else {
            NpcMove {
                target,
                speed: player_locomotion_speed(self.game, false, npc.speed_scale),
                grounded: None,
            }
        };
        let clip = npc.start_scripted_move(movement);
        self.play_npc_anim(handle, clip, true);
        1.0
    }

    pub fn npc_float_to(&mut self, handle: f64, x: f64, y: f64, z: f64) -> f64 {
        self.start_npc_move(
            handle as i32,
            x as i32 as f32,
            Some(y as i32 as f32),
            z as i32 as f32,
            None,
        )
    }

    pub fn npc_set_at(&mut self, handle: f64, x: f64, z: f64) {
        let handle = handle as i32;
        if let Some(npc) = self.npcs.get_mut(&handle) {
            let was_turning = npc.turn_target.take().is_some();
            set_npc_facing(npc, x as f32, z as f32);
            if was_turning && npc.animation == Some(WALK) && npc.move_target.is_none() {
                self.play_npc_anim(handle, IDLE, true);
            }
        }
    }

    pub fn npc_set_rot(&mut self, handle: f64, angle: f64) {
        let Some(angle_deg) = rot_degrees_from_lua(angle) else {
            log::warn!("PAL5: invalid npc.SetRot({handle}, {angle})");
            return;
        };
        if !handle.is_finite() {
            log::warn!("PAL5: invalid npc.SetRot({handle}, {angle})");
            return;
        }
        let handle = handle.trunc() as i32;
        if let Some(npc) = self.npcs.get_mut(&handle) {
            rotate_npc_yaw(npc, angle_deg);
        }
    }

    pub fn npc_get_at(&self, handle: f64) -> (f64, f64) {
        self.npcs
            .get(&(handle as i32))
            .map(|n| (n.facing.x as f64, n.facing.z as f64))
            .unwrap_or((0.0, 1.0))
    }

    pub fn player_get_at(&self) -> (f64, f64) {
        (
            f64::from(self.player_facing.x),
            f64::from(self.player_facing.z),
        )
    }

    pub fn npc_get_pos(&self, handle: f64) -> Vec3 {
        self.npc_for_query(handle, "npc.GetPos")
            .map(|npc| npc.entity.transform().borrow().position())
            .unwrap_or_else(|| Vec3::new(0.0, 0.0, 0.0))
    }

    pub fn npc_get_visible(&self, handle: f64) -> f64 {
        self.npc_for_query(handle, "npc.GetVisible")
            .map_or(0.0, |npc| f64::from(u8::from(npc.visible)))
    }

    pub fn npc_is_fly(&self, handle: f64) -> f64 {
        self.npc_template_number(handle, "npc.IsFly", AssetLoader::npc_flight_flag)
    }

    pub fn global_get_monster_pic_id(&self, handle: f64) -> f64 {
        self.npc_template_number(
            handle,
            "global.GetMonsterPicID",
            AssetLoader::npc_portrait_id,
        )
    }

    pub fn npc_get_monster_pic(&self, template: f64) -> Option<i32> {
        let portrait =
            super::title_arg(template).and_then(|id| self.asset_loader.npc_portrait_id(id));
        if portrait.is_none() {
            log::warn!("PAL5: npc.GetMonsterPic could not find template {template}");
        }
        portrait
    }

    fn npc_template_number(
        &self,
        handle: f64,
        command: &str,
        getter: fn(&AssetLoader, i32) -> Option<i32>,
    ) -> f64 {
        let Some(npc) = self.npc_for_query(handle, command) else {
            return 0.0;
        };
        match getter(&self.asset_loader, npc.source_id) {
            Some(value) => f64::from(value),
            None => {
                log::warn!(
                    "PAL5: {command} could not find template {} for NPC {handle}",
                    npc.source_id
                );
                0.0
            }
        }
    }

    pub fn npc_get_template_id(&self, handle: f64) -> f64 {
        self.npc_for_query(handle, "npc.GetTemplateID")
            .map_or(0.0, |npc| f64::from(npc.source_id))
    }

    pub fn npc_get_current_anim(&self, handle: f64) -> f64 {
        self.npc_for_query(handle, "npc.GetCurrentAnim")
            .and_then(|npc| {
                let state = npc_armature(&npc.entity)?.animation_state();
                active_animation_id(npc.animation, state)
            })
            .map_or(-1.0, f64::from)
    }

    pub fn npc_get_script_id(&self, handle: f64) -> f64 {
        if self.npc_for_query(handle, "npc.GetScriptID").is_none() {
            return 0.0;
        }
        self.interactables
            .iter()
            .find(|object| object.handle == handle as i32)
            .map_or(0.0, |object| f64::from(object.script_id))
    }

    fn npc_for_query(&self, handle: f64, command: &str) -> Option<&Npc> {
        let npc = handle
            .is_finite()
            .then(|| self.npcs.get(&(handle as i32)))
            .flatten();
        if npc.is_none() {
            log::warn!("PAL5: {command} could not find NPC {handle}");
        }
        npc
    }

    pub fn npc_get_current_id(&self) -> f64 {
        f64::from(self.last_interaction_handle)
    }

    pub fn npc_turn_to_player(&mut self, handle: f64) {
        self.npc_turn_to_pos(handle, self.player_pos.x as f64, self.player_pos.z as f64);
    }

    pub fn npc_turn_to(&mut self, handle: f64, x: f64, z: f64) {
        let handle = handle as i32;
        let Some(npc) = self.npcs.get_mut(&handle) else {
            return;
        };
        let (x, z) = (x as f32, z as f32);
        if !has_facing(x, z) {
            return;
        }
        let target = x.atan2(z);
        let yaw = npc.facing.x.atan2(npc.facing.z);
        if yaw_delta(yaw, target).abs() <= 1e-4 {
            self.npc_set_at(handle as f64, x as f64, z as f64);
            return;
        }
        npc.turn_target = Some(target);
        npc.wander.task = None;
        // The native turn state selects the model's walk action, then idles.
        if npc.animation != Some(WALK) {
            self.play_npc_anim(handle, WALK, true);
        }
    }

    pub fn npc_set_at_pos(&mut self, handle: f64, x: f64, z: f64) {
        if let Some(pos) = self.npc_position(handle) {
            self.npc_set_at(handle, x - pos.x as f64, z - pos.z as f64);
        }
    }

    pub fn npc_set_head_rot(&mut self, handle: f64, x: f64, y: f64, speed: f64) {
        let angles = [x.trunc() as f32, y.trunc() as f32];
        let speed = speed.trunc() as f32 * (180.0 / 100.0);
        if !angles.iter().all(|angle| angle.is_finite()) || !speed.is_finite() {
            log::warn!("PAL5: invalid npc.SetHeadRot({handle}, {x}, {y}) or speed");
            return;
        }
        let Some(npc) = self.npcs.get_mut(&(handle as i32)) else {
            return;
        };
        if npc.head_turn.is_none() {
            let Some(bone) = npc_armature(&npc.entity)
                .and_then(|armature| {
                    armature
                        .inner::<ArmatureComponent>()
                        .frame_for_bone_id(HEAD_BONE_ID)
                })
                .and_then(|head| head.get_component(IHAnimBoneComponent::uuid()))
                .and_then(|component| component.query_interface::<IHAnimBoneComponent>())
            else {
                return;
            };
            npc.head_turn = Some(HeadTurn {
                bone,
                angles: [0.0; 2],
                target: angles,
                speed,
            });
        }
        let turn = npc.head_turn.as_mut().unwrap();
        turn.target = angles;
        turn.speed = speed;
        turn.update(0.0);
    }

    pub fn npc_set_head_rot_to(&mut self, handle: f64, target: f64, speed: f64) {
        let (Some(from), Some(to), Some(npc)) = (
            self.npc_position(handle),
            self.npc_position(target),
            self.npcs.get(&(handle as i32)),
        ) else {
            return;
        };
        let delta = Vec3::sub(&to, &from);
        if !has_facing(delta.x, delta.z) {
            return;
        }
        let yaw = yaw_delta(npc.facing.x.atan2(npc.facing.z), delta.x.atan2(delta.z));
        let facing = npc.facing.x * delta.x + npc.facing.z * delta.z;
        let angle = (facing / delta.norm()).clamp(-1.0, 1.0).acos().to_degrees();
        self.npc_set_head_rot(handle, angle.copysign(yaw) as f64, 0.0, speed);
    }

    pub fn npc_head_turn_done(&self, handle: f64) -> f64 {
        let done = self
            .npcs
            .get(&(handle as i32))
            .and_then(|npc| npc.head_turn.as_ref())
            .is_none_or(|turn| turn.angles == turn.target);
        if done { 1.0 } else { 0.0 }
    }

    pub fn npc_turn_to_npc(&mut self, handle: f64, other: f64) {
        if let Some(target) = self.npc_position(other) {
            self.npc_turn_to_pos(handle, target.x as f64, target.z as f64);
        }
    }

    pub fn npc_turn_to_pos(&mut self, handle: f64, x: f64, z: f64) {
        if let Some(pos) = self.npc_position(handle) {
            self.npc_turn_to(handle, x - pos.x as f64, z - pos.z as f64);
        }
    }

    pub fn npc_add_anim_chain(&mut self, handle: f64, current: f64, next: f64) {
        let Some(npc) = self.npcs.get_mut(&(handle as i32)) else {
            return;
        };
        if npc.animation == Some(current as i32) {
            npc.next_animation = Some(next as i32);
        }
    }

    pub fn npc_turn_done(&self, handle: f64) -> bool {
        self.npcs
            .get(&(handle as i32))
            .is_none_or(|npc| npc.turn_target.is_none())
    }

    fn npc_position(&self, handle: f64) -> Option<Vec3> {
        self.npcs
            .get(&(handle as i32))
            .map(|npc| npc.entity.transform().borrow().position())
    }
}

fn has_facing(x: f32, z: f32) -> bool {
    let length_squared = x * x + z * z;
    length_squared.is_finite() && length_squared > 1e-8
}

fn position_wait_ready(
    position: Option<Vec3>,
    moving: bool,
    x: f64,
    y: Option<f64>,
    z: f64,
    radius: f32,
) -> bool {
    let Some(position) = position.filter(|_| !moving) else {
        return false;
    };
    let y = y
        .map(|y| (y as f32).trunc())
        .filter(|&y| y > -99_998.0)
        .unwrap_or(position.y);
    let target = Vec3::new((x as f32).trunc(), y, (z as f32).trunc());
    Vec3::sub(&target, &position).norm() < radius
}

fn scripted_arrival_query(
    position: Option<Vec3>,
    x: f32,
    z: f32,
    height: impl FnOnce(f32, f32) -> f32,
) -> f64 {
    let Some(position) = position else { return 0.0 };
    let target = Vec3::new(x, height(x, z), z);
    f64::from(u8::from(Vec3::sub(&target, &position).norm() < 5.0))
}

fn set_npc_facing(npc: &mut Npc, x: f32, z: f32) {
    if has_facing(x, z) {
        npc.facing = Vec3::normalized(&Vec3::new(x, 0.0, z));
        let pos = npc.entity.transform().borrow().position();
        npc.entity
            .transform()
            .borrow_mut()
            .look_at(&actor_look_target(&pos, &npc.facing))
            .scale_local(&npc.model_scale);
    }
}

fn rot_degrees_from_lua(angle: f64) -> Option<f32> {
    angle.is_finite().then_some(angle.trunc() as i32 as f32)
}

fn rotate_npc_yaw(npc: &mut Npc, angle_deg: f32) {
    let (sin, cos) = angle_deg.to_radians().sin_cos();
    let x = npc.facing.x * cos + npc.facing.z * sin;
    let z = -npc.facing.x * sin + npc.facing.z * cos;
    set_npc_facing(npc, x, z);
}

fn yaw_delta(from: f32, to: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    (to - from + PI).rem_euclid(TAU) - PI
}

fn advance_npc_turn(npc: &mut Npc, max_step: f32) -> bool {
    let Some(target) = npc.turn_target else {
        return false;
    };
    let yaw = npc.facing.x.atan2(npc.facing.z);
    let delta = yaw_delta(yaw, target);
    let done = delta.abs() <= max_step;
    let next = if done {
        target
    } else {
        yaw + delta.clamp(-max_step, max_step)
    };
    set_npc_facing(npc, next.sin(), next.cos());
    if done {
        npc.turn_target = None;
    }
    done
}

fn move_space_radius(radius: f64) -> Option<f32> {
    let radius = radius.trunc();
    (f64::from(i32::MIN)..=f64::from(i32::MAX))
        .contains(&radius)
        .then_some(radius as i32 as f32)
}

fn start_npc_wander(
    handle: i32,
    npc: &mut Npc,
    height: impl FnMut(f32, f32, f32) -> Option<f32>,
) -> bool {
    match npc.try_start_wander(height, rand::random) {
        Ok(started) => started,
        Err(count) => {
            log::warn!("PAL5: NPC {handle} cannot wander with only {count} grounded directions");
            false
        }
    }
}

pub(super) fn actor_look_target(position: &Vec3, forward: &Vec3) -> Vec3 {
    Vec3::new(position.x - forward.x, position.y, position.z - forward.z)
}

fn anim_speed_from_lua(speed: f64) -> Option<f32> {
    if !speed.is_finite() {
        return None;
    }
    let percent = speed.trunc() as i32;
    (percent >= 0).then_some(percent as f32 / 100.0)
}

pub(super) fn clamp_player_speed_scale(scale: f32) -> f32 {
    if scale.is_finite() {
        scale.clamp(0.0, PLAYER_SPEED_SCALE_MAX)
    } else {
        1.0
    }
}

fn player_speed_scale_from_lua(speed: f64) -> Option<f32> {
    if !speed.is_finite() || speed < 0.0 {
        return None;
    }
    Some((speed as f32).clamp(0.0, PLAYER_SPEED_SCALE_MAX))
}

fn player_move_mode_from_lua(mode: f64) -> Option<i32> {
    mode.is_finite().then_some(mode.trunc() as i32)
}

fn player_is_walk_mode(move_mode: i32) -> bool {
    move_mode == 0
}

fn camera_relative_move(eye: Vec3, look: Vec3, forward: f32, right: f32) -> Vec3 {
    let flat = Vec3::new(look.x - eye.x, 0.0, look.z - eye.z);
    let (ahead, screen_right) = if flat.norm2() > 1e-6 {
        let ahead = Vec3::normalized(&flat);
        // Radiance's camera looks down local -Z.
        (ahead, Vec3::cross(&ahead, &Vec3::UP))
    } else {
        (Vec3::new(0.0, 0.0, 1.0), Vec3::new(1.0, 0.0, 0.0))
    };
    Vec3::normalized(&Vec3::add(
        &Vec3::scalar_mul(forward, &ahead),
        &Vec3::scalar_mul(right, &screen_right),
    ))
}

fn player_locomotion_anim(walk: bool) -> i32 {
    if walk { WALK } else { RUN }
}

fn player_locomotion_speed(game: shared::GameType, walk: bool, scale: f32) -> f32 {
    player_locomotion_base(game, walk) * clamp_player_speed_scale(scale)
}

fn player_locomotion_base(game: GameType, walk: bool) -> f32 {
    if walk {
        ACTOR_WALK_SPEED
    } else if game == shared::GameType::PAL5Q {
        PAL5Q_PLAYER_RUN_SPEED
    } else {
        PAL5_PLAYER_RUN_SPEED
    }
}

fn equipped_field_speed_scale(
    game: GameType,
    in_field: bool,
    role: Option<i32>,
    equipped: &EquippedTitles,
    scale: f32,
) -> Option<f32> {
    if game != GameType::PAL5Q || !in_field {
        return None;
    }
    let multiplier = match equipped.get(role?)? {
        6057 => 1.10,
        6058 => 1.05,
        _ => return None,
    };
    Some((f64::from(clamp_player_speed_scale(scale)) * multiplier) as f32)
}

fn collect_npc_contact_footprints(
    npcs: &HashMap<i32, Npc>,
    creation_order: &[i32],
    mut extents: impl FnMut(i32) -> Option<[f32; 2]>,
) -> Vec<ActorFootprint> {
    creation_order
        .iter()
        .filter_map(|handle| {
            let npc = npcs.get(handle)?;
            if npc.collision_mask & 1 == 0 {
                return None;
            }
            let extents = extents(npc.source_id)?;
            let position = npc.entity.transform().borrow().position();
            actor_footprint(&npc.entity, position, extents)
        })
        .collect()
}

fn actor_footprint(
    entity: &ComRc<IEntity>,
    position: Vec3,
    extents: [f32; 2],
) -> Option<ActorFootprint> {
    let transform = entity.transform();
    let transform = transform.borrow();
    let m = transform.matrix();
    let axis = |column| [m[0][column], m[1][column], m[2][column]];
    ActorFootprint::new(
        [position.x, position.y, position.z],
        [axis(0), axis(2)],
        extents,
    )
}

fn field_monster_handles(npcs: &HashMap<i32, Npc>, order: &[i32]) -> Vec<i32> {
    order
        .iter()
        .copied()
        .filter(|handle| npcs.get(handle).is_some_and(|npc| npc.field_monster))
        .collect()
}

fn npc_armature(entity: &ComRc<IEntity>) -> Option<ComRc<IArmatureComponent>> {
    entity
        .get_component(IArmatureComponent::uuid())
        .and_then(|component| component.query_interface::<IArmatureComponent>())
}

fn active_animation_id(
    animation: Option<i32>,
    state: radiance::components::mesh::skinned_mesh::AnimationState,
) -> Option<i32> {
    use radiance::components::mesh::skinned_mesh::AnimationState;
    animation.filter(|&id| id >= 0 && matches!(state, AnimationState::Playing))
}

#[cfg(test)]
#[test]
fn npc_animation_query_excludes_held_end_poses() {
    use radiance::components::mesh::skinned_mesh::AnimationState;

    assert_eq!(
        active_animation_id(Some(0), AnimationState::Playing),
        Some(0)
    );
    assert_eq!(active_animation_id(Some(2), AnimationState::Paused), None);
    assert_eq!(active_animation_id(Some(2), AnimationState::Stopped), None);
    assert_eq!(active_animation_id(None, AnimationState::Playing), None);
}

fn play_npc_startup_clips(
    game: shared::GameType,
    default: Option<i32>,
    mut play: impl FnMut(i32, Option<u32>) -> bool,
) {
    let mut started = false;
    if let Some(default) = default {
        started = play(default, None);
        // PAL5 issues a separate zero request after its optional default.
        if game == shared::GameType::PAL5 && default != 0 {
            started |= play(0, None);
        }
    }
    if !started {
        play(IDLE, Some(0));
    }
}

fn grounded_script_position(x: f64, z: f64, height: impl FnOnce(f32, f32) -> f32) -> Vec3 {
    let (x, z) = (x.trunc() as f32, z.trunc() as f32);
    Vec3::new(x, height(x, z), z)
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance::scene::CoreEntity;

    #[test]
    fn grounded_lua_placement_queries_the_truncated_coordinates() {
        let position = grounded_script_position(2.999_999_99, -3.999_999_99, |x, z| {
            assert_eq!((x, z), (2.0, -3.0));
            64.5
        });
        assert_eq!((position.x, position.y, position.z), (2.0, 64.5, -3.0));
    }

    #[test]
    fn exploration_right_and_left_follow_the_rendered_camera_basis() {
        let eye = Vec3::new(8.0, 5.0, -2.0);
        for look in [Vec3::new(9.0, 0.0, 4.0), Vec3::new(-4.0, 0.0, -3.0)] {
            let mut camera = Transform::new();
            camera.set_position(&eye).look_at(&look);
            let m = camera.matrix();
            let screen_right = Vec3::new(m[0][0], m[1][0], m[2][0]);
            let right = camera_relative_move(eye, look, 0.0, 1.0);
            let left = camera_relative_move(eye, look, 0.0, -1.0);
            assert!(Vec3::dot(&right, &screen_right) > 0.999);
            assert!(Vec3::dot(&left, &screen_right) < -0.999);
            let diagonal = camera_relative_move(eye, look, 1.0, 1.0);
            assert!((diagonal.norm() - 1.0).abs() < 1e-6);
            assert!(Vec3::dot(&diagonal, &Vec3::sub(&look, &eye)) > 0.0);
        }
    }

    #[test]
    fn npc_startup_falls_back_to_looping_idle_when_no_factory_clip_starts() {
        use shared::GameType::{PAL5, PAL5Q};

        for (game, default, started_clip, expected) in [
            (PAL5Q, Some(0), IDLE, vec![(0, None), (IDLE, Some(0))]),
            (
                PAL5,
                Some(219),
                IDLE,
                vec![(219, None), (0, None), (IDLE, Some(0))],
            ),
            (PAL5, Some(219), 219, vec![(219, None), (0, None)]),
            (PAL5, Some(219), 0, vec![(219, None), (0, None)]),
            (PAL5Q, Some(219), 219, vec![(219, None)]),
            (PAL5Q, Some(0), 0, vec![(0, None)]),
            (PAL5Q, None, IDLE, vec![(IDLE, Some(0))]),
        ] {
            let mut requests = Vec::new();
            play_npc_startup_clips(game, default, |clip, repeat| {
                requests.push((clip, repeat));
                clip == started_clip
            });
            assert_eq!(requests, expected, "{game:?} default {default:?}");
        }
    }

    #[test]
    fn npc_position_wait_uses_a_strict_radius_and_keeps_explicit_zero_height() {
        let end = Some(Vec3::new(2705.0, 20.0, 1103.0));
        assert!(position_wait_ready(end, false, 2705.0, None, 1100.0, 5.0));
        assert!(!position_wait_ready(end, false, 2709.0, None, 1100.0, 5.0));
        assert!(!position_wait_ready(
            end,
            false,
            2705.0,
            Some(0.0),
            1103.0,
            5.0
        ));
        assert!(position_wait_ready(
            end,
            false,
            2705.0,
            Some(-99_998.0),
            1103.0,
            5.0
        ));
        assert!(!position_wait_ready(
            end,
            false,
            2705.0,
            Some(-99_997.0),
            1103.0,
            5.0
        ));
        assert!(!position_wait_ready(None, false, 2705.0, None, 1103.0, 5.0));
        assert!(!position_wait_ready(end, true, 2705.0, None, 1103.0, 5.0));
    }

    #[test]
    fn player_position_wait_requires_movement_to_finish_within_one_unit() {
        let end = Some(Vec3::new(-3.0, 20.0, 4.0));
        assert!(position_wait_ready(end, false, -3.9, None, 4.9, 1.0));
        assert!(!position_wait_ready(end, true, -3.0, None, 4.0, 1.0));
        assert!(!position_wait_ready(end, false, -4.0, None, 4.0, 1.0));
        assert!(!position_wait_ready(
            Some(Vec3::new(-3.8, 20.0, 4.8)),
            false,
            -3.0,
            None,
            4.0,
            1.0,
        ));
    }

    #[test]
    fn float_to_keeps_subunit_vertical_delta_until_final_snap() {
        let current = Vec3::new(0.0, 3.5, 0.0);
        let target = Vec3::new(30.0, 4.0, 40.0);
        let next = float_to_step(current, target, 100.0).unwrap();
        assert_eq!([next.x, next.y, next.z], [target.x, current.y, target.z]);
        assert!(float_to_step(next, target, 1.0).is_none());
    }

    #[test]
    fn named_pal5_backward_task_advances_without_a_model_or_leader_motion() {
        let mut actors = Pal5FieldActors::default();
        let leader = Vec3::new(20.0, 4.0, 120.0);
        let other = Vec3::new(180.0, 2.0, 40.0);
        assert!(actors.enter(1, leader, true));
        assert!(actors.enter(2, other, true));
        assert!(!actors.enter(2, leader, true));
        actors.active_mut(2).unwrap().speed_scale = 0.5;
        assert!(actors.move_back_to(2, Vec3::new(280.0, 9.0, 40.0)));
        let actor = actors.active_mut(2).unwrap();
        actor.speed_scale = 2.0;
        let (facing, clip) = actor
            .advance_movement(
                0.5,
                |current, [x, z], _| Some(Vec3::new(current.x + x, 7.0, current.z + z)),
                |_, _| unreachable!(),
            )
            .unwrap();
        assert_eq!((facing.x, facing.z, clip), (-100.0, 0.0, WALK_BACK));
        assert_eq!(
            (actor.position.x, actor.position.y, actor.position.z),
            (205.0, 7.0, 40.0)
        );
        assert!(actor.movement.is_some());
        assert_eq!(
            Vec3::sub(&actors.active(1).unwrap().position, &leader).norm2(),
            0.0
        );
        assert!(actors.active(1).unwrap().movement.is_none());
    }

    #[test]
    fn pal5_backward_lookup_rejects_missing_and_removed_roles_until_reactivated() {
        let mut actors = Pal5FieldActors::default();
        let origin = Vec3::new(50.0, 0.0, 20.0);
        let destination = Vec3::new(100.0, 0.0, 20.0);
        assert!(!actors.enter(2, origin, false));
        assert!(!actors.move_back_to(2, destination));
        assert!(actors.enter(2, origin, true));
        assert!(actors.move_back_to(2, destination));
        assert!(actors.remove_from_field(2));
        assert!(actors.active(2).is_none());
        assert!(!actors.move_back_to(2, origin));
        assert!(actors.enter(2, origin, false));
        let actor = actors.active_mut(2).unwrap();
        assert_eq!(
            Vec3::sub(&actor.movement.unwrap().0, &destination).norm2(),
            0.0
        );
        let (_, clip) = actor
            .advance_movement(0.25, |_, _, _| None, |_, _| unreachable!())
            .unwrap();
        assert_eq!(clip, IDLE);
        assert_eq!(Vec3::sub(&actor.position, &origin).norm2(), 0.0);
        assert!(actor.movement.is_none());
    }

    #[test]
    fn backward_player_move_captures_rate_and_faces_away_from_its_travel() {
        let travel = Vec3::new(3.0, 0.0, -4.0);
        for (game, expected_rate) in [(GameType::PAL5, 150.0), (GameType::PAL5Q, 180.0)] {
            let motion = PlayerScriptedMove::backward(game, 1.5);
            let (rate, clip, facing) = motion.locomotion(game, true, 0.5, travel);
            assert_eq!(rate, expected_rate);
            assert_eq!(clip, 251);
            assert_eq!([facing.x, facing.z], [-3.0, 4.0]);
        }

        let (rate, clip, facing) =
            PlayerScriptedMove::default().locomotion(GameType::PAL5Q, true, 0.5, travel);
        assert_eq!((rate, clip), (20.0, WALK));
        assert_eq!([facing.x, facing.z], [3.0, -4.0]);
    }

    #[test]
    fn blocked_scripted_movement_cancels_leader_but_times_out_ordinary_npc() {
        use BlockedScriptedStep::{Arrive, Cancel, Retry};

        let mut leader = ScriptedGroundMove::default();
        assert_eq!(leader.on_blocked(true, 0.1), Cancel);
        assert_eq!(leader.on_blocked(true, 3.0), Cancel);

        let mut npc = ScriptedGroundMove::default();
        assert_eq!(npc.on_blocked(false, 2.75), Retry);
        assert_eq!(npc.on_blocked(false, 0.125), Retry);
        assert_eq!(npc.on_blocked(false, 0.125), Arrive);
    }

    #[test]
    fn npc_small_accepted_steps_share_the_full_obstruction_timer() {
        use BlockedScriptedStep::{Arrive, Retry};

        let fresh_move = || {
            NpcMove::locomotion(Vec3::new(5.0, 0.0, 0.0), GameType::PAL5, WALK, 1.0)
                .grounded
                .unwrap()
        };
        let mut anchors = NpcMoveAnchors::default();
        let mut motion = fresh_move();
        assert_eq!(motion.step.on_blocked(false, 2.5), Retry);
        assert!(!motion.accepted_step_times_out(&mut anchors, Vec3::new(0.5, 0.0, 0.0), 0.25));
        assert!(motion.accepted_step_times_out(&mut anchors, Vec3::new(0.25, 0.0, 0.0), 0.25));

        let mut motion = fresh_move();
        assert!(!motion.accepted_step_times_out(&mut anchors, Vec3::new(0.25, 0.0, 0.0), 2.75));
        assert_eq!(motion.step.on_blocked(false, 0.25), Arrive);
    }

    #[test]
    fn npc_progress_resets_at_one_xyz_unit_from_the_saved_anchor() {
        let mut motion =
            NpcMove::locomotion(Vec3::new(30.0, 6.0, 20.0), GameType::PAL5Q, WALK, 1.0)
                .grounded
                .unwrap();
        let mut anchors = NpcMoveAnchors::default();
        assert!(!motion.accepted_step_times_out(&mut anchors, Vec3::new(10.0, 5.0, 20.0), 0.25));
        assert!(!motion.accepted_step_times_out(&mut anchors, Vec3::new(10.0, 5.5, 20.0), 2.75));
        assert!(!motion.accepted_step_times_out(&mut anchors, Vec3::new(10.0, 6.0, 20.0), 0.25));
        assert!(!motion.accepted_step_times_out(&mut anchors, Vec3::new(10.0, 6.0, 20.5), 2.75));
        assert!(motion.accepted_step_times_out(&mut anchors, Vec3::new(10.0, 6.0, 20.5), 0.25));
    }

    #[test]
    fn npc_retarget_resets_time_but_keeps_the_anchor_owned_by_each_native_slot() {
        let position = Vec3::new(10.0, 5.0, 20.0);
        for game in [GameType::PAL5, GameType::PAL5Q] {
            let new_move = |clip| {
                NpcMove::locomotion(Vec3::new(50.0, 5.0, 20.0), game, clip, 1.0)
                    .grounded
                    .unwrap()
            };
            let mut anchors = NpcMoveAnchors::default();
            let mut walk = new_move(WALK);
            assert!(!walk.accepted_step_times_out(&mut anchors, position, 0.25));
            assert!(!walk.accepted_step_times_out(&mut anchors, position, 2.75));

            let mut backward = new_move(WALK_BACK);
            assert!(!backward.accepted_step_times_out(&mut anchors, position, 0.25));
            assert!(backward.accepted_step_times_out(&mut anchors, position, 2.75));

            let mut run = new_move(RUN);
            assert!(!run.accepted_step_times_out(&mut anchors, position, 3.0));
            let mut retargeted_run = new_move(RUN);
            assert!(retargeted_run.accepted_step_times_out(&mut anchors, position, 3.0));
        }
    }

    #[test]
    fn scripted_npc_locomotion_captures_the_scaled_rate_by_title_and_mode() {
        let target = Vec3::new(2630.0, 0.0, 1020.0);
        assert_eq!(
            NpcMove::locomotion(target, shared::GameType::PAL5, RUN, 1.5).step_distance(0.5),
            75.0
        );
        assert_eq!(
            NpcMove::locomotion(target, shared::GameType::PAL5Q, RUN, 1.5).step_distance(0.5),
            90.0
        );
        assert_eq!(
            NpcMove::locomotion(target, shared::GameType::PAL5Q, WALK, 1.5).step_distance(0.5),
            30.0
        );
    }

    #[test]
    fn scripted_npc_backward_move_faces_away_without_changing_travel_target() {
        let target = Vec3::new(30.0, 4.0, 40.0);
        for (game, step) in [(GameType::PAL5, 37.5), (GameType::PAL5Q, 45.0)] {
            let movement = NpcMove::locomotion(target, game, WALK_BACK, 1.5);
            let current = Vec3::new(0.0, 3.0, 0.0);
            assert_eq!(movement.backward_facing(current), Some((-30.0, -40.0)));
            let after_retry = Vec3::new(20.0, 4.0, 10.0);
            assert_eq!(movement.backward_facing(after_retry), Some((-10.0, -30.0)));
            assert_eq!(movement.backward_facing(Vec3::new(30.0, 3.0, 39.0)), None);
            assert_eq!((movement.target.x, movement.target.z), (30.0, 40.0));
            assert_eq!(movement.step_distance(0.25), step);
        }
    }

    #[test]
    fn npc_turn_crosses_yaw_wrap_without_snapping_or_reversing() {
        let mut npc = Npc {
            effects: Vec::new(),
            entity: CoreEntity::create("actor".into(), true),
            visible: true,
            se_visible: false,
            disabled: false,
            appear: AppearFade::default(),
            model_id: 0,
            source_id: 0,
            field_monster: false,
            collision_mask: 0,
            model_scale: Vec3::new(0.3, 0.4, 0.5),
            facing: Vec3::new(0.0, 0.0, 1.0),
            turn_target: Some((-170.0f32).to_radians()),
            head_turn: None,
            move_target: None,
            move_anchors: NpcMoveAnchors::default(),
            speed_scale: 1.0,
            move_mode: 0,
            anim_speed: Rc::new(Cell::new(1.0)),
            animation: None,
            next_animation: None,
            patrol: None,
            wander: NpcWander::new(Vec3::new(0.0, 0.0, 0.0)),
            follow_dist: NPC_DEFAULT_FOLLOW_DIST,
            follow: None,
            follow_player_binding: None,
            carrier: None,
        };
        let start = 170.0f32.to_radians();
        set_npc_facing(&mut npc, start.sin(), start.cos());

        assert!(!advance_npc_turn(&mut npc, 15.0f32.to_radians()));
        assert!(npc.facing.x < 0.0 && npc.facing.z < -0.99);
        assert!(npc.turn_target.is_some());
        assert!(advance_npc_turn(&mut npc, 15.0f32.to_radians()));
        assert!(npc.turn_target.is_none());
        assert!((npc.facing.x - (-170.0f32).to_radians().sin()).abs() < 1e-5);
        let transform = npc.entity.transform();
        let transform = transform.borrow();
        let matrix = transform.matrix();
        for (i, scale) in [0.3, 0.4, 0.5].into_iter().enumerate() {
            let length = Vec3::new(matrix[0][i], matrix[1][i], matrix[2][i]).norm();
            assert!((length - scale).abs() < 1e-5);
        }
    }

    #[test]
    fn npc_patrol_advances_at_retail_walk_base_speed() {
        let mut patrol = NpcPatrol {
            points: vec![[100.0, 0.0, 0.0], [200.0, 0.0, 0.0]],
            ..NpcPatrol::default()
        };
        match patrol.advance(Vec3::new(0.0, 0.0, 0.0), 1.0, NPC_PATROL_SPEED) {
            Some(PatrolStep::Move(x, z, dx, dz, step_dist)) => {
                assert!((x - 30.0).abs() < 1e-5);
                assert!(z.abs() < 1e-5);
                assert!((dx - 100.0).abs() < 1e-5);
                assert!(dz.abs() < 1e-5);
                assert!((step_dist - 30.0).abs() < 1e-5);
            }
            _ => panic!("expected patrol movement step"),
        }
    }

    #[test]
    fn patrol_registration_waits_for_the_second_point_in_every_mode() {
        let pos = Vec3::new(0.0, 0.0, 0.0);
        for mode in [
            PatrolMode::Loop,
            PatrolMode::Ascending,
            PatrolMode::Descending,
            PatrolMode::Once,
        ] {
            let mut patrol = NpcPatrol {
                mode,
                ..NpcPatrol::default()
            };
            patrol.points.push([30.0, 0.0, 0.0]);
            assert!(patrol.advance(pos, 1.0, NPC_PATROL_SPEED).is_none());
            assert!(!patrol.set_paused(true));
            patrol.set_paused(false);
            assert!(patrol.advance(pos, 1.0, NPC_PATROL_SPEED).is_none());
            patrol.points.push([60.0, 0.0, 0.0]);
            assert!(matches!(
                patrol.advance(pos, 0.5, NPC_PATROL_SPEED),
                Some(PatrolStep::Move(15.0, 0.0, 30.0, 0.0, 15.0))
            ));
        }
    }

    #[test]
    fn patrol_pause_preserves_the_next_waypoint_and_resume_clears_the_dwell() {
        let origin = Vec3::new(0.0, 0.0, 0.0);
        let mut patrol = NpcPatrol {
            points: vec![[0.0, 0.0, 5.0], [30.0, 0.0, 0.0]],
            ..NpcPatrol::default()
        };
        assert!(matches!(
            patrol.advance(origin, 0.1, NPC_PATROL_SPEED),
            Some(PatrolStep::Arrive(0.0, 0.0, true))
        ));
        assert!(patrol.set_paused(true));
        assert!(patrol.advance(origin, 10.0, NPC_PATROL_SPEED).is_none());
        assert!(!patrol.set_paused(true));
        patrol.set_paused(false);
        assert!(matches!(
            patrol.advance(origin, 0.5, NPC_PATROL_SPEED),
            Some(PatrolStep::Move(15.0, 0.0, 30.0, 0.0, 15.0))
        ));
    }

    #[test]
    fn ping_pong_patrol_reverses_without_repeating_either_endpoint() {
        for (mode, expected) in [
            (PatrolMode::Ascending, [0, 1, 2, 1, 0, 1]),
            (PatrolMode::Descending, [0, 1, 2, 1, 0, 1]),
        ] {
            let mut patrol = NpcPatrol {
                points: vec![[0.0, 0.0, 0.0]],
                mode,
                ..NpcPatrol::default()
            };
            assert!(
                patrol
                    .advance(Vec3::new(0.0, 0.0, 0.0), 1.0, NPC_PATROL_SPEED)
                    .is_none()
            );
            patrol.points.extend([[30.0, 0.0, 2.0], [60.0, 0.0, 0.0]]);
            for (i, index) in expected.into_iter().enumerate() {
                let [x, z, _] = patrol.points[index];
                let pos = Vec3::new(x, 0.0, z);
                let wait = match (mode, i) {
                    (PatrolMode::Descending, 0) => 1.0,
                    (_, 2) => 2.0,
                    (_, 4) => 2.0,
                    _ => 0.0,
                };
                assert!(matches!(
                    patrol.advance(pos, 0.1, NPC_PATROL_SPEED),
                    Some(PatrolStep::Arrive(ax, az, idle)) if ax == x && az == z && idle == (wait > 0.0)
                ));
                if wait > 0.0 {
                    assert!(matches!(
                        patrol.advance(pos, wait - 0.25, NPC_PATROL_SPEED),
                        Some(PatrolStep::Hold)
                    ));
                    assert!(matches!(
                        patrol.advance(pos, 0.25, NPC_PATROL_SPEED),
                        Some(PatrolStep::Hold)
                    ));
                }
            }
        }
    }

    #[test]
    fn changing_patrol_mode_does_not_reset_the_next_waypoint() {
        let mut patrol = NpcPatrol {
            points: vec![[0.0, 0.0, 0.0], [30.0, 0.0, 0.0], [60.0, 0.0, 0.0]],
            ..NpcPatrol::default()
        };
        patrol.advance(Vec3::new(0.0, 0.0, 0.0), 1.0, NPC_PATROL_SPEED);
        patrol.mode = PatrolMode::Descending;
        assert!(matches!(
            patrol.advance(Vec3::new(30.0, 0.0, 0.0), 1.0, NPC_PATROL_SPEED),
            Some(PatrolStep::Arrive(30.0, 0.0, false))
        ));
        assert!(matches!(
            patrol.advance(Vec3::new(0.0, 0.0, 0.0), 1.0, NPC_PATROL_SPEED),
            Some(PatrolStep::Arrive(0.0, 0.0, true))
        ));
    }

    #[test]
    fn one_shot_npc_patrol_idles_at_the_last_point_instead_of_wrapping() {
        for once in [true, false] {
            let mut patrol = NpcPatrol {
                points: vec![[0., 0., 0.], [30., 0., 0.]],
                mode: if once {
                    PatrolMode::Once
                } else {
                    PatrolMode::Loop
                },
                ..NpcPatrol::default()
            };
            assert!(matches!(
                patrol.advance(Vec3::new(0., 0., 0.), 1., NPC_PATROL_SPEED),
                Some(PatrolStep::Arrive(0., 0., false))
            ));
            let end = Vec3::new(29.5, 0., 0.);
            assert!(matches!(
                patrol.advance(end, 1., NPC_PATROL_SPEED),
                Some(PatrolStep::Arrive(30., 0., idle)) if idle == once
            ));
            if once {
                assert!(patrol.points.is_empty());
                assert_eq!(patrol.next, 0);
                patrol.points.push([60., 0., 0.]);
                assert!(patrol.advance(end, 1., NPC_PATROL_SPEED).is_none());
                patrol.set_paused(false);
                assert!(patrol.advance(end, 1., NPC_PATROL_SPEED).is_none());
                patrol.points.push([90., 0., 0.]);
                assert!(matches!(
                    patrol.advance(end, 1., NPC_PATROL_SPEED),
                    Some(PatrolStep::Move(_, 0., 30.5, 0., 30.))
                ));
            } else {
                assert!(matches!(
                    patrol.advance(end, 1., NPC_PATROL_SPEED),
                    Some(PatrolStep::Move(0., 0., ..))
                ));
            }
        }
    }

    #[test]
    fn anim_speed_from_lua_matches_retail_percent_truncation() {
        assert_eq!(anim_speed_from_lua(100.0), Some(1.0));
        assert!((anim_speed_from_lua(150.9).unwrap() - 1.5).abs() < 1e-6);
        assert!((anim_speed_from_lua(25.0).unwrap() - 0.25).abs() < 1e-6);
        assert_eq!(anim_speed_from_lua(0.0), Some(0.0));
        assert_eq!(anim_speed_from_lua(-10.0), None);
        assert_eq!(anim_speed_from_lua(f64::NAN), None);
        assert_eq!(anim_speed_from_lua(f64::INFINITY), None);
    }

    #[test]
    fn player_speed_scale_clamps_retail_upper_bound_and_rejects_invalid() {
        assert_eq!(player_speed_scale_from_lua(0.0), Some(0.0));
        assert!((player_speed_scale_from_lua(0.3).unwrap() - 0.3).abs() < 1e-6);
        assert_eq!(player_speed_scale_from_lua(1.0), Some(1.0));
        assert!((player_speed_scale_from_lua(1.2).unwrap() - 1.2).abs() < 1e-6);
        assert_eq!(player_speed_scale_from_lua(3.0), Some(3.0));
        assert_eq!(player_speed_scale_from_lua(5.0), Some(3.0));
        assert_eq!(player_speed_scale_from_lua(50.0), Some(3.0));
        assert_eq!(player_speed_scale_from_lua(-0.5), None);
        assert_eq!(player_speed_scale_from_lua(f64::NAN), None);
        assert_eq!(player_speed_scale_from_lua(f64::INFINITY), None);
        assert_eq!(clamp_player_speed_scale(f32::NAN), 1.0);
        assert_eq!(clamp_player_speed_scale(-2.0), 0.0);
        assert_eq!(clamp_player_speed_scale(8.0), 3.0);
    }

    #[test]
    fn equipped_title_speed_is_per_role_and_only_applies_in_prequel_field() {
        let equipped = EquippedTitles(HashMap::from([(1, 6057), (2, 6058), (4, 6080)]));
        let scale = |game, field, role, base| {
            equipped_field_speed_scale(game, field, role, &equipped, base)
        };
        assert_eq!(scale(GameType::PAL5Q, true, Some(1), 1.0), Some(1.10));
        assert_eq!(scale(GameType::PAL5Q, true, Some(2), 1.0), Some(1.05));
        assert_eq!(scale(GameType::PAL5Q, true, Some(1), 4.0), Some(3.30));
        assert_eq!(scale(GameType::PAL5Q, true, Some(2), 3.0), Some(3.15));
        assert_eq!(scale(GameType::PAL5Q, true, Some(1), 0.0), Some(0.0));
        assert_eq!(scale(GameType::PAL5Q, true, Some(4), 1.0), None);
        assert_eq!(scale(GameType::PAL5Q, true, Some(8), 1.0), None);
        assert_eq!(scale(GameType::PAL5Q, true, None, 1.0), None);
        assert_eq!(scale(GameType::PAL5Q, false, Some(1), 1.0), None);
        assert_eq!(scale(GameType::PAL5, true, Some(1), 1.0), None);
    }

    #[test]
    fn scripted_moves_keep_the_adjusted_scale_captured_at_issue() {
        let equipped = EquippedTitles(HashMap::from([(1, 6057)]));
        let scale = equipped_field_speed_scale(GameType::PAL5Q, true, Some(1), &equipped, 3.0);
        let forward = PlayerScriptedMove {
            title_scale: scale,
            ..PlayerScriptedMove::default()
        };
        let backward = PlayerScriptedMove::backward(GameType::PAL5Q, scale.unwrap());
        let travel = Vec3::new(0.0, 0.0, 10.0);
        assert_eq!(
            forward.locomotion(GameType::PAL5Q, true, 0.0, travel).0,
            132.0
        );
        assert_eq!(
            forward.locomotion(GameType::PAL5Q, false, 0.0, travel).0,
            396.0
        );
        let (rate, clip, facing) = backward.locomotion(GameType::PAL5Q, true, 0.0, travel);
        assert_eq!(rate, 396.0);
        assert_eq!(clip, WALK_BACK);
        assert_eq!(facing.z, -10.0);
    }

    #[test]
    fn player_locomotion_speed_scales_pal5_and_pal5q_retail_base_velocities() {
        assert_eq!(
            player_locomotion_speed(shared::GameType::PAL5, true, 1.0),
            40.0
        );
        assert_eq!(
            player_locomotion_speed(shared::GameType::PAL5, false, 1.0),
            100.0
        );
        assert_eq!(
            player_locomotion_speed(shared::GameType::PAL5Q, true, 1.0),
            40.0
        );
        assert_eq!(
            player_locomotion_speed(shared::GameType::PAL5Q, false, 1.0),
            120.0
        );
        assert_eq!(
            player_locomotion_speed(shared::GameType::PAL5Q, false, 0.0),
            0.0
        );
        assert!((player_locomotion_speed(shared::GameType::PAL5, false, 1.2) - 120.0).abs() < 1e-5);
        assert!((player_locomotion_speed(shared::GameType::PAL5Q, false, 0.3) - 36.0).abs() < 1e-5);
        assert_eq!(
            player_locomotion_speed(shared::GameType::PAL5Q, false, 50.0),
            360.0
        );
    }

    #[test]
    fn player_move_mode_selects_walk_only_for_zero_and_truncates_lua_numbers() {
        assert_eq!(player_move_mode_from_lua(0.0), Some(0));
        assert_eq!(player_move_mode_from_lua(0.9), Some(0));
        assert_eq!(player_move_mode_from_lua(1.0), Some(1));
        assert_eq!(player_move_mode_from_lua(1.7), Some(1));
        assert_eq!(player_move_mode_from_lua(f64::NAN), None);
        assert_eq!(player_move_mode_from_lua(f64::INFINITY), None);

        assert!(player_is_walk_mode(0));
        assert!(!player_is_walk_mode(1));
        assert!(!player_is_walk_mode(2));
        assert_eq!(player_locomotion_anim(player_is_walk_mode(0)), WALK);
        assert_eq!(player_locomotion_anim(player_is_walk_mode(1)), RUN);
    }

    #[test]
    fn npc_anim_speed_scales_armature_playback_clock() {
        use radiance::comdef::IComponent;
        use radiance::components::mesh::skinned_mesh::AnimKeyFrame;

        let actor = CoreEntity::create("actor".into(), true);
        let bone = CoreEntity::create("bone".into(), true);
        let bone_comp = HAnimBoneComponent::new(bone.clone(), 0);
        bone.add_component(
            IHAnimBoneComponent::uuid(),
            ComRc::<IHAnimBoneComponent>::from_object(bone_comp)
                .query_interface::<IComponent>()
                .unwrap(),
        );
        let armature = ArmatureComponent::new(actor.clone(), bone.clone(), vec![bone.clone()]);
        actor.add_component(
            IArmatureComponent::uuid(),
            ComRc::<IArmatureComponent>::from_object(armature)
                .query_interface::<IComponent>()
                .unwrap(),
        );

        let anim_speed = Rc::new(Cell::new(1.0));
        let armature = npc_armature(&actor).unwrap();
        armature
            .inner::<ArmatureComponent>()
            .bind_playback_rate(anim_speed.clone());

        let clip = || {
            vec![vec![
                AnimKeyFrame {
                    rotation: Quaternion::new(0., 0., 0., 1.),
                    position: Vec3::new(0., 0., 0.),
                    timestamp: 0.0,
                },
                AnimKeyFrame {
                    rotation: Quaternion::new(0., 0., 0., 1.),
                    position: Vec3::new(0., 0., 0.),
                    timestamp: 1.0,
                },
            ]]
        };
        armature.set_animation(clip(), vec![]);
        armature.set_looping(true);
        armature.play();

        actor.update(0.25);
        assert!((armature.inner::<ArmatureComponent>().animation_tick() - 0.25).abs() < 1e-5);

        anim_speed.set(anim_speed_from_lua(40.0).unwrap());
        actor.update(0.5);
        assert!((armature.inner::<ArmatureComponent>().animation_tick() - 0.45).abs() < 1e-5);

        // Rate persists across subsequent npc.SetAnim clip changes.
        armature.set_animation(clip(), vec![]);
        armature.set_looping(true);
        armature.play();
        actor.update(0.5);
        assert!((armature.inner::<ArmatureComponent>().animation_tick() - 0.20).abs() < 1e-5);

        anim_speed.set(anim_speed_from_lua(200.0).unwrap());
        actor.update(0.25);
        assert!((armature.inner::<ArmatureComponent>().animation_tick() - 0.70).abs() < 1e-5);
    }

    #[test]
    fn follow_dist_from_lua_truncates_and_rejects_non_finite() {
        assert_eq!(follow_dist_from_lua(40.9), Some(40.0));
        assert_eq!(follow_dist_from_lua(1.7), Some(1.0));
        assert_eq!(follow_dist_from_lua(0.0), Some(0.0));
        assert_eq!(follow_dist_from_lua(f64::NAN), None);
        assert_eq!(follow_dist_from_lua(f64::INFINITY), None);
    }

    #[test]
    fn npc_follow_hysteresis_and_speed_match_retail_follow_state() {
        let mut follow = NpcFollow::new(FollowTarget::Npc(401));
        assert!(follow.waiting);

        // Waiting at dist == follow_dist + 10.0 stays waiting and faces the target.
        let step = follow.advance(
            shared::GameType::PAL5Q,
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(50.0, 0.0, 0.0),
            NPC_DEFAULT_FOLLOW_DIST,
            0,
            1.0,
            0.5,
        );
        assert_eq!(step, FollowStep::WaitFace(50.0, 0.0));
        assert!(follow.waiting);

        // Strictly past follow_dist + 10.0 starts chasing with Walk speed (40 * 0.7 = 28 u/s).
        let step = follow.advance(
            shared::GameType::PAL5Q,
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(60.0, 0.0, 0.0),
            NPC_DEFAULT_FOLLOW_DIST,
            0,
            0.7,
            0.5,
        );
        assert!(!follow.waiting);
        assert_eq!(
            step,
            FollowStep::ChaseMove {
                next_x: 14.0,
                next_z: 0.0,
                dx: 60.0,
                dz: 0.0,
                step_dist: 14.0,
                clip: WALK,
                sync_move_mode: Some(0),
            }
        );

        // While chasing at dist == follow_dist (40.0), keeps chasing (stops only when dist < follow_dist).
        let step = follow.advance(
            shared::GameType::PAL5Q,
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(40.0, 0.0, 0.0),
            NPC_DEFAULT_FOLLOW_DIST,
            1,
            1.0,
            0.25,
        );
        assert!(!follow.waiting);
        assert_eq!(
            step,
            FollowStep::ChaseMove {
                next_x: 30.0,
                next_z: 0.0,
                dx: 40.0,
                dz: 0.0,
                step_dist: 30.0,
                clip: RUN,
                sync_move_mode: None,
            }
        );

        // PAL5 uses 100 u/s run speed (vs PAL5Q's 120 u/s) and does not mirror move_mode on start.
        let mut pal5_follow = NpcFollow::new(FollowTarget::Npc(2));
        let step = pal5_follow.advance(
            shared::GameType::PAL5,
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(60.0, 0.0, 0.0),
            NPC_DEFAULT_FOLLOW_DIST,
            1,
            1.0,
            0.25,
        );
        assert_eq!(
            step,
            FollowStep::ChaseMove {
                next_x: 25.0,
                next_z: 0.0,
                dx: 60.0,
                dz: 0.0,
                step_dist: 25.0,
                clip: RUN,
                sync_move_mode: None,
            }
        );

        // Dropping strictly below follow_dist returns to waiting + Idle.
        let step = follow.advance(
            shared::GameType::PAL5Q,
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(39.5, 0.0, 0.0),
            NPC_DEFAULT_FOLLOW_DIST,
            1,
            1.0,
            0.25,
        );
        assert!(follow.waiting);
        assert_eq!(step, FollowStep::StopToIdle);
    }

    #[test]
    fn clear_all_monsters_selects_only_monster_spawn_handles_in_order() {
        let origin = Vec3::new(0.0, 0.0, 0.0);
        let ordinary = test_npc(5736, 1, origin);
        let mut first = test_npc(5736, 1, origin);
        let mut second = test_npc(5737, 1, origin);
        first.field_monster = true;
        second.field_monster = true;
        second.disabled = true;
        let npcs = HashMap::from([(17, ordinary), (312, first), (303, second)]);
        assert_eq!(field_monster_handles(&npcs, &[312, 17, 303]), [312, 303]);
    }

    fn test_npc(source_id: i32, collision_mask: i32, position: Vec3) -> Npc {
        let entity = CoreEntity::create("actor".into(), true);
        entity.transform().borrow_mut().set_position(&position);
        Npc {
            effects: Vec::new(),
            entity,
            visible: true,
            se_visible: false,
            disabled: false,
            appear: AppearFade::default(),
            model_id: 0,
            source_id,
            field_monster: false,
            collision_mask,
            model_scale: Vec3::new(0.8, 0.9, 1.1),
            facing: Vec3::new(0.0, 0.0, 1.0),
            turn_target: None,
            head_turn: None,
            move_target: None,
            move_anchors: NpcMoveAnchors::default(),
            speed_scale: 1.0,
            move_mode: 0,
            anim_speed: Rc::new(Cell::new(1.0)),
            animation: None,
            next_animation: None,
            patrol: None,
            wander: NpcWander::new(position),
            follow_dist: NPC_DEFAULT_FOLLOW_DIST,
            follow: None,
            follow_player_binding: None,
            carrier: None,
        }
    }

    #[test]
    fn cutscene_snap_applies_final_grounded_pose_without_reversing_backward_facing() {
        let mut npc = test_npc(7, 0, Vec3::new(0.0, 2.0, 0.0));
        let destination = Vec3::new(10.0, 4.0, 0.0);
        npc.snap_scripted_move(destination, true);
        let pos = npc.entity.transform().borrow().position();
        assert_eq!([pos.x, pos.y, pos.z], [10.0, 4.0, 0.0]);
        assert_eq!([npc.facing.x, npc.facing.z], [1.0, 0.0]);

        let origin = Vec3::new(0.0, 2.0, 0.0);
        npc.start_scripted_move(NpcMove::locomotion(origin, GameType::PAL5Q, WALK_BACK, 1.0));
        npc.snap_scripted_move(origin, false);
        let pos = npc.entity.transform().borrow().position();
        assert_eq!([pos.x, pos.y, pos.z], [0.0, 2.0, 0.0]);
        assert_eq!([npc.facing.x, npc.facing.z], [1.0, 0.0]);
        assert!(npc.move_target.is_none());
    }

    #[test]
    fn npc_carriers_apply_authored_offsets_without_turning_riders() {
        let origin = Vec3::new(100.0, 20.0, 200.0);
        let mut npcs = HashMap::from([
            (499, test_npc(610, 0, origin)),
            (1, test_npc(1, 0, Vec3::new(-95.0, 100.0, 10.0))),
            (2, test_npc(2, 0, Vec3::new(-30.0, 25.0, 60.0))),
        ]);
        for (rider, offset) in [
            (1, Vec3::new(-116.0, 337.0, 659.0)),
            (2, Vec3::new(-118.0, 332.0, 640.0)),
        ] {
            let npc = npcs.get_mut(&rider).unwrap();
            npc.carrier = Some(ActorCarrier {
                handle: 499,
                offset,
            });
            set_npc_facing(npc, -1.0, 0.0);
        }
        let ship = &npcs[&499];
        ship.entity
            .transform()
            .borrow_mut()
            .rotate_axis_angle_local(&Vec3::new(0.0, 1.0, 0.0), std::f32::consts::FRAC_PI_2)
            .set_position(&Vec3::new(400.0, -42.0, 350.0));

        ActorCarrier::update_npc_carriers(&mut npcs, &[499, 1, 2]);
        for (rider, expected) in [(1, [284.0, 295.0, 1009.0]), (2, [282.0, 290.0, 990.0])] {
            let npc = &npcs[&rider];
            let pos = npc.entity.transform().borrow().position();
            assert_eq!([pos.x, pos.y, pos.z], expected);
            assert_eq!([npc.facing.x, npc.facing.z], [-1.0, 0.0]);
        }

        npcs.remove(&499);
        ActorCarrier::update_npc_carriers(&mut npcs, &[1, 2]);
        assert!(npcs[&1].carrier.is_none() && npcs[&2].carrier.is_none());
        let pos = npcs[&1].entity.transform().borrow().position();
        assert_eq!([pos.x, pos.y, pos.z], [284.0, 295.0, 1009.0]);
    }

    #[test]
    fn player_carrier_tracks_float_to_xyz_without_inheriting_yaw() {
        let origin = Vec3::new(10.0, 20.0, 30.0);
        let rider = Vec3::new(13.0, 24.0, 25.0);
        let target = Vec3::new(50.0, 120.0, -30.0);
        let mut npcs = HashMap::from([(101, test_npc(101, 1, origin))]);
        let carrier = ActorCarrier::capture_offset(101, rider, &npcs).unwrap();
        assert!(ActorCarrier::capture_offset(102, rider, &npcs).is_none());
        let npc = npcs.get_mut(&101).unwrap();
        npc.entity
            .transform()
            .borrow_mut()
            .rotate_axis_angle_local(&Vec3::new(0.0, 1.0, 0.0), std::f32::consts::FRAC_PI_2);
        npc.start_scripted_move(NpcMove {
            target,
            speed: 500.0,
            grounded: None,
        });
        npc.advance_float_move(origin, target, 500.0, GameType::PAL5Q, || None);
        let position = carrier.rider_position(&npcs).unwrap();
        assert_eq!([position.x, position.y, position.z], [53.0, 124.0, -35.0]);
        npcs.remove(&101);
        assert!(carrier.rider_position(&npcs).is_none());
    }

    #[test]
    fn float_to_requests_run_without_turning_and_only_prequel_idles_at_arrival() {
        let origin = Vec3::new(1.0, 4.0, 12.0);
        let target = Vec3::new(21.0, 4.0, 12.0);
        for (game, authored_idle, arrival_clip) in [
            (GameType::PAL5, Some(219), None),
            (GameType::PAL5Q, Some(219), Some(219)),
            (GameType::PAL5Q, Some(0), Some(IDLE)),
        ] {
            let mut npc = test_npc(101, 1, origin);
            npc.turn_target = Some(0.5);
            let movement = NpcMove {
                target,
                speed: 20.0,
                grounded: None,
            };
            assert_eq!(npc.start_scripted_move(movement), RUN);
            assert!(npc.turn_target.is_none());
            assert_eq!(
                npc.advance_float_move(origin, target, 20.0, game, || panic!()),
                None
            );
            assert!(npc.move_target.is_some());
            let current = npc.entity.transform().borrow().position();
            assert_eq!([current.x, current.y, current.z], [21.0, 4.0, 12.0]);
            assert_eq!(
                npc.advance_float_move(current, target, 20.0, game, || authored_idle),
                arrival_clip
            );
            assert!(npc.move_target.is_none());
            assert_eq!([npc.facing.x, npc.facing.z], [0.0, 1.0]);
        }
    }

    #[test]
    fn move_space_uses_creation_center_and_grounded_perimeter_in_order() {
        let origin = Vec3::new(100.0, 7.0, 200.0);
        let mut npc = test_npc(425, 1, origin);
        npc.entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(500.0, 90.0, 600.0));
        npc.set_move_space(move_space_radius(60.9).unwrap());
        npc.speed_scale = 1.5;
        let mut probes = Vec::new();
        let mut draws = [5, 0].into_iter();
        assert_eq!(
            npc.try_start_wander(
                |x, z, top| {
                    let index = probes.len();
                    probes.push([x, z, top]);
                    matches!(index, 0 | 9 | 18).then_some(4.0)
                },
                || draws.next().unwrap(),
            ),
            Ok(true)
        );
        assert_eq!(probes.len(), 37);
        assert!(probes.iter().all(|probe| probe[2] == 107.0));
        for (index, [x, z, _]) in probes[..36].iter().copied().enumerate() {
            let angle = (index as f32 * 10.0).to_radians();
            assert!((x - 100.0 - 60.0 * angle.sin()).abs() < 0.0001);
            assert!((z - 200.0 - 60.0 * angle.cos()).abs() < 0.0001);
        }
        let task = npc.wander.task.as_ref().unwrap();
        assert_eq!(task.previous, Some(1));
        assert_eq!(
            [task.target.x, task.target.y, task.target.z],
            [136.0, 7.0, 200.0]
        );
        assert_eq!(task.speed, 45.0);
    }

    #[test]
    fn move_space_waits_for_motion_and_rejects_a_single_valid_direction() {
        let mut npc = test_npc(425, 1, Vec3::new(100.0, 7.0, 200.0));
        npc.patrol = Some(NpcPatrol {
            points: vec![[1.0; 3]; 2],
            next: 1,
            paused: true,
            ..Default::default()
        });
        npc.set_move_space(move_space_radius(0.9).unwrap());
        assert_eq!(
            npc.try_start_wander(|_, _, _| panic!(), || panic!()),
            Ok(false)
        );
        npc.set_move_space(move_space_radius(60.9).unwrap());
        let patrol = npc.patrol.as_ref().unwrap();
        assert!(patrol.points.is_empty());
        assert!(patrol.paused);
        npc.turn_target = Some(0.5);
        assert_eq!(
            npc.try_start_wander(|_, _, _| panic!(), || panic!()),
            Ok(false)
        );
        npc.turn_target = None;
        let mut probes = 0;
        assert_eq!(
            npc.try_start_wander(
                |_, _, _| {
                    probes += 1;
                    (probes == 1).then_some(0.0)
                },
                || panic!("sparse candidates must not draw"),
            ),
            Err(1)
        );
        assert_eq!(
            npc.try_start_wander(|_, _, _| panic!(), || panic!()),
            Ok(false)
        );
        npc.set_move_space(60.0);
        assert_eq!(npc.try_start_wander(|_, _, _| Some(0.0), || 0), Ok(true));
        npc.stop_motion();
        assert_eq!(npc.try_start_wander(|_, _, _| Some(0.0), || 0), Ok(true));
        assert_eq!(move_space_radius(f64::INFINITY), None);
    }

    #[test]
    fn wander_arrival_does_not_snap_and_dwell_retargets_with_the_live_radius() {
        let origin = Vec3::new(100.0, 7.0, 200.0);
        let mut npc = test_npc(425, 1, origin);
        npc.set_move_space(60.0);
        assert_eq!(npc.try_start_wander(|_, _, _| Some(3.0), || 0), Ok(true));
        npc.set_move_space(100.0);
        let task = npc.wander.task.as_mut().unwrap();
        assert_eq!(task.target.z, 236.0);
        let mut pos = Vec3::new(100.0, 25.0, 235.5);
        assert!(task.advance(&mut pos, &mut npc.wander.anchor, 0.1, |_, _| panic!()));
        assert_eq!([pos.x, pos.y, pos.z], [100.0, 25.0, 235.5]);
        assert_eq!(task.arrive(29), IDLE);
        assert!((task.dwell - 4.9).abs() < 0.0001);
        assert_eq!(
            task.tick_dwell(4.0, origin, 100.0, |_, _, _| panic!(), || panic!()),
            Some(IDLE)
        );
        let mut draws = [0, 39].into_iter();
        assert_eq!(
            task.tick_dwell(
                1.0,
                origin,
                100.0,
                |_, _, _| Some(9.0),
                || draws.next().unwrap()
            ),
            Some(WALK)
        );
        assert_eq!(task.previous, Some(35));
        assert!(((task.target.x - origin.x).hypot(task.target.z - origin.z) - 99.0).abs() < 0.0001);
        assert_eq!(task.target.y, 9.0);
        for _ in 0..2 {
            assert!(!task.advance(&mut pos, &mut npc.wander.anchor, 1.0, |_, _| None));
        }
        assert!(task.advance(&mut pos, &mut npc.wander.anchor, 1.0, |_, _| None));
        assert_eq!([pos.x, pos.y, pos.z], [100.0, 25.0, 235.5]);
    }

    #[test]
    fn npc_stop_preserves_patrol_cursor_and_waits_for_readmission() {
        let pos = Vec3::new(0.0, 0.0, 0.0);
        let mut npc = test_npc(42, 1, pos);
        npc.patrol = Some(NpcPatrol {
            points: vec![[0.0, 0.0, 5.0], [30.0, 0.0, 0.0]],
            ..NpcPatrol::default()
        });
        assert!(matches!(
            npc.advance_patrol(0.1),
            Some(PatrolStep::Arrive(0.0, 0.0, true))
        ));
        let target = Vec3::new(60.0, 0.0, 0.0);
        npc.move_target = Some(NpcMove::locomotion(target, GameType::PAL5, RUN, 1.0));
        npc.follow = Some(NpcFollow::new(FollowTarget::Npc(43)));
        npc.turn_target = Some(0.5);
        npc.stop_motion();
        assert!(npc.move_target.is_none() && npc.follow.is_none() && npc.turn_target.is_none());

        npc.turn_target = Some(1.0);
        assert!(npc.advance_patrol(0.5).is_none());
        npc.turn_target = None;
        assert!(matches!(
            npc.advance_patrol(0.5),
            Some(PatrolStep::Move(15.0, 0.0, 30.0, 0.0, 15.0))
        ));
    }

    #[test]
    fn npc_stop_does_not_unpause_an_explicitly_paused_patrol() {
        let mut npc = test_npc(42, 1, Vec3::new(0.0, 0.0, 0.0));
        npc.patrol = Some(NpcPatrol {
            points: vec![[30.0, 0.0, 0.0], [60.0, 0.0, 0.0]],
            ..NpcPatrol::default()
        });
        npc.patrol.as_mut().unwrap().set_paused(true);
        npc.stop_motion();
        assert!(npc.advance_patrol(10.0).is_none());
        npc.patrol.as_mut().unwrap().set_paused(false);
        assert!(matches!(
            npc.advance_patrol(0.5),
            Some(PatrolStep::Move(15.0, 0.0, 30.0, 0.0, 15.0))
        ));
    }

    #[test]
    fn npc_arrival_query_is_spatial_even_while_an_npc_is_moving() {
        let pos = Vec3::new(1.25, 30.0, 2.5);
        let mut npc = test_npc(42, 1, pos);
        npc.move_target = Some(NpcMove::locomotion(
            Vec3::new(100.0, 30.0, 2.5),
            GameType::PAL5Q,
            WALK,
            1.0,
        ));
        let position = Some(npc.entity.transform().borrow().position());
        assert_eq!(
            scripted_arrival_query(position, 6.125, 2.5, |_, _| 30.0),
            1.0
        );
        assert_eq!(
            scripted_arrival_query(position, 6.25, 2.5, |_, _| 30.0),
            0.0
        );
        assert_eq!(
            scripted_arrival_query(position, 1.25, 2.5, |_, _| 25.0),
            0.0
        );
        assert_eq!(
            scripted_arrival_query(position, 4.25, 5.5, |_, _| 33.0),
            0.0
        );
    }

    #[test]
    fn leader_arrival_query_needs_an_actor_and_uses_fractional_ground_coordinates() {
        let probe = |x, z| {
            assert_eq!((x, z), (16.25, -2.75));
            80.0
        };
        assert_eq!(
            scripted_arrival_query(None, 16.25, -2.75, |_, _| panic!("no leader")),
            0.0
        );
        let leader = Some(Vec3::new(12.0, 80.0, -2.75));
        assert_eq!(scripted_arrival_query(leader, 16.25, -2.75, probe), 1.0);
        let wrong_floor = Some(Vec3::new(16.25, 70.0, -2.75));
        assert_eq!(
            scripted_arrival_query(wrong_floor, 16.25, -2.75, probe),
            0.0
        );
    }

    #[test]
    fn leader_change_restarts_only_npcs_bound_to_the_former_player_role() {
        let origin = Vec3::new_zeros();
        let mut active = test_npc(1, 0, origin);
        let mut stopped = test_npc(2, 0, origin);
        let mut unrelated = test_npc(3, 0, origin);
        bind_follow(&mut active, Some(FollowTarget::Player(7)), false);
        bind_follow(&mut stopped, Some(FollowTarget::Player(7)), false);
        bind_follow(&mut unrelated, Some(FollowTarget::Npc(7)), false);
        active.follow.as_mut().unwrap().waiting = false;
        stopped.follow = None;

        assert!(rebind_leader_follow(&mut active, 7, Some(8)));
        assert!(rebind_leader_follow(&mut stopped, 7, Some(8)));
        assert!(!rebind_leader_follow(&mut unrelated, 7, Some(8)));
        assert!(unrelated.follow.unwrap().target == FollowTarget::Npc(7));
        for follower in [&mut active, &mut stopped] {
            let follow = follower.follow.as_mut().unwrap();
            assert!(follow.waiting);
            let old = (7, Vec3::new(100.0, 0.0, 0.0), 1);
            let new = (8, Vec3::new(0.0, 0.0, -100.0), 0);
            assert!(follow.target.pose(&HashMap::new(), Some(old)).is_none());
            let (position, mode) = follow.target.pose(&HashMap::new(), Some(new)).unwrap();
            let step = follow.advance(GameType::PAL5Q, origin, position, 40.0, mode, 1.0, 0.25);
            assert!(matches!(
                step,
                FollowStep::ChaseMove {
                    next_x: 0.0,
                    next_z: -10.0,
                    clip: WALK,
                    ..
                }
            ));
        }
        assert!(rebind_leader_follow(&mut active, 8, None));
        assert!(active.follow.is_none() && active.follow_player_binding.is_none());
    }

    #[test]
    fn follow_player_tracks_the_bound_leaders_live_pose_and_move_mode() {
        let origin = Vec3::new(0.0, 0.0, 0.0);
        let npcs = HashMap::from([(7, test_npc(42, 1, origin))]);
        let mut follow = NpcFollow::new(FollowTarget::Player(7));
        let walk_leader = (7, Vec3::new(80.0, 0.0, 0.0), 0);
        let (pos, mode) = follow.target.pose(&npcs, Some(walk_leader)).unwrap();
        assert!(matches!(
            follow.advance(GameType::PAL5Q, origin, pos, 40.0, mode, 1.0, 0.5),
            FollowStep::ChaseMove {
                next_x: 20.0,
                next_z: 0.0,
                clip: WALK,
                sync_move_mode: Some(0),
                ..
            }
        ));

        let run_leader = (7, Vec3::new(0.0, 0.0, 100.0), 1);
        let (pos, mode) = follow.target.pose(&npcs, Some(run_leader)).unwrap();
        assert!(matches!(
            follow.advance(GameType::PAL5Q, origin, pos, 40.0, mode, 1.0, 0.5),
            FollowStep::ChaseMove {
                next_x: 0.0,
                next_z,
                clip: RUN,
                ..
            } if (next_z - 60.0).abs() < 1e-5
        ));
        assert!(follow.target.pose(&npcs, None).is_none());
        assert!(follow.target.pose(&npcs, Some((8, origin, 0))).is_none());
        let (npc_pos, _) = FollowTarget::Npc(7).pose(&npcs, Some(run_leader)).unwrap();
        assert_eq!((npc_pos.x, npc_pos.z), (0.0, 0.0));
    }

    #[test]
    fn contact_collection_uses_flag_bit_zero_and_current_npc_in_creation_order() {
        let origin = Vec3::new(0.0, 0.0, 0.0);
        let mut npcs = HashMap::from([
            (2, test_npc(20, 1, origin)),
            (5, test_npc(50, 2, origin)),
            (9, test_npc(90, 3, origin)),
        ]);
        let order = [9, 5, 2];
        let collect = |npcs: &HashMap<i32, Npc>| {
            let mut seen = Vec::new();
            let footprints = collect_npc_contact_footprints(npcs, &order, |id| {
                seen.push(id);
                Some([4.0, 8.0])
            });
            (footprints.len(), seen)
        };
        assert_eq!(collect(&npcs), (2, vec![90, 20]));

        npcs.remove(&9);
        npcs.get_mut(&5).unwrap().collision_mask = 1;
        assert_eq!(collect(&npcs), (2, vec![50, 20]));
    }

    #[test]
    fn npc_set_rot_applies_relative_yaw_preserving_position_and_scale() {
        let start_pos = Vec3::new(120.0, 15.0, -340.0);
        let mut npc = test_npc(0, 0, start_pos);

        // Retail truncates angle via cvttsd2si and post-concatenates R_y(angle) around +Y.
        rotate_npc_yaw(&mut npc, rot_degrees_from_lua(30.9).unwrap());
        rotate_npc_yaw(&mut npc, rot_degrees_from_lua(60.0).unwrap());
        assert!((npc.facing.x - 1.0).abs() < 1e-5);
        assert!(npc.facing.z.abs() < 1e-5);

        // Negative angles rotate in the opposite direction and compose relative to current facing.
        rotate_npc_yaw(&mut npc, rot_degrees_from_lua(-90.7).unwrap());
        assert!(npc.facing.x.abs() < 1e-5);
        assert!((npc.facing.z - 1.0).abs() < 1e-5);

        // Non-finite angles are rejected.
        assert_eq!(rot_degrees_from_lua(f64::NAN), None);
        assert_eq!(rot_degrees_from_lua(f64::INFINITY), None);

        // Position and model_scale remain intact.
        let transform = npc.entity.transform();
        let transform = transform.borrow();
        let pos = transform.position();
        assert!((pos.x - start_pos.x).abs() < 1e-4);
        assert!((pos.y - start_pos.y).abs() < 1e-4);
        assert!((pos.z - start_pos.z).abs() < 1e-4);
        let matrix = transform.matrix();
        for (i, scale) in [0.8, 0.9, 1.1].into_iter().enumerate() {
            let length = Vec3::new(matrix[0][i], matrix[1][i], matrix[2][i]).norm();
            assert!((length - scale).abs() < 1e-5);
        }
    }

    #[test]
    fn npc_appear_fade_matches_retail_durations_and_thresholds() {
        let mut fade = AppearFade {
            state: AppearState::Appearing,
            alpha: 0.0,
            ..AppearFade::default()
        };
        let mut visible = false;

        // Appear fades 0 -> 1 over 1.0s and snaps at >= 0.99.
        assert!(fade.advance(0.5, &mut visible));
        assert!(visible);
        assert_eq!(fade.state, AppearState::Appearing);
        assert!((fade.alpha - 0.5).abs() < 1e-6);

        assert!(fade.advance(0.49, &mut visible));
        assert!(visible);
        assert_eq!(fade.state, AppearState::Idle);
        assert_eq!(fade.alpha, 1.0);

        // Disappear fades 1 -> 0 at 2x speed (0.5s) and hides at <= 0.01.
        fade.state = AppearState::Disappearing;
        assert!(!fade.advance(0.25, &mut visible));
        assert!(visible);
        assert_eq!(fade.state, AppearState::Disappearing);
        assert!((fade.alpha - 0.5).abs() < 1e-6);

        assert!(fade.advance(0.245, &mut visible));
        assert!(!visible);
        assert_eq!(fade.state, AppearState::Idle);
        assert_eq!(fade.alpha, 0.0);
    }

    #[test]
    fn npc_appear_duration_changes_the_active_fade_without_restarting_it() {
        let mut fade = AppearFade {
            state: AppearState::Disappearing,
            duration_secs: 4,
            ..AppearFade::default()
        };
        let mut visible = true;

        assert!(!fade.advance(1.0, &mut visible));
        assert!(visible);
        assert_eq!(fade.alpha, 0.5);

        fade.duration_secs = 2;
        assert!(fade.advance(0.5, &mut visible));
        assert!(!visible);

        fade.state = AppearState::Appearing;
        assert!(fade.advance(1.0, &mut visible));
        assert!(visible);
        assert_eq!(fade.alpha, 0.5);
    }
}
