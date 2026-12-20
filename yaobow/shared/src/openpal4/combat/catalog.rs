use std::collections::{BTreeMap, HashMap};

use anyhow::{Context, Result, bail, ensure};
use common::store_ext::StoreExt2;
use fileformats::pal4::database::{Database, Table, Value};
use mini_fs::MiniFs;

use crate::openpal4::gameplay::CharacterStats;

pub const FORMULA_CONFIG_LEN: usize = 32;
pub const STATUS_IMMUNITY_COUNT: usize = 13;

/// The 32 float parameters from `Pal4db.db::CombatFormulaConfig` (`ID` 1..=32),
/// indexed 0-based to match `pal4_dump.exe` (`0x004cf370(index)`).
#[derive(Debug, Clone, PartialEq)]
pub struct CombatFormulaConfig {
    pub values: [f32; FORMULA_CONFIG_LEN],
}

impl Default for CombatFormulaConfig {
    fn default() -> Self {
        Self {
            values: [
                1.0,    // [0]  ID 1:  physical atk multiplier
                0.9,    // [1]  ID 2:  physical rand min
                1.1,    // [2]  ID 3:  physical rand max
                2.0,    // [3]  ID 4:  crit damage multiplier
                0.002,  // [4]  ID 5:  lucky diff -> crit rate factor
                1.6,    // [5]  ID 6:  magic base multiplier
                0.9,    // [6]  ID 7:  magic rand min
                1.1,    // [7]  ID 8:  magic rand max
                1.2,    // [8]  ID 9:  element bonus / reserved
                0.4,    // [9]  ID 10: flee base rate
                4500.0, // [10] ID 11: action bar base ms
                4.0,    // [11] ID 12: action bar speed factor
                10.0,   // [12] ID 13: protect favor divisor
                0.01,   // [13] ID 14: protect favor multiplier
                0.05,   // [14] ID 15: protect base rate
                0.25,   // [15] ID 16: joint attack probability
                0.75,   // [16] ID 17: joint attack partner ATB threshold
                0.3,    // [17] ID 18: counter / extra factor
                0.2,    // [18] ID 19: reserved factor
                0.9,    // [19] ID 20: base hit rate
                0.02,   // [20] ID 21: level diff -> hit rate factor
                0.003,  // [21] ID 22: speed diff -> hit rate factor
                0.05,   // [22] ID 23: base crit rate
                1.0,    // [23] ID 24: reserved
                0.35,   // [24] ID 25: initial ATB min
                0.90,   // [25] ID 26: initial ATB max
                0.35,   // [26] ID 27: AoE rage attenuation
                0.2,    // [27] ID 28: wounded rage factor
                0.01,   // [28] ID 29: reserved
                0.01,   // [29] ID 30: last-hit EXP bonus
                0.9,    // [30] ID 31: reserve party EXP multiplier
                0.9,    // [31] ID 32: Automatic Battle EXP multiplier
            ],
        }
    }
}

impl CombatFormulaConfig {
    #[inline]
    pub fn get(&self, index: usize) -> f32 {
        self.values.get(index).copied().unwrap_or(0.0)
    }

    pub fn phys_atk_scale(&self) -> f32 {
        self.get(0)
    }
    pub fn phys_rand_range(&self) -> (f32, f32) {
        (self.get(1), self.get(2))
    }
    pub fn crit_damage_mult(&self) -> f32 {
        self.get(3)
    }
    pub fn crit_lucky_scale(&self) -> f32 {
        self.get(4)
    }
    pub fn magic_atk_scale(&self) -> f32 {
        self.get(5)
    }
    pub fn magic_rand_range(&self) -> (f32, f32) {
        (self.get(6), self.get(7))
    }
    pub fn flee_base_rate(&self) -> f32 {
        self.get(9)
    }
    pub fn atb_base_ms(&self) -> f32 {
        self.get(10)
    }
    pub fn atb_speed_scale(&self) -> f32 {
        self.get(11)
    }
    pub fn protect_params(&self) -> (f32, f32, f32) {
        (self.get(12), self.get(13), self.get(14))
    }
    pub fn joint_atk_rate(&self) -> f32 {
        self.get(15)
    }
    pub fn joint_atk_atb_threshold(&self) -> f32 {
        self.get(16)
    }
    pub fn hit_base_rate(&self) -> f32 {
        self.get(19)
    }
    pub fn hit_level_scale(&self) -> f32 {
        self.get(20)
    }
    pub fn hit_speed_scale(&self) -> f32 {
        self.get(21)
    }
    pub fn crit_base_rate(&self) -> f32 {
        self.get(22)
    }
    pub fn initial_atb_range(&self) -> (f32, f32) {
        (self.get(24), self.get(25))
    }
    pub fn aoe_rage_attenuation(&self) -> f32 {
        self.get(26)
    }
    pub fn last_hit_exp_bonus(&self) -> f32 {
        self.get(29)
    }
    pub fn reserve_exp_mult(&self) -> f32 {
        self.get(30)
    }
    pub fn automatic_battle_exp_mult(&self) -> f32 {
        self.get(31)
    }
}

/// Evaluation category keys in `Pal4db.db::CombatPrize`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PrizeCategory {
    Protect,
    JointAtk,
    Critical,
    Missed,
    FendOff,
    ReactAtk,
    CastMagic,
    Stunt,
    UseProperty,
    Revive,
    FleeFail,
    RoleDead,
    Unattacked,
    HpInMax,
    HpInDanger,
    TakeAction,
    MonsterDidntAct,
    MonsterFlee,
    MonsterDead,
    LevelUpper,
    LevelLower,
    PhysicalAtk,
    KnockOut,
    WinAtFirstBout,
    KoByOneRole,
    AllSurvive,
}

impl PrizeCategory {
    pub const ALL: [(PrizeCategory, &'static str); 26] = [
        (Self::Protect, "EST_PROTECT"),
        (Self::JointAtk, "EST_JOINT_ATK"),
        (Self::Critical, "EST_CRITICAL"),
        (Self::Missed, "EST_MISSED"),
        (Self::FendOff, "EST_FEND_OFF"),
        (Self::ReactAtk, "EST_REACT_ATK"),
        (Self::CastMagic, "EST_CAST_MAGIC"),
        (Self::Stunt, "EST_STUNT"),
        (Self::UseProperty, "EST_USE_PROPERTY"),
        (Self::Revive, "EST_REVIVE"),
        (Self::FleeFail, "EST_FLEE_FAIL"),
        (Self::RoleDead, "EST_ROLE_DEAD"),
        (Self::Unattacked, "EST_UNATTACKED"),
        (Self::HpInMax, "EST_HP_IN_MAX"),
        (Self::HpInDanger, "EST_HP_IN_DANGER"),
        (Self::TakeAction, "EST_TAKE_ACTION"),
        (Self::MonsterDidntAct, "EST_MONSTER_DIDNT_ACT"),
        (Self::MonsterFlee, "EST_MONSTER_FLEE"),
        (Self::MonsterDead, "EST_MONSTER_DEAD"),
        (Self::LevelUpper, "EST_LEVEL_UPPER"),
        (Self::LevelLower, "EST_LEVEL_LOWER"),
        (Self::PhysicalAtk, "EST_PHYSICAL_ATK"),
        (Self::KnockOut, "EST_KNOCK_OUT"),
        (Self::WinAtFirstBout, "EST_WIN_AT_THE_FIRST_BOUT"),
        (Self::KoByOneRole, "EST_KO_BY_ONE_ROLE"),
        (Self::AllSurvive, "EST_ALL_SURVIVE"),
    ];
}

#[derive(Debug, Clone, Default)]
pub struct CombatPrizeConfig {
    /// Per-event score delta (`KEY = 0`).
    pub deltas: BTreeMap<PrizeCategory, i32>,
    /// Per-category cap (`KEY = 1`).
    pub caps: BTreeMap<PrizeCategory, i32>,
    pub base_score: i32,
    pub threshold_s: i32,
    pub threshold_1: i32,
    pub threshold_2: i32,
    pub threshold_3: i32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MonsterDrop {
    pub item_id: i32,
    pub rate: f32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MonsterImmunities {
    pub bondage: f32,
    pub seal: f32,
    pub forbidden: f32,
    pub sleep: f32,
    pub mad: f32,
    pub disorder: f32,
    pub water: f32,
    pub fire: f32,
    pub thunder: f32,
    pub air: f32,
    pub earth: f32,
    pub siphon: f32,
    pub mortal: f32,
}

#[derive(Debug, Clone, Default)]
pub struct MonsterDefinition {
    pub id: i32,
    pub name: String,
    pub icon: String,
    pub model: String,
    pub texture: String,
    pub description: String,
    pub race: i32,
    pub is_boss: bool,
    pub ai_type: i32,
    pub stats: CharacterStats,
    pub level: i32,
    pub experience: i32,
    pub physical_atk_target: i32,
    pub physical_atk_range: i32,
    pub magics: [i32; 6],
    pub stealable_item_id: i32,
    pub stealable_item_count: i32,
    pub stealable_money: i32,
    pub drops: [MonsterDrop; 4],
    pub min_drop_money: i32,
    pub max_drop_money: i32,
    pub atk_added_rage: i32,
    pub initial_rage: i32,
    pub wounded_sounds: [String; 5],
    pub eff_final_hit: String,
    pub act_type: i32,
    pub count_for_stats: bool,
    pub immunities: MonsterImmunities,
}

/// Combat-specific presentation and hit columns from `Pal4db.db::Magic`.
#[derive(Debug, Clone, Default)]
pub struct CombatMagicMeta {
    pub id: i32,
    pub act_type: i32,
    pub hit_extra: f32,
    pub animation: String,
    pub effect: String,
    pub target_ef: String,
    pub target_bind: String,
}

/// Combat-specific columns from `Pal4db.db::Stunt`.
#[derive(Debug, Clone, Default)]
pub struct CombatStuntMeta {
    pub id: i32,
    pub attached_skill: i32,
    pub consumed_items: [(i32, i32); 5],
    pub consumed_money: i32,
    pub need_prop_id: i32,
    pub skill_depended: i32,
    pub act_type: i32,
    pub hit_extra: f32,
    pub animation: String,
    pub effect: String,
    pub target_ef: String,
    pub target_bind: String,
    pub model: String,
}

/// VFX attachment columns from `Pal4db.db::Skill`.
#[derive(Debug, Clone, Default)]
pub struct CombatSkillVfx {
    pub id: i32,
    pub ef: String,
    pub bind: String,
    pub ef1: String,
    pub bind1: String,
}

/// Combat presentation metadata from `Pal4db.db::Property`:
/// - `PA_ATK_TYPE` (`Property+0x9c`, `pal4_dump.exe` `0x569c7b`): `0` = `ThrowPropertyActionTask`
///   (`EFF13` on caster `hook_ef_pos` + projectile), non-zero = `CastPropertyActionTask`
///   (`EFF15` on caster `hook_area` + `PA_ATK_DELAY` before `UsePropertyTask`).
/// - `PA_ATK_DELAY` (`Property+0xa4`, `0x55e393`).
/// - `PA_ATTACHED_EFFECT` (`Property+0x70`).
#[derive(Debug, Clone, Default)]
pub struct CombatPropertyVfx {
    pub atk_type: i32,
    pub atk_delay: f32,
    pub attached_effect: String,
}

#[derive(Debug, Clone, Default)]
pub struct AiConfigDefinition {
    pub ai_type: i32,
    pub self_in_danger: f32,
    pub min_self_hp: f32,
    pub max_self_hp: f32,
    pub mate_in_danger: f32,
    pub mate_dead: f32,
    pub min_mate_hp: f32,
    pub max_mate_hp: f32,
    pub enemy_dead: f32,
    pub enemy_in_danger: f32,
    pub min_enemy_hp: f32,
    pub max_enemy_hp: f32,
    pub bout_count: f32,
    pub bout_times: f32,
}

#[derive(Debug, Clone, Default)]
pub struct AiPropertyDefinition {
    pub id: i32,
    pub ai_type: i32,
    pub team_state: i32,
    pub enemy_state: i32,
    pub cure_rate: f32,
    pub special_atk_rate: f32,
    pub other_rate: f32,
    pub normal_atk_rate: f32,
    pub flee_rate: f32,
    pub assign_skill: f32,
    pub skill_rate: f32,
    pub summon_rate: f32,
    pub revive_rate: f32,
    pub assign_target: f32,
    pub for_assign_target: f32,
    pub for_the_dangerous: f32,
    pub for_random: f32,
}

#[derive(Debug, Clone, Default)]
pub struct CombatCatalog {
    pub formulas: CombatFormulaConfig,
    pub prize: CombatPrizeConfig,
    pub drop_properties: Vec<i32>,
    /// Grade bonus prize pools from `Pal4db.db::Property` grouped by `PRIZE_LEVEL` (`1..=6`),
    /// matching `pal4_dump.exe` `0x570b63..0x5721d0` (`0x572650`).
    pub prize_properties: BTreeMap<i32, Vec<i32>>,
    /// Keyed by `(WORLD_UPPER, FLOOR)` -> `COMBAT_SCENE`.
    pub combat_scenes: HashMap<(String, i32), String>,
    pub monsters: BTreeMap<i32, MonsterDefinition>,
    /// Player role wounded/attack sounds from `Pal4db.db::Role` (`SOUND_WOUNDED1..3`),
    /// keyed by `ROLE_ID` (`1001..1004`).
    pub role_wounded_sounds: BTreeMap<i32, [String; 3]>,
    pub magic_meta: BTreeMap<i32, CombatMagicMeta>,
    pub stunt_meta: BTreeMap<i32, CombatStuntMeta>,
    pub skill_vfx: BTreeMap<i32, CombatSkillVfx>,
    pub property_vfx: BTreeMap<i32, CombatPropertyVfx>,
    pub ai_configs: BTreeMap<i32, AiConfigDefinition>,
    /// Keyed by `(ai_type, team_state, enemy_state)`.
    pub ai_properties: HashMap<(i32, i32, i32), AiPropertyDefinition>,
    pub translations: HashMap<String, String>,
}

impl CombatCatalog {
    pub fn load(vfs: &MiniFs) -> Result<Self> {
        let pal4_bytes = vfs
            .read_to_end("/gamedata/database/Pal4db.db")
            .context("reading PAL4 gameplay database for combat")?;
        let pal4_db = Database::read(&pal4_bytes)?;

        let combat_db = match vfs.read_to_end("/gamedata/database/combatDb.db") {
            Ok(bytes) => Some(Database::read(&bytes)?),
            Err(_) => None,
        };
        Self::from_databases(&pal4_db, combat_db.as_ref())
    }

    pub fn from_databases(pal4_db: &Database, combat_db: Option<&Database>) -> Result<Self> {
        let mut catalog = Self::default();
        catalog.load_formula_config(pal4_db)?;
        catalog.load_prize(pal4_db)?;
        catalog.load_drop_properties(pal4_db)?;
        catalog.load_prize_properties(pal4_db)?;
        catalog.load_combat_scenes(pal4_db)?;
        catalog.load_monsters(pal4_db)?;
        catalog.load_role_wounded_sounds(pal4_db)?;
        catalog.load_magic_meta(pal4_db)?;
        catalog.load_stunt_meta(pal4_db)?;
        catalog.load_skill_vfx(pal4_db)?;
        catalog.load_ai_configs(pal4_db)?;
        catalog.load_ai_properties(pal4_db)?;
        if let Some(cdb) = combat_db {
            catalog.load_translations(cdb)?;
        }
        Ok(catalog)
    }

    /// Retail probes the winning triangle's raw alpha, alpha + 1, alpha - 1,
    /// then zero. Each probe is converted to a truncated percentage first.
    pub fn resolve_combat_scene(&self, world: &str, alpha: u8) -> Option<&str> {
        let key = world.to_ascii_uppercase();
        let alpha = i32::from(alpha);
        [alpha, alpha + 1, alpha - 1, 0]
            .into_iter()
            .find_map(|probe| {
                let floor = probe * 100 / 255;
                self.combat_scenes.get(&(key.clone(), floor))
            })
            .map(String::as_str)
    }

    pub fn translate<'a>(&'a self, key: &'a str) -> &'a str {
        self.translations
            .get(key)
            .map(String::as_str)
            .unwrap_or(key)
    }

    fn load_formula_config(&mut self, db: &Database) -> Result<()> {
        let table = required_table(db, "CombatFormulaConfig")?;
        let mut cfg = CombatFormulaConfig::default();
        for values in &table.rows {
            let row = Row { table, values };
            let id = row.integer("ID")?;
            let val = row.float("VALUE")?;
            if (1..=FORMULA_CONFIG_LEN as i32).contains(&id) {
                cfg.values[(id - 1) as usize] = val;
            }
        }
        self.formulas = cfg;
        Ok(())
    }

    fn load_prize(&mut self, db: &Database) -> Result<()> {
        let table = required_table(db, "CombatPrize")?;
        let mut prize = CombatPrizeConfig::default();
        for values in &table.rows {
            let row = Row { table, values };
            let key = row.integer("KEY")?;
            if key == 0 {
                for &(cat, col) in &PrizeCategory::ALL {
                    prize.deltas.insert(cat, row.integer(col)?);
                }
                prize.base_score = row.integer("BASE")?;
                prize.threshold_s = row.integer("PRIZE_S")?;
                prize.threshold_1 = row.integer("PRIZE_1")?;
                prize.threshold_2 = row.integer("PRIZE_2")?;
                prize.threshold_3 = row.integer("PRIZE_3")?;
            } else if key == 1 {
                for &(cat, col) in &PrizeCategory::ALL {
                    prize.caps.insert(cat, row.integer(col)?);
                }
            }
        }
        self.prize = prize;
        Ok(())
    }

    fn load_drop_properties(&mut self, db: &Database) -> Result<()> {
        let Some(table) = db.tables.iter().find(|t| t.name == "DropProperty") else {
            return Ok(());
        };
        for values in &table.rows {
            let row = Row { table, values };
            self.drop_properties.push(row.integer("ITEM_ID")?);
        }
        Ok(())
    }

    fn load_prize_properties(&mut self, db: &Database) -> Result<()> {
        let Some(table) = db.tables.iter().find(|t| t.name == "Property") else {
            return Ok(());
        };
        for values in &table.rows {
            let row = Row { table, values };
            let item_id = row.integer("ID")?;
            let prize_level = row.integer("PRIZE_LEVEL").unwrap_or(0);
            if prize_level > 0 {
                self.prize_properties
                    .entry(prize_level)
                    .or_default()
                    .push(item_id);
            }
            self.property_vfx.insert(
                item_id,
                CombatPropertyVfx {
                    atk_type: row.integer("PA_ATK_TYPE").unwrap_or(0),
                    atk_delay: row.float("PA_ATK_DELAY").unwrap_or(0.0),
                    attached_effect: row.text("PA_ATTACHED_EFFECT").unwrap_or_default(),
                },
            );
        }
        Ok(())
    }

    fn load_combat_scenes(&mut self, db: &Database) -> Result<()> {
        let Some(table) = db.tables.iter().find(|t| t.name == "CombatScene") else {
            return Ok(());
        };
        for values in &table.rows {
            let row = Row { table, values };
            let world = row.text("WORLD")?.to_ascii_uppercase();
            let floor = row.integer("FLOOR")?;
            let scene = row.text("COMBAT_SCENE")?;
            self.combat_scenes.insert((world, floor), scene);
        }
        Ok(())
    }

    fn load_monsters(&mut self, db: &Database) -> Result<()> {
        let table = required_table(db, "Monster")?;
        for values in &table.rows {
            let row = Row { table, values };
            let id = row.integer("MONSTER_ID")?;
            let monster = MonsterDefinition {
                id,
                name: row.text("MA_NAME")?,
                icon: row.text("MA_ICON")?,
                model: row.text("MA_MODEL")?,
                texture: row.text("MA_TEXTURE")?,
                description: row.text("MA_DESC")?,
                race: row.integer("RACE")?,
                is_boss: row.integer("IS_BOSS")? != 0,
                ai_type: row.integer("AI_TYPE")?,
                stats: row.stats()?,
                level: row.integer("CA_LEVEL")?,
                experience: row.integer("CA_EXPERIENCE")?,
                physical_atk_target: row.integer("PHYSICAL_ATK_TARGETT")?,
                physical_atk_range: row.integer("PHYSICAL_ATK_RANGE")?,
                magics: [
                    row.integer("MONSTER_MAGIC_1")?,
                    row.integer("MONSTER_MAGIC_2")?,
                    row.integer("MONSTER_MAGIC_3")?,
                    row.integer("MONSTER_MAGIC_4")?,
                    row.integer("MONSTER_MAGIC_5")?,
                    row.integer("MONSTER_MAGIC_6")?,
                ],
                stealable_item_id: row.integer("CA_LOSABLE_PROPERTY")?,
                stealable_item_count: row.integer("CA_THE_LOSABLE_NUMBER")?,
                stealable_money: row.integer("CA_LOSABLE_MONEY")?,
                drops: [
                    MonsterDrop {
                        item_id: row.integer("MDT_1_ID")?,
                        rate: row.float("MDT_1_RATE")?,
                    },
                    MonsterDrop {
                        item_id: row.integer("MDT_2_ID")?,
                        rate: row.float("MDT_2_RATE")?,
                    },
                    MonsterDrop {
                        item_id: row.integer("MDT_3_ID")?,
                        rate: row.float("MDT_3_RATE")?,
                    },
                    MonsterDrop {
                        item_id: row.integer("MDT_4_ID")?,
                        rate: row.float("MDT_4_RATE")?,
                    },
                ],
                min_drop_money: row.integer("MA_MIN_DROP_MONEY")?,
                max_drop_money: row.integer("MA_MAX_DROP_MONEY")?,
                atk_added_rage: row.integer("MA_ATK_ADDED_RAGE")?,
                initial_rage: row.integer("CA_RAGE")?,
                wounded_sounds: [
                    row.text("SOUND_WOUNDED1")?,
                    row.text("SOUND_WOUNDED2")?,
                    row.text("SOUND_WOUNDED3")?,
                    row.text("SOUND_WOUNDED4")?,
                    row.text("SOUND_WOUNDED5")?,
                ],
                eff_final_hit: row.text("EFF_FINAL_HIT")?,
                act_type: row.integer("ACTTYPE")?,
                count_for_stats: row.integer("COUNT")? != 0,
                immunities: MonsterImmunities {
                    bondage: row.float("EASB_BONDAGE_IMMUNITY")?,
                    seal: row.float("EASB_SEAL_IMMUNITY")?,
                    forbidden: row.float("EASB_FORBIDEN_IMMUNITY")?,
                    sleep: row.float("EASB_SLEEP_IMMUNITY")?,
                    mad: row.float("EASB_MAD_IMMUNITY")?,
                    disorder: row.float("EASB_DISORDER_IMMUNITY")?,
                    water: row.float("EASA_WATER_IMMUNITY")?,
                    fire: row.float("EASA_FIRE_IMMUNITY")?,
                    thunder: row.float("EASA_THUNDER_IMMUNITY")?,
                    air: row.float("EASA_AIR_IMMUNITY")?,
                    earth: row.float("EASA_EARTH_IMMUNITY")?,
                    siphon: row.float("ESI_SIPHON")?,
                    mortal: row.float("ESI_MORTAL")?,
                },
            };
            ensure!(
                self.monsters.insert(id, monster).is_none(),
                "duplicate PAL4 monster {id}"
            );
        }
        Ok(())
    }

    fn load_role_wounded_sounds(&mut self, db: &Database) -> Result<()> {
        let Some(table) = db.tables.iter().find(|t| t.name == "Role") else {
            return Ok(());
        };
        for values in &table.rows {
            let row = Row { table, values };
            let role_id = row.integer("ROLE_ID")?;
            let sounds = [
                row.text("SOUND_WOUNDED1")?,
                row.text("SOUND_WOUNDED2")?,
                row.text("SOUND_WOUNDED3")?,
            ];
            self.role_wounded_sounds.insert(role_id, sounds);
        }
        Ok(())
    }

    /// Returns the combatant's `SOUND_WOUNDED{index+1}` filename.
    ///
    /// Native `cbMonster::vtable[0x1c8]` (`0x530d70`) and `cbRole::vtable[0x1c8]` (`0x537cb0`)
    /// map:
    /// - `arg == 0` (hurt reaction `z04` at `0x56aaf1`) -> `SOUND_WOUNDED1` (`index = 0`, `+0x428`/`+0x4b8`)
    /// - `arg == 1` (physical attack impact at `0x556f57`) -> `SOUND_WOUNDED3` (`index = 2`, `+0x448`/`+0x4d8`)
    pub fn combatant_wounded_sound(
        &self,
        role_id: Option<i32>,
        monster_id: Option<i32>,
        index: usize,
    ) -> Option<&str> {
        if let Some(mid) = monster_id {
            if let Some(def) = self.monsters.get(&mid) {
                if let Some(s) = def.wounded_sounds.get(index) {
                    let trimmed = s.trim();
                    if !trimmed.is_empty() {
                        return Some(trimmed);
                    }
                }
            }
        }
        if let Some(rid) = role_id {
            if let Some(sounds) = self.role_wounded_sounds.get(&rid) {
                if let Some(s) = sounds.get(index) {
                    let trimmed = s.trim();
                    if !trimmed.is_empty() {
                        return Some(trimmed);
                    }
                }
            }
        }
        None
    }

    fn load_magic_meta(&mut self, db: &Database) -> Result<()> {
        let Some(table) = db.tables.iter().find(|t| t.name == "Magic") else {
            return Ok(());
        };
        for values in &table.rows {
            let row = Row { table, values };
            let id = row.integer("ID")?;
            let meta = CombatMagicMeta {
                id,
                act_type: row.integer("ACTTYPE")?,
                hit_extra: row.float("HIT_EXTRA")?,
                animation: row.text("ANIMATION")?,
                effect: row.text("EFFECT")?,
                target_ef: row.text("TARGET_EF")?,
                target_bind: row.text("TARGET_BIND")?,
            };
            self.magic_meta.insert(id, meta);
        }
        Ok(())
    }

    fn load_stunt_meta(&mut self, db: &Database) -> Result<()> {
        let Some(table) = db.tables.iter().find(|t| t.name == "Stunt") else {
            return Ok(());
        };
        for values in &table.rows {
            let row = Row { table, values };
            let id = row.integer("ID")?;
            let meta = CombatStuntMeta {
                id,
                attached_skill: row.integer("ATTACHED_SKILL")?,
                consumed_items: [
                    (row.integer("SCP_ID_1")?, row.integer("SCP_ID_1_NUMBER")?),
                    (row.integer("SCP_ID_2")?, row.integer("SCP_ID_2_NUMBER")?),
                    (row.integer("SCP_ID_3")?, row.integer("SCP_ID_3_NUMBER")?),
                    (row.integer("SCP_ID_4")?, row.integer("SCP_ID_4_NUMBER")?),
                    (row.integer("SCP_ID_5")?, row.integer("SCP_ID_5_NUMBER")?),
                ],
                consumed_money: row.integer("CONSUMED_MONEY")?,
                need_prop_id: row.integer("NEED_PROP_ID")?,
                skill_depended: row.integer("SKILL_DEPENDED")?,
                act_type: row.integer("ACTTYPE")?,
                hit_extra: row.float("HIT_EXTRA")?,
                animation: row.text("ANIMATION")?,
                effect: row.text("EFFECT")?,
                target_ef: row.text("TARGET_EF")?,
                target_bind: row.text("TARGET_BIND")?,
                model: row.text("MODEL")?,
            };
            self.stunt_meta.insert(id, meta);
        }
        Ok(())
    }

    fn load_skill_vfx(&mut self, db: &Database) -> Result<()> {
        let Some(table) = db.tables.iter().find(|t| t.name == "Skill") else {
            return Ok(());
        };
        for values in &table.rows {
            let row = Row { table, values };
            let id = row.integer("ID")?;
            let vfx = CombatSkillVfx {
                id,
                ef: row.text("EF")?,
                bind: row.text("BIND")?,
                ef1: row.text("EF1")?,
                bind1: row.text("BIND1")?,
            };
            self.skill_vfx.insert(id, vfx);
        }
        Ok(())
    }

    fn load_ai_configs(&mut self, db: &Database) -> Result<()> {
        let Some(table) = db.tables.iter().find(|t| t.name == "AiConfig") else {
            return Ok(());
        };
        for values in &table.rows {
            let row = Row { table, values };
            let ai_type = row.integer("AI_TYPE")?;
            let cfg = AiConfigDefinition {
                ai_type,
                self_in_danger: row.float("ACA_SELF_IN_DANGER")?,
                min_self_hp: row.float("ACA_MIN_SELF_HP")?,
                max_self_hp: row.float("ACA_MAX_SELF_HP")?,
                mate_in_danger: row.float("ACA_MATE_IN_DANGER")?,
                mate_dead: row.float("ACA_MATE_DEAD")?,
                min_mate_hp: row.float("ACA_MIN_MATE_HP")?,
                max_mate_hp: row.float("ACA_MAX_MATE_HP")?,
                enemy_dead: row.float("ACA_ENEMY_DEAD")?,
                enemy_in_danger: row.float("ACA_ENEMY_IN_DANGER")?,
                min_enemy_hp: row.float("ACA_MIN_ENEMY_HP")?,
                max_enemy_hp: row.float("ACA_MAX_ENEMY_HP")?,
                bout_count: row.float("ACA_BOUT_COUNT")?,
                bout_times: row.float("ACA_BOUT_TIMES")?,
            };
            self.ai_configs.insert(ai_type, cfg);
        }
        Ok(())
    }

    fn load_ai_properties(&mut self, db: &Database) -> Result<()> {
        let Some(table) = db.tables.iter().find(|t| t.name == "AiProperty") else {
            return Ok(());
        };
        for values in &table.rows {
            let row = Row { table, values };
            let ai_type = row.integer("AI_TYPE")?;
            let team_state = row.integer("TEAM_STATE")?;
            let enemy_state = row.integer("ENEMY_STATE")?;
            let prop = AiPropertyDefinition {
                id: row.integer("ID")?,
                ai_type,
                team_state,
                enemy_state,
                cure_rate: row.float("APA_CURE_RATE")?,
                special_atk_rate: row.float("APA_SPECIAL_ATK_RATE")?,
                other_rate: row.float("APA_OTHER_RATE")?,
                normal_atk_rate: row.float("APA_NORMAL_ATK_RATE")?,
                flee_rate: row.float("APA_FLEE_RATE")?,
                assign_skill: row.float("APA_ASSIGN_SKILL")?,
                skill_rate: row.float("APA_SKILL_RATE")?,
                summon_rate: row.float("APA_SUMMON_RATE")?,
                revive_rate: row.float("APA_REVIVE_RATE")?,
                assign_target: row.float("APA_ASSIGN_TARGET")?,
                for_assign_target: row.float("APA_FOR_ASSIGN_TARGET")?,
                for_the_dangerous: row.float("APA_FOR_THE_DANGEROUS")?,
                for_random: row.float("APA_FOR_RANDOM")?,
            };
            self.ai_properties
                .insert((ai_type, team_state, enemy_state), prop);
        }
        Ok(())
    }

    fn load_translations(&mut self, db: &Database) -> Result<()> {
        let Some(table) = db.tables.iter().find(|t| t.name == "CombatTranslation") else {
            return Ok(());
        };
        for values in &table.rows {
            let row = Row { table, values };
            self.translations
                .insert(row.text("English")?, row.text("Translation")?);
        }
        Ok(())
    }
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
            Value::Float(value) if value.is_finite() => Ok(*value),
            Value::Integer(value) => Ok(*value as f32),
            _ => bail!("{}.{} is not a finite float", self.table.name, name),
        }
    }

    fn text(&self, name: &str) -> Result<String> {
        match self.value(name)? {
            Value::Text(value) => Ok(value.clone()),
            _ => bail!("{}.{} is not text", self.table.name, name),
        }
    }

    fn stats(&self) -> Result<CharacterStats> {
        let mut stats = CharacterStats::default();
        for (column, value) in self.table.columns.iter().zip(self.values.iter()) {
            if !column.name.starts_with("CA_") && !column.name.starts_with("EFE_") {
                continue;
            }
            if matches!(
                column.name.as_str(),
                "CA_EXPERIENCE"
                    | "CA_LEVEL"
                    | "CA_LOSABLE_PROPERTY"
                    | "CA_THE_LOSABLE_NUMBER"
                    | "CA_LOSABLE_MONEY"
                    | "CA_RAGE"
            ) {
                continue;
            }
            match value {
                Value::Integer(integer) => {
                    stats.integers.insert(column.name.clone(), *integer);
                }
                Value::Float(rate) if rate.is_finite() => {
                    stats.rates.insert(column.name.clone(), *rate);
                }
                _ => bail!(
                    "unsupported PAL4 combat stat {}.{}",
                    self.table.name,
                    column.name
                ),
            }
        }
        Ok(stats)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn default_formula_config_matches_shipped_values() {
        let cfg = CombatFormulaConfig::default();
        assert!((cfg.phys_atk_scale() - 1.0).abs() < 1e-6);
        assert!((cfg.magic_atk_scale() - 1.6).abs() < 1e-6);
        assert!((cfg.atb_base_ms() - 4500.0).abs() < 1e-6);
        assert!((cfg.atb_speed_scale() - 4.0).abs() < 1e-6);
        assert!((cfg.joint_atk_rate() - 0.25).abs() < 1e-6);
        assert!((cfg.joint_atk_atb_threshold() - 0.75).abs() < 1e-6);
        assert!((cfg.reserve_exp_mult() - 0.9).abs() < 1e-6);
    }

    #[test]
    fn field_arena_probes_neighbor_alpha_before_defaulting_to_zero() {
        let mut catalog = CombatCatalog::default();
        for (floor, scene) in [(0, "default"), (20, "upper")] {
            catalog
                .combat_scenes
                .insert(("M17".into(), floor), scene.into());
        }
        assert_eq!(catalog.resolve_combat_scene("m17", 51), Some("upper"));
        assert_eq!(catalog.resolve_combat_scene("M17", 50), Some("upper"));
        assert_eq!(catalog.resolve_combat_scene("M17", 54), Some("upper"));
        assert_eq!(catalog.resolve_combat_scene("M17", 55), Some("default"));
        catalog
            .combat_scenes
            .insert(("M17".into(), 19), "lower".into());
        assert_eq!(catalog.resolve_combat_scene("M17", 50), Some("lower"));
        assert_eq!(catalog.resolve_combat_scene("missing", 51), None);
    }

    #[test]
    fn loads_real_pal4_combat_catalog_when_present() {
        let home = std::env::var("HOME").unwrap_or_default();
        let root = std::env::var_os("PAL4_ASSET_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(home).join("data").join("PAL4"));
        let cpk_path = root.join("gamedata").join("database.cpk");
        if !cpk_path.is_file() {
            return;
        }
        let cpk = packfs::cpk::CpkFs::new(&cpk_path).expect("open database.cpk");
        let vfs = MiniFs::new(false).mount("/gamedata/database", cpk);
        let catalog = CombatCatalog::load(&vfs).expect("load CombatCatalog");

        assert_eq!(catalog.monsters.len(), 126);
        assert_eq!(catalog.magic_meta.len(), 143);
        assert_eq!(catalog.stunt_meta.len(), 218);
        assert_eq!(catalog.skill_vfx.len(), 700);
        assert!(
            !catalog.property_vfx.is_empty(),
            "expected Property VFX entries from Pal4db.db"
        );
        assert_eq!(catalog.ai_configs.len(), 31);
        assert_eq!(catalog.ai_properties.len(), 992);
        assert_eq!(catalog.drop_properties.len(), 6);
        for tier in 1..=6 {
            assert!(
                !catalog
                    .prize_properties
                    .get(&tier)
                    .map(Vec::is_empty)
                    .unwrap_or(true),
                "expected non-empty Property.PRIZE_LEVEL tier {tier}"
            );
        }
        assert_eq!(catalog.combat_scenes.len(), 58);
        assert_eq!(catalog.translations.len(), 229);

        assert_eq!(catalog.prize.threshold_s, 230);
        assert_eq!(catalog.prize.threshold_1, 180);
        assert_eq!(catalog.prize.threshold_2, 130);
        assert_eq!(catalog.prize.threshold_3, 80);

        let m2500 = catalog.monsters.get(&2500).expect("monster 2500");
        assert_eq!(m2500.name, "翼手");
        assert_eq!(m2500.level, 2);
        assert_eq!(catalog.role_wounded_sounds.len(), 4);
        assert_eq!(
            catalog.combatant_wounded_sound(Some(1001), None, 0),
            Some("WF003.wav")
        );
        assert_eq!(
            catalog.combatant_wounded_sound(Some(1001), None, 1),
            Some("WF011.wav")
        );
        assert_eq!(
            catalog.combatant_wounded_sound(Some(1003), None, 0),
            Some("WF005.wav")
        );
        assert_eq!(catalog.combatant_wounded_sound(Some(1003), None, 2), None);
        assert_eq!(
            catalog.combatant_wounded_sound(None, Some(2500), 0),
            Some(m2500.wounded_sounds[0].as_str())
        );
        assert_eq!(catalog.resolve_combat_scene("M01", 0), Some("M01"));
        assert_eq!(catalog.resolve_combat_scene("M17", 50), Some("M17B"));
        assert_eq!(catalog.resolve_combat_scene("M17", 77), Some("M17C"));
        assert_eq!(catalog.resolve_combat_scene("M17", 102), Some("M17D"));
        assert!(!catalog.translate("EASI_NONE").is_empty());
    }
}
