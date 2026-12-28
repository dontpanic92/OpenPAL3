use std::collections::{BTreeMap, HashMap};

use anyhow::{Context, Result, bail, ensure};
use common::store_ext::StoreExt2;
use fileformats::pal4::database::{Database, Table, Value};
use mini_fs::MiniFs;
use serde::{Deserialize, Serialize};

use super::states::persistent_state::PLAYER_COUNT;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CharacterStats {
    pub integers: BTreeMap<String, i32>,
    pub rates: BTreeMap<String, f32>,
}

impl CharacterStats {
    pub fn integer(&self, name: &str) -> i32 {
        self.integers.get(name).copied().unwrap_or(0)
    }

    pub fn add(&mut self, other: &Self) {
        for (name, value) in &other.integers {
            let entry = self.integers.entry(name.clone()).or_default();
            *entry = entry.saturating_add(*value);
        }
        for (name, value) in &other.rates {
            *self.rates.entry(name.clone()).or_default() += value;
        }
    }
}

#[derive(Debug, Clone)]
pub struct RoleDefinition {
    pub id: i32,
    pub name: String,
    pub model: String,
    /// `PHYSICAL_ATK_TARGET` (`cbActor::vtable[+0x1a4]`): `0` = single target, `1` = AoE all enemies.
    pub physical_atk_target: i32,
    /// `PHYSICAL_ATK_RANGE` (`cbActor::vtable[+0x1a8]`): `0` = melee, `1` = ranged.
    pub physical_atk_range: i32,
    pub stats: CharacterStats,
}

#[derive(Debug, Clone)]
pub struct LevelDefinition {
    pub experience: i32,
    pub stats: CharacterStats,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EquipmentType {
    Sword,
    DualSwords,
    Zither,
    Head,
    Body,
    Feet,
    Accessory,
}

impl EquipmentType {
    fn read(value: i32) -> Result<Self> {
        Ok(match value {
            0 => Self::Sword,
            1 => Self::DualSwords,
            2 => Self::Zither,
            3 => Self::Head,
            4 => Self::Body,
            5 => Self::Feet,
            6 => Self::Accessory,
            _ => bail!("unknown PAL4 equipment type {value}"),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EquipmentSlot {
    Weapon,
    Head,
    Body,
    Feet,
    AccessoryOne,
    AccessoryTwo,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayerEquipment {
    pub weapon: Option<i32>,
    pub head: Option<i32>,
    pub body: Option<i32>,
    pub feet: Option<i32>,
    pub accessories: [Option<i32>; 2],
}

impl PlayerEquipment {
    pub fn ids(&self) -> impl Iterator<Item = i32> + '_ {
        [
            self.weapon,
            self.head,
            self.body,
            self.feet,
            self.accessories[0],
            self.accessories[1],
        ]
        .into_iter()
        .flatten()
    }

    pub fn script_slot(&self, kind: EquipmentType) -> EquipmentSlot {
        match kind {
            EquipmentType::Sword | EquipmentType::DualSwords | EquipmentType::Zither => {
                EquipmentSlot::Weapon
            }
            EquipmentType::Head => EquipmentSlot::Head,
            EquipmentType::Body => EquipmentSlot::Body,
            EquipmentType::Feet => EquipmentSlot::Feet,
            EquipmentType::Accessory if self.accessories[0].is_none() => {
                EquipmentSlot::AccessoryOne
            }
            EquipmentType::Accessory if self.accessories[1].is_none() => {
                EquipmentSlot::AccessoryTwo
            }
            EquipmentType::Accessory => EquipmentSlot::AccessoryOne,
        }
    }

    pub fn at_mut(&mut self, slot: EquipmentSlot) -> &mut Option<i32> {
        match slot {
            EquipmentSlot::Weapon => &mut self.weapon,
            EquipmentSlot::Head => &mut self.head,
            EquipmentSlot::Body => &mut self.body,
            EquipmentSlot::Feet => &mut self.feet,
            EquipmentSlot::AccessoryOne => &mut self.accessories[0],
            EquipmentSlot::AccessoryTwo => &mut self.accessories[1],
        }
    }
}

#[derive(Debug, Clone)]
pub struct EquipmentDefinition {
    pub id: i32,
    pub kind: EquipmentType,
    pub name: String,
    pub description: String,
    pub model: String,
    pub texture: String,
    pub level_limits: [i32; PLAYER_COUNT],
    pub price: i32,
    pub skill_id: i32,
    pub forge_potential: i32,
    pub ling_info: String,
    pub stats: CharacterStats,
}

#[derive(Debug, Clone)]
pub struct PropertyDefinition {
    pub id: i32,
    pub name: String,
    pub description: String,
    pub detail: String,
    pub category: i32,
    /// `Property.AI_CMD_TYPE` (`palDBPropertyManager` `0x4e49a5`, offset `+0x08`).
    /// `< 6` means usable in combat (`0x4e4e40`); `5` means revive target (`0x53bafa`).
    pub ai_cmd_type: i32,
    pub target: i32,
    pub model: String,
    pub texture: String,
    pub usable_by: [bool; PLAYER_COUNT],
    pub usable_in_menu: bool,
    pub droppable: bool,
    pub price: i32,
    pub skill_id: i32,
}

impl PropertyDefinition {
    /// Native `Property::canUseInCombat` (`0x004e4e40`): `*(int*)(this + 8) < 6`.
    pub fn can_use_in_combat(&self) -> bool {
        self.ai_cmd_type < 6
    }
}

#[derive(Debug, Clone)]
pub struct SkillDefinition {
    pub kind: i32,
    pub trigger: i32,
    pub duration: i32,
    pub function: i32,
    pub parameters: [f32; 9],
    pub attached: i32,
    pub mutex: i32,
    pub status: i32,
}

#[derive(Debug, Clone, Copy)]
pub struct RecoveryEffect {
    pub hp: bool,
    pub amount: f32,
    pub proportional: bool,
}

pub const MAGIC_ELEMENT_COUNT: usize = 5;

#[derive(Debug, Clone)]
pub struct MagicDefinition {
    pub id: i32,
    pub name: String,
    pub description: String,
    pub prop: String,
    pub element: usize,
    pub need_total_used_point: i32,
    pub need_point: i32,
    pub parent_magic: i32,
    pub attached_skill: i32,
    pub consumed_mp: i32,
    pub target: i32,
    pub ai_cmd_type: i32,
}

#[derive(Debug, Clone)]
pub struct StuntDefinition {
    pub id: i32,
    pub name: String,
    pub description: String,
    pub prop: String,
    pub level_limits: [i32; PLAYER_COUNT],
    pub consumed_rage: i32,
    pub ai_cmd_type: i32,
    pub target: i32,
}

#[derive(Debug, Clone)]
pub struct MissionDefinition {
    pub depended_id: i32,
    pub trunk: i32,
    pub quest_id: i32,
    pub name: String,
    pub picture: String,
    pub description: String,
    pub story_show: i32,
}

#[derive(Debug, Clone)]
pub struct StoryDefinition {
    pub id: i32,
    pub name: String,
    pub memo: String,
}

#[derive(Debug, Clone)]
pub struct HelpCategory {
    pub id: i32,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct HelpTipDefinition {
    pub id: i32,
    pub category: i32,
    pub title: String,
    pub body: String,
    pub quest_id: i32,
}

#[derive(Debug, Clone)]
pub struct PrescriptionDefinition {
    pub id: i32,
    pub name: String,
    pub description: String,
    pub property: String,
    pub kind: i32,
    pub equip_types: [bool; 7],
    pub product_id: i32,
    pub need_potential: i32,
    pub skill_id: i32,
    pub price: i32,
    pub materials: [(i32, i32); 4],
    pub bonus_stats: CharacterStats,
}

#[derive(Debug, Default)]
pub struct ShopCatalog {
    shop_types: HashMap<String, i32>,
    goods: HashMap<String, Vec<ShopGood>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShopGoodsKind {
    Equipment,
    Property,
    Recipe,
}

#[derive(Debug)]
struct ShopGood {
    id: i32,
    kind: ShopGoodsKind,
    plot_slot: i32,
    minimum_plot: i32,
}

impl ShopCatalog {
    pub fn load(vfs: &MiniFs) -> Result<Self> {
        let bytes = vfs
            .read_to_end("/gamedata/database/shopdb.db")
            .context("reading PAL4 shop database")?;
        let database = Database::read(&bytes)?;
        let table = required_table(&database, "Good")?;
        let mut catalog = Self::default();
        let shops = required_table(&database, "ShopProperty")?;
        for values in &shops.rows {
            let row = Row {
                table: shops,
                values,
            };
            catalog
                .shop_types
                .insert(row.text("ID")?, row.integer("TYPE")?);
        }
        for values in &table.rows {
            let row = Row { table, values };
            let shop = row.text("SHOP_ID")?;
            let id = row.integer("GOODS_ID")?;
            let kind = match row.integer("GOODS_TYPE")? {
                0 => ShopGoodsKind::Equipment,
                1 => ShopGoodsKind::Property,
                2 => ShopGoodsKind::Recipe,
                kind => bail!("invalid PAL4 goods type {kind} for {shop}/{id}"),
            };
            catalog.goods.entry(shop).or_default().push(ShopGood {
                id,
                kind,
                plot_slot: row.integer("OPEN_CONDITION")?,
                minimum_plot: row.integer("OPEN_NUM")?,
            });
        }
        Ok(catalog)
    }

    fn goods_of_kind<'a>(
        &'a self,
        shop: &str,
        kind: ShopGoodsKind,
    ) -> impl Iterator<Item = &'a ShopGood> + use<'a> {
        self.goods
            .get(shop)
            .into_iter()
            .flatten()
            .filter(move |good| good.kind == kind)
    }

    /// The trade selector probes authored rows, not the currently unlocked stock.
    pub fn has_category(&self, shop: &str, kind: ShopGoodsKind) -> bool {
        self.goods_of_kind(shop, kind).next().is_some()
    }

    pub(super) fn supports_smith(&self, shop: &str) -> bool {
        self.shop_types.get(shop) == Some(&0)
    }

    pub fn unlocked_stock<'a>(
        &'a self,
        shop: &str,
        kind: ShopGoodsKind,
        script_globals: &'a [u32],
    ) -> impl Iterator<Item = i32> + 'a {
        self.goods_of_kind(shop, kind).filter_map(move |good| {
            let plot = script_globals
                .get(good.plot_slot as usize)
                .map_or(-1, |&value| value as i32);
            (plot >= good.minimum_plot).then_some(good.id)
        })
    }
}

#[derive(Debug, Default)]
pub struct GameplayCatalog {
    pub roles: BTreeMap<usize, RoleDefinition>,
    pub levels: HashMap<(usize, i32), LevelDefinition>,
    pub equipment: BTreeMap<i32, EquipmentDefinition>,
    /// Native `Equip.EA_LHAND` (`pal4_dump.exe` `0x4d1b4f`, `0x539a33`): optional left-hand
    /// weapon model override for dual-wield / split-hand weapons.
    pub equipment_lhand_models: BTreeMap<i32, String>,
    /// Native `Equip.EA_RHAND` (`pal4_dump.exe` `0x4d1b84`, `0x539ae5`): optional right-hand
    /// weapon model override for dual-wield / split-hand weapons.
    pub equipment_rhand_models: BTreeMap<i32, String>,
    /// Native `Equip.EA_EF3` (`pal4_dump.exe` `0x4d1bb9`, `0x529d44..0x529d70`): optional
    /// looping weapon `.eft` script name played on the weapon in combat.
    pub equipment_effects: BTreeMap<i32, String>,
    /// Native `Equip.EA_EF1` / `EA_EF2` (`pal4_dump.exe` `0x4d1a20`, `0x4d1ae6`,
    /// `0x529cc2..0x529d2c`): `.hef` weapon blade-trail (`Attr_StripSystem`) script names.
    pub equipment_trail_ef1: BTreeMap<i32, String>,
    pub equipment_trail_ef2: BTreeMap<i32, String>,
    pub properties: BTreeMap<i32, PropertyDefinition>,
    pub skills: BTreeMap<i32, SkillDefinition>,
    pub magics: BTreeMap<i32, MagicDefinition>,
    pub stunts: BTreeMap<i32, StuntDefinition>,
    pub missions: Vec<MissionDefinition>,
    pub stories: Vec<StoryDefinition>,
    pub prescriptions: BTreeMap<i32, PrescriptionDefinition>,
    /// AddMagic's `PRA_EF2`, `PRA_EF3`, and `PRA_EF4`, in weapon-family order.
    pub prescription_weapon_hefs: BTreeMap<i32, [String; 3]>,
    pub tutorials: BTreeMap<i32, String>,
    pub help_categories: Vec<HelpCategory>,
    pub help_tips: Vec<HelpTipDefinition>,
    pub scene_names: HashMap<(String, String), String>,
    pub scene_earthball: HashMap<(String, String), bool>,
    scene_types: HashMap<(String, String), i32>,
    pub story_descriptions: BTreeMap<i32, (String, String)>,
    pub game_strings: BTreeMap<i32, String>,
    pub(super) movie_previews: BTreeMap<i32, MoviePreview>,
    pub(super) picture_previews: Vec<PicturePreview>,
    pub(super) quiz_questions: [Vec<QuizQuestion>; 3],
    pub monster_species_count: usize,
}

#[derive(Debug)]
pub(super) struct QuizQuestion {
    pub text: String,
    pub answers: [String; 3],
    pub correct: usize,
}

#[derive(Debug)]
pub(super) struct MoviePreview {
    pub thumbnail: String,
    pub description: String,
    pub file: String,
}

pub(super) const MOVIE_PREVIEW_SLOTS: usize = 13;

#[derive(Debug)]
pub(super) struct PicturePreview {
    pub id: i32,
    pub thumbnail: String,
    pub description: String,
    pub file: String,
}

impl GameplayCatalog {
    pub(super) fn has_scene_types(&self) -> bool {
        !self.scene_types.is_empty()
    }

    pub(super) fn scene_type(&self, scene: &str, section: &str) -> Option<i32> {
        self.scene_types
            .get(&(scene.to_ascii_uppercase(), section.to_ascii_uppercase()))
            .copied()
    }

    pub(super) fn scene_foot_visuals(&self, scene: &str, section: &str) -> Option<bool> {
        self.scene_type(scene, section).map(|ty| ty != 1)
    }

    pub(crate) fn infusion_weapon_hef(
        &self,
        prescription: i32,
        kind: EquipmentType,
    ) -> Option<&str> {
        let family = match kind {
            EquipmentType::Sword => 0,
            EquipmentType::DualSwords => 1,
            EquipmentType::Zither => 2,
            _ => return None,
        };
        Some(&self.prescription_weapon_hefs.get(&prescription)?[family])
    }

    pub fn player_magics_for_element(&self, element: usize) -> Vec<&MagicDefinition> {
        self.magics
            .values()
            .filter(|magic| magic.element == element && magic.need_point > 0)
            .collect()
    }

    /// Native `getActiveMissions` (`0x004dac10`): for each `trunk` ascending,
    /// selects the mission with the highest `quest_id <= script_globals[trunk]`.
    pub fn active_missions(&self, globals: &[u32]) -> Vec<&MissionDefinition> {
        let mut by_trunk: BTreeMap<i32, &MissionDefinition> = BTreeMap::new();
        for mission in &self.missions {
            let Ok(trunk) = usize::try_from(mission.trunk) else {
                continue;
            };
            let current = globals.get(trunk).copied().unwrap_or(0) as i32;
            if mission.quest_id <= current {
                match by_trunk.get(&mission.trunk) {
                    Some(existing) if existing.quest_id >= mission.quest_id => {}
                    _ => {
                        by_trunk.insert(mission.trunk, mission);
                    }
                }
            }
        }
        by_trunk.into_values().collect()
    }

    /// Native `Story_isUnlocked` (`0x0046f850`): unlocked iff `story.id < script_globals[0]`.
    pub fn unlocked_stories(&self, globals: &[u32]) -> Vec<&StoryDefinition> {
        let plot = globals.first().copied().unwrap_or(0) as i32;
        self.stories
            .iter()
            .filter(|story| story.id < plot)
            .collect()
    }

    /// Native `HelpWindow` category filter (`0x4a80d0`): categories from the `UI` enum
    /// that have at least one visible `HelpTips` row for `script_globals[0]`.
    pub fn visible_help_categories(&self, globals: &[u32]) -> Vec<&HelpCategory> {
        let plot = globals.first().copied().unwrap_or(0) as i32;
        self.help_categories
            .iter()
            .filter(|cat| {
                self.help_tips.iter().any(|tip| {
                    tip.category == cat.id && (0..256).contains(&tip.id) && tip.quest_id <= plot
                })
            })
            .collect()
    }

    /// Native `HelpWindow` subtopic filter (`0x4a7b70`): rows in `HelpTips` with
    /// `WINDOW == category`, `0 <= ID < 256`, and `QUEST_ID <= script_globals[0]`.
    pub fn visible_help_tips(&self, category: i32, globals: &[u32]) -> Vec<&HelpTipDefinition> {
        let plot = globals.first().copied().unwrap_or(0) as i32;
        self.help_tips
            .iter()
            .filter(|tip| {
                tip.category == category && (0..256).contains(&tip.id) && tip.quest_id <= plot
            })
            .collect()
    }

    /// Native `PropertyWindow` (`0x0047287e`, `0x004e4e5c`): Earth-pearl
    /// property `3067` (`0xbfb`, 土灵珠) is reusable and invokes the active
    /// scene's `.csb::EarthBall()` script when `Scene.EARTHBALL > 0`.
    pub fn is_earth_ball_item(&self, id: i32) -> bool {
        id == 3067 && self.properties.contains_key(&id)
    }

    pub fn scene_allows_earth_ball(&self, scene: &str, section: &str) -> bool {
        if let Some(&allowed) = self
            .scene_earthball
            .get(&(scene.to_string(), section.to_string()))
        {
            return allowed;
        }
        self.scene_earthball
            .iter()
            .find_map(|((s, b), &allowed)| {
                (s.eq_ignore_ascii_case(scene) && b.eq_ignore_ascii_case(section))
                    .then_some(allowed)
            })
            .unwrap_or(false)
    }

    pub fn is_portable_save_item(&self, id: i32) -> bool {
        // The native inventory dispatcher special-cases this item, not function 9120.
        let Some(item) = self.properties.get(&id) else {
            return false;
        };
        let Some(skill) = self.skills.get(&item.skill_id) else {
            return false;
        };
        id == 3182
            && item.usable_in_menu
            && item.category == 2
            && item.target == 0
            && skill.kind == 2
            && skill.trigger == 2
            && skill.duration == 0
            && skill.function == 9120
            && skill.parameters == [0.0; 9]
            && skill.attached == 0
            && skill.mutex == 0
            && skill.status == 0
    }

    pub fn recovery_effects(&self, mut id: i32) -> Option<Vec<RecoveryEffect>> {
        let mut visited = Vec::new();
        let mut effects = Vec::new();
        while id != 0 {
            if visited.contains(&id) || visited.len() >= 16 {
                return None;
            }
            visited.push(id);
            let skill = self.skills.get(&id)?;
            if skill.trigger != 2 || skill.duration != 0 || skill.mutex != 0 || skill.status != 0 {
                return None;
            }
            if skill.function != 9132 {
                if skill.function != 9118 || ![0, 2, 3].contains(&skill.kind) {
                    return None;
                }
                let p = skill.parameters;
                if p[0] != 1.0 || p[1] != 0.0 || p[2] != 0.0 {
                    return None;
                }
                for start in [3, 6] {
                    if p[start] == 0.0 {
                        continue;
                    }
                    if ![2.0, 6.0].contains(&p[start])
                        || p[start + 1] <= 0.0
                        || ![0.0, 4.0].contains(&p[start + 2])
                    {
                        return None;
                    }
                    effects.push(RecoveryEffect {
                        hp: p[start] == 2.0,
                        amount: p[start + 1],
                        proportional: p[start + 2] == 4.0,
                    });
                }
            }
            id = skill.attached;
        }
        if effects.is_empty() {
            None
        } else {
            Some(effects)
        }
    }

    pub fn can_equip(&self, slot: usize, level: i32, id: i32) -> bool {
        self.equipment
            .get(&id)
            .and_then(|equipment| equipment.level_limits.get(slot))
            .is_some_and(|minimum| *minimum > 0 && level >= *minimum)
    }

    /// Formats an equipment definition's native `StaticProperty` text following
    /// original `0x004d2410`: 19 integer stats (`GameString` `0x29..0x2b`,
    /// `0x0c..0x15`, `0x42..0x47`) followed by 16 percentage rate stats
    /// (`GameString` `0x48..0x57`, `val * 100` truncated to `i32` with `%`),
    /// plus `EA_LING_INFO` wrapped in `<br/><colour red=0 green=0 blue=0 alpha=255>(...) </colour>`
    /// (`0x00451669..0x00451726`, constants `0x8a6e14` / `0x8a6e08`).
    pub fn format_equipment_effect(&self, equipment: &EquipmentDefinition) -> String {
        self.format_equipment_effect_for(equipment, None, None)
    }

    pub fn format_equipment_effect_for(
        &self,
        equipment: &EquipmentDefinition,
        bonus_stats: Option<&CharacterStats>,
        extra_ling_info: Option<&str>,
    ) -> String {
        const INT_STATS: [(&str, i32); 19] = [
            ("CA_MAX_HP", 0x29),
            ("CA_ADDITIONAL_RAGE", 0x2a),
            ("CA_MAX_MP", 0x2b),
            ("CA_PHYSICAL", 0x0c),
            ("CA_TOUGHNESS", 0x0d),
            ("CA_SPEED", 0x0e),
            ("CA_LUCKY", 0x0f),
            ("CA_WILL", 0x10),
            ("EFE_WATER", 0x11),
            ("EFE_FIRE", 0x12),
            ("EFE_THUNDER", 0x13),
            ("EFE_AIR", 0x14),
            ("EFE_EARTH", 0x15),
            ("CA_ATTACK_PHYSICAL_ADDITIONAL", 0x42),
            ("CA_ATTACK_WATER_ADDITIONAL", 0x43),
            ("CA_ATTACK_FIRE_ADDITIONAL", 0x44),
            ("CA_ATTACK_THUNDER_ADDITIONAL", 0x45),
            ("CA_ATTACK_AIR_ADDITIONAL", 0x46),
            ("CA_ATTACK_EARTH_ADDITIONAL", 0x47),
        ];
        const RATE_STATS: [(&str, i32); 16] = [
            ("CA_ATTACK_PHYSICAL_EXTRACT", 0x48),
            ("CA_ATTACK_WATER_EXTRACT", 0x49),
            ("CA_ATTACK_FIRE_EXTRACT", 0x4a),
            ("CA_ATTACK_THUNDER_EXTRACT", 0x4b),
            ("CA_ATTACK_AIR_EXTRACT", 0x4c),
            ("CA_ATTACK_EARTH_EXTRACT", 0x4d),
            ("CA_ATTACK_PHYSICAL_REACT", 0x4e),
            ("CA_ATTACK_WATER_REACT", 0x4f),
            ("CA_ATTACK_FIRE_REACT", 0x50),
            ("CA_ATTACK_THUNDER_REACT", 0x51),
            ("CA_ATTACK_AIR_REACT", 0x52),
            ("CA_ATTACK_EARTH_REACT", 0x53),
            ("CA_ADDITIONAL_CRITICAL", 0x54),
            ("CA_FEND_OFF", 0x55),
            ("CA_ADDITIONAL_HITTING", 0x56),
            ("CA_PAY_FOR_SPARE", 0x57),
        ];
        let mut out = String::new();
        for &(key, gs_id) in &INT_STATS {
            let value = equipment.stats.integer(key) + bonus_stats.map_or(0, |b| b.integer(key));
            if value == 0 {
                continue;
            }
            let Some(label) = self.game_strings.get(&gs_id) else {
                continue;
            };
            if value > 0 {
                out.push_str(&format!("{label}+{value} "));
            } else {
                out.push_str(&format!("{label}{value} "));
            }
        }
        for &(key, gs_id) in &RATE_STATS {
            let value = equipment.stats.rates.get(key).copied().unwrap_or(0.0)
                + bonus_stats
                    .and_then(|b| b.rates.get(key).copied())
                    .unwrap_or(0.0);
            let pct = (value * 100.0) as i32;
            if pct == 0 {
                continue;
            }
            let Some(label) = self.game_strings.get(&gs_id) else {
                continue;
            };
            if pct > 0 {
                out.push_str(&format!("{label}+{pct}% "));
            } else {
                out.push_str(&format!("{label}{pct}% "));
            }
        }
        let ling = extra_ling_info
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                let s = equipment.ling_info.trim();
                (!s.is_empty()).then_some(s)
            });
        if let Some(info) = ling {
            out.push_str(&format!(
                "<br/><colour red=0 green=0 blue=0 alpha=255>({info}) </colour>"
            ));
        }
        out
    }

    pub fn load(vfs: &MiniFs) -> Result<Self> {
        let bytes = vfs
            .read_to_end("/gamedata/database/Pal4db.db")
            .context("reading PAL4 gameplay database")?;
        Self::from_database(&Database::read(&bytes)?)
    }

    pub fn from_database(database: &Database) -> Result<Self> {
        let mut catalog = Self::default();
        catalog.load_roles(database)?;
        catalog.load_levels(database)?;
        catalog.load_equipment(database)?;
        catalog.load_properties(database)?;
        catalog.load_skills(database)?;
        catalog.load_magics(database)?;
        catalog.load_stunts(database)?;
        catalog.load_prescriptions(database)?;
        catalog.load_story_and_ui_tables(database)?;
        Ok(catalog)
    }

    fn load_roles(&mut self, database: &Database) -> Result<()> {
        let table = required_table(database, "Role")?;
        for values in &table.rows {
            let row = Row { table, values };
            let id = row.integer("ROLE_ID")?;
            let slot = role_slot(id)?;
            let role = RoleDefinition {
                id,
                name: row.text("RA_NAME")?,
                model: row.text("RA_MODEL")?,
                physical_atk_target: row.integer("PHYSICAL_ATK_TARGET")?,
                physical_atk_range: row.integer("PHYSICAL_ATK_RANGE")?,
                stats: row.stats()?,
            };
            ensure!(
                self.roles.insert(slot, role).is_none(),
                "duplicate role {id}"
            );
        }
        ensure!(self.roles.len() == PLAYER_COUNT, "PAL4 requires four roles");
        Ok(())
    }

    fn load_levels(&mut self, database: &Database) -> Result<()> {
        let table = required_table(database, "UpgradeData")?;
        for values in &table.rows {
            let row = Row { table, values };
            let slot = role_slot(row.integer("ROLE_ID")?)?;
            let level = row.integer("CA_LEVEL")?;
            ensure!((1..=99).contains(&level), "invalid PAL4 level {level}");
            let entry = LevelDefinition {
                experience: row.integer("CA_EXPERIENCE")?,
                stats: row.stats()?,
            };
            ensure!(
                self.levels.insert((slot, level), entry).is_none(),
                "duplicate progression row for player {slot}, level {level}"
            );
        }
        for slot in 0..PLAYER_COUNT {
            ensure!(
                self.levels.contains_key(&(slot, 1)),
                "missing level one for player {slot}"
            );
        }
        Ok(())
    }

    fn load_equipment(&mut self, database: &Database) -> Result<()> {
        let table = required_table(database, "Equip")?;
        for values in &table.rows {
            let row = Row { table, values };
            let id = row.integer("ID")?;
            let equipment = EquipmentDefinition {
                id,
                kind: EquipmentType::read(row.integer("TYPE")?)?,
                name: row.text("EA_NAME")?,
                description: row.text("EA_DESCRIPTION")?,
                model: row.text("EA_MODEL")?,
                texture: row.text("EA_TEXTURE")?,
                level_limits: row.player_integers("_LV_LMT")?,
                price: row.integer("EA_PRICE")?,
                skill_id: row.integer("EA_SKILL_ID")?,
                forge_potential: row.integer("EA_FORGE_POTENTIAL").unwrap_or(0),
                ling_info: row.text("EA_LING_INFO").unwrap_or_default(),
                stats: row.stats()?,
            };
            let lhand = row.text("EA_LHAND").unwrap_or_default();
            if !lhand.trim().is_empty() {
                self.equipment_lhand_models
                    .insert(id, lhand.trim().to_string());
            }
            let rhand = row.text("EA_RHAND").unwrap_or_default();
            if !rhand.trim().is_empty() {
                self.equipment_rhand_models
                    .insert(id, rhand.trim().to_string());
            }
            let ef3 = row.text("EA_EF3").unwrap_or_default();
            if !ef3.trim().is_empty() {
                self.equipment_effects.insert(id, ef3.trim().to_string());
            }
            let ef1 = row.text("EA_EF1").unwrap_or_default();
            if !ef1.trim().is_empty() {
                self.equipment_trail_ef1.insert(id, ef1.trim().to_string());
            }
            let ef2 = row.text("EA_EF2").unwrap_or_default();
            if !ef2.trim().is_empty() {
                self.equipment_trail_ef2.insert(id, ef2.trim().to_string());
            }
            ensure!(
                self.equipment.insert(id, equipment).is_none(),
                "duplicate equipment {id}"
            );
        }
        Ok(())
    }

    fn load_properties(&mut self, database: &Database) -> Result<()> {
        let table = required_table(database, "Property")?;
        for values in &table.rows {
            let row = Row { table, values };
            let id = row.integer("ID")?;
            ensure!(!self.equipment.contains_key(&id), "ambiguous item ID {id}");
            let property = PropertyDefinition {
                id,
                name: row.text("PA_NAME")?,
                description: row.text("PA_DESCRIPTION")?,
                detail: row.text("PA_PROPERTY")?,
                category: row.integer("TYPE")?,
                ai_cmd_type: row.integer("AI_CMD_TYPE")?,
                target: row.integer("TARGET")?,
                model: row.text("PA_MODEL")?,
                texture: row.text("PA_TEXTURE")?,
                usable_by: row.player_integers("_CAN_USE")?.map(|value| value != 0),
                usable_in_menu: row.integer("CANUSE_IN_SYSUI")? != 0,
                droppable: row.integer("CANDROP")? != 0,
                price: row.integer("PA_PRICE")?,
                skill_id: row.integer("PA_ATTACHED_SKILL")?,
            };
            ensure!(
                self.properties.insert(id, property).is_none(),
                "duplicate property {id}"
            );
        }
        Ok(())
    }

    fn load_skills(&mut self, database: &Database) -> Result<()> {
        let table = required_table(database, "Skill")?;
        for values in &table.rows {
            let row = Row { table, values };
            let id = row.integer("ID")?;
            let mut parameters = [0.0; 9];
            for (index, parameter) in parameters.iter_mut().enumerate() {
                *parameter = match row.value(&format!("SKILL_PARAM_{}", index + 1))? {
                    Value::Float(value) if value.is_finite() => *value,
                    _ => bail!("invalid PAL4 skill parameter for {id}"),
                };
            }
            let skill = SkillDefinition {
                kind: row.integer("TYPE")?,
                trigger: row.integer("TRIGER")?,
                duration: row.integer("EXIST_TIME")?,
                function: row.integer("FUNCTION")?,
                parameters,
                attached: row.integer("ATTACHED_SKILL")?,
                mutex: row.integer("MUTEX_ID")?,
                status: row.integer("STATUS_ID")?,
            };
            ensure!(
                self.skills.insert(id, skill).is_none(),
                "duplicate skill {id}"
            );
        }
        Ok(())
    }

    fn load_magics(&mut self, database: &Database) -> Result<()> {
        let Some(table) = database.tables.iter().find(|t| t.name == "Magic") else {
            return Ok(());
        };
        for values in &table.rows {
            let row = Row { table, values };
            let id = row.integer("ID")?;
            let element = row.integer("FELEMENTS")?;
            let Ok(element) = usize::try_from(element) else {
                continue;
            };
            if element >= MAGIC_ELEMENT_COUNT {
                continue;
            }
            let magic = MagicDefinition {
                id,
                name: row.text("NAME")?,
                description: row.text("DESCRIPTION")?,
                prop: row.text("PROP")?,
                element,
                need_total_used_point: row.integer("NEED_TOTAL_USED_POINT")?,
                need_point: row.integer("NEED_POINT")?,
                parent_magic: row.integer("PARENT_MAGIC")?,
                attached_skill: row.integer("ATTACHED_SKILL")?,
                consumed_mp: row.integer("CONSUMED_MP")?,
                target: row.integer("TARGET")?,
                ai_cmd_type: row.integer("AI_CMD_TYPE")?,
            };
            ensure!(
                self.magics.insert(id, magic).is_none(),
                "duplicate magic {id}"
            );
        }
        Ok(())
    }

    fn load_stunts(&mut self, database: &Database) -> Result<()> {
        let Some(table) = database.tables.iter().find(|t| t.name == "Stunt") else {
            return Ok(());
        };
        for values in &table.rows {
            let row = Row { table, values };
            let id = row.integer("ID")?;
            let stunt = StuntDefinition {
                id,
                name: row.text("NAME")?,
                description: row.text("DESCRIPTION")?,
                prop: row.text("PROP")?,
                level_limits: row.player_integers("_LV_LMT")?,
                consumed_rage: row.integer("CONSUMED_RAGE")?,
                ai_cmd_type: row.integer("AI_CMD_TYPE")?,
                target: row.integer("TARGET")?,
            };
            ensure!(
                self.stunts.insert(id, stunt).is_none(),
                "duplicate stunt {id}"
            );
        }
        Ok(())
    }

    fn load_prescriptions(&mut self, database: &Database) -> Result<()> {
        const BONUS_INT_COLS: [(&str, &str); 19] = [
            ("PRI_MAX_HP", "CA_MAX_HP"),
            ("PRI_ADDED_RAGE", "CA_ADDITIONAL_RAGE"),
            ("PRI_MAX_MP", "CA_MAX_MP"),
            ("PRI_WU", "CA_PHYSICAL"),
            ("PRI_DEFENCE", "CA_TOUGHNESS"),
            ("PRI_SPEED", "CA_SPEED"),
            ("PRI_LUCKY", "CA_LUCKY"),
            ("PRI_MAGIC_ATTACK", "CA_WILL"),
            ("EFE_WATER", "EFE_WATER"),
            ("EFE_FIRE", "EFE_FIRE"),
            ("EFE_THUNDER", "EFE_THUNDER"),
            ("EFE_AIR", "EFE_AIR"),
            ("EFE_EARTH", "EFE_EARTH"),
            ("PAA_PHYSICAL_ADD", "CA_ATTACK_PHYSICAL_ADDITIONAL"),
            ("PAA_WATER_ADD", "CA_ATTACK_WATER_ADDITIONAL"),
            ("PAA_FIRE_ADD", "CA_ATTACK_FIRE_ADDITIONAL"),
            ("PAA_THUNDER_ADD", "CA_ATTACK_THUNDER_ADDITIONAL"),
            ("PAA_AIR_ADD", "CA_ATTACK_AIR_ADDITIONAL"),
            ("PAA_EARTH_ADD", "CA_ATTACK_EARTH_ADDITIONAL"),
        ];
        const BONUS_RATE_COLS: [(&str, &str); 16] = [
            ("PAA_PHYSICAL_EXTRACT", "CA_ATTACK_PHYSICAL_EXTRACT"),
            ("PAA_WATER_EXTRACT", "CA_ATTACK_WATER_EXTRACT"),
            ("PAA_FIRE_EXTRACT", "CA_ATTACK_FIRE_EXTRACT"),
            ("PAA_THUNDER_EXTRACT", "CA_ATTACK_THUNDER_EXTRACT"),
            ("PAA_AIR_EXTRACT", "CA_ATTACK_AIR_EXTRACT"),
            ("PAA_EARTH_EXTRACT", "CA_ATTACK_EARTH_EXTRACT"),
            ("PAA_PHYSICAL_REACT", "CA_ATTACK_PHYSICAL_REACT"),
            ("PAA_WATER_REACT", "CA_ATTACK_WATER_REACT"),
            ("PAA_FIRE_REACT", "CA_ATTACK_FIRE_REACT"),
            ("PAA_THUNDER_REACT", "CA_ATTACK_THUNDER_REACT"),
            ("PAA_AIR_REACT", "CA_ATTACK_AIR_REACT"),
            ("PAA_EARTH_REACT", "CA_ATTACK_EARTH_REACT"),
            ("PSA_ADDED_CRITICAL", "CA_ADDITIONAL_CRITICAL"),
            ("PSA_FEND_OFF", "CA_FEND_OFF"),
            ("PSA_ADDED_HITTING", "CA_ADDITIONAL_HITTING"),
            ("PSA_PAY_FOR_SPARE", "CA_PAY_FOR_SPARE"),
        ];
        let Some(table) = database.tables.iter().find(|t| t.name == "Prescription") else {
            return Ok(());
        };
        for values in &table.rows {
            let row = Row { table, values };
            let id = row.integer("ID")?;
            let mut bonus_stats = CharacterStats::default();
            for &(src, dst) in &BONUS_INT_COLS {
                if let Ok(v) = row.integer(src) {
                    if v != 0 {
                        bonus_stats.integers.insert(dst.to_string(), v);
                    }
                }
            }
            for &(src, dst) in &BONUS_RATE_COLS {
                if let Ok(v) = row.float(src) {
                    if v != 0.0 {
                        bonus_stats.rates.insert(dst.to_string(), v);
                    }
                }
            }
            let prescription = PrescriptionDefinition {
                id,
                name: row.text("PRA_NAME")?,
                description: row.text("PRA_DESCRIPTION")?,
                property: row.text("PRA_PROPERTY")?,
                kind: row.integer("TYPE")?,
                equip_types: [
                    row.integer("EET_SWORD").unwrap_or(0) != 0,
                    row.integer("EET_DSWORD").unwrap_or(0) != 0,
                    row.integer("EET_INSTRUMENT").unwrap_or(0) != 0,
                    row.integer("EET_HELMET").unwrap_or(0) != 0,
                    row.integer("EET_CORSELET").unwrap_or(0) != 0,
                    row.integer("EET_LEGHARNESS").unwrap_or(0) != 0,
                    row.integer("EET_ORNAMENT").unwrap_or(0) != 0,
                ],
                product_id: row.integer("PRA_PRODUCT_ID")?,
                need_potential: row.integer("PRA_NEED_POTENTIAL")?,
                skill_id: row.integer("PRA_SKILL_ID")?,
                price: row.integer("PRA_PRICE")?,
                materials: [
                    (row.integer("P_MAT_1")?, row.integer("P_MAT_1_NUMBER")?),
                    (row.integer("P_MAT_2")?, row.integer("P_MAT_2_NUMBER")?),
                    (row.integer("P_MAT_3")?, row.integer("P_MAT_3_NUMBER")?),
                    (row.integer("P_MAT_4")?, row.integer("P_MAT_4_NUMBER")?),
                ],
                bonus_stats,
            };
            if prescription.kind == 2 {
                self.prescription_weapon_hefs.insert(
                    id,
                    [
                        row.text("PRA_EF2")?,
                        row.text("PRA_EF3")?,
                        row.text("PRA_EF4")?,
                    ],
                );
            }
            ensure!(
                self.prescriptions.insert(id, prescription).is_none(),
                "duplicate prescription {id}"
            );
        }
        Ok(())
    }

    fn load_story_and_ui_tables(&mut self, database: &Database) -> Result<()> {
        if let Some(table) = database.tables.iter().find(|t| t.name == "Mission") {
            for values in &table.rows {
                let row = Row { table, values };
                self.missions.push(MissionDefinition {
                    depended_id: row.integer("DEPENDED_ID")?,
                    trunk: row.integer("TRUNK")?,
                    quest_id: row.integer("QUEST_ID")?,
                    name: row.text("NAME")?,
                    picture: row.text("PICTURE")?,
                    description: row.text("DESCRIPTION")?,
                    story_show: row.integer("STORY_SHOW")?,
                });
            }
        }
        if let Some(table) = database.tables.iter().find(|t| t.name == "Story") {
            for values in &table.rows {
                let row = Row { table, values };
                self.stories.push(StoryDefinition {
                    id: row.integer("ID")?,
                    name: row.text("NAME")?,
                    memo: row.text("MEMO")?,
                });
            }
        }
        if let Some(table) = database.tables.iter().find(|t| t.name == "Tutorial") {
            for values in &table.rows {
                let row = Row { table, values };
                self.tutorials
                    .insert(row.integer("ID")?, row.text("STRING")?);
            }
        }
        if let Some(ui_enum) = database.enums.iter().find(|e| e.name == "UI") {
            for value in &ui_enum.values {
                self.help_categories.push(HelpCategory {
                    id: value.value,
                    name: value.name.clone(),
                });
            }
        }
        if let Some(table) = database.tables.iter().find(|t| t.name == "HelpTips") {
            for values in &table.rows {
                let row = Row { table, values };
                self.help_tips.push(HelpTipDefinition {
                    id: row.integer("ID")?,
                    category: row.integer("WINDOW")?,
                    title: row.text("CLASS")?,
                    body: format_help_tip_text(&row.text("TIPS")?),
                    quest_id: row.integer("QUEST_ID")?,
                });
            }
        }
        if let Some(table) = database.tables.iter().find(|t| t.name == "Scene") {
            for values in &table.rows {
                let row = Row { table, values };
                let scene = row.text("SCENE")?;
                let section = row.text("SECTION")?;
                self.scene_names
                    .insert((scene.clone(), section.clone()), row.text("NAME")?);
                self.scene_types.insert(
                    (scene.to_ascii_uppercase(), section.to_ascii_uppercase()),
                    row.integer("TYPE")?,
                );
                if let Ok(earthball) = row.integer("EARTHBALL") {
                    self.scene_earthball.insert((scene, section), earthball > 0);
                }
            }
        }
        if let Some(table) = database.tables.iter().find(|t| t.name == "StoryDesc") {
            for values in &table.rows {
                let row = Row { table, values };
                self.story_descriptions.insert(
                    row.integer("ID")?,
                    (row.text("CHAPTER")?, row.text("MEMO")?),
                );
            }
        }
        if let Some(table) = database.tables.iter().find(|t| t.name == "GameString") {
            for values in &table.rows {
                let row = Row { table, values };
                self.game_strings
                    .insert(row.integer("ID")?, row.text("STRING")?);
            }
        }
        if let Some(table) = database.tables.iter().find(|t| t.name == "PreviewInfo") {
            for values in &table.rows {
                let row = Row { table, values };
                let id = row.integer("ID")?;
                if (0..MOVIE_PREVIEW_SLOTS as i32).contains(&id) {
                    self.movie_previews.insert(
                        id,
                        MoviePreview {
                            thumbnail: row.text("PREVIEW")?,
                            description: row.text("DESC")?,
                            file: row.text("FILE")?,
                        },
                    );
                } else if id >= 100 {
                    self.picture_previews.push(PicturePreview {
                        id,
                        thumbnail: row.text("PREVIEW")?,
                        description: row.text("DESC")?,
                        file: row.text("FILE")?,
                    });
                }
            }
        }
        if let Some(table) = database.tables.iter().find(|t| t.name == "GameQuestion") {
            for values in &table.rows {
                let row = Row { table, values };
                let window = row.integer("WINDOW")?;
                if !(1..=3).contains(&window) {
                    continue;
                }
                let correct = row.integer("RIGHT_ANSWER")?;
                ensure!(
                    (1..=3).contains(&correct),
                    "invalid GameQuestion.RIGHT_ANSWER {correct}"
                );
                self.quiz_questions[(window - 1) as usize].push(QuizQuestion {
                    text: row.text("QUESTION")?,
                    answers: [
                        row.text("ANSWER_1")?,
                        row.text("ANSWER_2")?,
                        row.text("ANSWER_3")?,
                    ],
                    correct: (correct - 1) as usize,
                });
            }
        }
        if let Some(table) = database.tables.iter().find(|t| t.name == "Monster") {
            self.monster_species_count = table.rows.len();
        }
        Ok(())
    }
}

fn role_slot(id: i32) -> Result<usize> {
    ensure!((1001..=1004).contains(&id), "invalid PAL4 role ID {id}");
    Ok((id - 1001) as usize)
}

/// Strip `<dc0>`/`</dc0>` tags and expand `<image set=... name=.../>` tags in `HelpTips.TIPS`
/// into readable inline labels so no raw CEGUI markup leaks into `HelpWindow/EditInfo`.
fn format_help_tip_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('>') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let tag = after[..end].trim();
        let lower = tag.to_ascii_lowercase();
        if lower == "dc0" || lower == "/dc0" || lower == "br" || lower == "br/" {
            if lower.starts_with("br") {
                out.push('\n');
            }
        } else if lower.starts_with("image ") {
            if let Some(label) = help_image_label(tag) {
                out.push_str(label);
            }
        } else {
            out.push('<');
            out.push_str(tag);
            out.push('>');
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

fn help_image_label(tag: &str) -> Option<&'static str> {
    let name_pos = tag.find("name=")?;
    let name = tag[name_pos + 5..]
        .trim_end_matches('/')
        .split_whitespace()
        .next()?;
    Some(match name {
        "arrowleft" => "【←】",
        "arrowright" => "【→】",
        "bt_huiyi" => "【旧的回忆】",
        "bt_likai" => "【离开游戏】",
        "bt_qianchen" => "【新的开始】",
        "bt_tanmi" => "【仙剑探秘】",
        "bt_wenda" => "【仙剑问答】",
        "bt_xunxi" => "【信息反馈】",
        "co_fang" => "【防】",
        "co_huanren" => "【换人】",
        "co_ji" => "【技】",
        "co_shu" => "【术】",
        "co_tao" => "【逃】",
        "co_teji" => "【特技】",
        "co_wu" => "【武】",
        "eq_fang" => "【防】",
        "eq_feng" => "【风】",
        "eq_huo" => "【火】",
        "eq_lei" => "【雷】",
        "eq_ling" => "【灵】",
        "eq_shui" => "【水】",
        "eq_su" => "【速】",
        "eq_tu" => "【土】",
        "eq_wu" => "【武】",
        "eq_yun" => "【运】",
        "ma_ditu" => "【地图】",
        "ma_ji1" => "【特技】",
        "ma_juqing" => "【剧情】",
        "ma_tiaoyue" => "【跳跃】",
        "ma_zou2" => "【走/跑】",
        "mg_shiyong" => "【使用】",
        "mg_xuexi" => "【学习】",
        "sy_daoju" => "【物品】",
        "sy_duilie" => "【状态】",
        "sy_renwu" => "【任务】",
        "sy_xianshu" => "【仙术】",
        "sy_xitong" => "【系统】",
        "sy_zhuangbei" => "【装备】",
        _ => return None,
    })
}

fn required_table<'a>(database: &'a Database, name: &str) -> Result<&'a Table> {
    database
        .tables
        .iter()
        .find(|table| table.name == name)
        .with_context(|| format!("missing PAL4 table {name}"))
}

struct Row<'a> {
    table: &'a Table,
    values: &'a [Value],
}

impl Row<'_> {
    fn value(&self, name: &str) -> Result<&Value> {
        let index = self
            .table
            .columns
            .iter()
            .position(|column| column.name == name)
            .with_context(|| format!("missing {}.{name}", self.table.name))?;
        self.values
            .get(index)
            .context("truncated PAL4 database row")
    }

    fn integer(&self, name: &str) -> Result<i32> {
        match self.value(name)? {
            Value::Integer(value) => Ok(*value),
            _ => bail!("{}.{} is not an integer", self.table.name, name),
        }
    }

    fn float(&self, name: &str) -> Result<f32> {
        match self.value(name)? {
            Value::Float(value) => Ok(*value),
            _ => bail!("{}.{} is not a float", self.table.name, name),
        }
    }

    fn text(&self, name: &str) -> Result<String> {
        match self.value(name)? {
            Value::Text(value) => Ok(value.clone()),
            _ => bail!("{}.{} is not text", self.table.name, name),
        }
    }

    fn player_integers(&self, suffix: &str) -> Result<[i32; PLAYER_COUNT]> {
        let mut values = [0; PLAYER_COUNT];
        for (slot, name) in ["TIANHE", "LINSHA", "MENGLI", "ZIYING"].iter().enumerate() {
            values[slot] = self.integer(&format!("ePT_{name}{suffix}"))?;
        }
        Ok(values)
    }

    fn stats(&self) -> Result<CharacterStats> {
        let mut stats = CharacterStats::default();
        for (column, value) in self.table.columns.iter().zip(self.values) {
            let name = &column.name;
            if !(name.starts_with("CA_") || name.starts_with("EFE_"))
                || name == "CA_LEVEL"
                || name == "CA_EXPERIENCE"
            {
                continue;
            }
            match value {
                Value::Integer(value) => {
                    stats.integers.insert(name.clone(), *value);
                }
                Value::Float(value) => {
                    ensure!(
                        value.is_finite(),
                        "non-finite stat {}.{name}",
                        self.table.name
                    );
                    stats.rates.insert(name.clone(), *value);
                }
                _ => bail!("{}.{} is not a numeric stat", self.table.name, name),
            }
        }
        for name in [
            "CA_MAX_HP",
            "CA_MAX_MP",
            "CA_PHYSICAL",
            "CA_TOUGHNESS",
            "CA_SPEED",
            "CA_LUCKY",
            "CA_WILL",
        ] {
            ensure!(
                stats.integers.contains_key(name),
                "missing stat {}.{name}",
                self.table.name
            );
        }
        Ok(stats)
    }
}
