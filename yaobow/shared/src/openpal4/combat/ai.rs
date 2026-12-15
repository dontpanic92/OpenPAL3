//! Data-driven PAL4 enemy AI powered by `Pal4db.db::AiConfig` and `AiProperty`.

use super::battle::BattleSimulation;
use super::state::{CombatCommand, CombatSide, CombatTarget, Combatant, CombatantId};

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
        .or_else(|| sim.catalog.ai_properties.get(&(actor.ai_type, 0, 0)))
        .or_else(|| sim.catalog.ai_properties.get(&(0, 0, 0)))
        .cloned();

    let Some(prop) = prop else {
        return fallback_attack(sim, &alive_players);
    };

    // Weighted roll over AI action categories.
    let weights = [
        ("cure", prop.cure_rate.max(0.0)),
        ("special", prop.special_atk_rate.max(0.0)),
        ("other", prop.other_rate.max(0.0)),
        ("normal", prop.normal_atk_rate.max(0.0)),
        ("flee", prop.flee_rate.max(0.0)),
        ("assign", prop.skill_rate.max(0.0)),
        ("summon", prop.summon_rate.max(0.0)),
        ("revive", prop.revive_rate.max(0.0)),
    ];
    let total: f32 = weights.iter().map(|(_, w)| *w).sum();
    if total <= 0.0 {
        return fallback_attack(sim, &alive_players);
    }
    let mut roll = sim.rng.next_f32() * total;
    let mut chosen = "normal";
    for &(label, w) in &weights {
        if w <= 0.0 {
            continue;
        }
        if roll < w {
            chosen = label;
            break;
        }
        roll -= w;
    }

    let target_id = choose_target(
        sim,
        &alive_players,
        prop.for_the_dangerous,
        prop.for_random,
        prop.assign_target as i32,
        prop.for_assign_target,
    );

    match chosen {
        "flee" if !actor.is_boss => CombatCommand::Flee,
        "assign" if prop.assign_skill as i32 > 0 => {
            build_skill_or_magic_command(sim, &actor, prop.assign_skill as i32, &alive_players)
                .unwrap_or(CombatCommand::Attack { target: target_id })
        }
        "cure" => pick_enemy_ability(sim, &actor, 1, &alive_players)
            .unwrap_or(CombatCommand::Attack { target: target_id }),
        "special" => pick_enemy_ability(sim, &actor, 0, &alive_players)
            .unwrap_or(CombatCommand::Attack { target: target_id }),
        "other" => pick_enemy_ability(sim, &actor, 2, &alive_players)
            .unwrap_or(CombatCommand::Attack { target: target_id }),
        "summon" | "revive" => pick_enemy_ability(sim, &actor, 3, &alive_players)
            .unwrap_or(CombatCommand::Attack { target: target_id }),
        _ => CombatCommand::Attack { target: target_id },
    }
}

fn classify_states(sim: &BattleSimulation, actor: &Combatant) -> (i32, i32) {
    let Some(cfg) = sim.catalog.ai_configs.get(&actor.ai_type) else {
        return (0, 0);
    };
    let self_hp_ratio = actor.hp as f32 / actor.stats.max_hp.max(1) as f32;
    let allies: Vec<&Combatant> = sim
        .combatants
        .iter()
        .filter(|c| c.side == CombatSide::Enemy)
        .collect();
    let players: Vec<&Combatant> = sim
        .combatants
        .iter()
        .filter(|c| c.side == CombatSide::Player)
        .collect();

    let ally_dead = allies.iter().any(|c| !c.alive());
    let ally_danger = allies
        .iter()
        .any(|c| c.alive() && (c.hp as f32 / c.stats.max_hp.max(1) as f32) <= cfg.mate_in_danger);
    let team_state = if self_hp_ratio <= cfg.self_in_danger {
        1
    } else if ally_dead {
        2
    } else if ally_danger {
        3
    } else {
        0
    };

    let player_dead = players.iter().any(|c| !c.alive());
    let player_danger = players
        .iter()
        .any(|c| c.alive() && (c.hp as f32 / c.stats.max_hp.max(1) as f32) <= cfg.enemy_in_danger);
    let enemy_state = if player_dead {
        2
    } else if player_danger {
        1
    } else {
        0
    };

    (team_state, enemy_state)
}

fn choose_target(
    sim: &mut BattleSimulation,
    alive_players: &[CombatantId],
    for_dangerous: f32,
    for_random: f32,
    assign_role: i32,
    for_assign: f32,
) -> CombatantId {
    let total = for_dangerous.max(0.0) + for_random.max(0.0) + for_assign.max(0.0);
    if total > 0.0 {
        let roll = sim.rng.next_f32() * total;
        if roll < for_assign.max(0.0) && assign_role >= 0 {
            if let Some(&id) = alive_players.iter().find(|&&pid| {
                sim.combatant(pid)
                    .and_then(|c| c.role_slot)
                    .is_some_and(|r| r as i32 == assign_role)
            }) {
                return id;
            }
        } else if roll < for_assign.max(0.0) + for_dangerous.max(0.0) {
            if let Some(&lowest) = alive_players.iter().min_by(|&&a, &&b| {
                let ra = sim
                    .combatant(a)
                    .map(|c| c.hp as f32 / c.stats.max_hp.max(1) as f32)
                    .unwrap_or(1.0);
                let rb = sim
                    .combatant(b)
                    .map(|c| c.hp as f32 / c.stats.max_hp.max(1) as f32)
                    .unwrap_or(1.0);
                ra.total_cmp(&rb)
            }) {
                return lowest;
            }
        }
    }
    let idx = (sim.rng.next_u32() as usize) % alive_players.len();
    alive_players[idx]
}

fn pick_enemy_ability(
    sim: &mut BattleSimulation,
    actor: &Combatant,
    cmd_type: i32,
    alive_players: &[CombatantId],
) -> Option<CombatCommand> {
    let matching: Vec<i32> = actor
        .magics
        .iter()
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
    build_skill_or_magic_command(sim, actor, matching[idx], alive_players)
}

fn build_skill_or_magic_command(
    sim: &mut BattleSimulation,
    actor: &Combatant,
    ability_id: i32,
    alive_players: &[CombatantId],
) -> Option<CombatCommand> {
    if let Some(m) = sim.gameplay.magics.get(&ability_id) {
        if actor.mp < m.consumed_mp {
            return None;
        }
        let target = resolve_ability_target(sim, actor.id, m.target, alive_players);
        return Some(CombatCommand::Magic {
            magic_id: ability_id,
            target,
        });
    }
    if let Some(s) = sim.gameplay.stunts.get(&ability_id) {
        if actor.rage < s.consumed_rage {
            return None;
        }
        let target = resolve_ability_target(sim, actor.id, s.target, alive_players);
        return Some(CombatCommand::Stunt {
            stunt_id: ability_id,
            target,
        });
    }
    None
}

fn resolve_ability_target(
    sim: &mut BattleSimulation,
    _actor_id: CombatantId,
    target_code: i32,
    alive_players: &[CombatantId],
) -> CombatTarget {
    match target_code {
        0 => CombatTarget::SelfOnly,
        1 => CombatTarget::AllAllies,
        3 => CombatTarget::AllEnemies,
        _ => {
            let idx = (sim.rng.next_u32() as usize) % alive_players.len();
            CombatTarget::Single(alive_players[idx])
        }
    }
}

fn fallback_attack(sim: &mut BattleSimulation, alive_players: &[CombatantId]) -> CombatCommand {
    let idx = (sim.rng.next_u32() as usize) % alive_players.len();
    CombatCommand::Attack {
        target: alive_players[idx],
    }
}
