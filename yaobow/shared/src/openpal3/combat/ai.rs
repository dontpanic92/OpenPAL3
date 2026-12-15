use crate::openpal3::{loaders::stats::StatsData, states::inventory::InventoryState};
use fileformats::pal3::gdb::RoleDefinition;

use super::{
    CombatRng,
    battle::{BattleState, PhysicalActor},
    magic::SpellTargets,
    spell_selection, target_selection,
    timeline::ACTOR_SLOTS,
};

#[derive(Debug, Clone, Copy)]
pub struct EnemyAiProfile {
    pub role_id: u32,
    pub spells: [u32; 4],
    pub uses_items: bool,
}

impl EnemyAiProfile {
    pub fn from_role(role: &RoleDefinition) -> Self {
        Self {
            role_id: role.id,
            spells: role.spells,
            uses_items: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiError {
    InvalidActor,
    UnsupportedCasting,
    UnsupportedItems,
    UnsupportedBoss,
    InvalidVitals,
    UnsupportedStatusOrFormation,
    UnsupportedOnHitEffect,
    UnsupportedPresentation,
    UnsupportedEquipment,
    UnknownSpell,
    UnsupportedSpellKind,
    UnsupportedSpellPrerequisite,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnemyAction {
    Physical {
        target: usize,
    },
    /// None targets all living actors on the spell's target side (opponents for
    /// `target_mode == 4`, allies for `target_mode == 2`). Selection does not spend resources or cast.
    Spell {
        spell_id: u32,
        target: Option<usize>,
    },
}

/// Native 0x4d7120 selects healthy/wounded/critical non-casting decision trees.
/// No decision is a real native outcome; it does not consume the ready meter.
/// All actor presentations must be at rest. Other decision trees/capabilities
/// are rejected without advancing RNG.
pub fn choose_noncasting_physical(
    actors: &[Option<PhysicalActor>; ACTOR_SLOTS],
    source: usize,
    profile: &EnemyAiProfile,
    rng: &mut CombatRng,
) -> Result<Option<usize>, AiError> {
    choose_noncasting_physical_with_rest(actors, source, profile, rng, [true; ACTOR_SLOTS])
}

/// Uses the animation host's actual rest-position predicates (native 0x50a700).
/// Moving candidates remain in sampling/caches but fail physical proposals.
/// The source must be idle and at rest; other decision trees remain unsupported.
pub fn choose_noncasting_physical_with_rest(
    actors: &[Option<PhysicalActor>; ACTOR_SLOTS],
    source: usize,
    profile: &EnemyAiProfile,
    rng: &mut CombatRng,
    at_rest: [bool; ACTOR_SLOTS],
) -> Result<Option<usize>, AiError> {
    choose_action(actors, source, profile, rng, at_rest, None).map(|choice| {
        choice.map(|action| match action {
            EnemyAction::Physical { target } => target,
            EnemyAction::Spell { .. } => unreachable!("non-casting profile"),
        })
    })
}

/// Native offensive-only decision trees. Known buff/heal/special spells reject
/// the whole profile, never silently disappear to force physical fallback.
pub fn choose_offensive_action(
    actors: &[Option<PhysicalActor>; ACTOR_SLOTS],
    source: usize,
    profile: &EnemyAiProfile,
    rng: &mut CombatRng,
    at_rest: [bool; ACTOR_SLOTS],
    data: &StatsData,
) -> Result<Option<EnemyAction>, AiError> {
    choose_action(actors, source, profile, rng, at_rest, Some(data))
}

fn choose_action(
    actors: &[Option<PhysicalActor>; ACTOR_SLOTS],
    source: usize,
    profile: &EnemyAiProfile,
    rng: &mut CombatRng,
    at_rest: [bool; ACTOR_SLOTS],
    data: Option<&StatsData>,
) -> Result<Option<EnemyAction>, AiError> {
    let actor = actors
        .get(source)
        .and_then(Option::as_ref)
        .ok_or(AiError::InvalidActor)?;
    if source < 5 || !actor.vitals.enabled || actor.vitals.current.hp <= 0 {
        return Err(AiError::InvalidActor);
    }
    if !at_rest[source] {
        return Err(AiError::UnsupportedPresentation);
    }
    if data.is_none() && (profile.spells.iter().any(|&id| id != 0) || profile.role_id == 739) {
        return Err(AiError::UnsupportedCasting);
    }
    if actor.unsupported_weapon_on_hit {
        return Err(AiError::UnsupportedOnHitEffect);
    }
    for actor in actors.iter().flatten() {
        if actor.unsupported_equipment {
            return Err(AiError::UnsupportedEquipment);
        }
        if actor.vitals.maximum.hp <= 0
            || actor.vitals.current.hp < 0
            || (actor.vitals.current.hp == 0 && actor.vitals.enabled)
            || actor.vitals.current.hp > actor.vitals.maximum.hp
        {
            return Err(AiError::InvalidVitals);
        }
        if (data.is_none() && actor.element_table.iter().any(|&value| value != 0))
            || (data.is_none() && actor.poison.active.contains(&true))
        {
            return Err(AiError::UnsupportedStatusOrFormation);
        }
    }
    if actor.skips_turn() {
        return Ok(None);
    }
    if let Some(data) = data {
        for &id in profile.spells.iter().filter(|&&id| id != 0) {
            let spell = data.magic(id).ok_or(AiError::UnknownSpell)?;
            if !matches!((spell.kind, spell.target_mode), (1 | 3, 1 | 2) | (2, 3 | 4)) {
                return Err(AiError::UnsupportedSpellKind);
            }
            if spell.prerequisite != -1 {
                return Err(AiError::UnsupportedSpellPrerequisite);
            }
        }
    }
    // Native `0x4d8580`: Chaos (state 18) draws `rand() % 11` up to 512 times for
    // an enabled non-self actor across all 11 slots (friendly fire allowed).
    if actor.chaos {
        for _ in 0..512 {
            let target = (rng.next_u15() as usize) % ACTOR_SLOTS;
            if target != source
                && actors[target].as_ref().is_some_and(|candidate| {
                    candidate.vitals.enabled && !candidate.vitals.invulnerable
                })
                && at_rest[target]
            {
                return Ok(Some(EnemyAction::Physical { target }));
            }
        }
        return Ok(None);
    }
    let source_hp = actor.vitals.current.hp;
    let source_max = actor.vitals.maximum.hp;
    // Native `0x4d71e0 -> 0x4db160`: boss `739` (`0x2e3`) opens with spell `7709`
    // (`0x1e1d`, group target `-1` -> `None`) whenever `cur_hp == max_hp` (no RNG draw).
    if profile.role_id == 739 && source_hp == source_max {
        let data = data.ok_or(AiError::UnsupportedCasting)?;
        let spell = data.magic(7709).ok_or(AiError::UnknownSpell)?;
        if !matches!((spell.kind, spell.target_mode), (1 | 3, 1 | 2) | (2, 3 | 4)) {
            return Err(AiError::UnsupportedSpellKind);
        }
        let any_party = actors.iter().take(5).any(|candidate| {
            candidate.as_ref().is_some_and(|target| {
                target.vitals.enabled && !target.vitals.removed && target.vitals.current.hp > 0
            })
        });
        if any_party {
            return Ok(Some(EnemyAction::Spell {
                spell_id: 7709,
                target: None,
            }));
        }
    }
    let healthy = source_hp >= source_max / 2;
    let critical = !healthy && source_hp < source_max / 4;
    // Cache 0x4d94f0 counts present non-removed members in bands 3..5 (HP < max_hp / 2),
    // including disabled dead actors. Two or more enable area-action attempts.
    let enemy_needs_area_heal = actors[5..]
        .iter()
        .flatten()
        .filter(|actor| {
            !actor.vitals.removed && actor.vitals.current.hp < actor.vitals.maximum.hp / 2
        })
        .count()
        >= 2;
    let party_needs_area_action = actors[..5]
        .iter()
        .flatten()
        .filter(|actor| {
            !actor.vitals.removed && actor.vitals.current.hp < actor.vitals.maximum.hp / 2
        })
        .count()
        >= 2;
    let living_enemies: Vec<_> = actors[5..]
        .iter()
        .flatten()
        .filter(|actor| actor.vitals.enabled)
        .collect();
    let average_enemy_hp = if living_enemies.is_empty() {
        0
    } else {
        living_enemies
            .iter()
            .fold(0i32, |sum, actor| sum.wrapping_add(actor.vitals.current.hp))
            / living_enemies.len() as i32
    };
    let living_party: Vec<_> = actors[..5]
        .iter()
        .flatten()
        .filter(|actor| actor.vitals.enabled)
        .collect();
    let average_hp = if living_party.is_empty() {
        0
    } else {
        living_party
            .iter()
            .fold(0i32, |sum, actor| sum.wrapping_add(actor.vitals.current.hp))
            / living_party.len() as i32
    };
    let magic_sealed = actor.magic_sealed;
    let source_mp = actor.vitals.current.mp;
    let select_offense = |area: bool, hp: i32| {
        if magic_sealed {
            return None;
        }
        data.and_then(|data| select_offensive_spell(profile, data, source_mp, area, hp))
    };
    let select_heal = |area: bool, delta: i32, max_hp: i32| {
        if magic_sealed {
            return None;
        }
        data.and_then(|data| select_heal_spell(profile, data, source_mp, area, delta, max_hp))
    };
    let select_cure = |area: bool, state_id: usize, max_hp: i32| {
        if magic_sealed {
            return None;
        }
        data.and_then(|data| select_cure_spell(profile, data, source_mp, area, state_id, max_hp))
    };
    // The original samples each slot in order, including absent slots, rather
    // than choosing uniformly among living party members.
    let mut start = ACTOR_SLOTS;
    for (slot, actor) in actors.iter().enumerate() {
        if rng.next_u15() % 3 == 1 && actor.as_ref().is_some_and(|a| !a.vitals.removed) {
            start = slot;
            break;
        }
    }
    if start == 10 {
        start = 0;
    }
    for (slot, target_actor) in actors.iter().enumerate().skip(start) {
        let Some(target_actor) = target_actor else {
            continue;
        };
        if !target_actor.vitals.enabled {
            continue;
        }
        // Native `0x4d97f9`: Hermit (state 23, `invulnerable`) excludes a target from physical attacks.
        let can_attack_target = at_rest[slot] && !target_actor.vitals.invulnerable;
        // The critical tree (`0x4d7ef0`) tries an ordinary hit before any spell attempt.
        if critical && slot < 5 && can_attack_target {
            return Ok(Some(EnemyAction::Physical { target: slot }));
        }
        // Native `0x4d73ce` / `0x4d79f2` / `0x4d806f`: area heal when >= 2 enemies < 50% HP.
        if enemy_needs_area_heal {
            if let Some(spell_id) = select_heal(true, average_enemy_hp, source_max) {
                return Ok(Some(EnemyAction::Spell {
                    spell_id,
                    target: None,
                }));
            }
        }
        // Wounded (`0x4d7a13`) and Critical (`0x4d8090`): self-heal when iterating own slot.
        if !healthy && slot == source && source_hp < source_max / 2 {
            if let Some(spell_id) = select_heal(false, source_max - source_hp, source_max) {
                return Ok(Some(EnemyAction::Spell {
                    spell_id,
                    target: Some(source),
                }));
            }
            if critical {
                if let Some(spell_id) = select_heal(true, average_enemy_hp, source_max) {
                    return Ok(Some(EnemyAction::Spell {
                        spell_id,
                        target: None,
                    }));
                }
            }
        }
        // Native `0x4d7405` / `0x4d7a44` / `0x4d80d5`: single-target heal for injured ally.
        let target_hp = target_actor.vitals.current.hp;
        let target_max = target_actor.vitals.maximum.hp;
        if slot >= 5 && target_hp < target_max / 2 {
            if let Some(spell_id) = select_heal(false, target_max - target_hp, target_max) {
                return Ok(Some(EnemyAction::Spell {
                    spell_id,
                    target: Some(slot),
                }));
            }
        }
        // Native `0x4d7486` / `0x4d7ac8` / `0x4d815c`: 50% chance to cure ally negative state.
        if slot >= 5 {
            if let Some(state_id) = first_curable_state(target_actor) {
                if rng.next_u15() % 1024 < 512 {
                    if let Some(spell_id) = select_cure(false, state_id, target_max) {
                        return Ok(Some(EnemyAction::Spell {
                            spell_id,
                            target: Some(slot),
                        }));
                    }
                }
            }
        }
        if party_needs_area_action {
            // The cached area attempt draws even if no eligible spell exists.
            let roll = rng.next_u15() % 1024;
            if roll < if healthy { 379 } else { 256 } && average_hp != 0 {
                if let Some(spell_id) = select_offense(true, average_hp) {
                    return Ok(Some(EnemyAction::Spell {
                        spell_id,
                        target: None,
                    }));
                }
            }
            // Native `0x4ed060`: when `uses_items` is set, draws a 30% roll and calls
            // `0x4014f0`, which is an unimplemented stub (`xor al, al; ret 8`).
            if profile.uses_items {
                let _ = rng.next_u15() % 1024;
            }
        }
        if slot < 5 {
            // A 15%/10% casting attempt prefers area, then single-target,
            // before physical fallback. Unavailable casting still draws.
            let roll = rng.next_u15() % 1024;
            if roll < if healthy { 154 } else { 102 } {
                if average_hp != 0 {
                    if let Some(spell_id) = select_offense(true, average_hp) {
                        return Ok(Some(EnemyAction::Spell {
                            spell_id,
                            target: None,
                        }));
                    }
                }
                if let Some(spell_id) = select_offense(false, target_hp) {
                    let spell_id = remap_enemy_spell_4fb6b0(spell_id, rng);
                    return Ok(Some(EnemyAction::Spell {
                        spell_id,
                        target: Some(slot),
                    }));
                }
            }
            if can_attack_target {
                return Ok(Some(EnemyAction::Physical { target: slot }));
            }
        }
        // Only the healthy tree (`0x4d7640..0x4d7720`) has these nested enemy-side 30% attempts.
        if slot >= 5 && healthy && rng.next_u15() % 1024 < 307 {
            if target_hp < target_max / 2 {
                if let Some(spell_id) = select_heal(false, target_max - target_hp, target_max) {
                    return Ok(Some(EnemyAction::Spell {
                        spell_id,
                        target: Some(slot),
                    }));
                }
            }
            if rng.next_u15() % 1024 < 307 && !magic_sealed {
                if let Some(spell_id) =
                    data.and_then(|data| select_buff_spell(profile, data, source_mp, false, rng))
                {
                    return Ok(Some(EnemyAction::Spell {
                        spell_id,
                        target: Some(slot),
                    }));
                }
            }
        }
    }
    Ok(None)
}

/// Native `0x4fb6b0` (called from `0x4d9c7f`): remaps enemy spell `7711`
/// (`0x1e1f`) to one of the five single-target elemental spells.
pub(super) const ENEMY_7711_REMAPPED_SPELLS: [u32; 5] = [207, 215, 232, 224, 240];

fn remap_enemy_spell_4fb6b0(spell_id: u32, rng: &mut CombatRng) -> u32 {
    if spell_id == 7711 {
        ENEMY_7711_REMAPPED_SPELLS[(rng.next_u15() % 5) as usize]
    } else {
        spell_id
    }
}

/// Native `0x4f4aa0`: estimated HP delta of a magic definition for AI selection.
fn estimate_heal_amount(spell: &fileformats::pal3::gdb::MagicDefinition, max_hp: i32) -> i32 {
    match spell.resource_modes[0] {
        0 => i32::from(spell.resource_amounts[0]),
        1 => (f64::from(max_hp) * f64::from(spell.resource_amounts[0]) * 0.01) as i32,
        2 => max_hp,
        _ => 0,
    }
}

/// Native `0x4f3c70` / `0x4f3dc0` / `0x4f3c20`: lowest active curable negative state ID (1..=25).
fn first_curable_state(actor: &PhysicalActor) -> Option<usize> {
    for i in 0..5 {
        if actor.poison.active[i] {
            return Some(i + 1);
        }
    }
    if actor.stat_modifiers.active[1] {
        return Some(7);
    }
    if actor.stat_modifiers.active[3] {
        return Some(9);
    }
    if actor.stat_modifiers.active[5] {
        return Some(11);
    }
    if actor.stat_modifiers.active[7] {
        return Some(13);
    }
    if actor.cannot_evade {
        return Some(14);
    }
    if actor.magic_sealed {
        return Some(15);
    }
    if actor.item_sealed {
        return Some(16);
    }
    if actor.sleep {
        return Some(17);
    }
    if actor.chaos {
        return Some(18);
    }
    if actor.double_damage {
        return Some(19);
    }
    None
}

/// Native 0x4f5070: nearest signed base effect to requested HP, first tie wins.
/// Affordability compares raw MP cost, even when spending discounts exist.
fn select_offensive_spell(
    profile: &EnemyAiProfile,
    data: &StatsData,
    mp: i32,
    area: bool,
    hp: i32,
) -> Option<u32> {
    let mut best = None;
    let mut distance = i32::MAX;
    for &id in profile.spells.iter().filter(|&&id| id != 0) {
        let spell = data.magic(id).unwrap();
        if spell.kind != 2 || spell.target_mode != if area { 4 } else { 3 } || spell.mp_cost > mp {
            continue;
        }
        let delta = i32::from(spell.base_effect)
            .wrapping_abs()
            .wrapping_sub(hp.wrapping_abs())
            .wrapping_abs();
        if delta < distance {
            distance = delta;
            best = Some(id);
        }
    }
    best
}

/// Native `0x4f4da0`: healing magic (`kind == 3`) nearest to requested HP delta, first tie wins.
fn select_heal_spell(
    profile: &EnemyAiProfile,
    data: &StatsData,
    mp: i32,
    area: bool,
    target_delta: i32,
    target_max_hp: i32,
) -> Option<u32> {
    let mut best = None;
    let mut distance = i32::MAX;
    for &id in profile.spells.iter().filter(|&&id| id != 0) {
        let spell = data.magic(id).unwrap();
        if spell.kind != 3 || spell.target_mode != if area { 2 } else { 1 } || spell.mp_cost > mp {
            continue;
        }
        let est = estimate_heal_amount(spell, target_max_hp);
        let delta = est
            .wrapping_abs()
            .wrapping_sub(target_delta.wrapping_abs())
            .wrapping_abs();
        if delta < distance {
            distance = delta;
            best = Some(id);
        }
    }
    best
}

/// Native `0x4f5330`: random eligible ally buff magic (`kind == 1`).
fn select_buff_spell(
    profile: &EnemyAiProfile,
    data: &StatsData,
    mp: i32,
    area: bool,
    rng: &mut CombatRng,
) -> Option<u32> {
    let mut candidates = [0u32; 4];
    let mut count = 0usize;
    for &id in profile.spells.iter().filter(|&&id| id != 0) {
        let spell = data.magic(id).unwrap();
        if spell.kind == 1 && spell.target_mode == if area { 2 } else { 1 } && spell.mp_cost <= mp {
            candidates[count] = id;
            count += 1;
        }
    }
    if count == 0 {
        None
    } else {
        Some(candidates[(rng.next_u15() as usize) % count])
    }
}

/// Native `0x4f6370` + `0x4f6d30`: cure magic (`conditions[state_id - 1] == 2`) with minimal `abs(est_heal)`.
fn select_cure_spell(
    profile: &EnemyAiProfile,
    data: &StatsData,
    mp: i32,
    area: bool,
    state_id: usize,
    target_max_hp: i32,
) -> Option<u32> {
    let cond_index = state_id.checked_sub(1)?;
    let mut best = None;
    let mut distance = i32::MAX;
    for &id in profile.spells.iter().filter(|&&id| id != 0) {
        let spell = data.magic(id).unwrap();
        if spell.kind == 0
            || spell.target_mode != if area { 2 } else { 1 }
            || spell.mp_cost > mp
            || spell.conditions.get(cond_index) != Some(&2)
        {
            continue;
        }
        let delta = estimate_heal_amount(spell, target_max_hp).wrapping_abs();
        if delta < distance {
            distance = delta;
            best = Some(id);
        }
    }
    best
}

/// Action chosen by native `CBAI` player auto-battle (`0x4d86d0` -> `0x4d8760` / `0x4d8af0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayerAiAction {
    Attack {
        target: usize,
    },
    Spell {
        spell_id: u32,
        targets: SpellTargets,
    },
    Skill {
        skill_id: u32,
        targets: SpellTargets,
    },
    Item {
        item_id: u32,
        targets: SpellTargets,
    },
    Defend,
}

/// Native `CBAI` player auto-battle planner (`0x4d86d0`):
/// - When `ai.negative` (`role+0x344`) is set, runs support/heal priority (`0x4d8760`):
///   healing skill (`0x4dab70`) -> healing magic (`0x4daa40`) -> healing item (`0x4daca0`)
///   for the most injured living ally under 50% HP.
/// - Then runs offensive priority (`0x4d8af0`):
///   - Multi-enemy AoE (`>= 2` living enemies): magic (`0x4d9d00`) -> skill (`0x4da350`) -> item (`0x4da900`).
///   - Single-target: attack (`0x4d9740`) -> magic (`0x4d9ba0`) -> skill (`0x4da1d0`) -> item (`0x4da770`).
/// - Falls back to `Defend` if enabled flags yield no executable command so the turn cannot deadlock.
pub fn choose_player_ai_action(
    battle: &BattleState,
    source: usize,
    inventory: Option<&InventoryState>,
    data: Option<&StatsData>,
) -> Option<PlayerAiAction> {
    if source >= 5 {
        return None;
    }
    let actor = battle.actor(source)?;
    if actor.unsupported_turn_effects
        || actor.skips_turn()
        || (!actor.ai.enabled && !actor.chaos && !actor.double_damage)
    {
        return None;
    }
    // Native `0x4d8793`/`0x4d8b01` -> `0x4d8d41`: Chaos (state 18) attacks a random
    // alive non-self actor across all 11 slots (allies or enemies).
    if actor.chaos {
        let candidates: Vec<usize> = (0..ACTOR_SLOTS)
            .filter(|&slot| {
                slot != source
                    && battle
                        .actor(slot)
                        .is_some_and(|a| !a.vitals.removed && a.vitals.current.hp > 0)
            })
            .collect();
        if candidates.is_empty() {
            return None;
        }
        let mut rng = *battle.rng();
        let target = candidates[(rng.next_u15() as usize) % candidates.len()];
        return Some(PlayerAiAction::Attack { target });
    }
    let mut strategy = actor.ai;
    // Native `0x4d8bc2`/`0x51397b`: Berserk (state 19) forces offensive auto-attack
    // even when manual control had `actor.ai` disabled, without defensive healing.
    if actor.double_damage {
        strategy.attack = true;
        strategy.negative = false;
    }
    // Native `0x4f7608` (state 15 = seal magic) and `0x4f758b` (state 16 = seal item).
    if actor.magic_sealed {
        strategy.magic = false;
    }
    if actor.item_sealed {
        strategy.item = false;
    }

    let living_enemies: Vec<usize> = (5..ACTOR_SLOTS)
        .filter(|&slot| {
            battle
                .actor(slot)
                .is_some_and(|a| !a.vitals.removed && a.vitals.current.hp > 0)
        })
        .collect();
    if living_enemies.is_empty() {
        return None;
    }

    let party_group_mask = |b: &BattleState| -> SpellTargets {
        SpellTargets::Group(std::array::from_fn(|slot| {
            slot < 5
                && b.actor(slot)
                    .is_some_and(|a| !a.vitals.removed && a.vitals.current.hp > 0)
        }))
    };
    let enemy_group_mask = |b: &BattleState| -> SpellTargets {
        SpellTargets::Group(std::array::from_fn(|slot| {
            slot >= 5
                && b.actor(slot)
                    .is_some_and(|a| !a.vitals.removed && a.vitals.current.hp > 0)
        }))
    };

    // 1. Defensive / support branch (`0x4d8760`, active when `ai.negative` is set).
    if strategy.negative
        && let Some(data) = data
    {
        // Native `0x4f5adc`/`0x4f5def`/`0x4f60da` give `CanRevive` (`conditions[24] == 2`)
        // a +100000 priority bonus whenever a party ally is dead (`!enabled || hp <= 0`).
        let dead_ally = (0..5).find(|&slot| {
            battle.actor(slot).is_some_and(|a| {
                !a.vitals.removed && (!a.vitals.enabled || a.vitals.current.hp <= 0)
            })
        });
        if let Some(ally) = dead_ally {
            let revive_party_targets = SpellTargets::Group(std::array::from_fn(|slot| {
                slot < 5 && battle.actor(slot).is_some_and(|a| !a.vitals.removed)
            }));
            if strategy.skill
                && let Some(magic) = battle.party_magic()
                && let Some(choice) = pick_player_revive_skill(
                    battle,
                    source,
                    ally,
                    revive_party_targets,
                    magic,
                    inventory,
                    data,
                )
            {
                return Some(choice);
            }
            if strategy.magic
                && let Some(magic) = battle.party_magic()
                && let Some(choice) = pick_player_revive_spell(
                    battle,
                    source,
                    ally,
                    revive_party_targets,
                    magic,
                    data,
                )
            {
                return Some(choice);
            }
            if strategy.item
                && let Some(inventory) = inventory
                && let Some(choice) = pick_player_revive_item(
                    battle,
                    source,
                    ally,
                    revive_party_targets,
                    inventory,
                    data,
                )
            {
                return Some(choice);
            }
        }

        let injured_ally = (0..5)
            .filter_map(|slot| {
                let a = battle.actor(slot)?;
                if a.vitals.removed || a.vitals.current.hp <= 0 || a.vitals.maximum.hp <= 0 {
                    return None;
                }
                if a.vitals.current.hp * 2 >= a.vitals.maximum.hp {
                    return None;
                }
                Some((
                    slot,
                    a.vitals.current.hp as f32 / a.vitals.maximum.hp as f32,
                ))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(slot, _)| slot);

        if let Some(ally) = injured_ally {
            let party_targets = party_group_mask(battle);
            if strategy.skill
                && let Some(magic) = battle.party_magic()
                && let Some(choice) = pick_player_heal_skill(
                    battle,
                    source,
                    ally,
                    party_targets,
                    magic,
                    inventory,
                    data,
                )
            {
                return Some(choice);
            }
            if strategy.magic
                && let Some(magic) = battle.party_magic()
                && let Some(choice) =
                    pick_player_heal_spell(battle, source, ally, party_targets, magic, data)
            {
                return Some(choice);
            }
            if strategy.item
                && let Some(inventory) = inventory
                && let Some(choice) =
                    pick_player_heal_item(battle, source, ally, party_targets, inventory, data)
            {
                return Some(choice);
            }
        }
    }

    // 2. Offensive AoE branch (`0x4d8af0` pre-loop: magic -> skill -> item).
    if living_enemies.len() >= 2
        && let Some(data) = data
    {
        let enemy_targets = enemy_group_mask(battle);
        let avg_hp = living_enemies
            .iter()
            .filter_map(|&slot| battle.actor(slot).map(|a| a.vitals.current.hp))
            .sum::<i32>()
            / living_enemies.len() as i32;
        if strategy.magic
            && let Some(magic) = battle.party_magic()
            && let Some(choice) =
                pick_player_offense_spell(battle, source, enemy_targets, avg_hp, magic, data)
        {
            return Some(choice);
        }
        if strategy.skill
            && let Some(magic) = battle.party_magic()
            && let Some(choice) =
                pick_player_offense_skill(battle, source, enemy_targets, magic, inventory, data)
        {
            return Some(choice);
        }
        if strategy.item
            && let Some(inventory) = inventory
            && let Some(choice) =
                pick_player_offense_item(battle, source, enemy_targets, inventory, data)
        {
            return Some(choice);
        }
    }

    // 3. Single-target offensive branch (`0x4d8af0` loop: attack -> magic -> skill -> item).
    let selectable =
        std::array::from_fn(|slot| slot >= 5 && battle.validate_physical(source, slot).is_ok());
    let target = target_selection::attack_default(battle, selectable).unwrap_or(living_enemies[0]);
    let target_hp = battle.actor(target).map_or(0, |a| a.vitals.current.hp);

    if strategy.attack && battle.validate_physical(source, target).is_ok() {
        return Some(PlayerAiAction::Attack { target });
    }
    if let Some(data) = data {
        if strategy.magic
            && let Some(magic) = battle.party_magic()
            && let Some(choice) = pick_player_offense_spell(
                battle,
                source,
                SpellTargets::Single(target),
                target_hp,
                magic,
                data,
            )
        {
            return Some(choice);
        }
        if strategy.skill
            && let Some(magic) = battle.party_magic()
            && let Some(choice) = pick_player_offense_skill(
                battle,
                source,
                SpellTargets::Single(target),
                magic,
                inventory,
                data,
            )
        {
            return Some(choice);
        }
        if strategy.item
            && let Some(inventory) = inventory
            && let Some(choice) = pick_player_offense_item(
                battle,
                source,
                SpellTargets::Single(target),
                inventory,
                data,
            )
        {
            return Some(choice);
        }
    }

    Some(PlayerAiAction::Defend)
}

fn pick_player_revive_skill(
    battle: &BattleState,
    source: usize,
    ally: usize,
    party_targets: SpellTargets,
    magic: &crate::openpal3::states::magic::MagicState,
    inventory: Option<&InventoryState>,
    data: &StatsData,
) -> Option<PlayerAiAction> {
    for row in spell_selection::skill_rows(data, magic, battle, source, inventory) {
        if !row.enabled || row.definition.conditions[24] != 2 {
            continue;
        }
        let targets = match row.definition.target_mode {
            1 => SpellTargets::Single(ally),
            2 => party_targets,
            _ => continue,
        };
        if battle
            .validate_player_skill(source, row.definition.id, targets, inventory, data)
            .is_ok()
        {
            return Some(PlayerAiAction::Skill {
                skill_id: row.definition.id,
                targets,
            });
        }
    }
    None
}

fn pick_player_revive_spell(
    battle: &BattleState,
    source: usize,
    ally: usize,
    party_targets: SpellTargets,
    magic: &crate::openpal3::states::magic::MagicState,
    data: &StatsData,
) -> Option<PlayerAiAction> {
    for group in spell_selection::rows(data, magic, source) {
        for row in group {
            let def = row.definition;
            if def.kind != 1 || def.conditions[24] != 2 {
                continue;
            }
            let targets = match def.target_mode {
                1 => SpellTargets::Single(ally),
                2 => party_targets,
                _ => continue,
            };
            if battle
                .validate_player_spell(source, def.id, targets, data, true)
                .is_ok()
            {
                return Some(PlayerAiAction::Spell {
                    spell_id: def.id,
                    targets,
                });
            }
        }
    }
    None
}

fn pick_player_revive_item(
    battle: &BattleState,
    source: usize,
    ally: usize,
    party_targets: SpellTargets,
    inventory: &InventoryState,
    data: &StatsData,
) -> Option<PlayerAiAction> {
    for row in
        spell_selection::item_rows_with_charges(data, inventory, 0, battle.spirit_bead_charges())
    {
        if !row.enabled || row.definition.conditions[24] != 2 {
            continue;
        }
        let targets = match row.definition.use_scope {
            1 => SpellTargets::Single(ally),
            2 => party_targets,
            _ => continue,
        };
        if battle
            .validate_player_item(source, row.definition.id, targets, inventory, data)
            .is_ok()
        {
            return Some(PlayerAiAction::Item {
                item_id: row.definition.id,
                targets,
            });
        }
    }
    None
}

fn pick_player_heal_skill(
    battle: &BattleState,
    source: usize,
    ally: usize,
    party_targets: SpellTargets,
    magic: &crate::openpal3::states::magic::MagicState,
    inventory: Option<&InventoryState>,
    data: &StatsData,
) -> Option<PlayerAiAction> {
    for row in spell_selection::skill_rows(data, magic, battle, source, inventory) {
        if !row.enabled {
            continue;
        }
        let def = row.definition;
        let is_heal = def.id == 0x1006 || def.resource_amounts[0] > 0;
        if !is_heal {
            continue;
        }
        let targets = match def.target_mode {
            1 => SpellTargets::Single(ally),
            2 => party_targets,
            _ => continue,
        };
        if battle
            .validate_player_skill(source, def.id, targets, inventory, data)
            .is_ok()
        {
            return Some(PlayerAiAction::Skill {
                skill_id: def.id,
                targets,
            });
        }
    }
    None
}

fn pick_player_heal_spell(
    battle: &BattleState,
    source: usize,
    ally: usize,
    party_targets: SpellTargets,
    magic: &crate::openpal3::states::magic::MagicState,
    data: &StatsData,
) -> Option<PlayerAiAction> {
    for group in spell_selection::rows(data, magic, source) {
        for row in group {
            let def = row.definition;
            if def.kind != 1 || def.resource_amounts[0] <= 0 {
                continue;
            }
            let targets = match def.target_mode {
                1 => SpellTargets::Single(ally),
                2 => party_targets,
                _ => continue,
            };
            if battle
                .validate_player_spell(source, def.id, targets, data, true)
                .is_ok()
            {
                return Some(PlayerAiAction::Spell {
                    spell_id: def.id,
                    targets,
                });
            }
        }
    }
    None
}

fn pick_player_heal_item(
    battle: &BattleState,
    source: usize,
    ally: usize,
    party_targets: SpellTargets,
    inventory: &InventoryState,
    data: &StatsData,
) -> Option<PlayerAiAction> {
    for row in
        spell_selection::item_rows_with_charges(data, inventory, 0, battle.spirit_bead_charges())
    {
        if !row.enabled || row.definition.amounts[0] <= 0 {
            continue;
        }
        let targets = match row.definition.use_scope {
            1 => SpellTargets::Single(ally),
            2 => party_targets,
            _ => continue,
        };
        if battle
            .validate_player_item(source, row.definition.id, targets, inventory, data)
            .is_ok()
        {
            return Some(PlayerAiAction::Item {
                item_id: row.definition.id,
                targets,
            });
        }
    }
    None
}

fn pick_player_offense_spell(
    battle: &BattleState,
    source: usize,
    targets: SpellTargets,
    target_hp: i32,
    magic: &crate::openpal3::states::magic::MagicState,
    data: &StatsData,
) -> Option<PlayerAiAction> {
    let want_mode = match targets {
        SpellTargets::Single(_) => 3,
        SpellTargets::Group(_) => 4,
    };
    let mut best: Option<(u32, i32)> = None;
    for group in spell_selection::rows(data, magic, source) {
        for row in group {
            let def = row.definition;
            if def.kind != 2 || def.target_mode != want_mode {
                continue;
            }
            if battle
                .validate_player_spell(source, def.id, targets, data, true)
                .is_err()
            {
                continue;
            }
            let dist = i32::from(def.base_effect)
                .wrapping_abs()
                .wrapping_sub(target_hp.wrapping_abs())
                .wrapping_abs();
            if best.is_none_or(|(_, best_dist)| dist < best_dist) {
                best = Some((def.id, dist));
            }
        }
    }
    best.map(|(spell_id, _)| PlayerAiAction::Spell { spell_id, targets })
}

fn pick_player_offense_skill(
    battle: &BattleState,
    source: usize,
    targets: SpellTargets,
    magic: &crate::openpal3::states::magic::MagicState,
    inventory: Option<&InventoryState>,
    data: &StatsData,
) -> Option<PlayerAiAction> {
    let want_mode = match targets {
        SpellTargets::Single(_) => 3,
        SpellTargets::Group(_) => 4,
    };
    for row in spell_selection::skill_rows(data, magic, battle, source, inventory) {
        if !row.enabled || row.definition.target_mode != want_mode {
            continue;
        }
        if battle
            .validate_player_skill(source, row.definition.id, targets, inventory, data)
            .is_ok()
        {
            return Some(PlayerAiAction::Skill {
                skill_id: row.definition.id,
                targets,
            });
        }
    }
    None
}

fn pick_player_offense_item(
    battle: &BattleState,
    source: usize,
    targets: SpellTargets,
    inventory: &InventoryState,
    data: &StatsData,
) -> Option<PlayerAiAction> {
    let want_mode = match targets {
        SpellTargets::Single(_) => 3,
        SpellTargets::Group(_) => 4,
    };
    for row in
        spell_selection::item_rows_with_charges(data, inventory, 1, battle.spirit_bead_charges())
    {
        if !row.enabled || row.definition.use_scope != want_mode {
            continue;
        }
        if battle
            .validate_player_item(source, row.definition.id, targets, inventory, data)
            .is_ok()
        {
            return Some(PlayerAiAction::Item {
                item_id: row.definition.id,
                targets,
            });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::states::stats::{Attributes, Resources};

    fn actor() -> PhysicalActor {
        let mut actor = PhysicalActor::new(
            20,
            Attributes {
                hp: 100,
                qi: 100,
                mp: 100,
                attack: 30,
                defense: 10,
                speed: 3,
                luck: 2,
                ..Default::default()
            },
            Resources {
                hp: 100,
                qi: 0,
                mp: 0,
            },
        );
        actor.normal_attack = 924;
        actor
    }

    fn profile() -> EnemyAiProfile {
        EnemyAiProfile {
            role_id: 701,
            spells: [0; 4],
            uses_items: false,
        }
    }

    #[test]
    fn native_no_decision_keeps_a_ready_enemy_waiting_instead_of_always_attacking() {
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(actor());
        actors[5] = Some(actor());
        let mut rng = CombatRng::new(0);
        assert_eq!(
            choose_noncasting_physical(&actors, 5, &profile(), &mut rng),
            Ok(None)
        );
        assert_eq!(rng.draws(), 8);
        let mut rng = CombatRng::new(6);
        assert_eq!(
            choose_noncasting_physical(&actors, 5, &profile(), &mut rng),
            Ok(Some(0))
        );
        assert_eq!(rng.draws(), 2);
    }

    #[test]
    fn unsupported_decision_trees_do_not_mutate_rng_or_resources() {
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(actor());
        actors[5] = Some(actor());
        let mut rng = CombatRng::new(1);
        let before = rng;
        let mut caster = profile();
        caster.spells[0] = 210;
        assert_eq!(
            choose_noncasting_physical(&actors, 5, &caster, &mut rng),
            Err(AiError::UnsupportedCasting)
        );
        actors[0].as_mut().unwrap().unsupported_equipment = true;
        assert_eq!(
            choose_noncasting_physical(&actors, 5, &profile(), &mut rng),
            Err(AiError::UnsupportedEquipment)
        );
        actors[0].as_mut().unwrap().unsupported_equipment = false;
        actors[5].as_mut().unwrap().vitals.current.hp = 101;
        assert_eq!(
            choose_noncasting_physical(&actors, 5, &profile(), &mut rng),
            Err(AiError::InvalidVitals)
        );
        assert_eq!(rng, before);
        assert_eq!(actors[0].as_ref().unwrap().vitals.current.hp, 100);
    }

    #[test]
    fn quarter_health_boundary_changes_priority_without_forcing_an_attack() {
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(actor());
        actors[5] = Some(actor());
        for (hp, draws) in [(50, 2), (25, 2), (24, 1), (1, 1)] {
            actors[5].as_mut().unwrap().vitals.current.hp = hp;
            let mut rng = CombatRng::new(6);
            assert_eq!(
                choose_noncasting_physical(&actors, 5, &profile(), &mut rng),
                Ok(Some(0))
            );
            assert_eq!(rng.draws(), draws);
        }
        let mut rng = CombatRng::new(0);
        assert_eq!(
            choose_noncasting_physical(&actors, 5, &profile(), &mut rng),
            Ok(None)
        );
    }

    #[test]
    fn dead_present_party_members_affect_the_area_attempt_but_are_not_targets() {
        let mut actors = std::array::from_fn(|_| None);
        let mut wounded = actor();
        wounded.vitals.current.hp = 49;
        actors[0] = Some(wounded);
        let mut dead = actor();
        dead.vitals.current.hp = 0;
        dead.vitals.enabled = false;
        actors[1] = Some(dead);
        actors[5] = Some(actor());
        let mut rng = CombatRng::new(6);
        assert_eq!(
            choose_noncasting_physical(&actors, 5, &profile(), &mut rng),
            Ok(Some(0))
        );
        assert_eq!(rng.draws(), 3);
        actors[5].as_mut().unwrap().vitals.current.hp = 24;
        let mut rng = CombatRng::new(6);
        assert_eq!(
            choose_noncasting_physical(&actors, 5, &profile(), &mut rng),
            Ok(Some(0))
        );
        assert_eq!(rng.draws(), 1);
    }

    #[test]
    fn moving_targets_keep_native_attempt_draws_and_fall_through_to_resting_targets() {
        let mut actors = std::array::from_fn(|_| None);
        for slot in [0, 1, 2, 5] {
            actors[slot] = Some(actor());
        }
        for (hp, draws, no_target_draws) in [(100, 3, 6), (49, 5, 8), (24, 3, 8)] {
            for actor in actors.iter_mut().flatten() {
                actor.vitals.current.hp = hp;
            }
            let mut rest = [true; ACTOR_SLOTS];
            rest[0] = false;
            let mut rng = CombatRng::new(6);
            assert_eq!(
                choose_noncasting_physical_with_rest(&actors, 5, &profile(), &mut rng, rest),
                Ok(Some(1))
            );
            assert_eq!(rng.draws(), draws);
            rest[..3].fill(false);
            let mut rng = CombatRng::new(6);
            assert_eq!(
                choose_noncasting_physical_with_rest(&actors, 5, &profile(), &mut rng, rest),
                Ok(None)
            );
            assert_eq!(rng.draws(), no_target_draws);
        }
    }

    #[test]
    fn boss_739_opens_with_spell_7709_at_full_hp_only() {
        use fileformats::pal3::gdb::MagicDefinition;

        let mut spell_7709 = MagicDefinition::default();
        spell_7709.id = 7709;
        spell_7709.name = "boss739_open".to_owned();
        spell_7709.kind = 2;
        spell_7709.target_mode = 4;
        spell_7709.mp_cost = 10;
        spell_7709.prerequisite = -1;
        spell_7709.resource_amounts[0] = -100;
        let data = crate::openpal3::loaders::stats::test_data_with_magic(&[spell_7709]);

        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(actor());
        let mut dead = actor();
        dead.vitals.enabled = false;
        dead.vitals.current.hp = 0;
        actors[1] = Some(dead);
        actors[2] = Some(actor());
        let mut boss = actor();
        boss.role_id = Some(739);
        actors[5] = Some(boss);

        let profile = EnemyAiProfile {
            role_id: 739,
            spells: [0; 4],
            uses_items: false,
        };
        let mut rng = CombatRng::new(42);
        let action = choose_offensive_action(&actors, 5, &profile, &mut rng, [true; 11], &data)
            .unwrap()
            .unwrap();
        assert_eq!(
            action,
            EnemyAction::Spell {
                spell_id: 7709,
                target: None,
            }
        );
        assert_eq!(rng.draws(), 0);

        // Once damaged (cur_hp < max_hp), falls back to normal AI (physical attack).
        actors[5].as_mut().unwrap().vitals.current.hp -= 1;
        let action = choose_offensive_action(&actors, 5, &profile, &mut rng, [true; 11], &data)
            .unwrap()
            .unwrap();
        assert!(matches!(action, EnemyAction::Physical { target: 0 | 2 }));
    }

    #[test]
    fn player_ai_strategy_follows_native_heal_aoe_single_and_defend_priority() {
        use crate::openpal3::{
            combat::battle::PlayerAiStrategy, combat::timeline::Opening, states::magic::MagicState,
        };
        use fileformats::pal3::gdb::{ItemDefinition, MagicDefinition};

        let make_magic = |id: u32, kind: u8, target_mode: u8, hp_amt: i16, cost: i32| {
            let mut resource_amounts = [0; 12];
            resource_amounts[0] = hp_amt;
            MagicDefinition {
                id,
                name: format!("m{id}"),
                kind,
                elements: [true, false, false, false, false],
                target_mode,
                usable_by: [true; 5],
                mp_cost: cost,
                base_effect: hp_amt.abs(),
                prerequisite: -1,
                resource_modes: [0; 12],
                resource_amounts,
                ..MagicDefinition::default()
            }
        };
        let make_item = |id: u32, category: u8, use_scope: u8, hp_amt: i16| {
            let mut amounts = [0; 12];
            amounts[0] = hp_amt;
            ItemDefinition {
                id,
                name: format!("i{id}"),
                category,
                use_context: 1,
                use_scope,
                modes: [0; 12],
                amounts,
                ..ItemDefinition::default()
            }
        };
        let data = crate::openpal3::loaders::stats::test_data_with_combat_items(
            &[],
            &[
                make_magic(5101, 1, 1, 60, 10),    // single-ally heal spell
                make_magic(5201, 2, 3, -70, 10),   // single-enemy offense spell
                make_magic(5202, 2, 4, -50, 15),   // all-enemies AoE spell
                make_magic(0x1010, 0, 1, 80, 10),  // single-ally heal skill (kind 0)
                make_magic(0x1020, 0, 3, -60, 10), // single-enemy offense skill
            ],
            &[
                make_item(6101, 1, 1, 50),  // single-ally heal item
                make_item(6201, 2, 3, -40), // single-enemy offense item
            ],
        );

        let mut actors = std::array::from_fn(|_| None);
        let mut hero = actor();
        hero.vitals.current.mp = 50;
        hero.vitals.current.qi = 50;
        hero.vitals.maximum.mp = 50;
        hero.vitals.maximum.qi = 50;
        let mut ally = actor();
        ally.vitals.current.hp = 40; // < 50% of 100
        let enemy5 = actor();
        let enemy6 = actor();
        actors[0] = Some(hero);
        actors[1] = Some(ally);
        actors[5] = Some(enemy5);
        actors[6] = Some(enemy6);

        let mut magic = MagicState::default();
        magic.learn(0, 5101, &data);
        magic.learn(0, 5201, &data);
        magic.learn(0, 5202, &data);
        magic.learn(0, 0x1010, &data);
        magic.learn(0, 0x1020, &data);

        let mut inv = InventoryState::default();
        inv.add_stack(6101, 2);
        inv.add_stack(6201, 2);

        let mut battle = BattleState::new(actors, Opening::Normal, 6, 100).with_party_magic(magic);

        // 1. Negative=true prefers support/heal: skill (0x4dab70) -> magic (0x4daa40) -> item (0x4daca0).
        battle.set_actor_ai(
            0,
            PlayerAiStrategy {
                attack: true,
                magic: true,
                skill: true,
                item: true,
                negative: true,
                enabled: true,
            },
        );
        assert_eq!(
            choose_player_ai_action(&battle, 0, Some(&inv), Some(&data)),
            Some(PlayerAiAction::Skill {
                skill_id: 0x1010,
                targets: SpellTargets::Single(1),
            })
        );

        // Disable skill -> falls through to healing magic.
        battle.set_actor_ai(
            0,
            PlayerAiStrategy {
                attack: true,
                magic: true,
                skill: false,
                item: true,
                negative: true,
                enabled: true,
            },
        );
        assert_eq!(
            choose_player_ai_action(&battle, 0, Some(&inv), Some(&data)),
            Some(PlayerAiAction::Spell {
                spell_id: 5101,
                targets: SpellTargets::Single(1),
            })
        );

        // Disable magic too -> falls through to healing item.
        battle.set_actor_ai(
            0,
            PlayerAiStrategy {
                attack: true,
                magic: false,
                skill: false,
                item: true,
                negative: true,
                enabled: true,
            },
        );
        assert_eq!(
            choose_player_ai_action(&battle, 0, Some(&inv), Some(&data)),
            Some(PlayerAiAction::Item {
                item_id: 6101,
                targets: SpellTargets::Single(1),
            })
        );

        // 2. Negative=false skips heal; with 2 enemies and magic=true picks AoE spell (0x4d9d00).
        battle.set_actor_ai(
            0,
            PlayerAiStrategy {
                attack: true,
                magic: true,
                skill: true,
                item: true,
                negative: false,
                enabled: true,
            },
        );
        let mut expected_enemy_group = [false; ACTOR_SLOTS];
        expected_enemy_group[5] = true;
        expected_enemy_group[6] = true;
        assert_eq!(
            choose_player_ai_action(&battle, 0, Some(&inv), Some(&data)),
            Some(PlayerAiAction::Spell {
                spell_id: 5202,
                targets: SpellTargets::Group(expected_enemy_group),
            })
        );

        // 3. Single-target priority when AoE is unavailable: attack -> magic -> skill -> item -> Defend.
        battle.set_actor_ai(
            0,
            PlayerAiStrategy {
                attack: false,
                magic: false,
                skill: true,
                item: true,
                negative: false,
                enabled: true,
            },
        );
        assert_eq!(
            choose_player_ai_action(&battle, 0, Some(&inv), Some(&data)),
            Some(PlayerAiAction::Skill {
                skill_id: 0x1020,
                targets: SpellTargets::Single(6),
            })
        );

        battle.set_actor_ai(
            0,
            PlayerAiStrategy {
                attack: false,
                magic: false,
                skill: false,
                item: true,
                negative: false,
                enabled: true,
            },
        );
        assert_eq!(
            choose_player_ai_action(&battle, 0, Some(&inv), Some(&data)),
            Some(PlayerAiAction::Item {
                item_id: 6201,
                targets: SpellTargets::Single(6),
            })
        );

        // 4. No enabled executable actions -> Defend fallback (never deadlocks).
        battle.set_actor_ai(
            0,
            PlayerAiStrategy {
                attack: false,
                magic: false,
                skill: false,
                item: false,
                negative: false,
                enabled: true,
            },
        );
        assert_eq!(
            choose_player_ai_action(&battle, 0, Some(&inv), Some(&data)),
            Some(PlayerAiAction::Defend)
        );
    }

    #[test]
    fn player_ai_prioritizes_reviving_dead_allies_under_negative_strategy() {
        use crate::openpal3::{
            combat::{battle::PlayerAiStrategy, timeline::Opening},
            states::magic::MagicState,
        };
        use fileformats::pal3::gdb::{ItemDefinition, MagicDefinition};

        let mut actors = std::array::from_fn(|_| None);
        let mut hero = actor();
        hero.vitals.current.mp = 50;
        hero.vitals.current.qi = 50;
        hero.vitals.maximum.mp = 50;
        hero.vitals.maximum.qi = 50;
        let mut dead_ally = actor();
        dead_ally.vitals.current.hp = 0;
        let mut injured_ally = actor();
        injured_ally.vitals.current.hp = 40; // < 50% of 100
        let enemy5 = actor();
        actors[0] = Some(hero);
        actors[1] = Some(dead_ally);
        actors[2] = Some(injured_ally);
        actors[5] = Some(enemy5);

        let mut heal_skill = MagicDefinition::default();
        heal_skill.id = 0x1010;
        heal_skill.name = "heal_skill".to_owned();
        heal_skill.kind = 0;
        heal_skill.target_mode = 1;
        heal_skill.usable_by = [true; 5];
        heal_skill.mp_cost = 10;
        heal_skill.prerequisite = -1;
        heal_skill.resource_amounts[0] = 80;
        heal_skill.elements[0] = true;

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

        let mut revive_spell = MagicDefinition::default();
        revive_spell.id = 5301;
        revive_spell.name = "revive_spell".to_owned();
        revive_spell.kind = 1;
        revive_spell.target_mode = 1;
        revive_spell.usable_by = [true; 5];
        revive_spell.mp_cost = 10;
        revive_spell.prerequisite = -1;
        revive_spell.resource_amounts[0] = 80;
        revive_spell.conditions[24] = 2;
        revive_spell.elements[0] = true;

        let mut revive_item = ItemDefinition::default();
        revive_item.id = 6301;
        revive_item.name = "revive_item".to_owned();
        revive_item.category = 1;
        revive_item.use_scope = 1;
        revive_item.use_context = 1;
        revive_item.amounts[0] = 80;
        revive_item.conditions[24] = 2;

        let data = crate::openpal3::loaders::stats::test_data_with_combat_items(
            &[],
            &[heal_skill, revive_skill, revive_spell],
            &[revive_item],
        );

        let mut magic = MagicState::default();
        magic.learn(0, 0x1010, &data);
        magic.learn(0, 0x1030, &data);
        magic.learn(0, 5301, &data);

        let mut battle = BattleState::new(actors, Opening::Normal, 1, 100).with_party_magic(magic);
        battle.normalize_resources();
        assert!(!battle.actor(1).unwrap().vitals.enabled);

        let mut inv = InventoryState::default();
        inv.add_stack(6301, 2);

        // Target selection & default highlighting prefer the dead ally when `can_revive == true`.
        let eligible = spell_selection::eligible_for_mode_with_revive(&battle, 1, true);
        assert!(eligible[1]);
        assert_eq!(
            target_selection::ally_default_with_revive(&battle, eligible, [false; 5], true),
            Some(1)
        );
        assert!(!spell_selection::eligible_for_mode_with_revive(&battle, 1, false)[1]);

        // Revive skill beats living-ally heal skill.
        battle.set_actor_ai(
            0,
            PlayerAiStrategy {
                attack: true,
                magic: true,
                skill: true,
                item: true,
                negative: true,
                enabled: true,
            },
        );
        assert_eq!(
            choose_player_ai_action(&battle, 0, Some(&inv), Some(&data)),
            Some(PlayerAiAction::Skill {
                skill_id: 0x1030,
                targets: SpellTargets::Single(1),
            })
        );

        // Without skill, picks revive spell.
        battle.set_actor_ai(
            0,
            PlayerAiStrategy {
                attack: true,
                magic: true,
                skill: false,
                item: true,
                negative: true,
                enabled: true,
            },
        );
        assert_eq!(
            choose_player_ai_action(&battle, 0, Some(&inv), Some(&data)),
            Some(PlayerAiAction::Spell {
                spell_id: 5301,
                targets: SpellTargets::Single(1),
            })
        );

        // Without skill/magic, picks revive item.
        battle.set_actor_ai(
            0,
            PlayerAiStrategy {
                attack: true,
                magic: false,
                skill: false,
                item: true,
                negative: true,
                enabled: true,
            },
        );
        assert_eq!(
            choose_player_ai_action(&battle, 0, Some(&inv), Some(&data)),
            Some(PlayerAiAction::Item {
                item_id: 6301,
                targets: SpellTargets::Single(1),
            })
        );
    }

    #[test]
    #[ignore = "requires PAL3_AI_ORACLE"]
    fn original_noncasting_health_bands_match_proposals_and_rng() {
        use serde::Deserialize;
        #[derive(Deserialize)]
        struct Actor {
            hp: i32,
            max_hp: i32,
            enabled: bool,
            #[serde(default = "default_rest")]
            at_rest: bool,
        }
        #[derive(Deserialize)]
        struct ResultState {
            proposal: Option<[i32; 4]>,
            returned: u8,
            seed: u32,
            draws: u32,
        }
        #[derive(Deserialize)]
        struct Case {
            actors: [Option<Actor>; ACTOR_SLOTS],
            source: usize,
            seed: u32,
            result: ResultState,
        }
        #[derive(Deserialize)]
        struct Oracle {
            cases: Vec<Case>,
        }
        fn default_rest() -> bool {
            true
        }
        let oracle: Oracle = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_AI_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        assert!(!oracle.cases.is_empty());
        for (index, case) in oracle.cases.iter().enumerate() {
            let actors = std::array::from_fn(|slot| {
                case.actors[slot].as_ref().map(|a| {
                    let mut result = actor();
                    result.vitals.current.hp = a.hp;
                    result.vitals.maximum.hp = a.max_hp;
                    result.vitals.enabled = a.enabled;
                    result
                })
            });
            let mut rng = CombatRng::new(case.seed);
            let rest = std::array::from_fn(|slot| {
                case.actors[slot].as_ref().is_none_or(|actor| actor.at_rest)
            });
            let choice = choose_noncasting_physical_with_rest(
                &actors,
                case.source,
                &profile(),
                &mut rng,
                rest,
            )
            .unwrap();
            assert_eq!(
                choice.map(|target| [0x103, 0, case.source as i32, target as i32]),
                case.result.proposal,
                "native decision {index}"
            );
            assert_eq!(
                (choice.is_some() as u8, rng.state(), rng.draws()),
                (case.result.returned, case.result.seed, case.result.draws),
                "native RNG {index}"
            );
        }
        eprintln!(
            "Compared {} native non-casting AI decisions",
            oracle.cases.len()
        );
    }

    #[test]
    fn unsupported_known_spell_categories_do_not_advance_rng() {
        use fileformats::pal3::gdb::MagicDefinition;
        let data = crate::openpal3::loaders::stats::test_data_with_magic(&[MagicDefinition {
            id: 7799,
            kind: 4,
            target_mode: 5,
            prerequisite: -1,
            ..Default::default()
        }]);
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(actor());
        actors[5] = Some(actor());
        let mut profile = profile();
        profile.spells[0] = 7799;
        let mut rng = CombatRng::new(6);
        let before = rng;
        assert_eq!(
            choose_offensive_action(&actors, 5, &profile, &mut rng, [true; ACTOR_SLOTS], &data),
            Err(AiError::UnsupportedSpellKind)
        );
        assert_eq!(rng, before);
    }

    #[test]
    fn enemy_spell_7711_remaps_via_4fb6b0_and_ai_tolerates_removed_actors() {
        use fileformats::pal3::gdb::MagicDefinition;
        let mut resource_amounts = [0; 12];
        resource_amounts[0] = -40;
        let mut defs = vec![MagicDefinition {
            id: 7711,
            kind: 2,
            target_mode: 3,
            mp_cost: 5,
            resource_amounts,
            prerequisite: -1,
            ..Default::default()
        }];
        for &id in &ENEMY_7711_REMAPPED_SPELLS {
            defs.push(MagicDefinition {
                id,
                kind: 2,
                target_mode: 3,
                mp_cost: 5,
                resource_amounts,
                prerequisite: -1,
                ..Default::default()
            });
        }
        let data = crate::openpal3::loaders::stats::test_data_with_magic(&defs);
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(actor());
        let mut caster = actor();
        caster.vitals.current.mp = 50;
        caster.vitals.maximum.mp = 50;
        actors[5] = Some(caster);
        let mut escaped = actor();
        escaped.vitals.enabled = false;
        escaped.vitals.removed = true;
        escaped.vitals.current.hp = 0;
        escaped.escaped = true;
        actors[6] = Some(escaped);

        let mut profile = profile();
        profile.spells[0] = 7711;
        let mut remapped = None;
        for seed in 1..=64 {
            let mut rng = CombatRng::new(seed);
            let action =
                choose_offensive_action(&actors, 5, &profile, &mut rng, [true; ACTOR_SLOTS], &data)
                    .unwrap();
            if let Some(EnemyAction::Spell {
                spell_id,
                target: Some(0),
            }) = action
            {
                assert!(ENEMY_7711_REMAPPED_SPELLS.contains(&spell_id));
                remapped = Some(spell_id);
                break;
            }
        }
        let spell_id = remapped.expect("expected 7711 to be chosen and remapped");
        let mut battle = BattleState::new(
            actors,
            crate::openpal3::combat::timeline::Opening::EnemiesReady,
            1,
            0,
        );
        let report = battle
            .resolve_enemy_spell(
                5,
                &profile,
                spell_id,
                SpellTargets::Single(0),
                [true; ACTOR_SLOTS],
                &data,
            )
            .unwrap();
        assert_eq!(report.targets.len(), 1);
        assert_eq!(report.targets[0].target, 0);
    }

    #[test]
    fn enemy_ai_heals_cures_buffs_and_accepts_uses_items_stub() {
        use fileformats::pal3::gdb::MagicDefinition;
        let mut cure_conditions = [0i16; 25];
        cure_conditions[0] = 2; // Cure Wind poison (state 1)
        let mut buff_conditions = [0i16; 25];
        buff_conditions[5] = 1; // Attack Up (state 6)
        let mut heal40 = [0i16; 12];
        heal40[0] = 40;
        let mut heal80 = [0i16; 12];
        heal80[0] = 80;
        let mut heal60 = [0i16; 12];
        heal60[0] = 60;
        let data = crate::openpal3::loaders::stats::test_data_with_magic(&[
            MagicDefinition {
                id: 301,
                kind: 3,
                target_mode: 1,
                mp_cost: 10,
                resource_amounts: heal40,
                prerequisite: -1,
                ..Default::default()
            },
            MagicDefinition {
                id: 302,
                kind: 3,
                target_mode: 1,
                mp_cost: 15,
                resource_amounts: heal80,
                prerequisite: -1,
                ..Default::default()
            },
            MagicDefinition {
                id: 303,
                kind: 3,
                target_mode: 2,
                mp_cost: 20,
                resource_amounts: heal60,
                prerequisite: -1,
                ..Default::default()
            },
            MagicDefinition {
                id: 304,
                kind: 1,
                target_mode: 1,
                mp_cost: 10,
                conditions: cure_conditions,
                prerequisite: -1,
                ..Default::default()
            },
            MagicDefinition {
                id: 305,
                kind: 1,
                target_mode: 1,
                mp_cost: 10,
                conditions: buff_conditions,
                prerequisite: -1,
                ..Default::default()
            },
        ]);

        // 1. Area heal when >= 2 enemies are below 50% HP (`0x4d9a70` / `0x4f4da0`).
        let mut actors: [Option<PhysicalActor>; ACTOR_SLOTS] = std::array::from_fn(|_| None);
        actors[0] = Some(actor());
        let mut e5 = actor();
        e5.vitals.current.hp = 40;
        e5.vitals.current.mp = 100;
        let mut e6 = actor();
        e6.vitals.current.hp = 30;
        actors[5] = Some(e5);
        actors[6] = Some(e6);
        let mut prof = profile();
        prof.spells = [301, 302, 303, 0];
        prof.uses_items = true;
        let mut picked_area_heal = false;
        for seed in 1..64 {
            let mut rng = CombatRng::new(seed);
            if choose_offensive_action(&actors, 5, &prof, &mut rng, [true; ACTOR_SLOTS], &data)
                == Ok(Some(EnemyAction::Spell {
                    spell_id: 303,
                    target: None,
                }))
            {
                picked_area_heal = true;
                break;
            }
        }
        assert!(picked_area_heal);

        // 2. Single heal picks spell nearest to missing HP (`max_hp - hp = 70` -> 80 beats 40).
        actors[6].as_mut().unwrap().vitals.current.hp = 100;
        actors[5].as_mut().unwrap().vitals.current.hp = 30;
        let mut picked_single = None;
        for seed in 1..64 {
            let mut rng = CombatRng::new(seed);
            if let Ok(Some(EnemyAction::Spell {
                spell_id,
                target: Some(5),
            })) =
                choose_offensive_action(&actors, 5, &prof, &mut rng, [true; ACTOR_SLOTS], &data)
            {
                picked_single = Some(spell_id);
                break;
            }
        }
        assert_eq!(picked_single, Some(302));

        // 3. Cure selects spell with `conditions[state_id - 1] == 2` for poisoned ally.
        actors[5].as_mut().unwrap().vitals.current.hp = 100;
        actors[6].as_mut().unwrap().poison.active[0] = true;
        prof.spells = [304, 0, 0, 0];
        let mut picked_cure = false;
        for seed in 1..64 {
            let mut rng = CombatRng::new(seed);
            if choose_offensive_action(&actors, 5, &prof, &mut rng, [true; ACTOR_SLOTS], &data)
                == Ok(Some(EnemyAction::Spell {
                    spell_id: 304,
                    target: Some(6),
                }))
            {
                picked_cure = true;
                break;
            }
        }
        assert!(picked_cure);

        // 4. Healthy tree buffs ally with `kind == 1, target_mode == 1`.
        actors[6].as_mut().unwrap().poison.active[0] = false;
        prof.spells = [305, 0, 0, 0];
        let mut picked_buff = false;
        for seed in 1..128 {
            let mut rng = CombatRng::new(seed);
            if choose_offensive_action(&actors, 5, &prof, &mut rng, [true; ACTOR_SLOTS], &data)
                == Ok(Some(EnemyAction::Spell {
                    spell_id: 305,
                    target: Some(6),
                }))
            {
                picked_buff = true;
                break;
            }
        }
        assert!(picked_buff);
    }

    #[test]
    fn offensive_selection_uses_first_nearest_effect_and_raw_mana_cost() {
        use fileformats::pal3::gdb::MagicDefinition;
        let data = crate::openpal3::loaders::stats::test_data_with_magic(&[
            MagicDefinition {
                id: 207,
                kind: 2,
                target_mode: 3,
                mp_cost: 20,
                base_effect: -40,
                prerequisite: -1,
                ..Default::default()
            },
            MagicDefinition {
                id: 215,
                kind: 2,
                target_mode: 3,
                mp_cost: 20,
                base_effect: -60,
                prerequisite: -1,
                ..Default::default()
            },
        ]);
        let mut profile = profile();
        profile.spells = [207, 215, 0, 0];
        assert_eq!(
            select_offensive_spell(&profile, &data, 20, false, 50),
            Some(207)
        );
        assert_eq!(select_offensive_spell(&profile, &data, 19, false, 50), None);
    }

    #[test]
    fn enemy_ai_handles_hold_sleep_chaos_seal_magic_and_hermit_targets() {
        use fileformats::pal3::gdb::MagicDefinition;

        let data = crate::openpal3::loaders::stats::test_data_with_magic(&[MagicDefinition {
            id: 207,
            kind: 2,
            target_mode: 3,
            mp_cost: 10,
            base_effect: -40,
            prerequisite: -1,
            ..Default::default()
        }]);
        let mut prof = profile();
        prof.spells = [207, 0, 0, 0];
        let mut actors: [Option<PhysicalActor>; ACTOR_SLOTS] = std::array::from_fn(|_| None);
        actors[0] = Some(actor());
        actors[1] = Some(actor());
        actors[5] = Some(actor());
        actors[6] = Some(actor());
        actors[5].as_mut().unwrap().vitals.current.mp = 50;

        // 1. Hold (14) and Sleep (17) skip enemy turn (`Ok(None)`).
        actors[5].as_mut().unwrap().cannot_evade = true;
        let mut rng = CombatRng::new(1);
        assert_eq!(
            choose_offensive_action(&actors, 5, &prof, &mut rng, [true; ACTOR_SLOTS], &data),
            Ok(None)
        );
        actors[5].as_mut().unwrap().cannot_evade = false;
        actors[5].as_mut().unwrap().sleep = true;
        assert_eq!(
            choose_offensive_action(&actors, 5, &prof, &mut rng, [true; ACTOR_SLOTS], &data),
            Ok(None)
        );
        actors[5].as_mut().unwrap().sleep = false;

        // 2. Hermit (`invulnerable`, 23) excludes slot 0 from physical attacks,
        //    while Wall/Mirror on slot 1 still permit targeting without UnsupportedStatusOrFormation.
        actors[0].as_mut().unwrap().vitals.invulnerable = true;
        actors[1].as_mut().unwrap().physical_barrier = true;
        actors[5].as_mut().unwrap().magic_sealed = true;
        for seed in 1..=20 {
            let mut rng = CombatRng::new(seed);
            let choice =
                choose_offensive_action(&actors, 5, &prof, &mut rng, [true; ACTOR_SLOTS], &data)
                    .unwrap();
            assert!(
                !matches!(choice, Some(EnemyAction::Physical { target: 0 })),
                "Hermit slot 0 must not be physically targeted (seed {seed})"
            );
            assert!(
                !matches!(choice, Some(EnemyAction::Spell { .. })),
                "Seal Magic must suppress enemy spells (seed {seed})"
            );
        }

        // 3. Chaos (18) attacks a random non-self alive actor across all slots (including enemy ally slot 6).
        actors[0].as_mut().unwrap().vitals.invulnerable = false;
        actors[5].as_mut().unwrap().magic_sealed = false;
        actors[5].as_mut().unwrap().chaos = true;
        let mut hit_ally = false;
        for seed in 1..=50 {
            let mut rng = CombatRng::new(seed);
            if let Ok(Some(EnemyAction::Physical { target })) =
                choose_offensive_action(&actors, 5, &prof, &mut rng, [true; ACTOR_SLOTS], &data)
            {
                assert_ne!(target, 5);
                if target == 6 {
                    hit_ally = true;
                }
            }
        }
        assert!(
            hit_ally,
            "Chaos enemy AI should be able to hit enemy ally slot 6"
        );
    }

    #[test]
    #[ignore = "requires PAL3_OFFENSIVE_AI_ORACLE and original assets"]
    fn native_offensive_ai_matches_spell_targets_and_rng() {
        use common::store_ext::StoreExt2;
        use serde::Deserialize;
        #[derive(Deserialize)]
        struct Actor {
            hp: i32,
            max_hp: i32,
            enabled: bool,
            at_rest: bool,
        }
        #[derive(Deserialize)]
        struct ResultState {
            proposal: Option<[i32; 4]>,
            returned: u8,
            seed: u32,
            draws: u32,
        }
        #[derive(Deserialize)]
        struct Case {
            role_id: u32,
            mp: i32,
            actors: [Option<Actor>; ACTOR_SLOTS],
            source: usize,
            seed: u32,
            result: ResultState,
            #[serde(default)]
            poisons: Vec<(usize, usize)>,
            #[serde(default)]
            elements: Vec<(usize, [u32; 5])>,
        }
        #[derive(Deserialize)]
        struct Oracle {
            cases: Vec<Case>,
        }
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let data = StatsData::load(
            &vfs.read_to_end("/basedata/basedata/cbdata/PAL3_Softstar.gdb")
                .unwrap(),
            &vfs.read_to_end_from_gbk("/basedata/basedata/datascript/combat.ini")
                .unwrap(),
        )
        .unwrap();
        let oracle: Oracle = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_OFFENSIVE_AI_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        assert!(!oracle.cases.is_empty());
        for (index, case) in oracle.cases.iter().enumerate() {
            let mut actors = std::array::from_fn(|slot| {
                case.actors[slot].as_ref().map(|input| {
                    let mut result = actor();
                    result.vitals.current.hp = input.hp;
                    result.vitals.maximum.hp = input.max_hp;
                    result.vitals.enabled = input.enabled;
                    result
                })
            });
            actors[case.source].as_mut().unwrap().vitals.current.mp = case.mp;
            for &(slot, elements) in &case.elements {
                actors[slot].as_mut().unwrap().element_table = elements;
            }
            for &(slot, poison) in &case.poisons {
                actors[slot]
                    .as_mut()
                    .unwrap()
                    .poison
                    .set(poison - 1, true, false, false);
            }
            let rest =
                std::array::from_fn(|slot| case.actors[slot].as_ref().is_none_or(|a| a.at_rest));
            let profile = EnemyAiProfile::from_role(data.combat_role(case.role_id).unwrap());
            let mut rng = CombatRng::new(case.seed);
            let choice =
                choose_offensive_action(&actors, case.source, &profile, &mut rng, rest, &data)
                    .unwrap();
            let proposal = choice.map(|action| match action {
                EnemyAction::Physical { target } => [0x103, 0, case.source as i32, target as i32],
                EnemyAction::Spell { spell_id, target } => [
                    0x105,
                    spell_id as i32,
                    case.source as i32,
                    target.map_or(-1, |t| t as i32),
                ],
            });
            assert_eq!(proposal, case.result.proposal, "native caster {index}");
            assert_eq!(
                (choice.is_some() as u8, rng.state(), rng.draws()),
                (case.result.returned, case.result.seed, case.result.draws),
                "native caster RNG {index}"
            );
        }
        eprintln!(
            "Compared {} native offensive-caster decisions",
            oracle.cases.len()
        );
    }
}
