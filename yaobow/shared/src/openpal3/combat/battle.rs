use crate::openpal3::{
    completion::StealOutcome,
    loaders::stats::StatsData,
    states::{
        magic::MagicState,
        stats::{Attributes, Resources},
    },
};

use super::{
    CombatRng,
    ai::{
        AiError, EnemyAction, EnemyAiProfile, choose_noncasting_physical,
        choose_noncasting_physical_with_rest,
    },
    audio_playback::AudioCue,
    lifecycle::M19_FINAL_BOSS,
    loot::{StealPool, TheftReport},
    magic::{
        SpellError, SpellReport, SpellTargetReport, SpellTargets, enemy_spell_delta,
        player_spell_delta,
    },
    native_integer, physical_base_delta,
    poison::{PoisonState, PoisonTick, StatModifiers},
    resources::{CombatVitals, PartyResourceLosses, ResourceNotice},
    settlement::DeathCredit,
    sword::MagicSwordCharge,
    timeline::{ACTOR_SLOTS, InitiativeTimeline, Opening, READY_THRESHOLD},
};

/// Native per-party-actor AI strategy flags (`role+0x340..0x345`), configured
/// by `CBAIWindow` (`button[5]`, `0x10a`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PlayerAiStrategy {
    /// `role+0x340` (`attack`, `0xd6`).
    pub attack: bool,
    /// `role+0x341` (`magic`, `0xd9`).
    pub magic: bool,
    /// `role+0x342` (`skill`, `0xd8`).
    pub skill: bool,
    /// `role+0x343` (`item`, `0xd7`).
    pub item: bool,
    /// `role+0x344` (`!affirmative`, `0xda` — passive/conserve when true).
    pub negative: bool,
    /// `role+0x345` (`ai`, `0xdb` — master AI toggle).
    pub enabled: bool,
}

#[derive(Debug, Clone)]
pub struct PhysicalActor {
    pub role_id: Option<u32>,
    /// Native `0x4f0360`: boss flag used for single-enemy combined-action fallback targeting.
    pub is_boss: bool,
    /// Native `0x4ed595` (`[role + 0x59c]`): per-turn enemy escape chance percent (`0x4ecd10`).
    pub turn_escape_chance: i32,
    /// Native `0x4ecd90` (`[role + 0x597]`): set when enemy escaped on its own turn (no XP/money/drops).
    pub escaped: bool,
    pub(super) imbibed_nimbus: bool,
    /// Native `[role + 0x590]`: accepted turn count (used by `0x4ece88` enemy `7372` turn-3 Attack Up).
    pub accepted_turns: i32,
    pub death_credit: Option<DeathCredit>,
    pub experience_bonus_percent: f32,
    pub money_bonus_percent: f32,
    pub extra_drop: u32,
    pub level: i32,
    /// Native `0x4f7200` prerequisite 6 reads `+0x2c0`.
    pub experience: i32,
    /// Native `0x4f29c5` subtracts prerequisite 6 from `+0x2c4`, not `+0x2c0`.
    pub battle_experience: i32,
    pub attributes: Attributes,
    pub vitals: CombatVitals,
    pub normal_attack: u32,
    pub qi_gain: i32,
    pub hit_divisor: i32,
    pub weapon_subtype: u8,
    pub magic_sword: bool,
    pub magic_sword_charge: Option<MagicSwordCharge>,
    pub poison: PoisonState,
    pub stat_modifiers: StatModifiers,
    pub poison_immune: bool,
    pub unsupported_turn_effects: bool,
    pub reduced_pattern: bool,
    pub(super) attack_pattern: AttackPattern,
    /// Native `[role + 0x28a] || [role + 0x28b]` (`IsAttackColumn` / `IsAttackAll`):
    /// allows normal attacks to bypass back-row blocking in `CanAttackBackRole`
    /// (`PAL3 0x4f0220` / `PAL3A 0x4e1a03`).
    pub can_reach_back: bool,
    pub double_damage: bool,
    pub reflect: bool,
    pub physical_barrier: bool,
    pub magic_barrier: bool,
    /// Native turn timers (`+0x4c6`) for conditions 20 (`reflect`: 3 party / 5 enemy),
    /// 21 (`physical_barrier`: 4), and 22 (`magic_barrier`: 4).
    pub barrier_remaining: [i16; 3],
    /// Native turn timer (`+0x4c6`) for condition 23 (`hermit` / `invulnerable`: 5 turns).
    pub invulnerable_remaining: i16,
    dying_condition: bool,
    death_condition: bool,
    /// Native condition 15 (`conditions[14]`, `0x4f41f0`): seals magic (wheel + dispatch + AI).
    pub magic_sealed: bool,
    /// Native condition 16 (`conditions[15]`, `0x4f4212`): seals items (wheel + dispatch + AI).
    pub item_sealed: bool,
    /// Native condition 14 (`conditions[13]`, `0x4f41c6`): Hold/Fix (`定`, 4 turns, skips turn, cannot evade).
    pub cannot_evade: bool,
    /// Native turn timer (`+0x4c6`) for condition 14 (`cannot_evade` / Hold: 4 turns).
    pub hold_remaining: i16,
    /// Native condition 17 (`conditions[16]`, `0x4f4234`): Sleep (`眠`, 2..=8 turns, wakes on HP damage).
    pub sleep: bool,
    /// Native turn timer (`+0x4c6`) for condition 17 (`sleep`: `(rand() % 7) + 2` turns).
    pub sleep_remaining: i16,
    /// Native condition 18 (`conditions[17]`, `0x4f429b`): Chaos (`乱`, auto-attacks random alive non-self actor).
    pub chaos: bool,
    // Seal Magic, Seal Item, Chaos, Berserk (native IDs 15, 16, 18, 19).
    long_condition_remaining: [i16; 4],
    /// Native `0x4f26e5` / `0x4ecb9b` (`+0x56e`/`+0x56f`): skill `0x1132`
    /// multi-turn HP drain active flag and tick counter (`0..=4`).
    pub drain_active: bool,
    pub drain_ticks: u8,
    /// Native PAL3A `0x4f345a..0x4f35ad` (`actor + 0x3c5` / `+0x3d4..+0x3d8`):
    /// Wang Pengxu (`slot 2`, skill `4308` / `0x10d4` 朱仙变) beast-form state, remaining turns,
    /// and saved pre-transform HP / max HP / defense (`PAL3Aunpacked.exe` `0x4e457e..0x4e45be`,
    /// restored at `0x4e48e5..0x4e4922`).
    pub transformed: bool,
    pub transform_rounds_remaining: u8,
    pub(crate) transform_saved_hp: i32,
    pub(crate) transform_saved_max_hp: i32,
    transform_saved_defense: i32,
    pub counter: bool,
    pub critical_bonus_percent: f32,
    /// Native `0x4edf10` (`+0x29c`, `combat_percentages[3]`): throw-item hit bonus % (`0x4f98b0(1)`).
    pub throw_hit_bonus_percent: f32,
    /// Native `0x4edf10` (`+0x2a0/+0x2a4/+0x2a8`, `amounts[0..3]`): per-turn HP/Qi/MP % regen (`0x4ecc3f`).
    pub hp_regen_percent: f32,
    pub qi_regen_percent: f32,
    pub mp_regen_percent: f32,
    /// Native `0x4ee430` (`+0x2b4`, `use_kind == 22`): positive item amount bonus % (`0x4ef1c0`).
    pub item_heal_bonus_percent: f32,
    /// Native `0x4ee390` (`+0x2bc`, 5-piece set 80015/84018/83012/8153/8154): money absorbs HP damage (`0x4f2d2d`).
    pub money_shield_set: bool,
    pub unsupported_equipment: bool,
    /// Native `0x4f2560`: per-condition weapon on-hit proc chances for native
    /// state IDs `1..=23` (`weapon_condition_flags[i] && conditions[i] > 0`).
    pub weapon_on_hit_chances: [i16; 23],
    pub unsupported_weapon_on_hit: bool,
    pub steal_chance_percent: i32,
    pub steal_pool: StealPool,
    /// Native packed formation/element flags, not the GDB stat affinities.
    pub element_table: [u32; 5],
    pub formation: i32,
    pub favor: i32,
    pub ai: PlayerAiStrategy,
}

impl PhysicalActor {
    /// Native `0x4f8bb0` (`AddEnemy`): constructs a fresh summoned enemy clone
    /// at `target_slot` (`5..=10`) with full resources, reset status/timers,
    /// and formation position `target_slot - 4`.
    pub(super) fn clone_for_summon(&self, target_slot: usize) -> Self {
        let mut actor = Self::new(
            self.level,
            self.attributes,
            Resources {
                hp: self.attributes.hp,
                qi: self.attributes.qi,
                mp: self.attributes.mp,
            },
        );
        actor.role_id = self.role_id;
        actor.is_boss = self.is_boss;
        actor.turn_escape_chance = self.turn_escape_chance;
        actor.experience = self.experience;
        actor.normal_attack = self.normal_attack;
        actor.qi_gain = self.qi_gain;
        actor.poison_immune = self.poison_immune;
        actor.reduced_pattern = self.reduced_pattern;
        actor.attack_pattern = self.attack_pattern;
        actor.can_reach_back = self.can_reach_back;
        actor.element_table = self.element_table;
        actor.steal_pool = self.steal_pool;
        actor.formation = (target_slot as i32) - 4;
        actor
    }

    /// One-based native IDs; an unowned condition is not equivalent to inactive.
    pub(super) fn native_condition(&self, condition: i32) -> Option<bool> {
        Some(match condition {
            1..=5 => self.poison.active[(condition - 1) as usize],
            6..=13 => self.stat_modifiers.active[(condition - 6) as usize],
            14 => self.cannot_evade,
            15 => self.magic_sealed,
            16 => self.item_sealed,
            17 => self.sleep,
            18 => self.chaos,
            19 => self.double_damage,
            20 => self.reflect,
            21 => self.physical_barrier,
            22 => self.magic_barrier,
            23 => self.vitals.invulnerable,
            24 => self.dying_condition,
            25 => self.death_condition,
            26 => self.poison_immune,
            _ => return None,
        })
    }

    #[cfg(test)]
    pub(super) fn seed_terminal_conditions(&mut self, dying: bool, death: bool) {
        self.dying_condition = dying;
        self.death_condition = death;
    }

    pub fn effective_attack(&self) -> i32 {
        StatModifiers::adjust(
            self.attributes.attack,
            self.stat_modifiers.active[0],
            self.stat_modifiers.active[1],
        )
    }

    pub fn effective_defense(&self) -> i32 {
        StatModifiers::adjust(
            self.attributes.defense,
            self.stat_modifiers.active[2],
            self.stat_modifiers.active[3],
        )
    }

    pub fn effective_luck(&self) -> i32 {
        StatModifiers::adjust(
            self.attributes.luck,
            self.stat_modifiers.active[4],
            self.stat_modifiers.active[5],
        )
    }

    pub fn effective_speed(&self) -> i32 {
        StatModifiers::adjust(
            self.attributes.speed,
            self.stat_modifiers.active[6],
            self.stat_modifiers.active[7],
        )
    }

    /// Native `0x4f0760..0x4f07c8`: manual player command-wheel control is blocked while
    /// Hold (14), Sleep (17), Chaos (18), or Berserk (19) is active.
    pub fn can_manually_control(&self) -> bool {
        !self.cannot_evade && !self.sleep && !self.chaos && !self.double_damage
    }

    /// Native `0x513925`/`0x513938`/`0x513a7c`/`0x513a8b`: Hold (14) and Sleep (17) skip
    /// the actor's ready turn (resetting ATB after turn-boundary timers tick).
    pub fn skips_turn(&self) -> bool {
        self.cannot_evade || self.sleep
    }

    /// Native `0x4f3eaf..0x4f3ecf`: enabling any condition in `14..=23` first clears all
    /// mutually exclusive conditions in `14..=23`.
    fn clear_exclusive_conditions_14_to_23(&mut self) {
        self.cannot_evade = false;
        self.hold_remaining = 0;
        self.magic_sealed = false;
        self.item_sealed = false;
        self.sleep = false;
        self.sleep_remaining = 0;
        self.chaos = false;
        self.double_damage = false;
        self.long_condition_remaining = [0; 4];
        self.reflect = false;
        self.physical_barrier = false;
        self.magic_barrier = false;
        self.barrier_remaining = [0; 3];
        self.vitals.invulnerable = false;
        self.invulnerable_remaining = 0;
    }

    /// Native `0x4f41c6` (`conditions[13]`, state 14 = Hold/Fix):
    /// enabling clears mutually exclusive states `14..=23` and sets a 4-turn timer.
    pub fn set_hold_condition(&mut self, enabled: bool) -> bool {
        if self.vitals.invulnerable {
            return false;
        }
        let before = (self.cannot_evade, self.hold_remaining);
        if enabled {
            self.clear_exclusive_conditions_14_to_23();
            self.cannot_evade = true;
            self.hold_remaining = 4;
        } else {
            self.cannot_evade = false;
            self.hold_remaining = 0;
        }
        before != (self.cannot_evade, self.hold_remaining)
    }

    /// Native `0x4f4234` (`conditions[16]`, state 17 = Sleep):
    /// enabling clears mutually exclusive states `14..=23` and sets duration `(rand() % 7) + 2`.
    pub fn set_sleep_condition(&mut self, enabled: bool, duration: i16) -> bool {
        if self.vitals.invulnerable {
            return false;
        }
        let before = (self.sleep, self.sleep_remaining);
        if enabled {
            self.clear_exclusive_conditions_14_to_23();
            self.sleep = true;
            self.sleep_remaining = duration.max(1);
        } else {
            self.sleep = false;
            self.sleep_remaining = 0;
        }
        before != (self.sleep, self.sleep_remaining)
    }

    /// Native `0x4f429b` (`conditions[17]`, state 18 = Chaos):
    /// enabling clears mutually exclusive states `14..=23` and sets `chaos = true` (`0x7fff`).
    pub fn set_chaos_condition(&mut self, enabled: bool) -> bool {
        if self.vitals.invulnerable {
            return false;
        }
        let before = self.chaos;
        if enabled {
            self.clear_exclusive_conditions_14_to_23();
        }
        self.chaos = enabled;
        self.long_condition_remaining[2] = if enabled { i16::MAX } else { 0 };
        before != self.chaos
    }

    /// Native `0x4f42d5` (`conditions[18]`, state 19 = Berserk/Mad):
    /// enabling clears mutually exclusive states `14..=23` and sets `double_damage = true` (`0x7fff`).
    pub fn set_berserk_condition(&mut self, enabled: bool) -> bool {
        if self.vitals.invulnerable {
            return false;
        }
        let before = self.double_damage;
        if enabled {
            self.clear_exclusive_conditions_14_to_23();
        }
        self.double_damage = enabled;
        self.long_condition_remaining[3] = if enabled { i16::MAX } else { 0 };
        before != self.double_damage
    }

    /// Native `0x4f4300..0x4f4376` (`SetCondition` for conditions 20/21/22):
    /// `reflect` (20) lasts 3 turns on party (`slot < 5`) and 5 turns on enemies;
    /// `physical_barrier` (21) and `magic_barrier` (22) last 4 turns.
    pub fn set_barrier_condition(&mut self, slot: usize, index: usize, enabled: bool) -> bool {
        if index >= 3 || self.vitals.invulnerable {
            return false;
        }
        let duration = match index {
            0 => {
                if slot < 5 {
                    3
                } else {
                    5
                }
            }
            2 if slot == 2 && self.transformed => 5,
            _ => 4,
        };
        let before = match index {
            0 => (self.reflect, self.barrier_remaining[0]),
            1 => (self.physical_barrier, self.barrier_remaining[1]),
            _ => (self.magic_barrier, self.barrier_remaining[2]),
        };
        if enabled {
            self.clear_exclusive_conditions_14_to_23();
        }
        let flag = match index {
            0 => &mut self.reflect,
            1 => &mut self.physical_barrier,
            _ => &mut self.magic_barrier,
        };
        *flag = enabled;
        self.barrier_remaining[index] = if enabled { duration } else { 0 };
        before != (*flag, self.barrier_remaining[index])
    }

    /// Native `0x4f41f0` (`conditions[14]`, state 15 = Seal Magic):
    /// enabling clears mutually exclusive states `14..=23` and sets `magic_sealed = true`.
    pub fn set_magic_sealed_condition(&mut self, enabled: bool) -> bool {
        if self.vitals.invulnerable {
            return false;
        }
        let before = self.magic_sealed;
        if enabled {
            self.clear_exclusive_conditions_14_to_23();
        }
        self.magic_sealed = enabled;
        self.long_condition_remaining[0] = if enabled { i16::MAX } else { 0 };
        before != self.magic_sealed
    }

    /// Native `0x4f4212` (`conditions[15]`, state 16 = Seal Item):
    /// enabling clears mutually exclusive states `14..=23` and sets `item_sealed = true`.
    pub fn set_item_sealed_condition(&mut self, enabled: bool) -> bool {
        if self.vitals.invulnerable {
            return false;
        }
        let before = self.item_sealed;
        if enabled {
            self.clear_exclusive_conditions_14_to_23();
        }
        self.item_sealed = enabled;
        self.long_condition_remaining[1] = if enabled { i16::MAX } else { 0 };
        before != self.item_sealed
    }

    /// Native `0x4f446a` (`conditions[25]`, state 26 = Poison Immunity):
    /// blocked while invulnerable (`0x4f3e2b`), not mutually exclusive with `14..=23`.
    pub fn set_poison_immune_condition(&mut self, enabled: bool) -> bool {
        if self.vitals.invulnerable {
            return false;
        }
        let before = self.poison_immune;
        self.poison_immune = enabled;
        before != self.poison_immune
    }

    /// Native `0x4f3e2b` + `0x4f3eaf` + `0x4f437b` (`conditions[22]`, state 23 = Hermit / Invulnerable):
    /// enabling clears mutually exclusive states `14..=23` and sets a 5-turn timer;
    /// disabling clears invulnerability (state 23 bypasses the invulnerability lock at `0x4f3e3d`).
    pub fn set_invulnerable_condition(&mut self, enabled: bool) -> bool {
        let before = (self.vitals.invulnerable, self.invulnerable_remaining);
        if enabled {
            self.clear_exclusive_conditions_14_to_23();
            self.vitals.invulnerable = true;
            self.invulnerable_remaining = 5;
        } else {
            self.vitals.invulnerable = false;
            self.invulnerable_remaining = 0;
        }
        before != (self.vitals.invulnerable, self.invulnerable_remaining)
    }

    /// State 24 is latched independently of HP and is not on the turn-expiry scan.
    fn set_dying_condition(&mut self, request: i16) {
        if self.vitals.invulnerable {
            return;
        }
        match request {
            1 => {
                self.dying_condition = true;
                self.vitals.current.hp = self.vitals.current.hp.min(self.vitals.maximum.hp / 10);
            }
            2 => self.dying_condition = false,
            _ => {}
        }
    }

    pub fn new(level: i32, attributes: Attributes, current: Resources) -> Self {
        Self {
            role_id: None,
            is_boss: false,
            turn_escape_chance: 0,
            escaped: false,
            imbibed_nimbus: false,
            accepted_turns: 0,
            death_credit: None,
            dying_condition: false,
            death_condition: false,
            experience_bonus_percent: 0.0,
            money_bonus_percent: 0.0,
            extra_drop: 0,
            level,
            experience: 0,
            battle_experience: 0,
            attributes,
            vitals: CombatVitals::new(
                Resources {
                    hp: attributes.hp,
                    qi: attributes.qi,
                    mp: attributes.mp,
                },
                current,
            ),
            normal_attack: 0,
            qi_gain: 0,
            hit_divisor: 1,
            weapon_subtype: 0,
            magic_sword: false,
            magic_sword_charge: None,
            poison: PoisonState::default(),
            stat_modifiers: StatModifiers::default(),
            poison_immune: false,
            unsupported_turn_effects: false,
            reduced_pattern: false,
            attack_pattern: AttackPattern::Single,
            can_reach_back: false,
            double_damage: false,
            reflect: false,
            physical_barrier: false,
            magic_barrier: false,
            barrier_remaining: [0; 3],
            invulnerable_remaining: 0,
            magic_sealed: false,
            item_sealed: false,
            cannot_evade: false,
            hold_remaining: 0,
            sleep: false,
            sleep_remaining: 0,
            chaos: false,
            long_condition_remaining: [0; 4],
            drain_active: false,
            drain_ticks: 0,
            transformed: false,
            transform_rounds_remaining: 0,
            transform_saved_hp: 0,
            transform_saved_max_hp: 0,
            transform_saved_defense: 0,
            counter: false,
            critical_bonus_percent: 0.0,
            throw_hit_bonus_percent: 0.0,
            hp_regen_percent: 0.0,
            qi_regen_percent: 0.0,
            mp_regen_percent: 0.0,
            item_heal_bonus_percent: 0.0,
            money_shield_set: false,
            unsupported_equipment: false,
            weapon_on_hit_chances: [0; 23],
            unsupported_weapon_on_hit: false,
            steal_chance_percent: 0,
            steal_pool: StealPool::default(),
            element_table: [0; 5],
            formation: 0,
            favor: 0,
            ai: PlayerAiStrategy::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemTargetReport {
    pub target: usize,
    pub hp_change: i32,
    pub qi_change: i32,
    pub mp_change: i32,
    pub poison_changed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemReport {
    pub item_id: u32,
    pub targets: Vec<ItemTargetReport>,
    /// Native `0x4f1fa0(2)` (`0x4f1fdf`): item requested guaranteed battle escape (subject to `no_flee`).
    pub flee_requested: bool,
    /// Native `0x4f1fa0(25)` (`0x4f2390`): item shuffled party five-element formation positions.
    pub formations_shuffled: bool,
    pub stolen_player_items: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CombinedTargetReport {
    pub target: usize,
    pub hp_change: i32,
    pub qi_change: i32,
    pub mp_change: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CombinedActionReport {
    pub combined_id: u32,
    pub target_mode: u8,
    pub participants: Vec<usize>,
    pub targets: Vec<CombinedTargetReport>,
}

pub(super) struct CombinedActionPlan {
    game: crate::GameType,
    pub rule: fileformats::pal3::gdb::CombinedActionDefinition,
    pub participants: Vec<usize>,
    pub targets: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillTargetReport {
    pub target: usize,
    pub hp_change: i32,
    pub qi_change: i32,
    pub mp_change: i32,
    pub poison_changed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillReport {
    pub skill_id: u32,
    pub targets: Vec<SkillTargetReport>,
    pub source_hp_change: i32,
    pub source_mp_change: i32,
    pub money_change: i32,
    pub stolen_items: Vec<(u32, i32)>,
    pub consumed_item_id: Option<u32>,
    pub(super) nimbus_cast: bool,
    pub(super) steal_outcomes: Vec<StealOutcome>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttackOutcome {
    Hit,
    Miss,
    Blocked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttackError {
    InvalidActor,
    InvalidTarget,
    UnsupportedOnHitEffect,
    UnsupportedEquipment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttackReport {
    pub outcome: AttackOutcome,
    /// The action-wide critical roll can succeed even when the target evades.
    pub critical: bool,
    pub evaded: bool,
    pub reflected: bool,
    /// True when slot 0 intercepted an enemy physical attack via native Protect (`援护`).
    pub protected: bool,
    pub recipient: Option<usize>,
    pub hp_change: i32,
    pub qi_change: i32,
    pub theft: Option<TheftReport>,
    /// Item ID whose stack was stolen from the player's inventory by enemy attack `914` (`0x4f2202`).
    pub stolen_player_item: Option<u32>,
}

pub(super) struct PhysicalAttackPacket {
    pub critical: bool,
    pub hits: Vec<AttackReport>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AttackPattern {
    Single,
    Row,
    Column,
}

/// Native `0x40d2be..0x40d32d`: inventory `TypeArrayBuild` category `0x0e` filter
/// used by enemy attack `914` (`0x4f221c`).
pub(super) fn is_native_category_0e_item(def: &fileformats::pal3::gdb::ItemDefinition) -> bool {
    def.category == 1
        && (def.conditions[24] == 2
            || def.modes[0] == 2
            || def.amounts[0] > 0
            || def.modes[1] == 2
            || def.amounts[1] > 0
            || def.modes[2] == 2
            || def.amounts[2] > 0)
}

/// Headless ordinary physical combat state. Command scheduling, enemy decisions,
/// special/on-hit effects and SCE/world lifecycle are separate integration layers.
/// Native `0x4f7050`: Five Spirit Beads + Poison Pearl (`6119..=6125`, `0x17e7..=0x17ed`).
pub fn is_spirit_bead(item_id: u32) -> bool {
    (6119..=6125).contains(&item_id)
}

pub struct BattleState {
    actors: [Option<PhysicalActor>; ACTOR_SLOTS],
    timeline: InitiativeTimeline,
    rng: CombatRng,
    money: i32,
    must_fail: bool,
    pending_deaths: [bool; ACTOR_SLOTS],
    pending_role_7412_zero_hp: usize,
    pending_low_cash_transactions: usize,
    pending_packet_audio: Vec<AudioCue>,
    /// Native `0x4f2e1f -> 0x4f8fa0`: pending in-place boss transforms (e.g. `738 -> 739`).
    pending_boss_transforms: [Option<u32>; ACTOR_SLOTS],
    /// Native PAL3A `0x4f345a..0x4f35ad`: pending party model swaps (e.g. slot 2 `"106"` / `"103"`).
    pending_party_transforms: [Option<&'static str>; 5],
    pending_peach_beast_timeout: bool,
    party_magic: Option<MagicState>,
    protect_target: Option<usize>,
    favor_deltas: [i32; 5],
    /// Native `0xbfdb71..=0xbfdb77`: per-bead charges for `6119..=6125` (initialized to 3 at `0x40be1d`).
    spirit_bead_charges: [u8; 7],
    magic_sword_cultivation: i32,
    /// Native PAL3A `CBStageScene + 0x3e8` (`0x5040c1`, `0x4de954` `CheckGroundEffect`):
    /// battleground Five-Spirit element (`0=None, 1=Water, 2=Fire, 3=Wind, 4=Thunder, 5=Earth`).
    ground_element: u8,
    /// Native PAL3A `CBStageScene + 0x3ec / + 0x3f0` (`0x504429`, `0x4f378d`):
    /// active Five-Spirit Arena Element (`0=None, 1=Water, 2=Fire, 3=Wind, 4=Thunder, 5=Earth`)
    /// and owner force (`0=None, 1=Ally, 2=Enemy`).
    five_lineup_element: u8,
    five_lineup_owner: u8,
    /// Native PAL3A `CBStage + 0x60 / + 0x64` (`0x4f5fb4`, `0x4f6002`):
    /// party slot whose turns advance the 5-round BFA expiration counter.
    five_lineup_owner_slot: usize,
    five_lineup_rounds: u8,
    /// Native PAL3A `CBFiveWheelWindow` (`0x513d94..0x513f22`): per-petal charges (`0..=9`)
    /// for slots `0..=4` (`0=Water, 1=Fire, 2=Thunder, 3=Wind, 4=Earth`).
    five_wheel_charges: [i32; 5],
    /// Native PAL3A `0x4f2c44..0x4f2de4`: defeated enemy `(slot, [water, fire, wind, thunder, earth])`
    /// bursts queued for `ImbibeNimbus0..4.tga` flying orb UI presentation.
    pending_imbibe_events: Vec<(usize, [i32; 5])>,
    /// Native PAL3A `0x4ea0ac` (`HandleChongLouAnamo`) -> `CreateMonster`: pending summoned enemies (`(slot, role_id)`).
    pending_summons: Vec<(usize, u32)>,
    combined_actions: Option<(
        crate::GameType,
        Vec<fileformats::pal3::gdb::CombinedActionDefinition>,
    )>,
    opening: Opening,
    game: crate::GameType,
}

impl BattleState {
    pub fn new(
        actors: [Option<PhysicalActor>; ACTOR_SLOTS],
        opening: Opening,
        seed: u32,
        money: i32,
    ) -> Self {
        Self::with_rng(actors, opening, CombatRng::new(seed), money)
    }

    pub(crate) fn with_rng(
        actors: [Option<PhysicalActor>; ACTOR_SLOTS],
        opening: Opening,
        mut rng: CombatRng,
        money: i32,
    ) -> Self {
        let speeds = std::array::from_fn(|slot| actors[slot].as_ref().map(|a| a.effective_speed()));
        let timeline = InitiativeTimeline::new(speeds, opening, &mut rng);
        Self {
            actors,
            timeline,
            rng,
            money,
            must_fail: false,
            pending_deaths: [false; ACTOR_SLOTS],
            pending_role_7412_zero_hp: 0,
            pending_low_cash_transactions: 0,
            pending_packet_audio: Vec::new(),
            pending_boss_transforms: [None; ACTOR_SLOTS],
            pending_party_transforms: [None; 5],
            pending_peach_beast_timeout: false,
            party_magic: None,
            protect_target: None,
            favor_deltas: [0; 5],
            spirit_bead_charges: [3; 7],
            magic_sword_cultivation: 0,
            ground_element: 0,
            five_lineup_element: 0,
            five_lineup_owner: 0,
            five_lineup_owner_slot: 0,
            five_lineup_rounds: 0,
            five_wheel_charges: [0; 5],
            pending_imbibe_events: Vec::new(),
            pending_summons: Vec::new(),
            combined_actions: None,
            opening,
            game: crate::GameType::PAL3,
        }
    }

    pub fn opening(&self) -> Opening {
        self.opening
    }

    pub(crate) fn game(&self) -> crate::GameType {
        self.game
    }

    pub fn ground_element(&self) -> u8 {
        self.ground_element
    }

    /// Native PAL3A `CCBScene::Init` (`0x5040c1`, `[scene + 0x3e8]`):
    /// set the battleground Five-Spirit element (`0=None, 1=Water, 2=Fire, 3=Wind, 4=Thunder, 5=Earth`).
    pub fn set_ground_element(&mut self, element: u8) {
        self.ground_element = if element <= 5 { element } else { 0 };
    }

    /// Native PAL3A `CCBRoleState::CheckGroundEffect` (`0x4de954..0x4dea6d`):
    /// for alive player slots (`0..5`) standing on either the center formation (`6`) or the
    /// tile matching `ground_element` (`1..=5`), grants:
    /// - `1` (Water): `+5.0%` MP regen for this turn
    /// - `2` (Fire): Attack Up (`condition 6`, 1 round) if remaining `<= 0`
    /// - `3` (Wind): Luck Up (`condition 10`, 1 round) if remaining `<= 0`
    /// - `4` (Thunder): Speed Up (`condition 12`, 1 round) if remaining `<= 0`
    /// - `5` (Earth): Defense Up (`condition 8`, 1 round) if remaining `<= 0`
    fn check_ground_effect(&mut self, slot: usize) -> f32 {
        if self.game != crate::GameType::PAL3A
            || slot >= 5
            || !(1..=5).contains(&self.ground_element)
        {
            return 0.0;
        }
        let ground = self.ground_element;
        let Some(actor) = self.actors[slot].as_mut() else {
            return 0.0;
        };
        if actor.vitals.current.hp <= 0
            || (actor.formation != 6 && actor.formation != i32::from(ground))
        {
            return 0.0;
        }
        if ground == 1 {
            return 5.0;
        }
        let stat_index = match ground {
            2 => 0, // condition 6: Attack Up
            3 => 4, // condition 10: Luck Up
            4 => 6, // condition 12: Speed Up
            5 => 2, // condition 8: Defense Up
            _ => return 0.0,
        };
        if actor.stat_modifiers.remaining[stat_index] > 0 {
            return 0.0;
        }
        let invulnerable = actor.vitals.invulnerable;
        actor.stat_modifiers.set(stat_index, true, invulnerable);
        if actor.stat_modifiers.active[stat_index] {
            actor.stat_modifiers.remaining[stat_index] = 1;
            if stat_index == 6 {
                let speed = actor.effective_speed();
                self.timeline.update_speed(slot, speed);
            }
        }
        0.0
    }

    pub fn five_lineup_element(&self) -> u8 {
        self.five_lineup_element
    }

    pub fn five_lineup_owner(&self) -> u8 {
        self.five_lineup_owner
    }

    /// Native PAL3A `0x504429` / `0x4f378d` + `InitBFACounter` (`0x4f5fb4`):
    /// set the active Five-Spirit Arena Element (`0..=5`) and owning side (`0=None, 1=Ally, 2=Enemy`).
    pub fn set_five_lineup(&mut self, element: u8, owner: u8) {
        self.five_lineup_element = if element <= 5 { element } else { 0 };
        self.five_lineup_owner = if self.five_lineup_element == 0 {
            0
        } else {
            owner.min(2)
        };
        self.five_lineup_rounds = 0;
        if self.five_lineup_element != 0 {
            self.five_lineup_owner_slot = self.first_alive_bfa_counter_slot();
        }
    }

    fn first_alive_bfa_counter_slot(&self) -> usize {
        if self.actors[0]
            .as_ref()
            .is_some_and(|a| !a.vitals.removed && a.vitals.current.hp > 0)
        {
            return 0;
        }
        (0..5)
            .find(|&slot| {
                self.actors[slot]
                    .as_ref()
                    .is_some_and(|a| !a.vitals.removed && a.vitals.current.hp > 0)
            })
            .unwrap_or(0)
    }

    /// Native PAL3A `CCBStage::CheckBFARound` (`0x4f6002`) + `CancelBFA` (`0x4f607c`):
    /// counts 5 turns of the tracked party slot (slot 0 if alive, else first alive party slot)
    /// and clears the active Five-Spirit Arena Element on expiry.
    pub fn check_five_lineup_round(&mut self, role: usize) {
        if self.game != crate::GameType::PAL3A || role >= 5 || self.five_lineup_element == 0 {
            return;
        }
        let owner_alive = self
            .actors
            .get(self.five_lineup_owner_slot)
            .and_then(Option::as_ref)
            .is_some_and(|a| !a.vitals.removed && a.vitals.current.hp > 0);
        if !owner_alive {
            self.five_lineup_owner_slot = self.first_alive_bfa_counter_slot();
        }
        if role == self.five_lineup_owner_slot {
            self.five_lineup_rounds = self.five_lineup_rounds.saturating_add(1);
            if self.five_lineup_rounds >= 5 {
                self.set_five_lineup(0, 0);
            }
        }
    }

    /// Native PAL3A `CCBRoleState::IsForbidWithBFA` (`0x4eb5f5`):
    /// returns `true` when `source` belongs to the opposing side of an active Five-Spirit Field
    /// and the spell's single element matches the active field element.
    pub fn is_spell_forbidden_by_five_lineup(&self, source: usize, elements: [bool; 5]) -> bool {
        if self.game != crate::GameType::PAL3A
            || self.five_lineup_element == 0
            || self.five_lineup_owner == 0
        {
            return false;
        }
        let caster_force = if source < 5 { 1 } else { 2 };
        if caster_force == self.five_lineup_owner {
            return false;
        }
        let elem_count = elements.iter().filter(|&&e| e).count();
        elem_count == 1
            && elements
                .iter()
                .position(|&e| e)
                .is_some_and(|idx| idx as u8 + 1 == self.five_lineup_element)
    }

    /// Native PAL3A `0x504440`: element countered by the active Five-Spirit Arena Element
    /// (`1 Water -> 5 Earth`, `2 Fire -> 1 Water`, `3 Wind -> 4 Thunder`,
    /// `4 Thunder -> 2 Fire`, `5 Earth -> 3 Wind`).
    pub fn five_lineup_counter_element(element: u8) -> u8 {
        match element {
            1 => 5,
            2 => 1,
            3 => 4,
            4 => 2,
            5 => 3,
            _ => 0,
        }
    }

    /// Native PAL3A `0x4d09ad..0x4d0a39` & `0x5115b8`: when an enemy-owned Five-Spirit Field
    /// is active (`owner == 2`), the matching single-element tab in `CBMagicWindow` is disabled.
    pub fn disabled_spell_tab(&self) -> Option<usize> {
        if self.game != crate::GameType::PAL3A || self.five_lineup_owner != 2 {
            return None;
        }
        match self.five_lineup_element {
            1 => Some(0), // water
            2 => Some(1), // fire
            3 => Some(3), // wind
            4 => Some(2), // thunder
            5 => Some(4), // earth
            _ => None,
        }
    }

    /// Native PAL3A `0x4d09f1..0x4d0a39`: next single-element tab when the remembered tab
    /// is disabled by an enemy-owned Five-Spirit Field (`0->1, 1->2, 2->3, 3->4, 4->0`).
    pub fn next_enabled_spell_tab(disabled_tab: usize) -> usize {
        (disabled_tab + 1) % 5
    }

    /// Native PAL3A `0x4f2fc9..0x4f3043`: Five-Spirit Wheel petal slot `0..=4`
    /// (`0x220..=0x224`, `wt4..wt0`) -> arena element `1..=5` (`[Water, Fire, Thunder, Wind, Earth]`).
    pub const FIVE_WHEEL_SLOT_TO_ARENA_ELEMENT: [u8; 5] = [1, 2, 4, 3, 5];

    pub fn five_wheel_charges(&self) -> [i32; 5] {
        self.five_wheel_charges
    }

    pub fn set_five_wheel_charges(&mut self, charges: [i32; 5]) {
        for (dst, val) in self.five_wheel_charges.iter_mut().zip(charges) {
            *dst = val.clamp(0, 9);
        }
    }

    /// Drains PAL3A `ImbibeNimbus` enemy-death spirit bursts queued for UI flying-orb animation.
    pub fn take_pending_imbibe_events(&mut self) -> Vec<(usize, [i32; 5])> {
        std::mem::take(&mut self.pending_imbibe_events)
    }

    /// Drains pending skill-summoned enemies (`(slot, role_id)`, e.g. PAL3A ChongLou clones `7364`/`7365`).
    pub fn take_pending_summons(&mut self) -> Vec<(usize, u32)> {
        std::mem::take(&mut self.pending_summons)
    }

    /// Native PAL3A `0x4e9cd5` (`CreateMonster`): spawns enemy `role_id` into `slot` (`5..=10`).
    fn spawn_enemy_by_role_id(
        &mut self,
        slot: usize,
        role_id: u32,
        data: &crate::openpal3::loaders::stats::StatsData,
    ) {
        if !(5..ACTOR_SLOTS).contains(&slot) {
            return;
        }
        let Some(definition) = data.combat_role(role_id) else {
            return;
        };
        let mut actor = super::setup::build_enemy_actor(definition, role_id, self.game);
        actor.formation = slot.saturating_sub(4) as i32;
        let speed = actor.effective_speed();
        self.actors[slot] = Some(actor);
        self.pending_deaths[slot] = false;
        self.pending_boss_transforms[slot] = None;
        self.timeline.register_slot(slot, speed);
        for (cond_idx, &enabled) in definition.initial_conditions.iter().enumerate() {
            if enabled {
                self.apply_native_state(slot, (cond_idx + 1) as u8);
            }
        }
        self.pending_summons.push((slot, role_id));
    }

    /// Native PAL3A `0x513d94` (`CBFiveWheelWindow::AddCharge`): adds `delta` to `slot`
    /// and clamps every petal charge to `0..=9`.
    pub fn add_five_wheel_charge(&mut self, slot: usize, delta: i32) {
        if let Some(charge) = self.five_wheel_charges.get_mut(slot) {
            *charge = (*charge + delta).clamp(0, 9);
        }
    }

    /// Native PAL3A `0x513dc4` (`CBFiveWheelWindow::ClearSlot`): resets one petal charge to `0`.
    pub fn clear_five_wheel_slot(&mut self, slot: usize) {
        if let Some(charge) = self.five_wheel_charges.get_mut(slot) {
            *charge = 0;
        }
    }

    /// Native PAL3A `0x513df6` (`CBFiveWheelWindow::ClearAll`): resets all five petal charges to `0`.
    pub fn clear_five_wheel_all(&mut self) {
        self.five_wheel_charges = [0; 5];
    }

    /// Native PAL3A `0x513e4a..0x513e98`: charge `0..=2 -> 0`, `3..=5 -> 1`, `6..=8 -> 2`, `9 -> 3`.
    pub fn five_wheel_stage(&self, slot: usize) -> u8 {
        match self.five_wheel_charges.get(slot).copied().unwrap_or(0) {
            ..=2 => 0,
            3..=5 => 1,
            6..=8 => 2,
            _ => 3,
        }
    }

    /// Native PAL3A `0x513ea1..0x513ecc`: transform level `0..=3` is the minimum stage across all 5 petals.
    pub fn five_wheel_transform_level(&self) -> u8 {
        (0..5)
            .map(|slot| self.five_wheel_stage(slot))
            .min()
            .unwrap_or(0)
    }

    /// Native PAL3A `0x513ee7`: transform duration in turns (`0->0, 1->3, 2->6, 3->9`).
    pub fn five_wheel_transform_turns(&self) -> i32 {
        match self.five_wheel_transform_level() {
            1 => 3,
            2 => 6,
            3 => 9,
            _ => 0,
        }
    }

    pub fn five_wheel_transform_remaining(&self) -> i32 {
        self.actor(0)
            .filter(|actor| actor.transformed)
            .map(|actor| i32::from(actor.transform_rounds_remaining))
            .unwrap_or(0)
    }

    /// Native PAL3A `0x4f2c88..0x4f2ce6` (`ImbibeNimbus`): absorbs an enemy's 5-element spirit
    /// array `[Water, Fire, Wind, Thunder, Earth]` into wheel slots `[Water, Fire, Thunder, Wind, Earth]`
    /// (swapping indices `2 <-> 3`), clamping each slot to `0..=9`.
    pub fn absorb_enemy_five_wheel_spirits(&mut self, elements: [i32; 5]) {
        if self.game != crate::GameType::PAL3A {
            return;
        }
        const ELEMENT_TO_WHEEL_SLOT: [usize; 5] = [0, 1, 3, 2, 4];
        for (idx, count) in elements.into_iter().enumerate() {
            if count > 0 {
                self.add_five_wheel_charge(ELEMENT_TO_WHEEL_SLOT[idx], count);
            }
        }
    }

    /// Native PAL3A `0x50ea92` / `0x4f3008`: only untransformed Nan Gonghuang (`slot 0`) can
    /// activate Five-Spirit Wheel petals or Transform (`bs`).
    pub fn can_use_five_wheel(&self, source: usize) -> bool {
        self.game == crate::GameType::PAL3A
            && source == 0
            && self
                .actor(0)
                .is_some_and(|actor| actor.vitals.current.hp > 0 && !actor.transformed)
    }

    /// Native PAL3A `0x4f2f88..0x4f3043`: spend a full (`stage == 3`) petal to set the
    /// ally-owned Five-Spirit Arena Element and clear that petal's charge.
    pub fn activate_five_wheel_petal(&mut self, source: usize, slot: usize) -> bool {
        if !self.can_use_five_wheel(source) || slot >= 5 || self.five_wheel_stage(slot) < 3 {
            return false;
        }
        self.set_five_lineup(Self::FIVE_WHEEL_SLOT_TO_ARENA_ELEMENT[slot], 1);
        self.clear_five_wheel_slot(slot);
        true
    }

    /// Native PAL3A `0x4dea70..0x4deab3` & `0x4f33e2..0x4f3404`: activate Transform (`0x225`, `bs`),
    /// swapping Nan Gonghuang (`slot 0`) into Wolf form (`"107"`) for `3/6/9` turns and clearing all 5 petals.
    pub fn activate_five_wheel_transform(&mut self, source: usize) -> bool {
        if !self.can_use_five_wheel(source) || self.five_wheel_transform_level() == 0 {
            return false;
        }
        let turns = self.five_wheel_transform_turns() as u8;
        self.apply_wolf_transform(0, turns);
        self.clear_five_wheel_all();
        true
    }

    pub(super) fn start_in_wolf_form(&mut self) {
        self.apply_wolf_transform(0, 9);
        self.clear_five_wheel_all();
        // The arena loads model 107 directly; there is no mid-battle swap.
        self.pending_party_transforms[0] = None;
    }

    pub(super) fn start_in_peach_beast_form(&mut self) {
        self.apply_wang_pengxu_transform(2);
        self.pending_party_transforms[2] = None;
    }

    pub(super) fn revert_peach_beast_for_victory(&mut self) {
        if self.game == crate::GameType::PAL3A
            && self.actor(2).is_some_and(|actor| actor.transformed)
        {
            let is_ko = self.actor(2).unwrap().vitals.current.hp <= 0;
            self.revert_wang_pengxu_transform(2, is_ko);
        }
    }

    pub(crate) fn set_game(&mut self, game: crate::GameType) {
        self.game = game;
    }

    pub(super) fn apply_m19_carryover(&mut self, losses: PartyResourceLosses) -> bool {
        let Some(boss) = self.actors[5..]
            .iter_mut()
            .flatten()
            .find(|actor| actor.role_id == Some(M19_FINAL_BOSS))
        else {
            return false;
        };
        boss.vitals.current.hp = boss.vitals.current.hp.wrapping_add(losses.hp);
        boss.vitals.maximum.hp = boss.vitals.maximum.hp.wrapping_add(losses.hp);
        boss.vitals.current.mp = boss.vitals.current.mp.wrapping_add(losses.mp);
        boss.vitals.maximum.mp = boss.vitals.maximum.mp.wrapping_add(losses.mp);
        true
    }

    pub(crate) fn action_clips(&self) -> super::action_clips::CombatActionClips {
        super::action_clips::CombatActionClips::for_game(self.game)
    }

    /// Native `0x4f70a0`: remaining charges for `6119..=6125` (default 3 per bead).
    pub fn spirit_bead_charges(&self) -> [u8; 7] {
        self.spirit_bead_charges
    }

    pub fn set_spirit_bead_charges(&mut self, charges: [u8; 7]) {
        self.spirit_bead_charges = charges;
    }

    pub fn is_spirit_bead_charged(&self, item_id: u32) -> bool {
        is_spirit_bead(item_id) && self.spirit_bead_charges[(item_id - 6119) as usize] > 0
    }

    pub fn favor_delta(&self, role: usize) -> i32 {
        self.favor_deltas.get(role).copied().unwrap_or(0)
    }

    pub fn set_actor_favor(&mut self, slot: usize, favor: i32) {
        if let Some(actor) = self.actors.get_mut(slot).and_then(Option::as_mut) {
            actor.favor = favor.clamp(0, 999);
        }
    }

    /// Native PAL3 `0x4ed297..0x4ed2aa`: item `6406` (condition 30, `0xc0466a`)
    /// adds `+20.0` to every party member's `experience_bonus_percent`.
    pub fn apply_refining_exp_bonus(&mut self) {
        for actor in self.actors[..5].iter_mut().flatten() {
            actor.experience_bonus_percent += 20.0;
        }
    }

    pub fn with_party_magic(mut self, magic: MagicState) -> Self {
        self.party_magic = Some(magic);
        self
    }

    pub fn party_magic(&self) -> Option<&MagicState> {
        self.party_magic.as_ref()
    }

    #[cfg(test)]
    pub(crate) fn party_magic_mut_for_test(&mut self) -> &mut MagicState {
        self.party_magic.get_or_insert_with(MagicState::default)
    }

    pub(crate) fn with_combined_actions(
        mut self,
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Self {
        self.bind_combined_actions(data);
        self
    }

    pub(super) fn bind_combined_actions(
        &mut self,
        data: &crate::openpal3::loaders::stats::StatsData,
    ) {
        self.combined_actions
            .get_or_insert_with(|| (data.game(), data.combined_actions().to_vec()));
    }

    #[cfg(test)]
    pub(super) fn set_combined_actions_for_test(
        &mut self,
        game: crate::GameType,
        rules: Vec<fileformats::pal3::gdb::CombinedActionDefinition>,
    ) {
        self.combined_actions = Some((game, rules));
    }

    pub(super) fn unsupported_attack_redirect(&self, source: usize) -> Option<u32> {
        self.unsupported_action_redirect(source, 0)
    }

    pub(super) fn unsupported_action_redirect(&self, source: usize, action: u32) -> Option<u32> {
        let (game, rules) = self.combined_actions.as_ref()?;
        self.unsupported_redirect_in_rules(source, action, *game, rules)
    }

    fn combined_role_slot(game: crate::GameType, role: u32) -> Option<usize> {
        if game == crate::GameType::PAL3A {
            role.checked_sub(101)
                .filter(|&slot| slot < 5)
                .map(|slot| slot as usize)
        } else {
            match role {
                101 => Some(0),
                102 => Some(4),
                104 => Some(1),
                105 | 106 => Some(2),
                107 => Some(3),
                _ => None,
            }
        }
    }

    fn unsupported_redirect_in_rules(
        &self,
        source: usize,
        action: u32,
        game: crate::GameType,
        rules: &[fileformats::pal3::gdb::CombinedActionDefinition],
    ) -> Option<u32> {
        if source >= 5 {
            return None;
        }
        let role_slot = |role: u32| Self::combined_role_slot(game, role);
        rules.iter().find_map(|rule| {
            if rule.action != action
                || role_slot(rule.roles[0]) != Some(source)
                || self
                    .actor(source)?
                    .role_id
                    .is_some_and(|id| id != rule.roles[0])
            {
                return None;
            }
            rule.roles
                .iter()
                .enumerate()
                .all(|(index, &role)| {
                    if role == 0 {
                        return true;
                    }
                    let Some(actor) = role_slot(role).and_then(|slot| self.actor(slot)) else {
                        return false;
                    };
                    if !Self::combined_participant_available(actor, index, rule.conditions[index])
                        || (game == crate::GameType::PAL3A && actor.transformed)
                    {
                        return false;
                    }
                    let formation = match rule.formations[index] {
                        1..=6 => actor.formation as u8 == rule.formations[index],
                        7 => matches!(actor.formation, 2 | 3 | 4),
                        8 => matches!(actor.formation, 1 | 2 | 5),
                        _ => true,
                    };
                    // Native PAL3A `0x4e07a3..0x4e07b5` treats `weapons[index] == 0` as a wildcard,
                    // whereas PAL3 `0x4eebaa..0x4eebba` compares `weapons[index]` verbatim.
                    let weapon = (game == crate::GameType::PAL3A && rule.weapons[index] == 0)
                        || actor.weapon_subtype == rule.weapons[index];
                    let condition = index == 0
                        || match rule.conditions[index] {
                            0..=25 => actor
                                .native_condition(rule.conditions[index] + 1)
                                .unwrap_or(false),
                            26 => actor.poison.active.contains(&true),
                            _ => true,
                        };
                    formation && weapon && condition
                })
                .then_some(rule.id)
        })
    }

    fn combined_participant_available(actor: &PhysicalActor, index: usize, selector: i32) -> bool {
        // Native presence (+0x241) is separate from HP and enabled (+0x242).
        // PAL3 510 explicitly requires Death on its companions.
        !actor.vitals.removed
            && ((index != 0 && selector == 24 && actor.death_condition)
                || (actor.vitals.enabled && actor.vitals.current.hp > 0))
    }

    pub fn actor(&self, slot: usize) -> Option<&PhysicalActor> {
        self.actors.get(slot)?.as_ref()
    }

    pub(super) fn defeat_enemies_for_debug_settlement(&mut self) {
        for actor in self.actors[5..].iter_mut().flatten() {
            if !actor.vitals.removed {
                actor.vitals.current.hp = 0;
                actor.vitals.enabled = false;
            }
        }
    }

    #[cfg(test)]
    pub(super) fn actor_mut_for_test(&mut self, slot: usize) -> Option<&mut PhysicalActor> {
        self.actors.get_mut(slot)?.as_mut()
    }

    #[cfg(test)]
    pub(super) fn set_actor_for_test(&mut self, slot: usize, actor: Option<PhysicalActor>) {
        if let Some(entry) = self.actors.get_mut(slot) {
            *entry = actor;
        }
    }

    pub fn timeline(&self) -> &InitiativeTimeline {
        &self.timeline
    }
    pub fn timeline_mut(&mut self) -> &mut InitiativeTimeline {
        &mut self.timeline
    }
    pub fn rng(&self) -> &CombatRng {
        &self.rng
    }

    pub(super) fn rng_mut(&mut self) -> &mut CombatRng {
        &mut self.rng
    }
    pub fn money(&self) -> i32 {
        self.money
    }

    pub fn set_must_fail(&mut self, must_fail: bool) {
        self.must_fail = must_fail;
    }

    pub fn must_fail(&self) -> bool {
        self.must_fail
    }

    pub(super) fn take_deaths(&mut self) -> [bool; ACTOR_SLOTS] {
        std::mem::take(&mut self.pending_deaths)
    }

    pub(super) fn take_role_7412_zero_hp_events(&mut self) -> usize {
        std::mem::take(&mut self.pending_role_7412_zero_hp)
    }

    pub(super) fn take_low_cash_transactions(&mut self) -> usize {
        std::mem::take(&mut self.pending_low_cash_transactions)
    }

    pub(super) fn take_packet_audio(&mut self) -> Vec<AudioCue> {
        std::mem::take(&mut self.pending_packet_audio)
    }

    fn queue_recovery_audio(&mut self, hp: i32, mp: i32) {
        let name = match (hp > 0, mp > 0) {
            (true, false) => "wd001",
            (false, true) => "wd002",
            (true, true) => "wd003",
            (false, false) => return,
        };
        self.pending_packet_audio
            .push(AudioCue { name: name.into() });
    }

    fn apply_packet_conditions(
        &mut self,
        target: usize,
        conditions: &[i16],
        clear_death_in_packet: bool,
    ) -> bool {
        const APPLY_CUES: [&str; 23] = [
            "wd005", "wd005", "wd005", "wd005", "wd005", "wd021", "wd022", "wd021", "wd022",
            "wd021", "wd022", "wd021", "wd022", "wd007", "wd008", "wd009", "wd010", "wd012",
            "wd011", "wd016", "wd013", "wd014", "wd015",
        ];
        let actor = self.actors[target].as_mut().unwrap();
        let mut poison_changed = false;
        let mut speed_changed = false;
        for (index, &request) in conditions[..24].iter().enumerate() {
            if request == 0 {
                continue;
            }
            let enabled = request == 1;
            let sleep_duration = if index == 16 && enabled {
                ((self.rng.next_u15() % 7) + 2) as i16
            } else {
                0
            };
            let invulnerable = actor.vitals.invulnerable;
            let admitted = (!invulnerable || index == 22)
                && !(index < 5
                    && enabled
                    && (actor.poison_immune || actor.poison.active.contains(&true)));
            match index {
                0..=4 => {
                    poison_changed |=
                        actor
                            .poison
                            .set(index, enabled, invulnerable, actor.poison_immune);
                }
                5..=12 => {
                    speed_changed |=
                        actor.stat_modifiers.set(index - 5, enabled, invulnerable) && index >= 11;
                }
                13 => {
                    actor.set_hold_condition(enabled);
                }
                14 => {
                    actor.set_magic_sealed_condition(enabled);
                }
                15 => {
                    actor.set_item_sealed_condition(enabled);
                }
                16 => {
                    actor.set_sleep_condition(enabled, sleep_duration);
                }
                17 => {
                    actor.set_chaos_condition(enabled);
                }
                18 => {
                    actor.set_berserk_condition(enabled);
                }
                19..=21 => {
                    actor.set_barrier_condition(target, index - 19, enabled);
                }
                22 => {
                    actor.set_invulnerable_condition(enabled);
                }
                23 => actor.set_dying_condition(request),
                _ => unreachable!(),
            }
            if admitted {
                let cue = match (request, index) {
                    (1, 0..=22) => Some(APPLY_CUES[index]),
                    (2, 0..=4) => Some("wd006"),
                    (2, 19..=22) => Some("wd020"),
                    _ => None,
                };
                if let Some(name) = cue {
                    self.pending_packet_audio
                        .push(AudioCue { name: name.into() });
                }
            }
        }
        if speed_changed {
            self.timeline.update_speed(target, actor.effective_speed());
        }
        if clear_death_in_packet && conditions[24] == 2 && !actor.vitals.invulnerable {
            if actor.vitals.enabled {
                actor.death_condition = false;
            } else if self.revive_dead_actor(target) {
                self.actors[target].as_mut().unwrap().poison_immune = false;
            }
        }

        // The packet tail counts authored clears, even when the setter rejects them.
        let clears = &conditions[13..19];
        if clears.iter().all(|&request| request == 2) {
            self.pending_packet_audio.push(AudioCue {
                name: "wd019".into(),
            });
        } else {
            for (index, _) in clears
                .iter()
                .enumerate()
                .filter(|(_, request)| **request == 2)
            {
                let name = if index < 3 { "wd017" } else { "wd018" };
                self.pending_packet_audio
                    .push(AudioCue { name: name.into() });
            }
        }
        poison_changed
    }

    /// PAL3A's battle wallet mutator also tests zero-delta calls.
    fn apply_battle_wallet_delta(&mut self, delta: i32) {
        self.money = self.money.wrapping_add(delta);
        if self.game == crate::GameType::PAL3A && self.money < 50 {
            self.pending_low_cash_transactions += 1;
        }
    }

    #[cfg(test)]
    pub(super) fn mutate_hp_for_test(&mut self, slot: usize, delta: i32) {
        self.apply_hp(slot, delta, 5);
    }

    pub(super) fn clear_victory_invulnerability(&mut self) {
        for actor in self.actors[..5].iter_mut().flatten() {
            actor.vitals.invulnerable = false;
        }
    }

    /// Native 0x4f7880, before terminal selection and presentation updates.
    /// Returns newly disabled slots, not animation completion or actor removal.
    pub fn normalize_resources(&mut self) -> [bool; ACTOR_SLOTS] {
        let disabled: [bool; ACTOR_SLOTS] = std::array::from_fn(|slot| {
            let Some(actor) = self.actors[slot].as_mut() else {
                return false;
            };
            let current = &mut actor.vitals.current;
            current.hp = current.hp.max(0);
            current.qi = current.qi.max(0);
            current.mp = current.mp.max(0);
            let disabled = actor.vitals.enabled && current.hp == 0;
            // Retail normalization (PAL3 0x4f7880, PAL3A 0x4e885d)
            // writes the same condition bytes as the explicit setters.
            if current.hp == 0 {
                actor.vitals.enabled = false;
                actor.dying_condition = false;
                actor.death_condition = true;
            } else if current.hp < actor.vitals.maximum.hp / 10 {
                actor.dying_condition = true;
            }
            disabled
        });
        // Native 0x5136d0..0x5136fc: clear actor[0]'s protect target when that role dies.
        if self
            .protect_target
            .is_some_and(|slot| disabled.get(slot).copied().unwrap_or(false))
        {
            self.protect_target = None;
        }
        disabled
    }

    pub(super) fn set_defending(&mut self, slot: usize, defending: bool) {
        if let Some(actor) = self.actors.get_mut(slot).and_then(Option::as_mut) {
            actor.vitals.defending = defending;
        }
    }

    pub fn set_actor_ai(&mut self, slot: usize, ai: PlayerAiStrategy) -> bool {
        if slot >= 5 {
            return false;
        }
        let Some(actor) = self.actors.get_mut(slot).and_then(Option::as_mut) else {
            return false;
        };
        actor.ai = ai;
        true
    }

    /// Native `F5` auto-battle cancel (`PAL3 0x513215..0x513290` `+0x340..+0x343/+0x345`,
    /// `PAL3A 0x506b68..0x506be1` `+0x3b4..+0x3b7/+0x3b9`): clears `enabled`, `attack`,
    /// `magic`, `skill`, and `item` for all enabled party actors (`0..5`), preserving `negative`.
    pub fn cancel_all_party_ai(&mut self) -> bool {
        let mut cleared = false;
        for slot in 0..5 {
            let Some(actor) = self.actors.get_mut(slot).and_then(Option::as_mut) else {
                continue;
            };
            if !actor.vitals.enabled {
                continue;
            }
            if actor.ai.enabled
                || actor.ai.attack
                || actor.ai.magic
                || actor.ai.skill
                || actor.ai.item
            {
                cleared = true;
            }
            actor.ai.enabled = false;
            actor.ai.attack = false;
            actor.ai.magic = false;
            actor.ai.skill = false;
            actor.ai.item = false;
        }
        cleared
    }

    /// Native PAL3 `0x4f0750` / PAL3A `0x4e1e5f` (`CCBRoleState::CanRoleMove`):
    /// returns `true` if `slot` is alive and not afflicted by Hold (`14`), Sleep (`17`),
    /// Chaos (`18`), or Berserk (`19`).
    pub fn can_role_move(&self, slot: usize) -> bool {
        let Some(actor) = self.actors.get(slot).and_then(Option::as_ref) else {
            return false;
        };
        actor.vitals.current.hp > 0
            && !actor.cannot_evade
            && !actor.sleep
            && !actor.chaos
            && !actor.double_damage
    }

    /// Native PAL3 `0x4f0700` / PAL3A `0x4e1e1d` (`CCBRoleState::HasUnmovableRoleInLineup`):
    /// returns `true` if any party member occupying `formation` fails `CanRoleMove`.
    pub fn has_unmovable_role_in_lineup(&self, formation: i32) -> bool {
        (0..5).any(|slot| {
            self.actors[slot]
                .as_ref()
                .is_some_and(|actor| actor.formation == formation && !self.can_role_move(slot))
        })
    }

    /// Native 0x4de505..0x4de5f4 (`CBControl` Lineup drop): moves a movable party member
    /// (`slot < 5`) to `target_formation` (`1..=6`), swapping with any movable occupant.
    /// Returns `false` if `slot` fails `CanRoleMove` (`PAL3 0x4f0750` / `PAL3A 0x4e1e5f`),
    /// `target_formation` is out of range or unchanged, or `HasUnmovableRoleInLineup`
    /// (`PAL3 0x4f0700` / `PAL3A 0x4e1e1d`) is true for `target_formation`.
    pub fn swap_party_formation(&mut self, slot: usize, target_formation: i32) -> bool {
        if slot >= 5 || !(1..=6).contains(&target_formation) || !self.can_role_move(slot) {
            return false;
        }
        let Some(actor) = self.actors[slot].as_ref() else {
            return false;
        };
        if actor.formation == target_formation {
            return false;
        }
        let old_formation = actor.formation;
        if self.has_unmovable_role_in_lineup(target_formation) {
            return false;
        }
        for (index, entry) in self.actors[..5].iter_mut().enumerate() {
            if index != slot
                && let Some(other) = entry.as_mut()
                && other.formation == target_formation
            {
                other.formation = old_formation;
            }
        }
        if let Some(actor) = self.actors[slot].as_mut() {
            actor.formation = target_formation;
            true
        } else {
            false
        }
    }

    pub fn protect_target(&self) -> Option<usize> {
        self.protect_target
    }

    /// Native PAL3 `0x4dc8d8..0x4dc903` (`1..=3`) / PAL3A `0x4d004c..0x4d0069` (`1..=2`):
    /// heroine party slots eligible for slot `0` Protect.
    pub fn protect_heroine_slots(&self) -> std::ops::RangeInclusive<usize> {
        if self.game == crate::GameType::PAL3A {
            1..=2
        } else {
            1..=3
        }
    }

    /// Native PAL3 `0x4dc8bb..0x4dc905` / PAL3A `0x4d0035..0x4d006f`: wheel `Protect` (`0x10c`)
    /// is enabled only when slot `0` is active in center `[FiveLineup]` formation slot `6` and
    /// at least one eligible heroine (`1..=3` in PAL3, `1..=2` in PAL3A) is alive.
    pub fn can_open_protect(&self, source: usize) -> bool {
        source == 0
            && self.actors[0]
                .as_ref()
                .is_some_and(|actor| actor.vitals.current.hp > 0 && actor.formation == 6)
            && self.protect_heroine_slots().any(|slot| {
                self.actors[slot]
                    .as_ref()
                    .is_some_and(|actor| actor.vitals.current.hp > 0)
            })
    }

    /// Native 0x4dec6c..0x4decd8 (`ProcProtectWindow` OK): sets or clears slot `0`'s protected
    /// heroine (`1..=3` in PAL3, `1..=2` in PAL3A).
    pub fn set_protect_target(&mut self, target: Option<usize>) -> bool {
        if let Some(slot) = target
            && (!self.protect_heroine_slots().contains(&slot)
                || !self.actors[slot]
                    .as_ref()
                    .is_some_and(|actor| actor.vitals.current.hp > 0))
        {
            return false;
        }
        self.protect_target = target;
        true
    }

    /// Native 0x4eed60 (`CanProtectRole`): slot `0` is alive in formation `6` with HP >= 50%
    /// and `target` is the designated alive heroine with HP <= 10%.
    pub fn can_protect_role(&self, target: usize) -> bool {
        self.has_protect_eligibility(target) && self.actor(0).is_some_and(|hero| !hero.cannot_evade)
    }

    // The PAL3A presentation separately checks actor-task idleness and rest positions.
    pub(super) fn has_protect_eligibility(&self, target: usize) -> bool {
        if self.protect_target != Some(target) {
            return false;
        }
        let Some(hero) = self.actors[0].as_ref() else {
            return false;
        };
        let Some(ally) = self.actors.get(target).and_then(Option::as_ref) else {
            return false;
        };
        hero.vitals.current.hp > 0
            && hero.formation == 6
            && hero.vitals.current.hp >= hero.vitals.maximum.hp / 2
            && ally.vitals.current.hp > 0
            && ally.vitals.current.hp <= ally.vitals.maximum.hp / 10
    }

    pub(super) fn set_magic_sword_cultivation(&mut self, count: i32) {
        self.magic_sword_cultivation = count.clamp(0, 9);
    }

    pub(super) fn advance_magic_sword_charge(&mut self, source: usize) {
        if source == 0 {
            if let Some(actor) = self.actors[source].as_mut() {
                if actor.magic_sword {
                    if let Some(charge) = actor.magic_sword_charge.as_mut() {
                        charge.advance_marker();
                    }
                }
            }
        }
    }

    pub fn choose_enemy_physical(
        &mut self,
        source: usize,
        profile: &EnemyAiProfile,
    ) -> Result<Option<usize>, AiError> {
        choose_noncasting_physical(&self.actors, source, profile, &mut self.rng)
    }

    pub fn choose_enemy_physical_with_rest(
        &mut self,
        source: usize,
        profile: &EnemyAiProfile,
        at_rest: [bool; ACTOR_SLOTS],
    ) -> Result<Option<usize>, AiError> {
        choose_noncasting_physical_with_rest(&self.actors, source, profile, &mut self.rng, at_rest)
    }

    pub fn choose_enemy_offensive_action(
        &mut self,
        source: usize,
        profile: &EnemyAiProfile,
        at_rest: [bool; ACTOR_SLOTS],
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<Option<EnemyAction>, AiError> {
        let five_lineup = if self.game == crate::GameType::PAL3A {
            (self.five_lineup_element, self.five_lineup_owner)
        } else {
            (0, 0)
        };
        super::ai::choose_offensive_action_with_arena(
            &self.actors,
            source,
            profile,
            &mut self.rng,
            at_rest,
            data,
            five_lineup,
            self.ground_element,
        )
    }

    /// Resolves effects after preparation, not player-command submission.
    /// Actor attributes are effective stats; weapon on-hit effects are not supported.
    pub fn resolve_physical(
        &mut self,
        source: usize,
        target: usize,
    ) -> Result<AttackReport, AttackError> {
        self.resolve_physical_with_theft_notice(source, target, || true)
    }

    /// The host may supply actual theft-notice allocation. The headless default
    /// assumes presentation capacity; allocation failure changes native awards.
    pub fn resolve_physical_with_theft_notice(
        &mut self,
        source: usize,
        target: usize,
        mut allocate_notice: impl FnMut() -> bool,
    ) -> Result<AttackReport, AttackError> {
        self.validate_physical(source, target)?;
        self.resolve_physical_effect(source, target, &mut allocate_notice, None)
    }

    /// Physical resolution with player inventory context so enemy attack `914`
    /// (`0x4f1fa0(28)` at `0x4f2202..0x4f228f`) can steal from inventory.
    pub fn resolve_physical_with_inventory(
        &mut self,
        source: usize,
        target: usize,
        inventory: &mut crate::openpal3::states::inventory::InventoryState,
        data: &StatsData,
    ) -> Result<AttackReport, AttackError> {
        self.validate_physical(source, target)?;
        self.resolve_physical_effect(source, target, &mut || true, Some((inventory, data)))
    }

    /// One marker can emit multiple packets. Each rolls critical once and scans
    /// the captured slots in ascending order before death presentation can run.
    pub(super) fn resolve_physical_batch_with_notices(
        &mut self,
        source: usize,
        targets: [bool; ACTOR_SLOTS],
        count: usize,
        at_rest: [bool; ACTOR_SLOTS],
        mut allocate_notice: impl FnMut() -> bool,
        visible: [bool; ACTOR_SLOTS],
        mut publish: impl FnMut(usize, ResourceNotice) -> bool,
        mut steal_inventory: Option<(
            &mut crate::openpal3::states::inventory::InventoryState,
            &StatsData,
        )>,
    ) -> Result<Vec<PhysicalAttackPacket>, AttackError> {
        if self.actor(source).is_none() {
            return Err(AttackError::InvalidActor);
        }
        for (target, selected) in targets.into_iter().enumerate() {
            if selected && self.physical_target_present(target) {
                self.validate_effect_pair(source, target)?;
            }
        }
        if source >= 5
            && self
                .actor(source)
                .is_some_and(|attacker| attacker.normal_attack == 914)
            && steal_inventory.is_none()
        {
            return Err(AttackError::UnsupportedOnHitEffect);
        }
        let mut packets = Vec::with_capacity(count);
        for _ in 0..count {
            let critical = self.roll_physical_critical(source);
            let mut hits = Vec::new();
            for (target, selected) in targets.into_iter().enumerate() {
                if !selected || !self.physical_target_present(target) {
                    continue;
                }
                hits.push(
                    self.resolve_physical_effect_with_notices(
                        source,
                        target,
                        critical,
                        at_rest[target],
                        &mut allocate_notice,
                        visible,
                        &mut publish,
                        steal_inventory
                            .as_mut()
                            .map(|(inv, data)| (&mut **inv, *data)),
                    )?,
                );
            }
            packets.push(PhysicalAttackPacket { critical, hits });
        }
        Ok(packets)
    }

    fn resolve_physical_effect(
        &mut self,
        source: usize,
        target: usize,
        allocate_notice: &mut impl FnMut() -> bool,
        steal_inventory: Option<(
            &mut crate::openpal3::states::inventory::InventoryState,
            &StatsData,
        )>,
    ) -> Result<AttackReport, AttackError> {
        if source >= 5
            && self
                .actor(source)
                .is_some_and(|attacker| attacker.normal_attack == 914)
            && steal_inventory.is_none()
        {
            return Err(AttackError::UnsupportedOnHitEffect);
        }
        let critical = self.roll_physical_critical(source);
        self.resolve_physical_effect_with_notices(
            source,
            target,
            critical,
            true,
            allocate_notice,
            [false; ACTOR_SLOTS],
            &mut |_, _| false,
            steal_inventory,
        )
    }

    /// Native PAL3A `0x4eab8b..0x4eac4f` (`FixFormula(7, 0, target, 0, 0)`):
    /// normal-attack damage estimate from slot 0 (Nan Gonghuang) to `target`, used as
    /// the HP threshold in `CCBRoleState::CanBeImbibeNimbus` (`0x4e0857`).
    fn fix_formula_7_imbibe_threshold(&mut self, target: usize) -> i32 {
        let Some(attacker) = self.actor(0).cloned() else {
            return 0;
        };
        let Some(defender) = self.actor(target).cloned() else {
            return 0;
        };
        let mut delta = physical_base_delta(
            attacker.level,
            self.effective_attack_for_slot(0),
            self.effective_defense_for_slot(target),
            Some(&mut self.rng),
        );
        if attacker.reduced_pattern {
            let offset = (self.rng.next_u15() % 5) as i32;
            let percent = if self.rng.next_u15() % 1024 >= 512 {
                100 + offset
            } else {
                100 - offset
            };
            delta = delta.wrapping_mul(percent - 45) / 100;
        }
        let adjustment = elemental_adjustment(&attacker.element_table, &defender.element_table);
        native_integer(
            (f64::from(delta) * (1.0 - f64::from(0.05f32) * f64::from(adjustment))) as f32,
        )
        .abs()
    }

    /// Native PAL3A `CCBRoleState::CanBeImbibeNimbus` (`0x4e0857..0x4e08b0`):
    /// returns `true` when `slot` is an alive, non-boss enemy whose current HP is at or
    /// below `abs(FixFormula(7, 0, slot, 0, 0))`.
    pub fn can_be_imbibe_nimbus(&mut self, slot: usize) -> bool {
        if self.game != crate::GameType::PAL3A || !(5..ACTOR_SLOTS).contains(&slot) {
            return false;
        }
        let Some(actor) = self.actor(slot) else {
            return false;
        };
        if !actor.vitals.enabled
            || actor.vitals.removed
            || actor.vitals.current.hp <= 0
            || actor.is_boss
        {
            return false;
        }
        let hp = actor.vitals.current.hp;
        hp <= self.fix_formula_7_imbibe_threshold(slot)
    }

    /// Native PAL3A `CCBStage::HandleImbibeNimbus` (`0x4f2af1..0x4f2e0f`):
    /// invoked exclusively when slot 0 (Nan Gonghuang) casts skill `0x1006` (`4102`, 摄灵法阵).
    /// Scans enemy slots `5..11`; each enemy passing `CanBeImbibeNimbus` with a positive
    /// `CheckRoleNimbus` spirit sum feeds its 5-element table into the Five-Spirit Wheel,
    /// queues a flying-orb event, and is instantly defeated (`ChangeRoleHP(slot, -hp)`).
    fn execute_pal3a_imbibe_nimbus(
        &mut self,
        visible: [bool; ACTOR_SLOTS],
        publish: &mut impl FnMut(usize, ResourceNotice) -> bool,
    ) -> Vec<(usize, [i32; 5])> {
        if self.game != crate::GameType::PAL3A {
            return Vec::new();
        }
        let mut absorbed = Vec::new();
        for slot in 5..ACTOR_SLOTS {
            if !self.can_be_imbibe_nimbus(slot) {
                continue;
            }
            let Some((hp, elements)) = self.actors[slot].as_ref().map(|actor| {
                (
                    actor.vitals.current.hp,
                    actor.element_table.map(|word| i32::from(word as i16)),
                )
            }) else {
                continue;
            };
            if elements.iter().sum::<i32>() <= 0 {
                continue;
            }
            self.absorb_enemy_five_wheel_spirits(elements);
            self.pending_imbibe_events.push((slot, elements));
            self.apply_hp_with_notices(slot, -hp, 0, visible[slot], publish);
            self.actors[slot].as_mut().unwrap().imbibed_nimbus = true;
            absorbed.push((slot, elements));
        }
        absorbed
    }

    /// Public entry point for PAL3A `ImbibeNimbus` (`0x4f2af1`, skill `0x1006`).
    pub fn resolve_pal3a_imbibe_nimbus(&mut self) -> Vec<(usize, [i32; 5])> {
        self.execute_pal3a_imbibe_nimbus([false; ACTOR_SLOTS], &mut |_, _| false)
    }

    /// Native `0x4ef7e0(source, target, false)` physical damage calculation.
    fn calc_physical_damage_4ef7e0(&mut self, source: usize, target: usize) -> i32 {
        let Some(attacker) = self.actor(source).cloned() else {
            return 0;
        };
        let Some(defender) = self.actor(target).cloned() else {
            return 0;
        };
        if defender.vitals.invulnerable {
            return 0;
        }
        let mut delta = physical_base_delta(
            attacker.level,
            self.effective_attack_for_slot(source),
            self.effective_defense_for_slot(target),
            Some(&mut self.rng),
        );
        if attacker.reduced_pattern {
            let offset = (self.rng.next_u15() % 5) as i32;
            let percent = if self.rng.next_u15() % 1024 >= 512 {
                100 + offset
            } else {
                100 - offset
            };
            delta = delta.wrapping_mul(percent - 45) / 100;
        }
        let adjustment = elemental_adjustment(&attacker.element_table, &defender.element_table);
        delta = native_integer(
            (f64::from(delta) * (1.0 - f64::from(0.05f32) * f64::from(adjustment))) as f32,
        );
        if source < 5 && attacker.hit_divisor > 1 {
            delta /= attacker.hit_divisor;
        }
        if attacker.double_damage {
            delta = delta.wrapping_mul(2);
        }
        if delta >= 0 {
            delta = (self.rng.next_u15() % 5 + 1) as i32;
        }
        delta
    }

    /// Native `0x4f0360` (`SelectCombinedTargets`) + `0x4ef16e` (`ApplyResources` case `0x10e`)
    /// + `0x4f2800` (`CalcCombinedDamage`).
    pub fn resolve_combined_action(
        &mut self,
        source: usize,
        combined_id: u32,
        initial_target: Option<usize>,
        visible: [bool; ACTOR_SLOTS],
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<CombinedActionReport, SpellError> {
        let plan = self.plan_combined_action(combined_id, initial_target, data)?;
        Ok(self.apply_combined_action(source, plan, visible, &mut |_, _| true))
    }

    pub(super) fn plan_combined_action(
        &self,
        combined_id: u32,
        initial_target: Option<usize>,
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<CombinedActionPlan, SpellError> {
        let (game, rule) = self
            .combined_actions
            .as_ref()
            .and_then(|(g, rules)| {
                rules
                    .iter()
                    .find(|r| r.id == combined_id)
                    .map(|r| (*g, r.clone()))
            })
            .or_else(|| {
                data.combined_actions()
                    .iter()
                    .find(|r| r.id == combined_id)
                    .map(|r| (data.game(), r.clone()))
            })
            .ok_or(SpellError::UnknownSpell)?;

        let is_alive = |slot: usize| {
            self.actor(slot).is_some_and(|actor| {
                actor.vitals.enabled && !actor.vitals.removed && actor.vitals.current.hp > 0
            })
        };

        // Native `0x4f0360` (`SelectCombinedTargets`):
        // 0 = single ally, 1 = all living allies, 2 = single enemy (fallback boss/highest HP), 3 = all living enemies.
        let targets: Vec<usize> = match rule.target_mode {
            0 => initial_target
                .filter(|&t| t < 5 && is_alive(t))
                .into_iter()
                .collect(),
            1 => (0..5).filter(|&t| is_alive(t)).collect(),
            2 => {
                let picked =
                    initial_target.filter(|&t| (5..ACTOR_SLOTS).contains(&t) && is_alive(t));
                let target = picked.or_else(|| {
                    // Both retail selectors stop at the first boss, and only
                    // replace a non-boss fallback on strictly greater HP.
                    let mut best = None;
                    let mut best_hp = 0;
                    for slot in (5..ACTOR_SLOTS).filter(|&slot| is_alive(slot)) {
                        let actor = self.actor(slot).unwrap();
                        if actor.is_boss {
                            return Some(slot);
                        }
                        if actor.vitals.current.hp > best_hp {
                            best = Some(slot);
                            best_hp = actor.vitals.current.hp;
                        }
                    }
                    best
                });
                target.into_iter().collect()
            }
            3 => (5..ACTOR_SLOTS).filter(|&t| is_alive(t)).collect(),
            _ => vec![],
        };

        let mut participants = Vec::with_capacity(rule.roles.len());
        for (index, &role) in rule.roles.iter().enumerate() {
            if role == 0 {
                continue;
            }
            if let Some(slot) = Self::combined_role_slot(game, role) {
                if self.actor(slot).is_some_and(|actor| {
                    Self::combined_participant_available(actor, index, rule.conditions[index])
                }) && !participants.contains(&slot)
                {
                    participants.push(slot);
                }
            }
        }

        Ok(CombinedActionPlan {
            game,
            rule,
            participants,
            targets,
        })
    }

    pub(super) fn apply_combined_action(
        &mut self,
        source: usize,
        plan: CombinedActionPlan,
        visible: [bool; ACTOR_SLOTS],
        publish: &mut impl FnMut(usize, ResourceNotice) -> bool,
    ) -> CombinedActionReport {
        let CombinedActionPlan {
            game,
            rule,
            participants,
            targets,
        } = plan;
        let mut report_targets = Vec::with_capacity(targets.len());
        for target in targets {
            if self
                .actor(target)
                .is_none_or(|actor| actor.vitals.removed || !actor.vitals.enabled)
            {
                continue;
            }
            let calc_amount = |this: &mut Self| -> i32 {
                // Both native combined physical terms return zero for state 21.
                if this.actor(target).unwrap().physical_barrier {
                    return 0;
                }
                let mut total: i32 = 0;
                for &role in &rule.roles {
                    if role == 0 {
                        continue;
                    }
                    if let Some(slot) = Self::combined_role_slot(game, role) {
                        total = total.wrapping_add(this.calc_physical_damage_4ef7e0(slot, target));
                    }
                }
                if game == crate::GameType::PAL3A {
                    // Native PAL3A `0x4e3c3b..0x4e3c65`: when `+0x278 > 0`, multiply by
                    // `round_ties_even(damage_percent * 0.01f)`; otherwise keep `×1`.
                    if rule.damage_percent > 0 {
                        let scale = native_integer((rule.damage_percent as f32) * 0.01f32);
                        total = total.wrapping_mul(scale);
                    }
                } else {
                    total = total.wrapping_mul(2);
                }
                // Native `0x4f2861..0x4f28fb`: ±10% variance via `round_ties_even(total * 0.1)`.
                let span = native_integer((total as f32) * 0.1f32).abs();
                if span != 0 {
                    let delta = (this.rng.next_u15() as i32) % span;
                    let sign = this.rng.next_u15() & 0x3ff;
                    if sign >= 512 {
                        total = total.wrapping_add(delta);
                    } else {
                        total = total.wrapping_sub(delta);
                    }
                }
                total.abs()
            };

            let resource_delta = |this: &mut Self, resource| {
                let amount = rule.amounts[resource];
                if amount == 0 && game != crate::GameType::PAL3A {
                    0
                } else {
                    let magnitude = calc_amount(this);
                    if amount > 0 {
                        magnitude
                    } else {
                        magnitude.wrapping_neg()
                    }
                }
            };
            let delta = resource_delta(self, 0);
            let hp_change = if delta != 0 {
                self.apply_hp_with_notices(target, delta, source as i32, visible[target], publish)
            } else {
                0
            };
            let delta = resource_delta(self, 1);
            let qi_change = if delta != 0 {
                self.actors[target]
                    .as_mut()
                    .unwrap()
                    .vitals
                    .change_qi_with_notices(delta, visible[target], |n| publish(target, n))
            } else {
                0
            };
            let delta = resource_delta(self, 2);
            let mp_change = if delta != 0 {
                self.actors[target]
                    .as_mut()
                    .unwrap()
                    .vitals
                    .change_mp_with_notices(delta, visible[target], |n| publish(target, n))
            } else {
                0
            };
            if game == crate::GameType::PAL3A {
                // 0x4e0ba4/0x4e0ea4 computes all 12 entries before dispatch.
                // Indices 3 through 11 discard the result but still advance combat RNG.
                for _ in 3..12 {
                    calc_amount(self);
                }
            }
            report_targets.push(CombinedTargetReport {
                target,
                hp_change,
                qi_change,
                mp_change,
            });
        }
        CombinedActionReport {
            combined_id: rule.id,
            target_mode: rule.target_mode,
            participants,
            targets: report_targets,
        }
    }

    fn roll_physical_critical(&mut self, source: usize) -> bool {
        let luck = self.actor(source).unwrap().effective_luck();
        let chance = if luck > 0 {
            (f64::from(luck / 2).sqrt() * 10.0) as i32
        } else {
            0
        };
        self.roll_percent(chance)
    }

    fn resolve_physical_effect_with_notices(
        &mut self,
        source: usize,
        target: usize,
        critical: bool,
        target_at_rest: bool,
        allocate_notice: &mut impl FnMut() -> bool,
        visible: [bool; ACTOR_SLOTS],
        publish: &mut impl FnMut(usize, ResourceNotice) -> bool,
        steal_inventory: Option<(
            &mut crate::openpal3::states::inventory::InventoryState,
            &StatsData,
        )>,
    ) -> Result<AttackReport, AttackError> {
        let attacker = self.actor(source).ok_or(AttackError::InvalidActor)?.clone();
        let defender = self
            .actor(target)
            .ok_or(AttackError::InvalidTarget)?
            .clone();
        let mut report = AttackReport {
            outcome: AttackOutcome::Blocked,
            critical,
            evaded: false,
            reflected: false,
            protected: false,
            recipient: None,
            hp_change: 0,
            qi_change: 0,
            theft: None,
            stolen_player_item: None,
        };
        if !defender.vitals.enabled || defender.physical_barrier {
            return Ok(report);
        }
        // PAL3 0x4f0b0c / PAL3A 0x4e21ae check rest at the hit marker,
        // after the critical roll but before evasion, damage or on-hit procs.
        if !target_at_rest {
            report.outcome = AttackOutcome::Miss;
            publish(
                target,
                ResourceNotice {
                    kind: super::resource_feedback::FeedbackKind::Miss,
                    duration: 1.,
                },
            );
            return Ok(report);
        }
        // Native enemies do not make the party's speed-based evasion roll.
        let mut evaded = target < 5
            && self.roll_percent(
                defender
                    .effective_speed()
                    .wrapping_sub(attacker.effective_speed())
                    .wrapping_mul(5)
                    .max(0),
            );
        if defender.cannot_evade || defender.sleep || defender.reflect {
            evaded = false;
        }
        report.evaded = evaded;
        let mut delta = self.calc_physical_damage_4ef7e0(source, target);
        if evaded || delta >= 0 {
            report.outcome = AttackOutcome::Miss;
            return Ok(report);
        }
        report.outcome = AttackOutcome::Hit;
        if critical {
            delta = native_integer((f64::from(delta) * f64::from(1.3f32)) as f32);
            let bonus = native_integer(
                (f64::from(delta) * f64::from(attacker.critical_bonus_percent) * f64::from(0.01f32))
                    as f32,
            );
            delta = delta.wrapping_add(bonus);
        }
        // This draw occurs on every ordinary hit, even without a counter ability.
        let reflected = defender.reflect || (self.rng.next_u15() % 1024 < 41 && defender.counter);
        report.reflected = reflected;
        // Native 0x4f0ce8..0x4f0d18: when Protect (`援护`, 0x4eed60/0x4eee60) is
        // active for the attacked heroine, slot 0 intercepts the hit, absorbs the
        // HP damage (recipient = 0), and grants +1 favor (0x4f34e0) to `target`.
        let protected = !reflected && source >= 5 && self.can_protect_role(target);
        report.protected = protected;
        let recipient = if reflected {
            source
        } else if protected {
            0
        } else {
            target
        };
        report.recipient = Some(recipient);
        if !reflected
            && !protected
            && self
                .timeline
                .meter(target)
                .is_some_and(|meter| meter.preparing && meter.action < READY_THRESHOLD)
        {
            self.timeline.cancel_action(target);
        }
        report.hp_change = self.apply_hp_with_notices(
            recipient,
            delta,
            if reflected { target } else { source } as i32,
            visible[recipient],
            publish,
        );
        if protected && target < 5 {
            self.favor_deltas[target] = self.favor_deltas[target].wrapping_add(1);
            if let Some(actor) = self.actors[target].as_mut() {
                actor.favor = actor.favor.wrapping_add(1).clamp(0, 999);
            }
        }
        if !reflected {
            if recipient < 5 {
                let actor = self.actors[recipient].as_mut().unwrap();
                let before = actor.vitals.current.qi;
                actor.vitals.change_qi(attacker.qi_gain);
                report.qi_change = actor.vitals.current.qi.wrapping_sub(before);
            }
            if source >= 5 {
                // Native 0x4f0e3f -> 0x4f1cc0 + 0x4f98b0 mode 4 (0x4f9f1f):
                // consumes RNG even when IDs 922..925/929 have no additional
                // effect. Uses target luck, not the case-3 party-level formula.
                let chance = attacker
                    .effective_luck()
                    .wrapping_sub(defender.effective_luck())
                    .wrapping_add(5);
                if self.roll_percent(chance) {
                    report.stolen_player_item = self.apply_enemy_normal_attack_proc(
                        source,
                        recipient,
                        attacker.normal_attack,
                        steal_inventory,
                    );
                }
            } else {
                // Native 0x4f0e4b -> 0x4f2560: party weapon on-hit status procs.
                // Scans indices 0..23 in order and stops at the first successful
                // proc (`SetRoleState(target, i + 1, true, true)`).
                for (index, &chance) in attacker.weapon_on_hit_chances.iter().enumerate() {
                    if chance > 0 && self.roll_percent(i32::from(chance)) {
                        self.apply_native_state(recipient, (index + 1) as u8);
                        break;
                    }
                }
            }
            if self.roll_percent(attacker.steal_chance_percent) {
                let theft = self.actors[target]
                    .as_mut()
                    .unwrap()
                    .steal_pool
                    .take(&mut self.rng, allocate_notice);
                if theft.money != 0 {
                    self.apply_battle_wallet_delta(theft.money);
                }
                report.theft = Some(theft);
            }
            // Native PAL3A `0x4e24ae..0x4e24f4`: enemy `7811` (`0x1e83`) immediately escapes
            // when hit by a normal physical attack (`delta <= 0`, sets `[actor + 0x62c] = 1`
            // and queues stage task `0x16` flee).
            if self.game == crate::GameType::PAL3A
                && delta <= 0
                && recipient >= 5
                && let Some(defender) = self.actors[recipient].as_mut()
                && defender.role_id == Some(7811)
            {
                defender.escaped = true;
                defender.vitals.enabled = false;
                defender.vitals.removed = true;
                defender.vitals.current.hp = 0;
                defender.death_credit = None;
                self.pending_deaths[recipient] = false;
                self.timeline.reset_progress(recipient);
            }
        }
        Ok(report)
    }

    /// Native `CCBRoleState::CanAttackBackRole` (`PAL3 0x4f0220` / `PAL3A 0x4e1a03`):
    /// - Enemy (`5..11`) attacking Party (`0..5`): if attacker lacks `can_reach_back`
    ///   (`+0x28a || +0x28b`) and target stands on the back formation tile
    ///   (`five_lineup_counter_element(ground_element)`), blocked while any alive
    ///   party member stands on center tile `6`.
    /// - Party (`0..5`) attacking Enemy (`5..11`): if attacker lacks `can_reach_back`
    ///   and target is back-center enemy slot `6`, blocked while front-center enemy
    ///   slot `10` is enabled, not removed, and alive (`hp > 0`).
    pub fn can_attack_back_role(&self, source: usize, target: usize) -> bool {
        Self::can_attack_back_role_in_actors(&self.actors, self.ground_element, source, target)
    }

    pub(super) fn physical_target_present(&self, target: usize) -> bool {
        self.actor(target).is_some_and(|actor| {
            actor.vitals.enabled && !actor.vitals.removed && !actor.escaped && !actor.imbibed_nimbus
        })
    }

    /// Retail PAL3 0x4ef980 / PAL3A 0x4e1374 expand the selected side once.
    /// Back-role admission applies to the anchor, not to secondary hits.
    pub(super) fn physical_attack_mask(&self, source: usize, anchor: usize) -> [bool; ACTOR_SLOTS] {
        let attacker = self.actor(source).unwrap();
        let target = self.actor(anchor).unwrap();
        // Party rows and columns use the rotated stage tables, not actor slot order.
        let party_lines = match self.ground_element {
            1 => [4, 3, 2, 5, 1],
            2 => [3, 5, 4, 1, 2],
            3 => [1, 2, 5, 4, 3],
            4 => [5, 1, 3, 2, 4],
            5 => [2, 4, 1, 3, 5],
            _ => [0; 5],
        };
        let [a, b, c, d, e] = party_lines;
        std::array::from_fn(|slot| {
            if slot == anchor {
                return true;
            }
            if (slot < 5) != (anchor < 5) || slot == source || !self.physical_target_present(slot) {
                return false;
            }
            let candidate = self.actor(slot).unwrap();
            if candidate.vitals.current.hp <= 0 {
                return false;
            }
            match (attacker.attack_pattern, anchor) {
                (AttackPattern::Single, _) => false,
                (AttackPattern::Row, 5 | 7 | 10) => matches!(slot, 5 | 7 | 10),
                (AttackPattern::Row, 8 | 9) => matches!(slot, 8 | 9),
                (AttackPattern::Row, 6) => false,
                (AttackPattern::Column, 5 | 8) => matches!(slot, 5 | 8),
                (AttackPattern::Column, 6 | 10) => matches!(slot, 6 | 10),
                (AttackPattern::Column, 7 | 9) => matches!(slot, 7 | 9),
                (pattern, _) if a != 0 => {
                    let matches_line = |line: &[i32]| {
                        line.contains(&target.formation) && line.contains(&candidate.formation)
                    };
                    match pattern {
                        AttackPattern::Row => matches_line(&[a, b]) || matches_line(&[c, d, 6]),
                        AttackPattern::Column => {
                            matches_line(&[a, c]) || matches_line(&[6, e]) || matches_line(&[b, d])
                        }
                        AttackPattern::Single => false,
                    }
                }
                _ => false,
            }
        })
    }

    pub(super) fn can_attack_back_role_in_actors(
        actors: &[Option<PhysicalActor>; ACTOR_SLOTS],
        ground_element: u8,
        source: usize,
        target: usize,
    ) -> bool {
        if (5..ACTOR_SLOTS).contains(&source) && target < 5 {
            let Some(attacker) = actors[source].as_ref() else {
                return true;
            };
            if attacker.can_reach_back {
                return true;
            }
            let back_tile = i32::from(Self::five_lineup_counter_element(ground_element));
            let Some(defender) = actors[target].as_ref() else {
                return true;
            };
            if back_tile != 0 && defender.formation == back_tile {
                let front_blocker = actors[..5].iter().flatten().any(|ally| {
                    ally.vitals.enabled
                        && !ally.vitals.removed
                        && ally.vitals.current.hp > 0
                        && ally.formation == 6
                });
                if front_blocker {
                    return false;
                }
            }
            return true;
        }
        if source < 5 && (5..ACTOR_SLOTS).contains(&target) {
            let Some(attacker) = actors[source].as_ref() else {
                return true;
            };
            if attacker.can_reach_back || target != 6 {
                return true;
            }
            if let Some(front_enemy) = actors[10].as_ref() {
                if front_enemy.vitals.enabled
                    && !front_enemy.vitals.removed
                    && front_enemy.vitals.current.hp > 0
                {
                    return false;
                }
            }
        }
        true
    }

    pub(super) fn validate_physical(
        &self,
        source: usize,
        target: usize,
    ) -> Result<(), AttackError> {
        let attacker = self.actor(source).ok_or(AttackError::InvalidActor)?;
        let defender = self.actor(target).ok_or(AttackError::InvalidTarget)?;
        if !attacker.vitals.enabled || attacker.vitals.removed || attacker.vitals.current.hp <= 0 {
            return Err(AttackError::InvalidActor);
        }
        if source == target
            || ((source < 5) == (target < 5) && !attacker.chaos)
            || defender.vitals.current.hp <= 0
            || defender.vitals.removed
        {
            return Err(AttackError::InvalidTarget);
        }
        self.validate_effect_pair(source, target)
    }

    /// HP/poison enemy spell effect stage (native 0x4f1070), not command preparation.
    /// Explicit target masks remain stable through death and movement. Costs are
    /// paid once after all targets, including when every single-target hit misses.
    pub fn resolve_enemy_spell(
        &mut self,
        source: usize,
        profile: &EnemyAiProfile,
        spell_id: u32,
        targets: SpellTargets,
        at_rest: [bool; ACTOR_SLOTS],
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<SpellReport, SpellError> {
        self.validate_enemy_spell(source, profile, spell_id, targets, data, true)?;
        self.resolve_enemy_spell_packet(source, profile, spell_id, targets, at_rest, data)
    }

    pub(super) fn validate_enemy_spell(
        &self,
        source: usize,
        profile: &EnemyAiProfile,
        spell_id: u32,
        targets: SpellTargets,
        data: &crate::openpal3::loaders::stats::StatsData,
        admission: bool,
    ) -> Result<Vec<usize>, SpellError> {
        let caster = self.actor(source).ok_or(SpellError::InvalidActor)?;
        if source < 5
            || (admission
                && (!caster.vitals.enabled
                    || caster.vitals.removed
                    || caster.vitals.current.hp <= 0))
        {
            return Err(SpellError::InvalidActor);
        }
        if !profile.spells.contains(&spell_id)
            && !(profile
                .spells
                .iter()
                .any(|&id| super::ai::is_remapped_enemy_spell(id, data.game()))
                && super::ai::ENEMY_7711_REMAPPED_SPELLS.contains(&spell_id))
            && !(profile.role_id == 739 && spell_id == 7709)
        {
            return Err(SpellError::NotOwned);
        }
        self.validate_spell_effect(source, spell_id, targets, data, admission)
    }

    /// Owned party HP-spell effects, not command selection or preparation.
    /// Use credit is battle-local until settlement and never promotes rank here.
    pub fn resolve_player_spell(
        &mut self,
        source: usize,
        spell_id: u32,
        targets: SpellTargets,
        at_rest: [bool; ACTOR_SLOTS],
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<SpellReport, SpellError> {
        self.validate_player_spell(source, spell_id, targets, data, true)?;
        self.resolve_player_spell_packet(source, spell_id, targets, at_rest, data)
    }

    pub(super) fn validate_player_spell(
        &self,
        source: usize,
        spell_id: u32,
        targets: SpellTargets,
        data: &crate::openpal3::loaders::stats::StatsData,
        admission: bool,
    ) -> Result<Vec<usize>, SpellError> {
        if source >= 5 || self.actor(source).is_none() {
            return Err(SpellError::InvalidActor);
        }
        if self
            .party_magic()
            .and_then(|magic| magic.progress(source as i32, spell_id))
            .is_none()
        {
            return Err(SpellError::NotOwned);
        }
        let spell = data.magic(spell_id).ok_or(SpellError::UnknownSpell)?;
        if !spell.usable_by[source] || !spell.elements.contains(&true) {
            return Err(SpellError::NotOwned);
        }
        if self.is_spell_forbidden_by_five_lineup(source, spell.elements) {
            return Err(SpellError::ForbiddenByField);
        }
        let is_ally_spell = matches!(spell.kind, 1 | 3);
        let unsupported_player_conditions = if is_ally_spell {
            !matches!(spell.conditions[24], 0 | 2)
                || spell.conditions[..5]
                    .iter()
                    .any(|&value| !matches!(value, 0 | 2))
                || spell.conditions[5..24]
                    .iter()
                    .any(|&value| !matches!(value, 0..=2))
        } else {
            spell.conditions[..5].iter().any(|&value| value != 0)
                || spell.conditions[5..24]
                    .iter()
                    .any(|&value| !matches!(value, 0..=2))
                || spell.conditions[24] != 0
        };
        if unsupported_player_conditions {
            return Err(SpellError::UnsupportedConditions);
        }
        self.validate_spell_effect(source, spell_id, targets, data, admission)
    }

    pub(super) fn validate_player_spell_packet(
        &self,
        source: usize,
        spell_id: u32,
        targets: SpellTargets,
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<Vec<usize>, SpellError> {
        let caster = self.actor(source).ok_or(SpellError::InvalidActor)?;
        if !caster.vitals.enabled || caster.vitals.removed || caster.vitals.current.hp <= 0 {
            return Err(SpellError::InvalidActor);
        }
        // A confirmed packet's 514870 initialization does not recheck MP.
        self.validate_player_spell(source, spell_id, targets, data, false)
    }

    fn validate_spell_effect(
        &self,
        source: usize,
        spell_id: u32,
        targets: SpellTargets,
        data: &crate::openpal3::loaders::stats::StatsData,
        admission: bool,
    ) -> Result<Vec<usize>, SpellError> {
        let caster = self.actor(source).ok_or(SpellError::InvalidActor)?;
        if admission
            && (!caster.vitals.enabled || caster.vitals.removed || caster.vitals.current.hp <= 0)
        {
            return Err(SpellError::InvalidActor);
        }
        let spell = data.magic(spell_id).ok_or(SpellError::UnknownSpell)?;
        // Native PAL3A `0x508c36` / `0x5091d7` -> `ProcSetBFA` (`0x4f2e12`):
        // BFA spells (`0x108..=0x10c`) are arena-wide field-element shifts (`kind=0, target_mode=0`).
        if self.game == crate::GameType::PAL3A && (0x108..=0x10c).contains(&spell_id) {
            if admission && caster.vitals.current.mp < spell.mp_cost {
                return Err(SpellError::InsufficientMp);
            }
            if caster.unsupported_equipment {
                return Err(SpellError::UnsupportedEquipment);
            }
            return Ok(Vec::new());
        }
        if !matches!((spell.kind, spell.target_mode), (1 | 3, 1 | 2) | (2, 3 | 4)) {
            return Err(SpellError::UnsupportedKind);
        }
        let is_ally_spell = matches!(spell.kind, 1 | 3);
        let can_revive = is_ally_spell && spell.conditions[24] == 2;
        if (spell.conditions[24] != 0 && !can_revive)
            || spell.conditions[..24]
                .iter()
                .any(|&value| !matches!(value, 0..=2))
        {
            return Err(SpellError::UnsupportedConditions);
        }
        let has_condition_effect =
            spell.conditions[..24].iter().any(|&value| value != 0) || can_revive;
        let has_special_effect = matches!(spell.spec_effect, 1 | 2 | 25 | 29);
        let invalid_resources = if is_ally_spell {
            spell.resource_amounts[0] < 0
                || !matches!(spell.resource_modes[0], 0..=2)
                || (spell.resource_amounts[0] == 0
                    && spell.resource_modes[0] != 2
                    && !has_condition_effect
                    && !has_special_effect)
                || spell.resource_amounts[1..].iter().any(|&value| value != 0)
        } else {
            spell.resource_amounts[0] > 0
                || spell.resource_modes[0] != 0
                || spell.resource_amounts[1..].iter().any(|&value| value != 0)
        };
        if invalid_resources {
            return Err(SpellError::UnsupportedResources);
        }
        if spell.prerequisite != -1 {
            return Err(SpellError::UnsupportedPrerequisite);
        }
        if admission && caster.vitals.current.mp < spell.mp_cost {
            return Err(SpellError::InsufficientMp);
        }
        if caster.unsupported_equipment {
            return Err(SpellError::UnsupportedEquipment);
        }
        let selected: Vec<_> = match (spell.target_mode, targets) {
            (1 | 3, SpellTargets::Single(target)) => vec![target],
            (2 | 4, SpellTargets::Group(mask)) => mask
                .into_iter()
                .enumerate()
                .filter_map(|(slot, selected)| selected.then_some(slot))
                .collect(),
            _ => return Err(SpellError::InvalidTarget),
        };
        for &target in &selected {
            let actor = self.actor(target).ok_or(SpellError::InvalidTarget)?;
            let same_side = (source < 5) == (target < 5);
            if (is_ally_spell && !same_side) || (spell.kind == 2 && same_side) {
                return Err(SpellError::InvalidTarget);
            }
            if is_ally_spell
                && (actor.vitals.removed
                    || (!can_revive && (!actor.vitals.enabled || actor.vitals.current.hp <= 0)))
            {
                return Err(SpellError::InvalidTarget);
            }
            if actor.unsupported_equipment {
                return Err(SpellError::UnsupportedEquipment);
            }
        }
        Ok(selected)
    }

    /// Native 0x4f2750 (`ApplyItem`) + 0x4f2310 (`ApplyItemSpecial` -> `0x4f1fa0`) +
    /// 0x4ef4a0 (`ApplyConditions`) + 0x4eef20 (`ApplyResources`) for battle-usable
    /// recovery (`category == 1`) and attack (`category == 2`) items.
    pub fn validate_player_item(
        &self,
        source: usize,
        item_id: u32,
        targets: SpellTargets,
        inventory: &crate::openpal3::states::inventory::InventoryState,
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<Vec<usize>, SpellError> {
        if source >= 5 {
            return Err(SpellError::InvalidActor);
        }
        let caster = self.actor(source).ok_or(SpellError::InvalidActor)?;
        if !caster.vitals.enabled || caster.vitals.removed || caster.vitals.current.hp <= 0 {
            return Err(SpellError::InvalidActor);
        }
        if caster.unsupported_equipment {
            return Err(SpellError::UnsupportedEquipment);
        }
        if inventory.quantity(item_id) <= 0 {
            return Err(SpellError::NotOwned);
        }
        if is_spirit_bead(item_id) && !self.is_spirit_bead_charged(item_id) {
            return Err(SpellError::NotOwned);
        }
        let item = data.item(item_id).ok_or(SpellError::UnknownSpell)?;
        if item.use_context & 1 == 0
            || !matches!(item.use_kind, 0 | 1 | 2 | 24 | 25 | 27 | 28 | 30)
            || !matches!((item.category, item.use_scope), (1, 1 | 2) | (2, 3 | 4))
        {
            return Err(SpellError::UnsupportedKind);
        }
        let can_revive = item.category == 1 && item.conditions[24] == 2;
        let unsupported_conditions = (item.conditions[24] != 0 && !can_revive)
            || !matches!(item.conditions[25], 0..=2)
            || item.conditions[26..].iter().any(|&v| v != 0)
            || item.conditions[5..24].iter().any(|&v| !matches!(v, 0..=2))
            || if item.category == 1 {
                item.conditions[..5].iter().any(|&v| !matches!(v, 0 | 2))
            } else {
                item.conditions[..5].iter().any(|&v| !matches!(v, 0..=2))
            };
        if unsupported_conditions {
            return Err(SpellError::UnsupportedConditions);
        }
        let has_condition =
            item.conditions[..24].iter().any(|&v| v != 0) || item.conditions[25] != 0 || can_revive;
        let has_resource = (0..3).any(|i| item.amounts[i] != 0 || item.modes[i] == 2);
        let has_special_effect = matches!(item.use_kind, 1 | 2 | 25);
        if item.amounts[3..].iter().any(|&v| v != 0)
            || item.modes[..3].iter().any(|&m| !matches!(m, 0..=2))
            || (!has_resource && !has_condition && !has_special_effect)
        {
            return Err(SpellError::UnsupportedResources);
        }
        let selected: Vec<_> = match (item.use_scope, targets) {
            (1 | 3, SpellTargets::Single(target)) => vec![target],
            (2 | 4, SpellTargets::Group(mask)) => mask
                .into_iter()
                .enumerate()
                .filter_map(|(slot, selected)| selected.then_some(slot))
                .collect(),
            _ => return Err(SpellError::InvalidTarget),
        };
        if selected.is_empty() {
            return Err(SpellError::InvalidTarget);
        }
        for &target in &selected {
            let actor = self.actor(target).ok_or(SpellError::InvalidTarget)?;
            let same_side = target < 5;
            if (item.category == 1 && !same_side) || (item.category == 2 && same_side) {
                return Err(SpellError::InvalidTarget);
            }
            if actor.vitals.removed
                || (!can_revive && (!actor.vitals.enabled || actor.vitals.current.hp <= 0))
            {
                return Err(SpellError::InvalidTarget);
            }
            if actor.unsupported_equipment {
                return Err(SpellError::UnsupportedEquipment);
            }
        }
        Ok(selected)
    }

    pub fn resolve_player_item(
        &mut self,
        source: usize,
        item_id: u32,
        targets: SpellTargets,
        inventory: &mut crate::openpal3::states::inventory::InventoryState,
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<ItemReport, SpellError> {
        self.resolve_player_item_with_notices(
            source,
            item_id,
            targets,
            inventory,
            data,
            [false; ACTOR_SLOTS],
            |_, _| false,
        )
    }

    pub(super) fn resolve_player_item_with_notices(
        &mut self,
        source: usize,
        item_id: u32,
        targets: SpellTargets,
        inventory: &mut crate::openpal3::states::inventory::InventoryState,
        data: &crate::openpal3::loaders::stats::StatsData,
        visible: [bool; ACTOR_SLOTS],
        mut publish: impl FnMut(usize, ResourceNotice) -> bool,
    ) -> Result<ItemReport, SpellError> {
        let selected = self.validate_player_item(source, item_id, targets, inventory, data)?;
        let item = data.item(item_id).unwrap();
        // Native `0x51517a..0x515198`: Spirit Beads (`6119..=6125`) decrement their charge
        // counter (`0x4f7140`) instead of consuming the inventory stack (`0x40cf60`).
        if is_spirit_bead(item_id) {
            let slot = (item_id - 6119) as usize;
            self.spirit_bead_charges[slot] = self.spirit_bead_charges[slot].saturating_sub(1);
        } else {
            inventory.remove_one(item_id);
        }
        let mut report = ItemReport {
            item_id,
            targets: vec![],
            flee_requested: false,
            formations_shuffled: false,
            stolen_player_items: vec![],
        };
        for target in selected {
            // Native `0x4f275e..0x4f2787`: item `0x1856` (`6230`) instantly kills a non-poisoned
            // target (`ChangeRoleHP(target, -99999999, 1, -1)`), bypassing normal item effects.
            if item.id == 0x1856
                && !self.actors[target]
                    .as_ref()
                    .unwrap()
                    .poison
                    .active
                    .contains(&true)
            {
                let hp_change = self.apply_hp_with_notices(
                    target,
                    -99_999_999,
                    -1,
                    visible[target],
                    &mut publish,
                );
                report.targets.push(ItemTargetReport {
                    target,
                    hp_change,
                    qi_change: 0,
                    mp_change: 0,
                    poison_changed: false,
                });
                continue;
            }
            if item.use_kind == 28
                && target < 5
                && let Some(stolen) = self.steal_player_inventory_item(inventory, data)
            {
                report.stolen_player_items.push(stolen);
            }
            // Native `0x4f278e` / PAL3A `0x4e3806` (`ItemSpecAffect` -> `SpecAffect(source, target, item.use_kind)`),
            // executed before `ApplyConditions` (`0x4ef4a0`) and `ApplyResources` (`0x4eef20`).
            let mut poison_changed = self.apply_spec_affect(
                source,
                target,
                item.use_kind,
                data,
                &mut report.flee_requested,
                &mut report.formations_shuffled,
            );
            if item.category == 1 && item.conditions[24] == 2 {
                self.revive_dead_actor(target);
            }
            poison_changed |= self.apply_packet_conditions(target, &item.conditions, false);
            if item.conditions[25] != 0 {
                self.actors[target]
                    .as_mut()
                    .unwrap()
                    .set_poison_immune_condition(item.conditions[25] == 1);
            }

            let caster_heal_bonus = if source < 5 {
                self.actors[source]
                    .as_ref()
                    .map_or(0.0, |a| a.item_heal_bonus_percent)
            } else {
                0.0
            };
            let compute_delta = |mode: u8, amount: i16, current: i32, maximum: i32| -> i32 {
                let mut adjusted = i32::from(amount);
                // Native 0x4ef1c0..0x4ef203: party item_heal_bonus_percent (+0x2b4)
                // scales positive item amounts before mode conversion.
                if adjusted > 0 && caster_heal_bonus != 0.0 {
                    adjusted = adjusted.wrapping_add(native_integer(
                        (f64::from(adjusted) * f64::from(caster_heal_bonus) * f64::from(0.01f32))
                            as f32,
                    ));
                }
                match mode {
                    2 => maximum.saturating_sub(current),
                    1 => ((i64::from(maximum) * i64::from(adjusted)) / 100) as i32,
                    _ => adjusted,
                }
            };

            let (hp_change, hp_return) = if item.amounts[0] != 0 || item.modes[0] == 2 {
                let v = &self.actors[target].as_ref().unwrap().vitals;
                let delta =
                    compute_delta(item.modes[0], item.amounts[0], v.current.hp, v.maximum.hp);
                self.apply_hp_with_nominal(
                    target,
                    delta,
                    source as i32,
                    visible[target],
                    &mut publish,
                )
            } else {
                (0, 0)
            };
            let qi_change = if item.amounts[1] != 0 || item.modes[1] == 2 {
                let actor = self.actors[target].as_mut().unwrap();
                let delta = compute_delta(
                    item.modes[1],
                    item.amounts[1],
                    actor.vitals.current.qi,
                    actor.vitals.maximum.qi,
                );
                actor
                    .vitals
                    .change_qi_with_notices(delta, visible[target], |n| publish(target, n))
            } else {
                0
            };
            let mp_change = if item.amounts[2] != 0 || item.modes[2] == 2 {
                let actor = self.actors[target].as_mut().unwrap();
                let delta = compute_delta(
                    item.modes[2],
                    item.amounts[2],
                    actor.vitals.current.mp,
                    actor.vitals.maximum.mp,
                );
                actor.vitals.change_mp_with_notices(
                    delta,
                    self.game == crate::GameType::PAL3A && visible[target],
                    |n| publish(target, n),
                )
            } else {
                0
            };
            self.queue_recovery_audio(hp_return, mp_change);
            report.targets.push(ItemTargetReport {
                target,
                hp_change,
                qi_change,
                mp_change,
                poison_changed,
            });
        }
        Ok(report)
    }

    /// Native 0x4f1420 (`ExecuteSkill`) + 0x4f2690 (`ApplySkill`) + 0x4eef20 (`ApplyResources`
    /// cmd 0x104) + 0x4f7200 (prerequisite check) + 0x4f2910 (Qi/MP/money/item cost deduction)
    /// for owned `kind == 0` skills.
    pub fn validate_player_skill(
        &self,
        source: usize,
        skill_id: u32,
        targets: SpellTargets,
        inventory: Option<&crate::openpal3::states::inventory::InventoryState>,
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<Vec<usize>, SpellError> {
        if source >= 5 {
            return Err(SpellError::InvalidActor);
        }
        let caster = self.actor(source).ok_or(SpellError::InvalidActor)?;
        if !caster.vitals.enabled || caster.vitals.removed || caster.vitals.current.hp <= 0 {
            return Err(SpellError::InvalidActor);
        }
        if caster.unsupported_equipment {
            return Err(SpellError::UnsupportedEquipment);
        }
        let magic = self.party_magic().ok_or(SpellError::NotOwned)?;
        if magic.progress(source as i32, skill_id).is_none() {
            return Err(SpellError::NotOwned);
        }
        let def = data.magic(skill_id).ok_or(SpellError::UnknownSpell)?;
        if def.kind != 0 || !def.usable_by[source] {
            return Err(SpellError::UnsupportedKind);
        }
        if !matches!(def.target_mode, 1..=4) {
            return Err(SpellError::UnsupportedKind);
        }
        // Native PAL3A `0x4ea3c3` + `0x4e8515`: skill `4308` (`0x10d4`, 朱仙变) cannot be recast
        // while slot 2 is already transformed, and requires full Qi (`qi >= max_qi`).
        if def.id == 0x10d4 {
            if source == 2 && caster.transformed {
                return Err(SpellError::InvalidActor);
            }
            if caster.vitals.current.qi < caster.vitals.maximum.qi
                || caster.vitals.current.mp < def.mp_cost
            {
                return Err(SpellError::InsufficientMp);
            }
        } else if caster.vitals.current.qi < def.qi_cost || caster.vitals.current.mp < def.mp_cost {
            return Err(SpellError::InsufficientMp);
        }
        // Native 0x4f7200: prerequisite affordability check.
        match def.prerequisite {
            ..=-1 | 11..=15 => {}
            0 => {
                if caster.vitals.current.hp < def.prerequisite_value {
                    return Err(SpellError::InsufficientMp);
                }
            }
            1 => {
                if caster.vitals.current.qi < def.prerequisite_value {
                    return Err(SpellError::InsufficientMp);
                }
            }
            2 => {
                if caster.vitals.current.mp < def.prerequisite_value {
                    return Err(SpellError::InsufficientMp);
                }
            }
            3 => {
                if self.effective_attack_for_slot(source) < def.prerequisite_value {
                    return Err(SpellError::InsufficientMp);
                }
            }
            4 => {
                if self.effective_defense_for_slot(source) < def.prerequisite_value {
                    return Err(SpellError::InsufficientMp);
                }
            }
            5 => {
                if caster.favor < def.prerequisite_value {
                    return Err(SpellError::InsufficientMp);
                }
            }
            6 => {
                if caster.experience < def.prerequisite_value {
                    return Err(SpellError::InsufficientMp);
                }
            }
            7 => {
                if caster.effective_speed() < def.prerequisite_value {
                    return Err(SpellError::InsufficientMp);
                }
            }
            8 => {
                if caster.effective_luck() < def.prerequisite_value {
                    return Err(SpellError::InsufficientMp);
                }
            }
            9 => {
                if caster.level < def.prerequisite_value {
                    return Err(SpellError::InsufficientMp);
                }
            }
            10 => {
                if self.money < def.prerequisite_value {
                    return Err(SpellError::InsufficientMp);
                }
                let is_money_heal = (self.game != crate::GameType::PAL3A && def.id == 0x1006)
                    || (self.game == crate::GameType::PAL3A && def.id == 0x100a);
                if is_money_heal {
                    let alive_party = (0..5)
                        .filter(|&slot| {
                            self.actor(slot).is_some_and(|a| {
                                a.vitals.enabled && !a.vitals.removed && a.vitals.current.hp > 0
                            })
                        })
                        .count() as i32;
                    let slot0_level = self.actor(0).map_or(0, |a| a.level);
                    let required = (slot0_level + 20) * alive_party * 2;
                    if self.money < required {
                        return Err(SpellError::InsufficientMp);
                    }
                } else if self.game != crate::GameType::PAL3A
                    && def.id == 0x10d1
                    && self.money < 1000
                {
                    return Err(SpellError::InsufficientMp);
                } else if self.game == crate::GameType::PAL3A
                    && def.id == 0x106e
                    && self.money < 3000
                {
                    // Native PAL3A `0x4e8432..0x4e8443`: skill `4206` (`0x106e`) requires >= 3000 money.
                    return Err(SpellError::InsufficientMp);
                }
            }
            16 => {
                let inv = inventory.ok_or(SpellError::UnsupportedPrerequisite)?;
                if inv.quantity(0x17e1) <= 0 {
                    return Err(SpellError::InsufficientMp);
                }
            }
            _ => return Err(SpellError::UnsupportedPrerequisite),
        }
        let ally_target = matches!(def.target_mode, 1 | 2);
        let can_revive = ally_target && def.conditions[24] == 2;
        let can_instant_kill = !ally_target && def.conditions[24] == 1;
        let unsupported_conditions = (def.conditions[24] != 0 && !can_revive && !can_instant_kill)
            || def.conditions[..24].iter().any(|&v| !matches!(v, 0..=2));
        if unsupported_conditions {
            return Err(SpellError::UnsupportedConditions);
        }
        let has_condition =
            def.conditions[..24].iter().any(|&v| v != 0) || can_revive || can_instant_kill;
        let has_resource = def.resource_amounts[..3].iter().any(|&v| v != 0);
        let has_special_effect = matches!(def.id, 0x1005 | 0x1006 | 0x100a | 0x10d4 | 0x1132);
        if def.resource_amounts[3..].iter().any(|&v| v != 0)
            || (!has_resource && !has_condition && !has_special_effect)
        {
            return Err(SpellError::UnsupportedResources);
        }
        let selected: Vec<_> = match (def.target_mode, targets) {
            (1 | 3, SpellTargets::Single(target)) => vec![target],
            (2 | 4, SpellTargets::Group(mask)) => mask
                .into_iter()
                .enumerate()
                .filter_map(|(slot, selected)| selected.then_some(slot))
                .collect(),
            _ => return Err(SpellError::InvalidTarget),
        };
        if selected.is_empty() {
            return Err(SpellError::InvalidTarget);
        }
        for &target in &selected {
            let actor = self.actor(target).ok_or(SpellError::InvalidTarget)?;
            let same_side = target < 5;
            if ally_target != same_side {
                return Err(SpellError::InvalidTarget);
            }
            if actor.vitals.removed
                || (!can_revive && (!actor.vitals.enabled || actor.vitals.current.hp <= 0))
            {
                return Err(SpellError::InvalidTarget);
            }
            if actor.unsupported_equipment {
                return Err(SpellError::UnsupportedEquipment);
            }
        }
        Ok(selected)
    }

    pub fn resolve_player_skill(
        &mut self,
        source: usize,
        skill_id: u32,
        targets: SpellTargets,
        inventory: Option<&crate::openpal3::states::inventory::InventoryState>,
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<SkillReport, SpellError> {
        self.resolve_player_skill_with_notices(
            source,
            skill_id,
            targets,
            inventory,
            data,
            [false; ACTOR_SLOTS],
            |_, _| false,
        )
    }

    pub(super) fn resolve_player_skill_with_notices(
        &mut self,
        source: usize,
        skill_id: u32,
        targets: SpellTargets,
        inventory: Option<&crate::openpal3::states::inventory::InventoryState>,
        data: &crate::openpal3::loaders::stats::StatsData,
        visible: [bool; ACTOR_SLOTS],
        publish: impl FnMut(usize, ResourceNotice) -> bool,
    ) -> Result<SkillReport, SpellError> {
        let targets = match targets {
            SpellTargets::Group(mut mask) => {
                let can_revive = data
                    .magic(skill_id)
                    .is_some_and(|def| def.target_mode == 2 && def.conditions[24] == 2);
                for (slot, selected) in mask.iter_mut().enumerate() {
                    *selected &= self.actor(slot).is_some_and(|actor| {
                        !actor.vitals.removed
                            && (can_revive || (actor.vitals.enabled && actor.vitals.current.hp > 0))
                    });
                }
                SpellTargets::Group(mask)
            }
            single => single,
        };
        let selected = self.validate_player_skill(source, skill_id, targets, inventory, data)?;
        let is_multi_target = matches!(targets, SpellTargets::Group(_));
        Ok(self.apply_skill_effect_with_notices(
            source,
            skill_id,
            selected,
            is_multi_target,
            false,
            data,
            visible,
            publish,
        ))
    }

    /// Native 0x514610 (`0x10d`) + 0x4f085f (`FillTargets`) + 0x4f1b20 (`CalculateMagicSword`).
    /// Slot 0 (Jingtian) releases the charged Magic Sword spell (`charge > 199.9f`, `spell_id != 0`)
    /// across the spell's target side, then resets `charge = 0.0`.
    pub fn validate_magic_sword(
        &self,
        source: usize,
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<(u32, SpellTargets, Vec<usize>), SpellError> {
        let def = self.validate_magic_sword_cast(source, None, data)?;
        let range = match def.target_mode {
            2 => 0..5,
            4 => 5..ACTOR_SLOTS,
            _ => return Err(SpellError::UnsupportedKind),
        };
        let mut mask = [false; ACTOR_SLOTS];
        let mut selected = Vec::new();
        for slot in range {
            let Some(actor) = self.actor(slot) else {
                continue;
            };
            if actor.vitals.removed
                || (self.game != crate::GameType::PAL3
                    && (!actor.vitals.enabled
                        || actor.vitals.current.hp <= 0
                        || actor.vitals.invulnerable))
            {
                continue;
            }
            if actor.unsupported_equipment {
                return Err(SpellError::UnsupportedEquipment);
            }
            mask[slot] = true;
            selected.push(slot);
        }
        if selected.is_empty() {
            return Err(SpellError::InvalidTarget);
        }
        Ok((def.id, SpellTargets::Group(mask), selected))
    }

    fn validate_magic_sword_cast<'a>(
        &self,
        source: usize,
        captured_spell: Option<u32>,
        data: &'a crate::openpal3::loaders::stats::StatsData,
    ) -> Result<&'a fileformats::pal3::gdb::MagicDefinition, SpellError> {
        if source != 0 {
            return Err(SpellError::InvalidActor);
        }
        let caster = self.actor(source).ok_or(SpellError::InvalidActor)?;
        if !caster.vitals.enabled || caster.vitals.removed || caster.vitals.current.hp <= 0 {
            return Err(SpellError::InvalidActor);
        }
        if caster.unsupported_equipment {
            return Err(SpellError::UnsupportedEquipment);
        }
        let Some(charge) = caster
            .magic_sword
            .then_some(caster.magic_sword_charge)
            .flatten()
        else {
            return Err(SpellError::NotOwned);
        };
        if charge.spell_id == 0 || charge.charge <= super::ui_skin::MAGIC_SWORD_RELEASE_THRESHOLD {
            return Err(SpellError::InsufficientMp);
        }
        let def = data
            .magic(captured_spell.unwrap_or(charge.spell_id))
            .ok_or(SpellError::UnknownSpell)?;
        if !matches!(def.target_mode, 2 | 4) {
            return Err(SpellError::UnsupportedKind);
        }
        if caster.vitals.current.qi < def.qi_cost || caster.vitals.current.mp < def.mp_cost {
            return Err(SpellError::InsufficientMp);
        }
        let ally_target = def.target_mode == 2;
        let can_revive = ally_target && def.conditions[24] == 2;
        let unsupported_conditions = (def.conditions[24] != 0 && !can_revive)
            || def.conditions[..24].iter().any(|&v| !matches!(v, 0..=2));
        if unsupported_conditions {
            return Err(SpellError::UnsupportedConditions);
        }
        let has_condition = def.conditions[..24].iter().any(|&v| v != 0) || can_revive;
        let has_resource = def.resource_amounts[..3].iter().any(|&v| v != 0);
        if def.resource_amounts[3..].iter().any(|&v| v != 0) || (!has_resource && !has_condition) {
            return Err(SpellError::UnsupportedResources);
        }
        Ok(def)
    }

    fn is_pal3_sword_2221(&self, spell_id: u32) -> bool {
        self.game == crate::GameType::PAL3 && spell_id == 2221
    }

    pub fn resolve_magic_sword(
        &mut self,
        source: usize,
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<SkillReport, SpellError> {
        self.resolve_magic_sword_with_notices(source, None, data, [false; ACTOR_SLOTS], |_, _| {
            false
        })
    }

    pub(super) fn resolve_magic_sword_with_notices(
        &mut self,
        source: usize,
        captured: Option<(u32, [bool; ACTOR_SLOTS])>,
        data: &crate::openpal3::loaders::stats::StatsData,
        visible: [bool; ACTOR_SLOTS],
        publish: impl FnMut(usize, ResourceNotice) -> bool,
    ) -> Result<SkillReport, SpellError> {
        let (spell_id, selected) = if let Some((spell_id, mask)) = captured {
            self.validate_magic_sword_cast(source, Some(spell_id), data)?;
            // Retail walks the saved slot mask. A vacated host slot has no actor to mutate.
            let selected = mask
                .into_iter()
                .enumerate()
                .filter_map(|(slot, marked)| (marked && self.actor(slot).is_some()).then_some(slot))
                .collect();
            (spell_id, selected)
        } else {
            let (spell_id, _, selected) = self.validate_magic_sword(source, data)?;
            (spell_id, selected)
        };
        let report = self.apply_skill_effect_with_notices(
            source,
            spell_id,
            selected,
            true,
            self.is_pal3_sword_2221(spell_id),
            data,
            visible,
            publish,
        );
        // Native 0x4f1c2d / 0x5147f8: reset Magic Sword charge to 0.0 on release.
        if let Some(charge) = self.actors[source]
            .as_mut()
            .and_then(|actor| actor.magic_sword_charge.as_mut())
        {
            charge.charge = 0.0;
        }
        Ok(report)
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_skill_effect_with_notices(
        &mut self,
        source: usize,
        skill_id: u32,
        selected: Vec<usize>,
        is_multi_target: bool,
        sword_2221: bool,
        data: &crate::openpal3::loaders::stats::StatsData,
        visible: [bool; ACTOR_SLOTS],
        mut publish: impl FnMut(usize, ResourceNotice) -> bool,
    ) -> SkillReport {
        let def = data.magic(skill_id).unwrap();
        // PAL3 0x4ef142: only the fallback release (残影剑) scales with cultivation count.
        let sword_steps = if self.game == crate::GameType::PAL3 && skill_id == 2224 {
            self.magic_sword_cultivation
        } else {
            0
        };
        let mut report = SkillReport {
            skill_id,
            targets: vec![],
            source_hp_change: 0,
            source_mp_change: 0,
            money_change: 0,
            stolen_items: vec![],
            consumed_item_id: None,
            nimbus_cast: false,
            steal_outcomes: vec![],
        };
        let mut last_hp_delta = 0;
        for target in selected {
            if !sword_2221 && matches!(def.target_mode, 1 | 2) && def.conditions[24] == 2 {
                self.revive_dead_actor(target);
            }
            let target_hp_before = self.actors[target].as_ref().unwrap().vitals.current.hp;
            let poison_changed =
                !sword_2221 && self.apply_packet_conditions(target, &def.conditions, false);

            let compute_skill_delta =
                |rng: &mut CombatRng, amount: i16, target: usize, maximum: i32| -> i32 {
                    let mut value = i32::from(amount) * (2 + sword_steps) / 2;
                    if target >= 5 {
                        let spread = native_integer(value as f32 * 0.1_f32).abs();
                        if spread != 0 {
                            let delta = (rng.next_u15() as i32) % spread;
                            if (rng.next_u15() & 0x3ff) >= 0x200 {
                                value += delta;
                            } else {
                                value -= delta;
                            }
                        }
                    }
                    if (sword_2221 || !is_multi_target) && target < 5 {
                        ((i64::from(maximum) * i64::from(value)) / 100) as i32
                    } else {
                        value
                    }
                };

            let is_money_heal = (self.game != crate::GameType::PAL3A && def.id == 0x1006)
                || (self.game == crate::GameType::PAL3A && def.id == 0x100a);
            let (hp_change, hp_return) = if is_money_heal {
                // Native PAL3 `0x4ef0f6` (`0x1006`) / PAL3A `0x4e0d0e` (`0x100a`):
                // heals each target by `slot0.level * 2 + 40`.
                let delta = self.actor(0).map_or(0, |a| a.level) * 2 + 40;
                self.apply_hp_with_nominal(
                    target,
                    delta,
                    source as i32,
                    visible[target],
                    &mut publish,
                )
            } else if !matches!(def.target_mode, 1 | 2) && def.conditions[24] == 1 {
                // Native PAL3A `0x4e0624`: `4505` (`0x1199`, 死生无常) fails against bosses;
                // otherwise applies Death state 25 (draining remaining HP).
                let boss_immune = def.id == 0x1199
                    && self.actors[target]
                        .as_ref()
                        .is_some_and(|actor| actor.is_boss);
                if boss_immune {
                    (0, 0)
                } else {
                    (self.apply_death_condition(target, source), 0)
                }
            } else if def.resource_amounts[0] != 0 {
                let max_hp = self.actors[target].as_ref().unwrap().vitals.maximum.hp;
                let delta =
                    compute_skill_delta(&mut self.rng, def.resource_amounts[0], target, max_hp);
                self.apply_hp_with_nominal(
                    target,
                    delta,
                    source as i32,
                    visible[target],
                    &mut publish,
                )
            } else {
                (0, 0)
            };
            let qi_change = if def.resource_amounts[1] != 0 {
                let max_qi = self.actors[target].as_ref().unwrap().vitals.maximum.qi;
                let delta =
                    compute_skill_delta(&mut self.rng, def.resource_amounts[1], target, max_qi);
                let actor = self.actors[target].as_mut().unwrap();
                actor
                    .vitals
                    .change_qi_with_notices(delta, visible[target], |n| publish(target, n))
            } else {
                0
            };
            let mp_change = if def.resource_amounts[2] != 0 {
                let max_mp = self.actors[target].as_ref().unwrap().vitals.maximum.mp;
                let delta =
                    compute_skill_delta(&mut self.rng, def.resource_amounts[2], target, max_mp);
                let actor = self.actors[target].as_mut().unwrap();
                actor.vitals.change_mp_with_notices(
                    delta,
                    self.game == crate::GameType::PAL3A && visible[target],
                    |n| publish(target, n),
                )
            } else {
                0
            };
            self.queue_recovery_audio(hp_return, mp_change);
            // PAL3 0x4f27b0: Sword 2221 attempts recovery before the notified
            // Death clear. Disabled targets stay at zero HP until normalization.
            let poison_changed = if sword_2221 {
                self.apply_packet_conditions(target, &def.conditions, true)
            } else {
                poison_changed
            };
            last_hp_delta = hp_change;
            // Native PAL3 `0x4f2690` / PAL3A `0x4e3ab5` (`ApplySkill`) special hooks.
            if (self.game != crate::GameType::PAL3A && def.id == 0x1069)
                || (self.game == crate::GameType::PAL3A && def.id == 0x10cd)
            {
                let target_hp_after = self.actors[target].as_ref().unwrap().vitals.current.hp;
                let heal = ((target_hp_before - target_hp_after) / 2).abs();
                if heal != 0 {
                    report.source_hp_change +=
                        self.apply_hp_with_notices(source, heal, -1, visible[source], &mut publish);
                }
            } else if (self.game != crate::GameType::PAL3A && def.id == 0x10d0)
                || (self.game == crate::GameType::PAL3A && def.id == 0x1198)
            {
                let mp_gain = hp_change.abs();
                if mp_gain != 0 {
                    let caster = self.actors[source].as_mut().unwrap();
                    report.source_mp_change +=
                        caster
                            .vitals
                            .change_mp_with_notices(mp_gain, false, |n| publish(source, n));
                }
            } else if self.game != crate::GameType::PAL3A && def.id == 0x1132 {
                // Native 0x4f26d3..0x4f26f6: arm per-turn HP drain (`+0x56e = 1, +0x56f = 0`).
                if let Some(actor) = self.actors[target].as_mut() {
                    actor.drain_active = true;
                    actor.drain_ticks = 0;
                }
            }
            // Native 0x4f1673 -> 0x4f17c0 (`0x1005` steal).
            if def.id == 0x1005 {
                let mut pool = self.actors[target].as_ref().unwrap().steal_pool;
                let theft = pool.take(&mut self.rng, || true);
                self.actors[target].as_mut().unwrap().steal_pool = pool;
                let outcome = if theft.money > 0 || theft.item.is_some() {
                    StealOutcome::Success
                } else {
                    StealOutcome::Empty
                };
                report.steal_outcomes.push(outcome);
                if theft.money != 0 {
                    self.apply_battle_wallet_delta(theft.money);
                    report.money_change += theft.money;
                }
                if let Some((item_id, count)) = theft.item {
                    report.stolen_items.push((item_id, count));
                }
            }
            report.targets.push(SkillTargetReport {
                target,
                hp_change,
                qi_change,
                mp_change,
                poison_changed,
            });
        }
        // Native 0x4f2910 / PAL3A 0x4e3cce: deduct caster Qi, MP, and extra-cost prerequisites.
        if def.id == 0x10d4 {
            let max_qi = self.actors[source].as_ref().unwrap().vitals.maximum.qi;
            if max_qi != 0 {
                let caster = self.actors[source].as_mut().unwrap();
                caster
                    .vitals
                    .change_qi_with_notices(-max_qi, false, |n| publish(source, n));
            }
            if source == 2 {
                self.apply_wang_pengxu_transform(source);
            }
        } else if def.qi_cost != 0 {
            let caster = self.actors[source].as_mut().unwrap();
            caster
                .vitals
                .change_qi_with_notices(-def.qi_cost, false, |n| publish(source, n));
        }
        if def.mp_cost != 0 {
            let caster = self.actors[source].as_mut().unwrap();
            // Native PAL3A `0x4e4b09..0x4e4b1b`: slot 2 ignores MP changes while transformed.
            if !(source == 2 && caster.transformed) {
                caster
                    .vitals
                    .change_mp_with_notices(-def.mp_cost, false, |n| publish(source, n));
            }
        }
        match def.prerequisite {
            5 if self.game != crate::GameType::PAL3A && source == 4
                || self.game == crate::GameType::PAL3A && matches!(source, 3 | 4) => {}
            5 => {
                let actor = self.actors[source].as_mut().unwrap();
                let before = actor.favor;
                actor.favor = actor
                    .favor
                    .wrapping_sub(def.prerequisite_value)
                    .clamp(0, 999);
                self.favor_deltas[source] =
                    self.favor_deltas[source].wrapping_add(actor.favor.wrapping_sub(before));
            }
            6 => {
                let actor = self.actors[source].as_mut().unwrap();
                actor.battle_experience =
                    actor.battle_experience.wrapping_sub(def.prerequisite_value);
            }
            7 => {
                let actor = self.actors[source].as_mut().unwrap();
                actor.attributes.speed =
                    actor.attributes.speed.wrapping_sub(def.prerequisite_value);
                let speed = actor.effective_speed();
                self.timeline.update_speed(source, speed);
            }
            8 => {
                let actor = self.actors[source].as_mut().unwrap();
                actor.attributes.luck = actor.attributes.luck.wrapping_sub(def.prerequisite_value);
            }
            10 => {
                let is_money_heal = (self.game != crate::GameType::PAL3A && def.id == 0x1006)
                    || (self.game == crate::GameType::PAL3A && def.id == 0x100a);
                let cost = if is_money_heal {
                    last_hp_delta
                } else {
                    def.prerequisite_value
                };
                self.apply_battle_wallet_delta(cost.wrapping_neg());
                report.money_change -= cost;
            }
            16 => {
                report.consumed_item_id = Some(0x17e1);
                publish(
                    source,
                    ResourceNotice {
                        kind: super::resource_feedback::FeedbackKind::Witch { amount: 1 },
                        duration: 3.5,
                    },
                );
            }
            _ => {}
        }
        // Native PAL3A `0x4f2100..0x4f2126` -> `CCBStage::HandleImbibeNimbus` (`0x4f2af1`):
        // when slot 0 (Nan Gonghuang) casts skill `0x1006` (`4102`, 摄灵法阵), absorb spirits
        // from and defeat every non-boss enemy passing `CanBeImbibeNimbus` (`0x4e0857`).
        if self.game == crate::GameType::PAL3A && source == 0 && def.id == 0x1006 {
            report.nimbus_cast = true;
            self.execute_pal3a_imbibe_nimbus(visible, &mut publish);
        }
        report
    }

    /// Once the presentation callback has admitted a packet, costs are not
    /// rechecked at its later effect timestamp (native 0x500220).
    pub(super) fn resolve_enemy_spell_packet(
        &mut self,
        source: usize,
        profile: &EnemyAiProfile,
        spell_id: u32,
        targets: SpellTargets,
        at_rest: [bool; ACTOR_SLOTS],
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<SpellReport, SpellError> {
        self.resolve_enemy_spell_packet_with_notices(
            source,
            profile,
            spell_id,
            targets,
            at_rest,
            data,
            [false; ACTOR_SLOTS],
            |_, _| false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn resolve_enemy_spell_packet_with_notices(
        &mut self,
        source: usize,
        profile: &EnemyAiProfile,
        spell_id: u32,
        targets: SpellTargets,
        at_rest: [bool; ACTOR_SLOTS],
        data: &crate::openpal3::loaders::stats::StatsData,
        visible: [bool; ACTOR_SLOTS],
        mut publish: impl FnMut(usize, ResourceNotice) -> bool,
    ) -> Result<SpellReport, SpellError> {
        let selected =
            self.validate_enemy_spell(source, profile, spell_id, targets, data, false)?;
        Ok(self.resolve_spell_effects(
            source,
            spell_id,
            selected,
            at_rest,
            data,
            visible,
            &mut publish,
        ))
    }

    pub(super) fn resolve_player_spell_packet(
        &mut self,
        source: usize,
        spell_id: u32,
        targets: SpellTargets,
        at_rest: [bool; ACTOR_SLOTS],
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<SpellReport, SpellError> {
        self.resolve_player_spell_packet_with_notices(
            source,
            spell_id,
            targets,
            at_rest,
            data,
            [false; ACTOR_SLOTS],
            |_, _| false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn resolve_player_spell_packet_with_notices(
        &mut self,
        source: usize,
        spell_id: u32,
        targets: SpellTargets,
        at_rest: [bool; ACTOR_SLOTS],
        data: &crate::openpal3::loaders::stats::StatsData,
        visible: [bool; ACTOR_SLOTS],
        mut publish: impl FnMut(usize, ResourceNotice) -> bool,
    ) -> Result<SpellReport, SpellError> {
        let selected = self.validate_player_spell(source, spell_id, targets, data, false)?;
        let report = self.resolve_spell_effects(
            source,
            spell_id,
            selected,
            at_rest,
            data,
            visible,
            &mut publish,
        );
        self.party_magic
            .as_mut()
            .unwrap()
            .record_spell_use(source, spell_id);
        Ok(report)
    }

    #[allow(clippy::too_many_arguments)]
    /// Native `CCBRoleState::SpecAffect` (PAL3 `0x4f1fa0`, PAL3A `0x4e3599`),
    /// shared by both `ItemSpecAffect` (`item.use_kind`) and `MagicSpecAffect` (`spell.spec_effect`).
    /// Returns whether a poison flag changed on `target`.
    fn apply_spec_affect(
        &mut self,
        source: usize,
        target: usize,
        spec_effect: u8,
        data: &crate::openpal3::loaders::stats::StatsData,
        flee_requested: &mut bool,
        formations_shuffled: &mut bool,
    ) -> bool {
        match spec_effect {
            1 => {
                // Native PAL3 `0x4f1fc6` -> `0x4f3d10` / PAL3A `0x4e58e0`: apply random 5-element
                // poison (0..5) unless target is poison-immune (`0x1a`) or already poisoned.
                let can_poison = self.actors[target].as_ref().is_some_and(|defender| {
                    !defender.poison_immune && !defender.poison.active.contains(&true)
                });
                if can_poison {
                    let poison_index = (self.rng.next_u15() % 5) as usize;
                    let defender = self.actors[target].as_mut().unwrap();
                    return defender.poison.set(
                        poison_index,
                        true,
                        defender.vitals.invulnerable,
                        defender.poison_immune,
                    );
                }
                false
            }
            2 => {
                // Native PAL3 `0x4f1fdf` / PAL3A `0x4e35da`: guaranteed battle escape (subject to `no_flee`).
                *flee_requested = true;
                false
            }
            25 => {
                // Native PAL3 `0x4f2125` -> `0x4f2390` / PAL3A `0x4e3866`: 32-swap shuffle of
                // party five-element formation positions `[1, 2, 3, 4, 5, 6]`.
                let mut positions = [1i32, 2, 3, 4, 5, 6];
                for _ in 0..32 {
                    let a = (self.rng.next_u15() % 6) as usize;
                    let b = (self.rng.next_u15() % 6) as usize;
                    if a != b {
                        positions.swap(a, b);
                    }
                }
                for slot in 0..5 {
                    if let Some(member) = self.actors[slot].as_mut() {
                        if member.vitals.enabled {
                            member.formation = positions[slot];
                        }
                    }
                }
                *formations_shuffled = true;
                false
            }
            29 => {
                let alive_enemies = (5..ACTOR_SLOTS)
                    .filter(|&slot| {
                        self.actors[slot].as_ref().is_some_and(|a| {
                            a.vitals.enabled && !a.vitals.removed && a.vitals.current.hp > 0
                        })
                    })
                    .count();
                if alive_enemies == 1 {
                    match self.game {
                        crate::GameType::PAL3 => {
                            // Native PAL3 `0x4f8fd0`: when slots 5 and 7 are not alive, 16-swap
                            // shuffles `[7369, 7368, 7370]` and spawns the first two at slots 5 and 7.
                            let slot_alive = |slot: usize| {
                                self.actors[slot].as_ref().is_some_and(|a| {
                                    a.vitals.enabled && !a.vitals.removed && a.vitals.current.hp > 0
                                })
                            };
                            if !slot_alive(5) && !slot_alive(7) {
                                let mut pool = [7369u32, 7368, 7370];
                                for _ in 0..16 {
                                    let a = (self.rng.next_u15() % 3) as usize;
                                    let b = (self.rng.next_u15() % 3) as usize;
                                    if a != b {
                                        pool.swap(a, b);
                                    }
                                }
                                self.spawn_enemy_by_role_id(5, pool[0], data);
                                self.spawn_enemy_by_role_id(7, pool[1], data);
                            }
                        }
                        crate::GameType::PAL3A => {
                            // Native PAL3A `0x4ea0ac` (`HandleChongLouAnamo`): spawns clones `7364`
                            // and `7365` into two distinct slots in `6..=10` != `source` (fallback `(5, 7)`).
                            let (mut slot1, mut slot2) = (5usize, 7usize);
                            for _ in 0..256 {
                                let s1 = (self.rng.next_u15() as usize % 5) + 6;
                                let s2 = (self.rng.next_u15() as usize % 5) + 6;
                                if s1 != source && s2 != source && s1 != s2 {
                                    slot1 = s1;
                                    slot2 = s2;
                                    break;
                                }
                            }
                            self.spawn_enemy_by_role_id(slot1, 7364, data);
                            self.spawn_enemy_by_role_id(slot2, 7365, data);
                        }
                        _ => {}
                    }
                }
                false
            }
            // `0` (normal), `24 | 30` (native no-op), and `27` (money/200 -
            // money/100 never yields a positive amount). `28` is handled at the
            // item/normal-attack boundary because it needs the external inventory.
            _ => false,
        }
    }

    fn resolve_spell_effects(
        &mut self,
        source: usize,
        spell_id: u32,
        selected: Vec<usize>,
        at_rest: [bool; ACTOR_SLOTS],
        data: &crate::openpal3::loaders::stats::StatsData,
        visible: [bool; ACTOR_SLOTS],
        publish: &mut impl FnMut(usize, ResourceNotice) -> bool,
    ) -> SpellReport {
        let spell = data.magic(spell_id).unwrap();
        // Native PAL3A `0x508c36` / `0x5091d7` -> `ProcSetBFA` (`0x4f2e12`) -> `SetBFAAttr` (`0x4f378d`):
        // BFA spells (`0x108..=0x10c`) update the active Five-Spirit Arena Element and owner (`1=Ally`, `2=Enemy`).
        if self.game == crate::GameType::PAL3A && (0x108..=0x10c).contains(&spell_id) {
            let elem_count = spell.elements.iter().filter(|&&e| e).count();
            if elem_count == 1
                && let Some(idx) = spell.elements.iter().position(|&e| e)
            {
                let owner = if source < 5 { 1 } else { 2 };
                self.set_five_lineup(idx as u8 + 1, owner);
            }
        }
        let level = self.actor(source).unwrap().level;
        let formation = self.actor(source).unwrap().formation;
        let mut report = SpellReport {
            targets: vec![],
            qi_change: 0,
            mp_change: 0,
            flee_requested: false,
            formations_shuffled: false,
            pal3a_self_destruct: false,
        };
        for target in selected {
            let missed = !spell.allow_moving_target && !at_rest[target];
            if missed || self.actors[target].as_ref().unwrap().magic_barrier {
                report.targets.push(SpellTargetReport {
                    target,
                    missed,
                    hp_change: 0,
                    poison_changed: false,
                });
                continue;
            }
            // Native PAL3 `0x4f266f` / PAL3A `0x4e3a61` (`MagicSpecAffect` -> `SpecAffect`),
            // executed per target before `ApplyConditions` and `ApplyResources`.
            let mut poison_changed = self.apply_spec_affect(
                source,
                target,
                spell.spec_effect,
                data,
                &mut report.flee_requested,
                &mut report.formations_shuffled,
            );
            if matches!(spell.kind, 1 | 3) && spell.conditions[24] == 2 {
                self.revive_dead_actor(target);
            }
            poison_changed |= self.apply_packet_conditions(target, &spell.conditions, false);
            let (hp_change, hp_return) = if spell.resource_modes[0] == 2 {
                let actor = self.actors[target].as_ref().unwrap();
                let delta = actor
                    .vitals
                    .maximum
                    .hp
                    .saturating_sub(actor.vitals.current.hp);
                self.apply_hp_with_nominal(target, delta, source as i32, visible[target], publish)
            } else if spell.resource_amounts[0] != 0 {
                let raw_delta = if source < 5 {
                    player_spell_delta(
                        level,
                        spell.resource_amounts[0],
                        spell.elements,
                        formation,
                        &mut self.rng,
                    )
                } else {
                    enemy_spell_delta(level, spell.resource_amounts[0], &mut self.rng)
                };
                let mut delta = match spell.resource_modes[0] {
                    1 => {
                        let max_hp = self.actors[target].as_ref().unwrap().vitals.maximum.hp;
                        ((i64::from(max_hp) * i64::from(raw_delta)) / 100) as i32
                    }
                    _ => raw_delta,
                };
                // Native PAL3A `0x4eaf44..0x4eafde` & `0x4eb146..0x4eb1d2`:
                // same Five-Spirit Arena Element adds +30% (`fistp(edi * 0.3f)`),
                // and countered element halves (`edi += edi / -2`).
                if self.game == crate::GameType::PAL3A && self.five_lineup_element != 0 {
                    if spell.elements.iter().enumerate().any(|(idx, &present)| {
                        present && (idx as u8 + 1) == self.five_lineup_element
                    }) {
                        delta = delta.wrapping_add(super::native_integer(
                            (f64::from(delta) * f64::from(0.3_f32)) as f32,
                        ));
                    }
                    let counter = Self::five_lineup_counter_element(self.five_lineup_element);
                    for (idx, &present) in spell.elements.iter().enumerate() {
                        if present && (idx as u8 + 1) == counter {
                            delta += delta / -2;
                        }
                    }
                }
                // Native PAL3A `0x4eafde..0x4eb00a`: transformed slot 2 (Wang Pengxu)
                // scales spell HP effect by 1.5x (`fmul [0x5586a8=1.5f]; fistp`).
                if self.game == crate::GameType::PAL3A
                    && source == 2
                    && self.actors[2]
                        .as_ref()
                        .is_some_and(|actor| actor.transformed)
                {
                    delta = super::native_integer((f64::from(delta) * f64::from(1.5_f32)) as f32);
                }
                self.apply_hp_with_nominal(target, delta, source as i32, visible[target], publish)
            } else {
                (0, 0)
            };
            self.queue_recovery_audio(hp_return, 0);
            // Native PAL3A `0x4e2a22..0x4e2a81`: enemy `7811` (`0x1e83`) hit by a pure
            // `elements[2]` spell gains Attack Up (6), Defense Up (8), Speed Up (12), Luck Up (10).
            if self.game == crate::GameType::PAL3A
                && spell.elements == [false, false, true, false, false]
                && self.actors[target]
                    .as_ref()
                    .is_some_and(|actor| actor.role_id == Some(7811) && actor.vitals.current.hp > 0)
            {
                self.apply_native_state(target, 6);
                self.apply_native_state(target, 8);
                self.apply_native_state(target, 12);
                self.apply_native_state(target, 10);
            }
            if hp_change < 0
                && self
                    .timeline
                    .meter(target)
                    .is_some_and(|meter| meter.preparing && meter.action < READY_THRESHOLD)
            {
                let ready =
                    READY_THRESHOLD - READY_THRESHOLD * i32::from(spell.interrupt_eighths) / 8;
                self.timeline.set_progress(target, ready, 0, false);
            }
            report.targets.push(SpellTargetReport {
                target,
                missed: false,
                hp_change,
                poison_changed,
            });
        }
        let (caster_role_id, caster_hp, caster_escaped) = {
            let caster = self.actors[source].as_mut().unwrap();
            // Native PAL3A `0x4e2b1c`: enemy `7345` (`0x1cb1`) skips `FightSkillCost`.
            if !(self.game == crate::GameType::PAL3A && caster.role_id == Some(7345)) {
                let before = caster.vitals.current;
                caster.vitals.change_qi(spell.qi_cost.wrapping_neg());
                // Native PAL3A `0x4e4b09..0x4e4b1b`: slot 2 ignores MP drain while transformed.
                if !(source == 2 && caster.transformed) {
                    caster.vitals.change_mp(spell.mp_cost.wrapping_neg());
                }
                report.qi_change = caster.vitals.current.qi.wrapping_sub(before.qi);
                report.mp_change = caster.vitals.current.mp.wrapping_sub(before.mp);
            }
            (caster.role_id, caster.vitals.current.hp, caster.escaped)
        };
        // Native PAL3 `0x4f13e1..0x4f1402` -> `0x4f90f0` (`HandleSuicide`, spell `210` / `0xd2`)
        // and PAL3A `0x4e2b95..0x4e2bb6` -> `0x4ea12e` (`HandleSuicide`, spell `308` / `0x134`):
        // enemy `7312` (`0x1c90`) casting its self-destruct spell immediately dies (`ChangeHP(-hp)`).
        let suicide_spell = if self.game == crate::GameType::PAL3A {
            308
        } else {
            210
        };
        if caster_role_id == Some(7312)
            && spell_id == suicide_spell
            && !caster_escaped
            && caster_hp > 0
        {
            report.pal3a_self_destruct = self.game == crate::GameType::PAL3A;
            self.apply_hp_with_notices(
                source,
                caster_hp.wrapping_neg(),
                source as i32,
                visible[source],
                publish,
            );
        }
        report
    }

    pub fn set_poison(
        &mut self,
        slot: usize,
        index: usize,
        enabled: bool,
    ) -> Result<bool, SpellError> {
        if index >= 5 {
            return Err(SpellError::UnsupportedConditions);
        }
        let actor = self
            .actors
            .get_mut(slot)
            .and_then(Option::as_mut)
            .ok_or(SpellError::InvalidActor)?;
        Ok(actor.poison.set(
            index,
            enabled,
            actor.vitals.invulnerable,
            actor.poison_immune,
        ))
    }

    /// Native poison phase 0x4f48c0, once per accepted actor-turn boundary.
    /// The host must honor native idle/UI/round-limit gates; elapsed time and
    /// readiness alone must not synthesize extra poison ticks.
    pub fn process_poison_turn(&mut self, slot: usize) -> Result<Vec<PoisonTick>, SpellError> {
        let (ticks, _) =
            self.process_poison_turn_with_notices(slot, [false; ACTOR_SLOTS], |_, _| false)?;
        Ok(ticks)
    }

    pub(super) fn process_poison_turn_with_notices(
        &mut self,
        slot: usize,
        visible: [bool; ACTOR_SLOTS],
        mut publish: impl FnMut(usize, ResourceNotice) -> bool,
    ) -> Result<(Vec<PoisonTick>, Option<(usize, u32)>), SpellError> {
        self.actor(slot).ok_or(SpellError::InvalidActor)?;
        let mut ticks = vec![];
        for index in 0..5 {
            let actor = self.actors[slot].as_mut().unwrap();
            if !actor.poison.active[index] {
                continue;
            }
            if actor.poison.delay[index] > 0 {
                actor.poison.delay[index] -= 1;
                ticks.push(PoisonTick {
                    index,
                    requested_hp_change: 0,
                    hp_change: 0,
                });
                continue;
            }
            let effect_requested = actor.poison.remaining[index] > 0;
            let delta = if effect_requested {
                actor
                    .poison
                    .damage(index, actor.vitals.current.hp, actor.vitals.maximum.hp)
            } else {
                0
            };
            let hp_change = if effect_requested {
                self.apply_hp_with_notices(slot, delta, -1, visible[slot], &mut publish)
            } else {
                0
            };
            let actor = self.actors[slot].as_mut().unwrap();
            if index == 4 && effect_requested {
                actor.poison.earth_damage = (f64::from(actor.poison.earth_damage) * 1.5) as f32;
            }
            if actor.poison.finish_turn(index, actor.vitals.invulnerable) {
                self.pending_packet_audio.push(AudioCue {
                    name: "wd006".into(),
                });
            }
            ticks.push(PoisonTick {
                index,
                requested_hp_change: delta,
                hp_change,
            });
        }
        let actor = self.actors[slot].as_mut().unwrap();
        if actor.stat_modifiers.finish_turn(actor.vitals.invulnerable) {
            let speed = actor.effective_speed();
            self.timeline.update_speed(slot, speed);
        }
        // Hermit (23) blocks earlier clears until the next accepted crossing,
        // even when its own timer reaches zero in this pass.
        for id in 14..=23 {
            if actor.native_condition(id) != Some(true) {
                continue;
            }
            let timer = match id {
                14 => &mut actor.hold_remaining,
                15 => &mut actor.long_condition_remaining[0],
                16 => &mut actor.long_condition_remaining[1],
                17 => &mut actor.sleep_remaining,
                18 => &mut actor.long_condition_remaining[2],
                19 => &mut actor.long_condition_remaining[3],
                20..=22 => &mut actor.barrier_remaining[(id - 20) as usize],
                23 => &mut actor.invulnerable_remaining,
                _ => unreachable!(),
            };
            *timer = timer.wrapping_sub(1);
            if *timer > 0 {
                continue;
            }
            *timer = 0;
            let cleared = match id {
                14 => actor.set_hold_condition(false),
                15 => actor.set_magic_sealed_condition(false),
                16 => actor.set_item_sealed_condition(false),
                17 => actor.set_sleep_condition(false, 0),
                18 => actor.set_chaos_condition(false),
                19 => actor.set_berserk_condition(false),
                20..=22 => actor.set_barrier_condition(slot, (id - 20) as usize, false),
                23 => actor.set_invulnerable_condition(false),
                _ => unreachable!(),
            };
            if cleared && id >= 20 {
                self.pending_packet_audio.push(AudioCue {
                    name: "wd020".into(),
                });
            }
        }
        // Native PAL3A `0x4deae4..0x4deb0f` (slot 0 Wolf) & `0x4f34a5..0x4f35ad` (slot 2 4308):
        // decrement transformation round counter and revert on expiry.
        let revert_transform = matches!(slot, 0 | 2)
            && self.actors[slot].as_mut().is_some_and(|actor| {
                if actor.transformed && actor.transform_rounds_remaining > 0 {
                    actor.transform_rounds_remaining -= 1;
                    actor.transform_rounds_remaining == 0
                } else {
                    false
                }
            });
        if revert_transform {
            if slot == 0 {
                self.revert_wolf_transform(slot);
            } else {
                self.revert_wang_pengxu_transform(slot, false);
                self.pending_peach_beast_timeout = self.game == crate::GameType::PAL3A;
            }
        }
        self.check_five_lineup_round(slot);
        // Native 0x4ecb9b..0x4ecc3a: skill 0x1132 per-turn HP drain (`+0x56e`/`+0x56f`).
        // Increments tick counter (1..=4), deactivates at 4, drains 5%/10%/15%/0% of
        // target max HP (f32 constant multiply truncated toward zero), and heals slot 3.
        let drain_delta = self.actors[slot].as_mut().and_then(|actor| {
            if !actor.drain_active {
                return None;
            }
            actor.drain_ticks = actor.drain_ticks.wrapping_add(1);
            if actor.drain_ticks >= 4 {
                actor.drain_active = false;
            }
            let neg_max = -actor.vitals.maximum.hp;
            let delta = match actor.drain_ticks {
                1 => (f64::from(neg_max) * f64::from(0.05_f32)) as i32,
                2 => (f64::from(neg_max) * f64::from(0.10_f32)) as i32,
                3 => (f64::from(neg_max) * f64::from(0.15_f32)) as i32,
                _ => 0,
            };
            Some(delta)
        });
        if let Some(delta) = drain_delta {
            self.apply_hp_with_notices(slot, delta, 3, visible[slot], &mut publish);
            if self.actors[3].is_some() {
                self.apply_hp_with_notices(3, -delta, -1, visible[3], &mut publish);
            }
        }
        // Native PAL3A `CCBRoleState::CheckGroundEffect` (`0x4dec3f -> 0x4de954`):
        // runs in `CheckPerRound` right before per-turn HP/Qi/MP % regeneration.
        let ground_mp_regen_bonus = self.check_ground_effect(slot);
        // Native 0x4ecc3f..0x4ecd10: per-turn equipment HP/Qi/MP % regeneration
        // (`+0x2a0/+0x2a4/+0x2a8`) when alive and below max.
        let regen = self.actors[slot].as_ref().and_then(|a| {
            (a.vitals.current.hp > 0).then_some((
                a.hp_regen_percent,
                a.qi_regen_percent,
                a.mp_regen_percent + ground_mp_regen_bonus,
                a.vitals.current,
                a.vitals.maximum,
            ))
        });
        if let Some((hp_pct, qi_pct, mp_pct, cur, max)) = regen {
            if hp_pct > 0.0 && cur.hp < max.hp {
                let delta = (f64::from(max.hp) * f64::from(hp_pct) * f64::from(0.01f32)) as i32;
                if delta > 0 {
                    self.apply_hp_with_notices(slot, delta, -1, visible[slot], &mut publish);
                }
            }
            if let Some(actor) = self.actors[slot].as_mut() {
                if qi_pct > 0.0 && actor.vitals.current.qi < max.qi {
                    let delta = (f64::from(max.qi) * f64::from(qi_pct) * f64::from(0.01f32)) as i32;
                    if delta > 0 {
                        actor.vitals.change_qi(delta);
                    }
                }
                if mp_pct > 0.0 && actor.vitals.current.mp < max.mp {
                    let delta = (f64::from(max.mp) * f64::from(mp_pct) * f64::from(0.01f32)) as i32;
                    if delta > 0 {
                        actor.vitals.change_mp(delta);
                    }
                }
            }
        }
        // Native 0x4ecd10..0x4eceab: enemy per-turn escape roll (`[role + 0x59c]`)
        // and enemy 7372 (`0x1ccc`) turn-3 Attack Up (`SetRoleState(slot, 6, 1, 1)`).
        let (role_id, turn_escape_chance, accepted_turns, alive) = {
            let actor = self.actors[slot].as_mut().unwrap();
            actor.accepted_turns = actor.accepted_turns.wrapping_add(1);
            (
                actor.role_id,
                actor.turn_escape_chance,
                actor.accepted_turns,
                actor.vitals.enabled && actor.vitals.current.hp > 0,
            )
        };
        if slot >= 5 && alive && turn_escape_chance > 0 && self.roll_percent(turn_escape_chance) {
            let actor = self.actors[slot].as_mut().unwrap();
            actor.escaped = true;
            actor.vitals.enabled = false;
            actor.vitals.removed = true;
            actor.vitals.current.hp = 0;
            self.timeline.reset_progress(slot);
        } else if alive && role_id == Some(7372) && accepted_turns == 3 {
            self.apply_native_state(slot, 6);
            if self.game == crate::GameType::PAL3A {
                // Native PAL3A `0x4def26..0x4def4b`: turn 3 also grants Speed Up (12) and Defense Up (8).
                self.apply_native_state(slot, 12);
                self.apply_native_state(slot, 8);
            }
        }
        // Native 0x4eceab..0x4ed001: enemy 7378 (`0x1cd2`, turn >= 3, 5% = 51/1024 into
        // first empty or dead enemy slot 5..11) and enemy 7395 (`0x1ce3`, turn == 2,
        // 20% = 205/1024 into first empty enemy slot 5..11) summon clones via `0x4f8bb0`.
        let mut summoned = None;
        if role_id == Some(7378) && accepted_turns >= 3 && (self.rng.next_u15() & 0x3ff) < 51 {
            if let Some(target_slot) = (5..ACTOR_SLOTS).find(|&s| {
                self.actors[s]
                    .as_ref()
                    .is_none_or(|a| !a.vitals.enabled || a.vitals.current.hp <= 0)
            }) {
                let clone = self.actors[slot]
                    .as_ref()
                    .unwrap()
                    .clone_for_summon(target_slot);
                let speed = clone.attributes.speed;
                self.actors[target_slot] = Some(clone);
                self.timeline.register_slot(target_slot, speed);
                summoned = Some((target_slot, 7378));
            }
        }
        if role_id == Some(7395) && accepted_turns == 2 && (self.rng.next_u15() & 0x3ff) < 205 {
            if let Some(target_slot) = (5..ACTOR_SLOTS).find(|&s| self.actors[s].is_none()) {
                let clone = self.actors[slot]
                    .as_ref()
                    .unwrap()
                    .clone_for_summon(target_slot);
                let speed = clone.attributes.speed;
                self.actors[target_slot] = Some(clone);
                self.timeline.register_slot(target_slot, speed);
                summoned = Some((target_slot, 7395));
            }
        }
        Ok((ticks, summoned))
    }

    fn validate_effect_pair(&self, source: usize, target: usize) -> Result<(), AttackError> {
        let attacker = self.actor(source).ok_or(AttackError::InvalidActor)?;
        let defender = self.actor(target).ok_or(AttackError::InvalidTarget)?;
        if source == target || ((source < 5) == (target < 5) && !attacker.chaos) {
            return Err(AttackError::InvalidTarget);
        }
        if attacker.unsupported_equipment || defender.unsupported_equipment {
            return Err(AttackError::UnsupportedEquipment);
        }
        if attacker.unsupported_weapon_on_hit {
            return Err(AttackError::UnsupportedOnHitEffect);
        }
        Ok(())
    }

    /// Native PAL3 `0x4f2202` / PAL3A `0x4e37b7`: the count filters category
    /// `0x0e`, but the selected index addresses the original inventory vector.
    fn steal_player_inventory_item(
        &mut self,
        inventory: &mut crate::openpal3::states::inventory::InventoryState,
        data: &StatsData,
    ) -> Option<u32> {
        let count = inventory
            .stacks()
            .iter()
            .filter(|stack| data.item(stack.id).is_some_and(is_native_category_0e_item))
            .count();
        if count == 0 {
            return None;
        }
        let index = (self.rng.next_u15() as usize) % count;
        let item_id = inventory.stacks().get(index)?.id;
        if self.game == crate::GameType::PAL3A {
            inventory.remove_one(item_id);
        } else {
            inventory.remove_stack(item_id);
        }
        Some(item_id)
    }

    /// Native `0x4f1cc0` (jump table `0x4f1f28`): enemy `normal_attack`
    /// (`901..=929`) on-hit procs after the mode-4 luck roll succeeds.
    fn apply_enemy_normal_attack_proc(
        &mut self,
        source: usize,
        target: usize,
        normal_attack: u32,
        steal_inventory: Option<(
            &mut crate::openpal3::states::inventory::InventoryState,
            &StatsData,
        )>,
    ) -> Option<u32> {
        match normal_attack {
            901 => self.apply_native_state(target, 3),
            902 | 918 | 926 => self.apply_native_state(target, 4),
            903 => self.apply_native_state(target, 1),
            932 if self.game == crate::GameType::PAL3A => self.apply_native_state(target, 1),
            933 if self.game == crate::GameType::PAL3A => self.apply_native_state(target, 3),
            904 => self.apply_native_state(target, 2),
            905 | 920 | 927 => self.apply_native_state(target, 5),
            906 => self.apply_native_state(target, 14),
            907 | 919 | 921 => self.apply_native_state(target, 15),
            908 | 928 => self.apply_native_state(target, 16),
            909 => self.apply_native_state(target, 17),
            910 | 916 => self.apply_native_state(target, 18),
            911 | 917 => self.apply_native_state(target, 19),
            912 => {
                // Native 0x4f3380 (AbsorbMP 10) + 0x4f33d0 (AbsorbQi 10).
                let (taken_mp, taken_qi) = match self.actors[target].as_mut() {
                    Some(defender) if defender.vitals.current.hp > 0 => {
                        let mp = defender.vitals.current.mp.clamp(0, 10);
                        let qi = defender.vitals.current.qi.clamp(0, 10);
                        defender.vitals.change_mp(-mp);
                        defender.vitals.change_qi(-qi);
                        (mp, qi)
                    }
                    _ => (0, 0),
                };
                if let Some(attacker) = self.actors[source].as_mut() {
                    if taken_mp > 0 {
                        attacker.vitals.change_mp(taken_mp);
                    }
                    if taken_qi > 0 {
                        attacker.vitals.change_qi(taken_qi);
                    }
                }
            }
            // Native 0x4f1fa0(27) at 0x4f2138 computes `money/200 - money/100`,
            // which is <= 0 for all non-negative money, making 913 a no-op.
            913 => {}
            // Native 0x4f1fa0(28) at 0x4f2202..0x4f228f: counts category 0x0e
            // items (`0x40d010(0x0e)`), samples `idx = rng % count`, then reads
            // `m_inventory[idx]` (`0x40cfe0`) and removes its full stack (`0x40cf60`).
            914 => {
                if target < 5
                    && let Some((inventory, data)) = steal_inventory
                {
                    return self.steal_player_inventory_item(inventory, data);
                }
            }
            915 => {
                // Native 0x4f1fa0(1) -> 0x4f3d10: applies random poison 1..=5
                // unless target is poison-immune or dead.
                let can_poison = self.actors[target].as_ref().is_some_and(|defender| {
                    defender.vitals.current.hp > 0 && !defender.poison_immune
                });
                if can_poison {
                    let poison_id = (self.rng.next_u15() % 5 + 1) as u8;
                    self.apply_native_state(target, poison_id);
                }
            }
            // 922..=925 have no proc; 929 -> 0x4f1fa0(30) at 0x4f22b7 is a no-op.
            _ => {}
        }
        None
    }

    /// Native `0x4f3e20` (`SetRoleState(target, state_id, true, true)`) for
    /// one-based native state IDs `1..=23`.
    pub(super) fn apply_native_state(&mut self, target: usize, state_id: u8) {
        let Some(alive_and_invuln) = self.actors[target]
            .as_ref()
            .map(|a| (a.vitals.current.hp > 0, a.vitals.invulnerable))
        else {
            return;
        };
        if !alive_and_invuln.0 {
            return;
        }
        let sleep_duration = if state_id == 17 && !alive_and_invuln.1 {
            ((self.rng.next_u15() % 7) + 2) as i16
        } else {
            0
        };
        let mut speed_modifier_changed = false;
        let Some(actor) = self.actors[target].as_mut() else {
            return;
        };
        match state_id {
            1..=5 => {
                actor.poison.set(
                    (state_id - 1) as usize,
                    true,
                    actor.vitals.invulnerable,
                    actor.poison_immune,
                );
            }
            6..=13 => {
                let index = (state_id - 6) as usize;
                if actor
                    .stat_modifiers
                    .set(index, true, actor.vitals.invulnerable)
                    && index >= 6
                {
                    speed_modifier_changed = true;
                }
            }
            14 => {
                actor.set_hold_condition(true);
            }
            15 => {
                actor.set_magic_sealed_condition(true);
            }
            16 => {
                actor.set_item_sealed_condition(true);
            }
            17 => {
                actor.set_sleep_condition(true, sleep_duration);
            }
            18 => {
                actor.set_chaos_condition(true);
            }
            19 => {
                actor.set_berserk_condition(true);
            }
            20..=22 => {
                actor.set_barrier_condition(target, (state_id - 20) as usize, true);
            }
            23 => {
                actor.set_invulnerable_condition(true);
            }
            _ => {}
        }
        if speed_modifier_changed {
            let speed = actor.effective_speed();
            self.timeline.update_speed(target, speed);
        }
    }

    fn roll_percent(&mut self, chance: i32) -> bool {
        chance > 0
            && ((self.rng.next_u15() % 1024) as i32)
                < native_integer((f64::from(chance) * f64::from(10.24f32)) as f32)
    }

    #[cfg(test)]
    fn apply_hp(&mut self, slot: usize, delta: i32, source: i32) -> i32 {
        self.apply_hp_with_notices(slot, delta, source, false, &mut |_, _| false)
    }

    /// Explicit Death is not ordinary HP damage: the setter latches state 25
    /// and writes HP directly, bypassing defense and money shields.
    fn apply_death_condition(&mut self, target: usize, source: usize) -> i32 {
        let actor = self.actors[target].as_mut().unwrap();
        if actor.vitals.invulnerable {
            return 0;
        }
        actor.death_condition = true;
        let before = actor.vitals.current.hp;
        if before <= 0 {
            return 0;
        }
        actor.vitals.current.hp = 0;
        actor.vitals.defending = false;
        actor.death_credit = Some(DeathCredit {
            source: source as i32,
            time: self.timeline.time(),
        });
        self.pending_deaths[target] = true;
        self.timeline.reset_progress(target);
        -before
    }

    /// Prepare a dead target for the healing phase of an authored revive packet.
    /// The notified condition-25 clear (`0x4f44b2` / `0x4e6075`) plays
    /// `wd004` only when the battle slot was already disabled.
    fn revive_dead_actor(&mut self, target: usize) -> bool {
        let Some(actor) = self.actors.get_mut(target).and_then(Option::as_mut) else {
            return false;
        };
        if actor.vitals.removed || actor.vitals.invulnerable {
            return false;
        }
        actor.death_condition = false;
        if actor.vitals.enabled && actor.vitals.current.hp > 0 {
            return false;
        }
        let was_disabled = !actor.vitals.enabled;
        actor.dying_condition = false;
        self.pending_deaths[target] = false;
        actor.death_credit = None;
        actor.vitals.enabled = true;
        actor.vitals.current.hp = 0;
        actor.vitals.defending = false;
        actor.poison.clear_on_death();
        actor.stat_modifiers = StatModifiers::default();
        actor.clear_exclusive_conditions_14_to_23();
        let speed = actor.effective_speed();
        self.timeline.hold_actor(target, false);
        self.timeline.reset_progress(target);
        if was_disabled {
            self.pending_packet_audio.push(AudioCue {
                name: "wd004".into(),
            });
        }
        self.timeline.update_speed(target, speed);
        true
    }

    fn apply_hp_with_notices(
        &mut self,
        slot: usize,
        delta: i32,
        source: i32,
        visible: bool,
        publish: &mut impl FnMut(usize, ResourceNotice) -> bool,
    ) -> i32 {
        self.apply_hp_with_nominal(slot, delta, source, visible, publish)
            .0
    }

    // Reports and reactions use the actual HP delta; packet audio uses the retail helper return.
    fn apply_hp_with_nominal(
        &mut self,
        slot: usize,
        mut delta: i32,
        source: i32,
        visible: bool,
        publish: &mut impl FnMut(usize, ResourceNotice) -> bool,
    ) -> (i32, i32) {
        // Native 0x4f2d2d..0x4f2d78: 5-piece money-shield set (`+0x2bc`)
        // absorbs incoming HP damage from party money before touching HP.
        if delta < 0 && self.actors[slot].as_ref().unwrap().money_shield_set {
            let needed = delta.saturating_neg();
            if self.money >= needed {
                self.apply_battle_wallet_delta(-needed);
                return (0, 0);
            }
            let absorbed = self.money.max(0);
            self.apply_battle_wallet_delta(-absorbed);
            delta = delta.wrapping_add(absorbed);
        }
        let actor = self.actors[slot].as_mut().unwrap();
        let before = actor.vitals.current.hp;
        let mutation = actor.vitals.mutate_hp_with_notices(
            delta,
            &mut self.money,
            self.must_fail && slot == 10,
            visible,
            |notice| publish(slot, notice),
        );
        let after = actor.vitals.current.hp;
        // Native `0x4f2dda..0x4f2df5`: taking HP damage (`delta < 0`) immediately wakes Sleep (state 17).
        if delta < 0 && actor.sleep {
            actor.set_sleep_condition(false, 0);
        }
        if mutation.applied && after == 0 {
            // PAL3A 0x4e419f credits even a reentry at zero HP before the actor is disabled.
            if self.game == crate::GameType::PAL3A && actor.role_id == Some(7412) {
                self.pending_role_7412_zero_hp += 1;
            }
            // Native PAL3A `0x4e424a..0x4e435a`: Nangong Huang (`slot 0`) in Wolf form
            // cannot die directly from lethal HP; HP clamps to `1` and Wolf form reverts.
            if slot == 0 && actor.transformed {
                actor.vitals.current.hp = 1;
                self.revert_wolf_transform(slot);
                return (1_i32.wrapping_sub(before), mutation.nominal);
            }
            // Native PAL3 `0x4f2e1f`: boss `738` (`0x2e2`) does not die at HP <= 0;
            // it runs `0x5136d0` cleanup and transforms in-place into `739` (`0x2e3`).
            // PAL3A `0x4e4240..0x4e4388` has no `738 -> 739` transform.
            if self.game != crate::GameType::PAL3A && slot >= 5 && actor.role_id == Some(738) {
                self.pending_boss_transforms[slot] = Some(739);
            } else {
                self.pending_deaths[slot] = true;
                actor.death_credit = Some(DeathCredit {
                    source,
                    time: self.timeline.time(),
                });
            }
            actor.poison.clear_on_death();
            actor.dying_condition = false;
            actor.death_condition = false;
            actor.stat_modifiers = StatModifiers::default();
            actor.clear_exclusive_conditions_14_to_23();
            let revert_on_ko = slot == 2 && actor.transformed;
            self.timeline.reset_progress(slot);
            if revert_on_ko {
                // Native PAL3A `0x4e41e8..0x4e4218` + `0x4e4903..0x4e4922`: revert Wang Pengxu
                // transform on KO (`is_ko = true` clears restored HP back to 0).
                self.revert_wang_pengxu_transform(slot, true);
            }
        }
        (after.wrapping_sub(before), mutation.nominal)
    }

    /// Native PAL3A `0x4e508d..0x4e50aa`: slot `0` in Wolf form uses `2 * base_attack`
    /// (bypassing +/-25% stat modifiers).
    pub fn effective_attack_for_slot(&self, slot: usize) -> i32 {
        let Some(actor) = self.actor(slot) else {
            return 0;
        };
        if slot == 0 && actor.transformed {
            actor.attributes.attack.saturating_mul(2)
        } else {
            actor.effective_attack()
        }
    }

    /// Native PAL3A `0x4e5108..0x4e5125`: slot `0` in Wolf form uses `2 * base_defense`
    /// (bypassing +/-25% stat modifiers).
    pub fn effective_defense_for_slot(&self, slot: usize) -> i32 {
        let Some(actor) = self.actor(slot) else {
            return 0;
        };
        if slot == 0 && actor.transformed {
            actor.attributes.defense.saturating_mul(2)
        } else {
            actor.effective_defense()
        }
    }

    /// Native PAL3A `0x4dea70..0x4deab3` + `0x4f33e2..0x4f3455`: activates Nangong Huang (`slot 0`)
    /// Wolf form (`"107"`) for `rounds` turns, doubles speed (`ChangeRoleSpeed(0, GetRoleSpeed(0))`),
    /// and clears weapon multi-target flags (`reduced_pattern = false`).
    pub fn apply_wolf_transform(&mut self, slot: usize, rounds: u8) {
        if slot != 0 {
            return;
        }
        let Some(actor) = self.actors[slot].as_mut() else {
            return;
        };
        if actor.transformed {
            return;
        }
        actor.transformed = true;
        actor.transform_rounds_remaining = rounds;
        let speed_delta = actor.effective_speed();
        actor.attributes.speed = actor.attributes.speed.saturating_add(speed_delta).max(0);
        actor.reduced_pattern = false;
        actor.attack_pattern = AttackPattern::Single;
        actor.can_reach_back = false;
        let new_speed = actor.effective_speed();
        self.timeline.update_speed(slot, new_speed);
        self.pending_party_transforms[slot] = Some("107");
    }

    /// Native PAL3A `0x4deb3f` / `0x4f3517..0x4f3585`: reverts Nangong Huang (`slot 0`) Wolf form
    /// back to normal model (`"101"`), halves speed (`ChangeRoleSpeed(0, GetRoleSpeed(0) / -2)`),
    /// and restores `reduced_pattern` when weapon subtype is `2` (`[role + 0x60] == 2`).
    pub fn revert_wolf_transform(&mut self, slot: usize) {
        if slot != 0 {
            return;
        }
        let Some(actor) = self.actors[slot].as_mut() else {
            return;
        };
        if !actor.transformed {
            return;
        }
        actor.transformed = false;
        actor.transform_rounds_remaining = 0;
        let speed_delta = actor.effective_speed() / -2;
        actor.attributes.speed = actor.attributes.speed.saturating_add(speed_delta).max(0);
        if actor.weapon_subtype == 2 {
            actor.reduced_pattern = true;
            actor.attack_pattern = AttackPattern::Row;
        }
        let new_speed = actor.effective_speed();
        self.timeline.update_speed(slot, new_speed);
        self.pending_party_transforms[slot] = Some("101");
    }

    /// Native PAL3A `0x4e4521..0x4e45c2` + `0x4f345a..0x4f34c5`: activates Wang Pengxu
    /// (`slot 2`, skill `4308` 朱仙变) beast form — saves HP / max HP / defense, sets a
    /// 400-HP beast pool and doubles defense, swaps model to `"106"`, sets 5 turns +
    /// condition 22 (`magic_barrier`, 5 turns), and adds speed `+3`.
    fn apply_wang_pengxu_transform(&mut self, slot: usize) {
        let Some(actor) = self.actors[slot].as_mut() else {
            return;
        };
        actor.transform_saved_hp = actor.vitals.current.hp;
        actor.transform_saved_max_hp = actor.vitals.maximum.hp;
        actor.transform_saved_defense = actor.attributes.defense;
        actor.vitals.maximum.hp = 400;
        actor.vitals.current.hp = 400;
        actor.attributes.defense = actor.attributes.defense.saturating_mul(2);
        actor.transformed = true;
        actor.transform_rounds_remaining = 5;
        actor.set_barrier_condition(slot, 2, true);
        self.pending_peach_beast_timeout = false;
        actor.attributes.speed = actor.attributes.speed.saturating_add(3);
        let speed = actor.effective_speed();
        self.timeline.update_speed(slot, speed);
        if slot < 5 {
            self.pending_party_transforms[slot] = Some("106");
        }
    }

    /// Native PAL3A `0x4e48e5..0x4e4922` + `0x4f34d6..0x4f35ad`: reverts Wang Pengxu (`slot 2`)
    /// back to normal form (`"103"`), restoring saved HP / max HP / defense (with HP forced to
    /// `0` when triggered by KO), clearing condition 23 (`invulnerable`), and subtracting speed `-3`.
    fn revert_wang_pengxu_transform(&mut self, slot: usize, is_ko: bool) {
        let Some(actor) = self.actors[slot].as_mut() else {
            return;
        };
        if !actor.transformed {
            return;
        }
        actor.transformed = false;
        actor.transform_rounds_remaining = 0;
        actor.vitals.maximum.hp = actor.transform_saved_max_hp;
        actor.vitals.current.hp = if is_ko { 0 } else { actor.transform_saved_hp };
        actor.attributes.defense = actor.transform_saved_defense;
        actor.set_invulnerable_condition(false);
        actor.attributes.speed = actor.attributes.speed.saturating_sub(3);
        let speed = actor.effective_speed();
        self.timeline.update_speed(slot, speed);
        if slot < 5 {
            self.pending_party_transforms[slot] = Some("103");
        }
    }

    /// Drains pending PAL3A party model swaps (`(slot, model_name)`).
    pub fn take_pending_party_transforms(&mut self) -> Vec<(usize, &'static str)> {
        let mut out = Vec::new();
        for slot in 0..5 {
            if let Some(model) = self.pending_party_transforms[slot].take() {
                out.push((slot, model));
            }
        }
        out
    }

    pub(super) fn take_peach_beast_timeout(&mut self) -> bool {
        std::mem::take(&mut self.pending_peach_beast_timeout)
    }

    /// Drains pending native `0x4f2e1f -> 0x4f8fa0` in-place boss transforms (`(slot, role_id)`).
    pub fn take_pending_boss_transforms(&mut self) -> Vec<(usize, u32)> {
        let mut out = Vec::new();
        for slot in 5..ACTOR_SLOTS {
            if let Some(role_id) = self.pending_boss_transforms[slot].take() {
                out.push((slot, role_id));
            }
        }
        out
    }

    /// Native `0x4f8fa0 -> 0x4f8bb0(slot, role_id)`: replaces an enemy slot in-place
    /// with a fresh `role_id` actor (e.g. `738 -> 739`), preserving formation slot and
    /// applying its initial conditions and timeline speed.
    pub fn apply_boss_transform(
        &mut self,
        slot: usize,
        role_id: u32,
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Option<super::ai::EnemyAiProfile> {
        if slot < 5 || slot >= ACTOR_SLOTS {
            return None;
        }
        let definition = data.combat_role(role_id)?;
        let formation = self.actors[slot]
            .as_ref()
            .map(|actor| actor.formation)
            .unwrap_or(0);
        let mut actor = super::setup::build_enemy_actor(definition, role_id, self.game);
        actor.formation = formation;
        let speed = actor.effective_speed();
        self.actors[slot] = Some(actor);
        self.pending_deaths[slot] = false;
        self.pending_boss_transforms[slot] = None;
        self.timeline.update_speed(slot, speed);
        self.timeline.hold_actor(slot, false);
        self.timeline.reset_progress(slot);
        for (cond_idx, &enabled) in definition.initial_conditions.iter().enumerate() {
            if enabled {
                self.apply_native_state(slot, (cond_idx + 1) as u8);
            }
        }
        Some(super::ai::EnemyAiProfile::from_role(definition))
    }

    /// Native 0x4f98b0(3) (`0x4f9e09..0x4f9f1c`) flee success percentage.
    /// Uses actor luck (`+0x270`, 0x4f38a0) and level against all valid enemy slots.
    pub fn flee_chance_percent(&self, source: usize) -> Option<i32> {
        if source >= 5 {
            return None;
        }
        let actor = self.actor(source)?;
        let mut level_sum: i32 = 0;
        let mut enemy_count: i32 = 0;
        let mut min_luck: i32 = 0x00ff_ffff;
        for slot in 5..ACTOR_SLOTS {
            let Some(enemy) = self.actor(slot) else {
                continue;
            };
            enemy_count += 1;
            level_sum = level_sum.wrapping_add(enemy.level);
            min_luck = min_luck.min(enemy.effective_luck());
        }
        if enemy_count == 0 {
            return None;
        }
        let avg_level = level_sum / enemy_count;
        let luck_diff = actor.effective_luck().wrapping_sub(min_luck);
        let level_diff = actor.level.wrapping_sub(avg_level);
        Some(
            luck_diff
                .wrapping_mul(level_diff)
                .wrapping_add(3)
                .wrapping_mul(10),
        )
    }

    /// Native 0x500e26..0x500eaf flee roll.
    /// Non-positive chance skips the RNG draw; `forced_flee` sets true, then `no_flee` overrides to false.
    pub fn roll_flee(
        &mut self,
        source: usize,
        forced_flee: bool,
        no_flee: bool,
    ) -> Result<bool, AttackError> {
        let chance = self
            .flee_chance_percent(source)
            .ok_or(AttackError::InvalidActor)?;
        let mut fled = if chance <= 0 {
            false
        } else {
            let threshold = native_integer(chance as f32 * 10.24_f32);
            let roll = (self.rng.next_u15() & 0x3ff) as i32;
            roll < threshold
        };
        if forced_flee {
            fled = true;
        }
        if no_flee {
            fled = false;
        }
        Ok(fled)
    }
}

fn elemental_adjustment(source: &[u32; 5], target: &[u32; 5]) -> i32 {
    if !target.iter().any(|&value| value != 0) {
        return 0;
    }
    let Some(element) = source.iter().position(|&value| value & 0xffff0000 != 0) else {
        return 0;
    };
    let counter = [5, 1, 4, 2, 3][element] - 1;
    let weaker = [2, 4, 5, 3, 1][element] - 1;
    i32::from(target[counter] != 0) - i32::from(target[weaker] != 0)
}

#[cfg(test)]
#[path = "battle_tests.rs"]
mod tests;
