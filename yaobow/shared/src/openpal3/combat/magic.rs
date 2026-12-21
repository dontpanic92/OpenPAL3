use super::{CombatRng, native_integer, timeline::ACTOR_SLOTS};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpellTargets {
    Single(usize),
    Group([bool; ACTOR_SLOTS]),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpellError {
    InvalidActor,
    InvalidTarget,
    UnknownSpell,
    UnknownRole,
    NotOwned,
    InsufficientMp,
    UnsupportedKind,
    UnsupportedResources,
    UnsupportedConditions,
    UnsupportedPrerequisite,
    UnsupportedEquipment,
    UnsupportedBoss,
    ForbiddenByField,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpellTargetReport {
    pub target: usize,
    pub missed: bool,
    pub hp_change: i32,
    pub poison_changed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpellReport {
    pub targets: Vec<SpellTargetReport>,
    pub qi_change: i32,
    pub mp_change: i32,
    pub flee_requested: bool,
    pub formations_shuffled: bool,
    pub(super) pal3a_self_destruct: bool,
}

/// Native 0x4f98b0 case 2, enemy caster branch. Enemy damage uses 0.1+0.05*Lv,
/// FTOL truncation before variance, then restores the base effect's sign.
/// The original enemy branch does not initialize its formation-element locals.
pub fn enemy_spell_delta(level: i32, amount: i16, rng: &mut CombatRng) -> i32 {
    level_spell_delta(level, amount, 0.1, rng)
}

/// Native 0x4f98b0 case 2, party caster branch. Formation modifies the signed
/// result after variance; the record's first and last elements are considered.
pub fn player_spell_delta(
    level: i32,
    amount: i16,
    elements: [bool; 5],
    formation: i32,
    rng: &mut CombatRng,
) -> i32 {
    let mut delta = level_spell_delta(level, amount, 1.0, rng);
    let mut elements = elements
        .into_iter()
        .enumerate()
        .filter_map(|(index, enabled)| enabled.then_some(index));
    let selected = [elements.next(), elements.next_back()];
    if selected
        .iter()
        .flatten()
        .any(|&index| formation == index as i32 + 1)
    {
        delta = delta.wrapping_add(delta / 2);
    }
    let counters = [5, 1, 4, 2, 3];
    for index in selected.into_iter().flatten() {
        if counters[index] == formation {
            delta = delta.wrapping_sub(delta / 2);
        }
    }
    delta
}

fn level_spell_delta(level: i32, amount: i16, base: f32, rng: &mut CombatRng) -> i32 {
    let value = f64::from(amount) * (f64::from(base) + f64::from(level) * f64::from(0.05f32));
    let truncated =
        if value.is_finite() && (-9223372036854775808.0..9223372036854775808.0).contains(&value) {
            value.trunc() as i64 as i32
        } else {
            0
        };
    let mut magnitude = truncated.wrapping_abs();
    let spread = native_integer((f64::from(magnitude) * f64::from(0.1f32)) as f32).unsigned_abs();
    if spread != 0 {
        let offset = (rng.next_u15() % spread) as i32;
        magnitude = if rng.next_u15() % 1024 >= 512 {
            magnitude.wrapping_add(offset)
        } else {
            magnitude.wrapping_sub(offset)
        };
    }
    if amount <= 0 {
        magnitude.wrapping_neg()
    } else {
        magnitude
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::{
        combat::{
            ai::EnemyAiProfile,
            battle::{BattleState, PhysicalActor},
            timeline::Opening,
        },
        loaders::stats::{StatsData, test_data_with_magic},
        states::{
            magic::MagicState,
            stats::{Attributes, Resources},
        },
    };
    use fileformats::pal3::gdb::MagicDefinition;

    fn actor(level: i32) -> PhysicalActor {
        PhysicalActor::new(
            level,
            Attributes {
                hp: 10000,
                qi: 100,
                mp: 100,
                speed: 3,
                ..Default::default()
            },
            Resources {
                hp: 10000,
                qi: 100,
                mp: 100,
            },
        )
    }

    fn definition(id: u32, mode: u8) -> MagicDefinition {
        let mut spell = MagicDefinition {
            id,
            kind: 2,
            target_mode: mode,
            mp_cost: 20,
            prerequisite: -1,
            base_effect: -25,
            ..Default::default()
        };
        spell.resource_amounts[0] = -25;
        spell
    }

    fn party_definition(id: u32, mode: u8) -> MagicDefinition {
        let mut spell = definition(id, mode);
        spell.usable_by = [true; 5];
        spell.elements[2] = true;
        spell.proficiency_uses = [15, 30, 45];
        spell
    }

    fn player_battle(magic: MagicState) -> BattleState {
        let mut actors = std::array::from_fn(|_| None);
        for slot in [0, 5, 10] {
            actors[slot] = Some(actor(20));
        }
        BattleState::new(actors, Opening::PartyReady, 6, 200).with_party_magic(magic)
    }

    #[test]
    fn owned_group_spell_pays_once_and_credits_once_without_promoting_rank() {
        let mut spell = party_definition(331, 4);
        spell.elements = [false, true, false, true, false];
        spell.resource_amounts[0] = -150;
        spell.qi_cost = 7;
        let data = test_data_with_magic(&[spell]);
        let mut magic = MagicState::default();
        assert!(magic.learn(0, 331, &data));
        let before = magic.clone();
        let mut battle = player_battle(magic);
        // Use the entry formation rather than a target's formation or equipment flags.
        let mut actors = std::array::from_fn(|slot| battle.actor(slot).cloned());
        actors[0].as_mut().unwrap().formation = 2;
        battle = BattleState::new(actors, Opening::PartyReady, 6, 200)
            .with_party_magic(battle.party_magic().unwrap().clone());
        let mut mask = [false; ACTOR_SLOTS];
        mask[5] = true;
        mask[10] = true;
        let report = battle
            .resolve_player_spell(
                0,
                331,
                SpellTargets::Group(mask),
                [true; ACTOR_SLOTS],
                &data,
            )
            .unwrap();
        assert_eq!(
            report
                .targets
                .iter()
                .map(|target| target.hp_change)
                .collect::<Vec<_>>(),
            [-246, -203]
        );
        assert_eq!((report.qi_change, report.mp_change), (-7, -20));
        assert_eq!(
            (battle.rng().state(), battle.rng().draws()),
            (1031865002, 4)
        );
        let progress = battle.party_magic().unwrap().progress(0, 331).unwrap();
        assert_eq!((progress.level, progress.uses), (0, 1));
        assert_eq!(before.progress(0, 331).unwrap().uses, 0);
    }

    #[test]
    fn all_blocked_group_spells_still_pay_and_saturate_one_use_per_dispatch() {
        let data = test_data_with_magic(&[party_definition(301, 4)]);
        let mut value = serde_json::to_value(MagicState::default()).unwrap();
        value["learned"][0]["301"]["uses"] = serde_json::json!(254);
        let magic = serde_json::from_value(value).unwrap();
        let mut battle = player_battle(magic);
        let mut actors = std::array::from_fn(|slot| battle.actor(slot).cloned());
        actors[5].as_mut().unwrap().magic_barrier = true;
        battle = BattleState::new(actors, Opening::PartyReady, 6, 200)
            .with_party_magic(battle.party_magic().unwrap().clone());
        let mut mask = [false; ACTOR_SLOTS];
        mask[5] = true;
        mask[10] = true;
        let mut rest = [true; ACTOR_SLOTS];
        rest[10] = false;
        let before = *battle.rng();
        for _ in 0..2 {
            let report = battle
                .resolve_player_spell(0, 301, SpellTargets::Group(mask), rest, &data)
                .unwrap();
            assert_eq!(report.mp_change, -20);
            assert!(report.targets.iter().all(|target| target.hp_change == 0));
            assert!(!report.targets[0].missed);
            assert!(report.targets[1].missed);
            let progress = battle.party_magic().unwrap().progress(0, 301).unwrap();
            assert_eq!((progress.level, progress.uses), (0, 255));
            assert_eq!(*battle.rng(), before);
        }
        assert_eq!(battle.actor(0).unwrap().vitals.current.mp, 60);
    }

    #[test]
    fn rejected_party_spells_leave_resources_rng_and_ownership_unchanged() {
        for (case, expected) in [
            (0, SpellError::NotOwned),
            (1, SpellError::InvalidTarget),
            (2, SpellError::InsufficientMp),
            (3, SpellError::UnsupportedConditions),
            (4, SpellError::UnsupportedResources),
            (5, SpellError::UnsupportedPrerequisite),
            (6, SpellError::UnsupportedEquipment),
            (7, SpellError::UnsupportedKind),
            (9, SpellError::InvalidActor),
        ] {
            let mut spell = party_definition(301, 4);
            let mut actors = std::array::from_fn(|_| None);
            actors[0] = Some(actor(20));
            actors[5] = Some(actor(20));
            let mut mask = [false; ACTOR_SLOTS];
            mask[5] = true;
            let mut magic = MagicState::default();
            match case {
                0 => {
                    magic = serde_json::from_value(serde_json::json!({
                        "learned": [{}, {}, {}, {}, {}]
                    }))
                    .unwrap()
                }
                1 => mask[0] = true,
                2 => actors[0].as_mut().unwrap().vitals.current.mp = 19,
                3 => spell.conditions[0] = 1,
                4 => spell.resource_amounts[1] = -1,
                5 => spell.prerequisite = 301,
                6 => actors[5].as_mut().unwrap().unsupported_equipment = true,
                7 => spell.kind = 3,
                8 => actors[5].as_mut().unwrap().role_id = Some(738),
                9 => actors[0].as_mut().unwrap().vitals.enabled = false,
                _ => unreachable!(),
            }
            let data = test_data_with_magic(&[spell]);
            let before = [
                actors[0].as_ref().unwrap().vitals.current,
                actors[5].as_ref().unwrap().vitals.current,
            ];
            let mut battle = BattleState::new(actors, Opening::PartyReady, 6, 200)
                .with_party_magic(magic.clone());
            let rng = *battle.rng();
            assert_eq!(
                battle.resolve_player_spell(
                    0,
                    301,
                    SpellTargets::Group(mask),
                    [true; ACTOR_SLOTS],
                    &data,
                ),
                Err(expected),
                "rejected party spell {case}"
            );
            assert_eq!(*battle.rng(), rng);
            assert_eq!(battle.money(), 200);
            assert_eq!(battle.party_magic(), Some(&magic));
            assert_eq!(
                [
                    battle.actor(0).unwrap().vitals.current,
                    battle.actor(5).unwrap().vitals.current
                ],
                before
            );
        }
    }

    #[test]
    #[ignore = "requires original assets and PAL3_PLAYER_SPELL_ORACLE"]
    fn native_party_spell_actions_match_owned_effects_costs_rng_and_use_credit() {
        use common::store_ext::StoreExt2;
        use serde::Deserialize;

        #[derive(Deserialize)]
        struct ActorResult {
            slot: usize,
            hp: i32,
            qi: i32,
            mp: i32,
        }
        #[derive(Deserialize)]
        struct ResultState {
            actors: Vec<ActorResult>,
            seed: u32,
            draws: u32,
        }
        #[derive(Deserialize)]
        struct Case {
            spell_id: u32,
            source: usize,
            level: i32,
            seed: u32,
            variant: String,
            source_formation: i32,
            mode: u8,
            rank_before: u8,
            uses_before: u8,
            rank_after: u8,
            uses_after: u8,
            result: ResultState,
        }
        #[derive(Deserialize)]
        struct Oracle {
            cases: Vec<Case>,
            usage_cases: Vec<Case>,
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
            &std::fs::read(std::env::var("PAL3_PLAYER_SPELL_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        assert!(!oracle.cases.is_empty() && !oracle.usage_cases.is_empty());
        for (index, case) in oracle.cases.iter().chain(&oracle.usage_cases).enumerate() {
            let mut actors = std::array::from_fn(|_| None);
            for slot in [case.source, 5, 10] {
                actors[slot] = Some(actor(case.level));
            }
            actors[case.source].as_mut().unwrap().formation = case.source_formation;
            if case.variant == "invulnerable" {
                actors[5].as_mut().unwrap().vitals.invulnerable = true;
            } else if case.variant == "all_disabled" {
                for slot in [5, 10] {
                    let target = actors[slot].as_mut().unwrap();
                    target.vitals.current.hp = 0;
                    target.vitals.enabled = false;
                }
            }
            let mut magic = serde_json::to_value(MagicState::default()).unwrap();
            magic["learned"][case.source][case.spell_id.to_string()] = serde_json::json!({
                "level": case.rank_before, "uses": case.uses_before,
            });
            let mut battle = BattleState::new(actors, Opening::PartyReady, case.seed, 200)
                .with_party_magic(serde_json::from_value(magic).unwrap());
            let targets = if case.mode == 3 {
                SpellTargets::Single(5)
            } else {
                let mut mask = [false; ACTOR_SLOTS];
                mask[5] = true;
                mask[10] = true;
                SpellTargets::Group(mask)
            };
            let report = battle
                .resolve_player_spell(
                    case.source,
                    case.spell_id,
                    targets,
                    [true; ACTOR_SLOTS],
                    &data,
                )
                .unwrap_or_else(|error| panic!("party spell {index}: {error:?}"));
            for expected in &case.result.actors {
                assert_eq!(
                    battle.actor(expected.slot).unwrap().vitals.current,
                    Resources {
                        hp: expected.hp,
                        qi: expected.qi,
                        mp: expected.mp
                    },
                    "party spell {index}, actor {}",
                    expected.slot
                );
            }
            let caster = case
                .result
                .actors
                .iter()
                .find(|a| a.slot == case.source)
                .unwrap();
            assert_eq!(
                (report.qi_change, report.mp_change),
                (caster.qi - 100, caster.mp - 100)
            );
            let progress = battle
                .party_magic()
                .unwrap()
                .progress(case.source as i32, case.spell_id)
                .unwrap();
            assert_eq!(
                (progress.level, progress.uses),
                (case.rank_after, case.uses_after),
                "party spell credit {index}"
            );
            assert_eq!(
                (battle.rng().state(), battle.rng().draws()),
                (case.result.seed, case.result.draws),
                "party spell RNG {index}"
            );
        }
        eprintln!(
            "Compared {} complete owned party effects and {} rank/use controls",
            oracle.cases.len(),
            oracle.usage_cases.len()
        );
    }

    #[test]
    fn party_spell_level_scaling_differs_from_enemy_scaling() {
        let mut player_rng = CombatRng::new(6);
        let mut enemy_rng = player_rng;
        assert_eq!(
            player_spell_delta(20, -25, [false; 5], 0, &mut player_rng),
            -53
        );
        assert_eq!(enemy_spell_delta(20, -25, &mut enemy_rng), -28);
        assert_eq!(player_rng, enemy_rng);
        assert_eq!((player_rng.state(), player_rng.draws()), (437386928, 2));
    }

    #[test]
    fn party_formation_modifies_signed_odd_damage_after_variance() {
        for (formation, expected) in [-53, -53, -53, -79, -27, -53, -53].into_iter().enumerate() {
            let mut rng = CombatRng::new(6);
            assert_eq!(
                player_spell_delta(
                    20,
                    -25,
                    [false, false, true, false, false],
                    formation as i32,
                    &mut rng,
                ),
                expected
            );
            assert_eq!((rng.state(), rng.draws()), (437386928, 2));
        }
    }

    #[test]
    fn dual_element_formation_boost_precedes_counter_element_reduction() {
        let mut rng = CombatRng::new(6);
        let elements = [false, true, false, true, false];
        assert_eq!(player_spell_delta(20, -150, elements, 2, &mut rng), -246);
        assert_eq!(player_spell_delta(20, -150, elements, 2, &mut rng), -203);
        assert_eq!((rng.state(), rng.draws()), (1031865002, 4));
    }

    #[test]
    #[ignore = "requires PAL3_PLAYER_SPELL_ORACLE"]
    fn native_party_spell_actions_match_scalar_and_rng() {
        use serde::Deserialize;

        #[derive(Deserialize)]
        struct ActorResult {
            slot: usize,
            hp: i32,
        }
        #[derive(Deserialize)]
        struct ResultState {
            actors: Vec<ActorResult>,
            seed: u32,
            draws: u32,
        }
        #[derive(Deserialize)]
        struct Case {
            source: usize,
            level: i32,
            amount: i16,
            elements: [bool; 5],
            seed: u32,
            source_formation: i32,
            mode: u8,
            result: ResultState,
        }
        #[derive(Deserialize)]
        struct Oracle {
            cases: Vec<Case>,
        }
        let oracle: Oracle = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_PLAYER_SPELL_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        assert!(!oracle.cases.is_empty());
        for (index, case) in oracle.cases.iter().enumerate() {
            let mut rng = CombatRng::new(case.seed);
            for actor in &case.result.actors {
                if actor.slot == case.source {
                    continue;
                }
                let delta = if actor.slot == 5 || case.mode == 4 {
                    player_spell_delta(
                        case.level,
                        case.amount,
                        case.elements,
                        case.source_formation,
                        &mut rng,
                    )
                } else {
                    0
                };
                assert_eq!(
                    actor.hp,
                    (10000 + delta).clamp(0, 10000),
                    "native party spell {index}, target {}",
                    actor.slot
                );
            }
            assert_eq!(
                (rng.state(), rng.draws()),
                (case.result.seed, case.result.draws),
                "native party spell RNG {index}"
            );
        }
        eprintln!("Compared {} native party spell actions", oracle.cases.len());
    }

    #[test]
    fn moving_single_target_misses_but_spends_cost_once() {
        let data = test_data_with_magic(&[definition(208, 3)]);
        let profile = EnemyAiProfile {
            role_id: 7307,
            spells: [208, 0, 0, 0],
            uses_items: false,
        };
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(actor(20));
        actors[5] = Some(actor(20));
        let mut state = BattleState::new(actors, Opening::EnemiesReady, 6, 200);
        let before = *state.rng();
        let mut rest = [true; ACTOR_SLOTS];
        rest[0] = false;
        let report = state
            .resolve_enemy_spell(5, &profile, 208, SpellTargets::Single(0), rest, &data)
            .unwrap();
        assert!(report.targets[0].missed);
        assert_eq!(report.targets[0].hp_change, 0);
        assert_eq!(report.mp_change, -20);
        assert_eq!(*state.rng(), before);
        assert_eq!(state.actor(0).unwrap().vitals.current.hp, 10000);
    }

    #[test]
    fn moving_group_target_is_skipped_without_consuming_its_variance() {
        let data = test_data_with_magic(&[definition(210, 4)]);
        let profile = EnemyAiProfile {
            role_id: 701,
            spells: [210, 0, 0, 0],
            uses_items: false,
        };
        let mut actors = std::array::from_fn(|_| None);
        for slot in [0, 4, 5] {
            actors[slot] = Some(actor(20));
        }
        let mut state = BattleState::new(actors, Opening::EnemiesReady, 6, 200);
        let mut mask = [false; ACTOR_SLOTS];
        mask[0] = true;
        mask[4] = true;
        let mut rest = [true; ACTOR_SLOTS];
        rest[0] = false;
        let report = state
            .resolve_enemy_spell(5, &profile, 210, SpellTargets::Group(mask), rest, &data)
            .unwrap();
        assert!(report.targets[0].missed);
        assert!(!report.targets[1].missed);
        assert_eq!(state.actor(0).unwrap().vitals.current.hp, 10000);
        assert_eq!(state.actor(4).unwrap().vitals.current.hp, 9972);
        assert_eq!(report.mp_change, -20);
        assert_eq!((state.rng().state(), state.rng().draws()), (437386928, 2));
    }

    #[test]
    fn magic_barrier_blocks_damage_and_poison_without_avoiding_cast_cost() {
        let mut spell = definition(208, 3);
        spell.conditions[0] = 1;
        let data = test_data_with_magic(&[spell]);
        let profile = EnemyAiProfile {
            role_id: 701,
            spells: [208, 0, 0, 0],
            uses_items: false,
        };
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(actor(20));
        actors[0].as_mut().unwrap().magic_barrier = true;
        actors[5] = Some(actor(20));
        let mut state = BattleState::new(actors, Opening::EnemiesReady, 6, 200);
        let before = *state.rng();
        let report = state
            .resolve_enemy_spell(
                5,
                &profile,
                208,
                SpellTargets::Single(0),
                [true; ACTOR_SLOTS],
                &data,
            )
            .unwrap();
        assert!(!report.targets[0].missed);
        assert_eq!(report.targets[0].hp_change, 0);
        assert!(!report.targets[0].poison_changed);
        assert_eq!(state.actor(0).unwrap().vitals.current.hp, 10000);
        assert!(!state.actor(0).unwrap().poison.active.contains(&true));
        assert_eq!(report.mp_change, -20);
        assert_eq!(*state.rng(), before);
    }

    #[test]
    fn magic_interrupts_preparation_with_authored_readiness_loss() {
        for (eighths, ready) in [(0, 11500), (3, 7188), (8, 0)] {
            let mut spell = definition(208, 3);
            spell.interrupt_eighths = eighths;
            let data = test_data_with_magic(&[spell]);
            let profile = EnemyAiProfile {
                role_id: 701,
                spells: [208, 0, 0, 0],
                uses_items: false,
            };
            let mut actors = std::array::from_fn(|_| None);
            actors[0] = Some(actor(20));
            actors[5] = Some(actor(20));
            let mut state = BattleState::new(actors, Opening::EnemiesReady, 6, 200);
            state.timeline_mut().set_progress(0, 1000, 500, true);
            state
                .resolve_enemy_spell(
                    5,
                    &profile,
                    208,
                    SpellTargets::Single(0),
                    [true; ACTOR_SLOTS],
                    &data,
                )
                .unwrap();
            let meter = state.timeline().meter(0).unwrap();
            assert_eq!(
                (meter.ready, meter.action, meter.preparing),
                (ready, 0, false)
            );
        }
    }

    #[test]
    fn unsupported_status_and_insufficient_raw_mp_reject_atomically() {
        let mut poison = definition(207, 3);
        poison.resource_amounts[0] = 0;
        poison.conditions[24] = 1;
        let data = test_data_with_magic(&[poison, definition(208, 3)]);
        let profile = EnemyAiProfile {
            role_id: 706,
            spells: [207, 208, 0, 0],
            uses_items: false,
        };
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(actor(20));
        let mut caster = actor(20);
        caster.vitals.current.mp = 19;
        caster.vitals.mp_discount_percent = 100.0;
        actors[5] = Some(caster);
        let mut state = BattleState::new(actors, Opening::EnemiesReady, 6, 200);
        let before = *state.rng();
        assert_eq!(
            state.resolve_enemy_spell(
                5,
                &profile,
                207,
                SpellTargets::Single(0),
                [true; ACTOR_SLOTS],
                &data
            ),
            Err(SpellError::UnsupportedConditions)
        );
        assert_eq!(
            state.resolve_enemy_spell(
                5,
                &profile,
                208,
                SpellTargets::Single(0),
                [true; ACTOR_SLOTS],
                &data
            ),
            Err(SpellError::InsufficientMp)
        );
        assert_eq!(*state.rng(), before);
        assert_eq!(state.actor(5).unwrap().vitals.current.mp, 19);
        assert_eq!(state.actor(0).unwrap().vitals.current.hp, 10000);
    }

    #[test]
    fn poison_spell_has_no_immediate_damage_but_real_accepted_turn_damage() {
        let mut spell = definition(207, 3);
        spell.base_effect = 0;
        spell.resource_amounts[0] = 0;
        spell.conditions[0] = 1;
        let data = test_data_with_magic(&[spell]);
        let profile = EnemyAiProfile {
            role_id: 706,
            spells: [207, 215, 0, 0],
            uses_items: false,
        };
        let mut target = actor(20);
        target.vitals.maximum.hp = 100;
        target.vitals.current.hp = 100;
        let mut roles = std::array::from_fn(|_| None);
        roles[0] = Some(target);
        roles[5] = Some(actor(20));
        let mut battle = BattleState::new(roles, Opening::EnemiesReady, 6, 200);
        let report = battle
            .resolve_enemy_spell(
                5,
                &profile,
                207,
                SpellTargets::Single(0),
                [true; ACTOR_SLOTS],
                &data,
            )
            .unwrap();
        assert!(report.targets[0].poison_changed);
        assert_eq!(report.targets[0].hp_change, 0);
        assert_eq!(report.mp_change, -20);
        for _ in 0..3 {
            battle.process_poison_turn(0).unwrap();
        }
        assert_eq!(battle.actor(0).unwrap().vitals.current.hp, 100);
        battle.process_poison_turn(0).unwrap();
        assert_eq!(battle.actor(0).unwrap().vitals.current.hp, 25);
        battle.process_poison_turn(0).unwrap();
        assert_eq!(battle.actor(0).unwrap().vitals.current.hp, 0);
        assert!(!battle.actor(0).unwrap().poison.active.contains(&true));
    }

    #[test]
    #[ignore = "requires PAL3_POISON_ORACLE and original assets"]
    fn native_poison_spell_flags_timers_and_costs_match() {
        use common::store_ext::StoreExt2;
        use serde::Deserialize;
        #[derive(Deserialize)]
        struct Snapshot {
            active: [u8; 5],
            delay: [i16; 5],
            remaining: [i16; 5],
            earth_bits: u32,
            hp: i32,
            money: i32,
            defending: bool,
            ready: i32,
        }
        #[derive(Deserialize)]
        struct Case {
            spell_id: u32,
            previous: usize,
            invulnerable: bool,
            immune: bool,
            moving: bool,
            hp: i32,
            #[serde(default)]
            magic_barrier: bool,
            result: Snapshot,
            mp: i32,
            seed: u32,
            draws: u32,
        }
        #[derive(Deserialize)]
        struct Oracle {
            spells: Vec<Case>,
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
            &std::fs::read(std::env::var("PAL3_POISON_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        assert!(!oracle.spells.is_empty());
        for (index, case) in oracle.spells.iter().enumerate() {
            let mut target = actor(20);
            target.vitals.maximum.hp = 100;
            target.vitals.current.hp = case.hp;
            target.vitals.enabled = case.hp > 0;
            target.vitals.current.qi = 0;
            if case.previous > 0 {
                target.poison.set(case.previous - 1, true, false, false);
            }
            target.vitals.invulnerable = case.invulnerable;
            target.poison_immune = case.immune;
            target.magic_barrier = case.magic_barrier;
            let before = target.poison.clone();
            let mut roles = std::array::from_fn(|_| None);
            roles[0] = Some(target);
            roles[5] = Some(actor(20));
            let mut battle = BattleState::new(roles, Opening::EnemiesReady, 6, 200);
            let profile = EnemyAiProfile {
                role_id: 706,
                spells: [207, 215, 0, 0],
                uses_items: false,
            };
            let mut rest = [true; ACTOR_SLOTS];
            rest[0] = !case.moving;
            let report = battle
                .resolve_enemy_spell(
                    5,
                    &profile,
                    case.spell_id,
                    SpellTargets::Single(0),
                    rest,
                    &data,
                )
                .unwrap();
            let target = battle.actor(0).unwrap();
            assert_eq!(
                target.poison.active.map(u8::from),
                case.result.active,
                "spell flags {index}"
            );
            assert_eq!(
                target.poison.delay, case.result.delay,
                "spell delay {index}"
            );
            assert_eq!(
                target.poison.remaining, case.result.remaining,
                "spell duration {index}"
            );
            assert_eq!(target.poison.earth_damage.to_bits(), case.result.earth_bits);
            assert_eq!(
                (
                    target.vitals.current.hp,
                    battle.money(),
                    target.vitals.defending,
                    battle.timeline().meter(0).unwrap().ready
                ),
                (
                    case.result.hp,
                    case.result.money,
                    case.result.defending,
                    case.result.ready
                )
            );
            assert_eq!(report.targets[0].poison_changed, target.poison != before);
            assert_eq!(
                (
                    battle.actor(5).unwrap().vitals.current.mp,
                    battle.rng().state(),
                    battle.rng().draws()
                ),
                (case.mp, case.seed, case.draws),
                "spell cost/RNG {index}"
            );
        }
        eprintln!(
            "Compared {} complete native poison spell actions",
            oracle.spells.len()
        );
    }

    #[test]
    #[ignore = "requires PAL3_SPELL_EFFECT_ORACLE and original assets"]
    fn original_enemy_spell_effects_match_hp_costs_interruptions_and_rng() {
        use common::store_ext::StoreExt2;
        use serde::Deserialize;
        #[derive(Deserialize)]
        struct ActorResult {
            slot: usize,
            hp: i32,
            qi: i32,
            mp: i32,
            defending: bool,
            preparing: bool,
            ready: i32,
            action: i32,
        }
        #[derive(Deserialize)]
        struct ResultState {
            actors: Vec<ActorResult>,
            money: i32,
            seed: u32,
            draws: u32,
            returned: u8,
        }
        #[derive(Deserialize)]
        struct Case {
            spell_id: u32,
            source: usize,
            level: i32,
            seed: u32,
            variant: String,
            discount: f32,
            formation: i32,
            #[serde(default)]
            interrupt_eighths: Option<u8>,
            mode: u8,
            result: ResultState,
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
            &std::fs::read(std::env::var("PAL3_SPELL_EFFECT_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        assert!(!oracle.cases.is_empty());
        for (index, case) in oracle.cases.iter().enumerate() {
            let mut definition = data.magic(case.spell_id).unwrap().clone();
            if let Some(eighths) = case.interrupt_eighths {
                definition.interrupt_eighths = eighths;
            }
            let data = test_data_with_magic(&[definition]);
            let mut actors = std::array::from_fn(|_| None);
            for slot in [0, 4, case.source] {
                actors[slot] = Some(actor(case.level));
            }
            let target = actors[0].as_mut().unwrap();
            match case.variant.as_str() {
                "defending" => target.vitals.defending = true,
                "shield" => target.vitals.money_shield = true,
                "lethal" => target.vitals.current.hp = 1,
                "invulnerable" => target.vitals.invulnerable = true,
                "magic_barrier" => target.magic_barrier = true,
                "disabled" => {
                    target.vitals.current.hp = 0;
                    target.vitals.enabled = false;
                }
                "removed" => target.vitals.removed = true,
                _ => {}
            }
            actors[case.source]
                .as_mut()
                .unwrap()
                .vitals
                .mp_discount_percent = case.discount;
            let mut state = BattleState::new(actors, Opening::EnemiesReady, case.seed, 200);
            for slot in [0, 4, case.source] {
                let preparing =
                    slot == 0 && matches!(case.variant.as_str(), "preparing" | "ready_action");
                let action = if preparing {
                    if case.variant == "ready_action" {
                        11500
                    } else {
                        500
                    }
                } else {
                    0
                };
                state
                    .timeline_mut()
                    .set_progress(slot, 1000, action, preparing);
            }
            let profile = EnemyAiProfile {
                role_id: 701,
                spells: [case.spell_id, 0, 0, 0],
                uses_items: false,
            };
            let mut rest = [true; ACTOR_SLOTS];
            rest[0] = case.variant != "moving";
            let targets = if case.mode == 3 {
                SpellTargets::Single(0)
            } else {
                let mut mask = [false; ACTOR_SLOTS];
                mask[0] = true;
                mask[4] = true;
                SpellTargets::Group(mask)
            };
            let report = state
                .resolve_enemy_spell(case.source, &profile, case.spell_id, targets, rest, &data)
                .unwrap();
            assert_eq!(case.result.returned, 1);
            // The original enemy branch ignores formation, including these
            // controlled nonzero slots; only the party-caster branch uses it.
            let _ = case.formation;
            assert_eq!(report.targets.len(), if case.mode == 3 { 1 } else { 2 });
            let caster = case
                .result
                .actors
                .iter()
                .find(|actor| actor.slot == case.source)
                .unwrap();
            assert_eq!(
                (report.qi_change, report.mp_change),
                (caster.qi - 100, caster.mp - 100)
            );
            assert_eq!(
                (state.money(), state.rng().state(), state.rng().draws()),
                (case.result.money, case.result.seed, case.result.draws),
                "spell RNG {index}"
            );
            for expected in &case.result.actors {
                let actor = state.actor(expected.slot).unwrap();
                let meter = state.timeline().meter(expected.slot).unwrap();
                assert_eq!(
                    (
                        actor.vitals.current.hp,
                        actor.vitals.current.qi,
                        actor.vitals.current.mp,
                        actor.vitals.defending,
                        meter.preparing,
                        meter.ready,
                        meter.action
                    ),
                    (
                        expected.hp,
                        expected.qi,
                        expected.mp,
                        expected.defending,
                        expected.preparing,
                        expected.ready,
                        expected.action
                    ),
                    "spell actor {index}:{}",
                    expected.slot
                );
            }
        }
        eprintln!(
            "Compared {} complete native HP-only spell actions",
            oracle.cases.len()
        );
    }
}
