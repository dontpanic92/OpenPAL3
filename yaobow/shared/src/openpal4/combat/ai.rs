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

/// Chooses an action for an enemy combatant using its `AI_TYPE` rows in `AiConfig`/`AiProperty`.
pub fn choose_enemy_command(sim: &mut BattleSimulation, actor_id: CombatantId) -> CombatCommand {
    let Some(actor) = sim.combatant(actor_id).cloned() else {
        return CombatCommand::Defend;
    };
    let alive_players = sim.alive_ids(CombatSide::Player);
    if alive_players.is_empty() {
        return CombatCommand::Defend;
    }

    // Scripted skill override from `giConfigCombatParam`.
    if sim.config.scripted_skill_id > 0 && sim.config.scripted_skill_percent > 0 {
        let pct = (sim.config.scripted_skill_percent as f32 / 100.0).clamp(0.0, 1.0);
        if sim.rng.chance(pct) {
            if let Some(cmd) = build_skill_or_magic_command(
                sim,
                &actor,
                sim.config.scripted_skill_id,
                AI_CMD_ATTACK,
                None,
                &alive_players,
            ) {
                return cmd;
            }
        }
    }

    let (team_state, enemy_state) = classify_states(sim, &actor);
    let prop = sim
        .catalog
        .ai_properties
        .get(&(actor.ai_type, team_state, enemy_state))
        .or_else(|| {
            sim.catalog
                .ai_properties
                .get(&(actor.ai_type, EATS_NORMAL, EAES_NORMAL))
        })
        .or_else(|| {
            sim.catalog
                .ai_properties
                .get(&(0, EATS_NORMAL, EAES_NORMAL))
        })
        .cloned();

    let Some(prop) = prop else {
        return fallback_attack(sim, &actor, &alive_players);
    };

    // Original PAL4 `cbActorAi::takeAction` (`0x55ed89..0x55f5e2`):
    // `roll = (rand() % 1000) * 0.001`, tested cumulatively (`<=`) in exact order:
    // cure -> special_atk -> other -> normal_atk -> flee -> summon -> revive -> skill.
    let roll = ((sim.rng.next_u32() % 1000) as f32) * 0.001;
    let mut acc = prop.cure_rate.max(0.0);
    let chosen = if roll <= acc {
        "cure"
    } else {
        acc += prop.special_atk_rate.max(0.0);
        if roll <= acc {
            "special"
        } else {
            acc += prop.other_rate.max(0.0);
            if roll <= acc {
                "other"
            } else {
                acc += prop.normal_atk_rate.max(0.0);
                if roll <= acc {
                    "normal"
                } else {
                    acc += prop.flee_rate.max(0.0);
                    if roll <= acc {
                        "flee"
                    } else {
                        acc += prop.summon_rate.max(0.0);
                        if roll <= acc {
                            "summon"
                        } else {
                            acc += prop.revive_rate.max(0.0);
                            if roll <= acc {
                                "revive"
                            } else {
                                acc += prop.skill_rate.max(0.0);
                                if roll <= acc {
                                    "assign"
                                } else {
                                    "normal"
                                }
                            }
                        }
                    }
                }
            }
        }
    };

    let attack_candidates = attack_target_candidates(sim, &actor, &alive_players);
    let chosen_cmd = match chosen {
        "flee" if !actor.is_boss => Some(CombatCommand::Flee),
        "assign" if prop.assign_skill as i32 > 0 => build_skill_or_magic_command(
            sim,
            &actor,
            prop.assign_skill as i32,
            AI_CMD_ATTACK,
            Some(&prop),
            &alive_players,
        ),
        "cure" => pick_enemy_ability(sim, &actor, AI_CMD_CURE, &prop, &alive_players),
        "special" => pick_enemy_ability(sim, &actor, AI_CMD_ATTACK, &prop, &alive_players),
        "other" => pick_enemy_ability(sim, &actor, AI_CMD_OTHER, &prop, &alive_players),
        "summon" => pick_enemy_ability(sim, &actor, AI_CMD_SUMMON, &prop, &alive_players),
        "revive" => pick_enemy_ability(sim, &actor, AI_CMD_REVIVE, &prop, &alive_players),
        _ => None,
    };

    chosen_cmd.unwrap_or_else(|| {
        let target_id = select_target_from_list(sim, &attack_candidates, AI_CMD_ATTACK, &prop)
            .unwrap_or(alive_players[0]);
        CombatCommand::Attack { target: target_id }
    })
}

/// Evaluates `(team_state, enemy_state)` in the exact priority order verified in
/// `cbActorAi::getTeamState` (`0x5604f0..0x5609f1`) and `cbActorAi::getEnemyState` (`0x560a00..0x560d80`).
pub(crate) fn classify_states(sim: &BattleSimulation, actor: &Combatant) -> (i32, i32) {
    let Some(cfg) = sim.catalog.ai_configs.get(&actor.ai_type) else {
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
    if actor.has_status(StatusKind::Mad) || actor.has_status(StatusKind::Disorder) {
        sim.combatants
            .iter()
            .filter(|c| c.alive() && c.id != actor.id)
            .map(|c| c.id)
            .collect()
    } else {
        alive_players.to_vec()
    }
}

/// Original PAL4 `cbActorAi::selectTargetFromList` (`0x561270..0x561680`):
/// - For `AI_CMD_CURE` (`2`): filters candidates to wounded actors (`hp < max_hp`); returns `None` if none.
/// - Rolls `(rand() % 1000) * 0.001`:
///   1. `< for_assign_target`: picks a candidate matching `assign_target` (by role slot or actor ID).
///   2. `< for_assign_target + for_the_dangerous`: picks the candidate with the **lowest raw HP**.
///   3. Otherwise: picks a random candidate.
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

    let roll = ((sim.rng.next_u32() % 1000) as f32) * 0.001;
    let for_assign = prop.for_assign_target.max(0.0);
    let for_dangerous = prop.for_the_dangerous.max(0.0);
    let assign_id = prop.assign_target as i32;

    if roll < for_assign && assign_id >= 0 {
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
        if !matching.is_empty() {
            let idx = (sim.rng.next_u32() as usize) % matching.len();
            return Some(matching[idx]);
        }
    } else if roll < for_assign + for_dangerous {
        // Verified at `0x561654..0x56166a`: compares raw current HP (`vtable+0x34(7)`), not ratio.
        return pool
            .iter()
            .copied()
            .min_by_key(|&id| sim.combatant(id).map(|c| c.hp).unwrap_or(i32::MAX));
    }

    let idx = (sim.rng.next_u32() as usize) % pool.len();
    Some(pool[idx])
}

fn pick_enemy_ability(
    sim: &mut BattleSimulation,
    actor: &Combatant,
    cmd_type: i32,
    prop: &AiPropertyDefinition,
    alive_players: &[CombatantId],
) -> Option<CombatCommand> {
    let matching: Vec<i32> = actor
        .magics
        .iter()
        .chain(actor.stunts.iter())
        .copied()
        .filter(|&id| {
            if let Some(m) = sim.gameplay.magics.get(&id) {
                m.ai_cmd_type == cmd_type && actor.mp >= m.consumed_mp
            } else if let Some(s) = sim.gameplay.stunts.get(&id) {
                s.ai_cmd_type == cmd_type && actor.rage >= s.consumed_rage
            } else {
                false
            }
        })
        .collect();
    if matching.is_empty() {
        return None;
    }
    let idx = (sim.rng.next_u32() as usize) % matching.len();
    build_skill_or_magic_command(
        sim,
        actor,
        matching[idx],
        cmd_type,
        Some(prop),
        alive_players,
    )
}

fn build_skill_or_magic_command(
    sim: &mut BattleSimulation,
    actor: &Combatant,
    ability_id: i32,
    cmd_type: i32,
    prop: Option<&AiPropertyDefinition>,
    alive_players: &[CombatantId],
) -> Option<CombatCommand> {
    if let Some(m) = sim.gameplay.magics.get(&ability_id) {
        if actor.mp < m.consumed_mp {
            return None;
        }
        let target = resolve_ability_target(sim, actor, m.target, cmd_type, prop, alive_players)?;
        return Some(CombatCommand::Magic {
            magic_id: ability_id,
            target,
        });
    }
    if let Some(s) = sim.gameplay.stunts.get(&ability_id) {
        if actor.rage < s.consumed_rage {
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
            .filter(|c| c.side == actor.side && !c.alive())
            .map(|c| c.id)
            .collect();
        if dead_allies.is_empty() {
            return None;
        }
        let chosen = if let Some(p) = prop {
            select_target_from_list(sim, &dead_allies, cmd_type, p)?
        } else {
            dead_allies[(sim.rng.next_u32() as usize) % dead_allies.len()]
        };
        return Some(CombatTarget::Single(chosen));
    }

    match target_code {
        0 => Some(CombatTarget::SelfOnly),
        1 => {
            // Single ally (or all allies for AoE cure/buff): if cure, require at least one wounded ally.
            let alive_allies: Vec<CombatantId> = sim
                .combatants
                .iter()
                .filter(|c| c.side == actor.side && c.alive())
                .map(|c| c.id)
                .collect();
            if cmd_type == AI_CMD_CURE {
                let chosen = if let Some(p) = prop {
                    select_target_from_list(sim, &alive_allies, cmd_type, p)?
                } else {
                    *alive_allies
                        .iter()
                        .find(|&&id| sim.combatant(id).is_some_and(|c| c.hp < c.stats.max_hp))?
                };
                Some(CombatTarget::Single(chosen))
            } else {
                Some(CombatTarget::AllAllies)
            }
        }
        3 => Some(CombatTarget::AllEnemies),
        _ => {
            let candidates = attack_target_candidates(sim, actor, alive_players);
            let chosen = if let Some(p) = prop {
                select_target_from_list(sim, &candidates, cmd_type, p)?
            } else if !candidates.is_empty() {
                candidates[(sim.rng.next_u32() as usize) % candidates.len()]
            } else {
                return None;
            };
            Some(CombatTarget::Single(chosen))
        }
    }
}

fn fallback_attack(
    sim: &mut BattleSimulation,
    actor: &Combatant,
    alive_players: &[CombatantId],
) -> CombatCommand {
    let candidates = attack_target_candidates(sim, actor, alive_players);
    let pool = if candidates.is_empty() {
        alive_players
    } else {
        &candidates
    };
    let idx = (sim.rng.next_u32() as usize) % pool.len();
    CombatCommand::Attack { target: pool[idx] }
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
            statuses: Vec::new(),
            magics: Vec::new(),
            stunts: Vec::new(),
            equip_skills: Vec::new(),
            equipped_weapon: None,
            experience_reward: 0,
            atk_added_rage: 10,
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
}
