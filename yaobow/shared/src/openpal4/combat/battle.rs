use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use anyhow::{Result, bail, ensure};

use crate::openpal4::gameplay::GameplayCatalog;
use crate::openpal4::states::persistent_state::{PLAYER_COUNT, Pal4PersistentState};

use super::catalog::{CombatCatalog, PrizeCategory};
use super::formulas::{
    atb_duration_ms, basic_physical_damage, crit_rate, flee_rate, initial_atb_progress,
    protect_rate, roll_block, roll_hit,
};
use super::rng::CombatRng;
use super::skills::execute_skill_chain;
use super::state::{
    BattleConfig, BattleOutcome, BattlePhase, CombatCommand, CombatEvent, CombatSide, CombatTarget,
    Combatant, CombatantId, CombatantStats, EncounterAdvantage, EncounterMonster, HpState,
    PhysicalImpact, PrizeTracker, ReserveMember, StatusKind,
};

pub const MAX_ACTIVE_PLAYERS: usize = 3;
pub const MAX_ENEMIES: usize = 6;

enum ActionTargets {
    Single(Option<CombatantId>),
    Group { side: CombatSide, index: usize },
}

impl ActionTargets {
    fn group(side: CombatSide) -> Self {
        Self::Group { side, index: 0 }
    }

    fn next(&mut self, sim: &BattleSimulation) -> Option<CombatantId> {
        match self {
            Self::Single(id) => id.take(),
            Self::Group { side, index } => {
                // Native +0x24 (0x430610) advances the cursor, not the actor.
                // Removal shifts later entries; a reserve is appended to the live vector.
                let mut roster = sim
                    .combatants
                    .iter()
                    .filter(|c| c.side == *side && sim.is_on_field(c))
                    .skip(*index);
                for c in &mut roster {
                    *index += 1;
                    if c.alive() {
                        return Some(c.id);
                    }
                }
                None
            }
        }
    }
}

#[derive(Clone, Copy)]
struct CastImpact {
    caster: CombatantId,
    side: CombatSide,
    target: CombatTarget,
    target_kind: i32,
    skill: i32,
    element: Option<usize>,
    hit_extra: f32,
}

#[derive(Clone, Copy)]
struct ItemImpact {
    actor: CombatantId,
    side: CombatSide,
    item: i32,
    anchor: CombatantId,
    target: CombatTarget,
    skill: i32,
}

#[derive(Clone, Copy)]
enum StrikeKind {
    Primary,
    Combo,
    Joint(CombatantId),
    JointCombo(CombatantId),
    Counter,
}

#[derive(Clone, Copy)]
struct StrikeImpact {
    attacker: CombatantId,
    target: CombatantId,
    protected: Option<CombatantId>,
    group: Option<CombatSide>,
    kind: StrikeKind,
}

impl StrikeImpact {
    fn started(self) -> CombatEvent {
        CombatEvent::PhysicalStrikeStarted {
            attacker: self.attacker,
            target: self.target,
            protected: self.protected,
            counter: matches!(self.kind, StrikeKind::Counter),
        }
    }
}

enum StrikeFollowUp {
    Strike(StrikeImpact),
    TryCounter(StrikeImpact),
}

struct PendingPhysical {
    turn_actor: CombatantId,
    turn_side: CombatSide,
    strike: StrikeImpact,
    follow_ups: VecDeque<StrikeFollowUp>,
    hit_targets: Vec<CombatantId>,
    damage: i32,
}

#[derive(Clone, Copy)]
struct AutomaticAttackTarget {
    id: CombatantId,
    side: CombatSide,
}

enum AutomaticAttack {
    Strike {
        turn_actor: CombatantId,
        turn_side: CombatSide,
        actor: CombatantId,
        target: AutomaticAttackTarget,
        protected_by: Option<CombatantId>,
    },
    Retiring {
        turn_actor: CombatantId,
        turn_side: CombatSide,
        actor: CombatantId,
        target: AutomaticAttackTarget,
    },
    Continue {
        turn_actor: CombatantId,
        turn_side: CombatSide,
        actor: CombatantId,
        target: AutomaticAttackTarget,
    },
}

enum AutomaticCastStage {
    Magic(i32, CombatTarget),
    Stunt(i32, CombatTarget),
    Item(ItemImpact),
    Retiring,
    Continue,
    CasterDeath,
}

struct AutomaticCast {
    caster: CombatantId,
    side: CombatSide,
    target_side: Option<CombatSide>,
    stage: AutomaticCastStage,
}

struct AutomaticKnockout {
    target: CombatantId,
    attacker: Option<CombatantId>,
    impact: Option<PhysicalImpact>,
    // A reflected knockout waits for the attacking actor's continuation.
    scans_remaining: Option<u8>,
}

/// Deterministic PAL4 ATB battle simulation core.
pub struct BattleSimulation {
    pub gameplay: Rc<GameplayCatalog>,
    pub catalog: Rc<CombatCatalog>,
    pub config: BattleConfig,
    pub phase: BattlePhase,
    pub bout_count: u32,
    pub current_wave: usize,
    pub total_waves: usize,
    pending_waves: Vec<Vec<i32>>,
    next_combatant_id: CombatantId,
    /// Defeated enemies removed from active combat (included in settlement).
    pub defeated_monsters: Vec<Combatant>,
    /// Off-field reserve monsters (`pal4_dump.exe` `0x57a410` / `0x57a690`, `[m + 0x33c] == 0`):
    /// overflow monsters (`#7+`) from chained encounters or `>6` `giAddCombatMonster` calls
    /// that immediately enter a freed slot `0..5` whenever an active monster dies or flees.
    pub(super) reserve_enemies: VecDeque<Combatant>,
    // Skill resolution can address the one monster being initialized or refreshed without
    // registering it in the active roster or exposing waiting monsters as valid targets.
    initializing_monster: Option<Combatant>,
    pub combatants: Vec<Combatant>,
    pub reserve: Vec<ReserveMember>,
    pub prize_tracker: PrizeTracker,
    pub killer_actors: Vec<CombatantId>,
    pub stolen_items: Vec<(i32, i32)>,
    pub stolen_money: i32,
    pub consumed_items: Vec<(i32, i32)>,
    pub consumed_money: i32,
    /// Active mid-battle scripted dialogue pausing ATB until dismissed (`speaker`, `text`).
    pub active_dialogue: Option<(String, String)>,
    /// Per-role (`role_slot`, matching `pal4_dump.exe` `0x539ea0` `[cbRole + 0x524]`) last
    /// executed non-swap player command (`0x57bab0` `R` key).
    pub last_commands: HashMap<usize, CombatCommand>,
    /// Active story plot value (`script_globals[0]`, matching native `[0x90af48]`),
    /// used by `cbRole::equipWeapon` (`0x539beb`) for Yun Tianhe's `120300` sword split.
    pub story_plot: i32,
    /// Snapshot of each party role's equipped weapon instance, including reserves.
    pub(super) weapon_infusions: [Option<i32>; PLAYER_COUNT],
    pub rng: CombatRng,
    timed_actions: bool,
    pending_cast: Option<CastImpact>,
    pending_physical: Option<PendingPhysical>,
    pending_automatic_attack: Option<AutomaticAttack>,
    pending_automatic_cast: Option<AutomaticCast>,
    automatic_cast_source: Option<CombatantId>,
    pending_automatic_knockouts: VecDeque<AutomaticKnockout>,
    unswept_automatic_knockouts: Vec<CombatantId>,
    automatic_round_start_actor: Option<CombatantId>,
    automatic_hit_trigger_actors: Option<(CombatantId, CombatantId)>,
    pending_item: Option<ItemImpact>,
}

impl BattleSimulation {
    /// Builds a battle from `Pal4PersistentState` party members (first 3 `in_team`
    /// members active, 4th in reserve) and a list of monster IDs (up to `MAX_ENEMIES`).
    pub fn from_party_and_monsters(
        gameplay: Rc<GameplayCatalog>,
        catalog: Rc<CombatCatalog>,
        state: &Pal4PersistentState,
        monster_ids: &[i32],
        config: BattleConfig,
    ) -> Result<Self> {
        let slots: Vec<(i32, usize)> = monster_ids
            .iter()
            .enumerate()
            .map(|(slot, &id)| (id, slot))
            .collect();
        Self::from_party_and_monster_slots(gameplay, catalog, state, &slots, config)
    }

    /// Builds a battle preserving explicit `(monster_id, slot_0_to_5)` formation
    /// slots (`pal4_dump.exe` `0x574d6f..0x574fa7`):
    /// - When only 1 party member is in the team, places them in center slot `1`
    ///   (`0x574f92..0x574f9a`).
    /// - First places monsters whose requested `slot < 6` is free into that exact
    ///   slot, then assigns remaining/auto (`>= 6` or colliding) monsters to the
    ///   first free slot in `0..6` (`0x574d6f..0x574ed8`).
    pub fn from_party_and_monster_slots(
        gameplay: Rc<GameplayCatalog>,
        catalog: Rc<CombatCatalog>,
        state: &Pal4PersistentState,
        monsters: &[(i32, usize)],
        config: BattleConfig,
    ) -> Result<Self> {
        let monsters: Vec<_> = monsters
            .iter()
            .map(|&(id, slot)| EncounterMonster::new(id, slot))
            .collect();
        let rng = CombatRng::new(config.rng_seed);
        Self::from_party_and_encounter_monsters_with_rng(
            gameplay, catalog, state, &monsters, config, rng,
        )
    }

    pub(crate) fn from_party_and_encounter_monsters_with_rng(
        gameplay: Rc<GameplayCatalog>,
        catalog: Rc<CombatCatalog>,
        state: &Pal4PersistentState,
        monsters: &[EncounterMonster],
        mut config: BattleConfig,
        rng: CombatRng,
    ) -> Result<Self> {
        ensure!(!monsters.is_empty(), "cannot start combat with 0 monsters");
        // Native `giPlayerForbidenSkill` is stored on persistent role state and applies to
        // every combat (both scripted `giStartCombat` and world encounters).
        config
            .forbidden_skills
            .extend(state.forbidden_skills().iter().copied());
        let mut combatants = Vec::new();
        let mut reserve = Vec::new();
        let mut next_id: CombatantId = 0;

        let mut ordered_roles: Vec<usize> = (0..PLAYER_COUNT)
            .filter(|&slot| state.player(slot).is_some_and(|p| p.in_team))
            .collect();
        if ordered_roles.is_empty() {
            ordered_roles.push(0);
        }
        let solo_party = ordered_roles.len() == 1;

        for (idx, role_slot) in ordered_roles.into_iter().enumerate() {
            let member = state.player(role_slot).cloned().unwrap_or_default();
            let role_def = gameplay.roles.get(&role_slot);
            let name = role_def
                .map(|r| r.name.clone())
                .unwrap_or_else(|| format!("Role{role_slot}"));
            let model = role_def.map(|r| r.model.clone()).unwrap_or_default();

            let total_stats = if !member.effective_stats.integers.is_empty() {
                member.effective_stats.clone()
            } else {
                gameplay
                    .levels
                    .get(&(role_slot, member.level.max(1)))
                    .map(|l| l.stats.clone())
                    .or_else(|| role_def.map(|r| r.stats.clone()))
                    .unwrap_or_default()
            };
            let mut stats = CombatantStats::from_character_stats(
                &total_stats,
                member.level.max(1),
                0,
                Default::default(),
            );
            if !member.base_stats.integers.is_empty() {
                stats.source_maxima = Some([
                    member.base_stats.integer("CA_MAX_HP"),
                    member.base_stats.integer("CA_MAX_MP"),
                ]);
            }
            if stats.additional_rage == 0 {
                stats.additional_rage = role_def
                    .map(|r| r.stats.integer("CA_ADDITIONAL_RAGE"))
                    .unwrap_or(5);
            }
            let physical_atk_target = role_def.map(|r| r.physical_atk_target).unwrap_or(0);
            let physical_atk_range = role_def.map(|r| r.physical_atk_range).unwrap_or(0);
            let hp = if member.hp > 0 {
                member.hp.min(stats.max_hp)
            } else {
                stats.max_hp
            };
            let mp = member.mp.clamp(0, stats.max_mp);
            let rage = member.rage.clamp(0, 100);
            let magics: Vec<i32> = member
                .learned_magics
                .iter()
                .flat_map(|list| list.iter().copied())
                .collect();
            let stunts: Vec<i32> = state.role_stunts(role_slot, &gameplay);
            let mut equip_skills: Vec<i32> = member
                .equipment
                .ids()
                .filter_map(|eq_id| gameplay.equipment.get(&eq_id))
                .map(|eq| eq.skill_id)
                .filter(|&sid| sid > 0)
                .collect();
            // Include forged / 注灵 (`magic_prescription` & `smith_prescriptions`) `PRA_SKILL_ID`s
            // attached to equipped item instances.
            for eq_slot in 0..6 {
                if let Some(forged) = state.equipped_forged_instance(role_slot, eq_slot) {
                    if let Some(rx_id) = forged.magic_prescription {
                        if let Some(rx) = gameplay.prescriptions.get(&rx_id) {
                            if rx.skill_id > 0 && !equip_skills.contains(&rx.skill_id) {
                                equip_skills.push(rx.skill_id);
                            }
                        }
                    }
                    for &rx_id in &forged.smith_prescriptions {
                        if let Some(rx) = gameplay.prescriptions.get(&rx_id) {
                            if rx.skill_id > 0 && !equip_skills.contains(&rx.skill_id) {
                                equip_skills.push(rx.skill_id);
                            }
                        }
                    }
                }
            }
            for &sid in &member.skills {
                if sid > 0 && !gameplay.stunts.contains_key(&sid) && !equip_skills.contains(&sid) {
                    equip_skills.push(sid);
                }
            }

            if idx < MAX_ACTIVE_PLAYERS {
                combatants.push(Combatant {
                    id: next_id,
                    side: CombatSide::Player,
                    slot: if solo_party { 1 } else { idx },
                    role_slot: Some(role_slot),
                    monster_id: None,
                    name,
                    model,
                    is_boss: false,
                    ai_type: 0,
                    stats,
                    hp,
                    mp,
                    rage,
                    atb_progress: 0.0,
                    defending: false,
                    fled: false,
                    action_count: 0,
                    pending_extra_attacks: 0,
                    statuses: Vec::new(),
                    magics,
                    stunts,
                    equip_skills,
                    equipped_weapon: member.equipment.weapon,
                    physical_atk_target,
                    physical_atk_range,
                    experience_reward: 0,
                    atk_added_rage: 0,
                    stealable_item_id: 0,
                    stealable_item_count: 0,
                    stealable_money: 0,
                    acted_count: 0,
                    took_damage: false,
                });
                next_id += 1;
            } else {
                reserve.push(ReserveMember {
                    id: next_id,
                    last_active_slot: None,
                    action_count: 0,
                    acted_count: 0,
                    took_damage: false,
                    role_slot,
                    name,
                    model,
                    stats,
                    hp,
                    mp,
                    rage,
                    magics,
                    stunts,
                    equip_skills,
                    equipped_weapon: member.equipment.weapon,
                    physical_atk_target,
                    physical_atk_range,
                });
                next_id += 1;
            }
        }

        let mut any_boss = false;
        let mut used_slots = [false; MAX_ENEMIES];
        let mut placed_monsters = Vec::with_capacity(monsters.len());
        let mut deferred_monsters = Vec::new();
        // `pal4_dump.exe` (`0x574d60..0x574ee6` + `0x57a410`):
        // Pass 1 places explicit `slot < 6` monsters into unoccupied slots;
        // Pass 2 assigns deferred/auto (`>= 6` or colliding) monsters to the first free
        // slot in `0..6`; any monster beyond the 6 active slots waits in `reserve_enemies`
        // (`[m + 0x33c] == 0`) and enters immediately when an active monster dies (`0x57a690`).
        for &entry in monsters {
            let req_slot = entry.preferred_slot;
            if req_slot < MAX_ENEMIES && !used_slots[req_slot] {
                used_slots[req_slot] = true;
                placed_monsters.push((entry, Some(req_slot)));
            } else {
                deferred_monsters.push(entry);
            }
        }
        for entry in deferred_monsters {
            let slot = used_slots.iter().position(|&used| !used);
            if let Some(free_slot) = slot {
                used_slots[free_slot] = true;
            }
            placed_monsters.push((entry, slot));
        }
        let mut initial_marks = Vec::new();
        let mut waiting_monsters = Vec::new();
        for (entry, slot) in placed_monsters {
            let monster_id = entry.monster_id;
            let def = catalog
                .monsters
                .get(&monster_id)
                .ok_or_else(|| anyhow::anyhow!("unknown PAL4 monster ID {monster_id}"))?;
            if def.is_boss {
                any_boss = true;
            }
            let mut monster =
                Combatant::from_monster(next_id, slot.unwrap_or(MAX_ENEMIES), def, 0.0);
            enroll_monster_passive_skills(&mut monster, &gameplay);
            if slot.is_some() {
                if entry.monster_ab_state == 1 {
                    initial_marks.push(next_id);
                }
                combatants.push(monster);
            } else {
                waiting_monsters.push((monster, entry.monster_ab_state));
            }
            next_id += 1;
        }

        let mut cfg = config;
        if any_boss {
            cfg.allow_flee = false;
        }
        let pending_waves = cfg.chain_waves.clone();
        let total_waves = 1 + pending_waves.len();

        let mut sim = Self {
            gameplay,
            catalog,
            config: cfg,
            phase: BattlePhase::AtbRunning,
            bout_count: 1,
            current_wave: 1,
            total_waves,
            pending_waves,
            next_combatant_id: next_id,
            defeated_monsters: Vec::new(),
            reserve_enemies: VecDeque::new(),
            initializing_monster: None,
            combatants,
            reserve,
            prize_tracker: PrizeTracker::default(),
            killer_actors: Vec::new(),
            stolen_items: Vec::new(),
            stolen_money: 0,
            consumed_items: Vec::new(),
            consumed_money: 0,
            active_dialogue: None,
            last_commands: HashMap::new(),
            story_plot: state.script_globals().first().copied().unwrap_or(0) as i32,
            weapon_infusions: std::array::from_fn(|role_slot| {
                state
                    .equipped_forged_instance(role_slot, 0)
                    .and_then(|instance| instance.magic_prescription)
            }),
            rng,
            timed_actions: false,
            pending_cast: None,
            pending_physical: None,
            pending_automatic_attack: None,
            pending_automatic_cast: None,
            automatic_cast_source: None,
            pending_automatic_knockouts: VecDeque::new(),
            unswept_automatic_knockouts: Vec::new(),
            automatic_round_start_actor: None,
            automatic_hit_trigger_actors: None,
            pending_item: None,
        };
        let mut init_events = Vec::new();
        sim.apply_everlasting_skills_for_all(&mut init_events);
        for id in initial_marks {
            sim.apply_initial_monster_ab_state(id, 1, &mut init_events);
        }
        for (monster, state) in waiting_monsters {
            sim.initialize_reserve_enemy(monster, state);
        }
        sim.initialize_atb_bars();
        Ok(sim)
    }

    /// Applies initial monster abnormal states (`cbMonsterManager::addMonster`,
    /// `pal4_dump.exe` `0x533390..0x5333a7`): when `MonsterAbState == 1`, calls
    /// `addState(17020, self)` on the newly spawned monster.
    fn apply_initial_monster_ab_state(
        &mut self,
        enemy_id: CombatantId,
        state: i32,
        events: &mut Vec<CombatEvent>,
    ) {
        if state == 1 {
            execute_skill_chain(self, enemy_id, 17020, None, 0.0, &[enemy_id], events, 0);
        }
    }

    fn initialize_reserve_enemy(&mut self, monster: Combatant, state: i32) {
        let id = monster.id;
        self.initializing_monster = Some(monster);
        let mut events = Vec::new();
        self.apply_everlasting_skills_for(id, &mut events);
        self.apply_initial_monster_ab_state(id, state, &mut events);
        let monster = self
            .initializing_monster
            .take()
            .expect("initializing reserve enemy");
        self.reserve_enemies.push_back(monster);
    }

    #[cfg(test)]
    pub(super) fn queue_test_reserve_enemy(&mut self, monster_id: i32) {
        let id = self.next_combatant_id;
        self.next_combatant_id += 1;
        let mut monster =
            Combatant::from_monster(id, MAX_ENEMIES, &self.catalog.monsters[&monster_id], 0.0);
        enroll_monster_passive_skills(&mut monster, &self.gameplay);
        self.initialize_reserve_enemy(monster, 0);
    }

    /// Initializes battle-start ATB bars matching `cbActionSequence::initATB`
    /// (`pal4_dump.exe` `0x527ea0..0x528155`):
    /// 1. Sort all combatants descending by ATB fill rate (`64 / atb_duration_ms`).
    /// 2. Pick `init_cursor` uniformly in `[cfg[24], cfg[25]]`, then step downward
    ///    by `(rate_i / total_rate) * init_cursor` per combatant, sampling uniformly
    ///    in `[cursor - step, cursor]` and advancing `cursor = t`.
    /// 3. For `PlayerSneak` (`advantage == 1`), set all players to `1.0` (`64.0f`)
    ///    without zeroing enemies; for `EnemyAmbush` (`advantage == 2`), set all
    ///    enemies to `1.0` (`64.0f`) without zeroing players.
    pub fn initialize_atb_bars(&mut self) {
        if self.combatants.is_empty() {
            return;
        }
        let rates: Vec<f32> = self
            .combatants
            .iter()
            .map(|c| {
                let dur = atb_duration_ms(&self.catalog.formulas, c.effective_speed() as f32);
                64.0 / dur
            })
            .collect();
        let total_rate: f32 = rates.iter().copied().sum();

        let mut order: Vec<usize> = (0..self.combatants.len()).collect();
        order.sort_by(|&a, &b| rates[b].total_cmp(&rates[a]));

        let init_cursor = initial_atb_progress(&self.catalog.formulas, &mut self.rng);
        let mut cursor = init_cursor;
        for idx in order {
            let step = if total_rate > 0.0 {
                (rates[idx] / total_rate) * init_cursor
            } else {
                0.0
            };
            let lo = (cursor - step).max(0.0);
            let hi = cursor.max(lo);
            let t = self.rng.range_f32(lo, hi).clamp(0.0, 1.0);
            self.combatants[idx].atb_progress = t;
            cursor = t;
        }

        match self.config.advantage {
            EncounterAdvantage::PlayerSneak => {
                for c in &mut self.combatants {
                    if c.side == CombatSide::Player {
                        c.atb_progress = 1.0;
                    }
                }
            }
            EncounterAdvantage::EnemyAmbush => {
                for c in &mut self.combatants {
                    if c.side == CombatSide::Enemy {
                        c.atb_progress = 1.0;
                    }
                }
            }
            EncounterAdvantage::Normal => {}
        }
    }

    /// Creates a minimal battle directly from pre-built combatants (used in unit tests).
    pub fn from_combatants(
        gameplay: Rc<GameplayCatalog>,
        catalog: Rc<CombatCatalog>,
        combatants: Vec<Combatant>,
        config: BattleConfig,
    ) -> Self {
        let next_combatant_id = combatants.iter().map(|c| c.id).max().map_or(0, |m| m + 1);
        let pending_waves = config.chain_waves.clone();
        let total_waves = 1 + pending_waves.len();
        let rng = CombatRng::new(config.rng_seed);
        let mut sim = Self {
            gameplay,
            catalog,
            config,
            phase: BattlePhase::AtbRunning,
            bout_count: 1,
            current_wave: 1,
            total_waves,
            pending_waves,
            next_combatant_id,
            defeated_monsters: Vec::new(),
            reserve_enemies: VecDeque::new(),
            initializing_monster: None,
            combatants,
            reserve: Vec::new(),
            prize_tracker: PrizeTracker::default(),
            killer_actors: Vec::new(),
            stolen_items: Vec::new(),
            stolen_money: 0,
            consumed_items: Vec::new(),
            consumed_money: 0,
            active_dialogue: None,
            last_commands: HashMap::new(),
            story_plot: 0,
            weapon_infusions: [None; PLAYER_COUNT],
            rng,
            timed_actions: false,
            pending_cast: None,
            pending_physical: None,
            pending_automatic_attack: None,
            pending_automatic_cast: None,
            automatic_cast_source: None,
            pending_automatic_knockouts: VecDeque::new(),
            unswept_automatic_knockouts: Vec::new(),
            automatic_round_start_actor: None,
            automatic_hit_trigger_actors: None,
            pending_item: None,
        };
        let mut init_events = Vec::new();
        sim.apply_everlasting_skills_for_all(&mut init_events);
        sim
    }

    pub fn dismiss_dialogue(&mut self) {
        self.active_dialogue = None;
    }

    pub fn is_skill_forbidden(&self, actor_id: CombatantId, skill_id: i32) -> bool {
        let Some(role_slot) = self.combatant(actor_id).and_then(|c| c.role_slot) else {
            return false;
        };
        self.config
            .forbidden_skills
            .contains(&(role_slot, skill_id))
    }

    pub fn combatant(&self, id: CombatantId) -> Option<&Combatant> {
        self.combatants
            .iter()
            .chain(self.initializing_monster.iter())
            .find(|c| c.id == id)
    }

    pub fn combatant_mut(&mut self, id: CombatantId) -> Option<&mut Combatant> {
        self.combatants
            .iter_mut()
            .chain(self.initializing_monster.iter_mut())
            .find(|c| c.id == id)
    }

    pub fn alive_ids(&self, side: CombatSide) -> Vec<CombatantId> {
        self.combatants
            .iter()
            .filter(|c| c.side == side && c.alive())
            .map(|c| c.id)
            .collect()
    }

    pub(super) fn is_on_field(&self, c: &Combatant) -> bool {
        // Ordinary defeated monsters can remain as snapshots, not roster entries.
        !c.fled
            && (c.alive()
                || c.side == CombatSide::Player
                || self
                    .pending_automatic_knockouts
                    .iter()
                    .any(|d| d.target == c.id)
                || self.is_unswept_automatic_knockout(c.id)
                || self
                    .config
                    .vip_monster_id
                    .is_some_and(|vip| c.monster_id == Some(vip)))
    }

    pub fn outcome(&self) -> BattleOutcome {
        if let BattlePhase::Ended(o) = self.phase {
            return o;
        }
        if !self.pending_automatic_knockouts.is_empty() {
            return BattleOutcome::Ongoing;
        }
        let players_alive = self
            .combatants
            .iter()
            .any(|c| c.side == CombatSide::Player && self.counts_for_automatic_settlement(c));
        let reserve_players_alive = self.reserve.iter().any(|r| r.hp > 0);
        let enemies_alive = self
            .combatants
            .iter()
            .any(|c| c.side == CombatSide::Enemy && self.counts_for_automatic_settlement(c));
        if !players_alive && !reserve_players_alive {
            return BattleOutcome::Defeat;
        }
        // `giConfigCombatVipMonster`: defeating the designated VIP monster wins immediately
        // even if summoned adds remain alive.
        if let Some(vip_id) = self.config.vip_monster_id {
            let has_vip = self
                .combatants
                .iter()
                .any(|c| c.side == CombatSide::Enemy && c.monster_id == Some(vip_id));
            let vip_alive = self.combatants.iter().any(|c| {
                c.side == CombatSide::Enemy
                    && c.monster_id == Some(vip_id)
                    && self.counts_for_automatic_settlement(c)
            });
            if has_vip && !vip_alive {
                return BattleOutcome::Victory;
            }
        }
        // Turn-limit survival battle.
        if let Some(max_bouts) = self.config.max_bouts {
            if self.bout_count > max_bouts {
                return BattleOutcome::Victory;
            }
        }
        if !enemies_alive && self.reserve_enemies.is_empty() {
            BattleOutcome::Victory
        } else {
            BattleOutcome::Ongoing
        }
    }

    fn is_unswept_automatic_knockout(&self, id: CombatantId) -> bool {
        self.unswept_automatic_knockouts.contains(&id)
    }

    fn counts_for_automatic_settlement(&self, combatant: &Combatant) -> bool {
        combatant.alive() || self.is_unswept_automatic_knockout(combatant.id)
    }

    /// Advances the ATB timeline by `delta_ms`.
    /// Stops as soon as a player combatant is ready for manual input, or resolves
    /// enemy / auto-controlled turns automatically.
    pub fn tick(&mut self, delta_ms: f32) -> Vec<CombatEvent> {
        let mut events = Vec::new();
        if !matches!(self.phase, BattlePhase::AtbRunning) {
            return events;
        }
        for death in &mut self.pending_automatic_knockouts {
            // The second child requires positive elapsed time since the first retired.
            if let Some(scans) = &mut death.scans_remaining
                && (*scans > 1 || (*scans == 1 && delta_ms > 0.0))
            {
                *scans -= 1;
            }
        }
        let mut published_knockout = false;
        while let Some(index) = self
            .pending_automatic_knockouts
            .iter()
            .position(|death| death.scans_remaining == Some(0))
        {
            let death = self.pending_automatic_knockouts.remove(index).unwrap();
            self.finish_knockout(death.target, death.attacker, death.impact, &mut events);
            published_knockout = true;
        }
        match self.pending_automatic_attack.take() {
            Some(AutomaticAttack::Strike {
                turn_actor,
                turn_side,
                actor,
                target,
                protected_by,
            }) => {
                self.resolve_automatic_attack(
                    turn_actor,
                    turn_side,
                    actor,
                    target,
                    protected_by,
                    &mut events,
                );
                return events;
            }
            Some(AutomaticAttack::Retiring {
                turn_actor,
                turn_side,
                actor,
                target,
            }) => {
                // The child marks itself finished one scan before its parent continues.
                self.pending_automatic_attack = Some(AutomaticAttack::Continue {
                    turn_actor,
                    turn_side,
                    actor,
                    target,
                });
                return events;
            }
            Some(AutomaticAttack::Continue {
                turn_actor,
                turn_side,
                actor,
                target,
            }) => {
                // QuickAttack chooses QuickDead before checking for another combo hit.
                for death in &mut self.pending_automatic_knockouts {
                    if death.target == actor && death.scans_remaining.is_none() {
                        death.scans_remaining = Some(3);
                    }
                }
                if !self.pending_automatic_knockouts.is_empty() {
                    self.pending_automatic_attack = Some(AutomaticAttack::Continue {
                        turn_actor,
                        turn_side,
                        actor,
                        target,
                    });
                    return events;
                }
                if self.outcome() == BattleOutcome::Ongoing
                    && let Some(source) = self.combatant_mut(actor)
                    && source.alive()
                    && source.pending_extra_attacks > 0
                {
                    // QuickAttack consumes one repeat at a time (0x005646f2).
                    source.pending_extra_attacks -= 1;
                    self.start_automatic_attack(turn_actor, turn_side, actor, target);
                    if self.pending_automatic_attack.is_some() {
                        return events;
                    }
                }
                self.finish_turn(turn_actor, turn_side, &mut events);
                if self.phase != BattlePhase::AtbRunning {
                    return events;
                }
            }
            None if published_knockout && self.pending_automatic_cast.is_none() => {
                let outcome = self.outcome();
                if outcome == BattleOutcome::Victory && !self.pending_waves.is_empty() {
                    self.advance_chain_wave(&mut events);
                } else if outcome != BattleOutcome::Ongoing {
                    self.phase = BattlePhase::Ended(outcome);
                    events.push(CombatEvent::BattleEnded { outcome });
                    return events;
                }
            }
            None => {}
        }
        if let Some(mut action) = self.pending_automatic_cast.take() {
            let result = match action.stage {
                AutomaticCastStage::Magic(magic, target) => {
                    self.automatic_cast_source = Some(action.caster);
                    let result = self.resolve_magic(action.caster, magic, target, &mut events);
                    self.automatic_cast_source = None;
                    Some(result)
                }
                AutomaticCastStage::Stunt(stunt, target) => {
                    self.automatic_cast_source = Some(action.caster);
                    let result = self.resolve_stunt(action.caster, stunt, target, &mut events);
                    self.automatic_cast_source = None;
                    Some(result)
                }
                AutomaticCastStage::Item(impact) => {
                    // QuickUseProperty polls the returned EFF14 handle, but Automatic
                    // Battle never initializes the group that could register it.
                    self.automatic_cast_source = Some(action.caster);
                    self.apply_item_impact(impact, false, &mut events);
                    self.automatic_cast_source = None;
                    Some(Ok(()))
                }
                AutomaticCastStage::Retiring => {
                    action.stage = AutomaticCastStage::Continue;
                    self.pending_automatic_cast = Some(action);
                    return events;
                }
                AutomaticCastStage::Continue | AutomaticCastStage::CasterDeath => {
                    if let Some(death) = self
                        .pending_automatic_knockouts
                        .iter_mut()
                        .find(|death| death.target == action.caster)
                    {
                        // The original checks the caster for QuickDead before the target sweep.
                        death.scans_remaining.get_or_insert(3);
                        action.stage = AutomaticCastStage::CasterDeath;
                        self.pending_automatic_cast = Some(action);
                        return events;
                    }
                    if matches!(action.stage, AutomaticCastStage::CasterDeath)
                        && !self.pending_automatic_knockouts.is_empty()
                        && !self
                            .combatants
                            .iter()
                            .any(|c| c.side == action.side && c.alive())
                    {
                        // The caster's death listener settles its own side before QuickEnd.
                        // Other Dying actors do not get the skipped target-team sweep.
                        let outcome = match action.side {
                            CombatSide::Player if !self.reserve.iter().any(|r| r.hp > 0) => {
                                Some(BattleOutcome::Defeat)
                            }
                            CombatSide::Enemy
                                if self.reserve_enemies.is_empty()
                                    && self.pending_waves.is_empty() =>
                            {
                                Some(BattleOutcome::Victory)
                            }
                            _ => None,
                        };
                        if let Some(outcome) = outcome {
                            self.pending_automatic_knockouts.clear();
                            self.unswept_automatic_knockouts.clear();
                            self.phase = BattlePhase::Ended(outcome);
                            events.push(CombatEvent::BattleEnded { outcome });
                            return events;
                        }
                    }
                    self.pending_automatic_knockouts.retain(|death| {
                        if death.scans_remaining.is_none() {
                            self.unswept_automatic_knockouts.push(death.target);
                            false
                        } else {
                            true
                        }
                    });
                    if matches!(action.stage, AutomaticCastStage::Continue)
                        && let Some(side) = action.target_side
                    {
                        self.sweep_automatic_cast_targets(action.caster, side, &mut events);
                    }
                    self.finish_turn(action.caster, action.side, &mut events);
                    if self.phase != BattlePhase::AtbRunning {
                        return events;
                    }
                    None
                }
            };
            if let Some(result) = result {
                if let Err(err) = result {
                    log::warn!(
                        "PAL4 Automatic Battle cast failed for {}: {err:#}",
                        action.caster
                    );
                }
                action.stage = AutomaticCastStage::Retiring;
                self.pending_automatic_cast = Some(action);
                return events;
            }
        }

        let automatic_rail = self.config.automatic_entry && !self.config.quick_combat;
        if self.has_pending_action() || (!automatic_rail && delta_ms <= 0.0) {
            return events;
        }

        // Evaluate scripted mid-battle triggers (BattleStart / TurnReached / BossHpBelowPercent).
        self.check_mid_battle_triggers(&mut events);
        if self.active_dialogue.is_some() {
            return events;
        }

        let delta_ms = if automatic_rail {
            let Some(delta_ms) = self.automatic_rail_advance_ms() else {
                return events;
            };
            delta_ms
        } else {
            delta_ms
        };
        // Advance ATB for all eligible combatants (`cbActionSequence::advanceActor`, `0x00527c40`).
        for c in &mut self.combatants {
            if !c.can_fill_atb() {
                continue;
            }
            let dur = atb_duration_ms(&self.catalog.formulas, c.effective_speed() as f32);
            c.atb_progress = (c.atb_progress + delta_ms / dur).min(1.0);
        }

        while matches!(self.phase, BattlePhase::AtbRunning) && !self.has_pending_action() {
            let ready = self
                .combatants
                .iter()
                .filter(|c| c.can_fill_atb() && c.atb_progress >= 1.0);
            let next_ready = if automatic_rail {
                // 0x00527cb0 compares fill rates, keeping the first on equality.
                ready.min_by(|a, b| {
                    let duration = |c: &Combatant| {
                        atb_duration_ms(&self.catalog.formulas, c.effective_speed() as f32)
                    };
                    duration(a).total_cmp(&duration(b))
                })
            } else {
                ready.max_by(|a, b| {
                    a.atb_progress
                        .total_cmp(&b.atb_progress)
                        .then_with(|| a.effective_speed().cmp(&b.effective_speed()))
                        .then_with(|| b.id.cmp(&a.id))
                })
            }
            .map(|c| {
                (
                    c.id,
                    c.side,
                    c.cannot_act(),
                    c.has_status(StatusKind::Mad),
                    c.has_status(StatusKind::Disorder),
                )
            });

            let Some((actor_id, side, cannot_act, is_mad, is_disordered)) = next_ready else {
                break;
            };

            // Native role readiness bypasses the rail after 50 completed round starts in Quick Combat.
            let skip_quick_role_rail = self.config.quick_combat
                && side == CombatSide::Player
                && self
                    .combatant(actor_id)
                    .is_some_and(|actor| actor.action_count >= 50);
            if let Some(c) = self.combatant_mut(actor_id) {
                c.defending = false;
                c.action_count += 1;
            }
            events.push(CombatEvent::TurnReady { actor: actor_id });

            // `cbCombatActor::onRoundStart` (`pal4_dump.exe` `0x0052b5e0..0x0052b62c`):
            // Periodic status ticks (`0x0056d790`), `ESTT_BOUT` triggers (`vtable[+0x104](6)`),
            // and status duration decrements (`0x005886b0`) all run at turn start BEFORE the
            // actor chooses a command (so self-buffs do not lose 1 turn on the cast turn).
            self.automatic_round_start_actor = automatic_rail.then_some(actor_id);
            self.tick_actor_statuses(actor_id, &mut events);
            self.automatic_round_start_actor = None;
            if automatic_rail
                && self
                    .combatant(actor_id)
                    .is_some_and(|c| c.hp == 0 && !c.fled)
            {
                if !self
                    .pending_automatic_knockouts
                    .iter()
                    .any(|d| d.target == actor_id)
                {
                    // Air Poison writes HP directly; equality with its drain can leave the actor Dying.
                    self.pending_automatic_knockouts
                        .push_back(AutomaticKnockout {
                            target: actor_id,
                            attacker: None,
                            impact: None,
                            scans_remaining: Some(3),
                        });
                }
                break;
            }
            let died_on_turn_start = !self.combatant(actor_id).is_some_and(Combatant::alive);
            // The ready notification follows round-start effects; the rail only owns active slots.
            if !skip_quick_role_rail
                && self.combatant(actor_id).is_some_and(|actor| {
                    actor.alive()
                        && actor.slot
                            < match actor.side {
                                CombatSide::Player => MAX_ACTIVE_PLAYERS,
                                CombatSide::Enemy => MAX_ENEMIES,
                            }
                })
            {
                events.push(CombatEvent::ActionRailReady { actor: actor_id });
            }

            if !died_on_turn_start && let Some(outcome) = self.check_round_limit_outcome(actor_id) {
                self.phase = BattlePhase::Ended(outcome);
                events.push(CombatEvent::BattleEnded { outcome });
                break;
            }

            // `Bound` / `Sleep` (snapshotted at turn ready) still skip this turn after ticking
            // and expiring their status, and an actor killed by an `ESTT_BOUT` trigger skips acting.
            if died_on_turn_start || cannot_act {
                if let Some(c) = self.combatant_mut(actor_id) {
                    c.atb_progress = 0.0;
                }
                self.process_reserve_replacements(&mut events);
                let outcome = self.outcome();
                if outcome == BattleOutcome::Victory && !self.pending_waves.is_empty() {
                    self.advance_chain_wave(&mut events);
                } else if outcome != BattleOutcome::Ongoing {
                    self.phase = BattlePhase::Ended(outcome);
                    events.push(CombatEvent::BattleEnded { outcome });
                }
                if automatic_rail {
                    break;
                }
                continue;
            }

            // Re-evaluate mind state after turn-start status expiration so a player whose
            // `Mad`/`Disorder` just expired regains command control on this turn.
            let (is_mad, is_disordered) = self
                .combatant(actor_id)
                .map(|c| {
                    (
                        c.has_status(StatusKind::Mad),
                        c.has_status(StatusKind::Disorder),
                    )
                })
                .unwrap_or((is_mad, is_disordered));

            if side == CombatSide::Player
                && !self.config.auto_fight
                && !self.config.automatic_entry
                && !is_mad
                && !is_disordered
            {
                self.phase = BattlePhase::AwaitingPlayerCommand(actor_id);
                break;
            }

            if automatic_rail
                && !self.unswept_automatic_knockouts.is_empty()
                && self
                    .combatants
                    .iter()
                    .filter(|c| c.side != side && self.is_on_field(c))
                    .all(|c| self.is_unswept_automatic_knockout(c.id))
            {
                // Both ready callbacks reject dispatch when every opponent is Dying.
                if let Some(actor) = self.combatant_mut(actor_id) {
                    actor.atb_progress = 0.0;
                }
                break;
            }

            // Enemy turn or auto-controlled player turn (`pal4_dump.exe` `onRoleReady` `0x57b500..0x57b5d7`:
            // both `combatMgr::isAutoBattle()` (`auto_fight` / QuickCombat) and Mad/Disorder
            // (`0x56ce20` -> aiType 98, `0x56ce60` -> aiType 99) dispatch through `cbActorAi::takeAction`).
            if let Some(cmd) = super::ai::choose_enemy_command(self, actor_id)
                && let Ok(mut step_events) = self.execute_command(actor_id, cmd)
            {
                events.append(&mut step_events);
                // Native readiness consumes the selected gauge after dispatch, before
                // QuickAttack's child scan, even if Protect substituted the strike source.
                if automatic_rail
                    && (self.pending_automatic_attack.is_some()
                        || self.pending_automatic_cast.is_some())
                    && let Some(actor) = self.combatant_mut(actor_id)
                {
                    actor.atb_progress = 0.0;
                }
            } else {
                // Native readiness clears ATB even when AI enqueues no action.
                if let Some(actor) = self.combatant_mut(actor_id) {
                    actor.atb_progress = 0.0;
                }
            }
            if automatic_rail {
                break;
            }
        }

        events
    }

    fn automatic_rail_advance_ms(&self) -> Option<f32> {
        // 0x00527ad0 searches for one ready actor in 20 ms steps, regardless of frame time.
        // Jump by the equivalent number of steps instead of rescanning each quantum.
        const STEP_MS: f32 = 20.0;
        let until_ready = self
            .combatants
            .iter()
            .filter(|c| c.can_fill_atb())
            .map(|c| {
                let duration = atb_duration_ms(&self.catalog.formulas, c.effective_speed() as f32);
                (1.0 - c.atb_progress) * duration
            })
            .min_by(f32::total_cmp)?;
        Some((until_ready / STEP_MS).ceil().max(1.0) * STEP_MS)
    }

    /// Submits a player command when `self.phase == AwaitingPlayerCommand(actor_id)`.
    pub fn submit_command(
        &mut self,
        actor_id: CombatantId,
        command: CombatCommand,
    ) -> Result<Vec<CombatEvent>> {
        ensure!(
            self.phase == BattlePhase::AwaitingPlayerCommand(actor_id),
            "not awaiting command for combatant {actor_id}"
        );
        let command_key = self
            .combatant(actor_id)
            .map(|actor| actor.role_slot.unwrap_or(actor.id as usize));
        let events = self.execute_command(actor_id, command.clone())?;
        if !matches!(command, CombatCommand::Swap { .. }) {
            if let Some(key) = command_key {
                self.last_commands.insert(key, command);
            }
        }
        Ok(events)
    }

    /// Remaining inventory count for `item_id` during the current battle
    /// (`base_count + stolen - consumed`).
    pub fn live_item_count(&self, base_count: i32, item_id: i32) -> i32 {
        let stolen: i32 = self
            .stolen_items
            .iter()
            .filter(|(id, _)| *id == item_id)
            .map(|(_, c)| *c)
            .sum();
        let consumed: i32 = self
            .consumed_items
            .iter()
            .filter(|(id, _)| *id == item_id)
            .map(|(_, c)| *c)
            .sum();
        base_count + stolen - consumed
    }

    /// Remaining party money during the current battle (`base_money + stolen - consumed`).
    pub fn live_money(&self, base_money: i32) -> i32 {
        base_money + self.stolen_money - self.consumed_money
    }

    /// Rebuilds the actor's last non-swap command for the `R` (Repeat) hotkey
    /// (`pal4_dump.exe` `0x57bab0` -> `0x539ea0`), re-validating resource costs
    /// (including live consumed/stolen items and money), status restrictions,
    /// and dead/concealed/fled single targets.
    pub fn build_repeat_command(
        &self,
        actor_id: CombatantId,
        base_item_count: impl Fn(i32) -> i32,
        base_money: i32,
    ) -> Option<CombatCommand> {
        let actor = self.combatant(actor_id)?;
        if !actor.alive() || actor.side != CombatSide::Player {
            return None;
        }
        let key = actor.role_slot.unwrap_or(actor.id as usize);
        let prev = self.last_commands.get(&key)?.clone();
        let retarget = |target: CombatTarget, allow_dead: bool| -> Option<CombatTarget> {
            match target {
                CombatTarget::Single(tid) => {
                    if let Some(t) = self.combatant(tid) {
                        let valid = !t.fled
                            && (t.alive() || allow_dead)
                            && (t.side != CombatSide::Enemy || t.is_targetable());
                        if valid {
                            return Some(CombatTarget::Single(tid));
                        }
                        let side = t.side;
                        let fallback = self
                            .combatants
                            .iter()
                            .find(|c| {
                                c.side == side
                                    && !c.fled
                                    && c.alive()
                                    && (side != CombatSide::Enemy || c.is_targetable())
                            })
                            .map(|c| c.id)?;
                        return Some(CombatTarget::Single(fallback));
                    }
                    let fallback = self
                        .combatants
                        .iter()
                        .find(|c| c.side == CombatSide::Enemy && c.is_targetable())
                        .map(|c| c.id)?;
                    Some(CombatTarget::Single(fallback))
                }
                other => Some(other),
            }
        };
        match prev {
            CombatCommand::Attack { target } => {
                let target = match retarget(CombatTarget::Single(target), false)? {
                    CombatTarget::Single(id) => id,
                    _ => return None,
                };
                Some(CombatCommand::Attack { target })
            }
            CombatCommand::Defend => Some(CombatCommand::Defend),
            CombatCommand::Flee => self.config.allow_flee.then_some(CombatCommand::Flee),
            CombatCommand::Magic { magic_id, target } => {
                if !actor.can_use_magic() || self.is_skill_forbidden(actor_id, magic_id) {
                    return None;
                }
                let magic = self.gameplay.magics.get(&magic_id)?;
                if actor.mp < magic.consumed_mp {
                    return None;
                }
                let is_revive = self.skill_is_revive(magic.attached_skill);
                let target = retarget(target, is_revive)?;
                Some(CombatCommand::Magic { magic_id, target })
            }
            CombatCommand::Stunt { stunt_id, target } => {
                if !actor.can_use_stunt() || self.is_skill_forbidden(actor_id, stunt_id) {
                    return None;
                }
                let stunt = self.gameplay.stunts.get(&stunt_id)?;
                if actor.rage < stunt.consumed_rage {
                    return None;
                }
                if let Some(meta) = self.catalog.stunt_meta.get(&stunt_id) {
                    if meta.consumed_money > 0 && self.live_money(base_money) < meta.consumed_money
                    {
                        return None;
                    }
                    for &(item_id, count) in &meta.consumed_items {
                        if item_id > 0
                            && count > 0
                            && self.live_item_count(base_item_count(item_id), item_id) < count
                        {
                            return None;
                        }
                    }
                }
                let is_revive = self
                    .catalog
                    .stunt_meta
                    .get(&stunt_id)
                    .is_some_and(|m| self.skill_is_revive(m.attached_skill));
                let target = retarget(target, is_revive)?;
                Some(CombatCommand::Stunt { stunt_id, target })
            }
            CombatCommand::Item { item_id, target } => {
                if !actor.can_use_item()
                    || self.live_item_count(base_item_count(item_id), item_id) <= 0
                {
                    return None;
                }
                let is_revive = self
                    .gameplay
                    .properties
                    .get(&item_id)
                    .is_some_and(|p| self.skill_is_revive(p.skill_id));
                let target = retarget(target, is_revive)?;
                Some(CombatCommand::Item { item_id, target })
            }
            CombatCommand::Swap { .. } => None,
        }
    }

    fn skill_is_revive(&self, mut skill_id: i32) -> bool {
        for _ in 0..8 {
            let Some(s) = self.gameplay.skills.get(&skill_id) else {
                break;
            };
            if s.function == 9100
                && ((s.parameters[3] as i32 == 43 && s.parameters[4] == 0.0)
                    || (s.parameters[6] as i32 == 43 && s.parameters[7] == 0.0))
            {
                return true;
            }
            if s.attached <= 0 || s.attached == skill_id {
                break;
            }
            skill_id = s.attached;
        }
        false
    }

    /// Original PAL4 forbids Quick Combat (`速战`) in boss battles.
    pub fn can_quick_combat(&self) -> bool {
        !self
            .combatants
            .iter()
            .any(|c| c.side == CombatSide::Enemy && c.is_boss)
    }

    /// Runs automatic combat until the battle ends (`速战` / `quickCombat`).
    ///
    /// Manual Quick Combat has its own simulation budget and shares the
    /// `cbStageDirectCenter::onQuickEnd` (`0x57aa30`) finish with Automatic Battle.
    pub fn run_quick_combat(&mut self, max_steps: usize) -> Vec<CombatEvent> {
        if self.has_pending_action() || !self.can_quick_combat() {
            return Vec::new();
        }
        self.config.quick_combat = true;
        self.config.auto_fight = true;
        self.active_dialogue = None;
        if let BattlePhase::AwaitingPlayerCommand(_) = self.phase {
            self.phase = BattlePhase::AtbRunning;
        }
        let mut all_events = Vec::new();
        for _ in 0..max_steps {
            if matches!(self.phase, BattlePhase::Ended(_)) {
                break;
            }
            all_events.extend(self.tick(250.0));
        }

        self.finish_quick_end(&mut all_events);
        all_events
    }

    pub(super) fn automatic_entry_timeout(&mut self) -> Vec<CombatEvent> {
        let mut events = Vec::new();
        if matches!(self.phase, BattlePhase::Ended(_)) {
            return events;
        }
        self.pending_automatic_attack = None;
        self.pending_automatic_cast = None;
        // The native timeout samples once, then takes the first joined role.
        if self.rng.next_u32() % 1000 >= 500
            && let Some(actor) = self
                .combatants
                .iter_mut()
                .find(|c| c.side == CombatSide::Player)
        {
            self.pending_automatic_knockouts.clear();
            self.unswept_automatic_knockouts.clear();
            actor.fled = true;
            events.push(CombatEvent::ActorFled { actor: actor.id });
            let outcome = BattleOutcome::Fled;
            self.phase = BattlePhase::Ended(outcome);
            events.push(CombatEvent::BattleEnded { outcome });
        } else {
            // QuickEnd cancels the queued actions, kills the monsters directly, and emits victory.
            let cancelled = std::mem::take(&mut self.pending_automatic_knockouts);
            let unswept = std::mem::take(&mut self.unswept_automatic_knockouts);
            let mut first_pass = true;
            loop {
                let enemies: Vec<_> = self
                    .combatants
                    .iter()
                    .filter(|c| {
                        c.side == CombatSide::Enemy
                            && (c.alive()
                                || (first_pass
                                    && (cancelled.iter().any(|d| d.target == c.id)
                                        || unswept.contains(&c.id))))
                    })
                    .map(|c| c.id)
                    .collect();
                if enemies.is_empty() {
                    break;
                }
                first_pass = false;
                for id in enemies {
                    if let Some(enemy) = self.combatant_mut(id) {
                        let delta = enemy.apply_hp_delta(-enemy.hp);
                        if delta != 0 {
                            events.push(CombatEvent::HpChanged {
                                target: id,
                                delta,
                                new_hp: enemy.hp,
                                attack_impact: None,
                            });
                        }
                    }
                    // Stage QuickEnd publishes the monster as both victim and source.
                    self.finish_knockout(id, Some(id), None, &mut events);
                }
            }
            let outcome = BattleOutcome::Victory;
            self.phase = BattlePhase::Ended(outcome);
            events.push(CombatEvent::BattleEnded { outcome });
        }
        events
    }

    // `cbStageDirectCenter::onQuickEnd` (0x57aa30) defeats the remaining enemies.
    fn finish_quick_end(&mut self, events: &mut Vec<CombatEvent>) {
        while !matches!(self.phase, BattlePhase::Ended(_)) {
            let players = self.alive_ids(CombatSide::Player);
            if players.is_empty() {
                break;
            }
            let remaining_enemies: Vec<(CombatantId, i32)> = self
                .combatants
                .iter()
                .filter(|c| c.side == CombatSide::Enemy && c.alive())
                .map(|c| (c.id, c.hp))
                .collect();
            if remaining_enemies.is_empty() {
                break;
            }
            let attacker_id = players.first().copied();
            for (enemy_id, hp) in remaining_enemies {
                self.apply_damage(enemy_id, hp, attacker_id, events);
            }
            self.process_reserve_replacements(events);
            let outcome = self.outcome();
            if outcome == BattleOutcome::Victory && !self.pending_waves.is_empty() {
                self.advance_chain_wave(events);
            } else if outcome != BattleOutcome::Ongoing {
                self.phase = BattlePhase::Ended(outcome);
                events.push(CombatEvent::BattleEnded { outcome });
            } else if !self
                .combatants
                .iter()
                .any(|c| c.side == CombatSide::Enemy && c.alive())
            {
                break;
            }
        }
    }

    fn execute_command(
        &mut self,
        actor_id: CombatantId,
        command: CombatCommand,
    ) -> Result<Vec<CombatEvent>> {
        let mut events = Vec::new();
        let actor_side = self
            .combatant(actor_id)
            .map(|c| c.side)
            .ok_or_else(|| anyhow::anyhow!("unknown combatant {actor_id}"))?;
        let automatic = self.config.automatic_entry && !self.config.quick_combat;

        if let Some(c) = self.combatant_mut(actor_id) {
            c.acted_count += 1;
        }
        if actor_side == CombatSide::Player {
            self.prize_tracker.record(PrizeCategory::TakeAction);
            // Matches `pal4_dump.exe` 0x573b30..0x573b95 (`EST_HP_IN_DANGER`):
            // check active party members in danger HP state (<= 25% max HP while alive).
            let danger_count = self
                .combatants
                .iter()
                .filter(|c| {
                    c.side == CombatSide::Player
                        && c.alive()
                        && c.stats.max_hp > 0
                        && c.hp * 4 <= c.stats.max_hp
                })
                .count() as u32;
            self.prize_tracker
                .record_n(PrizeCategory::HpInDanger, danger_count);
        }

        match command {
            CombatCommand::Attack { target } => {
                if automatic {
                    let side = self.combatant(target).map(|c| c.side).ok_or_else(|| {
                        anyhow::anyhow!("missing Automatic Battle recipient {target}")
                    })?;
                    self.start_automatic_attack(
                        actor_id,
                        actor_side,
                        actor_id,
                        AutomaticAttackTarget { id: target, side },
                    );
                } else if self.timed_actions && !self.config.quick_combat {
                    self.start_timed_physical(actor_id, actor_side, target, &mut events);
                } else {
                    self.resolve_basic_attack(actor_id, target, &mut events)?;
                }
            }
            CombatCommand::Defend => {
                if let Some(c) = self.combatant_mut(actor_id) {
                    c.defending = true;
                }
                events.push(CombatEvent::DefendStarted { actor: actor_id });
            }
            CombatCommand::Flee => {
                self.resolve_flee(actor_id, &mut events);
            }
            CombatCommand::Swap {
                reserve_role_slot,
                out_actor,
            } => {
                let target_out = out_actor.unwrap_or(actor_id);
                self.resolve_swap(target_out, reserve_role_slot, &mut events)?;
            }
            CombatCommand::Magic { magic_id, target } => {
                ensure!(
                    !self.is_skill_forbidden(actor_id, magic_id),
                    "magic {magic_id} is forbidden for combatant {actor_id}"
                );
                if automatic {
                    self.pending_automatic_cast = Some(AutomaticCast {
                        caster: actor_id,
                        side: actor_side,
                        target_side: self.automatic_cast_target_side(actor_side, target),
                        stage: AutomaticCastStage::Magic(magic_id, target),
                    });
                } else {
                    self.resolve_magic(actor_id, magic_id, target, &mut events)?;
                }
            }
            CombatCommand::Stunt { stunt_id, target } => {
                ensure!(
                    !self.is_skill_forbidden(actor_id, stunt_id),
                    "stunt {stunt_id} is forbidden for combatant {actor_id}"
                );
                if automatic {
                    self.pending_automatic_cast = Some(AutomaticCast {
                        caster: actor_id,
                        side: actor_side,
                        target_side: self.automatic_cast_target_side(actor_side, target),
                        stage: AutomaticCastStage::Stunt(stunt_id, target),
                    });
                } else {
                    self.resolve_stunt(actor_id, stunt_id, target, &mut events)?;
                }
            }
            CombatCommand::Item { item_id, target } => {
                self.resolve_item(actor_id, item_id, target, &mut events)?;
            }
        }

        if self.has_pending_action() {
            self.phase = BattlePhase::AtbRunning;
        } else {
            self.finish_turn(actor_id, actor_side, &mut events);
        }
        Ok(events)
    }

    fn finish_turn(
        &mut self,
        actor_id: CombatantId,
        actor_side: CombatSide,
        events: &mut Vec<CombatEvent>,
    ) {
        // End of turn: reset ATB (`pal4_dump.exe` `0x0057a8e9..0x0057a909`:
        // Defend sets ATB to `32.0 / 64.0 = 0.50` instead of `0.0`). Statuses & `ESTT_BOUT`
        // already ticked at turn start (`onRoundStart`, `0x0052b5e0..0x0052b627`).
        if let Some(c) = self.combatant_mut(actor_id) {
            c.atb_progress = if c.defending { 0.5 } else { 0.0 };
        }

        self.process_reserve_replacements(events);

        let outcome = self.outcome();
        if outcome == BattleOutcome::Victory && !self.pending_waves.is_empty() {
            self.advance_chain_wave(events);
            self.phase = BattlePhase::AtbRunning;
            if actor_side == CombatSide::Player {
                self.bout_count += 1;
            }
        } else if outcome != BattleOutcome::Ongoing {
            self.phase = BattlePhase::Ended(outcome);
            events.push(CombatEvent::BattleEnded { outcome });
        } else {
            self.phase = BattlePhase::AtbRunning;
            if actor_side == CombatSide::Player {
                self.bout_count += 1;
            }
        }
    }

    /// Original `pal4_dump.exe` (`0x0057b5e0..0x0057b665`): on enemy readiness, before action selection,
    /// if `giConfigCombatParam` set `round_limit > 0`, and this enemy's `monster_id` and
    /// `action_count` match `(round_limit_monster_id, round_limit)`, end combat immediately
    /// with `round_limit_outcome` (`0 = Defeat`, `1 = Victory`, `2 = Fled`).
    fn check_round_limit_outcome(&self, actor_id: CombatantId) -> Option<BattleOutcome> {
        if self.config.round_limit <= 0 {
            return None;
        }
        let actor = self.combatant(actor_id)?;
        if actor.side != CombatSide::Enemy {
            return None;
        }
        if actor.monster_id != Some(self.config.round_limit_monster_id) {
            return None;
        }
        if actor.action_count != self.config.round_limit {
            return None;
        }
        Some(match self.config.round_limit_outcome {
            0 => BattleOutcome::Defeat,
            2 => BattleOutcome::Fled,
            _ => BattleOutcome::Victory,
        })
    }

    fn check_mid_battle_triggers(&mut self, events: &mut Vec<CombatEvent>) {
        if self.active_dialogue.is_some() || self.config.mid_battle_triggers.is_empty() {
            return;
        }
        let boss_hp_ratio = self
            .combatants
            .iter()
            .filter(|c| c.side == CombatSide::Enemy && c.is_boss && c.stats.max_hp > 0)
            .map(|c| (c.hp.max(0) as f32) / (c.stats.max_hp as f32))
            .fold(None, |acc: Option<f32>, r| {
                Some(acc.map_or(r, |prev| prev.min(r)))
            });

        let bout = self.bout_count;
        let quick = self.config.quick_combat;
        for trig in &mut self.config.mid_battle_triggers {
            if trig.fired {
                continue;
            }
            let matched = match trig.condition {
                super::state::MidBattleCondition::BattleStart => true,
                super::state::MidBattleCondition::TurnReached(t) => bout >= t,
                super::state::MidBattleCondition::BossHpBelowPercent(pct) => {
                    boss_hp_ratio.is_some_and(|r| r <= pct)
                }
            };
            if matched {
                trig.fired = true;
                events.push(CombatEvent::MidBattleDialogue {
                    speaker: trig.speaker.clone(),
                    text: trig.text.clone(),
                });
                if !quick {
                    self.active_dialogue = Some((trig.speaker.clone(), trig.text.clone()));
                    break;
                }
            }
        }
    }

    /// `pal4_dump.exe` (`0x57a490..0x57a788`):
    /// 1. When an active monster dies/flees (and the VIP monster isn't dead), immediately
    ///    promote the next waiting reserve monster (`reserve_enemies`) into that exact freed
    ///    slot `0..5` (`0x57a510` -> `0x57a690` -> `0x52cce0`).
    /// 2. When all active front-line players are dead (`0x57a552..0x57a5c9`), automatically
    ///    swap an alive reserve party member into slot `0` (`0x57a690`) instead of declaring
    ///    immediate Defeat.
    fn process_reserve_replacements(&mut self, events: &mut Vec<CombatEvent>) {
        while !self.reserve_enemies.is_empty() {
            let Some(replaced_id) = self
                .combatants
                .iter()
                .find(|c| c.side == CombatSide::Enemy && !self.counts_for_automatic_settlement(c))
                .map(|c| c.id)
            else {
                break;
            };
            if !self.promote_reserve_enemy(replaced_id, events) {
                break;
            }
        }

        if !self
            .combatants
            .iter()
            .any(|c| c.side == CombatSide::Player && self.is_unswept_automatic_knockout(c.id))
        {
            self.promote_reserve_party_on_wipe(events);
        }
    }

    fn promote_reserve_party_on_wipe(&mut self, events: &mut Vec<CombatEvent>) {
        // Player front-line wipe auto-swap (`0x57a552..0x57a5c9` -> `0x57a690`).
        let any_active_player_alive = self
            .combatants
            .iter()
            .any(|c| c.side == CombatSide::Player && c.alive());
        if !any_active_player_alive {
            if let Some(res_idx) = self.reserve.iter().position(|r| r.hp > 0) {
                let target_idx = self
                    .combatants
                    .iter()
                    .position(|c| c.side == CombatSide::Player && c.slot == 0);
                if let Some(active_idx) = target_idx {
                    self.swap_party_member(active_idx, res_idx, events);
                }
            }
        }
    }

    fn promote_reserve_enemy(
        &mut self,
        replaced_id: CombatantId,
        events: &mut Vec<CombatEvent>,
    ) -> bool {
        // VIP death wins before reserve replacement (0x57a4ca..0x57a50b).
        if self.reserve_enemies.is_empty()
            || self.config.vip_monster_id.is_some_and(|vip_id| {
                self.combatants.iter().any(|c| {
                    c.side == CombatSide::Enemy
                        && c.monster_id == Some(vip_id)
                        && !c.alive()
                        && !self
                            .pending_automatic_knockouts
                            .iter()
                            .any(|d| d.target == c.id)
                        && !self.is_unswept_automatic_knockout(c.id)
                })
            })
        {
            return false;
        }
        let Some(dead_idx) = self
            .combatants
            .iter()
            .position(|c| c.id == replaced_id && c.side == CombatSide::Enemy && !c.alive())
        else {
            return false;
        };
        let Some(mut monster) = self.reserve_enemies.pop_front() else {
            return false;
        };
        let dead = self.combatants.remove(dead_idx);
        let slot = dead.slot;
        if !dead.fled {
            self.defeated_monsters.push(dead);
        }
        if monster.is_boss {
            self.config.allow_flee = false;
        }
        let spawned_id = monster.id;
        monster.slot = slot;
        monster.atb_progress = 0.0;
        // Retail refreshes the waiting actor before stage join, without replaying its encounter mark.
        monster.statuses.clear();
        self.initializing_monster = Some(monster);
        super::skills::rebuild_permanent_passives(self, spawned_id, events);
        let mut monster = self
            .initializing_monster
            .take()
            .expect("refreshing reserve enemy");
        monster.clamp_rebuilt_resources();
        self.combatants.push(monster);
        events.push(CombatEvent::ReserveEnemyEntered {
            replaced_id,
            spawned_id,
            slot,
        });
        true
    }

    /// Summon a monster via skill `9115` (`pal4_dump.exe` `0x57f700` -> `0x57a360` ->
    /// `cbMonsterManager::addMonster(monster_id, slot=6, is_vip=0)` -> `0x57a410`).
    ///
    /// - Picks the first unoccupied slot in `0..MAX_ENEMIES` (never colliding with living
    ///   enemies in higher slots when an earlier slot is dead).
    /// - Archives any dead enemy occupying that freed slot so settlement preserves its
    ///   EXP/money/drops while keeping one enemy per slot.
    /// - Starts the summoned monster with ATB `0.0` (`enterField` `0x52cce0`) and advances
    ///   `next_combatant_id`.
    /// - If all `MAX_ENEMIES` slots are occupied by alive enemies, queues the initialized actor in
    ///   `reserve_enemies` so it enters the battlefield as soon as a slot frees up.
    pub(crate) fn summon_monster(
        &mut self,
        monster_id: i32,
        events: &mut Vec<CombatEvent>,
    ) -> Option<CombatantId> {
        let def = self.catalog.monsters.get(&monster_id)?.clone();

        let free_slot = (0..MAX_ENEMIES).find(|&slot| {
            !self
                .combatants
                .iter()
                .any(|c| c.side == CombatSide::Enemy && c.alive() && c.slot == slot)
        });

        let id = self.next_combatant_id;
        self.next_combatant_id += 1;
        let mut monster = Combatant::from_monster(id, free_slot.unwrap_or(MAX_ENEMIES), &def, 0.0);
        enroll_monster_passive_skills(&mut monster, &self.gameplay);
        let Some(slot) = free_slot else {
            self.initialize_reserve_enemy(monster, 0);
            return None;
        };

        // Archive any dead enemy still occupying this slot so settlement keeps its rewards.
        if let Some(dead_idx) = self
            .combatants
            .iter()
            .position(|c| c.side == CombatSide::Enemy && !c.alive() && c.slot == slot)
        {
            let dead = self.combatants.remove(dead_idx);
            self.defeated_monsters.push(dead);
        }

        self.combatants.push(monster);
        self.apply_everlasting_skills_for(id, events);
        Some(id)
    }

    fn advance_chain_wave(&mut self, events: &mut Vec<CombatEvent>) {
        if self.pending_waves.is_empty() {
            return;
        }
        let next_wave_ids = self.pending_waves.remove(0);

        // Archive defeated enemies from the completed wave for settlement.
        let mut retained = Vec::with_capacity(self.combatants.len());
        for c in std::mem::take(&mut self.combatants) {
            if c.side == CombatSide::Enemy {
                if !c.alive() && !c.fled {
                    self.defeated_monsters.push(c);
                }
            } else {
                retained.push(c);
            }
        }
        self.combatants = retained;

        let mut spawned = 0usize;
        for (slot, monster_id) in next_wave_ids.into_iter().take(MAX_ENEMIES).enumerate() {
            let Some(def) = self.catalog.monsters.get(&monster_id) else {
                continue;
            };
            if def.is_boss {
                self.config.allow_flee = false;
            }
            let init_atb = initial_atb_progress(&self.catalog.formulas, &mut self.rng);
            let id = self.next_combatant_id;
            self.next_combatant_id += 1;
            let mut monster = Combatant::from_monster(id, slot, def, init_atb);
            enroll_monster_passive_skills(&mut monster, &self.gameplay);
            self.combatants.push(monster);
            self.apply_everlasting_skills_for(id, events);
            spawned += 1;
        }

        self.current_wave += 1;
        events.push(CombatEvent::WaveStarted {
            wave_index: self.current_wave,
            total_waves: self.total_waves,
            enemy_count: spawned,
        });
    }

    fn start_automatic_attack(
        &mut self,
        turn_actor: CombatantId,
        turn_side: CombatSide,
        attacker: CombatantId,
        target: AutomaticAttackTarget,
    ) {
        let Some(actor) = self.combatant(attacker) else {
            return;
        };
        let (_, protected_by) =
            self.check_protect(actor.side, actor.physical_atk_target, target.id);
        // QuickAttack starts inline; cbAttackEffect runs in the next child scan.
        self.pending_automatic_attack = Some(AutomaticAttack::Strike {
            turn_actor,
            turn_side,
            actor: protected_by.unwrap_or(attacker),
            target,
            protected_by,
        });
    }

    fn resolve_automatic_attack(
        &mut self,
        turn_actor: CombatantId,
        turn_side: CombatSide,
        actor: CombatantId,
        target: AutomaticAttackTarget,
        protected_by: Option<CombatantId>,
        events: &mut Vec<CombatEvent>,
    ) {
        let Some(attacker) = self.combatant(actor).cloned() else {
            log::warn!("PAL4 Automatic Battle strike lost attacker {actor}");
            return;
        };
        if attacker.alive() {
            let result = if attacker.physical_atk_target == 1 {
                let mut targets = ActionTargets::group(target.side);
                let mut result = Ok(());
                while let Some(id) = targets.next(self) {
                    if protected_by.is_none()
                        && !self.combatant(id).is_some_and(Combatant::is_targetable)
                    {
                        continue;
                    }
                    let Some(source) = self.combatant(actor).cloned() else {
                        break;
                    };
                    result = self.resolve_automatic_hit(
                        &source,
                        id,
                        protected_by,
                        self.catalog.formulas.aoe_rage_attenuation(),
                        events,
                    );
                    if result.is_err() {
                        break;
                    }
                }
                result
            } else {
                self.resolve_automatic_hit(&attacker, target.id, protected_by, 1.0, events)
            };
            if let Err(err) = result {
                log::warn!("PAL4 Automatic Battle strike failed: {err:#}");
            }
        }
        let awaiting_knockout = !self.pending_automatic_knockouts.is_empty();
        if awaiting_knockout
            || (self.outcome() == BattleOutcome::Ongoing
                && !events
                    .iter()
                    .any(|event| matches!(event, CombatEvent::CombatantDefeated { .. })))
        {
            self.pending_automatic_attack = Some(AutomaticAttack::Retiring {
                turn_actor,
                turn_side,
                actor,
                target,
            });
        } else {
            if let Some(actor) = self.combatant_mut(actor) {
                actor.pending_extra_attacks = 0;
            }
            self.finish_turn(turn_actor, turn_side, events);
        }
    }

    fn resolve_automatic_hit(
        &mut self,
        attacker: &Combatant,
        target: CombatantId,
        protected_by: Option<CombatantId>,
        rage_factor: f32,
        events: &mut Vec<CombatEvent>,
    ) -> Result<()> {
        if !self.combatant(target).is_some_and(Combatant::alive) {
            return Ok(());
        }
        if protected_by.is_some() && target == attacker.id {
            // QuickAttack substitutes the protector as source; Block skips a self-hit.
            return Ok(());
        }
        self.resolve_prepared_basic_attack(
            attacker,
            target,
            protected_by,
            rage_factor,
            false,
            false,
            false,
            false,
            events,
        )
    }

    fn start_timed_physical(
        &mut self,
        attacker: CombatantId,
        side: CombatSide,
        raw_target: CombatantId,
        events: &mut Vec<CombatEvent>,
    ) {
        let Some(target) = self.select_physical_target(side, raw_target) else {
            return;
        };
        let targeting = self
            .combatant(attacker)
            .map_or(0, |c| c.physical_atk_target);
        let (effective_target, protected) = self.check_protect(side, targeting, target);
        let strike = StrikeImpact {
            attacker,
            target: effective_target,
            protected: protected.map(|_| target),
            group: self.physical_group_side(attacker, target),
            kind: StrikeKind::Primary,
        };
        events.push(strike.started());
        self.pending_physical = Some(PendingPhysical {
            turn_actor: attacker,
            turn_side: side,
            strike,
            follow_ups: VecDeque::new(),
            hit_targets: Vec::new(),
            damage: 0,
        });
    }

    fn physical_group_side(
        &self,
        attacker: CombatantId,
        target: CombatantId,
    ) -> Option<CombatSide> {
        self.combatant(attacker)
            .filter(|actor| actor.physical_atk_target == 1)
            .and_then(|_| self.combatant(target).map(|actor| actor.side))
    }

    pub(super) fn apply_timed_physical_impact(
        &mut self,
        attacker: CombatantId,
    ) -> Vec<CombatEvent> {
        let Some(mut pending) = self.pending_physical.take() else {
            return Vec::new();
        };
        let strike = pending.strike;
        let mut events = Vec::new();
        if attacker == strike.attacker {
            let mut targets = strike.group.map_or(
                ActionTargets::Single(Some(strike.target)),
                ActionTargets::group,
            );
            let rage_factor = strike
                .group
                .map_or(1.0, |_| self.catalog.formulas.aoe_rage_attenuation());
            while let Some(id) = targets.next(self) {
                let Some(source) = self
                    .combatant(attacker)
                    .filter(|c| c.alive() && !c.fled)
                    .cloned()
                else {
                    break;
                };
                let Some(target) = self.combatant(id).filter(|c| c.alive() && !c.fled).cloned()
                else {
                    continue;
                };
                let before = events.len();
                let result = self.resolve_physical_impact(
                    &source,
                    &target,
                    strike.protected.map(|_| id),
                    rage_factor,
                    matches!(
                        strike.kind,
                        StrikeKind::Joint(_) | StrikeKind::JointCombo(_)
                    ),
                    &mut events,
                );
                if result.is_some() && !pending.hit_targets.contains(&id) {
                    pending.hit_targets.push(id);
                }
                for event in &events[before..] {
                    if let CombatEvent::AttackPerformed { damage, .. } = event {
                        pending.damage = pending.damage.saturating_add(*damage);
                    }
                }
            }
        }
        self.pending_physical = Some(pending);
        events
    }

    pub(super) fn finish_timed_physical(&mut self, attacker: CombatantId) -> Vec<CombatEvent> {
        let Some(mut pending) = self.pending_physical.take() else {
            return Vec::new();
        };
        let strike = pending.strike;
        if strike.attacker != attacker {
            self.pending_physical = Some(pending);
            return Vec::new();
        }
        let mut events = Vec::new();
        match strike.kind {
            StrikeKind::Joint(leader) | StrikeKind::JointCombo(leader) => {
                events.push(CombatEvent::JointAttackTriggered {
                    leader,
                    partner: attacker,
                    target: strike.target,
                    damage: pending.damage,
                });
            }
            StrikeKind::Counter => events.push(CombatEvent::CounterAttack {
                attacker,
                target: strike.target,
                damage: pending.damage,
                event_count: 0,
            }),
            _ => {}
        }

        if matches!(strike.kind, StrikeKind::Primary) && strike.protected.is_none() {
            pending
                .follow_ups
                .push_front(StrikeFollowUp::TryCounter(strike));
        }
        let combo_kind = match strike.kind {
            StrikeKind::Primary => Some(StrikeKind::Combo),
            StrikeKind::Joint(leader) => Some(StrikeKind::JointCombo(leader)),
            _ => None,
        };
        let extra = self
            .combatant_mut(attacker)
            .map_or(0, |c| std::mem::take(&mut c.pending_extra_attacks));
        if let Some(kind) = combo_kind
            && !pending.hit_targets.is_empty()
        {
            for _ in 0..extra {
                pending
                    .follow_ups
                    .push_front(StrikeFollowUp::Strike(StrikeImpact { kind, ..strike }));
            }
        }
        if matches!(strike.kind, StrikeKind::Primary | StrikeKind::Combo)
            && self
                .combatant(attacker)
                .is_some_and(|c| c.alive() && c.side == CombatSide::Player)
        {
            let mut joints = Vec::new();
            for target in pending.hit_targets.drain(..) {
                if self.combatant(target).is_some_and(Combatant::alive)
                    && let Some(partner) = self.roll_joint_partner(attacker)
                {
                    joints.push(StrikeFollowUp::Strike(StrikeImpact {
                        attacker: partner,
                        target,
                        protected: None,
                        group: self.physical_group_side(partner, target),
                        kind: StrikeKind::Joint(attacker),
                    }));
                }
            }
            for joint in joints.into_iter().rev() {
                pending.follow_ups.push_front(joint);
            }
        }
        while let Some(next) = pending.follow_ups.pop_front() {
            let next = match next {
                StrikeFollowUp::Strike(next) => next,
                StrikeFollowUp::TryCounter(prev) => {
                    if !self.roll_counter(prev.attacker, prev.target) {
                        continue;
                    }
                    StrikeImpact {
                        attacker: prev.target,
                        target: prev.attacker,
                        protected: None,
                        group: self.physical_group_side(prev.target, prev.attacker),
                        kind: StrikeKind::Counter,
                    }
                }
            };
            if !self.combatant(next.attacker).is_some_and(Combatant::alive)
                || !self.combatant(next.target).is_some_and(Combatant::alive)
            {
                continue;
            }
            if matches!(next.kind, StrikeKind::Joint(_)) {
                self.prize_tracker.record(PrizeCategory::JointAtk);
            } else if matches!(next.kind, StrikeKind::Counter)
                && self
                    .combatant(next.attacker)
                    .is_some_and(|c| c.side == CombatSide::Player)
            {
                self.prize_tracker.record(PrizeCategory::ReactAtk);
            }
            pending.strike = next;
            pending.hit_targets.clear();
            pending.damage = 0;
            events.push(next.started());
            self.pending_physical = Some(pending);
            return events;
        }
        self.finish_turn(pending.turn_actor, pending.turn_side, &mut events);
        events
    }

    fn resolve_basic_attack(
        &mut self,
        attacker_id: CombatantId,
        raw_target_id: CombatantId,
        events: &mut Vec<CombatEvent>,
    ) -> Result<()> {
        let (attacker_side, is_aoe) = self
            .combatant(attacker_id)
            .map(|c| (c.side, c.physical_atk_target == 1))
            .ok_or_else(|| anyhow::anyhow!("missing attacker {attacker_id}"))?;
        // QuickAttack schedules its own repeats and has neither the normal
        // joint-check child (0x005642f8) nor EndAttack's counter (0x005643e6).
        let normal_follow_ups = !self.config.automatic_entry || self.config.quick_combat;

        // `pal4_dump.exe` `0x00556fa8..0x00557065`:
        // When `cbActor::vtable[+0x1a4]()` (`PHYSICAL_ATK_TARGET(T)`) == 1 (e.g. Liu Mengli's
        // konghou or AoE monsters), iterate all alive targets on the target's team and
        // scale per-hit rage gain by `ConfigCombatParam[26]` (`aoe_rage_attenuation = 0.35`).
        if is_aoe {
            let rage_factor = self.catalog.formulas.aoe_rage_attenuation();
            let target_side =
                self.combatant(raw_target_id)
                    .map(|c| c.side)
                    .unwrap_or(match attacker_side {
                        CombatSide::Player => CombatSide::Enemy,
                        CombatSide::Enemy => CombatSide::Player,
                    });
            let mut targets = ActionTargets::group(target_side);
            while let Some(tid) = targets.next(self) {
                if normal_follow_ups && !self.combatant(attacker_id).is_some_and(Combatant::alive) {
                    break;
                }
                if !self.combatant(tid).is_some_and(Combatant::is_targetable) {
                    continue;
                }
                self.resolve_basic_attack_inner(
                    attacker_id,
                    tid,
                    rage_factor,
                    normal_follow_ups,
                    normal_follow_ups,
                    true,
                    normal_follow_ups,
                    false,
                    events,
                )?;
            }
            Ok(())
        } else {
            self.resolve_basic_attack_inner(
                attacker_id,
                raw_target_id,
                1.0,
                normal_follow_ups,
                normal_follow_ups,
                true,
                normal_follow_ups,
                false,
                events,
            )
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_basic_attack_inner(
        &mut self,
        attacker_id: CombatantId,
        raw_target_id: CombatantId,
        rage_factor: f32,
        allow_extra_attacks: bool,
        allow_joint_attack: bool,
        allow_protect: bool,
        allow_counter: bool,
        is_joint_attack: bool,
        events: &mut Vec<CombatEvent>,
    ) -> Result<()> {
        let attacker = self
            .combatant(attacker_id)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("missing attacker {attacker_id}"))?;

        let Some(target_id) = self.select_physical_target(attacker.side, raw_target_id) else {
            return Ok(());
        };

        // Protect (援护) check when an enemy attacks a low-HP player (`CheckProtect` `0x563360`,
        // `QuickAttack` `0x5645c1`). Counterattacks skip `CheckProtect` (`EndAttack` `0x5644ac`).
        // `findProtector` (`0x562ed1`) also requires `attacker->vtable[+0x1a4]()` (`physical_atk_target`) == 0.
        let (effective_target_id, protected_by) = if allow_protect {
            self.check_protect(attacker.side, attacker.physical_atk_target, target_id)
        } else {
            (target_id, None)
        };
        self.resolve_prepared_basic_attack(
            &attacker,
            effective_target_id,
            protected_by,
            rage_factor,
            allow_extra_attacks,
            allow_joint_attack,
            allow_counter,
            is_joint_attack,
            events,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_prepared_basic_attack(
        &mut self,
        attacker: &Combatant,
        effective_target_id: CombatantId,
        protected_by: Option<CombatantId>,
        rage_factor: f32,
        allow_extra_attacks: bool,
        allow_joint_attack: bool,
        allow_counter: bool,
        is_joint_attack: bool,
        events: &mut Vec<CombatEvent>,
    ) -> Result<()> {
        let target = self
            .combatant(effective_target_id)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("missing target {effective_target_id}"))?;

        let Some(target_died) = self.resolve_physical_impact(
            attacker,
            &target,
            protected_by,
            rage_factor,
            is_joint_attack,
            events,
        ) else {
            return Ok(());
        };

        self.resolve_eager_physical_follow_ups(
            attacker,
            &target,
            rage_factor,
            allow_extra_attacks,
            allow_joint_attack,
            allow_counter,
            is_joint_attack,
            target_died,
            events,
        )
    }

    fn select_physical_target(
        &self,
        attacker_side: CombatSide,
        raw: CombatantId,
    ) -> Option<CombatantId> {
        if self.combatant(raw).is_some_and(Combatant::alive) {
            return Some(raw);
        }
        let opponent = match attacker_side {
            CombatSide::Player => CombatSide::Enemy,
            CombatSide::Enemy => CombatSide::Player,
        };
        self.alive_ids(opponent)
            .into_iter()
            .find(|&id| self.combatant(id).is_some_and(Combatant::is_targetable))
    }

    fn resolve_physical_impact(
        &mut self,
        attacker: &Combatant,
        target: &Combatant,
        protected_by: Option<CombatantId>,
        rage_factor: f32,
        is_joint_attack: bool,
        events: &mut Vec<CombatEvent>,
    ) -> Option<bool> {
        let attacker_id = attacker.id;
        let effective_target_id = target.id;
        if attacker.side == CombatSide::Player {
            self.prize_tracker.record(PrizeCategory::PhysicalAtk);
        }

        let automatic_strike = self.config.automatic_entry && !self.config.quick_combat;
        // Trigger 14 belongs to the ordinary attack task (0x00557550), not QuickAttack's
        // bare cbAttackEffect. The physical hit triggers below are shared.
        if !automatic_strike {
            self.fire_triggers_for(
                attacker_id,
                super::skills::ESTT_ON_ATTACK,
                attacker_id,
                events,
            );
            if !self.combatant(attacker_id).is_some_and(Combatant::alive) {
                return None;
            }
        }

        // `pal4_dump.exe` `cbAttackEffect` (`0x55742c`): `Conceal` (`bodyState == 4`) skips hit/damage.
        if target.has_status(StatusKind::Conceal) {
            events.push(CombatEvent::AttackPerformed {
                attacker: attacker_id,
                target: effective_target_id,
                protected_by,
                hit: false,
                blocked: false,
                crit: false,
                damage: 0,
                reflect_damage: 0,
            });
            return None;
        }

        // Physical attack resolution (`pal4_dump.exe` `0x00557080..0x005574a9`):
        // 1. Physical immunity (`canReceivePhysical(0)`) short-circuits with 0 damage.
        if target.has_status(StatusKind::ImmunePhysical) {
            events.push(CombatEvent::ImmunityTriggered {
                target: effective_target_id,
            });
            events.push(CombatEvent::AttackPerformed {
                attacker: attacker_id,
                target: effective_target_id,
                protected_by,
                hit: true,
                blocked: false,
                crit: false,
                damage: 0,
                reflect_damage: 0,
            });
            return None;
        }

        // 2. Protect interception (`0x005570aa`, `[esi+0x48] != 0`) unconditionally executes Block
        // (`0x00557410`): protector takes 1 HP (`vtable[+0x54](7, -1)`), skipping crit/miss/rage/reflect/counter.
        if protected_by.is_some() {
            self.apply_attack_damage(effective_target_id, 1, attacker_id, events);
            if target.side == CombatSide::Player {
                self.prize_tracker.record(PrizeCategory::FendOff);
            }
            events.push(CombatEvent::AttackPerformed {
                attacker: attacker_id,
                target: effective_target_id,
                protected_by,
                hit: true,
                blocked: true,
                crit: false,
                damage: 1,
                reflect_damage: 0,
            });
            return None;
        }

        // 3. Crit is rolled next (`0x005570bf`): a Critical Hit bypasses both Block and Miss.
        let is_crit = self.rng.chance(crit_rate(
            &self.catalog.formulas,
            attacker.effective_lucky(),
            attacker.effective_additional_critical(),
            target.effective_lucky(),
        ));
        if is_crit && attacker.side == CombatSide::Player {
            self.prize_tracker.record(PrizeCategory::Critical);
        }

        if !is_crit {
            // 4. Block (`0x005570ea`): skipped on Joint Attack (`[esi+0x49] != 0`) and for Bound/Sleep
            // targets (`0x005570fc` / `0x00557432`). On Block, target takes 1 HP (`0x0055743a`).
            let blocked = !is_joint_attack
                && !target.cannot_act()
                && roll_block(target.effective_fend_off(), &mut self.rng);
            if blocked {
                self.apply_attack_damage(effective_target_id, 1, attacker_id, events);
                if target.side == CombatSide::Player {
                    self.prize_tracker.record(PrizeCategory::FendOff);
                }
                events.push(CombatEvent::AttackPerformed {
                    attacker: attacker_id,
                    target: effective_target_id,
                    protected_by,
                    hit: true,
                    blocked: true,
                    crit: false,
                    damage: 1,
                    reflect_damage: 0,
                });
                return None;
            }

            // 5. Hit/Miss (`0x00557126`): Joint Attack (`[esi+0x49] != 0`) always hits (`0x00557145`).
            let hit = is_joint_attack
                || roll_hit(
                    &self.catalog.formulas,
                    attacker.stats.level,
                    attacker.effective_speed(),
                    attacker.effective_additional_hitting(),
                    target.stats.level,
                    target.effective_speed(),
                    0.0,
                    &mut self.rng,
                );
            if !hit {
                if target.side == CombatSide::Player {
                    self.prize_tracker.record(PrizeCategory::Missed);
                }
                events.push(CombatEvent::AttackPerformed {
                    attacker: attacker_id,
                    target: effective_target_id,
                    protected_by,
                    hit: false,
                    blocked: false,
                    crit: false,
                    damage: 0,
                    reflect_damage: 0,
                });
                return None;
            }
        }

        let dmg_out = basic_physical_damage(
            &self.catalog.formulas,
            &attacker.damage_view(attacker.race_atk_mult_against(target.stats.race)),
            &target.damage_view(1.0),
            is_crit,
            is_joint_attack,
            &mut self.rng,
        );

        // Apply damage and cross-side rage gain (`pal4_dump.exe` `0x0052b9c0` skips same-side hits):
        // - `Dec3_Mirror` (`0x847288`, 镜, `+0x24` `0x56cec0` + `+0xa8` `0x56ced0`): on Basic Attack
        //   hit, redirects the HP loss to `attacker` and target takes 0 damage.
        // - Attacker gains `(int)(vtable[+0x1b0]() * rage_factor)` = `CA_ADDITIONAL_RAGE * factor`.
        // - Target gains `(int)(vtable[+0x1ac]() * rage_factor)`: `0` when attacker is `cbRole`
        //   (`0x00562120`), `MA_ATK_ADDED_RAGE` (`3`) when attacker is `cbMonster` (`0x00531b60`).
        let mirrored = target.has_status(StatusKind::ReflectMagic);
        let target_died = if mirrored {
            if dmg_out.target_damage > 0 {
                self.apply_hp_change_inner(
                    attacker_id,
                    -dmg_out.target_damage,
                    Some(effective_target_id),
                    Some(PhysicalImpact::Reflected),
                    events,
                );
            }
            false
        } else {
            self.apply_attack_damage(
                effective_target_id,
                dmg_out.target_damage,
                attacker_id,
                events,
            )
        };
        if attacker.side != target.side {
            let target_rage_gain = ((attacker.atk_added_rage as f32) * rage_factor) as i32;
            if let Some(a) = self.combatant_mut(attacker_id) {
                let gain = ((a.effective_additional_rage() as f32) * rage_factor) as i32;
                if gain != 0 {
                    a.add_rage(gain);
                }
            }
            if target_rage_gain != 0 {
                if let Some(t) = self.combatant_mut(effective_target_id) {
                    t.add_rage(target_rage_gain);
                }
            }
        }
        self.wake_sleep_if_enemy(attacker_id, effective_target_id, events);
        // Reflect (`react[0]`) only applies if the target survived AND the attacker is melee
        // (`attacker->vtable[+0x1a8]() == 0`, `pal4_dump.exe` `0x005571f8..0x00557226`, `0x0055734b..0x00557376`).
        let applied_reflect =
            if !target_died && attacker.physical_atk_range == 0 && dmg_out.reflect_damage > 0 {
                self.apply_hp_change_inner(
                    attacker_id,
                    -dmg_out.reflect_damage,
                    Some(effective_target_id),
                    Some(PhysicalImpact::Reflected),
                    events,
                );
                dmg_out.reflect_damage
            } else {
                0
            };

        events.push(CombatEvent::AttackPerformed {
            attacker: attacker_id,
            target: effective_target_id,
            protected_by,
            hit: true,
            blocked: false,
            crit: is_crit,
            damage: dmg_out.target_damage,
            reflect_damage: applied_reflect,
        });

        // Trigger equipped/innate `ESTT_HIT_TARGET` (4) on target and
        // `ESTT_HIT_TARGET_FOR_SELF` (13) on attacker (`pal4_dump.exe` `0x0050e8f0`).
        self.automatic_hit_trigger_actors =
            automatic_strike.then_some((attacker_id, effective_target_id));
        self.fire_triggers_for(
            attacker_id,
            super::skills::ESTT_HIT_TARGET,
            effective_target_id,
            events,
        );
        self.fire_triggers_for(
            attacker_id,
            super::skills::ESTT_HIT_TARGET_FOR_SELF,
            attacker_id,
            events,
        );
        if !target_died {
            self.trigger_thunder_poison_on_hit(attacker_id, effective_target_id, events);
        }
        // The native hit branch dispatches both defender triggers before checking final
        // HP, so a Dying defender can still retaliate during an automatic strike.
        if automatic_strike || (!target_died && dmg_out.target_damage > 0) {
            self.fire_triggers_for(
                effective_target_id,
                super::skills::ESTT_HITTED,
                effective_target_id,
                events,
            );
            self.fire_triggers_for(
                effective_target_id,
                super::skills::ESTT_HITTED_AND_REACT,
                attacker_id,
                events,
            );
        }
        self.automatic_hit_trigger_actors = None;

        Some(target_died)
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_eager_physical_follow_ups(
        &mut self,
        attacker: &Combatant,
        target: &Combatant,
        rage_factor: f32,
        allow_extra_attacks: bool,
        allow_joint_attack: bool,
        allow_counter: bool,
        is_joint_attack: bool,
        target_died: bool,
        events: &mut Vec<CombatEvent>,
    ) -> Result<()> {
        let attacker_id = attacker.id;
        let effective_target_id = target.id;
        // Joint attack (`合击`, `pal4_dump.exe` `0x0055786d..0x00557a75`, `0x0054c2f8: push 1`):
        // Roll `param[15]` (`joint_atk_rate`) once, collect all eligible player allies
        // (`can_joint_attack_as_partner` && `atb_progress > param[16]`), and pick one at random.
        // The partner executes the full `cbAttackEffect` pipeline (`0x00556ef0`) with
        // `is_joint_attack = true` (`[esi+0x49] = 1`, skipping Block/Miss/Defend),
        // `allow_joint_attack = false`, `allow_counter = false`, and without resetting partner ATB.
        if allow_joint_attack
            && attacker.side == CombatSide::Player
            && !target_died
            && let Some(partner_id) = self.roll_joint_partner(attacker_id)
        {
            self.prize_tracker.record(PrizeCategory::JointAtk);
            let events_before = events.len();
            self.resolve_basic_attack_inner(
                partner_id,
                effective_target_id,
                1.0,
                true,
                false,
                true,
                false,
                true,
                events,
            )?;
            let joint_damage: i32 = events[events_before..]
                .iter()
                .filter_map(|e| match e {
                    CombatEvent::AttackPerformed {
                        attacker, damage, ..
                    } if *attacker == partner_id => Some(*damage),
                    _ => None,
                })
                .sum();
            events.push(CombatEvent::JointAttackTriggered {
                leader: attacker_id,
                partner: partner_id,
                target: effective_target_id,
                damage: joint_damage,
            });
        }

        // Resolve follow-up basic attack(s) queued by `9110` (`连击`, `pal4_dump.exe` `0x00563ee8..0x00563fdf`).
        if allow_extra_attacks {
            let extra = self
                .combatant_mut(attacker_id)
                .map(|c| std::mem::take(&mut c.pending_extra_attacks))
                .unwrap_or(0);
            for _ in 0..extra {
                let attacker_alive = self.combatant(attacker_id).is_some_and(Combatant::alive);
                let target_alive = self
                    .combatant(effective_target_id)
                    .is_some_and(Combatant::alive);
                if !attacker_alive || !target_alive {
                    break;
                }
                self.resolve_basic_attack_inner(
                    attacker_id,
                    effective_target_id,
                    rage_factor,
                    false,
                    allow_joint_attack,
                    false,
                    false,
                    is_joint_attack,
                    events,
                )?;
            }
            if let Some(a) = self.combatant_mut(attacker_id) {
                a.pending_extra_attacks = 0;
            }
        }

        // Counterattack (`反击`, `pal4_dump.exe` `EndAttack[+04]` `0x5643e6..0x564591`):
        // - Runs once after `PhysicalAttack` (including combo hits) completes.
        // - Disabled when `protected_by.is_some()` (`CheckProtect[+04]` `0x56355c` sets `[ebp+0x34] = 0`),
        //   on Joint Attacks (`QuickAttack` does not chain to `EndAttack`), or on a counterattack itself
        //   (`EndAttack[+04]` `0x56456b` sets `[ebx+0x34] = 0`).
        // - Requires living defender not in `Bound` (`mindState != 1`, `0x56444e`), and living attacker
        //   not in `Conceal` (`bodyState != 4`, `0x56443a`).
        // - Executes the full `StartAttack` -> `PhysicalAttack` -> `cbAttackEffect` pipeline
        //   (`allow_protect = false`, `allow_counter = false`, `allow_joint_attack = false`).
        if allow_counter && self.roll_counter(attacker_id, effective_target_id) {
            if target.side == CombatSide::Player {
                self.prize_tracker.record(PrizeCategory::ReactAtk);
            }
            let events_before = events.len();
            self.resolve_basic_attack_inner(
                effective_target_id,
                attacker_id,
                1.0,
                false,
                false,
                false,
                false,
                false,
                events,
            )?;
            let counter_damage: i32 = events[events_before..]
                .iter()
                .filter_map(|e| match e {
                    CombatEvent::AttackPerformed {
                        attacker, damage, ..
                    } if *attacker == effective_target_id => Some(*damage),
                    _ => None,
                })
                .sum();
            events.insert(
                events_before,
                CombatEvent::CounterAttack {
                    attacker: effective_target_id,
                    target: attacker_id,
                    damage: counter_damage,
                    event_count: events.len() - events_before,
                },
            );
        }

        Ok(())
    }

    fn roll_joint_partner(&mut self, attacker: CombatantId) -> Option<CombatantId> {
        let threshold = self.catalog.formulas.joint_atk_atb_threshold();
        if self.rng.next_probability_wide() > self.catalog.formulas.joint_atk_rate() as f64 {
            return None;
        }
        let eligible: Vec<_> = self
            .combatants
            .iter()
            .filter(|c| {
                c.side == CombatSide::Player
                    && c.id != attacker
                    && c.can_joint_attack_as_partner()
                    && c.atb_progress > threshold
            })
            .map(|c| c.id)
            .collect();
        (!eligible.is_empty()).then(|| eligible[(self.rng.next_u32() as usize) % eligible.len()])
    }

    fn roll_counter(&mut self, attacker: CombatantId, defender: CombatantId) -> bool {
        let defender_ok = self.combatant(defender).is_some_and(|d| {
            d.alive() && !d.has_status(StatusKind::Bound) && !d.has_status(StatusKind::Sleep)
        });
        let attacker_ok = self
            .combatant(attacker)
            .is_some_and(|a| a.alive() && !a.has_status(StatusKind::Conceal));
        let rate = self
            .combatant(defender)
            .map_or(0.0, Combatant::effective_counterpunch_rate);
        defender_ok && attacker_ok && rate > 0.0 && self.rng.chance(rate)
    }

    fn check_protect(
        &mut self,
        attacker_side: CombatSide,
        attacker_physical_atk_target: i32,
        target_id: CombatantId,
    ) -> (CombatantId, Option<CombatantId>) {
        // `pal4_dump.exe` `findProtector` (`0x562eb8..0x562ed9`):
        // attacker must be on opposite side, target must be Player (side == 1),
        // and `attacker->vtable[+0x1a4]()` (`physical_atk_target`) must be 0 (single-target).
        if attacker_side != CombatSide::Enemy || attacker_physical_atk_target != 0 {
            return (target_id, None);
        }
        let Some(target) = self.combatant(target_id) else {
            return (target_id, None);
        };
        if target.side != CombatSide::Player || !target.alive() {
            return (target_id, None);
        }
        // `pal4_dump.exe` `0x5845b0..0x584617` (`updateHpState`) + `0x53895f..0x5389f8`:
        // hp_state 2 (Critical): hp / max_hp <= 0.20 (+0.10 bonus).
        // hp_state 1 (Wounded):  0.20 < hp / max_hp <= 0.40 (+0.05 bonus).
        // hp_state 0 (Normal):   hp / max_hp > 0.40 (cannot be protected).
        let target_wounded = match target.hp_state() {
            HpState::Critical => false,
            HpState::Wounded => true,
            HpState::Normal | HpState::Defeated => return (target_id, None),
        };
        let favor = target
            .role_slot
            .and_then(|role| self.config.favor.get(role))
            .copied()
            .unwrap_or_default();
        let prob = protect_rate(&self.catalog.formulas, favor as f32, target_wounded);

        // `pal4_dump.exe` `0x538938..0x538951` + `0x562f1a..0x562fc0`:
        // Alive allies excluding `Conceal` (`0x562f29` -> `0x5844e0`) and `mindState` in
        // {Dead(1), Sleep(4), Mad(5), Bound/Disorder(6)}.
        // All eligible allies roll against the defender's rate, then MT picks from the passes.
        let candidates: Vec<CombatantId> = self
            .combatants
            .iter()
            .filter(|c| {
                c.side == CombatSide::Player
                    && c.id != target_id
                    && c.alive()
                    && !c.has_status(StatusKind::Conceal)
                    && !c.cannot_act()
                    && !c.has_status(StatusKind::Mad)
                    && !c.has_status(StatusKind::Disorder)
            })
            .filter_map(|c| c.role_slot.map(|_| c.id))
            .collect();
        let mut passing = Vec::new();
        for ally_id in candidates {
            if self.rng.next_probability_wide() < prob as f64 {
                passing.push(ally_id);
            }
        }
        if !passing.is_empty() {
            let ally_id = passing[self.rng.next_u32() as usize % passing.len()];
            self.prize_tracker.record(PrizeCategory::Protect);
            return (ally_id, Some(ally_id));
        }
        (target_id, None)
    }

    fn resolve_flee(&mut self, actor_id: CombatantId, events: &mut Vec<CombatEvent>) {
        let Some((actor_side, actor_speed)) = self
            .combatant(actor_id)
            .map(|c| (c.side, c.effective_speed() as f32))
        else {
            return;
        };
        let opponent_side = match actor_side {
            CombatSide::Player => CombatSide::Enemy,
            CombatSide::Enemy => CombatSide::Player,
        };
        let mut opp_speed_sum = 0.0f32;
        let mut opp_count = 0.0f32;
        let mut any_opp_boss = false;
        for c in &self.combatants {
            if c.side == opponent_side && c.alive() {
                opp_speed_sum += c.effective_speed() as f32;
                opp_count += 1.0;
                if c.is_boss {
                    any_opp_boss = true;
                }
            }
        }
        // `pal4_dump.exe` `0x568ae0..0x568bfd` (`cbFleeAction`):
        // Uses fleeing actor's own speed vs alive opponents' average speed,
        // and fails if any alive opponent is a boss or flee is forbidden.
        if (actor_side == CombatSide::Player && !self.config.allow_flee) || any_opp_boss {
            if actor_side == CombatSide::Player {
                self.prize_tracker.record(PrizeCategory::FleeFail);
            }
            events.push(CombatEvent::FleeAttempt {
                actor: actor_id,
                succeeded: false,
            });
            return;
        }
        let opp_avg_speed = if opp_count > 0.0 {
            opp_speed_sum / opp_count
        } else {
            1.0
        };
        let prob = flee_rate(&self.catalog.formulas, actor_speed, opp_avg_speed);
        let succeeded = self.rng.chance(prob);
        events.push(CombatEvent::FleeAttempt {
            actor: actor_id,
            succeeded,
        });
        if succeeded {
            if actor_side == CombatSide::Player {
                self.phase = BattlePhase::Ended(BattleOutcome::Fled);
            } else {
                if let Some(c) = self.combatant_mut(actor_id) {
                    c.fled = true;
                }
                self.prize_tracker.record(PrizeCategory::MonsterFlee);
            }
        } else if actor_side == CombatSide::Player {
            self.prize_tracker.record(PrizeCategory::FleeFail);
        }
    }

    fn resolve_swap(
        &mut self,
        actor_id: CombatantId,
        reserve_role_slot: usize,
        events: &mut Vec<CombatEvent>,
    ) -> Result<()> {
        let res_idx = self
            .reserve
            .iter()
            .position(|r| r.role_slot == reserve_role_slot && r.hp > 0)
            .ok_or_else(|| anyhow::anyhow!("reserve member {reserve_role_slot} not available"))?;
        let active_idx = self
            .combatants
            .iter()
            .position(|c| c.id == actor_id && c.side == CombatSide::Player)
            .ok_or_else(|| anyhow::anyhow!("active player {actor_id} not found"))?;

        self.swap_party_member(active_idx, res_idx, events);
        Ok(())
    }

    fn swap_party_member(
        &mut self,
        active_idx: usize,
        res_idx: usize,
        events: &mut Vec<CombatEvent>,
    ) {
        let incoming = self.reserve.remove(res_idx);
        let outgoing = &mut self.combatants[active_idx];
        let actor_id = incoming.id;
        let slot = outgoing.slot;
        let out_role = outgoing.role_slot.unwrap_or(0);
        let in_role = incoming.role_slot;

        let moved_to_reserve = ReserveMember {
            id: outgoing.id,
            last_active_slot: Some(slot),
            action_count: outgoing.action_count,
            acted_count: outgoing.acted_count,
            took_damage: outgoing.took_damage,
            role_slot: out_role,
            name: outgoing.name.clone(),
            model: outgoing.model.clone(),
            stats: outgoing.stats.clone(),
            hp: outgoing.hp,
            mp: outgoing.mp,
            rage: outgoing.rage,
            magics: outgoing.magics.clone(),
            stunts: outgoing.stunts.clone(),
            equip_skills: outgoing.equip_skills.clone(),
            equipped_weapon: outgoing.equipped_weapon,
            physical_atk_target: outgoing.physical_atk_target,
            physical_atk_range: outgoing.physical_atk_range,
        };

        outgoing.id = actor_id;
        outgoing.role_slot = Some(incoming.role_slot);
        outgoing.name = incoming.name;
        outgoing.model = incoming.model;
        outgoing.stats = incoming.stats;
        outgoing.hp = incoming.hp;
        outgoing.mp = incoming.mp;
        outgoing.rage = incoming.rage;
        outgoing.magics = incoming.magics;
        outgoing.stunts = incoming.stunts;
        outgoing.equip_skills = incoming.equip_skills;
        outgoing.equipped_weapon = incoming.equipped_weapon;
        outgoing.physical_atk_target = incoming.physical_atk_target;
        outgoing.physical_atk_range = incoming.physical_atk_range;
        outgoing.statuses.clear();
        outgoing.defending = false;
        outgoing.fled = false;
        outgoing.action_count = incoming.action_count;
        outgoing.acted_count = incoming.acted_count;
        outgoing.took_damage = incoming.took_damage;
        outgoing.pending_extra_attacks = 0;
        // Original `pal4_dump.exe` `0x52cce0` + `0x57b930`: incoming reserve member starts at
        // ATB 0.0 and re-applies `ESTT_EVER_LASTING` skills (`0x5312e0`), while the acting
        // player's ATB is also reset to 0.0 at turn end (`0x57ba27`).
        outgoing.atb_progress = 0.0;

        // Native exit erases the roster entry (0x53aff0); entry appends it
        // (0x53ae30). Formation slots and selector scan order are distinct.
        if let Some(last_player) = self
            .combatants
            .iter()
            .rposition(|c| c.side == CombatSide::Player)
        {
            self.combatants[active_idx..=last_player].rotate_left(1);
        }
        self.reserve.push(moved_to_reserve);
        self.apply_everlasting_skills_for(actor_id, events);
        events.push(CombatEvent::MemberSwapped {
            slot,
            out_role,
            in_role,
        });
    }

    fn resolve_magic(
        &mut self,
        caster_id: CombatantId,
        magic_id: i32,
        target: CombatTarget,
        events: &mut Vec<CombatEvent>,
    ) -> Result<()> {
        let magic = self
            .gameplay
            .magics
            .get(&magic_id)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("unknown magic {magic_id}"))?;
        let caster = self
            .combatant(caster_id)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("unknown caster {caster_id}"))?;
        if caster.has_status(StatusKind::Seal) {
            bail!("combatant {caster_id} is sealed and cannot cast magic");
        }
        ensure!(
            caster.mp >= magic.consumed_mp,
            "insufficient MP for magic {magic_id}"
        );
        if let Some(c) = self.combatant_mut(caster_id) {
            c.apply_mp_delta(-magic.consumed_mp);
        }
        if caster.side == CombatSide::Player {
            self.prize_tracker.record(PrizeCategory::CastMagic);
        }
        events.push(CombatEvent::MagicCast {
            caster: caster_id,
            magic_id,
            mp_cost: magic.consumed_mp,
            target,
            targets: self.cast_root_targets(caster_id, target, magic.target),
        });

        let hit_extra = self
            .catalog
            .magic_meta
            .get(&magic_id)
            .map(|m| m.hit_extra)
            .unwrap_or(0.0);
        self.start_cast(
            CastImpact {
                caster: caster_id,
                side: caster.side,
                target,
                target_kind: magic.target,
                skill: magic.attached_skill,
                element: Some(magic.element),
                hit_extra,
            },
            events,
        );
        Ok(())
    }

    fn resolve_stunt(
        &mut self,
        caster_id: CombatantId,
        stunt_id: i32,
        target: CombatTarget,
        events: &mut Vec<CombatEvent>,
    ) -> Result<()> {
        let stunt = self
            .gameplay
            .stunts
            .get(&stunt_id)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("unknown stunt {stunt_id}"))?;
        let meta = self.catalog.stunt_meta.get(&stunt_id).cloned();
        let caster = self
            .combatant(caster_id)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("unknown caster {caster_id}"))?;
        if caster.has_status(StatusKind::Forbidden) {
            bail!("combatant {caster_id} is forbidden from stunts");
        }
        ensure!(
            caster.rage >= stunt.consumed_rage,
            "insufficient rage for stunt {stunt_id}"
        );
        if let Some(c) = self.combatant_mut(caster_id) {
            c.add_rage(-stunt.consumed_rage);
        }
        if caster.side == CombatSide::Player {
            self.prize_tracker.record(PrizeCategory::Stunt);
            // `pal4_dump.exe` `cbStuntAction` (`0x55b220..0x55b26a`): deduct `CONSUMED_MONEY`
            // (`+0x78` via `vt[+0x170]`) and all non-zero `SCP_ID_1..5` (`+0x48..+0x6c` via
            // `vt[+0x168]`) for player stunts.
            if let Some(ref m) = meta {
                if m.consumed_money > 0 {
                    self.consumed_money = self.consumed_money.saturating_add(m.consumed_money);
                }
                for &(item_id, count) in &m.consumed_items {
                    if item_id > 0 && count > 0 {
                        self.consumed_items.push((item_id, count));
                    }
                }
            }
        }
        events.push(CombatEvent::StuntUsed {
            caster: caster_id,
            stunt_id,
            rage_cost: stunt.consumed_rage,
            target,
            targets: self.cast_root_targets(caster_id, target, stunt.target),
        });

        if let Some(meta) = meta {
            self.start_cast(
                CastImpact {
                    caster: caster_id,
                    side: caster.side,
                    target,
                    target_kind: stunt.target,
                    skill: meta.attached_skill,
                    element: None,
                    hit_extra: meta.hit_extra,
                },
                events,
            );
        }
        Ok(())
    }

    pub(super) fn enable_timed_actions(&mut self) {
        self.timed_actions = true;
    }

    pub(super) fn has_pending_action(&self) -> bool {
        self.pending_cast.is_some()
            || self.pending_physical.is_some()
            || self.pending_automatic_attack.is_some()
            || self.pending_automatic_cast.is_some()
            || !self.pending_automatic_knockouts.is_empty()
            || self.pending_item.is_some()
    }

    pub(super) fn pending_cast_caster(&self) -> Option<CombatantId> {
        self.pending_cast.map(|cast| cast.caster)
    }

    fn start_cast(&mut self, cast: CastImpact, events: &mut Vec<CombatEvent>) {
        if self.timed_actions && !self.config.quick_combat && !self.config.automatic_entry {
            self.pending_cast = Some(cast);
        } else {
            self.apply_cast_impacts(cast, None, false, events);
        }
    }

    pub(super) fn apply_timed_cast_impact(
        &mut self,
        caster: CombatantId,
        target: Option<CombatantId>,
    ) -> Vec<CombatEvent> {
        let mut events = Vec::new();
        if let Some(cast) = self.pending_cast.filter(|cast| cast.caster == caster) {
            self.apply_cast_impacts(cast, target, true, &mut events);
        }
        events
    }

    pub(super) fn finish_timed_cast(&mut self, caster: CombatantId) -> Vec<CombatEvent> {
        let mut events = Vec::new();
        if let Some(cast) = self.pending_cast.filter(|cast| cast.caster == caster) {
            self.pending_cast = None;
            self.finish_turn(cast.caster, cast.side, &mut events);
        }
        events
    }

    fn apply_cast_impacts(
        &mut self,
        cast: CastImpact,
        target: Option<CombatantId>,
        timed: bool,
        events: &mut Vec<CombatEvent>,
    ) {
        let Some(caster) = self.combatant(cast.caster).cloned() else {
            return;
        };
        let mut targets = if let Some(target) = target {
            ActionTargets::Single(Some(target))
        } else {
            self.action_targets(cast.caster, cast.target)
        };
        let offensive = matches!(cast.target_kind, 2 | 4);
        // Magic rolls cross-side accuracy and can revive; stunt impacts
        // require a living target and run the physical react trigger.
        while let Some(tid) = targets.next(self) {
            let Some(tgt) = self.combatant(tid) else {
                continue;
            };
            if tgt.fled
                || tgt.has_status(StatusKind::Conceal)
                || (!tgt.alive() && (cast.element.is_none() || (timed && cast.target_kind != 5)))
                || (offensive && tid == cast.caster)
            {
                continue;
            }
            if cast.element.is_some()
                && caster.side != tgt.side
                && !roll_hit(
                    &self.catalog.formulas,
                    caster.stats.level,
                    caster.effective_speed(),
                    caster.effective_additional_hitting(),
                    tgt.stats.level,
                    tgt.effective_speed(),
                    cast.hit_extra,
                    &mut self.rng,
                )
            {
                events.push(CombatEvent::MagicMissed {
                    caster: cast.caster,
                    target: tid,
                });
                continue;
            }
            let impact_start = events.len();
            self.wake_sleep_if_enemy(cast.caster, tid, events);
            if cast.element.is_none() {
                self.trigger_thunder_poison_on_hit(cast.caster, tid, events);
            }
            self.apply_skill_chain(
                cast.caster,
                cast.skill,
                cast.element,
                cast.hit_extra,
                &[tid],
                events,
            );
            if self.combatant(tid).is_some_and(Combatant::alive) {
                if let Some(element) = cast.element {
                    self.fire_magic_hit_triggers(cast.caster, tid, element, offensive, events);
                } else if offensive {
                    self.fire_triggers_for(
                        tid,
                        super::skills::ESTT_HITTED_AND_REACT,
                        cast.caster,
                        events,
                    );
                }
            }
            Self::mark_cast_impact(events, impact_start, tid);
        }
    }

    fn mark_cast_impact(events: &mut Vec<CombatEvent>, start: usize, target: CombatantId) {
        let event_count = events.len() - start;
        if event_count != 0 {
            events.insert(
                start,
                CombatEvent::CastTargetImpact {
                    target,
                    event_count,
                },
            );
        }
    }

    fn resolve_item(
        &mut self,
        actor_id: CombatantId,
        item_id: i32,
        target: CombatTarget,
        events: &mut Vec<CombatEvent>,
    ) -> Result<()> {
        if let Some(actor) = self.combatant(actor_id) {
            if !actor.can_use_item() {
                bail!("combatant {actor_id} cannot use items while sealed or forbidden");
            }
        }
        let prop = self
            .gameplay
            .properties
            .get(&item_id)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("unknown item {item_id}"))?;
        let side = self
            .combatant(actor_id)
            .map_or(CombatSide::Enemy, |actor| actor.side);
        let anchor = self
            .item_action_anchor(actor_id, side, target)
            .ok_or_else(|| anyhow::anyhow!("item {item_id} has no opposing roster anchor"))?;
        let impact = ItemImpact {
            actor: actor_id,
            side,
            item: item_id,
            anchor,
            target,
            skill: prop.skill_id,
        };
        if self.config.automatic_entry && !self.config.quick_combat {
            self.pending_automatic_cast = Some(AutomaticCast {
                caster: actor_id,
                side,
                target_side: self.combatant(anchor).map(|target| target.side),
                stage: AutomaticCastStage::Item(impact),
            });
        } else if self.timed_actions && !self.config.quick_combat {
            self.pending_item = Some(impact);
            events.push(CombatEvent::ItemStarted {
                actor: actor_id,
                item_id,
                anchor,
            });
        } else {
            self.apply_item_impact(impact, false, events);
        }
        Ok(())
    }

    fn item_action_anchor(
        &self,
        actor: CombatantId,
        side: CombatSide,
        target: CombatTarget,
    ) -> Option<CombatantId> {
        // The player confirmation handler (0x57bcd0) anchors all-allies on
        // the user and all-enemies on the first opposing roster entry.
        match target {
            CombatTarget::SelfOnly | CombatTarget::AllAllies => Some(actor),
            CombatTarget::Single(id) => Some(id),
            CombatTarget::AllEnemies => self
                .combatants
                .iter()
                .find(|candidate| candidate.side != side && self.is_on_field(candidate))
                .map(|candidate| candidate.id),
        }
    }

    pub(super) fn apply_timed_item_impact(&mut self, actor: CombatantId) -> Vec<CombatEvent> {
        let mut events = Vec::new();
        if let Some(item) = self.pending_item.filter(|item| item.actor == actor)
            && self
                .combatant(actor)
                .is_some_and(|actor| actor.alive() && !actor.fled)
        {
            self.apply_item_impact(item, true, &mut events);
        }
        events
    }

    pub(super) fn finish_timed_item(&mut self, actor: CombatantId) -> Vec<CombatEvent> {
        let mut events = Vec::new();
        if let Some(item) = self.pending_item.filter(|item| item.actor == actor) {
            self.pending_item = None;
            self.finish_turn(actor, item.side, &mut events);
        }
        events
    }

    fn apply_item_impact(
        &mut self,
        impact: ItemImpact,
        timed: bool,
        events: &mut Vec<CombatEvent>,
    ) {
        if impact.side == CombatSide::Player {
            self.prize_tracker.record(PrizeCategory::UseProperty);
        }
        self.consumed_items.push((impact.item, 1));
        events.push(CombatEvent::ItemUsed {
            actor: impact.actor,
            item_id: impact.item,
        });

        // UsePropertyTask checks the stored anchor, not each actor in the group iterator.
        if !self
            .combatant(impact.anchor)
            .is_some_and(|anchor| !anchor.fled && !anchor.has_status(StatusKind::Conceal))
        {
            return;
        }
        let mut targets = self.action_targets(impact.actor, impact.target);
        while let Some(tid) = targets.next(self) {
            let Some(tgt) = self.combatant(tid) else {
                continue;
            };
            let opposing = impact.side != tgt.side;
            if timed {
                events.push(CombatEvent::ItemTargetImpact {
                    actor: impact.actor,
                    target: tid,
                    skill_id: impact.skill,
                });
            }
            self.wake_sleep_if_enemy(impact.actor, tid, events);
            self.trigger_thunder_poison_on_hit(impact.actor, tid, events);
            self.apply_skill_chain(impact.actor, impact.skill, None, 0.0, &[tid], events);
            if timed && opposing {
                events.push(CombatEvent::ItemTargetEffect {
                    actor: impact.actor,
                    target: tid,
                });
            }
        }
    }

    /// `pal4_dump.exe` `0x52bae0` (called by BasicAttack `0x52bb10`, Magic `0x52bb30`,
    /// Stunt `0x52bb50`, and Item `vtable[+0x1f0]`): when struck by an actor on the opposing
    /// team (`!same_team`), clears `StatusKind::Sleep` (`mindState 4 -> 0`). Same-team hits
    /// (e.g. a Mad ally) do not wake a sleeping ally.
    fn wake_sleep_if_enemy(
        &mut self,
        actor_id: CombatantId,
        target_id: CombatantId,
        events: &mut Vec<CombatEvent>,
    ) {
        let actor_side = self.combatant(actor_id).map(|c| c.side);
        let target_side = self.combatant(target_id).map(|c| c.side);
        if actor_side.is_some() && actor_side != target_side {
            if let Some(t) = self.combatant_mut(target_id) {
                t.statuses.retain(|s| {
                    if s.kind == StatusKind::Sleep {
                        events.push(super::skills::status_expired(target_id, s));
                        false
                    } else {
                        true
                    }
                });
            }
        }
    }

    fn action_targets(&self, actor_id: CombatantId, target: CombatTarget) -> ActionTargets {
        let side = self
            .combatant(actor_id)
            .map(|c| c.side)
            .unwrap_or(CombatSide::Player);
        let opp = match side {
            CombatSide::Player => CombatSide::Enemy,
            CombatSide::Enemy => CombatSide::Player,
        };
        match target {
            CombatTarget::Single(id) => ActionTargets::Single(Some(id)),
            CombatTarget::AllEnemies => ActionTargets::group(opp),
            // Group magic and items check life state before applying each skill
            // (0x5584e1, 0x55c7e1); only the single-target path can reach a fallen ally.
            CombatTarget::AllAllies => ActionTargets::group(side),
            CombatTarget::SelfOnly => ActionTargets::Single(Some(actor_id)),
        }
    }

    fn automatic_cast_target_side(
        &self,
        side: CombatSide,
        target: CombatTarget,
    ) -> Option<CombatSide> {
        match target {
            CombatTarget::Single(id) => self.combatant(id).map(|actor| actor.side),
            CombatTarget::SelfOnly | CombatTarget::AllAllies => Some(side),
            CombatTarget::AllEnemies => Some(match side {
                CombatSide::Player => CombatSide::Enemy,
                CombatSide::Enemy => CombatSide::Player,
            }),
        }
    }

    fn sweep_automatic_cast_targets(
        &mut self,
        caster: CombatantId,
        side: CombatSide,
        events: &mut Vec<CombatEvent>,
    ) {
        // The continuation scans the original target team, not just this impact's recipients.
        let targets: Vec<_> = self
            .combatants
            .iter()
            .filter(|c| c.side == side && self.is_unswept_automatic_knockout(c.id))
            .map(|c| c.id)
            .collect();
        for id in targets {
            self.unswept_automatic_knockouts
                .retain(|&target| target != id);
            self.finish_knockout(id, Some(caster), None, events);
        }
    }

    pub(super) fn cast_root_targets(
        &self,
        caster: CombatantId,
        target: CombatTarget,
        target_kind: i32,
    ) -> Vec<CombatantId> {
        let single = match target {
            CombatTarget::Single(id) => Some(id),
            CombatTarget::SelfOnly => Some(caster),
            _ => None,
        };
        if let Some(id) = single {
            return self
                .combatant(id)
                .filter(|actor| !actor.fled && (actor.alive() || target_kind == 5))
                .map(|actor| vec![actor.id])
                .unwrap_or_default();
        }
        let mut targets = self.action_targets(caster, target);
        let mut ids = Vec::new();
        while let Some(id) = targets.next(self) {
            ids.push(id);
        }
        ids
    }

    /// Delegates to the full 30-function PAL4 skill engine in `skills.rs`.
    fn apply_skill_chain(
        &mut self,
        caster_id: CombatantId,
        skill_id: i32,
        element_hint: Option<usize>,
        hit_extra: f32,
        targets: &[CombatantId],
        events: &mut Vec<CombatEvent>,
    ) {
        execute_skill_chain(
            self,
            caster_id,
            skill_id,
            element_hint,
            hit_extra,
            targets,
            events,
            0,
        );
    }

    /// Intercepts death when `EAST_F == 1` (`pal4_dump.exe` `cbActor::setStateE(3)` at
    /// `0x52ea80..0x52eaf0`): clears `EAST_F` (stat code `44`), restores HP, then removes
    /// Skill `7432` (`0x1d08`); also records `PrizeCategory::Revive`
    /// (`0x573e00` -> `0x573e30(9, 1)`) for Player actors. Returns `true` if death was
    /// intercepted (actor remains alive with ATB and other buffs intact).
    fn try_auto_revive(
        &mut self,
        target_id: CombatantId,
        attack_impact: Option<PhysicalImpact>,
        events: &mut Vec<CombatEvent>,
    ) -> bool {
        let Some(tgt) = self.combatant_mut(target_id) else {
            return false;
        };
        if !tgt.has_auto_revive() {
            return false;
        }
        let side = tgt.side;
        for status in &mut tgt.statuses {
            if let Some(flag) = status.stat_deltas.get_mut("EAST_44") {
                *flag = 0.0;
            }
        }
        // Native restores HP at 0x52eab2 before the skill removal at 0x52eae1.
        let max_hp = tgt.effective_max_hp();
        let delta = max_hp - tgt.hp;
        tgt.hp = max_hp;
        events.push(CombatEvent::HpChanged {
            target: target_id,
            delta,
            new_hp: max_hp,
            attack_impact,
        });
        tgt.statuses.retain(|s| {
            let remove = s.skill_id == 7432;
            if remove {
                events.push(super::skills::status_expired(target_id, s));
            }
            !remove
        });
        if side == CombatSide::Player {
            self.prize_tracker.record(PrizeCategory::Revive);
        }
        true
    }

    pub(crate) fn apply_damage(
        &mut self,
        target_id: CombatantId,
        damage: i32,
        attacker_id: Option<CombatantId>,
        events: &mut Vec<CombatEvent>,
    ) -> bool {
        self.apply_hp_change(target_id, -damage, attacker_id, events)
    }

    pub(super) fn apply_hp_change(
        &mut self,
        target_id: CombatantId,
        delta: i32,
        attacker_id: Option<CombatantId>,
        events: &mut Vec<CombatEvent>,
    ) -> bool {
        self.apply_hp_change_inner(target_id, delta, attacker_id, None, events)
    }

    fn apply_attack_damage(
        &mut self,
        target_id: CombatantId,
        damage: i32,
        attacker_id: CombatantId,
        events: &mut Vec<CombatEvent>,
    ) -> bool {
        self.apply_hp_change_inner(
            target_id,
            -damage,
            Some(attacker_id),
            Some(PhysicalImpact::Direct),
            events,
        )
    }

    fn apply_hp_change_inner(
        &mut self,
        target_id: CombatantId,
        delta: i32,
        attacker_id: Option<CombatantId>,
        attack_impact: Option<PhysicalImpact>,
        events: &mut Vec<CombatEvent>,
    ) -> bool {
        let Some(tgt) = self.combatant_mut(target_id) else {
            return false;
        };
        let was_alive = tgt.alive();
        let delta = tgt.apply_hp_delta(delta);
        let new_hp = tgt.hp;
        events.push(CombatEvent::HpChanged {
            target: target_id,
            delta,
            new_hp,
            attack_impact,
        });
        if !was_alive || new_hp > 0 {
            if !was_alive && new_hp > 0 {
                self.pending_automatic_knockouts
                    .retain(|death| death.target != target_id);
                self.unswept_automatic_knockouts
                    .retain(|&id| id != target_id);
            }
            return false;
        }
        if self.try_auto_revive(target_id, attack_impact, events) {
            return false;
        }
        if self.automatic_round_start_actor == Some(target_id) {
            // onRoundStart queues QuickDead directly after its status and bout effects.
            self.pending_automatic_knockouts
                .push_back(AutomaticKnockout {
                    target: target_id,
                    attacker: attacker_id,
                    impact: attack_impact,
                    scans_remaining: Some(3),
                });
        } else if let Some(caster) = self.automatic_cast_source {
            self.pending_automatic_knockouts
                .push_back(AutomaticKnockout {
                    target: target_id,
                    attacker: attacker_id.or((target_id != caster).then_some(caster)),
                    impact: attack_impact,
                    scans_remaining: None,
                });
        } else if let Some((source, defender)) = self.automatic_hit_trigger_actors
            && (target_id == source || target_id == defender)
        {
            // QuickWounded checks defender HP after the hit triggers; QuickAttack checks
            // its own source for Dying when the strike retires.
            self.pending_automatic_knockouts
                .push_back(AutomaticKnockout {
                    target: target_id,
                    attacker: attacker_id,
                    impact: attack_impact,
                    scans_remaining: (target_id != source).then_some(3),
                });
        } else if self.config.automatic_entry
            && !self.config.quick_combat
            && let Some(impact @ (PhysicalImpact::Direct | PhysicalImpact::Reflected)) =
                attack_impact
            && let Some(attacker) = attacker_id
            && attacker != target_id
        {
            // Defender reactions hand off to QuickDead in the strike's successor pass.
            self.pending_automatic_knockouts
                .push_back(AutomaticKnockout {
                    target: target_id,
                    attacker: Some(attacker),
                    impact: Some(impact),
                    scans_remaining: (impact == PhysicalImpact::Direct).then_some(3),
                });
        } else {
            self.finish_knockout(target_id, attacker_id, attack_impact, events);
        }
        true
    }

    fn finish_knockout(
        &mut self,
        target_id: CombatantId,
        attacker_id: Option<CombatantId>,
        attack_impact: Option<PhysicalImpact>,
        events: &mut Vec<CombatEvent>,
    ) {
        let Some(tgt) = self
            .combatant_mut(target_id)
            .filter(|c| c.hp == 0 && !c.fled)
        else {
            return;
        };
        let side = tgt.side;
        // Knockout (0x52bef0 -> 0x5889b0) drains timed rows, then
        // everlasting rows, before rebuilding equipment passives.
        for everlasting in [false, true] {
            for status in &tgt.statuses {
                if (status.remaining_turns < 0) == everlasting {
                    events.push(super::skills::status_expired(target_id, status));
                }
            }
        }
        tgt.statuses.clear();
        tgt.atb_progress = 0.0;
        tgt.defending = false;
        super::skills::rebuild_permanent_passives(self, target_id, events);
        if side == CombatSide::Enemy {
            self.prize_tracker.record(PrizeCategory::MonsterDead);
            let credited_actor = attacker_id.filter(|&attacker| attacker != target_id);
            if let Some(aid) = credited_actor {
                self.killer_actors.push(aid);
            }
        } else {
            self.prize_tracker.record(PrizeCategory::RoleDead);
        }
        events.push(CombatEvent::CombatantDefeated {
            id: target_id,
            by: attacker_id,
            attack_impact,
        });
        if side == CombatSide::Enemy {
            // The knockout subscriber enters the reserve before returning
            // to the current action (0x52bf40 -> 0x57a513 -> 0x57a75a).
            self.promote_reserve_enemy(target_id, events);
        } else {
            self.promote_reserve_party_on_wipe(events);
        }
    }

    fn tick_actor_statuses(&mut self, actor_id: CombatantId, events: &mut Vec<CombatEvent>) {
        // Original `pal4_dump.exe` `0x0052b60a` -> `0x0056d790` (decorator `+0x158` chain,
        // runs at turn start right before `ESTT_BOUT` trigger `6` at `0x0052b612`):
        // - `FirePoison` (`0x0056b1b0`): drains `5% max_mp`, clamping to `MP = 1` if `cur_mp < drain`.
        // - `AirPoison` (`0x0056b250`): drains `5% max_hp`, clamping to `HP = 1` if `cur_hp < dmg`.
        if let Some(c) = self.combatant_mut(actor_id) {
            if c.alive() {
                if c.has_status(StatusKind::FirePoison) {
                    let drain = (c.effective_max_mp() as f32 * 0.05) as i32;
                    if drain > 0 && c.mp > 0 {
                        let target_mp = if c.mp < drain { 1 } else { c.mp - drain };
                        let applied = target_mp - c.mp;
                        c.mp = target_mp;
                        if applied != 0 {
                            events.push(CombatEvent::MpChanged {
                                target: actor_id,
                                delta: applied,
                                new_mp: c.mp,
                            });
                        }
                    }
                }
                if c.has_status(StatusKind::AirPoison) {
                    let dmg = (c.effective_max_hp() as f32 * 0.05) as i32;
                    if dmg > 0 {
                        let target_hp = if c.hp < dmg { 1 } else { c.hp - dmg };
                        let applied = target_hp - c.hp;
                        c.hp = target_hp;
                        if applied != 0 {
                            events.push(CombatEvent::HpChanged {
                                target: actor_id,
                                delta: applied,
                                new_hp: c.hp,
                                attack_impact: None,
                            });
                        }
                    }
                }
            }
        }

        // Fire per-bout (`ESTT_BOUT` == 6) equipment/innate skills (e.g. `7067` +10% HP/turn,
        // boss conditional transform `9125` / minion dismissal `9126`).
        let bout_skills: Vec<i32> = self
            .combatant(actor_id)
            .map(|c| c.equip_skills.clone())
            .unwrap_or_default();
        for sid in bout_skills {
            if self
                .gameplay
                .skills
                .get(&sid)
                .is_some_and(|s| s.trigger == super::skills::ESTT_BOUT)
            {
                execute_skill_chain(self, actor_id, sid, None, 0.0, &[actor_id], events, 1);
            }
        }

        let mut expired = Vec::new();
        let mut periodic_deltas = Vec::new();
        if let Some(c) = self.combatant_mut(actor_id) {
            for s in &mut c.statuses {
                if s.periodic_hp_delta != 0 {
                    periodic_deltas.push(s.periodic_hp_delta);
                } else if s.periodic_hp_ratio != 0.0 {
                    periodic_deltas
                        .push((c.stats.max_hp as f32 * s.periodic_hp_ratio).round() as i32);
                }
                if s.remaining_turns > 0 {
                    s.remaining_turns -= 1;
                }
            }
            super::skills::remove_statuses(c, &mut expired, |s| s.remaining_turns == 0);
        }
        for delta in periodic_deltas {
            if delta < 0 {
                // Original `pal4_dump.exe` (`0x0056b250..0x0056b29d`): periodic DoT ticks
                // clamp HP to `1` (`if hp < dmg { set_hp(1) }`) rather than killing the actor.
                if let Some(c) = self.combatant_mut(actor_id) {
                    if c.alive() {
                        let dmg = -delta;
                        let target_hp = if c.hp <= dmg { 1 } else { c.hp - dmg };
                        let applied = target_hp - c.hp;
                        c.hp = target_hp;
                        if applied != 0 {
                            events.push(CombatEvent::HpChanged {
                                target: actor_id,
                                delta: applied,
                                new_hp: c.hp,
                                attack_impact: None,
                            });
                        }
                    }
                }
            } else {
                self.apply_hp_change(actor_id, delta, None, events);
            }
        }
        events.extend(expired);
    }

    pub(super) fn apply_everlasting_skills_for_all(&mut self, events: &mut Vec<CombatEvent>) {
        let ids: Vec<CombatantId> = self
            .combatants
            .iter()
            .filter(|c| c.alive())
            .map(|c| c.id)
            .collect();
        for id in ids {
            self.apply_everlasting_skills_for(id, events);
        }
    }

    pub(super) fn apply_everlasting_skills_for(
        &mut self,
        actor_id: CombatantId,
        events: &mut Vec<CombatEvent>,
    ) {
        let skills: Vec<i32> = self
            .combatant(actor_id)
            .map(|c| c.equip_skills.clone())
            .unwrap_or_default();
        for sid in skills {
            if self
                .gameplay
                .skills
                .get(&sid)
                .is_some_and(|s| s.trigger == super::skills::ESTT_EVER_LASTING)
            {
                execute_skill_chain(self, actor_id, sid, None, 0.0, &[actor_id], events, 1);
            }
        }
    }

    /// Fires all `equip_skills` and active `statuses` on `owner_id` whose `Skill.TRIGER` equals
    /// `trigger`, applying them to `target_id`.
    pub(super) fn fire_triggers_for(
        &mut self,
        owner_id: CombatantId,
        trigger: i32,
        target_id: CombatantId,
        events: &mut Vec<CombatEvent>,
    ) {
        let Some(owner) = self.combatant(owner_id) else {
            return;
        };
        let equip_skills = owner.equip_skills.clone();
        let status_skills: Vec<i32> = owner.statuses.iter().map(|s| s.skill_id).collect();

        for sid in equip_skills {
            if self
                .gameplay
                .skills
                .get(&sid)
                .is_some_and(|s| s.trigger == trigger)
            {
                execute_skill_chain(self, owner_id, sid, None, 0.0, &[target_id], events, 1);
            }
        }
        for sid in status_skills {
            if sid > 0
                && self
                    .gameplay
                    .skills
                    .get(&sid)
                    .is_some_and(|s| s.trigger == trigger)
            {
                super::skills::execute_triggered_status_skill(
                    self,
                    owner_id,
                    sid,
                    &[target_id],
                    events,
                );
            }
        }
    }

    /// Fires magic-hit reactive triggers on `target_id` after a magic resolves against it
    /// (`pal4_dump.exe` `0x558620` + `0x5585df..0x558611`): `ESTT_HITTED_BY_MAGIC` (0),
    /// `ESTT_HITTED_BY_<ELEMENT>` (7..=11), and (when offensive) `ESTT_HITTED_AND_REACT` (12).
    pub(super) fn fire_magic_hit_triggers(
        &mut self,
        caster_id: CombatantId,
        target_id: CombatantId,
        element: usize,
        offensive: bool,
        events: &mut Vec<CombatEvent>,
    ) {
        self.trigger_thunder_poison_on_hit(caster_id, target_id, events);
        self.fire_triggers_for(
            target_id,
            super::skills::ESTT_HITTED_BY_MAGIC,
            target_id,
            events,
        );
        if let Some(elem_trigger) = super::skills::hitted_by_element_trigger(element) {
            self.fire_triggers_for(target_id, elem_trigger, target_id, events);
        }
        if offensive {
            self.fire_triggers_for(
                target_id,
                super::skills::ESTT_HITTED_AND_REACT,
                caster_id,
                events,
            );
        }
    }

    /// `pal4_dump.exe` `0x0056b220` (`ThunderPoison` decorator `+0x024..+0x030`):
    /// when struck by a non-ally (`!isAlly(self, attacker)` at `0x52ccc0`),
    /// executes skill `7312` (`0x1c90`) on `self`.
    pub(super) fn trigger_thunder_poison_on_hit(
        &mut self,
        attacker_id: CombatantId,
        target_id: CombatantId,
        events: &mut Vec<CombatEvent>,
    ) {
        const THUNDER_POISON_HIT_SKILL: i32 = 7312;
        let should_trigger = self
            .combatant(attacker_id)
            .zip(self.combatant(target_id))
            .is_some_and(|(atk, tgt)| {
                atk.side != tgt.side && tgt.alive() && tgt.has_status(StatusKind::ThunderPoison)
            });
        if should_trigger && self.gameplay.skills.contains_key(&THUNDER_POISON_HIT_SKILL) {
            execute_skill_chain(
                self,
                target_id,
                THUNDER_POISON_HIT_SKILL,
                None,
                0.0,
                &[target_id],
                events,
                1,
            );
        }
    }
}

/// Enrolls any monster innate passive/triggered skills from `Monster.MONSTER_MAGIC_1..5`
/// (`Magic.AI_CMD_TYPE == 3` `EACT_PASSIVE` or `attached_skill` with `trigger != ESTT_USE`)
/// into `monster.equip_skills`.
pub(super) fn enroll_monster_passive_skills(monster: &mut Combatant, gameplay: &GameplayCatalog) {
    const EACT_PASSIVE: i32 = 3;
    for &magic_id in &monster.magics {
        let Some(magic) = gameplay.magics.get(&magic_id) else {
            continue;
        };
        let sid = magic.attached_skill;
        if sid <= 0 {
            continue;
        }
        let is_passive = magic.ai_cmd_type == EACT_PASSIVE
            || gameplay
                .skills
                .get(&sid)
                .is_some_and(|s| s.trigger != super::skills::ESTT_USE);
        if is_passive && !monster.equip_skills.contains(&sid) {
            monster.equip_skills.push(sid);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal4::combat::state::CombatantStats;

    fn make_combatant(
        id: CombatantId,
        side: CombatSide,
        speed: i32,
        hp: i32,
        phys: i32,
    ) -> Combatant {
        Combatant {
            id,
            side,
            slot: id as usize,
            role_slot: (side == CombatSide::Player).then_some(id as usize),
            monster_id: (side == CombatSide::Enemy).then_some(2500),
            name: format!("C{id}"),
            model: String::new(),
            is_boss: false,
            ai_type: 0,
            stats: CombatantStats {
                level: 5,
                max_hp: hp,
                max_mp: 100,
                physical: phys,
                toughness: 10,
                speed,
                lucky: 10,
                will: 40,
                ..Default::default()
            },
            hp,
            mp: 100,
            rage: 0,
            atb_progress: 0.5,
            defending: false,
            fled: false,
            action_count: 0,
            pending_extra_attacks: 0,
            statuses: Vec::new(),
            magics: Vec::new(),
            stunts: Vec::new(),
            equip_skills: Vec::new(),
            equipped_weapon: None,
            physical_atk_target: 0,
            physical_atk_range: 0,
            experience_reward: 50,
            atk_added_rage: if side == CombatSide::Enemy { 3 } else { 0 },
            stealable_item_id: 0,
            stealable_item_count: 0,
            stealable_money: 0,
            acted_count: 0,
            took_damage: false,
        }
    }

    #[test]
    fn atb_advances_and_pauses_for_player_command_then_resolves_victory() {
        let gameplay = Rc::new(GameplayCatalog::default());
        let catalog = Rc::new(CombatCatalog::default());
        let player = make_combatant(0, CombatSide::Player, 150, 200, 120);
        let enemy = make_combatant(1, CombatSide::Enemy, 50, 40, 20);
        let mut sim = BattleSimulation::from_combatants(
            gameplay,
            catalog,
            vec![player, enemy],
            BattleConfig::default(),
        );

        // Advance until player is ready.
        for _ in 0..40 {
            sim.tick(100.0);
            if matches!(sim.phase, BattlePhase::AwaitingPlayerCommand(0)) {
                break;
            }
        }
        assert_eq!(sim.phase, BattlePhase::AwaitingPlayerCommand(0));

        let events = sim
            .submit_command(0, CombatCommand::Attack { target: 1 })
            .expect("submit attack");
        assert!(events.iter().any(|e| matches!(
            e,
            CombatEvent::BattleEnded {
                outcome: BattleOutcome::Victory
            }
        )));
        assert_eq!(sim.outcome(), BattleOutcome::Victory);
    }

    #[test]
    fn boss_battle_forbids_flee() {
        let gameplay = Rc::new(GameplayCatalog::default());
        let catalog = Rc::new(CombatCatalog::default());
        let mut player = make_combatant(0, CombatSide::Player, 200, 200, 50);
        player.atb_progress = 1.0;
        let enemy = make_combatant(1, CombatSide::Enemy, 10, 500, 20);
        let mut cfg = BattleConfig::default();
        cfg.allow_flee = false;
        let mut sim =
            BattleSimulation::from_combatants(gameplay, catalog, vec![player, enemy], cfg);

        sim.tick(10.0);
        assert_eq!(sim.phase, BattlePhase::AwaitingPlayerCommand(0));
        let events = sim.submit_command(0, CombatCommand::Flee).unwrap();
        assert!(events.iter().any(|e| matches!(
            e,
            CombatEvent::FleeAttempt {
                succeeded: false,
                ..
            }
        )));
        assert_eq!(sim.outcome(), BattleOutcome::Ongoing);
    }

    #[test]
    fn boss_battle_forbids_quick_combat() {
        let gameplay = Rc::new(GameplayCatalog::default());
        let catalog = Rc::new(CombatCatalog::default());
        let player = make_combatant(0, CombatSide::Player, 100, 500, 80);
        let mut boss = make_combatant(1, CombatSide::Enemy, 50, 120, 20);
        boss.is_boss = true;
        let mut sim = BattleSimulation::from_combatants(
            gameplay,
            catalog,
            vec![player, boss],
            BattleConfig::default(),
        );
        assert!(!sim.can_quick_combat());
        let events = sim.run_quick_combat(50);
        assert!(events.is_empty());
        assert_eq!(sim.outcome(), BattleOutcome::Ongoing);
    }

    #[test]
    fn quick_combat_runs_to_deterministic_victory() {
        let gameplay = Rc::new(GameplayCatalog::default());
        let catalog = Rc::new(CombatCatalog::default());
        let player = make_combatant(0, CombatSide::Player, 100, 500, 80);
        let enemy = make_combatant(1, CombatSide::Enemy, 50, 120, 20);
        let mut sim = BattleSimulation::from_combatants(
            gameplay,
            catalog,
            vec![player, enemy],
            BattleConfig::default(),
        );
        sim.run_quick_combat(500);
        assert_eq!(sim.outcome(), BattleOutcome::Victory);
        assert!(sim.config.quick_combat);
    }

    fn make_skill(
        trigger: i32,
        function: i32,
        duration: i32,
        status: i32,
        parameters: [f32; 9],
    ) -> crate::openpal4::gameplay::SkillDefinition {
        crate::openpal4::gameplay::SkillDefinition {
            kind: 0,
            trigger,
            function,
            duration,
            status,
            mutex: 0,
            attached: 0,
            parameters,
        }
    }

    #[test]
    fn estt_triggers_fire_in_exact_original_direction() {
        use super::super::skills::*;
        use crate::openpal4::combat::state::ActiveStatus;
        let mut gameplay = GameplayCatalog::default();
        // 7001: ESTT_HIT_TARGET (4) -> heal -50 (damage) to target via 9118
        gameplay.skills.insert(
            7001,
            make_skill(
                ESTT_HIT_TARGET,
                9118,
                0,
                0,
                [1.0, 0.0, 0.0, 2.0, -50.0, 0.0, 0.0, 0.0, 0.0],
            ),
        );
        // 7016: ESTT_HIT_TARGET_FOR_SELF (13) -> +30 HP to attacker via 9118
        gameplay.skills.insert(
            7016,
            make_skill(
                ESTT_HIT_TARGET_FOR_SELF,
                9118,
                0,
                0,
                [1.0, 0.0, 0.0, 2.0, 30.0, 0.0, 0.0, 0.0, 0.0],
            ),
        );
        // 7018: ESTT_HITTED (3) -> +25 HP to target (self) when hit
        gameplay.skills.insert(
            7018,
            make_skill(
                ESTT_HITTED,
                9118,
                0,
                0,
                [1.0, 0.0, 0.0, 2.0, 25.0, 0.0, 0.0, 0.0, 0.0],
            ),
        );
        // 7039: ESTT_HITTED_AND_REACT (12) -> -40 HP retaliating against attacker
        gameplay.skills.insert(
            7039,
            make_skill(
                ESTT_HITTED_AND_REACT,
                9118,
                0,
                0,
                [1.0, 0.0, 0.0, 2.0, -40.0, 0.0, 0.0, 0.0, 0.0],
            ),
        );
        // 17008: ESTT_ON_ATTACK (14) -> -15% max HP to attacker when attacking
        gameplay.skills.insert(
            17008,
            make_skill(
                ESTT_ON_ATTACK,
                9118,
                5,
                9,
                [1.0, 0.0, 0.0, 2.0, -0.15, 4.0, 0.0, 0.0, 0.0],
            ),
        );
        // 7067: ESTT_BOUT (6) -> +10% max HP on turn start
        gameplay.skills.insert(
            7067,
            make_skill(
                ESTT_BOUT,
                9118,
                0,
                0,
                [1.0, 0.0, 0.0, 2.0, 0.10, 4.0, 0.0, 0.0, 0.0],
            ),
        );

        let mut player = make_combatant(0, CombatSide::Player, 100, 1000, 50);
        player.hp = 800;
        player.atb_progress = 1.0;
        player.equip_skills = vec![7001, 7016, 7067];
        player.statuses.push(ActiveStatus {
            skill_id: 17008,
            status_id: 9,
            kind: StatusKind::ThunderPoison,
            remaining_turns: 3,
            ..Default::default()
        });

        let mut enemy = make_combatant(1, CombatSide::Enemy, 10, 2000, 10);
        enemy.equip_skills = vec![7018, 7039];

        let mut sim = BattleSimulation::from_combatants(
            Rc::new(gameplay),
            Rc::new(CombatCatalog::default()),
            vec![player, enemy],
            BattleConfig::default(),
        );
        let tick_events = sim.tick(0.01);
        // ESTT_BOUT (7067) healed player +100 HP at turn start (`onRoundStart`, `0x0052b616`).
        assert!(tick_events.iter().any(|e| matches!(
            e,
            CombatEvent::HpChanged {
                target: 0,
                delta: 100,
                ..
            }
        )));
        let atk_events = sim
            .submit_command(0, CombatCommand::Attack { target: 1 })
            .unwrap();
        // ESTT_ON_ATTACK (17008) dealt -150 HP to player; ESTT_HIT_TARGET_FOR_SELF (7016) healed
        // +30 HP to player; ESTT_HITTED_AND_REACT (7039) dealt -40 HP to player.
        assert!(atk_events.iter().any(|e| matches!(
            e,
            CombatEvent::HpChanged {
                target: 0,
                delta: -150,
                ..
            }
        )));
        assert!(atk_events.iter().any(|e| matches!(
            e,
            CombatEvent::HpChanged {
                target: 0,
                delta: 30,
                ..
            }
        )));
        assert!(atk_events.iter().any(|e| matches!(
            e,
            CombatEvent::HpChanged {
                target: 0,
                delta: -40,
                ..
            }
        )));
        // ESTT_HIT_TARGET (7001) dealt -50 HP to enemy; ESTT_HITTED (7018) healed +25 HP to enemy.
        assert!(atk_events.iter().any(|e| matches!(
            e,
            CombatEvent::HpChanged {
                target: 1,
                delta: -50,
                ..
            }
        )));
        assert!(atk_events.iter().any(|e| matches!(
            e,
            CombatEvent::HpChanged {
                target: 1,
                delta: 25,
                ..
            }
        )));
    }

    #[test]
    fn skill_9125_9126_and_9133_match_original_semantics() {
        use super::super::skills::*;
        let mut gameplay = GameplayCatalog::default();
        // 9125: transform only when hp/max_hp <= 0.5 into monster 2601 (in p[2])
        gameplay.skills.insert(
            7715,
            make_skill(
                ESTT_BOUT,
                9125,
                0,
                0,
                [0.0, 0.5, 2601.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            ),
        );
        // 9126: dismiss allied minions with monster_id == 2602 when bout_count == 1
        gameplay.skills.insert(
            7749,
            make_skill(
                ESTT_BOUT,
                9126,
                0,
                0,
                [1.0, 1.0, 2602.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            ),
        );
        // 9133: pick randomly across p[1..=8] (put child skill in p[2] to prove p[1] isn't the only slot)
        gameplay.skills.insert(
            7061,
            make_skill(
                ESTT_USE,
                9133,
                0,
                0,
                [1.0, 0.0, 17161.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            ),
        );
        gameplay.skills.insert(
            17161,
            make_skill(
                ESTT_USE,
                9118,
                0,
                0,
                [1.0, 0.0, 0.0, 2.0, -77.0, 0.0, 0.0, 0.0, 0.0],
            ),
        );

        let mut catalog = CombatCatalog::default();
        catalog.monsters.insert(
            2601,
            super::super::catalog::MonsterDefinition {
                id: 2601,
                name: "BossPhase2".to_string(),
                model: "B2".to_string(),
                ..Default::default()
            },
        );

        let player = make_combatant(0, CombatSide::Player, 10, 500, 10);
        let mut boss = make_combatant(1, CombatSide::Enemy, 100, 1000, 30);
        boss.monster_id = Some(2600);
        boss.hp = 800; // > 50% -> 9125 must NOT fire yet
        let mut minion = make_combatant(2, CombatSide::Enemy, 10, 200, 10);
        minion.monster_id = Some(2602);

        let mut sim = BattleSimulation::from_combatants(
            Rc::new(gameplay),
            Rc::new(catalog),
            vec![player, boss, minion],
            BattleConfig::default(),
        );
        let mut events = Vec::new();
        // 9125 should NOT transform when HP is 80% (> 50%).
        sim.apply_skill_chain(1, 7715, None, 0.0, &[1], &mut events);
        assert_eq!(sim.combatant(1).unwrap().monster_id, Some(2600));

        // Drop HP to 40% -> 9125 transforms boss to 2601.
        sim.combatant_mut(1).unwrap().hp = 400;
        sim.apply_skill_chain(1, 7715, None, 0.0, &[1], &mut events);
        assert_eq!(sim.combatant(1).unwrap().monster_id, Some(2601));
        assert_eq!(sim.combatant(1).unwrap().name, "BossPhase2");

        // 9126 kills allied minion 2602 (not boss).
        sim.apply_skill_chain(1, 7749, None, 0.0, &[1], &mut events);
        assert!(sim.combatant(1).unwrap().alive());
        assert!(!sim.combatant(2).unwrap().alive());

        // 9133 picks child skill from p[2] (17161) and deals -77 HP to player.
        sim.apply_skill_chain(1, 7061, None, 0.0, &[0], &mut events);
        assert_eq!(sim.combatant(0).unwrap().hp, 423);
    }

    #[test]
    fn bound_and_sleep_fill_atb_skip_turn_and_expire_without_softlock() {
        let gameplay = Rc::new(GameplayCatalog::default());
        let catalog = Rc::new(CombatCatalog::default());
        let mut player = make_combatant(0, CombatSide::Player, 100, 300, 50);
        player.atb_progress = 0.9;
        player
            .statuses
            .push(crate::openpal4::combat::state::ActiveStatus {
                skill_id: 1,
                status_id: 1,
                mutex_id: 0,
                kind: StatusKind::Bound,
                remaining_turns: 1,
                ..Default::default()
            });
        let mut enemy = make_combatant(1, CombatSide::Enemy, 10, 500, 10);
        enemy.atb_progress = 0.0;

        let mut sim = BattleSimulation::from_combatants(
            gameplay,
            catalog,
            vec![player, enemy],
            BattleConfig::default(),
        );

        // First tick: player fills ATB, skips action due to Bound, ticks Bound down to 0 and expires it,
        // and does NOT enter AwaitingPlayerCommand.
        let events = sim.tick(1000.0);
        assert!(
            events
                .iter()
                .any(|e| matches!(e, CombatEvent::TurnReady { actor: 0 }))
        );
        assert_eq!(sim.phase, BattlePhase::AtbRunning);
        assert!(!sim.combatant(0).unwrap().has_status(StatusKind::Bound));
        assert_eq!(sim.combatant(0).unwrap().atb_progress, 0.0);

        // Next full fill (`atb_duration_ms` at speed 100 is 5000ms): player is no longer Bound
        // and now awaits manual player input.
        sim.tick(6000.0);
        assert_eq!(sim.phase, BattlePhase::AwaitingPlayerCommand(0));
    }

    #[test]
    fn action_rail_announces_only_live_slots_after_round_start() {
        use crate::openpal4::combat::state::ActiveStatus;

        for (side, slot, hp, announced) in [
            (CombatSide::Player, 2, 6, true),
            (CombatSide::Player, 3, 6, false),
            (CombatSide::Enemy, 5, 6, true),
            (CombatSide::Enemy, 6, 6, false),
            (CombatSide::Player, 2, 5, false),
            (CombatSide::Enemy, 5, 5, false),
        ] {
            let mut first = make_combatant(0, side, 100, 100, 10);
            first.slot = slot;
            first.hp = hp;
            first.atb_progress = 1.0;
            first.statuses.push(ActiveStatus {
                kind: StatusKind::AirPoison,
                remaining_turns: 1,
                ..Default::default()
            });
            let opponent_side = match side {
                CombatSide::Player => CombatSide::Enemy,
                CombatSide::Enemy => CombatSide::Player,
            };
            let mut sim = BattleSimulation::from_combatants(
                Rc::new(GameplayCatalog::default()),
                Rc::new(CombatCatalog::default()),
                vec![first, make_combatant(1, opponent_side, 10, 100, 10)],
                BattleConfig::default(),
            );
            let events = sim.tick(1.0);
            assert!(matches!(
                &events[..3],
                [
                    CombatEvent::TurnReady { actor: 0 },
                    CombatEvent::HpChanged { target: 0, .. },
                    CombatEvent::StatusExpired { target: 0, .. }
                ]
            ));
            assert_eq!(
                events
                    .iter()
                    .position(|event| matches!(event, CombatEvent::ActionRailReady { actor: 0 })),
                announced.then_some(3)
            );
        }
    }

    #[test]
    fn quick_combat_role_sparkle_uses_the_pre_round_count() {
        for (side, quick_combat, count, announced) in [
            (CombatSide::Player, true, 49, true),
            (CombatSide::Player, true, 50, false),
            (CombatSide::Player, false, 50, true),
            (CombatSide::Enemy, true, 50, true),
        ] {
            let mut first = make_combatant(0, side, 100, 100, 10);
            first.atb_progress = 1.0;
            first.action_count = count;
            let opponent_side = match side {
                CombatSide::Player => CombatSide::Enemy,
                CombatSide::Enemy => CombatSide::Player,
            };
            let mut sim = BattleSimulation::from_combatants(
                Rc::new(GameplayCatalog::default()),
                Rc::new(CombatCatalog::default()),
                vec![first, make_combatant(1, opponent_side, 10, 100, 10)],
                BattleConfig {
                    quick_combat,
                    ..BattleConfig::default()
                },
            );
            let events = sim.tick(1.0);
            assert!(matches!(
                events.first(),
                Some(CombatEvent::TurnReady { actor: 0 })
            ));
            assert_eq!(
                events
                    .iter()
                    .any(|event| matches!(event, CombatEvent::ActionRailReady { actor: 0 })),
                announced
            );
        }
    }

    #[test]
    fn lethal_reversed_heal_expires_statuses_before_defeat_and_resets_atb() {
        use crate::openpal4::combat::state::ActiveStatus;
        use crate::openpal4::gameplay::SkillDefinition;
        let mut c = make_combatant(0, CombatSide::Player, 50, 200, 30);
        c.atb_progress = 0.85;
        c.defending = true;
        c.rage = 45;
        for (skill_id, kind, remaining_turns) in [
            (30, StatusKind::AirPoison, 3),
            (20, StatusKind::StatMod, -1),
            (10, StatusKind::StatMod, 2),
        ] {
            c.statuses.push(ActiveStatus {
                skill_id,
                kind,
                remaining_turns,
                ..Default::default()
            });
        }
        let mut gameplay = GameplayCatalog::default();
        gameplay.skills.insert(
            7200,
            SkillDefinition {
                kind: 0,
                function: 9118,
                trigger: 2,
                duration: 0,
                parameters: [1.0, 0.0, 0.0, 2.0, 300.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );
        let mut sim = BattleSimulation::from_combatants(
            Rc::new(gameplay),
            Rc::new(CombatCatalog::default()),
            vec![c, make_combatant(1, CombatSide::Player, 50, 200, 30)],
            BattleConfig::default(),
        );
        let mut events = Vec::new();
        sim.apply_skill_chain(1, 7200, None, 0.0, &[0], &mut events);
        assert!(matches!(
            events.as_slice(),
            [
                CombatEvent::HpChanged {
                    target: 0,
                    new_hp: 0,
                    ..
                },
                CombatEvent::StatusExpired {
                    target: 0,
                    skill_id: 30,
                    ..
                },
                CombatEvent::StatusExpired {
                    target: 0,
                    skill_id: 10,
                    ..
                },
                CombatEvent::StatusExpired {
                    target: 0,
                    skill_id: 20,
                    ..
                },
                CombatEvent::CombatantDefeated {
                    id: 0,
                    by: None,
                    attack_impact: None,
                },
            ]
        ));
        let c = sim.combatant_mut(0).unwrap();
        assert_eq!(c.hp, 0);
        assert_eq!(c.atb_progress, 0.0);
        assert!(!c.defending);
        assert_eq!(c.rage, 45);
        assert!(c.statuses.is_empty());

        // Even if ATB had any stale value while dead, revive resets ATB to 0.0 (`onActionTakerAlive`, `0x527da0`).
        c.atb_progress = 0.5;
        c.apply_hp_delta(100);
        assert_eq!(c.hp, 100);
        assert_eq!(c.atb_progress, 0.0);
    }

    #[test]
    fn knockout_rebuilds_equipment_passives_but_not_acquired_everlasting_statuses() {
        use crate::openpal4::combat::state::ActiveStatus;
        use crate::openpal4::gameplay::SkillDefinition;

        let mut gameplay = GameplayCatalog::default();
        gameplay.skills.insert(
            7069,
            SkillDefinition {
                kind: 0,
                function: 9100,
                trigger: super::super::skills::ESTT_EVER_LASTING,
                duration: -1,
                parameters: [1.0, 0.0, 0.0, 48.0, 0.3, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );
        let mut player = make_combatant(0, CombatSide::Player, 50, 200, 30);
        player.equip_skills.push(7069);
        player.statuses.push(ActiveStatus {
            skill_id: 7445,
            remaining_turns: -1,
            ..Default::default()
        });
        let seed = 42;
        let mut sim = BattleSimulation::from_combatants(
            Rc::new(gameplay),
            Rc::new(CombatCatalog::default()),
            vec![player, make_combatant(1, CombatSide::Player, 50, 200, 30)],
            BattleConfig {
                rng_seed: seed,
                ..Default::default()
            },
        );
        let mut events = Vec::new();
        assert!(sim.apply_damage(0, 200, None, &mut events));
        assert!(matches!(
            events.as_slice(),
            [
                CombatEvent::HpChanged { new_hp: 0, .. },
                CombatEvent::StatusExpired { skill_id: 7445, .. },
                CombatEvent::StatusExpired { skill_id: 7069, .. },
                CombatEvent::StatusApplied { skill_id: 7069, .. },
                CombatEvent::CombatantDefeated { id: 0, .. },
            ]
        ));
        sim.apply_hp_change(0, 100, None, &mut events);
        let player = sim.combatant(0).unwrap();
        assert!(player.alive());
        assert_eq!(
            player
                .statuses
                .iter()
                .map(|s| s.skill_id)
                .collect::<Vec<_>>(),
            [7069]
        );
        assert_eq!(player.phys_atk_mult(), 1.3);
        let mut expected = CombatRng::new(seed);
        expected.next_u32(); // initialization
        expected.next_u32(); // reapplication to the source
        expected.next_u32(); // secondary branch
        assert_eq!(sim.rng.next_u32(), expected.next_u32());
    }

    #[test]
    fn joint_attack_filters_partner_status_and_strict_threshold() {
        let mk_status = |kind: StatusKind| crate::openpal4::combat::state::ActiveStatus {
            skill_id: 1,
            status_id: 1,
            mutex_id: 0,
            kind,
            remaining_turns: 2,
            ..Default::default()
        };

        // Partner eligibility (`pal4_dump.exe` `0x00557a40`): Seal/Forbidden are eligible,
        // while Bound/Sleep/Mad/Disorder are excluded.
        let mut p = make_combatant(1, CombatSide::Player, 50, 200, 30);
        assert!(p.can_joint_attack_as_partner());
        for allowed in [StatusKind::Seal, StatusKind::Forbidden] {
            p.statuses.clear();
            p.statuses.push(mk_status(allowed));
            assert!(
                p.can_joint_attack_as_partner(),
                "{allowed:?} should be eligible for Joint Attack"
            );
        }
        for blocked in [
            StatusKind::Bound,
            StatusKind::Sleep,
            StatusKind::Mad,
            StatusKind::Disorder,
        ] {
            p.statuses.clear();
            p.statuses.push(mk_status(blocked));
            assert!(
                !p.can_joint_attack_as_partner(),
                "{blocked:?} must be excluded from Joint Attack"
            );
        }

        // Strict `>` ATB threshold (`0x0055796e..0x0055797f`): partner at exactly threshold (0.75)
        // must NOT trigger a Joint Attack even with 100% joint_atk_rate.
        let mut catalog = CombatCatalog::default();
        catalog.formulas.values[15] = 1.0; // joint_atk_rate = 100%
        catalog.formulas.values[16] = 0.75; // joint_atk_atb_threshold = 0.75
        let gameplay = Rc::new(GameplayCatalog::default());
        let p0 = make_combatant(0, CombatSide::Player, 50, 500, 80);
        let mut p1 = make_combatant(1, CombatSide::Player, 50, 500, 80);
        p1.atb_progress = 0.75; // exactly at threshold — must NOT trigger
        let e0 = make_combatant(2, CombatSide::Enemy, 10, 5000, 20);
        let mut sim = BattleSimulation::from_combatants(
            gameplay,
            Rc::new(catalog),
            vec![p0, p1, e0],
            BattleConfig::default(),
        );
        sim.phase = BattlePhase::AwaitingPlayerCommand(0);
        let events = sim
            .submit_command(0, CombatCommand::Attack { target: 2 })
            .unwrap();
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, CombatEvent::JointAttackTriggered { .. })),
            "Joint Attack must require partner atb_progress strictly > threshold"
        );

        // Raising partner ATB slightly above threshold (> 0.75) triggers Joint Attack.
        sim.combatant_mut(1).unwrap().atb_progress = 0.76;
        sim.phase = BattlePhase::AwaitingPlayerCommand(0);
        let events = sim
            .submit_command(0, CombatCommand::Attack { target: 2 })
            .unwrap();
        assert!(
            events.iter().any(|e| matches!(
                e,
                CombatEvent::JointAttackTriggered {
                    leader: 0,
                    partner: 1,
                    target: 2,
                    ..
                }
            )),
            "Joint Attack should trigger when partner is eligible and atb_progress > threshold"
        );
    }

    #[test]
    fn seal_and_forbidden_block_item_usage() {
        // `pal4_dump.exe` `0x0056cdc0` (Seal: blocks Magic & Item) & `0x0056cdf0` (Forbidden: blocks Stunt & Item).
        let catalog = Rc::new(CombatCatalog::default());
        let gameplay = Rc::new(GameplayCatalog::default());

        for status in [StatusKind::Seal, StatusKind::Forbidden] {
            let mut p0 = make_combatant(0, CombatSide::Player, 50, 200, 30);
            p0.statuses
                .push(crate::openpal4::combat::state::ActiveStatus {
                    skill_id: 1,
                    status_id: 1,
                    mutex_id: 0,
                    kind: status,
                    remaining_turns: 2,
                    ..Default::default()
                });
            assert!(!p0.can_use_item());
            assert_eq!(p0.can_use_magic(), status != StatusKind::Seal);
            assert_eq!(p0.can_use_stunt(), status != StatusKind::Forbidden);

            let e0 = make_combatant(1, CombatSide::Enemy, 10, 200, 20);
            let mut sim = BattleSimulation::from_combatants(
                gameplay.clone(),
                catalog.clone(),
                vec![p0, e0],
                BattleConfig::default(),
            );
            sim.phase = BattlePhase::AwaitingPlayerCommand(0);
            let res = sim.submit_command(
                0,
                CombatCommand::Item {
                    item_id: 1001,
                    target: CombatTarget::Single(0),
                },
            );
            assert!(
                res.is_err(),
                "UseItem must be rejected while actor has {status:?}"
            );
        }
    }

    #[test]
    fn crit_bypasses_block_and_miss_and_fatal_hit_skips_reflect() {
        let gameplay = Rc::new(GameplayCatalog::default());
        let catalog = Rc::new(CombatCatalog::default());

        // 1. 100% crit bypasses 100% block (`fend_off = 1.0`) and 0% hit (`additional_hitting = -10.0`).
        let mut p0 = make_combatant(0, CombatSide::Player, 50, 500, 100);
        p0.stats.additional_critical = 10.0; // guaranteed crit
        p0.stats.additional_hitting = -10.0; // would always miss if hit were rolled
        let mut e0 = make_combatant(1, CombatSide::Enemy, 10, 50, 10);
        e0.stats.fend_off = 1.0; // would always block if block were rolled
        e0.stats.react[0] = 0.5; // 50% physical reflect — must NOT fire because e0 dies!
        let mut sim = BattleSimulation::from_combatants(
            gameplay.clone(),
            catalog.clone(),
            vec![p0, e0],
            BattleConfig::default(),
        );
        sim.phase = BattlePhase::AwaitingPlayerCommand(0);
        let events = sim
            .submit_command(0, CombatCommand::Attack { target: 1 })
            .unwrap();
        assert!(events.iter().any(|e| matches!(
            e,
            CombatEvent::AttackPerformed {
                hit: true,
                blocked: false,
                crit: true,
                reflect_damage: 0,
                ..
            }
        )));
        // Attacker took zero reflect damage because target died (`0x005571f8`).
        assert_eq!(sim.combatant(0).unwrap().hp, 500);
        assert_eq!(sim.combatant(1).unwrap().hp, 0);

        // 2. Non-crit against 100% block deals exactly 1 HP (`0x0055743a`).
        let mut p1 = make_combatant(0, CombatSide::Player, 50, 500, 100);
        p1.stats.additional_critical = -10.0; // never crit
        let mut e1 = make_combatant(1, CombatSide::Enemy, 10, 500, 10);
        e1.stats.fend_off = 1.0; // always block
        let mut sim2 = BattleSimulation::from_combatants(
            gameplay,
            catalog,
            vec![p1, e1],
            BattleConfig::default(),
        );
        sim2.phase = BattlePhase::AwaitingPlayerCommand(0);
        let events2 = sim2
            .submit_command(0, CombatCommand::Attack { target: 1 })
            .unwrap();
        assert!(events2.iter().any(|e| matches!(
            e,
            CombatEvent::AttackPerformed {
                hit: true,
                blocked: true,
                damage: 1,
                ..
            }
        )));
        assert_eq!(sim2.combatant(1).unwrap().hp, 499);
    }

    #[test]
    fn mad_doubles_effective_physical_and_periodic_dot_clamps_to_one_hp() {
        let mut p = make_combatant(0, CombatSide::Player, 50, 200, 100);
        assert_eq!(p.effective_physical(), 100);
        let mut deltas = std::collections::BTreeMap::new();
        deltas.insert("CA_PHYSICAL".to_string(), 20.0);
        p.statuses
            .push(crate::openpal4::combat::state::ActiveStatus {
                skill_id: 1,
                status_id: 18,
                mutex_id: 0,
                kind: StatusKind::Mad,
                remaining_turns: 2,
                stat_deltas: deltas,
                ..Default::default()
            });
        // `pal4_dump.exe` (`0x0056ce30..0x0056ce50`): Mad doubles `CA_PHYSICAL`.
        assert_eq!(p.effective_physical(), 240);
        assert_eq!(p.effective_speed(), 50);

        // `pal4_dump.exe` (`0x0056b250..0x0056b29d`): periodic DoT ticks leave actor at 1 HP.
        let mut victim = make_combatant(0, CombatSide::Player, 100, 200, 50);
        victim.hp = 15;
        victim
            .statuses
            .push(crate::openpal4::combat::state::ActiveStatus {
                skill_id: 2,
                status_id: 11,
                mutex_id: 0,
                kind: StatusKind::FirePoison,
                remaining_turns: 2,
                periodic_hp_delta: -50,
                ..Default::default()
            });
        let enemy = make_combatant(1, CombatSide::Enemy, 10, 200, 10);
        let mut sim = BattleSimulation::from_combatants(
            Rc::new(GameplayCatalog::default()),
            Rc::new(CombatCatalog::default()),
            vec![victim, enemy],
            BattleConfig::default(),
        );
        let mut events = Vec::new();
        sim.tick_actor_statuses(0, &mut events);
        let c = sim.combatant(0).unwrap();
        assert!(c.alive());
        assert_eq!(c.hp, 1);

        // Five-element poison decorators on HP/MP (`0x0056b140`, `0x0056b2a0`, `0x0056b2f0`):
        let mk_poison = |kind: StatusKind| crate::openpal4::combat::state::ActiveStatus {
            skill_id: 3,
            status_id: 7,
            mutex_id: 0,
            kind,
            remaining_turns: 2,
            ..Default::default()
        };
        let mut a = make_combatant(0, CombatSide::Player, 50, 200, 50);
        a.hp = 100;
        a.mp = 100;
        a.statuses.push(mk_poison(StatusKind::WaterPoison));
        assert_eq!(a.apply_mp_delta(-10), -13);
        a.statuses.clear();
        a.statuses.push(mk_poison(StatusKind::AirPoison));
        assert_eq!(a.apply_hp_delta(40), -40);
        assert_eq!(a.hp, 60);
        a.statuses.clear();
        a.statuses.push(mk_poison(StatusKind::EarthPoison));
        assert_eq!(a.apply_hp_delta(100), 70);
        assert_eq!(a.apply_mp_delta(10), 7);
    }

    #[test]
    fn config_combat_param_round_limit_and_no_synthetic_boss_rage() {
        use super::super::ai::{EAES_NORMAL, EATS_NORMAL};
        use super::super::catalog::{AiConfigDefinition, AiPropertyDefinition};
        use super::super::state::ActiveStatus;
        let mut hero = make_combatant(0, CombatSide::Player, 10, 500, 10);
        hero.atb_progress = 0.0;
        let mut boss = make_combatant(1, CombatSide::Enemy, 100, 1000, 20);
        boss.is_boss = true;
        boss.monster_id = Some(2601);
        boss.hp = 200; // 20% HP: must NOT gain synthetic rage from removed fake phase shifts
        boss.rage = 0;
        boss.atk_added_rage = 0;
        boss.ai_type = 1;
        boss.atb_progress = 0.99;

        let mut cfg = BattleConfig::default();
        cfg.round_limit = 2;
        cfg.round_limit_monster_id = 2601;
        cfg.round_limit_outcome = 0; // Defeat
        cfg.allow_defeat_continue = true;

        let mut catalog = CombatCatalog::default();
        catalog.ai_configs.insert(
            1,
            AiConfigDefinition {
                ai_type: 1,
                mate_dead: 1.0,
                enemy_dead: 1.0,
                ..Default::default()
            },
        );
        catalog.ai_properties.insert(
            (1, EATS_NORMAL, EAES_NORMAL),
            AiPropertyDefinition {
                ai_type: 1,
                team_state: EATS_NORMAL,
                enemy_state: EAES_NORMAL,
                normal_atk_rate: 1.0,
                for_random: 1.0,
                ..Default::default()
            },
        );
        let catalog = Rc::new(catalog);
        for bound in [false, true] {
            let mut sim = BattleSimulation::from_combatants(
                Rc::new(GameplayCatalog::default()),
                catalog.clone(),
                vec![hero.clone(), boss.clone()],
                cfg.clone(),
            );
            let first = sim.tick(500.0);
            assert_eq!(sim.combatant(1).unwrap().action_count, 1);
            assert!(
                first
                    .iter()
                    .any(|e| matches!(e, CombatEvent::AttackPerformed { attacker: 1, .. }))
            );
            assert_eq!(sim.outcome(), BattleOutcome::Ongoing);
            assert!(sim.combatant(1).unwrap().rage <= 10);

            let boss = sim.combatant_mut(1).unwrap();
            boss.atb_progress = 1.0;
            if bound {
                boss.statuses.push(ActiveStatus {
                    kind: StatusKind::Bound,
                    remaining_turns: 2,
                    ..Default::default()
                });
            }
            let mut rng = sim.rng.clone();
            let events = sim.tick(1.0);
            assert_eq!(sim.combatant(1).unwrap().action_count, 2);
            assert_eq!(sim.combatant(1).unwrap().atb_progress, 1.0);
            assert_eq!(sim.rng.next_u32(), rng.next_u32());
            assert_eq!(sim.outcome(), BattleOutcome::Defeat);
            assert!(matches!(
                events.as_slice(),
                [
                    CombatEvent::TurnReady { actor: 1 },
                    CombatEvent::ActionRailReady { actor: 1 },
                    CombatEvent::BattleEnded {
                        outcome: BattleOutcome::Defeat
                    }
                ]
            ));
        }
    }

    #[test]
    fn quick_combat_on_quick_end_finishes_remaining_monsters_when_budget_expires() {
        // Original PAL4 `cbStageDirectCenter::onQuickEnd` (`0x57aa30`): if quick-sim
        // exhausts its budget while players are alive and enemies remain standing,
        // deal `-HP` to remaining monsters so Quick Combat always terminates cleanly.
        let hero = make_combatant(0, CombatSide::Player, 50, 500, 10);
        let enemy = make_combatant(1, CombatSide::Enemy, 10, 99_999, 5);
        let mut sim = BattleSimulation::from_combatants(
            Rc::new(GameplayCatalog::default()),
            Rc::new(CombatCatalog::default()),
            vec![hero, enemy],
            BattleConfig::default(),
        );
        // Only 2 quick-sim steps: far too few to chip 99,999 HP normally.
        let events = sim.run_quick_combat(2);
        assert_eq!(sim.outcome(), BattleOutcome::Victory);
        assert_eq!(sim.combatant(1).unwrap().hp, 0);
        assert!(events.iter().any(|e| matches!(
            e,
            CombatEvent::CombatantDefeated {
                id: 1,
                by: Some(0),
                ..
            }
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            CombatEvent::BattleEnded {
                outcome: BattleOutcome::Victory
            }
        )));
    }

    #[test]
    fn automatic_rail_jumps_to_one_ready_actor_in_fixed_quanta() {
        for (frame_ms, second_speed, expected) in [(0.0, 50, 1), (1000.0, 50, 1), (0.0, 30, 0)] {
            let catalog = Rc::new(CombatCatalog::default());
            let mut first = make_combatant(0, CombatSide::Player, 30, 500, 20);
            let mut second = make_combatant(1, CombatSide::Enemy, second_speed, 500, 20);
            for (actor, remaining) in [(&mut first, 37.0), (&mut second, 31.0)] {
                let duration = atb_duration_ms(&catalog.formulas, actor.effective_speed() as f32);
                actor.atb_progress = 1.0 - remaining / duration;
            }
            let mut slower = make_combatant(2, CombatSide::Enemy, 20, 500, 20);
            slower.atb_progress = 0.0;
            let duration = atb_duration_ms(&catalog.formulas, slower.effective_speed() as f32);
            let mut sim = BattleSimulation::from_combatants(
                Rc::new(GameplayCatalog::default()),
                catalog,
                vec![first, second, slower],
                BattleConfig {
                    automatic_entry: true,
                    ..Default::default()
                },
            );
            let events = sim.tick(frame_ms);
            let ready: Vec<_> = events
                .iter()
                .filter_map(|event| match event {
                    CombatEvent::TurnReady { actor } => Some(*actor),
                    _ => None,
                })
                .collect();
            assert_eq!(ready, [expected]);
            assert_eq!(sim.combatant(1 - expected).unwrap().atb_progress, 1.0);
            assert!((sim.combatant(2).unwrap().atb_progress - 40.0 / duration).abs() < 1e-6);
        }
    }

    #[test]
    fn automatic_attack_checks_protect_at_start_and_holds_the_rail_until_completion() {
        use super::super::ai::{EAES_NORMAL, EATS_NORMAL};
        use super::super::catalog::{AiConfigDefinition, AiPropertyDefinition};

        let mut hero = make_combatant(0, CombatSide::Player, 30, 500, 20);
        hero.hp = 50;
        let mut guard = make_combatant(1, CombatSide::Player, 30, 500, 20);
        guard.atb_progress = 0.25;
        let mut enemy = make_combatant(2, CombatSide::Enemy, 50, 500, 200);
        enemy.ai_type = 1;
        enemy.atb_progress = 1.0;
        let mut catalog = CombatCatalog::default();
        catalog.ai_configs.insert(
            1,
            AiConfigDefinition {
                ai_type: 1,
                mate_dead: 1.0,
                enemy_dead: 1.0,
                ..Default::default()
            },
        );
        catalog.ai_properties.insert(
            (1, EATS_NORMAL, EAES_NORMAL),
            AiPropertyDefinition {
                normal_atk_rate: 1.0,
                for_the_dangerous: 1.0,
                ..Default::default()
            },
        );
        let mut sim = BattleSimulation::from_combatants(
            Rc::new(GameplayCatalog::default()),
            Rc::new(catalog),
            vec![hero, guard, enemy],
            BattleConfig {
                automatic_entry: true,
                favor: [10000; 4],
                ..Default::default()
            },
        );
        let events = sim.tick(0.0);
        assert!(
            events
                .iter()
                .any(|e| matches!(e, CombatEvent::TurnReady { actor: 2 }))
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, CombatEvent::AttackPerformed { .. }))
        );
        assert!(sim.has_pending_action());
        assert_eq!(sim.combatant(2).unwrap().atb_progress, 0.0);
        let guard_progress = sim.combatant(1).unwrap().atb_progress;
        assert!(guard_progress > 0.25);
        assert_eq!(sim.combatant(1).unwrap().hp, 500);

        sim.config.favor = [0; 4];
        let events = sim.tick(0.0);
        assert!(events.iter().any(|e| matches!(
            e,
            CombatEvent::AttackPerformed {
                attacker: 1,
                target: 0,
                protected_by: Some(1),
                blocked: true,
                damage: 1,
                ..
            }
        )));
        assert_eq!(sim.combatant(0).unwrap().hp, 49);
        assert_eq!(sim.combatant(1).unwrap().hp, 500);
        sim.combatant_mut(0).unwrap().atb_progress = 1.0;
        assert_eq!(sim.combatant(2).unwrap().atb_progress, 0.0);
        assert!(sim.tick(0.0).is_empty());
        assert_eq!(sim.combatant(2).unwrap().atb_progress, 0.0);
        assert_eq!(sim.combatant(1).unwrap().atb_progress, guard_progress);
        let events = sim.tick(0.0);
        assert!(
            events
                .iter()
                .any(|e| matches!(e, CombatEvent::TurnReady { actor: 0 }))
        );
        assert!(sim.combatant(2).unwrap().atb_progress < 0.1);
        assert_eq!(sim.combatant(1).unwrap().hp, 500);
    }

    #[test]
    fn automatic_group_protector_blocks_against_the_original_targets_team() {
        use super::super::state::ActiveStatus;

        let mut hero = make_combatant(0, CombatSide::Player, 30, 500, 20);
        hero.hp = 50;
        let mut guard = make_combatant(1, CombatSide::Player, 30, 500, 20);
        guard.physical_atk_target = 1;
        // Only the group attacker qualifies to protect the wounded role.
        let mut ally = make_combatant(2, CombatSide::Player, 30, 500, 20);
        ally.statuses.push(ActiveStatus {
            kind: StatusKind::Sleep,
            remaining_turns: 3,
            ..Default::default()
        });
        let enemy = make_combatant(3, CombatSide::Enemy, 50, 500, 200);
        let mut sim = BattleSimulation::from_combatants(
            Rc::new(GameplayCatalog::default()),
            Rc::new(CombatCatalog::default()),
            vec![hero, guard, ally, enemy],
            BattleConfig {
                automatic_entry: true,
                favor: [10000; 4],
                ..Default::default()
            },
        );
        sim.execute_command(3, CombatCommand::Attack { target: 0 })
            .unwrap();
        let events = sim.tick(16.0);
        let targets: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                CombatEvent::AttackPerformed {
                    attacker: 1,
                    target,
                    blocked: true,
                    ..
                } => Some(*target),
                _ => None,
            })
            .collect();
        assert_eq!(targets, [0, 2]);
        assert_eq!(sim.combatant(0).unwrap().hp, 49);
        assert_eq!(sim.combatant(1).unwrap().hp, 500);
        assert_eq!(sim.combatant(2).unwrap().hp, 499);
        assert_eq!(sim.combatant(3).unwrap().hp, 500);
    }

    #[test]
    fn automatic_combo_repeats_on_separate_scans_without_joint_or_counter() {
        let make_battle = |aoe, automatic_entry| {
            let mut catalog = CombatCatalog::default();
            catalog.formulas.values[15] = 1.0;
            catalog.formulas.values[16] = 0.75;
            let mut hero = make_combatant(0, CombatSide::Player, 50, 5000, 20);
            hero.physical_atk_target = aoe;
            hero.stats.additional_hitting = 10.0;
            let mut partner = make_combatant(1, CombatSide::Player, 40, 5000, 20);
            partner.atb_progress = 0.9;
            let mut enemy = make_combatant(2, CombatSide::Enemy, 20, 5000, 20);
            enemy.stats.counterpunch_rate = 1.0;
            enemy.stats.fend_off = -10.0;
            BattleSimulation::from_combatants(
                Rc::new(GameplayCatalog::default()),
                Rc::new(catalog),
                vec![hero, partner, enemy],
                BattleConfig {
                    automatic_entry,
                    ..Default::default()
                },
            )
        };
        let attack = CombatCommand::Attack { target: 2 };
        for aoe in [0, 1] {
            let mut ordinary = make_battle(aoe, false);
            let events = ordinary.execute_command(0, attack.clone()).unwrap();
            assert!(
                events
                    .iter()
                    .any(|e| matches!(e, CombatEvent::JointAttackTriggered { .. }))
            );
            assert!(
                events
                    .iter()
                    .any(|e| matches!(e, CombatEvent::CounterAttack { .. }))
            );

            let mut automatic = make_battle(aoe, true);
            automatic.combatant_mut(0).unwrap().pending_extra_attacks = 2;
            assert!(
                automatic
                    .execute_command(0, attack.clone())
                    .unwrap()
                    .is_empty()
            );
            for remaining in [2, 1, 0] {
                let events = automatic.tick(0.0);
                assert_eq!(
                    events
                        .iter()
                        .filter(|e| matches!(e, CombatEvent::AttackPerformed { .. }))
                        .count(),
                    1
                );
                assert!(!events.iter().any(|e| matches!(
                    e,
                    CombatEvent::JointAttackTriggered { .. } | CombatEvent::CounterAttack { .. }
                )));
                assert_eq!(
                    automatic.combatant(0).unwrap().pending_extra_attacks,
                    remaining
                );
                if remaining > 0 {
                    assert!(automatic.tick(0.0).is_empty()); // Strike retires.
                    assert!(automatic.tick(0.0).is_empty()); // Continuation starts the repeat.
                }
            }
        }
    }

    #[test]
    fn automatic_direct_knockout_publishes_hp_before_death_and_reserve_entry() {
        for with_reserve in [false, true] {
            let mut sim = automatic_knockout_fixture(with_reserve);
            let impact = sim.tick(16.0);
            assert!(impact.iter().any(|e| matches!(
                e,
                CombatEvent::HpChanged {
                    target: 1,
                    new_hp: 0,
                    ..
                }
            )));
            assert!(
                !impact
                    .iter()
                    .any(|e| matches!(e, CombatEvent::CombatantDefeated { .. }))
            );
            assert_eq!(sim.outcome(), BattleOutcome::Ongoing);
            assert!(sim.tick(16.0).is_empty()); // Fire event starts.
            assert!(sim.tick(16.0).is_empty()); // Fire event retires.
            assert!(sim.tick(0.0).is_empty()); // Its successor requires positive elapsed time.
            assert_eq!(sim.outcome(), BattleOutcome::Ongoing);
            assert!(sim.combatant(1).is_some());

            let death = sim.tick(16.0);
            assert!(matches!(
                death.first(),
                Some(CombatEvent::CombatantDefeated {
                    id: 1,
                    by: Some(0),
                    ..
                })
            ));
            if with_reserve {
                assert!(
                    death.iter().any(|e| matches!(
                        e,
                        CombatEvent::ReserveEnemyEntered { replaced_id: 1, .. }
                    ))
                );
                assert_eq!(sim.outcome(), BattleOutcome::Ongoing);
            } else {
                assert!(matches!(
                    death.last(),
                    Some(CombatEvent::BattleEnded {
                        outcome: BattleOutcome::Victory
                    })
                ));
            }
        }
    }

    #[test]
    fn automatic_single_target_combo_does_not_redirect_to_a_reserve() {
        let mut sim = automatic_knockout_fixture(true);
        sim.combatant_mut(0).unwrap().pending_extra_attacks = 1;
        sim.tick(16.0); // Lethal strike.
        sim.tick(16.0);
        sim.tick(16.0);
        let death = sim.tick(16.0);
        let (reserve, hp) = death
            .iter()
            .find_map(|event| match event {
                CombatEvent::ReserveEnemyEntered { spawned_id, .. } => {
                    Some((*spawned_id, sim.combatant(*spawned_id).unwrap().hp))
                }
                _ => None,
            })
            .expect("the original target's knockout should promote its reserve");
        assert!(sim.has_pending_action());
        assert_eq!(sim.combatant(0).unwrap().pending_extra_attacks, 0);

        assert!(sim.tick(16.0).is_empty()); // The repeat still owns the original recipient.
        assert!(sim.has_pending_action());
        assert_eq!(sim.combatant(reserve).unwrap().hp, hp);
    }

    #[test]
    fn automatic_round_start_knockout_never_admits_the_dying_actors_command() {
        use super::super::skills::ESTT_BOUT;
        use super::super::state::ActiveStatus;

        let mut gameplay = GameplayCatalog::default();
        gameplay.skills.insert(
            7067,
            make_skill(
                ESTT_BOUT,
                9118,
                0,
                0,
                [1.0, 0.0, 0.0, 2.0, -50.0, 0.0, 0.0, 0.0, 0.0],
            ),
        );
        let gameplay = Rc::new(gameplay);
        for air_poison in [false, true] {
            let mut hero = make_combatant(0, CombatSide::Player, 50, 100, 1000);
            hero.hp = 5;
            hero.atb_progress = 1.0;
            if air_poison {
                hero.statuses.push(ActiveStatus {
                    kind: StatusKind::AirPoison,
                    remaining_turns: 2,
                    ..Default::default()
                });
            } else {
                hero.equip_skills.push(7067);
            }
            let enemy = make_combatant(1, CombatSide::Enemy, 50, 500, 20);
            let mut sim = BattleSimulation::from_combatants(
                gameplay.clone(),
                Rc::new(CombatCatalog::default()),
                vec![hero, enemy],
                BattleConfig {
                    automatic_entry: true,
                    ..Default::default()
                },
            );
            let ready = sim.tick(16.0);
            assert!(ready.iter().any(|e| matches!(
                e,
                CombatEvent::HpChanged {
                    target: 0,
                    new_hp: 0,
                    ..
                }
            )));
            assert!(!ready.iter().any(|e| matches!(
                e,
                CombatEvent::ActionRailReady { actor: 0 }
                    | CombatEvent::AttackPerformed { .. }
                    | CombatEvent::CombatantDefeated { .. }
            )));
            assert_eq!(sim.outcome(), BattleOutcome::Ongoing);
            for dt in [16.0, 16.0, 0.0] {
                assert!(sim.tick(dt).is_empty());
            }
            let death = sim.tick(16.0);
            assert!(
                death
                    .iter()
                    .any(|e| matches!(e, CombatEvent::CombatantDefeated { id: 0, .. }))
            );
            assert!(matches!(
                death.last(),
                Some(CombatEvent::BattleEnded {
                    outcome: BattleOutcome::Defeat
                })
            ));
        }
    }

    #[test]
    fn automatic_reflected_knockout_starts_after_the_attack_retires() {
        let mut sim = automatic_knockout_fixture(false);
        let hero = sim.combatant_mut(0).unwrap();
        hero.hp = 1;
        hero.physical_atk_range = 0;
        hero.pending_extra_attacks = 2;
        let enemy = sim.combatant_mut(1).unwrap();
        enemy.hp = 100_000;
        enemy.stats.max_hp = enemy.hp;
        enemy.stats.react[0] = 1.0;

        let impact = sim.tick(16.0);
        assert!(impact.iter().any(|e| matches!(
            e,
            CombatEvent::HpChanged {
                target: 0,
                new_hp: 0,
                attack_impact: Some(PhysicalImpact::Reflected),
                ..
            }
        )));
        assert!(
            !impact
                .iter()
                .any(|e| matches!(e, CombatEvent::CombatantDefeated { .. }))
        );
        for _ in 0..4 {
            assert!(sim.tick(16.0).is_empty());
            assert_eq!(sim.outcome(), BattleOutcome::Ongoing);
        }
        let death = sim.tick(16.0);
        assert!(matches!(
            death.as_slice(),
            [
                CombatEvent::CombatantDefeated {
                    id: 0,
                    by: Some(1),
                    attack_impact: Some(PhysicalImpact::Reflected),
                },
                CombatEvent::BattleEnded {
                    outcome: BattleOutcome::Defeat
                },
            ]
        ));
    }

    #[test]
    fn automatic_strike_skips_the_ordinary_on_attack_trigger_task() {
        use super::super::skills::ESTT_ON_ATTACK;

        for automatic_entry in [false, true] {
            let mut sim = automatic_knockout_fixture(false);
            sim.config.automatic_entry = automatic_entry;
            sim.pending_automatic_attack = None;
            let mut gameplay = GameplayCatalog::default();
            gameplay.skills.insert(
                17008,
                make_skill(
                    ESTT_ON_ATTACK,
                    9118,
                    0,
                    0,
                    [1.0, 0.0, 0.0, 2.0, -50.0, 0.0, 0.0, 0.0, 0.0],
                ),
            );
            sim.gameplay = Rc::new(gameplay);
            let hero = sim.combatant_mut(0).unwrap();
            hero.hp = 1;
            hero.equip_skills.push(17008);
            let mut events = sim
                .execute_command(0, CombatCommand::Attack { target: 1 })
                .unwrap();
            if automatic_entry {
                events = sim.tick(16.0);
            }
            assert_eq!(sim.combatant(0).unwrap().hp, i32::from(automatic_entry));
            assert_eq!(
                events
                    .iter()
                    .any(|e| matches!(e, CombatEvent::AttackPerformed { attacker: 0, .. })),
                automatic_entry
            );
        }
    }

    #[test]
    fn automatic_hit_trigger_knockouts_wait_for_their_own_death_actions() {
        use super::super::skills::{
            ESTT_HIT_TARGET, ESTT_HIT_TARGET_FOR_SELF, ESTT_HITTED, ESTT_HITTED_AND_REACT,
        };

        for (lethal_strike, triggers, deaths) in [
            (false, vec![(ESTT_HIT_TARGET, 0)], vec![(3, 1)]),
            (false, vec![(ESTT_HITTED_AND_REACT, 1)], vec![(5, 0)]),
            (
                false,
                vec![(ESTT_HIT_TARGET_FOR_SELF, 0), (ESTT_HITTED, 1)],
                vec![(3, 1), (5, 0)],
            ),
            (true, vec![(ESTT_HITTED_AND_REACT, 1)], vec![(3, 1), (5, 0)]),
        ] {
            let mut sim = automatic_knockout_fixture(false);
            let mut gameplay = GameplayCatalog::default();
            for (trigger, owner) in triggers {
                let skill_id = 7001 + trigger;
                gameplay.skills.insert(
                    skill_id,
                    make_skill(
                        trigger,
                        9118,
                        0,
                        0,
                        [1.0, 0.0, 0.0, 2.0, -200_000.0, 0.0, 0.0, 0.0, 0.0],
                    ),
                );
                sim.combatant_mut(owner)
                    .unwrap()
                    .equip_skills
                    .push(skill_id);
            }
            sim.gameplay = Rc::new(gameplay);
            if !lethal_strike {
                let enemy = sim.combatant_mut(1).unwrap();
                enemy.hp = 100_000;
                enemy.stats.max_hp = enemy.hp;
            }

            let strike = sim.tick(16.0);
            for &(_, victim) in &deaths {
                let impact = (lethal_strike && victim == 1).then_some(PhysicalImpact::Direct);
                assert!(strike.iter().any(|e| matches!(
                    e,
                    CombatEvent::HpChanged { target, new_hp: 0, attack_impact, .. }
                        if *target == victim && *attack_impact == impact
                )));
            }
            assert!(
                !strike
                    .iter()
                    .any(|e| matches!(e, CombatEvent::CombatantDefeated { .. }))
            );
            let last_scan = deaths.last().unwrap().0;
            for scan in 1..=last_scan {
                assert_eq!(sim.outcome(), BattleOutcome::Ongoing);
                let events = sim.tick(16.0);
                let defeated: Vec<_> = events
                    .iter()
                    .filter_map(|e| match e {
                        CombatEvent::CombatantDefeated {
                            id, attack_impact, ..
                        } => {
                            assert_eq!(
                                *attack_impact,
                                (lethal_strike && *id == 1).then_some(PhysicalImpact::Direct)
                            );
                            Some((scan, *id))
                        }
                        _ => None,
                    })
                    .collect();
                let expected: Vec<_> = deaths.iter().copied().filter(|d| d.0 == scan).collect();
                assert_eq!(defeated, expected);
            }
        }
    }

    #[test]
    fn automatic_group_strike_keeps_recipient_side_after_its_anchor_leaves() {
        let mut sim = automatic_knockout_fixture(false);
        sim.pending_automatic_attack = None;
        sim.combatant_mut(0).unwrap().physical_atk_target = 1;
        let anchor = make_combatant(2, CombatSide::Player, 20, 500, 20);
        let ally = make_combatant(3, CombatSide::Player, 20, 500, 20);
        sim.combatants.extend([anchor, ally]);
        sim.execute_command(0, CombatCommand::Attack { target: 2 })
            .unwrap();
        sim.combatants.retain(|c| c.id != 2);

        let events = sim.tick(16.0);
        assert!(
            events
                .iter()
                .any(|e| matches!(e, CombatEvent::AttackPerformed { target: 3, .. }))
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, CombatEvent::AttackPerformed { target: 1 | 2, .. }))
        );
    }

    #[test]
    fn automatic_group_strike_finishes_its_target_scan_after_lethal_reflection() {
        let mut sim = automatic_knockout_fixture(false);
        let hero = sim.combatant_mut(0).unwrap();
        hero.hp = 1;
        hero.physical_atk_range = 0;
        hero.physical_atk_target = 1;
        let first = sim.combatant_mut(1).unwrap();
        first.hp = 100_000;
        first.stats.max_hp = first.hp;
        first.stats.react[0] = 1.0;
        let mut second = first.clone();
        second.id = 2;
        second.slot = 1;
        second.stats.react[0] = 0.0;
        sim.combatants.push(second);
        sim.pending_automatic_attack = Some(AutomaticAttack::Strike {
            turn_actor: 0,
            turn_side: CombatSide::Player,
            actor: 0,
            target: AutomaticAttackTarget {
                id: 1,
                side: CombatSide::Enemy,
            },
            protected_by: None,
        });

        let events = sim.tick(16.0);
        let targets: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                CombatEvent::AttackPerformed {
                    target, hit: true, ..
                } => Some(*target),
                _ => None,
            })
            .collect();
        assert_eq!(targets, [1, 2]);
        assert_eq!(sim.combatant(0).unwrap().hp, 0);
        assert_eq!(sim.outcome(), BattleOutcome::Ongoing);
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, CombatEvent::CombatantDefeated { .. }))
        );
    }

    #[test]
    fn automatic_group_strike_publishes_each_knockout_before_its_reserve_handoff() {
        let mut sim = automatic_knockout_fixture(true);
        sim.pending_automatic_attack = Some(AutomaticAttack::Strike {
            turn_actor: 0,
            turn_side: CombatSide::Player,
            actor: 0,
            target: AutomaticAttackTarget {
                id: 1,
                side: CombatSide::Enemy,
            },
            protected_by: None,
        });
        sim.combatant_mut(0).unwrap().physical_atk_target = 1;
        let mut vip = sim.combatant(1).unwrap().clone();
        vip.id = 2;
        vip.slot = 1;
        vip.monster_id = Some(2008);
        sim.combatants.push(vip);
        sim.next_combatant_id = 3;
        sim.config.vip_monster_id = Some(2008);

        sim.tick(16.0);
        assert_eq!(sim.combatant(1).unwrap().hp, 0);
        assert_eq!(sim.combatant(2).unwrap().hp, 0);
        sim.tick(16.0);
        sim.tick(16.0);
        let events = sim.tick(16.0);
        assert!(matches!(
            events.as_slice(),
            [
                CombatEvent::CombatantDefeated { id: 1, .. },
                CombatEvent::ReserveEnemyEntered { replaced_id: 1, .. },
                CombatEvent::CombatantDefeated { id: 2, .. },
                CombatEvent::BattleEnded {
                    outcome: BattleOutcome::Victory
                },
            ]
        ));
    }

    #[test]
    fn automatic_timeout_interrupts_the_delayed_death_action() {
        for (seed, expected) in [(1, BattleOutcome::Fled), (2, BattleOutcome::Victory)] {
            let mut sim = automatic_knockout_fixture(false);
            sim.tick(16.0);
            assert_eq!(sim.outcome(), BattleOutcome::Ongoing);
            sim.rng = CombatRng::new(seed);
            let events = sim.automatic_entry_timeout();
            assert_eq!(sim.outcome(), expected);
            assert_eq!(
                events
                    .iter()
                    .filter(|e| matches!(e, CombatEvent::CombatantDefeated { id: 1, .. }))
                    .count(),
                usize::from(expected == BattleOutcome::Victory)
            );
            assert!(sim.tick(16.0).is_empty());
        }
    }

    #[test]
    fn automatic_quick_end_wins_even_with_a_pending_player_knockout() {
        let mut sim = automatic_knockout_fixture(false);
        sim.combatant_mut(0).unwrap().side = CombatSide::Enemy;
        sim.combatant_mut(1).unwrap().side = CombatSide::Player;
        sim.tick(16.0);
        assert_eq!(sim.combatant(1).unwrap().hp, 0);
        assert_eq!(sim.outcome(), BattleOutcome::Ongoing);

        sim.rng = CombatRng::new(2);
        let events = sim.automatic_entry_timeout();
        assert_eq!(sim.outcome(), BattleOutcome::Victory);
        assert!(events.iter().any(|e| matches!(
            e,
            CombatEvent::CombatantDefeated {
                id: 0,
                by: Some(0),
                ..
            }
        )));
        assert!(sim.killer_actors.is_empty());
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, CombatEvent::CombatantDefeated { id: 1, .. }))
        );
    }

    #[test]
    fn automatic_quick_end_keeps_prior_role_kill_credit() {
        let mut sim = automatic_knockout_fixture(true);
        sim.tick(16.0);
        sim.tick(16.0);
        sim.tick(16.0);
        let events = sim.tick(16.0);
        assert_eq!(sim.outcome(), BattleOutcome::Ongoing);
        assert_eq!(sim.killer_actors, [0]);
        let reserve_id = events
            .iter()
            .find_map(|event| match event {
                CombatEvent::ReserveEnemyEntered { spawned_id, .. } => Some(*spawned_id),
                _ => None,
            })
            .unwrap();

        sim.rng = CombatRng::new(2);
        let events = sim.automatic_entry_timeout();
        assert_eq!(sim.outcome(), BattleOutcome::Victory);
        assert!(events.iter().any(|e| matches!(
            e,
            CombatEvent::CombatantDefeated { id, by: Some(source), .. }
                if *id == reserve_id && *source == reserve_id
        )));
        assert_eq!(sim.killer_actors, [0]);
    }

    fn automatic_knockout_fixture(with_reserve: bool) -> BattleSimulation {
        let mut catalog = CombatCatalog::default();
        let mut reserve = super::super::catalog::MonsterDefinition::default();
        reserve.stats.integers.insert("CA_MAX_HP".to_owned(), 500);
        catalog.monsters.insert(2007, reserve);
        let mut hero = make_combatant(0, CombatSide::Player, 50, 5000, 1000);
        hero.stats.additional_hitting = 10.0;
        let mut enemy = make_combatant(1, CombatSide::Enemy, 20, 1, 20);
        enemy.stats.fend_off = -10.0;
        let mut sim = BattleSimulation::from_combatants(
            Rc::new(GameplayCatalog::default()),
            Rc::new(catalog),
            vec![hero, enemy],
            BattleConfig {
                automatic_entry: true,
                ..Default::default()
            },
        );
        if with_reserve {
            sim.queue_test_reserve_enemy(2007);
        }
        sim.execute_command(0, CombatCommand::Attack { target: 1 })
            .unwrap();
        sim
    }

    #[test]
    fn automatic_magic_and_stunts_apply_cost_and_impact_on_the_child_scan() {
        use crate::openpal4::combat::catalog::CombatStuntMeta;
        use crate::openpal4::gameplay::{MagicDefinition, StuntDefinition};

        let mut gameplay = GameplayCatalog::default();
        gameplay.skills.insert(
            8001,
            make_skill(
                super::super::skills::ESTT_USE,
                9116,
                0,
                0,
                [1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            ),
        );
        gameplay.skills.insert(
            8002,
            make_skill(
                super::super::skills::ESTT_HITTED_AND_REACT,
                9118,
                0,
                0,
                [1.0, 0.0, 0.0, 2.0, -50.0, 0.0, 0.0, 0.0, 0.0],
            ),
        );
        gameplay.magics.insert(
            901,
            MagicDefinition {
                id: 901,
                name: String::new(),
                description: String::new(),
                prop: String::new(),
                element: 1,
                need_total_used_point: 0,
                need_point: 0,
                parent_magic: 0,
                attached_skill: 8001,
                consumed_mp: 10,
                target: 2,
                ai_cmd_type: 0,
            },
        );
        gameplay.stunts.insert(
            951,
            StuntDefinition {
                id: 951,
                name: String::new(),
                description: String::new(),
                prop: String::new(),
                level_limits: [0; 4],
                consumed_rage: 10,
                ai_cmd_type: 0,
                target: 2,
            },
        );
        let mut catalog = CombatCatalog::default();
        catalog.stunt_meta.insert(
            951,
            CombatStuntMeta {
                attached_skill: 8001,
                ..Default::default()
            },
        );
        let gameplay = Rc::new(gameplay);
        let catalog = Rc::new(catalog);
        for (command, remaining) in [
            (
                CombatCommand::Magic {
                    magic_id: 901,
                    target: CombatTarget::Single(1),
                },
                (20, 30),
            ),
            (
                CombatCommand::Stunt {
                    stunt_id: 951,
                    target: CombatTarget::Single(1),
                },
                (30, 20),
            ),
        ] {
            for (hp, side, outcome_on_caster_death) in [
                (500, CombatSide::Player, None),
                (50, CombatSide::Player, None),
                (500, CombatSide::Player, Some(BattleOutcome::Defeat)),
                (50, CombatSide::Player, Some(BattleOutcome::Defeat)),
                (50, CombatSide::Enemy, Some(BattleOutcome::Victory)),
                (50, CombatSide::Player, Some(BattleOutcome::Ongoing)),
            ] {
                let mut caster = make_combatant(0, side, 50, 500, 20);
                caster.stats.will = 100;
                caster.stats.additional_hitting = 10.0;
                caster.mp = 30;
                caster.rage = 30;
                let target_side = if side == CombatSide::Player {
                    CombatSide::Enemy
                } else {
                    CombatSide::Player
                };
                let mut target = make_combatant(1, target_side, 20, hp, 20);
                if outcome_on_caster_death.is_some() {
                    caster.hp = 50;
                    if hp == 50 {
                        target.stats.react[1..=2].fill(1.0);
                    } else {
                        target.equip_skills.push(8002);
                    }
                }
                let mut combatants = vec![caster, target];
                if outcome_on_caster_death == Some(BattleOutcome::Ongoing) {
                    combatants.push(make_combatant(2, CombatSide::Player, 50, 500, 20));
                }
                let mut sim = BattleSimulation::from_combatants(
                    gameplay.clone(),
                    catalog.clone(),
                    combatants,
                    BattleConfig {
                        automatic_entry: true,
                        ..Default::default()
                    },
                );
                sim.enable_timed_actions();
                assert!(sim.execute_command(0, command.clone()).unwrap().is_empty());
                assert!(sim.has_pending_action());
                assert_eq!(sim.combatant(1).unwrap().hp, hp);
                let caster = sim.combatant(0).unwrap();
                assert_eq!((caster.mp, caster.rage), (30, 30));

                let impact = sim.tick(0.0);
                assert!(
                    impact
                        .iter()
                        .any(|e| matches!(e, CombatEvent::CastTargetImpact { target: 1, .. }))
                );
                assert!(
                    !impact
                        .iter()
                        .any(|e| matches!(e, CombatEvent::CombatantDefeated { .. }))
                );
                let target_hp = sim.combatant(1).unwrap().hp;
                assert!(target_hp < hp);
                assert_eq!(target_hp == 0, hp == 50);
                let caster = sim.combatant(0).unwrap();
                assert_eq!((caster.mp, caster.rage), remaining);
                assert!(sim.pending_cast_caster().is_none());
                assert!(sim.tick(0.0).is_empty());
                assert!(sim.has_pending_action());
                assert_eq!(sim.outcome(), BattleOutcome::Ongoing);
                let completion = sim.tick(0.0);
                if let Some(outcome) = outcome_on_caster_death {
                    assert_eq!(sim.combatant(0).unwrap().hp, 0);
                    assert!(completion.is_empty());
                    for dt in [16.0, 16.0, 0.0] {
                        assert!(sim.tick(dt).is_empty());
                        assert_eq!(sim.outcome(), BattleOutcome::Ongoing);
                    }
                    let death = sim.tick(16.0);
                    assert!(
                        death
                            .iter()
                            .any(|e| matches!(e, CombatEvent::CombatantDefeated { id: 0, .. }))
                    );
                    assert!(
                        !death
                            .iter()
                            .any(|e| matches!(e, CombatEvent::CombatantDefeated { id: 1, .. }))
                    );
                    assert_eq!(sim.outcome(), outcome);
                    assert!(!sim.has_pending_action());
                    if outcome == BattleOutcome::Ongoing {
                        assert!(sim.is_on_field(sim.combatant(1).unwrap()));
                        assert!(sim.tick(16.0).iter().all(|e| !matches!(
                            e,
                            CombatEvent::CombatantDefeated { .. } | CombatEvent::BattleEnded { .. }
                        )));
                        assert!(!sim.has_pending_action());

                        if matches!(command, CombatCommand::Stunt { .. }) {
                            sim.rng = CombatRng::new(2);
                            assert!(sim.automatic_entry_timeout().iter().any(|e| matches!(
                                e,
                                CombatEvent::CombatantDefeated { id: 1, .. }
                            )));
                            assert_eq!(sim.outcome(), BattleOutcome::Victory);
                            continue;
                        }

                        // A new opponent gives the surviving role a valid cast anchor;
                        // its continuation also owns the old Dying actor on that team.
                        sim.combatants
                            .push(make_combatant(3, CombatSide::Enemy, 20, 500, 20));
                        let follow_up = match command {
                            CombatCommand::Magic { magic_id, .. } => CombatCommand::Magic {
                                magic_id,
                                target: CombatTarget::Single(3),
                            },
                            CombatCommand::Stunt { stunt_id, .. } => CombatCommand::Stunt {
                                stunt_id,
                                target: CombatTarget::Single(3),
                            },
                            _ => unreachable!(),
                        };
                        sim.execute_command(2, follow_up).unwrap();
                        assert!(
                            sim.tick(0.0).iter().all(|e| !matches!(
                                e,
                                CombatEvent::CombatantDefeated { id: 1, .. }
                            ))
                        );
                        assert!(sim.tick(0.0).is_empty());
                        assert!(sim.tick(0.0).iter().any(|e| matches!(
                            e,
                            CombatEvent::CombatantDefeated {
                                id: 1,
                                by: Some(2),
                                ..
                            }
                        )));
                        assert!(!sim.is_on_field(sim.combatant(1).unwrap()));
                    } else {
                        assert!(death.iter().any(|e| matches!(e, CombatEvent::BattleEnded { outcome: actual } if *actual == outcome)));
                    }
                    continue;
                }
                assert_eq!(
                    completion.iter().any(|e| matches!(
                        e,
                        CombatEvent::CombatantDefeated {
                            id: 1,
                            by: Some(0),
                            ..
                        }
                    )),
                    hp == 50
                );
                assert!(!sim.has_pending_action());
            }
        }
    }

    #[test]
    fn automatic_timeout_cancels_the_queued_strike_before_impact() {
        for (seed, outcome) in [(1, BattleOutcome::Fled), (2, BattleOutcome::Victory)] {
            let mut sim = BattleSimulation::from_combatants(
                Rc::new(GameplayCatalog::default()),
                Rc::new(CombatCatalog::default()),
                vec![
                    make_combatant(0, CombatSide::Player, 30, 500, 20),
                    make_combatant(1, CombatSide::Enemy, 50, 500, 200),
                ],
                BattleConfig {
                    automatic_entry: true,
                    rng_seed: seed,
                    ..Default::default()
                },
            );
            sim.execute_command(0, CombatCommand::Attack { target: 1 })
                .unwrap();
            assert!(sim.has_pending_action());
            let mut events = sim.automatic_entry_timeout();
            events.extend(sim.tick(16.0));
            assert!(!sim.has_pending_action());
            assert_eq!(sim.outcome(), outcome);
            assert!(
                !events
                    .iter()
                    .any(|e| matches!(e, CombatEvent::AttackPerformed { .. }))
            );
        }
    }

    #[test]
    fn automatic_entry_timeout_uses_combat_rng_and_the_raw_joined_party_order() {
        use super::super::{BattleSettlement, CombatGrade};

        for (seed, expected) in [(1, BattleOutcome::Fled), (2, BattleOutcome::Victory)] {
            let mut first_role = make_combatant(10, CombatSide::Player, 50, 500, 10);
            first_role.slot = 2;
            first_role.hp = 0;
            let mut second_role = make_combatant(11, CombatSide::Player, 50, 500, 10);
            second_role.slot = 0;
            let enemy = make_combatant(12, CombatSide::Enemy, 10, 99_999, 5);
            let mut sim = BattleSimulation::from_combatants(
                Rc::new(GameplayCatalog::default()),
                Rc::new(CombatCatalog::default()),
                vec![first_role, second_role, enemy],
                BattleConfig {
                    automatic_entry: true,
                    rng_seed: seed,
                    ..Default::default()
                },
            );
            let mut expected_rng = CombatRng::new(seed);
            let events = sim.automatic_entry_timeout();
            assert_eq!(sim.outcome(), expected);
            if expected == BattleOutcome::Fled {
                assert!(expected_rng.next_u32() % 1000 >= 500);
                assert!(sim.combatant(10).unwrap().fled);
                assert!(sim.combatant(11).unwrap().alive());
                assert_eq!(sim.combatant(12).unwrap().hp, 99_999);
                assert!(matches!(events[0], CombatEvent::ActorFled { actor: 10 }));
                assert_eq!(sim.rng.next_u32(), expected_rng.next_u32());
            } else {
                assert!(expected_rng.next_u32() % 1000 < 500);
                assert_eq!(sim.combatant(12).unwrap().hp, 0);
                assert_eq!(
                    BattleSettlement::compute(&mut sim).grade,
                    CombatGrade::Fourth
                );
            }
            assert!(!sim.config.quick_combat);
            assert!(!sim.config.auto_fight);
        }
    }

    #[test]
    fn mad_overrides_ai_and_includes_allies_for_players_and_enemies() {
        // Original PAL4 (`0x56ce20` Mad -> aiType 0x62, `0x56104c..0x5611ef`):
        // Mad overrides AI for BOTH players and enemies to normal-attack any alive
        // combatant except self (teammates + enemies).
        let mk_mad = || crate::openpal4::combat::state::ActiveStatus {
            skill_id: 1,
            status_id: 18,
            mutex_id: 0,
            kind: StatusKind::Mad,
            remaining_turns: 40,
            ..Default::default()
        };
        use super::super::ai::{AI_TYPE_MAD, EAES_NORMAL, EATS_NORMAL};
        use super::super::catalog::{AiConfigDefinition, AiPropertyDefinition};
        let mut catalog = CombatCatalog::default();
        catalog.ai_configs.insert(
            AI_TYPE_MAD,
            AiConfigDefinition {
                ai_type: AI_TYPE_MAD,
                mate_dead: 1.0,
                enemy_dead: 1.0,
                ..Default::default()
            },
        );
        catalog.ai_properties.insert(
            (AI_TYPE_MAD, EATS_NORMAL, EAES_NORMAL),
            AiPropertyDefinition {
                ai_type: AI_TYPE_MAD,
                team_state: EATS_NORMAL,
                enemy_state: EAES_NORMAL,
                normal_atk_rate: 1.0,
                for_random: 1.0,
                ..Default::default()
            },
        );
        let catalog = Rc::new(catalog);

        // Case 1: Mad enemy must NOT cast spells and can hit its own enemy ally.
        let mut p0 = make_combatant(0, CombatSide::Player, 1, 50_000, 10);
        p0.atb_progress = 0.0;
        let mut e0 = make_combatant(1, CombatSide::Enemy, 100, 50_000, 50);
        e0.atb_progress = 0.99;
        e0.statuses.push(mk_mad());
        let mut e1 = make_combatant(2, CombatSide::Enemy, 1, 50_000, 10);
        e1.atb_progress = 0.0;

        let mut sim = BattleSimulation::from_combatants(
            Rc::new(GameplayCatalog::default()),
            catalog.clone(),
            vec![p0, e0, e1],
            BattleConfig::default(),
        );
        let mut enemy_hit_ally = false;
        for _ in 0..30 {
            let events = sim.tick(5000.0);
            for ev in &events {
                if let CombatEvent::AttackPerformed {
                    attacker: 1,
                    target: 2,
                    ..
                } = ev
                {
                    enemy_hit_ally = true;
                }
                assert!(
                    !matches!(
                        ev,
                        CombatEvent::MagicCast { caster: 1, .. }
                            | CombatEvent::StuntUsed { caster: 1, .. }
                    ),
                    "Mad enemy must not cast magic/stunts"
                );
            }
            if let BattlePhase::AwaitingPlayerCommand(pid) = sim.phase {
                let _ = sim.submit_command(pid, CombatCommand::Defend);
            }
            if enemy_hit_ally {
                break;
            }
        }
        assert!(
            enemy_hit_ally,
            "Mad enemy should be able to target alive allies"
        );

        // Case 2: Mad player is auto-controlled and can hit its own player ally.
        let mut p_mad = make_combatant(0, CombatSide::Player, 100, 50_000, 50);
        p_mad.atb_progress = 0.99;
        p_mad.statuses.push(mk_mad());
        let mut p_ally = make_combatant(1, CombatSide::Player, 1, 50_000, 10);
        p_ally.atb_progress = 0.0;
        let mut e_dummy = make_combatant(2, CombatSide::Enemy, 1, 50_000, 10);
        e_dummy.atb_progress = 0.0;

        let mut sim2 = BattleSimulation::from_combatants(
            Rc::new(GameplayCatalog::default()),
            catalog,
            vec![p_mad, p_ally, e_dummy],
            BattleConfig::default(),
        );
        let mut player_hit_ally = false;
        for _ in 0..30 {
            let events = sim2.tick(5000.0);
            assert_ne!(
                sim2.phase,
                BattlePhase::AwaitingPlayerCommand(0),
                "Mad player must not await manual input"
            );
            if events.iter().any(|ev| {
                matches!(
                    ev,
                    CombatEvent::AttackPerformed {
                        attacker: 0,
                        target: 1,
                        ..
                    }
                )
            }) {
                player_hit_ally = true;
                break;
            }
            if let BattlePhase::AwaitingPlayerCommand(pid) = sim2.phase {
                let _ = sim2.submit_command(pid, CombatCommand::Defend);
            }
        }
        assert!(
            player_hit_ally,
            "Mad player should be able to target alive allies"
        );
    }

    #[test]
    fn aoe_basic_attack_and_rage_gain_match_binary() {
        // `pal4_dump.exe` `0x00556fa8`, `0x00557170`, `0x0052b9c0`, `0x00531b60`, `0x00562120`:
        // 1. Single-target player attack: player gains `CA_ADDITIONAL_RAGE` (5), monster gains 0 (`0x562120`).
        // 2. Single-target monster attack: monster gains `CA_ADDITIONAL_RAGE` (5), player gains `MA_ATK_ADDED_RAGE` (3, `0x531b60`).
        // 3. AoE basic attack (`physical_atk_range == 1`, e.g. Liu Mengli): hits all alive enemies,
        //    and scales per-hit rage gain by `ConfigCombatParam[26]` (`aoe_rage_attenuation = 0.35`).
        // 4. `Defend` sets `defending = true` without granting rage.
        let gameplay = Rc::new(GameplayCatalog::default());
        let catalog = Rc::new(CombatCatalog::default());

        // Single-target player vs monster (guaranteed hit, no crit/block).
        let mut p0 = make_combatant(0, CombatSide::Player, 50, 1000, 100);
        p0.stats.additional_hitting = 10.0;
        p0.stats.additional_critical = -10.0;
        let mut e0 = make_combatant(1, CombatSide::Enemy, 50, 1000, 100);
        e0.stats.additional_hitting = 10.0;
        e0.stats.additional_critical = -10.0;
        let mut sim = BattleSimulation::from_combatants(
            gameplay.clone(),
            catalog.clone(),
            vec![p0, e0],
            BattleConfig::default(),
        );
        sim.phase = BattlePhase::AwaitingPlayerCommand(0);
        let _ = sim
            .submit_command(0, CombatCommand::Attack { target: 1 })
            .unwrap();
        assert_eq!(sim.combatant(0).unwrap().rage, 5);
        assert_eq!(
            sim.combatant(1).unwrap().rage,
            0,
            "cbRole::vtable[+0x1ac] (0x562120) returns 0: player basic attack gives monster 0 rage"
        );

        // Single-target monster attacks player: monster gains 5, player gains MA_ATK_ADDED_RAGE (3).
        let mut events = Vec::new();
        sim.resolve_basic_attack(1, 0, &mut events).unwrap();
        assert_eq!(sim.combatant(1).unwrap().rage, 5);
        assert_eq!(sim.combatant(0).unwrap().rage, 8);

        // Defend adds 0 rage.
        sim.phase = BattlePhase::AwaitingPlayerCommand(0);
        let _ = sim.submit_command(0, CombatCommand::Defend).unwrap();
        assert!(sim.combatant(0).unwrap().defending);
        assert_eq!(sim.combatant(0).unwrap().rage, 8);

        // AoE player (`physical_atk_range == 1`, e.g. Liu Mengli) vs 3 enemies:
        // Hits all 3 enemies, gains `(int)(5 * 0.35) = 1` rage per hit = 3 total, enemies gain 0.
        let mut mengli = make_combatant(0, CombatSide::Player, 50, 1000, 100);
        mengli.physical_atk_target = 1;
        mengli.physical_atk_range = 1;
        mengli.stats.additional_hitting = 10.0;
        mengli.stats.additional_critical = -10.0;
        let mut m1 = make_combatant(1, CombatSide::Enemy, 10, 1000, 20);
        m1.slot = 0;
        let mut m2 = make_combatant(2, CombatSide::Enemy, 10, 1000, 20);
        m2.slot = 1;
        let mut m3 = make_combatant(3, CombatSide::Enemy, 10, 1000, 20);
        m3.slot = 2;
        let mut sim_aoe = BattleSimulation::from_combatants(
            gameplay,
            catalog,
            vec![mengli, m1, m2, m3],
            BattleConfig::default(),
        );
        sim_aoe.phase = BattlePhase::AwaitingPlayerCommand(0);
        let aoe_events = sim_aoe
            .submit_command(0, CombatCommand::Attack { target: 1 })
            .unwrap();
        let hit_targets: Vec<CombatantId> = aoe_events
            .iter()
            .filter_map(|e| match e {
                CombatEvent::AttackPerformed {
                    attacker: 0,
                    target,
                    hit: true,
                    ..
                } => Some(*target),
                _ => None,
            })
            .collect();
        assert_eq!(hit_targets, vec![1, 2, 3]);
        assert_eq!(
            sim_aoe.combatant(0).unwrap().rage,
            3,
            "AoE basic attack scales rage by ConfigCombatParam[26] (0.35): 3 * floor(5 * 0.35) = 3"
        );
        assert_eq!(sim_aoe.combatant(1).unwrap().rage, 0);
        assert_eq!(sim_aoe.combatant(2).unwrap().rage, 0);
        assert_eq!(sim_aoe.combatant(3).unwrap().rage, 0);
    }

    #[test]
    fn protection_uses_defender_favor_and_unrounded_hp_ratio() {
        let mut defender = make_combatant(0, CombatSide::Player, 50, 9_999_999, 50);
        defender.hp = 4_000_000;
        let guard = make_combatant(1, CombatSide::Player, 50, 500, 50);
        let mut sim = BattleSimulation::from_combatants(
            Rc::new(GameplayCatalog::default()),
            Rc::new(CombatCatalog::default()),
            vec![defender, guard],
            BattleConfig {
                rng_seed: 1,
                favor: [1000, 0, 0, 0],
                ..Default::default()
            },
        );

        assert_eq!(sim.check_protect(CombatSide::Enemy, 0, 0), (0, None));
        sim.combatant_mut(0).unwrap().hp -= 1;
        assert_eq!(sim.check_protect(CombatSide::Enemy, 0, 0), (1, Some(1)));
        // The rejected HP state drew nothing, then the success drew a roll and a pick.
        assert_eq!(sim.rng.next_u32(), 2_180_050_607);
    }

    #[test]
    fn protect_block_ranged_reflect_and_joint_attack_bypass_match_binary() {
        let gameplay = Rc::new(GameplayCatalog::default());
        let catalog = Rc::new(CombatCatalog::default());

        // 1. Protect interception (`0x005570aa` -> `0x00557410`):
        // Unconditionally executes Block (-1 HP), skipping crit, full damage, rage,
        // physical reflect, and counterattack.
        let mut p0_low = make_combatant(0, CombatSide::Player, 30, 500, 20);
        p0_low.hp = 50; // < 20% HP -> protect eligible
        let mut p1_guard = make_combatant(1, CombatSide::Player, 30, 500, 20);
        p1_guard.hp = 500;
        p1_guard.stats.react[0] = 1.0;
        p1_guard.stats.counterpunch_rate = 100.0;
        let mut enemy = make_combatant(2, CombatSide::Enemy, 50, 500, 200);
        enemy.stats.additional_critical = 10.0;
        enemy.stats.lucky = 1000;
        enemy.physical_atk_target = 0;
        enemy.physical_atk_range = 0;

        let mut prot_cfg = BattleConfig::default();
        prot_cfg.favor = [10000; 4];
        let mut sim_prot = BattleSimulation::from_combatants(
            gameplay.clone(),
            catalog.clone(),
            vec![p0_low, p1_guard, enemy],
            prot_cfg,
        );
        // Set enemy ATB ready and execute a direct enemy basic attack on p0_low.
        let mut prot_events = Vec::new();
        sim_prot
            .resolve_basic_attack(2, 0, &mut prot_events)
            .unwrap();
        assert_eq!(
            sim_prot.combatant(0).unwrap().hp,
            50,
            "original low-HP target must be untouched when protected"
        );
        assert_eq!(
            sim_prot.combatant(1).unwrap().hp,
            499,
            "protector must take exactly 1 HP blocked damage (0x557410)"
        );
        assert_eq!(
            sim_prot.combatant(2).unwrap().hp,
            500,
            "protect-blocked hit must skip physical reflect and counterattack"
        );
        assert_eq!(
            sim_prot.combatant(1).unwrap().rage,
            0,
            "protect-blocked hit must not grant defender rage"
        );
        assert!(prot_events.iter().any(|e| matches!(
            e,
            CombatEvent::AttackPerformed {
                attacker: 2,
                target: 1,
                protected_by: Some(1),
                blocked: true,
                crit: false,
                damage: 1,
                reflect_damage: 0,
                ..
            }
        )));

        // 2. Ranged basic attack (`physical_atk_range == 1`) skips physical reflect
        // (`0x00557204` / `0x00557354`), while melee (`physical_atk_range == 0`) takes reflect.
        let mut ranged_hero = make_combatant(0, CombatSide::Player, 40, 500, 100);
        ranged_hero.physical_atk_target = 0;
        ranged_hero.physical_atk_range = 1;
        ranged_hero.stats.additional_hitting = 10.0;
        let mut reflect_mob = make_combatant(1, CombatSide::Enemy, 30, 500, 20);
        reflect_mob.stats.react[0] = 0.5;
        reflect_mob.stats.fend_off = -10.0;

        let mut sim_ranged = BattleSimulation::from_combatants(
            gameplay.clone(),
            catalog.clone(),
            vec![ranged_hero.clone(), reflect_mob.clone()],
            BattleConfig::default(),
        );
        sim_ranged.phase = BattlePhase::AwaitingPlayerCommand(0);
        let ranged_ev = sim_ranged
            .submit_command(0, CombatCommand::Attack { target: 1 })
            .unwrap();
        assert_eq!(
            sim_ranged.combatant(0).unwrap().hp,
            500,
            "ranged basic attack (physical_atk_range == 1) must not take physical reflect"
        );
        assert!(ranged_ev.iter().any(|e| matches!(
            e,
            CombatEvent::AttackPerformed {
                attacker: 0,
                target: 1,
                hit: true,
                reflect_damage: 0,
                ..
            }
        )));

        let mut melee_hero = ranged_hero;
        melee_hero.physical_atk_range = 0;
        let mut sim_melee = BattleSimulation::from_combatants(
            gameplay.clone(),
            catalog.clone(),
            vec![melee_hero, reflect_mob],
            BattleConfig::default(),
        );
        sim_melee.phase = BattlePhase::AwaitingPlayerCommand(0);
        let melee_ev = sim_melee
            .submit_command(0, CombatCommand::Attack { target: 1 })
            .unwrap();
        assert!(
            sim_melee.combatant(0).unwrap().hp < 500,
            "melee basic attack (physical_atk_range == 0) must take physical reflect"
        );
        assert!(melee_ev.iter().any(|e| matches!(
            e,
            CombatEvent::AttackPerformed {
                attacker: 0,
                target: 1,
                hit: true,
                reflect_damage,
                ..
            } if *reflect_damage > 0
        )));
        let hp_losses: Vec<_> = melee_ev
            .iter()
            .filter_map(|event| match event {
                CombatEvent::HpChanged {
                    target,
                    delta,
                    attack_impact,
                    ..
                } if *delta < 0 => Some((*target, *attack_impact)),
                _ => None,
            })
            .collect();
        assert_eq!(
            hp_losses,
            [
                (1, Some(PhysicalImpact::Direct)),
                (0, Some(PhysicalImpact::Reflected))
            ],
        );

        // 3. Joint Attack (`flag3 = 1` at `0x0054c2f8`) skips Block (`0x5570ea`),
        // skips Miss (`0x557145`), and bypasses Defend halving (`0x57c334`/`0x57c5c4`).
        let mut partner = make_combatant(0, CombatSide::Player, 40, 500, 100);
        partner.stats.additional_critical = -10.0;
        partner.stats.additional_hitting = -10.0;
        partner.stats.lucky = 0;
        let mut target_def = make_combatant(1, CombatSide::Enemy, 30, 1000, 20);
        target_def.stats.toughness = 0;
        target_def.stats.fend_off = 10.0;
        target_def.defending = true;

        let mut sim_joint = BattleSimulation::from_combatants(
            gameplay,
            catalog,
            vec![partner, target_def],
            BattleConfig::default(),
        );
        let mut joint_ev = Vec::new();
        sim_joint
            .resolve_basic_attack_inner(0, 1, 1.0, false, false, false, false, true, &mut joint_ev)
            .unwrap();
        let (hit, blocked, dmg) = joint_ev
            .iter()
            .find_map(|e| match e {
                CombatEvent::AttackPerformed {
                    attacker: 0,
                    target: 1,
                    hit,
                    blocked,
                    damage,
                    ..
                } => Some((*hit, *blocked, *damage)),
                _ => None,
            })
            .expect("joint attack must emit AttackPerformed");
        assert!(hit && !blocked, "Joint Attack must bypass Block and Miss");
        // Unhalved basic phys damage with phys=100, toughness=0 is ~95..105 (defend would halve to ~50).
        assert!(
            dmg >= 80,
            "Joint Attack must bypass Defend halving (got damage={dmg})"
        );
    }

    #[test]
    fn magic_and_stunt_hit_conceal_and_triggers_match_binary() {
        use crate::openpal4::combat::catalog::{CombatMagicMeta, CombatStuntMeta};
        use crate::openpal4::combat::skills::{
            ESTT_HITTED_AND_REACT, ESTT_HITTED_BY_FIRE, ESTT_HITTED_BY_MAGIC, ESTT_USE,
        };
        use crate::openpal4::combat::state::ActiveStatus;
        use crate::openpal4::gameplay::{MagicDefinition, StuntDefinition};

        let mut gameplay = GameplayCatalog::default();
        // Non-9116 offensive fire magic (attached_skill 8001 = 9118 -20 HP):
        // must still roll hit at action level, skip Conceal, and fire ESTT_HITTED_BY_MAGIC +
        // ESTT_HITTED_BY_FIRE + ESTT_HITTED_AND_REACT.
        gameplay.skills.insert(
            8001,
            make_skill(
                ESTT_USE,
                9118,
                0,
                0,
                [1.0, 0.0, 0.0, 2.0, -20.0, 0.0, 0.0, 0.0, 0.0],
            ),
        );
        // Trigger 0 (ESTT_HITTED_BY_MAGIC): +10 HP to target
        gameplay.skills.insert(
            8002,
            make_skill(
                ESTT_HITTED_BY_MAGIC,
                9118,
                0,
                0,
                [1.0, 0.0, 0.0, 2.0, 10.0, 0.0, 0.0, 0.0, 0.0],
            ),
        );
        // Trigger 8 (ESTT_HITTED_BY_FIRE): +5 MP to target (`stat_code == 6` is MP)
        gameplay.skills.insert(
            8003,
            make_skill(
                ESTT_HITTED_BY_FIRE,
                9118,
                0,
                0,
                [1.0, 0.0, 0.0, 6.0, 5.0, 0.0, 0.0, 0.0, 0.0],
            ),
        );
        // Trigger 12 (ESTT_HITTED_AND_REACT): -15 HP retaliation against caster
        gameplay.skills.insert(
            8004,
            make_skill(
                ESTT_HITTED_AND_REACT,
                9118,
                0,
                0,
                [1.0, 0.0, 0.0, 2.0, -15.0, 0.0, 0.0, 0.0, 0.0],
            ),
        );

        gameplay.magics.insert(
            901,
            MagicDefinition {
                id: 901,
                name: "TestFireDebuff".to_string(),
                description: String::new(),
                prop: String::new(),
                element: 1, // Fire
                need_total_used_point: 0,
                need_point: 0,
                parent_magic: 0,
                attached_skill: 8001,
                consumed_mp: 0,
                target: 4, // All Enemies (offensive)
                ai_cmd_type: 0,
            },
        );
        gameplay.magics.insert(
            902,
            MagicDefinition {
                id: 902,
                name: "TestGuaranteedMiss".to_string(),
                description: String::new(),
                prop: String::new(),
                element: 1,
                need_total_used_point: 0,
                need_point: 0,
                parent_magic: 0,
                attached_skill: 8001,
                consumed_mp: 0,
                target: 2, // Single Enemy (offensive)
                ai_cmd_type: 0,
            },
        );
        gameplay.stunts.insert(
            951,
            StuntDefinition {
                id: 951,
                name: "TestOffensiveStunt".to_string(),
                description: String::new(),
                prop: String::new(),
                level_limits: [0; 4],
                consumed_rage: 0,
                ai_cmd_type: 0,
                target: 2, // Single Enemy (offensive)
            },
        );

        let mut catalog = CombatCatalog::default();
        catalog.magic_meta.insert(
            901,
            CombatMagicMeta {
                hit_extra: 10.0, // guaranteed hit
                ..Default::default()
            },
        );
        catalog.magic_meta.insert(
            902,
            CombatMagicMeta {
                hit_extra: -10.0, // guaranteed miss
                ..Default::default()
            },
        );
        catalog.stunt_meta.insert(
            951,
            CombatStuntMeta {
                attached_skill: 8001,
                hit_extra: -10.0, // Stunt must NOT roll miss (0x55b180)
                ..Default::default()
            },
        );

        let caster = make_combatant(0, CombatSide::Player, 50, 500, 50);
        let mut target = make_combatant(1, CombatSide::Enemy, 10, 500, 20);
        target.mp = 100;
        target.stats.max_mp = 200;
        target.equip_skills = vec![8002, 8003, 8004];
        let mut concealed = make_combatant(2, CombatSide::Enemy, 10, 500, 20);
        concealed.statuses.push(ActiveStatus {
            skill_id: 1,
            status_id: 15,
            mutex_id: 0,
            kind: StatusKind::Conceal,
            remaining_turns: 2,
            ..Default::default()
        });

        let mut sim = BattleSimulation::from_combatants(
            Rc::new(gameplay),
            Rc::new(catalog),
            vec![caster, target, concealed],
            BattleConfig::default(),
        );

        // 1) Offensive non-9116 AoE magic: skips Conceal enemy 2; hits enemy 1 (-20 HP),
        //    fires ESTT_HITTED_BY_MAGIC (+10 HP), ESTT_HITTED_BY_FIRE (+5 MP), and
        //    ESTT_HITTED_AND_REACT (-15 HP on caster).
        let mut events = Vec::new();
        sim.resolve_magic(0, 901, CombatTarget::AllEnemies, &mut events)
            .unwrap();
        assert_eq!(sim.combatant(2).unwrap().hp, 500, "Conceal skips magic");
        assert_eq!(sim.combatant(1).unwrap().hp, 490, "-20 + 10 = -10 HP");
        assert_eq!(sim.combatant(1).unwrap().mp, 105, "+5 MP from fire trigger");
        assert_eq!(
            sim.combatant(0).unwrap().hp,
            485,
            "-15 HP from ESTT_HITTED_AND_REACT"
        );
        let [
            CombatEvent::MagicCast { .. },
            CombatEvent::CastTargetImpact {
                target: 1,
                event_count,
            },
            impact_events @ ..,
        ] = events.as_slice()
        else {
            panic!("expected a single impact on the exposed enemy: {events:?}");
        };
        assert_eq!(*event_count, impact_events.len());
        assert!(impact_events.iter().any(|event| matches!(
            event,
            CombatEvent::HpChanged {
                target: 0,
                delta: -15,
                ..
            }
        )));

        // 2) Guaranteed-miss magic skips attached_skill AND all triggers, emitting miss.
        events.clear();
        sim.resolve_magic(0, 902, CombatTarget::Single(1), &mut events)
            .unwrap();
        assert!(matches!(
            events.first(),
            Some(CombatEvent::MagicCast { targets, .. }) if targets == &[1]
        ));
        assert_eq!(sim.combatant(1).unwrap().hp, 490);
        assert_eq!(sim.combatant(1).unwrap().mp, 105);
        assert_eq!(sim.combatant(0).unwrap().hp, 485);
        assert!(events.iter().any(|e| matches!(
            e,
            CombatEvent::MagicMissed {
                caster: 0,
                target: 1,
            }
        )));

        // 3) Offensive stunt ignores hit_extra=-10.0 (never misses), skips Conceal,
        //    does NOT fire ESTT_HITTED_BY_MAGIC, and DOES fire ESTT_HITTED_AND_REACT.
        events.clear();
        sim.resolve_stunt(0, 951, CombatTarget::Single(2), &mut events)
            .unwrap();
        assert_eq!(sim.combatant(2).unwrap().hp, 500, "Conceal skips stunt");
        sim.resolve_stunt(0, 951, CombatTarget::Single(1), &mut events)
            .unwrap();
        assert_eq!(
            sim.combatant(1).unwrap().hp,
            470,
            "-20 HP, no magic trigger"
        );
        assert_eq!(
            sim.combatant(1).unwrap().mp,
            105,
            "no fire trigger on stunt"
        );
        assert_eq!(
            sim.combatant(0).unwrap().hp,
            470,
            "-15 HP from ESTT_HITTED_AND_REACT on offensive stunt"
        );
    }

    #[test]
    fn decorator_parity_fire_air_thunder_poisons_and_mirror_reflect() {
        use crate::openpal4::combat::catalog::{CombatMagicMeta, CombatStuntMeta};
        use crate::openpal4::combat::skills::ESTT_USE;
        use crate::openpal4::combat::state::ActiveStatus;
        use crate::openpal4::gameplay::{MagicDefinition, StuntDefinition};

        let mut gameplay = GameplayCatalog::default();
        // Skill 7312 (ThunderPoison on-hit trigger): -25 HP to self (`9118` stat_code 2 = HP).
        gameplay.skills.insert(
            7312,
            make_skill(
                ESTT_USE,
                9118,
                0,
                0,
                [1.0, 0.0, 0.0, 2.0, -25.0, 0.0, 0.0, 0.0, 0.0],
            ),
        );
        // Magic 910 (9116 elemental magic damage)
        gameplay.skills.insert(
            9100,
            make_skill(
                ESTT_USE,
                9116,
                0,
                0,
                [1.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0],
            ),
        );
        gameplay.magics.insert(
            910,
            MagicDefinition {
                id: 910,
                name: "TestFireMagic".to_string(),
                description: String::new(),
                prop: String::new(),
                element: 1,
                need_total_used_point: 0,
                need_point: 0,
                parent_magic: 0,
                attached_skill: 9100,
                consumed_mp: 0,
                target: 2,
                ai_cmd_type: 0,
            },
        );
        // Stunt 960 (9117 physical stunt damage)
        gameplay.skills.insert(
            9600,
            make_skill(
                ESTT_USE,
                9117,
                0,
                0,
                [1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            ),
        );
        gameplay.stunts.insert(
            960,
            StuntDefinition {
                id: 960,
                name: "TestPhysStunt".to_string(),
                description: String::new(),
                prop: String::new(),
                level_limits: [0; 4],
                consumed_rage: 0,
                ai_cmd_type: 0,
                target: 2,
            },
        );

        let mut catalog = CombatCatalog::default();
        catalog.magic_meta.insert(
            910,
            CombatMagicMeta {
                hit_extra: 10.0,
                ..Default::default()
            },
        );
        catalog.stunt_meta.insert(
            960,
            CombatStuntMeta {
                attached_skill: 9600,
                ..Default::default()
            },
        );

        let make = |id: CombatantId, side: CombatSide| -> Combatant {
            let mut c = make_combatant(id, side, 50, 1000, 120);
            c.stats.max_mp = 200;
            c.mp = 200;
            c.magics = vec![910];
            c.stunts = vec![960];
            c
        };

        let mut p0 = make(0, CombatSide::Player);
        p0.statuses.push(ActiveStatus {
            kind: StatusKind::FirePoison,
            remaining_turns: 3,
            ..Default::default()
        });
        p0.statuses.push(ActiveStatus {
            kind: StatusKind::AirPoison,
            remaining_turns: 3,
            ..Default::default()
        });

        let mut e1 = make(1, CombatSide::Enemy);
        e1.statuses.push(ActiveStatus {
            kind: StatusKind::ThunderPoison,
            remaining_turns: 3,
            ..Default::default()
        });

        let mut e2 = make(2, CombatSide::Enemy);
        e2.statuses.push(ActiveStatus {
            kind: StatusKind::ReflectMagic,
            remaining_turns: 3,
            ..Default::default()
        });

        let mut sim = BattleSimulation::from_combatants(
            Rc::new(gameplay),
            Rc::new(catalog),
            vec![p0, e1, e2],
            BattleConfig::default(),
        );

        let mut events = Vec::new();
        // 1) Turn-start FirePoison (-5% max_mp = -10) & AirPoison (-5% max_hp = -50).
        sim.tick_actor_statuses(0, &mut events);
        assert_eq!(
            sim.combatant(0).unwrap().mp,
            190,
            "FirePoison 5% max_mp drain"
        );
        assert_eq!(
            sim.combatant(0).unwrap().hp,
            950,
            "AirPoison 5% max_hp drain"
        );

        // Clamping to 1 when below 5% drain:
        sim.combatant_mut(0).unwrap().mp = 5;
        sim.combatant_mut(0).unwrap().hp = 20;
        sim.tick_actor_statuses(0, &mut events);
        assert_eq!(sim.combatant(0).unwrap().mp, 1, "FirePoison clamps MP to 1");
        assert_eq!(sim.combatant(0).unwrap().hp, 1, "AirPoison clamps HP to 1");

        // Restore p0 HP/MP for hit tests
        sim.combatant_mut(0).unwrap().hp = 1000;
        sim.combatant_mut(0).unwrap().mp = 200;

        // 2) ThunderPoison on e1: enemy hit (p0 -> e1) triggers 7312 (-25 HP on e1);
        //    ally hit (e2 -> e1) does NOT trigger 7312.
        let e1_before = sim.combatant(1).unwrap().hp;
        sim.trigger_thunder_poison_on_hit(2, 1, &mut events);
        assert_eq!(
            sim.combatant(1).unwrap().hp,
            e1_before,
            "ally hit skips 7312"
        );
        sim.trigger_thunder_poison_on_hit(0, 1, &mut events);
        assert_eq!(
            sim.combatant(1).unwrap().hp,
            e1_before - 25,
            "enemy hit fires ThunderPoison 7312"
        );

        // 3) Dec3_Mirror (ReflectMagic, 镜) on e2:
        //    - Basic Attack reflects damage to p0, e2 takes 0
        let p0_before = sim.combatant(0).unwrap().hp;
        let e2_before = sim.combatant(2).unwrap().hp;
        sim.resolve_basic_attack(0, 2, &mut events).unwrap();
        assert_eq!(
            sim.combatant(2).unwrap().hp,
            e2_before,
            "Mirror blocks Basic Attack"
        );
        assert!(
            sim.combatant(0).unwrap().hp < p0_before,
            "Mirror reflects Basic Attack to attacker"
        );

        //    - Stunt (9117) reflects damage to p0, e2 takes 0
        let p0_before = sim.combatant(0).unwrap().hp;
        sim.resolve_stunt(0, 960, CombatTarget::Single(2), &mut events)
            .unwrap();
        assert_eq!(
            sim.combatant(2).unwrap().hp,
            e2_before,
            "Mirror blocks Stunt"
        );
        assert!(
            sim.combatant(0).unwrap().hp < p0_before,
            "Mirror reflects Stunt to caster"
        );

        //    - Magic (9116) is NOT reflected by Mirror (hits e2 normally)
        let p0_before = sim.combatant(0).unwrap().hp;
        sim.resolve_magic(0, 910, CombatTarget::Single(2), &mut events)
            .unwrap();
        assert!(
            sim.combatant(2).unwrap().hp < e2_before,
            "Mirror does NOT reflect Magic"
        );
        assert_eq!(
            sim.combatant(0).unwrap().hp,
            p0_before,
            "Caster takes no Magic reflect from Mirror"
        );

        use super::super::state::{PAY_FOR_SPARE_KEY, StatOp, StatOpMode};

        // 4) Category 8 (EAST_47) decorators (0x56d441..0x56e050):
        //    val 1/2 -> +0.00, val 3 -> +0.05, val 4 -> +0.10, val 5 -> +0.20 on react[0] only.
        for (val, expected_bonus) in [
            (1.0, 0.0),
            (2.0, 0.0),
            (3.0, 0.05),
            (4.0, 0.10),
            (5.0, 0.20),
        ] {
            let c = sim.combatant_mut(1).unwrap();
            c.statuses.push(ActiveStatus {
                stat_ops: [
                    Some(StatOp {
                        key: PAY_FOR_SPARE_KEY,
                        amount: val,
                        mode: StatOpMode::Set,
                    }),
                    None,
                ],
                ..Default::default()
            });
            let react = c.effective_react();
            c.statuses.pop();
            assert!((react[0] - expected_bonus).abs() < 1e-6);
            assert!((react[1] - 0.0).abs() < 1e-6);
        }
    }

    #[test]
    fn sleep_wakeup_across_actions_and_item_conceal_match_binary() {
        use crate::openpal4::combat::catalog::{CombatMagicMeta, CombatStuntMeta};
        use crate::openpal4::combat::skills::ESTT_USE;
        use crate::openpal4::combat::state::ActiveStatus;
        use crate::openpal4::gameplay::{MagicDefinition, PropertyDefinition, StuntDefinition};

        let mk_sleep = || ActiveStatus {
            skill_id: 1,
            status_id: 4,
            mutex_id: 0,
            kind: StatusKind::Sleep,
            remaining_turns: 3,
            ..Default::default()
        };

        let mut gameplay = GameplayCatalog::default();
        gameplay.skills.insert(
            8101,
            make_skill(
                ESTT_USE,
                9118,
                0,
                0,
                [1.0, 0.0, 0.0, 2.0, -10.0, 0.0, 0.0, 0.0, 0.0],
            ),
        );
        gameplay.magics.insert(
            910,
            MagicDefinition {
                id: 910,
                name: "PokeMagic".to_string(),
                description: String::new(),
                prop: String::new(),
                element: 0,
                need_total_used_point: 0,
                need_point: 0,
                parent_magic: 0,
                attached_skill: 8101,
                consumed_mp: 0,
                target: 2,
                ai_cmd_type: 0,
            },
        );
        gameplay.stunts.insert(
            960,
            StuntDefinition {
                id: 960,
                name: "PokeStunt".to_string(),
                description: String::new(),
                prop: String::new(),
                level_limits: [0; 4],
                consumed_rage: 0,
                ai_cmd_type: 0,
                target: 2,
            },
        );
        gameplay.properties.insert(
            5001,
            PropertyDefinition {
                id: 5001,
                name: "BombItem".to_string(),
                description: String::new(),
                detail: String::new(),
                category: 1,
                ai_cmd_type: 1,
                target: 2,
                model: String::new(),
                texture: String::new(),
                usable_by: [true; 4],
                usable_in_menu: false,
                droppable: true,
                price: 10,
                skill_id: 8101,
            },
        );

        let mut catalog = CombatCatalog::default();
        catalog.magic_meta.insert(
            910,
            CombatMagicMeta {
                hit_extra: 10.0,
                ..Default::default()
            },
        );
        catalog.stunt_meta.insert(
            960,
            CombatStuntMeta {
                attached_skill: 8101,
                ..Default::default()
            },
        );

        let mut p1 = make_combatant(0, CombatSide::Player, 50, 500, 50);
        p1.stats.additional_hitting = 10.0;
        let mut p2 = make_combatant(1, CombatSide::Player, 50, 500, 50);
        p2.statuses.push(mk_sleep());
        let mut e1 = make_combatant(2, CombatSide::Enemy, 10, 500, 20);
        e1.statuses.push(mk_sleep());
        let mut e2 = make_combatant(3, CombatSide::Enemy, 10, 500, 20);
        e2.statuses.push(ActiveStatus {
            skill_id: 1,
            status_id: 15,
            mutex_id: 0,
            kind: StatusKind::Conceal,
            remaining_turns: 2,
            ..Default::default()
        });

        let mut sim = BattleSimulation::from_combatants(
            Rc::new(gameplay),
            Rc::new(catalog),
            vec![p1, p2, e1, e2],
            BattleConfig::default(),
        );
        let mut events = Vec::new();

        // Same-team hit (e.g. Mad ally) does NOT wake sleeping ally (`0x52bae0` `!same_team`).
        sim.resolve_basic_attack(0, 1, &mut events).unwrap();
        assert!(
            sim.combatant(1).unwrap().has_status(StatusKind::Sleep),
            "same-team hit must not wake sleeping ally"
        );

        // Cross-team Magic wakes Sleep (`0x52bb30` -> `0x52bae0`).
        sim.resolve_magic(0, 910, CombatTarget::Single(2), &mut events)
            .unwrap();
        assert!(!sim.combatant(2).unwrap().has_status(StatusKind::Sleep));

        // Cross-team Stunt wakes Sleep (`0x52bb50` -> `0x52bae0`).
        sim.combatant_mut(2).unwrap().statuses.push(mk_sleep());
        sim.resolve_stunt(0, 960, CombatTarget::Single(2), &mut events)
            .unwrap();
        assert!(!sim.combatant(2).unwrap().has_status(StatusKind::Sleep));

        // The group reaches a concealed non-anchor's item hook; skill 9118
        // independently rejects its damage. A concealed anchor blocks both.
        sim.combatant_mut(2).unwrap().statuses.push(mk_sleep());
        sim.combatant_mut(3).unwrap().statuses.push(mk_sleep());
        sim.resolve_item(0, 5001, CombatTarget::AllEnemies, &mut events)
            .unwrap();
        assert!(!sim.combatant(2).unwrap().has_status(StatusKind::Sleep));
        assert!(!sim.combatant(3).unwrap().has_status(StatusKind::Sleep));
        assert_eq!(sim.combatant(3).unwrap().hp, 500);

        let concealed = sim.combatant(3).unwrap().statuses[0].clone();
        sim.combatant_mut(3).unwrap().statuses = vec![mk_sleep()];
        sim.combatant_mut(2).unwrap().statuses.push(concealed);
        sim.resolve_item(0, 5001, CombatTarget::AllEnemies, &mut events)
            .unwrap();
        assert!(sim.combatant(3).unwrap().has_status(StatusKind::Sleep));
        assert_eq!(sim.combatant(3).unwrap().hp, 500);
        assert_eq!(sim.live_item_count(2, 5001), 0);
    }

    #[test]
    fn automatic_item_spends_on_impact_and_retires_without_an_eft_handle() {
        use crate::openpal4::{combat::state::ActiveStatus, gameplay::PropertyDefinition};

        let mut gameplay = GameplayCatalog::default();
        gameplay.skills.insert(
            8101,
            make_skill(
                super::super::skills::ESTT_USE,
                9118,
                0,
                0,
                [1.0, 0.0, 0.0, 2.0, -50.0, 0.0, 0.0, 0.0, 0.0],
            ),
        );
        gameplay.properties.insert(
            5001,
            PropertyDefinition {
                id: 5001,
                name: "Bomb".into(),
                description: String::new(),
                detail: String::new(),
                category: 1,
                ai_cmd_type: 1,
                target: 2,
                model: String::new(),
                texture: String::new(),
                usable_by: [true; 4],
                usable_in_menu: false,
                droppable: true,
                price: 10,
                skill_id: 8101,
            },
        );
        let gameplay = Rc::new(gameplay);

        for conceal in [false, true] {
            let mut enemy = make_combatant(1, CombatSide::Enemy, 20, 50, 20);
            if conceal {
                enemy.statuses.push(ActiveStatus {
                    kind: StatusKind::Conceal,
                    remaining_turns: 2,
                    ..Default::default()
                });
            }
            let mut sim = BattleSimulation::from_combatants(
                gameplay.clone(),
                Rc::new(CombatCatalog::default()),
                vec![make_combatant(0, CombatSide::Player, 50, 500, 20), enemy],
                BattleConfig {
                    automatic_entry: true,
                    ..Default::default()
                },
            );
            sim.enable_timed_actions();
            let command = CombatCommand::Item {
                item_id: 5001,
                target: CombatTarget::Single(1),
            };
            assert!(sim.execute_command(0, command).unwrap().is_empty());
            assert_eq!(sim.live_item_count(1, 5001), 1);
            assert_eq!(sim.combatant(1).unwrap().hp, 50);

            let impact = sim.tick(0.0);
            assert!(
                impact
                    .iter()
                    .any(|e| matches!(e, CombatEvent::ItemUsed { item_id: 5001, .. }))
            );
            assert!(!impact.iter().any(|e| matches!(
                e,
                CombatEvent::ItemTargetEffect { .. } | CombatEvent::CombatantDefeated { .. }
            )));
            assert_eq!(sim.live_item_count(1, 5001), 0);
            assert_eq!(sim.combatant(1).unwrap().hp, if conceal { 50 } else { 0 });
            assert!(sim.tick(0.0).is_empty());
            assert!(sim.has_pending_action());
            let completion = sim.tick(0.0);
            assert_eq!(
                completion.iter().any(|e| matches!(
                    e,
                    CombatEvent::CombatantDefeated {
                        id: 1,
                        by: Some(0),
                        ..
                    }
                )),
                !conceal
            );
            assert!(!sim.has_pending_action());
        }
    }

    #[test]
    fn group_item_anchor_is_the_caster_or_first_opposing_roster_entry() {
        let ally = make_combatant(0, CombatSide::Player, 50, 100, 20);
        let caster = make_combatant(1, CombatSide::Player, 50, 100, 20);
        let mut departed = make_combatant(2, CombatSide::Enemy, 50, 100, 20);
        departed.fled = true;
        let mut vip = make_combatant(3, CombatSide::Enemy, 50, 100, 20);
        vip.monster_id = Some(60);
        vip.hp = 0;
        let opponent = make_combatant(4, CombatSide::Enemy, 50, 100, 20);
        let sim = BattleSimulation::from_combatants(
            Rc::new(GameplayCatalog::default()),
            Rc::new(CombatCatalog::default()),
            vec![ally, caster, departed, vip, opponent],
            BattleConfig {
                vip_monster_id: Some(60),
                ..Default::default()
            },
        );
        assert_eq!(
            sim.item_action_anchor(1, CombatSide::Player, CombatTarget::AllAllies),
            Some(1)
        );
        assert_eq!(
            sim.item_action_anchor(1, CombatSide::Player, CombatTarget::AllEnemies),
            Some(3)
        );
        assert_eq!(
            sim.action_targets(1, CombatTarget::AllEnemies).next(&sim),
            Some(4)
        );
    }

    #[test]
    fn initial_atb_speed_sorting_and_sneak_ambush_match_binary() {
        let gameplay = Rc::new(GameplayCatalog::default());
        let catalog = Rc::new(CombatCatalog::default());

        // Normal: strictly ordered descending by ATB fill rate (`0x527ea0..0x5280a5`).
        let mk_group = || {
            vec![
                make_combatant(0, CombatSide::Player, 30, 500, 50), // slow player
                make_combatant(1, CombatSide::Player, 180, 500, 50), // fast player
                make_combatant(2, CombatSide::Enemy, 100, 500, 50), // mid enemy
                make_combatant(3, CombatSide::Enemy, 20, 500, 50),  // slowest enemy
            ]
        };

        let mut normal = BattleSimulation::from_combatants(
            gameplay.clone(),
            catalog.clone(),
            mk_group(),
            BattleConfig {
                advantage: EncounterAdvantage::Normal,
                rng_seed: 0x1234_5678,
                ..BattleConfig::default()
            },
        );
        normal.initialize_atb_bars();
        let a0 = normal.combatant(0).unwrap().atb_progress;
        let a1 = normal.combatant(1).unwrap().atb_progress;
        let a2 = normal.combatant(2).unwrap().atb_progress;
        let a3 = normal.combatant(3).unwrap().atb_progress;
        assert!(
            a1 >= a2 && a2 >= a0 && a0 >= a3 && a1 <= 0.90 && a3 > 0.0,
            "expected speed-ordered initial ATB (180 >= 100 >= 30 >= 20), got a1={a1} a2={a2} a0={a0} a3={a3}"
        );

        // PlayerSneak (`0x5280b6..0x528101`): all players = 1.0, enemies keep normal ATB (not 0.0).
        let mut sneak = BattleSimulation::from_combatants(
            gameplay.clone(),
            catalog.clone(),
            mk_group(),
            BattleConfig {
                advantage: EncounterAdvantage::PlayerSneak,
                rng_seed: 0x1234_5678,
                ..BattleConfig::default()
            },
        );
        sneak.initialize_atb_bars();
        assert_eq!(sneak.combatant(0).unwrap().atb_progress, 1.0);
        assert_eq!(sneak.combatant(1).unwrap().atb_progress, 1.0);
        assert_eq!(sneak.combatant(2).unwrap().atb_progress, a2);
        assert_eq!(sneak.combatant(3).unwrap().atb_progress, a3);

        // EnemyAmbush (`0x528108..0x52814b`): all enemies = 1.0, players keep normal ATB (not 0.0).
        let mut ambush = BattleSimulation::from_combatants(
            gameplay,
            catalog,
            mk_group(),
            BattleConfig {
                advantage: EncounterAdvantage::EnemyAmbush,
                rng_seed: 0x1234_5678,
                ..BattleConfig::default()
            },
        );
        ambush.initialize_atb_bars();
        assert_eq!(ambush.combatant(0).unwrap().atb_progress, a0);
        assert_eq!(ambush.combatant(1).unwrap().atb_progress, a1);
        assert_eq!(ambush.combatant(2).unwrap().atb_progress, 1.0);
        assert_eq!(ambush.combatant(3).unwrap().atb_progress, 1.0);
    }

    #[test]
    fn encounter_monster_flags_follow_entries_through_placement_and_reserve_promotion() {
        use crate::openpal4::gameplay::{MagicDefinition, SkillDefinition};

        let mut gp = GameplayCatalog::default();
        gp.skills.insert(
            17020,
            SkillDefinition {
                kind: 0,
                trigger: 1,
                attached: 0,
                duration: 3,
                mutex: 40,
                status: 5,
                function: 9100,
                parameters: [1.0, 0.0, 0.0, 40.0, 6.0, 2.0, 0.0, 0.0, 0.0],
            },
        );
        gp.skills.insert(
            9000,
            SkillDefinition {
                kind: 0,
                trigger: 1,
                attached: 0,
                duration: -1,
                mutex: 0,
                status: 0,
                function: 9100,
                parameters: [1.0, 0.0, 0.0, 39.0, 2.0, 2.0, 0.0, 0.0, 0.0],
            },
        );
        gp.magics.insert(
            900,
            MagicDefinition {
                id: 900,
                name: String::new(),
                description: String::new(),
                prop: String::new(),
                element: 0,
                need_total_used_point: 0,
                need_point: 0,
                parent_magic: 0,
                attached_skill: 9000,
                consumed_mp: 0,
                target: 0,
                ai_cmd_type: 3,
            },
        );
        let mut catalog = CombatCatalog::default();
        catalog.monsters.insert(
            2501,
            super::super::catalog::MonsterDefinition {
                id: 2501,
                magics: [900, 0, 0, 0, 0, 0],
                ..Default::default()
            },
        );
        let mut state = Pal4PersistentState::new("PAL4".to_string());
        state.player_mut(0).in_team = true;
        state.player_mut(0).hp = 500;
        let entries = [
            (3, 0),
            (3, 1),
            (0, 1),
            (1, 2),
            (4, 1),
            (5, 0),
            (6, 1),
            (6, 0),
        ]
        .map(|(preferred_slot, monster_ab_state)| EncounterMonster {
            monster_id: 2501,
            preferred_slot,
            monster_ab_state,
        });
        let mut sim = BattleSimulation::from_party_and_encounter_monsters_with_rng(
            Rc::new(gp),
            Rc::new(catalog),
            &state,
            &entries,
            BattleConfig::default(),
            CombatRng::new(1),
        )
        .unwrap();
        let enemy_in_slot = |sim: &BattleSimulation, slot| {
            sim.combatants
                .iter()
                .find(|c| c.side == CombatSide::Enemy && c.slot == slot)
                .unwrap()
                .id
        };
        for (slot, marked) in [
            (0, true),
            (1, false),
            (2, true),
            (3, false),
            (4, true),
            (5, false),
        ] {
            assert_eq!(
                sim.combatant(enemy_in_slot(&sim, slot))
                    .unwrap()
                    .has_status(StatusKind::Disorder),
                marked,
                "slot {slot}"
            );
        }
        let [marked, unmarked] = [sim.reserve_enemies[0].id, sim.reserve_enemies[1].id];
        let assert_off_field = |sim: &BattleSimulation| {
            assert!(sim.combatant(marked).is_none());
            assert!(sim.combatant(unmarked).is_none());
            let reserve = &sim.reserve_enemies[0];
            assert_eq!(reserve.atb_progress, 0.0);
            let disorder = reserve
                .statuses
                .iter()
                .find(|s| s.skill_id == 17020)
                .unwrap();
            assert_eq!(disorder.kind, StatusKind::Disorder);
            assert_eq!(disorder.remaining_turns, 3);
            assert!(!sim.reserve_enemies[1].has_status(StatusKind::Disorder));
        };
        assert_off_field(&sim);
        let active = enemy_in_slot(&sim, 2);
        let initial_atb = sim.combatant(active).unwrap().atb_progress;
        sim.tick(1.0);
        assert!(sim.combatant(active).unwrap().atb_progress > initial_atb);
        assert_off_field(&sim);

        let mut events = Vec::new();
        for _ in 0..3 {
            sim.tick_actor_statuses(active, &mut events);
        }
        assert!(
            !sim.combatant(active)
                .unwrap()
                .has_status(StatusKind::Disorder)
        );
        assert_off_field(&sim);

        for (slot, spawned_id) in [(2, marked), (4, unmarked)] {
            let replaced_id = enemy_in_slot(&sim, slot);
            sim.combatant_mut(replaced_id).unwrap().hp = 0;
            events.clear();
            assert!(sim.promote_reserve_enemy(replaced_id, &mut events));
            assert!(
                matches!(events.last(), Some(CombatEvent::ReserveEnemyEntered {
                replaced_id: replaced, spawned_id: spawned, slot: entered_slot,
            }) if (*replaced, *spawned, *entered_slot) == (replaced_id, spawned_id, slot))
            );
            assert!(!events.iter().any(|e| matches!(
                e,
                CombatEvent::StatusApplied {
                    skill_id: 17020,
                    ..
                }
            )));
            let promoted = sim.combatant(spawned_id).unwrap();
            assert_eq!(promoted.atb_progress, 0.0);
            assert_eq!(
                promoted
                    .statuses
                    .iter()
                    .map(|s| s.skill_id)
                    .collect::<Vec<_>>(),
                [9000]
            );
            for _ in 0..3 {
                sim.tick_actor_statuses(spawned_id, &mut events);
                assert!(
                    !sim.combatant(spawned_id)
                        .unwrap()
                        .has_status(StatusKind::Disorder)
                );
            }
        }
    }

    #[test]
    fn stunt_consumes_money_and_scp_items_match_binary() {
        let mut gp = GameplayCatalog::default();
        gp.stunts.insert(
            7501,
            crate::openpal4::gameplay::StuntDefinition {
                id: 7501,
                name: "乾坤一掷".to_string(),
                description: String::new(),
                prop: String::new(),
                consumed_rage: 20,
                target: 2,
                level_limits: [0; 4],
                ai_cmd_type: 0,
            },
        );
        gp.skills.insert(
            8501,
            crate::openpal4::gameplay::SkillDefinition {
                kind: 0,
                trigger: 0,
                duration: 0,
                function: 9117,
                parameters: [100.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );
        let mut catalog = CombatCatalog::default();
        catalog.stunt_meta.insert(
            7501,
            crate::openpal4::combat::catalog::CombatStuntMeta {
                id: 7501,
                attached_skill: 8501,
                consumed_items: [(3010, 2), (3011, 1), (0, 0), (0, 0), (0, 0)],
                consumed_money: 1000,
                need_prop_id: 3099,
                ..Default::default()
            },
        );

        let mut p = make_combatant(0, CombatSide::Player, 200, 500, 50);
        p.rage = 40;
        p.atb_progress = 1.0;
        let e = make_combatant(1, CombatSide::Enemy, 10, 500, 50);

        let mut sim = BattleSimulation::from_combatants(
            Rc::new(gp),
            Rc::new(catalog),
            vec![p, e],
            BattleConfig::default(),
        );
        sim.tick(10.0);
        sim.submit_command(
            0,
            CombatCommand::Stunt {
                stunt_id: 7501,
                target: CombatTarget::Single(1),
            },
        )
        .unwrap();
        assert_eq!(sim.consumed_money, 1000);
        assert_eq!(sim.consumed_items, vec![(3010, 2), (3011, 1)]);
        assert_eq!(sim.combatant(0).unwrap().rage, 20);
    }

    #[test]
    fn flee_speed_ratio_and_protect_eligibility_match_binary() {
        use crate::openpal4::combat::state::ActiveStatus;

        let gameplay = Rc::new(GameplayCatalog::default());
        let catalog = Rc::new(CombatCatalog::default());

        // 1. Flee uses actor's own speed / avg_opponent_speed (`0x568ae0..0x568bfd`):
        // Fast player (speed 400) flees with 100% chance even when paired with slow ally (speed 1),
        // while slow monster (speed 1) fails to flee against fast players (avg speed 200.5).
        let fast_p = make_combatant(0, CombatSide::Player, 400, 500, 50);
        let slow_p = make_combatant(1, CombatSide::Player, 1, 500, 50);
        let slow_e = make_combatant(2, CombatSide::Enemy, 1, 500, 50);
        let mid_e = make_combatant(3, CombatSide::Enemy, 100, 500, 50);
        let mut sim = BattleSimulation::from_combatants(
            gameplay.clone(),
            catalog.clone(),
            vec![fast_p, slow_p, slow_e, mid_e],
            BattleConfig::default(),
        );
        let mut events = Vec::new();
        // Fast player: 0.7 * (400 / 50.5) >= 1.0 -> guaranteed flee.
        sim.resolve_flee(0, &mut events);
        assert_eq!(sim.outcome(), BattleOutcome::Fled);

        // Monster flee uses monster_speed / avg_player_speed (not inverted):
        // Monster speed 1 vs avg player speed 200.5 -> ~0.35% chance, fails deterministically.
        let mut sim2 = BattleSimulation::from_combatants(
            gameplay.clone(),
            catalog.clone(),
            vec![
                make_combatant(0, CombatSide::Player, 400, 500, 50),
                make_combatant(1, CombatSide::Enemy, 1, 500, 50),
            ],
            BattleConfig::default(),
        );
        events.clear();
        sim2.resolve_flee(1, &mut events);
        assert!(!sim2.combatant(1).unwrap().fled);

        // 2. Protect (`0x538920..0x538a42`, `0x5845b0..0x584617`):
        // - Target at 35% HP (Wounded, 0.20 < ratio <= 0.40) CAN be protected.
        // - Protector at 30% HP (<= 50% HP) CAN protect (no HP > 50% restriction).
        // - Sleeping protector CANNOT protect (`mindState == 4`).
        let mut target = make_combatant(0, CombatSide::Player, 50, 1000, 50);
        target.hp = 350; // 35% -> Wounded (hp_state == 1)
        let mut low_hp_ally = make_combatant(1, CombatSide::Player, 50, 1000, 50);
        low_hp_ally.hp = 300; // 30% HP
        low_hp_ally.role_slot = Some(1);
        let mut sleeping_ally = make_combatant(2, CombatSide::Player, 50, 1000, 50);
        sleeping_ally.role_slot = Some(2);
        sleeping_ally.statuses.push(ActiveStatus {
            skill_id: 1,
            status_id: 4,
            mutex_id: 0,
            kind: StatusKind::Sleep,
            remaining_turns: 2,
            ..Default::default()
        });
        let enemy = make_combatant(3, CombatSide::Enemy, 50, 1000, 50);
        let mut cfg = BattleConfig::default();
        cfg.favor = [1000, 1000, 1000, 1000]; // 100% protect rate
        let mut sim3 = BattleSimulation::from_combatants(
            gameplay,
            catalog,
            vec![target, low_hp_ally, sleeping_ally, enemy],
            cfg,
        );
        let (eff_target, protector) = sim3.check_protect(CombatSide::Enemy, 0, 0);
        assert_eq!(
            eff_target, 1,
            "low-HP awake ally must protect Wounded target (35% HP)"
        );
        assert_eq!(protector, Some(1), "sleeping ally must not protect");

        // `findProtector` (`0x562ed1`): AoE (1) and ranged (2) basic attacks cannot be protected.
        assert_eq!(sim3.check_protect(CombatSide::Enemy, 1, 0), (0, None));
        assert_eq!(sim3.check_protect(CombatSide::Enemy, 2, 0), (0, None));
    }

    #[test]
    fn defend_resets_atb_to_half_and_joint_attack_runs_full_pipeline() {
        let gameplay = Rc::new(GameplayCatalog::default());
        let mut catalog_val = CombatCatalog::default();
        catalog_val.formulas.values[15] = 1.0; // 100% joint attack rate
        catalog_val.formulas.values[16] = 0.0; // any positive ATB qualifies
        let catalog = Rc::new(catalog_val);

        // 1. Defend resets ATB to 0.50 (`32.0 / 64.0`, `pal4_dump.exe` `0x0057a8e9..0x0057a909`).
        let mut sim = BattleSimulation::from_combatants(
            gameplay.clone(),
            catalog.clone(),
            vec![
                make_combatant(0, CombatSide::Player, 50, 1000, 50),
                make_combatant(1, CombatSide::Enemy, 50, 1000, 50),
            ],
            BattleConfig::default(),
        );
        sim.combatant_mut(0).unwrap().atb_progress = 1.0;
        sim.phase = BattlePhase::AwaitingPlayerCommand(0);
        let _ = sim.submit_command(0, CombatCommand::Defend).unwrap();
        assert!(sim.combatant(0).unwrap().defending);
        assert!(
            (sim.combatant(0).unwrap().atb_progress - 0.5).abs() < 1e-6,
            "Defend must set ATB to 0.50 (32.0 / 64.0), got {}",
            sim.combatant(0).unwrap().atb_progress
        );

        // 2. Joint Attack (`QuickAttack`, `0x005645b0..0x00564650`) executes the full
        // `cbAttackEffect` pipeline for the partner (emitting AttackPerformed, granting
        // partner rage, preserving partner ATB, and never chaining a second Joint Attack).
        let mut leader = make_combatant(0, CombatSide::Player, 50, 1000, 50);
        leader.atb_progress = 1.0;
        let mut partner = make_combatant(1, CombatSide::Player, 50, 1000, 50);
        partner.role_slot = Some(1);
        partner.atb_progress = 0.75;
        partner.rage = 0;
        partner.stats.additional_rage = 15;
        let enemy = make_combatant(2, CombatSide::Enemy, 50, 5000, 50);

        let mut sim2 = BattleSimulation::from_combatants(
            gameplay,
            catalog,
            vec![leader, partner, enemy],
            BattleConfig::default(),
        );
        sim2.phase = BattlePhase::AwaitingPlayerCommand(0);
        let events = sim2
            .submit_command(0, CombatCommand::Attack { target: 2 })
            .unwrap();

        let partner_attacked = events.iter().any(|e| {
            matches!(
                e,
                CombatEvent::AttackPerformed {
                    attacker: 1,
                    target: 2,
                    ..
                }
            )
        });
        assert!(
            partner_attacked,
            "Joint Attack partner must execute full AttackPerformed pipeline"
        );
        let joint_count = events
            .iter()
            .filter(|e| matches!(e, CombatEvent::JointAttackTriggered { .. }))
            .count();
        assert_eq!(
            joint_count, 1,
            "Joint Attack must not chain into a second Joint Attack"
        );
        assert!(
            (sim2.combatant(1).unwrap().atb_progress - 0.75).abs() < 1e-6,
            "Joint Attack must not reset partner ATB"
        );
        assert!(
            sim2.combatant(1).unwrap().rage >= 15,
            "Joint Attack partner must gain rage on hit"
        );
    }

    #[test]
    fn turn_start_expiration_clamps_mp_to_the_remaining_limit() {
        use crate::openpal4::combat::state::ActiveStatus;

        let mut player = make_combatant(0, CombatSide::Player, 100, 1000, 50);
        player.stats.max_mp = 60;
        player.mp = 80;
        player.statuses.push(ActiveStatus {
            skill_id: 1,
            stat_deltas: [("CA_MAX_MP".to_owned(), 20.0)].into(),
            ..Default::default()
        });
        let mut sim = BattleSimulation::from_combatants(
            Rc::new(GameplayCatalog::default()),
            Rc::new(CombatCatalog::default()),
            vec![player],
            BattleConfig::default(),
        );
        let mut events = Vec::new();
        sim.tick_actor_statuses(0, &mut events);
        assert_eq!(sim.combatant(0).unwrap().mp, 60);
        assert!(matches!(
            events.as_slice(),
            [CombatEvent::StatusExpired { skill_id: 1, .. }]
        ));
    }

    #[test]
    fn turn_start_status_tick_preserves_self_buff_duration_and_expires_before_command() {
        use crate::openpal4::combat::state::ActiveStatus;

        let gameplay = Rc::new(GameplayCatalog::default());
        let catalog = Rc::new(CombatCatalog::default());

        // 1. A 1-turn Seal expires at turn start (`0x0052b620`) BEFORE AwaitingPlayerCommand.
        let mut p = make_combatant(0, CombatSide::Player, 100, 1000, 50);
        p.atb_progress = 0.99;
        p.statuses.push(ActiveStatus {
            skill_id: 1,
            status_id: 2,
            mutex_id: 0,
            kind: StatusKind::Seal,
            remaining_turns: 1,
            ..Default::default()
        });
        let mut e = make_combatant(1, CombatSide::Enemy, 10, 1000, 50);
        e.atb_progress = 0.0;

        let mut sim = BattleSimulation::from_combatants(
            gameplay,
            catalog,
            vec![p, e],
            BattleConfig::default(),
        );
        let events = sim.tick(500.0);
        assert_eq!(sim.phase, BattlePhase::AwaitingPlayerCommand(0));
        assert!(
            !sim.combatant(0).unwrap().has_status(StatusKind::Seal),
            "1-turn Seal must expire at turn start before player chooses command"
        );
        assert!(
            events.iter().any(|ev| matches!(
                ev,
                CombatEvent::StatusExpired {
                    target: 0,
                    kind: StatusKind::Seal,
                    ..
                }
            )),
            "StatusExpired must fire at turn start"
        );

        // 2. Applying a 3-turn self-buff during the player's turn must NOT lose 1 turn
        // when the turn ends (duration stays 3 until the player's NEXT turn starts).
        sim.combatant_mut(0).unwrap().statuses.push(ActiveStatus {
            skill_id: 2,
            status_id: 15,
            mutex_id: 0,
            kind: StatusKind::ImmunePhysical,
            remaining_turns: 3,
            periodic_hp_delta: 50,
            ..Default::default()
        });
        let _ = sim.submit_command(0, CombatCommand::Defend).unwrap();
        let buff = sim
            .combatant(0)
            .unwrap()
            .statuses
            .iter()
            .find(|s| s.kind == StatusKind::ImmunePhysical)
            .expect("ImmunePhysical buff must still be active after turn end");
        assert_eq!(
            buff.remaining_turns, 3,
            "self-buff must keep full 3-turn duration on the turn it was applied"
        );
    }

    #[test]
    fn party_swap_allows_swapping_other_or_dead_slot_and_resets_atb() {
        let mut p0 = make_combatant(0, CombatSide::Player, 100, 1000, 50);
        p0.slot = 0;
        p0.role_slot = Some(0);
        p0.atb_progress = 1.0;

        let mut p1 = make_combatant(1, CombatSide::Player, 80, 1000, 50);
        p1.slot = 1;
        p1.role_slot = Some(1);
        p1.hp = 0; // dead active teammate
        p1.atb_progress = 0.0;

        let mut enemy = make_combatant(2, CombatSide::Enemy, 10, 2000, 10);
        enemy.slot = 0;
        enemy.atb_progress = 0.0;

        let mut sim = BattleSimulation::from_combatants(
            Rc::new(GameplayCatalog::default()),
            Rc::new(CombatCatalog::default()),
            vec![p1, p0, enemy],
            BattleConfig::default(),
        );
        sim.reserve.push(ReserveMember {
            id: 3,
            last_active_slot: None,
            action_count: 0,
            acted_count: 0,
            took_damage: false,
            role_slot: 3,
            name: "Reserve3".to_string(),
            model: String::new(),
            stats: CombatantStats {
                max_hp: 900,
                max_mp: 100,
                speed: 90,
                ..Default::default()
            },
            hp: 900,
            mp: 100,
            rage: 20,
            magics: Vec::new(),
            stunts: Vec::new(),
            equip_skills: Vec::new(),
            equipped_weapon: None,
            physical_atk_target: 0,
            physical_atk_range: 0,
        });

        let _ = sim.tick(0.01);
        assert_eq!(sim.phase, BattlePhase::AwaitingPlayerCommand(0));

        // Acting player 0 swaps out DEAD teammate 1 for reserve role 3 (`pal4_dump.exe` 0x57b930).
        let events = sim
            .submit_command(
                0,
                CombatCommand::Swap {
                    reserve_role_slot: 3,
                    out_actor: Some(1),
                },
            )
            .unwrap();

        assert!(events.iter().any(|ev| matches!(
            ev,
            CombatEvent::MemberSwapped {
                slot: 1,
                out_role: 1,
                in_role: 3
            }
        )));
        // Acting player 0's turn is consumed (ATB reset to 0.0, 0x57ba27).
        assert_eq!(sim.combatant(0).unwrap().atb_progress, 0.0);
        // Slot 1 now holds reserve role 3 with full HP and ATB 0.0 (`0x52cce0`).
        assert!(sim.combatant(1).is_none());
        let swapped = sim.combatant(3).unwrap();
        assert_eq!(swapped.role_slot, Some(3));
        assert_eq!(swapped.hp, 900);
        assert_eq!(swapped.atb_progress, 0.0);
        assert_eq!(sim.alive_ids(CombatSide::Player), [0, 3]);
        // Dead role 1 moved to reserve (hp == 0).
        assert!(sim.reserve.iter().any(|r| r.role_slot == 1 && r.hp == 0));
    }

    #[test]
    fn repeat_command_retargets_dead_target_validates_costs_and_ignores_swap() {
        use crate::openpal4::gameplay::{MagicDefinition, SkillDefinition};
        let mut gp = GameplayCatalog::default();
        gp.magics.insert(
            7001,
            MagicDefinition {
                id: 7001,
                name: "TestMagic".into(),
                description: String::new(),
                prop: String::new(),
                element: 1,
                need_total_used_point: 0,
                need_point: 0,
                parent_magic: 0,
                attached_skill: 9901,
                consumed_mp: 20,
                target: 2,
                ai_cmd_type: 0,
            },
        );
        gp.skills.insert(
            9901,
            SkillDefinition {
                kind: 0,
                trigger: 0,
                status: 0,
                mutex: 0,
                duration: 0,
                function: 9101,
                parameters: [0.0, 50.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
            },
        );
        let mut p0 = make_combatant(0, CombatSide::Player, 60, 1000, 100);
        p0.role_slot = Some(0);
        p0.mp = 25;
        p0.atb_progress = 1.0;
        let e1 = make_combatant(1, CombatSide::Enemy, 30, 500, 20);
        let e2 = make_combatant(2, CombatSide::Enemy, 30, 500, 20);

        let mut sim = BattleSimulation::from_combatants(
            Rc::new(gp),
            Rc::new(CombatCatalog::default()),
            vec![p0, e1, e2],
            BattleConfig::default(),
        );
        sim.phase = BattlePhase::AwaitingPlayerCommand(0);
        assert!(sim.build_repeat_command(0, |_| 0, 0).is_none());

        // Cast magic on enemy 1 (consumes 20 MP -> 5 MP left).
        sim.submit_command(
            0,
            CombatCommand::Magic {
                magic_id: 7001,
                target: CombatTarget::Single(1),
            },
        )
        .unwrap();
        // Not enough MP left (5 < 20) -> repeat returns None (`0x57baf8`).
        assert!(sim.build_repeat_command(0, |_| 0, 0).is_none());

        // Restore MP and kill enemy 1 -> repeat automatically re-targets alive enemy 2.
        sim.combatant_mut(0).unwrap().mp = 50;
        sim.combatant_mut(1).unwrap().hp = 0;
        assert_eq!(
            sim.build_repeat_command(0, |_| 0, 0),
            Some(CombatCommand::Magic {
                magic_id: 7001,
                target: CombatTarget::Single(2),
            })
        );
    }

    #[test]
    fn counterattack_and_conceal_match_binary() {
        use super::super::state::ActiveStatus;
        use crate::openpal4::gameplay::SkillDefinition;

        let mut gp = GameplayCatalog::default();
        // Skill 9105 attaches Bound (status 1) for 2 turns.
        gp.skills.insert(
            9105,
            SkillDefinition {
                kind: 0,
                function: 9105,
                trigger: 2,
                duration: 2,
                parameters: [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 0,
                status: 1,
            },
        );
        let mut cfg = BattleConfig::default();
        cfg.favor = [1000, 1000, 1000, 1000]; // 100% protect rate

        // 1. Protect suppresses counterattack (`CheckProtect[+04]` 0x56355c sets can_counter = 0).
        let mut p0 = make_combatant(0, CombatSide::Player, 100, 1000, 50);
        p0.role_slot = Some(0);
        p0.hp = 350; // Wounded -> eligible to be protected
        let mut p1 = make_combatant(1, CombatSide::Player, 100, 1000, 50);
        p1.role_slot = Some(1);
        p1.stats.counterpunch_rate = 1.0; // 100% counter rate
        let e2 = make_combatant(2, CombatSide::Enemy, 100, 1000, 50);

        let mut sim = BattleSimulation::from_combatants(
            Rc::new(gp),
            Rc::new(CombatCatalog::default()),
            vec![p0, p1, e2],
            cfg,
        );
        let mut events = Vec::new();
        sim.resolve_basic_attack(2, 0, &mut events).unwrap();
        assert!(
            events.iter().any(|e| matches!(
                e,
                CombatEvent::AttackPerformed {
                    protected_by: Some(1),
                    ..
                }
            )),
            "p1 must protect wounded p0"
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, CombatEvent::CounterAttack { .. })),
            "protected hit must NOT trigger counterattack (CheckProtect 0x56355c)"
        );

        // 2. Bound defender cannot counterattack (EndAttack 0x56444e).
        sim.combatant_mut(0).unwrap().hp = 1000; // no longer wounded -> no protect
        sim.combatant_mut(1).unwrap().statuses.push(ActiveStatus {
            skill_id: 1,
            status_id: 1,
            mutex_id: 0,
            kind: StatusKind::Bound,
            remaining_turns: 2,
            ..Default::default()
        });
        events.clear();
        sim.resolve_basic_attack(2, 1, &mut events).unwrap();
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, CombatEvent::CounterAttack { .. })),
            "Bound defender must NOT counterattack (0x56444e)"
        );

        // 3. Conceal attacker cannot be counterattacked (EndAttack 0x56443a),
        //    AND Conceal defender skips basic physical damage (cbAttackEffect 0x55742c),
        //    AND attach_status blocks new statuses on Conceal target (0x52c5e8),
        //    AND AI skips Conceal players (0x57f148..0x57fbee).
        sim.combatant_mut(1).unwrap().statuses.clear();
        sim.combatant_mut(2).unwrap().statuses.push(ActiveStatus {
            skill_id: 15,
            status_id: 15,
            mutex_id: 0,
            kind: StatusKind::Conceal,
            remaining_turns: 2,
            ..Default::default()
        });
        events.clear();
        sim.resolve_basic_attack(2, 1, &mut events).unwrap();
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, CombatEvent::CounterAttack { .. })),
            "Concealed attacker must NOT be counterattacked (0x56443a)"
        );

        // Basic attack against Concealed enemy skips hit/damage.
        let e2_hp_before = sim.combatant(2).unwrap().hp;
        events.clear();
        sim.resolve_basic_attack(0, 2, &mut events).unwrap();
        assert_eq!(
            sim.combatant(2).unwrap().hp,
            e2_hp_before,
            "Concealed target must skip basic physical attack (0x55742c)"
        );

        // Status attachment against Concealed enemy is blocked (`0x52c5e8`).
        super::super::skills::execute_skill_chain(
            &mut sim,
            0,
            9105,
            None,
            0.0,
            &[2],
            &mut events,
            0,
        );
        assert!(
            !sim.combatant(2).unwrap().has_status(StatusKind::Bound),
            "Concealed target must reject status attachment (0x52c5e8)"
        );

        // 4. Counterattack uses full physical pipeline (respects ImmunePhysical on attacker).
        sim.combatant_mut(2).unwrap().statuses.clear();
        sim.combatant_mut(2).unwrap().statuses.push(ActiveStatus {
            skill_id: 13,
            status_id: 13,
            mutex_id: 0,
            kind: StatusKind::ImmunePhysical,
            remaining_turns: 2,
            ..Default::default()
        });
        let e2_hp_before = sim.combatant(2).unwrap().hp;
        events.clear();
        sim.resolve_basic_attack(2, 1, &mut events).unwrap();
        let (start, event_count) = events
            .iter()
            .enumerate()
            .find_map(|(index, event)| match event {
                CombatEvent::CounterAttack {
                    attacker: 1,
                    target: 2,
                    damage: 0,
                    event_count,
                } => Some((index + 1, *event_count)),
                _ => None,
            })
            .expect("counterattack against ImmunePhysical attacker must deal 0 damage");
        assert!(events[start..start + event_count].iter().any(|e| matches!(
            e,
            CombatEvent::AttackPerformed {
                attacker: 1,
                target: 2,
                damage: 0,
                ..
            }
        )));
        assert_eq!(sim.combatant(2).unwrap().hp, e2_hp_before);

        // 5. Enemy AI avoids targeting Concealed player (`0x57f148..0x57fbee`).
        sim.combatant_mut(0).unwrap().statuses.push(ActiveStatus {
            skill_id: 15,
            status_id: 15,
            mutex_id: 0,
            kind: StatusKind::Conceal,
            remaining_turns: 2,
            ..Default::default()
        });
        for _ in 0..8 {
            let cmd = super::super::ai::choose_enemy_command(&mut sim, 2);
            assert_ne!(
                cmd,
                Some(CombatCommand::Attack { target: 0 }),
                "AI must not target Concealed player 0"
            );
        }
        // If all players are concealed, AI has no attack target.
        sim.combatant_mut(1).unwrap().statuses.push(ActiveStatus {
            skill_id: 15,
            status_id: 15,
            mutex_id: 0,
            kind: StatusKind::Conceal,
            remaining_turns: 2,
            ..Default::default()
        });
        assert_eq!(super::super::ai::choose_enemy_command(&mut sim, 2), None);
    }

    #[test]
    fn single_heals_roll_on_fallen_targets_but_group_skills_skip_them() {
        use crate::openpal4::combat::skills::ESTT_USE;
        use crate::openpal4::gameplay::{MagicDefinition, PropertyDefinition};

        let mut gp = GameplayCatalog::default();
        // Plain 9118 AoE heal (must NOT revive dead allies: `pal4_dump.exe` `0x57fc4b..0x57fc54`).
        gp.skills.insert(
            8201,
            make_skill(
                ESTT_USE,
                9118,
                0,
                0,
                [1.0, 0.0, 0.0, 2.0, 200.0, 0.0, 0.0, 0.0, 0.0],
            ),
        );
        // Revive: 9100 `EAST_E = 0` (code 43) with attached 9118 (+200 HP).
        let mut revive_skill = make_skill(
            ESTT_USE,
            9100,
            0,
            0,
            [1.0, 0.0, 0.0, 43.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        );
        revive_skill.attached = 8201;
        gp.skills.insert(8202, revive_skill);
        // Siphon (9106) is NOT a revive.
        gp.skills.insert(
            8203,
            make_skill(
                ESTT_USE,
                9106,
                0,
                0,
                [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            ),
        );
        gp.magics.insert(
            9201,
            MagicDefinition {
                id: 9201,
                name: "AoEHeal".to_string(),
                description: String::new(),
                prop: String::new(),
                element: 2,
                need_total_used_point: 0,
                need_point: 0,
                parent_magic: 0,
                attached_skill: 8201,
                consumed_mp: 10,
                target: 3,
                ai_cmd_type: 2,
            },
        );
        gp.magics.insert(
            9200,
            MagicDefinition {
                id: 9200,
                name: "SingleHeal".to_string(),
                target: 1,
                ..gp.magics[&9201].clone()
            },
        );
        gp.magics.insert(
            9202,
            MagicDefinition {
                id: 9202,
                name: "AoERevive".to_string(),
                description: String::new(),
                prop: String::new(),
                element: 2,
                need_total_used_point: 0,
                need_point: 0,
                parent_magic: 0,
                attached_skill: 8202,
                consumed_mp: 0,
                target: 3,
                ai_cmd_type: 5,
            },
        );
        gp.properties.insert(
            6202,
            PropertyDefinition {
                id: 6202,
                name: "ReviveIncense".to_string(),
                description: String::new(),
                detail: String::new(),
                category: 0,
                ai_cmd_type: 5,
                target: 1,
                model: String::new(),
                texture: String::new(),
                usable_by: [true; 4],
                usable_in_menu: false,
                droppable: true,
                price: 100,
                skill_id: 8202,
            },
        );
        gp.properties.insert(
            6201,
            PropertyDefinition {
                id: 6201,
                name: "HealingItem".to_string(),
                skill_id: 8201,
                ai_cmd_type: 2,
                ..gp.properties[&6202].clone()
            },
        );

        let mut p0 = make_combatant(0, CombatSide::Player, 100, 500, 50);
        p0.hp = 200;
        p0.mp = 50;
        let mut p1 = make_combatant(1, CombatSide::Player, 100, 500, 50);
        p1.hp = 0; // dead ally
        let e0 = make_combatant(2, CombatSide::Enemy, 10, 500, 50);

        let seed = 42;
        let mut expected = CombatRng::new(seed);
        let mut sim = BattleSimulation::from_combatants(
            Rc::new(gp),
            Rc::new(CombatCatalog::default()),
            vec![p0, p1, e0],
            BattleConfig {
                rng_seed: seed,
                ..Default::default()
            },
        );
        let mut events = Vec::new();

        // A confirmed fallen target is not redirected to the injured caster.
        sim.resolve_magic(0, 9200, CombatTarget::Single(1), &mut events)
            .unwrap();
        sim.resolve_item(0, 6201, CombatTarget::Single(1), &mut events)
            .unwrap();
        assert_eq!(sim.combatant(0).unwrap().mp, 40);
        assert_eq!(sim.live_item_count(1, 6201), 0);
        assert_eq!(sim.combatant(0).unwrap().hp, 200);
        assert_eq!(sim.combatant(1).unwrap().hp, 0);
        expected.next_u32();
        expected.next_u32();
        assert_eq!(sim.rng.next_u32(), expected.next_u32());

        // Only the living ally reaches the group heal's roll.
        sim.resolve_magic(0, 9201, CombatTarget::AllAllies, &mut events)
            .unwrap();
        assert_eq!(sim.combatant(0).unwrap().hp, 400);
        expected.next_u32();
        assert_eq!(sim.rng.next_u32(), expected.next_u32());

        // Group actions skip a fallen recipient even if given a revive skill.
        sim.resolve_magic(0, 9202, CombatTarget::AllAllies, &mut events)
            .unwrap();
        sim.resolve_item(0, 6202, CombatTarget::AllAllies, &mut events)
            .unwrap();
        assert_eq!(sim.combatant(1).unwrap().hp, 0);

        sim.resolve_item(0, 6202, CombatTarget::Single(1), &mut events)
            .unwrap();
        assert_eq!(
            sim.combatant(1).unwrap().hp,
            201,
            "Single-target 9100 EAST_E=0 sets HP=1, then attached 9118 adds +200"
        );
        assert_eq!(
            sim.prize_tracker
                .counts
                .get(&PrizeCategory::Revive)
                .copied(),
            Some(1),
            "9100 EAST_E=0 revive must record PrizeCategory::Revive"
        );

        assert!(sim.skill_is_revive(8202));
        assert!(!sim.skill_is_revive(8201));
        assert!(!sim.skill_is_revive(8203));
    }

    #[test]
    fn story_granted_stunts_are_castable_and_excluded_from_passive_equip_skills() {
        use super::super::catalog::MonsterDefinition;
        use crate::openpal4::gameplay::{CharacterStats, RoleDefinition, StuntDefinition};

        let mut gp = GameplayCatalog::default();
        let mut role_stats = CharacterStats::default();
        role_stats.integers.insert("CA_MAX_HP".to_string(), 300);
        role_stats.integers.insert("CA_MAX_MP".to_string(), 60);
        role_stats.integers.insert("CA_SPEED".to_string(), 40);
        gp.roles.insert(
            0,
            RoleDefinition {
                id: 1001,
                name: "云天河".to_string(),
                model: "101".to_string(),
                physical_atk_target: 0,
                physical_atk_range: 0,
                stats: role_stats.clone(),
            },
        );
        // Story-granted stunt (level_limits all 0, granted via giPlayerAddSkill -> member.skills).
        gp.stunts.insert(
            901,
            StuntDefinition {
                id: 901,
                name: "恸天贯日式".to_string(),
                description: String::new(),
                prop: String::new(),
                level_limits: [0, 0, 0, 0],
                consumed_rage: 40,
                ai_cmd_type: 1,
                target: 1,
            },
        );
        // Level-unlocked stunt.
        gp.stunts.insert(
            902,
            StuntDefinition {
                id: 902,
                name: "飞羽箭".to_string(),
                description: String::new(),
                prop: String::new(),
                level_limits: [1, 0, 0, 0],
                consumed_rage: 20,
                ai_cmd_type: 1,
                target: 1,
            },
        );

        let mut catalog = CombatCatalog::default();
        catalog.monsters.insert(
            2600,
            MonsterDefinition {
                id: 2600,
                name: "山猪".to_string(),
                ..Default::default()
            },
        );

        let mut state = Pal4PersistentState::new("PAL4".to_string());
        {
            let p = state.player_mut(0);
            p.in_team = true;
            p.level = 1;
            p.base_stats = role_stats.clone();
            p.effective_stats = role_stats;
            p.max_hp = 300;
            p.hp = 300;
            p.max_mp = 60;
            p.mp = 60;
            p.skills.push(901); // Story-granted active stunt
            p.skills.push(17050); // Non-stunt passive skill
        }

        let sim = BattleSimulation::from_party_and_monsters(
            Rc::new(gp),
            Rc::new(catalog),
            &state,
            &[2600],
            BattleConfig::default(),
        )
        .unwrap();
        let p0 = sim.combatant(0).unwrap();
        assert!(
            p0.stunts.contains(&901),
            "story-granted stunt in member.skills must be castable in combat"
        );
        assert!(
            p0.stunts.contains(&902),
            "level-unlocked stunt must be castable in combat"
        );
        assert!(
            !p0.equip_skills.contains(&901),
            "active stunts must not be treated as passive equip_skills"
        );
        assert!(
            p0.equip_skills.contains(&17050),
            "non-stunt passive skills in member.skills must remain in equip_skills"
        );
    }

    #[test]
    fn auto_fight_routes_player_turns_through_cb_role_ai() {
        use crate::openpal4::combat::catalog::{
            AiConfigDefinition, AiPropertyDefinition, CombatMagicMeta,
        };
        use crate::openpal4::combat::skills::ESTT_USE;
        use crate::openpal4::gameplay::MagicDefinition;

        let mut gp = GameplayCatalog::default();
        gp.skills.insert(
            9101,
            make_skill(
                ESTT_USE,
                9118,
                0,
                0,
                [1.0, 0.0, 0.0, 2.0, -30.0, 0.0, 0.0, 0.0, 0.0],
            ),
        );
        gp.magics.insert(
            910,
            MagicDefinition {
                id: 910,
                name: "AutoFire".to_string(),
                description: String::new(),
                prop: String::new(),
                element: 1,
                need_total_used_point: 0,
                need_point: 0,
                parent_magic: 0,
                attached_skill: 9101,
                consumed_mp: 5,
                target: 2,      // Single Enemy
                ai_cmd_type: 0, // AI_CMD_ATTACK
            },
        );

        let mut catalog = CombatCatalog::default();
        catalog.magic_meta.insert(
            910,
            CombatMagicMeta {
                hit_extra: 10.0,
                ..Default::default()
            },
        );
        catalog.ai_configs.insert(
            0,
            AiConfigDefinition {
                ai_type: 0,
                mate_dead: 1.0,
                enemy_dead: 1.0,
                ..Default::default()
            },
        );
        catalog.ai_properties.insert(
            (0, 5, 3), // (AI_TYPE=0, EATS_NORMAL=5, EAES_NORMAL=3)
            AiPropertyDefinition {
                ai_type: 0,
                team_state: 5,
                enemy_state: 3,
                special_atk_rate: 1.0,
                for_random: 1.0,
                ..Default::default()
            },
        );

        let mut p0 = make_combatant(0, CombatSide::Player, 100, 500, 50);
        p0.mp = 50;
        p0.stats.max_mp = 50;
        p0.magics = vec![910];
        p0.atb_progress = 1.0;

        let mut e0 = make_combatant(1, CombatSide::Enemy, 10, 500, 20);
        e0.atb_progress = 0.0;

        let mut sim = BattleSimulation::from_combatants(
            Rc::new(gp),
            Rc::new(catalog),
            vec![p0, e0],
            BattleConfig {
                auto_fight: true,
                ..BattleConfig::default()
            },
        );

        let events = sim.tick(0.01);
        assert!(
            events.iter().any(|e| matches!(
                e,
                CombatEvent::MagicCast {
                    caster: 0,
                    magic_id: 910,
                    ..
                }
            )),
            "auto_fight player must dispatch through cbRoleAi (onRoleReady 0x57b500), got {events:?}"
        );
    }

    #[test]
    fn from_party_and_monsters_merges_persistent_forbidden_skills() {
        use crate::openpal4::combat::catalog::MonsterDefinition;
        use crate::openpal4::gameplay::StuntDefinition;
        use crate::openpal4::states::persistent_state::Pal4PersistentState;

        let mut gp = GameplayCatalog::default();
        gp.stunts.insert(
            901,
            StuntDefinition {
                id: 901,
                name: "ForbiddenStunt".to_string(),
                description: String::new(),
                prop: String::new(),
                level_limits: [1, 0, 0, 0],
                consumed_rage: 0,
                ai_cmd_type: 0,
                target: 2,
            },
        );
        let mut catalog = CombatCatalog::default();
        catalog.monsters.insert(
            1001,
            MonsterDefinition {
                id: 1001,
                name: "Slime".to_string(),
                ..Default::default()
            },
        );

        let mut state = Pal4PersistentState::new("PAL4".to_string());
        state.player_mut(0).in_team = true;
        state.player_mut(0).level = 10;
        state.set_player_forbidden_skill(0, 901, true);
        state.set_player_forbidden_skill(0, -7, true);

        // Pass BattleConfig::default() (empty forbidden_skills, like world encounters).
        let sim = BattleSimulation::from_party_and_monsters(
            Rc::new(gp),
            Rc::new(catalog),
            &state,
            &[1001],
            BattleConfig::default(),
        )
        .expect("sim should construct");

        assert!(
            sim.is_skill_forbidden(0, 901),
            "persistent giPlayerForbidenSkill must apply even when BattleConfig::forbidden_skills is empty"
        );
        state.set_player_forbidden_skill(0, -7, false);
        assert!(!state.is_skill_forbidden(0, -7));
        assert!(sim.is_skill_forbidden(0, -7));
    }

    #[test]
    fn successive_live_battle_setups_consume_the_shared_mt_stream() {
        let owner = crate::openpal4::combat::rng::LiveCombatRandom::new();
        let mut catalog = CombatCatalog::default();
        catalog.monsters.insert(
            1001,
            crate::openpal4::combat::catalog::MonsterDefinition {
                id: 1001,
                ..Default::default()
            },
        );
        let catalog = Rc::new(catalog);
        let gameplay = Rc::new(GameplayCatalog::default());
        let mut state = Pal4PersistentState::new("PAL4".to_string());
        state.player_mut(0).in_team = true;
        let start = |rng| {
            BattleSimulation::from_party_and_encounter_monsters_with_rng(
                gameplay.clone(),
                catalog.clone(),
                &state,
                &[EncounterMonster::new(1001, 0)],
                BattleConfig::default(),
                rng,
            )
            .unwrap()
        };

        let live_rng = owner.for_battle(None);
        let mut expected = live_rng.clone();
        let first = start(live_rng);
        for _ in 0..=first.combatants.len() {
            expected.next_u32();
        }
        drop(first);

        drop(start(owner.for_battle(Some(42))));
        let next = start(owner.for_battle(None));
        for _ in 0..=next.combatants.len() {
            expected.next_u32();
        }
        assert_eq!(owner.for_battle(None).next_u32(), expected.next_u32());
    }

    #[test]
    fn formation_slots_center_solo_player_and_preserve_monster_slots() {
        use crate::openpal4::combat::catalog::MonsterDefinition;
        use crate::openpal4::session::Pal4Session;
        use crate::openpal4::states::persistent_state::Pal4PersistentState;

        let mut catalog = CombatCatalog::default();
        for id in 1001..=1006 {
            catalog.monsters.insert(
                id,
                MonsterDefinition {
                    id,
                    name: format!("M{id}"),
                    ..Default::default()
                },
            );
        }
        let catalog = Rc::new(catalog);
        let gp = Rc::new(GameplayCatalog::default());

        // Solo party member -> center formation slot 1 (`0x574f92..0x574f9a`).
        let mut solo_state = Pal4PersistentState::new("PAL4".to_string());
        solo_state.player_mut(0).in_team = true;
        let session = Pal4Session::new();
        for (id, slot) in [
            (1001, MAX_ENEMIES),
            (1002, MAX_ENEMIES),
            (1003, 5),
            (1004, 2),
            (1005, 5),
            (1006, 99),
        ] {
            session.add_staged_combat_monster(id, slot);
        }
        session.start_staged_combat("m01".into());
        let staged = session.take_pending_battle().unwrap();
        let sim_solo = BattleSimulation::from_party_and_encounter_monsters_with_rng(
            gp.clone(),
            catalog.clone(),
            &solo_state,
            &staged.monsters,
            staged.config,
            CombatRng::new(0),
        )
        .expect("solo sim should construct");

        let p0 = sim_solo
            .combatants
            .iter()
            .find(|c| c.side == CombatSide::Player)
            .unwrap();
        assert_eq!(
            p0.slot, 1,
            "solo party member must spawn in center formation slot 1"
        );

        let enemy_slots: Vec<(i32, usize)> = sim_solo
            .combatants
            .iter()
            .filter(|c| c.side == CombatSide::Enemy)
            .map(|c| (c.monster_id.unwrap(), c.slot))
            .collect();
        assert_eq!(
            enemy_slots,
            vec![
                (1003, 5),
                (1004, 2),
                (1001, 0),
                (1002, 1),
                (1005, 3),
                (1006, 4)
            ],
            "explicit slots must take precedence; deferred entries fill free slots in input order"
        );

        // Multi-member party -> sequential formation slots 0, 1.
        let mut duo_state = Pal4PersistentState::new("PAL4".to_string());
        duo_state.player_mut(0).in_team = true;
        duo_state.player_mut(1).in_team = true;
        let sim_duo = BattleSimulation::from_party_and_monster_slots(
            gp,
            catalog,
            &duo_state,
            &[(1001, 1)],
            BattleConfig::default(),
        )
        .expect("duo sim should construct");
        let player_slots: Vec<usize> = sim_duo
            .combatants
            .iter()
            .filter(|c| c.side == CombatSide::Player)
            .map(|c| c.slot)
            .collect();
        assert_eq!(player_slots, vec![0, 1]);
    }

    #[test]
    fn group_attack_skips_the_shifted_enemy_and_hits_the_appended_reserve() {
        use crate::openpal4::combat::catalog::MonsterDefinition;

        for with_reserve in [false, true] {
            let mut catalog = CombatCatalog::default();
            catalog.monsters.insert(2007, MonsterDefinition::default());
            let mut attacker = make_combatant(0, CombatSide::Player, 10_000, 1000, 100);
            attacker.physical_atk_target = 1;
            attacker.stats.additional_hitting = 10.0;
            let mut sim = BattleSimulation::from_combatants(
                Rc::new(GameplayCatalog::default()),
                Rc::new(catalog),
                vec![
                    attacker,
                    make_combatant(1, CombatSide::Enemy, 10, 1, 10),
                    make_combatant(2, CombatSide::Enemy, 10, 1, 10),
                    make_combatant(3, CombatSide::Enemy, 10, 100_000, 10),
                ],
                BattleConfig::default(),
            );
            if with_reserve {
                sim.queue_test_reserve_enemy(2007);
            }
            let events = sim
                .execute_command(0, CombatCommand::Attack { target: 1 })
                .unwrap();
            let hit_order: Vec<_> = events
                .iter()
                .filter_map(|event| match event {
                    CombatEvent::AttackPerformed {
                        target, hit: true, ..
                    } => Some(*target),
                    _ => None,
                })
                .collect();
            let expected: &[_] = if with_reserve { &[1, 3, 4] } else { &[1, 3] };
            assert_eq!(hit_order, expected, "{events:?}");
            assert_eq!(sim.combatant(2).unwrap().hp, 1);
        }
    }

    #[test]
    fn reserve_enemy_immediately_replaces_dead_monster_in_freed_slot() {
        use crate::openpal4::combat::catalog::MonsterDefinition;

        let gp = Rc::new(GameplayCatalog::default());
        let mut catalog = CombatCatalog::default();
        for id in 2001..=2007 {
            catalog.monsters.insert(
                id,
                MonsterDefinition {
                    id,
                    name: format!("Mob{id}"),
                    level: 1,
                    stats: {
                        let mut s = crate::openpal4::gameplay::CharacterStats::default();
                        s.integers.insert("CA_MAX_HP".to_string(), 10);
                        s.integers.insert("CA_PHYSICS".to_string(), 5);
                        s.integers.insert("CA_TOUGHNESS".to_string(), 0);
                        s.integers.insert("CA_SPEED".to_string(), 10);
                        s
                    },
                    ..Default::default()
                },
            );
        }
        let catalog = Rc::new(catalog);

        let mut state = Pal4PersistentState::new("PAL4".to_string());
        state.player_mut(0).in_team = true;
        state.player_mut(0).hp = 500;

        // 7 monsters: first 6 fill slots 0..5, 7th (2007) waits in `reserve_enemies`.
        let entries: Vec<(i32, usize)> = (2001..=2007).map(|id| (id, 6)).collect();
        let mut sim = BattleSimulation::from_party_and_monster_slots(
            gp,
            catalog,
            &state,
            &entries,
            BattleConfig::default(),
        )
        .expect("7-monster battle should construct");

        assert_eq!(
            sim.combatants
                .iter()
                .filter(|c| c.side == CombatSide::Enemy)
                .count(),
            6
        );
        assert_eq!(sim.reserve_enemies.len(), 1);
        assert_eq!(sim.reserve_enemies[0].monster_id, Some(2007));

        // Give player huge attack + guaranteed hit to one-shot enemy in slot 2 (monster 2003).
        let player_id = sim
            .combatants
            .iter()
            .find(|c| c.side == CombatSide::Player)
            .unwrap()
            .id;
        {
            let p = sim.combatant_mut(player_id).unwrap();
            p.stats.physical = 500;
            p.stats.additional_hitting = 10.0;
        }
        let slot2_enemy_id = sim
            .combatants
            .iter()
            .find(|c| c.side == CombatSide::Enemy && c.slot == 2)
            .unwrap()
            .id;
        sim.phase = BattlePhase::AwaitingPlayerCommand(player_id);
        let events = sim
            .submit_command(
                player_id,
                CombatCommand::Attack {
                    target: slot2_enemy_id,
                },
            )
            .expect("attack should succeed");

        let defeat = events.iter().position(|event| {
            matches!(
                event,
                CombatEvent::CombatantDefeated { id, attack_impact: Some(PhysicalImpact::Direct), .. } if *id == slot2_enemy_id
            )
        });
        let entry = events.iter().position(|event| matches!(
            event,
            CombatEvent::ReserveEnemyEntered { replaced_id, slot: 2, .. } if *replaced_id == slot2_enemy_id
        ));
        let attack_result = events.iter().position(|event| {
            matches!(
                event,
                CombatEvent::AttackPerformed { target, .. } if *target == slot2_enemy_id
            )
        });
        assert!(
            matches!((defeat, entry, attack_result), (Some(d), Some(e), Some(a)) if d < e && e < a)
        );
        assert!(sim.reserve_enemies.is_empty());
        assert_eq!(sim.defeated_monsters.len(), 1);
        assert_eq!(sim.defeated_monsters[0].monster_id, Some(2003));
        let new_slot2 = sim
            .combatants
            .iter()
            .find(|c| c.side == CombatSide::Enemy && c.slot == 2)
            .expect("slot 2 must be refilled by reserve monster");
        assert_eq!(new_slot2.monster_id, Some(2007));
        assert_eq!(new_slot2.atb_progress, 0.0);
    }

    #[test]
    fn reserve_player_auto_enters_slot_zero_on_frontline_wipe() {
        use crate::openpal4::combat::catalog::MonsterDefinition;
        use crate::openpal4::combat::ui::{PendingTargetAction, command_pick_target};
        use crate::openpal4::gameplay::MagicDefinition;

        let mut gp = GameplayCatalog::default();
        gp.magics.insert(
            5002,
            MagicDefinition {
                id: 5002,
                name: String::new(),
                description: String::new(),
                prop: String::new(),
                element: 2,
                need_total_used_point: 0,
                need_point: 0,
                parent_magic: 0,
                attached_skill: 7502,
                consumed_mp: 0,
                target: 1,
                ai_cmd_type: 5,
            },
        );
        let mut catalog = CombatCatalog::default();
        catalog.monsters.insert(
            3001,
            MonsterDefinition {
                id: 3001,
                name: "Boss".to_string(),
                level: 10,
                stats: {
                    let mut s = crate::openpal4::gameplay::CharacterStats::default();
                    s.integers.insert("CA_MAX_HP".to_string(), 1000);
                    s.integers.insert("CA_PHYSICS".to_string(), 999);
                    s.integers.insert("CA_SPEED".to_string(), 50);
                    s
                },
                ..Default::default()
            },
        );
        let catalog = Rc::new(catalog);

        // 4 party members in team: slots 0, 1, 2 active, role 3 in reserve.
        let mut state = Pal4PersistentState::new("PAL4".to_string());
        for r in 0..4 {
            state.player_mut(r).in_team = true;
            state.player_mut(r).hp = 100;
        }

        let mut sim = BattleSimulation::from_party_and_monster_slots(
            Rc::new(gp),
            catalog,
            &state,
            &[(3001, 1)],
            BattleConfig::default(),
        )
        .expect("4-member party battle should construct");
        assert_eq!(sim.reserve.len(), 1);
        assert_eq!(sim.reserve[0].role_slot, 3);

        // Kill all 3 active front-liners (slots 0, 1, 2), then run reserve replacement.
        for c in &mut sim.combatants {
            if c.side == CombatSide::Player {
                c.hp = 0;
            }
        }
        assert_eq!(
            sim.outcome(),
            BattleOutcome::Ongoing,
            "battle must not end in Defeat while an alive reserve party member remains"
        );
        let mut events = Vec::new();
        let slot0_idx = sim
            .combatants
            .iter()
            .position(|c| c.side == CombatSide::Player && c.slot == 0)
            .unwrap();
        let mut fallen_slot0 = sim.combatants.remove(slot0_idx);
        sim.process_reserve_replacements(&mut events);
        assert!(
            events.is_empty(),
            "without slot zero there is no replacement"
        );
        assert_eq!(sim.reserve[0].role_slot, 3);
        assert_eq!(sim.outcome(), BattleOutcome::Ongoing);
        let outgoing_id = fallen_slot0.id;
        let incoming_id = sim.reserve[0].id;
        let incoming_hp = sim.reserve[0].hp;
        fallen_slot0.hp = 1;
        sim.combatants.insert(slot0_idx, fallen_slot0);

        let enemy_id = sim.alive_ids(CombatSide::Enemy)[0];
        let enemy = sim.combatant_mut(enemy_id).unwrap();
        enemy.stats.physical = 10_000;
        enemy.stats.additional_hitting = 10.0;
        let events = sim
            .execute_command(
                enemy_id,
                CombatCommand::Attack {
                    target: outgoing_id,
                },
            )
            .unwrap();
        let defeated = events.iter().position(|event| {
            matches!(
                event, CombatEvent::CombatantDefeated { id, .. } if *id == outgoing_id
            )
        });
        let swapped = events.iter().position(|event| {
            matches!(
                event,
                CombatEvent::MemberSwapped {
                    slot: 0,
                    out_role: 0,
                    in_role: 3
                }
            )
        });
        let hit = events.iter().position(|event| matches!(
            event, CombatEvent::AttackPerformed { target, hit: true, .. } if *target == outgoing_id
        ));
        assert!(
            matches!((defeated, swapped, hit), (Some(d), Some(s), Some(h)) if d < s && s < h),
            "{events:?}"
        );
        assert!(sim.combatant(outgoing_id).is_none());
        assert!(!sim.apply_damage(outgoing_id, 1, Some(enemy_id), &mut Vec::new()));
        let slot0 = sim
            .combatants
            .iter()
            .find(|c| c.side == CombatSide::Player && c.slot == 0)
            .unwrap();
        assert_eq!(slot0.role_slot, Some(3));
        assert_eq!(slot0.id, incoming_id);
        assert_eq!(slot0.hp, incoming_hp);

        let slot1 = sim
            .combatants
            .iter()
            .find(|c| c.side == CombatSide::Player && c.slot == 1)
            .unwrap();
        assert_eq!(
            command_pick_target(&sim, PendingTargetAction::Magic(5002), None),
            Some(slot1.id),
            "revive opens on the first roster entry, not the incoming member in slot zero"
        );

        // Now kill the 4th member too -> Defeat.
        sim.combatant_mut(slot0.id).unwrap().hp = 0;
        assert_eq!(sim.outcome(), BattleOutcome::Defeat);
    }

    #[test]
    fn summon_monster_picks_first_free_slot_zero_atb_and_queues_overflow_to_reserve() {
        use crate::openpal4::combat::catalog::MonsterDefinition;

        let gp = Rc::new(GameplayCatalog::default());
        let mut catalog = CombatCatalog::default();
        for id in [4001, 4002, 4003] {
            catalog.monsters.insert(
                id,
                MonsterDefinition {
                    id,
                    name: format!("SummonMob{id}"),
                    level: 1,
                    stats: {
                        let mut s = crate::openpal4::gameplay::CharacterStats::default();
                        s.integers.insert("CA_MAX_HP".to_string(), 100);
                        s.integers.insert("CA_PHYSICS".to_string(), 10);
                        s.integers.insert("CA_SPEED".to_string(), 20);
                        s
                    },
                    ..Default::default()
                },
            );
        }
        let catalog = Rc::new(catalog);

        let mut state = Pal4PersistentState::new("PAL4".to_string());
        state.player_mut(0).in_team = true;
        state.player_mut(0).hp = 500;

        // Spawn 3 enemies in slots 0, 1, 2.
        let mut sim = BattleSimulation::from_party_and_monster_slots(
            gp,
            catalog,
            &state,
            &[(4001, 0), (4001, 1), (4001, 2)],
            BattleConfig::default(),
        )
        .expect("sim should construct");

        // Kill slot 0 enemy while slots 1 and 2 remain alive.
        let slot0_id = sim
            .combatants
            .iter()
            .find(|c| c.side == CombatSide::Enemy && c.slot == 0)
            .unwrap()
            .id;
        sim.combatant_mut(slot0_id).unwrap().hp = 0;

        // Summoning 4002 must take the freed slot 0 (NOT collide with slot 2 == current_enemies),
        // archive the dead slot-0 enemy in defeated_monsters, and start at ATB 0.0 (`0x52cce0`).
        let mut events = Vec::new();
        let summoned_id = sim
            .summon_monster(4002, &mut events)
            .expect("free slot 0 must accept summoned monster");
        let summoned = sim.combatant(summoned_id).unwrap();
        assert_eq!(summoned.slot, 0, "must pick first free slot (0)");
        assert_eq!(
            summoned.atb_progress, 0.0,
            "summoned monster ATB must start at 0.0"
        );
        assert_eq!(sim.defeated_monsters.len(), 1);
        assert_eq!(sim.defeated_monsters[0].id, slot0_id);

        // Fill remaining 3 free slots (3, 4, 5), then summon one more (overflow #7).
        for expected_slot in [3, 4, 5] {
            let sid = sim.summon_monster(4002, &mut events).unwrap();
            assert_eq!(sim.combatant(sid).unwrap().slot, expected_slot);
        }
        assert!(
            sim.summon_monster(4003, &mut events).is_none(),
            "7th monster must queue into reserve_enemies instead of dropping"
        );
        assert_eq!(sim.reserve_enemies.len(), 1);
        assert_eq!(sim.reserve_enemies[0].monster_id, Some(4003));

        // Killing slot 4 enemy immediately promotes the queued summoned monster 4003 into slot 4.
        let slot4_id = sim
            .combatants
            .iter()
            .find(|c| c.side == CombatSide::Enemy && c.slot == 4)
            .unwrap()
            .id;
        sim.combatant_mut(slot4_id).unwrap().hp = 0;
        events.clear();
        sim.process_reserve_replacements(&mut events);
        assert!(sim.reserve_enemies.is_empty());
        let new_slot4 = sim
            .combatants
            .iter()
            .find(|c| c.side == CombatSide::Enemy && c.slot == 4)
            .unwrap();
        assert_eq!(new_slot4.monster_id, Some(4003));
        assert_eq!(new_slot4.atb_progress, 0.0);
    }

    #[test]
    fn conceal_and_fled_rules_in_protect_aoe_attack_repeat_and_retarget() {
        use crate::openpal4::combat::skills::ESTT_USE;
        use crate::openpal4::combat::state::ActiveStatus;
        use crate::openpal4::gameplay::MagicDefinition;

        let mut gp = GameplayCatalog::default();
        // Register a revive magic (skill 9100 -> revive) for testing Repeat against a fled ally.
        gp.magics.insert(
            9901,
            MagicDefinition {
                id: 9901,
                name: "Revive".to_string(),
                description: String::new(),
                prop: String::new(),
                element: 1,
                need_total_used_point: 0,
                need_point: 0,
                parent_magic: 0,
                attached_skill: 99010,
                consumed_mp: 10,
                target: 1, // Single Ally
                ai_cmd_type: 5,
            },
        );
        gp.skills
            .insert(99010, make_skill(ESTT_USE, 9100, 0, 0, [0.0; 9]));
        let gp = Rc::new(gp);
        let catalog = Rc::new(CombatCatalog::default());

        let mut p0 = make_combatant(0, CombatSide::Player, 30, 500, 80);
        p0.hp = 50; // Critical HP (<= 20% of 500) -> Protect-eligible
        let p1 = make_combatant(1, CombatSide::Player, 25, 500, 60);
        let mut e2 = make_combatant(2, CombatSide::Enemy, 20, 500, 40);
        e2.slot = 0;
        e2.statuses.push(ActiveStatus {
            skill_id: 17003,
            status_id: 15,
            mutex_id: 0,
            kind: StatusKind::Conceal,
            remaining_turns: 3,
            ..Default::default()
        });
        let mut e3 = make_combatant(3, CombatSide::Enemy, 20, 500, 40);
        e3.slot = 1;

        let mut config = BattleConfig::default();
        config.favor = [1000, 1000, 1000, 1000];
        let mut sim = BattleSimulation::from_combatants(gp, catalog, vec![p0, p1, e2, e3], config);

        // 1) Concealed ally 1 must NOT Protect low-HP player 0 (`0x562f29` -> `0x5844e0`).
        sim.combatant_mut(1).unwrap().statuses.push(ActiveStatus {
            skill_id: 17003,
            status_id: 15,
            mutex_id: 0,
            kind: StatusKind::Conceal,
            remaining_turns: 3,
            ..Default::default()
        });
        let (eff_target, protector) = sim.check_protect(CombatSide::Enemy, 0, 0);
        assert_eq!(eff_target, 0);
        assert_eq!(
            protector, None,
            "Concealed ally must not step in to Protect (0x562f29)"
        );
        sim.combatant_mut(1).unwrap().statuses.clear();

        // 2) AoE basic attack skips Concealed enemy 2 BEFORE calling resolve_basic_attack_inner
        //    (`0x557006`), so only visible enemy 3 gets hit.
        sim.combatant_mut(0).unwrap().physical_atk_target = 1;
        let mut events = Vec::new();
        sim.resolve_basic_attack(0, 2, &mut events).unwrap();
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, CombatEvent::AttackPerformed { target: 2, .. })),
            "AoE basic attack must skip Concealed enemy 2 before inner resolution (0x557006)"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, CombatEvent::AttackPerformed { target: 3, .. })),
            "AoE basic attack must still hit visible enemy 3"
        );
        sim.combatant_mut(0).unwrap().physical_atk_target = 0;

        // 3) Repeat command retargets away from Concealed enemy 2 to visible enemy 3.
        sim.last_commands
            .insert(0, CombatCommand::Attack { target: 2 });
        assert_eq!(
            sim.build_repeat_command(0, |_| 0, 0),
            Some(CombatCommand::Attack { target: 3 }),
            "Repeat must retarget away from Concealed enemy 2 to visible enemy 3"
        );

        // 4) Repeat revive magic must NOT target a fled ally.
        sim.combatant_mut(1).unwrap().hp = 0;
        sim.combatant_mut(1).unwrap().fled = true;
        sim.last_commands.insert(
            0,
            CombatCommand::Magic {
                magic_id: 9901,
                target: CombatTarget::Single(1),
            },
        );
        assert_eq!(
            sim.build_repeat_command(0, |_| 0, 0),
            Some(CombatCommand::Magic {
                magic_id: 9901,
                target: CombatTarget::Single(0),
            }),
            "Repeat revive must not keep a fled ally as its single target"
        );

        // 5) Dead-target fallback in resolve_basic_attack_inner skips Concealed enemy 2.
        sim.combatant_mut(3).unwrap().hp = 0;
        let mut events = Vec::new();
        sim.resolve_basic_attack(0, 3, &mut events).unwrap();
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, CombatEvent::AttackPerformed { target: 2, .. })),
            "dead-target fallback must not retarget onto Concealed enemy 2"
        );
    }

    #[test]
    fn repeat_is_per_role_across_swap_and_validates_live_item_and_money_costs() {
        use crate::openpal4::combat::catalog::CombatStuntMeta;
        use crate::openpal4::gameplay::StuntDefinition;

        let mut gp = GameplayCatalog::default();
        gp.stunts.insert(
            8801,
            StuntDefinition {
                id: 8801,
                name: "MoneyItemStunt".to_string(),
                description: String::new(),
                prop: String::new(),
                level_limits: [0; 4],
                consumed_rage: 10,
                ai_cmd_type: 0,
                target: 2,
            },
        );
        let mut catalog = CombatCatalog::default();
        catalog.monsters.insert(
            4001,
            crate::openpal4::combat::catalog::MonsterDefinition {
                id: 4001,
                name: "TestMob".to_string(),
                level: 1,
                stats: {
                    let mut s = crate::openpal4::gameplay::CharacterStats::default();
                    s.integers.insert("CA_MAX_HP".to_string(), 500);
                    s.integers.insert("CA_PHYSICS".to_string(), 10);
                    s.integers.insert("CA_SPEED".to_string(), 20);
                    s
                },
                ..Default::default()
            },
        );
        catalog.stunt_meta.insert(
            8801,
            CombatStuntMeta {
                attached_skill: 0,
                consumed_money: 500,
                consumed_items: [(3010, 2), (0, 0), (0, 0), (0, 0), (0, 0)],
                ..Default::default()
            },
        );

        let mut state = Pal4PersistentState::new("PAL4".to_string());
        for slot in 0..4 {
            state.player_mut(slot).in_team = true;
            state.player_mut(slot).hp = 500;
        }
        let mut sim = BattleSimulation::from_party_and_monsters(
            Rc::new(gp),
            Rc::new(catalog),
            &state,
            &[4001],
            BattleConfig::default(),
        )
        .unwrap();
        let enemy_id = sim.alive_ids(CombatSide::Enemy)[0];

        // Role 0 (actor_id 0) executes an Attack, then swaps with reserve role 3.
        sim.phase = BattlePhase::AwaitingPlayerCommand(0);
        sim.submit_command(0, CombatCommand::Attack { target: enemy_id })
            .unwrap();
        assert_eq!(
            sim.build_repeat_command(0, |_| 0, 0),
            Some(CombatCommand::Attack { target: enemy_id })
        );

        sim.phase = BattlePhase::AwaitingPlayerCommand(0);
        sim.submit_command(
            0,
            CombatCommand::Swap {
                out_actor: Some(0),
                reserve_role_slot: 3,
            },
        )
        .unwrap();
        let incoming_id = sim
            .combatants
            .iter()
            .find(|c| c.role_slot == Some(3))
            .unwrap()
            .id;
        assert_ne!(incoming_id, 0);
        // Incoming role 3 has no last command yet (`0x539ea0`).
        assert_eq!(
            sim.build_repeat_command(incoming_id, |_| 0, 0),
            None,
            "swapping in reserve role 3 must not inherit outgoing role 0's last_commands"
        );
        // Swapping role 0 back restores role 0's own last command.
        sim.phase = BattlePhase::AwaitingPlayerCommand(incoming_id);
        sim.submit_command(
            incoming_id,
            CombatCommand::Swap {
                out_actor: Some(incoming_id),
                reserve_role_slot: 0,
            },
        )
        .unwrap();
        assert_eq!(
            sim.build_repeat_command(0, |_| 0, 0),
            Some(CombatCommand::Attack { target: enemy_id })
        );

        // Live item stock check: base count 1, consumed 1 -> live count 0 -> Repeat blocked.
        sim.last_commands.insert(
            0,
            CombatCommand::Item {
                item_id: 3001,
                target: CombatTarget::Single(0),
            },
        );
        sim.consumed_items.push((3001, 1));
        assert_eq!(
            sim.build_repeat_command(0, |id| if id == 3001 { 1 } else { 0 }, 0),
            None,
            "Repeat must deduct sim.consumed_items from base_item_count"
        );
        sim.stolen_items.push((3001, 1));
        assert_eq!(
            sim.build_repeat_command(0, |id| if id == 3001 { 1 } else { 0 }, 0),
            Some(CombatCommand::Item {
                item_id: 3001,
                target: CombatTarget::Single(0),
            }),
            "Repeat must include sim.stolen_items in live item count"
        );

        // Live stunt money & item cost check.
        sim.combatant_mut(0).unwrap().rage = 50;
        sim.last_commands.insert(
            0,
            CombatCommand::Stunt {
                stunt_id: 8801,
                target: CombatTarget::Single(enemy_id),
            },
        );
        sim.consumed_money = 600;
        assert_eq!(
            sim.build_repeat_command(0, |id| if id == 3010 { 2 } else { 0 }, 1000),
            None,
            "Repeat stunt must fail when live_money (1000 - 600 = 400) < consumed_money (500)"
        );
        assert_eq!(
            sim.build_repeat_command(0, |id| if id == 3010 { 1 } else { 0 }, 2000),
            None,
            "Repeat stunt must fail when live item count (1) < consumed_items count (2)"
        );
        assert_eq!(
            sim.build_repeat_command(0, |id| if id == 3010 { 2 } else { 0 }, 2000),
            Some(CombatCommand::Stunt {
                stunt_id: 8801,
                target: CombatTarget::Single(enemy_id),
            }),
            "Repeat stunt succeeds when live money and item stock are sufficient"
        );
    }

    #[test]
    fn resolve_magic_and_item_skip_fled_targets() {
        use crate::openpal4::gameplay::{MagicDefinition, PropertyDefinition, SkillDefinition};

        let mut gp = GameplayCatalog::default();
        gp.magics.insert(
            7001,
            MagicDefinition {
                id: 7001,
                name: "TestBolt".to_string(),
                description: String::new(),
                prop: String::new(),
                element: 0,
                need_total_used_point: 0,
                need_point: 0,
                parent_magic: 0,
                attached_skill: 9101,
                consumed_mp: 10,
                target: 2,
                ai_cmd_type: 1,
            },
        );
        gp.properties.insert(
            3005,
            PropertyDefinition {
                id: 3005,
                name: "TestBomb".to_string(),
                description: String::new(),
                detail: String::new(),
                category: 0,
                ai_cmd_type: 1,
                target: 2,
                model: String::new(),
                texture: String::new(),
                usable_by: [true; 4],
                usable_in_menu: false,
                droppable: true,
                price: 100,
                skill_id: 9101,
            },
        );
        gp.skills.insert(
            9101,
            SkillDefinition {
                kind: 0,
                trigger: 0,
                status: 0,
                mutex: 0,
                duration: 0,
                function: 9101,
                parameters: [0.0, 50.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
            },
        );
        let mut p0 = make_combatant(0, CombatSide::Player, 60, 500, 100);
        p0.role_slot = Some(0);
        p0.mp = 100;
        let mut e1 = make_combatant(1, CombatSide::Enemy, 30, 200, 20);
        e1.fled = true;

        let mut sim = BattleSimulation::from_combatants(
            Rc::new(gp),
            Rc::new(CombatCatalog::default()),
            vec![p0, e1],
            BattleConfig::default(),
        );
        let enemy_id = 1;

        let mut events = Vec::new();
        sim.resolve_magic(0, 7001, CombatTarget::Single(enemy_id), &mut events)
            .unwrap();
        assert_eq!(
            sim.combatant(enemy_id).unwrap().hp,
            200,
            "resolve_magic must skip fled combatants"
        );

        events.clear();
        sim.resolve_item(0, 3005, CombatTarget::Single(enemy_id), &mut events)
            .unwrap();
        assert_eq!(
            sim.combatant(enemy_id).unwrap().hp,
            200,
            "resolve_item must skip fled combatants"
        );
    }

    #[test]
    fn east_f_auto_revive_intercepts_death_and_restores_full_hp() {
        use super::super::state::ActiveStatus;

        let mut p0 = make_combatant(0, CombatSide::Player, 60, 500, 100);
        p0.role_slot = Some(0);
        p0.atb_progress = 0.75;
        let mut auto_revive_deltas = std::collections::BTreeMap::new();
        auto_revive_deltas.insert("EAST_44".to_string(), 1.0);
        p0.statuses.push(ActiveStatus {
            skill_id: 7432,
            mutex_id: 44,
            kind: StatusKind::StatMod,
            remaining_turns: 3,
            stat_deltas: auto_revive_deltas,
            ..ActiveStatus::default()
        });
        p0.statuses.push(ActiveStatus {
            skill_id: 7001,
            mutex_id: 44,
            kind: StatusKind::StatMod,
            remaining_turns: 2,
            ..ActiveStatus::default()
        });

        let mut e1 = make_combatant(1, CombatSide::Enemy, 30, 300, 40);
        let mut enemy_revive_deltas = std::collections::BTreeMap::new();
        enemy_revive_deltas.insert("EAST_44".to_string(), 1.0);
        e1.statuses.push(ActiveStatus {
            skill_id: 7432,
            mutex_id: 44,
            kind: StatusKind::StatMod,
            remaining_turns: 3,
            stat_deltas: enemy_revive_deltas,
            ..ActiveStatus::default()
        });

        let mut sim = BattleSimulation::from_combatants(
            Rc::new(GameplayCatalog::default()),
            Rc::new(CombatCatalog::default()),
            vec![p0, e1],
            BattleConfig::default(),
        );

        // 1. Player takes lethal damage with EAST_F == 1 (`pal4_dump.exe` `0x52ea80..0x52eaf0`):
        //    death is intercepted, HP restores to max_hp, ATB and unrelated buffs stay intact,
        //    EAST_F / skill 7432 is consumed, and PrizeCategory::Revive (`0x573e00`) is recorded.
        let mut events = Vec::new();
        let died = sim.apply_damage(0, 9999, Some(1), &mut events);
        assert!(!died, "EAST_F == 1 must intercept death");
        let p0 = sim.combatant(0).unwrap();
        assert_eq!(p0.hp, 500, "EAST_F auto-revive must restore full max_hp");
        assert!(
            (p0.atb_progress - 0.75).abs() < 1e-6,
            "intercepted death must preserve ATB progress"
        );
        assert!(
            !p0.has_auto_revive(),
            "EAST_F must be cleared after trigger"
        );
        assert!(
            p0.statuses.iter().any(|s| s.skill_id == 7001),
            "unrelated timed buffs must not be stripped when death is intercepted"
        );
        assert!(matches!(
            events.as_slice(),
            [
                CombatEvent::HpChanged {
                    target: 0,
                    new_hp: 0,
                    ..
                },
                CombatEvent::HpChanged {
                    target: 0,
                    new_hp: 500,
                    ..
                },
                CombatEvent::StatusExpired {
                    target: 0,
                    skill_id: 7432,
                    ..
                },
            ]
        ));
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, CombatEvent::CombatantDefeated { id: 0, .. })),
            "must not emit CombatantDefeated on intercepted death"
        );
        assert_eq!(
            sim.prize_tracker
                .counts
                .get(&PrizeCategory::Revive)
                .copied()
                .unwrap_or(0),
            1,
            "Player EAST_F auto-revive must record PrizeCategory::Revive (0x573e00)"
        );
        assert_eq!(
            sim.prize_tracker
                .counts
                .get(&PrizeCategory::RoleDead)
                .copied()
                .unwrap_or(0),
            0
        );

        // 2. Enemy EAST_F == 1 also intercepts death and restores full HP, without recording Player Revive.
        events.clear();
        let enemy_died = sim.apply_damage(1, 9999, Some(0), &mut events);
        assert!(!enemy_died);
        assert_eq!(sim.combatant(1).unwrap().hp, 300);
        assert_eq!(
            sim.prize_tracker
                .counts
                .get(&PrizeCategory::Revive)
                .copied()
                .unwrap_or(0),
            1
        );

        // 3. Second lethal hit on Player after EAST_F was consumed kills normally.
        events.clear();
        let died_second = sim.apply_damage(0, 9999, Some(1), &mut events);
        assert!(died_second, "lethal hit without EAST_F must kill normally");
        assert_eq!(sim.combatant(0).unwrap().hp, 0);
        assert_eq!(
            sim.prize_tracker
                .counts
                .get(&PrizeCategory::RoleDead)
                .copied()
                .unwrap_or(0),
            1
        );
    }
}
