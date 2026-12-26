use std::collections::BTreeMap;

use crate::openpal4::gameplay::CharacterStats;
use crate::openpal4::states::persistent_state::PLAYER_COUNT;

use super::catalog::{MonsterDefinition, MonsterImmunities, PrizeCategory};
use super::formulas::DamageActorView;

pub type CombatantId = u32;

pub(super) const ADDITIONAL_ATTACK_KEYS: [&str; 6] = [
    "CA_ATTACK_PHYSICAL_ADDITIONAL",
    "CA_ATTACK_WATER_ADDITIONAL",
    "CA_ATTACK_FIRE_ADDITIONAL",
    "CA_ATTACK_THUNDER_ADDITIONAL",
    "CA_ATTACK_AIR_ADDITIONAL",
    "CA_ATTACK_EARTH_ADDITIONAL",
];
pub(super) const REFLECT_KEYS: [&str; 6] = [
    "CA_ATTACK_PHYSICAL_REACT",
    "CA_ATTACK_WATER_REACT",
    "CA_ATTACK_FIRE_REACT",
    "CA_ATTACK_THUNDER_REACT",
    "CA_ATTACK_AIR_REACT",
    "CA_ATTACK_EARTH_REACT",
];
pub(super) const PAY_FOR_SPARE_KEY: &str = "EAST_47";

fn physical_reflect_bonus(pay_for_spare: i32) -> f32 {
    match pay_for_spare {
        3 => 0.05,
        4 => 0.10,
        5 => 0.20,
        _ => 0.0,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CombatSide {
    Player,
    Enemy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BattleOutcome {
    Ongoing,
    Victory,
    Defeat,
    Fled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BattlePhase {
    AtbRunning,
    AwaitingPlayerCommand(CombatantId),
    Ended(BattleOutcome),
}

/// Canonical PAL4 combat status effects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StatusKind {
    Bound,          // 定: cannot act or advance ATB
    Seal,           // 封: cannot cast magic
    Forbidden,      // 禁: cannot use stunts
    Sleep,          // 眠: cannot act, wakes on physical hit
    Mad,            // 狂: forced basic attack on random enemy
    Disorder,       // 乱: forced basic attack on random combatant
    WaterPoison,    // 水毒
    FirePoison,     // 火毒
    ThunderPoison,  // 雷毒
    AirPoison,      // 风毒
    EarthPoison,    // 土毒
    ImmunePhysical, // 壁: immune to physical damage
    ImmuneMagic,    // 界: immune to magic damage
    ReflectMagic, // 镜 (`Dec3`, `0x847288`): reflects Basic Attack (`+0x24`) & Stunt (`+0x2c`) damage back to attacker
    Conceal,      // 隐: untargetable (`Spec4` `0x847ee8` canBeTargeted -> false)
    MagicAbsorb,  // 宁: 9116 magic damage heals HP instead (`Spec5` `0x8476a8`)
    ImmunePoison, // 辟: blocks 0x27 elemental poisons (`Spec6` `0x847d88`)
    StatMod,
}

impl StatusKind {
    pub fn is_poison(self) -> bool {
        matches!(
            self,
            Self::WaterPoison
                | Self::FirePoison
                | Self::ThunderPoison
                | Self::AirPoison
                | Self::EarthPoison
        )
    }
}

#[derive(Debug, Clone)]
pub struct StatOp {
    pub(super) key: &'static str,
    pub(super) amount: f32,
    pub(super) mode: StatOpMode,
}

impl StatOp {
    fn write_value(&self, current: f32, before: f32, source: f32) -> f32 {
        match self.mode {
            StatOpMode::Add => current + self.amount,
            StatOpMode::EffectiveRatio => current + before * self.amount,
            StatOpMode::Set => self.amount,
            StatOpMode::SourceRatio => current + source * self.amount,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) enum StatOpMode {
    Add,
    EffectiveRatio,
    Set,
    SourceRatio,
}

#[derive(Debug, Clone)]
pub struct ActiveStatus {
    pub skill_id: i32,
    pub status_id: i32,
    pub mutex_id: i32,
    pub kind: StatusKind,
    /// Remaining turns; `< 0` means permanent / passive for the entire battle.
    pub remaining_turns: i32,
    /// Optional stat modifiers applied while active.
    pub stat_deltas: BTreeMap<String, f32>,
    /// Ordered operands of a deterministic phase-one stat callback.
    pub stat_ops: [Option<StatOp>; 2],
    pub phys_atk_mult: f32,
    pub magic_atk_mult: f32,
    /// Per-turn HP delta (negative = poison/DoT, positive = HoT).
    pub periodic_hp_delta: i32,
    pub periodic_hp_ratio: f32,
}

impl Default for ActiveStatus {
    fn default() -> Self {
        Self {
            skill_id: 0,
            status_id: 0,
            mutex_id: 0,
            kind: StatusKind::StatMod,
            remaining_turns: 1,
            stat_deltas: BTreeMap::new(),
            stat_ops: [None, None],
            phys_atk_mult: 1.0,
            magic_atk_mult: 1.0,
            periodic_hp_delta: 0,
            periodic_hp_ratio: 0.0,
        }
    }
}

impl ActiveStatus {
    pub(super) fn modifies_resource_limits(&self) -> bool {
        self.stat_deltas.contains_key("CA_MAX_HP")
            || self.stat_deltas.contains_key("CA_MAX_MP")
            || self
                .stat_ops
                .iter()
                .flatten()
                .any(|op| matches!(op.key, "CA_MAX_HP" | "CA_MAX_MP"))
    }
}

#[derive(Debug, Clone)]
pub struct CombatantStats {
    pub level: i32,
    pub max_hp: i32,
    pub max_mp: i32,
    /// Unequipped source caps for native mode-3 maximum modifiers on party roles.
    pub source_maxima: Option<[i32; 2]>,
    /// `CA_ADDITIONAL_RAGE`: attacker's own rage gain per basic-attack hit (`cbActor::vtable[+0x1b0]`).
    pub additional_rage: i32,
    pub physical: i32,
    pub toughness: i32,
    pub speed: i32,
    pub lucky: i32,
    pub will: i32,
    pub efe: [i32; 5],
    pub add_phys: i32,
    pub add_elem: [i32; 5],
    pub extract: [f32; 6],
    pub react: [f32; 6],
    pub additional_critical: f32,
    pub fend_off: f32,
    pub additional_hitting: f32,
    pub counterpunch_rate: f32,
    pub pay_for_spare: f32,
    /// `floatAttr[0]` (`actor + 0x248`, modified by skill fn `9112` `0x0057f680`).
    pub magic_atk_mult: f32,
    /// `floatAttr[1]` (`actor + 0x24c`, modified by skill fn `9113` `0x0057f6a0`).
    pub phys_atk_mult: f32,
    pub race: i32,
    pub immunities: MonsterImmunities,
}

impl Default for CombatantStats {
    fn default() -> Self {
        Self {
            level: 1,
            max_hp: 100,
            max_mp: 50,
            source_maxima: None,
            additional_rage: 5,
            physical: 20,
            toughness: 10,
            speed: 50,
            lucky: 10,
            will: 20,
            efe: [0; 5],
            add_phys: 0,
            add_elem: [0; 5],
            extract: [0.0; 6],
            react: [0.0; 6],
            additional_critical: 0.0,
            fend_off: 0.0,
            additional_hitting: 0.0,
            counterpunch_rate: 0.0,
            pay_for_spare: 0.0,
            magic_atk_mult: 1.0,
            phys_atk_mult: 1.0,
            race: 0,
            immunities: MonsterImmunities::default(),
        }
    }
}

impl CombatantStats {
    pub fn from_character_stats(
        stats: &CharacterStats,
        level: i32,
        race: i32,
        immunities: MonsterImmunities,
    ) -> Self {
        let rate = |k: &str| stats.rates.get(k).copied().unwrap_or(0.0);
        Self {
            level: level.max(1),
            max_hp: stats.integer("CA_MAX_HP").max(1),
            max_mp: stats.integer("CA_MAX_MP").max(0),
            source_maxima: None,
            additional_rage: stats.integer("CA_ADDITIONAL_RAGE"),
            physical: stats.integer("CA_PHYSICAL"),
            toughness: stats.integer("CA_TOUGHNESS"),
            speed: stats.integer("CA_SPEED").max(1),
            lucky: stats.integer("CA_LUCKY"),
            will: stats.integer("CA_WILL"),
            efe: [
                stats.integer("EFE_WATER"),
                stats.integer("EFE_FIRE"),
                stats.integer("EFE_THUNDER"),
                stats.integer("EFE_AIR"),
                stats.integer("EFE_EARTH"),
            ],
            add_phys: stats.integer("CA_ATTACK_PHYSICAL_ADDITIONAL"),
            add_elem: [
                stats.integer("CA_ATTACK_WATER_ADDITIONAL"),
                stats.integer("CA_ATTACK_FIRE_ADDITIONAL"),
                stats.integer("CA_ATTACK_THUNDER_ADDITIONAL"),
                stats.integer("CA_ATTACK_AIR_ADDITIONAL"),
                stats.integer("CA_ATTACK_EARTH_ADDITIONAL"),
            ],
            extract: [
                rate("CA_ATTACK_PHYSICAL_EXTRACT"),
                rate("CA_ATTACK_WATER_EXTRACT"),
                rate("CA_ATTACK_FIRE_EXTRACT"),
                rate("CA_ATTACK_THUNDER_EXTRACT"),
                rate("CA_ATTACK_AIR_EXTRACT"),
                rate("CA_ATTACK_EARTH_EXTRACT"),
            ],
            react: [
                rate("CA_ATTACK_PHYSICAL_REACT"),
                rate("CA_ATTACK_WATER_REACT"),
                rate("CA_ATTACK_FIRE_REACT"),
                rate("CA_ATTACK_THUNDER_REACT"),
                rate("CA_ATTACK_AIR_REACT"),
                rate("CA_ATTACK_EARTH_REACT"),
            ],
            additional_critical: rate("CA_ADDITIONAL_CRITICAL"),
            fend_off: rate("CA_FEND_OFF"),
            additional_hitting: rate("CA_ADDITIONAL_HITTING"),
            counterpunch_rate: rate("CA_COUNTERPUNCH_RATE"),
            pay_for_spare: rate("CA_PAY_FOR_SPARE"),
            magic_atk_mult: 1.0,
            phys_atk_mult: 1.0,
            race,
            immunities,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HpState {
    Normal,
    Wounded,
    Critical,
    Defeated,
}

#[derive(Debug, Clone)]
pub struct Combatant {
    pub id: CombatantId,
    pub side: CombatSide,
    /// Active formation slot (`0..3` for player, `0..6` for enemy).
    pub slot: usize,
    /// `0..4` for player party members (`1001..1004`), `None` for monsters.
    pub role_slot: Option<usize>,
    pub monster_id: Option<i32>,
    pub name: String,
    pub model: String,
    pub is_boss: bool,
    pub ai_type: i32,
    pub stats: CombatantStats,
    pub hp: i32,
    pub mp: i32,
    pub rage: i32,
    pub atb_progress: f32,
    pub defending: bool,
    pub fled: bool,
    /// Number of actions this combatant has taken in the current battle (1-based on first action).
    pub action_count: i32,
    /// Extra follow-up basic attacks queued by `9110` (`连击`, `pal4_dump.exe` `0x0057f520`).
    pub pending_extra_attacks: u32,
    pub statuses: Vec<ActiveStatus>,
    pub magics: Vec<i32>,
    pub stunts: Vec<i32>,
    /// Equipped weapon/armor `EA_SKILL_ID` (forged/注灵 procs) and innate character skills.
    pub equip_skills: Vec<i32>,
    /// Equipped weapon `Equip.ID` (party members only) for 3D hand-bone attachment & ranged check.
    pub equipped_weapon: Option<i32>,
    /// `PHYSICAL_ATK_TARGET(T)` (`pal4_dump.exe` `vtable[+0x1a4]`): `0` = single target,
    /// `1` = AoE all alive on target side (`0x00556fad`, `0x00562ed1`).
    pub physical_atk_target: i32,
    /// `PHYSICAL_ATK_RANGE` (`pal4_dump.exe` `vtable[+0x1a8]`): `0` = melee (runs up to target,
    /// takes physical reflect damage at `0x00557204`/`0x00557354`), `1` = ranged (no dash, no reflect).
    pub physical_atk_range: i32,
    pub experience_reward: i32,
    /// `MA_ATK_ADDED_RAGE`: rage granted to the **target** on basic-attack hit (`0x0052b9c0`).
    /// `cbRole::vtable[+0x1ac]` (`0x00562120`) returns `0`; `cbMonster::vtable[+0x1ac]` (`0x00531b60`)
    /// returns `Monster.MA_ATK_ADDED_RAGE` (`3`).
    pub atk_added_rage: i32,
    pub stealable_item_id: i32,
    pub stealable_item_count: i32,
    pub stealable_money: i32,
    pub acted_count: u32,
    pub took_damage: bool,
}

impl Combatant {
    pub fn from_monster(
        id: CombatantId,
        slot: usize,
        def: &MonsterDefinition,
        initial_atb: f32,
    ) -> Self {
        let stats =
            CombatantStats::from_character_stats(&def.stats, def.level, def.race, def.immunities);
        let hp = stats.max_hp;
        let mp = stats.max_mp;
        let magics = def.magics.iter().copied().filter(|&m| m > 0).collect();
        Self {
            id,
            side: CombatSide::Enemy,
            slot,
            role_slot: None,
            monster_id: Some(def.id),
            name: def.name.clone(),
            model: def.model.clone(),
            is_boss: def.is_boss,
            ai_type: def.ai_type,
            stats,
            hp,
            mp,
            rage: def.initial_rage.clamp(0, 100),
            atb_progress: initial_atb,
            defending: false,
            fled: false,
            action_count: 0,
            pending_extra_attacks: 0,
            statuses: Vec::new(),
            magics,
            stunts: Vec::new(),
            equip_skills: Vec::new(),
            equipped_weapon: None,
            physical_atk_target: def.physical_atk_target,
            physical_atk_range: def.physical_atk_range,
            experience_reward: def.experience,
            atk_added_rage: def.atk_added_rage,
            stealable_item_id: def.stealable_item_id,
            stealable_item_count: def.stealable_item_count,
            stealable_money: def.stealable_money,
            acted_count: 0,
            took_damage: false,
        }
    }

    pub fn alive(&self) -> bool {
        self.hp > 0 && !self.fled
    }

    pub(super) fn hp_state(&self) -> HpState {
        if self.hp <= 0 {
            return HpState::Defeated;
        }
        // Native updateHpState (0x5845b0) rounds HP to f32, but not the ratio or max HP.
        let ratio = f64::from(self.hp as f32) / f64::from(self.effective_max_hp());
        if ratio <= f64::from(0.20_f32) {
            HpState::Critical
        } else if ratio <= f64::from(0.40_f32) {
            HpState::Wounded
        } else {
            HpState::Normal
        }
    }

    /// Whether this actor can be targeted (`Spec4` / `Conceal` `0x847ee8` overrides
    /// `canBeTargeted` at `0x56d000` to return `false`).
    pub fn is_targetable(&self) -> bool {
        self.alive() && !self.has_status(StatusKind::Conceal)
    }

    pub fn has_status(&self, kind: StatusKind) -> bool {
        self.statuses.iter().any(|s| s.kind == kind)
    }

    /// Whether this actor advances along `cbActionSequence` (`pal4_dump.exe` `0x00527c40`).
    /// `Bound` and `Sleep` actors still fill ATB and skip their turn on `takeAction` (`0x0052b658`)
    /// so their status durations tick down normally instead of soft-locking.
    pub fn can_fill_atb(&self) -> bool {
        self.alive()
    }

    /// Whether this actor cannot act when its turn arrives (`cbCombatActor::takeAction` `0x0052b658`).
    pub fn cannot_act(&self) -> bool {
        self.has_status(StatusKind::Bound) || self.has_status(StatusKind::Sleep)
    }

    /// Whether this actor is eligible as a Joint Attack (`合击`) partner (`pal4_dump.exe` `0x00557a40`):
    /// alive and abnormal status is None, Seal (2), or Forbidden (3) — excluding Bound/Sleep/Mad/Disorder.
    pub fn can_joint_attack_as_partner(&self) -> bool {
        self.alive()
            && !self.has_status(StatusKind::Bound)
            && !self.has_status(StatusKind::Sleep)
            && !self.has_status(StatusKind::Mad)
            && !self.has_status(StatusKind::Disorder)
    }

    /// `cbCombatActorState::canUseCommand` (`pal4_dump.exe` `0x0056cdc0` / `0x0056cdf0`):
    /// `Seal` (2) blocks Magic (`cmd 3`) & Item (`cmd 4`); `Forbidden` (3) blocks Stunt (`cmd 2`) & Item (`cmd 4`).
    pub fn can_use_magic(&self) -> bool {
        !self.has_status(StatusKind::Seal)
    }

    pub fn can_use_stunt(&self) -> bool {
        !self.has_status(StatusKind::Forbidden)
    }

    pub fn can_use_item(&self) -> bool {
        !self.has_status(StatusKind::Seal) && !self.has_status(StatusKind::Forbidden)
    }

    pub fn effective_speed(&self) -> i32 {
        self.effective_integer_stat("CA_SPEED", self.stats.speed)
            .max(1)
    }

    pub fn effective_physical(&self) -> i32 {
        let base = self
            .effective_integer_stat("CA_PHYSICAL", self.stats.physical)
            .max(0);
        // Original `pal4_dump.exe` (`0x0056ce30..0x0056ce50`, Mad decorator vtable `+0x94`):
        // Mad (`狂`) doubles `CA_PHYSICAL` (`add eax, eax`).
        if self.has_status(StatusKind::Mad) {
            base.saturating_mul(2)
        } else {
            base
        }
    }

    pub fn effective_toughness(&self) -> i32 {
        self.effective_integer_stat("CA_TOUGHNESS", self.stats.toughness)
            .max(0)
    }

    pub fn effective_will(&self) -> i32 {
        self.effective_integer_stat("CA_WILL", self.stats.will)
            .max(0)
    }

    pub fn effective_lucky(&self) -> i32 {
        self.effective_integer_stat("CA_LUCKY", self.stats.lucky)
            .max(0)
    }

    fn status_delta(&self, key: &str) -> f32 {
        self.statuses
            .iter()
            .filter_map(|s| s.stat_deltas.get(key))
            .sum()
    }

    pub fn effective_max_hp(&self) -> i32 {
        self.effective_integer_stat("CA_MAX_HP", self.stats.max_hp)
            .max(1)
    }

    pub fn effective_max_mp(&self) -> i32 {
        self.effective_integer_stat("CA_MAX_MP", self.stats.max_mp)
            .max(0)
    }

    fn effective_integer_stat(&self, key: &str, base: i32) -> i32 {
        let (source, initial) = match key {
            "CA_MAX_HP" | "CA_MAX_MP" => (
                self.stats
                    .source_maxima
                    .map_or(base, |caps| caps[usize::from(key == "CA_MAX_MP")]),
                base.saturating_add(self.status_delta(key).round() as i32),
            ),
            _ => (base, (base as f32 + self.status_delta(key)).round() as i32),
        };
        self.replay_stat_ops(
            key,
            source as f32,
            initial,
            |value| value as f32,
            |value| value as i32,
        )
    }

    fn effective_rate(&self, key: &str, base: f32) -> f32 {
        self.replay_stat_ops(
            key,
            base,
            base + self.status_delta(key),
            |value| value,
            |value| value,
        )
    }

    fn replay_stat_ops<T: Copy>(
        &self,
        key: &str,
        source: f32,
        mut current: T,
        read: impl Fn(T) -> f32,
        write: impl Fn(f32) -> T,
    ) -> T {
        for status in self.stat_rebuild_rows() {
            let before = read(current);
            for op in status.stat_ops.iter().flatten().filter(|op| op.key == key) {
                // Ratios take the row-entry value; each write rounds separately to its field type.
                current = write(op.write_value(read(current), before, source));
            }
        }
        current
    }

    fn stat_rebuild_rows(&self) -> impl Iterator<Item = &ActiveStatus> {
        // The native rebuild walks everlasting rows, then timed rows, preserving order within each.
        [true, false].into_iter().flat_map(|everlasting| {
            self.statuses
                .iter()
                .filter(move |s| (s.remaining_turns < 0) == everlasting)
        })
    }

    /// HP recovery multiplier (`cbActor::vtable[+0x28](2)`): defaults to `1.0`,
    /// overridden to `0.0` by WaterPoison (`9105` with `p[1] == 1`).
    pub fn heal_hp_mult(&self) -> f32 {
        self.statuses
            .iter()
            .rev()
            .find_map(|s| s.stat_deltas.get("HEAL_HP_MULT").copied())
            .unwrap_or(1.0)
    }

    /// MP recovery multiplier (`cbActor::vtable[+0x28](3)`): defaults to `1.0`,
    /// overridden to `0.0` by Wind/EarthPoison (`9105` with `p[1] == 3`).
    pub fn heal_mp_mult(&self) -> f32 {
        self.statuses
            .iter()
            .rev()
            .find_map(|s| s.stat_deltas.get("HEAL_MP_MULT").copied())
            .unwrap_or(1.0)
    }

    pub fn effective_additional_rage(&self) -> i32 {
        (self.stats.additional_rage + self.status_delta("CA_ADDITIONAL_RAGE").round() as i32).max(0)
    }

    pub fn effective_efe(&self) -> [i32; 5] {
        const KEYS: [&str; 5] = [
            "EFE_WATER",
            "EFE_FIRE",
            "EFE_THUNDER",
            "EFE_AIR",
            "EFE_EARTH",
        ];
        std::array::from_fn(|i| self.stats.efe[i] + self.status_delta(KEYS[i]).round() as i32)
    }

    pub fn effective_add_phys(&self) -> i32 {
        self.replay_attack_stats().0[0]
    }

    pub fn effective_ai_type(&self) -> i32 {
        // Original PAL4 state-decorator overrides (`pal4_dump.exe` `0x52ef30` -> `vtable[+0x70]`):
        // `Mad::getAiType` (`0x56ce20`) returns `0x62` (98), `Disorder::getAiType` (`0x56ce60`) returns `0x63` (99).
        if self.has_status(StatusKind::Mad) {
            return 98;
        }
        if self.has_status(StatusKind::Disorder) {
            return 99;
        }
        self.ai_type + self.status_delta("AI_TYPE").round() as i32
    }

    pub fn effective_additional_critical(&self) -> f32 {
        self.effective_rate("CA_ADDITIONAL_CRITICAL", self.stats.additional_critical)
    }

    pub fn effective_fend_off(&self) -> f32 {
        self.effective_rate("CA_FEND_OFF", self.stats.fend_off)
    }

    pub fn effective_additional_hitting(&self) -> f32 {
        self.effective_rate("CA_ADDITIONAL_HITTING", self.stats.additional_hitting)
    }

    pub fn effective_counterpunch_rate(&self) -> f32 {
        (self.stats.counterpunch_rate + self.status_delta("CA_COUNTERPUNCH_RATE")).max(0.0)
    }

    pub fn effective_add_elem(&self) -> [i32; 5] {
        let [_, elements @ ..] = self.replay_attack_stats().0;
        elements
    }

    pub fn effective_extract(&self) -> [f32; 6] {
        const KEYS: [&str; 6] = [
            "CA_ATTACK_PHYSICAL_EXTRACT",
            "CA_ATTACK_WATER_EXTRACT",
            "CA_ATTACK_FIRE_EXTRACT",
            "CA_ATTACK_THUNDER_EXTRACT",
            "CA_ATTACK_AIR_EXTRACT",
            "CA_ATTACK_EARTH_EXTRACT",
        ];
        std::array::from_fn(|i| self.effective_rate(KEYS[i], self.stats.extract[i]))
    }

    pub fn effective_react(&self) -> [f32; 6] {
        self.replay_attack_stats().1
    }

    pub(super) fn effective_pay_for_spare(&self) -> i32 {
        self.replay_attack_stats().2
    }

    fn replay_attack_stats(&self) -> ([i32; 6], [f32; 6], i32) {
        let base_additional = [
            self.stats.add_phys,
            self.stats.add_elem[0],
            self.stats.add_elem[1],
            self.stats.add_elem[2],
            self.stats.add_elem[3],
            self.stats.add_elem[4],
        ];
        let mut additional = std::array::from_fn(|i| {
            base_additional[i] + self.status_delta(ADDITIONAL_ATTACK_KEYS[i]).round() as i32
        });
        let mut reflect =
            std::array::from_fn(|i| self.stats.react[i] + self.status_delta(REFLECT_KEYS[i]));
        let mut pay_for_spare = self.stats.pay_for_spare as i32;
        // Rebuild starts with a fresh base decorator, even if the raw category value is nonzero.
        let mut bonus = 0.0;
        for row in self.stat_rebuild_rows() {
            let before_additional = additional;
            let before_reflect = reflect;
            if let Some(&legacy_value) = row.stat_deltas.get(PAY_FOR_SPARE_KEY) {
                pay_for_spare = legacy_value as i32;
                bonus = physical_reflect_bonus(pay_for_spare);
            }
            for op in row.stat_ops.iter().flatten() {
                if op.key == PAY_FOR_SPARE_KEY {
                    let requested = op.amount as i32;
                    if (0..=5).contains(&requested) {
                        pay_for_spare = requested;
                    }
                    bonus = physical_reflect_bonus(pay_for_spare);
                } else if let Some(lane) =
                    ADDITIONAL_ATTACK_KEYS.iter().position(|&key| key == op.key)
                {
                    additional[lane] = op.write_value(
                        additional[lane] as f32,
                        before_additional[lane] as f32,
                        base_additional[lane] as f32,
                    ) as i32;
                } else if let Some(lane) = REFLECT_KEYS.iter().position(|&key| key == op.key) {
                    // 9100 rounds the decorated getter before adding the delta, unlike the direct add helper.
                    let decorated = reflect[lane] + if lane == 0 { bonus } else { 0.0 };
                    let requested =
                        op.write_value(decorated, before_reflect[lane], self.stats.react[lane]);
                    // The battle setter compares against the live integer attack lane, not Reflect.
                    if requested != additional[lane] as f32 {
                        reflect[lane] = requested;
                    }
                }
            }
        }
        reflect[0] += bonus;
        (additional, reflect.map(|rate| rate.max(0.0)), pay_for_spare)
    }

    pub fn race_atk_mult_against(&self, target_race: i32) -> f32 {
        if !(0..=6).contains(&target_race) {
            return 1.0;
        }
        let key = format!("RACE_ATK_MULT_{target_race}");
        (1.0 + self.status_delta(&key)).max(0.0)
    }

    pub fn phys_atk_mult(&self) -> f32 {
        (self.stats.phys_atk_mult
            * self
                .statuses
                .iter()
                .fold(1.0_f32, |acc, s| acc * s.phys_atk_mult))
        .max(0.0)
    }

    pub fn magic_atk_mult(&self) -> f32 {
        (self.stats.magic_atk_mult
            * self
                .statuses
                .iter()
                .fold(1.0_f32, |acc, s| acc * s.magic_atk_mult))
        .max(0.0)
    }

    pub fn damage_view(&self, race_atk_mult: f32) -> DamageActorView {
        let ([add_phys, add_elem @ ..], react, _) = self.replay_attack_stats();
        DamageActorView {
            physical: self.effective_physical(),
            toughness: self.effective_toughness(),
            will: self.effective_will(),
            efe: self.effective_efe(),
            add_phys,
            add_elem,
            extract: self.effective_extract(),
            react,
            phys_atk_mult: self.phys_atk_mult(),
            magic_atk_mult: self.magic_atk_mult(),
            race_atk_mult,
            defending: self.defending,
        }
    }

    pub fn add_rage(&mut self, delta: i32) {
        self.rage = (self.rage + delta).clamp(0, 100);
    }

    /// Whether the combatant currently holds `EAST_F == 1` (stat code `44`, e.g. Skill `7432`
    /// auto-revive / 续命, `pal4_dump.exe` `0x584560` -> `cbActor::vtable[+0xb0]() == 1`).
    pub fn has_auto_revive(&self) -> bool {
        self.statuses
            .iter()
            .rev()
            .find_map(|s| s.stat_deltas.get("EAST_44").copied())
            .is_some_and(|v| v.round() as i32 == 1)
    }

    pub fn apply_hp_delta(&mut self, delta: i32) -> i32 {
        let before = self.hp;
        // Original `pal4_dump.exe` five-element poison decorators on `setAttr(7)` (HP):
        // - `AirPoison` (`0x0056b2a0`, case 12): HP heal (`new > old`) reverses into equal damage (`2*old - new`).
        // - `EarthPoison` (`0x0056b2f0`, case 13): HP heal is scaled by `0.7` (`old - ftol(-0.7 * delta)`).
        let eff_delta = if delta > 0 && before > 0 {
            if self.has_status(StatusKind::AirPoison) {
                -delta
            } else if self.has_status(StatusKind::EarthPoison) {
                (delta as f32 * 0.7) as i32
            } else {
                delta
            }
        } else {
            delta
        };
        let max_hp = self.effective_max_hp();
        self.hp = (self.hp + eff_delta).clamp(0, max_hp);
        if eff_delta < 0 && self.hp < before {
            self.took_damage = true;
        }
        // `cbActionSequence::onActionTakerDead` (`0x00527e30`) /
        // `cbActionSequence::onActionTakerAlive` (`0x00527da0`): reset ATB on death and revive.
        if before == 0 && self.hp > 0 {
            self.atb_progress = 0.0;
        }
        self.hp - before
    }

    pub(super) fn clamp_rebuilt_resources(&mut self) {
        // Native battle rebuilds restore raw resources, bypassing hit and poison decorators.
        self.hp = self.hp.clamp(0, self.effective_max_hp());
        self.mp = self.mp.clamp(0, self.effective_max_mp());
        self.rage = self.rage.clamp(0, 100);
    }

    pub fn apply_mp_delta(&mut self, delta: i32) -> i32 {
        let before = self.mp;
        // Original `pal4_dump.exe` five-element poison decorators on `setAttr(9)` (MP):
        // - `WaterPoison` (`0x0056b140`, case 9): MP loss (`new < old`) is scaled by `1.3`.
        // - `EarthPoison` (`0x0056b2f0`, case 13): MP heal (`new > old`) is scaled by `0.7`.
        let eff_delta = if delta < 0 && self.has_status(StatusKind::WaterPoison) {
            (delta as f32 * 1.3) as i32
        } else if delta > 0 && self.has_status(StatusKind::EarthPoison) {
            (delta as f32 * 0.7) as i32
        } else {
            delta
        };
        let max_mp = self.effective_max_mp();
        self.mp = (self.mp + eff_delta).clamp(0, max_mp);
        self.mp - before
    }
}

/// Party member waiting in reserve (slot 4 in `battle_seq`), available for `Swap` (`换人`)
/// and reserve EXP (`cfg[30] = 0.9`).
#[derive(Debug, Clone)]
pub struct ReserveMember {
    pub id: CombatantId,
    pub last_active_slot: Option<usize>,
    pub action_count: i32,
    pub acted_count: u32,
    pub took_damage: bool,
    pub role_slot: usize,
    pub name: String,
    pub model: String,
    pub stats: CombatantStats,
    pub hp: i32,
    pub mp: i32,
    pub rage: i32,
    pub magics: Vec<i32>,
    pub stunts: Vec<i32>,
    pub equip_skills: Vec<i32>,
    pub equipped_weapon: Option<i32>,
    pub physical_atk_target: i32,
    pub physical_atk_range: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CombatTarget {
    Single(CombatantId),
    AllEnemies,
    AllAllies,
    SelfOnly,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CombatCommand {
    Attack {
        target: CombatantId,
    },
    Magic {
        magic_id: i32,
        target: CombatTarget,
    },
    Stunt {
        stunt_id: i32,
        target: CombatTarget,
    },
    Item {
        item_id: i32,
        target: CombatTarget,
    },
    Defend,
    Flee,
    Swap {
        reserve_role_slot: usize,
        /// Active party combatant to swap out (`None` defaults to the acting player).
        /// Per `pal4_dump.exe` `0x57b930`, any active slot 0..=2 (alive or dead) can be swapped out.
        out_actor: Option<CombatantId>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum EncounterAdvantage {
    #[default]
    Normal,
    /// Player contacted the field monster from behind (`偷袭`).
    PlayerSneak,
    /// Field monster ambushed the player from behind (`被偷袭`).
    EnemyAmbush,
}

/// One encounter roster entry, distinct from any other entry with the same monster ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncounterMonster {
    pub monster_id: i32,
    /// Preferred slot; values outside the active formation defer placement.
    pub preferred_slot: usize,
    /// Native `MonsterAbState`: 1 requests self-sourced skill 17020 at initialization.
    pub monster_ab_state: i32,
}

impl EncounterMonster {
    pub fn new(monster_id: i32, preferred_slot: usize) -> Self {
        Self {
            monster_id,
            preferred_slot,
            monster_ab_state: 0,
        }
    }
}

/// Encounter configuration populated by `giConfigCombat*` syscalls or world encounters.
#[derive(Debug, Clone)]
pub struct BattleConfig {
    pub combat_scene: String,
    pub bgm: Option<String>,
    pub camera: Option<String>,
    pub ground_camera: Option<String>,
    pub vip_monster_id: Option<i32>,
    pub auto_fight: bool,
    /// An explicit `giConfigCombatParam` bypasses the Automatic Battle option.
    pub force_manual_entry: bool,
    /// Adventure-rendered Automatic Battle, distinct from the in-battle controls.
    pub automatic_entry: bool,
    /// `giConfigCombatParam` (`pal4_dump.exe` `0x0057b5e0`): when `> 0`, once enemy
    /// `round_limit_monster_id` reaches `action_count == round_limit`, end battle with
    /// `round_limit_outcome` (`0 = Defeat`, `1 = Victory`, `2 = Fled`).
    pub round_limit: i32,
    pub round_limit_monster_id: i32,
    pub round_limit_outcome: i32,
    pub allow_flee: bool,
    pub quick_combat: bool,
    pub rng_seed: u64,
    /// Each role's favor toward its own slot, used when that role is being protected.
    pub favor: [i32; PLAYER_COUNT],
    pub advantage: EncounterAdvantage,
    /// Optional sequential monster waves for multi-group chain battles (`连战`).
    pub chain_waves: Vec<Vec<i32>>,
    /// Optional turn limit: surviving past `max_bouts` ends the battle in Victory.
    pub max_bouts: Option<u32>,
    /// Scripted forced-loss battles where Defeat advances the story instead of Game Over.
    pub allow_defeat_continue: bool,
    /// Skills temporarily forbidden per `(role_slot, skill_id)` via `giPlayerForbidenSkill`.
    pub forbidden_skills: std::collections::BTreeSet<(usize, i32)>,
    /// Optional mid-battle scripted dialogue/event triggers (start/turn/boss HP thresholds).
    pub mid_battle_triggers: Vec<MidBattleTrigger>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum MidBattleCondition {
    BattleStart,
    TurnReached(u32),
    BossHpBelowPercent(f32),
}

#[derive(Debug, Clone, PartialEq)]
pub struct MidBattleTrigger {
    pub condition: MidBattleCondition,
    pub speaker: String,
    pub text: String,
    pub fired: bool,
}

impl Default for BattleConfig {
    fn default() -> Self {
        Self {
            combat_scene: "M01".to_string(),
            bgm: None,
            camera: None,
            ground_camera: None,
            vip_monster_id: None,
            auto_fight: false,
            force_manual_entry: false,
            automatic_entry: false,
            round_limit: 0,
            round_limit_monster_id: 0,
            round_limit_outcome: 1,
            allow_flee: true,
            quick_combat: false,
            rng_seed: 0x5041_4C34_0001,
            favor: [0; PLAYER_COUNT],
            advantage: EncounterAdvantage::Normal,
            chain_waves: Vec::new(),
            max_bouts: None,
            allow_defeat_continue: false,
            forbidden_skills: std::collections::BTreeSet::new(),
            mid_battle_triggers: Vec::new(),
        }
    }
}

/// Tracks combat evaluation events for `CombatPrize` grade computation (`S/特/一/二/三/四`).
#[derive(Debug, Clone, Default)]
pub struct PrizeTracker {
    pub counts: BTreeMap<PrizeCategory, u32>,
}

impl PrizeTracker {
    pub fn record(&mut self, category: PrizeCategory) {
        self.record_n(category, 1);
    }

    pub fn record_n(&mut self, category: PrizeCategory, count: u32) {
        if count > 0 {
            *self.counts.entry(category).or_insert(0) += count;
        }
    }
}

/// An HP change or knockout caused by the following `AttackPerformed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhysicalImpact {
    Direct,
    Reflected,
}

/// Structured simulation event stream consumed by presentation, VFX, audio, UI, and tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CombatEvent {
    BattleStarted {
        scene: String,
        player_count: usize,
        enemy_count: usize,
    },
    WaveStarted {
        wave_index: usize,
        total_waves: usize,
        enemy_count: usize,
    },
    /// `pal4_dump.exe` (`0x57a510` -> `0x57a690`): an off-field reserve monster
    /// (`[m + 0x33c] == 0`) immediately entered the freed slot `0..5` of a dead/fled monster.
    ReserveEnemyEntered {
        replaced_id: CombatantId,
        spawned_id: CombatantId,
        slot: usize,
    },
    TurnReady {
        actor: CombatantId,
    },
    ActionRailReady {
        actor: CombatantId,
    },
    PhysicalStrikeStarted {
        attacker: CombatantId,
        target: CombatantId,
        protected: Option<CombatantId>,
        counter: bool,
    },
    AttackPerformed {
        attacker: CombatantId,
        target: CombatantId,
        protected_by: Option<CombatantId>,
        hit: bool,
        blocked: bool,
        crit: bool,
        damage: i32,
        reflect_damage: i32,
    },
    JointAttackTriggered {
        leader: CombatantId,
        partner: CombatantId,
        target: CombatantId,
        damage: i32,
    },
    CounterAttack {
        attacker: CombatantId,
        target: CombatantId,
        damage: i32,
        /// The next `event_count` events belong to this counter.
        event_count: usize,
    },
    MagicCast {
        caster: CombatantId,
        magic_id: i32,
        mp_cost: i32,
        target: CombatTarget,
        targets: Vec<CombatantId>,
    },
    MagicMissed {
        caster: CombatantId,
        target: CombatantId,
    },
    /// The next `event_count` events were caused by this cast target's impact.
    CastTargetImpact {
        target: CombatantId,
        event_count: usize,
    },
    StuntUsed {
        caster: CombatantId,
        stunt_id: i32,
        rage_cost: i32,
        target: CombatTarget,
        targets: Vec<CombatantId>,
    },
    ItemStarted {
        actor: CombatantId,
        item_id: i32,
        anchor: CombatantId,
    },
    ItemTargetImpact {
        actor: CombatantId,
        target: CombatantId,
        skill_id: i32,
    },
    /// Function 9132 plays this skill's EF1 on the target without retaining a handle.
    SkillTargetEffect {
        target: CombatantId,
        skill_id: i32,
    },
    /// Cross-side EFF14 registration after this target's item skill returns.
    ItemTargetEffect {
        actor: CombatantId,
        target: CombatantId,
    },
    ItemUsed {
        actor: CombatantId,
        item_id: i32,
    },
    HpChanged {
        target: CombatantId,
        delta: i32,
        new_hp: i32,
        attack_impact: Option<PhysicalImpact>,
    },
    MpChanged {
        target: CombatantId,
        delta: i32,
        new_mp: i32,
    },
    StatusApplied {
        target: CombatantId,
        skill_id: i32,
        kind: StatusKind,
        duration: i32,
    },
    StatusExpired {
        target: CombatantId,
        skill_id: i32,
        kind: StatusKind,
    },
    /// Native `ae_immunity_state_a` / `ae_immunity_state_b` (`pal4_dump.exe` `0x53f810`):
    /// target resisted physical/magic/status/mortal effect via immunity -> `zi0/mianyi`.
    ImmunityTriggered {
        target: CombatantId,
    },
    DefendStarted {
        actor: CombatantId,
    },
    FleeAttempt {
        actor: CombatantId,
        succeeded: bool,
    },
    ActorFled {
        actor: CombatantId,
    },
    MemberSwapped {
        slot: usize,
        out_role: usize,
        in_role: usize,
    },
    MonsterSummoned {
        caster: CombatantId,
        spawned_ids: Vec<CombatantId>,
    },
    StealResult {
        actor: CombatantId,
        target: CombatantId,
        item_id: Option<i32>,
        money: i32,
        succeeded: bool,
    },
    CombatantDefeated {
        id: CombatantId,
        by: Option<CombatantId>,
        attack_impact: Option<PhysicalImpact>,
    },
    MidBattleDialogue {
        speaker: String,
        text: String,
    },
    BattleEnded {
        outcome: BattleOutcome,
    },
}
