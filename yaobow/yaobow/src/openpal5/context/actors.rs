use crosscom::ComRc;
use radiance::comdef::{
    IArmatureComponent, IArmatureComponentExt, IEntity, IEntityExt, IHAnimBoneComponent,
};
use radiance::components::mesh::skinned_mesh::{ArmatureComponent, HAnimBoneComponent};
use radiance::input::Key;
use radiance::math::{Mat44, Quaternion, Vec3};
use shared::loaders::anm::load_anm;

use super::{CameraMode, Interactable, Npc, Pal5ScriptContext};

const IDLE: i32 = 200;
const WALK: i32 = 201;
const RUN: i32 = 202;
const NPC_TURN_RATE: f32 = 270.0 * std::f32::consts::PI / 180.0;
const HEAD_BONE_ID: u32 = 115;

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
            .set_local_rotation_offset(Mat44::multiplied(&pitch, &yaw));
    }
}

#[derive(Default)]
pub(super) struct NpcPatrol {
    points: Vec<[f32; 3]>,
    next: usize,
    wait: f32,
}

enum PatrolStep {
    Hold,
    Arrive(f32, f32, bool),
    Move(f32, f32, f32, f32),
}

impl NpcPatrol {
    fn advance(&mut self, pos: Vec3, dt: f32, speed: f32) -> PatrolStep {
        if self.wait > 0.001 {
            self.wait -= dt;
            return PatrolStep::Hold;
        }
        let [x, z, dwell] = self.points[self.next];
        let (dx, dz) = (x - pos.x, z - pos.z);
        let distance = dx.hypot(dz);
        if distance <= 1. {
            self.next = (self.next + 1) % self.points.len();
            self.wait = dwell;
            return PatrolStep::Arrive(x, z, dwell > 0.);
        }
        let fraction = (dt * speed / distance).min(1.);
        PatrolStep::Move(pos.x + dx * fraction, pos.z + dz * fraction, dx, dz)
    }
}

impl Pal5ScriptContext {
    pub(super) fn update_npcs(&mut self, delta_sec: f32) {
        self.update_npc_turns(delta_sec);
        self.update_patrols(delta_sec);
        let mut animation_chains = Vec::new();
        let mut movement_done = Vec::new();
        for (handle, npc) in self.npcs.iter_mut() {
            npc.effects.retain_mut(|effect| effect.advance(delta_sec));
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
            let Some(target) = npc.move_target else {
                continue;
            };
            let current = npc.entity.transform().borrow().position();
            let delta = Vec3::sub(&target, &current);
            let distance = delta.norm();
            let step = npc.move_speed * delta_sec;
            if step >= distance || distance < 0.001 {
                npc.entity.transform().borrow_mut().set_position(&target);
                npc.move_target = None;
                movement_done.push(*handle);
            } else {
                let next = Vec3::add(&current, &Vec3::scalar_mul(step / distance, &delta));
                npc.entity.transform().borrow_mut().set_position(&next);
            }
        }
        for (handle, animation) in animation_chains {
            self.npc_set_anim(handle as f64, animation as f64);
        }
        for handle in movement_done {
            self.play_npc_anim(handle, IDLE, true);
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
        for e in self.players.values() {
            e.transform().borrow_mut().set_position(&pos);
        }
    }

    fn apply_player_facing(&mut self, dir: Vec3) {
        let len = (dir.x * dir.x + dir.z * dir.z).sqrt();
        if len < 1e-4 {
            return;
        }
        let fwd = Vec3::new(dir.x / len, 0.0, dir.z / len);
        self.player_facing = fwd;
        for e in self.players.values() {
            let pos = e.transform().borrow().position();
            e.transform()
                .borrow_mut()
                .look_at(&actor_look_target(&pos, &fwd));
        }
    }

    fn set_leader_anim(&mut self, animation_id: i32, looping: bool) {
        if self.player_anim == Some(animation_id) {
            return;
        }
        let leader_id = self.leader_role_id();
        let Some(entity) = self.players.get(&leader_id) else {
            return;
        };
        let Some(path) = self
            .asset_loader
            .animation_path(leader_id, animation_id)
            .map(str::to_string)
        else {
            return;
        };
        if let Ok(keyframes) = load_anm(self.asset_loader.vfs(), format!("/Model/{path}")) {
            if let Some(armature) = npc_armature(entity) {
                armature.set_animation(keyframes, vec![]);
                armature.set_looping(looping);
                armature.set_hold_end(!looping);
                armature.play();
                self.player_anim = Some(animation_id);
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
        let step = 140.0 * delta_sec;
        if step >= dist || dist < 1.0 {
            self.apply_player_position(target);
            self.player_move_target = None;
            self.set_leader_anim(200, true);
        } else {
            let nx = current.x + dx * (step / dist);
            let nz = current.z + dz * (step / dist);
            let ny = self
                .scene
                .as_ref()
                .and_then(|s| s.height_at(nx, nz))
                .unwrap_or(current.y);
            self.apply_player_position(Vec3::new(nx, ny, nz));
            self.apply_player_facing(Vec3::new(dx, 0.0, dz));
            self.set_leader_anim(WALK, true);
        }
    }

    pub(super) fn update_player_exploration(&mut self, delta_sec: f32) {
        if self.player_move_target.is_some() {
            return;
        }
        let (forward_in, right_in, orbit_in, walk_mod) = {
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
            (fwd as f32, right as f32, orbit as f32, false)
        };

        if orbit_in != 0.0 {
            self.follow_yaw += orbit_in * 1.8 * delta_sec;
        }

        if forward_in == 0.0 && right_in == 0.0 {
            self.set_leader_anim(200, true);
            return;
        }

        // Move relative to the horizontal camera forward/right vectors.
        let mut cam_fwd_x = self.cam_look.x - self.cam_eye.x;
        let mut cam_fwd_z = self.cam_look.z - self.cam_eye.z;
        let cam_len = (cam_fwd_x * cam_fwd_x + cam_fwd_z * cam_fwd_z).sqrt();
        if cam_len > 1e-3 {
            cam_fwd_x /= cam_len;
            cam_fwd_z /= cam_len;
        } else {
            cam_fwd_x = 0.0;
            cam_fwd_z = 1.0;
        }
        // Left-handed Y-up: right = cross(up, fwd) = (fwd_z, 0, -fwd_x).
        let cam_right_x = cam_fwd_z;
        let cam_right_z = -cam_fwd_x;

        let mut mx = cam_fwd_x * forward_in + cam_right_x * right_in;
        let mut mz = cam_fwd_z * forward_in + cam_right_z * right_in;
        let mlen = (mx * mx + mz * mz).sqrt();
        if mlen < 1e-4 {
            return;
        }
        mx /= mlen;
        mz /= mlen;

        let speed = if walk_mod { 110.0 } else { 240.0 };
        let nx = self.player_pos.x + mx * speed * delta_sec;
        let nz = self.player_pos.z + mz * speed * delta_sec;

        if let Some(ny) = self.scene.as_ref().and_then(|s| s.height_at(nx, nz)) {
            self.apply_player_position(Vec3::new(nx, ny, nz));
        }
        self.apply_player_facing(Vec3::new(mx, 0.0, mz));
        self.set_leader_anim(if walk_mod { WALK } else { RUN }, true);
    }

    fn spawn_model(&self, model_id: i32, x: f32, z: f32) -> Option<ComRc<IEntity>> {
        let scene = self.scene.as_ref()?;
        let item = self.asset_loader.index.get(&(model_id as u32))?;
        let file_path = item.file_path.to_string();
        if !file_path.ends_with(".dff") {
            return None;
        }
        match self.asset_loader.load_story_actor_role(model_id as u32) {
            Ok(entity) => {
                let y = scene.height_at(x, z).unwrap_or(0.0);
                entity
                    .transform()
                    .borrow_mut()
                    .set_position(&Vec3::new(x, y, z));
                if entity.get_component(IArmatureComponent::uuid()).is_some() {
                    if let Some(shadow) =
                        shared::openpal5::shadow::build_actor_shadow(&self.asset_loader)
                    {
                        entity.attach(shadow);
                    }
                }
                scene.scene.add_entity(entity.clone());
                Some(entity)
            }
            Err(e) => {
                log::warn!("PAL5: load model {} ({}): {}", model_id, file_path, e);
                None
            }
        }
    }

    fn spawn_player_model(&self, role_id: i32, x: f32, z: f32) -> Option<ComRc<IEntity>> {
        let player = self.spawn_model(role_id, x, z)?;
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
        let role_id = role_id as i32;
        if !self.party.contains(&role_id) {
            self.party.push(role_id);
        }
        let is_leader = role_id == self.leader_role_id();
        let vis = *self.player_visible.entry(role_id).or_insert(true);
        if self.party.len() == 1 {
            let y = self
                .scene
                .as_ref()
                .and_then(|s| s.height_at(x as f32, z as f32))
                .unwrap_or(0.0);
            self.player_pos = Vec3::new(x as f32, y, z as f32);
        }
        if !is_leader || !vis {
            return;
        }
        if let Some(e) = self.spawn_player_model(role_id, x as f32, z as f32) {
            e.set_visible(true);
            self.players.insert(role_id, e);
            self.player_anim = None;
            self.set_leader_anim(200, true);
        }
    }

    pub fn player_add(&mut self, role_id: f64) {
        let pos = self.player_pos;
        self.player_create(role_id, pos.x as f64, pos.z as f64);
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

    pub fn player_set_at(&mut self, _role_id: f64, dx: f64, dz: f64) {
        self.apply_player_facing(Vec3::new(dx as f32, 0.0, dz as f32));
        // Point follow camera behind the player's new facing direction.
        let len = (dx * dx + dz * dz).sqrt();
        if len > 1e-4 {
            self.follow_yaw = (dx as f32).atan2(dz as f32);
        }
    }

    pub fn player_set_at_pos(&mut self, role_id: f64, x: f64, z: f64) {
        let dx = x - self.player_pos.x as f64;
        let dz = z - self.player_pos.z as f64;
        self.player_set_at(role_id, dx, dz);
    }

    pub fn player_control(&mut self, on: f64) {
        self.player_control = on != 0.0;
        if self.player_control {
            self.player_move_target = None;
            if self.cam_mode == CameraMode::Static {
                self.cam_mode = CameraMode::FollowPlayer;
            }
            self.set_leader_anim(200, true);
        }
    }

    pub fn player_stop(&mut self) {
        self.player_move_target = None;
        self.set_leader_anim(200, true);
    }

    pub fn player_move_to(&mut self, x: f64, z: f64) {
        let y = self
            .scene
            .as_ref()
            .and_then(|s| s.height_at(x as f32, z as f32))
            .unwrap_or(self.player_pos.y);
        self.player_move_target = Some(Vec3::new(x as f32, y, z as f32));
    }

    pub fn player_move_back_to(&mut self, _role_id: f64, x: f64, z: f64) {
        self.player_move_to(x, z);
    }

    pub fn player_get_pos(&self, _role_id: f64) -> (f64, f64, f64) {
        (
            self.player_pos.x as f64,
            self.player_pos.y as f64,
            self.player_pos.z as f64,
        )
    }

    pub fn player_get_level(&mut self, _role_id: f64) -> f64 {
        1.0
    }

    pub fn player_set_anim(&mut self, _role_id: f64, anim_id: f64) {
        let anim = anim_id as i32;
        self.player_anim = None;
        self.set_leader_anim(anim, anim == 200);
    }

    pub fn player_at(&self, x: f64, z: f64) -> bool {
        self.player_move_target.is_none()
            || ((self.player_pos.x - x as f32).abs() < 2.0
                && (self.player_pos.z - z as f32).abs() < 2.0)
    }

    pub fn player_get_main_player(&mut self) -> f64 {
        self.leader_role_id() as f64
    }

    pub fn player_set_main_player(&mut self, role_id: f64) {
        let role_id = role_id as i32;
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
        self.party.retain(|&id| id != role_id);
        self.player_visible.remove(&role_id);
        if let Some(e) = self.players.remove(&role_id) {
            e.set_visible(false);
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
        self.create_npc(npc_id, handle, x, None, z);
    }

    fn create_npc(&mut self, npc_id: f64, handle: f64, x: f64, y: Option<f32>, z: f64) {
        let npc_id = npc_id as i32;
        let (model_id, model_scale) = self
            .asset_loader
            .npc_model(npc_id)
            .unwrap_or((npc_id, Vec3::new(1.0, 1.0, 1.0)));
        let is_title_ship = self.title_script.is_some() && model_id == 13581;
        let (x, z) = (x as f32, z as f32);
        let entity = if self.title_script.is_some() {
            self.spawn_title_actor(model_id, is_title_ship, x, y, z)
        } else {
            self.spawn_model(model_id, x, z)
        };
        if let Some(e) = entity {
            e.transform().borrow_mut().scale_local(&model_scale);
            if self.title_script.is_some() {
                self.npc_destroy(handle);
            }
            self.npcs.insert(
                handle as i32,
                Npc {
                    entity: e,
                    effects: Vec::new(),
                    model_id,
                    source_id: npc_id,
                    model_scale,
                    facing: Vec3::new(0.0, 0.0, 1.0),
                    turn_target: None,
                    head_turn: None,
                    move_target: None,
                    move_speed: 90.0,
                    animation: None,
                    next_animation: None,
                    patrol: None,
                },
            );
            let idle = if is_title_ship { 0 } else { IDLE };
            if self.asset_loader.animation_path(model_id, idle).is_some() {
                self.play_npc_anim(handle as i32, idle, true);
            }
            if let Some(y) = y
                && self.title_script.is_none()
            {
                self.npc_set_pos_3d(handle, f64::from(x), f64::from(y), f64::from(z));
            }
        } else {
            log::warn!(
                "PAL5: npc.Create({npc_id}, {}) could not load model {model_id}",
                handle
            );
        }
    }

    pub fn npc_create_float(&mut self, npc_id: f64, handle: f64, x: f64, y: f64, z: f64) {
        self.create_npc(npc_id, handle, x, Some(y as f32), z);
    }

    fn spawn_title_actor(
        &self,
        model_id: i32,
        ship: bool,
        x: f32,
        y: Option<f32>,
        z: f32,
    ) -> Option<ComRc<IEntity>> {
        let scene = self.scene.as_ref()?;
        let y = y.or_else(|| self.npc_surface_height(x, z));
        let Some(y) = y else {
            log::warn!("PAL5: no title NPC surface at {x}, {z}");
            return None;
        };
        let loaded = if ship {
            self.asset_loader.load_role_model(model_id as u32)
        } else {
            self.asset_loader.load_harbor_pedestrian(model_id as u32)
        };
        match loaded {
            Ok(entity) => {
                entity
                    .transform()
                    .borrow_mut()
                    .set_position(&Vec3::new(x, y, z));
                if !ship
                    && npc_armature(&entity).is_some()
                    && let Some(shadow) =
                        shared::openpal5::shadow::build_actor_shadow(&self.asset_loader)
                {
                    entity.attach(shadow);
                }
                scene.scene.add_entity(entity.clone());
                Some(entity)
            }
            Err(error) => {
                log::warn!("PAL5: cannot load title actor {model_id}: {error:#}");
                None
            }
        }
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
        if mode != 0. {
            log::warn!("PAL5: unsupported NPC patrol type {mode}");
        } else if let Some(npc) = self.npcs.get_mut(&(handle as i32)) {
            npc.patrol.get_or_insert_with(NpcPatrol::default);
        }
    }

    pub fn npc_add_patrol_point(&mut self, handle: f64, x: f64, z: f64, dwell: f64) {
        let point = [x as f32, z as f32, dwell as f32];
        if !point.into_iter().all(f32::is_finite) || dwell < 0. {
            log::warn!("PAL5: invalid NPC patrol point ({x}, {z}, {dwell})");
            return;
        }
        if let Some(npc) = self.npcs.get_mut(&(handle as i32)) {
            npc.patrol
                .get_or_insert_with(NpcPatrol::default)
                .points
                .push(point);
        }
    }

    fn npc_surface_height(&self, x: f32, z: f32) -> Option<f32> {
        if let Some(title) = &self.title_script {
            let origin = Vec3::new(x, 200., z);
            return title
                .dock
                .as_ref()?
                .cast_aaray(&origin, radiance::utils::ray_casting::AARayDirection::NY)
                .map(|distance| origin.y - distance);
        }
        self.scene.as_ref()?.height_at(x, z)
    }

    fn update_patrols(&mut self, dt: f32) {
        let mut steps = Vec::new();
        let title = self.title_script.is_some();
        for (&handle, npc) in &mut self.npcs {
            let Some(patrol) = &mut npc.patrol else {
                continue;
            };
            if npc.move_target.is_some() || patrol.points.is_empty() {
                continue;
            }
            let pos = npc.entity.transform().borrow().position();
            let speed = if title { 30. } else { npc.move_speed };
            steps.push((handle, patrol.advance(pos, dt, speed)));
        }
        for (handle, step) in steps {
            let (point, clip) = match step {
                PatrolStep::Hold => (None, Some(IDLE)),
                PatrolStep::Arrive(x, z, dwell) => (Some((x, z, None)), dwell.then_some(IDLE)),
                PatrolStep::Move(x, z, dx, dz) => (Some((x, z, Some((dx, dz)))), Some(WALK)),
            };
            let height = point.and_then(|(x, z, _)| self.npc_surface_height(x, z));
            let npc = self.npcs.get_mut(&handle).unwrap();
            if let Some((x, z, facing)) = point {
                let Some(y) = height else {
                    log::warn!("PAL5: NPC {handle} patrol stopped: no surface at {x}, {z}");
                    npc.patrol = None;
                    continue;
                };
                npc.entity
                    .transform()
                    .borrow_mut()
                    .set_position(&Vec3::new(x, y, z));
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
        self.npc_create(monster_id, handle, x, z);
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

    pub fn npc_dash_to(&mut self, handle: f64, x: f64, z: f64) {
        self.start_npc_move(handle as i32, x as f32, None, z as f32, Some(RUN));
        if let Some(npc) = self.npcs.get_mut(&(handle as i32)) {
            npc.move_speed = npc.move_speed.max(260.0);
        }
    }

    pub fn npc_stop(&mut self, handle: f64) {
        if let Some(npc) = self.npcs.get_mut(&(handle as i32)) {
            npc.move_target = None;
            npc.turn_target = None;
        }
        self.play_npc_anim(handle as i32, IDLE, true);
    }

    pub fn npc_set_pos(&mut self, handle: f64, x: f64, z: f64) {
        let y = self
            .scene
            .as_ref()
            .and_then(|scene| scene.height_at(x as f32, z as f32))
            .unwrap_or(0.0);
        if let Some(npc) = self.npcs.get_mut(&(handle as i32)) {
            npc.move_target = None;
            npc.entity
                .transform()
                .borrow_mut()
                .set_position(&Vec3::new(x as f32, y, z as f32));
        }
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

    pub fn npc_move_to(&mut self, handle: f64, x: f64, z: f64) {
        self.start_npc_move(handle as i32, x as f32, None, z as f32, Some(WALK));
    }

    pub fn npc_run_to(&mut self, handle: f64, x: f64, z: f64) {
        self.start_npc_move(handle as i32, x as f32, None, z as f32, Some(RUN));
    }

    pub fn npc_move_back_to(&mut self, handle: f64, x: f64, z: f64) {
        let (x, z) = (x as f32, z as f32);
        let y = self
            .scene
            .as_ref()
            .and_then(|scene| scene.height_at(x, z))
            .unwrap_or(0.0);
        if let Some(npc) = self.npcs.get_mut(&(handle as i32)) {
            npc.move_target = Some(Vec3::new(x, y, z));
            npc.move_speed = 90.0;
        }
    }

    pub fn npc_set_visible(&mut self, handle: f64, visible: f64) {
        if let Some(npc) = self.npcs.get(&(handle as i32)) {
            npc.entity.set_visible(visible != 0.0);
        }
    }

    pub fn npc_destroy(&mut self, handle: f64) {
        if let Some(npc) = self.npcs.remove(&(handle as i32)) {
            npc.entity.set_visible(false);
        }
    }

    pub fn npc_is_created(&mut self, handle: f64) -> f64 {
        self.npcs.contains_key(&(handle as i32)) as i32 as f64
    }

    pub fn npc_at(&self, handle: f64, x: f64, y: Option<f64>, z: f64) -> bool {
        let Some(npc) = self.npcs.get(&(handle as i32)) else {
            return true;
        };
        let position = npc.entity.transform().borrow().position();
        if self.game == shared::GameType::PAL5Q {
            return npc.move_target.is_none() && prequel_npc_near(position, x, y, z);
        }
        (position.x - x as f32).abs() < 1.0
            && y.is_none_or(|y| y == 0.0 || (position.y - y as f32).abs() < 1.0)
            && (position.z - z as f32).abs() < 1.0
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
            npc.move_speed = (speed as f32) * 60.0;
        }
    }

    pub fn npc_set_anim(&mut self, handle: f64, animation_id: f64) {
        let animation_id = animation_id as i32;
        let title_ship_idle = self.title_script.is_some()
            && animation_id == 0
            && self
                .npcs
                .get(&(handle as i32))
                .is_some_and(|npc| npc.model_id == 13581);
        self.play_npc_anim(
            handle as i32,
            animation_id,
            animation_id == IDLE || title_ship_idle,
        );
    }

    fn play_npc_anim(&mut self, handle: i32, animation_id: i32, looping: bool) {
        let Some(npc) = self.npcs.get_mut(&handle) else {
            return;
        };
        let Some(path) = self
            .asset_loader
            .animation_path(npc.model_id, animation_id)
            .map(str::to_string)
        else {
            log::debug!(
                "PAL5: model {} has no animation {animation_id}",
                npc.model_id
            );
            return;
        };
        match load_anm(self.asset_loader.vfs(), format!("/Model/{path}")) {
            Ok(keyframes) => {
                if let Some(armature) = npc_armature(&npc.entity) {
                    armature.set_animation(keyframes, vec![]);
                    armature.set_looping(looping);
                    armature.set_hold_end(!looping);
                    armature.play();
                    npc.animation = Some(animation_id);
                    npc.next_animation = None;
                } else {
                    log::warn!("PAL5: npc {handle} has no armature for animation {animation_id}");
                }
            }
            Err(e) => log::warn!("PAL5: animation {animation_id} ('{path}') failed: {e}"),
        }
    }

    fn start_npc_move(
        &mut self,
        handle: i32,
        x: f32,
        explicit_y: Option<f32>,
        z: f32,
        locomotion: Option<i32>,
    ) {
        let y = explicit_y
            .or_else(|| self.scene.as_ref().and_then(|scene| scene.height_at(x, z)))
            .unwrap_or(0.0);
        if let Some(npc) = self.npcs.get_mut(&handle) {
            let target = Vec3::new(x, y, z);
            let current = npc.entity.transform().borrow().position();
            npc.turn_target = None;
            set_npc_facing(npc, x - current.x, z - current.z);
            npc.move_target = Some(target);
            if locomotion == Some(RUN) {
                npc.move_speed = npc.move_speed.max(150.0);
            }
        }
        if let Some(animation) = locomotion {
            self.play_npc_anim(handle, animation, true);
        } else if let Some(armature) = self
            .npcs
            .get(&handle)
            .and_then(|npc| npc_armature(&npc.entity))
        {
            armature.set_looping(true);
        }
    }

    pub fn npc_float_to(&mut self, handle: f64, x: f64, y: f64, z: f64) {
        // FloatTo moves a scripted prop without replacing its chosen action.
        self.start_npc_move(handle as i32, x as f32, Some(y as f32), z as f32, None);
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

    pub fn npc_get_at(&self, handle: f64) -> (f64, f64) {
        self.npcs
            .get(&(handle as i32))
            .map(|n| (n.facing.x as f64, n.facing.z as f64))
            .unwrap_or((0.0, 1.0))
    }

    pub fn npc_get_current_id(&self) -> f64 {
        0.0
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

fn prequel_npc_near(position: Vec3, x: f64, y: Option<f64>, z: f64) -> bool {
    let target = Vec3::new(x as f32, y.map_or(position.y, |y| y as f32), z as f32);
    Vec3::sub(&target, &position).norm() < 5.0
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

pub(super) fn actor_look_target(position: &Vec3, forward: &Vec3) -> Vec3 {
    Vec3::new(position.x - forward.x, position.y, position.z - forward.z)
}

fn npc_armature(entity: &ComRc<IEntity>) -> Option<ComRc<IArmatureComponent>> {
    entity
        .get_component(IArmatureComponent::uuid())
        .and_then(|component| component.query_interface::<IArmatureComponent>())
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance::scene::CoreEntity;

    #[test]
    fn prequel_npc_wait_uses_a_strict_five_unit_radius() {
        let end = Vec3::new(2705.0, 20.0, 1103.0);
        assert!(prequel_npc_near(end, 2705.0, None, 1100.0));
        assert!(!prequel_npc_near(end, 2709.0, None, 1100.0));
        assert!(!prequel_npc_near(end, 2705.0, Some(0.0), 1103.0));
        assert!(prequel_npc_near(end, 2705.0, Some(20.0), 1103.0));
    }

    #[test]
    fn npc_turn_crosses_yaw_wrap_without_snapping_or_reversing() {
        let mut npc = Npc {
            effects: Vec::new(),
            entity: CoreEntity::create("actor".into(), true),
            model_id: 0,
            source_id: 0,
            model_scale: Vec3::new(0.3, 0.4, 0.5),
            facing: Vec3::new(0.0, 0.0, 1.0),
            turn_target: Some((-170.0f32).to_radians()),
            head_turn: None,
            move_target: None,
            move_speed: 0.0,
            animation: None,
            next_animation: None,
            patrol: None,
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
    #[ignore = "requires PAL5_ASSET_PATH with a local PAL5 installation"]
    fn installed_opening_cues_resolve_authored_actor_clips() {
        use common::store_ext::StoreExt2;
        use fileformats::role_bin::RoleBinFile;
        use std::path::Path;

        let root = std::env::var("PAL5_ASSET_PATH").unwrap();
        let vfs = packfs::init_virtual_fs(&root, shared::GameType::PAL5.pkg_key());
        for (table, cues) in [
            (
                "role_00.bin",
                &[
                    (1, 230, "guancha.anm"),
                    (1, 216, "sikao.anm"),
                    (1, 233, "wunai.anm"),
                    (104, IDLE, "zhanli.anm"),
                    (104, WALK, "zoulu.anm"),
                    (598, 219, "098si.anm"),
                    (602, 219, "102si.anm"),
                    (603, 204, "103xiuxian.anm"),
                    (106, 221, "juqing04.anm"),
                ][..],
            ),
            (
                "role_01.bin",
                &[
                    (6506, WALK, "tiao.anm"),
                    (6506, RUN, "fei.anm"),
                    (6506, 204, "niutou.anm"),
                ][..],
            ),
        ] {
            let bytes = vfs.read_to_end(format!("/Config/{table}")).unwrap();
            let role = RoleBinFile::read(&bytes).unwrap();
            let groups = role.read_animation_groups(&bytes).unwrap();
            for &(model, action, expected) in cues {
                let (_, clips) = groups.iter().find(|(id, _)| *id == model).unwrap();
                let path = clips
                    .iter()
                    .find(|clip| clip.id == action)
                    .unwrap()
                    .path
                    .to_string()
                    .replace('\\', "/");
                assert_eq!(Path::new(&path).file_name().unwrap(), expected);
                assert!(!load_anm(&vfs, format!("/Model/{path}")).unwrap().is_empty());
            }
        }
    }
}
