use std::rc::Rc;

use anyhow::{bail, ensure, Result};

use crate::openpal4::gameplay::GameplayCatalog;
use crate::openpal4::states::persistent_state::{Pal4PersistentState, PLAYER_COUNT};

use super::catalog::{CombatCatalog, PrizeCategory};
use super::formulas::{
    atb_duration_ms, basic_physical_damage, block_rate, crit_rate, flee_rate,
    initial_atb_progress, magic_damage, protect_rate, roll_hit, roll_joint_attack,
    skill_physical_damage,
};
use super::rng::CombatRng;
use super::state::{
    BattleConfig, BattleOutcome, BattlePhase, CombatCommand, CombatEvent, CombatSide, CombatTarget,
    Combatant, CombatantId, CombatantStats, PrizeTracker, ReserveMember, StatusKind,
};

pub const MAX_ACTIVE_PLAYERS: usize = 3;
pub const MAX_ENEMIES: usize = 6;

/// Deterministic PAL4 ATB battle simulation core.
pub struct BattleSimulation {
    pub gameplay: Rc<GameplayCatalog>,
    pub catalog: Rc<CombatCatalog>,
    pub config: BattleConfig,
    pub phase: BattlePhase,
    pub bout_count: u32,
    pub combatants: Vec<Combatant>,
    pub reserve: Vec<ReserveMember>,
    pub prize_tracker: PrizeTracker,
    pub last_hit_actor: Option<CombatantId>,
    pub killer_actors: Vec<CombatantId>,
    pub stolen_items: Vec<(i32, i32)>,
    pub stolen_money: i32,
    pub consumed_items: Vec<(i32, i32)>,
    pub consumed_money: i32,
    pub rng: CombatRng,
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
        ensure!(!monster_ids.is_empty(), "cannot start combat with 0 monsters");
        let mut rng = CombatRng::new(config.rng_seed);
        let mut combatants = Vec::new();
        let mut reserve = Vec::new();
        let mut next_id: CombatantId = 0;

        let mut ordered_roles: Vec<usize> = (0..PLAYER_COUNT)
            .filter(|&slot| state.player(slot).is_some_and(|p| p.in_team))
            .collect();
        if ordered_roles.is_empty() {
            ordered_roles.push(0);
        }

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
            let stats = CombatantStats::from_character_stats(
                &total_stats,
                member.level.max(1),
                0,
                Default::default(),
            );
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
            let stunts: Vec<i32> = gameplay
                .stunts
                .values()
                .filter(|s| {
                    let req = s.level_limits[role_slot];
                    req > 0 && member.level >= req
                })
                .map(|s| s.id)
                .collect();

            if idx < MAX_ACTIVE_PLAYERS {
                let init_atb = initial_atb_progress(&catalog.formulas, &mut rng);
                combatants.push(Combatant {
                    id: next_id,
                    side: CombatSide::Player,
                    slot: idx,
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
                    atb_progress: init_atb,
                    defending: false,
                    fled: false,
                    statuses: Vec::new(),
                    magics,
                    stunts,
                    experience_reward: 0,
                    atk_added_rage: 10,
                    stealable_item_id: 0,
                    stealable_item_count: 0,
                    stealable_money: 0,
                    acted_count: 0,
                    took_damage: false,
                });
                next_id += 1;
            } else {
                reserve.push(ReserveMember {
                    role_slot,
                    name,
                    model,
                    stats,
                    hp,
                    mp,
                    rage,
                    magics,
                    stunts,
                });
            }
        }

        let mut any_boss = false;
        for (slot, &monster_id) in monster_ids.iter().take(MAX_ENEMIES).enumerate() {
            let def = catalog
                .monsters
                .get(&monster_id)
                .ok_or_else(|| anyhow::anyhow!("unknown PAL4 monster ID {monster_id}"))?;
            if def.is_boss {
                any_boss = true;
            }
            let init_atb = initial_atb_progress(&catalog.formulas, &mut rng);
            combatants.push(Combatant::from_monster(next_id, slot, def, init_atb));
            next_id += 1;
        }

        let mut cfg = config;
        if any_boss {
            cfg.allow_flee = false;
        }

        Ok(Self {
            gameplay,
            catalog,
            config: cfg,
            phase: BattlePhase::AtbRunning,
            bout_count: 1,
            combatants,
            reserve,
            prize_tracker: PrizeTracker::default(),
            last_hit_actor: None,
            killer_actors: Vec::new(),
            stolen_items: Vec::new(),
            stolen_money: 0,
            consumed_items: Vec::new(),
            consumed_money: 0,
            rng,
        })
    }

    /// Creates a minimal battle directly from pre-built combatants (used in unit tests).
    pub fn from_combatants(
        gameplay: Rc<GameplayCatalog>,
        catalog: Rc<CombatCatalog>,
        combatants: Vec<Combatant>,
        config: BattleConfig,
    ) -> Self {
        let rng = CombatRng::new(config.rng_seed);
        Self {
            gameplay,
            catalog,
            config,
            phase: BattlePhase::AtbRunning,
            bout_count: 1,
            combatants,
            reserve: Vec::new(),
            prize_tracker: PrizeTracker::default(),
            last_hit_actor: None,
            killer_actors: Vec::new(),
            stolen_items: Vec::new(),
            stolen_money: 0,
            consumed_items: Vec::new(),
            consumed_money: 0,
            rng,
        }
    }

    pub fn combatant(&self, id: CombatantId) -> Option<&Combatant> {
        self.combatants.iter().find(|c| c.id == id)
    }

    pub fn combatant_mut(&mut self, id: CombatantId) -> Option<&mut Combatant> {
        self.combatants.iter_mut().find(|c| c.id == id)
    }

    pub fn alive_ids(&self, side: CombatSide) -> Vec<CombatantId> {
        self.combatants
            .iter()
            .filter(|c| c.side == side && c.alive())
            .map(|c| c.id)
            .collect()
    }

    pub fn outcome(&self) -> BattleOutcome {
        if let BattlePhase::Ended(o) = self.phase {
            return o;
        }
        let players_alive = self
            .combatants
            .iter()
            .any(|c| c.side == CombatSide::Player && c.alive());
        let enemies_alive = self
            .combatants
            .iter()
            .any(|c| c.side == CombatSide::Enemy && c.alive());
        if !players_alive {
            BattleOutcome::Defeat
        } else if !enemies_alive {
            BattleOutcome::Victory
        } else {
            BattleOutcome::Ongoing
        }
    }

    /// Advances the ATB timeline by `delta_ms`.
    /// Stops as soon as a player combatant is ready for manual input, or resolves
    /// enemy / auto-controlled turns automatically.
    pub fn tick(&mut self, delta_ms: f32) -> Vec<CombatEvent> {
        let mut events = Vec::new();
        if !matches!(self.phase, BattlePhase::AtbRunning) || delta_ms <= 0.0 {
            return events;
        }

        // Advance ATB for all alive, non-bound/non-sleeping combatants.
        for c in &mut self.combatants {
            if !c.can_fill_atb() {
                continue;
            }
            let dur = atb_duration_ms(&self.catalog.formulas, c.effective_speed() as f32);
            c.atb_progress = (c.atb_progress + delta_ms / dur).min(1.0);
        }

        // Find the ready combatant with the highest ATB (tie-break: higher speed, lower id).
        while matches!(self.phase, BattlePhase::AtbRunning) {
            let next_ready = self
                .combatants
                .iter()
                .filter(|c| c.can_fill_atb() && c.atb_progress >= 1.0)
                .max_by(|a, b| {
                    a.atb_progress
                        .total_cmp(&b.atb_progress)
                        .then_with(|| a.effective_speed().cmp(&b.effective_speed()))
                        .then_with(|| b.id.cmp(&a.id))
                })
                .map(|c| (c.id, c.side, c.has_status(StatusKind::Mad), c.has_status(StatusKind::Disorder)));

            let Some((actor_id, side, is_mad, is_disordered)) = next_ready else {
                break;
            };

            if let Some(c) = self.combatant_mut(actor_id) {
                c.defending = false;
            }
            events.push(CombatEvent::TurnReady { actor: actor_id });

            if side == CombatSide::Player && !self.config.auto_fight && !is_mad && !is_disordered {
                self.phase = BattlePhase::AwaitingPlayerCommand(actor_id);
                break;
            }

            // Enemy turn or auto-controlled player turn.
            let cmd = self.choose_default_command(actor_id, is_disordered);
            if let Ok(mut step_events) = self.execute_command(actor_id, cmd) {
                events.append(&mut step_events);
            }
        }

        events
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
        self.execute_command(actor_id, command)
    }

    /// Runs automatic combat until the battle ends (`速战` / `quickCombat`).
    pub fn run_quick_combat(&mut self, max_steps: usize) -> Vec<CombatEvent> {
        self.config.quick_combat = true;
        self.config.auto_fight = true;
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
        all_events
    }

    fn choose_default_command(&mut self, actor_id: CombatantId, disordered: bool) -> CombatCommand {
        let side = self
            .combatant(actor_id)
            .map(|c| c.side)
            .unwrap_or(CombatSide::Enemy);
        let candidates: Vec<CombatantId> = if disordered {
            self.combatants
                .iter()
                .filter(|c| c.alive() && c.id != actor_id)
                .map(|c| c.id)
                .collect()
        } else {
            let opp = match side {
                CombatSide::Player => CombatSide::Enemy,
                CombatSide::Enemy => CombatSide::Player,
            };
            self.alive_ids(opp)
        };
        if candidates.is_empty() {
            return CombatCommand::Defend;
        }
        let idx = (self.rng.next_u32() as usize) % candidates.len();
        CombatCommand::Attack {
            target: candidates[idx],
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

        if let Some(c) = self.combatant_mut(actor_id) {
            c.acted_count += 1;
        }
        if actor_side == CombatSide::Player {
            self.prize_tracker.record(PrizeCategory::TakeAction);
        }

        match command {
            CombatCommand::Attack { target } => {
                self.resolve_basic_attack(actor_id, target, &mut events)?;
            }
            CombatCommand::Defend => {
                if let Some(c) = self.combatant_mut(actor_id) {
                    c.defending = true;
                    c.add_rage(5);
                }
                events.push(CombatEvent::DefendStarted { actor: actor_id });
            }
            CombatCommand::Flee => {
                self.resolve_flee(actor_id, &mut events);
            }
            CombatCommand::Swap { reserve_role_slot } => {
                self.resolve_swap(actor_id, reserve_role_slot, &mut events)?;
            }
            CombatCommand::Magic { magic_id, target } => {
                self.resolve_magic(actor_id, magic_id, target, &mut events)?;
            }
            CombatCommand::Stunt { stunt_id, target } => {
                self.resolve_stunt(actor_id, stunt_id, target, &mut events)?;
            }
            CombatCommand::Item { item_id, target } => {
                self.resolve_item(actor_id, item_id, target, &mut events)?;
            }
        }

        // End of turn: reset ATB, tick periodic statuses & durations.
        if let Some(c) = self.combatant_mut(actor_id) {
            c.atb_progress = 0.0;
        }
        self.tick_actor_statuses(actor_id, &mut events);

        let outcome = self.outcome();
        if outcome != BattleOutcome::Ongoing {
            self.phase = BattlePhase::Ended(outcome);
            events.push(CombatEvent::BattleEnded { outcome });
        } else {
            self.phase = BattlePhase::AtbRunning;
            if actor_side == CombatSide::Player {
                self.bout_count += 1;
            }
        }

        Ok(events)
    }

    fn resolve_basic_attack(
        &mut self,
        attacker_id: CombatantId,
        raw_target_id: CombatantId,
        events: &mut Vec<CombatEvent>,
    ) -> Result<()> {
        let attacker = self
            .combatant(attacker_id)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("missing attacker {attacker_id}"))?;

        // Re-target if chosen target is already dead.
        let target_id = if self.combatant(raw_target_id).is_some_and(Combatant::alive) {
            raw_target_id
        } else {
            let opp = match attacker.side {
                CombatSide::Player => CombatSide::Enemy,
                CombatSide::Enemy => CombatSide::Player,
            };
            let Some(fallback) = self.alive_ids(opp).into_iter().next() else {
                return Ok(());
            };
            fallback
        };

        // Protect (援护) check when an enemy attacks a low-HP player.
        let (effective_target_id, protected_by) = self.check_protect(attacker.side, target_id);
        let target = self
            .combatant(effective_target_id)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("missing target {effective_target_id}"))?;

        if attacker.side == CombatSide::Player {
            self.prize_tracker.record(PrizeCategory::PhysicalAtk);
        }

        let hit = roll_hit(
            &self.catalog.formulas,
            attacker.stats.level,
            attacker.effective_speed(),
            attacker.stats.additional_hitting,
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
            return Ok(());
        }

        let blocked = self.rng.chance(block_rate(target.stats.fend_off));
        if blocked {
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
                damage: 0,
                reflect_damage: 0,
            });
            return Ok(());
        }

        let is_crit = self.rng.chance(crit_rate(
            &self.catalog.formulas,
            attacker.effective_lucky(),
            attacker.stats.additional_critical,
            target.effective_lucky(),
        ));
        if is_crit && attacker.side == CombatSide::Player {
            self.prize_tracker.record(PrizeCategory::Critical);
        }

        let dmg_out = if target.has_status(StatusKind::ImmunePhysical) {
            Default::default()
        } else {
            basic_physical_damage(
                &self.catalog.formulas,
                &attacker.damage_view(1.0),
                &target.damage_view(1.0),
                is_crit,
                &mut self.rng,
            )
        };

        // Apply damage and rage gain.
        let target_died = self.apply_damage(effective_target_id, dmg_out.target_damage, Some(attacker_id), events);
        if let Some(a) = self.combatant_mut(attacker_id) {
            a.add_rage(a.atk_added_rage.max(5));
        }
        if dmg_out.target_damage > 0 {
            if let Some(t) = self.combatant_mut(effective_target_id) {
                t.add_rage(5);
                // Physical damage wakes sleeping target.
                t.statuses.retain(|s| s.kind != StatusKind::Sleep);
            }
        }
        if dmg_out.reflect_damage > 0 {
            self.apply_damage(attacker_id, dmg_out.reflect_damage, Some(effective_target_id), events);
        }

        events.push(CombatEvent::AttackPerformed {
            attacker: attacker_id,
            target: effective_target_id,
            protected_by,
            hit: true,
            blocked: false,
            crit: is_crit,
            damage: dmg_out.target_damage,
            reflect_damage: dmg_out.reflect_damage,
        });

        // Counterpunch check if target survived.
        if !target_died && target.stats.counterpunch_rate > 0.0 && self.rng.chance(target.stats.counterpunch_rate) {
            let counter_out = basic_physical_damage(
                &self.catalog.formulas,
                &target.damage_view(1.0),
                &attacker.damage_view(1.0),
                false,
                &mut self.rng,
            );
            self.apply_damage(attacker_id, counter_out.target_damage, Some(effective_target_id), events);
            if target.side == CombatSide::Player {
                self.prize_tracker.record(PrizeCategory::ReactAtk);
            }
            events.push(CombatEvent::CounterAttack {
                attacker: effective_target_id,
                target: attacker_id,
                damage: counter_out.target_damage,
            });
        }

        // Joint attack (合击) check when a player attacks an alive enemy.
        if attacker.side == CombatSide::Player && !target_died {
            let partner_candidate = self
                .combatants
                .iter()
                .find(|c| {
                    c.side == CombatSide::Player
                        && c.id != attacker_id
                        && c.alive()
                        && c.atb_progress >= self.catalog.formulas.joint_atk_atb_threshold()
                })
                .cloned();
            if let Some(partner) = partner_candidate {
                if roll_joint_attack(&self.catalog.formulas, partner.atb_progress, &mut self.rng) {
                    let joint_out = basic_physical_damage(
                        &self.catalog.formulas,
                        &partner.damage_view(1.0),
                        &target.damage_view(1.0),
                        false,
                        &mut self.rng,
                    );
                    self.apply_damage(
                        effective_target_id,
                        joint_out.target_damage,
                        Some(partner.id),
                        events,
                    );
                    self.prize_tracker.record(PrizeCategory::JointAtk);
                    events.push(CombatEvent::JointAttackTriggered {
                        leader: attacker_id,
                        partner: partner.id,
                        target: effective_target_id,
                        damage: joint_out.target_damage,
                    });
                }
            }
        }

        Ok(())
    }

    fn check_protect(
        &mut self,
        attacker_side: CombatSide,
        target_id: CombatantId,
    ) -> (CombatantId, Option<CombatantId>) {
        if attacker_side != CombatSide::Enemy {
            return (target_id, None);
        }
        let Some(target) = self.combatant(target_id) else {
            return (target_id, None);
        };
        if target.side != CombatSide::Player || target.hp * 4 > target.stats.max_hp {
            return (target_id, None);
        }
        let target_role = target.role_slot.unwrap_or(0);
        let candidates: Vec<(CombatantId, usize)> = self
            .combatants
            .iter()
            .filter(|c| {
                c.side == CombatSide::Player
                    && c.id != target_id
                    && c.alive()
                    && c.hp * 2 > c.stats.max_hp
            })
            .filter_map(|c| c.role_slot.map(|rs| (c.id, rs)))
            .collect();
        for (ally_id, ally_role) in candidates {
            let favor = self.config.favor.get(ally_role).copied().unwrap_or(0) as f32;
            let prob = protect_rate(&self.catalog.formulas, favor, target_role == 1);
            if self.rng.chance(prob) {
                self.prize_tracker.record(PrizeCategory::Protect);
                return (ally_id, Some(ally_id));
            }
        }
        (target_id, None)
    }

    fn resolve_flee(&mut self, actor_id: CombatantId, events: &mut Vec<CombatEvent>) {
        let actor_side = self
            .combatant(actor_id)
            .map(|c| c.side)
            .unwrap_or(CombatSide::Player);
        if actor_side == CombatSide::Player && !self.config.allow_flee {
            self.prize_tracker.record(PrizeCategory::FleeFail);
            events.push(CombatEvent::FleeAttempt {
                actor: actor_id,
                succeeded: false,
            });
            return;
        }
        let avg_speed = |side: CombatSide| -> f32 {
            let mut sum = 0.0;
            let mut count = 0.0;
            for c in &self.combatants {
                if c.side == side && c.alive() {
                    sum += c.effective_speed() as f32;
                    count += 1.0;
                }
            }
            if count > 0.0 { sum / count } else { 1.0 }
        };
        let prob = flee_rate(
            &self.catalog.formulas,
            avg_speed(CombatSide::Player),
            avg_speed(CombatSide::Enemy),
        );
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

        let incoming = self.reserve.remove(res_idx);
        let outgoing = &mut self.combatants[active_idx];
        let slot = outgoing.slot;
        let out_role = outgoing.role_slot.unwrap_or(0);

        let moved_to_reserve = ReserveMember {
            role_slot: out_role,
            name: outgoing.name.clone(),
            model: outgoing.model.clone(),
            stats: outgoing.stats.clone(),
            hp: outgoing.hp,
            mp: outgoing.mp,
            rage: outgoing.rage,
            magics: outgoing.magics.clone(),
            stunts: outgoing.stunts.clone(),
        };

        outgoing.role_slot = Some(incoming.role_slot);
        outgoing.name = incoming.name;
        outgoing.model = incoming.model;
        outgoing.stats = incoming.stats;
        outgoing.hp = incoming.hp;
        outgoing.mp = incoming.mp;
        outgoing.rage = incoming.rage;
        outgoing.magics = incoming.magics;
        outgoing.stunts = incoming.stunts;
        outgoing.statuses.clear();
        outgoing.defending = false;

        self.reserve.push(moved_to_reserve);
        events.push(CombatEvent::MemberSwapped {
            slot,
            out_role,
            in_role: reserve_role_slot,
        });
        Ok(())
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
        });

        let targets = self.expand_targets(caster_id, target);
        let hit_extra = self
            .catalog
            .magic_meta
            .get(&magic_id)
            .map(|m| m.hit_extra)
            .unwrap_or(0.0);
        self.apply_skill_chain(
            caster_id,
            magic.attached_skill,
            Some(magic.element),
            hit_extra,
            &targets,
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
        }
        events.push(CombatEvent::StuntUsed {
            caster: caster_id,
            stunt_id,
            rage_cost: stunt.consumed_rage,
        });

        let targets = self.expand_targets(caster_id, target);
        if let Some(meta) = meta {
            self.apply_skill_chain(
                caster_id,
                meta.attached_skill,
                None,
                meta.hit_extra,
                &targets,
                events,
            );
        }
        Ok(())
    }

    fn resolve_item(
        &mut self,
        actor_id: CombatantId,
        item_id: i32,
        target: CombatTarget,
        events: &mut Vec<CombatEvent>,
    ) -> Result<()> {
        let prop = self
            .gameplay
            .properties
            .get(&item_id)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("unknown item {item_id}"))?;
        if let Some(c) = self.combatant(actor_id) {
            if c.side == CombatSide::Player {
                self.prize_tracker.record(PrizeCategory::UseProperty);
            }
        }
        self.consumed_items.push((item_id, 1));
        events.push(CombatEvent::ItemUsed {
            actor: actor_id,
            item_id,
        });

        let targets = self.expand_targets(actor_id, target);
        self.apply_skill_chain(actor_id, prop.skill_id, None, 0.0, &targets, events);
        Ok(())
    }

    fn expand_targets(&self, actor_id: CombatantId, target: CombatTarget) -> Vec<CombatantId> {
        let side = self
            .combatant(actor_id)
            .map(|c| c.side)
            .unwrap_or(CombatSide::Player);
        let opp = match side {
            CombatSide::Player => CombatSide::Enemy,
            CombatSide::Enemy => CombatSide::Player,
        };
        match target {
            CombatTarget::Single(id) => vec![id],
            CombatTarget::AllEnemies => self.alive_ids(opp),
            CombatTarget::AllAllies => self.alive_ids(side),
            CombatTarget::SelfOnly => vec![actor_id],
        }
    }

    /// Core skill chain executor (expanded to all 30 native skill functions in `combat-skills-effects`).
    fn apply_skill_chain(
        &mut self,
        caster_id: CombatantId,
        mut skill_id: i32,
        element_hint: Option<usize>,
        hit_extra: f32,
        targets: &[CombatantId],
        events: &mut Vec<CombatEvent>,
    ) {
        let mut depth = 0;
        while skill_id > 0 && depth < 16 {
            depth += 1;
            let Some(skill) = self.gameplay.skills.get(&skill_id).cloned() else {
                break;
            };
            let caster = match self.combatant(caster_id).cloned() {
                Some(c) => c,
                None => break,
            };

            match skill.function {
                // 9116: Magic elemental damage (`pal4_dump.exe` `0x57f840` -> `0x57c790`).
                9116 => {
                    let elem = element_hint.unwrap_or(skill.parameters[1].max(0.0) as usize).min(4);
                    let power = if skill.parameters[0] > 0.0 {
                        skill.parameters[0]
                    } else {
                        1.0
                    };
                    for &tid in targets {
                        let Some(tgt) = self.combatant(tid).cloned() else {
                            continue;
                        };
                        if !tgt.alive() {
                            continue;
                        }
                        if !roll_hit(
                            &self.catalog.formulas,
                            caster.stats.level,
                            caster.effective_speed(),
                            caster.stats.additional_hitting,
                            tgt.stats.level,
                            tgt.effective_speed(),
                            hit_extra,
                            &mut self.rng,
                        ) {
                            continue;
                        }
                        if tgt.has_status(StatusKind::ImmuneMagic) {
                            continue;
                        }
                        let out = magic_damage(
                            &self.catalog.formulas,
                            &caster.damage_view(1.0),
                            &tgt.damage_view(1.0),
                            elem,
                            power,
                            &mut self.rng,
                        );
                        self.apply_damage(tid, out.target_damage, Some(caster_id), events);
                        if out.reflect_damage > 0 {
                            self.apply_damage(caster_id, out.reflect_damage, Some(tid), events);
                        }
                    }
                }
                // 9117: Physical / stunt skill damage (`pal4_dump.exe` `0x57fa50` -> `0x57c940`).
                9117 => {
                    let power = if skill.parameters[0] > 0.0 {
                        skill.parameters[0]
                    } else {
                        1.0
                    };
                    for &tid in targets {
                        let Some(tgt) = self.combatant(tid).cloned() else {
                            continue;
                        };
                        if !tgt.alive() || tgt.has_status(StatusKind::ImmunePhysical) {
                            continue;
                        }
                        let out = skill_physical_damage(
                            &self.catalog.formulas,
                            &caster.damage_view(1.0),
                            &tgt.damage_view(1.0),
                            power,
                        );
                        self.apply_damage(tid, out.target_damage, Some(caster_id), events);
                        if out.reflect_damage > 0 {
                            self.apply_damage(caster_id, out.reflect_damage, Some(tid), events);
                        }
                    }
                }
                // 9118: Direct HP/MP recovery or fixed damage (`pal4_dump.exe` `0x57fbe0`).
                9118 => {
                    let p = skill.parameters;
                    for &tid in targets {
                        for start in [3, 6] {
                            let stat_code = p[start] as i32;
                            let amount = p[start + 1];
                            let proportional = p[start + 2] == 4.0;
                            if stat_code == 0 || amount == 0.0 {
                                continue;
                            }
                            if let Some(tgt) = self.combatant_mut(tid) {
                                if !tgt.alive() {
                                    continue;
                                }
                                if stat_code == 2 {
                                    let delta = if proportional {
                                        (tgt.stats.max_hp as f32 * amount).round() as i32
                                    } else {
                                        amount.round() as i32
                                    };
                                    let applied = tgt.apply_hp_delta(delta);
                                    events.push(CombatEvent::HpChanged {
                                        target: tid,
                                        delta: applied,
                                        new_hp: tgt.hp,
                                    });
                                } else if stat_code == 6 {
                                    let delta = if proportional {
                                        (tgt.stats.max_mp as f32 * amount).round() as i32
                                    } else {
                                        amount.round() as i32
                                    };
                                    let applied = tgt.apply_mp_delta(delta);
                                    events.push(CombatEvent::MpChanged {
                                        target: tid,
                                        delta: applied,
                                        new_mp: tgt.mp,
                                    });
                                }
                            }
                        }
                    }
                }
                _ => {}
            }

            skill_id = skill.attached;
        }
    }

    pub(crate) fn apply_damage(
        &mut self,
        target_id: CombatantId,
        damage: i32,
        attacker_id: Option<CombatantId>,
        events: &mut Vec<CombatEvent>,
    ) -> bool {
        let Some(tgt) = self.combatant_mut(target_id) else {
            return false;
        };
        let was_alive = tgt.alive();
        let delta = tgt.apply_hp_delta(-damage);
        let new_hp = tgt.hp;
        let side = tgt.side;
        events.push(CombatEvent::HpChanged {
            target: target_id,
            delta,
            new_hp,
        });
        if was_alive && new_hp <= 0 {
            if side == CombatSide::Enemy {
                self.prize_tracker.record(PrizeCategory::MonsterDead);
                self.last_hit_actor = attacker_id;
                if let Some(aid) = attacker_id {
                    self.killer_actors.push(aid);
                }
            } else {
                self.prize_tracker.record(PrizeCategory::RoleDead);
            }
            events.push(CombatEvent::CombatantDefeated {
                id: target_id,
                by: attacker_id,
            });
            return true;
        }
        false
    }

    fn tick_actor_statuses(&mut self, actor_id: CombatantId, events: &mut Vec<CombatEvent>) {
        let mut expired = Vec::new();
        let mut periodic_deltas = Vec::new();
        if let Some(c) = self.combatant_mut(actor_id) {
            for s in &mut c.statuses {
                if s.periodic_hp_delta != 0 {
                    periodic_deltas.push(s.periodic_hp_delta);
                } else if s.periodic_hp_ratio != 0.0 {
                    periodic_deltas.push((c.stats.max_hp as f32 * s.periodic_hp_ratio).round() as i32);
                }
                if s.remaining_turns > 0 {
                    s.remaining_turns -= 1;
                    if s.remaining_turns == 0 {
                        expired.push(s.kind);
                    }
                }
            }
            c.statuses.retain(|s| s.remaining_turns != 0);
        }
        for delta in periodic_deltas {
            if delta < 0 {
                self.apply_damage(actor_id, -delta, None, events);
            } else if let Some(c) = self.combatant_mut(actor_id) {
                let applied = c.apply_hp_delta(delta);
                events.push(CombatEvent::HpChanged {
                    target: actor_id,
                    delta: applied,
                    new_hp: c.hp,
                });
            }
        }
        for kind in expired {
            events.push(CombatEvent::StatusExpired {
                target: actor_id,
                kind,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal4::combat::state::CombatantStats;

    fn make_combatant(id: CombatantId, side: CombatSide, speed: i32, hp: i32, phys: i32) -> Combatant {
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
            statuses: Vec::new(),
            magics: Vec::new(),
            stunts: Vec::new(),
            experience_reward: 50,
            atk_added_rage: 10,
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
        assert!(events
            .iter()
            .any(|e| matches!(e, CombatEvent::BattleEnded { outcome: BattleOutcome::Victory })));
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
        let mut sim = BattleSimulation::from_combatants(gameplay, catalog, vec![player, enemy], cfg);

        sim.tick(10.0);
        assert_eq!(sim.phase, BattlePhase::AwaitingPlayerCommand(0));
        let events = sim.submit_command(0, CombatCommand::Flee).unwrap();
        assert!(events
            .iter()
            .any(|e| matches!(e, CombatEvent::FleeAttempt { succeeded: false, .. })));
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
}
