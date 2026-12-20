//! Data-driven PAL4 enemy AI powered by `Pal4db.db::AiConfig` and `AiProperty`.
//!
//! Matches original `pal4_dump.exe` (`cbActorAi`):
//! - `cbActorAi::getTeamState` (`0x5604f0..0x5609f1`) — 8 states (`0..=7`, `EATS_NORMAL = 5`)
//! - `cbActorAi::getEnemyState` (`0x560a00..0x560d80`) — 4 states (`0..=3`, `EAES_NORMAL = 3`)
//! - `cbActorAi::takeAction` (`0x55ed40..0x55f5e2`) — `(rand() % 1000) * 0.001` cumulative intervals
//! - `AI_CMD_TYPE`: `0` = Attack, `1` = Other, `2` = Cure, `4` = Summon, `5` = Revive
//! - `cbActorAi::selectTargetFromList` (`0x561270..0x561680`) — wounded-only Cure, dead-only Revive,
//!   and lowest raw HP (`for_the_dangerous`) target selection.

use super::battle::BattleSimulation;
use super::catalog::AiPropertyDefinition;
use super::state::{CombatCommand, CombatSide, CombatTarget, Combatant, CombatantId, StatusKind};

/// `cbActorAi::getTeamState` enum values from `pal4_dump.exe`.
pub const EATS_SELF_IN_DANGER: i32 = 0;
pub const EATS_SELF_WOUNDED: i32 = 1;
pub const EATS_TEAMMATE_SLAUGHTERED: i32 = 2;
pub const EATS_TEAMMATE_IN_DANGER: i32 = 3;
pub const EATS_TEAMMATE_WOUNDED: i32 = 4;
pub const EATS_NORMAL: i32 = 5;
pub const EATS_SPECIAL_ROUND: i32 = 6;
pub const EATS_PERIODIC_ROUND: i32 = 7;

/// `cbActorAi::getEnemyState` enum values from `pal4_dump.exe`.
pub const EAES_ENEMY_SLAUGHTERED: i32 = 0;
pub const EAES_ENEMY_IN_DANGER: i32 = 1;
pub const EAES_ENEMY_WOUNDED: i32 = 2;
pub const EAES_NORMAL: i32 = 3;

/// `AI_CMD_TYPE` values verified in `cbActorAi::do*Action` (`0x55f63c..0x560053`).
pub const AI_CMD_ATTACK: i32 = 0;
pub const AI_CMD_OTHER: i32 = 1;
pub const AI_CMD_CURE: i32 = 2;
pub const AI_CMD_SUMMON: i32 = 4;
pub const AI_CMD_REVIVE: i32 = 5;

/// Special `AI_TYPE` overrides returned by `Mad::getAiType` (`0x56ce20`) and
/// `Disorder::getAiType` (`0x56ce60`).
pub const AI_TYPE_MAD: i32 = 98;
pub const AI_TYPE_DISORDER: i32 = 99;

/// Chooses an action for an AI-controlled combatant (enemies, or Mad/Disordered actors of either
/// side) using its `effective_ai_type()` rows in `AiConfig`/`AiProperty`.
pub fn choose_enemy_command(
    sim: &mut BattleSimulation,
    actor_id: CombatantId,
) -> Option<CombatCommand> {
    let actor = sim.combatant(actor_id).cloned()?;
    let opp_side = match actor.side {
        CombatSide::Player => CombatSide::Enemy,
        CombatSide::Enemy => CombatSide::Player,
    };
    let alive_opponents = sim.alive_ids(opp_side);
    let lose_control = actor.has_status(StatusKind::Mad) || actor.has_status(StatusKind::Disorder);
    if alive_opponents.is_empty() && !lose_control {
        return None;
    }

    let ai_type = actor.effective_ai_type();
    sim.catalog.ai_configs.get(&ai_type)?;
    let (team_state, enemy_state) = classify_states(sim, &actor);
    // The native lookup does not substitute a normal-state or type-zero row.
    let prop = sim
        .catalog
        .ai_properties
        .get(&(ai_type, team_state, enemy_state))
        .cloned()?;

    // Original PAL4 `cbActorAi::takeAction` (`0x55ed89..0x55f5e2`):
    // The sample is stored to f32, but the inclusive cumulative cutoffs stay wide.
    let roll = sim.rng.next_f32() as f64;
    let mut cutoff = 0.0;
    let chosen = [
        ("cure", prop.cure_rate),
        ("special", prop.special_atk_rate),
        ("other", prop.other_rate),
        ("normal", prop.normal_atk_rate),
        ("flee", prop.flee_rate),
        ("summon", prop.summon_rate),
        ("revive", prop.revive_rate),
        ("assign", prop.skill_rate),
    ]
    .into_iter()
    .find_map(|(action, weight)| {
        cutoff += weight as f64;
        (roll <= cutoff).then_some(action)
    })?;

    let attack_candidates = attack_target_candidates(sim, &actor, &alive_opponents);
    let chosen_cmd = match chosen {
        "flee" if actor.side == CombatSide::Enemy && !actor.is_boss => Some(CombatCommand::Flee),
        "assign" if prop.assign_skill as i32 > 0 => {
            let assign_id = prop.assign_skill as i32;
            let assign_cmd_type = sim
                .gameplay
                .magics
                .get(&assign_id)
                .map(|m| m.ai_cmd_type)
                .or_else(|| sim.gameplay.stunts.get(&assign_id).map(|s| s.ai_cmd_type))
                .unwrap_or(AI_CMD_ATTACK);
            build_skill_or_magic_command(
                sim,
                &actor,
                assign_id,
                assign_cmd_type,
                Some(&prop),
                &alive_opponents,
            )
        }
        "cure" => pick_enemy_ability(sim, &actor, AI_CMD_CURE, &prop, &alive_opponents),
        "special" => pick_enemy_ability(sim, &actor, AI_CMD_ATTACK, &prop, &alive_opponents),
        "other" => pick_enemy_ability(sim, &actor, AI_CMD_OTHER, &prop, &alive_opponents),
        "summon" => pick_enemy_ability(sim, &actor, AI_CMD_SUMMON, &prop, &alive_opponents),
        "revive" => pick_enemy_ability(sim, &actor, AI_CMD_REVIVE, &prop, &alive_opponents),
        _ => None,
    };

    // A selected handler can fall back to normal attack, but a normal attack
    // with no target does not enqueue a substitute command.
    chosen_cmd.or_else(|| {
        select_target_from_list(sim, &attack_candidates, AI_CMD_ATTACK, &prop)
            .map(|target| CombatCommand::Attack { target })
    })
}

/// Evaluates `(team_state, enemy_state)` in the exact priority order verified in
/// `cbActorAi::getTeamState` (`0x5604f0..0x5609f1`) and `cbActorAi::getEnemyState` (`0x560a00..0x560d80`).
pub(crate) fn classify_states(sim: &BattleSimulation, actor: &Combatant) -> (i32, i32) {
    let Some(cfg) = sim.catalog.ai_configs.get(&actor.effective_ai_type()) else {
        return (EATS_NORMAL, EAES_NORMAL);
    };
    let self_hp_ratio = actor.hp as f32 / actor.stats.max_hp.max(1) as f32;
    let allies: Vec<&Combatant> = sim
        .combatants
        .iter()
        .filter(|c| c.side == actor.side)
        .collect();
    let enemies: Vec<&Combatant> = sim
        .combatants
        .iter()
        .filter(|c| c.side != actor.side)
        .collect();

    let special_round = cfg.bout_count as i32;
    let periodic_round = cfg.bout_times as i32;
    let dead_allies = allies.iter().filter(|c| !c.alive()).count();
    let ally_dead_rate = if allies.is_empty() {
        0.0
    } else {
        dead_allies as f32 / allies.len() as f32
    };
    let ally_in_danger = allies
        .iter()
        .any(|c| c.alive() && (c.hp as f32 / c.stats.max_hp.max(1) as f32) <= cfg.mate_in_danger);
    let ally_wounded = allies.iter().any(|c| {
        if !c.alive() {
            return false;
        }
        let r = c.hp as f32 / c.stats.max_hp.max(1) as f32;
        r >= cfg.min_mate_hp && r <= cfg.max_mate_hp
    });

    let team_state = if special_round > 0 && actor.action_count == special_round {
        EATS_SPECIAL_ROUND
    } else if periodic_round > 0
        && actor.action_count > 0
        && actor.action_count % periodic_round == 0
    {
        EATS_PERIODIC_ROUND
    } else if self_hp_ratio <= cfg.self_in_danger {
        EATS_SELF_IN_DANGER
    } else if self_hp_ratio >= cfg.min_self_hp && self_hp_ratio <= cfg.max_self_hp {
        EATS_SELF_WOUNDED
    } else if !allies.is_empty() && ally_dead_rate >= cfg.mate_dead {
        EATS_TEAMMATE_SLAUGHTERED
    } else if ally_in_danger {
        EATS_TEAMMATE_IN_DANGER
    } else if ally_wounded {
        EATS_TEAMMATE_WOUNDED
    } else {
        EATS_NORMAL
    };

    let dead_enemies = enemies.iter().filter(|c| !c.alive()).count();
    let enemy_dead_rate = if enemies.is_empty() {
        0.0
    } else {
        dead_enemies as f32 / enemies.len() as f32
    };
    let enemy_in_danger = enemies
        .iter()
        .any(|c| c.alive() && (c.hp as f32 / c.stats.max_hp.max(1) as f32) <= cfg.enemy_in_danger);
    let enemy_wounded = enemies.iter().any(|c| {
        if !c.alive() {
            return false;
        }
        let r = c.hp as f32 / c.stats.max_hp.max(1) as f32;
        r >= cfg.min_enemy_hp && r <= cfg.max_enemy_hp
    });

    let enemy_state = if !enemies.is_empty() && enemy_dead_rate >= cfg.enemy_dead {
        EAES_ENEMY_SLAUGHTERED
    } else if enemy_in_danger {
        EAES_ENEMY_IN_DANGER
    } else if enemy_wounded {
        EAES_ENEMY_WOUNDED
    } else {
        EAES_NORMAL
    };

    (team_state, enemy_state)
}

/// Candidate targets for hostile attacks: when Mad or Disordered (`0x56104c..0x561060`),
/// original PAL4 includes both other living allies and living enemies.
fn attack_target_candidates(
    sim: &BattleSimulation,
    actor: &Combatant,
    alive_players: &[CombatantId],
) -> Vec<CombatantId> {
    // `pal4_dump.exe` `0x57f148..0x57fbee`: AI target collection skips `Conceal` (`bodyState == 4`).
    if actor.has_status(StatusKind::Mad) || actor.has_status(StatusKind::Disorder) {
        sim.combatants
            .iter()
            .filter(|c| c.is_targetable() && c.id != actor.id)
            .map(|c| c.id)
            .collect()
    } else {
        alive_players
            .iter()
            .copied()
            .filter(|&id| sim.combatant(id).is_some_and(Combatant::is_targetable))
            .collect()
    }
}

/// Original PAL4 `cbActorAi::selectTargetFromList` (`0x561270..0x561680`):
/// - For `AI_CMD_CURE` (`2`): filters candidates to wounded actors (`hp < max_hp`); returns `None` if none.
/// - Compares the wide MT sample against the assigned weight, then the stored sample against
///   the cumulative weakest and random weights. A missing assigned target or a roll outside
///   all three ranges returns no target.
pub(crate) fn select_target_from_list(
    sim: &mut BattleSimulation,
    candidates: &[CombatantId],
    cmd_type: i32,
    prop: &AiPropertyDefinition,
) -> Option<CombatantId> {
    let pool: Vec<CombatantId> = if cmd_type == AI_CMD_CURE {
        candidates
            .iter()
            .copied()
            .filter(|&id| {
                sim.combatant(id)
                    .is_some_and(|c| c.alive() && c.hp < c.stats.max_hp)
            })
            .collect()
    } else {
        candidates.to_vec()
    };
    if pool.is_empty() {
        return None;
    }

    let wide_roll = sim.rng.next_probability_wide();

    if wide_roll < prop.for_assign_target as f64 {
        let assign_id = prop.assign_target as i32;
        let matching: Vec<CombatantId> = pool
            .iter()
            .copied()
            .filter(|&id| {
                sim.combatant(id).is_some_and(|c| {
                    c.monster_id == Some(assign_id)
                        || c.role_slot.is_some_and(|slot| {
                            slot as i32 == assign_id || (101 + slot as i32) == assign_id
                        })
                })
            })
            .collect();
        return pick_ai_pool(sim, &matching);
    }

    let roll = wide_roll as f32;
    let weakest_cutoff = prop.for_assign_target + prop.for_the_dangerous;
    if roll < weakest_cutoff {
        // Verified at `0x561654..0x56166a`: compares raw current HP (`vtable+0x34(7)`), not ratio.
        return pool
            .iter()
            .copied()
            .min_by_key(|&id| sim.combatant(id).map(|c| c.hp).unwrap_or(i32::MAX));
    }

    if (roll as f64) < weakest_cutoff as f64 + prop.for_random as f64 {
        return pick_ai_pool(sim, &pool);
    }
    None
}

fn pick_ai_pool<T: Copy>(sim: &mut BattleSimulation, pool: &[T]) -> Option<T> {
    if pool.is_empty() {
        return None;
    }
    // Both branches truncate a wide interpolation over [0, count), not an MT remainder.
    let index = (sim.rng.next_probability_wide() * pool.len() as f32 as f64) as usize;
    pool.get(index).copied()
}

fn pick_enemy_ability(
    sim: &mut BattleSimulation,
    actor: &Combatant,
    cmd_type: i32,
    prop: &AiPropertyDefinition,
    alive_players: &[CombatantId],
) -> Option<CombatCommand> {
    // The handlers build one command per ability class, resolving each
    // candidate's target before sampling the final command list.
    let magics: Vec<_> = actor
        .magics
        .iter()
        .copied()
        .filter(|&id| {
            actor.can_use_magic()
                && !sim.is_skill_forbidden(actor.id, id)
                && sim
                    .gameplay
                    .magics
                    .get(&id)
                    .is_some_and(|m| m.ai_cmd_type == cmd_type && actor.mp >= m.consumed_mp)
        })
        .collect();
    let magic = pick_ai_pool(sim, &magics).and_then(|magic_id| {
        let target_code = sim.gameplay.magics[&magic_id].target;
        let target =
            resolve_ability_target(sim, actor, target_code, cmd_type, Some(prop), alive_players)?;
        Some(CombatCommand::Magic { magic_id, target })
    });
    let stunts: Vec<_> = actor
        .stunts
        .iter()
        .copied()
        .filter(|&id| {
            actor.can_use_stunt()
                && !sim.is_skill_forbidden(actor.id, id)
                && sim
                    .gameplay
                    .stunts
                    .get(&id)
                    .is_some_and(|s| s.ai_cmd_type == cmd_type && actor.rage >= s.consumed_rage)
        })
        .collect();
    let stunt = pick_ai_pool(sim, &stunts).and_then(|stunt_id| {
        let target_code = sim.gameplay.stunts[&stunt_id].target;
        let target =
            resolve_ability_target(sim, actor, target_code, cmd_type, Some(prop), alive_players)?;
        Some(CombatCommand::Stunt { stunt_id, target })
    });
    let candidates = [magic, stunt];
    let count = candidates.iter().flatten().count();
    if count == 0 {
        return None;
    }
    let index = sim.rng.next_u32() as usize % count;
    candidates.into_iter().flatten().nth(index)
}

fn build_skill_or_magic_command(
    sim: &mut BattleSimulation,
    actor: &Combatant,
    ability_id: i32,
    cmd_type: i32,
    prop: Option<&AiPropertyDefinition>,
    alive_players: &[CombatantId],
) -> Option<CombatCommand> {
    if sim.is_skill_forbidden(actor.id, ability_id) {
        return None;
    }
    if let Some(m) = sim.gameplay.magics.get(&ability_id) {
        if !actor.can_use_magic() || actor.mp < m.consumed_mp {
            return None;
        }
        let target = resolve_ability_target(sim, actor, m.target, cmd_type, prop, alive_players)?;
        return Some(CombatCommand::Magic {
            magic_id: ability_id,
            target,
        });
    }
    if let Some(s) = sim.gameplay.stunts.get(&ability_id) {
        if !actor.can_use_stunt() || actor.rage < s.consumed_rage {
            return None;
        }
        let target = resolve_ability_target(sim, actor, s.target, cmd_type, prop, alive_players)?;
        return Some(CombatCommand::Stunt {
            stunt_id: ability_id,
            target,
        });
    }
    None
}

fn resolve_ability_target(
    sim: &mut BattleSimulation,
    actor: &Combatant,
    target_code: i32,
    cmd_type: i32,
    prop: Option<&AiPropertyDefinition>,
    alive_players: &[CombatantId],
) -> Option<CombatTarget> {
    // Original PAL4 `selectTarget` (`0x560daf`): `cmd_type == AI_CMD_REVIVE` (`5`) specifically gathers dead teammates.
    if cmd_type == AI_CMD_REVIVE {
        let dead_allies: Vec<CombatantId> = sim
            .combatants
            .iter()
            .filter(|c| c.side == actor.side && !c.alive() && !c.fled)
            .map(|c| c.id)
            .collect();
        if dead_allies.is_empty() {
            return None;
        }
        if target_code == 3 {
            return Some(CombatTarget::AllAllies);
        }
        let chosen = if let Some(p) = prop {
            select_target_from_list(sim, &dead_allies, cmd_type, p)?
        } else {
            dead_allies[(sim.rng.next_u32() as usize) % dead_allies.len()]
        };
        return Some(CombatTarget::Single(chosen));
    }

    // Original PAL4 `cbActorAi::selectTarget` (`0x560e7e`, jump table `0x560f84`):
    // `0` = Self, `1` = Single Ally, `2` = Single Enemy, `3` = All Allies, `4` = All Enemies.
    // Under Mad (`0x62`) or Disorder (`0x63`), `0x56104c..0x5611ef` gathers all living targetable
    // combatants except self (both sides).
    let ally_candidates = |sim: &BattleSimulation| -> Vec<CombatantId> {
        if actor.has_status(StatusKind::Mad) || actor.has_status(StatusKind::Disorder) {
            sim.combatants
                .iter()
                .filter(|c| c.is_targetable() && c.id != actor.id)
                .map(|c| c.id)
                .collect()
        } else {
            sim.combatants
                .iter()
                .filter(|c| c.side == actor.side && c.is_targetable())
                .map(|c| c.id)
                .collect()
        }
    };

    let pick_from =
        |sim: &mut BattleSimulation, candidates: &[CombatantId]| -> Option<CombatantId> {
            if let Some(p) = prop {
                select_target_from_list(sim, candidates, cmd_type, p)
            } else if cmd_type == AI_CMD_CURE {
                candidates.iter().copied().find(|&id| {
                    sim.combatant(id)
                        .is_some_and(|c| c.alive() && c.hp < c.stats.max_hp)
                })
            } else if !candidates.is_empty() {
                Some(candidates[(sim.rng.next_u32() as usize) % candidates.len()])
            } else {
                None
            }
        };

    match target_code {
        0 => Some(CombatTarget::SelfOnly),
        1 => {
            let candidates = ally_candidates(sim);
            let chosen = pick_from(sim, &candidates)?;
            Some(CombatTarget::Single(chosen))
        }
        2 => {
            let candidates = attack_target_candidates(sim, actor, alive_players);
            let chosen = pick_from(sim, &candidates)?;
            Some(CombatTarget::Single(chosen))
        }
        3 => {
            // All Allies (`0x560f03`): still validates via `selectTargetFromList` (e.g. Cure
            // requires at least one wounded candidate). If Mad/Disorder picked an opposing unit,
            // AoE hits the opposing side instead.
            let candidates = ally_candidates(sim);
            let chosen = pick_from(sim, &candidates)?;
            if sim.combatant(chosen).is_some_and(|c| c.side != actor.side) {
                Some(CombatTarget::AllEnemies)
            } else {
                Some(CombatTarget::AllAllies)
            }
        }
        4 => {
            // All Enemies (`0x560e9a`): validates there is a valid target; under Mad/Disorder,
            // picking an ally redirects AoE to `AllAllies`.
            let candidates = attack_target_candidates(sim, actor, alive_players);
            let chosen = pick_from(sim, &candidates)?;
            if sim.combatant(chosen).is_some_and(|c| c.side == actor.side) {
                Some(CombatTarget::AllAllies)
            } else {
                Some(CombatTarget::AllEnemies)
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;
    use crate::openpal4::combat::battle::BattleSimulation;
    use crate::openpal4::combat::catalog::{
        AiConfigDefinition, AiPropertyDefinition, CombatCatalog,
    };
    use crate::openpal4::combat::state::{BattleConfig, CombatantStats};
    use crate::openpal4::gameplay::GameplayCatalog;

    fn make_unit(id: CombatantId, side: CombatSide, slot: usize, max_hp: i32) -> Combatant {
        Combatant {
            id,
            side,
            slot,
            role_slot: if side == CombatSide::Player {
                Some(slot)
            } else {
                None
            },
            monster_id: if side == CombatSide::Enemy {
                Some(2001)
            } else {
                None
            },
            name: format!("Unit{id}"),
            model: String::new(),
            is_boss: false,
            ai_type: if side == CombatSide::Enemy { 1 } else { 0 },
            stats: CombatantStats {
                max_hp,
                max_mp: 200,
                ..Default::default()
            },
            hp: max_hp,
            mp: 200,
            rage: 0,
            atb_progress: 0.0,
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
            experience_reward: 0,
            atk_added_rage: 3,
            stealable_item_id: 0,
            stealable_item_count: 0,
            stealable_money: 0,
            acted_count: 0,
            took_damage: false,
        }
    }

    fn make_sim_with_ai(cfg: AiConfigDefinition, prop: AiPropertyDefinition) -> BattleSimulation {
        let mut catalog = CombatCatalog::default();
        catalog.ai_configs.insert(cfg.ai_type, cfg);
        catalog
            .ai_properties
            .insert((prop.ai_type, prop.team_state, prop.enemy_state), prop);
        let combatants = vec![
            make_unit(0, CombatSide::Player, 0, 100),
            make_unit(1, CombatSide::Player, 1, 500),
            make_unit(2, CombatSide::Enemy, 0, 1000),
        ];
        BattleSimulation::from_combatants(
            Rc::new(GameplayCatalog::default()),
            Rc::new(catalog),
            combatants,
            BattleConfig::default(),
        )
    }

    #[test]
    fn ability_handlers_roll_each_class_then_choose_between_valid_commands() {
        use crate::openpal4::{
            combat::rng::CombatRng,
            gameplay::{MagicDefinition, StuntDefinition},
        };
        let prop = AiPropertyDefinition::default();
        let mut sim = make_sim_with_ai(AiConfigDefinition::default(), prop.clone());
        let gameplay = Rc::get_mut(&mut sim.gameplay).unwrap();
        for id in [6001, 6002] {
            gameplay.magics.insert(
                id,
                MagicDefinition {
                    id,
                    name: String::new(),
                    description: String::new(),
                    prop: String::new(),
                    element: 0,
                    need_total_used_point: 0,
                    need_point: 0,
                    parent_magic: 0,
                    attached_skill: 0,
                    consumed_mp: 0,
                    target: 0,
                    ai_cmd_type: AI_CMD_ATTACK,
                },
            );
        }
        gameplay.stunts.insert(
            7001,
            StuntDefinition {
                id: 7001,
                name: String::new(),
                description: String::new(),
                prop: String::new(),
                level_limits: Default::default(),
                consumed_rage: 0,
                ai_cmd_type: AI_CMD_ATTACK,
                target: 0,
            },
        );
        let mut actor = sim.combatant(2).unwrap().clone();
        actor.magics = vec![6001, 6002];
        actor.stunts = vec![7001];
        let pick = |sim: &mut BattleSimulation, actor: &Combatant| {
            sim.rng = CombatRng::new(42);
            pick_enemy_ability(sim, actor, AI_CMD_ATTACK, &prop, &[])
        };
        assert_eq!(
            pick(&mut sim, &actor),
            Some(CombatCommand::Stunt {
                stunt_id: 7001,
                target: CombatTarget::SelfOnly,
            })
        );
        assert_eq!(sim.rng.next_u32(), 3_233_417_973);

        actor.stunts.clear();
        assert_eq!(
            pick(&mut sim, &actor),
            Some(CombatCommand::Magic {
                magic_id: 6002,
                target: CombatTarget::SelfOnly,
            })
        );
        assert_eq!(sim.rng.next_u32(), 586_715_585);

        actor.stunts.push(7001);
        Rc::get_mut(&mut sim.gameplay)
            .unwrap()
            .magics
            .get_mut(&6002)
            .unwrap()
            .target = 2;
        assert!(matches!(
            pick(&mut sim, &actor),
            Some(CombatCommand::Stunt { stunt_id: 7001, .. })
        ));
        assert_eq!(sim.rng.next_u32(), 3_233_417_973);
    }

    #[test]
    fn classify_states_matches_binary_enum_ids_and_priority() {
        let cfg = AiConfigDefinition {
            ai_type: 1,
            self_in_danger: 0.25,
            min_self_hp: 0.26,
            max_self_hp: 0.70,
            mate_in_danger: 0.20,
            mate_dead: 0.50,
            min_mate_hp: 0.21,
            max_mate_hp: 0.60,
            enemy_dead: 0.50,
            enemy_in_danger: 0.25,
            min_enemy_hp: 0.26,
            max_enemy_hp: 0.75,
            bout_count: 3.0,
            bout_times: 5.0,
        };
        let prop = AiPropertyDefinition {
            id: 1,
            ai_type: 1,
            team_state: EATS_NORMAL,
            enemy_state: EAES_NORMAL,
            cure_rate: 0.0,
            special_atk_rate: 0.0,
            other_rate: 0.0,
            normal_atk_rate: 1.0,
            flee_rate: 0.0,
            assign_skill: 0.0,
            skill_rate: 0.0,
            summon_rate: 0.0,
            revive_rate: 0.0,
            assign_target: -1.0,
            for_assign_target: 0.0,
            for_the_dangerous: 1.0,
            for_random: 0.0,
        };
        let mut sim = make_sim_with_ai(cfg, prop);
        let enemy_id = sim
            .combatants
            .iter()
            .find(|c| c.side == CombatSide::Enemy)
            .unwrap()
            .id;

        // Healthy turn 1 => EATS_NORMAL (5), EAES_NORMAL (3).
        sim.combatant_mut(enemy_id).unwrap().action_count = 1;
        let actor = sim.combatant(enemy_id).unwrap().clone();
        assert_eq!(classify_states(&sim, &actor), (EATS_NORMAL, EAES_NORMAL));

        // Exact bout_count == 3 => EATS_SPECIAL_ROUND (6).
        sim.combatant_mut(enemy_id).unwrap().action_count = 3;
        let actor = sim.combatant(enemy_id).unwrap().clone();
        assert_eq!(classify_states(&sim, &actor).0, EATS_SPECIAL_ROUND);

        // Periodic bout_times == 5 => EATS_PERIODIC_ROUND (7).
        sim.combatant_mut(enemy_id).unwrap().action_count = 5;
        let actor = sim.combatant(enemy_id).unwrap().clone();
        assert_eq!(classify_states(&sim, &actor).0, EATS_PERIODIC_ROUND);

        // Self wounded (50%) => EATS_SELF_WOUNDED (1); self in danger (20%) => EATS_SELF_IN_DANGER (0).
        sim.combatant_mut(enemy_id).unwrap().action_count = 2;
        sim.combatant_mut(enemy_id).unwrap().hp = 500;
        let actor = sim.combatant(enemy_id).unwrap().clone();
        assert_eq!(classify_states(&sim, &actor).0, EATS_SELF_WOUNDED);

        sim.combatant_mut(enemy_id).unwrap().hp = 200;
        let actor = sim.combatant(enemy_id).unwrap().clone();
        assert_eq!(classify_states(&sim, &actor).0, EATS_SELF_IN_DANGER);
    }

    #[test]
    fn select_target_picks_lowest_raw_hp_and_filters_wounded_for_cure() {
        let cfg = AiConfigDefinition {
            ai_type: 1,
            self_in_danger: 0.2,
            min_self_hp: 0.3,
            max_self_hp: 0.7,
            mate_in_danger: 0.2,
            mate_dead: 0.5,
            min_mate_hp: 0.3,
            max_mate_hp: 0.7,
            enemy_dead: 0.5,
            enemy_in_danger: 0.2,
            min_enemy_hp: 0.3,
            max_enemy_hp: 0.7,
            bout_count: 0.0,
            bout_times: 0.0,
        };
        let prop = AiPropertyDefinition {
            id: 1,
            ai_type: 1,
            team_state: EATS_NORMAL,
            enemy_state: EAES_NORMAL,
            cure_rate: 0.0,
            special_atk_rate: 0.0,
            other_rate: 0.0,
            normal_atk_rate: 1.0,
            flee_rate: 0.0,
            assign_skill: 0.0,
            skill_rate: 0.0,
            summon_rate: 0.0,
            revive_rate: 0.0,
            assign_target: -1.0,
            for_assign_target: 0.0,
            for_the_dangerous: 1.0,
            for_random: 0.0,
        };
        let mut sim = make_sim_with_ai(cfg, prop.clone());
        let players: Vec<CombatantId> = sim
            .combatants
            .iter()
            .filter(|c| c.side == CombatSide::Player)
            .map(|c| c.id)
            .collect();
        // Give player[0] low raw HP (100/100 = 100%) and verify cure skips full-HP actors.
        sim.combatant_mut(players[0]).unwrap().stats.max_hp = 100;
        sim.combatant_mut(players[0]).unwrap().hp = 100;
        if players.len() >= 2 {
            // Player[1] has higher raw HP (150/500 = 30%): lower ratio, higher raw HP.
            sim.combatant_mut(players[1]).unwrap().stats.max_hp = 500;
            sim.combatant_mut(players[1]).unwrap().hp = 150;
            // Lowest raw HP must pick player[0] (100 < 150), matching `0x561654`.
            assert_eq!(
                select_target_from_list(&mut sim, &players, AI_CMD_ATTACK, &prop),
                Some(players[0])
            );
            // Cure filters out full-HP player[0] and picks wounded player[1].
            assert_eq!(
                select_target_from_list(&mut sim, &players, AI_CMD_CURE, &prop),
                Some(players[1])
            );
        } else {
            // Single full-HP player: cure returns None.
            assert_eq!(
                select_target_from_list(&mut sim, &players, AI_CMD_CURE, &prop),
                None
            );
        }
    }

    #[test]
    fn action_roll_compares_rounded_sample_against_wide_cumulative_weights() {
        let prop = AiPropertyDefinition {
            ai_type: 1,
            team_state: EATS_NORMAL,
            enemy_state: EAES_NORMAL,
            cure_rate: f32::from_bits(0x3ea7983d),
            special_atk_rate: f32::from_bits(0x3f27983c),
            flee_rate: 1.0,
            for_random: 1.0,
            ..Default::default()
        };
        let mut sim = make_sim_with_ai(normal_ai_config(), prop);
        sim.rng = crate::openpal4::combat::CombatRng::new(1);
        assert_eq!(choose_enemy_command(&mut sim, 2), Some(CombatCommand::Flee));
        assert_eq!(sim.rng.next_u32(), 4_182_529_786);
    }

    #[test]
    fn uncovered_action_roll_consumes_readiness_without_attacking_or_defending() {
        use crate::openpal4::combat::{CombatEvent, CombatRng};

        let prop = AiPropertyDefinition {
            ai_type: 1,
            team_state: EATS_NORMAL,
            enemy_state: EAES_NORMAL,
            normal_atk_rate: 0.1,
            for_random: 1.0,
            ..Default::default()
        };
        let mut sim = make_sim_with_ai(normal_ai_config(), prop.clone());
        sim.rng = CombatRng::new(1);
        sim.combatant_mut(2).unwrap().atb_progress = 1.0;
        let events = sim.tick(0.01);
        assert!(matches!(
            events.as_slice(),
            [
                CombatEvent::TurnReady { actor: 2 },
                CombatEvent::ActionRailReady { actor: 2 }
            ]
        ));
        let actor = sim.combatant(2).unwrap();
        assert_eq!(actor.atb_progress, 0.0);
        assert!(!actor.defending);
        assert_eq!(sim.rng.next_u32(), 4_182_529_786);

        Rc::make_mut(&mut sim.catalog).ai_properties.clear();
        sim.rng = CombatRng::new(1);
        assert_eq!(choose_enemy_command(&mut sim, 2), None);
        assert_eq!(sim.rng.next_u32(), 3_796_174_982);

        Rc::make_mut(&mut sim.catalog).ai_properties.insert(
            (1, EATS_NORMAL, EAES_NORMAL),
            AiPropertyDefinition {
                special_atk_rate: 1.0,
                normal_atk_rate: 0.0,
                ..prop
            },
        );
        assert!(matches!(
            choose_enemy_command(&mut sim, 2),
            Some(CombatCommand::Attack { .. })
        ));
    }

    fn normal_ai_config() -> AiConfigDefinition {
        AiConfigDefinition {
            ai_type: 1,
            mate_dead: 1.0,
            enemy_dead: 1.0,
            ..Default::default()
        }
    }

    #[test]
    fn weighted_ai_targets_match_native_branches_and_draw_counts() {
        use crate::openpal4::combat::CombatRng;

        let mut sim = make_sim_with_ai(
            AiConfigDefinition::default(),
            AiPropertyDefinition::default(),
        );
        let players = [0, 1];
        let rounded_sample = f32::from_bits(0x3f7b645b);
        let cases = [
            (
                AiPropertyDefinition {
                    for_random: 1.0,
                    ..Default::default()
                },
                Some(1),
                2_180_050_607,
            ),
            (
                AiPropertyDefinition {
                    for_assign_target: rounded_sample,
                    assign_target: 1.0,
                    ..Default::default()
                },
                Some(1),
                2_180_050_607,
            ),
            (
                AiPropertyDefinition {
                    for_assign_target: 1.0,
                    assign_target: 999.0,
                    ..Default::default()
                },
                None,
                4_182_529_786,
            ),
            (
                AiPropertyDefinition {
                    for_the_dangerous: rounded_sample,
                    ..Default::default()
                },
                None,
                4_182_529_786,
            ),
        ];
        for (prop, expected_target, expected_next_draw) in cases {
            sim.rng = CombatRng::new(1);
            assert_eq!(
                select_target_from_list(&mut sim, &players, AI_CMD_ATTACK, &prop),
                expected_target
            );
            assert_eq!(sim.rng.next_u32(), expected_next_draw);
        }
    }

    #[test]
    fn resolve_ability_target_matches_pal4_target_enum_and_mad_disorder_ai_type() {
        use crate::openpal4::combat::state::ActiveStatus;
        use crate::openpal4::gameplay::MagicDefinition;

        let cfg = AiConfigDefinition {
            ai_type: AI_TYPE_DISORDER,
            self_in_danger: 0.2,
            min_self_hp: 0.3,
            max_self_hp: 0.7,
            mate_in_danger: 0.2,
            mate_dead: 0.5,
            min_mate_hp: 0.3,
            max_mate_hp: 0.7,
            enemy_dead: 0.5,
            enemy_in_danger: 0.2,
            min_enemy_hp: 0.3,
            max_enemy_hp: 0.7,
            bout_count: 0.0,
            bout_times: 0.0,
        };
        let prop = AiPropertyDefinition {
            id: 99,
            ai_type: AI_TYPE_DISORDER,
            team_state: EATS_NORMAL,
            enemy_state: EAES_ENEMY_WOUNDED,
            cure_rate: 0.0,
            special_atk_rate: 1.0,
            other_rate: 0.0,
            normal_atk_rate: 0.0,
            flee_rate: 0.0,
            assign_skill: 0.0,
            skill_rate: 0.0,
            summon_rate: 0.0,
            revive_rate: 0.0,
            assign_target: -1.0,
            for_assign_target: 0.0,
            for_the_dangerous: 0.0,
            for_random: 1.0,
        };
        let mut gameplay = GameplayCatalog::default();
        gameplay.magics.insert(
            6001,
            MagicDefinition {
                id: 6001,
                name: "AoEAttack".into(),
                description: String::new(),
                prop: String::new(),
                element: 0,
                need_total_used_point: 0,
                need_point: 0,
                parent_magic: 0,
                ai_cmd_type: AI_CMD_ATTACK,
                target: 4, // All Enemies
                consumed_mp: 10,
                attached_skill: 0,
            },
        );
        let mut catalog = CombatCatalog::default();
        catalog.ai_configs.insert(cfg.ai_type, cfg);
        catalog.ai_properties.insert(
            (prop.ai_type, prop.team_state, prop.enemy_state),
            prop.clone(),
        );

        let mut p0 = make_unit(0, CombatSide::Player, 0, 200);
        p0.magics.push(6001);
        let e0 = make_unit(2, CombatSide::Enemy, 0, 500);
        let mut sim = BattleSimulation::from_combatants(
            Rc::new(gameplay),
            Rc::new(catalog),
            vec![p0, make_unit(1, CombatSide::Player, 1, 200), e0],
            BattleConfig::default(),
        );

        let enemy = sim.combatant(2).unwrap().clone();
        let players = sim.alive_ids(CombatSide::Player);
        // target_code 0 = Self, 1 = Single Ally, 2 = Single Enemy, 3 = All Allies, 4 = All Enemies.
        assert_eq!(
            resolve_ability_target(&mut sim, &enemy, 0, AI_CMD_OTHER, Some(&prop), &players),
            Some(CombatTarget::SelfOnly)
        );
        assert_eq!(
            resolve_ability_target(&mut sim, &enemy, 1, AI_CMD_OTHER, Some(&prop), &players),
            Some(CombatTarget::Single(2))
        );
        assert!(matches!(
            resolve_ability_target(&mut sim, &enemy, 2, AI_CMD_ATTACK, Some(&prop), &players),
            Some(CombatTarget::Single(0 | 1))
        ));
        // All Allies (target_code 3) with Cure returns None when enemy is at full HP,
        // and AllAllies once enemy is wounded.
        assert_eq!(
            resolve_ability_target(&mut sim, &enemy, 3, AI_CMD_CURE, Some(&prop), &players),
            None
        );
        sim.combatant_mut(2).unwrap().hp = 250;
        let enemy = sim.combatant(2).unwrap().clone();
        assert_eq!(
            resolve_ability_target(&mut sim, &enemy, 3, AI_CMD_CURE, Some(&prop), &players),
            Some(CombatTarget::AllAllies)
        );
        assert_eq!(
            resolve_ability_target(&mut sim, &enemy, 4, AI_CMD_ATTACK, Some(&prop), &players),
            Some(CombatTarget::AllEnemies)
        );

        // Mad -> effective_ai_type 98; Disorder -> effective_ai_type 99 and dispatches AI magic.
        sim.combatant_mut(0).unwrap().statuses.push(ActiveStatus {
            kind: StatusKind::Mad,
            remaining_turns: 2,
            ..Default::default()
        });
        assert_eq!(sim.combatant(0).unwrap().effective_ai_type(), AI_TYPE_MAD);
        sim.combatant_mut(0).unwrap().statuses.clear();
        sim.combatant_mut(0).unwrap().statuses.push(ActiveStatus {
            kind: StatusKind::Disorder,
            remaining_turns: 2,
            ..Default::default()
        });
        assert_eq!(
            sim.combatant(0).unwrap().effective_ai_type(),
            AI_TYPE_DISORDER
        );
        let cmd = choose_enemy_command(&mut sim, 0);
        assert!(
            matches!(cmd, Some(CombatCommand::Magic { magic_id: 6001, .. })),
            "expected Disordered player to use AI_TYPE 99 magic, got {cmd:?}"
        );
    }

    #[test]
    fn ai_respects_conceal_assign_cmd_type_aoe_revive_and_forbidden_skills() {
        use crate::openpal4::combat::state::ActiveStatus;
        use crate::openpal4::gameplay::MagicDefinition;

        let cfg = AiConfigDefinition {
            ai_type: 1,
            self_in_danger: 0.2,
            min_self_hp: 0.3,
            max_self_hp: 0.7,
            mate_in_danger: 0.2,
            mate_dead: 1.0,
            min_mate_hp: 0.3,
            max_mate_hp: 0.7,
            enemy_dead: 0.5,
            enemy_in_danger: 0.2,
            min_enemy_hp: 0.3,
            max_enemy_hp: 0.7,
            bout_count: 0.0,
            bout_times: 0.0,
        };
        let prop = AiPropertyDefinition {
            id: 1,
            ai_type: 1,
            team_state: EATS_NORMAL,
            enemy_state: EAES_NORMAL,
            cure_rate: 0.0,
            special_atk_rate: 0.0,
            other_rate: 0.0,
            normal_atk_rate: 1.0,
            flee_rate: 0.0,
            assign_skill: 6010.0,
            skill_rate: 0.0,
            summon_rate: 0.0,
            revive_rate: 0.0,
            assign_target: -1.0,
            for_assign_target: 0.0,
            for_the_dangerous: 0.0,
            for_random: 1.0,
        };
        let mut gameplay = GameplayCatalog::default();
        gameplay.magics.insert(
            6010,
            MagicDefinition {
                id: 6010,
                name: "AoERevive".into(),
                description: String::new(),
                prop: String::new(),
                element: 0,
                need_total_used_point: 0,
                need_point: 0,
                parent_magic: 0,
                ai_cmd_type: AI_CMD_REVIVE,
                target: 3, // All Allies
                consumed_mp: 10,
                attached_skill: 0,
            },
        );
        let mut catalog = CombatCatalog::default();
        catalog.ai_configs.insert(1, cfg);
        catalog
            .ai_properties
            .insert((1, EATS_NORMAL, EAES_NORMAL), prop.clone());

        let mut p0 = make_unit(0, CombatSide::Player, 0, 200);
        p0.statuses.push(ActiveStatus {
            kind: StatusKind::Conceal,
            remaining_turns: 2,
            ..Default::default()
        });
        let mut e0 = make_unit(1, CombatSide::Enemy, 0, 500);
        e0.magics.push(6010);
        let mut e1 = make_unit(2, CombatSide::Enemy, 1, 500);
        e1.fled = true;
        let mut e2 = make_unit(3, CombatSide::Enemy, 2, 500);
        e2.hp = 0;

        let mut sim = BattleSimulation::from_combatants(
            Rc::new(gameplay),
            Rc::new(catalog),
            vec![p0, e0, e1, e2],
            BattleConfig::default(),
        );

        // 1. All opponents Concealed -> no normal attack target.
        assert_eq!(choose_enemy_command(&mut sim, 1), None);

        // 2. assign_skill with AI_CMD_REVIVE + target_code 3 -> AllAllies (ignores fled e1, sees dead e2).
        let mut prop_assign = prop.clone();
        prop_assign.normal_atk_rate = 0.0;
        prop_assign.skill_rate = 1.0;
        Rc::make_mut(&mut sim.catalog)
            .ai_properties
            .insert((1, EATS_NORMAL, EAES_NORMAL), prop_assign);
        assert_eq!(
            choose_enemy_command(&mut sim, 1),
            Some(CombatCommand::Magic {
                magic_id: 6010,
                target: CombatTarget::AllAllies,
            })
        );

        // 3. When e2 is alive (only e1 fled), AI_CMD_REVIVE must not trigger.
        sim.combatant_mut(3).unwrap().hp = 100;
        assert_eq!(choose_enemy_command(&mut sim, 1), None);

        // 4. Forbidden skill is excluded from AI/auto-fight selection for player role_slot.
        sim.combatant_mut(3).unwrap().hp = 0;
        sim.combatant_mut(1).unwrap().role_slot = Some(0);
        sim.config.forbidden_skills.insert((0, 6010));
        assert_eq!(choose_enemy_command(&mut sim, 1), None);
    }
}
