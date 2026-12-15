use std::collections::HashMap;
use std::path::PathBuf;

use radiance::math::Transform;
use radiance::math::Vec3;
use serde::{Deserialize, Serialize};

use crate::openpal4::gameplay::{CharacterStats, EquipmentSlot, GameplayCatalog, PlayerEquipment};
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
            skills: Vec::new(),
            learned_magics: Default::default(),
            magic_investments: Default::default(),
            equipment: PlayerEquipment::default(),
            equipment_instances: [None; 6],
            experience: 0,
            base_stats: CharacterStats::default(),
            effective_stats: CharacterStats::default(),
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
    /// `auto_save` (0=off, 1=on, 2=ask), `battle_seq` (0=party, 1=enemy, 2=all),
    /// `show_intro` (1=on, 0=off), `clip_distance` (0=far, 1=near).
    #[serde(default)]
    auto_save: i32,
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
    battle_grades: [i32; 5],
    #[serde(default)]
    play_seconds: f64,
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
            leader: 0,
            scene_name: String::new(),
            block_name: String::new(),
            sub_block_name: String::new(),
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
            model_activations: HashMap::new(),
            recent_properties: Vec::new(),
            property_acquisition_order: Vec::new(),
            property_use_cache: [0; 5],
            equipment_acquisition_order: Vec::new(),
            recent_equipment: Vec::new(),
            next_equipment_instance: 0,
            script_globals: Vec::new(),
            menu_grants: default_menu_grants(),
            magic_system_grants: default_magic_system_grants(),
            smith_system_grants: default_smith_system_grants(),
            prescriptions: Vec::new(),
            forged_instances: HashMap::new(),
            read_help_tips: Vec::new(),
            auto_save: 0,
            battle_seq: default_battle_seq(),
            show_intro: default_show_intro(),
            clip_distance: default_clip_distance(),
            collected_equips: Vec::new(),
            collected_properties: Vec::new(),
            defeated_monsters: Vec::new(),
            battle_wins: 0,
            battle_flees: 0,
            battle_grades: [0; 5],
            play_seconds: 0.0,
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
        use std::io::Write;
        let content = serde_json::to_vec_pretty(self)?;
        std::fs::create_dir_all(
            path.parent()
                .ok_or_else(|| anyhow::anyhow!("No save directory"))?,
        )?;
        let temporary = path.with_extension(format!("json.{}.tmp", std::process::id()));
        let result = (|| -> anyhow::Result<()> {
            let mut file = std::fs::File::create(&temporary)?;
            file.write_all(&content)?;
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
    /// `0` = auto_save, `1` = battle_seq, `2` = show_intro, `3` = clip_distance.
    pub fn gameplay_setting(&self, kind: i32) -> i32 {
        match kind {
            0 => self.auto_save,
            1 => self.battle_seq,
            2 => self.show_intro,
            3 => self.clip_distance,
            _ => 0,
        }
    }

    /// Native `SystemSetting` `SettingWindow1` setter (`0x004815e0..0x00481718`).
    pub fn set_gameplay_setting(&mut self, kind: i32, value: i32) {
        match kind {
            0 => self.auto_save = value.clamp(0, 2),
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

    pub fn add_skill(&mut self, slot: usize, skill_id: i32) {
        let player = self.player_mut(slot);
        if !player.skills.contains(&skill_id) {
            player.skills.push(skill_id);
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
        if let Some(previous) = previous {
            anyhow::ensure!(
                self.equipment_count(previous) < i32::MAX,
                "PAL4 backpack quantity overflow for {previous}"
            );
        }
        *self.player_mut(slot).equipment.at_mut(position) = Some(equip_id);
        let instance = self.record_equipment_grant(equip_id, 1);
        self.player_mut(slot).equipment_instances[position as usize] = instance;
        if let Some(previous) = previous {
            self.change_equipment_count(previous, 1);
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
        let player = self.player_mut(slot);
        let mut effective = player.base_stats.clone();
        for id in player.equipment.ids() {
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

    /// Predicts `projected - current` for `stat_name` if `role` equips plain
    /// candidate `item_id` into its native target slot, preserving other slots'
    /// forged-instance bonuses and the character's magic elemental investments.
    pub fn compare_equipment_stat(
        &self,
        role: usize,
        item_id: i32,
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
                if let Some(bonus) = self.backpack_forged_instance(item_id) {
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

    pub fn add_prescription(&mut self, prescription_id: i32) {
        if prescription_id > 0 && !self.prescriptions.contains(&prescription_id) {
            self.prescriptions.push(prescription_id);
        }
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
        (equip.forge_potential - used).max(0)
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
            || recipe.price < 0
            || self.money < recipe.price
        {
            return false;
        }
        let existing = player.equipment_instances[equip_slot]
            .and_then(|inst_id| self.forged_instances.get(&inst_id));
        if recipe.kind == 1 {
            let used = existing.map_or(0, |f| f.used_potential);
            if recipe.need_potential <= 0 || used + recipe.need_potential > equip.forge_potential {
                return false;
            }
        } else if existing.is_some_and(|f| f.magic_prescription.is_some()) {
            return false;
        }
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

    pub fn apply_smith_to_equipped(
        &mut self,
        role: usize,
        equip_slot: usize,
        prescription_id: i32,
        catalog: &GameplayCatalog,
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
        self.money -= recipe.price;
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
                self.next_equipment_instance = self.next_equipment_instance.saturating_add(1);
                let id = self.next_equipment_instance;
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
            entry.used_potential += recipe.need_potential;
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
        let position = candidate
            .player_mut(slot)
            .equipment
            .script_slot(catalog.equipment[&id].kind);
        let previous = candidate
            .player_mut(slot)
            .equipment
            .at_mut(position)
            .replace(id);
        let instance = candidate
            .backpack_forged_instance(id)
            .map(|f| f.id)
            .or_else(|| {
                candidate
                    .recent_equipment
                    .iter()
                    .rev()
                    .find(|entry| {
                        entry.item_id == id && !candidate.instance_equipped(entry.instance)
                    })
                    .map(|entry| entry.instance)
            });
        candidate.player_mut(slot).equipment_instances[position as usize] = instance;
        candidate.change_equipment_count(id, -1);
        if let Some(previous) = previous {
            anyhow::ensure!(
                candidate.equipment_count(previous) < i32::MAX,
                "PAL4 backpack quantity overflow for {previous}"
            );
            candidate.change_equipment_count(previous, 1);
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
            .player_mut(role)
            .equipment
            .at_mut(position)
            .take()
            .ok_or_else(|| anyhow::anyhow!("PAL4 equipment position is empty"))?;
        anyhow::ensure!(
            catalog.equipment.contains_key(&id),
            "unknown PAL4 equipment {id}"
        );
        anyhow::ensure!(
            candidate.equipment_count(id) < i32::MAX,
            "PAL4 backpack quantity overflow for {id}"
        );
        candidate.player_mut(role).equipment_instances[position as usize] = None;
        candidate.change_equipment_count(id, 1);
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
        let before = self.equipment_count(equip_id);
        self.change_equipment_count(equip_id, count);
        let after = self.equipment_count(equip_id);
        if after > before {
            let _ = self.record_equipment_grant(equip_id, after - before);
            self.record_collected_equip(equip_id);
        } else if after < before {
            let available: Vec<_> = self
                .recent_equipment
                .iter()
                .filter(|entry| {
                    entry.item_id == equip_id && !self.instance_equipped(entry.instance)
                })
                .map(|entry| entry.instance)
                .collect();
            let untracked = (before - available.len() as i32).max(0);
            let remove = (before - after - untracked).max(0) as usize;
            let removed: Vec<_> = available.into_iter().take(remove).collect();
            self.recent_equipment
                .retain(|entry| !removed.contains(&entry.instance));
            let mut unequipped_forged: Vec<u64> = self
                .forged_instances
                .values()
                .filter(|f| f.item_id == equip_id && !self.instance_equipped(f.id))
                .map(|f| f.id)
                .collect();
            if unequipped_forged.len() > after as usize {
                unequipped_forged.sort_unstable();
                let excess = unequipped_forged.len() - after as usize;
                for inst_id in unequipped_forged.into_iter().take(excess) {
                    self.forged_instances.remove(&inst_id);
                }
            }
        }
    }

    fn record_equipment_grant(&mut self, id: i32, count: i32) -> Option<u64> {
        let count = count.max(0) as u64;
        if count > 0 && !self.equipment_acquisition_order.contains(&id) {
            self.equipment_acquisition_order.push(id);
        }
        let end = self.next_equipment_instance.saturating_add(count);
        for instance in end - count.min(6)..end {
            if self.recent_equipment.len() >= 6 {
                self.recent_equipment.remove(0);
            }
            self.recent_equipment.push(RecentEquipment {
                item_id: id,
                instance,
            });
        }
        self.next_equipment_instance = end;
        (count > 0).then(|| end - 1)
    }

    fn instance_equipped(&self, instance: u64) -> bool {
        self.players
            .values()
            .any(|player| player.equipment_instances.contains(&Some(instance)))
    }

    fn any_player_equipped(&self, equip_id: i32) -> bool {
        self.players
            .values()
            .any(|player| player.equipment.ids().any(|id| id == equip_id))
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
mod tests {
    use super::*;
    use crate::openpal4::gameplay::{
        EquipmentDefinition, EquipmentType, LevelDefinition, RoleDefinition,
    };

    #[test]
    fn camera_presets_match_native_spherical_offsets_and_survive_controller_adjustments() {
        let mut state = Pal4PersistentState::new("OpenPAL4".into());
        for (mode, yaw, pitch, radius) in [
            (0, 225_f32, 26_f32, 538_f32),
            (1, 180., 18., 249.6),
            (2, 240., 18., 249.6),
            (3, 120., 18., 249.6),
            (4, 180., 18., 480.),
            (5, 225., 7., 293.),
        ] {
            assert!(state.set_camera_mode(mode));
            let [rotation, height, distance] = state.camera_orbit();
            let eye = Vec3::new(
                distance * (rotation.cos() + rotation.sin()),
                height,
                distance * (rotation.cos() - rotation.sin()),
            );
            let native_eye = Vec3::new(
                -yaw.to_radians().sin() * pitch.to_radians().cos() * radius,
                pitch.to_radians().sin() * radius,
                -yaw.to_radians().cos() * pitch.to_radians().cos() * radius,
            );
            assert!(Vec3::sub(&eye, &native_eye).norm() < 0.0002);
            assert_eq!(state.camera_mode(), Some(mode));
            state.set_camera_orbit(rotation + 0.2, height + 5., distance + 10.);
            let restored: Pal4PersistentState =
                serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
            assert_eq!(restored.camera_orbit(), state.camera_orbit());
            assert_eq!(restored.camera_mode(), Some(mode));
        }
        let before = state.camera_orbit();
        assert!(!state.set_camera_mode(-1));
        assert!(!state.set_camera_mode(6));
        state.set_camera_orbit(f32::NAN, 1., 1.);
        state.set_camera_orbit(1., f32::INFINITY, 1.);
        state.set_camera_orbit(1., 0., 0.);
        assert_eq!(state.camera_orbit(), before);
        assert_eq!(state.camera_mode(), Some(5));
    }

    #[test]
    fn camera_auto_seek_selects_only_current_leader_and_preserves_control_across_save() {
        let mut state = Pal4PersistentState::new("OpenPAL4".into());
        state.set_player_locked(false);
        state.set_camera_auto_seek(false);
        assert!((0..PLAYER_COUNT).all(|player| !state.camera_follows_player(player)));
        assert!(!state.player_locked());
        state.set_leader(2);
        state.set_camera_auto_seek(true);
        assert!(
            (0..PLAYER_COUNT).all(|player| state.camera_follows_player(player) == (player == 2))
        );
        state.set_leader(1);
        assert!(!state.camera_follows_player(state.leader()));
        state.set_player_locked(true);
        state.set_camera_auto_seek(true);
        assert!(
            (0..PLAYER_COUNT).all(|player| state.camera_follows_player(player) == (player == 1))
        );
        let mut restored: Pal4PersistentState =
            serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        assert!(restored.player_locked());
        assert!(
            (0..PLAYER_COUNT).all(|player| restored.camera_follows_player(player) == (player == 1))
        );
        restored.set_camera_auto_seek(false);
        assert!(restored.player_locked());
        assert!((0..PLAYER_COUNT).all(|player| !restored.camera_follows_player(player)));
    }

    fn catalog() -> GameplayCatalog {
        let mut catalog = GameplayCatalog::default();
        let stats = |hp, mp, physical| CharacterStats {
            integers: [
                ("CA_MAX_HP".to_string(), hp),
                ("CA_MAX_MP".to_string(), mp),
                ("CA_PHYSICAL".to_string(), physical),
                ("EFE_WATER".to_string(), 0),
            ]
            .into(),
            ..Default::default()
        };
        for slot in 0..PLAYER_COUNT {
            catalog.roles.insert(
                slot,
                RoleDefinition {
                    id: 1001 + slot as i32,
                    name: format!("role {slot}"),
                    model: String::new(),
                    stats: stats(90, 30, 18),
                },
            );
            for (level, hp, mp, physical, experience) in
                [(1, 210, 30, 24, 54), (2, 250, 40, 30, 150)]
            {
                catalog.levels.insert(
                    (slot, level),
                    LevelDefinition {
                        experience,
                        stats: stats(hp, mp, physical),
                    },
                );
            }
        }
        for (id, kind, hp, physical) in [
            (3501, EquipmentType::Sword, 0, 10),
            (3502, EquipmentType::Sword, 0, 20),
            (3671, EquipmentType::Accessory, 50, 0),
            (3672, EquipmentType::Accessory, 20, 0),
        ] {
            catalog.equipment.insert(
                id,
                EquipmentDefinition {
                    id,
                    kind,
                    name: String::new(),
                    description: String::new(),
                    model: String::new(),
                    texture: String::new(),
                    level_limits: [1, 0, 0, 1],
                    price: 0,
                    skill_id: 0,
                    forge_potential: 3,
                    ling_info: String::new(),
                    stats: stats(hp, 0, physical),
                },
            );
        }
        catalog
    }

    #[test]
    fn progression_replaces_role_stats_and_refills_without_losing_affinity_or_equipment() {
        let catalog = catalog();
        let mut state = Pal4PersistentState::new(PAL4_APP_NAME.to_string());
        state.initialize_players(&catalog).unwrap();
        assert_eq!(
            (state.player(0).unwrap().hp, state.player(0).unwrap().mp),
            (210, 30)
        );
        assert!(state.player(0).unwrap().in_team);
        assert!(!state.player(1).unwrap().in_team);
        state.add_player_equip(0, 3501, &catalog).unwrap();
        let player = state.player_mut(0);
        player
            .base_stats
            .integers
            .insert("EFE_WATER".to_string(), 12);
        player.hp = 1;
        player.mp = 2;
        player.rage = 37;
        state.set_player_level(0, 2, &catalog).unwrap();
        let player = state.player(0).unwrap();
        assert_eq!(
            (player.hp, player.max_hp, player.mp, player.experience),
            (250, 250, 40, 54)
        );
        assert_eq!(player.effective_stats.integer("CA_PHYSICAL"), 40);
        assert_eq!(player.effective_stats.integer("EFE_WATER"), 12);
        assert_eq!(player.rage, 37);
        assert!(state.set_player_level(0, 100, &catalog).is_err());
        assert!(state.set_player_level(usize::MAX, 1, &catalog).is_err());
        assert_eq!(state.player(0).unwrap().level, 2);
    }

    #[test]
    fn script_equipment_uses_six_slots_without_consuming_backpack_copies() {
        let catalog = catalog();
        let mut state = Pal4PersistentState::new(PAL4_APP_NAME.to_string());
        state.initialize_players(&catalog).unwrap();
        state.add_equipment(3501, 2);
        state.add_player_equip(0, 3501, &catalog).unwrap();
        state.add_player_equip(0, 3502, &catalog).unwrap();
        state.add_player_equip(0, 3671, &catalog).unwrap();
        state.add_player_equip(0, 3671, &catalog).unwrap();
        let player = state.player(0).unwrap();
        assert_eq!(player.equipment.weapon, Some(3502));
        assert_eq!(player.equipment.accessories, [Some(3671), Some(3671)]);
        assert_eq!(player.effective_stats.integer("CA_PHYSICAL"), 44);
        assert_eq!((player.hp, player.max_hp), (210, 310));
        assert_eq!(state.equipment_count(3501), 3);
        state.add_player_equip(0, 3672, &catalog).unwrap();
        assert_eq!(
            state.player(0).unwrap().equipment.accessories,
            [Some(3672), Some(3671)]
        );
        assert_eq!(state.player(0).unwrap().max_hp, 280);
        assert!(state.add_player_equip(0, 123, &catalog).is_err());
        let restored: Pal4PersistentState =
            serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        assert_eq!(
            restored.player(0).unwrap().equipment,
            state.player(0).unwrap().equipment
        );
        assert_eq!(
            restored.player(0).unwrap().effective_stats,
            state.player(0).unwrap().effective_stats
        );
        assert_eq!(restored.equipment_count(3501), 3);
    }

    #[test]
    fn property_base_order_and_recency_have_distinct_saved_stack_lifetimes() {
        use crate::openpal4::gameplay::PropertyDefinition;
        let mut catalog = catalog();
        for id in 3000..3008 {
            catalog.properties.insert(
                id,
                PropertyDefinition {
                    id,
                    name: String::new(),
                    description: String::new(),
                    detail: String::new(),
                    category: 0,
                    target: 1,
                    model: String::new(),
                    texture: String::new(),
                    usable_by: [true; 4],
                    usable_in_menu: true,
                    droppable: true,
                    price: 0,
                    skill_id: 0,
                },
            );
        }
        let mut state = Pal4PersistentState::new(PAL4_APP_NAME.into());
        for id in 3000..3008 {
            state.add_property(id, 2, &catalog).unwrap();
        }
        let original_order: Vec<_> = (3000..3008).rev().collect();
        assert_eq!(
            state.property_inventory_ids().collect::<Vec<_>>(),
            original_order
        );
        assert_eq!(
            state.recent_inventory_ids(false),
            [3007, 3006, 3005, 3004, 3003, 3002]
        );
        state.add_property(3003, 100, &catalog).unwrap();
        state.add_property(3003, 1, &catalog).unwrap();
        assert_eq!(state.equipment_count(3003), 99);
        assert_eq!(
            state.property_inventory_ids().collect::<Vec<_>>(),
            original_order
        );
        assert_eq!(
            state.recent_inventory_ids(false),
            [3003, 3007, 3006, 3005, 3004, 3002]
        );
        state.add_property(3003, -1, &catalog).unwrap();
        assert_eq!(state.recent_inventory_ids(false)[0], 3003);
        assert_eq!(
            state.property_inventory_ids().collect::<Vec<_>>(),
            original_order
        );
        state.add_property(3003, -98, &catalog).unwrap();
        state.add_property(3000, 0, &catalog).unwrap();
        let mut restored: Pal4PersistentState =
            serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        assert_eq!(
            restored.recent_inventory_ids(false),
            [3007, 3006, 3005, 3004, 3002]
        );
        assert_eq!(
            restored.property_inventory_ids().collect::<Vec<_>>(),
            [3007, 3006, 3005, 3004, 3002, 3001, 3000]
        );
        restored.add_property(3003, 1, &catalog).unwrap();
        assert_eq!(
            restored.property_inventory_ids().collect::<Vec<_>>(),
            [3003, 3007, 3006, 3005, 3004, 3002, 3001, 3000]
        );
        let unchanged = serde_json::to_value(&restored).unwrap();
        assert!(restored.add_property(9999, 1, &catalog).is_err());
        restored.add_property(3003, 0, &catalog).unwrap();
        assert_eq!(serde_json::to_value(&restored).unwrap(), unchanged);
    }

    #[test]
    fn equipment_recency_counts_grants_not_transfers_and_persists_rage() {
        let catalog = catalog();
        let mut state = Pal4PersistentState::new(PAL4_APP_NAME.into());
        state.initialize_players(&catalog).unwrap();
        state.add_equipment(3502, 1);
        state.add_equipment(3501, 6);
        assert_eq!(state.recent_inventory_ids(true), [3501]);
        state.add_equipment(3671, 1);
        assert_eq!(state.recent_inventory_ids(true), [3671, 3501]);
        state.equip_from_inventory(0, 3501, &catalog).unwrap();
        state.equip_from_inventory(0, 3502, &catalog).unwrap();
        assert_eq!(state.recent_inventory_ids(true), [3671, 3501]);
        state.player_mut(1).in_team = true;
        state.player_mut(2).rage = 37;
        state.restore_party_rage();
        let restored: Pal4PersistentState =
            serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        assert_eq!(restored.player(0).unwrap().rage, 100);
        assert_eq!(restored.player(1).unwrap().rage, 100);
        assert_eq!(restored.player(2).unwrap().rage, 37);
        assert_eq!(restored.recent_inventory_ids(true), [3671, 3501]);
    }

    #[test]
    fn recent_equipment_distinguishes_equipped_new_copies_from_old_backpack_copies() {
        let catalog = catalog();
        let mut state = Pal4PersistentState::new(PAL4_APP_NAME.into());
        state.initialize_players(&catalog).unwrap();
        state.add_equipment(3501, 1);
        state.add_player_equip(0, 3502, &catalog).unwrap();
        state.add_player_equip(0, 3501, &catalog).unwrap();
        assert_eq!(state.recent_inventory_ids(true), [3502, 3501]);
        state.equip_from_inventory(0, 3502, &catalog).unwrap();
        assert_eq!(state.recent_inventory_ids(true), [3501]);
        state.remove_equipment(3501, 2);
        assert!(state.recent_inventory_ids(true).is_empty());
        state.add_player_equip(0, 3501, &catalog).unwrap();
        assert_eq!(state.recent_inventory_ids(true), [3502]);
    }

    #[test]
    fn percentages_target_all_characters_but_full_restoration_targets_only_party() {
        let catalog = catalog();
        let mut state = Pal4PersistentState::new(PAL4_APP_NAME.to_string());
        state.initialize_players(&catalog).unwrap();
        state.set_in_team(1, true);
        state.set_player_resource_percent(-1, -1, 50);
        for slot in 0..PLAYER_COUNT {
            let player = state.player(slot).unwrap();
            assert_eq!((player.hp, player.mp), (105, 15));
        }
        state.restore_party_resources(true);
        state.restore_party_resources(false);
        assert_eq!(
            (state.player(1).unwrap().hp, state.player(1).unwrap().mp),
            (210, 30)
        );
        assert_eq!(
            (state.player(2).unwrap().hp, state.player(2).unwrap().mp),
            (105, 15)
        );
        state.set_player_resource_percent(2, 0, 200);
        state.set_player_resource_percent(2, 1, -10);
        assert_eq!(
            (state.player(2).unwrap().hp, state.player(2).unwrap().mp),
            (210, 0)
        );
        let before = serde_json::to_string(&state.player(2)).unwrap();
        state.set_player_resource_percent(2, 9, 0);
        state.set_player_resource_percent(99, -1, 0);
        state.set_in_team(99, true);
        assert_eq!(serde_json::to_string(&state.player(2)).unwrap(), before);
        assert!(state.player(99).is_none());
    }

    #[test]
    fn inventory_arithmetic_cannot_overflow_or_create_negative_stacks() {
        let mut state = Pal4PersistentState::new(PAL4_APP_NAME.to_string());
        state.add_equipment(3501, i32::MAX);
        state.add_equipment(3501, 1);
        assert_eq!(state.equipment_count(3501), i32::MAX);
        state.remove_equipment(3501, i32::MAX);
        assert!(!state.has_equipment(3501));
        assert!(state.inventory_iter().next().is_none());
    }

    #[test]
    fn backpack_equipping_checks_eligibility_and_swaps_owned_copies_atomically() {
        let mut catalog = catalog();
        catalog.equipment.get_mut(&3502).unwrap().level_limits[0] = 2;
        let mut state = Pal4PersistentState::new(PAL4_APP_NAME.to_string());
        state.initialize_players(&catalog).unwrap();
        state.add_player_equip(0, 3501, &catalog).unwrap();
        state.add_equipment(3502, 1);
        assert!(state.equip_from_inventory(0, 3502, &catalog).is_err());
        assert!(state.equip_from_inventory(1, 3502, &catalog).is_err());
        assert!(state.equip_from_inventory(99, 3502, &catalog).is_err());
        assert_eq!(state.equipment_count(3502), 1);
        assert_eq!(state.player(0).unwrap().equipment.weapon, Some(3501));

        state.set_player_level(0, 2, &catalog).unwrap();
        state.equip_from_inventory(0, 3502, &catalog).unwrap();
        assert_eq!(state.player(0).unwrap().equipment.weapon, Some(3502));
        assert_eq!(state.equipment_count(3501), 1);
        assert_eq!(state.equipment_count(3502), 0);
        assert_eq!(
            state
                .player(0)
                .unwrap()
                .effective_stats
                .integer("CA_PHYSICAL"),
            50
        );
        assert!(state.equip_from_inventory(0, 3502, &catalog).is_err());

        state.add_equipment(3501, 1);
        state.add_equipment(3502, i32::MAX);
        let before = serde_json::to_string(state.player(0).unwrap()).unwrap();
        assert!(state.equip_from_inventory(0, 3501, &catalog).is_err());
        assert_eq!(
            serde_json::to_string(state.player(0).unwrap()).unwrap(),
            before
        );
        assert_eq!(state.equipment_count(3501), 2);
        assert_eq!(state.equipment_count(3502), i32::MAX);
    }

    #[test]
    fn summary_with_scene_and_block() {
        let mut state = Pal4PersistentState::new("OpenPAL4".to_string());
        state.set_scene("m01".to_string(), "1".to_string());
        state.add_quest_percentage(42);
        assert_eq!(state.summary(), "m01/1 - Quest 42%");
    }

    #[test]
    fn magic_learning_rules_points_affinity_mastery_and_persistence() {
        use crate::openpal4::gameplay::MagicDefinition;
        let mut catalog = catalog();
        catalog.magics.insert(
            5000,
            MagicDefinition {
                id: 5000,
                name: "冰咒".into(),
                description: "desc".into(),
                prop: "prop".into(),
                element: 0,
                need_total_used_point: 0,
                need_point: 5,
                parent_magic: 0,
                attached_skill: 7500,
                consumed_mp: 15,
                target: 2,
                ai_cmd_type: 0,
            },
        );
        catalog.magics.insert(
            5001,
            MagicDefinition {
                id: 5001,
                name: "雨润".into(),
                description: "desc".into(),
                prop: "prop".into(),
                element: 0,
                need_total_used_point: 5,
                need_point: 5,
                parent_magic: 0,
                attached_skill: 7501,
                consumed_mp: 25,
                target: 1,
                ai_cmd_type: 2,
            },
        );
        catalog.magics.insert(
            5030,
            MagicDefinition {
                id: 5030,
                name: "冰刺".into(),
                description: "enemy".into(),
                prop: "enemy".into(),
                element: 0,
                need_total_used_point: 0,
                need_point: 0,
                parent_magic: 0,
                attached_skill: 0,
                consumed_mp: 0,
                target: 2,
                ai_cmd_type: 0,
            },
        );

        let mut state = Pal4PersistentState::new(PAL4_APP_NAME.to_string());
        state.initialize_players(&catalog).unwrap();
        assert!(state.magic_elements_granted());
        assert!(state.magic_learn_granted());
        state.grant_magic_system(false, false);
        assert!(!state.magic_elements_granted());
        assert!(!state.magic_learn_granted());
        state.grant_magic_system(true, false);
        assert!(state.magic_elements_granted());
        assert!(!state.magic_learn_granted());

        // Native 0x584580: level + 4 for Tianhe/Lingsha/Ziying, level + 9 for Mengli (role 2).
        assert_eq!(state.magic_total_points(0), 5);
        assert_eq!(state.magic_total_points(1), 5);
        assert_eq!(state.magic_total_points(2), 10);
        assert_eq!(state.magic_total_points(3), 5);
        assert!(!state.any_party_magic_mastered());

        // Prerequisite, absent role, and enemy spell (need_point == 0) are rejected.
        assert!(!state.learn_magic(0, 5001, &catalog));
        assert!(!state.learn_magic(2, 5000, &catalog));
        assert!(!state.learn_magic(0, 5030, &catalog));

        // Tianhe learns 5000 (costs 5 -> 0 remaining, EFE_WATER += 5, mastery becomes true).
        let water_before = state
            .player(0)
            .unwrap()
            .effective_stats
            .integer("EFE_WATER");
        assert!(state.learn_magic(0, 5000, &catalog));
        assert!(state.magic_is_learned(0, 5000));
        assert_eq!(state.magic_element_used_points(0, 0), 5);
        assert_eq!(state.magic_remaining_points(0), 0);
        assert_eq!(
            state
                .player(0)
                .unwrap()
                .effective_stats
                .integer("EFE_WATER"),
            water_before + 5
        );
        assert!(state.any_party_magic_mastered());

        // Duplicate learn and insufficient points for tier 2 are rejected.
        assert!(!state.learn_magic(0, 5000, &catalog));
        assert!(!state.learn_magic(0, 5001, &catalog));

        // Mengli joins at level 1 with 10 points -> can learn both 5000 and 5001.
        state.set_in_team(2, true);
        assert!(state.learn_magic(2, 5000, &catalog));
        assert!(state.learn_magic(2, 5001, &catalog));
        assert_eq!(state.magic_element_used_points(2, 0), 10);
        assert_eq!(state.magic_remaining_points(2), 0);

        // Leveling up preserves learned magic element affinities.
        state.set_player_level(0, 2, &catalog).unwrap();
        assert_eq!(state.magic_total_points(0), 6);
        assert_eq!(state.magic_remaining_points(0), 1);
        assert_eq!(
            state
                .player(0)
                .unwrap()
                .effective_stats
                .integer("EFE_WATER"),
            catalog.levels[&(0, 2)].stats.integer("EFE_WATER") + 5
        );

        // Save/reload JSON round-trip preserves grants, learned spells, and investments.
        let json = serde_json::to_string(&state).unwrap();
        let restored: Pal4PersistentState = serde_json::from_str(&json).unwrap();
        assert!(restored.magic_elements_granted());
        assert!(!restored.magic_learn_granted());
        assert!(restored.magic_is_learned(0, 5000));
        assert!(restored.magic_is_learned(2, 5001));
        assert_eq!(restored.magic_element_used_points(2, 0), 10);
        assert!(restored.any_party_magic_mastered());
    }

    #[test]
    fn unequipping_preserves_instances_and_recency_and_clamps_resources_after_reload() {
        let catalog = catalog();
        let mut state = Pal4PersistentState::new(PAL4_APP_NAME.into());
        state.initialize_players(&catalog).unwrap();
        for id in [3501, 3671, 3672] {
            state.add_player_equip(0, id, &catalog).unwrap();
        }
        state.player_mut(0).hp = 280;
        let first_instance = state.player(0).unwrap().equipment_instances[4];
        state.unequip_to_inventory(0, 5, &catalog).unwrap();
        assert_eq!(
            state.player(0).unwrap().equipment.accessories,
            [Some(3671), None]
        );
        assert_eq!(
            state.player(0).unwrap().equipment_instances[4],
            first_instance
        );
        assert_eq!(
            (state.player(0).unwrap().hp, state.player(0).unwrap().max_hp),
            (260, 260)
        );
        assert_eq!(state.equipment_count(3672), 1);
        assert_eq!(state.recent_inventory_ids(true), [3672]);
        let mut restored: Pal4PersistentState =
            serde_json::from_value(serde_json::to_value(&state).unwrap()).unwrap();
        restored.unequip_to_inventory(0, 4, &catalog).unwrap();
        assert_eq!(
            restored.player(0).unwrap().equipment.accessories,
            [None, None]
        );
        assert_eq!(
            (
                restored.player(0).unwrap().hp,
                restored.player(0).unwrap().max_hp
            ),
            (210, 210)
        );
        assert_eq!(restored.recent_inventory_ids(true), [3672, 3671]);
        let before = serde_json::to_value(&restored).unwrap();
        for (role, position) in [(0, 0), (0, 4), (1, 4), (99, 4), (0, 6)] {
            assert!(
                restored
                    .unequip_to_inventory(role, position, &catalog)
                    .is_err()
            );
            assert_eq!(serde_json::to_value(&restored).unwrap(), before);
        }
        state.add_equipment(3671, i32::MAX);
        let before = serde_json::to_value(&state).unwrap();
        assert!(state.unequip_to_inventory(0, 4, &catalog).is_err());
        assert_eq!(serde_json::to_value(&state).unwrap(), before);
        restored.player_mut(0).equipment.head = Some(9999);
        let before = serde_json::to_value(&restored).unwrap();
        assert!(restored.unequip_to_inventory(0, 1, &catalog).is_err());
        assert_eq!(serde_json::to_value(&restored).unwrap(), before);
    }

    #[test]
    fn summary_with_scene_no_block() {
        let mut state = Pal4PersistentState::new("OpenPAL4".to_string());
        state.set_scene("m01".to_string(), String::new());
        assert_eq!(state.summary(), "m01 - Quest 0%");
    }

    #[test]
    fn summary_without_scene() {
        let state = Pal4PersistentState::new("OpenPAL4".to_string());
        assert_eq!(state.summary(), "Quest 0%");
    }

    #[test]
    fn camera_transform_survives_json_round_trip() {
        let mut transform = Transform::new();
        transform
            .set_position(&Vec3::new(12.0, 34.0, 56.0))
            .look_at(&Vec3::new(0.0, 5.0, 0.0));

        let mut state = Pal4PersistentState::new("OpenPAL4".to_string());
        state.set_camera(Some(transform.clone()));

        let json = serde_json::to_string(&state).unwrap();
        let restored: Pal4PersistentState = serde_json::from_str(&json).unwrap();

        let restored_cam = restored.camera().expect("camera persisted");
        // The full 4x4 matrix (position + orientation) must match
        // exactly so the loaded view is identical to the saved one.
        let a = restored_cam.matrix();
        let b = transform.matrix();
        for r in 0..4 {
            for c in 0..4 {
                assert_eq!(a[r][c], b[r][c], "matrix mismatch at [{}][{}]", r, c);
            }
        }
    }

    #[test]
    fn camera_defaults_to_none_for_legacy_saves() {
        // A save JSON without the `camera` field (older format) must
        // still deserialize, leaving the camera unset so the loaded
        // scene keeps its default view.
        let json = r#"{"app_name":"OpenPAL4","scene_name":"m01","block_name":"1"}"#;
        let state: Pal4PersistentState = serde_json::from_str(json).unwrap();
        assert!(state.camera().is_none());
    }

    #[test]
    fn new_game_starts_player_locked() {
        // A fresh playthrough must start control-locked so the new-game
        // opening cutscene runs before the player gets control. This is
        // also the value `giNewGame` resets to (it calls `new`).
        let state = Pal4PersistentState::new("OpenPAL4".to_string());
        assert!(state.player_locked());
    }

    #[test]
    fn legacy_save_without_player_locked_deserializes_unlocked() {
        // The `new()` default (locked) must NOT leak into deserialization:
        // older saves that predate the `player_locked` field were taken
        // during free movement, so the serde default keeps them
        // controllable (`false`) after load.
        let json = r#"{"app_name":"OpenPAL4","scene_name":"m01","block_name":"1"}"#;
        let state: Pal4PersistentState = serde_json::from_str(json).unwrap();
        assert!(!state.player_locked());
    }
    #[test]
    fn save_publication_overwrites_atomically_and_preserves_previous_file_on_failure() {
        let dir = std::env::temp_dir().join(format!(
            "yaobow-pal4-save-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("1.json");
        let mut state = Pal4PersistentState::new(PAL4_APP_NAME.into());
        state.set_scene("M02".into(), "1".into());
        state.save_to_path(&path).unwrap();
        state.add_money(123);
        state.save_to_path(&path).unwrap();
        let content = std::fs::read(&path).unwrap();
        let restored: Pal4PersistentState = serde_json::from_slice(&content).unwrap();
        assert_eq!(restored.money(), 123);
        let temporary = path.with_extension(format!("json.{}.tmp", std::process::id()));
        std::fs::create_dir(&temporary).unwrap();
        state.add_money(333);
        assert!(state.save_to_path(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), content);
        std::fs::remove_dir(&temporary).unwrap();
        std::fs::remove_file(&path).unwrap();
        std::fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn equipment_comparison_preserves_magic_affinity_and_unrelated_forged_bonuses() {
        let mut catalog = GameplayCatalog::default();
        let mut weapon_a_stats = CharacterStats::default();
        weapon_a_stats.integers.insert("CA_PHYSICAL".into(), 20);
        catalog.equipment.insert(
            3501,
            EquipmentDefinition {
                id: 3501,
                kind: EquipmentType::Sword,
                name: "剑甲".into(),
                description: String::new(),
                model: String::new(),
                texture: String::new(),
                level_limits: [1, 0, 0, 0],
                price: 100,
                skill_id: 0,
                forge_potential: 3,
                ling_info: String::new(),
                stats: weapon_a_stats,
            },
        );
        let mut weapon_b_stats = CharacterStats::default();
        weapon_b_stats.integers.insert("CA_PHYSICAL".into(), 30);
        catalog.equipment.insert(
            3502,
            EquipmentDefinition {
                id: 3502,
                kind: EquipmentType::Sword,
                name: "剑乙".into(),
                description: String::new(),
                model: String::new(),
                texture: String::new(),
                level_limits: [1, 0, 0, 0],
                price: 200,
                skill_id: 0,
                forge_potential: 3,
                ling_info: String::new(),
                stats: weapon_b_stats,
            },
        );
        let mut body_stats = CharacterStats::default();
        body_stats.integers.insert("CA_TOUGHNESS".into(), 15);
        catalog.equipment.insert(
            3586,
            EquipmentDefinition {
                id: 3586,
                kind: EquipmentType::Body,
                name: "布衣".into(),
                description: String::new(),
                model: String::new(),
                texture: String::new(),
                level_limits: [1, 0, 0, 0],
                price: 100,
                skill_id: 0,
                forge_potential: 3,
                ling_info: String::new(),
                stats: body_stats,
            },
        );
        catalog.magics.insert(
            5000,
            crate::openpal4::gameplay::MagicDefinition {
                id: 5000,
                name: "冰咒".into(),
                description: String::new(),
                prop: String::new(),
                element: 0,
                need_point: 5,
                need_total_used_point: 0,
                parent_magic: 0,
                attached_skill: 0,
                consumed_mp: 15,
                target: 0,
                ai_cmd_type: 0,
            },
        );
        let mut weapon_forge_bonus = CharacterStats::default();
        weapon_forge_bonus.integers.insert("CA_PHYSICAL".into(), 12);
        catalog.prescriptions.insert(
            8000,
            crate::openpal4::gameplay::PrescriptionDefinition {
                id: 8000,
                name: String::new(),
                description: String::new(),
                property: String::new(),
                kind: 1,
                equip_types: [true; 7],
                product_id: 0,
                need_potential: 1,
                skill_id: 0,
                price: 0,
                materials: [(0, 0); 4],
                bonus_stats: weapon_forge_bonus,
            },
        );
        let mut body_forge_bonus = CharacterStats::default();
        body_forge_bonus.integers.insert("CA_TOUGHNESS".into(), 10);
        catalog.prescriptions.insert(
            8001,
            crate::openpal4::gameplay::PrescriptionDefinition {
                id: 8001,
                name: String::new(),
                description: String::new(),
                property: String::new(),
                kind: 1,
                equip_types: [true; 7],
                product_id: 0,
                need_potential: 1,
                skill_id: 0,
                price: 0,
                materials: [(0, 0); 4],
                bonus_stats: body_forge_bonus,
            },
        );

        let mut state = Pal4PersistentState::new(PAL4_APP_NAME.into());
        state.player_mut(0).in_team = true;
        state.player_mut(0).level = 5;
        state.add_equipment(3501, 2);
        state.add_equipment(3502, 1);
        state.add_equipment(3586, 1);
        state.equip_from_inventory(0, 3501, &catalog).unwrap();
        state.equip_from_inventory(0, 3586, &catalog).unwrap();
        assert!(state.learn_magic(0, 5000, &catalog));
        state.grant_smith_system(true, true, true, true);
        state.add_prescription(8000);
        state.add_prescription(8001);
        assert!(state.apply_smith_to_equipped(0, 0, 8000, &catalog));
        assert!(state.apply_smith_to_equipped(0, 2, 8001, &catalog));

        // Magic affinity (EFE_WATER +5) and unrelated forged body (+10 CA_TOUGHNESS)
        // must remain 0 delta when comparing a weapon candidate.
        assert_eq!(
            state.compare_equipment_stat(0, 3502, "EFE_WATER", &catalog),
            0
        );
        assert_eq!(
            state.compare_equipment_stat(0, 3502, "CA_TOUGHNESS", &catalog),
            0
        );
        // Replacing forged weapon 3501 (20 + 12 = 32) with plain 3502 (30) is -2,
        // and with plain 3501 (20) is -12.
        assert_eq!(
            state.compare_equipment_stat(0, 3502, "CA_PHYSICAL", &catalog),
            -2
        );
        assert_eq!(
            state.compare_equipment_stat(0, 3501, "CA_PHYSICAL", &catalog),
            -12
        );
    }

    #[test]
    fn forged_equipment_effect_combines_bonus_stats_and_native_ling_info() {
        let mut catalog = GameplayCatalog::default();
        catalog.game_strings.insert(0x0c, "武".into());
        catalog.game_strings.insert(0x54, "暴击".into());

        let mut base = CharacterStats::default();
        base.integers.insert("CA_PHYSICAL".into(), 10);
        catalog.equipment.insert(
            3501,
            EquipmentDefinition {
                id: 3501,
                kind: EquipmentType::Sword,
                name: "木剑".into(),
                description: String::new(),
                model: String::new(),
                texture: String::new(),
                level_limits: [1, 0, 0, 0],
                price: 100,
                skill_id: 0,
                forge_potential: 3,
                ling_info: "基础灵蕴".into(),
                stats: base,
            },
        );

        let mut forge_bonus = CharacterStats::default();
        forge_bonus.integers.insert("CA_PHYSICAL".into(), 15);
        forge_bonus
            .rates
            .insert("CA_ADDITIONAL_CRITICAL".into(), 0.25);
        catalog.prescriptions.insert(
            8100,
            crate::openpal4::gameplay::PrescriptionDefinition {
                id: 8100,
                name: "真武".into(),
                description: String::new(),
                property: "武+15 暴击+25%".into(),
                kind: 1,
                equip_types: [true; 7],
                product_id: 0,
                need_potential: 2,
                skill_id: 0,
                price: 0,
                materials: [(0, 0); 4],
                bonus_stats: forge_bonus,
            },
        );
        catalog.prescriptions.insert(
            8101,
            crate::openpal4::gameplay::PrescriptionDefinition {
                id: 8101,
                name: "武魂".into(),
                description: String::new(),
                property: "攻击力提升".into(),
                kind: 2,
                equip_types: [true; 7],
                product_id: 0,
                need_potential: 0,
                skill_id: 0,
                price: 0,
                materials: [(0, 0); 4],
                bonus_stats: CharacterStats::default(),
            },
        );

        let mut state = Pal4PersistentState::new(PAL4_APP_NAME.into());
        state.player_mut(0).in_team = true;
        state.player_mut(0).level = 5;
        state.add_equipment(3501, 1);
        state.equip_from_inventory(0, 3501, &catalog).unwrap();
        state.grant_smith_system(true, true, true, true);
        state.add_prescription(8100);
        state.add_prescription(8101);

        let equip_ref = &catalog.equipment[&3501];
        assert_eq!(
            catalog.format_equipment_effect(equip_ref),
            "武+10 <br/><colour red=0 green=0 blue=0 alpha=255>(基础灵蕴) </colour>"
        );

        assert!(state.apply_smith_to_equipped(0, 0, 8100, &catalog));
        assert!(state.apply_smith_to_equipped(0, 0, 8101, &catalog));
        let forged = state.equipped_forged_instance(0, 0).unwrap();
        let extra = forged
            .magic_prescription
            .and_then(|id| catalog.prescriptions.get(&id))
            .map(|rx| rx.property.as_str());
        assert_eq!(
            catalog.format_equipment_effect_for(equip_ref, Some(&forged.bonus_stats), extra),
            "武+25 暴击+25% <br/><colour red=0 green=0 blue=0 alpha=255>(攻击力提升) </colour>"
        );
    }

    #[test]
    fn forged_equipment_survives_unequip_swap_preview_and_prunes_on_discard() {
        let mut catalog = GameplayCatalog::default();
        let mut body_stats = CharacterStats::default();
        body_stats.integers.insert("CA_TOUGHNESS".into(), 10);
        catalog.equipment.insert(
            3601,
            EquipmentDefinition {
                id: 3601,
                kind: EquipmentType::Body,
                name: "TestArmor".into(),
                description: String::new(),
                model: String::new(),
                texture: String::new(),
                level_limits: [1, 1, 1, 1],
                price: 100,
                skill_id: 0,
                forge_potential: 3,
                ling_info: String::new(),
                stats: body_stats,
            },
        );
        let mut weapon_a = CharacterStats::default();
        weapon_a.integers.insert("CA_PHYSICAL".into(), 20);
        catalog.equipment.insert(
            3501,
            EquipmentDefinition {
                id: 3501,
                kind: EquipmentType::Sword,
                name: "SwordA".into(),
                description: String::new(),
                model: String::new(),
                texture: String::new(),
                level_limits: [1, 0, 0, 1],
                price: 100,
                skill_id: 0,
                forge_potential: 3,
                ling_info: String::new(),
                stats: weapon_a,
            },
        );
        let mut weapon_b = CharacterStats::default();
        weapon_b.integers.insert("CA_PHYSICAL".into(), 30);
        catalog.equipment.insert(
            3502,
            EquipmentDefinition {
                id: 3502,
                kind: EquipmentType::Sword,
                name: "SwordB".into(),
                description: String::new(),
                model: String::new(),
                texture: String::new(),
                level_limits: [1, 0, 0, 1],
                price: 100,
                skill_id: 0,
                forge_potential: 3,
                ling_info: String::new(),
                stats: weapon_b,
            },
        );
        let mut bonus_def = CharacterStats::default();
        bonus_def.integers.insert("CA_TOUGHNESS".into(), 15);
        catalog.prescriptions.insert(
            8200,
            crate::openpal4::gameplay::PrescriptionDefinition {
                id: 8200,
                name: "ForgeDef".into(),
                description: String::new(),
                property: "防+15".into(),
                kind: 1,
                equip_types: [true; 7],
                product_id: 0,
                need_potential: 1,
                skill_id: 0,
                price: 0,
                materials: [(0, 0); 4],
                bonus_stats: bonus_def,
            },
        );
        let mut bonus_atk = CharacterStats::default();
        bonus_atk.integers.insert("CA_PHYSICAL".into(), 12);
        catalog.prescriptions.insert(
            8201,
            crate::openpal4::gameplay::PrescriptionDefinition {
                id: 8201,
                name: "ForgeAtk".into(),
                description: String::new(),
                property: "武+12".into(),
                kind: 1,
                equip_types: [true; 7],
                product_id: 0,
                need_potential: 1,
                skill_id: 0,
                price: 0,
                materials: [(0, 0); 4],
                bonus_stats: bonus_atk,
            },
        );

        let mut state = Pal4PersistentState::new(PAL4_APP_NAME.into());
        state.player_mut(0).in_team = true;
        state.player_mut(0).level = 5;
        state.grant_smith_system(true, true, true, true);
        state.add_prescription(8200);
        state.add_prescription(8201);

        // 1. Forge equipped body armor (+15 defense), unequip -> preview delta includes +15 -> re-equip preserves it.
        state.add_equipment(3601, 1);
        state.equip_from_inventory(0, 3601, &catalog).unwrap();
        assert!(state.apply_smith_to_equipped(0, 2, 8200, &catalog));
        assert_eq!(
            state
                .player(0)
                .unwrap()
                .effective_stats
                .integer("CA_TOUGHNESS"),
            25
        );

        state.unequip_to_inventory(0, 2, &catalog).unwrap();
        assert_eq!(
            state
                .player(0)
                .unwrap()
                .effective_stats
                .integer("CA_TOUGHNESS"),
            0
        );
        assert!(state.backpack_forged_instance(3601).is_some());
        assert_eq!(
            state.compare_equipment_stat(0, 3601, "CA_TOUGHNESS", &catalog),
            25
        );

        state.equip_from_inventory(0, 3601, &catalog).unwrap();
        assert_eq!(
            state
                .player(0)
                .unwrap()
                .effective_stats
                .integer("CA_TOUGHNESS"),
            25
        );
        assert!(state.equipped_forged_instance(0, 2).is_some());

        // 2. Forge weapon 3501 (+12 power => 32), swap to plain 3502 (30), preview 3501 => +2, swap back => 32.
        state.add_equipment(3501, 1);
        state.add_equipment(3502, 1);
        state.equip_from_inventory(0, 3501, &catalog).unwrap();
        assert!(state.apply_smith_to_equipped(0, 0, 8201, &catalog));
        assert_eq!(
            state
                .player(0)
                .unwrap()
                .effective_stats
                .integer("CA_PHYSICAL"),
            32
        );

        state.equip_from_inventory(0, 3502, &catalog).unwrap();
        assert_eq!(
            state
                .player(0)
                .unwrap()
                .effective_stats
                .integer("CA_PHYSICAL"),
            30
        );
        assert_eq!(
            state.compare_equipment_stat(0, 3501, "CA_PHYSICAL", &catalog),
            2
        );

        state.equip_from_inventory(0, 3501, &catalog).unwrap();
        assert_eq!(
            state
                .player(0)
                .unwrap()
                .effective_stats
                .integer("CA_PHYSICAL"),
            32
        );

        // 3. Unequip forged 3601 and discard it -> forged instance pruned so a newly granted plain 3601 is plain (+10).
        state.unequip_to_inventory(0, 2, &catalog).unwrap();
        state.discard_item(3601, &catalog).unwrap();
        assert!(state.backpack_forged_instance(3601).is_none());
        state.add_equipment(3601, 1);
        assert_eq!(
            state.compare_equipment_stat(0, 3601, "CA_TOUGHNESS", &catalog),
            10
        );
        state.equip_from_inventory(0, 3601, &catalog).unwrap();
        assert_eq!(
            state
                .player(0)
                .unwrap()
                .effective_stats
                .integer("CA_TOUGHNESS"),
            10
        );
    }

    #[test]
    fn equipment_acquisition_order_preserves_oldest_first_across_equip_unequip_and_reload() {
        let catalog = catalog();
        let mut state = Pal4PersistentState::new(PAL4_APP_NAME.into());
        state.initialize_players(&catalog).unwrap();

        state.add_equipment(3502, 1);
        state.add_equipment(3501, 1);
        state.add_equipment(3671, 1);
        assert_eq!(state.equipment_inventory_ids(), vec![3502, 3501, 3671]);

        // Additional copies of an existing item do not move it in grant order.
        state.add_equipment(3502, 2);
        assert_eq!(state.equipment_inventory_ids(), vec![3502, 3501, 3671]);

        // Equipping and swapping/unequipping preserves original grant order rather than appending.
        state.equip_from_inventory(0, 3501, &catalog).unwrap();
        assert_eq!(state.equipment_inventory_ids(), vec![3502, 3671]);
        state.equip_from_inventory(0, 3502, &catalog).unwrap();
        assert_eq!(state.equipment_inventory_ids(), vec![3502, 3501, 3671]);
        state.equip_from_inventory(0, 3671, &catalog).unwrap();
        assert_eq!(state.equipment_inventory_ids(), vec![3502, 3501]);
        state.unequip_to_inventory(0, 4, &catalog).unwrap();
        assert_eq!(state.equipment_inventory_ids(), vec![3502, 3501, 3671]);

        // Save/load round-trip preserves oldest-first grant order.
        let mut restored: Pal4PersistentState =
            serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        assert_eq!(restored.equipment_inventory_ids(), vec![3502, 3501, 3671]);

        // Removing all backpack copies while still equipped retains grant order.
        restored.remove_equipment(3502, 2);
        assert_eq!(restored.equipment_inventory_ids(), vec![3501, 3671]);
        restored.equip_from_inventory(0, 3501, &catalog).unwrap();
        assert_eq!(restored.equipment_inventory_ids(), vec![3502, 3671]);

        // Removing all copies (and not equipped) clears position; reacquisition appends at end.
        restored.remove_equipment(3502, 1);
        assert_eq!(restored.equipment_inventory_ids(), vec![3671]);
        restored.add_equipment(3502, 1);
        assert_eq!(restored.equipment_inventory_ids(), vec![3671, 3502]);
    }
}
