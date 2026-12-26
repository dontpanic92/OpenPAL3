use super::*;

fn actor() -> PhysicalActor {
    let mut actor = PhysicalActor::new(
        20,
        Attributes {
            hp: 10000,
            qi: 100,
            mp: 100,
            attack: 350,
            defense: 30,
            speed: 3,
            luck: 2,
            ..Default::default()
        },
        Resources {
            hp: 10000,
            qi: 0,
            mp: 100,
        },
    );
    actor.normal_attack = 924;
    actor.qi_gain = 8;
    actor
}

#[test]
fn natural_condition_expiry_requests_only_the_retail_cues() {
    use crate::GameType;

    for game in [GameType::PAL3, GameType::PAL3A] {
        for id in 1..=23 {
            let mut actors = std::array::from_fn(|_| None);
            actors[0] = Some(actor());
            let mut battle = BattleState::new(actors, Opening::PartyReady, 1, 0);
            battle.set_game(game);
            battle.apply_native_state(0, id);
            if id == 5 {
                battle.process_poison_turn(0).unwrap();
            }
            let role = battle.actor_mut_for_test(0).unwrap();
            match id {
                1..=5 => {
                    role.poison.delay[usize::from(id - 1)] = 0;
                    role.poison.remaining[usize::from(id - 1)] = 1;
                }
                6..=13 => role.stat_modifiers.remaining[usize::from(id - 6)] = 1,
                14 => role.hold_remaining = 1,
                17 => role.sleep_remaining = 1,
                20..=22 => role.barrier_remaining[usize::from(id - 20)] = 1,
                23 => role.invulnerable_remaining = 1,
                _ => {
                    let index = [15, 16, 18, 19].iter().position(|&n| n == id).unwrap();
                    assert_eq!(role.long_condition_remaining[index], i16::MAX);
                    battle.process_poison_turn(0).unwrap();
                    let role = battle.actor_mut_for_test(0).unwrap();
                    assert_eq!(role.native_condition(i32::from(id)), Some(true));
                    assert_eq!(role.long_condition_remaining[index], i16::MAX - 1);
                    role.long_condition_remaining[index] = 1;
                }
            }
            let ticks = battle.process_poison_turn(0).unwrap();
            if id <= 5 {
                assert!(ticks[0].hp_change < 0);
            }
            assert_eq!(
                battle.actor(0).unwrap().native_condition(i32::from(id)),
                Some(false)
            );
            let cues = battle.take_packet_audio();
            let expected = match id {
                1..=5 => Some("wd006"),
                20..=23 => Some("wd020"),
                _ => None,
            };
            assert!(
                cues.iter().map(|cue| cue.name.as_str()).eq(expected),
                "{game:?}: {id}"
            );
        }
    }
}

#[test]
fn hermit_blocked_expiry_retries_in_order_on_the_next_turn() {
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let mut role = actor();
        role.poison.set(2, true, false, false);
        role.poison.remaining[2] = 1;
        role.stat_modifiers.set(6, true, false);
        role.stat_modifiers.remaining[6] = 1;
        role.set_hold_condition(true);
        role.hold_remaining = 1;
        // Seed coexisting flags to exercise admission rather than exclusive application.
        role.reflect = true;
        role.barrier_remaining[0] = 1;
        role.vitals.invulnerable = true;
        role.invulnerable_remaining = 1;
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(role);
        let mut battle = BattleState::new(actors, Opening::PartyReady, 1, 0);
        battle.set_game(game);
        battle.process_poison_turn(0).unwrap();
        assert_eq!(
            battle.take_packet_audio(),
            [AudioCue {
                name: "wd020".into()
            }]
        );
        let role = battle.actor(0).unwrap();
        assert!(!role.vitals.invulnerable);
        assert!(
            role.poison.active[2]
                && role.stat_modifiers.active[6]
                && role.cannot_evade
                && role.reflect
        );
        assert_eq!(
            [
                role.poison.remaining[2],
                role.stat_modifiers.remaining[6],
                role.hold_remaining,
                role.barrier_remaining[0]
            ],
            [0; 4]
        );

        let ticks = battle.process_poison_turn(0).unwrap();
        assert_eq!(ticks[0].requested_hp_change, 0);
        let role = battle.actor(0).unwrap();
        assert!(
            !role.poison.active[2]
                && !role.stat_modifiers.active[6]
                && !role.cannot_evade
                && !role.reflect
        );
        let cues = battle.take_packet_audio();
        assert!(
            cues.iter()
                .map(|cue| cue.name.as_str())
                .eq(["wd006", "wd020"])
        );
        battle.process_poison_turn(0).unwrap();
        assert!(battle.take_packet_audio().is_empty());
    }
}

#[test]
fn packet_audio_uses_each_titles_resource_helper_returns() {
    use crate::{GameType, openpal3::states::inventory::InventoryState};
    use fileformats::pal3::gdb::ItemDefinition;

    for game in [GameType::PAL3, GameType::PAL3A] {
        for (hp, mp, at_cap, allocated, expected) in [
            (0, 0, false, true, None),
            (25, 0, false, true, Some("wd001")),
            (0, 25, false, true, Some("wd002")),
            (25, 25, false, true, Some("wd003")),
            (25, 25, true, false, Some("wd003")),
            (
                25,
                25,
                true,
                true,
                (game == GameType::PAL3).then_some("wd002"),
            ),
        ] {
            let mut item = ItemDefinition {
                id: 6001,
                category: 1,
                use_context: 1,
                use_scope: 1,
                ..Default::default()
            };
            item.amounts[..3].copy_from_slice(&[hp, 1, mp]);
            let data = crate::openpal3::loaders::stats::test_data_with_items(&[item]);
            let mut bag = InventoryState::default();
            bag.add_stack(6001, 1);
            let mut actors = std::array::from_fn(|_| None);
            let mut target = actor();
            if !at_cap {
                target.vitals.current.hp -= 50;
                target.vitals.current.mp -= 50;
            }
            actors[0] = Some(target);
            let mut battle = BattleState::new(actors, Opening::Normal, 1, 0);
            battle.set_game(game);
            let report = battle
                .resolve_player_item_with_notices(
                    0,
                    6001,
                    SpellTargets::Single(0),
                    &mut bag,
                    &data,
                    [true; ACTOR_SLOTS],
                    |_, _| allocated,
                )
                .unwrap();
            let cues = battle.take_packet_audio();
            assert_eq!(
                cues.iter().map(|cue| cue.name.as_str()).collect::<Vec<_>>(),
                expected.into_iter().collect::<Vec<_>>()
            );
            assert_eq!(
                report.targets[0].hp_change,
                if at_cap { 0 } else { i32::from(hp) }
            );
            assert!(battle.take_packet_audio().is_empty());
        }
    }
}

#[test]
fn packet_audio_distinguishes_setter_admission_from_authored_clear_bits() {
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(actor());
        let mut battle = BattleState::new(actors, Opening::Normal, 1, 0);
        battle.set_game(game);
        let mut apply = [0; 25];
        apply[0] = 1;
        apply[1] = 1; // Rejected because the first poison took effect.
        apply[5] = 1;
        apply[6] = 1;
        apply[19] = 1;
        apply[22] = 1; // Silently replaces Reflect.
        assert!(battle.apply_packet_conditions(0, &apply, false));
        let names = |battle: &mut BattleState| {
            battle
                .take_packet_audio()
                .into_iter()
                .map(|cue| cue.name)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            names(&mut battle),
            ["wd005", "wd021", "wd022", "wd016", "wd015"]
        );

        let mut clear = [0; 25];
        clear[0] = 2; // Hermit rejects it.
        clear[13] = 2;
        clear[14] = 2;
        clear[18] = 2;
        clear[19] = 2; // Hermit rejects the individual wd020.
        clear[22] = 2; // Hermit itself can be cleared.
        assert!(!battle.apply_packet_conditions(0, &clear, false));
        assert_eq!(names(&mut battle), ["wd020", "wd017", "wd017", "wd018"]);

        clear[13..19].fill(2);
        assert!(battle.apply_packet_conditions(0, &clear, false));
        assert_eq!(names(&mut battle), ["wd006", "wd020", "wd020", "wd019"]);
    }
}

#[test]
fn skill_prerequisites_admit_effective_stats_and_apply_native_costs() {
    use crate::openpal3::states::magic::MagicState;
    use fileformats::pal3::gdb::MagicDefinition;

    for prerequisite in 3..=8 {
        let mut skill = MagicDefinition {
            id: 5000 + prerequisite as u32,
            kind: 0,
            target_mode: 3,
            usable_by: [true; 5],
            prerequisite,
            prerequisite_value: 25,
            ..Default::default()
        };
        skill.resource_amounts[0] = -1;
        let data = crate::openpal3::loaders::stats::test_data_with_magic(&[skill.clone()]);
        let mut magic = MagicState::default();
        assert!(magic.learn(1, skill.id, &data));
        let mut actors = std::array::from_fn(|_| None);
        let mut source = actor();
        source.attributes.attack = 20;
        source.attributes.defense = 20;
        source.attributes.speed = 20;
        source.attributes.luck = 20;
        source.stat_modifiers.active = [true, false, true, false, true, false, true, false];
        source.favor = 25;
        source.experience = 25;
        source.battle_experience = 100;
        actors[1] = Some(source);
        actors[5] = Some(actor());
        let mut battle = BattleState::new(actors, Opening::Normal, 1, 0).with_party_magic(magic);
        assert!(super::super::spell_selection::skill_row_enabled(
            &battle, 1, &skill, None
        ));
        assert_eq!(
            battle.validate_player_skill(1, skill.id, SpellTargets::Single(5), None, &data),
            Ok(vec![5])
        );
        let before = *battle.rng();
        let mut unavailable = skill.clone();
        unavailable.prerequisite_value = 26;
        assert!(!super::super::spell_selection::skill_row_enabled(
            &battle,
            1,
            &unavailable,
            None
        ));
        let data_high =
            crate::openpal3::loaders::stats::test_data_with_magic(&[unavailable.clone()]);
        assert_eq!(
            battle.resolve_player_skill(
                1,
                unavailable.id,
                SpellTargets::Single(5),
                None,
                &data_high
            ),
            Err(SpellError::InsufficientMp)
        );
        assert_eq!(*battle.rng(), before);
        assert_eq!(battle.actor(1).unwrap().favor, 25);
        assert_eq!(battle.actor(1).unwrap().battle_experience, 100);
        battle
            .resolve_player_skill(1, skill.id, SpellTargets::Single(5), None, &data)
            .unwrap();
        let source = battle.actor(1).unwrap();
        match prerequisite {
            3 | 4 => {
                assert_eq!(source.attributes.attack, 20);
                assert_eq!(source.attributes.defense, 20);
            }
            5 => {
                assert_eq!(source.favor, 0);
                assert_eq!(battle.favor_delta(1), -25);
            }
            6 => {
                assert_eq!(source.experience, 25);
                assert_eq!(source.battle_experience, 75);
            }
            7 => {
                assert_eq!(source.attributes.speed, -5);
                assert_eq!(source.effective_speed(), -6);
                assert_eq!(battle.timeline().meter(1).unwrap().ready_rate, 246);
            }
            8 => assert_eq!(source.attributes.luck, -5),
            _ => unreachable!(),
        }
    }
}

#[test]
fn skill_prerequisite_favor_cost_honors_title_exclusions_and_clamps() {
    use crate::openpal3::states::magic::MagicState;
    use fileformats::pal3::gdb::MagicDefinition;

    let mut skill = MagicDefinition {
        id: 5005,
        kind: 0,
        target_mode: 3,
        usable_by: [true; 5],
        prerequisite: 5,
        prerequisite_value: 10,
        ..Default::default()
    };
    skill.resource_amounts[0] = -1;
    let data = crate::openpal3::loaders::stats::test_data_with_magic(&[skill]);
    for (game, source, excluded) in [
        (crate::GameType::PAL3, 4, true),
        (crate::GameType::PAL3A, 3, true),
        (crate::GameType::PAL3A, 4, true),
        (crate::GameType::PAL3, 3, false),
        (crate::GameType::PAL3A, 1, false),
    ] {
        let mut magic = MagicState::default();
        assert!(magic.learn(source as i32, 5005, &data));
        let mut actors = std::array::from_fn(|_| None);
        let mut caster = actor();
        caster.favor = 3;
        actors[source] = Some(caster);
        actors[5] = Some(actor());
        let mut battle = BattleState::new(actors, Opening::Normal, 1, 0).with_party_magic(magic);
        battle.set_game(game);
        assert_eq!(
            battle.validate_player_skill(source, 5005, SpellTargets::Single(5), None, &data),
            Err(SpellError::InsufficientMp)
        );
        battle.actors[source].as_mut().unwrap().favor = 10;
        battle
            .resolve_player_skill(source, 5005, SpellTargets::Single(5), None, &data)
            .unwrap();
        assert_eq!(
            battle.actor(source).unwrap().favor,
            if excluded { 10 } else { 0 }
        );
        assert_eq!(battle.favor_delta(source), if excluded { 0 } else { -10 });
    }
}

#[test]
fn special_items_27_and_28_preserve_native_noop_and_inventory_theft() {
    use crate::openpal3::states::inventory::InventoryState;
    use fileformats::pal3::gdb::ItemDefinition;
    let make = |id, use_kind| ItemDefinition {
        id,
        category: 1,
        use_context: 1,
        use_scope: 1,
        use_kind,
        amounts: [10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        ..Default::default()
    };
    let data = crate::openpal3::loaders::stats::test_data_with_items(&[
        make(6001, 0),
        make(6002, 27),
        make(6003, 28),
        ItemDefinition {
            id: 6004,
            category: 2,
            ..Default::default()
        },
    ]);
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let mut actors = std::array::from_fn(|_| None);
        let mut caster = actor();
        caster.vitals.current.hp = 500;
        actors[0] = Some(caster);
        actors[1] = Some(actor());
        let mut battle = BattleState::new(actors, Opening::Normal, 7, 200);
        battle.set_game(game);
        let mut bag = InventoryState::default();
        bag.add_stack(6004, 4);
        bag.add_stack(6002, 1);
        bag.add_stack(6003, 1);
        bag.add_stack(6001, 3);
        let before = *battle.rng();
        let report = battle
            .resolve_player_item(0, 6002, SpellTargets::Single(0), &mut bag, &data)
            .unwrap();
        assert!(report.stolen_player_items.is_empty());
        assert_eq!(report.targets[0].hp_change, 10);
        assert_eq!(*battle.rng(), before);
        assert_eq!(battle.money(), 200);
        let report = battle
            .resolve_player_item(0, 6003, SpellTargets::Single(0), &mut bag, &data)
            .unwrap();
        assert_eq!(report.stolen_player_items, [6004]);
        assert_eq!(
            bag.quantity(6004),
            if game == crate::GameType::PAL3A { 3 } else { 0 }
        );
        assert_eq!(bag.quantity(6001), 3);
        assert_eq!(battle.rng().draws(), 3);
        let mut empty = InventoryState::default();
        empty.add_stack(6003, 1);
        let report = battle
            .resolve_player_item(0, 6003, SpellTargets::Single(0), &mut empty, &data)
            .unwrap();
        assert!(report.stolen_player_items.is_empty());
        assert_eq!(battle.rng().draws(), 3);
    }
}

#[test]
fn combined_barrier_requirements_do_not_substitute_for_dying() {
    use fileformats::pal3::gdb::CombinedActionDefinition;
    let rule = CombinedActionDefinition {
        id: 505,
        action: 4301,
        roles: [106, 101, 104, 0],
        formations: [6, 1, 2, 0],
        weapons: [5, 2, 6, 0],
        conditions: [0, 20, 21, -1],
        ..Default::default()
    };
    for physical in [false, true] {
        for magical in [false, true] {
            for require_dying in [false, true] {
                let mut rule = rule.clone();
                if require_dying {
                    rule.conditions[1] = 23;
                }
                let data = crate::openpal3::loaders::stats::test_data_with_combined_actions(
                    crate::openpal3::loaders::stats::test_data(),
                    vec![rule.clone()],
                );
                let mut actors = std::array::from_fn(|_| None);
                for (member, slot) in [2, 0, 1].into_iter().enumerate() {
                    let mut actor = actor();
                    actor.role_id = Some(rule.roles[member]);
                    actor.formation = i32::from(rule.formations[member]);
                    actor.weapon_subtype = rule.weapons[member];
                    actors[slot] = Some(actor);
                }
                actors[0].as_mut().unwrap().physical_barrier = physical;
                actors[1].as_mut().unwrap().magic_barrier = magical;
                let battle = BattleState::new(actors, Opening::PartyReady, 1, 0)
                    .with_combined_actions(&data);
                assert_eq!(
                    battle.unsupported_action_redirect(2, 4301),
                    (magical && physical && !require_dying).then_some(505),
                    "physical={physical} magical={magical} require_dying={require_dying}",
                );
            }
        }
    }
}

#[test]
fn invalid_and_unsupported_actions_leave_everything_unchanged() {
    let mut actors = std::array::from_fn(|_| None);
    actors[0] = Some(actor());
    let mut enemy = actor();
    enemy.normal_attack = 914;
    actors[5] = Some(enemy);
    let mut battle = BattleState::new(actors, Opening::Normal, 1, 200);
    let rng = *battle.rng();
    assert_eq!(
        battle.resolve_physical(11, 0),
        Err(AttackError::InvalidActor)
    );
    assert_eq!(
        battle.resolve_physical(0, 1),
        Err(AttackError::InvalidTarget)
    );
    assert_eq!(
        battle.resolve_physical(5, 0),
        Err(AttackError::UnsupportedOnHitEffect)
    );
    assert_eq!(*battle.rng(), rng);
    assert_eq!(battle.actor(0).unwrap().vitals.current.hp, 10000);
    assert_eq!(battle.money(), 200);
}

#[test]
fn enemy_attack_914_steals_native_inventory_stack_like_4f2202() {
    use crate::openpal3::states::inventory::InventoryState;
    use fileformats::pal3::gdb::ItemDefinition;
    let non_recovery = ItemDefinition {
        id: 6001,
        category: 2,
        ..Default::default()
    };
    let mut recovery = ItemDefinition {
        id: 6002,
        category: 1,
        ..Default::default()
    };
    recovery.amounts[0] = 50;
    let data = crate::openpal3::loaders::stats::test_data_with_items(&[non_recovery, recovery]);

    let mut actors = std::array::from_fn(|_| None);
    actors[0] = Some(actor());
    let mut enemy = actor();
    enemy.normal_attack = 914;
    // High luck guarantees the mode-4 proc roll succeeds.
    enemy.attributes.luck = 1000;
    actors[5] = Some(enemy);

    // With only non-category-0x0e items, 914 steals nothing and leaves the bag intact.
    let mut bag_no_0e = InventoryState::default();
    bag_no_0e.add_stack(6001, 5);
    let mut battle_no_0e = BattleState::new(actors.clone(), Opening::Normal, 7, 200);
    let rep_none = battle_no_0e
        .resolve_physical_with_inventory(5, 0, &mut bag_no_0e, &data)
        .unwrap();
    assert_eq!(rep_none.stolen_player_item, None);
    assert_eq!(bag_no_0e.quantity(6001), 5);

    // With 1 category-0x0e item at index 1, count == 1 so `rng % 1 == 0`:
    // native 0x4f2276 calls GetItem(0) on m_inventory and removes stack 0 (6001) completely.
    let mut bag = InventoryState::default();
    bag.add_stack(6001, 5);
    bag.add_stack(6002, 3);
    let mut battle = BattleState::new(actors, Opening::Normal, 7, 200);
    let rep = battle
        .resolve_physical_with_inventory(5, 0, &mut bag, &data)
        .unwrap();
    assert_eq!(rep.stolen_player_item, Some(6001));
    assert!(!bag.contains(6001));
    assert_eq!(bag.quantity(6002), 3);
}

#[test]
fn must_fail_restores_only_the_final_enemy_slot_before_lethal_cleanup() {
    let mut actors = std::array::from_fn(|_| None);
    actors[0] = Some(actor());
    for slot in [9, 10] {
        let mut enemy = actor();
        enemy.vitals.current.hp = 1;
        enemy.vitals.defending = slot == 10;
        actors[slot] = Some(enemy);
    }
    let mut battle = BattleState::new(actors, Opening::Normal, 1, 0);
    battle.set_must_fail(true);
    battle.set_poison(10, 0, true).unwrap();
    assert_eq!(battle.resolve_physical(0, 10).unwrap().hp_change, 9999);
    assert_eq!(battle.actor(10).unwrap().vitals.current.hp, 10000);
    assert!(battle.actor(10).unwrap().vitals.defending);
    assert!(battle.actor(10).unwrap().poison.active[0]);
    assert_eq!(battle.resolve_physical(0, 9).unwrap().hp_change, -1);
    assert_eq!(battle.actor(9).unwrap().vitals.current.hp, 0);
}

#[test]
fn pal3a_role_7412_title_credits_hp_mutations_until_normalized_or_removed() {
    let mut actors = std::array::from_fn(|_| None);
    for (slot, role_id) in [(5, 7412), (6, 7412), (7, 7411), (8, 7412)] {
        let mut enemy = actor();
        enemy.role_id = Some(role_id);
        enemy.vitals.current.hp = 10;
        enemy.vitals.removed = slot == 8;
        actors[slot] = Some(enemy);
    }
    let mut battle = BattleState::new(actors, Opening::Normal, 1, 0);
    battle.set_game(crate::GameType::PAL3A);

    battle.apply_hp(5, -9, 0);
    battle.apply_death_condition(6, 0);
    battle.apply_hp(7, -10, 0);
    battle.apply_hp(8, -10, 0);
    assert_eq!(battle.take_role_7412_zero_hp_events(), 0);

    battle.apply_hp(5, -1, 0);
    battle.apply_hp(5, 0, 0);
    // The setter itself did not count, but an HP mutation before normalization does.
    battle.apply_hp(6, 0, 0);
    assert_eq!(battle.take_role_7412_zero_hp_events(), 3);

    assert!(battle.normalize_resources()[5]);
    battle.apply_hp(5, 0, 0);
    battle.set_game(crate::GameType::PAL3);
    battle.actor_mut_for_test(5).unwrap().vitals.enabled = true;
    battle.apply_hp(5, 0, 0);
    assert_eq!(battle.take_role_7412_zero_hp_events(), 0);
}

#[test]
fn death_credit_tracks_reflection_and_completed_hp_mutations_not_disabled_clears() {
    let mut actors = std::array::from_fn(|_| None);
    let mut party = actor();
    party.reflect = true;
    actors[0] = Some(party);
    let mut enemy = actor();
    enemy.vitals.current.hp = 1;
    actors[5] = Some(enemy);
    let mut battle = BattleState::new(actors, Opening::Normal, 1, 0);
    battle.timeline_mut().advance_to(1.0, [true; ACTOR_SLOTS]);
    assert!(battle.resolve_physical(5, 0).unwrap().reflected);
    assert_eq!(battle.take_deaths(), std::array::from_fn(|slot| slot == 5));
    assert_eq!(
        battle.actor(5).unwrap().death_credit,
        Some(DeathCredit {
            source: 0,
            time: 1.0
        })
    );
    battle.set_poison(5, 0, true).unwrap();
    battle.timeline_mut().advance_to(2.0, [true; ACTOR_SLOTS]);
    battle.apply_hp(5, 0, -1);
    assert!(battle.take_deaths()[5]);
    assert_eq!(
        battle.actor(5).unwrap().death_credit,
        Some(DeathCredit {
            source: -1,
            time: 2.0
        })
    );
    assert!(
        !battle
            .actor(5)
            .unwrap()
            .poison
            .active
            .iter()
            .any(|&value| value)
    );
    assert!(battle.normalize_resources()[5]);
    battle.set_poison(5, 0, true).unwrap();
    battle.apply_hp(5, 0, 0);
    assert_eq!(battle.take_deaths(), [false; ACTOR_SLOTS]);
    assert_eq!(
        battle.actor(5).unwrap().death_credit,
        Some(DeathCredit {
            source: -1,
            time: 2.0
        })
    );
    assert!(battle.actor(5).unwrap().poison.active[0]);
}

#[test]
fn resource_update_disables_zero_hp_without_removing_or_reviving_actors() {
    let mut actors = std::array::from_fn(|_| None);
    let mut enemy = actor();
    enemy.vitals.current = Resources {
        hp: -1,
        qi: -1,
        mp: 20000,
    };
    enemy.death_credit = Some(DeathCredit {
        source: 0,
        time: 1.0,
    });
    actors[5] = Some(enemy);
    let mut disabled = actor();
    disabled.vitals.enabled = false;
    disabled.vitals.removed = true;
    actors[10] = Some(disabled);
    let mut battle = BattleState::new(actors, Opening::Normal, 1, 0);
    assert_eq!(
        battle.normalize_resources(),
        std::array::from_fn(|slot| slot == 5)
    );
    let enemy = battle.actor(5).unwrap();
    assert_eq!(
        (
            enemy.vitals.current.hp,
            enemy.vitals.current.qi,
            enemy.vitals.current.mp
        ),
        (0, 0, 20000)
    );
    assert!(!enemy.vitals.removed);
    assert_eq!(
        enemy.death_credit,
        Some(DeathCredit {
            source: 0,
            time: 1.0
        })
    );
    assert!(!battle.actor(10).unwrap().vitals.enabled);
    assert!(battle.actor(10).unwrap().vitals.removed);
    assert_eq!(battle.normalize_resources(), [false; ACTOR_SLOTS]);
    assert_eq!(battle.take_deaths(), [false; ACTOR_SLOTS]);
}

#[test]
#[ignore = "requires PAL3_DEATH_ALPHA_ORACLE from the original executable"]
fn fatal_presentation_requests_match_original_hp_mutations() {
    let oracle: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_DEATH_ALPHA_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    for case in oracle["mutations"].as_array().unwrap() {
        let slot = case["source"].as_u64().unwrap() as usize;
        let mut actor = PhysicalActor::new(
            1,
            Attributes {
                hp: 100,
                ..Default::default()
            },
            Resources {
                hp: case["hp"].as_i64().unwrap() as i32,
                ..Default::default()
            },
        );
        actor.vitals.enabled = case["enabled"].as_bool().unwrap();
        actor.vitals.removed = case["removed"].as_bool().unwrap();
        actor.vitals.invulnerable = case["invulnerable"].as_bool().unwrap();
        let mut actors = std::array::from_fn(|_| None);
        actors[slot] = Some(actor);
        let mut battle = BattleState::new(actors, Opening::Normal, 1, 0);
        battle.apply_hp(slot, case["delta"].as_i64().unwrap() as i32, -1);
        assert_eq!(
            battle.actor(slot).unwrap().vitals.current.hp,
            case["hp_after"].as_i64().unwrap() as i32,
            "{case}"
        );
        let reset = !case["requests"].as_array().unwrap().is_empty();
        assert_eq!(
            battle.take_deaths(),
            std::array::from_fn(|index| index == slot && reset),
            "{case}"
        );
        assert_eq!(battle.take_deaths(), [false; ACTOR_SLOTS]);
    }
}

#[test]
#[ignore = "requires PAL3_DEATH_UPDATE_ORACLE"]
fn resource_update_matches_original_zero_hp_normalization() {
    use serde::Deserialize;

    #[derive(Deserialize)]
    struct Snapshot {
        current: [i32; 3],
        enabled: bool,
        removed: bool,
    }
    #[derive(Deserialize)]
    struct Case {
        slot: usize,
        current: [i32; 3],
        enabled: bool,
        removed: bool,
        result: Snapshot,
    }
    #[derive(Deserialize)]
    struct Oracle {
        cases: Vec<Case>,
    }
    let oracle: Oracle = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_DEATH_UPDATE_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    assert!(!oracle.cases.is_empty());
    for case in oracle.cases {
        let mut actors = std::array::from_fn(|_| None);
        let mut actor = actor();
        actor.vitals.maximum = Resources {
            hp: 100,
            qi: 100,
            mp: 100,
        };
        actor.vitals.current = Resources {
            hp: case.current[0],
            qi: case.current[1],
            mp: case.current[2],
        };
        actor.vitals.enabled = case.enabled;
        actor.vitals.removed = case.removed;
        actors[case.slot] = Some(actor);
        let mut battle = BattleState::new(actors, Opening::Normal, 1, 0);
        assert_eq!(
            battle.normalize_resources(),
            std::array::from_fn(|slot| {
                slot == case.slot && case.enabled && !case.result.enabled
            })
        );
        let actor = battle.actor(case.slot).unwrap();
        assert_eq!(
            [
                actor.vitals.current.hp,
                actor.vitals.current.qi,
                actor.vitals.current.mp
            ],
            case.result.current
        );
        assert_eq!(actor.vitals.enabled, case.result.enabled);
        assert_eq!(actor.vitals.removed, case.result.removed);
        assert_eq!(battle.normalize_resources(), [false; ACTOR_SLOTS]);
    }
}

#[test]
fn hits_cancel_preparation_and_lethal_damage_resets_the_meter() {
    let mut actors = std::array::from_fn(|_| None);
    actors[0] = Some(actor());
    let mut enemy = actor();
    enemy.vitals.current.hp = 1;
    actors[5] = Some(enemy);
    let mut battle = BattleState::new(actors, Opening::Normal, 1, 200);
    battle.timeline_mut().begin_action(5, 35);
    let report = battle.resolve_physical(0, 5).unwrap();
    assert_eq!(report.outcome, AttackOutcome::Hit);
    assert_eq!(report.hp_change, -1);
    assert_eq!(battle.actor(5).unwrap().vitals.current.hp, 0);
    let meter = battle.timeline().meter(5).unwrap();
    assert_eq!((meter.ready, meter.action, meter.preparing), (0, 0, false));
}

#[test]
fn reflection_redirects_damage_without_interrupting_or_charging_the_defender() {
    let mut actors = std::array::from_fn(|_| None);
    actors[0] = Some(actor());
    let mut enemy = actor();
    enemy.reflect = true;
    actors[5] = Some(enemy);
    let mut battle = BattleState::new(actors, Opening::Normal, 1, 200);
    battle.timeline_mut().begin_action(5, 35);
    let report = battle.resolve_physical(0, 5).unwrap();
    assert_eq!(report.outcome, AttackOutcome::Hit);
    assert!(report.reflected && report.hp_change < 0);
    assert_eq!(report.recipient, Some(0));
    assert_eq!(battle.actor(5).unwrap().vitals.current.hp, 10000);
    assert_eq!(battle.actor(5).unwrap().vitals.current.qi, 0);
    assert!(battle.timeline().meter(5).unwrap().preparing);
}

#[test]
fn ordinary_on_hit_rng_uses_the_victim_not_other_party_members() {
    let mut actors = std::array::from_fn(|_| None);
    actors[0] = Some(actor());
    actors[5] = Some(actor());
    let mut baseline = BattleState::new(actors.clone(), Opening::Normal, 0, 200);
    let mut other = actor();
    other.level = 40;
    other.attributes.luck = 0;
    actors[1] = Some(other);
    let mut expanded = BattleState::new(actors, Opening::Normal, 0, 200);
    baseline.rng = CombatRng::new(0);
    expanded.rng = CombatRng::new(0);
    assert_eq!(
        baseline.resolve_physical(5, 0).unwrap(),
        expanded.resolve_physical(5, 0).unwrap()
    );
    assert_eq!(baseline.rng(), expanded.rng());
}

#[test]
fn unsupported_equipment_on_either_participant_rejects_before_damage_or_rng() {
    for guarded in [0, 5] {
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(actor());
        actors[5] = Some(actor());
        actors[guarded].as_mut().unwrap().unsupported_equipment = true;
        let mut battle = BattleState::new(actors, Opening::PartyReady, 6, 200);
        let before = *battle.rng();
        assert_eq!(
            battle.resolve_physical(0, 5),
            Err(AttackError::UnsupportedEquipment)
        );
        assert_eq!(
            battle.resolve_physical(5, 0),
            Err(AttackError::UnsupportedEquipment)
        );
        assert_eq!(*battle.rng(), before);
        assert_eq!(battle.actor(0).unwrap().vitals.current.hp, 10000);
        assert_eq!(battle.actor(5).unwrap().vitals.current.hp, 10000);
    }
}

#[test]
fn special_skills_and_prerequisites_match_native_hooks() {
    use crate::openpal3::states::{inventory::InventoryState, magic::MagicState};
    use fileformats::pal3::gdb::MagicDefinition;

    let make_skill = |id: u32, target_mode: u8, hp_amt: i16, prereq: i32, prereq_val: i32| {
        let mut m = MagicDefinition {
            id,
            name: format!("skill_{id:x}"),
            kind: 0,
            usable_by: [true; 5],
            target_mode,
            prerequisite: prereq,
            prerequisite_value: prereq_val,
            ..Default::default()
        };
        m.resource_amounts[0] = hp_amt;
        m
    };
    let data = crate::openpal3::loaders::stats::test_data_with_magic(&[
        make_skill(0x1005, 3, 0, -1, 0),       // steal
        make_skill(0x1006, 1, 0, 10, 0),       // 洒金笺 (level*2 + 40 HP heal, money cost)
        make_skill(0x1069, 3, -100, -1, 0),    // HP lifesteal (50% of actual HP lost)
        make_skill(0x10d0, 3, -80, -1, 0),     // MP drain (abs(hp_change))
        make_skill(0x10d1, 3, -200, 10, 1000), // 倾国银弹波 (1000 money cost)
        make_skill(0x10f0, 3, -50, 16, 1),     // prereq 16 (item 0x17e1)
        make_skill(0x1132, 3, -50, -1, 0),     // 4-turn HP drain (5%/10%/15%/0%) to slot 3
    ]);
    let mut magic = MagicState::default();
    for id in [0x1005, 0x1006, 0x1069, 0x10d0, 0x10d1, 0x10f0, 0x1132] {
        assert!(magic.learn(0, id, &data));
    }

    let mut actors = std::array::from_fn(|_| None);
    let mut hero = PhysicalActor::new(
        10,
        Attributes {
            hp: 500,
            qi: 100,
            mp: 200,
            ..Default::default()
        },
        Resources {
            hp: 200,
            qi: 100,
            mp: 20,
        },
    );
    hero.level = 10;
    actors[0] = Some(hero);
    let mut enemy = PhysicalActor::new(
        1,
        Attributes {
            hp: 1000,
            ..Default::default()
        },
        Resources {
            hp: 1000,
            qi: 0,
            mp: 0,
        },
    );
    enemy.steal_pool = StealPool {
        money: 50,
        item_id: 6001,
        item_count: 3,
    };
    actors[5] = Some(enemy);

    let mut zixuan = PhysicalActor::new(
        10,
        Attributes {
            hp: 500,
            ..Default::default()
        },
        Resources {
            hp: 100,
            qi: 0,
            mp: 0,
        },
    );
    zixuan.level = 10;
    actors[3] = Some(zixuan);
    let mut battle = BattleState::new(actors, Opening::PartyReady, 1, 1500).with_party_magic(magic);

    // 0x1132 arms 4-turn HP drain (5%/10%/15%/0% of target max HP) healing slot 3.
    battle
        .resolve_player_skill(0, 0x1132, SpellTargets::Single(5), None, &data)
        .unwrap();
    assert!(battle.actor(5).unwrap().drain_active);
    assert_eq!(battle.actor(5).unwrap().drain_ticks, 0);
    let enemy_hp_after_cast = battle.actor(5).unwrap().vitals.current.hp;
    // Tick 1: -5% of 1000 = -50, slot 3 +50 (100 -> 150).
    battle.process_poison_turn(5).unwrap();
    assert_eq!(
        battle.actor(5).unwrap().vitals.current.hp,
        enemy_hp_after_cast - 50
    );
    assert_eq!(battle.actor(3).unwrap().vitals.current.hp, 150);
    assert!(battle.actor(5).unwrap().drain_active);
    // Tick 2: -10% of 1000 = -100, slot 3 +100 (150 -> 250).
    battle.process_poison_turn(5).unwrap();
    assert_eq!(
        battle.actor(5).unwrap().vitals.current.hp,
        enemy_hp_after_cast - 150
    );
    assert_eq!(battle.actor(3).unwrap().vitals.current.hp, 250);
    assert!(battle.actor(5).unwrap().drain_active);
    // Tick 3: -15% of 1000 = -150, slot 3 +150 (250 -> 400).
    battle.process_poison_turn(5).unwrap();
    assert_eq!(
        battle.actor(5).unwrap().vitals.current.hp,
        enemy_hp_after_cast - 300
    );
    assert_eq!(battle.actor(3).unwrap().vitals.current.hp, 400);
    assert!(battle.actor(5).unwrap().drain_active);
    // Tick 4: 0% delta and deactivates (+0x56e = 0).
    battle.process_poison_turn(5).unwrap();
    assert_eq!(
        battle.actor(5).unwrap().vitals.current.hp,
        enemy_hp_after_cast - 300
    );
    assert_eq!(battle.actor(3).unwrap().vitals.current.hp, 400);
    assert!(!battle.actor(5).unwrap().drain_active);
    assert_eq!(battle.actor(5).unwrap().drain_ticks, 4);
    // Tick 5: inactive, no further drain.
    battle.process_poison_turn(5).unwrap();
    assert_eq!(
        battle.actor(5).unwrap().vitals.current.hp,
        enemy_hp_after_cast - 300
    );
    assert_eq!(battle.actor(3).unwrap().vitals.current.hp, 400);
    assert_eq!(battle.actor(5).unwrap().drain_ticks, 4);

    // 0x1005 steals money + item from enemy steal_pool.
    let rep = battle
        .resolve_player_skill(0, 0x1005, SpellTargets::Single(5), None, &data)
        .unwrap();
    assert!(rep.money_change > 0 && rep.money_change <= 50);
    assert_eq!(rep.stolen_items.len(), 1);
    assert_eq!(rep.stolen_items[0].0, 6001);
    assert!((1..=3).contains(&rep.stolen_items[0].1));
    assert_eq!(rep.steal_outcomes, [StealOutcome::Success]);

    use StealOutcome::{Empty, Success};
    for (money, item_count, outcome) in [(1, 0, Success), (0, 1, Success), (0, 0, Empty)] {
        battle.actor_mut_for_test(5).unwrap().steal_pool = StealPool {
            money,
            item_id: 6001,
            item_count,
        };
        let report = battle
            .resolve_player_skill(0, 0x1005, SpellTargets::Single(5), None, &data)
            .unwrap();
        assert_eq!(report.steal_outcomes, [outcome]);
    }

    // 0x1006 heals by slot0.level * 2 + 40 = 60 and deducts 60 money.
    let money_before = battle.money();
    let rep = battle
        .resolve_player_skill(0, 0x1006, SpellTargets::Single(0), None, &data)
        .unwrap();
    assert_eq!(rep.targets[0].hp_change, 60);
    assert_eq!(rep.money_change, -60);
    assert!(rep.steal_outcomes.is_empty());
    assert_eq!(battle.money(), money_before - 60);
    assert_eq!(battle.actor(0).unwrap().vitals.current.hp, 260);

    // 0x1069 heals caster by 50% of actual HP lost by target.
    let hp_before = battle.actor(0).unwrap().vitals.current.hp;
    let rep = battle
        .resolve_player_skill(0, 0x1069, SpellTargets::Single(5), None, &data)
        .unwrap();
    let dmg = -rep.targets[0].hp_change;
    assert_eq!(rep.source_hp_change, dmg / 2);
    assert_eq!(
        battle.actor(0).unwrap().vitals.current.hp,
        hp_before + dmg / 2
    );

    // 0x10d0 drains abs(hp_change) MP to caster.
    let mp_before = battle.actor(0).unwrap().vitals.current.mp;
    let rep = battle
        .resolve_player_skill(0, 0x10d0, SpellTargets::Single(5), None, &data)
        .unwrap();
    assert_eq!(rep.source_mp_change, rep.targets[0].hp_change.abs());
    assert_eq!(
        battle.actor(0).unwrap().vitals.current.mp,
        mp_before + rep.targets[0].hp_change.abs()
    );

    // 0x10d1 deducts 1000 money; fails once money < 1000.
    let money_before = battle.money();
    let rep = battle
        .resolve_player_skill(0, 0x10d1, SpellTargets::Single(5), None, &data)
        .unwrap();
    assert_eq!(rep.money_change, -1000);
    assert_eq!(battle.money(), money_before - 1000);
    assert_eq!(
        battle.validate_player_skill(0, 0x10d1, SpellTargets::Single(5), None, &data),
        Err(SpellError::InsufficientMp)
    );

    // Prerequisite 16 requires item 0x17e1 and reports consumed_item_id.
    let mut inv = InventoryState::default();
    assert_eq!(
        battle.validate_player_skill(0, 0x10f0, SpellTargets::Single(5), Some(&inv), &data),
        Err(SpellError::InsufficientMp)
    );
    inv.add_stack(0x17e1, 1);
    let mut notices = Vec::new();
    let rep = battle
        .resolve_player_skill_with_notices(
            0,
            0x10f0,
            SpellTargets::Single(5),
            Some(&inv),
            &data,
            [true; ACTOR_SLOTS],
            |slot, notice| {
                notices.push((slot, notice));
                true
            },
        )
        .unwrap();
    assert_eq!(rep.consumed_item_id, Some(0x17e1));
    assert!(notices.iter().any(|&(slot, notice)| {
        slot == 0
            && notice.kind
                == crate::openpal3::combat::resource_feedback::FeedbackKind::Witch { amount: 1 }
            && (notice.duration - 3.5).abs() < 1e-6
    }));
}

#[test]
fn protect_interception_redirects_enemy_melee_and_grants_favor() {
    let mut actors = std::array::from_fn(|_| None);
    let mut hero = PhysicalActor::new(
        10,
        Attributes {
            hp: 200,
            qi: 100,
            mp: 100,
            attack: 60,
            defense: 10,
            speed: 20,
            luck: 5,
            elements: [0; 5],
        },
        Resources {
            hp: 150,
            qi: 0,
            mp: 50,
        },
    );
    hero.formation = 6;
    let mut heroine = PhysicalActor::new(
        10,
        Attributes {
            hp: 200,
            qi: 100,
            mp: 100,
            attack: 40,
            defense: 10,
            speed: 1,
            luck: 1,
            elements: [0; 5],
        },
        Resources {
            hp: 20, // <= 10% of 200
            qi: 0,
            mp: 50,
        },
    );
    heroine.favor = 50;
    let enemy = PhysicalActor::new(
        10,
        Attributes {
            hp: 200,
            qi: 100,
            mp: 100,
            attack: 120,
            defense: 10,
            speed: 50,
            luck: 5,
            elements: [0; 5],
        },
        Resources {
            hp: 200,
            qi: 0,
            mp: 0,
        },
    );
    actors[0] = Some(hero);
    actors[1] = Some(heroine);
    actors[5] = Some(enemy);
    let mut battle = BattleState::new(actors, Opening::Normal, 7, 100);
    battle.set_protect_target(Some(1));
    assert!(battle.can_protect_role(1));

    // Enemy melee targeting slot 1 is intercepted by slot 0 and grants +1 favor.
    let report = battle.resolve_physical(5, 1).unwrap();
    assert_eq!(report.outcome, AttackOutcome::Hit);
    assert!(report.protected);
    assert_eq!(report.recipient, Some(0));
    assert!(report.hp_change < 0);
    assert_eq!(
        battle.actor(0).unwrap().vitals.current.hp,
        150 + report.hp_change
    );
    assert_eq!(battle.actor(1).unwrap().vitals.current.hp, 20);
    assert_eq!(battle.actor(1).unwrap().favor, 51);
    assert_eq!(battle.favor_delta(1), 1);

    // Once slot 0 drops below 50% HP, Protect no longer intercepts.
    battle.actors[0].as_mut().unwrap().vitals.current.hp = 99;
    assert!(!battle.can_protect_role(1));
    let report2 = battle.resolve_physical(5, 1).unwrap();
    assert_eq!(report2.outcome, AttackOutcome::Hit);
    assert!(!report2.protected);
    assert_eq!(report2.recipient, Some(1));
    assert_eq!(battle.actor(0).unwrap().vitals.current.hp, 99);
    assert_eq!(battle.favor_delta(1), 1);
}

#[test]
fn unsupported_weapon_proc_blocks_its_owner_attack_not_incoming_damage() {
    let mut actors = std::array::from_fn(|_| None);
    let mut party = actor();
    party.unsupported_weapon_on_hit = true;
    actors[0] = Some(party);
    actors[5] = Some(actor());
    let mut battle = BattleState::new(actors, Opening::PartyReady, 6, 200);
    let before = *battle.rng();
    assert_eq!(
        battle.resolve_physical(0, 5),
        Err(AttackError::UnsupportedOnHitEffect)
    );
    assert_eq!(*battle.rng(), before);
    assert!(battle.resolve_physical(5, 0).unwrap().hp_change < 0);
}

#[test]
fn revive_spells_items_and_skills_restore_dead_allies_and_noop_living() {
    use crate::openpal3::states::inventory::InventoryState;
    use crate::openpal3::states::magic::MagicState;
    use fileformats::pal3::gdb::{ItemDefinition, MagicDefinition};

    let make_actor = |hp: i32, max_hp: i32, speed: i32| {
        PhysicalActor::new(
            10,
            Attributes {
                hp: max_hp,
                qi: 100,
                mp: 200,
                attack: 40,
                defense: 10,
                speed,
                luck: 5,
                elements: [0; 5],
            },
            Resources {
                hp,
                qi: 100,
                mp: 200,
            },
        )
    };

    let mut actors = std::array::from_fn(|_| None);
    actors[0] = Some(make_actor(150, 200, 20));
    actors[1] = Some(make_actor(0, 200, 15));
    actors[5] = Some(make_actor(100, 100, 10));

    let mut revive_item = ItemDefinition::default();
    revive_item.id = 6301;
    revive_item.name = "revive_item".to_owned();
    revive_item.category = 1;
    revive_item.use_scope = 1;
    revive_item.use_context = 1;
    revive_item.amounts[0] = 100;
    revive_item.conditions[24] = 2;

    let mut normal_heal_item = ItemDefinition::default();
    normal_heal_item.id = 6302;
    normal_heal_item.name = "heal_item".to_owned();
    normal_heal_item.category = 1;
    normal_heal_item.use_scope = 1;
    normal_heal_item.use_context = 1;
    normal_heal_item.amounts[0] = 100;

    let mut revive_spell = MagicDefinition::default();
    revive_spell.id = 5301;
    revive_spell.name = "revive_spell".to_owned();
    revive_spell.kind = 1;
    revive_spell.target_mode = 1;
    revive_spell.usable_by = [true; 5];
    revive_spell.mp_cost = 10;
    revive_spell.prerequisite = -1;
    revive_spell.resource_amounts[0] = 50;
    revive_spell.resource_modes[0] = 1; // +50% max HP
    revive_spell.conditions[24] = 2;
    revive_spell.elements[0] = true;

    let mut group_revive_spell = MagicDefinition::default();
    group_revive_spell.id = 5302;
    group_revive_spell.name = "group_revive".to_owned();
    group_revive_spell.kind = 1;
    group_revive_spell.target_mode = 2;
    group_revive_spell.usable_by = [true; 5];
    group_revive_spell.mp_cost = 20;
    group_revive_spell.prerequisite = -1;
    group_revive_spell.resource_amounts[0] = 40;
    group_revive_spell.conditions[24] = 2;
    group_revive_spell.elements[0] = true;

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

    let data = crate::openpal3::loaders::stats::test_data_with_combat_items(
        &[],
        &[revive_spell, group_revive_spell, revive_skill],
        &[revive_item, normal_heal_item],
    );

    let mut magic = MagicState::default();
    magic.learn(0, 5301, &data);
    magic.learn(0, 5302, &data);
    magic.learn(0, 0x1030, &data);

    let mut battle = BattleState::new(actors, Opening::Normal, 1, 100).with_party_magic(magic);
    // Simulate real death transition (`normalize_resources` sets `vitals.enabled = false`).
    battle.normalize_resources();
    assert!(!battle.actor(1).unwrap().vitals.enabled);
    battle.actors[1].as_mut().unwrap().poison.active[0] = true;
    battle.actors[1]
        .as_mut()
        .unwrap()
        .stat_modifiers
        .set(0, true, false);
    battle.timeline_mut().set_progress(1, 500, 0, false);
    battle.timeline_mut().set_progress(0, 750, 0, false);

    let mut inv = InventoryState::default();
    inv.add_stack(6301, 2);
    inv.add_stack(6302, 2);

    // Non-revive heal item cannot target a dead ally.
    assert_eq!(
        battle.validate_player_item(0, 6302, SpellTargets::Single(1), &inv, &data),
        Err(SpellError::InvalidTarget)
    );

    // 1. Revive item restores dead ally, clears poison/modifiers, resets ATB to 0.
    let report = battle
        .resolve_player_item(0, 6301, SpellTargets::Single(1), &mut inv, &data)
        .unwrap();
    assert_eq!(report.targets[0].hp_change, 100);
    assert_eq!(
        battle
            .take_packet_audio()
            .into_iter()
            .map(|cue| cue.name)
            .collect::<Vec<_>>(),
        ["wd004", "wd001"],
        "the admitted condition clear precedes the HP recovery cue"
    );
    let ally = battle.actor(1).unwrap();
    assert!(ally.vitals.enabled);
    assert_eq!(ally.vitals.current.hp, 100);
    assert!(!ally.poison.active[0]);
    assert_eq!(ally.stat_modifiers, StatModifiers::default());
    assert_eq!(battle.timeline().meter(1).unwrap().ready, 0);

    // Kill ally again and test single-target percentage revive spell (+50% of 200 = 100).
    battle.actors[1].as_mut().unwrap().vitals.current.hp = 0;
    battle.normalize_resources();
    battle.timeline_mut().set_progress(1, 400, 0, false);
    let spell_report = battle
        .resolve_player_spell(0, 5301, SpellTargets::Single(1), [true; ACTOR_SLOTS], &data)
        .unwrap();
    assert!(spell_report.targets[0].hp_change >= 100);
    assert!(battle.actor(1).unwrap().vitals.enabled);
    assert_eq!(
        battle.actor(1).unwrap().vitals.current.hp,
        spell_report.targets[0].hp_change
    );
    assert_eq!(battle.timeline().meter(1).unwrap().ready, 0);
    assert_eq!(battle.take_packet_audio()[0].name, "wd004");

    // Kill ally again and test group revive spell: revives slot 1, heals slot 0,
    // and preserves living slot 0's ATB progress (native 0x4f44b2 no-op on living roles).
    battle.actors[1].as_mut().unwrap().vitals.current.hp = 0;
    battle.normalize_resources();
    battle.timeline_mut().set_progress(1, 600, 0, false);
    battle.timeline_mut().set_progress(0, 750, 0, false);
    let mut group = [false; ACTOR_SLOTS];
    group[0] = true;
    group[1] = true;
    let group_report = battle
        .resolve_player_spell(
            0,
            5302,
            SpellTargets::Group(group),
            [true; ACTOR_SLOTS],
            &data,
        )
        .unwrap();
    assert_eq!(group_report.targets.len(), 2);
    assert!(battle.actor(1).unwrap().vitals.enabled);
    assert!(group_report.targets[1].hp_change >= 40);
    assert_eq!(
        battle.actor(1).unwrap().vitals.current.hp,
        group_report.targets[1].hp_change
    );
    assert_eq!(battle.timeline().meter(1).unwrap().ready, 0);
    assert_eq!(
        battle.actor(0).unwrap().vitals.current.hp,
        150 + group_report.targets[0].hp_change
    );
    assert_eq!(battle.timeline().meter(0).unwrap().ready, 750);
    assert_eq!(
        battle
            .take_packet_audio()
            .iter()
            .filter(|cue| cue.name == "wd004")
            .count(),
        1,
        "the living group target must not request wd004"
    );

    // Kill ally again and test revive skill (+80 HP).
    battle.actors[1].as_mut().unwrap().vitals.current.hp = 0;
    battle.normalize_resources();
    battle.timeline_mut().set_progress(1, 300, 0, false);
    let skill_report = battle
        .resolve_player_skill(0, 0x1030, SpellTargets::Single(1), Some(&inv), &data)
        .unwrap();
    assert!(skill_report.targets[0].hp_change >= 80);
    assert!(battle.actor(1).unwrap().vitals.enabled);
    assert_eq!(
        battle.actor(1).unwrap().vitals.current.hp,
        skill_report.targets[0].hp_change
    );
    assert_eq!(battle.timeline().meter(1).unwrap().ready, 0);
    assert_eq!(battle.take_packet_audio()[0].name, "wd004");
}

#[test]
fn revive_cue_requires_a_disabled_slot_and_an_admitted_clear() {
    let mut actors = std::array::from_fn(|_| None);
    actors[0] = Some(actor());
    let mut battle = BattleState::new(actors, Opening::Normal, 1, 0);
    let target = battle.actors[0].as_mut().unwrap();
    target.vitals.current.hp = 0;
    assert!(target.vitals.enabled);
    assert!(battle.revive_dead_actor(0));
    assert!(battle.take_packet_audio().is_empty());

    battle.normalize_resources();
    battle.actors[0].as_mut().unwrap().vitals.invulnerable = true;
    assert!(!battle.revive_dead_actor(0));
    assert!(battle.take_packet_audio().is_empty());

    battle.actors[0].as_mut().unwrap().vitals.invulnerable = false;
    assert!(battle.revive_dead_actor(0));
    battle.revive_dead_actor(0);
    assert_eq!(
        battle.take_packet_audio(),
        [AudioCue {
            name: "wd004".into()
        }]
    );
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH for the shipped Magic Sword trick"]
fn shipped_pal3_magic_sword_2221_settles_resources_before_death_clear() {
    use crate::GameType;
    use crate::openpal3::loaders::stats::StatsData;
    use common::store_ext::StoreExt2;

    let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
    let data = StatsData::load(
        &vfs.read_to_end("/basedata/basedata/cbdata/PAL3_Softstar.gdb")
            .unwrap(),
        &vfs.read_to_end_from_gbk("/basedata/basedata/datascript/combat.ini")
            .unwrap(),
    )
    .unwrap();
    let mut actors = std::array::from_fn(|slot| (slot <= 5).then(actor));
    for (slot, entry) in actors[..5].iter_mut().enumerate() {
        let role = entry.as_mut().unwrap();
        role.vitals.current.mp = 10;
        role.vitals.current.hp = if matches!(slot, 1 | 3) { 0 } else { 40 };
        role.vitals.enabled = !matches!(slot, 1 | 3);
        role.death_condition = !role.vitals.enabled;
        role.vitals.invulnerable = matches!(slot, 2 | 3);
        role.vitals.removed = slot == 4;
    }
    let source = actors[0].as_mut().unwrap();
    source.magic_sword = true;
    source.magic_sword_charge = Some(MagicSwordCharge {
        charge: 200.0,
        ..MagicSwordCharge::new(2221, 10)
    });
    let mut battle = BattleState::new(actors, Opening::PartyReady, 1, 0);
    battle.set_game(GameType::PAL3A);
    assert_eq!(battle.validate_magic_sword(0, &data).unwrap().2, [0]);
    battle.set_game(GameType::PAL3);
    assert_eq!(
        battle.validate_magic_sword(0, &data).unwrap().2,
        [0, 1, 2, 3]
    );

    let report = battle.resolve_magic_sword(0, &data).unwrap();
    assert_eq!(
        report
            .targets
            .iter()
            .map(|target| (target.target, target.hp_change))
            .collect::<Vec<_>>(),
        [(0, 9960), (1, 0), (2, 0), (3, 0)]
    );
    for (slot, expected) in [
        (0, (true, 10000, 100)),
        (1, (true, 0, 10)),
        (2, (true, 40, 10)),
        (3, (false, 0, 10)),
    ] {
        let v = &battle.actor(slot).unwrap().vitals;
        assert_eq!(
            (v.enabled, v.current.hp, v.current.mp),
            expected,
            "slot {slot}"
        );
    }
    assert_eq!(
        battle
            .take_packet_audio()
            .iter()
            .map(|cue| cue.name.as_str())
            .collect::<Vec<_>>(),
        [
            &[
                "wd003", "wd006", "wd006", "wd006", "wd006", "wd006", "wd019"
            ][..],
            &[
                "wd006", "wd006", "wd006", "wd006", "wd006", "wd004", "wd019"
            ],
            &["wd019", "wd019"],
        ]
        .concat()
    );
    assert!(!battle.actor(1).unwrap().death_condition);
    assert!(!battle.take_deaths()[1]);
    assert!(battle.normalize_resources()[1]);
    assert!(!battle.actor(1).unwrap().vitals.enabled);
    assert!(battle.actor(1).unwrap().death_condition);
}

#[test]
fn party_weapon_on_hit_proc_applies_first_matching_state_and_stops() {
    let mut actors = std::array::from_fn(|_| None);
    let mut hero = actor();
    // Native 0x4f2560 scans 0..23 in order and stops on the first proc:
    // state 3 (index 2 = Thunder poison) and state 14 (index 13 = Hold).
    hero.weapon_on_hit_chances[2] = 100;
    hero.weapon_on_hit_chances[13] = 100;
    let mut enemy = actor();
    enemy.attributes.luck = 0;
    actors[0] = Some(hero);
    actors[5] = Some(enemy);
    let mut battle = BattleState::new(actors, Opening::Normal, 7, 0);
    let report = battle.resolve_physical(0, 5).unwrap();
    assert_eq!(report.outcome, AttackOutcome::Hit);
    let target = battle.actor(5).unwrap();
    assert!(
        target.poison.active[2],
        "state 3 (Thunder poison) should proc"
    );
    assert!(
        !target.cannot_evade,
        "0x4f2560 returns immediately after the first successful proc"
    );
}

#[test]
fn enemy_normal_attack_on_hit_procs_apply_status_mp_qi_absorb_and_random_poison() {
    // Case 901: Thunder poison (state 3) via luck chance (5 + src_luck - dst_luck).
    let mut actors = std::array::from_fn(|_| None);
    let mut hero = actor();
    hero.attributes.luck = 0;
    hero.vitals.current.mp = 25;
    hero.vitals.current.qi = 18;
    let mut enemy = actor();
    enemy.attributes.luck = 100; // chance = 105% -> guaranteed proc
    enemy.normal_attack = 901;
    enemy.vitals.current.mp = 0;
    enemy.vitals.current.qi = 0;
    actors[0] = Some(hero.clone());
    actors[5] = Some(enemy.clone());
    let mut battle = BattleState::new(actors, Opening::Normal, 3, 0);
    assert_eq!(
        battle.resolve_physical(5, 0).unwrap().outcome,
        AttackOutcome::Hit
    );
    assert!(battle.actor(0).unwrap().poison.active[2]);

    // Case 912: AbsorbMP(target -> source, 10) + AbsorbQi(target -> source, 10).
    let mut actors = std::array::from_fn(|_| None);
    enemy.normal_attack = 912;
    actors[0] = Some(hero.clone());
    actors[5] = Some(enemy.clone());
    let mut battle = BattleState::new(actors, Opening::Normal, 3, 0);
    assert_eq!(
        battle.resolve_physical(5, 0).unwrap().outcome,
        AttackOutcome::Hit
    );
    assert_eq!(battle.actor(0).unwrap().vitals.current.mp, 15);
    assert_eq!(battle.actor(5).unwrap().vitals.current.mp, 10);
    assert_eq!(battle.actor(5).unwrap().vitals.current.qi, 10);

    // Case 915: random poison 1..=5 unless poison_immune.
    let mut actors = std::array::from_fn(|_| None);
    enemy.normal_attack = 915;
    actors[0] = Some(hero);
    actors[5] = Some(enemy);
    let mut battle = BattleState::new(actors, Opening::Normal, 3, 0);
    assert_eq!(
        battle.resolve_physical(5, 0).unwrap().outcome,
        AttackOutcome::Hit
    );
    assert!(battle.actor(0).unwrap().poison.active.iter().any(|&p| p));
}

#[test]
fn equipment_passives_apply_turn_regen_item_heal_bonus_and_money_shield() {
    // 1. Per-turn HP/Qi/MP % regen (0x4ecc3f..0x4ecd10).
    let mut actors = std::array::from_fn(|_| None);
    let mut hero = actor();
    hero.vitals.maximum = Resources {
        hp: 1000,
        qi: 100,
        mp: 200,
    };
    hero.vitals.current = Resources {
        hp: 500,
        qi: 40,
        mp: 100,
    };
    hero.hp_regen_percent = 10.0;
    hero.qi_regen_percent = 5.0;
    hero.mp_regen_percent = 15.0;
    hero.item_heal_bonus_percent = 10.0;
    hero.money_shield_set = true;
    actors[0] = Some(hero);
    actors[5] = Some(actor());
    let mut battle = BattleState::new(actors, Opening::Normal, 9, 5000);
    battle.process_poison_turn(0).unwrap();
    let after_regen = battle.actor(0).unwrap().vitals.current;
    // Native 0x4ecc72 multiplies by 0.01_f32 (0x56aa9c) before __ftol truncation.
    assert_eq!(after_regen.hp, 599);
    assert_eq!(after_regen.qi, 44);
    assert_eq!(after_regen.mp, 129);

    // 2. Item healing bonus % (0x4ef1c0): 100 HP + 10% = 110 HP.
    let mut potion = fileformats::pal3::gdb::ItemDefinition::default();
    potion.id = 6001;
    potion.name = "potion".to_owned();
    potion.category = 1;
    potion.use_scope = 1;
    potion.use_context = 1;
    potion.amounts[0] = 100;
    let data = crate::openpal3::loaders::stats::test_data_with_combat_items(&[], &[], &[potion]);
    let mut inv = crate::openpal3::states::inventory::InventoryState::default();
    inv.add_stack(6001, 1);
    let item_rep = battle
        .resolve_player_item(0, 6001, SpellTargets::Single(0), &mut inv, &data)
        .unwrap();
    assert_eq!(item_rep.targets[0].hp_change, 110);
    assert_eq!(battle.actor(0).unwrap().vitals.current.hp, 709);

    // 3. 5-piece money-shield set (0x4f2d2d): absorbs full damage from money first,
    //    then absorbs remaining money and applies leftover damage to HP.
    let before_money = battle.money();
    let hit1 = battle.resolve_physical(5, 0).unwrap();
    assert_eq!(hit1.outcome, AttackOutcome::Hit);
    assert_eq!(hit1.hp_change, 0, "money should absorb full hit");
    assert!(battle.money() < before_money);
    assert_eq!(battle.actor(0).unwrap().vitals.current.hp, 709);

    battle.money = 1;
    let hit2 = battle.resolve_physical(5, 0).unwrap();
    assert_eq!(hit2.outcome, AttackOutcome::Hit);
    assert_eq!(battle.money(), 0);
    assert!(
        hit2.hp_change < 0,
        "leftover damage after money runs out hits HP"
    );
}

#[test]
#[ignore = "requires PAL3_ATTACK_ORACLE"]
fn full_original_physical_actions_match_resources_meter_effects_and_rng() {
    compare_native_attacks("PAL3_ATTACK_ORACLE", "cases");
}

#[test]
#[ignore = "requires PAL3_THEFT_ORACLE"]
fn full_original_theft_attacks_match_pools_publications_and_rng() {
    compare_native_attacks("PAL3_THEFT_ORACLE", "attacks");
}

fn compare_native_attacks(environment: &str, collection: &str) {
    use serde::Deserialize;
    #[derive(Deserialize)]
    struct ActorInput {
        level: i32,
        hp: i32,
        qi: i32,
        attack: i32,
        defense: i32,
        speed: i32,
        luck: i32,
        normal_attack: u32,
        qi_gain: i32,
        divisor: i32,
        reduced: bool,
        defending: bool,
        cannot_evade: bool,
        double_damage: bool,
        reflect: bool,
        barrier: bool,
        invulnerable: bool,
        removed: bool,
        money_shield: bool,
        counter: bool,
        critical_bonus: f32,
        elements: [u32; 5],
        enabled: bool,
        preparing: bool,
        #[serde(default)]
        weapon_on_hit_unsupported: bool,
    }
    #[derive(Deserialize)]
    struct Input {
        source: usize,
        target: usize,
        actors: [Option<ActorInput>; ACTOR_SLOTS],
        seed: u32,
        money: i32,
        #[serde(default)]
        chance: i32,
        #[serde(default)]
        pool: [i32; 3],
    }
    #[derive(Deserialize)]
    struct ActorResult {
        hp: i32,
        qi: i32,
        defending: bool,
        preparing: bool,
        ready: i32,
        action: i32,
    }
    #[derive(Deserialize)]
    struct ResultState {
        actors: [Option<ActorResult>; ACTOR_SLOTS],
        money: i32,
        seed: u32,
        draws: u32,
        critical: bool,
        evaded: bool,
        reflected: bool,
        missed: bool,
        blocked: bool,
        #[serde(default)]
        pool: [i32; 3],
        #[serde(default)]
        grants: Vec<(u32, i32)>,
        #[serde(default)]
        theft_called: bool,
    }
    #[derive(Deserialize)]
    struct Case {
        input: Input,
        result: ResultState,
    }
    let oracle: serde_json::Value =
        serde_json::from_slice(&std::fs::read(std::env::var(environment).unwrap()).unwrap())
            .unwrap();
    let cases: Vec<Case> = serde_json::from_value(oracle[collection].clone()).unwrap();
    assert!(!cases.is_empty());
    for (index, case) in cases.iter().enumerate() {
        let mut actors = std::array::from_fn(|slot| {
            case.input.actors[slot].as_ref().map(|a| {
                let mut result = actor();
                result.level = a.level;
                result.attributes.attack = a.attack;
                result.attributes.defense = a.defense;
                result.attributes.speed = a.speed;
                result.attributes.luck = a.luck;
                result.vitals.current.hp = a.hp;
                result.vitals.current.qi = a.qi;
                result.normal_attack = a.normal_attack;
                result.qi_gain = a.qi_gain;
                result.hit_divisor = a.divisor;
                result.reduced_pattern = a.reduced;
                result.vitals.defending = a.defending;
                result.cannot_evade = a.cannot_evade;
                result.double_damage = a.double_damage;
                result.reflect = a.reflect;
                result.physical_barrier = a.barrier;
                result.vitals.invulnerable = a.invulnerable;
                result.vitals.removed = a.removed;
                result.vitals.money_shield = a.money_shield;
                result.counter = a.counter;
                result.critical_bonus_percent = a.critical_bonus;
                result.element_table = a.elements;
                result.vitals.enabled = a.enabled;
                result.unsupported_weapon_on_hit = a.weapon_on_hit_unsupported;
                result
            })
        });
        actors[case.input.source]
            .as_mut()
            .unwrap()
            .steal_chance_percent = case.input.chance;
        let [money, item_id, item_count] = case.input.pool;
        actors[case.input.target].as_mut().unwrap().steal_pool = StealPool {
            money,
            item_id: item_id as u32,
            item_count,
        };
        let mut battle =
            BattleState::new(actors, Opening::Normal, case.input.seed, case.input.money);
        // The native action fixtures start after meter/weapon initialization.
        battle.rng = CombatRng::new(case.input.seed);
        for (slot, actor) in case.input.actors.iter().enumerate() {
            if let Some(actor) = actor {
                battle.timeline.set_progress(
                    slot,
                    1000,
                    if actor.preparing { 500 } else { 0 },
                    actor.preparing,
                );
            }
        }
        let report = battle
            .resolve_physical(case.input.source, case.input.target)
            .unwrap();
        assert_eq!(
            (
                report.critical,
                report.evaded,
                report.reflected,
                report.outcome == AttackOutcome::Miss,
                report.outcome == AttackOutcome::Blocked
            ),
            (
                case.result.critical,
                case.result.evaded,
                case.result.reflected,
                case.result.missed,
                case.result.blocked
            ),
            "rolls case {index}"
        );
        assert_eq!(
            (battle.money(), battle.rng().state(), battle.rng().draws()),
            (case.result.money, case.result.seed, case.result.draws),
            "RNG/money case {index}"
        );
        let pool = battle.actor(case.input.target).unwrap().steal_pool;
        assert_eq!(
            [pool.money, pool.item_id as i32, pool.item_count],
            case.result.pool,
            "loot pool {index}"
        );
        assert_eq!(
            report.theft.is_some(),
            case.result.theft_called,
            "theft call {index}"
        );
        assert_eq!(
            report
                .theft
                .and_then(|theft| theft.item)
                .into_iter()
                .collect::<Vec<_>>(),
            case.result.grants,
            "theft publication {index}"
        );
        for (slot, expected) in case.result.actors.iter().enumerate() {
            if let Some(expected) = expected {
                let actual = battle.actor(slot).unwrap();
                let meter = battle.timeline().meter(slot).unwrap();
                assert_eq!(
                    (
                        actual.vitals.current.hp,
                        actual.vitals.current.qi,
                        actual.vitals.defending,
                        meter.preparing,
                        meter.ready,
                        meter.action
                    ),
                    (
                        expected.hp,
                        expected.qi,
                        expected.defending,
                        expected.preparing,
                        expected.ready,
                        expected.action
                    ),
                    "actor case {index}, slot {slot}"
                );
            }
        }
    }
    eprintln!("Compared {} full native physical actions", cases.len());
}

#[test]
fn flee_chance_and_roll_match_native_formula() {
    let mut actors: [Option<PhysicalActor>; ACTOR_SLOTS] = std::array::from_fn(|_| None);
    let mut hero = actor();
    hero.level = 10;
    hero.attributes.luck = 15;
    actors[0] = Some(hero);

    let mut enemy_a = actor();
    enemy_a.level = 5;
    enemy_a.attributes.luck = 12;
    actors[5] = Some(enemy_a);

    let mut enemy_b = actor();
    enemy_b.level = 8;
    enemy_b.attributes.luck = 10;
    actors[6] = Some(enemy_b);

    let mut battle = BattleState::new(actors, Opening::Normal, 0x1234, 0);

    // avg_enemy_level = (5 + 8) / 2 = 6; min_enemy_luck = min(12, 10) = 10
    // chance = ((15 - 10) * (10 - 6) + 3) * 10 = 230
    assert_eq!(battle.flee_chance_percent(0), Some(230));
    // Positive chance >= 100 always succeeds unless no_flee is set.
    assert_eq!(battle.roll_flee(0, false, false).unwrap(), true);
    assert_eq!(battle.roll_flee(0, true, true).unwrap(), false);

    // When chance <= 0, native 0x500e3d skips RNG draw and fails unless forced_flee.
    battle.actor_mut_for_test(0).unwrap().attributes.luck = 5;
    assert_eq!(battle.flee_chance_percent(0), Some(-170));
    let rng_before = *battle.rng();
    assert_eq!(battle.roll_flee(0, false, false).unwrap(), false);
    assert_eq!(*battle.rng(), rng_before);
    assert_eq!(battle.roll_flee(0, true, false).unwrap(), true);
    assert_eq!(*battle.rng(), rng_before);
}

#[test]
fn hermit_and_dying_conditions_match_native_semantics() {
    use crate::openpal3::states::magic::MagicState;
    use fileformats::pal3::gdb::{MagicDefinition, RoleDefinition};

    let mut actors: [Option<PhysicalActor>; ACTOR_SLOTS] = std::array::from_fn(|_| None);
    actors[0] = Some(actor());
    actors[1] = Some(actor());
    actors[5] = Some(actor());

    let make_spell = |id: u32, kind: u8, target_mode: u8, cond_idx: usize, cond_val: i16| {
        let mut s = MagicDefinition {
            id,
            kind,
            target_mode,
            usable_by: [true; 5],
            prerequisite: -1,
            ..Default::default()
        };
        s.elements[0] = true;
        s.conditions[cond_idx] = cond_val;
        s
    };
    let data = crate::openpal3::loaders::stats::test_data_with_magic(&[
        make_spell(9100, 1, 1, 22, 1), // Hermit on
        make_spell(9101, 1, 1, 20, 1), // Physical barrier on
        make_spell(9102, 2, 3, 23, 1), // Dying on (enemy cast)
        make_spell(9103, 1, 1, 22, 2), // Hermit off
        make_spell(9104, 1, 1, 23, 2), // Dying off
    ]);

    let mut magic = MagicState::default();
    for id in [9100, 9101, 9103, 9104] {
        assert!(magic.learn(0, id, &data));
    }

    let enemy_role = RoleDefinition {
        spells: [9102, 0, 0, 0],
        ..Default::default()
    };
    let enemy_profile = EnemyAiProfile::from_role(&enemy_role);

    let mut battle = BattleState::new(actors, Opening::Normal, 0x1234, 0).with_party_magic(magic);

    // Pre-apply mutually exclusive states in 14..=22 on slot 1.
    {
        let ally = battle.actor_mut_for_test(1).unwrap();
        ally.cannot_evade = true;
        ally.double_damage = true;
        assert!(ally.set_barrier_condition(1, 0, true));
        assert!(ally.reflect);
    }

    // Spell with conditions[22] = 1 enables Hermit (5 turns) and clears 14..=22.
    battle
        .resolve_player_spell(0, 9100, SpellTargets::Single(1), [true; ACTOR_SLOTS], &data)
        .unwrap();

    let ally = battle.actor(1).unwrap();
    assert!(ally.vitals.invulnerable);
    assert_eq!(ally.invulnerable_remaining, 5);
    assert!(!ally.cannot_evade);
    assert!(!ally.double_damage);
    assert!(!ally.reflect);

    // While Hermit is active, other conditions (barriers & Dying) are blocked (0x4f3e2b).
    battle
        .resolve_player_spell(0, 9101, SpellTargets::Single(1), [true; ACTOR_SLOTS], &data)
        .unwrap();
    assert!(!battle.actor(1).unwrap().physical_barrier);

    let hp_before = battle.actor(1).unwrap().vitals.current.hp;
    battle
        .resolve_enemy_spell(
            5,
            &enemy_profile,
            9102,
            SpellTargets::Single(1),
            [true; ACTOR_SLOTS],
            &data,
        )
        .unwrap();
    assert_eq!(battle.actor(1).unwrap().vitals.current.hp, hp_before);
    assert_eq!(battle.actor(1).unwrap().native_condition(24), Some(false));

    // Expires after 5 turn completions.
    for remaining in (1..=4).rev() {
        battle.process_poison_turn(1).unwrap();
        let ally = battle.actor(1).unwrap();
        assert!(ally.vitals.invulnerable);
        assert_eq!(ally.invulnerable_remaining, remaining);
    }
    battle.process_poison_turn(1).unwrap();
    let ally = battle.actor(1).unwrap();
    assert!(!ally.vitals.invulnerable);
    assert_eq!(ally.invulnerable_remaining, 0);

    // conditions[22] == 2 explicitly dispels active Hermit (state 23 bypasses lock).
    battle
        .resolve_player_spell(0, 9100, SpellTargets::Single(1), [true; ACTOR_SLOTS], &data)
        .unwrap();
    assert!(battle.actor(1).unwrap().vitals.invulnerable);
    battle
        .resolve_player_spell(0, 9103, SpellTargets::Single(1), [true; ACTOR_SLOTS], &data)
        .unwrap();
    assert!(!battle.actor(1).unwrap().vitals.invulnerable);
    assert_eq!(battle.actor(1).unwrap().invulnerable_remaining, 0);

    // Once Hermit is gone, Dying (conditions[23] == 1) clamps HP to max_hp / 10
    // and does not raise HP if already below max_hp / 10.
    let max_hp = battle.actor(1).unwrap().vitals.maximum.hp;
    battle
        .resolve_enemy_spell(
            5,
            &enemy_profile,
            9102,
            SpellTargets::Single(1),
            [true; ACTOR_SLOTS],
            &data,
        )
        .unwrap();
    assert_eq!(battle.actor(1).unwrap().vitals.current.hp, max_hp / 10);
    assert_eq!(battle.actor(1).unwrap().native_condition(24), Some(true));
    battle.process_poison_turn(1).unwrap();
    battle.apply_hp(1, max_hp, 0);
    assert_eq!(battle.actor(1).unwrap().native_condition(24), Some(true));
    battle
        .resolve_player_spell(0, 9104, SpellTargets::Single(1), [true; ACTOR_SLOTS], &data)
        .unwrap();
    assert_eq!(battle.actor(1).unwrap().native_condition(24), Some(false));

    battle.actor_mut_for_test(1).unwrap().vitals.current.hp = 1;
    battle
        .resolve_enemy_spell(
            5,
            &enemy_profile,
            9102,
            SpellTargets::Single(1),
            [true; ACTOR_SLOTS],
            &data,
        )
        .unwrap();
    assert_eq!(battle.actor(1).unwrap().vitals.current.hp, 1);
    battle.apply_hp(1, -1, 5);
    assert_eq!(battle.actor(1).unwrap().native_condition(24), Some(false));
    assert_eq!(battle.actor(1).unwrap().native_condition(25), Some(false));
}

#[test]
fn seal_magic_seal_item_and_poison_immunity_match_native_semantics() {
    use crate::openpal3::states::inventory::InventoryState;
    use crate::openpal3::states::magic::MagicState;
    use fileformats::pal3::gdb::{ItemDefinition, MagicDefinition, RoleDefinition};

    let mut actors: [Option<PhysicalActor>; ACTOR_SLOTS] = std::array::from_fn(|_| None);
    actors[0] = Some(actor());
    actors[1] = Some(actor());
    actors[5] = Some(actor());

    let make_spell = |id: u32, kind: u8, target_mode: u8, cond_idx: usize, cond_val: i16| {
        let mut s = MagicDefinition {
            id,
            kind,
            target_mode,
            usable_by: [true; 5],
            prerequisite: -1,
            ..Default::default()
        };
        s.elements[0] = true;
        s.conditions[cond_idx] = cond_val;
        s
    };
    let make_item = |id: u32, cond_idx: usize, cond_val: i16| {
        let mut item = ItemDefinition {
            id,
            category: 1,
            use_context: 1,
            use_scope: 1,
            use_kind: 0,
            ..Default::default()
        };
        item.conditions[cond_idx] = cond_val;
        item
    };
    let data = crate::openpal3::loaders::stats::test_data_with_combat_items(
        &[],
        &[
            make_spell(9200, 2, 3, 14, 1), // Seal Magic (state 15)
            make_spell(9201, 2, 3, 15, 1), // Seal Item (state 16)
            make_spell(9203, 2, 3, 0, 1),  // Water poison (state 1)
            make_spell(9205, 1, 1, 15, 2), // Dispel Seal Item
        ],
        &[
            make_item(9301, 25, 1), // Poison Immunity (state 26)
            make_item(9302, 25, 2), // Dispel Poison Immunity
        ],
    );

    let mut magic = MagicState::default();
    assert!(magic.learn(0, 9205, &data));

    let mut inv = InventoryState::default();
    inv.add_stack(9301, 2);
    inv.add_stack(9302, 2);

    let enemy_role = RoleDefinition {
        spells: [9200, 9201, 9203, 0],
        ..Default::default()
    };
    let enemy_profile = EnemyAiProfile::from_role(&enemy_role);

    let mut battle = BattleState::new(actors, Opening::Normal, 0x1234, 0).with_party_magic(magic);

    // State 15 (Seal Magic) enables `magic_sealed` and clears mutually exclusive `14..=23`.
    battle
        .resolve_enemy_spell(
            5,
            &enemy_profile,
            9200,
            SpellTargets::Single(1),
            [true; ACTOR_SLOTS],
            &data,
        )
        .unwrap();
    assert_eq!(battle.actor(1).unwrap().native_condition(15), Some(true));
    assert_eq!(battle.actor(1).unwrap().native_condition(16), Some(false));

    // State 16 (Seal Item) enables `item_sealed` and clears state 15 (`0x4f3eaf`).
    battle
        .resolve_enemy_spell(
            5,
            &enemy_profile,
            9201,
            SpellTargets::Single(1),
            [true; ACTOR_SLOTS],
            &data,
        )
        .unwrap();
    assert_eq!(battle.actor(1).unwrap().native_condition(15), Some(false));
    assert_eq!(battle.actor(1).unwrap().native_condition(16), Some(true));

    // State 26 (Poison Immunity via item) coexists with `14..=23` and blocks poison.
    battle
        .resolve_player_item(0, 9301, SpellTargets::Single(1), &mut inv, &data)
        .unwrap();
    assert_eq!(battle.actor(1).unwrap().native_condition(16), Some(true));
    assert_eq!(battle.actor(1).unwrap().native_condition(26), Some(true));
    battle
        .resolve_enemy_spell(
            5,
            &enemy_profile,
            9203,
            SpellTargets::Single(1),
            [true; ACTOR_SLOTS],
            &data,
        )
        .unwrap();
    assert!(!battle.actor(1).unwrap().poison.active[0]);

    // Dispel state 16 (spell) and state 26 (item) via `conditions[...] == 2`.
    battle
        .resolve_player_spell(0, 9205, SpellTargets::Single(1), [true; ACTOR_SLOTS], &data)
        .unwrap();
    battle
        .resolve_player_item(0, 9302, SpellTargets::Single(1), &mut inv, &data)
        .unwrap();
    assert_eq!(battle.actor(1).unwrap().native_condition(16), Some(false));
    assert_eq!(battle.actor(1).unwrap().native_condition(26), Some(false));

    // AI respects `magic_sealed` (0x4f7608) and `item_sealed` (0x4f758b).
    battle.actor_mut_for_test(0).unwrap().ai = PlayerAiStrategy {
        enabled: true,
        attack: false,
        magic: true,
        skill: false,
        item: false,
        negative: true,
    };
    battle.actor_mut_for_test(0).unwrap().magic_sealed = true;
    assert_eq!(
        super::super::ai::choose_player_ai_action(&battle, 0, Some(&inv), Some(&data)),
        Some(super::super::ai::PlayerAiAction::Defend)
    );
}

#[test]
fn hold_sleep_chaos_and_berserk_conditions_match_native_semantics() {
    use fileformats::pal3::gdb::{MagicDefinition, RoleDefinition};

    let mut actors = std::array::from_fn(|_| None);
    let mut a0 = actor();
    a0.vitals.current.mp = 200;
    a0.vitals.maximum.mp = 200;
    a0.formation = 6;
    let mut a1 = actor();
    a1.vitals.current.hp = 10;
    a1.vitals.maximum.hp = 200;
    let mut e5 = actor();
    e5.vitals.current.mp = 200;
    e5.vitals.maximum.mp = 200;
    actors[0] = Some(a0);
    actors[1] = Some(a1);
    actors[5] = Some(e5);

    let make_spell = |id: u32, kind: u8, target_mode: u8, cond_idx: usize, cond_val: i16| {
        let mut s = MagicDefinition {
            id,
            kind,
            target_mode,
            usable_by: [true; 5],
            prerequisite: -1,
            ..Default::default()
        };
        s.elements[0] = true;
        s.conditions[cond_idx] = cond_val;
        s
    };
    let data = crate::openpal3::loaders::stats::test_data_with_magic(&[
        make_spell(9400, 2, 3, 13, 1), // Hold (state 14, 4 turns)
        make_spell(9401, 2, 3, 16, 1), // Sleep (state 17, 2..=8 turns)
        make_spell(9402, 2, 3, 17, 1), // Chaos (state 18, permanent)
        make_spell(9403, 2, 3, 18, 1), // Berserk (state 19, permanent)
    ]);
    let enemy_role = RoleDefinition {
        spells: [9400, 9401, 9402, 9403],
        ..Default::default()
    };
    let enemy_profile = EnemyAiProfile::from_role(&enemy_role);
    let mut battle = BattleState::new(actors, Opening::Normal, 0x5678, 0);
    battle.set_protect_target(Some(1));
    assert!(battle.can_protect_role(1));

    // State 14 (Hold): 4-turn timer, blocks manual control, skips turn, blocks Protect (`0x4eeebd`).
    battle
        .resolve_enemy_spell(
            5,
            &enemy_profile,
            9400,
            SpellTargets::Single(0),
            [true; ACTOR_SLOTS],
            &data,
        )
        .unwrap();
    assert_eq!(battle.actor(0).unwrap().native_condition(14), Some(true));
    assert_eq!(battle.actor(0).unwrap().hold_remaining, 4);
    assert!(!battle.actor(0).unwrap().can_manually_control());
    assert!(battle.actor(0).unwrap().skips_turn());
    assert!(!battle.can_protect_role(1));
    for _ in 0..4 {
        battle.process_poison_turn(0).unwrap();
    }
    assert_eq!(battle.actor(0).unwrap().native_condition(14), Some(false));
    assert!(battle.can_protect_role(1));

    // State 17 (Sleep): 2..=8 turn timer, skips turn, immediately wakes on HP damage (`0x4f2dda`).
    battle
        .resolve_enemy_spell(
            5,
            &enemy_profile,
            9401,
            SpellTargets::Single(0),
            [true; ACTOR_SLOTS],
            &data,
        )
        .unwrap();
    assert_eq!(battle.actor(0).unwrap().native_condition(17), Some(true));
    assert!((2..=8).contains(&battle.actor(0).unwrap().sleep_remaining));
    assert!(battle.actor(0).unwrap().skips_turn());
    assert!(battle.apply_hp(0, -10, 5) < 0);
    assert_eq!(battle.actor(0).unwrap().native_condition(17), Some(false));
    assert_eq!(battle.actor(0).unwrap().sleep_remaining, 0);

    // State 18 (Chaos): clears `14..=23`, blocks manual control, allows friendly-fire physical attacks.
    battle
        .resolve_enemy_spell(
            5,
            &enemy_profile,
            9402,
            SpellTargets::Single(0),
            [true; ACTOR_SLOTS],
            &data,
        )
        .unwrap();
    assert_eq!(battle.actor(0).unwrap().native_condition(18), Some(true));
    assert!(!battle.actor(0).unwrap().can_manually_control());
    let chaos_choice = super::super::ai::choose_player_ai_action(&battle, 0, None, Some(&data));
    assert!(matches!(
        chaos_choice,
        Some(super::super::ai::PlayerAiAction::Attack { target }) if target != 0
    ));
    battle.resolve_physical(0, 1).unwrap();

    // State 19 (Berserk): clears Chaos (`0x4f3eaf`), blocks manual control, auto-attacks enemy.
    battle
        .resolve_enemy_spell(
            5,
            &enemy_profile,
            9403,
            SpellTargets::Single(0),
            [true; ACTOR_SLOTS],
            &data,
        )
        .unwrap();
    assert_eq!(battle.actor(0).unwrap().native_condition(18), Some(false));
    assert_eq!(battle.actor(0).unwrap().native_condition(19), Some(true));
    assert!(!battle.actor(0).unwrap().can_manually_control());
    assert_eq!(
        super::super::ai::choose_player_ai_action(&battle, 0, None, Some(&data)),
        Some(super::super::ai::PlayerAiAction::Attack { target: 5 })
    );
}

#[test]
fn spirit_beads_consume_charges_without_depleting_inventory_and_item_1856_kills_unpoisoned() {
    use fileformats::pal3::gdb::ItemDefinition;
    let mut bead = ItemDefinition {
        id: 6119,
        category: 1,
        use_context: 1,
        use_scope: 1,
        use_kind: 0,
        ..Default::default()
    };
    bead.amounts[0] = 50;

    let mut poison_cure_or_kill = ItemDefinition {
        id: 0x1856,
        category: 1,
        use_context: 1,
        use_scope: 1,
        use_kind: 0,
        ..Default::default()
    };
    poison_cure_or_kill.conditions[0] = 2; // Cure wind poison
    poison_cure_or_kill.amounts[0] = 100;

    let data = crate::openpal3::loaders::stats::test_data_with_items(&[bead, poison_cure_or_kill]);

    let mut p0 = actor();
    p0.vitals.current.hp = 500;
    p0.vitals.maximum.hp = 1000;
    let mut p1 = p0.clone();
    p1.poison.active[0] = true;
    let mut actors = std::array::from_fn(|_| None);
    actors[0] = Some(p0);
    actors[1] = Some(p1);
    actors[5] = Some(actor());

    let mut battle = BattleState::new(actors, Opening::PartyReady, 1, 0);
    let mut inv = crate::openpal3::states::inventory::InventoryState::default();
    inv.add_stack(6119, 1);
    inv.add_stack(0x1856, 2);

    // 1. Spirit Bead starts with 3 charges (`0x40be1d`), enabled in CBItemList, preserves inventory stack.
    let rows = super::super::spell_selection::item_rows_with_charges(
        &data,
        &inv,
        0,
        battle.spirit_bead_charges(),
    );
    assert!(
        rows.iter()
            .find(|r| r.definition.id == 6119)
            .unwrap()
            .enabled
    );
    for expected_remaining in [2u8, 1, 0] {
        let report = battle
            .resolve_player_item(0, 6119, SpellTargets::Single(0), &mut inv, &data)
            .unwrap();
        assert_eq!(report.targets[0].hp_change, 50);
        assert_eq!(inv.quantity(6119), 1);
        assert_eq!(battle.spirit_bead_charges()[0], expected_remaining);
    }
    // At 0 charges: disabled in CBItemList (`0x4f9713`) and rejected with `NotOwned` (`0x4f70a0`).
    let rows_after = super::super::spell_selection::item_rows_with_charges(
        &data,
        &inv,
        0,
        battle.spirit_bead_charges(),
    );
    assert!(
        !rows_after
            .iter()
            .find(|r| r.definition.id == 6119)
            .unwrap()
            .enabled
    );
    assert_eq!(
        battle.resolve_player_item(0, 6119, SpellTargets::Single(0), &mut inv, &data),
        Err(SpellError::NotOwned)
    );

    // 2. Item `0x1856` (`6230`): cures/heals poisoned target (slot 1), kills non-poisoned target (slot 0).
    let cured = battle
        .resolve_player_item(0, 0x1856, SpellTargets::Single(1), &mut inv, &data)
        .unwrap();
    assert_eq!(cured.targets[0].hp_change, 100);
    assert!(!battle.actor(1).unwrap().poison.active[0]);
    assert!(battle.actor(1).unwrap().vitals.current.hp > 0);

    let killed = battle
        .resolve_player_item(0, 0x1856, SpellTargets::Single(0), &mut inv, &data)
        .unwrap();
    assert!(killed.targets[0].hp_change < 0);
    assert_eq!(battle.actor(0).unwrap().vitals.current.hp, 0);
}

#[test]
fn player_item_special_use_kinds_match_native_4f1fa0() {
    use crate::openpal3::states::inventory::InventoryState;
    use fileformats::pal3::gdb::ItemDefinition;

    let random_poison_bomb = ItemDefinition {
        id: 6401,
        name: "五毒珠试".into(),
        category: 2,
        use_context: 1,
        use_scope: 3,
        use_kind: 1,
        ..Default::default()
    };
    let flee_item = ItemDefinition {
        id: 6402,
        name: "烟月神镜".into(),
        category: 1,
        use_context: 1,
        use_scope: 1,
        use_kind: 2,
        ..Default::default()
    };
    let shuffle_item = ItemDefinition {
        id: 6403,
        name: "换阵符".into(),
        category: 1,
        use_context: 1,
        use_scope: 1,
        use_kind: 25,
        ..Default::default()
    };
    let mut noop_with_heal = ItemDefinition {
        id: 6404,
        name: "特殊补血".into(),
        category: 1,
        use_context: 1,
        use_scope: 1,
        use_kind: 24,
        ..Default::default()
    };
    noop_with_heal.amounts[0] = 50;

    let data = crate::openpal3::loaders::stats::test_data_with_items(&[
        random_poison_bomb,
        flee_item,
        shuffle_item,
        noop_with_heal,
    ]);

    let mut p0 = actor();
    p0.formation = 1;
    p0.vitals.current.hp = 500;
    p0.vitals.maximum.hp = 1000;
    let mut p1 = actor();
    p1.formation = 2;
    let mut e5 = actor();
    e5.poison_immune = false;
    let mut e6 = actor();
    e6.poison_immune = true;

    let mut actors = std::array::from_fn(|_| None);
    actors[0] = Some(p0);
    actors[1] = Some(p1);
    actors[5] = Some(e5);
    actors[6] = Some(e6);
    let mut battle = BattleState::new(actors, Opening::PartyReady, 42, 0);

    let mut inv = InventoryState::default();
    inv.add_stack(6401, 3);
    inv.add_stack(6402, 1);
    inv.add_stack(6403, 1);
    inv.add_stack(6404, 1);

    // use_kind == 1: random poison on vulnerable enemy; skipped if already poisoned or immune.
    let r1 = battle
        .resolve_player_item(0, 6401, SpellTargets::Single(5), &mut inv, &data)
        .unwrap();
    assert!(r1.targets[0].poison_changed);
    assert!(battle.actor(5).unwrap().poison.active.contains(&true));
    let rng_before = *battle.rng();
    let r1_again = battle
        .resolve_player_item(0, 6401, SpellTargets::Single(5), &mut inv, &data)
        .unwrap();
    assert!(!r1_again.targets[0].poison_changed);
    assert_eq!(*battle.rng(), rng_before);
    let r1_immune = battle
        .resolve_player_item(0, 6401, SpellTargets::Single(6), &mut inv, &data)
        .unwrap();
    assert!(!r1_immune.targets[0].poison_changed);
    assert!(!battle.actor(6).unwrap().poison.active.contains(&true));

    // use_kind == 2: guaranteed flee request.
    let r2 = battle
        .resolve_player_item(0, 6402, SpellTargets::Single(0), &mut inv, &data)
        .unwrap();
    assert!(r2.flee_requested);
    assert!(!r2.formations_shuffled);

    // use_kind == 25: 32-swap shuffle of party five-element positions 1..=6.
    let r3 = battle
        .resolve_player_item(0, 6403, SpellTargets::Single(0), &mut inv, &data)
        .unwrap();
    assert!(r3.formations_shuffled);
    let f0 = battle.actor(0).unwrap().formation;
    let f1 = battle.actor(1).unwrap().formation;
    assert!((1..=6).contains(&f0));
    assert!((1..=6).contains(&f1));
    assert_ne!(f0, f1);

    // use_kind == 24: native no-op falls through to normal resource recovery.
    let r4 = battle
        .resolve_player_item(0, 6404, SpellTargets::Single(0), &mut inv, &data)
        .unwrap();
    assert_eq!(r4.targets[0].hp_change, 50);
}

#[test]
fn combined_action_resolves_targets_and_damage_like_native_4f2800() {
    use fileformats::pal3::gdb::CombinedActionDefinition;
    let data = crate::openpal3::loaders::stats::test_data_with_combined_actions(
        crate::openpal3::loaders::stats::test_data(),
        vec![
            // target_mode 3 (all enemies), HP damage (-1)
            CombinedActionDefinition {
                name: "AllEnemyDmg".into(),
                id: 501,
                action: 0,
                roles: [101, 104, 0, 0],
                target_mode: 3,
                amounts: [-1, 0, 0],
                ..Default::default()
            },
            // target_mode 2 (single enemy with fallback to boss/highest HP), HP damage (-1)
            CombinedActionDefinition {
                name: "SingleEnemyBoss".into(),
                id: 502,
                action: 0,
                roles: [101, 0, 0, 0],
                target_mode: 2,
                amounts: [-1, 0, 0],
                ..Default::default()
            },
            // target_mode 1 (all allies), HP+MP heal (+1, 0, +1)
            CombinedActionDefinition {
                name: "AllAllyHeal".into(),
                id: 503,
                action: 0,
                roles: [101, 104, 0, 0],
                target_mode: 1,
                amounts: [1, 0, 1],
                ..Default::default()
            },
            // target_mode 0 (single ally), Qi restore (0, +1, 0)
            CombinedActionDefinition {
                name: "SingleAllyQi".into(),
                id: 504,
                action: 0,
                roles: [101, 0, 0, 0],
                target_mode: 0,
                amounts: [0, 1, 0],
                ..Default::default()
            },
        ],
    );

    let mut actors = std::array::from_fn(|_| None);
    let mut a0 = actor();
    a0.vitals.current.hp = 500;
    a0.vitals.current.mp = 100;
    a0.vitals.current.qi = 10;
    a0.vitals.maximum.hp = 2000;
    a0.vitals.maximum.mp = 1000;
    a0.vitals.maximum.qi = 100;
    let mut a1 = a0.clone();
    a1.role_id = Some(104);
    a0.role_id = Some(101);
    let mut e5 = actor();
    e5.vitals.current.hp = 3000;
    e5.vitals.maximum.hp = 3000;
    let mut e6 = actor();
    e6.vitals.current.hp = 2500;
    e6.vitals.maximum.hp = 2500;
    e6.is_boss = true;
    actors[0] = Some(a0);
    actors[1] = Some(a1);
    actors[5] = Some(e5);
    actors[6] = Some(e6);

    let mut battle =
        BattleState::new(actors, Opening::PartyReady, 1, 0).with_combined_actions(&data);

    // target_mode 3: hits both living enemies (5 and 6) for negative HP delta.
    let r1 = battle
        .resolve_combined_action(0, 501, Some(5), [true; ACTOR_SLOTS], &data)
        .unwrap();
    assert_eq!(r1.participants, vec![0, 1]);
    assert_eq!(
        r1.targets.iter().map(|t| t.target).collect::<Vec<_>>(),
        vec![5, 6]
    );
    assert!(r1.targets.iter().all(|t| t.hp_change < 0));

    // target_mode 2 with ally initial_target (0): native 0x4f0360 falls back to boss (slot 6).
    let r2 = battle
        .resolve_combined_action(0, 502, Some(0), [true; ACTOR_SLOTS], &data)
        .unwrap();
    assert_eq!(r2.targets.len(), 1);
    assert_eq!(r2.targets[0].target, 6);
    assert!(r2.targets[0].hp_change < 0);

    // target_mode 1: heals HP and MP on all living allies (0 and 1).
    let r3 = battle
        .resolve_combined_action(0, 503, None, [true; ACTOR_SLOTS], &data)
        .unwrap();
    assert_eq!(
        r3.targets.iter().map(|t| t.target).collect::<Vec<_>>(),
        vec![0, 1]
    );
    assert!(
        r3.targets
            .iter()
            .all(|t| t.hp_change > 0 && t.mp_change > 0 && t.qi_change == 0)
    );

    // target_mode 0: restores Qi on single ally (slot 1).
    let r4 = battle
        .resolve_combined_action(0, 504, Some(1), [true; ACTOR_SLOTS], &data)
        .unwrap();
    assert_eq!(r4.targets.len(), 1);
    assert_eq!(r4.targets[0].target, 1);
    assert!(r4.targets[0].qi_change > 0);
    assert_eq!(r4.targets[0].hp_change, 0);
}

#[test]
fn combined_action_redirect_checks_participant_enabled_and_pal3a_zero_weapon_wildcard() {
    let make_rule = |partner_role: u32| fileformats::pal3::gdb::CombinedActionDefinition {
        name: "combo".to_string(),
        id: 509,
        action: 0,
        roles: [101, partner_role, 0, 0],
        formations: [1, 2, 0, 0],
        weapons: [0, 0, 0, 0],
        conditions: [-1, -1, -1, -1],
        target_mode: 3,
        amounts: [-1, 0, 0],
        damage_percent: 0,
    };

    let make_actors = |partner_role: u32, weapon_subtype: u8, partner_enabled: bool| {
        let mut actors = std::array::from_fn(|_| None);
        let mut p0 = actor();
        p0.role_id = Some(101);
        p0.formation = 1;
        p0.weapon_subtype = weapon_subtype;
        let mut p1 = actor();
        p1.role_id = Some(partner_role);
        p1.formation = 2;
        p1.weapon_subtype = weapon_subtype;
        p1.vitals.enabled = partner_enabled;
        actors[0] = Some(p0);
        actors[1] = Some(p1);
        actors[5] = Some(actor());
        actors
    };

    // Native PAL3 `0x4eeb4e` / `0x4eebaa`: requires `vitals.enabled` AND exact weapon match.
    let pal3_rule = make_rule(104);
    let mut pal3_ok = BattleState::new(make_actors(104, 0, true), Opening::PartyReady, 1, 0);
    pal3_ok.set_combined_actions_for_test(crate::GameType::PAL3, vec![pal3_rule.clone()]);
    assert_eq!(pal3_ok.unsupported_attack_redirect(0), Some(509));

    let mut pal3_disabled = BattleState::new(make_actors(104, 0, false), Opening::PartyReady, 1, 0);
    pal3_disabled.set_combined_actions_for_test(crate::GameType::PAL3, vec![pal3_rule.clone()]);
    assert_eq!(pal3_disabled.unsupported_attack_redirect(0), None);

    let mut pal3_weapon_mismatch =
        BattleState::new(make_actors(104, 2, true), Opening::PartyReady, 1, 0);
    pal3_weapon_mismatch.set_combined_actions_for_test(crate::GameType::PAL3, vec![pal3_rule]);
    assert_eq!(pal3_weapon_mismatch.unsupported_attack_redirect(0), None);

    // Native PAL3A `0x4e0744` / `0x4e07a7`: requires `vitals.enabled`, and treats `weapons[i] == 0`
    // as a wildcard matching any equipped weapon subtype.
    let pal3a_rule = make_rule(102);
    let mut pal3a_wildcard = BattleState::new(make_actors(102, 2, true), Opening::PartyReady, 1, 0);
    pal3a_wildcard.set_combined_actions_for_test(crate::GameType::PAL3A, vec![pal3a_rule.clone()]);
    assert_eq!(pal3a_wildcard.unsupported_attack_redirect(0), Some(509));

    let mut pal3a_disabled =
        BattleState::new(make_actors(102, 2, false), Opening::PartyReady, 1, 0);
    pal3a_disabled.set_combined_actions_for_test(crate::GameType::PAL3A, vec![pal3a_rule]);
    assert_eq!(pal3a_disabled.unsupported_attack_redirect(0), None);
}

#[test]
fn enemy_turn_escape_and_7372_attack_up_match_native_4ecd10_4ece88() {
    let mut actors = std::array::from_fn(|_| None);
    actors[0] = Some(actor());
    let mut escaper = actor();
    escaper.turn_escape_chance = 100;
    let mut berserker = actor();
    berserker.role_id = Some(7372);
    actors[5] = Some(escaper);
    actors[6] = Some(berserker);

    let mut battle = BattleState::new(actors, Opening::PartyReady, 1, 0);
    // Enemy 5 escapes on its turn without death_credit.
    battle.process_poison_turn(5).unwrap();
    let e5 = battle.actor(5).unwrap();
    assert!(e5.escaped);
    assert!(!e5.vitals.enabled);
    assert!(e5.vitals.removed);
    assert_eq!(e5.vitals.current.hp, 0);
    assert!(e5.death_credit.is_none());

    // Enemy 7372 gains Attack Up (native state 6) on its 3rd accepted turn, not before.
    battle.process_poison_turn(6).unwrap();
    assert_eq!(battle.actor(6).unwrap().native_condition(6), Some(false));
    battle.process_poison_turn(6).unwrap();
    assert_eq!(battle.actor(6).unwrap().native_condition(6), Some(false));
    battle.process_poison_turn(6).unwrap();
    assert_eq!(battle.actor(6).unwrap().native_condition(6), Some(true));
    assert_eq!(battle.actor(6).unwrap().native_condition(8), Some(false));
    assert_eq!(battle.actor(6).unwrap().native_condition(12), Some(false));

    // Native PAL3A `0x4def26..0x4def4b`: enemy 7372 gains Attack Up (6), Speed Up (12), and Defense Up (8).
    let mut pal3a_actors = std::array::from_fn(|_| None);
    pal3a_actors[0] = Some(actor());
    let mut pal3a_berserker = actor();
    pal3a_berserker.role_id = Some(7372);
    pal3a_actors[5] = Some(pal3a_berserker);
    let mut pal3a_battle = BattleState::new(pal3a_actors, Opening::PartyReady, 1, 0);
    pal3a_battle.set_game(crate::GameType::PAL3A);
    pal3a_battle.process_poison_turn(5).unwrap();
    pal3a_battle.process_poison_turn(5).unwrap();
    pal3a_battle.process_poison_turn(5).unwrap();
    assert_eq!(
        pal3a_battle.actor(5).unwrap().native_condition(6),
        Some(true)
    );
    assert_eq!(
        pal3a_battle.actor(5).unwrap().native_condition(8),
        Some(true)
    );
    assert_eq!(
        pal3a_battle.actor(5).unwrap().native_condition(12),
        Some(true)
    );
}

#[test]
fn pal3a_five_lineup_same_element_boost_forbid_and_five_round_expiry_parity() {
    let mut actors = std::array::from_fn(|_| None);
    let mut hero0 = actor();
    hero0.vitals.current.mp = 200;
    hero0.vitals.maximum.mp = 200;
    let mut hero1 = hero0.clone();
    hero1.vitals.current.hp = 100;
    let mut enemy = actor();
    enemy.vitals.current.hp = 500;
    enemy.vitals.maximum.hp = 500;
    actors[0] = Some(hero0);
    actors[1] = Some(hero1);
    actors[5] = Some(enemy);

    let mut water_spell = fileformats::pal3::gdb::MagicDefinition::default();
    water_spell.id = 401;
    water_spell.name = "water".to_string();
    water_spell.kind = 2;
    water_spell.target_mode = 3;
    water_spell.usable_by = [true; 5];
    water_spell.mp_cost = 10;
    water_spell.prerequisite = -1;
    water_spell.base_effect = -100;
    water_spell.resource_amounts[0] = -100;
    water_spell.elements = [true, false, false, false, false]; // Water = 1

    let mut earth_spell = water_spell.clone();
    earth_spell.id = 402;
    earth_spell.name = "earth".to_string();
    earth_spell.elements = [false, false, false, false, true]; // Earth = 5 (countered by Water)

    let data = crate::openpal3::loaders::stats::test_data_with_combat_items(
        &[],
        &[water_spell, earth_spell],
        &[],
    );
    let mut magic = MagicState::default();
    assert!(magic.learn(0, 401, &data));
    assert!(magic.learn(0, 402, &data));

    let make_battle = || {
        let mut b = BattleState::new(actors.clone(), Opening::PartyReady, 7, 0)
            .with_party_magic(magic.clone());
        b.set_game(crate::GameType::PAL3A);
        b
    };

    // Baseline Water damage without BFA.
    let mut base_battle = make_battle();
    let base_report = base_battle
        .resolve_player_spell(0, 401, SpellTargets::Single(5), [true; ACTOR_SLOTS], &data)
        .unwrap();
    let base_dmg = -base_report.targets[0].hp_change;
    assert!(base_dmg > 0);

    // Ally-owned Water BFA: Water gets +30% (`0x4eaf44`), Earth gets -50% (`0x4eaf86`).
    let mut boost_battle = make_battle();
    boost_battle.set_five_lineup(1, 1);
    let boost_report = boost_battle
        .resolve_player_spell(0, 401, SpellTargets::Single(5), [true; ACTOR_SLOTS], &data)
        .unwrap();
    let boost_dmg = -boost_report.targets[0].hp_change;
    let expected_boost =
        base_dmg + super::super::native_integer((f64::from(base_dmg) * f64::from(0.3_f32)) as f32);
    assert_eq!(boost_dmg, expected_boost);

    let mut counter_battle = make_battle();
    counter_battle.set_five_lineup(1, 1);
    let counter_report = counter_battle
        .resolve_player_spell(0, 402, SpellTargets::Single(5), [true; ACTOR_SLOTS], &data)
        .unwrap();
    let counter_dmg = -counter_report.targets[0].hp_change;
    assert_eq!(counter_dmg, base_dmg - base_dmg / 2);

    // Enemy-owned Water BFA forbids player from casting single-element Water (`IsForbidWithBFA`),
    // while allowing Earth and dual-element spells.
    let mut forbid_battle = make_battle();
    forbid_battle.set_five_lineup(1, 2);
    assert_eq!(
        forbid_battle
            .resolve_player_spell(0, 401, SpellTargets::Single(5), [true; ACTOR_SLOTS], &data)
            .unwrap_err(),
        SpellError::ForbiddenByField
    );
    assert!(
        forbid_battle
            .resolve_player_spell(0, 402, SpellTargets::Single(5), [true; ACTOR_SLOTS], &data)
            .is_ok()
    );
    assert!(!forbid_battle.is_spell_forbidden_by_five_lineup(0, [true, true, false, false, false]));

    // 5-round BFA expiry (`InitBFACounter` + `CheckBFARound`):
    // non-owner party slot and enemy turns do not advance the counter; 5 owner turns expire it.
    let mut round_battle = make_battle();
    round_battle.set_five_lineup(2, 1);
    round_battle.check_five_lineup_round(1);
    round_battle.check_five_lineup_round(5);
    for _ in 0..4 {
        round_battle.check_five_lineup_round(0);
        assert_eq!(round_battle.five_lineup_element(), 2);
    }
    round_battle.check_five_lineup_round(0);
    assert_eq!(round_battle.five_lineup_element(), 0);
    assert_eq!(round_battle.five_lineup_owner(), 0);

    // If slot 0 dies, ownership reassigns to the first alive party slot (slot 1).
    round_battle.set_five_lineup(3, 2);
    round_battle.check_five_lineup_round(0); // round 1 on slot 0
    round_battle.mutate_hp_for_test(0, -20_000);
    for _ in 0..3 {
        round_battle.check_five_lineup_round(1); // rounds 2, 3, 4 on reassigned slot 1
        assert_eq!(round_battle.five_lineup_element(), 3);
    }
    round_battle.check_five_lineup_round(1); // round 5 expires BFA
    assert_eq!(round_battle.five_lineup_element(), 0);
}

#[test]
fn enemy_7378_and_7395_summoning_matches_native_4eceab_4f8bb0() {
    // Find a seed whose first u15 draw satisfies `(draw & 0x3ff) < 51`.
    let low_seed = (0u32..10_000)
        .find(|&s| (CombatRng::new(s).next_u15() & 0x3ff) < 51)
        .expect("seed with < 51 / 1024 draw");

    // 7378: no roll on turns 1..2; on turn >= 3 summons into first empty OR dead slot.
    let mut actors = std::array::from_fn(|_| None);
    actors[0] = Some(actor());
    let mut dead = actor();
    dead.vitals.enabled = false;
    dead.vitals.current.hp = 0;
    actors[5] = Some(dead);
    let mut summoner_7378 = actor();
    summoner_7378.role_id = Some(7378);
    summoner_7378.vitals.current.hp = 40;
    actors[6] = Some(summoner_7378);

    let mut battle = BattleState::new(actors, Opening::PartyReady, low_seed, 0);
    let (_, s1) = battle
        .process_poison_turn_with_notices(6, [false; ACTOR_SLOTS], |_, _| false)
        .unwrap();
    let (_, s2) = battle
        .process_poison_turn_with_notices(6, [false; ACTOR_SLOTS], |_, _| false)
        .unwrap();
    assert_eq!(s1, None);
    assert_eq!(s2, None);
    assert_eq!(battle.rng().draws(), 0);
    let (_, s3) = battle
        .process_poison_turn_with_notices(6, [false; ACTOR_SLOTS], |_, _| false)
        .unwrap();
    assert_eq!(s3, Some((5, 7378)));
    let cloned = battle.actor(5).unwrap();
    assert_eq!(cloned.role_id, Some(7378));
    assert!(cloned.vitals.enabled);
    assert_eq!(cloned.vitals.current.hp, cloned.vitals.maximum.hp);
    assert_eq!(cloned.formation, 1);
    assert_eq!(battle.timeline().meter(5).unwrap().ready, 0);

    // 7395: only rolls on turn == 2, and skips dead slot 5 to summon into empty slot 7.
    let mut actors = std::array::from_fn(|_| None);
    actors[0] = Some(actor());
    let mut dead = actor();
    dead.vitals.enabled = false;
    dead.vitals.current.hp = 0;
    actors[5] = Some(dead);
    let mut summoner_7395 = actor();
    summoner_7395.role_id = Some(7395);
    actors[6] = Some(summoner_7395);

    let mut battle = BattleState::new(actors, Opening::PartyReady, low_seed, 0);
    let (_, s1) = battle
        .process_poison_turn_with_notices(6, [false; ACTOR_SLOTS], |_, _| false)
        .unwrap();
    assert_eq!(s1, None);
    assert_eq!(battle.rng().draws(), 0);
    let (_, s2) = battle
        .process_poison_turn_with_notices(6, [false; ACTOR_SLOTS], |_, _| false)
        .unwrap();
    assert_eq!(s2, Some((7, 7395)));
    assert!(!battle.actor(5).unwrap().vitals.enabled);
    let cloned = battle.actor(7).unwrap();
    assert_eq!(cloned.role_id, Some(7395));
    assert_eq!(cloned.formation, 3);
    assert!(battle.timeline().meter(7).is_some());
    // Turn 3 must not roll again for 7395.
    let draws_after_t2 = battle.rng().draws();
    let (_, s3) = battle
        .process_poison_turn_with_notices(6, [false; ACTOR_SLOTS], |_, _| false)
        .unwrap();
    assert_eq!(s3, None);
    assert_eq!(battle.rng().draws(), draws_after_t2);
}

#[test]
fn boss_738_transforms_in_place_into_739_at_zero_hp_without_dying() {
    use fileformats::pal3::gdb::RoleDefinition;

    let mut role_739 = RoleDefinition::default();
    role_739.id = 739;
    role_739.model = "B39".to_owned();
    role_739.level = 60;
    role_739.attributes[0] = 9000; // hp
    role_739.attributes[2] = 500; // mp
    role_739.attributes[5] = 45; // speed
    let data = crate::openpal3::loaders::stats::test_data_with_combat_items(&[role_739], &[], &[]);

    let mut actors = std::array::from_fn(|_| None);
    actors[0] = Some(PhysicalActor::new(
        30,
        Attributes {
            hp: 500,
            qi: 0,
            mp: 100,
            attack: 100,
            defense: 20,
            speed: 20,
            luck: 10,
            elements: [0; 5],
        },
        Resources {
            hp: 500,
            qi: 0,
            mp: 100,
        },
    ));
    let mut boss = PhysicalActor::new(
        50,
        Attributes {
            hp: 100,
            qi: 0,
            mp: 100,
            attack: 80,
            defense: 20,
            speed: 25,
            luck: 10,
            elements: [0; 5],
        },
        Resources {
            hp: 100,
            qi: 0,
            mp: 100,
        },
    );
    boss.role_id = Some(738);
    boss.formation = 2;
    boss.chaos = true;
    actors[5] = Some(boss);

    let mut battle = BattleState::new(actors, Opening::PartyReady, 1, 0);
    assert_eq!(battle.apply_hp(5, -200, 0), -100);
    // 738 does NOT die: pending_deaths stays false, death_credit stays None, conditions cleared.
    assert!(!battle.pending_deaths[5]);
    assert!(battle.actor(5).unwrap().death_credit.is_none());
    assert!(!battle.actor(5).unwrap().chaos);
    assert_eq!(battle.take_pending_boss_transforms(), vec![(5, 739)]);
    assert!(battle.take_pending_boss_transforms().is_empty());

    let profile = battle
        .apply_boss_transform(5, 739, &data)
        .expect("739 role definition should transform slot 5");
    assert_eq!(profile.role_id, 739);
    let transformed = battle.actor(5).unwrap();
    assert_eq!(transformed.role_id, Some(739));
    assert_eq!(transformed.formation, 2);
    assert!(transformed.vitals.enabled);
    assert_eq!(transformed.vitals.current.hp, 9000);
    assert_eq!(transformed.vitals.maximum.hp, 9000);
    assert_eq!(battle.timeline().meter(5).unwrap().ready, 0);
}

#[test]
fn pal3a_skills_4301_hp_drain_and_4504_mp_drain_parity() {
    let mut skill_4301 = fileformats::pal3::gdb::MagicDefinition::default();
    skill_4301.id = 0x10cd;
    skill_4301.name = "4301".to_owned();
    skill_4301.kind = 0;
    skill_4301.target_mode = 3;
    skill_4301.qi_cost = 10;
    skill_4301.prerequisite = -1;
    skill_4301.resource_amounts[0] = -100;
    skill_4301.usable_by[2] = true;

    let mut skill_4504 = fileformats::pal3::gdb::MagicDefinition::default();
    skill_4504.id = 0x1198;
    skill_4504.name = "4504".to_owned();
    skill_4504.kind = 0;
    skill_4504.target_mode = 3;
    skill_4504.qi_cost = 10;
    skill_4504.prerequisite = -1;
    skill_4504.resource_amounts[0] = -60;
    skill_4504.usable_by[4] = true;

    let data = crate::openpal3::loaders::stats::test_data_with_combat_for_game(
        crate::GameType::PAL3A,
        &[],
        &[skill_4301, skill_4504],
        &[],
    );

    let mut actors = std::array::from_fn(|_| None);
    let mut pengxu = actor();
    pengxu.vitals.maximum.hp = 300;
    pengxu.vitals.current.hp = 100;
    pengxu.vitals.current.qi = 50;
    actors[2] = Some(pengxu);

    let mut yuange = actor();
    yuange.vitals.maximum.mp = 200;
    yuange.vitals.current.mp = 20;
    yuange.vitals.current.qi = 50;
    actors[4] = Some(yuange);

    let mut enemy = actor();
    enemy.vitals.maximum.hp = 500;
    enemy.vitals.current.hp = 500;
    actors[5] = Some(enemy);

    let mut magic = crate::openpal3::states::magic::MagicState::default();
    magic.learn(2, 0x10cd, &data);
    magic.learn(4, 0x1198, &data);

    let mut battle = BattleState::new(actors, Opening::PartyReady, 1, 0).with_party_magic(magic);
    battle.set_game(crate::GameType::PAL3A);

    // PAL3A `0x4e3ab8`: 0x10cd (4301) heals caster by abs((hp_before - hp_after) / 2).
    let r1 = battle
        .resolve_player_skill(2, 0x10cd, SpellTargets::Single(5), None, &data)
        .expect("PAL3A 0x10cd should resolve");
    let dealt = r1.targets[0].hp_change.abs();
    assert!(dealt > 0);
    assert_eq!(r1.source_hp_change, dealt / 2);
    assert_eq!(battle.actor(2).unwrap().vitals.current.hp, 100 + dealt / 2);

    // PAL3A `0x4e3abf`: 0x1198 (4504) restores caster MP by abs(hp_change).
    let r2 = battle
        .resolve_player_skill(4, 0x1198, SpellTargets::Single(5), None, &data)
        .expect("PAL3A 0x1198 should resolve");
    let dealt2 = r2.targets[0].hp_change.abs();
    assert!(dealt2 > 0);
    assert_eq!(r2.source_mp_change, dealt2);
    assert_eq!(battle.actor(4).unwrap().vitals.current.mp, 20 + dealt2);
}

#[test]
fn pal3a_low_cash_title_requires_a_published_gold_theft() {
    for (cash, gold, items, allocate, credited) in [
        (48, 1, 0, true, 1),
        (49, 1, 0, true, 0),
        (48, 0, 1, true, 0),
        (48, 1, 0, false, 0),
    ] {
        let mut actors = std::array::from_fn(|_| None);
        let mut hero = actor();
        hero.steal_chance_percent = 100;
        actors[0] = Some(hero);
        let mut enemy = actor();
        enemy.steal_pool = StealPool {
            money: gold,
            item_id: 6001,
            item_count: items,
        };
        actors[5] = Some(enemy);
        let mut battle = BattleState::new(actors, Opening::PartyReady, 1, cash);
        battle.set_game(crate::GameType::PAL3A);
        let report = battle
            .resolve_physical_with_theft_notice(0, 5, || allocate)
            .unwrap();
        assert_eq!(report.theft.unwrap().money, if allocate { gold } else { 0 });
        assert_eq!(battle.take_low_cash_transactions(), credited);
    }
}

#[test]
fn pal3a_low_cash_title_counts_money_shield_even_at_zero() {
    let make_battle = |game, cash| {
        let mut actors = std::array::from_fn(|_| None);
        let mut hero = actor();
        hero.money_shield_set = true;
        actors[0] = Some(hero);
        let mut battle = BattleState::new(actors, Opening::Normal, 1, cash);
        battle.set_game(game);
        battle
    };
    for (game, cash, remaining, credits) in [
        (crate::GameType::PAL3A, 60, 50, 0),
        (crate::GameType::PAL3A, 59, 49, 1),
        (crate::GameType::PAL3A, 4, 0, 1),
        (crate::GameType::PAL3A, 0, 0, 1),
        (crate::GameType::PAL3, 0, 0, 0),
    ] {
        let mut battle = make_battle(game, cash);
        battle.mutate_hp_for_test(0, -10);
        assert_eq!(battle.money(), remaining);
        assert_eq!(battle.take_low_cash_transactions(), credits);
        assert_eq!(battle.take_low_cash_transactions(), 0);
    }
}

#[test]
fn pal3a_money_skills_4106_and_4206_match_native_cost_and_heal() {
    let mut skill_4106 = fileformats::pal3::gdb::MagicDefinition::default();
    skill_4106.id = 0x100a;
    skill_4106.name = "4106".to_owned();
    skill_4106.kind = 0;
    skill_4106.target_mode = 2;
    skill_4106.qi_cost = 10;
    skill_4106.prerequisite = 10;
    skill_4106.prerequisite_value = 0;
    skill_4106.usable_by[0] = true;

    let mut skill_4206 = fileformats::pal3::gdb::MagicDefinition::default();
    skill_4206.id = 0x106e;
    skill_4206.name = "4206".to_owned();
    skill_4206.kind = 0;
    skill_4206.target_mode = 3;
    skill_4206.qi_cost = 10;
    skill_4206.prerequisite = 10;
    skill_4206.prerequisite_value = 500;
    skill_4206.resource_amounts[0] = -120;
    skill_4206.usable_by[1] = true;

    let data = crate::openpal3::loaders::stats::test_data_with_combat_for_game(
        crate::GameType::PAL3A,
        &[],
        &[skill_4106, skill_4206],
        &[],
    );

    let make_battle = |money: i32| {
        let mut actors = std::array::from_fn(|_| None);
        let mut leader = actor();
        leader.level = 15;
        leader.vitals.maximum.hp = 500;
        leader.vitals.current.hp = 200;
        leader.vitals.current.qi = 50;
        actors[0] = Some(leader);

        let mut ally = actor();
        ally.vitals.maximum.hp = 500;
        ally.vitals.current.hp = 150;
        ally.vitals.current.qi = 50;
        actors[1] = Some(ally);

        let mut enemy = actor();
        enemy.vitals.maximum.hp = 500;
        enemy.vitals.current.hp = 500;
        actors[5] = Some(enemy);

        let mut magic = crate::openpal3::states::magic::MagicState::default();
        magic.learn(0, 0x100a, &data);
        magic.learn(1, 0x106e, &data);

        let mut battle =
            BattleState::new(actors, Opening::PartyReady, 1, money).with_party_magic(magic);
        battle.set_game(crate::GameType::PAL3A);
        battle
    };

    // Native PAL3A `0x4e8445`: required = (slot0.level + 20) * alive_party * 2 = 35 * 2 * 2 = 140.
    let all_allies = SpellTargets::Group([
        true, true, false, false, false, false, false, false, false, false, false,
    ]);
    let mut poor_4106 = make_battle(139);
    assert_eq!(
        poor_4106
            .resolve_player_skill(0, 0x100a, all_allies, None, &data)
            .unwrap_err(),
        SpellError::InsufficientMp
    );

    let mut rich_4106 = make_battle(140);
    let report = rich_4106
        .resolve_player_skill(0, 0x100a, all_allies, None, &data)
        .expect("PAL3A 0x100a should resolve with >= 140 money");
    // Native PAL3A `0x4e0d0e`: heal = slot0.level * 2 + 40 = 70 per target.
    assert_eq!(report.targets.len(), 2);
    assert!(report.targets.iter().all(|t| t.hp_change == 70));
    // Native PAL3A `0x4e3ec5`: deducts last_hp_delta (70).
    assert_eq!(report.money_change, -70);
    assert_eq!(rich_4106.money(), 70);

    // Native PAL3A `0x4e8432`: 0x106e requires money >= 3000 even when prerequisite_value is 500.
    let mut poor_4206 = make_battle(2999);
    assert_eq!(
        poor_4206
            .resolve_player_skill(1, 0x106e, SpellTargets::Single(5), None, &data)
            .unwrap_err(),
        SpellError::InsufficientMp
    );

    let mut rich_4206 = make_battle(3000);
    let report_4206 = rich_4206
        .resolve_player_skill(1, 0x106e, SpellTargets::Single(5), None, &data)
        .expect("PAL3A 0x106e should resolve with >= 3000 money");
    assert_eq!(report_4206.money_change, -500);
    assert_eq!(rich_4206.money(), 2500);
}

#[test]
fn pal3a_enemy_spell_specials_7345_free_cast_7312_suicide_and_7811_quad_buff() {
    let mut spell_308 = fileformats::pal3::gdb::MagicDefinition::default();
    spell_308.id = 308;
    spell_308.name = "308".to_owned();
    spell_308.kind = 2;
    spell_308.target_mode = 3;
    spell_308.mp_cost = 25;
    spell_308.qi_cost = 10;
    spell_308.prerequisite = -1;
    spell_308.resource_amounts[0] = -40;
    spell_308.elements = [false, false, true, false, false];
    spell_308.usable_by[0] = true;

    let data = crate::openpal3::loaders::stats::test_data_with_combat_for_game(
        crate::GameType::PAL3A,
        &[],
        &[spell_308],
        &[],
    );

    let mut actors = std::array::from_fn(|_| None);
    let mut hero = actor();
    hero.vitals.maximum.hp = 500;
    hero.vitals.current.hp = 500;
    hero.vitals.current.mp = 100;
    hero.vitals.current.qi = 100;
    actors[0] = Some(hero);

    let mut e7345 = actor();
    e7345.role_id = Some(7345);
    e7345.vitals.maximum.hp = 500;
    e7345.vitals.current.hp = 500;
    e7345.vitals.current.mp = 100;
    e7345.vitals.current.qi = 100;
    actors[5] = Some(e7345);

    let mut e7312 = actor();
    e7312.role_id = Some(7312);
    e7312.vitals.maximum.hp = 500;
    e7312.vitals.current.hp = 500;
    e7312.vitals.current.mp = 100;
    e7312.vitals.current.qi = 100;
    actors[6] = Some(e7312);

    let mut e7811 = actor();
    e7811.role_id = Some(7811);
    e7811.vitals.maximum.hp = 500;
    e7811.vitals.current.hp = 500;
    actors[7] = Some(e7811);

    let mut magic = crate::openpal3::states::magic::MagicState::default();
    magic.learn(0, 308, &data);

    let mut battle = BattleState::new(actors, Opening::PartyReady, 1, 0).with_party_magic(magic);
    battle.set_game(crate::GameType::PAL3A);

    // 1. Enemy 7345 (`0x1cb1`) casts spell 308 with zero MP/Qi cost (`0x4e2b1c`).
    let profile_7345 = EnemyAiProfile::from_role(&fileformats::pal3::gdb::RoleDefinition {
        id: 7345,
        spells: [308, 0, 0, 0],
        ..Default::default()
    });
    let r_7345 = battle
        .resolve_enemy_spell(
            5,
            &profile_7345,
            308,
            SpellTargets::Single(0),
            [true; ACTOR_SLOTS],
            &data,
        )
        .expect("7345 spell should resolve");
    assert_eq!(r_7345.mp_change, 0);
    assert!(!r_7345.pal3a_self_destruct);
    assert_eq!(r_7345.qi_change, 0);
    assert_eq!(battle.actor(5).unwrap().vitals.current.mp, 100);
    assert_eq!(battle.actor(5).unwrap().vitals.current.qi, 100);

    // 2. Enemy 7312 (`0x1c90`) casting spell 308 (`0x134`) pays cost and self-destructs (`0x4ea12e`).
    let profile_7312 = EnemyAiProfile::from_role(&fileformats::pal3::gdb::RoleDefinition {
        id: 7312,
        spells: [308, 0, 0, 0],
        ..Default::default()
    });
    let r_7312 = battle
        .resolve_enemy_spell(
            6,
            &profile_7312,
            308,
            SpellTargets::Single(0),
            [true; ACTOR_SLOTS],
            &data,
        )
        .expect("7312 spell 308 should resolve");
    assert_eq!(r_7312.mp_change, -25);
    assert!(r_7312.pal3a_self_destruct);
    assert_eq!(battle.actor(6).unwrap().vitals.current.hp, 0);

    // 3. Enemy 7811 (`0x1e83`) hit by pure `elements[2]` spell gains states 6, 8, 10, 12 (`0x4e2a22`).
    battle
        .resolve_player_spell(0, 308, SpellTargets::Single(7), [true; ACTOR_SLOTS], &data)
        .expect("player spell 308 on 7811 should resolve");
    let target_7811 = battle.actor(7).unwrap();
    for state_id in [6, 8, 10, 12] {
        assert_eq!(
            target_7811.native_condition(state_id),
            Some(true),
            "7811 should gain native state {state_id}"
        );
    }
}

#[test]
fn pal3_enemy_7312_self_destructs_on_spell_210_not_308() {
    let mut spell_210 = fileformats::pal3::gdb::MagicDefinition::default();
    spell_210.id = 210;
    spell_210.name = "210".to_owned();
    spell_210.kind = 2;
    spell_210.target_mode = 3;
    spell_210.mp_cost = 10;
    spell_210.prerequisite = -1;
    spell_210.resource_amounts[0] = -40;

    let mut spell_308 = spell_210.clone();
    spell_308.id = 308;
    spell_308.name = "308".to_owned();

    let data = crate::openpal3::loaders::stats::test_data_with_combat_for_game(
        crate::GameType::PAL3,
        &[],
        &[spell_210, spell_308],
        &[],
    );

    let mut actors = std::array::from_fn(|_| None);
    let mut hero = actor();
    hero.vitals.maximum.hp = 500;
    hero.vitals.current.hp = 500;
    actors[0] = Some(hero);

    let mut e7312 = actor();
    e7312.role_id = Some(7312);
    e7312.vitals.maximum.hp = 500;
    e7312.vitals.current.hp = 500;
    e7312.vitals.current.mp = 100;
    actors[5] = Some(e7312);

    let mut battle = BattleState::new(actors, Opening::PartyReady, 1, 0);
    battle.set_game(crate::GameType::PAL3);
    let profile = EnemyAiProfile::from_role(&fileformats::pal3::gdb::RoleDefinition {
        id: 7312,
        spells: [210, 308, 0, 0],
        ..Default::default()
    });

    // Spell 308 is PAL3A's suicide spell and must NOT kill 7312 in PAL3.
    battle
        .resolve_enemy_spell(
            5,
            &profile,
            308,
            SpellTargets::Single(0),
            [true; ACTOR_SLOTS],
            &data,
        )
        .expect("7312 spell 308 should resolve");
    assert_eq!(battle.actor(5).unwrap().vitals.current.hp, 500);

    // Spell 210 (`0xd2`) triggers native PAL3 `0x4f13e1` -> `0x4f90f0` (`HandleSuicide`).
    let report = battle
        .resolve_enemy_spell(
            5,
            &profile,
            210,
            SpellTargets::Single(0),
            [true; ACTOR_SLOTS],
            &data,
        )
        .expect("7312 spell 210 should resolve");
    assert!(!report.pal3a_self_destruct);
    assert_eq!(battle.actor(5).unwrap().vitals.current.hp, 0);
}

#[test]
fn pal3a_enemy_7811_escapes_on_normal_attack_and_914_steals_single_item() {
    let mut actors = std::array::from_fn(|_| None);
    let mut hero = actor();
    hero.attributes.attack = 120;
    hero.vitals.maximum.hp = 500;
    hero.vitals.current.hp = 500;
    actors[0] = Some(hero);

    let mut e7811 = actor();
    e7811.role_id = Some(7811);
    e7811.vitals.maximum.hp = 500;
    e7811.vitals.current.hp = 500;
    actors[5] = Some(e7811);

    let mut thief = actor();
    thief.normal_attack = 914;
    thief.attributes.attack = 120;
    thief.vitals.maximum.hp = 500;
    thief.vitals.current.hp = 500;
    actors[6] = Some(thief);

    let mut battle = BattleState::new(actors.clone(), Opening::PartyReady, 1, 0);
    battle.set_game(crate::GameType::PAL3A);

    // 1. Normal physical attack on enemy 7811 (`0x1e83`) makes it escape immediately (`0x4e24ae`).
    let attack = battle
        .resolve_physical(0, 5)
        .expect("normal attack on 7811 should resolve");
    assert!(!attack.evaded);
    let fled = battle.actor(5).unwrap();
    assert!(fled.escaped);
    assert!(fled.vitals.removed);
    assert!(!fled.vitals.enabled);
    assert_eq!(fled.vitals.current.hp, 0);
    assert!(!battle.take_deaths()[5]);

    // 2. Enemy attack 914 (`SpecAffect(28)`) removes quantity 1 in PAL3A (`0x4e37f1`).
    let mut herb = fileformats::pal3::gdb::ItemDefinition::default();
    herb.id = 6001;
    herb.category = 1;
    herb.amounts[0] = 50;
    let data = crate::openpal3::loaders::stats::test_data_with_combat_for_game(
        crate::GameType::PAL3A,
        &[],
        &[],
        &[herb],
    );
    let mut inv = crate::openpal3::states::inventory::InventoryState::default();
    inv.add_stack(6001, 3);

    // Retry with increasing seeds until the 914 proc rolls and steals 1 item (leaving 2).
    let mut stolen = None;
    for seed in 1..200u32 {
        let mut b = BattleState::new(actors.clone(), Opening::PartyReady, seed, 0);
        b.set_game(crate::GameType::PAL3A);
        let mut test_inv = inv.clone();
        if let Ok(r) = b.resolve_physical_with_inventory(6, 0, &mut test_inv, &data)
            && r.stolen_player_item == Some(6001)
        {
            stolen = Some(test_inv.quantity(6001));
            break;
        }
    }
    assert_eq!(stolen, Some(2));

    // 3. PAL3A `AttackSpecAffect` (`0x4e3515`): 932 -> Water poison (state 1), 933 -> Wind poison (state 3).
    let mut actors_932 = actors.clone();
    actors_932[6].as_mut().unwrap().normal_attack = 932;
    let mut procced_water = false;
    for seed in 1..200u32 {
        let mut b = BattleState::new(actors_932.clone(), Opening::PartyReady, seed, 0);
        b.set_game(crate::GameType::PAL3A);
        if b.resolve_physical(6, 0).is_ok() && b.actor(0).unwrap().poison.active[0] {
            procced_water = true;
            break;
        }
    }
    assert!(procced_water);

    let mut actors_933 = actors;
    actors_933[6].as_mut().unwrap().normal_attack = 933;
    let mut procced_wind = false;
    for seed in 1..200u32 {
        let mut b = BattleState::new(actors_933.clone(), Opening::PartyReady, seed, 0);
        b.set_game(crate::GameType::PAL3A);
        if b.resolve_physical(6, 0).is_ok() && b.actor(0).unwrap().poison.active[2] {
            procced_wind = true;
            break;
        }
    }
    assert!(procced_wind);
}

#[test]
fn pal3a_spec_effect_29_spawns_chonglou_clones_7364_and_7365() {
    let mut clone_a = fileformats::pal3::gdb::RoleDefinition::default();
    clone_a.id = 7364;
    clone_a.level = 30;
    clone_a.attributes[0] = 500;
    clone_a.attributes[5] = 12;
    let mut clone_b = fileformats::pal3::gdb::RoleDefinition::default();
    clone_b.id = 7365;
    clone_b.level = 30;
    clone_b.attributes[0] = 500;
    clone_b.attributes[5] = 12;
    let mut caster_role = fileformats::pal3::gdb::RoleDefinition::default();
    caster_role.id = 7363;
    caster_role.spells[0] = 4999;

    let mut spell = fileformats::pal3::gdb::MagicDefinition::default();
    spell.id = 4999;
    spell.kind = 2;
    spell.target_mode = 3;
    spell.spec_effect = 29;
    spell.prerequisite = -1;
    spell.allow_moving_target = true;

    let profile = EnemyAiProfile::from_role(&caster_role);
    let data = crate::openpal3::loaders::stats::test_data_with_combat_for_game(
        crate::GameType::PAL3A,
        &[clone_a, clone_b, caster_role],
        &[spell],
        &[],
    );

    let mut actors: [Option<PhysicalActor>; ACTOR_SLOTS] = std::array::from_fn(|_| None);
    let mut h = actor();
    h.vitals.maximum.hp = 500;
    h.vitals.current.hp = 500;
    actors[0] = Some(h);
    let mut e = actor();
    e.vitals.maximum.hp = 500;
    e.vitals.current.hp = 500;
    actors[6] = Some(e);

    let mut pal3a = BattleState::new(actors.clone(), Opening::PartyReady, 7, 0);
    pal3a.set_game(crate::GameType::PAL3A);
    pal3a
        .resolve_enemy_spell(
            6,
            &profile,
            4999,
            SpellTargets::Single(0),
            [true; ACTOR_SLOTS],
            &data,
        )
        .unwrap();
    let summons = pal3a.take_pending_summons();
    assert_eq!(summons.len(), 2);
    assert_eq!(summons[0].1, 7364);
    assert_eq!(summons[1].1, 7365);
    assert_ne!(summons[0].0, 6);
    assert_ne!(summons[1].0, 6);
    assert_ne!(summons[0].0, summons[1].0);
    assert!((6..=10).contains(&summons[0].0));
    assert!((6..=10).contains(&summons[1].0));
    assert_eq!(pal3a.actor(summons[0].0).unwrap().role_id, Some(7364));
    assert_eq!(pal3a.actor(summons[1].0).unwrap().role_id, Some(7365));

    // When more than one enemy is already alive, `HandleChongLouAnamo` (`0x4ea0b6`) does not summon.
    pal3a
        .resolve_enemy_spell(
            6,
            &profile,
            4999,
            SpellTargets::Single(0),
            [true; ACTOR_SLOTS],
            &data,
        )
        .unwrap();
    assert!(pal3a.take_pending_summons().is_empty());

    // PAL3 uses `[7369, 7368, 7370]` (not `7364`/`7365`), so with only PAL3A roles present it spawns nothing.
    let mut pal3 = BattleState::new(actors, Opening::PartyReady, 7, 0);
    pal3.resolve_enemy_spell(
        6,
        &profile,
        4999,
        SpellTargets::Single(0),
        [true; ACTOR_SLOTS],
        &data,
    )
    .unwrap();
    assert!(pal3.take_pending_summons().is_empty());
}

#[test]
fn pal3_spec_effect_29_spawns_clones_into_slots_5_and_7() {
    let mut role_a = fileformats::pal3::gdb::RoleDefinition::default();
    role_a.id = 7368;
    role_a.name = "CloneA".to_owned();
    role_a.level = 30;
    role_a.attributes[0] = 300;
    role_a.attributes[5] = 12;
    let mut role_b = role_a.clone();
    role_b.id = 7369;
    role_b.name = "CloneB".to_owned();
    let mut role_c = role_a.clone();
    role_c.id = 7370;
    role_c.name = "CloneC".to_owned();

    let mut caster_role = fileformats::pal3::gdb::RoleDefinition::default();
    caster_role.id = 7360;
    caster_role.spells = [4999, 0, 0, 0];

    let mut spell = fileformats::pal3::gdb::MagicDefinition::default();
    spell.id = 4999;
    spell.spec_effect = 29;
    spell.kind = 2;
    spell.target_mode = 3;
    spell.prerequisite = -1;
    spell.allow_moving_target = true;

    let profile = EnemyAiProfile::from_role(&caster_role);
    let data = crate::openpal3::loaders::stats::test_data_with_combat_for_game(
        crate::GameType::PAL3,
        &[role_a, role_b, role_c, caster_role],
        &[spell],
        &[],
    );

    let mut actors: [Option<PhysicalActor>; ACTOR_SLOTS] = std::array::from_fn(|_| None);
    let mut h = actor();
    h.vitals.maximum.hp = 500;
    h.vitals.current.hp = 500;
    actors[0] = Some(h);
    let mut e = actor();
    e.vitals.maximum.hp = 500;
    e.vitals.current.hp = 500;
    actors[6] = Some(e);

    let mut battle = BattleState::new(actors.clone(), Opening::PartyReady, 7, 0);
    battle
        .resolve_enemy_spell(
            6,
            &profile,
            4999,
            SpellTargets::Single(0),
            [true; ACTOR_SLOTS],
            &data,
        )
        .unwrap();
    let summons = battle.take_pending_summons();
    assert_eq!(summons.len(), 2);
    assert_eq!(summons[0].0, 5);
    assert_eq!(summons[1].0, 7);
    assert_ne!(summons[0].1, summons[1].1);
    assert!([7368, 7369, 7370].contains(&summons[0].1));
    assert!([7368, 7369, 7370].contains(&summons[1].1));
    assert_eq!(battle.actor(5).unwrap().role_id, Some(summons[0].1));
    assert_eq!(battle.actor(7).unwrap().role_id, Some(summons[1].1));

    // Native PAL3 `0x4f8ffe..0x4f902e`: if slot 5 is already occupied by the lone alive enemy, do not spawn.
    let mut occupied5 = actors;
    occupied5[5] = occupied5[6].take();
    let mut blocked = BattleState::new(occupied5, Opening::PartyReady, 7, 0);
    blocked
        .resolve_enemy_spell(
            5,
            &profile,
            4999,
            SpellTargets::Single(0),
            [true; ACTOR_SLOTS],
            &data,
        )
        .unwrap();
    assert!(blocked.take_pending_summons().is_empty());
}

#[test]
fn spell_spec_effect_1_2_25_apply_random_poison_flee_and_formation_shuffle() {
    let mut spell_poison = fileformats::pal3::gdb::MagicDefinition::default();
    spell_poison.id = 4901;
    spell_poison.spec_effect = 1;
    spell_poison.kind = 2;
    spell_poison.target_mode = 3;
    spell_poison.prerequisite = -1;
    spell_poison.allow_moving_target = true;

    let mut spell_flee = spell_poison.clone();
    spell_flee.id = 4902;
    spell_flee.spec_effect = 2;
    spell_flee.kind = 1;
    spell_flee.target_mode = 1;
    spell_flee.usable_by = [true; 5];
    spell_flee.elements[0] = true;

    let mut spell_shuffle = spell_poison.clone();
    spell_shuffle.id = 4903;
    spell_shuffle.spec_effect = 25;

    let mut caster_role = fileformats::pal3::gdb::RoleDefinition::default();
    caster_role.id = 7361;
    caster_role.spells = [4901, 4903, 0, 0];
    let profile = EnemyAiProfile::from_role(&caster_role);

    let data = crate::openpal3::loaders::stats::test_data_with_combat_for_game(
        crate::GameType::PAL3,
        &[caster_role],
        &[spell_poison, spell_flee, spell_shuffle],
        &[],
    );

    let mut actors: [Option<PhysicalActor>; ACTOR_SLOTS] = std::array::from_fn(|_| None);
    for slot in 0..3 {
        let mut h = actor();
        h.vitals.maximum.hp = 500;
        h.vitals.current.hp = 500;
        h.formation = (slot + 1) as i32;
        actors[slot] = Some(h);
    }
    let mut e = actor();
    e.vitals.maximum.hp = 500;
    e.vitals.current.hp = 500;
    actors[5] = Some(e);

    let mut magic = MagicState::default();
    magic.learn(0, 4902, &data);
    let mut battle = BattleState::new(actors, Opening::PartyReady, 11, 0).with_party_magic(magic);

    // SpecAffect(1): random 5-element poison on unpoisoned target.
    let r_poison = battle
        .resolve_enemy_spell(
            5,
            &profile,
            4901,
            SpellTargets::Single(0),
            [true; ACTOR_SLOTS],
            &data,
        )
        .unwrap();
    assert!(r_poison.targets[0].poison_changed);
    assert_eq!(
        battle
            .actor(0)
            .unwrap()
            .poison
            .active
            .iter()
            .filter(|&&p| p)
            .count(),
        1
    );

    // SpecAffect(2): guaranteed battle escape request.
    let r_flee = battle
        .resolve_player_spell(0, 4902, SpellTargets::Single(0), [true; ACTOR_SLOTS], &data)
        .unwrap();
    assert!(r_flee.flee_requested);

    // SpecAffect(25): shuffles party formation positions into distinct slots in 1..=6.
    let r_shuffle = battle
        .resolve_enemy_spell(
            5,
            &profile,
            4903,
            SpellTargets::Single(0),
            [true; ACTOR_SLOTS],
            &data,
        )
        .unwrap();
    assert!(r_shuffle.formations_shuffled);
    let formations: Vec<i32> = (0..3)
        .map(|slot| battle.actor(slot).unwrap().formation)
        .collect();
    assert!(formations.iter().all(|&f| (1..=6).contains(&f)));
    assert_ne!(formations[0], formations[1]);
    assert_ne!(formations[0], formations[2]);
    assert_ne!(formations[1], formations[2]);
}

#[test]
fn pal3a_check_ground_effect_grants_water_mp_regen_and_elemental_1_round_buffs() {
    let mut actors: [Option<PhysicalActor>; ACTOR_SLOTS] = std::array::from_fn(|_| None);
    let mut center = actor();
    center.vitals.maximum.hp = 500;
    center.vitals.current.hp = 500;
    center.vitals.maximum.mp = 200;
    center.vitals.current.mp = 100;
    center.formation = 6;
    actors[0] = Some(center);

    let mut matching = actor();
    matching.vitals.maximum.hp = 500;
    matching.vitals.current.hp = 500;
    matching.vitals.maximum.mp = 200;
    matching.vitals.current.mp = 100;
    matching.formation = 1;
    actors[1] = Some(matching);

    let mut off_tile = actor();
    off_tile.vitals.maximum.hp = 500;
    off_tile.vitals.current.hp = 500;
    off_tile.vitals.maximum.mp = 200;
    off_tile.vitals.current.mp = 100;
    off_tile.formation = 2;
    actors[2] = Some(off_tile);

    let mut enemy = actor();
    enemy.vitals.maximum.hp = 500;
    enemy.vitals.current.hp = 500;
    enemy.vitals.maximum.mp = 200;
    enemy.vitals.current.mp = 100;
    enemy.formation = 6;
    actors[5] = Some(enemy);

    // 1. Water (1): +5% MP regen on Center (6) and Water (1) tiles, not on Fire (2) tile or enemy.
    let mut battle = BattleState::new(actors.clone(), Opening::PartyReady, 7, 0);
    battle.set_game(crate::GameType::PAL3A);
    battle.set_ground_element(1);
    for slot in [0, 1, 2, 5] {
        battle.process_poison_turn(slot).unwrap();
    }
    // Native `0x4ded55..0x4ded61` multiplies by `0.01_f32` (`0x5589f8`) before `__ftol` truncation (`9`).
    assert_eq!(battle.actor(0).unwrap().vitals.current.mp, 109);
    assert_eq!(battle.actor(1).unwrap().vitals.current.mp, 109);
    assert_eq!(battle.actor(2).unwrap().vitals.current.mp, 100);
    assert_eq!(battle.actor(5).unwrap().vitals.current.mp, 100);

    // PAL3 does not run PAL3A CheckGroundEffect.
    let mut pal3 = BattleState::new(actors.clone(), Opening::PartyReady, 7, 0);
    pal3.set_ground_element(1);
    pal3.process_poison_turn(0).unwrap();
    assert_eq!(pal3.actor(0).unwrap().vitals.current.mp, 100);

    // 2. Fire (2 -> Atk Up 0), Thunder (3 -> Luck Up 4), Wind (4 -> Spd Up 6), Earth (5 -> Def Up 2):
    //    grants 1-round buff on matching/center tile, and does NOT overwrite an existing longer buff.
    for (ground, stat_index) in [(2u8, 0usize), (3, 4), (4, 6), (5, 2)] {
        let mut b = BattleState::new(actors.clone(), Opening::PartyReady, 7, 0);
        b.set_game(crate::GameType::PAL3A);
        b.set_ground_element(ground);
        b.process_poison_turn(0).unwrap();
        let mods = &b.actor(0).unwrap().stat_modifiers;
        assert!(
            mods.active[stat_index],
            "ground {ground} should activate stat {stat_index}"
        );
        assert_eq!(mods.remaining[stat_index], 1);

        // Pre-existing 5-round buff (after 1 turn tick -> 4) must NOT be clobbered to 1.
        let mut b2 = BattleState::new(actors.clone(), Opening::PartyReady, 7, 0);
        b2.set_game(crate::GameType::PAL3A);
        b2.set_ground_element(ground);
        b2.actors[0]
            .as_mut()
            .unwrap()
            .stat_modifiers
            .set(stat_index, true, false);
        b2.process_poison_turn(0).unwrap();
        assert_eq!(b2.actor(0).unwrap().stat_modifiers.remaining[stat_index], 4);
    }
}

#[test]
fn pal3a_transformed_slot2_scales_spell_output_by_1_5x() {
    let mut spell = fileformats::pal3::gdb::MagicDefinition::default();
    spell.id = 4801;
    spell.name = "Flame".to_owned();
    spell.kind = 2;
    spell.target_mode = 3;
    spell.mp_cost = 10;
    spell.prerequisite = -1;
    spell.resource_amounts[0] = -100;
    spell.usable_by = [true; 5];
    spell.elements[1] = true;

    let data = crate::openpal3::loaders::stats::test_data_with_combat_for_game(
        crate::GameType::PAL3A,
        &[],
        &[spell],
        &[],
    );

    let mut actors: [Option<PhysicalActor>; ACTOR_SLOTS] = std::array::from_fn(|_| None);
    let mut wpx = actor();
    wpx.vitals.maximum.hp = 500;
    wpx.vitals.current.hp = 500;
    wpx.vitals.maximum.mp = 200;
    wpx.vitals.current.mp = 200;
    actors[2] = Some(wpx);

    let mut enemy = actor();
    enemy.vitals.maximum.hp = 1000;
    enemy.vitals.current.hp = 1000;
    actors[5] = Some(enemy);

    let mut magic = MagicState::default();
    magic.learn(2, 4801, &data);

    let mut base = BattleState::new(actors.clone(), Opening::PartyReady, 17, 0)
        .with_party_magic(magic.clone());
    base.set_game(crate::GameType::PAL3A);
    let base_res = base
        .resolve_player_spell(2, 4801, SpellTargets::Single(5), [true; ACTOR_SLOTS], &data)
        .unwrap();
    let base_delta = base_res.targets[0].hp_change;

    let mut transformed =
        BattleState::new(actors, Opening::PartyReady, 17, 0).with_party_magic(magic);
    transformed.set_game(crate::GameType::PAL3A);
    transformed.actors[2].as_mut().unwrap().transformed = true;
    let tf_res = transformed
        .resolve_player_spell(2, 4801, SpellTargets::Single(5), [true; ACTOR_SLOTS], &data)
        .unwrap();
    let tf_delta = tf_res.targets[0].hp_change;

    assert!(base_delta < 0);
    assert_eq!(
        tf_delta,
        super::native_integer((f64::from(base_delta) * f64::from(1.5_f32)) as f32)
    );
}

#[test]
fn pal3a_wolf_transform_doubles_speed_clears_reduced_pattern_and_restores_on_revert() {
    let mut actors: [Option<PhysicalActor>; ACTOR_SLOTS] = std::array::from_fn(|_| None);
    let mut hero = actor();
    hero.attributes.speed = 12;
    hero.weapon_subtype = 2;
    hero.reduced_pattern = true;
    actors[0] = Some(hero);
    actors[5] = Some(actor());

    let mut battle = BattleState::new(actors, Opening::PartyReady, 5, 0);
    battle.set_game(crate::GameType::PAL3A);

    battle.apply_wolf_transform(0, 3);
    let wolf = battle.actor(0).unwrap();
    assert!(wolf.transformed);
    assert_eq!(wolf.attributes.speed, 24);
    assert!(!wolf.reduced_pattern);
    assert_eq!(battle.take_pending_party_transforms(), vec![(0, "107")]);

    battle.revert_wolf_transform(0);
    let human = battle.actor(0).unwrap();
    assert!(!human.transformed);
    assert_eq!(human.attributes.speed, 12);
    assert!(human.reduced_pattern);
    assert_eq!(battle.take_pending_party_transforms(), vec![(0, "101")]);
}

#[test]
fn can_attack_back_role_blocks_enemy_slot_6_behind_slot_10_and_party_back_tile_behind_center() {
    use super::super::ai::{EnemyAction, EnemyAiProfile, PlayerAiAction};
    use super::super::commands::{BattleCommands, CommandError};

    // --- Case 1: Party -> Enemy back-center slot 6 blocked by alive front-center slot 10 ---
    let mut actors: [Option<PhysicalActor>; ACTOR_SLOTS] = std::array::from_fn(|_| None);
    let mut melee_party = actor();
    melee_party.can_reach_back = false;
    melee_party.formation = 6; // center tile
    melee_party.ai.enabled = true;
    melee_party.ai.attack = true;
    let mut ranged_party = actor();
    ranged_party.can_reach_back = true;
    ranged_party.formation = 5; // Earth tile (back tile when ground_element = Water (1))
    actors[0] = Some(melee_party);
    actors[1] = Some(ranged_party);

    let mut back_enemy = actor();
    back_enemy.can_reach_back = false;
    let mut front_enemy = actor();
    front_enemy.can_reach_back = true;
    actors[6] = Some(back_enemy);
    actors[10] = Some(front_enemy);

    let make_battle = |seed: u32| {
        let mut b = BattleState::new(actors.clone(), Opening::PartyReady, seed, 0);
        b.set_ground_element(1); // Water -> counter/back tile = 5 (Earth)
        b
    };
    let mut battle = make_battle(7);

    // Melee party slot 0 cannot attack enemy slot 6 while slot 10 is alive; slot 10 is legal.
    assert!(!battle.can_attack_back_role(0, 6));
    assert!(battle.can_attack_back_role(0, 10));
    // Ranged party slot 1 bypasses the front-center blocker.
    assert!(battle.can_attack_back_role(1, 6));

    // Enemy slot 6 (can_reach_back = false) cannot attack party slot 1 on back tile 5
    // while party slot 0 is alive on center tile 6; enemy slot 10 (can_reach_back = true) can.
    assert!(!battle.can_attack_back_role(6, 1));
    assert!(battle.can_attack_back_role(6, 0));
    assert!(battle.can_attack_back_role(10, 1));

    // Command validation rejects melee attack against blocked enemy slot 6.
    let mut commands = BattleCommands::new(make_battle(7));
    assert!(matches!(
        commands.queue_attack(0, 6),
        Err(CommandError::Attack(_))
    ));
    assert!(commands.queue_attack(0, 10).is_ok());

    // Player AI (slot 0, melee) must skip blocked slot 6 and target slot 10.
    let empty_data = crate::openpal3::loaders::stats::test_data_with_combat_items(&[], &[], &[]);
    for seed in 1..20 {
        let b = make_battle(seed);
        let choice = super::super::ai::choose_player_ai_action(&b, 0, None, Some(&empty_data));
        assert_eq!(choice, Some(PlayerAiAction::Attack { target: 10 }));
    }

    // Enemy AI (slot 6, melee) must never target blocked party slot 1 on back tile 5,
    // and targets center slot 0 on seeds whose scan reaches slot 0.
    let profile = EnemyAiProfile {
        role_id: 7001,
        uses_items: false,
        spells: [0; 4],
    };
    let mut hit_center = false;
    for seed in 1..50 {
        let mut b = make_battle(seed);
        let action = b
            .choose_enemy_offensive_action(6, &profile, [true; ACTOR_SLOTS], &empty_data)
            .unwrap();
        assert_ne!(action, Some(EnemyAction::Physical { target: 1 }));
        if action == Some(EnemyAction::Physical { target: 0 }) {
            hit_center = true;
        }
    }
    assert!(hit_center);

    // Killing front-center enemy slot 10 unblocks enemy slot 6 for melee party slot 0.
    battle.mutate_hp_for_test(10, -20_000);
    assert!(battle.can_attack_back_role(0, 6));

    // Killing center party slot 0 unblocks back-tile party slot 1 for melee enemy slot 6.
    battle.mutate_hp_for_test(0, -20_000);
    assert!(battle.can_attack_back_role(6, 1));
}

#[test]
fn can_role_move_and_has_unmovable_role_in_lineup_block_hold_sleep_chaos_berserk() {
    // Native PAL3 `0x4f0750`/`0x4f0700` & PAL3A `0x4e1e5f`/`0x4e1e1d`:
    // Hold (14), Sleep (17), Chaos (18), Berserk (19), and death all make a party member
    // unmovable in Lineup and block swapping another party member onto their tile.
    let make_battle = |afflict: fn(&mut PhysicalActor)| {
        let mut p0 = actor();
        p0.formation = 6;
        let mut p1 = actor();
        p1.formation = 2;
        afflict(&mut p1);
        let mut actors: [Option<PhysicalActor>; ACTOR_SLOTS] = std::array::from_fn(|_| None);
        actors[0] = Some(p0);
        actors[1] = Some(p1);
        actors[5] = Some(actor());
        BattleState::new(actors, Opening::PartyReady, 1, 0)
    };

    for afflict in [
        (|a: &mut PhysicalActor| a.cannot_evade = true) as fn(&mut PhysicalActor),
        |a| a.sleep = true,
        |a| a.chaos = true,
        |a| a.double_damage = true,
        |a| a.vitals.current.hp = 0,
    ] {
        let mut battle = make_battle(afflict);
        assert!(battle.can_role_move(0));
        assert!(!battle.can_role_move(1));
        assert!(battle.has_unmovable_role_in_lineup(2));
        assert!(!battle.has_unmovable_role_in_lineup(6));
        // Unmovable actor cannot move to an empty tile.
        assert!(!battle.swap_party_formation(1, 3));
        // Movable actor cannot swap onto the unmovable actor's tile.
        assert!(!battle.swap_party_formation(0, 2));
        // Movable actor can still move to an empty tile.
        assert!(battle.swap_party_formation(0, 3));
        assert_eq!(battle.actor(0).unwrap().formation, 3);
    }

    // Non-blocking conditions (e.g. magic_sealed / item_sealed) still allow Lineup movement.
    let mut battle = make_battle(|a| {
        a.magic_sealed = true;
        a.item_sealed = true;
    });
    assert!(battle.can_role_move(1));
    assert!(!battle.has_unmovable_role_in_lineup(2));
    assert!(battle.swap_party_formation(0, 2));
    assert_eq!(battle.actor(0).unwrap().formation, 2);
    assert_eq!(battle.actor(1).unwrap().formation, 6);
}

#[test]
fn pal3a_imbibe_nimbus_requires_skill_1006_non_boss_hp_threshold_and_nonzero_spirits() {
    // Native PAL3A `0x4f2100..0x4f2126` (`HandleImbibeNimbus` `0x4f2af1`) +
    // `CCBRoleState::CanBeImbibeNimbus` (`0x4e0857`) + `CheckRoleNimbus` (`0x4e08b3`).
    let mut skill_1006 = fileformats::pal3::gdb::MagicDefinition::default();
    skill_1006.id = 0x1006;
    skill_1006.name = "ImbibeNimbus".to_owned();
    skill_1006.kind = 0;
    skill_1006.target_mode = 1;
    skill_1006.prerequisite = -1;
    skill_1006.usable_by[0] = true;

    let data = crate::openpal3::loaders::stats::test_data_with_combat_for_game(
        crate::GameType::PAL3A,
        &[],
        &[skill_1006],
        &[],
    );

    let mut actors: [Option<PhysicalActor>; ACTOR_SLOTS] = std::array::from_fn(|_| None);
    let mut hero = actor();
    hero.level = 20;
    hero.attributes.attack = 150;
    hero.vitals.maximum.hp = 500;
    hero.vitals.current.hp = 500;
    actors[0] = Some(hero);

    // Slot 5: weak non-boss enemy (HP 50 <= ~110 threshold) with spirits [1, 0, 2, 1, 3] -> eligible.
    let mut weak = actor();
    weak.attributes.defense = 50;
    weak.vitals.maximum.hp = 500;
    weak.vitals.current.hp = 50;
    weak.element_table = [1, 0, 2, 1, 3];
    actors[5] = Some(weak);

    // Slot 6: healthy non-boss enemy (HP 400 > ~110 threshold) -> NOT eligible.
    let mut healthy = actor();
    healthy.attributes.defense = 50;
    healthy.vitals.maximum.hp = 500;
    healthy.vitals.current.hp = 400;
    healthy.element_table = [2, 2, 2, 2, 2];
    actors[6] = Some(healthy);

    // Slot 7: weak boss enemy (HP 1, is_boss = true) -> NOT eligible.
    let mut boss = actor();
    boss.attributes.defense = 50;
    boss.vitals.maximum.hp = 500;
    boss.vitals.current.hp = 1;
    boss.is_boss = true;
    boss.element_table = [3, 3, 3, 3, 3];
    actors[7] = Some(boss);

    // Slot 8: weak non-boss enemy with zero spirits -> NOT defeated/absorbed (`CheckRoleNimbus == 0`).
    let mut zero_spirit = actor();
    zero_spirit.attributes.defense = 50;
    zero_spirit.vitals.maximum.hp = 500;
    zero_spirit.vitals.current.hp = 10;
    zero_spirit.element_table = [0; 5];
    actors[8] = Some(zero_spirit);

    // Slot 9: already-dead enemy -> normal death must NOT auto-absorb Five-Spirit Wheel charges.
    let mut dead = actor();
    dead.vitals.maximum.hp = 500;
    dead.vitals.current.hp = 0;
    dead.element_table = [5, 5, 5, 5, 5];
    actors[9] = Some(dead);

    let mut magic = MagicState::default();
    magic.learn(0, 0x1006, &data);
    let mut battle = BattleState::new(actors, Opening::PartyReady, 7, 0).with_party_magic(magic);
    battle.set_game(crate::GameType::PAL3A);

    // Normal death normalization does NOT feed Five-Spirit Wheel.
    let disabled = battle.normalize_resources();
    assert!(disabled[9]);
    assert_eq!(battle.five_wheel_charges(), [0; 5]);
    assert!(battle.take_pending_imbibe_events().is_empty());

    // Casting skill 0x1006 as slot 0 absorbs and defeats ONLY slot 5.
    let cast = battle
        .resolve_player_skill(0, 0x1006, SpellTargets::Single(0), None, &data)
        .expect("PAL3A skill 0x1006 should resolve");
    assert!(cast.nimbus_cast);

    // Slot 5: absorbed ([1, 0, 2, 1, 3] -> wheel slots [1, 0, 1, 2, 3]) and instantly defeated.
    assert_eq!(battle.five_wheel_charges(), [1, 0, 1, 2, 3]);
    assert_eq!(
        battle.take_pending_imbibe_events(),
        vec![(5, [1, 0, 2, 1, 3])]
    );
    assert_eq!(battle.actor(5).unwrap().vitals.current.hp, 0);

    // Slots 6 (too much HP), 7 (boss), and 8 (zero spirits) remain alive and unabsorbed.
    assert_eq!(battle.actor(6).unwrap().vitals.current.hp, 400);
    assert_eq!(battle.actor(7).unwrap().vitals.current.hp, 1);
    assert_eq!(battle.actor(8).unwrap().vitals.current.hp, 10);
    assert!(battle.actor(5).unwrap().imbibed_nimbus);
    assert!((6..=9).all(|slot| !battle.actor(slot).unwrap().imbibed_nimbus));

    let empty_cast = battle
        .resolve_player_skill(0, 0x1006, SpellTargets::Single(0), None, &data)
        .unwrap();
    assert!(empty_cast.nimbus_cast);
    assert!(battle.take_pending_imbibe_events().is_empty());
    assert_eq!(battle.five_wheel_charges(), [1, 0, 1, 2, 3]);
}

#[test]
fn pal3a_combined_action_scales_damage_by_damage_percent_instead_of_fixed_2x() {
    use fileformats::pal3::gdb::CombinedActionDefinition;

    let make_actors = || {
        let mut actors: [Option<PhysicalActor>; ACTOR_SLOTS] = std::array::from_fn(|_| None);
        let mut p0 = actor();
        p0.role_id = Some(101);
        p0.attributes.attack = 100;
        let mut p1 = actor();
        p1.role_id = Some(102);
        p1.attributes.attack = 100;
        let mut enemy = actor();
        enemy.vitals.maximum.hp = 5000;
        enemy.vitals.current.hp = 5000;
        enemy.attributes.defense = 10;
        actors[0] = Some(p0);
        actors[1] = Some(p1);
        actors[5] = Some(enemy);
        actors
    };
    let make_rule = |damage_percent: i32| CombinedActionDefinition {
        name: "Pal3aCombo".to_owned(),
        id: 501,
        action: 301,
        roles: [101, 102, 0, 0],
        formations: [0; 4],
        weapons: [0; 4],
        conditions: [-1; 4],
        target_mode: 2,
        amounts: [-1, 0, 0],
        damage_percent,
    };
    let data = crate::openpal3::loaders::stats::test_data_with_combat_for_game(
        crate::GameType::PAL3A,
        &[],
        &[],
        &[],
    );

    // Native PAL3A `0x4e3c3b..0x4e3c65`: `damage_percent <= 0` keeps `×1`,
    // `damage_percent = 300` multiplies by `round_ties_even(300 * 0.01f) = 3`.
    let mut b_1x = BattleState::new(make_actors(), Opening::PartyReady, 7, 0);
    b_1x.set_combined_actions_for_test(crate::GameType::PAL3A, vec![make_rule(0)]);
    let r_1x = b_1x
        .resolve_combined_action(0, 501, Some(5), [true; ACTOR_SLOTS], &data)
        .unwrap();

    let mut b_3x = BattleState::new(make_actors(), Opening::PartyReady, 7, 0);
    b_3x.set_combined_actions_for_test(crate::GameType::PAL3A, vec![make_rule(300)]);
    let r_3x = b_3x
        .resolve_combined_action(0, 501, Some(5), [true; ACTOR_SLOTS], &data)
        .unwrap();

    let d_1x = r_1x.targets[0].hp_change.abs();
    let d_3x = r_3x.targets[0].hp_change.abs();
    assert!(d_1x > 0);
    // Same RNG seed -> 3x base damage is strictly greater than 2.5x of 1x damage even with ±10% variance.
    assert!(
        d_3x > d_1x * 2,
        "PAL3A damage_percent=300 ({d_3x}) should scale ~3x vs damage_percent=0 ({d_1x})"
    );
}
#[test]
#[ignore = "requires local shipped PAL3 and PAL3A assets"]
fn shipped_combined_catalog_and_resolution() {
    use super::super::commands::{BattleCommands, CommandEvent};
    use crate::openpal3::loaders::stats::StatsData;
    use crate::openpal3::states::magic::MagicState;
    use common::store_ext::StoreExt2;
    use fileformats::pal3::effect_link::EffectLinks;

    for (game, env_var, gdb_path, expected) in [
        (
            crate::GameType::PAL3,
            "PAL3_ASSET_PATH",
            "/basedata/basedata/cbdata/PAL3_Softstar.gdb",
            [
                (4102, 3, 439),
                (4101, 3, 440),
                (4502, 1, 441),
                (4103, 3, 442),
                (4301, 3, 449),
                (4201, 3, 443),
                (309, 2, 444),
                (0, 2, 445),
                (325, 2, 446),
                (327, 2, 447),
            ],
        ),
        (
            crate::GameType::PAL3A,
            "PAL3A_ASSET_PATH",
            "/basedata/basedata/cbdata/PAL3A_Softstar.gdb",
            [
                (4103, 3, 962),
                (4101, 2, 969),
                (319, 2, 978),
                (4403, 3, 985),
                (4506, 2, 993),
                (4402, 2, 998),
                (4305, 3, 1014),
                (319, 2, 1009),
                (333, 3, 1020),
                (331, 3, 880),
            ],
        ),
    ] {
        let vfs = packfs::init_virtual_fs(std::env::var(env_var).unwrap(), None);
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
        assert_eq!(data.combined_actions().len(), expected.len());
        for (index, (rule, (action, mode, effect))) in
            data.combined_actions().iter().zip(expected).enumerate()
        {
            let id = 501 + index as u32;
            let case = format!("{env_var} {id}");
            assert_eq!((rule.id, rule.action, rule.target_mode), (id, action, mode));
            let [stage, unused] = links.get(id).unwrap().stages;
            assert_eq!(stage.effect_id, effect, "{case}");
            assert_eq!(stage.position_flags, [0; 4], "{case}");
            assert_eq!(stage.position, [0.; 3], "{case}");
            assert_eq!(stage.start_time, 0., "{case}");
            assert_eq!(unused.effect_id, -1, "{case}");

            let mut actors = std::array::from_fn(|_| None);
            let mut participants = Vec::new();
            let mut terminal_partners = Vec::new();
            for (i, &role) in rule
                .roles
                .iter()
                .enumerate()
                .filter(|(_, role)| **role != 0)
            {
                let slot = if game == crate::GameType::PAL3A {
                    (role - 101) as usize
                } else {
                    match role {
                        101 => 0,
                        102 => 4,
                        104 => 1,
                        106 => 2,
                        107 => 3,
                        _ => panic!("unexpected role {role} in {case}"),
                    }
                };
                let mut player = actor();
                player.role_id = Some(role);
                player.formation = match rule.formations[i] {
                    0 => slot as i32 + 1,
                    7 => [2, 3, 4][i - 1],
                    8 => [1, 2, 5][i - 1],
                    exact => exact.into(),
                };
                player.weapon_subtype = if game == crate::GameType::PAL3A && rule.weapons[i] == 0 {
                    1
                } else {
                    rule.weapons[i]
                };
                player.vitals.current = Resources {
                    hp: 1000,
                    qi: 100,
                    mp: 100,
                };
                match (i, rule.conditions[i]) {
                    (0, _) => {}
                    (_, selector @ 5..=12) => {
                        player.stat_modifiers.active[(selector - 5) as usize] = true
                    }
                    (_, 13) => player.cannot_evade = true,
                    (_, 14) => player.magic_sealed = true,
                    (_, 20) => player.physical_barrier = true,
                    (_, 21) => player.magic_barrier = true,
                    (_, 26) => player.poison.active[i] = true,
                    (_, selector @ (23 | 24)) => {
                        player.vitals.maximum.hp = 1000;
                        terminal_partners.push((slot, selector));
                    }
                    (_, selector) => panic!("unexpected condition {selector} in {case}"),
                }
                actors[slot] = Some(player);
                participants.push(slot);
            }
            for slot in [5, 6, 8] {
                let mut enemy = actor();
                enemy.vitals.current.qi = 100;
                enemy.is_boss = slot != 5;
                if slot == 8 {
                    enemy.vitals.current.hp = 15000;
                }
                enemy.physical_barrier = slot == 6;
                actors[slot] = Some(enemy);
            }

            let source = participants[0];
            let mut magic = MagicState::default();
            let definition = data.magic(action);
            if definition.is_some() {
                assert!(magic.learn(source as i32, action, &data), "{case}");
            }
            let make_battle = || {
                let mut battle = BattleState::new(actors.clone(), Opening::PartyReady, 1, 20_000)
                    .with_party_magic(magic.clone())
                    .with_combined_actions(&data);
                battle.set_game(game);
                battle
            };
            let initial = definition.map_or(Some(5), |def| match def.target_mode {
                1 => Some(source),
                3 => Some(5),
                _ => None,
            });
            let queue = |commands: &mut BattleCommands| {
                let targets = initial.map_or_else(
                    || {
                        SpellTargets::Group(std::array::from_fn(|slot| {
                            commands.battle().actor(slot).is_some()
                                && (slot < 5) == (definition.unwrap().target_mode == 2)
                        }))
                    },
                    SpellTargets::Single,
                );
                commands.set_running(true);
                match definition {
                    None => commands.queue_attack(source, 5),
                    Some(def) if def.kind == 0 => {
                        commands.queue_player_skill(source, action, targets, None, &data)
                    }
                    Some(_) => commands.queue_player_spell(source, action, targets, &data),
                }
                .unwrap_or_else(|error| panic!("{case}: {error:?}"))
            };
            let mut battle = make_battle();
            if terminal_partners.is_empty() {
                let partner = participants[1];
                assert_eq!(
                    battle.unsupported_action_redirect(source, action),
                    Some(id),
                    "{case}"
                );
                let ready = battle.actor(partner).unwrap().clone();
                let mut reject = |partner_change: fn(&mut PhysicalActor)| {
                    let mut actor = ready.clone();
                    partner_change(&mut actor);
                    battle.set_actor_for_test(partner, Some(actor));
                    assert_ne!(
                        battle.unsupported_action_redirect(source, action),
                        Some(id),
                        "{case}"
                    );
                };
                reject(|actor| actor.vitals.removed = true);
                if rule.weapons[1] != 0 {
                    reject(|actor| actor.weapon_subtype += 1);
                }
                if game == crate::GameType::PAL3A {
                    reject(|actor| actor.transformed = true);
                }
                reject(|actor| {
                    actor.stat_modifiers.active.fill(false);
                    actor.cannot_evade = false;
                    actor.magic_sealed = false;
                    actor.physical_barrier = false;
                    actor.magic_barrier = false;
                    actor.poison.active.fill(false);
                });
                battle.set_actor_for_test(partner, Some(ready));
            } else {
                let damaged_battle = || {
                    let mut battle = make_battle();
                    for &(slot, selector) in &terminal_partners {
                        let delta = if selector == 24 { -1000 } else { -901 };
                        battle.apply_hp(slot, delta, 5);
                    }
                    battle
                };
                let mut commands = BattleCommands::new(damaged_battle());
                let command = queue(&mut commands);
                let expected = if definition.unwrap().kind == 0 {
                    CommandEvent::SkillReady {
                        id: command,
                        source,
                    }
                } else {
                    CommandEvent::SpellPreparing {
                        id: command,
                        source,
                        spell_id: action,
                    }
                };
                assert!(
                    commands.advance_to(0.).unwrap().contains(&expected),
                    "{case}"
                );
                commands.battle_mut().normalize_resources();
                assert!(
                    !commands
                        .advance_to(1.)
                        .unwrap()
                        .iter()
                        .any(|event| matches!(event, CommandEvent::CombinedReady { .. })),
                    "{case}: a started ordinary command must not redirect"
                );

                let mut boundary = make_battle();
                for &(slot, _) in &terminal_partners {
                    boundary.apply_hp(slot, -900, 5);
                }
                boundary.normalize_resources();
                assert_eq!(
                    boundary.unsupported_action_redirect(source, action),
                    None,
                    "{case}"
                );

                battle = damaged_battle();
                battle.normalize_resources();
                assert_eq!(
                    battle.unsupported_action_redirect(source, action),
                    Some(id),
                    "{case}"
                );
                for &(slot, selector) in &terminal_partners {
                    assert_eq!(
                        battle.actor(slot).unwrap().native_condition(selector + 1),
                        Some(true),
                        "{case}"
                    );
                }
            }
            let before = battle.actor(source).unwrap().vitals.current;
            let mut commands = BattleCommands::new(battle);
            let command = queue(&mut commands);
            assert_eq!(
                commands.advance_to(0.).unwrap(),
                [CommandEvent::CombinedReady {
                    id: command,
                    source,
                    combined_id: id
                }],
                "{case}"
            );
            let report = commands
                .resolve_combined_action_command(command, &data)
                .unwrap();
            let after = commands.battle().actor(source).unwrap().vitals.current;
            assert_eq!((after.qi, after.mp), (before.qi, before.mp), "{case}");
            if let Some(&(slot, 24)) = terminal_partners.first() {
                let battle = commands.battle_mut();
                assert!(battle.revive_dead_actor(slot), "{case}");
                battle.apply_hp(slot, 50, source as i32);
                assert_eq!(
                    battle.actor(slot).unwrap().native_condition(25),
                    Some(false)
                );
                assert_eq!(
                    battle.unsupported_action_redirect(source, action),
                    None,
                    "{case}"
                );
            }
            assert_eq!(report.participants, participants, "{case}");
            let actual: Vec<_> = report.targets.iter().map(|target| target.target).collect();
            let expected = match mode {
                1 => {
                    participants.sort_unstable();
                    participants
                }
                2 => vec![if initial == Some(5) { 5 } else { 6 }],
                3 => vec![5, 6, 8],
                _ => unreachable!(),
            };
            assert_eq!(actual, expected, "{case}");
            for target in report.targets {
                let changes = (target.hp_change, target.qi_change, target.mp_change);
                if target.target == 6 {
                    assert_eq!(changes, (0, 0, 0), "{case}: physical barrier");
                } else if game == crate::GameType::PAL3A {
                    assert!(
                        changes.0 < 0 && changes.1 < 0 && changes.2 < 0,
                        "{case}: {changes:?}"
                    );
                } else {
                    assert!(
                        if mode == 1 {
                            changes.0 > 0
                        } else {
                            changes.0 < 0
                        },
                        "{case}: {changes:?}"
                    );
                    assert_eq!((changes.1, changes.2), (0, 0), "{case}");
                }
            }
        }
    }
}
