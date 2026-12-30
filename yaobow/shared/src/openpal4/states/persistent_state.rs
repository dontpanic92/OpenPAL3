use std::path::PathBuf;
use std::{
    collections::{BTreeSet, HashMap},
    ops::RangeInclusive,
};

use radiance::math::Transform;
use radiance::math::Vec3;
use serde::{Deserialize, Serialize};

use crate::openpal4::gameplay::{CharacterStats, EquipmentSlot, GameplayCatalog, PlayerEquipment};
use crate::openpal4::random::Pal4CrtRandom;
use crate::ydirs;

/// Number of fixed party slots in PAL4 (YunTianhe / HanLingsha /
/// LiuMengli / MurongZiying). Mirrors the `Player` enum in
/// `openpal4::scene`.
pub const PLAYER_COUNT: usize = 4;

/// PAL4 save namespace. Save slots live under
/// `<save_dir>/<PAL4_APP_NAME>/Save/<slot>.json`. Single source of
/// truth shared by `Pal4VmContext` (which seeds a fresh
/// `Pal4PersistentState` with it) and `Pal4Service` (whose start-menu
/// load screen peeks the same slot files).
pub const PAL4_APP_NAME: &str = "OpenPAL4";

/// Per-player progression, separate from scene visibility.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayerState {
    #[serde(default)]
    pub level: i32,
    #[serde(default)]
    pub hp: i32,
    #[serde(default)]
    pub max_hp: i32,
    #[serde(default)]
    pub mp: i32,
    #[serde(default)]
    pub max_mp: i32,
    #[serde(default)]
    pub rage: i32,
    #[serde(default)]
    pub in_team: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    team_rank: Option<i32>,
    #[serde(default)]
    pub skills: Vec<i32>,
    #[serde(default)]
    pub learned_magics: [Vec<i32>; 5],
    #[serde(default)]
    pub magic_investments: [Vec<(i32, i32)>; 5],
    #[serde(default)]
    pub equipment: PlayerEquipment,
    #[serde(default)]
    pub equipment_instances: [Option<u64>; 6],
    #[serde(default)]
    pub experience: i32,
    #[serde(default)]
    pub base_stats: CharacterStats,
    #[serde(default)]
    pub effective_stats: CharacterStats,
    #[serde(default)]
    pub favor: [i32; PLAYER_COUNT],
}

impl Default for PlayerState {
    fn default() -> Self {
        Self {
            level: 1,
            hp: 0,
            max_hp: 0,
            mp: 0,
            max_mp: 0,
            rage: 0,
            in_team: false,
            team_rank: None,
            skills: Vec::new(),
            learned_magics: Default::default(),
            magic_investments: Default::default(),
            equipment: PlayerEquipment::default(),
            equipment_instances: [None; 6],
            experience: 0,
            base_stats: CharacterStats::default(),
            effective_stats: CharacterStats::default(),
            favor: [0; PLAYER_COUNT],
        }
    }
}

impl PlayerState {
    pub const MAX_RAGE: i32 = 100;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RecentEquipment {
    item_id: i32,
    instance: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ForgedEquipmentInstance {
    pub id: u64,
    pub item_id: i32,
    pub used_potential: i32,
    pub smith_prescriptions: Vec<i32>,
    pub magic_prescription: Option<i32>,
    pub bonus_stats: CharacterStats,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(in crate::openpal4) struct MinimapSnapshot {
    pub level: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub masks: Vec<Option<MinimapMask>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(in crate::openpal4) struct MinimapMask {
    pub dimensions: (u32, u32),
    pub centers: Vec<usize>,
}

/// Serializable snapshot of PAL4 game progress. Saved as slot-based
/// JSON under `<save_dir>/<app_name>/Save/<slot>.json`, mirroring the
/// OpenPAL3 `PersistentState` convention.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Pal4PersistentState {
    app_name: String,
    #[serde(default)]
    money: i32,
    #[serde(default)]
    quest_percentage: i32,
    #[serde(default)]
    arena_skill_disabled: bool,
    #[serde(default)]
    leader: usize,
    #[serde(default)]
    scene_name: String,
    #[serde(default)]
    block_name: String,
    /// PAL4 `giArenaLoad`'s third argument: the lettered sibling folder
    /// (e.g. `M06/1A`) that carries the block's gameplay data when the
    /// geometry block ships none. Empty ≡ "same folder as `block_name`".
    /// Absent in older saves.
    #[serde(default)]
    sub_block_name: String,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub(in crate::openpal4) minimaps: HashMap<String, MinimapSnapshot>,
    #[serde(default)]
    position: Option<Vec3>,
    /// Leader facing direction (degrees, yaw about world-up) at save
    /// time, restored alongside `position` so the player stands facing
    /// the same way. `None` in older saves.
    #[serde(default)]
    direction: Option<f32>,
    /// Whether player control is locked (cutscene). A brand-new
    /// playthrough starts **locked** (`Pal4PersistentState::new` sets
    /// `true`) so the new-game intro plays out before the player gets
    /// control — this is the single source of truth, honoured both at
    /// `Pal4VmContext` construction and by the `giNewGame` reset.
    /// The `#[serde(default)]` is independent and yields `false` for
    /// older saves that lack the field (they were always taken during
    /// free movement, so they remain controllable after load).
    #[serde(default)]
    player_locked: bool,
    /// Full camera transform (position + orientation) at save time, so
    /// a load restores the exact view. `None` in older saves (and when
    /// no scene camera exists), in which case the loaded scene keeps
    /// its default camera. The PAL4 gameplay camera is static between
    /// cinematic camera runs, so persisting the transform is exact.
    #[serde(default)]
    camera: Option<Transform>,
    #[serde(default = "default_camera_follow_players")]
    camera_follow_players: [bool; PLAYER_COUNT],
    #[serde(default = "default_camera_orbit")]
    camera_orbit: [f32; 3],
    #[serde(default)]
    camera_mode: Option<i32>,
    #[serde(default)]
    camera_target: Option<Vec3>,
    #[serde(default)]
    camera_quake: Option<super::super::camera_quake::CameraQuake>,
    #[serde(default)]
    players: HashMap<usize, PlayerState>,
    /// Inventory / owned equipment as item-id -> count.
    #[serde(default)]
    inventory: HashMap<i32, i32>,
    #[serde(default)]
    object_rewards: HashMap<String, super::super::rewards::RewardProgress>,
    #[serde(default)]
    object_motions: HashMap<String, super::super::mechanisms::MotionProgress>,
    #[serde(default)]
    fixed_platforms: HashMap<String, super::super::platforms::FixedPlatformProgress>,
    #[serde(default)]
    traversal_controllers: HashMap<String, super::super::traversal_controller::TraversalProgress>,
    #[serde(default)]
    static_activations: HashMap<String, super::super::item_activation::StaticActivationProgress>,
    #[serde(default)]
    effect_activations: HashMap<String, bool>,
    #[serde(default)]
    flag_activations: HashMap<String, bool>,
    #[serde(default)]
    quake_exhausted: HashMap<String, bool>,
    #[serde(default)]
    timer_activations: HashMap<String, bool>,
    #[serde(default)]
    model_activations: HashMap<String, bool>,
    #[serde(default)]
    recent_properties: Vec<i32>,
    #[serde(default)]
    property_acquisition_order: Vec<i32>,
    #[serde(default)]
    property_use_cache: [i32; 5],
    #[serde(default)]
    equipment_acquisition_order: Vec<i32>,
    #[serde(default)]
    recent_equipment: Vec<RecentEquipment>,
    #[serde(default)]
    next_equipment_instance: u64,
    // Consecutive grants can be large; keep their handles as ranges, not one row per copy.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    backpack_equipment: HashMap<i32, Vec<RangeInclusive<u64>>>,
    // Retail can erase a bag record without clearing inactive roles' references.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    removed_equipment_references: BTreeSet<u64>,
    /// Snapshot of the shared angelscript `ScriptGlobalContext.vars`,
    /// which hold cross-scene story-plot flags.
    #[serde(default)]
    script_globals: Vec<u32>,
    #[serde(default = "default_menu_grants")]
    menu_grants: [bool; 8],
    /// Native `giGrantMagicSystem(magic1, magic2)` flags (`0x14` = elements, `0x13` = learn).
    #[serde(default = "default_magic_system_grants")]
    magic_system_grants: [bool; 2],
    /// Native `giGrantSmithSystem(s1, s2, s3, s4)` flags (`0x0f..=0x12`).
    #[serde(default = "default_smith_system_grants")]
    smith_system_grants: [bool; 4],
    /// Unlocked `Prescription` IDs added via `giAddPrescription`.
    #[serde(default)]
    prescriptions: Vec<i32>,
    /// Per-instance Smithery/AddMagic upgrades keyed by unique equipment instance ID.
    #[serde(default)]
    forged_instances: HashMap<u64, ForgedEquipmentInstance>,
    /// Native 256-bit `HelpWindow` read-tip set (`0x4a7330`), persisted as sorted tip IDs.
    #[serde(default)]
    read_help_tips: Vec<i32>,
    /// Native `SystemSetting` `SettingWindow1` gameplay toggles (`0x005cc200` defaults):
    /// `auto_battle` (0=off, 1=on, 2=ask), `battle_seq` (0=party, 1=enemy, 2=all),
    /// `show_intro` (1=on, 0=off), `clip_distance` (0=far, 1=near).
    #[serde(default)]
    auto_battle: i32,
    #[serde(default = "default_battle_seq")]
    battle_seq: i32,
    #[serde(default = "default_show_intro")]
    show_intro: i32,
    #[serde(default = "default_clip_distance")]
    clip_distance: i32,
    /// Native `SystemSetting` `SettingWindow2` (`StaticInfo1..12`) cumulative statistics.
    #[serde(default)]
    collected_equips: Vec<i32>,
    #[serde(default)]
    collected_properties: Vec<i32>,
    #[serde(default)]
    defeated_monsters: Vec<i32>,
    #[serde(default)]
    battle_wins: i32,
    #[serde(default)]
    battle_flees: i32,
    #[serde(default)]
    forbidden_skills: std::collections::BTreeSet<(usize, i32)>,
    #[serde(default)]
    battle_grades: [i32; 5],
    #[serde(default)]
    play_seconds: f64,
    #[serde(default)]
    pub(in crate::openpal4) ui_timer_save_data: i32,
    #[serde(default, rename = "MovieFlag")]
    pub(in crate::openpal4) movie_unlocks: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    thumbnail_png: Option<Vec<u8>>,
}

fn default_battle_seq() -> i32 {
    2
}

fn default_show_intro() -> i32 {
    1
}

fn default_clip_distance() -> i32 {
    1
}

fn default_menu_grants() -> [bool; 8] {
    [true; 8]
}

fn default_magic_system_grants() -> [bool; 2] {
    [true; 2]
}

fn default_smith_system_grants() -> [bool; 4] {
    [true; 4]
}

fn default_camera_follow_players() -> [bool; PLAYER_COUNT] {
    [true; PLAYER_COUNT]
}

pub(crate) fn default_camera_orbit() -> [f32; 3] {
    [0., 300., 300.]
}

impl Pal4PersistentState {
    /// Ten native pages of ten slots. Debug hotkeys still address slots 1–4.
    pub const SLOT_COUNT: i32 = 100;

    pub fn new(app_name: String) -> Self {
        let mut players = HashMap::new();
        for slot in 0..PLAYER_COUNT {
            players.insert(slot, PlayerState::default());
        }

        Self {
            app_name,
            money: 0,
            quest_percentage: 0,
            arena_skill_disabled: false,
            leader: 0,
            scene_name: String::new(),
            block_name: String::new(),
            sub_block_name: String::new(),
            minimaps: HashMap::new(),
            position: None,
            camera: None,
            camera_follow_players: default_camera_follow_players(),
            camera_orbit: default_camera_orbit(),
            camera_mode: None,
            camera_target: None,
            camera_quake: None,
            direction: None,
            // A fresh playthrough starts control-locked so the new-game
            // opening cutscene runs before the player gets control. The
            // serde default for this field stays `false` (older saves
            // without it were taken during free movement).
            player_locked: true,
            players,
            inventory: HashMap::new(),
            object_rewards: HashMap::new(),
            object_motions: HashMap::new(),
            fixed_platforms: HashMap::new(),
            traversal_controllers: HashMap::new(),
            static_activations: HashMap::new(),
            effect_activations: HashMap::new(),
            flag_activations: HashMap::new(),
            quake_exhausted: HashMap::new(),
            timer_activations: HashMap::new(),
            model_activations: HashMap::new(),
            recent_properties: Vec::new(),
            property_acquisition_order: Vec::new(),
            property_use_cache: [0; 5],
            equipment_acquisition_order: Vec::new(),
            recent_equipment: Vec::new(),
            next_equipment_instance: 0,
            backpack_equipment: HashMap::new(),
            removed_equipment_references: BTreeSet::new(),
            script_globals: Vec::new(),
            menu_grants: default_menu_grants(),
            magic_system_grants: default_magic_system_grants(),
            smith_system_grants: default_smith_system_grants(),
            prescriptions: Vec::new(),
            forged_instances: HashMap::new(),
            read_help_tips: Vec::new(),
            auto_battle: 0,
            battle_seq: default_battle_seq(),
            show_intro: default_show_intro(),
            clip_distance: default_clip_distance(),
            collected_equips: Vec::new(),
            collected_properties: Vec::new(),
            defeated_monsters: Vec::new(),
            battle_wins: 0,
            battle_flees: 0,
            forbidden_skills: std::collections::BTreeSet::new(),
            battle_grades: [0; 5],
            play_seconds: 0.0,
            ui_timer_save_data: 0,
            movie_unlocks: 0,
            thumbnail_png: None,
        }
    }

    fn get_data_dir(app_name: &str) -> PathBuf {
        ydirs::save_dir().join(app_name)
    }

    /// Load the persistent state for `app_name` from the given slot.
    /// Returns an error if the slot file is missing or malformed; the
    /// caller decides whether to fall back to a fresh state.
    pub fn load(app_name: &str, slot: i32) -> anyhow::Result<Self> {
        let path = Self::slot_path(app_name, slot);
        let content = std::fs::read_to_string(path)?;
        let mut state: Self = serde_json::from_str(&content)?;
        state.app_name = app_name.to_owned();
        state.restore_equipment_handle_cursor()?;
        Ok(state)
    }

    pub(crate) fn slot_path(app_name: &str, slot: i32) -> PathBuf {
        Self::get_data_dir(app_name)
            .join("Save")
            .join(format!("{slot}.json"))
    }

    pub(crate) fn thumbnail(&self) -> Option<&[u8]> {
        self.thumbnail_png.as_deref()
    }

    pub(crate) fn set_thumbnail(&mut self, png: Option<Vec<u8>>) {
        self.thumbnail_png = png;
    }

    /// Read a save slot for display purposes only. Returns `None` when
    /// the slot file is missing or malformed (the start-menu load
    /// screen renders such slots as empty / non-selectable).
    pub fn peek(app_name: &str, slot: i32) -> Option<Self> {
        Self::load(app_name, slot).ok()
    }

    /// Short human-readable one-line summary of this save for the load
    /// screen: scene/block location plus quest completion. Falls back
    /// to a generic label when no scene was recorded.
    pub fn summary(&self) -> String {
        if self.scene_name.is_empty() {
            return format!("Quest {}%", self.quest_percentage);
        }
        if self.block_name.is_empty() {
            format!("{} - Quest {}%", self.scene_name, self.quest_percentage)
        } else {
            format!(
                "{}/{} - Quest {}%",
                self.scene_name, self.block_name, self.quest_percentage
            )
        }
    }

    /// Persist this state to the given slot. Negative slots are
    /// ignored (matching the OpenPAL3 "no slot selected" sentinel).
    pub fn save(&self, slot: i32) {
        if slot < 0 {
            return;
        }
        match self.try_save(slot) {
            Ok(()) => log::info!("Game saved to slot {slot}"),
            Err(error) => log::error!("Cannot save slot {slot}: {error}"),
        }
    }

    pub fn try_save(&self, slot: i32) -> anyhow::Result<()> {
        anyhow::ensure!(slot >= 0, "Invalid save slot");
        self.save_to_path(&Self::slot_path(&self.app_name, slot))
    }

    pub(crate) fn save_to_path(&self, path: &std::path::Path) -> anyhow::Result<()> {
        Self::write_save_data(path, &serde_json::to_vec_pretty(self)?)
    }

    pub(in crate::openpal4) fn write_save_data(
        path: &std::path::Path,
        content: &[u8],
    ) -> anyhow::Result<()> {
        use std::io::Write;
        std::fs::create_dir_all(
            path.parent()
                .ok_or_else(|| anyhow::anyhow!("No save directory"))?,
        )?;
        let temporary = path.with_extension(format!("json.{}.tmp", std::process::id()));
        let result = (|| -> anyhow::Result<()> {
            let mut file = std::fs::File::create(&temporary)?;
            file.write_all(content)?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&temporary, path)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&temporary);
        }
        result
    }

    pub fn app_name(&self) -> &str {
        self.app_name.as_str()
    }

    pub fn menu_enabled(&self, tab: i32) -> bool {
        self.menu_grants.get(tab as usize).copied().unwrap_or(false)
    }

    pub fn grant_menu(&mut self, tab: i32, enabled: bool) {
        if let Some(grant) = self.menu_grants.get_mut(tab as usize) {
            *grant = enabled;
        }
    }

    fn property_use_plan(
        &self,
        role: usize,
        id: i32,
        catalog: &GameplayCatalog,
    ) -> Option<Vec<(usize, i32, i32)>> {
        let item = catalog.properties.get(&id)?;
        if !self.has_equipment(id)
            || !item.usable_in_menu
            || item.category != 0
            || ![1, 3].contains(&item.target)
        {
            return None;
        }
        let effects = catalog.recovery_effects(item.skill_id)?;
        let mut changes = Vec::new();
        for slot in 0..PLAYER_COUNT {
            if item.target == 1 && slot != role {
                continue;
            }
            let player = self.player(slot)?;
            if !player.in_team || player.hp <= 0 || !item.usable_by[slot] {
                continue;
            }
            let (mut hp, mut mp) = (player.hp, player.mp);
            for effect in &effects {
                let (value, maximum) = if effect.hp {
                    (&mut hp, player.max_hp)
                } else {
                    (&mut mp, player.max_mp)
                };
                let amount = if effect.proportional {
                    maximum as f32 * effect.amount
                } else {
                    effect.amount
                };
                *value = ((*value as f32 + amount) as i32).clamp(0, maximum);
            }
            if hp != player.hp || mp != player.mp {
                changes.push((slot, hp, mp));
            }
        }
        if changes.is_empty() {
            None
        } else {
            Some(changes)
        }
    }

    pub fn can_use_property(&self, role: usize, id: i32, catalog: &GameplayCatalog) -> bool {
        role < PLAYER_COUNT && self.property_use_plan(role, id, catalog).is_some()
    }

    pub fn can_target_property(&self, role: usize, id: i32, catalog: &GameplayCatalog) -> bool {
        if role >= PLAYER_COUNT {
            return false;
        }
        let Some(item) = catalog.properties.get(&id) else {
            return false;
        };
        let Some(player) = self.player(role) else {
            return false;
        };
        self.has_equipment(id)
            && item.usable_in_menu
            && item.category == 0
            && [1, 3].contains(&item.target)
            && catalog.recovery_effects(item.skill_id).is_some()
            && player.in_team
            && player.hp > 0
            && item.usable_by[role]
    }

    pub fn use_property(&mut self, role: usize, id: i32, catalog: &GameplayCatalog) -> bool {
        if role >= PLAYER_COUNT {
            return false;
        }
        let Some(changes) = self.property_use_plan(role, id, catalog) else {
            return false;
        };
        for (slot, hp, mp) in changes {
            let player = self.player_mut(slot);
            player.hp = hp;
            player.mp = mp;
        }
        self.remove_equipment(id, 1);
        true
    }

    // --- Money ---------------------------------------------------------

    pub fn money(&self) -> i32 {
        self.money
    }

    pub(crate) fn object_reward(
        &self,
        key: &str,
    ) -> Option<&super::super::rewards::RewardProgress> {
        self.object_rewards.get(key)
    }

    pub(crate) fn object_motion(
        &self,
        key: &str,
    ) -> Option<&super::super::mechanisms::MotionProgress> {
        self.object_motions.get(key)
    }

    pub(crate) fn set_object_motion(
        &mut self,
        key: String,
        progress: super::super::mechanisms::MotionProgress,
    ) {
        self.object_motions.insert(key, progress);
    }

    pub(crate) fn fixed_platform(
        &self,
        key: &str,
    ) -> Option<&super::super::platforms::FixedPlatformProgress> {
        self.fixed_platforms.get(key)
    }

    pub(crate) fn traversal_controller(
        &self,
        key: &str,
    ) -> Option<&super::super::traversal_controller::TraversalProgress> {
        self.traversal_controllers.get(key)
    }

    pub(crate) fn static_activation(
        &self,
        key: &str,
    ) -> Option<&super::super::item_activation::StaticActivationProgress> {
        self.static_activations.get(key)
    }

    pub(crate) fn effect_activation(&self, key: &str) -> Option<bool> {
        self.effect_activations.get(key).copied()
    }

    pub(crate) fn set_effect_activation(&mut self, key: String, active: bool) {
        self.effect_activations.insert(key, active);
    }

    pub(crate) fn flag_activation(&self, key: &str) -> Option<bool> {
        self.flag_activations.get(key).copied()
    }

    pub(crate) fn set_flag_activation(&mut self, key: String, active: bool) {
        self.flag_activations.insert(key, active);
    }

    pub(crate) fn quake_exhausted(&self, key: &str) -> bool {
        self.quake_exhausted.get(key).copied().unwrap_or(false)
    }

    pub(crate) fn set_quake_exhausted(&mut self, key: String, exhausted: bool) {
        if exhausted {
            self.quake_exhausted.insert(key, true);
        } else {
            self.quake_exhausted.remove(&key);
        }
    }

    pub(crate) fn timer_activation(&self, key: &str) -> Option<bool> {
        self.timer_activations.get(key).copied()
    }

    pub(crate) fn set_timer_activation(&mut self, key: String, active: bool) {
        self.timer_activations.insert(key, active);
    }

    pub(crate) fn model_activation(&self, key: &str) -> Option<bool> {
        self.model_activations.get(key).copied()
    }

    pub(crate) fn set_model_activation(&mut self, key: String, active: bool) {
        self.model_activations.insert(key, active);
    }

    pub(crate) fn set_static_activation(
        &mut self,
        key: String,
        progress: super::super::item_activation::StaticActivationProgress,
    ) {
        self.static_activations.insert(key, progress);
    }

    pub(crate) fn set_traversal_controller(
        &mut self,
        key: String,
        progress: super::super::traversal_controller::TraversalProgress,
    ) {
        self.traversal_controllers.insert(key, progress);
    }

    pub(crate) fn set_fixed_platform(
        &mut self,
        key: String,
        progress: super::super::platforms::FixedPlatformProgress,
    ) {
        self.fixed_platforms.insert(key, progress);
    }

    pub(crate) fn set_object_reward(
        &mut self,
        key: String,
        progress: super::super::rewards::RewardProgress,
    ) {
        self.object_rewards.insert(key, progress);
    }

    pub fn play_seconds(&self) -> f64 {
        self.play_seconds
    }

    pub fn advance_play_time(&mut self, seconds: f32) {
        if seconds.is_finite() && seconds > 0.0 {
            self.play_seconds = (self.play_seconds + seconds as f64).min(i32::MAX as f64);
        }
    }

    pub fn add_money(&mut self, amount: i32) {
        self.money = self.money.saturating_add(amount).clamp(0, 9_999_999);
    }

    pub(in crate::openpal4) fn apply_scripted_money_grant(&mut self, amount: i32) {
        self.money = self.money.wrapping_add(amount).clamp(0, 9_999_999);
    }

    pub(in crate::openpal4) fn apply_scripted_payment(&mut self, amount: i32) {
        self.money = self.money.wrapping_sub(amount).clamp(0, 9_999_999);
    }

    /// Deduct `amount` from money, clamping at zero. Returns `true`
    /// when the player had enough to cover the full cost.
    pub fn pay_money(&mut self, amount: i32) -> bool {
        let enough = self.money >= amount;
        self.add_money(amount.saturating_neg());
        enough
    }

    // --- Quest ---------------------------------------------------------

    pub fn quest_percentage(&self) -> i32 {
        self.quest_percentage
    }

    pub fn add_quest_percentage(&mut self, delta: i32) {
        self.quest_percentage = (self.quest_percentage + delta).clamp(0, 100);
    }

    pub fn is_help_tip_read(&self, id: i32) -> bool {
        (0..256).contains(&id) && self.read_help_tips.binary_search(&id).is_ok()
    }

    pub fn mark_help_tip_read(&mut self, id: i32) {
        if !(0..256).contains(&id) {
            return;
        }
        if let Err(pos) = self.read_help_tips.binary_search(&id) {
            self.read_help_tips.insert(pos, id);
        }
    }

    /// Native `SystemSetting` `SettingWindow1` getter (`0x0048073f..0x004807d0`):
    /// `0` = auto_battle, `1` = battle_seq, `2` = show_intro, `3` = clip_distance.
    pub fn gameplay_setting(&self, kind: i32) -> i32 {
        match kind {
            0 => self.auto_battle,
            1 => self.battle_seq,
            2 => self.show_intro,
            3 => self.clip_distance,
            _ => 0,
        }
    }

    /// Native camera clipping cutoff (`0x005cc2f0`): `clip_distance == 0` (far) selects
    /// `1800.0`, while `clip_distance != 0` (near, default) selects `1200.0`.
    pub fn camera_clip_distance(&self) -> f32 {
        if self.clip_distance != 0 {
            1200.
        } else {
            1800.
        }
    }

    /// Native `SystemSetting` `SettingWindow1` setter (`0x004815e0..0x00481718`).
    pub fn set_gameplay_setting(&mut self, kind: i32, value: i32) {
        match kind {
            0 => self.auto_battle = value.clamp(0, 2),
            1 => self.battle_seq = value.clamp(0, 2),
            2 => self.show_intro = if value != 0 { 1 } else { 0 },
            3 => self.clip_distance = if value != 0 { 1 } else { 0 },
            _ => {}
        }
    }

    pub fn record_collected_equip(&mut self, id: i32) {
        if id > 0 {
            if let Err(pos) = self.collected_equips.binary_search(&id) {
                self.collected_equips.insert(pos, id);
            }
        }
    }

    pub fn record_collected_property(&mut self, id: i32) {
        if id > 0 {
            if let Err(pos) = self.collected_properties.binary_search(&id) {
                self.collected_properties.insert(pos, id);
            }
        }
    }

    pub fn set_player_forbidden_skill(&mut self, slot: usize, skill_id: i32, forbidden: bool) {
        if slot >= PLAYER_COUNT {
            return;
        }
        if forbidden {
            self.forbidden_skills.insert((slot, skill_id));
        } else {
            self.forbidden_skills.remove(&(slot, skill_id));
        }
    }

    pub fn is_skill_forbidden(&self, slot: usize, skill_id: i32) -> bool {
        self.forbidden_skills.contains(&(slot, skill_id))
    }

    pub fn forbidden_skills(&self) -> &std::collections::BTreeSet<(usize, i32)> {
        &self.forbidden_skills
    }

    pub fn collected_equipment_count(&self, catalog: &GameplayCatalog) -> usize {
        let mut ids: std::collections::BTreeSet<i32> = self
            .collected_equips
            .iter()
            .copied()
            .filter(|id| catalog.equipment.contains_key(id))
            .collect();
        for (&id, &qty) in &self.inventory {
            if qty > 0 && catalog.equipment.contains_key(&id) {
                ids.insert(id);
            }
        }
        for player in self.players.values() {
            for id in player.equipment.ids() {
                if id > 0 && catalog.equipment.contains_key(&id) {
                    ids.insert(id);
                }
            }
        }
        ids.len()
    }

    pub fn collected_property_count(&self, catalog: &GameplayCatalog) -> usize {
        let mut ids: std::collections::BTreeSet<i32> = self
            .collected_properties
            .iter()
            .copied()
            .filter(|id| catalog.properties.contains_key(id))
            .collect();
        for (&id, &qty) in &self.inventory {
            if qty > 0 && catalog.properties.contains_key(&id) {
                ids.insert(id);
            }
        }
        ids.len()
    }

    pub fn opened_chest_count(&self) -> usize {
        self.object_rewards
            .values()
            .filter(|progress| progress.remaining == 0)
            .count()
    }

    pub fn defeated_monster_count(&self) -> usize {
        self.defeated_monsters.len()
    }

    pub fn battle_wins(&self) -> i32 {
        self.battle_wins
    }

    pub fn battle_flees(&self) -> i32 {
        self.battle_flees
    }

    pub fn battle_grade_count(&self, grade: usize) -> i32 {
        self.battle_grades.get(grade).copied().unwrap_or(0)
    }

    pub fn record_battle_victory(&mut self, grade_index: usize, defeated_monster_ids: &[i32]) {
        self.battle_wins += 1;
        if let Some(slot) = self.battle_grades.get_mut(grade_index) {
            *slot += 1;
        }
        for &mid in defeated_monster_ids {
            if !self.defeated_monsters.contains(&mid) {
                self.defeated_monsters.push(mid);
            }
        }
    }

    pub fn record_battle_flee(&mut self) {
        self.battle_flees += 1;
    }

    // --- Players -------------------------------------------------------

    pub fn player(&self, slot: usize) -> Option<&PlayerState> {
        self.players.get(&slot)
    }

    pub fn player_mut(&mut self, slot: usize) -> &mut PlayerState {
        self.players.entry(slot).or_default()
    }

    pub fn initialize_players(&mut self, catalog: &GameplayCatalog) -> anyhow::Result<()> {
        for slot in 0..PLAYER_COUNT {
            self.player_mut(slot).base_stats = catalog.roles[&slot].stats.clone();
            self.set_player_level(slot, 1, catalog)?;
        }
        self.set_in_team(0, true);
        Ok(())
    }

    pub fn set_player_level(
        &mut self,
        slot: usize,
        level: i32,
        catalog: &GameplayCatalog,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(slot < PLAYER_COUNT, "invalid PAL4 player {slot}");
        let definition = catalog
            .levels
            .get(&(slot, level))
            .ok_or_else(|| anyhow::anyhow!("missing PAL4 player {slot}, level {level}"))?;
        let lower = catalog
            .levels
            .get(&(slot, level - 1))
            .map(|row| row.experience)
            .unwrap_or(0);
        let upper = definition.experience.saturating_sub(1);
        anyhow::ensure!(
            lower <= upper,
            "invalid PAL4 experience bounds for level {level}"
        );
        let player = self.player_mut(slot);
        let previous = player.base_stats.clone();
        player.base_stats = definition.stats.clone();
        // Native level assignment preserves learned elemental affinities.
        for name in [
            "EFE_WATER",
            "EFE_FIRE",
            "EFE_THUNDER",
            "EFE_AIR",
            "EFE_EARTH",
        ] {
            player
                .base_stats
                .integers
                .insert(name.to_string(), previous.integer(name));
        }
        player.level = level;
        player.experience = player.experience.clamp(lower, upper);
        self.recalculate_player(slot, catalog)?;
        self.set_full_hp(slot);
        self.set_full_mp(slot);
        Ok(())
    }

    pub fn player_level(&self, slot: usize) -> i32 {
        self.players.get(&slot).map(|p| p.level).unwrap_or(1)
    }

    pub fn set_in_team(&mut self, slot: usize, in_team: bool) {
        if slot < PLAYER_COUNT {
            self.player_mut(slot).in_team = in_team;
        }
    }

    pub(in crate::openpal4) fn change_script_team_membership(
        &mut self,
        slot: usize,
        joining: bool,
        catalog: &GameplayCatalog,
    ) -> anyhow::Result<bool> {
        anyhow::ensure!(slot < PLAYER_COUNT, "invalid PAL4 player {slot}");
        if self.player(slot).is_some_and(|player| player.in_team) == joining {
            return Ok(false);
        }

        let mut members: Vec<_> = (0..PLAYER_COUNT)
            .filter(|&role| role != slot && self.player(role).is_some_and(|p| p.in_team))
            .collect();
        // Saves without ranks retain their previous absolute-slot ordering.
        members.sort_by_key(|&role| {
            self.player(role)
                .and_then(|p| p.team_rank)
                .unwrap_or(role as i32)
        });
        if joining {
            self.validate_joining_equipment(slot, &members, catalog)?;
            members.push(slot);
        }
        self.set_in_team(slot, joining);
        for (rank, role) in members.into_iter().enumerate() {
            self.player_mut(role).team_rank = Some(rank as i32);
        }
        Ok(true)
    }

    fn validate_joining_equipment(
        &mut self,
        role: usize,
        members: &[usize],
        catalog: &GameplayCatalog,
    ) -> anyhow::Result<()> {
        const SLOTS: [EquipmentSlot; 6] = [
            EquipmentSlot::Weapon,
            EquipmentSlot::Head,
            EquipmentSlot::Body,
            EquipmentSlot::Feet,
            EquipmentSlot::AccessoryOne,
            EquipmentSlot::AccessoryTwo,
        ];
        let mut cleared = false;
        for position in SLOTS {
            let Some(id) = self.equipment_reference_at(role, position as usize) else {
                continue;
            };
            let instance = self
                .player(role)
                .and_then(|p| p.equipment_instances[position as usize]);
            // Equipment definitions can repeat; retail compares instance IDs.
            let invalid = !catalog.equipment.contains_key(&id)
                || instance.is_some_and(|handle| {
                    self.removed_equipment_references.contains(&handle)
                        || self
                            .forged_instances
                            .get(&handle)
                            .is_some_and(|record| record.item_id != id)
                        || members.iter().any(|&member| {
                            self.player(member)
                                .is_some_and(|p| p.equipment_instances.contains(&Some(handle)))
                        })
                });
            if invalid {
                let player = self.player_mut(role);
                *player.equipment.at_mut(position) = None;
                player.equipment_instances[position as usize] = None;
                if let Some(handle) = instance {
                    self.prune_removed_equipment_reference(handle);
                }
                cleared = true;
            }
        }
        if cleared {
            self.recalculate_player(role, catalog)?;
        }
        Ok(())
    }

    pub fn add_skill(&mut self, slot: usize, skill_id: i32) {
        let player = self.player_mut(slot);
        if !player.skills.contains(&skill_id) {
            player.skills.push(skill_id);
            player.skills.sort_unstable();
        }
    }

    /// Script grants create an equipped copy, without consuming backpack stock.
    pub fn add_player_equip(
        &mut self,
        slot: usize,
        equip_id: i32,
        catalog: &GameplayCatalog,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(slot < PLAYER_COUNT, "invalid PAL4 player {slot}");
        let definition = catalog
            .equipment
            .get(&equip_id)
            .ok_or_else(|| anyhow::anyhow!("unknown PAL4 equipment {equip_id}"))?;
        let position = self.player_mut(slot).equipment.script_slot(definition.kind);
        let previous = *self.player_mut(slot).equipment.at_mut(position);
        if let Some(previous) = self.equipped_item_at(slot, position as usize) {
            anyhow::ensure!(
                self.equipment_count(previous) < i32::MAX,
                "PAL4 backpack quantity overflow for {previous}"
            );
            self.ensure_backpack_handles(previous);
        }
        let range = self.reserve_equipment_handles(1);
        let instance = *range.start();
        if !self.equipment_acquisition_order.contains(&equip_id) {
            self.equipment_acquisition_order.push(equip_id);
        }
        self.note_recent_equipment(equip_id, range);
        let player = self.player_mut(slot);
        *player.equipment.at_mut(position) = Some(equip_id);
        let previous_instance = player.equipment_instances[position as usize].replace(instance);
        if let Some(previous) = previous {
            self.return_equipment_to_backpack(previous, previous_instance);
        }
        self.recalculate_player(slot, catalog)
    }

    pub fn recalculate_player(
        &mut self,
        slot: usize,
        catalog: &GameplayCatalog,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(slot < PLAYER_COUNT, "invalid PAL4 player {slot}");
        let instance_bonuses: Vec<CharacterStats> = self
            .player(slot)
            .map(|player| {
                player
                    .equipment_instances
                    .iter()
                    .flatten()
                    .filter_map(|id| self.forged_instances.get(id).map(|f| f.bonus_stats.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let equipment: [_; 6] =
            std::array::from_fn(|position| self.equipped_item_at(slot, position));
        let player = self.player_mut(slot);
        let mut effective = player.base_stats.clone();
        for id in equipment.into_iter().flatten() {
            let equipment = catalog
                .equipment
                .get(&id)
                .ok_or_else(|| anyhow::anyhow!("unknown equipped PAL4 item {id}"))?;
            effective.add(&equipment.stats);
        }
        for bonus in &instance_bonuses {
            effective.add(bonus);
        }
        const ELEMENT_KEYS: [&str; 5] = [
            "EFE_WATER",
            "EFE_FIRE",
            "EFE_THUNDER",
            "EFE_AIR",
            "EFE_EARTH",
        ];
        for (element, key) in ELEMENT_KEYS.iter().enumerate() {
            let bonus: i32 = player.magic_investments[element]
                .iter()
                .map(|(_, points)| *points)
                .sum();
            if bonus != 0 {
                let entry = effective.integers.entry((*key).to_string()).or_default();
                *entry = entry.saturating_add(bonus);
            }
        }
        player.max_hp = effective.integer("CA_MAX_HP").max(0);
        player.max_mp = effective.integer("CA_MAX_MP").max(0);
        player.hp = player.hp.clamp(0, player.max_hp);
        player.mp = player.mp.clamp(0, player.max_mp);
        player.rage = player.rage.clamp(0, PlayerState::MAX_RAGE);
        player.effective_stats = effective;
        Ok(())
    }

    /// Inventory comparison uses the latest forged backpack copy, if any.
    pub fn compare_equipment_stat(
        &self,
        role: usize,
        item_id: i32,
        stat_name: &str,
        catalog: &GameplayCatalog,
    ) -> i32 {
        self.project_equipment_delta(
            role,
            item_id,
            self.backpack_forged_instance(item_id)
                .map(|instance| instance.id),
            stat_name,
            catalog,
        )
    }

    /// Project the selected copy (or a plain item) while retaining other slots
    /// and magic investments.
    pub(in crate::openpal4) fn project_equipment_delta(
        &self,
        role: usize,
        item_id: i32,
        handle: Option<u64>,
        stat_name: &str,
        catalog: &GameplayCatalog,
    ) -> i32 {
        let Some(player) = self.player(role) else {
            return 0;
        };
        if !catalog.can_equip(role, player.level, item_id) {
            return 0;
        }
        let Some(candidate) = catalog.equipment.get(&item_id) else {
            return 0;
        };
        let position = player.equipment.script_slot(candidate.kind) as usize;
        let mut predicted = player.base_stats.integer(stat_name);
        for slot_idx in 0..6 {
            if slot_idx == position {
                predicted = predicted.saturating_add(candidate.stats.integer(stat_name));
                if let Some(bonus) = handle
                    .and_then(|handle| self.forged_instances.get(&handle))
                    .filter(|instance| instance.item_id == item_id)
                {
                    predicted = predicted.saturating_add(bonus.bonus_stats.integer(stat_name));
                }
            } else if let Some(equipped_id) = self.equipped_item_at(role, slot_idx) {
                let Some(equipped) = catalog.equipment.get(&equipped_id) else {
                    return 0;
                };
                predicted = predicted.saturating_add(equipped.stats.integer(stat_name));
                if let Some(bonus) = player.equipment_instances[slot_idx]
                    .and_then(|inst_id| self.forged_instances.get(&inst_id))
                {
                    predicted = predicted.saturating_add(bonus.bonus_stats.integer(stat_name));
                }
            }
        }
        const ELEMENT_KEYS: [&str; 5] = [
            "EFE_WATER",
            "EFE_FIRE",
            "EFE_THUNDER",
            "EFE_AIR",
            "EFE_EARTH",
        ];
        if let Some(element) = ELEMENT_KEYS.iter().position(|&key| key == stat_name) {
            let bonus: i32 = player.magic_investments[element]
                .iter()
                .map(|(_, points)| *points)
                .sum();
            predicted = predicted.saturating_add(bonus);
        }
        predicted.saturating_sub(player.effective_stats.integer(stat_name))
    }

    pub fn grant_magic_system(&mut self, elements_granted: bool, learn_granted: bool) {
        self.magic_system_grants = [elements_granted, learn_granted];
    }

    pub fn magic_elements_granted(&self) -> bool {
        self.magic_system_grants[0]
    }

    pub fn magic_learn_granted(&self) -> bool {
        self.magic_system_grants[1]
    }

    /// Native total 仙灵 points (`0x00584580`): `level + 9` for Mengli (`role == 2`),
    /// `level + 4` for all other playable roles.
    pub fn magic_total_points(&self, role: usize) -> i32 {
        let Some(player) = self.player(role) else {
            return 0;
        };
        player.level + if role == 2 { 9 } else { 4 }
    }

    /// Native `MagicManager::getElementUsedPoints` (`0x0042fa20`).
    pub fn magic_element_used_points(&self, role: usize, element: usize) -> i32 {
        if element >= 5 {
            return 0;
        }
        self.player(role).map_or(0, |player| {
            player.magic_investments[element]
                .iter()
                .map(|(_, points)| *points)
                .sum()
        })
    }

    /// Native `MagicManager::getRemainingPoints` (`0x0042fa70`).
    pub fn magic_remaining_points(&self, role: usize) -> i32 {
        let used: i32 = (0..5)
            .map(|element| self.magic_element_used_points(role, element))
            .sum();
        self.magic_total_points(role) - used
    }

    pub fn magic_is_learned(&self, role: usize, magic_id: i32) -> bool {
        self.player(role).is_some_and(|player| {
            player
                .learned_magics
                .iter()
                .any(|list| list.contains(&magic_id))
        })
    }

    /// Native `MagicWindow` learning eligibility (`0x00457470..0x004574dc`).
    pub fn can_learn_magic(&self, role: usize, magic_id: i32, catalog: &GameplayCatalog) -> bool {
        let Some(player) = self.player(role) else {
            return false;
        };
        if !player.in_team {
            return false;
        }
        let Some(magic) = catalog.magics.get(&magic_id) else {
            return false;
        };
        if magic.element >= 5 || magic.need_point <= 0 {
            return false;
        }
        if player.learned_magics[magic.element].contains(&magic_id) {
            return false;
        }
        self.magic_element_used_points(role, magic.element) >= magic.need_total_used_point
            && self.magic_remaining_points(role) >= magic.need_point
    }

    /// Native `MagicWindow` learn transaction (`0x00459018..0x004590af`):
    /// records `(magic_id, need_point)` in `magic_investments[element]`, marks
    /// `magic_id` learned, and recalculates element affinities (`EFE_*`).
    pub fn learn_magic(&mut self, role: usize, magic_id: i32, catalog: &GameplayCatalog) -> bool {
        if !self.can_learn_magic(role, magic_id, catalog) {
            return false;
        }
        let Some(magic) = catalog.magics.get(&magic_id) else {
            return false;
        };
        let element = magic.element;
        let need_point = magic.need_point;
        let player = self.player_mut(role);
        if let Some((_, invested)) = player.magic_investments[element]
            .iter_mut()
            .find(|(id, _)| *id == magic_id)
        {
            *invested += need_point;
        } else {
            player.magic_investments[element].push((magic_id, need_point));
            player.magic_investments[element].sort_by_key(|(id, _)| *id);
        }
        player.learned_magics[element].push(magic_id);
        let _ = self.recalculate_player(role, catalog);
        true
    }

    /// Native `giCheckMagicMastered` (`0x005d61b0` -> `0x0042faf0`): returns true iff
    /// any `in_team` party member has learned at least one spell in any element.
    pub fn any_party_magic_mastered(&self) -> bool {
        (0..PLAYER_COUNT).any(|role| {
            self.player(role).is_some_and(|player| {
                player.in_team && player.learned_magics.iter().any(|list| !list.is_empty())
            })
        })
    }

    pub fn role_stunts(&self, role: usize, catalog: &GameplayCatalog) -> Vec<i32> {
        let Some(player) = self.player(role) else {
            return Vec::new();
        };
        if role >= PLAYER_COUNT {
            return Vec::new();
        }
        catalog
            .stunts
            .values()
            .filter(|stunt| {
                player.skills.contains(&stunt.id)
                    || (stunt.level_limits[role] > 0 && player.level >= stunt.level_limits[role])
            })
            .map(|stunt| stunt.id)
            .collect()
    }

    pub fn grant_smith_system(&mut self, s1: bool, s2: bool, s3: bool, s4: bool) {
        self.smith_system_grants = [s1, s2, s3, s4];
    }

    pub fn smith_mode_granted(&self, mode: usize) -> bool {
        self.smith_system_grants.get(mode).copied().unwrap_or(false)
    }

    pub(in crate::openpal4) fn has_prescription(&self, prescription_id: i32) -> bool {
        self.prescriptions.contains(&prescription_id)
    }

    pub fn add_prescription(&mut self, prescription_id: i32) {
        if prescription_id > 0 && !self.has_prescription(prescription_id) {
            self.prescriptions.push(prescription_id);
        }
    }

    pub fn add_player_favor(&mut self, player_id: i32, favor_id: i32, delta: i32) {
        let Ok(src_index) = usize::try_from(player_id) else {
            return;
        };
        let Ok(dst_index) = usize::try_from(favor_id) else {
            return;
        };
        if src_index >= PLAYER_COUNT || dst_index >= PLAYER_COUNT {
            return;
        }
        let slot = &mut self.player_mut(src_index).favor[dst_index];
        *slot = slot.saturating_add(delta).max(0);
    }

    pub fn player_favor(&self, player_id: i32, favor_id: i32) -> i32 {
        let Ok(src_index) = usize::try_from(player_id) else {
            return 0;
        };
        let Ok(dst_index) = usize::try_from(favor_id) else {
            return 0;
        };
        if src_index >= PLAYER_COUNT || dst_index >= PLAYER_COUNT {
            return 0;
        }
        self.player(src_index)
            .map(|player| player.favor[dst_index])
            .unwrap_or(0)
    }

    pub fn unlocked_prescriptions_for_mode(
        &self,
        mode: i32,
        catalog: &GameplayCatalog,
    ) -> Vec<i32> {
        self.prescriptions
            .iter()
            .copied()
            .filter(|id| {
                catalog
                    .prescriptions
                    .get(id)
                    .is_some_and(|recipe| recipe.kind == mode)
            })
            .collect()
    }

    /// Atomic Founding (`TYPE == 0`) eligibility check: recipe unlocked, Founding mode
    /// granted, valid product equipment, sufficient money, and all materials in stock.
    pub fn can_forge_founding(&self, prescription_id: i32, catalog: &GameplayCatalog) -> bool {
        if !self.smith_mode_granted(0) || !self.prescriptions.contains(&prescription_id) {
            return false;
        }
        let Some(recipe) = catalog.prescriptions.get(&prescription_id) else {
            return false;
        };
        if recipe.kind != 0
            || recipe.price < 0
            || self.money < recipe.price
            || !catalog.equipment.contains_key(&recipe.product_id)
        {
            return false;
        }
        // Aggregate duplicate material IDs if a recipe ever lists the same material twice.
        let mut required: HashMap<i32, i32> = HashMap::new();
        for &(mat_id, count) in &recipe.materials {
            if mat_id > 0 && count > 0 {
                let entry = required.entry(mat_id).or_default();
                *entry = entry.saturating_add(count);
            }
        }
        required
            .into_iter()
            .all(|(mat_id, count)| self.equipment_count(mat_id) >= count)
    }

    /// Atomically consumes materials and money and grants one copy of `PRA_PRODUCT_ID`.
    /// Rejected calls leave money, inventory, and prescriptions unchanged.
    pub fn forge_founding(&mut self, prescription_id: i32, catalog: &GameplayCatalog) -> bool {
        if !self.can_forge_founding(prescription_id, catalog) {
            return false;
        }
        let Some(recipe) = catalog.prescriptions.get(&prescription_id) else {
            return false;
        };
        self.money -= recipe.price;
        for &(mat_id, count) in &recipe.materials {
            if mat_id > 0 && count > 0 {
                let _ = self.add_property(mat_id, -count, catalog);
            }
        }
        self.add_equipment(recipe.product_id, 1);
        true
    }

    pub fn equipped_item_at(&self, role: usize, equip_slot: usize) -> Option<i32> {
        let handle = self.player(role)?.equipment_instances.get(equip_slot)?;
        if handle.is_some_and(|handle| self.removed_equipment_references.contains(&handle)) {
            return None;
        }
        self.equipment_reference_at(role, equip_slot)
    }

    fn equipment_reference_at(&self, role: usize, equip_slot: usize) -> Option<i32> {
        let player = self.player(role)?;
        match equip_slot {
            0 => player.equipment.weapon,
            1 => player.equipment.head,
            2 => player.equipment.body,
            3 => player.equipment.feet,
            4 => player.equipment.accessories[0],
            5 => player.equipment.accessories[1],
            _ => None,
        }
    }

    pub fn equipped_potential_remaining(
        &self,
        role: usize,
        equip_slot: usize,
        catalog: &GameplayCatalog,
    ) -> i32 {
        let Some(item_id) = self.equipped_item_at(role, equip_slot) else {
            return 0;
        };
        let Some(equip) = catalog.equipment.get(&item_id) else {
            return 0;
        };
        let used = self
            .player(role)
            .and_then(|p| p.equipment_instances.get(equip_slot).copied().flatten())
            .and_then(|inst_id| self.forged_instances.get(&inst_id))
            .map_or(0, |f| f.used_potential);
        equip.forge_potential - used
    }

    pub fn equipped_forged_instance(
        &self,
        role: usize,
        equip_slot: usize,
    ) -> Option<&ForgedEquipmentInstance> {
        self.player(role)
            .and_then(|p| p.equipment_instances.get(equip_slot).copied().flatten())
            .and_then(|inst_id| self.forged_instances.get(&inst_id))
    }

    /// Returns the most recently created unequipped forged instance for `item_id`
    /// currently sitting in the backpack, if any.
    pub fn backpack_forged_instance(&self, item_id: i32) -> Option<&ForgedEquipmentInstance> {
        self.forged_instances
            .values()
            .filter(|f| f.item_id == item_id && !self.instance_equipped(f.id))
            .max_by_key(|f| f.id)
    }

    pub fn equipped_forged_count(&self, role: usize, equip_slot: usize) -> i32 {
        self.equipped_forged_instance(role, equip_slot)
            .map_or(0, |f| {
                f.smith_prescriptions.len() as i32 + i32::from(f.magic_prescription.is_some())
            })
    }

    pub fn can_apply_smith_to_equipped(
        &self,
        role: usize,
        equip_slot: usize,
        prescription_id: i32,
        catalog: &GameplayCatalog,
    ) -> bool {
        let Some(player) = self.player(role) else {
            return false;
        };
        if !player.in_team || equip_slot >= 6 || !self.prescriptions.contains(&prescription_id) {
            return false;
        }
        let Some(item_id) = self.equipped_item_at(role, equip_slot) else {
            return false;
        };
        let Some(equip) = catalog.equipment.get(&item_id) else {
            return false;
        };
        let Some(recipe) = catalog.prescriptions.get(&prescription_id) else {
            return false;
        };
        if !matches!(recipe.kind, 1 | 2)
            || !self.smith_mode_granted(recipe.kind as usize)
            || !recipe.equip_types[equip.kind as usize]
            || (recipe.kind == 2 && (recipe.price < 0 || self.money < recipe.price))
        {
            return false;
        }
        let existing = player.equipment_instances[equip_slot]
            .and_then(|inst_id| self.forged_instances.get(&inst_id));
        if recipe.kind == 1 {
            let used = existing.map_or(0, |f| f.used_potential);
            if recipe.need_potential <= 0 || used >= equip.forge_potential {
                return false;
            }
        } else if existing.is_some_and(|f| f.magic_prescription.is_some()) {
            return false;
        }
        let mut required: HashMap<i32, i32> = HashMap::new();
        for &(mat_id, count) in &recipe.materials {
            if mat_id > 0 && count > 0 {
                if recipe.kind == 1 && !catalog.properties.contains_key(&mat_id) {
                    return false;
                }
                let entry = required.entry(mat_id).or_default();
                *entry = entry.saturating_add(count);
            }
        }
        required
            .into_iter()
            .all(|(mat_id, count)| self.equipment_count(mat_id) >= count)
    }

    pub(crate) fn apply_smith_to_equipped(
        &mut self,
        role: usize,
        equip_slot: usize,
        prescription_id: i32,
        catalog: &GameplayCatalog,
        random: &Pal4CrtRandom,
    ) -> bool {
        if !self.can_apply_smith_to_equipped(role, equip_slot, prescription_id, catalog) {
            return false;
        }
        let Some(item_id) = self.equipped_item_at(role, equip_slot) else {
            return false;
        };
        let Some(recipe) = catalog.prescriptions.get(&prescription_id) else {
            return false;
        };
        if recipe.kind == 2 {
            self.money -= recipe.price;
        }
        for &(mat_id, count) in &recipe.materials {
            if mat_id > 0 && count > 0 {
                let _ = self.add_property(mat_id, -count, catalog);
            }
        }
        let inst_id = match self
            .player(role)
            .and_then(|p| p.equipment_instances[equip_slot])
        {
            Some(id) => id,
            None => {
                let id = *self.reserve_equipment_handles(1).start();
                self.player_mut(role).equipment_instances[equip_slot] = Some(id);
                id
            }
        };
        let entry =
            self.forged_instances
                .entry(inst_id)
                .or_insert_with(|| ForgedEquipmentInstance {
                    id: inst_id,
                    item_id,
                    ..Default::default()
                });
        if recipe.kind == 1 {
            let used_potential = entry.used_potential + recipe.need_potential;
            let remaining = catalog.equipment[&item_id].forge_potential - used_potential;
            let chance = match remaining {
                0.. => 100,
                -4..=-1 => 11 + remaining,
                _ => 6,
            };
            random.reseed_from_seconds();
            let roll = random.script_integer(0, 100);
            entry.used_potential = used_potential;
            if roll >= chance {
                return false;
            }
            entry.smith_prescriptions.push(prescription_id);
        } else {
            entry.magic_prescription = Some(prescription_id);
        }
        entry.bonus_stats.add(&recipe.bonus_stats);
        let _ = self.recalculate_player(role, catalog);
        true
    }

    pub fn equip_from_inventory(
        &mut self,
        slot: usize,
        id: i32,
        catalog: &GameplayCatalog,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(slot < PLAYER_COUNT, "invalid PAL4 player {slot}");
        let player = self
            .player(slot)
            .ok_or_else(|| anyhow::anyhow!("missing PAL4 player {slot}"))?;
        anyhow::ensure!(
            catalog.can_equip(slot, player.level, id),
            "player {slot} cannot equip {id}"
        );
        anyhow::ensure!(
            self.equipment_count(id) > 0,
            "PAL4 equipment {id} is not in the backpack"
        );

        // Validate on a copy so a failed replacement cannot consume either item.
        let mut candidate = self.clone();
        candidate.ensure_backpack_handles(id);
        let position = candidate
            .player_mut(slot)
            .equipment
            .script_slot(catalog.equipment[&id].kind);
        let previous = *candidate.player_mut(slot).equipment.at_mut(position);
        if let Some(previous) = candidate.equipped_item_at(slot, position as usize) {
            candidate.ensure_backpack_handles(previous);
        }
        let instance = candidate
            .backpack_forged_instance(id)
            .map(|f| f.id)
            .filter(|&handle| candidate.has_backpack_handle(id, handle))
            .or_else(|| {
                candidate
                    .recent_equipment
                    .iter()
                    .rev()
                    .find(|entry| {
                        entry.item_id == id && candidate.has_backpack_handle(id, entry.instance)
                    })
                    .map(|entry| entry.instance)
            })
            .or_else(|| {
                candidate
                    .backpack_equipment
                    .get(&id)?
                    .iter()
                    .map(|range| *range.end())
                    .max()
            })
            .ok_or_else(|| anyhow::anyhow!("missing PAL4 backpack handle for {id}"))?;
        *candidate.player_mut(slot).equipment.at_mut(position) = Some(id);
        let previous_instance =
            candidate.player_mut(slot).equipment_instances[position as usize].replace(instance);
        anyhow::ensure!(
            candidate.take_backpack_handle(id, instance),
            "missing PAL4 equipment handle {instance}"
        );
        candidate.change_equipment_count(id, -1);
        if let Some(previous) = previous {
            if previous_instance
                .is_none_or(|handle| !candidate.removed_equipment_references.contains(&handle))
            {
                anyhow::ensure!(
                    candidate.equipment_count(previous) < i32::MAX,
                    "PAL4 backpack quantity overflow for {previous}"
                );
            }
            candidate.return_equipment_to_backpack(previous, previous_instance);
        }
        candidate.recalculate_player(slot, catalog)?;
        *self = candidate;
        Ok(())
    }

    pub fn unequip_to_inventory(
        &mut self,
        role: usize,
        position: i32,
        catalog: &GameplayCatalog,
    ) -> anyhow::Result<()> {
        let position = match position {
            1 => EquipmentSlot::Head,
            2 => EquipmentSlot::Body,
            3 => EquipmentSlot::Feet,
            4 => EquipmentSlot::AccessoryOne,
            5 => EquipmentSlot::AccessoryTwo,
            _ => anyhow::bail!("PAL4 equipment position cannot be unequipped"),
        };
        anyhow::ensure!(
            role < PLAYER_COUNT && self.player(role).is_some_and(|player| player.in_team),
            "PAL4 player is not in the party"
        );
        let mut candidate = self.clone();
        let id = candidate
            .equipped_item_at(role, position as usize)
            .ok_or_else(|| anyhow::anyhow!("PAL4 equipment position is empty"))?;
        anyhow::ensure!(
            catalog.equipment.contains_key(&id),
            "unknown PAL4 equipment {id}"
        );
        anyhow::ensure!(
            candidate.equipment_count(id) < i32::MAX,
            "PAL4 backpack quantity overflow for {id}"
        );
        candidate.ensure_backpack_handles(id);
        *candidate.player_mut(role).equipment.at_mut(position) = None;
        let instance = candidate.player_mut(role).equipment_instances[position as usize].take();
        candidate.return_equipment_to_backpack(id, instance);
        candidate.recalculate_player(role, catalog)?;
        *self = candidate;
        Ok(())
    }

    pub fn can_discard_item(&self, id: i32, catalog: &GameplayCatalog) -> bool {
        self.has_equipment(id)
            && (catalog
                .properties
                .get(&id)
                .is_some_and(|item| item.droppable && item.category != 4 && id != 3067)
                || catalog.equipment.contains_key(&id))
    }

    pub fn discard_item(&mut self, id: i32, catalog: &GameplayCatalog) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.can_discard_item(id, catalog),
            "PAL4 item cannot be discarded"
        );
        if catalog.properties.contains_key(&id) {
            self.add_property(id, -self.equipment_count(id), catalog)?;
        } else {
            self.remove_equipment(id, 1);
        }
        Ok(())
    }

    pub fn set_player_resource_percent(&mut self, player_id: i32, attribute: i32, percent: i32) {
        if !(-1..=1).contains(&attribute) {
            return;
        }
        for slot in 0..PLAYER_COUNT {
            if player_id >= 0 && player_id as usize != slot {
                continue;
            }
            let player = self.player_mut(slot);
            let ratio = percent as f32 * 0.01;
            if attribute == -1 || attribute == 0 {
                player.hp =
                    ((f64::from(player.max_hp) * f64::from(ratio)) as i32).clamp(0, player.max_hp);
            }
            if attribute == -1 || attribute == 1 {
                player.mp =
                    ((f64::from(player.max_mp) * f64::from(ratio)) as i32).clamp(0, player.max_mp);
            }
        }
    }

    pub fn restore_party_resources(&mut self, hp: bool) {
        for player in self.players.values_mut().filter(|player| player.in_team) {
            if hp {
                player.hp = player.max_hp;
            } else {
                player.mp = player.max_mp;
            }
        }
    }

    pub fn set_full_hp(&mut self, slot: usize) {
        let player = self.player_mut(slot);
        player.hp = player.max_hp;
    }

    pub fn set_full_mp(&mut self, slot: usize) {
        let player = self.player_mut(slot);
        player.mp = player.max_mp;
    }

    pub fn restore_party_rage(&mut self) {
        for player in self.players.values_mut().filter(|player| player.in_team) {
            player.rage = PlayerState::MAX_RAGE;
        }
    }

    // --- Inventory / equipment ----------------------------------------

    pub fn property_inventory_ids(&self) -> impl Iterator<Item = i32> + '_ {
        self.property_acquisition_order.iter().rev().copied()
    }

    /// Normal-category equipment bag order: oldest-first first-acquisition order
    /// (matching native `0x004c4150` ascending handle order), with deterministic
    /// fallback for any untracked inventory keys.
    pub fn equipment_inventory_ids(&self) -> Vec<i32> {
        let mut ids: Vec<i32> = self
            .equipment_acquisition_order
            .iter()
            .copied()
            .filter(|id| self.equipment_count(*id) > 0)
            .collect();
        let mut fallback: Vec<i32> = self
            .inventory
            .iter()
            .filter_map(|(&id, &quantity)| (quantity > 0 && !ids.contains(&id)).then_some(id))
            .collect();
        fallback.sort_unstable();
        ids.extend(fallback);
        ids
    }

    pub fn cached_property(&self, category: i32) -> i32 {
        self.property_use_cache
            .get(category as usize)
            .copied()
            .unwrap_or(0)
    }

    pub fn record_property_use(&mut self, category: i32, id: i32) {
        let cached = if self.inventory.get(&id).copied().unwrap_or(0) > 0 {
            id
        } else {
            0
        };
        if let Some(value) = self.property_use_cache.get_mut(category as usize) {
            *value = cached;
        }
    }

    pub fn add_equipment(&mut self, equip_id: i32, count: i32) {
        self.ensure_backpack_handles(equip_id);
        let before = self.equipment_count(equip_id);
        self.change_equipment_count(equip_id, count);
        let after = self.equipment_count(equip_id);
        if after > before {
            let range = self.reserve_equipment_handles((after - before) as u64);
            self.note_recent_equipment(equip_id, range.clone());
            self.backpack_equipment
                .entry(equip_id)
                .or_default()
                .push(range);
            self.record_collected_equip(equip_id);
        } else if after < before {
            self.remove_backpack_quantity(equip_id, (before - after) as u64);
        }
    }

    fn restore_equipment_handle_cursor(&mut self) -> anyhow::Result<()> {
        let last = self
            .players
            .values()
            .flat_map(|player| player.equipment_instances.iter().flatten().copied())
            .chain(self.forged_instances.keys().copied())
            .chain(self.recent_equipment.iter().map(|item| item.instance))
            .chain(
                self.backpack_equipment
                    .values()
                    .flatten()
                    .map(|range| *range.end()),
            )
            .max();
        if let Some(last) = last {
            let next = last
                .checked_add(1)
                .ok_or_else(|| anyhow::anyhow!("invalid PAL4 equipment handle"))?;
            self.next_equipment_instance = self.next_equipment_instance.max(next);
        }
        Ok(())
    }

    fn reserve_equipment_handles(&mut self, count: u64) -> RangeInclusive<u64> {
        let first = self.next_equipment_instance;
        self.next_equipment_instance = first
            .checked_add(count)
            .expect("PAL4 equipment handles exhausted");
        first..=self.next_equipment_instance - 1
    }

    fn ensure_backpack_handles(&mut self, id: i32) {
        let count = self.equipment_count(id).max(0) as usize;
        if count == 0 || self.backpack_equipment.contains_key(&id) {
            return;
        }
        // Legacy saves retained equipped/forged handles and a six-handle recency cache.
        let mut forged: Vec<_> = self
            .forged_instances
            .values()
            .filter(|item| item.item_id == id && !self.instance_equipped(item.id))
            .map(|item| item.id)
            .collect();
        forged.sort_unstable();
        for handle in forged.drain(..forged.len().saturating_sub(count)) {
            self.forget_equipment_handle(handle);
        }
        let mut handles: BTreeSet<_> = forged.into_iter().collect();
        for item in self.recent_equipment.iter().rev() {
            if handles.len() >= count {
                break;
            }
            if item.item_id == id
                && !self.instance_equipped(item.instance)
                && !self.forged_instances.contains_key(&item.instance)
            {
                handles.insert(item.instance);
            }
        }
        let mut ranges: Vec<_> = handles
            .into_iter()
            .take(count)
            .map(|handle| handle..=handle)
            .collect();
        let missing = count - ranges.len();
        if missing != 0 {
            ranges.push(self.reserve_equipment_handles(missing as u64));
        }
        self.backpack_equipment.insert(id, ranges);
    }

    pub(in crate::openpal4) fn backpack_equipment_ranges(
        &mut self,
        catalog: &GameplayCatalog,
    ) -> Vec<(RangeInclusive<u64>, i32)> {
        let mut ids: Vec<_> = self
            .inventory
            .iter()
            .filter(|(id, count)| **count > 0 && catalog.equipment.contains_key(id))
            .map(|(&id, _)| id)
            .collect();
        ids.sort_unstable();
        let mut ranges = Vec::new();
        for id in ids {
            self.ensure_backpack_handles(id);
            ranges.extend(
                self.backpack_equipment[&id]
                    .iter()
                    .cloned()
                    .map(|range| (range, id)),
            );
        }
        ranges.sort_unstable_by_key(|(range, _)| *range.start());
        ranges
    }

    pub(in crate::openpal4) fn trade_equipment_ranges(
        &mut self,
        catalog: &GameplayCatalog,
    ) -> Vec<(RangeInclusive<u64>, i32)> {
        let mut ranges = self.backpack_equipment_ranges(catalog);
        for role in 0..PLAYER_COUNT {
            if !self.player(role).is_some_and(|player| player.in_team) {
                continue;
            }
            for slot in 0..6 {
                let Some(id) = self
                    .equipped_item_at(role, slot)
                    .filter(|id| catalog.equipment.contains_key(id))
                else {
                    continue;
                };
                let handle = match self.player_mut(role).equipment_instances[slot] {
                    Some(handle) => handle,
                    None => {
                        let handle = *self.reserve_equipment_handles(1).start();
                        self.player_mut(role).equipment_instances[slot] = Some(handle);
                        handle
                    }
                };
                ranges.push((handle..=handle, id));
            }
        }
        ranges.sort_unstable_by_key(|(range, _)| *range.start());
        ranges
    }

    pub(in crate::openpal4) fn trade_equipment_is_worn(&self, handle: u64) -> bool {
        (0..PLAYER_COUNT).any(|role| {
            self.player(role).is_some_and(|player| {
                player.in_team && player.equipment_instances.contains(&Some(handle))
            })
        })
    }

    pub(in crate::openpal4) fn sell_equipment_instance(
        &mut self,
        handle: u64,
        catalog: &GameplayCatalog,
    ) -> anyhow::Result<()> {
        let id = self
            .backpack_equipment
            .iter()
            .find(|(_, ranges)| ranges.iter().any(|range| range.contains(&handle)))
            .map(|(&id, _)| id)
            .ok_or_else(|| {
                anyhow::anyhow!("PAL4 equipment handle {handle} is not in the backpack")
            })?;
        let price = catalog
            .equipment
            .get(&id)
            .ok_or_else(|| anyhow::anyhow!("unknown PAL4 equipment {id}"))?
            .price;
        anyhow::ensure!(
            !self.instance_equipped(handle) && self.equipment_count(id) > 0,
            "PAL4 equipment handle {handle} is not available for sale"
        );
        anyhow::ensure!(
            self.take_backpack_handle(id, handle),
            "missing PAL4 equipment handle {handle}"
        );
        self.change_equipment_count(id, -1);
        self.forget_equipment_handle(handle);
        self.add_money(price / 4);
        Ok(())
    }

    fn has_backpack_handle(&self, id: i32, handle: u64) -> bool {
        self.backpack_equipment
            .get(&id)
            .is_some_and(|ranges| ranges.iter().any(|range| range.contains(&handle)))
    }

    fn take_backpack_handle(&mut self, id: i32, handle: u64) -> bool {
        let Some(ranges) = self.backpack_equipment.get_mut(&id) else {
            return false;
        };
        let Some(index) = ranges.iter().position(|range| range.contains(&handle)) else {
            return false;
        };
        let (first, last) = ranges.remove(index).into_inner();
        if first < handle {
            ranges.push(first..=handle - 1);
        }
        if handle < last {
            ranges.push(handle + 1..=last);
        }
        if ranges.is_empty() {
            self.backpack_equipment.remove(&id);
        }
        true
    }

    fn return_equipment_to_backpack(&mut self, id: i32, instance: Option<u64>) {
        if let Some(handle) =
            instance.filter(|handle| self.removed_equipment_references.contains(handle))
        {
            self.prune_removed_equipment_reference(handle);
            return;
        }
        let handle = instance.unwrap_or_else(|| *self.reserve_equipment_handles(1).start());
        self.backpack_equipment
            .entry(id)
            .or_default()
            .push(handle..=handle);
        self.change_equipment_count(id, 1);
    }

    fn remove_backpack_quantity(&mut self, id: i32, mut count: u64) {
        let protected: BTreeSet<_> = self
            .recent_equipment
            .iter()
            .filter(|entry| entry.item_id == id)
            .map(|entry| entry.instance)
            .chain(
                self.forged_instances
                    .values()
                    .filter(|item| item.item_id == id)
                    .map(|item| item.id),
            )
            .collect();
        let ranges = self.backpack_equipment.entry(id).or_default();
        for range in std::mem::take(ranges) {
            if count == 0 {
                ranges.push(range);
                continue;
            }
            let (mut first, last) = range.into_inner();
            for &handle in protected.range(first..=last) {
                let removed = count.min(handle - first);
                count -= removed;
                first += removed;
                if first < handle {
                    ranges.push(first..=handle - 1);
                }
                ranges.push(handle..=handle);
                first = handle + 1;
            }
            if first <= last {
                let removed = count.min(last - first + 1);
                count -= removed;
                first += removed;
                if first <= last {
                    ranges.push(first..=last);
                }
            }
        }
        for forged in [false, true] {
            for &handle in &protected {
                if count == 0 {
                    break;
                }
                if self.forged_instances.contains_key(&handle) == forged
                    && self.take_backpack_handle(id, handle)
                {
                    self.forget_equipment_handle(handle);
                    count -= 1;
                }
            }
        }
        if self.backpack_equipment.get(&id).is_some_and(Vec::is_empty) {
            self.backpack_equipment.remove(&id);
        }
    }

    fn forget_equipment_handle(&mut self, handle: u64) {
        self.recent_equipment
            .retain(|entry| entry.instance != handle);
        self.forged_instances.remove(&handle);
    }

    fn note_recent_equipment(&mut self, id: i32, range: RangeInclusive<u64>) {
        let (first, last) = range.into_inner();
        for instance in first.max(last.saturating_sub(5))..=last {
            if self.recent_equipment.len() >= 6 {
                self.recent_equipment.remove(0);
            }
            self.recent_equipment.push(RecentEquipment {
                item_id: id,
                instance,
            });
        }
    }

    fn instance_equipped(&self, instance: u64) -> bool {
        self.players
            .values()
            .any(|player| player.equipment_instances.contains(&Some(instance)))
    }

    fn prune_removed_equipment_reference(&mut self, handle: u64) {
        if self.removed_equipment_references.contains(&handle) && !self.instance_equipped(handle) {
            self.removed_equipment_references.remove(&handle);
        }
    }

    fn any_player_equipped(&self, equip_id: i32) -> bool {
        self.players
            .keys()
            .any(|&role| (0..6).any(|slot| self.equipped_item_at(role, slot) == Some(equip_id)))
    }

    fn change_equipment_count(&mut self, equip_id: i32, count: i32) {
        let before = self.equipment_count(equip_id);
        let entry = self.inventory.entry(equip_id).or_insert(0);
        *entry = entry.saturating_add(count).max(0);
        if *entry == 0 {
            self.inventory.remove(&equip_id);
            if !self.any_player_equipped(equip_id) {
                self.equipment_acquisition_order
                    .retain(|&item| item != equip_id);
            }
            self.forget_property_stack(equip_id);
        } else if before == 0 && !self.equipment_acquisition_order.contains(&equip_id) {
            self.equipment_acquisition_order.push(equip_id);
        }
    }

    pub fn remove_equipment(&mut self, equip_id: i32, count: i32) {
        self.add_equipment(equip_id, count.saturating_neg());
    }

    pub(in crate::openpal4) fn remove_first_script_equipment(&mut self, id: i32) -> bool {
        self.ensure_backpack_handles(id);
        let active: BTreeSet<_> = self
            .players
            .values()
            .filter(|player| player.in_team)
            .flat_map(|player| player.equipment_instances.iter().flatten().copied())
            .collect();
        let mut first = self
            .backpack_equipment
            .get(&id)
            .into_iter()
            .flatten()
            .filter_map(|range| range.clone().find(|handle| !active.contains(handle)))
            .min();
        let mut legacy_reference = None;
        for role in 0..PLAYER_COUNT {
            let Some(player) = self.player(role).filter(|player| !player.in_team) else {
                continue;
            };
            for (position, handle) in player.equipment_instances.iter().copied().enumerate() {
                if self.equipped_item_at(role, position) != Some(id) {
                    continue;
                }
                if let Some(handle) = handle {
                    if !active.contains(&handle) && first.is_none_or(|current| handle < current) {
                        first = Some(handle);
                    }
                } else if legacy_reference.is_none() {
                    legacy_reference = Some((role, position));
                }
            }
        }
        let handle = match (first, legacy_reference) {
            (Some(handle), _) => handle,
            (None, Some((role, position))) => {
                let handle = *self.reserve_equipment_handles(1).start();
                self.player_mut(role).equipment_instances[position] = Some(handle);
                handle
            }
            (None, None) => return false,
        };
        if self.instance_equipped(handle) {
            self.removed_equipment_references.insert(handle);
        }
        if self.take_backpack_handle(id, handle) {
            self.change_equipment_count(id, -1);
        } else if self.equipment_count(id) == 0 && !self.any_player_equipped(id) {
            self.equipment_acquisition_order.retain(|&item| item != id);
        }
        self.forget_equipment_handle(handle);
        true
    }

    pub fn add_property(
        &mut self,
        id: i32,
        count: i32,
        catalog: &GameplayCatalog,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            catalog.properties.contains_key(&id),
            "unknown PAL4 property {id}"
        );
        let before = self.equipment_count(id);
        self.backpack_equipment.remove(&id);
        let quantity = before.saturating_add(count).clamp(0, 99);
        if quantity == 0 {
            self.inventory.remove(&id);
            self.forget_property_stack(id);
        } else {
            self.inventory.insert(id, quantity);
            if count > 0 {
                self.record_collected_property(id);
            }
            if before == 0 {
                self.property_acquisition_order.push(id);
            }
            if count > 0 {
                self.recent_properties.retain(|&recent| recent != id);
                if self.recent_properties.len() >= 6 {
                    self.recent_properties.remove(0);
                }
                self.recent_properties.push(id);
            }
        }
        Ok(())
    }

    fn forget_property_stack(&mut self, id: i32) {
        self.property_acquisition_order.retain(|&item| item != id);
        self.recent_properties.retain(|&recent| recent != id);
        // Native caches hold bag-record handles, which do not survive reacquisition.
        for cached in &mut self.property_use_cache {
            if *cached == id {
                *cached = 0;
            }
        }
    }

    pub fn has_equipment(&self, equip_id: i32) -> bool {
        self.inventory.get(&equip_id).copied().unwrap_or(0) > 0
    }

    pub fn recent_inventory_ids(&self, equipment: bool) -> Vec<i32> {
        let recent: Vec<_> = if equipment {
            self.recent_equipment
                .iter()
                .filter(|entry| !self.instance_equipped(entry.instance))
                .map(|entry| entry.item_id)
                .collect()
        } else {
            self.recent_properties.clone()
        };
        let mut ids = Vec::new();
        for &id in recent.iter().rev() {
            if self.equipment_count(id) > 0 && !ids.contains(&id) {
                ids.push(id);
            }
        }
        ids
    }

    pub fn equipment_count(&self, equip_id: i32) -> i32 {
        self.inventory.get(&equip_id).copied().unwrap_or(0)
    }

    /// Read-only iterator over `(equipment_id, count)` pairs in the
    /// inventory. Order is unspecified — callers that need a stable
    /// layout (e.g. for `/v1/state` snapshots) should sort.
    pub fn inventory_iter(&self) -> impl Iterator<Item = (&i32, &i32)> {
        self.inventory.iter()
    }

    // --- Scene / leader / position ------------------------------------

    pub fn leader(&self) -> usize {
        self.leader
    }

    pub fn set_leader(&mut self, leader: usize) {
        self.leader = leader;
    }

    pub fn set_camera_auto_seek(&mut self, enabled: bool) {
        self.camera_follow_players.fill(false);
        if let Some(follow) = self.camera_follow_players.get_mut(self.leader) {
            *follow = enabled;
        }
    }

    pub fn camera_orbit(&self) -> [f32; 3] {
        self.camera_orbit
    }

    pub fn set_camera_orbit(&mut self, rotation: f32, height: f32, distance: f32) {
        if [rotation, height, distance].into_iter().all(f32::is_finite)
            && distance >= 0.
            && (distance > 0. || height != 0.)
        {
            self.camera_orbit = [rotation, height, distance];
        }
    }

    pub fn camera_mode(&self) -> Option<i32> {
        self.camera_mode
    }

    pub fn camera_target(&self) -> Option<Vec3> {
        self.camera_target
    }

    pub(crate) fn camera_quake(&self) -> Option<&super::super::camera_quake::CameraQuake> {
        self.camera_quake.as_ref()
    }

    pub(crate) fn set_camera_quake(
        &mut self,
        quake: Option<super::super::camera_quake::CameraQuake>,
    ) -> bool {
        if quake.as_ref().is_some_and(|quake| !quake.valid()) {
            return false;
        }
        self.camera_quake = quake;
        true
    }

    pub fn set_camera_target(&mut self, target: Option<Vec3>) {
        if target.is_none_or(|target| {
            [target.x, target.y, target.z]
                .into_iter()
                .all(f32::is_finite)
        }) {
            self.camera_target = target;
        }
    }

    pub fn set_camera_mode(&mut self, mode: i32) -> bool {
        let (yaw, pitch, distance): (f32, f32, f32) = match mode {
            0 => (225., 26., 538.),
            1 => (180., 18., 249.6),
            2 => (240., 18., 249.6),
            3 => (120., 18., 249.6),
            4 => (180., 18., 480.),
            5 => (225., 7., 293.),
            _ => return false,
        };
        // The controller composes a diagonal XZ offset, not native spherical coordinates.
        self.set_camera_orbit(
            (yaw - 225.).to_radians(),
            pitch.to_radians().sin() * distance,
            pitch.to_radians().cos() * distance / std::f32::consts::SQRT_2,
        );
        self.camera_mode = Some(mode);
        true
    }

    pub fn camera_follows_player(&self, player: usize) -> bool {
        self.camera_follow_players
            .get(player)
            .copied()
            .unwrap_or(false)
    }

    pub fn scene_name(&self) -> &str {
        &self.scene_name
    }

    pub fn block_name(&self) -> &str {
        &self.block_name
    }

    pub fn sub_block_name(&self) -> &str {
        &self.sub_block_name
    }

    pub(crate) fn gameplay_block_name(&self) -> &str {
        if self.sub_block_name.is_empty() {
            &self.block_name
        } else {
            &self.sub_block_name
        }
    }

    pub fn set_scene(&mut self, scene_name: String, block_name: String) {
        self.scene_name = scene_name;
        self.block_name = block_name;
        self.sub_block_name = String::new();
    }

    /// Same as [`Self::set_scene`] but records the gameplay-data
    /// sub-block so a later reload re-enters the same block variant.
    pub fn set_scene_with_sub_block(
        &mut self,
        scene_name: String,
        block_name: String,
        sub_block_name: String,
    ) {
        self.scene_name = scene_name;
        self.block_name = block_name;
        self.sub_block_name = sub_block_name;
    }

    pub fn position(&self) -> Option<Vec3> {
        self.position
    }

    pub fn set_position(&mut self, position: Option<Vec3>) {
        self.position = position;
    }

    pub fn direction(&self) -> Option<f32> {
        self.direction
    }

    pub fn set_direction(&mut self, direction: Option<f32>) {
        self.direction = direction;
    }

    pub fn player_locked(&self) -> bool {
        self.player_locked
    }

    pub(crate) fn arena_skill_enabled(&self) -> bool {
        !self.arena_skill_disabled
    }

    pub(crate) fn set_arena_skill_enabled(&mut self, enabled: bool) {
        self.arena_skill_disabled = !enabled;
    }

    pub fn set_player_locked(&mut self, locked: bool) {
        self.player_locked = locked;
    }

    pub fn camera(&self) -> Option<&Transform> {
        self.camera.as_ref()
    }

    pub fn set_camera(&mut self, camera: Option<Transform>) {
        self.camera = camera;
    }

    // --- Script globals (story plot) ----------------------------------

    pub fn script_globals(&self) -> &[u32] {
        &self.script_globals
    }

    pub fn set_script_globals(&mut self, globals: Vec<u32>) {
        self.script_globals = globals;
    }
}

#[cfg(test)]
#[path = "persistent_state_tests.rs"]
mod tests;
