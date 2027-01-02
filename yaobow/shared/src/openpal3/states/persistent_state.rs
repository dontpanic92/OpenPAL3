use radiance::math::Vec3;
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::openpal3::combat::{lifecycle::BattleOutcome, timeline::Opening};
use crate::openpal3::completion::{
    AchievementProgress, AttackTitleEvent, CompletionSave, HEMOSTATIC_HERB_ID,
    SPIRIT_RESTORING_PILL_ID, StatusTitleThresholds, StealOutcome, WheelTitleEvent, carries_item,
    counts_for_collection_title,
};
use crate::openpal3::hockshop_buy::HockShopSnapshot;
use crate::openpal3::loaders::stats::StatsData;
use crate::openpal3::save_slots::{is_completion_slot, record_selected_slot_in, slot_count_for};
use crate::openpal3::scene::{MechanismState, RoleController, SavedSceneRole};
use crate::openpal3::task_journal::TaskJournal;
use crate::openpal3::ui::minimap::MapExploration;
use crate::openpal3::{G_STORY, comdef::IRoleController};
use crate::ydirs;
use crosscom::ComRc;
use fileformats::pal3::gdb::MagicDefinition;

use super::inventory::{InventoryState, linked_items};
use super::magic::MagicState;
use super::party::PartyState;
use super::stats::{FieldPoisonMode, Resource, StatsState};
use crate::openpal3::combat::settlement::{BattleFields, SettlementFailure};

pub const PAL3_APP_NAME: &str = "OpenPAL3";

fn deserialize_composition_skills<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<[u8; 5], D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum SavedSkills {
        Masks([u8; 5]),
        Legacy([[bool; 8]; 5]),
    }

    Ok(match SavedSkills::deserialize(deserializer)? {
        SavedSkills::Masks(masks) => masks,
        // Old slots 5 and 7 did not correspond to native lesson operands.
        SavedSkills::Legacy(roles) => roles.map(|row| {
            [(0, 0), (1, 1), (2, 7), (3, 2), (4, 3), (6, 4)]
                .into_iter()
                .filter(|&(old, _)| row[old])
                .fold(0, |mask, (_, new)| mask | (1 << new))
        }),
    })
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Weather {
    #[serde(default)]
    pub snow: bool,
    #[serde(default)]
    pub rain: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenEffects {
    #[serde(default)]
    pub effect: bool,
    #[serde(default)]
    pub frame: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MenuFeatures {
    #[serde(default)]
    pub sword: bool,
    #[serde(default)]
    pub handbook: bool,
}

fn serialize_big_map_options<S: serde::Serializer>(
    options: &[i32],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    options
        .iter()
        .map(|value| *value as u8)
        .collect::<Vec<_>>()
        .serialize(serializer)
}

fn deserialize_big_map_options<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<i32>, D::Error> {
    Ok(Vec::<u8>::deserialize(deserializer)?
        .into_iter()
        .map(i32::from)
        .collect())
}

/// Native PAL3 `0x410580` / `0x40c541..0x40c57c` exploration helper flags
/// (`6402..=6406`) and their shared 60-second timer (`0xc10cd0`, limit `0x56a6e0`).
/// PAL3A `0x40f1b9` / `0x40bf9a..0x40bfd9` uses the same flags and timer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct EncounterHelpers {
    /// Item `6402` (condition 27, `0xc04667`): disables monster sight acquisition (`0x4178a0`).
    #[serde(default)]
    pub stealth: bool,
    /// Item `6404` (condition 28, `0xc04668`): stops monster chase and returns home past `1.4 * sight_radius` (`0x417496`, `0x417850`).
    #[serde(default)]
    pub repel: bool,
    /// Item `6403` (condition 29, `0xc04669`): displays active world monster group counts (`0x40c80d`).
    #[serde(default)]
    pub sight: bool,
    /// Item `6406` (condition 30, `0xc0466a`): adds `+20.0` to party battle EXP bonus percent (`0x4ed297`).
    #[serde(default)]
    pub refining: bool,
    /// Item `6405` (condition 31, `0xc10cc1`): overrides ordinary world encounter enemy count to `6` (`0x4075b1`).
    #[serde(default)]
    pub extreme_sight: bool,
    /// Shared elapsed timer (`0xc10cd0`); resets to `0.0` on activation and clears all 5 flags at `>= 60.0`.
    #[serde(default)]
    pub timer: f32,
}

impl EncounterHelpers {
    pub const DURATION_SECONDS: f32 = 60.0;

    pub fn is_helper_item(id: u32) -> bool {
        matches!(id, 6402..=6406)
    }

    pub fn activate(&mut self, item_id: u32) -> bool {
        match item_id {
            6402 => self.stealth = true,
            6403 => self.sight = true,
            6404 => self.repel = true,
            6405 => self.extreme_sight = true,
            6406 => self.refining = true,
            _ => return false,
        }
        self.timer = 0.0;
        true
    }

    pub fn advance(&mut self, dt: f32) {
        if !dt.is_finite() || dt <= 0.0 {
            return;
        }
        self.timer += dt;
        if self.timer >= Self::DURATION_SECONDS {
            self.stealth = false;
            self.repel = false;
            self.sight = false;
            self.refining = false;
            self.extreme_sight = false;
        }
    }

    pub fn any_active(&self) -> bool {
        self.stealth || self.repel || self.sight || self.refining || self.extreme_sight
    }
}

// Live cells capture retirement at serialization, without another director tick.
type SceneRolePresence = Vec<Option<Rc<Cell<u32>>>>;

#[derive(Clone)]
pub(crate) enum SceneRoleStateBinding {
    Live(ComRc<IRoleController>),
    Restored(SavedSceneRole),
}

impl SceneRoleStateBinding {
    fn snapshot(&self) -> SavedSceneRole {
        match self {
            Self::Live(controller) => controller
                .inner::<RoleController>()
                .capture_native_role_state(),
            Self::Restored(saved) => *saved,
        }
    }
}

type SceneRoleStates = Vec<Option<SceneRoleStateBinding>>;

fn serialize_role_states<S: serde::Serializer>(
    roles: &Option<SceneRoleStates>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    roles
        .as_ref()
        .map(|roles| {
            roles
                .iter()
                .map(|role| role.as_ref().map(SceneRoleStateBinding::snapshot))
                .collect::<Vec<_>>()
        })
        .serialize(serializer)
}

fn deserialize_role_states<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<SceneRoleStates>, D::Error> {
    Ok(
        Option::<Vec<Option<SavedSceneRole>>>::deserialize(deserializer)?.map(|roles| {
            roles
                .into_iter()
                .map(|role| role.map(SceneRoleStateBinding::Restored))
                .collect()
        }),
    )
}

fn serialize_role_presence<S: serde::Serializer>(
    roles: &Option<SceneRolePresence>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    roles
        .as_ref()
        .map(|roles| {
            roles
                .iter()
                .map(|role| role.as_ref().map(|presence| presence.get() as u8))
                .collect::<Vec<_>>()
        })
        .serialize(serializer)
}

fn deserialize_role_presence<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<SceneRolePresence>, D::Error> {
    Ok(
        Option::<Vec<Option<u8>>>::deserialize(deserializer)?.map(|roles| {
            roles
                .into_iter()
                .map(|role| role.map(|presence| Rc::new(Cell::new(u32::from(presence)))))
                .collect()
        }),
    )
}

#[derive(Clone, Serialize, Deserialize)]
struct FieldPoison {
    mode: FieldPoisonMode,
    previous_position: Option<Vec3>,
    distance: f32,
    elapsed: f32,
    first_hit: bool,
}

pub(crate) const HOCKSHOP_MAX: i32 = 500_000;

#[derive(Clone, Serialize, Deserialize)]
pub struct PersistentState {
    app_name: String,
    global_vars: HashMap<i16, i32>,
    position: Vec3,
    #[serde(default)]
    nav_layer: usize,
    #[serde(default)]
    role_controlled: i32,
    party: PartyState,
    money: i32,
    #[serde(default)]
    coin_throw_total: i32,
    #[serde(default)]
    hockshop_investment: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hockshop_snapshot: Option<HockShopSnapshot>,
    #[serde(default)]
    handbook_records: Vec<u32>,
    #[serde(default)]
    achievements: AchievementProgress,
    #[serde(default)]
    compose_donate: crate::openpal3::compose_donate::History,
    #[serde(default)]
    q01_unlocked: bool,
    #[serde(default)]
    favor: [i32; 5],
    #[serde(default)]
    favor_extra: i32,
    /// Native PAL3A `0x50e7c8` (`[0xc1c314..0xc1c328]`): Five-Spirit Wheel petal charges (`0..=9`)
    /// persisted across battles and save files.
    #[serde(default)]
    five_wheel_charges: [i32; 5],
    #[serde(default)]
    battle_request_flags: [bool; 2],
    #[serde(default)]
    nimbus_casts: i32,
    #[serde(default)]
    encounter_helpers: EncounterHelpers,
    #[serde(default)]
    weather: Weather,
    #[serde(default)]
    water_magic: bool,
    #[serde(default)]
    hy_mode: Option<i32>,
    #[serde(skip)]
    hy_work: bool,
    #[serde(default)]
    screen_effects: ScreenEffects,
    #[serde(default)]
    menu_features: MenuFeatures,
    #[serde(default)]
    sword_skill: bool,
    #[serde(default)]
    sword_pages: [bool; 2],
    #[serde(default)]
    sword_cultivation: [[bool; 3]; 5],
    #[serde(default)]
    sword_cultivation_count: i32,
    #[serde(default, deserialize_with = "deserialize_composition_skills")]
    composition_skills: [u8; 5],
    #[serde(default = "super::super::composition::initial_rates")]
    pub(crate) composition_rates: [[f32; 5]; 8],
    #[serde(default, skip_serializing_if = "TaskJournal::is_empty")]
    task_journal: TaskJournal,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        serialize_with = "serialize_big_map_options",
        deserialize_with = "deserialize_big_map_options"
    )]
    big_map_options: Vec<i32>,
    #[serde(skip)]
    big_map_flags: Vec<bool>,
    /// Native PAL3 `0xDBA250..=0xDBA252` (`S_GAME_A/B/C`) minigame unlock flags saved at `0x538a8c..0x538aa6`.
    #[serde(default)]
    minigame_unlocks: [bool; 3],
    /// Native PAL3 `0xbfda44` story-mode Hide-and-Seek win count (4-tier reward table `0x40726f`).
    #[serde(default)]
    hide_and_seek_wins: u32,
    /// Native PAL3 `0xd92785` story-mode Appraisal attempted flag (persisted at `0x537e12`/`0x538b1f`).
    #[serde(default)]
    appraisal_attempted: bool,
    /// Native PAL3 `0xd92784` Appraisal win result read by SCE opcode `108` (`Get_Appr`).
    #[serde(default)]
    appraisal_won: bool,
    play_seconds: f64,
    /// Field camera view captured at save time (see [`AdventureCameraSnapshot`]).
    /// `None` for saves written before the field existed, in which case the
    /// load path falls back to the scene-type preset camera.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    camera: Option<crate::openpal3::scene::adventure_camera::AdventureCameraSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    thumbnail_png: Option<Vec<u8>>,
    stats: StatsState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    field_poison: Option<FieldPoison>,
    inventory: InventoryState,
    #[serde(default)]
    magic: MagicState,
    scene: Option<String>,
    sub_scene: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_role_presence",
        deserialize_with = "deserialize_role_presence"
    )]
    scene_role_presence: Option<SceneRolePresence>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_role_states",
        deserialize_with = "deserialize_role_states"
    )]
    scene_role_states: Option<SceneRoleStates>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    scene_monster_presence: HashMap<String, Vec<(u8, u8)>>,
    #[serde(default)]
    scene_mechanisms: HashMap<String, HashMap<u16, MechanismState>>,
    #[serde(default)]
    scene_object_visibility: HashMap<String, HashMap<u16, bool>>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    scene_object_positions: HashMap<String, HashMap<u16, Vec3>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    minimap_exploration: BTreeMap<String, MapExploration>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    scene_carry_platform_layers: HashMap<String, BTreeMap<u16, u16>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    type37_global_switch: Option<bool>,
}

impl PersistentState {
    pub fn new(app_name: String) -> Self {
        let game = if app_name == crate::GameType::PAL3A.app_name() {
            crate::GameType::PAL3A
        } else {
            crate::GameType::PAL3
        };
        let stats = if game == crate::GameType::PAL3A {
            StatsState::new_for_game(crate::GameType::PAL3A)
        } else {
            StatsState::default()
        };
        Self {
            app_name,
            global_vars: HashMap::new(),
            position: Vec3::new(0., 0., 0.),
            nav_layer: 0,
            role_controlled: 0,
            party: PartyState::default(),
            money: 0,
            coin_throw_total: 0,
            hockshop_investment: 0,
            hockshop_snapshot: None,
            handbook_records: Vec::new(),
            achievements: AchievementProgress::default(),
            compose_donate: Default::default(),
            q01_unlocked: false,
            // PAL3A's fresh-game initialization sets Wen Hui and Wang Pengxu to 20.
            favor: if game == crate::GameType::PAL3A {
                [0, 20, 20, 0, 0]
            } else {
                [0; 5]
            },
            favor_extra: 0,
            five_wheel_charges: [0; 5],
            battle_request_flags: [false; 2],
            nimbus_casts: 0,
            encounter_helpers: EncounterHelpers::default(),
            weather: Weather::default(),
            water_magic: false,
            hy_mode: None,
            hy_work: false,
            screen_effects: ScreenEffects::default(),
            menu_features: MenuFeatures::default(),
            sword_skill: false,
            sword_pages: [false; 2],
            sword_cultivation: [[false; 3]; 5],
            sword_cultivation_count: 0,
            composition_skills: [0; 5],
            composition_rates: super::super::composition::initial_rates(),
            task_journal: TaskJournal::default(),
            big_map_options: Vec::new(),
            big_map_flags: Vec::new(),
            minigame_unlocks: [false; 3],
            hide_and_seek_wins: 0,
            appraisal_attempted: false,
            appraisal_won: false,
            play_seconds: 0.0,
            camera: None,
            thumbnail_png: None,
            stats,
            field_poison: None,
            inventory: InventoryState::default(),
            magic: MagicState::new_for_game(game),
            scene: None,
            sub_scene: None,
            scene_role_presence: None,
            scene_role_states: None,
            scene_monster_presence: HashMap::new(),
            scene_mechanisms: HashMap::new(),
            scene_object_visibility: HashMap::new(),
            scene_object_positions: HashMap::new(),
            minimap_exploration: BTreeMap::new(),
            scene_carry_platform_layers: HashMap::new(),
            type37_global_switch: None,
        }
    }

    pub(crate) fn arm_field_poison(
        &mut self,
        terrain: u8,
        position: Vec3,
    ) -> Option<FieldPoisonMode> {
        let mode = match terrain {
            10 => FieldPoisonMode::HalfCurrentThenOne,
            6 => FieldPoisonMode::HalfMaximum,
            13 => FieldPoisonMode::FivePercent,
            _ => return None,
        };
        if self
            .field_poison
            .as_ref()
            .is_some_and(|poison| poison.mode == mode)
        {
            return None;
        }
        self.stats
            .set_field_poison(self.role_controlled, Some(mode));
        self.field_poison = Some(FieldPoison {
            mode,
            previous_position: Some(position),
            distance: 0.,
            elapsed: 0.,
            first_hit: true,
        });
        Some(mode)
    }

    pub(crate) fn has_field_poison(&self) -> bool {
        self.field_poison.is_some()
    }

    pub(crate) fn adventure_portrait_rgb(&self, data: &StatsData) -> i32 {
        let [mut r, mut g, mut b] = match self.field_poison.as_ref().map(|poison| poison.mode) {
            Some(FieldPoisonMode::HalfCurrentThenOne) => [0x52, 0xb6, 0x6b],
            Some(FieldPoisonMode::HalfMaximum) => [0x39, 0x9a, 0xad],
            Some(FieldPoisonMode::FivePercent) => [0xde, 0x75, 0x31],
            None => [255; 3],
        };
        let role = self.role_controlled;
        if let (Some(character), Some(maximum)) = (
            self.stats.character(role),
            self.stats.attributes(role, data),
        ) && maximum.hp > 0
            && i64::from(character.current().hp) * 4 < i64::from(maximum.hp)
        {
            [r, g, b] = if data.game() == crate::GameType::PAL3A {
                [r, g, b].map(|channel| channel * 3 / 5)
            } else {
                [r / 4, g / 5, b / 5]
            };
        }
        (r << 16) | (g << 8) | b
    }

    pub(crate) fn tick_field_poison(
        &mut self,
        position: Vec3,
        delta_sec: f32,
        data: &StatsData,
    ) -> Option<(i32, bool)> {
        let poison = self.field_poison.as_mut()?;
        let first = poison.first_hit;
        if !first {
            poison.elapsed += delta_sec;
        }
        let damage = if first || poison.elapsed >= 4. {
            poison.first_hit = false;
            poison.elapsed = 0.;
            let role = self.role_controlled;
            let current_hp = self
                .stats
                .character(role)
                .map(|character| character.current().hp);
            current_hp.filter(|_| self.party.contains(role)).map(|old| {
                let maximum = self.stats.attributes(role, data).unwrap().hp;
                let new = match poison.mode {
                    FieldPoisonMode::HalfCurrentThenOne if first => (old / 2).max(1),
                    FieldPoisonMode::HalfCurrentThenOne => old - 1,
                    FieldPoisonMode::HalfMaximum => {
                        (f64::from(old) - f64::from(maximum) * 0.5) as i32
                    }
                    FieldPoisonMode::FivePercent => {
                        old - (f64::from(maximum) * f64::from(0.05_f32)) as i32
                    }
                }
                .max(1);
                self.stats.set_resource(role, Resource::Hp, new, data);
                (new - old, first)
            })
        } else {
            None
        };
        // Native applies the frame's damage before retiring the effect on distance.
        if let Some(previous) = poison.previous_position.replace(position) {
            poison.distance += Vec3::sub(&position, &previous).norm();
        }
        if poison.distance >= 1200. {
            self.stats.set_field_poison(self.role_controlled, None);
            self.field_poison = None;
        }
        damage
    }

    fn save_directory(app_name: &str) -> PathBuf {
        ydirs::save_dir().join(app_name).join("Save")
    }

    fn ordinary_save_path(app_name: &str, directory: &Path, slot: i32) -> anyhow::Result<PathBuf> {
        anyhow::ensure!(
            !is_completion_slot(app_name, slot),
            "PAL3A completion slot is reserved"
        );
        Ok(directory.join(format!("{slot}.json")))
    }

    pub fn try_load(app_name: &str, slot: i32) -> anyhow::Result<Self> {
        let path = Self::ordinary_save_path(app_name, &Self::save_directory(app_name), slot)?;
        Self::load_from_path(app_name, &path)
    }

    pub(crate) fn load_from_path(app_name: &str, path: &std::path::Path) -> anyhow::Result<Self> {
        let content = crate::storage::read_to_string(path)?;
        let mut state: Self = serde_json::from_str(&content)?;
        anyhow::ensure!(
            state.scene.as_ref().is_some_and(|s| !s.is_empty())
                && state.sub_scene.as_ref().is_some_and(|s| !s.is_empty()),
            "Save has no scene"
        );
        state.app_name = app_name.to_owned();
        Ok(state)
    }

    pub fn try_save(&self, slot: i32) -> anyhow::Result<()> {
        self.try_save_in(&Self::save_directory(&self.app_name), slot)
    }

    pub(in crate::openpal3) fn try_save_in(
        &self,
        directory: &Path,
        slot: i32,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(slot >= 0, "Invalid save slot");
        self.save_to_path(&Self::ordinary_save_path(&self.app_name, directory, slot)?)?;
        if (1..=slot_count_for(&self.app_name)).contains(&slot) {
            if let Err(error) = record_selected_slot_in(&self.app_name, directory, slot) {
                log::warn!(
                    "Saved slot {slot}, but could not remember it for the save browser: {error}"
                );
            }
        }
        Ok(())
    }

    pub(crate) fn set_thumbnail(&mut self, png: Option<Vec<u8>>) {
        self.thumbnail_png = png;
    }

    pub(crate) fn thumbnail(&self) -> Option<&[u8]> {
        self.thumbnail_png.as_deref()
    }

    pub(crate) fn save_to_path(&self, path: &std::path::Path) -> anyhow::Result<()> {
        Self::write_save_file(path, &serde_json::to_vec_pretty(self)?)
    }

    pub(crate) fn write_save_file(path: &std::path::Path, content: &[u8]) -> anyhow::Result<()> {
        crate::storage::create_dir_all(path.parent().unwrap())?;
        let temporary = path.with_extension(format!("json.{}.tmp", crate::storage::process_id()));
        crate::storage::write(&temporary, content)?;
        if let Err(error) = crate::storage::rename(&temporary, path) {
            let _ = crate::storage::remove_file(&temporary);
            return Err(error.into());
        }
        Ok(())
    }

    pub fn save(&self, slot: i32) {
        if slot < 0 {
            return;
        }
        if let Err(error) = self.try_save(slot) {
            log::error!("Cannot save slot {slot}: {error}");
        } else {
            log::info!("Game saved");
        }
    }

    pub fn app_name(&self) -> &str {
        self.app_name.as_str()
    }

    pub(crate) fn camera_snapshot(
        &self,
    ) -> Option<crate::openpal3::scene::adventure_camera::AdventureCameraSnapshot> {
        self.camera
    }

    pub(crate) fn set_camera_snapshot(
        &mut self,
        camera: Option<crate::openpal3::scene::adventure_camera::AdventureCameraSnapshot>,
    ) {
        self.camera = camera;
    }

    pub fn set_global(&mut self, var: i16, value: i32) {
        self.global_vars.insert(var, value);
    }

    pub fn get_global(&self, var: i16) -> Option<i32> {
        self.global_vars.get(&var).and_then(|v| Some(*v))
    }

    pub fn weather(&self) -> Weather {
        self.weather
    }

    pub fn set_weather(&mut self, weather: Weather) {
        self.weather = weather;
    }

    pub fn water_magic(&self) -> bool {
        self.water_magic
    }

    pub fn set_water_magic(&mut self, enabled: bool) {
        self.water_magic = enabled;
    }

    pub fn hy_mode(&self) -> Option<i32> {
        self.hy_mode
    }

    pub fn set_hy_mode(&mut self, mode: i32) {
        if mode == 2 || self.hy_mode == Some(2) {
            self.hy_work = true;
        }
        self.hy_mode = Some(mode);
    }

    pub fn hy_work(&self) -> bool {
        self.hy_work
    }

    pub fn screen_effects(&self) -> ScreenEffects {
        self.screen_effects
    }

    pub fn set_screen_effects(&mut self, effects: ScreenEffects) {
        self.screen_effects = effects;
    }

    pub fn menu_features(&self) -> MenuFeatures {
        self.menu_features
    }

    pub fn set_menu_features(&mut self, features: MenuFeatures) {
        self.menu_features = features;
    }

    pub fn sword_skill(&self) -> bool {
        self.sword_skill
    }

    pub fn sword_page_enabled(&self, page: i32) -> bool {
        match page {
            5 => self.sword_pages[0],
            6 => self.sword_pages[1],
            _ => true,
        }
    }

    pub fn set_sword_page(&mut self, page: i32, enabled: bool) {
        match page {
            5 => self.sword_pages[0] = enabled,
            6 => self.sword_pages[1] = enabled,
            _ => {}
        }
    }

    pub fn set_sword_skill(&mut self, enabled: bool) {
        self.sword_skill = enabled;
    }

    pub fn sword_cultivation(&self, element: i32, field: i32) -> bool {
        usize::try_from(element)
            .ok()
            .zip(usize::try_from(field).ok())
            .and_then(|(element, field)| self.sword_cultivation.get(element)?.get(field).copied())
            .unwrap_or(false)
    }

    pub fn record_sword_cultivation(&mut self, element: i32, positive: bool) -> bool {
        let Ok(element) = usize::try_from(element) else {
            return false;
        };
        let Some(flags) = self.sword_cultivation.get_mut(element) else {
            return false;
        };
        flags[if positive { 1 } else { 2 }] = true;
        true
    }

    pub fn confirm_sword_cultivation(&mut self, element: i32) -> bool {
        let Ok(element) = usize::try_from(element) else {
            return false;
        };
        let Some(flags) = self.sword_cultivation.get_mut(element) else {
            return false;
        };
        self.sword_cultivation_count = (self.sword_cultivation_count.max(0) + 1).min(9);
        if !flags[1] && !flags[2] {
            return false;
        }
        flags[0] = true;
        true
    }

    pub fn fail_sword_cultivation(&mut self, element: i32) -> bool {
        let Ok(element) = usize::try_from(element) else {
            return false;
        };
        let Some(flags) = self.sword_cultivation.get_mut(element) else {
            return false;
        };
        flags[0] = false;
        self.sword_cultivation_count = (self.sword_cultivation_count - 1).max(0);
        true
    }

    pub fn sword_cultivation_count(&self) -> i32 {
        self.sword_cultivation_count
    }

    pub fn composition_skill(&self, role: i32, category: i32) -> bool {
        (0..8).contains(&category)
            && self
                .composition_skills
                .get(role as usize)
                .is_some_and(|mask| mask & (1 << category) != 0)
    }

    pub(crate) fn task_journal(&self) -> &TaskJournal {
        &self.task_journal
    }

    pub(crate) fn task_journal_mut(&mut self) -> &mut TaskJournal {
        &mut self.task_journal
    }

    pub fn set_composition_skill(&mut self, role: i32, category: i32) -> bool {
        if !(0..8).contains(&category) {
            return false;
        }
        let Some(mask) = self.composition_skills.get_mut(role as usize) else {
            return false;
        };
        *mask |= 1 << category;
        true
    }

    pub fn big_map_option(&self, id: i32) -> Option<i32> {
        usize::try_from(id)
            .ok()
            .and_then(|id| self.big_map_options.get(id).copied())
    }

    pub fn big_map_flag(&self, id: i32) -> bool {
        usize::try_from(id)
            .ok()
            .and_then(|id| self.big_map_flags.get(id).copied())
            .unwrap_or(false)
    }

    pub fn set_big_map_element(&mut self, game: crate::GameType, id: i32, option: i32) -> bool {
        let slots = match game {
            crate::GameType::PAL3 => 38,
            crate::GameType::PAL3A => 16,
            _ => return false,
        };
        let Ok(id) = usize::try_from(id) else {
            return false;
        };
        if id >= slots {
            return false;
        }
        if self.big_map_options.len() < slots {
            self.big_map_options.resize(slots, 0);
        }
        if self.big_map_flags.len() < slots {
            self.big_map_flags.resize(slots, false);
        }
        self.big_map_options[id] = option;
        self.big_map_flags[id] = option != 0;
        true
    }

    pub fn position(&mut self) -> Vec3 {
        self.position
    }

    pub fn set_position(&mut self, position: Vec3) {
        self.position = position;
    }

    pub fn nav_layer(&self) -> usize {
        self.nav_layer
    }

    pub fn set_nav_layer(&mut self, layer: usize) {
        self.nav_layer = layer;
    }

    pub fn role_controlled(&self) -> i32 {
        self.role_controlled
    }

    pub fn set_role_controlled(&mut self, role: i32) {
        if self.role_controlled != role {
            // Both native role-switch paths resume the incoming role's condition without a first hit.
            let previous_mode = self.field_poison.as_ref().map(|poison| poison.mode);
            let incoming_mode = self.stats.character(role).and_then(|c| c.field_poison());
            if incoming_mode != previous_mode {
                self.field_poison = incoming_mode.map(|mode| FieldPoison {
                    mode,
                    previous_position: None,
                    distance: 0.,
                    elapsed: 0.,
                    first_hit: false,
                });
            }
        }
        self.role_controlled = role;
    }

    pub fn party(&self) -> &PartyState {
        &self.party
    }

    pub fn party_mut(&mut self) -> &mut PartyState {
        &mut self.party
    }

    pub fn money(&self) -> i32 {
        self.money
    }

    pub fn hockshop_investment(&self) -> i32 {
        self.hockshop_investment
    }

    pub(crate) fn saved_hockshop_snapshot(&self) -> Option<&HockShopSnapshot> {
        self.hockshop_snapshot.as_ref()
    }

    pub(crate) fn hockshop_snapshot(&self) -> HockShopSnapshot {
        match self.hockshop_snapshot.as_ref() {
            Some(snapshot) if snapshot.valid_settings() => snapshot.clone(),
            Some(_) => {
                log::warn!("Ignoring HockShop save snapshot with invalid settings");
                HockShopSnapshot::default()
            }
            None => HockShopSnapshot::default(),
        }
    }

    pub(crate) fn set_hockshop_snapshot(&mut self, snapshot: HockShopSnapshot) {
        self.hockshop_snapshot = Some(snapshot);
    }

    pub fn handbook_records(&self) -> &[u32] {
        &self.handbook_records
    }

    pub(crate) fn completion_save(&self, data: &StatsData) -> anyhow::Result<CompletionSave> {
        anyhow::ensure!(
            self.app_name == crate::GameType::PAL3A.app_name(),
            "Completion saves are PAL3A only"
        );
        self.build_completion_save(|id| data.item(id).map(|item| item.category))
    }

    fn build_completion_save(
        &self,
        category: impl Fn(u32) -> Option<u8>,
    ) -> anyhow::Result<CompletionSave> {
        let mut kept = Vec::new();
        for stack in self.inventory.stacks() {
            let kind = category(stack.id)
                .ok_or_else(|| anyhow::anyhow!("Unknown completion bag item {}", stack.id))?;
            if carries_item(stack.id, kind) {
                kept.push(stack.clone());
            }
        }
        Ok(CompletionSave::new(
            self.money,
            self.play_seconds,
            InventoryState::from_stacks(kept),
            self.handbook_records.clone(),
            self.achievements.clone(),
            self.q01_unlocked(),
        ))
    }

    pub(crate) fn apply_completion_save(&mut self, save: CompletionSave) {
        self.money = save.money;
        self.play_seconds = save.play_seconds;
        self.inventory = save.inventory;
        self.handbook_records = save.handbook_records;
        self.achievements = save.achievements;
        self.q01_unlocked = save.q01_unlocked;
    }

    pub(crate) fn q01_unlocked(&self) -> bool {
        self.q01_unlocked || self.achievements.unlocks_q01()
    }

    pub(crate) fn record_combined_action_title(&mut self, id: u32) {
        if self.app_name == crate::GameType::PAL3A.app_name()
            && self.achievements.record_combined_action(id)
        {
            self.inventory.add_stack(6630, 1);
        }
    }

    pub(crate) fn record_wheel_title(&mut self, event: WheelTitleEvent, data: &StatsData) {
        if self.app_name == crate::GameType::PAL3A.app_name()
            && let Some(thresholds) = data.status_title_thresholds()
            && let Some(item) = self.achievements.record_wheel_event(event, thresholds)
        {
            self.inventory.add_stack(item, 1);
        }
    }

    pub(crate) fn record_battle_opening_title(&mut self, opening: Opening, data: &StatsData) {
        if self.app_name == crate::GameType::PAL3A.app_name()
            && let Some(thresholds) = data.status_title_thresholds()
            && let Some(item) = self.achievements.record_battle_opening(opening, thresholds)
        {
            self.inventory.add_stack(item, 1);
        }
    }

    pub(crate) fn record_npc_interaction_title(&mut self, data: &StatsData) {
        if self.app_name == crate::GameType::PAL3A.app_name()
            && let Some(thresholds) = data.status_title_thresholds()
            && let Some(item) = self.achievements.record_npc_interaction(thresholds)
        {
            self.inventory.add_stack(item, 1);
        }
    }

    pub(crate) fn record_ghost_hunt_title(&mut self, data: &StatsData) {
        if self.app_name == crate::GameType::PAL3A.app_name()
            && let Some(thresholds) = data.status_title_thresholds()
            && let Some(item) = self.achievements.record_ghost_hunt_completion(thresholds)
        {
            self.inventory.add_stack(item, 1);
        }
    }

    pub(crate) fn record_protect_title(&mut self, actions: usize, data: &StatsData) {
        if self.app_name == crate::GameType::PAL3A.app_name()
            && let Some(thresholds) = data.status_title_thresholds()
        {
            for _ in 0..actions {
                if let Some(item) = self.achievements.record_protect_action(thresholds) {
                    self.inventory.add_stack(item, 1);
                }
            }
        }
    }

    pub(crate) fn record_low_cash_title(&mut self, transactions: usize, data: &StatsData) {
        if let Some(thresholds) = data.status_title_thresholds() {
            self.record_low_cash_transactions(transactions, thresholds);
        }
    }

    pub(crate) fn record_low_cash_transactions(
        &mut self,
        transactions: usize,
        thresholds: StatusTitleThresholds,
    ) {
        if self.app_name == crate::GameType::PAL3A.app_name() {
            for _ in 0..transactions {
                if let Some(item) = self.achievements.record_low_cash_transaction(thresholds) {
                    self.inventory.add_stack(item, 1);
                }
            }
        }
    }

    pub(crate) fn record_hemostatic_herb_title(&mut self, uses: usize, data: &StatsData) {
        if self.app_name == crate::GameType::PAL3A.app_name()
            && let Some(thresholds) = data.status_title_thresholds()
        {
            for _ in 0..uses {
                if let Some(item) = self.achievements.record_hemostatic_herb_use(thresholds) {
                    self.inventory.add_stack(item, 1);
                }
            }
        }
    }

    pub(crate) fn record_spirit_restoring_pill_title(&mut self, uses: usize, data: &StatsData) {
        if self.app_name == crate::GameType::PAL3A.app_name()
            && let Some(thresholds) = data.status_title_thresholds()
        {
            for _ in 0..uses {
                if let Some(item) = self
                    .achievements
                    .record_spirit_restoring_pill_use(thresholds)
                {
                    self.inventory.add_stack(item, 1);
                }
            }
        }
    }

    pub(crate) fn record_steal_titles(&mut self, outcomes: &[StealOutcome], data: &StatsData) {
        if self.app_name != crate::GameType::PAL3A.app_name() {
            return;
        }
        if let Some(thresholds) = data.status_title_thresholds() {
            for &outcome in outcomes {
                if let Some(item) = self.achievements.record_steal(outcome, thresholds) {
                    self.inventory.add_stack(item, 1);
                }
            }
        }
    }

    pub(crate) fn record_money_heal_title(&mut self, targets: usize, data: &StatsData) {
        if self.app_name != crate::GameType::PAL3A.app_name() {
            return;
        }
        if let Some(thresholds) = data.status_title_thresholds() {
            for _ in 0..targets {
                if let Some(item) = self.achievements.record_money_heal_target(thresholds) {
                    self.inventory.add_stack(item, 1);
                }
            }
        }
    }

    pub(crate) fn record_poison_cleanse_title(&mut self, uses: usize, data: &StatsData) {
        if self.app_name != crate::GameType::PAL3A.app_name() {
            return;
        }
        if let Some(thresholds) = data.status_title_thresholds() {
            for _ in 0..uses {
                if let Some(item) = self.achievements.record_poison_cleanse_use(thresholds) {
                    self.inventory.add_stack(item, 1);
                }
            }
        }
    }

    pub(crate) fn record_attack_titles(&mut self, events: &[AttackTitleEvent], data: &StatsData) {
        if self.app_name != crate::GameType::PAL3A.app_name() {
            return;
        }
        if let Some(thresholds) = data.status_title_thresholds() {
            for &event in events {
                if let Some(item) = self.achievements.record_attack_title(event, thresholds) {
                    self.inventory.add_stack(item, 1);
                }
            }
        }
    }

    pub(crate) fn record_role_7412_title(&mut self, events: usize, data: &StatsData) {
        if self.app_name != crate::GameType::PAL3A.app_name() {
            return;
        }
        if let Some(thresholds) = data.status_title_thresholds() {
            for _ in 0..events {
                if let Some(item) = self.achievements.record_role_7412_zero_hp(thresholds) {
                    self.inventory.add_stack(item, 1);
                }
            }
        }
    }

    pub(crate) fn record_imbibe_victory_title(
        &mut self,
        marked_enemies: usize,
        thresholds: StatusTitleThresholds,
    ) {
        if self.app_name != crate::GameType::PAL3A.app_name() {
            return;
        }
        for _ in 0..marked_enemies {
            if let Some(item) = self.achievements.record_imbibe_victory(thresholds) {
                self.inventory.add_stack(item, 1);
            }
        }
    }

    pub(crate) fn record_victory_streak_title(
        &mut self,
        outcome: BattleOutcome,
        thresholds: StatusTitleThresholds,
    ) {
        if self.app_name != crate::GameType::PAL3A.app_name() {
            return;
        }
        match outcome {
            BattleOutcome::Victory => {
                if let Some(item) = self.achievements.record_victory_streak(thresholds) {
                    self.inventory.add_stack(item, 1);
                }
            }
            BattleOutcome::Defeat => self.achievements.reset_victory_streak(),
            BattleOutcome::Other => {}
        }
    }

    pub(crate) fn last_title_item_id(&self) -> u32 {
        if self.app_name != crate::GameType::PAL3A.app_name() {
            return 0;
        }
        self.achievements.last_title_item_id()
    }

    pub(crate) fn award_status_titles(&mut self, data: &StatsData) {
        if self.app_name != crate::GameType::PAL3A.app_name() {
            return;
        }
        let Some(thresholds) = data.status_title_thresholds() else {
            return;
        };
        let roles = std::array::from_fn(|role| {
            self.stats
                .character(role as i32)
                .map_or_else(Default::default, |character| {
                    (character.level(), character.base())
                })
        });
        for (index, item) in thresholds.awards(
            roles,
            self.favor,
            self.money,
            self.play_seconds,
            self.collection_title_count(data),
            self.compose_donate.completed_title(),
        ) {
            if self.achievements.earn_title(index) {
                self.inventory.add_stack(item, 1);
                if index == 44 {
                    self.inventory
                        .add_stack(StatusTitleThresholds::EMPLOYEE_CARD, 1);
                }
            }
        }
        let (index, item) = StatusTitleThresholds::SPELL_MASTERY_TITLE;
        if self.magic.lead_has_mastered_title_spells(data) && self.achievements.earn_title(index) {
            self.inventory.add_stack(item, 1);
        }
        for item in self.achievements.earn_prerequisite_titles() {
            self.inventory.add_stack(item, 1);
        }
    }

    pub(crate) fn compose_donate(&self) -> &crate::openpal3::compose_donate::History {
        &self.compose_donate
    }

    pub(crate) fn compose_donate_mut(&mut self) -> &mut crate::openpal3::compose_donate::History {
        &mut self.compose_donate
    }

    fn collection_title_count(&self, data: &StatsData) -> usize {
        // Retail temporarily merges six equipment slots per role into the bag.
        // Count that union without changing live quantities or stack order.
        let equipped = (0..5)
            .filter_map(|role| self.stats.character(role))
            .flat_map(|character| character.equipment().iter().flatten().copied());
        self.inventory
            .stacks()
            .iter()
            .map(|stack| stack.id)
            .chain(equipped)
            .filter(|&id| {
                data.item(id)
                    .is_some_and(|item| counts_for_collection_title(item.category))
            })
            .collect::<HashSet<_>>()
            .len()
    }

    pub fn unlock_handbook(&mut self, id: u32) -> bool {
        if id == 0 || self.handbook_records.contains(&id) {
            return false;
        }
        self.handbook_records.push(id);
        true
    }

    pub(crate) fn invest_hockshop(&mut self, amount: i32) -> bool {
        let max = self
            .money
            .max(0)
            .min((HOCKSHOP_MAX - self.hockshop_investment.max(0)).max(0));
        if amount <= 0 || amount > max {
            return false;
        }
        self.hockshop_investment += amount;
        self.add_money(-amount);
        true
    }

    pub fn play_seconds(&self) -> i32 {
        self.play_seconds as i32
    }

    pub fn advance_play_time(&mut self, delta_sec: f32) {
        if delta_sec.is_finite() && delta_sec > 0.0 {
            self.play_seconds += f64::from(delta_sec);
        }
    }

    pub fn add_money(&mut self, amount: i32) {
        // Native 0x40fc90 adds signed 32-bit values before clamping below zero.
        self.money = self.money.wrapping_add(amount).max(0);
    }

    pub(in crate::openpal3) fn coin_throw_total(&self) -> i32 {
        self.coin_throw_total
    }

    pub(in crate::openpal3) fn pay_coin_throw(
        &mut self,
        stake: super::super::coin_throw::Stake,
    ) -> Option<i32> {
        let gold = stake.gold();
        if self.app_name != crate::GameType::PAL3.app_name() || self.money < gold {
            return None;
        }
        let total = self.coin_throw_total.checked_add(gold)?;
        self.money -= gold;
        self.coin_throw_total = total;
        Some(total)
    }

    pub fn add_favor(&mut self, role: i32, amount: i32) {
        if role == 5 {
            self.favor_extra = self.favor_extra.wrapping_add(amount);
        } else if let Some(value) = usize::try_from(role)
            .ok()
            .and_then(|role| self.favor.get_mut(role))
        {
            // Original 0x40eb10 performs an unclamped signed addition.
            *value = value.wrapping_add(amount);
        }
    }

    pub fn favor(&self, role: i32) -> i32 {
        if role == 5 {
            self.favor_extra
        } else {
            usize::try_from(role)
                .ok()
                .and_then(|role| self.favor.get(role))
                .copied()
                .unwrap_or(0)
        }
    }

    pub fn favorite(&self, game: crate::GameType) -> i32 {
        let excluded = if game == crate::GameType::PAL3A { 2 } else { 4 };
        let mut selected = 1;
        let mut highest = -10_000;
        for role in 1..=5 {
            if role == excluded {
                continue;
            }
            let value = self.favor(role);
            if value > highest {
                selected = role;
                highest = value;
            }
        }
        selected
    }

    pub fn stats(&self) -> &StatsState {
        &self.stats
    }

    pub fn magic(&self) -> &MagicState {
        &self.magic
    }

    pub fn magic_mut(&mut self) -> &mut MagicState {
        &mut self.magic
    }

    pub(crate) fn field_magic_scope(spell: &MagicDefinition) -> i32 {
        if spell.kind > 3 || spell.spec_effect != 0 || spell.qi_cost < 0 || spell.mp_cost < 0 {
            return 0;
        }
        let hp_heal = spell.resource_amounts[0] > 0
            && spell.resource_amounts[1..]
                .iter()
                .all(|&amount| amount == 0)
            && spell.conditions.iter().all(|&condition| condition == 0);
        if spell.prerequisite == 10 {
            return if hp_heal
                && spell.target_mode == 2
                && spell.prerequisite_mode == 0
                && spell.prerequisite_value >= 0
                && spell.mp_cost == 0
            {
                2
            } else {
                0
            };
        }
        if spell.prerequisite != -1 {
            return 0;
        }
        let poison_cure = spell.resource_amounts.iter().all(|&amount| amount == 0)
            && spell.conditions[..5]
                .iter()
                .any(|&condition| condition >= 2)
            && spell.conditions[..5]
                .iter()
                .all(|&condition| condition == 0 || condition >= 2)
            && spell.conditions[5..]
                .iter()
                .all(|&condition| condition == 0);
        let revive = spell.target_mode == 1
            && spell.conditions[24] == 2
            && spell.conditions[..24]
                .iter()
                .all(|&condition| condition == 0)
            && spell.resource_amounts[0] > 0
            && spell.resource_amounts[1] == 0
            && spell.resource_amounts[2] >= 0
            && spell.resource_amounts[3..]
                .iter()
                .all(|&amount| amount == 0);
        if !hp_heal && !poison_cure && !revive {
            return 0;
        }
        match spell.target_mode {
            1 | 2 => i32::from(spell.target_mode),
            _ => 0,
        }
    }

    fn field_magic_scores(
        &self,
        caster: i32,
        spell: &MagicDefinition,
        data: &StatsData,
    ) -> [i32; 5] {
        let mut scores = [0; 5];
        if Self::field_magic_scope(spell) == 0
            || !self.party.contains(caster)
            || spell.usable_by.get(caster as usize) != Some(&true)
            || self.magic.progress(caster, spell.id).is_none()
        {
            return scores;
        }
        let Some(character) = self.stats.character(caster) else {
            return scores;
        };
        let current = character.current();
        if current.qi < spell.qi_cost || current.mp < spell.mp_cost {
            return scores;
        }
        let money_heal =
            (spell.prerequisite == 10).then(|| field_money_heal_limit(character.level()));
        for role in self.party.members() {
            let character = self.stats.character(role).unwrap();
            scores[role as usize] = if spell.resource_amounts[0] > 0 {
                let maximum = self.stats.attributes(role, data).unwrap();
                let current = character.current();
                let hp_deficit = maximum.hp - current.hp;
                let mp_deficit = if spell.resource_amounts[2] > 0 {
                    maximum.mp - current.mp
                } else {
                    0
                };
                money_heal.map_or(hp_deficit + mp_deficit, |limit| hp_deficit.min(limit))
            } else {
                // Native eligibility sums the matching counters, not missing HP.
                spell.conditions[..5]
                    .iter()
                    .enumerate()
                    .filter(|&(_, &condition)| condition >= 2)
                    .map(|(index, _)| character.menu_poison(index))
                    .sum()
            };
        }
        if money_heal.is_some()
            && (self.money <= 0
                || scores.into_iter().map(i64::from).sum::<i64>() > i64::from(self.money))
        {
            scores.fill(0);
        }
        scores
    }

    pub(crate) fn field_magic_targets(
        &self,
        caster: i32,
        spell: &MagicDefinition,
        data: &StatsData,
    ) -> i32 {
        self.field_magic_scores(caster, spell, data)
            .into_iter()
            .enumerate()
            .fold(
                0,
                |mask, (role, score)| if score > 0 { mask | (1 << role) } else { mask },
            )
    }

    pub(crate) fn field_magic_target(
        &self,
        caster: i32,
        spell: &MagicDefinition,
        data: &StatsData,
    ) -> Option<i32> {
        self.field_magic_scores(caster, spell, data)
            .into_iter()
            .enumerate()
            .filter(|&(_, score)| score > 0)
            .max_by_key(|&(role, score)| (score, -(role as i32)))
            .map(|(role, _)| {
                if spell.target_mode == 2 {
                    -1
                } else {
                    role as i32
                }
            })
    }

    pub(crate) fn cast_field_magic(
        &mut self,
        caster: i32,
        target: i32,
        spell: &MagicDefinition,
        data: &StatsData,
        mut draw: impl FnMut() -> u16,
    ) -> bool {
        let eligible = self.field_magic_targets(caster, spell, data);
        let mask = match (Self::field_magic_scope(spell), target) {
            (1, 0..=4) => eligible & (1 << target),
            (2, -1) => eligible,
            _ => 0,
        };
        let money_heal = spell.prerequisite == 10;
        // The menu checks the summed recovery; settlement additionally checks GDB +0x2c0.
        if mask == 0 || (money_heal && self.money < spell.prerequisite_value) {
            return false;
        }
        let level = self.stats.character(caster).unwrap().level();
        // PAL3A 0x4862c3 adds one for single targets; its party loop 0x486553 does not.
        let effect_level = level.saturating_add(i32::from(
            data.game() == crate::GameType::PAL3A && spell.target_mode == 1,
        ));
        let mut money_cost = 0;
        for role in 0..5 {
            if mask & (1 << role) != 0 {
                if spell.resource_amounts[0] > 0 {
                    let current = self.stats.character(role).unwrap().current();
                    let heal = if money_heal {
                        let missing = self.stats.attributes(role, data).unwrap().hp - current.hp;
                        let heal = field_money_heal_limit(level).min(missing);
                        money_cost += heal;
                        heal
                    } else {
                        field_magic_recovery(spell.resource_amounts[0], effect_level, &mut draw)
                    };
                    self.stats.set_resource(
                        role,
                        Resource::Hp,
                        current.hp.saturating_add(heal),
                        data,
                    );
                    if spell.resource_amounts[2] > 0 {
                        let recovery = field_magic_recovery(
                            spell.resource_amounts[2],
                            effect_level,
                            &mut draw,
                        );
                        self.stats.set_resource(
                            role,
                            Resource::Mp,
                            current.mp.saturating_add(recovery),
                            data,
                        );
                    }
                } else {
                    // The native leader callback resets the active terrain event and all five bytes.
                    let leader = role == self.role_controlled;
                    for (index, &condition) in spell.conditions[..5].iter().enumerate() {
                        if leader || condition >= 2 {
                            self.stats.set_poison(role, index, 0);
                        }
                    }
                    if leader
                        || self
                            .stats
                            .character(role)
                            .and_then(|c| c.field_poison())
                            .is_some_and(|mode| spell.conditions[mode as usize] >= 2)
                    {
                        self.stats.set_field_poison(role, None);
                    }
                    if leader {
                        self.field_poison = None;
                    }
                }
            }
        }
        if money_heal {
            self.add_money(-money_cost);
        }
        let current = self.stats.character(caster).unwrap().current();
        self.stats
            .set_resource(caster, Resource::Qi, current.qi - spell.qi_cost, data);
        self.stats
            .set_resource(caster, Resource::Mp, current.mp - spell.mp_cost, data);
        self.magic.record_spell_use(caster as usize, spell.id);
        self.magic.refresh_spell_learning(caster, level, data);
        true
    }

    pub fn stats_mut(&mut self) -> &mut StatsState {
        &mut self.stats
    }

    pub fn inventory(&self) -> &InventoryState {
        &self.inventory
    }

    pub(crate) fn battle_request_flags(&self) -> [bool; 2] {
        self.battle_request_flags
    }

    pub(crate) fn set_battle_request_flag(&mut self, second: bool, enabled: bool) {
        self.battle_request_flags[usize::from(second)] = enabled;
    }

    pub fn five_wheel_charges(&self) -> [i32; 5] {
        self.five_wheel_charges
    }

    pub fn set_five_wheel_charges(&mut self, charges: [i32; 5]) {
        for (dst, val) in self.five_wheel_charges.iter_mut().zip(charges) {
            *dst = val.clamp(0, 9);
        }
    }

    pub(crate) fn nimbus_casts(&self) -> i32 {
        self.nimbus_casts
    }

    pub(crate) fn record_nimbus_casts(&mut self, casts: i32) {
        self.nimbus_casts = self.nimbus_casts.wrapping_add(casts);
    }

    pub(crate) fn inventory_mut(&mut self) -> &mut InventoryState {
        &mut self.inventory
    }

    pub(crate) fn battle_fields(&self) -> BattleFields {
        BattleFields {
            stats: self.stats.clone(),
            magic: self.magic.clone(),
            inventory: self.inventory.clone(),
            money: self.money,
            favor: self.favor,
            members: std::array::from_fn(|role| self.party.contains(role as i32)),
            strategies: self.party.strategies,
        }
    }

    pub(crate) fn commit_battle_fields(
        &mut self,
        expected: &BattleFields,
        next: BattleFields,
    ) -> Result<(), SettlementFailure> {
        if self.battle_fields() != *expected {
            return Err(SettlementFailure::StaleWorld);
        }
        self.stats = next.stats;
        self.magic = next.magic;
        self.inventory = next.inventory;
        self.money = next.money;
        self.favor = next.favor;
        self.party.strategies = next.strategies;
        Ok(())
    }

    pub(crate) fn set_battle_money(&mut self, money: i32) {
        self.money = money;
    }
    pub(crate) fn set_battle_favor(&mut self, role: usize, favor: i32) {
        self.favor[role] = favor;
    }

    pub(crate) fn consume_world_item(&mut self, id: u32) -> bool {
        if !self.inventory.contains(id) {
            return false;
        }
        self.inventory.remove_one(id);
        true
    }

    pub fn can_equip_item(&self, role: i32, slot: i32, id: i32, data: &StatsData) -> bool {
        if !self.party.contains(role) || !(0..6).contains(&slot) {
            return false;
        }
        let current = self.stats.character(role).unwrap().equipment()[slot as usize];
        if id == 0 {
            return current.is_some();
        }
        let Some(item) = data.item(id as u32) else {
            return false;
        };
        item.category == [7, 8, 9, 10, 10, 11][slot as usize]
            && item.usable_by[role as usize]
            && self.inventory.contains(item.id)
            && current != Some(item.id)
    }

    pub fn equip_item(&mut self, role: i32, slot: i32, id: i32, data: &StatsData) -> bool {
        if !self.can_equip_item(role, slot, id, data) {
            return false;
        }
        let previous = self.stats.character(role).unwrap().equipment()[slot as usize];
        // Native 0x494880 swaps bag copies without SCE's automatic weapons or linked-item cleanup.
        if id != 0 {
            self.inventory.remove_one(id as u32);
        }
        self.stats.set_equipment(
            role,
            slot as usize,
            if id == 0 { None } else { Some(id as u32) },
            data,
        );
        if let Some(previous) = previous {
            self.inventory.add_stack(previous, 1);
        }
        true
    }

    pub fn encounter_helpers(&self) -> EncounterHelpers {
        self.encounter_helpers
    }

    pub fn minigame_unlocks(&self) -> [bool; 3] {
        self.minigame_unlocks
    }

    pub fn minigame_unlocked(&self, kind: crate::openpal3::minigames::MinigameKind) -> bool {
        self.minigame_unlocks[kind.index()]
    }

    pub fn unlock_minigame(&mut self, kind: crate::openpal3::minigames::MinigameKind) {
        self.minigame_unlocks[kind.index()] = true;
    }

    pub fn hide_and_seek_wins(&self) -> u32 {
        self.hide_and_seek_wins
    }

    pub fn increment_hide_and_seek_wins(&mut self) {
        self.hide_and_seek_wins = self.hide_and_seek_wins.saturating_add(1);
    }

    pub fn appraisal_attempted(&self) -> bool {
        self.appraisal_attempted
    }

    pub fn set_appraisal_attempted(&mut self, attempted: bool) {
        self.appraisal_attempted = attempted;
    }

    pub fn appraisal_won(&self) -> bool {
        self.appraisal_won
    }

    pub fn set_appraisal_won(&mut self, won: bool) {
        self.appraisal_won = won;
    }

    pub fn advance_encounter_helpers(&mut self, dt: f32) {
        self.encounter_helpers.advance(dt);
    }

    pub fn item_use_scope(&self, id: i32, data: &StatsData) -> i32 {
        let Some(item) = data.item(id as u32) else {
            return 0;
        };
        let is_spell_book = spell_book_magic_id(item.use_kind).is_some();
        let is_encounter_helper = EncounterHelpers::is_helper_item(item.id);
        if !matches!(item.category, 1 | 3)
            || item.use_context & 2 == 0
            || !matches!(item.use_scope, 1 | 2)
            || (!matches!(item.use_kind, 0 | 12..=15) && !is_spell_book && !is_encounter_helper)
            || (is_spell_book && item.use_scope != 1)
            || (is_encounter_helper && item.use_scope != 2)
            || (!is_encounter_helper && item.conditions[27..].iter().any(|&effect| effect != 0))
        {
            return 0;
        }
        item.use_scope as i32
    }

    pub fn can_use_item(&self, role: i32, id: i32, data: &StatsData) -> bool {
        if !self.inventory.contains(id as u32) {
            return false;
        }
        let scope = self.item_use_scope(id, data);
        let Some(item) = data.item(id as u32) else {
            return false;
        };
        if EncounterHelpers::is_helper_item(item.id) {
            return scope == 2 && role == -1;
        }
        if let Some(spell_id) = spell_book_magic_id(item.use_kind) {
            if scope != 1 || !self.party.contains(role) {
                return false;
            }
            let Some(index) = usize::try_from(role).ok().filter(|&r| r < 5) else {
                return false;
            };
            let Some(def) = data.magic(spell_id) else {
                return false;
            };
            return matches!(def.kind, 0..=3)
                && def.usable_by[index]
                && self.magic.progress(role, spell_id).is_none();
        }
        match scope {
            1 => self.party.contains(role) && self.stats.item_applies(role, item, data),
            2 if role == -1 => self
                .party
                .members()
                .any(|role| self.stats.item_applies(role, item, data)),
            _ => false,
        }
    }

    pub fn use_item(&mut self, role: i32, id: i32, data: &StatsData) -> bool {
        if !self.can_use_item(role, id, data) {
            return false;
        }
        let item = data.item(id as u32).unwrap();
        if EncounterHelpers::is_helper_item(item.id) {
            if !self.encounter_helpers.activate(item.id) {
                return false;
            }
            self.inventory.remove_one(item.id);
            return true;
        }
        if let Some(spell_id) = spell_book_magic_id(item.use_kind) {
            if !self.magic.learn(role, spell_id, data) {
                return false;
            }
            self.inventory.remove_one(item.id);
            return true;
        }
        let cured_leader = (item.use_scope == 2 || role == self.role_controlled)
            && self.field_poison.as_ref().is_some_and(|poison| {
                self.stats
                    .character(self.role_controlled)
                    .is_some_and(|character| character.field_poison() == Some(poison.mode))
                    && item.conditions[poison.mode as usize] >= 2
            });
        match item.id {
            HEMOSTATIC_HERB_ID => self.record_hemostatic_herb_title(1, data),
            SPIRIT_RESTORING_PILL_ID => self.record_spirit_restoring_pill_title(1, data),
            _ => {}
        }
        if item.use_scope == 2 {
            for role in self.party.members() {
                if self.stats.item_applies(role, item, data) {
                    self.stats.apply_item(role, item, data);
                }
            }
        } else {
            self.stats.apply_item(role, item, data);
        }
        if cured_leader {
            self.field_poison = None;
        }
        self.inventory.remove_one(item.id);
        true
    }

    pub fn grant_world_item(&mut self, item_id: i32, data: &StatsData) -> bool {
        // Native pickup 0x42bef0 adds directly to the bag, without SCE grant side effects.
        let id = item_id as u32;
        if data.item(id).is_none() {
            return false;
        }
        self.inventory.add_stack(id, 1);
        true
    }

    pub fn add_item(&mut self, item_id: i32, count: i32, data: &StatsData) -> bool {
        let id = item_id as u32;
        let Some(item) = data.item(id) else {
            return false;
        };
        // Native AddItem auto-equips only weapons usable by Jing Tian.
        if data.game() == crate::GameType::PAL3 && item.category == 11 && item.usable_by[0] {
            let current = self.stats.character(0).unwrap().equipment()[5];
            let equipped = match current {
                Some(6603) => {
                    self.inventory.add_stack(id, count);
                    6603
                }
                // While Zhenyaojian is equipped, other grants are discarded except Mojian.
                Some(6602) if id != 6603 => 6602,
                _ => {
                    if let Some(previous) = current {
                        self.inventory.add_stack(previous, 1);
                    }
                    id
                }
            };
            self.stats.set_jingtian_weapon(equipped, data);
        } else {
            self.inventory.add_stack(id, count);
            for &linked in linked_items(id, data.game()) {
                self.inventory.add_stack(linked, 1);
            }
        }
        true
    }

    pub fn remove_item(&mut self, item_id: i32, data: &StatsData) -> bool {
        let id = item_id as u32;
        if data.item(id).is_none() {
            return false;
        }
        self.stats.remove_equipped_item(id, 0..6);
        self.inventory.remove_one(id);
        if data.game() == crate::GameType::PAL3 {
            for &linked in linked_items(id, data.game()) {
                self.inventory.remove_one(linked);
            }
            // The extra earth-pearl consumable (6427) is removed only from the bag.
            for &linked in linked_items(id, data.game()).iter().take(1) {
                self.stats.remove_equipped_item(linked, 3..5);
            }
        }
        true
    }

    pub(crate) fn give_cloth(&mut self, data: &StatsData) -> Option<(i32, String)> {
        for (index, id) in [6308, 6309, 6310].into_iter().enumerate() {
            if self.inventory.contains(id) {
                let Some(item) = data.item(id) else {
                    log::warn!("GiveCloth: missing metadata for inventory item {id}");
                    continue;
                };
                self.inventory.remove_stack(id);
                return Some((index as i32, item.name.clone()));
            }
        }
        None
    }

    pub fn restore_attribute(&mut self, role_id: i32, selector: i32, data: &StatsData) -> bool {
        let Ok(resource) = Resource::try_from(selector) else {
            return false;
        };
        // FullRoleAtt truncates role IDs to u16; 6 selects current party members.
        let role_id = i32::from(role_id as u16);
        if role_id == 6 {
            for role in self.party.members() {
                self.stats.restore_resource(role, resource, data);
            }
            true
        } else {
            self.stats.restore_resource(role_id, resource, data)
        }
    }

    pub fn restore_team_attributes(&mut self, data: &StatsData) {
        for selector in 0..3 {
            self.restore_attribute(6, selector, data);
        }
    }

    pub(crate) fn settle_inn_rest(&mut self, data: &StatsData, price: i32) {
        self.restore_attribute(6, 0, data);
        self.restore_attribute(6, 2, data);
        self.add_money(-price);
        match self.get_global(G_STORY) {
            Some(11101) => self.set_global(G_STORY, 11200),
            Some(120301) => self.set_global(G_STORY, 120302),
            _ => {}
        }
    }

    pub fn average_level(&mut self, role_id: i32, offset: i32, data: &StatsData) -> bool {
        let has_others = self.party.members().any(|role| role != role_id);
        if !self.stats.average_level(&self.party, role_id, offset, data) {
            return false;
        }
        if has_others {
            let level = self.stats.character(role_id).unwrap().level();
            self.magic.learn_from_script_level(role_id, level, data);
        }
        true
    }

    pub fn advance_level(&mut self, role_id: i32, data: &StatsData) -> bool {
        if !self.stats.advance_level(role_id, data) {
            return false;
        }
        let level = self.stats.character(role_id).unwrap().level();
        self.magic.learn_after_level_up(role_id, level, data);
        true
    }

    pub(crate) fn apply_pal3a_chest_experience(
        &mut self,
        role: i32,
        percent: i32,
        data: &StatsData,
    ) -> i32 {
        let experience = self.stats.chest_experience(role, percent, data);
        if experience <= 0 || !self.stats.add_experience(role, experience) {
            return 0;
        }
        let Some(character) = self.stats.character(role) else {
            return 0;
        };
        let target = data.level_for_experience(character.experience());
        while self
            .stats
            .character(role)
            .is_some_and(|character| character.level() < target)
        {
            self.advance_level(role, data);
        }
        experience
    }

    pub fn set_scene_name(&mut self, scene: String, sub_scene: String) {
        // Even a same-map cached reentry reconstructs actors from authored defaults.
        self.scene_role_presence = None;
        self.scene_role_states = None;
        self.scene = Some(scene);
        self.sub_scene = Some(sub_scene);
    }

    pub fn scene_name(&self) -> Option<String> {
        self.scene.clone()
    }

    pub fn sub_scene_name(&self) -> Option<String> {
        self.sub_scene.clone()
    }

    pub(crate) fn scene_role_presence(&self) -> Option<&[Option<Rc<Cell<u32>>>]> {
        self.scene_role_presence.as_deref()
    }

    pub(crate) fn bind_scene_role_presence(&mut self, roles: SceneRolePresence) {
        self.scene_role_presence = Some(roles);
    }

    pub(crate) fn scene_role_states(&self) -> Option<Vec<Option<SavedSceneRole>>> {
        self.scene_role_states.as_ref().map(|roles| {
            roles
                .iter()
                .map(|role| role.as_ref().map(SceneRoleStateBinding::snapshot))
                .collect()
        })
    }

    pub(crate) fn bind_scene_role_states(&mut self, roles: SceneRoleStates) {
        self.scene_role_states = Some(roles);
    }

    pub(crate) fn scene_monster_presence(&self, scene: &str, block: &str) -> &[(u8, u8)] {
        self.scene_monster_presence
            .get(&format!("{scene}/{block}").to_ascii_lowercase())
            .map_or(&[], Vec::as_slice)
    }

    pub(crate) fn set_scene_monster_presence(
        &mut self,
        scene: &str,
        block: &str,
        presence: Vec<(u8, u8)>,
    ) {
        let key = format!("{scene}/{block}").to_ascii_lowercase();
        if presence.is_empty() {
            self.scene_monster_presence.remove(&key);
        } else {
            self.scene_monster_presence.insert(key, presence);
        }
    }

    pub fn mechanism_states(
        &self,
        scene: &str,
        sub_scene: &str,
    ) -> Option<&HashMap<u16, MechanismState>> {
        self.scene_mechanisms
            .get(&format!("{}/{}", scene, sub_scene).to_lowercase())
    }

    pub fn set_mechanism_states(
        &mut self,
        scene: &str,
        sub_scene: &str,
        states: HashMap<u16, MechanismState>,
    ) {
        self.scene_mechanisms
            .insert(format!("{}/{}", scene, sub_scene).to_lowercase(), states);
    }

    pub(crate) fn toggle_scene_switch(
        &mut self,
        scene: &str,
        sub_scene: &str,
        id: u16,
    ) -> Option<u8> {
        let state = self
            .scene_mechanisms
            .get_mut(&format!("{scene}/{sub_scene}").to_lowercase())?
            .get_mut(&id)?;
        state.switched = u8::from(state.switched == 0);
        Some(state.switched)
    }

    pub fn type37_global_switch(&self) -> Option<bool> {
        self.type37_global_switch
    }

    pub fn set_type37_global_switch(&mut self, enabled: Option<bool>) {
        self.type37_global_switch = enabled;
    }

    pub(crate) fn minimap_exploration(
        &mut self,
        scene: &str,
        sub_scene: &str,
    ) -> &mut MapExploration {
        self.minimap_exploration
            .entry(format!("{scene}/{sub_scene}").to_ascii_lowercase())
            .or_default()
    }

    pub(crate) fn script_object_positions(
        &self,
        scene: &str,
        sub_scene: &str,
    ) -> Option<&HashMap<u16, Vec3>> {
        self.scene_object_positions
            .get(&format!("{scene}/{sub_scene}").to_lowercase())
    }

    pub(crate) fn set_script_object_positions(
        &mut self,
        scene: &str,
        sub_scene: &str,
        positions: HashMap<u16, Vec3>,
    ) {
        let key = format!("{scene}/{sub_scene}").to_lowercase();
        if positions.is_empty() {
            self.scene_object_positions.remove(&key);
        } else {
            self.scene_object_positions.insert(key, positions);
        }
    }

    pub fn object_visibility(&self, scene: &str, sub_scene: &str) -> Option<&HashMap<u16, bool>> {
        self.scene_object_visibility
            .get(&format!("{}/{}", scene, sub_scene).to_lowercase())
    }

    pub(crate) fn carry_platform_layers(
        &self,
        scene: &str,
        sub_scene: &str,
    ) -> Option<&BTreeMap<u16, u16>> {
        self.scene_carry_platform_layers
            .get(&format!("{scene}/{sub_scene}").to_lowercase())
    }

    pub(crate) fn set_carry_platform_layers(
        &mut self,
        scene: &str,
        sub_scene: &str,
        layers: BTreeMap<u16, u16>,
    ) {
        let key = format!("{scene}/{sub_scene}").to_lowercase();
        if layers.is_empty() {
            self.scene_carry_platform_layers.remove(&key);
        } else {
            self.scene_carry_platform_layers.insert(key, layers);
        }
    }

    pub fn set_object_visibility(
        &mut self,
        scene: &str,
        sub_scene: &str,
        visibility: HashMap<u16, bool>,
    ) {
        self.scene_object_visibility.insert(
            format!("{}/{}", scene, sub_scene).to_lowercase(),
            visibility,
        );
    }
}

fn field_money_heal_limit(level: i32) -> i32 {
    // PAL3 0x48920e / PAL3A 0x4860cc, independent of the GDB base HP amount.
    level.saturating_mul(2).saturating_add(40)
}

fn field_magic_recovery(amount: i16, level: i32, draw: &mut impl FnMut() -> u16) -> i32 {
    // Both originals scale the signed amount in x87, then truncate; field use ignores resource modes.
    let base = (f64::from(level) * f64::from(0.05_f32) * f64::from(amount) * 1.5) as i32;
    field_heal_variance(base, draw)
}

fn field_heal_variance(base: i32, draw: &mut impl FnMut() -> u16) -> i32 {
    // Both originals store the spread as f32 before x87 FISTP.
    let spread = ((f64::from(base) * f64::from(0.1_f32)) as f32).round_ties_even() as i32;
    if spread == 0 {
        return 0;
    }
    let magnitude = i32::from(draw()) % spread;
    if draw() % 1024 >= 512 {
        base.saturating_add(magnitude)
    } else {
        base - magnitude
    }
}

#[cfg(test)]
#[test]
fn field_magic_variance_matches_native_rounding_and_sign_boundaries() {
    for base in [0, 5] {
        assert_eq!(
            field_heal_variance(base, &mut || panic!("zero spread drew RNG")),
            0
        );
    }
    for (sign, expected) in [(511, 37), (512, 43)] {
        let mut draws = [7, sign].into_iter();
        assert_eq!(
            field_heal_variance(40, &mut || draws.next().unwrap()),
            expected
        );
        assert_eq!(draws.next(), None);
    }
}

fn spell_book_magic_id(use_kind: u8) -> Option<u32> {
    // PAL3 0x49cacd..0x49cd43 / 0x49d900..0x49de50;
    // PAL3A 0x496e7b..0x4971f0 / 0x4977f1..0x497b8d.
    // scroll actions 7..=11 teach the five starter elemental spells.
    match use_kind {
        7 => Some(306),  // water (6409)
        8 => Some(311),  // fire  (6410)
        9 => Some(301),  // wind  (6411)
        10 => Some(316), // thunder (6412)
        11 => Some(321), // earth (6413)
        _ => None,
    }
}

#[cfg(test)]
mod gameplay_tests {
    use super::*;
    use crate::openpal3::{
        loaders::stats::{test_data, test_data_with_combat_items},
        states::stats::{Attributes, Resources},
    };
    use fileformats::pal3::gdb::{ItemDefinition, MagicDefinition};

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_npc_interaction_title_awards_once_across_save_load() {
        use crate::GameType;
        use crate::openpal3::{asset_manager::AssetManager, scene::mechanism_tests::UnusedFactory};

        let assets = AssetManager::new_for_game(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(
                std::env::var("PAL3A_ASSET_PATH").unwrap(),
                None,
            )),
            GameType::PAL3A,
        );
        let data = assets.stats_data();
        let mut state = PersistentState::new(GameType::PAL3A.app_name().into());
        for _ in 0..4999 {
            state.record_npc_interaction_title(&data);
        }
        assert_eq!(state.inventory.quantity(6627), 0);
        let mut state: PersistentState =
            serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
        state.record_npc_interaction_title(&data);
        assert_eq!(state.inventory.quantity(6627), 1);
        state.record_npc_interaction_title(&data);
        assert_eq!(state.inventory.quantity(6627), 1);

        let mut pal3 = PersistentState::new(GameType::PAL3.app_name().into());
        for _ in 0..5000 {
            pal3.record_npc_interaction_title(&data);
        }
        assert_eq!(pal3.inventory.quantity(6627), 0);
    }

    #[test]
    fn completion_save_selectively_restores_an_ordered_bag_and_progress() {
        let app = crate::GameType::PAL3A.app_name().to_owned();
        let mut ending = PersistentState::new(app.clone());
        ending.set_scene_name("m19".into(), "1".into());
        ending.set_global(G_STORY, 999);
        ending.money = 313;
        ending.play_seconds = 22.625;
        ending.q01_unlocked = true;
        ending.unlock_handbook(722);
        for id in 501..=510 {
            ending.record_combined_action_title(id);
        }
        for (id, count) in [(6119, 1), (12, 3), (8159, 1), (900, 1), (42, 2), (6699, 1)] {
            ending.inventory.add_stack(id, count);
        }
        let category = |id| match id {
            6119 | 6630 | 6699 => Some(6),
            12 | 42 => Some(1),
            8159 => Some(10),
            900 => Some(7),
            _ => None,
        };
        assert!(ending.build_completion_save(|_| None).is_err());
        let payload = ending.build_completion_save(category).unwrap();
        let directory = std::env::temp_dir().join(format!(
            "pal3a-completion-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = directory.join("99.completion.json");
        ending.try_save_in(&directory, 12).unwrap();
        assert!(CompletionSave::read(&path).unwrap().is_none());
        payload.write_to(&path).unwrap();
        assert_eq!(
            std::fs::read_to_string(directory.join("last-loaded-slot")).unwrap(),
            "12",
            "writing PAL3A slot 99 must not replace the ordinary selection"
        );
        let payload = CompletionSave::read(&path).unwrap().unwrap();
        std::fs::remove_dir_all(&directory).unwrap();

        let mut fresh = PersistentState::new(app);
        fresh.apply_completion_save(payload);
        assert_eq!(fresh.money, 313);
        assert_eq!(fresh.play_seconds, 22.625);
        assert_eq!(fresh.handbook_records(), &[722]);
        assert!(fresh.q01_unlocked());
        assert_eq!(fresh.achievements, ending.achievements);
        assert_eq!(fresh.scene_name(), None);
        assert_eq!(fresh.get_global(G_STORY), None);
        assert_eq!(
            fresh
                .inventory
                .stacks()
                .iter()
                .map(|s| (s.id, s.count))
                .collect::<Vec<_>>(),
            [(6630, 1), (12, 3), (8159, 1), (42, 2)]
        );
    }

    #[test]
    fn pal3_composition_bits_are_role_specific_and_roundtrip() {
        let mut state = PersistentState::new(crate::GameType::PAL3.app_name().into());
        let mut old = serde_json::to_value(&state).unwrap();
        old.as_object_mut().unwrap().remove("composition_skills");
        assert!(
            !serde_json::from_value::<PersistentState>(old.clone())
                .unwrap()
                .composition_skill(0, 0)
        );
        let mut legacy = [[false; 8]; 5];
        for slot in [2, 4, 5, 6, 7] {
            legacy[2][slot] = true;
        }
        old["composition_skills"] = serde_json::json!(legacy);
        let migrated: PersistentState = serde_json::from_value(old).unwrap();
        assert_eq!(
            (0..8)
                .filter(|&slot| migrated.composition_skill(2, slot))
                .collect::<Vec<_>>(),
            [3, 4, 7]
        );
        assert!(!state.set_composition_skill(-1, 0));
        assert!(!state.set_composition_skill(0, 8));
        assert!(state.set_composition_skill(2, 7));
        assert!(state.composition_skill(2, 7));
        assert!(!state.composition_skill(3, 7));
        assert!(!state.composition_skill(2, 6));
        let restored: PersistentState =
            serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        assert!(restored.composition_skill(2, 7));
    }

    #[test]
    fn big_map_options_use_native_title_bounds_and_only_save_low_bytes() {
        for (game, slots) in [(crate::GameType::PAL3, 38), (crate::GameType::PAL3A, 16)] {
            let mut state = PersistentState::new(game.app_name().into());
            assert_eq!(state.big_map_option(0), None);
            assert!(!state.big_map_flag(0));
            assert!(!state.set_big_map_element(game, -1, 1));
            assert!(!state.set_big_map_element(game, slots, 1));
            assert!(state.set_big_map_element(game, 0, 2));
            assert!(state.set_big_map_element(game, slots - 1, -1));
            assert_eq!(state.big_map_option(0), Some(2));
            assert_eq!(state.big_map_option(slots - 1), Some(-1));
            assert!(state.big_map_flag(slots - 1));
            let restored: PersistentState =
                serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
            assert_eq!(restored.big_map_option(0), Some(2));
            assert_eq!(restored.big_map_option(slots - 1), Some(255));
            assert!(!restored.big_map_flag(slots - 1));
            let mut restored = restored;
            assert!(restored.set_big_map_element(game, 0, 1));
            assert!(restored.big_map_flag(0));
            assert!(state.set_big_map_element(game, 0, 0));
            assert!(!state.big_map_flag(0));
        }
    }

    #[test]
    fn sword_skill_defaults_off_and_roundtrips() {
        let mut state = PersistentState::new(crate::GameType::PAL3.app_name().into());
        assert!(!state.sword_skill());
        let mut old = serde_json::to_value(&state).unwrap();
        old.as_object_mut().unwrap().remove("sword_skill");
        assert!(
            !serde_json::from_value::<PersistentState>(old)
                .unwrap()
                .sword_skill()
        );
        state.set_sword_skill(true);
        let restored: PersistentState =
            serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        assert!(restored.sword_skill());
    }

    #[test]
    fn sword_cultivation_flags_roundtrip_and_confirm_native_side_progress() {
        let mut state = PersistentState::new("test".into());
        assert!(!state.sword_cultivation(0, 0));
        assert!(!state.record_sword_cultivation(5, true));
        assert!(!state.confirm_sword_cultivation(0));
        assert!(state.record_sword_cultivation(0, true));
        assert!(state.sword_cultivation(0, 1));
        assert!(!state.sword_cultivation(0, 2));
        assert!(state.confirm_sword_cultivation(0));
        assert!(state.sword_cultivation(0, 0));
        assert!(state.record_sword_cultivation(4, false));
        assert!(state.sword_cultivation(4, 2));
        assert!(!state.sword_cultivation(4, 0));
        assert!(state.fail_sword_cultivation(0));
        assert!(!state.sword_cultivation(0, 0));
        assert!(state.sword_cultivation(0, 1));
        assert!(state.confirm_sword_cultivation(0));
        let mut old = serde_json::to_value(&state).unwrap();
        old.as_object_mut().unwrap().remove("sword_cultivation");
        assert!(
            !serde_json::from_value::<PersistentState>(old)
                .unwrap()
                .sword_cultivation(0, 1)
        );
        let restored: PersistentState =
            serde_json::from_value(serde_json::to_value(&state).unwrap()).unwrap();
        assert!(restored.sword_cultivation(0, 0));
        assert!(restored.sword_cultivation(0, 1));
        assert!(restored.sword_cultivation(4, 2));
    }

    #[test]
    fn hockshop_investment_caps_total_and_persists_money_and_principal() {
        let mut state = PersistentState::new(crate::GameType::PAL3.app_name().into());
        state.add_money(600_000);
        assert!(!state.invest_hockshop(0));
        assert!(state.invest_hockshop(499_999));
        assert_eq!(state.money(), 100_001);
        assert!(!state.invest_hockshop(2));
        assert!(state.invest_hockshop(1));
        assert_eq!(state.money(), 100_000);
        assert!(!state.invest_hockshop(1));
        let restored: PersistentState =
            serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        assert_eq!(restored.hockshop_investment(), 500_000);
    }

    #[test]
    fn menu_features_default_off_and_roundtrip_independently() {
        let mut state = PersistentState::new(crate::GameType::PAL3.app_name().into());
        assert_eq!(state.menu_features(), MenuFeatures::default());
        let mut old = serde_json::to_value(&state).unwrap();
        old.as_object_mut().unwrap().remove("menu_features");
        assert_eq!(
            serde_json::from_value::<PersistentState>(old)
                .unwrap()
                .menu_features(),
            MenuFeatures::default()
        );
        for features in [
            MenuFeatures {
                sword: true,
                handbook: false,
            },
            MenuFeatures {
                sword: true,
                handbook: true,
            },
            MenuFeatures {
                sword: false,
                handbook: true,
            },
            MenuFeatures::default(),
        ] {
            state.set_menu_features(features);
            let restored: PersistentState =
                serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
            assert_eq!(restored.menu_features(), features);
        }
    }

    #[test]
    fn screen_effect_flags_persist_independently_and_default_off_in_both_titles() {
        for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
            let mut state = PersistentState::new(game.app_name().into());
            assert_eq!(state.screen_effects(), ScreenEffects::default());
            let mut old = serde_json::to_value(&state).unwrap();
            old.as_object_mut().unwrap().remove("screen_effects");
            assert_eq!(
                serde_json::from_value::<PersistentState>(old)
                    .unwrap()
                    .screen_effects(),
                ScreenEffects::default()
            );
            for effects in [
                ScreenEffects {
                    effect: true,
                    frame: false,
                },
                ScreenEffects {
                    effect: false,
                    frame: true,
                },
                ScreenEffects {
                    effect: true,
                    frame: true,
                },
                ScreenEffects::default(),
            ] {
                state.set_screen_effects(effects);
                let restored: PersistentState =
                    serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
                assert_eq!(restored.screen_effects(), effects);
            }
        }
    }

    #[test]
    fn hy_mode_keeps_the_raw_value_and_defaults_unset_in_both_titles() {
        for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
            let mut state = PersistentState::new(game.app_name().into());
            assert_eq!(state.hy_mode(), None);
            let mut old = serde_json::to_value(&state).unwrap();
            old.as_object_mut().unwrap().remove("hy_mode");
            assert_eq!(
                serde_json::from_value::<PersistentState>(old)
                    .unwrap()
                    .hy_mode(),
                None
            );
            for mode in [0, 1, 2, 3, -2] {
                state.set_hy_mode(mode);
                let restored: PersistentState =
                    serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
                assert_eq!(restored.hy_mode(), Some(mode));
                assert!(!restored.hy_work(), "native work is not serialized");
            }
            assert!(state.hy_work());
            state.set_hy_mode(0);
            assert!(state.hy_work(), "native mode 0 does not clear work");
            state.hy_work = false;
            state.hy_mode = Some(2);
            state.set_hy_mode(3);
            assert!(state.hy_work(), "leaving restored mode 2 preserves work");
        }
    }

    #[test]
    fn water_magic_persists_and_defaults_off_in_both_titles() {
        for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
            let mut state = PersistentState::new(game.app_name().into());
            assert!(!state.water_magic());
            let mut old = serde_json::to_value(&state).unwrap();
            old.as_object_mut().unwrap().remove("water_magic");
            assert!(
                !serde_json::from_value::<PersistentState>(old)
                    .unwrap()
                    .water_magic()
            );
            state.set_water_magic(true);
            let restored: PersistentState =
                serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
            assert!(restored.water_magic());
            state.set_water_magic(false);
            assert!(!state.water_magic());
        }
    }

    #[test]
    fn weather_flags_persist_independently_and_default_off_for_both_titles() {
        for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
            let mut state = PersistentState::new(game.app_name().into());
            assert_eq!(state.weather(), Weather::default());
            let mut old = serde_json::to_value(&state).unwrap();
            old.as_object_mut().unwrap().remove("weather");
            assert_eq!(
                serde_json::from_value::<PersistentState>(old)
                    .unwrap()
                    .weather(),
                Weather::default()
            );
            for weather in [
                Weather {
                    snow: true,
                    rain: false,
                },
                Weather {
                    snow: true,
                    rain: true,
                },
                Weather {
                    snow: false,
                    rain: true,
                },
                Weather::default(),
            ] {
                state.set_weather(weather);
                let restored: PersistentState =
                    serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
                assert_eq!(restored.weather(), weather);
            }
        }
    }

    #[test]
    fn give_cloth_consumes_the_first_authored_stack_and_preserves_priority_in_both_titles() {
        for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
            let items = [6308, 6309, 6310].map(|id| ItemDefinition {
                id,
                name: format!("cloth{id}"),
                ..Default::default()
            });
            let data = test_data_with_combat_items(&[], &[], &items).with_game_for_test(game);
            let mut state = PersistentState::new(game.app_name().into());
            assert!(state.give_cloth(&data).is_none());
            state.inventory.add_stack(6310, 4);
            state.inventory.add_stack(6309, 3);
            state.inventory.add_stack(6308, 2);
            assert_eq!(state.give_cloth(&data), Some((0, "cloth6308".into())));
            assert!(!state.inventory.contains(6308));
            assert_eq!(state.inventory.quantity(6309), 3);
            assert_eq!(state.give_cloth(&data), Some((1, "cloth6309".into())));
            assert_eq!(state.give_cloth(&data), Some((2, "cloth6310".into())));
            assert!(state.inventory.stacks().is_empty());
            assert!(state.give_cloth(&data).is_none());
        }
    }

    #[test]
    fn pal3_encounter_helpers_activate_expire_and_persist() {
        let helpers: Vec<_> = (6402..=6406)
            .map(|id| ItemDefinition {
                id,
                category: 3,
                use_kind: 5,
                use_scope: 2,
                use_context: 2,
                ..Default::default()
            })
            .collect();
        let data = test_data_with_combat_items(&[], &[], &helpers);
        let mut state = PersistentState::new(PAL3_APP_NAME.into());
        for id in 6402..=6406 {
            state.inventory.add_stack(id, 2);
            assert_eq!(state.item_use_scope(id as i32, &data), 2);
            assert!(!state.can_use_item(0, id as i32, &data));
            assert!(state.can_use_item(-1, id as i32, &data));
        }

        assert!(state.use_item(-1, 6402, &data));
        assert!(state.encounter_helpers().stealth);
        assert_eq!(state.inventory.quantity(6402), 1);

        // Advancing 40s keeps stealth active; activating another helper resets the shared 60s timer.
        state.advance_encounter_helpers(40.0);
        assert!(state.encounter_helpers().stealth);
        assert!(state.use_item(-1, 6406, &data));
        assert!(state.encounter_helpers().stealth);
        assert!(state.encounter_helpers().refining);
        assert_eq!(state.encounter_helpers().timer, 0.0);

        // Save/load roundtrip preserves active helper flags and elapsed timer.
        state.advance_encounter_helpers(25.0);
        let restored: PersistentState =
            serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        assert_eq!(restored.encounter_helpers(), state.encounter_helpers());

        // Reaching 60s clears all five helper flags.
        state.advance_encounter_helpers(35.0);
        assert!(!state.encounter_helpers().any_active());
    }

    #[test]
    fn pal3a_native_linked_items_spell_books_and_encounter_helpers() {
        let mut data = test_data();
        data = data.with_game_for_test(crate::GameType::PAL3A);
        let mut state = PersistentState::new("OpenPAL3A".into());
        state.party_mut().set_in_team(1, true);
        for (primary, linked) in [
            (6119, 8152),
            (6120, 8153),
            (6121, 8154),
            (6122, 8155),
            (6123, 8156),
            (6124, 8157),
            (6646, 8158),
        ] {
            assert!(state.grant_world_item(primary, &data));
            assert!(!state.inventory().contains(linked));
            assert!(state.add_item(primary, 2, &data));
            assert_eq!(state.inventory().quantity(primary as u32), 3);
            assert_eq!(state.inventory().quantity(linked), 1);
            assert!(state.remove_item(primary, &data));
            assert_eq!(state.inventory().quantity(primary as u32), 2);
            assert_eq!(state.inventory().quantity(linked), 1);
        }
        assert_eq!(state.inventory().quantity(6427), 1);
        assert!(!state.inventory().contains(8146));

        let mut items = Vec::new();
        for (id, kind) in [
            (6409, 7),
            (6410, 8),
            (6411, 9),
            (6412, 10),
            (6413, 11),
            (6402, 0),
            (6405, 4),
        ] {
            items.push(ItemDefinition {
                id,
                category: 3,
                use_kind: kind,
                use_scope: if matches!(id, 6402 | 6405) { 2 } else { 1 },
                use_context: 2,
                ..Default::default()
            });
        }
        let spells = [306, 311, 301, 316, 321].map(|id| MagicDefinition {
            id,
            kind: 2,
            usable_by: [true; 5],
            ..Default::default()
        });
        let data =
            crate::openpal3::loaders::stats::test_data_with_combat_items(&[], &spells, &items)
                .with_game_for_test(crate::GameType::PAL3A);
        for (id, spell) in [
            (6409, 306),
            (6410, 311),
            (6411, 301),
            (6412, 316),
            (6413, 321),
        ] {
            state.inventory_mut().add_stack(id, 1);
            assert_eq!(state.item_use_scope(id as i32, &data), 1);
            let role = if spell == 316 { 0 } else { 1 };
            assert!(state.use_item(role, id as i32, &data));
            assert!(state.magic().progress(role, spell).is_some());
            assert!(!state.inventory().contains(id));
        }
        for id in [6402, 6405] {
            state.inventory_mut().add_stack(id, 1);
            assert_eq!(state.item_use_scope(id as i32, &data), 2);
            assert!(state.use_item(-1, id as i32, &data));
            assert!(!state.inventory().contains(id));
        }
        assert!(state.encounter_helpers().stealth);
        assert!(state.encounter_helpers().extreme_sight);
    }

    #[test]
    fn pal3a_chest_exp_grants_native_percentage_and_levels_up_immediately() {
        let data = test_data().with_game_for_test(crate::GameType::PAL3A);
        let mut state = PersistentState::new("OpenPAL3A".into());
        state.stats_mut().add_experience(0, 95);
        assert_eq!(state.apply_pal3a_chest_experience(0, 10, &data), 10);
        assert_eq!(state.stats().character(0).unwrap().experience(), 105);
        assert_eq!(state.stats().character(0).unwrap().level(), 2);
        assert_eq!(state.apply_pal3a_chest_experience(0, 0, &data), 0);
    }

    #[test]
    fn pal3a_restoration_uses_party_and_equipment_maxima() {
        let data = test_data().with_game_for_test(crate::GameType::PAL3A);
        let mut state = PersistentState::new("OpenPAL3A".into());
        state.party_mut().set_in_team(1, true);
        for role in 0..2 {
            state.stats_mut().set_resource(role, Resource::Hp, 1, &data);
            state.stats_mut().set_resource(role, Resource::Qi, 1, &data);
            state.stats_mut().set_resource(role, Resource::Mp, 1, &data);
        }
        assert!(state.restore_attribute(6, 0, &data));
        assert_eq!(
            state.stats().character(0).unwrap().current().hp,
            state.stats().attributes(0, &data).unwrap().hp
        );
        assert_eq!(
            state.stats().character(1).unwrap().current().hp,
            state.stats().attributes(1, &data).unwrap().hp
        );
        state.restore_team_attributes(&data);
        for role in 0..2 {
            let maximum = state.stats().attributes(role, &data).unwrap();
            assert_eq!(
                state.stats().character(role).unwrap().current(),
                Resources {
                    hp: maximum.hp,
                    qi: maximum.qi,
                    mp: maximum.mp
                }
            );
        }
    }

    #[test]
    fn pal3_spell_books_learn_once_reject_ineligible_and_persist() {
        let books: Vec<_> = (6409..=6413)
            .map(|id| ItemDefinition {
                id,
                category: 3,
                use_kind: (id - 6402) as u8,
                use_scope: 1,
                use_context: 2,
                usable_by: [false; 5],
                ..Default::default()
            })
            .collect();
        let spells = vec![
            MagicDefinition {
                id: 306,
                kind: 2,
                usable_by: [true, true, false, true, true],
                ..Default::default()
            },
            MagicDefinition {
                id: 311,
                kind: 2,
                usable_by: [false, true, true, true, true],
                ..Default::default()
            },
            MagicDefinition {
                id: 301,
                kind: 2,
                usable_by: [true, false, true, true, true],
                ..Default::default()
            },
            MagicDefinition {
                id: 316,
                kind: 2,
                usable_by: [true, true, true, true, false],
                ..Default::default()
            },
            MagicDefinition {
                id: 321,
                kind: 2,
                usable_by: [true, true, true, false, true],
                ..Default::default()
            },
        ];
        let data = test_data_with_combat_items(&[], &spells, &books);
        let mut state = PersistentState::new(PAL3_APP_NAME.into());
        for role in 0..5 {
            state.party.set_in_team(role, true);
        }
        for book in &books {
            state.inventory.add_stack(book.id, 2);
        }

        // Jingtian (role 0) already starts with wind spell 301 -> duplicate rejected without consumption.
        assert!(!state.can_use_item(0, 6411, &data));
        assert!(!state.use_item(0, 6411, &data));
        assert_eq!(state.inventory.quantity(6411), 2);

        // Jingtian (role 0) is ineligible for fire spell 311 -> rejected without consumption.
        assert!(!state.can_use_item(0, 6410, &data));
        assert!(!state.use_item(0, 6410, &data));
        assert_eq!(state.inventory.quantity(6410), 2);

        // Eligible role learns once, consumes one copy, then rejects duplicate.
        for (role, book_id, spell_id) in [
            (0, 6409, 306),
            (1, 6410, 311),
            (2, 6411, 301),
            (0, 6412, 316),
            (0, 6413, 321),
        ] {
            assert_eq!(state.item_use_scope(book_id, &data), 1);
            assert!(state.can_use_item(role, book_id, &data));
            assert!(state.use_item(role, book_id, &data));
            assert!(state.magic().progress(role, spell_id).is_some());
            assert_eq!(state.inventory.quantity(book_id as u32), 1);
            assert!(!state.can_use_item(role, book_id, &data));
            assert!(!state.use_item(role, book_id, &data));
            assert_eq!(state.inventory.quantity(book_id as u32), 1);
        }

        // Save/load roundtrip preserves learned spells and reduced book counts.
        let json = serde_json::to_string(&state).unwrap();
        let restored: PersistentState = serde_json::from_str(&json).unwrap();
        assert!(restored.magic().progress(0, 306).is_some());
        assert!(restored.magic().progress(1, 311).is_some());
        assert!(restored.magic().progress(2, 301).is_some());
        assert_eq!(restored.inventory.quantity(6409), 1);
    }

    fn inventory_data() -> StatsData {
        let medicine = ItemDefinition {
            id: 6201,
            category: 1,
            use_scope: 1,
            use_context: 3,
            amounts: [100, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            ..Default::default()
        };
        let mut poison = ItemDefinition {
            id: 6226,
            amounts: [0; 12],
            ..medicine.clone()
        };
        poison.conditions[2] = 2;
        let mut world = ItemDefinition {
            id: 6408,
            category: 3,
            use_scope: 2,
            ..medicine.clone()
        };
        world.conditions[27] = 1;
        crate::openpal3::loaders::stats::test_data_with_items(&[
            medicine.clone(),
            ItemDefinition {
                id: 6211,
                modes: [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                amounts: [10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                ..medicine.clone()
            },
            ItemDefinition {
                id: 6414,
                category: 3,
                use_kind: 12,
                modes: [3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                amounts: [10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                ..medicine.clone()
            },
            ItemDefinition {
                id: 6418,
                category: 3,
                modes: [0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0],
                amounts: [0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0],
                ..medicine.clone()
            },
            ItemDefinition {
                id: 6426,
                category: 3,
                use_kind: 15,
                amounts: [0; 12],
                ..medicine.clone()
            },
            ItemDefinition {
                id: 6231,
                use_context: 1,
                ..medicine.clone()
            },
            ItemDefinition {
                id: 6410,
                category: 3,
                use_kind: 8,
                ..medicine.clone()
            },
            ItemDefinition {
                id: 6214,
                amounts: [0; 12],
                ..medicine.clone()
            },
            ItemDefinition {
                id: 6209,
                use_scope: 2,
                ..medicine
            },
            ItemDefinition {
                id: 7000,
                category: 7,
                usable_by: [false, true, false, false, false],
                ..Default::default()
            },
            ItemDefinition {
                id: 8146,
                category: 10,
                usable_by: [true; 5],
                amounts: [15, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                ..Default::default()
            },
            poison,
            world,
        ])
    }

    #[test]
    fn manual_equipment_transfers_preserve_other_owners_and_clamp_without_sce_side_effects() {
        let data = inventory_data();
        let mut state = PersistentState::new(PAL3_APP_NAME.into());
        state.party.set_in_team(1, true);
        state.inventory.add_stack(8146, 3);
        for (role, slot) in [(0, 3), (0, 4), (1, 3)] {
            assert!(state.equip_item(role, slot, 8146, &data));
        }
        assert!(!state.inventory.contains(8146));
        assert!(!state.equip_item(1, 4, 8146, &data));
        state.inventory.add_stack(8146, 1);
        state.inventory.add_stack(7000, 1);
        let before = serde_json::to_string(&state).unwrap();
        for (role, slot, id) in [
            (0, 3, 8146),
            (-1, 3, 8146),
            (2, 3, 8146),
            (0, 6, 8146),
            (0, 0, 8146),
            (0, 3, -1),
            (0, 0, 7000),
        ] {
            assert!(!state.equip_item(role, slot, id, &data));
        }
        assert_eq!(serde_json::to_string(&state).unwrap(), before);
        assert!(state.equip_item(1, 0, 7000, &data));
        state.stats.restore_resource(0, Resource::Hp, &data);
        let max = state.stats.attributes(0, &data).unwrap().hp;
        assert!(state.equip_item(0, 3, 0, &data));
        assert_eq!(state.inventory.quantity(8146), 2);
        assert_eq!(state.stats.character(0).unwrap().current().hp, max - 15);
        assert_eq!(state.stats.character(0).unwrap().equipment()[4], Some(8146));
        assert_eq!(state.stats.character(1).unwrap().equipment()[3], Some(8146));
        state.inventory.add_stack(6603, 1);
        state.inventory.add_stack(6601, -2);
        assert!(state.equip_item(0, 5, 6603, &data));
        assert!(state.equip_item(0, 5, 6601, &data));
        assert_eq!(state.stats.character(0).unwrap().equipment()[5], Some(6601));
        assert_eq!(state.inventory.quantity(6603), 1);
        assert!(!state.inventory.contains(6601));
        assert!(state.equip_item(0, 5, 0, &data));
        assert_eq!(state.stats.character(0).unwrap().equipment()[5], None);
        assert_eq!(state.inventory.quantity(6601), 1);
    }

    #[test]
    fn adventure_items_match_native_healing_rounding_poison_and_permanent_growth() {
        let data = inventory_data();
        let mut state = PersistentState::new(PAL3_APP_NAME.into());
        let base_hp = state.stats.character(0).unwrap().base().hp;
        state.stats.add_base_attributes(
            0,
            Attributes {
                hp: 85 - base_hp,
                ..Default::default()
            },
            &data,
        );
        state.stats.set_resource(0, Resource::Hp, 0, &data);
        state.inventory.add_stack(6211, 2);
        assert!(state.use_item(0, 6211, &data));
        assert_eq!(state.stats.character(0).unwrap().current().hp, 8);
        assert!(state.use_item(0, 6211, &data));
        assert_eq!(state.stats.character(0).unwrap().current().hp, 16);
        state.inventory.add_stack(6414, 1);
        assert!(state.use_item(0, 6414, &data));
        assert_eq!(state.stats.character(0).unwrap().base().hp, 95);
        assert_eq!(state.stats.character(0).unwrap().current().hp, 16);
        let attack = state.stats.attributes(0, &data).unwrap().attack;
        state.inventory.add_stack(6418, 1);
        assert!(state.use_item(0, 6418, &data));
        assert_eq!(state.stats.attributes(0, &data).unwrap().attack, attack + 2);
        assert_eq!(state.stats.character(0).unwrap().current().hp, 16);
        state.stats.set_poison(0, 2, 1);
        state.stats.set_poison(0, 3, 1);
        state.inventory.add_stack(6226, 2);
        assert!(state.use_item(0, 6226, &data));
        assert_eq!(
            state.stats.character(0).unwrap().poisons(),
            &[0, 0, 0, 1, 0]
        );
        assert!(!state.use_item(0, 6226, &data));
        assert_eq!(state.inventory.quantity(6226), 1);
        let experience = state.stats.character(0).unwrap().experience();
        state.inventory.add_stack(6426, 2);
        assert!(state.use_item(0, 6426, &data));
        assert_eq!(state.stats.character(0).unwrap().level(), 2);
        assert_eq!(state.stats.character(0).unwrap().experience(), experience);
        assert_eq!(state.stats.character(0).unwrap().current().hp, 16);
        let restored: PersistentState =
            serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        assert_eq!(restored.stats, state.stats);
        assert_eq!(restored.inventory.stacks(), state.inventory.stacks());
    }

    #[test]
    fn unsupported_or_inapplicable_items_never_consume_and_party_use_consumes_once() {
        let data = inventory_data();
        let mut state = PersistentState::new(PAL3_APP_NAME.into());
        for id in [6201, 6214, 6231, 6408, 6410, 6209] {
            state.inventory.add_stack(id, 3);
        }
        let before = serde_json::to_string(&state).unwrap();
        for (role, id) in [
            (0, 6201),
            (0, 6214),
            (0, 6231),
            (-1, 6408),
            (0, 6410),
            (-1, 6201),
            (1, 6201),
            (0, 999),
            (0, 6209),
        ] {
            assert!(!state.use_item(role, id, &data));
        }
        assert_eq!(serde_json::to_string(&state).unwrap(), before);
        state.party.set_in_team(1, true);
        state.stats.set_resource(0, Resource::Hp, 0, &data);
        state.stats.set_resource(1, Resource::Hp, 0, &data);
        state.stats.set_resource(2, Resource::Hp, 0, &data);
        assert!(state.use_item(-1, 6209, &data));
        for role in [0, 1] {
            assert_eq!(
                state.stats.character(role).unwrap().current().hp,
                state.stats.attributes(role, &data).unwrap().hp.min(100)
            );
        }
        assert_eq!(state.stats.character(2).unwrap().current().hp, 0);
        assert_eq!(state.inventory.quantity(6209), 2);
        while state.stats.character(0).unwrap().level() < 99 {
            state.stats.advance_level(0, &data);
        }
        state.inventory.add_stack(6426, 1);
        assert!(state.use_item(0, 6426, &data));
        assert_eq!(state.stats.character(0).unwrap().level(), 99);
        assert!(!state.inventory.contains(6426));
        state.average_level(0, 99, &data);
        assert_eq!(state.stats.character(0).unwrap().level(), 100);
        let experience = state.stats.character(0).unwrap().experience();
        state.inventory.add_stack(6426, 1);
        assert!(state.use_item(0, 6426, &data));
        assert_eq!(state.stats.character(0).unwrap().level(), 99);
        assert_eq!(state.stats.character(0).unwrap().experience(), experience);
    }

    #[test]
    fn play_time_preserves_fractional_seconds_across_save_and_ignores_invalid_deltas() {
        let mut state = PersistentState::new(PAL3_APP_NAME.into());
        state.advance_play_time(0.75);
        assert_eq!(state.play_seconds(), 0);
        let mut restored: PersistentState =
            serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        for delta in [-1.0, f32::NAN, f32::INFINITY] {
            restored.advance_play_time(delta);
        }
        restored.advance_play_time(0.5);
        assert_eq!(restored.play_seconds(), 1);
    }

    #[test]
    fn inventory_commands_remove_one_copy_and_clear_even_inactive_roles_equipment() {
        let data = test_data();
        let mut state = PersistentState::new(PAL3_APP_NAME.into());
        assert!(state.inventory().stacks().is_empty());
        state.add_item(42, 3, &data);
        state.add_item(6008, 2, &data);
        state.remove_item(42, &data);
        assert_eq!(state.inventory().quantity(42), 2);
        assert_eq!(state.inventory().quantity(6008), 2);
        assert!(!state.party().contains(1));
        assert_eq!(state.stats().attributes(1, &data).unwrap().attack, 35);
        state.remove_item(82201, &data);
        assert_eq!(state.stats().character(1).unwrap().equipment()[5], None);
        assert_eq!(state.stats().attributes(1, &data).unwrap().attack, 28);
        let before = serde_json::to_string(&state).unwrap();
        assert!(!state.add_item(-1, 1, &data));
        assert!(!state.remove_item(123456, &data));
        assert_eq!(serde_json::to_string(&state).unwrap(), before);
    }

    #[test]
    fn pearl_grants_and_removals_apply_linked_items_once_per_command() {
        let data = test_data();
        let mut state = PersistentState::new(PAL3_APP_NAME.into());
        for (primary, linked) in [
            (6119, 8146),
            (6120, 8147),
            (6122, 8149),
            (6123, 8150),
            (6124, 8151),
            (6125, 8152),
        ] {
            state.add_item(primary, 3, &data);
            assert_eq!(state.inventory().quantity(primary as u32), 3);
            assert_eq!(state.inventory().quantity(linked), 1);
            state.remove_item(primary, &data);
            assert_eq!(state.inventory().quantity(primary as u32), 2);
            assert!(!state.inventory().contains(linked));
        }
        assert!(!state.inventory().contains(6427));
        state.add_item(8146, 2, &data);
        for _ in 0..3 {
            state.remove_item(6119, &data);
        }
        assert!(!state.inventory().contains(6119));
        assert!(!state.inventory().contains(8146));
    }

    #[test]
    fn world_pickups_add_one_without_script_equipment_or_linked_item_effects() {
        let data = test_data();
        let mut state = PersistentState::new(PAL3_APP_NAME.into());
        state.stats_mut().set_resource(0, Resource::Hp, 12, &data);
        let stats = state.stats().clone();
        for id in [6601, 6602, 6603, 6119, 6123] {
            assert!(state.grant_world_item(id, &data));
            assert_eq!(state.inventory().quantity(id as u32), 1);
        }
        assert_eq!(state.stats(), &stats);
        assert!(!state.inventory().contains(8146));
        assert!(!state.inventory().contains(8150));
        let before = serde_json::to_string(&state).unwrap();
        assert!(!state.grant_world_item(-1, &data));
        assert!(!state.grant_world_item(123456, &data));
        assert_eq!(serde_json::to_string(&state).unwrap(), before);
    }

    #[test]
    fn world_pickups_preserve_native_signed_stacks_and_upper_cap() {
        let data = test_data();
        let mut state = PersistentState::new(PAL3_APP_NAME.into());
        state.inventory.add_stack(42, -2);
        assert!(state.grant_world_item(42, &data));
        assert_eq!(state.inventory().quantity(42), -1);
        state.inventory.add_stack(42, 100);
        assert!(state.grant_world_item(42, &data));
        assert_eq!(state.inventory().quantity(42), 99);
        let restored: PersistentState =
            serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        assert_eq!(restored.inventory(), state.inventory());
    }

    #[test]
    fn script_weapon_grants_obey_both_story_swords_and_preserve_injuries() {
        let data = test_data();
        let mut state = PersistentState::new(PAL3_APP_NAME.into());
        state.stats_mut().set_resource(0, Resource::Hp, 12, &data);
        for (id, equipped, wooden_in_bag) in [
            (6601, 6601, 0),
            (6602, 6602, 1),
            (6601, 6602, 1),
            (6603, 6603, 1),
            (6601, 6603, 2),
        ] {
            state.add_item(id, 1, &data);
            assert_eq!(
                state.stats().character(0).unwrap().equipment()[5],
                Some(equipped)
            );
            assert_eq!(state.inventory().quantity(6601), wooden_in_bag);
        }
        assert_eq!(state.inventory().quantity(6602), 1);
        assert!(!state.inventory().contains(6603));
        assert_eq!(state.stats().character(0).unwrap().current().hp, 12);
        assert_eq!(state.stats().attributes(0, &data).unwrap().attack, 65);
        assert_eq!(
            state.stats().attributes(0, &data).unwrap().elements,
            [3, 3, 7, 1, 2]
        );
        // A prior equipment removal may leave a pool above its newly reduced maximum.
        let mut saved = serde_json::to_value(&state).unwrap();
        saved["stats"]["characters"][0]["current"]["hp"] = 120.into();
        let mut state: PersistentState = serde_json::from_value(saved).unwrap();
        state.add_item(6601, 1, &data);
        assert_eq!(state.stats().character(0).unwrap().current().hp, 88);
        assert_eq!(
            state.stats().character(0).unwrap().equipment()[5],
            Some(6603)
        );
    }

    #[test]
    fn inventory_and_equipped_story_sword_survive_save_roundtrip() {
        let data = test_data();
        let mut state = PersistentState::new(PAL3_APP_NAME.into());
        state.add_item(6603, 1, &data);
        state.add_item(6123, 3, &data);
        state.add_item(42, 0, &data);
        state.remove_item(6123, &data);
        let mut restored: PersistentState =
            serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        assert_eq!(restored.inventory(), state.inventory());
        assert_eq!(restored.stats(), state.stats());
        assert!(restored.inventory().contains(42));
        assert_eq!(restored.inventory().quantity(6123), 2);
        assert!(!restored.inventory().contains(6427));
        assert_eq!(restored.stats().attributes(0, &data).unwrap().attack, 65);
        restored.remove_item(6603, &data);
        assert_eq!(restored.stats().attributes(0, &data).unwrap().attack, 30);
    }

    #[test]
    fn restoration_uses_actual_party_and_resource_selector_without_recruiting_roles() {
        let data = test_data();
        let mut state = PersistentState::new(PAL3_APP_NAME.into());
        state.party_mut().set_in_team(2, true);
        for role in 0..5 {
            for resource in [Resource::Hp, Resource::Qi, Resource::Mp] {
                state.stats_mut().set_resource(role, resource, 1, &data);
            }
        }
        assert!(state.restore_attribute(6, 0, &data));
        assert_eq!(
            state.stats().character(0).unwrap().current(),
            Resources {
                hp: 88,
                qi: 1,
                mp: 1
            }
        );
        assert_eq!(state.stats().character(2).unwrap().current().hp, 206);
        assert_eq!(state.stats().character(1).unwrap().current().hp, 1);
        assert!(state.restore_attribute(1, 2, &data));
        assert_eq!(state.stats().character(1).unwrap().current().mp, 30);
        assert!(!state.party().contains(1));
        assert!(!state.restore_attribute(5, 0, &data));
        assert!(!state.restore_attribute(0, 3, &data));
        state.restore_team_attributes(&data);
        assert_eq!(
            state.stats().character(2).unwrap().current(),
            Resources {
                hp: 206,
                qi: 41,
                mp: 78
            }
        );
        assert_eq!(state.stats().character(1).unwrap().current().hp, 1);
    }

    #[test]
    fn inn_rest_restores_party_hp_and_mp_but_keeps_qi() {
        let data = test_data();
        let mut state = PersistentState::new(PAL3_APP_NAME.into());
        state.party_mut().set_in_team(2, true);
        for role in [0, 1, 2] {
            for resource in [Resource::Hp, Resource::Qi, Resource::Mp] {
                state.stats_mut().set_resource(role, resource, 1, &data);
            }
        }
        state.add_money(50 - state.money());
        state.set_global(G_STORY, 11101);
        state.settle_inn_rest(&data, 50);
        assert_eq!(state.money(), 0);
        assert_eq!(state.get_global(G_STORY), Some(11200));
        assert_eq!(
            state.stats().character(0).unwrap().current(),
            Resources {
                hp: 88,
                qi: 1,
                mp: 29
            }
        );
        assert_eq!(
            state.stats().character(2).unwrap().current(),
            Resources {
                hp: 206,
                qi: 1,
                mp: 78
            }
        );
        assert_eq!(
            state.stats().character(1).unwrap().current(),
            Resources {
                hp: 1,
                qi: 1,
                mp: 1
            }
        );
    }

    #[test]
    fn paid_inn_rest_changes_only_the_two_native_story_values() {
        let data = test_data();
        let mut state = PersistentState::new(PAL3_APP_NAME.into());
        state.settle_inn_rest(&data, 0);
        assert_eq!(state.get_global(G_STORY), None);
        for (before, after) in [
            (11100, 11100),
            (11101, 11200),
            (11102, 11102),
            (120300, 120300),
            (120301, 120302),
            (120302, 120302),
            (140300, 140300),
        ] {
            state.set_global(G_STORY, before);
            state.settle_inn_rest(&data, 0);
            assert_eq!(state.get_global(G_STORY), Some(after), "story {before}");
        }
    }

    #[test]
    fn stats_roundtrip_preserves_level_exp_bonuses_and_partial_resource_pools() {
        let data = test_data();
        let mut state = PersistentState::new(PAL3_APP_NAME.into());
        state.party_mut().set_in_team(3, true);
        state.average_level(1, 2, &data);
        state.stats_mut().add_base_attributes(
            1,
            Attributes {
                hp: 10,
                speed: 2,
                ..Default::default()
            },
            &data,
        );
        state.stats_mut().add_experience(1, 50);
        state.stats_mut().set_resource(1, Resource::Hp, 12, &data);
        state.stats_mut().set_resource(1, Resource::Mp, 3, &data);
        let json = serde_json::to_string(&state).unwrap();
        let restored: PersistentState = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.stats(), state.stats());
        let character = restored.stats().character(1).unwrap();
        assert_eq!(character.level(), 7);
        assert_eq!(character.experience(), 650);
        assert_eq!(restored.stats().attributes(1, &data).unwrap().hp, 139);
        assert_eq!(character.current().hp, 12);
        assert_eq!(character.current().mp, 3);
        assert_eq!(character.equipment()[5], Some(82201));
    }

    #[test]
    fn party_and_money_roundtrip_independently_of_the_controlled_role() {
        let mut state = PersistentState::new(PAL3_APP_NAME.into());
        state.party_mut().set_in_team(1, true);
        state.party_mut().set_in_team(3, true);
        state.party_mut().set_in_team(1, false);
        state.set_role_controlled(1);
        state.add_money(250);
        state.add_money(-40);

        let json = serde_json::to_string(&state).unwrap();
        let mut restored: PersistentState = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.role_controlled(), 1);
        assert_eq!(restored.party().members().collect::<Vec<_>>(), vec![0, 3]);
        assert_eq!(restored.party().formation_slot(1), Some(1));
        assert_eq!(restored.party().formation_slot(3), Some(2));
        assert_eq!(restored.money(), 210);

        restored.party_mut().set_in_team(4, true);
        assert_eq!(restored.party().formation_slot(4), Some(1));
        assert_eq!(restored.role_controlled(), 1);
    }

    #[test]
    fn money_starts_empty_and_clamps_after_signed_addition() {
        let mut state = PersistentState::new(PAL3_APP_NAME.into());
        assert_eq!(state.money(), 0);
        state.add_money(100);
        state.add_money(-150);
        assert_eq!(state.money(), 0);
        state.add_money(i32::MAX);
        assert_eq!(state.money(), i32::MAX);
        state.add_money(1);
        assert_eq!(state.money(), 0);
        state.add_money(i32::MIN);
        assert_eq!(state.money(), 0);
    }
}

#[cfg(test)]
mod mechanism_tests {
    use super::*;

    #[test]
    fn field_poison_roundtrips_and_expires_on_cumulative_xyz_travel() {
        let data = crate::openpal3::loaders::stats::test_data();
        let mut state = PersistentState::new(PAL3_APP_NAME.into());
        let origin = Vec3::new(0., 0., 0.);
        let far = Vec3::new(600., 0., 0.);
        let near = Vec3::new(1., 0., 0.);
        let hp = state.stats().character(0).unwrap().current().hp;
        state.arm_field_poison(10, origin);
        assert_eq!(
            state.tick_field_poison(origin, 0.125, &data),
            Some((hp / 2 - hp, true))
        );
        state.arm_field_poison(10, origin);
        assert_eq!(state.tick_field_poison(origin, 3.875, &data), None);
        let mut state: PersistentState =
            serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
        state.arm_field_poison(0, origin);
        assert_eq!(
            state.tick_field_poison(origin, 0.125, &data),
            Some((-1, false))
        );
        state.tick_field_poison(far, 1., &data);
        state.tick_field_poison(near, 1., &data);
        assert!(state.has_field_poison());
        state.tick_field_poison(Vec3::new(1., 1., 0.), 1., &data);
        assert!(!state.has_field_poison());
    }

    #[test]
    fn field_poison_follows_the_incoming_leaders_status_without_replaying_first_hit() {
        let data = crate::openpal3::loaders::stats::test_data();
        let mut state = PersistentState::new(PAL3_APP_NAME.into());
        state.party_mut().set_in_team(1, true);
        let pos = Vec3::new(0., 0., 0.);
        state.arm_field_poison(6, pos);
        assert!(state.tick_field_poison(pos, 0.1, &data).unwrap().1);
        let hp0 = state.stats().character(0).unwrap().current().hp;
        state.set_role_controlled(1);
        assert!(!state.has_field_poison());
        assert!(state.stats_mut().set_resource(1, Resource::Hp, 1, &data));
        state.arm_field_poison(13, pos);
        assert_eq!(state.tick_field_poison(pos, 0.1, &data), Some((0, true)));
        assert_eq!(state.stats().character(1).unwrap().current().hp, 1);
        state.set_role_controlled(0);
        assert!(state.has_field_poison());
        assert_eq!(state.tick_field_poison(pos, 3.875, &data), None);
        assert_eq!(
            state.tick_field_poison(pos, 0.125, &data),
            Some((1 - hp0, false))
        );
        assert_eq!(state.stats().character(0).unwrap().current().hp, 1);
    }

    #[test]
    fn field_poison_remedies_match_the_element_and_target_and_do_not_seed_combat_poison() {
        use fileformats::pal3::gdb::ItemDefinition;

        let single_cure = |id, element| {
            let mut item = ItemDefinition {
                id,
                category: 1,
                use_scope: 1,
                use_context: 3,
                ..Default::default()
            };
            item.conditions[element] = 2;
            item
        };
        let mut broad = single_cure(6230, 0);
        broad.conditions[..5].fill(2);
        let data = crate::openpal3::loaders::stats::test_data_with_items(&[
            single_cure(6226, 2),
            single_cure(6227, 0),
            broad,
        ]);
        let mut state = PersistentState::new(PAL3_APP_NAME.into());
        state.party_mut().set_in_team(1, true);
        for id in [6226, 6227, 6230] {
            state.inventory.add_stack(id, 1);
        }
        let pos = Vec3::new(0., 0., 0.);
        state.arm_field_poison(10, pos);
        state.set_role_controlled(1);
        state.arm_field_poison(6, pos);
        assert_eq!(state.stats().character(1).unwrap().poisons(), &[0; 5]);
        assert_eq!(
            state
                .stats()
                .item_target(state.party(), data.item(6226).unwrap(), &data),
            Some(1)
        );
        assert!(!state.use_item(0, 6226, &data));
        assert_eq!(state.inventory.quantity(6226), 1);
        assert!(state.use_item(0, 6227, &data));
        assert!(
            state.has_field_poison(),
            "curing a nonleader must not stop the leader's effect"
        );
        assert!(state.use_item(1, 6230, &data));
        assert!(!state.has_field_poison());
        assert!(!state.can_use_item(1, 6226, &data));
        assert!(!state.use_item(1, 6230, &data));
        assert_eq!(state.inventory.quantity(6230), 0);
    }

    #[test]
    fn old_saves_without_mechanisms_remain_readable() {
        let mut json = serde_json::to_value(PersistentState::new("OpenPAL3".into())).unwrap();
        json.as_object_mut().unwrap().remove("scene_mechanisms");
        json.as_object_mut().unwrap().remove("nav_layer");
        json.as_object_mut().unwrap().remove("role_controlled");
        let state: PersistentState = serde_json::from_value(json).unwrap();
        assert!(state.mechanism_states("m17", "7").is_none());
    }

    #[test]
    fn mechanism_state_roundtrips_with_case_insensitive_scene_keys() {
        let mut state = PersistentState::new("OpenPAL3".into());
        state.set_role_controlled(1);
        state.set_nav_layer(1);
        state.set_mechanism_states(
            "M17",
            "D1",
            HashMap::from([(
                8,
                MechanismState {
                    pal3a_saved_object_status: None,
                    remaining: 254,
                    switched: 1,
                    height: 25.,
                    raised: false,
                    motion: Some(40.),
                    animation_time: None,
                    switch_pass_state: None,
                    native: None,
                    layer: None,
                    platform: None,
                    interaction: None,
                    action: None,
                    hazard: None,
                    chest: None,
                    moving_floor: None,
                    switch_camera: None,
                },
            )]),
        );
        let mut json = serde_json::to_value(&state).unwrap();
        for field in ["native", "layer", "platform", "interaction"] {
            json["scene_mechanisms"]["m17/d1"]["8"]
                .as_object_mut()
                .unwrap()
                .remove(field);
        }

        let restored: PersistentState = serde_json::from_value(json).unwrap();
        assert_eq!(restored.role_controlled(), 1);
        assert_eq!(restored.nav_layer(), 1);
        let mechanism = &restored.mechanism_states("m17", "d1").unwrap()[&8];
        assert_eq!(mechanism.switched, 1);
        assert_eq!(mechanism.remaining, 254);
        assert_eq!(mechanism.height, 25.);
        assert_eq!(mechanism.motion, Some(40.));
        assert!(restored.mechanism_states("m18", "d1").is_none());
    }

    #[test]
    fn favor_penalties_wrap_and_roundtrip_without_breaking_old_saves() {
        let mut state = PersistentState::new("OpenPAL3".into());
        state.add_favor(1, -2);
        state.add_favor(2, i32::MAX);
        state.add_favor(2, 1);
        state.add_favor(-1, 20);
        state.add_favor(5, 20);
        let json = serde_json::to_string(&state).unwrap();
        let restored: PersistentState = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.favor, [0, -2, i32::MIN, 0, 0]);
        let mut old = serde_json::to_value(state).unwrap();
        old.as_object_mut().unwrap().remove("favor");
        let restored: PersistentState = serde_json::from_value(old).unwrap();
        assert_eq!(restored.favor, [0; 5]);
    }

    #[test]
    fn favorite_skips_the_native_role_and_keeps_the_extra_favor_slot() {
        for (game, excluded) in [(crate::GameType::PAL3, 4), (crate::GameType::PAL3A, 2)] {
            let mut state = PersistentState::new(game.app_name().into());
            assert_eq!(state.favorite(game), 1);
            state.add_favor(excluded, 100);
            assert_eq!(state.favorite(game), 1);
            let extra = state.favor(1) + 1;
            state.add_favor(5, extra);
            assert_eq!(state.favor(5), extra);
            assert_eq!(state.favorite(game), 5);
            state.add_favor(1, 1);
            assert_eq!(state.favorite(game), 1);
            state.add_favor(1, -20_000);
            assert_eq!(state.favorite(game), 5);
            let restored: PersistentState =
                serde_json::from_value(serde_json::to_value(&state).unwrap()).unwrap();
            assert_eq!(restored.favor(5), extra);
            assert_eq!(restored.favorite(game), 5);
        }
    }
}
