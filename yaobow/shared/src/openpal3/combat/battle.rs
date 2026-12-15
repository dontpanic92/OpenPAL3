use crate::openpal3::{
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
        choose_noncasting_physical_with_rest, choose_offensive_action,
    },
    loot::{StealPool, TheftReport},
    magic::{
        SpellError, SpellReport, SpellTargetReport, SpellTargets, enemy_spell_delta,
        player_spell_delta,
    },
    native_integer, physical_base_delta,
    poison::{PoisonState, PoisonTick, StatModifiers},
    resources::{CombatVitals, ResourceNotice},
    settlement::DeathCredit,
    sword::MagicSwordCharge,
    timeline::{ACTOR_SLOTS, InitiativeTimeline, Opening, READY_THRESHOLD},
};

/// Native per-party-actor AI strategy flags (`role+0x340..0x345`), configured
/// by `CBAIWindow` (`button[5]`, `0x10a`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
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
    /// Native `[role + 0x590]`: accepted turn count (used by `0x4ece88` enemy `7372` turn-3 Attack Up).
    pub accepted_turns: i32,
    pub death_credit: Option<DeathCredit>,
    pub experience_bonus_percent: f32,
    pub money_bonus_percent: f32,
    pub extra_drop: u32,
    pub level: i32,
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
    pub double_damage: bool,
    pub reflect: bool,
    pub physical_barrier: bool,
    pub magic_barrier: bool,
    /// Native turn timers (`+0x4c6`) for conditions 20 (`reflect`: 3 party / 5 enemy),
    /// 21 (`physical_barrier`: 4), and 22 (`magic_barrier`: 4).
    pub barrier_remaining: [i16; 3],
    /// Native turn timer (`+0x4c6`) for condition 23 (`hermit` / `invulnerable`: 5 turns).
    pub invulnerable_remaining: i16,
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
    /// Native `0x4f26e5` / `0x4ecb9b` (`+0x56e`/`+0x56f`): skill `0x1132`
    /// multi-turn HP drain active flag and tick counter (`0..=4`).
    pub drain_active: bool,
    pub drain_ticks: u8,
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
        actor.normal_attack = self.normal_attack;
        actor.qi_gain = self.qi_gain;
        actor.poison_immune = self.poison_immune;
        actor.reduced_pattern = self.reduced_pattern;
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
            26 => self.poison_immune,
            _ => return None,
        })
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

    /// Native `0x4f4411` (`conditions[23] == 1`, state 24 = Dying):
    /// clamps `current.hp` down to `maximum.hp / 10` unless invulnerable.
    pub fn apply_dying_condition(&mut self) -> bool {
        if self.vitals.invulnerable {
            return false;
        }
        let cap = self.vitals.maximum.hp / 10;
        if self.vitals.current.hp > cap {
            self.vitals.current.hp = cap;
            true
        } else {
            false
        }
    }

    pub fn new(level: i32, attributes: Attributes, current: Resources) -> Self {
        Self {
            role_id: None,
            is_boss: false,
            turn_escape_chance: 0,
            escaped: false,
            accepted_turns: 0,
            death_credit: None,
            experience_bonus_percent: 0.0,
            money_bonus_percent: 0.0,
            extra_drop: 0,
            level,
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
            drain_active: false,
            drain_ticks: 0,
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
    pub targets: Vec<CombinedTargetReport>,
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
    /// Native `0x4f2e1f -> 0x4f8fa0`: pending in-place boss transforms (e.g. `738 -> 739`).
    pending_boss_transforms: [Option<u32>; ACTOR_SLOTS],
    party_magic: Option<MagicState>,
    protect_target: Option<usize>,
    favor_deltas: [i32; 5],
    /// Native `0xbfdb71..=0xbfdb77`: per-bead charges for `6119..=6125` (initialized to 3 at `0x40be1d`).
    spirit_bead_charges: [u8; 7],
    combined_actions: Option<(
        crate::GameType,
        Vec<fileformats::pal3::gdb::CombinedActionDefinition>,
    )>,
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
            pending_boss_transforms: [None; ACTOR_SLOTS],
            party_magic: None,
            protect_target: None,
            favor_deltas: [0; 5],
            spirit_bead_charges: [3; 7],
            combined_actions: None,
            game: crate::GameType::PAL3,
        }
    }

    pub(crate) fn game(&self) -> crate::GameType {
        self.game
    }

    pub(crate) fn set_game(&mut self, game: crate::GameType) {
        self.game = game;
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
                    let formation = match rule.formations[index] {
                        1..=6 => actor.formation as u8 == rule.formations[index],
                        7 => matches!(actor.formation, 2 | 3 | 4),
                        8 => matches!(actor.formation, 1 | 2 | 5),
                        _ => true,
                    };
                    // Unowned condition consumers must not downgrade a possible
                    // combined action to an ordinary action.
                    let condition = index == 0
                        || match rule.conditions[index] {
                            0..=25 => actor
                                .native_condition(rule.conditions[index] + 1)
                                .unwrap_or(true),
                            26 => actor.poison.active.contains(&true),
                            _ => true,
                        };
                    formation && actor.weapon_subtype == rule.weapons[index] && condition
                })
                .then_some(rule.id)
        })
    }

    pub fn actor(&self, slot: usize) -> Option<&PhysicalActor> {
        self.actors.get(slot)?.as_ref()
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

    pub(super) fn take_deaths(&mut self) -> [bool; ACTOR_SLOTS] {
        std::mem::take(&mut self.pending_deaths)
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
            if current.hp == 0 {
                actor.vitals.enabled = false;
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

    /// Native 0x4de505..0x4de5f4 (`CBControl` Lineup drop): moves a living party member
    /// (`slot < 5`) to `target_formation` (`1..=6`), swapping with any living occupant.
    /// Returns `false` if `slot` is dead/missing, `target_formation` is out of range or
    /// unchanged, or a dead party member occupies `target_formation` (native `0x4f0700`).
    pub fn swap_party_formation(&mut self, slot: usize, target_formation: i32) -> bool {
        if slot >= 5 || !(1..=6).contains(&target_formation) {
            return false;
        }
        let Some(actor) = self.actors[slot].as_ref() else {
            return false;
        };
        if actor.vitals.current.hp <= 0 || actor.formation == target_formation {
            return false;
        }
        let old_formation = actor.formation;
        if self.actors[..5]
            .iter()
            .flatten()
            .any(|other| other.formation == target_formation && other.vitals.current.hp <= 0)
        {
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

    /// Native 0x4dc379..0x4dc391: wheel `Protect` (`0x10c`) is enabled only when slot `0`
    /// is active and standing in center `[FiveLineup]` formation slot `6`.
    pub fn can_open_protect(&self, source: usize) -> bool {
        source == 0
            && self.actors[0]
                .as_ref()
                .is_some_and(|actor| actor.vitals.current.hp > 0 && actor.formation == 6)
    }

    /// Native 0x4dec6c..0x4decd8 (`ProcProtectWindow` OK): sets or clears slot `0`'s protected
    /// heroine (`1..=3` in PAL3, `1..=2` in PAL3A).
    pub fn set_protect_target(&mut self, target: Option<usize>) -> bool {
        if let Some(slot) = target
            && (!(1..=3).contains(&slot)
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
            && !hero.cannot_evade
            && hero.formation == 6
            && hero.vitals.current.hp >= hero.vitals.maximum.hp / 2
            && ally.vitals.current.hp > 0
            && ally.vitals.current.hp <= ally.vitals.maximum.hp / 10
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
        choose_offensive_action(&self.actors, source, profile, &mut self.rng, at_rest, data)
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

    /// An already-started native marker can dispatch multiple effects without
    /// yielding to death presentation. HP zero is not completed actor removal.
    pub(super) fn resolve_physical_batch_with_notices(
        &mut self,
        source: usize,
        target: usize,
        count: usize,
        mut allocate_notice: impl FnMut() -> bool,
        visible: [bool; ACTOR_SLOTS],
        mut publish: impl FnMut(usize, ResourceNotice) -> bool,
        mut steal_inventory: Option<(
            &mut crate::openpal3::states::inventory::InventoryState,
            &StatsData,
        )>,
    ) -> Result<Vec<AttackReport>, AttackError> {
        self.validate_effect_pair(source, target)?;
        if source >= 5
            && self
                .actor(source)
                .is_some_and(|attacker| attacker.normal_attack == 914)
            && steal_inventory.is_none()
        {
            return Err(AttackError::UnsupportedOnHitEffect);
        }
        let mut reports = Vec::with_capacity(count);
        for _ in 0..count {
            reports.push(
                self.resolve_physical_effect_with_notices(
                    source,
                    target,
                    &mut allocate_notice,
                    visible,
                    &mut publish,
                    steal_inventory
                        .as_mut()
                        .map(|(inv, data)| (&mut **inv, *data)),
                )?,
            );
        }
        Ok(reports)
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
        self.resolve_physical_effect_with_notices(
            source,
            target,
            allocate_notice,
            [false; ACTOR_SLOTS],
            &mut |_, _| false,
            steal_inventory,
        )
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
            attacker.effective_attack(),
            defender.effective_defense(),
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
        self.resolve_combined_action_with_notices(
            source,
            combined_id,
            initial_target,
            visible,
            data,
            &mut |_, _| true,
        )
    }

    pub(super) fn resolve_combined_action_with_notices(
        &mut self,
        source: usize,
        combined_id: u32,
        initial_target: Option<usize>,
        visible: [bool; ACTOR_SLOTS],
        data: &crate::openpal3::loaders::stats::StatsData,
        publish: &mut impl FnMut(usize, ResourceNotice) -> bool,
    ) -> Result<CombinedActionReport, SpellError> {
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
                    (5..ACTOR_SLOTS).filter(|&t| is_alive(t)).max_by_key(|&t| {
                        let actor = self.actor(t).unwrap();
                        (i32::from(actor.is_boss), actor.vitals.current.hp)
                    })
                });
                target.into_iter().collect()
            }
            3 => (5..ACTOR_SLOTS).filter(|&t| is_alive(t)).collect(),
            _ => vec![],
        };

        let mut report_targets = Vec::with_capacity(targets.len());
        for target in targets {
            let calc_amount = |this: &mut Self| -> i32 {
                let mut total: i32 = 0;
                for &role in &rule.roles {
                    if role == 0 {
                        continue;
                    }
                    if let Some(slot) = Self::combined_role_slot(game, role) {
                        total = total.wrapping_add(this.calc_physical_damage_4ef7e0(slot, target));
                    }
                }
                total = total.wrapping_mul(2);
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

            let hp_change = if rule.amounts[0] != 0 {
                let mag = calc_amount(self);
                let delta = if rule.amounts[0] > 0 {
                    mag
                } else {
                    mag.wrapping_neg()
                };
                self.apply_hp_with_notices(target, delta, source as i32, visible[target], publish)
            } else {
                0
            };
            let qi_change = if rule.amounts[1] != 0 {
                let mag = calc_amount(self);
                let delta = if rule.amounts[1] > 0 {
                    mag
                } else {
                    mag.wrapping_neg()
                };
                self.actors[target]
                    .as_mut()
                    .unwrap()
                    .vitals
                    .change_qi_with_notices(delta, visible[target], |n| publish(target, n))
            } else {
                0
            };
            let mp_change = if rule.amounts[2] != 0 {
                let mag = calc_amount(self);
                let delta = if rule.amounts[2] > 0 {
                    mag
                } else {
                    mag.wrapping_neg()
                };
                self.actors[target]
                    .as_mut()
                    .unwrap()
                    .vitals
                    .change_mp_with_notices(delta, visible[target], |n| publish(target, n))
            } else {
                0
            };
            report_targets.push(CombinedTargetReport {
                target,
                hp_change,
                qi_change,
                mp_change,
            });
        }
        Ok(CombinedActionReport {
            combined_id,
            targets: report_targets,
        })
    }

    fn resolve_physical_effect_with_notices(
        &mut self,
        source: usize,
        target: usize,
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
        if source >= 5 && attacker.normal_attack == 914 && steal_inventory.is_none() {
            return Err(AttackError::UnsupportedOnHitEffect);
        }
        let attacker_luck = attacker.effective_luck();
        let critical_chance = if attacker_luck > 0 {
            (f64::from(attacker_luck / 2).sqrt() * 10.0) as i32
        } else {
            0
        };
        let critical = self.roll_percent(critical_chance);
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
                self.money = self.money.wrapping_add(theft.money);
                report.theft = Some(theft);
            }
        }
        Ok(report)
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
            && !(profile.spells.contains(&7711)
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
        let invalid_resources = if is_ally_spell {
            spell.resource_amounts[0] < 0
                || !matches!(spell.resource_modes[0], 0..=2)
                || (spell.resource_amounts[0] == 0
                    && spell.resource_modes[0] != 2
                    && !has_condition_effect)
                || spell.resource_amounts[1..].iter().any(|&value| value != 0)
        } else {
            spell.resource_amounts[0] > 0
                || (spell.resource_amounts[0] == 0 && !has_condition_effect)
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
            || !matches!(item.use_kind, 0 | 1 | 2 | 24 | 25 | 30)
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
            // Native `0x4f278e` (`ApplyItemSpecial` -> `0x4f1fa0(source, target, item.use_kind)`),
            // executed before `ApplyConditions` (`0x4ef4a0`) and `ApplyResources` (`0x4eef20`).
            let mut poison_changed = false;
            match item.use_kind {
                1 => {
                    // Native `0x4f1fc6` -> `0x4f3d10(target)`: apply random 5-element poison (0..5)
                    // unless target is poison-immune (`0x4f3d90(target, 0x1a)`) or already poisoned (`0x4f3cc0`).
                    let can_poison = self.actors[target].as_ref().is_some_and(|defender| {
                        !defender.poison_immune && !defender.poison.active.contains(&true)
                    });
                    if can_poison {
                        let poison_index = (self.rng.next_u15() % 5) as usize;
                        let defender = self.actors[target].as_mut().unwrap();
                        poison_changed |= defender.poison.set(
                            poison_index,
                            true,
                            defender.vitals.invulnerable,
                            defender.poison_immune,
                        );
                    }
                }
                2 => {
                    // Native `0x4f1fdf`: guaranteed battle escape (subject to `no_flee`).
                    report.flee_requested = true;
                }
                25 => {
                    // Native `0x4f2125` -> `0x4f2390`: 32-swap Fisher-Yates shuffle of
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
                    report.formations_shuffled = true;
                }
                // `0` (normal) and `24 | 30` (`0x4f22b7` native no-op).
                _ => {}
            }
            if item.category == 1 && item.conditions[24] == 2 {
                self.revive_dead_actor(target);
            }
            let actor = self.actors[target].as_mut().unwrap();
            for (index, &request) in item.conditions[..5].iter().enumerate() {
                if request != 0 {
                    poison_changed |= actor.poison.set(
                        index,
                        request == 1,
                        actor.vitals.invulnerable,
                        actor.poison_immune,
                    );
                }
            }
            let mut speed_changed = false;
            for (index, &request) in item.conditions[5..13].iter().enumerate() {
                if request != 0
                    && actor
                        .stat_modifiers
                        .set(index, request == 1, actor.vitals.invulnerable)
                    && index >= 6
                {
                    speed_changed = true;
                }
            }
            let sleep_duration = if item.conditions[16] == 1 {
                ((self.rng.next_u15() % 7) + 2) as i16
            } else {
                0
            };
            let actor = self.actors[target].as_mut().unwrap();
            if item.conditions[13] != 0 {
                actor.set_hold_condition(item.conditions[13] == 1);
            }
            if item.conditions[14] != 0 {
                actor.set_magic_sealed_condition(item.conditions[14] == 1);
            }
            if item.conditions[15] != 0 {
                actor.set_item_sealed_condition(item.conditions[15] == 1);
            }
            if item.conditions[16] != 0 {
                actor.set_sleep_condition(item.conditions[16] == 1, sleep_duration);
            }
            if item.conditions[17] != 0 {
                actor.set_chaos_condition(item.conditions[17] == 1);
            }
            if item.conditions[18] != 0 {
                actor.set_berserk_condition(item.conditions[18] == 1);
            }
            for (index, &request) in item.conditions[19..22].iter().enumerate() {
                if request != 0 {
                    actor.set_barrier_condition(target, index, request == 1);
                }
            }
            if item.conditions[22] != 0 {
                actor.set_invulnerable_condition(item.conditions[22] == 1);
            }
            if item.conditions[23] == 1 {
                actor.apply_dying_condition();
            }
            if item.conditions[25] != 0 {
                actor.set_poison_immune_condition(item.conditions[25] == 1);
            }
            if speed_changed {
                let speed = actor.effective_speed();
                self.timeline.update_speed(target, speed);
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

            let hp_change = if item.amounts[0] != 0 || item.modes[0] == 2 {
                let v = &self.actors[target].as_ref().unwrap().vitals;
                let delta =
                    compute_delta(item.modes[0], item.amounts[0], v.current.hp, v.maximum.hp);
                self.apply_hp_with_notices(
                    target,
                    delta,
                    source as i32,
                    visible[target],
                    &mut publish,
                )
            } else {
                0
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
                actor
                    .vitals
                    .change_mp_with_notices(delta, visible[target], |n| publish(target, n))
            } else {
                0
            };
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
        if caster.vitals.current.qi < def.qi_cost || caster.vitals.current.mp < def.mp_cost {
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
            9 => {
                if caster.level < def.prerequisite_value {
                    return Err(SpellError::InsufficientMp);
                }
            }
            10 => {
                if self.money < def.prerequisite_value {
                    return Err(SpellError::InsufficientMp);
                }
                if def.id == 0x1006 {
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
                } else if def.id == 0x10d1 && self.money < 1000 {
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
        let unsupported_conditions = (def.conditions[24] != 0 && !can_revive)
            || def.conditions[..24].iter().any(|&v| !matches!(v, 0..=2));
        if unsupported_conditions {
            return Err(SpellError::UnsupportedConditions);
        }
        let has_condition = def.conditions[..24].iter().any(|&v| v != 0) || can_revive;
        let has_resource = def.resource_amounts[..3].iter().any(|&v| v != 0);
        let has_special_effect = matches!(def.id, 0x1005 | 0x1006 | 0x1132);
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
        let selected = self.validate_player_skill(source, skill_id, targets, inventory, data)?;
        let is_multi_target = matches!(targets, SpellTargets::Group(_));
        Ok(self.apply_skill_effect_with_notices(
            source,
            skill_id,
            selected,
            is_multi_target,
            data,
            visible,
            publish,
        ))
    }

    /// Native 0x514610 (`0x10d`) + 0x4f085f (`FillTargets`) + 0x4f1b20 (`CalculateMagicSword`).
    /// Slot 0 (Jingtian) releases the charged Magic Sword spell (`charge > 199.9f`, `spell_id != 0`)
    /// across all alive non-invulnerable targets on the spell's target side, then resets `charge = 0.0`.
    pub fn validate_magic_sword(
        &self,
        source: usize,
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<(u32, SpellTargets, Vec<usize>), SpellError> {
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
            .magic(charge.spell_id)
            .ok_or(SpellError::UnknownSpell)?;
        let range = match def.target_mode {
            2 => 0..5,
            4 => 5..ACTOR_SLOTS,
            _ => return Err(SpellError::UnsupportedKind),
        };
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
        let mut mask = [false; ACTOR_SLOTS];
        let mut selected = Vec::new();
        for slot in range {
            let Some(actor) = self.actor(slot) else {
                continue;
            };
            if actor.vitals.removed
                || !actor.vitals.enabled
                || actor.vitals.current.hp <= 0
                || actor.vitals.invulnerable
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
        Ok((charge.spell_id, SpellTargets::Group(mask), selected))
    }

    pub fn resolve_magic_sword(
        &mut self,
        source: usize,
        data: &crate::openpal3::loaders::stats::StatsData,
    ) -> Result<SkillReport, SpellError> {
        self.resolve_magic_sword_with_notices(source, data, [false; ACTOR_SLOTS], |_, _| false)
    }

    pub(super) fn resolve_magic_sword_with_notices(
        &mut self,
        source: usize,
        data: &crate::openpal3::loaders::stats::StatsData,
        visible: [bool; ACTOR_SLOTS],
        publish: impl FnMut(usize, ResourceNotice) -> bool,
    ) -> Result<SkillReport, SpellError> {
        let (spell_id, targets, selected) = self.validate_magic_sword(source, data)?;
        let is_multi_target = matches!(targets, SpellTargets::Group(_));
        let report = self.apply_skill_effect_with_notices(
            source,
            spell_id,
            selected,
            is_multi_target,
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
        data: &crate::openpal3::loaders::stats::StatsData,
        visible: [bool; ACTOR_SLOTS],
        mut publish: impl FnMut(usize, ResourceNotice) -> bool,
    ) -> SkillReport {
        let def = data.magic(skill_id).unwrap();
        let mut report = SkillReport {
            skill_id,
            targets: vec![],
            source_hp_change: 0,
            source_mp_change: 0,
            money_change: 0,
            stolen_items: vec![],
            consumed_item_id: None,
        };
        let mut last_hp_delta = 0;
        for target in selected {
            if matches!(def.target_mode, 1 | 2) && def.conditions[24] == 2 {
                self.revive_dead_actor(target);
            }
            let target_hp_before = self.actors[target].as_ref().unwrap().vitals.current.hp;
            let actor = self.actors[target].as_mut().unwrap();
            let mut poison_changed = false;
            for (index, &request) in def.conditions[..5].iter().enumerate() {
                if request != 0 {
                    poison_changed |= actor.poison.set(
                        index,
                        request == 1,
                        actor.vitals.invulnerable,
                        actor.poison_immune,
                    );
                }
            }
            let mut speed_changed = false;
            for (index, &request) in def.conditions[5..13].iter().enumerate() {
                if request != 0
                    && actor
                        .stat_modifiers
                        .set(index, request == 1, actor.vitals.invulnerable)
                    && index >= 6
                {
                    speed_changed = true;
                }
            }
            let sleep_duration = if def.conditions[16] == 1 {
                ((self.rng.next_u15() % 7) + 2) as i16
            } else {
                0
            };
            let actor = self.actors[target].as_mut().unwrap();
            if def.conditions[13] != 0 {
                actor.set_hold_condition(def.conditions[13] == 1);
            }
            if def.conditions[14] != 0 {
                actor.set_magic_sealed_condition(def.conditions[14] == 1);
            }
            if def.conditions[15] != 0 {
                actor.set_item_sealed_condition(def.conditions[15] == 1);
            }
            if def.conditions[16] != 0 {
                actor.set_sleep_condition(def.conditions[16] == 1, sleep_duration);
            }
            if def.conditions[17] != 0 {
                actor.set_chaos_condition(def.conditions[17] == 1);
            }
            if def.conditions[18] != 0 {
                actor.set_berserk_condition(def.conditions[18] == 1);
            }
            for (index, &request) in def.conditions[19..22].iter().enumerate() {
                if request != 0 {
                    actor.set_barrier_condition(target, index, request == 1);
                }
            }
            if def.conditions[22] != 0 {
                actor.set_invulnerable_condition(def.conditions[22] == 1);
            }
            if def.conditions[23] == 1 {
                actor.apply_dying_condition();
            }
            if speed_changed {
                let speed = actor.effective_speed();
                self.timeline.update_speed(target, speed);
            }

            let compute_skill_delta =
                |rng: &mut CombatRng, amount: i16, target: usize, maximum: i32| -> i32 {
                    let mut value = i32::from(amount);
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
                    if !is_multi_target && target < 5 {
                        ((i64::from(maximum) * i64::from(value)) / 100) as i32
                    } else {
                        value
                    }
                };

            let hp_change = if def.id == 0x1006 {
                // Native 0x4ef0f6: heals each target by slot0.level * 2 + 40.
                let delta = self.actor(0).map_or(0, |a| a.level) * 2 + 40;
                self.apply_hp_with_notices(
                    target,
                    delta,
                    source as i32,
                    visible[target],
                    &mut publish,
                )
            } else if def.resource_amounts[0] != 0 {
                let max_hp = self.actors[target].as_ref().unwrap().vitals.maximum.hp;
                let delta =
                    compute_skill_delta(&mut self.rng, def.resource_amounts[0], target, max_hp);
                self.apply_hp_with_notices(
                    target,
                    delta,
                    source as i32,
                    visible[target],
                    &mut publish,
                )
            } else {
                0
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
                actor
                    .vitals
                    .change_mp_with_notices(delta, visible[target], |n| publish(target, n))
            } else {
                0
            };
            last_hp_delta = hp_change;
            // Native 0x4f2690 (`ApplySkill`) special hooks.
            if def.id == 0x1069 {
                let target_hp_after = self.actors[target].as_ref().unwrap().vitals.current.hp;
                let heal = ((target_hp_before - target_hp_after) / 2).abs();
                if heal != 0 {
                    report.source_hp_change +=
                        self.apply_hp_with_notices(source, heal, -1, visible[source], &mut publish);
                }
            } else if def.id == 0x10d0 {
                let mp_gain = hp_change.abs();
                if mp_gain != 0 {
                    let caster = self.actors[source].as_mut().unwrap();
                    report.source_mp_change +=
                        caster
                            .vitals
                            .change_mp_with_notices(mp_gain, false, |n| publish(source, n));
                }
            } else if def.id == 0x1132 {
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
                if theft.money != 0 {
                    self.money += theft.money;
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
        // Native 0x4f2910: deduct caster Qi, MP, and extra-cost prerequisites after target resolution.
        if def.qi_cost != 0 {
            let caster = self.actors[source].as_mut().unwrap();
            caster
                .vitals
                .change_qi_with_notices(-def.qi_cost, false, |n| publish(source, n));
        }
        if def.mp_cost != 0 {
            let caster = self.actors[source].as_mut().unwrap();
            caster
                .vitals
                .change_mp_with_notices(-def.mp_cost, false, |n| publish(source, n));
        }
        match def.prerequisite {
            10 => {
                let cost = if def.id == 0x1006 {
                    last_hp_delta
                } else {
                    def.prerequisite_value
                };
                self.money -= cost;
                report.money_change -= cost;
            }
            16 => {
                report.consumed_item_id = Some(0x17e1);
            }
            _ => {}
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
        let level = self.actor(source).unwrap().level;
        let formation = self.actor(source).unwrap().formation;
        let mut report = SpellReport {
            targets: vec![],
            qi_change: 0,
            mp_change: 0,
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
            if matches!(spell.kind, 1 | 3) && spell.conditions[24] == 2 {
                self.revive_dead_actor(target);
            }
            let actor = self.actors[target].as_mut().unwrap();
            let mut poison_changed = false;
            for (index, &request) in spell.conditions[..5].iter().enumerate() {
                if request != 0 {
                    poison_changed |= actor.poison.set(
                        index,
                        request == 1,
                        actor.vitals.invulnerable,
                        actor.poison_immune,
                    );
                }
            }
            let mut speed_modifier_changed = false;
            for (index, &request) in spell.conditions[5..13].iter().enumerate() {
                if request != 0
                    && actor
                        .stat_modifiers
                        .set(index, request == 1, actor.vitals.invulnerable)
                    && index >= 6
                {
                    speed_modifier_changed = true;
                }
            }
            let sleep_duration = if spell.conditions[16] == 1 {
                ((self.rng.next_u15() % 7) + 2) as i16
            } else {
                0
            };
            let actor = self.actors[target].as_mut().unwrap();
            if spell.conditions[13] != 0 {
                actor.set_hold_condition(spell.conditions[13] == 1);
            }
            if spell.conditions[14] != 0 {
                actor.set_magic_sealed_condition(spell.conditions[14] == 1);
            }
            if spell.conditions[15] != 0 {
                actor.set_item_sealed_condition(spell.conditions[15] == 1);
            }
            if spell.conditions[16] != 0 {
                actor.set_sleep_condition(spell.conditions[16] == 1, sleep_duration);
            }
            if spell.conditions[17] != 0 {
                actor.set_chaos_condition(spell.conditions[17] == 1);
            }
            if spell.conditions[18] != 0 {
                actor.set_berserk_condition(spell.conditions[18] == 1);
            }
            for (index, &request) in spell.conditions[19..22].iter().enumerate() {
                if request != 0 {
                    actor.set_barrier_condition(target, index, request == 1);
                }
            }
            if spell.conditions[22] != 0 {
                actor.set_invulnerable_condition(spell.conditions[22] == 1);
            }
            if spell.conditions[23] == 1 {
                actor.apply_dying_condition();
            }
            if speed_modifier_changed {
                let speed = actor.effective_speed();
                self.timeline.update_speed(target, speed);
            }
            let hp_change = if spell.resource_modes[0] == 2 {
                let actor = self.actors[target].as_ref().unwrap();
                let delta = actor
                    .vitals
                    .maximum
                    .hp
                    .saturating_sub(actor.vitals.current.hp);
                self.apply_hp_with_notices(target, delta, source as i32, visible[target], publish)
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
                let delta = match spell.resource_modes[0] {
                    1 => {
                        let max_hp = self.actors[target].as_ref().unwrap().vitals.maximum.hp;
                        ((i64::from(max_hp) * i64::from(raw_delta)) / 100) as i32
                    }
                    _ => raw_delta,
                };
                self.apply_hp_with_notices(target, delta, source as i32, visible[target], publish)
            } else {
                0
            };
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
        let caster = self.actors[source].as_mut().unwrap();
        let before = caster.vitals.current;
        caster.vitals.change_qi(spell.qi_cost.wrapping_neg());
        caster.vitals.change_mp(spell.mp_cost.wrapping_neg());
        report.qi_change = caster.vitals.current.qi.wrapping_sub(before.qi);
        report.mp_change = caster.vitals.current.mp.wrapping_sub(before.mp);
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
            actor.poison.finish_turn(index, actor.vitals.invulnerable);
            ticks.push(PoisonTick {
                index,
                requested_hp_change: delta,
                hp_change,
            });
        }
        let actor = self.actors[slot].as_mut().unwrap();
        for index in 0..3 {
            let active = match index {
                0 => actor.reflect,
                1 => actor.physical_barrier,
                _ => actor.magic_barrier,
            };
            if active && actor.barrier_remaining[index] > 0 {
                actor.barrier_remaining[index] = actor.barrier_remaining[index].saturating_sub(1);
                if actor.barrier_remaining[index] <= 0 && !actor.vitals.invulnerable {
                    actor.set_barrier_condition(slot, index, false);
                }
            }
        }
        if actor.cannot_evade && actor.hold_remaining > 0 {
            actor.hold_remaining = actor.hold_remaining.saturating_sub(1);
            if actor.hold_remaining <= 0 && !actor.vitals.invulnerable {
                actor.set_hold_condition(false);
            }
        }
        if actor.sleep && actor.sleep_remaining > 0 {
            actor.sleep_remaining = actor.sleep_remaining.saturating_sub(1);
            if actor.sleep_remaining <= 0 && !actor.vitals.invulnerable {
                actor.set_sleep_condition(false, 0);
            }
        }
        if actor.vitals.invulnerable && actor.invulnerable_remaining > 0 {
            actor.invulnerable_remaining = actor.invulnerable_remaining.saturating_sub(1);
            if actor.invulnerable_remaining <= 0 {
                actor.set_invulnerable_condition(false);
            }
        }
        if actor.stat_modifiers.finish_turn(actor.vitals.invulnerable) {
            let speed = actor.effective_speed();
            self.timeline.update_speed(slot, speed);
        }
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
        // Native 0x4ecc3f..0x4ecd10: per-turn equipment HP/Qi/MP % regeneration
        // (`+0x2a0/+0x2a4/+0x2a8`) when alive and below max.
        let regen = self.actors[slot].as_ref().and_then(|a| {
            (a.vitals.current.hp > 0).then_some((
                a.hp_regen_percent,
                a.qi_regen_percent,
                a.mp_regen_percent,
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
                    let count = inventory
                        .stacks()
                        .iter()
                        .filter(|stack| data.item(stack.id).is_some_and(is_native_category_0e_item))
                        .count();
                    if count > 0 {
                        let idx = (self.rng.next_u15() as usize) % count;
                        if let Some(item_id) = inventory.stacks().get(idx).map(|stack| stack.id) {
                            inventory.remove_stack(item_id);
                            return Some(item_id);
                        }
                    }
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

    /// Native `0x4f3e20` -> `0x4f44b2` (`SetRoleState(role, 25, false)`):
    /// if `target` is dead (`hp <= 0`), clears all conditions/statuses/modifiers,
    /// sets `hp = 0` ready for subsequent `ApplyResources` healing, releases timeline hold,
    /// and resets ATB progress to 0. No-op if the actor is already alive.
    fn revive_dead_actor(&mut self, target: usize) -> bool {
        let Some(actor) = self.actors.get_mut(target).and_then(Option::as_mut) else {
            return false;
        };
        if actor.vitals.removed || (actor.vitals.enabled && actor.vitals.current.hp > 0) {
            return false;
        }
        self.pending_deaths[target] = false;
        actor.death_credit = None;
        actor.vitals.enabled = true;
        actor.vitals.current.hp = 0;
        actor.vitals.defending = false;
        actor.poison.clear_on_death();
        actor.stat_modifiers = StatModifiers::default();
        actor.double_damage = false;
        actor.reflect = false;
        actor.physical_barrier = false;
        actor.magic_barrier = false;
        actor.barrier_remaining = [0; 3];
        actor.vitals.invulnerable = false;
        actor.invulnerable_remaining = 0;
        actor.magic_sealed = false;
        actor.item_sealed = false;
        actor.cannot_evade = false;
        actor.hold_remaining = 0;
        actor.sleep = false;
        actor.sleep_remaining = 0;
        actor.chaos = false;
        let speed = actor.effective_speed();
        self.timeline.hold_actor(target, false);
        self.timeline.reset_progress(target);
        self.timeline.update_speed(target, speed);
        true
    }

    fn apply_hp_with_notices(
        &mut self,
        slot: usize,
        mut delta: i32,
        source: i32,
        visible: bool,
        publish: &mut impl FnMut(usize, ResourceNotice) -> bool,
    ) -> i32 {
        let actor = self.actors[slot].as_mut().unwrap();
        // Native 0x4f2d2d..0x4f2d78: 5-piece money-shield set (`+0x2bc`)
        // absorbs incoming HP damage from party money before touching HP.
        if delta < 0 && actor.money_shield_set {
            let needed = delta.saturating_neg();
            if self.money >= needed {
                self.money = self.money.wrapping_sub(needed);
                return 0;
            }
            if self.money > 0 {
                let absorbed = self.money;
                self.money = 0;
                delta = delta.wrapping_add(absorbed);
            }
        }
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
            // Native `0x4f2e1f`: boss `738` (`0x2e2`) does not die at HP <= 0;
            // it runs `0x5136d0` cleanup and transforms in-place into `739` (`0x2e3`).
            if slot >= 5 && actor.role_id == Some(738) {
                self.pending_boss_transforms[slot] = Some(739);
            } else {
                self.pending_deaths[slot] = true;
                actor.death_credit = Some(DeathCredit {
                    source,
                    time: self.timeline.time(),
                });
            }
            actor.poison.clear_on_death();
            actor.stat_modifiers = StatModifiers::default();
            actor.double_damage = false;
            actor.reflect = false;
            actor.physical_barrier = false;
            actor.magic_barrier = false;
            actor.barrier_remaining = [0; 3];
            actor.vitals.invulnerable = false;
            actor.invulnerable_remaining = 0;
            actor.magic_sealed = false;
            actor.item_sealed = false;
            actor.cannot_evade = false;
            actor.hold_remaining = 0;
            actor.sleep = false;
            actor.sleep_remaining = 0;
            actor.chaos = false;
            self.timeline.reset_progress(slot);
        }
        after.wrapping_sub(before)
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
        let mut actor = super::setup::build_enemy_actor(definition, role_id);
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
mod tests {
    use super::*;

    fn actor() -> PhysicalActor {
        let mut actor = PhysicalActor::new(
            20,
            Attributes {
                hp: 10000,
                qi: 100,
                mp: 100,
                attack: 350,
                defense: 30,
                speed: 3,
                luck: 2,
                ..Default::default()
            },
            Resources {
                hp: 10000,
                qi: 0,
                mp: 100,
            },
        );
        actor.normal_attack = 924;
        actor.qi_gain = 8;
        actor
    }

    #[test]
    fn combined_barrier_requirements_use_owned_statuses_without_guessing_unknown_conditions() {
        use fileformats::pal3::gdb::CombinedActionDefinition;
        let rule = CombinedActionDefinition {
            id: 505,
            action: 4301,
            roles: [106, 101, 104, 0],
            formations: [6, 1, 2, 0],
            weapons: [5, 2, 6, 0],
            conditions: [0, 20, 21, -1],
            ..Default::default()
        };
        for physical in [false, true] {
            for magical in [false, true] {
                for unknown in [false, true] {
                    let mut rule = rule.clone();
                    if unknown {
                        rule.conditions[1] = 23;
                    }
                    let data = crate::openpal3::loaders::stats::test_data_with_combined_actions(
                        crate::openpal3::loaders::stats::test_data(),
                        vec![rule.clone()],
                    );
                    let mut actors = std::array::from_fn(|_| None);
                    for (member, slot) in [2, 0, 1].into_iter().enumerate() {
                        let mut actor = actor();
                        actor.role_id = Some(rule.roles[member]);
                        actor.formation = i32::from(rule.formations[member]);
                        actor.weapon_subtype = rule.weapons[member];
                        actors[slot] = Some(actor);
                    }
                    actors[0].as_mut().unwrap().physical_barrier = physical;
                    actors[1].as_mut().unwrap().magic_barrier = magical;
                    let battle = BattleState::new(actors, Opening::PartyReady, 1, 0)
                        .with_combined_actions(&data);
                    assert_eq!(
                        battle.unsupported_action_redirect(2, 4301),
                        (magical && (physical || unknown)).then_some(505),
                        "physical={physical} magical={magical} unknown={unknown}",
                    );
                }
            }
        }
    }

    #[test]
    fn invalid_and_unsupported_actions_leave_everything_unchanged() {
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(actor());
        let mut enemy = actor();
        enemy.normal_attack = 914;
        actors[5] = Some(enemy);
        let mut battle = BattleState::new(actors, Opening::Normal, 1, 200);
        let rng = *battle.rng();
        assert_eq!(
            battle.resolve_physical(11, 0),
            Err(AttackError::InvalidActor)
        );
        assert_eq!(
            battle.resolve_physical(0, 1),
            Err(AttackError::InvalidTarget)
        );
        assert_eq!(
            battle.resolve_physical(5, 0),
            Err(AttackError::UnsupportedOnHitEffect)
        );
        assert_eq!(*battle.rng(), rng);
        assert_eq!(battle.actor(0).unwrap().vitals.current.hp, 10000);
        assert_eq!(battle.money(), 200);
    }

    #[test]
    fn enemy_attack_914_steals_native_inventory_stack_like_4f2202() {
        use crate::openpal3::states::inventory::InventoryState;
        use fileformats::pal3::gdb::ItemDefinition;
        let non_recovery = ItemDefinition {
            id: 6001,
            category: 2,
            ..Default::default()
        };
        let mut recovery = ItemDefinition {
            id: 6002,
            category: 1,
            ..Default::default()
        };
        recovery.amounts[0] = 50;
        let data = crate::openpal3::loaders::stats::test_data_with_items(&[non_recovery, recovery]);

        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(actor());
        let mut enemy = actor();
        enemy.normal_attack = 914;
        // High luck guarantees the mode-4 proc roll succeeds.
        enemy.attributes.luck = 1000;
        actors[5] = Some(enemy);

        // With only non-category-0x0e items, 914 steals nothing and leaves the bag intact.
        let mut bag_no_0e = InventoryState::default();
        bag_no_0e.add_stack(6001, 5);
        let mut battle_no_0e = BattleState::new(actors.clone(), Opening::Normal, 7, 200);
        let rep_none = battle_no_0e
            .resolve_physical_with_inventory(5, 0, &mut bag_no_0e, &data)
            .unwrap();
        assert_eq!(rep_none.stolen_player_item, None);
        assert_eq!(bag_no_0e.quantity(6001), 5);

        // With 1 category-0x0e item at index 1, count == 1 so `rng % 1 == 0`:
        // native 0x4f2276 calls GetItem(0) on m_inventory and removes stack 0 (6001) completely.
        let mut bag = InventoryState::default();
        bag.add_stack(6001, 5);
        bag.add_stack(6002, 3);
        let mut battle = BattleState::new(actors, Opening::Normal, 7, 200);
        let rep = battle
            .resolve_physical_with_inventory(5, 0, &mut bag, &data)
            .unwrap();
        assert_eq!(rep.stolen_player_item, Some(6001));
        assert!(!bag.contains(6001));
        assert_eq!(bag.quantity(6002), 3);
    }

    #[test]
    fn must_fail_restores_only_the_final_enemy_slot_before_lethal_cleanup() {
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(actor());
        for slot in [9, 10] {
            let mut enemy = actor();
            enemy.vitals.current.hp = 1;
            enemy.vitals.defending = slot == 10;
            actors[slot] = Some(enemy);
        }
        let mut battle = BattleState::new(actors, Opening::Normal, 1, 0);
        battle.set_must_fail(true);
        battle.set_poison(10, 0, true).unwrap();
        assert_eq!(battle.resolve_physical(0, 10).unwrap().hp_change, 9999);
        assert_eq!(battle.actor(10).unwrap().vitals.current.hp, 10000);
        assert!(battle.actor(10).unwrap().vitals.defending);
        assert!(battle.actor(10).unwrap().poison.active[0]);
        assert_eq!(battle.resolve_physical(0, 9).unwrap().hp_change, -1);
        assert_eq!(battle.actor(9).unwrap().vitals.current.hp, 0);
    }

    #[test]
    fn death_credit_tracks_reflection_and_completed_hp_mutations_not_disabled_clears() {
        let mut actors = std::array::from_fn(|_| None);
        let mut party = actor();
        party.reflect = true;
        actors[0] = Some(party);
        let mut enemy = actor();
        enemy.vitals.current.hp = 1;
        actors[5] = Some(enemy);
        let mut battle = BattleState::new(actors, Opening::Normal, 1, 0);
        battle.timeline_mut().advance_to(1.0, [true; ACTOR_SLOTS]);
        assert!(battle.resolve_physical(5, 0).unwrap().reflected);
        assert_eq!(battle.take_deaths(), std::array::from_fn(|slot| slot == 5));
        assert_eq!(
            battle.actor(5).unwrap().death_credit,
            Some(DeathCredit {
                source: 0,
                time: 1.0
            })
        );
        battle.set_poison(5, 0, true).unwrap();
        battle.timeline_mut().advance_to(2.0, [true; ACTOR_SLOTS]);
        battle.apply_hp(5, 0, -1);
        assert!(battle.take_deaths()[5]);
        assert_eq!(
            battle.actor(5).unwrap().death_credit,
            Some(DeathCredit {
                source: -1,
                time: 2.0
            })
        );
        assert!(
            !battle
                .actor(5)
                .unwrap()
                .poison
                .active
                .iter()
                .any(|&value| value)
        );
        assert!(battle.normalize_resources()[5]);
        battle.set_poison(5, 0, true).unwrap();
        battle.apply_hp(5, 0, 0);
        assert_eq!(battle.take_deaths(), [false; ACTOR_SLOTS]);
        assert_eq!(
            battle.actor(5).unwrap().death_credit,
            Some(DeathCredit {
                source: -1,
                time: 2.0
            })
        );
        assert!(battle.actor(5).unwrap().poison.active[0]);
    }

    #[test]
    fn resource_update_disables_zero_hp_without_removing_or_reviving_actors() {
        let mut actors = std::array::from_fn(|_| None);
        let mut enemy = actor();
        enemy.vitals.current = Resources {
            hp: -1,
            qi: -1,
            mp: 20000,
        };
        enemy.death_credit = Some(DeathCredit {
            source: 0,
            time: 1.0,
        });
        actors[5] = Some(enemy);
        let mut disabled = actor();
        disabled.vitals.enabled = false;
        disabled.vitals.removed = true;
        actors[10] = Some(disabled);
        let mut battle = BattleState::new(actors, Opening::Normal, 1, 0);
        assert_eq!(
            battle.normalize_resources(),
            std::array::from_fn(|slot| slot == 5)
        );
        let enemy = battle.actor(5).unwrap();
        assert_eq!(
            (
                enemy.vitals.current.hp,
                enemy.vitals.current.qi,
                enemy.vitals.current.mp
            ),
            (0, 0, 20000)
        );
        assert!(!enemy.vitals.removed);
        assert_eq!(
            enemy.death_credit,
            Some(DeathCredit {
                source: 0,
                time: 1.0
            })
        );
        assert!(!battle.actor(10).unwrap().vitals.enabled);
        assert!(battle.actor(10).unwrap().vitals.removed);
        assert_eq!(battle.normalize_resources(), [false; ACTOR_SLOTS]);
        assert_eq!(battle.take_deaths(), [false; ACTOR_SLOTS]);
    }

    #[test]
    #[ignore = "requires PAL3_DEATH_ALPHA_ORACLE from the original executable"]
    fn fatal_presentation_requests_match_original_hp_mutations() {
        let oracle: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_DEATH_ALPHA_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in oracle["mutations"].as_array().unwrap() {
            let slot = case["source"].as_u64().unwrap() as usize;
            let mut actor = PhysicalActor::new(
                1,
                Attributes {
                    hp: 100,
                    ..Default::default()
                },
                Resources {
                    hp: case["hp"].as_i64().unwrap() as i32,
                    ..Default::default()
                },
            );
            actor.vitals.enabled = case["enabled"].as_bool().unwrap();
            actor.vitals.removed = case["removed"].as_bool().unwrap();
            actor.vitals.invulnerable = case["invulnerable"].as_bool().unwrap();
            let mut actors = std::array::from_fn(|_| None);
            actors[slot] = Some(actor);
            let mut battle = BattleState::new(actors, Opening::Normal, 1, 0);
            battle.apply_hp(slot, case["delta"].as_i64().unwrap() as i32, -1);
            assert_eq!(
                battle.actor(slot).unwrap().vitals.current.hp,
                case["hp_after"].as_i64().unwrap() as i32,
                "{case}"
            );
            let reset = !case["requests"].as_array().unwrap().is_empty();
            assert_eq!(
                battle.take_deaths(),
                std::array::from_fn(|index| index == slot && reset),
                "{case}"
            );
            assert_eq!(battle.take_deaths(), [false; ACTOR_SLOTS]);
        }
    }

    #[test]
    #[ignore = "requires PAL3_DEATH_UPDATE_ORACLE"]
    fn resource_update_matches_original_zero_hp_normalization() {
        use serde::Deserialize;

        #[derive(Deserialize)]
        struct Snapshot {
            current: [i32; 3],
            enabled: bool,
            removed: bool,
        }
        #[derive(Deserialize)]
        struct Case {
            slot: usize,
            current: [i32; 3],
            enabled: bool,
            removed: bool,
            result: Snapshot,
        }
        #[derive(Deserialize)]
        struct Oracle {
            cases: Vec<Case>,
        }
        let oracle: Oracle = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_DEATH_UPDATE_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        assert!(!oracle.cases.is_empty());
        for case in oracle.cases {
            let mut actors = std::array::from_fn(|_| None);
            let mut actor = actor();
            actor.vitals.maximum = Resources {
                hp: 100,
                qi: 100,
                mp: 100,
            };
            actor.vitals.current = Resources {
                hp: case.current[0],
                qi: case.current[1],
                mp: case.current[2],
            };
            actor.vitals.enabled = case.enabled;
            actor.vitals.removed = case.removed;
            actors[case.slot] = Some(actor);
            let mut battle = BattleState::new(actors, Opening::Normal, 1, 0);
            assert_eq!(
                battle.normalize_resources(),
                std::array::from_fn(|slot| {
                    slot == case.slot && case.enabled && !case.result.enabled
                })
            );
            let actor = battle.actor(case.slot).unwrap();
            assert_eq!(
                [
                    actor.vitals.current.hp,
                    actor.vitals.current.qi,
                    actor.vitals.current.mp
                ],
                case.result.current
            );
            assert_eq!(actor.vitals.enabled, case.result.enabled);
            assert_eq!(actor.vitals.removed, case.result.removed);
            assert_eq!(battle.normalize_resources(), [false; ACTOR_SLOTS]);
        }
    }

    #[test]
    fn hits_cancel_preparation_and_lethal_damage_resets_the_meter() {
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(actor());
        let mut enemy = actor();
        enemy.vitals.current.hp = 1;
        actors[5] = Some(enemy);
        let mut battle = BattleState::new(actors, Opening::Normal, 1, 200);
        battle.timeline_mut().begin_action(5, 35);
        let report = battle.resolve_physical(0, 5).unwrap();
        assert_eq!(report.outcome, AttackOutcome::Hit);
        assert_eq!(report.hp_change, -1);
        assert_eq!(battle.actor(5).unwrap().vitals.current.hp, 0);
        let meter = battle.timeline().meter(5).unwrap();
        assert_eq!((meter.ready, meter.action, meter.preparing), (0, 0, false));
    }

    #[test]
    fn reflection_redirects_damage_without_interrupting_or_charging_the_defender() {
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(actor());
        let mut enemy = actor();
        enemy.reflect = true;
        actors[5] = Some(enemy);
        let mut battle = BattleState::new(actors, Opening::Normal, 1, 200);
        battle.timeline_mut().begin_action(5, 35);
        let report = battle.resolve_physical(0, 5).unwrap();
        assert_eq!(report.outcome, AttackOutcome::Hit);
        assert!(report.reflected && report.hp_change < 0);
        assert_eq!(report.recipient, Some(0));
        assert_eq!(battle.actor(5).unwrap().vitals.current.hp, 10000);
        assert_eq!(battle.actor(5).unwrap().vitals.current.qi, 0);
        assert!(battle.timeline().meter(5).unwrap().preparing);
    }

    #[test]
    fn ordinary_on_hit_rng_uses_the_victim_not_other_party_members() {
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(actor());
        actors[5] = Some(actor());
        let mut baseline = BattleState::new(actors.clone(), Opening::Normal, 0, 200);
        let mut other = actor();
        other.level = 40;
        other.attributes.luck = 0;
        actors[1] = Some(other);
        let mut expanded = BattleState::new(actors, Opening::Normal, 0, 200);
        baseline.rng = CombatRng::new(0);
        expanded.rng = CombatRng::new(0);
        assert_eq!(
            baseline.resolve_physical(5, 0).unwrap(),
            expanded.resolve_physical(5, 0).unwrap()
        );
        assert_eq!(baseline.rng(), expanded.rng());
    }

    #[test]
    fn unsupported_equipment_on_either_participant_rejects_before_damage_or_rng() {
        for guarded in [0, 5] {
            let mut actors = std::array::from_fn(|_| None);
            actors[0] = Some(actor());
            actors[5] = Some(actor());
            actors[guarded].as_mut().unwrap().unsupported_equipment = true;
            let mut battle = BattleState::new(actors, Opening::PartyReady, 6, 200);
            let before = *battle.rng();
            assert_eq!(
                battle.resolve_physical(0, 5),
                Err(AttackError::UnsupportedEquipment)
            );
            assert_eq!(
                battle.resolve_physical(5, 0),
                Err(AttackError::UnsupportedEquipment)
            );
            assert_eq!(*battle.rng(), before);
            assert_eq!(battle.actor(0).unwrap().vitals.current.hp, 10000);
            assert_eq!(battle.actor(5).unwrap().vitals.current.hp, 10000);
        }
    }

    #[test]
    fn special_skills_and_prerequisites_match_native_hooks() {
        use crate::openpal3::states::{inventory::InventoryState, magic::MagicState};
        use fileformats::pal3::gdb::MagicDefinition;

        let make_skill = |id: u32, target_mode: u8, hp_amt: i16, prereq: i32, prereq_val: i32| {
            let mut m = MagicDefinition {
                id,
                name: format!("skill_{id:x}"),
                kind: 0,
                usable_by: [true; 5],
                target_mode,
                prerequisite: prereq,
                prerequisite_value: prereq_val,
                ..Default::default()
            };
            m.resource_amounts[0] = hp_amt;
            m
        };
        let data = crate::openpal3::loaders::stats::test_data_with_magic(&[
            make_skill(0x1005, 3, 0, -1, 0),       // steal
            make_skill(0x1006, 1, 0, 10, 0),       // 洒金笺 (level*2 + 40 HP heal, money cost)
            make_skill(0x1069, 3, -100, -1, 0),    // HP lifesteal (50% of actual HP lost)
            make_skill(0x10d0, 3, -80, -1, 0),     // MP drain (abs(hp_change))
            make_skill(0x10d1, 3, -200, 10, 1000), // 倾国银弹波 (1000 money cost)
            make_skill(0x10f0, 3, -50, 16, 1),     // prereq 16 (item 0x17e1)
            make_skill(0x1132, 3, -50, -1, 0),     // 4-turn HP drain (5%/10%/15%/0%) to slot 3
        ]);
        let mut magic = MagicState::default();
        for id in [0x1005, 0x1006, 0x1069, 0x10d0, 0x10d1, 0x10f0, 0x1132] {
            assert!(magic.learn(0, id, &data));
        }

        let mut actors = std::array::from_fn(|_| None);
        let mut hero = PhysicalActor::new(
            10,
            Attributes {
                hp: 500,
                qi: 100,
                mp: 200,
                ..Default::default()
            },
            Resources {
                hp: 200,
                qi: 100,
                mp: 20,
            },
        );
        hero.level = 10;
        actors[0] = Some(hero);
        let mut enemy = PhysicalActor::new(
            1,
            Attributes {
                hp: 1000,
                ..Default::default()
            },
            Resources {
                hp: 1000,
                qi: 0,
                mp: 0,
            },
        );
        enemy.steal_pool = StealPool {
            money: 50,
            item_id: 6001,
            item_count: 3,
        };
        actors[5] = Some(enemy);

        let mut zixuan = PhysicalActor::new(
            10,
            Attributes {
                hp: 500,
                ..Default::default()
            },
            Resources {
                hp: 100,
                qi: 0,
                mp: 0,
            },
        );
        zixuan.level = 10;
        actors[3] = Some(zixuan);
        let mut battle =
            BattleState::new(actors, Opening::PartyReady, 1, 1500).with_party_magic(magic);

        // 0x1132 arms 4-turn HP drain (5%/10%/15%/0% of target max HP) healing slot 3.
        battle
            .resolve_player_skill(0, 0x1132, SpellTargets::Single(5), None, &data)
            .unwrap();
        assert!(battle.actor(5).unwrap().drain_active);
        assert_eq!(battle.actor(5).unwrap().drain_ticks, 0);
        let enemy_hp_after_cast = battle.actor(5).unwrap().vitals.current.hp;
        // Tick 1: -5% of 1000 = -50, slot 3 +50 (100 -> 150).
        battle.process_poison_turn(5).unwrap();
        assert_eq!(
            battle.actor(5).unwrap().vitals.current.hp,
            enemy_hp_after_cast - 50
        );
        assert_eq!(battle.actor(3).unwrap().vitals.current.hp, 150);
        assert!(battle.actor(5).unwrap().drain_active);
        // Tick 2: -10% of 1000 = -100, slot 3 +100 (150 -> 250).
        battle.process_poison_turn(5).unwrap();
        assert_eq!(
            battle.actor(5).unwrap().vitals.current.hp,
            enemy_hp_after_cast - 150
        );
        assert_eq!(battle.actor(3).unwrap().vitals.current.hp, 250);
        assert!(battle.actor(5).unwrap().drain_active);
        // Tick 3: -15% of 1000 = -150, slot 3 +150 (250 -> 400).
        battle.process_poison_turn(5).unwrap();
        assert_eq!(
            battle.actor(5).unwrap().vitals.current.hp,
            enemy_hp_after_cast - 300
        );
        assert_eq!(battle.actor(3).unwrap().vitals.current.hp, 400);
        assert!(battle.actor(5).unwrap().drain_active);
        // Tick 4: 0% delta and deactivates (+0x56e = 0).
        battle.process_poison_turn(5).unwrap();
        assert_eq!(
            battle.actor(5).unwrap().vitals.current.hp,
            enemy_hp_after_cast - 300
        );
        assert_eq!(battle.actor(3).unwrap().vitals.current.hp, 400);
        assert!(!battle.actor(5).unwrap().drain_active);
        assert_eq!(battle.actor(5).unwrap().drain_ticks, 4);
        // Tick 5: inactive, no further drain.
        battle.process_poison_turn(5).unwrap();
        assert_eq!(
            battle.actor(5).unwrap().vitals.current.hp,
            enemy_hp_after_cast - 300
        );
        assert_eq!(battle.actor(3).unwrap().vitals.current.hp, 400);
        assert_eq!(battle.actor(5).unwrap().drain_ticks, 4);

        // 0x1005 steals money + item from enemy steal_pool.
        let rep = battle
            .resolve_player_skill(0, 0x1005, SpellTargets::Single(5), None, &data)
            .unwrap();
        assert!(rep.money_change > 0 && rep.money_change <= 50);
        assert_eq!(rep.stolen_items.len(), 1);
        assert_eq!(rep.stolen_items[0].0, 6001);
        assert!((1..=3).contains(&rep.stolen_items[0].1));

        // 0x1006 heals by slot0.level * 2 + 40 = 60 and deducts 60 money.
        let money_before = battle.money();
        let rep = battle
            .resolve_player_skill(0, 0x1006, SpellTargets::Single(0), None, &data)
            .unwrap();
        assert_eq!(rep.targets[0].hp_change, 60);
        assert_eq!(rep.money_change, -60);
        assert_eq!(battle.money(), money_before - 60);
        assert_eq!(battle.actor(0).unwrap().vitals.current.hp, 260);

        // 0x1069 heals caster by 50% of actual HP lost by target.
        let hp_before = battle.actor(0).unwrap().vitals.current.hp;
        let rep = battle
            .resolve_player_skill(0, 0x1069, SpellTargets::Single(5), None, &data)
            .unwrap();
        let dmg = -rep.targets[0].hp_change;
        assert_eq!(rep.source_hp_change, dmg / 2);
        assert_eq!(
            battle.actor(0).unwrap().vitals.current.hp,
            hp_before + dmg / 2
        );

        // 0x10d0 drains abs(hp_change) MP to caster.
        let mp_before = battle.actor(0).unwrap().vitals.current.mp;
        let rep = battle
            .resolve_player_skill(0, 0x10d0, SpellTargets::Single(5), None, &data)
            .unwrap();
        assert_eq!(rep.source_mp_change, rep.targets[0].hp_change.abs());
        assert_eq!(
            battle.actor(0).unwrap().vitals.current.mp,
            mp_before + rep.targets[0].hp_change.abs()
        );

        // 0x10d1 deducts 1000 money; fails once money < 1000.
        let money_before = battle.money();
        let rep = battle
            .resolve_player_skill(0, 0x10d1, SpellTargets::Single(5), None, &data)
            .unwrap();
        assert_eq!(rep.money_change, -1000);
        assert_eq!(battle.money(), money_before - 1000);
        assert_eq!(
            battle.validate_player_skill(0, 0x10d1, SpellTargets::Single(5), None, &data),
            Err(SpellError::InsufficientMp)
        );

        // Prerequisite 16 requires item 0x17e1 and reports consumed_item_id.
        let mut inv = InventoryState::default();
        assert_eq!(
            battle.validate_player_skill(0, 0x10f0, SpellTargets::Single(5), Some(&inv), &data),
            Err(SpellError::InsufficientMp)
        );
        inv.add_stack(0x17e1, 1);
        let rep = battle
            .resolve_player_skill(0, 0x10f0, SpellTargets::Single(5), Some(&inv), &data)
            .unwrap();
        assert_eq!(rep.consumed_item_id, Some(0x17e1));
    }

    #[test]
    fn protect_interception_redirects_enemy_melee_and_grants_favor() {
        let mut actors = std::array::from_fn(|_| None);
        let mut hero = PhysicalActor::new(
            10,
            Attributes {
                hp: 200,
                qi: 100,
                mp: 100,
                attack: 60,
                defense: 10,
                speed: 20,
                luck: 5,
                elements: [0; 5],
            },
            Resources {
                hp: 150,
                qi: 0,
                mp: 50,
            },
        );
        hero.formation = 6;
        let mut heroine = PhysicalActor::new(
            10,
            Attributes {
                hp: 200,
                qi: 100,
                mp: 100,
                attack: 40,
                defense: 10,
                speed: 1,
                luck: 1,
                elements: [0; 5],
            },
            Resources {
                hp: 20, // <= 10% of 200
                qi: 0,
                mp: 50,
            },
        );
        heroine.favor = 50;
        let enemy = PhysicalActor::new(
            10,
            Attributes {
                hp: 200,
                qi: 100,
                mp: 100,
                attack: 120,
                defense: 10,
                speed: 50,
                luck: 5,
                elements: [0; 5],
            },
            Resources {
                hp: 200,
                qi: 0,
                mp: 0,
            },
        );
        actors[0] = Some(hero);
        actors[1] = Some(heroine);
        actors[5] = Some(enemy);
        let mut battle = BattleState::new(actors, Opening::Normal, 7, 100);
        battle.set_protect_target(Some(1));
        assert!(battle.can_protect_role(1));

        // Enemy melee targeting slot 1 is intercepted by slot 0 and grants +1 favor.
        let report = battle.resolve_physical(5, 1).unwrap();
        assert_eq!(report.outcome, AttackOutcome::Hit);
        assert!(report.protected);
        assert_eq!(report.recipient, Some(0));
        assert!(report.hp_change < 0);
        assert_eq!(
            battle.actor(0).unwrap().vitals.current.hp,
            150 + report.hp_change
        );
        assert_eq!(battle.actor(1).unwrap().vitals.current.hp, 20);
        assert_eq!(battle.actor(1).unwrap().favor, 51);
        assert_eq!(battle.favor_delta(1), 1);

        // Once slot 0 drops below 50% HP, Protect no longer intercepts.
        battle.actors[0].as_mut().unwrap().vitals.current.hp = 99;
        assert!(!battle.can_protect_role(1));
        let report2 = battle.resolve_physical(5, 1).unwrap();
        assert_eq!(report2.outcome, AttackOutcome::Hit);
        assert!(!report2.protected);
        assert_eq!(report2.recipient, Some(1));
        assert_eq!(battle.actor(0).unwrap().vitals.current.hp, 99);
        assert_eq!(battle.favor_delta(1), 1);
    }

    #[test]
    fn unsupported_weapon_proc_blocks_its_owner_attack_not_incoming_damage() {
        let mut actors = std::array::from_fn(|_| None);
        let mut party = actor();
        party.unsupported_weapon_on_hit = true;
        actors[0] = Some(party);
        actors[5] = Some(actor());
        let mut battle = BattleState::new(actors, Opening::PartyReady, 6, 200);
        let before = *battle.rng();
        assert_eq!(
            battle.resolve_physical(0, 5),
            Err(AttackError::UnsupportedOnHitEffect)
        );
        assert_eq!(*battle.rng(), before);
        assert!(battle.resolve_physical(5, 0).unwrap().hp_change < 0);
    }

    #[test]
    fn revive_spells_items_and_skills_restore_dead_allies_and_noop_living() {
        use crate::openpal3::states::inventory::InventoryState;
        use crate::openpal3::states::magic::MagicState;
        use fileformats::pal3::gdb::{ItemDefinition, MagicDefinition};

        let make_actor = |hp: i32, max_hp: i32, speed: i32| {
            PhysicalActor::new(
                10,
                Attributes {
                    hp: max_hp,
                    qi: 100,
                    mp: 200,
                    attack: 40,
                    defense: 10,
                    speed,
                    luck: 5,
                    elements: [0; 5],
                },
                Resources {
                    hp,
                    qi: 100,
                    mp: 200,
                },
            )
        };

        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(make_actor(150, 200, 20));
        actors[1] = Some(make_actor(0, 200, 15));
        actors[5] = Some(make_actor(100, 100, 10));

        let mut revive_item = ItemDefinition::default();
        revive_item.id = 6301;
        revive_item.name = "revive_item".to_owned();
        revive_item.category = 1;
        revive_item.use_scope = 1;
        revive_item.use_context = 1;
        revive_item.amounts[0] = 100;
        revive_item.conditions[24] = 2;

        let mut normal_heal_item = ItemDefinition::default();
        normal_heal_item.id = 6302;
        normal_heal_item.name = "heal_item".to_owned();
        normal_heal_item.category = 1;
        normal_heal_item.use_scope = 1;
        normal_heal_item.use_context = 1;
        normal_heal_item.amounts[0] = 100;

        let mut revive_spell = MagicDefinition::default();
        revive_spell.id = 5301;
        revive_spell.name = "revive_spell".to_owned();
        revive_spell.kind = 1;
        revive_spell.target_mode = 1;
        revive_spell.usable_by = [true; 5];
        revive_spell.mp_cost = 10;
        revive_spell.prerequisite = -1;
        revive_spell.resource_amounts[0] = 50;
        revive_spell.resource_modes[0] = 1; // +50% max HP
        revive_spell.conditions[24] = 2;
        revive_spell.elements[0] = true;

        let mut group_revive_spell = MagicDefinition::default();
        group_revive_spell.id = 5302;
        group_revive_spell.name = "group_revive".to_owned();
        group_revive_spell.kind = 1;
        group_revive_spell.target_mode = 2;
        group_revive_spell.usable_by = [true; 5];
        group_revive_spell.mp_cost = 20;
        group_revive_spell.prerequisite = -1;
        group_revive_spell.resource_amounts[0] = 40;
        group_revive_spell.conditions[24] = 2;
        group_revive_spell.elements[0] = true;

        let mut revive_skill = MagicDefinition::default();
        revive_skill.id = 0x1030;
        revive_skill.name = "revive_skill".to_owned();
        revive_skill.kind = 0;
        revive_skill.target_mode = 1;
        revive_skill.usable_by = [true; 5];
        revive_skill.mp_cost = 10;
        revive_skill.prerequisite = -1;
        revive_skill.resource_amounts[0] = 80;
        revive_skill.conditions[24] = 2;
        revive_skill.elements[0] = true;

        let data = crate::openpal3::loaders::stats::test_data_with_combat_items(
            &[],
            &[revive_spell, group_revive_spell, revive_skill],
            &[revive_item, normal_heal_item],
        );

        let mut magic = MagicState::default();
        magic.learn(0, 5301, &data);
        magic.learn(0, 5302, &data);
        magic.learn(0, 0x1030, &data);

        let mut battle = BattleState::new(actors, Opening::Normal, 1, 100).with_party_magic(magic);
        // Simulate real death transition (`normalize_resources` sets `vitals.enabled = false`).
        battle.normalize_resources();
        assert!(!battle.actor(1).unwrap().vitals.enabled);
        battle.actors[1].as_mut().unwrap().poison.active[0] = true;
        battle.actors[1]
            .as_mut()
            .unwrap()
            .stat_modifiers
            .set(0, true, false);
        battle.timeline_mut().set_progress(1, 500, 0, false);
        battle.timeline_mut().set_progress(0, 750, 0, false);

        let mut inv = InventoryState::default();
        inv.add_stack(6301, 2);
        inv.add_stack(6302, 2);

        // Non-revive heal item cannot target a dead ally.
        assert_eq!(
            battle.validate_player_item(0, 6302, SpellTargets::Single(1), &inv, &data),
            Err(SpellError::InvalidTarget)
        );

        // 1. Revive item restores dead ally, clears poison/modifiers, resets ATB to 0.
        let report = battle
            .resolve_player_item(0, 6301, SpellTargets::Single(1), &mut inv, &data)
            .unwrap();
        assert_eq!(report.targets[0].hp_change, 100);
        let ally = battle.actor(1).unwrap();
        assert!(ally.vitals.enabled);
        assert_eq!(ally.vitals.current.hp, 100);
        assert!(!ally.poison.active[0]);
        assert_eq!(ally.stat_modifiers, StatModifiers::default());
        assert_eq!(battle.timeline().meter(1).unwrap().ready, 0);

        // Kill ally again and test single-target percentage revive spell (+50% of 200 = 100).
        battle.actors[1].as_mut().unwrap().vitals.current.hp = 0;
        battle.normalize_resources();
        battle.timeline_mut().set_progress(1, 400, 0, false);
        let spell_report = battle
            .resolve_player_spell(0, 5301, SpellTargets::Single(1), [true; ACTOR_SLOTS], &data)
            .unwrap();
        assert!(spell_report.targets[0].hp_change >= 100);
        assert!(battle.actor(1).unwrap().vitals.enabled);
        assert_eq!(
            battle.actor(1).unwrap().vitals.current.hp,
            spell_report.targets[0].hp_change
        );
        assert_eq!(battle.timeline().meter(1).unwrap().ready, 0);

        // Kill ally again and test group revive spell: revives slot 1, heals slot 0,
        // and preserves living slot 0's ATB progress (native 0x4f44b2 no-op on living roles).
        battle.actors[1].as_mut().unwrap().vitals.current.hp = 0;
        battle.normalize_resources();
        battle.timeline_mut().set_progress(1, 600, 0, false);
        battle.timeline_mut().set_progress(0, 750, 0, false);
        let mut group = [false; ACTOR_SLOTS];
        group[0] = true;
        group[1] = true;
        let group_report = battle
            .resolve_player_spell(
                0,
                5302,
                SpellTargets::Group(group),
                [true; ACTOR_SLOTS],
                &data,
            )
            .unwrap();
        assert_eq!(group_report.targets.len(), 2);
        assert!(battle.actor(1).unwrap().vitals.enabled);
        assert!(group_report.targets[1].hp_change >= 40);
        assert_eq!(
            battle.actor(1).unwrap().vitals.current.hp,
            group_report.targets[1].hp_change
        );
        assert_eq!(battle.timeline().meter(1).unwrap().ready, 0);
        assert_eq!(
            battle.actor(0).unwrap().vitals.current.hp,
            150 + group_report.targets[0].hp_change
        );
        assert_eq!(battle.timeline().meter(0).unwrap().ready, 750);

        // Kill ally again and test revive skill (+80 HP).
        battle.actors[1].as_mut().unwrap().vitals.current.hp = 0;
        battle.normalize_resources();
        battle.timeline_mut().set_progress(1, 300, 0, false);
        let skill_report = battle
            .resolve_player_skill(0, 0x1030, SpellTargets::Single(1), Some(&inv), &data)
            .unwrap();
        assert!(skill_report.targets[0].hp_change >= 80);
        assert!(battle.actor(1).unwrap().vitals.enabled);
        assert_eq!(
            battle.actor(1).unwrap().vitals.current.hp,
            skill_report.targets[0].hp_change
        );
        assert_eq!(battle.timeline().meter(1).unwrap().ready, 0);
    }

    #[test]
    fn party_weapon_on_hit_proc_applies_first_matching_state_and_stops() {
        let mut actors = std::array::from_fn(|_| None);
        let mut hero = actor();
        // Native 0x4f2560 scans 0..23 in order and stops on the first proc:
        // state 3 (index 2 = Thunder poison) and state 14 (index 13 = Hold).
        hero.weapon_on_hit_chances[2] = 100;
        hero.weapon_on_hit_chances[13] = 100;
        let mut enemy = actor();
        enemy.attributes.luck = 0;
        actors[0] = Some(hero);
        actors[5] = Some(enemy);
        let mut battle = BattleState::new(actors, Opening::Normal, 7, 0);
        let report = battle.resolve_physical(0, 5).unwrap();
        assert_eq!(report.outcome, AttackOutcome::Hit);
        let target = battle.actor(5).unwrap();
        assert!(
            target.poison.active[2],
            "state 3 (Thunder poison) should proc"
        );
        assert!(
            !target.cannot_evade,
            "0x4f2560 returns immediately after the first successful proc"
        );
    }

    #[test]
    fn enemy_normal_attack_on_hit_procs_apply_status_mp_qi_absorb_and_random_poison() {
        // Case 901: Thunder poison (state 3) via luck chance (5 + src_luck - dst_luck).
        let mut actors = std::array::from_fn(|_| None);
        let mut hero = actor();
        hero.attributes.luck = 0;
        hero.vitals.current.mp = 25;
        hero.vitals.current.qi = 18;
        let mut enemy = actor();
        enemy.attributes.luck = 100; // chance = 105% -> guaranteed proc
        enemy.normal_attack = 901;
        enemy.vitals.current.mp = 0;
        enemy.vitals.current.qi = 0;
        actors[0] = Some(hero.clone());
        actors[5] = Some(enemy.clone());
        let mut battle = BattleState::new(actors, Opening::Normal, 3, 0);
        assert_eq!(
            battle.resolve_physical(5, 0).unwrap().outcome,
            AttackOutcome::Hit
        );
        assert!(battle.actor(0).unwrap().poison.active[2]);

        // Case 912: AbsorbMP(target -> source, 10) + AbsorbQi(target -> source, 10).
        let mut actors = std::array::from_fn(|_| None);
        enemy.normal_attack = 912;
        actors[0] = Some(hero.clone());
        actors[5] = Some(enemy.clone());
        let mut battle = BattleState::new(actors, Opening::Normal, 3, 0);
        assert_eq!(
            battle.resolve_physical(5, 0).unwrap().outcome,
            AttackOutcome::Hit
        );
        assert_eq!(battle.actor(0).unwrap().vitals.current.mp, 15);
        assert_eq!(battle.actor(5).unwrap().vitals.current.mp, 10);
        assert_eq!(battle.actor(5).unwrap().vitals.current.qi, 10);

        // Case 915: random poison 1..=5 unless poison_immune.
        let mut actors = std::array::from_fn(|_| None);
        enemy.normal_attack = 915;
        actors[0] = Some(hero);
        actors[5] = Some(enemy);
        let mut battle = BattleState::new(actors, Opening::Normal, 3, 0);
        assert_eq!(
            battle.resolve_physical(5, 0).unwrap().outcome,
            AttackOutcome::Hit
        );
        assert!(battle.actor(0).unwrap().poison.active.iter().any(|&p| p));
    }

    #[test]
    fn equipment_passives_apply_turn_regen_item_heal_bonus_and_money_shield() {
        // 1. Per-turn HP/Qi/MP % regen (0x4ecc3f..0x4ecd10).
        let mut actors = std::array::from_fn(|_| None);
        let mut hero = actor();
        hero.vitals.maximum = Resources {
            hp: 1000,
            qi: 100,
            mp: 200,
        };
        hero.vitals.current = Resources {
            hp: 500,
            qi: 40,
            mp: 100,
        };
        hero.hp_regen_percent = 10.0;
        hero.qi_regen_percent = 5.0;
        hero.mp_regen_percent = 15.0;
        hero.item_heal_bonus_percent = 10.0;
        hero.money_shield_set = true;
        actors[0] = Some(hero);
        actors[5] = Some(actor());
        let mut battle = BattleState::new(actors, Opening::Normal, 9, 5000);
        battle.process_poison_turn(0).unwrap();
        let after_regen = battle.actor(0).unwrap().vitals.current;
        // Native 0x4ecc72 multiplies by 0.01_f32 (0x56aa9c) before __ftol truncation.
        assert_eq!(after_regen.hp, 599);
        assert_eq!(after_regen.qi, 44);
        assert_eq!(after_regen.mp, 129);

        // 2. Item healing bonus % (0x4ef1c0): 100 HP + 10% = 110 HP.
        let mut potion = fileformats::pal3::gdb::ItemDefinition::default();
        potion.id = 6001;
        potion.name = "potion".to_owned();
        potion.category = 1;
        potion.use_scope = 1;
        potion.use_context = 1;
        potion.amounts[0] = 100;
        let data =
            crate::openpal3::loaders::stats::test_data_with_combat_items(&[], &[], &[potion]);
        let mut inv = crate::openpal3::states::inventory::InventoryState::default();
        inv.add_stack(6001, 1);
        let item_rep = battle
            .resolve_player_item(0, 6001, SpellTargets::Single(0), &mut inv, &data)
            .unwrap();
        assert_eq!(item_rep.targets[0].hp_change, 110);
        assert_eq!(battle.actor(0).unwrap().vitals.current.hp, 709);

        // 3. 5-piece money-shield set (0x4f2d2d): absorbs full damage from money first,
        //    then absorbs remaining money and applies leftover damage to HP.
        let before_money = battle.money();
        let hit1 = battle.resolve_physical(5, 0).unwrap();
        assert_eq!(hit1.outcome, AttackOutcome::Hit);
        assert_eq!(hit1.hp_change, 0, "money should absorb full hit");
        assert!(battle.money() < before_money);
        assert_eq!(battle.actor(0).unwrap().vitals.current.hp, 709);

        battle.money = 1;
        let hit2 = battle.resolve_physical(5, 0).unwrap();
        assert_eq!(hit2.outcome, AttackOutcome::Hit);
        assert_eq!(battle.money(), 0);
        assert!(
            hit2.hp_change < 0,
            "leftover damage after money runs out hits HP"
        );
    }

    #[test]
    #[ignore = "requires PAL3_ATTACK_ORACLE"]
    fn full_original_physical_actions_match_resources_meter_effects_and_rng() {
        compare_native_attacks("PAL3_ATTACK_ORACLE", "cases");
    }

    #[test]
    #[ignore = "requires PAL3_THEFT_ORACLE"]
    fn full_original_theft_attacks_match_pools_publications_and_rng() {
        compare_native_attacks("PAL3_THEFT_ORACLE", "attacks");
    }

    fn compare_native_attacks(environment: &str, collection: &str) {
        use serde::Deserialize;
        #[derive(Deserialize)]
        struct ActorInput {
            level: i32,
            hp: i32,
            qi: i32,
            attack: i32,
            defense: i32,
            speed: i32,
            luck: i32,
            normal_attack: u32,
            qi_gain: i32,
            divisor: i32,
            reduced: bool,
            defending: bool,
            cannot_evade: bool,
            double_damage: bool,
            reflect: bool,
            barrier: bool,
            invulnerable: bool,
            removed: bool,
            money_shield: bool,
            counter: bool,
            critical_bonus: f32,
            elements: [u32; 5],
            enabled: bool,
            preparing: bool,
            #[serde(default)]
            weapon_on_hit_unsupported: bool,
        }
        #[derive(Deserialize)]
        struct Input {
            source: usize,
            target: usize,
            actors: [Option<ActorInput>; ACTOR_SLOTS],
            seed: u32,
            money: i32,
            #[serde(default)]
            chance: i32,
            #[serde(default)]
            pool: [i32; 3],
        }
        #[derive(Deserialize)]
        struct ActorResult {
            hp: i32,
            qi: i32,
            defending: bool,
            preparing: bool,
            ready: i32,
            action: i32,
        }
        #[derive(Deserialize)]
        struct ResultState {
            actors: [Option<ActorResult>; ACTOR_SLOTS],
            money: i32,
            seed: u32,
            draws: u32,
            critical: bool,
            evaded: bool,
            reflected: bool,
            missed: bool,
            blocked: bool,
            #[serde(default)]
            pool: [i32; 3],
            #[serde(default)]
            grants: Vec<(u32, i32)>,
            #[serde(default)]
            theft_called: bool,
        }
        #[derive(Deserialize)]
        struct Case {
            input: Input,
            result: ResultState,
        }
        let oracle: serde_json::Value =
            serde_json::from_slice(&std::fs::read(std::env::var(environment).unwrap()).unwrap())
                .unwrap();
        let cases: Vec<Case> = serde_json::from_value(oracle[collection].clone()).unwrap();
        assert!(!cases.is_empty());
        for (index, case) in cases.iter().enumerate() {
            let mut actors = std::array::from_fn(|slot| {
                case.input.actors[slot].as_ref().map(|a| {
                    let mut result = actor();
                    result.level = a.level;
                    result.attributes.attack = a.attack;
                    result.attributes.defense = a.defense;
                    result.attributes.speed = a.speed;
                    result.attributes.luck = a.luck;
                    result.vitals.current.hp = a.hp;
                    result.vitals.current.qi = a.qi;
                    result.normal_attack = a.normal_attack;
                    result.qi_gain = a.qi_gain;
                    result.hit_divisor = a.divisor;
                    result.reduced_pattern = a.reduced;
                    result.vitals.defending = a.defending;
                    result.cannot_evade = a.cannot_evade;
                    result.double_damage = a.double_damage;
                    result.reflect = a.reflect;
                    result.physical_barrier = a.barrier;
                    result.vitals.invulnerable = a.invulnerable;
                    result.vitals.removed = a.removed;
                    result.vitals.money_shield = a.money_shield;
                    result.counter = a.counter;
                    result.critical_bonus_percent = a.critical_bonus;
                    result.element_table = a.elements;
                    result.vitals.enabled = a.enabled;
                    result.unsupported_weapon_on_hit = a.weapon_on_hit_unsupported;
                    result
                })
            });
            actors[case.input.source]
                .as_mut()
                .unwrap()
                .steal_chance_percent = case.input.chance;
            let [money, item_id, item_count] = case.input.pool;
            actors[case.input.target].as_mut().unwrap().steal_pool = StealPool {
                money,
                item_id: item_id as u32,
                item_count,
            };
            let mut battle =
                BattleState::new(actors, Opening::Normal, case.input.seed, case.input.money);
            // The native action fixtures start after meter/weapon initialization.
            battle.rng = CombatRng::new(case.input.seed);
            for (slot, actor) in case.input.actors.iter().enumerate() {
                if let Some(actor) = actor {
                    battle.timeline.set_progress(
                        slot,
                        1000,
                        if actor.preparing { 500 } else { 0 },
                        actor.preparing,
                    );
                }
            }
            let report = battle
                .resolve_physical(case.input.source, case.input.target)
                .unwrap();
            assert_eq!(
                (
                    report.critical,
                    report.evaded,
                    report.reflected,
                    report.outcome == AttackOutcome::Miss,
                    report.outcome == AttackOutcome::Blocked
                ),
                (
                    case.result.critical,
                    case.result.evaded,
                    case.result.reflected,
                    case.result.missed,
                    case.result.blocked
                ),
                "rolls case {index}"
            );
            assert_eq!(
                (battle.money(), battle.rng().state(), battle.rng().draws()),
                (case.result.money, case.result.seed, case.result.draws),
                "RNG/money case {index}"
            );
            let pool = battle.actor(case.input.target).unwrap().steal_pool;
            assert_eq!(
                [pool.money, pool.item_id as i32, pool.item_count],
                case.result.pool,
                "loot pool {index}"
            );
            assert_eq!(
                report.theft.is_some(),
                case.result.theft_called,
                "theft call {index}"
            );
            assert_eq!(
                report
                    .theft
                    .and_then(|theft| theft.item)
                    .into_iter()
                    .collect::<Vec<_>>(),
                case.result.grants,
                "theft publication {index}"
            );
            for (slot, expected) in case.result.actors.iter().enumerate() {
                if let Some(expected) = expected {
                    let actual = battle.actor(slot).unwrap();
                    let meter = battle.timeline().meter(slot).unwrap();
                    assert_eq!(
                        (
                            actual.vitals.current.hp,
                            actual.vitals.current.qi,
                            actual.vitals.defending,
                            meter.preparing,
                            meter.ready,
                            meter.action
                        ),
                        (
                            expected.hp,
                            expected.qi,
                            expected.defending,
                            expected.preparing,
                            expected.ready,
                            expected.action
                        ),
                        "actor case {index}, slot {slot}"
                    );
                }
            }
        }
        eprintln!("Compared {} full native physical actions", cases.len());
    }

    #[test]
    fn flee_chance_and_roll_match_native_formula() {
        let mut actors: [Option<PhysicalActor>; ACTOR_SLOTS] = std::array::from_fn(|_| None);
        let mut hero = actor();
        hero.level = 10;
        hero.attributes.luck = 15;
        actors[0] = Some(hero);

        let mut enemy_a = actor();
        enemy_a.level = 5;
        enemy_a.attributes.luck = 12;
        actors[5] = Some(enemy_a);

        let mut enemy_b = actor();
        enemy_b.level = 8;
        enemy_b.attributes.luck = 10;
        actors[6] = Some(enemy_b);

        let mut battle = BattleState::new(actors, Opening::Normal, 0x1234, 0);

        // avg_enemy_level = (5 + 8) / 2 = 6; min_enemy_luck = min(12, 10) = 10
        // chance = ((15 - 10) * (10 - 6) + 3) * 10 = 230
        assert_eq!(battle.flee_chance_percent(0), Some(230));
        // Positive chance >= 100 always succeeds unless no_flee is set.
        assert_eq!(battle.roll_flee(0, false, false).unwrap(), true);
        assert_eq!(battle.roll_flee(0, true, true).unwrap(), false);

        // When chance <= 0, native 0x500e3d skips RNG draw and fails unless forced_flee.
        battle.actor_mut_for_test(0).unwrap().attributes.luck = 5;
        assert_eq!(battle.flee_chance_percent(0), Some(-170));
        let rng_before = *battle.rng();
        assert_eq!(battle.roll_flee(0, false, false).unwrap(), false);
        assert_eq!(*battle.rng(), rng_before);
        assert_eq!(battle.roll_flee(0, true, false).unwrap(), true);
        assert_eq!(*battle.rng(), rng_before);
    }

    #[test]
    fn hermit_and_dying_conditions_match_native_semantics() {
        use crate::openpal3::states::magic::MagicState;
        use fileformats::pal3::gdb::{MagicDefinition, RoleDefinition};

        let mut actors: [Option<PhysicalActor>; ACTOR_SLOTS] = std::array::from_fn(|_| None);
        actors[0] = Some(actor());
        actors[1] = Some(actor());
        actors[5] = Some(actor());

        let make_spell = |id: u32, kind: u8, target_mode: u8, cond_idx: usize, cond_val: i16| {
            let mut s = MagicDefinition {
                id,
                kind,
                target_mode,
                usable_by: [true; 5],
                prerequisite: -1,
                ..Default::default()
            };
            s.elements[0] = true;
            s.conditions[cond_idx] = cond_val;
            s
        };
        let data = crate::openpal3::loaders::stats::test_data_with_magic(&[
            make_spell(9100, 1, 1, 22, 1), // Hermit on
            make_spell(9101, 1, 1, 20, 1), // Physical barrier on
            make_spell(9102, 2, 3, 23, 1), // Dying on (enemy cast)
            make_spell(9103, 1, 1, 22, 2), // Hermit off
        ]);

        let mut magic = MagicState::default();
        for id in [9100, 9101, 9103] {
            assert!(magic.learn(0, id, &data));
        }

        let enemy_role = RoleDefinition {
            spells: [9102, 0, 0, 0],
            ..Default::default()
        };
        let enemy_profile = EnemyAiProfile::from_role(&enemy_role);

        let mut battle =
            BattleState::new(actors, Opening::Normal, 0x1234, 0).with_party_magic(magic);

        // Pre-apply mutually exclusive states in 14..=22 on slot 1.
        {
            let ally = battle.actor_mut_for_test(1).unwrap();
            ally.cannot_evade = true;
            ally.double_damage = true;
            assert!(ally.set_barrier_condition(1, 0, true));
            assert!(ally.reflect);
        }

        // Spell with conditions[22] = 1 enables Hermit (5 turns) and clears 14..=22.
        battle
            .resolve_player_spell(0, 9100, SpellTargets::Single(1), [true; ACTOR_SLOTS], &data)
            .unwrap();

        let ally = battle.actor(1).unwrap();
        assert!(ally.vitals.invulnerable);
        assert_eq!(ally.invulnerable_remaining, 5);
        assert!(!ally.cannot_evade);
        assert!(!ally.double_damage);
        assert!(!ally.reflect);

        // While Hermit is active, other conditions (barriers & Dying) are blocked (0x4f3e2b).
        battle
            .resolve_player_spell(0, 9101, SpellTargets::Single(1), [true; ACTOR_SLOTS], &data)
            .unwrap();
        assert!(!battle.actor(1).unwrap().physical_barrier);

        let hp_before = battle.actor(1).unwrap().vitals.current.hp;
        battle
            .resolve_enemy_spell(
                5,
                &enemy_profile,
                9102,
                SpellTargets::Single(1),
                [true; ACTOR_SLOTS],
                &data,
            )
            .unwrap();
        assert_eq!(battle.actor(1).unwrap().vitals.current.hp, hp_before);

        // Expires after 5 turn completions.
        for remaining in (1..=4).rev() {
            battle.process_poison_turn(1).unwrap();
            let ally = battle.actor(1).unwrap();
            assert!(ally.vitals.invulnerable);
            assert_eq!(ally.invulnerable_remaining, remaining);
        }
        battle.process_poison_turn(1).unwrap();
        let ally = battle.actor(1).unwrap();
        assert!(!ally.vitals.invulnerable);
        assert_eq!(ally.invulnerable_remaining, 0);

        // conditions[22] == 2 explicitly dispels active Hermit (state 23 bypasses lock).
        battle
            .resolve_player_spell(0, 9100, SpellTargets::Single(1), [true; ACTOR_SLOTS], &data)
            .unwrap();
        assert!(battle.actor(1).unwrap().vitals.invulnerable);
        battle
            .resolve_player_spell(0, 9103, SpellTargets::Single(1), [true; ACTOR_SLOTS], &data)
            .unwrap();
        assert!(!battle.actor(1).unwrap().vitals.invulnerable);
        assert_eq!(battle.actor(1).unwrap().invulnerable_remaining, 0);

        // Once Hermit is gone, Dying (conditions[23] == 1) clamps HP to max_hp / 10
        // and does not raise HP if already below max_hp / 10.
        let max_hp = battle.actor(1).unwrap().vitals.maximum.hp;
        battle
            .resolve_enemy_spell(
                5,
                &enemy_profile,
                9102,
                SpellTargets::Single(1),
                [true; ACTOR_SLOTS],
                &data,
            )
            .unwrap();
        assert_eq!(battle.actor(1).unwrap().vitals.current.hp, max_hp / 10);

        battle.actor_mut_for_test(1).unwrap().vitals.current.hp = 1;
        battle
            .resolve_enemy_spell(
                5,
                &enemy_profile,
                9102,
                SpellTargets::Single(1),
                [true; ACTOR_SLOTS],
                &data,
            )
            .unwrap();
        assert_eq!(battle.actor(1).unwrap().vitals.current.hp, 1);
    }

    #[test]
    fn seal_magic_seal_item_and_poison_immunity_match_native_semantics() {
        use crate::openpal3::states::inventory::InventoryState;
        use crate::openpal3::states::magic::MagicState;
        use fileformats::pal3::gdb::{ItemDefinition, MagicDefinition, RoleDefinition};

        let mut actors: [Option<PhysicalActor>; ACTOR_SLOTS] = std::array::from_fn(|_| None);
        actors[0] = Some(actor());
        actors[1] = Some(actor());
        actors[5] = Some(actor());

        let make_spell = |id: u32, kind: u8, target_mode: u8, cond_idx: usize, cond_val: i16| {
            let mut s = MagicDefinition {
                id,
                kind,
                target_mode,
                usable_by: [true; 5],
                prerequisite: -1,
                ..Default::default()
            };
            s.elements[0] = true;
            s.conditions[cond_idx] = cond_val;
            s
        };
        let make_item = |id: u32, cond_idx: usize, cond_val: i16| {
            let mut item = ItemDefinition {
                id,
                category: 1,
                use_context: 1,
                use_scope: 1,
                use_kind: 0,
                ..Default::default()
            };
            item.conditions[cond_idx] = cond_val;
            item
        };
        let data = crate::openpal3::loaders::stats::test_data_with_combat_items(
            &[],
            &[
                make_spell(9200, 2, 3, 14, 1), // Seal Magic (state 15)
                make_spell(9201, 2, 3, 15, 1), // Seal Item (state 16)
                make_spell(9203, 2, 3, 0, 1),  // Water poison (state 1)
                make_spell(9205, 1, 1, 15, 2), // Dispel Seal Item
            ],
            &[
                make_item(9301, 25, 1), // Poison Immunity (state 26)
                make_item(9302, 25, 2), // Dispel Poison Immunity
            ],
        );

        let mut magic = MagicState::default();
        assert!(magic.learn(0, 9205, &data));

        let mut inv = InventoryState::default();
        inv.add_stack(9301, 2);
        inv.add_stack(9302, 2);

        let enemy_role = RoleDefinition {
            spells: [9200, 9201, 9203, 0],
            ..Default::default()
        };
        let enemy_profile = EnemyAiProfile::from_role(&enemy_role);

        let mut battle =
            BattleState::new(actors, Opening::Normal, 0x1234, 0).with_party_magic(magic);

        // State 15 (Seal Magic) enables `magic_sealed` and clears mutually exclusive `14..=23`.
        battle
            .resolve_enemy_spell(
                5,
                &enemy_profile,
                9200,
                SpellTargets::Single(1),
                [true; ACTOR_SLOTS],
                &data,
            )
            .unwrap();
        assert_eq!(battle.actor(1).unwrap().native_condition(15), Some(true));
        assert_eq!(battle.actor(1).unwrap().native_condition(16), Some(false));

        // State 16 (Seal Item) enables `item_sealed` and clears state 15 (`0x4f3eaf`).
        battle
            .resolve_enemy_spell(
                5,
                &enemy_profile,
                9201,
                SpellTargets::Single(1),
                [true; ACTOR_SLOTS],
                &data,
            )
            .unwrap();
        assert_eq!(battle.actor(1).unwrap().native_condition(15), Some(false));
        assert_eq!(battle.actor(1).unwrap().native_condition(16), Some(true));

        // State 26 (Poison Immunity via item) coexists with `14..=23` and blocks poison.
        battle
            .resolve_player_item(0, 9301, SpellTargets::Single(1), &mut inv, &data)
            .unwrap();
        assert_eq!(battle.actor(1).unwrap().native_condition(16), Some(true));
        assert_eq!(battle.actor(1).unwrap().native_condition(26), Some(true));
        battle
            .resolve_enemy_spell(
                5,
                &enemy_profile,
                9203,
                SpellTargets::Single(1),
                [true; ACTOR_SLOTS],
                &data,
            )
            .unwrap();
        assert!(!battle.actor(1).unwrap().poison.active[0]);

        // Dispel state 16 (spell) and state 26 (item) via `conditions[...] == 2`.
        battle
            .resolve_player_spell(0, 9205, SpellTargets::Single(1), [true; ACTOR_SLOTS], &data)
            .unwrap();
        battle
            .resolve_player_item(0, 9302, SpellTargets::Single(1), &mut inv, &data)
            .unwrap();
        assert_eq!(battle.actor(1).unwrap().native_condition(16), Some(false));
        assert_eq!(battle.actor(1).unwrap().native_condition(26), Some(false));

        // AI respects `magic_sealed` (0x4f7608) and `item_sealed` (0x4f758b).
        battle.actor_mut_for_test(0).unwrap().ai = PlayerAiStrategy {
            enabled: true,
            attack: false,
            magic: true,
            skill: false,
            item: false,
            negative: true,
        };
        battle.actor_mut_for_test(0).unwrap().magic_sealed = true;
        assert_eq!(
            super::super::ai::choose_player_ai_action(&battle, 0, Some(&inv), Some(&data)),
            Some(super::super::ai::PlayerAiAction::Defend)
        );
    }

    #[test]
    fn hold_sleep_chaos_and_berserk_conditions_match_native_semantics() {
        use fileformats::pal3::gdb::{MagicDefinition, RoleDefinition};

        let mut actors = std::array::from_fn(|_| None);
        let mut a0 = actor();
        a0.vitals.current.mp = 200;
        a0.vitals.maximum.mp = 200;
        a0.formation = 6;
        let mut a1 = actor();
        a1.vitals.current.hp = 10;
        a1.vitals.maximum.hp = 200;
        let mut e5 = actor();
        e5.vitals.current.mp = 200;
        e5.vitals.maximum.mp = 200;
        actors[0] = Some(a0);
        actors[1] = Some(a1);
        actors[5] = Some(e5);

        let make_spell = |id: u32, kind: u8, target_mode: u8, cond_idx: usize, cond_val: i16| {
            let mut s = MagicDefinition {
                id,
                kind,
                target_mode,
                usable_by: [true; 5],
                prerequisite: -1,
                ..Default::default()
            };
            s.elements[0] = true;
            s.conditions[cond_idx] = cond_val;
            s
        };
        let data = crate::openpal3::loaders::stats::test_data_with_magic(&[
            make_spell(9400, 2, 3, 13, 1), // Hold (state 14, 4 turns)
            make_spell(9401, 2, 3, 16, 1), // Sleep (state 17, 2..=8 turns)
            make_spell(9402, 2, 3, 17, 1), // Chaos (state 18, permanent)
            make_spell(9403, 2, 3, 18, 1), // Berserk (state 19, permanent)
        ]);
        let enemy_role = RoleDefinition {
            spells: [9400, 9401, 9402, 9403],
            ..Default::default()
        };
        let enemy_profile = EnemyAiProfile::from_role(&enemy_role);
        let mut battle = BattleState::new(actors, Opening::Normal, 0x5678, 0);
        battle.set_protect_target(Some(1));
        assert!(battle.can_protect_role(1));

        // State 14 (Hold): 4-turn timer, blocks manual control, skips turn, blocks Protect (`0x4eeebd`).
        battle
            .resolve_enemy_spell(
                5,
                &enemy_profile,
                9400,
                SpellTargets::Single(0),
                [true; ACTOR_SLOTS],
                &data,
            )
            .unwrap();
        assert_eq!(battle.actor(0).unwrap().native_condition(14), Some(true));
        assert_eq!(battle.actor(0).unwrap().hold_remaining, 4);
        assert!(!battle.actor(0).unwrap().can_manually_control());
        assert!(battle.actor(0).unwrap().skips_turn());
        assert!(!battle.can_protect_role(1));
        for _ in 0..4 {
            battle.process_poison_turn(0).unwrap();
        }
        assert_eq!(battle.actor(0).unwrap().native_condition(14), Some(false));
        assert!(battle.can_protect_role(1));

        // State 17 (Sleep): 2..=8 turn timer, skips turn, immediately wakes on HP damage (`0x4f2dda`).
        battle
            .resolve_enemy_spell(
                5,
                &enemy_profile,
                9401,
                SpellTargets::Single(0),
                [true; ACTOR_SLOTS],
                &data,
            )
            .unwrap();
        assert_eq!(battle.actor(0).unwrap().native_condition(17), Some(true));
        assert!((2..=8).contains(&battle.actor(0).unwrap().sleep_remaining));
        assert!(battle.actor(0).unwrap().skips_turn());
        assert!(battle.apply_hp(0, -10, 5) < 0);
        assert_eq!(battle.actor(0).unwrap().native_condition(17), Some(false));
        assert_eq!(battle.actor(0).unwrap().sleep_remaining, 0);

        // State 18 (Chaos): clears `14..=23`, blocks manual control, allows friendly-fire physical attacks.
        battle
            .resolve_enemy_spell(
                5,
                &enemy_profile,
                9402,
                SpellTargets::Single(0),
                [true; ACTOR_SLOTS],
                &data,
            )
            .unwrap();
        assert_eq!(battle.actor(0).unwrap().native_condition(18), Some(true));
        assert!(!battle.actor(0).unwrap().can_manually_control());
        let chaos_choice = super::super::ai::choose_player_ai_action(&battle, 0, None, Some(&data));
        assert!(matches!(
            chaos_choice,
            Some(super::super::ai::PlayerAiAction::Attack { target }) if target != 0
        ));
        battle.resolve_physical(0, 1).unwrap();

        // State 19 (Berserk): clears Chaos (`0x4f3eaf`), blocks manual control, auto-attacks enemy.
        battle
            .resolve_enemy_spell(
                5,
                &enemy_profile,
                9403,
                SpellTargets::Single(0),
                [true; ACTOR_SLOTS],
                &data,
            )
            .unwrap();
        assert_eq!(battle.actor(0).unwrap().native_condition(18), Some(false));
        assert_eq!(battle.actor(0).unwrap().native_condition(19), Some(true));
        assert!(!battle.actor(0).unwrap().can_manually_control());
        assert_eq!(
            super::super::ai::choose_player_ai_action(&battle, 0, None, Some(&data)),
            Some(super::super::ai::PlayerAiAction::Attack { target: 5 })
        );
    }

    #[test]
    fn spirit_beads_consume_charges_without_depleting_inventory_and_item_1856_kills_unpoisoned() {
        use fileformats::pal3::gdb::ItemDefinition;
        let mut bead = ItemDefinition {
            id: 6119,
            category: 1,
            use_context: 1,
            use_scope: 1,
            use_kind: 0,
            ..Default::default()
        };
        bead.amounts[0] = 50;

        let mut poison_cure_or_kill = ItemDefinition {
            id: 0x1856,
            category: 1,
            use_context: 1,
            use_scope: 1,
            use_kind: 0,
            ..Default::default()
        };
        poison_cure_or_kill.conditions[0] = 2; // Cure wind poison
        poison_cure_or_kill.amounts[0] = 100;

        let data =
            crate::openpal3::loaders::stats::test_data_with_items(&[bead, poison_cure_or_kill]);

        let mut p0 = actor();
        p0.vitals.current.hp = 500;
        p0.vitals.maximum.hp = 1000;
        let mut p1 = p0.clone();
        p1.poison.active[0] = true;
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(p0);
        actors[1] = Some(p1);
        actors[5] = Some(actor());

        let mut battle = BattleState::new(actors, Opening::PartyReady, 1, 0);
        let mut inv = crate::openpal3::states::inventory::InventoryState::default();
        inv.add_stack(6119, 1);
        inv.add_stack(0x1856, 2);

        // 1. Spirit Bead starts with 3 charges (`0x40be1d`), enabled in CBItemList, preserves inventory stack.
        let rows = super::super::spell_selection::item_rows_with_charges(
            &data,
            &inv,
            0,
            battle.spirit_bead_charges(),
        );
        assert!(
            rows.iter()
                .find(|r| r.definition.id == 6119)
                .unwrap()
                .enabled
        );
        for expected_remaining in [2u8, 1, 0] {
            let report = battle
                .resolve_player_item(0, 6119, SpellTargets::Single(0), &mut inv, &data)
                .unwrap();
            assert_eq!(report.targets[0].hp_change, 50);
            assert_eq!(inv.quantity(6119), 1);
            assert_eq!(battle.spirit_bead_charges()[0], expected_remaining);
        }
        // At 0 charges: disabled in CBItemList (`0x4f9713`) and rejected with `NotOwned` (`0x4f70a0`).
        let rows_after = super::super::spell_selection::item_rows_with_charges(
            &data,
            &inv,
            0,
            battle.spirit_bead_charges(),
        );
        assert!(
            !rows_after
                .iter()
                .find(|r| r.definition.id == 6119)
                .unwrap()
                .enabled
        );
        assert_eq!(
            battle.resolve_player_item(0, 6119, SpellTargets::Single(0), &mut inv, &data),
            Err(SpellError::NotOwned)
        );

        // 2. Item `0x1856` (`6230`): cures/heals poisoned target (slot 1), kills non-poisoned target (slot 0).
        let cured = battle
            .resolve_player_item(0, 0x1856, SpellTargets::Single(1), &mut inv, &data)
            .unwrap();
        assert_eq!(cured.targets[0].hp_change, 100);
        assert!(!battle.actor(1).unwrap().poison.active[0]);
        assert!(battle.actor(1).unwrap().vitals.current.hp > 0);

        let killed = battle
            .resolve_player_item(0, 0x1856, SpellTargets::Single(0), &mut inv, &data)
            .unwrap();
        assert!(killed.targets[0].hp_change < 0);
        assert_eq!(battle.actor(0).unwrap().vitals.current.hp, 0);
    }

    #[test]
    fn player_item_special_use_kinds_match_native_4f1fa0() {
        use crate::openpal3::states::inventory::InventoryState;
        use fileformats::pal3::gdb::ItemDefinition;

        let random_poison_bomb = ItemDefinition {
            id: 6401,
            name: "五毒珠试".into(),
            category: 2,
            use_context: 1,
            use_scope: 3,
            use_kind: 1,
            ..Default::default()
        };
        let flee_item = ItemDefinition {
            id: 6402,
            name: "烟月神镜".into(),
            category: 1,
            use_context: 1,
            use_scope: 1,
            use_kind: 2,
            ..Default::default()
        };
        let shuffle_item = ItemDefinition {
            id: 6403,
            name: "换阵符".into(),
            category: 1,
            use_context: 1,
            use_scope: 1,
            use_kind: 25,
            ..Default::default()
        };
        let mut noop_with_heal = ItemDefinition {
            id: 6404,
            name: "特殊补血".into(),
            category: 1,
            use_context: 1,
            use_scope: 1,
            use_kind: 24,
            ..Default::default()
        };
        noop_with_heal.amounts[0] = 50;

        let data = crate::openpal3::loaders::stats::test_data_with_items(&[
            random_poison_bomb,
            flee_item,
            shuffle_item,
            noop_with_heal,
        ]);

        let mut p0 = actor();
        p0.formation = 1;
        p0.vitals.current.hp = 500;
        p0.vitals.maximum.hp = 1000;
        let mut p1 = actor();
        p1.formation = 2;
        let mut e5 = actor();
        e5.poison_immune = false;
        let mut e6 = actor();
        e6.poison_immune = true;

        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(p0);
        actors[1] = Some(p1);
        actors[5] = Some(e5);
        actors[6] = Some(e6);
        let mut battle = BattleState::new(actors, Opening::PartyReady, 42, 0);

        let mut inv = InventoryState::default();
        inv.add_stack(6401, 3);
        inv.add_stack(6402, 1);
        inv.add_stack(6403, 1);
        inv.add_stack(6404, 1);

        // use_kind == 1: random poison on vulnerable enemy; skipped if already poisoned or immune.
        let r1 = battle
            .resolve_player_item(0, 6401, SpellTargets::Single(5), &mut inv, &data)
            .unwrap();
        assert!(r1.targets[0].poison_changed);
        assert!(battle.actor(5).unwrap().poison.active.contains(&true));
        let rng_before = *battle.rng();
        let r1_again = battle
            .resolve_player_item(0, 6401, SpellTargets::Single(5), &mut inv, &data)
            .unwrap();
        assert!(!r1_again.targets[0].poison_changed);
        assert_eq!(*battle.rng(), rng_before);
        let r1_immune = battle
            .resolve_player_item(0, 6401, SpellTargets::Single(6), &mut inv, &data)
            .unwrap();
        assert!(!r1_immune.targets[0].poison_changed);
        assert!(!battle.actor(6).unwrap().poison.active.contains(&true));

        // use_kind == 2: guaranteed flee request.
        let r2 = battle
            .resolve_player_item(0, 6402, SpellTargets::Single(0), &mut inv, &data)
            .unwrap();
        assert!(r2.flee_requested);
        assert!(!r2.formations_shuffled);

        // use_kind == 25: 32-swap shuffle of party five-element positions 1..=6.
        let r3 = battle
            .resolve_player_item(0, 6403, SpellTargets::Single(0), &mut inv, &data)
            .unwrap();
        assert!(r3.formations_shuffled);
        let f0 = battle.actor(0).unwrap().formation;
        let f1 = battle.actor(1).unwrap().formation;
        assert!((1..=6).contains(&f0));
        assert!((1..=6).contains(&f1));
        assert_ne!(f0, f1);

        // use_kind == 24: native no-op falls through to normal resource recovery.
        let r4 = battle
            .resolve_player_item(0, 6404, SpellTargets::Single(0), &mut inv, &data)
            .unwrap();
        assert_eq!(r4.targets[0].hp_change, 50);
    }

    #[test]
    fn combined_action_resolves_targets_and_damage_like_native_4f2800() {
        use fileformats::pal3::gdb::CombinedActionDefinition;
        let data = crate::openpal3::loaders::stats::test_data_with_combined_actions(
            crate::openpal3::loaders::stats::test_data(),
            vec![
                // target_mode 3 (all enemies), HP damage (-1)
                CombinedActionDefinition {
                    name: "AllEnemyDmg".into(),
                    id: 501,
                    action: 0,
                    roles: [101, 104, 0, 0],
                    target_mode: 3,
                    amounts: [-1, 0, 0],
                    ..Default::default()
                },
                // target_mode 2 (single enemy with fallback to boss/highest HP), HP damage (-1)
                CombinedActionDefinition {
                    name: "SingleEnemyBoss".into(),
                    id: 502,
                    action: 0,
                    roles: [101, 0, 0, 0],
                    target_mode: 2,
                    amounts: [-1, 0, 0],
                    ..Default::default()
                },
                // target_mode 1 (all allies), HP+MP heal (+1, 0, +1)
                CombinedActionDefinition {
                    name: "AllAllyHeal".into(),
                    id: 503,
                    action: 0,
                    roles: [101, 104, 0, 0],
                    target_mode: 1,
                    amounts: [1, 0, 1],
                    ..Default::default()
                },
                // target_mode 0 (single ally), Qi restore (0, +1, 0)
                CombinedActionDefinition {
                    name: "SingleAllyQi".into(),
                    id: 504,
                    action: 0,
                    roles: [101, 0, 0, 0],
                    target_mode: 0,
                    amounts: [0, 1, 0],
                    ..Default::default()
                },
            ],
        );

        let mut actors = std::array::from_fn(|_| None);
        let mut a0 = actor();
        a0.vitals.current.hp = 500;
        a0.vitals.current.mp = 100;
        a0.vitals.current.qi = 10;
        a0.vitals.maximum.hp = 2000;
        a0.vitals.maximum.mp = 1000;
        a0.vitals.maximum.qi = 100;
        let mut a1 = a0.clone();
        a1.role_id = Some(104);
        a0.role_id = Some(101);
        let mut e5 = actor();
        e5.vitals.current.hp = 3000;
        e5.vitals.maximum.hp = 3000;
        let mut e6 = actor();
        e6.vitals.current.hp = 2500;
        e6.vitals.maximum.hp = 2500;
        e6.is_boss = true;
        actors[0] = Some(a0);
        actors[1] = Some(a1);
        actors[5] = Some(e5);
        actors[6] = Some(e6);

        let mut battle =
            BattleState::new(actors, Opening::PartyReady, 1, 0).with_combined_actions(&data);

        // target_mode 3: hits both living enemies (5 and 6) for negative HP delta.
        let r1 = battle
            .resolve_combined_action(0, 501, Some(5), [true; ACTOR_SLOTS], &data)
            .unwrap();
        assert_eq!(
            r1.targets.iter().map(|t| t.target).collect::<Vec<_>>(),
            vec![5, 6]
        );
        assert!(r1.targets.iter().all(|t| t.hp_change < 0));

        // target_mode 2 with ally initial_target (0): native 0x4f0360 falls back to boss (slot 6).
        let r2 = battle
            .resolve_combined_action(0, 502, Some(0), [true; ACTOR_SLOTS], &data)
            .unwrap();
        assert_eq!(r2.targets.len(), 1);
        assert_eq!(r2.targets[0].target, 6);
        assert!(r2.targets[0].hp_change < 0);

        // target_mode 1: heals HP and MP on all living allies (0 and 1).
        let r3 = battle
            .resolve_combined_action(0, 503, None, [true; ACTOR_SLOTS], &data)
            .unwrap();
        assert_eq!(
            r3.targets.iter().map(|t| t.target).collect::<Vec<_>>(),
            vec![0, 1]
        );
        assert!(
            r3.targets
                .iter()
                .all(|t| t.hp_change > 0 && t.mp_change > 0 && t.qi_change == 0)
        );

        // target_mode 0: restores Qi on single ally (slot 1).
        let r4 = battle
            .resolve_combined_action(0, 504, Some(1), [true; ACTOR_SLOTS], &data)
            .unwrap();
        assert_eq!(r4.targets.len(), 1);
        assert_eq!(r4.targets[0].target, 1);
        assert!(r4.targets[0].qi_change > 0);
        assert_eq!(r4.targets[0].hp_change, 0);
    }

    #[test]
    fn enemy_turn_escape_and_7372_attack_up_match_native_4ecd10_4ece88() {
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(actor());
        let mut escaper = actor();
        escaper.turn_escape_chance = 100;
        let mut berserker = actor();
        berserker.role_id = Some(7372);
        actors[5] = Some(escaper);
        actors[6] = Some(berserker);

        let mut battle = BattleState::new(actors, Opening::PartyReady, 1, 0);
        // Enemy 5 escapes on its turn without death_credit.
        battle.process_poison_turn(5).unwrap();
        let e5 = battle.actor(5).unwrap();
        assert!(e5.escaped);
        assert!(!e5.vitals.enabled);
        assert!(e5.vitals.removed);
        assert_eq!(e5.vitals.current.hp, 0);
        assert!(e5.death_credit.is_none());

        // Enemy 7372 gains Attack Up (native state 6) on its 3rd accepted turn, not before.
        battle.process_poison_turn(6).unwrap();
        assert_eq!(battle.actor(6).unwrap().native_condition(6), Some(false));
        battle.process_poison_turn(6).unwrap();
        assert_eq!(battle.actor(6).unwrap().native_condition(6), Some(false));
        battle.process_poison_turn(6).unwrap();
        assert_eq!(battle.actor(6).unwrap().native_condition(6), Some(true));
    }

    #[test]
    fn enemy_7378_and_7395_summoning_matches_native_4eceab_4f8bb0() {
        // Find a seed whose first u15 draw satisfies `(draw & 0x3ff) < 51`.
        let low_seed = (0u32..10_000)
            .find(|&s| (CombatRng::new(s).next_u15() & 0x3ff) < 51)
            .expect("seed with < 51 / 1024 draw");

        // 7378: no roll on turns 1..2; on turn >= 3 summons into first empty OR dead slot.
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(actor());
        let mut dead = actor();
        dead.vitals.enabled = false;
        dead.vitals.current.hp = 0;
        actors[5] = Some(dead);
        let mut summoner_7378 = actor();
        summoner_7378.role_id = Some(7378);
        summoner_7378.vitals.current.hp = 40;
        actors[6] = Some(summoner_7378);

        let mut battle = BattleState::new(actors, Opening::PartyReady, low_seed, 0);
        let (_, s1) = battle
            .process_poison_turn_with_notices(6, [false; ACTOR_SLOTS], |_, _| false)
            .unwrap();
        let (_, s2) = battle
            .process_poison_turn_with_notices(6, [false; ACTOR_SLOTS], |_, _| false)
            .unwrap();
        assert_eq!(s1, None);
        assert_eq!(s2, None);
        assert_eq!(battle.rng().draws(), 0);
        let (_, s3) = battle
            .process_poison_turn_with_notices(6, [false; ACTOR_SLOTS], |_, _| false)
            .unwrap();
        assert_eq!(s3, Some((5, 7378)));
        let cloned = battle.actor(5).unwrap();
        assert_eq!(cloned.role_id, Some(7378));
        assert!(cloned.vitals.enabled);
        assert_eq!(cloned.vitals.current.hp, cloned.vitals.maximum.hp);
        assert_eq!(cloned.formation, 1);
        assert_eq!(battle.timeline().meter(5).unwrap().ready, 0);

        // 7395: only rolls on turn == 2, and skips dead slot 5 to summon into empty slot 7.
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(actor());
        let mut dead = actor();
        dead.vitals.enabled = false;
        dead.vitals.current.hp = 0;
        actors[5] = Some(dead);
        let mut summoner_7395 = actor();
        summoner_7395.role_id = Some(7395);
        actors[6] = Some(summoner_7395);

        let mut battle = BattleState::new(actors, Opening::PartyReady, low_seed, 0);
        let (_, s1) = battle
            .process_poison_turn_with_notices(6, [false; ACTOR_SLOTS], |_, _| false)
            .unwrap();
        assert_eq!(s1, None);
        assert_eq!(battle.rng().draws(), 0);
        let (_, s2) = battle
            .process_poison_turn_with_notices(6, [false; ACTOR_SLOTS], |_, _| false)
            .unwrap();
        assert_eq!(s2, Some((7, 7395)));
        assert!(!battle.actor(5).unwrap().vitals.enabled);
        let cloned = battle.actor(7).unwrap();
        assert_eq!(cloned.role_id, Some(7395));
        assert_eq!(cloned.formation, 3);
        assert!(battle.timeline().meter(7).is_some());
        // Turn 3 must not roll again for 7395.
        let draws_after_t2 = battle.rng().draws();
        let (_, s3) = battle
            .process_poison_turn_with_notices(6, [false; ACTOR_SLOTS], |_, _| false)
            .unwrap();
        assert_eq!(s3, None);
        assert_eq!(battle.rng().draws(), draws_after_t2);
    }

    #[test]
    fn boss_738_transforms_in_place_into_739_at_zero_hp_without_dying() {
        use fileformats::pal3::gdb::RoleDefinition;

        let mut role_739 = RoleDefinition::default();
        role_739.id = 739;
        role_739.model = "B39".to_owned();
        role_739.level = 60;
        role_739.attributes[0] = 9000; // hp
        role_739.attributes[2] = 500; // mp
        role_739.attributes[5] = 45; // speed
        let data =
            crate::openpal3::loaders::stats::test_data_with_combat_items(&[role_739], &[], &[]);

        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(PhysicalActor::new(
            30,
            Attributes {
                hp: 500,
                qi: 0,
                mp: 100,
                attack: 100,
                defense: 20,
                speed: 20,
                luck: 10,
                elements: [0; 5],
            },
            Resources {
                hp: 500,
                qi: 0,
                mp: 100,
            },
        ));
        let mut boss = PhysicalActor::new(
            50,
            Attributes {
                hp: 100,
                qi: 0,
                mp: 100,
                attack: 80,
                defense: 20,
                speed: 25,
                luck: 10,
                elements: [0; 5],
            },
            Resources {
                hp: 100,
                qi: 0,
                mp: 100,
            },
        );
        boss.role_id = Some(738);
        boss.formation = 2;
        boss.chaos = true;
        actors[5] = Some(boss);

        let mut battle = BattleState::new(actors, Opening::PartyReady, 1, 0);
        assert_eq!(battle.apply_hp(5, -200, 0), -100);
        // 738 does NOT die: pending_deaths stays false, death_credit stays None, conditions cleared.
        assert!(!battle.pending_deaths[5]);
        assert!(battle.actor(5).unwrap().death_credit.is_none());
        assert!(!battle.actor(5).unwrap().chaos);
        assert_eq!(battle.take_pending_boss_transforms(), vec![(5, 739)]);
        assert!(battle.take_pending_boss_transforms().is_empty());

        let profile = battle
            .apply_boss_transform(5, 739, &data)
            .expect("739 role definition should transform slot 5");
        assert_eq!(profile.role_id, 739);
        let transformed = battle.actor(5).unwrap();
        assert_eq!(transformed.role_id, Some(739));
        assert_eq!(transformed.formation, 2);
        assert!(transformed.vitals.enabled);
        assert_eq!(transformed.vitals.current.hp, 9000);
        assert_eq!(transformed.vitals.maximum.hp, 9000);
        assert_eq!(battle.timeline().meter(5).unwrap().ready, 0);
    }
}
