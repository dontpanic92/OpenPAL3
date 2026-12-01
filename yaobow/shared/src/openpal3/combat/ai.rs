use crate::openpal3::loaders::stats::StatsData;
use fileformats::pal3::gdb::RoleDefinition;

use super::{CombatRng, battle::PhysicalActor, timeline::ACTOR_SLOTS};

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
    /// None targets all opponents. Selection does not spend resources or cast.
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
    if profile.role_id == 739 {
        return Err(AiError::UnsupportedBoss);
    }
    if data.is_none() && profile.spells.iter().any(|&id| id != 0) {
        return Err(AiError::UnsupportedCasting);
    }
    if profile.uses_items {
        return Err(AiError::UnsupportedItems);
    }
    if (901..=929).contains(&actor.normal_attack) && !(922..=925).contains(&actor.normal_attack) {
        return Err(AiError::UnsupportedOnHitEffect);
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
        if actor.vitals.removed
            || actor.vitals.invulnerable
            || actor.physical_barrier
            || actor.reflect
            || actor.cannot_evade
            || actor.double_damage
            || (data.is_none() && actor.element_table.iter().any(|&value| value != 0))
            || (data.is_none() && actor.poison.active.contains(&true))
        {
            return Err(AiError::UnsupportedStatusOrFormation);
        }
    }
    if let Some(data) = data {
        for &id in profile.spells.iter().filter(|&&id| id != 0) {
            let spell = data.magic(id).ok_or(AiError::UnknownSpell)?;
            if spell.kind != 2 || !matches!(spell.target_mode, 3 | 4) || id == 7711 {
                return Err(AiError::UnsupportedSpellKind);
            }
            if spell.prerequisite != -1 {
                return Err(AiError::UnsupportedSpellPrerequisite);
            }
        }
    }
    let source_hp = actor.vitals.current.hp;
    let source_max = actor.vitals.maximum.hp;
    let healthy = source_hp >= source_max / 2;
    let critical = !healthy && source_hp < source_max / 4;
    // Cache 0x4d94f0 counts present party members in bands 3..5, including
    // disabled dead actors. Two or more enable an area-action attempt.
    let party_needs_area_action = actors[..5]
        .iter()
        .flatten()
        .filter(|actor| actor.vitals.current.hp < actor.vitals.maximum.hp / 2)
        .count()
        >= 2;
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
    let select = |area: bool, hp: i32| {
        data.and_then(|data| {
            select_offensive_spell(profile, data, actor.vitals.current.mp, area, hp)
        })
    };
    // The original samples each slot in order, including absent slots, rather
    // than choosing uniformly among living party members.
    let mut start = ACTOR_SLOTS;
    for (slot, actor) in actors.iter().enumerate() {
        if rng.next_u15() % 3 == 1 && actor.is_some() {
            start = slot;
            break;
        }
    }
    if start == 10 {
        start = 0;
    }
    for (slot, actor) in actors.iter().enumerate().skip(start) {
        let Some(actor) = actor else { continue };
        if !actor.vitals.enabled {
            continue;
        }
        // The critical tree tries an ordinary hit before any spell attempt.
        if critical && slot < 5 && at_rest[slot] {
            return Ok(Some(EnemyAction::Physical { target: slot }));
        }
        if party_needs_area_action {
            // The cached area attempt draws even if no eligible spell exists.
            let roll = rng.next_u15() % 1024;
            if roll < if healthy { 379 } else { 256 } && average_hp != 0 {
                if let Some(spell_id) = select(true, average_hp) {
                    return Ok(Some(EnemyAction::Spell {
                        spell_id,
                        target: None,
                    }));
                }
            }
        }
        if slot < 5 {
            // A 15%/10% casting attempt prefers area, then single-target,
            // before physical fallback. Unavailable casting still draws.
            let roll = rng.next_u15() % 1024;
            if roll < if healthy { 154 } else { 102 } {
                if average_hp != 0 {
                    if let Some(spell_id) = select(true, average_hp) {
                        return Ok(Some(EnemyAction::Spell {
                            spell_id,
                            target: None,
                        }));
                    }
                }
                if let Some(spell_id) = select(false, actor.vitals.current.hp) {
                    return Ok(Some(EnemyAction::Spell {
                        spell_id,
                        target: Some(slot),
                    }));
                }
            }
            if at_rest[slot] {
                return Ok(Some(EnemyAction::Physical { target: slot }));
            }
        }
        // Only the healthy tree has these nested enemy-side 30% attempts.
        if slot >= 5 && healthy && rng.next_u15() % 1024 < 307 {
            rng.next_u15();
        }
    }
    Ok(None)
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
        if spell.target_mode != if area { 4 } else { 3 } || spell.mp_cost > mp {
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
            id: 206,
            kind: 1,
            target_mode: 1,
            prerequisite: -1,
            ..Default::default()
        }]);
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(actor());
        actors[5] = Some(actor());
        let mut profile = profile();
        profile.spells[0] = 206;
        let mut rng = CombatRng::new(6);
        let before = rng;
        assert_eq!(
            choose_offensive_action(&actors, 5, &profile, &mut rng, [true; ACTOR_SLOTS], &data),
            Err(AiError::UnsupportedSpellKind)
        );
        assert_eq!(rng, before);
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
