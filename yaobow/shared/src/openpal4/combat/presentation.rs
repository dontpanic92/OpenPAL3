//! 3D combat arena presentation, actor animations, dynamic camera, and SFX/VFX.

use std::{
    cell::{Cell, RefCell},
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, HashMap},
    path::Path,
    rc::{Rc, Weak},
};

use anyhow::Context;
use common::store_ext::StoreExt2;
use crosscom::ComRc;
use fileformats::{pal4::amf::AmdFile, rwbs::read_dff};
use mini_fs::MiniFs;
use radiance::{
    audio::{AudioEngine, AudioMemorySource, Codec},
    comdef::{IArmatureComponent, IEntity, IEntityExt, IScene, ISceneExt},
    components::mesh::skinned_mesh::ArmatureComponent,
    math::{Mat44, Transform, Vec2, Vec3},
    rendering::{
        BlendMode, CullMode, DepthMode, MaterialDef, MaterialParams, TextureStore, VertexBuffer,
        VertexComponents,
    },
    scene::{Camera, CoreEntity, CoreScene},
};

use super::{
    battle::BattleSimulation,
    catalog::CombatCatalog,
    eft_player::{
        AmfEftSlot, EftActionId, EftActionOwner, EftCameraPlayback, EftCameraPose, EftCombatPlayer,
        EftNotification, EftParticleSprite, EftRootPlacement, HEF_ACTIVE_PASS, WeaponBladeSockets,
        effect_rotation_snapshot,
    },
    state::{
        CombatEvent, CombatSide, CombatTarget, Combatant, CombatantId, HpState, PhysicalImpact,
        StatusKind,
    },
};
use crate::{
    loaders::{
        Pal4TextureResolver, TextureResolver,
        dff::{
            DffLoaderConfig, PAL4_EFT_HOOK_MODEL_TAG, PAL4_EFT_HOOK_TAG,
            create_entity_from_dff_chunks, create_pal4_weapon_from_dff_chunks,
        },
    },
    openpal4::{
        actor::{
            IPal4ActorAnimationControllerExt, Pal4ActorAnimationConfig,
            Pal4ActorAnimationController,
        },
        asset_loader::{
            Animation, AssetLoader, CatalogTextureResolver, CombatPickAtomic, read_catalog_model,
        },
        comdef::IPal4ActorAnimationController,
        effect_particles::{eft_length_from_squared, normalize_eft_direction_rounded},
        gameplay::EquipmentType,
        object_blend::Model as ClumpColorModel,
        random::{Pal4CrtRandom, next_effect_rand},
    },
};

/// Native PAL4 party formation stand positions (`cbRole::getStandPosition`,
/// `pal4_dump.exe` `0x537a90` -> `.rdata` `0x8459d0`, 3 active slots on +Z side facing -Z).
const PARTY_SLOTS: [Vec3; 4] = [
    Vec3 {
        x: -58.0,
        y: 0.0,
        z: 172.0,
    },
    Vec3 {
        x: 8.0,
        y: 0.0,
        z: 156.0,
    },
    Vec3 {
        x: 70.0,
        y: 0.0,
        z: 170.0,
    },
    Vec3 {
        x: 8.0,
        y: 0.0,
        z: 210.0,
    },
];

/// Native PAL4 monster formation stand positions (`cbMonster::getStandPosition`,
/// `pal4_dump.exe` `0x530d40` -> `.rdata` `0x845a00`, 6 slots in 2 rows on -Z side facing +Z).
const MONSTER_SLOTS: [Vec3; 6] = [
    Vec3 {
        x: -92.0,
        y: 0.0,
        z: -102.0,
    },
    Vec3 {
        x: 41.0,
        y: 0.0,
        z: -148.0,
    },
    Vec3 {
        x: 161.0,
        y: 0.0,
        z: -91.0,
    },
    Vec3 {
        x: -159.0,
        y: 0.0,
        z: -230.0,
    },
    Vec3 {
        x: -34.0,
        y: 0.0,
        z: -272.0,
    },
    Vec3 {
        x: 126.0,
        y: 0.0,
        z: -218.0,
    },
];

const OVERVIEW_CAM_POS: Vec3 = Vec3 {
    x: 90.0,
    y: 165.0,
    z: 390.0,
};
const OVERVIEW_CAM_TARGET: Vec3 = Vec3 {
    x: 0.0,
    y: 35.0,
    z: 10.0,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VfxKind {
    SlashImpact,
    ElementalRing,
    HealPillar,
    StatusPulse,
}

#[derive(Debug, Clone)]
pub struct CombatVfxBurst {
    pub kind: VfxKind,
    pub norm_x: f32,
    pub norm_y: f32,
    pub rgba: [f32; 4],
    pub age: f32,
    pub lifetime: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopupKind {
    Damage,
    Crit,
    Heal,
    MpHeal,
    Miss,
    Immune,
    Counter,
    Status,
    Banner,
}

/// Native duration (`0x40000000` = `2.0f`) passed to both `CombathintWindow::show` (`0x4ab5e0`)
/// and `Combathint2Window::show` (`0x549f70`) across `cbCombatEventListener` (`0x53f6a0..0x540328`).
pub const COMBAT_HINT_DURATION: f32 = 2.0;

/// Looks up a native `Pal4db.db` `GameString` entry (`0x500690`) with an inline fallback for
/// synthetic/headless tests that do not load `database.cpk`.
pub(crate) fn combat_game_string(
    game_strings: &std::collections::BTreeMap<i32, String>,
    id: i32,
    fallback: &str,
) -> String {
    game_strings
        .get(&id)
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| fallback.to_string())
}

/// Formats a `GameString` template containing a single `%d` placeholder (matching `0x401a10`
/// in `pal4_dump.exe` `0x540154` for `GameString[194]` and `0x540258` for `GameString[267]`).
pub(crate) fn format_combat_game_string_int(
    game_strings: &std::collections::BTreeMap<i32, String>,
    id: i32,
    value: i32,
    fallback: impl FnOnce(i32) -> String,
) -> String {
    if let Some(tpl) = game_strings.get(&id).filter(|s| !s.is_empty()) {
        if tpl.contains("%d") {
            return tpl.replacen("%d", &value.to_string(), 1);
        }
        return tpl.clone();
    }
    fallback(value)
}

/// Formats a `GameString` template containing `%s` and `%d` placeholders (matching `0x401a10`
/// in `pal4_dump.exe` `0x53ffb8` for `GameString[251]`).
pub(crate) fn format_combat_game_string_str_int(
    game_strings: &std::collections::BTreeMap<i32, String>,
    id: i32,
    name: &str,
    count: i32,
    fallback: impl FnOnce(&str, i32) -> String,
) -> String {
    if let Some(tpl) = game_strings.get(&id).filter(|s| !s.is_empty()) {
        let s = tpl.replacen("%s", name, 1);
        return s.replacen("%d", &count.to_string(), 1);
    }
    fallback(name, count)
}

/// Maps combat floating popup kinds to their native `zi_0.imageset` (`zi0.png`, 86×54)
/// calligraphy sprite name (`pal4_dump.exe` `cbCombatEventListener`:
/// `ae_attack_missed` `0x53f649` -> `luokong`, `ae_immunity_state_a/b` `0x53f89f` -> `mianyi`,
/// `ae_react_attack` `0x53fedf` -> `fangji`).
pub fn zi0_popup_sprite(kind: PopupKind) -> Option<&'static str> {
    match kind {
        PopupKind::Miss => Some("luokong"),
        PopupKind::Immune => Some("mianyi"),
        PopupKind::Counter => Some("fangji"),
        _ => None,
    }
}

#[derive(Debug, Clone)]
pub struct CombatPopup {
    pub text: String,
    pub kind: PopupKind,
    pub target_id: Option<CombatantId>,
    /// True when the popup targets a player party member (selects `RoleHpDec` vs `MonsterHpDec`).
    pub is_player_target: bool,
    /// Normalized screen anchor `(0..1, 0..1)` when not projected.
    pub norm_x: f32,
    pub norm_y: f32,
    pub age: f32,
    pub lifetime: f32,
    motion_delay: f32,
    projected_anchor: Option<(f32, f32)>,
    number_pulse: NumberPulse,
}

impl CombatPopup {
    #[cfg(test)]
    pub(super) fn for_ui_test(kind: PopupKind, text: &str, anchor: Option<(f32, f32)>) -> Self {
        Self {
            text: text.into(),
            kind,
            target_id: None,
            is_player_target: false,
            norm_x: 0.5,
            norm_y: 0.5,
            age: 0.,
            lifetime: 1.5,
            motion_delay: 0.,
            projected_anchor: anchor,
            number_pulse: NumberPulse::default(),
        }
    }

    pub(super) fn projected_screen_anchor(&self, width: f32, height: f32) -> Option<(f32, f32)> {
        let (x, y) = self.projected_anchor?;
        let rise = if is_resource_number(self.kind) {
            80.0
        } else {
            1.0
        };
        Some((x * width, (y - self.age * (rise / 600.0)) * height))
    }

    pub(super) fn number_scale(&self) -> f32 {
        self.number_pulse.scale
    }
}

#[derive(Debug, Clone)]
pub(in crate::openpal4) struct NumberPulse {
    pub(in crate::openpal4) scale: f32,
    phase: f32,
}

impl Default for NumberPulse {
    fn default() -> Self {
        Self {
            scale: 1.0,
            phase: 0.0,
        }
    }
}

impl NumberPulse {
    pub(in crate::openpal4) fn advance(&mut self, dt: f32) {
        if self.phase >= 0.0 {
            self.phase += dt;
            self.scale += 5.0 * dt;
            if self.phase > 0.1 {
                self.phase = -0.0001;
            }
        } else if self.phase > -0.1 {
            self.scale -= 5.0 * dt;
            self.phase -= dt;
        }
    }
}

pub(super) fn is_resource_number(kind: PopupKind) -> bool {
    matches!(
        kind,
        PopupKind::Damage | PopupKind::Crit | PopupKind::Heal | PopupKind::MpHeal
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Effect3DKind {
    /// Ground magic circle (`fazhen.dff`) spinning beneath a caster or boss.
    MagicCircle,
    /// Energy orb (`Gball.dff` / `BALL.dff`) arcing from caster to target.
    SpellOrb,
    /// Expanding impact ring (`GQ.dff` / `GQ2.dff`) at a hit target.
    ImpactRing,
    /// Protective/healing light dome (`guangzhao.dff`) around a target.
    HealDome,
}

impl Effect3DKind {
    fn clump_candidates(self) -> &'static [&'static str] {
        match self {
            Effect3DKind::MagicCircle => &["fazhen", "GQ"],
            Effect3DKind::SpellOrb => &["Gball", "BALL"],
            Effect3DKind::ImpactRing => &["GQ", "GQ2", "GQ3"],
            Effect3DKind::HealDome => &["guangzhao", "GQ"],
        }
    }

    fn base_scale(self) -> f32 {
        match self {
            Effect3DKind::MagicCircle => 1.35,
            Effect3DKind::SpellOrb => 1.15,
            Effect3DKind::ImpactRing => 1.45,
            Effect3DKind::HealDome => 1.25,
        }
    }

    fn spin_speed(self) -> f32 {
        match self {
            Effect3DKind::MagicCircle => 3.0,
            Effect3DKind::SpellOrb => 6.0,
            Effect3DKind::ImpactRing => 4.5,
            Effect3DKind::HealDome => 2.2,
        }
    }
}

struct Active3DEffect {
    kind: Effect3DKind,
    entity: ComRc<IEntity>,
    start_pos: Vec3,
    end_pos: Vec3,
    arc_height: f32,
    age: f32,
    lifetime: f32,
    active: bool,
}

/// Native PAL4 `RunTask` movement speed (`pal4_dump.exe` `[0x842e8c] = 360.0`,
/// `[0x846754] = 1.0 / 360.0`, `RunTask::begin` `0x559b60..0x559bdf`).
const RUN_TASK_SPEED: f32 = 360.0;
/// Native PAL4 `RunTask` looping clip (`pal4_dump.exe` `[0x8b77b8] = "z02"` via `0x8f7404`).
const RUN_TASK_CLIP: &str = "Z02";

/// Computes native `RunTask` travel duration (`distance / 360.0`, `0x559bb3`).
fn compute_run_task_duration(from: Vec3, to: Vec3) -> f32 {
    let dx = to.x - from.x;
    let dy = to.y - from.y;
    let dz = to.z - from.z;
    let dist = (dx * dx + dy * dy + dz * dz).sqrt();
    if dist <= 1.0 {
        0.0
    } else {
        (dist / RUN_TASK_SPEED).max(0.08)
    }
}

/// Computes the melee strike stand-off position along `home -> target`.
fn compute_melee_attack_pos(home: Vec3, target: Vec3, scale: f32) -> Vec3 {
    Vec3::new(
        home.x + (target.x - home.x) * scale,
        home.y,
        home.z + (target.z - home.z) * scale,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LungePhase {
    RunOut,
    ActionHold,
    RunBack,
}

struct ActorLunge {
    phase: LungePhase,
    attack_pos: Vec3,
    target_pos: Vec3,
    instant: bool,
    /// Action clip played on arrival at `attack_pos` (`"Z03"`, stunt clip, or `"Z05"` for protect).
    action_clip: String,
    amf_owner: Option<AmfEftOwner>,
    /// Optional weapon blade-trail `.hef` played on entering `ActionHold`.
    phase_elapsed: f32,
    run_duration: f32,
    hold_duration: f32,
}

#[derive(Default)]
struct PendingHitCue {
    /// Fallback countdown (seconds) before firing.
    delay_sec: f32,
    attack_impact: Option<EftActionId>,
    /// Cast and root target whose ATK can fire the cue before its fallback timeout.
    cast_impact: Option<(EftActionId, CombatantId)>,
    target_id: CombatantId,
    react_clip: Option<&'static str>,
    popup: Option<(String, PopupKind)>,
    effect_3d: Option<(Effect3DKind, f32, f32)>,
    authored_eft: Option<(String, String, CombatantId)>,
    screen_flash: Option<([f32; 4], f32)>,
    sfx_candidates: Vec<String>,
    status_change: Option<(i32, StatusEffectChange)>,
    knockout: bool,
}

struct PhysicalStrike {
    attacker: CombatantId,
    target: CombatantId,
    owner: AmfEftOwner,
    counter: bool,
    after: Option<EftActionId>,
    cues: Vec<PendingHitCue>,
}

struct TimedPhysicalPlayback {
    action: EftActionId,
    attacker: CombatantId,
    has_amf_impact: bool,
}

enum StatusEffectChange {
    Apply {
        kind: StatusKind,
        effect: Option<(String, String)>,
    },
    Remove,
}

struct ActiveCast {
    id: EftActionId,
    caster: CombatantId,
    clip: String,
    latched: bool,
    item_use_effect: Option<EftActionId>,
    launch: Option<CastLaunch>,
}

struct TimedCastPlayback {
    action: EftActionId,
    caster: CombatantId,
    launched: bool,
    has_amf_launch: bool,
    item_clock: Option<ItemClock>,
    item_target: Option<CombatantId>,
    item_effect: Option<EftActionId>,
}

impl TimedCastPlayback {
    fn is_offensive_item(&self) -> bool {
        matches!(
            self.item_clock,
            Some(ItemClock::Cast { .. } | ItemClock::Throw { .. })
        )
    }
}

enum ItemClock {
    Marker,
    Cast {
        delay: f32,
        elapsed: Option<f32>,
    },
    Throw {
        item: i32,
        flight: Option<ItemProjectile>,
    },
}

struct ItemProjectile {
    model: Option<(String, ComRc<IEntity>)>,
    velocity: Vec3,
    elapsed: f32,
    duration: f32,
    arrived: bool,
}

impl ItemProjectile {
    fn new(model: Option<(String, ComRc<IEntity>)>, path: Vec3) -> Self {
        Self {
            model,
            velocity: Vec3::scalar_mul(600.0, &normalize_eft_direction_rounded(path)),
            elapsed: 0.0,
            duration: eft_length_from_squared(path.norm2()) * (1.0 / 600.0),
            arrived: false,
        }
    }

    fn advance(&mut self, dt: f32) -> bool {
        if self.arrived {
            return false;
        }
        if let Some((_, model)) = &self.model {
            let transform = model.transform();
            let mut transform = transform.borrow_mut();
            let displacement = Vec3::scalar_mul(dt, &self.velocity);
            let next = Vec3::add(&transform.position(), &displacement);
            transform.set_position(&next);
        }
        self.elapsed += dt;
        self.arrived = self.elapsed >= self.duration;
        self.arrived
    }
}

enum SimulationAccess<'a> {
    Snapshot(&'a BattleSimulation),
    Live(&'a mut BattleSimulation),
}

impl SimulationAccess<'_> {
    fn read(&self) -> &BattleSimulation {
        match self {
            Self::Snapshot(sim) => sim,
            Self::Live(sim) => sim,
        }
    }
}

#[derive(Default)]
struct CastLaunchResult {
    revived: bool,
    missing_impacts: Vec<Option<CombatantId>>,
}

#[derive(Default)]
struct CastLaunch {
    authored: Option<(String, String)>,
    targets: Vec<CombatantId>,
    repeat_target: Option<(CombatTarget, i32)>,
    fallback: Vec<(String, String)>,
    area_side: Option<CombatSide>,
    first_launch_frames: BTreeMap<CombatantId, CastRootFrame>,
    launched: bool,
}

type CastRootFrame = (Vec3, Vec3, EftRootPlacement);

impl ActiveCast {
    fn effects_finished(&self, effects: &EftCombatPlayer) -> bool {
        self.latched
            && self
                .item_use_effect
                .is_none_or(|id| !effects.has_cast_registration(id))
    }

    fn finished(&self, actor: Option<&ActorVisual>, effects: &EftCombatPlayer) -> bool {
        self.effects_finished(effects)
            && actor.is_none_or(|actor| {
                !actor.lunge.as_ref().is_some_and(|lunge| {
                    lunge.phase == LungePhase::RunOut
                        && lunge
                            .amf_owner
                            .is_some_and(|owner| owner.cast == Some(self.id))
                }) && (actor.dead
                    || actor.fled
                    || !actor.last_clip.eq_ignore_ascii_case(&self.clip)
                    || actor.active_model().1.is_none_or(|controller| {
                        controller
                            .inner::<Pal4ActorAnimationController>()
                            .combat_animation_finished()
                    }))
            })
            && !AmfEftSlot::any_registered(self.id, effects)
    }
}

struct ActorVisual {
    side: CombatSide,
    model_name: String,
    last_clip: String,
    entity: ComRc<IEntity>,
    pick_mesh: Vec<CombatPickAtomic>,
    anim: Option<ComRc<IPal4ActorAnimationController>>,
    amf_efts: Option<AmfEftPlayback>,
    /// Active alternate action model created by native `cbRole::playAction`
    /// (`pal4_dump.exe` `0x5391e0..0x539390`) when `<clip>.anm` lives in
    /// `PALActor/<model_name><clip>/` instead of `PALActor/<model_name>/`.
    alt_model: Option<(
        String,
        ComRc<IEntity>,
        Option<ComRc<IPal4ActorAnimationController>>,
    )>,
    home_pos: Vec3,
    facing_target: Vec3,
    /// Native `cbActor[+0x51c]` (`pal4_dump.exe` `0x539146`, `0x579a00`): set on
    /// SneakAttack (enemies) or EnemyAmbush (party) so the ambushed side spawns
    /// facing 180° away until their first idle recovery (`0x539045..0x5390dc`).
    turned_back: bool,
    /// Active 3-phase `RunTask(Z02) -> ActionHold(Z03/stunt) -> RunBack(Z02)` sequence
    /// (or `TranslateActorTask` blink for `Stunt.ACTTYPE == 2`).
    lunge: Option<ActorLunge>,
    action_recover_timer: f32,
    ranged_weapon: bool,
    weapon_assets: Option<CombatWeaponAssets>,
    /// Native `Equip.EA_EF3` (`pal4_dump.exe` `0x529d44..0x529d70`): optional looping
    /// weapon `.eft` aura (`(static_tag, script_name)`) played while alive in combat.
    weapon_effect_eft: Option<WeaponEffect>,
    /// Native `Equip.EA_EF1` / `EA_EF2` (`pal4_dump.exe` `0x529cc2..0x529d2c`):
    /// `.hef` weapon blade-trail ribbons played on melee attack swings.
    dead: bool,
    fled: bool,
    final_hit: Option<String>,
    /// Countdown before hiding a defeated or fled enemy.
    death_hide_timer: f32,
    death_fade_model: Option<ClumpColorModel>,
}

const DEATH_FADE_DURATION: f32 = 1.0;
const DEATH_FADE_DELAY: f32 = 1.5;

struct WeaponEffect {
    tag: &'static str,
    name: String,
    started_revision: Option<u64>,
}

struct CombatWeaponAssets {
    kind: EquipmentType,
    role_slot: Option<usize>,
    model: String,
    lhand: String,
    rhand: String,
    texture: String,
    trails: [Option<String>; 2],
    infusion_hef: Option<String>,
}

impl CombatWeaponAssets {
    fn attach(
        &self,
        model: &ComRc<IEntity>,
        anim: Option<&ComRc<IPal4ActorAnimationController>>,
        player: &mut EftCombatPlayer,
        scene: &ComRc<IScene>,
        loader: &AssetLoader,
    ) {
        let weapons = attach_weapon_to_actor(
            loader,
            model,
            self.kind,
            self.role_slot,
            &self.model,
            &self.lhand,
            &self.rhand,
            &self.texture,
        );
        let revision = anim.map(|ctrl| {
            ctrl.inner::<Pal4ActorAnimationController>()
                .weapon_visibility_revision()
        });
        if self.trails.iter().any(Option::is_some) {
            let pairs = weapon_blade_pairs(&weapons);
            for hef in self.trails.iter().flatten() {
                player.attach_weapon_trails(hef, model, &pairs, revision.clone(), scene, loader);
            }
        }
        if let Some(name) = self.infusion_hef.as_deref().filter(|name| !name.is_empty()) {
            let particle = (|| {
                let bytes = loader
                    .read_model_hook_effect(name)
                    .context("missing script")??;
                let file = fileformats::pal4::eft::EftFile::read(&bytes)?;
                file.decode_model_hook_particle()
                    .context("not a particle HEF")
            })();
            match particle {
                Ok((spec, bias)) => {
                    for weapon in &weapons {
                        if let Some(hook) = find_hef_particle_hook(weapon) {
                            player.bind_weapon_hef_particle(
                                model,
                                weapon,
                                hook,
                                spec.clone(),
                                bias,
                                revision.clone(),
                            );
                        } else {
                            log::debug!("No PAL4 infusion HEF hook on {:?}", weapon.name());
                        }
                    }
                }
                Err(err) => log::warn!("Could not load PAL4 infusion HEF {name:?}: {err:#}"),
            }
        }
        if let Some(ctrl) = anim {
            ctrl.set_weapon_entities(weapons);
        }
    }
}

fn cast_root_placement(actor: &ActorVisual, bind: &str) -> Option<CastRootFrame> {
    if bind.eq_ignore_ascii_case("hook_area") {
        let anchor = cast_area_anchor(actor.side);
        Some((anchor, anchor, EftRootPlacement::Facing))
    } else if bind.eq_ignore_ascii_case("hook_ef_pos") {
        let (model, _) = actor.active_model();
        let transform = model.transform();
        Some(eft_ground_frame(&transform.borrow(), 1.0))
    } else if !bind.is_empty() {
        let socket = find_eft_socket(actor.active_model().0, bind);
        let anchor = socket.as_ref().map_or_else(Vec3::new_zeros, |socket| {
            socket.world_transform().position()
        });
        Some((
            anchor,
            anchor,
            EftRootPlacement::Socket {
                entity: socket,
                scale: 1.0,
            },
        ))
    } else {
        None
    }
}

fn cast_area_anchor(side: CombatSide) -> Vec3 {
    // Native monster/role vtable +0x1c0 returns the middle formation position.
    match side {
        CombatSide::Enemy => MONSTER_SLOTS[1],
        CombatSide::Player => PARTY_SLOTS[1],
    }
}

fn offensive_item_yaw_degrees(offset: Vec3) -> Option<f32> {
    if offset.x.abs() < 0.0001 && offset.y.abs() < 0.0001 && offset.z.abs() < 0.0001 {
        return None;
    }
    let direction = normalize_eft_direction_rounded(offset);
    let forward = normalize_eft_direction_rounded(Vec3::new(0.0, 0.0, 1.0));
    let dot = direction.z.clamp(-1.0, 1.0) * forward.z.clamp(-1.0, 1.0);
    let angle = f64::from(dot).acos().to_degrees() as f32;
    Some(if direction.x < 0.0 { -angle } else { angle })
}

fn monster_idle_yaw_degrees(home: Vec3) -> Option<f32> {
    let party_center = PARTY_SLOTS[1];
    let direction = normalize_eft_direction_rounded(Vec3::sub(&party_center, &MONSTER_SLOTS[1]));
    let aim = Vec3::add(&party_center, &Vec3::scalar_mul(300.0, &direction));
    offensive_item_yaw_degrees(Vec3::sub(&aim, &home))
}

impl ActorVisual {
    fn restore_formation_pose(&self, slot: Option<usize>) {
        let transform = self.entity.transform();
        let mut transform = transform.borrow_mut();
        transform.set_position(&self.home_pos);
        let yaw = match self.side {
            CombatSide::Player => slot.map(|slot| if slot == 2 { 206.0_f32 } else { 180.0 }),
            CombatSide::Enemy => monster_idle_yaw_degrees(self.home_pos),
        };
        if let Some(yaw) = yaw {
            transform
                .clear_rotation()
                .rotate_axis_angle_local(&Vec3::UP, yaw.to_radians());
        }
    }

    fn restore_base_model(&mut self) {
        if let Some((_, ref alt_ent, ref alt_ctrl)) = self.alt_model {
            if alt_ent.visible() {
                self.amf_efts = None;
                if let Some(ctrl) = alt_ctrl {
                    ctrl.set_weapons_visible(false);
                }
                if let Some(ctrl) = &self.anim {
                    ctrl.set_weapons_visible(true);
                }
            }
            alt_ent.set_visible(false);
        }
        self.entity.set_visible(true);
    }

    fn active_model(
        &self,
    ) -> (
        &ComRc<IEntity>,
        Option<&ComRc<IPal4ActorAnimationController>>,
    ) {
        if let Some((_, model, controller)) = &self.alt_model
            && model.visible()
        {
            return (model, controller.as_ref());
        }
        (&self.entity, self.anim.as_ref())
    }

    fn advance_death_hide(&mut self, dt: f32) -> bool {
        if self.death_hide_timer <= 0.0 {
            return false;
        }
        self.death_hide_timer = (self.death_hide_timer - dt).max(0.0);
        if self.dead
            && self.death_hide_timer < DEATH_FADE_DURATION
            && let Some(model) = &self.death_fade_model
        {
            // FadeOffTask subtracts 510 alpha units per second, clamped to zero.
            let alpha =
                (255.0 - 510.0 * (DEATH_FADE_DURATION - self.death_hide_timer)).max(0.0) as u8;
            model.set_color(Some([255, 255, 255, alpha]));
        }
        let hide = self.death_hide_timer == 0.0
            && (self.dead || self.fled)
            && self.side == CombatSide::Enemy;
        if hide {
            self.active_model().0.set_visible(false);
            self.entity.set_visible(false);
            self.clear_death_fade();
        }
        hide
    }

    fn clear_death_fade(&mut self) {
        if let Some(model) = self.death_fade_model.take() {
            model.set_color(None);
        }
    }

    fn amf_animation_playing(&self) -> bool {
        !self.dead
            && !self.fled
            && self.amf_efts.is_some()
            && self.active_model().1.is_some_and(|controller| {
                controller
                    .inner::<Pal4ActorAnimationController>()
                    .combat_animation_playing()
            })
    }

    fn has_cast_animation(&self) -> bool {
        self.amf_efts.as_ref().is_some_and(|playback| {
            playback.owner.cast.is_some() && playback.markers.strong_count() > 0
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct AmfEftOwner {
    slots: EftActionId,
    cast: Option<EftActionId>,
}

impl AmfEftOwner {
    fn blocks_completion(self, effects: &EftCombatPlayer, casts: &[ActiveCast]) -> bool {
        AmfEftSlot::any_registered(self.slots, effects)
            || self.cast.is_some_and(|id| {
                casts
                    .iter()
                    .any(|cast| cast.id == id && !cast.effects_finished(effects))
            })
    }
}

struct AmfEftPlayback {
    owner: AmfEftOwner,
    descriptors: Option<AmdFile>,
    markers: Weak<RefCell<Vec<String>>>,
    pending_stops: Cell<[usize; 5]>,
}

impl AmfEftPlayback {
    fn marker(name: &str) -> Option<(u8, bool)> {
        match name.to_ascii_lowercase().as_bytes() {
            [b'e', b'f', index @ b'0'..=b'4'] => Some((index - b'0', false)),
            [b'e', b'f', b's', index @ b'0'..=b'4'] => Some((index - b'0', true)),
            _ => None,
        }
    }

    fn drain(&self, caster: CombatantId) -> Vec<AmfEftEvent> {
        let Some(markers) = self.markers.upgrade() else {
            return Vec::new();
        };
        markers
            .take()
            .into_iter()
            .filter_map(|name| {
                if Self::is_attack_marker(&name) {
                    return Some(
                        self.owner
                            .cast
                            .map_or(AmfEftEvent::Attack(self.owner.slots), AmfEftEvent::Launch),
                    );
                }
                let (index, stop) = Self::marker(&name)?;
                let cue = if stop {
                    let mut pending = self.pending_stops.get();
                    pending[index as usize] -= 1;
                    self.pending_stops.set(pending);
                    AmfEftCue::Stop
                } else {
                    let (effect_name, bind) = self.descriptors.as_ref()?.effect(&name)?;
                    AmfEftCue::Play {
                        effect_name,
                        bind,
                        caster,
                        action: self.owner.cast,
                    }
                };
                Some(AmfEftEvent::Slot(
                    AmfEftSlot {
                        action: self.owner.slots,
                        index,
                    },
                    cue,
                ))
            })
            .collect()
    }

    fn is_attack_marker(name: &str) -> bool {
        name.get(..3)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("atk"))
    }
}

enum AmfEftEvent {
    Slot(AmfEftSlot, AmfEftCue),
    Launch(EftActionId),
    Attack(EftActionId),
}

impl AmfEftEvent {
    fn action(&self) -> EftActionId {
        match self {
            Self::Slot(slot, _) => slot.action,
            Self::Launch(action) | Self::Attack(action) => *action,
        }
    }
}

enum AmfEftCue {
    Play {
        effect_name: String,
        bind: String,
        caster: CombatantId,
        action: Option<EftActionId>,
    },
    Stop,
}

/// Native PAL4 bind-point resolution mode (`cbActor::playEffectAtBind`,
/// `pal4_dump.exe` `0x52dff0..0x52e2d7`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EffectBindKind<'a> {
    /// `"hook_area"` or empty (`0x52e069`): actor base world position.
    ActorBase,
    /// `"hook_ef_pos"` (`0x52e0ef..0x52e116`): `(x, 2.0, z)`.
    FixedHeightTwo,
    /// Any named RenderWare skeleton bone hook (`hook_ef_chest`, `hook_ef_head`,
    /// `hook_ef_bottom`, `hook_ef_lhand`, `hook_ef_rhand`, etc., `0x52e1d1`).
    BoneHook(&'a str),
}

fn resolve_bind_kind(bind: &str) -> EffectBindKind<'_> {
    if bind.is_empty() || bind.eq_ignore_ascii_case("hook_area") {
        EffectBindKind::ActorBase
    } else if bind.eq_ignore_ascii_case("hook_ef_pos") {
        EffectBindKind::FixedHeightTwo
    } else {
        EffectBindKind::BoneHook(bind)
    }
}

/// Native PAL4 boss innate combat auras (`pal4_dump.exe` `0x531e17..0x532c0f`,
/// switch on `monster_id - 2592` via index table `0x532c00` and jump table `0x532be0`).
fn boss_innate_auras(monster_id: i32) -> &'static [(&'static str, &'static str)] {
    match monster_id {
        2592 => &[("EFF20", "hook_ef_lhand"), ("EFF20", "hook_ef_rhand")],
        2598 => &[("H_B20", "hook_ef_bottom")],
        2599 => &[("H_B21", "hook_ef_bottom")],
        2603 => &[("EFF21", "hook_ef_lhand"), ("EFF21", "hook_ef_rhand")],
        2604 => &[("EFF22", "hook_ef_lhand"), ("EFF22", "hook_ef_rhand")],
        2605 => &[("EFF23", "hook_ef_lhand"), ("EFF23", "hook_ef_rhand")],
        2606 => &[("EFF24", "hook_ef_lhand"), ("EFF24", "hook_ef_rhand")],
        _ => &[],
    }
}

fn status_eft_tag(actor_id: CombatantId, skill_id: i32) -> String {
    format!("status_{actor_id}_{skill_id}")
}

fn boss_aura_tag(actor_id: CombatantId, idx: usize) -> String {
    format!("boss_aura_{actor_id}_{idx}")
}

fn desired_boss_auras(
    sim: &BattleSimulation,
) -> Vec<((CombatantId, usize), (&'static str, &'static str))> {
    let mut out = Vec::new();
    for c in &sim.combatants {
        if !c.alive() || c.fled {
            continue;
        }
        let Some(mid) = c.monster_id else {
            continue;
        };
        for (idx, &(ef, bind)) in boss_innate_auras(mid).iter().enumerate() {
            out.push(((c.id, idx), (ef, bind)));
        }
    }
    out
}

/// Computes the set of active status `.eft` attachments (`Skill.EF`, `Skill.BIND`)
/// for all alive, non-fled combatants (`cbActor::addStateEffect` `0x52e450`).
fn desired_status_efts<'a>(
    sim: &BattleSimulation,
    catalog: &'a CombatCatalog,
) -> Vec<((CombatantId, i32), (&'a str, &'a str))> {
    let mut out = Vec::new();
    for c in &sim.combatants {
        if !c.alive() || c.fled {
            continue;
        }
        for s in &c.statuses {
            if let Some(vfx) = catalog.skill_vfx.get(&s.skill_id)
                && !vfx.ef.is_empty()
            {
                out.push(((c.id, s.skill_id), (vfx.ef.as_str(), vfx.bind.as_str())));
            }
        }
    }
    out
}

pub struct CombatPresentation {
    scene: ComRc<IScene>,
    loader: Rc<AssetLoader>,
    audio_engine: Rc<dyn AudioEngine>,
    actors: HashMap<CombatantId, ActorVisual>,
    /// Active per-actor status `.eft` map (`cbActor` `[esi+0x344]`,
    /// `pal4_dump.exe` `0x52e450` / `0x52e5f0`): `(actor_id, skill_id) -> bind_hook`.
    status_eft_attempts: BTreeMap<(CombatantId, i32), bool>,
    /// Active per-boss innate looping aura `.eft` map (`cbCombatMonster` `[ebp+0x36c]`/`[ebp+0x374]`,
    /// `pal4_dump.exe` `0x52cd93`, `0x531d6d`, stopped on death at `0x52dc4c`):
    /// `(actor_id, aura_idx) -> bind_hook`.
    active_boss_auras: BTreeSet<(CombatantId, usize)>,
    effects_3d: Vec<Active3DEffect>,
    pending_hit_cues: Vec<PendingHitCue>,
    active_physical_strikes: BTreeMap<CombatantId, (AmfEftOwner, CombatantId)>,
    queued_physical_strikes: Vec<PhysicalStrike>,
    timed_physical: Option<TimedPhysicalPlayback>,
    active_casts: Vec<ActiveCast>,
    timed_cast: Option<TimedCastPlayback>,
    target_ring: Option<ComRc<IEntity>>,
    highlighted_target: Option<CombatantId>,
    /// Combatant currently owning the `pick.eft` + `OM03.eft` target markers.
    highlighted_eft_target: Option<CombatantId>,
    /// Active command-input party member driving `CA15..CA18` (`re_start_ui_control` `0x53cdf0`).
    ui_control_actor: Option<CombatantId>,
    pub eft_player: EftCombatPlayer,
    next_eft_action_id: u64,
    actor_playback_rate: Rc<Cell<f32>>,
    overview_cam_pos: Vec3,
    overview_cam_target: Vec3,
    cam_pos: Vec3,
    cam_target: Vec3,
    pub(crate) elapsed: f32,
    sfx_ring: Vec<Box<dyn AudioMemorySource>>,
    pub popups: Vec<CombatPopup>,
    pub vfx_bursts: Vec<CombatVfxBurst>,
    /// Skill/stunt/item name banner (`Combathint2Window.xml` -> `skillusingblank`).
    pub action_banner: Option<(String, f32)>,
    /// Gold 9-slice combat hint toast (`CombathintWindow.xml` -> `zhandoukuanggold1..9`).
    pub hint_toast: Option<(String, f32)>,
    /// Center-screen Joint Attack (`合击`) animated splash (`ImgJointAttackHint` -> `combathit1..2`).
    pub joint_attack_hint_timer: f32,
    pub screen_flash: Option<([f32; 4], f32)>,
    /// Black fade-in curtain (`1.0 -> 0.0`) on battle entry.
    pub entry_fade: f32,
}

impl CombatPresentation {
    pub fn build(
        sim: &BattleSimulation,
        loader: Rc<AssetLoader>,
        audio_engine: Rc<dyn AudioEngine>,
    ) -> Self {
        let scene = loader
            .load_combat_scene(&sim.config.combat_scene)
            .unwrap_or_else(|err| {
                log::warn!(
                    "CombatPresentation: falling back to empty scene for '{}': {:#}",
                    sim.config.combat_scene,
                    err
                );
                CoreScene::create()
            });

        let camera_random = loader.crt_random();
        let ground_eft =
            select_ground_camera_eft(sim.config.ground_camera.as_deref(), &camera_random);
        let (overview_pos, overview_target) = resolve_overview_camera(
            &loader,
            ground_eft,
            sim.combatants.iter().any(|c| c.is_boss),
        );

        {
            let mut cam = scene.camera_mut();
            cam.set_fov43(45_f32.to_radians());
            cam.transform_mut()
                .set_position(&overview_pos)
                .look_at(&overview_target);
        }

        let mut eft_player = EftCombatPlayer::new();
        eft_player.use_asset_sounds(loader.clone(), audio_engine.clone());

        let mut pres = Self {
            scene,
            loader,
            audio_engine,
            actors: HashMap::new(),
            status_eft_attempts: BTreeMap::new(),
            active_boss_auras: BTreeSet::new(),
            effects_3d: Vec::new(),
            pending_hit_cues: Vec::new(),
            active_physical_strikes: BTreeMap::new(),
            queued_physical_strikes: Vec::new(),
            timed_physical: None,
            active_casts: Vec::new(),
            timed_cast: None,
            target_ring: None,
            highlighted_target: None,
            highlighted_eft_target: None,
            ui_control_actor: None,
            eft_player,
            next_eft_action_id: 0,
            actor_playback_rate: Rc::new(Cell::new(1.0)),
            overview_cam_pos: overview_pos,
            overview_cam_target: overview_target,
            cam_pos: overview_pos,
            cam_target: overview_target,
            elapsed: 0.0,
            sfx_ring: Vec::new(),
            popups: Vec::new(),
            vfx_bursts: Vec::new(),
            action_banner: None,
            hint_toast: match sim.config.advantage {
                super::state::EncounterAdvantage::PlayerSneak => {
                    Some(("偷袭! 我方先攻".to_string(), 2.2))
                }
                super::state::EncounterAdvantage::EnemyAmbush => {
                    Some(("被偷袭! 敌方先攻".to_string(), 2.2))
                }
                super::state::EncounterAdvantage::Normal => None,
            },
            joint_attack_hint_timer: 0.0,
            screen_flash: None,
            entry_fade: 1.0,
        };

        pres.spawn_combatants(sim);
        pres.publish_world_shadows(sim);
        pres.init_target_ring();
        let origin = Vec3::new(0.0, 0.0, 0.0);
        // combat_prepare creates the ground EFT before starting the intro. Its
        // indefinite tasks keep publishing the base view beneath later shots.
        let _ = pres.eft_player.play_owner_managed_tagged(
            "ground_camera",
            ground_eft,
            origin,
            origin,
            &pres.scene,
            &pres.loader,
        );
        // Original PAL4 `cbWorldManager` (`pal4_dump.exe` `0x53ca90..0x53ccd5`):
        // Advantage selects CA1/CA2; normal encounters use the override or CA3..CA5.
        let intro_cam = select_intro_camera_eft(
            sim.config.camera.as_deref(),
            sim.config.advantage,
            &camera_random,
        );
        let _ = pres
            .eft_player
            .play(intro_cam, origin, origin, &pres.scene, &pres.loader);
        pres
    }

    pub fn set_highlighted_target(&mut self, target: Option<CombatantId>) {
        self.highlighted_target = target;
    }

    pub fn highlighted_target(&self) -> Option<CombatantId> {
        self.highlighted_target
    }

    /// Synchronizes the native PAL4 command-input orbit camera (`re_start_ui_control`
    /// `0x53cdf0` -> `CA15..CA18`, `re_close_ui_control` `0x53d050` -> stop).
    pub fn sync_ui_control_camera(&mut self, waiting: Option<(CombatantId, usize)>) {
        let next_actor = waiting.map(|(id, _)| id);
        if next_actor == self.ui_control_actor {
            return;
        }
        self.ui_control_actor = next_actor;
        self.eft_player.stop_tag("ui_control");
        if let Some((actor_id, role_slot)) = waiting {
            if let Some(eft_name) = select_ui_control_camera_eft(role_slot) {
                if let Some(actor) = self.actors.get(&actor_id) {
                    let _ = self.eft_player.play_camera(
                        "ui_control",
                        eft_name,
                        Some(actor.entity.clone()),
                        EftCameraPlayback::OwnerManaged,
                        &self.scene,
                        &self.loader,
                    );
                }
            }
        }
    }

    fn init_target_ring(&mut self) {
        if let Some(ring) = build_target_ring_entity(&self.loader) {
            ring.set_visible(false);
            self.scene.add_entity(ring.clone());
            self.target_ring = Some(ring);
        }
    }

    pub fn scene(&self) -> ComRc<IScene> {
        self.scene.clone()
    }

    fn spawn_combatants(&mut self, sim: &BattleSimulation) {
        self.spawn_side_actors(sim, CombatSide::Player);
        self.spawn_side_actors(sim, CombatSide::Enemy);
    }

    fn spawn_side_actors(&mut self, sim: &BattleSimulation, side_filter: CombatSide) {
        self.spawn_actors(sim, sim.combatants.iter().filter(|c| c.side == side_filter));
    }

    fn spawn_actors<'a>(
        &mut self,
        sim: &BattleSimulation,
        combatants: impl IntoIterator<Item = &'a Combatant>,
    ) {
        const FALLBACK_ROLE_MODELS: [&str; 4] = ["101", "103", "106", "105"];

        for c in combatants {
            if self.actors.contains_key(&c.id) {
                continue;
            }
            let (home_pos, facing_target) = match c.side {
                CombatSide::Player => (
                    PARTY_SLOTS[c.slot.min(PARTY_SLOTS.len() - 1)],
                    MONSTER_SLOTS[1],
                ),
                CombatSide::Enemy => (
                    MONSTER_SLOTS[c.slot.min(MONSTER_SLOTS.len() - 1)],
                    PARTY_SLOTS[1],
                ),
            };

            let model_name = if !c.model.is_empty() {
                c.model.clone()
            } else if let Some(rs) = c.role_slot {
                FALLBACK_ROLE_MODELS[rs.min(3)].to_string()
            } else {
                continue;
            };

            let entity_name = format!("combat_{:?}_{}", c.side, c.id);
            let Ok((entity, pick_mesh)) = self
                .loader
                .load_combat_actor(&entity_name, &model_name, Some("Z01"))
                .or_else(|_| {
                    self.loader
                        .load_combat_actor(&entity_name, &model_name, None)
                })
            else {
                log::warn!(
                    "CombatPresentation: failed to load actor model '{}' for '{}'",
                    model_name,
                    c.name
                );
                continue;
            };

            let turned_back =
                self.elapsed == 0.0 && should_spawn_turned_back(c.side, sim.config.advantage);
            orient_actor_toward(
                &mut entity.transform().borrow_mut(),
                home_pos,
                effective_facing_target(home_pos, facing_target, turned_back),
            );

            // Attach equipped weapon DFF model(s) to the actor's native RenderWare
            // hand bone hooks (`hook_LHWeapon`, `hook_RHWeapon` — mirrored per-frame by
            // `ArmatureComponent` in `loaders/dff.rs`).
            let mut ranged_weapon =
                model_name == "106" || model_name == "107" || c.physical_atk_range == 1;
            let anim = entity
                .get_component(IPal4ActorAnimationController::uuid())
                .and_then(|c| c.query_interface::<IPal4ActorAnimationController>());
            let mut weapon_assets = None;
            let mut weapon_effect_eft = None;
            if let Some(weapon_id) = c.equipped_weapon {
                if let Some(equip) = sim.gameplay.equipment.get(&weapon_id) {
                    if equip.kind == EquipmentType::Zither {
                        ranged_weapon = true;
                    }
                    if let (Some(role_slot), Some(ef3)) =
                        (c.role_slot, sim.gameplay.equipment_effects.get(&weapon_id))
                    {
                        const WEAPON_EF3_TAGS: [&str; 4] = [
                            "weapon_ef3_0",
                            "weapon_ef3_1",
                            "weapon_ef3_2",
                            "weapon_ef3_3",
                        ];
                        if let Some(&tag) = WEAPON_EF3_TAGS.get(role_slot) {
                            weapon_effect_eft = Some(WeaponEffect {
                                tag,
                                name: ef3.clone(),
                                started_revision: None,
                            });
                        }
                    }
                    let infusion_hef = c
                        .role_slot
                        .and_then(|slot| sim.weapon_infusions.get(slot).copied().flatten())
                        .and_then(|rx| sim.gameplay.infusion_weapon_hef(rx, equip.kind))
                        .map(str::to_owned);
                    weapon_assets = Some(CombatWeaponAssets {
                        kind: equip.kind,
                        role_slot: c.role_slot,
                        model: equip.model.clone(),
                        lhand: sim
                            .gameplay
                            .equipment_lhand_models
                            .get(&weapon_id)
                            .cloned()
                            .unwrap_or_default(),
                        rhand: sim
                            .gameplay
                            .equipment_rhand_models
                            .get(&weapon_id)
                            .cloned()
                            .unwrap_or_default(),
                        texture: equip.texture.clone(),
                        trails: [
                            sim.gameplay.equipment_trail_ef1.get(&weapon_id).cloned(),
                            if infusion_hef.is_none() {
                                sim.gameplay.equipment_trail_ef2.get(&weapon_id).cloned()
                            } else {
                                None
                            },
                        ],
                        infusion_hef,
                    });
                }
            } else if let Some(role_slot) = c.role_slot {
                // Native `cbRole::equipWeapon` (`pal4_dump.exe` `0x539b89..0x539d02`):
                // unarmed party members attach their default role weapon model.
                if let Some((kind, default_model, default_tex)) =
                    native_default_unarmed_weapon(role_slot, &model_name, sim.story_plot)
                {
                    if kind == EquipmentType::Zither {
                        ranged_weapon = true;
                    }
                    weapon_assets = Some(CombatWeaponAssets {
                        kind,
                        role_slot: Some(role_slot),
                        model: default_model.into(),
                        lhand: String::new(),
                        rhand: String::new(),
                        texture: default_tex.into(),
                        trails: [None, None],
                        infusion_hef: None,
                    });
                }
            }
            if let Some(weapon) = &weapon_assets {
                weapon.attach(
                    &entity,
                    anim.as_ref(),
                    &mut self.eft_player,
                    &self.scene,
                    &self.loader,
                );
            }

            if self
                .scene
                .inner::<CoreScene>()
                .user_data::<super::super::shadow_projector::ShadowReceiverWorld>()
                .is_none()
            {
                let shadow_radius = if c.is_boss { 54.0 } else { 38.0 };
                if let Some(shadow) = build_combat_shadow_entity(&self.loader, shadow_radius) {
                    entity.attach(shadow);
                }
            }

            bind_actor_playback_rate(&entity, &self.actor_playback_rate);
            self.scene.add_entity(entity.clone());

            if let Some(ref ctrl) = anim {
                if let Ok(idle) = self.loader.load_animation(&model_name, "Z01") {
                    ctrl.set_default(idle.keyframes, idle.events);
                    ctrl.play_default();
                }
            }

            self.actors.insert(
                c.id,
                ActorVisual {
                    side: c.side,
                    model_name,
                    last_clip: String::new(),
                    entity,
                    amf_efts: None,
                    pick_mesh,
                    anim,
                    weapon_assets,
                    alt_model: None,
                    home_pos,
                    facing_target,
                    turned_back,
                    lunge: None,
                    action_recover_timer: 0.0,
                    ranged_weapon,
                    weapon_effect_eft,
                    dead: !c.alive(),
                    fled: c.fled,
                    final_hit: None,
                    death_hide_timer: 0.0,
                    death_fade_model: None,
                },
            );

            // The native attachment registers one repeat; indefinite root tasks
            // keep running until the actor stops the effect (`0x52e042`, `0x52dc4c`).
            if c.alive() && !c.fled {
                if let Some(mid) = c.monster_id {
                    for (idx, &(eft_name, bind)) in boss_innate_auras(mid).iter().enumerate() {
                        self.start_boss_aura(c.id, idx, eft_name, bind);
                    }
                }
            }
        }
    }

    pub fn on_events(
        &mut self,
        events: &[CombatEvent],
        sim: &BattleSimulation,
        catalog: &CombatCatalog,
    ) {
        self.present_events(events, sim, catalog, None, None);
    }

    fn present_events(
        &mut self,
        events: &[CombatEvent],
        sim: &BattleSimulation,
        catalog: &CombatCatalog,
        resolved_cast: Option<EftActionId>,
        resolved_strike: Option<AmfEftOwner>,
    ) {
        let mut last_spell_caster: Option<CombatantId> = None;
        let mut last_spell_target_ef: Option<(String, String)> = None;
        let mut last_action_hit_delay: f32 = 0.0;
        let mut last_eft_action = resolved_cast;
        let mut last_offensive_item_caster: Option<CombatantId> = None;
        let mut last_offensive_item_target_ef: Option<(&'static str, &'static str)> = None;
        let mut last_offensive_item_hit_targets: Vec<CombatantId> = Vec::new();
        let mut attack_hp_target = None;
        let mut attack_hp_followups: Vec<PendingHitCue> = Vec::new();
        let mut attack_knockouts = Vec::new();
        let mut impact_span = None;
        let mut counter_span = None;
        for (index, ev) in events.iter().enumerate() {
            let impact_target = impact_span
                .filter(|&(end, _)| index < end)
                .map(|(_, target)| target);
            let cast_impact = last_eft_action.zip(impact_target);
            match ev {
                CombatEvent::CastTargetImpact {
                    target,
                    event_count,
                } => {
                    impact_span = Some((index + 1 + event_count, *target));
                }
                CombatEvent::WaveStarted {
                    wave_index,
                    total_waves,
                    ..
                } => {
                    // Hide defeated enemies from the previous wave and spawn the new wave's actors.
                    let pending_knockouts = self.pending_knockouts();
                    self.actors.retain(|id, actor| {
                        let keep = actor.side != CombatSide::Enemy
                            || actor.final_hit.is_some()
                            || (actor.dead && actor.death_hide_timer > 0.0)
                            || pending_knockouts.contains(id);
                        if !keep {
                            actor.entity.set_visible(false);
                        }
                        keep
                    });
                    self.spawn_side_actors(sim, CombatSide::Enemy);
                    // Original PAL4 `me_join_stage` (`0x53d3a0`) plays `EFF7.eft` when reinforcement monsters join stage.
                    let enemy_ids: Vec<CombatantId> = sim
                        .combatants
                        .iter()
                        .filter(|c| c.side == CombatSide::Enemy && c.alive())
                        .map(|c| c.id)
                        .collect();
                    for eid in enemy_ids {
                        self.play_actor_position_eft("EFF7", eid);
                    }
                    self.show_action_banner(
                        format!("连战 {}/{}", wave_index, total_waves),
                        COMBAT_HINT_DURATION,
                    );
                }
                CombatEvent::ReserveEnemyEntered { spawned_id, .. } => {
                    self.spawn_actors(
                        sim,
                        sim.combatant(*spawned_id)
                            .or_else(|| sim.defeated_monsters.iter().find(|c| c.id == *spawned_id)),
                    );
                    // Original PAL4 `me_join_stage` (`0x53d3a0`) plays `EFF7.eft` when a reserve monster joins.
                    self.play_actor_position_eft("EFF7", *spawned_id);
                }
                CombatEvent::PhysicalStrikeStarted {
                    attacker,
                    target,
                    protected,
                    counter,
                } => {
                    if let Some(protected) = protected {
                        self.present_protection(*target, *protected, sim);
                    }
                    let owner = self.amf_eft_owner(None);
                    self.timed_physical = Some(TimedPhysicalPlayback {
                        action: owner.slots,
                        attacker: *attacker,
                        has_amf_impact: self.amf_atk_tick(*attacker, "Z03").is_some(),
                    });
                    self.enqueue_physical_strike(
                        PhysicalStrike {
                            attacker: *attacker,
                            target: *target,
                            owner,
                            counter: *counter,
                            after: resolved_strike
                                .filter(|_| *counter)
                                .map(|owner| owner.slots),
                            cues: Vec::new(),
                        },
                        sim,
                    );
                }
                CombatEvent::AttackPerformed {
                    attacker,
                    target,
                    protected_by,
                    hit,
                    blocked,
                    crit,
                    damage,
                    ..
                } => {
                    let effective_target = protected_by.unwrap_or(*target);
                    let show_damage = attack_hp_target.take() == Some(effective_target);
                    let counter_source = counter_span
                        .filter(|&(end, source, _)| index < end && source == *attacker)
                        .map(|(_, _, after)| after);
                    if resolved_strike.is_none()
                        && let Some(protector) = *protected_by
                    {
                        self.present_protection(protector, *target, sim);
                    }
                    let owner = resolved_strike.unwrap_or_else(|| self.amf_eft_owner(None));
                    let mut cues = Vec::new();
                    let mut sfx = Vec::new();
                    if let Some(s) = self.resolve_attack_impact_sfx(*attacker, sim, catalog) {
                        sfx.push(s);
                    }
                    if !hit {
                        // Native `MissTask` (`0x5686bf`: `Z06`) & `ae_attack_missed` (`0x53f649`: `zi0/luokong`).
                        cues.push(PendingHitCue {
                            attack_impact: Some(owner.slots),
                            cast_impact: None,
                            target_id: effective_target,
                            react_clip: Some(native_reaction_clip(false, false)),
                            popup: Some(("落空".to_string(), PopupKind::Miss)),
                            effect_3d: None,
                            authored_eft: None,
                            screen_flash: None,
                            sfx_candidates: sfx,
                            ..Default::default()
                        });
                    } else {
                        if let Some(w) = self.resolve_wounded_sfx(effective_target, sim, catalog) {
                            sfx.push(w);
                        }
                        let popup = show_damage.then(|| {
                            (
                                format!("-{}", damage),
                                if *crit {
                                    PopupKind::Crit
                                } else {
                                    PopupKind::Damage
                                },
                            )
                        });
                        let authored_eft = if *crit {
                            Some(("EFF3".to_string(), String::new(), effective_target))
                        } else if *blocked {
                            Some(("EFF4".to_string(), String::new(), effective_target))
                        } else {
                            None
                        };
                        let screen_flash = if *crit {
                            Some(([1.0, 0.85, 0.35, 0.28], 0.18))
                        } else {
                            None
                        };
                        cues.push(PendingHitCue {
                            attack_impact: Some(owner.slots),
                            cast_impact: None,
                            target_id: effective_target,
                            react_clip: Some(native_reaction_clip(true, *blocked)),
                            popup,
                            effect_3d: Some((Effect3DKind::ImpactRing, 36.0, 0.45)),
                            authored_eft,
                            screen_flash,
                            sfx_candidates: sfx,
                            ..Default::default()
                        });
                    }
                    for mut cue in attack_hp_followups.drain(..) {
                        cue.attack_impact = Some(owner.slots);
                        cues.push(cue);
                    }
                    for target in attack_knockouts.drain(..) {
                        cues.push(PendingHitCue {
                            attack_impact: Some(owner.slots),
                            target_id: target,
                            knockout: true,
                            ..Default::default()
                        });
                    }
                    if resolved_strike.is_some() {
                        for cue in cues {
                            self.fire_hit_cue(cue, sim);
                        }
                        continue;
                    }
                    let strike = PhysicalStrike {
                        attacker: *attacker,
                        target: effective_target,
                        owner,
                        counter: counter_source.is_some(),
                        after: counter_source.flatten(),
                        cues,
                    };
                    self.enqueue_physical_strike(strike, sim);
                }
                CombatEvent::TurnReady { .. } => {
                    // An ATB tick can contain several turns in one event batch.
                    last_eft_action = None;
                    last_action_hit_delay = 0.0;
                }
                CombatEvent::ActionRailReady { .. } => {
                    let camera_pos =
                        atb_ready_camera_position(self.camera_projection_scale(4.0 / 3.0).0);
                    let _ = self.eft_player.play_non_blocking_placed(
                        "jdg",
                        camera_pos,
                        camera_pos,
                        EftRootPlacement::CameraRelative,
                        &self.scene,
                        &self.loader,
                    );
                }
                CombatEvent::JointAttackTriggered { .. } => {
                    // The partner's QuickAttack is already presented by `AttackPerformed`.
                    self.joint_attack_hint_timer = 1.2;
                }
                CombatEvent::CounterAttack {
                    attacker,
                    target,
                    event_count,
                    ..
                } => {
                    let end = index + 1 + (*event_count).min(events.len() - index - 1);
                    if events[index + 1..end].iter().any(|event| {
                        matches!(event, CombatEvent::AttackPerformed { attacker: source, .. } if source == attacker)
                    }) {
                        let after = self.queued_physical_strikes.iter().rev()
                            .find(|strike| strike.attacker == *target)
                            .map(|strike| strike.owner.slots)
                            .or_else(|| self.active_physical_strikes.get(target).map(|(owner, _)| owner.slots));
                        counter_span = Some((end, *attacker, after));
                    } else if resolved_strike.is_none() {
                        self.push_popup(*attacker, "反击".to_string(), PopupKind::Counter, sim);
                    }
                }
                CombatEvent::MagicCast {
                    caster,
                    magic_id,
                    target,
                    targets,
                    ..
                } => {
                    let id = self.allocate_eft_action_id();
                    let action = Some(id);
                    // Native `cbRole::getSkillAnim` (`pal4_dump.exe` `0x539160` -> `0x564f3c`) defaults to `Z07`.
                    let clip = catalog
                        .magic_meta
                        .get(magic_id)
                        .map(|m| m.animation.as_str())
                        .filter(|s| !s.is_empty())
                        .unwrap_or("Z07");
                    let owner = Some(self.amf_eft_owner(action));
                    self.play_actor_clip_with_efts(
                        *caster,
                        clip,
                        Pal4ActorAnimationConfig::OneTime,
                        owner,
                    );
                    let elem = sim.gameplay.magics.get(magic_id).map(|m| m.element);
                    let elem_sfx: &[&str] = match elem {
                        Some(0) => &["WE001", "WB005", "WA05"],
                        Some(1) => &["WE010", "WB006", "WA05"],
                        Some(2) => &["WE020", "WB007", "WA06"],
                        Some(3) => &["WE030", "WB008", "WA05"],
                        Some(4) => &["WE040", "WB009", "WA06"],
                        _ => &["WA05", "WA06", "WA04"],
                    };
                    let flash_rgba = match elem {
                        Some(0) => [0.22, 0.72, 1.0, 0.22],  // Water
                        Some(1) => [1.0, 0.36, 0.16, 0.24],  // Fire
                        Some(2) => [0.78, 0.42, 1.0, 0.24],  // Thunder
                        Some(3) => [0.28, 0.92, 0.56, 0.20], // Wind
                        Some(4) => [0.92, 0.72, 0.28, 0.22], // Earth
                        _ => [0.35, 0.65, 1.0, 0.18],
                    };
                    self.push_vfx(*caster, VfxKind::ElementalRing, flash_rgba, 0.65, sim);
                    let mut launch = CastLaunch {
                        targets: targets.clone(),
                        repeat_target: Some((
                            *target,
                            sim.gameplay.magics.get(magic_id).map_or(0, |m| m.target),
                        )),
                        ..Default::default()
                    };
                    last_spell_target_ef = None;
                    if let Some(meta) = catalog.magic_meta.get(magic_id) {
                        if !meta.effect.is_empty() {
                            launch.fallback.push((meta.effect.clone(), String::new()));
                        }
                        if !meta.target_ef.is_empty() {
                            launch.authored =
                                Some((meta.target_ef.clone(), meta.target_bind.clone()));
                        }
                    }
                    if let Some(skill_id) = sim
                        .gameplay
                        .magics
                        .get(magic_id)
                        .map(|m| m.attached_skill)
                        .filter(|&id| id > 0)
                    {
                        if let Some(vfx) = catalog.skill_vfx.get(&skill_id) {
                            if !vfx.ef.is_empty() {
                                launch.fallback.push((vfx.ef.clone(), vfx.bind.clone()));
                            }
                        }
                    }
                    let has_root = launch.authored.is_some() || !launch.fallback.is_empty();
                    if !has_root {
                        // Only play fallback SFX when no authored `.eft` SoundTask was queued.
                        self.play_sfx_first(elem_sfx);
                        self.spawn_3d_effect(Effect3DKind::MagicCircle, *caster, 2.0, 1.15);
                    }
                    self.register_cast(id, *caster, clip, launch);
                    let launch_tick = self.amf_atk_tick(*caster, clip);
                    if sim.pending_cast_caster() == Some(*caster) {
                        self.bind_timed_cast(id, *caster, launch_tick.is_some(), None);
                    }
                    last_spell_caster = Some(*caster);
                    last_action_hit_delay =
                        launch_tick.unwrap_or(if has_root { 0.55 } else { 0.28 });
                    last_eft_action = action;
                    if let Some(m) = sim.gameplay.magics.get(magic_id) {
                        // Native `ae_cast_magic` (`pal4_dump.exe` `0x53f900..0x53f959`):
                        // hides `CombathintWindow` and shows `Combathint2Window` for `2.0s`.
                        self.show_action_banner(m.name.clone(), COMBAT_HINT_DURATION);
                    }
                    self.screen_flash = Some((flash_rgba, 0.25));
                }
                CombatEvent::MagicMissed { target, .. } => {
                    self.pending_hit_cues.push(PendingHitCue {
                        delay_sec: last_action_hit_delay,
                        cast_impact: last_eft_action.map(|id| (id, *target)),
                        target_id: *target,
                        react_clip: Some(native_reaction_clip(false, false)),
                        popup: Some(("落空".into(), PopupKind::Miss)),
                        effect_3d: None,
                        authored_eft: None,
                        screen_flash: None,
                        sfx_candidates: Vec::new(),
                        ..Default::default()
                    });
                }
                CombatEvent::StuntUsed {
                    caster,
                    stunt_id,
                    target,
                    targets,
                    ..
                } => {
                    let id = self.allocate_eft_action_id();
                    let action = Some(id);
                    let owner = Some(self.amf_eft_owner(action));
                    let clip = catalog
                        .stunt_meta
                        .get(stunt_id)
                        .map(|s| s.animation.as_str())
                        .filter(|s| !s.is_empty())
                        .unwrap_or("Z07");
                    let act_type = catalog
                        .stunt_meta
                        .get(stunt_id)
                        .map(|s| s.act_type)
                        .unwrap_or(0);
                    // Native `StuntPipeline` (`pal4_dump.exe` `0x568f63..0x569095`,
                    // `0x5696a3..0x5697f6`): `ACTTYPE == 1` schedules `RunTask` to cross-side
                    // target and back; `ACTTYPE == 2` schedules `TranslateActorTask` blink to
                    // cross-side target and back; `0` stays in place.
                    let primary_target = targets.first().copied();
                    let mut stunt_run_out = 0.0f32;
                    let mut clip_played_by_lunge = false;
                    if let Some(target_id) = primary_target {
                        let same_side = self
                            .actors
                            .get(caster)
                            .zip(self.actors.get(&target_id))
                            .is_some_and(|(a, b)| a.side == b.side);
                        match stunt_movement_mode(act_type, same_side) {
                            StuntMovementMode::RunToTarget => {
                                stunt_run_out = self.trigger_lunge(*caster, target_id, clip, owner);
                                clip_played_by_lunge = true;
                            }
                            StuntMovementMode::TranslateToTarget => {
                                self.trigger_translate_lunge(*caster, target_id, clip, owner);
                                clip_played_by_lunge = true;
                            }
                            StuntMovementMode::InPlace => {}
                        }
                    }
                    if !clip_played_by_lunge {
                        self.play_actor_clip_with_efts(
                            *caster,
                            clip,
                            Pal4ActorAnimationConfig::OneTime,
                            owner,
                        );
                    }
                    self.push_vfx(
                        *caster,
                        VfxKind::ElementalRing,
                        [1.0, 0.62, 0.22, 0.90],
                        0.75,
                        sim,
                    );
                    let mut launch = CastLaunch {
                        targets: targets.clone(),
                        repeat_target: Some((
                            *target,
                            sim.gameplay.stunts.get(stunt_id).map_or(0, |s| s.target),
                        )),
                        ..Default::default()
                    };
                    last_spell_target_ef = None;
                    let mut stunt_skill_id = 0;
                    if let Some(meta) = catalog.stunt_meta.get(stunt_id) {
                        stunt_skill_id = meta.attached_skill;
                        if !meta.effect.is_empty() {
                            launch.fallback.push((meta.effect.clone(), String::new()));
                        }
                        if !meta.target_ef.is_empty() {
                            launch.authored =
                                Some((meta.target_ef.clone(), meta.target_bind.clone()));
                        }
                    }
                    if stunt_skill_id > 0 {
                        if let Some(vfx) = catalog.skill_vfx.get(&stunt_skill_id) {
                            if !vfx.ef.is_empty() {
                                launch.fallback.push((vfx.ef.clone(), vfx.bind.clone()));
                            }
                        }
                    }
                    let has_root = launch.authored.is_some() || !launch.fallback.is_empty();
                    if !has_root {
                        self.play_sfx_first(&["WE050", "WB012", "WA07", "WA08", "WA04"]);
                        self.spawn_3d_effect(Effect3DKind::MagicCircle, *caster, 2.0, 1.25);
                    }
                    self.register_cast(id, *caster, clip, launch);
                    let launch_tick = self.amf_atk_tick(*caster, clip);
                    if sim.pending_cast_caster() == Some(*caster) {
                        self.bind_timed_cast(id, *caster, launch_tick.is_some(), None);
                    }
                    last_spell_caster = Some(*caster);
                    last_action_hit_delay =
                        stunt_run_out + launch_tick.unwrap_or(if has_root { 0.55 } else { 0.30 });
                    last_eft_action = action;
                    if let Some(s) = sim.gameplay.stunts.get(stunt_id) {
                        // Native `ae_stunt` (`pal4_dump.exe` `0x53f9e0..0x53fa39`):
                        // hides `CombathintWindow` and shows `Combathint2Window` for `2.0s`.
                        self.show_action_banner(s.name.clone(), COMBAT_HINT_DURATION);
                    }
                    self.screen_flash = Some(([1.0, 0.55, 0.2, 0.24], 0.26));
                }
                CombatEvent::ItemStarted {
                    actor,
                    item_id,
                    anchor,
                } => {
                    let id = self.allocate_eft_action_id();
                    let owner = self.amf_eft_owner(Some(id));
                    let item = sim.gameplay.properties.get(item_id);
                    let meta = catalog.property_vfx.get(item_id);
                    let clip = item_action_presentation(
                        item.map_or(0, |item| item.target),
                        meta.map_or(0, |meta| meta.atk_type),
                    )
                    .clip;
                    let clock = if clip == "Z08" {
                        ItemClock::Marker
                    } else if meta.is_some_and(|meta| meta.atk_type != 0) {
                        ItemClock::Cast {
                            delay: meta.map_or(0.0, |meta| meta.atk_delay),
                            elapsed: None,
                        }
                    } else {
                        ItemClock::Throw {
                            item: *item_id,
                            flight: None,
                        }
                    };
                    if clip == "Z09" {
                        self.face_offensive_item(
                            *actor,
                            *anchor,
                            item.is_some_and(|p| p.target == 4),
                        );
                    }
                    self.play_actor_clip_with_efts(
                        *actor,
                        clip,
                        Pal4ActorAnimationConfig::OneTime,
                        Some(owner),
                    );
                    self.register_cast(id, *actor, clip, Default::default());
                    self.bind_timed_cast(
                        id,
                        *actor,
                        self.amf_atk_tick(*actor, clip).is_some(),
                        Some(clock),
                    );
                    if let Some(playback) = self.timed_cast.as_mut() {
                        playback.item_target = Some(*anchor);
                    }
                    self.play_sfx_first(&["WA09", "WA10"]);
                    if let Some(item) = item {
                        self.show_action_banner(item.name.clone(), COMBAT_HINT_DURATION);
                    }
                }
                CombatEvent::ItemTargetImpact {
                    actor,
                    target,
                    skill_id,
                } => {
                    if let Some(vfx) = catalog.skill_vfx.get(skill_id)
                        && !vfx.ef.is_empty()
                    {
                        self.play_authored_eft_at_bind(&vfx.ef, &vfx.bind, *actor, Some(*target));
                    }
                }
                CombatEvent::ItemTargetEffect { actor, target } => {
                    self.play_item_target_effect(*actor, *target);
                }
                CombatEvent::SkillTargetEffect { target, skill_id } => {
                    if let Some(vfx) = catalog.skill_vfx.get(skill_id)
                        && !vfx.ef1.is_empty()
                        && let Some(actor) = self.actors.get(target)
                        && let Some((anchor, facing, placement)) =
                            cast_root_placement(actor, &vfx.bind1)
                    {
                        self.eft_player.play_group_managed_placed(
                            &vfx.ef1,
                            anchor,
                            facing,
                            placement,
                            &self.scene,
                            &self.loader,
                        );
                    }
                }
                CombatEvent::ItemUsed { actor, item_id } => {
                    if self
                        .timed_cast
                        .as_ref()
                        .is_some_and(|cast| cast.item_clock.is_some() && cast.caster == *actor)
                    {
                        continue;
                    }
                    last_eft_action = None;
                    last_action_hit_delay = 0.0;
                    // Native `cbUsePropertyCommand::buildTasks` (`pal4_dump.exe` `0x569b20..0x569d78`):
                    // branches on `Property.TARGET` (`2` single enemy / `4` all enemies vs ally/support),
                    // NOT `Property.TYPE` (`category`), and then on `Property.PA_ATK_TYPE` (`+0x9c`).
                    let target_type = sim
                        .gameplay
                        .properties
                        .get(item_id)
                        .map(|p| p.target)
                        .unwrap_or(0);
                    let atk_type = catalog
                        .property_vfx
                        .get(item_id)
                        .map(|v| v.atk_type)
                        .unwrap_or(0);
                    let pres = item_action_presentation(target_type, atk_type);
                    let owner = Some(self.amf_eft_owner(None));
                    self.play_actor_clip_with_efts(
                        *actor,
                        pres.clip,
                        Pal4ActorAnimationConfig::OneTime,
                        owner,
                    );
                    self.play_sfx_first(&["WA09", "WA10"]);
                    if let Some((eft_name, eft_bind)) = pres.caster_eft {
                        self.play_item_caster_effect(eft_name, eft_bind, *actor);
                    }
                    last_offensive_item_hit_targets.clear();
                    if pres.enemy_target_eft.is_some() {
                        last_offensive_item_caster = Some(*actor);
                        last_offensive_item_target_ef = pres.enemy_target_eft;
                    } else {
                        last_offensive_item_caster = None;
                        last_offensive_item_target_ef = None;
                    }
                    if let Some(p) = sim.gameplay.properties.get(item_id) {
                        // Native `ae_use_property` (`pal4_dump.exe` `0x53f970..0x53f9c9`):
                        // hides `CombathintWindow` and shows `Combathint2Window` for `2.0s`.
                        self.show_action_banner(p.name.clone(), COMBAT_HINT_DURATION);
                        // Preserve the generic EF fallback; native 9132 cues use EF1 at execution.
                        if p.skill_id > 0 {
                            if let Some(vfx) = catalog.skill_vfx.get(&p.skill_id) {
                                if !vfx.ef.is_empty() {
                                    last_spell_caster = Some(*actor);
                                    last_spell_target_ef = Some((vfx.ef.clone(), vfx.bind.clone()));
                                }
                            }
                        }
                    }
                }
                CombatEvent::HpChanged {
                    target,
                    delta,
                    attack_impact,
                    ..
                } => {
                    if let (Some(caster), Some((target_ef, target_bind))) =
                        (last_spell_caster, &last_spell_target_ef)
                    {
                        let _ = self.play_authored_eft_at_bind(
                            target_ef,
                            target_bind,
                            caster,
                            Some(*target),
                        );
                    }
                    if let (Some(caster), Some((item_ef, item_bind))) =
                        (last_offensive_item_caster, last_offensive_item_target_ef)
                    {
                        // `UsePropertyTask::exec` (`0x55c656..0x55c66a`): plays `EFF14` on
                        // `hook_ef_chest` only when caster and target are on opposite sides.
                        let same_side = sim.combatant(caster).map(|c| c.side)
                            == sim.combatant(*target).map(|t| t.side);
                        if !same_side && !last_offensive_item_hit_targets.contains(target) {
                            last_offensive_item_hit_targets.push(*target);
                            let _ = self.play_item_impact_eft(item_ef, item_bind, *target, None);
                        }
                    }
                    if *delta > 0 {
                        if attack_impact.is_some() {
                            attack_hp_followups.push(PendingHitCue {
                                target_id: *target,
                                popup: Some((format!("+{delta}"), PopupKind::Heal)),
                                ..Default::default()
                            });
                            continue;
                        }
                        self.present_recovery(
                            *target,
                            *delta,
                            PopupKind::Heal,
                            cast_impact,
                            last_action_hit_delay,
                            sim,
                        );
                    } else if *delta < 0 {
                        match attack_impact {
                            Some(PhysicalImpact::Direct) => {
                                attack_hp_target = Some(*target);
                                continue;
                            }
                            Some(PhysicalImpact::Reflected) => {
                                attack_hp_followups.push(PendingHitCue {
                                    target_id: *target,
                                    popup: Some((format!("{delta}"), PopupKind::Damage)),
                                    effect_3d: Some((Effect3DKind::ImpactRing, 38.0, 0.58)),
                                    ..Default::default()
                                });
                                continue;
                            }
                            None => {}
                        }
                        if let Some(caster) = last_spell_caster {
                            if caster != *target {
                                self.spawn_3d_effect_between(
                                    Effect3DKind::SpellOrb,
                                    caster,
                                    *target,
                                    42.0,
                                    45.0,
                                    0.62,
                                );
                            }
                        }
                        let mut sfx = Vec::new();
                        if let Some(w) = self.resolve_wounded_sfx(*target, sim, catalog) {
                            sfx.push(w);
                        }
                        if cast_impact.is_some() {
                            self.pending_hit_cues.push(PendingHitCue {
                                delay_sec: last_action_hit_delay,
                                cast_impact,
                                target_id: *target,
                                react_clip: Some(self.hurt_clip_for(*target)),
                                popup: Some((format!("{}", delta), PopupKind::Damage)),
                                effect_3d: Some((Effect3DKind::ImpactRing, 38.0, 0.58)),
                                authored_eft: None,
                                screen_flash: None,
                                sfx_candidates: sfx,
                                ..Default::default()
                            });
                        } else {
                            let hurt_clip = self.hurt_clip_for(*target);
                            self.play_actor_clip(
                                *target,
                                hurt_clip,
                                Pal4ActorAnimationConfig::OneTime,
                            );
                            self.push_popup(*target, format!("{}", delta), PopupKind::Damage, sim);
                            self.push_vfx(
                                *target,
                                VfxKind::SlashImpact,
                                [1.0, 0.38, 0.28, 0.85],
                                0.42,
                                sim,
                            );
                            self.spawn_3d_effect(Effect3DKind::ImpactRing, *target, 38.0, 0.58);
                        }
                    }
                }
                CombatEvent::MpChanged { target, delta, .. } => {
                    if *delta > 0 {
                        self.present_recovery(
                            *target,
                            *delta,
                            PopupKind::MpHeal,
                            cast_impact,
                            last_action_hit_delay,
                            sim,
                        );
                    }
                }
                CombatEvent::StatusApplied {
                    target,
                    skill_id,
                    kind,
                    ..
                } => {
                    if cast_impact.is_some() {
                        self.pending_hit_cues.push(PendingHitCue {
                            delay_sec: last_action_hit_delay,
                            cast_impact,
                            target_id: *target,
                            status_change: Some((
                                *skill_id,
                                StatusEffectChange::Apply {
                                    kind: *kind,
                                    effect: catalog
                                        .skill_vfx
                                        .get(skill_id)
                                        .map(|vfx| (vfx.ef.clone(), vfx.bind.clone())),
                                },
                            )),
                            ..Default::default()
                        });
                        continue;
                    }
                    self.discard_pending_status(*target, *skill_id);
                    self.stop_status_effect(*target, *skill_id);
                    if let Some(vfx) = catalog.skill_vfx.get(skill_id) {
                        self.start_status_effect(*target, *skill_id, &vfx.ef, &vfx.bind);
                    }
                    if let (Some(caster), Some((item_ef, item_bind))) =
                        (last_offensive_item_caster, last_offensive_item_target_ef)
                    {
                        let same_side = sim.combatant(caster).map(|c| c.side)
                            == sim.combatant(*target).map(|t| t.side);
                        if !same_side && !last_offensive_item_hit_targets.contains(target) {
                            last_offensive_item_hit_targets.push(*target);
                            let _ = self.play_authored_eft_at_bind(
                                item_ef,
                                item_bind,
                                caster,
                                Some(*target),
                            );
                        }
                    }
                    self.show_status_applied(*target, *kind, sim);
                }
                CombatEvent::StatusExpired {
                    target, skill_id, ..
                } => {
                    if cast_impact.is_some() {
                        self.pending_hit_cues.push(PendingHitCue {
                            delay_sec: last_action_hit_delay,
                            cast_impact,
                            target_id: *target,
                            status_change: Some((*skill_id, StatusEffectChange::Remove)),
                            ..Default::default()
                        });
                    } else {
                        self.discard_pending_status(*target, *skill_id);
                        self.stop_status_effect(*target, *skill_id);
                    }
                }
                CombatEvent::ImmunityTriggered { target } => {
                    // Native `ae_immunity_state_a/b` (`pal4_dump.exe` `0x53f89f`): `zi0/mianyi`.
                    let popup = ("免疫".to_string(), PopupKind::Immune);
                    if cast_impact.is_some() {
                        self.pending_hit_cues.push(PendingHitCue {
                            delay_sec: last_action_hit_delay,
                            cast_impact,
                            target_id: *target,
                            popup: Some(popup),
                            ..Default::default()
                        });
                    } else {
                        self.push_popup(*target, popup.0, popup.1, sim);
                    }
                }
                CombatEvent::DefendStarted { actor } => {
                    // Native `FendOff` (`pal4_dump.exe` `0x5682fb`): `Z05`.
                    self.play_actor_clip(*actor, "Z05", Pal4ActorAnimationConfig::OneTime);
                    self.play_sfx_first(&["WA11", "WA09"]);
                    self.push_vfx(
                        *actor,
                        VfxKind::HealPillar,
                        [0.42, 0.78, 1.0, 0.75],
                        0.45,
                        sim,
                    );
                    self.push_popup(*actor, "防御".to_string(), PopupKind::Status, sim);
                }
                CombatEvent::FleeAttempt { actor, succeeded } => {
                    // Native `Flee` (`pal4_dump.exe` `0x568830..0x5689e4`):
                    // Player flee success plays `Z17` on all alive party members (`0x568905`);
                    // Player flee fail plays `Z18` on the acting member (`0x5689e3`).
                    let flee_clip = native_flee_clip(*succeeded);
                    let is_player = self
                        .actors
                        .get(actor)
                        .is_some_and(|v| v.side == CombatSide::Player);
                    if is_player && *succeeded {
                        let alive_party: Vec<CombatantId> = sim
                            .combatants
                            .iter()
                            .filter(|c| c.side == CombatSide::Player && c.alive())
                            .map(|c| c.id)
                            .collect();
                        for cid in alive_party {
                            self.play_actor_clip(cid, flee_clip, Pal4ActorAnimationConfig::OneTime);
                        }
                    } else {
                        self.play_actor_clip(*actor, flee_clip, Pal4ActorAnimationConfig::OneTime);
                    }
                    self.play_sfx_first(&["WA12", "WA10"]);
                    if *succeeded
                        && let Some(v) = self.actors.get_mut(actor)
                        && v.side == CombatSide::Enemy
                    {
                        v.fled = true;
                        v.death_hide_timer = 1.0;
                        // ae_fleed starts EFF6 at the live model position and discards its handle.
                        self.play_actor_position_eft("EFF6", *actor);
                    }
                    // Native `ae_fleeing` (`0x53f710`: `GameString[259]`) & `ae_flee_fail`
                    // (`0x53f790`: `GameString[269]`): hide `Combathint2Window` and display
                    // `CombathintWindow` at `(0.5, 0.15)` for `2.0s` (no floating status text).
                    let msg = if *succeeded {
                        combat_game_string(&sim.gameplay.game_strings, 259, "逃跑成功!")
                    } else {
                        combat_game_string(&sim.gameplay.game_strings, 269, "逃跑失败")
                    };
                    self.show_hint_toast(msg, COMBAT_HINT_DURATION);
                }
                CombatEvent::MemberSwapped { .. } => {
                    self.spawn_side_actors(sim, CombatSide::Player);
                    self.show_hint_toast("换人!", 1.2);
                    self.play_sfx_first(&["WA09", "WA10"]);
                }
                CombatEvent::MonsterSummoned { spawned_ids, .. } => {
                    self.spawn_side_actors(sim, CombatSide::Enemy);
                    for &sid in spawned_ids {
                        // Original PAL4 `me_join_stage` (`0x53d3a0`) plays `EFF7.eft` when a monster joins stage.
                        self.play_actor_position_eft("EFF7", sid);
                        self.push_vfx(
                            sid,
                            VfxKind::StatusPulse,
                            [0.95, 0.45, 1.0, 0.90],
                            0.75,
                            sim,
                        );
                        self.spawn_3d_effect(Effect3DKind::MagicCircle, sid, 2.0, 1.0);
                    }
                    self.show_hint_toast("召唤!", 1.4);
                    self.play_sfx_first(&["WE050", "WA05", "WA06"]);
                }
                CombatEvent::StealResult {
                    item_id,
                    money,
                    succeeded,
                    ..
                } => {
                    // Native `cbCombatEventListener` (`pal4_dump.exe` `0x53ff40..0x540328`):
                    //   - item gained (`0x53ff40`): `GameString[251]` (`0xfb`) + `WA06.WAV`
                    //   - money gained (`0x5400e0`): `GameString[194]` (`0xc2`) + `WA06.WAV`
                    //   - money lost (`0x54021a`): `GameString[267]` (`0x10b`)
                    //   - steal failed (`0x5402c0`): `GameString[268]` (`0x10c`)
                    // All hide `Combathint2Window` and show `CombathintWindow` for `2.0s`.
                    let (msg, play_gain_sfx) = if !*succeeded {
                        (
                            combat_game_string(&sim.gameplay.game_strings, 268, "偷窃失败"),
                            false,
                        )
                    } else if *money > 0 {
                        (
                            format_combat_game_string_int(
                                &sim.gameplay.game_strings,
                                194,
                                *money,
                                |v| format!("获得 {} 文", v),
                            ),
                            true,
                        )
                    } else if *money < 0 {
                        (
                            format_combat_game_string_int(
                                &sim.gameplay.game_strings,
                                267,
                                -*money,
                                |v| format!("失去 {} 文", v),
                            ),
                            false,
                        )
                    } else if let Some(id) = item_id {
                        let name = sim
                            .gameplay
                            .properties
                            .get(id)
                            .map(|p| p.name.as_str())
                            .unwrap_or("物品");
                        (
                            format_combat_game_string_str_int(
                                &sim.gameplay.game_strings,
                                251,
                                name,
                                1,
                                |n, c| format!("获得 {} ×{}", n, c),
                            ),
                            true,
                        )
                    } else {
                        ("偷窃成功!".to_string(), true)
                    };
                    self.show_hint_toast(msg, COMBAT_HINT_DURATION);
                    if play_gain_sfx {
                        self.play_sfx_first(&["WA06"]);
                    }
                }
                CombatEvent::CombatantDefeated {
                    id, attack_impact, ..
                } => {
                    self.pending_hit_cues
                        .retain(|cue| cue.target_id != *id || cue.status_change.is_none());
                    if cast_impact.is_some() {
                        self.pending_hit_cues.push(PendingHitCue {
                            delay_sec: last_action_hit_delay,
                            cast_impact,
                            target_id: *id,
                            knockout: true,
                            ..Default::default()
                        });
                    } else if attack_impact.is_some() {
                        attack_knockouts.push(*id);
                    } else {
                        self.present_knockout(*id, sim);
                    }
                }
                CombatEvent::BattleEnded { outcome } => {
                    self.sync_ui_control_camera(None);
                    // Victory/Defeat presentation (`CA47.eft`, `Z14`/`Z15`, ending banner) is
                    // deferred to `on_battle_ending()` once the killing-blow animation and
                    // authored effects finish (`!is_action_busy()`). Fled skips
                    // `BattleDirectorPhase::Ending`, so show its banner immediately.
                    if *outcome == super::state::BattleOutcome::Fled {
                        self.show_action_banner("成功撤退", 3.0);
                    }
                }
                _ => {}
            }
        }
        self.prune_departed_actors(sim);
        self.pending_hit_cues.retain(|cue| {
            cue.status_change.is_none()
                || (self
                    .actors
                    .get(&cue.target_id)
                    .is_some_and(|actor| !actor.fled)
                    && sim.combatant(cue.target_id).is_some_and(Combatant::alive))
        });
        self.sync_status_effects(sim, catalog);
        self.sync_boss_auras(sim);
    }

    /// Triggers post-combat victory/defeat presentation once the final action and
    /// `cbFinalHitTask` have completed and the director enters `BattleDirectorPhase::Ending`.
    pub(super) fn on_battle_ending(
        &mut self,
        outcome: super::state::BattleOutcome,
        sim: &mut BattleSimulation,
    ) {
        self.sync_ui_control_camera(None);
        if outcome == super::state::BattleOutcome::Victory {
            // Original PAL4 `combat_over` (`0x53cda0`, result == 1) plays `CA47.eft`
            // (12-point orbital `TrackTask` around the celebrating party).
            let _ = self.eft_player.play_camera(
                "victory",
                VICTORY_CAMERA_EFT,
                None,
                EftCameraPlayback::NonBlocking,
                &self.scene,
                &self.loader,
            );
            for actor in sim
                .combatants
                .iter()
                .filter(|c| c.side == CombatSide::Player && c.alive())
            {
                // WinAction::build draws from combat MT even before clip lookup.
                let prefer_z15 = sim.rng.next_probability_wide() > 0.5;
                if let Some(v) = self.actors.get_mut(&actor.id) {
                    if let Some(ref ctrl) = v.anim {
                        let (primary, fallback) = if prefer_z15 {
                            ("Z15", "Z14")
                        } else {
                            ("Z14", "Z15")
                        };
                        let win_clip = if self.loader.load_animation(&v.model_name, primary).is_ok()
                        {
                            primary
                        } else {
                            fallback
                        };
                        if self.loader.load_animation(&v.model_name, win_clip).is_ok() {
                            ctrl.play_action(win_clip, Pal4ActorAnimationConfig::PauseOnHold);
                            v.action_recover_timer = 0.0;
                        }
                    }
                }
            }
        }
        // Original PAL4 (`0x579ff0..0x57a135`) displays `zhangdoushibai` ("战斗失败")
        // for 4.0s on defeat before closing the combat system.
        let (banner, duration) = match outcome {
            super::state::BattleOutcome::Victory => ("战斗胜利!", 3.0),
            super::state::BattleOutcome::Defeat => ("战斗失败", 4.0),
            super::state::BattleOutcome::Fled => ("成功撤退", 3.0),
            super::state::BattleOutcome::Ongoing => ("", 0.0),
        };
        if !banner.is_empty() {
            self.show_action_banner(banner, duration);
        }
    }

    /// Shows `Combathint2Window` (`action_banner`) and hides `CombathintWindow` (`hint_toast`),
    /// matching `pal4_dump.exe` (`0x4ab8e0` before `0x549f70` in `0x53f6a0/0x53f900/0x53f970/0x53f9e0`).
    pub fn show_action_banner(&mut self, text: impl Into<String>, duration: f32) {
        self.hint_toast = None;
        self.action_banner = Some((text.into(), duration));
    }

    /// Shows `CombathintWindow` (`hint_toast`) and hides `Combathint2Window` (`action_banner`),
    /// matching `pal4_dump.exe` (`0x54a2c0` before `0x4ab5e0` in `0x53f710/0x53f790/0x53ff40/0x5400e0/0x5402c0`).
    pub fn show_hint_toast(&mut self, text: impl Into<String>, duration: f32) {
        self.action_banner = None;
        self.hint_toast = Some((text.into(), duration));
    }

    /// Plays the original PAL4 level-up celebration (`EFF17.eft` + `WA17.wav`,
    /// `pal4_dump.exe` `0x542828`) on a surviving active party member.
    pub fn play_level_up_effect(&mut self, actor_id: CombatantId) {
        // Native `LevelUp` (`pal4_dump.exe` `0x565921`, `0x542860`) plays `Z16` alongside `EFF17.eft` on `hook_ef_pos`.
        self.play_actor_clip(actor_id, "Z16", Pal4ActorAnimationConfig::OneTime);
        if let Some((anchor, facing, placement)) = self
            .actors
            .get(&actor_id)
            .and_then(|actor| cast_root_placement(actor, "hook_ef_pos"))
        {
            self.eft_player.play_non_blocking_placed(
                "EFF17",
                anchor,
                facing,
                placement,
                &self.scene,
                &self.loader,
            );
        }
        self.play_sfx_first(&["WA17", "WA18"]);
    }

    /// Matches original PAL4 `cbActionSequence::updateActionState` (`0x528200`) /
    /// `cbCombatActor::checkMoveInActionSequence` (`0x52b4b0`): ATB remains paused
    /// while the battle entry curtain, any actor's lunge/action/dying clip, or
    /// an active `.eft`/3D skill VFX is still playing.
    pub fn is_action_busy(&self) -> bool {
        if self.entry_fade > 0.05
            || !self.pending_hit_cues.is_empty()
            || !self.queued_physical_strikes.is_empty()
            || self.timed_physical.is_some()
            || !self.active_casts.is_empty()
            || self.timed_cast.is_some()
            || self.eft_player.has_blocking_effect()
        {
            return true;
        }
        if self.effects_3d.iter().any(|e| e.active) {
            return true;
        }
        self.actors.values().any(|a| {
            a.lunge.is_some()
                || (a.action_recover_timer > 0.0 && !a.has_cast_animation())
                || a.death_hide_timer > 0.0
        })
    }

    pub fn update(&mut self, delta_sec: f32, ending: bool, sim: &BattleSimulation) -> f32 {
        self.update_inner(
            delta_sec,
            ending,
            &mut SimulationAccess::Snapshot(sim),
            &mut Vec::new(),
        )
    }

    pub(super) fn update_live(
        &mut self,
        delta_sec: f32,
        ending: bool,
        sim: &mut BattleSimulation,
    ) -> (f32, Vec<CombatEvent>) {
        let mut events = Vec::new();
        let scale = self.update_inner(
            delta_sec,
            ending,
            &mut SimulationAccess::Live(sim),
            &mut events,
        );
        (scale, events)
    }

    fn update_inner(
        &mut self,
        delta_sec: f32,
        ending: bool,
        access: &mut SimulationAccess<'_>,
        events: &mut Vec<CombatEvent>,
    ) -> f32 {
        let sim = access.read();
        let raw_dt = delta_sec.clamp(0.0, 0.1);
        let time_scale = self.eft_player.time_scale;
        // The scene ticks after the director. Keep this frame's sample even if an EFT writes a new scale.
        self.actor_playback_rate.set(time_scale);
        let dt = raw_dt * time_scale;
        self.elapsed += dt;
        if self.entry_fade > 0.0 {
            self.entry_fade = (self.entry_fade - raw_dt * 2.2).max(0.0);
        }

        // Advance 3-phase `RunTask(Z02) -> ActionHold(Z03/stunt) -> RunBack(Z02)` movement
        // (`pal4_dump.exe` `0x559b60..0x559c92`) & idle recovery.
        let mut cleared_turned_back_side: Option<CombatSide> = None;
        let mut pending_lunge_clips = Vec::new();
        let mut arrival_pose_dt = HashMap::new();
        let mut finished_death = false;
        let mut next_target_by_attacker = BTreeMap::new();
        for strike in &self.queued_physical_strikes {
            next_target_by_attacker
                .entry(strike.attacker)
                .or_insert(strike.target);
        }
        let offensive_item = self
            .timed_cast
            .as_ref()
            .filter(|cast| cast.is_offensive_item())
            .map(|cast| cast.action);
        for (&actor_id, actor) in &mut self.actors {
            if let Some(mut lunge) = actor.lunge.take() {
                lunge.phase_elapsed += dt;
                match lunge.phase {
                    LungePhase::RunOut => {
                        let t = if lunge.run_duration <= 0.001 {
                            1.0
                        } else {
                            (lunge.phase_elapsed / lunge.run_duration).clamp(0.0, 1.0)
                        };
                        let pos = lerp_vec3(actor.home_pos, lunge.attack_pos, t);
                        orient_actor_toward(
                            &mut actor.entity.transform().borrow_mut(),
                            pos,
                            lunge.target_pos,
                        );
                        if t >= 1.0 {
                            let mut action_elapsed = 0.0;
                            if lunge.amf_owner.is_some() && time_scale > 0.0 {
                                action_elapsed =
                                    (lunge.phase_elapsed - lunge.run_duration).clamp(0.0, dt);
                                arrival_pose_dt.insert(actor_id, action_elapsed / time_scale);
                            }
                            lunge.phase = LungePhase::ActionHold;
                            lunge.phase_elapsed = action_elapsed;
                            if !lunge.action_clip.is_empty() {
                                pending_lunge_clips.push((
                                    actor_id,
                                    lunge.action_clip.clone(),
                                    Pal4ActorAnimationConfig::OneTime,
                                    lunge.amf_owner,
                                ));
                            }
                        }
                        actor.lunge = Some(lunge);
                    }
                    LungePhase::ActionHold => {
                        orient_actor_toward(
                            &mut actor.entity.transform().borrow_mut(),
                            lunge.attack_pos,
                            lunge.target_pos,
                        );
                        let following_strike_in_place = self
                            .active_physical_strikes
                            .get(&actor_id)
                            .is_some_and(|&(owner, target)| {
                                lunge.amf_owner == Some(owner)
                                    && next_target_by_attacker.get(&actor_id) == Some(&target)
                            });
                        if !following_strike_in_place
                            && lunge.phase_elapsed >= lunge.hold_duration
                            && !actor.amf_animation_playing()
                            && !self.timed_physical.as_ref().is_some_and(|strike| {
                                lunge
                                    .amf_owner
                                    .is_some_and(|owner| owner.slots == strike.action)
                            })
                            && lunge.amf_owner.is_none_or(|owner| {
                                !owner.blocks_completion(&self.eft_player, &self.active_casts)
                            })
                        {
                            if lunge.instant || lunge.run_duration <= 0.001 {
                                actor.turned_back = false;
                                orient_actor_toward(
                                    &mut actor.entity.transform().borrow_mut(),
                                    actor.home_pos,
                                    actor.facing_target,
                                );
                                // `lunge` stays `None`; idle recovery below restores `Z01`/`Z10`/`Z11`.
                            } else {
                                lunge.phase = LungePhase::RunBack;
                                lunge.phase_elapsed = 0.0;
                                pending_lunge_clips.push((
                                    actor_id,
                                    RUN_TASK_CLIP.to_string(),
                                    Pal4ActorAnimationConfig::Looping,
                                    None,
                                ));
                                actor.lunge = Some(lunge);
                            }
                        } else {
                            actor.lunge = Some(lunge);
                        }
                    }
                    LungePhase::RunBack => {
                        let t = if lunge.run_duration <= 0.001 {
                            1.0
                        } else {
                            (lunge.phase_elapsed / lunge.run_duration).clamp(0.0, 1.0)
                        };
                        let pos = lerp_vec3(lunge.attack_pos, actor.home_pos, t);
                        if t >= 1.0 {
                            actor.turned_back = false;
                            orient_actor_toward(
                                &mut actor.entity.transform().borrow_mut(),
                                actor.home_pos,
                                actor.facing_target,
                            );
                            let desired_idle = sim
                                .combatant(actor_id)
                                .map(native_idle_clip_for)
                                .unwrap_or("Z01");
                            pending_lunge_clips.push((
                                actor_id,
                                desired_idle.to_string(),
                                Pal4ActorAnimationConfig::Looping,
                                None,
                            ));
                        } else {
                            orient_actor_toward(
                                &mut actor.entity.transform().borrow_mut(),
                                pos,
                                actor.home_pos,
                            );
                            actor.lunge = Some(lunge);
                        }
                    }
                }
            }

            if actor.action_recover_timer > 0.0 {
                let owner = actor.amf_efts.as_ref().map(|playback| playback.owner);
                let offensive_owner =
                    owner.filter(|owner| offensive_item.is_some() && owner.cast == offensive_item);
                if let Some(owner) = offensive_owner {
                    // Z09 recovers from clip/slot readiness independently of item impact.
                    actor.action_recover_timer = if actor.amf_animation_playing()
                        || AmfEftSlot::any_registered(owner.slots, &self.eft_player)
                    {
                        f32::EPSILON
                    } else {
                        0.0
                    };
                } else {
                    actor.action_recover_timer -= dt;
                    if actor.action_recover_timer <= 0.0
                        && (actor.amf_animation_playing()
                            || (!actor.dead
                                && !actor.fled
                                && owner.is_some_and(|owner| {
                                    owner.blocks_completion(&self.eft_player, &self.active_casts)
                                })))
                    {
                        actor.action_recover_timer = f32::EPSILON;
                    }
                }
                if actor.action_recover_timer <= 0.0 && !actor.dead && !actor.fled {
                    actor.restore_base_model();
                    if actor.turned_back {
                        actor.turned_back = false;
                        cleared_turned_back_side = Some(actor.side);
                        if offensive_owner.is_none() {
                            orient_actor_toward(
                                &mut actor.entity.transform().borrow_mut(),
                                actor.home_pos,
                                actor.facing_target,
                            );
                        }
                    }
                    if offensive_owner.is_some() {
                        actor.restore_formation_pose(sim.combatant(actor_id).map(|c| c.slot));
                    }
                    let desired_idle = sim
                        .combatant(actor_id)
                        .map(native_idle_clip_for)
                        .unwrap_or("Z01");
                    if let Some(ref ctrl) = actor.anim {
                        if desired_idle != "Z01"
                            && self
                                .loader
                                .load_animation(&actor.model_name, desired_idle)
                                .is_ok()
                        {
                            actor.last_clip = desired_idle.to_string();
                            ctrl.play_action(desired_idle, Pal4ActorAnimationConfig::Looping);
                        } else {
                            actor.last_clip = "Z01".to_string();
                            ctrl.play_default();
                        }
                    }
                }
            } else if !actor.dead && !actor.fled {
                // Role idle follows `EAST_B` (Sleep/Bound) and `EAST_E` (low HP).
                let desired_idle = sim
                    .combatant(actor_id)
                    .map(native_idle_clip_for)
                    .unwrap_or("Z01");
                if actor.last_clip != desired_idle
                    && matches!(actor.last_clip.as_str(), "" | "Z01" | "Z10" | "Z11")
                {
                    if let Some(ref ctrl) = actor.anim {
                        if desired_idle != "Z01"
                            && self
                                .loader
                                .load_animation(&actor.model_name, desired_idle)
                                .is_ok()
                        {
                            actor.last_clip = desired_idle.to_string();
                            ctrl.play_action(desired_idle, Pal4ActorAnimationConfig::Looping);
                        } else if actor.last_clip != "Z01" {
                            actor.last_clip = "Z01".to_string();
                            ctrl.play_default();
                        }
                    }
                }
            }

            finished_death |= actor.advance_death_hide(dt) && actor.dead;
        }
        // The native ally scan matches the current `z01` clip, not the ally's turned-back flag.
        if let Some(side) = cleared_turned_back_side {
            for (&id, actor) in &mut self.actors {
                if actor.side == side
                    && !actor.dead
                    && !actor.fled
                    && (actor.last_clip.is_empty() || actor.last_clip.eq_ignore_ascii_case("Z01"))
                {
                    actor.turned_back = false;
                    actor.restore_formation_pose(sim.combatant(id).map(|c| c.slot));
                }
            }
        }

        // Apply phase-transition clips before sampling weapon sockets.
        for (actor_id, clip, cfg, owner) in pending_lunge_clips {
            self.play_actor_clip_with_efts(actor_id, &clip, cfg, owner);
        }
        let mut ready_amf_efts = Vec::new();
        self.eft_player.live_amf_stop_tags.clear();
        for (&id, actor) in &self.actors {
            actor
                .active_model()
                .0
                .inner::<CoreEntity>()
                .publish_animation_before_scene(
                    arrival_pose_dt.get(&id).copied().unwrap_or(raw_dt),
                );
            if let Some(playback) = &actor.amf_efts
                && !actor.dead
                && !actor.fled
                && playback
                    .owner
                    .cast
                    .is_none_or(|id| self.active_casts.iter().any(|cast| cast.id == id))
            {
                ready_amf_efts.extend(playback.drain(id));
                if actor.amf_animation_playing() {
                    for (index, count) in playback.pending_stops.get().into_iter().enumerate() {
                        if count != 0 {
                            self.eft_player.live_amf_stop_tags.insert(
                                AmfEftSlot {
                                    action: playback.owner.slots,
                                    index: index as u8,
                                }
                                .tag(),
                            );
                        }
                    }
                }
            }
        }

        // Advance authored .eft timelines, 3D billboard quads, sound cues, camera track, and WobbleTask quake.
        let (cam_right, cam_up, _) = self.camera_axes();
        let mut revived = false;
        self.advance_item_clock(dt, access, events);
        ready_amf_efts.sort_by_key(|cue| cue.action().0);
        for event in ready_amf_efts {
            match event {
                AmfEftEvent::Slot(slot, cue) => {
                    self.dispatch_amf_eft(slot, cue);
                }
                AmfEftEvent::Launch(action) => {
                    revived |= self.deliver_cast_launch(action, access, events);
                }
                AmfEftEvent::Attack(action) => {
                    self.deliver_physical_impact(action, access, events);
                    let ready: Vec<_> = self
                        .pending_hit_cues
                        .extract_if(.., |cue| cue.attack_impact == Some(action))
                        .collect();
                    for cue in ready {
                        revived |= self.fire_hit_cue(cue, access.read());
                    }
                }
            }
        }
        self.prune_boss_aura_owners();
        self.update_weapon_effects();
        self.eft_player
            .sync_weapon_hef_particles(&self.scene, &self.loader);

        let current_view = {
            let mut camera = self.scene.camera_mut();
            let transform = camera.transform_mut();
            let frame = transform.matrix();
            let eye = transform.position();
            let back = Vec3::new(frame[0][2], frame[1][2], frame[2][2]);
            let up = Vec3::new(frame[0][1], frame[1][1], frame[2][1]);
            let distance = Vec3::sub(&self.cam_pos, &self.cam_target).norm().max(1.0);
            EftCameraPose {
                eye,
                look_at: Vec3::sub(&eye, &Vec3::scalar_mul(distance, &back)),
                up: Some(up),
            }
        };
        let mut eft_player = std::mem::take(&mut self.eft_player);
        eft_player.update_with_camera_notifier(
            raw_dt,
            cam_right,
            cam_up,
            Some(current_view),
            &mut |player, notification| {
                std::mem::swap(player, &mut self.eft_player);
                revived |= self.deliver_eft_notification(notification, access, events);
                std::mem::swap(player, &mut self.eft_player);
            },
        );
        self.eft_player = eft_player;
        for notification in std::mem::take(&mut self.eft_player.pending_notifications) {
            revived |= self.deliver_eft_notification(notification, access, events);
        }
        let timed_out: Vec<_> = self
            .pending_hit_cues
            .extract_if(.., |cue| {
                cue.delay_sec -= dt;
                cue.delay_sec <= 0.0
            })
            .collect();
        for cue in timed_out {
            revived |= self.fire_hit_cue(cue, access.read());
        }
        self.poll_cast_completion();
        revived |= self.finish_timed_cast(access, events);
        self.finish_timed_physical(access, events);
        let sim = access.read();
        self.advance_physical_strikes(sim);
        if revived {
            self.sync_status_effects(sim, &sim.catalog);
        }
        self.poll_final_hits();
        if finished_death {
            self.prune_departed_actors(sim);
        }

        // Camera update: authored `.eft` `CameraObject` tracks (`CA1..CA5` intro, `CA15..CA18`
        // command input orbit, `CA46` protect, `CA47` victory orbit, skill cinematics) drive
        // the camera directly without artificial smoothing lag.
        if let Some(pose) = self.eft_player.active_camera {
            self.cam_pos = pose.eye;
            self.cam_target = pose.look_at;
        } else {
            let (goal_pos, goal_target) = if ending {
                // Fallback orbit in front of the party (-Z side looking toward +Z) when `CA47.eft`
                // is unavailable.
                let angle = self.elapsed * 0.35;
                (
                    Vec3::new(angle.sin() * 210.0, 115.0, 135.0 - angle.cos() * 210.0),
                    Vec3::new(0.0, 48.0, 135.0),
                )
            } else {
                (self.overview_cam_pos, self.overview_cam_target)
            };

            let lerp_t = (dt * 4.5).clamp(0.0, 1.0);
            self.cam_pos = lerp_vec3(self.cam_pos, goal_pos, lerp_t);
            self.cam_target = lerp_vec3(self.cam_target, goal_target, lerp_t);
        }

        {
            let authored_axes = self
                .eft_player
                .active_camera
                .and_then(|pose| pose.up)
                .map(|_| self.camera_axes());
            let mut cam = self.scene.camera_mut();
            let transform = cam.transform_mut();
            if let Some((right, up, forward)) = authored_axes {
                let back = Vec3::scalar_mul(-1.0, &forward);
                let mut frame = *transform.matrix();
                for (column, axis) in [right, up, back].into_iter().enumerate() {
                    frame[0][column] = axis.x;
                    frame[1][column] = axis.y;
                    frame[2][column] = axis.z;
                }
                transform.set_matrix(frame).set_position(&self.cam_pos);
            } else {
                transform
                    .set_position(&self.cam_pos)
                    .look_at(&self.cam_target);
            }
        }

        // Advance floating popups, VFX bursts, banner, and screen flash.
        for p in &mut self.popups {
            // The native queue skips the entire tick when the countdown starts positive.
            if p.motion_delay > 0.0 {
                p.motion_delay -= dt;
                continue;
            }
            p.age += dt;
            p.norm_y -= dt * 0.055;
            if is_resource_number(p.kind) {
                p.number_pulse.advance(dt);
            }
        }
        self.popups.retain(|p| p.age < p.lifetime);

        for v in &mut self.vfx_bursts {
            v.age += dt;
        }
        self.vfx_bursts.retain(|v| v.age < v.lifetime);

        self.update_3d_effects(dt);
        self.update_target_ring();
        self.prune_status_effect_owners();

        if let Some((_, ref mut rem)) = self.action_banner {
            *rem -= dt;
            if *rem <= 0.0 {
                self.action_banner = None;
            }
        }
        if let Some((_, ref mut rem)) = self.hint_toast {
            *rem -= dt;
            if *rem <= 0.0 {
                self.hint_toast = None;
            }
        }
        if self.joint_attack_hint_timer > 0.0 {
            self.joint_attack_hint_timer = (self.joint_attack_hint_timer - dt).max(0.0);
        }
        if let Some((_, ref mut rem)) = self.screen_flash {
            *rem -= dt;
            if *rem <= 0.0 {
                self.screen_flash = None;
            }
        }
        self.publish_world_shadows(sim);
        time_scale
    }

    fn publish_world_shadows(&self, sim: &BattleSimulation) {
        use super::super::shadow_projector::{
            ShadowProjector, ShadowReceiverWorld, shadow_caster_visible,
        };
        use radiance::rendering::{AddressMode, Pal4WorldShadow, Pal4WorldShadowSource};

        let scene = self.scene.inner::<CoreScene>();
        let Some(world) = scene.user_data::<ShadowReceiverWorld>() else {
            return;
        };
        let mut casters = Vec::new();
        for combatant in &sim.combatants {
            let Some(actor) = self.actors.get(&combatant.id) else {
                continue;
            };
            let (model, _) = actor.active_model();
            if !model.visible() {
                continue;
            }
            let model_name = actor
                .alt_model
                .as_ref()
                .filter(|(_, alt, _)| alt.visible())
                .map_or(actor.model_name.as_str(), |(name, _, _)| name);
            let Some(sphere) = self.loader.actor_local_sphere(model_name) else {
                continue;
            };
            let Some(batches) = self.loader.actor_shadow_batches(model_name) else {
                continue;
            };
            casters.push((model.clone(), model_name.to_owned(), sphere, batches));
        }
        let source = Pal4WorldShadowSource::new(move |scene| {
            let frustum = scene.camera().frustum();
            casters
                .iter()
                .filter_map(|(model, name, sphere, batches)| {
                    if !model.visible() {
                        return None;
                    }
                    let transform = model.transform();
                    let transform = transform.borrow();
                    let root = transform.matrix();
                    if !shadow_caster_visible(&frustum, root, *sphere) {
                        return None;
                    }
                    let projector = ShadowProjector::from_visible_sphere(root, *sphere)
                        .inspect_err(|error| {
                            log::warn!("PAL4 combat shadow camera for {name}: {error:#}");
                        })
                        .ok()?;
                    let receivers = projector.fallback_receivers(&world, u8::MAX, false);
                    (!receivers.is_empty()).then(|| {
                        let (view, projection) = projector.mask_view_projection();
                        Pal4WorldShadow {
                            batches: batches.clone(),
                            actor_to_clip: Mat44::multiplied(
                                &Mat44::multiplied(&projection, &view),
                                root,
                            ),
                            receivers,
                            filter_address: AddressMode::Clamp,
                            projected: None,
                        }
                    })
                })
                .collect()
        });
        scene.set_user_data(Some(Rc::new(source.before_effect_pass(HEF_ACTIVE_PASS))));
    }

    fn amf_eft_owner(&mut self, cast: Option<EftActionId>) -> AmfEftOwner {
        AmfEftOwner {
            slots: cast.unwrap_or_else(|| self.allocate_eft_action_id()),
            cast,
        }
    }

    fn present_protection(
        &mut self,
        protector: CombatantId,
        target: CombatantId,
        sim: &BattleSimulation,
    ) {
        self.trigger_protect_dash(protector, target);
        self.show_action_banner(
            combat_game_string(&sim.gameplay.game_strings, 313, "援护"),
            COMBAT_HINT_DURATION,
        );
        if let Some(actor) = self.actors.get(&protector) {
            let _ = self.eft_player.play_camera(
                "protect",
                PROTECT_CAMERA_EFT,
                Some(actor.entity.clone()),
                EftCameraPlayback::Blocking,
                &self.scene,
                &self.loader,
            );
        }
    }

    fn enqueue_physical_strike(&mut self, strike: PhysicalStrike, sim: &BattleSimulation) {
        if strike.after.is_some()
            || self.active_physical_strikes.contains_key(&strike.attacker)
            || self
                .queued_physical_strikes
                .iter()
                .any(|s| s.attacker == strike.attacker)
        {
            self.queued_physical_strikes.push(strike);
        } else {
            self.start_physical_strike(strike, false, sim);
        }
    }

    fn deliver_physical_impact(
        &mut self,
        action: EftActionId,
        access: &mut SimulationAccess<'_>,
        events: &mut Vec<CombatEvent>,
    ) {
        let Some(strike) = self
            .timed_physical
            .as_ref()
            .filter(|strike| strike.action == action)
        else {
            return;
        };
        let Some(&(owner, _)) = self
            .active_physical_strikes
            .get(&strike.attacker)
            .filter(|(owner, _)| owner.slots == action)
        else {
            return;
        };
        if let SimulationAccess::Live(sim) = access {
            let impact = sim.apply_timed_physical_impact(strike.attacker);
            if !impact.is_empty() {
                self.present_events(&impact, sim, &sim.catalog, None, Some(owner));
                events.extend(impact);
            }
        }
    }

    fn finish_timed_physical(
        &mut self,
        access: &mut SimulationAccess<'_>,
        events: &mut Vec<CombatEvent>,
    ) {
        let Some(strike) = self.timed_physical.as_ref() else {
            return;
        };
        if !matches!(access, SimulationAccess::Live(_)) {
            return;
        }
        let Some(&(owner, _)) = self
            .active_physical_strikes
            .get(&strike.attacker)
            .filter(|(owner, _)| owner.slots == strike.action)
        else {
            return;
        };
        let actor = self.actors.get(&strike.attacker);
        let at_target = actor.is_some_and(|actor| {
            actor.lunge.as_ref().is_some_and(|lunge| {
                lunge.phase == LungePhase::ActionHold && lunge.amf_owner == Some(owner)
            })
        });
        if !self.physical_strike_finished(actor, owner, at_target) {
            return;
        }
        let (action, attacker, fallback) = (strike.action, strike.attacker, !strike.has_amf_impact);
        if fallback {
            self.deliver_physical_impact(action, access, events);
        }
        if let SimulationAccess::Live(sim) = access {
            self.timed_physical = None;
            let completed = sim.finish_timed_physical(attacker);
            if !completed.is_empty() {
                self.present_events(&completed, sim, &sim.catalog, None, Some(owner));
                events.extend(completed);
            }
        }
    }

    fn start_physical_strike(
        &mut self,
        strike: PhysicalStrike,
        in_place: bool,
        sim: &BattleSimulation,
    ) {
        let PhysicalStrike {
            attacker,
            target,
            owner,
            counter,
            mut cues,
            ..
        } = strike;
        if counter {
            self.push_popup(attacker, "反击".to_string(), PopupKind::Counter, sim);
        }
        let actor = self.actors.get(&attacker);
        let run_out = if actor.is_some_and(|actor| !actor.dead && !actor.fled) {
            let ranged = actor.is_some_and(|actor| actor.ranged_weapon);
            if in_place || ranged {
                if in_place
                    && let Some(lunge) = self
                        .actors
                        .get_mut(&attacker)
                        .and_then(|a| a.lunge.as_mut())
                {
                    lunge.amf_owner = Some(owner);
                    lunge.phase_elapsed = 0.0;
                }
                self.play_actor_clip_with_efts(
                    attacker,
                    "Z03",
                    Pal4ActorAnimationConfig::OneTime,
                    Some(owner),
                );
                if ranged {
                    self.spawn_3d_effect_between(
                        Effect3DKind::SpellOrb,
                        attacker,
                        target,
                        40.0,
                        24.0,
                        0.38,
                    );
                }
                0.0
            } else {
                // Native RunTask (0x559b60) positions the actor before Z03.
                self.trigger_lunge(attacker, target, "Z03", Some(owner))
            }
        } else {
            0.0
        };
        let hit_delay = run_out
            + self
                .amf_atk_tick(attacker, "Z03")
                .map_or(0.26, |tick| tick + 0.2);
        for cue in &mut cues {
            cue.delay_sec = hit_delay;
        }
        self.pending_hit_cues.extend(cues);
        self.active_physical_strikes
            .insert(attacker, (owner, target));
    }

    fn advance_physical_strikes(&mut self, sim: &BattleSimulation) {
        let mut ready = Vec::new();
        let mut handled = BTreeSet::new();
        for (index, strike) in self.queued_physical_strikes.iter().enumerate() {
            if !handled.insert(strike.attacker) {
                continue;
            }
            if let Some(after) = strike.after
                && (self
                    .active_physical_strikes
                    .values()
                    .any(|(owner, _)| owner.slots == after)
                    || self
                        .queued_physical_strikes
                        .iter()
                        .any(|strike| strike.owner.slots == after))
            {
                continue;
            }
            let Some(&(owner, target)) = self.active_physical_strikes.get(&strike.attacker) else {
                ready.push((index, false));
                continue;
            };
            let actor = self.actors.get(&strike.attacker);
            let in_place = target == strike.target
                && actor.is_some_and(|actor| {
                    !actor.dead
                        && !actor.fled
                        && actor.lunge.as_ref().is_some_and(|lunge| {
                            lunge.phase == LungePhase::ActionHold && lunge.amf_owner == Some(owner)
                        })
                });
            if self.physical_strike_finished(actor, owner, in_place) {
                ready.push((index, in_place));
            }
        }
        for (offset, (index, in_place)) in ready.into_iter().enumerate() {
            let strike = self.queued_physical_strikes.remove(index - offset);
            self.start_physical_strike(strike, in_place, sim);
        }
        let mut active = std::mem::take(&mut self.active_physical_strikes);
        active.retain(|attacker, (owner, _)| {
            !self.physical_strike_finished(self.actors.get(attacker), *owner, false)
        });
        self.active_physical_strikes = active;
    }

    fn physical_strike_finished(
        &self,
        actor: Option<&ActorVisual>,
        owner: AmfEftOwner,
        in_place: bool,
    ) -> bool {
        !owner.blocks_completion(&self.eft_player, &self.active_casts)
            && !self
                .pending_hit_cues
                .iter()
                .any(|cue| cue.attack_impact == Some(owner.slots))
            && actor.is_none_or(|actor| {
                actor.dead
                    || actor.fled
                    || if in_place {
                        actor.lunge.as_ref().is_some_and(|lunge| {
                            lunge.phase_elapsed >= lunge.hold_duration
                                && !actor.amf_animation_playing()
                        })
                    } else {
                        actor.lunge.is_none() && actor.action_recover_timer <= 0.0
                    }
            })
    }

    fn register_cast(
        &mut self,
        id: EftActionId,
        caster: CombatantId,
        clip: &str,
        mut launch: CastLaunch,
    ) {
        if let Some((_, bind)) = &launch.authored {
            if bind.eq_ignore_ascii_case("hook_area") {
                launch.area_side = self
                    .actors
                    .get(launch.targets.first().unwrap_or(&caster))
                    .map(|actor| actor.side);
            } else {
                launch.first_launch_frames = launch
                    .targets
                    .iter()
                    .filter_map(|id| Some((*id, cast_root_placement(self.actors.get(id)?, bind)?)))
                    .collect();
            }
        }
        self.active_casts.push(ActiveCast {
            id,
            caster,
            clip: clip.to_owned(),
            latched: true,
            item_use_effect: None,
            launch: Some(launch),
        });
    }

    fn bind_timed_cast(
        &mut self,
        action: EftActionId,
        caster: CombatantId,
        has_amf_launch: bool,
        item_clock: Option<ItemClock>,
    ) {
        self.timed_cast = Some(TimedCastPlayback {
            action,
            caster,
            launched: false,
            has_amf_launch,
            item_clock,
            item_target: None,
            item_effect: None,
        });
    }

    fn deliver_cast_launch(
        &mut self,
        action: EftActionId,
        access: &mut SimulationAccess<'_>,
        events: &mut Vec<CombatEvent>,
    ) -> bool {
        if let Some(cast) = self
            .timed_cast
            .as_mut()
            .filter(|cast| cast.action == action)
            && let Some(clock) = cast.item_clock.as_mut()
        {
            match clock {
                ItemClock::Marker => self.deliver_item_impact(action, access, events),
                ItemClock::Cast { elapsed, .. } => {
                    let caster = cast.caster;
                    if !cast.launched {
                        cast.launched = true;
                        *elapsed = Some(0.0);
                        if let Some(active) = self
                            .active_casts
                            .iter_mut()
                            .find(|active| active.id == action)
                        {
                            active.latched = false;
                        }
                    }
                    self.play_item_caster_effect("EFF15", "hook_area", caster);
                }
                ItemClock::Throw { item, .. } => {
                    if !cast.launched {
                        cast.launched = true;
                        let (caster, target, item) = (cast.caster, cast.item_target, *item);
                        self.launch_item_throw(action, caster, target, item, access.read());
                    }
                }
            }
            return false;
        }
        let result = self.launch_cast(action, access.read());
        let mut revived = result.revived;
        for target in result.missing_impacts {
            revived |= self.deliver_cast_impact(action, target, access, events);
        }
        revived
    }

    fn face_offensive_item(&self, caster: CombatantId, anchor: CombatantId, group: bool) {
        if caster == anchor {
            return;
        }
        let (Some(actor), Some(target)) = (self.actors.get(&caster), self.actors.get(&anchor))
        else {
            return;
        };
        let aim = if group {
            cast_area_anchor(target.side)
        } else {
            target.active_model().0.transform().borrow().position()
        };
        let transform = actor.entity.transform();
        let mut transform = transform.borrow_mut();
        let offset = Vec3::sub(&aim, &transform.position());
        if let Some(yaw) = offensive_item_yaw_degrees(offset) {
            transform
                .clear_rotation()
                .rotate_axis_angle_local(&Vec3::UP, yaw.to_radians());
        }
    }

    fn play_item_caster_effect(&mut self, effect: &str, bind: &str, caster: CombatantId) {
        if let Some((anchor, facing, placement)) = self
            .actors
            .get(&caster)
            .and_then(|actor| cast_root_placement(actor, bind))
        {
            self.eft_player.play_non_blocking_placed(
                effect,
                anchor,
                facing,
                placement,
                &self.scene,
                &self.loader,
            );
        }
    }

    fn launch_item_throw(
        &mut self,
        action: EftActionId,
        caster: CombatantId,
        target: Option<CombatantId>,
        item: i32,
        sim: &BattleSimulation,
    ) {
        self.play_item_caster_effect("EFF13", "hook_ef_pos", caster);
        let actor = self.actors.get(&caster);
        let target = target.and_then(|target| self.actors.get(&target));
        let source = actor.map_or_else(Vec3::new_zeros, |actor| {
            actor.active_model().0.transform().borrow().position()
        });
        let destination = target.map_or(source, |actor| {
            actor.active_model().0.transform().borrow().position()
        });
        let path = Vec3::sub(&destination, &source);
        let model = sim.gameplay.properties.get(&item).and_then(|property| {
            if property.model.is_empty() {
                return None;
            }
            let name = format!("combat_item_projectile_{}", action.0);
            let (path, chunks) = match read_catalog_model(
                self.loader.vfs(),
                false,
                &property.model,
                &property.texture,
            ) {
                Ok(model) => model,
                Err(error) => {
                    log::warn!("PAL4 throw model for item {item}: {error:#}");
                    return None;
                }
            };
            let mut config = DffLoaderConfig::new(&CatalogTextureResolver);
            config.ignore_root_frame_translation = true;
            let entity = create_entity_from_dff_chunks(
                &self.loader.component_factory(),
                self.loader.vfs(),
                Path::new(&path),
                name.clone(),
                true,
                &config,
                chunks,
            );
            let upper_y = actor
                .and_then(|actor| {
                    let (name, model) = match &actor.alt_model {
                        Some((name, model, _)) if model.visible() => (name, model),
                        _ => (&actor.model_name, &actor.entity),
                    };
                    let bounds = self.loader.actor_local_bounds(name)?;
                    Some(world_aabb_upper_y(&model.transform().borrow(), bounds))
                })
                .unwrap_or(0.0);
            let launch_y = source.y + upper_y * 0.6;
            let position = Vec3::new(source.x, launch_y, source.z);
            entity.transform().borrow_mut().set_position(&position);
            self.scene.add_entity(entity.clone());
            Some((name, entity))
        });
        if let Some(playback) = self.timed_cast.as_mut()
            && let Some(ItemClock::Throw { flight, .. }) = playback.item_clock.as_mut()
        {
            *flight = Some(ItemProjectile::new(model, path));
        }
        if let Some(active) = self
            .active_casts
            .iter_mut()
            .find(|active| active.id == action)
        {
            active.latched = false;
        }
    }

    fn advance_item_clock(
        &mut self,
        dt: f32,
        access: &mut SimulationAccess<'_>,
        events: &mut Vec<CombatEvent>,
    ) {
        if !matches!(access, SimulationAccess::Live(_)) {
            return;
        }
        let Some(cast) = self.timed_cast.as_mut() else {
            return;
        };
        let reached = match cast.item_clock.as_mut() {
            Some(ItemClock::Cast { delay, elapsed }) => {
                let Some(previous) = *elapsed else {
                    return;
                };
                let advanced = previous + dt;
                let reached = advanced > *delay;
                *elapsed = (!reached).then_some(advanced);
                reached
            }
            Some(ItemClock::Throw {
                flight: Some(flight),
                ..
            }) => flight.advance(dt),
            _ => false,
        };
        if reached {
            let action = cast.action;
            self.latch_cast(action);
            self.deliver_item_impact(action, access, events);
        }
    }

    fn deliver_item_impact(
        &mut self,
        action: EftActionId,
        access: &mut SimulationAccess<'_>,
        events: &mut Vec<CombatEvent>,
    ) {
        if let Some(cast) = self
            .timed_cast
            .as_mut()
            .filter(|cast| cast.item_clock.is_some() && cast.action == action)
            && let SimulationAccess::Live(sim) = access
        {
            cast.launched = true;
            let impact = sim.apply_timed_item_impact(cast.caster);
            self.on_events(&impact, sim, &sim.catalog);
            events.extend(impact);
        }
    }

    fn play_item_target_effect(&mut self, caster: CombatantId, target: CombatantId) {
        let owner = self
            .timed_cast
            .as_ref()
            .filter(|cast| cast.caster == caster && cast.item_clock.is_some())
            .map(|cast| {
                (
                    cast.action,
                    cast.item_target == Some(target),
                    !matches!(cast.item_clock, Some(ItemClock::Marker)),
                )
            })
            .filter(|(action, _, _)| self.active_casts.iter().any(|cast| cast.id == *action));
        let Some((action, selected, waits_for_use_effect)) = owner else {
            self.play_item_impact_eft("EFF14", "hook_ef_chest", target, None);
            return;
        };
        let id = self.allocate_eft_action_id();
        let registered = self.play_item_impact_eft(
            "EFF14",
            "hook_ef_chest",
            target,
            Some(EftActionOwner::Cast(id, Some(target))),
        );
        if selected && registered {
            if let Some(playback) = self.timed_cast.as_mut() {
                playback.item_effect = Some(id);
            }
        }
        if let Some(active) = self
            .active_casts
            .iter_mut()
            .find(|active| active.id == action)
        {
            if selected && registered {
                active.latched = false;
            }
            if waits_for_use_effect {
                // UsePropertyTask overwrites its stored handle on each cross-side target.
                active.item_use_effect = registered.then_some(id);
            }
        }
    }

    fn play_item_impact_eft(
        &mut self,
        effect_name: &str,
        bind: &str,
        target: CombatantId,
        owner: Option<EftActionOwner>,
    ) -> bool {
        let Some(actor) = self.actors.get(&target) else {
            return false;
        };
        let Some((anchor, facing, mut placement)) = cast_root_placement(actor, bind) else {
            return false;
        };
        if let EftRootPlacement::Socket { scale, .. } = &mut placement {
            *scale = self.monster_eft_scale(actor);
        }
        self.play_placed_eft(effect_name, (anchor, facing, placement), owner, None)
    }

    fn deliver_cast_impact(
        &mut self,
        action: EftActionId,
        target: Option<CombatantId>,
        access: &mut SimulationAccess<'_>,
        events: &mut Vec<CombatEvent>,
    ) -> bool {
        if let Some(cast) = self
            .timed_cast
            .as_ref()
            .filter(|cast| cast.action == action && cast.item_clock.is_none())
            && let SimulationAccess::Live(sim) = access
        {
            let impact_events = sim.apply_timed_cast_impact(cast.caster, target);
            if !impact_events.is_empty() {
                self.present_events(&impact_events, sim, &sim.catalog, Some(action), None);
                events.extend(impact_events);
            }
        }
        let mut revived = false;
        let ready: Vec<_> = self
            .pending_hit_cues
            .extract_if(.., |cue| {
                cue.cast_impact.is_some_and(|(id, impact_target)| {
                    id == action && target.is_none_or(|target| target == impact_target)
                })
            })
            .collect();
        for cue in ready {
            revived |= self.fire_hit_cue(cue, access.read());
        }
        revived
    }

    fn finish_timed_cast(
        &mut self,
        access: &mut SimulationAccess<'_>,
        events: &mut Vec<CombatEvent>,
    ) -> bool {
        let Some(cast) = self.timed_cast.as_ref().filter(|cast| {
            !self
                .active_casts
                .iter()
                .any(|active| active.id == cast.action)
        }) else {
            return false;
        };
        let (action, caster, is_item) = (cast.action, cast.caster, cast.item_clock.is_some());
        let fallback = !is_item
            && !cast.launched
            && !cast.has_amf_launch
            && access
                .read()
                .combatant(caster)
                .is_some_and(|actor| actor.alive() && !actor.fled);
        let revived = fallback && self.deliver_cast_impact(action, None, access, events);
        if let SimulationAccess::Live(sim) = access {
            if let Some(playback) = self.timed_cast.take()
                && let Some(ItemClock::Throw {
                    flight: Some(flight),
                    ..
                }) = playback.item_clock
                && let Some((name, _)) = flight.model
            {
                self.scene.remove_entities_by_name(&name);
            }
            let final_events = if is_item {
                sim.finish_timed_item(caster)
            } else {
                sim.finish_timed_cast(caster)
            };
            if !final_events.is_empty() {
                self.on_events(&final_events, sim, &sim.catalog);
                events.extend(final_events);
            }
        }
        revived
    }

    fn launch_cast(&mut self, id: EftActionId, sim: &BattleSimulation) -> CastLaunchResult {
        let Some(index) = self.active_casts.iter().position(|cast| cast.id == id) else {
            return CastLaunchResult::default();
        };
        let cast = &mut self.active_casts[index];
        let caster = cast.caster;
        let Some(mut launch) = cast.launch.take() else {
            return CastLaunchResult::default();
        };
        let timed = self.timed_cast.as_mut().filter(|cast| cast.action == id);
        let timed = if let Some(cast) = timed {
            cast.launched = true;
            true
        } else {
            false
        };
        let mut result = CastLaunchResult::default();
        let first_launch = !std::mem::replace(&mut launch.launched, true);
        let mut first_launch_frames = std::mem::take(&mut launch.first_launch_frames);
        let mut failed = false;
        let mut live_targets = Vec::new();
        let area_live = if let Some((effect, bind)) = &launch.authored {
            let area_live = if bind.eq_ignore_ascii_case("hook_area") {
                launch.area_side = launch.area_side.or_else(|| {
                    self.actors
                        .get(launch.targets.first().unwrap_or(&caster))
                        .map(|actor| actor.side)
                });
                let started = launch.area_side.is_some_and(|side| {
                    let anchor = cast_area_anchor(side);
                    self.eft_player.play_for_action(
                        EftActionOwner::Cast(id, None),
                        effect,
                        anchor,
                        anchor,
                        EftRootPlacement::Facing,
                        &self.scene,
                        &self.loader,
                    )
                });
                if timed && !started {
                    result.missing_impacts.push(None);
                }
                started
            } else {
                let current_targets;
                let targets = if first_launch {
                    &launch.targets
                } else {
                    current_targets = launch
                        .repeat_target
                        .map_or_else(Vec::new, |(target, kind)| {
                            sim.cast_root_targets(caster, target, kind)
                        });
                    &current_targets
                };
                for &target in targets {
                    if !self.actors.contains_key(&target)
                        && !first_launch_frames.contains_key(&target)
                    {
                        if timed {
                            result.missing_impacts.push(Some(target));
                        }
                        continue;
                    }
                    if self.play_authored_cast_root(
                        effect,
                        bind,
                        caster,
                        Some(target),
                        EftActionOwner::Cast(id, Some(target)),
                        &mut first_launch_frames,
                    ) {
                        live_targets.push(target);
                    } else {
                        failed = true;
                        if timed {
                            result.missing_impacts.push(Some(target));
                        }
                    }
                }
                false
            };
            self.active_casts[index].launch = Some(launch);
            area_live
        } else {
            let started = launch.fallback.into_iter().any(|(effect, bind)| {
                self.play_bound_eft(
                    &effect,
                    &bind,
                    caster,
                    None,
                    (!timed).then_some(EftActionOwner::Cast(id, None)),
                )
            });
            if timed {
                result.missing_impacts.push(None);
            }
            started && !timed
        };
        self.active_casts[index].latched = failed || (!area_live && live_targets.is_empty());
        if !first_launch {
            return result;
        }
        let fallback: Vec<_> = self
            .pending_hit_cues
            .extract_if(.., |cue| {
                let Some((action, target)) = cue.cast_impact else {
                    return false;
                };
                if action != id {
                    return false;
                }
                if area_live || live_targets.contains(&target) {
                    cue.delay_sec = cue.delay_sec.max(0.55);
                    return false;
                }
                true
            })
            .collect();
        for cue in fallback {
            result.revived |= self.fire_hit_cue(cue, sim);
        }
        result
    }

    fn deliver_eft_notification(
        &mut self,
        notification: EftNotification,
        access: &mut SimulationAccess<'_>,
        events: &mut Vec<CombatEvent>,
    ) -> bool {
        let (what, owner) = match notification {
            EftNotification::PlayEnd(action) => {
                self.latch_cast(action);
                return false;
            }
            EftNotification::Message(what, owner) => (what, owner),
        };
        if what.eq_ignore_ascii_case("ATK") {
            match owner {
                Some(EftActionOwner::Cast(action, target))
                    if self.active_casts.iter().any(|cast| cast.id == action) =>
                {
                    return self.deliver_cast_impact(action, target, access, events);
                }
                Some(EftActionOwner::Attachment(action))
                    if !self
                        .timed_cast
                        .as_ref()
                        .is_some_and(|cast| cast.action == action && cast.item_clock.is_some()) =>
                {
                    return self.deliver_cast_launch(action, access, events);
                }
                _ => {}
            }
        } else if what.eq_ignore_ascii_case("ENDACT")
            && let Some(EftActionOwner::Cast(action, _)) = owner
            && !self.timed_cast.as_ref().is_some_and(|cast| {
                matches!(cast.item_clock, Some(ItemClock::Marker))
                    && cast.item_effect == Some(action)
            })
        {
            self.latch_cast(action);
        }
        false
    }

    fn latch_cast(&mut self, action: EftActionId) {
        let action = if let Some(playback) = self
            .timed_cast
            .as_mut()
            .filter(|cast| cast.item_effect == Some(action))
        {
            playback.item_effect = None;
            playback.action
        } else {
            action
        };
        if let Some(cast) = self.active_casts.iter_mut().find(|cast| cast.id == action) {
            cast.latched = true;
        }
    }

    fn poll_cast_completion(&mut self) {
        if let Some(playback) = self.timed_cast.as_ref()
            && playback.launched
            && playback.is_offensive_item()
            && let Some(index) = self.active_casts.iter().position(|cast| {
                cast.id == playback.action && cast.effects_finished(&self.eft_player)
            })
        {
            // Offensive item Stop unregisters the AMF listener and hard-stops its
            // numbered slots; neither the clip nor those slots gate task completion.
            self.active_casts.remove(index);
            for index in 0..5 {
                self.eft_player.stop_tag(
                    &AmfEftSlot {
                        action: playback.action,
                        index,
                    }
                    .tag(),
                );
            }
        }
        self.active_casts
            .retain(|cast| !cast.finished(self.actors.get(&cast.caster), &self.eft_player));
    }

    fn dispatch_amf_eft(&mut self, slot: AmfEftSlot, cue: AmfEftCue) -> bool {
        match cue {
            AmfEftCue::Play {
                effect_name,
                bind,
                caster,
                action,
            } => {
                let Some(actor) = self.actors.get(&caster) else {
                    return false;
                };
                let (model, _) = actor.active_model();
                let transform = model.transform();
                let transform = transform.borrow();
                let anchor = transform.position();
                let frame = transform.matrix();
                let facing = Vec3::add(&anchor, &Vec3::new(frame[0][2], 0.0, frame[2][2]));
                let placement = if bind.eq_ignore_ascii_case("hook_ef_pos") {
                    EftRootPlacement::Orientation {
                        basis: effect_rotation_snapshot(frame),
                        scale: 1.0,
                    }
                } else {
                    EftRootPlacement::Socket {
                        entity: find_eft_socket(model, &bind),
                        scale: 1.0,
                    }
                };
                drop(transform);
                let owner_stops = self.timed_cast.as_ref().is_some_and(|playback| {
                    playback.action == slot.action && playback.is_offensive_item()
                });
                self.eft_player.play_amf_attachment(
                    slot,
                    action,
                    owner_stops,
                    &effect_name,
                    anchor,
                    facing,
                    placement,
                    &self.scene,
                    &self.loader,
                )
            }
            AmfEftCue::Stop => {
                self.eft_player.drain_tag(&slot.tag());
                false
            }
        }
    }

    /// Resolves the fallback placement for an unbound cast.
    fn resolve_bind_pos(&self, id: CombatantId, bind: &str) -> Option<Vec3> {
        let actor = self.actors.get(&id)?;
        match resolve_bind_kind(bind) {
            EffectBindKind::ActorBase => Some(actor.home_pos),
            EffectBindKind::FixedHeightTwo => {
                Some(Vec3::new(actor.home_pos.x, 2.0, actor.home_pos.z))
            }
            EffectBindKind::BoneHook(hook) => {
                if let Some(node) = find_named_child(&actor.entity, hook) {
                    Some(node.world_transform().position())
                } else {
                    Some(actor.home_pos)
                }
            }
        }
    }

    fn play_actor_position_eft(&mut self, effect_name: &str, actor: CombatantId) {
        let Some(actor) = self.actors.get(&actor) else {
            return;
        };
        let anchor = actor.active_model().0.transform().borrow().position();
        self.eft_player
            .play_non_blocking(effect_name, anchor, anchor, &self.scene, &self.loader);
    }

    fn play_authored_eft_at_bind(
        &mut self,
        effect_name: &str,
        bind: &str,
        caster: CombatantId,
        target: Option<CombatantId>,
    ) -> bool {
        self.play_bound_eft(effect_name, bind, caster, target, None)
    }

    fn allocate_eft_action_id(&mut self) -> EftActionId {
        let id = EftActionId(self.next_eft_action_id);
        self.next_eft_action_id += 1;
        id
    }

    fn play_authored_cast_root(
        &mut self,
        effect_name: &str,
        bind: &str,
        caster: CombatantId,
        target: Option<CombatantId>,
        owner: EftActionOwner,
        first_launch_frames: &mut BTreeMap<CombatantId, CastRootFrame>,
    ) -> bool {
        // Synchronous simulation can remove a target before its first animation cue.
        if let Some(target) = target
            && !self.actors.contains_key(&target)
        {
            let Some((anchor, facing, placement)) = first_launch_frames.remove(&target) else {
                return false;
            };
            return self.eft_player.play_for_action(
                owner,
                effect_name,
                anchor,
                facing,
                placement,
                &self.scene,
                &self.loader,
            );
        }
        self.play_bound_eft(effect_name, bind, caster, target, Some(owner))
    }

    fn play_bound_eft(
        &mut self,
        effect_name: &str,
        bind: &str,
        caster: CombatantId,
        target: Option<CombatantId>,
        action: Option<EftActionOwner>,
    ) -> bool {
        let actor = self.actors.get(&target.unwrap_or(caster));
        let root_bind = actor.and_then(|actor| cast_root_placement(actor, bind));
        let (anchor_pos, target_pos, placement) = if let Some(placement) = root_bind {
            placement
        } else if let Some(t) = target {
            if !bind.is_empty() {
                return false;
            }
            let Some(c_pos) = self.actors.get(&caster).map(|a| a.home_pos) else {
                return false;
            };
            let t_pos = self.actors.get(&t).map(|a| a.home_pos).unwrap_or(c_pos);
            (c_pos, t_pos, EftRootPlacement::Facing)
        } else {
            let Some(c_pos) = self.resolve_bind_pos(caster, bind) else {
                return false;
            };
            let facing = self
                .actors
                .get(&caster)
                .map(|a| a.facing_target)
                .unwrap_or(Vec3::new(0.0, 0.0, 0.0));
            (c_pos, facing, EftRootPlacement::Facing)
        };
        // Native hook_ef_pos snapshots the root but binds T1 to the live actor.
        let bound_t1 = actor
            .filter(|_| bind.eq_ignore_ascii_case("hook_ef_pos"))
            .map(|actor| actor.active_model().0.clone());
        self.play_placed_eft(
            effect_name,
            (anchor_pos, target_pos, placement),
            action,
            bound_t1,
        )
    }

    fn play_placed_eft(
        &mut self,
        effect_name: &str,
        (anchor_pos, target_pos, placement): CastRootFrame,
        action: Option<EftActionOwner>,
        bound_t1: Option<ComRc<IEntity>>,
    ) -> bool {
        self.eft_player.play_bound(
            action,
            effect_name,
            anchor_pos,
            target_pos,
            placement,
            bound_t1,
            &self.scene,
            &self.loader,
        )
    }

    pub(super) fn prepare_effect_draws(&mut self) {
        self.eft_player
            .prepare_effect_draws(self.scene.camera().transform().position());
    }

    pub(super) fn collect_effect_overlay_sprites(&self) -> Vec<EftParticleSprite> {
        self.eft_player.collect_overlay_sprites(self.cam_pos)
    }

    fn camera_axes(&self) -> (Vec3, Vec3, Vec3) {
        let forward = normalize3(Vec3::sub(&self.cam_target, &self.cam_pos));
        let up = self
            .eft_player
            .active_camera
            .and_then(|pose| pose.up)
            .unwrap_or(Vec3::UP);
        let right = normalize3(cross3(forward, up));
        (right, cross3(right, forward), forward)
    }

    fn camera_projection_scale(&self, aspect: f32) -> (f32, f32) {
        let camera = self.scene.camera();
        let aspect = aspect.max(0.1);
        let scale = |p: &Mat44| (p[0][0], p[1][1]);
        if (camera.aspect() - aspect).abs() < f32::EPSILON {
            scale(camera.projection_matrix())
        } else {
            let resized = Camera::new_with_params(
                camera.fov43(),
                aspect,
                camera.near_clip(),
                camera.far_clip(),
            );
            scale(resized.projection_matrix())
        }
    }

    /// Projects a 3D world position through the active combat camera into
    /// normalized screen coordinates `(0..1, 0..1)` assuming a 4:3 viewport.
    pub fn project_world_to_norm(&self, world_pos: Vec3) -> Option<(f32, f32)> {
        self.project_world_to_norm_aspect(world_pos, 4.0 / 3.0)
    }

    /// Projects a 3D world position through the active combat camera into
    /// normalized screen coordinates `(0..1, 0..1)` for a given viewport aspect ratio.
    pub fn project_world_to_norm_aspect(&self, world_pos: Vec3, aspect: f32) -> Option<(f32, f32)> {
        let eye = self.cam_pos;
        let (right, up, forward) = self.camera_axes();

        let rel = Vec3::new(
            world_pos.x - eye.x,
            world_pos.y - eye.y,
            world_pos.z - eye.z,
        );
        let z = dot3(rel, forward);
        if z <= 1.0 {
            return None;
        }
        let x = dot3(rel, right);
        let y = dot3(rel, up);
        let (scale_x, scale_y) = self.camera_projection_scale(aspect);
        let ndc_x = x * scale_x / z;
        let ndc_y = y * scale_y / z;
        if ndc_x.abs() > 1.2 || ndc_y.abs() > 1.2 {
            return None;
        }
        Some((0.5 + ndc_x * 0.5, 0.5 - ndc_y * 0.5))
    }

    /// Projects an actor's current world position (plus vertical `y_offset`)
    /// into normalized screen coordinates `(0..1, 0..1)`.
    pub fn actor_screen_pos(
        &self,
        id: CombatantId,
        y_offset: f32,
        aspect: f32,
    ) -> Option<(f32, f32)> {
        let actor = self.actors.get(&id)?;
        let pos = actor.entity.transform().borrow().position();
        self.project_world_to_norm_aspect(Vec3::new(pos.x, pos.y + y_offset, pos.z), aspect)
    }

    /// Picks each clump's frontmost atomic, then ranks actors by that atomic's
    /// sphere-center distance to the camera (`0x53bc90` → `0x5f9540`).
    pub fn pick_actor_at_screen(
        &self,
        norm_x: f32,
        norm_y: f32,
        aspect: f32,
        candidates: impl Iterator<Item = CombatantId>,
    ) -> Option<CombatantId> {
        let (right, up, forward) = self.camera_axes();

        let (scale_x, scale_y) = self.camera_projection_scale(aspect);
        let ray_dir = Vec3::add(
            &Vec3::add(
                &forward,
                &Vec3::scalar_mul((norm_x * 2. - 1.) / scale_x, &right),
            ),
            &Vec3::scalar_mul((1. - norm_y * 2.) / scale_y, &up),
        );
        let camera = self.scene.camera();
        let length = camera.far_clip() - camera.near_clip();
        let start = Vec3::add(
            &self.cam_pos,
            &Vec3::scalar_mul(camera.near_clip(), &ray_dir),
        );
        let next = Vec3::add(&start, &ray_dir);

        candidates
            .filter_map(|id| {
                let actor = self.actors.get(&id)?;
                let transform = *actor.entity.transform().borrow().matrix();
                let inverse = Mat44::inversed(&transform);
                let origin = Vec3::crossed_mat(&start, &inverse);
                let dir = Vec3::sub(&Vec3::crossed_mat(&next, &inverse), &origin);
                if self
                    .loader
                    .actor_local_bounds(&actor.model_name)
                    .is_some_and(|(lo, hi)| {
                        !pick_ray_intersects_bounds(origin, dir, lo, hi, length)
                    })
                {
                    return None;
                }
                let (atomic, _) = actor
                    .pick_mesh
                    .iter()
                    .filter_map(|atomic| {
                        let t = atomic.mesh.cast_ray(&origin, &dir)?;
                        (t <= length).then_some((atomic, t))
                    })
                    .min_by(|a, b| a.1.total_cmp(&b.1))?;
                let center = Vec3::crossed_mat(&atomic.sphere_center, &transform);
                let to_camera = Vec3::sub(&self.cam_pos, &center);
                let score = dot3(to_camera, to_camera);
                score.is_finite().then_some((id, score))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(id, _)| id)
    }

    fn monster_eft_scale(&self, actor: &ActorVisual) -> f32 {
        if actor.side == CombatSide::Enemy {
            let diameter = self.loader.actor_interaction_diameter(&actor.model_name);
            if diameter > 0.0 {
                // Native `0x52e380` uses the merged clump sphere radius.
                return (diameter * 0.5) * 0.025;
            }
        }
        1.0
    }

    fn update_target_ring(&mut self) {
        const TARGET_PICK_TAG: &str = "target_pick";
        const TARGET_CURSOR_TAG: &str = "target_om03";

        let target_info = self.highlighted_target.and_then(|target_id| {
            let actor = self.actors.get(&target_id).filter(|a| !a.fled)?;
            Some((target_id, actor))
        });

        let Some((target_id, actor)) = target_info else {
            if self.highlighted_eft_target.take().is_some() {
                self.eft_player.drain_tag(TARGET_PICK_TAG);
                self.eft_player.stop_tag(TARGET_CURSOR_TAG);
            }
            if let Some(ref ring) = self.target_ring {
                ring.set_visible(false);
            }
            return;
        };

        let transform = actor.entity.transform().borrow().clone();
        let pos = transform.position();
        if self.highlighted_eft_target != Some(target_id) {
            self.highlighted_eft_target = Some(target_id);
            self.eft_player.drain_tag(TARGET_PICK_TAG);
            self.eft_player.stop_tag(TARGET_CURSOR_TAG);
            let (pick_pos, pick_target, placement) = eft_ground_frame(
                &actor.active_model().0.transform().borrow(),
                self.monster_eft_scale(actor),
            );
            let _ = self.eft_player.play_owner_managed_placed(
                TARGET_PICK_TAG,
                "pick",
                pick_pos,
                pick_target,
                placement,
                &self.scene,
                &self.loader,
            );
            let cursor_pos = native_target_cursor_pos(
                &transform,
                self.loader.actor_local_bounds(&actor.model_name),
            );
            // Both registrations snapshot their pose; OM03 has no actor bind frame.
            let _ = self.eft_player.play_owner_managed_tagged(
                TARGET_CURSOR_TAG,
                "OM03",
                cursor_pos,
                cursor_pos,
                &self.scene,
                &self.loader,
            );
        }

        // Fall back to procedural target ring only when native `pick.eft` has no rendered geometry.
        if let Some(ref ring) = self.target_ring {
            if self.eft_player.has_visible_tag_geometry(TARGET_PICK_TAG) {
                ring.set_visible(false);
            } else {
                let pulse = 1.0 + 0.14 * (self.elapsed * 6.0).sin();
                let mut tf = Transform::new();
                tf.set_position(&Vec3::new(pos.x, pos.y + 2.0, pos.z))
                    .rotate_axis_angle_local(&Vec3::UP, self.elapsed * 2.2)
                    .scale_local(&Vec3::new(pulse, 1.0, pulse));
                ring.transform().borrow_mut().set_matrix(*tf.matrix());
                ring.set_visible(true);
            }
        }
    }

    fn update_weapon_effects(&mut self) {
        for actor in self.actors.values_mut() {
            let Some(effect) = &mut actor.weapon_effect_eft else {
                continue;
            };
            let revision = if actor.dead || actor.fled || !actor.entity.visible() {
                None
            } else {
                actor.anim.as_ref().map_or(Some(0), |ctrl| {
                    ctrl.inner::<Pal4ActorAnimationController>()
                        .visible_weapon_revision()
                })
            };
            if revision == effect.started_revision {
                continue;
            }
            // Record the transition even if the template failed to load or later finishes.
            effect.started_revision = revision;
            if revision.is_none() {
                self.eft_player.stop_tag(effect.tag);
            } else {
                let anchor = actor.entity.transform().borrow().position();
                self.eft_player.play_owner_managed_placed(
                    effect.tag,
                    &effect.name,
                    anchor,
                    anchor,
                    EftRootPlacement::Socket {
                        entity: Some(actor.entity.clone()),
                        scale: 1.0,
                    },
                    &self.scene,
                    &self.loader,
                );
            }
        }
    }

    /// Synchronizes per-actor one-shot status `.eft` attachments against live
    /// `Combatant::statuses` (`cbActor::onAddState`/`addStateEffect` `0x52c2d0 -> 0x52e450`
    /// and `onRemoveState`/`removeStateEffect` `0x52c320 -> 0x52e5f0`).
    fn sync_status_effects(&mut self, sim: &BattleSimulation, catalog: &CombatCatalog) {
        let desired = desired_status_efts(sim, catalog);
        let pending_knockouts = self.pending_knockouts();
        // The simulation snapshot is already post-impact, but these keys are not.
        let pending: BTreeSet<_> = self
            .pending_hit_cues
            .iter()
            .filter_map(|cue| {
                cue.status_change
                    .as_ref()
                    .map(|(skill, _)| (cue.target_id, *skill))
            })
            .collect();
        self.status_eft_attempts.retain(|&key, registered| {
            if pending_knockouts.contains(&key.0)
                || pending.contains(&key)
                || desired.iter().any(|&(wanted, _)| wanted == key)
            {
                return true;
            }
            if *registered {
                self.eft_player.stop_tag(&status_eft_tag(key.0, key.1));
            }
            false
        });

        for ((actor_id, skill_id), (ef, bind)) in desired {
            if !pending_knockouts.contains(&actor_id)
                && !pending.contains(&(actor_id, skill_id))
                && !self.status_eft_attempts.contains_key(&(actor_id, skill_id))
                && self
                    .actors
                    .get(&actor_id)
                    .is_some_and(|actor| !actor.dead && !actor.fled)
            {
                self.start_status_effect(actor_id, skill_id, ef, bind);
            }
        }
    }

    fn start_status_effect(&mut self, actor_id: CombatantId, skill_id: i32, ef: &str, bind: &str) {
        if ef.is_empty() {
            return;
        }
        let Some(actor) = self.actors.get(&actor_id) else {
            return;
        };
        let (anchor, facing, placement) = cast_root_placement(actor, bind).unwrap_or_else(|| {
            let (model, _) = actor.active_model();
            let placement = if model.has_tag(PAL4_EFT_HOOK_MODEL_TAG) {
                EftRootPlacement::Socket {
                    entity: find_eft_socket(model, bind),
                    scale: 1.0,
                }
            } else {
                EftRootPlacement::Facing
            };
            (actor.home_pos, actor.home_pos, placement)
        });
        let tag = status_eft_tag(actor_id, skill_id);
        let started = self.eft_player.play_owner_managed_placed(
            &tag,
            ef,
            anchor,
            facing,
            placement,
            &self.scene,
            &self.loader,
        );
        if !started {
            log::debug!("PAL4 status {skill_id} on actor {actor_id}: EFT {ef} unavailable");
        }
        // A failed lookup has no native handle, but only a new application may retry it.
        self.status_eft_attempts
            .insert((actor_id, skill_id), started);
    }

    fn stop_status_effect(&mut self, actor_id: CombatantId, skill_id: i32) {
        if self.status_eft_attempts.remove(&(actor_id, skill_id)) == Some(true) {
            self.eft_player
                .stop_tag(&status_eft_tag(actor_id, skill_id));
        }
    }

    fn discard_pending_status(&mut self, target: CombatantId, skill_id: i32) {
        self.pending_hit_cues.retain(|cue| {
            cue.target_id != target
                || !matches!(&cue.status_change, Some((id, _)) if *id == skill_id)
        });
    }

    fn show_status_applied(
        &mut self,
        target: CombatantId,
        kind: StatusKind,
        sim: &BattleSimulation,
    ) {
        self.play_sfx_first(&["WA13", "WA06"]);
        self.push_vfx(
            target,
            VfxKind::StatusPulse,
            [0.82, 0.46, 1.0, 0.85],
            0.55,
            sim,
        );
        self.push_popup(
            target,
            status_label(kind).to_string(),
            PopupKind::Status,
            sim,
        );
    }

    fn prune_status_effect_owners(&mut self) {
        self.status_eft_attempts
            .retain(|&(actor_id, skill_id), registered| {
                let active = self
                    .actors
                    .get(&actor_id)
                    .is_some_and(|a| !a.dead && !a.fled);
                if !active {
                    if *registered {
                        self.eft_player
                            .stop_tag(&status_eft_tag(actor_id, skill_id));
                    }
                }
                active
            });
    }

    fn sync_boss_auras(&mut self, sim: &BattleSimulation) {
        let desired = desired_boss_auras(sim);
        let pending_knockouts = self.pending_knockouts();
        self.active_boss_auras.retain(|&(actor_id, idx)| {
            if pending_knockouts.contains(&actor_id)
                || desired.iter().any(|&(key, _)| key == (actor_id, idx))
            {
                return true;
            }
            let tag = boss_aura_tag(actor_id, idx);
            self.eft_player.drain_tag(&tag);
            false
        });
        for ((actor_id, idx), (ef, bind)) in desired {
            if pending_knockouts.contains(&actor_id)
                || self.active_boss_auras.contains(&(actor_id, idx))
            {
                continue;
            }
            self.start_boss_aura(actor_id, idx, ef, bind);
        }
    }

    fn start_boss_aura(
        &mut self,
        actor_id: CombatantId,
        idx: usize,
        effect_name: &str,
        bind: &'static str,
    ) {
        let Some(actor) = self.actors.get(&actor_id) else {
            return;
        };
        // Aura registration can precede the scene's first transform update.
        actor
            .active_model()
            .0
            .inner::<CoreEntity>()
            .update_world_transform(&Transform::new());
        let Some((anchor, facing, placement)) = cast_root_placement(actor, bind) else {
            return;
        };
        let tag = boss_aura_tag(actor_id, idx);
        let _ = self.eft_player.play_owner_managed_placed(
            &tag,
            effect_name,
            anchor,
            facing,
            placement,
            &self.scene,
            &self.loader,
        );
        self.active_boss_auras.insert((actor_id, idx));
    }

    fn prune_boss_aura_owners(&mut self) {
        self.active_boss_auras.retain(|&(actor_id, idx)| {
            let active = self
                .actors
                .get(&actor_id)
                .is_some_and(|a| !a.dead && !a.fled);
            if !active {
                self.eft_player.drain_tag(&boss_aura_tag(actor_id, idx));
            }
            active
        });
    }

    /// Reads the first `"atk*"` animation event timestamp from `<model>/<clip>.amf`
    /// (`pal4_dump.exe` `AttackActionTask::procMsg` `0x5574b0..0x557518`: checks `a`,`t`,`k`).
    fn amf_atk_tick(&self, actor_id: CombatantId, clip: &str) -> Option<f32> {
        let model = &self.actors.get(&actor_id)?.model_name;
        self.loader
            .load_amf(model, clip)
            .into_iter()
            .find(|ev| AmfEftPlayback::is_attack_marker(&ev.name))
            .map(|ev| ev.tick.max(0.0))
    }

    fn present_recovery(
        &mut self,
        target: CombatantId,
        amount: i32,
        kind: PopupKind,
        impact: Option<(EftActionId, CombatantId)>,
        delay_sec: f32,
        sim: &BattleSimulation,
    ) {
        let cue = PendingHitCue {
            delay_sec,
            cast_impact: impact,
            target_id: target,
            react_clip: None,
            popup: Some((format!("+{amount}"), kind)),
            effect_3d: None,
            authored_eft: None,
            screen_flash: None,
            sfx_candidates: Vec::new(),
            ..Default::default()
        };
        if impact.is_some() {
            self.pending_hit_cues.push(cue);
        } else {
            self.fire_hit_cue(cue, sim);
        }
    }

    fn fire_hit_cue(&mut self, cue: PendingHitCue, sim: &BattleSimulation) -> bool {
        if cue.knockout {
            self.present_knockout(cue.target_id, sim);
            if self
                .actors
                .get(&cue.target_id)
                .is_some_and(|actor| actor.final_hit.is_none() && actor.death_hide_timer <= 0.0)
            {
                self.prune_departed_actors(sim);
            }
            return false;
        }
        let mut revived = false;
        if let Some((skill, change)) = cue.status_change {
            self.stop_status_effect(cue.target_id, skill);
            if let StatusEffectChange::Apply { kind, effect } = change
                && self
                    .actors
                    .get(&cue.target_id)
                    .is_some_and(|actor| !actor.dead && !actor.fled)
            {
                if let Some((ef, bind)) = effect {
                    self.start_status_effect(cue.target_id, skill, &ef, &bind);
                }
                self.show_status_applied(cue.target_id, kind, sim);
            }
        }
        for sfx in &cue.sfx_candidates {
            self.play_sfx_first(&[sfx.as_str()]);
        }
        if let Some(clip) = cue.react_clip {
            self.play_actor_clip(cue.target_id, clip, Pal4ActorAnimationConfig::OneTime);
        }
        if let Some((text, kind)) = cue.popup {
            if kind == PopupKind::Heal
                && let Some(combatant) = sim.combatant(cue.target_id).filter(|c| c.alive())
                && let Some(actor) = self.actors.get_mut(&cue.target_id)
                && actor.dead
                && !actor.fled
            {
                actor.dead = false;
                if let Some(tag) = actor.final_hit.take() {
                    self.eft_player.stop_tag(&tag);
                }
                actor.death_hide_timer = 0.0;
                actor.clear_death_fade();
                actor.entity.set_visible(true);
                self.play_actor_clip(
                    cue.target_id,
                    native_idle_clip_for(combatant),
                    Pal4ActorAnimationConfig::Looping,
                );
                revived = true;
            }
            self.push_popup(cue.target_id, text, kind, sim);
            if kind == PopupKind::Heal {
                self.push_vfx(
                    cue.target_id,
                    VfxKind::HealPillar,
                    [0.32, 0.96, 0.48, 0.88],
                    0.65,
                    sim,
                );
                self.spawn_3d_effect(Effect3DKind::HealDome, cue.target_id, 4.0, 0.90);
            }
        }
        let mut played_authored = false;
        if let Some((ef, bind, caster)) = cue.authored_eft {
            played_authored =
                self.play_authored_eft_at_bind(&ef, &bind, caster, Some(cue.target_id));
        }
        if !played_authored {
            if let Some((kind, y_off, dur)) = cue.effect_3d {
                self.spawn_3d_effect(kind, cue.target_id, y_off, dur);
            }
        }
        if let Some(flash) = cue.screen_flash {
            self.screen_flash = Some(flash);
        }
        revived
    }

    fn pending_knockouts(&self) -> BTreeSet<CombatantId> {
        self.pending_hit_cues
            .iter()
            .chain(
                self.queued_physical_strikes
                    .iter()
                    .flat_map(|strike| &strike.cues),
            )
            .filter(|cue| cue.knockout)
            .map(|cue| cue.target_id)
            .collect()
    }

    fn prune_departed_actors(&mut self, sim: &BattleSimulation) {
        let pending_knockouts = self.pending_knockouts();
        self.actors.retain(|id, actor| {
            let keep = sim.combatant(*id).is_some()
                || pending_knockouts.contains(id)
                || actor.final_hit.is_some()
                || (actor.dead && actor.death_hide_timer > 0.0);
            if !keep {
                actor.active_model().0.set_visible(false);
                actor.entity.set_visible(false);
                self.eft_player.detach_weapon_hefs(&actor.entity);
                if let Some((_, model, _)) = &actor.alt_model {
                    self.eft_player.detach_weapon_hefs(model);
                }
                if let Some(effect) = &actor.weapon_effect_eft {
                    self.eft_player.stop_tag(effect.tag);
                }
            }
            keep
        });
    }

    fn present_knockout(&mut self, id: CombatantId, sim: &BattleSimulation) {
        self.status_eft_attempts
            .retain(|&(actor_id, skill_id), registered| {
                if actor_id != id {
                    return true;
                }
                if *registered {
                    self.eft_player
                        .stop_tag(&status_eft_tag(actor_id, skill_id));
                }
                false
            });
        self.active_boss_auras.retain(|&(actor_id, idx)| {
            if actor_id != id {
                return true;
            }
            self.eft_player.drain_tag(&boss_aura_tag(actor_id, idx));
            false
        });
        let mut was_player = false;
        if let Some(actor) = self.actors.get_mut(&id) {
            actor.dead = true;
            actor.lunge = None;
            was_player = actor.side == CombatSide::Player;
            let (clip, config) = match actor.side {
                CombatSide::Player => ("Z12", Pal4ActorAnimationConfig::PauseOnHold),
                CombatSide::Enemy => ("Z04", Pal4ActorAnimationConfig::OneTime),
            };
            if let Some(ctrl) = &actor.anim {
                if self.loader.load_animation(&actor.model_name, clip).is_ok() {
                    ctrl.play_action(clip, config);
                } else if self.loader.load_animation(&actor.model_name, "Z04").is_ok() {
                    ctrl.play_action("Z04", Pal4ActorAnimationConfig::OneTime);
                }
            }
        }
        if !was_player {
            // FinalHitPipeline (`0x56a837..0x56a8c8`) binds T1 before EFF6.
            let effect = sim
                .combatant(id)
                .or_else(|| sim.defeated_monsters.iter().find(|c| c.id == id))
                .and_then(|c| c.monster_id)
                .and_then(|mid| sim.catalog.monsters.get(&mid))
                .map(|m| m.eff_final_hit.trim())
                .filter(|s| !s.is_empty());
            if let (Some(effect), Some(actor)) = (effect, self.actors.get_mut(&id)) {
                let tag = format!("final_hit_{}", self.next_eft_action_id);
                self.next_eft_action_id += 1;
                if self.eft_player.play_final_hit(
                    &tag,
                    effect,
                    actor.active_model().0,
                    &self.scene,
                    &self.loader,
                ) {
                    actor.final_hit = Some(tag);
                    return;
                }
            }
            self.start_dead_effect(id);
        }
    }

    fn poll_final_hits(&mut self) {
        let finished: Vec<_> = self
            .actors
            .iter_mut()
            .filter_map(|(&id, actor)| {
                if self.eft_player.has_tag(actor.final_hit.as_deref()?) {
                    return None;
                }
                actor.final_hit = None;
                Some(id)
            })
            .collect();
        for id in finished {
            self.start_dead_effect(id);
        }
    }

    fn start_dead_effect(&mut self, id: CombatantId) {
        if let Some(actor) = self.actors.get_mut(&id) {
            // Native FadeOffTask (`0x56a91a`): 1.5s delay, then 1.0s fade.
            actor.death_hide_timer = DEATH_FADE_DELAY + DEATH_FADE_DURATION;
            actor.death_fade_model = ClumpColorModel::new_clump(actor.active_model().0);
            let anchor = actor.active_model().0.transform().borrow().position();
            // DeadEffectTask scales EFF6 by the model's merged clump sphere radius.
            let radius = self.loader.actor_interaction_diameter(&actor.model_name) * 0.5;
            self.eft_player.play_non_blocking_placed(
                "EFF6",
                anchor,
                anchor,
                EftRootPlacement::Scaled(radius * 0.025),
                &self.scene,
                &self.loader,
            );
        }
        self.play_sfx_first(&["WD01", "WD02", "WA14"]);
    }

    /// Starts native 3-phase `RunTask(Z02 at 360 u/s) -> ActionHold(clip) -> RunBack(Z02)`
    /// (`pal4_dump.exe` `0x559b60..0x559c92`) and returns the `RunOut` travel duration.
    fn trigger_lunge(
        &mut self,
        attacker: CombatantId,
        target: CombatantId,
        action_clip: &str,
        amf_owner: Option<AmfEftOwner>,
    ) -> f32 {
        self.trigger_lunge_with_mode(attacker, target, false, action_clip, 0.58, amf_owner)
    }

    /// Starts `TranslateActorTask` instant blink (`Stunt.ACTTYPE == 2`, `0x568fd7..0x5697f6`).
    fn trigger_translate_lunge(
        &mut self,
        attacker: CombatantId,
        target: CombatantId,
        action_clip: &str,
        amf_owner: Option<AmfEftOwner>,
    ) {
        self.trigger_lunge_with_mode(attacker, target, true, action_clip, 0.72, amf_owner);
    }

    fn trigger_lunge_with_mode(
        &mut self,
        attacker: CombatantId,
        target: CombatantId,
        instant: bool,
        action_clip: &str,
        hold_duration: f32,
        amf_owner: Option<AmfEftOwner>,
    ) -> f32 {
        let Some(target_pos) = self.actors.get(&target).map(|a| a.home_pos) else {
            return 0.0;
        };
        let (run_dur, start_clip, start_cfg) = {
            let Some(a) = self.actors.get_mut(&attacker) else {
                return 0.0;
            };
            let attack_pos = compute_melee_attack_pos(a.home_pos, target_pos, 0.55);
            let run_dur = if instant {
                0.0
            } else {
                compute_run_task_duration(a.home_pos, attack_pos)
            };
            if run_dur <= 0.001 {
                orient_actor_toward(
                    &mut a.entity.transform().borrow_mut(),
                    attack_pos,
                    target_pos,
                );
                a.lunge = Some(ActorLunge {
                    phase: LungePhase::ActionHold,
                    attack_pos,
                    target_pos,
                    instant,
                    action_clip: action_clip.to_string(),
                    amf_owner,
                    phase_elapsed: 0.0,
                    run_duration: 0.0,
                    hold_duration,
                });
                (
                    0.0,
                    action_clip.to_string(),
                    Pal4ActorAnimationConfig::OneTime,
                )
            } else {
                orient_actor_toward(
                    &mut a.entity.transform().borrow_mut(),
                    a.home_pos,
                    attack_pos,
                );
                a.lunge = Some(ActorLunge {
                    phase: LungePhase::RunOut,
                    attack_pos,
                    target_pos,
                    instant: false,
                    action_clip: action_clip.to_string(),
                    amf_owner,
                    phase_elapsed: 0.0,
                    run_duration: run_dur,
                    hold_duration,
                });
                (
                    run_dur,
                    RUN_TASK_CLIP.to_string(),
                    Pal4ActorAnimationConfig::Looping,
                )
            }
        };
        if !start_clip.is_empty() {
            self.play_actor_clip_with_efts(
                attacker,
                &start_clip,
                start_cfg,
                if run_dur == 0.0 { amf_owner } else { None },
            );
        }
        run_dur
    }

    /// Physical Protect dash: the intercepting ally sprints (`Z02` at 360 u/s) directly in
    /// front of the protected ally (32 units toward the enemy side), holds `Z05` during the
    /// blow, and runs back (`Z02`).
    fn trigger_protect_dash(&mut self, protector: CombatantId, protected: CombatantId) {
        let Some(protected_pos) = self.actors.get(&protected).map(|a| a.home_pos) else {
            return;
        };
        let intercept_pos = Vec3::new(protected_pos.x, protected_pos.y, protected_pos.z - 32.0);
        let run_dur = {
            let Some(a) = self.actors.get_mut(&protector) else {
                return;
            };
            let run_dur = compute_run_task_duration(a.home_pos, intercept_pos);
            let face_target = a.facing_target;
            a.lunge = Some(ActorLunge {
                phase: if run_dur > 0.001 {
                    LungePhase::RunOut
                } else {
                    LungePhase::ActionHold
                },
                attack_pos: intercept_pos,
                target_pos: face_target,
                instant: false,
                action_clip: "Z05".to_string(),
                amf_owner: None,
                phase_elapsed: 0.0,
                run_duration: run_dur,
                hold_duration: 0.65,
            });
            run_dur
        };
        if run_dur > 0.001 {
            self.play_actor_clip(protector, RUN_TASK_CLIP, Pal4ActorAnimationConfig::Looping);
        } else {
            self.play_actor_clip(protector, "Z05", Pal4ActorAnimationConfig::OneTime);
        }
    }

    fn hurt_clip_for(&self, _id: CombatantId) -> &'static str {
        // Native PAL4 `WoundedTask` (`pal4_dump.exe` `0x56ab6e`) plays `Z04` on both party and monsters.
        "Z04"
    }

    fn play_actor_clip(&mut self, id: CombatantId, clip: &str, config: Pal4ActorAnimationConfig) {
        self.play_actor_clip_with_efts(id, clip, config, None);
        if let Some(lunge) = self
            .actors
            .get_mut(&id)
            .and_then(|actor| actor.lunge.as_mut())
            && lunge.phase == LungePhase::RunOut
        {
            lunge.amf_owner = None;
        }
    }

    fn play_actor_clip_with_efts(
        &mut self,
        id: CombatantId,
        clip: &str,
        config: Pal4ActorAnimationConfig,
        amf_owner: Option<AmfEftOwner>,
    ) {
        let Some(actor) = self.actors.get_mut(&id) else {
            return;
        };
        if actor.dead {
            return;
        }
        actor.amf_efts = None;
        if let Ok(animation) = self.loader.load_animation(&actor.model_name, clip) {
            actor.restore_base_model();
            if let Some(ref ctrl) = actor.anim {
                actor.last_clip = clip.to_owned();
                actor.amf_efts = Self::install_actor_animation(
                    &self.loader,
                    ctrl,
                    &actor.model_name,
                    clip,
                    animation,
                    config,
                    amf_owner,
                );
                actor.action_recover_timer = if matches!(config, Pal4ActorAnimationConfig::Looping)
                {
                    0.0
                } else {
                    0.75
                };
            }
            return;
        }

        // Native `cbRole::playAction` (`pal4_dump.exe` `0x5391e0..0x539390`):
        // when `<clip>.anm` is absent from the base role model folder, swap to
        // the alternate action model `PALActor/<base_model><clip>/` (e.g. `101T01`,
        // `101J33`) at the same position and facing, then restore on recovery.
        if actor.side == CombatSide::Player {
            let alt_name = format!("{}{}", actor.model_name, clip);
            if let Ok(animation) = self.loader.load_animation(&alt_name, clip) {
                let reuse = actor
                    .alt_model
                    .as_ref()
                    .map(|(n, _, _)| n == &alt_name)
                    .unwrap_or(false);
                if !reuse {
                    if let Some((_, old_ent, _)) = actor.alt_model.take() {
                        old_ent.set_visible(false);
                        self.eft_player.detach_weapon_hefs(&old_ent);
                    }
                    let alt_ent_name = format!("combat_alt_{}_{}", id, alt_name);
                    if let Ok(alt_ent) = self
                        .loader
                        .load_combat_alternate_actor(&alt_ent_name, &alt_name)
                    {
                        bind_actor_playback_rate(&alt_ent, &self.actor_playback_rate);
                        let alt_ctrl = alt_ent
                            .get_component(IPal4ActorAnimationController::uuid())
                            .and_then(|c| c.query_interface::<IPal4ActorAnimationController>());
                        if let Some(weapon) = &actor.weapon_assets {
                            weapon.attach(
                                &alt_ent,
                                alt_ctrl.as_ref(),
                                &mut self.eft_player,
                                &self.scene,
                                &self.loader,
                            );
                        }
                        alt_ent.load();
                        self.scene.add_entity(alt_ent.clone());
                        actor.alt_model = Some((alt_name, alt_ent, alt_ctrl));
                    }
                }
                if let Some((ref name, ref alt_ent, ref alt_ctrl)) = actor.alt_model {
                    alt_ent
                        .transform()
                        .borrow_mut()
                        .set_matrix(*actor.entity.transform().borrow().matrix());
                    if actor.entity.visible()
                        && let Some(ctrl) = &actor.anim
                    {
                        ctrl.set_weapons_visible(false);
                    }
                    if !alt_ent.visible()
                        && let Some(ctrl) = alt_ctrl
                    {
                        ctrl.set_weapons_visible(true);
                    }
                    actor.entity.set_visible(false);
                    alt_ent.set_visible(true);
                    if let Some(ctrl) = alt_ctrl {
                        actor.last_clip = clip.to_owned();
                        actor.amf_efts = Self::install_actor_animation(
                            &self.loader,
                            ctrl,
                            name,
                            clip,
                            animation,
                            config,
                            amf_owner,
                        );
                    }

                    actor.action_recover_timer = 1.6;
                    return;
                }
            }
        }

        actor.restore_base_model();
        if let Some(ref ctrl) = actor.anim {
            if clip_allows_attack_fallback(clip)
                && self.loader.load_animation(&actor.model_name, "Z03").is_ok()
            {
                ctrl.play_action("Z03", config);
                actor.last_clip = "Z03".to_owned();
                actor.action_recover_timer = 0.75;
            }
        }
    }

    /// Bind the descriptors of the exact model/clip whose armature emits the markers.
    fn install_actor_animation(
        loader: &AssetLoader,
        ctrl: &ComRc<IPal4ActorAnimationController>,
        model: &str,
        clip: &str,
        animation: Animation,
        config: Pal4ActorAnimationConfig,
        owner: Option<AmfEftOwner>,
    ) -> Option<AmfEftPlayback> {
        if let Some(owner) = owner
            && (owner.cast.is_some()
                || animation.events.iter().any(|event| {
                    AmfEftPlayback::marker(&event.name).is_some()
                        || AmfEftPlayback::is_attack_marker(&event.name)
                }))
        {
            let descriptors = loader.load_amd(model, clip);
            let markers = Rc::new(RefCell::new(Vec::new()));
            let mut pending_stops = [0; 5];
            for event in &animation.events {
                if event.tick.is_finite()
                    && let Some((index, true)) = AmfEftPlayback::marker(&event.name)
                {
                    pending_stops[index as usize] += 1;
                }
            }
            let playback = AmfEftPlayback {
                owner,
                descriptors,
                markers: Rc::downgrade(&markers),
                pending_stops: Cell::new(pending_stops),
            };
            ctrl.inner::<Pal4ActorAnimationController>()
                .play_combat_animation(animation.keyframes, animation.events, markers);
            Some(playback)
        } else {
            ctrl.play_animation(animation.keyframes, animation.events, config);
            None
        }
    }

    fn screen_anchor_for(target: CombatantId, sim: &BattleSimulation) -> (f32, f32) {
        sim.combatant(target)
            .or_else(|| sim.defeated_monsters.iter().find(|c| c.id == target))
            .map(|c| match c.side {
                CombatSide::Player => (0.28 + (c.slot as f32) * 0.16, 0.62),
                CombatSide::Enemy => (
                    0.26 + ((c.slot % 3) as f32) * 0.18,
                    if c.slot < 3 { 0.38 } else { 0.28 },
                ),
            })
            .or_else(|| {
                let slot = sim
                    .reserve
                    .iter()
                    .find(|r| r.id == target)?
                    .last_active_slot?;
                Some((0.28 + (slot as f32) * 0.16, 0.62))
            })
            .unwrap_or((0.5, 0.45))
    }

    fn push_vfx(
        &mut self,
        target: CombatantId,
        kind: VfxKind,
        rgba: [f32; 4],
        lifetime: f32,
        sim: &BattleSimulation,
    ) {
        let (norm_x, norm_y) = Self::screen_anchor_for(target, sim);
        if self.vfx_bursts.len() >= 24 {
            self.vfx_bursts.remove(0);
        }
        self.vfx_bursts.push(CombatVfxBurst {
            kind,
            norm_x,
            norm_y,
            rgba,
            age: 0.0,
            lifetime,
        });
    }

    fn push_popup(
        &mut self,
        target: CombatantId,
        text: String,
        kind: PopupKind,
        sim: &BattleSimulation,
    ) {
        let (norm_x, norm_y) = Self::screen_anchor_for(target, sim);
        let calligraphy = zi0_popup_sprite(kind).is_some();
        let projected_anchor = if is_resource_number(kind) || calligraphy {
            if let Some(actor) = self.actors.get(&target) {
                let mut pos = actor.entity.transform().borrow().position();
                pos.y += 80.0;
                let camera = self.scene.camera();
                let view = Mat44::inversed(camera.transform().matrix());
                let pos = Vec3::crossed_mat(&pos, &view);
                let depth = -pos.z;
                (camera.near_clip()..=camera.far_clip())
                    .contains(&depth)
                    .then(|| {
                        let ndc = Vec3::crossed_mat(&pos, camera.projection_matrix());
                        (0.5 + 0.5 * ndc.x, 0.5 - 0.5 * ndc.y)
                    })
            } else {
                // A simulation-side knockout may remove the actor before its delayed hit cue.
                Some((norm_x, norm_y))
            }
        } else {
            None
        };
        let is_player_target = sim
            .combatant(target)
            .is_some_and(|c| c.side == CombatSide::Player)
            || sim.reserve.iter().any(|r| r.id == target);
        let jitter = ((self.popups.len() as f32) * 0.018) % 0.06;
        let motion_delay = if is_resource_number(kind) {
            self.popups
                .iter()
                .rev()
                .find(|popup| {
                    popup.target_id == Some(target)
                        && (is_resource_number(popup.kind)
                            || zi0_popup_sprite(popup.kind).is_some())
                })
                // Native 0x4c2960 uses the tail's active age, not its remaining delay.
                .map_or(0.0, |tail| 0.2 - tail.age)
        } else {
            0.0
        };
        self.popups.push(CombatPopup {
            text,
            kind,
            target_id: Some(target),
            is_player_target,
            norm_x: norm_x + jitter - 0.02,
            norm_y: norm_y - jitter,
            age: 0.0,
            lifetime: if calligraphy { 2.0 } else { 1.5 },
            motion_delay,
            projected_anchor,
            number_pulse: NumberPulse::default(),
        });
    }

    /// Plays the combatant's `SOUND_WOUNDED1` (index 0) on hurt reaction (`z04`),
    /// matching `pal4_dump.exe` `0x56aaf1` (`target->vtable[0x1c8](0)`) for both Roles and Monsters.
    fn resolve_wounded_sfx(
        &self,
        target: CombatantId,
        sim: &BattleSimulation,
        catalog: &CombatCatalog,
    ) -> Option<String> {
        let (role_slot, monster_id) = sim
            .combatant(target)
            .or_else(|| sim.defeated_monsters.iter().find(|c| c.id == target))
            .map(|c| (c.role_slot, c.monster_id))
            .or_else(|| {
                sim.reserve
                    .iter()
                    .find(|r| r.id == target)
                    .map(|r| (Some(r.role_slot), None))
            })?;
        let role_id = role_slot.map(|s| 1001 + s as i32);
        catalog
            .combatant_wounded_sound(role_id, monster_id, 0)
            .map(str::to_string)
    }

    /// Resolves the attacker's `SOUND_WOUNDED3` (index 2) on physical attack impact,
    /// matching `pal4_dump.exe` `0x556f57` (`attacker->vtable[0x1c8](1)`):
    /// `cbMonster::vtable[0x1c8]` (`0x530db6`) reads `+0x448` (`Monster+0xc8` = `SOUND_WOUNDED3`),
    /// and `cbRole::vtable[0x1c8]` (`0x537cf6`) reads `+0x4d8` (`Role+0x80` = `SOUND_WOUNDED3`).
    fn resolve_attack_impact_sfx(
        &self,
        attacker: CombatantId,
        sim: &BattleSimulation,
        catalog: &CombatCatalog,
    ) -> Option<String> {
        if let Some(c) = sim.combatant(attacker) {
            let role_id = c.role_slot.map(|s| 1001 + s as i32);
            if let Some(sound) = catalog.combatant_wounded_sound(role_id, c.monster_id, 2) {
                return Some(sound.to_string());
            }
        }
        Some("WF011".to_string())
    }

    /// Plays original PAL4 settlement window open sound (`WA18.wav`, `pal4_dump.exe` `0x005426fd`).
    pub fn play_settlement_open_sfx(&mut self) {
        self.play_sfx_first(&["WA18", "WA44"]);
    }

    /// Plays original PAL4 settlement score/panel reveal sound (`WA46.wav`, `pal4_dump.exe` `0x00547ef6`, `0x005488d8`).
    pub fn play_settlement_score_sfx(&mut self) {
        self.play_sfx_first(&["WA46"]);
    }

    /// Plays original PAL4 settlement grade stamp sound (`WA44.wav`, `pal4_dump.exe` `0x00547b32`).
    pub fn play_settlement_grade_sfx(&mut self) {
        self.play_sfx_first(&["WA44"]);
    }

    /// Plays original PAL4 settlement loot/prize reveal sound (`WA45.wav`, `pal4_dump.exe` `0x00548034`).
    pub fn play_settlement_prize_sfx(&mut self) {
        self.play_sfx_first(&["WA45"]);
    }

    /// Plays original PAL4 settlement level-up hint reveal sound (`WA47.wav`, `pal4_dump.exe` `0x005481e8`).
    pub fn play_settlement_levelup_hint_sfx(&mut self) {
        self.play_sfx_first(&["WA47"]);
    }

    /// Original PAL4 combat UI click sound (`WA06.WAV`, `pal4_dump.exe` `0x0054004d`, `0x005401ce`).
    pub fn play_ui_confirm_sfx(&mut self) {
        self.play_sfx_first(&["WA06", "WA01"]);
    }

    pub fn play_ui_cancel_sfx(&mut self) {
        self.play_sfx_first(&["WA02", "WA06"]);
    }

    fn play_sfx_first(&mut self, names: &[&str]) {
        for &name in names {
            let trimmed = name.trim_end_matches(".wav").trim_end_matches(".WAV");
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(data) = self.loader.load_sound(trimmed, "wav") {
                let mut src = self.audio_engine.create_source();
                src.set_data(data, Codec::Wav);
                src.play(false);
                if self.sfx_ring.len() >= 12 {
                    self.sfx_ring.remove(0);
                }
                self.sfx_ring.push(src);
                return;
            }
        }
    }

    fn spawn_3d_effect(
        &mut self,
        kind: Effect3DKind,
        anchor: CombatantId,
        y_offset: f32,
        lifetime: f32,
    ) {
        let Some(pos) = self.actors.get(&anchor).map(|a| a.home_pos) else {
            return;
        };
        let p = Vec3::new(pos.x, pos.y + y_offset, pos.z);
        self.acquire_3d_effect(kind, p, p, 0.0, lifetime);
    }

    fn spawn_3d_effect_between(
        &mut self,
        kind: Effect3DKind,
        from: CombatantId,
        to: CombatantId,
        y_offset: f32,
        arc_height: f32,
        lifetime: f32,
    ) {
        let (Some(p0), Some(p1)) = (
            self.actors.get(&from).map(|a| a.home_pos),
            self.actors.get(&to).map(|a| a.home_pos),
        ) else {
            return;
        };
        let start = Vec3::new(p0.x, p0.y + y_offset, p0.z);
        let end = Vec3::new(p1.x, p1.y + y_offset, p1.z);
        self.acquire_3d_effect(kind, start, end, arc_height, lifetime);
    }

    fn acquire_3d_effect(
        &mut self,
        kind: Effect3DKind,
        start_pos: Vec3,
        end_pos: Vec3,
        arc_height: f32,
        lifetime: f32,
    ) {
        const MAX_POOL_PER_KIND: usize = 4;
        if let Some(slot) = self
            .effects_3d
            .iter_mut()
            .find(|e| e.kind == kind && !e.active)
        {
            slot.start_pos = start_pos;
            slot.end_pos = end_pos;
            slot.arc_height = arc_height;
            slot.age = 0.0;
            slot.lifetime = lifetime.max(0.1);
            slot.active = true;
            slot.entity.set_visible(true);
            let mut tf = Transform::new();
            let s = kind.base_scale() * 0.25;
            tf.set_position(&start_pos).scale_local(&Vec3::new(s, s, s));
            slot.entity
                .transform()
                .borrow_mut()
                .set_matrix(*tf.matrix());
            return;
        }

        let existing = self.effects_3d.iter().filter(|e| e.kind == kind).count();
        if existing >= MAX_POOL_PER_KIND {
            return;
        }

        let entity = kind
            .clump_candidates()
            .iter()
            .find_map(|name| self.loader.load_effect_clump(name));
        let Some(entity) = entity else {
            return;
        };
        let mut tf = Transform::new();
        let s = kind.base_scale() * 0.25;
        tf.set_position(&start_pos).scale_local(&Vec3::new(s, s, s));
        entity.transform().borrow_mut().set_matrix(*tf.matrix());
        entity.set_visible(true);
        self.scene.add_entity(entity.clone());
        self.effects_3d.push(Active3DEffect {
            kind,
            entity,
            start_pos,
            end_pos,
            arc_height,
            age: 0.0,
            lifetime: lifetime.max(0.1),
            active: true,
        });
    }

    fn update_3d_effects(&mut self, dt: f32) {
        let up = Vec3::new(0.0, 1.0, 0.0);
        for fx in &mut self.effects_3d {
            if !fx.active {
                continue;
            }
            fx.age += dt;
            if fx.age >= fx.lifetime {
                fx.active = false;
                fx.entity.set_visible(false);
                continue;
            }
            let t = (fx.age / fx.lifetime).clamp(0.0, 1.0);
            let mut pos = lerp_vec3(fx.start_pos, fx.end_pos, t);
            if fx.arc_height > 0.0 {
                pos.y += (t * std::f32::consts::PI).sin() * fx.arc_height;
            } else if fx.kind == Effect3DKind::HealDome {
                pos.y += t * 14.0;
            }

            // Fast ease-in (0..0.18), sustained/expanding body, smooth ease-out (0.78..1.0).
            let env = if t < 0.18 {
                0.25 + 0.75 * (t / 0.18)
            } else if t > 0.78 {
                (1.0 - (t - 0.78) / 0.22).max(0.05)
            } else {
                match fx.kind {
                    Effect3DKind::ImpactRing => 1.0 + (t - 0.18) * 0.75,
                    Effect3DKind::MagicCircle => 1.0 + (t * std::f32::consts::PI).sin() * 0.15,
                    _ => 1.0,
                }
            };
            let s = fx.kind.base_scale() * env;
            let mut tf = Transform::new();
            tf.set_position(&pos)
                .rotate_axis_angle_local(&up, fx.age * fx.kind.spin_speed())
                .scale_local(&Vec3::new(s, s, s));
            fx.entity.transform().borrow_mut().set_matrix(*tf.matrix());
        }
    }
}

const PROTECT_CAMERA_EFT: &str = "CA46";
const VICTORY_CAMERA_EFT: &str = "CA47";

/// Selects the native PAL4 battle-intro camera `.eft` script
/// (`cbWorldManager`, `pal4_dump.exe` `0x53ca90..0x53ccd5`):
/// - `CA1` on player sneak attack (`advantage == 1`)
/// - `CA2` on enemy ambush (`advantage == 2`)
/// - `giConfigCombatCamera` override or a CRT draw for `CA3` / `CA4` / `CA5` otherwise.
fn select_intro_camera_eft<'a>(
    configured: Option<&'a str>,
    advantage: super::state::EncounterAdvantage,
    random: &Pal4CrtRandom,
) -> &'a str {
    match advantage {
        super::state::EncounterAdvantage::PlayerSneak => "CA1",
        super::state::EncounterAdvantage::EnemyAmbush => "CA2",
        super::state::EncounterAdvantage::Normal => configured
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                ["CA3", "CA4", "CA5"][next_effect_rand(&mut random.state()) as usize % 3]
            }),
    }
}

/// Selects the native PAL4 arena ground/overview camera `.eft` script
/// (`cbWorldManager::combat_prepare`, `pal4_dump.exe` `0x53c920..0x53ca90`):
/// - explicit `giConfigCombatGroundCamera` override when non-empty
/// - otherwise random 1 of `CA9`, `CA10`, `CA11`.
fn select_ground_camera_eft<'a>(configured: Option<&'a str>, random: &Pal4CrtRandom) -> &'a str {
    configured
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            ["CA9", "CA10", "CA11"][next_effect_rand(&mut random.state()) as usize % 3]
        })
}

/// Selects the native PAL4 command-input orbit camera `.eft` script
/// (`cbWorldManager::re_start_ui_control`, `pal4_dump.exe` `0x53cdf0..0x53cee5`):
/// `0 = Tianhe -> CA15`, `1 = Lingsha -> CA16`, `2 = Mengli -> CA17`, `3 = Ziying -> CA18`.
fn select_ui_control_camera_eft(role_slot: usize) -> Option<&'static str> {
    match role_slot {
        0 => Some("CA15"),
        1 => Some("CA16"),
        2 => Some("CA17"),
        3 => Some("CA18"),
        _ => None,
    }
}

fn bind_actor_playback_rate(entity: &ComRc<IEntity>, rate: &Rc<Cell<f32>>) {
    if let Some(armature) = entity
        .get_component(IArmatureComponent::uuid())
        .and_then(|component| component.query_interface::<IArmatureComponent>())
    {
        armature
            .inner::<ArmatureComponent>()
            .bind_playback_rate(rate.clone());
    }
}

fn resolve_overview_camera(loader: &AssetLoader, ground_eft: &str, has_boss: bool) -> (Vec3, Vec3) {
    // Seed the scene view before the ground EFT's first camera update.
    if let Some((_, effect)) = loader.acquire_effect_script(ground_eft) {
        for obj in &effect.objects {
            if let fileformats::pal4::eft::EftObjectKind::Camera(cam) = &obj.kind {
                let p = cam.position;
                let l = cam.look_at;
                if p.iter().all(|v| v.is_finite()) && l.iter().all(|v| v.is_finite()) {
                    let dx = p[0] - l[0];
                    let dy = p[1] - l[1];
                    let dz = p[2] - l[2];
                    if dx * dx + dy * dy + dz * dz > 1.0 {
                        return (Vec3::new(p[0], p[1], p[2]), Vec3::new(l[0], l[1], l[2]));
                    }
                }
            }
        }
    }

    let hint = ground_eft.to_ascii_lowercase();
    if hint.contains("high") || hint.contains("far") {
        return (Vec3::new(0.0, 210.0, 410.0), Vec3::new(0.0, 30.0, -30.0));
    }
    if hint.contains("low") || hint.contains("close") {
        return (Vec3::new(40.0, 115.0, 285.0), Vec3::new(0.0, 42.0, -15.0));
    }
    if has_boss || hint.contains("boss") {
        return (Vec3::new(-45.0, 145.0, 355.0), Vec3::new(0.0, 45.0, -35.0));
    }
    (OVERVIEW_CAM_POS, OVERVIEW_CAM_TARGET)
}

/// Orients a PAL4 DFF actor at `pos` so its local `+Z` forward axis faces `target`.
/// `Transform::look_at` points local `-Z` at its argument, so we pass the reflection
/// of `target` across `pos` (matching `openpal4/director.rs`).
fn orient_actor_toward(tf: &mut Transform, pos: Vec3, target: Vec3) {
    let away = Vec3::new(2.0 * pos.x - target.x, pos.y, 2.0 * pos.z - target.z);
    tf.set_position(&pos).look_at(&away);
}

fn lerp_vec3(a: Vec3, b: Vec3, t: f32) -> Vec3 {
    Vec3::new(
        a.x + (b.x - a.x) * t,
        a.y + (b.y - a.y) * t,
        a.z + (b.z - a.z) * t,
    )
}

fn dot3(a: Vec3, b: Vec3) -> f32 {
    a.x * b.x + a.y * b.y + a.z * b.z
}

fn cross3(a: Vec3, b: Vec3) -> Vec3 {
    Vec3::new(
        a.y * b.z - a.z * b.y,
        a.z * b.x - a.x * b.z,
        a.x * b.y - a.y * b.x,
    )
}

fn normalize3(v: Vec3) -> Vec3 {
    let len = (v.x * v.x + v.y * v.y + v.z * v.z).sqrt();
    if len > 1e-5 {
        Vec3::new(v.x / len, v.y / len, v.z / len)
    } else {
        Vec3::new(0.0, 0.0, -1.0)
    }
}

/// Native `Stunt.ACTTYPE` movement mode (`pal4_dump.exe` `0x568f63..0x569095`, `0x5696a3..0x5697f6`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StuntMovementMode {
    InPlace,
    RunToTarget,
    TranslateToTarget,
}

fn stunt_movement_mode(act_type: i32, same_side: bool) -> StuntMovementMode {
    if same_side {
        return StuntMovementMode::InPlace;
    }
    match act_type {
        1 => StuntMovementMode::RunToTarget,
        2 => StuntMovementMode::TranslateToTarget,
        _ => StuntMovementMode::InPlace,
    }
}

/// Native PAL4 combat item presentation rules from `cbUsePropertyCommand::buildTasks`
/// (`pal4_dump.exe` `0x569b20..0x569d78`), `PropertyActionTask` (`0x55c9b0`),
/// `ThrowPropertyActionTask` (`0x55d462`), `CastPropertyActionTask` (`0x55e256`), and
/// `UsePropertyTask::exec` (`0x55c656..0x55c873`):
/// - Stock support / ally items (`TARGET` 0, 1, 3): play `Z08`; no cross-team `EFF14`.
/// - Offensive items (`TARGET == 2 || TARGET == 4`): play `Z09`:
///   - `PA_ATK_TYPE == 0` (`ThrowPropertyActionTask`): `EFF13` on caster's `hook_ef_pos`, then
///     `EFF14` on enemy target(s)' `hook_ef_chest`.
///   - `PA_ATK_TYPE != 0` (`CastPropertyActionTask`): `EFF15` on caster's `hook_area`, then
///     `EFF14` on enemy target(s)' `hook_ef_chest`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ItemActionPresentation {
    clip: &'static str,
    caster_eft: Option<(&'static str, &'static str)>,
    enemy_target_eft: Option<(&'static str, &'static str)>,
}

fn item_action_presentation(target: i32, atk_type: i32) -> ItemActionPresentation {
    let offensive = matches!(target, 2 | 4);
    if !offensive {
        return ItemActionPresentation {
            clip: "Z08",
            caster_eft: None,
            enemy_target_eft: None,
        };
    }
    let caster_eft = if atk_type == 0 {
        Some(("EFF13", "hook_ef_pos"))
    } else {
        Some(("EFF15", "hook_area"))
    };
    ItemActionPresentation {
        clip: "Z09",
        caster_eft,
        enemy_target_eft: Some(("EFF14", "hook_ef_chest")),
    }
}

/// Attaches the equipped weapon DFF model(s) to the actor's native RenderWare bone hooks.
fn weapon_model_for_hook<'a>(
    model: &'a str,
    lhand_model: &'a str,
    rhand_model: &'a str,
    hook_name: &str,
) -> &'a str {
    if hook_name.eq_ignore_ascii_case("hook_LHWeapon") && !lhand_model.is_empty() {
        lhand_model
    } else if hook_name.eq_ignore_ascii_case("hook_RHWeapon") && !rhand_model.is_empty() {
        rhand_model
    } else {
        model
    }
}

/// Native `cbRole::equipWeapon` uses the left hook for the zither and
/// registers the dual-sword models on the left and right hooks independently.
fn attach_weapon_to_actor(
    loader: &AssetLoader,
    actor: &ComRc<IEntity>,
    weapon_kind: EquipmentType,
    role_slot: Option<usize>,
    model: &str,
    lhand_model: &str,
    rhand_model: &str,
    texture: &str,
) -> Vec<ComRc<IEntity>> {
    let mut attached_entities = Vec::new();
    if model.is_empty() && lhand_model.is_empty() && rhand_model.is_empty() {
        return attached_entities;
    }
    let hooks: &[&str] = match (weapon_kind, role_slot) {
        (EquipmentType::Zither, _) | (EquipmentType::Sword, Some(0)) => &["hook_LHWeapon"],
        (EquipmentType::Sword, Some(3)) => &["hook_RHWeapon"],
        _ => &["hook_LHWeapon", "hook_RHWeapon"],
    };
    for &hook_name in hooks {
        let Some(hook_entity) = find_named_child(actor, hook_name) else {
            continue;
        };
        let hook_model = weapon_model_for_hook(model, lhand_model, rhand_model, hook_name);
        if hook_model.is_empty() {
            continue;
        }
        if let Some(weapon_entity) = load_weapon_entity(loader, hook_model, texture, hook_name) {
            hook_entity.attach(weapon_entity.clone());
            attached_entities.push(weapon_entity);
            if weapon_kind != EquipmentType::DualSwords {
                break;
            }
        }
    }
    if attached_entities.is_empty() {
        log::debug!(
            "CombatPresentation: no weapon hook matched for model '{}' (kind {:?})",
            model,
            weapon_kind
        );
    }
    attached_entities
}

pub(in crate::openpal4) fn find_named_child(
    entity: &ComRc<IEntity>,
    target: &str,
) -> Option<ComRc<IEntity>> {
    find_model_node(entity, &|name| name.eq_ignore_ascii_case(target))
}

pub(in crate::openpal4) fn find_eft_socket(
    model: &ComRc<IEntity>,
    bind: &str,
) -> Option<ComRc<IEntity>> {
    if model.has_tag(PAL4_EFT_HOOK_MODEL_TAG) {
        return find_eft_atomic_hook(model, &|name| name.starts_with(bind))
            .map(|(_, entity)| entity);
    }
    (!bind.is_empty())
        .then(|| find_model_node(model, &|name| name.starts_with(bind)))
        .flatten()
}

type EftHookOrder = (usize, Reverse<usize>);

pub(in crate::openpal4) fn find_hef_particle_hook(
    model: &ComRc<IEntity>,
) -> Option<ComRc<IEntity>> {
    find_eft_atomic_hook(model, &|name| name.starts_with("hook_effect")).map(|(_, entity)| entity)
}

fn find_eft_atomic_hook(
    entity: &ComRc<IEntity>,
    matches: &impl Fn(&str) -> bool,
) -> Option<(EftHookOrder, ComRc<IEntity>)> {
    let order = entity
        .tags()
        .iter()
        .filter_map(|tag| {
            let mut fields = tag.strip_prefix(PAL4_EFT_HOOK_TAG)?.splitn(3, ':');
            let clump = fields.next()?.parse().ok()?;
            let atomic = fields.next()?.parse().ok()?;
            matches(fields.next()?).then_some((clump, Reverse(atomic)))
        })
        .min();
    // The original clump reader prepends each streamed atomic.
    order
        .map(|order| (order, entity.clone()))
        .into_iter()
        .chain(
            entity
                .children()
                .into_iter()
                .filter_map(|child| find_eft_atomic_hook(&child, matches)),
        )
        .min_by_key(|(order, _)| *order)
}

fn find_model_node(
    entity: &ComRc<IEntity>,
    matches: &impl Fn(&str) -> bool,
) -> Option<ComRc<IEntity>> {
    if matches(&entity.name()) {
        Some(entity.clone())
    } else {
        entity
            .children()
            .into_iter()
            .find_map(|child| find_model_node(&child, matches))
    }
}

pub(in crate::openpal4) fn weapon_blade_pairs(
    weapons: &[ComRc<IEntity>],
) -> Vec<WeaponBladeSockets> {
    let socket = |model: &ComRc<IEntity>, bind: &str| {
        if model.has_tag(PAL4_EFT_HOOK_MODEL_TAG) {
            find_eft_atomic_hook(model, &|name| name.starts_with(bind)).map(|(_, entity)| entity)
        } else {
            find_named_child(model, bind)
        }
    };
    let find = |a, b| {
        weapons.iter().find_map(|weapon| {
            Some(WeaponBladeSockets {
                weapon: weapon.clone(),
                endpoints: [socket(weapon, a)?, socket(weapon, b)?],
            })
        })
    };
    let Some(primary) = find("hook_blade_a", "hook_blade_b") else {
        return Vec::new();
    };
    std::iter::once(primary)
        .chain(find("hook_blade_c", "hook_blade_d"))
        .collect()
}

pub(in crate::openpal4) fn load_weapon_entity(
    loader: &AssetLoader,
    model: &str,
    texture: &str,
    hook_name: &str,
) -> Option<ComRc<IEntity>> {
    let valid = |name: &str| {
        name.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    };
    if !valid(model) || !valid(texture) {
        return None;
    }
    let vfs = loader.vfs();
    let mut path = format!("/gamedata/PALWeapon/{model}/{model}.dff");
    if !vfs.exists(&path) {
        path = format!("/gamedata/PALObject/{model}/{model}.dff");
        if !vfs.exists(&path) {
            return None;
        }
    }
    let bytes = vfs.read_to_end(&path).ok()?;
    let mut chunks = read_dff(&bytes).ok()?;
    let factory = loader.component_factory();
    let resolver = WeaponTextureResolver;
    let config = DffLoaderConfig::new(&resolver);
    let replacement = (!texture.is_empty()).then(|| format!("pal4-combat-wp:{path}#{texture}"));
    let name = format!("combat-weapon-{model}-{hook_name}");
    Some(create_pal4_weapon_from_dff_chunks(
        &factory,
        vfs,
        Path::new(&path),
        name,
        &config,
        &mut chunks,
        replacement.as_deref(),
    ))
}

/// Builds a soft radial `BlendMode::Multiply` ground shadow disc parented to a
/// combat actor's root entity at feet height (`y = 1.2`).
fn build_combat_shadow_entity(loader: &AssetLoader, radius: f32) -> Option<ComRc<IEntity>> {
    #[cfg(vita)]
    {
        let _ = (loader, radius);
        return None;
    }
    #[cfg(not(vita))]
    {
        let tex = TextureStore::get_or_update_straight("pal4-combat:actor_ground_shadow", || {
            const SIZE: u32 = 64;
            let mut img = image::RgbaImage::new(SIZE, SIZE);
            let half = (SIZE as f32 - 1.0) * 0.5;
            for y in 0..SIZE {
                for x in 0..SIZE {
                    let dx = (x as f32 - half) / half;
                    let dy = (y as f32 - half) / half;
                    let r2 = dx * dx + dy * dy;
                    let falloff = if r2 >= 1.0 {
                        0.0
                    } else {
                        let t = 1.0 - r2;
                        t * t
                    };
                    // Multiply blend: 1.0 = no darkening, 0.44 = ~56% darkening at center.
                    let shade = (1.0 - 0.56 * falloff).clamp(0.0, 1.0);
                    let v = (shade * 255.0).round() as u8;
                    img.put_pixel(x, y, image::Rgba([v, v, v, 255]));
                }
            }
            Some(img)
        });

        let material = MaterialDef::builder(&crate::programs::PAL4_EFFECT_PROGRAM)
            .debug_name("PAL4 Combat ActorShadow")
            .textures(vec![tex])
            .params(MaterialParams {
                alpha_ref: -1.,
                fog_exempt: true,
                render_last: true,
                ..Default::default()
            })
            .blend(BlendMode::Multiply)
            .depth(DepthMode::TestOnly)
            .cull(CullMode::None)
            .build();

        let y_bias = 1.2;
        let mut vertices = VertexBuffer::new(
            VertexComponents::POSITION
                | VertexComponents::DIFFUSE_ARGB
                | VertexComponents::TEXCOORD,
            4,
        );
        let corners = [
            (Vec3::new(-radius, y_bias, -radius), Vec2::new(0.0, 0.0)),
            (Vec3::new(radius, y_bias, -radius), Vec2::new(1.0, 0.0)),
            (Vec3::new(radius, y_bias, radius), Vec2::new(1.0, 1.0)),
            (Vec3::new(-radius, y_bias, radius), Vec2::new(0.0, 1.0)),
        ];
        for (i, (pos, uv)) in corners.iter().enumerate() {
            vertices.set_component(i, VertexComponents::POSITION, |p: &mut Vec3| {
                *p = *pos;
            });
            vertices.set_component(i, VertexComponents::TEXCOORD, |t: &mut Vec2| {
                *t = *uv;
            });
            vertices.set_component(i, VertexComponents::DIFFUSE_ARGB, |c: &mut u32| {
                *c = 0xFFFF_FFFF;
            });
        }
        let indices = vec![0u32, 1, 2, 0, 2, 3];
        let factory = loader.component_factory();
        let object = factory
            .try_create_render_object(vertices, indices, &material, false)
            .map_err(|error| log::warn!("PAL4: create combat actor shadow: {error}"))
            .ok()?;
        let rendering = factory.create_rendering_component(vec![object]);
        let entity = CoreEntity::create("combat-actor-shadow".to_string(), true);
        entity.set_rendering_component(Some(Rc::new(rendering)));
        Some(entity)
    }
}

/// Builds a glowing golden 3D ground ring beneath the currently targeted combatant.
fn build_target_ring_entity(loader: &AssetLoader) -> Option<ComRc<IEntity>> {
    #[cfg(vita)]
    {
        let _ = loader;
        return None;
    }
    #[cfg(not(vita))]
    {
        let tex = TextureStore::get_or_update_straight("pal4-combat:target_ring_white", || {
            Some(image::RgbaImage::from_pixel(
                1,
                1,
                image::Rgba([255, 255, 255, 255]),
            ))
        });
        let material = MaterialDef::builder(&crate::programs::PAL4_EFFECT_PROGRAM)
            .debug_name("PAL4 Combat TargetRing")
            .textures(vec![tex])
            .params(MaterialParams {
                alpha_ref: -1.,
                fog_exempt: true,
                render_last: true,
                ..Default::default()
            })
            .blend(BlendMode::Additive)
            .depth(DepthMode::TestOnly)
            .cull(CullMode::None)
            .build();

        const SEGMENTS: usize = 24;
        const INNER_R: f32 = 22.0;
        const OUTER_R: f32 = 31.0;

        let mut vertices = VertexBuffer::new(
            VertexComponents::POSITION
                | VertexComponents::DIFFUSE_ARGB
                | VertexComponents::TEXCOORD,
            SEGMENTS * 2,
        );
        let inner_argb: u32 = (220u32 << 24) | (255u32 << 16) | (215u32 << 8) | 72u32;
        let outer_argb: u32 = (70u32 << 24) | (255u32 << 16) | (165u32 << 8) | 32u32;
        let mut indices: Vec<u32> = Vec::with_capacity(SEGMENTS * 6);
        for i in 0..SEGMENTS {
            let angle = (i as f32 / SEGMENTS as f32) * std::f32::consts::TAU;
            let (sin_a, cos_a) = angle.sin_cos();
            let v_inner = i * 2;
            let v_outer = i * 2 + 1;
            // Bright golden-amber inner edge fading softly to outer edge.
            vertices.set_component(v_inner, VertexComponents::POSITION, |p: &mut Vec3| {
                *p = Vec3::new(cos_a * INNER_R, 0.0, sin_a * INNER_R);
            });
            vertices.set_component(v_inner, VertexComponents::TEXCOORD, |uv: &mut Vec2| {
                *uv = Vec2::new(0.5, 0.5);
            });
            vertices.set_component(v_inner, VertexComponents::DIFFUSE_ARGB, |c: &mut u32| {
                *c = inner_argb;
            });

            vertices.set_component(v_outer, VertexComponents::POSITION, |p: &mut Vec3| {
                *p = Vec3::new(cos_a * OUTER_R, 0.0, sin_a * OUTER_R);
            });
            vertices.set_component(v_outer, VertexComponents::TEXCOORD, |uv: &mut Vec2| {
                *uv = Vec2::new(0.5, 0.5);
            });
            vertices.set_component(v_outer, VertexComponents::DIFFUSE_ARGB, |c: &mut u32| {
                *c = outer_argb;
            });

            let next = (i + 1) % SEGMENTS;
            let n_inner = (next * 2) as u32;
            let n_outer = (next * 2 + 1) as u32;
            let vi = v_inner as u32;
            let vo = v_outer as u32;
            indices.extend_from_slice(&[vi, vo, n_outer, vi, n_outer, n_inner]);
        }

        let factory = loader.component_factory();
        let object = factory
            .try_create_render_object(vertices, indices, &material, false)
            .map_err(|error| log::warn!("PAL4: create combat target ring: {error}"))
            .ok()?;
        let rendering = factory.create_rendering_component(vec![object]);
        let entity = CoreEntity::create("combat-target-ring".to_string(), false);
        entity.set_rendering_component(Some(Rc::new(rendering)));
        Some(entity)
    }
}

struct WeaponTextureResolver;

impl TextureResolver for WeaponTextureResolver {
    fn source_texture_name<'a>(&'a self, name: &'a str) -> &'a str {
        name.rsplit_once('#').map_or(name, |(_, name)| name)
    }

    fn resolve_texture(&self, vfs: &MiniFs, path: &Path, name: &str) -> Option<Vec<u8>> {
        Pal4TextureResolver.resolve_texture(vfs, path, self.source_texture_name(name))
    }
}

fn status_label(kind: StatusKind) -> &'static str {
    match kind {
        StatusKind::Bound => "定身",
        StatusKind::Seal => "封印",
        StatusKind::Forbidden => "禁咒",
        StatusKind::Sleep => "睡眠",
        StatusKind::Mad => "狂暴",
        StatusKind::Disorder => "混乱",
        StatusKind::WaterPoison => "水毒",
        StatusKind::FirePoison => "火毒",
        StatusKind::ThunderPoison => "雷毒",
        StatusKind::AirPoison => "风毒",
        StatusKind::EarthPoison => "土毒",
        StatusKind::ImmunePhysical => "物免",
        StatusKind::ImmuneMagic => "法免",
        StatusKind::ReflectMagic => "反弹",
        StatusKind::Conceal => "隐身",
        StatusKind::MagicAbsorb => "法吸",
        StatusKind::ImmunePoison => "辟毒",
        StatusKind::StatMod => "状态变化",
    }
}

/// Matches native `cbWorldManager` sneak/ambush turn-back (`pal4_dump.exe` `0x579a00..0x579aaf`):
/// - `PlayerSneak` (`StartType == 1`): monsters spawn turned 180° away
/// - `EnemyAmbush` (`StartType == 2`): party members spawn turned 180° away
fn should_spawn_turned_back(side: CombatSide, advantage: super::state::EncounterAdvantage) -> bool {
    matches!(
        (side, advantage),
        (
            CombatSide::Enemy,
            super::state::EncounterAdvantage::PlayerSneak
        ) | (
            CombatSide::Player,
            super::state::EncounterAdvantage::EnemyAmbush
        )
    )
}

/// Returns `facing_target` when facing normally, or its 180° reflection across `home_pos`
/// when `turned_back` is active (`pal4_dump.exe` `0x539110..0x539146`).
fn effective_facing_target(home_pos: Vec3, facing_target: Vec3, turned_back: bool) -> Vec3 {
    if turned_back {
        Vec3::new(
            2.0 * home_pos.x - facing_target.x,
            facing_target.y,
            2.0 * home_pos.z - facing_target.z,
        )
    } else {
        facing_target
    }
}

/// Role idle follows `0x538fd0..0x539045` and `updateHpState` (`0x5845b0..0x584617`):
/// - Sleep (`EAST_B == 4`) or Bound (`EAST_B == 1`) -> `Z10`
/// - Low HP (`hp / max_hp <= 0.20`, `EAST_E == 2`) -> `Z11`
/// - Otherwise -> `Z01`, also the monster adapter's unconditional idle at `0x5317a9`.
fn native_idle_clip_for(combatant: &super::state::Combatant) -> &'static str {
    if combatant.side == CombatSide::Enemy {
        "Z01"
    } else if combatant.has_status(StatusKind::Sleep) || combatant.has_status(StatusKind::Bound) {
        "Z10"
    } else if combatant.hp_state() == HpState::Critical {
        "Z11"
    } else {
        "Z01"
    }
}

/// Matches native attack reaction clips (`pal4_dump.exe`):
/// - Miss / Evade (`MissTask`, `0x5686bf`) -> `Z06`
/// - Block / Parry (`FendOff`, `0x5682fb`) -> `Z05`
/// - Hit / Damaged (`WoundedTask`, `0x56ab6e`) -> `Z04`
fn native_reaction_clip(hit: bool, blocked: bool) -> &'static str {
    if !hit {
        "Z06"
    } else if blocked {
        "Z05"
    } else {
        "Z04"
    }
}

/// Matches native `Flee` clips (`pal4_dump.exe` `0x568830..0x5689e4`):
/// - Success (`0x568905`) -> `Z17`
/// - Fail (`0x5689e3`) -> `Z18`
fn native_flee_clip(succeeded: bool) -> &'static str {
    if succeeded { "Z17" } else { "Z18" }
}

/// Only offensive skill/stunt clips may fall back to `Z03` when an actor lacks a custom clip.
/// Reactive/status/flee/dead/victory clips must NOT fall back to `Z03` (attack) on monsters
/// that only ship `Z01..Z04`.
fn clip_allows_attack_fallback(clip: &str) -> bool {
    !matches!(
        clip,
        "Z01"
            | "Z02"
            | "Z03"
            | "Z04"
            | "Z05"
            | "Z06"
            | "Z10"
            | "Z11"
            | "Z12"
            | "Z14"
            | "Z15"
            | "Z16"
            | "Z17"
            | "Z18"
    )
}

/// Default humanoid/combatant head height used when a model's exact bounding box
/// height is unavailable.
const DEFAULT_ACTOR_HEAD_HEIGHT: f32 = 115.0;

/// Native PAL4 `OM03.eft` vertical clearance above target actor bbox top
/// (`pal4_dump.exe` `0x52b3cb`, float constant at `0x842e54` = `20.0`).
const TARGET_OM03_HEAD_OFFSET: f32 = 20.0;

fn pick_ray_intersects_bounds(origin: Vec3, dir: Vec3, lo: Vec3, hi: Vec3, length: f32) -> bool {
    let (mut near, mut far) = (0_f32, length);
    for (origin, dir, lo, hi) in [
        (origin.x, dir.x, lo.x, hi.x),
        (origin.y, dir.y, lo.y, hi.y),
        (origin.z, dir.z, lo.z, hi.z),
    ] {
        if dir == 0. {
            if origin < lo || origin > hi {
                return false;
            }
            continue;
        }
        let a = (lo - origin) / dir;
        let b = (hi - origin) / dir;
        near = near.max(a.min(b));
        far = far.min(a.max(b));
        if far < near {
            return false;
        }
    }
    true
}

fn eft_ground_frame(transform: &Transform, scale: f32) -> CastRootFrame {
    let pos = transform.position();
    let anchor = Vec3::new(pos.x, 2., pos.z);
    let frame = transform.matrix();
    let facing = Vec3::add(&anchor, &Vec3::new(frame[0][2], 0., frame[2][2]));
    (
        anchor,
        facing,
        EftRootPlacement::Orientation {
            basis: effect_rotation_snapshot(frame),
            scale,
        },
    )
}

fn world_aabb_upper_y(transform: &Transform, (min, max): (Vec3, Vec3)) -> f32 {
    let row = &transform.matrix()[1];
    let upper = |coefficient, lo, hi| coefficient * if coefficient < 0. { lo } else { hi };
    upper(row[0], min.x, max.x) + upper(row[1], min.y, max.y) + upper(row[2], min.z, max.z) + row[3]
}

/// Native adds the published world AABB's upper Y, not the box's height.
fn native_target_cursor_pos(transform: &Transform, local_bounds: Option<(Vec3, Vec3)>) -> Vec3 {
    let actor_pos = transform.position();
    let top = local_bounds.map_or(DEFAULT_ACTOR_HEAD_HEIGHT, |bounds| {
        world_aabb_upper_y(transform, bounds)
    });
    Vec3::new(
        actor_pos.x,
        (f64::from(actor_pos.y) + f64::from(top) + f64::from(TARGET_OM03_HEAD_OFFSET)) as f32,
        actor_pos.z,
    )
}

/// Native PAL4 ATB ready sparkle (`jdg.eft`, `pal4_dump.exe` `0x54cd8d..0x54cdfc`):
/// virtual 800x600 UI point `(750.0, 110.0)` unprojected at depth `300.1`.
const ATB_READY_EFT_DEPTH: f32 = 300.1;

fn atb_ready_camera_position(horizontal_projection_scale: f32) -> Vec3 {
    // The native helper uses the horizontal view window for both axes.
    let window = 2.0 * horizontal_projection_scale.recip();
    let unproject =
        |pixel: f32, extent: f32| (extent * 0.5 - pixel) * ATB_READY_EFT_DEPTH * window / extent;
    Vec3::new(
        unproject(750.0, 800.0),
        unproject(110.0, 600.0),
        ATB_READY_EFT_DEPTH,
    )
}

/// Matches native `cbRole::equipWeapon` (`pal4_dump.exe` `0x539b89..0x539d02`)
/// unarmed default weapon models + textures per party role slot (`0=Tianhe`,
/// `1=Lingsha`, `2=Mengli`, `3=Ziying`), including Tianhe's `story_show < 120300`
/// (`0x1d5ec`) `JQ02A`/`JQ02` vs `JQJA`/`JQJ1` split.
fn native_default_unarmed_weapon(
    role_slot: usize,
    model_name: &str,
    story_show: i32,
) -> Option<(EquipmentType, &'static str, &'static str)> {
    match role_slot {
        0 => {
            if model_name.eq_ignore_ascii_case("102") {
                if story_show < 120_300 {
                    Some((EquipmentType::Sword, "JQ02A", "JQ02"))
                } else {
                    Some((EquipmentType::Sword, "JQJA", "JQJ1"))
                }
            } else {
                Some((EquipmentType::Sword, "WTA", ""))
            }
        }
        1 => Some((EquipmentType::DualSwords, "WL01", "")),
        2 => Some((EquipmentType::Zither, "WM01", "")),
        3 => Some((EquipmentType::Sword, "WTA", "")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weapon_model_for_hook_prefers_hand_overrides() {
        assert_eq!(
            weapon_model_for_hook("WL01", "WL01L", "WL01R", "hook_LHWeapon"),
            "WL01L"
        );
        assert_eq!(
            weapon_model_for_hook("WL01", "", "WL01R", "hook_LHWeapon"),
            "WL01"
        );
        assert_eq!(
            weapon_model_for_hook("WL01", "WL01L", "WL01R", "hook_RHWeapon"),
            "WL01R"
        );
        assert_eq!(
            weapon_model_for_hook("WL01", "WL01L", "", "hook_RHWeapon"),
            "WL01"
        );
    }

    #[test]
    fn stunt_movement_mode_matches_pal4_dump() {
        assert_eq!(stunt_movement_mode(0, false), StuntMovementMode::InPlace);
        assert_eq!(
            stunt_movement_mode(1, false),
            StuntMovementMode::RunToTarget
        );
        assert_eq!(
            stunt_movement_mode(2, false),
            StuntMovementMode::TranslateToTarget
        );
        // Same-side targets always cast in place (`cmp ecx, eax; jz 0x569095`).
        assert_eq!(stunt_movement_mode(1, true), StuntMovementMode::InPlace);
        assert_eq!(stunt_movement_mode(2, true), StuntMovementMode::InPlace);
    }

    #[test]
    fn item_action_presentation_matches_pal4_dump() {
        // Support / ally items (TARGET 0/1/3): Z08, no EFF13/EFF14/EFF15.
        for target in [0, 1, 3] {
            for atk_type in [0, 1] {
                assert_eq!(
                    item_action_presentation(target, atk_type),
                    ItemActionPresentation {
                        clip: "Z08",
                        caster_eft: None,
                        enemy_target_eft: None,
                    }
                );
            }
        }
        // Offensive thrown items (TARGET 2/4, PA_ATK_TYPE == 0): Z09, EFF13 on caster hook_ef_pos,
        // EFF14 on enemy hook_ef_chest.
        for target in [2, 4] {
            assert_eq!(
                item_action_presentation(target, 0),
                ItemActionPresentation {
                    clip: "Z09",
                    caster_eft: Some(("EFF13", "hook_ef_pos")),
                    enemy_target_eft: Some(("EFF14", "hook_ef_chest")),
                }
            );
            // Offensive cast items (TARGET 2/4, PA_ATK_TYPE != 0): Z09, EFF15 on caster hook_area,
            // EFF14 on enemy hook_ef_chest.
            assert_eq!(
                item_action_presentation(target, 1),
                ItemActionPresentation {
                    clip: "Z09",
                    caster_eft: Some(("EFF15", "hook_area")),
                    enemy_target_eft: Some(("EFF14", "hook_ef_chest")),
                }
            );
        }
    }

    #[test]
    fn resolve_bind_kind_matches_pal4_dump() {
        assert_eq!(resolve_bind_kind(""), EffectBindKind::ActorBase);
        assert_eq!(resolve_bind_kind("hook_area"), EffectBindKind::ActorBase);
        assert_eq!(
            resolve_bind_kind(" hook_area"),
            EffectBindKind::BoneHook(" hook_area")
        );
        assert_eq!(
            resolve_bind_kind("hook_ef_pos"),
            EffectBindKind::FixedHeightTwo
        );
        assert_eq!(
            resolve_bind_kind("hook_ef_chest"),
            EffectBindKind::BoneHook("hook_ef_chest")
        );
        assert_eq!(
            resolve_bind_kind("hook_ef_bottom"),
            EffectBindKind::BoneHook("hook_ef_bottom")
        );
    }

    #[test]
    fn run_task_duration_and_melee_standoff_match_pal4_dump() {
        // `pal4_dump.exe` `RunTask` (`0x559bb3`): speed = 360.0 (`[0x842e8c]`), clip = `"Z02"` (`[0x8b77b8]`).
        assert_eq!(RUN_TASK_SPEED, 360.0);
        assert_eq!(RUN_TASK_CLIP, "Z02");
        let dur = compute_run_task_duration(Vec3::new(0.0, 0.0, 0.0), Vec3::new(0.0, 0.0, 180.0));
        assert!((dur - 0.5).abs() < 1e-5);
        assert_eq!(
            compute_run_task_duration(Vec3::new(10.0, 0.0, 10.0), Vec3::new(10.5, 0.0, 10.0)),
            0.0
        );
        let pos = compute_melee_attack_pos(
            Vec3::new(0.0, 0.0, 100.0),
            Vec3::new(0.0, 0.0, -100.0),
            0.55,
        );
        assert!((pos.z - (-10.0)).abs() < 1e-5);
    }

    #[test]
    fn boss_innate_auras_match_pal4_dump() {
        assert_eq!(
            boss_innate_auras(2592),
            &[("EFF20", "hook_ef_lhand"), ("EFF20", "hook_ef_rhand")]
        );
        assert_eq!(boss_innate_auras(2598), &[("H_B20", "hook_ef_bottom")]);
        assert_eq!(boss_innate_auras(2599), &[("H_B21", "hook_ef_bottom")]);
        assert_eq!(
            boss_innate_auras(2606),
            &[("EFF24", "hook_ef_lhand"), ("EFF24", "hook_ef_rhand")]
        );
        assert!(boss_innate_auras(2600).is_empty());

        use super::super::catalog::MonsterDefinition;
        use super::super::state::{BattleConfig, Combatant};
        use crate::openpal4::gameplay::GameplayCatalog;

        let boss = |id, slot, monster| {
            Combatant::from_monster(
                id,
                slot,
                &MonsterDefinition {
                    id: monster,
                    name: "Boss".into(),
                    ..Default::default()
                },
                0.0,
            )
        };
        let mut sim = BattleSimulation::from_combatants(
            Rc::new(GameplayCatalog::default()),
            Rc::new(CombatCatalog::default()),
            vec![boss(2, 0, 2592), boss(1, 1, 2598)],
            BattleConfig::default(),
        );
        let desired = desired_boss_auras(&sim);
        assert_eq!(
            desired,
            [
                ((2, 0), ("EFF20", "hook_ef_lhand")),
                ((2, 1), ("EFF20", "hook_ef_rhand")),
                ((1, 0), ("H_B20", "hook_ef_bottom")),
            ]
        );
        sim.combatants[0].hp = 0;
        assert_eq!(
            desired_boss_auras(&sim),
            [((1, 0), ("H_B20", "hook_ef_bottom"))]
        );
    }

    #[test]
    fn desired_status_efts_tracks_alive_statuses_and_drops_dead_or_fled() {
        use super::super::catalog::{CombatSkillVfx, MonsterDefinition};
        use super::super::state::{ActiveStatus, BattleConfig, Combatant, StatusKind};
        use crate::openpal4::gameplay::GameplayCatalog;

        let mut catalog = CombatCatalog::default();
        catalog.skill_vfx.insert(
            17001,
            CombatSkillVfx {
                id: 17001,
                ef: "EFF_POISON".to_string(),
                bind: "hook_ef_head".to_string(),
                ef1: String::new(),
                bind1: String::new(),
            },
        );
        let def = MonsterDefinition::default();
        let mut alive = Combatant::from_monster(1, 0, &def, 0.0);
        alive.hp = 100;
        alive.stats.max_hp = 100;
        alive.statuses.push(ActiveStatus {
            skill_id: 17001,
            status_id: 2,
            mutex_id: 0,
            kind: StatusKind::FirePoison,
            remaining_turns: 3,
            ..ActiveStatus::default()
        });
        let mut dead = alive.clone();
        dead.id = 2;
        dead.hp = 0;
        let mut fled = alive.clone();
        fled.id = 3;
        fled.fled = true;

        let sim = BattleSimulation::from_combatants(
            Rc::new(GameplayCatalog::default()),
            Rc::new(catalog.clone()),
            vec![alive, dead, fled],
            BattleConfig::default(),
        );
        let desired = desired_status_efts(&sim, &catalog);
        assert_eq!(desired, vec![((1, 17001), ("EFF_POISON", "hook_ef_head"))]);
        assert_eq!(status_eft_tag(1, 17001), "status_1_17001");
    }

    fn original_combat_effect_loader(data: &Path) -> Rc<AssetLoader> {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;
        let gamedata = data.join("gamedata");
        eft_fixture_loader(
            mini_fs::MiniFs::new(false)
                .mount(
                    "/gamedata/PALActor",
                    packfs::cpk::CpkFs::new(&gamedata.join("PALActor.cpk")).unwrap(),
                )
                .mount(
                    "/gamedata/PALWeapon",
                    packfs::cpk::CpkFs::new(gamedata.join("palweapon.cpk")).unwrap(),
                )
                .mount(
                    "/gamedata/effect/Effect",
                    packfs::cpk::CpkFs::new(gamedata.join("Effect.cpk")).unwrap(),
                )
                .mount(
                    "/gamedata/PALObject",
                    packfs::cpk::CpkFs::new(gamedata.join("palobject.cpk")).unwrap(),
                ),
        )
    }

    #[cfg(vulkan)]
    #[test]
    #[ignore = "requires original PAL4 assets and Vulkan; set PAL4_ASSET_ROOT"]
    fn combat_world_shadow_packets_render_only_authored_proxies() {
        use super::super::{catalog::MonsterDefinition, state::BattleConfig};
        use crate::openpal4::{
            gameplay::GameplayCatalog, object_blend::tests::eft_fixture_loader_with_factory,
        };
        use radiance::rendering::{HeadlessSceneRenderer, Pal4WorldShadow};

        let data = std::path::PathBuf::from(std::env::var("PAL4_ASSET_ROOT").unwrap());
        let mut renderer =
            HeadlessSceneRenderer::try_new(192, 144).expect("Vulkan device required");
        let gamedata = data.join("gamedata");
        let vfs = MiniFs::new(false)
            .mount(
                "/gamedata/PALActor",
                mini_fs::LocalFs::new(&gamedata.join("PALActor")),
            )
            .mount(
                "/gamedata/Common",
                mini_fs::LocalFs::new(&gamedata.join("Common")),
            )
            .mount(
                "/gamedata/PALWorld/CombatWorld/m01",
                packfs::cpk::CpkFs::new(gamedata.join("PALWorld/CombatWorld/m01.cpk")).unwrap(),
            );
        let loader = eft_fixture_loader_with_factory(vfs, renderer.factory());
        let sim = BattleSimulation::from_combatants(
            Rc::new(GameplayCatalog::default()),
            Rc::new(CombatCatalog::default()),
            ["101", "101", "101J09"]
                .into_iter()
                .enumerate()
                .map(|(slot, name)| {
                    let mut actor = Combatant::from_monster(
                        slot as CombatantId,
                        slot,
                        &MonsterDefinition::default(),
                        0.0,
                    );
                    actor.side = CombatSide::Player;
                    actor.model = name.into();
                    actor.hp = 100;
                    actor
                })
                .collect(),
            BattleConfig {
                combat_scene: "m01".into(),
                ..Default::default()
            },
        );
        let mut presentation =
            CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        let scene = presentation.scene();
        scene.load();
        scene.update(0.0);
        assert_eq!(presentation.actors.len(), 3);
        for actor in presentation.actors.values() {
            assert!(find_named_child(&actor.entity, "combat-actor-shadow").is_none());
        }
        let core = scene.inner::<CoreScene>();
        let packets = Pal4WorldShadow::for_scene(core).unwrap();
        assert_eq!(packets.len(), 2);
        assert!(Rc::ptr_eq(
            &packets[0].batches,
            &loader.actor_shadow_batches("101").unwrap()
        ));
        assert!(Rc::ptr_eq(&packets[0].batches, &packets[1].batches));

        let clear = [0.2, 0.2, 0.2, 1.0];
        use radiance::rendering::Pal4WorldShadowSource;
        let source = core.user_data::<Pal4WorldShadowSource>().unwrap();
        core.set_user_data::<Pal4WorldShadowSource>(None);
        let unshadowed = renderer.render_scene_rgba(&scene, clear);
        core.set_user_data(Some(source.clone()));
        let shadowed = renderer.render_scene_rgba(&scene, clear);
        assert_eq!(shadowed, renderer.render_scene_rgba(&scene, clear));
        assert!(
            unshadowed
                .chunks_exact(4)
                .zip(shadowed.chunks_exact(4))
                .filter(|(plain, shadow)| plain[0].saturating_sub(shadow[0]) > 8)
                .count()
                > 5
        );

        // Cover the stock receiver triangles with a translucent active HEF draw.
        let effect = CoreEntity::create("combat shadow overlap witness".into(), true);
        let material = MaterialDef::builder(&crate::programs::PAL4_EFFECT_PROGRAM)
            .textures(vec![TextureStore::get_or_update_opaque(
                "combat_shadow_overlap_witness",
                || {
                    Some(image::RgbaImage::from_pixel(
                        1,
                        1,
                        image::Rgba([255, 0, 0, 128]),
                    ))
                },
            )])
            .blend(BlendMode::AlphaBlend)
            .depth(DepthMode::Disabled)
            .cull(CullMode::None)
            .build();
        let receivers = &packets[0].receivers;
        let mut vertices = VertexBuffer::new(
            VertexComponents::POSITION
                | VertexComponents::DIFFUSE_ARGB
                | VertexComponents::TEXCOORD,
            receivers.len(),
        );
        for (i, receiver) in receivers.iter().enumerate() {
            let [x, y, z] = receiver.position;
            vertices.set_component(i, VertexComponents::POSITION, |p: &mut Vec3| {
                *p = Vec3::new(x, y, z);
            });
            vertices.set_component(i, VertexComponents::DIFFUSE_ARGB, |c: &mut u32| {
                *c = u32::MAX;
            });
        }
        let factory = renderer.factory();
        let object = factory.create_render_object(
            vertices,
            (0..receivers.len() as u32).collect(),
            &material,
            false,
        );
        let rendering = factory.create_rendering_component(vec![object]);
        rendering.set_transparent_order(0, (HEF_ACTIVE_PASS, 0));
        effect.set_rendering_component(Some(Rc::new(rendering)));
        scene.add_entity(effect.clone());
        scene.update(0.0);
        let effect_after_receiver = renderer.render_scene_rgba(&scene, clear);
        core.set_user_data::<Pal4WorldShadowSource>(None);
        core.set_user_data(Some(packets.clone()));
        let effect_before_receiver = renderer.render_scene_rgba(&scene, clear);
        core.set_user_data::<Vec<Pal4WorldShadow>>(None);
        core.set_user_data(Some(source));
        effect.set_visible(false);
        assert!(
            effect_after_receiver
                .chunks_exact(4)
                .zip(effect_before_receiver.chunks_exact(4))
                .filter(|(after, before)| after[0].saturating_sub(before[0]) > 8)
                .count()
                > 5,
            "active HEF must retain its red contribution where it overlaps the receiver"
        );

        let view = scene.camera().transform().clone();
        scene
            .camera_mut()
            .transform_mut()
            .set_position(&Vec3::new(0.0, 100000.0, 0.0));
        assert!(Pal4WorldShadow::for_scene(core).unwrap().is_empty());
        *scene.camera_mut().transform_mut() = view;
        assert_eq!(Pal4WorldShadow::for_scene(core).unwrap().len(), 2);

        let moving = &presentation.actors[&0].entity;
        let transform = moving.transform();
        let position = transform.borrow().position();
        transform
            .borrow_mut()
            .set_position(&Vec3::new(position.x + 30.0, position.y, position.z));
        presentation.publish_world_shadows(&sim);
        let moved = Pal4WorldShadow::for_scene(core).unwrap();
        assert_eq!(moved.len(), 2);
        assert!(Rc::ptr_eq(&moved[0].batches, &packets[0].batches));
        assert!(moved[0].receivers != packets[0].receivers);
        assert!(moved[1].receivers == packets[1].receivers);
        let moved_frame = renderer.render_scene_rgba(&scene, clear);

        let proxyless = presentation.actors[&2].entity.clone();
        presentation.actors.get_mut(&0).unwrap().alt_model =
            Some(("101J09".into(), proxyless, None));
        let second = &presentation.actors[&1].entity;
        second.set_visible(false);
        presentation.publish_world_shadows(&sim);
        assert!(Pal4WorldShadow::for_scene(core).unwrap().is_empty());
        second.set_visible(true);
        let removed = renderer.render_scene_rgba(&scene, clear);
        assert_ne!(moved_frame, removed);
    }

    fn markerless_item_loader(data: &Path, clip: &str) -> Rc<AssetLoader> {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;

        let mut markerless = mini_fs::RamFs::new();
        markerless.touch(format!("101/{clip}.amf"), vec![0; 8]);
        eft_fixture_loader(
            MiniFs::new(false)
                .mount(
                    "/gamedata/PALActor",
                    packfs::cpk::CpkFs::new(data.join("gamedata/PALActor.cpk")).unwrap(),
                )
                .mount("/gamedata/PALActor", markerless),
        )
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_eft_sound_uses_the_authored_filename() {
        use crate::openpal4::object_blend::tests::eft_fixture_loader;

        let data = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let loader = eft_fixture_loader(mini_fs::MiniFs::new(false).mount(
            "/gamedata/PALSound",
            mini_fs::LocalFs::new(&data.join("gamedata/PALSound")),
        ));
        let sound = loader.load_eft_sound("WE223.wav").unwrap();
        assert_eq!(&sound[..4], b"RIFF");
        assert_eq!(&sound[8..12], b"WAVE");
        for unmatched in ["WE223", " WE223.wav", "WE223.wav ", r"missing\WE223.wav"] {
            assert!(loader.load_eft_sound(unmatched).is_err(), "{unmatched:?}");
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    #[cfg(not(vita))]
    fn original_equipped_infusions_follow_weapon_hands_and_reserve_promotion() {
        use super::super::{
            eft_player::{HEF_ACTIVE_PASS, HEF_RETIRED_PASS},
            state::{BattleConfig, BattlePhase, CombatCommand},
        };
        use crate::openpal4::{
            gameplay::GameplayCatalog, states::persistent_state::Pal4PersistentState,
        };
        use radiance::comdef::IAnimationEventObserver;

        let data = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let vfs = packfs::init_virtual_fs(&data, None);
        let gameplay = Rc::new(GameplayCatalog::load(&vfs).unwrap());
        let catalog = Rc::new(CombatCatalog::load(&vfs).unwrap());
        let loader = original_combat_effect_loader(&data);
        let mut state = Pal4PersistentState::new("infusion-fixture".into());
        let rx_id = 8162;
        state.grant_smith_system(true, true, true, true);
        state.add_prescription(rx_id);
        state.add_prescription(8051);
        state.add_money(100_000);
        for (role, weapon) in [3505, 3530, 3544, 3505].into_iter().enumerate() {
            state.player_mut(role).in_team = true;
            state.set_player_level(role, 30, &gameplay).unwrap();
            state.add_equipment(weapon, 1);
            state.equip_from_inventory(role, weapon, &gameplay).unwrap();
            // Same base sword as Tianhe, but a different equipped instance.
            let recipe = if role == 3 { 8051 } else { rx_id };
            for &(id, count) in &gameplay.prescriptions[&recipe].materials {
                if id > 0 && count > 0 {
                    state.add_property(id, count, &gameplay).unwrap();
                }
            }
            assert!(state.apply_smith_to_equipped(
                role,
                0,
                recipe,
                &gameplay,
                &loader.crt_random()
            ));
        }
        let mut sim = BattleSimulation::from_party_and_monsters(
            gameplay,
            catalog.clone(),
            &state,
            &[*catalog.monsters.keys().next().unwrap()],
            BattleConfig {
                camera: Some("missing_test_intro".into()),
                ground_camera: Some("missing_test_ground".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        pres.scene.load();

        fn infusion(pres: &CombatPresentation, id: CombatantId) -> Option<&str> {
            pres.actors[&id]
                .weapon_assets
                .as_ref()
                .unwrap()
                .infusion_hef
                .as_deref()
        }
        assert_eq!(infusion(&pres, 0), Some("ZL-29"));
        assert_eq!(infusion(&pres, 1), Some("ZLS-29"));
        assert_eq!(infusion(&pres, 2), Some("ZLQ-29"));
        assert!(!pres.actors.contains_key(&3));

        let in_pass = |entity: &ComRc<IEntity>, pass| {
            entity.name().starts_with("eft-quads-")
                && entity
                    .get_rendering_component()
                    .and_then(|rendering| rendering.transparent_order(0))
                    .is_some_and(|(draw_pass, _)| draw_pass == pass)
        };
        let roots = |scene: &ComRc<IScene>, pass| {
            scene
                .root_entities()
                .into_iter()
                .filter(|entity| in_pass(entity, pass))
                .collect::<Vec<_>>()
        };
        let removed = |scene: &ComRc<IScene>, effect: &ComRc<IEntity>| {
            !effect.visible()
                && !scene
                    .root_entities()
                    .iter()
                    .any(|entity| entity.ptr_value() == effect.ptr_value())
        };
        let step = |pres: &mut CombatPresentation, dt| {
            pres.eft_player
                .sync_weapon_hef_particles(&pres.scene, &pres.loader);
            pres.eft_player.update(dt);
        };
        let base_trails = roots(&pres.scene, HEF_ACTIVE_PASS);
        assert!(!base_trails.is_empty());
        step(&mut pres, 0.1);
        let started = roots(&pres.scene, HEF_ACTIVE_PASS)
            .into_iter()
            .filter(|root| {
                !base_trails
                    .iter()
                    .any(|base| base.ptr_value() == root.ptr_value())
            })
            .collect::<Vec<_>>();
        let hands = (0..3)
            .map(|id| {
                let model = &pres.actors[&id].entity;
                ["hook_LHWeapon", "hook_RHWeapon"].map(|name| {
                    find_named_child(model, name).map(|hand| {
                        hand.children()
                            .into_iter()
                            .filter(|weapon| weapon.name().starts_with("combat-weapon-"))
                            .map(|weapon| {
                                (weapon.name(), find_hef_particle_hook(&weapon).is_some())
                            })
                            .collect::<Vec<_>>()
                    })
                })
            })
            .collect::<Vec<_>>();
        assert_eq!(
            started.len(),
            4,
            "one sword, two separate dual-sword handles, one zither: {hands:?}"
        );
        assert!(started.iter().all(|effect| effect.visible()));

        let events = pres.actors[&1]
            .anim
            .as_ref()
            .unwrap()
            .query_interface::<IAnimationEventObserver>()
            .unwrap();
        events.on_animation_event("wphide");
        step(&mut pres, 0.0);
        assert!(in_pass(&started[0], HEF_ACTIVE_PASS));
        assert!(
            started[1..3]
                .iter()
                .all(|effect| removed(&pres.scene, effect))
        );
        assert!(in_pass(&started[3], HEF_ACTIVE_PASS));
        events.on_animation_event("wpshow");
        step(&mut pres, 0.1);
        events.on_animation_event("wpshow");
        step(&mut pres, 0.0);
        assert_eq!(
            roots(&pres.scene, HEF_ACTIVE_PASS).len(),
            base_trails.len() + 4
        );

        let visible_active = |scene: &ComRc<IScene>| {
            roots(scene, HEF_ACTIVE_PASS)
                .into_iter()
                .filter(|entity| entity.visible())
                .collect::<Vec<_>>()
        };
        let sword_replacement = |pres: &mut CombatPresentation, clip, mode| {
            let before = visible_active(&pres.scene);
            pres.play_actor_clip(0, clip, mode);
            step(pres, 0.0);
            let new = visible_active(&pres.scene)
                .into_iter()
                .filter(|root| !before.iter().any(|old| old.ptr_value() == root.ptr_value()))
                .collect::<Vec<_>>();
            assert_eq!(
                new.len(),
                1,
                "{clip}: the replacement model starts a new sword emitter"
            );
            new.into_iter().next().unwrap()
        };
        let alt_sword = sword_replacement(&mut pres, "T01", Pal4ActorAnimationConfig::PauseOnHold);
        assert!(removed(&pres.scene, &started[0]));
        let base_sword = sword_replacement(&mut pres, "Z01", Pal4ActorAnimationConfig::Looping);
        assert!(removed(&pres.scene, &alt_sword));

        sim.phase = BattlePhase::AwaitingPlayerCommand(1);
        let swap = sim
            .submit_command(
                1,
                CombatCommand::Swap {
                    reserve_role_slot: 3,
                    out_actor: Some(0),
                },
            )
            .unwrap();
        pres.on_events(&swap, &sim, &catalog);
        assert_eq!(infusion(&pres, 3), Some("ZL-01"));
        let promoted_hand = find_named_child(&pres.actors[&3].entity, "hook_RHWeapon").unwrap();
        assert!(promoted_hand.children().iter().any(|weapon| {
            weapon.name().starts_with("combat-weapon-WTC")
                && find_hef_particle_hook(weapon).is_some()
        }));
        step(&mut pres, 0.1);
        assert!(removed(&pres.scene, &base_sword));
        assert_eq!(
            visible_active(&pres.scene).len(),
            4,
            "two blades, one zither, and one promoted sword"
        );
        assert!(roots(&pres.scene, HEF_RETIRED_PASS).is_empty());
        pres.eft_player.release_group();
        assert!(roots(&pres.scene, HEF_ACTIVE_PASS).is_empty());
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_equipped_weapon_trails_follow_published_blade_sockets() {
        use crate::openpal4::{gameplay::GameplayCatalog, object_blend::tests::eft_fixture_loader};
        use radiance::comdef::IAnimationEventObserver;

        let data = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let vfs = packfs::init_virtual_fs(&data, None);
        let gameplay = GameplayCatalog::load(&vfs).unwrap();
        let gamedata = data.join("gamedata");
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false)
                .mount(
                    "/gamedata/PALWeapon",
                    packfs::cpk::CpkFs::new(gamedata.join("palweapon.cpk")).unwrap(),
                )
                .mount(
                    "/gamedata/effect",
                    packfs::cpk::CpkFs::new(gamedata.join("Effect.cpk")).unwrap(),
                )
                .mount(
                    "/gamedata/effect/Effect",
                    mini_fs::LocalFs::new(&gamedata.join("effect/Effect")),
                ),
        );
        let scene = CoreScene::create();
        let mut player = EftCombatPlayer::new();
        let mut attached = 0;
        let mut paired = 0;
        let mut visible_fixture = None;
        for (id, hef) in &gameplay.equipment_trail_ef1 {
            let equip = &gameplay.equipment[id];
            let actor = CoreEntity::create("weapon-fixture".into(), true);
            for hook in ["hook_LHWeapon", "hook_RHWeapon"] {
                actor.attach(CoreEntity::create(hook.into(), true));
            }
            let hand = |models: &std::collections::BTreeMap<i32, String>| {
                models.get(id).cloned().unwrap_or_default()
            };
            let weapons = attach_weapon_to_actor(
                &loader,
                &actor,
                equip.kind,
                None,
                &equip.model,
                &hand(&gameplay.equipment_lhand_models),
                &hand(&gameplay.equipment_rhand_models),
                &equip.texture,
            );
            assert!(!weapons.is_empty(), "{id} {}", equip.model);
            let pairs = weapon_blade_pairs(&weapons);
            let armature = ComRc::from_object(ArmatureComponent::new(
                actor.clone(),
                actor.clone(),
                Vec::new(),
            ));
            let controller =
                Pal4ActorAnimationController::create(id.to_string(), loader.clone(), armature);
            controller.set_weapon_entities(weapons);
            let revision = controller
                .inner::<Pal4ActorAnimationController>()
                .weapon_visibility_revision();
            scene.add_entity(actor.clone());
            assert_eq!(
                player.attach_weapon_trails(hef, &actor, &pairs, Some(revision), &scene, &loader),
                !pairs.is_empty(),
                "{id} {} {hef}",
                equip.model
            );
            attached += usize::from(!pairs.is_empty());
            paired += usize::from(pairs.len() == 2);
            if pairs.len() == 2 && visible_fixture.is_none() {
                visible_fixture = Some((actor, pairs, controller));
            }
        }
        assert_eq!((attached, paired), (27, 8));

        scene.load();
        let (actor, pairs, controller) = visible_fixture.unwrap();
        let events = controller
            .query_interface::<IAnimationEventObserver>()
            .unwrap();
        actor
            .inner::<CoreEntity>()
            .publish_animation_before_scene(0.0);
        player.update(0.0);
        let trail_orders = |visible_only: bool| {
            scene
                .root_entities()
                .iter()
                .filter(|root| {
                    root.name().starts_with("eft-quads-") && (!visible_only || root.visible())
                })
                .map(|root| {
                    root.get_rendering_component()
                        .unwrap()
                        .transparent_order(0)
                        .unwrap()
                })
                .collect::<Vec<_>>()
        };
        let visible_trails = || trail_orders(true).len();
        let last_original_order = trail_orders(false).into_iter().max().unwrap();
        assert_eq!(visible_trails(), 0);
        let tip = &pairs[0].endpoints[0];
        let initial = tip.world_transform().position();
        actor
            .transform()
            .borrow_mut()
            .translate(&Vec3::new(10.0, 0.0, 0.0));
        actor
            .inner::<CoreEntity>()
            .publish_animation_before_scene(0.0);
        assert!((tip.world_transform().position().x - initial.x - 10.0).abs() < 0.001);
        player.update(0.01);
        assert_eq!(
            visible_trails(),
            2,
            "both pairs should produce ribbons from the newly published motion"
        );
        let original_orders = trail_orders(true);
        assert_eq!(
            original_orders[1],
            (original_orders[0].0, original_orders[0].1 + 1),
            "A/B must precede C/D within one registration"
        );
        events.on_animation_event("wpshow");
        player.update(0.0);
        assert_eq!(
            trail_orders(true),
            original_orders,
            "redundant show preserves live history and registration"
        );
        events.on_animation_event("wphide");
        actor
            .transform()
            .borrow_mut()
            .translate(&Vec3::new(10.0, 0.0, 0.0));
        actor
            .inner::<CoreEntity>()
            .publish_animation_before_scene(0.0);
        events.on_animation_event("wpshow");
        player.update(0.0);
        assert_eq!(visible_trails(), 0, "same-tick hide/show drops history");
        actor
            .transform()
            .borrow_mut()
            .translate(&Vec3::new(10.0, 0.0, 0.0));
        actor
            .inner::<CoreEntity>()
            .publish_animation_before_scene(0.0);
        player.update(0.01);
        let new_orders = trail_orders(true)
            .into_iter()
            .filter(|order| order.0 == original_orders[0].0)
            .collect::<Vec<_>>();
        assert_eq!(new_orders.len(), 2, "new motion forms a fresh ribbon");
        assert!(new_orders[0] > last_original_order);
        assert_eq!(new_orders[1], (new_orders[0].0, new_orders[0].1 + 1));
        player.detach_weapon_hefs(&actor);
        player.update(0.0);
        assert_eq!(visible_trails(), 0, "detach removes the ribbon immediately");
        assert!(
            new_orders
                .iter()
                .all(|order| !trail_orders(false).contains(order))
        );

        let trail_orders_before_effect = trail_orders(false);
        assert!(player.play(
            "H_437_X01.2",
            Vec3::new_zeros(),
            Vec3::new(1.0, 0.0, 0.0),
            &scene,
            &loader
        ));
        let effect_orders: Vec<_> = trail_orders(false)
            .into_iter()
            .filter(|order| !trail_orders_before_effect.contains(order))
            .collect();
        assert!(!effect_orders.is_empty());
        assert!(effect_orders.iter().all(|&order| order > new_orders[1]));
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_weapon_eft_runs_once_per_visibility_transition() {
        use super::super::state::BattleConfig;
        use crate::openpal4::gameplay::GameplayCatalog;
        use radiance::comdef::IAnimationEventObserver;

        let data = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let mut gameplay = GameplayCatalog::load(&packfs::init_virtual_fs(&data, None)).unwrap();
        let weapon = *gameplay.equipment_trail_ef1.keys().next().unwrap();
        gameplay.equipment_effects.insert(weapon, "CA1".into());

        let mut actor = Combatant::from_monster(1, 0, &Default::default(), 0.0);
        actor.side = CombatSide::Player;
        actor.role_slot = Some(0);
        actor.model = "101".into();
        actor.hp = 1;
        actor.equipped_weapon = Some(weapon);
        let catalog = Rc::new(CombatCatalog::default());
        let mut sim = BattleSimulation::from_combatants(
            Rc::new(gameplay),
            catalog.clone(),
            vec![actor],
            BattleConfig {
                camera: Some("missing_test_intro".into()),
                ground_camera: Some("missing_test_ground".into()),
                ..Default::default()
            },
        );
        let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        let actor = pres.actors.get_mut(&1).unwrap();
        let events = actor
            .anim
            .as_ref()
            .unwrap()
            .query_interface::<IAnimationEventObserver>()
            .unwrap();
        let tag = actor.weapon_effect_eft.as_ref().unwrap().tag;

        pres.update_weapon_effects();
        assert_eq!(pres.eft_player.tag_age(tag), Some(0.0));
        for _ in 0..64 {
            pres.eft_player.update(0.25);
            pres.update_weapon_effects();
        }
        assert!(!pres.eft_player.has_tag(tag));
        events.on_animation_event("wpshow");
        pres.update_weapon_effects();
        assert!(!pres.eft_player.has_tag(tag));

        events.on_animation_event("wphide");
        events.on_animation_event("wpshow");
        pres.update_weapon_effects();
        assert_eq!(pres.eft_player.tag_age(tag), Some(0.0));
        events.on_animation_event("wphide");
        pres.update_weapon_effects();
        assert!(!pres.eft_player.has_tag(tag));

        pres.actors
            .get_mut(&1)
            .unwrap()
            .weapon_effect_eft
            .as_mut()
            .unwrap()
            .name = "missing_weapon_test_effect".into();
        events.on_animation_event("wpshow");
        pres.update_weapon_effects();
        assert!(!pres.eft_player.has_tag(tag));
        pres.actors
            .get_mut(&1)
            .unwrap()
            .weapon_effect_eft
            .as_mut()
            .unwrap()
            .name = "H_TM05.3".into();
        pres.update_weapon_effects();
        assert!(!pres.eft_player.has_tag(tag));
        events.on_animation_event("wphide");
        events.on_animation_event("wpshow");
        pres.update_weapon_effects();
        assert_eq!(pres.eft_player.tag_age(tag), Some(0.0));

        sim.combatants.clear();
        pres.on_events(&[], &sim, &catalog);
        assert!(!pres.eft_player.has_tag(tag));
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_boss_auras_run_once_until_the_actor_loses_them() {
        use super::super::state::BattleConfig;
        use crate::openpal4::gameplay::GameplayCatalog;

        let data = std::path::PathBuf::from(std::env::var("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let catalog = Rc::new(CombatCatalog::load(&packfs::init_virtual_fs(&data, None)).unwrap());
        let mut sim = BattleSimulation::from_combatants(
            Rc::new(GameplayCatalog::default()),
            catalog.clone(),
            [2604, 2598]
                .into_iter()
                .enumerate()
                .map(|(slot, id)| {
                    Combatant::from_monster(slot as CombatantId, slot, &catalog.monsters[&id], 0.0)
                })
                .collect(),
            BattleConfig {
                camera: Some("missing_test_intro".into()),
                ground_camera: Some("missing_test_ground".into()),
                ..Default::default()
            },
        );
        let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        let tags = [
            boss_aura_tag(0, 0),
            boss_aura_tag(0, 1),
            boss_aura_tag(1, 0),
        ];
        for tag in &tags {
            assert_eq!(pres.eft_player.tag_age(tag), Some(0.0), "{tag}");
        }
        for (actor, monster) in [(0, 2604), (1, 2598)] {
            let model = &pres.actors[&actor].entity;
            for (_, bind) in boss_innate_auras(monster) {
                assert!(find_named_child(model, bind).is_some(), "{monster}: {bind}");
            }
            let clip = native_idle_clip_for(sim.combatant(actor).unwrap());
            assert!(
                loader
                    .load_animation(&catalog.monsters[&monster].model, clip)
                    .is_ok()
            );
            pres.play_actor_clip(actor, clip, Pal4ActorAnimationConfig::Looping);
            assert!(pres.actors[&actor].alt_model.is_none());
        }
        pres.prune_boss_aura_owners();
        for _ in 0..32 {
            pres.eft_player.update(0.5);
        }
        for tag in &tags {
            assert_eq!(pres.eft_player.tag_age(tag), Some(16.0), "{tag}");
        }
        assert!(!pres.eft_player.has_blocking_effect());

        let hidden_model = pres.actors[&0].entity.clone();
        hidden_model.set_visible(false);
        pres.prune_boss_aura_owners();
        hidden_model.set_visible(true);
        pres.sync_boss_auras(&sim);
        for tag in &tags[..2] {
            assert_eq!(pres.eft_player.tag_age(tag), Some(16.0), "{tag}");
        }

        let registered = pres.eft_player.active_count();
        sim.combatants[0].hp = 0;
        pres.sync_boss_auras(&sim);
        for tag in &tags[..2] {
            assert!(!pres.eft_player.has_tag(tag), "{tag}");
        }
        assert_eq!(pres.eft_player.tag_age(&tags[2]), Some(16.0));
        assert_eq!(
            pres.eft_player.active_count(),
            registered,
            "the old auras drain"
        );
        assert!(!pres.eft_player.has_blocking_effect());

        sim.combatants[0].hp = 1;
        pres.sync_boss_auras(&sim);
        assert!(
            pres.eft_player.tag_registration_index(&tags[0]).unwrap()
                < pres.eft_player.tag_registration_index(&tags[1]).unwrap(),
            "resynchronization registers the left hand before the right hand"
        );
        assert_eq!(
            pres.eft_player.active_count(),
            registered + 2,
            "fresh registrations coexist with the old tails"
        );
        for _ in 0..32 {
            pres.eft_player.update(0.5);
        }
        assert_eq!(pres.eft_player.active_count(), registered);
        for tag in &tags[..2] {
            assert_eq!(pres.eft_player.tag_age(tag), Some(16.0), "{tag}");
        }
        assert_eq!(pres.eft_player.tag_age(&tags[2]), Some(32.0));

        sim.combatants[0].hp = 0;
        pres.on_events(
            &[
                CombatEvent::MagicCast {
                    caster: 1,
                    magic_id: 1,
                    mp_cost: 0,
                    target: CombatTarget::Single(0),
                    targets: vec![0],
                },
                CombatEvent::CastTargetImpact {
                    target: 0,
                    event_count: 1,
                },
                CombatEvent::CombatantDefeated {
                    id: 0,
                    by: Some(1),
                    attack_impact: None,
                },
            ],
            &sim,
            &catalog,
        );
        for tag in &tags[..2] {
            assert!(
                pres.eft_player.has_tag(tag),
                "{tag} survives until the impact"
            );
        }
        let cue = pres
            .pending_hit_cues
            .extract_if(.., |cue| cue.knockout)
            .next()
            .unwrap();
        pres.fire_hit_cue(cue, &sim);
        for tag in &tags[..2] {
            assert!(!pres.eft_player.has_tag(tag), "{tag} detaches on impact");
        }
        assert!(pres.eft_player.has_tag(&tags[2]));
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_ground_aura_emits_from_the_live_socket_frame() {
        use super::super::state::BattleConfig;
        use crate::openpal4::gameplay::GameplayCatalog;

        let data = std::path::PathBuf::from(std::env::var("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let catalog = Rc::new(CombatCatalog::load(&packfs::init_virtual_fs(&data, None)).unwrap());
        let boss = Combatant::from_monster(0, 0, &catalog.monsters[&2598], 0.0);
        let sim = BattleSimulation::from_combatants(
            Rc::new(GameplayCatalog::default()),
            catalog,
            vec![boss],
            BattleConfig {
                camera: Some("missing_test_intro".into()),
                ground_camera: Some("missing_test_ground".into()),
                ..Default::default()
            },
        );
        let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        pres.scene.load();
        pres.scene.update(0.0);
        let actor = pres.actors[&0].entity.clone();
        let socket = find_named_child(&pres.actors[&0].entity, "hook_ef_bottom").unwrap();
        let old_position = socket.world_transform().position();
        actor
            .transform()
            .borrow_mut()
            .translate(&Vec3::new(20.0, -5.0, 12.0));
        socket
            .transform()
            .borrow_mut()
            .rotate_axis_angle_local(&Vec3::UP, 0.7)
            .scale_local(&Vec3::new(1.25, 0.75, 1.5));

        let mut unbound = EftCombatPlayer::new();
        let origin = Vec3::new(0.0, 0.0, 0.0);
        assert!(unbound.play_owner_managed_tagged(
            "reference",
            "H_B20",
            origin,
            origin,
            &pres.scene,
            &loader
        ));
        *loader.crt_random().state() = 41;
        unbound.update(0.0);
        *loader.crt_random().state() = 41;
        pres.update(0.0, false, &sim);
        let pose = socket.world_transform();
        assert!(
            (pose.position().x - old_position.x - 20.0).abs() < 0.001,
            "{old_position:?} -> {:?}",
            pose.position()
        );
        let socket_frame = *pose.matrix();
        let local = unbound.collect_sprites();
        let attached = pres.eft_player.collect_sprites();
        assert!(!local.is_empty());
        assert_eq!(attached.len(), local.len());
        for (local, attached) in local.iter().zip(&attached) {
            let p = local.world_pos;
            let transform_axis = |i: usize| {
                socket_frame[i][0] * p.x
                    + socket_frame[i][1] * (1.0 - p.z)
                    + socket_frame[i][2] * (1.0 + p.y)
                    + socket_frame[i][3]
            };
            let expected = Vec3::new(transform_axis(0), transform_axis(1), transform_axis(2));
            assert!(Vec3::sub(&attached.world_pos, &expected).norm() < 0.001);
        }

        pres.start_boss_aura(0, 1, "H_B20", "missing_test_socket");
        let root = pres
            .eft_player
            .tag_root_frame(&boss_aura_tag(0, 1))
            .unwrap();
        assert_eq!([root[0][3], root[1][3], root[2][3]], [0.0, 1.0, 1.0]);
        assert!((root[2][1] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn number_pulse_keeps_the_native_threshold_step_and_return_overshoot() {
        let mut pulse = NumberPulse::default();
        for (dt, scale) in [
            (0.05, 1.25),
            (0.05, 1.50),
            (0.02, 1.60),
            (0.08, 1.20),
            (0.09, 0.75),
            (0.09, 0.75),
        ] {
            pulse.advance(dt);
            assert!((pulse.scale - scale).abs() < 1e-6);
        }
    }

    #[test]
    fn number_pulse_keeps_growing_at_rounded_deadline_equality() {
        for (dt, phase, next_scale) in [
            (0x3d99_999a, 0x3dcc_cccd, 1.95_f32),
            (0x3d99_999b, 0xb8d1_b717, 1.70_f32),
        ] {
            let mut pulse = NumberPulse {
                phase: 0.025,
                scale: 1.45,
            };
            pulse.advance(f32::from_bits(dt));
            assert_eq!(pulse.phase.to_bits(), phase);
            pulse.advance(0.025);
            assert!((pulse.scale - next_scale).abs() < 1e-6);
        }
    }

    #[test]
    fn number_pulse_rounds_the_scale_step_before_both_legs() {
        for (phase, scale) in [(0.0, 0x3fc6_6660), (-0.0001, 0x3fac_ccd4)] {
            let mut pulse = NumberPulse { phase, scale: 1.45 };
            pulse.advance(f32::from_bits(0x3ca3_d6ba));
            assert_eq!(pulse.scale.to_bits(), scale);
        }
    }

    #[test]
    fn thrown_item_launch_uses_runtime_precision_for_flight() {
        let [x, y, z] = [0x400a_0cc1, 0x411f_2f99, 0xc0d0_a8e9].map(f32::from_bits);
        let flight = ItemProjectile::new(None, Vec3::new(x, y, z));
        let velocity = flight.velocity;
        assert_eq!(
            [velocity.x, velocity.y, velocity.z, flight.duration].map(f32::to_bits),
            [0x42d6_153a, 0x43f6_dc2d, 0xc3a1_ca8e, 0x3ca5_146b]
        );
    }

    #[test]
    fn thrown_item_motion_rounds_all_displacements_before_adding_position() {
        let entity = CoreEntity::create("throw precision fixture".into(), true);
        entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(-1.0, -1.0, -1.0));
        let speed = 1.0 - f32::EPSILON;
        let dt = 1.0 + f32::EPSILON;
        let mut flight = ItemProjectile {
            model: Some(("throw precision fixture".into(), entity.clone())),
            velocity: Vec3::new(speed, speed, speed),
            elapsed: 0.0,
            duration: dt,
            arrived: false,
        };
        assert!(flight.advance(dt));
        let position = entity.transform().borrow().position();
        assert_eq!([position.x, position.y, position.z], [0.0; 3]);
        assert!(!flight.advance(dt));
    }

    #[test]
    fn support_item_effect_latch_requires_its_exact_play_end() {
        use super::super::state::BattleConfig;
        use crate::openpal4::object_blend::tests::eft_fixture_loader;

        let loader = eft_fixture_loader(mini_fs::MiniFs::new(false));
        let sim = BattleSimulation::from_combatants(
            Rc::new(Default::default()),
            Rc::new(CombatCatalog::default()),
            Vec::new(),
            BattleConfig::default(),
        );
        let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        let (action, selected, other) = (EftActionId(1), EftActionId(2), EftActionId(3));
        pres.bind_timed_cast(action, 0, true, Some(ItemClock::Marker));
        pres.timed_cast.as_mut().unwrap().item_effect = Some(selected);
        pres.active_casts.push(ActiveCast {
            id: action,
            caster: 0,
            clip: "Z08".into(),
            latched: false,
            item_use_effect: None,
            launch: None,
        });
        let mut access = SimulationAccess::Snapshot(&sim);
        let mut events = Vec::new();
        for notice in [
            EftNotification::Message(
                "ENDACT".into(),
                Some(EftActionOwner::Cast(selected, Some(1))),
            ),
            EftNotification::PlayEnd(other),
        ] {
            pres.deliver_eft_notification(notice, &mut access, &mut events);
            assert!(!pres.active_casts[0].latched);
            assert_eq!(
                pres.timed_cast.as_ref().unwrap().item_effect,
                Some(selected)
            );
        }
        pres.deliver_eft_notification(EftNotification::PlayEnd(selected), &mut access, &mut events);
        assert!(pres.active_casts[0].latched);
        assert!(pres.timed_cast.as_ref().unwrap().item_effect.is_none());
    }

    #[test]
    fn actor_popup_queue_delays_motion_without_accumulating_delays() {
        use super::super::state::BattleConfig;
        use crate::openpal4::gameplay::GameplayCatalog;
        use crate::openpal4::object_blend::tests::eft_fixture_loader;

        let loader = eft_fixture_loader(mini_fs::MiniFs::new(false));
        let sim = BattleSimulation::from_combatants(
            Rc::new(GameplayCatalog::default()),
            Rc::new(CombatCatalog::default()),
            Vec::new(),
            BattleConfig::default(),
        );
        let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        for (actor, text, kind) in [
            (0, "counter", PopupKind::Counter),
            (0, "-28", PopupKind::Damage),
            (0, "+12", PopupKind::Heal),
            (1, "-5", PopupKind::Damage),
        ] {
            pres.push_popup(actor, text.into(), kind, &sim);
        }

        for expected in [
            [0.1, 0.0, 0.0, 0.1],
            [0.2, 0.0, 0.0, 0.2],
            [0.3, 0.1, 0.1, 0.3],
        ] {
            pres.update(0.1, false, &sim);
            assert_eq!(pres.popups.len(), expected.len());
            for (popup, age) in pres.popups.iter().zip(expected) {
                assert!((popup.age - age).abs() < 1e-6);
            }
            if expected[1] == 0.0 {
                assert_eq!(pres.popups[1].number_scale(), 1.0);
            }
        }
        pres.push_popup(0, "-3".into(), PopupKind::Damage, &sim);
        pres.update(0.1, false, &sim);
        assert_eq!(pres.popups.last().unwrap().age, 0.0);
        pres.update(0.1, false, &sim);
        assert_eq!(pres.popups.last().unwrap().age, 0.1);
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn numbers_and_calligraphy_rise_at_their_own_speed_from_the_saved_projection() {
        use super::super::catalog::MonsterDefinition;
        use super::super::state::{BattleConfig, Combatant};
        use crate::openpal4::gameplay::GameplayCatalog;

        let data = std::path::PathBuf::from(std::env::var("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let def = MonsterDefinition {
            id: 2,
            model: "101".into(),
            ..Default::default()
        };
        let sim = BattleSimulation::from_combatants(
            Rc::new(GameplayCatalog::default()),
            Rc::new(CombatCatalog::default()),
            vec![Combatant::from_monster(0, 0, &def, 0.0)],
            BattleConfig::default(),
        );
        let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        let actor = pres.actors[&0].entity.clone();
        actor
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(0.0, 0.0, -200.0));
        pres.scene
            .camera_mut()
            .transform_mut()
            .set_position(&Vec3::new(0.0, 80.0, 0.0))
            .look_at(&Vec3::new(0.0, 80.0, -1.0));
        pres.push_popup(0, "-28".into(), PopupKind::Damage, &sim);
        pres.push_popup(0, "counter".into(), PopupKind::Counter, &sim);
        assert_eq!(
            pres.popups[0].projected_screen_anchor(800.0, 600.0),
            Some((400.0, 300.0))
        );
        assert_eq!(
            pres.popups[1].projected_screen_anchor(800.0, 600.0),
            Some((400.0, 300.0))
        );
        assert_eq!(pres.popups[1].lifetime, 2.0);

        actor
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(100.0, 0.0, 200.0));
        pres.scene
            .camera_mut()
            .transform_mut()
            .set_position(&Vec3::new(10.0, 80.0, 0.0));
        pres.push_popup(0, "-4".into(), PopupKind::Damage, &sim);
        assert_eq!(pres.popups[2].projected_screen_anchor(800.0, 600.0), None);

        pres.update(0.1, false, &sim);
        for (width, height, expected) in [(800.0, 600.0, 292.0), (1600.0, 1200.0, 584.0)] {
            let (x, y) = pres.popups[0]
                .projected_screen_anchor(width, height)
                .unwrap();
            assert_eq!(x, width / 2.0);
            assert!((y - expected).abs() < 1e-4);
        }
        let (x, y) = pres.popups[1]
            .projected_screen_anchor(800.0, 600.0)
            .unwrap();
        assert_eq!(x, 400.0);
        assert!((y - 299.9).abs() < 1e-4);
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn overlapping_one_shot_effects_keep_every_entry_cue() {
        let data = std::path::PathBuf::from(std::env::var("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let scene = CoreScene::create();
        let origin = Vec3::new(0.0, 0.0, 0.0);
        let mut player = EftCombatPlayer::new();
        for _ in 0..8 {
            assert!(player.play("H_TM05.3", origin, origin, &scene, &loader));
        }
        assert_eq!(player.active_count(), 8);
        for _ in 0..10 {
            player.update(0.1);
        }
        assert_eq!(player.pending_sounds, vec!["WE160.wav"; 8]);
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn basic_attacks_keep_the_camera_unless_protection_dispatches_its_effect() {
        use super::super::catalog::MonsterDefinition;
        use super::super::state::{BattleConfig, Combatant};
        use crate::openpal4::gameplay::GameplayCatalog;

        let data = std::path::PathBuf::from(std::env::var("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let def = MonsterDefinition {
            id: 2,
            model: "101".into(),
            ..Default::default()
        };
        let catalog = Rc::new(CombatCatalog::default());
        let sim = BattleSimulation::from_combatants(
            Rc::new(GameplayCatalog::default()),
            catalog.clone(),
            (0..3)
                .map(|slot| Combatant::from_monster(slot as CombatantId, slot, &def, 0.0))
                .collect(),
            BattleConfig {
                camera: Some("missing_test_intro".into()),
                ..Default::default()
            },
        );
        for protector in [None, Some(2)] {
            let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
            let before = pres.eft_player.active_count();
            pres.on_events(
                &[CombatEvent::AttackPerformed {
                    attacker: 0,
                    target: 1,
                    protected_by: protector,
                    hit: true,
                    blocked: protector.is_some(),
                    crit: false,
                    damage: 1,
                    reflect_damage: 0,
                }],
                &sim,
                &catalog,
            );
            assert!(pres.actors[&0].lunge.is_some());
            assert_eq!(
                pres.eft_player.active_count(),
                before + usize::from(protector.is_some())
            );
            if protector.is_none() {
                pres.update(0.1, false, &sim);
                assert!(Vec3::sub(&pres.cam_target, &pres.overview_cam_target).norm() < 1e-4);
            }
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn attack_impact_owns_its_number_without_hiding_other_hp_losses() {
        use super::super::catalog::MonsterDefinition;
        use super::super::state::{BattleConfig, Combatant};
        use crate::openpal4::gameplay::GameplayCatalog;

        let data = std::path::PathBuf::from(std::env::var("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let def = MonsterDefinition {
            id: 2,
            model: "101".into(),
            ..Default::default()
        };
        let mut catalog = CombatCatalog::default();
        catalog.monsters.insert(def.id, def.clone());
        let catalog = Rc::new(catalog);
        let sim = BattleSimulation::from_combatants(
            Rc::new(GameplayCatalog::default()),
            catalog.clone(),
            (0..3)
                .map(|slot| Combatant::from_monster(slot as CombatantId, slot, &def, 0.0))
                .collect(),
            BattleConfig {
                camera: Some("missing_test_intro".into()),
                ..Default::default()
            },
        );
        for follow_up in [
            CombatEvent::CounterAttack {
                attacker: 1,
                target: 2,
                damage: 28,
                event_count: 0,
            },
            CombatEvent::JointAttackTriggered {
                leader: 0,
                partner: 1,
                target: 2,
                damage: 28,
            },
        ] {
            let joint = matches!(follow_up, CombatEvent::JointAttackTriggered { .. });
            let mut presentation =
                CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
            presentation.on_events(
                &[
                    CombatEvent::HpChanged {
                        target: 2,
                        delta: -28,
                        new_hp: 72,
                        attack_impact: Some(PhysicalImpact::Direct),
                    },
                    CombatEvent::AttackPerformed {
                        attacker: 1,
                        target: 2,
                        protected_by: None,
                        hit: true,
                        blocked: false,
                        crit: false,
                        damage: 28,
                        reflect_damage: 0,
                    },
                    follow_up,
                    CombatEvent::HpChanged {
                        target: 2,
                        delta: -17,
                        new_hp: 55,
                        attack_impact: None,
                    },
                ],
                &sim,
                &catalog,
            );
            assert!(presentation.actors[&0].lunge.is_none());
            let owner = presentation.actors[&1]
                .lunge
                .as_ref()
                .and_then(|lunge| lunge.amf_owner)
                .unwrap();
            assert_eq!(presentation.pending_hit_cues.len(), 1);
            assert_eq!(
                presentation.pending_hit_cues[0].attack_impact,
                Some(owner.slots)
            );
            let numbers: Vec<_> = presentation
                .pending_hit_cues
                .iter()
                .filter_map(|cue| cue.popup.as_ref().map(|(text, _)| text.as_str()))
                .collect();
            assert_eq!(numbers, ["-28"]);
            let immediate: Vec<_> = presentation
                .popups
                .iter()
                .filter(|popup| popup.target_id == Some(2))
                .map(|popup| popup.text.as_str())
                .collect();
            assert_eq!(immediate, ["-17"]);
            if joint {
                assert!(presentation.joint_attack_hint_timer > 0.0);
                presentation.update(0.1, false, &sim);
                assert!(
                    Vec3::sub(&presentation.cam_target, &presentation.overview_cam_target).norm()
                        < 1e-4
                );
            }
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn default_ground_cameras_hold_their_authored_eye_while_idle() {
        use super::super::state::BattleConfig;
        use crate::openpal4::gameplay::GameplayCatalog;

        let data = std::path::PathBuf::from(std::env::var("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let random = loader.crt_random();
        for (ground, expected_name, expected_state) in [
            (Some("CA9"), "CA9", 1),
            (Some("CA10"), "CA10", 1),
            (Some("CA11"), "CA11", 1),
            (None, "CA11", 0x0029_e2c0),
        ] {
            *random.state() = 1;
            let script = loader.load_effect_script(expected_name).unwrap();
            assert_eq!(script.camera_start, 1.0);
            let eye = script.objects.iter().find_map(|obj| match &obj.kind {
                fileformats::pal4::eft::EftObjectKind::Camera(camera) => Some(camera.position),
                _ => None,
            });
            let [x, y, z] = eye.unwrap();
            let expected = Vec3::new(x, y, z);
            let sim = BattleSimulation::from_combatants(
                Rc::new(GameplayCatalog::default()),
                Rc::new(CombatCatalog::default()),
                Vec::new(),
                BattleConfig {
                    camera: Some("missing_test_intro".into()),
                    ground_camera: ground.map(str::to_owned),
                    ..Default::default()
                },
            );
            let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
            assert_eq!(*random.state(), expected_state);
            for _ in 0..10 {
                pres.update(0.1, false, &sim);
                assert!(pres.eft_player.active_camera.is_some());
                assert!(!pres.eft_player.has_blocking_effect());
                let eye = pres.scene.camera().transform().position();
                assert!(Vec3::sub(&eye, &expected).norm() < 1e-4);
            }
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn preview_clumps_do_not_force_intro_camera_timeout() {
        use super::super::state::{BattleConfig, EncounterAdvantage};
        use crate::openpal4::gameplay::GameplayCatalog;

        let data = std::path::PathBuf::from(std::env::var("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        for (intro, advantage, teardown_tick) in [
            ("CA1", EncounterAdvantage::PlayerSneak, 12),
            ("CA2", EncounterAdvantage::EnemyAmbush, 16),
            ("CA49", EncounterAdvantage::Normal, 37),
        ] {
            let sim = BattleSimulation::from_combatants(
                Rc::new(GameplayCatalog::default()),
                Rc::new(CombatCatalog::default()),
                Vec::new(),
                BattleConfig {
                    camera: Some(intro.into()),
                    ground_camera: Some("CA50".into()),
                    advantage,
                    ..Default::default()
                },
            );
            let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());

            // Quarter-second polls exercise the strict predecessor waits, then
            // the separate teardown and retirement polls after the final StopCamera.
            for tick in 1..=teardown_tick {
                pres.eft_player.update(0.25);
                assert!(pres.eft_player.has_blocking_effect(), "{intro} poll {tick}");
            }
            pres.eft_player.update(0.25);
            assert!(!pres.eft_player.has_blocking_effect(), "{intro}");
            assert_eq!(pres.eft_player.active_count(), 1, "{intro}");
            assert!(pres.eft_player.has_tag("ground_camera"), "{intro}");
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn command_camera_holds_past_its_motion_until_switch_or_close() {
        use super::super::{catalog::MonsterDefinition, state::BattleConfig};

        let data = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let def = MonsterDefinition {
            model: "101".into(),
            ..Default::default()
        };
        let sim = BattleSimulation::from_combatants(
            Rc::new(Default::default()),
            Rc::new(Default::default()),
            (0..4)
                .map(|id| Combatant::from_monster(id, id as usize, &def, 0.0))
                .collect(),
            BattleConfig {
                camera: Some("missing_test_intro".into()),
                ground_camera: Some("CA9".into()),
                ..Default::default()
            },
        );
        let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        pres.scene.load();
        pres.eft_player.update(0.1);
        let ground = pres.eft_player.active_camera.unwrap().eye;
        for id in 0..4 {
            pres.sync_ui_control_camera(Some((id, id as usize)));
            for _ in 0..20 {
                pres.eft_player.update(1.0);
            }
            assert!(pres.eft_player.has_tag("ui_control"), "role {id}");
            assert_eq!(pres.eft_player.active_count(), 2, "role {id}");
            assert!(!pres.eft_player.has_blocking_effect());
            let eye = pres.eft_player.active_camera.unwrap().eye;
            assert!(Vec3::sub(&eye, &ground).norm() > 1.0, "role {id}");
            pres.sync_ui_control_camera(Some((id, id as usize)));
            pres.eft_player.update(0.0);
            let same = pres.eft_player.active_camera.unwrap().eye;
            assert!(Vec3::sub(&same, &eye).norm() < 1e-4, "role {id}");
        }
        pres.sync_ui_control_camera(None);
        pres.eft_player.update(0.0);
        assert_eq!(pres.eft_player.active_count(), 1);
        let restored = pres.eft_player.active_camera.unwrap().eye;
        assert!(Vec3::sub(&restored, &ground).norm() < 1e-4);
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn moving_ground_camera_keeps_running_under_the_intro() {
        use super::super::state::BattleConfig;
        use crate::openpal4::gameplay::GameplayCatalog;

        let data = std::path::PathBuf::from(std::env::var("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let build = |intro: &str| {
            let sim = BattleSimulation::from_combatants(
                Rc::new(GameplayCatalog::default()),
                Rc::new(CombatCatalog::default()),
                Vec::new(),
                BattleConfig {
                    camera: Some(intro.into()),
                    ground_camera: Some("CA50".into()),
                    ..Default::default()
                },
            );
            let pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
            (sim, pres)
        };
        let (ground_sim, mut ground) = build("missing_test_intro");
        let (intro_sim, mut with_intro) = build("CA49");
        let mut intro_was_visible = false;
        for _ in 0..150 {
            ground.update(0.1, false, &ground_sim);
            with_intro.update(0.1, false, &intro_sim);
            intro_was_visible |= Vec3::sub(&ground.cam_pos, &with_intro.cam_pos).norm() > 1.0;
        }
        assert!(intro_was_visible);
        assert!(!ground.is_action_busy());
        assert!(!with_intro.is_action_busy());
        assert!(Vec3::sub(&ground.cam_pos, &ground.overview_cam_pos).norm() > 1.0);
        assert!(Vec3::sub(&ground.cam_pos, &with_intro.cam_pos).norm() < 1e-4);
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn intro_camera_position_tasks_apply_authored_acceleration() {
        use super::super::state::BattleConfig;
        use crate::openpal4::gameplay::GameplayCatalog;

        let data = std::path::PathBuf::from(std::env::var("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let ca4 = [
            (0.0, [-92.0, 27.0, -584.0]),
            (0.5, [-92.0, 27.0, -298.0]),
            (0.5, [-92.0, 27.0, -81.0]),
            (0.5, [-92.0, 27.0, 67.0]),
            (0.5, [-92.0, 27.0, 146.0]),
            (0.5, [-92.0, 27.0, 156.0]),
        ];
        let ca5 = [
            (0.0, [261.0, 46.0, 91.0]),
            (2.5, [-114.0, 46.0, 91.0]),
            (0.5, [-114.0, 46.0, 91.0]),
            (0.5, [-151.5, 46.0, 91.0]),
            (0.25, [-160.875, 46.0, 91.0]),
            (0.5, [-142.125, 46.0, 91.0]),
        ];
        for (intro, samples) in [("CA4", ca4), ("CA5", ca5)] {
            let sim = BattleSimulation::from_combatants(
                Rc::new(GameplayCatalog::default()),
                Rc::new(CombatCatalog::default()),
                Vec::new(),
                BattleConfig {
                    camera: Some(intro.into()),
                    ground_camera: Some("missing_test_ground".into()),
                    ..Default::default()
                },
            );
            let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
            for (dt, [x, y, z]) in samples {
                pres.eft_player.update(dt);
                let expected = Vec3::new(x, y, z);
                let eye = pres.eft_player.active_camera.unwrap().eye;
                assert!(
                    Vec3::sub(&eye, &expected).norm() < 1e-4,
                    "{intro}: {eye:?} != {expected:?}",
                );
            }
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn moving_ground_camera_matches_native_ca50_samples() {
        use super::super::state::BattleConfig;
        use crate::openpal4::gameplay::GameplayCatalog;

        let data = std::path::PathBuf::from(std::env::var("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let sim = BattleSimulation::from_combatants(
            Rc::new(GameplayCatalog::default()),
            Rc::new(CombatCatalog::default()),
            Vec::new(),
            BattleConfig {
                camera: Some("missing_test_intro".into()),
                ground_camera: Some("CA50".into()),
                ..Default::default()
            },
        );
        let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        pres.eft_player.update(0.0);
        let mut previous_tick = 0;
        for (tick, x, y) in [
            (0, -112.0, 27.0),
            (1, -110.588_68, 26.872_42),
            (15, -90.947_44, 25.683_363),
            (60, -29.618_946, 27.726_595),
            (120, 47.642_334, 36.753_7),
            (121, 47.642_334, 36.753_7),
        ] {
            for _ in previous_tick..tick {
                pres.eft_player.update(1.0);
            }
            let eye = pres.eft_player.active_camera.unwrap().eye;
            let expected = Vec3::new(x, y, 361.0);
            assert!(
                Vec3::sub(&eye, &expected).norm() < 0.00005,
                "CA50 at {tick}s: {eye:?} != {expected:?}",
            );
            previous_tick = tick;
        }
        assert!(!pres.eft_player.has_blocking_effect());
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    #[cfg(not(vita))]
    fn alternate_action_models_own_their_equipped_weapon_trails() {
        use super::super::eft_player::{HEF_ACTIVE_PASS, HEF_RETIRED_PASS};
        use super::super::state::BattleConfig;
        use crate::openpal4::gameplay::GameplayCatalog;

        let data = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let vfs = packfs::init_virtual_fs(&data, None);
        let gameplay = GameplayCatalog::load(&vfs).unwrap();
        let loader = original_combat_effect_loader(&data);
        let mut actor = Combatant::from_monster(0, 0, &Default::default(), 0.0);
        actor.side = CombatSide::Player;
        actor.role_slot = Some(0);
        actor.model = "101".into();
        actor.hp = 1;
        actor.equipped_weapon = Some(3505);
        let sim = BattleSimulation::from_combatants(
            Rc::new(gameplay),
            Rc::new(CombatCatalog::default()),
            vec![actor],
            BattleConfig {
                camera: Some("missing_test_intro".into()),
                ground_camera: Some("missing_test_ground".into()),
                ..Default::default()
            },
        );
        let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        pres.scene.load();
        let is_trail_in_pass = |root: &ComRc<IEntity>, pass| {
            root.name().starts_with("eft-quads-")
                && root
                    .get_rendering_component()
                    .and_then(|rendering| rendering.transparent_order(0))
                    .is_some_and(|(draw_pass, _)| draw_pass == pass)
        };
        let trail_count = |scene: &ComRc<IScene>| {
            scene
                .root_entities()
                .iter()
                .filter(|root| is_trail_in_pass(root, HEF_ACTIVE_PASS))
                .count()
        };
        let sword_tip = |model: &ComRc<IEntity>| find_named_child(model, "hook_blade_a").unwrap();
        let visible_trail = |scene: &ComRc<IScene>, pass| {
            scene
                .root_entities()
                .iter()
                .any(|root| is_trail_in_pass(root, pass) && root.visible())
        };
        let publish = |model: &ComRc<IEntity>| {
            model
                .inner::<CoreEntity>()
                .publish_animation_before_scene(0.0);
        };
        let move_model = |model: &ComRc<IEntity>| {
            model
                .transform()
                .borrow_mut()
                .translate(&Vec3::new(15.0, 0.0, 0.0));
            publish(model);
        };
        let base = pres.actors[&0].entity.clone();
        sword_tip(&base);
        let base_trails = trail_count(&pres.scene);
        assert!(base_trails > 0);
        publish(&base);
        pres.eft_player.update(0.0);
        move_model(&base);
        pres.eft_player.update(0.01);
        assert!(
            visible_trail(&pres.scene, HEF_ACTIVE_PASS),
            "base model produces a strip"
        );

        pres.play_actor_clip(0, "T01", Pal4ActorAnimationConfig::PauseOnHold);
        let alternate = pres.actors[&0].active_model().0.clone();
        assert!(!base.visible());
        let alt_tip = sword_tip(&alternate);
        let registered = trail_count(&pres.scene);
        assert!(registered > base_trails);
        publish(&alternate);
        pres.eft_player.update(0.0);
        assert!(
            !visible_trail(&pres.scene, HEF_ACTIVE_PASS),
            "base history did not transfer"
        );
        assert!(
            !visible_trail(&pres.scene, HEF_RETIRED_PASS),
            "base history is destroyed, not retired"
        );
        let initial = alt_tip.world_transform().position();
        move_model(&alternate);
        assert!((alt_tip.world_transform().position().x - initial.x - 15.0).abs() < 0.001);
        pres.eft_player.update(0.01);
        assert!(
            visible_trail(&pres.scene, HEF_ACTIVE_PASS),
            "alternate produces its own strip"
        );

        pres.play_actor_clip(0, "Z01", Pal4ActorAnimationConfig::Looping);
        assert!(base.visible());
        assert!(!alternate.visible());
        pres.eft_player.update(0.0);
        assert!(
            !visible_trail(&pres.scene, HEF_ACTIVE_PASS),
            "alternate history did not transfer"
        );
        assert!(
            !visible_trail(&pres.scene, HEF_RETIRED_PASS),
            "alternate history is destroyed, not retired"
        );
        pres.play_actor_clip(0, "T01", Pal4ActorAnimationConfig::PauseOnHold);
        assert_eq!(
            trail_count(&pres.scene),
            registered,
            "cached alternate reused"
        );
        pres.play_actor_clip(0, "T02", Pal4ActorAnimationConfig::PauseOnHold);
        assert_eq!(
            trail_count(&pres.scene),
            registered,
            "old alternate was retired"
        );
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn combat_rate_reaches_base_and_alternate_skeletons_without_scaling_world_actors() {
        use super::super::{catalog::MonsterDefinition, state::BattleConfig};
        use crate::openpal4::gameplay::GameplayCatalog;
        use radiance::components::mesh::{event::AnimationEvent, skinned_mesh::AnimationState};

        let data = std::path::PathBuf::from(std::env::var("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let def = MonsterDefinition {
            model: "101".into(),
            ..Default::default()
        };
        let mut role = Combatant::from_monster(0, 0, &def, 0.0);
        role.side = CombatSide::Player;
        role.hp = 1;
        let sim = BattleSimulation::from_combatants(
            Rc::new(GameplayCatalog::default()),
            Rc::new(CombatCatalog::default()),
            vec![role],
            BattleConfig {
                camera: Some("missing_test_intro".into()),
                ground_camera: Some("missing_test_ground".into()),
                ..Default::default()
            },
        );
        let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        pres.scene.load();
        let world = loader.load_actor("world", "101", Some("Z01")).unwrap();
        world.load();
        let armature = |entity: &ComRc<IEntity>| {
            entity
                .get_component(IArmatureComponent::uuid())
                .unwrap()
                .query_interface::<IArmatureComponent>()
                .unwrap()
        };
        let base = armature(&pres.actors[&0].entity);
        let world_pose = armature(&world);

        pres.eft_player.time_scale = 0.25;
        pres.update(0.1, false, &sim);
        assert_eq!(base.inner::<ArmatureComponent>().animation_tick(), 0.025);
        pres.scene.update(0.1);
        world.update(0.1);
        assert_eq!(base.inner::<ArmatureComponent>().animation_tick(), 0.025);
        assert_eq!(
            world_pose.inner::<ArmatureComponent>().animation_tick(),
            0.1
        );

        pres.update(0.1, false, &sim);
        // An alternate action can be started by the director after sampling the frame.
        pres.play_actor_clip(0, "T01", Pal4ActorAnimationConfig::PauseOnHold);
        let (name, entity, controller) = pres.actors[&0].alt_model.as_ref().unwrap();
        assert_eq!(name, "101T01");
        let alternate = armature(entity);
        controller.as_ref().unwrap().play_animation(
            loader.load_anm(name, "T01").unwrap(),
            vec![AnimationEvent::new("hold".into(), 0.05)],
            Pal4ActorAnimationConfig::PauseOnHold,
        );

        // Emulate an EFT restoring speed after the director has sampled this frame.
        pres.eft_player.time_scale = 1.0;
        pres.scene.update(0.1);
        assert_eq!(
            alternate.inner::<ArmatureComponent>().animation_tick(),
            0.025
        );
        assert_eq!(
            alternate.inner::<ArmatureComponent>().animation_state(),
            AnimationState::Playing
        );

        pres.update(0.1, false, &sim);
        assert_eq!(
            alternate.inner::<ArmatureComponent>().animation_state(),
            AnimationState::Paused
        );
        pres.scene.update(0.1);
        assert_eq!(
            alternate.inner::<ArmatureComponent>().animation_tick(),
            0.125
        );
        assert_eq!(
            alternate.inner::<ArmatureComponent>().animation_state(),
            AnimationState::Paused
        );
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn physical_attack_impact_follows_its_live_animation_marker() {
        use super::super::{catalog::MonsterDefinition, state::BattleConfig};

        let data = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let def = MonsterDefinition {
            model: "101".into(),
            ..Default::default()
        };
        let sim = BattleSimulation::from_combatants(
            Rc::new(Default::default()),
            Rc::new(Default::default()),
            vec![
                Combatant::from_monster(0, 0, &def, 0.0),
                Combatant::from_monster(1, 1, &def, 0.0),
            ],
            BattleConfig::default(),
        );
        let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        pres.scene.load();
        pres.actors.get_mut(&0).unwrap().ranged_weapon = true;
        pres.on_events(
            &[CombatEvent::AttackPerformed {
                attacker: 0,
                target: 1,
                protected_by: None,
                hit: false,
                blocked: false,
                crit: false,
                damage: 0,
                reflect_damage: 0,
            }],
            &sim,
            &sim.catalog,
        );
        let marker = pres.amf_atk_tick(0, "Z03").unwrap();
        assert!(marker > 0.0);
        let unrelated = pres.allocate_eft_action_id();
        pres.pending_hit_cues.push(PendingHitCue {
            delay_sec: 10.0,
            attack_impact: Some(unrelated),
            ..Default::default()
        });
        let model = pres.actors[&0].entity.clone();
        let publish = |dt| {
            model
                .inner::<CoreEntity>()
                .publish_animation_before_scene(dt)
        };
        publish(marker * 0.5);
        pres.on_events(
            &[CombatEvent::CounterAttack {
                attacker: 0,
                target: 1,
                damage: 0,
                event_count: 0,
            }],
            &sim,
            &sim.catalog,
        );
        assert_eq!(pres.pending_hit_cues.len(), 2);
        assert_eq!(pres.popups.len(), 1);
        pres.popups.clear();
        pres.update(0.0, false, &sim);
        assert!(pres.popups.is_empty());
        publish(marker * 0.6);
        pres.update(0.0, false, &sim);
        assert_eq!(pres.popups.len(), 1);
        assert_eq!(pres.pending_hit_cues.len(), 1);
        assert_eq!(pres.pending_hit_cues[0].attack_impact, Some(unrelated));
        publish(10.0);
        pres.update(0.0, false, &sim);
        assert_eq!(pres.popups.len(), 1);
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn consecutive_melee_strikes_keep_distinct_markers_and_wait_for_their_slots() {
        use super::super::catalog::MonsterDefinition;

        let data = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let def = MonsterDefinition {
            model: "101".into(),
            ..Default::default()
        };
        let mut attacker = Combatant::from_monster(0, 0, &def, 0.0);
        attacker.side = CombatSide::Player;
        let sim = BattleSimulation::from_combatants(
            Rc::new(Default::default()),
            Rc::new(Default::default()),
            vec![attacker, Combatant::from_monster(1, 2, &def, 0.0)],
            Default::default(),
        );
        let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        pres.scene.load();
        let mut events = Vec::new();
        for damage in [12, 23] {
            events.push(CombatEvent::HpChanged {
                target: 1,
                delta: -damage,
                new_hp: 100 - damage,
                attack_impact: Some(PhysicalImpact::Direct),
            });
            events.push(CombatEvent::AttackPerformed {
                attacker: 0,
                target: 1,
                protected_by: None,
                hit: true,
                blocked: false,
                crit: false,
                damage,
                reflect_damage: 0,
            });
        }
        events.extend([
            CombatEvent::CounterAttack {
                attacker: 1,
                target: 0,
                damage: 0,
                event_count: 1,
            },
            CombatEvent::AttackPerformed {
                attacker: 1,
                target: 0,
                protected_by: None,
                hit: false,
                blocked: false,
                crit: false,
                damage: 0,
                reflect_damage: 0,
            },
        ]);
        pres.on_events(&events, &sim, &sim.catalog);
        let first = pres.active_physical_strikes[&0].0.slots;
        let second = pres.queued_physical_strikes[0].owner.slots;
        assert_ne!(first, second);
        assert_eq!(pres.pending_hit_cues.len(), 1);
        assert!((0..30).any(|_| {
            pres.update(0.05, false, &sim);
            pres.actors[&0].lunge.as_ref().unwrap().phase == LungePhase::ActionHold
        }));
        let slot = AmfEftSlot {
            action: first,
            index: 4,
        };
        assert!(pres.dispatch_amf_eft(
            slot,
            AmfEftCue::Play {
                effect_name: "H_TH04.2".into(),
                bind: "hook_ef_pos".into(),
                caster: 0,
                action: None,
            }
        ));
        let model = pres.actors[&0].entity.clone();
        let publish = |dt| {
            model
                .inner::<CoreEntity>()
                .publish_animation_before_scene(dt)
        };
        publish(10.0);
        let lunge = pres.actors.get_mut(&0).unwrap().lunge.as_mut().unwrap();
        lunge.phase_elapsed = lunge.hold_duration;
        let strike_position = lunge.attack_pos;
        pres.update(0.0, false, &sim);
        assert!(pres.popups.iter().any(|popup| popup.text == "-12"));
        assert!(!pres.popups.iter().any(|popup| popup.text == "-23"));
        assert_eq!(pres.active_physical_strikes[&0].0.slots, first);

        pres.dispatch_amf_eft(slot, AmfEftCue::Stop);
        pres.update(0.0, false, &sim);
        assert_eq!(pres.queued_physical_strikes.len(), 1);
        assert!(pres.actors[&1].lunge.is_none());
        assert!(!pres.popups.iter().any(|popup| popup.text == "反击"));
        assert_eq!(pres.active_physical_strikes[&0].0.slots, second);
        let lunge = pres.actors[&0].lunge.as_ref().unwrap();
        assert_eq!(lunge.phase, LungePhase::ActionHold);
        assert!(Vec3::sub(&lunge.attack_pos, &strike_position).norm() < 1e-4);
        assert!(!pres.popups.iter().any(|popup| popup.text == "-23"));

        publish(pres.amf_atk_tick(0, "Z03").unwrap() + 0.01);
        pres.update(0.0, false, &sim);
        assert!(pres.popups.iter().any(|popup| popup.text == "-23"));
        assert!(pres.pending_hit_cues.is_empty());
        assert!(pres.actors[&1].lunge.is_none());
        assert!((0..80).any(|_| {
            pres.update(0.05, false, &sim);
            pres.actors[&1].lunge.is_some()
        }));
        assert!(pres.actors[&0].lunge.is_none());
        assert_eq!(
            pres.popups
                .iter()
                .filter(|popup| popup.text == "反击")
                .count(),
            1
        );
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn live_physical_strike_resolves_both_native_markers_before_follow_ups() {
        use super::super::{
            catalog::MonsterDefinition,
            state::{BattlePhase, CombatCommand},
        };

        let data = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let attacker_def = MonsterDefinition {
            model: "104".into(),
            ..Default::default()
        };
        let mut target_def = MonsterDefinition {
            id: 101,
            model: "101".into(),
            ..Default::default()
        };
        target_def.stats.integers.insert("CA_MAX_HP".into(), 10_000);

        for (group, lethal) in [(false, false), (false, true), (true, true)] {
            let mut catalog = CombatCatalog::default();
            catalog.monsters.insert(target_def.id, target_def.clone());
            let mut attacker = Combatant::from_monster(0, 0, &attacker_def, 0.0);
            attacker.side = CombatSide::Player;
            attacker.hp = 10_000;
            attacker.stats.max_hp = attacker.hp;
            attacker.stats.physical = 50;
            attacker.stats.additional_critical = 100.0;
            attacker.atb_progress = 1.0;
            attacker.physical_atk_target = i32::from(group);
            attacker.pending_extra_attacks = u32::from(!lethal);
            let mut target = Combatant::from_monster(1, 0, &target_def, 0.0);
            target.hp = if lethal { 1 } else { 10_000 };
            target.stats.max_hp = 10_000;
            target.stats.counterpunch_rate = if lethal { 0.0 } else { 1.0 };
            target.stats.additional_hitting = 10.0;
            let mut sim = BattleSimulation::from_combatants(
                Rc::new(Default::default()),
                Rc::new(catalog),
                vec![attacker, target],
                Default::default(),
            );
            if lethal {
                sim.queue_test_reserve_enemy(target_def.id);
            }
            sim.enable_timed_actions();
            sim.phase = BattlePhase::AwaitingPlayerCommand(0);
            let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
            pres.scene.load();
            pres.actors.get_mut(&0).unwrap().ranged_weapon = lethal;
            let started = sim
                .submit_command(0, CombatCommand::Attack { target: 1 })
                .unwrap();
            assert!(matches!(
                started.as_slice(),
                [CombatEvent::PhysicalStrikeStarted {
                    attacker: 0,
                    target: 1,
                    ..
                }]
            ));
            assert_eq!(
                sim.combatant(1).unwrap().hp,
                if lethal { 1 } else { 10_000 }
            );
            assert!(sim.tick(500.0).is_empty());
            pres.on_events(&started, &sim, &sim.catalog);
            let first = pres.timed_physical.as_ref().unwrap().action;
            let mut trace = Vec::new();
            let mut counter_results = 0;
            for _ in 0..200 {
                let (scale, events) = pres.update_live(0.05, false, &mut sim);
                assert!(scale > 0.0);
                let action = pres.timed_physical.as_ref().map(|strike| strike.action);
                for event in events {
                    match event {
                        CombatEvent::AttackPerformed {
                            attacker,
                            target,
                            hit: true,
                            ..
                        } => {
                            trace.push((attacker, target, action));
                        }
                        CombatEvent::CounterAttack { .. } => counter_results += 1,
                        _ => {}
                    }
                }
                if !sim.has_pending_action() {
                    break;
                }
            }
            assert!(!sim.has_pending_action());
            assert_eq!(sim.combatant(0).unwrap().atb_progress, 0.0);
            assert_eq!(trace.first(), Some(&(0, 1, Some(first))));
            if lethal {
                assert_eq!(sim.defeated_monsters.len(), 1);
                assert_eq!(counter_results, 0);
                if group {
                    assert_eq!(trace.as_slice(), [(0, 1, Some(first)), (0, 2, Some(first))]);
                } else {
                    assert_eq!(trace.as_slice(), [(0, 1, Some(first))]);
                }
            } else {
                assert_eq!(trace.len(), 5, "{trace:?}");
                assert_eq!(trace[1], (0, 1, Some(first)));
                assert_eq!(trace[2], trace[3]);
                assert_ne!(trace[2].2, Some(first));
                assert_eq!((trace[4].0, trace[4].1), (1, 0));
                assert_eq!(counter_results, 1);
            }
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn lethal_physical_marker_starts_final_hit_without_reentering_reserve() {
        use super::super::{
            catalog::MonsterDefinition,
            state::{BattlePhase, CombatCommand},
        };

        let data = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let def = MonsterDefinition {
            id: 101,
            model: "101".into(),
            eff_final_hit: "CA43".into(),
            ..Default::default()
        };
        let mut catalog = CombatCatalog::default();
        catalog.monsters.insert(def.id, def.clone());
        let catalog = Rc::new(catalog);
        let mut attacker = Combatant::from_monster(0, 0, &def, 0.0);
        attacker.side = CombatSide::Player;
        attacker.hp = 100;
        attacker.stats.max_hp = 100;
        attacker.stats.physical = 500;
        attacker.stats.additional_hitting = 10.0;
        let mut target = Combatant::from_monster(1, 0, &def, 0.0);
        target.hp = 1;
        let mut sim = BattleSimulation::from_combatants(
            Rc::new(Default::default()),
            catalog.clone(),
            vec![attacker, target],
            Default::default(),
        );
        sim.queue_test_reserve_enemy(def.id);
        sim.phase = BattlePhase::AwaitingPlayerCommand(0);
        let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        pres.scene.load();
        pres.actors.get_mut(&0).unwrap().ranged_weapon = true;

        let events = sim
            .submit_command(0, CombatCommand::Attack { target: 1 })
            .unwrap();
        assert!(sim.combatant(1).is_none());
        assert!(sim.combatant(2).is_some());
        pres.on_events(&events, &sim, &catalog);
        assert!(pres.actors.contains_key(&2));

        let marker = pres.amf_atk_tick(0, "Z03").unwrap();
        let model = pres.actors[&0].entity.clone();
        let publish = |dt| {
            model
                .inner::<CoreEntity>()
                .publish_animation_before_scene(dt)
        };
        publish(marker * 0.5);
        pres.update(0.0, false, &sim);
        assert!(!pres.actors[&1].dead);
        assert!(pres.actors[&1].entity.visible());
        assert!(pres.actors[&1].final_hit.is_none());

        publish(marker * 0.6);
        pres.update(0.0, false, &sim);
        assert!(pres.actors[&1].dead);
        assert!(pres.actors[&1].final_hit.is_some());
        assert!(pres.actors.contains_key(&2));
        assert_eq!(sim.defeated_monsters.len(), 1);
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn lethal_reflect_presents_knockout_or_auto_revive_at_its_marker() {
        use super::super::{
            catalog::MonsterDefinition,
            state::{ActiveStatus, BattlePhase, CombatCommand},
        };

        let data = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let def = MonsterDefinition {
            model: "101".into(),
            ..Default::default()
        };
        let mut attacker = Combatant::from_monster(0, 0, &def, 0.0);
        attacker.side = CombatSide::Player;
        attacker.hp = 1;
        attacker.stats.max_hp = 100;
        attacker.stats.physical = 100;
        attacker.stats.additional_hitting = 10.0;
        attacker.physical_atk_range = 0;
        let mut target = Combatant::from_monster(1, 2, &def, 0.0);
        target.hp = 10_000;
        target.stats.max_hp = target.hp;
        target.stats.react[0] = 0.5;
        target.stats.fend_off = -10.0;
        for auto_revive in [false, true] {
            let mut attacker = attacker.clone();
            if auto_revive {
                attacker.statuses.push(ActiveStatus {
                    skill_id: 7432,
                    mutex_id: 44,
                    kind: StatusKind::StatMod,
                    remaining_turns: 3,
                    stat_deltas: BTreeMap::from([("EAST_44".into(), 1.0)]),
                    ..Default::default()
                });
            }
            let mut sim = BattleSimulation::from_combatants(
                Rc::new(Default::default()),
                Rc::new(Default::default()),
                vec![attacker, target.clone()],
                Default::default(),
            );
            sim.phase = BattlePhase::AwaitingPlayerCommand(0);
            let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
            pres.scene.load();
            let events = sim
                .submit_command(0, CombatCommand::Attack { target: 1 })
                .unwrap();
            assert_eq!(
                sim.combatant(0).unwrap().hp,
                if auto_revive { 100 } else { 0 }
            );
            assert!(sim.combatant(1).unwrap().alive());
            pres.on_events(&events, &sim, &sim.catalog);
            assert!(!pres.actors[&0].dead);
            assert!(pres.popups.is_empty());
            assert!((0..30).any(|_| {
                pres.update(0.05, false, &sim);
                pres.actors[&0].lunge.as_ref().unwrap().phase == LungePhase::ActionHold
            }));
            let marker = pres.amf_atk_tick(0, "Z03").unwrap();
            pres.actors[&0]
                .entity
                .inner::<CoreEntity>()
                .publish_animation_before_scene(marker + 0.01);
            pres.update(0.0, false, &sim);
            assert_eq!(pres.actors[&0].dead, !auto_revive);
            assert_eq!(pres.actors[&0].lunge.is_none(), !auto_revive);
            let source_numbers: Vec<_> = pres
                .popups
                .iter()
                .filter(|p| p.target_id == Some(0))
                .map(|p| p.text.as_str())
                .collect();
            assert_eq!(
                source_numbers,
                if auto_revive {
                    &["-1", "+100"][..]
                } else {
                    &["-1"][..]
                }
            );
            assert_eq!(
                pres.popups
                    .iter()
                    .filter(|p| p.target_id == Some(1))
                    .count(),
                1
            );
            assert!(pres.pending_hit_cues.is_empty());
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn numbered_efts_live_until_their_pending_stop_marker() {
        use super::super::{catalog::MonsterDefinition, state::BattleConfig};

        let data = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let def = MonsterDefinition {
            model: "104".into(),
            ..Default::default()
        };
        let sim = BattleSimulation::from_combatants(
            Rc::new(Default::default()),
            Rc::new(Default::default()),
            vec![Combatant::from_monster(0, 0, &def, 0.0)],
            BattleConfig {
                camera: Some("missing_test_intro".into()),
                ground_camera: Some("missing_test_ground".into()),
                ..Default::default()
            },
        );
        for interrupted in [false, true] {
            let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
            pres.scene.load();
            let owner = pres.amf_eft_owner(None);
            let tag = AmfEftSlot {
                action: owner.slots,
                index: 1,
            }
            .tag();
            pres.play_actor_clip_with_efts(
                0,
                "T01",
                Pal4ActorAnimationConfig::OneTime,
                Some(owner),
            );
            for _ in 0..10 {
                pres.update(0.1, false, &sim);
            }
            assert!(pres.eft_player.tag_age(&tag).unwrap() > 0.5);
            if interrupted {
                pres.play_actor_clip(0, "J01", Pal4ActorAnimationConfig::OneTime);
                assert!(
                    pres.eft_player.has_tag(&tag),
                    "clip replacement is not a stop"
                );
                pres.update(0.0, false, &sim);
            } else {
                for _ in 0..8 {
                    pres.update(0.1, false, &sim);
                    assert!(pres.eft_player.has_tag(&tag));
                }
                let roots = pres.eft_player.active_count();
                pres.update(0.1, false, &sim);
                assert_eq!(
                    pres.eft_player.active_count(),
                    roots,
                    "stop retains its drain"
                );
                let slot = AmfEftSlot {
                    action: owner.slots,
                    index: 4,
                };
                pres.actors[&0]
                    .entity
                    .inner::<CoreEntity>()
                    .publish_animation_before_scene(10.0);
                pres.update(0.0, false, &sim);
                for index in 0..5 {
                    pres.dispatch_amf_eft(AmfEftSlot { index, ..slot }, AmfEftCue::Stop);
                }
                assert!(pres.dispatch_amf_eft(
                    slot,
                    AmfEftCue::Play {
                        effect_name: "H_TH04.2".into(),
                        bind: "hook_ef_pos".into(),
                        caster: 0,
                        action: None,
                    }
                ));
                let actor = pres.actors.get_mut(&0).unwrap();
                assert!(!actor.amf_animation_playing());
                actor.action_recover_timer = f32::EPSILON;
                pres.update(0.001, false, &sim);
                assert_eq!(pres.actors[&0].last_clip, "T01");
                pres.dispatch_amf_eft(slot, AmfEftCue::Stop);
                pres.update(0.001, false, &sim);
                assert_eq!(pres.actors[&0].last_clip, "Z01");
            }
            assert!(!pres.eft_player.has_tag(&tag));
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn numbered_efts_use_authored_action_clip_descriptors_and_independent_slots() {
        use super::super::{catalog::MonsterDefinition, state::BattleConfig};
        use crate::openpal4::gameplay::GameplayCatalog;

        let data = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let def = MonsterDefinition {
            model: "104".into(),
            ..Default::default()
        };
        let sim = BattleSimulation::from_combatants(
            Rc::new(GameplayCatalog::default()),
            Rc::new(CombatCatalog::default()),
            vec![
                Combatant::from_monster(0, 0, &def, 0.0),
                Combatant::from_monster(1, 2, &def, 0.0),
            ],
            BattleConfig {
                camera: Some("missing_test_intro".into()),
                ground_camera: Some("missing_test_ground".into()),
                ..Default::default()
            },
        );
        let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        pres.scene.load();
        let owner = pres.amf_eft_owner(None);
        let action = owner.slots;
        let owner = Some(owner);
        pres.play_actor_clip_with_efts(0, "J01", Pal4ActorAnimationConfig::OneTime, owner);
        pres.update(0.1, false, &sim);
        assert_eq!(pres.eft_player.active_count(), 0);

        pres.play_actor_clip_with_efts(0, "T02", Pal4ActorAnimationConfig::OneTime, owner);
        let first_slot = AmfEftSlot { action, index: 1 };
        let second_slot = AmfEftSlot { action, index: 2 };
        let first_tag = first_slot.tag();
        let second_tag = second_slot.tag();
        assert_eq!(pres.eft_player.active_count(), 0);
        pres.update(0.0, false, &sim);
        assert!(pres.eft_player.has_tag(&second_tag));
        assert!(!pres.eft_player.has_tag(&first_tag));

        // Replace T02 before its slot-one start; the old clip has no callbacks left.
        pres.play_actor_clip(0, "J01", Pal4ActorAnimationConfig::OneTime);
        for _ in 0..3 {
            pres.update(0.1, false, &sim);
        }
        assert!(!pres.eft_player.has_tag(&first_tag));
        pres.dispatch_amf_eft(second_slot, AmfEftCue::Stop);

        pres.play_actor_clip_with_efts(0, "T04", Pal4ActorAnimationConfig::OneTime, owner);
        assert!(!pres.eft_player.has_tag(&first_tag));
        assert!(!pres.eft_player.has_tag(&second_tag));
        pres.update(0.0, false, &sim);
        assert!(pres.eft_player.has_tag(&first_tag));
        assert!(pres.eft_player.has_tag(&second_tag));

        assert!(!pres.dispatch_amf_eft(
            first_slot,
            AmfEftCue::Play {
                effect_name: "missing_test_attachment".into(),
                bind: String::new(),
                caster: 0,
                action: Some(action),
            }
        ));
        assert!(pres.eft_player.has_tag(&first_tag));

        pres.dispatch_amf_eft(first_slot, AmfEftCue::Stop);
        assert!(!pres.eft_player.has_tag(&first_tag));
        assert!(pres.eft_player.has_tag(&second_tag));
        assert!(pres.eft_player.has_blocking_effect());
        pres.dispatch_amf_eft(second_slot, AmfEftCue::Stop);
        assert!(!pres.eft_player.has_blocking_effect());

        pres.actors[&0]
            .entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(10.0, 20.0, 30.0));
        assert!(pres.dispatch_amf_eft(
            first_slot,
            AmfEftCue::Play {
                effect_name: "H_TH04.2".into(),
                bind: "missing_test_socket".into(),
                caster: 0,
                action: Some(action),
            }
        ));
        let frame = pres.eft_player.tag_root_frame(&first_tag).unwrap();
        assert_eq!([frame[0][3], frame[1][3], frame[2][3]], [0.0, 1.0, 1.0]);
        assert!((frame[2][1] - 1.0).abs() < 1e-5);

        let stop_owner = pres.amf_eft_owner(None);
        pres.play_actor_clip_with_efts(
            0,
            "T02",
            Pal4ActorAnimationConfig::OneTime,
            Some(stop_owner),
        );
        let actor = &pres.actors[&0];
        let playback = actor.amf_efts.as_ref().unwrap();
        let publish = |dt| {
            actor
                .entity
                .inner::<CoreEntity>()
                .publish_animation_before_scene(dt)
        };
        publish(1.1);
        let cues = playback.drain(0);
        assert_eq!(
            cues.iter()
                .filter_map(|cue| match cue {
                    AmfEftEvent::Slot(slot, AmfEftCue::Play { .. }) => Some(slot.index),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            [2, 1, 3]
        );
        publish(0.1);
        assert!(
            matches!(playback.drain(0).as_slice(), [AmfEftEvent::Slot(slot, AmfEftCue::Stop)] if slot.index == 1)
        );

        let actor = pres.actors.get_mut(&0).unwrap();
        actor.model_name = "101".into();
        actor.side = CombatSide::Player;
        let alternate_owner = pres.amf_eft_owner(None);
        let alternate_tag = AmfEftSlot {
            action: alternate_owner.slots,
            index: 1,
        }
        .tag();
        let travel = pres.trigger_lunge(0, 1, "T01", Some(alternate_owner));
        assert!(travel > 0.0);
        pres.update(travel.min(0.1) * 0.5, false, &sim);
        assert!(pres.actors[&0].alt_model.is_none());
        assert!(!pres.eft_player.has_tag(&alternate_tag));
        for _ in 0..(travel / 0.1).ceil() as usize {
            pres.update(0.1, false, &sim);
        }
        assert!(pres.actors[&0].alt_model.as_ref().unwrap().1.visible());
        assert!(
            Vec3::sub(
                &pres.actors[&0]
                    .alt_model
                    .as_ref()
                    .unwrap()
                    .1
                    .transform()
                    .borrow()
                    .position(),
                &pres.actors[&0].lunge.as_ref().unwrap().attack_pos,
            )
            .norm()
                < 1e-4
        );
        for _ in 0..15 {
            pres.update(0.1, false, &sim);
            if pres.eft_player.has_tag(&alternate_tag) {
                break;
            }
        }
        assert!(pres.eft_player.has_tag(&alternate_tag));
        let lunge = pres.actors.get_mut(&0).unwrap().lunge.as_mut().unwrap();
        lunge.phase_elapsed = lunge.hold_duration;
        pres.play_actor_clip(0, "Z01", Pal4ActorAnimationConfig::Looping);
        pres.update(0.0, false, &sim);
        assert_eq!(
            pres.actors[&0].lunge.as_ref().unwrap().phase,
            LungePhase::ActionHold,
            "a replaced clip cannot release an occupied action slot"
        );
        let unrelated = AmfEftSlot {
            action: pres.amf_eft_owner(None).slots,
            index: 1,
        };
        assert!(pres.dispatch_amf_eft(
            unrelated,
            AmfEftCue::Play {
                effect_name: "H_TH04.2".into(),
                bind: "hook_ef_pos".into(),
                caster: 0,
                action: None,
            }
        ));
        let roots = pres.eft_player.active_count();
        pres.eft_player.drain_tag(&alternate_tag);
        assert_eq!(pres.eft_player.active_count(), roots);
        pres.update(0.0, false, &sim);
        assert_eq!(
            pres.actors[&0].lunge.as_ref().unwrap().phase,
            LungePhase::RunBack,
            "a detached tail or another action's slot cannot hold run-back"
        );
        assert!(pres.eft_player.has_tag(&unrelated.tag()));
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn live_cast_resolves_each_authored_impact_and_charges_once() {
        use super::super::{
            catalog::{CombatMagicMeta, CombatStuntMeta, MonsterDefinition},
            skills::ESTT_USE,
            state::{BattleOutcome, BattlePhase, CombatCommand},
        };
        use crate::openpal4::gameplay::{
            GameplayCatalog, MagicDefinition, SkillDefinition, StuntDefinition,
        };

        let data = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let def = MonsterDefinition {
            id: 101,
            model: "101".into(),
            eff_final_hit: "CA45".into(),
            ..Default::default()
        };
        for (stunt, area, effect, clip, enemy_hp, interrupt, expected_hits) in [
            (false, true, "H_XS005", "Z07", 100, false, 4),
            (true, false, "H_XS005", "Z07", 100, false, 4),
            (
                false,
                false,
                "missing_timed_cast_effect",
                "Z07",
                100,
                false,
                1,
            ),
            (
                true,
                false,
                "H_XS005",
                "missing_timed_cast_clip",
                100,
                false,
                1,
            ),
            (false, false, "H_XS005", "Z07", 100, true, 0),
            (false, false, "H_XS005", "Z07", 10, false, 1),
        ] {
            let lethal = enemy_hp == 10;
            let action_target = if area {
                CombatTarget::AllEnemies
            } else {
                CombatTarget::Single(1)
            };
            let target_kind = if area { 4 } else { 2 };
            let bind = if area { "hook_area" } else { "hook_ef_pos" };
            let mut gameplay = GameplayCatalog::default();
            gameplay.skills.insert(
                1,
                SkillDefinition {
                    kind: 0,
                    trigger: ESTT_USE,
                    duration: 0,
                    function: 9118,
                    parameters: [1.0, 0.0, 0.0, 2.0, -10.0, 0.0, 0.0, 0.0, 0.0],
                    attached: 0,
                    mutex: 0,
                    status: 0,
                },
            );
            gameplay.magics.insert(
                1,
                MagicDefinition {
                    id: 1,
                    name: String::new(),
                    description: String::new(),
                    prop: String::new(),
                    element: 1,
                    need_total_used_point: 0,
                    need_point: 0,
                    parent_magic: 0,
                    attached_skill: 1,
                    consumed_mp: 5,
                    target: target_kind,
                    ai_cmd_type: 0,
                },
            );
            gameplay.stunts.insert(
                1,
                StuntDefinition {
                    id: 1,
                    name: String::new(),
                    description: String::new(),
                    prop: String::new(),
                    level_limits: [0; 4],
                    consumed_rage: 6,
                    ai_cmd_type: 0,
                    target: target_kind,
                },
            );
            let mut catalog = CombatCatalog::default();
            catalog.monsters.insert(def.id, def.clone());
            catalog.magic_meta.insert(
                1,
                CombatMagicMeta {
                    hit_extra: 10.0,
                    animation: clip.into(),
                    target_ef: effect.into(),
                    target_bind: bind.into(),
                    ..Default::default()
                },
            );
            catalog.stunt_meta.insert(
                1,
                CombatStuntMeta {
                    attached_skill: 1,
                    animation: clip.into(),
                    target_ef: effect.into(),
                    target_bind: bind.into(),
                    ..Default::default()
                },
            );
            let mut actors: Vec<_> = (0..=if lethal { 1 } else { 2 })
                .map(|id| {
                    let mut actor = Combatant::from_monster(id, id as usize, &def, 0.0);
                    actor.hp = if id == 1 { enemy_hp } else { 100 };
                    actor.stats.max_hp = 100;
                    actor
                })
                .collect();
            actors[0].side = CombatSide::Player;
            actors[0].stats.max_mp = 20;
            actors[0].mp = 20;
            actors[0].rage = 20;
            actors[0].atb_progress = 1.0;
            let mut sim = BattleSimulation::from_combatants(
                Rc::new(gameplay),
                Rc::new(catalog),
                actors,
                Default::default(),
            );
            sim.enable_timed_actions();
            sim.phase = BattlePhase::AwaitingPlayerCommand(0);
            let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
            pres.scene.load();
            let command = if stunt {
                CombatCommand::Stunt {
                    stunt_id: 1,
                    target: action_target,
                }
            } else {
                CombatCommand::Magic {
                    magic_id: 1,
                    target: action_target,
                }
            };
            let started = sim.submit_command(0, command).unwrap();
            pres.on_events(&started, &sim, &sim.catalog);
            assert_eq!(sim.combatant(1).unwrap().hp, enemy_hp);
            assert_eq!(sim.pending_cast_caster(), Some(0));
            assert!(sim.tick(500.0).is_empty());
            let (mp, rage) = if stunt { (20, 14) } else { (15, 20) };
            let caster = sim.combatant(0).unwrap();
            assert_eq!((caster.mp, caster.rage), (mp, rage));
            assert_eq!(caster.atb_progress, 1.0);
            let action = pres.timed_cast.as_ref().unwrap().action;
            if interrupt {
                pres.play_actor_clip(0, "Z01", Pal4ActorAnimationConfig::Looping);
            }
            let mut hits = Vec::new();
            let mut outcomes = Vec::new();
            for _ in 0..200 {
                let (_, events) = pres.update_live(0.05, false, &mut sim);
                for event in events {
                    match event {
                        CombatEvent::HpChanged {
                            target: 1,
                            delta: -10,
                            new_hp,
                            ..
                        } => {
                            hits.push(new_hp);
                            if lethal {
                                assert!(pres.actors[&1].final_hit.is_some());
                            }
                        }
                        CombatEvent::BattleEnded { outcome } => outcomes.push(outcome),
                        _ => {}
                    }
                }
                if sim.pending_cast_caster().is_none() {
                    break;
                }
            }
            assert_eq!(
                hits,
                (1..=expected_hits)
                    .map(|n| enemy_hp - 10 * n)
                    .collect::<Vec<_>>(),
                "stunt={stunt} {effect} {clip}"
            );
            if lethal {
                assert_eq!(outcomes, vec![BattleOutcome::Victory]);
                assert!(matches!(
                    sim.phase,
                    BattlePhase::Ended(BattleOutcome::Victory)
                ));
            } else {
                assert!(outcomes.is_empty());
                assert_eq!(
                    sim.combatant(2).unwrap().hp,
                    if area { 100 - 10 * expected_hits } else { 100 }
                );
                assert_eq!(sim.bout_count, 2);
            }
            assert_eq!(sim.pending_cast_caster(), None);
            let caster = sim.combatant(0).unwrap();
            assert_eq!((caster.mp, caster.rage), (mp, rage));
            assert_eq!(caster.atb_progress, 0.0);
            let hp = sim.combatant(1).unwrap().hp;
            pres.eft_player
                .pending_notifications
                .push(EftNotification::Message(
                    "ATK".into(),
                    Some(EftActionOwner::Cast(action, Some(1))),
                ));
            assert!(pres.update_live(0.0, false, &mut sim).1.is_empty());
            assert_eq!(sim.combatant(1).unwrap().hp, hp);
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn item_consumption_follows_the_owned_support_marker() {
        use super::super::{
            catalog::MonsterDefinition,
            skills::ESTT_USE,
            state::{BattlePhase, CombatCommand},
        };
        use crate::openpal4::gameplay::{GameplayCatalog, PropertyDefinition, SkillDefinition};

        let data = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let def = MonsterDefinition {
            model: "101".into(),
            ..Default::default()
        };
        let mut gameplay = GameplayCatalog::default();
        gameplay.properties.insert(
            1,
            PropertyDefinition {
                id: 1,
                name: "Support item".into(),
                description: String::new(),
                detail: String::new(),
                category: 0,
                ai_cmd_type: 1,
                target: 1,
                model: String::new(),
                texture: String::new(),
                usable_by: [true; 4],
                usable_in_menu: true,
                droppable: true,
                price: 0,
                skill_id: 1,
            },
        );
        gameplay.skills.insert(
            1,
            SkillDefinition {
                kind: 0,
                trigger: ESTT_USE,
                duration: 0,
                function: 9118,
                parameters: [1.0, 0.0, 0.0, 2.0, 15.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );
        let gameplay = Rc::new(gameplay);
        let markerless_loader = markerless_item_loader(&data, "Z08");
        for (timed, interrupted, markerless) in [
            (false, false, false),
            (true, false, false),
            (true, true, false),
            (true, false, true),
        ] {
            let mut player = Combatant::from_monster(0, 0, &def, 0.0);
            player.side = CombatSide::Player;
            player.hp = 50;
            player.stats.max_hp = 100;
            player.atb_progress = 1.0;
            let enemy = Combatant::from_monster(1, 0, &def, 0.0);
            let mut sim = BattleSimulation::from_combatants(
                gameplay.clone(),
                Rc::new(Default::default()),
                vec![player, enemy],
                Default::default(),
            );
            if timed {
                sim.enable_timed_actions();
            }
            sim.phase = BattlePhase::AwaitingPlayerCommand(0);
            let started = sim
                .submit_command(
                    0,
                    CombatCommand::Item {
                        item_id: 1,
                        target: CombatTarget::SelfOnly,
                    },
                )
                .unwrap();
            if !timed {
                assert_eq!(sim.combatant(0).unwrap().hp, 65);
                assert_eq!(sim.live_item_count(2, 1), 1);
                continue;
            }
            assert!(matches!(
                started.as_slice(),
                [CombatEvent::ItemStarted {
                    actor: 0,
                    item_id: 1,
                    ..
                }]
            ));
            assert_eq!(sim.combatant(0).unwrap().hp, 50);
            assert_eq!(sim.live_item_count(2, 1), 2);
            let loader = if markerless {
                &markerless_loader
            } else {
                &loader
            };
            let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
            pres.scene.load();
            pres.on_events(&started, &sim, &sim.catalog);
            let marker = pres.amf_atk_tick(0, "Z08");
            if markerless {
                assert!(marker.is_none());
            } else {
                assert!(marker.is_some_and(|marker| (marker - 0.551724).abs() < 1e-5));
            }
            assert!(pres.update_live(0.05, false, &mut sim).1.is_empty());
            if interrupted {
                pres.play_actor_clip(0, "Z01", Pal4ActorAnimationConfig::Looping);
            }
            let mut consumed = 0;
            for _ in 0..80 {
                let (_, events) = pres.update_live(0.05, false, &mut sim);
                consumed += events
                    .iter()
                    .filter(|event| {
                        matches!(
                            event,
                            CombatEvent::ItemUsed {
                                actor: 0,
                                item_id: 1
                            }
                        )
                    })
                    .count();
                if !sim.has_pending_action() {
                    break;
                }
            }
            assert!(!sim.has_pending_action());
            let expect_consumed = !interrupted && !markerless;
            assert_eq!(consumed, usize::from(expect_consumed));
            assert_eq!(
                sim.combatant(0).unwrap().hp,
                if expect_consumed { 65 } else { 50 }
            );
            assert_eq!(
                sim.live_item_count(2, 1),
                if expect_consumed { 1 } else { 2 }
            );
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn stock_recovery_item_plays_the_chained_ef1_on_its_target() {
        use super::super::{
            catalog::MonsterDefinition,
            state::{BattlePhase, CombatCommand},
        };
        use crate::openpal4::gameplay::GameplayCatalog;

        let data = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let vfs = MiniFs::new(false).mount(
            "/gamedata/database",
            packfs::cpk::CpkFs::new(data.join("gamedata/database.cpk")).unwrap(),
        );
        let gameplay = Rc::new(GameplayCatalog::load(&vfs).unwrap());
        let catalog = Rc::new(CombatCatalog::load(&vfs).unwrap());
        let def = MonsterDefinition {
            model: "101".into(),
            ..Default::default()
        };
        let mut caster = Combatant::from_monster(0, 0, &def, 0.0);
        caster.side = CombatSide::Player;
        caster.atb_progress = 1.0;
        let mut target = Combatant::from_monster(1, 1, &def, 0.0);
        target.side = CombatSide::Player;
        target.stats.max_hp = 100;
        target.hp = 50;
        let enemy = Combatant::from_monster(2, 0, &def, 0.0);
        let mut sim = BattleSimulation::from_combatants(
            gameplay,
            catalog,
            vec![caster, target, enemy],
            Default::default(),
        );
        sim.enable_timed_actions();
        sim.phase = BattlePhase::AwaitingPlayerCommand(0);
        let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        pres.scene.load();
        pres.eft_player.release_group();
        let started = sim
            .submit_command(
                0,
                CombatCommand::Item {
                    item_id: 3000,
                    target: CombatTarget::Single(1),
                },
            )
            .unwrap();
        pres.on_events(&started, &sim, &sim.catalog);
        pres.update_live(0.25, false, &mut sim);
        assert!(pres.eft_player.effect_root_frame("TX2").is_none());
        assert_eq!(sim.combatant(1).unwrap().hp, 50);

        let impact = (0..20)
            .find_map(|_| {
                let (_, events) = pres.update_live(0.05, false, &mut sim);
                events
                    .iter()
                    .any(|event| matches!(event, CombatEvent::ItemUsed { item_id: 3000, .. }))
                    .then_some(events)
            })
            .expect("Z08 impact");
        assert!(
            !impact
                .iter()
                .any(|event| matches!(event, CombatEvent::ItemTargetEffect { .. }))
        );
        assert!(pres.eft_player.effect_root_frame("EFF14").is_none());
        let recovery = impact
            .iter()
            .position(|event| matches!(event, CombatEvent::HpChanged { target: 1, delta, .. } if *delta > 0))
            .expect("stock item HP recovery");
        let effect = impact
            .iter()
            .position(|event| {
                matches!(
                    event,
                    CombatEvent::SkillTargetEffect {
                        target: 1,
                        skill_id: 17062
                    }
                )
            })
            .expect("attached skill visual");
        assert!(recovery < effect);
        let frame = pres.eft_player.effect_root_frame("TX2").unwrap();
        let target_pos = pres.actors[&1].entity.transform().borrow().position();
        let caster_pos = pres.actors[&0].entity.transform().borrow().position();
        assert_ne!([target_pos.x, target_pos.z], [caster_pos.x, caster_pos.z]);
        assert_eq!(
            [frame[0][3], frame[1][3], frame[2][3]],
            [target_pos.x, 2.0, target_pos.z]
        );
        assert!(!pres.eft_player.has_blocking_effect());

        for skill_id in [17101, 17102] {
            pres.on_events(
                &[CombatEvent::SkillTargetEffect {
                    target: 1,
                    skill_id,
                }],
                &sim,
                &sim.catalog,
            );
        }
        for _ in 0..200 {
            pres.eft_player.update(0.1);
        }
        assert!(pres.eft_player.effect_root_frame("TX2").is_none());
        assert!(pres.eft_player.effect_root_frame("H_113").is_some());
        assert!(pres.eft_player.effect_root_frame("H_193").is_some());
        pres.eft_player.release_group();
        assert_eq!(pres.eft_player.active_count(), 0);
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn stock_offensive_item_keeps_the_ef1_target_after_reserve_promotion() {
        use super::super::{
            catalog::MonsterDefinition,
            state::{BattlePhase, CombatCommand},
        };
        use crate::openpal4::gameplay::GameplayCatalog;

        let data = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let vfs = MiniFs::new(false).mount(
            "/gamedata/database",
            packfs::cpk::CpkFs::new(data.join("gamedata/database.cpk")).unwrap(),
        );
        let gameplay = Rc::new(GameplayCatalog::load(&vfs).unwrap());
        let mut catalog = CombatCatalog::load(&vfs).unwrap();
        let def = MonsterDefinition {
            id: 101,
            model: "101".into(),
            ..Default::default()
        };
        catalog.monsters.insert(def.id, def.clone());
        let mut caster = Combatant::from_monster(0, 0, &def, 0.0);
        caster.side = CombatSide::Player;
        caster.atb_progress = 1.0;
        let mut target = Combatant::from_monster(1, 0, &def, 0.0);
        target.hp = 1;
        let mut sim = BattleSimulation::from_combatants(
            gameplay,
            Rc::new(catalog),
            vec![caster, target],
            Default::default(),
        );
        sim.queue_test_reserve_enemy(def.id);
        sim.enable_timed_actions();
        sim.phase = BattlePhase::AwaitingPlayerCommand(0);
        let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        pres.scene.load();
        let outgoing = Vec3::new(27.0, 18.0, -93.0);
        pres.actors[&1]
            .entity
            .transform()
            .borrow_mut()
            .set_position(&outgoing);
        sim.submit_command(
            0,
            CombatCommand::Item {
                item_id: 3087,
                target: CombatTarget::AllEnemies,
            },
        )
        .unwrap();
        let events = sim.apply_timed_item_impact(0);
        assert!(sim.combatant(1).is_none(), "{events:?}");
        assert!(sim.combatant(2).unwrap().alive());
        let order: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                CombatEvent::ReserveEnemyEntered { replaced_id: 1, .. } => Some("reserve"),
                CombatEvent::SkillTargetEffect {
                    target: 1,
                    skill_id: 17078,
                } => Some("EF1"),
                CombatEvent::ItemTargetEffect { target: 1, .. } => Some("EFF14"),
                _ => None,
            })
            .collect();
        assert_eq!(order, ["reserve", "EF1", "EFF14"]);
        pres.on_events(&events, &sim, &sim.catalog);
        let frame = pres.eft_player.effect_root_frame("H_482_X01.2").unwrap();
        assert_eq!(
            [frame[0][3], frame[1][3], frame[2][3]],
            [outgoing.x, 2.0, outgoing.z]
        );
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn offensive_items_wait_for_their_clock_then_the_exact_target_effect() {
        use super::super::{
            catalog::{CombatPropertyVfx, MonsterDefinition},
            skills::ESTT_USE,
            state::{BattlePhase, CombatCommand},
        };
        use crate::openpal4::gameplay::{GameplayCatalog, SkillDefinition};
        let data = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let vfs = MiniFs::new(false).mount(
            "/gamedata/database",
            packfs::cpk::CpkFs::new(data.join("gamedata/database.cpk")).unwrap(),
        );
        let mut gameplay = GameplayCatalog::load(&vfs).unwrap();
        let catalog = CombatCatalog::load(&vfs).unwrap();
        let item = gameplay
            .properties
            .values()
            .find(|item| {
                item.target == 2
                    && catalog.property_vfx[&item.id].atk_type == 0
                    && !item.texture.is_empty()
                    && !item.model.is_empty()
            })
            .expect("shipped single-target thrown item with a skinned model")
            .id;
        let skill = gameplay.properties[&item].skill_id;
        gameplay.skills.insert(
            skill,
            SkillDefinition {
                kind: 0,
                trigger: ESTT_USE,
                duration: 0,
                function: 9118,
                parameters: [1.0, 0.0, 0.0, 2.0, -15.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );
        let gameplay = Rc::new(gameplay);
        let def = MonsterDefinition {
            model: "101".into(),
            ..Default::default()
        };
        let markerless_loader = markerless_item_loader(&data, "Z09");
        for (thrown, interrupted, group, markerless) in [
            (false, false, false, false),
            (false, false, true, false),
            (true, false, false, false),
            (true, false, true, false),
            (true, true, false, false),
            (false, false, false, true),
            (true, false, false, true),
        ] {
            let mut player = Combatant::from_monster(0, 0, &def, 0.0);
            player.side = CombatSide::Player;
            if thrown && group {
                player.slot = 2;
            }
            let mut enemy = Combatant::from_monster(1, 0, &def, 0.0);
            enemy.hp = 50;
            enemy.stats.max_hp = 100;
            let mut combatants = vec![player, enemy];
            let gameplay = if group {
                let mut group_gameplay = GameplayCatalog::default();
                let mut property = gameplay.properties[&item].clone();
                property.target = 4;
                group_gameplay.properties.insert(item, property);
                group_gameplay
                    .skills
                    .insert(skill, gameplay.skills[&skill].clone());
                let mut second = Combatant::from_monster(2, 1, &def, 0.0);
                second.hp = 50;
                second.stats.max_hp = 100;
                combatants.push(second);
                Rc::new(group_gameplay)
            } else {
                gameplay.clone()
            };
            let mut catalog = CombatCatalog::default();
            catalog.property_vfx.insert(
                item,
                CombatPropertyVfx {
                    atk_type: i32::from(!thrown),
                    atk_delay: 0.125,
                    ..Default::default()
                },
            );
            let mut sim = BattleSimulation::from_combatants(
                gameplay,
                Rc::new(catalog),
                combatants,
                Default::default(),
            );
            sim.enable_timed_actions();
            sim.phase = BattlePhase::AwaitingPlayerCommand(0);
            let loader = if markerless {
                &markerless_loader
            } else {
                &loader
            };
            let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
            pres.scene.load();
            let base_y = if thrown && !group { 25.0 } else { 0.0 };
            let source = Vec3::new(0.0, base_y, 75.0);
            let destination = Vec3::new(0.0, base_y, -75.0);
            pres.eft_player.release_group();
            pres.actors[&0]
                .entity
                .transform()
                .borrow_mut()
                .set_position(&source);
            pres.actors[&1]
                .entity
                .transform()
                .borrow_mut()
                .set_position(&destination);
            let start = sim
                .submit_command(
                    0,
                    CombatCommand::Item {
                        item_id: item,
                        target: if group {
                            CombatTarget::AllEnemies
                        } else {
                            CombatTarget::Single(1)
                        },
                    },
                )
                .unwrap();
            pres.on_events(&start, &sim, &sim.catalog);
            let transform = pres.actors[&0].entity.transform();
            let aimed_frame = *transform.borrow().matrix();
            let expected = if group { MONSTER_SLOTS[1] } else { destination };
            let yaw = offensive_item_yaw_degrees(Vec3::sub(&expected, &source))
                .unwrap()
                .to_radians();
            let expected = Vec3::new(yaw.sin(), 0.0, yaw.cos());
            let forward = Vec3::new(aimed_frame[0][2], aimed_frame[1][2], aimed_frame[2][2]);
            assert!(Vec3::sub(&forward, &expected).norm() < 1e-5);
            assert!(pres.update_live(0.0625, false, &mut sim).1.is_empty());
            assert!(pres.update_live(0.0625, false, &mut sim).1.is_empty());
            assert_eq!(sim.combatant(1).unwrap().hp, 50);
            assert_eq!(sim.live_item_count(2, item), 2);
            if interrupted || markerless {
                assert_eq!(pres.amf_atk_tick(0, "Z09").is_none(), markerless);
                if interrupted {
                    pres.play_actor_clip(0, "Z01", Pal4ActorAnimationConfig::Looping);
                }
                for _ in 0..80 {
                    assert!(pres.update_live(0.0625, false, &mut sim).1.is_empty());
                    if !sim.has_pending_action() {
                        break;
                    }
                }
                assert!(!sim.has_pending_action());
                assert_eq!(sim.live_item_count(2, item), 2);
                assert_eq!(sim.combatant(1).unwrap().hp, 50);
                for effect in ["EFF13", "EFF14", "EFF15"] {
                    assert!(pres.eft_player.effect_root_frame(effect).is_none());
                }
                continue;
            }
            let throw_frame = if thrown && !group {
                let mut pitched_frame = Transform::new();
                pitched_frame
                    .rotate_axis_angle_local(&Vec3::EAST, 0.3)
                    .set_position(&source);
                transform.borrow_mut().set_matrix(*pitched_frame.matrix());
                *pitched_frame.matrix()
            } else {
                aimed_frame
            };
            if thrown && group {
                let target = pres.actors.get_mut(&1).unwrap();
                let alternate = CoreEntity::create("throw-target alternate".into(), true);
                alternate
                    .transform()
                    .borrow_mut()
                    .set_position(&destination);
                target.entity.set_visible(false);
                target
                    .entity
                    .transform()
                    .borrow_mut()
                    .set_position(&Vec3::new(
                        destination.x + 120.0,
                        destination.y + 21.0,
                        destination.z,
                    ));
                target.alt_model = Some(("alternate".into(), alternate, None));
            }
            let marker = pres.amf_atk_tick(0, "Z09").unwrap();
            pres.actors[&0]
                .active_model()
                .0
                .inner::<CoreEntity>()
                .publish_animation_before_scene(marker);
            assert!(pres.update_live(0.0, false, &mut sim).1.is_empty());
            assert!(pres.eft_player.active_count() >= 1);
            assert!(!pres.eft_player.has_blocking_effect());
            let action = pres.timed_cast.as_ref().unwrap().action;
            assert!(pres.eft_player.cast_root_frames(action).is_empty());
            let projectile = if thrown {
                let frame = pres.eft_player.effect_root_frame("EFF13").unwrap();
                assert!(
                    Vec3::sub(
                        &Transform::from_matrix(frame).position(),
                        &Vec3::new(0.0, 2.0, 75.0)
                    )
                    .norm()
                        < 1e-5
                );
                for row in 0..3 {
                    for col in 0..3 {
                        assert!((frame[row][col] - throw_frame[row][col]).abs() < 1e-5);
                    }
                }
                let Some(ItemClock::Throw {
                    flight: Some(flight),
                    ..
                }) = &pres.timed_cast.as_ref().unwrap().item_clock
                else {
                    panic!("missing flight")
                };
                let (name, model) = flight.model.as_ref().expect("shipped projectile model");
                assert_eq!(flight.duration.to_bits(), 0x3e8002ea);
                assert_eq!(flight.velocity.z.to_bits(), 0xc415fc96);
                let (min, max) = loader.actor_local_bounds("101").unwrap();
                let (_, world_max) = radiance::math::transform_aabb(
                    [min.x, min.y, min.z],
                    [max.x, max.y, max.z],
                    &throw_frame,
                );
                let launch_y = source.y + 0.6 * world_max[1];
                assert!((model.transform().borrow().position().y - launch_y).abs() < 1e-4);
                Some((name.clone(), model.clone()))
            } else {
                let frame = pres.eft_player.effect_root_frame("EFF15").unwrap();
                assert!(
                    Vec3::sub(&Transform::from_matrix(frame).position(), &PARTY_SLOTS[1]).norm()
                        < 1e-5
                );
                None
            };
            if group {
                if thrown {
                    let target = pres.actors.get_mut(&1).unwrap();
                    target
                        .entity
                        .transform()
                        .borrow_mut()
                        .set_position(&destination);
                    target.restore_base_model();
                }
                let coordinates = |v: Vec3| [v.x, v.y, v.z];
                let actor_position = |p: &CombatPresentation| {
                    coordinates(p.actors[&0].entity.transform().borrow().position())
                };
                assert_ne!(actor_position(&pres), coordinates(pres.actors[&0].home_pos));
                let slot = AmfEftSlot { action, index: 0 };
                assert!(pres.dispatch_amf_eft(
                    slot,
                    AmfEftCue::Play {
                        effect_name: "OM03".into(),
                        bind: "hook_ef_chest".into(),
                        caster: 0,
                        action: Some(action),
                    },
                ));
                pres.actors[&0]
                    .active_model()
                    .0
                    .inner::<CoreEntity>()
                    .publish_animation_before_scene(5.0);
                assert!(!pres.actors[&0].amf_animation_playing());
                assert!(pres.update_live(0.0, false, &mut sim).1.is_empty());
                assert_eq!(pres.actors[&0].last_clip, "Z09");
                assert!(pres.eft_player.has_tag(&slot.tag()));
                assert_eq!(actor_position(&pres), coordinates(source));

                pres.eft_player.stop_tag(&slot.tag());
                assert!(pres.update_live(0.0, false, &mut sim).1.is_empty());
                assert_eq!(pres.actors[&0].last_clip, "Z01");
                assert_eq!(actor_position(&pres), coordinates(pres.actors[&0].home_pos));
                let expected_yaw = if thrown { 206.0_f32 } else { 180.0_f32 }.to_radians();
                let transform = pres.actors[&0].entity.transform();
                let frame = transform.borrow();
                assert!((frame.matrix()[0][2] - expected_yaw.sin()).abs() < 1e-6);
                assert!((frame.matrix()[2][2] - expected_yaw.cos()).abs() < 1e-6);
                assert!(sim.has_pending_action());
                assert_eq!(sim.live_item_count(2, item), 2);
            }
            let step = 0.0625_f32;
            assert!(pres.update_live(step, false, &mut sim).1.is_empty());
            if let Some((_, model)) = &projectile {
                assert!(pres.update_live(step, false, &mut sim).1.is_empty());
                assert_eq!(
                    model.transform().borrow().position().z.to_bits(),
                    0x3bda8000
                );
                assert_eq!(model.transform().borrow().position().x, destination.x);
                assert!(pres.update_live(step, false, &mut sim).1.is_empty());
                assert!(pres.update_live(step, false, &mut sim).1.is_empty());
            } else {
                let rounded_equality = f32::from_bits(step.to_bits() + 1);
                assert!(
                    pres.update_live(rounded_equality, false, &mut sim)
                        .1
                        .is_empty()
                );
                assert!(pres.update_live(0.0, false, &mut sim).1.is_empty());
            }
            assert_eq!(sim.combatant(1).unwrap().hp, 50);
            assert_eq!(sim.live_item_count(2, item), 2);
            let impact_step = if thrown {
                f32::from_bits(0x3e8002ea) - 0.25
            } else {
                f32::from_bits(0x3280_0000)
            };
            let (_, hit) = pres.update_live(impact_step, false, &mut sim);
            assert!(matches!(
                hit.first(),
                Some(CombatEvent::ItemUsed {
                    actor: 0,
                    item_id
                }) if *item_id == item
            ));
            assert_eq!(sim.combatant(1).unwrap().hp, 35);
            assert_eq!(sim.live_item_count(2, item), 1);
            let impact_order: Vec<_> = hit
                .iter()
                .filter_map(|event| match event {
                    CombatEvent::ItemTargetImpact { target, .. } => Some((*target, "skill")),
                    CombatEvent::HpChanged { target, .. } => Some((*target, "hp")),
                    CombatEvent::ItemTargetEffect { target, .. } => Some((*target, "EFF14")),
                    _ => None,
                })
                .collect();
            let expected: Vec<_> = (1..=if group { 2 } else { 1 })
                .flat_map(|target| [(target, "skill"), (target, "hp"), (target, "EFF14")])
                .collect();
            assert_eq!(impact_order, expected);
            if let Some((_, model)) = &projectile {
                assert!((model.transform().borrow().position().z - destination.z).abs() < 0.001);
            }
            let playback = pres.timed_cast.as_ref().unwrap();
            let effect = playback
                .item_effect
                .expect("the selected target owns its EFF14");
            assert_ne!(effect, playback.action);
            let nested_effect = pres.active_casts[0].item_use_effect.unwrap();
            if group {
                assert_eq!(sim.combatant(2).unwrap().hp, 35);
                assert_ne!(effect, nested_effect);
            } else {
                assert_eq!(effect, nested_effect);
            }
            assert!(pres.eft_player.has_cast_registration(nested_effect));
            let [frame] = pres.eft_player.cast_root_frames(effect).try_into().unwrap();
            let model = &pres.actors[&1].entity;
            let socket = find_named_child(model, "hook_ef_chest").expect("shipped chest socket");
            let scale = loader.actor_interaction_diameter(&pres.actors[&1].model_name) * 0.0125;
            assert!(scale > 0.0 && (scale - 1.0).abs() > 0.01);
            let assert_socket_frame = |actual: Mat44| {
                let mut expected = socket.world_transform();
                expected.translate_local(&Vec3::new(0.0, 1.0, 1.0));
                expected.rotate_axis_angle_local(&Vec3::EAST, std::f32::consts::FRAC_PI_2);
                for row in 0..3 {
                    for col in 0..4 {
                        let local_scale = if col == 3 { 1.0 } else { scale };
                        assert!(
                            (actual[row][col] - expected.matrix()[row][col] * local_scale).abs()
                                < 1e-5
                        );
                    }
                }
            };
            assert_socket_frame(frame);
            let displacement = Vec3::new(11.0, 13.0, 17.0);
            model.transform().borrow_mut().translate(&displacement);
            model
                .inner::<CoreEntity>()
                .publish_animation_before_scene(0.0);
            let [moved] = pres.eft_player.cast_root_frames(effect).try_into().unwrap();
            assert_socket_frame(moved);
            assert!(moved[0][3] - frame[0][3] > 10.0);
            let unrelated = pres.allocate_eft_action_id();
            pres.eft_player
                .pending_notifications
                .push(EftNotification::PlayEnd(unrelated));
            pres.update_live(0.0, false, &mut sim);
            assert_eq!(pres.timed_cast.as_ref().unwrap().item_effect, Some(effect));
            assert!(!pres.active_casts[0].latched);
            pres.eft_player
                .pending_notifications
                .push(EftNotification::Message(
                    "ENDACT".into(),
                    Some(EftActionOwner::Cast(effect, Some(1))),
                ));
            pres.update_live(0.0, false, &mut sim);
            assert!(pres.active_casts[0].latched);
            assert!(!pres.active_casts[0].effects_finished(&pres.eft_player));
            assert!(sim.has_pending_action());
            if thrown && !group {
                // Stand in for natural retirement of the remaining EFF14 handle.
                pres.eft_player.release_group();
                let slot = AmfEftSlot { action, index: 0 };
                assert!(pres.dispatch_amf_eft(
                    slot,
                    AmfEftCue::Play {
                        effect_name: "H_TH01".into(),
                        bind: "hook_ef_pos".into(),
                        caster: 0,
                        action: Some(action),
                    },
                ));
                assert!(pres.actors[&0].amf_animation_playing());
                pres.eft_player.update(2.0);
                assert!(
                    pres.eft_player.has_tag(&slot.tag()),
                    "the item owns the indefinite numbered slot until task Stop"
                );
                pres.update_live(0.0, false, &mut sim);
                assert!(!pres.eft_player.has_tag(&slot.tag()));
                assert!(pres.eft_player.effect_root_frame("H_TH01").is_none());
                assert!(!sim.has_pending_action());
            }
            for _ in 0..80 {
                let (_, events) = pres.update_live(0.0625, false, &mut sim);
                assert!(
                    !events
                        .iter()
                        .any(|event| matches!(event, CombatEvent::ItemUsed { .. }))
                );
                if !sim.has_pending_action() {
                    break;
                }
            }
            assert!(!sim.has_pending_action());
            if let Some((name, _)) = projectile {
                assert!(
                    !pres
                        .scene
                        .root_entities()
                        .iter()
                        .any(|entity| entity.name() == name)
                );
            }
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn position_hooks_snapshot_full_rotation_without_model_scale() {
        use super::super::{catalog::MonsterDefinition, state::BattleConfig};
        use crate::openpal4::gameplay::GameplayCatalog;

        let data = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let sim = BattleSimulation::from_combatants(
            Rc::new(GameplayCatalog::default()),
            Rc::new(CombatCatalog::default()),
            vec![Combatant::from_monster(
                0,
                0,
                &MonsterDefinition {
                    model: "104".into(),
                    ..Default::default()
                },
                0.0,
            )],
            BattleConfig {
                camera: Some("missing_test_intro".into()),
                ground_camera: Some("missing_test_ground".into()),
                ..Default::default()
            },
        );
        let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        pres.scene.load();
        let model_transform = pres.actors[&0].entity.transform();
        let mut rotation = Transform::new();
        rotation
            .rotate_axis_angle(&Vec3::EAST, 0.31)
            .rotate_axis_angle(&Vec3::UP, 0.62)
            .rotate_axis_angle(&Vec3::new(0.0, 0.0, 1.0), -0.27);
        let mut scaled = Transform::from_matrix(*rotation.matrix());
        scaled
            .scale_local(&Vec3::new(2.0, 3.0, 4.0))
            .set_position(&Vec3::new(10.0, 20.0, 30.0));
        model_transform.borrow_mut().set_matrix(*scaled.matrix());

        let action = pres.allocate_eft_action_id();
        let slot = AmfEftSlot {
            action: pres.amf_eft_owner(Some(action)).slots,
            index: 1,
        };
        assert!(pres.dispatch_amf_eft(
            slot,
            AmfEftCue::Play {
                effect_name: "H_TH04.2".into(),
                bind: "hook_ef_pos".into(),
                caster: 0,
                action: Some(action),
            }
        ));
        let owner = EftActionOwner::Cast(action, Some(0));
        assert!(pres.play_bound_eft("H_TM06.2", "hook_ef_pos", 0, Some(0), Some(owner)));

        let live_pos = Vec3::new(16.0, 29.0, -31.0);
        model_transform
            .borrow_mut()
            .set_matrix(Mat44::new_identity())
            .set_position(&live_pos);
        let t1 = pres.eft_player.cast_t1_position(owner).unwrap();
        assert_eq!([t1.x, t1.y, t1.z], [live_pos.x, live_pos.y, live_pos.z]);
        let numbered = pres.eft_player.tag_root_frame(&slot.tag()).unwrap();
        let direct = pres.eft_player.cast_root_frames(action)[0];
        for (frame, y) in [(numbered, 20.0), (direct, 2.0)] {
            assert_eq!([frame[0][3], frame[1][3], frame[2][3]], [10.0, y, 30.0]);
            for row in 0..3 {
                for column in 0..3 {
                    assert!((frame[row][column] - rotation.matrix()[row][column]).abs() < 1e-5);
                }
            }
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn cast_completion_waits_for_its_latch_animation_and_numbered_handles() {
        use super::super::{catalog::MonsterDefinition, state::BattleConfig};
        use crate::openpal4::gameplay::GameplayCatalog;

        let data = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let def = MonsterDefinition {
            model: "104".into(),
            ..Default::default()
        };
        let sim = BattleSimulation::from_combatants(
            Rc::new(GameplayCatalog::default()),
            Rc::new(CombatCatalog::default()),
            vec![Combatant::from_monster(0, 0, &def, 0.0)],
            BattleConfig {
                camera: Some("missing_test_intro".into()),
                ground_camera: Some("missing_test_ground".into()),
                ..Default::default()
            },
        );
        let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        pres.scene.load();
        pres.entry_fade = 0.0;

        let action = pres.allocate_eft_action_id();
        let owner = pres.amf_eft_owner(Some(action));
        pres.play_actor_clip_with_efts(0, "J01", Pal4ActorAnimationConfig::OneTime, Some(owner));
        pres.register_cast(action, 0, "j01", CastLaunch::default());
        pres.active_casts[0].latched = false;
        pres.eft_player
            .pending_notifications
            .push(EftNotification::PlayEnd(EftActionId(action.0 + 1)));
        pres.update(0.0, false, &sim);
        assert!(!pres.active_casts[0].latched);
        pres.eft_player
            .pending_notifications
            .push(EftNotification::PlayEnd(action));
        pres.update(0.0, false, &sim);
        assert!(pres.active_casts[0].latched && pres.is_action_busy());

        let model = &pres.actors[&0].entity;
        model
            .inner::<CoreEntity>()
            .publish_animation_before_scene(10.0);
        pres.poll_cast_completion();
        assert!(!pres.is_action_busy());

        // A primary root can outlive its task after another root sets the shared latch.
        pres.pending_hit_cues.push(PendingHitCue {
            delay_sec: 1.0,
            cast_impact: Some((action, 0)),
            target_id: 0,
            popup: Some(("late".into(), PopupKind::Miss)),
            ..Default::default()
        });
        pres.eft_player
            .pending_notifications
            .push(EftNotification::Message(
                "ATK".into(),
                Some(EftActionOwner::Cast(action, Some(0))),
            ));
        pres.update(0.0, false, &sim);
        assert!(pres.popups.is_empty());
        assert_eq!(pres.pending_hit_cues.len(), 1);
        pres.pending_hit_cues.clear();

        for index in 0..5 {
            let action = pres.allocate_eft_action_id();
            let slot = AmfEftSlot { action, index };
            // No cast root was registered; only the occupied slot may delay release.
            pres.register_cast(action, 0, "replaced_clip", CastLaunch::default());
            assert!(pres.dispatch_amf_eft(
                slot,
                AmfEftCue::Play {
                    effect_name: "H_TH04.2".into(),
                    bind: "hook_ef_pos".into(),
                    caster: 0,
                    action: Some(action),
                }
            ));
            pres.poll_cast_completion();
            assert!(pres.active_casts[0].latched, "slot {index}");
            pres.dispatch_amf_eft(slot, AmfEftCue::Stop);
            pres.poll_cast_completion();
            assert!(!pres.is_action_busy(), "detached tail in slot {index}");
        }
        assert!(pres.eft_player.active_count() > 0);
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn authored_atk_releases_only_its_cast_without_moving_the_camera() {
        use super::super::{
            catalog::{CombatMagicMeta, MonsterDefinition},
            state::BattleConfig,
        };
        use crate::openpal4::gameplay::GameplayCatalog;

        let data = std::path::PathBuf::from(std::env::var("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let def = MonsterDefinition {
            model: "101".into(),
            ..Default::default()
        };
        let mut catalog = CombatCatalog::default();
        catalog.magic_meta.insert(
            1,
            CombatMagicMeta {
                effect: "H_401_X01_1".into(),
                ..Default::default()
            },
        );
        let sim = BattleSimulation::from_combatants(
            Rc::new(GameplayCatalog::default()),
            Rc::new(catalog),
            vec![Combatant::from_monster(0, 0, &def, 0.0)],
            BattleConfig {
                camera: Some("missing_test_intro".into()),
                ground_camera: Some("missing_test_ground".into()),
                ..Default::default()
            },
        );
        let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        pres.scene.load();
        pres.on_events(
            &[
                CombatEvent::MagicCast {
                    caster: 0,
                    magic_id: 1,
                    mp_cost: 0,
                    target: CombatTarget::SelfOnly,
                    targets: vec![0],
                },
                CombatEvent::CastTargetImpact {
                    target: 0,
                    event_count: 1,
                },
                CombatEvent::HpChanged {
                    target: 0,
                    delta: -28,
                    new_hp: 1,
                    attack_impact: None,
                },
            ],
            &sim,
            &sim.catalog,
        );
        assert_eq!(pres.eft_player.active_count(), 0);
        let launch_tick = pres
            .amf_atk_tick(0, "Z07")
            .expect("cast clip must have ATK");
        pres.pending_hit_cues[0].delay_sec = 5.0;
        let second = pres.allocate_eft_action_id();
        let fallback = pres.allocate_eft_action_id();
        for (action, delay_sec, damage) in
            [(second, 5.0, "-38"), (fallback, launch_tick + 0.65, "-48")]
        {
            pres.pending_hit_cues.push(PendingHitCue {
                delay_sec,
                cast_impact: Some((action, 0)),
                target_id: 0,
                react_clip: None,
                popup: Some((damage.into(), PopupKind::Damage)),
                effect_3d: None,
                authored_eft: None,
                screen_flash: None,
                sfx_candidates: Vec::new(),
                ..Default::default()
            });
        }

        pres.eft_player
            .pending_notifications
            .push(EftNotification::Message("atk".into(), None));
        pres.update(0.0, false, &sim);
        assert!(pres.popups.is_empty());
        let mut before_launch = 0.0;
        while before_launch + 0.05 < launch_tick {
            pres.update(0.05, false, &sim);
            before_launch += 0.05;
            assert_eq!(pres.eft_player.active_count(), 0);
        }
        let before = *pres.scene.camera().transform().matrix();
        assert!((0..30).any(|_| {
            pres.update(0.05, false, &sim);
            !pres.popups.is_empty()
        }));
        assert_eq!(pres.pending_hit_cues.len(), 2);
        assert_eq!(pres.popups[0].text, "-28");
        assert_eq!(
            pres.scene.camera().transform().matrix().floats(),
            before.floats()
        );
        pres.register_cast(
            second,
            0,
            "Z04",
            CastLaunch {
                fallback: vec![("H_401_X01_1".into(), String::new())],
                ..Default::default()
            },
        );
        assert!(pres.dispatch_amf_eft(
            AmfEftSlot {
                action: second,
                index: 1
            },
            AmfEftCue::Play {
                effect_name: "H_401_X01_1".into(),
                bind: String::new(),
                caster: 0,
                action: Some(second),
            }
        ));
        pres.update(0.1, false, &sim);
        assert_eq!(pres.pending_hit_cues.len(), 2);
        pres.update(0.1, false, &sim);
        assert_eq!(
            pres.pending_hit_cues.len(),
            2,
            "attachment ATK launches, not impacts"
        );
        assert!((0..4).any(|_| {
            pres.update(0.05, false, &sim);
            pres.popups.iter().any(|popup| popup.text == "-38")
        }));
        assert_eq!(pres.popups[1].text, "-38");
        assert!((0..10).any(|_| {
            pres.update(0.05, false, &sim);
            pres.pending_hit_cues.is_empty()
        }));
        assert_eq!(pres.popups[2].text, "-48");
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn stock_stunt_5521_launches_the_target_effect_from_the_numbered_attachment() {
        use super::super::{
            catalog::MonsterDefinition,
            state::{BattleConfig, BattlePhase, CombatCommand},
        };
        use crate::openpal4::gameplay::GameplayCatalog;

        let data = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let vfs = packfs::init_virtual_fs(&data, None);
        let catalog = Rc::new(CombatCatalog::load(&vfs).unwrap());
        let mut combatants: Vec<_> = ["105", "104"]
            .into_iter()
            .enumerate()
            .map(|(id, model)| {
                Combatant::from_monster(
                    id as CombatantId,
                    id,
                    &MonsterDefinition {
                        model: model.into(),
                        ..Default::default()
                    },
                    0.0,
                )
            })
            .collect();
        combatants[0].side = CombatSide::Player;
        combatants[0].rage = 60;
        combatants[0].atb_progress = 1.0;
        combatants[0].stats.physical = 100;
        combatants[1].stats.max_hp = 10_000;
        combatants[1].hp = 10_000;
        let mut sim = BattleSimulation::from_combatants(
            Rc::new(GameplayCatalog::load(&vfs).unwrap()),
            catalog,
            combatants,
            BattleConfig {
                camera: Some("missing_test_intro".into()),
                ground_camera: Some("missing_test_ground".into()),
                ..Default::default()
            },
        );
        sim.enable_timed_actions();
        sim.phase = BattlePhase::AwaitingPlayerCommand(0);
        let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        pres.scene.load();
        assert!(pres.amf_atk_tick(0, "T06").is_none());
        let started = sim
            .submit_command(
                0,
                CombatCommand::Stunt {
                    stunt_id: 5521,
                    target: CombatTarget::Single(1),
                },
            )
            .unwrap();
        pres.on_events(&started, &sim, &sim.catalog);
        let action = pres.timed_cast.as_ref().unwrap().action;
        let slot = AmfEftSlot {
            action: pres.amf_eft_owner(Some(action)).slots,
            index: 1,
        };
        let no_impact = |pres: &mut CombatPresentation, sim: &mut BattleSimulation| {
            let (_, events) = pres.update_live(0.05, false, sim);
            assert!(!events.iter().any(is_target_impact));
            assert_eq!(sim.combatant(1).unwrap().hp, 10_000);
        };
        fn is_target_impact(event: &CombatEvent) -> bool {
            matches!(event, CombatEvent::CastTargetImpact { target: 1, .. })
        }
        assert!((0..4).any(|_| {
            no_impact(&mut pres, &mut sim);
            pres.eft_player.tag_root_frame(&slot.tag()).is_some()
        }));
        // Native MessageTask wait crosses 2.7 s on poll 55 at delta 0.05.
        for _ in 0..53 {
            assert!(pres.eft_player.cast_root_frames(action).is_empty());
            no_impact(&mut pres, &mut sim);
        }
        assert!(pres.eft_player.cast_root_frames(action).is_empty());
        no_impact(&mut pres, &mut sim);
        assert_eq!(pres.eft_player.cast_root_frames(action).len(), 1);
        let owner = EftActionOwner::Cast(action, Some(1));
        let t1 = pres.eft_player.cast_t1_position(owner).unwrap();
        let target_pos = pres.actors[&1]
            .active_model()
            .0
            .transform()
            .borrow()
            .position();
        let frame = pres.eft_player.cast_root_frames(action)[0];
        assert_eq!([t1.x, t1.z], [target_pos.x, target_pos.z]);
        assert_eq!([frame[0][3], frame[1][3], frame[2][3]], [t1.x, 2.0, t1.z]);

        let mut impact_frames = Vec::new();
        let mut damage_events = 0;
        let mut settled = false;
        for frame in 1..=160 {
            let (_, events) = pres.update_live(0.05, false, &mut sim);
            impact_frames.extend(
                events
                    .iter()
                    .filter(|event| is_target_impact(event))
                    .map(|_| frame),
            );
            damage_events += events
                .iter()
                .filter(|event| matches!(event, CombatEvent::HpChanged { target: 1, delta, .. } if *delta < 0))
                .count();
            if sim.pending_cast_caster().is_none() {
                settled = true;
                break;
            }
        }
        let [first, second] = impact_frames[..] else {
            panic!("expected two target impacts, got {impact_frames:?}");
        };
        assert_eq!((first, second), (19, 30));
        assert!(settled);
        assert_eq!(damage_events, 2);
        assert_eq!(sim.combatant(0).unwrap().rage, 30);
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn first_cast_launch_keeps_the_replaced_targets_frame_and_owner() {
        use super::super::catalog::{CombatMagicMeta, MonsterDefinition};

        let data = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let def = MonsterDefinition {
            id: 101,
            model: "101".into(),
            eff_final_hit: "CA43".into(),
            ..Default::default()
        };
        let mut catalog = CombatCatalog::default();
        catalog.monsters.insert(def.id, def.clone());
        catalog.magic_meta.insert(
            1,
            CombatMagicMeta {
                target_ef: "H_401_X01_1".into(),
                target_bind: "hook_ef_pos".into(),
                ..Default::default()
            },
        );
        let catalog = Rc::new(catalog);
        let mut sim = BattleSimulation::from_combatants(
            Rc::new(Default::default()),
            catalog.clone(),
            (0..=2)
                .map(|id| {
                    let mut actor = Combatant::from_monster(id, id as usize, &def, 0.0);
                    if id == 0 {
                        actor.side = CombatSide::Player;
                    }
                    actor.hp = 100;
                    actor.stats.max_hp = 100;
                    actor
                })
                .collect(),
            Default::default(),
        );
        let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        pres.scene.load();
        let mut outgoing_frame = Transform::new();
        outgoing_frame
            .rotate_axis_angle_local(&Vec3::EAST, 0.31)
            .set_position(&Vec3::new(27.0, 18.0, -93.0));
        pres.actors[&1]
            .entity
            .transform()
            .borrow_mut()
            .set_matrix(*outgoing_frame.matrix());
        sim.queue_test_reserve_enemy(def.id);
        let mut events = vec![CombatEvent::MagicCast {
            caster: 0,
            magic_id: 1,
            mp_cost: 0,
            target: CombatTarget::AllEnemies,
            targets: vec![1, 2],
        }];
        assert!(sim.apply_damage(1, 100, Some(0), &mut events));
        let event_count = events.len() - 1;
        events.insert(
            1,
            CombatEvent::CastTargetImpact {
                target: 1,
                event_count,
            },
        );
        assert!(events.iter().any(|ev| matches!(
            ev,
            CombatEvent::ReserveEnemyEntered {
                replaced_id: 1,
                spawned_id: 3,
                ..
            }
        )));
        let roots_before_events = pres.eft_player.active_count();
        pres.on_events(&events, &sim, &catalog);
        assert!(sim.combatant(1).is_none());
        assert!(!pres.actors[&1].dead);
        let outgoing = pres.actors[&1].entity.clone();
        assert!(outgoing.visible());
        assert!(pres.actors.contains_key(&3));
        assert_eq!(
            pres.eft_player.active_count(),
            roots_before_events + 1,
            "only reserve entry EFT was started"
        );
        pres.actors[&2]
            .entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(-17.0, 8.0, -63.0));

        let id = pres.active_casts[0].id;
        pres.launch_cast(id, &sim);
        let frames = pres.eft_player.cast_root_frames(id);
        assert_eq!(frames.len(), 2);
        outgoing_frame.set_position(&Vec3::new(27.0, 2.0, -93.0));
        for (actual, expected) in frames[0]
            .floats()
            .iter()
            .flatten()
            .zip(outgoing_frame.matrix().floats().iter().flatten())
        {
            assert!((actual - expected).abs() < 1e-5);
        }
        assert_eq!(
            [frames[1][0][3], frames[1][1][3], frames[1][2][3]],
            [-17.0, 2.0, -63.0]
        );
        sim.combatant_mut(2)
            .unwrap()
            .statuses
            .push(super::super::state::ActiveStatus {
                kind: StatusKind::Conceal,
                remaining_turns: 1,
                ..Default::default()
            });
        pres.launch_cast(id, &sim);
        let frames = pres.eft_player.cast_root_frames(id);
        assert_eq!(frames.len(), 4);
        assert_eq!(frames[2].floats(), frames[1].floats());
        assert!(!pres.active_casts[0].latched);
        assert!(
            pres.pending_hit_cues
                .iter()
                .any(|cue| { cue.cast_impact == Some((id, 1)) && cue.delay_sec >= 0.55 })
        );
        pres.eft_player.update(0.2);
        let targets: Vec<_> = pres
            .eft_player
            .pending_notifications
            .iter()
            .filter_map(|notification| match notification {
                EftNotification::Message(
                    what,
                    Some(EftActionOwner::Cast(action, Some(target))),
                ) if *action == id && what == "ATK" => Some(*target),
                _ => None,
            })
            .collect();
        assert_eq!(targets, [1, 2, 2, 3]);
        let notifications = std::mem::take(&mut pres.eft_player.pending_notifications);
        let (knockout, other): (Vec<_>, Vec<_>) = notifications.into_iter().partition(|cue| {
            matches!(
                cue,
                EftNotification::Message(what, Some(EftActionOwner::Cast(_, Some(1))))
                    if what == "ATK"
            )
        });
        let before = pres.eft_player.active_count();
        pres.eft_player.pending_notifications = other;
        pres.update(0.0, false, &sim);
        assert_eq!(pres.eft_player.active_count(), before);
        assert!(outgoing.visible());
        pres.eft_player.pending_notifications = knockout;
        pres.update(0.0, false, &sim);
        assert_eq!(pres.eft_player.active_count(), before + 1, "only final hit");
        assert!(outgoing.visible());
        assert!(pres.actors[&1].dead);
        assert_eq!(pres.actors[&1].death_hide_timer, 0.0);
        assert!(pres.actors[&3].entity.visible());
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn authored_cast_roots_use_selected_targets_and_route_recovery() {
        use super::super::{
            catalog::{CombatMagicMeta, MonsterDefinition},
            state::BattleConfig,
        };
        use crate::openpal4::gameplay::GameplayCatalog;

        let data = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let def = MonsterDefinition {
            model: "101".into(),
            ..Default::default()
        };
        for (bind, expected) in [
            ("hook_ef_pos", vec![Some(1), Some(2)]),
            ("hook_area", vec![None]),
        ] {
            let mut catalog = CombatCatalog::default();
            catalog.magic_meta.insert(
                1,
                CombatMagicMeta {
                    target_ef: "H_401_X01_1".into(),
                    target_bind: bind.into(),
                    ..Default::default()
                },
            );
            let sim = BattleSimulation::from_combatants(
                Rc::new(GameplayCatalog::default()),
                Rc::new(catalog),
                (0..3)
                    .map(|id| {
                        let mut actor = Combatant::from_monster(id, id as usize, &def, 0.0);
                        if id == 0 {
                            actor.side = CombatSide::Player;
                        }
                        actor
                    })
                    .collect(),
                BattleConfig {
                    camera: Some("missing_test_intro".into()),
                    ground_camera: Some("missing_test_ground".into()),
                    ..Default::default()
                },
            );
            let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
            pres.scene.load();
            for (id, x, z) in [(1, 70.0, -99.0), (2, -44.0, -70.0)] {
                let actor = pres.actors.get_mut(&id).unwrap();
                actor.lunge = Some(ActorLunge {
                    phase: LungePhase::ActionHold,
                    attack_pos: Vec3::new(x, 12.0, z),
                    target_pos: actor.facing_target,
                    instant: true,
                    action_clip: "Z03".into(),
                    amf_owner: None,
                    phase_elapsed: 0.0,
                    run_duration: 0.0,
                    hold_duration: 10.0,
                });
            }
            pres.on_events(
                &[
                    CombatEvent::MagicCast {
                        caster: 0,
                        magic_id: 1,
                        mp_cost: 0,
                        target: CombatTarget::AllEnemies,
                        targets: vec![1, 2],
                    },
                    CombatEvent::MagicMissed {
                        caster: 0,
                        target: 1,
                    },
                    CombatEvent::CastTargetImpact {
                        target: 2,
                        event_count: 3,
                    },
                    CombatEvent::ImmunityTriggered { target: 0 },
                    CombatEvent::HpChanged {
                        target: 0,
                        delta: 22,
                        new_hp: 42,
                        attack_impact: None,
                    },
                    CombatEvent::MpChanged {
                        target: 0,
                        delta: 7,
                        new_mp: 12,
                    },
                ],
                &sim,
                &sim.catalog,
            );
            assert_eq!(pres.eft_player.active_count(), 0);
            assert!(pres.popups.is_empty());
            let id = pres.active_casts[0].id;
            assert_eq!(pres.pending_hit_cues[0].cast_impact, Some((id, 1)));
            assert!(
                pres.pending_hit_cues[1..]
                    .iter()
                    .all(|cue| cue.cast_impact == Some((id, 2)) && cue.target_id == 0)
            );
            assert!(pres.actors[&0].lunge.is_none());
            assert!((0..30).any(|_| {
                pres.update(0.05, false, &sim);
                pres.eft_player.active_count() != 0
            }));
            assert_eq!(pres.eft_player.active_count(), expected.len());
            let translations: Vec<_> = pres
                .eft_player
                .cast_root_frames(id)
                .iter()
                .map(|frame| [frame[0][3], frame[1][3], frame[2][3]])
                .collect();
            if bind == "hook_area" {
                assert_eq!(translations, [[41.0, 0.0, -148.0]]);
            } else {
                assert_eq!(translations, [[70.0, 2.0, -99.0], [-44.0, 2.0, -70.0]]);
            }
            let first_frames = pres.eft_player.cast_root_frames(id);
            pres.eft_player.pending_notifications.extend([
                EftNotification::PlayEnd(id),
                EftNotification::Message("ATK".into(), Some(EftActionOwner::Attachment(id))),
                EftNotification::Message("ENDACT".into(), Some(EftActionOwner::Attachment(id))),
                EftNotification::Message(
                    "ENDACT".into(),
                    Some(EftActionOwner::Cast(EftActionId(id.0 + 1), None)),
                ),
            ]);
            pres.update(0.0, false, &sim);
            assert!(!pres.active_casts[0].latched);
            let frames = pres.eft_player.cast_root_frames(id);
            assert_eq!(frames.len(), 2 * first_frames.len());
            for (frame, first) in frames.iter().zip(first_frames.iter().cycle()) {
                assert_eq!(frame.floats(), first.floats());
            }
            pres.eft_player.update(0.2);
            let messages = std::mem::take(&mut pres.eft_player.pending_notifications);
            assert_eq!(
                messages
                    .iter()
                    .filter_map(|notification| match notification {
                        EftNotification::Message(
                            what,
                            Some(EftActionOwner::Cast(action, target)),
                        ) if *action == id && what == "ATK" => Some(*target),
                        _ => None,
                    })
                    .collect::<Vec<_>>(),
                expected.repeat(2)
            );
            pres.eft_player
                .pending_notifications
                .push(EftNotification::Message(
                    "ENDACT".into(),
                    Some(EftActionOwner::Cast(id, expected[0])),
                ));
            pres.update(0.0, false, &sim);
            assert!(pres.active_casts[0].latched);

            let mut impacts = messages.into_iter().filter(|notification| matches!(notification, EftNotification::Message(what, _) if what == "ATK"));
            pres.eft_player.pending_notifications.extend(impacts.next());
            pres.update(0.0, false, &sim);
            assert_eq!(pres.popups[0].kind, PopupKind::Miss);
            if bind != "hook_area" {
                assert_eq!(pres.popups.len(), 1);
                assert_eq!(pres.pending_hit_cues.len(), 3);
                pres.eft_player.pending_notifications.extend(impacts.next());
                pres.update(0.0, false, &sim);
            }
            assert_eq!(pres.popups.len(), 4);
            assert_eq!(pres.popups[1].kind, PopupKind::Immune);
            assert_eq!(pres.popups[2].kind, PopupKind::Heal);
            assert_eq!(pres.popups[2].text, "+22");
            assert_eq!(pres.popups[3].kind, PopupKind::MpHeal);
            assert_eq!(pres.popups[3].text, "+7");
            assert!(pres.pending_hit_cues.is_empty());
            if bind == "hook_ef_pos" {
                for target in [1, 2] {
                    pres.pending_hit_cues.push(PendingHitCue {
                        delay_sec: 5.0,
                        cast_impact: Some((id, target)),
                        target_id: target,
                        popup: Some((format!("-{target}"), PopupKind::Damage)),
                        ..Default::default()
                    });
                }
                // Deliver the second pair in the opposite order within one tick.
                let mut remaining: Vec<_> = impacts.collect();
                remaining.reverse();
                pres.eft_player.pending_notifications.extend(remaining);
                pres.update(0.0, false, &sim);
                assert_eq!(pres.popups[4].text, "-2");
                assert_eq!(pres.popups[5].text, "-1");
                assert!(pres.pending_hit_cues.is_empty());
                pres.on_events(
                    &[CombatEvent::ImmunityTriggered { target: 1 }],
                    &sim,
                    &sim.catalog,
                );
                assert_eq!(pres.popups.last().unwrap().kind, PopupKind::Immune);
                assert!(pres.pending_hit_cues.is_empty());
            }
            pres.eft_player.pending_notifications.extend([
                EftNotification::Message("ATK".into(), Some(EftActionOwner::Attachment(id))),
                EftNotification::PlayEnd(id),
            ]);
            pres.update(0.0, false, &sim);
            assert!(pres.active_casts[0].latched);

            let failed = pres.allocate_eft_action_id();
            pres.register_cast(
                failed,
                0,
                "Z07",
                CastLaunch {
                    authored: Some(("missing_test_cast_root".into(), bind.into())),
                    targets: vec![1],
                    ..Default::default()
                },
            );
            for (action, delay_sec, text) in [
                (Some(id), 5.0, "-11"),
                (None, 0.0, "-12"),
                (Some(failed), 5.0, "-13"),
            ] {
                pres.pending_hit_cues.push(PendingHitCue {
                    cast_impact: action.map(|action| (action, 1)),
                    delay_sec,
                    target_id: 1,
                    popup: Some((text.into(), PopupKind::Damage)),
                    ..Default::default()
                });
            }
            pres.eft_player.pending_notifications.extend([
                EftNotification::Message("ATK".into(), Some(EftActionOwner::Attachment(failed))),
                EftNotification::Message("ATK".into(), Some(EftActionOwner::Cast(id, Some(1)))),
            ]);
            let start = pres.popups.len();
            pres.update(0.0, false, &sim);
            assert_eq!(
                pres.popups[start..]
                    .iter()
                    .map(|popup| popup.text.as_str())
                    .collect::<Vec<_>>(),
                ["-13", "-11", "-12"]
            );
            assert!(pres.pending_hit_cues.is_empty());
            if bind == "hook_area" {
                pres.actors.remove(&1).unwrap().entity.set_visible(false);
                let prior = pres.eft_player.cast_root_frames(id);
                pres.launch_cast(id, &sim);
                let fresh = pres.eft_player.cast_root_frames(id);
                assert_eq!(fresh.len(), prior.len() + 1);
                assert_eq!(fresh.last().unwrap().floats(), first_frames[0].floats());
                assert!(!pres.active_casts[0].latched);
            }
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn spell_and_stunt_casts_only_use_authored_camera_effects() {
        use super::super::catalog::{CombatMagicMeta, CombatStuntMeta, MonsterDefinition};
        use super::super::state::{BattleConfig, Combatant};
        use crate::openpal4::gameplay::GameplayCatalog;

        let data = std::path::PathBuf::from(std::env::var("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let def = MonsterDefinition {
            model: "101".into(),
            ..Default::default()
        };
        for effect in ["", "CA45"] {
            let mut catalog = CombatCatalog::default();
            catalog.magic_meta.insert(
                1,
                CombatMagicMeta {
                    effect: effect.into(),
                    ..Default::default()
                },
            );
            catalog.stunt_meta.insert(
                2,
                CombatStuntMeta {
                    effect: effect.into(),
                    ..Default::default()
                },
            );
            let catalog = Rc::new(catalog);
            let sim = BattleSimulation::from_combatants(
                Rc::new(GameplayCatalog::default()),
                catalog.clone(),
                vec![Combatant::from_monster(0, 0, &def, 0.0)],
                BattleConfig {
                    camera: Some("missing_test_intro".into()),
                    ground_camera: Some("missing_test_ground".into()),
                    ..Default::default()
                },
            );
            for event in [
                CombatEvent::MagicCast {
                    caster: 0,
                    magic_id: 1,
                    mp_cost: 0,
                    target: CombatTarget::SelfOnly,
                    targets: vec![0],
                },
                CombatEvent::StuntUsed {
                    caster: 0,
                    stunt_id: 2,
                    rage_cost: 0,
                    target: CombatTarget::SelfOnly,
                    targets: vec![0],
                },
            ] {
                let mut pres =
                    CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
                pres.scene.load();
                pres.on_events(std::slice::from_ref(&event), &sim, &catalog);
                if effect.is_empty() {
                    pres.update(0.1, false, &sim);
                    assert!(Vec3::sub(&pres.cam_target, &pres.overview_cam_target).norm() < 1e-4);
                }
                let camera_started = (0..40).any(|_| {
                    pres.update(0.1, false, &sim);
                    pres.eft_player.active_camera.is_some()
                });
                assert_eq!(camera_started, !effect.is_empty());

                if !effect.is_empty() {
                    let mut interrupted =
                        CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
                    interrupted.scene.load();
                    interrupted.on_events(&[event], &sim, &catalog);
                    interrupted.play_actor_clip(0, "Z01", Pal4ActorAnimationConfig::Looping);
                    for _ in 0..20 {
                        interrupted.update(0.1, false, &sim);
                        assert!(interrupted.eft_player.active_camera.is_none());
                        assert_eq!(interrupted.eft_player.active_count(), 0);
                    }
                }
            }
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn summoned_monsters_play_each_join_effect_without_forcing_a_camera_cut() {
        use super::super::catalog::MonsterDefinition;
        use super::super::state::{BattleConfig, Combatant};
        use crate::openpal4::gameplay::GameplayCatalog;

        let data = std::path::PathBuf::from(std::env::var("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let def = MonsterDefinition {
            id: 2,
            model: "101".into(),
            ..Default::default()
        };
        let caster = Combatant::from_monster(0, 0, &def, 0.0);
        let mut catalog = CombatCatalog::default();
        catalog.monsters.insert(def.id, def);
        let catalog = Rc::new(catalog);
        let mut sim = BattleSimulation::from_combatants(
            Rc::new(GameplayCatalog::default()),
            catalog.clone(),
            vec![caster],
            BattleConfig {
                camera: Some("missing_test_intro".into()),
                ground_camera: Some("missing_test_ground".into()),
                ..Default::default()
            },
        );
        let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        let mut events = Vec::new();
        let spawned_ids = (0..2)
            .map(|_| sim.summon_monster(2, &mut events).unwrap())
            .collect::<Vec<_>>();
        pres.spawn_actors(&sim, sim.combatant(spawned_ids[0]));
        pres.actors[&spawned_ids[0]]
            .entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(33.0, 24.0, -19.0));
        events.push(CombatEvent::MonsterSummoned {
            caster: 0,
            spawned_ids: spawned_ids.clone(),
        });
        pres.on_events(&events, &sim, &catalog);
        assert!(spawned_ids.iter().all(|id| pres.actors.contains_key(id)));
        assert_eq!(pres.eft_player.active_count(), spawned_ids.len());
        assert!(!pres.eft_player.has_blocking_effect());
        let frame = pres.eft_player.effect_root_frame("EFF7").unwrap();
        assert_eq!([frame[0][3], frame[1][3], frame[2][3]], [33.0, 24.0, -19.0]);
        for _ in 0..10 {
            pres.eft_player.update(0.1);
            assert!(pres.eft_player.active_camera.is_none());
        }
        assert_eq!(pres.eft_player.pending_sounds, vec!["WE223.wav"; 2]);
        pres.update(0.1, false, &sim);
        assert!(Vec3::sub(&pres.cam_target, &pres.overview_cam_target).norm() < 1e-4);
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn last_enemy_knockout_only_uses_the_authored_final_hit_camera() {
        use super::super::catalog::MonsterDefinition;
        use super::super::state::{BattleConfig, Combatant};
        use crate::openpal4::gameplay::GameplayCatalog;

        let data = std::path::PathBuf::from(std::env::var("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        for effect in ["", "missing_test_final_hit", "CA45"] {
            let has_final_hit = effect == "CA45";
            let def = MonsterDefinition {
                id: 2,
                model: "101".into(),
                eff_final_hit: effect.into(),
                ..Default::default()
            };
            let mut player = Combatant::from_monster(0, 0, &def, 0.0);
            player.side = CombatSide::Player;
            let mut enemy = Combatant::from_monster(1, 0, &def, 0.0);
            enemy.hp = 1;
            let mut catalog = CombatCatalog::default();
            catalog.monsters.insert(def.id, def);
            let catalog = Rc::new(catalog);
            let mut sim = BattleSimulation::from_combatants(
                Rc::new(GameplayCatalog::default()),
                catalog.clone(),
                vec![player, enemy],
                BattleConfig {
                    camera: Some("missing_test_intro".into()),
                    ground_camera: Some("missing_test_ground".into()),
                    ..Default::default()
                },
            );
            let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
            let mut events = Vec::new();
            assert!(sim.apply_damage(1, 1, Some(0), &mut events));
            assert!(sim.alive_ids(CombatSide::Enemy).is_empty());
            pres.on_events(&events, &sim, &catalog);
            assert!(pres.screen_flash.is_none());
            assert_eq!(pres.eft_player.active_count(), 1);
            assert_eq!(
                pres.eft_player.has_blocking_effect(),
                has_final_hit,
                "EFF6 plays without owning a separate gate; the final-hit camera still owns one"
            );
            assert_eq!(pres.actors[&1].final_hit.is_some(), has_final_hit);
            assert_eq!(
                pres.actors[&1].death_hide_timer,
                if has_final_hit { 0.0 } else { 2.5 }
            );
            let before = pres.elapsed;
            pres.update(0.1, false, &sim);
            assert!((pres.elapsed - before - 0.1).abs() < 1e-6);
            if !has_final_hit {
                assert!(Vec3::sub(&pres.cam_target, &pres.overview_cam_target).norm() < 1e-4);
            }
            let camera_started = (0..20).any(|_| {
                pres.update(0.1, false, &sim);
                pres.eft_player.active_camera.is_some()
            });
            assert_eq!(camera_started, has_final_hit);
            if has_final_hit {
                let tag = pres.actors[&1].final_hit.clone().unwrap();
                for _ in 0..35 {
                    pres.update(0.1, false, &sim);
                    assert!(pres.eft_player.has_tag(&tag));
                    assert_eq!(pres.actors[&1].death_hide_timer, 0.0);
                }
                assert!(pres.eft_player.play_final_hit(
                    "unrelated_final_hit",
                    "CA45",
                    &pres.actors[&0].entity,
                    &pres.scene,
                    &pres.loader,
                ));
                assert!((0..50).any(|_| {
                    pres.update(0.1, false, &sim);
                    pres.actors[&1].death_hide_timer > 0.0
                }));
                assert!(!pres.eft_player.has_tag(&tag));
                assert!(pres.eft_player.has_tag("unrelated_final_hit"));
                assert_eq!(pres.actors[&1].death_hide_timer, 2.5);
                let frame = pres.eft_player.effect_root_frame("EFF6").unwrap();
                let expected_scale = loader.actor_interaction_diameter("101") * 0.0125;
                assert!(expected_scale > 0.0 && (expected_scale - 1.0).abs() > 0.01);
                let anchor = pres.actors[&1].entity.transform().borrow().position();
                assert!(
                    Vec3::sub(&Vec3::crossed_mat(&Vec3::new_zeros(), &frame), &anchor).norm()
                        < 1e-4
                );
                for axis in [Vec3::EAST, Vec3::UP, Vec3::new(0.0, 0.0, 1.0)] {
                    let transformed = Vec3::sub(&Vec3::crossed_mat(&axis, &frame), &anchor);
                    assert!(
                        Vec3::sub(&transformed, &Vec3::scalar_mul(expected_scale, &axis)).norm()
                            < 1e-4
                    );
                }
                let model = ClumpColorModel::new_clump(pres.actors[&1].active_model().0).unwrap();
                let same_model_ally = ClumpColorModel::new_clump(&pres.actors[&0].entity).unwrap();
                let enemy = pres.actors.get_mut(&1).unwrap();
                assert!(!enemy.advance_death_hide(1.5));
                assert!(model.has_color(None));
                assert!(!enemy.advance_death_hide(0.25));
                assert!(model.has_color(Some([255, 255, 255, 127])));
                assert!(same_model_ally.has_color(None));
                assert!(!enemy.advance_death_hide(0.25));
                assert!(model.has_color(Some([255, 255, 255, 0])));
                assert!(enemy.entity.visible());
                assert!(enemy.advance_death_hide(0.5));
                assert!(!enemy.entity.visible());
                assert!(model.has_color(None));
            }
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn reserve_that_enters_and_leaves_in_one_batch_still_anchors_its_final_hit() {
        use super::super::catalog::MonsterDefinition;
        use super::super::state::{BattleConfig, Combatant};
        use crate::openpal4::gameplay::GameplayCatalog;

        let data = std::path::PathBuf::from(std::env::var("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let mut catalog = CombatCatalog::default();
        let def = MonsterDefinition {
            id: 2,
            model: "101".into(),
            ..Default::default()
        };
        let mut attacker = Combatant::from_monster(0, 0, &def, 0.0);
        attacker.side = CombatSide::Player;
        attacker.role_slot = Some(0);
        let mut outgoing = Combatant::from_monster(1, 2, &def, 0.0);
        outgoing.hp = 1;
        catalog.monsters.insert(def.id, def);
        let catalog = Rc::new(catalog);
        let mut sim = BattleSimulation::from_combatants(
            Rc::new(GameplayCatalog::default()),
            catalog.clone(),
            vec![attacker, outgoing],
            BattleConfig::default(),
        );
        sim.queue_test_reserve_enemy(2);
        sim.queue_test_reserve_enemy(2);
        let mut presentation =
            CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        let outgoing_pos = presentation.actors[&1].home_pos;
        let mut events = Vec::new();
        assert!(sim.apply_damage(1, 1, Some(0), &mut events));
        let hp = sim.combatant(2).unwrap().hp;
        assert!(sim.apply_damage(2, hp, Some(0), &mut events));
        events.push(CombatEvent::AttackPerformed {
            attacker: 0,
            target: 2,
            protected_by: None,
            hit: true,
            blocked: false,
            crit: false,
            damage: 1,
            reflect_damage: 0,
        });
        presentation.on_events(&events, &sim, &catalog);
        let lunge = presentation.actors[&0]
            .lunge
            .as_ref()
            .expect("final hit still has a target");
        assert_eq!(
            (lunge.target_pos.x, lunge.target_pos.y, lunge.target_pos.z),
            (outgoing_pos.x, outgoing_pos.y, outgoing_pos.z)
        );
        assert!(presentation.actors[&1].dead);
        assert!(presentation.actors[&2].dead);
        assert!(presentation.actors.contains_key(&3));
        for _ in 0..26 {
            presentation.update(0.1, false, &sim);
        }
        assert!(!presentation.actors.contains_key(&1));
        assert!(!presentation.actors.contains_key(&2));
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn party_wipe_keeps_the_fallen_actor_as_the_final_hit_anchor() {
        use super::super::catalog::MonsterDefinition;
        use super::super::state::BattleConfig;
        use crate::openpal4::gameplay::GameplayCatalog;
        use crate::openpal4::states::persistent_state::Pal4PersistentState;

        let data = std::path::PathBuf::from(std::env::var("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let mut catalog = CombatCatalog::default();
        catalog.monsters.insert(
            2,
            MonsterDefinition {
                id: 2,
                model: "101".into(),
                ..Default::default()
            },
        );
        let catalog = Rc::new(catalog);
        let mut state = Pal4PersistentState::new("PAL4".into());
        for role in 0..4 {
            state.player_mut(role).in_team = true;
            state.player_mut(role).hp = 1;
        }
        let mut sim = BattleSimulation::from_party_and_monster_slots(
            Rc::new(GameplayCatalog::default()),
            catalog.clone(),
            &state,
            &[(2, 1)],
            BattleConfig::default(),
        )
        .unwrap();
        let players = sim.alive_ids(CombatSide::Player);
        let outgoing = players[0];
        let incoming = sim.reserve[0].id;
        let attacker = sim.alive_ids(CombatSide::Enemy)[0];
        for &id in &players[1..] {
            sim.combatant_mut(id).unwrap().hp = 0;
        }
        let mut presentation =
            CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        let anchor = CombatPresentation::screen_anchor_for(outgoing, &sim);
        let mut events = Vec::new();
        assert!(sim.apply_damage(outgoing, 1, Some(attacker), &mut events));
        events.push(CombatEvent::AttackPerformed {
            attacker,
            target: outgoing,
            protected_by: None,
            hit: true,
            blocked: false,
            crit: false,
            damage: 1,
            reflect_damage: 0,
        });
        presentation.on_events(&events, &sim, &catalog);
        assert!(presentation.actors[&attacker].lunge.is_some());
        assert_eq!(
            CombatPresentation::screen_anchor_for(outgoing, &sim),
            anchor
        );
        assert!(!presentation.actors.contains_key(&outgoing));
        assert!(presentation.actors.contains_key(&incoming));
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_effect_root_reuse_crosses_combat_lifetimes_after_release() {
        let data = std::path::PathBuf::from(std::env::var("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let scene = CoreScene::create();
        let mut player = EftCombatPlayer::default();
        let random = loader.crt_random();
        random.set_seed_override(Some(41));
        let origin = Vec3::new(0.0, 0.0, 0.0);
        let effect = "H_TM05.3";

        *random.state() = 99;
        assert!(player.play_looping_tagged("loop", effect, origin, origin, &scene, &loader));
        assert_eq!(*random.state(), 41);
        player.stop_tag("loop");
        *random.state() = 99;
        assert!(
            player.play_owner_managed_tagged("status", effect, origin, origin, &scene, &loader)
        );
        assert_eq!(*random.state(), 99, "a status can reuse a stopped loop");

        player.update(0.1);
        player.drain_tag("status");
        *random.state() = 99;
        assert!(
            player.play_owner_managed_tagged("overlap", effect, origin, origin, &scene, &loader)
        );
        assert_eq!(*random.state(), 41, "a draining root is not yet reusable");
        assert_eq!(player.active_count(), 2);
        for _ in 0..160 {
            player.update(0.1);
        }
        assert_eq!(player.active_count(), 1);
        *random.state() = 99;
        assert!(player.play(effect, origin, origin, &scene, &loader));
        assert_eq!(*random.state(), 99, "a one-shot can reuse the retired tail");

        player.drain_tag("overlap");
        player.release_group();
        assert_eq!(player.active_count(), 0);
        let next_scene = CoreScene::create();
        let mut next_player = EftCombatPlayer::default();
        for expected in [99, 99, 41] {
            *random.state() = 99;
            assert!(next_player.play(effect, origin, origin, &next_scene, &loader));
            assert_eq!(
                *random.state(),
                expected,
                "group teardown returns exactly one active and one detached root"
            );
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn missing_named_status_effect_only_attaches_on_explicit_reapplication() {
        use super::super::{catalog::CombatSkillVfx, state::ActiveStatus};

        let data = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let skill_id = 7446;
        let mut catalog = CombatCatalog::default();
        catalog.skill_vfx.insert(
            skill_id,
            CombatSkillVfx {
                id: skill_id,
                ef: " OM03".into(),
                bind: "hook_ef_bottom".into(),
                ef1: String::new(),
                bind1: String::new(),
            },
        );
        let mut actor = Combatant::from_monster(0, 0, &Default::default(), 0.0);
        actor.model = "101".into();
        actor.hp = 100;
        actor.stats.max_hp = 100;
        actor.statuses.push(ActiveStatus {
            skill_id,
            ..Default::default()
        });
        let sim = BattleSimulation::from_combatants(
            Rc::new(Default::default()),
            Rc::new(catalog.clone()),
            vec![actor],
            Default::default(),
        );
        let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        pres.scene.load();
        pres.scene.update(0.0);
        let tag = status_eft_tag(0, skill_id);
        pres.sync_status_effects(&sim, &catalog);
        assert_eq!(pres.status_eft_attempts.get(&(0, skill_id)), Some(&false));
        assert!(
            !pres.eft_player.has_tag(&tag),
            "sync must not trim Skill.EF"
        );

        let applied = CombatEvent::StatusApplied {
            target: 0,
            skill_id,
            kind: StatusKind::Sleep,
            duration: 2,
        };
        pres.on_events(std::slice::from_ref(&applied), &sim, &catalog);
        assert!(
            !pres.eft_player.has_tag(&tag),
            "explicit applications must not trim Skill.EF"
        );

        pres.on_events(
            &[
                CombatEvent::MagicCast {
                    caster: 0,
                    magic_id: 1,
                    mp_cost: 0,
                    target: CombatTarget::Single(0),
                    targets: vec![0],
                },
                CombatEvent::CastTargetImpact {
                    target: 0,
                    event_count: 1,
                },
                applied.clone(),
            ],
            &sim,
            &catalog,
        );
        let action = pres.active_casts.last().unwrap().id;
        assert_eq!(pres.pending_hit_cues.len(), 1);
        pres.eft_player
            .pending_notifications
            .push(EftNotification::Message(
                "ATK".into(),
                Some(EftActionOwner::Cast(action, Some(0))),
            ));
        pres.update(0.0, false, &sim);
        assert!(pres.pending_hit_cues.is_empty());
        assert_eq!(pres.status_eft_attempts.get(&(0, skill_id)), Some(&false));
        assert!(
            !pres.eft_player.has_tag(&tag),
            "deferred applications must not trim Skill.EF"
        );

        catalog.skill_vfx.get_mut(&skill_id).unwrap().ef = "OM03".into();
        pres.sync_status_effects(&sim, &catalog);
        assert!(
            !pres.eft_player.has_tag(&tag),
            "snapshot sync must not retry a failed application"
        );

        pres.on_events(std::slice::from_ref(&applied), &sim, &catalog);
        assert!(
            pres.eft_player.has_tag(&tag),
            "a new application may register an effect"
        );
        let socket = find_named_child(pres.actors[&0].active_model().0, "hook_ef_bottom").unwrap();
        socket
            .transform()
            .borrow_mut()
            .rotate_axis_angle_local(&Vec3::UP, 0.7)
            .translate(&Vec3::new(10.0, -5.0, 15.0));
        pres.scene.update(0.0);
        let root = pres.eft_player.tag_root_frame(&tag).unwrap();
        let pose = socket.world_transform();
        for row in 0..3 {
            let s = pose.matrix()[row];
            assert!((root[row][0] - s[0]).abs() < 1e-5);
            assert!((root[row][1] - s[2]).abs() < 1e-5);
            assert!((root[row][2] + s[1]).abs() < 1e-5);
            assert!((root[row][3] - (s[3] + s[1] + s[2])).abs() < 1e-5);
        }

        let name = socket.name();
        for bind in [
            name.strip_suffix("tom").unwrap().into(),
            format!("{name}Shape"),
        ] {
            catalog.skill_vfx.get_mut(&skill_id).unwrap().bind = bind;
            pres.on_events(std::slice::from_ref(&applied), &sim, &catalog);
            assert_eq!(
                pres.eft_player.tag_root_frame(&tag).unwrap().floats(),
                root.floats(),
                "a native named bind accepts the atomic geometry name or its prefix"
            );
        }
        for (bind, frame) in [("hook_ef_", "hook_ef_lhand"), ("", "hook_LHWeapon")] {
            let model = pres.actors[&0].active_model().0;
            let expected = find_named_child(model, frame).unwrap();
            let anchor = expected
                .world_transform()
                .translate_local(&Vec3::new(0.0, 1.0, 1.0))
                .position();
            catalog.skill_vfx.get_mut(&skill_id).unwrap().bind = bind.into();
            pres.on_events(std::slice::from_ref(&applied), &sim, &catalog);
            let actual = pres.eft_player.tag_root_frame(&tag).unwrap();
            assert_eq!(
                [actual[0][3], actual[1][3], actual[2][3]],
                [anchor.x, anchor.y, anchor.z],
                "{bind:?} should bind to {frame}"
            );
        }
        for bind in [format!(" {name}"), name.to_ascii_uppercase()] {
            assert_ne!(bind, name);
            catalog.skill_vfx.get_mut(&skill_id).unwrap().bind = bind;
            pres.on_events(std::slice::from_ref(&applied), &sim, &catalog);
            let unbound = pres.eft_player.tag_root_frame(&tag).unwrap();
            assert_eq!(
                [unbound[0][3], unbound[1][3], unbound[2][3]],
                [0.0, 1.0, 1.0]
            );
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn cast_status_replacements_wait_for_their_target_impact() {
        use super::super::{catalog::CombatSkillVfx, state::ActiveStatus};

        let data = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let mut catalog = CombatCatalog::default();
        for (id, ef) in [(7445, "H_TM05.3"), (7447, "OM03")] {
            catalog.skill_vfx.insert(
                id,
                CombatSkillVfx {
                    id,
                    ef: ef.into(),
                    bind: "hook_ef_pos".into(),
                    ef1: String::new(),
                    bind1: String::new(),
                },
            );
        }
        let catalog = Rc::new(catalog);
        let mut sim = BattleSimulation::from_combatants(
            Rc::new(Default::default()),
            catalog.clone(),
            (0..=2)
                .map(|id| {
                    let mut actor =
                        Combatant::from_monster(id, id as usize, &Default::default(), 0.);
                    actor.side = CombatSide::Player;
                    actor.role_slot = Some(id as usize);
                    actor.model = "101".into();
                    actor.hp = 100;
                    actor.stats.max_hp = 100;
                    if id != 0 {
                        actor.statuses.push(ActiveStatus {
                            skill_id: 7445,
                            ..Default::default()
                        });
                    }
                    actor
                })
                .collect(),
            Default::default(),
        );
        let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        pres.sync_status_effects(&sim, &catalog);
        let refresh = status_eft_tag(1, 7445);
        let old = status_eft_tag(2, 7445);
        let new = status_eft_tag(2, 7447);
        let before = pres.eft_player.tag_root_frame(&refresh).unwrap();
        pres.actors[&1]
            .entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(10.0, 0.0, 30.0));
        sim.combatant_mut(2).unwrap().statuses[0].skill_id = 7447;
        let expired = |target, skill_id| CombatEvent::StatusExpired {
            target,
            skill_id,
            kind: StatusKind::Sleep,
        };
        let applied = |target, skill_id| CombatEvent::StatusApplied {
            target,
            skill_id,
            kind: StatusKind::Sleep,
            duration: 2,
        };
        pres.on_events(
            &[
                CombatEvent::MagicCast {
                    caster: 0,
                    magic_id: 1,
                    mp_cost: 0,
                    target: CombatTarget::AllAllies,
                    targets: vec![1, 2],
                },
                CombatEvent::CastTargetImpact {
                    target: 1,
                    event_count: 2,
                },
                expired(1, 7445),
                applied(1, 7445),
                CombatEvent::CastTargetImpact {
                    target: 2,
                    event_count: 2,
                },
                expired(2, 7445),
                applied(2, 7447),
            ],
            &sim,
            &catalog,
        );
        let action = pres.active_casts[0].id;
        assert!(pres.popups.is_empty());
        assert!(pres.eft_player.has_tag(&old));
        assert!(!pres.eft_player.has_tag(&new));

        let impact = |pres: &mut CombatPresentation, target| {
            pres.eft_player
                .pending_notifications
                .push(EftNotification::Message(
                    "ATK".into(),
                    Some(EftActionOwner::Cast(action, Some(target))),
                ));
            pres.update(0.0, false, &sim);
        };
        impact(&mut pres, 1);
        assert_eq!(pres.popups.len(), 1);
        let after = pres.eft_player.tag_root_frame(&refresh).unwrap();
        assert_ne!(
            after.floats(),
            before.floats(),
            "refresh must replace the root"
        );
        assert!(pres.eft_player.has_tag(&old));
        assert!(!pres.eft_player.has_tag(&new));
        impact(&mut pres, 2);
        assert_eq!(pres.popups.len(), 2);
        assert!(!pres.eft_player.has_tag(&old));
        assert!(pres.eft_player.has_tag(&new));
        impact(&mut pres, 2);
        assert_eq!(pres.popups.len(), 2);

        sim.combatant_mut(2).unwrap().statuses.clear();
        pres.on_events(
            &[
                CombatEvent::MagicCast {
                    caster: 0,
                    magic_id: 1,
                    mp_cost: 0,
                    target: CombatTarget::Single(1),
                    targets: vec![1],
                },
                CombatEvent::CastTargetImpact {
                    target: 1,
                    event_count: 1,
                },
                applied(1, 7445),
                expired(2, 7447),
            ],
            &sim,
            &catalog,
        );
        assert!(!pres.eft_player.has_tag(&new));
        assert_eq!(pres.pending_hit_cues.len(), 1);

        let mut ko_events = Vec::new();
        assert!(sim.apply_damage(2, 100, None, &mut ko_events));
        pres.on_events(&ko_events, &sim, &catalog);
        assert!(pres.actors[&2].dead);
        let mut revive_events = vec![
            CombatEvent::MagicCast {
                caster: 0,
                magic_id: 1,
                mp_cost: 0,
                target: CombatTarget::Single(2),
                targets: vec![2],
            },
            CombatEvent::CastTargetImpact {
                target: 2,
                event_count: 2,
            },
        ];
        sim.apply_hp_change(2, 40, None, &mut revive_events);
        sim.combatant_mut(2).unwrap().statuses.push(ActiveStatus {
            skill_id: 7447,
            ..Default::default()
        });
        revive_events.push(applied(2, 7447));
        pres.on_events(&revive_events, &sim, &catalog);
        let revive = pres.active_casts.last().unwrap().id;
        assert!(sim.combatant(2).unwrap().alive());
        assert!(pres.actors[&2].dead);
        assert!(!pres.eft_player.has_tag(&new));
        let popups_before = pres.popups.len();
        for (target, expected_dead) in [(1, true), (2, false)] {
            pres.eft_player
                .pending_notifications
                .push(EftNotification::Message(
                    "ATK".into(),
                    Some(EftActionOwner::Cast(revive, Some(target))),
                ));
            pres.update(0.0, false, &sim);
            assert_eq!(pres.actors[&2].dead, expected_dead);
            assert_eq!(pres.eft_player.has_tag(&new), !expected_dead);
        }
        assert_eq!(pres.popups[popups_before].kind, PopupKind::Heal);
        assert_eq!(pres.popups[popups_before + 1].kind, PopupKind::Status);
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_status_entry_sound_plays_once_per_attachment_or_refresh() {
        use super::super::state::{ActiveStatus, BattleConfig, Combatant};
        use crate::openpal4::gameplay::GameplayCatalog;

        let data = std::path::PathBuf::from(std::env::var("PAL4_ASSET_ROOT").unwrap());
        let vfs = packfs::init_virtual_fs(&data, None);
        let catalog = Rc::new(CombatCatalog::load(&vfs).unwrap());
        let gameplay = Rc::new(GameplayCatalog::load(&vfs).unwrap());
        let loader = original_combat_effect_loader(&data);
        for id in [7445, 17023, 17124] {
            let vfx = &catalog.skill_vfx[&id];
            assert_eq!(vfx.bind, "hook_ef_pos");
            assert!(loader.load_effect_script(&vfx.ef).is_some());
        }
        let unresolved = &catalog.skill_vfx[&7446];
        assert_eq!(unresolved.bind, "hook_ef_bottom");
        assert!(loader.load_effect_script(&unresolved.ef).is_none());
        let mut actor = Combatant::from_monster(1, 0, &Default::default(), 0.);
        actor.side = CombatSide::Player;
        actor.role_slot = Some(0);
        actor.model = "101".into();
        actor.hp = 100;
        actor.stats.max_hp = 100;
        let status = ActiveStatus {
            skill_id: 7445,
            remaining_turns: gameplay.skills[&7445].duration,
            ..ActiveStatus::default()
        };
        actor.statuses.push(status.clone());
        let mut sim = BattleSimulation::from_combatants(
            gameplay,
            catalog.clone(),
            vec![actor],
            BattleConfig {
                camera: Some("missing_test_intro".into()),
                ground_camera: Some("missing_test_ground".into()),
                ..BattleConfig::default()
            },
        );
        let mut presentation =
            CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        let tag = status_eft_tag(1, status.skill_id);
        let random = loader.crt_random();
        random.set_seed_override(Some(41));
        *random.state() = 99;
        let mut tilted = Transform::new();
        tilted
            .rotate_axis_angle(&Vec3::EAST, 0.31)
            .rotate_axis_angle(&Vec3::UP, 0.62)
            .rotate_axis_angle(&Vec3::new(0.0, 0.0, 1.0), -0.27)
            .set_position(&Vec3::new(17.0, 36.0, -22.0));
        presentation.actors[&1]
            .active_model()
            .0
            .transform()
            .borrow_mut()
            .set_matrix(*tilted.matrix());
        presentation.sync_status_effects(&sim, &catalog);
        let root = presentation.eft_player.tag_root_frame(&tag).unwrap();
        for row in 0..3 {
            for col in 0..3 {
                assert!((root[row][col] - tilted.matrix()[row][col]).abs() < 1e-6);
            }
        }
        assert_eq!([root[0][3], root[1][3], root[2][3]], [17.0, 2.0, -22.0]);
        assert_eq!(*random.state(), 41, "a cold root constructs its emitters");
        *random.state() = 99;
        let vfx = &catalog.skill_vfx[&status.skill_id];
        let overlapping_status = 100_001;
        presentation.start_status_effect(1, overlapping_status, &vfx.ef, &vfx.bind);
        assert_eq!(
            *random.state(),
            41,
            "a live root is not available for reuse"
        );
        presentation.stop_status_effect(1, overlapping_status);
        // An alternate action model may hide the base model without changing ownership.
        let entity = presentation.actors[&1].entity.clone();
        entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(30.0, 40.0, 50.0));
        entity.set_visible(false);
        presentation.prune_status_effect_owners();
        assert!(presentation.eft_player.has_tag(&tag));
        let after_motion = presentation.eft_player.tag_root_frame(&tag).unwrap();
        for row in 0..4 {
            assert_eq!(after_motion[row], root[row]);
        }
        entity.set_visible(true);
        for _ in 0..160 {
            presentation.eft_player.update(0.1);
        }
        assert!(presentation.eft_player.has_tag(&tag));
        assert!(!presentation.eft_player.has_blocking_effect());
        assert_eq!(presentation.eft_player.pending_sounds, ["WE160.wav"]);

        for (skill_id, cue_count) in [(7446, 1), (status.skill_id, 2)] {
            *random.state() = 99;
            presentation.on_events(
                &[CombatEvent::StatusApplied {
                    target: 1,
                    skill_id,
                    kind: status.kind,
                    duration: status.remaining_turns,
                }],
                &sim,
                &catalog,
            );
            if skill_id == 7446 {
                assert!(
                    !presentation
                        .status_eft_attempts
                        .contains_key(&(1, skill_id))
                );
            }
            assert_eq!(
                *random.state(),
                99,
                "missing or reused owned effects must not reseed during registration"
            );
            for _ in 0..10 {
                presentation.eft_player.update(0.1);
            }
            assert!(presentation.eft_player.has_tag(&tag));
            assert_eq!(presentation.eft_player.active_count(), 1);
            assert_eq!(
                presentation.eft_player.pending_sounds,
                vec!["WE160.wav"; cue_count]
            );
        }

        sim.combatants[0].statuses.clear();
        presentation.sync_status_effects(&sim, &catalog);
        assert!(!presentation.eft_player.has_tag(&tag));
        sim.combatants[0].statuses.push(status);
        presentation.sync_status_effects(&sim, &catalog);
        for _ in 0..10 {
            presentation.eft_player.update(0.1);
        }
        assert_eq!(
            presentation.eft_player.pending_sounds,
            ["WE160.wav", "WE160.wav", "WE160.wav"]
        );

        // A transient attachment must prepare its clump even if removed before the next tick.
        let mut catalog = (*catalog).clone();
        let transient = 100_000;
        catalog.skill_vfx.insert(
            transient,
            super::super::catalog::CombatSkillVfx {
                id: transient,
                ef: "OM03".into(),
                bind: "hook_ef_pos".into(),
                ef1: String::new(),
                bind1: String::new(),
            },
        );
        presentation.on_events(
            &[
                CombatEvent::StatusApplied {
                    target: 1,
                    skill_id: transient,
                    kind: StatusKind::Sleep,
                    duration: 1,
                },
                CombatEvent::StatusExpired {
                    target: 1,
                    skill_id: transient,
                    kind: StatusKind::Sleep,
                },
            ],
            &sim,
            &catalog,
        );
        let clump = presentation
            .scene
            .root_entities()
            .into_iter()
            .find(|e| e.name() == "eft_OM03")
            .expect("transient application must prepare its root before expiring");
        assert!(!clump.visible());
        assert!(presentation.eft_player.has_tag(&tag));
        assert!(
            !presentation
                .eft_player
                .has_tag(&status_eft_tag(1, transient))
        );
        let mut events = Vec::new();
        assert!(sim.apply_damage(1, 100, None, &mut events));
        presentation.on_events(&events, &sim, &catalog);
        assert!(!presentation.eft_player.has_tag(&tag));
        events.clear();
        sim.apply_hp_change(1, 100, None, &mut events);
        presentation.on_events(&events, &sim, &catalog);
        for _ in 0..10 {
            presentation.eft_player.update(0.1);
        }
        assert!(sim.combatant(1).unwrap().alive());
        assert!(!presentation.eft_player.has_tag(&tag));
        assert_eq!(
            presentation.eft_player.pending_sounds,
            ["WE160.wav", "WE160.wav", "WE160.wav"]
        );
    }

    #[test]
    fn native_default_unarmed_weapons_match_pal4_dump() {
        assert_eq!(
            native_default_unarmed_weapon(0, "101", 0),
            Some((EquipmentType::Sword, "WTA", ""))
        );
        assert_eq!(
            native_default_unarmed_weapon(0, "102", 120_299),
            Some((EquipmentType::Sword, "JQ02A", "JQ02"))
        );
        assert_eq!(
            native_default_unarmed_weapon(0, "102", 120_300),
            Some((EquipmentType::Sword, "JQJA", "JQJ1"))
        );
        assert_eq!(
            native_default_unarmed_weapon(1, "103", 0),
            Some((EquipmentType::DualSwords, "WL01", ""))
        );
        assert_eq!(
            native_default_unarmed_weapon(2, "105", 0),
            Some((EquipmentType::Zither, "WM01", ""))
        );
        assert_eq!(
            native_default_unarmed_weapon(3, "106", 0),
            Some((EquipmentType::Sword, "WTA", ""))
        );
        assert_eq!(native_default_unarmed_weapon(4, "107", 0), None);
    }

    #[test]
    fn atb_ready_sparkle_uses_native_camera_coordinates() {
        for (scale, expected) in [
            (2.414_213_7, [0xc2d9_88db, 0x429d_7420, 0x4396_0ccd]),
            (1.3, [0xc349_fd8a, 0x4312_33db, 0x4396_0ccd]),
        ] {
            let pos = atb_ready_camera_position(scale);
            assert_eq!([pos.x, pos.y, pos.z].map(f32::to_bits), expected);
        }
    }

    #[test]
    fn native_target_cursor_pos_uses_transformed_bounds_upper_y() {
        let pos = Vec3::new(10.0, 5.0, -30.0);
        let mut transform = Transform::new();
        transform
            .set_position(&pos)
            .scale_local(&Vec3::new(1.0, 2.0, 1.0));
        let bounds = (Vec3::new(-1., -8., -3.), Vec3::new(4., 40., 9.));
        let cursor = native_target_cursor_pos(&transform, Some(bounds));
        assert_eq!(cursor.x, 10.0);
        assert_eq!(cursor.y, 110.0);
        assert_eq!(cursor.z, -30.0);
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_target_cursor_snapshots_the_selected_fallen_ally() {
        use super::super::state::{BattleConfig, Combatant};
        use crate::openpal4::gameplay::GameplayCatalog;

        let data = std::path::PathBuf::from(std::env::var("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let mut actor = Combatant::from_monster(1, 0, &Default::default(), 0.);
        actor.side = CombatSide::Player;
        actor.hp = 0;
        actor.stats.max_hp = 100;
        actor.model = "101".into();
        let mut overlapping = actor.clone();
        overlapping.id = 2;
        overlapping.slot = 1;
        overlapping.side = CombatSide::Enemy;
        let sim = BattleSimulation::from_combatants(
            Rc::new(GameplayCatalog::default()),
            Rc::new(CombatCatalog::default()),
            vec![actor, overlapping],
            BattleConfig {
                camera: Some("missing_test_intro".into()),
                ground_camera: Some("missing_test_ground".into()),
                ..BattleConfig::default()
            },
        );
        let mut presentation =
            CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        let actor = presentation.actors[&1].entity.clone();
        let overlapping = presentation.actors[&2].entity.clone();
        actor
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(10., 25., -30.));
        let (_, max) = loader.actor_local_bounds("101").unwrap();
        presentation.cam_pos = Vec3::new(10., 65., 180.);
        presentation.cam_target = Vec3::new(10., 65., -30.);
        assert_eq!(
            presentation.pick_actor_at_screen(0.5, 0.5, 4. / 3., [1].into_iter()),
            Some(1)
        );
        presentation.cam_pos.x += 25.;
        presentation.cam_target.x += 25.;
        assert_eq!(
            presentation.pick_actor_at_screen(0.5, 0.5, 4. / 3., [1].into_iter()),
            None,
            "a ray inside the old selection cylinder can miss the actual model"
        );
        presentation.cam_pos.x = -60.;
        presentation.cam_target.x = -60.;
        let screen_x = 0.5 + 0.5 * (70. / 210.) / (22.5_f32.to_radians().tan());
        assert_eq!(
            presentation.pick_actor_at_screen(screen_x, 0.5, 4. / 3., [1].into_iter()),
            Some(1),
            "picking must use the rendered horizontal field of view"
        );

        presentation.cam_pos.x = 10.;
        presentation.cam_target.x = 10.;
        let actor_matrix = *actor.transform().borrow().matrix();
        overlapping
            .transform()
            .borrow_mut()
            .set_matrix(actor_matrix)
            .set_position(&Vec3::new(10., 25., 30.));
        assert_eq!(
            presentation.pick_actor_at_screen(0.5, 0.5, 4. / 3., [1, 2].into_iter()),
            Some(2),
            "the first intersected actor in roster order does not automatically win"
        );
        overlapping
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(10., 25., -30.));
        assert_eq!(
            presentation.pick_actor_at_screen(0.5, 0.5, 4. / 3., [2, 1].into_iter()),
            Some(2),
            "equal sphere-center scores keep the first candidate"
        );
        overlapping
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(10., 25., 30.));
        for atomic in &mut presentation.actors.get_mut(&2).unwrap().pick_mesh {
            atomic.sphere_center.x += 200.;
        }
        assert_eq!(
            presentation.pick_actor_at_screen(0.5, 0.5, 4. / 3., [2, 1].into_iter()),
            Some(1),
            "the hit triangle gates selection, but its intersection depth is not the actor score"
        );

        presentation.set_highlighted_target(Some(1));
        presentation.update_target_ring();
        presentation.eft_player.update(0.1);
        let cursor = presentation
            .scene
            .root_entities()
            .into_iter()
            .find(|entity| entity.name() == "eft_OM03")
            .unwrap();
        assert!(cursor.visible());
        let initial = cursor.transform().borrow().position();
        assert!((initial.y - (max.y + 70.)).abs() < 0.001, "{initial:?}");

        actor
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(45., 100., 80.));
        presentation.update_target_ring();
        presentation.eft_player.update(0.1);
        assert!((Vec3::sub(&cursor.transform().borrow().position(), &initial)).norm() < 0.001);

        presentation.set_highlighted_target(None);
        presentation.update_target_ring();
        assert!(!cursor.visible());
        assert_eq!(presentation.eft_player.active_count(), 1);

        let mut tilted = Transform::new();
        tilted
            .rotate_axis_angle_local(&Vec3::EAST, 0.31)
            .rotate_axis_angle_local(&Vec3::new(0.0, 0.0, 1.0), -0.27)
            .set_position(&Vec3::new(45., 100., 80.));
        presentation.actors[&2]
            .active_model()
            .0
            .transform()
            .borrow_mut()
            .set_matrix(*tilted.matrix());
        presentation.set_highlighted_target(Some(2));
        presentation.update_target_ring();
        let pick = presentation
            .eft_player
            .tag_root_frame("target_pick")
            .unwrap();
        let scale = (loader.actor_interaction_diameter("101") * 0.5) * 0.025;
        assert!(scale > 0.0);
        for row in 0..3 {
            for col in 0..3 {
                assert!((pick[row][col] - tilted.matrix()[row][col] * scale).abs() < 1e-6);
            }
        }
        assert_eq!([pick[0][3], pick[1][3], pick[2][3]], [45., 2., 80.]);
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_enemy_flee_burst_snapshots_live_position_without_an_action_gate() {
        use super::super::state::BattleConfig;

        let data = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let mut enemy = Combatant::from_monster(1, 0, &Default::default(), 0.0);
        enemy.model = "101".into();
        enemy.hp = 100;
        enemy.stats.max_hp = 100;
        let catalog = Rc::new(CombatCatalog::default());
        let sim = BattleSimulation::from_combatants(
            Rc::new(Default::default()),
            catalog.clone(),
            vec![enemy],
            BattleConfig {
                camera: Some("missing_test_intro".into()),
                ground_camera: Some("missing_test_ground".into()),
                ..Default::default()
            },
        );
        let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        let actor = pres.actors[&1].entity.clone();
        actor
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(33.0, 24.0, -19.0));
        pres.on_events(
            &[CombatEvent::FleeAttempt {
                actor: 1,
                succeeded: true,
            }],
            &sim,
            &catalog,
        );
        actor
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(45.0, 2.0, 55.0));
        let frame = pres.eft_player.effect_root_frame("EFF6").unwrap();
        assert_eq!([frame[0][3], frame[1][3], frame[2][3]], [33.0, 24.0, -19.0]);
        assert!(!pres.eft_player.has_blocking_effect());
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_roots_with_missing_required_clumps_are_not_registered() {
        let data = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let scene = CoreScene::create();
        let origin = Vec3::new_zeros();
        let mut player = EftCombatPlayer::default();
        for effect in ["H_215", "H_216", "H_217", "H_218"] {
            assert!(loader.load_effect_script(effect).is_some());
            assert!(
                !player.play_owner_managed_tagged(effect, effect, origin, origin, &scene, &loader,)
            );
            assert!(!player.has_tag(effect));
        }
        assert_eq!(player.active_count(), 0);
        let action = EftActionId(7);
        let slot = AmfEftSlot { action, index: 2 };
        let register = |player: &mut EftCombatPlayer, effect, anchor| {
            player.play_amf_attachment(
                slot,
                Some(action),
                true,
                effect,
                anchor,
                anchor,
                EftRootPlacement::Facing,
                &scene,
                &loader,
            )
        };
        assert!(register(&mut player, "OM03", origin));
        player.update(0.1);
        let tag = slot.tag();
        let old_age = player.tag_age(&tag).unwrap();
        let old_frame = player.tag_root_frame(&tag).unwrap();
        let replacement_anchor = Vec3::new(40.0, 0.0, 10.0);
        assert!(!register(&mut player, "H_215", replacement_anchor));
        assert_eq!(player.active_count(), 1);
        assert_eq!(player.tag_age(&tag), Some(old_age));
        assert_eq!(
            player.tag_root_frame(&tag).unwrap().floats(),
            old_frame.floats()
        );
        assert!(register(&mut player, "OM03", replacement_anchor));
        assert_eq!(player.tag_age(&tag), Some(0.0));
        let new_frame = player.tag_root_frame(&tag).unwrap();
        assert_eq!(
            [new_frame[0][3], new_frame[1][3], new_frame[2][3]],
            [40.0, 0.0, 10.0]
        );
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_level_up_celebration_does_not_hold_an_effect_gate() {
        use super::super::state::BattleConfig;

        let data = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let mut actor = Combatant::from_monster(1, 0, &Default::default(), 0.0);
        actor.side = CombatSide::Player;
        actor.role_slot = Some(0);
        actor.model = "101".into();
        actor.hp = 100;
        actor.stats.max_hp = 100;
        let sim = BattleSimulation::from_combatants(
            Rc::new(Default::default()),
            Rc::new(Default::default()),
            vec![actor],
            BattleConfig {
                camera: Some("missing_test_intro".into()),
                ground_camera: Some("missing_test_ground".into()),
                ..Default::default()
            },
        );
        let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        pres.actors[&1]
            .entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(33.0, 24.0, -19.0));

        pres.play_level_up_effect(1);
        let frame = pres.eft_player.effect_root_frame("EFF17").unwrap();
        assert_eq!([frame[0][3], frame[1][3], frame[2][3]], [33.0, 2.0, -19.0]);
        assert!(!pres.eft_player.has_blocking_effect());
    }

    #[test]
    fn native_clip_table_matches_pal4_dump() {
        assert_eq!(native_reaction_clip(false, false), "Z06");
        assert_eq!(native_reaction_clip(true, true), "Z05");
        assert_eq!(native_reaction_clip(true, false), "Z04");
        assert_eq!(native_flee_clip(true), "Z17");
        assert_eq!(native_flee_clip(false), "Z18");

        assert!(!clip_allows_attack_fallback("Z05"));
        assert!(!clip_allows_attack_fallback("Z06"));
        assert!(!clip_allows_attack_fallback("Z10"));
        assert!(!clip_allows_attack_fallback("Z12"));
        assert!(!clip_allows_attack_fallback("Z17"));
        assert!(clip_allows_attack_fallback("Z07"));
        assert!(clip_allows_attack_fallback("X01"));

        let def = super::super::catalog::MonsterDefinition::default();
        let mut c = super::super::state::Combatant::from_monster(1, 0, &def, 0.0);
        c.side = CombatSide::Player;
        c.stats.max_hp = 100;
        c.hp = 50;
        assert_eq!(native_idle_clip_for(&c), "Z01");
        c.hp = 21;
        assert_eq!(native_idle_clip_for(&c), "Z01");
        c.statuses.push(super::super::state::ActiveStatus {
            stat_deltas: [("CA_MAX_HP".to_owned(), 20.0)].into(),
            ..Default::default()
        });
        assert_eq!(native_idle_clip_for(&c), "Z11");
        c.statuses.clear();
        c.hp = 20;
        assert_eq!(native_idle_clip_for(&c), "Z11");
        c.stats.max_hp = 50_000_004;
        c.hp = 10_000_001;
        assert_eq!(native_idle_clip_for(&c), "Z01");
        c.hp = 10_000_000;
        assert_eq!(native_idle_clip_for(&c), "Z11");
        c.stats.max_hp = 100;
        c.hp = 20;
        c.statuses.push(super::super::state::ActiveStatus {
            kind: StatusKind::Sleep,
            remaining_turns: 2,
            ..Default::default()
        });
        assert_eq!(native_idle_clip_for(&c), "Z10");
        c.hp = 100;
        assert_eq!(native_idle_clip_for(&c), "Z10");
        c.side = CombatSide::Enemy;
        assert_eq!(native_idle_clip_for(&c), "Z01");
        c.statuses.clear();
        c.hp = 20;
        assert_eq!(native_idle_clip_for(&c), "Z01");
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn recovering_monster_item_caster_faces_the_native_formation_point() {
        let data = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let def = super::super::catalog::MonsterDefinition {
            model: "101".into(),
            ..Default::default()
        };
        let mut role = Combatant::from_monster(0, 0, &def, 0.0);
        role.side = CombatSide::Player;
        let mut monster = Combatant::from_monster(1, 2, &def, 0.0);
        monster.stats.max_hp = 100;
        monster.hp = 20;
        let vfs = packfs::init_virtual_fs(&data, None);
        let gameplay = crate::openpal4::gameplay::GameplayCatalog::load(&vfs).unwrap();
        let sim = BattleSimulation::from_combatants(
            Rc::new(gameplay),
            Rc::new(CombatCatalog::default()),
            vec![role, monster],
            Default::default(),
        );
        let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        pres.scene.load();
        pres.on_events(
            &[CombatEvent::ItemStarted {
                actor: 1,
                item_id: 3087,
                anchor: 0,
            }],
            &sim,
            &sim.catalog,
        );
        assert_eq!(pres.actors[&1].last_clip, "Z09");
        pres.actors[&1]
            .entity
            .inner::<CoreEntity>()
            .publish_animation_before_scene(5.0);
        pres.update(0.0, false, &sim);

        assert_eq!(pres.actors[&1].last_clip, "Z01");
        pres.update(0.0, false, &sim);
        assert_eq!(pres.actors[&1].last_clip, "Z01");
        let transform = pres.actors[&1].entity.transform();
        let frame = transform.borrow();
        let yaw = (-18.77383_f32).to_radians();
        assert!((frame.matrix()[0][2] - yaw.sin()).abs() < 1e-6);
        assert!((frame.matrix()[2][2] - yaw.cos()).abs() < 1e-6);
    }

    #[test]
    fn monster_idle_yaw_matches_native_for_each_formation_slot() {
        let expected = [
            6.9296246_f32,
            -6.193592,
            -18.77383,
            11.115917,
            1.0514605,
            -12.599143,
        ];
        for (home, yaw) in MONSTER_SLOTS.into_iter().zip(expected) {
            let actual = monster_idle_yaw_degrees(home).unwrap();
            assert!(
                actual.to_bits().abs_diff(yaw.to_bits()) <= 1,
                "{home:?}: {actual} vs {yaw}"
            );
        }
    }

    #[test]
    fn offensive_item_yaw_matches_native_face_task() {
        for (offset, expected) in [
            (Vec3::new(0.0, 0.0, 150.0), 0.7638705_f32),
            (Vec3::new(0.0, 0.0, -150.0), 179.23613),
            (Vec3::new(37.125, 14.75, -119.5), 161.5161),
            (Vec3::new(-37.125, 14.75, -119.5), -161.5161),
            (Vec3::new(1.0, 2.0, 3.0), 36.69923),
            (Vec3::new(0.0, 8.0, 0.0), 90.0),
            (Vec3::new(0.0001, 0.0, 0.0), 90.0),
            (
                Vec3::new(
                    f32::from_bits(0x400a_0cc1),
                    f32::from_bits(0x411f_2f99),
                    f32::from_bits(0xc0d0_a8e9),
                ),
                f32::from_bits(0x42f5_45c6),
            ),
        ] {
            assert_eq!(
                offensive_item_yaw_degrees(offset),
                Some(expected),
                "{offset:?}"
            );
        }
        assert_eq!(
            offensive_item_yaw_degrees(Vec3::new(-0.00005, 0.00005, 0.00005)),
            None
        );
    }

    #[test]
    fn sneak_and_ambush_initial_facing_matches_pal4_dump() {
        use super::super::state::EncounterAdvantage;

        assert!(should_spawn_turned_back(
            CombatSide::Enemy,
            EncounterAdvantage::PlayerSneak
        ));
        assert!(!should_spawn_turned_back(
            CombatSide::Player,
            EncounterAdvantage::PlayerSneak
        ));
        assert!(should_spawn_turned_back(
            CombatSide::Player,
            EncounterAdvantage::EnemyAmbush
        ));
        assert!(!should_spawn_turned_back(
            CombatSide::Enemy,
            EncounterAdvantage::EnemyAmbush
        ));
        assert!(!should_spawn_turned_back(
            CombatSide::Player,
            EncounterAdvantage::Normal
        ));
        assert!(!should_spawn_turned_back(
            CombatSide::Enemy,
            EncounterAdvantage::Normal
        ));

        // Party at z = +135 facing enemy at z = -120; when ambushed (turned_back = true),
        // local +Z must point away toward +Z instead of -Z.
        let home = Vec3::new(0.0, 0.0, 135.0);
        let foe = Vec3::new(0.0, 0.0, -120.0);
        let mut tf = Transform::new();
        orient_actor_toward(&mut tf, home, effective_facing_target(home, foe, true));
        assert!(
            tf.matrix()[2][2] > 0.99,
            "ambushed party should face away (+Z), got {}",
            tf.matrix()[2][2]
        );
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn recovering_ambushed_actor_only_turns_allies_in_default_idle() {
        let data = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let def = super::super::catalog::MonsterDefinition {
            model: "101".into(),
            ..Default::default()
        };
        let party = (0..3)
            .map(|id| {
                let slot = if id == 0 { 0 } else { 3 - id as usize };
                let mut actor = Combatant::from_monster(id, slot, &def, 0.0);
                actor.side = CombatSide::Player;
                actor
            })
            .collect();
        let sim = BattleSimulation::from_combatants(
            Rc::new(crate::openpal4::gameplay::GameplayCatalog::default()),
            Rc::new(CombatCatalog::default()),
            party,
            Default::default(),
        );
        let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        for id in 0..3 {
            let actor = pres.actors.get_mut(&id).unwrap();
            actor.turned_back = true;
            orient_actor_toward(
                &mut actor.entity.transform().borrow_mut(),
                actor.home_pos,
                effective_facing_target(actor.home_pos, actor.facing_target, true),
            );
        }
        let ally = pres.actors.get_mut(&1).unwrap();
        ally.turned_back = false;
        ally.entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(0.0, 0.0, 75.0));
        pres.actors.get_mut(&0).unwrap().action_recover_timer = 0.01;
        pres.play_actor_clip(2, "Z09", Pal4ActorAnimationConfig::OneTime);
        let facing = pres.actors[&2].entity.transform().borrow().matrix()[2][2];
        pres.update(0.02, false, &sim);

        assert!(!pres.actors[&0].turned_back);
        assert!(!pres.actors[&1].turned_back);
        let ally = &pres.actors[&1];
        let transform = ally.entity.transform();
        let idle = transform.borrow();
        assert_eq!(Vec3::sub(&idle.position(), &ally.home_pos).norm(), 0.0);
        assert!((idle.matrix()[0][2] - 206.0_f32.to_radians().sin()).abs() < 1e-6);
        assert!(pres.actors[&2].turned_back);
        assert_eq!(pres.actors[&2].last_clip, "Z09");
        assert_eq!(
            pres.actors[&2].entity.transform().borrow().matrix()[2][2],
            facing
        );
    }

    #[test]
    fn orient_actor_toward_points_local_plus_z_at_target() {
        // Party member at z = +135 facing enemy line at z = -120 must have world +Z = (0, 0, -1).
        let mut party_tf = Transform::new();
        orient_actor_toward(
            &mut party_tf,
            Vec3::new(0.0, 0.0, 135.0),
            Vec3::new(0.0, 0.0, -120.0),
        );
        let party_m = party_tf.matrix();
        let party_fwd_z = party_m[2][2];
        assert!(
            party_fwd_z < -0.99,
            "party local +Z should point toward -Z (enemy), got {}",
            party_fwd_z
        );

        // Enemy at z = -120 facing party line at z = +135 must have world +Z = (0, 0, +1).
        let mut enemy_tf = Transform::new();
        orient_actor_toward(
            &mut enemy_tf,
            Vec3::new(0.0, 0.0, -120.0),
            Vec3::new(0.0, 0.0, 135.0),
        );
        let enemy_m = enemy_tf.matrix();
        let enemy_fwd_z = enemy_m[2][2];
        assert!(
            enemy_fwd_z > 0.99,
            "enemy local +Z should point toward +Z (party), got {}",
            enemy_fwd_z
        );
    }

    #[test]
    fn zi0_floating_sprites_match_pal4_dump_event_handlers() {
        assert_eq!(zi0_popup_sprite(PopupKind::Miss), Some("luokong"));
        assert_eq!(zi0_popup_sprite(PopupKind::Immune), Some("mianyi"));
        assert_eq!(zi0_popup_sprite(PopupKind::Counter), Some("fangji"));
        assert_eq!(zi0_popup_sprite(PopupKind::Damage), None);
        assert_eq!(zi0_popup_sprite(PopupKind::Heal), None);
    }

    #[test]
    fn combat_hint_game_strings_and_duration_match_pal4_dump() {
        assert_eq!(COMBAT_HINT_DURATION, 2.0);
        let mut gs = std::collections::BTreeMap::new();
        gs.insert(194, "得到%d文钱".to_string());
        gs.insert(251, "得到%s %d个".to_string());
        gs.insert(259, "怪物逃跑了！".to_string());
        gs.insert(267, "失去%d文钱".to_string());
        gs.insert(268, "偷窃失败！".to_string());
        gs.insert(269, "逃跑失败！".to_string());
        gs.insert(313, "援护".to_string());

        assert_eq!(
            format_combat_game_string_int(&gs, 194, 350, |v| format!("获得 {} 文", v)),
            "得到350文钱"
        );
        assert_eq!(
            format_combat_game_string_str_int(&gs, 251, "止血草", 1, |n, c| format!(
                "获得 {} ×{}",
                n, c
            )),
            "得到止血草 1个"
        );
        assert_eq!(
            format_combat_game_string_int(&gs, 267, 100, |v| format!("失去 {} 文", v)),
            "失去100文钱"
        );
        assert_eq!(combat_game_string(&gs, 259, "逃跑成功!"), "怪物逃跑了！");
        assert_eq!(combat_game_string(&gs, 268, "偷窃失败"), "偷窃失败！");
        assert_eq!(combat_game_string(&gs, 269, "逃跑失败"), "逃跑失败！");
        assert_eq!(combat_game_string(&gs, 313, "援护"), "援护");

        // Empty map falls back cleanly for headless/synthetic tests.
        let empty = std::collections::BTreeMap::new();
        assert_eq!(
            format_combat_game_string_int(&empty, 194, 50, |v| format!("获得 {} 文", v)),
            "获得 50 文"
        );
        assert_eq!(combat_game_string(&empty, 313, "援护"), "援护");
    }

    #[test]
    fn combat_prepare_draws_ground_before_intro_and_skips_overridden_draws() {
        use super::super::state::EncounterAdvantage;
        use EncounterAdvantage::{EnemyAmbush, Normal, PlayerSneak};
        for (seed, advantage, ground, intro, expected, state) in [
            (1, Normal, None, None, ["CA11", "CA5"], 0xc823_f683),
            (5, Normal, None, None, ["CA9", "CA4"], 0x7015_96a7),
            (8, Normal, None, None, ["CA10", "CA3"], 0x6e0a_cec2),
            (1, Normal, Some("CA20"), None, ["CA20", "CA5"], 0x0029_e2c0),
            (1, Normal, None, Some("CA6"), ["CA11", "CA6"], 0x0029_e2c0),
            (1, Normal, Some("CA20"), Some("CA6"), ["CA20", "CA6"], 1),
            (
                1,
                PlayerSneak,
                Some("CA20"),
                Some("CA6"),
                ["CA20", "CA1"],
                1,
            ),
            (
                1,
                EnemyAmbush,
                None,
                Some("CA6"),
                ["CA11", "CA2"],
                0x0029_e2c0,
            ),
        ] {
            let random = Pal4CrtRandom::new();
            *random.state() = seed;
            assert_eq!(
                [
                    select_ground_camera_eft(ground, &random),
                    select_intro_camera_eft(intro, advantage, &random),
                ],
                expected
            );
            assert_eq!(*random.state(), state);
        }
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_victory_presentation_consumes_survivor_rolls_and_keeps_camera() {
        use super::super::{catalog::MonsterDefinition, rng::CombatRng, state::BattleOutcome};

        let data = std::path::PathBuf::from(std::env::var("PAL4_ASSET_ROOT").unwrap());
        let loader = original_combat_effect_loader(&data);
        let make_actor = |id, side, hp, fled| {
            let mut actor =
                Combatant::from_monster(id, id as usize, &MonsterDefinition::default(), 0.0);
            actor.side = side;
            actor.hp = hp;
            actor.fled = fled;
            actor
        };
        let mut sim = BattleSimulation::from_combatants(
            Default::default(),
            Default::default(),
            vec![
                make_actor(0, CombatSide::Player, 1, false),
                make_actor(1, CombatSide::Player, 0, false),
                make_actor(2, CombatSide::Player, 1, true),
                make_actor(3, CombatSide::Player, 1, false),
                make_actor(4, CombatSide::Enemy, 1, false),
            ],
            Default::default(),
        );
        let mut pres = CombatPresentation::build(&sim, loader.clone(), loader.audio_engine());
        pres.eft_player.release_group();
        sim.rng = CombatRng::new(1);
        pres.on_battle_ending(BattleOutcome::Defeat, &mut sim);
        assert_eq!(sim.rng.clone().next_u32(), 3_796_174_982);
        pres.on_battle_ending(BattleOutcome::Victory, &mut sim);
        assert_eq!(sim.rng.next_u32(), 2_180_050_607);

        let player = &mut pres.eft_player;
        player.update(0.25);
        let initial_eye = player.active_camera.unwrap().eye;
        assert!(!player.has_blocking_effect());

        for _ in 0..88 {
            player.update(0.25);
            assert!(player.has_tag("victory"));
            assert!(player.active_camera.is_some());
        }
        assert!(Vec3::sub(&player.active_camera.unwrap().eye, &initial_eye).norm() > 1.0);

        player.release_group();
        assert!(!player.has_tag("victory"));
        player.update(0.25);
        assert!(player.active_camera.is_none());
    }

    #[test]
    fn command_camera_eft_matches_cb_world_manager_binary() {
        // `re_start_ui_control` (`0x53cdf0..0x53cee5`): per-hero CA15..CA18.
        assert_eq!(select_ui_control_camera_eft(0), Some("CA15"));
        assert_eq!(select_ui_control_camera_eft(1), Some("CA16"));
        assert_eq!(select_ui_control_camera_eft(2), Some("CA17"));
        assert_eq!(select_ui_control_camera_eft(3), Some("CA18"));
        assert_eq!(select_ui_control_camera_eft(4), None);

        // `ae_protect_action` (`0x53d080`) & `combat_over` (`0x53cda0`).
        assert_eq!(PROTECT_CAMERA_EFT, "CA46");
        assert_eq!(VICTORY_CAMERA_EFT, "CA47");
    }
}
