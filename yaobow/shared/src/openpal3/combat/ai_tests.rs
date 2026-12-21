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
fn pal3a_enemy_ai_skips_spells_forbidden_by_ally_five_lineup() {
    let mut actors = std::array::from_fn(|_| None);
    let mut hero = PhysicalActor::new(
        10,
        Attributes {
            hp: 100,
            ..Default::default()
        },
        Resources {
            hp: 100,
            qi: 0,
            mp: 0,
        },
    );
    hero.vitals.enabled = true;
    let mut enemy = PhysicalActor::new(
        10,
        Attributes {
            hp: 200,
            mp: 200,
            ..Default::default()
        },
        Resources {
            hp: 200,
            qi: 0,
            mp: 200,
        },
    );
    enemy.vitals.enabled = true;
    actors[0] = Some(hero);
    actors[5] = Some(enemy);

    // Fire spell (element 2) has closer base_effect (-100) to hero HP (100) than Water (-40).
    let mut fire_spell = fileformats::pal3::gdb::MagicDefinition::default();
    fire_spell.id = 501;
    fire_spell.name = "fire".to_owned();
    fire_spell.kind = 2;
    fire_spell.target_mode = 3;
    fire_spell.mp_cost = 10;
    fire_spell.prerequisite = -1;
    fire_spell.base_effect = -100;
    fire_spell.elements = [false, true, false, false, false];

    let mut water_spell = fire_spell.clone();
    water_spell.id = 502;
    water_spell.name = "water".to_owned();
    water_spell.base_effect = -40;
    water_spell.elements = [true, false, false, false, false];

    let data = crate::openpal3::loaders::stats::test_data_with_combat_items(
        &[],
        &[fire_spell, water_spell],
        &[],
    );
    let profile = EnemyAiProfile {
        role_id: 9001,
        spells: [501, 502, 0, 0],
        uses_items: false,
    };

    // Find a seed where unrestricted AI picks the closer Fire spell (501).
    let seed = (0u32..1000)
        .find(|&s| {
            let mut rng = CombatRng::new(s);
            choose_offensive_action_with_forbidden_element(
                &actors,
                5,
                &profile,
                &mut rng,
                [true; ACTOR_SLOTS],
                &data,
                None,
            )
            .ok()
                == Some(Some(EnemyAction::Spell {
                    spell_id: 501,
                    target: Some(0),
                }))
        })
        .expect("seed choosing offensive Fire spell 501");

    // With Fire forbidden (`Some(2)`), the exact same seed skips 501 and selects Water (502).
    let mut rng_b = CombatRng::new(seed);
    let action_forbidden = choose_offensive_action_with_forbidden_element(
        &actors,
        5,
        &profile,
        &mut rng_b,
        [true; ACTOR_SLOTS],
        &data,
        Some(2),
    )
    .unwrap();
    assert_eq!(
        action_forbidden,
        Some(EnemyAction::Spell {
            spell_id: 502,
            target: Some(0),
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
    let oracle: Oracle =
        serde_json::from_slice(&std::fs::read(std::env::var("PAL3_AI_ORACLE").unwrap()).unwrap())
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
        let choice =
            choose_noncasting_physical_with_rest(&actors, case.source, &profile(), &mut rng, rest)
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
        })) = choose_offensive_action(&actors, 5, &prof, &mut rng, [true; ACTOR_SLOTS], &data)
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
        select_offensive_spell(&profile, &data, 20, false, 50, None),
        Some(207)
    );
    assert_eq!(
        select_offensive_spell(&profile, &data, 19, false, 50, None),
        None
    );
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
        let rest = std::array::from_fn(|slot| case.actors[slot].as_ref().is_none_or(|a| a.at_rest));
        let profile = EnemyAiProfile::from_role(data.combat_role(case.role_id).unwrap());
        let mut rng = CombatRng::new(case.seed);
        let choice =
            choose_offensive_action(&actors, case.source, &profile, &mut rng, rest, &data).unwrap();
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

#[test]
fn enemy_ai_skips_unselectable_spells_remaps_pal3a_7714_and_allows_zero_damage_254() {
    use crate::openpal3::combat::battle::BattleState;
    use crate::openpal3::combat::magic::SpellTargets;
    use crate::openpal3::combat::timeline::Opening;
    use fileformats::pal3::gdb::MagicDefinition;

    let mut dmg40 = [0i16; 12];
    dmg40[0] = -40;
    let mut defs = vec![
        // Native enemy-targeted debuff (`kind=1, target_mode=3`) — skipped by enemy AI.
        MagicDefinition {
            id: 255,
            kind: 1,
            target_mode: 3,
            mp_cost: 10,
            prerequisite: -1,
            ..Default::default()
        },
        // PAL3A role skill (`kind=0, target_mode=4, prerequisite=10`) — skipped by enemy AI.
        MagicDefinition {
            id: 4106,
            kind: 0,
            target_mode: 4,
            mp_cost: 0,
            prerequisite: 10,
            ..Default::default()
        },
        // PAL3 `7710` (唤妖术) — gated by native `0x4f7618`.
        MagicDefinition {
            id: 7710,
            kind: 1,
            target_mode: 1,
            mp_cost: 10,
            prerequisite: -1,
            ..Default::default()
        },
        // Shipped `254` (五彩光波) — `kind=2, target_mode=3, resource_amounts=[0;12]`.
        MagicDefinition {
            id: 254,
            kind: 2,
            target_mode: 3,
            mp_cost: 15,
            prerequisite: -1,
            ..Default::default()
        },
        // PAL3A `7714` placeholder (`0x4eca39`).
        MagicDefinition {
            id: 7714,
            kind: 2,
            target_mode: 3,
            mp_cost: 10,
            base_effect: -40,
            prerequisite: -1,
            ..Default::default()
        },
    ];
    for &id in &ENEMY_7711_REMAPPED_SPELLS {
        defs.push(MagicDefinition {
            id,
            kind: 2,
            target_mode: 3,
            mp_cost: 10,
            base_effect: -40,
            resource_amounts: dmg40,
            prerequisite: -1,
            ..Default::default()
        });
    }

    let pal3_data = crate::openpal3::loaders::stats::test_data_with_magic(&defs);
    let mut actors: [Option<PhysicalActor>; ACTOR_SLOTS] = std::array::from_fn(|_| None);
    actors[0] = Some(actor());
    let mut enemy = actor();
    enemy.vitals.current.mp = 100;
    enemy.vitals.maximum.mp = 100;
    actors[5] = Some(enemy);

    // 1. Unselectable debuff/role-skill + PAL3 `7710` do not fail AI and `7710` is never selected.
    let mut prof = profile();
    prof.spells = [255, 4106, 7710, 0];
    for seed in 1..=32 {
        let mut rng = CombatRng::new(seed);
        let action =
            choose_offensive_action(&actors, 5, &prof, &mut rng, [true; ACTOR_SLOTS], &pal3_data)
                .unwrap();
        assert!(
            !matches!(action, Some(EnemyAction::Spell { .. })),
            "unselectable spells and PAL3 7710 must not be selected"
        );
    }

    // 2. Spell `254` validates and resolves with `hp_change == 0`.
    prof.spells = [254, 0, 0, 0];
    let mut battle = BattleState::new(actors.clone(), Opening::Normal, 1, 0);
    let report = battle
        .resolve_enemy_spell(
            5,
            &prof,
            254,
            SpellTargets::Single(0),
            [true; ACTOR_SLOTS],
            &pal3_data,
        )
        .unwrap();
    assert_eq!(report.mp_change, -15);
    assert_eq!(report.targets.len(), 1);
    assert_eq!(report.targets[0].hp_change, 0);

    // 3. PAL3A `7714` remaps via `0x4eca39` and passes `validate_enemy_spell`.
    let pal3a_data = pal3_data.with_game_for_test(crate::GameType::PAL3A);
    prof.spells = [7714, 0, 0, 0];
    let mut remapped_seen = None;
    for seed in 1..=64 {
        let mut rng = CombatRng::new(seed);
        if let Ok(Some(EnemyAction::Spell { spell_id, .. })) = choose_offensive_action(
            &actors,
            5,
            &prof,
            &mut rng,
            [true; ACTOR_SLOTS],
            &pal3a_data,
        ) {
            assert!(ENEMY_7711_REMAPPED_SPELLS.contains(&spell_id));
            remapped_seen = Some(spell_id);
            break;
        }
    }
    let remapped = remapped_seen.expect("PAL3A 7714 should remap to an elemental spell");
    let pal3a_battle = BattleState::new(actors, Opening::Normal, 1, 0);
    pal3a_battle
        .validate_enemy_spell(
            5,
            &prof,
            remapped,
            SpellTargets::Single(0),
            &pal3a_data,
            false,
        )
        .unwrap();
}

#[test]
fn pal3a_skill_4505_kills_ordinary_enemy_and_respects_boss_immunity() {
    use crate::openpal3::combat::battle::BattleState;
    use crate::openpal3::combat::magic::SpellTargets;
    use crate::openpal3::combat::timeline::Opening;
    use crate::openpal3::states::magic::MagicState;
    use fileformats::pal3::gdb::MagicDefinition;

    let mut conditions = [0i16; 25];
    conditions[24] = 1;
    let skill = MagicDefinition {
        id: 4505,
        kind: 0,
        target_mode: 3,
        qi_cost: 25,
        conditions,
        usable_by: [false, false, false, false, true],
        prerequisite: -1,
        ..Default::default()
    };
    let data = crate::openpal3::loaders::stats::test_data_with_magic(&[skill])
        .with_game_for_test(crate::GameType::PAL3A);
    let mut magic = MagicState::default();
    magic.learn(4, 4505, &data);

    let mut actors: [Option<PhysicalActor>; ACTOR_SLOTS] = std::array::from_fn(|_| None);
    let mut caster = actor();
    caster.vitals.current.qi = 100;
    caster.vitals.maximum.qi = 100;
    actors[4] = Some(caster);
    let mut ordinary = actor();
    ordinary.money_shield_set = true;
    actors[5] = Some(ordinary);
    let mut boss = actor();
    boss.is_boss = true;
    actors[6] = Some(boss);

    let mut battle = BattleState::new(actors, Opening::Normal, 1, 100).with_party_magic(magic);
    // Boss (slot 6) is immune per PAL3A `0x4e0624`.
    let boss_report = battle
        .resolve_player_skill(4, 4505, SpellTargets::Single(6), None, &data)
        .unwrap();
    assert_eq!(boss_report.targets[0].hp_change, 0);
    assert_eq!(battle.actor(6).unwrap().vitals.current.hp, 100);

    // Ordinary enemy (slot 5) is killed.
    let ordinary_report = battle
        .resolve_player_skill(4, 4505, SpellTargets::Single(5), None, &data)
        .unwrap();
    assert_eq!(ordinary_report.targets[0].hp_change, -100);
    assert_eq!(battle.actor(5).unwrap().vitals.current.hp, 0);
    assert_eq!(battle.actor(5).unwrap().native_condition(25), Some(true));
    assert_eq!(battle.money(), 100);
    assert!(battle.normalize_resources()[5]);
}

#[test]
#[ignore = "requires original assets via PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
fn audit_shipped_pal3_and_pal3a_enemy_ai_and_spells() {
    use crate::openpal3::combat::battle::BattleState;
    use crate::openpal3::combat::magic::SpellTargets;
    use crate::openpal3::combat::timeline::Opening;
    use crate::openpal3::loaders::stats::StatsData;
    use common::store_ext::StoreExt2;

    for (game, env_var, gdb_path) in [
        (
            crate::GameType::PAL3,
            "PAL3_ASSET_PATH",
            "/basedata/basedata/cbdata/PAL3_Softstar.gdb",
        ),
        (
            crate::GameType::PAL3A,
            "PAL3A_ASSET_PATH",
            "/basedata/basedata/cbdata/PAL3A_Softstar.gdb",
        ),
    ] {
        let Ok(asset_path) = std::env::var(env_var) else {
            continue;
        };
        let vfs = packfs::init_virtual_fs(asset_path, None);
        let data = StatsData::load_for_game(
            &vfs.read_to_end(gdb_path).unwrap(),
            &vfs.read_to_end_from_gbk("/basedata/basedata/datascript/combat.ini")
                .unwrap(),
            game,
        )
        .unwrap();

        let mut total_roles = 0usize;
        let mut ai_failures = Vec::new();
        let mut spell_failures = Vec::new();
        for role in data.combat_roles() {
            total_roles += 1;
            let profile = EnemyAiProfile::from_role(role);
            let mut actors = std::array::from_fn(|_| None);
            actors[0] = Some(actor());
            let mut enemy = actor();
            enemy.role_id = Some(role.id);
            enemy.vitals.current.mp = 9999;
            enemy.vitals.maximum.mp = 9999;
            actors[5] = Some(enemy);
            let mut rng = CombatRng::new(0);
            if let Err(err) =
                choose_offensive_action(&actors, 5, &profile, &mut rng, [true; ACTOR_SLOTS], &data)
            {
                ai_failures.push((
                    role.id,
                    role.name.clone(),
                    profile.spells,
                    format!("{err:?}"),
                ));
            }
            let battle = BattleState::new(actors.clone(), Opening::Normal, 0, 0);
            let mut preflight_spells = Vec::new();
            for raw_id in profile.spells.into_iter().filter(|&id| id != 0) {
                let Some(raw_spell) = data.magic(raw_id) else {
                    spell_failures.push((role.id, raw_id, "UnknownSpell".into()));
                    continue;
                };
                if !is_enemy_ai_selectable_spell(raw_spell, data.game()) {
                    continue;
                }
                if is_remapped_enemy_spell(raw_id, data.game()) {
                    preflight_spells.extend(ENEMY_7711_REMAPPED_SPELLS);
                } else {
                    preflight_spells.push(raw_id);
                }
            }
            for spell_id in preflight_spells {
                let Some(spell) = data.magic(spell_id) else {
                    spell_failures.push((role.id, spell_id, "UnknownSpell".into()));
                    continue;
                };
                let targets = match spell.target_mode {
                    1 => SpellTargets::Single(5),
                    2 => SpellTargets::Group(std::array::from_fn(|slot| slot == 5)),
                    3 => SpellTargets::Single(0),
                    4 => SpellTargets::Group(std::array::from_fn(|slot| slot == 0)),
                    other => {
                        spell_failures.push((
                            role.id,
                            spell_id,
                            format!("target_mode={other} kind={}", spell.kind),
                        ));
                        continue;
                    }
                };
                if let Err(err) =
                    battle.validate_enemy_spell(5, &profile, spell_id, targets, &data, false)
                {
                    spell_failures.push((role.id, spell_id, format!("{err:?}")));
                }
            }
        }
        eprintln!(
            "[{}] total_roles={total_roles}, ai_failures={}, spell_failures={}",
            game.app_name(),
            ai_failures.len(),
            spell_failures.len(),
        );
        assert!(
            ai_failures.is_empty(),
            "[{}] AI failures: {ai_failures:?}",
            game.app_name()
        );
        assert!(
            spell_failures.is_empty(),
            "[{}] Spell failures: {spell_failures:?}",
            game.app_name()
        );
    }
}

#[test]
#[ignore = "requires original assets via PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
fn audit_shipped_pal3_and_pal3a_player_spells_skills_items_and_links() {
    use crate::openpal3::combat::battle::BattleState;
    use crate::openpal3::combat::magic::SpellTargets;
    use crate::openpal3::combat::timeline::Opening;
    use crate::openpal3::loaders::stats::StatsData;
    use crate::openpal3::states::inventory::InventoryState;
    use crate::openpal3::states::magic::MagicState;
    use common::store_ext::StoreExt2;
    use fileformats::pal3::effect_link::EffectLinks;

    for (game, env_var, gdb_path) in [
        (
            crate::GameType::PAL3,
            "PAL3_ASSET_PATH",
            "/basedata/basedata/cbdata/PAL3_Softstar.gdb",
        ),
        (
            crate::GameType::PAL3A,
            "PAL3A_ASSET_PATH",
            "/basedata/basedata/cbdata/PAL3A_Softstar.gdb",
        ),
    ] {
        let Ok(asset_path) = std::env::var(env_var) else {
            continue;
        };
        let vfs = packfs::init_virtual_fs(asset_path, None);
        let data = StatsData::load_for_game(
            &vfs.read_to_end(gdb_path).unwrap(),
            &vfs.read_to_end_from_gbk("/basedata/basedata/datascript/combat.ini")
                .unwrap(),
            game,
        )
        .unwrap();
        let links = EffectLinks::read(
            &vfs.read_to_end("/basedata/basedata/cbdata/efflinker.dat")
                .unwrap(),
        )
        .unwrap();

        // 1. Check efflinker.dat for all selectable enemy spells
        let mut missing_enemy_links = Vec::new();
        for role in data.combat_roles() {
            for raw_id in role.spells.into_iter().filter(|&id| id != 0) {
                let Some(raw_spell) = data.magic(raw_id) else {
                    continue;
                };
                if !is_enemy_ai_selectable_spell(raw_spell, game) {
                    continue;
                }
                let ids: Vec<u32> = if is_remapped_enemy_spell(raw_id, game) {
                    ENEMY_7711_REMAPPED_SPELLS.to_vec()
                } else {
                    vec![raw_id]
                };
                for spell_id in ids {
                    if links.get(spell_id).is_none() {
                        missing_enemy_links.push((role.id, spell_id, raw_spell.name.clone()));
                    }
                }
            }
        }

        // 2. Check all player-usable spells (`usable_by` + `elements`)
        let mut actors: [Option<PhysicalActor>; ACTOR_SLOTS] = std::array::from_fn(|_| None);
        for slot in 0..5 {
            let mut p = actor();
            p.vitals.current.mp = 9999;
            p.vitals.maximum.mp = 9999;
            p.vitals.current.qi = 100;
            p.vitals.maximum.qi = 100;
            actors[slot] = Some(p);
        }
        actors[5] = Some(actor());
        let mut magic_state = MagicState::default();
        for spell in data.magics() {
            if (spell.kind != 4 && spell.elements.contains(&true)) || spell.kind == 0 {
                for slot in 0..5 {
                    if spell.usable_by[slot] {
                        magic_state.learn(slot as i32, spell.id, &data);
                    }
                }
            }
        }
        let battle = BattleState::new(actors.clone(), Opening::Normal, 0, 999_999)
            .with_party_magic(magic_state);

        let mut player_spell_failures = Vec::new();
        let mut missing_player_links = Vec::new();
        let mut total_player_spells = 0usize;
        for spell in data.magics() {
            if spell.kind == 4
                || !spell.elements.contains(&true)
                || !spell.usable_by.contains(&true)
            {
                continue;
            }
            total_player_spells += 1;
            let source = spell.usable_by.iter().position(|&u| u).unwrap();
            let targets = match spell.target_mode {
                1 => SpellTargets::Single(source),
                2 => SpellTargets::Group(std::array::from_fn(|slot| slot < 5)),
                3 => SpellTargets::Single(5),
                4 => SpellTargets::Group(std::array::from_fn(|slot| slot == 5)),
                other => {
                    player_spell_failures.push((
                        spell.id,
                        spell.name.clone(),
                        format!("target_mode={other} kind={}", spell.kind),
                    ));
                    continue;
                }
            };
            if let Err(err) = battle.validate_player_spell(source, spell.id, targets, &data, false)
            {
                player_spell_failures.push((
                    spell.id,
                    spell.name.clone(),
                    format!(
                        "{err:?} kind={} mode={} res={:?} rmodes={:?} prereq={} conds={:?}",
                        spell.kind,
                        spell.target_mode,
                        &spell.resource_amounts[..3],
                        &spell.resource_modes[..3],
                        spell.prerequisite,
                        spell
                            .conditions
                            .iter()
                            .copied()
                            .enumerate()
                            .filter(|&(_, v)| v != 0)
                            .collect::<Vec<_>>()
                    ),
                ));
            }
            if links.get(spell.id).is_none() {
                missing_player_links.push((spell.id, spell.name.clone()));
            }
        }

        // 3. Check all player skills (`kind == 0`, `usable_by`)
        let mut player_skill_failures = Vec::new();
        let mut total_player_skills = 0usize;
        let mut inventory = InventoryState::default();
        for item in data.items() {
            inventory.add_stack(item.id, 10);
        }
        for skill in data.magics() {
            if skill.kind != 0 || !skill.usable_by.contains(&true) {
                continue;
            }
            total_player_skills += 1;
            let source = skill.usable_by.iter().position(|&u| u).unwrap();
            let targets = match skill.target_mode {
                1 => SpellTargets::Single(source),
                2 => SpellTargets::Group(std::array::from_fn(|slot| slot < 5)),
                3 => SpellTargets::Single(5),
                4 => SpellTargets::Group(std::array::from_fn(|slot| slot == 5)),
                other => {
                    player_skill_failures.push((
                        skill.id,
                        skill.name.clone(),
                        format!("target_mode={other}"),
                    ));
                    continue;
                }
            };
            if let Err(err) =
                battle.validate_player_skill(source, skill.id, targets, Some(&inventory), &data)
            {
                player_skill_failures.push((
                    skill.id,
                    skill.name.clone(),
                    format!(
                        "{err:?} mode={} qi={} mp={} res={:?} conds={:?}",
                        skill.target_mode,
                        skill.qi_cost,
                        skill.mp_cost,
                        &skill.resource_amounts[..3],
                        skill
                            .conditions
                            .iter()
                            .copied()
                            .enumerate()
                            .filter(|&(_, v)| v != 0)
                            .collect::<Vec<_>>()
                    ),
                ));
            }
        }

        // 4. Check all combat-usable items (`use_context & 1 != 0`)
        let mut item_failures = Vec::new();
        let mut total_combat_items = 0usize;
        for item in data.items() {
            if item.use_context & 1 == 0 {
                continue;
            }
            total_combat_items += 1;
            let targets = match item.use_scope {
                1 => SpellTargets::Single(0),
                2 => SpellTargets::Group(std::array::from_fn(|slot| slot < 5)),
                3 => SpellTargets::Single(5),
                4 => SpellTargets::Group(std::array::from_fn(|slot| slot == 5)),
                _ => SpellTargets::Single(0),
            };
            if let Err(err) = battle.validate_player_item(0, item.id, targets, &inventory, &data) {
                item_failures.push((
                    item.id,
                    item.name.clone(),
                    format!(
                        "{err:?} cat={} kind={} scope={} res={:?}",
                        item.category,
                        item.use_kind,
                        item.use_scope,
                        &item.amounts[..3]
                    ),
                ));
            }
        }

        eprintln!(
            "[{}] enemy_missing_links={}, player_spells={total_player_spells} (fail={}, missing_links={}), player_skills={total_player_skills} (fail={}), combat_items={total_combat_items} (fail={})",
            game.app_name(),
            missing_enemy_links.len(),
            player_spell_failures.len(),
            missing_player_links.len(),
            player_skill_failures.len(),
            item_failures.len(),
        );
        for x in missing_enemy_links.iter().take(15) {
            eprintln!("  ENEMY_MISSING_LINK: {x:?}");
        }
        for x in &player_spell_failures {
            eprintln!("  PLAYER_SPELL_FAIL: {x:?}");
        }
        for x in missing_player_links.iter().take(15) {
            eprintln!("  PLAYER_MISSING_LINK: {x:?}");
        }
        for x in &player_skill_failures {
            eprintln!("  PLAYER_SKILL_FAIL: {x:?}");
        }
        assert!(
            missing_enemy_links.is_empty(),
            "[{}] Missing enemy efflinks: {missing_enemy_links:?}",
            game.app_name()
        );
        assert!(
            player_spell_failures.is_empty(),
            "[{}] Player spell failures: {player_spell_failures:?}",
            game.app_name()
        );
        assert!(
            missing_player_links.is_empty(),
            "[{}] Missing player efflinks: {missing_player_links:?}",
            game.app_name()
        );
        assert!(
            item_failures.is_empty(),
            "[{}] Combat item failures: {item_failures:?}",
            game.app_name()
        );
        assert!(
            player_skill_failures.is_empty(),
            "[{}] Player skill failures: {player_skill_failures:?}",
            game.app_name()
        );
    }
}

#[test]
#[ignore = "requires local PAL3A assets via PAL3A_ASSET_PATH"]
fn shipped_pal3a_wang_pengxu_4308_transform_requires_full_qi_grants_buffs_free_mp_and_reverts() {
    use crate::openpal3::combat::magic::SpellError;
    use crate::openpal3::combat::timeline::Opening;
    use common::store_ext::StoreExt2;

    let Ok(asset_path) = std::env::var("PAL3A_ASSET_PATH") else {
        return;
    };
    let vfs = packfs::init_virtual_fs(asset_path, None);
    let data = StatsData::load_for_game(
        &vfs.read_to_end("/basedata/basedata/cbdata/PAL3A_Softstar.gdb")
            .unwrap(),
        &vfs.read_to_end_from_gbk("/basedata/basedata/datascript/combat.ini")
            .unwrap(),
        crate::GameType::PAL3A,
    )
    .unwrap();
    let skill = data
        .magic(0x10d4)
        .expect("PAL3A stats.db must define skill 4308 (0x10d4)");
    let spell = data
        .magics()
        .find(|m| m.kind != 0 && m.target_mode == 3 && m.mp_cost > 0 && m.usable_by[2])
        .expect("PAL3A stats.db must define a single-target spell usable by slot 2");

    let mut actors: [Option<PhysicalActor>; ACTOR_SLOTS] = Default::default();
    let base_attrs = Attributes {
        hp: 650,
        qi: 100,
        mp: 200,
        speed: 6,
        attack: 50,
        defense: 30,
        ..Default::default()
    };
    actors[2] = Some(PhysicalActor::new(
        10,
        base_attrs,
        Resources {
            hp: 250,
            qi: 99,
            mp: 200,
        },
    ));
    actors[5] = Some(PhysicalActor::new(
        10,
        base_attrs,
        Resources {
            hp: 400,
            qi: 100,
            mp: 200,
        },
    ));

    let mut magic = crate::openpal3::states::magic::MagicState::default();
    assert!(magic.learn(2, skill.id, &data));
    assert!(magic.learn(2, spell.id, &data));

    let battle_low_qi =
        BattleState::new(actors.clone(), Opening::PartyReady, 1, 0).with_party_magic(magic.clone());
    // Native PAL3A 0x4e8515: requires full Qi (99 < 100 rejected).
    assert_eq!(
        battle_low_qi.validate_player_skill(2, 0x10d4, SpellTargets::Single(2), None, &data),
        Err(SpellError::InsufficientMp)
    );

    actors[2].as_mut().unwrap().vitals.current.qi = 100;
    actors[5].as_mut().unwrap().attributes.attack = 200;
    actors[5].as_mut().unwrap().attributes.speed = 20;
    let mut ko_actors = actors.clone();
    ko_actors[5].as_mut().unwrap().attributes.attack = 5000;
    let mut battle =
        BattleState::new(actors, Opening::PartyReady, 1, 0).with_party_magic(magic.clone());
    let report = battle
        .resolve_player_skill(2, 0x10d4, SpellTargets::Single(2), None, &data)
        .expect("full-Qi 4308 must succeed");
    assert_eq!(report.skill_id, 0x10d4);

    let actor = battle.actor(2).unwrap();
    assert_eq!(actor.vitals.current.qi, 0);
    assert_eq!(actor.vitals.current.hp, 400);
    assert_eq!(actor.vitals.maximum.hp, 400);
    assert_eq!(actor.attributes.defense, 60);
    assert!(actor.transformed);
    assert_eq!(actor.transform_rounds_remaining, 5);
    assert!(actor.magic_barrier);
    assert_eq!(actor.barrier_remaining[2], 5);
    assert_eq!(actor.attributes.speed, 9);
    assert_eq!(battle.take_pending_party_transforms(), vec![(2, "106")]);

    // Native PAL3A 0x4ea3c3: cannot recast 4308 while already transformed.
    assert_eq!(
        battle.validate_player_skill(2, 0x10d4, SpellTargets::Single(2), None, &data),
        Err(SpellError::InvalidActor)
    );

    // Native PAL3A 0x4e4b09..0x4e4b1b: casting a spell while transformed does not drain MP.
    let mp_before = battle.actor(2).unwrap().vitals.current.mp;
    battle
        .resolve_player_spell(
            2,
            spell.id,
            SpellTargets::Single(5),
            [true; ACTOR_SLOTS],
            &data,
        )
        .expect("spell while transformed must succeed");
    assert_eq!(battle.actor(2).unwrap().vitals.current.mp, mp_before);

    // Take partial damage in beast form; 5-turn expiry must still restore pre-transform HP/max/def.
    battle.resolve_physical(5, 2).unwrap();
    assert!(battle.actor(2).unwrap().vitals.current.hp < 400);

    // Native PAL3A 0x4e48e5..0x4e4922 + 0x4f34d6..0x4f35ad: reverts after 5 turns, restoring
    // saved HP / max HP / defense, speed -3, and model "103".
    for turn in 0..5 {
        battle.process_poison_turn(2).unwrap();
        if turn < 4 {
            assert!(battle.actor(2).unwrap().transformed);
        }
    }
    let actor = battle.actor(2).unwrap();
    assert!(!actor.transformed);
    assert_eq!(actor.transform_rounds_remaining, 0);
    assert_eq!(actor.vitals.current.hp, 250);
    assert_eq!(actor.vitals.maximum.hp, 650);
    assert_eq!(actor.attributes.defense, 30);
    assert_eq!(actor.attributes.speed, 6);
    assert_eq!(battle.take_pending_party_transforms(), vec![(2, "103")]);

    // Verify KO in beast form reverts with 0 HP (not saved HP) while restoring max HP / defense.
    let mut ko_battle =
        BattleState::new(ko_actors, Opening::PartyReady, 1, 0).with_party_magic(magic);
    ko_battle
        .resolve_player_skill(2, 0x10d4, SpellTargets::Single(2), None, &data)
        .expect("full-Qi 4308 must succeed");
    assert_eq!(ko_battle.take_pending_party_transforms(), vec![(2, "106")]);
    let ko_report = ko_battle.resolve_physical(5, 2).unwrap();
    let actor = ko_battle.actor(2).unwrap();
    assert_eq!(actor.vitals.current.hp, 0, "ko_report={ko_report:?}");
    assert!(!actor.transformed);
    assert_eq!(actor.vitals.maximum.hp, 650);
    assert_eq!(actor.attributes.defense, 30);
    assert_eq!(actor.attributes.speed, 6);
    assert_eq!(ko_battle.take_pending_party_transforms(), vec![(2, "103")]);
}

#[test]
fn pal3a_enemy_ai_casts_bfa_spell_and_boosted_elemental_attack_and_battle_resolves_bfa() {
    use crate::openpal3::combat::magic::{SpellError, SpellTargets};
    use crate::openpal3::combat::timeline::Opening;

    let mut bfa_fire = fileformats::pal3::gdb::MagicDefinition::default();
    bfa_fire.id = 0x109;
    bfa_fire.name = "bfa_fire".to_owned();
    bfa_fire.kind = 0;
    bfa_fire.target_mode = 0;
    bfa_fire.mp_cost = 10;
    bfa_fire.prerequisite = -1;
    bfa_fire.elements = [false, true, false, false, false];

    let mut fire_attack = fileformats::pal3::gdb::MagicDefinition::default();
    fire_attack.id = 302;
    fire_attack.name = "fire_attack".to_owned();
    fire_attack.kind = 2;
    fire_attack.target_mode = 3;
    fire_attack.mp_cost = 12;
    fire_attack.prerequisite = -1;
    fire_attack.base_effect = -120;
    fire_attack.elements = [false, true, false, false, false];

    let pal3a_data = crate::openpal3::loaders::stats::test_data_with_combat_for_game(
        crate::GameType::PAL3A,
        &[],
        &[bfa_fire.clone(), fire_attack.clone()],
        &[],
    );
    let pal3_data = crate::openpal3::loaders::stats::test_data_with_combat_items(
        &[],
        &[bfa_fire, fire_attack],
        &[],
    );

    let mut actors: [Option<PhysicalActor>; ACTOR_SLOTS] = Default::default();
    actors[0] = Some(actor());
    let mut enemy = actor();
    enemy.vitals.current.mp = 100;
    actors[5] = Some(enemy);
    let profile = EnemyAiProfile {
        role_id: 9002,
        spells: [0x109, 302, 0, 0],
        uses_items: false,
    };

    // 1. With no active BFA in PAL3A, enemy casts BFA spell 0x109 (90% chance for normal enemy).
    let mut saw_bfa_cast = false;
    for seed in 1..40u32 {
        let mut rng = CombatRng::new(seed);
        let action = choose_offensive_action_with_five_lineup(
            &actors,
            5,
            &profile,
            &mut rng,
            [true; ACTOR_SLOTS],
            &pal3a_data,
            (0, 0),
        )
        .unwrap();
        if action
            == Some(EnemyAction::Spell {
                spell_id: 0x109,
                target: None,
            })
        {
            saw_bfa_cast = true;
            break;
        }
    }
    assert!(
        saw_bfa_cast,
        "PAL3A enemy with BFA spell must cast 0x109 when no BFA is active"
    );

    // 2. BattleState validates and resolves PAL3A enemy BFA spell 0x109, updating field & MP.
    let mut pal3a_battle = BattleState::new(actors.clone(), Opening::Normal, 1, 0);
    pal3a_battle.set_game(crate::GameType::PAL3A);
    let mp_before = pal3a_battle.actor(5).unwrap().vitals.current.mp;
    let group_targets = SpellTargets::Group(std::array::from_fn(|slot| slot < 5));
    pal3a_battle
        .validate_enemy_spell(5, &profile, 0x109, group_targets, &pal3a_data, true)
        .expect("PAL3A BFA spell 0x109 must pass validation");
    let report = pal3a_battle
        .resolve_enemy_spell(
            5,
            &profile,
            0x109,
            group_targets,
            [true; ACTOR_SLOTS],
            &pal3a_data,
        )
        .expect("PAL3A BFA spell 0x109 must resolve");
    assert!(report.targets.is_empty());
    assert_eq!(
        pal3a_battle.actor(5).unwrap().vitals.current.mp,
        mp_before - 10
    );
    assert_eq!(pal3a_battle.five_lineup_element(), 2);
    assert_eq!(pal3a_battle.five_lineup_owner(), 2);

    // 3. With enemy-owned Fire BFA active, enemy casts field-boosted Fire attack spell 302.
    let mut saw_bfa_attack = false;
    for seed in 1..40u32 {
        let mut rng = CombatRng::new(seed);
        let action = choose_offensive_action_with_five_lineup(
            &actors,
            5,
            &profile,
            &mut rng,
            [true; ACTOR_SLOTS],
            &pal3a_data,
            (2, 2),
        )
        .unwrap();
        if action
            == Some(EnemyAction::Spell {
                spell_id: 302,
                target: Some(0),
            })
        {
            saw_bfa_attack = true;
            break;
        }
    }
    assert!(
        saw_bfa_attack,
        "PAL3A enemy with BFA spell must prefer field-matching attack spell 302 when BFA is active"
    );

    // 4. PAL3 must NOT treat 0x109 as a valid BFA spell.
    let pal3_battle = BattleState::new(actors.clone(), Opening::Normal, 1, 0);
    assert_eq!(
        pal3_battle.validate_enemy_spell(5, &profile, 0x109, group_targets, &pal3_data, true),
        Err(SpellError::UnsupportedKind)
    );
}

#[test]
fn pal3a_enemy_ai_callup_magic_0x112_requires_boss_and_single_alive_enemy() {
    let mut callup = fileformats::pal3::gdb::MagicDefinition::default();
    callup.id = 0x112;
    callup.name = "callup_chonglou".to_owned();
    callup.kind = 1;
    callup.target_mode = 2;
    callup.mp_cost = 10;
    callup.prerequisite = -1;
    callup.spec_effect = 29;

    let pal3a_data = crate::openpal3::loaders::stats::test_data_with_combat_for_game(
        crate::GameType::PAL3A,
        &[],
        &[callup.clone()],
        &[],
    );
    let pal3_data = crate::openpal3::loaders::stats::test_data_with_combat_for_game(
        crate::GameType::PAL3,
        &[],
        &[callup],
        &[],
    );

    let profile = EnemyAiProfile {
        role_id: 7363,
        spells: [0x112, 0, 0, 0],
        uses_items: false,
    };

    let mut actors: [Option<PhysicalActor>; ACTOR_SLOTS] = Default::default();
    actors[0] = Some(actor());
    let mut boss = actor();
    boss.vitals.current.mp = 50;
    boss.vitals.maximum.mp = 50;
    boss.is_boss = true;
    actors[5] = Some(boss);

    // 1. PAL3A boss alone (alive_enemies == 1) selects CallupMagic 0x112.
    let mut saw_callup = false;
    for seed in 1..40u32 {
        let mut rng = CombatRng::new(seed);
        let action = choose_offensive_action(
            &actors,
            5,
            &profile,
            &mut rng,
            [true; ACTOR_SLOTS],
            &pal3a_data,
        )
        .unwrap();
        if action
            == Some(EnemyAction::Spell {
                spell_id: 0x112,
                target: None,
            })
        {
            saw_callup = true;
            break;
        }
    }
    assert!(
        saw_callup,
        "PAL3A boss alone with spell 0x112 must select CallupMagic (`0x4e5a34`/`0x4e5a51`)"
    );

    // 2. With a second alive enemy (`alive_enemies == 2`), `CanUseCallupMagic` (`0x4e5a51`) blocks 0x112.
    let mut two_enemies = actors.clone();
    two_enemies[6] = Some(actor());
    for seed in 1..40u32 {
        let mut rng = CombatRng::new(seed);
        let action = choose_offensive_action(
            &two_enemies,
            5,
            &profile,
            &mut rng,
            [true; ACTOR_SLOTS],
            &pal3a_data,
        )
        .unwrap();
        assert_ne!(
            action,
            Some(EnemyAction::Spell {
                spell_id: 0x112,
                target: None,
            }),
            "CallupMagic 0x112 must not fire when alive_enemies > 1"
        );
    }

    // 3. Non-boss (`is_boss == false`) is rejected by `0x4df033` before `0x4e5a34`.
    let mut non_boss_actors = actors.clone();
    non_boss_actors[5].as_mut().unwrap().is_boss = false;
    for seed in 1..40u32 {
        let mut rng = CombatRng::new(seed);
        let action = choose_offensive_action(
            &non_boss_actors,
            5,
            &profile,
            &mut rng,
            [true; ACTOR_SLOTS],
            &pal3a_data,
        )
        .unwrap();
        assert_ne!(
            action,
            Some(EnemyAction::Spell {
                spell_id: 0x112,
                target: None,
            }),
            "CallupMagic 0x112 must require is_boss == true (`0x4df033`)"
        );
    }

    // 4. PAL3 does not trigger PAL3A's CallupMagic branch.
    for seed in 1..20u32 {
        let mut rng = CombatRng::new(seed);
        let action = choose_offensive_action(
            &actors,
            5,
            &profile,
            &mut rng,
            [true; ACTOR_SLOTS],
            &pal3_data,
        )
        .unwrap();
        assert_ne!(
            action,
            Some(EnemyAction::Spell {
                spell_id: 0x112,
                target: None,
            })
        );
    }
}

#[test]
fn player_ai_selects_kind3_heal_revive_spells_and_pal3a_4106_heal_skill() {
    use crate::openpal3::{
        combat::{
            ai::{PlayerAiAction, choose_player_ai_action},
            battle::PlayerAiStrategy,
        },
        loaders::stats::test_data_with_magic,
        states::magic::MagicState,
    };
    use fileformats::pal3::gdb::MagicDefinition;

    let mut heal_spell = MagicDefinition {
        id: 211,
        kind: 3, // Recovery magic (恢复仙术)
        target_mode: 1,
        mp_cost: 10,
        prerequisite: -1,
        usable_by: [true; 5],
        elements: [true, false, false, false, false],
        name: "暖雾".into(),
        ..Default::default()
    };
    heal_spell.resource_amounts[0] = 60;

    let mut revive_spell = MagicDefinition {
        id: 212,
        kind: 3, // Recovery magic (恢复仙术)
        target_mode: 1,
        mp_cost: 15,
        prerequisite: -1,
        usable_by: [true; 5],
        elements: [true, false, false, false, false],
        name: "烟水还魂".into(),
        ..Default::default()
    };
    revive_spell.conditions[24] = 2;

    let pal3a_money_heal = MagicDefinition {
        id: 0x100a,
        kind: 0,
        target_mode: 2,
        qi_cost: 10,
        prerequisite: -1,
        usable_by: [true, false, false, false, false],
        name: "承天载物".into(),
        ..Default::default()
    };

    let data = test_data_with_magic(&[heal_spell, revive_spell, pal3a_money_heal]);
    let mut magic = MagicState::default();
    assert!(magic.learn(0, 211, &data));
    assert!(magic.learn(0, 212, &data));
    assert!(magic.learn(0, 0x100a, &data));

    let attrs = Attributes {
        hp: 200,
        qi: 100,
        mp: 100,
        attack: 30,
        defense: 10,
        speed: 10,
        ..Default::default()
    };
    let mut actors = std::array::from_fn(|_| None);
    let mut caster = PhysicalActor::new(
        10,
        attrs,
        Resources {
            hp: 200,
            qi: 50,
            mp: 100,
        },
    );
    caster.ai = PlayerAiStrategy {
        enabled: true,
        negative: true,
        magic: true,
        skill: false,
        item: false,
        attack: true,
    };
    actors[0] = Some(caster);
    actors[1] = Some(PhysicalActor::new(
        10,
        attrs,
        Resources {
            hp: 50,
            qi: 0,
            mp: 50,
        },
    ));
    actors[5] = Some(PhysicalActor::new(
        10,
        attrs,
        Resources {
            hp: 200,
            qi: 0,
            mp: 0,
        },
    ));

    // 1. Injured ally (<50% HP) triggers kind == 3 heal spell 211.
    let mut battle = BattleState::new(
        actors.clone(),
        crate::openpal3::combat::timeline::Opening::Normal,
        1,
        500,
    )
    .with_party_magic(magic);
    assert_eq!(
        choose_player_ai_action(&battle, 0, None, Some(&data)),
        Some(PlayerAiAction::Spell {
            spell_id: 211,
            targets: SpellTargets::Single(1),
        })
    );

    // 2. Dead ally triggers kind == 3 revive spell 212.
    {
        let ally = battle.actor_mut_for_test(1).unwrap();
        ally.vitals.current.hp = 0;
        ally.vitals.enabled = false;
    }
    assert_eq!(
        choose_player_ai_action(&battle, 0, None, Some(&data)),
        Some(PlayerAiAction::Spell {
            spell_id: 212,
            targets: SpellTargets::Single(1),
        })
    );

    // 3. PAL3A defensive skill AI selects 0x100a money-heal for injured ally when money >= (10+20)*2*2 = 120.
    {
        let ally = battle.actor_mut_for_test(1).unwrap();
        ally.vitals.current.hp = 50;
        ally.vitals.enabled = true;
        let caster = battle.actor_mut_for_test(0).unwrap();
        caster.ai.magic = false;
        caster.ai.skill = true;
    }
    battle.set_game(crate::GameType::PAL3A);
    let mut expected_party = [false; ACTOR_SLOTS];
    expected_party[0] = true;
    expected_party[1] = true;
    assert_eq!(
        choose_player_ai_action(&battle, 0, None, Some(&data)),
        Some(PlayerAiAction::Skill {
            skill_id: 0x100a,
            targets: SpellTargets::Group(expected_party),
        })
    );
}

#[test]
fn pal3a_transformed_slot0_and_slot2_player_ai_enforces_form_legality() {
    use crate::openpal3::{
        combat::{
            ai::{PlayerAiAction, choose_player_ai_action},
            battle::PlayerAiStrategy,
        },
        loaders::stats::test_data_with_magic,
        states::magic::MagicState,
    };
    use fileformats::pal3::gdb::MagicDefinition;

    let mut aoe_spell = MagicDefinition {
        id: 220,
        kind: 2,
        target_mode: 4,
        mp_cost: 5,
        prerequisite: -1,
        usable_by: [true; 5],
        elements: [true, false, false, false, false],
        name: "雨恨云愁".into(),
        ..Default::default()
    };
    aoe_spell.resource_amounts[0] = -80;

    let mut single_spell = MagicDefinition {
        id: 221,
        kind: 2,
        target_mode: 3,
        mp_cost: 5,
        prerequisite: -1,
        usable_by: [true; 5],
        elements: [false, true, false, false, false],
        name: "炎咒".into(),
        ..Default::default()
    };
    single_spell.resource_amounts[0] = -60;

    let data = test_data_with_magic(&[aoe_spell, single_spell]);
    let mut magic = MagicState::default();
    magic.learn(0, 220, &data);
    magic.learn(2, 221, &data);

    let attrs = Attributes {
        attack: 80,
        defense: 20,
        speed: 10,
        luck: 5,
        ..Default::default()
    };
    let mut actors: [Option<PhysicalActor>; ACTOR_SLOTS] = std::array::from_fn(|_| None);
    let mut slot0 = PhysicalActor::new(
        10,
        attrs,
        Resources {
            hp: 200,
            qi: 50,
            mp: 100,
        },
    );
    slot0.transformed = true;
    slot0.ai = PlayerAiStrategy {
        enabled: true,
        negative: true,
        magic: true,
        skill: true,
        item: true,
        attack: true,
    };
    actors[0] = Some(slot0);

    let mut slot2 = PhysicalActor::new(
        10,
        attrs,
        Resources {
            hp: 400,
            qi: 50,
            mp: 100,
        },
    );
    slot2.transformed = true;
    slot2.magic_sealed = true;
    slot2.ai = PlayerAiStrategy {
        enabled: true,
        negative: false,
        magic: true,
        skill: true,
        item: true,
        attack: true,
    };
    actors[2] = Some(slot2);

    actors[5] = Some(PhysicalActor::new(
        10,
        attrs,
        Resources {
            hp: 200,
            qi: 0,
            mp: 0,
        },
    ));
    actors[6] = Some(PhysicalActor::new(
        10,
        attrs,
        Resources {
            hp: 200,
            qi: 0,
            mp: 0,
        },
    ));

    let mut battle = BattleState::new(
        actors,
        crate::openpal3::combat::timeline::Opening::Normal,
        1,
        0,
    )
    .with_party_magic(magic);
    battle.set_game(crate::GameType::PAL3A);

    // 1. Transformed slot 0 (Wolf) forbids AoE magic/skill/item and must use Attack.
    assert!(matches!(
        choose_player_ai_action(&battle, 0, None, Some(&data)),
        Some(PlayerAiAction::Attack { target: 5 | 6 })
    ));

    // With Attack disabled in Wolf form, AI must fall back to Defend (never Magic).
    battle.actor_mut_for_test(0).unwrap().ai.attack = false;
    assert_eq!(
        choose_player_ai_action(&battle, 0, None, Some(&data)),
        Some(PlayerAiAction::Defend)
    );

    // 2. Transformed slot 2 (Peach-Beast) forbids Attack/Skill/Item even against 1 enemy,
    // and keeps Magic enabled under magic_sealed (`0x4d0148`).
    battle.actor_mut_for_test(6).unwrap().vitals.current.hp = 0;
    battle.actor_mut_for_test(6).unwrap().vitals.enabled = false;
    assert_eq!(
        choose_player_ai_action(&battle, 2, None, Some(&data)),
        Some(PlayerAiAction::Spell {
            spell_id: 221,
            targets: SpellTargets::Single(5),
        })
    );

    // With Magic disabled in Peach-Beast form, AI must fall back to Defend (never Attack).
    battle.actor_mut_for_test(2).unwrap().ai.magic = false;
    assert_eq!(
        choose_player_ai_action(&battle, 2, None, Some(&data)),
        Some(PlayerAiAction::Defend)
    );
}
