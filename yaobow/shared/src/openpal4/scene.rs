use std::{
    cell::{Cell, RefCell, RefMut},
    collections::{BTreeMap, HashMap, HashSet},
    rc::{Rc, Weak},
};

use crate::compat::rw::deferred::RwDeferredEntityExt;
use crosscom::ComRc;
use fileformats::npc::NpcInfoFile;
use fileformats::pal4::{
    evf::{EvfEvent, EvfFile},
    gob::{GobCommonProperties, GobFixedProperty, GobObjectType, GobProperty},
};
use radiance::{
    audio::{AudioSourceState, Codec},
    comdef::{
        IArmatureComponent, IArmatureComponentExt, IAudioSourceComponent, IComponent, IEntity,
        IEntityExt, IScene, ISceneExt, IStaticMeshComponent,
    },
    components::audio::{AudioNodeConfig, AudioSourceComponent, PlaybackMode},
    components::collision::{CollisionWorldComponent, TriggerVolumeComponent},
    input::InputEngine,
    math::{Mat44, Transform, Vec3},
    rendering::GradientYMaterialDef,
    scene::{CoreEntity, CoreScene, wrap_scene_camera},
};

use crate::compat::rw::animation::RenderWareArmatureExt;
use radiance_scripting::services::InputService;

use crate::scripting::angelscript::ScriptModule;

use super::{
    actor::{
        IPal4ActorAnimationControllerExt, Pal4ActorAnimation, Pal4ActorAnimationConfig,
        Pal4ActorAnimationController,
    },
    asset_loader::{self, AssetLoader},
    camera_collision::CameraCollision,
    combat::{
        EncounterMonster,
        battle::MAX_ENEMIES,
        eft_player::{EftCameraPose, EftCombatPlayer, THUNDER_PASS, parse_hef_strip_system},
        presentation::{find_eft_socket, find_named_child, load_weapon_entity, weapon_blade_pairs},
    },
    comdef::{
        IPal4ActorAnimationController, IPal4ActorController, IPal4GameContext,
        IPal4ObjectComponent, IPal4ScriptFactory,
    },
    game_context::{MovementEvfKind, Pal4GameContext},
    npc_behavior::{self, Pedestrian},
    npc_navigation::{NpcFloor, NpcRoute, RouteUpdate},
    object_component::Pal4ObjectComponent,
    obstacle::{ObjectObstacle, ObstacleLaunch},
    party_controller::Pal4PartyController,
    random::Pal4CrtRandom,
    session::Pal4Session,
};

/// Engine entity tags for PAL4 scene roles. Entities are tagged at
/// load time so `Pal4Scene` can rediscover them through the generic
/// `ISceneExt` tag queries instead of keeping a parallel handle `Vec`.
pub(crate) const TAG_NPC: &str = "pal4_npc";

struct FieldShadowDisabled;
pub(crate) const TAG_MONSTER: &str = "pal4_monster";
pub(crate) const TAG_OBJECT: &str = "pal4_object";
pub(crate) const TAG_FLOOR: &str = "pal4_floor";
pub(crate) const TAG_WALL: &str = "pal4_wall";
pub(crate) const TAG_BSP: &str = "pal4_bsp";

/// Factory abstraction supplied by the runtime (yaobow) at PAL4 boot:
/// the script app's `IPal4ScriptFactory` COM interface (the
/// yaobow `app.p7` struct conforms to it), which `shared` calls
/// straight through the COM vtable. Mints a single party-wide
/// `IPal4ActorController` covering all four party-member entities +
/// animation handles plus the shared engine surface; the runtime
/// attaches the returned component to a synthetic "party root" entity
/// that parents the four players, so a single controller drives the
/// active leader each frame. Editor previews pass `None` and the scene
/// loads without any per-player controller component attached.
pub enum Player {
    YunTianhe,
    HanLingsha,
    LiuMengli,
    MurongZiying,
}

impl Player {
    pub fn name(&self) -> &str {
        match self {
            Player::YunTianhe => "YunTianhe",
            Player::HanLingsha => "HanLingsha",
            Player::LiuMengli => "LiuMengli",
            Player::MurongZiying => "MurongZiying",
        }
    }

    pub fn actor_name(&self) -> &str {
        match self {
            Player::YunTianhe => "101",
            Player::HanLingsha => "103",
            Player::LiuMengli => "106",
            Player::MurongZiying => "105",
        }
    }

    fn costume_model(&self, alternate: bool) -> &str {
        match (self, alternate) {
            (Player::YunTianhe, true) => "102",
            (Player::HanLingsha, true) => "104",
            (Player::LiuMengli, true) => "107",
            _ => self.actor_name(),
        }
    }
}

/// Field monster AI state (`[soMonster + 0x6e0]` in `pal4_dump.exe`):
/// - `Idle` (`0`): not pursuing or returning
/// - `Chasing` (`1`): actively pursuing the party leader (eligible for chain battles, `0x43406f`)
/// - `Returning` (`2`): walking back to the pursuit anchor (`0x433bff`)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldMonsterAiState {
    Idle,
    Chasing,
    Returning,
}

/// Checks whether a nearby field monster joins a triggered encounter's chain
/// battle (`连战`), matching `pal4_dump.exe` `0x434020..0x4341e0`:
/// - must be script-visible, alive, non-scripted, off flee cooldown, and
///   have at least one combat monster ID;
/// - must currently be in `FieldMonsterAiState::Chasing` (`[soMonster + 0x6e0] == 1`
///   at `0x43406f..0x434078`; idle and returning monsters are excluded);
/// - must be within the pursued party member's diameter vertically and within
///   `chain_radius` horizontally of `primary_pos`.
#[allow(clippy::too_many_arguments)]
fn can_join_chain_battle(
    ai_state: FieldMonsterAiState,
    visible: bool,
    defeated: bool,
    has_script_func: bool,
    flee_cooldown_sec: f32,
    has_monsters: bool,
    primary_pos: Vec3,
    other_pos: Vec3,
    chain_radius: f32,
    target_diameter: f32,
) -> bool {
    if ai_state != FieldMonsterAiState::Chasing
        || !visible
        || defeated
        || has_script_func
        || flee_cooldown_sec > 0.0
        || !has_monsters
    {
        return false;
    }
    (other_pos.y - primary_pos.y).abs() <= target_diameter
        && super::native_math::vector_length(Vec3::new(
            other_pos.x - primary_pos.x,
            0.,
            other_pos.z - primary_pos.z,
        )) <= chain_radius
}

fn pack_alert_in_range(
    source_pos: Vec3,
    other_pos: Vec3,
    propagation_radius: f32,
    leader_diameter: f32,
) -> bool {
    let offset = Vec3::sub(&other_pos, &source_pos);
    offset.y.abs() < 2. * leader_diameter
        && super::native_math::vector_length(Vec3::new(offset.x, 0., offset.z))
            <= propagation_radius
}

fn alert_wall_clear(collision: &CollisionWorldComponent, source: Vec3, target: Vec3) -> bool {
    !collision
        .static_colliders()
        .cast_ray(&source, &Vec3::sub(&target, &source))
        .is_some_and(|fraction| fraction <= 1.)
}

fn attach_monster_movement_collision(game: &Pal4GameContext, monster: &FieldMonster) {
    // Mixed callback/battle records need the native callback/battle handoff.
    let supported = match (&monster.contact_script, monster.monster_ids.is_empty()) {
        (Some(_), true) | (None, false) => true,
        _ => false,
    };
    if !monster.script_visible
        || monster.defeated
        || !supported
        || game.has_monster_collision(&monster.entity)
    {
        return;
    }
    let Some(controller) = actor_animation_controller(&monster.entity) else {
        return;
    };
    let (model, loader) = controller
        .inner::<Pal4ActorAnimationController>()
        .model_asset();
    match loader.load_actor_collision_atomics(&monster.entity, model) {
        Ok(atomics) => {
            game.attach_monster_collision(&monster.entity, atomics, !monster.monster_ids.is_empty())
        }
        Err(error) => log::warn!("PAL4 monster {:?} collision: {error:#}", monster.name),
    }
}

/// Runtime state for one PAL4 field monster spawned from `mstInfo.mst`.
pub struct FieldMonster {
    pub name: String,
    pub entity: ComRc<IEntity>,
    /// Retail's named actor admission flag, independent of render visibility.
    pub(super) script_visible: bool,
    pub home_position: Vec3,
    pub alert_radius: f32,
    pub alert_propagation_radius: f32,
    /// Chain-battle (`连战`) horizontal pull radius (`mstInfo.mst` `+0x3c`,
    /// `pal4_dump.exe` `0x434188`).
    pub chain_radius: f32,
    /// True when `AAB_MST_ESSBEH_script_func` is non-empty; native `0x43408f`
    /// excludes scripted monsters from being pulled into chain battles.
    pub(super) contact_script: Option<String>,
    pub max_pursuit_speed: f32,
    pub monster_ids: Vec<i32>,
    /// Authored 0-based formation slots (`AAB_MST_ESSBEH_combat_pos_i`).
    pub monster_slots: Vec<Option<usize>>,
    pub facing_rad: f32,
    pub(super) navigation: FieldMonsterNavigation,
    pub ai_state: FieldMonsterAiState,
    pub pursuit_suppressed: bool,
    pub defeated: bool,
    pub flee_cooldown_sec: f32,
    pub(super) skill_state: FieldMonsterSkillState,
}

const SNARE_ROLE: usize = 0;
const SNARE_COST: i32 = 15;
const SNARE_RADIUS: f32 = 40.;
const SNARE_DURATION: f64 = 5.;
const TREASURE_ROLE: usize = 1;
const ORE_ROLE: usize = 3;
const REVEAL_COST: i32 = 5;
const ENTHRALL_ROLE: usize = 2;
const ENTHRALL_COST: i32 = 20;
const FIELD_SKILL_LIFETIME: f32 = 10.;
const ENTHRALL_RADIUS: f32 = 150.;

struct FieldSkillRecord {
    role: usize,
    origin: Vec3,
    elapsed: f32,
    consumed: bool,
    effect_tag: Option<String>,
    snare_model: Option<ComRc<IEntity>>,
}

const SNARE_MODEL_FOLDER: &str = "gamedata/PALObject/OM05/";
const SNARE_MODEL_STEM: &str = "OM05";
const SNARE_FADE_SECONDS: f32 = 1.;

struct RetiringSnare {
    entity: ComRc<IEntity>,
    color: Option<super::object_blend::Model>,
    elapsed: f32,
}

impl RetiringSnare {
    fn new(entity: ComRc<IEntity>) -> Self {
        if let Some(armature) = object_armature(&entity) {
            armature.pause();
        }
        let color = super::object_blend::Model::new_clump(&entity);
        if color.is_none() {
            log::warn!("PAL4 field snare: model does not support clump color overrides");
        }
        Self {
            entity,
            color,
            elapsed: 0.,
        }
    }

    fn advance(&mut self, delta: f32, scene: &ComRc<IScene>) -> bool {
        let elapsed = f64::from(self.elapsed) + f64::from(delta);
        let finished = elapsed >= f64::from(SNARE_FADE_SECONDS);
        self.elapsed = (elapsed as f32).min(SNARE_FADE_SECONDS);
        let ratio = self.elapsed / SNARE_FADE_SECONDS;
        let value = ((1. - f64::from(ratio)) * 255. + 0.5) as u8;
        if let Some(color) = &self.color
            && !color.set_color(Some([value; 4]))
        {
            log::warn!("PAL4 field snare: failed to set retirement color");
            self.color = None;
        }
        if finished {
            scene.remove_entity(&self.entity);
            return false;
        }
        true
    }
}

impl FieldSkillRecord {
    fn drain_effect(&self, player: Option<&mut EftCombatPlayer>) {
        if let (Some(tag), Some(player)) = (&self.effect_tag, player) {
            player.drain_tag(tag);
        }
    }
}
#[derive(Debug, Default, PartialEq)]
pub(super) enum FieldMonsterSkillState {
    #[default]
    Normal,
    Snared {
        elapsed: f32,
    },
    Enthralled,
}

fn scan_field_skill_contact(
    records: &mut [FieldSkillRecord],
    position: Vec3,
    monster: &mut FieldMonster,
) {
    // Native 0x5215b0 scans active records in insertion order.
    for record in records.iter_mut().filter(|record| !record.consumed) {
        let distance = || super::native_math::vector_length(Vec3::sub(&record.origin, &position));
        match record.role {
            SNARE_ROLE if distance() <= SNARE_RADIUS => {
                record.consumed = true;
                monster.skill_state = FieldMonsterSkillState::Snared { elapsed: 0. };
                monster.navigation.route = None;
                Pal4Scene::start_monster_idle(&monster.entity, false);
            }
            ENTHRALL_ROLE if distance() <= ENTHRALL_RADIUS => {
                monster.skill_state = FieldMonsterSkillState::Enthralled;
            }
            TREASURE_ROLE | ORE_ROLE => monster.skill_state = FieldMonsterSkillState::Normal,
            _ => {}
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum FieldReveal {
    Ore,
    Treasure,
}

impl FieldReveal {
    fn for_role(role: usize) -> Option<Self> {
        match role {
            TREASURE_ROLE => Some(Self::Treasure),
            ORE_ROLE => Some(Self::Ore),
            _ => None,
        }
    }

    pub(super) fn group(self) -> u32 {
        match self {
            Self::Ore => 2,
            Self::Treasure => 3,
        }
    }

    fn marker(self) -> i32 {
        match self {
            Self::Ore => 1,
            Self::Treasure => 4,
        }
    }
}

type FieldMinimapIcons = BTreeMap<u32, BTreeMap<Vec<u8>, (f32, f32)>>;
pub(super) type AuthoredMinimapIcons = BTreeMap<Vec<u8>, (&'static str, (f32, f32))>;

fn authored_minimap_sprite(marker: i32) -> Option<&'static str> {
    Some(match marker {
        2 => "Grocer.PNG",
        3 => "Entry.PNG",
        5 => "Drugstore.png",
        6 => "Forger.png",
        7 => "Inn.png",
        8 => "Remind.png",
        9 => "Restaurant.png",
        10 => "SaveSpot.png",
        _ => return None,
    })
}

const FIELD_MONSTER_REPATH_SEC: f32 = 1.;
const FIELD_MONSTER_RETURN_DISTANCE: f32 = 0.05;
const FIELD_MONSTER_PURSUIT_LIMIT: f32 = 1000.;

fn pursuit_distance_xz(position: Vec3, anchor: Vec3) -> f32 {
    super::native_math::vector_length(Vec3::new(position.x - anchor.x, 0., position.z - anchor.z))
}

#[derive(Default)]
pub(super) struct FieldMonsterNavigation {
    radius: Option<f32>,
    local_center: Option<Vec3>,
    target_slot: Option<usize>,
    anchor: Option<Vec3>,
    route: Option<NpcRoute>,
    repath_elapsed: f32,
    chase_elapsed: f32,
    return_elapsed: f32,
    return_route_attempted: bool,
    authored_pose: Option<(Mat44, f32)>,
    contact_fade: Option<MonsterContactFade>,
}

struct MonsterContactFade {
    color: Option<super::object_blend::Model>,
    elapsed: f32,
}

impl MonsterContactFade {
    fn advance(&mut self, delta_sec: f32) -> bool {
        const DURATION: f32 = 2.;
        let elapsed = f64::from(self.elapsed) + f64::from(delta_sec);
        self.elapsed = (elapsed as f32).min(DURATION);
        let ratio = self.elapsed / DURATION;
        let value = ((1. - f64::from(ratio)) * 255. + 0.5) as u8;
        if let Some(color) = &self.color
            && !color.set_color(Some([value; 4]))
        {
            log::warn!("PAL4 monster: failed to set contact retirement color");
            self.color = None;
        }
        elapsed > f64::from(DURATION)
    }
}

impl FieldMonster {
    fn retire_on_script_contact(&mut self, game: &Pal4GameContext) -> bool {
        let Some(function) = self.contact_script.as_deref() else {
            return false;
        };
        if self.navigation.contact_fade.is_some() {
            return false;
        }
        game.queue_movement_event(function);
        game.detach_monster_collision(&self.entity);
        self.script_visible = false;
        self.navigation.contact_fade = Some(MonsterContactFade {
            color: super::object_blend::Model::new_clump(&self.entity),
            elapsed: 0.,
        });
        true
    }

    fn alert_center(&self, position: Vec3) -> Vec3 {
        self.navigation.local_center.map_or(position, |center| {
            super::effect_particles::transform_point(
                self.entity.transform().borrow().matrix(),
                center,
            )
        })
    }

    fn is_snared(&self) -> bool {
        matches!(self.skill_state, FieldMonsterSkillState::Snared { .. })
    }

    fn set_ai_state(&mut self, state: FieldMonsterAiState) {
        if self.ai_state != state {
            if self.ai_state == FieldMonsterAiState::Idle && state == FieldMonsterAiState::Chasing {
                self.navigation.anchor = Some(self.entity.transform().borrow().position());
            } else if state == FieldMonsterAiState::Idle {
                self.navigation.anchor = None;
                self.navigation.chase_elapsed = 0.;
                self.navigation.return_elapsed = 0.;
            }
            if state != FieldMonsterAiState::Chasing {
                self.navigation.target_slot = None;
            }
            self.navigation.route = None;
            self.navigation.repath_elapsed = FIELD_MONSTER_REPATH_SEC;
            self.navigation.return_route_attempted = false;
            self.ai_state = state;
        }
    }

    fn restore_authored_pose(&mut self) {
        if let Some((matrix, facing)) = self.navigation.authored_pose {
            self.entity.transform().borrow_mut().set_matrix(matrix);
            self.facing_rad = facing;
        }
    }

    fn advance_pursuit_clock(&mut self, delta_sec: f32) -> bool {
        match self.ai_state {
            FieldMonsterAiState::Idle => {}
            FieldMonsterAiState::Chasing => self.navigation.chase_elapsed += delta_sec,
            FieldMonsterAiState::Returning => {
                let elapsed = f64::from(self.navigation.return_elapsed) + f64::from(delta_sec);
                self.navigation.return_elapsed = elapsed as f32;
                if elapsed > 3. * f64::from(self.navigation.chase_elapsed) {
                    self.reset_failed_return();
                    return true;
                }
            }
        }
        false
    }

    fn reset_failed_return(&mut self) {
        self.restore_authored_pose();
        self.set_ai_state(FieldMonsterAiState::Idle);
        Pal4Scene::start_monster_idle(&self.entity, false);
    }

    fn settle_pursuit_return(&mut self) -> bool {
        if self.ai_state != FieldMonsterAiState::Returning {
            return false;
        }
        let anchor = self.navigation.anchor.unwrap_or(self.home_position);
        let current = self.entity.transform().borrow().position();
        if pursuit_distance_xz(current, anchor) <= FIELD_MONSTER_RETURN_DISTANCE {
            self.entity.transform().borrow_mut().set_position(&anchor);
            self.set_ai_state(FieldMonsterAiState::Idle);
            Pal4Scene::start_monster_idle(&self.entity, false);
            return true;
        }
        false
    }

    fn prepare_floor_route(
        &mut self,
        floor: &NpcFloor,
        radius: f32,
        delta_sec: f32,
        target_pos: Option<Vec3>,
    ) {
        if self.ai_state == FieldMonsterAiState::Chasing {
            if self.navigation.repath_elapsed >= FIELD_MONSTER_REPATH_SEC {
                self.navigation.repath_elapsed = 0.;
                self.request_chase_route(floor, radius, target_pos);
            } else {
                self.navigation.repath_elapsed += delta_sec;
            }
        }
        self.prepare_return_route(floor, radius);
    }

    fn request_chase_route(&mut self, floor: &NpcFloor, radius: f32, target_pos: Option<Vec3>) {
        let current = self.entity.transform().borrow().position();
        self.navigation.route = target_pos.and_then(|target| floor.route(current, target, radius));
        if self.navigation.route.is_none() {
            self.set_ai_state(FieldMonsterAiState::Returning);
        }
    }

    fn prepare_return_route(&mut self, floor: &NpcFloor, radius: f32) {
        if self.ai_state == FieldMonsterAiState::Returning
            && !self.navigation.return_route_attempted
        {
            self.navigation.return_route_attempted = true;
            let anchor = self.navigation.anchor.unwrap_or(self.home_position);
            if !floor.can_project(anchor) {
                return;
            }
            let current = self.entity.transform().borrow().position();
            self.navigation.route = floor.route(current, anchor, radius);
            if self.navigation.route.is_none() {
                log::debug!(
                    "PAL4 monster {:?}: no floor route back to {anchor:?}",
                    self.name
                );
                self.reset_failed_return();
            }
        }
    }

    fn advance_floor_route(
        &mut self,
        floor: &NpcFloor,
        game: Option<&Pal4GameContext>,
        delta_sec: f32,
    ) {
        let Some(route) = &mut self.navigation.route else {
            return;
        };
        match route.update(floor, self.max_pursuit_speed * delta_sec, |a, b| {
            game.is_none_or(|game| game.npc_bsp_clear(a, b))
        }) {
            RouteUpdate::Active => {}
            RouteUpdate::Moved { position, heading } => {
                self.facing_rad = heading.x.atan2(heading.z);
                let target = Vec3::new(position.x + heading.x, position.y, position.z + heading.z);
                self.entity
                    .transform()
                    .borrow_mut()
                    .set_position(&position)
                    .look_at(&target);
            }
            RouteUpdate::Finished => self.navigation.route = None,
        }
    }
}

/// Party contact padding (`party+0x24`), added to the monster's clump sphere radius.
const FIELD_MONSTER_CONTACT_PADDING: f32 = 18.;
const FAST_MODE_EFFECT_TAG: &str = "field-locomotion:flash";
const SCRIPT_WEATHER_TAG: &str = "field-weather";
const SCRIPT_WEATHER_EFFECTS: [&str; 10] = [
    "w_rain_S",
    "w_rain_L",
    "w_snow_S",
    "w_fog_S",
    "w_fog_M",
    "w_fog_L",
    "w_sandStorm",
    "w_snowStorm",
    "w_flower_rain",
    "w_fog_L3",
];

pub(super) fn actor_forward(matrix: &Mat44) -> Vec3 {
    Vec3::new(matrix[0][2], matrix[1][2], matrix[2][2])
}

/// Both movement contact handlers classify in the initiating actor's frame.
fn classify_field_encounter_advantage(
    other_pos: Vec3,
    other_forward: Option<Vec3>,
    initiator_pos: Vec3,
    initiator_forward: Vec3,
) -> super::combat::EncounterAdvantage {
    use super::combat::EncounterAdvantage;
    let Some(other_forward) = other_forward else {
        return EncounterAdvantage::Normal;
    };
    let dot = |a: Vec3, b: Vec3| {
        (f64::from(a.x) * f64::from(b.x)
            + f64::from(a.y) * f64::from(b.y)
            + f64::from(a.z) * f64::from(b.z)) as f32
    };
    let angle = super::native_math::acos_approx(dot(initiator_forward, other_forward));
    let angle = if initiator_forward.x < other_forward.x {
        f64::from(std::f32::consts::TAU) - angle
    } else {
        angle
    } * f64::from(57.295_78_f32);
    if !(angle < 45. || angle > 315.) {
        return EncounterAdvantage::Normal;
    }
    let offset = Vec3::sub(&other_pos, &initiator_pos);
    let length = super::native_math::vector_length(offset);
    let normalized = |axis| {
        ((f64::from(axis) / (f64::from(length) + f64::from(f32::EPSILON))) as f32).clamp(-1., 1.)
    };
    let toward_other = Vec3::new(
        normalized(offset.x),
        normalized(offset.y),
        normalized(offset.z),
    );
    if dot(initiator_forward, toward_other) > 0. {
        EncounterAdvantage::EnemyAmbush
    } else {
        EncounterAdvantage::PlayerSneak
    }
}

/// Field rows retain their requested formation until the combined encounter is placed.
fn encounter_monsters(group: &FieldMonster) -> impl Iterator<Item = EncounterMonster> + '_ {
    group.monster_ids.iter().enumerate().map(|(i, &id)| {
        let slot = group
            .monster_slots
            .get(i)
            .copied()
            .flatten()
            .unwrap_or(MAX_ENEMIES);
        EncounterMonster {
            monster_ab_state: i32::from(group.skill_state == FieldMonsterSkillState::Enthralled),
            ..EncounterMonster::new(id, slot)
        }
    })
}

pub(super) type PlayerEntities = Rc<RefCell<[ComRc<IEntity>; 4]>>;

pub struct Pal4Scene {
    pub(crate) scene: ComRc<IScene>,
    pub(super) sky_radius: Option<f32>,
    pub(crate) scene_name: String,
    pub(crate) block_name: String,
    players: PlayerEntities,
    party_root: Option<ComRc<IEntity>>,
    pub(crate) player_interaction_diameters: [f32; 4],
    pub(crate) events: Vec<EvfEvent>,
    placement_blockers: Vec<[Vec3; 3]>,
    hidden_projected_evfs: RefCell<HashSet<usize>>,
    pub(crate) module: Option<Rc<RefCell<ScriptModule>>>,
    /// Engine-owned `Pal4GameContext` CCW shared with the four
    /// scripted `Pal4ActorController` wrappers. `set_active_leader`
    /// writes through this so the actor controllers observe the new
    /// leader index via `IPal4GameContext::current_leader()`. `None`
    /// on the placeholder scene returned by `new_empty`.
    pub(crate) game_context: Option<ComRc<IPal4GameContext>>,
    pub(super) npc_floor: Option<Rc<NpcFloor>>,
    /// Single party-wide actor controller component attached to the
    /// synthetic party-root entity that parents the four players.
    /// `None` on the placeholder scene returned by `new_empty` and
    /// when no `actor_controller_factory` was installed.
    pub(crate) actor_controller: Option<ComRc<IPal4ActorController>>,
    npc_talk: HashMap<String, NpcTalk>,
    npc_authored_yaws: HashMap<String, f32>,
    npc_pedestrians: Vec<(ComRc<IEntity>, Pedestrian, f32)>,
    pub(crate) field_monsters: Vec<FieldMonster>,
    field_skill_records: Vec<FieldSkillRecord>,
    retiring_snares: Vec<RetiringSnare>,
    next_field_skill_effect: u64,
    signpost_layer: RefCell<Option<Rc<FieldSignpostLayer>>>,
    field_minimap_icons: FieldMinimapIcons,
    authored_minimap_icons: RefCell<AuthoredMinimapIcons>,
    field_pet: Option<super::field_pet::FieldPet>,
    pub(crate) platform_rider: Rc<RefCell<Option<super::platforms::PlatformRide>>>,
    pub(crate) world_gobs: WorldGobs,
    pub(super) waiting_for_arena_ready: bool,
    field_effects: RefCell<Option<Rc<FieldEffects>>>,
    field_weapons: RefCell<[Vec<FieldWeapon>; 4]>,
    gob_hands: RefCell<HashMap<(usize, bool), GobHand>>,
    effect_playback_seq: Rc<Cell<u64>>,
    applied_clip_distance: Cell<f32>,
}

pub(super) struct FieldCameraClip {
    far: f32,
}

impl Default for FieldCameraClip {
    fn default() -> Self {
        Self { far: 45000. }
    }
}

impl FieldCameraClip {
    pub(super) const NEAR: f32 = 5.;

    pub(super) fn project(&mut self, scene: &Pal4Scene) {
        if let Some(radius) = scene.sky_radius {
            self.far = 2. * radius;
        }
        scene
            .scene
            .camera_mut()
            .set_clip_planes(Self::NEAR, self.far);
    }
}

struct FieldWeapon {
    socket: ComRc<IEntity>,
    model: ComRc<IEntity>,
}

struct GobHand {
    prop: Option<ComRc<IEntity>>,
    socket: Option<ComRc<IEntity>>,
    ordered: Option<super::field_order::OrderedHeldClump>,
}

fn hand_effect_tag((actor, left): (usize, bool)) -> String {
    format!("hand:{actor:#x}:{left}")
}

const SIGNPOST_LIMIT: usize = 10;

struct FieldSignpostLayer {
    scene: ComRc<IScene>,
    effects: Rc<FieldEffects>,
}

pub(super) struct FieldSignpost {
    model: ComRc<IEntity>,
    position: Vec3,
    layer: Weak<FieldSignpostLayer>,
}

impl FieldSignpost {
    fn effect_tag(&self) -> String {
        format!("field-signpost:{:p}", self.model.ptr_value())
    }

    fn attach(&mut self, layer: &Rc<FieldSignpostLayer>, effect: Option<&str>) {
        if !self
            .layer
            .upgrade()
            .is_some_and(|old| Rc::ptr_eq(&old, layer))
        {
            self.detach();
            layer.scene.add_entity(self.model.clone());
            self.layer = Rc::downgrade(layer);
        }
        if let Some(effect) = effect {
            let tag = self.effect_tag();
            let mut player = layer.effects.player.borrow_mut();
            player.drain_tag(&tag);
            if !player.play_field_skill_effect(
                &tag,
                effect,
                self.position,
                &layer.scene,
                &layer.effects.loader,
            ) {
                log::warn!("Could not play PAL4 signpost EFT {effect:?}");
            }
        }
    }

    fn has_effect(&self) -> bool {
        self.layer
            .upgrade()
            .is_some_and(|layer| layer.effects.player.borrow().has_tag(&self.effect_tag()))
    }

    fn detach(&mut self) {
        if let Some(layer) = std::mem::take(&mut self.layer).upgrade() {
            layer
                .effects
                .player
                .borrow_mut()
                .drain_tag(&self.effect_tag());
            layer.scene.remove_entity(&self.model);
        }
    }
}

impl Drop for FieldSignpost {
    fn drop(&mut self) {
        self.detach();
    }
}

impl FieldWeapon {
    fn effect_tag(&self) -> String {
        format!("field-weapon:{:p}", self.model.ptr_value())
    }
}

pub(super) struct FieldEffects {
    pub(super) player: RefCell<EftCombatPlayer>,
    pub(super) loader: Rc<AssetLoader>,
}

impl FieldEffects {
    fn new(loader: &Rc<AssetLoader>, registration_sequence: Rc<Cell<u64>>) -> Rc<Self> {
        let mut player = EftCombatPlayer::new();
        player.use_asset_sounds(loader.clone(), loader.audio_engine());
        player.use_field_registration_sequence(registration_sequence);
        Rc::new(Self {
            player: RefCell::new(player),
            loader: loader.clone(),
        })
    }
}

impl Drop for FieldEffects {
    fn drop(&mut self) {
        self.player.get_mut().release_group();
    }
}

#[derive(Clone)]
pub(crate) enum WorldGob {
    Sound(ComRc<IEntity>, ComRc<IAudioSourceComponent>),
    Object(ComRc<IEntity>),
}

type WorldGobs = BTreeMap<(Vec<u8>, usize), WorldGob>;

struct NpcTalk {
    function: String,
    enabled: bool,
    radius: f32,
}

fn gob_name_key(name: &fileformats::utils::SizedString) -> &[u8] {
    name.data()
        .split(|&byte| byte == 0)
        .next()
        .unwrap_or_default()
}

fn gob_interaction_distance(dx: f32, dz: f32) -> f32 {
    super::native_math::vector_length(Vec3::new(dx, 0., dz))
}

pub(super) fn gob_interaction_height_contains(
    player_y: f32,
    tolerance: f32,
    object_y: f32,
) -> bool {
    let (player_y, tolerance, object_y) = (
        f64::from(player_y),
        f64::from(tolerance),
        f64::from(object_y),
    );
    object_y > player_y - tolerance && object_y < player_y + tolerance
}

pub(crate) enum SceneInteraction {
    Quake(ComRc<IEntity>),
    ItemActivation(ComRc<IEntity>),
    Traversal(ComRc<IEntity>),
    Camera(ComRc<IEntity>),
    FieldSave,
    NpcWithoutCallback,
    EvfWithoutCallback,
    Script(String),
    GenericExamine(ComRc<IEntity>, String),
    TasklessObstacleExamine(ComRc<IEntity>),
    Reward(ComRc<IEntity>),
    Switch(ComRc<IEntity>),
}

pub(crate) fn continuous_rotation_speed(
    entry: &fileformats::pal4::gob::GobEntry,
    kind: u32,
) -> Option<f32> {
    use fileformats::pal4::gob::{GobGomTaskProperty as Task, GobMachineProperty as Machine};
    let integer = |name, default| {
        entry
            .get_property(name)
            .or_else(|| entry.get_parameter(name))
            .and_then(GobProperty::value_i32)
            .unwrap_or(default)
    };
    if kind != GobObjectType::MACHINE
        || !entry.research_function.to_string().ok()?.is_empty()
        || integer(Machine::AUTO_TOUCH, 0) != 1
        || integer(Machine::REPEAT, 0) != 1
        || integer(GobFixedProperty::RESEARCH_NUM, 0) != -1
        || integer(GobFixedProperty::STORE, 0) != 0
        || entry.rotation[0] != 0.
        || entry.rotation[2] != 0.
    {
        return None;
    }
    let mut tasks = Vec::new();
    for property in &entry.parameters {
        if let GobProperty::GobPropertyObjectArray(array) = property {
            if property.name() == Machine::CONDITION {
                if array.0.iter().any(|condition| {
                    condition
                        .get_property(Machine::PROPID)
                        .and_then(GobProperty::value_i32)
                        .is_some_and(|id| id > 0)
                }) {
                    return None;
                }
            } else if property.name().starts_with(Machine::TASK_LIST_PREFIX) {
                tasks.extend(&array.0);
            }
        }
    }
    let [task] = tasks.as_slice() else {
        return None;
    };
    let int = |name| task.get_property(name).and_then(GobProperty::value_i32);
    let float = |name| task.get_property(name).and_then(GobProperty::value_f32);
    if int(Task::TYPE) != Some(18)
        || int(Task::WAIT_MODE) != Some(1)
        || float(Task::WAIT_TIME) != Some(0.)
        || !float(Task::EXPT_TIME).is_some_and(|duration| duration.is_finite() && duration > 0.)
        || [Task::EVEN_ROTATE_EFFECT_NAME, Task::EVEN_ROTATE_SOUND_NAME]
            .iter()
            .any(|name| task.get_property(name).and_then(GobProperty::value_string) != Some(""))
    {
        return None;
    }
    float(Task::EVEN_ROTATE_SPEED_Y).filter(|speed| speed.is_finite())
}

#[derive(Default)]
struct SoundReplay {
    armed: bool,
    elapsed: f32,
    interval: f32,
}

impl SoundReplay {
    fn advance(
        &mut self,
        delta: f32,
        in_range: bool,
        playing: bool,
        bounds: (f32, f32),
        random: &Pal4CrtRandom,
    ) -> bool {
        self.armed |= !playing;
        if !self.armed || !in_range {
            return false;
        }
        let elapsed = f64::from(self.elapsed) + f64::from(delta);
        self.elapsed = elapsed as f32;
        if elapsed < f64::from(self.interval) {
            return false;
        }
        self.elapsed = 0.0;
        self.interval = random.tick_seeded_range(bounds.0, bounds.1);
        self.armed = false;
        !playing
    }
}

const SHOW_TRIGGER_POINT: bool = false;

/// Interaction radius (world units, XZ) for NPC talk triggers.
/// `npcInfo.npc` carries no per-NPC trigger distance, so this mirrors
/// the fallback used for GOB entries with an unset `trigger_distance`.

impl Pal4Scene {
    /// Explicitly select the alternate retail field receiver pipeline on Vulkan.
    /// Stock fields default to the world-triangle path.
    #[cfg(vulkan)]
    pub fn set_projected_field_shadows(&self, enabled: bool) {
        self.scene.inner::<CoreScene>().set_user_data(
            enabled.then(|| Rc::new(super::shadow_projector::ProjectedFieldShadows)),
        );
    }

    pub(super) fn set_party_shadows_enabled(&self, enabled: bool) {
        let disabled = (!enabled).then(|| Rc::new(FieldShadowDisabled));
        for player in self.players.borrow().iter() {
            if actor_animation_controller(player).is_some() {
                player.inner::<CoreEntity>().set_user_data(disabled.clone());
            }
        }
    }

    pub(super) fn install_field_shadows(&self) {
        use super::shadow_projector::ShadowReceiverWorld;
        use radiance::rendering::Pal4WorldShadowSource;

        let scene = self.scene.inner::<CoreScene>();
        let world = scene.user_data::<ShadowReceiverWorld>();
        if world.is_none() && !cfg!(vulkan) {
            return;
        }
        let players = Rc::downgrade(&self.players);
        let party_root = self.party_root.as_ref().map(ComRc::ptr_value);
        scene.set_user_data(Some(Rc::new(
            super::shadow_projector::with_native_shadow_shaders(
                Pal4WorldShadowSource::new(move |scene| {
                    let Some(players) = players.upgrade() else {
                        return Vec::new();
                    };
                    Self::collect_field_shadows(scene, world.as_deref(), &players, party_root)
                })
                .before_effect_pass(THUNDER_PASS),
            ),
        )));
    }

    fn collect_field_shadows(
        scene: &CoreScene,
        world: Option<&super::shadow_projector::ShadowReceiverWorld>,
        players: &PlayerEntities,
        party_root: Option<*const std::ffi::c_void>,
    ) -> Vec<radiance::rendering::Pal4WorldShadow> {
        use super::shadow_projector::{ShadowProjector, shadow_caster_visible};
        #[cfg(vulkan)]
        use crate::compat::rw::deferred::RwDeferredSceneExt;
        use radiance::rendering::{AddressMode, Pal4WorldShadow};

        let frustum = scene.camera().frustum();
        let mut shadows = Vec::new();
        let roots = scene.root_entities();
        #[cfg(vulkan)]
        let projected = scene
            .user_data::<super::shadow_projector::ProjectedFieldShadows>()
            .and_then(|_| {
                let tree = scene.bsp_visibility()?;
                let root = roots.iter().find(|root| {
                    root.inner::<CoreEntity>()
                        .user_data::<crate::loaders::bsp::BspDrawWorld>()
                        .is_some()
                })?;
                Some((tree, root.children()))
            });
        let project = |actor: &ComRc<IEntity>| {
            if !actor.visible()
                || actor
                    .inner::<CoreEntity>()
                    .user_data::<FieldShadowDisabled>()
                    .is_some()
            {
                return None;
            }
            let controller = actor_animation_controller(actor)?;
            let (model, loader) = controller
                .inner::<Pal4ActorAnimationController>()
                .model_asset();
            let sphere = loader.actor_local_sphere(model)?;
            let transform = actor.world_transform();
            let root = transform.matrix();
            if !shadow_caster_visible(&frustum, root, sphere) {
                return None;
            }
            let batches = loader.actor_shadow_batches(model)?;
            let projector = match ShadowProjector::from_visible_sphere(root, sphere) {
                Ok(projector) => projector,
                Err(error) => {
                    log::warn!("PAL4 field shadow camera for {model}: {error:#}");
                    return None;
                }
            };
            #[cfg(vulkan)]
            if let Some((tree, sectors)) = &projected {
                let projected = projector.projected_receivers(tree, sectors);
                return (!projected.sectors.is_empty()).then(|| Pal4WorldShadow {
                    batches,
                    actor_to_clip: projector.field_mask_actor_to_clip(root),
                    receivers: Vec::new(),
                    filter_address: AddressMode::Clamp,
                    projected: Some(projected),
                });
            }
            let receivers = projector.fallback_receivers(world?, u8::MAX, false);
            (!receivers.is_empty()).then(|| Pal4WorldShadow {
                batches,
                actor_to_clip: projector.field_mask_actor_to_clip(root),
                receivers,
                filter_address: AddressMode::Clamp,
                projected: None,
            })
        };
        if let Some(party) = party_root {
            if roots
                .iter()
                .any(|root| root.ptr_value() == party && root.visible())
            {
                shadows.extend(players.borrow().iter().filter_map(project));
            }
        } else {
            for player in players.borrow().iter().filter(|player| {
                roots
                    .iter()
                    .any(|root| root.ptr_value() == player.ptr_value())
            }) {
                shadows.extend(project(player));
            }
        }
        let mut npc_shadows = roots
            .iter()
            .filter(|root| root.visible() && root.has_tag(TAG_NPC))
            .filter_map(|npc| {
                let shadow = project(npc)?;
                let name = npc.name();
                Some((Self::npc_name_key(&name).into_owned(), shadow))
            })
            .collect::<Vec<_>>();
        npc_shadows.sort_by(|(a, _), (b, _)| a.cmp(b));
        shadows.extend(npc_shadows.into_iter().map(|(_, shadow)| shadow));
        shadows
    }

    fn play_obstacle_effect(
        &self,
        loader: &Rc<AssetLoader>,
        owner: &ComRc<IEntity>,
        tag: &str,
        name: &str,
        repeats: i32,
        distance_clip: bool,
    ) {
        let mut effects = self.field_effects.borrow_mut();
        let group = effects
            .get_or_insert_with(|| FieldEffects::new(loader, self.effect_playback_seq.clone()));
        if !group.player.borrow_mut().play_gob_effect(
            tag,
            name,
            repeats,
            distance_clip,
            owner,
            &self.scene,
            loader,
        ) {
            log::warn!("Could not play obstacle EFT {name:?} for {}", owner.name());
        }
    }

    fn obstacle_task_effect_tag(owner: &ComRc<IEntity>) -> String {
        format!("obstacle-task:{:p}", owner.ptr_value())
    }

    fn stop_obstacle_task_effect(&self, owner: &ComRc<IEntity>) {
        self.stop_obstacle_task_effect_at(owner, None);
    }

    fn stop_obstacle_task_effect_at(&self, owner: &ComRc<IEntity>, frame: Option<Mat44>) {
        if let Some(group) = self.field_effects.borrow().as_ref() {
            group
                .player
                .borrow_mut()
                .drain_tag_at(&Self::obstacle_task_effect_tag(owner), frame);
        }
    }

    pub(super) fn sync_obstacle_task_effect(
        &self,
        loader: &Rc<AssetLoader>,
        owner: &ComRc<IEntity>,
        obstacle: &mut ObjectObstacle,
    ) {
        self.sync_obstacle_task_effect_at(loader, owner, obstacle, None);
    }

    pub(super) fn sync_lava_move_effects(
        &self,
        loader: &Rc<AssetLoader>,
        owner: &ComRc<IEntity>,
        obstacle: &mut ObjectObstacle,
    ) {
        if obstacle.has_lava_move_effects() {
            let mut effects = self.field_effects.borrow_mut();
            let group = effects
                .get_or_insert_with(|| FieldEffects::new(loader, self.effect_playback_seq.clone()));
            obstacle.sync_lava_move_effects(
                owner,
                &mut group.player.borrow_mut(),
                &self.scene,
                loader,
            );
        }
    }

    fn sync_obstacle_task_effect_at(
        &self,
        loader: &Rc<AssetLoader>,
        owner: &ComRc<IEntity>,
        obstacle: &mut ObjectObstacle,
        frame_before_motion: Option<Mat44>,
    ) {
        let (changed, effect) = obstacle.take_motion_effect_change();
        if !changed {
            return;
        }
        self.stop_obstacle_task_effect_at(owner, frame_before_motion);
        if let Some((name, repeats, distance_clip)) = effect.filter(|_| owner.enabled()) {
            self.play_obstacle_effect(
                loader,
                owner,
                &Self::obstacle_task_effect_tag(owner),
                name,
                repeats,
                distance_clip,
            );
        }
    }

    pub(super) fn advance_obstacle_tasks(
        &self,
        loader: &Rc<AssetLoader>,
        owner: &ComRc<IEntity>,
        obstacle: &mut ObjectObstacle,
        delta: f32,
        random: &Pal4CrtRandom,
    ) -> Vec<String> {
        self.sync_obstacle_task_effect(loader, owner, obstacle);
        // Task 22 detaches its trail before publishing the final motion write.
        let frame = obstacle
            .has_motion_effect()
            .then(|| super::world_effect::gob_effect_frame(owner));
        let linked_touches = obstacle.advance_tasks(owner, delta, random);
        self.sync_obstacle_task_effect_at(loader, owner, obstacle, frame);
        linked_touches
    }

    pub(super) fn advance_obstacle_launch(
        &self,
        loader: &Rc<AssetLoader>,
        owner: &ComRc<IEntity>,
        obstacle: &RefCell<ObjectObstacle>,
        dt: f32,
        random: &Pal4CrtRandom,
    ) {
        if obstacle.borrow().launch_name.is_empty() {
            return;
        }
        let tag = format!("obstacle-launch:{:p}", owner.ptr_value());
        let effect_active = self
            .field_effects
            .borrow()
            .as_ref()
            .is_some_and(|group| group.player.borrow().has_tag(&tag));
        let launch = obstacle
            .borrow_mut()
            .advance_launch(owner, dt, effect_active);
        match launch {
            Some(ObstacleLaunch::Effect(name)) => {
                self.play_obstacle_effect(loader, owner, &tag, &name, 1, false);
            }
            Some(ObstacleLaunch::Projectile(name, position)) => {
                if let Some(projectile) = self.get_object(&name) {
                    self.stop_obstacle_task_effect(&projectile);
                    let component = object_component(&projectile);
                    let component = component
                        .as_ref()
                        .map(|component| component.inner::<Pal4ObjectComponent>());
                    let ordered = component.is_some_and(|component| {
                        component.obstacle.is_some() && component.uses_field_clump_order()
                    });
                    if ordered {
                        super::field_order::FieldClump::set_registered(
                            self.scene.inner::<CoreScene>(),
                            &projectile,
                            false,
                        );
                    }
                    projectile.transform().borrow_mut().set_position(&position);
                    projectile
                        .inner::<radiance::scene::CoreEntity>()
                        .mark_deferred_frame();
                    projectile.set_enabled(true);
                    if let Some(component) = component {
                        component.active.set(true);
                        if let Some(projectile_motion) = &component.obstacle {
                            let mut motion = projectile_motion.borrow_mut();
                            projectile.set_visible(motion.self_visible);
                            motion.relaunch(&projectile, random);
                            if ordered {
                                super::field_order::FieldClump::set_registered(
                                    self.scene.inner::<CoreScene>(),
                                    &projectile,
                                    motion.self_visible,
                                );
                            }
                            self.sync_obstacle_task_effect(loader, &projectile, &mut motion);
                        }
                    }
                    obstacle.borrow_mut().sample_launch_interval(random);
                }
            }
            None => {}
        }
    }

    const ID_YUN_TIANHE: usize = 0;
    const ID_HAN_LINGSHA: usize = 1;
    const ID_LIU_MENGLI: usize = 2;
    const ID_MURONG_ZIYING: usize = 3;

    pub fn new_empty() -> Self {
        Self {
            scene: CoreScene::create(),
            scene_name: String::new(),
            block_name: String::new(),
            players: Rc::new(RefCell::new([
                CoreEntity::create("".to_string(), false),
                CoreEntity::create("".to_string(), false),
                CoreEntity::create("".to_string(), false),
                CoreEntity::create("".to_string(), false),
            ])),
            party_root: None,
            events: vec![],
            placement_blockers: Vec::new(),
            hidden_projected_evfs: RefCell::default(),
            player_interaction_diameters: [0.; 4],
            module: None,
            game_context: None,
            npc_floor: None,
            actor_controller: None,
            npc_talk: HashMap::new(),
            npc_authored_yaws: HashMap::new(),
            npc_pedestrians: Vec::new(),
            field_monsters: Vec::new(),
            field_skill_records: Vec::new(),
            retiring_snares: Vec::new(),
            next_field_skill_effect: 0,
            field_minimap_icons: FieldMinimapIcons::new(),
            authored_minimap_icons: RefCell::default(),
            field_pet: None,
            platform_rider: Rc::new(RefCell::new(None)),
            world_gobs: BTreeMap::new(),
            waiting_for_arena_ready: false,
            field_effects: RefCell::new(None),
            signpost_layer: RefCell::new(None),
            field_weapons: RefCell::default(),
            gob_hands: RefCell::default(),
            effect_playback_seq: Rc::new(Cell::new(0)),
            applied_clip_distance: Cell::new(1200.),
            sky_radius: None,
        }
    }

    /// Synchronous one-shot scene load — pumps a [`Pal4SceneLoader`]
    /// to completion in one call. Preferred entry point for code
    /// paths that don't have a tick budget to spend
    /// (`OpenPAL4Director::load_state` F-key reload, the silent
    /// `giArenaLoad show_loading = 0` flow, editor previews, etc.).
    /// The `Pal4TransitionDirector` instead pumps `step()` one stage
    /// per update tick so the loading overlay's progress bar can
    /// advance between stages.
    pub fn load(
        asset_loader: &Rc<asset_loader::AssetLoader>,
        input: Rc<RefCell<dyn InputEngine>>,
        scene_name: &str,
        block_name: &str,
        sub_block_name: &str,
        actor_controller_factory: Option<&ComRc<IPal4ScriptFactory>>,
    ) -> anyhow::Result<Self> {
        let scene = Self::load_staged(
            asset_loader,
            input,
            scene_name,
            block_name,
            sub_block_name,
            actor_controller_factory,
            [false; 3],
        )?;
        scene.finish_cold_field_clumps();
        scene.start_initial_field_effects();
        Ok(scene)
    }

    pub(super) fn load_staged(
        asset_loader: &Rc<asset_loader::AssetLoader>,
        input: Rc<RefCell<dyn InputEngine>>,
        scene_name: &str,
        block_name: &str,
        sub_block_name: &str,
        actor_controller_factory: Option<&ComRc<IPal4ScriptFactory>>,
        alternate_costumes: [bool; 3],
    ) -> anyhow::Result<Self> {
        let mut loader = Pal4SceneLoader::new(
            asset_loader.clone(),
            input,
            scene_name.to_string(),
            block_name.to_string(),
            sub_block_name.to_string(),
            actor_controller_factory.cloned(),
        )
        .with_player_costumes(alternate_costumes);
        loop {
            let step = loader.step();
            if let Some(result) = step.done {
                return result;
            }
        }
    }
}

/// Multi-tick staged loader for [`Pal4Scene`]. Each `step()` runs one
/// coarse stage and returns the post-stage progress fraction in
/// `[0, 1]`; on the last stage the constructed [`Pal4Scene`] is
/// returned in `done`. Callers MUST pump `step()` until `done` is
/// `Some(_)`. Initial effects stay dormant until the caller commits the scene;
/// cold clump membership stays pending until saved state is restored.
///
/// Stages (end fractions are reported targets, not measured wall-time):
///
/// | # | Work                                          | end frac |
/// |---|-----------------------------------------------|----------|
/// | 0 | `load_scene` (BSP) + scene root               | 0.20     |
/// | 1 | sky / clip / water (+ UV anim) + camera fov   | 0.35     |
/// | 2 | floor / wall meshes, ray caster, add to scene | 0.50     |
/// | 3 | players, events, triggers, actor controller   | 0.70     |
/// | 4 | NPCs                                          | 0.85     |
/// | 5 | GOB objects                                   | 0.95     |
/// | 6 | script module + finalize → `Pal4Scene`        | 1.00     |
pub struct Pal4SceneLoader {
    // Inputs cloned in at construction.
    asset_loader: Rc<asset_loader::AssetLoader>,
    input: Rc<RefCell<dyn InputEngine>>,
    scene_name: String,
    block_name: String,
    /// Gameplay-data sub-block (PAL4 `giArenaLoad`'s third argument).
    /// Empty ≡ "same as `block_name`". Some blocks (e.g. `M06/1`) ship
    /// only geometry and keep their events / objects / NPCs in lettered
    /// sibling folders (`M06/1A` … `M06/1E`) that the script selects by
    /// plot state.
    sub_block_name: String,
    actor_controller_factory: Option<ComRc<IPal4ScriptFactory>>,
    alternate_costumes: [bool; 3],

    // Stage cursor: index of the next stage to run. 0..=6 = pending,
    // 7 = done (the constructed scene was already returned).
    next_stage: u8,

    // Accumulated state. `Option<T>` slots are populated by the
    // stage that produces them and consumed by the finaliser.
    scene: Option<ComRc<IScene>>,
    sky_radius: Option<f32>,
    camera_collision: CameraCollision,
    npc_floor: Option<NpcFloor>,
    players: Option<PlayerEntities>,
    party_root: Option<ComRc<IEntity>>,
    events: Vec<EvfEvent>,
    game_context: Option<ComRc<IPal4GameContext>>,
    actor_controller: Option<ComRc<IPal4ActorController>>,
    module: Option<Rc<RefCell<ScriptModule>>>,
    /// NPC name -> talk script function, collected by `stage_npcs`.
    npc_talk: HashMap<String, NpcTalk>,
    npc_authored_yaws: HashMap<String, f32>,
    npc_pedestrians: Vec<(ComRc<IEntity>, Pedestrian, f32)>,
    /// Field monsters loaded from `mstInfo.mst` during `stage_npcs`.
    field_monsters: Vec<FieldMonster>,
    world_gobs: WorldGobs,
    field_effects: Option<Rc<FieldEffects>>,
    effect_playback_seq: Rc<Cell<u64>>,
}

/// One stage's outcome: the cumulative post-stage progress fraction
/// and, on the final stage, the constructed scene (or the first
/// stage error). When `done` is `None` callers should pump `step()`
/// again on a later tick; when `done` is `Some(_)` the loader is
/// exhausted.
pub struct StageProgress {
    pub fraction: f32,
    pub done: Option<anyhow::Result<Pal4Scene>>,
}

fn evf_vertices(event: &EvfEvent) -> Vec<Vec3> {
    iter_evf_vertices(event).collect()
}

fn iter_evf_vertices(event: &EvfEvent) -> impl Iterator<Item = Vec3> + '_ {
    event.vertices.iter().map(|trigger| {
        let center = &trigger.center;
        Vec3::new(center.x, center.y, center.z)
    })
}

fn evf_callback(event: &EvfEvent) -> Option<String> {
    event
        .function
        .function
        .to_string()
        .ok()
        .filter(|f| !f.is_empty())
}

fn projected_evf_ray_distance(
    event: &EvfEvent,
    ray: &super::field_picker::ProjectedEvfRay,
) -> Option<f32> {
    super::field_picker::intersect_projected_evf(
        ray,
        &evf_vertices(event),
        event.unknown,
        event.unknown4 != 0,
        event.unknown5 != 0,
    )
}

fn placement_blocker_triangles(event: &EvfEvent) -> anyhow::Result<Vec<[Vec3; 3]>> {
    let Some(mesh) = event.placement_blocker_mesh()? else {
        return Ok(Vec::new());
    };
    let vertices = CameraCollision::evf_world_vertices(&mesh)?;
    mesh.geometry
        .triangles
        .iter()
        .map(|triangle| {
            let [a, b, c] = triangle
                .index
                .map(|i| vertices.get(usize::from(i)).copied());
            let (Some(a), Some(b), Some(c)) = (a, b, c) else {
                anyhow::bail!("invalid EVF placement triangle index");
            };
            anyhow::ensure!(
                [a, b, c]
                    .iter()
                    .all(|v| v.x.is_finite() && v.y.is_finite() && v.z.is_finite()),
                "invalid EVF placement vertex"
            );
            Ok([a, b, c])
        })
        .collect()
}

fn placement_blocked(triangles: &[[Vec3; 3]], point: Vec3) -> bool {
    let origin = Vec3::new(point.x, point.y + 100., point.z);
    let delta = Vec3::new(0., -200., 0.);
    triangles.iter().any(|[a, b, c]| {
        super::field_picker::intersect_triangle_segment(&origin, &delta, a, b, c).is_some()
    })
}

fn register_movement_evf(
    game: &Pal4GameContext,
    id: usize,
    event: &EvfEvent,
    module: Option<&ScriptModule>,
) {
    if event.ignores_static_walls() {
        game.attach_wall_bypass(id, evf_vertices(event));
        return;
    }

    let result = (|| {
        let kind = if event.is_script_trigger() {
            let function = event.function.function.to_string()?;
            anyhow::ensure!(
                !function.is_empty()
                    && module.is_some_and(|module| {
                        module.functions.iter().any(|f| f.name == function)
                    }),
                "missing scene callback {function:?}"
            );
            MovementEvfKind::Script(function)
        } else if event.event_class == 2 {
            MovementEvfKind::LeapZone
        } else {
            MovementEvfKind::Barrier
        };
        let mesh = event.movement_mesh()?;
        let Some(mesh) = mesh else {
            return Ok(());
        };
        let vertices = CameraCollision::evf_world_vertices(&mesh)?;
        let indices: Vec<_> = mesh
            .geometry
            .triangles
            .iter()
            .flat_map(|triangle| triangle.index.map(u32::from))
            .collect();
        anyhow::ensure!(
            !indices.is_empty()
                && indices
                    .iter()
                    .all(|&index| (index as usize) < vertices.len()),
            "invalid EVF triangle indices"
        );
        anyhow::ensure!(
            vertices
                .iter()
                .all(|v| [v.x, v.y, v.z].into_iter().all(f32::is_finite)),
            "invalid EVF vertex"
        );
        game.attach_movement_evf(id, kind, vertices, indices);
        Ok(())
    })();
    if let Err(error) = result {
        log::warn!("PAL4 movement EVF {:?} (#{id}): {error:#}", event.name);
    }
}

impl Pal4SceneLoader {
    pub fn new(
        asset_loader: Rc<asset_loader::AssetLoader>,
        input: Rc<RefCell<dyn InputEngine>>,
        scene_name: String,
        block_name: String,
        sub_block_name: String,
        actor_controller_factory: Option<ComRc<IPal4ScriptFactory>>,
    ) -> Self {
        Self {
            asset_loader,
            input,
            scene_name,
            block_name,
            sub_block_name,
            actor_controller_factory,
            alternate_costumes: [false; 3],
            next_stage: 0,
            scene: None,
            camera_collision: CameraCollision::default(),
            npc_floor: None,
            sky_radius: None,
            players: None,
            party_root: None,
            events: Vec::new(),
            game_context: None,
            actor_controller: None,
            module: None,
            npc_talk: HashMap::new(),
            npc_authored_yaws: HashMap::new(),
            npc_pedestrians: Vec::new(),
            field_monsters: Vec::new(),
            world_gobs: BTreeMap::new(),
            field_effects: None,
            effect_playback_seq: Rc::new(Cell::new(0)),
        }
    }

    pub(super) fn with_player_costumes(mut self, alternate_costumes: [bool; 3]) -> Self {
        self.alternate_costumes = alternate_costumes;
        self
    }

    /// Cumulative progress fraction reported after each stage completes,
    /// aligned to native `PAL4_Scene::LoadTerrainAndBase` (`0x5185e0`)
    /// and `PAL4_Scene::LoadGameplayData` (`0x518eb0`).
    pub(crate) const fn stage_fraction(stage: u8) -> f32 {
        match stage {
            0 => 0.20,
            1 => 0.30,
            2 => 0.40,
            3 => 0.60,
            4 => 0.75,
            5 => 0.90,
            _ => 1.0,
        }
    }

    /// Run exactly one stage and return the post-stage progress. On
    /// the final stage the result is returned in `done`. After
    /// `done.is_some()`, further calls return `done: None` with
    /// `fraction: 1.0` to keep the contract honest if a caller pumps
    /// once too many times.
    pub fn step(&mut self) -> StageProgress {
        let stage = self.next_stage;
        if stage >= 7 {
            return StageProgress {
                fraction: 1.0,
                done: None,
            };
        }
        let result: Option<anyhow::Result<()>> = match stage {
            0 => Some(self.stage_bsp()),
            1 => Some(self.stage_sky_clip_water()),
            2 => Some(self.stage_floor_wall()),
            3 => Some(self.stage_players_events_controller()),
            4 => Some(self.stage_npcs()),
            5 => Some(self.stage_gob_objects()),
            6 => {
                // Finalise consumes the loader's state.
                let r = self.stage_finalize();
                self.next_stage = 7;
                return StageProgress {
                    fraction: 1.0,
                    done: Some(r),
                };
            }
            _ => unreachable!(),
        };
        self.next_stage = stage + 1;
        // Native PAL4_Scene::Load milestones (pal4_dump.exe 0x5185e0 /
        // 0x518eb0): 0.20 BSP, 0.30 fog/sky/clip, 0.40 floor+wall,
        // 0.55..0.75 players/EVF/NPCs, 0.90 GOBs/emitters/attach, 1.00 finalize.
        let fraction = Self::stage_fraction(stage);
        // Surface a stage error early as a `done: Some(Err(_))` so
        // the caller can abort the transition. Stages that
        // tolerate partial failure (NPCs, GOB) handle it inline and
        // return `Ok(())` here.
        if let Some(Err(e)) = result {
            self.next_stage = 7;
            return StageProgress {
                fraction,
                done: Some(Err(e)),
            };
        }
        StageProgress {
            fraction,
            done: None,
        }
    }

    /// The block folder that carries a particular piece of gameplay
    /// data (EVF events, `GameObjs.gob`, `npcInfo.npc`).
    ///
    /// `giArenaLoad`'s third argument names a lettered sibling folder
    /// (`M06/1A`, `Q04/CN05c`, …). Those folders are *partial
    /// overlays*: `M06/1A` ships its own GOB + NPC data, while
    /// `Q04/CN05c` ships nothing but `CN05c.evf` and expects the rest
    /// to come from the base `CN05` folder. So resolve per file rather
    /// than per scene — using the sub-block unconditionally made the
    /// M08 千佛塔 → 陈州 epilogue (`Q04/CN05` + sub-block `CN05c`)
    /// fail its GOB load and abort the cutscene.
    fn data_block_for(&self, file_name: &str) -> &str {
        if self.sub_block_name.is_empty() {
            return &self.block_name;
        }
        if self.asset_loader.scene_data_file_exists(
            &self.scene_name,
            &self.sub_block_name,
            file_name,
        ) {
            &self.sub_block_name
        } else {
            &self.block_name
        }
    }

    /// The sub-block folder for `<block>.evf`, whose file name tracks
    /// the folder name (`CN05c/CN05c.evf`).
    fn data_block_for_evf(&self) -> &str {
        if self.sub_block_name.is_empty() {
            return &self.block_name;
        }
        let file = format!("{}.evf", self.sub_block_name);
        self.data_block_for(&file)
    }

    fn stage_bsp(&mut self) -> anyhow::Result<()> {
        let (scene, bsp_entity) = self.asset_loader.load_scene(
            &self.scene_name,
            &self.block_name,
            self.actor_controller_factory
                .is_some()
                .then_some(&mut self.camera_collision),
        )?;
        bsp_entity.add_tag(TAG_BSP);
        self.scene = Some(scene);
        Ok(())
    }

    fn stage_sky_clip_water(&mut self) -> anyhow::Result<()> {
        let scene = self.scene.as_ref().expect("stage_bsp must run first");
        self.sky_radius = self.asset_loader.attach_field_world_aux_layers(
            scene,
            &self.scene_name,
            &self.block_name,
        );
        scene
            .camera_mut()
            .set_perspective_longest_axis_half_tan(0.5);
        Ok(())
    }

    fn stage_floor_wall(&mut self) -> anyhow::Result<()> {
        let scene = self.scene.as_ref().expect("stage_bsp must run first");

        let (floor, npc_floor) = if self.actor_controller_factory.is_some() {
            self.asset_loader
                .load_scene_floor_with_navigation(&self.scene_name, &self.block_name)
        } else {
            (
                self.asset_loader
                    .load_scene_floor(&self.scene_name, &self.block_name),
                None,
            )
        };
        self.npc_floor = npc_floor;
        let wall = self
            .asset_loader
            .load_scene_wall(&self.scene_name, &self.block_name);
        if floor.is_none() {
            log::warn!(
                "Pal4Scene::load: missing floor mesh for scene='{}' block='{}'. \
                 Floor collision raycast will be empty for this block; the \
                 active leader may freeze in place or fall through geometry.",
                self.scene_name,
                self.block_name
            );
        }
        if wall.is_none() {
            log::warn!(
                "Pal4Scene::load: missing wall mesh for scene='{}' block='{}'. \
                 Wall collision raycast will be empty for this block; the \
                 active leader may walk through walls.",
                self.scene_name,
                self.block_name
            );
        }
        // Compute the union world-Y range across floor + wall geometry,
        // then replace each `Geometry.material` with a
        // `GradientYMaterialDef` so when the PAL4 debug overlay reveals
        // the nav-mesh it renders as a blue-(low)→red-(high) vertical
        // heatmap. Must happen before `scene.add_entity` because the
        // entity's `StaticMeshComponent::on_loading` (fired during the
        // add) snapshots `Geometry.material` into the render objects.
        let mut y_lo = f32::INFINITY;
        let mut y_hi = f32::NEG_INFINITY;
        for entity_opt in [floor.as_ref(), wall.as_ref()].iter().copied() {
            if let Some(e) = entity_opt {
                if let Some((lo, hi)) = entity_world_y_range(e) {
                    y_lo = y_lo.min(lo);
                    y_hi = y_hi.max(hi);
                }
            }
        }
        if y_lo.is_finite() && y_hi.is_finite() && y_hi > y_lo {
            for entity_opt in [floor.as_ref(), wall.as_ref()].iter().copied() {
                if let Some(e) = entity_opt {
                    apply_gradient_material(e, y_lo, y_hi);
                }
            }
        }

        // Bake floor + wall into the scene's collision world. The world
        // owns the aggregated caster; the actor controller later pulls
        // a live `IRayCaster` from it via `floor_ray_caster()`.
        let world_com = scene.collision_world();
        let world = world_com.inner::<CollisionWorldComponent>();
        if let Some(f) = floor.as_ref() {
            world.attach_static_floor(f);
        }
        if let Some(w) = wall.as_ref() {
            world.attach_collider(w);
        }

        // Always add floor + wall so the PAL4 debug overlay can toggle
        // them on at runtime. They default to hidden — matches the old
        // SHOW_FLOOR / SHOW_WALL = false behaviour. They are tagged so
        // `set_nav_mesh_visible` can rediscover them via the scene tag
        // query rather than a stored handle.
        if let Some(f) = floor.as_ref() {
            f.set_visible(false);
            f.set_enabled(false);
            f.add_tag(TAG_FLOOR);
            scene.add_entity(f.clone());
        }
        if let Some(w) = wall.as_ref() {
            w.set_visible(false);
            w.set_enabled(false);
            w.add_tag(TAG_WALL);
            scene.add_entity(w.clone());
        }

        Ok(())
    }

    fn stage_players_events_controller(&mut self) -> anyhow::Result<()> {
        let scene = self.scene.as_ref().expect("stage_bsp must run first");

        let players = Rc::new(RefCell::new([
            load_player(
                &self.asset_loader,
                Player::YunTianhe,
                self.alternate_costumes[0],
            )?,
            load_player(
                &self.asset_loader,
                Player::HanLingsha,
                self.alternate_costumes[1],
            )?,
            load_player(
                &self.asset_loader,
                Player::LiuMengli,
                self.alternate_costumes[2],
            )?,
            load_player(&self.asset_loader, Player::MurongZiying, false)?,
        ]));

        // `<block>.evf` is optional on disk: several PAL4 blocks ship
        // none at all (e.g. `scenedata/M06/3A`, `M06/1E`). Treat a
        // missing / unreadable file as "no event volumes" rather than
        // failing the whole scene load, which would abort the
        // surrounding `giArenaLoad` and strand the player.
        let events = match self
            .asset_loader
            .load_evf(&self.scene_name, self.data_block_for_evf())
        {
            Ok(events) => events,
            Err(e) => {
                log::warn!(
                    "Pal4Scene::load: EVF missing/unreadable for scene='{}' \
                     block='{}' ({:#}); proceeding with no event volumes",
                    self.scene_name,
                    self.data_block_for_evf(),
                    e
                );
                EvfFile::default()
            }
        };

        let game_context = Pal4GameContext::create(scene.clone());
        for (i, event) in events.events.iter().enumerate() {
            if self.actor_controller_factory.is_some() {
                let result = event.camera_occluder().and_then(|mesh| {
                    mesh.map_or(Ok(()), |mesh| self.camera_collision.add_occluder(i, mesh))
                });
                if let Err(error) = result {
                    log::warn!(
                        "PAL4 camera EVF {}/{}, {}: {error:#}",
                        self.scene_name,
                        self.data_block_for_evf(),
                        event.name.to_string().unwrap_or_else(|_| format!("#{i}")),
                    );
                }
            }
            if SHOW_TRIGGER_POINT {
                for point in evf_vertices(event) {
                    let entity =
                        radiance::debug::create_box_entity(self.asset_loader.component_factory());
                    entity.transform().borrow_mut().set_position(&point);
                    scene.add_entity(entity);
                }
            }
        }

        let game = game_context.inner::<Pal4GameContext>();
        let spheres = std::array::from_fn(|slot| {
            let controller = actor_animation_controller(&players.borrow()[slot])
                .expect("loaded PAL4 player lacks an animation controller");
            let (model, _) = controller
                .inner::<Pal4ActorAnimationController>()
                .model_asset();
            self.asset_loader.actor_local_sphere(model)
        });
        let diameters = spheres.map(|sphere| sphere.map_or(0., |(_, radius)| radius * 2.));
        if diameters
            .iter()
            .any(|diameter| !diameter.is_finite() || *diameter <= 0.)
        {
            log::warn!("PAL4 party movement requires positive actor diameters: {diameters:?}");
        }
        game.set_player_diameters(diameters);
        game.set_player_local_centers(spheres.map(|sphere| sphere.map(|(center, _)| center)));
        game.set_camera_collision(std::mem::take(&mut self.camera_collision));

        let actor_controller = if self.actor_controller_factory.is_some() {
            let input_service = InputService::create(self.input.clone());
            let camera_ctrl = wrap_scene_camera(scene.clone());
            for (slot, player) in players.borrow().iter().enumerate() {
                bind_field_player(game, slot, player);
            }
            let leap_marker = self.asset_loader.load_object(
                "PAL4LeapPreview",
                "gamedata\\PALObject\\JDumy\\",
                "JDumy",
            );
            if let Some(marker) = &leap_marker {
                marker.set_visible(false);
                scene.add_entity(marker.clone());
            } else {
                log::warn!("PAL4 leap preview model JDumy is unavailable");
            }
            let controller = Pal4PartyController::create(
                game_context.clone(),
                input_service.clone(),
                players.clone(),
                None,
                camera_ctrl.clone(),
                leap_marker,
            );
            let component = controller
                .query_interface::<radiance::comdef::IComponent>()
                .expect("Pal4PartyController must QI to IComponent");

            // Party root entity owns the four players as children and
            // hosts the single controller component.
            let party_root = CoreEntity::create("PartyRoot".to_string(), true);
            for p in players.borrow().iter() {
                party_root.attach(p.clone());
            }
            party_root.add_component(IPal4ActorController::uuid(), component);
            scene.add_entity(party_root.clone());
            self.party_root = Some(party_root);
            Some(controller)
        } else {
            for p in players.borrow().iter() {
                scene.add_entity(p.clone());
            }
            None
        };

        self.players = Some(players);
        self.events = events.events;
        self.game_context = Some(game_context);
        self.actor_controller = actor_controller;
        Ok(())
    }

    fn stage_npcs(&mut self) -> anyhow::Result<()> {
        let scene = self.scene.as_ref().expect("stage_bsp must run first");

        // `npcInfo.npc` is optional on disk — some PAL4 blocks don't
        // ship one (e.g. `scenedata/M02/3/` has no `npcInfo.npc`).
        // Treat a missing/unreadable file as "no NPCs" instead of
        // failing the whole scene load, which would `?` out of
        // `giArenaLoad` and abort the surrounding cutscene.
        let npc_info = match self
            .asset_loader
            .load_npc_info(&self.scene_name, self.data_block_for("npcInfo.npc"))
        {
            Ok(info) => info,
            Err(e) => {
                log::warn!(
                    "Pal4Scene::load: npcInfo.npc missing/unreadable for \
                     scene='{}' block='{}' ({:#}); proceeding with no NPCs",
                    self.scene_name,
                    self.block_name,
                    e
                );
                NpcInfoFile::default()
            }
        };
        let mut paths = None;
        for npc in &npc_info.data {
            let Ok(npc_name) = npc.name.to_string() else {
                log::warn!("PAL4 NPC roster contains an invalid NPC name");
                continue;
            };
            self.npc_authored_yaws
                .insert(npc_name.clone(), npc.rotation[1]);
            let actor_name = npc.model_name.to_string();
            match actor_name {
                Ok(actor_name) => {
                    log::debug!(
                        "Pal4Scene::load: npc '{}' -> actor '{}' act={:?} visible={}",
                        npc_name,
                        actor_name,
                        npc.get_default_act(),
                        npc.default_visible == 1,
                    );
                    let entity = self.asset_loader.load_actor(
                        npc_name.as_str(),
                        actor_name.as_str(),
                        npc.get_default_act().as_deref(),
                    );

                    if let Ok(entity) = entity {
                        entity.set_visible(npc.default_visible == 1);
                        entity.set_enabled(npc.default_visible == 1);
                        entity.add_tag(TAG_NPC);

                        let script_function = npc
                            .script_function
                            .to_string()
                            .unwrap_or_default()
                            .trim()
                            .to_string();
                        self.npc_talk.insert(
                            npc_name,
                            NpcTalk {
                                function: script_function,
                                enabled: npc.talk_enabled != 0,
                                radius: npc.talk_radius,
                            },
                        );
                        entity
                            .transform()
                            .borrow_mut()
                            .set_position(&Vec3::new_zeros())
                            .rotate_axis_angle_local(&Vec3::BACK, npc.rotation[2].to_radians())
                            .rotate_axis_angle_local(&Vec3::UP, npc.rotation[1].to_radians())
                            .rotate_axis_angle_local(&Vec3::EAST, npc.rotation[0].to_radians())
                            .set_position(&Vec3::from(npc.position));

                        let heading = {
                            let t = entity.transform();
                            let t = t.borrow();
                            npc_behavior::actor_heading(&t)
                        };
                        let pedestrian = Pedestrian::from_info(npc, heading, |name| {
                            paths
                                .get_or_insert_with(|| {
                                    match self.asset_loader.load_npc_pathways(
                                        &self.scene_name,
                                        self.data_block_for("pathway.pwy"),
                                    ) {
                                        Ok(file) => npc_behavior::decode_paths(file),
                                        Err(error) => {
                                            log::warn!("PAL4 NPC behavior: {error:#}");
                                            HashMap::new()
                                        }
                                    }
                                })
                                .get(name)
                                .cloned()
                        });
                        if let Some(pedestrian) = pedestrian {
                            let diameter =
                                self.asset_loader.actor_interaction_diameter(&actor_name);
                            if !diameter.is_finite() || diameter <= 0. {
                                log::warn!(
                                    "PAL4 NPC behavior: missing model bounds for {actor_name:?}"
                                );
                            }
                            self.npc_pedestrians
                                .push((entity.clone(), pedestrian, diameter));
                        }
                        scene.add_entity(entity);
                    }
                }
                Err(e) => {
                    log::error!("Cannot load actor: {}", e)
                }
            }
        }

        // Load field monsters from `mstInfo.mst` (optional; towns have none).
        let mut mst_info = self
            .asset_loader
            .load_monster_info(&self.scene_name, self.data_block_for("mstInfo.mst"))
            .unwrap_or_default();
        // Retail ticks the exact-name tree in byte order, not the placement stream.
        mst_info.data.sort_by(|left, right| {
            let left = left.name.data();
            let right = right.name.data();
            left.strip_suffix(&[0])
                .unwrap_or(left)
                .cmp(right.strip_suffix(&[0]).unwrap_or(right))
        });
        for mst in &mst_info.data {
            let Ok(actor_name) = mst.model_name.to_string() else {
                continue;
            };
            let mst_name = mst.name.to_string().unwrap_or_default();
            if let Ok(entity) =
                self.asset_loader
                    .load_actor(mst_name.as_str(), actor_name.as_str(), None)
            {
                let visible = mst.default_visible != 0;
                entity.set_visible(visible);
                entity.set_enabled(visible);
                entity.add_tag(TAG_MONSTER);
                if let Some(controller) = actor_animation_controller(&entity) {
                    controller
                        .inner::<Pal4ActorAnimationController>()
                        .initialize_field_monster_animation();
                }
                let home = Vec3::from(mst.position);
                entity
                    .transform()
                    .borrow_mut()
                    .set_position(&Vec3::new_zeros())
                    .rotate_axis_angle_local(&Vec3::BACK, mst.rotation[2].to_radians())
                    .rotate_axis_angle_local(&Vec3::UP, mst.rotation[1].to_radians())
                    .rotate_axis_angle_local(&Vec3::EAST, mst.rotation[0].to_radians())
                    .set_position(&home);
                scene.add_entity(entity.clone());
                let init_yaw = mst.rotation[1].to_radians();
                let contact_script = mst
                    .script_func()
                    .filter(|name| !name.is_empty())
                    .map(|name| name.into_owned());
                let monster_slots: Vec<Option<usize>> = (0..mst.monster_ids.len())
                    .map(|i| {
                        mst.combat_pos(i)
                            .and_then(|p| usize::try_from(p).ok())
                            .filter(|&s| s < 6)
                    })
                    .collect();
                let sphere = self.asset_loader.actor_local_sphere(&actor_name);
                let authored_pose = (*entity.transform().borrow().matrix(), init_yaw);
                self.field_monsters.push(FieldMonster {
                    name: mst_name,
                    entity,
                    script_visible: visible,
                    home_position: home,
                    alert_radius: mst.alert_radius.max(0.0),
                    alert_propagation_radius: mst.alert_propagation_radius,
                    chain_radius: mst.chain_radius.max(0.0),
                    contact_script,
                    max_pursuit_speed: mst.max_pursuit_speed().unwrap_or(50.),
                    monster_ids: mst.monster_ids.clone(),
                    monster_slots,
                    facing_rad: init_yaw,
                    navigation: FieldMonsterNavigation {
                        radius: sphere.map(|(_, radius)| radius),
                        local_center: sphere.map(|(center, _)| center),
                        authored_pose: Some(authored_pose),
                        ..Default::default()
                    },
                    ai_state: FieldMonsterAiState::Idle,
                    pursuit_suppressed: false,
                    defeated: false,
                    flee_cooldown_sec: 0.0,
                    skill_state: Default::default(),
                });
                if let Some(game) = &self.game_context {
                    attach_monster_movement_collision(
                        game.inner::<Pal4GameContext>(),
                        self.field_monsters.last().unwrap(),
                    );
                }
            }
        }
        Ok(())
    }

    fn stage_gob_objects(&mut self) -> anyhow::Result<()> {
        let scene = self.scene.as_ref().expect("stage_bsp must run first");

        let mut objects = vec![];
        let gob = self
            .asset_loader
            .load_gob(&self.scene_name, self.data_block_for("GameObjs.gob"))?;

        for (i, entry) in gob.entries.iter().enumerate() {
            let object_type = gob.header.object_types[i];
            let object_name = entry.file_name.to_string();
            let folder = entry.folder.to_string();
            let file_name = entry.file_name.to_string();
            let logical_name = entry.name.to_string().ok();

            // SOUND emitters (GOB tag 3): each becomes a dedicated
            // entity carrying an engine-backed `AudioSourceComponent`
            // positioned at the emitter, so OpenAL applies 3D
            // attenuation/panning relative to the camera listener.
            // Built independently of the visible-entity skip below so
            // the node survives the rendering-path `continue`.
            if object_type == GobObjectType::SOUND {
                if let Some(name) = entry.sound_name() {
                    let bounds = (
                        entry.sound_min_time().unwrap_or(0.0),
                        entry.sound_max_time().unwrap_or(1.0),
                    );
                    let count = entry
                        .get_common_property(GobCommonProperties::ResearchNum)
                        .and_then(|property| {
                            property
                                .value_i32()
                                .or_else(|| property.value_f32().map(|value| value as i32))
                        })
                        .unwrap_or(1)
                        .max(0) as u32;
                    let radius = entry.trigger_distance;
                    let config = AudioNodeConfig {
                        spatial: true,
                        mode: PlaybackMode::OneShot,
                        gain: 1.0,
                        reference_distance: (radius * 0.25).max(1.0),
                        rolloff_factor: 1.0,
                        max_distance: radius.max(1.0),
                    };

                    let data = match self.asset_loader.load_sound(&name, "wav") {
                        Ok(data) => Some(data),
                        Err(e) => {
                            log::warn!("Cannot load ambient sound '{}': {:#}", name, e);
                            None
                        }
                    };
                    let entity = CoreEntity::create(format!("sound:{}", name), false);
                    entity.set_enabled(entry.active != 0);
                    entity
                        .transform()
                        .borrow_mut()
                        .set_position(&Vec3::from(entry.position));
                    entity.update_world_transform(&Transform::new());
                    let players = self.players.as_ref().unwrap().clone();
                    let context = self
                        .game_context
                        .as_ref()
                        .unwrap()
                        .inner::<Pal4GameContext>();
                    let leader = context.leader_index();
                    let camera_target = context.camera_target_reader();
                    let random = self.asset_loader.crt_random();
                    let mut replay = SoundReplay::default();
                    let component = AudioSourceComponent::create_scheduled(
                        entity.clone(),
                        self.asset_loader.audio_engine(),
                        data,
                        Codec::Wav,
                        config,
                        move |delta, position, state| {
                            let target = camera_target().unwrap_or_else(|| {
                                players.borrow()[leader.get()]
                                    .transform()
                                    .borrow()
                                    .position()
                            });
                            let distance = gob_interaction_distance(
                                target.x - position.x,
                                target.z - position.z,
                            );
                            replay
                                .advance(
                                    delta,
                                    distance <= radius,
                                    state != AudioSourceState::Stopped,
                                    bounds,
                                    &random,
                                )
                                .then_some(count)
                        },
                    );
                    component
                        .inner::<AudioSourceComponent>()
                        .set_manual_schedule(true);
                    self.world_gobs.insert(
                        (gob_name_key(&entry.name).to_vec(), i),
                        WorldGob::Sound(entity.clone(), component.clone()),
                    );
                    entity.add_component(
                        IAudioSourceComponent::uuid(),
                        component.query_interface::<IComponent>().unwrap(),
                    );
                    scene.add_entity(entity);
                }
            }

            match (object_name, folder, file_name) {
                (Ok(object_name), Ok(folder), Ok(file_name)) => {
                    let entity_name = logical_name.unwrap_or_else(|| object_name.clone());

                    if object_type == GobObjectType::SOUND {
                        continue;
                    }

                    let is_effect = object_type == GobObjectType::EFFECT;
                    let effect = if is_effect {
                        use super::world_effect::ObjectEffect;
                        ObjectEffect::load(entry, i, &self.asset_loader, || {
                            self.field_effects
                                .get_or_insert_with(|| {
                                    FieldEffects::new(
                                        &self.asset_loader,
                                        self.effect_playback_seq.clone(),
                                    )
                                })
                                .clone()
                        })
                    } else {
                        None
                    };
                    let (entity, model_radius) =
                        if is_effect || object_type == GobObjectType::MARKER {
                            (CoreEntity::create(entity_name.clone(), true), None)
                        } else {
                            let secondary_key = entry.file_name2.to_string().unwrap_or_else(|e| {
                                log::warn!("Invalid PAL4 GOB texture key for {entity_name}: {e}");
                                String::new()
                            });
                            self.asset_loader
                                .load_object_model(
                                    &entity_name,
                                    &folder,
                                    &file_name,
                                    &secondary_key,
                                    object_type == GobObjectType::OBSTACLE,
                                )
                                .unwrap_or_else(|| {
                                    log::error!(
                                        "Cannot load object: {:?} {:?} {:?}",
                                        entity_name,
                                        folder,
                                        file_name
                                    );
                                    (CoreEntity::create(entity_name.clone(), false), None)
                                })
                        };

                    // Cutscene-only set-dressing (GENERIC type with the
                    // "scripted" bit clear) must start hidden; the plot script
                    // reveals it via `giSetObjectVisible` (-> `enable_object`,
                    // which re-enables it). Disable it too so an invisible prop
                    // doesn't leave behind collision / examine prompts.
                    let hidden_cutscene_prop = entry.is_hidden_cutscene_prop(object_type);
                    let initially_hidden = if object_type == GobObjectType::OBSTACLE {
                        !entry.obstacle_self_visible()
                    } else {
                        object_type == GobObjectType::MARKER
                            || entry.is_initially_hidden()
                            || hidden_cutscene_prop
                    };
                    entity.set_visible(!initially_hidden && (!is_effect || entry.active != 0));
                    entity.set_enabled(!hidden_cutscene_prop && (!is_effect || entry.active != 0));

                    let scale = entry
                        .get_common_property(GobCommonProperties::Scale)
                        .and_then(|s| s.value_f32())
                        .unwrap_or(1.0);

                    entity
                        .transform()
                        .borrow_mut()
                        .scale_local(&Vec3::new(scale, scale, scale))
                        .rotate_axis_angle_local(&Vec3::BACK, entry.rotation[2].to_radians())
                        .rotate_axis_angle_local(&Vec3::UP, entry.rotation[1].to_radians())
                        .rotate_axis_angle_local(&Vec3::EAST, entry.rotation[0].to_radians())
                        .set_position(&Vec3::from(entry.position));

                    let initial_matrix = *entity.transform().borrow().matrix();

                    if object_type == GobObjectType::ACTION {
                        let play_times = entry.action_play_times().unwrap_or(0);
                        if let Some(armature) = object_armature(&entity) {
                            armature
                                .inner::<radiance::components::mesh::armature::ArmatureComponent>()
                                .set_renderware_gob_cycles(play_times);
                        }
                        initialize_object_action_animation(
                            &entity,
                            &self.asset_loader,
                            &folder,
                            &file_name,
                            play_times,
                            entry.action_holding_end(),
                            entry.action_default_play(),
                        );
                    }

                    objects.push(entity.clone());

                    // Tag the object for engine-side discovery and ride
                    // its authoring `GobEntry` + object-type + load-time
                    // transform on the entity via `Pal4ObjectComponent`
                    // (replacing the old index-parallel
                    // `objects_gob_indices` / `objects_initial_transforms`
                    // Vecs and the `objects_gob` lookup table).
                    entity.add_tag(TAG_OBJECT);
                    let component =
                        Pal4ObjectComponent::create(entry.clone(), object_type, initial_matrix);
                    let object = component.inner::<Pal4ObjectComponent>();
                    if object.uses_field_clump_order() {
                        super::field_order::FieldClump::stage_cold(
                            scene.inner::<CoreScene>(),
                            &entity,
                        );
                    }
                    if object.active.get() && entity.visible() && object.generic_uses_camera_clip()
                    {
                        super::platforms::set_field_camera_clip(&entity, Some(1200.));
                    }
                    if let Some(obstacle) = &object.obstacle {
                        let mut obstacle = obstacle.borrow_mut();
                        obstacle.model_radius = model_radius.unwrap_or(0.0);
                        // The native obstacle property reader draws even without a launch target.
                        obstacle.sample_launch_interval(&self.asset_loader.crt_random());
                    }
                    if object_type == GobObjectType::MACHINE
                        && entry.active != 0
                        && matches!(
                            (
                                self.scene_name.as_str(),
                                self.block_name.as_str(),
                                entity_name.as_str()
                            ),
                            ("M14", "1", "autoLava")
                                | ("M14", "3", "antoLava")
                                | ("M17", "1", "ctrlr")
                                | ("M17", "3", "ctrlr")
                        )
                        && let Some(links) = &object.links
                    {
                        // Retail prepares the group here; target eligibility gates dispatch, not activation.
                        links.borrow_mut().prepare_loader_start();
                    }
                    if object.obstacle.is_some()
                        || object.links.is_some()
                        || object.timer.is_some()
                        || object.platform_script.is_some()
                        || object.item_activation.is_some()
                        || object.switch.is_some()
                        || object.camera.is_some()
                        || object.ordered_float_motion().is_some()
                    {
                        self.world_gobs.insert(
                            (gob_name_key(&entry.name).to_vec(), i),
                            WorldGob::Object(entity.clone()),
                        );
                    }
                    *object.effect.borrow_mut() = effect;
                    entity.add_component(
                        IPal4ObjectComponent::uuid(),
                        component.query_interface::<IComponent>().unwrap(),
                    );
                    scene.add_entity(entity);
                }
                (object_name, folder, file_name) => {
                    log::error!(
                        "Cannot load object: {:?} {:?} {:?}",
                        object_name,
                        folder,
                        file_name
                    );
                }
            }
        }

        // Surface duplicate-name collisions in the loaded `objects` set
        // (kept at end of stage so a future re-ordering of GOB
        // processing doesn't lose the warning).
        {
            use std::collections::HashSet;
            let mut seen = HashSet::new();
            for entity in &objects {
                let name = entity.name();
                if !seen.insert(name.clone()) {
                    log::warn!(
                        "Pal4Scene::load: duplicate object name '{}' in scene='{}' block='{}'; \
                         `get_object` will return the first occurrence",
                        name,
                        self.scene_name,
                        self.block_name
                    );
                }
            }
        }

        Ok(())
    }

    fn stage_finalize(&mut self) -> anyhow::Result<Pal4Scene> {
        let module = self.asset_loader.load_script_module(&self.scene_name)?;
        self.module = Some(module);

        let scene = self.scene.take().expect("stage_bsp must run first");
        let players = self
            .players
            .take()
            .expect("stage_players_events_controller must run first");
        let game_context = self
            .game_context
            .take()
            .expect("stage_players_events_controller must run first");
        let module = self.module.take().expect("just populated above");
        {
            let game = game_context.inner::<Pal4GameContext>();
            let module = module.borrow();
            for (id, event) in self.events.iter().enumerate() {
                register_movement_evf(game, id, event, Some(&module));
            }
        }

        // Register a proximity interaction trigger with the scene
        // collision world for each interactable GOB (non-empty
        // `research_function`). The world derives the volume's XZ
        // rectangle from the object's mesh extent, attaches the
        // component to the entity, and owns the registry — the game
        // keeps no parallel Vec. Payload: `tag` = research-function,
        // `radius` = `trigger_distance`. Object entities are found via
        // the `TAG_OBJECT` tag query and their authoring `GobEntry` is
        // read back from each `Pal4ObjectComponent`.
        {
            let world_com = scene.collision_world();
            let world = world_com.inner::<CollisionWorldComponent>();
            for (i, e) in scene
                .find_entities_by_tag(TAG_OBJECT)
                .into_iter()
                .enumerate()
            {
                let Some(component) = object_component(&e) else {
                    continue;
                };
                let component = component.inner::<Pal4ObjectComponent>();
                if component.object_type() != GobObjectType::FLOAT {
                    if let Some(motion) = component.motion.as_ref() {
                        if component
                            .entry()
                            .get_property(GobFixedProperty::CLIP)
                            .or_else(|| component.entry().get_parameter(GobFixedProperty::CLIP))
                            .and_then(GobProperty::value_i32)
                            .unwrap_or(0)
                            != 0
                        {
                            let ready = super::platforms::enable_motion_camera_clip(&e);
                            motion.borrow_mut().render_ready = ready;
                            log::debug!("PAL4 motion eligibility: {} render={}", e.name(), ready);
                        }
                    }
                }
                if component.links.is_some() || component.timer.is_some() {
                    fn rendered(entity: &ComRc<IEntity>) -> bool {
                        entity.get_rendering_component().is_some()
                            || entity.children().iter().any(rendered)
                    }
                    let ready = component
                        .entry()
                        .get_property(GobFixedProperty::CLIP)
                        .and_then(GobProperty::value_i32)
                        .unwrap_or(0)
                        == 0
                        || !rendered(&e)
                        || super::platforms::enable_camera_clip(&e);
                    if let Some(links) = component.links.as_ref() {
                        links.borrow_mut().render_ready = ready;
                    }
                    if let Some(timer) = component.timer.as_ref() {
                        timer.borrow_mut().render_ready = ready;
                    }
                }
                if super::platforms::supported_platform(
                    component.entry(),
                    component.object_type(),
                    component.motion.is_some()
                        || component.traversal.is_some()
                        || component.links.as_ref().is_some_and(|links| {
                            let links = links.borrow();
                            links.render_ready && links.targets_supported(&scene)
                        }),
                ) && super::platforms::examine_available(component.entry(), &module.borrow())
                    && component.platform_script.as_ref().is_none_or(|program| {
                        module
                            .borrow()
                            .functions
                            .iter()
                            .any(|function| function.name == program.borrow().function_name())
                    })
                    && (component
                        .entry()
                        .get_property(GobFixedProperty::CLIP)
                        .or_else(|| component.entry().get_parameter(GobFixedProperty::CLIP))
                        .and_then(GobProperty::value_i32)
                        .unwrap_or(0)
                        == 0
                        || super::platforms::enable_camera_clip(&e))
                    && world.attach_dynamic_collider(&e)
                {
                    component.platform.set(true);
                    if let Some(controller) = &component.traversal {
                        controller.borrow_mut().render_ready = true;
                    }
                }
                let research = component.research_function();
                if !uses_legacy_ladder_examine(&self.scene_name, &self.block_name, &research) {
                    continue;
                }
                let trigger_distance = component.trigger_distance();
                let radius = if trigger_distance > 0.0 {
                    trigger_distance
                } else {
                    50.0
                };
                // The trigger `id` payload is never read back (callers
                // consume only the `tag`), so a per-loop counter suffices.
                world.attach_proximity_trigger(&e, i as i64, research, radius);
            }
        }

        super::item_activation::admit(
            &scene,
            &module.borrow(),
            super::item_activation::callback_cameras_ready(
                &self.asset_loader,
                &self.scene_name,
                &self.block_name,
            ),
        );
        for entity in scene.find_entities_by_tag(TAG_OBJECT) {
            let Some(component) = object_component(&entity) else {
                continue;
            };
            if let Some(motion) = &component.inner::<Pal4ObjectComponent>().motion {
                let mut motion = motion.borrow_mut();
                if let Some(targets) = motion.effect_targets() {
                    let ready = targets.iter().all(|target| {
                        scene
                            .find_entity_by_tag_and_name(TAG_OBJECT, target)
                            .and_then(|e| object_component(&e))
                            .is_some_and(|c| {
                                c.inner::<Pal4ObjectComponent>()
                                    .effect
                                    .borrow()
                                    .as_ref()
                                    .is_some_and(super::world_effect::ObjectEffect::is_bounded)
                            })
                    });
                    if !ready {
                        motion.render_ready = false;
                    }
                }
            }
            if let Some(timer) = &component.inner::<Pal4ObjectComponent>().timer {
                let mut timer = timer.borrow_mut();
                timer.action_ready = timer.action_available(&module.borrow(), &scene);
                log::debug!(
                    "PAL4 timer eligibility: {} render={} action={}",
                    entity.name(),
                    timer.render_ready,
                    timer.action_ready
                );
            }
        }

        let game = game_context.inner::<Pal4GameContext>();
        let player_interaction_diameters = game.player_diameters();
        let platform_rider = game.platform_rider();
        let mut placement_blockers = Vec::new();
        for event in &self.events {
            match placement_blocker_triangles(event) {
                Ok(triangles) => placement_blockers.extend(triangles),
                Err(error) => log::warn!("PAL4 placement EVF {:?}: {error:#}", event.name),
            }
        }
        let field = Pal4Scene {
            scene,
            scene_name: self.scene_name.clone(),
            block_name: self.block_name.clone(),
            players,
            party_root: self.party_root.take(),
            player_interaction_diameters,
            events: std::mem::take(&mut self.events),
            placement_blockers,
            hidden_projected_evfs: RefCell::default(),
            module: Some(module),
            game_context: Some(game_context),
            npc_floor: self.npc_floor.take().map(Rc::new),
            actor_controller: self.actor_controller.take(),
            npc_talk: std::mem::take(&mut self.npc_talk),
            npc_authored_yaws: std::mem::take(&mut self.npc_authored_yaws),
            npc_pedestrians: std::mem::take(&mut self.npc_pedestrians),
            field_monsters: std::mem::take(&mut self.field_monsters),
            field_skill_records: Vec::new(),
            retiring_snares: Vec::new(),
            next_field_skill_effect: 0,
            field_minimap_icons: FieldMinimapIcons::new(),
            authored_minimap_icons: RefCell::default(),
            field_pet: None,
            platform_rider,
            world_gobs: std::mem::take(&mut self.world_gobs),
            waiting_for_arena_ready: false,
            field_effects: RefCell::new(self.field_effects.take()),
            signpost_layer: RefCell::new(None),
            field_weapons: RefCell::default(),
            gob_hands: RefCell::default(),
            effect_playback_seq: std::mem::take(&mut self.effect_playback_seq),
            applied_clip_distance: Cell::new(1200.),
            sky_radius: self.sky_radius,
        };
        field.install_field_shadows();
        Ok(field)
    }
}

fn actor_hand_effect_tag(actor: &ComRc<IEntity>, left: bool) -> String {
    hand_effect_tag((actor.ptr_value() as usize, left))
}

fn actor_bottom_effect_tag(actor: &ComRc<IEntity>) -> String {
    format!("actor-bottom:{:p}", actor.ptr_value())
}

fn script_bottom_effect_tag(actor: &ComRc<IEntity>) -> String {
    format!("script-bottom:{:p}", actor.ptr_value())
}

fn bind_field_player(game: &Pal4GameContext, slot: usize, player: &ComRc<IEntity>) {
    game.bind_field_animation(slot, player);
    game.foot_visuals.borrow_mut().bind_actor(slot, player);
    actor_animation_controller(player)
        .expect("player must carry an IPal4ActorAnimationController component")
        .inner::<Pal4ActorAnimationController>()
        .set_field_footsteps(super::floor_audio::FieldFootsteps::new(
            game.floor_surface.clone(),
            game.foot_visuals.clone(),
            player.transform(),
            game.leader_index(),
            slot,
        ));
}

pub(super) fn actor_animation_controller(
    actor: &ComRc<IEntity>,
) -> Option<ComRc<IPal4ActorAnimationController>> {
    actor
        .get_component(IPal4ActorAnimationController::uuid())?
        .query_interface::<IPal4ActorAnimationController>()
}

fn start_actor_bottom_effect(
    effects: &mut Option<Rc<FieldEffects>>,
    sequence: &Rc<Cell<u64>>,
    scene: &ComRc<IScene>,
    actor: &ComRc<IEntity>,
) {
    let Some(controller) = actor_animation_controller(actor) else {
        return;
    };
    let (model, loader) = controller
        .inner::<Pal4ActorAnimationController>()
        .model_asset();
    let Some(hook) = super::combat::presentation::find_eft_socket(actor, "hook_ef_bottom") else {
        return;
    };
    // Missing model-named EFTs are normal; don't construct the group for a miss.
    if loader.acquire_effect_script(model).is_none() {
        return;
    }
    actor.update_world_transform(&Transform::new());
    let effects = effects.get_or_insert_with(|| FieldEffects::new(loader, sequence.clone()));
    if !effects.player.borrow_mut().play_actor_bottom_effect(
        &actor_bottom_effect_tag(actor),
        model,
        hook,
        scene,
        loader,
    ) {
        log::warn!(
            "Could not play PAL4 actor bottom EFT {model:?} on {}",
            actor.name()
        );
    }
}

impl Pal4Scene {
    pub(super) fn start_initial_field_effects(&self) {
        // Retail activates authored EFFECTs while loading GOBs, before inserting field actors.
        for owner in self.scene.find_entities_by_tag(TAG_OBJECT) {
            let Some(component) = object_component(&owner) else {
                continue;
            };
            let object = component.inner::<Pal4ObjectComponent>();
            if object.active.get()
                && let Some(effect) = object.effect.borrow_mut().as_mut()
            {
                effect.set_scene_active(&self.scene, &owner, true, &self.effect_playback_seq);
            }
        }
        for tag in [TAG_NPC, TAG_MONSTER] {
            for actor in self.scene.find_entities_by_tag(tag) {
                if actor.visible() {
                    self.start_actor_bottom_effect(&actor);
                }
            }
        }
    }

    fn start_actor_bottom_effect(&self, actor: &ComRc<IEntity>) {
        start_actor_bottom_effect(
            &mut self.field_effects.borrow_mut(),
            &self.effect_playback_seq,
            &self.scene,
            actor,
        );
    }

    fn stop_actor_bottom_effect(&self, actor: &ComRc<IEntity>) {
        if let Some(effects) = self.field_effects.borrow().as_ref() {
            effects
                .player
                .borrow_mut()
                .drain_tag(&actor_bottom_effect_tag(actor));
        }
    }

    pub(crate) fn play_script_effect(
        &self,
        loader: &Rc<AssetLoader>,
        name: &str,
        repeats: i32,
        position: Vec3,
    ) {
        let mut effects = self.field_effects.borrow_mut();
        let effects = effects
            .get_or_insert_with(|| FieldEffects::new(loader, self.effect_playback_seq.clone()));
        if !effects.player.borrow_mut().play_script_effect(
            name,
            repeats,
            position,
            &self.scene,
            loader,
        ) {
            log::warn!("Could not play PAL4 field EFT {name:?}");
        }
    }

    pub(super) fn play_script_effect_at_actor(
        &self,
        loader: &Rc<AssetLoader>,
        name: &str,
        repeats: i32,
        actor: &ComRc<IEntity>,
    ) {
        let position = actor.transform().borrow().position();
        self.play_script_effect(loader, name, repeats, position);
    }

    fn object_script_effect_tag(owner: &ComRc<IEntity>) -> String {
        format!("object-script:{:p}", owner.ptr_value())
    }

    pub(super) fn play_script_effect_with_object(
        &self,
        loader: &Rc<AssetLoader>,
        name: &str,
        repeats: i32,
        object_name: &str,
    ) {
        let Some(owner) = self.get_object(object_name) else {
            return;
        };
        let tag = Self::object_script_effect_tag(&owner);
        self.drain_object_script_effect(&tag, &owner);
        if self.try_play_field_object_hef(loader, name, &tag, &owner) {
            return;
        }
        let position = owner.transform().borrow().position();
        let mut effects = self.field_effects.borrow_mut();
        let effects = effects
            .get_or_insert_with(|| FieldEffects::new(loader, self.effect_playback_seq.clone()));
        if !effects.player.borrow_mut().play_tagged_script_effect(
            &tag,
            name,
            repeats,
            position,
            &self.scene,
            loader,
        ) {
            log::warn!("Could not play PAL4 field-object EFT {name:?} for {object_name:?}");
        }
    }

    fn try_play_field_object_hef(
        &self,
        loader: &Rc<AssetLoader>,
        name: &str,
        tag: &str,
        owner: &ComRc<IEntity>,
    ) -> bool {
        let bytes = match loader.read_model_hook_effect(name) {
            None => return false,
            Some(Ok(bytes)) => bytes,
            Some(Err(err)) => {
                log::warn!("Could not read PAL4 model-hook HEF {name:?}: {err}");
                return false;
            }
        };
        let file = match fileformats::pal4::eft::EftFile::read(&bytes) {
            Ok(file) => file,
            Err(err) => {
                log::warn!("Could not decode PAL4 model-hook HEF {name:?}: {err:#}");
                return false;
            }
        };
        let particle = file.decode_model_hook_particle();
        let is_particle = particle.is_some();
        if let Some((spec, bias)) = particle
            && let Some(hook) = super::combat::presentation::find_hef_particle_hook(owner)
        {
            let mut effects = self.field_effects.borrow_mut();
            let effects = effects
                .get_or_insert_with(|| FieldEffects::new(loader, self.effect_playback_seq.clone()));
            if effects.player.borrow_mut().attach_hef_particle(
                tag.to_owned(),
                owner,
                hook,
                spec,
                bias,
                &self.scene,
                loader,
            ) {
                return true;
            }
            log::warn!(
                "Unsupported PAL4 field-object HEF particle geometry or emitter in {name:?}"
            );
        }
        if let Some(strip) = parse_hef_strip_system(&bytes) {
            let pairs = weapon_blade_pairs(std::slice::from_ref(owner));
            if pairs.is_empty() {
                return false;
            }
            let mut effects = self.field_effects.borrow_mut();
            let effects = effects
                .get_or_insert_with(|| FieldEffects::new(loader, self.effect_playback_seq.clone()));
            if effects.player.borrow_mut().attach_field_hef_strip(
                &strip,
                owner,
                &pairs,
                &self.scene,
                loader,
            ) {
                return true;
            }
            log::warn!("Could not play PAL4 field-object HEF {name:?}");
        } else if !is_particle {
            log::warn!("Unsupported PAL4 model-hook HEF {name:?}");
        }
        false
    }

    pub(super) fn stop_script_effect_with_object(&self, object_name: &str) {
        if let Some(owner) = self.get_object(object_name) {
            self.drain_object_script_effect(&Self::object_script_effect_tag(&owner), &owner);
        }
    }

    fn drain_object_script_effect(&self, tag: &str, owner: &ComRc<IEntity>) {
        if let Some(group) = self.field_effects.borrow().as_ref() {
            let mut player = group.player.borrow_mut();
            player.drain_tag(tag);
            player.retire_field_hef(tag, owner);
        }
    }

    pub(super) fn update_action_weapons(
        &self,
        loader: &Rc<AssetLoader>,
        session: &Pal4Session,
        slot: usize,
        action: &str,
    ) {
        if !["Z01", "Z03", "Z05", "J31"]
            .iter()
            .any(|clip| action.eq_ignore_ascii_case(clip))
        {
            self.clear_field_weapons(slot);
            return;
        }
        let Some(id) = session.state().equipped_item_at(slot, 0) else {
            return;
        };
        let catalog = session.catalog();
        let Some(equip) = catalog.equipment.get(&id) else {
            log::warn!("Unknown PAL4 field weapon ID {id} for player {slot}");
            return;
        };
        let actor = self.get_player(slot);
        let left = "hook_LHWeapon";
        let right = "hook_RHWeapon";
        let hands: &[(&str, &str)] = match slot {
            Self::ID_YUN_TIANHE | Self::ID_LIU_MENGLI => &[(left, &equip.model)],
            Self::ID_HAN_LINGSHA => &[
                (
                    left,
                    catalog
                        .equipment_lhand_models
                        .get(&id)
                        .unwrap_or(&equip.model),
                ),
                (
                    right,
                    catalog
                        .equipment_rhand_models
                        .get(&id)
                        .unwrap_or(&equip.model),
                ),
            ],
            Self::ID_MURONG_ZIYING => &[(right, &equip.model)],
            _ => unreachable!("invalid PAL4 player slot {slot}"),
        };
        let infusion = session
            .state()
            .equipped_forged_instance(slot, 0)
            .and_then(|instance| instance.magic_prescription)
            .and_then(|recipe| catalog.infusion_weapon_hef(recipe, equip.kind));
        let effects = [
            catalog.equipment_trail_ef1.get(&id).map(String::as_str),
            infusion.or_else(|| catalog.equipment_trail_ef2.get(&id).map(String::as_str)),
        ];
        self.clear_field_weapons(slot);
        for &(hand, asset) in hands {
            let Some(socket) = find_named_child(&actor, hand) else {
                log::warn!(
                    "Missing PAL4 field weapon socket {hand} on {}",
                    actor.name()
                );
                continue;
            };
            let Some(model) = load_weapon_entity(loader, asset, &equip.texture, hand) else {
                log::warn!("Could not load PAL4 field weapon {asset:?}");
                continue;
            };
            model.update_world_transform(&Transform::new());
            let Some(anchor) = find_eft_socket(&model, "hook_hand") else {
                log::warn!("Missing hook_hand on PAL4 field weapon {asset:?}");
                continue;
            };
            // Native hand loaders invert the weapon mount before applying the grip rotations.
            let mut mount =
                Transform::from_matrix(Mat44::inversed(anchor.world_transform().matrix()));
            let right = hand == "hook_RHWeapon";
            let x = if !right && slot == Self::ID_HAN_LINGSHA {
                -90.0_f32
            } else {
                90.0_f32
            };
            mount.rotate_axis_angle(&Vec3::new(1., 0., 0.), x.to_radians());
            if right {
                mount.rotate_axis_angle(&Vec3::new(0., 0., 1.), std::f32::consts::PI);
            }
            model.transform().borrow_mut().set_matrix(*mount.matrix());
            socket.attach(model.clone());
            model.update_world_transform(&socket.world_transform());
            let weapon = FieldWeapon { socket, model };
            let tag = weapon.effect_tag();
            for name in effects
                .into_iter()
                .flatten()
                .filter(|name| !name.is_empty())
            {
                if !self.try_play_field_object_hef(loader, name, &tag, &weapon.model) {
                    log::warn!("Could not register PAL4 field weapon HEF {name:?} on {asset:?}");
                }
            }
            self.field_weapons.borrow_mut()[slot].push(weapon);
        }
    }

    pub(super) fn clear_field_weapons(&self, slot: usize) {
        for weapon in self.field_weapons.borrow_mut()[slot].drain(..) {
            self.drain_object_script_effect(&weapon.effect_tag(), &weapon.model);
            if let Some(model) = weapon
                .socket
                .inner::<CoreEntity>()
                .detach_first(&weapon.model.name())
            {
                model.unload();
            }
        }
    }

    pub(super) fn begin_player_end_action(
        &self,
        slot: usize,
    ) -> Option<impl Fn(&Pal4Scene) -> bool + use<>> {
        let actor = self.try_get_player(slot)?;
        actor_animation_controller(&actor)?
            .inner::<Pal4ActorAnimationController>()
            .release_action_hold_with_rewind();

        Some(move |scene: &Pal4Scene| {
            // Disabled or unloaded actors no longer advance their armature clocks.
            if actor.enabled()
                && let Some(controller) = actor_animation_controller(&actor)
                && !controller
                    .inner::<Pal4ActorAnimationController>()
                    .finish_script_action_at_model_end()
            {
                return false;
            }
            if scene
                .try_get_player(slot)
                .is_some_and(|current| current.ptr_value() == actor.ptr_value())
            {
                scene.clear_field_weapons(slot);
            }
            true
        })
    }

    pub(super) fn start_script_player_motion(&self, slot: usize, animation: Pal4ActorAnimation) {
        self.clear_field_weapons(slot);
        if let Some(controller) = self.get_player_controller(slot) {
            let primary = if matches!(animation, Pal4ActorAnimation::Run) {
                "C03"
            } else {
                "C02"
            };
            let actor = controller.inner::<Pal4ActorAnimationController>();
            if let Err(error) = actor.play_script_ground_move(primary, animation) {
                log::warn!(
                    "PAL4 scripted party move: slot {slot} has no usable {primary} or Z02: {error:#}"
                );
            }
        }
    }

    pub(super) fn select_fast_mode_effect(
        &self,
        loader: &Rc<AssetLoader>,
        owner: Option<&ComRc<IEntity>>,
    ) {
        let mut effects = self.field_effects.borrow_mut();
        if let Some(owner) = owner {
            let group = effects
                .get_or_insert_with(|| FieldEffects::new(loader, self.effect_playback_seq.clone()));
            if !group.player.borrow_mut().play_fast_mode_effect(
                FAST_MODE_EFFECT_TAG,
                owner,
                &self.scene,
                loader,
            ) {
                log::warn!("Could not play PAL4 Fast-mode EFT flash");
            }
        } else if let Some(group) = effects.as_ref() {
            group.player.borrow_mut().stop_tag(FAST_MODE_EFFECT_TAG);
        }
    }

    pub(super) fn start_repeat_touch_effect(
        &self,
        loader: &Rc<AssetLoader>,
        position: Vec3,
        name: &str,
        repeats: i32,
    ) {
        let mut effects = self.field_effects.borrow_mut();
        let effects = effects
            .get_or_insert_with(|| FieldEffects::new(loader, self.effect_playback_seq.clone()));
        if !effects.player.borrow_mut().play_tagged_script_effect(
            super::repeat_touch::EFFECT_TAG,
            name,
            repeats,
            position,
            &self.scene,
            loader,
        ) {
            log::warn!("Could not play PAL4 repeat-touch penalty EFT {name}");
        }
    }

    pub(super) fn open_script_weather(&self, loader: &Rc<AssetLoader>, id: i32) {
        let Some(&name) = SCRIPT_WEATHER_EFFECTS.get(id as usize) else {
            log::debug!("PAL4 giOpenWeather: ignoring unsupported weather ID {id}");
            return;
        };
        let mut effects = self.field_effects.borrow_mut();
        let group = effects
            .get_or_insert_with(|| FieldEffects::new(loader, self.effect_playback_seq.clone()));
        let mut player = group.player.borrow_mut();
        player.drain_tag(SCRIPT_WEATHER_TAG);
        if !player.play_script_weather(SCRIPT_WEATHER_TAG, name, &self.scene, loader) {
            log::warn!("Could not play PAL4 weather EFT {name} (ID {id})");
        }
    }

    pub(super) fn close_script_weather(&self) {
        if let Some(group) = self.field_effects.borrow().as_ref() {
            group.player.borrow_mut().drain_tag(SCRIPT_WEATHER_TAG);
        }
    }

    pub(super) fn stop_repeat_touch_effect(&self) {
        if let Some(effects) = self.field_effects.borrow().as_ref() {
            effects
                .player
                .borrow_mut()
                .drain_tag(super::repeat_touch::EFFECT_TAG);
        }
    }

    pub(super) fn settle_repeat_touch_effect(
        &self,
        leader: usize,
        slow_expired: bool,
        modal_closed: bool,
    ) {
        // Native timed Walk expiry drains before the position write; modal
        // closure is polled after it.
        if !slow_expired {
            self.follow_repeat_touch_effect(leader);
        }
        if slow_expired || modal_closed {
            self.stop_repeat_touch_effect();
        }
    }

    fn follow_repeat_touch_effect(&self, leader: usize) {
        let effects = self.field_effects.borrow();
        let Some(group) = effects.as_ref() else {
            return;
        };
        let mut player = group.player.borrow_mut();
        let tag = super::repeat_touch::EFFECT_TAG;
        if player.has_tag(tag) {
            let position = self.get_player(leader).transform().borrow().position();
            player.update_tag_anchor(tag, position);
        }
    }

    pub(super) fn attach_gob_hand(
        &self,
        loader: &Rc<AssetLoader>,
        actor: &ComRc<IEntity>,
        object: &str,
        effect: &str,
        left: bool,
    ) {
        if object.is_empty() && effect.is_empty() {
            return;
        }
        let prop = if object.is_empty() {
            None
        } else if let Some(prop) = self.enable_object(object, false) {
            Some(prop)
        } else {
            log::debug!("PAL4 hand attachment: unknown GOB {object:?}");
            return;
        };
        let key = (actor.ptr_value() as usize, left);
        if let Some(prop) = &prop {
            let previous = self.gob_hands.borrow().iter().find_map(|(&owner, hand)| {
                hand.prop
                    .as_ref()
                    .filter(|p| p.ptr_value() == prop.ptr_value())?;
                Some(owner)
            });
            if let Some(previous) = previous.filter(|previous| *previous != key) {
                self.clear_gob_hand(previous);
            }
        }
        self.clear_gob_hand(key);

        let weapon = if left {
            "hook_LHWeapon"
        } else {
            "hook_RHWeapon"
        };
        let socket = find_eft_socket(actor, weapon);
        let mut mounted = None;
        let hook = if let Some(prop) = &prop {
            if let (Some(socket), Some(marker)) = (&socket, find_eft_socket(prop, "hook_hand")) {
                let basis = prop.transform();
                let basis = basis.borrow();
                let scale = |i| {
                    let m = basis.matrix();
                    Vec3::new(m[0][i], m[1][i], m[2][i]).norm()
                };
                let mut mount =
                    Transform::from_matrix(Mat44::inversed(marker.transform().borrow().matrix()));
                mount.scale(&Vec3::new(scale(0), scale(1), scale(2)));
                mount.rotate_axis_angle(&Vec3::EAST, std::f32::consts::FRAC_PI_2);
                if !left {
                    mount.rotate_axis_angle(&Vec3::BACK, std::f32::consts::PI);
                }
                drop(basis);
                prop.transform().borrow_mut().set_matrix(*mount.matrix());
                self.scene.inner::<CoreScene>().unlink_root(prop);
                socket.attach(prop.clone());
                super::field_order::FieldClump::set_mounted(prop.inner::<CoreEntity>(), true);
                prop.set_visible(true);
                prop.update_world_transform(&socket.world_transform());
                mounted = Some(socket.clone());
                Some(find_eft_socket(prop, "hook_effect").unwrap_or_else(|| prop.clone()))
            } else {
                log::warn!("PAL4 hand attachment: missing {weapon} or hook_hand for {object:?}");
                None
            }
        } else {
            socket
        };
        let ordered = prop
            .as_ref()
            .filter(|prop| {
                mounted.is_some()
                    && object_component(prop).is_some_and(|component| {
                        component
                            .inner::<Pal4ObjectComponent>()
                            .uses_field_clump_order()
                    })
            })
            .and_then(|prop| {
                let hands = self.gob_hands.borrow();
                let other = hands
                    .get(&(key.0, !left))
                    .filter(|hand| hand.ordered.is_some())
                    .and_then(|hand| hand.prop.as_ref());
                super::field_order::OrderedHeldClump::bind(
                    self.scene.inner::<CoreScene>(),
                    actor,
                    prop,
                    other,
                )
            });
        self.gob_hands.borrow_mut().insert(
            key,
            GobHand {
                prop,
                socket: mounted,
                ordered,
            },
        );
        if let Some(hook) = hook.filter(|_| !effect.is_empty()) {
            let mut effects = self.field_effects.borrow_mut();
            let effects = effects
                .get_or_insert_with(|| FieldEffects::new(loader, self.effect_playback_seq.clone()));
            if !effects.player.borrow_mut().play_actor_hook_effect(
                &actor_hand_effect_tag(actor, left),
                effect,
                hook,
                &self.scene,
                loader,
            ) {
                log::warn!(
                    "Could not attach PAL4 GOB hand EFT {effect:?} to {}",
                    actor.name()
                );
            }
        }
    }

    fn clear_gob_hand(&self, key: (usize, bool)) {
        self.drain_hand_effect(key);
        let Some(hand) = self.gob_hands.borrow_mut().remove(&key) else {
            return;
        };
        if let Some(prop) = hand.prop {
            if let Some(socket) = hand.socket {
                socket.inner::<CoreEntity>().detach_first(&prop.name());
                super::field_order::FieldClump::set_mounted(prop.inner::<CoreEntity>(), false);
                // Keep the named object available to Hide/Show and Reset without restoring its pose.
                self.scene.add_entity(prop.clone());
            }
            prop.set_visible(false);
            prop.set_enabled(false);
        }
    }

    pub(super) fn detach_gob_hands(&self, actor: &ComRc<IEntity>) {
        for left in [false, true] {
            self.clear_gob_hand((actor.ptr_value() as usize, left));
        }
    }

    fn drain_hand_effect(&self, key: (usize, bool)) {
        if let Some(effects) = self.field_effects.borrow().as_ref() {
            effects.player.borrow_mut().drain_tag(&hand_effect_tag(key));
        }
    }

    pub(super) fn attach_script_hand_effect(
        &self,
        loader: &Rc<AssetLoader>,
        actor: &ComRc<IEntity>,
        name: &str,
        left: bool,
    ) {
        let key = (actor.ptr_value() as usize, left);
        self.drain_hand_effect(key);
        if name.is_empty() {
            return;
        }
        let bind = if left {
            "hook_ef_lhand"
        } else {
            "hook_ef_rhand"
        };
        let Some(hook) = super::combat::presentation::find_eft_socket(actor, bind) else {
            return;
        };
        let mut effects = self.field_effects.borrow_mut();
        let effects = effects
            .get_or_insert_with(|| FieldEffects::new(loader, self.effect_playback_seq.clone()));
        if !effects.player.borrow_mut().play_actor_hook_effect(
            &hand_effect_tag(key),
            name,
            hook,
            &self.scene,
            loader,
        ) {
            log::warn!(
                "Could not attach PAL4 field EFT {name:?} to {} ({bind})",
                actor.name()
            );
        }
    }

    pub(super) fn detach_script_hand_effects(&self, actor: &ComRc<IEntity>) {
        for left in [false, true] {
            self.drain_hand_effect((actor.ptr_value() as usize, left));
        }
    }

    pub(super) fn attach_script_bottom_effect(
        &self,
        loader: &Rc<AssetLoader>,
        actor: &ComRc<IEntity>,
        name: &str,
        repeats: i32,
    ) {
        if !actor.enabled() {
            return;
        }
        let Some(hook) = super::combat::presentation::find_eft_socket(actor, "hook_ef_bottom")
        else {
            return;
        };
        self.detach_script_bottom_effect(actor);
        if name.is_empty() {
            return;
        }
        let mut effects = self.field_effects.borrow_mut();
        let effects = effects
            .get_or_insert_with(|| FieldEffects::new(loader, self.effect_playback_seq.clone()));
        if !effects.player.borrow_mut().play_position_bound_effect(
            &script_bottom_effect_tag(actor),
            name,
            repeats,
            true,
            &hook,
            &self.scene,
            loader,
        ) {
            log::warn!(
                "Could not attach PAL4 field EFT {name:?} to {} (hook_ef_bottom)",
                actor.name()
            );
        }
    }

    pub(super) fn detach_script_bottom_effect(&self, actor: &ComRc<IEntity>) {
        if let Some(effects) = self.field_effects.borrow().as_ref() {
            effects
                .player
                .borrow_mut()
                .drain_tag(&script_bottom_effect_tag(actor));
        }
    }

    pub(super) fn refresh_field_pet(
        &mut self,
        loader: &Rc<AssetLoader>,
        requested: bool,
        leader: usize,
    ) -> anyhow::Result<()> {
        if let Some(pet) = self.field_pet.take() {
            self.detach_script_hand_effects(&pet.entity);
            self.scene.remove_entity(&pet.entity);
        }
        if requested
            && leader == Self::ID_YUN_TIANHE
            && self.get_player_controller(leader).is_some()
        {
            let pet = super::field_pet::FieldPet::load(
                loader,
                &self.get_player(leader),
                self.player_interaction_diameters[leader],
            )?;
            self.scene.add_entity(pet.entity.clone());
            self.field_pet = Some(pet);
        }
        Ok(())
    }

    pub(super) fn has_field_pet(&self) -> bool {
        self.field_pet.is_some()
    }

    pub(super) fn reanchor_field_pet(&mut self) {
        let leader = self.get_player(Self::ID_YUN_TIANHE);
        if let Some(pet) = &mut self.field_pet {
            pet.reanchor(
                &leader,
                self.player_interaction_diameters[Self::ID_YUN_TIANHE],
            );
        }
    }

    pub(super) fn update_field_pet(&mut self, delta: f32, mode: super::session::FieldLocomotion) {
        if self.field_pet.is_none() {
            return;
        }
        let leader = self.get_player(Self::ID_YUN_TIANHE);
        if let Some(pet) = &mut self.field_pet {
            pet.follow(
                &leader,
                self.player_interaction_diameters[Self::ID_YUN_TIANHE] * 0.5,
                mode.pet_speed_cap(),
                delta,
            );
        }
    }

    pub(super) fn set_script_actor_visible(&self, actor: &ComRc<IEntity>, visible: bool) {
        self.detach_gob_hands(actor);
        if actor.has_tag(TAG_NPC) {
            self.detach_script_bottom_effect(actor);
        }
        actor.set_visible(visible);
        actor.set_enabled(visible);
        if actor.has_tag(TAG_MONSTER) || actor.has_tag(TAG_NPC) {
            if visible {
                self.start_actor_bottom_effect(actor);
            } else {
                self.stop_actor_bottom_effect(actor);
            }
        }
    }

    pub(super) fn set_script_player_visible(&self, slot: usize, visible: bool) {
        if let Some(actor) = self.try_get_player(slot) {
            self.detach_gob_hands(&actor);
            self.clear_field_weapons(slot);
            if visible {
                actor
                    .inner::<CoreEntity>()
                    .set_user_data::<FieldShadowDisabled>(None);
            }
            self.set_script_actor_visible(&actor, visible);
        }
    }

    pub(super) fn set_actor_visible_with_removal(&mut self, actor: &ComRc<IEntity>, visible: bool) {
        let player_slot = self
            .players
            .borrow()
            .iter()
            .position(|player| player.ptr_value() == actor.ptr_value());
        if let Some(slot) = player_slot {
            self.clear_field_weapons(slot);
        }
        self.set_script_actor_visible(actor, visible);
        if let Some(monster) = self
            .field_monsters
            .iter_mut()
            .find(|monster| monster.entity.ptr_value() == actor.ptr_value())
        {
            monster.script_visible = visible;
            monster.set_ai_state(FieldMonsterAiState::Idle);
            if let Some(game) = &self.game_context {
                let game = game.inner::<Pal4GameContext>();
                game.detach_monster_collision(actor);
                attach_monster_movement_collision(game, monster);
            }
        }
    }

    pub(super) fn start_monster_idle(actor: &ComRc<IEntity>, blend: bool) {
        if actor.has_tag(TAG_MONSTER)
            && let Some(controller) = actor_animation_controller(actor)
        {
            controller
                .inner::<Pal4ActorAnimationController>()
                .start_field_monster_idle(blend);
        }
    }

    fn start_monster_run(actor: &ComRc<IEntity>) {
        if let Some(controller) = actor_animation_controller(actor) {
            controller
                .inner::<Pal4ActorAnimationController>()
                .start_field_monster_run();
        }
    }

    pub(super) fn advance_field_effects(&self, dt: f32, session: &Pal4Session) {
        // The native normal arena pass gates both EFT task clocks and object dispatch.
        if self.waiting_for_arena_ready {
            return;
        }
        // Standalone save draws the field group without advancing it; Property draws its own.
        if session.menu_tab().is_some() {
            if session.field_save_active() {
                self.prepare_frozen_field_effect_draws();
            }
            return;
        }
        let objects: Vec<_> = self
            .object_entities()
            .into_iter()
            .filter_map(|entity| {
                let component = object_component(&entity)?;
                Some((entity, component))
            })
            .collect();
        super::world_effect::advance_scene_effects(
            objects.iter().filter_map(|(entity, component)| {
                let effect = component.inner::<Pal4ObjectComponent>().effect.borrow_mut();
                RefMut::filter_map(effect, Option::as_mut)
                    .ok()
                    .map(|effect| (entity, effect))
            }),
            dt,
            &self.effect_playback_seq,
            |advance_objects| self.tick_field_effects(dt, advance_objects),
        );
        // The arena writes the camera target after the EFT manager update.
        if let Some(target) = session.state().camera_target()
            && let Some(group) = self.field_effects.borrow().as_ref()
        {
            group
                .player
                .borrow_mut()
                .update_tag_anchor(SCRIPT_WEATHER_TAG, target);
        }
    }

    pub(super) fn prepare_frozen_field_effect_draws(&self) {
        if let Some(effects) = self.field_effects.borrow().as_ref() {
            let mut player = effects.player.borrow_mut();
            player.set_clip_distance(self.applied_clip_distance.get());
            player.prepare_effect_draws(self.scene.camera().transform().position());
        }
    }

    #[cfg(test)]
    pub(super) fn test_field_deferred_atomic_sources(
        &self,
    ) -> HashMap<*const std::ffi::c_void, (String, String)> {
        self.field_effects
            .borrow()
            .as_ref()
            .unwrap()
            .player
            .borrow()
            .test_deferred_atomic_sources()
    }

    #[cfg(all(test, target_os = "windows"))]
    pub(super) fn test_field_effect_frame(&self, tag: &str) -> Option<Mat44> {
        let group = self.field_effects.borrow();
        let effects = group.as_ref()?.player.borrow();
        effects
            .test_root_frames()
            .find_map(|(name, frame)| (name == Some(tag)).then_some(frame))
    }

    fn tick_field_effects(
        &self,
        dt: f32,
        advance_bounded_objects: &mut dyn FnMut(super::world_effect::FieldEffectPass),
    ) -> super::world_effect::FieldEffectView {
        use super::world_effect::{FieldEffectPass, FieldEffectView};
        let view = self.scene.camera().transform().clone();
        let effects = self.field_effects.borrow();
        let distance = self.applied_clip_distance.get();
        let incoming = FieldEffectView::from_camera(&view, distance);
        let Some(effects) = effects.as_ref() else {
            advance_bounded_objects(FieldEffectPass::RootTasksBefore(u64::MAX));
            advance_bounded_objects(FieldEffectPass::PollDetached);
            advance_bounded_objects(FieldEffectPass::ObjectsBefore(u64::MAX));
            return incoming;
        };
        let mut player = effects.player.borrow_mut();
        player.set_clip_distance(distance);
        player.update_field_frame(
            dt,
            (incoming.right, incoming.up),
            EftCameraPose::from_view(&view),
            advance_bounded_objects,
        );
        if let Some(pose) = player.active_camera {
            pose.apply_to_view(self.scene.camera_mut().transform_mut());
        }
        let camera = self.scene.camera();
        let view = camera.transform();
        player.prepare_effect_draws(view.position());
        FieldEffectView::from_camera(view, distance)
    }

    pub(crate) fn sync_camera_clip_distance(&self, distance: f32) {
        if !distance.is_finite() || distance < 0. || self.applied_clip_distance.get() == distance {
            return;
        }
        for entity in self.scene.find_entities_by_tag(TAG_OBJECT) {
            super::platforms::update_entity_camera_clip_distance(&entity, distance);
        }
        self.applied_clip_distance.set(distance);
    }

    pub(super) fn set_party_collision(&self, slot: usize, attach: bool) {
        let Some(game) = &self.game_context else {
            return;
        };
        let game = game.inner::<Pal4GameContext>();
        if !attach {
            game.detach_party_collision(slot);
            return;
        }
        if game.has_party_collision(slot) {
            return;
        }
        let Some(actor) = self.try_get_player(slot) else {
            return;
        };
        let Some(controller) = actor_animation_controller(&actor) else {
            return;
        };
        let (model, loader) = controller
            .inner::<Pal4ActorAnimationController>()
            .model_asset();
        match loader.load_actor_collision_atomics(&actor, model) {
            Ok(atomics) => game.attach_party_collision(slot, &actor, atomics),
            Err(error) => {
                log::warn!("PAL4 party collision for slot {slot}, model {model}: {error:#}")
            }
        }
    }

    pub(super) fn publish_party_collision_gates(&self) {
        if let Some(game) = &self.game_context {
            game.inner::<Pal4GameContext>()
                .publish_party_collision_gates(self.applied_clip_distance.get());
        }
    }
}

impl Pal4Scene {
    pub(crate) fn advance_world_mechanisms(&self, delta_sec: f32) {
        if !delta_sec.is_finite() || delta_sec <= 0. {
            return;
        }
        for entity in self.scene.find_entities_by_tag(TAG_OBJECT) {
            if !entity.enabled() {
                continue;
            }
            let Some(component) = object_component(&entity) else {
                continue;
            };
            let component = component.inner::<Pal4ObjectComponent>();
            if let Some(speed) = component.continuous_rotation {
                // Native task 18 applies relative yaw = speed * frame seconds.
                entity.transform().borrow_mut().rotate_axis_angle_local(
                    &Vec3::UP,
                    (speed * delta_sec).rem_euclid(360.).to_radians(),
                );
                entity
                    .inner::<radiance::scene::CoreEntity>()
                    .mark_deferred_frame();
            }
        }
    }

    pub fn get_player(&self, player_id: usize) -> ComRc<IEntity> {
        self.players.borrow()[player_id].clone()
    }

    pub(super) fn try_get_player(&self, player_id: usize) -> Option<ComRc<IEntity>> {
        self.players.borrow().get(player_id).cloned()
    }

    #[cfg(test)]
    pub(super) fn replace_player_for_test(&self, slot: usize, actor: ComRc<IEntity>) {
        self.players.borrow_mut()[slot] = actor;
    }

    pub(super) fn random_placement_blocked(&self, point: Vec3) -> bool {
        placement_blocked(&self.placement_blockers, point)
    }

    pub(super) fn reload_player_costume(
        &mut self,
        loader: &Rc<AssetLoader>,
        slot: usize,
        alternate: bool,
    ) -> anyhow::Result<Option<ComRc<IEntity>>> {
        if slot >= 3 {
            return Ok(None);
        }
        let player = self.get_player_metadata(slot);
        let model = player.costume_model(alternate);
        let outgoing = self.get_player(slot);
        let controller = actor_animation_controller(&outgoing)
            .ok_or_else(|| anyhow::anyhow!("No loaded PAL4 player in slot {slot}"))?;
        if controller
            .inner::<Pal4ActorAnimationController>()
            .model_asset()
            .0
            == model
        {
            return Ok(None);
        }

        let incoming = loader.load_actor(&outgoing.name(), model, None)?;
        actor_animation_controller(&incoming)
            .expect("loaded PAL4 actor lacks an animation controller")
            .inner::<Pal4ActorAnimationController>()
            .initialize_authored_default_animation()?;
        incoming
            .transform()
            .borrow_mut()
            .set_matrix(*outgoing.transform().borrow().matrix());
        incoming.set_visible(outgoing.visible());
        incoming.set_enabled(outgoing.enabled());
        for tag in outgoing.tags() {
            incoming.add_tag(&tag);
        }

        self.set_party_collision(slot, false);
        self.detach_gob_hands(&outgoing);
        self.clear_field_weapons(slot);
        self.detach_script_bottom_effect(&outgoing);
        if let Some(parent) = &self.party_root {
            incoming.update_world_transform(&parent.world_transform());
            parent
                .inner::<CoreEntity>()
                .replace_child(&outgoing, incoming.clone());
        } else {
            incoming.update_world_transform(&Transform::new());
            self.scene.remove_entity(&outgoing);
            self.scene.add_entity(incoming.clone());
        }
        self.player_interaction_diameters[slot] = loader.actor_interaction_diameter(model);
        if let Some(game) = &self.game_context {
            let game = game.inner::<Pal4GameContext>();
            game.set_player_diameters(self.player_interaction_diameters);
            if self.actor_controller.is_some() {
                if game.leader_index().get() == slot {
                    game.reset_field_animation_rate(slot);
                }
                bind_field_player(game, slot, &incoming);
            }
        }
        self.players.borrow_mut()[slot] = incoming;
        Ok(Some(outgoing))
    }

    pub(super) fn alternate_player_costumes(&self) -> [bool; 3] {
        std::array::from_fn(|slot| {
            self.get_player_controller(slot).is_some_and(|controller| {
                controller
                    .inner::<Pal4ActorAnimationController>()
                    .model_asset()
                    .0
                    == self.get_player_metadata(slot).costume_model(true)
            })
        })
    }

    /// Single party-wide actor controller, or `None` for the empty
    /// scene / when no factory was installed.
    pub fn actor_controller(&self) -> Option<ComRc<IPal4ActorController>> {
        self.actor_controller.clone()
    }

    pub(super) fn reset_keyboard_walk(&self) {
        if let Some(controller) = &self.actor_controller {
            controller
                .inner::<Pal4PartyController>()
                .reset_keyboard_walk();
        }
    }

    pub(super) fn set_waiting_for_arena_ready(&mut self, waiting: bool) {
        self.waiting_for_arena_ready = waiting;
        self.scene.inner::<CoreScene>().set_visible(!waiting);
    }

    pub(super) fn set_active_leader(&mut self, previous: usize, player_id: usize, in_team: bool) {
        // The native leader swap removes only the outgoing actor, and only if
        // the destination is in the party. Insertion does not clear its hands.
        if in_team
            && previous != player_id
            && let Some(actor) = self.players.borrow().get(previous)
        {
            self.detach_gob_hands(actor);
            self.clear_field_weapons(previous);
        }
        if let Some(ctx) = &self.game_context {
            ctx.inner::<Pal4GameContext>().set_current_leader(player_id);
        }
        if self.try_get_player(player_id).is_some() {
            for monster in &mut self.field_monsters {
                if monster.script_visible && monster.ai_state == FieldMonsterAiState::Chasing {
                    monster.navigation.target_slot = Some(player_id);
                }
            }
        }
    }

    /// Consume the wrapper and return only its inner `ComRc<IScene>`.
    /// Used by the editor's read-only scene preview, which needs the
    /// loaded scene but none of the gameplay-side fields. All loaded
    /// entities (NPCs, GOB objects, floor/wall/BSP, …) are retained by
    /// the scene itself via `add_entity` — and are discoverable through
    /// their role tags — so they stay alive for the lifetime of the
    /// returned `IScene`.
    pub fn into_inner_scene(self) -> ComRc<IScene> {
        for object in self.world_gobs.values() {
            if let WorldGob::Sound(_, sound) = object {
                sound
                    .inner::<AudioSourceComponent>()
                    .set_manual_schedule(false);
            }
        }
        self.scene
    }

    pub fn get_npc(&self, name: &str) -> Option<ComRc<IEntity>> {
        self.scene.find_entity_by_tag_and_name(TAG_NPC, name)
    }

    pub(super) fn npc_reset_facing(&self, name: &str) -> Option<(ComRc<IEntity>, f32)> {
        Some((self.get_npc(name)?, *self.npc_authored_yaws.get(name)?))
    }

    pub(super) fn has_npc_pedestrian(&self, npc: &ComRc<IEntity>) -> bool {
        self.npc_pedestrians
            .iter()
            .any(|(entity, _, _)| entity.ptr_value() == npc.ptr_value())
    }

    pub(super) fn set_npc_behavior_paused(&mut self, name: &str, paused: bool) {
        let Some(npc) = self.get_npc(name) else {
            return;
        };
        if !paused {
            self.restart_npc_behavior(&npc);
            return;
        }
        let Some(pedestrian) = self.npc_pedestrian_mut(&npc) else {
            return;
        };
        pedestrian.pause();
        if let Some(controller) = actor_animation_controller(&npc)
            && let Err(error) = controller
                .inner::<Pal4ActorAnimationController>()
                .play_npc_pause_idle()
        {
            log::warn!("giNpcPauseBeh: could not start C01/Z01 for {name:?}: {error:#}");
        }
    }

    pub(super) fn restart_npc_behavior(&mut self, npc: &ComRc<IEntity>) {
        if let Some(pedestrian) = self.npc_pedestrian_mut(npc) {
            pedestrian.restart();
        }
    }

    fn npc_pedestrian_mut(&mut self, npc: &ComRc<IEntity>) -> Option<&mut Pedestrian> {
        self.npc_pedestrians
            .iter_mut()
            .find(|(entity, _, _)| entity.ptr_value() == npc.ptr_value())
            .map(|(_, pedestrian, _)| pedestrian)
    }

    pub(super) fn tick_npc_pedestrians(&mut self, delta: f32, floor_diameter: &mut Option<f32>) {
        if self.waiting_for_arena_ready || self.npc_pedestrians.is_empty() {
            return;
        }
        let collision = self.scene.collision_world();
        let collision = collision.inner::<CollisionWorldComponent>();
        for (entity, pedestrian, diameter) in &mut self.npc_pedestrians {
            pedestrian.publish(entity, delta, |position| {
                if floor_diameter.is_none() && diameter.is_finite() && *diameter > 0. {
                    *floor_diameter = Some(*diameter);
                }
                floor_diameter.map_or(position, |diameter| {
                    npc_behavior::resolve_floor(position, diameter, |origin| {
                        collision.static_floor_depth(&origin)
                    })
                })
            });
        }
    }

    pub(super) fn create_script_npc(
        &self,
        loader: &Rc<AssetLoader>,
        name: &str,
        model: &str,
        position: Vec3,
    ) -> anyhow::Result<()> {
        if self.get_npc(name).is_some() {
            return Ok(());
        }
        anyhow::ensure!(
            !name.is_empty() && !model.is_empty(),
            "empty NPC name or model"
        );
        anyhow::ensure!(
            position.x.is_finite() && position.y.is_finite() && position.z.is_finite(),
            "non-finite NPC position"
        );
        let npc = loader.load_actor(name, model, None)?;
        if let Some(controller) = actor_animation_controller(&npc) {
            if let Err(error) = controller
                .inner::<Pal4ActorAnimationController>()
                .initialize_authored_default_animation()
            {
                log::warn!(
                    "Could not load initial PAL4 dynamic NPC animation for {model:?}: {error:#}"
                );
            }
        }
        npc.transform().borrow_mut().set_position(&position);
        npc.add_tag(TAG_NPC);
        self.scene.add_entity(npc.clone());
        self.start_actor_bottom_effect(&npc);
        Ok(())
    }

    pub(super) fn delete_script_npc(&mut self, name: &str) -> Option<ComRc<IEntity>> {
        let npc = self.get_npc(name)?;
        self.set_script_actor_visible(&npc, false);
        self.npc_talk.remove(name);
        self.npc_pedestrians
            .retain(|(entity, _, _)| entity.ptr_value() != npc.ptr_value());
        npc.remove_tag(TAG_NPC);
        self.scene.remove_entity(&npc);
        Some(npc)
    }

    pub fn get_monster(&self, name: &str) -> Option<ComRc<IEntity>> {
        self.field_monsters
            .iter()
            .find(|m| m.name.eq_ignore_ascii_case(name))
            .map(|m| m.entity.clone())
            .or_else(|| self.scene.find_entity_by_tag_and_name(TAG_MONSTER, name))
    }

    fn script_monster(&self, name: &str) -> Option<&FieldMonster> {
        self.field_monsters
            .iter()
            .find(|monster| monster.name == name)
    }

    pub(super) fn script_monster_visible(&self, name: &str) -> bool {
        self.script_monster(name)
            .is_some_and(|monster| monster.script_visible)
    }

    pub(super) fn script_monster_actor(&self, name: &str) -> Option<ComRc<IEntity>> {
        self.script_monster(name)
            .map(|monster| monster.entity.clone())
    }

    pub(super) fn set_script_monster_visible(&mut self, name: &str, visible: bool, reinsert: bool) {
        let Some(actor) = self.script_monster_actor(name) else {
            log::debug!("PAL4 monster visibility setter: no field monster named {name:?}");
            return;
        };
        self.set_monster_entity_visible(&actor, visible, reinsert);
    }

    fn set_monster_entity_visible(
        &mut self,
        actor: &ComRc<IEntity>,
        visible: bool,
        reinsert: bool,
    ) {
        // Slot 120 unbinds behavior on hide; slot 145 only removes the actor.
        if !visible
            && !reinsert
            && let Some(monster) = self
                .field_monsters
                .iter_mut()
                .find(|monster| monster.entity.ptr_value() == actor.ptr_value())
        {
            if monster.navigation.authored_pose.is_some() {
                monster
                    .entity
                    .transform()
                    .borrow_mut()
                    .set_position(&monster.home_position);
            }
            monster.skill_state = FieldMonsterSkillState::Normal;
        }
        if !visible || reinsert {
            self.set_actor_visible_with_removal(actor, visible);
        } else {
            if let Some(monster) = self
                .field_monsters
                .iter_mut()
                .find(|monster| monster.entity.ptr_value() == actor.ptr_value())
            {
                monster.script_visible = true;
                if let Some(game) = &self.game_context {
                    attach_monster_movement_collision(game.inner::<Pal4GameContext>(), monster);
                }
            }
            actor.set_visible(true);
            actor.set_enabled(true);
            self.start_actor_bottom_effect(actor);
        }
        // Only giMonsterSetHide on removal, or either setter on show, clears suppression.
        if (visible || !reinsert)
            && let Some(monster) = self
                .field_monsters
                .iter_mut()
                .find(|m| m.entity.ptr_value() == actor.ptr_value())
        {
            monster.set_ai_state(FieldMonsterAiState::Idle);
            monster.pursuit_suppressed = false;
        }
        if visible {
            Self::start_monster_idle(actor, false);
            self.rebind_monster_placement(actor);
        }
    }

    pub(super) fn rebind_monster_placement(&mut self, actor: &ComRc<IEntity>) {
        if let Some(monster) = self.field_monsters.iter_mut().find(|monster| {
            monster.entity.ptr_value() == actor.ptr_value()
                && monster.navigation.authored_pose.is_some()
        }) {
            monster.restore_authored_pose();
            monster.set_ai_state(FieldMonsterAiState::Idle);
            monster.pursuit_suppressed = false;
            monster.skill_state = FieldMonsterSkillState::Normal;
        }
    }

    pub fn stop_monster_pursuit(&mut self) {
        for m in &mut self.field_monsters {
            m.pursuit_suppressed = true;
        }
        self.interrupt_field_monster_pursuit();
    }

    pub fn apply_encounter_result(
        &mut self,
        monster_name: &str,
        outcome: super::combat::BattleOutcome,
    ) {
        let Some(m) = self
            .field_monsters
            .iter_mut()
            .find(|m| m.name.eq_ignore_ascii_case(monster_name))
        else {
            return;
        };
        m.set_ai_state(FieldMonsterAiState::Idle);
        match outcome {
            super::combat::BattleOutcome::Victory => {
                m.defeated = true;
                m.script_visible = false;
                m.entity.set_visible(false);
                m.entity.set_enabled(false);
                let entity = m.entity.clone();
                if let Some(game) = &self.game_context {
                    game.inner::<Pal4GameContext>()
                        .detach_monster_collision(&entity);
                }
                self.stop_actor_bottom_effect(&entity);
            }
            super::combat::BattleOutcome::Fled => {
                Self::start_monster_idle(&m.entity, false);
                m.flee_cooldown_sec = 3.0;
            }
            _ => {}
        }
    }

    pub(super) fn interrupt_field_monster_pursuit(&mut self) {
        for monster in &mut self.field_monsters {
            if monster.ai_state == FieldMonsterAiState::Chasing && !monster.is_snared() {
                monster.set_ai_state(FieldMonsterAiState::Returning);
            }
        }
    }

    fn signpost_layer(&self, loader: &Rc<AssetLoader>) -> Rc<FieldSignpostLayer> {
        self.signpost_layer
            .borrow_mut()
            .get_or_insert_with(|| {
                Rc::new(FieldSignpostLayer {
                    scene: self.scene.clone(),
                    effects: self
                        .field_effects
                        .borrow_mut()
                        .get_or_insert_with(|| {
                            FieldEffects::new(loader, self.effect_playback_seq.clone())
                        })
                        .clone(),
                })
            })
            .clone()
    }

    pub(super) fn place_field_signpost(
        &self,
        session: &Pal4Session,
        loader: &Rc<AssetLoader>,
        position: Vec3,
    ) {
        let Some(model) = loader.load_object("Signpost", "gamedata/PALObject/M001/", "M001") else {
            return;
        };
        model.transform().borrow_mut().set_position(&position);
        let mut signposts = session.field_signposts();
        if signposts.len() == SIGNPOST_LIMIT {
            signposts.pop_front();
        }
        let mut signpost = FieldSignpost {
            model,
            position,
            layer: Weak::new(),
        };
        signpost.attach(&self.signpost_layer(loader), Some("M_001"));
        signposts.push_back(signpost);
    }

    pub(super) fn hide_ga_skill_objects(&mut self, session: &Pal4Session) {
        // Slot 179 destroys timed sources without running their expiry sweeps.
        if let Some(effects) = self.field_effects.get_mut() {
            let mut player = effects.player.borrow_mut();
            for record in &self.field_skill_records {
                record.drain_effect(Some(&mut player));
            }
        }
        for record in self.field_skill_records.drain(..) {
            if let Some(model) = record.snare_model {
                self.scene.remove_entity(&model);
            }
        }
        for snare in self.retiring_snares.drain(..) {
            self.scene.remove_entity(&snare.entity);
        }
        for signpost in session.field_signposts().iter_mut() {
            signpost.detach();
        }
    }

    pub(super) fn show_field_signposts(&self, session: &Pal4Session, loader: &Rc<AssetLoader>) {
        let mut signposts = session.field_signposts();
        if signposts.is_empty() {
            return;
        }
        let layer = self.signpost_layer(loader);
        for signpost in signposts.iter_mut() {
            // Slot 180 replaces only an effect that still has a live handle.
            let effect = signpost.has_effect().then_some("Signpost");
            signpost.attach(&layer, effect);
        }
    }

    pub(super) fn use_field_skill_with_presentation(
        &mut self,
        session: &mut Pal4Session,
        loader: &Rc<AssetLoader>,
        origin: Vec3,
    ) -> Option<&'static str> {
        let role = self.use_field_skill(session, origin)?;
        if role == SNARE_ROLE {
            if let Some(model) =
                loader.load_object("Field snare", SNARE_MODEL_FOLDER, SNARE_MODEL_STEM)
            {
                model.transform().borrow_mut().set_position(&origin);
                if let Some(armature) = object_armature(&model) {
                    match loader.load_object_start_action(SNARE_MODEL_FOLDER, SNARE_MODEL_STEM) {
                        Ok((alias, action)) => {
                            play_object_animation_clip(
                                &model, &armature, &alias, &action, 1, true, true,
                            );
                        }
                        Err(error) => {
                            log::warn!(
                                "PAL4 field snare: could not load initial action: {error:#}"
                            );
                        }
                    }
                }
                self.scene.add_entity(model.clone());
                self.field_skill_records.last_mut().unwrap().snare_model = Some(model);
            }
            return Some("WF032");
        }
        match role {
            TREASURE_ROLE => return Some("WF033"),
            ORE_ROLE => return Some("WF035"),
            ENTHRALL_ROLE => {}
            _ => unreachable!("admitted PAL4 field skill has no presentation for role {role}"),
        }
        let tag = format!("field-skill:enthrall:{}", self.next_field_skill_effect);
        self.next_field_skill_effect += 1;
        let effects = self
            .field_effects
            .get_mut()
            .get_or_insert_with(|| FieldEffects::new(loader, self.effect_playback_seq.clone()));
        if effects.player.borrow_mut().play_field_skill_effect(
            &tag,
            "Enthrall",
            origin,
            &self.scene,
            loader,
        ) {
            self.field_skill_records.last_mut().unwrap().effect_tag = Some(tag);
        } else {
            log::warn!("PAL4 field skill: could not start Enthrall EFT");
        }
        Some("WF034")
    }

    fn use_field_skill(
        &mut self,
        session: &mut super::session::Pal4Session,
        origin: Vec3,
    ) -> Option<usize> {
        let role = session.state().leader();
        let cost = match role {
            SNARE_ROLE => SNARE_COST,
            TREASURE_ROLE | ORE_ROLE => REVEAL_COST,
            ENTHRALL_ROLE => ENTHRALL_COST,
            _ => return None,
        };
        let Some(player) = session.state().player(role) else {
            log::warn!("PAL4 field skill: active role {role} has no player state");
            return None;
        };
        if player.rage < cost {
            if let Some(text) = session.catalog().game_strings.get(&108) {
                session.show_timed_field_notice(text.clone(), 2.);
            } else {
                log::warn!("PAL4 field skill: missing GameString 108");
            }
            return None;
        }
        let rage = (player.rage - cost).clamp(0, 100);
        session.state_mut().player_mut(role).rage = rage;
        if let Some(reveal) = FieldReveal::for_role(role) {
            self.sweep_field_reveal(reveal, true);
        }
        self.field_skill_records.push(FieldSkillRecord {
            role,
            origin,
            elapsed: 0.,
            consumed: false,
            effect_tag: None,
            snare_model: None,
        });
        Some(role)
    }

    pub(super) fn field_minimap_icons(&self, group: u32) -> impl Iterator<Item = (f32, f32)> + '_ {
        self.field_minimap_icons
            .get(&group)
            .into_iter()
            .flat_map(|icons| icons.values().copied())
    }

    pub(super) fn refresh_authored_minimap_icons(&self) {
        let mut icons = self.authored_minimap_icons.borrow_mut();
        icons.clear();
        for entity in self.object_entities() {
            let Some(component) = object_component(&entity) else {
                continue;
            };
            let object = component.inner::<Pal4ObjectComponent>();
            if let Some(sprite) = authored_minimap_sprite(object.minimap_marker())
                && object.active.get()
                && object.has_remaining_research()
            {
                let position = entity.transform().borrow().position();
                icons.insert(
                    gob_name_key(&object.entry().name).to_vec(),
                    (sprite, (position.x, position.z)),
                );
            }
        }
    }

    pub(super) fn authored_minimap_icons(&self) -> std::cell::Ref<'_, AuthoredMinimapIcons> {
        self.authored_minimap_icons.borrow()
    }

    pub(super) fn authored_minimap_hint_id(&self, key: &[u8]) -> Option<i32> {
        let component = self.object_entities().iter().find_map(|entity| {
            let component = object_component(entity)?;
            let entry = component.inner::<Pal4ObjectComponent>().entry();
            let matches = gob_name_key(&entry.name) == key;
            matches.then_some(component)
        })?;
        component
            .inner::<Pal4ObjectComponent>()
            .entry()
            .get_property(GobFixedProperty::HINT)
            .and_then(GobProperty::value_i32)
            .filter(|&id| id >= 0)
    }

    fn sweep_field_reveal(&mut self, reveal: FieldReveal, start: bool) {
        let objects = self.object_entities();
        let icons = self.field_minimap_icons.entry(reveal.group()).or_default();
        for entity in objects {
            let Some(component) = object_component(&entity) else {
                continue;
            };
            let object = component.inner::<Pal4ObjectComponent>();
            let entry = object.entry();
            if entry
                .get_property(GobFixedProperty::MARKER)
                .and_then(GobProperty::value_i32)
                != Some(reveal.marker())
                || entry.is_initially_hidden()
            {
                continue;
            }
            let active = object.active.get();
            // Inactive treasure skips cleanup; inactive ore removes its row.
            if reveal == FieldReveal::Treasure && !active {
                continue;
            }
            let name = gob_name_key(&entry.name);
            if start && active && object.research_enabled.get() && object.has_remaining_research() {
                icons.entry(name.to_vec()).or_insert_with(|| {
                    // Like the GOB's native +0xac, this pose already includes
                    // gameplay writes from this tick, before scene publication.
                    let position = entity.transform().borrow().position();
                    (position.x, position.z)
                });
            } else {
                icons.remove(name);
            }
        }
    }

    /// Advances field monster sight-cone detection, pursuit/return-home
    /// AI, and checks contact encounter triggers (including PAL4 sneak-attack
    /// `偷袭` / ambush `被偷袭` classification and nearby-group chain battles
    /// `连战`) against the active party leader's position & facing.
    pub fn update_field_monsters(
        &mut self,
        delta_sec: f32,
        leader_pos: Vec3,
        leader_forward: Option<Vec3>,
        can_trigger_encounter: bool,
        combat_catalog: Option<&super::combat::catalog::CombatCatalog>,
    ) -> Option<super::session::PendingBattleRequest> {
        if !delta_sec.is_finite() || delta_sec <= 0.0 {
            return None;
        }

        let mut encounter = None;
        let game = self
            .game_context
            .as_ref()
            .map(|g| g.inner::<Pal4GameContext>());
        let leader_slot = game.map(|game| game.leader_index().get());
        let leap_owns_movement = game.is_some_and(Pal4GameContext::leap_owns_movement);
        let players = self.players.borrow();
        let leader = game.zip(leader_slot).and_then(|(game, slot)| {
            let actor = players.get(slot)?;
            let center = game.player_local_center(slot).map_or(leader_pos, |center| {
                super::effect_particles::transform_point(
                    actor.transform().borrow().matrix(),
                    center,
                )
            });
            Some((actor.visible(), game.player_diameters()[slot], center))
        });
        let collision = self.scene.collision_world();
        let collision = collision.inner::<CollisionWorldComponent>();

        for contact in game
            .into_iter()
            .flat_map(Pal4GameContext::take_monster_contacts)
        {
            let Some(game) = game.filter(|game| game.admits_monster_movement_contact()) else {
                break;
            };
            let Some(idx) = self.field_monsters.iter().position(|monster| {
                monster.entity.ptr_value() == contact.actor.ptr_value()
                    && monster.script_visible
                    && !monster.defeated
                    && monster.flee_cooldown_sec <= 0.
            }) else {
                continue;
            };
            if self.field_monsters[idx].monster_ids.is_empty() {
                self.field_monsters[idx].retire_on_script_contact(game);
            } else if self.field_monsters[idx].contact_script.is_none() {
                use super::combat::EncounterAdvantage;
                let advantage = contact.player_forward.or(leader_forward).map_or(
                    EncounterAdvantage::Normal,
                    |leader_forward| {
                        // Retail reverses the camera styles, not the StartType values.
                        classify_field_encounter_advantage(
                            contact.monster_pos,
                            Some(contact.monster_forward),
                            contact.player_pos,
                            leader_forward,
                        )
                    },
                );
                encounter = Some(self.collect_field_encounter(idx, advantage, combat_catalog));
                self.field_monsters[idx].set_ai_state(FieldMonsterAiState::Idle);
                break;
            }
        }

        for idx in 0..self.field_monsters.len() {
            let m = &mut self.field_monsters[idx];
            if m.defeated || !m.script_visible {
                continue;
            }
            let navigation = self.npc_floor.as_deref().zip(m.navigation.radius);
            let (target_pos, target_forward, target_visible) = m
                .navigation
                .target_slot
                .filter(|slot| Some(*slot) != leader_slot)
                .and_then(|slot| players.get(slot))
                .map_or(
                    (
                        leader_pos,
                        leader_forward,
                        leader.is_none_or(|(visible, _, _)| visible),
                    ),
                    |actor| {
                        let transform = actor.transform();
                        let transform = transform.borrow();
                        (
                            transform.position(),
                            Some(actor_forward(transform.matrix())),
                            actor.visible(),
                        )
                    },
                );
            if let FieldMonsterSkillState::Snared { elapsed } = &mut m.skill_state {
                let total = f64::from(*elapsed) + f64::from(delta_sec);
                if total > SNARE_DURATION {
                    m.skill_state = FieldMonsterSkillState::Normal;
                    if m.ai_state != FieldMonsterAiState::Idle
                        && let Some((floor, radius)) = navigation
                    {
                        if m.ai_state == FieldMonsterAiState::Chasing {
                            m.request_chase_route(
                                floor,
                                radius,
                                target_visible.then_some(target_pos),
                            );
                        }
                        m.navigation.return_route_attempted = false;
                        m.prepare_return_route(floor, radius);
                    }
                } else {
                    *elapsed = total as f32;
                }
                // The native state-1 branch skips pursuit/contact and the scan even on expiry.
                continue;
            }
            let cur_pos = m.entity.transform().borrow().position();
            if m.flee_cooldown_sec > 0.0 {
                m.flee_cooldown_sec = (m.flee_cooldown_sec - delta_sec).max(0.0);
                scan_field_skill_contact(&mut self.field_skill_records, cur_pos, m);
                continue;
            }

            if m.advance_pursuit_clock(delta_sec) {
                let pos = m.entity.transform().borrow().position();
                scan_field_skill_contact(&mut self.field_skill_records, pos, m);
                continue;
            }
            if m.ai_state != FieldMonsterAiState::Idle {
                Self::start_monster_run(&m.entity);
            }
            if m.settle_pursuit_return() {
                let pos = m.entity.transform().borrow().position();
                scan_field_skill_contact(&mut self.field_skill_records, pos, m);
                continue;
            }
            let dx = target_pos.x - cur_pos.x;
            let dz = target_pos.z - cur_pos.z;
            let dist = super::native_math::vector_length(Vec3::new(dx, 0., dz));
            let reached_pursuit_limit = m.ai_state == FieldMonsterAiState::Chasing
                && m.navigation.anchor.is_some_and(|anchor| {
                    pursuit_distance_xz(cur_pos, anchor) >= FIELD_MONSTER_PURSUIT_LIMIT
                });
            let chase_admitted = m.ai_state == FieldMonsterAiState::Chasing
                && can_trigger_encounter
                && !m.pursuit_suppressed
                && !reached_pursuit_limit;
            let mut route_prepared = false;
            if chase_admitted && let Some((floor, radius)) = navigation {
                // A failed native refresh clears the target before the contact test.
                m.prepare_floor_route(
                    floor,
                    radius,
                    delta_sec,
                    target_visible.then_some(target_pos),
                );
                route_prepared = true;
            }

            if m.ai_state == FieldMonsterAiState::Chasing
                && chase_admitted
                && !leap_owns_movement
                && (f64::from(dist)
                    <= f64::from(m.navigation.radius.unwrap_or(0.))
                        + f64::from(FIELD_MONSTER_CONTACT_PADDING))
            {
                if m.monster_ids.is_empty() {
                    if game.is_some_and(|game| m.retire_on_script_contact(game)) {
                        scan_field_skill_contact(&mut self.field_skill_records, cur_pos, m);
                        continue;
                    }
                } else if encounter.is_none() {
                    let advantage = classify_field_encounter_advantage(
                        target_pos,
                        target_forward,
                        cur_pos,
                        actor_forward(m.entity.transform().borrow().matrix()),
                    );
                    // 0x43331d collects the primary and chained rows before the
                    // triggering monster's tail scan at 0x43343f.
                    encounter = Some(self.collect_field_encounter(idx, advantage, combat_catalog));
                    self.field_monsters[idx].set_ai_state(FieldMonsterAiState::Idle);
                    scan_field_skill_contact(
                        &mut self.field_skill_records,
                        cur_pos,
                        &mut self.field_monsters[idx],
                    );
                    continue;
                }
            }

            if !route_prepared
                && m.ai_state == FieldMonsterAiState::Idle
                && !m.pursuit_suppressed
                && can_trigger_encounter
                && dist <= m.alert_radius
                && leader.is_none_or(|(visible, diameter, _)| {
                    visible && (leader_pos.y - cur_pos.y).abs() < diameter
                })
            {
                let monster_center = m.alert_center(cur_pos);
                let target = leader.map_or(leader_pos, |(_, _, center)| center);
                if alert_wall_clear(collision, monster_center, target) {
                    Self::start_monster_run(&m.entity);
                    m.set_ai_state(FieldMonsterAiState::Chasing);
                    m.navigation.target_slot = leader_slot;
                    let propagation_radius = m.alert_propagation_radius;
                    let leader_diameter = leader.map_or(f32::INFINITY, |(_, diameter, _)| diameter);
                    // Recipients enter pursuit immediately without emitting another alert.
                    for (other_idx, other) in self.field_monsters.iter_mut().enumerate() {
                        if other_idx == idx
                            || other.defeated
                            || other.ai_state != FieldMonsterAiState::Idle
                        {
                            continue;
                        }
                        let other_pos = other.entity.transform().borrow().position();
                        if pack_alert_in_range(
                            cur_pos,
                            other_pos,
                            propagation_radius,
                            leader_diameter,
                        ) && alert_wall_clear(
                            collision,
                            monster_center,
                            other.alert_center(other_pos),
                        ) {
                            other.set_ai_state(FieldMonsterAiState::Chasing);
                            other.navigation.target_slot = leader_slot;
                            Self::start_monster_run(&other.entity);
                        }
                    }
                }
            } else if m.ai_state == FieldMonsterAiState::Chasing
                && (m.pursuit_suppressed || !can_trigger_encounter || reached_pursuit_limit)
            {
                m.set_ai_state(FieldMonsterAiState::Returning);
            }
            let m = &mut self.field_monsters[idx];
            if m.ai_state != FieldMonsterAiState::Idle
                && let Some((floor, radius)) = navigation
            {
                if !route_prepared {
                    m.prepare_floor_route(
                        floor,
                        radius,
                        delta_sec,
                        target_visible.then_some(target_pos),
                    );
                }
                m.advance_floor_route(floor, game, delta_sec);
            }
            if !self.field_skill_records.is_empty() {
                let pos = m.entity.transform().borrow().position();
                scan_field_skill_contact(&mut self.field_skill_records, pos, m);
            }
        }

        drop(players);
        // Retail ticks the skill manager after the monster update (0x519963 -> 0x519992).
        let mut expired_reveals = Vec::new();
        let mut effect_player = self
            .field_effects
            .get_mut()
            .as_ref()
            .map(|effects| effects.player.borrow_mut());
        self.field_skill_records.retain_mut(|record| {
            let elapsed = f64::from(record.elapsed) + f64::from(delta_sec);
            record.elapsed = elapsed as f32;
            let active = !record.consumed && elapsed <= f64::from(FIELD_SKILL_LIFETIME);
            if !active
                && !record.consumed
                && let Some(reveal) = FieldReveal::for_role(record.role)
            {
                expired_reveals.push(reveal);
            }
            if !active {
                record.drain_effect(effect_player.as_deref_mut());
                if let Some(model) = record.snare_model.take() {
                    self.retiring_snares.push(RetiringSnare::new(model));
                }
            }
            active
        });
        drop(effect_player);
        self.retiring_snares
            .retain_mut(|snare| snare.advance(delta_sec, &self.scene));
        for reveal in expired_reveals {
            self.sweep_field_reveal(reveal, false);
        }
        for idx in 0..self.field_monsters.len() {
            let monster = &mut self.field_monsters[idx];
            if monster
                .navigation
                .contact_fade
                .as_mut()
                .is_some_and(|fade| fade.advance(delta_sec))
            {
                monster.navigation.contact_fade = None;
                let entity = monster.entity.clone();
                self.set_actor_visible_with_removal(&entity, false);
            }
        }

        let (request, chained) = encounter?;
        for idx in chained {
            self.field_monsters[idx].set_ai_state(FieldMonsterAiState::Idle);
        }
        Some(request)
    }

    fn collect_field_encounter(
        &self,
        primary_idx: usize,
        advantage: super::combat::EncounterAdvantage,
        combat_catalog: Option<&super::combat::catalog::CombatCatalog>,
    ) -> (super::session::PendingBattleRequest, Vec<usize>) {
        let primary = &self.field_monsters[primary_idx];
        let primary_pos = primary.entity.transform().borrow().position();
        let chain_radius = primary.chain_radius;
        let mut source_monster_names = vec![primary.name.clone()];
        let mut monsters: Vec<_> = encounter_monsters(primary).collect();
        let mut chained = Vec::new();
        let target_diameter = self.game_context.as_ref().and_then(|context| {
            let slot = primary.navigation.target_slot?;
            context
                .inner::<Pal4GameContext>()
                .player_diameters()
                .get(slot)
                .copied()
        });
        let world = self.scene.collision_world();
        let collision = world.inner::<CollisionWorldComponent>();

        // Pull nearby chasing non-scripted field monster groups within
        // `primary.chain_radius` (`mstInfo.mst` `+0x3c`, `pal4_dump.exe`
        // `0x434020..0x4344d7`, requiring `[other + 0x6e0] == 1` chasing)
        // into the flat encounter monster queue (`[esi + 0x710]` -> `0x434875`).
        // The first 6 occupy active slots `0..5`; monsters #7+ sit in reserve and
        // immediately enter freed slots as active monsters die (`0x57a690`).
        for (idx, other) in self.field_monsters.iter().enumerate() {
            let Some(target_diameter) = target_diameter else {
                break;
            };
            if idx == primary_idx {
                continue;
            }
            let pos = other.entity.transform().borrow().position();
            if can_join_chain_battle(
                other.ai_state,
                other.script_visible,
                other.defeated,
                other.contact_script.is_some(),
                other.flee_cooldown_sec,
                !other.monster_ids.is_empty(),
                primary_pos,
                pos,
                chain_radius,
                target_diameter,
            ) && alert_wall_clear(
                collision,
                primary.alert_center(primary_pos),
                other.alert_center(pos),
            ) {
                chained.push(idx);
                source_monster_names.push(other.name.clone());
                monsters.extend(encounter_monsters(other));
            }
        }

        let alpha = self.game_context.as_ref().map_or(0, |context| {
            context
                .inner::<Pal4GameContext>()
                .floor_surface
                .borrow()
                .arena_alpha()
        });
        let combat_scene = combat_catalog
            .and_then(|c| c.resolve_combat_scene(&self.scene_name, alpha))
            .unwrap_or("x")
            .to_string();
        let config = super::combat::BattleConfig {
            combat_scene,
            advantage,
            ..super::combat::BattleConfig::default()
        };

        (
            super::session::PendingBattleRequest {
                config,
                monsters,
                source_monster_names,
                seed: None,
            },
            chained,
        )
    }

    /// Talk handler for an NPC, as authored in `npcInfo.npc`. `None`
    /// when the NPC is unknown or has no handler.
    pub fn npc_script_function(&self, name: &str) -> Option<&str> {
        self.npc_talk.get(name).map(|talk| talk.function.as_str())
    }

    /// All NPC entities in the scene (tagged `TAG_NPC`). Used by the
    /// agent server to snapshot NPCs with their live positions.
    pub fn npcs(&self) -> Vec<ComRc<IEntity>> {
        self.scene.find_entities_by_tag(TAG_NPC)
    }

    pub fn get_object(&self, name: &str) -> Option<ComRc<IEntity>> {
        self.scene.find_entity_by_tag_and_name(TAG_OBJECT, name)
    }

    /// Animation controller for a party slot, or `None` when the slot
    /// carries no controller component. The latter happens on the
    /// placeholder scene produced by [`Pal4Scene::new_empty`] (its four
    /// players are bare entities), which is what `vm_context` sees
    /// during the window between `giArenaLoad` swapping the scene out
    /// and the new block finishing staging. Scripts do issue player
    /// commands in that window, and since every `gi*` handler runs
    /// inside a non-unwinding COM thunk an `unwrap()` here aborts the
    /// whole process instead of panicking.
    pub fn get_player_controller(
        &self,
        player_id: usize,
    ) -> Option<ComRc<IPal4ActorAnimationController>> {
        actor_animation_controller(&self.get_player(player_id))
    }

    pub fn get_npc_controller(&self, name: &str) -> Option<ComRc<IPal4ActorAnimationController>> {
        self.get_npc(name)?
            .get_component(IPal4ActorAnimationController::uuid())?
            .query_interface::<IPal4ActorAnimationController>()
    }

    pub(crate) fn set_event_volume_visible(&self, name: &str, visible: bool) {
        let Some((id, event)) = self
            .events
            .iter()
            .enumerate()
            .find(|(_, event)| event.name.to_string().is_ok_and(|value| value == name))
        else {
            return;
        };
        if visible {
            self.hidden_projected_evfs.borrow_mut().remove(&id);
        } else {
            self.hidden_projected_evfs.borrow_mut().insert(id);
        }
        // Only the movement registration is reinserted at the tail.
        if let Some(game) = self
            .game_context
            .as_ref()
            .map(|g| g.inner::<Pal4GameContext>())
        {
            if event.event_class == 4 {
                game.set_camera_occluder_enabled(id, visible);
            } else {
                game.detach_movement_evf(id);
                if visible {
                    let module = self.module.as_ref().map(|module| module.borrow());
                    register_movement_evf(game, id, event, module.as_deref());
                }
            }
        }
    }

    fn projected_class5_evf(
        &self,
        ray: &super::field_picker::ProjectedEvfRay,
    ) -> Option<(usize, &EvfEvent)> {
        let hidden = self.hidden_projected_evfs.borrow();
        if !self
            .events
            .iter()
            .enumerate()
            .any(|(id, event)| event.event_class == 5 && !hidden.contains(&id))
        {
            return None;
        }
        let hits = self.events.iter().enumerate().filter_map(|(id, event)| {
            if hidden.contains(&id) {
                return None;
            }
            projected_evf_ray_distance(event, ray).map(|distance| (id, distance))
        });
        let (id, _) = super::field_picker::pick_closest_first_visited(hits)?;
        let event = &self.events[id];
        (event.event_class == 5).then_some((id, event))
    }

    fn proximity_class5_evf(&self, position: Vec3, diameter: f32) -> Option<(usize, &EvfEvent)> {
        use super::field_picker::{evf_vertex_distances, pick_closest_first_visited};

        let hidden = self.hidden_projected_evfs.borrow();
        let candidates = self
            .events
            .iter()
            .enumerate()
            .filter(|(id, event)| event.event_class == 5 && !hidden.contains(id))
            .flat_map(|(id, event)| {
                evf_vertex_distances(position, diameter, iter_evf_vertices(event))
                    .map(move |distance| (id, distance))
            });
        let (id, _) = pick_closest_first_visited(candidates)?;
        Some((id, &self.events[id]))
    }

    pub(crate) fn test_interaction(
        &self,
        input: Rc<RefCell<dyn InputEngine>>,
        leader: usize,
    ) -> Option<SceneInteraction> {
        let input = input.borrow();
        let down = input.get_key_state(radiance::input::Key::F).pressed()
            || input
                .get_key_state(radiance::input::Key::GamePadEast)
                .pressed();

        if !down {
            return None;
        }

        let position = self.get_player(leader).world_transform().position();
        self.interaction_at(position, self.player_interaction_diameters[leader])
    }

    fn interaction_at(&self, position: Vec3, tolerance: f32) -> Option<SceneInteraction> {
        // The retail keyboard dispatcher claims an eligible NPC before searching GOBs.
        if let Some(talk) = self.nearest_npc_talk(position) {
            return Some(if talk.function.is_empty() {
                SceneInteraction::NpcWithoutCallback
            } else {
                SceneInteraction::Script(talk.function.clone())
            });
        }

        // The two Q01 ladder handlers retain their mesh-extent probes.
        let nearest = self
            .scene
            .collision_world()
            .inner::<CollisionWorldComponent>()
            .nearest_proximity_trigger(&position);
        let distance = nearest.as_ref().map_or(f32::INFINITY, |volume| {
            volume
                .inner::<TriggerVolumeComponent>()
                .distance_xz(&position)
        });
        self.proximity_gob_at(position, tolerance, distance)
            .map(|(_, interaction)| interaction)
            .or_else(|| {
                nearest.map(|volume| {
                    SceneInteraction::Script(volume.inner::<TriggerVolumeComponent>().tag())
                })
            })
    }

    fn proximity_gob_at(
        &self,
        position: Vec3,
        tolerance: f32,
        mut distance: f32,
    ) -> Option<(ComRc<IEntity>, SceneInteraction)> {
        let mut interaction = None;
        let mut selected_gob_name: Option<Vec<u8>> = None;
        for entity in self.scene.find_entities_by_tag(TAG_OBJECT) {
            if !entity.enabled() || !entity.visible() {
                continue;
            }
            let Some(component) = object_component(&entity) else {
                continue;
            };
            let component = component.inner::<Pal4ObjectComponent>();
            let reward_available = component
                .rewards
                .as_ref()
                .is_some_and(|r| r.borrow().available());
            let switch_available = component
                .switch
                .as_ref()
                .is_some_and(|s| s.borrow().available());
            let camera_available = component.camera.as_ref().is_some_and(|c| c.available());
            let quake_available = component
                .quake
                .as_ref()
                .is_some_and(|quake| quake.borrow().available());
            let item_activation_available = component
                .item_activation
                .as_ref()
                .is_some_and(|c| c.borrow().available());
            let traversal_available = component
                .traversal
                .as_ref()
                .is_some_and(|c| c.borrow().available());
            let saver_available = component.object_type() == GobObjectType::EFFECT
                && component
                    .entry()
                    .get_parameter(fileformats::pal4::gob::GobEffectProperty::SAVER)
                    .and_then(GobProperty::value_i32)
                    .is_some_and(|saver| saver != 0)
                && component
                    .entry()
                    .get_property(GobFixedProperty::RESEARCH_NUM)
                    .and_then(GobProperty::value_i32)
                    .unwrap_or(-1)
                    != 0;
            let active = if component.camera.is_some()
                || component.traversal.is_some()
                || component.item_activation.is_some()
                || component.quake.is_some()
                || component.object_type() == GobObjectType::GENERIC
                || component.supports_taskless_obstacle_touch()
                || saver_available
            {
                component.active.get()
            } else {
                component.entry().active != 0
            };
            if !active {
                continue;
            }
            let origin = entity.world_transform().position();
            if component.interaction_height_limited()
                && !gob_interaction_height_contains(position.y, tolerance, origin.y)
            {
                continue;
            }
            let dx = origin.x - position.x;
            let dz = origin.z - position.z;
            let candidate = gob_interaction_distance(dx, dz);
            let name = gob_name_key(&component.entry().name);
            // Retail keeps the first equal-distance GOB in its name-ordered tree.
            let preferred = candidate < distance
                || (candidate == distance
                    && selected_gob_name.as_deref().is_some_and(|best| name < best));
            if candidate <= component.trigger_distance() && preferred {
                let selected = if quake_available {
                    SceneInteraction::Quake(entity.clone())
                } else if item_activation_available {
                    SceneInteraction::ItemActivation(entity.clone())
                } else if traversal_available {
                    SceneInteraction::Traversal(entity.clone())
                } else if camera_available {
                    SceneInteraction::Camera(entity.clone())
                } else if switch_available {
                    SceneInteraction::Switch(entity.clone())
                } else if saver_available {
                    SceneInteraction::FieldSave
                } else if reward_available {
                    SceneInteraction::Reward(entity.clone())
                } else {
                    let Some(interaction) = self.gob_callback_interaction(&entity, component)
                    else {
                        continue;
                    };
                    interaction
                };
                distance = candidate;
                selected_gob_name = Some(name.to_vec());
                interaction = Some((entity, selected));
            }
        }
        interaction
    }

    fn npc_name_key(name: &str) -> std::borrow::Cow<'_, [u8]> {
        let (key, _, invalid) = encoding_rs::GBK.encode(name);
        if invalid {
            // Mod names outside the retail encoding have no native byte key.
            std::borrow::Cow::Borrowed(name.as_bytes())
        } else {
            key
        }
    }

    fn nearest_npc_talk(&self, position: Vec3) -> Option<&NpcTalk> {
        let mut nearest = None;
        let mut nearest_distance = f32::INFINITY;
        let mut nearest_name = String::new();
        for entity in self.scene.find_entities_by_tag(TAG_NPC) {
            if !entity.enabled() || !entity.visible() {
                continue;
            }
            let name = entity.name();
            let Some(talk) = self.npc_talk.get(&name).filter(|talk| talk.enabled) else {
                continue;
            };
            let distance = super::native_math::vector_length(Vec3::sub(
                &entity.world_transform().position(),
                &position,
            ));
            // Retail retains the first equal-distance actor in its byte-ordered name tree.
            if distance <= talk.radius
                && (distance < nearest_distance
                    || (nearest.is_some()
                        && distance == nearest_distance
                        && Self::npc_name_key(&name) < Self::npc_name_key(&nearest_name)))
            {
                nearest = Some(talk);
                nearest_distance = distance;
                nearest_name = name;
            }
        }
        nearest
    }

    pub(crate) fn gob_interaction_for_entity(
        &self,
        entity: &ComRc<IEntity>,
    ) -> Option<SceneInteraction> {
        if !entity.enabled() || !entity.visible() {
            return None;
        }
        let component = object_component(entity)?;
        let component = component.inner::<Pal4ObjectComponent>();
        let reward_available = component
            .rewards
            .as_ref()
            .is_some_and(|r| r.borrow().available());
        let switch_available = component
            .switch
            .as_ref()
            .is_some_and(|s| s.borrow().available());
        let camera_available = component.camera.as_ref().is_some_and(|c| c.available());
        let quake_available = component
            .quake
            .as_ref()
            .is_some_and(|quake| quake.borrow().available());
        let item_activation_available = component
            .item_activation
            .as_ref()
            .is_some_and(|c| c.borrow().available());
        let traversal_available = component
            .traversal
            .as_ref()
            .is_some_and(|c| c.borrow().available());
        let saver_available = component.object_type() == GobObjectType::EFFECT
            && component
                .entry()
                .get_parameter(fileformats::pal4::gob::GobEffectProperty::SAVER)
                .and_then(GobProperty::value_i32)
                .is_some_and(|saver| saver != 0)
            && component
                .entry()
                .get_property(GobFixedProperty::RESEARCH_NUM)
                .and_then(GobProperty::value_i32)
                .unwrap_or(-1)
                != 0;
        let active = if component.camera.is_some()
            || component.traversal.is_some()
            || component.item_activation.is_some()
            || component.quake.is_some()
            || component.object_type() == GobObjectType::GENERIC
            || component.supports_taskless_obstacle_touch()
            || saver_available
        {
            component.active.get()
        } else {
            component.entry().active != 0
        };
        if !active {
            return None;
        }
        if quake_available {
            Some(SceneInteraction::Quake(entity.clone()))
        } else if item_activation_available {
            Some(SceneInteraction::ItemActivation(entity.clone()))
        } else if traversal_available {
            Some(SceneInteraction::Traversal(entity.clone()))
        } else if camera_available {
            Some(SceneInteraction::Camera(entity.clone()))
        } else if switch_available {
            Some(SceneInteraction::Switch(entity.clone()))
        } else if saver_available {
            Some(SceneInteraction::FieldSave)
        } else if reward_available {
            Some(SceneInteraction::Reward(entity.clone()))
        } else {
            self.gob_callback_interaction(entity, component)
        }
    }

    fn gob_callback_interaction(
        &self,
        entity: &ComRc<IEntity>,
        component: &Pal4ObjectComponent,
    ) -> Option<SceneInteraction> {
        if !component.active.get() {
            return None;
        }
        let research = component.research_function();
        if uses_legacy_ladder_examine(&self.scene_name, &self.block_name, &research) {
            return None;
        }
        if component.object_type() == GobObjectType::GENERIC {
            (component.research_enabled.get() && component.has_remaining_research())
                .then(|| SceneInteraction::GenericExamine(entity.clone(), research))
        } else if component.supports_taskless_obstacle_touch() {
            (component.research_enabled.get() && component.has_remaining_research())
                .then(|| SceneInteraction::TasklessObstacleExamine(entity.clone()))
        } else {
            (!research.is_empty()).then_some(SceneInteraction::Script(research))
        }
    }

    /// Build the projected + proximity pick snapshot at the GOB-to-party
    /// boundary (`0x00425020`), reading the live camera pose directly.
    pub(crate) fn build_field_pick_snapshot(
        &self,
        leader: usize,
        confirmed_raster: Option<(u32, u32)>,
        client_cursor: Option<(i32, i32)>,
        examine_claim: bool,
    ) -> super::field_picker::FieldPickSnapshot {
        use super::field_picker::{
            FieldPickSnapshot, ProjectedActorCandidate, ProjectedEvfCandidate, ProjectedEvfRay,
            ProjectedGobCandidate, ProximityCandidates, build_client_pick_ray,
            intersect_entity_segment, pick_closest_first_visited, projected_evf_admitted,
        };

        let leader_pos = self.get_player(leader).world_transform().position();
        let leader_diameter = self.player_interaction_diameters[leader];

        let pick_segment = confirmed_raster
            .zip(client_cursor)
            .and_then(|(raster, cursor)| {
                let camera = self.scene.camera();
                let camera_world = *camera.transform().matrix();
                let segment = build_client_pick_ray(
                    cursor,
                    raster,
                    &camera_world,
                    camera.near_clip(),
                    camera.far_clip(),
                    0.5,
                )?;
                Some((segment, camera_world))
            });

        let mut projected_actor = None;
        let mut projected_gob = None;
        let mut projected_evf = None;

        if let Some((segment, camera_world)) = pick_segment {
            // 1. Projected Actor (0x0043c5c0): smallest segment fraction, first-visited wins ties.
            let mut actor_hits = Vec::new();
            for entity in self.scene.find_entities_by_tag(TAG_NPC) {
                if !entity.enabled() || !entity.visible() {
                    continue;
                }
                if let Some(t) = intersect_entity_segment(&entity, &segment) {
                    actor_hits.push((entity, t));
                }
            }
            if let Some((entity, _)) = pick_closest_first_visited(actor_hits) {
                let name = entity.name();
                let talk = self.npc_talk.get(&name).filter(|talk| talk.enabled);
                let in_range = talk.is_some_and(|talk| {
                    let dist = super::native_math::vector_length(Vec3::sub(
                        &entity.world_transform().position(),
                        &leader_pos,
                    ));
                    dist < talk.radius
                });
                let function = talk
                    .filter(|talk| !talk.function.is_empty())
                    .map(|talk| talk.function.clone());
                projected_actor = Some(ProjectedActorCandidate {
                    name,
                    in_range,
                    function,
                });
            }

            // 2. Projected GOB (0x005a64f0): smallest segment fraction, first-visited wins ties.
            let mut gob_hits = Vec::new();
            for entity in self.scene.find_entities_by_tag(TAG_OBJECT) {
                if !entity.enabled() || !entity.visible() {
                    continue;
                }
                if let Some(t) = intersect_entity_segment(&entity, &segment) {
                    gob_hits.push((entity, t));
                }
            }
            if let Some((entity, _)) = pick_closest_first_visited(gob_hits) {
                if let Some(component) = object_component(&entity) {
                    let comp = component.inner::<Pal4ObjectComponent>();
                    let origin = entity.world_transform().position();
                    let height_ok = !comp.interaction_height_limited()
                        || gob_interaction_height_contains(leader_pos.y, leader_diameter, origin.y);
                    let dx = origin.x - leader_pos.x;
                    let dz = origin.z - leader_pos.z;
                    let in_range =
                        height_ok && gob_interaction_distance(dx, dz) <= comp.trigger_distance();
                    let admitted = in_range && self.gob_interaction_for_entity(&entity).is_some();
                    projected_gob = Some(ProjectedGobCandidate {
                        entity,
                        in_range,
                        admitted,
                    });
                }
            }

            // 3. Rank visible EVFs before the caller filters the winner by class.
            let ray = ProjectedEvfRay::new(&segment, &camera_world);
            if let Some((idx, event)) = self.projected_class5_evf(&ray) {
                let admitted =
                    projected_evf_admitted(leader_pos, leader_diameter, &evf_vertices(event));
                projected_evf = Some(ProjectedEvfCandidate {
                    id: idx,
                    admitted,
                    function: evf_callback(event),
                });
            }
        }

        // Proximity fallbacks for examine (Space / F).
        let mut proximity = ProximityCandidates::default();
        if let Some(talk) = self.nearest_npc_talk(leader_pos) {
            proximity.actor = Some((
                talk.function.clone(),
                (!talk.function.is_empty()).then(|| talk.function.clone()),
            ));
        }

        if examine_claim && projected_evf.is_none() {
            proximity.evf = self
                .proximity_class5_evf(leader_pos, leader_diameter)
                .map(|(id, event)| (id, evf_callback(event)));
        }

        if examine_claim
            && projected_gob.is_none()
            && (projected_evf.is_some() || proximity.evf.is_some())
        {
            proximity.gob = self
                .proximity_gob_at(leader_pos, leader_diameter, f32::INFINITY)
                .map(|(entity, _)| entity);
        }

        FieldPickSnapshot {
            projected_actor,
            projected_gob,
            projected_evf,
            proximity,
        }
    }

    pub fn get_player_metadata(&self, player_id: usize) -> Player {
        match player_id {
            Self::ID_YUN_TIANHE => Player::YunTianhe,
            Self::ID_HAN_LINGSHA => Player::HanLingsha,
            Self::ID_LIU_MENGLI => Player::LiuMengli,
            Self::ID_MURONG_ZIYING => Player::MurongZiying,
            _ => unreachable!(),
        }
    }

    /// Toggle the BSP "world" geometry. No-op on the empty scene
    /// (`Pal4Scene::new_empty`) which has no `TAG_BSP` entity.
    pub fn set_bsp_visible(&self, visible: bool) {
        if let Some(e) = self.scene.find_entity_by_tag(TAG_BSP) {
            e.set_visible(visible);
            e.set_enabled(visible);
        }
    }

    /// Toggle the floor + wall (nav-mesh) collision geometry. These
    /// entities are always added to the scene at load time but start
    /// hidden — flipping them on is a developer aid for inspecting
    /// the walkable surfaces the actor controller raycasts against.
    pub fn set_nav_mesh_visible(&self, visible: bool) {
        for e in self
            .scene
            .find_entities_by_tag(TAG_FLOOR)
            .into_iter()
            .chain(self.scene.find_entities_by_tag(TAG_WALL))
        {
            e.set_visible(visible);
            e.set_enabled(visible);
        }
    }

    /// All loaded GOB object entities (those tagged `TAG_OBJECT`, each
    /// carrying a [`Pal4ObjectComponent`]). EFFECT entries can lack a playback
    /// component. Independently managed SOUND emitters are not included.
    pub fn object_entities(&self) -> Vec<ComRc<IEntity>> {
        self.scene.find_entities_by_tag(TAG_OBJECT)
    }

    pub(super) fn finish_cold_field_clumps(&self) {
        use super::field_order::FieldClump;
        use std::collections::{BTreeMap, btree_map::Entry};

        let scene = self.scene.inner::<CoreScene>();
        let mut active = BTreeMap::new();
        for entity in self.object_entities() {
            if !FieldClump::cold_pending(entity.inner::<CoreEntity>()) {
                continue;
            }
            if let Some(component) = object_component(&entity) {
                let component = component.inner::<Pal4ObjectComponent>();
                if component.active.get()
                    && entity.visible()
                    && let Entry::Vacant(slot) =
                        active.entry(gob_name_key(&component.entry().name).to_vec())
                {
                    slot.insert(entity);
                    continue;
                }
                self.sync_ordered_float_clip(&entity, component, false);
            }
            FieldClump::finish_cold(scene, &entity, false);
        }
        for entity in active.into_values() {
            if let Some(component) = object_component(&entity)
                && self.sync_ordered_float_clip(
                    &entity,
                    component.inner::<Pal4ObjectComponent>(),
                    true,
                )
            {
                FieldClump::finish_cold(scene, &entity, true);
            }
        }
    }

    #[cfg(vulkan)]
    fn sync_ordered_float_clip(
        &self,
        entity: &ComRc<IEntity>,
        component: &Pal4ObjectComponent,
        visible: bool,
    ) -> bool {
        use super::{field_order::FieldClump, platforms};

        let core = entity.inner::<CoreEntity>();
        if !component.float_uses_camera_clip() || core.user_data::<FieldClump>().is_none() {
            return true;
        }
        let distance = self.applied_clip_distance.get();
        let removed = platforms::set_field_camera_clip(entity, None);
        if removed && (!visible || platforms::set_field_camera_clip(entity, Some(distance))) {
            return true;
        }
        FieldClump::release_order(core);
        if visible && component.platform.get() {
            // Preserve the existing platform draw path if shared-color clipping is unavailable.
            platforms::enable_camera_clip(entity);
            platforms::update_entity_camera_clip_distance(entity, distance);
        }
        false
    }

    #[cfg(not(vulkan))]
    fn sync_ordered_float_clip(
        &self,
        _: &ComRc<IEntity>,
        _: &Pal4ObjectComponent,
        _: bool,
    ) -> bool {
        // Field ordering does not require the optional shared-color clip pass.
        true
    }

    pub(crate) fn object_active(&self, name: &str) -> bool {
        self.get_object(name)
            .and_then(|entity| object_component(&entity))
            .map_or_else(
                || {
                    self.sound_gob(name)
                        .is_some_and(|(entity, _)| entity.enabled())
                },
                |component| component.inner::<Pal4ObjectComponent>().active.get(),
            )
    }

    pub(crate) fn set_object_research_enabled(&self, name: &str, enabled: bool) {
        if let Some(component) = self
            .get_object(name)
            .and_then(|entity| object_component(&entity))
        {
            component
                .inner::<Pal4ObjectComponent>()
                .research_enabled
                .set(enabled);
        }
    }

    fn sound_gob(&self, name: &str) -> Option<(&ComRc<IEntity>, &ComRc<IAudioSourceComponent>)> {
        let (key, _, had_errors) = encoding_rs::GBK.encode(name);
        if had_errors {
            return None;
        }
        let key = key.into_owned();
        match self
            .world_gobs
            .range((key.clone(), 0)..)
            .next()
            .filter(|((name, _), _)| *name == key)
        {
            Some((_, WorldGob::Sound(entity, sound))) => Some((entity, sound)),
            _ => None,
        }
    }

    pub(super) fn set_sound_gob_active(&self, name: &str, active: bool) -> bool {
        if let Some((entity, sound)) = self.sound_gob(name) {
            sound.stop();
            entity.set_enabled(active);
            return true;
        }
        false
    }

    pub(crate) fn enable_object(&self, name: &str, enable: bool) -> Option<ComRc<IEntity>> {
        let entity = self.get_object(name)?;
        self.clear_platform_rider_for(&entity);
        if let Some(component) = object_component(&entity) {
            let component = component.inner::<Pal4ObjectComponent>();
            if enable
                && component.object_type() == GobObjectType::ACTION
                && let Some(armature) = object_armature(&entity)
            {
                armature
                    .inner::<radiance::components::mesh::armature::ArmatureComponent>()
                    .reactivate_renderware_object_action(
                        component.entry().action_default_play(),
                        component.entry().action_holding_end(),
                    );
            }
            if let Some(effect) = component.effect.borrow_mut().as_mut() {
                effect.set_scene_active(&self.scene, &entity, enable, &self.effect_playback_seq);
            }
            component.active.set(enable);
            if let Some(quake) = &component.quake {
                quake.borrow_mut().set_active(enable);
            }
            if let Some(controller) = &component.item_activation {
                controller.borrow_mut().cancel();
            }
            if let Some(controller) = &component.traversal {
                controller.borrow_mut().cancel();
            }
            if let Some(camera) = &component.camera {
                camera.cancel();
            }
            if let Some(program) = &component.platform_script {
                program.borrow_mut().reset();
            }
            if let Some(switch) = &component.switch {
                switch.borrow_mut().cancel();
            }
            if let Some(links) = &component.links {
                links.borrow_mut().set_active(enable);
            }
            if let Some(timer) = &component.timer {
                timer.borrow_mut().set_active(enable);
            }
            if let Some(obstacle) = &component.obstacle {
                self.stop_obstacle_task_effect(&entity);
                obstacle.borrow_mut().set_active(&entity, enable);
            }
            if let Some(motion) = &component.motion {
                use fileformats::pal4::gob::{
                    GobFloatProperty as Float, GobMachineProperty as Machine,
                };
                let automatic = |name| {
                    component
                        .entry()
                        .get_property(name)
                        .or_else(|| component.entry().get_parameter(name))
                        .and_then(GobProperty::value_i32)
                        .is_some_and(|value| value != 0)
                };
                let floating = component.object_type() == GobObjectType::FLOAT;
                let automatic = (!floating || component.platform.get())
                    && (automatic(Machine::AUTO_TOUCH)
                        || (floating && automatic(Float::AUTO_TOUCH)));
                motion.borrow_mut().set_active(&entity, enable, automatic);
            }
            let visible = enable
                && (component.object_type() != GobObjectType::OBSTACLE
                    || component.entry().obstacle_self_visible());
            if component.generic_uses_camera_clip() {
                super::platforms::set_field_camera_clip(&entity, None);
                if visible {
                    let distance = self.applied_clip_distance.get();
                    super::platforms::set_field_camera_clip(&entity, Some(distance));
                }
            }
            entity.set_visible(visible);
            entity.set_enabled(enable);
            if component.uses_field_clump_order()
                && (super::field_order::FieldClump::cold_pending(entity.inner::<CoreEntity>())
                    || self.sync_ordered_float_clip(&entity, component, visible))
            {
                super::field_order::FieldClump::set_registered(
                    self.scene.inner::<CoreScene>(),
                    &entity,
                    visible,
                );
            }
            if component.minimap_marker() != 0 {
                self.refresh_authored_minimap_icons();
            }
            return Some(entity);
        }
        entity.set_visible(enable);
        entity.set_enabled(enable);
        Some(entity)
    }

    pub(crate) fn activate_object_flag(&self, name: &str, active: bool) -> bool {
        let Some(entity) = self.get_object(name) else {
            return false;
        };
        if !super::mechanisms::flag_activation_target(&entity) {
            return false;
        }
        let component = object_component(&entity).unwrap();
        let component = component.inner::<Pal4ObjectComponent>();
        component.script_motion.borrow_mut().take();
        component.active.set(active);
        entity.set_enabled(active);
        if component.minimap_marker() != 0 {
            self.refresh_authored_minimap_icons();
        }
        true
    }

    pub(crate) fn activate_object(&self, name: &str, active: bool) -> Option<ComRc<IEntity>> {
        let entity = self.get_object(name)?;
        if super::mechanisms::flag_activation_target(&entity) {
            return self.activate_object_flag(name, active).then_some(entity);
        }
        if !super::mechanisms::activation_target(&entity) {
            return None;
        }
        self.enable_object(name, active)
    }

    /// Set an object's local position to `(x, y, z)`. The interactable
    /// object's proximity trigger volume tracks the entity translation
    /// automatically, so no cache invalidation is needed here. Returns
    /// `true` on hit, `false` on miss; warns are the
    /// caller's responsibility (so the script-side stub can attach
    /// the function name).
    pub fn set_object_position(&mut self, name: &str, x: f32, y: f32, z: f32) -> bool {
        let Some(entity) = self.get_object(name) else {
            return false;
        };
        entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(x, y, z));
        super::field_order::FieldClump::mark_transform_write(entity.inner::<CoreEntity>());
        true
    }

    /// Snap an object's position AND its Y-axis (yaw) rotation. The
    /// yaw is set absolutely: the matrix is rebuilt from the
    /// snapshotted initial transform's rotation, with the new yaw
    /// composed onto an identity rotation. This avoids the
    /// accumulation trap where repeated `rotate_axis_angle_local`
    /// calls compound rather than overwrite.
    ///
    /// `rot_deg` rotates around `Vec3::UP` (y-axis); this matches
    /// how PAL4 props are placed.
    pub fn set_object_position_and_yaw(
        &mut self,
        name: &str,
        x: f32,
        y: f32,
        z: f32,
        rot_deg: f32,
    ) -> bool {
        let Some(entity) = self.get_object(name) else {
            return false;
        };
        let xform = entity.transform();
        let mut t = xform.borrow_mut();
        t.clear_rotation();
        t.rotate_axis_angle_local(&Vec3::UP, rot_deg.to_radians());
        t.set_position(&Vec3::new(x, y, z));
        drop(t);
        super::field_order::FieldClump::mark_transform_write(entity.inner::<CoreEntity>());
        true
    }

    /// Restore an object's transform to its load-time snapshot held on
    /// its [`Pal4ObjectComponent`]. The interactable's proximity
    /// trigger volume tracks the entity translation automatically, so
    /// no cache invalidation is needed.
    pub fn reset_object(&mut self, name: &str) -> bool {
        let Some(entity) = self.get_object(name) else {
            return false;
        };
        let Some(saved) =
            object_component(&entity).map(|c| c.inner::<Pal4ObjectComponent>().initial_transform())
        else {
            return false;
        };
        entity.transform().borrow_mut().set_matrix(saved);
        entity
            .inner::<radiance::scene::CoreEntity>()
            .mark_deferred_frame();
        self.clear_platform_rider_for(&entity);
        if let Some(component) = object_component(&entity) {
            let object = component.inner::<Pal4ObjectComponent>();
            if object.object_type() == GobObjectType::GENERIC {
                object.reset_generic_research();
            }
            if object.object_type() == GobObjectType::GET_ITEM
                && let Some(rewards) = &object.rewards
            {
                rewards.borrow_mut().reset_research();
            }
            if object.object_type() == GobObjectType::ACTION
                && let Some(armature) = object_armature(&entity)
            {
                use radiance::components::mesh::{
                    armature::ArmatureComponent, skinned_mesh::AnimationState,
                };
                armature
                    .inner::<ArmatureComponent>()
                    .set_renderware_gob_cycles(object.entry().action_play_times().unwrap_or(0));
                if matches!(
                    armature.animation_state(),
                    AnimationState::Playing | AnimationState::Paused
                ) {
                    if object.entry().action_default_play() {
                        armature.play();
                    } else {
                        armature.pause();
                    }
                }
            }
            if let Some(quake) = &component.inner::<Pal4ObjectComponent>().quake {
                quake.borrow_mut().cancel();
            }
            if let Some(controller) = &component.inner::<Pal4ObjectComponent>().item_activation {
                controller.borrow_mut().cancel();
            }
            if let Some(controller) = &component.inner::<Pal4ObjectComponent>().traversal {
                controller.borrow_mut().reset();
            }
            if let Some(program) = component
                .inner::<Pal4ObjectComponent>()
                .platform_script
                .as_ref()
            {
                program.borrow_mut().reset();
            }
            if let Some(motion) = component.inner::<Pal4ObjectComponent>().motion.as_ref() {
                motion.borrow_mut().cancel();
            }
            if let Some(switch) = component.inner::<Pal4ObjectComponent>().switch.as_ref() {
                switch.borrow_mut().cancel();
            }
            if let Some(links) = component.inner::<Pal4ObjectComponent>().links.as_ref() {
                links.borrow_mut().cancel();
            }
            if let Some(timer) = component.inner::<Pal4ObjectComponent>().timer.as_ref() {
                timer.borrow_mut().cancel();
            }
            if let Some(camera) = component.inner::<Pal4ObjectComponent>().camera.as_ref() {
                camera.cancel();
            }
        }
        true
    }
}

/// Look up an object entity's [`Pal4ObjectComponent`] (its GOB index +
/// load-time transform), if present. Object entities carry one; markers
/// and other entities do not.
fn uses_legacy_ladder_examine(scene: &str, block: &str, research: &str) -> bool {
    // These anchors are at one end of the climb path, away from the approach.
    scene.eq_ignore_ascii_case("Q01")
        && (block.eq_ignore_ascii_case("Q01") || block.eq_ignore_ascii_case("Q01Y"))
        && matches!(research, "func1012" | "func1013")
}

pub(crate) fn object_component(entity: &ComRc<IEntity>) -> Option<ComRc<IPal4ObjectComponent>> {
    entity
        .get_component(IPal4ObjectComponent::uuid())
        .and_then(|c| c.query_interface::<IPal4ObjectComponent>())
}

/// Look up an object entity's `IArmatureComponent`, if it has one.
/// Game-object DFFs only carry an armature when they ship an HAnim
/// skeleton (i.e. an animated prop); static props return `None`.
pub(crate) fn object_armature(entity: &ComRc<IEntity>) -> Option<ComRc<IArmatureComponent>> {
    entity
        .get_component(IArmatureComponent::uuid())
        .and_then(|c| c.query_interface::<IArmatureComponent>())
}

/// Start an animation clip on a game object's armature.
///
/// `looping` continuously restarts the clip; otherwise `hold_end`
/// decides whether the prop freezes on its final keyframe (doors that
/// stay open) or stops and resets to the start. No-op (with a warning)
/// when the entity has no armature.
pub(crate) fn play_object_animation(
    entity: &ComRc<IEntity>,
    keyframes: Vec<Vec<radiance::components::mesh::skinned_mesh::AnimKeyFrame>>,
    events: Vec<radiance::components::mesh::event::AnimationEvent>,
    looping: bool,
    hold_end: bool,
) -> bool {
    play_object_animation_repeated(entity, keyframes, events, looping, 1, hold_end)
}

/// Start an animation clip on a game object's armature with an explicit
/// finite `repeat_count` (`>= 1`, ignored when `looping` is `true`).
fn play_object_animation_repeated(
    entity: &ComRc<IEntity>,
    keyframes: Vec<Vec<radiance::components::mesh::skinned_mesh::AnimKeyFrame>>,
    events: Vec<radiance::components::mesh::event::AnimationEvent>,
    looping: bool,
    repeat_count: u32,
    hold_end: bool,
) -> bool {
    let Some(armature) = object_armature(entity) else {
        log::warn!(
            "play_object_animation: object '{}' has no armature; cannot animate",
            entity.name()
        );
        return false;
    };

    armature.set_animation(keyframes, events);
    configure_object_animation(&armature, looping, repeat_count, hold_end);
    true
}

fn configure_object_animation(
    armature: &ComRc<IArmatureComponent>,
    looping: bool,
    repeat_count: u32,
    hold_end: bool,
) {
    armature.set_looping(looping);
    armature.set_repeat_count(repeat_count);
    armature.set_hold_end(hold_end);
    armature.play();
}

pub(super) fn script_object_action_source(entity: &ComRc<IEntity>) -> Option<(String, String)> {
    let component = object_component(entity)?;
    let object = component.inner::<Pal4ObjectComponent>();
    // The native script wrapper admits only GOB type 6.
    if object.object_type() != GobObjectType::ACTION {
        return None;
    }
    Some((object.folder(), object.entry().file_name.to_string().ok()?))
}

pub(crate) fn play_object_script_action(
    entity: &ComRc<IEntity>,
    loader: &AssetLoader,
    folder: &str,
    model: &str,
    name: &str,
    play_times: i32,
) -> bool {
    let Some(armature) = object_armature(entity) else {
        log::warn!(
            "giObjectDoAction: object '{}' has no armature",
            entity.name()
        );
        return false;
    };
    let inner = armature.inner::<radiance::components::mesh::armature::ArmatureComponent>();
    if inner.restart_renderware_object_script_action(name, play_times) {
        return true;
    }
    let action = match loader.load_script_object_action(folder, model, name) {
        Ok(action) => action,
        Err(e) => {
            log::warn!(
                "giObjectDoAction: failed to load {name:?} for object '{}': {e:#}",
                entity.name()
            );
            if !e
                .downcast_ref::<std::io::Error>()
                .is_some_and(|error| error.kind() == std::io::ErrorKind::NotFound)
            {
                return false;
            }
            if inner.resume_renderware_object_script_action(play_times) {
                return true;
            }
            use radiance::components::mesh::skinned_mesh::AnimationState;
            if !inner.is_frame_driven()
                && inner.animation_length() > 0.
                && matches!(
                    armature.animation_state(),
                    AnimationState::Playing | AnimationState::Paused
                )
            {
                configure_object_animation(
                    &armature,
                    play_times <= 0 && play_times != -1,
                    play_times.max(1) as u32,
                    play_times == -1,
                );
                return true;
            }
            return false;
        }
    };
    let keyframes = crate::loaders::anm::load_anm_action(&action);
    if action.kf_type == 1 {
        if !action.duration.is_finite() || action.duration <= 0. {
            log::warn!(
                "giObjectDoAction: invalid duration for '{folder}{name}.anm': {}",
                action.duration
            );
            return false;
        }
        inner.play_renderware_object_script_action(keyframes, action.duration, play_times);
        inner.set_renderware_object_clip_alias(name);
        true
    } else {
        play_object_animation_repeated(
            entity,
            keyframes,
            Vec::new(),
            play_times <= 0 && play_times != -1,
            play_times.max(1) as u32,
            play_times == -1,
        )
    }
}

/// Bind the first animation in the ACTION prop's model table.
fn initialize_object_action_animation(
    entity: &ComRc<IEntity>,
    asset_loader: &Rc<AssetLoader>,
    folder: &str,
    file_name: &str,
    play_times: i32,
    hold_end: bool,
    autoplay: bool,
) {
    let Some(armature) = object_armature(entity) else {
        // Some ACTION entries (e.g. DHA) carry the action params but
        // ship no skeleton / `.anm`; nothing to animate.
        return;
    };

    match asset_loader.load_object_start_action(folder, file_name) {
        Ok((alias, action)) => {
            play_object_animation_clip(
                entity, &armature, &alias, &action, play_times, hold_end, autoplay,
            );
        }
        Err(e) => {
            log::warn!(
                "PAL4 ACTION: no initial animation for object '{}' ({}{}.tab): {:#}",
                entity.name(),
                folder,
                file_name,
                e
            );
        }
    }
}

fn play_object_animation_clip(
    entity: &ComRc<IEntity>,
    armature: &ComRc<IArmatureComponent>,
    alias: &str,
    action: &fileformats::rwbs::anm::AnmAction,
    play_times: i32,
    hold_end: bool,
    autoplay: bool,
) {
    use radiance::components::mesh::armature::ArmatureComponent;

    let keyframes = crate::loaders::anm::load_anm_action(action);
    let inner = armature.inner::<ArmatureComponent>();
    if action.kf_type == 1 {
        if !action.duration.is_finite() || action.duration <= 0. {
            log::warn!(
                "Invalid ACTION duration for '{}': {}",
                entity.name(),
                action.duration
            );
            return;
        }
        inner.play_renderware_action(keyframes, action.duration, play_times);
        inner.set_renderware_object_clip_alias(alias);
    } else {
        armature.set_animation(keyframes, Vec::new());
        configure_object_animation(
            armature,
            play_times <= 0,
            play_times.max(1) as u32,
            play_times > 0 && hold_end,
        );
    }
    if !autoplay {
        armature.pause();
    }
}

fn load_player(
    asset_loader: &Rc<AssetLoader>,
    player: Player,
    alternate: bool,
) -> anyhow::Result<ComRc<IEntity>> {
    let entity = asset_loader.load_actor(
        player.name(),
        player.costume_model(alternate),
        (!alternate).then_some("C01"),
    )?;
    if alternate {
        actor_animation_controller(&entity)
            .expect("loaded PAL4 actor lacks an animation controller")
            .inner::<Pal4ActorAnimationController>()
            .initialize_authored_default_animation()?;
    }

    entity.set_visible(false);
    entity.set_enabled(false);

    Ok(entity)
}

/// Walk an entity and its children, returning the `(min, max)` world-Y
/// across every vertex of every `IStaticMeshComponent` found, or
/// `None` if the entity tree contains no static meshes. Mirrors the
/// traversal in [`add_mesh`] but accumulates Y bounds instead of
/// feeding a ray caster.
fn entity_world_y_range(entity: &ComRc<IEntity>) -> Option<(f32, f32)> {
    let mut lo = f32::INFINITY;
    let mut hi = f32::NEG_INFINITY;
    accumulate_y_range(entity, &mut lo, &mut hi);
    if lo.is_finite() && hi.is_finite() && hi >= lo {
        Some((lo, hi))
    } else {
        None
    }
}

fn accumulate_y_range(entity: &ComRc<IEntity>, lo: &mut f32, hi: &mut f32) {
    for child in entity.children() {
        accumulate_y_range(&child, lo, hi);
    }

    if let Some(mesh) = entity.get_component(IStaticMeshComponent::uuid()) {
        let mesh = mesh.query_interface::<IStaticMeshComponent>().unwrap();
        let entity_y = entity.world_transform().position().y;
        let mesh_inner =
            mesh.inner::<radiance::components::mesh::static_mesh::StaticMeshComponent>();
        let geometries = mesh_inner.get_geometries();
        for geometry in geometries.iter() {
            for v in geometry.vertices.to_position_vec() {
                let y = entity_y + v.y;
                if y < *lo {
                    *lo = y;
                }
                if y > *hi {
                    *hi = y;
                }
            }
        }
    }
}

/// Walk an entity tree and replace every `Geometry.material` on every
/// `IStaticMeshComponent` with a `GradientYMaterialDef` keyed on
/// `[y_min, y_max]`. Must be called before the owning entity is added
/// to a scene (see `StaticMeshComponent::replace_material`).
fn apply_gradient_material(entity: &ComRc<IEntity>, y_min: f32, y_max: f32) {
    for child in entity.children() {
        apply_gradient_material(&child, y_min, y_max);
    }

    if let Some(mesh) = entity.get_component(IStaticMeshComponent::uuid()) {
        let mesh = mesh.query_interface::<IStaticMeshComponent>().unwrap();
        let mesh_inner =
            mesh.inner::<radiance::components::mesh::static_mesh::StaticMeshComponent>();
        let count = mesh_inner.geometry_count();
        for i in 0..count {
            mesh_inner.replace_material(i, GradientYMaterialDef::create(y_min, y_max));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance::components::collision::TriggerShape;
    use radiance::math::Transform;

    #[test]
    #[ignore = "requires original PAL4 actors; set PAL4_ASSET_ROOT"]
    fn scripted_player_motion_selects_named_clips_and_keeps_the_active_clip() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use radiance::components::mesh::armature::ArmatureComponent;

        let actors = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/PALActor");
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false).mount("/gamedata/PALActor", mini_fs::LocalFs::new(&actors)),
        );
        assert!(loader.load_animation("401", "C03").is_err());
        assert!(loader.load_animation("401", "C02").is_err());
        for (animation, model, clip) in [
            (Pal4ActorAnimation::Run, "101", "C03"),
            (Pal4ActorAnimation::Run, "401", "Z02"),
            (Pal4ActorAnimation::Walk, "101", "C02"),
            (Pal4ActorAnimation::Walk, "401", "Z02"),
        ] {
            let slot = 0;
            let scene = Pal4Scene::new_empty();
            let entity = loader.load_actor("test runner", model, None).unwrap();
            scene.players.borrow_mut()[slot] = entity.clone();
            scene.scene.add_entity(entity.clone());
            scene.scene.load();
            let armature = object_armature(&entity).unwrap();
            let armature = armature.inner::<ArmatureComponent>();
            let controller = scene.get_player_controller(slot).unwrap();
            let actor = controller.inner::<Pal4ActorAnimationController>();
            actor.play_script_action(clip, 0).unwrap();
            let duration = armature.animation_length();
            controller.play_default();
            scene.start_script_player_motion(slot, animation);
            assert_eq!(controller.current(), animation);
            assert_eq!(armature.animation_length(), duration);
            if clip == "C03" {
                // The generic run path must report the actual clip it loaded, too.
                controller.play(Pal4ActorAnimation::Run, Pal4ActorAnimationConfig::Looping);
            }
            scene.scene.update(duration * 0.25);
            let tick = armature.animation_tick();
            assert!(tick > 0.);
            scene.start_script_player_motion(slot, animation);
            assert_eq!(armature.animation_tick(), tick);
            let idle = if model == "101" { "C01" } else { "Z01" };
            actor.play_script_ground_idle().unwrap();
            let idle_length = armature.animation_length();
            actor.play_script_action(idle, 0).unwrap();
            assert_eq!(armature.animation_length(), idle_length);
        }
    }

    #[test]
    #[cfg(target_os = "windows")]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn stock_m14_authored_entry_publishes_actor_camera_target() {
        run_stock_m14_entry(false);
    }

    #[test]
    #[cfg(target_os = "windows")]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn stock_m14_first_visit_unbinds_hidden_monster_and_drains_bottom() {
        run_stock_m14_entry(true);
    }

    #[cfg(target_os = "windows")]
    fn run_stock_m14_entry(first_visit: bool) {
        use super::super::{
            director::OpenPAL4Director, game_menu::Pal4NativeFactory, object_blend::tests::Factory,
        };
        use radiance::{
            application::Platform,
            audio::SoftwareAudioEngine,
            comdef::{IDirector, ISceneManager},
            input::{CoreInputEngine, Key, SyntheticInputBridge},
            radiance::{TaskManager, UiManager},
            scene::DefaultSceneManager,
        };

        struct UnsetDirector(ComRc<ISceneManager>);
        impl Drop for UnsetDirector {
            fn drop(&mut self) {
                self.0.unset_director();
            }
        }

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let mut platform = Platform::new();
        let input = Rc::new(RefCell::new(SyntheticInputBridge::new(
            CoreInputEngine::new(&mut platform),
        )));
        let factory = Rc::new(Factory::default());
        let audio = Rc::new(SoftwareAudioEngine::new_headless(44100));
        let loader = AssetLoader::new(
            factory.clone(),
            audio.clone(),
            input.clone(),
            packfs::init_virtual_fs(&root, None),
        );
        let random = loader.crt_random();
        random.set_seed_override(Some(12345));
        random.set_ticks_override(31);
        let manager = ComRc::<ISceneManager>::from_object(DefaultSceneManager::new());
        let session = Rc::new(RefCell::new(Pal4Session::new()));
        session.borrow_mut().state_mut().set_player_locked(false);
        let ui = Rc::new(UiManager::new(&mut platform));
        {
            let context = ui.imgui_context();
            let mut context = context.context_mut();
            context.io_mut().display_size = [800., 600.];
            context.fonts().build_rgba32_texture();
            context.set_ini_filename(None);
        }
        let director = ComRc::<IDirector>::from_object(OpenPAL4Director::new(
            factory,
            loader.clone(),
            manager.clone(),
            ui.clone(),
            input.clone(),
            audio,
            Rc::new(TaskManager::new()),
            session.clone(),
        ));
        let native = director.inner::<OpenPAL4Director>();
        native.set_actor_controller_factory(Pal4NativeFactory::create(
            Rc::new(|_| None),
            Rc::new(|path| panic!("unexpected title transition to {path}")),
        ));
        let vm = native.vm_handle();
        if first_visit {
            vm.borrow().g.borrow_mut().restore_globals(&[100200]);
            vm.borrow_mut()
                .set_function_by_name2(loader.load_script_module("worldMap").unwrap(), "M14");
        } else {
            vm.borrow_mut()
                .set_function_by_name2(loader.load_script_module("M14").unwrap(), "func1004");
        }
        manager.set_director(director);
        let _unset = UnsetDirector(manager.clone());
        let tick = || {
            ui.update(1. / 30., |_| manager.update(1. / 30.));
            input.borrow().end_frame();
        };
        if first_visit {
            use crate::scripting::angelscript::{TraceEvent, TraceEventKind, TraceSink};
            #[derive(Default)]
            struct Trace(RefCell<Vec<String>>);
            impl TraceSink for Trace {
                fn record(&self, event: TraceEvent) {
                    if let TraceEventKind::CallSys {
                        fn_name,
                        sysfn_name,
                        ..
                    } = event.kind
                        && fn_name == "func2001"
                    {
                        self.0.borrow_mut().push(sysfn_name);
                    }
                }
            }
            let trace = Rc::new(Trace::default());
            vm.borrow_mut().set_trace_sink(Some(trace.clone()));
            let mut detach_scan = None;
            let mut shot_starts = Vec::new();
            let mut ready_scan = None;
            for scan in 1..=240 {
                tick();
                let vm = vm.borrow();
                let ctx = &vm.vm_context;
                let scene = ctx.scene.borrow();
                let Some(monster) = scene.field_monsters.iter().find(|m| m.name == "m14-01-01")
                else {
                    continue;
                };
                let other = scene
                    .field_monsters
                    .iter()
                    .find(|m| m.name == "m14-01-02")
                    .unwrap();
                let has_root = |entity| {
                    scene
                        .test_field_effect_frame(&actor_bottom_effect_tag(entity))
                        .is_some()
                };
                let calls = trace.0.take();
                for call in &calls {
                    match call.as_str() {
                        "giMonsterStopPursuit" => {
                            assert!(monster.pursuit_suppressed && other.pursuit_suppressed);
                            assert!(has_root(&monster.entity));
                        }
                        "giMonsterSetHide" => {
                            assert!(detach_scan.replace(scan).is_none());
                            assert!(ctx.is_player_locked());
                            assert_eq!(monster.ai_state, FieldMonsterAiState::Idle);
                            assert!(!monster.pursuit_suppressed && other.pursuit_suppressed);
                            assert!(!monster.entity.visible() && other.entity.visible());
                            assert!(!has_root(&monster.entity) && has_root(&other.entity));
                        }
                        "giCameraRunSingle" => {
                            assert!(scene.waiting_for_arena_ready);
                            assert!(!scene.scene.visible());
                            assert!(ctx.camera_running());
                            let target = session.borrow().state().camera_target().unwrap();
                            assert_eq!(
                                [target.x, target.y, target.z],
                                [-769.2047, -124., 1908.4164]
                            );
                            shot_starts.push(scan);
                        }
                        "giArenaReady" => {
                            assert_eq!(shot_starts.len(), 2);
                            assert!(!scene.waiting_for_arena_ready);
                            assert!(scene.scene.visible());
                            assert!(ctx.camera_running() && ctx.is_player_locked());
                            assert!(ready_scan.replace(scan).is_none());
                        }
                        _ => {}
                    }
                }
                if ready_scan.is_none() {
                    let lava01 = scene.get_object("lava01").unwrap();
                    let lava01_comp = object_component(&lava01).unwrap();
                    assert!(
                        !lava01_comp
                            .inner::<Pal4ObjectComponent>()
                            .obstacle
                            .as_ref()
                            .unwrap()
                            .borrow()
                            .running(),
                        "lava01 must stay idle before giArenaReady (scan {scan})",
                    );
                }
                if detach_scan.is_some() {
                    assert_eq!(
                        loader.released_effect_roots.borrow().available("462"),
                        usize::from(ready_scan.is_some_and(|first| scan - first + 1 >= 47)),
                        "scan {scan}",
                    );
                }
                if calls.iter().any(|name| name == "giTalk") {
                    assert!(ready_scan.is_some() && !ctx.camera_running());
                    for lava_name in [
                        "lava01", "lava02", "lava03", "lava04", "lava05", "lava06", "lava07",
                        "lava08", "lava09", "lava10", "lava12", "lava13", "lava14",
                    ] {
                        let entity = scene.get_object(lava_name).unwrap();
                        let comp = object_component(&entity).unwrap();
                        assert!(
                            comp.inner::<Pal4ObjectComponent>()
                                .obstacle
                                .as_ref()
                                .unwrap()
                                .borrow()
                                .running(),
                            "{lava_name} should be running in production after giArenaReady",
                        );
                    }
                    assert!(
                        scene.field_effects.borrow().as_ref().is_some_and(|group| {
                            group
                                .player
                                .borrow()
                                .test_root_registrations()
                                .any(|(_, tag)| {
                                    tag.is_some_and(|tag| tag.starts_with("obstacle-move:lava01:"))
                                })
                        }),
                        "lava01 H_187 move effects should be active in shared field EFT player",
                    );
                    let target = session.borrow().state().camera_target().unwrap();
                    assert_eq!(
                        [target.x, target.y, target.z],
                        [-736.8605, -220., 1780.5924]
                    );
                    drop(scene);
                    let mut scene = ctx.scene.borrow_mut();
                    scene.stop_monster_pursuit();
                    let before = *random.state();
                    scene.set_script_monster_visible("m14-01-01", true, false);
                    let monster = scene
                        .field_monsters
                        .iter()
                        .find(|m| m.name == "m14-01-01")
                        .unwrap();
                    assert!(monster.entity.visible() && !monster.pursuit_suppressed);
                    assert!(
                        scene
                            .test_field_effect_frame(&actor_bottom_effect_tag(&monster.entity))
                            .is_some()
                    );
                    assert_eq!(*random.state(), before);
                    assert_eq!(loader.released_effect_roots.borrow().available("462"), 0);
                    return;
                }
            }
            panic!("first M14 cutscene did not reach its first dialog");
        }
        let playing_wb013 = || {
            let vm = vm.borrow();
            let scene = vm.vm_context.scene.borrow();
            scene
                .world_gobs
                .iter()
                .filter_map(|((key, _), object)| {
                    if let WorldGob::Sound(entity, sound) = object
                        && entity.name() == "sound:WB013"
                        && sound.inner::<AudioSourceComponent>().playback_state()
                            == AudioSourceState::Playing
                    {
                        Some(key.clone())
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>()
        };
        let mut saw_install = false;
        for _ in 0..180 {
            tick();
            if session.borrow().state().block_name() == "3" && !saw_install {
                saw_install = true;
                let incoming = manager.scene().unwrap();
                assert!(!incoming.visible());
                let eye = incoming.camera().transform().position();
                assert!(
                    Vec3::sub(&eye, &Vec3::new(341.922_3, 235.843_67, 341.922_36)).norm() < 0.001
                );
            }
            assert!(playing_wb013().is_empty(), "WB013 started before movement");
            if vm.borrow().is_idle() && session.borrow().state().camera_mode() == Some(5) {
                break;
            }
        }
        assert!(saw_install && vm.borrow().is_idle());
        assert!(manager.scene().unwrap().visible());
        assert_eq!(session.borrow().state().block_name(), "3");
        assert!(!vm.borrow().vm_context.is_player_locked());
        let entry = vm.borrow().vm_context.leader_pos();
        let xyz = |point: Vec3| [point.x, point.y, point.z];
        assert_eq!(xyz(entry), [306.763_67, -279.665_92, 1240.866_8]);
        let target = session.borrow().state().camera_target().unwrap();
        assert_eq!([target.x, target.z], [entry.x, entry.z]);
        assert!((target.y - (-209.018_37)).abs() < 0.001);

        let sound = loader
            .load_gob("M14", "3")
            .unwrap()
            .entries
            .into_iter()
            .find(|entry| gob_name_key(&entry.name) == b"sound001")
            .unwrap();
        input.borrow().press_down(Key::W);
        tick();
        assert_eq!(xyz(vm.borrow().vm_context.leader_pos()), xyz(entry));
        assert!(playing_wb013().is_empty());
        let mut first_in_range = None;
        for scan in 1..=75 {
            random.set_ticks_override(1000 + (scan - 1) * 33);
            let previous = session.borrow().state().camera_target().unwrap();
            if gob_interaction_distance(
                previous.x - sound.position[0],
                previous.z - sound.position[2],
            ) <= sound.trigger_distance
            {
                first_in_range.get_or_insert(scan);
            }
            tick();
            let playing = if scan < 66 {
                vec![]
            } else {
                vec![b"sound001".to_vec()]
            };
            assert_eq!(playing_wb013(), playing, "movement scan {scan}");
            let position = vm.borrow().vm_context.leader_pos();
            let state = session.borrow();
            assert_eq!(state.state().camera_mode(), Some(5));
            let target = state.state().camera_target().unwrap();
            assert!(position.z < previous.z, "movement scan {scan}");
            assert_eq!([target.x, target.z], [position.x, position.z]);
            assert!((target.y - position.y - 78.497_29 * 0.9).abs() < 0.001);
        }
        assert_eq!(first_in_range, Some(66));
    }

    #[test]
    #[cfg(target_os = "windows")]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn stock_m14_inherited_effect_camera_keeps_ambient_retry_on_main_target() {
        use super::super::{
            object_blend::tests::Factory, scripting::create_script_vm, vm_context::Pal4VmContext,
        };
        use radiance::{
            application::Platform, audio::SoftwareAudioEngine, comdef::ISceneManager,
            input::CoreInputEngine, radiance::UiManager, scene::DefaultSceneManager,
        };

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let mut platform = Platform::new();
        let input = CoreInputEngine::new(&mut platform);
        let factory = Rc::new(Factory::default());
        let audio = Rc::new(SoftwareAudioEngine::new_headless(44100));
        let loader = AssetLoader::new(
            factory.clone(),
            audio.clone(),
            input.clone(),
            packfs::init_virtual_fs(&root, None),
        );
        let random = loader.crt_random();
        random.set_seed_override(Some(12345));
        random.set_ticks_override(31);
        let mut scene = Pal4Scene::load(&loader, input.clone(), "M14", "3", "3", None).unwrap();
        random.set_ticks_override(0);
        let (effect_index, _) = loader
            .load_gob("M14", "3")
            .unwrap()
            .entries
            .into_iter()
            .enumerate()
            .find(|(_, entry)| gob_name_key(&entry.name) == b"Jeffect004")
            .unwrap();
        let effect_tag = format!("gob:{effect_index}");
        {
            let effects = scene.field_effects.borrow();
            let mut player = effects.as_ref().unwrap().player.borrow_mut();
            assert_eq!(player.tag_root_frames(&effect_tag).len(), 1);
            let others: Vec<_> = player
                .test_root_frames()
                .filter_map(|(tag, _)| tag.filter(|tag| *tag != effect_tag))
                .map(str::to_owned)
                .collect();
            for tag in others {
                player.stop_tag(&tag);
            }
        }
        scene.world_gobs.retain(|(name, _), _| {
            (b"sound001".as_slice()..=b"sound008".as_slice()).contains(&name.as_slice())
        });
        let sounds: Vec<_> = scene
            .world_gobs
            .values()
            .map(|gob| match gob {
                WorldGob::Sound(_, sound) => sound.clone(),
                _ => panic!("expected an authored WB013 emitter"),
            })
            .collect();
        assert_eq!(sounds.len(), 8);

        let session = Rc::new(RefCell::new(Pal4Session::new()));
        scene
            .game_context
            .as_ref()
            .unwrap()
            .inner::<Pal4GameContext>()
            .set_session(Rc::downgrade(&session));
        let target = Vec3::new(406., -279., -763.);
        scene
            .get_player(0)
            .set_position(target.x, target.y, target.z);
        let manager = ComRc::<ISceneManager>::from_object(DefaultSceneManager::new());
        manager.push_scene(scene.scene.clone());
        let scene = Rc::new(RefCell::new(scene));
        let mut vm = create_script_vm(Pal4VmContext::new(
            factory,
            loader.clone(),
            manager,
            Rc::new(UiManager::new(&mut platform)),
            input,
            audio,
            session.clone(),
            scene.clone(),
            Rc::default(),
            Rc::default(),
        ));
        vm.vm_context.set_camera_mode(0, true);

        let eye = Vec3::new(9999., 8888., 7777.);
        let mut view = Transform::new();
        view.set_position(&eye);
        *scene.borrow().scene.camera_mut().transform_mut() = view.clone();
        let mut translated_z = Vec::new();
        for scan in 1..=45 {
            for sound in &sounds {
                sound.stop();
            }
            let seed = *random.state();
            *random.state() = 0x1234;
            vm.tick_world_gobs(0., 1. / 30., 0., false);
            assert_eq!(
                *random.state(),
                0x1234_u32.wrapping_mul(214013).wrapping_add(2531011),
                "WB013 retry on scan {scan}"
            );
            *random.state() = seed;
            let scene = scene.borrow();
            *scene.scene.camera_mut().transform_mut() = view.clone();
            scene.advance_field_effects(1. / 30., &session.borrow());
            let actual_target = session.borrow().state().camera_target().unwrap();
            assert_eq!(
                [actual_target.x, actual_target.y, actual_target.z],
                [
                    target.x,
                    target.y + scene.player_interaction_diameters[0] * 0.9,
                    target.z,
                ]
            );
            let position = scene.scene.camera().transform().position();
            if position.z != eye.z {
                assert_eq!(position.z - eye.z, 1., "scan {scan}");
                translated_z.push(scan);
            }
            if scan == 15 {
                assert_eq!(position.y - eye.y, 1.);
            }
        }
        assert_eq!(translated_z, [15, 16, 17, 30, 44, 45]);
    }

    #[test]
    #[cfg(target_os = "windows")]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_m14_airborne_fall_runs_stock_danger_recovery() {
        use super::super::{
            leap::{LeapInput, LeapStep},
            platforms::tests::UnrenderedFactory,
            scripting,
            vm_context::Pal4VmContext,
        };
        use radiance::{
            application::Platform, audio::SoftwareAudioEngine, comdef::ISceneManager,
            input::CoreInputEngine, radiance::UiManager, scene::DefaultSceneManager,
        };

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let mut platform = Platform::new();
        let input = CoreInputEngine::new(&mut platform);
        let factory = Rc::new(UnrenderedFactory(false));
        let audio = Rc::new(SoftwareAudioEngine::new_headless(44100));
        let loader = AssetLoader::new(
            factory.clone(),
            audio.clone(),
            input.clone(),
            packfs::init_virtual_fs(&root, None),
        );
        let scene = Pal4Scene::load(&loader, input.clone(), "M14", "3", "3", None).unwrap();
        let context = scene.game_context.as_ref().unwrap().clone();
        let game = context.inner::<Pal4GameContext>();
        game.set_player_diameters([80.; 4]);
        let player = scene.get_player(0);
        let collision = scene.scene.collision_world();
        let world = collision.inner::<CollisionWorldComponent>();
        // Fixed input on authored M14/3 terrain beside jump01, not a recorded player trace.
        let ray = Vec3::new(1855.8125, -200., -325.40686);
        let depth = world.static_floor_depth(&ray).unwrap();
        let origin = Vec3::new(ray.x, ray.y - depth, ray.z);
        game.resolve_movement_step(0, origin, Vec3::new_zeros());
        assert!(game.leap_zone_contact(0));
        let facing = Vec3::EAST;
        let fallen = {
            let mut leap = game.leaps[0].borrow_mut();
            let mut pos = origin;
            assert!(matches!(
                leap.step(game, 0, pos, facing, None, 0.05, LeapInput::Held, || false),
                LeapStep::Walk
            ));
            assert!(matches!(
                leap.step(game, 0, pos, facing, None, 0.05, LeapInput::Release, || {
                    false
                }),
                LeapStep::Takeoff
            ));
            for _ in 1..38 {
                let LeapStep::Airborne(to) =
                    leap.step(game, 0, pos, facing, None, 0.05, LeapInput::Idle, || false)
                else {
                    panic!("expected airborne progression before the failure threshold");
                };
                pos = to;
            }
            let LeapStep::Fall(fallen) =
                leap.step(game, 0, pos, facing, None, 0.05, LeapInput::Idle, || false)
            else {
                panic!("expected to fall beyond the authored edge");
            };
            assert!(matches!(
                leap.step(game, 0, fallen, facing, None, 0.05, LeapInput::Held, || {
                    false
                }),
                LeapStep::Hold
            ));
            fallen
        };
        player.set_position(fallen.x, fallen.y, fallen.z);
        let session = Rc::new(RefCell::new(Pal4Session::new()));
        session.borrow_mut().state_mut().set_player_locked(false);
        let ui = Rc::new(UiManager::new(&mut platform));
        let mut vm = scripting::create_script_vm(Pal4VmContext::new(
            factory,
            loader,
            ComRc::<ISceneManager>::from_object(DefaultSceneManager::new()),
            ui,
            input,
            audio,
            session,
            Rc::new(RefCell::new(scene)),
            Rc::default(),
            Rc::default(),
        ));
        vm.queue_pending_scene_events();
        assert_eq!(vm.active_scene_events("M14"), ["danger"]);
        let mut saw_lock = false;
        for _ in 0..200 {
            vm.execute_script_tick(0.05);
            vm.update_world(0.05, 0.05, !vm.is_idle());
            saw_lock |= vm.vm_context.is_player_locked();
            if vm.is_idle() {
                break;
            }
        }
        assert!(saw_lock, "danger must lock control");
        assert!(vm.is_idle(), "danger must run through its waits");
        assert!(
            !vm.vm_context.is_player_locked(),
            "danger must reopen control"
        );
        assert!(!game.leap_in_flight(0));
        assert!(game.leap_zone_contact(0));
        assert!(!game.leaps[0].borrow().override_enabled);
        assert_eq!(
            [
                player.position_x(),
                player.position_y(),
                player.position_z()
            ],
            [origin.x, origin.y, origin.z]
        );
        vm.queue_pending_scene_events();
        assert!(vm.is_idle(), "the recovered fall must not dispatch again");
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_m17_far_landing_step_boundary() {
        use super::super::platforms::tests::UnrenderedFactory;
        use radiance::audio::SoftwareAudioEngine;
        use radiance::input::{Axis, AxisState, InputEngine, Key, KeyState};

        struct NoInput;
        impl InputEngine for NoInput {
            fn get_key_state(&self, _: Key) -> KeyState {
                unreachable!()
            }
            fn get_axis_state(&self, _: Axis) -> AxisState {
                unreachable!()
            }
        }

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let input = Rc::new(RefCell::new(NoInput));
        let loader = AssetLoader::new(
            Rc::new(UnrenderedFactory(false)),
            Rc::new(SoftwareAudioEngine::new_headless(44100)),
            input.clone(),
            packfs::init_virtual_fs(&root, None),
        );
        let mut scene = Pal4Scene::load(&loader, input, "M17", "2", "2", None).unwrap();
        let context = scene.game_context.as_ref().unwrap().clone();
        let game = context.inner::<Pal4GameContext>();

        // Freeze the deck to distinguish support sampling from moving-platform timing.
        assert!(scene.set_object_position("trans01", 4.25, -8.986, 435.));
        let player = scene.get_player(0);
        let point = Vec3::new(9., 1.193, 532.);
        player.set_position(point.x, point.y, point.z);
        scene.prepare_platform_rider(0);
        assert!(scene.platform_rider.borrow().is_some());
        let coarse = Vec3::new(0., 0., 10.);
        let clearance = Vec3::new(9., 0.014, 519.45984);
        let advance = |step| Vec3::add(&point, &game.resolve_movement_step(0, point, step));
        let gap = advance(Vec3::new(0., 0., 2.));
        assert_eq!(gap.z, 534.);
        assert!(game.movement_ground(0, gap).is_none());
        // The rejected sample leaves the rider on the registry without static walls.
        let afloat = game.resolve_movement_step(0, clearance, coarse);
        assert!(Vec3::sub(&afloat, &coarse).norm() < 0.001, "{afloat:?}");
        let landing = advance(coarse);
        assert_eq!(landing.z, 542.);
        let ground = game.movement_ground(0, landing).unwrap();
        assert!((ground - 0.014).abs() < 0.001);
        player.set_position(landing.x, ground, landing.z);
        scene.prepare_platform_rider(0);
        assert!(scene.platform_rider.borrow().is_none());

        // At ordinary wall clearance the overlap can stop a step without
        // preventing the downward EVF probe from arming bypass for the next one.
        let stopped = game.resolve_movement_step(0, clearance, coarse);
        assert!(stopped.norm() < 0.001, "{stopped:?}");
        let next = game.resolve_movement_step(0, clearance, coarse);
        assert!(Vec3::sub(&next, &coarse).norm() < 0.001, "{next:?}");

        // Captured deck poses and controlled strides from the retail walking-tail replay.
        let deck_10ms = [4.23607, -8.986, 434.3846];
        let rider_10ms = [9.017592, 1.1929111, 530.7848];
        for (deck, rider, stride, expected_height) in [
            (deck_10ms, rider_10ms, 0.5, Some(1.193)),
            (deck_10ms, rider_10ms, 2., None),
            (deck_10ms, rider_10ms, 6.831, Some(0.014)),
            (
                [4.217857, -8.986, 432.6285],
                [8.999374, 1.1929111, 527.66364],
                8.495,
                None,
            ),
            (
                [4.3087583, -8.986, 441.39325],
                [9.090276, 1.1929111, 536.4284],
                8.495,
                Some(0.014),
            ),
        ] {
            assert!(scene.set_object_position("trans01", deck[0], deck[1], deck[2]));
            player.set_position(rider[0], rider[1], rider[2]);
            scene.prepare_platform_rider(0);
            assert!(scene.platform_rider.borrow().is_some(), "{rider:?}");
            let origin = Vec3::new(rider[0], rider[1], rider[2]);
            let request = Vec3::new(0., 0., stride);
            let resolved = game.resolve_movement_step(0, origin, request);
            assert!(
                Vec3::sub(&resolved, &request).norm() < 0.001,
                "{rider:?} + {stride}"
            );
            let target = Vec3::add(&origin, &resolved);
            let height = game.movement_ground(0, target);
            match expected_height {
                Some(expected) => {
                    assert!((height.unwrap() - expected).abs() < 0.001, "{target:?}");
                }
                None => assert_eq!(height, None, "{target:?}"),
            }
        }
    }

    #[test]
    #[cfg(target_os = "windows")]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_m17_platform_and_rider_move_at_the_same_gob_slot() {
        use super::super::{
            platforms::tests::UnrenderedFactory, scripting::create_script_vm, session::Pal4Session,
            vm_context::Pal4VmContext,
        };
        use radiance::{
            application::Platform, audio::SoftwareAudioEngine, comdef::ISceneManager,
            input::CoreInputEngine, radiance::UiManager, scene::DefaultSceneManager,
        };

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let mut platform = Platform::new();
        let input = CoreInputEngine::new(&mut platform);
        let factory = Rc::new(UnrenderedFactory(false));
        let audio = Rc::new(SoftwareAudioEngine::new_headless(44100));
        let loader = AssetLoader::new(
            factory.clone(),
            audio.clone(),
            input.clone(),
            packfs::init_virtual_fs(&root, None),
        );
        let mut scene = Pal4Scene::load(&loader, input.clone(), "M17", "2", "2", None).unwrap();
        let deck = scene.get_object("trans01").unwrap();
        scene.world_gobs.retain(|_, gob| {
            matches!(gob, WorldGob::Object(entity) if entity.ptr_value() == deck.ptr_value())
        });
        assert_eq!(scene.world_gobs.len(), 1);
        let leader = scene.get_player(0);
        let home = deck.transform().borrow().position();
        let world = scene.scene.collision_world();
        let world = world.inner::<CollisionWorldComponent>();
        let origin = Vec3::new(home.x, home.y + 100., home.z);
        let (_, depth) = world
            .dynamic_floor_hit_filtered(&origin, |entity| entity.ptr_value() == deck.ptr_value())
            .unwrap();
        leader.set_position(home.x, origin.y - depth, home.z);
        scene.prepare_platform_rider(0);
        assert_eq!(
            scene
                .platform_rider
                .borrow()
                .as_ref()
                .unwrap()
                .platform()
                .ptr_value(),
            deck.ptr_value()
        );

        let observe = |name: &str, scene: &mut Pal4Scene| {
            let sample = Rc::new(Cell::new(None));
            let output = sample.clone();
            let entity = CoreEntity::create(name.into(), true);
            let (leader, deck) = (leader.clone(), deck.clone());
            let sound = AudioSourceComponent::create_scheduled(
                entity.clone(),
                audio.clone(),
                None,
                Codec::Wav,
                AudioNodeConfig::default(),
                move |_, _, _| {
                    output.set(Some((
                        deck.transform().borrow().position(),
                        leader.transform().borrow().position(),
                    )));
                    None
                },
            );
            scene.world_gobs.insert(
                (name.as_bytes().to_vec(), 0),
                WorldGob::Sound(entity, sound),
            );
            sample
        };
        let before = observe("a-probe", &mut scene);
        let after = observe("z-probe", &mut scene);
        let ctx = Pal4VmContext::new(
            factory,
            loader,
            ComRc::<ISceneManager>::from_object(DefaultSceneManager::new()),
            Rc::new(UiManager::new(&mut platform)),
            input,
            audio,
            Rc::new(RefCell::new(Pal4Session::new())),
            Rc::new(RefCell::new(scene)),
            Rc::default(),
            Rc::default(),
        );
        let mut vm = create_script_vm(ctx);
        let mounted = leader.transform().borrow().position();
        let scripted_target = Vec3::add(&home, &Vec3::new(5., 0., 0.));
        let scripted = vm
            .vm_context()
            .move_script_object("trans01", 0.1, scripted_target)
            .unwrap();
        vm.update_world(0.1, 0.1, false);
        assert!(scripted.get());
        let (before_deck, _) = before.get().unwrap();
        let (after_deck, after_rider) = after.get().unwrap();
        assert!(Vec3::sub(&before_deck, &scripted_target).norm() < 0.001);
        assert!(Vec3::sub(&after_deck, &before_deck).norm() < 0.001);
        assert!(
            Vec3::sub(&after_rider, &mounted).norm() < 0.001,
            "a scripted pose change before the platform's slot must not carry the rider"
        );

        for _ in 0..100 {
            let prior = (
                deck.transform().borrow().position(),
                leader.transform().borrow().position(),
            );
            vm.update_world(0.1, 0.1, false);
            let (earlier_deck, earlier_rider) = before.get().unwrap();
            let (later_deck, later_rider) = after.get().unwrap();
            assert!(Vec3::sub(&earlier_deck, &prior.0).norm() < 0.001);
            assert!(Vec3::sub(&earlier_rider, &prior.1).norm() < 0.001);
            let delta = Vec3::sub(&later_deck, &earlier_deck);
            if delta.norm() > 0.01 {
                let carry = Vec3::sub(&later_rider, &earlier_rider);
                assert!(Vec3::sub(&carry, &delta).norm() < 0.001);
                let final_position = leader.transform().borrow().position();
                assert!(Vec3::sub(&final_position, &later_rider).norm() < 0.001);
                return;
            }
        }
        panic!("M17/2/trans01 did not move");
    }

    #[test]
    #[cfg(target_os = "windows")]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_m08_empty_float_does_not_carry_scripted_translation() {
        use super::super::{
            platforms::tests::UnrenderedFactory, scripting::create_script_vm, session::Pal4Session,
            vm_context::Pal4VmContext,
        };
        use radiance::{
            application::Platform, audio::SoftwareAudioEngine, comdef::ISceneManager,
            input::CoreInputEngine, radiance::UiManager, scene::DefaultSceneManager,
        };

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let mut platform = Platform::new();
        let input = CoreInputEngine::new(&mut platform);
        let factory = Rc::new(UnrenderedFactory(false));
        let audio = Rc::new(SoftwareAudioEngine::new_headless(44100));
        let loader = AssetLoader::new(
            factory.clone(),
            audio.clone(),
            input.clone(),
            packfs::init_virtual_fs(&root, None),
        );
        let scene = Pal4Scene::load(&loader, input.clone(), "M08", "2", "2", None).unwrap();
        let deck = scene.get_object("floor02").unwrap();
        let player = scene.get_player(0);
        let home = deck.transform().borrow().position();
        let origin = Vec3::new(home.x, home.y + 100., home.z);
        let world = scene.scene.collision_world();
        let (_, depth) = world
            .inner::<CollisionWorldComponent>()
            .dynamic_floor_hit_filtered(&origin, |entity| entity.ptr_value() == deck.ptr_value())
            .unwrap();
        let mounted = Vec3::new(home.x, origin.y - depth, home.z);
        player.set_position(mounted.x, mounted.y, mounted.z);
        let scene = Rc::new(RefCell::new(scene));
        let mut vm = create_script_vm(Pal4VmContext::new(
            factory,
            loader,
            ComRc::<ISceneManager>::from_object(DefaultSceneManager::new()),
            Rc::new(UiManager::new(&mut platform)),
            input,
            audio,
            Rc::new(RefCell::new(Pal4Session::new())),
            scene.clone(),
            Rc::default(),
            Rc::default(),
        ));
        let target = Vec3::add(&home, &Vec3::new(5., 0., 0.));
        let done = vm
            .vm_context()
            .move_script_object("floor02", 0.1, target)
            .unwrap();
        vm.update_world(0.1, 0.1, false);
        assert!(done.get());
        assert!(Vec3::sub(&deck.transform().borrow().position(), &target).norm() < 0.001);
        assert_eq!(
            scene
                .borrow()
                .platform_rider
                .borrow()
                .as_ref()
                .unwrap()
                .platform()
                .ptr_value(),
            deck.ptr_value()
        );
        assert!(Vec3::sub(&player.transform().borrow().position(), &mounted).norm() < 0.001);
    }

    #[test]
    #[cfg(target_os = "windows")]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_m08_loaded_object_cameras_start_in_world_updates() {
        use super::super::{
            platforms::tests::UnrenderedFactory, scripting::create_script_vm, session::Pal4Session,
            vm_context::Pal4VmContext,
        };
        use radiance::{
            application::Platform, audio::SoftwareAudioEngine, comdef::ISceneManager,
            input::CoreInputEngine, radiance::UiManager, scene::DefaultSceneManager,
        };

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let mut platform = Platform::new();
        let input = CoreInputEngine::new(&mut platform);
        let ui = Rc::new(UiManager::new(&mut platform));
        let factory = Rc::new(UnrenderedFactory(false));
        let audio = Rc::new(SoftwareAudioEngine::new_headless(44100));
        let loader = asset_loader::AssetLoader::new(
            factory.clone(),
            audio.clone(),
            input.clone(),
            packfs::init_virtual_fs(&root, None),
        );
        for block in ["2", "3"] {
            let scene = Rc::new(RefCell::new(
                Pal4Scene::load(&loader, input.clone(), "M08", block, block, None).unwrap(),
            ));
            // Keep the loaded gameplay objects but avoid loading renderer resources.
            let camera_scene = CoreScene::create();
            let target = Vec3::new(0., 0., 0.);
            camera_scene
                .camera_mut()
                .transform_mut()
                .set_position(&Vec3::new(0., 40., 100.))
                .look_at(&target);
            let manager = ComRc::<ISceneManager>::from_object(DefaultSceneManager::new());
            manager.push_scene(camera_scene);
            let ctx = Pal4VmContext::new(
                factory.clone(),
                loader.clone(),
                manager,
                ui.clone(),
                input.clone(),
                audio.clone(),
                Rc::new(RefCell::new(Pal4Session::new())),
                scene.clone(),
                Rc::default(),
                Rc::default(),
            );
            ctx.persistent_state_mut()
                .set_scene("M08".into(), block.into());
            ctx.persistent_state_mut().set_camera_target(Some(target));
            let mut vm = create_script_vm(ctx);
            for name in ["camera1", "camera2"] {
                let entity = scene.borrow().get_object(name).unwrap();
                assert!(vm.vm_context_mut().start_object_camera(&entity));
                assert!(!vm.vm_context().camera_running());
                vm.tick_world_gobs(0., 0., 0., false);
                assert!(
                    vm.vm_context().camera_running()
                        && vm.vm_context().session().camera_input_blocked(),
                    "M08/{block}/{name} did not start in the world update pass"
                );
                assert!(scene.borrow_mut().reset_object(name));
                vm.tick_world_gobs(0., 0., 0., false);
                assert!(!vm.vm_context().object_camera_running());
                assert!(!vm.vm_context().camera_running());
                assert!(!vm.vm_context().session().camera_input_blocked());
            }
        }
    }

    #[test]
    #[ignore = "requires original PAL4 actors; set PAL4_ASSET_ROOT"]
    fn shipped_finite_actor_actions_wait_for_the_default_handoff() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use radiance::components::mesh::{
            armature::ArmatureComponent, skinned_mesh::AnimationState,
        };

        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let loader = eft_fixture_loader(mini_fs::MiniFs::new(false).mount(
            "/gamedata/PALActor",
            mini_fs::LocalFs::new(root.join("gamedata/PALActor")),
        ));
        for (model, clip, fallback) in [
            ("101", "C02", "C01"),
            ("101", "J14", "C01"),
            ("407", "C02", "Z01"),
        ] {
            let entity = loader.load_actor(model, model, None).unwrap();
            let armature = object_armature(&entity).unwrap();
            let armature_inner = armature.inner::<ArmatureComponent>();
            let controller = actor_animation_controller(&entity).unwrap();
            let actor = controller.inner::<Pal4ActorAnimationController>();
            let scene = CoreScene::create();
            scene.add_entity(entity);
            scene.load();
            let fallback_length = loader
                .load_anm(model, fallback)
                .unwrap()
                .iter()
                .filter_map(|track| track.last())
                .map(|key| key.timestamp)
                .fold(0., f32::max);
            let first_marker = loader.load_amf(model, clip).into_iter().next();
            if clip == "J14" {
                assert_eq!(first_marker.as_ref().unwrap().name, "hold");
            }
            for count in [1, 2, 3] {
                for overshoot in [0., 0.125] {
                    actor.play_script_action(clip, count).unwrap();
                    let length = armature_inner.animation_length();
                    assert_ne!(length, fallback_length);
                    assert!(!actor.do_action_sync_completed(count));
                    for cycle in 1..=count {
                        let before_boundary = if let Some(marker) = &first_marker {
                            scene.update(marker.tick);
                            assert_eq!(armature_inner.animation_tick(), marker.tick);
                            assert_eq!(armature.animation_state(), AnimationState::Playing);
                            assert_eq!(
                                armature_inner.animation_repeat_count(),
                                (count - cycle + 1) as u32
                            );
                            marker.tick
                        } else {
                            0.
                        };
                        scene.update(length - before_boundary + overshoot);
                        assert_eq!(
                            armature_inner.animation_repeat_count(),
                            (count - cycle) as u32
                        );
                        assert_eq!(
                            armature_inner.animation_tick(),
                            if count == 1 { length } else { 0. }
                        );
                        assert!(!actor.do_action_sync_completed(count));
                        assert!(!controller.animation_completed());
                    }
                    assert_eq!(armature.animation_state(), AnimationState::Paused);
                    scene.update(0.);
                    assert!(actor.do_action_sync_completed(count));
                    assert_eq!(actor.current(), Pal4ActorAnimation::Idle);
                    assert_eq!(armature_inner.animation_length(), fallback_length);
                    assert_eq!(armature_inner.animation_tick(), 0.);
                    assert!(armature_inner.animation_looping());
                }
            }
        }
    }

    #[test]
    #[ignore = "requires original PAL4 packs; set PAL4_ASSET_ROOT"]
    fn shipped_action_prop_uses_native_frame_clock() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use radiance::components::mesh::{
            armature::ArmatureComponent, skinned_mesh::AnimationState,
        };

        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let pack = |name| packfs::cpk::CpkFs::new(root.join("gamedata").join(name)).unwrap();
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false)
                .mount("/gamedata/palobject", pack("palobject.cpk"))
                .mount("/gamedata/scenedata", pack("scenedata.cpk")),
        );
        let gob = loader.load_gob("M01", "1").unwrap();
        let (index, entry) = gob
            .entries
            .iter()
            .enumerate()
            .find(|(_, entry)| entry.name.to_string().is_ok_and(|name| name == "title01"))
            .unwrap();
        assert_eq!(gob.header.object_types[index], GobObjectType::ACTION);
        assert!(entry.action_default_play());
        assert_eq!(entry.action_play_times(), Some(-1));
        let folder = "gamedata\\PALObject\\OT03\\";
        let entity = loader.load_object("title01", folder, "OT03").unwrap();
        let armature = object_armature(&entity).unwrap();
        let inner = armature.inner::<ArmatureComponent>();
        assert!(inner.is_frame_driven());
        let frame = armature.bones()[3].clone();
        let scene = CoreScene::create();
        scene.add_entity(entity.clone());
        scene.load();
        let pose = || {
            let transform = frame.transform();
            let transform = transform.borrow();
            let m = transform.matrix();
            [m[0][0], m[1][1], m[1][3], m[2][3]].map(f32::to_bits)
        };
        let start = [0xbf7ffffe, 0x33800000, 0xc0a04625, 0xbd53876e];
        let interior = [0xbf7ffffe, 0x33800000, 0xc0a06143, 0xbd53876e];
        let duration = f32::from_bits(0x40155556);
        let step = f32::from_bits(0x3c4a11c1);
        initialize_object_action_animation(&entity, &loader, folder, "OT03", -1, false, true);
        scene.update(step);
        assert_ne!(pose(), start);
        assert!(play_object_script_action(
            &entity,
            &loader,
            "no-animation-source/",
            "OT03",
            "ot03",
            -1,
        ));
        assert_eq!(inner.animation_tick(), 0.);
        assert_eq!(pose(), start);
        for overshoot in [0., 0.125] {
            initialize_object_action_animation(&entity, &loader, folder, "OT03", -1, false, true);
            assert_eq!(inner.animation_length(), duration);
            scene.update(step);
            assert_eq!(pose(), interior);
            initialize_object_action_animation(&entity, &loader, folder, "OT03", -1, false, true);
            scene.update(duration + overshoot);
            assert_eq!(inner.animation_tick(), 0.);
            assert_eq!(pose(), start);
            scene.update(step);
            assert_eq!(pose(), interior);

            for hold_end in [false, true] {
                initialize_object_action_animation(
                    &entity, &loader, folder, "OT03", 2, hold_end, true,
                );
                scene.update(duration + overshoot);
                assert_eq!(inner.animation_repeat_count(), 1);
                assert_eq!(inner.animation_state(), AnimationState::Playing);
                assert_eq!(pose(), start);
                scene.update(duration + overshoot);
                assert_eq!(inner.animation_repeat_count(), 0);
                assert_eq!(inner.animation_state(), AnimationState::Paused);
                assert_eq!(pose(), start);
                scene.update(step);
                assert_eq!(pose(), start);
            }
        }

        // A direct legacy animation still switches the native clock off.
        let action = loader.load_object_animation(folder, "OT03").unwrap();
        play_object_animation(&entity, action.keyframes, action.events, false, true);
        scene.update(duration + 0.125);
        assert_eq!(inner.animation_state(), AnimationState::Paused);
        assert_ne!(pose(), start);
    }

    #[test]
    #[ignore = "requires original PAL4 packs; set PAL4_ASSET_ROOT"]
    fn shipped_scripted_chest_action_waits_for_its_task() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use radiance::components::mesh::{
            armature::ArmatureComponent, skinned_mesh::AnimationState,
        };

        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let pack = |name| packfs::cpk::CpkFs::new(root.join("gamedata").join(name)).unwrap();
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false)
                .mount("/gamedata/palobject", pack("palobject.cpk"))
                .mount("/gamedata/scenedata", pack("scenedata.cpk")),
        );
        let gob = loader.load_gob("M10", "10").unwrap();
        let chest = gob
            .entries
            .iter()
            .enumerate()
            .find_map(|(index, entry)| {
                (entry
                    .name
                    .to_string()
                    .is_ok_and(|name| name == "treasure01")
                    && gob.header.object_types[index] == GobObjectType::ACTION)
                    .then_some(entry)
            })
            .unwrap();
        assert!(!chest.action_default_play());
        let authored_count = chest.action_play_times().unwrap();
        assert_eq!(authored_count, 1);
        let folder = "gamedata\\PALObject\\OM08\\";
        let entity = loader.load_object("treasure01", folder, "OM08").unwrap();
        for kind in [GobObjectType::ACTION, GobObjectType::MACHINE] {
            let candidate = CoreEntity::create("candidate".into(), true);
            candidate.add_component(
                IPal4ObjectComponent::uuid(),
                Pal4ObjectComponent::create(chest.clone(), kind, Mat44::new_identity())
                    .query_interface::<IComponent>()
                    .unwrap(),
            );
            assert_eq!(
                script_object_action_source(&candidate),
                (kind == GobObjectType::ACTION).then(|| (folder.into(), "OM08".into()))
            );
        }
        let armature = object_armature(&entity).unwrap();
        let inner = armature.inner::<ArmatureComponent>();
        assert!(inner.is_frame_driven());
        let scene = CoreScene::create();
        scene.add_entity(entity.clone());
        scene.load();

        let pose = || {
            armature
                .bones()
                .iter()
                .map(|bone| {
                    let transform = bone.transform();
                    let transform = transform.borrow();
                    let matrix = transform.matrix();
                    std::array::from_fn::<_, 4, _>(|row| matrix[row].map(f32::to_bits))
                })
                .collect::<Vec<_>>()
        };
        assert!(play_object_script_action(
            &entity, &loader, folder, "OM08", "OM08", 0
        ));
        let duration = inner.animation_length();
        scene.update(duration);
        assert_eq!(inner.animation_tick(), 0.);
        assert!(play_object_script_action(
            &entity, &loader, folder, "OM08", "om08", -1
        ));
        scene.update(0.125);
        assert_eq!(inner.animation_tick(), 0.125);
        assert!(!super::super::vm_context::Pal4VmContext::object_act_completed(&entity));
        scene.update(duration - 0.125);
        assert!(super::super::vm_context::Pal4VmContext::object_act_completed(&entity));
        assert_eq!(inner.animation_tick(), duration);

        for overshoot in [0., 0.125] {
            // M10::func7013 requests exactly this hold-at-end action.
            inner.set_renderware_gob_cycles(authored_count);
            assert!(play_object_script_action(
                &entity, &loader, folder, "OM08", "om08", -1
            ));
            assert!(!super::super::vm_context::Pal4VmContext::object_act_completed(&entity));
            let start = pose();
            let duration = inner.animation_length();
            assert_eq!(duration, 1.);
            scene.update(duration + overshoot);
            assert_eq!(inner.animation_tick(), duration);
            assert_eq!(inner.animation_state(), AnimationState::Paused);
            assert!(super::super::vm_context::Pal4VmContext::object_act_completed(&entity));
            let end = pose();
            assert_ne!(end, start);
            scene.update(0.125);
            assert_eq!(pose(), end);

            for count in [1, 2] {
                assert!(play_object_script_action(
                    &entity, &loader, folder, "OM08", "OM08", count
                ));
                for remaining in (0..count as u32).rev() {
                    scene.update(duration + overshoot);
                    assert_eq!(inner.animation_repeat_count(), remaining);
                    assert_eq!(inner.animation_state(), AnimationState::Playing);
                    assert_eq!(pose(), start);
                }
                scene.update(0.125);
                assert_eq!(inner.animation_state(), AnimationState::Paused);
                assert_eq!(pose(), start);
            }

            assert!(play_object_script_action(
                &entity, &loader, folder, "OM08", "OM08", 0
            ));
            scene.update(duration + overshoot);
            assert_eq!(inner.animation_tick(), 0.);
            assert_eq!(inner.animation_state(), AnimationState::Playing);
            assert_eq!(pose(), start);

            inner.set_renderware_gob_cycles(authored_count);
            assert!(play_object_script_action(
                &entity, &loader, folder, "OM08", "OM08", 2
            ));
            scene.update(duration + overshoot);
            assert_eq!(inner.animation_repeat_count(), 1);
            assert_eq!(inner.animation_state(), AnimationState::Playing);
            scene.update(0.125);
            assert_eq!(inner.animation_repeat_count(), 0);
            assert_eq!(inner.animation_state(), AnimationState::Playing);
            scene.update(0.125);
            assert_eq!(inner.animation_state(), AnimationState::Paused);
            assert_eq!(pose(), start);

            inner.set_renderware_gob_cycles(authored_count);
            assert!(play_object_script_action(
                &entity, &loader, folder, "OM08", "OM08", 0
            ));
            scene.update(duration + overshoot);
            assert_eq!(inner.animation_state(), AnimationState::Paused);
            assert_eq!(pose(), start);
        }
    }

    #[test]
    #[ignore = "requires original Q06 GOB and JQU animation; set PAL4_ASSET_ROOT"]
    fn q06_action_without_autoplay_retains_first_clip_for_a_rejected_alias() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use radiance::components::mesh::{
            armature::ArmatureComponent, skinned_mesh::AnimationState,
        };

        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let pack = |name| packfs::cpk::CpkFs::new(root.join("gamedata").join(name)).unwrap();
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false)
                .mount("/gamedata/palobject", pack("palobject.cpk"))
                .mount("/gamedata/scenedata", pack("scenedata.cpk")),
        );
        let gob = loader.load_gob("Q06", "QN03").unwrap();
        let (entry, kind) = gob
            .entries
            .iter()
            .zip(gob.header.object_types)
            .find(|(entry, _)| entry.name.to_string().is_ok_and(|name| name == "SO001"))
            .unwrap();
        assert_eq!(kind, GobObjectType::ACTION);
        assert!(!entry.action_default_play());
        let folder = entry.folder.to_string().unwrap();
        let model = entry.file_name.to_string().unwrap();
        let object = loader.load_object("SO001", &folder, &model).unwrap();
        object.add_tag(TAG_OBJECT);
        object.add_component(
            IPal4ObjectComponent::uuid(),
            Pal4ObjectComponent::create(entry.clone(), kind, Mat44::new_identity())
                .query_interface::<IComponent>()
                .unwrap(),
        );
        let mut field = Pal4Scene::new_empty();
        let scene = field.scene.clone();
        scene.add_entity(object.clone());
        scene.load();
        initialize_object_action_animation(
            &object,
            &loader,
            &folder,
            &model,
            entry.action_play_times().unwrap_or(0),
            entry.action_holding_end(),
            entry.action_default_play(),
        );
        let armature = object_armature(&object).unwrap();
        let clock = armature.inner::<ArmatureComponent>();
        let duration = clock.animation_length();
        assert!(!clock.is_frame_driven());
        assert_eq!(duration.to_bits(), 0x3fd5_5556);
        scene.update(duration);
        assert_eq!(clock.animation_tick(), 0.);
        assert_eq!(clock.animation_state(), AnimationState::Paused);
        let bone_world_poses = || {
            armature
                .bones()
                .iter()
                .map(|bone| *bone.world_transform().matrix().floats())
                .collect::<Vec<_>>()
        };
        let initial_pose = bone_world_poses();
        assert!(
            loader
                .load_script_object_action(&folder, &model, "OM07")
                .is_err()
        );
        for (index, delta) in [
            f32::from_bits(duration.to_bits() - 1),
            duration,
            f32::from_bits(duration.to_bits() + 1),
        ]
        .into_iter()
        .enumerate()
        {
            if index != 0 {
                assert!(play_object_script_action(
                    &object, &loader, &folder, &model, "JQU", 0,
                ));
            }
            assert!(play_object_script_action(
                &object, &loader, &folder, &model, "OM07", -1,
            ));
            assert!(!super::super::vm_context::Pal4VmContext::object_act_completed(&object));
            scene.update(delta);
            assert_eq!(clock.animation_tick(), delta.min(duration));
            assert_eq!(
                super::super::vm_context::Pal4VmContext::object_act_completed(&object),
                delta >= duration
            );
            assert_ne!(bone_world_poses(), initial_pose);
        }

        assert!(play_object_script_action(
            &object, &loader, &folder, &model, "JQU", 2
        ));
        scene.update(0.125);
        assert!(field.reset_object("SO001"));
        scene.update(duration);
        assert_eq!(clock.animation_tick(), 0.125);
        assert_eq!(clock.animation_repeat_count(), 2);
        assert_eq!(clock.animation_state(), AnimationState::Paused);
        assert!(object.enabled());
    }

    #[test]
    #[ignore = "requires original PAL4 object archive; set PAL4_ASSET_ROOT"]
    fn shipped_object_action_table_resolves_secondary_aliases() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;

        let archive = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/palobject.cpk");
        let loader = eft_fixture_loader(mini_fs::MiniFs::new(false).mount(
            "/gamedata/PALObject",
            packfs::cpk::CpkFs::new(archive).unwrap(),
        ));
        let folder = "gamedata\\PALObject\\OJ16\\";
        let second = loader
            .load_script_object_action(folder, "OJ16", "oj17")
            .unwrap();
        let authored = loader.load_object_action(folder, "OJ17").unwrap();
        assert_eq!(second.duration, authored.duration);
        let first = loader.load_object_action(folder, "OJ16").unwrap();
        assert_eq!(
            loader
                .load_object_start_action(folder, "OJ16")
                .unwrap()
                .1
                .duration,
            first.duration,
        );
        assert!(loader.load_object_start_action(folder, "OJ17").is_err());
        for invalid in ["OJ", "OJ17.anm", "OJ17 "] {
            assert!(
                loader
                    .load_script_object_action(folder, "OJ16", invalid)
                    .is_err()
            );
        }
    }

    #[test]
    #[ignore = "requires original PAL4 actors; set PAL4_ASSET_ROOT"]
    fn shipped_actor_scene_ticks_match_native_hanim_poses() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        use radiance::components::mesh::{armature::ArmatureComponent, event::AnimationEvent};

        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let loader = eft_fixture_loader(mini_fs::MiniFs::new(false).mount(
            "/gamedata/PALActor",
            mini_fs::LocalFs::new(root.join("gamedata/PALActor")),
        ));
        // Local transform words returned by the native actor tick and type-1 apply
        // callback in both executables.
        let fixtures = [
            (
                "101",
                "C02",
                1,
                &[
                    (0, [0x3f7fd13c, 0x421745dc, 0x3bbbfb65]),
                    (0x3c4a11c1, [0x3f7fd13b, 0x421788b3, 0x3ce76be9]),
                    (0x3d088889, [0x3f7fd13c, 0x4217fa82, 0x3d885c6e]),
                    (0x3fa22222, [0x3f7fd13c, 0x421745dc, 0x3bbbfb60]),
                ][..],
            ),
            (
                "B19",
                "C01",
                46,
                &[
                    (0, [0x3db9e6f4, 0xb585e314, 0xb5b29150]),
                    (0x3c4a11c1, [0x3db9f01b, 0xb5c12ce4, 0xb59e5b8f]),
                    (0x3d088889, [0x3dba007a, 0xb6131018, 0xb577e465]),
                    (0x40000000, [0x3db9e6f4, 0xb585e314, 0xb5b29150]),
                ][..],
            ),
        ];
        for (actor, clip, index, samples) in fixtures {
            let entity = loader.load_actor(actor, actor, None).unwrap();
            let armature = object_armature(&entity).unwrap();
            let controller = actor_animation_controller(&entity).unwrap();
            let weapon = CoreEntity::create("loop marker witness".into(), true);
            controller
                .inner::<Pal4ActorAnimationController>()
                .set_weapon_entities(vec![weapon.clone()]);
            let bone = armature.bones()[index].clone();
            let scene = CoreScene::create();
            scene.add_entity(entity);
            scene.load();
            let matrix_sample = || {
                let transform = bone.transform();
                let pose = transform.borrow();
                [
                    pose.matrix()[0][1],
                    pose.matrix()[1][3],
                    pose.matrix()[2][3],
                ]
                .map(f32::to_bits)
            };
            for &(time, expected) in samples {
                armature.set_animation(loader.load_anm(actor, clip).unwrap(), Vec::new());
                scene.update(f32::from_bits(time));
                assert_eq!(matrix_sample(), expected, "{actor}/{clip}, t={time:08x}");
            }
            let length = armature.inner::<ArmatureComponent>().animation_length();
            for overshoot in [0., 0.125] {
                controller.play_animation(
                    loader.load_anm(actor, clip).unwrap(),
                    vec![
                        AnimationEvent::new("wpshow".into(), 0.),
                        AnimationEvent::new("wphide".into(), length),
                        AnimationEvent::new("wpshow".into(), length + 0.0625),
                    ],
                    Pal4ActorAnimationConfig::Looping,
                );
                scene.update(length + overshoot);
                assert_eq!(armature.inner::<ArmatureComponent>().animation_tick(), 0.);
                assert_eq!(matrix_sample(), samples[0].1);
                assert!(
                    !weapon.visible(),
                    "only markers through clip end fire on wrap"
                );
                scene.update(f32::from_bits(samples[1].0));
                assert_eq!(matrix_sample(), samples[1].1);
                assert!(weapon.visible(), "the start marker fires on the next tick");
            }
        }
    }

    #[test]
    fn ambient_replay_reseeds_only_when_armed_and_due_in_range() {
        let random = Pal4CrtRandom::new();
        random.set_seed_override(Some(1));
        let mut replay = SoundReplay::default();
        let bounds = (2.0, 2.0);
        *random.state() = 0x1234_5678;
        assert!(!replay.advance(10.0, false, false, bounds, &random));
        assert_eq!(*random.state(), 0x1234_5678);
        assert!(replay.advance(0.25, true, false, bounds, &random));
        assert_eq!(random.script_integer(0, 100), 67);

        assert!(!replay.advance(10.0, true, true, bounds, &random));
        assert!(!replay.advance(1.0, true, false, bounds, &random));
        assert!(!replay.advance(10.0, false, false, bounds, &random));
        assert_ne!(*random.state(), 0x0029_e2c0);
        assert!(replay.advance(1.0, true, false, bounds, &random));
        assert_eq!(*random.state(), 0x0029_e2c0);

        assert!(!replay.advance(1.0, true, false, bounds, &random));
        *random.state() = 0x1234_5678;
        assert!(!replay.advance(1.0, true, true, bounds, &random));
        assert_eq!(*random.state(), 0x0029_e2c0);
    }

    #[cfg(target_os = "windows")]
    fn m14_ambient_sweep(
        scan: usize,
        targets: &[Vec3],
        far: Vec3,
        force_stops: bool,
        sounds: &[ComRc<IAudioSourceComponent>],
    ) -> Vec3 {
        if scan == 1 {
            return far;
        }
        let index = ((scan - 2) / 40) % targets.len();
        let phase = (scan - 2) % 40;
        // In the native stress control, each of the three starts lasts seven scans.
        if force_stops && matches!(phase, 7 | 14 | 21) {
            sounds[index].stop();
        }
        if phase < 20 {
            Vec3::add(&targets[index], &Vec3::new(0., 10_000., 0.))
        } else {
            far
        }
    }

    #[test]
    #[cfg(target_os = "windows")]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn m14_ambient_retry_uses_the_camera_target_instead_of_the_leader_or_eye() {
        use super::super::{
            platforms::tests::UnrenderedFactory, scripting::create_script_vm,
            vm_context::Pal4VmContext,
        };
        use radiance::{
            application::Platform, audio::SoftwareAudioEngine, comdef::ISceneManager,
            input::CoreInputEngine, radiance::UiManager, scene::DefaultSceneManager,
        };

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let mut platform = Platform::new();
        let input = CoreInputEngine::new(&mut platform);
        let ui = Rc::new(UiManager::new(&mut platform));
        let factory = Rc::new(UnrenderedFactory(false));
        let audio = Rc::new(SoftwareAudioEngine::new_headless(44100));
        let loader = AssetLoader::new(
            factory.clone(),
            audio.clone(),
            input.clone(),
            packfs::init_virtual_fs(&root, None),
        );
        let random = loader.crt_random();
        random.set_seed_override(Some(12345));

        for block in ["1", "3"] {
            let mut scene =
                Pal4Scene::load(&loader, input.clone(), "M14", block, block, None).unwrap();
            let gob = loader.load_gob("M14", block).unwrap();
            let emitters: BTreeMap<_, _> = gob
                .entries
                .iter()
                .enumerate()
                .filter(|(i, entry)| {
                    gob.header.object_types[*i] == GobObjectType::SOUND
                        && entry.active != 0
                        && entry
                            .sound_name()
                            .is_some_and(|name| name.eq_ignore_ascii_case("WB013"))
                        && entry.trigger_distance > 0.
                })
                .map(|(index, entry)| ((gob_name_key(&entry.name).to_vec(), index), entry))
                .collect();
            assert_eq!(emitters.len(), if block == "1" { 13 } else { 8 });
            let (key, entry) = emitters.first_key_value().unwrap();
            let all_sounds: WorldGobs = scene
                .world_gobs
                .iter()
                .filter(|(key, _)| emitters.contains_key(*key))
                .map(|(key, sound)| (key.clone(), sound.clone()))
                .collect();
            scene.world_gobs.retain(|candidate, _| candidate == key);
            assert!(matches!(
                scene.world_gobs.get(key),
                Some(WorldGob::Sound(..))
            ));
            let position = Vec3::from(entry.position);
            let radius = entry.trigger_distance;
            let on_radius = Vec3::new(position.x + radius, position.y + 10_000., position.z);
            assert_eq!(on_radius.x - position.x, radius);
            let far = Vec3::new(on_radius.x + 0.25, on_radius.y, on_radius.z);
            let leader = scene.get_player(0);
            leader.set_position(position.x, position.y, position.z);
            let session = Rc::new(RefCell::new(Pal4Session::new()));
            scene
                .game_context
                .as_ref()
                .unwrap()
                .inner::<Pal4GameContext>()
                .set_session(Rc::downgrade(&session));
            let camera_scene = CoreScene::create();
            camera_scene
                .camera_mut()
                .transform_mut()
                .set_position(&position);
            let manager = ComRc::<ISceneManager>::from_object(DefaultSceneManager::new());
            manager.push_scene(camera_scene.clone());
            let scene = Rc::new(RefCell::new(scene));
            let mut vm = create_script_vm(Pal4VmContext::new(
                factory.clone(),
                loader.clone(),
                manager,
                ui.clone(),
                input.clone(),
                audio.clone(),
                session.clone(),
                scene.clone(),
                Rc::default(),
                Rc::default(),
            ));

            *random.state() = 0x1234;
            session
                .borrow_mut()
                .state_mut()
                .set_camera_target(Some(far));
            vm.tick_world_gobs(0., 1. / 60., 0., false);
            assert_eq!(
                *random.state(),
                0x1234,
                "M14/{block}: target just outside horizontal radius"
            );

            leader.set_position(far.x, far.y, far.z);
            camera_scene.camera_mut().transform_mut().set_position(&far);
            session
                .borrow_mut()
                .state_mut()
                .set_camera_target(Some(on_radius));
            vm.tick_world_gobs(0., 1. / 60., 0., false);
            assert_eq!(
                *random.state(),
                12345_u32.wrapping_mul(214013).wrapping_add(2531011),
                "M14/{block}: elevated target on radius while eye and leader are out of range"
            );

            let sounds: Vec<_> = all_sounds
                .values()
                .filter_map(|gob| match gob {
                    WorldGob::Sound(_, sound) => Some(sound.clone()),
                    _ => None,
                })
                .collect();
            scene.borrow_mut().world_gobs = all_sounds;
            let mut output = [0.; 882];
            let targets: Vec<_> = emitters
                .values()
                .map(|entry| Vec3::from(entry.position))
                .collect();
            let scans = if block == "1" { 1918_usize } else { 1898 };
            assert_eq!(sounds.len(), targets.len());
            for force_stops in [false, true] {
                for sound in &sounds {
                    sound.stop();
                }
                random.set_seed_override(Some(0));
                let mut expected = *random.state();
                let mut draws = 0;
                for scan in 1..=scans {
                    let target = m14_ambient_sweep(
                        scan,
                        &targets,
                        Vec3::new(100000., 100000., 100000.),
                        force_stops,
                        &sounds,
                    );
                    session
                        .borrow_mut()
                        .state_mut()
                        .set_camera_target(Some(target));
                    if let Some(elapsed) = scan.checked_sub(2)
                        && if force_stops {
                            matches!(elapsed % 40, 0 | 7 | 14)
                        } else {
                            elapsed < 40 * targets.len() && elapsed % 40 == 0
                        }
                    {
                        expected = expected.wrapping_mul(214013).wrapping_add(2531011);
                        draws += 1;
                    }
                    vm.tick_world_gobs(0.01, 0.01, 0.01, false);
                    audio.mixer().update();
                    audio.mixer().render_stereo_f32(&mut output);
                    assert_eq!(
                        *random.state(),
                        expected,
                        "M14/{block}: SOUND CRT at scan {scan}, forced stops: {force_stops}"
                    );
                }
                assert_eq!(draws, if force_stops { 144 } else { targets.len() });
            }
            random.set_seed_override(Some(12345));
        }
    }

    #[test]
    #[cfg(target_os = "windows")]
    #[ignore = "requires original M14 blocks and H_187; set PAL4_ASSET_ROOT"]
    fn stock_m14_joined_lava_and_ambient_replay() {
        use super::super::{
            object_blend::tests::Factory, random::next_effect_rand, scripting::create_script_vm,
            vm_context::Pal4VmContext,
        };
        use radiance::{
            application::Platform, audio::SoftwareAudioEngine, comdef::ISceneManager,
            input::CoreInputEngine, radiance::UiManager, scene::DefaultSceneManager,
        };

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let mut platform = Platform::new();
        let input = CoreInputEngine::new(&mut platform);
        let ui = Rc::new(UiManager::new(&mut platform));
        let factory = Rc::new(Factory::default());
        let mut loop_schedule = Vec::new();
        // The six persistent /3 walls are additional to the moving starts.
        for (block, controller, scans, force_stops, mixed_entry, expected, expected_draws) in [
            (
                "1",
                "autoLava",
                1918,
                false,
                false,
                (81, 34, 28, 0xdf7baf1b),
                Some(1_493_291),
            ),
            (
                "1",
                "autoLava",
                1918,
                true,
                false,
                (81, 34, 28, 0x61df7171),
                Some(1_489_732),
            ),
            (
                "3",
                "antoLava",
                1898,
                false,
                false,
                (44, 16, 16, 0x8edc8719),
                Some(1_095_780),
            ),
            (
                "3",
                "antoLava",
                1898,
                true,
                false,
                (44, 16, 16, 0xfb7226fc),
                Some(1_093_403),
            ),
            (
                "1",
                "autoLava",
                1918,
                false,
                true,
                (81, 34, 28, 0x97b95101),
                None,
            ),
            (
                "3",
                "antoLava",
                1898,
                false,
                true,
                (44, 16, 16, 0x8c494274),
                None,
            ),
        ] {
            if !force_stops {
                loop_schedule.clear();
            }
            let audio = Rc::new(SoftwareAudioEngine::new_headless(44100));
            let loader = AssetLoader::new(
                factory.clone(),
                audio.clone(),
                input.clone(),
                packfs::init_virtual_fs(&root, None),
            );
            let random = loader.crt_random();
            random.set_seed_override(Some(12345));
            random.set_ticks_override(31);
            let mut scene = Pal4Scene::load_staged(
                &loader,
                input.clone(),
                "M14",
                block,
                block,
                None,
                [false; 3],
            )
            .unwrap();
            let gob = loader.load_gob("M14", block).unwrap();
            let emitters: BTreeMap<_, _> = gob
                .entries
                .iter()
                .enumerate()
                .filter(|(i, entry)| {
                    gob.header.object_types[*i] == GobObjectType::SOUND
                        && entry.active != 0
                        && entry
                            .sound_name()
                            .is_some_and(|name| name.eq_ignore_ascii_case("WB013"))
                        && entry.trigger_distance > 0.
                })
                .map(|(index, entry)| {
                    (
                        (gob_name_key(&entry.name).to_vec(), index),
                        Vec3::from(entry.position),
                    )
                })
                .collect();
            assert_eq!(emitters.len(), if block == "1" { 13 } else { 8 });
            scene.world_gobs.retain(|(name, index), gob| match gob {
                WorldGob::Object(_) => name.starts_with(b"lava") || name == controller.as_bytes(),
                WorldGob::Sound(..) => emitters.contains_key(&(name.clone(), *index)),
            });
            let sounds: Vec<_> = scene
                .world_gobs
                .values()
                .filter_map(|gob| match gob {
                    WorldGob::Sound(_, sound) => Some(sound.clone()),
                    _ => None,
                })
                .collect();
            let controller_entity = scene.get_object(controller).unwrap();
            let controller_component = object_component(&controller_entity).unwrap();
            let links = controller_component
                .inner::<Pal4ObjectComponent>()
                .links
                .as_ref()
                .unwrap();
            assert!(links.borrow().targets_supported(&scene.scene));

            let mut lava = BTreeMap::new();
            for gob in scene.world_gobs.values() {
                if let WorldGob::Object(entity) = gob
                    && entity.name().starts_with("lava")
                {
                    let component = object_component(entity).unwrap();
                    lava.insert(entity.name(), (entity.clone(), component));
                }
            }
            if mixed_entry {
                scene.start_initial_field_effects();
                if block == "1" {
                    omit_m14_actor_bottom_roots(&scene);
                }
            } else if block == "3" {
                for name in ["wallA", "wallB", "wallC", "wallD", "wallE", "wallF"] {
                    let owner = scene.get_object(name).unwrap();
                    object_component(&owner)
                        .unwrap()
                        .inner::<Pal4ObjectComponent>()
                        .effect
                        .borrow_mut()
                        .as_mut()
                        .unwrap()
                        .set_scene_active(&scene.scene, &owner, true, &scene.effect_playback_seq);
                }
            }
            let leader = scene.get_player(0);
            let far = Vec3::new(100000., 100000., 100000.);
            leader.set_position(far.x, far.y, far.z);
            let session = Rc::new(RefCell::new(Pal4Session::new()));
            scene
                .game_context
                .as_ref()
                .unwrap()
                .inner::<Pal4GameContext>()
                .set_session(Rc::downgrade(&session));
            let manager = ComRc::<ISceneManager>::from_object(DefaultSceneManager::new());
            manager.push_scene(scene.scene.clone());
            let scene = Rc::new(RefCell::new(scene));
            let mut vm = create_script_vm(Pal4VmContext::new(
                factory.clone(),
                loader.clone(),
                manager,
                ui.clone(),
                input.clone(),
                audio.clone(),
                session.clone(),
                scene.clone(),
                Rc::default(),
                Rc::default(),
            ));
            vm.vm_context_mut().lock_player(false);
            let preload_seed = if block == "1" && !mixed_entry {
                31_u32.wrapping_mul(214013).wrapping_add(2531011)
            } else {
                12345
            };
            assert_eq!(*random.state(), preload_seed, "M14/{block} preload");

            let targets: Vec<_> = emitters.into_values().collect();
            assert_eq!(sounds.len(), targets.len());
            let mut output = [0.; 882];
            let mut roots: BTreeMap<_, Option<usize>> = BTreeMap::new();
            let (mut starts, mut detached, mut retired, mut reuses, mut draws) = (0, 0, 0, 0, 0);
            let mut first_touches = BTreeMap::new();
            for scan in 1..=scans {
                let target = m14_ambient_sweep(scan, &targets, far, force_stops, &sounds);
                random.set_ticks_override(32 + (scan as u32 - 1) * 10);
                session
                    .borrow_mut()
                    .state_mut()
                    .set_camera_target(Some(target));
                let cached = loader.released_effect_roots.borrow().available("H_187");
                vm.tick_world_gobs(0.01, 0.01, 0.01, false);
                if scan <= 550 {
                    for (name, (_, component)) in &lava {
                        let obstacle = component
                            .inner::<Pal4ObjectComponent>()
                            .obstacle
                            .as_ref()
                            .unwrap();
                        if obstacle.borrow().running() {
                            first_touches.entry(name.as_str()).or_insert(scan);
                        }
                    }
                    let pose = match (block, scan) {
                        ("1", 110) => Some(("lava03", -391.2437)),
                        ("1", 111) => Some(("lava03", -390.62372)),
                        ("1", 312) => Some(("lava03", -267.2437)),
                        ("1", 313) => Some(("lava03", -267.8637)),
                        ("3", 320) => Some(("lava07", -319.6659)),
                        ("3", 321) => Some(("lava07", -318.9909)),
                        ("3", 522) => Some(("lava07", -184.6659)),
                        ("3", 550) => Some(("lava07", -203.56589)),
                        _ => None,
                    };
                    if let Some((owner, expected_y)) = pose {
                        let (entity, _) = &lava[owner];
                        let position = entity.transform().borrow().position();
                        let expected = if block == "1" {
                            Vec3::new(-1184.9412, expected_y, 1057.0024)
                        } else {
                            Vec3::new(386.08145, expected_y, -322.78204)
                        };
                        assert!(
                            (position.x - expected.x).abs() < 0.0001
                                && (position.y - expected.y).abs() < 0.0001
                                && (position.z - expected.z).abs() < 0.0001,
                            "M14/{block} {owner} scan {scan}: {position:?}"
                        );
                    }
                }
                reuses += cached - loader.released_effect_roots.borrow().available("H_187");
                let scene = scene.borrow();
                if let Some(group) = scene.field_effects.borrow().as_ref() {
                    let mut previous_root = None;
                    for (id, tag) in group.player.borrow().test_root_registrations() {
                        assert!(
                            previous_root.is_none_or(|previous| previous < id),
                            "M14/{block} scan {scan}: roots out of registration order",
                        );
                        previous_root = Some(id);
                        if let Some(detached_at) = roots.get_mut(&id) {
                            if detached_at.is_none() && tag.is_none() {
                                *detached_at = Some(scan);
                                detached += 1;
                            }
                        } else if tag.is_some_and(|tag| tag.starts_with("obstacle-move:")) {
                            roots.insert(id, None);
                            starts += 1;
                        }
                    }
                }
                let before_effects = *random.state();
                scene.advance_field_effects(0.01, &session.borrow());
                let after_effects = *random.state();
                if block == "3" && !force_stops && !mixed_entry {
                    let boundary = match scan {
                        1 => Some((0x00003039, 0x6df49228)),
                        42 => Some((0x05ca0195, 0xbfeda7c1)),
                        100 => Some((0x62376b57, 0x00721a14)),
                        _ => None,
                    };
                    if let Some(expected) = boundary {
                        assert_eq!(
                            (before_effects, after_effects),
                            expected,
                            "M14/3 scan {scan}"
                        );
                    }
                }
                let mut crt = before_effects;
                let mut frame_draws = 0;
                while crt != after_effects {
                    assert!(
                        frame_draws < 100_000,
                        "unexpected CRT reseed in EFT scan {scan}"
                    );
                    next_effect_rand(&mut crt);
                    frame_draws += 1;
                }
                draws += frame_draws;
                if let Some(group) = scene.field_effects.borrow().as_ref() {
                    let effects = group.player.borrow();
                    roots.retain(|id, detached_at| {
                        let alive = effects
                            .test_root_registrations()
                            .any(|(root, _)| root == *id);
                        if !alive {
                            assert_eq!(
                                detached_at.map(|scan| scan + 171),
                                Some(scan),
                                "M14/{block} root {id}"
                            );
                            retired += 1;
                        }
                        alive
                    });
                }
                let lifecycle = (starts, detached, retired, reuses);
                if force_stops {
                    assert_eq!(
                        lifecycle,
                        loop_schedule[scan - 1],
                        "M14/{block} scan {scan}"
                    );
                } else {
                    loop_schedule.push(lifecycle);
                }
                audio.mixer().update();
                audio.mixer().render_stereo_f32(&mut output);
            }
            let expected_touches: &[(&str, usize)] = if block == "1" {
                &[
                    ("lava01", 2),
                    ("lava02", 4),
                    ("lava03", 6),
                    ("lava04", 8),
                    ("lava05", 10),
                    ("lava06", 12),
                    ("lava07", 14),
                    ("lava08", 16),
                    ("lava09", 18),
                    ("lava10", 20),
                    ("lava12", 22),
                    ("lava13", 24),
                    ("lava14", 26),
                ]
            } else {
                &[
                    ("lava01", 2),
                    ("lava02", 4),
                    ("lava03", 6),
                    ("lava04", 313),
                    ("lava05", 8),
                    ("lava06", 10),
                    ("lava07", 318),
                    ("lava08", 12),
                ]
            };
            assert_eq!(
                first_touches,
                expected_touches.iter().copied().collect(),
                "M14/{block} first touches",
            );
            assert_eq!(
                (starts, retired, reuses, *random.state()),
                expected,
                "M14/{block}, forced stops: {force_stops}, mixed entry: {mixed_entry}",
            );
            if let Some(expected_draws) = expected_draws {
                assert_eq!(draws, expected_draws);
            }
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_ambient_sound_schedule_advances_the_script_stream() {
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let vfs = packfs::init_virtual_fs(&root, None);
        for block in ["M01/1", "M11/1", "M17/1", "M17/4"] {
            let Ok(bytes) = vfs.read_to_end(&format!("/gamedata/scenedata/{block}/GameObjs.gob"))
            else {
                continue;
            };
            let gob = GobFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
            if let Some((min, max)) = gob
                .header
                .object_types
                .iter()
                .zip(&gob.entries)
                .filter(|(kind, entry)| {
                    **kind == GobObjectType::SOUND && entry.sound_name().is_some()
                })
                .filter_map(|(_, entry)| Some((entry.sound_min_time()?, entry.sound_max_time()?)))
                .find(|&(min, max)| min > 0.0 && max > min)
            {
                let random = Pal4CrtRandom::new();
                random.set_seed_override(Some(1));
                let mut replay = SoundReplay::default();
                assert!(replay.advance(0.25, true, false, (min, max), &random));
                let interval = replay.interval;
                assert!(interval > min && interval < max);
                assert_eq!(random.script_integer(0, 100), 67);
                assert!(!replay.advance(interval / 2.0, true, false, (min, max), &random));
                assert!(replay.advance(interval / 2.0, true, false, (min, max), &random));
                assert_eq!(random.script_integer(0, 100), 67);
                return;
            }
        }
        panic!("no intermittent SOUND fixture found");
    }

    #[test]
    fn field_encounter_advantage_uses_monster_forward_and_native_angle() {
        use super::super::combat::EncounterAdvantage;
        let origin = Vec3::new_zeros();
        let forward = Vec3::BACK;
        let classify = |offset, monster, leader| {
            classify_field_encounter_advantage(offset, Some(leader), origin, monster)
        };
        assert_eq!(
            classify(origin, forward, forward),
            EncounterAdvantage::PlayerSneak
        );
        assert_eq!(
            classify(Vec3::new(0., 20., -5.), Vec3::new(0., 0.6, 0.8), forward),
            EncounterAdvantage::EnemyAmbush
        );
        assert_eq!(
            classify(Vec3::new(5., 0., 1.), forward, Vec3::new(-0.6, 0., 0.8)),
            EncounterAdvantage::EnemyAmbush
        );
        for (yaw, expected) in [
            (44.99_f32, EncounterAdvantage::EnemyAmbush),
            (-44.99, EncounterAdvantage::EnemyAmbush),
            (45., EncounterAdvantage::Normal),
            (-45., EncounterAdvantage::Normal),
            (180., EncounterAdvantage::Normal),
        ] {
            let (x, z) = yaw.to_radians().sin_cos();
            assert_eq!(
                classify(Vec3::new(0., 0., 10.), forward, Vec3::new(x, 0., z)),
                expected
            );
        }
    }

    #[test]
    fn chain_battle_requires_chasing_state_and_bounds() {
        let primary = Vec3::new(0.0, 0.0, 0.0);
        use FieldMonsterAiState::{Chasing, Idle, Returning};
        for (state, visible, scripted, x, y, expected) in [
            (Chasing, true, false, 64., 40., true),
            (Chasing, true, false, 64.125, 0., false),
            (Chasing, true, false, 10., 40.125, false),
            (Chasing, false, false, 10., 0., false),
            (Chasing, true, true, 10., 0., false),
            (Idle, true, false, 10., 0., false),
            (Returning, true, false, 10., 0., false),
        ] {
            assert_eq!(
                can_join_chain_battle(
                    state,
                    visible,
                    false,
                    scripted,
                    0.,
                    true,
                    primary,
                    Vec3::new(x, y, 0.),
                    64.,
                    40.,
                ),
                expected
            );
        }
    }

    #[test]
    fn alert_propagation_matches_pal4_dump() {
        let src = Vec3::new_zeros();
        for (x, y, expected) in [(64., 79.875, true), (64., 80., false), (64.125, 0., false)] {
            assert_eq!(
                pack_alert_in_range(src, Vec3::new(x, y, 0.), 64., 40.),
                expected
            );
        }
    }

    fn add_enthrall_test_monster(scene: &mut Pal4Scene, name: &str, pos: Vec3, slots: &[usize]) {
        let entity = CoreEntity::create(name.into(), true);
        entity.transform().borrow_mut().set_position(&pos);
        scene.field_monsters.push(FieldMonster {
            name: name.into(),
            entity,
            script_visible: true,
            home_position: pos,
            alert_radius: 250.,
            alert_propagation_radius: 0.,
            chain_radius: 200.,
            contact_script: None,
            max_pursuit_speed: 0.,
            monster_ids: vec![2501; slots.len()],
            monster_slots: slots.iter().copied().map(Some).collect(),
            facing_rad: 0.,
            navigation: Default::default(),
            ai_state: FieldMonsterAiState::Idle,
            pursuit_suppressed: false,
            defeated: false,
            flee_cooldown_sec: 0.,
            skill_state: Default::default(),
        });
    }

    #[test]
    fn monster_hide_unbind_clears_field_skill_state_but_visibility_only_does_not() {
        for snared in [true, false] {
            let state = || {
                if snared {
                    FieldMonsterSkillState::Snared { elapsed: 2. }
                } else {
                    FieldMonsterSkillState::Enthralled
                }
            };
            let mut scene = Pal4Scene::new_empty();
            add_enthrall_test_monster(&mut scene, "target", Vec3::new_zeros(), &[]);
            add_enthrall_test_monster(&mut scene, "other", Vec3::new_zeros(), &[]);
            scene.field_monsters[0].skill_state = state();
            scene.field_monsters[1].skill_state = FieldMonsterSkillState::Enthralled;
            scene.set_script_monster_visible("target", false, true);
            assert!(!scene.script_monster_visible("target"));
            assert_eq!(scene.field_monsters[0].skill_state, state());
            scene.set_script_monster_visible("target", true, true);
            assert_eq!(scene.field_monsters[0].skill_state, state());
            scene.set_script_monster_visible("target", false, true);
            // Unbind also runs for an already hidden actor.
            scene.set_script_monster_visible("target", false, false);
            assert_eq!(
                scene.field_monsters[0].skill_state,
                FieldMonsterSkillState::Normal
            );
            assert_eq!(
                scene.field_monsters[1].skill_state,
                FieldMonsterSkillState::Enthralled
            );
        }
    }

    fn field_skill_test_session(role: usize, rage: i32) -> super::super::session::Pal4Session {
        let mut session = super::super::session::Pal4Session::new();
        session
            .state_mut()
            .player_mut(0)
            .base_stats
            .integers
            .insert("CA_MAX_HP".into(), 100);
        let mut catalog = super::super::gameplay::GameplayCatalog::default();
        catalog.game_strings.insert(108, "Rage shortage".into());
        session.install_catalog(Rc::new(catalog)).unwrap();
        session.state_mut().set_leader(role);
        session.state_mut().player_mut(role).rage = rage;
        session
    }

    #[test]
    fn hiding_arena_skill_objects_discards_sources_without_running_expiry_sweeps() {
        let mut scene = Pal4Scene::new_empty();
        let mut session = field_skill_test_session(ORE_ROLE, REVEAL_COST);
        scene.use_field_skill(&mut session, Vec3::new(0., 0., 0.));
        scene
            .field_minimap_icons
            .entry(FieldReveal::Ore.group())
            .or_default()
            .insert(b"ore".to_vec(), (1., 2.));
        scene.hide_ga_skill_objects(&session);
        assert!(scene.field_skill_records.is_empty());
        assert_eq!(
            scene
                .field_minimap_icons(FieldReveal::Ore.group())
                .collect::<Vec<_>>(),
            [(1., 2.)]
        );
    }

    #[test]
    fn reveal_sound_cues_require_admission_and_do_not_depend_on_finding_an_object() {
        let loader =
            super::super::object_blend::tests::eft_fixture_loader(mini_fs::MiniFs::new(false));
        for (role, sound) in [(TREASURE_ROLE, "WF033"), (ORE_ROLE, "WF035")] {
            let mut scene = Pal4Scene::new_empty();
            let mut session = field_skill_test_session(role, REVEAL_COST - 1);
            let origin = Vec3::new_zeros();
            assert_eq!(
                scene.use_field_skill_with_presentation(&mut session, &loader, origin),
                None
            );
            assert_eq!(session.state().player(role).unwrap().rage, REVEAL_COST - 1);

            session.state_mut().player_mut(role).rage = REVEAL_COST;
            assert_eq!(
                scene.use_field_skill_with_presentation(&mut session, &loader, origin),
                Some(sound)
            );
            assert_eq!(session.state().player(role).unwrap().rage, 0);
            assert_eq!(scene.field_skill_records.len(), 1);
            assert!(scene.field_effects.borrow().is_none());
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn stock_signposts_keep_the_last_ten_models_across_script_hide_and_show() {
        let (_, loader) = super::super::world_effect::tests::original_field_fixture();
        let mut original = Pal4Scene::new_empty();
        let destination = Pal4Scene::new_empty();
        let session = Pal4Session::new();
        let models_at = |scene: &Pal4Scene| {
            let mut models = scene
                .scene
                .root_entities()
                .into_iter()
                .filter(|entity| entity.name().as_str() == "Signpost")
                .map(|entity| entity.transform().borrow().position().x as i32)
                .collect::<Vec<_>>();
            models.sort_unstable();
            models
        };
        let effect_count = || {
            session
                .field_signposts()
                .iter()
                .filter(|signpost| signpost.has_effect())
                .count()
        };
        for x in 0..=SIGNPOST_LIMIT {
            original.place_field_signpost(&session, &loader, Vec3::new(x as f32, 2., 3.));
        }
        let expected = (1..=10).collect::<Vec<_>>();
        assert_eq!(models_at(&original), expected);
        assert_eq!(effect_count(), SIGNPOST_LIMIT);
        original.show_field_signposts(&session, &loader);
        assert_eq!(models_at(&original), expected);
        assert_eq!(effect_count(), SIGNPOST_LIMIT);
        let (_, authored) = loader.acquire_effect_script("Signpost").unwrap();
        assert_eq!(authored.distance_clip, 1.0);
        {
            let layer = original.signpost_layer(&loader);
            let player = layer.effects.player.borrow();
            for signpost in session.field_signposts().iter() {
                assert_eq!(
                    player.test_tag_distance_clip(&signpost.effect_tag()),
                    Some(0.0)
                );
            }
        }
        original.hide_ga_skill_objects(&session);
        original.hide_ga_skill_objects(&session);
        assert!(models_at(&original).is_empty());
        assert!(models_at(&destination).is_empty());
        assert_eq!(session.field_signposts().len(), SIGNPOST_LIMIT);
        assert_eq!(effect_count(), 0);

        destination.show_field_signposts(&session, &loader);
        destination.show_field_signposts(&session, &loader);
        assert_eq!(models_at(&destination), expected);
        assert_eq!(effect_count(), 0);
    }

    #[test]
    fn enthrall_action_checks_the_active_roles_rage_and_ages_in_an_empty_field() {
        let mut scene = Pal4Scene::new_empty();
        let mut session = field_skill_test_session(ENTHRALL_ROLE, 19);
        session.state_mut().player_mut(0).rage = 100;
        let pos = Vec3::new(20., 30., 40.);
        scene.use_field_skill(&mut session, pos);
        assert_eq!(session.state().player(ENTHRALL_ROLE).unwrap().rage, 19);
        assert!(scene.field_skill_records.is_empty());
        assert_eq!(session.reward_notice(), Some("Rage shortage"));

        session.state_mut().player_mut(ENTHRALL_ROLE).rage = 20;
        scene.use_field_skill(&mut session, pos);
        assert_eq!(session.state().player(ENTHRALL_ROLE).unwrap().rage, 0);
        assert_eq!(session.state().player(0).unwrap().rage, 100);
        assert_eq!(scene.field_skill_records.len(), 1);
        assert_eq!(
            Vec3::sub(&scene.field_skill_records[0].origin, &pos).norm(),
            0.
        );
        assert_eq!(scene.field_skill_records[0].elapsed, 0.);
        scene.update_field_monsters(10., pos, None, false, None);
        assert_eq!(scene.field_skill_records.len(), 1);
        scene.update_field_monsters(0.25, pos, None, false, None);
        assert!(scene.field_skill_records.is_empty());
    }

    #[test]
    fn snare_admission_consumes_one_source_at_the_inclusive_3d_boundary() {
        let mut scene = Pal4Scene::new_empty();
        let mut session = field_skill_test_session(SNARE_ROLE, 14);
        let origin = Vec3::new(0., 0., 0.);
        let edge = Vec3::new(24., 32., 0.);
        let far = Vec3::new(900., 0., 0.);
        scene.use_field_skill(&mut session, origin);
        assert_eq!(session.state().player(SNARE_ROLE).unwrap().rage, 14);
        assert_eq!(session.reward_notice(), Some("Rage shortage"));
        assert!(scene.field_skill_records.is_empty());

        session.state_mut().player_mut(SNARE_ROLE).rage = 30;
        scene.use_field_skill(&mut session, origin);
        scene.update_field_monsters(10., far, None, false, None);
        assert_eq!(scene.field_skill_records.len(), 1);
        scene.update_field_monsters(0.125, far, None, false, None);
        assert!(scene.field_skill_records.is_empty());

        add_enthrall_test_monster(&mut scene, "outside", Vec3::new(24., 32.25, 0.), &[]);
        add_enthrall_test_monster(&mut scene, "edge", edge, &[]);
        add_enthrall_test_monster(&mut scene, "later", origin, &[]);
        scene.use_field_skill(&mut session, origin);
        scene.update_field_monsters(0.125, far, None, false, None);
        assert_eq!(session.state().player(SNARE_ROLE).unwrap().rage, 0);
        assert!(!scene.field_monsters[0].is_snared());
        assert_eq!(
            scene.field_monsters[1].skill_state,
            FieldMonsterSkillState::Snared { elapsed: 0. }
        );
        assert!(!scene.field_monsters[2].is_snared());
        assert!(scene.field_skill_records.is_empty());
    }

    #[test]
    #[ignore = "requires original PAL4 effect and sound assets; set PAL4_ASSET_ROOT"]
    fn stock_enthrall_presentation_is_owned_by_each_field_skill_source() {
        use super::super::object_blend::tests::eft_fixture_loader;

        let loader = eft_fixture_loader(packfs::init_virtual_fs(
            &std::env::var("PAL4_ASSET_ROOT").unwrap(),
            None,
        ));
        let mut scene = Pal4Scene::new_empty();
        let mut session = field_skill_test_session(ENTHRALL_ROLE, ENTHRALL_COST - 1);
        let origin = Vec3::new(12., 34., -56.);
        assert_eq!(
            scene.use_field_skill_with_presentation(&mut session, &loader, origin),
            None
        );
        assert!(scene.field_effects.borrow().is_none());
        assert!(scene.field_skill_records.is_empty());

        session.state_mut().player_mut(ENTHRALL_ROLE).rage = 2 * ENTHRALL_COST;
        let sound = scene.use_field_skill_with_presentation(&mut session, &loader, origin);
        assert_eq!(sound, Some("WF034"));
        assert_eq!(
            &loader.load_sound(sound.unwrap(), "wav").unwrap()[..4],
            b"RIFF"
        );
        let first = scene.field_skill_records[0].effect_tag.clone().unwrap();
        scene.update_field_monsters(0.5, origin, None, false, None);
        let next_origin = Vec3::new(90., 20., 10.);
        assert_eq!(
            scene.use_field_skill_with_presentation(&mut session, &loader, next_origin),
            sound
        );
        let second = scene.field_skill_records[1].effect_tag.clone().unwrap();
        assert_ne!(first, second);

        let effects = scene.field_effects.borrow().as_ref().unwrap().clone();
        for (tag, position) in [(&first, origin), (&second, next_origin)] {
            let frame = effects.player.borrow().tag_root_frame(tag).unwrap();
            assert_eq!(
                Vec3::sub(&Transform::from_matrix(frame).position(), &position).norm2(),
                0.
            );
        }
        scene.update_field_monsters(9.5, origin, None, false, None);
        assert!(effects.player.borrow().has_tag(&first));
        scene.update_field_monsters(0.25, origin, None, false, None);
        assert!(!effects.player.borrow().has_tag(&first));
        assert!(effects.player.borrow().has_tag(&second));
        scene.hide_ga_skill_objects(&session);
        assert!(scene.field_skill_records.is_empty());
        assert!(!effects.player.borrow().has_tag(&second));
    }

    #[test]
    #[ignore = "requires original PAL4 model, action table and sound; set PAL4_ASSET_ROOT"]
    fn stock_snare_model_retires_with_a_separate_rgba_fade() {
        use super::super::object_blend::tests::eft_fixture_loader;
        use radiance::components::mesh::{
            armature::ArmatureComponent, skinned_mesh::AnimationState,
        };

        let loader = eft_fixture_loader(packfs::init_virtual_fs(
            &std::env::var("PAL4_ASSET_ROOT").unwrap(),
            None,
        ));
        let mut scene = Pal4Scene::new_empty();
        let mut session = field_skill_test_session(SNARE_ROLE, SNARE_COST - 1);
        let origin = Vec3::new(11., 22., -33.);
        let root_count = scene.scene.root_entities().len();
        assert_eq!(
            scene.use_field_skill_with_presentation(&mut session, &loader, origin),
            None
        );
        assert_eq!(scene.scene.root_entities().len(), root_count);

        session.state_mut().player_mut(SNARE_ROLE).rage = 3 * SNARE_COST;
        let publish = |scene: &mut Pal4Scene, session: &mut Pal4Session| {
            assert_eq!(
                scene.use_field_skill_with_presentation(session, &loader, origin),
                Some("WF032")
            );
            scene
                .field_skill_records
                .last()
                .unwrap()
                .snare_model
                .as_ref()
                .unwrap()
                .clone()
        };
        assert_eq!(&loader.load_sound("WF032", "wav").unwrap()[..4], b"RIFF");
        let first = publish(&mut scene, &mut session);
        let armature = object_armature(&first).unwrap();
        let state = armature.inner::<ArmatureComponent>();
        assert_eq!(armature.animation_state(), AnimationState::Playing);
        assert!(!state.animation_looping());
        assert_eq!(
            Vec3::sub(&first.transform().borrow().position(), &origin).norm2(),
            0.
        );
        assert!(!first.has_tag(TAG_OBJECT));
        scene.scene.load();
        scene.update_field_monsters(10., origin, None, false, None);
        assert_eq!(scene.field_skill_records.len(), 1);
        scene.update_field_monsters(0.25, origin, None, false, None);
        assert!(scene.field_skill_records.is_empty());
        assert_eq!(armature.animation_state(), AnimationState::Paused);
        for (delta, color) in [(0., 191), (0.25, 128), (0.25, 64)] {
            scene.update_field_monsters(delta, origin, None, false, None);
            assert!(
                scene.retiring_snares[0]
                    .color
                    .as_ref()
                    .unwrap()
                    .has_color(Some([color; 4]))
            );
            assert_eq!(scene.scene.root_entities().len(), root_count + 1);
        }
        scene.update_field_monsters(0.25_f32.next_down(), origin, None, false, None);
        assert!(
            scene.retiring_snares[0]
                .color
                .as_ref()
                .unwrap()
                .has_color(Some([0; 4]))
        );
        assert_eq!(scene.scene.root_entities().len(), root_count + 1);
        scene.update_field_monsters(1. / 60., origin, None, false, None);
        assert!(scene.retiring_snares.is_empty());
        assert_eq!(scene.scene.root_entities().len(), root_count);

        let retired = publish(&mut scene, &mut session);
        scene.field_skill_records[0].consumed = true;
        scene.update_field_monsters(0.25, origin, None, false, None);
        assert_eq!(
            scene.retiring_snares[0].entity.ptr_value(),
            retired.ptr_value()
        );
        publish(&mut scene, &mut session);
        scene.hide_ga_skill_objects(&session);
        assert_eq!(scene.scene.root_entities().len(), root_count);
        assert!(scene.field_skill_records.is_empty() && scene.retiring_snares.is_empty());
    }

    #[test]
    #[ignore = "requires original M09 monster assets; set PAL4_ASSET_ROOT"]
    fn stock_snare_contact_selects_idle_without_restarting_an_idle_clip() {
        use super::super::actor::Pal4ActorAnimation;
        use radiance::components::mesh::armature::ArmatureComponent;

        let loader = stock_field_actor_loader();
        let mut scene = stage_stock_field_actors_with_loader(loader, "M09", "1");
        let idx = scene
            .field_monsters
            .iter()
            .position(|m| m.name == "cloud01")
            .unwrap();
        let actor = scene.field_monsters[idx].entity.clone();
        let origin = actor.transform().borrow().position();
        let controller = actor_animation_controller(&actor).unwrap();
        let controller = controller.inner::<Pal4ActorAnimationController>();
        let handle = object_armature(&actor).unwrap();
        let armature = handle.inner::<ArmatureComponent>();
        let component = handle.query_interface::<IComponent>().unwrap();
        scene.field_monsters[idx].set_ai_state(FieldMonsterAiState::Chasing);
        scene.field_monsters[idx].navigation.target_slot = Some(0);
        controller.start_field_monster_run();
        assert_eq!(controller.current(), Pal4ActorAnimation::Run);

        for tick in [0., 0.125] {
            scene.use_field_skill(
                &mut field_skill_test_session(SNARE_ROLE, SNARE_COST),
                origin,
            );
            let monster = &mut scene.field_monsters[idx];
            scan_field_skill_contact(&mut scene.field_skill_records, origin, monster);
            assert!(monster.is_snared());
            assert_eq!(monster.ai_state, FieldMonsterAiState::Chasing);
            assert_eq!(monster.navigation.target_slot, Some(0));
            assert_eq!(armature.animation_tick(), tick);
            assert_eq!(controller.current(), Pal4ActorAnimation::Idle);
            component.on_updating(0.125);
        }
    }

    #[test]
    fn snare_pauses_contact_and_tail_until_after_the_clearing_tick() {
        let mut scene = Pal4Scene::new_empty();
        let origin = Vec3::new(0., 0., 0.);
        add_enthrall_test_monster(&mut scene, "target", origin, &[0]);
        scene.use_field_skill(&mut field_skill_test_session(SNARE_ROLE, 15), origin);
        scene.update_field_monsters(0.125, origin, None, true, None);
        assert_eq!(
            scene.field_monsters[0].ai_state,
            FieldMonsterAiState::Chasing
        );
        scene.use_field_skill(&mut field_skill_test_session(ENTHRALL_ROLE, 20), origin);
        for (delta, state) in [
            (4.75, FieldMonsterSkillState::Snared { elapsed: 4.75 }),
            (0.25, FieldMonsterSkillState::Snared { elapsed: 5. }),
            (0.125, FieldMonsterSkillState::Normal),
        ] {
            assert!(
                scene
                    .update_field_monsters(delta, origin, None, true, None)
                    .is_none()
            );
            assert_eq!(scene.field_monsters[0].skill_state, state);
        }
        let request = scene
            .update_field_monsters(0.125, origin, None, true, None)
            .unwrap();
        assert_eq!(request.monsters[0].monster_ab_state, 0);
        assert_eq!(
            scene.field_monsters[0].skill_state,
            FieldMonsterSkillState::Enthralled
        );
    }

    #[test]
    fn snared_chaser_stays_chain_eligible_without_disorder() {
        let mut scene = Pal4Scene::new_empty();
        install_test_monster_party_context(&mut scene);
        let chaser = Vec3::new(80., 0., 0.);
        let leader = Vec3::new(0., 0., 0.);
        add_enthrall_test_monster(&mut scene, "chaser", chaser, &[1]);
        scene.field_monsters[0].set_ai_state(FieldMonsterAiState::Chasing);
        scene.use_field_skill(&mut field_skill_test_session(SNARE_ROLE, 15), chaser);
        scene.update_field_monsters(0.125, leader, None, true, None);
        scene.interrupt_field_monster_pursuit();
        assert!(scene.field_monsters[0].is_snared());
        add_enthrall_test_monster(&mut scene, "primary", leader, &[0]);
        scene.field_monsters[1].set_ai_state(FieldMonsterAiState::Chasing);
        scene.field_monsters[1].navigation.target_slot = Some(0);
        let request = scene
            .update_field_monsters(0.125, leader, None, true, None)
            .unwrap();
        assert_eq!(request.source_monster_names, ["primary", "chaser"]);
        assert!(request.monsters.iter().all(|row| row.monster_ab_state == 0));
    }

    fn install_test_monster_party_context(scene: &mut Pal4Scene) {
        scene.get_player(0).set_visible(true);
        let context = Pal4GameContext::create(scene.scene.clone());
        context
            .inner::<Pal4GameContext>()
            .set_player_diameters([40., 30., 20., 10.]);
        scene.game_context = Some(context);
    }

    #[test]
    fn field_skill_contact_uses_retail_length_at_both_radius_boundaries() {
        let origin = Vec3::new_zeros();
        for (role, cost, outside, edge, expected) in [
            (
                SNARE_ROLE,
                SNARE_COST,
                Vec3::new(31.956146, 1.6747507, 24.),
                Vec3::new(24., 32., 0.),
                FieldMonsterSkillState::Snared { elapsed: 0. },
            ),
            (
                ENTHRALL_ROLE,
                ENTHRALL_COST,
                Vec3::new(119.98173, 2.0942888, 90.),
                Vec3::new(90., 120., 0.),
                FieldMonsterSkillState::Enthralled,
            ),
        ] {
            let mut scene = Pal4Scene::new_empty();
            add_enthrall_test_monster(&mut scene, "outside", outside, &[]);
            add_enthrall_test_monster(&mut scene, "edge", edge, &[]);
            scene.use_field_skill(&mut field_skill_test_session(role, cost), origin);
            scene.update_field_monsters(0.125, origin, None, false, None);
            assert_eq!(
                scene.field_monsters[0].skill_state,
                FieldMonsterSkillState::Normal
            );
            assert_eq!(scene.field_monsters[1].skill_state, expected);
        }
    }

    #[test]
    fn enthrall_contact_uses_ordered_inclusive_3d_range_and_does_not_age_the_mark() {
        let mut scene = Pal4Scene::new_empty();
        let mut session = field_skill_test_session(ENTHRALL_ROLE, 20);
        let origin = Vec3::new(0., 0., 0.);
        let edge = Vec3::new(90., 120., 0.);
        let outside = Vec3::new(90., 120.25, 0.);
        add_enthrall_test_monster(&mut scene, "edge", edge, &[]);
        add_enthrall_test_monster(&mut scene, "outside", outside, &[]);
        add_enthrall_test_monster(&mut scene, "second", Vec3::new(0., 0., 140.), &[]);
        scene.use_field_skill(&mut session, origin);
        let tick = |scene: &mut Pal4Scene, delta| {
            scene.update_field_monsters(delta, Vec3::new(900., 0., 0.), None, false, None);
        };
        tick(&mut scene, 10.);
        assert_eq!(
            scene.field_monsters[0].skill_state,
            FieldMonsterSkillState::Enthralled
        );
        assert_eq!(
            scene.field_monsters[1].skill_state,
            FieldMonsterSkillState::Normal
        );
        assert_eq!(
            scene.field_monsters[2].skill_state,
            FieldMonsterSkillState::Enthralled
        );

        let moved = scene.field_monsters[1].entity.transform();
        moved.borrow_mut().set_position(&edge);
        tick(&mut scene, 0.125);
        assert_eq!(
            scene.field_monsters[1].skill_state,
            FieldMonsterSkillState::Enthralled
        );
        assert!(scene.field_skill_records.is_empty());
        moved.borrow_mut().set_position(&outside);

        // A later logical reveal record clears the mark, and a subsequent
        // in-range Enthrall in the same ordered scan writes it again.
        let clear = |role| FieldSkillRecord {
            role,
            origin: Vec3::new(900., 0., 0.),
            elapsed: 0.,
            consumed: false,
            effect_tag: None,
            snare_model: None,
        };
        for role in [1, 3] {
            scene.field_skill_records.push(clear(role));
            tick(&mut scene, 0.125);
            assert_eq!(
                scene.field_monsters[0].skill_state,
                FieldMonsterSkillState::Normal
            );
            session.state_mut().player_mut(ENTHRALL_ROLE).rage = 20;
            scene.use_field_skill(&mut session, origin);
            tick(&mut scene, 0.125);
            assert_eq!(
                scene.field_monsters[0].skill_state,
                FieldMonsterSkillState::Enthralled
            );
            scene
                .field_skill_records
                .retain(|record| record.role != role);
        }
        scene.field_monsters[0]
            .entity
            .transform()
            .borrow_mut()
            .set_position(&outside);
        tick(&mut scene, 10.);
        assert!(scene.field_skill_records.is_empty());
        tick(&mut scene, 20.);
        assert_eq!(
            scene.field_monsters[0].skill_state,
            FieldMonsterSkillState::Enthralled
        );
        assert_eq!(
            scene.field_monsters[1].skill_state,
            FieldMonsterSkillState::Normal
        );
    }

    #[test]
    fn enthrall_encounter_snapshots_primary_and_chained_sources_before_tail_scans() {
        let mut scene = Pal4Scene::new_empty();
        install_test_monster_party_context(&mut scene);
        let mut session = field_skill_test_session(ENTHRALL_ROLE, 40);
        let origin = Vec3::new(0., 0., 0.);
        add_enthrall_test_monster(&mut scene, "earlier", Vec3::new(80., 0., 0.), &[3]);
        add_enthrall_test_monster(&mut scene, "primary", origin, &[0, 3]);
        scene.field_monsters[1].set_ai_state(FieldMonsterAiState::Chasing);
        scene.field_monsters[1].navigation.target_slot = Some(0);
        add_enthrall_test_monster(&mut scene, "later", Vec3::new(-80., 0., 0.), &[2]);
        scene.field_monsters[2].set_ai_state(FieldMonsterAiState::Chasing);
        add_enthrall_test_monster(&mut scene, "new chase", Vec3::new(100., 0., 0.), &[1]);
        scene.use_field_skill(&mut session, Vec3::new(200., 0., 0.));
        scene.use_field_skill(&mut session, Vec3::new(-130., 0., 0.));

        let encounter = scene
            .update_field_monsters(0.25, origin, None, true, None)
            .unwrap();
        assert_eq!(
            encounter.source_monster_names,
            ["primary", "earlier", "later"]
        );
        assert_eq!(
            encounter
                .monsters
                .iter()
                .map(|m| (m.monster_id, m.preferred_slot, m.monster_ab_state))
                .collect::<Vec<_>>(),
            [(2501, 0, 0), (2501, 3, 0), (2501, 3, 1), (2501, 2, 0)]
        );
        // Later scans can mark sources or start a chase, but cannot change this request.
        assert_eq!(
            scene.field_monsters[2].skill_state,
            FieldMonsterSkillState::Enthralled
        );
        assert_eq!(
            scene.field_monsters[3].ai_state,
            FieldMonsterAiState::Chasing
        );
        scene.field_monsters[1].set_ai_state(FieldMonsterAiState::Chasing);
        scene.field_monsters[1].navigation.target_slot = Some(0);
        let next = scene
            .update_field_monsters(0.25, origin, None, true, None)
            .unwrap();
        assert_eq!(
            next.source_monster_names,
            ["primary", "earlier", "new chase"]
        );
        assert!(
            next.monsters
                .iter()
                .all(|entry| entry.monster_ab_state == 1)
        );
    }

    #[test]
    fn field_monster_leader_handoff_retargets_only_script_visible_chasers() {
        let mut scene = sloped_field_monster_scene();
        let old_position = Vec3::new(90., 45., 35.);
        let new_position = Vec3::new(460., 30., 35.);
        for (slot, pos) in [(0, old_position), (1, new_position)] {
            let actor = scene.get_player(slot);
            actor.set_visible(true);
            actor.set_position(pos.x, pos.y, pos.z);
        }
        let context = Pal4GameContext::create(scene.scene.clone());
        context
            .inner::<Pal4GameContext>()
            .set_player_diameters([100.; 4]);
        scene.game_context = Some(context);
        add_enthrall_test_monster(&mut scene, "hidden chaser", old_position, &[0]);
        scene.field_monsters[1].script_visible = false;
        {
            let hidden = &mut scene.field_monsters[1];
            hidden.set_ai_state(FieldMonsterAiState::Chasing);
            hidden.navigation.target_slot = Some(0);
        }
        scene.update_field_monsters(0.125, old_position, None, true, None);
        let nav = &scene.field_monsters[0].navigation;
        assert_eq!(nav.target_slot, Some(0));
        assert!(nav.route.is_some());
        let anchor = nav.anchor.unwrap();
        let elapsed = nav.repath_elapsed;

        scene.set_active_leader(0, 1, false);
        let nav = &scene.field_monsters[0].navigation;
        assert_eq!(nav.target_slot, Some(1));
        assert!(nav.route.is_some());
        assert_eq!(nav.repath_elapsed, elapsed);
        assert_eq!(Vec3::sub(&nav.anchor.unwrap(), &anchor).norm(), 0.);
        assert_eq!(scene.field_monsters[1].navigation.target_slot, Some(0));

        scene.field_monsters[1].script_visible = true;
        let contact = scene
            .update_field_monsters(0.125, new_position, None, true, None)
            .unwrap();
        assert_eq!(contact.source_monster_names, ["hidden chaser"]);
        assert_eq!(scene.field_monsters[1].navigation.target_slot, None);
    }

    #[test]
    fn field_monster_tick_uses_the_script_flag_not_render_visibility() {
        let mut scene = Pal4Scene::new_empty();
        let origin = Vec3::new_zeros();
        add_enthrall_test_monster(&mut scene, "script-hidden", origin, &[0]);
        add_enthrall_test_monster(&mut scene, "render-hidden", origin, &[0]);
        scene.field_monsters[0].script_visible = false;
        scene.field_monsters[0].contact_script = Some("func7001".into());
        scene.field_monsters[1].entity.set_visible(false);
        for monster in &mut scene.field_monsters {
            monster.set_ai_state(FieldMonsterAiState::Chasing);
        }
        let encounter = scene
            .update_field_monsters(0.125, origin, None, true, None)
            .unwrap();
        assert_eq!(encounter.source_monster_names, ["render-hidden"]);
        assert_eq!(
            scene.field_monsters[0].ai_state,
            FieldMonsterAiState::Chasing
        );
    }

    #[test]
    fn later_monster_can_make_contact_on_the_same_tick_as_pack_alert() {
        let mut scene = Pal4Scene::new_empty();
        let leader = Vec3::new(64., 0., 0.);
        add_enthrall_test_monster(&mut scene, "source", Vec3::new_zeros(), &[]);
        add_enthrall_test_monster(&mut scene, "recipient", leader, &[0]);
        scene.field_monsters[0].alert_propagation_radius = 64.;
        let encounter = scene
            .update_field_monsters(0.125, leader, None, true, None)
            .unwrap();
        assert_eq!(encounter.source_monster_names, ["recipient"]);
    }

    #[test]
    fn field_monster_alert_uses_the_mst_pack_radius_not_the_detection_radius() {
        let mut scene = Pal4Scene::new_empty();
        let mut add_monster = |name: &str, x: f32, alert_radius, alert_propagation_radius| {
            let entity = CoreEntity::create(name.into(), true);
            let home_position = Vec3::new(x, 0., 0.);
            entity.transform().borrow_mut().set_position(&home_position);
            scene.field_monsters.push(FieldMonster {
                name: name.into(),
                entity,
                script_visible: true,
                home_position,
                alert_radius,
                alert_propagation_radius,
                chain_radius: 30.,
                contact_script: None,
                max_pursuit_speed: 150.,
                monster_ids: vec![],
                monster_slots: vec![],
                facing_rad: 0.,
                navigation: Default::default(),
                ai_state: FieldMonsterAiState::Idle,
                pursuit_suppressed: false,
                defeated: false,
                flee_cooldown_sec: 0.,
                skill_state: Default::default(),
            });
        };
        // Stock M01/1 source radii with synthetic ally positions.
        add_monster("source", 0., 195., 95.);
        add_monster("edge", 95., 0., 0.);
        add_monster("outside", 96., 0., 0.);
        add_monster("old-radius", 150., 0., 0.);
        scene.update_field_monsters(1. / 60., Vec3::new(0., 0., 120.), None, true, None);
        assert_eq!(
            scene
                .field_monsters
                .iter()
                .map(|monster| monster.ai_state)
                .collect::<Vec<_>>(),
            [
                FieldMonsterAiState::Chasing,
                FieldMonsterAiState::Chasing,
                FieldMonsterAiState::Idle,
                FieldMonsterAiState::Idle,
            ]
        );
    }

    fn sloped_field_monster_scene() -> Pal4Scene {
        let island = |x| {
            let a = Vec3::new(x, 0., 0.);
            let b = Vec3::new(x, 0., 100.);
            let c = Vec3::new(x + 100., 50., 100.);
            let d = Vec3::new(x + 100., 50., 0.);
            [[a, b, c], [a, c, d]]
        };
        let mut scene = Pal4Scene::new_empty();
        let floor = NpcFloor::from_triangles([island(0.), island(400.)].concat()).unwrap();
        scene.npc_floor = Some(Rc::new(floor));
        let entity = CoreEntity::create("monster".into(), true);
        entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(10., 5., 35.));
        scene.field_monsters.push(FieldMonster {
            name: "monster".into(),
            entity,
            script_visible: true,
            home_position: Vec3::new(5., 2.5, 35.),
            alert_radius: 500.,
            alert_propagation_radius: 0.,
            chain_radius: 0.,
            contact_script: None,
            max_pursuit_speed: 150.,
            monster_ids: vec![],
            monster_slots: vec![],
            facing_rad: std::f32::consts::FRAC_PI_2,
            navigation: FieldMonsterNavigation {
                radius: Some(25.),
                ..Default::default()
            },
            ai_state: FieldMonsterAiState::Idle,
            pursuit_suppressed: false,
            defeated: false,
            flee_cooldown_sec: 0.,
            skill_state: Default::default(),
        });
        scene
    }

    #[test]
    fn player_movement_monster_contact_is_non_solid_and_uses_player_advantage() {
        use super::super::combat::EncounterAdvantage;
        use radiance::utils::ray_casting::RayCaster;

        let mut scene = Pal4Scene::new_empty();
        let context = Pal4GameContext::create(scene.scene.clone());
        let game = context.inner::<Pal4GameContext>();
        let session = Rc::new(RefCell::new(super::super::session::Pal4Session::new()));
        session.borrow_mut().state_mut().set_player_locked(false);
        game.set_session(Rc::downgrade(&session));
        game.set_player_diameters([40.; 4]);
        scene.game_context = Some(context.clone());
        let origin = Vec3::new(0., 0., -100.);
        add_enthrall_test_monster(&mut scene, "target", origin, &[0]);
        let actor = scene.get_monster("target").unwrap();
        actor.update_world_transform(&Transform::new());
        let mut mesh = RayCaster::new();
        mesh.add_mesh(
            vec![
                Vec3::new(-20., 0., 0.),
                Vec3::new(20., 0., 0.),
                Vec3::new(0., 50., 0.),
            ],
            vec![0, 1, 2],
        );
        game.attach_monster_collision(
            &actor,
            vec![super::super::game_context::ActorCollisionAtomic::new(
                mesh,
                actor.clone(),
                Vec3::new(0., 20., 0.),
                50.,
            )],
            true,
        );
        game.publish_party_collision_gates(1000.);
        let from = Vec3::new(0., 0., -130.);
        let step = Vec3::new(0., 0., 35.);
        let airborne_center = Vec3::new(from.x, 20., from.z);
        assert_eq!(
            game.resolve_flight_step(0, Some(airborne_center), step, true, false)
                .z,
            step.z
        );
        assert!(game.take_monster_contacts().is_empty());
        game.resolve_movement_step(0, from, step);
        assert!(game.take_monster_contacts().is_empty());
        game.resolve_movement_step(0, from, Vec3::new(0., 0., -1.));
        assert_eq!(
            game.resolve_walk_step(0, from, step, false, Some(Vec3::BACK))
                .z,
            step.z
        );
        let pose = *actor.transform().borrow().matrix();
        actor
            .transform()
            .borrow_mut()
            .rotate_axis_angle_local(&Vec3::UP, std::f32::consts::FRAC_PI_2);
        let player = Vec3::add(&from, &step);
        let encounter = scene
            .update_field_monsters(0.125, player, Some(Vec3::EAST), false, None)
            .unwrap();
        assert_eq!(encounter.source_monster_names, ["target"]);
        assert_eq!(encounter.config.advantage, EncounterAdvantage::EnemyAmbush);
        actor.transform().borrow_mut().set_matrix(pose);
        game.resolve_movement_step(0, from, step);
        assert!(game.take_monster_contacts().is_empty());
        game.resolve_movement_step(0, from, Vec3::new(0., 0., -1.));
        let from = Vec3::new(0., 0., -70.);
        let step = Vec3::new(0., 0., -35.);
        let displaced_player = scene.get_player(0);
        displaced_player
            .transform()
            .borrow_mut()
            .set_position(&from);
        game.submit_obstacle_force(0, &displaced_player, step, 0.125);
        let player = Vec3::add(&from, &step);
        let encounter = scene
            .update_field_monsters(0.125, player, Some(Vec3::EAST), true, None)
            .unwrap();
        assert_eq!(encounter.config.advantage, EncounterAdvantage::PlayerSneak);
        scene.set_actor_visible_with_removal(&actor, false);
        assert!(!game.has_monster_collision(&actor));
    }

    #[test]
    fn field_monster_contact_waits_for_leap_owner_without_ending_chase() {
        use super::super::leap::{GroundLeap, LeapFrame, LeapStep};

        let mut scene = sloped_field_monster_scene();
        install_test_monster_party_context(&mut scene);
        let context = scene.game_context.as_ref().unwrap().clone();
        let game = context.inner::<Pal4GameContext>();
        let player_pos = Vec3::new(25., 12.5, 35.);
        let player = scene.get_player(0);
        player.transform().borrow_mut().set_position(&player_pos);
        let monster = &mut scene.field_monsters[0];
        monster.monster_ids.push(2501);
        monster.set_ai_state(FieldMonsterAiState::Chasing);
        monster.navigation.target_slot = Some(0);

        assert!(matches!(
            game.leaps[0].borrow_mut().advance_frame(
                game,
                0,
                player_pos,
                Vec3::EAST,
                None,
                1. / 60.,
                LeapFrame::Grounded(GroundLeap::Takeoff(0.5)),
            ),
            LeapStep::Takeoff
        ));
        assert!(
            scene
                .update_field_monsters(1. / 60., player_pos, None, true, None)
                .is_none()
        );
        assert_eq!(
            scene.field_monsters[0].ai_state,
            FieldMonsterAiState::Chasing
        );
        assert!(scene.field_monsters[0].navigation.route.is_some());

        assert!(game.reset_bound_leap().is_some());
        assert!(
            scene
                .update_field_monsters(1. / 60., player_pos, None, true, None)
                .is_some()
        );
    }

    #[test]
    fn field_monster_contact_requires_pursuit_and_uses_model_radius_without_a_y_gate() {
        for (radius, x, state, expected) in [
            (14., 32., FieldMonsterAiState::Chasing, true),
            (14., 32.125, FieldMonsterAiState::Chasing, false),
            (10., 31., FieldMonsterAiState::Chasing, false),
            (14., 32., FieldMonsterAiState::Returning, false),
        ] {
            let mut scene = Pal4Scene::new_empty();
            let origin = Vec3::new_zeros();
            add_enthrall_test_monster(&mut scene, "target", origin, &[0]);
            scene.field_monsters[0].navigation.radius = Some(radius);
            let near = Vec3::new(10., 0., 0.);
            assert!(
                scene
                    .update_field_monsters(0.125, near, None, true, None)
                    .is_none(),
                "idle contact must alert first"
            );
            assert_eq!(
                scene.field_monsters[0].ai_state,
                FieldMonsterAiState::Chasing
            );
            scene.field_monsters[0].set_ai_state(state);
            assert_eq!(
                scene
                    .update_field_monsters(0.125, Vec3::new(x, 400., 0.), None, true, None)
                    .is_some(),
                expected
            );
        }
    }

    #[test]
    fn field_monster_alert_uses_leader_diameter_and_authored_wall_at_clump_height() {
        use crate::openpal4::platforms::tests::UnrenderedFactory;
        use radiance::{
            comdef::IStaticMeshComponent,
            components::mesh::{Geometry, StaticMeshComponent},
            rendering::SimpleMaterialDef,
        };

        let mut scene = sloped_field_monster_scene();
        scene.npc_floor = None;
        let monster = &mut scene.field_monsters[0];
        monster.alert_radius = 64.;
        monster.navigation.local_center = Some(Vec3::new(0., 30., 0.));
        monster.entity.set_position(0., 0., 0.);
        let leader = scene.get_player(0);
        leader.set_visible(true);
        let context = Pal4GameContext::create(scene.scene.clone());
        let game = context.inner::<Pal4GameContext>();
        game.set_player_diameters([40.; 4]);
        game.set_player_local_centers([Some(Vec3::new(0., 30., 0.)); 4]);
        scene.game_context = Some(context);
        let mut tick = |scene: &mut Pal4Scene, position: Vec3| {
            leader.set_position(position.x, position.y, position.z);
            scene.update_field_monsters(0.125, position, None, true, None);
            let state = scene.field_monsters[0].ai_state;
            scene.field_monsters[0].set_ai_state(FieldMonsterAiState::Idle);
            state
        };
        let edge = Vec3::new(-64., 39.875, 0.);
        assert_eq!(tick(&mut scene, edge), FieldMonsterAiState::Chasing);
        assert_eq!(
            tick(&mut scene, Vec3::new(-64., 40., 0.)),
            FieldMonsterAiState::Idle
        );
        assert_eq!(
            tick(&mut scene, Vec3::new(-64.125, 0., 0.)),
            FieldMonsterAiState::Idle
        );
        leader.set_visible(false);
        assert_eq!(tick(&mut scene, edge), FieldMonsterAiState::Idle);
        leader.set_visible(true);

        let wall = CoreEntity::create("wall".into(), true);
        let mesh = Geometry::new(
            &[
                Vec3::new(-32., 45., -10.),
                Vec3::new(-32., 55., 0.),
                Vec3::new(-32., 45., 10.),
            ],
            None,
            &[],
            vec![0, 1, 2],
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
        let collision = scene.scene.collision_world();
        let collision = collision.inner::<CollisionWorldComponent>();
        collision.attach_static_floor(&wall);
        assert_eq!(tick(&mut scene, edge), FieldMonsterAiState::Chasing);
        collision.attach_collider(&wall);
        assert_eq!(tick(&mut scene, edge), FieldMonsterAiState::Idle);

        add_enthrall_test_monster(&mut scene, "behind wall", edge, &[]);
        add_enthrall_test_monster(&mut scene, "same side", Vec3::new(20., 0., 0.), &[]);
        scene.field_monsters[0].alert_propagation_radius = 64.;
        for other in &mut scene.field_monsters[1..] {
            other.navigation.local_center = Some(Vec3::new(0., 30., 0.));
            other.entity.set_visible(false);
            other.script_visible = false;
        }
        assert_eq!(
            tick(&mut scene, Vec3::new(64., 0., 0.)),
            FieldMonsterAiState::Chasing
        );
        assert_eq!(scene.field_monsters[1].ai_state, FieldMonsterAiState::Idle);
        assert_eq!(
            scene.field_monsters[2].ai_state,
            FieldMonsterAiState::Chasing
        );

        scene.field_monsters[0].chain_radius = 64.;
        scene.field_monsters[0].navigation.target_slot = Some(0);
        scene.field_monsters[1].set_ai_state(FieldMonsterAiState::Chasing);
        for other in &mut scene.field_monsters[1..] {
            other.script_visible = true;
            other.monster_ids.push(2501);
        }
        let chain = |scene: &Pal4Scene| {
            scene
                .collect_field_encounter(0, super::super::combat::EncounterAdvantage::Normal, None)
                .0
                .source_monster_names
        };
        assert_eq!(chain(&scene), ["monster", "same side"]);
        scene.field_monsters[0].navigation.target_slot = None;
        assert_eq!(chain(&scene), ["monster"]);
    }

    #[test]
    fn field_monster_pursuit_limit_uses_alert_anchor_and_ignores_sight_after_alert() {
        for (offset, expected) in [
            (999., FieldMonsterAiState::Chasing),
            (1000., FieldMonsterAiState::Returning),
            (1001., FieldMonsterAiState::Returning),
        ] {
            let mut scene = sloped_field_monster_scene();
            scene.npc_floor = None;
            let monster = &mut scene.field_monsters[0];
            let start = Vec3::new(1600., 2., 700.);
            let actor = monster.entity.clone();
            actor.transform().borrow_mut().set_position(&start);
            scene.update_field_monsters(0.125, Vec3::new(1640., 2., 700.), None, true, None);
            assert_eq!(
                scene.field_monsters[0].ai_state,
                FieldMonsterAiState::Chasing
            );
            let position = Vec3::new(start.x, 3000., start.z + offset);
            actor.transform().borrow_mut().set_position(&position);
            let leader = if offset == 1000. {
                position // The leash is evaluated before contact.
            } else {
                Vec3::new(-1000., 3000., -1000.)
            };
            assert!(
                scene
                    .update_field_monsters(0.125, leader, None, true, None)
                    .is_none()
            );
            assert_eq!(scene.field_monsters[0].ai_state, expected);
        }
    }

    #[test]
    fn field_monster_return_timeout_uses_chase_age_and_restores_authored_pose() {
        let mut scene = sloped_field_monster_scene();
        scene.npc_floor = None;
        let actor = scene.field_monsters[0].entity.clone();
        let mut authored = Transform::new();
        authored
            .set_position(&Vec3::new(10., 5., 35.))
            .rotate_axis_angle_local(&Vec3::UP, 0.5);
        scene.field_monsters[0].navigation.authored_pose = Some((*authored.matrix(), 0.5));
        scene.field_monsters[0].set_ai_state(FieldMonsterAiState::Chasing);
        let leader = Vec3::new(900., 0., 0.);
        scene.update_field_monsters(0.5, leader, None, true, None);
        actor.set_position(60., 30., 35.);
        scene.interrupt_field_monster_pursuit();

        scene.update_field_monsters(1.5, leader, None, false, None);
        assert_eq!(
            scene.field_monsters[0].ai_state,
            FieldMonsterAiState::Returning
        );
        assert_eq!(actor.position_x(), 60.);
        // The wider sum exceeds the deadline even though it rounds back to 1.5f32.
        scene.update_field_monsters(f32::EPSILON / 4., leader, None, false, None);
        assert_eq!(scene.field_monsters[0].ai_state, FieldMonsterAiState::Idle);
        assert_eq!(
            actor.transform().borrow().matrix().floats(),
            authored.matrix().floats()
        );
    }

    #[test]
    fn field_monster_diagonal_leash_and_return_use_retail_distance() {
        let mut scene = sloped_field_monster_scene();
        let anchor = Vec3::new(0., 5., 0.);
        let leader = Vec3::new(-1000., 0., -1000.);
        let actor = scene.field_monsters[0].entity.clone();
        scene.npc_floor = None;
        let place = |x, z| actor.set_position(x, 987., z);
        place(999.3908, 34.899498);
        let monster = &mut scene.field_monsters[0];
        monster.set_ai_state(FieldMonsterAiState::Chasing);
        monster.navigation.anchor = Some(anchor);

        scene.update_field_monsters(0.125, leader, None, true, None);
        assert_eq!(
            scene.field_monsters[0].ai_state,
            FieldMonsterAiState::Chasing
        );
        place(600., 800.);
        scene.update_field_monsters(0.125, leader, None, true, None);
        assert_eq!(
            scene.field_monsters[0].ai_state,
            FieldMonsterAiState::Returning
        );

        place(0.049992435, 0.0008726212);
        scene.update_field_monsters(0.125, leader, None, false, None);
        assert_eq!(scene.field_monsters[0].ai_state, FieldMonsterAiState::Idle);
        assert_eq!(
            Vec3::sub(&actor.transform().borrow().position(), &anchor).norm(),
            0.
        );
    }

    #[test]
    fn field_monster_return_projection_miss_leaves_it_pending_until_timeout() {
        let mut scene = sloped_field_monster_scene();
        let actor = scene.field_monsters[0].entity.clone();
        let anchor = Vec3::new(f32::MAX, 5., f32::MAX);
        assert!(!scene.npc_floor.as_ref().unwrap().can_project(anchor));
        let authored = *actor.transform().borrow().matrix();
        scene.field_monsters[0].navigation.authored_pose = Some((authored, 0.));
        scene.field_monsters[0].set_ai_state(FieldMonsterAiState::Chasing);
        scene.field_monsters[0].navigation.anchor = Some(anchor);
        scene.field_monsters[0].navigation.chase_elapsed = 0.5;
        actor.set_position(60., 30., 35.);
        scene.interrupt_field_monster_pursuit();

        let leader = Vec3::new(900., 0., 0.);
        scene.update_field_monsters(0.25, leader, None, false, None);
        assert_eq!(
            scene.field_monsters[0].ai_state,
            FieldMonsterAiState::Returning
        );
        assert!(scene.field_monsters[0].navigation.route.is_none());
        assert_eq!(actor.position_x(), 60.);
        scene.update_field_monsters(1.5, leader, None, false, None);
        assert_eq!(scene.field_monsters[0].ai_state, FieldMonsterAiState::Idle);
        assert_eq!(
            actor.transform().borrow().matrix().floats(),
            authored.floats()
        );
    }

    #[test]
    fn field_monster_finished_route_does_not_settle_outside_anchor_radius() {
        let mut scene = sloped_field_monster_scene();
        let actor = scene.field_monsters[0].entity.clone();
        let anchor = Vec3::new(110., 55., 35.);
        assert!(scene.npc_floor.as_ref().unwrap().can_project(anchor));
        let monster = &mut scene.field_monsters[0];
        monster.set_ai_state(FieldMonsterAiState::Chasing);
        monster.navigation.anchor = Some(anchor);
        monster.navigation.chase_elapsed = 2.;
        actor.set_position(80., 40., 35.);
        scene.interrupt_field_monster_pursuit();

        let leader = Vec3::new(900., 0., 0.);
        for _ in 0..60 {
            scene.update_field_monsters(1. / 60., leader, None, false, None);
        }
        let monster = &scene.field_monsters[0];
        assert_eq!(monster.ai_state, FieldMonsterAiState::Returning);
        assert!(monster.navigation.route.is_none());
        assert!(actor.position_x() > 80.);
        let stopped = actor.transform().borrow().position();
        assert!(pursuit_distance_xz(stopped, anchor) > FIELD_MONSTER_RETURN_DISTANCE);

        actor.set_position(90., 45., 35.);
        scene.update_field_monsters(0.125, leader, None, false, None);
        assert!(scene.field_monsters[0].navigation.route.is_none());
        assert_eq!(actor.position_x(), 90.);
        actor.set_position(109.98, 50., 35.);
        scene.update_field_monsters(0.125, leader, None, false, None);
        assert_eq!(scene.field_monsters[0].ai_state, FieldMonsterAiState::Idle);
        assert_eq!(
            Vec3::sub(&actor.transform().borrow().position(), &anchor).norm(),
            0.
        );
    }

    #[test]
    fn field_monster_chase_climbs_floor_and_returns_to_pursuit_anchor() {
        let mut scene = sloped_field_monster_scene();
        let monster = scene.field_monsters[0].entity.clone();
        let anchor = monster.transform().borrow().position();
        let leader = Vec3::new(75., 5., 35.);
        for _ in 0..15 {
            scene.update_field_monsters(1. / 60., leader, None, true, None);
        }
        let climbed = monster.transform().borrow().position();
        assert!(Vec3::sub(&climbed, &Vec3::new(41.30495, 20.652475, 35.)).norm() < 0.001);
        assert_eq!(
            scene.field_monsters[0].ai_state,
            FieldMonsterAiState::Chasing
        );

        scene.interrupt_field_monster_pursuit();
        for _ in 0..15 {
            scene.update_field_monsters(1. / 60., leader, None, false, None);
            let current = monster.transform().borrow().position();
            assert!((current.y - 0.5 * current.x).abs() < 0.001);
        }
        scene.update_field_monsters(1. / 60., leader, None, false, None);
        assert_eq!(scene.field_monsters[0].ai_state, FieldMonsterAiState::Idle);
        assert_eq!(
            Vec3::sub(&monster.transform().borrow().position(), &anchor).norm(),
            0.
        );
    }

    #[test]
    fn script_stop_pursuit_returns_chasers_but_does_not_reset_snared_monsters() {
        let leader = Vec3::new(90., 45., 35.);
        let xyz = |p: Vec3| [p.x, p.y, p.z];
        for snared in [false, true] {
            let mut scene = sloped_field_monster_scene();
            let actor = scene.field_monsters[0].entity.clone();
            let anchor = actor.transform().borrow().position();
            for _ in 0..15 {
                scene.update_field_monsters(1. / 60., leader, None, true, None);
            }
            let mut before = actor.transform().borrow().position();
            assert!(before.x > anchor.x);
            if snared {
                scene.use_field_skill(&mut field_skill_test_session(SNARE_ROLE, 15), before);
                scene.update_field_monsters(0.01, leader, None, true, None);
                assert!(scene.field_monsters[0].is_snared());
                before = actor.transform().borrow().position();
            }

            scene.stop_monster_pursuit();
            let monster = &scene.field_monsters[0];
            assert!(monster.pursuit_suppressed);
            assert_eq!(monster.navigation.anchor.map(xyz), Some(xyz(anchor)));
            assert_eq!(
                monster.ai_state,
                if snared {
                    FieldMonsterAiState::Chasing
                } else {
                    FieldMonsterAiState::Returning
                }
            );
            if snared {
                scene.update_field_monsters(1. / 60., leader, None, true, None);
                assert_eq!(xyz(actor.transform().borrow().position()), xyz(before));
            } else {
                for _ in 0..4 {
                    scene.update_field_monsters(1. / 60., leader, None, true, None);
                }
                assert!(actor.transform().borrow().position().x < before.x);
                assert!(scene.field_monsters[0].navigation.route.is_some());
                scene.stop_monster_pursuit();
                assert!(scene.field_monsters[0].navigation.route.is_some());
                for _ in 0..60 {
                    scene.update_field_monsters(1. / 60., leader, None, true, None);
                }
                assert_eq!(scene.field_monsters[0].ai_state, FieldMonsterAiState::Idle);
                assert_eq!(xyz(actor.transform().borrow().position()), xyz(anchor));
            }
        }
    }

    #[test]
    fn snare_stops_the_route_before_ordered_overwrites_and_rebuilds_without_moving() {
        let leader = Vec3::new(90., 45., 35.);
        for overwrite in [None, Some(TREASURE_ROLE), Some(ENTHRALL_ROLE)] {
            let mut scene = sloped_field_monster_scene();
            scene.update_field_monsters(0.125, leader, None, true, None);
            assert!(scene.field_monsters[0].navigation.route.is_some());
            scene.field_monsters[0].navigation.repath_elapsed = 0.375;
            let entity = scene.field_monsters[0].entity.clone();
            let origin = entity.transform().borrow().position();
            scene.use_field_skill(&mut field_skill_test_session(SNARE_ROLE, 15), origin);
            if let Some(role) = overwrite {
                scene.use_field_skill(&mut field_skill_test_session(role, ENTHRALL_COST), origin);
            }
            scene.update_field_monsters(0.01, leader, None, true, None);
            let refresh_age = 0.375_f32 + 0.01;
            assert_eq!(
                scene.field_monsters[0].navigation.repath_elapsed,
                refresh_age
            );
            assert_eq!(
                scene.field_monsters[0].ai_state,
                FieldMonsterAiState::Chasing
            );
            assert!(scene.field_monsters[0].navigation.route.is_none());
            assert_eq!(
                scene.field_monsters[0].skill_state,
                match overwrite {
                    Some(TREASURE_ROLE) => FieldMonsterSkillState::Normal,
                    Some(ENTHRALL_ROLE) => FieldMonsterSkillState::Enthralled,
                    _ => FieldMonsterSkillState::Snared { elapsed: 0. },
                }
            );
            if overwrite.is_none() {
                let stopped = entity.transform().borrow().position();
                scene.update_field_monsters(5.125, leader, None, true, None);
                assert_eq!(entity.transform().borrow().position().x, stopped.x);
                assert_eq!(
                    scene.field_monsters[0].skill_state,
                    FieldMonsterSkillState::Normal
                );
                assert!(scene.field_monsters[0].navigation.route.is_some());
                assert_eq!(
                    scene.field_monsters[0].navigation.repath_elapsed,
                    refresh_age
                );
                for _ in 0..2 {
                    scene.update_field_monsters(0.01, leader, None, true, None);
                }
                assert!(entity.transform().borrow().position().x > stopped.x);
            } else {
                scene.update_field_monsters(0.01, leader, None, true, None);
                assert!(scene.field_monsters[0].navigation.route.is_none());
                assert_eq!(
                    scene.field_monsters[0].navigation.repath_elapsed,
                    refresh_age + 0.01
                );
            }
        }
    }

    #[test]
    fn field_monster_failed_refresh_preempts_contact_only_when_due() {
        let player_pos = Vec3::new(25., 12.5, 35.);
        for (visible, elapsed, contact) in [
            (false, FIELD_MONSTER_REPATH_SEC, false),
            (false, FIELD_MONSTER_REPATH_SEC - 0.125, true),
            (true, FIELD_MONSTER_REPATH_SEC, true),
        ] {
            let mut scene = sloped_field_monster_scene();
            install_test_monster_party_context(&mut scene);
            let player = scene.get_player(0);
            player.set_visible(visible);
            player.transform().borrow_mut().set_position(&player_pos);
            let m = &mut scene.field_monsters[0];
            m.monster_ids.push(2501);
            m.set_ai_state(FieldMonsterAiState::Chasing);
            m.navigation.target_slot = Some(0);
            m.navigation.repath_elapsed = elapsed;
            let request = scene.update_field_monsters(0.125, player_pos, None, true, None);
            assert_eq!(request.is_some(), contact);
            if !contact {
                assert_eq!(
                    scene.field_monsters[0].ai_state,
                    FieldMonsterAiState::Returning
                );
                assert!(scene.field_monsters[0].navigation.target_slot.is_none());
            }
        }
    }

    #[test]
    fn field_monster_disconnected_chase_repath_returns_without_crossing_gap() {
        let mut scene = sloped_field_monster_scene();
        let monster = scene.field_monsters[0].entity.clone();
        let anchor = monster.transform().borrow().position();
        let island = Vec3::new(475., 5., 35.);
        for _ in 0..3 {
            scene.update_field_monsters(1. / 60., island, None, true, None);
            assert_eq!(
                scene.field_monsters[0].ai_state,
                FieldMonsterAiState::Returning
            );
            scene.update_field_monsters(1. / 60., island, None, true, None);
            assert_eq!(scene.field_monsters[0].ai_state, FieldMonsterAiState::Idle);
            assert_eq!(monster.transform().borrow().position().x, anchor.x);
        }

        let leader = Vec3::new(75., 5., 35.);
        for _ in 0..21 {
            scene.update_field_monsters(1. / 60., leader, None, true, None);
        }
        scene.update_field_monsters(1. / 60., island, None, true, None);
        assert_eq!(
            scene.field_monsters[0].ai_state,
            FieldMonsterAiState::Chasing
        );
        let mut returning = false;
        for _ in 0..120 {
            scene.update_field_monsters(1. / 60., island, None, true, None);
            assert!(monster.transform().borrow().position().x <= leader.x);
            match scene.field_monsters[0].ai_state {
                FieldMonsterAiState::Returning => returning = true,
                FieldMonsterAiState::Idle => break,
                FieldMonsterAiState::Chasing => assert!(!returning),
            }
        }
        assert!(returning);
        assert_eq!(scene.field_monsters[0].ai_state, FieldMonsterAiState::Idle);
        assert_eq!(
            Vec3::sub(&monster.transform().borrow().position(), &anchor).norm(),
            0.
        );
    }

    #[test]
    fn field_monster_rejected_return_restores_authored_pose_not_pursuit_anchor() {
        let mut scene = sloped_field_monster_scene();
        let monster = &mut scene.field_monsters[0];
        let yaw = 201_f32.to_radians();
        let mut authored = Transform::new();
        authored
            .rotate_axis_angle_local(&Vec3::UP, yaw)
            .set_position(&monster.home_position);
        monster.navigation.authored_pose = Some((*authored.matrix(), yaw));
        monster.set_ai_state(FieldMonsterAiState::Chasing);
        monster
            .entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(475., 37.5, 35.));
        scene.interrupt_field_monster_pursuit();
        scene.update_field_monsters(1. / 60., Vec3::new(900., 0., 35.), None, false, None);
        let monster = &scene.field_monsters[0];
        assert_eq!(monster.ai_state, FieldMonsterAiState::Idle);
        assert_eq!(monster.facing_rad, yaw);
        assert_eq!(
            monster.entity.transform().borrow().matrix().floats(),
            authored.matrix().floats()
        );
    }

    #[test]
    fn field_monster_without_floor_never_moves_by_direct_displacement() {
        let mut scene = sloped_field_monster_scene();
        scene.npc_floor = None;
        let entity = scene.field_monsters[0].entity.clone();
        let authored = *entity.transform().borrow().matrix();
        for _ in 0..120 {
            scene.update_field_monsters(1. / 60., Vec3::new(75., 5., 35.), None, true, None);
        }
        assert_eq!(
            scene.field_monsters[0].ai_state,
            FieldMonsterAiState::Chasing
        );
        scene.interrupt_field_monster_pursuit();
        for _ in 0..120 {
            scene.update_field_monsters(1. / 60., Vec3::new(900., 0., 35.), None, false, None);
        }
        assert_eq!(scene.field_monsters[0].ai_state, FieldMonsterAiState::Idle);
        assert_eq!(
            entity.transform().borrow().matrix().floats(),
            authored.floats()
        );
    }

    /// A minimal placeholder `GobEntry` for tests that only exercise
    /// the component's transform plumbing (not its GOB metadata).
    fn test_gob_entry() -> fileformats::pal4::gob::GobEntry {
        use fileformats::pal4::gob::{GobEntry, GobPropertyI32};
        let i32_prop = || GobPropertyI32 {
            ty: 1,
            name: String::new(),
            value: 0,
        };
        GobEntry {
            name: "".into(),
            folder: "".into(),
            file_name: "".into(),
            file_name2: "".into(),
            position: [0.0; 3],
            rotation: [0.0; 3],
            research_function: "".into(),
            flags: [0; 3],
            trigger_distance: 0.0,
            active: 1,
            game_object: i32_prop(),
            properties: vec![],
            parameters_begin: i32_prop(),
            parameters: vec![],
        }
    }

    /// Tag `entity` as a GOB object, give it a `Pal4ObjectComponent`
    /// carrying its snapshot transform, and add it to the scene so the
    /// `TAG_OBJECT` tag query can find it — the test-side equivalent of
    /// what `stage_gob_objects` does at load.
    fn add_test_object(s: &Pal4Scene, entity: ComRc<IEntity>, snap: Mat44) {
        add_test_gob(s, entity, test_gob_entry(), GobObjectType::MARKER, snap);
    }

    fn add_test_gob(
        s: &Pal4Scene,
        entity: ComRc<IEntity>,
        entry: fileformats::pal4::gob::GobEntry,
        kind: u32,
        snap: Mat44,
    ) {
        entity.add_tag(TAG_OBJECT);
        entity.add_component(
            IPal4ObjectComponent::uuid(),
            Pal4ObjectComponent::create(entry, kind, snap)
                .query_interface::<IComponent>()
                .unwrap(),
        );
        s.scene.add_entity(entity);
    }

    #[test]
    fn gob_hand_mount_preserves_loaded_prop_and_separates_activation_from_visibility() {
        let loader =
            super::super::object_blend::tests::eft_fixture_loader(mini_fs::MiniFs::new(false));
        let mut scene = Pal4Scene::new_empty();
        let actor = CoreEntity::create("actor".into(), true);
        let socket = CoreEntity::create("hook_LHWeapon".into(), true);
        let right_socket = CoreEntity::create("hook_RHWeapon".into(), true);
        socket.set_position(80., 50., -60.);
        actor.attach(socket.clone());
        actor.attach(right_socket.clone());
        scene.scene.add_entity(actor.clone());

        let prop = CoreEntity::create("MO005".into(), true);
        let marker = CoreEntity::create("hook_handShape".into(), true);
        marker.set_position(0.22496918, -12.265782, 0.10464919);
        prop.attach(marker.clone());
        let mut authored = Transform::new();
        authored.scale_local(&Vec3::new(0.7, 0.7, 0.7));
        authored.set_position(&Vec3::new(45., -30., 20.));
        prop.transform().borrow_mut().set_matrix(*authored.matrix());
        add_test_gob(
            &scene,
            prop.clone(),
            test_gob_entry(),
            GobObjectType::GENERIC,
            *authored.matrix(),
        );
        scene.scene.load();
        scene.scene.update(0.);

        scene.attach_gob_hand(&loader, &actor, "MO005", "", true);
        let mount = *prop.transform().borrow().matrix();
        let position = prop.transform().borrow().position();
        assert!(
            Vec3::sub(&position, &Vec3::new(-0.15747842, 0.07325444, 8.586047)).norm() < 0.00001
        );
        assert!(!scene.object_active("MO005") && prop.visible() && !prop.enabled());
        assert_eq!(prop.children()[0].ptr_value(), marker.ptr_value());
        assert_eq!(
            scene.get_object("MO005").unwrap().ptr_value(),
            prop.ptr_value()
        );
        assert_eq!(socket.children()[0].ptr_value(), prop.ptr_value());
        assert!(
            scene
                .scene
                .root_entities()
                .iter()
                .all(|root| root.ptr_value() != prop.ptr_value())
        );
        actor.set_position(25., 0., 0.);
        scene.scene.update(0.);
        let world = prop.world_transform().position();
        assert!((world.x - (105. + position.x)).abs() < 0.00001);

        scene.attach_gob_hand(&loader, &actor, "missing", "", true);
        scene.attach_gob_hand(&loader, &actor, "MO005", "", true);
        assert_eq!(socket.children().len(), 1);
        assert!(
            prop.transform()
                .borrow()
                .matrix()
                .floats()
                .iter()
                .flatten()
                .zip(mount.floats().iter().flatten())
                .all(|(a, b)| (a - b).abs() < 0.00001)
        );
        scene.enable_object("MO005", false).unwrap();
        assert!(!prop.visible());
        scene.enable_object("MO005", true).unwrap();
        assert!(prop.visible() && scene.object_active("MO005"));
        scene.reset_object("MO005");
        assert_eq!(socket.children()[0].ptr_value(), prop.ptr_value());
        assert_eq!(
            prop.transform().borrow().matrix().floats(),
            authored.matrix().floats()
        );

        scene.detach_gob_hands(&actor);
        assert!(socket.children().is_empty());
        assert!(scene.object_active("MO005") && !prop.visible() && !prop.enabled());
        assert_eq!(
            prop.transform().borrow().matrix().floats(),
            authored.matrix().floats()
        );
        assert_eq!(prop.children()[0].ptr_value(), marker.ptr_value());
        scene.enable_object("MO005", true).unwrap();
        assert!(prop.visible() && prop.enabled());

        scene.attach_gob_hand(&loader, &actor, "MO005", "", false);
        assert_eq!(right_socket.children()[0].ptr_value(), prop.ptr_value());
        let right_position = prop.transform().borrow().position();
        assert!(
            Vec3::sub(
                &right_position,
                &Vec3::new(-position.x, -position.y, position.z)
            )
            .norm()
                < 0.00001
        );
        scene.set_script_actor_visible(&actor, false);
        assert!(right_socket.children().is_empty() && !prop.visible());
    }

    #[test]
    #[ignore = "requires original PAL4 packs; set PAL4_ASSET_ROOT"]
    fn stock_m20_gob_hand_mount_and_effect_survive_same_prop_rebind() {
        use super::super::object_blend::tests::eft_fixture_loader;
        #[cfg(vulkan)]
        use crate::compat::rw::{
            bsp_visibility::BspVisibility,
            deferred::{RwDeferredEntityExt, RwDeferredSceneExt},
        };

        let data =
            std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap()).join("gamedata");
        let pack = |name| packfs::cpk::CpkFs::new(data.join(name)).unwrap();
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false)
                .mount("/gamedata/palobject", pack("palobject.cpk"))
                .mount("/gamedata/scenedata", pack("scenedata.cpk"))
                .mount(
                    "/gamedata/PALActor",
                    mini_fs::LocalFs::new(&data.join("PALActor")),
                )
                .mount(
                    "/gamedata/effect/Effect",
                    mini_fs::LocalFs::new(&data.join("effect/Effect")),
                ),
        );
        let scene = Pal4Scene::new_empty();
        #[cfg(vulkan)]
        let world = scene.scene.inner::<CoreScene>();
        #[cfg(vulkan)]
        world.set_bsp_visibility(BspVisibility::Leaf {
            ordinal: 0,
            min: [-1000.0; 3],
            max: [1000.0; 3],
        });
        let actor = loader.load_actor("YunTianhe", "101", None).unwrap();
        let socket = find_eft_socket(&actor, "hook_LHWeapon").unwrap();
        scene.scene.add_entity(actor.clone());
        let gob = loader.load_gob("M20", "1Y").unwrap();
        let entry = gob
            .entries
            .into_iter()
            .find(|entry| entry.name.to_string().unwrap() == "MO005")
            .unwrap();
        let prop = loader
            .load_object(
                "MO005",
                &entry.folder.to_string().unwrap(),
                &entry.file_name.to_string().unwrap(),
            )
            .unwrap();
        let scale = entry
            .get_common_property(GobCommonProperties::Scale)
            .unwrap()
            .value_f32()
            .unwrap();
        prop.transform()
            .borrow_mut()
            .scale_local(&Vec3::new(scale, scale, scale));
        add_test_gob(
            &scene,
            prop.clone(),
            entry,
            GobObjectType::GENERIC,
            *prop.transform().borrow().matrix(),
        );
        scene.scene.load();
        scene.scene.update(0.);

        scene.attach_gob_hand(&loader, &actor, "MO005", "H_080", true);
        #[cfg(vulkan)]
        {
            use super::super::field_order::FieldClump;
            use radiance::components::mesh::armature::ArmatureComponent;

            let hand_key = (actor.ptr_value() as usize, true);
            assert!(scene.gob_hands.borrow()[&hand_key].ordered.is_some());
            assert!(!scene.object_active("MO005"));
            world.sync_deferred_frames();
            let actor_core = actor.inner::<CoreEntity>();
            let prop_core = prop.inner::<CoreEntity>();
            let initial = actor_core.deferred_frame_matrix_sync_serial().unwrap();
            assert_eq!(prop_core.deferred_frame_sync_serial(), Some(initial));
            object_armature(&actor)
                .unwrap()
                .inner::<ArmatureComponent>()
                .sample_bones_at(0.0);
            world.sync_deferred_frames();
            assert!(prop_core.deferred_frame_sync_serial().unwrap() > initial);
            assert_eq!(
                actor_core.deferred_frame_matrix_sync_serial(),
                Some(initial)
            );

            let position = actor.transform().borrow().position();
            super::super::npc_behavior::publish_pose(&actor, position, Vec3::BACK);
            scene.scene.update(0.0);
            world.sync_deferred_frames();
            assert!(actor_core.deferred_frame_matrix_sync_serial().unwrap() > initial);

            let clump = prop_core.user_data::<FieldClump>().unwrap();
            scene.enable_object("MO005", false).unwrap();
            assert_eq!(clump.registered_after.get(), None);
            scene.enable_object("MO005", true).unwrap();
            assert!(clump.registered_after.get().is_some());
        }
        assert_eq!(
            socket.children().last().unwrap().ptr_value(),
            prop.ptr_value()
        );
        let expected = *find_eft_socket(&prop, "hook_effect")
            .unwrap()
            .world_transform()
            .translate_local(&Vec3::new(0., 1., 1.))
            .matrix();
        let effects = scene.field_effects.borrow().as_ref().unwrap().clone();
        let tag = actor_hand_effect_tag(&actor, true);
        assert_eq!(
            effects
                .player
                .borrow()
                .tag_root_frame(&tag)
                .unwrap()
                .floats(),
            expected.floats()
        );
        scene.attach_gob_hand(&loader, &actor, "MO005", "", true);
        assert!(!effects.player.borrow().has_tag(&tag));
        assert_eq!(
            effects
                .player
                .borrow()
                .effect_root_frame("H_080")
                .unwrap()
                .floats(),
            expected.floats()
        );

        scene.attach_gob_hand(&loader, &actor, "MO005", "H_080", true);
        scene.detach_script_hand_effects(&actor);
        assert!(!effects.player.borrow().has_tag(&tag));
        assert_eq!(
            socket.children().last().unwrap().ptr_value(),
            prop.ptr_value()
        );

        let opposite = actor_hand_effect_tag(&actor, false);
        scene.attach_gob_hand(&loader, &actor, "MO005", "H_080", true);
        scene.attach_script_hand_effect(&loader, &actor, "H_080", true);
        scene.attach_script_hand_effect(&loader, &actor, "H_080", false);
        assert!(effects.player.borrow().has_tag(&opposite));
        let script_anchor = *find_eft_socket(&actor, "hook_ef_lhand")
            .unwrap()
            .world_transform()
            .translate_local(&Vec3::new(0., 1., 1.))
            .matrix();
        assert_eq!(
            effects
                .player
                .borrow()
                .tag_root_frame(&tag)
                .unwrap()
                .floats(),
            script_anchor.floats()
        );
        assert_eq!(
            socket.children().last().unwrap().ptr_value(),
            prop.ptr_value()
        );
        scene.attach_gob_hand(&loader, &actor, "MO005", "H_080", true);
        let prop_anchor = *find_eft_socket(&prop, "hook_effect")
            .unwrap()
            .world_transform()
            .translate_local(&Vec3::new(0., 1., 1.))
            .matrix();
        assert_eq!(
            effects
                .player
                .borrow()
                .tag_root_frame(&tag)
                .unwrap()
                .floats(),
            prop_anchor.floats()
        );
        scene.detach_gob_hands(&actor);
        assert!(!effects.player.borrow().has_tag(&tag));
        assert!(!effects.player.borrow().has_tag(&opposite));
        assert!(!prop.visible() && !scene.object_active("MO005"));
        assert_eq!(
            scene.get_object("MO005").unwrap().ptr_value(),
            prop.ptr_value()
        );
        #[cfg(vulkan)]
        {
            let core = prop.inner::<CoreEntity>();
            let clump = core
                .user_data::<super::super::field_order::FieldClump>()
                .unwrap();
            assert_eq!(clump.registered_after.get(), None);
            scene.enable_object("MO005", true).unwrap();
            world.sync_deferred_frames();
            let standalone = core.deferred_frame_sync_serial().unwrap();
            assert!(standalone > clump.registered_after.get().unwrap());
            let position = actor.transform().borrow().position();
            super::super::npc_behavior::publish_pose(&actor, position, Vec3::BACK);
            world.sync_deferred_frames();
            assert_eq!(core.deferred_frame_sync_serial(), Some(standalone));
        }
    }

    #[cfg(vulkan)]
    fn count_camera_clip_draws(
        entity: &ComRc<IEntity>,
        factory: &super::super::object_blend::tests::Factory,
        expected: Option<f32>,
    ) -> usize {
        let own = entity.get_rendering_component().map_or(0, |rendering| {
            for handle in rendering.render_objects() {
                assert_eq!(
                    factory
                        .shared_camera_clip(handle)
                        .map(|(_, distance)| distance),
                    expected
                );
            }
            rendering.render_objects().len()
        });
        own + entity
            .children()
            .iter()
            .map(|child| count_camera_clip_draws(child, factory, expected))
            .sum::<usize>()
    }

    #[cfg(vulkan)]
    #[test]
    #[ignore = "requires original PAL4 packs; set PAL4_ASSET_ROOT"]
    fn stock_m19_right_npc_gob_hand_and_clipped_show_control() {
        use super::super::{
            field_order::FieldClump,
            object_blend::tests::{Factory, eft_fixture_loader_with_factory},
        };
        use crate::compat::rw::{
            bsp_visibility::BspVisibility,
            deferred::{RwDeferredEntityExt, RwDeferredSceneExt},
        };
        use radiance::components::mesh::armature::ArmatureComponent;

        let factory = Rc::new(Factory::recording_camera_clip());
        let loader = eft_fixture_loader_with_factory(
            packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None),
            factory.clone(),
        );
        let mut scene = Pal4Scene::new_empty();
        let root = scene.scene.clone();
        let world = root.inner::<CoreScene>();
        world.set_bsp_visibility(BspVisibility::Leaf {
            ordinal: 0,
            min: [-1000.0; 3],
            max: [1000.0; 3],
        });
        let npc = loader
            .load_npc_info("M19", "2")
            .unwrap()
            .data
            .into_iter()
            .find(|npc| npc.name.to_string().unwrap() == "MN001")
            .unwrap();
        let actor = loader
            .load_actor(
                "MN001",
                &npc.model_name.to_string().unwrap(),
                npc.get_default_act().as_deref(),
            )
            .unwrap();
        let socket = find_eft_socket(&actor, "hook_RHWeapon").unwrap();
        actor.add_tag(TAG_NPC);
        scene.scene.add_entity(actor.clone());

        let load_prop = |map, block, name, entity_name| {
            let gob = loader.load_gob(map, block).unwrap();
            let (index, entry) = gob
                .entries
                .into_iter()
                .enumerate()
                .find(|(_, entry)| entry.name.to_string().unwrap() == name)
                .unwrap();
            let prop = loader
                .load_object(
                    entity_name,
                    &entry.folder.to_string().unwrap(),
                    &entry.file_name.to_string().unwrap(),
                )
                .unwrap();
            let scale = entry
                .get_common_property(GobCommonProperties::Scale)
                .unwrap()
                .value_f32()
                .unwrap();
            prop.transform()
                .borrow_mut()
                .scale_local(&Vec3::new(scale, scale, scale));
            add_test_gob(
                &scene,
                prop.clone(),
                entry,
                gob.header.object_types[index],
                *prop.transform().borrow().matrix(),
            );
            prop
        };
        let stock = load_prop("M19", "2", "MO002", "MO002");
        // The script's OJ22 is unclipped. Use the same model from an authored clipped placement.
        let clipped = load_prop("Q06", "Q06H", "MO002", "ClippedControl");
        scene.scene.load();
        scene.scene.update(0.);

        scene.attach_gob_hand(&loader, &actor, "MO002", "", false);
        assert!(
            scene.gob_hands.borrow()[&(actor.ptr_value() as usize, false)]
                .ordered
                .is_some()
        );
        assert!(stock.visible() && !scene.object_active("MO002"));
        assert_eq!(
            socket.children().last().unwrap().ptr_value(),
            stock.ptr_value()
        );
        world.sync_deferred_frames();
        scene.detach_gob_hands(&actor);
        scene.enable_object("MO002", true).unwrap();
        assert!(count_camera_clip_draws(&stock, &factory, None) > 0);

        let check_clip = |expected| {
            assert!(count_camera_clip_draws(&clipped, &factory, expected) > 0);
        };
        scene.enable_object("ClippedControl", true).unwrap();
        check_clip(Some(1200.));
        scene.attach_gob_hand(&loader, &actor, "ClippedControl", "", false);
        check_clip(None);
        world.sync_deferred_frames();
        let core = clipped.inner::<CoreEntity>();
        let clump = core.user_data::<FieldClump>().unwrap();
        assert!(core.deferred_frame_sync_serial().unwrap() > clump.registered_after.get().unwrap());
        scene.enable_object("ClippedControl", true).unwrap();
        assert_eq!(
            socket.children().last().unwrap().ptr_value(),
            clipped.ptr_value()
        );
        check_clip(Some(1200.));
        scene.sync_camera_clip_distance(1800.);
        check_clip(Some(1800.));

        let stock_core = stock.inner::<CoreEntity>();
        world.sync_deferred_frames();
        let armature = object_armature(&actor).unwrap();
        let armature = armature.inner::<ArmatureComponent>();
        let position = actor.transform().borrow().position();
        for holder_first in [true, false] {
            let previous = core.deferred_frame_matrix_sync_serial().unwrap();
            if holder_first {
                armature.sample_bones_at(0.);
            }
            assert!(scene.set_object_position("MO002", 1., 0., 0.));
            if !holder_first {
                armature.sample_bones_at(0.);
            }
            super::super::npc_behavior::publish_pose(&actor, position, Vec3::BACK);
            scene.scene.update(0.);
            world.sync_deferred_frames();
            assert!(core.deferred_frame_matrix_sync_serial().unwrap() > previous);
            assert!(stock_core.deferred_frame_sync_serial().unwrap() > previous);
            assert_eq!(
                core.deferred_frame_sync_serial().unwrap()
                    > stock_core.deferred_frame_sync_serial().unwrap(),
                holder_first
            );
        }

        scene.enable_object("ClippedControl", false).unwrap();
        check_clip(None);
        assert!(clump.registered_after.get().is_none());
    }

    fn add_reveal_test_object(
        scene: &Pal4Scene,
        name: &str,
        marker: i32,
        hidden: i32,
        count: i32,
    ) -> ComRc<IEntity> {
        use fileformats::pal4::gob::GobPropertyI32;
        let mut entry = test_gob_entry();
        entry.name = name.into();
        entry.flags[2] = 1;
        entry.properties = [
            (GobFixedProperty::MARKER, marker),
            (GobFixedProperty::HIDE, hidden),
            (GobFixedProperty::RESEARCH_NUM, count),
        ]
        .map(|(name, value)| {
            GobProperty::GobPropertyI32(GobPropertyI32 {
                ty: 1,
                name: name.into(),
                value,
            })
        })
        .into();
        let entity = CoreEntity::create(name.into(), true);
        entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(320., 40., -80.));
        add_test_gob(
            scene,
            entity.clone(),
            entry,
            GobObjectType::GENERIC,
            Mat44::new_identity(),
        );
        entity
    }

    #[test]
    fn authored_minimap_icons_sample_pose_on_refresh_and_use_marker_admission() {
        let scene = Pal4Scene::new_empty();
        let shop = add_reveal_test_object(&scene, "shop", 2, 1, -1);
        add_reveal_test_object(&scene, "Entry", 3, 0, 1);
        add_reveal_test_object(&scene, "empty", 5, 0, 0);
        add_reveal_test_object(&scene, "ore", 1, 0, 1);
        add_reveal_test_object(&scene, "chest", 4, 0, 1);
        scene.set_object_research_enabled("shop", false);
        shop.set_visible(false);
        scene.refresh_authored_minimap_icons();

        assert_eq!(
            *scene.authored_minimap_icons.borrow(),
            BTreeMap::from([
                (b"Entry".to_vec(), ("Entry.PNG", (320., -80.))),
                (b"shop".to_vec(), ("Grocer.PNG", (320., -80.))),
            ])
        );
        shop.transform()
            .borrow_mut()
            .set_position(&Vec3::new(72., 9., 18.));
        assert_eq!(
            scene.authored_minimap_icons.borrow()[b"shop".as_slice()].1,
            (320., -80.)
        );
        scene.enable_object("Entry", false).unwrap();
        assert_eq!(
            *scene.authored_minimap_icons.borrow(),
            BTreeMap::from([(b"shop".to_vec(), ("Grocer.PNG", (72., 18.)))])
        );
        scene.enable_object("shop", false).unwrap();
        assert!(scene.authored_minimap_icons.borrow().is_empty());
    }

    #[test]
    #[ignore = "requires original PAL4 GOBs; set PAL4_ASSET_ROOT"]
    fn authored_minimap_icons_use_stock_q04_marker_objects() {
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};

        let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let bytes = vfs
            .read_to_end("/gamedata/scenedata/Q04/Q04C/GameObjs.gob")
            .unwrap();
        let gob = GobFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
        let scene = Pal4Scene::new_empty();
        for (entry, kind) in gob.entries.into_iter().zip(gob.header.object_types) {
            let name = entry.name.to_string().unwrap();
            let entity = CoreEntity::create(name, true);
            entity
                .transform()
                .borrow_mut()
                .set_position(&Vec3::from(entry.position));
            if gob_name_key(&entry.name) == b"mark2" {
                assert_eq!(kind, GobObjectType::MARKER);
                assert_eq!(entry.flags, [1, 0, 0]);
                assert!(entry.research_function.to_string().unwrap().is_empty());
                assert_eq!(
                    entry
                        .get_property(GobFixedProperty::RESEARCH_NUM)
                        .and_then(GobProperty::value_i32),
                    Some(4)
                );
                add_test_gob(&scene, entity.clone(), entry, kind, Mat44::new_identity());
                assert!(scene.gob_interaction_for_entity(&entity).is_none());
                continue;
            }
            add_test_gob(&scene, entity, entry, kind, Mat44::new_identity());
        }
        scene.refresh_authored_minimap_icons();
        let icons = scene.authored_minimap_icons.borrow();
        assert_eq!(
            icons[b"mark2".as_slice()],
            ("Grocer.PNG", (-908.5809, 1720.0416))
        );
        assert_eq!(icons[b"mark3".as_slice()].0, "Restaurant.png");
        assert_eq!(icons[b"mark5".as_slice()].0, "Forger.png");
        let id = scene.authored_minimap_hint_id(b"mark2").unwrap();
        assert_eq!(id, 1);
        let catalog = super::super::gameplay::GameplayCatalog::load(&vfs).unwrap();
        let label = catalog
            .help_categories
            .iter()
            .find(|row| row.id == id)
            .unwrap();
        assert_eq!(label.name, "游戏操作");
        assert_eq!(scene.authored_minimap_hint_id(b"Mark2"), None);
    }

    #[test]
    fn treasure_reveal_sweeps_current_objects_and_expires_independently_of_recasts() {
        let mut scene = Pal4Scene::new_empty();
        let mut session = field_skill_test_session(TREASURE_ROLE, 4);
        let chest = add_reveal_test_object(&scene, "chest", 4, 0, -1);
        add_reveal_test_object(&scene, "authored hidden", 4, 1, 1);
        add_reveal_test_object(&scene, "other marker", 1, 0, 1);
        add_reveal_test_object(&scene, "depleted chest", 4, 0, 0);
        let inactive = add_reveal_test_object(&scene, "inactive chest", 4, 0, 1);
        object_component(&inactive)
            .unwrap()
            .inner::<Pal4ObjectComponent>()
            .active
            .set(false);
        let chest_component = object_component(&chest).unwrap();
        let chest_state = chest_component.inner::<Pal4ObjectComponent>();
        let pos = Vec3::new(9000., 0., 9000.);
        let icons = |scene: &Pal4Scene| {
            scene
                .field_minimap_icons(FieldReveal::Treasure.group())
                .collect::<Vec<_>>()
        };
        scene
            .field_minimap_icons
            .entry(2)
            .or_default()
            .insert(b"chest".to_vec(), (1., 2.));

        scene.use_field_skill(&mut session, pos);
        assert_eq!(session.state().player(TREASURE_ROLE).unwrap().rage, 4);
        assert_eq!(session.reward_notice(), Some("Rage shortage"));
        assert!(icons(&scene).is_empty());
        assert!(scene.field_skill_records.is_empty());

        let cast = |scene: &mut Pal4Scene, session: &mut super::super::session::Pal4Session| {
            session.state_mut().player_mut(TREASURE_ROLE).rage = 5;
            scene.use_field_skill(session, pos);
            assert_eq!(session.state().player(TREASURE_ROLE).unwrap().rage, 0);
        };
        let tick = |scene: &mut Pal4Scene, delta| {
            scene.update_field_monsters(delta, pos, None, false, None);
        };
        cast(&mut scene, &mut session);
        assert_eq!(icons(&scene), [(320., -80.)]);
        tick(&mut scene, 5.);
        chest
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(440., 40., -80.));
        cast(&mut scene, &mut session);
        assert_eq!(icons(&scene), [(320., -80.)]);
        tick(&mut scene, 5.);
        assert_eq!(icons(&scene), [(320., -80.)]);
        // A strict overrun expires the first reveal even if the stored age rounds to 10.
        tick(&mut scene, f32::EPSILON * 2.);
        assert!(icons(&scene).is_empty());
        assert_eq!(scene.field_skill_records.len(), 1);

        cast(&mut scene, &mut session);
        assert_eq!(icons(&scene), [(440., -80.)]);
        chest_state.active.set(false);
        tick(&mut scene, 10.25);
        assert_eq!(icons(&scene), [(440., -80.)]);
        assert!(scene.field_skill_records.is_empty());
        chest_state.active.set(true);
        chest_state.research_enabled.set(false);
        cast(&mut scene, &mut session);
        assert!(icons(&scene).is_empty());
        assert_eq!(scene.field_minimap_icons(2).collect::<Vec<_>>(), [(1., 2.)]);
    }

    #[test]
    fn ore_reveal_removes_inactive_icons_on_start_and_expiry_but_preserves_skipped_rows() {
        let mut scene = Pal4Scene::new_empty();
        let mut session = field_skill_test_session(ORE_ROLE, 4);
        let ore = add_reveal_test_object(&scene, "ore", 1, 0, 1);
        let expiring = add_reveal_test_object(&scene, "expiring", 1, 0, 1);
        add_reveal_test_object(&scene, "still active", 1, 0, 1);
        add_reveal_test_object(&scene, "hidden", 1, 1, 1);
        add_reveal_test_object(&scene, "wrong marker", 4, 0, 1);
        let ore_group = FieldReveal::Ore.group();
        let treasure_group = FieldReveal::Treasure.group();
        let skipped = BTreeMap::from([
            (b"hidden".to_vec(), (1., 2.)),
            (b"wrong marker".to_vec(), (3., 4.)),
        ]);
        scene.field_minimap_icons.insert(ore_group, skipped.clone());
        scene
            .field_minimap_icons
            .entry(treasure_group)
            .or_default()
            .insert(b"ore".to_vec(), (8., 9.));

        let pos = Vec3::new(9000., 0., 9000.);
        scene.use_field_skill(&mut session, pos);
        assert_eq!(session.state().player(ORE_ROLE).unwrap().rage, 4);
        assert_eq!(session.reward_notice(), Some("Rage shortage"));
        assert_eq!(scene.field_minimap_icons[&ore_group], skipped);
        assert!(scene.field_skill_records.is_empty());

        let cast = |scene: &mut Pal4Scene, session: &mut super::super::session::Pal4Session| {
            session.state_mut().player_mut(ORE_ROLE).rage = 5;
            scene.use_field_skill(session, pos);
            assert_eq!(session.state().player(ORE_ROLE).unwrap().rage, 0);
        };
        cast(&mut scene, &mut session);
        let initial_icons = scene.field_minimap_icons[&ore_group].clone();
        assert_eq!(initial_icons.len(), 5);
        assert_eq!(initial_icons[b"ore".as_slice()], (320., -80.));
        ore.transform()
            .borrow_mut()
            .set_position(&Vec3::new(440., 40., -80.));
        cast(&mut scene, &mut session);
        assert_eq!(scene.field_minimap_icons[&ore_group], initial_icons);

        object_component(&ore)
            .unwrap()
            .inner::<Pal4ObjectComponent>()
            .active
            .set(false);
        cast(&mut scene, &mut session);
        assert!(!scene.field_minimap_icons[&ore_group].contains_key(b"ore".as_slice()));
        object_component(&expiring)
            .unwrap()
            .inner::<Pal4ObjectComponent>()
            .active
            .set(false);
        scene.update_field_monsters(10., pos, None, false, None);
        assert!(scene.field_minimap_icons[&ore_group].contains_key(b"expiring".as_slice()));
        scene.update_field_monsters(0.25, pos, None, false, None);
        assert!(scene.field_skill_records.is_empty());
        assert_eq!(scene.field_minimap_icons[&ore_group], skipped);
        assert_eq!(
            scene
                .field_minimap_icons(treasure_group)
                .collect::<Vec<_>>(),
            [(8., 9.)]
        );
    }

    #[test]
    #[ignore = "requires original PAL4 GOBs; set PAL4_ASSET_ROOT"]
    fn field_reveals_use_stock_gob_metadata() {
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};
        let root = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/scenedata/scenedata");
        for (block, name, role, group) in [
            ("q01/Q01", "item101", TREASURE_ROLE, 3),
            ("M07/9", "item201", ORE_ROLE, 2),
            ("M07/9", "item202", ORE_ROLE, 2),
            ("Q11/Q11Z", "item001", ORE_ROLE, 2),
        ] {
            let file = GobFile::read(&mut std::io::BufReader::new(
                std::fs::File::open(root.join(block).join("GameObjs.gob")).unwrap(),
            ))
            .unwrap();
            let (index, entry) = file
                .entries
                .into_iter()
                .enumerate()
                .find(|(_, entry)| gob_name_key(&entry.name) == name.as_bytes())
                .unwrap();
            let [x, y, z] = entry.position;
            let mut scene = Pal4Scene::new_empty();
            let mut session = field_skill_test_session(role, 5);
            let entity = CoreEntity::create(name.into(), true);
            entity
                .transform()
                .borrow_mut()
                .set_position(&Vec3::new(x, y, z));
            add_test_gob(
                &scene,
                entity,
                entry,
                file.header.object_types[index],
                Mat44::new_identity(),
            );
            scene.use_field_skill(&mut session, Vec3::new(0., 0., 0.));
            assert_eq!(
                scene.field_minimap_icons(group).collect::<Vec<_>>(),
                [(x, z)],
                "{block}/{name}"
            );
        }
    }

    fn field_script_effect_fixture(names: &[&str]) -> Rc<AssetLoader> {
        use super::super::object_blend::tests::eft_fixture_loader;

        let directory = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect/script");
        let mut files = mini_fs::RamFs::new();
        for name in names {
            let filename = format!("{name}.eft");
            files.touch(&filename, std::fs::read(directory.join(&filename)).unwrap());
        }
        eft_fixture_loader(
            mini_fs::MiniFs::new(false).mount("/gamedata/effect/Effect/script", files),
        )
    }

    #[test]
    fn scripted_examine_ranks_eligible_origins_and_breaks_ties_by_gob_name() {
        use fileformats::pal4::gob::GobPropertyI32;

        let scene = Pal4Scene::new_empty();
        let add = |name: &str, callback: &str, x, height_limit| {
            let entity = CoreEntity::create(callback.into(), true);
            entity
                .transform()
                .borrow_mut()
                .set_position(&Vec3::new(x, 0., 0.));
            entity.update_world_transform(&Transform::new());
            let mut entry = test_gob_entry();
            entry.name = name.into();
            entry.research_function = callback.into();
            entry.flags[2] = 1;
            entry.trigger_distance = 60.;
            if let Some(value) = height_limit {
                entry
                    .properties
                    .push(GobProperty::GobPropertyI32(GobPropertyI32 {
                        ty: 1,
                        name: GobFixedProperty::HEIGHT_LIMIT.into(),
                        value,
                    }));
            }
            let snap = *entity.world_transform().matrix();
            add_test_gob(&scene, entity.clone(), entry, GobObjectType::GENERIC, snap);
            entity
        };
        add("a", "second", 80., None);
        let first = add("Z", "first", 0., Some(0));

        let examine = |x, y| match scene.interaction_at(Vec3::new(x, y, 0.), 30.) {
            Some(SceneInteraction::GenericExamine(_, name)) => Some(name),
            None => None,
            _ => panic!("expected a scripted examine"),
        };
        assert_eq!(examine(45., 0.).as_deref(), Some("second"));
        assert_eq!(examine(40., 0.).as_deref(), Some("first"));
        scene.set_object_research_enabled("first", false);
        assert_eq!(examine(40., 0.).as_deref(), Some("second"));
        assert!(first.enabled() && first.visible());
        scene.set_object_research_enabled("first", true);
        assert_eq!(examine(45., 30.).as_deref(), Some("first"));
        assert_eq!(examine(-60., 0.).as_deref(), Some("first"));
        assert_eq!(examine(-61., 0.), None);
        assert!(matches!(
            scene.interaction_at(Vec3::new(36., 0., f32::from_bits(0x4240_0100)), 30.),
            Some(SceneInteraction::GenericExamine(_, name)) if name == "first"
        ));
        assert!(
            scene
                .interaction_at(Vec3::new(36., 0., f32::from_bits(0x4240_1000)), 30.)
                .is_none()
        );
        first.set_enabled(false);
        assert_eq!(examine(35., 0.).as_deref(), Some("second"));
    }

    #[test]
    fn generic_examine_load_and_reset_share_authored_counts() {
        use fileformats::pal4::gob::GobPropertyF32;

        for (authored, expected) in [
            (None, 1),
            (Some(2.75), 2),
            (Some(0.75), 0),
            (Some(-1.75), -1),
        ] {
            let mut entry = test_gob_entry();
            if let Some(value) = authored {
                entry
                    .properties
                    .push(GobProperty::GobPropertyF32(GobPropertyF32 {
                        ty: 2,
                        name: GobFixedProperty::RESEARCH_NUM.into(),
                        value,
                    }));
            }
            let object =
                Pal4ObjectComponent::create(entry, GobObjectType::GENERIC, Mat44::new_identity());
            let object = object.inner::<Pal4ObjectComponent>();
            for attempt in 0..2 {
                if attempt != 0 {
                    object.reset_generic_research();
                }
                for remaining in (1..=expected).rev() {
                    assert!(object.has_remaining_research());
                    assert_eq!(object.settle_generic_research(), remaining == 1);
                }
                assert_eq!(object.has_remaining_research(), expected < 0);
                assert!(!object.settle_generic_research());
                assert_eq!(object.has_remaining_research(), expected < 0);
            }
        }
    }

    #[test]
    fn scripted_examine_requires_remaining_research_after_enable() {
        use fileformats::pal4::gob::GobPropertyI32;

        for count in [0, 1, -1] {
            let scene = Pal4Scene::new_empty();
            let entity = CoreEntity::create("MO005".into(), true);
            let mut entry = test_gob_entry();
            entry.name = "MO005".into();
            entry.research_function = "examine".into();
            entry.trigger_distance = 60.;
            entry
                .properties
                .push(GobProperty::GobPropertyI32(GobPropertyI32 {
                    ty: 1,
                    name: GobFixedProperty::RESEARCH_NUM.into(),
                    value: count,
                }));
            let snap = *entity.world_transform().matrix();
            add_test_gob(&scene, entity.clone(), entry, GobObjectType::GENERIC, snap);

            assert!(scene.interaction_at(Vec3::new(0., 0., 0.), 30.).is_none());
            assert!(scene.gob_interaction_for_entity(&entity).is_none());
            scene.set_object_research_enabled("MO005", true);
            assert_eq!(
                scene.interaction_at(Vec3::new(0., 0., 0.), 30.).is_some(),
                count != 0
            );
            assert_eq!(
                scene.gob_interaction_for_entity(&entity).is_some(),
                count != 0
            );
        }
    }

    #[test]
    #[cfg(vulkan)]
    #[ignore = "requires original M03/3 GOBs and models; set PAL4_ASSET_ROOT"]
    fn stock_pickups_cold_register_after_restore_in_name_order() {
        use super::super::{
            field_order::FieldClump, object_blend::tests::Factory, scripting,
            vm_context::Pal4VmContext,
        };
        use crate::compat::rw::deferred::{RwDeferredEntityExt, RwDeferredSceneExt};
        use radiance::{
            audio::SoftwareAudioEngine, comdef::ISceneManager, radiance::UiManager,
            scene::DefaultSceneManager,
        };

        let input = Rc::new(RefCell::new(StockFieldInput));
        let factory = Rc::new(Factory::default());
        let audio = Rc::new(SoftwareAudioEngine::new_headless(44100));
        let loader = AssetLoader::new(
            factory.clone(),
            audio.clone(),
            input.clone(),
            packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None),
        );
        let mut scene = Pal4Scene::new_empty();
        scene.scene_name = "M03".into();
        scene.block_name = "3".into();
        let mut staging = Pal4SceneLoader::new(
            loader.clone(),
            input.clone(),
            "M03".into(),
            "3".into(),
            String::new(),
            None,
        );
        staging.scene = Some(scene.scene.clone());
        staging.players = Some(scene.players.clone());
        staging.game_context = Some(Pal4GameContext::create(scene.scene.clone()));
        staging.stage_gob_objects().unwrap();

        let root = scene.scene.clone();
        let entities = ["item209", "item210", "item015", "item001"]
            .map(|name| scene.get_object(name).unwrap());
        let scene = Rc::new(RefCell::new(scene));
        let mut vm = scripting::create_script_vm(Pal4VmContext::new(
            factory,
            loader,
            ComRc::<ISceneManager>::from_object(DefaultSceneManager::new()),
            Rc::new(UiManager::new_headless()),
            input,
            audio,
            Rc::new(RefCell::new(Pal4Session::new())),
            scene.clone(),
            Rc::default(),
            Rc::default(),
        ));
        let app = vm.vm_context_mut();
        app.persistent_state_mut()
            .set_scene("M03".into(), "3".into());
        // Save opposite visibility, then simulate the fresh staged visibility.
        app.enable_object("item001", false);
        app.enable_object("item209", true);
        scene.borrow().enable_object("item001", true).unwrap();
        scene.borrow().enable_object("item209", false).unwrap();
        assert!(entities.iter().all(|entity| {
            let core = entity.inner::<CoreEntity>();
            FieldClump::cold_pending(core)
                && core
                    .user_data::<FieldClump>()
                    .unwrap()
                    .registered_after
                    .get()
                    .is_none()
        }));
        // An earlier pose write keeps its place even when the name walk reaches it.
        FieldClump::mark_transform_write(entities[1].inner::<CoreEntity>());
        app.note_block_loaded("M03");
        root.inner::<CoreScene>().sync_deferred_frames();

        assert!(scene.borrow().object_active("item209"));
        assert!(!scene.borrow().object_active("item001"));
        assert!(!entities[3].visible());
        let absent = entities[3].inner::<CoreEntity>();
        assert!(!FieldClump::cold_pending(absent));
        assert!(absent.deferred_frame_sync_serial().is_none());
        assert!(
            absent
                .user_data::<FieldClump>()
                .unwrap()
                .registered_after
                .get()
                .is_none()
        );

        let [restored, already_dirty, unchanged] =
            [&entities[0], &entities[1], &entities[2]].map(|entity| {
                let core = entity.inner::<CoreEntity>();
                let serial = core.deferred_frame_sync_serial().unwrap();
                let cutoff = core
                    .user_data::<FieldClump>()
                    .unwrap()
                    .registered_after
                    .get()
                    .unwrap();
                assert!(serial > cutoff);
                serial
            });
        assert!(restored < unchanged && unchanged < already_dirty);
    }

    #[test]
    #[cfg(vulkan)]
    #[ignore = "requires original M15/1 scene and models; set PAL4_ASSET_ROOT"]
    fn stock_floats_restore_move_and_rejoin_ordered_field_with_authored_clip() {
        use super::super::{
            field_order::FieldClump, object_blend::tests::Factory, scripting,
            vm_context::Pal4VmContext,
        };
        use crate::compat::rw::deferred::{RwDeferredEntityExt, RwDeferredSceneExt};
        use radiance::{
            audio::SoftwareAudioEngine, comdef::ISceneManager, radiance::UiManager,
            scene::DefaultSceneManager,
        };

        let input = Rc::new(RefCell::new(StockFieldInput));
        let factory = Rc::new(Factory::recording_camera_clip());
        let audio = Rc::new(SoftwareAudioEngine::new_headless(44100));
        let loader = AssetLoader::new(
            factory.clone(),
            audio.clone(),
            input.clone(),
            packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None),
        );
        let staged =
            Pal4Scene::load_staged(&loader, input.clone(), "M15", "1", "", None, [false; 3])
                .unwrap();
        let root = staged.scene.clone();
        let scene = Rc::new(RefCell::new(staged));
        let mut vm = scripting::create_script_vm(Pal4VmContext::new(
            factory.clone(),
            loader,
            ComRc::<ISceneManager>::from_object(DefaultSceneManager::new()),
            Rc::new(UiManager::new_headless()),
            input,
            audio,
            Rc::new(RefCell::new(Pal4Session::new())),
            scene.clone(),
            Rc::default(),
            Rc::default(),
        ));
        let [moving, inactive, clipped] = ["JPuzzleA03", "JPuzzleA01", "trans07"]
            .map(|name| scene.borrow().get_object(name).unwrap());
        let core = moving.inner::<CoreEntity>();
        let clump = core.user_data::<FieldClump>().unwrap();
        assert!(FieldClump::cold_pending(core));
        let clipped_core = clipped.inner::<CoreEntity>();
        let clipped_clump = clipped_core.user_data::<FieldClump>().unwrap();
        assert!(FieldClump::cold_pending(clipped_core));

        let app = vm.vm_context_mut();
        app.persistent_state_mut()
            .set_scene("M15".into(), "1".into());
        let initial = moving.transform().borrow().position();
        let restored = Vec3::new(initial.x + 12., initial.y + 3., initial.z - 7.);
        moving.transform().borrow_mut().set_position(&restored);
        app.persist_object_motion(&moving);
        moving.transform().borrow_mut().set_position(&initial);
        app.enable_object("JPuzzleA01", false);
        scene.borrow().enable_object("JPuzzleA01", true).unwrap();
        scene.borrow().enable_object("JPuzzleA03", false).unwrap();
        app.note_block_loaded("M15");
        root.inner::<CoreScene>().sync_deferred_frames();

        let initial_serial = core.deferred_frame_sync_serial().unwrap();
        assert!(initial_serial > clump.registered_after.get().unwrap());
        assert!(moving.visible() && scene.borrow().object_active("JPuzzleA03"));
        assert!(Vec3::sub(&moving.transform().borrow().position(), &restored).norm2() < 1e-6);
        assert!(!inactive.visible() && !scene.borrow().object_active("JPuzzleA01"));
        assert!(
            inactive
                .inner::<CoreEntity>()
                .user_data::<FieldClump>()
                .unwrap()
                .registered_after
                .get()
                .is_none()
        );
        assert!(
            clipped_core.deferred_frame_sync_serial().unwrap()
                > clipped_clump.registered_after.get().unwrap()
        );
        root.load();
        let check_clip =
            |distance| assert!(count_camera_clip_draws(&clipped, &factory, distance) > 0);
        check_clip(Some(1200.));
        scene.borrow().sync_camera_clip_distance(1800.);
        check_clip(Some(1800.));
        scene.borrow().enable_object("trans07", false).unwrap();
        check_clip(None);
        assert!(clipped_clump.registered_after.get().is_none());
        scene.borrow().enable_object("trans07", true).unwrap();
        check_clip(Some(1800.));
        assert!(clipped_clump.registered_after.get().is_some());

        assert!(vm.vm_context_mut().touch_object_motion("JPuzzleA03"));
        assert!((0..12).any(|_| {
            vm.tick_world_gobs(0.125, 0.125, 0.125, false);
            Vec3::sub(&moving.transform().borrow().position(), &restored).norm2() > 1e-6
        }));
        root.inner::<CoreScene>().sync_deferred_frames();
        let moved_serial = core.deferred_frame_sync_serial().unwrap();
        assert!(moved_serial > initial_serial);

        let pose = *moving.transform().borrow().matrix();
        vm.vm_context_mut().enable_object("JPuzzleA03", false);
        assert!(clump.registered_after.get().is_none() && !moving.visible());
        vm.vm_context_mut().enable_object("JPuzzleA03", true);
        assert_eq!(clump.registered_after.get(), Some(moved_serial));
        for i in 0..4 {
            assert_eq!(moving.transform().borrow().matrix()[i], pose[i]);
        }
        root.inner::<CoreScene>().sync_deferred_frames();
        assert!(core.deferred_frame_sync_serial().unwrap() > moved_serial);
    }

    #[test]
    #[cfg(vulkan)]
    #[ignore = "requires Vulkan and original clipped FLOAT models; set PAL4_ASSET_ROOT"]
    fn stock_clipped_float_models_support_ordered_field_draws() {
        use super::super::{field_order::FieldClump, object_blend::tests::Factory};
        use crate::compat::rw::deferred::{RwDeferredEntityExt, RwDeferredSceneExt};
        use radiance::{
            audio::SoftwareAudioEngine,
            components::mesh::StaticMeshComponent,
            rendering::{ComponentFactory, HeadlessSceneRenderer},
        };

        fn supported(entity: &ComRc<IEntity>, factory: &dyn ComponentFactory) -> bool {
            entity
                .get_component(IStaticMeshComponent::uuid())
                .is_none_or(|mesh| {
                    mesh.inner::<StaticMeshComponent>()
                        .get_geometries()
                        .iter()
                        .all(|geometry| factory.supports_color_override(&geometry.material))
                })
                && entity
                    .children()
                    .iter()
                    .all(|child| supported(child, factory))
        }

        let renderer = HeadlessSceneRenderer::try_new(32, 32).unwrap();
        let vulkan = renderer.factory();
        let loader = AssetLoader::new(
            Rc::new(Factory::recording_camera_clip()),
            Rc::new(SoftwareAudioEngine::new_headless(44100)),
            Rc::new(RefCell::new(StockFieldInput)),
            packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None),
        );
        for (world, block, expected) in [
            ("M14", "3", 12),
            ("M15", "1", 1),
            ("M15", "2", 5),
            ("M17", "4", 1),
        ] {
            let scene = Pal4Scene::new_empty();
            let core = scene.scene.inner::<CoreScene>();
            let gob = loader.load_gob(world, block).unwrap();
            let mut entities = Vec::new();
            for (entry, &kind) in gob.entries.iter().zip(&gob.header.object_types) {
                if kind != GobObjectType::FLOAT
                    || entry
                        .get_property(GobFixedProperty::CLIP)
                        .and_then(GobProperty::value_i32)
                        != Some(1)
                {
                    continue;
                }
                let name = entry.name.to_string().unwrap();
                let (entity, _) = loader
                    .load_object_model(
                        &name,
                        &entry.folder.to_string().unwrap(),
                        &entry.file_name.to_string().unwrap(),
                        &entry.file_name2.to_string().unwrap(),
                        false,
                    )
                    .unwrap();
                add_test_gob(
                    &scene,
                    entity.clone(),
                    entry.clone(),
                    kind,
                    Mat44::new_identity(),
                );
                FieldClump::stage_cold(core, &entity);
                entities.push(entity);
            }
            assert_eq!(entities.len(), expected, "{world}/{block}");
            scene.scene.load();
            scene.finish_cold_field_clumps();
            core.sync_deferred_frames();
            for entity in entities {
                let core = entity.inner::<CoreEntity>();
                let cutoff = core
                    .user_data::<FieldClump>()
                    .and_then(|clump| clump.registered_after.get());
                assert!(
                    cutoff.is_some()
                        && core.deferred_frame_sync_serial() > cutoff
                        && supported(&entity, vulkan.as_ref()),
                    "{world}/{block} {}",
                    entity.name()
                );
            }
        }
    }

    #[test]
    #[cfg(vulkan)]
    #[ignore = "requires original M10/1 and M17/1 GOBs and models; set PAL4_ASSET_ROOT"]
    fn stock_obstacle_field_registration_follows_mesh_admission() {
        use super::super::{
            field_order::FieldClump, object_blend::tests::Factory, scripting,
            vm_context::Pal4VmContext,
        };
        use crate::compat::rw::deferred::{RwDeferredEntityExt, RwDeferredSceneExt};
        use crate::scripting::angelscript::{ScriptFunction, ScriptModule};
        use radiance::{
            audio::SoftwareAudioEngine, comdef::ISceneManager, radiance::UiManager,
            scene::DefaultSceneManager,
        };

        let input = Rc::new(RefCell::new(StockFieldInput));
        let factory = Rc::new(Factory::default());
        let audio = Rc::new(SoftwareAudioEngine::new_headless(44100));
        let loader = AssetLoader::new(
            factory.clone(),
            audio.clone(),
            input.clone(),
            packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None),
        );
        let stage = |world: &str, block: &str| {
            let mut scene = Pal4Scene::new_empty();
            scene.scene_name = world.into();
            scene.block_name = block.into();
            let mut staging = Pal4SceneLoader::new(
                loader.clone(),
                input.clone(),
                world.into(),
                block.into(),
                String::new(),
                None,
            );
            staging.scene = Some(scene.scene.clone());
            staging.players = Some(scene.players.clone());
            staging.game_context = Some(Pal4GameContext::create(scene.scene.clone()));
            staging.stage_gob_objects().unwrap();
            scene.world_gobs = staging.world_gobs;
            scene.finish_cold_field_clumps();
            scene
        };
        let clump = |entity: &ComRc<IEntity>| {
            entity
                .inner::<CoreEntity>()
                .user_data::<FieldClump>()
                .unwrap()
        };
        let mut m10 = stage("M10", "1");
        m10.module = Some(Rc::new(RefCell::new(ScriptModule::test_module(vec![
            ScriptFunction::test_function("func7001", vec![13, 0, 0, 0, 0, 0]),
        ]))));
        m10.scene.load();
        m10.scene.inner::<CoreScene>().sync_deferred_frames();
        let finite = m10.get_object("wine001").unwrap();
        let cutoff = clump(&finite).registered_after.get().unwrap();
        assert!(finite.visible());
        assert!(
            finite
                .inner::<CoreEntity>()
                .deferred_frame_sync_serial()
                .unwrap()
                > cutoff
        );
        let scene = Rc::new(RefCell::new(m10));
        let mut vm = scripting::create_script_vm(Pal4VmContext::new(
            factory,
            loader.clone(),
            ComRc::<ISceneManager>::from_object(DefaultSceneManager::new()),
            Rc::new(UiManager::new_headless()),
            input.clone(),
            audio,
            Rc::new(RefCell::new(Pal4Session::new())),
            scene.clone(),
            Rc::default(),
            Rc::default(),
        ));
        let bindings = scripting::create_context();
        let touch = bindings
            .functions()
            .iter()
            .find(|f| f.name == "giGOMTouch")
            .unwrap();
        let arg = vm.push_object("wine001".to_owned()) as u32;
        vm.stack_push(arg);
        (touch.func)(&touch.name, &mut vm);
        assert!(vm.scene_script_key_reserved("M10", "func7001"));
        assert!(!vm.touch_named_gob("wine001"));
        let physical = scene.borrow().get_object("wine002").unwrap();
        let targeted = || scene.borrow().gob_interaction_for_entity(&physical);
        assert!(targeted().is_none());
        vm.vm_context_mut().enable_object("wine002", false);
        scene.borrow().set_object_research_enabled("wine002", true);
        assert!(targeted().is_none());
        vm.vm_context_mut().enable_object("wine002", true);
        let action = targeted().unwrap();
        assert!(matches!(
            action,
            SceneInteraction::TasklessObstacleExamine(_)
        ));
        // Reservation suppresses dispatch, but physical touch still exhausts the obstacle.
        assert!(vm.execute_field_interaction(action).is_none());
        assert!(physical.visible());
        assert!(targeted().is_none());
        assert!(!vm.touch_named_gob("wine002"));
        assert!(vm.execute_script_tick(0.1));
        assert!((0..4).any(|_| !vm.execute_script_tick(0.1)));
        assert!(!vm.scene_script_key_reserved("M10", "func7001"));
        scene.borrow_mut().module = Some(Rc::new(RefCell::new(ScriptModule::test_module(vec![]))));
        vm.vm_context_mut().enable_object("wine003", false);
        assert!(vm.touch_named_gob("wine003"));
        assert!(!vm.touch_named_gob("wine003"));
        assert_eq!(vm.vm_context().research_fades.len(), 2);
        assert!(vm.touch_named_gob("wine004")); // Failed callback creation still fades.
        assert!(!vm.touch_named_gob("wine004"));
        assert_eq!(vm.vm_context().research_fades.len(), 3);
        vm.vm_context_mut().tick_research_fades(1.);
        assert!(scene.borrow().object_active("wine001") && finite.visible());
        assert_eq!(clump(&finite).registered_after.get(), Some(cutoff));
        vm.vm_context_mut().tick_research_fades(0.001);
        assert!(!scene.borrow().object_active("wine001") && !finite.visible());
        assert_eq!(clump(&finite).registered_after.get(), None);

        let app = vm.vm_context_mut();
        let wine_key = app.reward_key(&finite);
        app.persist_model_activation(&finite);
        assert_eq!(app.persistent_state().model_activation(&wine_key), None);
        let blended = scene.borrow().get_object("wine005").unwrap();
        let blended_key = app.reward_key(&blended);
        let done = app.blend_object("wine005", 1., true).unwrap();
        app.tick_object_blends(1.01);
        assert!(done.get() && !scene.borrow().object_active("wine005"));
        assert_eq!(app.persistent_state().model_activation(&blended_key), None);

        app.persistent_state_mut()
            .set_model_activation(wine_key.clone(), false);
        *scene.borrow_mut() = stage("M10", "1");
        app.restore_model_activations();
        let restored = scene.borrow().get_object("wine001").unwrap();
        assert!(scene.borrow().object_active("wine001") && restored.visible());
        assert!(clump(&restored).registered_after.get().is_some());
        assert!(
            object_component(&restored)
                .unwrap()
                .inner::<Pal4ObjectComponent>()
                .has_remaining_research()
        );
        app.persist_model_activation(&restored);
        assert_eq!(
            app.persistent_state().model_activation(&wine_key),
            Some(false)
        );

        let m17 = stage("M17", "1");
        let launcher = m17.get_object("cookie01_1").unwrap();
        let hidden = m17.enable_object("cookie01_2", true).unwrap();
        assert!(m17.object_active("cookie01_2") && !hidden.visible());
        assert_eq!(clump(&hidden).registered_after.get(), None);

        let visible = m17.get_object("cookie02_1").unwrap();
        let world = m17.scene.inner::<CoreScene>();
        world.sync_deferred_frames();
        let entity = visible.inner::<CoreEntity>();
        let before = entity.deferred_frame_sync_serial().unwrap();
        let visible_clump = clump(&visible);
        assert!(visible.visible() && before > visible_clump.registered_after.get().unwrap());
        m17.enable_object("cookie02_1", false).unwrap();
        assert_eq!(visible_clump.registered_after.get(), None);
        m17.enable_object("cookie02_1", true).unwrap();
        assert_eq!(visible_clump.registered_after.get(), Some(before));
        world.sync_deferred_frames();
        let before_relaunch = entity.deferred_frame_sync_serial().unwrap();
        assert!(before_relaunch > before);

        let component = object_component(&launcher).unwrap();
        let state = component
            .inner::<Pal4ObjectComponent>()
            .obstacle
            .as_ref()
            .unwrap();
        let rng = Pal4CrtRandom::new();
        m17.enable_object("cookie01_2", false).unwrap();
        {
            let mut state = state.borrow_mut();
            state.launch_eff.clear();
            state.sample_launch_interval(&rng);
        }
        m17.advance_obstacle_launch(&loader, &launcher, state, 60., &rng);
        assert!(m17.object_active("cookie01_2") && !hidden.visible());
        assert_eq!(clump(&hidden).registered_after.get(), None);
        {
            // Use an already registered, non-disappearing clump as the visible launch control.
            let mut state = state.borrow_mut();
            state.launch_name = "cookie02_1".into();
            state.sample_launch_interval(&rng);
        }
        m17.advance_obstacle_launch(&loader, &launcher, state, 60., &rng);
        assert_eq!(visible_clump.registered_after.get(), Some(before_relaunch));
        world.sync_deferred_frames();
        assert!(entity.deferred_frame_sync_serial().unwrap() > before_relaunch);

        *scene.borrow_mut() = m17;
        scene.borrow().enable_object("cookie01_1", false).unwrap();
        let projectile_component = object_component(&hidden).unwrap();
        let projectile_motion = projectile_component
            .inner::<Pal4ObjectComponent>()
            .obstacle
            .as_ref()
            .unwrap();
        for dt in [0., 0.4, 0.] {
            vm.tick_world_gobs(dt, dt, dt, false);
            assert!(projectile_motion.borrow().running());
            assert!(vm.vm_context().research_fades.is_empty());
        }
        vm.tick_world_gobs(0., 0., 0., false);
        assert!(!projectile_motion.borrow().running());
        assert_eq!(vm.vm_context().research_fades.len(), 1);
        vm.vm_context_mut().tick_research_fades(1.);
        assert!(scene.borrow().object_active("cookie01_2") && !hidden.visible());
        assert_eq!(clump(&hidden).registered_after.get(), None);
        vm.vm_context_mut().tick_research_fades(0.001);
        assert!(!scene.borrow().object_active("cookie01_2") && !hidden.enabled());
        assert_eq!(clump(&hidden).registered_after.get(), None);

        scene.borrow().enable_object("cookie01_1", true).unwrap();
        {
            let mut state = state.borrow_mut();
            state.launch_name = "cookie01_2".into();
            state.sample_launch_interval(&rng);
        }
        scene
            .borrow()
            .advance_obstacle_launch(&loader, &launcher, state, 60., &rng);
        assert!(scene.borrow().object_active("cookie01_2") && !hidden.visible());
        assert!(projectile_motion.borrow().running());
        assert!(vm.vm_context().research_fades.is_empty());
    }

    #[test]
    #[ignore = "requires original M08 GOBs; set PAL4_ASSET_ROOT"]
    fn stock_effect_activation_query_does_not_require_a_renderer() {
        use super::super::platforms::tests::UnrenderedFactory;
        use radiance::audio::SoftwareAudioEngine;

        let data = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let vfs = mini_fs::MiniFs::new(false).mount(
            "/gamedata/scenedata",
            mini_fs::LocalFs::new(&data.join("gamedata/scenedata/scenedata")),
        );
        let input = Rc::new(RefCell::new(StockFieldInput));
        let loader = AssetLoader::new(
            Rc::new(UnrenderedFactory(false)),
            Rc::new(SoftwareAudioEngine::new_headless(44100)),
            input.clone(),
            vfs,
        );
        let scene = Pal4Scene::new_empty();
        let mut staging =
            Pal4SceneLoader::new(loader, input, "M08".into(), "2".into(), String::new(), None);
        staging.scene = Some(scene.scene.clone());
        staging.stage_gob_objects().unwrap();

        let name = "candlelight01_ctrl";
        let effect_only = scene.enable_object(name, true).unwrap();
        effect_only.set_visible(false);
        assert!(scene.object_active(name));
        assert!(scene.enable_object(name, false).is_some());
        assert!(!scene.object_active(name));
        assert!(!scene.object_active("missing"));
    }

    #[test]
    #[ignore = "requires original M14 GOBs; set PAL4_ASSET_ROOT"]
    fn stock_sound_activation_query_uses_the_logical_gob_name() {
        use super::super::platforms::tests::UnrenderedFactory;
        use radiance::audio::SoftwareAudioEngine;

        let data = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let vfs = mini_fs::MiniFs::new(false).mount(
            "/gamedata/scenedata",
            mini_fs::LocalFs::new(&data.join("gamedata/scenedata/scenedata")),
        );
        let input = Rc::new(RefCell::new(StockFieldInput));
        let loader = AssetLoader::new(
            Rc::new(UnrenderedFactory(false)),
            Rc::new(SoftwareAudioEngine::new_headless(44100)),
            input.clone(),
            vfs,
        );
        let gob = loader.load_gob("M14", "1").unwrap();
        let name = gob
            .entries
            .iter()
            .zip(gob.header.object_types)
            .find(|(entry, kind)| {
                *kind == GobObjectType::SOUND
                    && entry.active != 0
                    && entry.sound_name().is_some_and(|name| name == "WB013")
            })
            .unwrap()
            .0
            .name
            .to_string()
            .unwrap();
        let mut scene = Pal4Scene::new_empty();
        let mut staging =
            Pal4SceneLoader::new(loader, input, "M14".into(), "1".into(), String::new(), None);
        staging.scene = Some(scene.scene.clone());
        staging.players = Some(scene.players.clone());
        staging.game_context = Some(Pal4GameContext::create(scene.scene.clone()));
        staging.stage_gob_objects().unwrap();
        scene.world_gobs = staging.world_gobs;

        assert!(scene.get_object(&name).is_none());
        assert!(scene.object_active(&name));
        scene.set_sound_gob_active(&name, false);
        assert!(!scene.object_active(&name));
        scene.set_sound_gob_active(&name, true);
        assert!(scene.object_active(&name));
        assert!(!scene.object_active("WB013"));
    }

    #[test]
    #[ignore = "requires original PAL4 GOBs; set PAL4_ASSET_ROOT"]
    fn original_generic_examine_settles_stock_objects() {
        use super::super::{object_blend::tests::Factory, scripting, vm_context::Pal4VmContext};
        use crate::scripting::angelscript::{ScriptFunction, ScriptModule};
        use common::store_ext::StoreExt2;
        use fileformats::{
            binrw::BinRead,
            pal4::gob::{GobFile, GobPropertyF32, GobPropertyI32},
        };
        use radiance::{
            audio::SoftwareAudioEngine,
            comdef::{ISceneManager, IStaticMeshComponent},
            components::mesh::StaticMeshComponent,
            radiance::UiManager,
            scene::DefaultSceneManager,
        };

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let vfs = packfs::init_virtual_fs(&root, None);
        let factory = Rc::new(Factory::recording_camera_clip());
        let input = Rc::new(RefCell::new(StockFieldInput));
        let audio = Rc::new(SoftwareAudioEngine::new_headless(44100));
        let loader = AssetLoader::new(factory.clone(), audio.clone(), input.clone(), vfs);
        let vfs = loader.vfs_rc();
        let scene = Rc::new(RefCell::new(Pal4Scene::new_empty()));
        let mut vm = scripting::create_script_vm(Pal4VmContext::new(
            factory.clone(),
            loader.clone(),
            ComRc::<ISceneManager>::from_object(DefaultSceneManager::new()),
            Rc::new(UiManager::new_headless()),
            input,
            audio,
            Rc::new(RefCell::new(Pal4Session::new())),
            scene.clone(),
            Rc::default(),
            Rc::default(),
        ));
        let bindings = scripting::create_context();
        let toggle = bindings
            .functions()
            .iter()
            .find(|f| f.name == "giGameObjectSetResearch")
            .unwrap();
        let touch = bindings
            .functions()
            .iter()
            .find(|f| f.name == "giGOMTouch")
            .unwrap();
        let reset = bindings
            .functions()
            .iter()
            .find(|f| f.name == "giGOBReset")
            .unwrap();

        let mut current_area = "";
        for (area, block, name, expected) in [
            ("Q01", "N01", "MO002", "func2002"),
            ("Q01", "N01", "MO003", "func2002"),
            ("Q03", "Q03S", "MO005", "func2003"),
        ] {
            let path = format!("/gamedata/scenedata/{area}/{block}/GameObjs.gob");
            let gob =
                GobFile::read(&mut std::io::Cursor::new(vfs.read_to_end(&path).unwrap())).unwrap();
            let (index, entry) = gob
                .entries
                .into_iter()
                .enumerate()
                .find(|(_, e)| e.name.to_string().unwrap() == name)
                .unwrap();
            let kind = gob.header.object_types[index];
            assert_eq!(kind, GobObjectType::GENERIC);
            if area != current_area {
                let mut field = Pal4Scene::new_empty();
                field.scene_name = area.into();
                field.block_name = block.into();
                field.module = Some(Rc::new(RefCell::new(ScriptModule::test_module(vec![
                    ScriptFunction::test_function(expected, vec![13, 0, 0, 0, 0, 0]),
                ]))));
                *scene.borrow_mut() = field;
                current_area = area;
            }
            let entity = CoreEntity::create(name.into(), true);
            let origin = Vec3::from(entry.position);
            entity.transform().borrow_mut().set_position(&origin);
            entity.update_world_transform(&Transform::new());
            add_test_gob(
                &scene.borrow(),
                entity.clone(),
                entry,
                kind,
                *entity.world_transform().matrix(),
            );
            let examine = || scene.borrow().interaction_at(origin, 30.);
            assert!(
                examine().is_none(),
                "{name} was enabled before the script toggle"
            );
            for value in [1i32, 0x100, 1] {
                let arg = vm.push_object(name.to_owned()) as u32;
                vm.stack_push(value);
                vm.stack_push(arg);
                (toggle.func)(&toggle.name, &mut vm);
                if value as u8 != 0 {
                    assert!(
                        matches!(examine(), Some(SceneInteraction::GenericExamine(_, f)) if f == expected)
                    );
                } else {
                    assert!(examine().is_none());
                }
                assert!(scene.borrow().object_active(name));
                assert!(entity.enabled() && entity.visible());
            }
            if name == "MO003" {
                assert!(!vm.touch_named_gob(name));
                assert!(examine().is_some(), "duplicate must not spend the use");
                assert!(vm.execute_script_tick(0.1));
                assert!((0..4).any(|_| !vm.execute_script_tick(0.1)));
            }
            assert!(vm.execute_field_interaction(examine().unwrap()).is_none());
            assert!(examine().is_none());
            assert!(!vm.touch_named_gob(name));
        }

        let path = "/gamedata/scenedata/M06/1A/GameObjs.gob";
        let gob = GobFile::read(&mut std::io::Cursor::new(vfs.read_to_end(path).unwrap())).unwrap();
        let (temp_index, temp_entry) = gob
            .entries
            .iter()
            .enumerate()
            .find(|(_, e)| e.name.to_string().unwrap() == "temp0")
            .unwrap();
        assert_eq!(gob.header.object_types[temp_index], GobObjectType::GENERIC);
        assert!(
            temp_entry
                .get_property(GobFixedProperty::AUTO_DISAPPEAR)
                .is_none()
        );
        assert!(
            temp_entry
                .get_property(GobFixedProperty::RESEARCH_NUM)
                .is_none()
        );
        assert!(temp_entry.get_property(GobFixedProperty::STORE).is_none());
        assert!(
            temp_entry
                .get_property(GobFixedProperty::HEIGHT_LIMIT)
                .is_none()
        );
        assert!(temp_entry.get_property(GobFixedProperty::CLIP).is_none());
        assert!(temp_entry.research_function.to_string().unwrap().is_empty());
        let temp_entry = temp_entry.clone();
        let entry = gob
            .entries
            .into_iter()
            .find(|e| e.name.to_string().unwrap() == "light01_f")
            .unwrap();
        assert_eq!(
            entry
                .get_property(GobFixedProperty::CLIP)
                .and_then(GobProperty::value_i32),
            Some(0),
        );
        let mut field = Pal4Scene::new_empty();
        field.scene_name = "M06".into();
        field.block_name = "1A".into();
        let light = loader
            .load_object(
                "light01_f",
                &entry.folder.to_string().unwrap(),
                &entry.file_name.to_string().unwrap(),
            )
            .unwrap();
        add_test_gob(
            &field,
            light.clone(),
            entry.clone(),
            GobObjectType::GENERIC,
            Mat44::new_identity(),
        );
        field.scene.load();
        *scene.borrow_mut() = field;
        fn meshes(entity: &ComRc<IEntity>, result: &mut Vec<ComRc<IStaticMeshComponent>>) {
            if let Some(component) = entity.get_component(IStaticMeshComponent::uuid()) {
                let mesh = component.query_interface::<IStaticMeshComponent>().unwrap();
                if mesh
                    .inner::<StaticMeshComponent>()
                    .get_geometries()
                    .iter()
                    .any(|geometry| !geometry.indices.is_empty())
                {
                    result.push(mesh);
                }
            }
            for child in entity.children() {
                meshes(&child, result);
            }
        }
        fn check_shared_clip(entity: &ComRc<IEntity>, factory: &Factory, expected: Option<f32>) {
            if let Some(rendering) = entity.get_rendering_component() {
                for handle in rendering.render_objects() {
                    assert_eq!(
                        factory
                            .shared_camera_clip(handle)
                            .map(|(_, distance)| distance),
                        expected,
                    );
                }
            }
            for child in entity.children() {
                check_shared_clip(&child, factory, expected);
            }
        }
        let mut light_meshes = vec![];
        meshes(&light, &mut light_meshes);
        assert!(!light_meshes.is_empty(), "expected the stock GOB model");
        check_shared_clip(&light, &factory, None);
        scene
            .borrow()
            .set_object_research_enabled("light01_f", false);
        // No module is installed: the failed callback still spends the use.
        assert!(vm.touch_named_gob("light01_f"));
        assert!(!vm.touch_named_gob("light01_f"));
        let key = vm.vm_context().reward_key(&light);
        for (dt, channel) in [(0.25, 191), (0.25, 128), (0.50, 0), (0., 0)] {
            // A disabled scene entity can still have an active GOB registration.
            if dt == 0.50 {
                light.set_enabled(false);
            }
            vm.vm_context_mut().tick_research_fades(dt);
            assert!(
                light_meshes.iter().all(|mesh| {
                    mesh.inner::<StaticMeshComponent>().color_override() == Some([channel; 4])
                }),
                "stock light model did not receive RGBA byte {channel}"
            );
            assert!(scene.borrow().object_active("light01_f") && light.visible());
            light.set_enabled(true);
            if channel == 128 {
                let arg = vm.push_object("light01_f".to_owned()) as u32;
                vm.stack_push(arg);
                (reset.func)(&reset.name, &mut vm);
                let component = object_component(&light).unwrap();
                let component = component.inner::<Pal4ObjectComponent>();
                assert!(component.has_remaining_research());
                assert!(!component.research_enabled.get());
                assert!(scene.borrow().object_active("light01_f"));
                vm.vm_context_mut().enable_object("light01_f", false);
                vm.vm_context_mut().enable_object("light01_f", true);
            }
        }
        let app = vm.vm_context_mut();
        assert!(scene.borrow().object_active("light01_f"));
        app.persist_model_activation(&light);
        assert_eq!(app.persistent_state().model_activation(&key), Some(true));
        app.tick_research_fades(0.001);
        assert!(!scene.borrow().object_active("light01_f"));
        assert!(!light.enabled() && !light.visible());
        assert_eq!(app.persistent_state().model_activation(&key), Some(false));
        assert!(
            object_component(&light)
                .unwrap()
                .inner::<Pal4ObjectComponent>()
                .has_remaining_research()
        );
        app.enable_object("light01_f", true);
        app.tick_research_fades(1.);
        assert!(scene.borrow().object_active("light01_f"));
        assert!(
            light_meshes.iter().all(|mesh| {
                mesh.inner::<StaticMeshComponent>().color_override() == Some([0; 4])
            })
        );
        assert!(vm.touch_named_gob("light01_f"));
        let app = vm.vm_context_mut();
        app.tick_research_fades(0.5);
        app.enable_object("light01_f", false);
        app.tick_research_fades(0.25);
        assert!(app.research_fades.is_empty());
        app.enable_object("light01_f", true);
        app.tick_research_fades(1.);
        assert!(scene.borrow().object_active("light01_f"));
        assert!(light_meshes.iter().all(|mesh| {
            mesh.inner::<StaticMeshComponent>().color_override() == Some([128; 4])
        }));
        assert!(!vm.touch_named_gob("light01_f"));
        let app = vm.vm_context_mut();
        app.enable_object("light01_f", false);
        let mut fresh = Pal4Scene::new_empty();
        fresh.scene_name = "M06".into();
        fresh.block_name = "1A".into();
        let light = CoreEntity::create("light01_f".into(), true);
        add_test_gob(
            &fresh,
            light.clone(),
            entry,
            GobObjectType::GENERIC,
            Mat44::new_identity(),
        );
        *scene.borrow_mut() = fresh;
        app.restore_model_activations();
        assert!(!scene.borrow().object_active("light01_f"));
        let component = object_component(&light).unwrap();
        let component = component.inner::<Pal4ObjectComponent>();
        assert!(component.has_remaining_research());
        assert!(component.research_enabled.get());
        let arg = vm.push_object("light01_f".to_owned()) as u32;
        vm.stack_push(arg);
        (touch.func)(&touch.name, &mut vm);
        assert!(
            !component.has_remaining_research(),
            "named touch bypasses activation"
        );
        assert!(vm.vm_context().research_fades.is_empty());

        for (name, authored, fades) in [
            ("temp0", None, true),
            ("no_fade", Some(0.75), false),
            ("negative_fade", Some(-1.75), true),
        ] {
            let mut entry = temp_entry.clone();
            entry.name = name.into();
            let entity = if name == "temp0" {
                loader
                    .load_object(
                        name,
                        &entry.folder.to_string().unwrap(),
                        &entry.file_name.to_string().unwrap(),
                    )
                    .unwrap()
            } else {
                CoreEntity::create(name.into(), true)
            };
            if let Some(value) = authored {
                for property in [GobFixedProperty::AUTO_DISAPPEAR, GobFixedProperty::STORE] {
                    entry
                        .properties
                        .push(GobProperty::GobPropertyF32(GobPropertyF32 {
                            ty: 2,
                            name: property.into(),
                            value,
                        }));
                }
            }
            add_test_gob(
                &scene.borrow(),
                entity.clone(),
                entry.clone(),
                GobObjectType::GENERIC,
                Mat44::new_identity(),
            );
            assert!(scene.borrow().object_active(name));
            let mut temp_meshes = vec![];
            if name == "temp0" {
                assert!(scene.borrow().enable_object(name, true).is_some());
                scene.borrow().scene.load();
                meshes(&entity, &mut temp_meshes);
                assert!(!temp_meshes.is_empty());
                for mesh in &temp_meshes {
                    let mesh = mesh.inner::<StaticMeshComponent>();
                    assert_eq!(
                        mesh.camera_clip_distance(),
                        Some(1200.),
                        "sphere {:?}; materials {:?}",
                        mesh.model_sphere().map(|sphere| sphere.center),
                        mesh.get_geometries()
                            .iter()
                            .map(|geometry| {
                                (geometry.material.program(), geometry.material.params().tint)
                            })
                            .collect::<Vec<_>>(),
                    );
                }
                check_shared_clip(&entity, &factory, Some(1200.));
                let origin = entity.world_transform().position();
                let edge = Vec3::new(origin.x, origin.y + 79., origin.z);
                assert!(scene.borrow().interaction_at(edge, 79.).is_none());
                assert!(matches!(
                    scene.borrow().interaction_at(origin, 79.),
                    Some(SceneInteraction::GenericExamine(ref selected, _))
                        if selected.name() == name
                ));
            }
            assert!(vm.touch_named_gob(name));
            assert!(!vm.touch_named_gob(name));
            let app = vm.vm_context_mut();
            if name == "temp0" {
                app.tick_research_fades(0.5);
                scene.borrow().sync_camera_clip_distance(1800.);
                check_shared_clip(&entity, &factory, Some(1800.));
                assert!(temp_meshes.iter().all(|mesh| {
                    mesh.inner::<StaticMeshComponent>().color_override() == Some([128; 4])
                }));
                app.enable_object(name, false);
                check_shared_clip(&entity, &factory, None);
                app.enable_object(name, true);
                check_shared_clip(&entity, &factory, Some(1800.));
                assert!(temp_meshes.iter().all(|mesh| {
                    mesh.inner::<StaticMeshComponent>().color_override() == Some([255; 4])
                }));
                app.tick_research_fades(0.5);
            } else {
                app.tick_research_fades(1.);
            }
            assert!(scene.borrow().object_active(name));
            app.tick_research_fades(0.001);
            assert_eq!(scene.borrow().object_active(name), !fades);
            check_shared_clip(&entity, &factory, None);
            app.persist_model_activation(&entity);
            let key = app.reward_key(&entity);
            assert_eq!(
                app.persistent_state().model_activation(&key),
                fades.then_some(false)
            );

            let mut fresh = Pal4Scene::new_empty();
            fresh.scene_name = "M06".into();
            fresh.block_name = "1A".into();
            let entity = CoreEntity::create(name.into(), true);
            add_test_gob(
                &fresh,
                entity.clone(),
                entry,
                GobObjectType::GENERIC,
                Mat44::new_identity(),
            );
            *scene.borrow_mut() = fresh;
            app.restore_model_activations();
            assert_eq!(scene.borrow().object_active(name), !fades);
            let component = object_component(&entity).unwrap();
            assert!(
                component
                    .inner::<Pal4ObjectComponent>()
                    .has_remaining_research()
            );
        }

        for (name, count) in [("finite", 1), ("unlimited", -1)] {
            let entity = CoreEntity::create(name.into(), true);
            let mut entry = test_gob_entry();
            entry.name = name.into();
            entry.flags[2] = 1;
            entry.properties = [
                (GobFixedProperty::RESEARCH_NUM, count),
                (GobFixedProperty::MARKER, 2),
            ]
            .into_iter()
            .map(|(name, value)| {
                GobProperty::GobPropertyI32(GobPropertyI32 {
                    ty: 1,
                    name: name.into(),
                    value,
                })
            })
            .collect();
            add_test_gob(
                &scene.borrow(),
                entity.clone(),
                entry,
                GobObjectType::GENERIC,
                Mat44::new_identity(),
            );
            scene.borrow().refresh_authored_minimap_icons();
            assert!(
                scene
                    .borrow()
                    .authored_minimap_icons()
                    .contains_key(name.as_bytes())
            );
            let action = scene.borrow().gob_interaction_for_entity(&entity).unwrap();
            assert!(vm.execute_field_interaction(action).is_none());
            assert_eq!(
                scene
                    .borrow()
                    .authored_minimap_icons()
                    .contains_key(name.as_bytes()),
                count < 0
            );
            assert_eq!(vm.touch_named_gob(name), count < 0);
            if count > 0 {
                assert!(scene.borrow_mut().reset_object(name));
                assert!(
                    !scene
                        .borrow()
                        .authored_minimap_icons()
                        .contains_key(name.as_bytes())
                );
                scene.borrow().refresh_authored_minimap_icons();
                assert!(
                    scene
                        .borrow()
                        .authored_minimap_icons()
                        .contains_key(name.as_bytes())
                );
                assert!(vm.touch_named_gob(name));
                assert!(!vm.touch_named_gob(name));
            }
        }
    }

    #[test]
    #[ignore = "requires original PAL4 gameplay database; set PAL4_ASSET_ROOT"]
    fn script_object_visibility_toggles_the_named_sound_gob() {
        use super::super::{
            platforms::tests::UnrenderedFactory, scripting, vm_context::Pal4VmContext,
        };
        use radiance::{
            application::Platform, audio::SoftwareAudioEngine, comdef::ISceneManager,
            input::CoreInputEngine, radiance::UiManager, scene::DefaultSceneManager,
        };

        let mut platform = Platform::new();
        let factory = Rc::new(UnrenderedFactory(false));
        let input = CoreInputEngine::new(&mut platform);
        let audio = Rc::new(SoftwareAudioEngine::new_headless(44100));
        let loader = AssetLoader::new(
            factory.clone(),
            audio.clone(),
            input.clone(),
            packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None),
        );
        let mut field = Pal4Scene::new_empty();
        let [target, neighbor] = ["sound004", "sound005"].map(|name| {
            let entity = CoreEntity::create("sound:fixture".into(), false);
            let sound = AudioSourceComponent::create_scheduled(
                entity.clone(),
                audio.clone(),
                None,
                Codec::Wav,
                AudioNodeConfig::default(),
                |_, _, _| None,
            );
            field.world_gobs.insert(
                (name.as_bytes().to_vec(), 0),
                WorldGob::Sound(entity.clone(), sound),
            );
            entity
        });
        let mut vm = scripting::create_script_vm(Pal4VmContext::new(
            factory,
            loader,
            ComRc::<ISceneManager>::from_object(DefaultSceneManager::new()),
            Rc::new(UiManager::new(&mut platform)),
            input,
            audio,
            Rc::new(RefCell::new(Pal4Session::new())),
            Rc::new(RefCell::new(field)),
            Rc::default(),
            Rc::default(),
        ));
        let bindings = scripting::create_context();
        let toggle = bindings
            .functions()
            .iter()
            .find(|f| f.name == "giSetObjectVisible")
            .unwrap();
        assert!(target.enabled() && neighbor.enabled());
        for active in [false, true] {
            let name = vm.push_object("sound004".to_owned()) as u32;
            vm.stack_push(i32::from(active));
            vm.stack_push(name);
            (toggle.func)(&toggle.name, &mut vm);
            assert_eq!(target.enabled(), active);
            assert!(neighbor.enabled());
        }
    }

    #[test]
    fn physical_npc_talk_claims_before_gob_and_respects_talk_enabled() {
        use fileformats::pal4::gob::GobPropertyI32;

        let mut scene = Pal4Scene::new_empty();
        let npc = CoreEntity::create("npc".into(), true);
        npc.add_tag(TAG_NPC);
        scene.scene.add_entity(npc.clone());
        scene.npc_talk.insert(
            "npc".into(),
            NpcTalk {
                function: "talk".into(),
                enabled: true,
                radius: 100.,
            },
        );
        let gob = CoreEntity::create("examine".into(), true);
        let mut entry = test_gob_entry();
        entry.research_function = "examine".into();
        entry.flags[2] = 1;
        entry.trigger_distance = 60.;
        entry
            .properties
            .push(GobProperty::GobPropertyI32(GobPropertyI32 {
                ty: 1,
                name: GobFixedProperty::HEIGHT_LIMIT.into(),
                value: 0,
            }));
        let snap = *gob.world_transform().matrix();
        add_test_gob(&scene, gob, entry, GobObjectType::GENERIC, snap);

        assert!(matches!(
            scene.interaction_at(Vec3::new(0., 0., 10.), 30.),
            Some(SceneInteraction::Script(name)) if name == "talk"
        ));
        scene.npc_talk.get_mut("npc").unwrap().function.clear();
        assert!(matches!(
            scene.interaction_at(Vec3::new(0., 0., 10.), 30.),
            Some(SceneInteraction::NpcWithoutCallback)
        ));
        assert!(matches!(
            scene.interaction_at(Vec3::new(0., 101., 10.), 30.),
            Some(SceneInteraction::GenericExamine(_, name)) if name == "examine"
        ));
        npc.set_visible(false);
        assert!(matches!(
            scene.interaction_at(Vec3::new(0., 0., 10.), 30.),
            Some(SceneInteraction::GenericExamine(_, name)) if name == "examine"
        ));
        npc.set_visible(true);
        scene.npc_talk.get_mut("npc").unwrap().enabled = false;
        assert!(matches!(
            scene.interaction_at(Vec3::new(0., 0., 10.), 30.),
            Some(SceneInteraction::GenericExamine(_, name)) if name == "examine"
        ));
    }

    #[test]
    fn physical_npc_talk_distance_ties_use_native_name_bytes() {
        let mut scene = Pal4Scene::new_empty();
        for (name, callback, x) in [
            ("\u{4e2d}", "first_inserted", -10.),
            ("\u{56fd}", "first_in_gbk", 10.),
        ] {
            let npc = CoreEntity::create(name.into(), true);
            npc.add_tag(TAG_NPC);
            npc.transform()
                .borrow_mut()
                .set_position(&Vec3::new(x, 0., 0.));
            npc.update_world_transform(&Transform::new());
            scene.scene.add_entity(npc);
            scene.npc_talk.insert(
                name.into(),
                NpcTalk {
                    function: callback.into(),
                    enabled: true,
                    radius: 100.,
                },
            );
        }
        assert!(matches!(
            scene.interaction_at(Vec3::new_zeros(), 30.),
            Some(SceneInteraction::Script(name)) if name == "first_in_gbk"
        ));
        assert!(matches!(
            scene.interaction_at(Vec3::new(-1., 0., 0.), 30.),
            Some(SceneInteraction::Script(name)) if name == "first_inserted"
        ));
    }

    #[test]
    #[cfg(target_os = "windows")]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_m06_empty_npc_talk_claims_without_dispatching_a_script() {
        use super::super::platforms::tests::UnrenderedFactory;
        use radiance::{application::Platform, audio::SoftwareAudioEngine, input::CoreInputEngine};

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let mut platform = Platform::new();
        let input = CoreInputEngine::new(&mut platform);
        let loader = AssetLoader::new(
            Rc::new(UnrenderedFactory(false)),
            Rc::new(SoftwareAudioEngine::new_headless(44100)),
            input.clone(),
            packfs::init_virtual_fs(&root, None),
        );
        let scene = Pal4Scene::load(&loader, input, "M06", "4", "4", None).unwrap();
        let npc = scene
            .scene
            .find_entity_by_tag_and_name(TAG_NPC, "MN001")
            .unwrap();
        let origin = npc.world_transform().position();
        for offset in [0., 60.] {
            let position = Vec3::add(&origin, &Vec3::new(0., offset, 0.));
            assert!(matches!(
                scene.interaction_at(position, 30.),
                Some(SceneInteraction::NpcWithoutCallback)
            ));
        }
        assert!(
            scene
                .nearest_npc_talk(Vec3::add(&origin, &Vec3::new(0., 61., 0.)))
                .is_none()
        );
    }

    #[test]
    #[cfg(target_os = "windows")]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_m10_npc_talk_uses_authored_3d_radius() {
        use super::super::platforms::tests::UnrenderedFactory;
        use radiance::{application::Platform, audio::SoftwareAudioEngine, input::CoreInputEngine};

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let mut platform = Platform::new();
        let input = CoreInputEngine::new(&mut platform);
        let loader = AssetLoader::new(
            Rc::new(UnrenderedFactory(false)),
            Rc::new(SoftwareAudioEngine::new_headless(44100)),
            input.clone(),
            packfs::init_virtual_fs(&root, None),
        );
        let scene = Pal4Scene::load(&loader, input, "M10", "1", "1", None).unwrap();
        let npc = scene.scene.find_entity_by_tag(TAG_NPC).unwrap();
        assert_eq!(npc.name(), "MN001");
        let origin = npc.world_transform().position();
        for offset in [75., 100.] {
            assert!(matches!(
                scene.interaction_at(Vec3::add(&origin, &Vec3::new(0., 0., offset)), 30.),
                Some(SceneInteraction::Script(name)) if name == "func2002"
            ));
        }
        for offset in [Vec3::new(0., 101., 0.), Vec3::new(0., 0., 101.)] {
            assert!(
                scene
                    .nearest_npc_talk(Vec3::add(&origin, &offset))
                    .is_none()
            );
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_m10_overlapping_examine_callbacks_select_the_nearer_origin() {
        use super::super::platforms::tests::UnrenderedFactory;
        use crate::loaders::dff::{DffLoaderConfig, create_entity_from_dff_model};
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};
        use radiance::rendering::ComponentFactory;

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let vfs = packfs::init_virtual_fs(&root, None);
        let bytes = vfs
            .read_to_end("/gamedata/scenedata/M10/1/GameObjs.gob")
            .unwrap();
        let gob = GobFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
        let factory: Rc<dyn ComponentFactory> = Rc::new(UnrenderedFactory(false));
        let mut config = DffLoaderConfig::new(&crate::loaders::Pal4TextureResolver);
        config.ignore_root_frame_translation = true;
        let scene = Pal4Scene::new_empty();
        let legacy = CollisionWorldComponent::create();
        let legacy = legacy.inner::<CollisionWorldComponent>();
        let origins = ["mario001", "mario002"].map(|name| {
            let (index, entry) = gob
                .entries
                .iter()
                .enumerate()
                .find(|(_, entry)| entry.name.to_string().unwrap() == name)
                .unwrap();
            let path = format!(
                "/{}{}.dff",
                entry.folder.to_string().unwrap(),
                entry.file_name.to_string().unwrap()
            )
            .replace('\\', "/");
            let entity =
                create_entity_from_dff_model(&factory, &vfs, path, name.into(), true, &config)
                    .unwrap();
            let scale = entry
                .get_common_property(GobCommonProperties::Scale)
                .and_then(GobProperty::value_f32)
                .unwrap_or(1.);
            entity
                .transform()
                .borrow_mut()
                .scale_local(&Vec3::new(scale, scale, scale))
                .rotate_axis_angle_local(&Vec3::BACK, entry.rotation[2].to_radians())
                .rotate_axis_angle_local(&Vec3::UP, entry.rotation[1].to_radians())
                .rotate_axis_angle_local(&Vec3::EAST, entry.rotation[0].to_radians())
                .set_position(&Vec3::from(entry.position));
            entity.update_world_transform(&Transform::new());
            let transform = *entity.world_transform().matrix();
            add_test_gob(
                &scene,
                entity.clone(),
                entry.clone(),
                gob.header.object_types[index],
                transform,
            );
            assert!(radiance::components::collision::entity_world_xz_aabb(&entity).is_some());
            legacy.attach_proximity_trigger(
                &entity,
                0,
                entry.research_function.to_string().unwrap(),
                entry.trigger_distance,
            );
            entity.world_transform().position()
        });
        let overlap = Vec3::new(187.1315, 17.731007, -1002.5602);
        for (origin, expected) in origins.iter().zip([37.929203, 37.476669]) {
            let distance = gob_interaction_distance(origin.x - overlap.x, origin.z - overlap.z);
            assert!((distance - expected).abs() < 0.001, "distance {distance}");
        }
        let nearer_first = Vec3::lerp(&origins[0], &origins[1], 0.4);
        assert!(scene.interaction_at(overlap, 30.).is_none());
        scene.set_object_research_enabled("mario001", true);
        scene.set_object_research_enabled("mario002", true);
        for (position, expected) in [(nearer_first, "mario001"), (overlap, "mario002")] {
            assert!(
                origins
                    .iter()
                    .all(|origin| { (origin.x - position.x).hypot(origin.z - position.z) < 60. })
            );
            assert!(matches!(
                scene.interaction_at(position, 30.),
                Some(SceneInteraction::TasklessObstacleExamine(entity)) if entity.name() == expected
            ));
        }
        scene.set_object_research_enabled("mario002", false);
        assert!(matches!(
            scene.interaction_at(overlap, 30.),
            Some(SceneInteraction::TasklessObstacleExamine(entity)) if entity.name() == "mario001"
        ));
        let old_winner = legacy.nearest_proximity_trigger(&overlap).unwrap();
        assert_eq!(
            old_winner.inner::<TriggerVolumeComponent>().tag(),
            "func7006"
        );
    }

    #[test]
    #[ignore = "requires original M17 GameObjs.gob and H_167/H_168; set PAL4_ASSET_ROOT"]
    fn stock_cookie_launcher_waits_for_its_own_launch_effect() {
        for block in [1, 3] {
            check_cookie_launcher_warning(block);
        }
    }

    #[test]
    #[cfg(target_os = "windows")]
    #[ignore = "requires original M17 GameObjs.gob and H_167/H_168; set PAL4_ASSET_ROOT"]
    fn stock_m17_sibling_effect_lifecycle_matches_retail() {
        use super::super::{
            platforms::tests::UnrenderedFactory, scripting::create_script_vm,
            vm_context::Pal4VmContext,
        };
        use radiance::{
            application::Platform, audio::SoftwareAudioEngine, comdef::ISceneManager,
            input::CoreInputEngine, radiance::UiManager, scene::DefaultSceneManager,
        };

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let mut platform = Platform::new();
        let input = CoreInputEngine::new(&mut platform);
        let ui = Rc::new(UiManager::new(&mut platform));
        let factory = Rc::new(UnrenderedFactory(false));
        let audio = Rc::new(SoftwareAudioEngine::new_headless(44100));
        let loader = AssetLoader::new(
            factory.clone(),
            audio.clone(),
            input.clone(),
            packfs::init_virtual_fs(&root, None),
        );
        let random = loader.crt_random();

        // Two warning starts and two trail retirements; trails start twenty scans after warnings.
        let block1 = [
            ([31, 82], [63, 114]),
            ([36, 92], [68, 124]),
            ([31, 82], [63, 114]),
            ([41, 102], [76, 137]),
            ([31, 82], [63, 114]),
            ([31, 82], [63, 114]),
            ([36, 92], [68, 124]),
            ([31, 82], [63, 114]),
            ([20, 60], [60, 100]),
            ([20, 60], [55, 95]),
            ([26, 72], [61, 107]),
        ];
        let block3 = [
            ([26, 72], [58, 104]),
            ([20, 60], [52, 92]),
            ([26, 72], [58, 104]),
            ([26, 72], [58, 104]),
            ([26, 72], [58, 104]),
            ([20, 60], [53, 93]),
            ([26, 72], [58, 104]),
            ([15, 50], [48, 83]),
            ([26, 72], [57, 103]),
        ];
        // Leader poses sampled from the controlled two-dump replay.
        let contact1 = [
            (47, [56.754974, 18.9674, 1571.7114]),
            (48, [56.754974, 18.9674, 1671.7114]),
            (49, [56.754974, 18.9674, 1771.7114]),
            (93, [-168.71565, 18.9674, 1577.5605]),
            (94, [-168.71565, 18.9674, 1677.5605]),
            (95, [-168.71565, 18.9674, 1777.5605]),
        ];
        let contact3 = [
            (47, [-177.65201, 492.0891, 850.9122]),
            (48, [-204.99591, 486.27823, 925.86914]),
            (49, [-232.33981, 480.46738, 1000.8261]),
            (93, [-341.9916, 489.5291, 793.49396]),
            (94, [-369.3355, 483.71823, 868.4509]),
            (95, [-396.6794, 477.90738, 943.4079]),
        ];
        for (block, expected, contact, approach, first_hit) in [
            (
                "1",
                &block1[..],
                contact1,
                [575.2776, 18.9674, 1564.4862],
                47,
            ),
            (
                "3",
                &block3[..],
                contact3,
                [-153.8613, 488.72113, 775.3713],
                46,
            ),
        ] {
            random.set_seed_override(Some(31));
            let mut scene = Pal4Scene::load_staged(
                &loader,
                input.clone(),
                "M17",
                block,
                block,
                None,
                [false; 3],
            )
            .unwrap();
            scene
                .world_gobs
                .retain(|(name, _), _| name.starts_with(b"cookie") || name == b"ctrlr");
            assert_eq!(scene.world_gobs.len(), expected.len() * 2 + 1);
            let leader = scene.get_player(0);
            // Match the native contact adapter's height and selected projectile radius.
            scene.player_interaction_diameters[0] = 20.;
            let projectile = scene
                .get_object(&format!("cookie{:02}_2", expected.len()))
                .unwrap();
            object_component(&projectile)
                .unwrap()
                .inner::<Pal4ObjectComponent>()
                .obstacle
                .as_ref()
                .unwrap()
                .borrow_mut()
                .touch_radius = 10.;
            let tags: Vec<_> = (1..=expected.len())
                .map(|index| {
                    let owner = scene.get_object(&format!("cookie{index:02}_1")).unwrap();
                    let projectile = scene.get_object(&format!("cookie{index:02}_2")).unwrap();
                    (
                        format!("obstacle-launch:{:p}", owner.ptr_value()),
                        Pal4Scene::obstacle_task_effect_tag(&projectile),
                    )
                })
                .collect();
            let scene = Rc::new(RefCell::new(scene));
            let session = Rc::new(RefCell::new(Pal4Session::new()));
            let mut vm = create_script_vm(Pal4VmContext::new(
                factory.clone(),
                loader.clone(),
                ComRc::<ISceneManager>::from_object(DefaultSceneManager::new()),
                ui.clone(),
                input.clone(),
                audio.clone(),
                session.clone(),
                scene.clone(),
                Rc::default(),
                Rc::default(),
            ));
            vm.vm_context_mut().lock_player(false);
            {
                let mut session = session.borrow_mut();
                let stats = session.state_mut().player_mut(0);
                stats.hp = 100;
                stats.max_hp = 100;
            }
            let mut observed = vec![[Vec::new(), Vec::new(), Vec::new()]; tags.len()];
            let mut previous = vec![[false; 2]; tags.len()];
            let mut trail_roots = BTreeMap::new();
            let mut hits = Vec::new();
            let mut hp = 100;
            let mut active_status = false;
            let mut status_expirations = Vec::new();
            for scan in 1..=140 {
                let [x, y, z] = contact
                    .iter()
                    .find_map(|&(tick, pos)| (scan == tick).then_some(pos))
                    .unwrap_or(if scan <= 2 * tags.len() {
                        [100000.; 3]
                    } else {
                        approach
                    });
                leader.set_position(x, y, z);
                vm.tick_world_gobs(0.1, 0.1, 0.1, false);
                let new_hp = session.borrow().state().player(0).unwrap().hp;
                if new_hp != hp {
                    hits.push((scan, new_hp));
                    hp = new_hp;
                }
                let new_status = vm.vm_context().obstacle_damage.dot_active();
                if active_status && !new_status {
                    status_expirations.push(scan);
                }
                active_status = new_status;
                if let Some(group) = scene.borrow().field_effects.borrow().as_ref() {
                    let effects = group.player.borrow();
                    for (i, (warning, trail)) in tags.iter().enumerate() {
                        for (kind, tag) in [warning, trail].into_iter().enumerate() {
                            let root = effects
                                .test_root_registrations()
                                .find_map(|(id, name)| (name == Some(tag.as_str())).then_some(id));
                            if let Some(id) = root
                                && !previous[i][kind]
                                && observed[i][kind].len() < 2
                            {
                                observed[i][kind].push(scan);
                                if kind == 1 {
                                    assert!(trail_roots.insert(id, i).is_none());
                                }
                            }
                            previous[i][kind] = root.is_some();
                        }
                    }
                }
                scene.borrow().tick_field_effects(0.1, &mut |_| {});
                if let Some(group) = scene.borrow().field_effects.borrow().as_ref() {
                    let effects = group.player.borrow();
                    trail_roots.retain(|id, owner| {
                        let alive = effects
                            .test_root_registrations()
                            .any(|(root, _)| root == *id);
                        if !alive {
                            observed[*owner][2].push(scan);
                        }
                        alive
                    });
                }
            }
            for (i, (observed, (warnings, retirements))) in
                observed.iter().zip(expected).enumerate()
            {
                let trails = warnings.map(|scan| scan + 20);
                assert_eq!(
                    [&observed[0][..], &observed[1][..], &observed[2][..]],
                    [&warnings[..], &trails[..], &retirements[..]],
                    "M17/{block} cookie{:02}",
                    i + 1,
                );
            }
            assert_eq!(hits, [(first_hit, 94), (93, 88)], "M17/{block}");
            assert_eq!(status_expirations, [first_hit + 9, 102], "M17/{block}");
        }
    }

    #[test]
    #[cfg(target_os = "windows")]
    #[ignore = "requires retail PAL4 assets in PAL4_ASSET_ROOT"]
    fn stock_m17_full_scene_ctrlr_and_all_sibling_contacts() {
        use super::super::{
            platforms::tests::UnrenderedFactory, scripting::create_script_vm,
            vm_context::Pal4VmContext,
        };
        use radiance::{
            application::Platform, audio::SoftwareAudioEngine, comdef::ISceneManager,
            input::CoreInputEngine, radiance::UiManager, scene::DefaultSceneManager,
        };

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let mut platform = Platform::new();
        let input = CoreInputEngine::new(&mut platform);
        let ui = Rc::new(UiManager::new(&mut platform));
        let factory = Rc::new(UnrenderedFactory(false));
        let audio = Rc::new(SoftwareAudioEngine::new_headless(44100));
        let loader = AssetLoader::new(
            factory.clone(),
            audio.clone(),
            input.clone(),
            packfs::init_virtual_fs(&root, None),
        );
        let random = loader.crt_random();
        for (block, pair_count) in [("1", 11usize), ("3", 9usize)] {
            random.set_seed_override(Some(31));
            let mut scene = Pal4Scene::load_staged(
                &loader,
                input.clone(),
                "M17",
                block,
                block,
                None,
                [false; 3],
            )
            .unwrap();
            scene.player_interaction_diameters[0] = 20.;
            let leader = scene.get_player(0);
            let launchers: Vec<_> = (1..=pair_count)
                .map(|index| {
                    let entity = scene.get_object(&format!("cookie{index:02}_1")).unwrap();
                    let start = entity.transform().borrow().position();
                    (entity, [start.x, start.y, start.z])
                })
                .collect();
            let projectiles: Vec<_> = (1..=pair_count)
                .map(|index| scene.get_object(&format!("cookie{index:02}_2")).unwrap())
                .collect();
            let scene = Rc::new(RefCell::new(scene));
            let session = Rc::new(RefCell::new(Pal4Session::new()));
            let mut vm = create_script_vm(Pal4VmContext::new(
                factory.clone(),
                loader.clone(),
                ComRc::<ISceneManager>::from_object(DefaultSceneManager::new()),
                ui.clone(),
                input.clone(),
                audio.clone(),
                session.clone(),
                scene.clone(),
                Rc::default(),
                Rc::default(),
            ));
            vm.vm_context_mut().lock_player(false);
            {
                let mut session = session.borrow_mut();
                let stats = session.state_mut().player_mut(0);
                stats.hp = 1000;
                stats.max_hp = 1000;
            }
            let mut launcher_moved = vec![false; pair_count];
            let mut projectile_hit = vec![false; pair_count];
            for _scan in 1..=500 {
                // Target the first active, unhit sibling projectile once cooldown is clear.
                let mut target_index = None;
                if !vm.vm_context().obstacle_damage.dot_active() {
                    for (index, projectile) in projectiles.iter().enumerate() {
                        if projectile_hit[index] {
                            continue;
                        }
                        let active = object_component(projectile)
                            .and_then(|c| {
                                c.inner::<Pal4ObjectComponent>()
                                    .obstacle
                                    .as_ref()
                                    .map(|o| o.borrow().running())
                            })
                            .unwrap_or(false);
                        if active {
                            target_index = Some(index);
                            break;
                        }
                    }
                }
                let delta = if let Some(index) = target_index {
                    let pos = projectiles[index].transform().borrow().position();
                    leader.set_position(pos.x, pos.y, pos.z);
                    0.01
                } else {
                    leader.set_position(100000., 100000., 100000.);
                    0.1
                };
                let hp_before = session.borrow().state().player(0).unwrap().hp;
                vm.tick_world_gobs(delta, delta, delta, false);
                let hp_after = session.borrow().state().player(0).unwrap().hp;
                if let Some(index) = target_index
                    && hp_after < hp_before
                {
                    projectile_hit[index] = true;
                }
                for (index, (launcher, start)) in launchers.iter().enumerate() {
                    let pos = launcher.transform().borrow().position();
                    if [pos.x, pos.y, pos.z] != *start {
                        launcher_moved[index] = true;
                    }
                }
                scene.borrow().tick_field_effects(delta, &mut |_| {});
                if launcher_moved.iter().all(|&m| m) && projectile_hit.iter().all(|&h| h) {
                    break;
                }
            }
            assert!(
                launcher_moved.iter().all(|&m| m),
                "M17/{block}: every launcher must move under natural ctrlr admission: {launcher_moved:?}"
            );
            assert!(
                projectile_hit.iter().all(|&h| h),
                "M17/{block}: every sibling projectile must deal contact damage: {projectile_hit:?}"
            );
        }
    }

    fn check_cookie_launcher_warning(block: u8) {
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let vfs = packfs::init_virtual_fs(&root, None);
        let gob = GobFile::read(&mut std::io::Cursor::new(
            vfs.read_to_end(&format!("/gamedata/scenedata/M17/{block}/GameObjs.gob"))
                .unwrap(),
        ))
        .unwrap();
        let loader = field_script_effect_fixture(&["H_167", "H_168"]);
        let scene = Pal4Scene::new_empty();
        let rng = Pal4CrtRandom::new();
        rng.set_seed_override(Some(1));
        let make_launcher = |name: &str| {
            let entry = gob
                .entries
                .iter()
                .find(|e| e.name.to_string().unwrap() == name)
                .unwrap();
            let state = ObjectObstacle::from_entry(entry, GobObjectType::OBSTACLE).unwrap();
            state.borrow_mut().sample_launch_interval(&rng);
            (CoreEntity::create(name.into(), true), state)
        };
        let (owner, state) = make_launcher("cookie01_1");
        let (other, other_state) = make_launcher("cookie02_1");
        let projectile_name = "cookie01_2";
        let projectile = CoreEntity::create(projectile_name.into(), true);
        let projectile_entry = gob
            .entries
            .iter()
            .find(|e| e.name.to_string().unwrap() == projectile_name)
            .unwrap();
        let projectile_component = Pal4ObjectComponent::create(
            projectile_entry.clone(),
            GobObjectType::OBSTACLE,
            Mat44::new_identity(),
        );
        projectile.add_tag(TAG_OBJECT);
        projectile.add_component(
            IPal4ObjectComponent::uuid(),
            projectile_component
                .query_interface::<IComponent>()
                .unwrap(),
        );
        scene.scene.add_entity(projectile.clone());
        scene.enable_object(projectile_name, false).unwrap();
        assert!(!scene.object_active(projectile_name));
        let position = Vec3::new(40., 20., -17.);
        owner.transform().borrow_mut().set_position(&position);
        owner.update_world_transform(&Transform::new());

        scene.advance_obstacle_launch(&loader, &owner, &state, 10.0, &rng);
        let group = scene.field_effects.borrow().as_ref().unwrap().clone();
        let tag = format!("obstacle-launch:{:p}", owner.ptr_value());
        assert!(group.player.borrow().has_tag(&tag));
        let assert_warning_frame = || {
            let frame = group.player.borrow().tag_root_frame(&tag).unwrap();
            let mut expected = owner.world_transform();
            expected.translate_local(&Vec3::new(0., 1., 1.));
            assert_eq!(frame.floats(), expected.matrix().floats(), "M17/{block}");
        };
        assert_warning_frame();
        let release_position = Vec3::add(&position, &Vec3::new(0., 0., 32.));
        owner
            .transform()
            .borrow_mut()
            .set_position(&release_position);
        owner.update_world_transform(&Transform::new());
        scene.tick_field_effects(1. / 30., &mut |_| {});
        assert_warning_frame();
        scene.advance_obstacle_launch(&loader, &owner, &state, 10.0, &rng);
        assert!(!projectile.enabled());
        for _ in 0..600 {
            if !group.player.borrow().has_tag(&tag) {
                break;
            }
            scene.tick_field_effects(1. / 30., &mut |_| {});
        }
        assert!(!group.player.borrow().has_tag(&tag));
        assert!(
            !projectile.enabled(),
            "retirement is observed on the next GOB tick"
        );

        scene.advance_obstacle_launch(&loader, &other, &other_state, 10.0, &rng);
        let other_tag = format!("obstacle-launch:{:p}", other.ptr_value());
        assert!(group.player.borrow().has_tag(&other_tag));
        scene.advance_obstacle_launch(&loader, &owner, &state, 1. / 30., &rng);
        assert!(projectile.enabled());
        assert!(scene.object_active(projectile_name));
        assert!(!projectile.visible());
        let motion = projectile_component
            .inner::<Pal4ObjectComponent>()
            .obstacle
            .as_ref()
            .unwrap();
        assert!(motion.borrow().running());
        let launched_at = projectile.transform().borrow().position();
        assert_eq!(
            (launched_at.x, launched_at.y, launched_at.z),
            (release_position.x, release_position.y, release_position.z)
        );

        let task_tag = Pal4Scene::obstacle_task_effect_tag(&projectile);
        let advance = |dt| {
            scene.advance_obstacle_tasks(&loader, &projectile, &mut motion.borrow_mut(), dt, &rng);
        };
        assert!(!group.player.borrow().has_tag(&task_tag));
        advance(0.);
        assert!(group.player.borrow().has_tag(&task_tag));
        assert!(group.player.borrow().effect_root_frame("H_168").is_some());
        let assert_task_frame = || {
            let expected = super::super::world_effect::gob_effect_frame(&projectile);
            assert_eq!(
                group
                    .player
                    .borrow()
                    .tag_root_frame(&task_tag)
                    .unwrap()
                    .floats(),
                expected.floats()
            );
            expected
        };
        let initial = assert_task_frame();
        scene.tick_field_effects(0.1, &mut |_| {});
        advance(0.2);
        let before_finish = assert_task_frame();
        assert_ne!(before_finish.floats(), initial.floats());
        scene.tick_field_effects(0.1, &mut |_| {});
        advance(0.2);
        assert!(!group.player.borrow().has_tag(&task_tag));
        assert_eq!(
            group
                .player
                .borrow()
                .effect_root_frame("H_168")
                .unwrap()
                .floats(),
            before_finish.floats()
        );
        assert_ne!(
            super::super::world_effect::gob_effect_frame(&projectile).floats(),
            before_finish.floats()
        );

        motion.borrow_mut().relaunch(&projectile, &rng);
        advance(0.);
        assert!(group.player.borrow().has_tag(&task_tag));
        scene.enable_object(projectile_name, false).unwrap();
        assert!(!group.player.borrow().has_tag(&task_tag));
        assert!(group.player.borrow().has_tag(&other_tag));
        drop(group);
        assert!(!loader.released_effect_roots.borrow_mut().take("H_167"));
        drop(scene);
        assert!(loader.released_effect_roots.borrow_mut().take("H_167"));
        assert!(!loader.released_effect_roots.borrow_mut().take("H_167"));
    }

    #[test]
    #[ignore = "requires extracted original H_190.eft; set PAL4_ASSET_ROOT"]
    fn immediate_actor_effect_snapshots_unpublished_script_position() {
        let loader = field_script_effect_fixture(&["H_190"]);
        let scene = Pal4Scene::new_empty();
        let actor = scene.get_player(0);
        actor.set_position(1., 2., 3.);
        actor.update_world_transform(&Transform::new());
        actor.set_position(30., 40., 50.);
        assert_eq!(actor.world_transform().position().x, 1.);

        scene.play_script_effect_at_actor(&loader, "H_190", 2, &actor);
        actor.set_position(60., 70., 80.);
        actor.update_world_transform(&Transform::new());
        let effects = scene.field_effects.borrow().as_ref().unwrap().clone();
        let root = effects.player.borrow().effect_root_frame("H_190").unwrap();
        let pos = Vec3::crossed_mat(&Vec3::new_zeros(), &root);
        assert_eq!([pos.x, pos.y, pos.z], [30., 40., 50.]);
    }

    #[test]
    #[ignore = "requires extracted original H_190.eft; set PAL4_ASSET_ROOT"]
    fn field_object_script_effect_snapshots_position_and_drains_only_its_owner() {
        let loader = field_script_effect_fixture(&["H_190"]);
        let scene = Pal4Scene::new_empty();
        let first = CoreEntity::create("first".into(), true);
        let other = CoreEntity::create("other".into(), true);
        for owner in [&first, &other] {
            add_test_object(&scene, owner.clone(), Mat44::new_identity());
        }
        scene.play_script_effect_with_object(&loader, "H_190", -1, "missing");
        assert!(scene.field_effects.borrow().is_none());
        first.set_position(1., 2., 3.);
        first.update_world_transform(&Transform::new());
        first.set_position(30., 40., 50.);
        scene.play_script_effect_with_object(&loader, "H_190", -1, "first");
        scene.play_script_effect_with_object(&loader, "H_190", -1, "other");
        first.set_position(60., 70., 80.);
        first.update_world_transform(&Transform::new());

        let effects = scene.field_effects.borrow().as_ref().unwrap().clone();
        let first_tag = Pal4Scene::object_script_effect_tag(&first);
        let other_tag = Pal4Scene::object_script_effect_tag(&other);
        let root_position = |tag| {
            let frame = effects.player.borrow().tag_root_frame(tag).unwrap();
            let pos = Vec3::crossed_mat(&Vec3::new_zeros(), &frame);
            [pos.x, pos.y, pos.z]
        };
        assert_eq!(root_position(&first_tag), [30., 40., 50.]);
        scene.play_script_effect_with_object(&loader, "H_190", -1, "first");
        assert_eq!(root_position(&first_tag), [60., 70., 80.]);
        assert_eq!(effects.player.borrow().tag_root_frames(&first_tag).len(), 1);
        assert_eq!(effects.player.borrow().active_count(), 3);
        scene.stop_script_effect_with_object("first");
        assert!(!effects.player.borrow().has_tag(&first_tag));
        assert!(effects.player.borrow().has_tag(&other_tag));
        assert_eq!(effects.player.borrow().active_count(), 3);
    }

    #[test]
    #[ignore = "requires extracted original EFT and HEF assets; set PAL4_ASSET_ROOT"]
    fn field_object_script_effect_falls_back_when_hef_registration_fails() {
        use crate::{
            loaders::dff::PAL4_EFT_HOOK_MODEL_TAG,
            openpal4::object_blend::tests::eft_fixture_loader,
        };

        let directory = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect/script");
        let eft = std::fs::read(directory.join("H_190.eft")).unwrap();
        for hef in [
            Vec::new(),
            std::fs::read(directory.join("ZL-21.hef")).unwrap(),
            std::fs::read(directory.join("DG-01.hef")).unwrap(),
        ] {
            let mut files = mini_fs::RamFs::new();
            files.touch("H_190.eft", eft.clone());
            files.touch("H_190.hef", hef);
            let loader = eft_fixture_loader(
                mini_fs::MiniFs::new(false).mount("/gamedata/effect/Effect/script", files),
            );
            let scene = Pal4Scene::new_empty();
            let owner = CoreEntity::create("owner".into(), true);
            owner.add_tag(PAL4_EFT_HOOK_MODEL_TAG);
            for name in ["hook_effect", "hook_blade_a", "hook_blade_b"] {
                owner.attach(CoreEntity::create(name.into(), true));
            }
            let tag = Pal4Scene::object_script_effect_tag(&owner);
            add_test_object(&scene, owner, Mat44::new_identity());
            scene.play_script_effect_with_object(&loader, "H_190", -1, "owner");
            let effects = scene.field_effects.borrow().as_ref().unwrap().clone();
            assert_eq!(
                effects.player.borrow().test_tag_distance_clip(&tag),
                Some(0.0)
            );
        }
    }

    #[test]
    #[cfg(not(vita))]
    #[ignore = "requires extracted original DG-01.hef and Effect.cpk; set PAL4_ASSET_ROOT"]
    fn field_object_hef_ribbons_retire_independently_at_the_authored_lifetime() {
        use crate::{
            loaders::dff::{PAL4_EFT_HOOK_MODEL_TAG, PAL4_EFT_HOOK_TAG},
            openpal4::object_blend::tests::eft_fixture_loader,
        };

        let gamedata =
            std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap()).join("gamedata");
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false)
                .mount(
                    "/gamedata/effect",
                    packfs::cpk::CpkFs::new(gamedata.join("Effect.cpk")).unwrap(),
                )
                .mount(
                    "/gamedata/effect/Effect",
                    mini_fs::LocalFs::new(&gamedata.join("effect/Effect")),
                ),
        );
        let name = "DG-01";
        let bytes = loader.read_model_hook_effect(name).unwrap().unwrap();
        let life = parse_hef_strip_system(&bytes).unwrap().life;
        let scene = Pal4Scene::new_empty();
        let owner = CoreEntity::create("owner".into(), true);
        owner.add_tag(PAL4_EFT_HOOK_MODEL_TAG);
        for (index, (hook, x)) in [
            ("hook_blade_a", 0.),
            ("hook_blade_b", 4.),
            ("hook_blade_c", 8.),
            ("hook_blade_d", 12.),
        ]
        .into_iter()
        .enumerate()
        {
            let socket = CoreEntity::create(format!("blade-frame-{index}"), true);
            socket.add_tag(&format!("{PAL4_EFT_HOOK_TAG}0:{index}:{hook}Shape"));
            socket.set_position(x, 0., 0.);
            owner.attach(socket);
        }
        add_test_object(&scene, owner.clone(), Mat44::new_identity());
        scene.scene.load();
        scene.play_script_effect_with_object(&loader, name, 1, "owner");
        let effects = scene.field_effects.borrow().as_ref().unwrap().clone();
        let ribbons = || {
            scene
                .scene
                .root_entities()
                .iter()
                .filter(|root| root.name().starts_with("eft-quads-weapon-"))
                .cloned()
                .collect::<Vec<_>>()
        };
        let first = ribbons();
        assert_eq!(first.len(), 2);
        owner.update_world_transform(&Transform::new());
        effects.player.borrow_mut().update(0.);
        owner.set_visible(false);
        owner.set_position(0., 2., 0.);
        owner.update_world_transform(&Transform::new());
        effects.player.borrow_mut().update(life * 0.125);
        assert!(first.iter().all(|ribbon| ribbon.visible()));
        owner.set_visible(true);

        scene.play_script_effect_with_object(&loader, name, 1, "owner");
        assert_eq!(ribbons().len(), 4);
        effects.player.borrow_mut().update(life * 0.5);
        assert!(first.iter().all(|ribbon| ribbon.visible()));
        effects.player.borrow_mut().update(life * 0.5);
        assert_eq!(ribbons().len(), 2);
        scene.stop_script_effect_with_object("owner");
        effects.player.borrow_mut().update(life);
        assert!(ribbons().is_empty());
    }

    #[test]
    #[cfg(not(vita))]
    #[ignore = "requires original HEF assets and palobject.cpk; set PAL4_ASSET_ROOT"]
    fn field_object_hef_particle_replacement_and_stop_are_owner_scoped() {
        for is_point in [false, true] {
            check_field_object_hef_particle_lifecycle(is_point);
        }
    }

    #[cfg(not(vita))]
    fn check_field_object_hef_particle_lifecycle(is_point: bool) {
        use super::super::object_blend::tests::eft_fixture_loader;

        let gamedata =
            std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap()).join("gamedata");
        let directory = gamedata.join("effect/Effect");
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false)
                .mount(
                    "/gamedata/effect",
                    packfs::cpk::CpkFs::new(gamedata.join("Effect.cpk")).unwrap(),
                )
                .mount(
                    "/gamedata/PALObject",
                    packfs::cpk::CpkFs::new(gamedata.join("palobject.cpk")).unwrap(),
                )
                .mount("/gamedata/effect/Effect", mini_fs::LocalFs::new(&directory)),
        );
        let mut files = std::fs::read_dir(directory.join("script"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("hef"))
            })
            .collect::<Vec<_>>();
        files.sort();
        let (name, spec) = files
            .iter()
            .find_map(|path| {
                let file =
                    fileformats::pal4::eft::EftFile::read(&std::fs::read(path).unwrap()).unwrap();
                let (spec, _) = file.decode_model_hook_particle()?;
                (spec.is_point == is_point && spec.prt_life > 0.0 && spec.prt_emit > 0)
                    .then(|| (path.file_stem().unwrap().to_str().unwrap(), spec))
            })
            .expect("a shipped emitting HEF for this geometry mode");
        loader.insert_effect_script_fixture(
            name,
            Rc::new(loader.load_effect_script("H_190").unwrap()),
        );
        let life = spec.prt_life + spec.prt_life_bias;
        let scene = Pal4Scene::new_empty();
        for name in ["first", "other"] {
            let owner = loader
                .load_object(name, "gamedata/PALObject/JQ02/", "JQ02")
                .expect("shipped field object with a hook_effectShape atomic");
            add_test_object(&scene, owner, Mat44::new_identity());
        }
        scene.scene.load();
        scene.play_script_effect_with_object(&loader, name, 1, "first");
        scene.play_script_effect_with_object(&loader, name, -1, "other");
        let group = scene.field_effects.borrow().as_ref().unwrap().clone();
        assert_eq!(group.player.borrow().active_count(), 0);
        let meshes = || {
            scene
                .scene
                .root_entities()
                .iter()
                .filter(|root| root.name().starts_with("eft-quads-"))
                .cloned()
                .collect::<Vec<_>>()
        };
        let mesh_count = || meshes().len();
        let draw_order = |entity: &ComRc<IEntity>| {
            entity
                .get_rendering_component()
                .unwrap()
                .transparent_order(0)
                .unwrap()
        };
        assert_eq!(mesh_count(), 2);
        let first = meshes().into_iter().min_by_key(&draw_order).unwrap();
        let first_order = draw_order(&first);
        group.player.borrow_mut().update(0.0);
        assert!(
            scene
                .scene
                .root_entities()
                .iter()
                .any(|root| root.name().starts_with("eft-quads-") && root.visible())
        );
        scene.play_script_effect_with_object(&loader, name, 0, "first");
        assert_eq!(mesh_count(), 3);
        let retired_order = draw_order(&first);
        assert_eq!(retired_order.1, first_order.1);
        assert!(
            meshes()
                .iter()
                .filter(|mesh| mesh.ptr_value() != first.ptr_value())
                .all(|mesh| draw_order(mesh) < retired_order)
        );
        group.player.borrow_mut().update(life);
        assert_eq!(mesh_count(), 2);
        scene.stop_script_effect_with_object("first");
        group.player.borrow_mut().update(life);
        assert_eq!(mesh_count(), 1);
        group.player.borrow_mut().release_group();
        assert_eq!(mesh_count(), 0);
    }

    #[test]
    #[ignore = "requires extracted original H_189.eft; set PAL4_ASSET_ROOT"]
    fn repeat_touch_status_root_follows_translation_and_retires_with_the_field() {
        use super::super::repeat_touch::EFFECT_TAG;

        let loader = field_script_effect_fixture(&["H_189"]);
        let scene = Pal4Scene::new_empty();
        let first = Vec3::new(1., 2., 3.);
        scene.start_repeat_touch_effect(&loader, first, "H_189", -1);
        let group = scene.field_effects.borrow().as_ref().unwrap().clone();
        assert_eq!(group.player.borrow().tag_root_frames(EFFECT_TAG).len(), 1);
        let next = Vec3::new(30., 40., 50.);
        let leader = scene.get_player(0);
        leader.set_position(next.x, next.y, next.z);
        leader
            .transform()
            .borrow_mut()
            .rotate_axis_angle_local(&Vec3::UP, 1.);
        scene.settle_repeat_touch_effect(0, false, false);
        let frames = group.player.borrow().tag_root_frames(EFFECT_TAG);
        assert_eq!(frames.len(), 1);
        let expected = *Transform::new().set_position(&next).matrix();
        assert_eq!(frames[0].floats(), expected.floats());

        leader.set_position(60., 70., 80.);
        scene.settle_repeat_touch_effect(0, true, false);
        assert!(!group.player.borrow().has_tag(EFFECT_TAG));
        assert_eq!(
            group
                .player
                .borrow()
                .effect_root_frame("H_189")
                .unwrap()
                .floats(),
            expected.floats(),
            "expiry stops following before the final anchor write",
        );
        scene.start_repeat_touch_effect(&loader, first, "H_189", -1);
        assert_eq!(group.player.borrow().tag_root_frames(EFFECT_TAG).len(), 1);
        drop(group);
        drop(scene);
        assert!(loader.released_effect_roots.borrow_mut().take("H_189"));
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn script_weather_replaces_only_valid_ids_and_drains_at_the_last_camera_target() {
        let (_, loader) = super::super::world_effect::tests::original_field_fixture();
        let mut scene = Pal4Scene::new_empty();
        scene.waiting_for_arena_ready = false;
        let mut session = Pal4Session::new();

        scene.open_script_weather(&loader, 0);
        let group = scene.field_effects.borrow().as_ref().unwrap().clone();
        let frame = |name: &str| {
            group
                .player
                .borrow()
                .effect_root_frame(&name.to_ascii_uppercase())
                .unwrap()
        };
        let origin = |matrix| {
            let p = Transform::from_matrix(matrix).position();
            (p.x, p.y, p.z)
        };
        assert_eq!(origin(frame("w_rain_S")), (0., 1., 1.));
        let target = Vec3::new(30., 40., 50.);
        session.state_mut().set_camera_target(Some(target));
        scene.advance_field_effects(1. / 60., &session);
        assert_eq!(origin(frame("w_rain_S")), (30., 40., 50.));
        session.state_mut().set_camera_target(None);
        scene.advance_field_effects(1. / 60., &session);
        assert_eq!(origin(frame("w_rain_S")), (30., 40., 50.));

        for id in [-1, 10] {
            scene.open_script_weather(&loader, id);
            assert!(group.player.borrow().has_tag(SCRIPT_WEATHER_TAG));
            assert_eq!(origin(frame("w_rain_S")), (30., 40., 50.));
        }
        scene.open_script_weather(&loader, 2);
        assert_eq!(
            group
                .player
                .borrow()
                .tag_root_frames(SCRIPT_WEATHER_TAG)
                .len(),
            1
        );
        let next = Vec3::new(60., 70., 80.);
        session.state_mut().set_camera_target(Some(next));
        scene.advance_field_effects(1. / 60., &session);
        assert_eq!(origin(frame("w_rain_S")), (30., 40., 50.));
        assert_eq!(origin(frame("w_snow_S")), (60., 70., 80.));

        scene.close_script_weather();
        session.state_mut().set_camera_target(Some(target));
        scene.advance_field_effects(1. / 60., &session);
        assert!(!group.player.borrow().has_tag(SCRIPT_WEATHER_TAG));
        assert_eq!(origin(frame("w_snow_S")), (60., 70., 80.));
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn script_weather_field_install_releases_active_and_draining_roots() {
        use super::super::transition::install_field_scene;
        use radiance::scene::DefaultSceneManager;

        let (_, loader) = super::super::world_effect::tests::original_field_fixture();
        let manager = ComRc::from_object(DefaultSceneManager::new());
        let scene = RefCell::new(Pal4Scene::new_empty());
        install_field_scene(&manager, &scene, Pal4Scene::new_empty(), false);
        {
            let outgoing = scene.borrow();
            outgoing.open_script_weather(&loader, 0);
            outgoing.open_script_weather(&loader, 2);
            let effects = outgoing.field_effects.borrow();
            let player = effects.as_ref().unwrap().player.borrow();
            assert!(player.effect_root_frame("W_RAIN_S").is_some());
            assert!(player.effect_root_frame("W_SNOW_S").is_some());
            assert_eq!(player.tag_root_frames(SCRIPT_WEATHER_TAG).len(), 1);
        }
        {
            let pool = loader.released_effect_roots.borrow();
            assert_eq!(pool.available("W_RAIN_S"), 0);
            assert_eq!(pool.available("W_SNOW_S"), 0);
        }

        install_field_scene(&manager, &scene, Pal4Scene::new_empty(), false);

        assert!(scene.borrow().field_effects.borrow().is_none());
        let pool = loader.released_effect_roots.borrow();
        assert_eq!(pool.available("W_RAIN_S"), 1);
        assert_eq!(pool.available("W_SNOW_S"), 1);
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn script_weather_dispatch_resolves_each_retail_asset() {
        let (_, loader) = super::super::world_effect::tests::original_field_fixture();
        let scene = Pal4Scene::new_empty();
        for (id, name) in SCRIPT_WEATHER_EFFECTS.into_iter().enumerate() {
            scene.open_script_weather(&loader, id as i32);
            let effects = scene.field_effects.borrow();
            let player = effects.as_ref().unwrap().player.borrow();
            assert!(player.has_tag(SCRIPT_WEATHER_TAG), "weather {id} ({name})");
            assert!(
                player
                    .effect_root_frame(&name.to_ascii_uppercase())
                    .is_some(),
                "weather {id} ({name})"
            );
        }
    }

    #[test]
    #[ignore = "requires extracted original H_188 and H_189 EFTs; set PAL4_ASSET_ROOT"]
    fn repeat_touch_damage_effect_replaces_the_slow_effect_and_finishes_on_its_own() {
        use super::super::repeat_touch::EFFECT_TAG;

        let loader = field_script_effect_fixture(&["H_188", "H_189"]);
        let scene = Pal4Scene::new_empty();
        let position = Vec3::new(1., 2., 3.);
        scene.start_repeat_touch_effect(&loader, position, "H_189", -1);
        let group = scene.field_effects.borrow().as_ref().unwrap().clone();
        assert_eq!(
            group.player.borrow().test_tag_distance_clip(EFFECT_TAG),
            Some(0.0)
        );
        scene.stop_repeat_touch_effect();
        scene.start_repeat_touch_effect(&loader, position, "H_188", 1);
        assert_eq!(group.player.borrow().tag_root_frames(EFFECT_TAG).len(), 1);
        assert_eq!(
            group.player.borrow().test_tag_distance_clip(EFFECT_TAG),
            Some(0.0)
        );
        for _ in 0..300 {
            scene.tick_field_effects(1. / 30., &mut |_| {});
        }
        assert!(!group.player.borrow().has_tag(EFFECT_TAG));
        assert!(loader.released_effect_roots.borrow_mut().take("H_188"));
        assert!(loader.released_effect_roots.borrow_mut().take("H_189"));
    }

    #[test]
    #[ignore = "requires extracted original H_212 EFT; set PAL4_ASSET_ROOT"]
    fn click_touch_status_root_stays_owned_until_the_field_polls_a_timeout() {
        use super::super::repeat_touch::{EFFECT_TAG, Mode, Outcome, RepeatTouch};

        let loader = stock_field_actor_loader();
        let scene = Pal4Scene::new_empty();
        let mut touch = RepeatTouch::default();
        touch.start(Mode::Click);
        touch.advance_window(29.5);
        let position = Vec3::new(1., 2., 3.);
        scene.start_repeat_touch_effect(&loader, position, "H_212", -1);
        let group = scene.field_effects.borrow().as_ref().unwrap().clone();
        assert!(group.player.borrow().has_tag(EFFECT_TAG));
        for frame in 0..300 {
            scene.tick_field_effects(1. / 30., &mut |_| {});
            assert!(group.player.borrow().has_tag(EFFECT_TAG), "frame {frame}");
        }
        scene.tick_field_effects(0.5, &mut |_| {});
        touch.advance_window(0.5);
        assert_eq!(touch.mode(), None);
        assert!(touch.busy());
        assert!(group.player.borrow().has_tag(EFFECT_TAG));

        let last_position = Vec3::new(4., 5., 6.);
        scene
            .get_player(0)
            .set_position(last_position.x, last_position.y, last_position.z);
        let outcome = touch.poll(false, false, false);
        assert_eq!(outcome, Some(Outcome::ClickClosed));
        scene.settle_repeat_touch_effect(0, false, outcome.is_some());
        assert!(!group.player.borrow().has_tag(EFFECT_TAG));
        let expected = *Transform::new().set_position(&last_position).matrix();
        assert_eq!(
            group
                .player
                .borrow()
                .effect_root_frame("H_212")
                .unwrap()
                .floats(),
            expected.floats(),
            "drain keeps the closing tick's leader position",
        );
        scene.tick_field_effects(2., &mut |_| {});
        assert!(!loader.released_effect_roots.borrow_mut().take("H_212"));
        scene.tick_field_effects(0.5, &mut |_| {});
        scene.tick_field_effects(0., &mut |_| {});
        assert!(loader.released_effect_roots.borrow_mut().take("H_212"));
    }

    #[test]
    #[ignore = "requires extracted original H_190.eft; set PAL4_ASSET_ROOT"]
    fn field_script_effect_root_returns_to_cache_when_scene_is_replaced() {
        let loader = field_script_effect_fixture(&["H_190"]);
        let scene = Pal4Scene::new_empty();
        scene.play_script_effect(&loader, "H_190", -1, Vec3::new_zeros());
        scene.tick_field_effects(1.0, &mut |_| {});
        assert!(!loader.released_effect_roots.borrow_mut().take("H_190"));
        drop(scene);
        assert!(loader.released_effect_roots.borrow_mut().take("H_190"));
        assert!(!loader.released_effect_roots.borrow_mut().take("H_190"));
    }

    #[test]
    #[ignore = "requires extracted original H_190 as a test-only EFT definition; set PAL4_ASSET_ROOT"]
    fn fast_mode_effect_rebinds_one_root_and_hard_stops_on_exit() {
        let loader = field_script_effect_fixture(&["H_190"]);
        loader.insert_effect_script_fixture(
            "flash",
            Rc::new(loader.load_effect_script("H_190").unwrap()),
        );
        let scene = Pal4Scene::new_empty();
        let first = scene.get_player(0);
        first.set_position(10., 20., 30.);
        first.update_world_transform(&Transform::new());
        scene.select_fast_mode_effect(&loader, Some(&first));
        let group = scene.field_effects.borrow().as_ref().unwrap().clone();
        assert_eq!(
            group
                .player
                .borrow()
                .tag_root_frames(FAST_MODE_EFFECT_TAG)
                .len(),
            1
        );
        let next = scene.get_player(1);
        next.set_position(40., 50., 60.);
        next.transform()
            .borrow_mut()
            .rotate_axis_angle_local(&Vec3::UP, 1.);
        next.update_world_transform(&Transform::new());
        scene.select_fast_mode_effect(&loader, Some(&next));
        let frames = group.player.borrow().tag_root_frames(FAST_MODE_EFFECT_TAG);
        let expected = *next
            .world_transform()
            .translate_local(&Vec3::new(0., 1., 1.))
            .matrix();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].floats(), expected.floats());
        scene.select_fast_mode_effect(&loader, None);
        assert!(!group.player.borrow().has_tag(FAST_MODE_EFFECT_TAG));
        assert!(loader.released_effect_roots.borrow_mut().take("FLASH"));
    }

    fn stage_stock_field_actors(scene_name: &str, block: &str) -> Pal4Scene {
        let scene =
            stage_stock_field_actors_with_loader(stock_field_actor_loader(), scene_name, block);
        scene.start_initial_field_effects();
        scene
    }

    fn stock_field_actor_loader() -> Rc<AssetLoader> {
        use super::super::object_blend::tests::eft_fixture_loader;

        let data =
            std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap()).join("gamedata");
        let mut vfs = mini_fs::MiniFs::new(false);
        for (mount, local) in [
            ("PALActor", "PALActor"),
            ("scenedata", "scenedata/scenedata"),
            ("effect/Effect", "effect/Effect"),
        ] {
            vfs = vfs.mount(
                &format!("/gamedata/{mount}"),
                mini_fs::LocalFs::new(&data.join(local)),
            );
        }
        eft_fixture_loader(vfs)
    }

    struct StockFieldInput;
    impl InputEngine for StockFieldInput {
        fn get_key_state(&self, _: radiance::input::Key) -> radiance::input::KeyState {
            Default::default()
        }
        fn get_axis_state(&self, _: radiance::input::Axis) -> radiance::input::AxisState {
            Default::default()
        }
    }

    fn stage_stock_field_actors_with_loader(
        loader: Rc<AssetLoader>,
        scene_name: &str,
        block: &str,
    ) -> Pal4Scene {
        let mut scene = Pal4Scene::new_empty();
        let mut staging = Pal4SceneLoader::new(
            loader,
            Rc::new(RefCell::new(StockFieldInput)),
            scene_name.into(),
            block.into(),
            String::new(),
            None,
        );
        staging.scene = Some(scene.scene.clone());
        staging.stage_npcs().unwrap();
        scene.npc_authored_yaws = std::mem::take(&mut staging.npc_authored_yaws);
        scene.npc_pedestrians = std::mem::take(&mut staging.npc_pedestrians);
        scene.field_monsters = std::mem::take(&mut staging.field_monsters);
        *scene.field_effects.get_mut() = staging.field_effects.take();
        scene.effect_playback_seq = staging.effect_playback_seq;
        scene
    }

    #[test]
    #[ignore = "requires original PAL4 actors; set PAL4_ASSET_ROOT"]
    fn player_end_action_waits_for_submitted_actor_after_slot_replacement() {
        let loader = stock_field_actor_loader();
        let scene = Pal4Scene::new_empty();
        let original = loader.load_actor("player", "103", None).unwrap();
        let replacement = loader.load_actor("player", "103", None).unwrap();
        let controller = actor_animation_controller(&original).unwrap();
        let original_actor = controller.inner::<Pal4ActorAnimationController>();
        scene.scene.add_entity(original.clone());
        scene.scene.add_entity(replacement.clone());
        scene.scene.load();
        scene.players.borrow_mut()[1] = original.clone();
        original_actor.play_script_action("J02", 1).unwrap();
        let poll = scene.begin_player_end_action(1).unwrap();

        scene.players.borrow_mut()[1] = replacement.clone();
        assert!(
            actor_animation_controller(&replacement)
                .unwrap()
                .animation_completed()
        );
        assert!(!poll(&scene));
        scene.scene.update(10.);
        assert!(poll(&scene));
        assert_eq!(
            original_actor.current(),
            super::super::actor::Pal4ActorAnimation::Idle
        );
    }

    #[test]
    #[ignore = "requires original M09 field assets; set PAL4_ASSET_ROOT"]
    fn stock_m09_player_movement_queues_callback_without_battle_or_idle_vm() {
        let mut scene =
            stage_stock_field_actors_with_loader(stock_field_actor_loader(), "M09", "1");
        let context = Pal4GameContext::create(scene.scene.clone());
        let game = context.inner::<Pal4GameContext>();
        let session = Rc::new(RefCell::new(super::super::session::Pal4Session::new()));
        session.borrow_mut().state_mut().set_player_locked(false);
        game.set_session(Rc::downgrade(&session));
        game.set_player_diameters([40.; 4]);
        scene.game_context = Some(context.clone());
        let origin = Vec3::new(0., 0., -100.);
        let names = ["cloud01", "cloud02"];
        for name in names {
            let monster = scene.script_monster(name).unwrap();
            monster.entity.set_position(origin.x, origin.y, origin.z);
            monster.entity.update_world_transform(&Transform::new());
            attach_monster_movement_collision(game, monster);
            assert!(game.has_monster_collision(&monster.entity));
        }
        game.publish_party_collision_gates(1000.);
        let center = scene.script_monster(names[0]).unwrap().alert_center(origin);
        let step = Vec3::new(1., 0., 0.);
        let from = Vec3::new(center.x - 1., center.y - 15., center.z);
        for _ in names {
            assert_eq!(game.resolve_movement_step(0, from, step).x, 1.);
        }
        assert!(
            scene
                .update_field_monsters(0.5, from, None, false, None)
                .is_none()
        );
        assert_eq!(game.take_pending_events(), ["func7001"]);
        for name in names {
            let actor = scene.get_monster(name).unwrap();
            assert!(!game.has_monster_collision(&actor));
            assert!(!scene.script_monster_visible(name));
            assert!(actor.visible());
        }
    }

    #[test]
    #[ignore = "requires original M09 field assets; set PAL4_ASSET_ROOT"]
    fn stock_script_only_monster_contact_queues_callback_and_retires() {
        let mut scene =
            stage_stock_field_actors_with_loader(stock_field_actor_loader(), "M09", "1");
        let context = Pal4GameContext::create(scene.scene.clone());
        scene.game_context = Some(context.clone());
        let game = context.inner::<Pal4GameContext>();
        let monster = scene
            .field_monsters
            .iter_mut()
            .find(|monster| monster.name == "cloud01")
            .unwrap();
        assert_eq!(monster.contact_script.as_deref(), Some("func7001"));
        assert!(monster.monster_ids.is_empty());
        monster.set_ai_state(FieldMonsterAiState::Chasing);
        let actor = monster.entity.clone();
        let contact = actor.transform().borrow().position();
        assert!(
            scene
                .update_field_monsters(0.5, contact, None, true, None)
                .is_none()
        );
        assert_eq!(game.take_pending_events(), ["func7001"]);
        assert!(!scene.script_monster_visible("cloud01"));
        assert!(actor.visible());
        scene.update_field_monsters(1.25, contact, None, false, None);
        assert!(actor.visible());
        scene.update_field_monsters(0.25, contact, None, false, None);
        assert!(actor.visible(), "fully transparent at the exact deadline");
        scene.update_field_monsters(0.125, contact, None, false, None);
        assert!(!actor.visible());
        assert!(game.take_pending_events().is_empty());
    }

    #[test]
    #[ignore = "requires original M13 field assets; set PAL4_ASSET_ROOT"]
    fn stock_m13_script_monster_visibility_uses_exact_roster_and_admission() {
        let mut scene =
            stage_stock_field_actors_with_loader(stock_field_actor_loader(), "M13", "1");
        for index in 1..=4 {
            assert!(!scene.script_monster_visible(&format!("key{index:02}")));
            assert!(scene.script_monster_visible(&format!("m13-09-{index:02}")));
        }
        assert!(scene.get_npc("MN006").is_some_and(|npc| npc.visible()));
        assert!(!scene.script_monster_visible("MN006"));
        let unregistered = CoreEntity::create("unregistered".into(), true);
        unregistered.add_tag(TAG_MONSTER);
        scene.scene.add_entity(unregistered.clone());
        assert!(scene.script_monster_actor("key01").is_some());
        for miss in ["KEY01", "MN006", "unregistered"] {
            assert!(scene.script_monster_actor(miss).is_none());
        }
        for reinsert in [false, true] {
            for miss in ["KEY01", "key0", "key01 ", ""] {
                scene.set_script_monster_visible(miss, true, reinsert);
                assert!(!scene.script_monster_visible("key01"));
            }
            scene.set_script_monster_visible("MN006", false, reinsert);
            scene.set_script_monster_visible("unregistered", false, reinsert);
            assert!(scene.get_npc("MN006").unwrap().visible());
            assert!(unregistered.visible());
        }
        scene.set_script_monster_visible("key01", true, true);
        assert!(scene.script_monster_visible("key01"));
        for miss in ["KEY01", "key0", "key01 ", ""] {
            assert!(!scene.script_monster_visible(miss));
        }
        let actor = scene.get_monster("key01").unwrap();
        actor.set_visible(false);
        assert!(scene.script_monster_visible("key01"));
        scene.set_script_monster_visible("key01", false, true);
        assert!(!scene.script_monster_visible("key01"));
        scene.set_script_monster_visible("key01", true, false);
        assert!(scene.script_monster_visible("key01"));
        let pose = || {
            let matrix = *actor.transform().borrow().matrix();
            [matrix[0], matrix[1], matrix[2], matrix[3]]
        };
        let authored = pose();
        let spawn = actor.transform().borrow().position();
        let relocated = Vec3::add(&spawn, &Vec3::new(20., 10., -30.));
        let index = scene
            .field_monsters
            .iter()
            .position(|monster| monster.name == "key01")
            .unwrap();
        for reinsert in [true, false] {
            npc_behavior::publish_pose(&actor, relocated, Vec3::EAST);
            let moved_pose = pose();
            scene.field_monsters[index].skill_state = FieldMonsterSkillState::Enthralled;
            scene.set_script_monster_visible("key01", false, reinsert);
            if reinsert {
                assert_eq!(pose(), moved_pose);
                assert_eq!(
                    scene.field_monsters[index].skill_state,
                    FieldMonsterSkillState::Enthralled
                );
            } else {
                assert!(Vec3::sub(&actor.transform().borrow().position(), &spawn).norm() < 0.001);
                actor.transform().borrow_mut().set_position(&relocated);
                assert_eq!(pose(), moved_pose);
            }
            scene.field_monsters[index].skill_state =
                FieldMonsterSkillState::Snared { elapsed: 2. };
            scene.set_script_monster_visible("key01", true, reinsert);
            assert_eq!(pose(), authored);
            assert_eq!(
                scene.field_monsters[index].skill_state,
                FieldMonsterSkillState::Normal
            );
        }
        scene.apply_encounter_result("key01", super::super::combat::BattleOutcome::Victory);
        assert!(!scene.script_monster_visible("key01"));
    }

    #[test]
    #[ignore = "requires original M09 NPC assets; set PAL4_ASSET_ROOT"]
    fn npc_reset_dir_requires_both_live_actor_and_authored_yaw() {
        let loader = stock_field_actor_loader();
        let mut scene = stage_stock_field_actors_with_loader(loader, "M09", "2");
        let (actor, yaw) = scene.npc_reset_facing("4001").unwrap();
        assert_eq!(yaw, 269.);

        let dynamic = radiance::scene::CoreEntity::create("dynamic".into(), true);
        dynamic.add_tag(TAG_NPC);
        scene.scene.add_entity(dynamic.clone());
        assert!(scene.get_npc("dynamic").is_some());
        assert!(scene.npc_reset_facing("dynamic").is_none());

        scene.delete_script_npc("4001").unwrap();
        assert!(scene.npc_reset_facing("4001").is_none());
        let replacement = radiance::scene::CoreEntity::create("4001".into(), true);
        replacement.add_tag(TAG_NPC);
        scene.scene.add_entity(replacement.clone());
        let (resolved, yaw) = scene.npc_reset_facing("4001").unwrap();
        assert_ne!(resolved.ptr_value(), actor.ptr_value());
        assert_eq!(resolved.ptr_value(), replacement.ptr_value());
        assert_eq!(yaw, 269.);
    }

    #[test]
    #[ignore = "requires original Q09Y NPCs and floor; set PAL4_ASSET_ROOT"]
    fn original_q09y_authored_npc_floor_and_script_ownership() {
        let loader = stock_field_actor_loader();
        let mut scene = stage_stock_field_actors_with_loader(loader.clone(), "Q09", "Q09Y");
        let actor = scene.get_npc("4104").unwrap();
        let other = scene.get_npc("4102").unwrap();
        assert!(scene.has_npc_pedestrian(&actor));
        assert!(!scene.has_npc_pedestrian(&other));
        let (floor, navigation) = loader.load_scene_floor_with_navigation("Q09", "Q09Y");
        scene
            .scene
            .collision_world()
            .inner::<CollisionWorldComponent>()
            .attach_static_floor(&floor.unwrap());
        let navigation = navigation.unwrap();
        let pose = || actor.transform().borrow().position();
        let spawn = pose();
        let goal = Vec3::new(spawn.x + 14., spawn.y, spawn.z);
        let mut scripted = navigation.route(spawn, goal, 10.).unwrap();
        let mut floor_diameter = Some(20.);
        let dt = 1. / 60.;
        for tick in 1..=21 {
            scene.tick_npc_pedestrians(dt, &mut floor_diameter);
            match scripted.update(&navigation, 45. * dt, |_, _| true) {
                RouteUpdate::Moved { position, heading } => {
                    assert!((2..=20).contains(&tick));
                    npc_behavior::publish_pose(&actor, position, heading);
                }
                RouteUpdate::Active => assert_eq!(tick, 1),
                RouteUpdate::Finished => assert_eq!(tick, 21),
            }
            let expected = match tick {
                1 => spawn,
                2 => Vec3::new(spawn.x + 0.75, 219.07617, spawn.z),
                20 => Vec3::new(goal.x, 219.07617, goal.z),
                21 => Vec3::new(spawn.x, 219.07617, -346.95224),
                _ => continue,
            };
            assert!(
                Vec3::sub(&pose(), &expected).norm() < 0.0004,
                "tick {tick}: {:?}",
                pose()
            );
        }

        scene.delete_script_npc("4104").unwrap();
        assert!(!scene.has_npc_pedestrian(&actor));
        let mut fresh = stage_stock_field_actors_with_loader(loader, "Q09", "Q09Y");
        let replacement = fresh.get_npc("4104").unwrap();
        assert_ne!(actor.ptr_value(), replacement.ptr_value());
        let pose = || replacement.transform().borrow().position();
        assert_eq!(Vec3::sub(&pose(), &spawn).norm(), 0.);
        fresh.waiting_for_arena_ready = true;
        fresh.tick_npc_pedestrians(dt, &mut floor_diameter);
        fresh.waiting_for_arena_ready = false;
        fresh.tick_npc_pedestrians(dt, &mut floor_diameter);
        assert_eq!(Vec3::sub(&pose(), &spawn).norm(), 0.);
        fresh.set_script_actor_visible(&replacement, false);
        fresh.tick_npc_pedestrians(25., &mut floor_diameter);
        assert_eq!(Vec3::sub(&pose(), &spawn).norm(), 0.);
        fresh.set_script_actor_visible(&replacement, true);
        floor_diameter = None;
        fresh.tick_npc_pedestrians(dt, &mut floor_diameter);
        assert!((pose().z - -346.98758).abs() < 0.00002);
        assert!(floor_diameter.is_some_and(|diameter| diameter > 0.));
    }

    #[test]
    #[ignore = "requires original Q09Y NPCs and floor; set PAL4_ASSET_ROOT"]
    fn original_q09y_npc_rollover_samples_the_script_pose() {
        let loader = stock_field_actor_loader();
        let mut scene = stage_stock_field_actors_with_loader(loader.clone(), "Q09", "Q09Y");
        let actor = scene.get_npc("4104").unwrap();
        let pose = || actor.transform().borrow().position();
        let (floor, navigation) = loader.load_scene_floor_with_navigation("Q09", "Q09Y");
        scene
            .scene
            .collision_world()
            .inner::<CollisionWorldComponent>()
            .attach_static_floor(&floor.unwrap());
        let navigation = navigation.unwrap();
        let mut floor_diameter = Some(20.);
        let dt = 1. / 60.;
        for _ in 1..=1498 {
            scene.tick_npc_pedestrians(dt, &mut floor_diameter);
        }
        let start = pose();
        let goal = Vec3::new(start.x + 14., start.y, start.z);
        let mut scripted = navigation.route(start, goal, 10.).unwrap();
        let mut seed = None;
        for tick in 1499..=1519 {
            let previous = pose();
            scene.tick_npc_pedestrians(dt, &mut floor_diameter);
            let authored = pose();
            if matches!(tick, 1503 | 1504) {
                assert_eq!(Vec3::sub(&authored, &previous).norm(), 0., "tick {tick}");
            }
            if tick == 1504 {
                seed = Some(previous);
            }
            // Both dumps carry speed 20.19175 into the new task facing +X.
            let expected_advance = match tick {
                1505 => Some(0.33667),
                1519 => Some(5.06665),
                _ => None,
            };
            if let Some(advance) = expected_advance {
                let expected = Vec3::add(&seed.unwrap(), &Vec3::new(advance, 0., 0.));
                assert!(
                    Vec3::sub(&authored, &expected).norm() < 0.01,
                    "tick {tick}: {authored:?} != {expected:?}"
                );
            }
            match scripted.update(&navigation, 45. * dt, |_, _| true) {
                RouteUpdate::Moved { position, heading } => {
                    assert!((1500..=1518).contains(&tick));
                    npc_behavior::publish_pose(&actor, position, heading);
                    let x = (start.x + (tick - 1499) as f32 * 0.75).min(goal.x);
                    let expected = Vec3::new(x, start.y, start.z);
                    assert!(Vec3::sub(&pose(), &expected).norm() < 0.0004, "tick {tick}");
                }
                RouteUpdate::Active => assert_eq!(tick, 1499),
                RouteUpdate::Finished => {
                    assert_eq!(tick, 1519);
                    assert_eq!(Vec3::sub(&pose(), &authored).norm(), 0.);
                }
            }
        }
    }

    #[test]
    #[ignore = "requires original Q09Y NPCs and floor; set PAL4_ASSET_ROOT"]
    fn original_q09y_npc_pause_resume_uses_live_pose_and_preserves_script_route() {
        let loader = stock_field_actor_loader();
        let mut scene = stage_stock_field_actors_with_loader(loader.clone(), "Q09", "Q09Y");
        let actor = scene.get_npc("4104").unwrap();
        let pose = || actor.transform().borrow().position();
        let spawn = pose();
        let (floor, navigation) = loader.load_scene_floor_with_navigation("Q09", "Q09Y");
        scene
            .scene
            .collision_world()
            .inner::<CollisionWorldComponent>()
            .attach_static_floor(&floor.unwrap());
        let navigation = navigation.unwrap();
        let goal = Vec3::new(spawn.x + 14., spawn.y, spawn.z);
        let mut scripted = navigation.route(spawn, goal, 10.).unwrap();
        let mut floor_diameter = Some(20.);
        let dt = 1. / 60.;
        let assert_pose = |actual, expected| {
            assert!(
                Vec3::sub(&actual, &expected).norm() < 0.0004,
                "{actual:?} != {expected:?}"
            );
        };

        for tick in 1..=21 {
            let previous = pose();
            if tick == 9 || tick == 13 {
                scene.set_npc_behavior_paused("4104", tick == 9);
                assert_pose(pose(), previous);
            }
            scene.tick_npc_pedestrians(dt, &mut floor_diameter);
            if (9..=13).contains(&tick) {
                assert_pose(pose(), previous);
            } else if tick == 14 {
                assert_pose(pose(), Vec3::new(-3229.262, 219.07617, spawn.z));
            }
            match scripted.update(&navigation, 45. * dt, |_, _| true) {
                RouteUpdate::Moved { position, heading } => {
                    assert!((2..=20).contains(&tick));
                    npc_behavior::publish_pose(&actor, position, heading);
                    let x = (spawn.x + (tick - 1) as f32 * 0.75).min(goal.x);
                    assert_pose(pose(), Vec3::new(x, 219.07617, spawn.z));
                }
                RouteUpdate::Active => assert_eq!(tick, 1),
                RouteUpdate::Finished => {
                    assert_eq!(tick, 21);
                    assert_pose(pose(), Vec3::new(-3229.252, 219.07617, spawn.z));
                }
            }
        }

        scene.set_npc_behavior_paused("4104", false);
        let relocated = Vec3::new(spawn.x + 4., 219.07617, spawn.z);
        npc_behavior::publish_pose(&actor, relocated, Vec3::BACK);
        scene.tick_npc_pedestrians(dt, &mut floor_diameter);
        assert_pose(pose(), relocated);
        scene.tick_npc_pedestrians(dt, &mut floor_diameter);
        assert_pose(
            pose(),
            Vec3::new(relocated.x, relocated.y, relocated.z + 0.002),
        );
        scene.set_npc_behavior_paused("4104", true);
        let stopped = pose();
        scene.tick_npc_pedestrians(30., &mut floor_diameter);
        assert_pose(pose(), stopped);

        let mut fresh = stage_stock_field_actors_with_loader(loader, "Q09", "Q09Y");
        let replacement = fresh.get_npc("4104").unwrap();
        assert_pose(replacement.transform().borrow().position(), spawn);
        fresh.tick_npc_pedestrians(dt, &mut floor_diameter);
        fresh.tick_npc_pedestrians(0.1, &mut floor_diameter);
        let replacement = replacement.transform().borrow().position();
        assert!((replacement.z - spawn.z - 0.004).abs() < 0.00004);
    }

    #[test]
    #[ignore = "requires original M09/1 monsters and 491.eft; set PAL4_ASSET_ROOT"]
    fn field_scene_install_reuses_active_and_draining_actor_effect_roots() {
        use super::super::transition::install_field_scene;
        use radiance::scene::DefaultSceneManager;

        let loader = stock_field_actor_loader();
        let manager = ComRc::from_object(DefaultSceneManager::new());
        let scene = RefCell::new(Pal4Scene::new_empty());
        install_field_scene(
            &manager,
            &scene,
            stage_stock_field_actors_with_loader(loader.clone(), "M09", "1"),
            false,
        );
        scene
            .borrow_mut()
            .set_script_monster_visible("cloud01", false, false);
        let outgoing_tag = actor_bottom_effect_tag(&scene.borrow().get_monster("cloud02").unwrap());
        assert_eq!(loader.released_effect_roots.borrow().available("491"), 0);

        let staged = stage_stock_field_actors_with_loader(loader.clone(), "M09", "1");
        let incoming_tags = ["cloud01", "cloud02"]
            .map(|name| actor_bottom_effect_tag(&staged.get_monster(name).unwrap()));
        assert!(staged.field_effects.borrow().is_none());
        assert!(
            scene
                .borrow()
                .field_effects
                .borrow()
                .as_ref()
                .unwrap()
                .player
                .borrow()
                .has_tag(&outgoing_tag)
        );

        install_field_scene(&manager, &scene, staged, false);
        {
            let scene = scene.borrow();
            let group = scene.field_effects.borrow();
            let player = group.as_ref().unwrap().player.borrow();
            assert!(!player.has_tag(&outgoing_tag));
            for tag in incoming_tags {
                assert_eq!(player.tag_root_frames(&tag).len(), 1);
            }
        }
        assert_eq!(loader.released_effect_roots.borrow().available("491"), 0);
        install_field_scene(&manager, &scene, Pal4Scene::new_empty(), false);
        assert_eq!(loader.released_effect_roots.borrow().available("491"), 12);
    }

    #[test]
    #[ignore = "requires original Q10 NPCs and EFTs; set PAL4_ASSET_ROOT"]
    fn stock_npc_script_bottom_effect_follows_only_socket_position() {
        use super::super::combat::presentation::find_eft_socket;

        let loader = stock_field_actor_loader();
        let mut scene = stage_stock_field_actors_with_loader(loader.clone(), "Q10", "Q10");
        scene.start_initial_field_effects();
        let npc = scene.get_npc("4002").unwrap();
        let hook = find_eft_socket(&npc, "hook_ef_bottom").unwrap();
        let tag = script_bottom_effect_tag(&npc);
        let automatic = actor_bottom_effect_tag(&npc);
        let effects = scene.field_effects.borrow().as_ref().unwrap().clone();
        let root = || effects.player.borrow().tag_root_frame(&tag);
        let position_frame = || {
            *Transform::new()
                .set_position(&hook.world_transform().position())
                .matrix()
        };

        npc.update_world_transform(&Transform::new());
        scene.attach_script_bottom_effect(&loader, &npc, "H_TL03.2", 257);
        assert_eq!(root().unwrap().floats(), position_frame().floats());
        npc.transform()
            .borrow_mut()
            .rotate_axis_angle_local(&Vec3::UP, 0.6)
            .set_position(&Vec3::new(40., 20., -17.));
        npc.update_world_transform(&Transform::new());
        effects.player.borrow_mut().update(0.016);
        assert_eq!(root().unwrap().floats(), position_frame().floats());

        scene.attach_script_bottom_effect(&loader, &npc, "H_138_1", -1);
        assert_eq!(effects.player.borrow().tag_root_frames(&tag).len(), 1);
        scene.detach_script_bottom_effect(&npc);
        assert!(root().is_none());
        assert!(effects.player.borrow().has_tag(&automatic));

        scene.attach_script_bottom_effect(&loader, &npc, "H_TL03.2", -1);
        scene.set_script_actor_visible(&npc, false);
        assert!(root().is_none());
        scene.attach_script_bottom_effect(&loader, &npc, "H_TL03.2", -1);
        assert!(root().is_none());

        scene.set_script_actor_visible(&npc, true);
        scene.attach_script_bottom_effect(&loader, &npc, "H_TL03.2", -1);
        assert!(root().is_some());
        assert!(scene.delete_script_npc("4002").is_some());
        assert!(root().is_none());
    }

    #[test]
    #[ignore = "requires original Q10 NPCs and model-named EFTs; set PAL4_ASSET_ROOT"]
    fn stock_field_npc_bottom_effect_respects_initial_and_scripted_visibility() {
        let scene = stage_stock_field_actors("Q10", "Q10");
        let visible = scene.get_npc("4002").unwrap();
        let hidden = scene.get_npc("4024").unwrap();
        let visible_tag = actor_bottom_effect_tag(&visible);
        let hidden_tag = actor_bottom_effect_tag(&hidden);
        let effects = scene.field_effects.borrow().as_ref().unwrap().clone();
        let has_tag = |tag: &str| effects.player.borrow().has_tag(tag);
        assert!(visible.visible());
        assert!(has_tag(&visible_tag));
        assert!(!hidden.visible());
        assert!(!has_tag(&hidden_tag));
        scene.set_script_actor_visible(&hidden, true);
        assert!(has_tag(&hidden_tag));
        scene.set_script_actor_visible(&hidden, true);
        assert_eq!(
            effects.player.borrow().tag_root_frames(&hidden_tag).len(),
            1
        );
        scene.set_script_actor_visible(&hidden, false);
        assert!(!has_tag(&hidden_tag));
        assert!(has_tag(&visible_tag));
    }

    #[test]
    #[ignore = "requires original Q06 actor models and 491.eft; set PAL4_ASSET_ROOT"]
    fn script_npc_creation_and_deletion_own_the_exact_actor_and_bottom_effect() {
        use radiance::components::mesh::skinned_mesh::ArmatureComponent;

        let loader = stock_field_actor_loader();
        let mut scene = Pal4Scene::new_empty();
        let position = Vec3::new(12., 30., -42.);
        for (name, model) in [
            ("MN012", "231"),
            ("MN013", "233"),
            ("MN014", "234"),
            ("MN015", "232"),
            ("MN016", "487"),
        ] {
            scene
                .create_script_npc(&loader, name, model, position)
                .unwrap();
            let npc = scene.get_npc(name).unwrap();
            assert!(npc.visible() && npc.enabled());
            assert_eq!(
                Vec3::sub(&npc.transform().borrow().position(), &position).norm(),
                0.
            );
            assert!(
                object_armature(&npc)
                    .unwrap()
                    .inner::<ArmatureComponent>()
                    .animation_length()
                    > 0.
            );
            assert!(scene.delete_script_npc(name).is_some());
            assert!(scene.get_npc(name).is_none());
        }

        let other = CoreEntity::create("cloud".into(), true);
        scene.scene.add_entity(other.clone());
        scene
            .create_script_npc(&loader, "cloud", "491", position)
            .unwrap();
        let npc = scene.get_npc("cloud").unwrap();
        let tag = actor_bottom_effect_tag(&npc);
        let group = scene.field_effects.borrow().as_ref().unwrap().clone();
        let starting_frame = group.player.borrow().tag_root_frame(&tag).unwrap();
        scene
            .create_script_npc(&loader, "cloud", "491", Vec3::new_zeros())
            .unwrap();
        assert_eq!(scene.get_npc("cloud").unwrap().ptr_value(), npc.ptr_value());
        assert_eq!(group.player.borrow().tag_root_frames(&tag).len(), 1);
        assert!(scene.delete_script_npc("cloud").is_some());
        assert!(scene.get_npc("cloud").is_none());
        assert!(!group.player.borrow().has_tag(&tag));
        assert_eq!(
            scene
                .scene
                .root_entities()
                .iter()
                .filter(|entity| entity.name() == "cloud")
                .map(|entity| entity.ptr_value())
                .collect::<Vec<_>>(),
            [other.ptr_value()]
        );
        npc.transform()
            .borrow_mut()
            .set_position(&Vec3::new_zeros());
        npc.update_world_transform(&Transform::new());
        assert_eq!(
            group
                .player
                .borrow()
                .effect_root_frame("491")
                .unwrap()
                .floats(),
            starting_frame.floats()
        );

        scene
            .create_script_npc(&loader, "cloud", "491", Vec3::new_zeros())
            .unwrap();
        let replacement = scene.get_npc("cloud").unwrap();
        let replacement_tag = actor_bottom_effect_tag(&replacement);
        assert_ne!(replacement_tag, tag);
        assert!(group.player.borrow().has_tag(&replacement_tag));
    }

    #[test]
    #[ignore = "requires original M09/1 monsters and 491.eft; set PAL4_ASSET_ROOT"]
    fn stock_monster_script_bottom_effect_survives_hide_until_explicit_detach() {
        use super::super::combat::presentation::find_eft_socket;

        let mut scene = stage_stock_field_actors("M09", "1");
        let monster = scene.script_monster_actor("cloud01").unwrap();
        assert!(scene.script_monster_actor("CLOUD01").is_none());
        let hook = find_eft_socket(&monster, "hook_ef_bottom").unwrap();
        let scripted = script_bottom_effect_tag(&monster);
        let automatic = actor_bottom_effect_tag(&monster);
        let group = scene.field_effects.borrow().as_ref().unwrap().clone();

        scene.attach_script_bottom_effect(&group.loader, &monster, "H_TL03.2", -1);
        assert!(group.player.borrow().has_tag(&scripted));
        scene.set_script_monster_visible("cloud01", false, true);
        assert!(!group.player.borrow().has_tag(&automatic));
        scene.attach_script_bottom_effect(&group.loader, &monster, "H_138_1", -1);
        assert!(group.player.borrow().effect_root_frame("H_138_1").is_none());

        monster
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(17., 32., -40.));
        monster.update_world_transform(&Transform::new());
        scene.tick_field_effects(0.016, &mut |_| {});
        let expected = Transform::new()
            .set_position(&hook.world_transform().position())
            .clone();
        let root = group.player.borrow().tag_root_frame(&scripted).unwrap();
        assert_eq!(root.floats(), expected.matrix().floats());

        let hidden = scene.script_monster_actor("cloud01").unwrap();
        scene.detach_script_bottom_effect(&hidden);
        assert!(!group.player.borrow().has_tag(&scripted));
        let neighbor = actor_bottom_effect_tag(&scene.get_monster("cloud02").unwrap());
        assert!(group.player.borrow().has_tag(&neighbor));
    }

    #[test]
    #[ignore = "requires original M09 actors and model-named EFTs; set PAL4_ASSET_ROOT"]
    fn stock_field_monster_bottom_effect_starts_on_insert_and_retires_per_owner() {
        use super::super::combat::presentation::find_eft_socket;
        use radiance::components::mesh::skinned_mesh::ArmatureComponent;

        let mut scene = stage_stock_field_actors("M09", "1");
        let first = scene.get_monster("cloud01").unwrap();
        let second = scene.get_monster("cloud02").unwrap();
        let hook = find_eft_socket(&first, "hook_ef_bottom").unwrap();
        let first_tag = actor_bottom_effect_tag(&first);
        let second_tag = actor_bottom_effect_tag(&second);
        let group = scene.field_effects.borrow().as_ref().unwrap().clone();
        let armature = object_armature(&first).unwrap();
        let armature = armature.inner::<ArmatureComponent>();
        let length = group
            .loader
            .load_animation("491", "Z01")
            .unwrap()
            .keyframes
            .iter()
            .filter_map(|track| track.last().map(|frame| frame.timestamp))
            .fold(0., f32::max);
        assert!(length > 0.);
        assert_eq!(armature.animation_length(), length);
        assert_eq!(armature.animation_tick(), 0.);
        let frame = |tag: &str| *group.player.borrow().tag_root_frame(tag).unwrap().floats();
        let expected = || {
            *hook
                .world_transform()
                .translate_local(&Vec3::new(0., 1., 1.))
                .rotate_axis_angle_local(&Vec3::EAST, std::f32::consts::FRAC_PI_2)
                .matrix()
                .floats()
        };
        let initial = frame(&first_tag);
        assert_eq!(initial, expected());
        assert_ne!(initial, frame(&second_tag));
        object_armature(&first)
            .unwrap()
            .query_interface::<IComponent>()
            .unwrap()
            .on_updating(0.125);
        first.update_world_transform(&Transform::new());
        assert_eq!(armature.animation_tick(), 0.125);
        assert_eq!(frame(&first_tag), expected());
        assert_ne!(frame(&first_tag), initial);
        for _ in 0..180 {
            scene.tick_field_effects(1. / 30., &mut |_| {});
        }
        assert!(group.player.borrow().has_tag(&first_tag));

        first
            .transform()
            .borrow_mut()
            .rotate_axis_angle_local(&Vec3::UP, 0.6);
        first.update_world_transform(&Transform::new());
        let detached = frame(&first_tag);
        assert_eq!(detached, expected());
        assert_ne!(detached, initial);
        scene.set_script_monster_visible("cloud01", false, false);
        assert!(!group.player.borrow().has_tag(&first_tag));
        first
            .transform()
            .borrow_mut()
            .translate_local(&Vec3::new(15., 4., 7.));
        first.update_world_transform(&Transform::new());
        assert_eq!(
            group
                .player
                .borrow()
                .effect_root_frame("491")
                .unwrap()
                .floats(),
            &detached
        );
        scene.set_script_monster_visible("cloud01", true, true);
        assert_eq!(frame(&first_tag), expected());
        assert_ne!(frame(&first_tag), initial);
        assert_eq!(group.player.borrow().tag_root_frames(&first_tag).len(), 1);
        scene.apply_encounter_result("cloud01", super::super::combat::BattleOutcome::Victory);
        assert!(!group.player.borrow().has_tag(&first_tag));
        assert!(group.player.borrow().has_tag(&second_tag));
    }

    #[test]
    #[ignore = "requires original M01/1 and M09/1 monsters; set PAL4_ASSET_ROOT"]
    fn stock_field_monster_idle_does_not_wander_at_the_pack_radius() {
        for (area, name, pack_radius) in [("M01", "m01-01-01", 95.), ("M09", "cloud01", 0.)] {
            let mut scene = stage_stock_field_actors(area, "1");
            let monster = scene
                .field_monsters
                .iter()
                .find(|m| m.name == name)
                .unwrap();
            assert_eq!(monster.alert_propagation_radius, pack_radius);
            let entity = monster.entity.clone();
            let initial = entity.transform().borrow().position();
            let distant_leader = Vec3::add(&initial, &Vec3::new(900., 0., 0.));
            for tick in 1..=240 {
                assert!(
                    scene
                        .update_field_monsters(1. / 60., distant_leader, None, true, None)
                        .is_none()
                );
                let position = entity.transform().borrow().position();
                assert_eq!(
                    [position.x, position.y, position.z],
                    [initial.x, initial.y, initial.z],
                    "{area}/1 {name} moved on idle tick {tick}",
                );
            }
        }
    }

    #[test]
    #[ignore = "requires original M09/1 monsters and 491.eft; set PAL4_ASSET_ROOT"]
    fn stock_field_monster_bottom_effect_follows_pursuit_and_return_without_restarting() {
        use super::super::actor::Pal4ActorAnimation;
        use super::super::combat::presentation::find_eft_socket;
        use radiance::components::mesh::skinned_mesh::ArmatureComponent;

        let loader = stock_field_actor_loader();
        let mut scene = stage_stock_field_actors_with_loader(loader.clone(), "M09", "1");
        scene.npc_floor = Some(Rc::new(
            loader
                .load_scene_floor_with_navigation("M09", "1")
                .1
                .unwrap(),
        ));
        scene.start_initial_field_effects();
        scene.set_script_monster_visible("cloud02", false, false);
        let monster = scene.get_monster("cloud01").unwrap();
        let home = monster.transform().borrow().position();
        let state = scene
            .field_monsters
            .iter_mut()
            .find(|m| m.name == "cloud01")
            .unwrap();
        state.alert_radius = 160.;
        state.max_pursuit_speed = 80.;
        let hook = find_eft_socket(&monster, "hook_ef_bottom").unwrap();
        let tag = actor_bottom_effect_tag(&monster);
        let group = scene.field_effects.borrow().as_ref().unwrap().clone();
        let controller = actor_animation_controller(&monster).unwrap();
        let controller = controller.inner::<Pal4ActorAnimationController>();
        let handle = object_armature(&monster).unwrap();
        let armature = handle.inner::<ArmatureComponent>();
        let component = handle.query_interface::<IComponent>().unwrap();
        let sequence = scene.effect_playback_seq.get();
        let assert_hook_frame = || {
            monster.update_world_transform(&Transform::new());
            let expected = *hook
                .world_transform()
                .translate_local(&Vec3::new(0., 1., 1.))
                .rotate_axis_angle_local(&Vec3::EAST, std::f32::consts::FRAC_PI_2)
                .matrix();
            let frames = group.player.borrow().tag_root_frames(&tag);
            assert_eq!(frames.len(), 1);
            assert_eq!(frames[0].floats(), expected.floats());
        };
        let idle_length = armature.animation_length();
        let running_length = group
            .loader
            .load_animation("491", "Z02")
            .unwrap()
            .keyframes
            .iter()
            .filter_map(|track| track.last().map(|frame| frame.timestamp))
            .fold(0., f32::max);

        let nearby = Vec3::add(&home, &Vec3::new(60., 0., 0.));
        assert!(
            scene
                .update_field_monsters(0.125, nearby, None, true, None)
                .is_none()
        );
        assert_eq!(controller.current(), Pal4ActorAnimation::Run);
        assert_eq!(armature.animation_length(), running_length);
        component.on_updating(0.125);
        assert_hook_frame();
        assert!(
            scene
                .update_field_monsters(0.125, nearby, None, true, None)
                .is_none()
        );
        assert_eq!(armature.animation_tick(), 0.125);

        controller.start_field_monster_idle(false);
        assert_eq!(controller.current(), Pal4ActorAnimation::Idle);
        scene.update_field_monsters(0.125, nearby, None, true, None);
        assert_eq!(controller.current(), Pal4ActorAnimation::Run);
        assert_eq!(armature.animation_tick(), 0.);
        component.on_updating(0.125);

        let contact = monster.transform().borrow().position();
        scene.interrupt_field_monster_pursuit();
        assert_eq!(
            scene
                .field_monsters
                .iter()
                .find(|m| m.name == "cloud01")
                .unwrap()
                .ai_state,
            FieldMonsterAiState::Returning,
        );
        assert!(
            scene
                .update_field_monsters(0.125, contact, None, false, None)
                .is_none()
        );
        scene.update_field_monsters(0.125, contact, None, false, None);
        assert!(monster.transform().borrow().position().x < contact.x);
        assert_eq!(controller.current(), Pal4ActorAnimation::Run);
        assert_eq!(armature.animation_tick(), 0.125);
        assert_hook_frame();
        controller.start_field_monster_idle(false);
        scene.update_field_monsters(1. / 60., contact, None, false, None);
        assert_eq!(controller.current(), Pal4ActorAnimation::Run);
        assert_eq!(armature.animation_tick(), 0.);
        scene.update_field_monsters(1., contact, None, false, None);
        scene.update_field_monsters(0.125, contact, None, false, None);
        assert_eq!(controller.current(), Pal4ActorAnimation::Idle);
        assert_eq!(armature.animation_length(), idle_length);
        assert_eq!(armature.animation_tick(), 0.);
        assert_eq!(scene.effect_playback_seq.get(), sequence);
        assert_hook_frame();
    }

    #[test]
    #[ignore = "requires stock models 101/339 and H_TL03.2; set PAL4_ASSET_ROOT"]
    fn stock_field_pet_moves_and_retires_its_exact_owner() {
        use crate::openpal4::session::FieldLocomotion;

        let loader = stock_field_actor_loader();
        let mut scene = Pal4Scene::new_empty();
        let leader = load_player(&loader, Player::YunTianhe, false).unwrap();
        leader.set_enabled(true);
        leader.set_position(20., 30., 40.);
        scene.scene.add_entity(leader.clone());
        scene.players.borrow_mut()[0] = leader.clone();
        scene.player_interaction_diameters[0] = loader.actor_interaction_diameter("101");

        scene.refresh_field_pet(&loader, true, 1).unwrap();
        assert!(!scene.has_field_pet());
        scene.refresh_field_pet(&loader, true, 0).unwrap();
        let pet = scene.field_pet.as_ref().unwrap().entity.clone();
        let initial = pet.world_transform().position();
        assert_eq!([initial.x, initial.z], [20., 40.]);
        let leader_height = scene.player_interaction_diameters[0];
        assert_ne!(leader_height, loader.actor_interaction_diameter("339"));
        assert_eq!(initial.y, 30. + leader_height);
        scene.update_field_pet(0.25, FieldLocomotion::Run);
        assert_eq!(pet.position_x(), 20.);

        leader.set_position(500., 30., 40.);
        scene.update_field_pet(0.25, FieldLocomotion::Run);
        assert!((pet.position_x() - 62.25).abs() < 0.001);
        assert_eq!(pet.world_transform().position().y, initial.y);
        scene.update_field_pet(0.25, FieldLocomotion::Walk);
        assert!((pet.position_x() - 82.25).abs() < 0.001);
        scene.update_field_pet(0.25, FieldLocomotion::Fast);
        assert!((pet.position_x() - 144.5).abs() < 0.001);
        leader.set_enabled(false);
        scene.update_field_pet(0.25, FieldLocomotion::Run);
        assert!((pet.position_x() - 144.5).abs() < 0.001);
        leader.set_enabled(true);

        // Stock 339 has no hand hook. Exercise hand ownership with its real chest socket.
        let hook =
            super::super::combat::presentation::find_eft_socket(&pet, "hook_ef_chest").unwrap();
        let effects = FieldEffects::new(&loader, scene.effect_playback_seq.clone());
        let tag = actor_hand_effect_tag(&pet, true);
        assert!(effects.player.borrow_mut().play_actor_hook_effect(
            &tag,
            "H_TL03.2",
            hook,
            &scene.scene,
            &loader
        ));
        *scene.field_effects.get_mut() = Some(effects.clone());
        leader.set_position(500., 55., 75.);
        scene.reanchor_field_pet();
        let anchored = pet.world_transform().position();
        assert_eq!([anchored.x, anchored.z], [500., 75.]);
        assert_eq!(anchored.y, 55. + leader_height);
        assert_eq!(
            scene.field_pet.as_ref().unwrap().entity.ptr_value(),
            pet.ptr_value()
        );
        assert!(effects.player.borrow().has_tag(&tag));
        leader.set_position(900., 55., 75.);
        scene.update_field_pet(0.25, FieldLocomotion::Run);
        assert!((pet.position_x() - 542.25).abs() < 0.001);
        assert_eq!(pet.world_transform().position().y, anchored.y);

        let frame = *effects
            .player
            .borrow()
            .tag_root_frame(&tag)
            .unwrap()
            .floats();
        scene.refresh_field_pet(&loader, true, 1).unwrap();
        assert!(!scene.has_field_pet());
        assert!(
            scene
                .scene
                .root_entities()
                .iter()
                .all(|entity| entity.ptr_value() != pet.ptr_value())
        );
        assert!(!effects.player.borrow().has_tag(&tag));
        assert_eq!(
            effects
                .player
                .borrow()
                .effect_root_frame("H_TL03.2")
                .unwrap()
                .floats(),
            &frame,
        );

        scene.refresh_field_pet(&loader, true, 0).unwrap();
        let replacement = &scene.field_pet.as_ref().unwrap().entity;
        assert_ne!(replacement.ptr_value(), pet.ptr_value());
        assert_eq!(replacement.position_x(), 900.);
        scene.refresh_field_pet(&loader, false, 0).unwrap();
        assert!(!scene.has_field_pet());
    }

    #[cfg(vulkan)]
    #[test]
    #[ignore = "requires original PAL4 weapons and reflection maps; set PAL4_ASSET_ROOT"]
    fn pal4_stock_environment_tracks_equipped_weapon_texture_replacement() {
        use super::super::object_blend::tests::eft_fixture_loader;
        use crate::programs::PAL4_ENVIRONMENT_PROGRAM;
        use radiance::components::mesh::static_mesh::StaticMeshComponent;

        let loader = eft_fixture_loader(packfs::init_virtual_fs(
            std::env::var("PAL4_ASSET_ROOT").unwrap(),
            None,
        ));
        let catalog = loader.gameplay_catalog().unwrap();
        let equipped = &catalog.equipment[&3503];
        for (model, override_name, expected) in [
            ("WTA", "", Some(("WTA1", 13_u8))),
            (
                equipped.model.as_str(),
                equipped.texture.as_str(),
                Some(("WTA2", 36)),
            ),
            ("WTA", "missing_stock_texture", Some(("WTA1", 13))),
            ("WL05", "", None),
        ] {
            let mut entities =
                vec![load_weapon_entity(&loader, model, override_name, "hook_LHWeapon").unwrap()];
            let mut found = false;
            let mut geometry_count = 0;
            while let Some(entity) = entities.pop() {
                entities.extend(entity.children());
                let Some(component) = entity.get_component(IStaticMeshComponent::uuid()) else {
                    continue;
                };
                for geometry in component
                    .inner::<StaticMeshComponent>()
                    .get_geometries()
                    .iter()
                {
                    geometry_count += 1;
                    let base = &geometry.material;
                    if base.program() != &PAL4_ENVIRONMENT_PROGRAM {
                        continue;
                    }
                    let (texture, gain) = expected.expect("unexpected weapon reflection");
                    assert_eq!(base.params().ambient[2], f32::from(gain) / 255.0);
                    assert!(
                        base.textures()[1]
                            .name()
                            .to_ascii_lowercase()
                            .ends_with("/003.png")
                    );
                    if base.textures()[0]
                        .name()
                        .split_once('|')
                        .is_some_and(|(key, _)| key.ends_with(texture))
                    {
                        found = true;
                    }
                }
            }
            assert_ne!(geometry_count, 0, "{model}");
            assert_eq!(found, expected.is_some(), "{model}/{override_name}");
        }
    }

    #[test]
    #[ignore = "requires original actors, weapons and HEFs; set PAL4_ASSET_ROOT"]
    fn stock_field_action_weapons_own_and_retire_their_hefs() {
        use super::super::object_blend::tests::eft_fixture_loader;

        let data = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let catalog = Rc::new(
            super::super::gameplay::GameplayCatalog::load(&packfs::init_virtual_fs(&data, None))
                .unwrap(),
        );
        let mut vfs = mini_fs::MiniFs::new(false);
        for (dir, archive) in [
            ("PALActor", "PALActor.cpk"),
            ("PALWeapon", "palweapon.cpk"),
            ("effect/Effect", "Effect.cpk"),
        ] {
            vfs = vfs.mount(
                &format!("/gamedata/{dir}"),
                packfs::cpk::CpkFs::new(data.join("gamedata").join(archive)).unwrap(),
            );
        }
        let loader = eft_fixture_loader(vfs);
        let mut session = Pal4Session::new();
        session.install_catalog(catalog.clone()).unwrap();
        let state = session.state_mut();
        state.grant_smith_system(true, true, true, true);
        state.add_prescription(8162);
        state.add_money(100_000);
        for (role, weapon) in [3505, 3530].into_iter().enumerate() {
            state.player_mut(role).in_team = true;
            state.set_player_level(role, 30, &catalog).unwrap();
            state.add_equipment(weapon, 1);
            state.equip_from_inventory(role, weapon, &catalog).unwrap();
            for &(id, count) in &catalog.prescriptions[&8162].materials {
                if id > 0 && count > 0 {
                    state.add_property(id, count, &catalog).unwrap();
                }
            }
            assert!(state.apply_smith_to_equipped(role, 0, 8162, &catalog, &loader.crt_random()));
        }

        let mut scene = Pal4Scene::new_empty();
        for slot in 0..2 {
            let actor = load_player(&loader, scene.get_player_metadata(slot), false).unwrap();
            actor.set_visible(true);
            actor.set_enabled(true);
            scene.scene.add_entity(actor.clone());
            scene.players.borrow_mut()[slot] = actor;
        }
        scene.scene.load();
        // M06::func7001 passes this spelling through giPlayerCurrentDoAction.
        let clip = "z03";
        scene.get_player_controller(0).unwrap().play_animation(
            loader.load_anm("101", clip).unwrap(),
            loader.load_amf("101", clip),
            Pal4ActorAnimationConfig::from_script_flag(1),
        );
        scene.update_action_weapons(&loader, &session, 0, clip);
        scene.update_action_weapons(&loader, &session, 1, "Z05");
        let hands = |scene: &Pal4Scene, slot: usize| {
            scene.field_weapons.borrow()[slot]
                .iter()
                .map(|weapon| weapon.socket.name())
                .collect::<Vec<_>>()
        };
        assert_eq!(hands(&scene, 0), ["hook_LHWeapon"]);
        assert_eq!(hands(&scene, 1), ["hook_LHWeapon", "hook_RHWeapon"]);
        for weapon in scene.field_weapons.borrow().iter().flatten() {
            let mount = find_eft_socket(&weapon.model, "hook_hand").unwrap();
            let offset = Vec3::sub(
                &mount.world_transform().position(),
                &weapon.socket.world_transform().position(),
            );
            assert!(
                offset.norm() < 0.001,
                "misaligned field weapon grip: {offset:?}"
            );
        }
        let effects = |scene: &Pal4Scene, ribbon: bool, pass: u8| {
            scene
                .scene
                .root_entities()
                .into_iter()
                .filter(|root| {
                    let name = root.name();
                    name.starts_with("eft-quads-")
                        && name.starts_with("eft-quads-weapon-") == ribbon
                        && root
                            .get_rendering_component()
                            .and_then(|rendering| rendering.transparent_order(0))
                            .is_some_and(|(draw_pass, _)| draw_pass == pass)
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(effects(&scene, false, 0).len(), 3);
        assert!(!effects(&scene, true, 0).is_empty());
        scene.tick_field_effects(0.1, &mut |_| {});
        assert!(
            effects(&scene, false, 0)
                .iter()
                .all(|effect| effect.visible())
        );
        let dual_weapon = scene.field_weapons.borrow()[1][0].model.clone();

        scene.update_action_weapons(&loader, &session, 0, "z03");
        assert_eq!(effects(&scene, false, 0).len(), 3);
        assert_eq!(effects(&scene, false, 1).len(), 1);
        scene.update_action_weapons(&loader, &session, 1, "Z05_suffix");
        assert!(hands(&scene, 1).is_empty());
        assert!(find_named_child(&scene.get_player(1), &dual_weapon.name()).is_none());
        assert_eq!(effects(&scene, false, 0).len(), 1);
        assert_eq!(effects(&scene, false, 1).len(), 3);

        for (visible, blend, retired) in [
            (true, false, 5),
            (false, false, 7),
            (true, true, 9),
            (false, true, 11),
        ] {
            scene.update_action_weapons(&loader, &session, 1, "Z05");
            assert_eq!(effects(&scene, false, 0).len(), 3);
            let actor = scene.get_player(1);
            if blend {
                scene.set_actor_visible_with_removal(&actor, visible);
            } else {
                scene.set_script_player_visible(1, visible);
            }
            assert_eq!(actor.visible(), visible);
            assert!(hands(&scene, 1).is_empty());
            assert_eq!(hands(&scene, 0), ["hook_LHWeapon"]);
            assert_eq!(effects(&scene, false, 0).len(), 1);
            assert_eq!(effects(&scene, false, 1).len(), retired);
        }

        scene.set_script_player_visible(1, true);
        scene.update_action_weapons(&loader, &session, 1, "Z05");
        scene.start_script_player_motion(1, Pal4ActorAnimation::Walk);
        assert!(hands(&scene, 1).is_empty());
        assert_eq!(effects(&scene, false, 0).len(), 1);
        assert_eq!(effects(&scene, false, 1).len(), 13);

        scene
            .reload_player_costume(&loader, 0, true)
            .unwrap()
            .unwrap();
        assert!(hands(&scene, 0).is_empty());
        assert!(effects(&scene, false, 0).is_empty());
        assert_eq!(effects(&scene, false, 1).len(), 14);
        assert!(effects(&scene, true, 0).is_empty());
        scene.tick_field_effects(30., &mut |_| {});
        assert!(effects(&scene, false, 1).is_empty());
        assert!(effects(&scene, true, 1).is_empty());
    }

    #[test]
    #[ignore = "requires original party actor assets; set PAL4_ASSET_ROOT"]
    fn party_shadow_toggle_is_actor_scoped_and_resets_on_replacement() {
        use super::super::object_blend::tests::eft_fixture_loader;

        let data =
            std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap()).join("gamedata");
        let loader = eft_fixture_loader(mini_fs::MiniFs::new(false).mount(
            "/gamedata/PALActor",
            mini_fs::LocalFs::new(&data.join("PALActor")),
        ));
        let mut scene = Pal4Scene::new_empty();
        let tianhe = load_player(&loader, Player::YunTianhe, false).unwrap();
        let lingsha = load_player(&loader, Player::HanLingsha, false).unwrap();
        lingsha.set_visible(false);
        let npc = loader.load_actor("NPC", "101", None).unwrap();
        npc.add_tag(TAG_NPC);
        for actor in [&tianhe, &lingsha, &npc] {
            scene.scene.add_entity(actor.clone());
        }
        scene.players.borrow_mut()[..2].clone_from_slice(&[tianhe.clone(), lingsha.clone()]);
        let disabled = |actor: &ComRc<IEntity>| {
            actor
                .inner::<CoreEntity>()
                .user_data::<FieldShadowDisabled>()
                .is_some()
        };

        scene.set_party_shadows_enabled(false);
        assert!(disabled(&tianhe));
        assert!(disabled(&lingsha));
        assert!(!disabled(&npc));

        scene.set_script_player_visible(0, true);
        assert!(!disabled(&tianhe));
        assert!(disabled(&lingsha));

        scene.set_party_shadows_enabled(false);
        scene
            .reload_player_costume(&loader, 0, true)
            .unwrap()
            .unwrap();
        let replacement = scene.get_player(0);
        assert_ne!(replacement.ptr_value(), tianhe.ptr_value());
        assert!(!disabled(&replacement));
        assert!(disabled(&lingsha));

        scene.set_party_shadows_enabled(true);
        assert!(!disabled(&lingsha));
        assert!(!disabled(&replacement));
    }

    #[test]
    #[ignore = "requires original actors 101/102 and EFTs; set PAL4_ASSET_ROOT"]
    fn stock_player_costume_reload_drains_only_on_model_change() {
        use super::super::object_blend::tests::eft_fixture_loader;

        let data =
            std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap()).join("gamedata");
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false)
                .mount(
                    "/gamedata/PALActor",
                    mini_fs::LocalFs::new(&data.join("PALActor")),
                )
                .mount(
                    "/gamedata/effect/Effect",
                    mini_fs::LocalFs::new(&data.join("effect/Effect")),
                ),
        );
        let mut scene = Pal4Scene::new_empty();
        let original = load_player(&loader, Player::YunTianhe, false).unwrap();
        scene.players.borrow_mut()[0] = original.clone();
        let party_root = CoreEntity::create("PartyRoot".into(), true);
        let same_named_prop = CoreEntity::create(original.name(), true);
        party_root.attach(same_named_prop.clone());
        party_root.attach(original.clone());
        scene.scene.add_entity(party_root.clone());
        scene.party_root = Some(party_root.clone());
        original
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(40., 20., -17.))
            .rotate_axis_angle_local(&Vec3::UP, 0.6);
        party_root.update_world_transform(&Transform::new());

        scene.set_script_player_visible(0, true);
        scene.attach_script_bottom_effect(&loader, &original, "H_138_1", -1);
        let bottom_tag = script_bottom_effect_tag(&original);
        let group = scene.field_effects.borrow().as_ref().unwrap().clone();
        assert!(group.player.borrow().has_tag(&bottom_tag));
        scene.set_script_player_visible(0, false);
        assert!(group.player.borrow().has_tag(&bottom_tag));
        scene.detach_script_bottom_effect(&original);
        assert!(!group.player.borrow().has_tag(&bottom_tag));
        scene.set_script_player_visible(0, true);
        scene.attach_script_bottom_effect(&loader, &original, "H_138_1", -1);
        scene.set_script_player_visible(0, false);

        scene.attach_script_hand_effect(&loader, &original, "H_TL03.2", true);
        let tag = actor_hand_effect_tag(&original, true);
        let frame = *group.player.borrow().tag_root_frame(&tag).unwrap().floats();
        assert!(
            scene
                .reload_player_costume(&loader, 0, false)
                .unwrap()
                .is_none()
        );
        assert!(group.player.borrow().has_tag(&tag));
        assert!(group.player.borrow().has_tag(&bottom_tag));
        assert_eq!(scene.get_player(0).ptr_value(), original.ptr_value());

        scene
            .reload_player_costume(&loader, 0, true)
            .unwrap()
            .unwrap();
        let replacement = scene.get_player(0);
        let controller = scene.get_player_controller(0).unwrap();
        assert_eq!(
            controller
                .inner::<Pal4ActorAnimationController>()
                .model_asset()
                .0,
            "102"
        );
        assert!(!replacement.visible());
        assert!(!replacement.enabled());
        assert_eq!(
            replacement.world_transform().matrix().floats(),
            original.world_transform().matrix().floats()
        );
        assert_eq!(
            party_root.children()[0].ptr_value(),
            same_named_prop.ptr_value()
        );
        assert_eq!(
            party_root.children()[1].ptr_value(),
            replacement.ptr_value()
        );
        assert!(!group.player.borrow().has_tag(&tag));
        assert!(!group.player.borrow().has_tag(&bottom_tag));
        assert!(
            !group
                .player
                .borrow()
                .has_tag(&script_bottom_effect_tag(&replacement))
        );
        assert_eq!(
            group
                .player
                .borrow()
                .effect_root_frame("H_TL03.2")
                .unwrap()
                .floats(),
            &frame,
        );

        assert!(
            scene
                .reload_player_costume(&loader, 3, true)
                .unwrap()
                .is_none()
        );
        replacement.set_enabled(true);
        replacement.set_visible(true);
        scene
            .reload_player_costume(&loader, 0, false)
            .unwrap()
            .unwrap();
        let restored = scene.get_player(0);
        assert!(restored.visible());
        assert!(restored.enabled());
        assert_eq!(
            restored.world_transform().matrix().floats(),
            original.world_transform().matrix().floats()
        );
    }

    #[test]
    #[ignore = "requires original player costume models; set PAL4_ASSET_ROOT"]
    fn stock_field_scene_stages_the_selected_player_costumes() {
        let loader = stock_field_actor_loader();
        let mut outgoing = Pal4Scene::new_empty();
        let lingsha = load_player(&loader, Player::HanLingsha, false).unwrap();
        outgoing.scene.add_entity(lingsha.clone());
        outgoing.players.borrow_mut()[1] = lingsha;
        outgoing
            .reload_player_costume(&loader, 1, true)
            .unwrap()
            .unwrap();

        let mut staging = Pal4SceneLoader::new(
            loader,
            Rc::new(RefCell::new(StockFieldInput)),
            "M09".into(),
            "1".into(),
            String::new(),
            None,
        )
        .with_player_costumes(outgoing.alternate_player_costumes());
        staging.scene = Some(CoreScene::create());
        staging.stage_players_events_controller().unwrap();
        let players = staging.players.as_ref().unwrap().borrow();
        let models = players.each_ref().map(|entity| {
            assert!(!entity.visible());
            assert!(!entity.enabled());
            actor_animation_controller(entity)
                .unwrap()
                .inner::<Pal4ActorAnimationController>()
                .model_asset()
                .0
                .to_owned()
        });
        assert_eq!(models, ["101", "104", "106", "105"]);
        assert_ne!(players[1].ptr_value(), outgoing.get_player(1).ptr_value());
    }

    #[test]
    #[ignore = "requires original actor 106, H_TL03.2 and H_138_1; set PAL4_ASSET_ROOT"]
    fn stock_field_hand_effects_follow_hooks_and_drain_independent_slots() {
        use super::super::{
            combat::presentation::find_eft_socket, object_blend::tests::eft_fixture_loader,
        };

        let data =
            std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap()).join("gamedata");
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false)
                .mount(
                    "/gamedata/PALActor",
                    mini_fs::LocalFs::new(&data.join("PALActor")),
                )
                .mount(
                    "/gamedata/effect/Effect",
                    mini_fs::LocalFs::new(&data.join("effect/Effect")),
                ),
        );
        let mut scene = Pal4Scene::new_empty();
        let actor = loader.load_actor("LiuMengli", "106", None).unwrap();
        scene.players.borrow_mut()[2] = actor.clone();
        scene.scene.add_entity(actor.clone());
        let right = find_eft_socket(&actor, "hook_ef_rhand").unwrap();
        let left = find_eft_socket(&actor, "hook_ef_lhand").unwrap();
        let expected = |hook: &ComRc<IEntity>| {
            *hook
                .world_transform()
                .translate_local(&Vec3::new(0., 1., 1.))
                .matrix()
                .floats()
        };
        let right_tag = actor_hand_effect_tag(&actor, false);
        let left_tag = actor_hand_effect_tag(&actor, true);
        actor.update_world_transform(&Transform::new());
        assert_ne!(expected(&left), expected(&right));

        scene.attach_script_hand_effect(&loader, &actor, "H_TL03.2", true);
        scene.attach_script_hand_effect(&loader, &actor, "H_138_1", false);
        let group = scene.field_effects.borrow().as_ref().unwrap().clone();
        let attached = |tag| *group.player.borrow().tag_root_frame(tag).unwrap().floats();
        assert_eq!(attached(&left_tag), expected(&left));
        assert_eq!(attached(&right_tag), expected(&right));

        actor
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(40., 20., -17.));
        actor.update_world_transform(&Transform::new());
        let left_tail = attached(&left_tag);
        assert_eq!(left_tail, expected(&left));
        scene.attach_script_hand_effect(&loader, &actor, "H_TL03.2", true);
        assert!(!loader.released_effect_roots.borrow_mut().take("H_TL03.2"));

        actor
            .transform()
            .borrow_mut()
            .rotate_axis_angle_local(&Vec3::UP, 0.6);
        actor.update_world_transform(&Transform::new());
        assert_eq!(attached(&left_tag), expected(&left));
        assert_eq!(attached(&right_tag), expected(&right));
        assert_ne!(left_tail, attached(&left_tag));
        assert_eq!(
            group
                .player
                .borrow()
                .effect_root_frame("H_TL03.2")
                .unwrap()
                .floats(),
            &left_tail
        );

        scene.detach_script_hand_effects(&actor);
        assert!(!group.player.borrow().has_tag(&left_tag));
        assert!(!group.player.borrow().has_tag(&right_tag));
        for _ in 0..600 {
            scene.tick_field_effects(1. / 30., &mut |_| {});
        }
        let mut released = loader.released_effect_roots.borrow_mut();
        assert!(released.take("H_TL03.2"));
        assert!(released.take("H_TL03.2"));
        assert!(!released.take("H_TL03.2"));
        assert!(released.take("H_138_1"));
        drop(released);

        for visible in [false, true] {
            scene.attach_script_hand_effect(&loader, &actor, "H_TL03.2", true);
            scene.attach_script_hand_effect(&loader, &actor, "H_138_1", false);
            let frame = attached(&left_tag);
            scene.set_script_actor_visible(&actor, visible);
            assert_eq!(actor.visible(), visible);
            assert_eq!(actor.enabled(), visible);
            let player = group.player.borrow();
            assert!(!player.has_tag(&left_tag));
            assert!(!player.has_tag(&right_tag));
            assert_eq!(
                player.effect_root_frame("H_TL03.2").unwrap().floats(),
                &frame
            );
        }

        let incoming = loader.load_actor("incoming", "106", None).unwrap();
        scene.players.borrow_mut()[1] = incoming.clone();
        scene.scene.add_entity(incoming.clone());
        scene.attach_script_hand_effect(&loader, &actor, "H_TL03.2", true);
        scene.attach_script_hand_effect(&loader, &incoming, "H_138_1", false);
        let incoming_tag = actor_hand_effect_tag(&incoming, false);
        for (next, in_team) in [(2, true), (1, false)] {
            scene.set_active_leader(2, next, in_team);
            assert!(group.player.borrow().has_tag(&left_tag));
        }
        scene.set_active_leader(2, 1, true);
        assert!(!group.player.borrow().has_tag(&left_tag));
        assert!(group.player.borrow().has_tag(&incoming_tag));

        actor.add_tag(TAG_MONSTER);
        for (visible, reinsert, retains_slot) in [
            (true, false, true),
            (true, true, false),
            (false, false, false),
        ] {
            scene.attach_script_hand_effect(&loader, &actor, "H_TL03.2", true);
            scene.set_monster_entity_visible(&actor, visible, reinsert);
            assert_eq!(actor.visible(), visible);
            assert_eq!(actor.enabled(), visible);
            assert_eq!(group.player.borrow().has_tag(&left_tag), retains_slot);
        }
    }

    #[test]
    #[ignore = "requires extracted original H_190.eft; set PAL4_ASSET_ROOT"]
    fn field_effects_pause_under_property_and_save_until_adventure_resumes() {
        let loader = field_script_effect_fixture(&["H_190"]);
        for field_save in [true, false] {
            let scene = Pal4Scene::new_empty();
            let mut session = Pal4Session::new();
            session.set_menu_host_available(true);
            session.state_mut().set_player_locked(false);
            scene.play_script_effect(&loader, "H_190", 0, Vec3::new_zeros());
            let before = *loader.crt_random().state();
            let assert_paused = |session: &Pal4Session| {
                scene.advance_field_effects(1.0, session);
                assert!(!loader.released_effect_roots.borrow_mut().take("H_190"));
                assert_eq!(*loader.crt_random().state(), before);
            };
            if field_save {
                assert!(session.request_field_save());
            } else {
                session.state_mut().grant_menu(1, true);
                session.state_mut().grant_menu(6, true);
                assert!(session.request_menu(1, false));
                assert_paused(&session);
                assert!(session.request_portable_save());
            }
            assert_paused(&session);
            session.close_menu();
            if !field_save {
                assert_eq!(session.menu_tab(), Some(1));
                assert_paused(&session);
                session.close_menu();
            }
            scene.advance_field_effects(0.0, &session);
            assert!(loader.released_effect_roots.borrow_mut().take("H_190"));
        }
    }

    #[test]
    #[ignore = "requires original HW_XS013.eft and textures; set PAL4_ASSET_ROOT"]
    fn field_save_draws_ready_thunder_without_advancing_field_effects() {
        use super::super::object_blend::tests::eft_fixture_loader;

        let assets = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata/effect/Effect");
        let vfs = mini_fs::MiniFs::new(false)
            .mount("/gamedata/effect/Effect", mini_fs::LocalFs::new(assets));
        let loader = eft_fixture_loader(vfs);
        let scene = Pal4Scene::new_empty();
        let mut session = Pal4Session::new();
        session.set_menu_host_available(true);
        session.state_mut().set_player_locked(false);
        session.state_mut().grant_menu(1, true);
        session.state_mut().grant_menu(6, true);
        let name = "HW_XS013";
        scene.play_script_effect(&loader, name, 1, Vec3::new_zeros());
        let random = loader.crt_random();
        let seed = 0x18d70e33;
        // Warm up the authored Show tasks and land on the Thunder refresh boundary.
        let expected = (0..20)
            .find_map(|_| {
                scene.advance_field_effects(0.025, &session);
                *random.state() = seed;
                scene
                    .field_effects
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .player
                    .borrow_mut()
                    .prepare_effect_draws(Vec3::new_zeros());
                let after = *random.state();
                (after != seed).then_some(after)
            })
            .expect("stock Thunder must reach a visible, draw-only refresh");

        assert!(session.request_field_save());
        for _ in 0..2 {
            *random.state() = seed;
            scene.advance_field_effects(10.0, &session);
            assert_eq!(
                *random.state(),
                expected,
                "save must redraw the frozen bolt"
            );
            assert!(!loader.released_effect_roots.borrow_mut().take(name));
        }
        session.close_menu();
        assert!(session.request_menu(1, false));
        *random.state() = seed;
        scene.advance_field_effects(10.0, &session);
        assert_eq!(
            *random.state(),
            seed,
            "Property must not draw field Thunder"
        );
        assert!(session.request_portable_save());
        scene.advance_field_effects(10.0, &session);
        assert_eq!(
            *random.state(),
            seed,
            "portable save draws the Property underlay"
        );
        assert!(!loader.released_effect_roots.borrow_mut().take(name));
    }

    #[test]
    #[ignore = "requires original M01/1 GameObjs.gob; set PAL4_ASSET_ROOT"]
    fn stock_field_saver_requires_examine_and_respects_height_and_activation() {
        use super::super::{platforms::tests::UnrenderedFactory, vm_context::Pal4VmContext};
        use common::store_ext::StoreExt2;
        use fileformats::{binrw::BinRead, pal4::gob::GobFile};
        use radiance::{
            application::Platform,
            audio::SoftwareAudioEngine,
            comdef::ISceneManager,
            input::{Axis, AxisState, Key, KeyState, SyntheticInputBridge},
            radiance::UiManager,
            scene::DefaultSceneManager,
        };

        struct NoInput;
        impl InputEngine for NoInput {
            fn get_key_state(&self, _: Key) -> KeyState {
                KeyState::default()
            }

            fn get_axis_state(&self, _: Axis) -> AxisState {
                AxisState::default()
            }
        }

        let stock = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
        let bytes = stock
            .read_to_end("/gamedata/scenedata/M01/1/GameObjs.gob")
            .unwrap();
        let gob = GobFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
        let (index, entry) = gob
            .entries
            .iter()
            .enumerate()
            .find(|(_, entry)| entry.name.to_string().unwrap() == "save1")
            .unwrap();
        assert_eq!(gob.header.object_types[index], GobObjectType::EFFECT);

        let mut scene = Pal4Scene::new_empty();
        scene.player_interaction_diameters[0] = 30.;
        let owner = CoreEntity::create("save1".into(), true);
        owner.add_tag(TAG_OBJECT);
        owner.add_component(
            IPal4ObjectComponent::uuid(),
            Pal4ObjectComponent::create(
                entry.clone(),
                GobObjectType::EFFECT,
                Mat44::new_identity(),
            )
            .query_interface::<IComponent>()
            .unwrap(),
        );
        scene.scene.add_entity(owner.clone());
        let mut platform = Platform::new();
        let factory = Rc::new(UnrenderedFactory(false));
        let audio = Rc::new(SoftwareAudioEngine::new_headless(44100));
        let base_input = Rc::new(RefCell::new(NoInput));
        let input = Rc::new(RefCell::new(SyntheticInputBridge::new(base_input)));
        let loader = AssetLoader::new(factory.clone(), audio.clone(), input.clone(), stock);
        let mut session = Pal4Session::new();
        session.set_menu_host_available(true);
        session.state_mut().set_player_locked(false);
        let session = Rc::new(RefCell::new(session));
        let ctx = Pal4VmContext::new(
            factory,
            loader,
            ComRc::<ISceneManager>::from_object(DefaultSceneManager::new()),
            Rc::new(UiManager::new(&mut platform)),
            input.clone(),
            audio,
            session.clone(),
            Rc::new(RefCell::new(scene)),
            Rc::default(),
            Rc::default(),
        );
        assert!(ctx.select_scene_interaction().is_none());
        input.borrow().tap(Key::F);
        owner
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(0., 500., 0.));
        owner.update_world_transform(&Transform::new());
        assert!(ctx.select_scene_interaction().is_none());
        owner
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new_zeros());
        owner.update_world_transform(&Transform::new());
        ctx.scene.borrow().enable_object("save1", false).unwrap();
        assert!(ctx.select_scene_interaction().is_none());
        ctx.scene.borrow().enable_object("save1", true).unwrap();
        let action = ctx.select_scene_interaction().unwrap();
        assert!(matches!(action, SceneInteraction::FieldSave));
        assert!(!session.borrow().field_save_active());
        let mut vm = super::super::scripting::create_script_vm(ctx);
        assert!(vm.execute_field_interaction(action).is_none());
        assert!(session.borrow().field_save_active());
    }

    #[test]
    #[ignore = "requires original M07/4 GameObjs.gob and EFT resources; set PAL4_ASSET_ROOT"]
    fn stock_m07_field_frame_mixes_bounded_dust_and_general_roots() {
        assert_stock_mixed_field_frame(
            "M07",
            "4",
            "H_077",
            &["H_165", "H_077", "H_077", "H_077", "H_077", "H_065"],
        );
    }

    #[test]
    #[ignore = "requires original M14/3 GameObjs.gob and EFT resources; set PAL4_ASSET_ROOT"]
    fn stock_m14_field_frame_mixes_bounded_walls_and_general_roots() {
        assert_stock_mixed_field_frame(
            "M14",
            "3",
            "H_187",
            &[
                &["H_058", "H_103", "H_102"][..],
                &["H_059"; 18],
                &["H_065"],
                &["H_187"; 6],
            ]
            .concat(),
        );
    }

    #[test]
    #[ignore = "requires original M14 scene assets; set PAL4_ASSET_ROOT"]
    fn stock_m14_scene_entry_isolated_effect_clocks_match_retail() {
        use super::super::object_blend::tests::Factory;
        use fileformats::pal4::gob::GobEffectProperty as Effect;
        use radiance::{application::Platform, audio::SoftwareAudioEngine, input::CoreInputEngine};

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let input = CoreInputEngine::new(&mut Platform::new());
        let loader = AssetLoader::new(
            Rc::new(Factory::default()),
            Rc::new(SoftwareAudioEngine::new_headless(44100)),
            input,
            packfs::init_virtual_fs(&root, None),
        );
        let gob = loader.load_gob("M14", "1").unwrap();
        for (name, entry_state, frame_90_state) in [
            ("effect001", 2_531_704_651, 418_032_128),
            ("effect017", 2_531_704_651, 418_032_128),
            ("effect020", 0xd25d_1a8d, 3_759_305_293),
            ("Jeffect001", 12345, 3_211_019_907),
            ("Jeffect002", 12345, 2_670_891_024),
            ("save1", 12345, 2_637_404_357),
        ] {
            let entry = gob
                .entries
                .iter()
                .find(|entry| {
                    entry
                        .name
                        .to_string()
                        .is_ok_and(|entry_name| entry_name == name)
                })
                .unwrap();
            let owner = CoreEntity::create(name.to_owned(), true);
            owner
                .transform()
                .borrow_mut()
                .set_position(&Vec3::from(entry.position));
            let scene = CoreScene::create();
            let mut player = EftCombatPlayer::new();
            let int = |key| {
                entry
                    .get_parameter(key)
                    .and_then(GobProperty::value_i32)
                    .unwrap()
            };
            let effect = entry
                .get_parameter(Effect::NAME)
                .and_then(GobProperty::value_string)
                .unwrap();
            loader.crt_random().set_seed_override(Some(12345));
            assert!(player.play_gob_effect(
                name,
                effect,
                int(Effect::TIMES),
                int(Effect::DISTANCE_CLIP) != 0,
                &owner,
                &scene,
                &loader,
            ));
            assert_eq!(
                *loader.crt_random().state(),
                entry_state,
                "M14/1 {name} entry"
            );
            for _ in 0..90 {
                player.update(1. / 30.);
            }
            assert_eq!(
                *loader.crt_random().state(),
                frame_90_state,
                "M14/1 {name} scan 90"
            );
        }
    }

    fn omit_m14_actor_bottom_roots(scene: &Pal4Scene) {
        // The retail EFFECT replay does not run actor attachments.
        let effects = scene.field_effects.borrow();
        let mut player = effects.as_ref().unwrap().player.borrow_mut();
        let actor_bottom_tags: Vec<_> = player
            .test_root_frames()
            .filter_map(|(tag, _)| tag.filter(|tag| tag.starts_with("actor-bottom:")))
            .map(str::to_owned)
            .collect();
        assert_eq!(actor_bottom_tags.len(), 16);
        for tag in actor_bottom_tags {
            player.stop_tag(&tag);
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    #[ignore = "requires original M14 scene assets; set PAL4_ASSET_ROOT"]
    fn stock_m14_mixed_effects_wait_for_explicit_ready() {
        use super::super::object_blend::tests::Factory;
        use radiance::{application::Platform, audio::SoftwareAudioEngine, input::CoreInputEngine};

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let input = CoreInputEngine::new(&mut Platform::new());
        let loader = AssetLoader::new(
            Rc::new(Factory::default()),
            Rc::new(SoftwareAudioEngine::new_headless(44100)),
            input.clone(),
            packfs::init_virtual_fs(&root, None),
        );
        let random = loader.crt_random();
        random.set_seed_override(Some(12345));
        random.set_ticks_override(31);
        let mut scene = Pal4Scene::load(&loader, input, "M14", "1", "1", None).unwrap();
        scene.waiting_for_arena_ready = true;
        let session = Pal4Session::new();
        let name = "m14-01-01";
        let hidden_tag = actor_bottom_effect_tag(&scene.get_monster(name).unwrap());
        let control_tag = actor_bottom_effect_tag(&scene.get_monster("m14-01-02").unwrap());
        let controller = object_component(&scene.get_object("autoLava").unwrap()).unwrap();
        let links = controller
            .inner::<Pal4ObjectComponent>()
            .links
            .as_ref()
            .unwrap();
        let target_eligible = |scene: &Pal4Scene| links.borrow().targets_supported(&scene.scene);
        assert!(target_eligible(&scene));
        let trigger = loader
            .load_gob("M14", "1")
            .unwrap()
            .entries
            .iter()
            .position(|entry| gob_name_key(&entry.name) == b"Jeffect002")
            .unwrap();
        let trigger_tag = format!("gob:{trigger}");
        scene.set_script_monster_visible(name, false, false);

        for scan in 1..=7 {
            scene.advance_field_effects(1. / 30., &session);
            assert_eq!(*random.state(), 12345, "pre-ready scan {scan}");
        }
        scene.waiting_for_arena_ready = false;
        let shot = EftCameraPose {
            eye: Vec3::new(-726.71594, 192.39676, 2336.2593),
            look_at: Vec3::new(-768.3422, -126.560005, 1905.0077),
            up: None,
        };
        for scan in 1..=47 {
            shot.apply_to_view(scene.scene.camera_mut().transform_mut());
            scene.advance_field_effects(1. / 30., &session);
            assert!(scene.test_field_effect_frame(&hidden_tag).is_none());
            assert!(scene.test_field_effect_frame(&control_tag).is_some());
            assert_eq!(
                scene.test_field_effect_frame(&trigger_tag).is_some(),
                scan < 35
            );
            assert_eq!(
                loader.released_effect_roots.borrow().available("462"),
                usize::from(scan == 47),
                "admitted EFT scan {scan}",
            );
            let expected_crt = match scan {
                1 => Some(1_133_909_794),
                35 => Some(115_890_112),
                47 => Some(3_699_814_617),
                _ => None,
            };
            if let Some(expected) = expected_crt {
                assert_eq!(*random.state(), expected, "admitted EFT scan {scan}");
            }
        }
        let before = *random.state();
        scene.set_script_monster_visible(name, true, false);
        assert_eq!(*random.state(), before);
        assert_eq!(loader.released_effect_roots.borrow().available("462"), 0);
        assert!(scene.test_field_effect_frame(&hidden_tag).is_some());
        shot.apply_to_view(scene.scene.camera_mut().transform_mut());
        scene.advance_field_effects(1. / 30., &session);
        assert_eq!(*random.state(), 751_005_638);
        assert!(target_eligible(&scene));
    }

    #[cfg(target_os = "windows")]
    #[test]
    #[ignore = "requires original M14 scene assets; set PAL4_ASSET_ROOT"]
    fn stock_m14_authored_effects_register_before_actor_bottom_effects() {
        use super::super::object_blend::tests::Factory;
        use radiance::{application::Platform, audio::SoftwareAudioEngine, input::CoreInputEngine};

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let input = CoreInputEngine::new(&mut Platform::new());
        for (block, authored_count, actor_names) in [
            (
                "1",
                24,
                &[
                    "m14-01-01",
                    "m14-01-02",
                    "m14-01-03",
                    "m14-01-04",
                    "m14-01-06",
                    "m14-01-07",
                    "m14-03-01",
                    "m14-03-02",
                    "m14-03-03",
                    "m14-03-04",
                    "m14-03-05",
                    "m14-04-01",
                    "m14-04-02",
                    "m14-04-03",
                    "m14-04-05",
                    "m14-06-01",
                ][..],
            ),
            ("3", 22, &[][..]),
        ] {
            let loader = AssetLoader::new(
                Rc::new(Factory::default()),
                Rc::new(SoftwareAudioEngine::new_headless(44100)),
                input.clone(),
                packfs::init_virtual_fs(&root, None),
            );
            loader.crt_random().set_seed_override(Some(12345));
            loader.crt_random().set_ticks_override(31);
            let mut scene =
                Pal4Scene::load(&loader, input.clone(), "M14", block, block, None).unwrap();
            let gob = loader.load_gob("M14", block).unwrap();
            let mut expected = Vec::new();
            for (index, entry) in gob.entries.iter().enumerate() {
                if gob.header.object_types[index] == GobObjectType::EFFECT
                    && entry.active != 0
                    && !(block == "3" && entry.name.to_string().unwrap().starts_with("wall"))
                {
                    expected.push(format!("gob:{index}"));
                }
            }
            assert_eq!(expected.len(), authored_count, "M14/{block}");
            expected.extend(
                actor_names
                    .iter()
                    .map(|name| actor_bottom_effect_tag(&scene.get_monster(name).unwrap())),
            );

            let group = scene.field_effects.borrow();
            let player = group.as_ref().unwrap().player.borrow();
            let mut actual: Vec<_> = player.test_root_registrations().collect();
            actual.sort_unstable_by_key(|&(order, _)| order);
            assert!(actual.windows(2).all(|pair| pair[0].0 < pair[1].0));
            assert_eq!(
                actual
                    .iter()
                    .map(|&(_, tag)| tag.unwrap())
                    .collect::<Vec<_>>(),
                expected.iter().map(String::as_str).collect::<Vec<_>>(),
                "M14/{block} startup roots in shared poll order",
            );

            drop(player);
            drop(group);
            assert_eq!(*loader.crt_random().state(), 12345, "M14/{block} startup");
            if block == "3" {
                continue;
            }
            let session = Pal4Session::new();
            let view = scene.scene.camera().transform().clone();
            let actors: Vec<_> = actor_names
                .iter()
                .map(|name| {
                    let entity = scene.get_monster(name).unwrap();
                    let armature = object_armature(&entity).unwrap();
                    (entity, armature.query_interface::<IComponent>().unwrap())
                })
                .collect();
            for scan in 1..=90 {
                for (entity, armature) in &actors {
                    armature.on_updating(1. / 30.);
                    entity.update_world_transform(&Transform::new());
                }
                *scene.scene.camera_mut().transform_mut() = view.clone();
                scene.advance_field_effects(1. / 30., &session);
                let expected = match scan {
                    1 => Some(2_663_410_921),
                    2 => Some(3_157_501_315),
                    3 => Some(4_215_143_639),
                    90 => Some(2_252_093_992),
                    _ => None,
                };
                if let Some(expected) = expected {
                    assert_eq!(*loader.crt_random().state(), expected, "M14/1 scan {scan}");
                }
            }
            let group = scene.field_effects.borrow();
            let player = group.as_ref().unwrap().player.borrow();
            assert_eq!(
                player
                    .test_root_frames()
                    .filter(|(tag, _)| tag.is_some_and(|tag| tag.starts_with("actor-bottom:")))
                    .count(),
                actor_names.len(),
            );
            drop(player);
            drop(group);

            let actors = [("m14-04-05", "462"), ("m14-06-01", "464")];
            for (name, _) in actors {
                scene.set_script_monster_visible(name, false, true);
            }
            for scan in 1..=47 {
                *scene.scene.camera_mut().transform_mut() = view.clone();
                scene.advance_field_effects(1. / 30., &session);
                for (_, model) in actors {
                    assert_eq!(
                        loader.released_effect_roots.borrow().available(model),
                        usize::from(scan == 47),
                        "{model} drain scan {scan}",
                    );
                }
            }
            for (name, model) in actors {
                let before = *loader.crt_random().state();
                scene.set_script_monster_visible(name, true, true);
                assert_eq!(loader.released_effect_roots.borrow().available(model), 0);
                assert_eq!(*loader.crt_random().state(), before, "{model} cache hit");
                let tag = actor_bottom_effect_tag(&scene.get_monster(name).unwrap());
                assert!(scene.test_field_effect_frame(&tag).is_some());
            }
        }
    }

    #[test]
    #[ignore = "requires original M14 scene assets; set PAL4_ASSET_ROOT"]
    fn stock_m14_scene_entry_starts_authored_general_effect_roots() {
        use super::super::object_blend::tests::Factory;
        use radiance::{application::Platform, audio::SoftwareAudioEngine, input::CoreInputEngine};

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let input = CoreInputEngine::new(&mut Platform::new());
        for (block, expected_roots) in [("1", 24), ("3", 22)] {
            let loader = AssetLoader::new(
                Rc::new(Factory::default()),
                Rc::new(SoftwareAudioEngine::new_headless(44100)),
                input.clone(),
                packfs::init_virtual_fs(&root, None),
            );
            loader.crt_random().set_seed_override(Some(12345));
            loader.crt_random().set_ticks_override(31);
            let scene = Pal4Scene::load(&loader, input.clone(), "M14", block, block, None).unwrap();
            assert_eq!(*loader.crt_random().state(), 12345, "M14/{block} entry CRT");
            let gob = loader.load_gob("M14", block).unwrap();
            let group = scene.field_effects.borrow();
            let player = group.as_ref().unwrap().player.borrow();
            let mut count = 0;
            for (index, entry) in gob.entries.iter().enumerate() {
                if gob.header.object_types[index] != GobObjectType::EFFECT || entry.active == 0 {
                    continue;
                }
                let name = entry.name.to_string().unwrap();
                if block == "3" && name.starts_with("wall") {
                    continue;
                }
                assert_eq!(
                    player.tag_root_frames(&format!("gob:{index}")).len(),
                    1,
                    "M14/{block} {name}"
                );
                count += 1;
            }
            assert_eq!(count, expected_roots, "M14/{block}");
            drop(player);
            drop(group);

            if block == "1" {
                omit_m14_actor_bottom_roots(&scene);
                let session = Pal4Session::new();
                for scan in 1..=90 {
                    scene.advance_field_effects(1. / 30., &session);
                    let expected = match scan {
                        1 => Some(1_574_753_910),
                        2 => Some(2_278_823_605),
                        3 => Some(3_195_729_176),
                        90 => Some(193_207_984),
                        _ => None,
                    };
                    if let Some(expected) = expected {
                        assert_eq!(*loader.crt_random().state(), expected, "M14/1 scan {scan}");
                    }
                }
            }
            if block == "3" {
                let mut session = Pal4Session::new();
                let target = Vec3::new(100., 200., 300.);
                session.state_mut().set_camera_target(Some(target));
                let initial_view = scene.scene.camera().transform().clone();
                let initial_eye = initial_view.position();
                let mut first_translation = None;
                for scan in 1..=90 {
                    *scene.scene.camera_mut().transform_mut() = initial_view.clone();
                    scene.advance_field_effects(1. / 30., &session);
                    let eye = scene.scene.camera().transform().position();
                    let offset = Vec3::sub(&eye, &initial_eye);
                    if offset.norm2() > 0. {
                        first_translation.get_or_insert((scan, [offset.x, offset.y, offset.z]));
                    }
                    let current = session.state().camera_target().unwrap();
                    assert_eq!(
                        [current.x, current.y, current.z],
                        [target.x, target.y, target.z]
                    );
                }
                assert_eq!(first_translation, Some((15, [0., 1., 1.])));
                assert_eq!(*loader.crt_random().state(), 2_434_049_687);
            }
        }
    }

    #[test]
    #[ignore = "requires original M14/3 platform assets; set PAL4_ASSET_ROOT"]
    fn stock_m14_float_entry_starts_task_16_at_the_native_boundary() {
        use super::super::{
            platforms::tests::UnrenderedFactory, scripting::create_script_vm,
            vm_context::Pal4VmContext,
        };
        use radiance::{
            application::Platform, audio::SoftwareAudioEngine, comdef::ISceneManager,
            input::CoreInputEngine, radiance::UiManager, scene::DefaultSceneManager,
        };

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let mut platform = Platform::new();
        let input = CoreInputEngine::new(&mut platform);
        let factory = Rc::new(UnrenderedFactory(true));
        let audio = Rc::new(SoftwareAudioEngine::new_headless(44100));
        let loader = AssetLoader::new(
            factory.clone(),
            audio.clone(),
            input.clone(),
            packfs::init_virtual_fs(&root, None),
        );
        let field = Pal4Scene::load(&loader, input.clone(), "M14", "3", "3", None).unwrap();
        let session = Rc::new(RefCell::new(Pal4Session::new()));
        field
            .game_context
            .as_ref()
            .unwrap()
            .inner::<Pal4GameContext>()
            .set_session(Rc::downgrade(&session));
        let manager = ComRc::<ISceneManager>::from_object(DefaultSceneManager::new());
        manager.push_scene(field.scene.clone());
        let field = Rc::new(RefCell::new(field));
        let mut vm = create_script_vm(Pal4VmContext::new(
            factory,
            loader,
            manager,
            Rc::new(UiManager::new(&mut platform)),
            input,
            audio,
            session,
            field.clone(),
            Rc::default(),
            Rc::default(),
        ));
        vm.vm_context_mut().note_block_loaded("M14");

        let probe = Vec3::new(12345., 23456., 34567.);
        let floats = (1..=8)
            .map(|index| {
                let entity = field
                    .borrow()
                    .get_object(&format!("trans{index:02}"))
                    .unwrap();
                let component = object_component(&entity).unwrap();
                let object = component.inner::<Pal4ObjectComponent>();
                assert!(object.platform.get(), "{} was not admitted", entity.name());
                entity.transform().borrow_mut().set_position(&probe);
                entity
            })
            .collect::<Vec<_>>();
        for scan in 1..=6 {
            vm.tick_world_gobs(0.25, 0., 0., false);
            for entity in &floats {
                let pose = entity.transform().borrow().position();
                assert_eq!(
                    pose.x == probe.x,
                    scan < 6,
                    "{} task-16 start, scan {scan}",
                    entity.name()
                );
            }
        }
    }

    fn assert_stock_mixed_field_frame(map: &str, block_id: &str, bounded: &str, expected: &[&str]) {
        use super::super::{
            object_blend::tests::eft_fixture_loader,
            world_effect::{FieldEffectPass, ObjectEffect, advance_scene_effects},
        };
        use common::store_ext::StoreExt2;
        use fileformats::pal4::gob::GobEffectProperty;

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let stock = packfs::init_virtual_fs(&root, None);
        let block_path = format!("/gamedata/scenedata/{map}/{block_id}");
        let mut block = mini_fs::RamFs::new();
        block.touch(
            "GameObjs.gob",
            stock
                .read_to_end(format!("{block_path}/GameObjs.gob"))
                .unwrap(),
        );
        let effects = std::path::Path::new(&root).join("gamedata/effect/Effect");
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false)
                .mount(&block_path, block)
                .mount(
                    "/gamedata/effect/script",
                    mini_fs::LocalFs::new(effects.join("script")),
                )
                .mount(
                    "/gamedata/effect/tex",
                    mini_fs::LocalFs::new(effects.join("tex")),
                )
                .mount("/gamedata/effect/Effect", mini_fs::LocalFs::new(&effects)),
        );
        let gob = loader.load_gob(map, block_id).unwrap();
        let scene = Pal4Scene::new_empty();
        let group = FieldEffects::new(&loader, scene.effect_playback_seq.clone());
        *scene.field_effects.borrow_mut() = Some(group.clone());
        let random = loader.crt_random();
        random.set_seed_override(Some(1));

        let mut names = Vec::new();
        let mut owners = Vec::new();
        let mut generic_ranges = Vec::new();
        for (index, entry) in gob.entries.iter().enumerate() {
            if gob.header.object_types[index] != GobObjectType::EFFECT || entry.active == 0 {
                continue;
            }
            let Some(name) = entry
                .get_parameter(GobEffectProperty::NAME)
                .and_then(|value| value.value_string())
            else {
                continue;
            };
            if !expected.contains(&name) {
                continue;
            }
            let owner = CoreEntity::create(entry.name.to_string().unwrap(), true);
            owner
                .transform()
                .borrow_mut()
                .set_position(&Vec3::from(entry.position));
            let mut effect = ObjectEffect::load(entry, index, &loader, || group.clone())
                .unwrap_or_else(|| panic!("could not load stock {name} on {}", owner.name()));
            assert_eq!(effect.is_bounded(), name == bounded);
            let start = scene.effect_playback_seq.get();
            effect.set_scene_active(&scene.scene, &owner, true, &scene.effect_playback_seq);
            if !effect.is_bounded() {
                generic_ranges.push(start..scene.effect_playback_seq.get());
            }
            names.push(name);
            owners.push((owner, RefCell::new(effect)));
        }
        assert_eq!(names, expected);

        let mut cutoffs = Vec::new();
        let mut bounded_births = false;
        for frame in 0..15 {
            advance_scene_effects(
                owners
                    .iter()
                    .map(|(owner, effect)| (owner, effect.borrow_mut())),
                0.05,
                &scene.effect_playback_seq,
                |run| {
                    scene.tick_field_effects(0.05, &mut |pass| {
                        if let FieldEffectPass::RootTasksBefore(before) = pass
                            && frame == 0
                            && before != u64::MAX
                        {
                            cutoffs.push(before);
                        }
                        if matches!(pass, FieldEffectPass::ObjectsBefore(_)) {
                            let before = *random.state();
                            run(pass);
                            bounded_births |= *random.state() != before;
                        } else {
                            run(pass);
                        }
                    })
                },
            );
        }
        assert_eq!(cutoffs.len(), generic_ranges.len());
        for (order, range) in cutoffs.into_iter().zip(generic_ranges) {
            assert!(range.contains(&order));
        }
        assert!(bounded_births);
    }

    #[test]
    #[ignore = "requires original M16/1 GameObjs.gob and H_075 resources; set PAL4_ASSET_ROOT"]
    fn stock_h075_gob_replaces_and_drains_its_live_frame_root() {
        use super::super::{object_blend::tests::eft_fixture_loader, world_effect::ObjectEffect};
        use common::store_ext::StoreExt2;

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let stock = packfs::init_virtual_fs(&root, None);
        let mut block = mini_fs::RamFs::new();
        block.touch(
            "GameObjs.gob",
            stock
                .read_to_end("/gamedata/scenedata/M16/1/GameObjs.gob")
                .unwrap(),
        );
        let effects = std::path::Path::new(&root).join("gamedata/effect/Effect");
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false)
                .mount("/gamedata/scenedata/M16/1", block)
                .mount("/gamedata/effect/Effect", mini_fs::LocalFs::new(&effects)),
        );
        let gob = loader.load_gob("M16", "1").unwrap();
        let (index, entry) = gob
            .entries
            .iter()
            .enumerate()
            .find(|(_, entry)| entry.name.to_string().unwrap() == "effect002")
            .unwrap();
        assert_eq!(gob.header.object_types[index], GobObjectType::EFFECT);
        assert_ne!(entry.active, 0);

        let scene = Pal4Scene::new_empty();
        let group = FieldEffects::new(&loader, scene.effect_playback_seq.clone());
        *scene.field_effects.borrow_mut() = Some(group.clone());
        let owner = CoreEntity::create("effect002".to_string(), true);
        owner.add_tag(TAG_OBJECT);
        owner
            .transform()
            .borrow_mut()
            .set_position(&Vec3::from(entry.position));
        let component = Pal4ObjectComponent::create(
            entry.clone(),
            GobObjectType::EFFECT,
            *owner.transform().borrow().matrix(),
        );
        let effect = ObjectEffect::load(entry, index, &loader, || group.clone()).unwrap();
        assert!(effect.is_stored());
        *component.inner::<Pal4ObjectComponent>().effect.borrow_mut() = Some(effect);
        owner.add_component(
            IPal4ObjectComponent::uuid(),
            component.query_interface::<IComponent>().unwrap(),
        );
        scene.scene.add_entity(owner.clone());

        let tag = format!("gob:{index}");
        let expected = || {
            *owner
                .transform()
                .borrow()
                .clone()
                .translate_local(&Vec3::new(0., 1., 1.))
                .matrix()
        };
        assert!(!group.player.borrow().has_tag(&tag));
        scene.start_initial_field_effects();
        assert!(group.player.borrow().has_tag(&tag));
        assert_eq!(
            group
                .player
                .borrow()
                .effect_root_frame("H_075")
                .unwrap()
                .floats(),
            expected().floats(),
        );
        scene
            .scene
            .camera_mut()
            .transform_mut()
            .set_position(&Vec3::from(entry.position));
        let mut visible = false;
        for _ in 0..120 {
            scene.tick_field_effects(1. / 30., &mut |_| {});
            visible |= group.player.borrow().has_visible_tag_geometry(&tag);
        }
        assert!(
            visible,
            "the admitted stock H_075 never submitted visible geometry"
        );
        owner
            .transform()
            .borrow_mut()
            .translate_local(&Vec3::new(13., -7., 8.))
            .rotate_axis_angle_local(&Vec3::UP, 0.6)
            .scale_local(&Vec3::new(2., 2., 2.));
        let last_frame = expected();
        let last_frame = last_frame.floats();
        assert_eq!(
            group.player.borrow().tag_root_frame(&tag).unwrap().floats(),
            last_frame
        );

        scene.enable_object("effect002", true).unwrap();
        assert!(!loader.released_effect_roots.borrow_mut().take("H_075"));
        scene.enable_object("effect002", false).unwrap();
        assert!(!group.player.borrow().has_tag(&tag));
        owner
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new_zeros());
        assert_eq!(
            group
                .player
                .borrow()
                .effect_root_frame("H_075")
                .unwrap()
                .floats(),
            last_frame,
        );
        for _ in 0..600 {
            scene.tick_field_effects(1. / 30., &mut |_| {});
        }
        assert!(group.player.borrow().effect_root_frame("H_075").is_none());
        assert!(loader.released_effect_roots.borrow_mut().take("H_075"));
        assert!(!loader.released_effect_roots.borrow_mut().take("H_075"));
        scene.enable_object("effect002", true).unwrap();
        drop(group);
        drop(scene);
        assert!(loader.released_effect_roots.borrow_mut().take("H_075"));
    }

    #[test]
    #[ignore = "requires extracted original H_082.eft; set PAL4_ASSET_ROOT"]
    fn field_script_effect_inherits_and_restores_the_live_scene_camera() {
        let loader = field_script_effect_fixture(&["H_082"]);
        let scene = Pal4Scene::new_empty();
        let mut initial = Transform::new();
        initial
            .set_position(&Vec3::new(30., 80., 200.))
            .look_at(&Vec3::new(15., 20., 25.))
            .rotate_axis_angle_local(&Vec3::new(0., 0., 1.), 0.4);
        scene
            .scene
            .camera_mut()
            .transform_mut()
            .set_matrix(*initial.matrix());
        scene.play_script_effect(&loader, "H_082", 2, Vec3::new(200., 30., 10.));

        let expected = initial.matrix().floats();
        let mut saw_camera_motion = false;
        for _ in 0..1800 {
            scene.tick_field_effects(1. / 30., &mut |_| {});
            let view = *scene.scene.camera().transform().matrix();
            let actual = view.floats();
            assert!(actual.iter().flatten().all(|v| v.is_finite()));
            if Vec3::sub(
                &Transform::from_matrix(view).position(),
                &initial.position(),
            )
            .norm()
                > 0.1
            {
                saw_camera_motion = true;
                for (a, b) in actual[..3].iter().zip(&expected[..3]) {
                    for (a, b) in a[..3].iter().zip(&b[..3]) {
                        assert!((a - b).abs() < 0.0001, "inherited view must preserve roll");
                    }
                }
            }
        }
        assert!(saw_camera_motion, "H_082 never published its field camera");
        let final_view = *scene.scene.camera().transform().matrix();
        for (a, b) in final_view
            .floats()
            .iter()
            .flatten()
            .zip(expected.iter().flatten())
        {
            assert!(
                (a - b).abs() < 0.0001,
                "H_082 did not restore its saved view"
            );
        }
    }

    /// Reset after a set-position call must restore the snapshot
    /// matrix exactly. Locks the `Mat44` round-trip used by
    /// `giGOBReset` so a future change to scale/clear_rotation
    /// ordering does not silently lose the load-time placement.
    #[test]
    fn reset_object_restores_initial_transform() {
        let mut s = Pal4Scene::new_empty();
        let entity = CoreEntity::create("marker001".to_string(), true);
        entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(10.0, 20.0, 30.0));
        let snap = *entity.transform().borrow().matrix();
        add_test_object(&s, entity, snap);

        // Mutate then reset.
        assert!(s.set_object_position("marker001", 1.0, 2.0, 3.0));
        let p = s
            .get_object("marker001")
            .unwrap()
            .transform()
            .borrow()
            .position();
        assert!((p.x - 1.0).abs() < 1e-4 && (p.y - 2.0).abs() < 1e-4 && (p.z - 3.0).abs() < 1e-4);
        assert!(s.reset_object("marker001"));
        let p = s
            .get_object("marker001")
            .unwrap()
            .transform()
            .borrow()
            .position();
        assert!(
            (p.x - 10.0).abs() < 1e-4 && (p.y - 20.0).abs() < 1e-4 && (p.z - 30.0).abs() < 1e-4,
            "reset must restore position, got {:?}",
            p,
        );
    }

    /// Position-and-yaw mutation must NOT accumulate yaw across
    /// repeated calls — applying a 90-degree yaw three times in a
    /// row must end at 90°, not 270°. This is the
    /// invariant `clear_rotation()` exists to enforce; we verify it
    /// behaviourally rather than reading euler back (which is
    /// singular at gimbal lock).
    #[test]
    fn set_object_position_and_yaw_does_not_accumulate() {
        let mut s = Pal4Scene::new_empty();
        let entity = CoreEntity::create("door001".to_string(), true);
        let snap = *entity.transform().borrow().matrix();
        add_test_object(&s, entity, snap);

        // Call three times with the same yaw; the resulting
        // rotation matrix must equal a single yaw=90 application.
        for _ in 0..3 {
            assert!(s.set_object_position_and_yaw("door001", 0.0, 0.0, 0.0, 90.0));
        }
        let m_repeat = *s
            .get_object("door001")
            .unwrap()
            .transform()
            .borrow()
            .matrix();

        // Reset and apply once.
        s.reset_object("door001");
        assert!(s.set_object_position_and_yaw("door001", 0.0, 0.0, 0.0, 90.0));
        let m_once = *s
            .get_object("door001")
            .unwrap()
            .transform()
            .borrow()
            .matrix();

        // Rotational submatrices must match.
        for r in 0..3 {
            for c in 0..3 {
                assert!(
                    (m_repeat[r][c] - m_once[r][c]).abs() < 1e-4,
                    "yaw accumulated: m_repeat[{r}][{c}]={} vs m_once[{r}][{c}]={}",
                    m_repeat[r][c],
                    m_once[r][c],
                );
            }
        }
    }

    /// A proximity `TriggerVolumeComponent` seeded from an object's
    /// load-time anchor must track the entity's translation, so the
    /// interaction probe stays correct after a `giGOB*` move without
    /// any manual cache invalidation. This is the behaviour that
    /// replaced the old `objects_xz_aabbs` cache + invalidation hooks.
    #[test]
    fn proximity_volume_tracks_entity_translation() {
        let entity = CoreEntity::create("crate001".to_string(), true);
        entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(0.0, 0.0, 0.0));
        entity.update_world_transform(&Transform::new());

        let volume = TriggerVolumeComponent::create(
            entity.clone(),
            TriggerShape::ProximityPoint {
                point: Vec3::new(0.0, 0.0, 0.0),
                radius: 10.0,
            },
            0,
            "func1012".to_string(),
        )
        .unwrap();
        let inner = volume.inner::<TriggerVolumeComponent>();

        // Player at the origin is on top of the anchor.
        assert!(inner.distance_xz(&Vec3::new(0.0, 0.0, 0.0)) < 1e-4);

        // Move the object +100 in X; the volume must follow, so a probe
        // at x=100 is again at distance ~0 and one at x=0 is ~100 away.
        entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(100.0, 0.0, 0.0));
        entity.update_world_transform(&Transform::new());
        assert!(inner.distance_xz(&Vec3::new(100.0, 0.0, 0.0)) < 1e-4);
        assert!((inner.distance_xz(&Vec3::new(0.0, 0.0, 0.0)) - 100.0).abs() < 1e-3);
    }

    /// Mutators must return `false` (and log) for unknown names
    /// rather than panicking — PAL4 scripts cross-reference names
    /// across blocks all the time.
    #[test]
    fn mutators_return_false_on_unknown_name() {
        let mut s = Pal4Scene::new_empty();
        assert!(!s.set_object_position("nope", 0.0, 0.0, 0.0));
        assert!(!s.set_object_position_and_yaw("nope", 0.0, 0.0, 0.0, 0.0));
        assert!(!s.reset_object("nope"));
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_m11_random_placement_blockers_follow_authored_class() {
        use common::store_ext::StoreExt2;
        use fileformats::binrw::BinRead;

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let bytes = packfs::init_virtual_fs(&root, None)
            .read_to_end("/gamedata/scenedata/M11/1/1.evf")
            .unwrap();
        let events = EvfFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
        let mut admitted = Vec::new();
        for mut event in events.events {
            let name = event.name.to_string().unwrap();
            let triangles = placement_blocker_triangles(&event).unwrap();
            if name == "ev_M11_1_3" {
                assert!(triangles.is_empty());
                event.event_class = 1;
            } else {
                admitted.push(name.clone());
            }
            let control = placement_blocker_triangles(&event).unwrap();
            let point = control
                .iter()
                .map(|[a, b, c]| {
                    Vec3::new(
                        (a.x + b.x + c.x) / 3.,
                        (a.y + b.y + c.y) / 3.,
                        (a.z + b.z + c.z) / 3.,
                    )
                })
                .find(|&point| placement_blocked(&control, point))
                .unwrap_or_else(|| panic!("{name} lacks a vertical witness"));
            assert_eq!(
                placement_blocked(&triangles, point),
                name != "ev_M11_1_3",
                "{name}"
            );
        }
        admitted.sort();
        assert_eq!(
            admitted,
            [
                "ev_M11_1_0",
                "ev_M11_1_1",
                "invalidArea1",
                "invalidArea2",
                "invalidArea3",
                "invalidArea4"
            ]
        );
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_m08_projected_evf_uses_paired_rings_and_native_distance_ranking() {
        use crate::openpal4::field_picker::{
            PickSegment, ProjectedEvfRay, intersect_projected_evf,
        };
        use common::store_ext::StoreExt2;
        use fileformats::binrw::BinRead;

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let bytes = packfs::init_virtual_fs(&root, None)
            .read_to_end("/gamedata/scenedata/M08/3/3.evf")
            .unwrap();
        let events = EvfFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
        let candle = events
            .events
            .iter()
            .find(|event| event.name.to_string().unwrap() == "ctrlA_1")
            .unwrap();
        let origin = Vec3::new(30.706_348, 20.753_841, 885.904_1);
        let direction = Vec3::new(0., 0., 1.);
        let ray = ProjectedEvfRay::test_line(origin, direction);
        let distance = projected_evf_ray_distance(candle, &ray).unwrap();
        assert!((distance - 92.541_89).abs() < 0.05, "{distance}");

        let segment = PickSegment {
            start: Vec3::new(-145.751_24, -116.949_92, 117.058_41),
            end: Vec3::new(56.979_416, 47.165_344, 1082.442_5),
        };
        let mut camera = radiance::math::Mat44::new_identity();
        camera[0] = [0.978_653_5, -0.033_728_52, 0.202_730_66, -145.953_98];
        camera[1] = [0., 0.986_441_14, 0.164_115_3, -117.114_04];
        camera[2] = [-0.205_517_23, -0.160_612, 0.965_384_07, 116.093_03];
        let ray = ProjectedEvfRay::new(&segment, &camera);
        let stock = projected_evf_ray_distance(candle, &ray).unwrap();
        let shifted: Vec<_> = evf_vertices(candle)
            .into_iter()
            .map(|p| {
                let shift = 0.010_803_222_656_25;
                Vec3::new(
                    (f64::from(p.x) - shift * 0.202_730_659_768_238_42) as f32,
                    (f64::from(p.y) - shift * 0.164_115_296_002_859_68) as f32,
                    (f64::from(p.z) - shift * 0.965_384_094_134_468_7) as f32,
                )
            })
            .collect();
        let copy = intersect_projected_evf(&ray, &shifted, 2, false, false).unwrap();
        // Both dumps selected the translated copy, one RenderWare table step nearer.
        assert_eq!((stock, copy), (892.421_45, 892.277_95));
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_m08_proximity_evf_selects_stock_candles_without_a_cursor() {
        use common::store_ext::StoreExt2;
        use fileformats::binrw::BinRead;

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let vfs = packfs::init_virtual_fs(&root, None);
        for (block, cases) in [
            (
                "3",
                &[
                    (Vec3::new(44.609, 2.054, 1009.857), "ctrlA_1", "func7007"),
                    (Vec3::new(-704.549, 243.684, 623.075), "ctrlB_2", "func7011"),
                ][..],
            ),
            (
                "4",
                &[(Vec3::new(817.874, 1.654, 565.529), "ctrlA_1", "func7013")][..],
            ),
        ] {
            let bytes = vfs
                .read_to_end(&format!("/gamedata/scenedata/M08/{block}/{block}.evf"))
                .unwrap();
            let mut scene = Pal4Scene::new_empty();
            scene.events = EvfFile::read(&mut std::io::Cursor::new(bytes))
                .unwrap()
                .events;
            for &(position, name, function) in cases {
                scene
                    .get_player(0)
                    .transform()
                    .borrow_mut()
                    .set_position(&position);
                scene
                    .get_player(0)
                    .update_world_transform(&Transform::new());
                scene.player_interaction_diameters[0] = 30.;
                let claim = |scene: &Pal4Scene| {
                    let snapshot = scene.build_field_pick_snapshot(0, None, None, true);
                    snapshot.proximity.evf.map(|(id, callback)| {
                        (scene.events[id].name.to_string().unwrap(), callback)
                    })
                };
                assert_eq!(claim(&scene), Some((name.into(), Some(function.into()))));
                scene.set_event_volume_visible(name, false);
                assert_ne!(
                    claim(&scene).as_ref().map(|(name, _)| name.as_str()),
                    Some(name)
                );
                scene.set_event_volume_visible(name, true);
                assert_eq!(claim(&scene), Some((name.into(), Some(function.into()))));
            }
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_m07_projected_evf_ranks_visible_records_before_class_filtering() {
        use common::store_ext::StoreExt2;
        use fileformats::binrw::BinRead;

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let bytes = packfs::init_virtual_fs(&root, None)
            .read_to_end("/gamedata/scenedata/M07/1/1.evf")
            .unwrap();
        let mut scene = Pal4Scene::new_empty();
        scene.events = EvfFile::read(&mut std::io::Cursor::new(bytes.clone()))
            .unwrap()
            .events;
        let door = scene
            .events
            .iter()
            .position(|e| e.event_class == 5)
            .unwrap();
        let forward = Vec3::new(0., 0., 1.);
        let backward = Vec3::new(0., 0., -1.);
        let near = Vec3::new(91.121_81, 32.722_164, -1755.175_9);
        let far = Vec3::new(91.121_81, 32.722_164, 144.824_13);
        let pick = |s: &Pal4Scene, position, direction| {
            let ray =
                crate::openpal4::field_picker::ProjectedEvfRay::test_line(position, direction);
            s.projected_class5_evf(&ray).map(|(id, _)| id)
        };
        assert_eq!(pick(&scene, near, forward), Some(door));
        assert_eq!(pick(&scene, far, backward), None);
        scene.set_event_volume_visible("ev_M07_1_4", false);
        assert_eq!(pick(&scene, far, backward), Some(door));
        scene.set_event_volume_visible("ev_M07_1_4", true);
        assert_eq!(pick(&scene, far, backward), None);

        let duplicate = EvfFile::read(&mut std::io::Cursor::new(bytes))
            .unwrap()
            .events
            .swap_remove(door);
        scene.events.push(duplicate);
        assert_eq!(pick(&scene, near, forward), Some(door));
        scene.set_event_volume_visible("huaRongDoor01_ev", false);
        assert_eq!(pick(&scene, near, forward), Some(scene.events.len() - 1));
        scene.set_event_volume_visible("huaRongDoor01_ev", true);
        assert_eq!(pick(&scene, near, forward), Some(door));
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_q05_wall_blocks_without_a_script_callback() {
        use common::store_ext::StoreExt2;
        use fileformats::binrw::BinRead;

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let bytes = packfs::init_virtual_fs(&root, None)
            .read_to_end("/gamedata/scenedata/Q05/Q05/Q05.evf")
            .unwrap();
        let events = EvfFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
        let wall = events
            .events
            .iter()
            .find(|event| event.name.to_string().unwrap() == "wall01")
            .unwrap();
        assert_eq!(wall.vertex_count, 16);
        assert!(wall.function.function.to_string().unwrap().is_empty());

        let context = Pal4GameContext::create(CoreScene::create());
        let game = context.inner::<Pal4GameContext>();
        game.set_player_diameters([80.; 4]);
        register_movement_evf(game, 0, wall, None);
        let from = Vec3::new(0., 160., 2715.);
        let step = Vec3::new(45., 0., 0.);
        assert_eq!(game.resolve_movement_step(0, from, step).norm2(), 0.);
        assert!(game.take_pending_events().is_empty());
        game.detach_movement_evf(0);
        assert_eq!(game.resolve_movement_step(0, from, step).x, step.x);
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_m03_leap_volume_latches_leader_contact_without_blocking() {
        use common::store_ext::StoreExt2;
        use fileformats::binrw::BinRead;

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let bytes = packfs::init_virtual_fs(&root, None)
            .read_to_end("/gamedata/scenedata/M03/1/1.evf")
            .unwrap();
        let events = EvfFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
        let zone = events
            .events
            .iter()
            .find(|event| event.name.to_string().unwrap() == "leaping_area0")
            .unwrap();
        assert_eq!(zone.event_class, 2);
        let mesh = zone.movement_mesh().unwrap().unwrap();
        let vertices = CameraCollision::evf_world_vertices(&mesh).unwrap();
        let [a, b, c] = mesh.geometry.triangles[0]
            .index
            .map(|index| vertices[usize::from(index)]);
        let center = Vec3::scalar_mul(1. / 3., &Vec3::add(&Vec3::add(&a, &b), &c));
        let under_probe = Vec3::new(center.x, center.y - 30., center.z);
        let outside = Vec3::add(&under_probe, &Vec3::new(0., 200., 0.));
        let step = Vec3::new(1., 0., 0.);

        let context = Pal4GameContext::create(CoreScene::create());
        let game = context.inner::<Pal4GameContext>();
        game.set_player_diameters([80.; 4]);
        register_movement_evf(game, 0, zone, None);
        game.resolve_movement_step(2, outside, step);
        assert!(!game.leap_zone_contact(2));
        assert_eq!(game.resolve_movement_step(2, under_probe, step).x, step.x);
        assert!(game.leap_zone_contact(2));
        assert!(!game.leap_zone_contact(0));
        assert!(game.take_pending_events().is_empty());
        game.resolve_movement_step(2, outside, step);
        assert!(!game.leap_zone_contact(2));
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_n06_script_trigger_fires_once_per_contact_and_resets_on_visibility() {
        use common::store_ext::StoreExt2;
        use fileformats::binrw::BinRead;

        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let vfs = packfs::init_virtual_fs(&root, None);
        let bytes = vfs
            .read_to_end("/gamedata/scenedata/Q05/N06/N06.evf")
            .unwrap();
        let mut scene = Pal4Scene::new_empty();
        let script = vfs.read_to_end("/gamedata/script/Q05.csb").unwrap();
        scene.module = Some(Rc::new(RefCell::new(
            ScriptModule::read_from_buffer(&script).unwrap(),
        )));
        scene.events = EvfFile::read(&mut std::io::Cursor::new(bytes))
            .unwrap()
            .events;
        let context = Pal4GameContext::create(scene.scene.clone());
        let game = context.inner::<Pal4GameContext>();
        game.set_player_diameters([80.; 4]);
        scene.game_context = Some(context.clone());
        for event in &scene.events {
            scene.set_event_volume_visible(&event.name.to_string().unwrap(), true);
        }
        let contact = || {
            let step = Vec3::new(0., 0., 12.);
            assert_eq!(
                game.resolve_movement_step(0, Vec3::new(0., 0., 82.), step)
                    .z,
                step.z
            );
        };
        let fired = || game.take_pending_events();
        let first = scene.events[0].name.to_string().unwrap();
        // An overlapping volume whose function is absent must not suppress the real entry.
        game.detach_movement_evf(0);
        {
            let mut module = scene.module.as_ref().unwrap().borrow_mut();
            let index = module
                .functions
                .iter()
                .position(|f| f.name == "func1022")
                .unwrap();
            let function = module.functions.remove(index);
            register_movement_evf(game, scene.events.len(), &scene.events[0], Some(&module));
            module.functions.insert(index, function);
        }
        scene.set_event_volume_visible(&first, true);
        contact();
        scene.set_event_volume_visible(&first.to_ascii_uppercase(), false);
        assert_eq!(fired(), ["func1022"]);
        contact();
        assert!(fired().is_empty());
        game.resolve_movement_step(0, Vec3::new(0., 0., 70.), Vec3::new(0., 0., 1.));
        contact();
        scene.set_event_volume_visible(&first, true);
        assert_eq!(fired(), ["func1022"]);
        contact();
        assert_eq!(fired(), ["func1022"]);
        scene.set_event_volume_visible(&first, false);
        contact();
        assert!(fired().is_empty());
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_m17_rings_rotate_without_moving_and_respect_script_disable_reset() {
        use common::store_ext::StoreExt2;
        use fileformats::{
            binrw::BinRead,
            pal4::gob::{GobFile, GobPropertyI32},
        };
        let root = std::env::var("PAL4_ASSET_ROOT").unwrap();
        let vfs = packfs::init_virtual_fs(&root, None);
        let bytes = vfs
            .read_to_end("/gamedata/scenedata/M17/4/GameObjs.gob")
            .unwrap();
        let gob = GobFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
        let mut s = Pal4Scene::new_empty();
        let mut count = 0;
        for (index, entry) in gob.entries.iter().enumerate() {
            let Some(speed) = continuous_rotation_speed(entry, gob.header.object_types[index])
            else {
                continue;
            };
            count += 1;
            let name = entry.name.to_string().unwrap();
            let expected_speed = if name == "rotate2" { 10. } else { -10. };
            assert_eq!(speed, expected_speed);
            let entity = CoreEntity::create(name.clone(), true);
            entity
                .transform()
                .borrow_mut()
                .set_position(&Vec3::from(entry.position));
            entity
                .transform()
                .borrow_mut()
                .rotate_axis_angle_local(&Vec3::UP, entry.rotation[1].to_radians());
            let initial = *entity.transform().borrow().matrix();
            entity.add_tag(TAG_OBJECT);
            entity.add_component(
                IPal4ObjectComponent::uuid(),
                Pal4ObjectComponent::create(entry.clone(), GobObjectType::MACHINE, initial)
                    .query_interface::<IComponent>()
                    .unwrap(),
            );
            s.scene.add_entity(entity.clone());
            for _ in 0..10 {
                s.advance_world_mechanisms(0.1);
            }
            let mut expected = radiance::math::Transform::new();
            expected.set_position(&Vec3::from(entry.position));
            expected.rotate_axis_angle_local(&Vec3::UP, (entry.rotation[1] + speed).to_radians());
            let matrix = *entity.transform().borrow().matrix();
            for (actual, wanted) in matrix
                .floats()
                .iter()
                .flatten()
                .zip(expected.matrix().floats().iter().flatten())
            {
                assert!((actual - wanted).abs() < 0.0001);
            }
            entity.set_enabled(false);
            s.advance_world_mechanisms(1.);
            assert_eq!(
                entity.transform().borrow().matrix().floats(),
                matrix.floats()
            );
            entity.set_enabled(true);
            assert!(s.reset_object(&name));
            for invalid in [0., -1., f32::NAN, f32::INFINITY] {
                s.advance_world_mechanisms(invalid);
            }
            assert_eq!(
                entity.transform().borrow().matrix().floats(),
                initial.floats()
            );
            s.advance_world_mechanisms(1.);
            for (actual, wanted) in entity
                .transform()
                .borrow()
                .matrix()
                .floats()
                .iter()
                .flatten()
                .zip(matrix.floats().iter().flatten())
            {
                assert!((actual - wanted).abs() < 0.0001);
            }

            let mut restricted = entry.clone();
            for property in &mut restricted.properties {
                if property.name() == GobFixedProperty::STORE {
                    *property = GobProperty::GobPropertyI32(GobPropertyI32 {
                        ty: 1,
                        name: GobFixedProperty::STORE.into(),
                        value: 1,
                    });
                }
            }
            assert!(continuous_rotation_speed(&restricted, GobObjectType::MACHINE).is_none());
        }
        assert_eq!(count, 3);
    }
}
