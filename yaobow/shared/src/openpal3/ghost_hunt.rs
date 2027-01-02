use std::{
    collections::VecDeque,
    io,
    path::{Path, PathBuf},
    rc::Rc,
};

use anyhow::Context;
use crosscom::ComRc;
use fileformats::pal3::ghost_hunt::{GhostHuntCatalog, GhostHuntGhost, GhostHuntTrap};
use radiance::{
    comdef::{
        IAnimatedMeshComponent, IAnimatedMeshComponentExt, IEntity, IEntityExt, IScene, ISceneExt,
        ISceneManager,
    },
    components::mesh::{AnimatedMeshComponent, MorphAnimationState},
    math::Vec3,
};
use rand::{Rng, seq::SliceRandom};

use super::{
    asset_manager::AssetManager,
    combat::{
        FieldWeaponContext, action_clips::CombatActionClips, show_field_weapon,
        target_picking::PickRay,
    },
    comdef::IScnSceneComponent,
    directors::SceneManagerExtensions,
    loaders::scn_loader::ScnFile,
    loaders::stats::StatsData,
    scene::{RoleAnimationRepeatMode, RoleController, ScnScene, cvd_entity},
    states::{inventory::InventoryState, persistent_state::PersistentState},
    ui::{
        ghost_hunt_result::{ResultPanelState, ResultText},
        minimap::MapView,
    },
};

pub const ARENA: (&str, &str) = ("y01", "1");
const PREVIEW_CAMERA_OFFSET: Vec3 = Vec3 {
    x: 400.,
    y: 400.,
    z: 400.,
};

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
pub(crate) const CURSE_TOOL: u32 = 6701;
pub(crate) const PAPER_TOOL: u32 = 6702;
pub(crate) const FIRE_TOOL: u32 = 6703;
// PAL3A 0x51d7d5 loads all five item IDs from 0x55edf4 with a 1.0 price multiplier.
pub(crate) const SHOP_TOOLS: [u32; 5] =
    [CURSE_TOOL, PAPER_TOOL, FIRE_TOOL, CLAMP_TOOL, SHADOW_TOOL];
const THROW_CLIP: &str = "z10";
const THROW_GRAVITY: f32 = 784.;
const FLOOR_TRAP: usize = 4;

fn progress_path() -> PathBuf {
    crate::ydirs::save_dir()
        .join(crate::GameType::PAL3A.app_name())
        .join("ghost-hunt.json")
}

fn resume_round(path: &Path) -> anyhow::Result<usize> {
    // Retail PAL3A_SUBGAME\LEVEL stores the zero-based last completed level.
    // Winning level five wraps the next entry to level two (0x515f12).
    match crate::storage::read(path) {
        Ok(bytes) => {
            let level: usize = serde_json::from_slice(&bytes)?;
            anyhow::ensure!(
                level < ROUNDS.len(),
                "Invalid Ghost Hunt progress level {level}"
            );
            Ok(if level == ROUNDS.len() - 1 {
                1
            } else {
                level + 1
            })
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(0),
        Err(error) => Err(error.into()),
    }
}

fn save_progress(path: &Path, level: usize) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        crate::storage::create_dir_all(parent)?;
    }
    let temp = path.with_extension(format!("json.{}.tmp", crate::storage::process_id()));
    crate::storage::write(&temp, serde_json::to_vec(&level)?)?;
    if let Err(error) = crate::storage::rename(&temp, path) {
        let _ = crate::storage::remove_file(temp);
        return Err(error.into());
    }
    Ok(())
}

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
    engaging_bait: bool,
    bind_radius: f32,
    recovery: GhostRecovery,
    chase_path: VecDeque<(i32, i32)>,
    replan_in: f32,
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

    fn chase_waypoint(&mut self, scn: &ScnScene, position: Vec3, target: Vec3, delta: f32) -> Vec3 {
        let origin = scn.nav_min_coord(0);
        let from = GhostHuntArena::nav_cell(position, origin);
        let to = GhostHuntArena::nav_cell(target, origin);
        if from == to || scn.script_live_line_visible(0, from, to).unwrap_or(true) {
            self.chase_path.clear();
            self.replan_in = 0.;
            return target;
        }
        self.replan_in -= delta;
        if self.replan_in <= 0. {
            // PAL3A's pursuit command (0x4112b7) calls the scene pathfinder.
            self.replan_in = 0.3;
            self.chase_path = scn
                .script_live_find_path(0, from, to)
                .ok()
                .flatten()
                .into_iter()
                .flatten()
                .skip(1)
                .collect();
        }
        while let Some(waypoint) = self.chase_path.front().copied() {
            let Some(point) = scn.nav().role_grid_position(0, waypoint) else {
                break;
            };
            if (point.x - position.x).hypot(point.z - position.z) > 0.5 {
                return point;
            }
            self.chase_path.pop_front();
        }
        target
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
                role.place_overlap_position(position);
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

struct Bait {
    entity: ComRc<IEntity>,
    item: u32,
    seconds_left: Option<f32>,
    flight: Option<ToolFlight>,
}

struct ToolFlight {
    from: Vec3,
    to: Vec3,
    launch_speed: f32,
    duration: f32,
    elapsed: f32,
}

impl ToolFlight {
    fn new(from: Vec3, to: Vec3) -> Self {
        // 0x5149c0 sets the apex five units above the higher of the endpoints.
        let apex = from.y.max(to.y) + 5.;
        let rise = (2. * (apex - from.y) / THROW_GRAVITY).sqrt();
        let fall = (2. * (apex - to.y) / THROW_GRAVITY).sqrt();
        Self {
            from,
            to,
            launch_speed: rise * THROW_GRAVITY,
            duration: rise + fall,
            elapsed: 0.,
        }
    }

    fn tick(&mut self, delta: f32) -> Vec3 {
        self.elapsed = (self.elapsed + delta).min(self.duration);
        if self.elapsed == self.duration {
            return self.to;
        }
        let mut position = Vec3::add(
            &self.from,
            &Vec3::scalar_mul(
                self.elapsed / self.duration,
                &Vec3::sub(&self.to, &self.from),
            ),
        );
        position.y =
            self.from.y + self.elapsed * (self.launch_speed - 0.5 * THROW_GRAVITY * self.elapsed);
        position
    }

    fn aimed(scn: &ScnScene, position: Vec3, cell: (i32, i32)) -> Option<Self> {
        let nav = scn.nav();
        let valid_cell = |(x, z)| {
            nav.get(0, x, z)
                .is_some_and(|point| point.distance_to_border > 0)
        };
        let target = nav
            .role_grid_position(0, cell)
            .filter(|_| valid_cell(cell))?;
        let horizontal = Vec3::new(target.x - position.x, 0., target.z - position.z);
        let distance = horizontal.norm();
        if distance <= 0.01 {
            return None;
        }
        let direction = Vec3::scalar_mul(distance.recip(), &horizontal);
        let start = Vec3::add(
            &Vec3::add(&position, &Vec3::scalar_mul(20., &direction)),
            &Vec3::new(0., 20., 0.),
        );
        // PAL3A extends the picked direction another 280 units.
        let aim = Vec3::add(&target, &Vec3::scalar_mul(280., &direction));
        let aim_cell = GhostHuntArena::nav_cell(aim, scn.nav_min_coord(0));
        let mut landing = nav
            .role_grid_position(0, aim_cell)
            .filter(|_| valid_cell(aim_cell))
            .unwrap_or(target);
        landing.y += 6.;
        Some(Self::new(start, landing))
    }
}

struct PendingThrow {
    item: u32,
    entity: ComRc<IEntity>,
    mesh: ComRc<IAnimatedMeshComponent>,
    playback: u64,
    flight: ToolFlight,
}

struct SetupTrap {
    entity: ComRc<IEntity>,
    cell: (i32, i32),
    kind: usize,
    base: Vec3,
    direction: Vec3,
    phase: TrapPhase,
}

struct ArenaSwitch {
    position: Vec3,
    target: (i32, i32),
    charge_effect: i32,
    strike_effect: i32,
    spread: f32,
    radius: f32,
    charge_cue: &'static str,
    strike_cue: &'static str,
}

struct SwitchStrike {
    points: Vec<Vec3>,
    elapsed: f32,
    struck: bool,
    index: usize,
}

enum TrapPhase {
    Ready,
    FloorAnimation { elapsed: f32, duration: f32 },
    Moving { speed: f32, remaining: f32 },
    Falling { height: f32, speed: f32 },
    Ignited(f32),
    Spent,
}

impl SetupTrap {
    fn ignite(&mut self, position: Vec3, radius: f32) -> bool {
        if matches!(self.phase, TrapPhase::Ready)
            && matches!(self.kind, 5 | 6)
            && Vec3::sub(&self.base, &position).norm() <= radius
        {
            self.phase = TrapPhase::Ignited(0.);
            return true;
        }
        false
    }
}

#[derive(PartialEq, Eq)]
pub(crate) enum GhostHuntResult {
    Won,
    Timeout,
    Defeated,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum GhostHuntWinPage {
    #[default]
    Victory,
    Earnings,
    NextRound,
    Complete,
    Dismissed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GhostHuntEarnings {
    pub seconds_left: u32,
    pub combo_links: u32,
    pub costs: i32,
    pub subtotal: i32,
    pub payout: i32,
}

impl GhostHuntEarnings {
    pub(crate) const BASE: i32 = 36_000;
    pub(crate) const TIME_RATE: i32 = 40;
    pub(crate) const COMBO_RATE: i32 = 700;

    fn new(seconds_left: u32, combo_links: u32, costs: i32, ghost_count: usize) -> Self {
        let subtotal = Self::BASE - costs
            + Self::TIME_RATE * seconds_left as i32
            + Self::COMBO_RATE * combo_links as i32;
        let payout = (subtotal + 5_000 * ghost_count as i32).max(0);
        Self {
            seconds_left,
            combo_links,
            costs,
            subtotal,
            payout,
        }
    }
}

struct GhostHuntRound {
    tools: GhostHuntToolSession,
    ghosts: Vec<Ghost>,
    eligible_spawns: Vec<Vec3>,
    clamps: Vec<Clamp>,
    bait: Vec<Bait>,
    pending_throw: Option<PendingThrow>,
    aiming_tool: Option<u32>,
    switch_cooldowns: Vec<f32>,
    switch_contact: Option<usize>,
    switch_strike: Option<SwitchStrike>,
    deployed_serial: u16,
    seconds_left: u32,
    health: i32,
    boss_health: i32,
    elapsed: f32,
    last_boss_hit: Option<f32>,
    combo: u32,
    combo_links: u32,
    earnings: Option<GhostHuntEarnings>,
    win_page: GhostHuntWinPage,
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

    fn hurt_player(&mut self, damage: i32) {
        self.health = (self.health + damage).max(0);
        if self.health == 0 {
            return;
        }
        let controller = RoleController::get_role_controller(self.tools.role.clone()).unwrap();
        let controller = controller.inner::<RoleController>();
        controller.play_script_action(CONTACT_HIT_CLIP, 1);
        self.hit_recovery = 1.5
            * controller
                .active_animation()
                .inner::<AnimatedMeshComponent>()
                .morph_animation_length()
                .unwrap_or_default()
                .min(10.);
    }

    fn stop(&mut self) {
        if let Some(paper) = self.pending_throw.take() {
            paper
                .mesh
                .inner::<AnimatedMeshComponent>()
                .set_capture_animation_events(false);
        }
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
    pub(crate) result_text: ResultText,
    pub(crate) result_panel: ResultPanelState,
    scene: ComRc<IScene>,
    component: ComRc<IScnSceneComponent>,
    adventure: ComRc<IScene>,
    adventure_active: bool,
    data: GhostHuntData,
    round: Option<GhostHuntRound>,
    level: usize,
    pub(crate) selected_trap: usize,
    pub(crate) trap_facing: usize,
    traps: Vec<SetupTrap>,
    trap_cues: Vec<&'static str>,
    preparation_cost: i32,
    shop_cost: i32,
    pub(crate) shop_open: bool,
    pub(crate) shop_quantity: i32,
    pub(crate) owns_bgm: bool,
    countdown_elapsed: f32,
    minimap_camera: Option<Vec3>,
    minimap_heading: [f32; 2],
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
            result_text: ResultText::load(assets),
            result_panel: ResultPanelState::default(),
            scene,
            component,
            adventure,
            adventure_active,
            data,
            round: None,
            level: 0,
            selected_trap: FLOOR_TRAP,
            trap_facing: 0,
            traps: Vec::new(),
            trap_cues: Vec::new(),
            preparation_cost: 0,
            shop_cost: 0,
            shop_open: false,
            shop_quantity: 1,
            owns_bgm: false,
            countdown_elapsed: 0.,
            minimap_camera: None,
            minimap_heading: [0., 1.],
        };
        arena.preview_camera();
        Ok(arena)
    }

    pub(crate) fn load_campaign_progress(&mut self) {
        match resume_round(&progress_path()) {
            Ok(level) => self.level = level,
            Err(error) => log::warn!("Cannot read PAL3A Ghost Hunt progress: {error:#}"),
        }
    }

    pub(crate) fn save_campaign_progress(&self) {
        if self.result() == Some(GhostHuntResult::Won)
            && let Err(error) = save_progress(&progress_path(), self.level)
        {
            log::warn!("Cannot save PAL3A Ghost Hunt progress: {error:#}");
        }
    }

    pub(crate) fn play_victory(
        &self,
        assets: &AssetManager,
        state: &PersistentState,
    ) -> anyhow::Result<()> {
        let player = self
            .round
            .as_ref()
            .context("Missing Ghost Hunt round")?
            .tools
            .role
            .clone();
        let owner = RoleController::get_role_controller(player.clone())
            .context("Missing Ghost Hunt player controller")?;
        let role = owner.inner::<RoleController>();
        // 0x517b55..0x517b6a selects ACT_Win and plays it once in the minigame.
        role.play_script_action(CombatActionClips::PAL3A.win, 1);
        show_field_weapon(
            assets,
            &self.scene,
            player,
            role,
            state,
            FieldWeaponContext::GhostHunt,
        )
    }

    pub(crate) fn buy_tool(
        &mut self,
        assets: &AssetManager,
        state: &mut PersistentState,
        item: u32,
        quantity: i32,
    ) -> bool {
        if !self.shop_open
            || !self.round.as_ref().is_some_and(GhostHuntRound::active)
            || !SHOP_TOOLS.contains(&item)
            || !(1..=99 - state.inventory().quantity(item)).contains(&quantity)
        {
            return false;
        }
        let Some(cost) = assets
            .stats_data()
            .item(item)
            .and_then(|item| item.price.checked_mul(quantity))
            .filter(|&cost| cost >= 0 && cost <= state.money())
        else {
            return false;
        };
        state.add_money(-cost);
        state.inventory_mut().add_stack(item, quantity);
        self.shop_cost += cost;
        true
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
            .set_position(&Vec3::add(&target, &PREVIEW_CAMERA_OFFSET))
            .look_at(&target);
    }

    pub(crate) fn scene(&self) -> ComRc<IScene> {
        self.scene.clone()
    }

    pub(crate) fn minimap_view(&mut self) -> (&ScnScene, MapView) {
        let scn = self.component.inner::<ScnScene>();
        let pose = self.round.as_ref().map(|round| {
            let transform = round.tools.role.transform();
            let transform = transform.borrow();
            let m = transform.matrix();
            (transform.position(), [-m[0][2], -m[2][2]])
        });
        let (center, facing) = pose.unwrap_or_else(|| {
            let eye = self.scene.camera().transform().position();
            let center = Vec3::sub(&eye, &PREVIEW_CAMERA_OFFSET);
            if let Some(previous) = self.minimap_camera.replace(center) {
                let motion = Vec3::sub(&center, &previous);
                if motion.x.hypot(motion.z) >= 1. {
                    self.minimap_heading = [motion.x, motion.z];
                }
            }
            (center, self.minimap_heading)
        });
        if pose.is_some() {
            self.minimap_camera = None;
        }
        let target = self
            .round
            .as_ref()
            .and_then(|round| round.ghosts.iter().find(|ghost| ghost.boss))
            .map(|ghost| ghost.entity.transform().borrow().position());
        (
            scn,
            MapView {
                center,
                facing,
                target,
                reveal_all: true,
            },
        )
    }

    pub(crate) fn round_counters(&self) -> Option<(u32, i32)> {
        self.round
            .as_ref()
            .map(|round| (round.seconds_left, round.health))
    }

    pub(crate) fn boss_health(&self) -> Option<i32> {
        self.round.as_ref().map(|round| round.boss_health)
    }

    pub(crate) fn earnings(&self) -> Option<GhostHuntEarnings> {
        self.round.as_ref().and_then(|round| round.earnings)
    }

    pub(crate) fn level(&self) -> usize {
        self.level + 1
    }

    pub(crate) fn result(&self) -> Option<GhostHuntResult> {
        self.round.as_ref().and_then(GhostHuntRound::result)
    }

    pub(crate) fn win_page(&self) -> Option<GhostHuntWinPage> {
        self.round
            .as_ref()
            .filter(|round| round.result() == Some(GhostHuntResult::Won))
            .map(|round| round.win_page)
    }

    /// Returns true only when the final completion card has been dismissed.
    pub(crate) fn acknowledge_result(
        &mut self,
        state: &mut PersistentState,
        data: &StatsData,
    ) -> bool {
        let Some(round) = self
            .round
            .as_mut()
            .filter(|round| round.result() == Some(GhostHuntResult::Won))
        else {
            return false;
        };
        match round.win_page {
            GhostHuntWinPage::Victory => {
                // Native 0x51cc68 opens the earnings card and 0x51cbd0 credits the wallet.
                let earnings = GhostHuntEarnings::new(
                    round.seconds_left,
                    round.combo_links,
                    self.preparation_cost + self.shop_cost,
                    ROUNDS[self.level].0,
                );
                state.add_money(earnings.payout);
                round.earnings = Some(earnings);
                round.win_page = GhostHuntWinPage::Earnings;
            }
            GhostHuntWinPage::Earnings => {
                round.win_page = if self.level + 1 == ROUNDS.len() {
                    GhostHuntWinPage::Complete
                } else {
                    GhostHuntWinPage::NextRound
                };
            }
            GhostHuntWinPage::Complete => {
                state.record_ghost_hunt_title(data);
                round.win_page = GhostHuntWinPage::Dismissed;
                return true;
            }
            GhostHuntWinPage::NextRound | GhostHuntWinPage::Dismissed => (),
        }
        false
    }

    pub(crate) fn next_round_available(&self) -> bool {
        self.win_page() == Some(GhostHuntWinPage::NextRound)
    }

    pub(crate) fn next_round(&mut self) {
        if self.next_round_available() {
            self.level += 1;
            self.clear_round();
        }
    }

    /// Returns true only on the frame the countdown reaches zero.
    pub(crate) fn tick_countdown(&mut self, delta_sec: f32) -> bool {
        let Some(round) = self
            .round
            .as_mut()
            .filter(|round| round.active() && round.switch_strike.is_none())
        else {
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
        self.result_panel.reset();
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
        for bait in round.bait {
            self.scene
                .inner::<radiance::scene::CoreScene>()
                .remove_entities_by_name(&bait.entity.name());
        }
        self.clear_setup_traps();
        self.preparation_cost = 0;
        self.shop_cost = 0;
        self.shop_open = false;
        self.trap_cues.clear();
        #[cfg(not(vita))]
        self.component.inner::<ScnScene>().clear_round_effects();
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
                    && self.data.switches.iter().all(|anchor| {
                        Vec3::sub(&candidate, &anchor.position).norm()
                            >= self.data.spawn_exclusion_radius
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
        let contact_radius = 2. * Self::bind_radius(controller);
        self.round = Some(GhostHuntRound {
            tools,
            ghosts,
            eligible_spawns: eligible,
            clamps: Vec::new(),
            bait: Vec::new(),
            pending_throw: None,
            aiming_tool: None,
            switch_cooldowns: vec![10.; self.data.switches.len()],
            switch_contact: None,
            switch_strike: None,
            deployed_serial: 0,
            seconds_left,
            health: PLAYER_HEALTH,
            boss_health: self.data.catalog.ghosts[0].hp,
            elapsed: 0.,
            last_boss_hit: None,
            combo: 1,
            combo_links: 0,
            earnings: None,
            win_page: GhostHuntWinPage::Victory,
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
        if kind != 0 {
            // 0x414a66 initializes physical Y to zero; respawn uses the NAV point's Y.
            self.component
                .inner::<ScnScene>()
                .initialize_ghost_overlap_pose(controller, Vec3::new(position.x, 0., position.z));
        }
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
            engaging_bait: false,
            bind_radius: Self::bind_radius(controller),
            recovery: GhostRecovery::None,
            chase_path: VecDeque::new(),
            replan_in: 0.,
        })
    }

    fn bind_radius(role: &RoleController) -> f32 {
        role.collision_bounds()
            .map_or(0., |(min, max)| 0.4 * (max.x - min.x).hypot(max.z - min.z))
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
        if round.switch_strike.is_some() {
            return;
        }
        let tools = &mut round.tools;
        tools.update(delta_sec);
        let player = tools.role.clone();
        let controller = RoleController::get_role_controller(player.clone()).unwrap();
        let controller = controller.inner::<RoleController>();
        let mut position = player.transform().borrow().position();
        if let Some(paper) = round.pending_throw.as_ref() {
            let mesh = paper.mesh.inner::<AnimatedMeshComponent>();
            let work = mesh
                .take_animation_events()
                .iter()
                .any(|event| event.name == "work");
            // 0x51865d also releases the pending tool when ACT_UseItemAttack ends.
            if !work
                && controller.playback_id() == paper.playback
                && paper.mesh.morph_animation_state() != MorphAnimationState::Finished
            {
                return;
            }
            mesh.set_capture_animation_events(false);
            let paper = round.pending_throw.take().unwrap();
            paper
                .entity
                .transform()
                .borrow_mut()
                .set_position(&paper.flight.from);
            self.scene.add_entity(paper.entity.clone());
            round.bait.push(Bait {
                entity: paper.entity,
                item: paper.item,
                seconds_left: (paper.item == FIRE_TOOL)
                    .then(|| rand::thread_rng().gen_range(5..15) as f32),
                flight: Some(paper.flight),
            });
        }
        if round.hit_recovery > 0. && controller.script_task_active() {
            return;
        }
        if controller.active_animation_name() == THROW_CLIP
            && controller.active_animation().morph_animation_state()
                != MorphAnimationState::Finished
        {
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
        if round.switch_strike.is_some() {
            return false;
        }
        let player = round.tools.role.transform().borrow().position();
        round.elapsed += delta;
        let scn = self.component.inner::<ScnScene>();
        round.bait.retain_mut(|bait| {
            if let Some(flight) = bait.flight.as_mut() {
                let position = flight.tick(delta);
                bait.entity.transform().borrow_mut().set_position(&position);
                if flight.elapsed >= flight.duration {
                    bait.flight = None;
                    if bait.item == FIRE_TOOL {
                        // 0x518dc3 tests all unspent oil/powder within five grid cells.
                        for trap in &mut self.traps {
                            if trap.ignite(position, 5. * NAV_CELL_SIZE) {
                                bait.seconds_left = Some(0.);
                                if trap.kind == 5 {
                                    self.trap_cues.push("wd045");
                                }
                            }
                        }
                    }
                }
            } else if let Some(seconds) = bait.seconds_left.as_mut() {
                *seconds -= delta;
                if *seconds < 0. {
                    self.scene
                        .inner::<radiance::scene::CoreScene>()
                        .remove_entities_by_name(&bait.entity.name());
                    return false;
                }
            }
            true
        });
        for ghost in &mut round.ghosts {
            ghost.engaging_bait = false;
            let fading_in = matches!(ghost.recovery, GhostRecovery::FadeIn(_));
            if ghost.recover(delta, &round.eligible_spawns) {
                if fading_in && matches!(ghost.recovery, GhostRecovery::None) {
                    self.trap_cues.push("wd037");
                }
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
            let bait = if ghost.boss || ghost.retreating {
                None
            } else {
                // 0x518ed3 takes the closest eligible bait inside the same radius as pursuit.
                round
                    .bait
                    .iter()
                    .enumerate()
                    .filter_map(|(index, bait)| {
                        if bait.item == FIRE_TOOL || bait.flight.is_some() {
                            return None;
                        }
                        let target = bait.entity.transform().borrow().position();
                        let distance = Vec3::sub(&target, &position).norm();
                        (distance < 0.8 * self.data.walk_range).then_some((index, target, distance))
                    })
                    .min_by(|a, b| a.2.total_cmp(&b.2))
            };
            ghost.engaging_bait = bait.is_some();
            let chasing =
                !ghost.retreating && (bait.is_some() || distance < 0.8 * self.data.walk_range);
            let (target, speed) = if ghost.retreating {
                (Vec3::add(&position, &away), self.data.free_speed * 1.4)
            } else if let Some((_, target, _)) = bait {
                (target, self.data.attack_speed)
            } else if distance < 0.8 * self.data.walk_range {
                (player, self.data.attack_speed)
            } else {
                if Vec3::sub(&ghost.roam_target, &position).norm() < NAV_CELL_SIZE {
                    ghost.roam_target = Self::random_roam_target(ghost.home, self.data.walk_range);
                }
                (ghost.roam_target, self.data.free_speed * 0.5)
            };
            let target = if chasing {
                ghost.chase_waypoint(scn, position, target, delta)
            } else {
                ghost.chase_path.clear();
                ghost.replan_in = 0.;
                target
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
            if let Some((index, target, _)) = bait
                && Vec3::sub(&target, &next).norm() <= ghost.bind_radius
            {
                // 0x415927 compares against 6701; ordinary paper only ends pursuit.
                let bait = round.bait.remove(index);
                self.scene
                    .inner::<radiance::scene::CoreScene>()
                    .remove_entities_by_name(&bait.entity.name());
                if bait.item == CURSE_TOOL {
                    ghost.animate_movement(false);
                    ghost.recovery = GhostRecovery::FadeOut(1.);
                }
            }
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
        Self::separate_ghosts(scn, &round.ghosts);
        round.clamps.len() != pending_clamps
    }

    fn separate_ghosts(scn: &ScnScene, ghosts: &[Ghost]) {
        // State 4 starts the source scan at slot one. Only the hidden recovery phase
        // clears presence; a clamp or an in-progress fade does not disable the pair.
        scn.step_ghost_hunt_overlap(
            ghosts
                .iter()
                .filter(|ghost| !ghost.boss && !matches!(ghost.recovery, GhostRecovery::Hidden(_)))
                .map(|ghost| ghost.entity.clone()),
        );
    }

    /// Returns true only on the frame a setup trap defeats the boss.
    pub(crate) fn update_traps(&mut self, delta: f32) -> bool {
        if !self.round.as_ref().is_some_and(GhostHuntRound::active) {
            return false;
        }
        self.update_switches(delta);
        let round = self.round.as_mut().unwrap();
        if round.switch_strike.is_some() || round.result().is_some() {
            return self.finish_trap_update();
        }
        let scn = self.component.inner::<ScnScene>();
        let origin = scn.nav_min_coord(0);
        let player = round.tools.role.transform().borrow().position();
        let on_trigger = |position: Vec3, trap: &SetupTrap| {
            Self::nav_cell(position, origin) == trap.cell
                && (position.y - trap.base.y).abs() < 2. * NAV_CELL_SIZE
        };
        let targetable = |ghost: &Ghost| {
            matches!(
                ghost.recovery,
                GhostRecovery::None | GhostRecovery::Clamped(_)
            ) || ghost.boss && matches!(ghost.recovery, GhostRecovery::Boss(_))
        };
        for index in 0..self.traps.len() {
            let trap = &mut self.traps[index];
            let spec = &self.data.catalog.traps[trap.kind];
            let shove = match trap.kind {
                0 => Some((trap.direction, 3. * NAV_CELL_SIZE)),
                2 => Some((trap.direction, 4. * NAV_CELL_SIZE)),
                _ => None,
            };
            let mut effect_at = None;
            let mut blast = None;
            let mut hit = None;
            let mut player_hit = false;
            match &mut trap.phase {
                TrapPhase::Ready if !matches!(trap.kind, 5 | 6) => {
                    let trigger = round.ghosts.iter().position(|ghost| {
                        targetable(ghost)
                            && on_trigger(ghost.entity.transform().borrow().position(), trap)
                    });
                    if trigger.is_none() && !on_trigger(player, trap) {
                        continue;
                    }
                    trap.phase = match trap.kind {
                        4 => {
                            hit = trigger;
                            player_hit = trigger.is_none();
                            self.trap_cues.push("wd044");
                            TrapPhase::FloorAnimation {
                                elapsed: 0.,
                                duration: cvd_entity::animation_duration(&trap.entity),
                            }
                        }
                        7 | 8 => {
                            let height = 8. * NAV_CELL_SIZE;
                            trap.entity
                                .transform()
                                .borrow_mut()
                                .set_position(&Vec3::add(&trap.base, &Vec3::new(0., height, 0.)));
                            TrapPhase::Falling { height, speed: 0. }
                        }
                        _ => {
                            let cells = match trap.kind {
                                0 => 3.,
                                2 => 4.,
                                _ => spec.radius as f32,
                            };
                            TrapPhase::Moving {
                                speed: spec.speed * NAV_CELL_SIZE,
                                remaining: cells * NAV_CELL_SIZE,
                            }
                        }
                    };
                }
                TrapPhase::FloorAnimation { elapsed, duration } => {
                    *elapsed += delta;
                    if *elapsed >= *duration {
                        cvd_entity::set_animation_time(&trap.entity, 0.);
                        trap.phase = TrapPhase::Spent;
                    } else {
                        cvd_entity::set_animation_time(&trap.entity, *elapsed);
                    }
                }
                TrapPhase::Moving { speed, remaining } => {
                    let from = trap.entity.transform().borrow().position();
                    let step = (*speed * delta).min(*remaining);
                    let to = Self::nav_step(scn, from, trap.direction, step);
                    let path = Vec3::sub(&to, &from);
                    let length_sq = Vec3::dot(&path, &path);
                    let swept = |point: Vec3, radius: f32| {
                        let offset = Vec3::sub(&point, &from);
                        let t = if length_sq > 0. {
                            (Vec3::dot(&offset, &path) / length_sq).clamp(0., 1.)
                        } else {
                            0.
                        };
                        Vec3::sub(&offset, &Vec3::scalar_mul(t, &path)).norm() <= radius
                    };
                    hit = round.ghosts.iter().position(|ghost| {
                        targetable(ghost)
                            && swept(
                                ghost.entity.transform().borrow().position(),
                                ghost.bind_radius + NAV_CELL_SIZE,
                            )
                    });
                    player_hit = hit.is_none() && swept(player, round.contact_radius);
                    trap.entity.transform().borrow_mut().set_position(&to);
                    *remaining -= step;
                    *speed += spec.acceleration * THROW_GRAVITY * delta;
                    if hit.is_some()
                        || player_hit
                        || *remaining <= 0.
                        || length_sq < step * step * 0.25
                    {
                        effect_at = Some(to);
                        trap.entity.set_visible(false);
                        trap.phase = TrapPhase::Spent;
                    }
                }
                TrapPhase::Falling { height, speed } => {
                    *height -= (*speed + 0.5 * THROW_GRAVITY * delta) * delta;
                    *speed += THROW_GRAVITY * delta;
                    if *height > 0. {
                        trap.entity
                            .transform()
                            .borrow_mut()
                            .set_position(&Vec3::add(&trap.base, &Vec3::new(0., *height, 0.)));
                    } else {
                        self.trap_cues.push("wd046");
                        blast = Some((trap.base, 2. * NAV_CELL_SIZE, false));
                        trap.phase = TrapPhase::Spent;
                        trap.entity.set_visible(false);
                    }
                }
                TrapPhase::Ignited(elapsed) => {
                    let delay = if trap.kind == 5 { 0. } else { 0.5 };
                    *elapsed += delta;
                    if *elapsed >= delay {
                        self.trap_cues
                            .push(if trap.kind == 5 { "wd039" } else { "wd038" });
                        blast = Some((trap.base, spec.radius as f32 * NAV_CELL_SIZE, true));
                        trap.phase = TrapPhase::Spent;
                        trap.entity.set_visible(false);
                    }
                }
                _ => continue,
            }
            if let Some((position, radius, chain)) = blast {
                effect_at = Some(position);
                for ghost in &mut round.ghosts {
                    if targetable(ghost)
                        && Vec3::sub(&ghost.entity.transform().borrow().position(), &position)
                            .norm()
                            <= radius
                    {
                        ghost.animate_movement(false);
                        if ghost.boss {
                            ghost.recovery = GhostRecovery::Boss(5.);
                            hit = Some(0);
                        } else {
                            ghost.recovery = GhostRecovery::FadeOut(1.);
                        }
                    }
                }
                player_hit = !chain && Vec3::sub(&player, &position).norm() <= radius;
                if chain {
                    // 0x5178f3 propagates the area hit to unspent oil/powder records.
                    for other in &mut self.traps {
                        other.ignite(position, radius);
                    }
                }
            }
            if let Some(position) = effect_at {
                #[cfg(not(vita))]
                if spec.effect > 0 {
                    scn.queue_round_effect(position, spec.effect);
                }
                #[cfg(vita)]
                let _ = position;
            }
            if let Some(ghost) = hit.map(|index| &mut round.ghosts[index]) {
                if let Some((direction, distance)) = shove {
                    Self::shove_from_log(scn, &ghost.entity, direction, distance);
                }
                ghost.animate_movement(false);
                if ghost.boss {
                    ghost.recovery = GhostRecovery::Boss(5.);
                    round.damage_boss(spec.value);
                } else {
                    ghost.recovery = GhostRecovery::FadeOut(1.);
                }
            }
            if player_hit && round.hit_recovery <= 0. {
                if let Some((direction, distance)) = shove {
                    Self::shove_from_log(scn, &round.tools.role, direction, distance);
                }
                round.hurt_player(spec.value);
            }
            if round.result().is_some() {
                break;
            }
        }
        self.finish_trap_update()
    }

    fn finish_trap_update(&mut self) -> bool {
        let round = self.round.as_mut().unwrap();
        if round.result().is_some() {
            round.stop();
            return true;
        }
        false
    }

    fn update_switches(&mut self, delta: f32) {
        let round = self.round.as_mut().unwrap();
        let scn = self.component.inner::<ScnScene>();
        let player = round.tools.role.transform().borrow().position();
        for cooldown in &mut round.switch_cooldowns {
            *cooldown += delta;
        }
        if let Some(mut strike) = round.switch_strike.take() {
            let switch = &self.data.switches[strike.index];
            strike.elapsed += delta;
            if !strike.struck && strike.elapsed > 1. {
                strike.struck = true;
                self.trap_cues.push(switch.strike_cue);
                for &point in &strike.points {
                    #[cfg(not(vita))]
                    scn.queue_round_effect(point, switch.strike_effect);
                    for ghost in &mut round.ghosts {
                        if Vec3::sub(&ghost.entity.transform().borrow().position(), &point).norm()
                            > switch.radius
                            || !ghost.entity.visible()
                        {
                            continue;
                        }
                        ghost.animate_movement(false);
                        if ghost.boss {
                            ghost.recovery = GhostRecovery::Boss(5.);
                            round.boss_health = (round.boss_health - 10).max(0);
                        } else {
                            ghost.recovery = GhostRecovery::FadeOut(1.);
                        }
                    }
                    if Vec3::sub(&player, &point).norm() <= switch.radius
                        && round.hit_recovery <= 0.
                    {
                        round.hurt_player(-10);
                    }
                }
            }
            if strike.elapsed >= 2. {
                self.follow_player(player);
            } else {
                round.switch_strike = Some(strike);
            }
            return;
        }
        let contact =
            self.data.switches.iter().position(|switch| {
                Vec3::sub(&switch.position, &player).norm() < NAV_CELL_SIZE * 2.
            });
        if contact == std::mem::replace(&mut round.switch_contact, contact) {
            return;
        }
        let Some(index) = contact.filter(|&index| round.switch_cooldowns[index] >= 10.) else {
            return;
        };
        let switch = &self.data.switches[index];
        let Some(target) = scn.nav().role_grid_position(0, switch.target) else {
            return;
        };
        round.switch_cooldowns[index] = 0.;
        let mut rng = rand::thread_rng();
        let points = (0..rng.gen_range(5..=10))
            .map(|_| {
                let angle = rng.gen_range(0.0..std::f32::consts::TAU);
                let distance = rng.gen_range(1.0..=switch.spread);
                let offset = Vec3::new(angle.cos(), 0., angle.sin());
                Self::nav_step(scn, target, offset, distance)
            })
            .collect();
        #[cfg(not(vita))]
        scn.queue_round_effect(target, switch.charge_effect);
        self.trap_cues.push("wd050");
        self.trap_cues.push(switch.charge_cue);
        round.switch_strike = Some(SwitchStrike {
            points,
            elapsed: 0.,
            struck: false,
            index,
        });
        for ghost in &mut round.ghosts {
            ghost.animate_movement(false);
        }
        RoleController::get_role_controller(round.tools.role.clone())
            .unwrap()
            .inner::<RoleController>()
            .idle();
        self.follow_player(target);
    }

    pub(crate) fn traps(&self) -> &[GhostHuntTrap] {
        &self.data.catalog.traps
    }

    pub(crate) fn switch_running(&self) -> bool {
        self.round
            .as_ref()
            .is_some_and(|round| round.switch_strike.is_some())
    }

    pub(crate) fn take_trap_cues(&mut self) -> Vec<&'static str> {
        std::mem::take(&mut self.trap_cues)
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

    pub(crate) fn nav_cell_at_screen(&self, size: [f32; 2], mouse: [f32; 2]) -> Option<(i32, i32)> {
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

    pub(crate) fn place_trap(
        &mut self,
        assets: &AssetManager,
        state: &mut PersistentState,
        cell: (i32, i32),
        kind: usize,
        facing: usize,
    ) -> bool {
        if self.round.is_some()
            || self.traps.len() + self.data.switches.len() >= 255
            || self.traps.iter().any(|trap| trap.cell == cell)
        {
            return false;
        }
        let Some(trap) = self
            .traps()
            .get(kind)
            .filter(|trap| trap.kind == kind as i32 && kind <= 8 && state.money() >= trap.price)
        else {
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
        let index = self.traps.len();
        let path = trap.model.replace('\\', "/");
        let entity = if kind == FLOOR_TRAP {
            assets.load_object_item_cvd(&path, index as u16, true)
        } else {
            assets.load_object_item_pol(&path, index as u16, true)
        };
        let Some(entity) = entity else {
            return false;
        };
        let direction = match facing % 4 {
            0 => Vec3::new(1., 0., 0.),
            1 => Vec3::new(0., 0., 1.),
            2 => Vec3::new(-1., 0., 0.),
            _ => Vec3::new(0., 0., -1.),
        };
        entity.set_name(&format!("GHOST_HUNT_TRAP_{index}"));
        position.y += 2.;
        entity
            .transform()
            .borrow_mut()
            .set_position(&position)
            .look_at(&Vec3::add(&position, &direction));
        if kind == FLOOR_TRAP {
            if cvd_entity::animation_duration(&entity) <= 0. {
                return false;
            }
            cvd_entity::set_animation_time(&entity, 0.);
        }
        state.add_money(-trap.price);
        self.preparation_cost += trap.price;
        self.scene.add_entity(entity.clone());
        self.traps.push(SetupTrap {
            entity,
            cell,
            kind,
            direction,
            base: position,
            phase: TrapPhase::Ready,
        });
        true
    }

    pub(crate) fn undo_trap(&mut self, state: &mut PersistentState) {
        if self.round.is_none()
            && let Some(trap) = self.traps.pop()
        {
            let price = self.data.catalog.traps[trap.kind].price;
            self.preparation_cost -= price;
            state.add_money(price);
            self.scene
                .inner::<radiance::scene::CoreScene>()
                .remove_entities_by_name(&trap.entity.name());
        }
    }

    pub(crate) fn refund_setup(&mut self, state: &mut PersistentState) {
        if self.round.is_none() {
            state.add_money(std::mem::take(&mut self.preparation_cost));
            self.clear_setup_traps();
        }
    }

    fn clear_setup_traps(&mut self) {
        for trap in self.traps.drain(..) {
            self.scene
                .inner::<radiance::scene::CoreScene>()
                .remove_entities_by_name(&trap.entity.name());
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
                && !ghost.engaging_bait
                && ghost.entity.visible()
                && ghost.attack < 0
                && offset.y.abs() < NAV_CELL_SIZE * 2.
                && offset.norm() <= round.contact_radius
        }) else {
            return false;
        };
        let attack = ghost.attack;
        ghost.animate_movement(false);
        ghost.recovery = if ghost.boss {
            GhostRecovery::Boss(5.)
        } else {
            GhostRecovery::FadeOut(1.)
        };
        round.hurt_player(attack);
        if round.health == 0 {
            round.stop();
            return true;
        }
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

    fn shove_from_log(scn: &ScnScene, actor: &ComRc<IEntity>, direction: Vec3, distance: f32) {
        // PAL3A 0x435443 projects the hit actor along the log's heading, stopping at blocked NAV.
        let transform = actor.transform();
        let destination = Self::nav_step(scn, transform.borrow().position(), direction, distance);
        transform.borrow_mut().set_position(&destination);
        if let Some(role) = RoleController::get_role_controller(actor.clone()) {
            role.inner::<RoleController>()
                .sync_external_position(destination);
        }
    }

    fn nav_cell(position: Vec3, origin: Vec3) -> (i32, i32) {
        (
            ((position.x - origin.x) / NAV_CELL_SIZE).floor() as i32,
            ((position.z - origin.z) / NAV_CELL_SIZE).floor() as i32,
        )
    }

    pub(crate) fn place_curse(&mut self, assets: &AssetManager) -> bool {
        let Some(round) = self
            .round
            .as_mut()
            .filter(|round| round.active() && round.health > 1)
        else {
            return false;
        };
        let Some(entity) = Self::tool_model(assets, round, CURSE_TOOL) else {
            return false;
        };
        // 0x518579: slot zero costs one arena HP rather than spending party stock.
        round.health -= 1;
        self.scene.add_entity(entity.clone());
        round.bait.push(Bait {
            entity,
            item: CURSE_TOOL,
            // PAL3A 0x5191e5 expires Blood Curse and Fire Lighter, not Paper Money.
            seconds_left: Some(rand::thread_rng().gen_range(5..15) as f32),
            flight: None,
        });
        true
    }

    pub(crate) fn aiming_tool(&self) -> Option<u32> {
        self.round
            .as_ref()
            .filter(|round| round.active())
            .and_then(|round| round.aiming_tool)
    }

    pub(crate) fn toggle_throw_aim(&mut self, item: u32) {
        if !matches!(item, PAPER_TOOL | FIRE_TOOL) {
            return;
        }
        if let Some(round) = self
            .round
            .as_mut()
            .filter(|round| round.active() && round.pending_throw.is_none())
        {
            round.aiming_tool = (round.aiming_tool != Some(item)).then_some(item);
        }
    }

    pub(crate) fn throw_tool(
        &mut self,
        assets: &AssetManager,
        inventory: &mut InventoryState,
        cell: (i32, i32),
    ) -> bool {
        let Some(round) = self.round.as_mut().filter(|round| {
            round.active() && round.pending_throw.is_none() && round.hit_recovery <= 0.
        }) else {
            return false;
        };
        let Some(item) = round
            .aiming_tool
            .filter(|&item| inventory.quantity(item) > 0)
        else {
            return false;
        };
        let position = round.tools.role.transform().borrow().position();
        let Some(flight) = ToolFlight::aimed(self.component.inner::<ScnScene>(), position, cell)
        else {
            return false;
        };
        let Some(entity) = Self::tool_model(assets, round, item) else {
            return false;
        };
        let role = RoleController::get_role_controller(round.tools.role.clone()).unwrap();
        let role = role.inner::<RoleController>();
        if !role.try_play_anim(THROW_CLIP, RoleAnimationRepeatMode::Repeat(1)) {
            return false;
        }
        round
            .tools
            .role
            .transform()
            .borrow_mut()
            .look_at(&Vec3::new(flight.to.x, position.y, flight.to.z));
        let mesh = role.active_animation();
        mesh.inner::<AnimatedMeshComponent>()
            .set_capture_animation_events(true);
        round
            .tools
            .select_slot(if item == PAPER_TOOL { 1 } else { 2 });
        let spent = round.tools.use_counted_tool(inventory);
        debug_assert_eq!(spent, Some(item));
        round.aiming_tool = None;
        round.pending_throw = Some(PendingThrow {
            item,
            entity,
            mesh,
            playback: role.playback_id(),
            flight,
        });
        true
    }

    fn tool_model(
        assets: &AssetManager,
        round: &mut GhostHuntRound,
        item: u32,
    ) -> Option<ComRc<IEntity>> {
        let stats = assets.stats_data();
        let item = stats.item(item)?;
        // 0x5187b4 uses the item's model field under Object/zg.
        let path = format!("zg/{}.pol", item.model);
        let serial = round.deployed_serial;
        let next = serial.checked_add(1)?;
        let entity = assets.load_object_item_pol(&path, serial, true)?;
        entity.set_name(&format!("GHOST_HUNT_TOOL_{serial}"));
        let position = round.tools.role.transform().borrow().position();
        entity.transform().borrow_mut().set_position(&position);
        round.deployed_serial = next;
        Some(entity)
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
        let Some(entity) = Self::tool_model(assets, round, CLAMP_TOOL) else {
            return false;
        };
        let position = round.tools.role.transform().borrow().position();
        entity.transform().borrow_mut().set_position(&position);
        let scn = self.component.inner::<ScnScene>();
        let cell = Self::nav_cell(position, scn.nav_min_coord(0));
        round.tools.select_slot(3);
        if round.tools.use_counted_tool(inventory) != Some(CLAMP_TOOL) {
            return false;
        }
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
        if let Some(mut round) = self.round.take() {
            round.stop();
        }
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
    #[cfg(any(vulkan, vitagl, wgpu_web))]
    assets: Rc<AssetManager>,
    role: ComRc<IEntity>,
    selected_slot: usize,
    mirror_left: f32,
    #[cfg(any(vulkan, vitagl, wgpu_web))]
    shadow: Option<super::scene::Pal3aShadowFrames>,
}

impl GhostHuntToolSession {
    pub fn new(assets: Rc<AssetManager>, role: ComRc<IEntity>) -> Option<Self> {
        (assets.game() == crate::GameType::PAL3A).then(|| Self {
            #[cfg(any(vulkan, vitagl, wgpu_web))]
            assets,
            role,
            selected_slot: 0,
            mirror_left: 0.,
            #[cfg(any(vulkan, vitagl, wgpu_web))]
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
        #[cfg(any(vulkan, vitagl, wgpu_web))]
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
        #[cfg(any(vulkan, vitagl, wgpu_web))]
        {
            self.shadow = None;
        }
    }

    /// Advance only while the Ghost Hunt simulation is running.
    pub fn update(&mut self, _delta: f32) {
        self.mirror_left = (self.mirror_left - _delta).max(0.);
        #[cfg(any(vulkan, vitagl, wgpu_web))]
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
    switches: Vec<ArenaSwitch>,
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
        let switches = arena
            .nodes
            .iter()
            .filter_map(|node| {
                let (charge_cue, strike_cue) = match node.node_type as u8 {
                    57 => ("wd315", "wd317"),
                    58 => ("wd040", "wd039"),
                    _ => return None,
                };
                let float = |value: i32| f32::from_bits(value as u32);
                let radius = f32::from_le_bytes(node.b49.get(..4)?.try_into().ok()?);
                let spread = float(node.ladder_nav_coord2.0);
                if !radius.is_finite() || radius <= 0. || !spread.is_finite() || spread < 1. {
                    return None;
                }
                // 0x435d31 / 0x436262 convert the authored float pair to a NAV cell.
                Some(ArenaSwitch {
                    position: node.position,
                    target: (
                        float(node.ladder_nav_coord2.1) as i32,
                        float(node.ladder_switch_layer) as i32,
                    ),
                    charge_effect: float(node.ladder_nav_coord1.0) as i32,
                    strike_effect: float(node.ladder_nav_coord1.1) as i32,
                    spread,
                    radius,
                    charge_cue,
                    strike_cue,
                })
            })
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
            switches,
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
    fn shipped_ghost_hunt_title_requires_acknowledging_the_final_win() {
        use radiance::scene::{CoreScene, DefaultSceneManager};

        let assets = Rc::new(AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3A_ASSET_PATH").unwrap(),
                None,
            )),
            GameType::PAL3A,
        ));
        let data = assets.stats_data();
        let scenes = ComRc::<ISceneManager>::from_object(DefaultSceneManager::new());
        scenes.push_scene(CoreScene::create());
        let mut arena = GhostHuntArena::enter(&assets, &scenes).unwrap();
        let mut state = PersistentState::new(GameType::PAL3A.app_name().into());
        arena.level = ROUNDS.len() - 2;
        arena.start(assets.clone()).unwrap();
        arena.round.as_mut().unwrap().boss_health = 0;
        assert!(!arena.next_round_available());
        assert!(!arena.acknowledge_result(&mut state, &data));
        assert_eq!(arena.win_page(), Some(GhostHuntWinPage::Earnings));
        assert!(!arena.next_round_available());
        arena.next_round();
        assert_eq!(arena.level(), 4);
        assert!(!arena.acknowledge_result(&mut state, &data));
        assert_eq!(arena.win_page(), Some(GhostHuntWinPage::NextRound));
        arena.next_round();
        assert_eq!(arena.level(), 5);
        assert!(!arena.acknowledge_result(&mut state, &data));
        arena.start(assets.clone()).unwrap();
        assert!(!arena.acknowledge_result(&mut state, &data));
        arena.round.as_mut().unwrap().seconds_left = 0;
        assert!(!arena.acknowledge_result(&mut state, &data));
        assert_eq!(state.inventory().quantity(6617), 0);

        arena.retry();
        arena.start(assets.clone()).unwrap();
        arena.round.as_mut().unwrap().boss_health = 0;
        let money = state.money();
        assert!(arena.finish_trap_update());
        arena.play_victory(&assets, &state).unwrap();
        let player = &arena.round.as_ref().unwrap().tools.role;
        let owner = RoleController::get_role_controller(player.clone()).unwrap();
        assert_eq!(
            owner.inner::<RoleController>().active_animation_name(),
            "z15"
        );
        assert!(
            player
                .children()
                .iter()
                .any(|child| { child.name() == "field-weapon-1" && child.visible() })
        );
        assert_eq!(arena.win_page(), Some(GhostHuntWinPage::Victory));
        assert_eq!(state.money(), money);
        assert_eq!(arena.earnings(), None);
        assert!(!arena.acknowledge_result(&mut state, &data));
        assert_eq!(arena.win_page(), Some(GhostHuntWinPage::Earnings));
        let reward = arena.earnings().unwrap().payout;
        assert_eq!(state.money(), money + reward);
        assert_eq!(state.inventory().quantity(6617), 0);
        assert!(!arena.acknowledge_result(&mut state, &data));
        assert_eq!(arena.win_page(), Some(GhostHuntWinPage::Complete));
        assert_eq!(state.money(), money + reward);
        assert_eq!(state.inventory().quantity(6617), 0);
        assert!(arena.acknowledge_result(&mut state, &data));
        assert_eq!(state.inventory().quantity(6617), 1);

        let mut restored: PersistentState =
            serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
        assert!(!arena.acknowledge_result(&mut restored, &data));
        assert_eq!(restored.money(), money + reward);
        assert_eq!(restored.inventory().quantity(6617), 1);

        let mut pal3 = PersistentState::new(GameType::PAL3.app_name().into());
        arena.acknowledge_result(&mut pal3, &data);
        assert_eq!(pal3.inventory().quantity(6617), 0);
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_ghost_hunt_setup_fire_shop_and_switches() {
        use radiance::scene::{CoreScene, DefaultSceneManager};

        let assets = Rc::new(AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3A_ASSET_PATH").unwrap(),
                None,
            )),
            GameType::PAL3A,
        ));
        let scenes = ComRc::<ISceneManager>::from_object(DefaultSceneManager::new());
        scenes.push_scene(CoreScene::create());
        let mut arena = GhostHuntArena::enter(&assets, &scenes).unwrap();
        let component = arena.component.clone();
        let scn = component.inner::<ScnScene>();
        let nav = scn.nav();
        let origin = scn.nav_min_coord(0);
        let (width, height) = nav.get_map_size(0);
        let cells = (0..height as i32)
            .step_by(5)
            .flat_map(|z| (0..width as i32).step_by(5).map(move |x| (x, z)))
            .filter_map(|cell| {
                let point = nav.get(0, cell.0, cell.1)?;
                let position = nav.role_grid_position(0, cell)?;
                (point.distance_to_border >= 3
                    && arena.data.switches.iter().all(|switch| {
                        Vec3::sub(&switch.position, &position).norm() > 2. * NAV_CELL_SIZE
                    }))
                .then_some((cell, position))
            })
            .collect::<Vec<_>>();
        let (start, aim, oil, powder) = cells
            .iter()
            .find_map(|&((x, z), start)| {
                let aim = (x + 2, z);
                let flight = ToolFlight::aimed(scn, start, aim)?;
                let oil = GhostHuntArena::nav_cell(flight.to, origin);
                let powder = (oil.0 + 5, oil.1 + 2);
                let oil_pos = nav.role_grid_position(0, oil)?;
                let powder_pos = nav.role_grid_position(0, powder)?;
                (nav.get(0, powder.0, powder.1)?.distance_to_border >= 3
                    && Vec3::sub(&oil_pos, &powder_pos).norm() < 6. * NAV_CELL_SIZE
                    && Vec3::sub(&flight.to, &powder_pos).norm() > 5. * NAV_CELL_SIZE)
                    .then_some((start, aim, oil, powder))
            })
            .expect("arena needs adjacent reachable ignition and chain-reaction cells");
        let position = |cell| nav.role_grid_position(0, cell).unwrap();
        let mut placement = vec![oil, powder];
        for &(cell, point) in &cells {
            if placement
                .iter()
                .all(|&other| Vec3::sub(&point, &position(other)).norm() > 150.)
            {
                placement.push(cell);
                if placement.len() == 9 {
                    break;
                }
            }
        }
        assert_eq!(placement.len(), 9);
        let mut state = PersistentState::new("ghost-hunt-setup-test".into());
        let budget = 100_000;
        state.add_money(budget);
        for (kind, cell) in [5, 6, 0, 1, 2, 3, 4, 7, 8].into_iter().zip(placement) {
            assert!(
                arena.place_trap(&assets, &mut state, cell, kind, 0),
                "trap {kind}"
            );
        }
        let last = arena.traps[8].cell;
        arena.undo_trap(&mut state);
        assert_eq!(arena.traps.len(), 8);
        assert!(arena.place_trap(&assets, &mut state, last, 8, 0));
        let prep_cost = arena.traps().iter().map(|trap| trap.price).sum::<i32>();
        assert_eq!(state.money(), budget - prep_cost);

        arena.start(assets.clone()).unwrap();
        let price = assets.stats_data().item(FIRE_TOOL).unwrap().price
            + assets.stats_data().item(CURSE_TOOL).unwrap().price;
        assert!(!arena.buy_tool(&assets, &mut state, FIRE_TOOL, 1));
        arena.shop_open = true;
        assert!(!arena.buy_tool(&assets, &mut state, 0, 1));
        assert!(!arena.buy_tool(&assets, &mut state, FIRE_TOOL, 100));
        assert!(arena.buy_tool(&assets, &mut state, CURSE_TOOL, 1));
        assert!(arena.buy_tool(&assets, &mut state, FIRE_TOOL, 1));
        assert_eq!(state.money(), budget - prep_cost - price);
        arena.shop_open = false;
        let high = Vec3::new(0., 100_000., 0.);
        let stop = Vec3::new(0., 0., 0.);
        let round = arena.round.as_mut().unwrap();
        let (from, to) = cells
            .iter()
            .find_map(|&(from, start)| {
                cells.iter().find_map(|&(to, target)| {
                    (Vec3::sub(&target, &start).norm() < 120.
                        && !scn.script_live_line_visible(0, from, to).ok()?
                        && scn.script_live_find_path(0, from, to).ok()??.last() == Some(&to))
                    .then_some((start, target))
                })
            })
            .expect("arena needs a short path around a wall");
        let waypoint = round.ghosts[0].chase_waypoint(scn, from, to, 0.01);
        assert!(Vec3::sub(&waypoint, &to).norm() > 0.5);
        assert!(Vec3::sub(&waypoint, &from).norm() <= 2. * NAV_CELL_SIZE);
        let role = round.tools.role.clone();
        let boss = round.ghosts[0].entity.clone();
        for ghost in &round.ghosts {
            ghost.entity.transform().borrow_mut().set_position(&high);
        }
        role.transform().borrow_mut().set_position(&start);
        arena.toggle_throw_aim(FIRE_TOOL);
        assert!(arena.throw_tool(&assets, state.inventory_mut(), aim));
        assert_eq!(state.inventory().quantity(FIRE_TOOL), 0);
        for _ in 0..100 {
            arena.scene.update(0.01);
            arena.update_player(stop, 0.01);
            if arena.round.as_ref().unwrap().pending_throw.is_none() {
                break;
            }
        }
        assert_eq!(arena.round.as_ref().unwrap().bait.len(), 1);
        arena.update_ghosts(0.01);
        assert!(matches!(arena.traps[0].phase, TrapPhase::Ready));
        arena.update_ghosts(1.);
        assert!(matches!(arena.traps[0].phase, TrapPhase::Ignited(_)));
        assert!(matches!(arena.traps[1].phase, TrapPhase::Ready));
        role.transform().borrow_mut().set_position(&high);
        boss.transform()
            .borrow_mut()
            .set_position(&arena.traps[0].base);
        let hp = arena.boss_health().unwrap();
        assert!(!arena.update_traps(0.01));
        assert_eq!(arena.boss_health(), Some(hp - 10));
        assert!(matches!(arena.traps[1].phase, TrapPhase::Ignited(_)));
        boss.transform()
            .borrow_mut()
            .set_position(&arena.traps[1].base);
        assert!(!arena.update_traps(0.5));
        assert_eq!(arena.boss_health(), Some(hp - 10 - 48));

        for index in 2..9 {
            let trap = &arena.traps[index];
            let base = trap.base;
            let kind = trap.kind;
            let value = arena.traps()[kind].value;
            let hp = arena.boss_health().unwrap();
            boss.transform().borrow_mut().set_position(&base);
            arena.round.as_mut().unwrap().elapsed += 3.;
            assert!(!arena.update_traps(0.01));
            if kind != FLOOR_TRAP {
                assert_eq!(
                    arena.boss_health(),
                    Some(hp),
                    "trap {kind} hit before motion"
                );
                assert!(!arena.update_traps(0.6));
            }
            assert_eq!(arena.boss_health(), Some(hp + value), "trap {kind}");
            if matches!(kind, 0 | 2) {
                let offset = Vec3::sub(&boss.transform().borrow().position(), &base);
                assert!(Vec3::dot(&offset, &arena.traps[index].direction) > 0.);
            }
        }

        for index in [0, 1] {
            let switch = &arena.data.switches[index];
            let switch_position = switch.position;
            let target = position(switch.target);
            role.transform().borrow_mut().set_position(&switch_position);
            assert!(!arena.update_traps(0.01));
            let cut_view = arena.scene.camera().transform().position();
            let strike = arena
                .round
                .as_ref()
                .unwrap()
                .switch_strike
                .as_ref()
                .unwrap();
            assert_eq!(strike.index, index);
            let point = strike.points[0];
            let ghost = arena.round.as_ref().unwrap().ghosts[1].entity.clone();
            ghost.transform().borrow_mut().set_position(&point);
            assert!(!arena.update_traps(1.01));
            assert!(matches!(
                arena.round.as_ref().unwrap().ghosts[1].recovery,
                GhostRecovery::FadeOut(_)
            ));
            assert!(!arena.update_traps(1.01));
            assert!(!arena.switch_running());
            let follow_view = arena.scene.camera().transform().position();
            let expected = Vec3::sub(&target, &switch_position);
            assert!(Vec3::sub(&Vec3::sub(&cut_view, &follow_view), &expected).norm() < 0.01);
            assert!(!arena.update_traps(0.01));
            assert!(!arena.switch_running());
        }
        let price = arena.shop_cost;
        let time = arena.round.as_ref().unwrap().seconds_left as i32;
        let round = arena.round.as_mut().unwrap();
        round.boss_health = 10;
        boss.transform().borrow_mut().set_position(&high);
        role.transform().borrow_mut().set_position(&high);
        let switch = &arena.data.switches[0];
        role.transform().borrow_mut().set_position(&switch.position);
        arena.round.as_mut().unwrap().switch_cooldowns[0] = 10.;
        assert!(!arena.update_traps(0.01));
        let point = arena
            .round
            .as_ref()
            .unwrap()
            .switch_strike
            .as_ref()
            .unwrap()
            .points[0];
        boss.transform().borrow_mut().set_position(&point);
        assert!(arena.update_traps(1.01));
        let reward = 36_000 - prep_cost - price + time * 40 + 700 + 6 * 5_000;
        assert_eq!(state.money(), budget - prep_cost - price);
        assert!(!arena.acknowledge_result(&mut state, &assets.stats_data()));
        assert_eq!(
            arena.earnings(),
            Some(GhostHuntEarnings {
                seconds_left: time as u32,
                combo_links: 1,
                costs: prep_cost + price,
                subtotal: reward - 6 * 5_000,
                payout: reward,
            })
        );
        assert_eq!(state.money(), budget - prep_cost - price + reward);
        arena.leave(&scenes);
        scenes.unload_all_scenes();
    }

    #[test]
    fn ghost_hunt_progress_resumes_after_last_clear_and_wraps_after_five() {
        let dir = std::env::temp_dir().join(format!(
            "ghost-hunt-progress-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("ghost-hunt.json");
        assert_eq!(resume_round(&path).unwrap(), 0);
        for (cleared, next) in [1, 2, 3, 4, 1].into_iter().enumerate() {
            save_progress(&path, cleared).unwrap();
            assert_eq!(resume_round(&path).unwrap(), next);
        }
        std::fs::write(&path, b"99").unwrap();
        assert!(resume_round(&path).is_err());
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_ghost_hunt_separates_present_regular_ghosts_only() {
        use radiance::scene::{CoreScene, DefaultSceneManager};

        let assets = Rc::new(AssetManager::new_for_game(
            super::super::scene::alpha_test_factory(),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3A_ASSET_PATH").unwrap(),
                None,
            )),
            GameType::PAL3A,
        ));
        let scenes = ComRc::<ISceneManager>::from_object(DefaultSceneManager::new());
        scenes.push_scene(CoreScene::create());
        let arena = GhostHuntArena::enter(&assets, &scenes).unwrap();
        let scn = arena.component.inner::<ScnScene>();
        let spawn = scn.nav().role_grid_position(0, ROUND_SPAWNS[0]).unwrap();
        let mut ghosts = [0, 1, 1].map(|kind| {
            arena
                .build_ghost(&assets, kind, format!("test ghost {kind}"), spawn)
                .unwrap()
        });
        let owners = ghosts
            .each_ref()
            .map(|ghost| RoleController::get_role_controller(ghost.entity.clone()).unwrap());
        let [_, first, second] = owners
            .each_ref()
            .map(|owner| owner.inner::<RoleController>());
        let radius_sum = ghosts[1].bind_radius + ghosts[2].bind_radius;
        assert!(radius_sum > 5.);
        let nav = scn.script_mutable_navigation().unwrap();
        let origin = scn.nav_min_coord(0);
        let (width, height) = scn.nav().get_map_size(0);
        let contact = |push_allowed| {
            (0..height as i32)
                .flat_map(|z| (0..width as i32).map(move |x| (x, z)))
                .find_map(|cell| {
                    let start = scn.nav().role_grid_position(0, cell)?;
                    let next = Vec3::new(start.x + 5., start.y, start.z);
                    let pushed = Vec3::new(next.x - 1.1 * radius_sum, start.y, start.z);
                    let is_walkable = |position| {
                        let (x, z) = GhostHuntArena::nav_cell(position, origin);
                        nav.cell(0, x, z)
                            .map(|point| point.walkable && point.clearance >= 2)
                    };
                    (is_walkable(start) == Some(true)
                        && is_walkable(next) == Some(true)
                        && is_walkable(pushed) == Some(push_allowed))
                    .then_some((start, next, pushed))
                })
                .unwrap()
        };
        let (start, next, pushed) = contact(true);
        let (wall_start, wall_next, _) = contact(false);
        drop(nav);
        let aim_at = |position: Vec3| {
            let mut camera = arena.scene.camera_mut();
            camera.set_orthographic(800.);
            camera
                .transform_mut()
                .set_position(&Vec3::add(&position, &Vec3::new(0., 0., 400.)))
                .look_at(&position);
        };
        aim_at(start);
        let boss_position = Vec3::new(start.x + 2., start.y, start.z);
        ghosts[0]
            .entity
            .transform()
            .borrow_mut()
            .set_position(&boss_position);
        for (recovery, pushes) in [
            (GhostRecovery::None, true),
            (GhostRecovery::Clamped(1.), true),
            (GhostRecovery::FadeOut(0.5), true),
            (GhostRecovery::Hidden(1.), false),
            (GhostRecovery::FadeIn(0.5), true),
        ] {
            ghosts[2].recovery = recovery;
            first.place_overlap_position(start);
            second.place_overlap_position(next);
            GhostHuntArena::separate_ghosts(scn, &ghosts);
            let expected = if pushes { pushed } else { start };
            assert!((first.physical_position().x - expected.x).abs() < 0.001);
            assert_eq!(second.physical_position().x, next.x);
            assert_eq!(
                ghosts[0].entity.transform().borrow().position().x,
                boss_position.x
            );
        }
        aim_at(wall_start);
        first.place_overlap_position(wall_start);
        second.place_overlap_position(wall_next);
        GhostHuntArena::separate_ghosts(scn, &ghosts);
        GhostHuntArena::separate_ghosts(scn, &ghosts);
        assert_eq!(first.physical_position().x, wall_start.x);

        scn.set_role_overlap_waiting(true);
        aim_at(Vec3::add(&start, &Vec3::new(2000., 0., 0.)));
        first.place_overlap_position(start);
        second.place_overlap_position(next);
        GhostHuntArena::separate_ghosts(scn, &ghosts);
        scn.set_role_overlap_waiting(false);
        GhostHuntArena::separate_ghosts(scn, &ghosts);
        assert_eq!(first.physical_position().x, start.x);
        aim_at(start);
        GhostHuntArena::separate_ghosts(scn, &ghosts);
        assert_eq!(first.physical_position().x, start.x);
        GhostHuntArena::separate_ghosts(scn, &ghosts);
        assert!((first.physical_position().x - pushed.x).abs() < 0.001);
    }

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
        let (_, setup_map) = arena.minimap_view();
        assert!(setup_map.reveal_all && setup_map.target.is_none());
        arena.pan_setup(Vec3::new(1., 0., 0.), 0.1);
        let (_, panned_map) = arena.minimap_view();
        assert!((panned_map.center.x - setup_map.center.x - 32.5).abs() < 0.001);
        assert!(panned_map.facing[0] > 0. && panned_map.facing[1] == 0.);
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
        let boss = arena.round.as_ref().unwrap().ghosts[0].entity.clone();
        let (_, round_map) = arena.minimap_view();
        assert!(
            Vec3::sub(&round_map.center, &player.transform().borrow().position()).norm() < 0.001
        );
        assert!(
            Vec3::sub(
                &round_map.target.unwrap(),
                &boss.transform().borrow().position()
            )
            .norm()
                < 0.001
        );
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
            let mut expected = scn.nav().role_grid_position(0, cell).unwrap();
            expected.y += 1.;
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
            assert!(arena.data.switches.iter().all(|anchor| {
                Vec3::sub(&position, &anchor.position).norm() >= arena.data.spawn_exclusion_radius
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
            let owner = RoleController::get_role_controller(ordinary.clone()).unwrap();
            let position = owner.inner::<RoleController>().physical_position();
            assert!(
                round
                    .eligible_spawns
                    .iter()
                    .any(|spawn| Vec3::sub(spawn, &position).norm() == 0.)
            );
        }
        assert!(arena.take_trap_cues().is_empty());
        arena.update_ghosts(0.25);
        assert!(arena.take_trap_cues().is_empty());
        arena.update_ghosts(0.15);
        assert!(matches!(
            arena.round.as_ref().unwrap().ghosts[1].recovery,
            GhostRecovery::None
        ));
        assert_eq!(arena.take_trap_cues(), ["wd037"]);
        arena.update_ghosts(0.01);
        assert!(arena.take_trap_cues().is_empty());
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
            arena.nav_cell_at_screen([800., 600.], [400., 300.]),
            Some(floor_cells[0])
        );
        let mut persistent = PersistentState::new("ghost-hunt-test".into());
        assert!(!arena.place_trap(&assets, &mut persistent, floor_cells[0], FLOOR_TRAP, 0));
        persistent.add_money(19_200);
        assert!(!arena.place_trap(&assets, &mut persistent, (-1, -1), FLOOR_TRAP, 0));
        for &cell in &floor_cells {
            assert!(arena.place_trap(&assets, &mut persistent, cell, FLOOR_TRAP, 0));
            assert!(!arena.place_trap(&assets, &mut persistent, cell, FLOOR_TRAP, 0));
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
            assert_eq!(arena.update_traps(0.01), index == 23);
            assert_eq!(arena.boss_health(), Some(360 - 15 * (index as i32 + 1)));
            assert!(!arena.update_traps(0.01));
        }
        assert!(arena.result() == Some(GhostHuntResult::Won));
        assert!(!arena.acknowledge_result(&mut persistent, &assets.stats_data()));
        assert_eq!(arena.earnings().unwrap().payout, 58_800);
        assert_eq!(persistent.money(), 58_800);
        assert!(!arena.acknowledge_result(&mut persistent, &assets.stats_data()));
        arena.next_round();
        assert_eq!(arena.level(), 2);
        assert!(arena.traps.is_empty());
        arena.start(assets.clone()).unwrap();
        assert_eq!(arena.round_counters(), Some((240, 100)));
        assert_eq!(arena.round.as_ref().unwrap().ghosts.len(), 9);
        {
            let round = arena.round.as_mut().unwrap();
            round
                .tools
                .role
                .transform()
                .borrow_mut()
                .set_position(&corridor);
            for ghost in &round.ghosts {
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
                .set_position(&corridor);
            round.ghosts[1]
                .entity
                .transform()
                .borrow_mut()
                .set_position(&midway);
        }
        assert!(
            arena.place_curse(&assets),
            "cannot load the shipped curse model"
        );
        assert_eq!(arena.round_counters(), Some((240, 99)));
        let east = Vec3::new(1., 0., 0.);
        let far =
            GhostHuntArena::nav_step(arena.component.inner::<ScnScene>(), corridor, east, 80.);
        player.transform().borrow_mut().set_position(&far);
        arena.update_ghosts(0.01);
        {
            let round = arena.round.as_ref().unwrap();
            assert!(!round.ghosts[0].engaging_bait);
            assert!(round.ghosts[1].engaging_bait);
            assert!(round.ghosts[1].entity.transform().borrow().position().x < midway.x);
            round.ghosts[1]
                .entity
                .transform()
                .borrow_mut()
                .set_position(&corridor);
        }
        arena.update_ghosts(0.01);
        {
            let round = arena.round.as_mut().unwrap();
            assert!(round.bait.is_empty());
            assert!(matches!(
                round.ghosts[1].recovery,
                GhostRecovery::FadeOut(_)
            ));
            round.health = 1;
        }
        assert!(!arena.place_curse(&assets));
        assert_eq!(arena.round_counters(), Some((240, 1)));
        for ghost in &arena.round.as_ref().unwrap().ghosts {
            ghost
                .entity
                .transform()
                .borrow_mut()
                .set_position(&Vec3::new(0., 100_000., 0.));
        }
        let aim_cell =
            GhostHuntArena::nav_cell(midway, arena.component.inner::<ScnScene>().nav_min_coord(0));
        arena.toggle_throw_aim(PAPER_TOOL);
        assert!(!arena.throw_tool(&assets, &mut bag, aim_cell));
        bag.add_stack(PAPER_TOOL, 1);
        assert!(!arena.throw_tool(&assets, &mut bag, (-1, -1)));
        assert_eq!(bag.quantity(PAPER_TOOL), 1);
        assert!(arena.throw_tool(&assets, &mut bag, aim_cell));
        assert_eq!(bag.quantity(PAPER_TOOL), 0);
        let round = arena.round.as_ref().unwrap();
        assert!(round.bait.is_empty());
        let duration = round
            .pending_throw
            .as_ref()
            .unwrap()
            .mesh
            .inner::<AnimatedMeshComponent>()
            .morph_animation_length()
            .unwrap();
        let mut elapsed = 0.;
        let stopped = Vec3::new(0., 0., 0.);
        arena.update_player(stopped, 0.);
        assert!(arena.round.as_ref().unwrap().bait.is_empty());
        while elapsed < duration && arena.round.as_ref().unwrap().pending_throw.is_some() {
            arena.scene.update(0.01);
            arena.update_player(stopped, 0.01);
            elapsed += 0.01;
        }
        assert!(
            elapsed < duration,
            "shipped z10 did not release paper on work"
        );
        let round = arena.round.as_mut().unwrap();
        assert_eq!(round.bait.len(), 1);
        assert!(round.bait[0].flight.is_some());
        let in_flight = round.bait[0].entity.transform().borrow().position();
        round.ghosts[1].recovery = GhostRecovery::None;
        round.ghosts[1]
            .entity
            .transform()
            .borrow_mut()
            .set_position(&in_flight);
        arena.update_ghosts(0.01);
        assert!(!arena.round.as_ref().unwrap().ghosts[1].engaging_bait);
        arena.round.as_ref().unwrap().ghosts[1]
            .entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(0., 100_000., 0.));
        arena.update_ghosts(1.);
        let round = arena.round.as_mut().unwrap();
        assert!(round.bait[0].flight.is_none());
        let bait = round.bait[0].entity.transform().borrow().position();
        round.ghosts[1].recovery = GhostRecovery::None;
        round.ghosts[1]
            .entity
            .transform()
            .borrow_mut()
            .set_position(&bait);
        arena.update_ghosts(0.01);
        let round = arena.round.as_ref().unwrap();
        assert!(round.bait.is_empty());
        assert!(matches!(round.ghosts[1].recovery, GhostRecovery::None));
        assert_eq!(arena.round_counters(), Some((240, 1)));

        bag.add_stack(PAPER_TOOL, 2);
        arena.toggle_throw_aim(PAPER_TOOL);
        assert!(arena.throw_tool(&assets, &mut bag, aim_cell));
        let round = arena.round.as_ref().unwrap();
        let player = RoleController::get_role_controller(round.tools.role.clone()).unwrap();
        player.inner::<RoleController>().idle();
        arena.update_player(stopped, 0.);
        arena.update_player(stopped, 0.);
        let round = arena.round.as_ref().unwrap();
        assert_eq!(round.bait.len(), 1);
        let paper_name = round.bait[0].entity.name();
        round.ghosts[1]
            .entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(0., 100_000., 0.));
        arena.update_ghosts(1.);
        arena.update_ghosts(15.);
        assert_eq!(arena.round.as_ref().unwrap().bait.len(), 1);
        assert!(
            arena
                .scene
                .entities()
                .iter()
                .any(|e| e.name() == paper_name)
        );
        arena.round.as_mut().unwrap().health = 3;
        assert!(arena.place_curse(&assets));
        let lifespan = arena.round.as_ref().unwrap().bait[1].seconds_left.unwrap();
        assert!((5. ..=14.).contains(&lifespan));
        arena.update_ghosts(lifespan);
        assert_eq!(arena.round.as_ref().unwrap().bait.len(), 2);
        arena.update_ghosts(0.01);
        assert_eq!(arena.round.as_ref().unwrap().bait.len(), 1);
        assert_eq!(arena.round.as_ref().unwrap().bait[0].item, PAPER_TOOL);

        arena.round.as_mut().unwrap().health = 2;
        assert!(arena.place_curse(&assets));
        let curse_name = arena.round.as_ref().unwrap().bait[0].entity.name();
        arena.toggle_throw_aim(PAPER_TOOL);
        assert!(arena.throw_tool(&assets, &mut bag, aim_cell));
        for _ in 0..240 {
            arena.tick_countdown(1.);
        }
        assert!(arena.round.as_ref().unwrap().pending_throw.is_none());
        arena.retry();
        assert!(
            !arena
                .scene
                .entities()
                .iter()
                .any(|e| e.name() == curse_name)
        );
        assert!(arena.place_trap(&assets, &mut persistent, (72, 7), FLOOR_TRAP, 0));
        assert_eq!(persistent.money(), 58_000);
        arena.refund_setup(&mut persistent);
        arena.refund_setup(&mut persistent);
        assert_eq!(persistent.money(), 58_800);
        for (index, (ordinary, seconds)) in ROUNDS.into_iter().enumerate().skip(1) {
            assert_eq!(arena.level(), index + 1);
            assert!(arena.traps.is_empty());
            let before = persistent.money();
            assert!(arena.place_trap(&assets, &mut persistent, (72, 7), FLOOR_TRAP, 0));
            arena.start(assets.clone()).unwrap();
            assert_eq!(arena.round_counters(), Some((seconds, 100)));
            let round = arena.round.as_mut().unwrap();
            assert_eq!(round.ghosts.len(), ordinary + 1);
            for ghost in &round.ghosts[1..] {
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
                .set_position(&arena.traps[0].base);
            round.boss_health = 15;
            assert!(arena.update_traps(0.01));
            assert!(!arena.update_traps(0.01));
            let reward = 36_000 - 800 + seconds as i32 * 40 + ordinary as i32 * 5_000;
            assert!(!arena.acknowledge_result(&mut persistent, &assets.stats_data()));
            assert_eq!(arena.earnings().unwrap().payout, reward);
            assert_eq!(persistent.money(), before - 800 + reward);
            assert!(!arena.next_round_available());
            assert!(!arena.acknowledge_result(&mut persistent, &assets.stats_data()));
            assert_eq!(persistent.money(), before - 800 + reward);
            assert_eq!(arena.next_round_available(), index + 1 < ROUNDS.len());
            arena.next_round();
        }
        assert_eq!(arena.level(), 5);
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
        assert_eq!(data.switches.len(), 8);
        assert_eq!(data.switches[0].target, (86, 58));
        assert_eq!(data.switches[1].target, (151, 236));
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
