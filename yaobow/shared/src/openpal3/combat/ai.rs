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
    choose_action(actors, source, profile, rng, at_rest, None, (0, 0), 0).map(|choice| {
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
    choose_action(actors, source, profile, rng, at_rest, Some(data), (0, 0), 0)
}

/// Native PAL3A enemy decision tree with active BattleFieldAttr `(element, owner)`:
/// - `IsForbidWithBFA` (`0x4eb5f5`) filters single-element spells matching an ally-owned field.
/// - `CastBFAMagic` (`0x4cb220..0x4cb27d` -> `0x4cd85c`) casts `0x108..=0x10c` when no field is active.
/// - `CastBFAAttackMagic` (`0x4cb27f..0x4cb2c1` -> `0x4cd8fb`) prefers field-boosted attack spells.
pub fn choose_offensive_action_with_five_lineup(
    actors: &[Option<PhysicalActor>; ACTOR_SLOTS],
    source: usize,
    profile: &EnemyAiProfile,
    rng: &mut CombatRng,
    at_rest: [bool; ACTOR_SLOTS],
    data: &StatsData,
    five_lineup: (u8, u8),
) -> Result<Option<EnemyAction>, AiError> {
    choose_action(
        actors,
        source,
        profile,
        rng,
        at_rest,
        Some(data),
        five_lineup,
        0,
    )
}

/// Native enemy decision tree with both active BattleFieldAttr `(element, owner)` and
/// `ground_element` (`1..=5`) for `CanAttackBackRole` (`PAL3 0x4f0220` / `PAL3A 0x4e1a03`).
pub fn choose_offensive_action_with_arena(
    actors: &[Option<PhysicalActor>; ACTOR_SLOTS],
    source: usize,
    profile: &EnemyAiProfile,
    rng: &mut CombatRng,
    at_rest: [bool; ACTOR_SLOTS],
    data: &StatsData,
    five_lineup: (u8, u8),
    ground_element: u8,
) -> Result<Option<EnemyAction>, AiError> {
    choose_action(
        actors,
        source,
        profile,
        rng,
        at_rest,
        Some(data),
        five_lineup,
        ground_element,
    )
}

/// Convenience wrapper for tests checking `IsForbidWithBFA` filtering with an ally-owned field.
#[cfg(test)]
pub fn choose_offensive_action_with_forbidden_element(
    actors: &[Option<PhysicalActor>; ACTOR_SLOTS],
    source: usize,
    profile: &EnemyAiProfile,
    rng: &mut CombatRng,
    at_rest: [bool; ACTOR_SLOTS],
    data: &StatsData,
    forbidden_element: Option<u8>,
) -> Result<Option<EnemyAction>, AiError> {
    let five_lineup = forbidden_element.map_or((0, 0), |elem| (elem, 1));
    choose_action(
        actors,
        source,
        profile,
        rng,
        at_rest,
        Some(data),
        five_lineup,
        0,
    )
}

fn spell_matches_element(spell: &fileformats::pal3::gdb::MagicDefinition, element: u8) -> bool {
    let elem_count = spell.elements.iter().filter(|&&e| e).count();
    elem_count == 1
        && spell
            .elements
            .iter()
            .position(|&e| e)
            .is_some_and(|idx| idx as u8 + 1 == element)
}

fn spell_forbidden_by_field(
    spell: &fileformats::pal3::gdb::MagicDefinition,
    forbidden_element: Option<u8>,
) -> bool {
    forbidden_element.is_some_and(|forbidden| spell_matches_element(spell, forbidden))
}

/// Native PAL3A `0x43268c` (`RandPercent(pct)`):
/// computes `round(pct * 10.24f)` (`fistp`) and tests `(rng.next_u15() % 1024) < threshold`.
fn rand_percent_1024(rng: &mut CombatRng, pct: i32) -> bool {
    if pct <= 0 {
        return false;
    }
    if pct >= 100 {
        return true;
    }
    let threshold = (pct as f32 * 10.24f32).round() as u32;
    (rng.next_u15() % 1024) < threshold
}

/// Native PAL3A `CCBRoleState::HasBFAMagic` (`0x4eb528`) / `GetBestBFAMagic` (`0x4eb68a`):
/// returns the first affordable BFA spell (`0x108..=0x10c`) carried by the enemy role.
fn select_bfa_spell(profile: &EnemyAiProfile, data: &StatsData, mp: i32) -> Option<u32> {
    profile.spells.iter().copied().find(|&id| {
        (0x108..=0x10c).contains(&id) && data.magic(id).is_some_and(|s| s.mp_cost <= mp)
    })
}

/// Native PAL3A `CCBRoleState::GetBestBFAAttackMagic` (`0x4eb77f`):
/// picks an offensive spell matching the active Five-Spirit Arena Element (and not forbidden).
fn select_bfa_attack_spell(
    profile: &EnemyAiProfile,
    data: &StatsData,
    mp: i32,
    field_element: u8,
    forbidden_element: Option<u8>,
) -> Option<(u32, bool)> {
    for &id in profile.spells.iter().filter(|&&id| id != 0) {
        let spell = data.magic(id)?;
        if spell.kind != 2
            || !matches!(spell.target_mode, 3 | 4)
            || spell.mp_cost > mp
            || !spell_matches_element(spell, field_element)
            || spell_forbidden_by_field(spell, forbidden_element)
        {
            continue;
        }
        return Some((id, spell.target_mode == 4));
    }
    None
}

fn choose_action(
    actors: &[Option<PhysicalActor>; ACTOR_SLOTS],
    source: usize,
    profile: &EnemyAiProfile,
    rng: &mut CombatRng,
    at_rest: [bool; ACTOR_SLOTS],
    data: Option<&StatsData>,
    five_lineup: (u8, u8),
    ground_element: u8,
) -> Result<Option<EnemyAction>, AiError> {
    let actor = validate_enemy_ai_inputs(actors, source, profile, at_rest, data)?;
    if actor.skips_turn() {
        return Ok(None);
    }
    if actor.chaos {
        return Ok(choose_chaos_physical_action(actors, source, rng, at_rest));
    }
    let source_hp = actor.vitals.current.hp;
    let source_max = actor.vitals.maximum.hp;
    if let Some(action) = try_boss_739_opening(actors, profile, source_hp, source_max, data)? {
        return Ok(Some(action));
    }
    let healthy = source_hp >= source_max / 2;
    let critical = !healthy && source_hp < source_max / 4;
    let (enemy_needs_area_heal, average_enemy_hp) = side_hp_summary(&actors[5..]);
    let (party_needs_area_action, average_hp) = side_hp_summary(&actors[..5]);
    let magic_sealed = actor.magic_sealed;
    let source_mp = actor.vitals.current.mp;
    let (five_lineup_element, five_lineup_owner) = five_lineup;
    let forbidden_element =
        (five_lineup_owner == 1 && five_lineup_element != 0).then_some(five_lineup_element);
    let is_pal3a = data.is_some_and(|d| d.game() == crate::GameType::PAL3A);
    let is_boss = actor.is_boss;
    let select_offense = |area: bool, hp: i32| {
        if magic_sealed {
            return None;
        }
        data.and_then(|data| {
            select_offensive_spell(profile, data, source_mp, area, hp, forbidden_element)
        })
    };
    let select_heal = |area: bool, delta: i32, max_hp: i32| {
        if magic_sealed {
            return None;
        }
        data.and_then(|data| {
            select_heal_spell(
                profile,
                data,
                source_mp,
                area,
                delta,
                max_hp,
                forbidden_element,
            )
        })
    };
    let select_cure = |area: bool, state_id: usize, max_hp: i32| {
        if magic_sealed {
            return None;
        }
        data.and_then(|data| {
            select_cure_spell(
                profile,
                data,
                source_mp,
                area,
                state_id,
                max_hp,
                forbidden_element,
            )
        })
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
        // Native `0x4d97f9` + `CanAttackBackRole` (`PAL3 0x4f0220` / `PAL3A 0x4e1a03`):
        // Hermit (state 23, `invulnerable`) and blocked back-formation tiles exclude a target
        // from physical attacks.
        let can_attack_target = at_rest[slot]
            && !target_actor.vitals.invulnerable
            && BattleState::can_attack_back_role_in_actors(actors, ground_element, source, slot);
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
            // Native PAL3A `0x4cb220..0x4cb2c7`:
            // - When no BFA is active and enemy carries a BFA spell (`0x108..=0x10c`), roll
            //   70% (boss) / 90% (normal) to cast `GetBestBFAMagic` (`0x4cd85c`).
            // - When BFA is active and enemy carries a BFA spell, roll 60% (boss) / 50% (normal)
            //   to cast a field-matching offensive spell (`GetBestBFAAttackMagic` `0x4cd8fb`).
            if is_pal3a && !magic_sealed {
                if let Some(data) = data {
                    if five_lineup_element == 0 {
                        if let Some(bfa_id) = select_bfa_spell(profile, data, source_mp) {
                            let pct = if is_boss { 70 } else { 90 };
                            if rand_percent_1024(rng, pct) {
                                return Ok(Some(EnemyAction::Spell {
                                    spell_id: bfa_id,
                                    target: None,
                                }));
                            }
                        }
                    } else if profile
                        .spells
                        .iter()
                        .any(|&id| (0x108..=0x10c).contains(&id))
                    {
                        let pct = if is_boss { 60 } else { 50 };
                        if rand_percent_1024(rng, pct)
                            && let Some((spell_id, is_area)) = select_bfa_attack_spell(
                                profile,
                                data,
                                source_mp,
                                five_lineup_element,
                                forbidden_element,
                            )
                        {
                            return Ok(Some(EnemyAction::Spell {
                                spell_id,
                                target: (!is_area).then_some(slot),
                            }));
                        }
                    }
                    // Native PAL3A `0x4cb2c7..0x4cb30e` (healthy 60%), `0x4cb913..0x4cb95a`
                    // (wounded 50%), `0x4cbf8c..0x4cbfce` (critical 40%):
                    // boss carrying `0x112` (`IsHaveCallupMagic`, `0x4e5a34`) casts it via
                    // `CastSpecifyMagic` (`0x4cd774`) when `GetAliveRoleNum(enemy) == 1` (`0x4e5a51`).
                    if is_boss && profile.spells.contains(&0x112) {
                        let alive_enemies = actors[5..]
                            .iter()
                            .flatten()
                            .filter(|a| {
                                a.vitals.enabled && !a.vitals.removed && a.vitals.current.hp > 0
                            })
                            .count();
                        if alive_enemies == 1 {
                            let pct = if healthy {
                                60
                            } else if critical {
                                40
                            } else {
                                50
                            };
                            if rand_percent_1024(rng, pct)
                                && let Some(spell) = data.magic(0x112)
                                && spell.mp_cost <= source_mp
                                && !spell_forbidden_by_field(spell, forbidden_element)
                            {
                                let target = match spell.target_mode {
                                    1 => Some(source),
                                    3 => Some(slot),
                                    _ => None,
                                };
                                return Ok(Some(EnemyAction::Spell {
                                    spell_id: 0x112,
                                    target,
                                }));
                            }
                        }
                    }
                }
            }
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
                    let spell_id = remap_enemy_spell_4fb6b0(
                        spell_id,
                        data.map_or(crate::GameType::PAL3, StatsData::game),
                        rng,
                    );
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
                if let Some(spell_id) = data.and_then(|data| {
                    select_buff_spell(profile, data, source_mp, false, rng, forbidden_element)
                }) {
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

fn validate_enemy_ai_inputs<'a>(
    actors: &'a [Option<PhysicalActor>; ACTOR_SLOTS],
    source: usize,
    profile: &EnemyAiProfile,
    at_rest: [bool; ACTOR_SLOTS],
    data: Option<&StatsData>,
) -> Result<&'a PhysicalActor, AiError> {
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
    if !actor.skips_turn() {
        if let Some(data) = data {
            for &id in profile.spells.iter().filter(|&&id| id != 0) {
                let spell = data.magic(id).ok_or(AiError::UnknownSpell)?;
                if !matches!(spell.kind, 0..=3) || !matches!(spell.target_mode, 0..=4) {
                    return Err(AiError::UnsupportedSpellKind);
                }
                if is_enemy_ai_selectable_spell(spell, data.game()) && spell.prerequisite != -1 {
                    return Err(AiError::UnsupportedSpellPrerequisite);
                }
            }
        }
    }
    Ok(actor)
}

/// Native `0x4d8580`: Chaos (state 18) draws `rand() % 11` up to 512 times for
/// an enabled non-self actor across all 11 slots (friendly fire allowed).
fn choose_chaos_physical_action(
    actors: &[Option<PhysicalActor>; ACTOR_SLOTS],
    source: usize,
    rng: &mut CombatRng,
    at_rest: [bool; ACTOR_SLOTS],
) -> Option<EnemyAction> {
    for _ in 0..512 {
        let target = (rng.next_u15() as usize) % ACTOR_SLOTS;
        if target != source
            && actors[target]
                .as_ref()
                .is_some_and(|candidate| candidate.vitals.enabled && !candidate.vitals.invulnerable)
            && at_rest[target]
        {
            return Some(EnemyAction::Physical { target });
        }
    }
    None
}

/// Native `0x4d71e0 -> 0x4db160`: boss `739` (`0x2e3`) opens with spell `7709`
/// (`0x1e1d`, group target `-1` -> `None`) whenever `cur_hp == max_hp` (no RNG draw).
fn try_boss_739_opening(
    actors: &[Option<PhysicalActor>; ACTOR_SLOTS],
    profile: &EnemyAiProfile,
    source_hp: i32,
    source_max: i32,
    data: Option<&StatsData>,
) -> Result<Option<EnemyAction>, AiError> {
    if profile.role_id != 739 || source_hp != source_max {
        return Ok(None);
    }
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
    Ok(any_party.then_some(EnemyAction::Spell {
        spell_id: 7709,
        target: None,
    }))
}

/// Cache 0x4d94f0 counts present non-removed members with HP < max_hp / 2 (including dead)
/// and averages HP over enabled living members.
fn side_hp_summary(slice: &[Option<PhysicalActor>]) -> (bool, i32) {
    let needs_area = slice
        .iter()
        .flatten()
        .filter(|actor| {
            !actor.vitals.removed && actor.vitals.current.hp < actor.vitals.maximum.hp / 2
        })
        .count()
        >= 2;
    let mut sum = 0i32;
    let mut count = 0i32;
    for actor in slice.iter().flatten().filter(|actor| actor.vitals.enabled) {
        sum = sum.wrapping_add(actor.vitals.current.hp);
        count += 1;
    }
    let average_hp = if count == 0 { 0 } else { sum / count };
    (needs_area, average_hp)
}

/// Native enemy AI selectors (`0x4f4da0`, `0x4f5070`, `0x4f5330`, `0x4f6370` in PAL3;
/// `0x4e6b0b` in PAL3A) only consider ally buff/heal/cure (`kind 1|3, target_mode 1|2`)
/// and enemy-targeted offensive magic (`kind 2, target_mode 3|4`). Other valid GDB spell
/// categories carried on enemy roles (e.g. `kind 1, target_mode 3|4` debuffs, PAL3A
/// Wuling `kind 0, target_mode 0`, `kind 0` role skills `4106`/`4206`, PAL3A `230`
/// `kind 3, target_mode 3`) are skipped by native AI. PAL3 `7710` (唤妖术) is gated by
/// native `0x4f7618` to summon-only when alone with a free summon slot.
pub(super) fn is_enemy_ai_selectable_spell(
    spell: &fileformats::pal3::gdb::MagicDefinition,
    game: crate::GameType,
) -> bool {
    if (game == crate::GameType::PAL3 && spell.id == 7710)
        || (game == crate::GameType::PAL3A && spell.id == 0x112)
    {
        return false;
    }
    matches!((spell.kind, spell.target_mode), (1 | 3, 1 | 2) | (2, 3 | 4))
}

/// Native `0x4fb6b0` (PAL3, `7711` / `0x1e1f`) and `0x4eca39` (PAL3A, `7714` / `0x1e22`):
/// remaps placeholder enemy spell to one of the five single-target elemental spells.
pub(super) const ENEMY_7711_REMAPPED_SPELLS: [u32; 5] = [207, 215, 232, 224, 240];

pub(super) fn is_remapped_enemy_spell(spell_id: u32, game: crate::GameType) -> bool {
    matches!(
        (game, spell_id),
        (crate::GameType::PAL3, 7711) | (crate::GameType::PAL3A, 7714)
    )
}

fn remap_enemy_spell_4fb6b0(spell_id: u32, game: crate::GameType, rng: &mut CombatRng) -> u32 {
    if is_remapped_enemy_spell(spell_id, game) {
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
    forbidden_element: Option<u8>,
) -> Option<u32> {
    let mut best = None;
    let mut distance = i32::MAX;
    for &id in profile.spells.iter().filter(|&&id| id != 0) {
        let spell = data.magic(id).unwrap();
        if spell.kind != 2
            || spell.target_mode != if area { 4 } else { 3 }
            || spell.mp_cost > mp
            || spell_forbidden_by_field(spell, forbidden_element)
        {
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
    forbidden_element: Option<u8>,
) -> Option<u32> {
    let mut best = None;
    let mut distance = i32::MAX;
    for &id in profile.spells.iter().filter(|&&id| id != 0) {
        let spell = data.magic(id).unwrap();
        if spell.kind != 3
            || spell.target_mode != if area { 2 } else { 1 }
            || spell.mp_cost > mp
            || spell_forbidden_by_field(spell, forbidden_element)
        {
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
    forbidden_element: Option<u8>,
) -> Option<u32> {
    let mut candidates = [0u32; 4];
    let mut count = 0usize;
    for &id in profile.spells.iter().filter(|&&id| id != 0) {
        let spell = data.magic(id).unwrap();
        if is_enemy_ai_selectable_spell(spell, data.game())
            && spell.kind == 1
            && spell.target_mode == if area { 2 } else { 1 }
            && spell.mp_cost <= mp
            && !spell_forbidden_by_field(spell, forbidden_element)
        {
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
    forbidden_element: Option<u8>,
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
            || spell_forbidden_by_field(spell, forbidden_element)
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
    // Native PAL3A `0x4d0080..0x4d01c7` & `0x50724c..0x507301`:
    // - Transformed slot 0 (Wolf) forbids Skill, Magic, and Item (only Attack/Defend legal).
    // - Transformed slot 2 (Peach-Beast) forbids Attack, Skill, and Item (only Magic/Defend
    //   legal; Magic remains enabled under magic seal per `0x4d0148`).
    if battle.game() == crate::GameType::PAL3A && actor.transformed {
        if source == 0 {
            strategy.skill = false;
            strategy.magic = false;
            strategy.item = false;
            strategy.negative = false;
        } else if source == 2 {
            strategy.attack = false;
            strategy.skill = false;
            strategy.item = false;
            strategy.magic = actor.ai.magic;
        }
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

    // 1. Defensive / support branch (`0x4d8760`, active when `ai.negative` is set).
    if strategy.negative
        && let Some(data) = data
        && let Some(choice) =
            choose_player_defensive_action(battle, source, strategy, inventory, data)
    {
        return Some(choice);
    }

    // 2. Offensive AoE branch (`0x4d8af0` pre-loop: magic -> skill -> item).
    if living_enemies.len() >= 2
        && let Some(data) = data
    {
        let enemy_targets = SpellTargets::Group(std::array::from_fn(|slot| {
            slot >= 5
                && battle
                    .actor(slot)
                    .is_some_and(|a| !a.vitals.removed && a.vitals.current.hp > 0)
        }));
        let avg_hp = living_enemies
            .iter()
            .filter_map(|&slot| battle.actor(slot).map(|a| a.vitals.current.hp))
            .sum::<i32>()
            / living_enemies.len() as i32;
        if let Some(choice) = choose_player_offense_action(
            battle,
            source,
            strategy,
            enemy_targets,
            avg_hp,
            inventory,
            data,
        ) {
            return Some(choice);
        }
    }

    // 3. Single-target offensive branch (`0x4d8af0` loop: attack -> magic -> skill -> item).
    let selectable = std::array::from_fn(|slot| {
        slot >= 5
            && battle.validate_physical(source, slot).is_ok()
            && battle.can_attack_back_role(source, slot)
    });
    let target = target_selection::attack_default(battle, selectable).unwrap_or(living_enemies[0]);
    let target_hp = battle.actor(target).map_or(0, |a| a.vitals.current.hp);

    if strategy.attack
        && battle.validate_physical(source, target).is_ok()
        && battle.can_attack_back_role(source, target)
    {
        return Some(PlayerAiAction::Attack { target });
    }
    if let Some(data) = data
        && let Some(choice) = choose_player_offense_action(
            battle,
            source,
            strategy,
            SpellTargets::Single(target),
            target_hp,
            inventory,
            data,
        )
    {
        return Some(choice);
    }

    Some(PlayerAiAction::Defend)
}

fn choose_player_defensive_action(
    battle: &BattleState,
    source: usize,
    strategy: super::battle::PlayerAiStrategy,
    inventory: Option<&InventoryState>,
    data: &StatsData,
) -> Option<PlayerAiAction> {
    // Native `0x4f5adc`/`0x4f5def`/`0x4f60da` give `CanRevive` (`conditions[24] == 2`)
    // a +100000 priority bonus whenever a party ally is dead (`!enabled || hp <= 0`).
    let dead_ally = (0..5).find(|&slot| {
        battle
            .actor(slot)
            .is_some_and(|a| !a.vitals.removed && (!a.vitals.enabled || a.vitals.current.hp <= 0))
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
            && let Some(choice) =
                pick_player_revive_spell(battle, source, ally, revive_party_targets, magic, data)
        {
            return Some(choice);
        }
        if strategy.item
            && let Some(inventory) = inventory
            && let Some(choice) =
                pick_player_revive_item(battle, source, ally, revive_party_targets, inventory, data)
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
        let party_targets = SpellTargets::Group(std::array::from_fn(|slot| {
            slot < 5
                && battle
                    .actor(slot)
                    .is_some_and(|a| !a.vitals.removed && a.vitals.current.hp > 0)
        }));
        if strategy.skill
            && let Some(magic) = battle.party_magic()
            && let Some(choice) =
                pick_player_heal_skill(battle, source, ally, party_targets, magic, inventory, data)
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
    None
}

fn choose_player_offense_action(
    battle: &BattleState,
    source: usize,
    strategy: super::battle::PlayerAiStrategy,
    targets: SpellTargets,
    ref_hp: i32,
    inventory: Option<&InventoryState>,
    data: &StatsData,
) -> Option<PlayerAiAction> {
    if strategy.magic
        && let Some(magic) = battle.party_magic()
        && let Some(choice) =
            pick_player_offense_spell(battle, source, targets, ref_hp, magic, data)
    {
        return Some(choice);
    }
    if strategy.skill
        && let Some(magic) = battle.party_magic()
        && let Some(choice) =
            pick_player_offense_skill(battle, source, targets, magic, inventory, data)
    {
        return Some(choice);
    }
    if strategy.item
        && let Some(inventory) = inventory
        && let Some(choice) = pick_player_offense_item(battle, source, targets, inventory, data)
    {
        return Some(choice);
    }
    None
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
            if !matches!(def.kind, 1 | 3) || def.conditions[24] != 2 {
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
        let is_money_heal = match battle.game() {
            crate::GameType::PAL3A => def.id == 0x100a,
            _ => def.id == 0x1006,
        };
        let is_heal = is_money_heal || def.resource_amounts[0] > 0;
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
            if !matches!(def.kind, 1 | 3) || def.resource_amounts[0] <= 0 {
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
#[path = "ai_tests.rs"]
mod tests;
