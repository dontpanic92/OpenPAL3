use std::rc::Rc;

use crosscom::ComRc;
use fileformats::pal3::ghost_hunt::{GhostHuntCatalog, GhostHuntGhost, GhostHuntTrap};
use radiance::{
    comdef::{IEntity, IEntityExt, IScene, ISceneExt, ISceneManager},
    components::mesh::AnimatedMeshComponent,
    math::Vec3,
};
use rand::{Rng, seq::SliceRandom};

use super::{
    asset_manager::AssetManager,
    combat::target_picking::PickRay,
    comdef::IScnSceneComponent,
    directors::SceneManagerExtensions,
    loaders::scn_loader::ScnFile,
    scene::{RoleAnimationRepeatMode, RoleController, ScnScene, cvd_entity},
    states::{inventory::InventoryState, persistent_state::PersistentState},
};

pub const ARENA: (&str, &str) = ("y01", "1");

// PAL3A 0x517126 and 0x517162 choose different layer-zero cells from 0x5f4338.
const ROUND_SPAWNS: [(i32, i32); 6] = [
    (72, 7),
    (89, 97),
    (203, 99),
    (6, 182),
    (181, 212),
    (107, 271),
];
const ROUNDS: [(usize, u32); 5] = [(6, 300), (8, 240), (10, 220), (12, 200), (14, 180)]; // PAL3A 0x515e05.
const PLAYER_HEALTH: i32 = 100; // PAL3A 0x51a9ed.
const CONTACT_HIT_CLIP: &str = "z05"; // ACT_BeAttack (action 33).
const NAV_CELL_SIZE: f32 = 12.;
const RETREAT_RANGE: f32 = 6. * NAV_CELL_SIZE;
const MIRROR_RANGE: f32 = 12. * NAV_CELL_SIZE;
const MIRROR_SECONDS: f32 = 2.5;
pub(crate) const SHADOW_TOOL: u32 = 6705;
pub(crate) const CLAMP_TOOL: u32 = 6704;
const FLOOR_TRAP: usize = 4;

#[derive(Clone, Copy)]
enum GhostRecovery {
    None,
    FadeOut(f32),
    Hidden(f32),
    FadeIn(f32),
    Boss(f32),
    Clamped(f32),
}

struct Ghost {
    entity: ComRc<IEntity>,
    attack: i32,
    boss: bool,
    moving: bool,
    roam_target: Vec3,
    home: Vec3,
    retreating: bool,
    recovery: GhostRecovery,
}

impl Ghost {
    fn animate_movement(&mut self, moving: bool) {
        if self.moving == moving {
            return;
        }
        self.moving = moving;
        let role = RoleController::get_role_controller(self.entity.clone()).unwrap();
        let role = role.inner::<RoleController>();
        if moving {
            role.play_anim(
                if self.boss { "c02" } else { "z3" },
                RoleAnimationRepeatMode::Loop,
            );
        } else {
            role.idle();
        }
    }

    fn recover(&mut self, delta: f32, spawns: &[Vec3]) -> bool {
        let role = RoleController::get_role_controller(self.entity.clone()).unwrap();
        let role = role.inner::<RoleController>();
        // PAL3A 0x518150 keeps ordinary ghosts out of play until all three phases finish.
        self.recovery = match self.recovery {
            GhostRecovery::None => return false,
            GhostRecovery::FadeOut(alpha) => {
                let alpha = alpha - 3. * delta;
                role.set_model_alpha(Some(alpha.max(0.)));
                if alpha < 0. {
                    self.entity.set_visible(false);
                    GhostRecovery::Hidden(3.)
                } else {
                    GhostRecovery::FadeOut(alpha)
                }
            }
            GhostRecovery::Hidden(time) if time > delta => GhostRecovery::Hidden(time - delta),
            GhostRecovery::Hidden(_) => {
                let position = *spawns.choose(&mut rand::thread_rng()).unwrap();
                self.home = position;
                self.roam_target = position;
                self.retreating = false;
                self.entity.transform().borrow_mut().set_position(&position);
                role.sync_external_position(position);
                self.entity.set_visible(true);
                GhostRecovery::FadeIn(0.)
            }
            GhostRecovery::FadeIn(alpha) if alpha + 3. * delta <= 1. => {
                let alpha = alpha + 3. * delta;
                role.set_model_alpha(Some(alpha));
                GhostRecovery::FadeIn(alpha)
            }
            GhostRecovery::FadeIn(_) => {
                role.set_model_alpha(None);
                GhostRecovery::None
            }
            GhostRecovery::Boss(time) if time > delta => GhostRecovery::Boss(time - delta),
            GhostRecovery::Clamped(time) if time > delta => GhostRecovery::Clamped(time - delta),
            GhostRecovery::Boss(_) | GhostRecovery::Clamped(_) => GhostRecovery::None,
        };
        true
    }
}

struct Clamp {
    entity: ComRc<IEntity>,
    cell: (i32, i32),
}

struct FloorTrap {
    entity: ComRc<IEntity>,
    cell: (i32, i32),
    elapsed: Option<f32>,
    duration: f32,
}

#[derive(PartialEq, Eq)]
pub(crate) enum GhostHuntResult {
    Won,
    Timeout,
    Defeated,
}

struct GhostHuntRound {
    tools: GhostHuntToolSession,
    ghosts: Vec<Ghost>,
    eligible_spawns: Vec<Vec3>,
    clamps: Vec<Clamp>,
    clamps_placed: u16,
    seconds_left: u32,
    health: i32,
    boss_health: i32,
    elapsed: f32,
    last_boss_hit: Option<f32>,
    combo: u32,
    combo_links: u32,
    reward: Option<i32>,
    hit_recovery: f32,
    contact_radius: f32,
}

impl GhostHuntRound {
    fn active(&self) -> bool {
        self.result().is_none()
    }

    fn result(&self) -> Option<GhostHuntResult> {
        if self.boss_health == 0 {
            Some(GhostHuntResult::Won)
        } else if self.seconds_left == 0 {
            Some(GhostHuntResult::Timeout)
        } else if self.health == 0 {
            Some(GhostHuntResult::Defeated)
        } else {
            None
        }
    }

    fn damage_boss(&mut self, value: i32) {
        // PAL3A 0x51c21a: the second hit inside three seconds adds 20%, the next 30%.
        let value = if self
            .last_boss_hit
            .is_some_and(|last| self.elapsed - last < 3.)
        {
            self.combo += 1;
            self.combo_links += 1;
            value as f32 * (1. + self.combo as f32 * 0.1)
        } else {
            self.combo = 1;
            value as f32
        };
        self.last_boss_hit = Some(self.elapsed);
        self.boss_health = (self.boss_health as f32 + value).max(0.) as i32;
    }

    fn stop(&mut self) {
        RoleController::get_role_controller(self.tools.role.clone())
            .unwrap()
            .inner::<RoleController>()
            .idle();
        self.tools.clear_shadow();
        for ghost in &mut self.ghosts {
            ghost.animate_movement(false);
        }
    }
}

pub(crate) struct GhostHuntArena {
    scene: ComRc<IScene>,
    component: ComRc<IScnSceneComponent>,
    adventure: ComRc<IScene>,
    adventure_active: bool,
    data: GhostHuntData,
    round: Option<GhostHuntRound>,
    level: usize,
    floor_traps: Vec<FloorTrap>,
    preparation_cost: i32,
    countdown_elapsed: f32,
}

impl GhostHuntArena {
    pub(crate) fn enter(
        assets: &Rc<AssetManager>,
        scenes: &ComRc<ISceneManager>,
    ) -> anyhow::Result<Self> {
        let adventure = scenes
            .scene()
            .ok_or_else(|| anyhow::anyhow!("No adventure scene to return to"))?;
        let (scene, data) = assets.load_ghost_hunt_arena()?;
        let adventure_active = adventure.is_active();
        adventure.set_active(false);
        scenes.push_scene(scene.clone());

        let component = scenes.scn_scene().unwrap();
        let arena = Self {
            scene,
            component,
            adventure,
            adventure_active,
            data,
            round: None,
            level: 0,
            floor_traps: Vec::new(),
            preparation_cost: 0,
            countdown_elapsed: 0.,
        };
        arena.preview_camera();
        Ok(arena)
    }

    fn preview_camera(&self) {
        let scn = self.component.inner::<ScnScene>();
        let region = &self.data.regions[0];
        let target = scn.nav_coord_to_scene_coord(
            0,
            (region.min.0 as f32 + region.max.0 as f32) * 0.5,
            (region.min.1 as f32 + region.max.1 as f32) * 0.5,
        );
        let mut camera = self.scene.camera_mut();
        camera.set_fov43(30_f32.to_radians());
        camera
            .transform_mut()
            .set_position(&Vec3::add(&target, &Vec3::new(400., 400., 400.)))
            .look_at(&target);
    }

    pub(crate) fn scene(&self) -> ComRc<IScene> {
        self.scene.clone()
    }

    pub(crate) fn round_counters(&self) -> Option<(u32, i32)> {
        self.round
            .as_ref()
            .map(|round| (round.seconds_left, round.health))
    }

    pub(crate) fn boss_health(&self) -> Option<i32> {
        self.round.as_ref().map(|round| round.boss_health)
    }

    pub(crate) fn reward(&self) -> Option<i32> {
        self.round.as_ref().and_then(|round| round.reward)
    }

    pub(crate) fn level(&self) -> usize {
        self.level + 1
    }

    pub(crate) fn result(&self) -> Option<GhostHuntResult> {
        self.round.as_ref().and_then(GhostHuntRound::result)
    }

    pub(crate) fn next_round_available(&self) -> bool {
        self.result() == Some(GhostHuntResult::Won) && self.level + 1 < ROUNDS.len()
    }

    pub(crate) fn next_round(&mut self) {
        if self.next_round_available() {
            self.level += 1;
            self.clear_round();
        }
    }

    /// Returns true only on the frame the countdown reaches zero.
    pub(crate) fn tick_countdown(&mut self, delta_sec: f32) -> bool {
        let Some(round) = self.round.as_mut().filter(|round| round.active()) else {
            return false;
        };
        // PAL3A 0x51c7b7 debits at most one second per tick and preserves the remainder.
        self.countdown_elapsed += delta_sec;
        if self.countdown_elapsed < 1. {
            return false;
        }
        self.countdown_elapsed -= 1.;
        round.seconds_left -= 1;
        if round.seconds_left != 0 {
            return false;
        }
        round.stop();
        true
    }

    pub(crate) fn retry(&mut self) {
        if matches!(
            self.result(),
            Some(GhostHuntResult::Defeated | GhostHuntResult::Timeout)
        ) {
            self.clear_round();
        }
    }

    fn clear_round(&mut self) {
        let round = self.round.take().unwrap();
        RoleController::get_role_controller(round.tools.role.clone())
            .unwrap()
            .inner::<RoleController>()
            .set_active(false);
        for ghost in round.ghosts {
            self.scene
                .inner::<radiance::scene::CoreScene>()
                .remove_entities_by_name(&ghost.entity.name());
        }
        for clamp in round.clamps {
            self.scene
                .inner::<radiance::scene::CoreScene>()
                .remove_entities_by_name(&clamp.entity.name());
        }
        for trap in self.floor_traps.drain(..) {
            self.scene
                .inner::<radiance::scene::CoreScene>()
                .remove_entities_by_name(&trap.entity.name());
        }
        self.preparation_cost = 0;
        self.preview_camera();
    }

    pub(crate) fn start(&mut self, assets: Rc<AssetManager>) -> anyhow::Result<()> {
        if self.round.is_some() {
            return Ok(());
        }
        let scn = self.component.inner::<ScnScene>();
        let nav = scn.nav();
        let mut rng = rand::thread_rng();
        let mut spawns: Vec<_> = ROUND_SPAWNS
            .into_iter()
            .filter_map(|cell| nav.role_grid_position(0, cell))
            .collect();
        spawns.shuffle(&mut rng);
        let [position, boss_position, ..] = spawns.as_slice() else {
            anyhow::bail!("Ghost Hunt requires distinct player and boss spawns on arena NAV");
        };
        let player = scn
            .get_role_entity(0)
            .ok_or_else(|| anyhow::anyhow!("Ghost Hunt player role is missing"))?;
        let controller = RoleController::get_role_controller(player.clone())
            .ok_or_else(|| anyhow::anyhow!("Ghost Hunt player role has no controller"))?;
        let tools = GhostHuntToolSession::new(assets.clone(), player.clone())
            .ok_or_else(|| anyhow::anyhow!("Ghost Hunt requires PAL3A"))?;
        let mut ghosts =
            vec![self.build_ghost(&assets, 0, "GHOST_HUNT_BOSS".into(), *boss_position)?];
        let (width, height) = nav.get_map_size(0);
        // PAL3A 0x5169f6 retries cells below clearance 3 or inside FreeRangeL
        // of a preserved arena object. Enumerating eligible cells avoids unbounded retries.
        let mut eligible = Vec::new();
        for z in 0..height as i32 {
            for x in 0..width as i32 {
                if nav
                    .get(0, x, z)
                    .is_some_and(|point| point.distance_to_border >= 3)
                    && let Some(candidate) = nav.role_grid_position(0, (x, z))
                    && self.data.spawn_anchors.iter().all(|anchor| {
                        Vec3::sub(&candidate, anchor).norm() >= self.data.spawn_exclusion_radius
                    })
                {
                    eligible.push(candidate);
                }
            }
        }
        let (ghost_count, seconds_left) = ROUNDS[self.level];
        for slot in 0..ghost_count {
            let position = *eligible.choose(&mut rng).ok_or_else(|| {
                anyhow::anyhow!("No eligible Ghost Hunt ghost spawn on arena NAV")
            })?;
            let kind = rng.gen_range(1..=3);
            ghosts.push(self.build_ghost(&assets, kind, format!("GHOST_HUNT_{slot}"), position)?);
        }
        let controller = controller.inner::<RoleController>();
        player.transform().borrow_mut().set_position(position);
        controller.set_nav_layer(0);
        controller.sync_external_position(*position);
        controller.set_active(true);
        controller.idle();
        for ghost in &ghosts {
            self.scene.add_entity(ghost.entity.clone());
        }
        let contact_radius = controller
            .collision_bounds()
            .map_or(0., |(min, max)| 0.8 * (max.x - min.x).hypot(max.z - min.z));
        self.round = Some(GhostHuntRound {
            tools,
            ghosts,
            eligible_spawns: eligible,
            clamps: Vec::new(),
            clamps_placed: 0,
            seconds_left,
            health: PLAYER_HEALTH,
            boss_health: self.data.catalog.ghosts[0].hp,
            elapsed: 0.,
            last_boss_hit: None,
            combo: 1,
            combo_links: 0,
            reward: None,
            hit_recovery: 0.,
            contact_radius,
        });
        self.follow_player(*position);
        Ok(())
    }

    fn build_ghost(
        &self,
        assets: &Rc<AssetManager>,
        kind: i32,
        name: String,
        position: Vec3,
    ) -> anyhow::Result<Ghost> {
        let GhostHuntGhost {
            name: model,
            attack,
            ..
        } = self
            .data
            .catalog
            .ghosts
            .get(kind as usize)
            .filter(|ghost| ghost.kind == kind)
            .ok_or_else(|| anyhow::anyhow!("Missing Ghost Hunt ghost archetype {kind}"))?;
        // PAL3A 0x4151f1 uses C01 for scene ghost slot zero, the boss.
        let action = if kind == 0 { "C01" } else { "Z1" };
        let entity = assets
            .load_role(model, action, name, false)
            .ok_or_else(|| anyhow::anyhow!("Cannot load Ghost Hunt role {model}/{action}"))?;
        entity.transform().borrow_mut().set_position(&position);
        let controller = RoleController::get_role_controller(entity.clone()).unwrap();
        let controller = controller.inner::<RoleController>();
        controller.sync_external_position(position);
        controller.set_active(true);
        controller.idle();
        Ok(Ghost {
            entity,
            attack: *attack,
            boss: kind == 0,
            moving: false,
            roam_target: position,
            home: position,
            retreating: false,
            recovery: GhostRecovery::None,
        })
    }

    fn follow_player(&self, position: Vec3) {
        // PAL3A 0x5171a2 selects camera preset 0 (0x41ab04).
        let pitch = 0.53_f32;
        let yaw = f32::from_bits(0xbf6b3e12);
        let horizontal = 1144. * pitch.cos();
        let offset = Vec3::new(
            -horizontal * yaw.sin(),
            1144. * pitch.sin(),
            horizontal * yaw.cos(),
        );
        let mut camera = self.scene.camera_mut();
        camera.set_fov43(26_f32.to_radians());
        camera
            .transform_mut()
            .set_position(&Vec3::add(&position, &offset))
            .look_at(&position);
    }

    pub(crate) fn update_player(&mut self, direction: Vec3, delta_sec: f32) {
        let Some(round) = self.round.as_mut().filter(|round| round.active()) else {
            return;
        };
        let tools = &mut round.tools;
        tools.update(delta_sec);
        let player = tools.role.clone();
        let controller = RoleController::get_role_controller(player.clone()).unwrap();
        let controller = controller.inner::<RoleController>();
        let mut position = player.transform().borrow().position();
        if round.hit_recovery > 0. && controller.script_task_active() {
            return;
        }
        let start = position;
        if delta_sec > 0. && direction.norm() > 0.5 {
            position = Self::nav_step(
                self.component.inner::<ScnScene>(),
                position,
                direction,
                175. * delta_sec.min(0.1),
            );
        }
        if Vec3::sub(&position, &start).norm() > 0. {
            let target = Vec3::new(position.x, start.y, position.z);
            player
                .transform()
                .borrow_mut()
                .look_at(&target)
                .set_position(&position);
            controller.sync_external_position(position);
            controller.run();
        } else {
            controller.idle();
        }
        self.follow_player(position);
    }

    pub(crate) fn update_ghosts(&mut self, delta: f32) -> bool {
        let Some(round) = self
            .round
            .as_mut()
            .filter(|round| round.active() && delta > 0.)
        else {
            return false;
        };
        let player = round.tools.role.transform().borrow().position();
        round.elapsed += delta;
        let scn = self.component.inner::<ScnScene>();
        for ghost in &mut round.ghosts {
            if ghost.recover(delta, &round.eligible_spawns) {
                continue;
            }
            let position = ghost.entity.transform().borrow().position();
            let away = Vec3::sub(&position, &player);
            let distance = away.norm();
            // PAL3A 0x4153ec/0x4155fd use separate enter and stay ranges for the mirror.
            ghost.retreating = !ghost.boss
                && ((round.tools.mirror_left > 0.
                    && if ghost.retreating {
                        distance <= 1.4 * MIRROR_RANGE
                    } else {
                        distance < MIRROR_RANGE
                    })
                    || (round.hit_recovery > 0. && distance < RETREAT_RANGE));
            let (target, speed) = if ghost.retreating {
                (Vec3::add(&position, &away), self.data.free_speed * 1.4)
            } else if distance < 0.8 * self.data.walk_range {
                (player, self.data.attack_speed)
            } else {
                if Vec3::sub(&ghost.roam_target, &position).norm() < NAV_CELL_SIZE {
                    ghost.roam_target = Self::random_roam_target(ghost.home, self.data.walk_range);
                }
                (ghost.roam_target, self.data.free_speed * 0.5)
            };
            let offset = Vec3::new(target.x - position.x, 0., target.z - position.z);
            let length = offset.norm();
            let mut next = position;
            if length > 0.01 {
                let direction = Vec3::scalar_mul(length.recip(), &offset);
                let step = (speed * delta.min(0.1)).min(length);
                next = Self::nav_step(scn, position, direction, step);
                if Vec3::sub(&next, &position).norm() < 0.01 {
                    for turn in [
                        Vec3::new(direction.x, 0., 0.),
                        Vec3::new(0., 0., direction.z),
                    ] {
                        next = Self::nav_step(scn, position, turn, step);
                        if Vec3::sub(&next, &position).norm() >= 0.01 {
                            break;
                        }
                    }
                }
            }
            let moved = Vec3::sub(&next, &position).norm() >= 0.01;
            if moved {
                let target = Vec3::new(next.x, position.y, next.z);
                ghost
                    .entity
                    .transform()
                    .borrow_mut()
                    .look_at(&target)
                    .set_position(&next);
                RoleController::get_role_controller(ghost.entity.clone())
                    .unwrap()
                    .inner::<RoleController>()
                    .sync_external_position(next);
            } else {
                ghost.roam_target = Self::random_roam_target(ghost.home, self.data.walk_range);
            }
            ghost.animate_movement(moved);
        }
        let origin = scn.nav_min_coord(0);
        let pending_clamps = round.clamps.len();
        round.clamps.retain(|clamp| {
            let Some(ghost) = round.ghosts.iter_mut().find(|ghost| {
                if !matches!(ghost.recovery, GhostRecovery::None) {
                    return false;
                }
                let position = ghost.entity.transform().borrow().position();
                let (x, z) = Self::nav_cell(position, origin);
                let (cx, cz) = clamp.cell;
                // 0x51886c builds this rectangle; 0x519048 tests the ghost's NAV point.
                (cx - 1..cx + 1).contains(&x) && (cz - 1..cz + 1).contains(&z)
            }) else {
                return true;
            };
            ghost.animate_movement(false);
            ghost.recovery = GhostRecovery::Clamped(5.);
            self.scene
                .inner::<radiance::scene::CoreScene>()
                .remove_entities_by_name(&clamp.entity.name());
            false
        });
        round.clamps.len() != pending_clamps
    }

    /// Returns true only on the frame a setup trap defeats the boss.
    pub(crate) fn update_floor_traps(&mut self, delta: f32, state: &mut PersistentState) -> bool {
        let Some(round) = self.round.as_mut().filter(|round| round.active()) else {
            return false;
        };
        let scn = self.component.inner::<ScnScene>();
        let origin = scn.nav_min_coord(0);
        for trap in &mut self.floor_traps {
            if let Some(elapsed) = &mut trap.elapsed {
                if *elapsed < trap.duration {
                    *elapsed = (*elapsed + delta).min(trap.duration);
                    cvd_entity::set_animation_time(
                        &trap.entity,
                        if *elapsed == trap.duration {
                            0.
                        } else {
                            *elapsed
                        },
                    );
                }
                continue;
            }
            let Some(ghost) = round.ghosts.iter_mut().find(|ghost| {
                let position = ghost.entity.transform().borrow().position();
                matches!(
                    ghost.recovery,
                    GhostRecovery::None | GhostRecovery::Clamped(_)
                ) && Self::nav_cell(position, origin) == trap.cell
                    && (position.y - trap.entity.transform().borrow().position().y).abs()
                        < NAV_CELL_SIZE * 2.
            }) else {
                continue;
            };
            // PAL3A 0x435b51 starts the CVD and applies the hit once at activation.
            trap.elapsed = Some(0.);
            ghost.animate_movement(false);
            if ghost.boss {
                ghost.recovery = GhostRecovery::Boss(5.);
                round.damage_boss(self.data.catalog.traps[FLOOR_TRAP].value);
                if round.result() == Some(GhostHuntResult::Won) {
                    // PAL3A 0x51cb2a credits the party bag when the result panel opens.
                    let reward = (36_000 - self.preparation_cost
                        + 40 * round.seconds_left as i32
                        + 700 * round.combo_links as i32
                        + 5_000 * ROUNDS[self.level].0 as i32)
                        .max(0);
                    state.add_money(reward);
                    round.reward = Some(reward);
                    round.stop();
                    return true;
                }
            } else {
                ghost.recovery = GhostRecovery::FadeOut(1.);
            }
        }
        false
    }

    pub(crate) fn floor_trap(&self) -> Option<&GhostHuntTrap> {
        self.data
            .catalog
            .traps
            .get(FLOOR_TRAP)
            .filter(|trap| trap.kind == 4)
    }

    pub(crate) fn pan_setup(&self, direction: Vec3, delta: f32) {
        if self.round.is_some() {
            return;
        }
        let mut camera = self.scene.camera_mut();
        let position = Vec3::add(
            &camera.transform().position(),
            &Vec3::scalar_mul(325. * delta.min(0.1), &direction),
        );
        camera.transform_mut().set_position(&position);
    }

    pub(crate) fn setup_cell(&self, size: [f32; 2], mouse: [f32; 2]) -> Option<(i32, i32)> {
        let camera = self.scene.camera();
        let ray = PickRay::from_screen(&camera, size, mouse)?;
        let scn = self.component.inner::<ScnScene>();
        let origin = scn.nav_min_coord(0);
        let step = NAV_CELL_SIZE * 0.5;
        for n in 1..=(camera.far_clip() / step).ceil() as u32 {
            let position = ray.point_at(n as f32 * step);
            let cell = Self::nav_cell(position, origin);
            if let Some(point) = scn.nav().get(0, cell.0, cell.1)
                && position.y <= point.height
            {
                return (point.distance_to_border > 0).then_some(cell);
            }
        }
        None
    }

    pub(crate) fn place_floor_trap(
        &mut self,
        assets: &AssetManager,
        state: &mut PersistentState,
        cell: (i32, i32),
    ) -> bool {
        if self.round.is_some()
            || self.floor_traps.len() + self.data.spawn_anchors.len() >= 255
            || self.floor_traps.iter().any(|trap| trap.cell == cell)
        {
            return false;
        }
        let Some(trap) = self.floor_trap().filter(|trap| state.money() >= trap.price) else {
            return false;
        };
        let nav = self.component.inner::<ScnScene>().nav();
        if !nav
            .get(0, cell.0, cell.1)
            .is_some_and(|point| point.distance_to_border > 0)
        {
            return false;
        }
        let Some(mut position) = nav.role_grid_position(0, cell) else {
            return false;
        };
        let index = self.floor_traps.len();
        let Some(entity) =
            assets.load_object_item_cvd(&trap.model.replace('\\', "/"), index as u16, true)
        else {
            return false;
        };
        entity.set_name(&format!("GHOST_HUNT_FLOOR_{index}"));
        position.y += 2.;
        entity.transform().borrow_mut().set_position(&position);
        let duration = cvd_entity::animation_duration(&entity);
        if duration <= 0. {
            return false;
        }
        cvd_entity::set_animation_time(&entity, 0.);
        state.add_money(-trap.price);
        self.preparation_cost += trap.price;
        self.scene.add_entity(entity.clone());
        self.floor_traps.push(FloorTrap {
            entity,
            cell,
            duration,
            elapsed: None,
        });
        true
    }

    pub(crate) fn refund_setup(&mut self, state: &mut PersistentState) {
        if self.round.is_none() {
            state.add_money(std::mem::take(&mut self.preparation_cost));
        }
    }

    /// Applies a ghost contact after movement. Health is local to the arena.
    pub(crate) fn update_contact(&mut self, delta_sec: f32) -> bool {
        let Some(round) = self.round.as_mut().filter(|round| round.active()) else {
            return false;
        };
        round.hit_recovery = (round.hit_recovery - delta_sec).max(0.);
        if round.hit_recovery > 0. || round.contact_radius <= 0. {
            return false;
        }
        let player = &round.tools.role;
        let position = player.transform().borrow().position();
        // PAL3A 0x41598f–0x415a18: strict vertical gate and full 3D radius.
        let Some(ghost) = round.ghosts.iter_mut().find(|ghost| {
            let offset = Vec3::sub(&ghost.entity.transform().borrow().position(), &position);
            matches!(ghost.recovery, GhostRecovery::None)
                && ghost.entity.visible()
                && ghost.attack < 0
                && offset.y.abs() < NAV_CELL_SIZE * 2.
                && offset.norm() <= round.contact_radius
        }) else {
            return false;
        };
        round.health = (round.health + ghost.attack).max(0);
        if round.health == 0 {
            round.stop();
            return true;
        }
        ghost.animate_movement(false);
        ghost.recovery = if ghost.boss {
            GhostRecovery::Boss(5.)
        } else {
            GhostRecovery::FadeOut(1.)
        };
        let controller = RoleController::get_role_controller(player.clone()).unwrap();
        let controller = controller.inner::<RoleController>();
        controller.play_script_action(CONTACT_HIT_CLIP, 1);
        let clip = controller.active_animation();
        round.hit_recovery = 1.5
            * clip
                .inner::<AnimatedMeshComponent>()
                .morph_animation_length()
                .unwrap_or_default()
                .min(10.);
        false
    }

    fn random_roam_target(home: Vec3, range: f32) -> Vec3 {
        let mut rng = rand::thread_rng();
        let (sin, cos) = rng.gen_range(0.0..std::f32::consts::TAU).sin_cos();
        Vec3::add(&home, &Vec3::new(cos * range, 0., sin * range))
    }

    fn nav_step(scn: &ScnScene, mut position: Vec3, direction: Vec3, distance: f32) -> Vec3 {
        let origin = scn.nav_min_coord(0);
        let steps = (distance / (NAV_CELL_SIZE * 0.5)).ceil() as u32;
        let step = Vec3::scalar_mul(distance / steps.max(1) as f32, &direction);
        for _ in 0..steps {
            let mut next = Vec3::add(&position, &step);
            let (x, z) = Self::nav_cell(next, origin);
            let Some(point) = scn.nav().get(0, x, z).filter(|p| p.distance_to_border >= 2) else {
                break;
            };
            next.y = point.height;
            position = next;
        }
        position
    }

    fn nav_cell(position: Vec3, origin: Vec3) -> (i32, i32) {
        (
            ((position.x - origin.x) / NAV_CELL_SIZE).floor() as i32,
            ((position.z - origin.z) / NAV_CELL_SIZE).floor() as i32,
        )
    }

    pub(crate) fn place_clamp(
        &mut self,
        assets: &AssetManager,
        inventory: &mut InventoryState,
    ) -> bool {
        let Some(round) = self.round.as_mut().filter(|round| round.active()) else {
            return false;
        };
        if inventory.quantity(CLAMP_TOOL) <= 0 {
            return false;
        }
        let stats = assets.stats_data();
        let Some(item) = stats.item(CLAMP_TOOL) else {
            return false;
        };
        // 0x5187b4 uses the item's model field under Object/zg.
        let path = format!("zg/{}.pol", item.model);
        let Some(entity) = assets.load_object_item_pol(&path, round.clamps_placed, true) else {
            return false;
        };
        let Some(next_serial) = round.clamps_placed.checked_add(1) else {
            return false;
        };
        entity.set_name(&format!("GHOST_HUNT_CLAMP_{}", round.clamps_placed));
        let position = round.tools.role.transform().borrow().position();
        entity.transform().borrow_mut().set_position(&position);
        let scn = self.component.inner::<ScnScene>();
        let cell = Self::nav_cell(position, scn.nav_min_coord(0));
        round.tools.select_slot(3);
        if round.tools.use_counted_tool(inventory) != Some(CLAMP_TOOL) {
            return false;
        }
        round.clamps_placed = next_serial;
        self.scene.add_entity(entity.clone());
        round.clamps.push(Clamp { entity, cell });
        true
    }

    pub(crate) fn use_shadow_tool(&mut self, inventory: &mut InventoryState) -> bool {
        let Some(round) = self.round.as_mut().filter(|round| round.active()) else {
            return false;
        };
        let tools = &mut round.tools;
        tools.select_slot(4);
        tools.use_counted_tool(inventory) == Some(SHADOW_TOOL)
    }

    pub(crate) fn owns_current_scene(&self, scenes: &ComRc<ISceneManager>) -> bool {
        scenes
            .scene()
            .is_some_and(|scene| std::ptr::eq(&*scene, &*self.scene))
    }

    pub(crate) fn leave(mut self, scenes: &ComRc<ISceneManager>) {
        drop(self.round.take());
        if self.owns_current_scene(scenes) {
            scenes.pop_scene();
        }
        self.adventure.set_active(self.adventure_active);
    }
}

// PAL3A tool table 0x55edf4: slot zero is not a counted item.
const COUNTED_TOOLS: [u32; 4] = [6702, 6703, 6704, 6705];

/// Counted tools and their presentation for one Ghost Hunt run. Slot zero is
/// the separate, uncounted action; its mechanics belong to the arena controller.
pub struct GhostHuntToolSession {
    #[cfg(vulkan)]
    assets: Rc<AssetManager>,
    role: ComRc<IEntity>,
    selected_slot: usize,
    mirror_left: f32,
    #[cfg(vulkan)]
    shadow: Option<super::scene::Pal3aShadowFrames>,
}

impl GhostHuntToolSession {
    pub fn new(assets: Rc<AssetManager>, role: ComRc<IEntity>) -> Option<Self> {
        (assets.game() == crate::GameType::PAL3A).then(|| Self {
            #[cfg(vulkan)]
            assets,
            role,
            selected_slot: 0,
            mirror_left: 0.,
            #[cfg(vulkan)]
            shadow: None,
        })
    }

    pub fn select_slot(&mut self, slot: usize) -> bool {
        if slot > COUNTED_TOOLS.len() {
            return false;
        }
        self.selected_slot = slot;
        true
    }

    /// Spend the selected counted tool and report its ID to the arena action
    /// dispatcher. The shadow is the only action presented by this owner.
    pub fn use_counted_tool(&mut self, inventory: &mut InventoryState) -> Option<u32> {
        let index = self.selected_slot.checked_sub(1)?;
        let item_id = COUNTED_TOOLS[index];
        // PAL3A 0x51ac8c and 0x51d8d3 read and spend from the party bag.
        if inventory.quantity(item_id) <= 0 {
            return None;
        }
        inventory.remove_one(item_id);
        if item_id == SHADOW_TOOL {
            self.mirror_left = MIRROR_SECONDS;
        }
        #[cfg(vulkan)]
        if item_id == SHADOW_TOOL && !self.shadow.as_mut().is_some_and(|frames| frames.refresh()) {
            self.shadow = self.assets.start_ghost_hunt_shadow(&self.role);
        }
        Some(item_id)
    }

    pub fn set_controlled_role(&mut self, role: ComRc<IEntity>) {
        if std::ptr::eq(&*self.role, &*role) {
            return;
        }
        self.clear_shadow();
        self.role = role;
    }

    fn clear_shadow(&mut self) {
        self.mirror_left = 0.;
        #[cfg(vulkan)]
        {
            self.shadow = None;
        }
    }

    /// Advance only while the Ghost Hunt simulation is running.
    pub fn update(&mut self, _delta: f32) {
        self.mirror_left = (self.mirror_left - _delta).max(0.);
        #[cfg(vulkan)]
        if self
            .shadow
            .as_mut()
            .is_some_and(|frames| !frames.update(_delta))
        {
            self.shadow = None;
        }
    }
}

pub struct GhostHuntData {
    pub catalog: GhostHuntCatalog,
    pub regions: Vec<GhostHuntRegion>,
    spawn_anchors: Vec<Vec3>,
    spawn_exclusion_radius: f32,
    free_speed: f32,
    attack_speed: f32,
    walk_range: f32,
}

#[derive(Debug, PartialEq, Eq)]
pub struct GhostHuntRegion {
    pub min: (i32, i32),
    pub max: (i32, i32),
}

impl GhostHuntData {
    pub(super) fn from_scene(
        catalog: GhostHuntCatalog,
        arena: &ScnFile,
        scene_config: &str,
    ) -> Self {
        // Native 0x519680 filters by kind byte and reads SCN +0x4c as a float
        // here, although ladder nodes use the same word as an integer.
        let regions = arena
            .nodes
            .iter()
            .filter(|node| {
                node.node_type as u8 == 0 && f32::from_bits(node.ladder_nav_coord1.0 as u32) == 10.
            })
            .map(|node| GhostHuntRegion {
                min: node.nav_trigger_coord_min,
                max: node.nav_trigger_coord_max,
            })
            .collect();
        // Round reset at 0x41f6c9 preserves these nodes; 0x51670c snapshots
        // their world anchors before any trap or ghost placement.
        let spawn_anchors = arena
            .nodes
            .iter()
            .filter(|node| matches!(node.node_type as u8, 57 | 58))
            .map(|node| node.position)
            .collect();
        let monster_config = scene_config
            .lines()
            .map(|line| line.split(';').next().unwrap_or_default().trim())
            .skip_while(|line| !line.eq_ignore_ascii_case("Begin,monster"))
            .skip(1)
            .take_while(|line| !line.eq_ignore_ascii_case("End"))
            .filter_map(|line| {
                let (key, value) = line.split_once('$')?;
                let value: f32 = value.split_once('&')?.0.trim().parse().ok()?;
                (value.is_finite() && value > 0.).then_some((key.trim(), value))
            });
        let number = |name| {
            monster_config
                .clone()
                .find_map(|(key, value)| key.eq_ignore_ascii_case(name).then_some(value))
        };
        Self {
            catalog,
            regions,
            spawn_anchors,
            spawn_exclusion_radius: number("FreeRangeL").unwrap_or_default(),
            free_speed: number("FreeSpeedM").unwrap_or(100.),
            attack_speed: number("AttackSpeedM").unwrap_or(150.),
            walk_range: number("WalkRangeL").unwrap_or(200.),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GameType, openpal3::asset_manager::AssetManager};

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_ghost_hunt_arena_round_trip_preserves_the_field() {
        use radiance::{
            comdef::IEntityExt,
            scene::{CoreEntity, CoreScene, DefaultSceneManager},
        };

        let assets = Rc::new(AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3A_ASSET_PATH").unwrap(),
                None,
            )),
            GameType::PAL3A,
        ));
        let scenes = ComRc::<ISceneManager>::from_object(DefaultSceneManager::new());
        let field = CoreScene::create();
        let role = CoreEntity::create("adventure role".into(), true);
        let saved_position = Vec3::new(12., 3., -15.);
        role.transform().borrow_mut().set_position(&saved_position);
        field.add_entity(role.clone());
        scenes.push_scene(field.clone());

        let missing_assets = Rc::new(AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            Rc::new(mini_fs::MiniFs::new(true)),
            GameType::PAL3A,
        ));
        assert!(GhostHuntArena::enter(&missing_assets, &scenes).is_err());
        assert!(field.is_active());
        assert!(std::ptr::eq(&*scenes.scene().unwrap(), &*field));

        let mut arena = GhostHuntArena::enter(&assets, &scenes).unwrap();
        assert!(arena.owns_current_scene(&scenes));
        assert!(!field.is_active());
        assert!(!scenes.scene().unwrap().entities().is_empty());
        assert!(
            !arena
                .scene
                .entities()
                .iter()
                .any(|e| e.name().starts_with("GHOST_HUNT_"))
        );
        assert!(assets.stats_data().item(SHADOW_TOOL).is_some());
        let mut bag = InventoryState::default();
        bag.add_stack(SHADOW_TOOL, 1);
        assert!(!arena.tick_countdown(1.));
        assert_eq!(arena.round_counters(), None);
        assert!(!arena.use_shadow_tool(&mut bag));
        assert_eq!(bag.quantity(SHADOW_TOOL), 1);
        arena.start(assets.clone()).unwrap();
        let player = arena.round.as_ref().unwrap().tools.role.clone();
        assert_eq!(arena.round_counters(), Some((300, 100)));
        assert!(!arena.tick_countdown(0.75));
        assert_eq!(arena.round_counters(), Some((300, 100)));
        assert!(!arena.tick_countdown(0.25));
        assert_eq!(arena.round_counters(), Some((299, 100)));
        assert!(!arena.tick_countdown(2.25));
        assert_eq!(arena.round_counters(), Some((298, 100)));
        assert!(!arena.tick_countdown(0.));
        assert_eq!(arena.round_counters(), Some((297, 100)));
        let scn = arena.component.inner::<ScnScene>();
        let spawn = player.transform().borrow().position();
        assert!(player.visible());
        for cell in ROUND_SPAWNS {
            assert!(scn.nav().get(0, cell.0, cell.1).unwrap().distance_to_border >= 2);
        }
        assert!(ROUND_SPAWNS.into_iter().any(|cell| {
            let expected = scn.nav().role_grid_position(0, cell).unwrap();
            Vec3::sub(&spawn, &expected).norm() < 0.001
        }));
        let boss = arena
            .scene
            .entities()
            .into_iter()
            .find(|e| e.name() == "GHOST_HUNT_BOSS")
            .unwrap();
        let boss_spawn = boss.transform().borrow().position();
        assert!(boss.visible());
        assert!(boss.get_rendering_component().is_some());
        assert_eq!(
            RoleController::get_role_controller(boss)
                .unwrap()
                .inner::<RoleController>()
                .model_name(),
            arena.data.catalog.ghosts[0].name
        );
        assert!(Vec3::sub(&boss_spawn, &spawn).norm() > 0.001);
        assert!(ROUND_SPAWNS.into_iter().any(|cell| {
            let expected = scn.nav().role_grid_position(0, cell).unwrap();
            Vec3::sub(&boss_spawn, &expected).norm() < 0.001
        }));
        arena.start(assets.clone()).unwrap();
        assert_eq!(
            arena
                .scene
                .entities()
                .iter()
                .filter(|e| e.name() == "GHOST_HUNT_BOSS")
                .count(),
            1
        );
        let scn = arena.component.inner::<ScnScene>();
        let ghosts: Vec<_> = arena
            .scene
            .entities()
            .into_iter()
            .filter(|e| e.name().starts_with("GHOST_HUNT_") && e.name() != "GHOST_HUNT_BOSS")
            .collect();
        assert_eq!(ghosts.len(), 6);
        let origin = scn.nav_min_coord(0);
        for ghost in ghosts {
            assert!(ghost.visible());
            assert!(ghost.get_rendering_component().is_some());
            let position = ghost.transform().borrow().position();
            let model = RoleController::get_role_controller(ghost)
                .unwrap()
                .inner::<RoleController>()
                .model_name();
            assert!(
                arena.data.catalog.ghosts[1..]
                    .iter()
                    .any(|entry| entry.name == model)
            );
            let x = ((position.x - origin.x) / NAV_CELL_SIZE).floor() as i32;
            let z = ((position.z - origin.z) / NAV_CELL_SIZE).floor() as i32;
            assert!(scn.nav().get(0, x, z).unwrap().distance_to_border >= 3);
            assert!(arena.data.spawn_anchors.iter().all(|anchor| {
                Vec3::sub(&position, anchor).norm() >= arena.data.spawn_exclusion_radius
            }));
        }
        arena.update_player(Vec3::new(1., 0., 0.), 0.01);
        assert!(player.transform().borrow().position().x > spawn.x);
        #[cfg(vulkan)]
        {
            let shadow = player
                .children()
                .into_iter()
                .find(|e| e.name() == "ROLE_SHADOW")
                .unwrap();
            let blob = shadow.get_rendering_component().unwrap();
            assert!(arena.use_shadow_tool(&mut bag));
            assert_eq!(bag.quantity(SHADOW_TOOL), 0);
            assert!(!arena.use_shadow_tool(&mut bag));
            assert!(!Rc::ptr_eq(
                &blob,
                &shadow.get_rendering_component().unwrap()
            ));
            arena.update_player(Vec3::new(0., 0., 0.), 2.5);
            assert!(Rc::ptr_eq(
                &blob,
                &shadow.get_rendering_component().unwrap()
            ));
        }
        for _ in 1..297 {
            assert!(!arena.tick_countdown(1.));
        }
        assert!(arena.tick_countdown(1.));
        assert_eq!(arena.round_counters(), Some((0, 100)));
        assert!(!arena.tick_countdown(1.));
        bag.add_stack(SHADOW_TOOL, 1);
        let held = bag.quantity(SHADOW_TOOL);
        assert!(!arena.use_shadow_tool(&mut bag));
        assert_eq!(bag.quantity(SHADOW_TOOL), held);
        let result_position = player.transform().borrow().position();
        arena.update_player(Vec3::new(1., 0., 0.), 0.1);
        assert_eq!(
            Vec3::sub(&player.transform().borrow().position(), &result_position).norm(),
            0.
        );
        arena.retry();
        assert_eq!(arena.round_counters(), None);
        assert!(!player.visible());
        assert!(arena.owns_current_scene(&scenes));
        assert!(!field.is_active());
        assert!(
            !arena
                .scene
                .entities()
                .iter()
                .any(|e| e.name().starts_with("GHOST_HUNT_"))
        );
        arena.start(assets.clone()).unwrap();
        assert_eq!(arena.round_counters(), Some((300, 100)));
        assert!(!arena.tick_countdown(0.75));
        assert_eq!(arena.round_counters(), Some((299, 100)));
        let scn = arena.component.inner::<ScnScene>();
        let corridor = arena
            .round
            .as_ref()
            .unwrap()
            .eligible_spawns
            .iter()
            .find_map(|&p| {
                let east = Vec3::new(1., 0., 0.);
                let next = GhostHuntArena::nav_step(scn, p, east, 80.);
                (next.x - p.x > 79. && (next.y - p.y).abs() < 12.).then_some(p)
            })
            .unwrap();
        let midway = GhostHuntArena::nav_step(scn, corridor, Vec3::new(1., 0., 0.), 40.);
        let round = arena.round.as_mut().unwrap();
        round
            .tools
            .role
            .transform()
            .borrow_mut()
            .set_position(&corridor);
        round.tools.mirror_left = MIRROR_SECONDS;
        let boss = round.ghosts[0].entity.clone();
        let ordinary = round.ghosts[1].entity.clone();
        for entity in [&boss, &ordinary] {
            entity.transform().borrow_mut().set_position(&midway);
        }
        assert!(!arena.update_ghosts(0.05));
        assert!(ordinary.transform().borrow().position().x > midway.x);
        assert!(boss.transform().borrow().position().x < midway.x);
        assert!(arena.round.as_ref().unwrap().ghosts[1].retreating);
        assert!(!arena.place_clamp(&assets, &mut bag));
        bag.add_stack(CLAMP_TOOL, 1);
        assert!(
            arena.place_clamp(&assets, &mut bag),
            "cannot place shipped clamp model {:?}",
            assets.stats_data().item(CLAMP_TOOL).map(|item| &item.model)
        );
        assert_eq!(bag.quantity(CLAMP_TOOL), 0);
        boss.transform().borrow_mut().set_position(&corridor);
        assert!(arena.update_ghosts(0.01));
        {
            let round = arena.round.as_mut().unwrap();
            assert!(round.clamps.is_empty());
            assert!(matches!(
                round.ghosts[0].recovery,
                GhostRecovery::Clamped(5.)
            ));
            assert!(round.ghosts[0].recover(4.9, &round.eligible_spawns));
            assert!(matches!(
                round.ghosts[0].recovery,
                GhostRecovery::Clamped(_)
            ));
            assert!(round.ghosts[0].recover(0.2, &round.eligible_spawns));
            assert!(matches!(round.ghosts[0].recovery, GhostRecovery::None));
        }
        let round = arena.round.as_ref().unwrap();
        let position = round.tools.role.transform().borrow().position();
        let boss = round.ghosts[0].entity.clone();
        let ordinary = round.ghosts[1].entity.clone();
        let ordinary_attack = round.ghosts[1].attack;
        for ghost in &round.ghosts {
            ghost
                .entity
                .transform()
                .borrow_mut()
                .set_position(&Vec3::new(position.x, position.y + 100., position.z));
        }
        assert!(!arena.update_contact(0.));
        assert_eq!(arena.round_counters(), Some((299, 100)));
        ordinary.transform().borrow_mut().set_position(&position);
        assert!(!arena.update_contact(0.));
        assert_eq!(arena.round_counters(), Some((299, 100 + ordinary_attack)));
        {
            let round = arena.round.as_mut().unwrap();
            let ghost = &mut round.ghosts[1];
            assert!(matches!(ghost.recovery, GhostRecovery::FadeOut(_)));
            assert!(ghost.recover(0.4, &round.eligible_spawns));
            assert!(!ordinary.visible());
            assert!(ghost.recover(2.9, &round.eligible_spawns));
            assert!(!ordinary.visible());
            assert!(ghost.recover(0.2, &round.eligible_spawns));
            assert!(ordinary.visible());
            let position = ordinary.transform().borrow().position();
            assert!(
                round
                    .eligible_spawns
                    .iter()
                    .any(|spawn| Vec3::sub(spawn, &position).norm() == 0.)
            );
            assert!(ghost.recover(0.4, &round.eligible_spawns));
            assert!(matches!(ghost.recovery, GhostRecovery::None));
        }
        ordinary.transform().borrow_mut().set_position(&Vec3::new(
            position.x,
            position.y + 100.,
            position.z,
        ));
        boss.transform().borrow_mut().set_position(&position);
        assert!(!arena.update_contact(0.));
        assert_eq!(arena.round_counters(), Some((299, 100 + ordinary_attack)));
        let mut health = 100 + ordinary_attack;
        while health > 0 {
            {
                let round = arena.round.as_mut().unwrap();
                round.ghosts[0].recover(5., &round.eligible_spawns);
            }
            health = (health - 12).max(0);
            assert_eq!(arena.update_contact(15.), health == 0);
            assert_eq!(arena.round_counters(), Some((299, health)));
            if health > 0 {
                assert!(matches!(
                    arena.round.as_ref().unwrap().ghosts[0].recovery,
                    GhostRecovery::Boss(_)
                ));
            }
        }
        assert!(!arena.tick_countdown(1.));
        let floor_cells: Vec<_> = arena
            .round
            .as_ref()
            .unwrap()
            .eligible_spawns
            .iter()
            .take(24)
            .map(|&position| {
                GhostHuntArena::nav_cell(
                    position,
                    arena.component.inner::<ScnScene>().nav_min_coord(0),
                )
            })
            .collect();
        arena.retry();
        {
            let target = arena
                .component
                .inner::<ScnScene>()
                .nav()
                .role_grid_position(0, floor_cells[0])
                .unwrap();
            let mut camera = arena.scene.camera_mut();
            camera
                .transform_mut()
                .set_position(&Vec3::add(&target, &Vec3::new(0., 120., 60.)))
                .look_at(&target);
        }
        assert_eq!(
            arena.setup_cell([800., 600.], [400., 300.]),
            Some(floor_cells[0])
        );
        let mut persistent = PersistentState::new("ghost-hunt-test".into());
        assert!(!arena.place_floor_trap(&assets, &mut persistent, floor_cells[0]));
        persistent.add_money(19_200);
        assert!(!arena.place_floor_trap(&assets, &mut persistent, (-1, -1)));
        for &cell in &floor_cells {
            assert!(arena.place_floor_trap(&assets, &mut persistent, cell));
            assert!(!arena.place_floor_trap(&assets, &mut persistent, cell));
        }
        assert_eq!(persistent.money(), 0);
        arena.start(assets.clone()).unwrap();
        assert_eq!(arena.boss_health(), Some(360));
        for (index, cell) in floor_cells.into_iter().enumerate() {
            let position = arena
                .component
                .inner::<ScnScene>()
                .nav()
                .role_grid_position(0, cell)
                .unwrap();
            let round = arena.round.as_mut().unwrap();
            for ghost in &mut round.ghosts[1..] {
                ghost
                    .entity
                    .transform()
                    .borrow_mut()
                    .set_position(&Vec3::new(0., 100_000., 0.));
            }
            round.ghosts[0]
                .entity
                .transform()
                .borrow_mut()
                .set_position(&position);
            round.ghosts[0].recover(5., &round.eligible_spawns);
            round.elapsed += 5.;
            assert_eq!(arena.update_floor_traps(0.01, &mut persistent), index == 23);
            assert_eq!(arena.boss_health(), Some(360 - 15 * (index as i32 + 1)));
            assert!(!arena.update_floor_traps(0.01, &mut persistent));
        }
        assert!(arena.result() == Some(GhostHuntResult::Won));
        assert_eq!(arena.reward(), Some(58_800));
        assert_eq!(persistent.money(), 58_800);
        arena.next_round();
        assert_eq!(arena.level(), 2);
        assert!(arena.floor_traps.is_empty());
        arena.start(assets.clone()).unwrap();
        assert_eq!(arena.round_counters(), Some((240, 100)));
        assert_eq!(arena.round.as_ref().unwrap().ghosts.len(), 9);
        for _ in 0..240 {
            arena.tick_countdown(1.);
        }
        arena.retry();
        assert!(arena.place_floor_trap(&assets, &mut persistent, (72, 7)));
        assert_eq!(persistent.money(), 58_000);
        arena.refund_setup(&mut persistent);
        arena.refund_setup(&mut persistent);
        assert_eq!(persistent.money(), 58_800);
        arena.leave(&scenes);
        assert!(std::ptr::eq(&*scenes.scene().unwrap(), &*field));
        assert!(field.is_active());
        assert_eq!(
            Vec3::sub(&role.transform().borrow().position(), &saved_position).norm(),
            0.
        );
        scenes.unload_all_scenes();
    }

    #[test]
    fn counted_tools_require_selection_and_spend_only_the_held_item() {
        let assets = Rc::new(AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            Rc::new(mini_fs::MiniFs::new(true)),
            GameType::PAL3A,
        ));
        let role = radiance::scene::CoreEntity::create("role".into(), true);
        let mut tools = GhostHuntToolSession::new(assets, role).unwrap();
        let mut bag = InventoryState::default();
        bag.add_stack(6701, 1);
        bag.add_stack(6702, 2);
        bag.add_stack(6705, 1);
        assert_eq!(tools.use_counted_tool(&mut bag), None);
        assert!(tools.select_slot(4));
        assert!(!tools.select_slot(5));
        assert_eq!(tools.use_counted_tool(&mut bag), Some(6705));
        assert_eq!(tools.use_counted_tool(&mut bag), None);
        assert_eq!(bag.quantity(6701), 1);
        assert_eq!(bag.quantity(6702), 2);
        assert!(tools.select_slot(1));
        assert_eq!(tools.use_counted_tool(&mut bag), Some(6702));
        assert_eq!(bag.quantity(6702), 1);
    }

    #[cfg(vulkan)]
    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_ghost_hunt_tool_use_owns_refreshes_and_releases_the_shadow() {
        use radiance::{comdef::IEntityExt, scene::CoreEntity};

        let assets = Rc::new(AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3A_ASSET_PATH").unwrap(),
                None,
            )),
            GameType::PAL3A,
        ));
        let build_role = |name: &str| {
            let role = CoreEntity::create(name.into(), true);
            let shadow = assets.build_role_shadow().unwrap();
            role.attach(shadow.clone());
            role.load();
            let blob = shadow.get_rendering_component().unwrap();
            (role, shadow, blob)
        };
        let (role, shadow, blob) = build_role("player");
        let (replacement, replacement_shadow, replacement_blob) = build_role("replacement");
        let mut tools = GhostHuntToolSession::new(assets, role.clone()).unwrap();
        let mut bag = InventoryState::default();

        assert!(tools.select_slot(4));
        assert_eq!(tools.use_counted_tool(&mut bag), None);
        bag.add_stack(6705, 4);
        tools.update(0.1);
        assert!(Rc::ptr_eq(
            &blob,
            &shadow.get_rendering_component().unwrap()
        ));
        assert_eq!(tools.use_counted_tool(&mut bag), Some(6705));
        let first = shadow.get_rendering_component().unwrap();
        assert!(!Rc::ptr_eq(&blob, &first));

        tools.update(0.11);
        let second = shadow.get_rendering_component().unwrap();
        assert!(!Rc::ptr_eq(&first, &second));
        tools.update(0.09);
        assert_eq!(tools.use_counted_tool(&mut bag), Some(6705));
        assert!(Rc::ptr_eq(
            &second,
            &shadow.get_rendering_component().unwrap()
        ));
        tools.update(0.02);
        assert!(!Rc::ptr_eq(
            &second,
            &shadow.get_rendering_component().unwrap()
        ));
        tools.update(2.30);
        assert!(!Rc::ptr_eq(
            &blob,
            &shadow.get_rendering_component().unwrap()
        ));
        tools.update(0.19);
        assert!(Rc::ptr_eq(
            &blob,
            &shadow.get_rendering_component().unwrap()
        ));

        assert_eq!(tools.use_counted_tool(&mut bag), Some(6705));
        tools.set_controlled_role(replacement.clone());
        assert!(Rc::ptr_eq(
            &blob,
            &shadow.get_rendering_component().unwrap()
        ));
        assert_eq!(tools.use_counted_tool(&mut bag), Some(6705));
        assert_eq!(bag.quantity(6705), 0);
        assert!(!Rc::ptr_eq(
            &replacement_blob,
            &replacement_shadow.get_rendering_component().unwrap()
        ));
        drop(tools);
        assert!(Rc::ptr_eq(
            &replacement_blob,
            &replacement_shadow.get_rendering_component().unwrap()
        ));
        role.unload();
        replacement.unload();
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_ghost_hunt_catalog_and_arena_regions_load() {
        let vfs = Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3A_ASSET_PATH").unwrap(),
            None,
        ));
        let assets = AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            vfs,
            GameType::PAL3A,
        );
        let data = assets.load_ghost_hunt_data().unwrap();
        assert_eq!(
            data.catalog
                .traps
                .iter()
                .map(|trap| trap.id)
                .collect::<Vec<_>>(),
            (0..9).collect::<Vec<_>>()
        );
        assert_eq!(
            (data.catalog.traps[2].value, data.catalog.traps[2].effect),
            (-15, 0)
        );
        assert_eq!(
            data.catalog
                .ghosts
                .iter()
                .map(|ghost| (ghost.kind, ghost.id))
                .collect::<Vec<_>>(),
            [(0, 7817), (1, 7814), (2, 7815), (3, 7816)]
        );
        assert_eq!(data.regions.len(), 139);
        assert!(!data.spawn_anchors.is_empty());
        assert!(data.spawn_exclusion_radius > 0.);
        assert_eq!(
            data.regions[0],
            GhostHuntRegion {
                min: (78, 88),
                max: (80, 103),
            }
        );
        assert!(data.regions.iter().any(|region| region.min.0 < 0));
    }
}
